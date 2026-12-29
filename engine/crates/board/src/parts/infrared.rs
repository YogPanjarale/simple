//! Infrared remote control and receiver. The receiver is a demodulating module such as the
//! VS1838B: it takes the 38 kHz carrier away and its output is low during a burst.
//!
//! The frames are those of the NEC protocol: 9 ms burst, 4.5 ms pause, address, its
//! complement, command and its complement, each lowest bit first, and a last burst. A bit is
//! a burst of 562.5 us and a pause of 562.5 us (0) or 1687.5 us (1). While a key is held, a
//! burst of 9 ms, a pause of 2.25 ms and one of 562.5 us repeat every 108 ms.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};
use std::collections::VecDeque;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "irreceiver" => boxed(Receiver::default()),
        "irremote" => boxed(Remote::new(spec)),
        _ => None,
    }
}

/// The keys of the remote and their commands, from the public docs of the part. Its
/// address is 0.
const KEYS: [(&str, u8); 21] = [
    ("Power", 162),
    ("Menu", 226),
    ("Test", 34),
    ("Plus", 2),
    ("Back", 194),
    ("Previous", 224),
    ("Play", 168),
    ("Next", 144),
    ("0", 104),
    ("Minus", 152),
    ("C", 176),
    ("1", 48),
    ("2", 24),
    ("3", 122),
    ("4", 16),
    ("5", 56),
    ("6", 90),
    ("7", 66),
    ("8", 74),
    ("9", 82),
    // The same key under the sign that is printed on it.
    ("+", 2),
];

/// The unit of all NEC times.
const UNIT: Ps = 562_500_000;
/// From the start of a frame to the start of the next.
const PERIOD: Ps = 108 * MS;

/// Bursts and pauses of a whole frame, a burst first.
fn frame(command: u8) -> VecDeque<Ps> {
    let mut times = VecDeque::from([9 * MS, 4500 * US]);
    for byte in [0, 0xff, command, !command] {
        for bit in 0..8 {
            times.extend([UNIT, if byte >> bit & 1 != 0 { 3 * UNIT } else { UNIT }]);
        }
    }
    times.push_back(UNIT);
    times
}

#[derive(Default)]
struct Receiver {
    supply: NodeId,
    ground: NodeId,
    output: PushPull,
    /// Bursts and pauses still to come.
    times: VecDeque<Ps>,
    low: bool,
    /// The key that is down, and one pressed that was not sent yet.
    held: Option<u8>,
    waiting: Option<u8>,
    /// A timer is on its way.
    busy: bool,
    started: Ps,
    /// Frames sent, repeats not counted, and the command of the last one.
    frames: u64,
    command: Option<u8>,
}

const EDGE: u32 = 0;
const SLOT: u32 = 1;

impl Receiver {
    fn drive(&self, context: &mut Context) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 2.7;
        self.output.drive(context, powered.then_some(!self.low));
    }

    fn start(&mut self, context: &mut Context, times: VecDeque<Ps>) {
        self.times = times;
        self.started = context.t;
        self.busy = true;
        self.low = false;
        self.edge(context);
    }

    fn send(&mut self, context: &mut Context, command: u8) {
        self.frames += 1;
        self.command = Some(command);
        self.start(context, frame(command));
    }

    fn edge(&mut self, context: &mut Context) {
        match self.times.pop_front() {
            Some(time) => {
                self.low = !self.low;
                context.timer(EDGE, time);
            }
            None => {
                self.low = false;
                context.timer(SLOT, (self.started + PERIOD).saturating_sub(context.t));
            }
        }
        self.drive(context);
    }
}

impl Device for Receiver {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        let pin = build.pin("DAT|OUT");
        build.power(self.supply, self.ground, 2.7, 5.5, "VS1838B data sheet".into());
        self.output = PushPull::new(build, pin, self.supply);
        build.timer(SLOT, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.drive(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == EDGE {
            return self.edge(context);
        }
        self.busy = false;
        if let Some(command) = self.waiting.take() {
            self.send(context, command);
        } else if self.held.is_some() && self.command.is_some() {
            self.start(context, VecDeque::from([9 * MS, 2250 * US, UNIT]));
        } else {
            self.drive(context);
        }
    }

    /// `hold` is a key going down, `release` its end, `send` one frame of its own.
    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let command = value.as_u64().and_then(|number| u8::try_from(number).ok());
        match (name, command) {
            ("hold" | "send", Some(command)) => {
                self.held = (name == "hold").then_some(command);
                if self.busy {
                    self.waiting = Some(command);
                } else {
                    self.send(context, command);
                }
            }
            ("release", _) => self.held = None,
            _ => {
                return Err(format!(
                    "understands send with a command of 0 to 255, not {name:?} {value}"
                ));
            }
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "irreceiver", "frames": self.frames, "command": self.command })
    }
}

/// Sends nothing by itself: it tells every receiver of its list which key went down.
struct Remote {
    receivers: Vec<String>,
    key: Option<&'static str>,
}

impl Remote {
    fn new(spec: &Spec) -> Self {
        let receivers = spec.text("to", "").split(',').filter(|name| !name.is_empty());
        Self {
            receivers: receivers.map(str::to_owned).collect(),
            key: None,
        }
    }
}

impl Device for Remote {
    fn build(&mut self, _build: &mut Build) {}

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "press" => {
                let found = KEYS.iter().find(|key| value.as_str() == Some(key.0));
                let &(key, command) = found.ok_or_else(|| format!("has no key {value}"))?;
                self.key = Some(key);
                for receiver in &self.receivers {
                    context.tell(receiver, "hold", json!(command));
                }
            }
            "release" => {
                self.key = None;
                for receiver in &self.receivers {
                    context.tell(receiver, "release", Value::Null);
                }
            }
            _ => {
                return Err(format!(
                    "understands press with the name of a key and release, not {name:?}"
                ));
            }
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "irremote", "key": self.key })
    }
}
