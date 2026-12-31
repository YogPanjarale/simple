//! Cypress FM24CL64B, 8 KiB of FRAM on I2C (document 001-84458 Rev *K). A byte
//! is stored before its acknowledge: no page buffer and no write delay (page 6).
//! The command `flip` changes one bit, as a radiation upset would.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "fram" => boxed(Fram {
            spec: spec.clone(),
            wire: None,
            // The data sheet names no content at delivery; zero is a choice of this model.
            data: vec![0; SIZE],
            at: 0,
            count: 0,
            protect: None,
            straps: [None; 3],
            supply: 0,
            ground: 0,
            current: 0,
            ready: NEVER,
            writes: 0,
            flips: 0,
            told_protected: false,
            window: (0, 32),
        }),
        _ => None,
    }
}

const SIZE: usize = 8192;
/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

struct Fram {
    spec: Spec,
    wire: Option<I2cWire>,
    /// Kept through power cycles.
    data: Vec<u8>,
    at: usize,
    /// Bytes written in this transfer.
    count: usize,
    protect: Option<NodeId>,
    straps: [Option<NodeId>; 3],
    supply: NodeId,
    ground: NodeId,
    current: ElId,
    /// From when it answers; never while it has no supply.
    ready: Ps,
    writes: u32,
    flips: u32,
    told_protected: bool,
    /// First address and length of the bytes that the state shows.
    window: (usize, usize),
}

impl Fram {
    fn check_power(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let powered = volts >= self.spec.num("min", 2.7);
        if powered != (self.ready != NEVER) {
            // Page 12: tPU is at least 1 ms.
            self.ready = if powered { context.t + MS } else { NEVER };
        }
        let amps = if powered { self.spec.num("amps", 100e-6) } else { 0.0 };
        context.load(self.current, amps, volts);
    }

    fn address(&self, level: impl Fn(NodeId) -> bool) -> u8 {
        self.straps.iter().enumerate().fold(0x50, |address, (bit, node)| {
            address | u8::from(node.is_some_and(&level)) << bit
        })
    }
}

/// A whole number from `0` to below `limit`.
fn index(value: &Value, limit: usize) -> Option<usize> {
    value
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .filter(|&number| number < limit)
}

impl I2cModel for Fram {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.count = 0;
        self.told_protected = false;
        context.t >= self.ready && address == self.address(|node| context.level(node))
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        match self.count {
            0 => self.at = (usize::from(byte) << 8) % SIZE,
            1 => self.at = (self.at | usize::from(byte)) % SIZE,
            _ => {
                if self.protect.is_some_and(|node| context.level(node)) {
                    // Page 6: a protected data byte is not acknowledged and does
                    // not move the address counter.
                    if !std::mem::replace(&mut self.told_protected, true) {
                        context.note(
                            Severity::Warning,
                            "fram-write-protected",
                            format!(
                                "data byte {byte:#04x} at address {:#06x} was not stored because WP is high; Cypress FM24CL64B 001-84458 Rev *K, page 6",
                                self.at % SIZE
                            ),
                        );
                    }
                    return false;
                }
                self.data[self.at % SIZE] = byte;
                self.at = (self.at + 1) % SIZE;
                self.writes = self.writes.wrapping_add(1);
            }
        }
        self.count += 1;
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.data[self.at % SIZE];
        self.at = (self.at + 1) % SIZE;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Fram {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        build.power(
            self.supply,
            self.ground,
            self.spec.num("min", 2.7),
            self.spec.num("max", 3.65),
            source.clone(),
        );
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.protect = build.try_pin("WP");
        self.straps = [build.try_pin("A0"), build.try_pin("A1"), build.try_pin("A2")];
        let mut inputs = vec![("SCL", scl), ("SDA", sda)];
        if let Some(node) = self.protect {
            // Page 9: a pull-down of 40 kohm while WP is below VIL.
            build.add(ElementDef::Resistor {
                a: node,
                b: self.ground,
                ohms: 40e3,
            });
            inputs.push(("WP", node));
        }
        for (name, node) in inputs {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.check_power(context);
    }

    /// `flip` takes `{"address", "bit"}`; `peek` takes an address or `{"address", "length"}`.
    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "flip" => {
                let (Some(address), Some(bit)) = (index(&value["address"], SIZE), index(&value["bit"], 8)) else {
                    return Err("flip needs {\"address\": 0 to 8191, \"bit\": 0 to 7}".into());
                };
                self.data[address] ^= 1 << bit;
                self.flips = self.flips.wrapping_add(1);
            }
            "peek" => {
                let (address, length) = if value.is_object() {
                    (index(&value["address"], SIZE), index(&value["length"], SIZE + 1))
                } else {
                    (index(value, SIZE), Some(32))
                };
                let (Some(address), Some(length)) = (address, length) else {
                    return Err("peek needs an address from 0 to 8191, and a length up to 8192".into());
                };
                self.window = (address, length.min(SIZE - address));
            }
            _ => return Err(format!("understands flip and peek, not {name:?}")),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref()?;
        Some(I2cAddress {
            address: 0x50,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(|node| volts[node] >= 1.0))
    }

    fn state(&self, _seen: &Seen) -> Value {
        let (from, length) = self.window;
        let bytes: String = self.data[from..from + length]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        json!({
            "kind": "memory",
            "used": self.data.iter().filter(|byte| **byte != 0).count(),
            "writes": self.writes,
            "flips": self.flips,
            "address": self.at,
            "window": { "address": from, "hex": bytes },
        })
    }
}
