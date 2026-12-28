//! A bare chip with a terminal on its console pin.
#![allow(dead_code)]

pub mod bench;
pub mod code;

use esp::{Esp, Esp32, Esp32S3, Model, Parts};
use silicon::chip::{Chip, Event, Finding, Severity, Stamped};
use silicon::core::Processor;
use silicon::elf;
use silicon::time::{Ps, MS, SEC};

pub const BAUD: u64 = 115_200;

pub fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// A C3 that runs these instructions instead of its ROM.
pub fn chip(program: &[u32]) -> Esp {
    let mut chip = Esp::new(Model::C3, Parts::default()).unwrap();
    chip.run(MS / 5);
    for (index, word) in program.iter().enumerate() {
        assert!(chip.write(code::RAM + 4 * index as u32, 4, *word));
    }
    chip.core().set_pc(code::RAM);
    chip
}

/// Reads bytes from a serial line, sampling the voltage in the middle of each bit.
pub struct Listener {
    pub pin: u8,
    pub baud: u64,
    high: bool,
    /// Start of the byte under way, and the bits seen of it.
    frame: Option<(Ps, u32, u32)>,
    pub bytes: Vec<u8>,
}

impl Listener {
    pub fn new(pin: u8) -> Listener {
        Listener {
            pin,
            baud: BAUD,
            high: true,
            frame: None,
            bytes: Vec::new(),
        }
    }

    /// Samples everything up to a time at which the level is still the old one.
    pub fn until(&mut self, t: Ps) {
        let bit = SEC / self.baud;
        while let Some((start, count, bits)) = self.frame {
            if start + bit * count as u64 + bit / 2 >= t {
                return;
            }
            let bits = bits | (self.high as u32) << count;
            self.frame = (count < 9).then_some((start, count + 1, bits));
            if count == 9 {
                // A reset can cut a byte short.
                let whole = bits & 1 == 0 && self.high;
                self.bytes.push(if whole { (bits >> 1) as u8 } else { b'?' });
            }
        }
    }

    pub fn hear(&mut self, event: &Stamped) {
        let Event::Pad { pin, pad } = event.event;
        if pin != self.pin {
            return;
        }
        self.until(event.t);
        // A pin that nobody drives has the level of the pull-up of the other side.
        self.high = pad.drive.is_none_or(|drive| drive.volts > 1.65);
        if !self.high && self.frame.is_none() {
            self.frame = Some((event.t, 0, 0));
        }
    }
}

pub struct Rig<C: Chip = Esp> {
    pub chip: C,
    pub now: Ps,
    pub console: Listener,
    pub text: String,
    /// The same as bytes.
    pub heard: Vec<u8>,
    /// Everything on the other pins, in order.
    pub events: Vec<Stamped>,
    pub findings: Vec<Finding>,
}

impl Rig<Esp> {
    pub fn new(model: Model, image: &str) -> Rig {
        let mut chip = Esp::new(model, Parts::default()).unwrap();
        chip.load(&elf::raw(&fixture(image), 0)).unwrap();
        Rig::around(chip, if model == Model::C6 { 16 } else { 21 })
    }
}

impl Rig<Esp32S3> {
    pub fn s3(image: &str) -> Rig<Esp32S3> {
        let mut chip = Esp32S3::new(Parts::default()).unwrap();
        chip.load(&elf::raw(&fixture(image), 0)).unwrap();
        Rig::around(chip, 43)
    }
}

impl Rig<Esp32> {
    pub fn esp32(revision: u8, image: &str) -> Rig<Esp32> {
        let mut chip = Esp32::new(revision, Parts::default()).unwrap();
        chip.load(&elf::raw(&fixture(image), 0)).unwrap();
        Rig::around(chip, 1)
    }
}

impl<C: Chip> Rig<C> {
    fn around(chip: C, console: u8) -> Rig<C> {
        Rig {
            chip,
            now: 0,
            console: Listener::new(console),
            text: String::new(),
            heard: Vec::new(),
            events: Vec::new(),
            findings: Vec::new(),
        }
    }

    /// Runs up to a time and shows every event to `board`, which may answer.
    pub fn run_with(&mut self, until: Ps, mut board: impl FnMut(&mut C, &Stamped)) {
        while self.now < until {
            self.now = self.chip.run((self.now + MS).min(until)).at.max(self.now);
            self.collect_with(&mut board);
        }
    }

    /// Takes in what the chip has done, for tests that run it themselves.
    pub fn collect(&mut self) {
        self.collect_with(&mut |_, _| {});
    }

    fn collect_with(&mut self, board: &mut impl FnMut(&mut C, &Stamped)) {
        for event in self.chip.drain_events() {
            board(&mut self.chip, &event);
            self.console.hear(&event);
            let Event::Pad { pin, .. } = event.event;
            if pin != self.console.pin {
                self.events.push(event);
            }
        }
        self.console.until(self.now);
        let mut bytes = std::mem::take(&mut self.console.bytes);
        self.text += &String::from_utf8_lossy(&bytes);
        self.heard.append(&mut bytes);
        self.findings.extend(self.chip.drain_findings());
    }

    pub fn run(&mut self, until: Ps) {
        self.run_with(until, |_, _| {});
    }

    pub fn run_for(&mut self, time: Ps) {
        self.run(self.now + time);
    }

    /// Puts bytes on a pin, each with one stop bit, and lets the chip run meanwhile.
    pub fn send(&mut self, pin: u8, baud: u64, bytes: &[u8]) {
        let start = self.now + MS;
        for (index, byte) in bytes.iter().enumerate() {
            for bit in 0..10 {
                let high = (1 << 9 | (*byte as u32) << 1) >> bit & 1 != 0;
                let t = start + (10 * index as u64 + bit) * SEC / baud;
                self.run(t);
                self.chip.set_pad(t, pin, if high { 3.3 } else { 0.0 });
            }
        }
    }

    /// Runs until the console shows `what`, at most up to `limit`, and returns the time.
    pub fn expect(&mut self, what: &str, limit: Ps) -> Ps {
        self.expect_with(what, limit, |_, _| {})
    }

    pub fn expect_with(&mut self, what: &str, limit: Ps, mut board: impl FnMut(&mut C, &Stamped)) -> Ps {
        while !self.text.contains(what) {
            let (text, findings) = (&self.text, &self.findings);
            assert!(
                self.now < limit,
                "no {what:?} by {} ms:\n{text}\n{findings:#?}",
                limit / MS
            );
            self.run_with(self.now + MS, &mut board);
        }
        self.now
    }

    /// Console text without colours, carriage returns and the times in the log.
    pub fn plain(&self) -> String {
        let mut text = self.text.replace(['\r'], "");
        for colour in ["\x1b[0m", "\x1b[0;31m", "\x1b[0;32m", "\x1b[0;33m"] {
            text = text.replace(colour, "");
        }
        let without_time = |line: &str| {
            let (level, rest) = line.split_once(" (")?;
            let (time, rest) = rest.split_once(") ")?;
            let is_log = level.len() == 1 && time.bytes().all(|byte| byte.is_ascii_digit());
            is_log.then(|| format!("{level} (T) {rest}"))
        };
        text.lines()
            .map(|line| without_time(line).unwrap_or(line.into()) + "\n")
            .collect()
    }

    /// Fails on anything the chip complained about, apart from notes on what is not simulated.
    pub fn clean(&self) {
        let problems: Vec<_> = self
            .findings
            .iter()
            .filter(|finding| finding.severity != Severity::Note)
            .collect();
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
