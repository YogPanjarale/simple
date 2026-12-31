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
    /// What became of the steps so far.
    done: Vec<Value>,
    passed: bool,
    seen: Seen,
    /// When the step that has begun ends, or an expectation gives up.
    end: Option<Ps>,
}

impl Play {
    pub fn new(script: &Value) -> Result<Self, String> {
        script["steps"].as_array().ok_or("a test script needs steps")?;
        Ok(Self {
            script: script.clone(),
            done: Vec::new(),
            passed: true,
            seen: Seen::default(),
            end: None,
        })
    }

    pub fn finished(&self) -> bool {
        self.done.len() == self.steps().len() || (!self.passed && self.script["go_on"] != json!(true))
    }

    fn steps(&self) -> &[Value] {
        self.script["steps"].as_array().map_or(&[], Vec::as_slice)
    }

    /// Goes on until this time of the board or the end of the script, whatever comes first.
    pub fn run(&mut self, session: &mut Session, until: Ps) -> Result<(), String> {
        while !self.finished() {
            let step = self.steps()[self.done.len()].clone();
            let (what, argument) = step
                .as_object()
                .and_then(|step| step.iter().next())
                .ok_or_else(|| format!("step {step} should be one word with its value"))?;
            let end = match self.end {
                Some(end) => end,
                None => session.board.t.saturating_add(begin(session, what, argument)?),
            };
            self.end = Some(end);
            let mut why = Vec::new();
            if what == "expect" {
                why = self.seen.look(session, argument)?;
                if why.is_empty() {
                    self.seen.accept();
                } else if session.board.t < end {
                    if session.board.t >= until {
                        return Ok(());
                    }
                    session.board.run(end.min(until).min(session.board.t + LOOK))?;
                    continue;
                }
            } else {
                if session.board.t < end {
                    session.board.run(end.min(until))?;
                }
                if session.board.t < end {
                    return Ok(());
                }
                if what == "tap" {
                    each(session, argument, "release")?;
                }
            }
            self.end = None;
            self.passed &= why.is_empty();
            self.done.push(json!({
                "step": step,
                "t": session.board.t as f64 * 1e-12,
                "ok": why.is_empty(),
                "why": why,
            }));
        }
        Ok(())
    }

    pub fn result(&self, session: &Session) -> Value {
        let codes: BTreeSet<_> = warnings(session).into_iter().map(|(code, _)| code).collect();
        let mut result = json!({
            "name": self.script["name"],
            "finished": self.finished(),
            "passed": self.passed,
            "t": session.board.t as f64 * 1e-12,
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
                "within" => {}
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
        let last = good["steps"].as_array().and_then(|steps| steps.last());
        return Err(format!(
            "the script fails without any fault: {}",
            last.unwrap_or(&Value::Null)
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
                    entry["why"] = result["steps"].as_array().unwrap().last().unwrap()["why"].clone();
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
