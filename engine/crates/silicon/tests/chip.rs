use silicon::chip::{Chip, Event, Finding, Pad, Run, RunStop, Severity, Source, Stamped, Supply};
use silicon::elf::raw;
use silicon::time::{Ps, NEVER, US};

const HALF: Ps = 10 * US;
const OUTPUT_OHMS: f64 = 100.0;

#[derive(Debug, PartialEq)]
enum Level {
    Low,
    Between,
    High,
}

struct TinyChip {
    now: Ps,
    next: Ps,
    high: bool,
    events: Vec<Stamped>,
    findings: Vec<Finding>,
    watched: u128,
    input: f64,
    supply: f64,
    powered: bool,
    reset: bool,
    entry: Option<u32>,
}

impl TinyChip {
    fn new() -> Self {
        Self {
            now: 0,
            next: HALF,
            high: false,
            events: Vec::new(),
            findings: Vec::new(),
            watched: 0,
            input: 0.0,
            supply: 3.3,
            powered: true,
            reset: false,
            entry: None,
        }
    }

    fn level(&self) -> Level {
        if self.input < 1.0 {
            Level::Low
        } else if self.input > 2.0 {
            Level::High
        } else {
            Level::Between
        }
    }

    fn edge(&self) -> Stamped {
        let volts = if self.high { self.supply } else { 0.0 };
        Stamped {
            t: self.now,
            event: Event::Pad {
                pin: 0,
                pad: Pad {
                    drive: Some(Source {
                        volts,
                        ohms: OUTPUT_OHMS,
                    }),
                    pull: Some(Source {
                        volts: self.supply,
                        ohms: 10_000.0,
                    }),
                },
            },
        }
    }
}

impl Chip for TinyChip {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || self.reset {
            return Run {
                at: self.now,
                stop: RunStop::Waiting,
            };
        }
        while self.next <= until {
            self.now = self.next;
            self.high = !self.high;
            self.events.push(self.edge());
            self.next += HALF;
            if self.watched & 1 != 0 {
                return Run {
                    at: self.now,
                    stop: RunStop::Pad(0),
                };
            }
        }
        self.now = until;
        Run {
            at: until,
            stop: RunStop::Until,
        }
    }

    fn wake(&self) -> Ps {
        if self.powered && !self.reset {
            self.next
        } else {
            NEVER
        }
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.watched = pins;
        true
    }

    fn pad(&self, _pin: u8) -> Pad {
        Pad::default()
    }

    fn set_pad(&mut self, t: Ps, _pin: u8, volts: f64) {
        self.now = self.now.max(t);
        self.input = volts;
    }

    fn pad_count(&self) -> usize {
        2
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        ["GPIO17", "RUN"].get(pin as usize).copied()
    }

    fn supply(&self, index: u8) -> Option<Supply> {
        (index == 0).then_some(Supply { min: 3.0, max: 3.6 })
    }

    fn set_supply(&mut self, t: Ps, _index: u8, volts: f64) {
        self.now = self.now.max(t);
        self.supply = volts;
        self.reset = volts < 2.0;
        if self.reset {
            self.findings.push(Finding::new(
                t,
                Severity::Warning,
                "brownout",
                "supply below test threshold",
            ));
        } else {
            self.next = self.now + HALF;
        }
    }

    fn current(&mut self, _index: u8) -> f64 {
        if self.powered && !self.reset {
            0.125
        } else {
            0.0
        }
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.now = self.now.max(t);
        self.powered = on;
        self.next = self.now + HALF;
    }

    fn reset(&mut self, t: Ps, asserted: bool) {
        self.now = self.now.max(t);
        self.reset = asserted;
        self.next = self.now + HALF;
    }

    fn load(&mut self, image: &silicon::elf::Image) -> Result<(), String> {
        self.entry = image.entry;
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.events)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.findings)
    }
}

fn edge(t: Ps, volts: f64) -> Stamped {
    Stamped {
        t,
        event: Event::Pad {
            pin: 0,
            pad: Pad {
                drive: Some(Source { volts, ohms: 100.0 }),
                pull: Some(Source {
                    volts: 3.3,
                    ohms: 10_000.0,
                }),
            },
        },
    }
}

#[test]
fn timed_edges_stop_on_watched_pads_and_do_not_depend_on_slicing() {
    let mut whole = TinyChip::new();
    assert_eq!(
        whole.run(35 * US),
        Run {
            at: 35 * US,
            stop: RunStop::Until
        }
    );
    assert_eq!(
        whole.drain_events(),
        vec![edge(10 * US, 3.3), edge(20 * US, 0.0), edge(30 * US, 3.3)]
    );
    assert_eq!(whole.wake(), 40 * US);

    let mut sliced = TinyChip::new();
    for until in [7 * US, 15 * US, 25 * US, 35 * US] {
        sliced.run(until);
    }
    let events = sliced.drain_events();
    assert_eq!(events, vec![edge(10 * US, 3.3), edge(20 * US, 0.0), edge(30 * US, 3.3)]);
    assert!(events.windows(2).all(|pair| pair[0].t < pair[1].t));

    let mut watched = TinyChip::new();
    assert!(watched.stop_on(1));
    assert_eq!(
        watched.run(35 * US),
        Run {
            at: 10 * US,
            stop: RunStop::Pad(0)
        }
    );
}

#[test]
fn pads_accept_volts_and_low_supply_causes_a_timed_reset() {
    let mut chip = TinyChip::new();
    chip.set_pad(0, 1, 0.2);
    assert_eq!(chip.level(), Level::Low);
    chip.set_pad(0, 1, 1.5);
    assert_eq!(chip.level(), Level::Between);
    chip.set_pad(0, 1, 2.8);
    assert_eq!(chip.level(), Level::High);
    assert_eq!(chip.supply(0), Some(Supply { min: 3.0, max: 3.6 }));
    assert_eq!(chip.current(0), 0.125);

    chip.set_supply(40 * US, 0, 0.5);
    assert!(chip.reset);
    assert_eq!(
        chip.run(50 * US),
        Run {
            at: 40 * US,
            stop: RunStop::Waiting
        }
    );
    assert_eq!(chip.wake(), NEVER);
    assert_eq!(chip.current(0), 0.0);
    let findings = chip.drain_findings();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].t, 40 * US);
    assert_eq!(findings[0].code, "brownout");
    assert_eq!(findings[0].pc, None);
    assert!(chip.drain_findings().is_empty());

    chip.set_supply(50 * US, 0, 3.3);
    assert!(!chip.reset);
    chip.power(60 * US, false);
    assert!(!chip.powered);
    chip.power(70 * US, true);
    assert!(chip.powered);
    chip.reset(80 * US, true);
    assert!(chip.reset);
}

#[test]
fn chip_names_pads_and_loads_firmware() {
    let mut chip = TinyChip::new();
    assert_eq!(chip.pad_count(), 2);
    assert_eq!(chip.pad_name(0), Some("GPIO17"));
    assert_eq!(chip.pad_by_name("RUN"), Some(1));
    assert_eq!(chip.pad_by_name("D+"), None);
    chip.load(&raw(&[1, 2, 3], 0x2000)).unwrap();
    assert_eq!(chip.entry, Some(0x2000));
}
