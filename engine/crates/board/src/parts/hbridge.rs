//! Dual H-bridges with MOSFET outputs: DRV8833 (TI SLVSAR1E) and TB6612FNG (Toshiba data sheet).
//!
//! Every output is two switches with their body diodes, so a winding whose switches all open
//! keeps its current through the diodes. Not modelled: dead time, thermal shutdown, and the
//! supply current of a chopper, which takes less from VM than the winding carries.

use super::basic::fit;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, US};
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "drv8833" => boxed(HBridge::new(spec, Family::Drv8833)),
        "tb6612" => boxed(HBridge::new(spec, Family::Tb6612)),
        _ => None,
    }
}

/// The diode that a MOSFET has from source to drain: 0.7 V at 0.1 A, 1.1 V at 1.5 A
/// (typical; neither data sheet gives the curve).
fn body_diode(build: &mut Build, anode: NodeId, cathode: NodeId) {
    let (saturation, emission, series) = fit(&[(0.6, 1e-2), (0.72, 0.1), (1.1, 1.5)], 1.3);
    build.add(ElementDef::Diode {
        anode,
        cathode,
        model: Diode {
            saturation,
            emission,
            series,
            breakdown: None,
        },
    });
}

/// While an output is on, its current is looked at this often.
const TICK: Ps = 100 * US;
/// Over-current has to last this long (DRV8833, deglitch time), and the bridge tries again
/// after this long (protection period).
const DEGLITCH: Ps = 4 * US;
const RETRY: Ps = 1350 * US;
/// The DRV8833 chops when the voltage at its sense pin reaches this.
const TRIP_VOLTS: f64 = 0.2;

const FIRST: u32 = 0;
const LOOK: u32 = 1;
const GLITCH: u32 = 2; // and 3
const AGAIN: u32 = 4; // and 5

#[derive(Clone, Copy, PartialEq, Debug)]
enum Family {
    Drv8833,
    Tb6612,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Side {
    /// Both switches open.
    #[default]
    Off,
    High,
    Low,
}

#[derive(Default)]
struct Half {
    out: NodeId,
    high: ElId,
    low: ElId,
    /// Stands for the high switch while the current is limited.
    source: Option<ElId>,
    side: Side,
    /// Amperes of the source.
    amps: f64,
}

#[derive(Default)]
struct Bridge {
    halves: [Half; 2],
    inputs: [NodeId; 2],
    pwm: NodeId,
    sense: NodeId,
    /// Current that the sense resistor allows, while it is being limited.
    limit: Option<f64>,
    /// An over-current is being waited out; after it, the bridge is switched off.
    suspect: bool,
    tripped: bool,
    told: bool,
}

struct HBridge {
    family: Family,
    spec: Spec,
    name: String,
    ground: NodeId,
    motor: NodeId,
    logic: NodeId,
    /// nSLEEP or STBY.
    enable: NodeId,
    enable_open: bool,
    fault: Option<ElId>,
    regulator: Option<ElId>,
    idle: ElId,
    idle_amps: f64,
    bridges: [Bridge; 2],
    ticking: bool,
}

impl HBridge {
    fn new(spec: &Spec, family: Family) -> Self {
        Self {
            family,
            spec: spec.clone(),
            name: String::new(),
            ground: 0,
            motor: 0,
            logic: 0,
            enable: 0,
            enable_open: false,
            fault: None,
            regulator: None,
            idle: 0,
            idle_amps: 0.0,
            bridges: Default::default(),
            ticking: false,
        }
    }

    fn ron(&self) -> (f64, f64) {
        // High and low side, typical at 25 degrees.
        let (high, low) = match self.family {
            Family::Drv8833 => (0.2, 0.16),
            Family::Tb6612 => (0.25, 0.25),
        };
        (self.spec.num("ronh", high), self.spec.num("ronl", low))
    }

    fn volts(&self, context: &Context, node: NodeId) -> f64 {
        context.volts(node) - context.volts(self.ground)
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        let threshold = match self.family {
            // VIL 0.7 V, VIH 2 V.
            Family::Drv8833 => 1.35,
            Family::Tb6612 => 0.5 * self.volts(context, self.logic).max(1.0),
        };
        self.volts(context, node) >= threshold
    }

    fn powered(&self, context: &Context) -> bool {
        match self.family {
            Family::Drv8833 => self.volts(context, self.motor) >= 2.7,
            Family::Tb6612 => self.volts(context, self.motor) >= 2.5 && self.volts(context, self.logic) >= 2.7,
        }
    }

    /// The truth table of the data sheet for one bridge.
    fn wanted(&self, context: &Context, bridge: &Bridge) -> [Side; 2] {
        let [one, two] = bridge.inputs.map(|pin| self.high(context, pin));
        let brake = [Side::Low, Side::Low];
        let forward = [Side::High, Side::Low];
        let backward = [Side::Low, Side::High];
        match self.family {
            Family::Drv8833 => match (one, two) {
                (false, false) => [Side::Off; 2],
                (true, false) => forward,
                (false, true) => backward,
                (true, true) => brake,
            },
            Family::Tb6612 => match (one, two, self.high(context, bridge.pwm)) {
                (false, false, _) => [Side::Off; 2],
                (true, true, _) | (_, _, false) => brake,
                (true, false, true) => forward,
                (false, true, true) => backward,
            },
        }
    }

    /// Current that flows through the closed switch of an output.
    fn through(context: &Context, half: &Half) -> f64 {
        match half.side {
            Side::Off => 0.0,
            Side::High if half.amps > 0.0 => 0.0,
            Side::High => context.amps(half.high).abs(),
            Side::Low => context.amps(half.low).abs(),
        }
    }

    /// Switches the bridge off if a current above the trip level lasted.
    fn protect(&mut self, context: &mut Context, index: usize, lasted: bool) {
        // A module project that names no level gets the 2 A of the rule for the chip.
        let preset = if self.spec.num("module", 0.0) != 0.0 { 2.0 } else { 0.0 };
        let trip = self.spec.num("trip", preset);
        if trip <= 0.0 || self.bridges[index].tripped {
            return;
        }
        let amps = self.bridges[index]
            .halves
            .iter()
            .map(|half| Self::through(context, half))
            .fold(0.0, f64::max);
        let bridge = &mut self.bridges[index];
        if amps <= trip {
            bridge.suspect = false;
        } else if !bridge.suspect {
            bridge.suspect = true;
            context.timer(GLITCH + index as u32, DEGLITCH);
        } else if lasted {
            bridge.suspect = false;
            bridge.tripped = true;
            context.timer(AGAIN + index as u32, RETRY);
            if !std::mem::replace(&mut bridge.told, true) {
                context.note(
                    Severity::Error,
                    "over-current",
                    format!(
                        "bridge {} of {} carried {amps:.2} A: it switches off above {trip} A, pulls nFAULT low and tries again after 1.35 ms; {}",
                        ["A", "B"][index],
                        self.name,
                        self.spec.source
                    ),
                );
            }
        }
    }

    /// The current limit of the sense resistor: at 0.2 V across it the chopper holds the
    /// current there. It is modelled as its mean, a current source in place of the high switch.
    fn regulate(&mut self, context: &Context, index: usize, wanted: [Side; 2]) {
        let motor = self.volts(context, self.motor);
        let sense = self.volts(context, self.bridges[index].sense);
        let resistance = self.ron().0;
        let bridge = &mut self.bridges[index];
        let driving = wanted.iter().position(|side| *side == Side::High);
        let Some(driving) = driving.filter(|_| wanted.contains(&Side::Low)) else {
            bridge.limit = None;
            return;
        };
        let half = &bridge.halves[driving];
        if half.source.is_none() || half.side != Side::High {
            bridge.limit = None;
            return;
        }
        match bridge.limit {
            None => {
                let amps = context.amps(half.high).abs();
                if sense > 1.02 * TRIP_VOLTS && amps > 0.0 {
                    bridge.limit = Some(amps * TRIP_VOLTS / sense);
                }
            }
            // The load asks for less than the limit: the output rises to where the switch
            // alone would have it.
            Some(amps) => {
                let output = context.volts(half.out) - context.volts(self.ground);
                if output > motor - amps * resistance + 0.02 {
                    bridge.limit = None;
                }
            }
        }
    }

    fn look(&mut self, context: &mut Context, lasted: Option<usize>) {
        let powered = self.powered(context);
        let awake = powered
            && match self.family {
                // 0.5 V is asleep, 2.5 V awake.
                Family::Drv8833 => self.volts(context, self.enable) >= 1.5,
                Family::Tb6612 => self.high(context, self.enable),
            };
        for index in 0..2 {
            self.protect(context, index, lasted == Some(index));
            let bridge = &self.bridges[index];
            let wanted = if awake && !bridge.tripped {
                self.wanted(context, bridge)
            } else {
                [Side::Off; 2]
            };
            self.regulate(context, index, wanted);
            let (ron_high, ron_low) = self.ron();
            let bridge = &mut self.bridges[index];
            for (half, side) in bridge.halves.iter_mut().zip(wanted) {
                let amps = match bridge.limit {
                    Some(amps) if side == Side::High => amps,
                    _ => 0.0,
                };
                if side == half.side && (amps - half.amps).abs() < 1e-6 {
                    continue;
                }
                (half.side, half.amps) = (side, amps);
                let when = |on: bool, ohms| if on { ohms } else { f64::INFINITY };
                context.resistance(half.high, when(side == Side::High && amps == 0.0, ron_high));
                context.resistance(half.low, when(side == Side::Low, ron_low));
                if let Some(source) = half.source {
                    context.current(source, amps);
                }
            }
        }
        if let Some(fault) = self.fault {
            let low = powered && self.bridges.iter().any(|bridge| bridge.tripped);
            context.resistance(fault, if low { 30.0 } else { f64::INFINITY });
        }
        if let Some(regulator) = self.regulator {
            context.voltage(regulator, if awake { 3.3 } else { 0.0 });
        }
        // Own supply current: 1.7 mA awake and 1.6 uA asleep (DRV8833), 1.1 mA and 1 uA (TB6612).
        let amps = match (self.family, awake) {
            (Family::Drv8833, true) => 1.7e-3,
            (Family::Drv8833, false) => 1.6e-6,
            (Family::Tb6612, true) => 1.1e-3,
            (Family::Tb6612, false) => 1e-6,
        };
        if amps != self.idle_amps {
            self.idle_amps = amps;
            context.load(self.idle, amps, self.volts(context, self.motor));
        }
        let on = self
            .bridges
            .iter()
            .any(|bridge| bridge.halves.iter().any(|half| half.side != Side::Off));
        if on && !self.ticking {
            self.ticking = true;
            context.timer(LOOK, TICK);
        }
    }
}

impl Device for HBridge {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        let drv = self.family == Family::Drv8833;
        self.ground = build.pin("GND|PGND1|PGND2|PGND");
        self.motor = if drv {
            build.pin("VM|VCC")
        } else {
            build.pin("VM1|VM|VM2|VM3")
        };
        self.logic = if drv { self.motor } else { build.pin("VCC") };
        if drv {
            build.power(self.motor, self.ground, 2.7, 10.8, source.clone());
        } else {
            build.power(self.motor, self.ground, 2.5, 13.5, source.clone());
            build.power(self.logic, self.ground, 2.7, 5.5, source.clone());
        }
        let ground = self.ground;
        let logic = self.logic;
        let levels = |high: f64, low: f64| match drv {
            true => Levels::Volts(low, high),
            false => Levels::Supply(0.3, 0.7),
        };
        let enable_name = if drv { "nSLEEP" } else { "STBY" };
        let enable = build.try_pin(if drv { "NSLEEP|SLEEP|SLP|EEP" } else { "STBY" });
        self.enable_open = enable.is_none_or(|node| build.design.nodes[node].pins <= 1);
        self.enable = enable.unwrap_or_else(|| build.fresh());
        let pull = |build: &mut Build, pin, ohms| {
            build.add(ElementDef::Resistor {
                a: pin,
                b: ground,
                ohms,
            });
        };
        // TI SLVSAR1E page 6: 500 kohm inside to ground.
        pull(build, self.enable, if drv { 500e3 } else { 200e3 });
        // Some modules pull the pin up to their motor supply.
        if let Some(ohms) = self.spec.opt("sleeppull") {
            build.add(ElementDef::Resistor {
                a: self.motor,
                b: self.enable,
                ohms,
            });
        }
        if !self.enable_open {
            build.logic(
                enable_name,
                self.enable,
                logic,
                ground,
                levels(2.5, 0.5),
                source.clone(),
            );
        }
        // With a pull-up the open pin is no mistake.
        self.enable_open &= self.spec.opt("sleeppull").is_none();
        let names: [[&str; 6]; 2] = if drv {
            [
                ["AIN1|IN1", "AIN2|IN2", "", "AOUT1|OUT1", "AOUT2|OUT2", "AISEN"],
                ["BIN1|IN3", "BIN2|IN4", "", "BOUT1|OUT3", "BOUT2|OUT4", "BISEN"],
            ]
        } else {
            [
                ["AIN1", "AIN2", "PWMA", "AO1|A01", "AO2|A02", ""],
                ["BIN1", "BIN2", "PWMB", "BO1|B01", "BO2|B02", ""],
            ]
        };

        // Current per bridge: 1.5 A RMS (DRV8833), 1.2 A on average (TB6612FNG).
        let rated = self.spec.num("i", if drv { 1.5 } else { 1.2 });
        for (index, [one, two, pwm, out1, out2, sense]) in names.into_iter().enumerate() {
            let mut inputs = [one, two, pwm].into_iter().filter(|name| !name.is_empty()).map(|name| {
                let node = build.pin(name);
                pull(build, node, if drv { 150e3 } else { 200e3 });
                let short = name.split('|').next().unwrap_or(name);
                build.logic(short, node, logic, ground, levels(2.0, 0.7), source.clone());
                node
            });
            let nodes: Vec<_> = inputs.by_ref().collect();
            let sense = (!sense.is_empty()).then(|| build.try_pin(sense)).flatten();
            if let Some(node) = sense
                && build.design.nodes[node].pins <= 1
            {
                build.notes.push(format!(
                    "{}: the sense pin of bridge {} is not connected, so its outputs cannot sink; it goes to ground or to a resistor",
                    self.name,
                    ["A", "B"][index]
                ));
            }
            let sense = sense.unwrap_or(ground);
            let halves = [out1, out2].map(|name| {
                let out = build.pin(name);
                let open = |a, b| ElementDef::Resistor {
                    a,
                    b,
                    ohms: f64::INFINITY,
                };
                let high = build.add(open(self.motor, out));
                let low = build.add(open(out, sense));
                body_diode(build, out, self.motor);
                body_diode(build, ground, out);
                pull(build, out, 1e6);
                let source = (sense != ground).then(|| {
                    build.add(ElementDef::Current {
                        from: self.motor,
                        to: out,
                        amps: 0.0,
                    })
                });
                build.limit(
                    low,
                    ["bridge A", "bridge B"][index],
                    Limit {
                        amps: rated,
                        source: self.spec.source.clone(),
                        ..Limit::default()
                    },
                );
                Half {
                    out,
                    high,
                    low,
                    source,
                    ..Half::default()
                }
            });
            self.bridges[index] = Bridge {
                halves,
                inputs: [nodes[0], nodes[1]],
                pwm: nodes.get(2).copied().unwrap_or(0),
                sense,
                ..Bridge::default()
            };
        }
        self.idle = build.add(ElementDef::Resistor {
            a: self.motor,
            b: ground,
            ohms: f64::INFINITY,
        });
        if drv {
            if let Some(node) = build.try_pin("NFAULT|FAULT|FLT|ULT") {
                self.fault = Some(build.add(ElementDef::Resistor {
                    a: node,
                    b: ground,
                    ohms: f64::INFINITY,
                }));
            }
            // The 3.3 V of the internal regulator, often used to hold nSLEEP high.
            if let Some(node) = build.try_pin("VINT") {
                let inside = build.fresh();
                self.regulator = Some(build.add(ElementDef::Regulated {
                    output: inside,
                    reference: ground,
                    supply: self.motor,
                    volts: 0.0,
                }));
                build.add(ElementDef::Resistor {
                    a: inside,
                    b: node,
                    ohms: 10.0,
                });
            }
        }
        build.timer(FIRST, US);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context, None);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        let mut lasted = None;
        match id {
            FIRST => {
                if self.enable_open {
                    let (pin, state) = match self.family {
                        Family::Drv8833 => ("nSLEEP", "asleep"),
                        Family::Tb6612 => ("STBY", "in standby"),
                    };
                    context.note(
                        Severity::Warning,
                        "input-open",
                        format!(
                            "{pin} of {} is not connected: its pull-down keeps the driver {state}; {}",
                            self.name, self.spec.source
                        ),
                    );
                }
            }
            LOOK => self.ticking = false,
            AGAIN.. => self.bridges[(id - AGAIN) as usize].tripped = false,
            _ => {
                let index = (id - GLITCH) as usize;
                // Nothing to wait out any more.
                if !self.bridges[index].suspect {
                    return;
                }
                lasted = Some(index);
            }
        }
        self.look(context, lasted);
    }

    fn state(&self, seen: &Seen) -> Value {
        // Current from the first output into the load.
        let amps = |bridge: &Bridge| {
            let half = &bridge.halves[0];
            seen.amps(half.high) - seen.amps(half.low) + half.source.map_or(0.0, |source| seen.amps(source))
        };
        json!({
            "kind": "driver",
            "on": self.bridges.iter().any(|bridge| bridge.halves.iter().any(|half| half.side != Side::Off)),
            "fault": self.bridges.iter().any(|bridge| bridge.tripped),
            "limiting": self.bridges.iter().any(|bridge| bridge.limit.is_some()),
            "amps": [amps(&self.bridges[0]), amps(&self.bridges[1])],
        })
    }
}
