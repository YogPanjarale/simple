//! What probes see: voltages over time, kept while the board runs.
//!
//! A probe notes the steps that the solver takes anyway, so it cannot change the circuit.

use crate::board::Board;
use crate::protocol::{self, Bus};
use serde_json::{Value, json};
use silicon::time::Ps;
use std::collections::VecDeque;

/// Points kept for each probe; the oldest go first.
const POINTS: usize = 200_000;
/// Smaller changes than this, in volts, are not kept as points of their own.
const TINY: f64 = 5e-4;
/// Probes at once: four lines of the oscilloscope and eight of the logic analyser.
const PROBES: usize = 12;
/// A trigger needs the voltage to have been this far on the other side.
const ARMED: f64 = 0.05;
const COLUMNS: u64 = 4000;
/// Messages of a bus in one answer, the newest.
const MESSAGES: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub net: String,
    pub node: usize,
    /// Straight lines lead from point to point; a jump is two points at one time.
    points: VecDeque<(Ps, f64)>,
    /// The last moment, if it brought nothing new.
    held: Option<(Ps, f64)>,
    /// Older points were dropped.
    pub lost: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Record {
    pub tracks: Vec<Track>,
}

impl Record {
    /// The tracks in this order; what one of them has seen already stays.
    pub(crate) fn keep_only(&mut self, nets: &[(String, usize)]) {
        let mut old = std::mem::take(&mut self.tracks);
        for (net, node) in nets {
            let known = old.iter().position(|track| track.net == *net);
            self.tracks.push(known.map_or_else(
                || Track {
                    net: net.clone(),
                    node: *node,
                    ..Track::default()
                },
                |at| old.swap_remove(at),
            ));
        }
    }

    pub(crate) fn add(&mut self, place: usize, t: Ps, volts: f64, jump: bool) {
        self.tracks[place].add(t, volts, jump);
    }

    pub fn track(&self, net: &str) -> Option<&Track> {
        self.tracks.iter().find(|track| track.net == net)
    }
}

impl Track {
    fn add(&mut self, t: Ps, volts: f64, jump: bool) {
        let Some(&(at, last)) = self.points.back() else {
            self.points.push_back((t, volts));
            return;
        };
        // Several rounds at one moment: only where it comes to rest counts.
        if at == t && self.held.is_none() {
            let count = self.points.len();
            self.points[count - 1].1 = volts;
            if count > 1 && self.points[count - 2].0 == t && (self.points[count - 2].1 - volts).abs() < TINY {
                self.points.pop_back();
            }
            return;
        }
        if (volts - last).abs() < TINY {
            self.held = Some((t, volts));
            return;
        }
        let (since, before) = self.held.take().unwrap_or((at, last));
        if jump {
            self.points.push_back((t, before));
        } else if since > at {
            self.points.push_back((since, before));
        }
        self.points.push_back((t, volts));
        while self.points.len() > POINTS {
            self.points.pop_front();
            self.lost = true;
        }
    }

    pub fn begin(&self) -> Ps {
        self.points.front().map_or(0, |point| point.0)
    }

    pub fn points(&self) -> impl Iterator<Item = (Ps, f64)> + '_ {
        self.points.iter().copied()
    }

    /// The voltage at a time; at a jump that after it.
    pub fn at(&self, t: Ps) -> Option<f64> {
        let after = self.points.partition_point(|point| point.0 <= t);
        let &(from, volts) = self.points.get(after.checked_sub(1)?)?;
        Some(match self.points.get(after) {
            Some(&(to, next)) => volts + (next - volts) * ((t - from) as f64 / (to - from) as f64),
            None => volts,
        })
    }

    /// The lowest and highest voltage in each of `columns` equal parts of a stretch of time.
    pub fn spans(&self, from: Ps, to: Ps, columns: u64) -> Vec<Option<[f64; 2]>> {
        let edge = |column: u64| from + ((to - from) as u128 * column as u128 / columns as u128) as Ps;
        let mut next = self.points.partition_point(|point| point.0 < from);
        (0..columns)
            .map(|column| {
                let (start, end) = (edge(column), edge(column + 1));
                let mut span: Option<[f64; 2]> = None;
                let mut take = |volts: f64| {
                    span = Some(span.map_or([volts; 2], |[low, high]| [low.min(volts), high.max(volts)]));
                };
                self.at(start).into_iter().for_each(&mut take);
                while let Some(point) = self.points.get(next).filter(|point| point.0 < end) {
                    take(point.1);
                    next += 1;
                }
                // The line on its way into the next part.
                if let Some(volts) = self
                    .points
                    .get(next)
                    .and_then(|_| self.at(end - u64::from(end > start)))
                {
                    take(volts);
                }
                span
            })
            .collect()
    }

    /// Every time the voltage gets to the other side: when, and whether it is high then. The
    /// first entry is the state at the beginning. Between `low` and `high` nothing changes.
    pub fn edges(&self, low: f64, high: f64) -> Vec<(Ps, bool)> {
        let middle = (low + high) / 2.0;
        let mut edges: Vec<(Ps, bool)> = Vec::new();
        let mut last: Option<(Ps, f64)> = None;
        let mut crossed = 0;
        for (t, volts) in self.points() {
            let Some((before, was)) = last.replace((t, volts)) else {
                edges.push((t, volts > middle));
                continue;
            };
            let is_high = edges[edges.len() - 1].1;
            // The time counts at which it passed the middle, also if it needs longer to get beyond.
            if (was > middle) != (volts > middle) {
                let share = (middle - was) / (volts - was);
                crossed = before + ((t - before) as f64 * share) as Ps;
            }
            if if is_high { volts <= low } else { volts >= high } {
                edges.push((crossed, !is_high));
            }
        }
        edges
    }

    /// The last time up to `until` at which the voltage passed `level` in this direction.
    pub fn trigger(&self, level: f64, rising: bool, until: Ps) -> Option<Ps> {
        let edges = self.edges(level - ARMED, level + ARMED);
        let hit = |&&(t, high): &&(Ps, bool)| high == rising && t <= until;
        edges[1.min(edges.len())..].iter().rev().find(hit).map(|edge| edge.0)
    }

    /// What an oscilloscope writes beside its picture.
    fn measure(&self, from: Ps, to: Ps) -> Value {
        let from = from.max(self.begin());
        if from >= to {
            return Value::Null;
        }
        let start = self.points.partition_point(|point| point.0 <= from);
        let inside = self.points.range(start..).copied().take_while(|point| point.0 < to);
        let ends = [self.at(from).unwrap_or(0.0), self.at(to).unwrap_or(0.0)];
        let (mut low, mut high, mut area) = (ends[0], ends[0], 0.0);
        let mut last = (from, ends[0]);
        for (t, volts) in inside.chain([(to, ends[1])]) {
            area += (t - last.0) as f64 * (volts + last.1) / 2.0;
            // At the very end a jump already belongs to what follows.
            if t < to {
                (low, high) = (low.min(volts), high.max(volts));
            }
            last = (t, volts);
        }
        let mut measure = json!({"min": low, "max": high, "mean": area / (to - from) as f64});
        if high - low < 0.1 {
            return measure;
        }
        let (quarter, middle) = ((high - low) / 4.0, (high + low) / 2.0);
        let edges = self.edges(middle - quarter, middle + quarter);
        let edges: Vec<_> = edges
            .into_iter()
            .skip(1)
            .filter(|edge| (from..to).contains(&edge.0))
            .collect();
        let rises: Vec<Ps> = edges.iter().filter(|edge| edge.1).map(|edge| edge.0).collect();
        if let [first, .., last] = rises[..] {
            let on: Ps = edges
                .windows(2)
                .filter(|pair| pair[0].1 && pair[0].0 < last)
                .map(|pair| pair[1].0 - pair[0].0)
                .sum();
            measure["hertz"] = json!((rises.len() - 1) as f64 / seconds(last - first));
            measure["duty"] = json!(on as f64 / (last - first) as f64);
        }
        measure
    }
}

pub(crate) fn seconds(t: Ps) -> f64 {
    t as f64 * 1e-12
}

fn picoseconds(value: &Value) -> Option<Ps> {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .map(|value| (value * 1e12).round() as Ps)
}

/// The commands of the measuring tools; `None` if it is another command.
pub(crate) fn ask(board: &mut Board, action: &str, command: &Value) -> Option<Result<Value, String>> {
    Some(match action {
        "probe" => probe(board, command),
        "look" => look(board, command),
        "listen" => listen(board, command),
        "vcd" => vcd(board).map(Value::String),
        _ => return None,
    })
}

fn probe(board: &mut Board, command: &Value) -> Result<Value, String> {
    let nets = command["nets"].as_array().ok_or("probe needs \"nets\"")?;
    let mut wanted: Vec<String> = Vec::new();
    for net in nets {
        let net = net.as_str().ok_or("a net is named by a text")?;
        if !wanted.iter().any(|known| known == net) {
            wanted.push(net.into());
        }
    }
    if wanted.len() > PROBES {
        return Err(format!("there are {PROBES} probes at most"));
    }
    board.probe(&wanted)?;
    Ok(Value::Null)
}

/// `seconds` long and ending now, or at `until`; or with a trigger a quarter after its start.
fn look(board: &Board, command: &Value) -> Result<Value, String> {
    let span = picoseconds(&command["seconds"]).filter(|span| *span > 0);
    let span = span.ok_or("look needs \"seconds\" above zero")?;
    let columns = command["columns"].as_u64().unwrap_or(500).clamp(1, COLUMNS);
    let now = board.t;
    let mut to = picoseconds(&command["until"]).unwrap_or(now);
    let mut hit = None;
    if let Some(net) = command["trigger"]["net"].as_str() {
        let trigger = &command["trigger"];
        let track = board.record.track(net).ok_or_else(|| format!("no probe on {net}"))?;
        let level = trigger["level"].as_f64().unwrap_or(board.logic_volts(track.node) / 2.0);
        // Only a picture that is full already.
        let latest = to.saturating_sub(span - span / 4);
        hit = track.trigger(level, trigger["rising"].as_bool().unwrap_or(true), latest);
        if let Some(hit) = hit {
            to = hit + (span - span / 4);
        }
    }
    let to = to.max(span);
    let from = to - span;
    let tracks: Vec<Value> = board
        .record
        .tracks
        .iter()
        .map(|track| {
            let short = |volts: f64| (volts * 1e3).round() / 1e3;
            // Nothing is known of what comes after now.
            let end = to.min(now);
            let spans: Vec<Value> = match from < end {
                true => {
                    let known = ((end - from) as u128 * columns as u128 / span as u128) as u64;
                    let spans = track.spans(from, end, known.max(1));
                    spans
                        .into_iter()
                        .map(|span| span.map_or(Value::Null, |[low, high]| json!([short(low), short(high)])))
                        .collect()
                }
                false => Vec::new(),
            };
            json!({
                "net": track.net,
                "high": board.logic_volts(track.node),
                "begin": seconds(track.begin()),
                "spans": spans,
                "measure": track.measure(from, end),
            })
        })
        .collect();
    Ok(json!({
        "now": seconds(now), "from": seconds(from), "to": seconds(to),
        "trigger": hit.map(seconds), "tracks": tracks,
    }))
}

/// High and low as the chips on this net see it: from 0.7 and up to 0.3 of the supply, the
/// limits of the I2C specification (NXP UM10204, table 10).
fn levels(board: &Board, net: &str) -> Result<Vec<(Ps, bool)>, String> {
    let track = board.record.track(net).ok_or_else(|| format!("no probe on {net}"))?;
    let full = board.logic_volts(track.node);
    Ok(track.edges(0.3 * full, 0.7 * full))
}

fn listen(board: &Board, command: &Value) -> Result<Value, String> {
    let bus = Bus::parse(&command["bus"])?;
    let lines = bus
        .nets()
        .into_iter()
        .map(|net| net.map(|net| levels(board, net)).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    let lost = bus
        .nets()
        .into_iter()
        .flatten()
        .any(|net| board.record.track(net).is_some_and(|track| track.lost));
    let (messages, about) = protocol::read(&bus, &lines, board.t);
    let left_out = messages.len().saturating_sub(MESSAGES);
    let messages: Vec<Value> = messages[left_out..].iter().map(protocol::Message::json).collect();
    Ok(json!({"messages": messages, "about": about, "lost": lost || left_out > 0}))
}

/// The record as a Value Change Dump (IEEE 1364), which other programs read.
fn vcd(board: &Board) -> Result<String, String> {
    use std::fmt::Write;
    let mut text = String::from("$timescale 1ps $end\n$scope module board $end\n");
    let mut changes: Vec<(Ps, usize, bool)> = Vec::new();
    for (place, track) in board.record.tracks.iter().enumerate() {
        let sign = (b'!' + place as u8) as char;
        let name: String = track
            .net
            .chars()
            .map(|c| if c.is_whitespace() { '_' } else { c })
            .collect();
        let _ = writeln!(text, "$var wire 1 {sign} {name} $end");
        changes.extend(levels(board, &track.net)?.into_iter().map(|(t, high)| (t, place, high)));
    }
    text += "$upscope $end\n$enddefinitions $end\n";
    changes.sort_by_key(|change| change.0);
    let mut last = None;
    for (t, place, high) in changes {
        if last.replace(t) != Some(t) {
            let _ = writeln!(text, "#{t}");
        }
        let _ = writeln!(text, "{}{}", u8::from(high), (b'!' + place as u8) as char);
    }
    let _ = writeln!(text, "#{}", board.t);
    Ok(text)
}
