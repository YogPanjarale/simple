//! What keeps a lithium cell alive: the charger, the protection chip and its
//! pair of transistors in the negative lead.

use super::basic::{OPEN, fit};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps, US};
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "charger" => boxed(Charger::new(spec)),
        "protect" => boxed(Protector::new(spec)),
        "mos2" => boxed(TransistorPair {
            spec: spec.clone(),
            elements: [0; 2],
        }),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Off,
    Trickle,
    Charging,
    Full,
}

/// Resistance behind the PROG pin while it measures the resistor there.
const PROGRAM_OHMS: f64 = 5.0;

/// How often the charger looks at its cell. The time is a choice of this model.
const LOOK: Ps = 5 * MS;

/// Decides between the two limits of the charger. Its emission coefficient is
/// far below that of silicon, so 4.2 V stay 4.2 V within some millivolts.
const DECIDER: Diode = Diode {
    saturation: 1e-17,
    emission: 0.1,
    series: 0.0,
    breakdown: None,
};

/// Linear charger for one cell, such as the TP4056.
///
/// A current source carries the programmed current from the supply to a node
/// inside. From there it goes through one diode to the cell, or through
/// another one back to the supply as soon as the cell has its full voltage.
/// So the supply always gives exactly what the cell takes.
struct Charger {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    battery: NodeId,
    enable: Option<NodeId>,
    temperature: Option<NodeId>,
    current: ElId,
    output: ElId,
    clamp: ElId,
    clamp_volts: f64,
    quiescent: ElId,
    program: ElId,
    program_series: ElId,
    program_volts: f64,
    busy: Option<ElId>,
    done: Option<ElId>,
    phase: Phase,
    /// Current the resistor asks for, and the one that is set.
    asked: f64,
    limit: f64,
    /// Junction temperature in degrees Celsius.
    heat: f64,
    /// Looks in a row with little current, and with no resistor at PROG.
    low: u32,
    open: u32,
    told_open: bool,
    /// Share left by the limiter of a solar input, and the lowest input since the last look.
    weak: f64,
    input_low: f64,
    /// Since when TEMP is too low, and whether charging stands still for it.
    cold_since: Ps,
    cold: bool,
    told_heat: bool,
}

impl Charger {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            battery: 0,
            enable: None,
            temperature: None,
            current: 0,
            output: 0,
            clamp: 0,
            clamp_volts: 0.0,
            quiescent: 0,
            program: 0,
            program_series: 0,
            program_volts: 0.0,
            busy: None,
            done: None,
            phase: Phase::Off,
            asked: 0.0,
            limit: 0.0,
            heat: 25.0,
            low: 0,
            open: 0,
            told_open: false,
            told_heat: false,
            // A charger with an input floor starts gently, or it would pull a panel down at once.
            weak: if spec.opt("floor").is_some() { 0.01 } else { 1.0 },
            input_low: f64::INFINITY,
            cold_since: NEVER,
            cold: false,
        }
    }

    /// Takes current back while the input is below its floor, as the CN3065 does for a solar panel.
    fn hold_floor(&mut self, context: &mut Context) {
        let Some(floor) = self.spec.opt("floor") else {
            return;
        };
        let supply = self.supply_volts(context);
        self.input_low = self.input_low.min(supply);
        if supply < floor && self.limit > 0.0 && self.weak > 0.01 {
            self.weak = (self.weak * 0.93).max(0.01);
            self.limit *= 0.93;
            context.current(self.current, self.limit);
        }
    }

    /// TEMP below its share of VIN for a while stops charging (CN3065 Rev 1.0, page 9).
    fn too_cold_or_hot(&mut self, context: &mut Context, supply: f64) -> bool {
        let Some(node) = self.temperature else {
            return false;
        };
        let volts = context.volts(node) - context.volts(self.ground);
        // A grounded TEMP switches the check of the thermistor off.
        let Some(least) = self.spec.opt("temp") else {
            let share = volts / supply.max(0.1);
            return share > 0.1 && !(0.45..=0.80).contains(&share);
        };
        // Less than half a millivolt is ground.
        let bad = volts > 5e-4 && volts < least * supply;
        if bad == self.cold {
            self.cold_since = NEVER;
            return self.cold;
        }
        self.cold_since = self.cold_since.min(context.t);
        if context.t - self.cold_since >= (self.spec.num("temp_delay", 0.15) * 1e12) as Ps {
            self.cold = bad;
            self.cold_since = NEVER;
            if bad {
                context.note(
                    Severity::Warning,
                    "charge-temperature",
                    format!(
                        "charging is suspended because TEMP stayed below {:.0} % of VIN; {}",
                        least * 100.0,
                        self.spec.source
                    ),
                );
            }
        }
        self.cold
    }

    fn supply_volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    /// Keeps the end voltage right above ground although its source hangs on the supply.
    fn hold_end_voltage(&mut self, context: &mut Context) {
        let volts = self.spec.num("v", 4.2) - self.supply_volts(context);
        if (volts - self.clamp_volts).abs() > 1e-3 {
            self.clamp_volts = volts;
            context.voltage(self.clamp, volts);
        }
    }

    fn set_limit(&mut self, context: &mut Context, amps: f64) {
        if (amps - self.limit).abs() > 0.005 * self.limit {
            self.limit = amps;
            context.current(self.current, amps);
        }
    }

    fn set_program(&mut self, context: &mut Context, volts: f64) {
        if (volts - self.program_volts).abs() > 2e-3 {
            self.program_volts = volts;
            context.voltage(self.program, volts);
        }
    }

    fn enter(&mut self, context: &mut Context, phase: Phase) {
        if phase == self.phase {
            return;
        }
        self.phase = phase;
        self.low = 0;
        let charging = matches!(phase, Phase::Trickle | Phase::Charging);
        for (output, low) in [(self.busy, charging), (self.done, phase == Phase::Full)] {
            if let Some(output) = output {
                context.resistance(output, if low { self.spec.num("out", 60.0) } else { OPEN });
            }
        }
        let amps = if phase == Phase::Off {
            self.spec.num("off_iq", 55e-6)
        } else {
            self.spec.num("run_iq", 150e-6)
        };
        context.resistance(self.quiescent, 5.0 / amps);
        if !charging {
            self.set_limit(context, 0.0);
            self.set_program(context, 0.0);
        }
    }

    /// Reads the resistor at PROG with whatever voltage is on it.
    fn read_program(&mut self, context: &mut Context, powered: bool) {
        if self.program_volts > 0.05 {
            let amps = context.amps(self.program_series);
            let ohms = if amps > 1e-9 {
                (self.program_volts / amps - PROGRAM_OHMS).max(1.0)
            } else {
                1e9
            };
            self.asked = self.spec.num("gain", 1200.0) / ohms;
            // One look may fall on a bouncing contact: only two in a row count.
            self.open = if powered && self.asked < 1e-4 { self.open + 1 } else { 0 };
        } else if self.phase == Phase::Off && powered {
            self.set_program(context, self.spec.num("prog", 1.0));
        }
        if self.open >= 2 && !self.told_open {
            self.told_open = true;
            context.note(
                Severity::Warning,
                "charge-program-open",
                format!(
                    "charging is off because the resistor at PROG or ISET is open; {}",
                    self.spec.source
                ),
            );
        }
    }

    fn look(&mut self, context: &mut Context) {
        self.hold_end_voltage(context);
        let supply = self.supply_volts(context);
        let battery = context.volts(self.battery) - context.volts(self.ground);
        let amps = context.amps(self.output);
        let seconds = LOOK as f64 * 1e-12;
        if let Some(kelvin_per_watt) = self.spec.opt("rth") {
            // Package and copper follow with about one second.
            let lost = (supply - battery).max(0.0) * amps;
            self.heat += (25.0 + lost * kelvin_per_watt - self.heat) * seconds;
        }
        let powered = supply >= self.spec.num("uvlo", self.spec.num("min", 3.8));
        if let Some(floor) = self.spec.opt("floor") {
            // Recovery is gradual; dips act at once in `input`. These steps are
            // choices of this model, not data sheet timing.
            let step = if self.input_low.min(supply) < floor { 0.93 } else { 1.02 };
            self.weak = (self.weak * step).clamp(0.01, 1.0);
            self.input_low = supply;
        }
        self.read_program(context, powered);
        let wrong_temperature = self.too_cold_or_hot(context, supply);
        let enabled = self
            .enable
            .is_none_or(|node| context.volts(node) - context.volts(self.ground) >= 1.2);
        let room = supply - battery
            > if self.phase == Phase::Off {
                self.spec.num("wake", 0.1)
            } else {
                self.spec.num("sleep", 0.03)
            };
        if !(powered && enabled && room) || wrong_temperature || self.asked < 1e-4 {
            return self.enter(context, Phase::Off);
        }

        let precharge = self.spec.num("precharge", 2.9);
        match self.phase {
            Phase::Full if battery > self.spec.num("recharge", 4.05) => return,
            Phase::Charging if battery > precharge - self.spec.num("pre_hyst", 0.08) => {}
            _ if battery < precharge => self.enter(context, Phase::Trickle),
            _ => self.enter(context, Phase::Charging),
        }
        self.regulate(context, supply - battery, amps);
        let little = self.phase == Phase::Charging
            && battery > 4.1
            && self.weak > 0.99
            && amps < self.spec.num("term", 0.1) * self.asked;
        self.low = if little { self.low + 1 } else { 0 };
        if self.low >= 3 {
            self.enter(context, Phase::Full);
        }
    }

    /// Sets the current: a tenth for an empty cell, less when the chip is hot.
    fn regulate(&mut self, context: &mut Context, across: f64, amps: f64) {
        let share = if self.phase == Phase::Trickle { 0.1 } else { 1.0 };
        let hottest = self.spec.num("thermal", 145.0);
        let cooling = ((hottest - self.heat) / 10.0).clamp(0.02, 1.0);
        let most = self.spec.num("i", 1.0);
        if cooling < 1.0 && !self.told_heat {
            self.told_heat = true;
            context.note(
                Severity::Note,
                "charger-hot",
                format!(
                    "turns {:.1} W into heat and charges with less than the {:.0} mA its resistor asks for; {}",
                    across * amps,
                    self.asked * 1e3,
                    self.spec.source
                ),
            );
        } else if self.asked > 1.3 * most && !self.told_heat {
            self.told_heat = true;
            context.note(
                Severity::Warning,
                "charge-current",
                format!(
                    "the resistor at PROG or ISET asks for {:.1} A, the chip is made for {most} A; {}",
                    self.asked, self.spec.source
                ),
            );
        }
        // Close to the cell's voltage only the resistance of the transistor is left.
        let transistor = across.max(0.0) / self.spec.num("rds", 0.3);
        let wanted = (self.asked * share * cooling).min(1.3 * most).min(transistor) * self.weak;
        self.set_limit(context, wanted);
        let shown = (amps / self.asked).clamp(0.06, 1.0);
        self.set_program(context, self.spec.num("prog", 1.0) * shown);
    }
}

impl Device for Charger {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VIN|VDD|4");
        self.ground = build.pin("GND|VSS|3");
        self.battery = build.pin("BAT|VBAT|5");
        let (supply, ground) = (self.supply, self.ground);
        // No lower limit: without a plug its supply is meant to run empty.
        build.power(supply, ground, 0.0, self.spec.num("max", 8.0), self.spec.source.clone());
        let inside = build.fresh();
        self.current = build.add(ElementDef::Current {
            from: supply,
            to: inside,
            amps: 0.0,
        });
        self.output = build.add(ElementDef::Diode {
            anode: inside,
            cathode: self.battery,
            model: DECIDER,
        });
        build.limit(
            self.output,
            "output",
            Limit {
                amps: self.spec.num("i", 1.0),
                source: self.spec.source.clone(),
                ..Limit::default()
            },
        );
        let end = build.fresh();
        build.add(ElementDef::Diode {
            anode: inside,
            cathode: end,
            model: DECIDER,
        });
        self.clamp_volts = self.spec.num("v", 4.2);
        self.clamp = build.add(ElementDef::Voltage {
            plus: end,
            minus: supply,
            volts: self.clamp_volts,
        });
        self.quiescent = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: 5.0 / self.spec.num("off_iq", 55e-6),
        });
        if self.spec.opt("floor").is_some() {
            // The pass transistor cannot pull its input below the cell: what
            // the input cannot give goes back through here.
            build.add(ElementDef::Diode {
                anode: inside,
                cathode: supply,
                model: DECIDER,
            });
        }
        // The cell loses 2.5 uA into BAT while the charger sleeps.
        build.add(ElementDef::Resistor {
            a: self.battery,
            b: ground,
            ohms: 1.7e6,
        });
        let program_pin = build.pin("PROG|ISET|2");
        let program_inside = build.fresh();
        self.program = build.add(ElementDef::Voltage {
            plus: program_inside,
            minus: ground,
            volts: 0.0,
        });
        self.program_series = build.add(ElementDef::Resistor {
            a: program_inside,
            b: program_pin,
            ohms: PROGRAM_OHMS,
        });
        self.enable = build.try_pin("CE");
        self.temperature = build.try_pin("TEMP");
        let mut open_drain = |names: &str| {
            build.try_pin(names).map(|pin| {
                build.add(ElementDef::Resistor {
                    a: pin,
                    b: ground,
                    ohms: OPEN,
                })
            })
        };
        self.busy = open_drain("CHRG");
        self.done = open_drain("STDBY|DONE|STANDBY");
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.supply || node == self.ground {
            self.hold_end_voltage(context);
            self.hold_floor(context);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.look(context);
        context.timer(0, LOOK);
    }

    fn state(&self, seen: &Seen) -> Value {
        let phase = match self.phase {
            Phase::Off => "off",
            Phase::Trickle => "trickle",
            Phase::Charging => "charging",
            Phase::Full => "full",
        };
        let mut state = json!({ "kind": "charger", "phase": phase, "amps": seen.amps(self.output), "temp": self.heat });
        if self.spec.opt("floor").is_some() {
            state["input_scale"] = json!(self.weak);
        }
        state
    }
}

/// What the protection chip waits for, as places in `Protector::since`.
const TOO_FULL: usize = 0;
const TOO_EMPTY: usize = 1;
const TOO_MUCH: usize = 2;
const SHORT: usize = 3;
const FINE_AGAIN: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Trip {
    Empty,
    Current,
}

/// DW01A: watches one cell and opens the transistors in its negative lead.
struct Protector {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    sense: NodeId,
    /// High and low side of the gate outputs OD and OC.
    discharge_gate: [ElId; 2],
    charge_gate: [ElId; 2],
    /// Resistors inside from CS: to ground after too much current, so that CS
    /// falls once the load is gone; to the supply while the cell is empty.
    sense_pull: [ElId; 2],
    charge: bool,
    trip: Option<Trip>,
    since: [Ps; 5],
    /// The only timer that counts; earlier ones were set for another look.
    next_look: Ps,
}

/// The gate outputs are weak. No source: carried over from the proven model.
const GATE_OHMS: f64 = 3e3;

impl Protector {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            sense: 0,
            discharge_gate: [0; 2],
            charge_gate: [0; 2],
            sense_pull: [0; 2],
            charge: true,
            trip: None,
            since: [NEVER; 5],
            next_look: 0,
        }
    }

    /// True once a condition has held for `delay`.
    fn held(&mut self, which: usize, holds: bool, now: Ps, delay: Ps) -> bool {
        if !holds {
            self.since[which] = NEVER;
            return false;
        }
        self.since[which] = self.since[which].min(now);
        now - self.since[which] >= delay
    }

    fn watch_charging(&mut self, context: &mut Context, cell: f64, sense: f64) {
        let most = self.spec.num("ovp", 4.3);
        if self.charge {
            if self.held(TOO_FULL, cell > most, context.t, 80 * MS) {
                self.charge = false;
                context.note(
                    Severity::Warning,
                    "protection-overcharge",
                    format!(
                        "the cell reached {cell:.2} V, {most:.2} V is the limit: charging is cut off; {}",
                        self.spec.source
                    ),
                );
            }
        } else if cell < self.spec.num("ovr", 4.1) || sense > self.spec.num("oc", 0.15) && cell < most {
            // Drained enough, or a load draws through the diode of the closed transistor.
            self.charge = true;
            self.since[TOO_FULL] = NEVER;
        }
    }

    fn watch_discharging(&mut self, context: &mut Context, cell: f64, sense: f64) {
        let (now, least, most) = (context.t, self.spec.num("uvp", 2.4), self.spec.num("oc", 0.15));
        let Some(trip) = self.trip else {
            if self.held(TOO_EMPTY, cell < least, now, 40 * MS) {
                self.trip = Some(Trip::Empty);
                context.note(
                    Severity::Warning,
                    "protection-empty",
                    format!(
                        "the cell fell to {cell:.2} V: the board is cut off until a charger is connected; {}",
                        self.spec.source
                    ),
                );
                return;
            }
            let slow = self.held(TOO_MUCH, sense > most, now, 10 * MS);
            let fast = self.held(SHORT, sense > self.spec.num("sc", 1.35), now, 50 * US);
            if slow || fast {
                self.trip = Some(Trip::Current);
                context.note(
                    Severity::Error,
                    "protection-current",
                    format!(
                        "{sense:.2} V across the protection transistors, {most:.2} V is the limit: the board is cut off until the load is gone; {}",
                        self.spec.source
                    ),
                );
            }
            return;
        };
        let fine = match trip {
            Trip::Empty => cell > self.spec.num("uvr", 3.0) || cell > least && sense < -0.7,
            Trip::Current => sense < most,
        };
        if self.held(FINE_AGAIN, fine, now, MS) {
            self.trip = None;
            self.since = [NEVER; 5];
        }
    }

    fn look(&mut self, context: &mut Context) {
        let cell = context.volts(self.supply) - context.volts(self.ground);
        let sense = context.volts(self.sense) - context.volts(self.ground);
        let before = (self.trip, self.charge);
        // Below 1.5 V the chip does not work and starts over later.
        if cell < 1.5 {
            (self.trip, self.charge, self.since) = (None, true, [NEVER; 5]);
        } else {
            self.watch_charging(context, cell, sense);
            self.watch_discharging(context, cell, sense);
        }
        if before != (self.trip, self.charge) {
            for (gate, on) in [
                (self.discharge_gate, self.trip.is_none()),
                (self.charge_gate, self.charge),
            ] {
                context.resistance(gate[0], if on { GATE_OHMS } else { OPEN });
                context.resistance(gate[1], if on { OPEN } else { GATE_OHMS });
            }
            let pulls = [(Trip::Current, 20e3), (Trip::Empty, 300e3)];
            for (element, (trip, ohms)) in self.sense_pull.into_iter().zip(pulls) {
                context.resistance(element, if self.trip == Some(trip) { ohms } else { OPEN });
            }
        }
        // Running delays are watched closely, everything else at leisure.
        let delay = if self.since[SHORT] != NEVER {
            50 * US
        } else if self.since.iter().any(|&since| since != NEVER) {
            MS
        } else {
            20 * MS
        };
        self.next_look = context.t + delay;
        context.timer(0, delay);
    }
}

impl Device for Protector {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD|5");
        self.ground = build.pin("GND|VSS|6");
        self.sense = build.pin("CS|VM|2");
        let (supply, ground) = (self.supply, self.ground);
        build.power(
            supply,
            ground,
            0.0,
            self.spec.num("max", 10.0),
            self.spec.source.clone(),
        );
        let mut resistor = |a, b, ohms| build.add(ElementDef::Resistor { a, b, ohms });
        self.sense_pull = [resistor(self.sense, ground, OPEN), resistor(self.sense, supply, OPEN)];
        // 3 uA for the chip itself.
        resistor(supply, ground, 1.2e6);
        for (names, gate) in [
            ("OD|DO|1", &mut self.discharge_gate),
            ("OC|CO|3", &mut self.charge_gate),
        ] {
            let pin = build.pin(names);
            *gate = [supply, ground].map(|rail| {
                build.add(ElementDef::Resistor {
                    a: pin,
                    b: rail,
                    ohms: if rail == supply { GATE_OHMS } else { OPEN },
                })
            });
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        // A short circuit must not wait for the next look.
        let sense = context.volts(self.sense) - context.volts(self.ground);
        let new = |which: usize, limit: f64| self.since[which] == NEVER && sense > limit;
        if (node == self.sense || node == self.ground)
            && self.trip.is_none()
            && (new(TOO_MUCH, self.spec.num("oc", 0.15)) || new(SHORT, self.spec.num("sc", 1.35)))
        {
            self.look(context);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if context.t == self.next_look {
            self.look(context);
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        let why = match self.trip {
            None => "",
            Some(Trip::Empty) => "empty",
            Some(Trip::Current) => "current",
        };
        json!({ "kind": "protection", "discharge": self.trip.is_none(), "charge": self.charge, "why": why })
    }
}

/// Two N-channel transistors with a common drain in one package: FS8205A.
struct TransistorPair {
    spec: Spec,
    elements: [ElId; 2],
}

impl Device for TransistorPair {
    fn build(&mut self, build: &mut Build) {
        let drain = build.pin("D|D1|D2|D12");
        let threshold = self.spec.num("vt", 0.7);
        let (on_resistance, gate_volts) = self.spec.points("rds").first().copied().unwrap_or((0.025, 4.5));
        // Silicon diode for the size of these transistors.
        let (saturation, emission, series) = fit(&[(0.55, 6e-3), (0.65, 60e-3), (0.95, 6.0)], 1.3);
        for (element, (gate, source)) in self.elements.iter_mut().zip([("G1", "S1"), ("G2", "S2")]) {
            let (gate, source) = (build.pin(gate), build.pin(source));
            *element = build.add(ElementDef::Mosfet {
                drain,
                gate,
                source,
                model: Mosfet {
                    polarity: Polarity::N,
                    threshold,
                    transconductance: 1.0 / (on_resistance * (gate_volts - threshold)),
                    modulation: 0.01,
                    body: Diode {
                        saturation,
                        emission,
                        series,
                        breakdown: None,
                    },
                },
            });
            build.limit(
                *element,
                "transistor",
                Limit {
                    amps: self.spec.num("i", 6.0),
                    source: self.spec.source.clone(),
                    ..Limit::default()
                },
            );
        }
    }

    fn passive(&self) -> bool {
        true
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({ "amps": seen.amps(self.elements[0]) })
    }
}
