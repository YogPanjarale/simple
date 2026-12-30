//! HT16K33: an LED driver for 16 x 8 dots on I2C (Holtek, data sheet rev 1.20).
//!
//! `face` says what is on the module with it: `7seg` and `14seg` for the four digit backpacks,
//! `8x8` and `16x8` for matrix modules. A bare chip drives whatever LEDs are wired from its ROW
//! pins to its COM pins, one common after the other as the data sheet draws it. Keys are not
//! scanned: the key data reads as zero.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Limit, Picture, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, SEC, US};
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "ht16k33" {
        return None;
    }
    let face = match spec.text("face", "") {
        "" => Face::Bare,
        "7seg" => Face::Digits7,
        "14seg" => Face::Digits14,
        "8x8" => Face::Matrix(8),
        "16x8" => Face::Matrix(16),
        other => {
            return Some(Err(format!(
                "an HT16K33 module has face 7seg, 14seg, 8x8 or 16x8, not {other}"
            )));
        }
    };
    boxed(Ht16k33 {
        spec: spec.clone(),
        face,
        wire: None,
        supply: 0,
        ground: 0,
        current: 0,
        straps: [None; 3],
        rows: Vec::new(),
        commons: Vec::new(),
        ram: [0; 16],
        at: 0,
        count: 0,
        reading_keys: false,
        oscillator: false,
        on: false,
        blink: 0,
        dimming: 15,
        powered: false,
        blink_dark: false,
        blink_round: 0,
        scan_round: 0,
        slot: 0,
        version: 1,
        told: false,
    })
}

/// A frame is nine slots of 1056 us, eight for the commons and one for the keys ("Display
/// timing"); in its slot a row is on for one to sixteen steps of 64 us (dimming).
const SLOT: Ps = 1056 * US;
const DIM_STEP: Ps = 64 * US;
const FRAME: Ps = 9 * SLOT;
/// Source current of a row pin, typical (D.C. characteristics, IOH1).
const ROW_AMPS: f64 = 25e-3;
/// Operating and standby current, typical.
const RUNNING: f64 = 1e-3;
const STANDBY: f64 = 1e-6;

#[derive(Clone, Copy, PartialEq)]
enum Face {
    Bare,
    Digits7,
    Digits14,
    Matrix(usize),
}

struct Ht16k33 {
    spec: Spec,
    face: Face,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    current: ElId,
    straps: [Option<NodeId>; 3],
    /// Wired ROW and COM pins of a bare chip: number, node, what drives it.
    rows: Vec<(usize, ElId)>,
    commons: Vec<(usize, ElId)>,
    ram: [u8; 16],
    at: u8,
    count: usize,
    reading_keys: bool,
    oscillator: bool,
    on: bool,
    blink: u8,
    dimming: u8,
    powered: bool,
    blink_dark: bool,
    blink_round: u32,
    scan_round: u32,
    slot: usize,
    version: u64,
    told: bool,
}

/// Timers: the kind in the two low bits, the round above, so an old one is told apart.
const BLINK: u32 = 0;
const NEXT_SLOT: u32 = 1;
const ROWS_OFF: u32 = 2;

impl Ht16k33 {
    fn vdd(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn lit(&self) -> bool {
        self.powered && self.oscillator && self.on && !self.blink_dark
    }

    /// The sixteen rows of one common, as the display RAM holds them.
    fn word(&self, common: usize) -> u16 {
        if !self.lit() {
            return 0;
        }
        u16::from_le_bytes([self.ram[2 * common], self.ram[2 * common + 1]])
    }

    /// LEDs of the module that are lit.
    fn leds(&self) -> u32 {
        match self.face {
            Face::Bare => 0,
            Face::Matrix(16) => (0..8).map(|common| self.word(common).count_ones()).sum(),
            Face::Matrix(_) => (0..8).map(|common| (self.word(common) & 0xff).count_ones()).sum(),
            Face::Digits14 => (0..4).map(|digit| (self.word(digit) & 0x7fff).count_ones()).sum(),
            Face::Digits7 => {
                let digits: u32 = self.segments().iter().map(|segments| segments.count_ones()).sum();
                digits + 2 * u32::from(self.colon())
            }
        }
    }

    /// Four digits as a..g and the point.
    fn segments(&self) -> [u8; 4] {
        [0, 1, 3, 4].map(|common| self.word(common) as u8)
    }

    /// The colon between the second and the third digit, which the backpack has on common 2.
    fn colon(&self) -> bool {
        self.word(2) & 2 != 0
    }

    /// Dots of a matrix, row by row.
    fn dots(&self, width: usize) -> Vec<String> {
        // The 8 x 8 backpack has its columns turned by one bit; its library puts that right.
        let turned = width == 8 && self.spec.text("layout", "backpack") == "backpack";
        (0..8)
            .map(|row| {
                let word = self.word(row);
                (0..width)
                    .map(|column| {
                        let bit = if turned { (column + 7) % 8 } else { column };
                        if word >> bit & 1 != 0 { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }

    fn duty(&self) -> f64 {
        f64::from(self.dimming + 1) / 16.0
    }

    /// The supply current, with that of the LEDs of a module averaged over the frame.
    fn draw(&self, context: &mut Context) {
        let amps = if !self.powered {
            0.0
        } else if !self.oscillator {
            STANDBY
        } else {
            let share = (f64::from(self.dimming + 1) * DIM_STEP as f64) / FRAME as f64;
            RUNNING + ROW_AMPS * f64::from(self.leds()) * share
        };
        let volts = self.vdd(context);
        context.load(self.current, amps, volts);
    }

    fn changed(&mut self, context: &mut Context) {
        self.version += 1;
        self.draw(context);
    }

    /// Switches the pins of a bare chip for the common of this slot, or all of them off.
    fn drive(&self, context: &mut Context, common: Option<usize>) {
        if self.rows.is_empty() && self.commons.is_empty() {
            return;
        }
        let vdd = context.volts(self.supply);
        let word = common.map_or(0, |common| self.word(common));
        for &(row, gate) in &self.rows {
            // A P-channel source: 1 V of overdrive below the supply gives the row current.
            let volts = if word >> row & 1 != 0 { vdd - 2.0 } else { vdd };
            context.voltage(gate, volts);
        }
        for &(number, sink) in &self.commons {
            // VOL 0.3 V at 160 mA at least.
            let ohms = if common == Some(number) && self.lit() {
                1.9
            } else {
                f64::INFINITY
            };
            context.resistance(sink, ohms);
        }
    }

    fn scan(&mut self, context: &mut Context) {
        self.scan_round += 1;
        self.slot = 8;
        self.drive(context, None);
        if self.lit() && !(self.rows.is_empty() || self.commons.is_empty()) {
            context.timer(self.scan_round << 2 | NEXT_SLOT, 0);
        }
    }

    fn blinking(&mut self, context: &mut Context) {
        self.blink_round += 1;
        self.blink_dark = false;
        if self.on && self.blink != 0 {
            // 2, 1 and 0.5 Hz (display setup register).
            context.timer(self.blink_round << 2 | BLINK, (SEC / 4) << (self.blink - 1));
        }
    }

    fn check_power(&mut self, context: &mut Context) {
        // The power-on reset; the operating range has its own check.
        let powered = self.vdd(context) >= 2.4;
        if powered != self.powered {
            self.powered = powered;
            (self.ram, self.at) = ([0; 16], 0);
            (self.oscillator, self.on, self.blink, self.dimming) = (false, false, 0, 15);
            self.blinking(context);
            self.changed(context);
            self.scan(context);
        }
    }

    fn command_byte(&mut self, context: &mut Context, byte: u8) {
        if byte >> 4 != 2 && !self.oscillator && self.powered && !self.told && byte >> 4 != 4 && byte >> 4 != 6 {
            self.told = true;
            context.note(
                Severity::Warning,
                "ht16k33-standby",
                format!(
                    "a command or data came while the oscillator is off, and the chip takes none but 0x21 then; {}, \"Standby mode\"",
                    self.spec.source
                ),
            );
        }
        match byte >> 4 {
            0 => self.at = byte,
            2 => self.oscillator = byte & 1 != 0,
            4 => self.reading_keys = true,
            8 if self.oscillator => {
                (self.on, self.blink) = (byte & 1 != 0, byte >> 1 & 3);
                self.blinking(context);
            }
            0xe if self.oscillator => self.dimming = byte & 15,
            // ROW/INT set and the test modes change nothing that is modelled.
            _ => return,
        }
        if byte >> 4 == 0 {
            self.reading_keys = false;
            return;
        }
        self.changed(context);
        self.scan(context);
    }
}

impl I2cModel for Ht16k33 {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.count = 0;
        let own = self.spec.num("addr", 0x70 as f64) as u8;
        let ground = context.volts(self.ground);
        let half = ground + 0.5 * self.vdd(context);
        let strapped = self.straps.iter().enumerate().fold(own, |address, (bit, node)| {
            address | u8::from(node.is_some_and(|node| context.volts(node) >= half)) << bit
        });
        self.powered && address == strapped
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.count += 1;
        if self.count == 1 {
            self.command_byte(context, byte);
        } else if self.at < 16 && !self.reading_keys {
            if self.oscillator {
                self.ram[usize::from(self.at)] = byte;
                self.changed(context);
            }
            self.at = (self.at + 1) % 16;
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        if self.reading_keys {
            return 0;
        }
        let byte = self.ram[usize::from(self.at % 16)];
        self.at = (self.at + 1) % 16;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Ht16k33 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VDD|VCC|5V|+");
        self.ground = build.pin("VSS|GND|-");
        let scl = build.pin("SCL|C");
        let sda = build.pin("SDA|D");
        build.power(self.supply, self.ground, 4.5, 5.5, source.clone());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            let levels = Levels::Supply(0.3, 0.7);
            build.logic(name, node, self.supply, self.ground, levels, source.clone());
        }
        for (bit, pin) in self.straps.iter_mut().enumerate() {
            *pin = build.try_pin(&format!("A{bit}"));
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.wire = Some(I2cWire::new(build, scl, sda));
        if self.face != Face::Bare {
            return;
        }
        // The own outputs are no news to the chip.
        let listening = build.inputs.len();
        for row in 0..16 {
            let Some(node) = build.try_pin(&format!("ROW{row}")) else {
                continue;
            };
            if build.design.nodes[node].pins <= 1 {
                continue;
            }
            let gate = build.fresh();
            let drive = build.add(ElementDef::Voltage {
                plus: gate,
                minus: self.ground,
                volts: 1000.0,
            });
            let source_element = build.add(ElementDef::Mosfet {
                drain: node,
                gate,
                source: self.supply,
                model: Mosfet {
                    polarity: Polarity::P,
                    threshold: -1.0,
                    transconductance: 2.0 * ROW_AMPS,
                    modulation: 0.0,
                    body: Diode {
                        saturation: 1e-14,
                        emission: 1.5,
                        series: 1.0,
                        breakdown: None,
                    },
                },
            });
            build.limit(
                source_element,
                &format!("ROW{row} output"),
                Limit {
                    amps: 0.04,
                    source: source.clone(),
                    ..Limit::default()
                },
            );
            self.rows.push((row, drive));
        }
        for common in 0..8 {
            let Some(node) = build.try_pin(&format!("COM{common}")) else {
                continue;
            };
            if build.design.nodes[node].pins <= 1 {
                continue;
            }
            let sink = build.add(ElementDef::Resistor {
                a: node,
                b: self.ground,
                ohms: f64::INFINITY,
            });
            self.commons.push((common, sink));
        }
        build.inputs.truncate(listening);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        if node == self.supply {
            self.draw(context);
        }
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        let round = id >> 2;
        match id & 3 {
            BLINK if round == self.blink_round => {
                self.blink_dark = !self.blink_dark;
                context.timer(id, (SEC / 4) << (self.blink - 1));
                self.changed(context);
                // A scan that ran out while the display was dark starts again.
                if !self.blink_dark {
                    self.scan(context);
                }
            }
            NEXT_SLOT if round == self.scan_round && self.lit() => {
                self.slot = (self.slot + 1) % 9;
                self.drive(context, (self.slot < 8).then_some(self.slot));
                if self.slot < 8 {
                    context.timer(round << 2 | ROWS_OFF, Ps::from(self.dimming + 1) * DIM_STEP);
                }
                context.timer(id, SLOT);
            }
            ROWS_OFF if round == self.scan_round => self.drive(context, None),
            _ => {}
        }
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: self.spec.num("addr", 0x70 as f64) as u8,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = match self.face {
            Face::Matrix(width) => json!({
                "kind": "matrix",
                "width": width,
                "height": 8,
                "picture": self.dots(width),
                "duty": vec![self.duty(); width / 8],
            }),
            Face::Digits7 => json!({
                "kind": "segments",
                "segments": self.segments(),
                "colon": self.colon(),
                "on": self.lit(),
                // The eight steps that four digit modules have.
                "brightness": self.dimming / 2,
            }),
            Face::Digits14 => json!({
                "kind": "segments",
                // a b c d e f g1 g2 h j k l m n and the point, from bit 0 up.
                "segments": ([0, 1, 2, 3].map(|digit| self.word(digit))),
                "on": self.lit(),
                "brightness": self.dimming / 2,
            }),
            Face::Bare => json!({ "kind": "matrix", "width": 16, "height": 8, "picture": self.dots(16),
                "duty": [self.duty(), self.duty()] }),
        };
        if self.face != Face::Bare {
            state["version"] = json!(self.version);
        }
        state
    }

    fn picture(&self) -> Option<Picture> {
        let mut canvas = match self.face {
            Face::Bare => return None,
            Face::Matrix(width) => {
                let mut canvas = Canvas::new(6 * width, 48);
                for (row, dots) in self.dots(width).iter().enumerate() {
                    for (column, dot) in dots.chars().enumerate() {
                        canvas.bar(6 * column + 1, 6 * row + 1, 4, 4, dot == '#');
                    }
                }
                canvas
            }
            Face::Digits7 | Face::Digits14 => Canvas::new(4 * 20 + 6, 32),
        };
        match self.face {
            Face::Digits7 => {
                for (place, segments) in self.segments().into_iter().enumerate() {
                    let x = 20 * place + 3 + if place > 1 { 4 } else { 0 };
                    let bar = |bit: u8| segments >> bit & 1 != 0;
                    canvas.bar(x + 2, 3, 10, 2, bar(0));
                    canvas.bar(x + 12, 5, 2, 10, bar(1));
                    canvas.bar(x + 12, 17, 2, 10, bar(2));
                    canvas.bar(x + 2, 27, 10, 2, bar(3));
                    canvas.bar(x, 17, 2, 10, bar(4));
                    canvas.bar(x, 5, 2, 10, bar(5));
                    canvas.bar(x + 2, 15, 10, 2, bar(6));
                    canvas.bar(x + 15, 27, 2, 2, bar(7));
                    if place == 1 {
                        canvas.bar(x + 18, 9, 2, 2, self.colon());
                        canvas.bar(x + 18, 19, 2, 2, self.colon());
                    }
                }
            }
            Face::Digits14 => {
                for place in 0..4 {
                    let word = self.word(place);
                    let x = 20 * place + 3;
                    let bar = |bit: u8| word >> bit & 1 != 0;
                    canvas.bar(x + 2, 3, 12, 2, bar(0));
                    canvas.bar(x + 14, 5, 2, 10, bar(1));
                    canvas.bar(x + 14, 17, 2, 10, bar(2));
                    canvas.bar(x + 2, 27, 12, 2, bar(3));
                    canvas.bar(x, 17, 2, 10, bar(4));
                    canvas.bar(x, 5, 2, 10, bar(5));
                    canvas.bar(x + 2, 15, 5, 2, bar(6));
                    canvas.bar(x + 9, 15, 5, 2, bar(7));
                    // The four slanted bars as steps, the upright ones in the middle.
                    for step in 0..5 {
                        canvas.bar(x + 3 + step, 5 + 2 * step, 1, 2, bar(8));
                        canvas.bar(x + 12 - step, 5 + 2 * step, 1, 2, bar(10));
                        canvas.bar(x + 7 - step, 17 + 2 * step, 1, 2, bar(11));
                        canvas.bar(x + 8 + step, 17 + 2 * step, 1, 2, bar(13));
                    }
                    canvas.bar(x + 7, 5, 2, 10, bar(9));
                    canvas.bar(x + 7, 17, 2, 10, bar(12));
                    canvas.bar(x + 17, 27, 2, 2, bar(14));
                }
            }
            _ => {}
        }
        Some(canvas.picture())
    }
}

/// Red lamps on black, for the page.
struct Canvas {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            rgb: [12, 8, 8].repeat(width * height),
        }
    }

    fn bar(&mut self, x: usize, y: usize, width: usize, height: usize, lit: bool) {
        let colour = if lit { [255, 48, 32] } else { [52, 24, 24] };
        for y in y..y + height {
            for x in x..x + width {
                self.rgb[3 * (y * self.width + x)..][..3].copy_from_slice(&colour);
            }
        }
    }

    fn picture(self) -> Picture {
        Picture {
            width: self.width as u32,
            height: self.height as u32,
            rgb: self.rgb,
        }
    }
}
