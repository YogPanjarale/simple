//! A chip driven by a small script of pad operations and timed waits.

use silicon::chip::Severity;
use silicon::chip::{Chip, Event, Finding, Pad, Run, RunStop, Source, Stamped, Supply};
use silicon::elf::Image;
use silicon::time::{MS, NEVER, Ps, US};

const PADS: usize = 128;
const OUTPUT_OHMS: f64 = 30.0;
const PULL_OHMS: f64 = 40_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Pad(u8, PadKind),
    Wait(Ps),
    Until(u8, bool),
    Read(u8),
    Adc(u8),
    Say,
    Amps(f64),
    Mark,
    Loop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PadKind {
    Drive(Option<bool>),
    Input(Option<bool>),
}

pub struct Scripted {
    ops: Vec<(Op, String)>,
    at: usize,
    now: Ps,
    next: Ps,
    active: bool,
    enabled: bool,
    reset: bool,
    waiting: Option<(u8, bool)>,
    finished: bool,
    pads: [Pad; PADS],
    volts: [f64; PADS],
    events: Vec<Stamped>,
    findings: Vec<Finding>,
    watched: u128,
    supply: f64,
    amps: f64,
}

pub fn time(text: &str) -> Result<Ps, String> {
    let end = text
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(text.len());
    let number: f64 = text[..end].parse().map_err(|_| format!("bad time {text:?}"))?;
    let scale = match &text[end..] {
        "ps" => 1.0,
        "ns" => 1e3,
        "us" => 1e6,
        "ms" => 1e9,
        "s" => 1e12,
        _ => return Err(format!("bad time {text:?}")),
    };
    if !number.is_finite() || number < 0.0 || number * scale > NEVER as f64 {
        return Err(format!("bad time {text:?}"));
    }
    Ok((number * scale) as Ps)
}

fn pin(word: Option<&&str>) -> Result<u8, String> {
    word.ok_or_else(|| "a pad number is missing".to_string())?
        .parse::<u8>()
        .map_err(|_| "a pad number must be from 0 to 127".to_string())
        .and_then(|pin| {
            if (pin as usize) < PADS {
                Ok(pin)
            } else {
                Err("pad is above 127".into())
            }
        })
}

fn parse(script: &str) -> Result<Vec<(Op, String)>, String> {
    let mut ops = Vec::new();
    for line in script
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let words: Vec<_> = line.split_whitespace().collect();
        let bad = || format!("cannot read {line:?}");
        let op = match words[0] {
            "out" => {
                let high = match words.get(2) {
                    Some(&"1") => true,
                    Some(&"0") => false,
                    _ => return Err(bad()),
                };
                Op::Pad(pin(words.get(1))?, PadKind::Drive(Some(high)))
            }
            "od" => {
                let low = match words.get(2) {
                    Some(&"1") => false,
                    Some(&"0") => true,
                    _ => return Err(bad()),
                };
                Op::Pad(pin(words.get(1))?, PadKind::Drive(low.then_some(false)))
            }
            "in" => Op::Pad(
                pin(words.get(1))?,
                PadKind::Input(match words.get(2) {
                    Some(&"up") => Some(true),
                    Some(&"down") => Some(false),
                    None | Some(&"analog") => None,
                    _ => return Err(bad()),
                }),
            ),
            "wait" => Op::Wait(time(words.get(1).ok_or_else(bad)?)?),
            "until" => {
                let high = match words.get(2) {
                    Some(&"1") => true,
                    Some(&"0") => false,
                    _ => return Err(bad()),
                };
                Op::Until(pin(words.get(1))?, high)
            }
            "read" => Op::Read(pin(words.get(1))?),
            "adc" => Op::Adc(pin(words.get(1))?),
            "say" => Op::Say,
            "amps" => Op::Amps(words.get(1).ok_or_else(bad)?.parse().map_err(|_| bad())?),
            "loopstart" => Op::Mark,
            "loop" => Op::Loop,
            _ => return Err(bad()),
        };
        ops.push((op, line.into()));
    }
    if ops.iter().any(|(op, _)| *op == Op::Mark) && !ops.iter().any(|(op, _)| *op == Op::Loop) {
        ops.push((Op::Loop, "loop".into()));
    }
    Ok(ops)
}

impl Scripted {
    pub fn new(script: &str) -> Result<Self, String> {
        Ok(Self {
            ops: parse(script)?,
            at: 0,
            now: 0,
            next: NEVER,
            active: false,
            enabled: true,
            reset: false,
            waiting: None,
            finished: false,
            pads: [Pad::default(); PADS],
            volts: [0.0; PADS],
            events: Vec::new(),
            findings: Vec::new(),
            watched: 0,
            supply: 0.0,
            amps: 0.02,
        })
    }

    fn level(&self, pin: u8) -> bool {
        self.volts[pin as usize] >= (self.supply * 0.5).max(0.5)
    }

    fn pad_source(&self, high: bool, ohms: f64) -> Source {
        Source {
            volts: if high { self.supply } else { 0.0 },
            ohms,
        }
    }

    fn log(&mut self, message: String) {
        self.findings
            .push(Finding::new(self.now, Severity::Note, "console", message));
    }

    fn step(&mut self) -> Option<RunStop> {
        let (op, line) = self.ops.get(self.at)?.clone();
        self.at += 1;
        match op {
            Op::Pad(pin, kind) => {
                let pad = match kind {
                    PadKind::Drive(level) => Pad {
                        drive: level.map(|high| self.pad_source(high, OUTPUT_OHMS)),
                        pull: None,
                    },
                    PadKind::Input(pull) => Pad {
                        drive: None,
                        pull: pull.map(|high| self.pad_source(high, PULL_OHMS)),
                    },
                };
                self.pads[pin as usize] = pad;
                self.events.push(Stamped {
                    t: self.now,
                    event: Event::Pad { pin, pad },
                });
                self.next = self.next.saturating_add(10_000);
                if self.watched & (1u128 << pin) != 0 {
                    return Some(RunStop::Pad(pin));
                }
            }
            Op::Wait(delay) => self.next = self.next.saturating_add(delay),
            Op::Until(pin, level) => {
                if self.level(pin) != level {
                    self.waiting = Some((pin, level));
                }
            }
            Op::Read(pin) => self.log(format!("{pin}={}\n", self.level(pin) as u8)),
            Op::Adc(pin) => self.log(format!("adc{pin}={:.3}\n", self.volts[pin as usize])),
            Op::Say => self.log(format!("{}\n", line.split_once(' ').map_or("", |(_, text)| text))),
            Op::Amps(amps) => self.amps = amps,
            Op::Mark => {}
            Op::Loop => {
                self.at = self.ops.iter().position(|(op, _)| *op == Op::Mark).unwrap_or(0);
                self.next = self.next.saturating_add(US);
            }
        }
        None
    }

    fn update_power(&mut self, t: Ps) {
        let should_run = self.enabled && !self.reset && self.supply >= 2.7;
        self.now = self.now.max(t);
        if should_run == self.active {
            return;
        }
        self.active = should_run;
        self.at = 0;
        self.waiting = None;
        self.finished = false;
        if should_run {
            self.next = self.now + MS;
        } else {
            self.next = NEVER;
            for pin in 0..PADS {
                if self.pads[pin] != Pad::default() {
                    self.pads[pin] = Pad::default();
                    self.events.push(Stamped {
                        t: self.now,
                        event: Event::Pad {
                            pin: pin as u8,
                            pad: Pad::default(),
                        },
                    });
                }
            }
        }
    }
}

impl Chip for Scripted {
    fn run(&mut self, until: Ps) -> Run {
        if !self.active {
            self.now = self.now.max(until);
            return Run {
                at: self.now,
                stop: RunStop::Waiting,
            };
        }
        if self.next > until {
            self.now = until;
            return Run {
                at: until,
                stop: RunStop::Until,
            };
        }
        while self.next <= until && self.waiting.is_none() && !self.finished {
            self.now = self.next;
            if self.at >= self.ops.len() {
                self.finished = true;
                break;
            }
            if let Some(stop) = self.step() {
                return Run { at: self.now, stop };
            }
        }
        if self.waiting.is_some() || self.finished {
            self.now = until;
            Run {
                at: until,
                stop: RunStop::Waiting,
            }
        } else {
            self.now = until;
            Run {
                at: until,
                stop: RunStop::Until,
            }
        }
    }

    fn wake(&self) -> Ps {
        if self.active && self.waiting.is_none() && !self.finished {
            self.next
        } else {
            NEVER
        }
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.watched = pins;
        true
    }

    fn pad(&self, pin: u8) -> Pad {
        self.pads.get(pin as usize).copied().unwrap_or_default()
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        let Some(slot) = self.volts.get_mut(pin as usize) else {
            return;
        };
        *slot = volts;
        if self.waiting == Some((pin, self.level(pin))) {
            self.waiting = None;
            self.next = self.now.max(t);
        }
    }

    fn pad_count(&self) -> usize {
        PADS
    }

    fn pad_name(&self, _pin: u8) -> Option<&'static str> {
        None
    }

    fn pad_by_name(&self, name: &str) -> Option<u8> {
        let upper = name.to_ascii_uppercase();
        let number = upper
            .strip_prefix("GPIO")
            .or_else(|| upper.strip_prefix("IO"))
            .unwrap_or(&upper);
        number.parse::<u8>().ok().filter(|pin| (*pin as usize) < PADS)
    }

    fn supply(&self, index: u8) -> Option<Supply> {
        (index == 0).then_some(Supply { min: 3.0, max: 3.6 })
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        if index == 0 {
            self.supply = volts;
            self.update_power(t);
        }
    }

    fn current(&mut self, _index: u8) -> f64 {
        if self.active { self.amps } else { 0.0 }
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.enabled = on;
        self.update_power(t);
    }

    fn reset(&mut self, t: Ps, asserted: bool) {
        self.reset = asserted;
        self.update_power(t);
    }

    fn load(&mut self, _image: &Image) -> Result<(), String> {
        Err("a scripted chip takes no firmware".into())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.events)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.findings)
    }
}
