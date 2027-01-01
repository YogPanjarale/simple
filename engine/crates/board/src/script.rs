//! Test scripts for whole boards, and campaigns that run one script against many deliberate
//! defects.
//!
//! ```json
//! {"name": "the button wakes the memory", "steps": [
//!   {"expect": {"serial": {"U1": "up"}, "within": "200ms"}},
//!   {"tap": "SW2"},
//!   {"set": {"RV1": {"turn": 0.5}}},
//!   {"do": {"part": "J1", "do": "unplug"}},
//!   {"wait": "50ms"},
//!   {"expect": {
//!     "within": "1s",
//!     "volts": {"3V3": [3.2, 3.4]},
//!     "state": {"D3": {"light": [0.1, 1]}},
//!     "findings": "none"}}
//! ]}
//! ```
//!
//! An `expect` with `"at": "3s"` is looked at from that time of the script on, beside the steps,
//! wherever it stands in the list; the steps do not wait for it. `within` counts from `at`.
//! `{"ramp": {"part": "J1", "do": "volts", "to": 2, "over": "300ms"}}` moves the voltage of a
//! supply from what it is set to into `to` (0 to 60 V) in that time, and the steps go on at once.
//! Another command for the voltage of the same supply ends the ramp.
//!
//! `press`, `release` and `tap` take a part or a list of them, `do` and `fault` any command of
//! `Session::command`, `findings` also a list of codes. `"screen": {"M1": {"lit": [0.01, 0.5],
//! "at": [0, 0, 128, 64]}}` is the share of lit pixels in a part of a display. `within` keeps looking that long.

use crate::board::{Board, Status};
use crate::design::NodeId;
use crate::device::Picture;
use crate::faults::{describe, seconds};
use crate::session::{Session, text};
use serde_json::{Map, Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

/// How often a waiting expectation looks again.
const LOOK: Ps = MS;

/// How long a finger stays on a button, in seconds.
const TAP: f64 = 0.06;

/// Runs the whole script.
pub fn run(session: &mut Session, script: &Value) -> Result<Value, String> {
    let mut play = Play::new(script)?;
    play.run(session, Ps::MAX)?;
    Ok(play.result(session))
}

/// A script on its way, for a page that shows the board while it plays.
pub struct Play {
    script: Value,
    /// What became of each step; null while it is not over.
    done: Vec<Value>,
    /// The next step in order.
    next: usize,
    passed: bool,
    seen: Seen,
    /// When the step that has begun ends, or an expectation gives up.
    end: Option<Ps>,
    /// The board's time at which the script began.
    start: Option<Ps>,
    /// Expectations with a time of their own that are not over.
    beside: Vec<Timed>,
    ramps: Vec<Ramp>,
}

/// An expectation with `at`: step number and the script's time it runs from and to.
struct Timed {
    step: usize,
    from: Ps,
    to: Ps,
}

/// A supply on its way to another voltage.
struct Ramp {
    part: String,
    from: f64,
    to: f64,
    began: Ps,
    ends: Ps,
    /// When it is set the next time.
    next: Ps,
}

impl Ramp {
    /// Small steps, at most two hundred of them and none shorter than a millisecond.
    fn pace(&self) -> Ps {
        ((self.ends - self.began) / 200).max(MS)
    }

    fn volts(&self, t: Ps) -> f64 {
        if t >= self.ends {
            return self.to;
        }
        let share = (t - self.began) as f64 / (self.ends - self.began) as f64;
        self.from + (self.to - self.from) * share
    }
}

fn duration(value: &Value) -> Option<Ps> {
    seconds(value)
        .filter(|seconds| seconds.is_finite() && (0.0..=1e6).contains(seconds))
        .map(|seconds| (seconds * 1e12).round() as Ps)
}

/// An expectation that has a time of its own.
fn timed(step: &Value) -> bool {
    !step["expect"]["at"].is_null()
}

impl Play {
    pub fn new(script: &Value) -> Result<Self, String> {
        let steps = script["steps"].as_array().ok_or("a test script needs steps")?;
        let mut beside = Vec::new();
        for (step, expect) in steps.iter().enumerate().filter(|(_, step)| timed(step)) {
            let expect = &expect["expect"];
            let read =
                |key: &str| duration(&expect[key]).ok_or_else(|| format!("expect: {key} {} is no time", expect[key]));
            let from = read("at")?;
            let within = if expect["within"].is_null() { 0 } else { read("within")? };
            beside.push(Timed {
                step,
                from,
                to: from.saturating_add(within),
            });
        }
        Ok(Self {
            script: script.clone(),
            done: Vec::new(),
            next: 0,
            passed: true,
            seen: Seen::default(),
            end: None,
            start: None,
            beside,
            ramps: Vec::new(),
        })
    }

    pub fn finished(&self) -> bool {
        self.failed() || (self.next == self.steps().len() && self.beside.is_empty() && self.ramps.is_empty())
    }

    fn failed(&self) -> bool {
        !self.passed && self.script["go_on"] != json!(true)
    }

    fn steps(&self) -> &[Value] {
        self.script["steps"].as_array().map_or(&[], Vec::as_slice)
    }

    /// Goes on until this time of the board or the end of the script, whatever comes first.
    pub fn run(&mut self, session: &mut Session, until: Ps) -> Result<(), String> {
        let start = *self.start.get_or_insert(session.board.t);
        while !self.finished() {
            self.ramp(session)?;
            // The steps in order, as far as they go at this moment.
            let mut wake = self.order(session)?;
            if self.failed() {
                break;
            }
            wake = wake.min(self.look_beside(session, start)?);
            wake = self.ramps.iter().map(|ramp| ramp.next).fold(wake, Ps::min);
            if self.finished() || session.board.t >= until {
                break;
            }
            session.board.run(wake.min(until))?;
        }
        Ok(())
    }

    /// Runs the steps that are due and answers when the one that is not over wants to be seen.
    fn order(&mut self, session: &mut Session) -> Result<Ps, String> {
        while self.next < self.steps().len() && !self.failed() {
            let step = self.steps()[self.next].clone();
            if timed(&step) {
                self.next += 1;
                continue;
            }
            let (what, argument) = step
                .as_object()
                .and_then(|step| step.iter().next())
                .ok_or_else(|| format!("step {step} should be one word with its value"))?;
            let end = match self.end {
                Some(end) => end,
                None => {
                    let lasts = match what.as_str() {
                        "ramp" => self.begin_ramp(session, argument)?,
                        _ => {
                            self.overrule(what, argument);
                            begin(session, what, argument)?
                        }
                    };
                    session.board.t.saturating_add(lasts)
                }
            };
            self.end = Some(end);
            let mut why = Vec::new();
            if what == "expect" {
                why = self.seen.look(session, argument)?;
                if why.is_empty() {
                    self.seen.accept();
                } else if session.board.t < end {
                    return Ok(end.min(session.board.t + LOOK));
                }
            } else {
                if session.board.t < end {
                    return Ok(end);
                }
                if what == "tap" {
                    each(session, argument, "release")?;
                }
            }
            self.end = None;
            self.record(session, self.next, why);
            self.next += 1;
        }
        Ok(Ps::MAX)
    }

    /// Looks at the expectations with their own time and answers when they want to be seen again.
    fn look_beside(&mut self, session: &mut Session, start: Ps) -> Result<Ps, String> {
        let mut wake = Ps::MAX;
        let mut at = 0;
        while at < self.beside.len() && !self.failed() {
            let (step, from, to) = {
                let one = &self.beside[at];
                (one.step, start.saturating_add(one.from), start.saturating_add(one.to))
            };
            let t = session.board.t;
            if t < from {
                wake = wake.min(from);
                at += 1;
                continue;
            }
            let why = self.seen.look(session, &self.steps()[step]["expect"].clone())?;
            if why.is_empty() {
                self.seen.accept();
            } else if t < to {
                wake = wake.min(to.min(t + LOOK));
                at += 1;
                continue;
            }
            self.beside.remove(at);
            self.record(session, step, why);
        }
        Ok(wake)
    }

    fn record(&mut self, session: &Session, index: usize, why: Vec<String>) {
        let step = self.steps()[index].clone();
        self.passed &= why.is_empty();
        let mut entry = json!({
            "step": step,
            "t": session.board.t as f64 * 1e-12,
            "ok": why.is_empty(),
            "why": why,
        });
        if let Some(have) = observed(session, &entry["step"]["expect"]) {
            entry["have"] = have;
        }
        if self.done.len() <= index {
            self.done.resize(index + 1, Value::Null);
        }
        self.done[index] = entry;
    }

    fn begin_ramp(&mut self, session: &mut Session, argument: &Value) -> Result<Ps, String> {
        let part = argument["part"]
            .as_str()
            .ok_or("ramp: it needs the \"part\" that is a supply")?;
        if argument["do"] != "volts" {
            return Err(format!(
                "ramp: only the voltage can be ramped, \"do\": \"volts\", not {}",
                argument["do"]
            ));
        }
        let to = argument["to"]
            .as_f64()
            .filter(|to| (0.0..=60.0).contains(to))
            .ok_or_else(|| format!("ramp: \"to\" is a number of volts from 0 to 60, not {}", argument["to"]))?;
        let over = duration(&argument["over"]).ok_or_else(|| format!("ramp: over {} is no time", argument["over"]))?;
        let state = &session.states()[part];
        if state["kind"] != "source" || state["regulator"] == json!(true) {
            return Err(format!("ramp: {part} is no supply with a voltage to set"));
        }
        let from = state["volts"].as_f64().ok_or("ramp: the supply gives no voltage")?;
        self.ramps.retain(|ramp| ramp.part != part);
        let now = session.board.t;
        let mut ramp = Ramp {
            part: part.into(),
            from,
            to,
            began: now,
            ends: now.saturating_add(over),
            next: now,
        };
        if over == 0 {
            session.command(&json!({ "part": part, "do": "volts", "value": to }))?;
        } else {
            ramp.next = ramp.ends.min(now + ramp.pace());
            self.ramps.push(ramp);
        }
        Ok(0)
    }

    /// Sets each supply that is on a ramp and due.
    fn ramp(&mut self, session: &mut Session) -> Result<(), String> {
        let t = session.board.t;
        for ramp in self.ramps.iter_mut().filter(|ramp| ramp.next <= t) {
            session.command(&json!({ "part": ramp.part, "do": "volts", "value": ramp.volts(t) }))?;
            ramp.next = ramp.ends.min(t + ramp.pace());
        }
        self.ramps.retain(|ramp| ramp.ends > t);
        Ok(())
    }

    /// A step that sets the voltage of a supply ends its ramp.
    fn overrule(&mut self, what: &str, argument: &Value) {
        let one = std::slice::from_ref(argument);
        match what {
            "do" => {
                for command in argument.as_array().map_or(one, Vec::as_slice) {
                    if command["do"] == "volts" {
                        self.ramps.retain(|ramp| command["part"] != json!(ramp.part));
                    }
                }
            }
            "set" => self.ramps.retain(|ramp| argument[&ramp.part]["volts"].is_null()),
            _ => {}
        }
    }

    pub fn result(&self, session: &Session) -> Value {
        let codes: BTreeSet<_> = warnings(session).into_iter().map(|(code, _)| code).collect();
        let mut result = json!({
            "name": self.script["name"],
            "finished": self.finished(),
            "passed": self.passed,
            "t": session.board.t as f64 * 1e-12,
            "step": self.next,
            "steps": self.done,
            "findings": codes,
        });
        // A page asks again and again while the script plays.
        if self.finished() {
            result["coverage"] = coverage(&session.board, self.steps());
        }
        result
    }
}

/// What the board has where an expectation asks for a state or a voltage.
fn observed(session: &Session, want: &Value) -> Option<Value> {
    let mut have = Map::new();
    if let Some(parts) = want["state"].as_object() {
        let states = session.states();
        let seen: Map<_, _> = parts
            .iter()
            .map(|(part, values)| {
                let now = values.as_object().into_iter().flatten();
                let now: Map<_, _> = now.map(|(key, _)| (key.clone(), states[part][key].clone())).collect();
                (part.clone(), Value::Object(now))
            })
            .collect();
        have.insert("state".into(), Value::Object(seen));
    }
    if let Some(nets) = want["volts"].as_object() {
        let seen = nets
            .keys()
            .map(|net| (net.clone(), json!(session.board.net_volts(net))));
        have.insert("volts".into(), Value::Object(seen.collect()));
    }
    (!have.is_empty()).then_some(Value::Object(have))
}

fn keys(value: &Value) -> impl Iterator<Item = String> + '_ {
    value.as_object().into_iter().flatten().map(|(key, _)| key.clone())
}

/// Which parts the expectations of all the steps look at, see the top of this file.
fn coverage(board: &Board, steps: &[Value]) -> Value {
    let (mut named, mut operated, mut measured) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new());
    for (what, argument) in steps.iter().filter_map(Value::as_object).flatten() {
        let list = argument
            .as_array()
            .map_or(std::slice::from_ref(argument), Vec::as_slice);
        match what.as_str() {
            "expect" => {
                for key in ["state", "serial", "screen"] {
                    named.extend(keys(&argument[key]));
                }
                for net in keys(&argument["volts"]) {
                    if let Some(node) = board.design.find(&net).filter(|&node| !board.is_ground(node)) {
                        measured.insert(node, net);
                    }
                }
            }
            "press" | "release" | "tap" => operated.extend(list.iter().map(text)),
            "set" | "send" => operated.extend(keys(argument)),
            "ramp" => operated.extend(std::iter::once(text(&argument["part"]))),
            // A fault that the script itself puts in is not a use of the part.
            "do" => operated.extend(
                list.iter()
                    .filter(|command| command["do"] != "fault")
                    .map(|command| text(&command["part"])),
            ),
            _ => {}
        }
    }
    let supplies = supply_nets(board);
    let design = &board.design;
    let (mut checked, mut used, mut never, mut no_behaviour) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut volts = Map::new();
    for (index, part) in design.parts.iter().enumerate() {
        if part.inside.is_some() {
            continue;
        }
        // A module is one part to the reader, with all that is inside.
        let members: Vec<usize> = (0..design.parts.len())
            .filter(|&other| other == index || design.parts[other].inside == Some(index))
            .collect();
        let silent = |&member: &usize| match board.placed[member].status {
            Status::Open | Status::Dnp | Status::Module => true,
            _ => {
                let capacitor = board.placed[member]
                    .spec
                    .as_ref()
                    .is_some_and(|spec| spec.kind == "capacitor");
                let pins = &design.parts[member].pins;
                capacitor
                    && pins.iter().any(|pin| board.is_ground(pin.node))
                    && pins
                        .iter()
                        .all(|pin| board.is_ground(pin.node) || supplies.contains(&pin.node))
            }
        };
        let is_in = |ids: &BTreeSet<String>| members.iter().any(|&member| ids.contains(&design.parts[member].id));
        let nets: BTreeSet<&String> = members
            .iter()
            .flat_map(|&member| &design.parts[member].pins)
            .filter_map(|pin| measured.get(&pin.node))
            .collect();
        let id = &part.id;
        if members.iter().all(silent) {
            no_behaviour.push(id);
        } else if is_in(&named) {
            checked.push(id);
        } else if !nets.is_empty() {
            volts.insert(id.clone(), json!(nets));
        } else if is_in(&operated) {
            used.push(id);
        } else {
            never.push(id);
        }
    }
    json!({
        "checked": checked,
        "volts": volts,
        "used": used,
        "never": never,
        "no_behaviour": no_behaviour,
    })
}

/// Nets that power something.
fn supply_nets(board: &Board) -> BTreeSet<NodeId> {
    let mut nets: BTreeSet<NodeId> = board.supplies.iter().map(|supply| supply.vdd).collect();
    let rails = board.rails.iter().filter_map(|(name, _)| name.strip_prefix("PWR_"));
    nets.extend(rails.filter_map(|net| board.design.find(net)));
    for (part, placed) in board.design.parts.iter().zip(&board.placed) {
        let kind = placed.spec.as_ref().map_or("", |spec| spec.kind.as_str());
        if matches!(kind, "source" | "ldo" | "battery" | "charger" | "protect" | "converter") {
            nets.extend(part.pins.iter().map(|pin| pin.node));
        }
    }
    nets
}

/// Does what a step says and returns how long it lasts at most.
fn begin(session: &mut Session, what: &str, argument: &Value) -> Result<Ps, String> {
    let mut lasts = 0.0;
    match what {
        "wait" => lasts = seconds(argument).ok_or_else(|| format!("wait: {argument} is no time"))?,
        "expect" => lasts = seconds(&argument["within"]).unwrap_or(0.0),
        "press" | "release" => each(session, argument, what)?,
        "tap" => {
            each(session, argument, "press")?;
            lasts = TAP;
        }
        "set" => {
            for (part, values) in argument.as_object().into_iter().flatten() {
                for (name, value) in values.as_object().into_iter().flatten() {
                    session.command(&json!({ "part": part, "do": name, "value": value }))?;
                }
            }
        }
        "send" => {
            for (part, text) in argument.as_object().into_iter().flatten() {
                session.command(&json!({ "part": part, "do": "send", "text": text }))?;
            }
        }
        "do" | "fault" => {
            let commands = argument.as_array().cloned().unwrap_or_else(|| vec![argument.clone()]);
            for mut command in commands {
                if what == "fault" {
                    command["do"] = json!("fault");
                }
                session.command(&command)?;
            }
        }
        // Fault campaigns end here; a single run goes on.
        "stop" => {}
        word => return Err(format!("unknown step {word:?}")),
    }
    if !lasts.is_finite() || lasts < 0.0 {
        return Err(format!("{what}: {lasts} s is no length of time"));
    }
    Ok((lasts * 1e12) as Ps)
}

fn each(session: &mut Session, parts: &Value, what: &str) -> Result<(), String> {
    let one = std::slice::from_ref(parts);
    for part in parts.as_array().map_or(one, Vec::as_slice) {
        session.command(&json!({ "part": text(part), "do": what }))?;
    }
    Ok(())
}

/// Findings that are more than a note.
fn warnings(session: &Session) -> Vec<(&'static str, String)> {
    session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .map(|finding| (finding.code, finding.message.clone()))
        .collect()
}

/// `[low, high]` or a single number, which has to fit within 1 %.
fn fits(want: &Value, number: f64) -> bool {
    match want {
        Value::Array(ends) => {
            let end = |index: usize| ends.get(index).and_then(Value::as_f64);
            end(0).is_none_or(|low| number >= low) && end(1).is_none_or(|high| number <= high)
        }
        want => want
            .as_f64()
            .is_some_and(|want| (number - want).abs() <= 0.01 * want.abs()),
    }
}

/// Share of the pixels that are lit in `[x, y, width, height]`, or in the whole picture.
fn lit(picture: &Value, at: &Value) -> Option<f64> {
    let rows = picture.as_array()?;
    let side = |index: usize, all: usize| at.get(index).and_then(Value::as_u64).map_or(all, |side| side as usize);
    let (x, y, height) = (side(0, 0), side(1, 0), side(3, rows.len()));
    let (mut all, mut lit) = (0, 0);
    for row in rows.iter().skip(y).take(height) {
        for pixel in row.as_str()?.chars().skip(x).take(side(2, usize::MAX)) {
            all += 1;
            lit += (pixel == '#') as usize;
        }
    }
    (all > 0).then(|| lit as f64 / all as f64)
}

/// A colour picture as rows of `#` and `.`: lit is what has a colour of half strength or more.
fn rows(picture: &Picture) -> Value {
    let lines = picture.rgb.chunks_exact(3 * picture.width as usize);
    let row = |line: &[u8]| {
        line.as_chunks::<3>()
            .0
            .iter()
            .map(|pixel| {
                if pixel.iter().any(|&part| part >= 128) {
                    '#'
                } else {
                    '.'
                }
            })
            .collect::<String>()
    };
    lines.map(row).collect()
}

/// Every key of `want` is in `have` with a fitting value.
fn matches(want: &Value, have: &Value) -> bool {
    match (want, have) {
        (Value::Object(want), have) => want.iter().all(|(key, value)| matches(value, &have[key])),
        (want, Value::Number(have)) => fits(want, have.as_f64().unwrap_or(f64::NAN)),
        (Value::Array(want), Value::Array(have)) => {
            want.len() == have.len() && want.iter().zip(have).all(|(want, have)| matches(want, have))
        }
        (Value::String(want), Value::String(have)) => have.contains(want.as_str()),
        (want, have) => want == have,
    }
}

/// How far earlier expectations have read into the text of each part: texts have to come in
/// the order of the script.
#[derive(Default)]
struct Seen {
    serial: BTreeMap<String, usize>,
    /// Positions right after the matches of the last look.
    next: Vec<(String, usize)>,
}

impl Seen {
    fn accept(&mut self) {
        self.serial.extend(self.next.drain(..));
    }

    /// What does not hold at this moment.
    fn look(&mut self, session: &Session, want: &Value) -> Result<Vec<String>, String> {
        self.next.clear();
        let mut why = Vec::new();
        for (key, conditions) in want.as_object().ok_or("expect needs a list of conditions")? {
            let list = || conditions.as_object().into_iter().flatten();
            match key.as_str() {
                "within" | "at" => {}
                "serial" => {
                    for (part, want) in list() {
                        why.extend(self.serial(session, part, &text(want)));
                    }
                }
                "volts" => {
                    for (net, want) in list() {
                        let volts = session
                            .board
                            .net_volts(net)
                            .ok_or_else(|| format!("expect: no net called {net}"))?;
                        if !fits(want, volts) {
                            why.push(format!("{net} is at {volts:.3} V, not {want}"));
                        }
                    }
                }
                "state" => {
                    let have = session.states();
                    for (part, want) in list() {
                        if have[part].is_null() {
                            return Err(format!("expect: {part} has no state"));
                        }
                        if !matches(want, &have[part]) {
                            why.push(format!("{part} is {}, not {want}", have[part]));
                        }
                    }
                }
                "screen" => {
                    let states = session.states();
                    for (part, want) in list() {
                        if states[part]["kind"] != "display" {
                            return Err(format!("expect: {part} is no display"));
                        }
                        // Without power it has no picture.
                        // A colour screen keeps its picture apart from its state.
                        let colour = session.picture(part).map(|picture| rows(&picture));
                        let picture = colour.as_ref().unwrap_or(&states[part]["picture"]);
                        let shown = lit(picture, &want["at"]).unwrap_or(0.0);
                        if !fits(&want["lit"], shown) {
                            why.push(format!("{part}: {:.1} % of the pixels are lit", 100.0 * shown));
                        }
                    }
                }
                "findings" => {
                    let have = warnings(session);
                    match conditions {
                        Value::Array(codes) => why.extend(
                            codes
                                .iter()
                                .map(text)
                                .filter(|code| !have.iter().any(|(known, _)| known == code))
                                .map(|code| format!("no finding {code}")),
                        ),
                        _ => why.extend(have.iter().map(|(code, message)| format!("{code}: {message}"))),
                    }
                }
                key => return Err(format!("unknown expectation {key:?}")),
            }
        }
        Ok(why)
    }

    fn serial(&mut self, session: &Session, part: &str, want: &str) -> Option<String> {
        let sent: String = session
            .board
            .console
            .iter()
            .filter(|line| line.part == part)
            .map(|line| line.text.as_str())
            .collect();
        if sent.is_empty() {
            return Some(format!("{part} has sent nothing"));
        }
        let from = self.serial.get(part).copied().unwrap_or(0);
        if let Some(at) = sent[from..].find(want) {
            self.next.push((part.into(), from + at + want.len()));
            return None;
        }
        let length = sent.chars().count();
        let tail: String = sent.chars().skip(length.saturating_sub(120)).collect();
        Some(format!("{part} did not send {want:?}; the last it sent is {tail:?}"))
    }
}

/// Opens the board with these faults added. Every run of a campaign starts from there.
pub type Open<'a> = &'a (dyn Fn(&[Value]) -> Result<Session, String> + Sync);

/// Runs a script once on the good board and once per fault. A fault is `caught` when the
/// script fails, `seen` when only the simulator's own checks notice something new, `missed`
/// when nobody does, and an `error` when there is no answer.
pub fn campaign(open: Open, script: &Value, faults: &[Value], workers: usize) -> Result<Value, String> {
    let good = run(&mut open(&[])?, script)?;
    if good["passed"] != json!(true) {
        let failed = good["steps"]
            .as_array()
            .and_then(|steps| steps.iter().find(|step| step["ok"] == json!(false)));
        return Err(format!(
            "the script fails without any fault: {}",
            failed.unwrap_or(&Value::Null)
        ));
    }
    let results = many(faults, workers, |fault| {
        let mut session = open(std::slice::from_ref(fault))?;
        run(&mut session, script)
    });
    let mut count = Map::new();
    let mut list = Vec::new();
    for (fault, result) in faults.iter().zip(results) {
        let mut entry = json!({ "fault": describe(fault), "spec": fault });
        let verdict = match result {
            Err(error) => {
                entry["why"] = json!([error]);
                "error"
            }
            Ok(result) => {
                let known = good["findings"].as_array().unwrap();
                let found = result["findings"].as_array().unwrap();
                let new: Vec<_> = found.iter().filter(|code| !known.contains(code)).collect();
                entry["findings"] = json!(new);
                entry["t"] = result["t"].clone();
                if result["passed"] != json!(true) {
                    let mut steps = result["steps"].as_array().unwrap().iter();
                    entry["why"] = steps.find(|step| step["ok"] == json!(false)).unwrap()["why"].clone();
                    "caught"
                } else if !new.is_empty() {
                    "seen"
                } else {
                    "missed"
                }
            }
        };
        entry["verdict"] = json!(verdict);
        let number = count.get(verdict).and_then(Value::as_u64).unwrap_or(0);
        count.insert(verdict.into(), json!(number + 1));
        list.push(entry);
    }
    Ok(json!({ "script": script["name"], "count": count, "faults": list }))
}

/// Results in the order of the input, whoever finishes first.
fn many<T: Sync, R: Send>(list: &[T], workers: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if workers <= 1 {
        return list.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers.min(list.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = list.get(index) else { return mine };
                        mine.push((index, work(item)));
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().expect("a run of the campaign panicked"))
            .collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Design, Sidecar};

    fn no_chips(_name: &str) -> Option<Box<dyn silicon::chip::Chip>> {
        None
    }

    /// A supply of 5 V with a resistor across it.
    fn board() -> Session {
        let text = "V1 5V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\nR1 1k: IN GND\n";
        Session::new(Design::from_text(text).unwrap(), &Sidecar::default(), &no_chips).unwrap()
    }

    fn supply(session: &Session) -> f64 {
        session.board.net_volts("IN").unwrap()
    }

    #[test]
    fn an_expectation_with_a_time_runs_beside_the_steps() {
        // It stands first, waits for 20 ms and does not hold up the steps.
        let script = json!({"steps": [
            {"expect": {"at": "20ms", "volts": {"IN": [1.9, 2.1]}}},
            {"wait": "10ms"},
            {"do": {"part": "V1", "do": "volts", "value": 2}},
        ]});
        let mut session = board();
        let result = run(&mut session, &script).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert!((result["steps"][1]["t"].as_f64().unwrap() - 0.01).abs() < 1e-9);
        assert!(
            (result["steps"][0]["t"].as_f64().unwrap() - 0.02).abs() < 1e-9,
            "{result}"
        );
        assert_eq!(
            result["steps"][0]["have"]["volts"]["IN"].as_f64().map(f64::round),
            Some(2.0)
        );
    }

    #[test]
    fn a_window_counts_from_its_time_and_a_failure_ends_the_script() {
        let script = json!({"steps": [
            {"expect": {"at": "5ms", "within": "10ms", "volts": {"IN": [1, 2]}}},
            {"wait": "1s"},
        ]});
        let mut session = board();
        let result = run(&mut session, &script).unwrap();
        assert_eq!(result["passed"], false);
        assert!((result["t"].as_f64().unwrap() - 0.015).abs() < 1e-9, "{result}");
        // The wait never ended.
        assert_eq!(result["steps"].as_array().unwrap().len(), 1, "{result}");
        // Met in the window by a change from a step.
        let script = json!({"steps": [
            {"expect": {"at": "5ms", "within": "10ms", "volts": {"IN": [1, 2]}}},
            {"wait": "8ms"},
            {"do": {"part": "V1", "do": "volts", "value": 1.5}},
        ]});
        assert_eq!(run(&mut board(), &script).unwrap()["passed"], true);
    }

    #[test]
    fn a_ramp_moves_a_supply_while_the_steps_go_on() {
        let script = json!({"steps": [
            {"wait": "10ms"},
            {"ramp": {"part": "V1", "do": "volts", "to": 1, "over": "100ms"}},
            {"wait": "50ms"},
            {"expect": {"volts": {"IN": [2.9, 3.1]}}},
        ]});
        let mut session = board();
        let mut play = Play::new(&script).unwrap();
        play.run(&mut session, 60 * MS).unwrap();
        assert!((supply(&session) - 3.0).abs() < 0.1, "{}", supply(&session));
        play.run(&mut session, Ps::MAX).unwrap();
        let result = play.result(&session);
        assert_eq!(result["passed"], true, "{result}");
        // The script ends with the ramp, not with the last step.
        assert!((result["t"].as_f64().unwrap() - 0.11).abs() < 1e-9, "{result}");
        assert!((supply(&session) - 1.0).abs() < 0.01);
    }

    #[test]
    fn a_new_voltage_ends_a_ramp() {
        let script = json!({"steps": [
            {"ramp": {"part": "V1", "do": "volts", "to": 0, "over": "100ms"}},
            {"wait": "20ms"},
            {"do": {"part": "V1", "do": "volts", "value": 3}},
            {"wait": "200ms"},
        ]});
        let mut session = board();
        run(&mut session, &script).unwrap();
        assert!((supply(&session) - 3.0).abs() < 0.01);
    }

    #[test]
    fn bad_values_say_what_is_wrong() {
        let ramp = |value: Value| run(&mut board(), &json!({"steps": [{"ramp": value}]})).unwrap_err();
        let good = json!({"part": "V1", "do": "volts", "to": 2, "over": "10ms"});
        for (key, bad, words) in [
            ("part", json!("R1"), "no supply"),
            ("part", json!(null), "needs the"),
            ("do", json!("limit"), "only the voltage"),
            ("to", json!(-1), "0 to 60"),
            ("to", json!("2V"), "0 to 60"),
            ("over", json!("soon"), "is no time"),
        ] {
            let mut value = good.clone();
            value[key] = bad;
            let error = ramp(value);
            assert!(error.contains(words), "{key}: {error}");
        }
        for at in [json!("later"), json!(-1)] {
            let script = json!({"steps": [{"expect": {"at": at, "findings": "none"}}]});
            assert!(Play::new(&script).err().unwrap().contains("is no time"), "{at}");
        }
    }
}
