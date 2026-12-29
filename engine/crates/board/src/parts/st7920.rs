//! 128x64 display with the ST7920 controller on its serial interface.

use super::{Spec, basic, boxed};
use crate::bus::{SpiEvent, SpiTarget};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, US};
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "st7920" => boxed(St7920::new(spec)),
        _ => None,
    }
}

const NS: Ps = 1_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Text,
    Glyph,
    Picture,
}

/// Memory and commands of the controller.
struct Memory {
    /// 32 lines of 32 bytes: the right half is the lower half of the panel.
    picture: Vec<u8>,
    text: [u8; 64],
    glyphs: [u16; 64],
    extended: bool,
    graphic: bool,
    on: bool,
    /// Where the next data byte goes: line and column of a word, and which half of it.
    area: Area,
    line: usize,
    column: usize,
    low_byte: bool,
    /// The line of an address was given, the column comes next.
    column_next: bool,
    forward: bool,
    busy: Ps,
    version: u64,
}

impl Memory {
    fn new() -> Self {
        Self {
            // The memory comes up with noise: a pattern shows who forgets to clear it.
            picture: (0..1024u32)
                .map(|index| (index.wrapping_mul(0x9e37_79b1) >> 13) as u8)
                .collect(),
            text: [b' '; 64],
            glyphs: [0; 64],
            extended: false,
            graphic: false,
            on: false,
            area: Area::Text,
            line: 0,
            column: 0,
            low_byte: false,
            column_next: false,
            forward: true,
            busy: 0,
            version: 0,
        }
    }

    fn place(&mut self, area: Area, column: usize) {
        (self.area, self.column, self.low_byte) = (area, column, false);
    }

    fn command(&mut self, now: Ps, command: u8) {
        self.version += 1;
        if self.extended && command >= 0x80 {
            if self.column_next && self.area == Area::Picture {
                self.place(Area::Picture, command as usize & 15);
            } else {
                self.line = command as usize & 63;
                self.place(Area::Picture, self.column);
            }
            self.column_next = !self.column_next;
            return;
        }
        self.column_next = false;
        match (command, self.extended) {
            (0x80.., false) => self.place(Area::Text, command as usize & 31),
            (0x40..=0x7f, false) => self.place(Area::Glyph, command as usize & 63),
            (0x20..=0x3f, _) => {
                // The data sheet asks for one change at a time: while the command set
                // changes, the graphic bit stays as it was.
                let extended = command & 4 != 0;
                if extended && self.extended {
                    self.graphic = command & 2 != 0;
                }
                self.extended = extended;
            }
            // Display on and off in the basic set. In the extended set it is sleep and wake
            // in the data sheet of 2001 (C2.0c, p. 17 and 23); later sheets leave it out.
            // Printer firmware switches off in the basic set and on again in the extended
            // one (0x08, 0x3e, clear, 0x0c) and does show a picture: the bit counts in both.
            (0x08..=0x0f, _) => self.on = command & 4 != 0,
            (0x04..=0x07, false) => self.forward = command & 2 != 0,
            (0x02 | 0x03, false) => self.place(Area::Text, 0),
            // Clearing takes 1.6 ms at 540 kHz, during which nothing is heard.
            (0x01, false) => {
                self.text = [b' '; 64];
                self.place(Area::Text, 0);
                self.forward = true;
                self.busy = now + 1600 * US;
            }
            // Standby.
            (0x01, true) => self.on = false,
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        self.version += 1;
        self.column_next = false;
        let half = self.low_byte as usize;
        match self.area {
            Area::Text => self.text[self.column * 2 + half] = byte,
            Area::Glyph => {
                let glyph = &mut self.glyphs[self.column];
                *glyph = if self.low_byte {
                    *glyph & 0xff00 | byte as u16
                } else {
                    *glyph & 0xff | (byte as u16) << 8
                };
            }
            Area::Picture if self.line < 32 => self.picture[self.line * 32 + self.column * 2 + half] = byte,
            Area::Picture => {}
        }
        if self.low_byte {
            self.column = match self.area {
                // The column runs around within the line.
                Area::Picture => (self.column + 1) & 15,
                Area::Text if self.forward => (self.column + 1) & 31,
                Area::Text => (self.column + 31) & 31,
                Area::Glyph => (self.column + 1) & 63,
            };
        }
        self.low_byte = !self.low_byte;
    }

    fn rows(&self) -> Vec<String> {
        let shown = self.on && self.graphic;
        (0..64)
            .map(|y| {
                let from = y % 32 * 32 + y / 32 * 16;
                (0..128)
                    .map(|x| {
                        let lit = self.picture[from + x / 8] << (x % 8) & 0x80 != 0;
                        if shown && lit { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }

    fn lines(&self) -> Vec<String> {
        // The four lines of text do not lie in order in memory.
        [0, 16, 8, 24]
            .iter()
            .map(|&word| {
                self.text[2 * word..2 * word + 16]
                    .iter()
                    .map(|&byte| {
                        if (0x20..0x7f).contains(&byte) {
                            byte as char
                        } else {
                            '?'
                        }
                    })
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }
}

struct St7920 {
    spec: Spec,
    memory: Memory,
    supply: NodeId,
    select: NodeId,
    clock: NodeId,
    data: NodeId,
    reset: Option<NodeId>,
    powered: bool,
    clock_high: bool,
    receiver: SpiTarget,
    rose: Option<Ps>,
    /// The clock was so fast that bits of this byte are lost.
    garbled: bool,
    /// Inside a telegram: whether it carries data or commands.
    telegram: Option<bool>,
    first_half: Option<u8>,
    told_busy: bool,
    told_fast: bool,
}

impl St7920 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            memory: Memory::new(),
            supply: 0,
            select: 0,
            clock: 0,
            data: 0,
            reset: None,
            powered: true,
            clock_high: false,
            receiver: SpiTarget::new(3),
            rose: None,
            garbled: false,
            telegram: None,
            first_half: None,
            told_busy: false,
            told_fast: false,
        }
    }

    fn restart(&mut self) {
        self.telegram = None;
        self.first_half = None;
        self.garbled = false;
        self.rose = None;
    }

    /// Clock cycle at least 400 ns at 4.5 V and 600 ns at 2.7 V (serial timing table).
    fn check_clock(&mut self, context: &mut Context) {
        let Some(rose) = self.rose.replace(context.t) else {
            return;
        };
        let cycle = context.t - rose;
        // A little below 4.5 V, for the drop on the way from a 4.5 V supply.
        let shortest = if context.volts(self.supply) > 4.4 { 400 } else { 600 } * NS;
        if cycle < shortest && !self.told_fast {
            self.told_fast = true;
            context.note(
                Severity::Warning,
                "spi-too-fast",
                format!(
                    "the serial clock runs at {:.1} MHz, the display takes {:.1} MHz",
                    1e6 / cycle.max(1) as f64,
                    1e6 / shortest as f64
                ),
            );
        }
        // Own choice: twice too fast it misses bits for certain.
        self.garbled |= cycle < shortest / 2;
    }

    fn byte(&mut self, context: &mut Context, byte: u8) {
        if std::mem::take(&mut self.garbled) {
            self.first_half = None;
            return;
        }
        // Five ones start a telegram: direction and kind, then a byte in two halves, as
        // many as follow. Reading is not possible on this interface.
        if byte & 0xf8 == 0xf8 {
            self.telegram = (byte & 4 == 0).then_some(byte & 2 != 0);
            self.first_half = None;
            return;
        }
        let Some(data) = self.telegram else {
            return;
        };
        let Some(high) = self.first_half.take() else {
            self.first_half = Some(byte & 0xf0);
            return;
        };
        let value = high | byte >> 4;
        if context.t < self.memory.busy {
            if !self.told_busy {
                self.told_busy = true;
                context.note(
                    Severity::Warning,
                    "display-busy",
                    format!("0x{value:02x} arrives while the display still clears its memory and is lost"),
                );
            }
        } else if data {
            self.memory.data(value);
        } else {
            self.memory.command(context.t, value);
        }
    }
}

impl Device for St7920 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD|2");
        let ground = build.pin("GND|VSS|1");
        build.power(
            self.supply,
            ground,
            self.spec.num("min", 2.7),
            self.spec.num("max", 5.5),
            self.spec.source.clone(),
        );
        build.add(ElementDef::Current {
            from: self.supply,
            to: ground,
            amps: 3e-3,
        });
        self.select = build.pin("RS|CS|4");
        self.data = build.pin("RW|SID|MOSI|5");
        self.clock = build.pin("E|SCLK|SCK|6");
        self.reset = build.try_pin("RST|RESET|17");
        if let Some(reset) = self.reset {
            build.add(ElementDef::Resistor {
                a: self.supply,
                b: reset,
                ohms: 47e3,
            });
        }
        let serial = build.try_pin("PSB|15").map(|pin| pin == ground);
        if serial == Some(false) || serial.is_none() && build.has("DB4|D4|11") {
            build
                .notes
                .push("is wired for its parallel interface, only the serial one (PSB low) is simulated".into());
        }
        if let (Some(anode), Some(cathode)) = (build.try_pin("BLA|LEDA|19"), build.try_pin("BLK|LEDK|20")) {
            let middle = build.fresh();
            let (saturation, emission, series) = basic::fit(&[(2.8, 5e-3), (3.0, 20e-3), (3.2, 60e-3)], 2.0);
            let light = build.add(ElementDef::Diode {
                anode: middle,
                cathode,
                model: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            });
            build.limit(
                light,
                "backlight",
                Limit {
                    amps: 0.1,
                    source: self.spec.source.clone(),
                    ..Limit::default()
                },
            );
            build.add(ElementDef::Resistor {
                a: anode,
                b: middle,
                ohms: 33.0,
            });
        }
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.supply {
            // Own choice: the memory is lost below 2 V.
            let powered = context.volts(self.supply) > 2.0;
            if powered && !self.powered {
                self.memory = Memory::new();
                self.restart();
            }
            self.powered = powered;
        }
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if held && Some(node) == self.reset {
            // A reset clears the settings, not the picture.
            let picture = std::mem::take(&mut self.memory.picture);
            let version = self.memory.version + 1;
            self.memory = Memory {
                picture,
                version,
                ..Memory::new()
            };
        }
        // Selected while high. It can be tied to the supply, so its level counts, not its edge.
        let selected = self.powered && !held && context.level(self.select);
        if selected != self.receiver.selected() {
            self.receiver.select(selected, 0);
            self.restart();
        }
        let high = context.level(self.clock);
        if node != self.clock || high == self.clock_high {
            return;
        }
        self.clock_high = high;
        if selected {
            if high {
                self.check_clock(context);
            }
            if let SpiEvent::Byte(byte) = self.receiver.clock(high, context.level(self.data)) {
                self.byte(context, byte);
            }
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        let rows = self.memory.rows();
        json!({
            "kind": "display",
            "on": self.memory.on,
            "graphic": self.memory.graphic,
            "width": 128,
            "height": 64,
            "version": self.memory.version,
            "text": if self.memory.on { self.memory.lines() } else { Vec::new() },
            "lit": rows.iter().map(|row| row.matches('#').count()).sum::<usize>(),
            "picture": rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(memory: &Memory) -> usize {
        memory.rows().iter().map(|row| row.matches('#').count()).sum()
    }

    /// Start and first line as printer firmware sends them: off in the basic set, on again
    /// while the extended set is in use.
    #[test]
    fn on_again_in_the_extended_set() {
        let mut memory = Memory::new();
        let send = |memory: &mut Memory, commands: &[u8]| {
            for &command in commands {
                memory.command(0, command);
            }
        };
        send(&mut memory, &[0x38, 0x0c, 0x06, 0x02, 0x01, 0x08, 0x3e]);
        for line in 0..32 {
            send(&mut memory, &[0x80 | line, 0x80]);
            for _ in 0..32 {
                memory.data(0);
            }
        }
        send(&mut memory, &[0x0c, 0x3e, 0x80, 0x80]);
        memory.data(0xa5);
        assert_eq!(&memory.rows()[0][..8], "#.#..#.#");
        assert_eq!(lit(&memory), 4);
        send(&mut memory, &[0x08]);
        assert_eq!(lit(&memory), 0);
    }
}
