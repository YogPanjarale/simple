//! I2C on the wires: programs of the pico-examples with a small I2C device and wires between
//! pads.

mod common;

use common::{chip, edges_in, heard_in, no_errors};
use rp2::Rp2040;
use silicon::chip::{Chip, Event, RunStop, Stamped};
use silicon::time::{Ps, MS};

/// A slave on the board: every address it has is acknowledged, reads get its bytes in turn.
struct Device {
    scl: u8,
    sda: u8,
    /// Addresses and what they answer to reads.
    answers: Vec<(u8, Vec<u8>)>,
    /// The levels seen last, clock first.
    was: (bool, bool),
    /// Bits of the current byte taken; `None` outside a transfer.
    bit: Option<u32>,
    shift: u8,
    /// The one that was addressed, and how many bytes it has given.
    talking: Option<(usize, usize)>,
    address: bool,
    sends: bool,
    pulls: bool,
}

impl Device {
    fn new(scl: u8, sda: u8, answers: Vec<(u8, Vec<u8>)>) -> Device {
        Device {
            scl,
            sda,
            answers,
            was: (true, true),
            bit: None,
            shift: 0,
            talking: None,
            address: false,
            sends: false,
            pulls: false,
        }
    }

    fn see(&mut self, scl: bool, sda: bool) {
        let was = std::mem::replace(&mut self.was, (scl, sda));
        if was.0 && scl {
            match (was.1, sda) {
                (true, false) => (self.bit, self.address, self.sends) = (Some(0), true, false),
                (false, true) => self.bit = None,
                _ => {}
            }
        }
        let Some(bit) = self.bit else { return };
        if !was.0 && scl {
            if bit < 8 && !self.sends {
                self.shift = self.shift << 1 | sda as u8;
            } else if bit == 8 && self.sends && sda {
                // Not acknowledged: nothing more is wanted.
                self.bit = None;
                return;
            }
            self.bit = Some(bit + 1);
        } else if was.0 && !scl {
            match bit {
                8 if self.sends => self.pulls = false,
                8 => {
                    if self.address {
                        self.talking = self
                            .answers
                            .iter()
                            .position(|answer| answer.0 == self.shift >> 1)
                            .map(|which| (which, 0));
                    }
                    self.pulls = self.talking.is_some();
                    if !self.pulls {
                        self.bit = None;
                    }
                }
                9 => {
                    let reads = self.address && self.shift & 1 != 0;
                    self.sends |= reads;
                    (self.address, self.bit, self.pulls) = (false, Some(0), false);
                    if let (true, Some((which, given))) = (self.sends, &mut self.talking) {
                        let bytes = &self.answers[*which].1;
                        self.shift = bytes[*given % bytes.len()];
                        *given += 1;
                        self.pulls = self.shift & 0x80 == 0;
                    }
                }
                1..=7 if self.sends => self.pulls = self.shift << bit & 0x80 == 0,
                _ => {}
            }
        }
    }
}

/// A chip with what is wired around it.
struct Board {
    chip: Rp2040,
    /// Pads wired together.
    nets: Vec<Vec<u8>>,
    device: Option<Device>,
    events: Vec<Stamped>,
}

impl Board {
    fn new(chip: Rp2040) -> Board {
        Board {
            chip,
            nets: Vec::new(),
            device: None,
            events: Vec::new(),
        }
    }

    fn wire(mut self, net: &[u8]) -> Board {
        self.nets.push(net.to_vec());
        let all = self.nets.iter().flatten().fold(0u128, |mask, pad| mask | 1 << pad);
        assert!(self.chip.stop_on(all));
        self
    }

    fn device(mut self, device: Device) -> Board {
        let (scl, sda) = (device.scl, device.sda);
        self.device = Some(device);
        self.wire(&[scl]).wire(&[sda])
    }

    /// Open drain: a wire is low if anybody drives it low, else it is what the pulls make it.
    fn level(&self, net: &[u8]) -> bool {
        let device = self
            .device
            .as_ref()
            .is_some_and(|device| device.pulls && net.contains(&device.sda));
        let pads = || net.iter().map(|&pad| self.chip.pad(pad));
        let driven: Vec<bool> = pads().filter_map(|pad| Some(pad.drive?.volts > 1.0)).collect();
        match (device, driven.is_empty()) {
            (true, _) => false,
            (false, false) => driven.iter().all(|&high| high),
            (false, true) => pads().any(|pad| pad.pull.is_some_and(|pull| pull.volts > 1.0)),
        }
    }

    fn settle(&mut self, at: Ps) {
        for net in self.nets.clone() {
            let high = self.level(&net);
            for &pad in &net {
                self.chip.set_pad(at, pad, if high { 3.3 } else { 0.0 });
            }
        }
        let Some(device) = &self.device else { return };
        let (scl, sda, pulled) = (device.scl, device.sda, device.pulls);
        let levels = (self.level(&[scl]), self.level(&[sda]));
        let device = self.device.as_mut().unwrap();
        device.see(levels.0, levels.1);
        if device.pulls != pulled {
            self.settle(at);
        }
    }

    fn run(&mut self, until: Ps) {
        loop {
            let run = self.chip.run(until);
            self.events.append(&mut self.chip.drain_events());
            if !matches!(run.stop, RunStop::Pad(_)) {
                break;
            }
            self.settle(run.at);
        }
    }

    fn text(&self) -> String {
        heard_in(&self.events, 0)
    }
}

#[test]
fn i2c_scan_finds_what_is_on_the_bus() {
    let Some(chip) = chip("i2c_bus_scan") else { return };
    // The program uses I2C0 on GPIO4 (SDA) and GPIO5 (SCL).
    let device = Device::new(5, 4, vec![(0x3C, vec![0]), (0x68, vec![0x71])]);
    let mut board = Board::new(chip).device(device);
    board.run(200 * MS);
    no_errors(&mut board.chip);
    let text = board.text();
    let found: Vec<(usize, usize)> = text
        .lines()
        .skip(2)
        .enumerate()
        .flat_map(|(row, line)| {
            line.match_indices('@')
                .map(move |(i, _)| (row, (i - 3) / 3))
                .collect::<Vec<_>>()
        })
        .collect();
    let rows = text.lines().skip(3).take(8).collect::<Vec<_>>();
    assert_eq!(rows.len(), 8, "{text}");
    assert_eq!(found.len(), 2, "{text}");
    assert_eq!((found[0].1, found[1].1), (0xC, 0x8), "{text}");
}

#[test]
fn an_i2c_controller_talks_to_the_target_on_the_same_chip() {
    let Some(chip) = chip("slave_mem_i2c") else { return };
    let mut board = Board::new(chip).wire(&[4, 6]).wire(&[5, 7]);
    board.run(100 * MS);
    no_errors(&mut board.chip);
    let text = board.text();
    let wanted =
        "Write at 0x00: 'Hello, I2C slave! - 0x00'\nRead  at 0x00: 'Hello'\nRead  at 0x05: ', I2C slave! - 0x00'\n";
    assert!(text.contains(wanted), "{text}");
}

#[test]
fn scl_is_high_and_low_for_the_programmed_counts() {
    let Some(mut chip) = chip("i2c_bus_scan") else { return };
    // Nothing on the bus but the pull-ups of the pads: every address goes unanswered.
    chip.run(200 * MS);
    no_errors(&mut chip);
    let events = chip.drain_events();
    const I2C0: u32 = 0x4004_4000;
    let mut register = |offset| chip.read(I2C0 + offset, 4).unwrap() as u64;
    assert_eq!(register(0x00) >> 1 & 3, 2, "the program uses the fast mode counts");
    let (hcnt, lcnt, spikes) = (register(0x1C), register(0x20), register(0xA0));
    // Datasheet 4.3.14, at 125 MHz.
    let (high, low) = ((hcnt + spikes + 7) * 8_000, (lcnt + 1) * 8_000);
    // The pad drives (low) or lets go: there is never a driven high.
    assert!(edges_in(&events, 5, false).is_empty(), "open drain");
    let changes: Vec<(Ps, bool)> = events
        .iter()
        .filter_map(|stamped| {
            let Event::Pad { pin, pad } = stamped.event;
            (pin == 5).then_some((stamped.t, pad.drive.is_some()))
        })
        .fold(Vec::new(), |mut all, change| {
            if all.last().map_or(change.1, |last| last.1 != change.1) {
                all.push(change);
            }
            all
        });
    assert!(changes.len() > 2000, "{}", changes.len());
    let spans: Vec<(Ps, bool)> = changes.windows(2).map(|w| (w[1].0 - w[0].0, w[0].1)).collect();
    // Within a byte every low time and every high time is exactly the programmed one.
    let exact_low = spans.iter().filter(|span| span.1 && span.0 == low).count();
    let exact_high = spans.iter().filter(|span| !span.1 && span.0 == high).count();
    assert!(
        exact_low > 900 && exact_high > 800,
        "{exact_low} {exact_high} of {}",
        spans.len()
    );
    assert!(
        spans.iter().all(|span| !span.1 || span.0 >= low),
        "no low time is short"
    );
    assert!(
        spans.iter().all(|span| span.1 || span.0 >= high),
        "no high time is short"
    );
}
