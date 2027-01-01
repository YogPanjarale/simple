//! The programs of crates/avr/programs on the whole chip, wired by the test as a board would.

use avr::Atmega328p;
use silicon::chip::{Chip, RunStop};
use silicon::time::{Ps, MS, US};

const PB1: u8 = 1;
const MOSI: u8 = 3;
const MISO: u8 = 4;
const PB5: u8 = 5;
const A0: u8 = 8;
const A1: u8 = 9;
const SDA: u8 = 12;
const SCL: u8 = 13;
const RXD: u8 = 16;
const TXD: u8 = 17;
const INT0: u8 = 18;
const PD6: u8 = 22;

struct Bench {
    chip: Atmega328p,
    now: Ps,
    /// What the world puts on a pin that the chip does not drive.
    outside: [Option<f64>; 27],
    /// Every change of a level.
    edges: Vec<(Ps, u8, bool)>,
    level: [bool; 27],
    loopback: bool,
    slave: Option<Slave>,
}

impl Bench {
    fn new(program: &str) -> Bench {
        let path = format!("{}/fixtures/{program}.elf", env!("CARGO_MANIFEST_DIR"));
        let image = silicon::elf::elf(&std::fs::read(path).unwrap()).unwrap();
        let mut chip = Atmega328p::new();
        chip.load(&image).unwrap();
        chip.stop_on(!0);
        Bench {
            chip,
            now: 0,
            outside: [None; 27],
            edges: Vec::new(),
            level: [false; 27],
            loopback: false,
            slave: None,
        }
    }

    fn volts(&self, pin: u8) -> Option<f64> {
        let pad = self.chip.pad(pin);
        pad.drive
            .map(|source| source.volts)
            .or(self.outside[pin as usize])
            .or(pad.pull.map(|source| source.volts))
    }

    /// Puts the level of a pin on the chip's input and notes a change.
    fn wire(&mut self, t: Ps, pin: u8) {
        let Some(volts) = self.volts(pin) else { return };
        self.chip.set_pad(t, pin, volts);
        let high = volts > 2.5;
        if std::mem::replace(&mut self.level[pin as usize], high) != high {
            self.edges.push((t, pin, high));
        }
    }

    fn put(&mut self, pin: u8, volts: Option<f64>) {
        self.outside[pin as usize] = volts;
        self.wire(self.now, pin);
    }

    fn run(&mut self, until: Ps) {
        loop {
            let run = self.chip.run(until);
            let events = self.chip.drain_events();
            let quiet = events.is_empty();
            for event in events {
                let silicon::chip::Event::Pad { pin, .. } = event.event;
                self.wire(run.at, pin);
                if self.loopback && pin == MOSI {
                    self.outside[MISO as usize] = self.volts(MOSI);
                    self.wire(run.at, MISO);
                }
                if let Some(mut slave) = self.slave.take() {
                    if pin == SCL || pin == SDA {
                        slave.look(self.level[SCL as usize], self.level[SDA as usize]);
                        self.outside[SDA as usize] = slave.low.then_some(0.0);
                        self.wire(run.at, SDA);
                        slave.sda = self.level[SDA as usize];
                    }
                    self.slave = Some(slave);
                }
            }
            if run.stop == RunStop::Until && quiet {
                break;
            }
        }
        self.now = until;
    }

    fn of(&self, pin: u8) -> Vec<(Ps, bool)> {
        self.edges
            .iter()
            .filter(|edge| edge.1 == pin)
            .map(|edge| (edge.0, edge.2))
            .collect()
    }

    /// The bytes on a serial line with this many picoseconds for a bit.
    fn serial(&self, pin: u8, bit: Ps) -> Vec<u8> {
        let edges = self.of(pin);
        let at = |t: Ps| {
            edges
                .iter()
                .take_while(|edge| edge.0 <= t)
                .last()
                .is_none_or(|edge| edge.1)
        };
        let mut bytes = Vec::new();
        let mut free = 0;
        for &(t, high) in edges.iter().skip(1) {
            if !high && t >= free {
                bytes.push((0..8).fold(0, |byte, n| byte | (at(t + bit * (3 + 2 * n) / 2) as u8) << n));
                free = t + bit * 19 / 2;
            }
        }
        bytes
    }
}

/// A part at the address 0x42 that answers a read with 0x9A.
#[derive(Default)]
struct Slave {
    scl: bool,
    sda: bool,
    bits: u8,
    shift: u8,
    first: bool,
    selected: bool,
    reading: bool,
    low: bool,
    taken: Vec<u8>,
}

impl Slave {
    const SENDS: u8 = 0x9a;

    fn look(&mut self, scl: bool, sda: bool) {
        if self.scl && scl && self.sda != sda {
            // Start or stop.
            (self.bits, self.shift, self.first, self.low) = (0, 0, !sda, false);
            (self.selected, self.reading) = (!sda, false);
        } else if scl && !self.scl {
            if self.bits < 8 {
                self.shift = self.shift << 1 | sda as u8;
            } else if self.reading && !self.first && sda {
                self.reading = false;
            }
            self.bits += 1;
        } else if !scl && self.scl {
            self.low = false;
            if self.bits == 8 && (self.first || !self.reading) {
                if self.first {
                    self.selected = self.shift >> 1 == 0x42;
                    self.reading = self.selected && self.shift & 1 != 0;
                } else if self.selected {
                    self.taken.push(self.shift);
                }
                self.low = self.selected;
            } else if self.bits == 9 {
                (self.bits, self.shift, self.first) = (0, 0, false);
                self.low = self.reading && Slave::SENDS & 0x80 == 0;
            } else if self.reading && !self.first && (1..8).contains(&self.bits) {
                self.low = Slave::SENDS & 0x80 >> self.bits == 0;
            }
        }
        (self.scl, self.sda) = (scl, sda);
    }
}

fn gaps(edges: &[(Ps, bool)]) -> Vec<Ps> {
    edges.windows(2).map(|pair| pair[1].0 - pair[0].0).collect()
}

#[test]
fn a_timer_interrupt_blinks_every_half_second_while_the_chip_idles() {
    let mut bench = Bench::new("blink");
    bench.run(3000 * MS);
    let edges = bench.of(PB5);
    assert_eq!(edges.len(), 5, "{edges:?}");
    assert_eq!(gaps(&edges), [500 * MS; 4]);
    // The start-up delay of 65 ms and one period.
    assert!((564 * MS..566 * MS).contains(&edges[0].0));
    let amps = bench.chip.current(0);
    assert!((1.9e-3..2.1e-3).contains(&amps), "{amps}");
    assert!(bench.chip.drain_findings().is_empty());
}

#[test]
fn counted_loops_take_the_time_of_their_cycles() {
    let mut bench = Bench::new("busy");
    bench.run(2600 * MS);
    let gaps = gaps(&bench.of(PB5));
    assert_eq!(gaps.len(), 5);
    assert!(gaps.iter().all(|gap| gap.abs_diff(500 * MS) < 20 * US), "{gaps:?}");
}

#[test]
fn the_serial_port_keeps_its_baud_rate_and_hears() {
    let mut bench = Bench::new("serial");
    bench.put(RXD, Some(5.0));
    bench.run(100 * MS);
    // UBRR 103: 16 * 104 cycles for a bit.
    let bit = 104 * US;
    assert_eq!(bench.serial(TXD, bit), b"ATmega328P\n");
    assert!(gaps(&bench.of(TXD)[1..]).iter().take(8).all(|gap| gap % bit == 0));
    let sent = bench.of(TXD).len();
    // 'A' at exactly 9600 baud.
    let frame = (b'A' as u16) << 1 | 0x200;
    let start = bench.now;
    for n in 0..10 {
        bench.run(start + n * 104_166_667);
        bench.put(RXD, Some(if frame >> n & 1 != 0 { 5.0 } else { 0.0 }));
    }
    bench.run(start + 20 * MS);
    assert!(bench.of(TXD).len() > sent);
    assert_eq!(bench.serial(TXD, bit), b"ATmega328P\nB");
}

#[test]
fn the_converter_reads_and_the_timers_make_pwm() {
    let mut bench = Bench::new("analog");
    bench.put(A0, Some(2.0));
    bench.put(A1, Some(0.55));
    bench.run(100 * MS);
    assert_eq!(bench.serial(TXD, 9 * US), b"0199 00E1 0200 0199 ");
    bench.edges.clear();
    bench.run(200 * MS);
    // Fast PWM of timer 0 with 409 / 4 = 102: 103 of 256 ticks of 4 us.
    let pwm = bench.of(PD6);
    let gaps_of = |edges: &[(Ps, bool)]| {
        let from = edges.iter().position(|edge| edge.1).unwrap();
        gaps(&edges[from..from + 3])
    };
    assert_eq!(gaps_of(&pwm), [412 * US, 612 * US]);
    assert_eq!(gaps_of(&bench.of(PB1)), [1500 * US, 18500 * US]);
}

#[test]
fn watchdog_eeprom_and_power_down() {
    let mut bench = Bench::new("power");
    bench.run(600 * MS);
    // Two resets by the watchdog after the power-on.
    assert_eq!(bench.chip.eeprom()[5..10], [3, 0xff, 1, 8, 8]);
    let amps = {
        bench.chip.current(0);
        bench.run(700 * MS);
        bench.chip.current(0)
    };
    assert!((4e-6..300e-6).contains(&amps), "{amps}");
    let rises = |bench: &Bench, pin: u8| {
        bench
            .of(pin)
            .iter()
            .filter(|edge| edge.1)
            .map(|edge| edge.0)
            .collect::<Vec<_>>()
    };
    // The watchdog interrupt every 16 K cycles of 128 kHz, PD6.
    bench.run(1200 * MS);
    let ticks = rises(&bench, PD6);
    assert!(ticks.len() >= 5, "{ticks:?}");
    assert!(ticks
        .windows(2)
        .all(|pair| (pair[1] - pair[0]).abs_diff(128 * MS) < MS / 10));
    // A low level on INT0 wakes after the 16 K cycles of the crystal.
    let at = bench.now;
    bench.put(INT0, Some(0.0));
    bench.run(at + 5 * MS);
    let woke = rises(&bench, 20);
    assert_eq!(woke.len(), 1);
    assert!((1024 * US..1030 * US).contains(&(woke[0] - at)), "{}", woke[0] - at);
    bench.put(INT0, None);
    let at = bench.now;
    bench.put(A0, Some(0.0));
    bench.run(at + 5 * MS);
    assert_eq!(rises(&bench, 21).len(), 1);
}

#[test]
fn spi_and_twi_as_master() {
    let mut bench = Bench::new("buses");
    bench.loopback = true;
    bench.slave = Some(Slave {
        scl: true,
        sda: true,
        ..Slave::default()
    });
    bench.run(100 * MS);
    let said = bench.serial(TXD, 9 * US);
    assert_eq!(said, [0xa5, 0x3c, 0x08, 0x18, 0x28, 0x10, 0x40, 0x58, 0x9a, 0x10, 0x20]);
    assert_eq!(bench.slave.as_ref().unwrap().taken, [0x55]);
    // 100 kHz on the clock line.
    let clock = gaps(&bench.of(SCL));
    assert!(clock.iter().filter(|gap| **gap == 5 * US).count() > 40, "{clock:?}");
}

#[test]
fn reset_and_brown_out() {
    let mut bench = Bench::new("blink");
    bench.run(700 * MS);
    bench.chip.set_supply(700 * MS, 0, 2.5);
    bench.run(900 * MS);
    assert!(bench.chip.pad(PB5).drive.is_none());
    assert!(bench.chip.drain_findings().is_empty());
    bench.chip.set_supply(900 * MS, 0, 3.3);
    bench.run(1500 * MS);
    let findings = bench.chip.drain_findings();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].code, "supply-too-low-for-clock");
    // MCUSR after a brown-out keeps the power-on flag and adds its own.
    assert_eq!(bench.chip.data(0x54), 5);
    bench.edges.clear();
    bench.chip.reset(1500 * MS, true);
    bench.run(1600 * MS);
    bench.chip.reset(1600 * MS, false);
    bench.run(2300 * MS);
    assert_eq!(bench.chip.data(0x54), 7);
    let rise = bench
        .of(PB5)
        .iter()
        .find(|edge| edge.1 && edge.0 > 1600 * MS)
        .unwrap()
        .0;
    assert!((2164 * MS..2166 * MS).contains(&rise), "{rise}");
}
