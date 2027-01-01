//! A relay with two changeover contacts and a bare coil.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "dpdt" => boxed(Dpdt::new(spec)),
        _ => None,
    }
}

const OPEN: f64 = f64::INFINITY;
const MOVE: u32 = 0;
const CALL_OFF: u32 = 1;
/// A gap in the coil current shorter than this changes nothing: its inductance, for which the data
/// sheets give no number, carries the current over it. Own choice.
const GAP: Ps = 100 * US;

/// Without settings the numbers are these. The KS2E-M-DC5 is sold as comparable to Panasonic's
/// DS2E-M-DC5V, whose data these are: 62.5 ohm, pulls in at 70 % of 5 V and drops at 10 %, within
/// 10 ms and 5 ms; 50 milliohm a contact, 2 A. Settings: `ohm`, `pull` and `drop` in volts,
/// `operate` and `release` in seconds, `i` in amperes, `henries` of the coil (none unless given),
/// `guided` for contacts that are mechanically linked.
struct Dpdt {
    ohms: f64,
    pull: f64,
    drop: f64,
    operate: f64,
    release: f64,
    amps: f64,
    henries: f64,
    guided: bool,
    source: String,
    /// Where the current of the coil shows as a voltage: across its resistance.
    coil: [NodeId; 2],
    /// Of each half, common to NC and common to NO.
    contacts: [[ElId; 2]; 2],
    on: bool,
    /// When the armature will have moved.
    due: Option<Ps>,
    welded: bool,
    told: bool,
}

impl Dpdt {
    fn new(spec: &Spec) -> Self {
        Self {
            ohms: spec.num("ohm", 62.5),
            pull: spec.num("pull", 3.5),
            drop: spec.num("drop", 0.5),
            operate: spec.num("operate", 10e-3),
            release: spec.num("release", 5e-3),
            amps: spec.num("i", 2.0),
            henries: spec.num("henries", 0.0),
            guided: spec.num("guided", 0.0) != 0.0,
            source: if spec.source.is_empty() || spec.by == "project settings" {
                "Panasonic DS2E data sheet, a relay of the same kind".into()
            } else {
                spec.source.clone()
            },
            coil: [0; 2],
            contacts: [[0; 2]; 2],
            on: false,
            due: None,
            welded: false,
            told: false,
        }
    }

    /// The coil has no polarity.
    fn pulled(&self, context: &Context) -> bool {
        let volts = (context.volts(self.coil[0]) - context.volts(self.coil[1])).abs();
        volts >= if self.on { self.drop } else { self.pull }
    }

    fn look(&mut self, context: &mut Context) {
        if self.pulled(context) == self.on {
            // The move is called off, unless the gap is over in a moment.
            if self.due.is_some() {
                context.timer(CALL_OFF, GAP);
            }
        } else if self.due.is_none() {
            let delay = (if self.on { self.release } else { self.operate } * 1e12) as Ps;
            self.due = Some(context.t + delay);
            context.timer(MOVE, delay);
        }
    }

    /// Puts the contacts where the armature and a weld leave them.
    fn place(&self, context: &mut Context) {
        for (half, [closed, open]) in self.contacts.into_iter().enumerate() {
            // A welded make contact stays closed. Mechanically linked contacts hold the others too.
            let on = self.on || (self.welded && (half == 0 || self.guided));
            context.resistance(closed, if on { OPEN } else { CONTACT_OHMS });
            context.resistance(open, if on { CONTACT_OHMS } else { OPEN });
        }
    }
}

const CONTACT_OHMS: f64 = 0.05;

impl Device for Dpdt {
    fn build(&mut self, build: &mut Build) {
        let [first, second] = [build.pin("COIL1"), build.pin("COIL2")];
        self.coil = [first, second];
        if self.henries > 0.0 {
            let middle = build.fresh();
            build.inputs.push(middle);
            build.add(ElementDef::Coil {
                a: first,
                b: middle,
                henries: self.henries,
            });
            self.coil[0] = middle;
        }
        build.add(ElementDef::Resistor {
            a: self.coil[0],
            b: second,
            ohms: self.ohms,
        });
        for (half, names) in [["P1", "NC1", "NO1"], ["P2", "NC2", "NO2"]].into_iter().enumerate() {
            let [common, closed, open] = names.map(|name| build.pin(name));
            for (k, (end, ohms)) in [(closed, CONTACT_OHMS), (open, OPEN)].into_iter().enumerate() {
                self.contacts[half][k] = build.add(ElementDef::Resistor {
                    a: common,
                    b: end,
                    ohms,
                });
                build.limit(
                    self.contacts[half][k],
                    "contact",
                    Limit {
                        amps: self.amps,
                        source: self.source.clone(),
                        ..Limit::default()
                    },
                );
            }
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        let on = self.pulled(context);
        if id == CALL_OFF {
            if on == self.on {
                self.due = None;
            }
            return;
        }
        match self.due {
            None => return self.look(context),
            // The timer of a move that was called off.
            Some(due) if context.t < due => return,
            Some(_) => {}
        }
        if on == self.on {
            // Just now in a gap: look again after it.
            self.due = Some(context.t + GAP);
            context.timer(MOVE, GAP);
            return;
        }
        self.due = None;
        self.on = on;
        if !on && self.welded && !std::mem::replace(&mut self.told, true) {
            context.note(
                Severity::Error,
                "relay-welded",
                "the coil has no current, but a make contact stays closed: it is welded",
            );
        }
        self.place(context);
    }

    fn command(&mut self, _context: &mut Context, name: &str, _value: &Value) -> Result<(), String> {
        if name != "weld" {
            return Err(format!("understands weld, not {name:?}"));
        }
        // The contact welds where it is closed, now or the next time.
        self.welded = true;
        self.told = false;
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "dpdt", "on": self.on, "welded": self.welded })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Design, Registry, Session, Sidecar};
    use serde_json::json;
    use silicon::chip::Chip;

    fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
        None
    }

    /// A relay with the numbers of TE's RT424024 (data sheet RT2, Rev. 0511, page 1), its coil
    /// switched by V1, a resistor from each make contact to ground.
    fn relay(settings: &[(&str, &str)]) -> Session {
        let text = "V1 24V Symbol=Simulation_SPICE:VDC: 1=24V 2=GND\n\
            SW1 SW Symbol=Switch:SW_SPST: 1=24V 2=COIL\n\
            K1 RT424024: COIL1=COIL COIL2=GND P1=24V NC1=B1 NO1=M1 P2=24V NC2=B2 NO2=M2\n\
            R4 100k: COIL GND\nR1 1k: M1 GND\nR2 1k: M2 GND\nR3 1k: B2 GND\n";
        let mut side = Sidecar::default();
        let part = side.parts.entry("K1".into()).or_default();
        let given = [
            ("kind", "dpdt"),
            ("ohm", "1440"),
            ("pull", "16.8"),
            ("drop", "2.4"),
            ("operate", "8m"),
            ("release", "6m"),
        ];
        for (key, value) in given.iter().chain(settings) {
            part.insert(key.to_string(), value.to_string());
        }
        let switch = side.parts.entry("SW1".into()).or_default();
        switch.extend([("closed", "0"), ("bounce", "0")].map(|(k, v)| (k.to_string(), v.to_string())));
        let registry: Registry<'static> = &no_chips;
        Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
    }

    fn act(session: &mut Session, part: &str, name: &str) {
        session.command(&json!({"part": part, "do": name})).unwrap();
    }

    /// The board looks at the voltages between its steps, as often as a running chip would.
    fn go(session: &mut Session, milliseconds: f64) {
        for _ in 0..(milliseconds * 20.0).round() as u32 {
            session.run(50e-6).unwrap();
        }
    }

    fn made(session: &Session, net: &str) -> bool {
        session.board.net_volts(net).unwrap() > 20.0
    }

    #[test]
    fn it_operates_and_releases_in_the_time_given() {
        let mut s = relay(&[]);
        go(&mut s, 10.0);
        act(&mut s, "SW1", "press");
        go(&mut s, 7.8);
        assert!(!made(&s, "M1"));
        go(&mut s, 0.5);
        assert!(made(&s, "M1") && made(&s, "M2"));
        act(&mut s, "SW1", "release");
        go(&mut s, 5.8);
        assert!(made(&s, "M1"));
        go(&mut s, 0.5);
        assert!(!made(&s, "M1") && made(&s, "B2"));
    }

    #[test]
    fn a_short_gap_does_not_release_it() {
        let mut s = relay(&[]);
        act(&mut s, "SW1", "press");
        go(&mut s, 20.0);
        for _ in 0..5 {
            act(&mut s, "SW1", "release");
            go(&mut s, 1.0);
            act(&mut s, "SW1", "press");
            go(&mut s, 3.0);
            assert!(made(&s, "M1"));
        }
        // Gaps of microseconds while it pulls in, as a self test makes them, do not hold it back.
        act(&mut s, "SW1", "release");
        go(&mut s, 20.0);
        act(&mut s, "SW1", "press");
        for _ in 0..4 {
            go(&mut s, 3.0);
            s.command(&json!({"part": "SW1", "do": "release"})).unwrap();
            s.run(10e-6).unwrap();
            s.command(&json!({"part": "SW1", "do": "press"})).unwrap();
        }
        assert!(made(&s, "M1"));
        // And the gaps before do not shorten the release.
        act(&mut s, "SW1", "release");
        go(&mut s, 5.8);
        assert!(made(&s, "M1"));
    }

    #[test]
    fn a_weld_holds_one_contact_or_all_linked_ones() {
        for (guided, other) in [("0", false), ("1", true)] {
            let mut s = relay(&[("guided", guided)]);
            act(&mut s, "SW1", "press");
            go(&mut s, 20.0);
            act(&mut s, "K1", "weld");
            act(&mut s, "SW1", "release");
            go(&mut s, 20.0);
            assert!(made(&s, "M1"));
            assert_eq!(made(&s, "M2"), other);
            // The break contact of the other half is closed only if that half came back.
            assert_eq!(made(&s, "B2"), !other);
            assert!(s.board.findings.iter().any(|f| f.code == "relay-welded"));
        }
    }

    #[test]
    fn an_inductance_delays_the_current() {
        // 14.4 H on 1440 ohm: 16.8 of 24 V after 10 ms * ln(1 / 0.3) = 12 ms, then 8 ms to move.
        let mut s = relay(&[("henries", "14.4")]);
        act(&mut s, "SW1", "press");
        go(&mut s, 18.0);
        assert!(!made(&s, "M1"));
        go(&mut s, 4.0);
        assert!(made(&s, "M1"));
    }
}
