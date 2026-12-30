//! The programs of `programs/`, built into `fixtures/` by scripts/arm-projects.sh, on one
//! STM32F103C8 with wires between its own pins.

use silicon::chip::{Chip, Event, Finding, Pad, RunStop, Severity};
use silicon::time::{Ps, MS, SEC};
use stm32::part::F103C8;
use stm32::Stm32;

const fn pa(n: u8) -> u8 {
    n
}
const fn pb(n: u8) -> u8 {
    16 + n
}
const TX: u8 = pa(9);
const BIT: Ps = SEC / 115_200;

fn driven(pad: &Pad) -> Option<bool> {
    pad.drive.map(|d| d.volts > 1.65)
}

struct Bench {
    chip: Stm32,
    t: Ps,
    /// Pins joined by a wire, and whether it has a pull-up.
    nets: Vec<([u8; 2], bool)>,
    /// Levels the chip drove on PA9.
    tx: Vec<(Ps, bool)>,
    found: Vec<Finding>,
}

impl Bench {
    fn new(name: &str, nets: &[([u8; 2], bool)]) -> Bench {
        let path = format!("{}/fixtures/{name}-f103.elf", env!("CARGO_MANIFEST_DIR"));
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut chip = Stm32::new(&F103C8);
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

    /// The bytes on PA9, 8N1.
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

    #[track_caller]
    fn clean(&self) {
        let bad: Vec<_> = self.found.iter().filter(|f| f.severity != Severity::Note).collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

#[test]
fn buses() {
    let mut b = Bench::new(
        "buses",
        &[
            ([pa(5), pb(13)], false),
            ([pa(6), pb(14)], false),
            ([pa(7), pb(15)], false),
            ([pb(6), pb(10)], true),
            ([pb(7), pb(11)], true),
            ([pa(2), pa(10)], true),
        ],
    );
    b.run_ms(60);
    assert_eq!(
        b.text(),
        "spi ok\r\ni2c ok\r\nnack ok\r\nusart ok\r\nmem ok\r\ndma ok\r\ndone\r\n",
        "{:#?}",
        b.found
    );
    b.clean();
}

#[test]
fn clock() {
    let mut b = Bench::new("clock", &[([pa(8), pa(0)], false)]);
    b.chip.set_pad(0, pb(0), 0.0);
    b.run_ms(300);
    let before = "pll ok\r\ntimer ok\r\ncapture ok\r\nflash ok\r\niwdg ok\r\nsleeping\r\n";
    assert_eq!(b.text(), before, "{:#?}", b.found);
    // Stopped: nothing happens until the edge.
    b.run_ms(1000);
    assert_eq!(b.text(), before, "{:#?}", b.found);
    b.chip.set_pad(b.t, pb(0), 3.3);
    b.run_ms(20);
    assert_eq!(b.text(), format!("{before}stop ok\r\ndone\r\n"), "{:#?}", b.found);
    b.clean();
}

/// Runs on, keeping the findings.
fn advance(chip: &mut Stm32, t: &mut Ps, ms: u64, found: &mut Vec<Finding>) {
    let until = *t + ms * MS;
    while *t < until {
        let run = chip.run(until);
        *t = run.at;
        assert!(!matches!(run.stop, RunStop::Halted { .. }));
        chip.drain_events();
        found.extend(chip.drain_findings());
    }
}

fn read(chip: &mut Stm32) -> String {
    String::from_utf8(chip.serial_read()).unwrap()
}

#[test]
fn usb() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/usb-f103.elf");
    let file = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut chip = Stm32::new(&F103C8);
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
