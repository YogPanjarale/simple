//! DS18B20 temperature sensor on a 1-Wire bus.

use super::{Spec, boxed};
use crate::bus::{ONE_WIRE_RESET, OpenDrain};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "ds18b20" {
        return None;
    }
    let id = part
        .id
        .bytes()
        .fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte as u32));
    let mut rom = [0; 8];
    rom[0] = 0x28;
    rom[1..5].copy_from_slice(&id.to_le_bytes());
    rom[7] = crc_maxim(&rom[..7]);
    boxed(OneWire {
        io: 0,
        output: OpenDrain::default(),
        temp: 25.0,
        rom,
        pad: [0x50, 5, 0x4b, 0x46, 0x7f, 0xff, 0x0c, 0x10, 0],
        fell: 0,
        state: State::Idle,
        count: 0,
        byte: 0,
        ready: 0,
        high: true,
        supply_current: 0,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Rom,
    Match,
    Search(u8),
    Function,
    ReadPad,
    WritePad,
    ReadRom,
    Busy,
}

fn crc_maxim(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |crc, byte| {
        (0..8).fold(
            crc ^ byte,
            |crc, _| {
                if crc & 1 != 0 { crc >> 1 ^ 0x8c } else { crc >> 1 }
            },
        )
    })
}

struct OneWire {
    io: NodeId,
    output: OpenDrain,
    temp: f64,
    rom: [u8; 8],
    pad: [u8; 9],
    fell: Ps,
    state: State,
    count: usize,
    byte: u8,
    ready: Ps,
    high: bool,
    supply_current: ElId,
}

impl OneWire {
    fn bit_out(&self, t: Ps) -> Option<bool> {
        let at = |bytes: &[u8]| {
            bytes
                .get(self.count / 8)
                .is_none_or(|byte| byte >> (self.count % 8) & 1 != 0)
        };
        match self.state {
            State::ReadPad => Some(at(&self.pad)),
            State::ReadRom => Some(at(&self.rom)),
            State::Search(0) => Some(at(&self.rom)),
            State::Search(1) => Some(!at(&self.rom)),
            State::Busy => Some(t >= self.ready),
            _ => None,
        }
    }

    fn bit_in(&mut self, context: &mut Context, high: bool) {
        match self.state {
            State::Search(step) if step < 2 => self.state = State::Search(step + 1),
            State::Search(_) => {
                let expected = self.rom[self.count / 8] >> (self.count % 8) & 1 != 0;
                self.state = if expected == high {
                    State::Search(0)
                } else {
                    State::Idle
                };
                self.count += 1;
                if self.count == 64 {
                    self.state = State::Function;
                    self.count = 0;
                }
            }
            State::Match => {
                let expected = self.rom[self.count / 8] >> (self.count % 8) & 1 != 0;
                if expected != high {
                    self.state = State::Idle;
                }
                self.count += 1;
                if self.count == 64 && self.state == State::Match {
                    self.state = State::Function;
                    self.count = 0;
                }
            }
            State::ReadPad | State::ReadRom => self.count += 1,
            State::Rom | State::Function | State::WritePad => {
                self.byte = self.byte >> 1 | (high as u8) << 7;
                self.count += 1;
                if self.count.is_multiple_of(8) {
                    self.command_byte(context);
                }
            }
            _ => {}
        }
    }

    fn command_byte(&mut self, context: &mut Context) {
        let byte = self.byte;
        match (self.state, byte) {
            (State::WritePad, _) => {
                self.pad[1 + self.count / 8] = byte;
                if self.count == 24 {
                    self.state = State::Idle;
                }
                self.pad[8] = crc_maxim(&self.pad[..8]);
            }
            (State::Rom, 0xcc) => self.state = State::Function,
            (State::Rom, 0x55) => self.state = State::Match,
            (State::Rom, 0xf0) => self.state = State::Search(0),
            (State::Rom, 0x33) => self.state = State::ReadRom,
            (State::Function, 0x44) => {
                let resolution = self.pad[4] >> 5 & 3;
                self.ready = context.t + 750 * MS / (8 >> resolution);
                self.state = State::Busy;
                context.timer(4, self.ready - context.t);
                context.current(self.supply_current, 1e-3);
            }
            (State::Function, 0xbe) => {
                self.pad[8] = crc_maxim(&self.pad[..8]);
                self.state = State::ReadPad;
            }
            (State::Function, 0x4e) => self.state = State::WritePad,
            _ => self.state = State::Idle,
        }
        if self.state != State::WritePad {
            self.count = 0;
        }
    }
}

impl Device for OneWire {
    fn build(&mut self, build: &mut Build) {
        let supply = build.pin("VDD|VCC|3");
        let ground = build.pin("GND|1");
        self.io = build.pin("DQ|DATA|2");
        self.output = OpenDrain::new(build, self.io);
        self.supply_current = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 1e-6,
        });
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node != self.io {
            return;
        }
        let high = context.level(self.io);
        if high == self.high {
            return;
        }
        self.high = high;
        if !high {
            self.fell = context.t;
            if self.bit_out(context.t) == Some(false) {
                self.output.low(context, true);
                context.timer(1, 30 * US);
            }
            return;
        }
        let low = context.t - self.fell;
        if low >= ONE_WIRE_RESET {
            self.state = State::Rom;
            self.count = 0;
            context.timer(2, 30 * US);
            context.timer(3, 180 * US);
        } else if low < 120 * US {
            self.bit_in(context, low < 15 * US);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            1 | 3 => self.output.low(context, false),
            2 => self.output.low(context, true),
            4 => {
                let temperature = ((self.temp * 16.0).round() as i16).to_le_bytes();
                self.pad[0] = temperature[0];
                self.pad[1] = temperature[1];
                self.pad[8] = crc_maxim(&self.pad[..8]);
                self.state = State::Idle;
                context.current(self.supply_current, 1e-6);
            }
            _ => {}
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temp", Some(temperature)) => self.temp = temperature.clamp(-55.0, 125.0),
            _ => return Err(format!("understands temp, not {name:?}")),
        }
        Ok(())
    }

    /// The range of the DS18B20 data sheet, as in `command`.
    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "temp",
            "temperature",
            (-55.0, 125.0),
            0.1,
            "°C",
            self.temp,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "climate",
            "temp": self.temp,
            "converting": self.state == State::Busy,
            "ready": self.ready,
            "scratchpad": self.pad,
        })
    }
}
