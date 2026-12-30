//! TCA9548A, an I2C switch with eight channels (TI SCPS207H). The one register selects the
//! channels; a new selection connects at the stop condition (page 17).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "i2cswitch" => boxed(Tca9548a {
            spec: spec.clone(),
            ..Tca9548a::default()
        }),
        _ => None,
    }
}

/// The highest voltage that gets through a pass gate. Figure 8-2 (page 22) is a straight line,
/// here through 2.7 V at 4 V (section 8.2.1) and 4.0 V at 5.5 V.
fn pass(supply: f64) -> f64 {
    2.7 + (supply - 4.0) * (4.0 - 2.7) / (5.5 - 4.0)
}

/// Typical RON on page 7 is 25, 15, 12 and 10 ohm at 1.8, 2.5, 3.3 and 5 V, all at 0.4 V: within
/// 2 ohm of `ron` = 7.7 plus 7.27 / (pass voltage - 0.4 V).
const TRANSCONDUCTANCE: f64 = 1.0 / 7.27;
/// Own choice; it is added to the voltage at the gate, so that it does not count.
const THRESHOLD: f64 = 1.0;

#[derive(Default)]
struct Channel {
    /// The voltage at the gates of both switches.
    gate: ElId,
    scl: NodeId,
    sda: NodeId,
    bit: u8,
}

#[derive(Default)]
struct Tca9548a {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    straps: [Option<NodeId>; 3],
    reset: Option<NodeId>,
    reset_open: bool,
    wire: Option<I2cWire>,
    channels: Vec<Channel>,
    register: u8,
    selected: u8,
    /// Written, but the stop condition is still to come.
    pending: bool,
    powered: bool,
    /// Supply for which the gates were set.
    seen: f64,
}

impl Tca9548a {
    fn address(&self, volts: &[f64]) -> u8 {
        let half = (volts[self.supply] + volts[self.ground]) / 2.0;
        // Page 15: 1110 A2 A1 A0.
        self.straps.iter().enumerate().fold(0x70, |address, (bit, strap)| {
            address | (strap.is_some_and(|node| volts[node] > half) as u8) << bit
        })
    }

    fn supplied(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn held(&self, context: &Context) -> bool {
        self.reset
            .is_some_and(|node| context.volts(node) - context.volts(self.ground) < 0.5 * self.supplied(context))
    }

    /// Opens and closes the gates and tells the board which wires are one now.
    fn apply(&mut self, context: &mut Context) {
        self.seen = self.supplied(context);
        let mut joined = Vec::new();
        for channel in &self.channels {
            let on = self.selected & channel.bit != 0;
            context.voltage(channel.gate, if on { pass(self.seen) + THRESHOLD } else { 0.0 });
            if on {
                joined.extend([(self.scl, channel.scl), (self.sda, channel.sda)]);
            }
        }
        context.joined(joined);
    }

    /// Pages 12 and 14: power-on and a low RESET deselect every channel.
    fn clear(&mut self, context: &mut Context) {
        (self.register, self.selected, self.pending) = (0, 0, false);
        self.apply(context);
    }
}

impl I2cModel for Tca9548a {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        // A repeated start ends the write without the stop that it needs.
        self.pending = false;
        self.powered && !self.held(context) && address == self.address(context.volts)
    }

    fn write(&mut self, _context: &mut Context, byte: u8) -> bool {
        // Page 17: every byte is accepted, the last one stays.
        self.register = byte;
        self.pending = true;
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        self.register
    }

    fn stop(&mut self, context: &mut Context) {
        if std::mem::take(&mut self.pending) {
            self.selected = self.register;
            self.apply(context);
        }
    }
}

impl Device for Tca9548a {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD|VIN");
        self.ground = build.pin("GND|VSS");
        self.scl = build.pin("SCL");
        self.sda = build.pin("SDA");
        self.straps = ["A0", "A1", "A2"].map(|name| build.try_pin(name));
        self.reset = build.try_pin("RESET|NRESET|RST");
        // The usual board pulls RESET and the bus up.
        if let Some(ohms) = self.spec.opt("pullup") {
            for node in [Some(self.scl), Some(self.sda), self.reset].into_iter().flatten() {
                build.add(ElementDef::Resistor {
                    a: self.supply,
                    b: node,
                    ohms,
                });
            }
        } else {
            self.reset_open = self.reset.is_some_and(|node| build.design.nodes[node].pins <= 1);
        }
        self.reset = self.reset.filter(|_| !self.reset_open);
        let (min, max) = (self.spec.num("min", 1.65), self.spec.num("max", 5.5));
        build.power(self.supply, self.ground, min, max, source.clone());
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: max / self.spec.num("amps", 0.2e-6),
        });
        let inputs = [("SCL", Some(self.scl)), ("SDA", Some(self.sda)), ("RESET", self.reset)];
        for (name, node) in inputs {
            if let Some(node) = node {
                let levels = Levels::Supply(0.3, 0.7);
                build.logic(name, node, self.supply, self.ground, levels, source.clone());
            }
        }
        self.wire = Some(I2cWire::new(build, self.scl, self.sda));
        for index in 0..8u8 {
            // What happens on the channels is no news to the chip.
            let listening = build.inputs.len();
            let nodes = ["SC", "SD"].map(|name| build.try_pin(&format!("{name}{index}")));
            build.inputs.truncate(listening);
            let [Some(scl), Some(sda)] = nodes else {
                continue;
            };
            if [scl, sda].iter().all(|&node| build.design.nodes[node].pins <= 1) {
                continue;
            }
            let plus = build.fresh();
            let gate = build.add(ElementDef::Voltage {
                plus,
                minus: self.ground,
                volts: 0.0,
            });
            for (upstream, downstream) in [(self.scl, scl), (self.sda, sda)] {
                let inner = build.fresh();
                build.add(ElementDef::Resistor {
                    a: upstream,
                    b: inner,
                    ohms: self.spec.num("ron", 7.7),
                });
                build.add(ElementDef::Mosfet {
                    drain: inner,
                    gate: plus,
                    source: downstream,
                    model: Mosfet {
                        polarity: Polarity::N,
                        threshold: THRESHOLD,
                        transconductance: TRANSCONDUCTANCE,
                        modulation: 0.0,
                        // The body is on ground, so no diode leads across the switch: this one
                        // lets less than a nanoampere through.
                        body: Diode {
                            saturation: 1e-18,
                            emission: 10.0,
                            series: 0.0,
                            breakdown: None,
                        },
                    },
                });
            }
            self.channels.push(Channel {
                gate,
                scl,
                sda,
                bit: 1 << index,
            });
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        // Just below the least supply (own choice within the power-on range).
        let powered = self.supplied(context) >= 0.9 * self.spec.num("min", 1.65);
        if powered != self.powered {
            self.powered = powered;
            self.clear(context);
        } else if (self.supplied(context) - self.seen).abs() > 5e-3 {
            self.apply(context);
        }
        if Some(node) == self.reset && self.register | self.selected != 0 && self.held(context) {
            self.clear(context);
        }
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if self.reset_open {
            let message = format!(
                "RESET of {} is not connected: tie it to VCC through a resistor; data sheet (TI SCPS207H)",
                self.name
            );
            context.note(Severity::Warning, "reset-open", message);
        }
        self.input(context, self.supply, 0.0);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x70,
            scl: self.scl,
            sda: self.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "i2c-switch", "register": self.register, "channels": self.selected })
    }
}
