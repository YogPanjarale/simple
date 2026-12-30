//! I2C targets and the 24Cxx EEPROM.

use super::{Spec, boxed};
use crate::bus::{I2cEvent, I2cTarget, OpenDrain};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(crate) trait I2cModel {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool;
    fn write(&mut self, context: &mut Context, byte: u8) -> bool;
    fn read(&mut self, context: &mut Context) -> u8;
    fn stop(&mut self, context: &mut Context);
}

pub(crate) struct I2cWire {
    pub scl: NodeId,
    pub sda: NodeId,
    target: I2cTarget,
    output: OpenDrain,
    scl_high: bool,
    sda_high: bool,
}

impl I2cWire {
    pub fn new(build: &mut Build, scl: NodeId, sda: NodeId) -> Self {
        Self {
            scl,
            sda,
            target: I2cTarget::default(),
            output: OpenDrain::new(build, sda),
            scl_high: true,
            sda_high: true,
        }
    }

    pub fn input(&mut self, context: &mut Context, node: NodeId, model: &mut dyn I2cModel) {
        let event = if node == self.scl {
            let high = context.level(self.scl);
            if high == self.scl_high {
                return;
            }
            self.scl_high = high;
            self.target.scl(high, context.level(self.sda))
        } else if node == self.sda {
            let high = context.level(self.sda);
            if high == self.sda_high {
                return;
            }
            self.sda_high = high;
            if !self.scl_high {
                None
            } else if high {
                self.target.stop()
            } else {
                self.target.start();
                None
            }
        } else {
            None
        };
        match event {
            Some(I2cEvent::Address(address, read)) => {
                let ack = model.start(context, address, read);
                self.target.acknowledge(ack);
            }
            Some(I2cEvent::Write(byte)) => {
                let ack = model.write(context, byte);
                self.target.acknowledge(ack);
            }
            Some(I2cEvent::Read) => {
                let byte = model.read(context);
                self.target.provide(byte);
            }
            Some(I2cEvent::Stop) => model.stop(context),
            None => {}
        }
        self.output.low(context, self.target.low());
    }
}

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "eeprom" => boxed(Eeprom {
            spec: spec.clone(),
            wire: None,
            data: vec![0xff; spec.num("bytes", 32_768.0) as usize],
            page: spec.num("page", 64.0) as usize,
            wide: spec.num("bytes", 32_768.0) > 2048.0,
            at: 0,
            count: 0,
            buffer: Vec::new(),
            busy: 0,
            fresh: false,
            wp: None,
            straps: [None; 3],
            supply: 0,
            ground: 0,
        }),
        _ => None,
    }
}

struct Eeprom {
    spec: Spec,
    wire: Option<I2cWire>,
    data: Vec<u8>,
    page: usize,
    wide: bool,
    at: usize,
    count: usize,
    buffer: Vec<u8>,
    busy: Ps,
    fresh: bool,
    wp: Option<NodeId>,
    straps: [Option<NodeId>; 3],
    supply: NodeId,
    ground: NodeId,
}

impl Eeprom {
    fn address(&self, context: &Context) -> u8 {
        self.straps
            .iter()
            .enumerate()
            .fold(self.spec.num("addr", 0x50 as f64) as u8, |address, (bit, node)| {
                address | (node.is_some_and(|node| context.level(node)) as u8) << bit
            })
    }
}

impl I2cModel for Eeprom {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.count = 0;
        self.fresh = false;
        // Data without a stop after it is not written.
        self.buffer.clear();
        // 24LC256 datasheet, 2.0: below 1.5 V the memory is switched off.
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 1.5;
        powered && address == self.address(context) && context.t >= self.busy
    }

    fn write(&mut self, _context: &mut Context, byte: u8) -> bool {
        let size = self.data.len();
        match (self.count, self.wide) {
            (0, true) => self.at = ((byte as usize) << 8) % size,
            (1, true) => self.at = (self.at | byte as usize) % size,
            (0, false) => self.at = byte as usize % size,
            _ => {
                self.buffer.push(byte);
                self.fresh = true;
            }
        }
        self.count += 1;
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.data[self.at];
        self.at = (self.at + 1) % self.data.len();
        byte
    }

    fn stop(&mut self, context: &mut Context) {
        let buffer = std::mem::take(&mut self.buffer);
        if !self.fresh || self.wp.is_some_and(|node| context.level(node)) {
            return;
        }
        let base = self.at / self.page * self.page;
        for (index, byte) in buffer.iter().enumerate() {
            self.data[base + (self.at + index) % self.page] = *byte;
        }
        self.at = base + (self.at + buffer.len()) % self.page;
        self.busy = context.t + 5 * MS;
    }
}

impl Device for Eeprom {
    fn build(&mut self, build: &mut Build) {
        let supply = build.pin("VCC|VDD");
        let ground = build.pin("GND|VSS");
        let scl = build.pin("SCL|SCK");
        let sda = build.pin("SDA|SDI");
        build.power(supply, ground, 1.8, 5.5, self.spec.source.clone());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(
                name,
                node,
                supply,
                ground,
                Levels::Supply(0.3, 0.7),
                self.spec.source.clone(),
            );
        }
        self.wp = build.try_pin("WP|WC");
        self.straps = [build.try_pin("A0|E0"), build.try_pin("A1|E1"), build.try_pin("A2|E2")];
        (self.supply, self.ground) = (supply, ground);
        // Standby current: 1 uA at 5.5 V at most. A resistance, because a current source would
        // pull a pin that lost its supply far below ground.
        build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: 5.5e6,
        });
        self.wire = Some(I2cWire::new(build, scl, sda));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: self.spec.num("addr", 0x50 as f64) as u8,
            scl: wire.scl,
            sda: wire.sda,
            shared: self.spec.num("shared", 0.0) != 0.0,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        let base = self.spec.num("addr", 0x50 as f64) as u8;
        let bits = self.straps.iter().enumerate();
        Some(bits.fold(base, |address, (bit, node)| {
            address | (node.is_some_and(|node| volts[node] >= 1.0) as u8) << bit
        }))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "memory",
            "used": self.data.iter().filter(|byte| **byte != 0xff).count(),
            "busy": self.busy,
        })
    }
}
