//! Maxim MAX6373 (WDO open drain) and MAX6374 (WDO push-pull) watchdog timers,
//! data sheet 19-1676 Rev 4 (6/10). All times are the minimum values.
//!
//! Some behaviour was not available from the data sheet text at hand. Each such
//! place says `Assumption` and is a choice of this model, not data sheet:
//! - Assumption: the startup delay begins when the setup time ends.
//! - Assumption: the startup delay does not start again after a WDO pulse; the
//!   watchdog timeout counts from the release of WDO.
//! - Assumption: an edge on WDI during the startup delay ends the delay and the
//!   normal timeout begins (the stricter reading).
//! - Assumption: WDI edges during a WDO pulse change nothing.
//! - Assumption: a change of SET releases WDO and starts over.
//! - Assumption: VIL is 0.2 VCC (VIH of 0.8 VCC is data sheet).
//! - Assumption: every swing of WDI counts, however short (no minimum width).
//! - Assumption: an unconnected WDI gives no edges, an unconnected SET pin is low.
//! - Assumption: below 2.5 V the part does nothing and WDO is released.
//! - Assumption: WDO has the output resistance of this simulator's other logic
//!   outputs and no leakage; VOL and leakage are not modelled from ratings.

use super::{Spec, boxed};
use crate::bus::{OpenDrain, PushPull};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps, SEC, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    let push_pull = match spec.kind.as_str() {
        "max6373" => false,
        "max6374" => true,
        _ => return None,
    };
    boxed(Watchdog {
        spec: spec.clone(),
        push_pull,
        supply: 0,
        ground: 0,
        input: 0,
        set: [0; 3],
        output: 0,
        open: None,
        push: None,
        current: 0,
        open_set: Vec::new(),
        open_input: false,
        wired_output: false,
        powered: false,
        code: 0,
        levels: [false; 4],
        phase: Phase::Off,
        due: NEVER,
        resets: 0,
    })
}

/// Startup delay and watchdog timeout for SET2 SET1 SET0 = 0 to 7. No delay:
/// it ends with the first edge on WDI. No entry: the watchdog is disabled.
const TABLE: [Option<(Option<Ps>, Ps)>; 8] = [
    Some((Some(3 * MS), 3 * MS)),
    Some((Some(3 * SEC), 3 * SEC)),
    Some((Some(60 * SEC), SEC)),
    None,
    Some((Some(200 * US), 30 * US)),
    Some((None, SEC)),
    Some((None, 10 * SEC)),
    Some((Some(60 * SEC), 10 * SEC)),
];
/// After power-up or a change of SET, WDI is not looked at: 300 us at most.
const SETUP: Ps = 300 * US;
/// Shortest WDO pulse of the two parts.
const PULSE_OPEN: Ps = 100 * MS;
const PULSE_PUSH: Ps = MS;
/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// A program that never feeds it would fill the list of findings.
const MOST_REPORTS: u32 = 100;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Off,
    Setup,
    Delay,
    FirstEdge,
    Watching,
    Pulse,
    Disabled,
}

struct Watchdog {
    spec: Spec,
    push_pull: bool,
    supply: NodeId,
    ground: NodeId,
    input: NodeId,
    set: [NodeId; 3],
    output: NodeId,
    open: Option<OpenDrain>,
    push: Option<PushPull>,
    current: ElId,
    open_set: Vec<&'static str>,
    open_input: bool,
    wired_output: bool,
    powered: bool,
    code: usize,
    /// Levels read at WDI and SET0 to SET2.
    levels: [bool; 4],
    phase: Phase,
    due: Ps,
    resets: u32,
}

impl Watchdog {
    fn arm(&mut self, context: &mut Context, wait: Ps) {
        self.due = context.t.saturating_add(wait);
        context.timer(0, wait);
    }

    /// WDO low while asserted.
    fn show(&self, context: &mut Context) {
        let asserted = self.phase == Phase::Pulse;
        if let Some(open) = self.open {
            open.low(context, asserted);
        }
        if let Some(push) = self.push {
            push.drive(context, self.powered.then_some(!asserted));
        }
    }

    /// The level of a pin, with the band between VIL and VIH keeping the last one.
    fn level(&self, context: &Context, node: NodeId, last: bool) -> bool {
        let supply = context.volts(self.supply) - context.volts(self.ground);
        let volts = context.volts(node) - context.volts(self.ground);
        if volts >= 0.8 * supply {
            true
        } else if volts <= 0.2 * supply {
            false
        } else {
            last
        }
    }

    fn start_over(&mut self, context: &mut Context) {
        self.phase = Phase::Setup;
        self.arm(context, SETUP);
        self.show(context);
    }

    fn look(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let powered = volts >= 2.5;
        context.load(self.current, if powered { 8e-6 } else { 0.0 }, volts);
        if !powered {
            if self.powered {
                self.powered = false;
                self.phase = Phase::Off;
                self.due = NEVER;
                self.show(context);
            }
            return;
        }
        let nodes = [self.input, self.set[0], self.set[1], self.set[2]];
        let old = self.levels;
        for (place, node) in nodes.into_iter().enumerate() {
            self.levels[place] = self.level(context, node, old[place]);
        }
        let code = (1..4).fold(0, |code, place| code | usize::from(self.levels[place]) << (place - 1));
        if !self.powered || code != self.code {
            self.powered = true;
            self.code = code;
            self.start_over(context);
        } else if self.levels[0] != old[0]
            && matches!(self.phase, Phase::Delay | Phase::FirstEdge | Phase::Watching)
            && let Some((_, timeout)) = TABLE[self.code]
        {
            self.phase = Phase::Watching;
            self.arm(context, timeout);
        }
    }

    fn wiring(&mut self, context: &mut Context) {
        if !self.open_set.is_empty() {
            context.note(
                Severity::Warning,
                "watchdog-set-open",
                format!(
                    "{} is not connected, so the timing is not defined; taken as low; {}",
                    self.open_set.join(", "),
                    self.spec.source
                ),
            );
            self.open_set.clear();
        }
        if std::mem::take(&mut self.open_input) && self.phase != Phase::Disabled {
            context.note(
                Severity::Warning,
                "watchdog-wdi-open",
                format!(
                    "WDI is not connected: nothing can feed the watchdog; {}",
                    self.spec.source
                ),
            );
        }
        let supply = context.volts(self.supply) - context.volts(self.ground);
        let output = context.volts(self.output) - context.volts(self.ground);
        if !self.push_pull && std::mem::take(&mut self.wired_output) && output < 0.8 * supply {
            context.note(
                Severity::Warning,
                "watchdog-no-pullup",
                format!(
                    "WDO is an open drain and nothing pulls it high: it reads low all the time; {}",
                    self.spec.source
                ),
            );
        }
    }

    fn elapsed(&mut self, context: &mut Context) {
        self.due = NEVER;
        match self.phase {
            Phase::Setup => {
                match TABLE[self.code] {
                    None => {
                        self.phase = Phase::Disabled;
                        context.note(
                            Severity::Note,
                            "watchdog-disabled",
                            format!("SET2 SET1 SET0 = 011 disables the watchdog; {}", self.spec.source),
                        );
                    }
                    Some((Some(delay), _)) => {
                        self.phase = Phase::Delay;
                        self.arm(context, delay);
                    }
                    Some((None, _)) => self.phase = Phase::FirstEdge,
                }
                self.wiring(context);
            }
            Phase::Delay | Phase::Watching => {
                let delayed = self.phase == Phase::Delay;
                let limit = TABLE[self.code].map_or(
                    NEVER,
                    |(delay, timeout)| {
                        if delayed { delay.unwrap_or(timeout) } else { timeout }
                    },
                );
                self.phase = Phase::Pulse;
                self.arm(context, if self.push_pull { PULSE_PUSH } else { PULSE_OPEN });
                self.show(context);
                self.resets = self.resets.saturating_add(1);
                if self.resets <= MOST_REPORTS {
                    context.note(
                        Severity::Warning,
                        "watchdog-reset",
                        format!(
                            "WDO asserted: no edge on WDI for {} s; {}",
                            limit as f64 * 1e-12,
                            self.spec.source
                        ),
                    );
                }
            }
            Phase::Pulse => {
                self.phase = Phase::Watching;
                if let Some((_, timeout)) = TABLE[self.code] {
                    self.arm(context, timeout);
                }
                self.show(context);
            }
            Phase::Off | Phase::FirstEdge | Phase::Disabled => {}
        }
    }
}

impl Device for Watchdog {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VCC|VDD|8");
        self.ground = build.pin("GND|2");
        let wired = |build: &Build, node: NodeId| build.design.nodes[node].pins > 1;
        self.input = build.pin("WDI|1");
        self.open_input = !wired(build, self.input);
        let names = [("SET0", "SET0|4"), ("SET1", "SET1|5"), ("SET2", "SET2|6")];
        for (place, (name, find)) in names.into_iter().enumerate() {
            self.set[place] = build.pin(find);
            if !wired(build, self.set[place]) {
                self.open_set.push(name);
            }
        }
        self.output = build.pin("WDO|WDO#|7");
        self.wired_output = wired(build, self.output);
        build.power(self.supply, self.ground, 2.5, 5.5, source.clone());
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        if self.push_pull {
            self.push = Some(PushPull::new(build, self.output, self.supply));
        } else {
            self.open = Some(OpenDrain::new(build, self.output));
        }
        let inputs = [
            ("WDI", self.input),
            ("SET0", self.set[0]),
            ("SET1", self.set[1]),
            ("SET2", self.set[2]),
        ];
        for (name, node) in inputs {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.2, 0.8),
                format!("{source}; VIL of 0.2 VCC is an assumption"),
            );
        }
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            self.look(context);
        } else if context.t == self.due {
            self.elapsed(context);
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        let phase = match self.phase {
            Phase::Off => "off",
            Phase::Setup => "setup",
            Phase::Delay => "startup delay",
            Phase::FirstEdge => "waiting for the first edge",
            Phase::Watching => "watching",
            Phase::Pulse => "reset",
            Phase::Disabled => "disabled",
        };
        let timeout = TABLE[self.code].map(|(_, timeout)| timeout as f64 * 1e-12);
        json!({
            "kind": "watchdog",
            "phase": phase,
            "wdo": self.phase == Phase::Pulse,
            "resets": self.resets,
            "set": self.code,
            "timeout": timeout,
        })
    }
}
