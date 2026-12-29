//! CAN transceivers: SN65HVD230, TJA1050, TJA1051, MCP2551, TCAN. A dominant bit is a current
//! from the supply through both lines to ground, so terminators, joints and other senders act
//! through the circuit.
//!
//! Not modelled: the delays of driver and receiver (some 35 to 100 ns), waking up over the bus.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

/// ISO 11898-2: a receiver has to read this as dominant, and this as recessive.
const DOMINANT: f64 = 0.9;
const RECESSIVE: f64 = 0.5;
/// ISO 11898-2: a sender has to reach this into 60 ohm.
const DRIVEN: f64 = 1.5;
/// What a receiver puts between the lines: ISO 11898-2 allows 10 to 100 kohm; 10 pF from the
/// TJA1051 datasheet.
const INPUT_OHMS: f64 = 50e3;
const INPUT_FARADS: f64 = 10e-12;
/// In series with it. Not from a datasheet: it keeps a bridge between the lines from making a
/// time constant shorter than the picosecond of the solver.
const INPUT_SERIES: f64 = 10.0;
/// Inputs with TTL levels: low up to 0.8 V, high from 2 V.
const TTL: (f64, f64) = (0.8, 2.0);
/// How soon after an edge the lines are looked at again, then after twice the time and so on.
const LOOK: Ps = US / 50;
const LOOKS: u32 = 9;
/// TXD low for this long is a fault. A bit at 10 kbit/s takes a tenth of it, five in a row half.
const TIMEOUT: Ps = MS;
/// A resistance between the lines is judged after this time, by its smallest value: a second
/// sender makes it seem larger.
const JUDGE: Ps = 10 * MS;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "can" => boxed(Transceiver {
            spec: spec.clone(),
            ..Transceiver::default()
        }),
        _ => None,
    }
}

#[derive(Default)]
struct Transceiver {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    lines: [NodeId; 2],
    txd: NodeId,
    rxd: PushPull,
    /// High switches the driver off, on some parts the receiver as well.
    quiet: Option<NodeId>,
    sleeps: bool,
    /// The bus goes on behind a connector, where its other terminator may be.
    leaves: bool,
    drivers: [ElId; 2],
    bias: ElId,
    powered: bool,
    sending: bool,
    txd_low: bool,
    low_since: Ps,
    timed_out: bool,
    /// What the receiver tells, high for recessive.
    heard: Option<bool>,
    looks: u32,
    look: u32,
    /// Since when, and the smallest resistance and voltage while sending.
    judged: Option<(Ps, f64, f64)>,
    deaf_since: Option<Ps>,
    told: [bool; 2],
}

/// Timer of the TXD watch; the others count the edges they belong to.
const WATCH: u32 = u32::MAX;

impl Transceiver {
    fn volts(&self, context: &Context, node: NodeId) -> f64 {
        context.volts(node) - context.volts(self.ground)
    }

    fn update(&mut self, context: &mut Context) {
        // Datasheets promise nothing below the supply range; a little less still works.
        let powered = self.volts(context, self.supply) >= 0.9 * self.spec.num("min", 3.0);
        if powered != self.powered {
            self.powered = powered;
            context.voltage(self.bias, if powered { self.spec.num("rest", 2.5) } else { 0.0 });
        }
        let level = self.volts(context, self.txd);
        let low = powered && if self.txd_low { level < TTL.1 } else { level <= TTL.0 };
        if low != self.txd_low {
            self.txd_low = low;
            self.timed_out = false;
            if low {
                self.low_since = context.t;
                context.timer(WATCH, TIMEOUT);
            } else {
                self.measure(context);
            }
        }
        let quiet = self.quiet.is_some_and(|pin| {
            // SN65HVD230 datasheet: more than 0.75 VCC at RS is standby.
            self.volts(context, pin) > 0.75 * self.volts(context, self.supply)
        });
        let sending = low && !quiet && !self.timed_out;
        if sending != self.sending {
            self.sending = sending;
            let ohms = if sending {
                self.spec.num("drive", 45.0)
            } else {
                f64::INFINITY
            };
            for driver in self.drivers {
                context.resistance(driver, ohms);
            }
            self.look = self.look.wrapping_add(1) % WATCH;
            self.looks = 0;
            context.timer(self.look, LOOK);
        }
        self.listen(context, quiet && self.sleeps);
    }

    fn listen(&mut self, context: &mut Context, asleep: bool) {
        let [high, low] = self.lines.map(|line| self.volts(context, line));
        let between = high - low;
        let range = self.spec.num("cmin", -2.0)..=self.spec.num("cmax", 7.0);
        let hears = range.contains(&((high + low) / 2.0));
        if between >= DOMINANT && self.powered && !hears {
            let since = *self.deaf_since.get_or_insert(context.t);
            if context.t - since >= JUDGE && !self.told[0] {
                self.told[0] = true;
                context.note(
                    Severity::Error,
                    "can-common-mode",
                    format!(
                        "the lines are at {:.1} V over this transceiver's ground, it hears between {:.0} V and {:.0} V: the grounds of the bus are too far apart; {}",
                        (high + low) / 2.0,
                        range.start(),
                        range.end(),
                        self.spec.source
                    ),
                );
            }
        }
        let heard = if !self.powered {
            None
        } else if asleep || !hears {
            Some(true)
        } else if between >= DOMINANT {
            Some(false)
        } else if between <= RECESSIVE {
            Some(true)
        } else {
            self.heard.or(Some(true))
        };
        if heard != self.heard {
            self.heard = heard;
            self.rxd.drive(context, heard);
        }
    }

    /// At the end of a dominant bit: what lies between the lines, by voltage and current.
    fn measure(&mut self, context: &mut Context) {
        // A line that had no time to settle says nothing.
        if !self.sending || context.t - self.low_since < 10 * LOOK {
            return;
        }
        let volts = context.volts(self.lines[0]) - context.volts(self.lines[1]);
        let amps = context.amps(self.drivers[0]).abs().max(1e-6);
        let (since, ohms, least) = self.judged.unwrap_or((context.t, f64::INFINITY, f64::INFINITY));
        let (ohms, least) = (ohms.min(volts.max(0.0) / amps), least.min(volts));
        self.judged = Some((since, ohms, least));
        if self.told[1] || context.t - since < JUDGE {
            return;
        }
        // 120 ohm at both ends make 60.
        let what = if ohms < 45.0 {
            format!("{ohms:.0} ohm lie between the lines, a sender only reaches {least:.2} V")
        } else if ohms > 70.0 && !self.leaves {
            format!("{ohms:.0} ohm lie between the lines instead of 60: a dominant bit fades slowly and echoes")
        } else {
            self.judged = None;
            return;
        };
        self.told[1] = true;
        let severity = if least < DRIVEN {
            Severity::Error
        } else {
            Severity::Warning
        };
        let rule = "ISO 11898-2: 120 ohm at both ends, 1.5 V dominant";
        context.note(severity, "can-termination", format!("{what}; {rule}"));
    }
}

impl Device for Transceiver {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        self.lines = [build.pin("CANH|H"), build.pin("CANL|L")];
        self.txd = build.pin("TXD|D|TX|DI");
        let receive = build.pin("RXD|R|RX|RO");
        let logic = match build.try_pin("VIO") {
            Some(pin) if self.spec.num("vio", 0.0) != 0.0 => pin,
            _ => self.supply,
        };
        self.sleeps = !build.has("RS|S|SILENT|SLNT");
        self.quiet = build.try_pin("RS|S|STB|STBY|SILENT|SLNT");
        let (min, max) = (self.spec.num("min", 3.0), self.spec.num("max", 3.6));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        // Its own current as a resistance: that cannot pull a lost supply below ground.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: (min + max) / 2.0 / self.spec.num("iq", 10e-3),
        });
        // An open TXD is recessive.
        build.add(ElementDef::Resistor {
            a: logic,
            b: self.txd,
            ohms: 50e3,
        });
        if let Some(quiet) = self.quiet {
            let open_is_quiet = self.spec.text("open", "low") == "high";
            build.add(ElementDef::Resistor {
                a: if open_is_quiet { logic } else { self.ground },
                b: quiet,
                ohms: 100e3,
            });
        }
        self.rxd = PushPull::new(build, receive, logic);
        self.drivers = [(self.supply, self.lines[0]), (self.lines[1], self.ground)].map(|(a, b)| {
            build.add(ElementDef::Resistor {
                a,
                b,
                ohms: f64::INFINITY,
            })
        });
        let rest = build.fresh();
        self.bias = build.add(ElementDef::Voltage {
            plus: rest,
            minus: self.ground,
            volts: 0.0,
        });
        for line in self.lines {
            build.add(ElementDef::Resistor {
                a: rest,
                b: line,
                ohms: INPUT_OHMS / 2.0,
            });
        }
        let plate = build.fresh();
        build.add(ElementDef::Resistor {
            a: self.lines[0],
            b: plate,
            ohms: INPUT_SERIES,
        });
        build.add(ElementDef::Capacitor {
            a: plate,
            b: self.lines[1],
            farads: INPUT_FARADS,
        });
        self.leaves = build.design.parts.iter().any(|part| {
            part.symbol.contains("Connector") && part.pins.iter().any(|pin| self.lines.contains(&pin.node))
        });
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.update(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == WATCH {
            if self.txd_low && !self.timed_out && context.t - self.low_since >= TIMEOUT {
                let releases = self.spec.num("release", 1.0) != 0.0;
                self.timed_out = releases;
                let then = if releases {
                    "the transceiver released the bus"
                } else {
                    "nobody else can send"
                };
                let source = &self.spec.source;
                context.note(
                    Severity::Error,
                    "can-dominant-timeout",
                    format!("TXD stayed low for 1 ms; {then}; {source}"),
                );
                self.update(context);
            }
            return;
        }
        // The board notices the new voltages; so do the other transceivers.
        if id == self.look && self.looks < LOOKS {
            self.looks += 1;
            context.timer(self.look, LOOK << self.looks);
        }
        self.update(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "transceiver", "up": self.powered, "sending": self.sending })
    }
}
