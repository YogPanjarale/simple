//! The programs of `programs/`, built into `fixtures/` by scripts/arm-projects.sh, on one
//! SAMD21G18A with wires between its own pins.

use samd::Samd21;
use silicon::chip::{Chip, Event, Finding, Pad, RunStop, Severity};
use silicon::time::{Ps, MS, SEC};

const fn pa(n: u8) -> u8 {
    n
}
const fn pb(n: u8) -> u8 {
    32 + n
}
const TX: u8 = pb(8);
const BIT: Ps = SEC / 115_200;

fn driven(pad: &Pad) -> Option<bool> {
    pad.drive.map(|d| d.volts > 1.65)
}

struct Bench {
    chip: Samd21,
    t: Ps,
    /// Pins joined by a wire, and whether it has a pull-up.
    nets: Vec<([u8; 2], bool)>,
    /// Levels the chip drove on PB08.
    tx: Vec<(Ps, bool)>,
    found: Vec<Finding>,
}

impl Bench {
    fn new(name: &str, nets: &[([u8; 2], bool)]) -> Bench {
        let path = format!("{}/fixtures/{name}-d21.elf", env!("CARGO_MANIFEST_DIR"));
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut chip = Samd21::new();
        chip.load(&silicon::elf::elf(&file).unwrap()).unwrap();
        assert!(chip.stop_on(nets.iter().flat_map(|n| n.0).fold(0, |m, p| m | 1u128 << p)));
        let mut bench = Bench {
            chip,
            t: 0,
            nets: nets.to_vec(),
            tx: vec![],
            found: vec![],
        };
        for n in 0..nets.len() {
            bench.settle(n, 0);
        }
        bench
    }

    /// A low output wins; with none, a driven high, a pull-up or nothing decides.
    fn settle(&mut self, n: usize, t: Ps) {
        let (pins, up) = self.nets[n];
        let pads = pins.map(|p| self.chip.pad(p));
        let high = pads
            .iter()
            .filter_map(driven)
            .reduce(|a, b| a && b)
            .unwrap_or(up || pads.iter().any(|p| p.pull.is_some_and(|s| s.volts > 1.0)));
        for pin in pins {
            self.chip.set_pad(t, pin, if high { 3.3 } else { 0.0 });
        }
    }

    fn run_ms(&mut self, ms: u64) {
        let until = self.t + ms * MS;
        while self.t < until {
            let run = self.chip.run(until);
            self.t = run.at;
            assert!(!matches!(run.stop, RunStop::Halted { .. }));
            for e in self.chip.drain_events() {
                let Event::Pad { pin, pad } = e.event;
                if let (TX, Some(level)) = (pin, driven(&pad)) {
                    if self.tx.last().map(|l| l.1) != Some(level) {
                        self.tx.push((e.t, level));
                    }
                }
                if let Some(n) = self.nets.iter().position(|n| n.0.contains(&pin)) {
                    self.settle(n, e.t.max(self.t));
                }
            }
            self.found.extend(self.chip.drain_findings());
        }
    }

    /// The bytes on PB08, 8N1.
    fn text(&self) -> String {
        let at = |t: Ps| {
            self.tx[..self.tx.partition_point(|e| e.0 <= t)]
                .last()
                .is_none_or(|e| e.1)
        };
        let (mut text, mut free) = (String::new(), 0);
        for &(t, high) in &self.tx {
            // A byte still under way is left for later.
            if high || t < free || t + BIT * 19 / 2 > self.t {
                continue;
            }
            let byte = (0..8).fold(0u8, |b, k| b | (at(t + BIT * (2 * k + 3) / 2) as u8) << k);
            assert!(at(t + BIT * 19 / 2), "no stop bit after {text:?}");
            text.push(byte as char);
            free = t + BIT * 19 / 2;
        }
        text
    }

    /// No findings above a note, but for those the program asks for on purpose.
    #[track_caller]
    fn clean(&self, meant: &[&str]) {
        let bad: Vec<_> = self
            .found
            .iter()
            .filter(|f| f.severity != Severity::Note && !meant.contains(&f.code))
            .collect();
        assert!(bad.is_empty(), "{bad:#?}");
        for code in meant {
            assert!(
                self.found.iter().any(|f| f.code == *code),
                "no {code}: {:#?}",
                self.found
            );
        }
    }
}

#[test]
fn serial() {
    let mut b = Bench::new(
        "serial",
        &[
            ([pb(2), pb(3)], false),
            ([pa(8), pa(16)], false),
            ([pa(9), pa(17)], false),
            ([pa(10), pa(18)], false),
            ([pa(11), pa(19)], false),
            ([pa(22), pa(12)], true),
            ([pa(23), pa(13)], true),
        ],
    );
    b.run_ms(60);
    assert_eq!(
        b.text(),
        "usart ok\r\nspi ok\r\ni2c ok\r\nnack ok\r\ndma ok\r\ndone\r\n",
        "{:#?}",
        b.found
    );
    b.clean(&[]);
}

#[test]
fn timers() {
    let mut b = Bench::new("timers", &[([pa(8), pa(6)], false), ([pa(18), pa(20)], false)]);
    let before = "tc ok\r\npwm ok\r\ntc-pwm ok\r\noneshot ok\r\nevent ok\r\nrtc ok\r\neic ok\r\nsleeping\r\n";
    while b.t < 2000 * MS && !b.text().ends_with("sleeping\r\n") {
        b.run_ms(1);
    }
    assert_eq!(b.text(), before, "{:#?}", b.found);
    // Standby: nothing happens, and next to no current, until the compare.
    b.run_ms(10);
    b.chip.current(0);
    b.run_ms(470);
    let amps = b.chip.current(0);
    assert!(amps < 20e-6, "{amps} A in standby");
    assert_eq!(b.text(), before, "{:#?}", b.found);
    b.run_ms(40);
    assert_eq!(b.text(), format!("{before}standby ok\r\ndone\r\n"), "{:#?}", b.found);
    b.clean(&[]);
}

#[test]
fn memory() {
    let mut b = Bench::new("memory", &[]);
    b.chip.set_pad(0, pa(2), 1.65);
    b.run_ms(1500);
    assert_eq!(
        b.text(),
        "watchdog ok\r\nflash ok\r\nadc ok\r\ncalendar ok\r\ndac ok\r\ndone\r\n",
        "{:#?}",
        b.found
    );
    // The DAC drives 512 of 1023 parts of the supply.
    let out = b.chip.pad(pa(2)).drive.expect("PA02 is driven").volts;
    assert!((out - 3.3 * 512.0 / 1023.0).abs() < 0.01, "{out} V");
    // The watchdog's reset, and the write over a page that was not erased, are meant.
    b.clean(&["watchdog-reset", "flash-not-erased"]);
}

/// Runs on, keeping the findings.
fn advance(chip: &mut Samd21, t: &mut Ps, ms: u64, found: &mut Vec<Finding>) {
    let until = *t + ms * MS;
    while *t < until {
        let run = chip.run(until);
        *t = run.at;
        assert!(!matches!(run.stop, RunStop::Halted { .. }));
        chip.drain_events();
        found.extend(chip.drain_findings());
    }
}

fn read(chip: &mut Samd21) -> String {
    String::from_utf8(chip.serial_read()).unwrap()
}

#[test]
fn usb() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/usb-d21.elf");
    let file = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut chip = Samd21::new();
    chip.load(&silicon::elf::elf(&file).unwrap()).unwrap();
    let (mut t, mut found) = (0, vec![]);
    let greeting = format!("usb ok\r\n{}012345\r\n", "0123456789".repeat(12));
    advance(&mut chip, &mut t, 200, &mut found);
    assert_eq!(read(&mut chip), greeting, "{found:#?}");
    assert!(chip.serial_write(t, b"hello"));
    advance(&mut chip, &mut t, 20, &mut found);
    assert_eq!(read(&mut chip), "HELLO", "{found:#?}");
    // Reset: the port goes away and comes back.
    chip.reset(t, true);
    advance(&mut chip, &mut t, 10, &mut found);
    chip.reset(t, false);
    advance(&mut chip, &mut t, 200, &mut found);
    assert_eq!(read(&mut chip), greeting, "{found:#?}");
    let bad: Vec<_> = found.iter().filter(|f| f.severity != Severity::Note).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// BOD33 as delivered: the user row enables it with a reset at level 7, 1.77 V (DS table 10-4).
#[test]
fn brown_out_holds_the_chip_in_reset() {
    let mut chip = Samd21::new();
    // PM.RCAUSE, SYSCTRL.PCLKSR, BOD33.
    let (cause, status, bod) = (0x4000_0438, 0x4000_080c, 0x4000_0834);
    assert_eq!(chip.read(bod, 4), Some(7 << 16 | 1 << 3 | 1 << 1));
    assert_eq!(chip.read(cause, 1), Some(1));
    chip.set_supply(MS, 0, 1.70);
    assert_eq!(chip.read(cause, 1), Some(4), "RCAUSE.BOD33");
    assert_eq!(chip.wake(), Ps::MAX, "it stands in reset");
    chip.set_supply(2 * MS, 0, 1.80);
    assert_eq!(
        chip.read(status, 4).map(|v| v >> 9 & 7),
        Some(0b101),
        "ready, nothing detected"
    );
    // From power-on with a supply between the power-on and the BOD33 level, the cause stays.
    chip.set_supply(3 * MS, 0, 0.0);
    chip.set_supply(4 * MS, 0, 1.6);
    chip.set_supply(5 * MS, 0, 3.3);
    assert_eq!(chip.read(cause, 1), Some(1));
}
