//! SPI targets and W25Q serial flash.

use super::{Spec, boxed};
use crate::bus::{PushPull, SpiEvent, SpiTarget};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};
use std::collections::BTreeMap;

pub(crate) trait SpiModel {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8;
    fn byte(&mut self, context: &mut Context, byte: u8) -> u8;
}

pub(crate) struct SpiWire {
    cs: NodeId,
    sck: NodeId,
    mosi: NodeId,
    target: SpiTarget,
    output: Option<PushPull>,
    cs_high: bool,
    sck_high: bool,
}

impl SpiWire {
    pub fn new(
        build: &mut Build,
        supply: NodeId,
        cs: NodeId,
        sck: NodeId,
        mosi: NodeId,
        miso: Option<NodeId>,
        mode: u8,
    ) -> Self {
        Self {
            cs,
            sck,
            mosi,
            target: SpiTarget::new(mode),
            output: miso.map(|miso| PushPull::new(build, miso, supply)),
            cs_high: true,
            sck_high: mode & 2 != 0,
        }
    }

    pub fn bit_wires(&self) -> (NodeId, NodeId, bool) {
        (self.sck, self.mosi, self.target.sample_rising())
    }

    /// A row of bits instead of the edges of the clock.
    pub fn bits(&mut self, context: &mut Context, bits: u32, count: u8, model: &mut dyn SpiModel) {
        if !self.target.selected() {
            return;
        }
        for bit in (0..count).rev() {
            let event = self.target.clock(self.target.sample_rising(), bits >> bit & 1 != 0);
            if let SpiEvent::Byte(byte) = event {
                let out = model.byte(context, byte);
                self.target.provide(out);
            }
        }
        if let Some(output) = self.output {
            output.drive(context, self.target.output());
        }
    }

    pub fn input(&mut self, context: &mut Context, node: NodeId, model: &mut dyn SpiModel) {
        if node == self.cs {
            let high = context.level(self.cs);
            if high == self.cs_high {
                return;
            }
            self.cs_high = high;
            self.sck_high = context.level(self.sck);
            let first = model.select(context, !high);
            self.target.select(!high, first);
            if let Some(output) = self.output {
                output.drive(context, self.target.output());
            }
        } else if node == self.sck {
            let high = context.level(self.sck);
            if high == self.sck_high {
                return;
            }
            self.sck_high = high;
            if !self.target.selected() {
                return;
            }
            match self.target.clock(high, context.level(self.mosi)) {
                SpiEvent::Byte(byte) => {
                    let out = model.byte(context, byte);
                    self.target.provide(out);
                }
                SpiEvent::Sample => {}
                SpiEvent::Shift => {
                    if let Some(output) = self.output {
                        output.drive(context, self.target.output());
                    }
                }
            }
        }
    }
}

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "flash" => boxed(Flash {
            spec: spec.clone(),
            wire: None,
            data: BTreeMap::new(),
            command: Vec::new(),
            wel: false,
            busy: 0,
        }),
        _ => None,
    }
}

struct Flash {
    spec: Spec,
    wire: Option<SpiWire>,
    data: BTreeMap<usize, Box<[u8; 4096]>>,
    command: Vec<u8>,
    wel: bool,
    busy: Ps,
}

impl Flash {
    fn bytes(&self) -> usize {
        self.spec.num("bytes", 2_097_152.0) as usize
    }

    fn get(&self, address: usize) -> u8 {
        let address = address % self.bytes();
        self.data
            .get(&(address / 4096))
            .map_or(0xff, |sector| sector[address % 4096])
    }

    fn address(&self) -> usize {
        self.command.get(1..4).map_or(0, |address| {
            (address[0] as usize) << 16 | (address[1] as usize) << 8 | address[2] as usize
        }) % self.bytes()
    }
}

impl SpiModel for Flash {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8 {
        if !selected && context.t >= self.busy {
            match self.command.first().copied().unwrap_or(0) {
                0x06 => self.wel = true,
                0x04 => self.wel = false,
                0x02 if self.wel && self.command.len() > 4 => {
                    let address = self.address();
                    for (index, byte) in self.command[4..].iter().enumerate() {
                        let at = address & !255 | (address + index) & 255;
                        self.data.entry(at / 4096).or_insert_with(|| Box::new([0xff; 4096]))[at % 4096] &= byte;
                    }
                    self.wel = false;
                    self.busy = context.t + 400 * US;
                }
                0x20 | 0x52 | 0xd8 | 0xc7 | 0x60 if self.wel => {
                    let (length, milliseconds) = match self.command[0] {
                        0x20 => (4096, 45),
                        0x52 => (32_768, 120),
                        0xd8 => (65_536, 150),
                        _ => (self.bytes(), 5000),
                    };
                    let address = self.address() / length * length;
                    self.data
                        .retain(|sector, _| *sector * 4096 < address || *sector * 4096 >= address + length);
                    self.wel = false;
                    self.busy = context.t + milliseconds * MS;
                }
                _ => {}
            }
        }
        self.command.clear();
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        self.command.push(byte);
        let count = self.command.len();
        let id = self.spec.num("id", 0xef4015 as f64) as u32;
        match self.command[0] {
            0x05 => (context.t < self.busy) as u8 | (self.wel as u8) << 1,
            0x9f => id.to_be_bytes().get(count).copied().unwrap_or(0),
            0x03 if count >= 4 => {
                let address = self.address() + count - 4;
                self.command.truncate(count);
                self.get(address)
            }
            _ => 0,
        }
    }
}

impl Device for Flash {
    fn build(&mut self, build: &mut Build) {
        let supply = build.pin("VCC|VDD");
        let ground = build.pin("GND|VSS");
        let cs = build.pin("CS");
        let sck = build.pin("SCK|CLK");
        let mosi = build.pin("MOSI|DI|SDI|SI|DIN");
        let miso = build.pin("MISO|DO|SO");
        build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 10e-6,
        });
        self.wire = Some(SpiWire::new(
            build,
            supply,
            cs,
            sck,
            mosi,
            Some(miso),
            self.spec.num("mode", 0.0) as u8,
        ));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        self.wire.as_ref().map(SpiWire::bit_wires)
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        let mut wire = self.wire.take().unwrap();
        wire.bits(context, bits, count, self);
        self.wire = Some(wire);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "memory",
            "used": self.data.len() * 4096,
            "selected": self.wire.as_ref().unwrap().target.selected(),
            "miso": self.wire.as_ref().unwrap().target.output(),
        })
    }
}
