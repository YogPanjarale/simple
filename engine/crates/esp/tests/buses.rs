//! I2C, CAN, the fast GPIO of the processor and the wake-up by the UART: through the registers,
//! with the other side of each wire played here.

mod common;

use common::code::{addi, csrr, csrw, lui, sw, RAM, STOP};
use common::{chip, Rig};
use esp::{Esp, Model};
use silicon::chip::{Chip, Event, RunStop};
use silicon::time::{Ps, MS, SEC, US};

const UART1: u32 = 0x6001_0000;
const GPIO: u32 = 0x6000_4000;
const LOW_POWER: u32 = 0x6000_8000;
const IO_MUX: u32 = 0x6000_9000;
const I2C: u32 = 0x6001_3000;
const TWAI: u32 = 0x6002_b000;
const SYSTEM: u32 = 0x600c_0000;

fn put(chip: &mut Esp, address: u32, value: u32) {
    assert!(chip.write(address, 4, value), "{address:#x}");
}

fn get(chip: &mut Esp, address: u32) -> u32 {
    chip.read(address, 4).unwrap()
}

fn pass(chip: &mut Esp, time: Ps) {
    let until = chip.time() + time;
    while chip.run(until).at < until {}
}

/// Clock on and out of reset.
fn enable(chip: &mut Esp, bit: u32) {
    let clocks = get(chip, SYSTEM + 0x10);
    put(chip, SYSTEM + 0x10, clocks | 1 << bit);
    let resets = get(chip, SYSTEM + 0x18);
    put(chip, SYSTEM + 0x18, resets | 1 << bit);
    put(chip, SYSTEM + 0x18, resets & !(1 << bit));
}

/// A pad that carries a signal of the matrix both ways, with its pull-up.
fn connect(chip: &mut Esp, pad: u32, out: u32, input: u32, open_drain: bool) {
    put(chip, IO_MUX + 4 + 4 * pad, 1 << 12 | 2 << 10 | 1 << 9 | 1 << 8);
    put(chip, GPIO + 0x74 + 4 * pad, (open_drain as u32) << 2);
    put(chip, GPIO + 0x554 + 4 * pad, out);
    put(chip, GPIO + 0x154 + 4 * input, pad | 1 << 6);
}

fn driven_low(chip: &impl Chip, pad: u8) -> bool {
    chip.pad(pad).drive.is_some_and(|drive| drive.volts < 1.65)
}

// I2C

const SCL: u8 = 4;
const SDA: u8 = 5;
/// 100 kHz from the crystal: 5 us low, 5 us high.
const PERIOD: Ps = 10 * US;

const CONTROL: u32 = 0x4;
const STATUS: u32 = 0x8;
const TIMEOUT_REGISTER: u32 = 0xc;
const OWN_ADDRESS: u32 = 0x10;
const FIFO_CONF: u32 = 0x18;
const DATA: u32 = 0x1c;
const RAW: u32 = 0x20;
const CLEAR: u32 = 0x24;
const COMMANDS: u32 = 0x58;
const STRETCH_CONF: u32 = 0x84;

const MASTER: u32 = 1 << 4 | 3;
const GO: u32 = 1 << 5;

const END_INT: u32 = 1 << 3;
const LOST_INT: u32 = 1 << 5;
const DONE_INT: u32 = 1 << 7;
const TIMEOUT_INT: u32 = 1 << 8;
const STARTED_INT: u32 = 1 << 9;
const NACK_INT: u32 = 1 << 10;
const DETECTED_INT: u32 = 1 << 15;
const STRETCH_INT: u32 = 1 << 16;

fn start() -> u32 {
    6 << 11
}
fn write_bytes(count: u32) -> u32 {
    1 << 11 | 1 << 8 | count
}
fn read_bytes(count: u32, answer_high: bool) -> u32 {
    3 << 11 | (answer_high as u32) << 10 | count
}
fn stop() -> u32 {
    2 << 11
}
fn end() -> u32 {
    4 << 11
}

/// The two lines with their pull-ups: low as long as anybody pulls.
struct Wire {
    chip: Esp,
    /// What the other side pulls low: SCL, SDA.
    pull: [bool; 2],
    lines: [bool; 2],
    device: Option<Memory>,
    /// Every change of the lines.
    seen: Vec<(Ps, [bool; 2])>,
    release_at: Option<Ps>,
}

/// A device with registers behind an address, as sensors have.
struct Memory {
    address: u8,
    registers: [u8; 256],
    pointer: u8,
    pulses: u32,
    shift: u8,
    first: bool,
    pointed: bool,
    selected: Option<bool>,
    sending: bool,
    /// How long it holds SCL low after each byte it takes.
    stretch: Ps,
}

impl Memory {
    fn new() -> Memory {
        Memory {
            address: 0x68,
            registers: std::array::from_fn(|i| i as u8 ^ 0xa5),
            pointer: 0,
            pulses: 0,
            shift: 0,
            first: false,
            pointed: false,
            selected: None,
            sending: false,
            stretch: 0,
        }
    }

    fn take(&mut self) -> bool {
        if std::mem::take(&mut self.first) {
            if self.shift >> 1 != self.address {
                return false;
            }
            self.selected = Some(self.shift & 1 != 0);
            self.pointed = false;
        } else if self.selected != Some(false) {
            return false;
        } else if std::mem::replace(&mut self.pointed, true) {
            self.registers[self.pointer as usize] = self.shift;
            self.pointer = self.pointer.wrapping_add(1);
        } else {
            self.pointer = self.shift;
        }
        true
    }

    fn see(&mut self, before: [bool; 2], now: [bool; 2], pull: &mut [bool; 2]) -> Ps {
        let [scl, sda] = now;
        if scl && before[0] && sda != before[1] {
            (self.first, self.pulses, self.sending) = (!sda, 0, false);
            if sda {
                self.selected = None;
            }
        } else if scl && !before[0] {
            if self.pulses < 8 && !self.sending {
                self.shift = self.shift << 1 | sda as u8;
            } else if self.pulses == 8 && self.sending && sda {
                self.selected = None;
            }
            self.pulses += 1;
        } else if !scl && before[0] {
            match self.pulses {
                8 => pull[1] = !self.sending && self.take(),
                9 => {
                    pull[1] = false;
                    self.pulses = 0;
                    self.sending = self.selected == Some(true);
                    if self.sending {
                        self.shift = self.registers[self.pointer as usize];
                        self.pointer = self.pointer.wrapping_add(1);
                        pull[1] = self.shift & 0x80 == 0;
                    }
                    return self.stretch;
                }
                n if self.sending => pull[1] = self.shift >> (7 - n) & 1 == 0,
                _ => {}
            }
        }
        0
    }
}

impl Wire {
    fn new(mut chip: Esp) -> Wire {
        chip.stop_on(1 << SCL | 1 << SDA);
        let mut wire = Wire {
            chip,
            pull: [false; 2],
            lines: [true; 2],
            device: None,
            seen: Vec::new(),
            release_at: None,
        };
        let now = wire.chip.time();
        wire.chip.set_pad(now, SCL, 3.3);
        wire.chip.set_pad(now, SDA, 3.3);
        wire
    }

    /// Brings the lines to the levels that both sides together give them.
    fn settle(&mut self) {
        loop {
            let now = [SCL, SDA].map(|pad| !driven_low(&self.chip, pad));
            let lines = [now[0] && !self.pull[0], now[1] && !self.pull[1]];
            let t = self.chip.time();
            if lines == self.lines {
                return;
            }
            // One line at a time, the clock first.
            let line = if lines[0] != self.lines[0] { 0 } else { 1 };
            let before = self.lines;
            self.lines[line] = lines[line];
            self.seen.push((t, self.lines));
            self.chip
                .set_pad(t, [SCL, SDA][line], if lines[line] { 3.3 } else { 0.0 });
            if let Some(device) = &mut self.device {
                let hold = device.see(before, self.lines, &mut self.pull);
                if hold > 0 {
                    self.pull[0] = true;
                    self.release_at = Some(t + hold);
                }
            }
        }
    }

    fn put(&mut self, offset: u32, value: u32) {
        put(&mut self.chip, I2C + offset, value);
        self.settle();
    }

    fn get(&mut self, offset: u32) -> u32 {
        get(&mut self.chip, I2C + offset)
    }

    fn run(&mut self, time: Ps) {
        let until = self.chip.time() + time;
        loop {
            self.settle();
            let next = self.release_at.map_or(until, |at| at.min(until));
            let run = self.chip.run(next);
            if self.release_at.is_some_and(|at| run.at >= at) {
                self.release_at = None;
                self.pull[0] = false;
            }
            if run.at >= until && run.stop == RunStop::Until {
                self.settle();
                return;
            }
        }
    }

    /// Loads a command list and starts it.
    fn go(&mut self, commands: &[u32], bytes: &[u8]) {
        for byte in bytes {
            self.put(DATA, *byte as u32);
        }
        for (index, command) in commands.iter().enumerate() {
            self.put(COMMANDS + 4 * index as u32, *command);
        }
        self.put(CLEAR, !0);
        self.put(CONTROL, MASTER | GO);
    }

    /// The bytes on the bus with their ninth bit, `S` and `P` for start and stop.
    fn traffic(&self) -> String {
        let mut text = Vec::new();
        let (mut before, mut bits, mut count) = ([true; 2], 0u32, 0);
        for &(_, now) in &self.seen {
            if now[0] && before[0] && now[1] != before[1] {
                text.push(if now[1] { "P".into() } else { "S".to_string() });
                (bits, count) = (0, 0);
            } else if now[0] && !before[0] {
                (bits, count) = (bits << 1 | now[1] as u32, count + 1);
                if count == 9 {
                    let answer = if bits & 1 == 0 { '+' } else { '-' };
                    text.push(format!("{:02x}{answer}", bits >> 1));
                    (bits, count) = (0, 0);
                }
            }
            before = now;
        }
        text.join(" ")
    }

    // The other side as master, a quarter of a bit at a time.

    fn line(&mut self, line: usize, high: bool) {
        self.pull[line] = !high;
        self.settle();
        self.run(PERIOD / 4);
    }

    /// Releases SCL and waits for it to rise.
    fn clock_up(&mut self) {
        self.line(0, true);
        for _ in 0..100 {
            if self.lines[0] {
                return;
            }
            self.run(PERIOD / 4);
        }
        panic!("SCL stays low");
    }

    fn begin(&mut self) {
        self.line(1, true);
        self.clock_up();
        self.line(1, false);
        self.line(0, false);
    }

    fn finish(&mut self) {
        self.line(1, false);
        self.clock_up();
        self.line(1, true);
    }

    fn bit(&mut self, high: bool) -> bool {
        self.line(1, high);
        self.clock_up();
        let level = self.lines[1];
        self.line(0, false);
        level
    }

    /// Sends a byte and says whether it was acknowledged.
    fn send(&mut self, byte: u8) -> bool {
        for index in 0..8 {
            self.bit(byte >> (7 - index) & 1 != 0);
        }
        !self.bit(true)
    }

    fn receive(&mut self, acknowledge: bool) -> u8 {
        let byte = (0..8).fold(0, |byte, _| byte << 1 | self.bit(true) as u8);
        self.bit(!acknowledge);
        byte
    }
}

/// The controller at 100 kHz on GPIO4 and GPIO5 of a C3.
fn i2c(control: u32) -> Wire {
    let mut chip = chip(&[STOP]);
    enable(&mut chip, 7);
    // Signals 53 and 54 are SCL and SDA.
    connect(&mut chip, SCL as u32, 53, 53, true);
    connect(&mut chip, SDA as u32, 54, 54, true);
    let mut wire = Wire::new(chip);
    // 40 MHz from the crystal, undivided.
    wire.put(0x54, 1 << 21);
    wire.put(0x0, 199);
    wire.put(0x38, 150 | 50 << 9);
    wire.put(0x30, 40);
    for offset in [0x40, 0x44, 0x48, 0x4c] {
        wire.put(offset, 199);
    }
    wire.put(CONTROL, control);
    wire.run(20 * US);
    wire.seen.clear();
    wire
}

#[test]
fn a_master_writes_and_reads_a_device() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory::new());
    wire.go(&[start(), write_bytes(4), stop()], &[0xd0, 0x10, 0x12, 0x34]);
    wire.run(MS);
    assert_eq!(wire.traffic(), "S d0+ 10+ 12+ 34+ P");
    assert_eq!(
        wire.get(RAW) & (DONE_INT | STARTED_INT | NACK_INT),
        DONE_INT | STARTED_INT
    );
    assert_eq!(wire.device.as_ref().unwrap().registers[0x10..0x12], [0x12, 0x34]);
    for index in 0..3 {
        assert_ne!(wire.get(COMMANDS + 4 * index) >> 31, 0, "command {index} done");
    }
    // The clock: a period of 10 us, high for half of it.
    let edges: Vec<(Ps, bool)> = (wire.seen.windows(2))
        .filter(|pair| pair[0].1[0] != pair[1].1[0])
        .map(|pair| (pair[1].0, pair[1].1[0]))
        .collect();
    let rises: Vec<Ps> = edges.iter().filter(|edge| edge.1).map(|edge| edge.0).collect();
    assert_eq!(rises[1] - rises[0], PERIOD);
    let fall = edges.iter().find(|edge| !edge.1 && edge.0 > rises[0]).unwrap().0;
    assert_eq!(fall - rises[0], 5 * US);

    wire.seen.clear();
    let commands = [
        start(),
        write_bytes(2),
        start(),
        write_bytes(1),
        read_bytes(1, false),
        read_bytes(1, true),
        stop(),
    ];
    wire.go(&commands, &[0xd0, 0x10, 0xd1]);
    wire.run(MS);
    assert_eq!(wire.traffic(), "S d0+ 10+ S d1+ 12+ 34- P");
    assert_eq!(wire.get(STATUS) >> 8 & 63, 2);
    assert_eq!([wire.get(DATA), wire.get(DATA)], [0x12, 0x34]);
    assert_eq!(wire.get(STATUS) >> 4 & 1, 0, "the bus is free");
}

#[test]
fn a_missing_acknowledge_ends_the_transfer() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory::new());
    wire.go(&[start(), write_bytes(2), stop()], &[0x42, 0x10]);
    wire.run(MS);
    assert_eq!(wire.traffic(), "S 42- P");
    assert_eq!(wire.get(RAW) & (NACK_INT | DONE_INT), NACK_INT);
    assert_eq!(wire.get(STATUS) & 1, 1, "what came back");
    assert_eq!(wire.lines, [true; 2]);
}

/// The list can end before the transfer does, and goes on with the next one. A write waits for
/// data with the clock held low.
#[test]
fn a_transfer_goes_on_where_it_was() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory::new());
    wire.go(&[start(), write_bytes(2), end()], &[0xd0]);
    wire.run(MS);
    assert!(!wire.lines[0], "starved");
    assert_eq!(wire.get(RAW) & END_INT, 0);
    wire.put(DATA, 0x20);
    wire.run(MS);
    assert_ne!(wire.get(RAW) & END_INT, 0);
    assert!(!wire.lines[0], "held after END");
    wire.go(&[write_bytes(1), stop()], &[0x99]);
    wire.run(MS);
    assert_eq!(wire.traffic(), "S d0+ 20+ 99+ P");
    assert_eq!(wire.device.as_ref().unwrap().registers[0x20], 0x99);
}

#[test]
fn a_device_stretches_the_clock() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory {
        stretch: 100 * US,
        ..Memory::new()
    });
    // Limit of 2^14 clocks, 410 us.
    wire.put(TIMEOUT_REGISTER, 1 << 5 | 14);
    let begin = wire.chip.time();
    wire.go(&[start(), write_bytes(2), stop()], &[0xd0, 0x10]);
    wire.run(2 * MS);
    assert_eq!(wire.traffic(), "S d0+ 10+ P");
    assert_eq!(wire.get(RAW) & (DONE_INT | TIMEOUT_INT), DONE_INT);
    let took = wire.seen.last().unwrap().0 - begin;
    // 18 bits and the conditions take about 200 us; the two pauses add 95 us each.
    assert!((380 * US..420 * US).contains(&took), "{} us", took / US);
}

#[test]
fn a_clock_held_too_long_times_out() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory {
        stretch: MS,
        ..Memory::new()
    });
    wire.put(TIMEOUT_REGISTER, 1 << 5 | 14);
    wire.go(&[start(), write_bytes(2), stop()], &[0xd0, 0x10]);
    wire.run(400 * US);
    assert_eq!(wire.get(RAW) & TIMEOUT_INT, 0);
    wire.run(300 * US);
    assert_eq!(wire.get(RAW) & (TIMEOUT_INT | DONE_INT), TIMEOUT_INT);
    assert!(!driven_low(&wire.chip, SCL) && !driven_low(&wire.chip, SDA));
}

#[test]
fn another_master_wins_the_bus() {
    let mut wire = i2c(MASTER);
    wire.go(&[start(), write_bytes(1), stop()], &[0xd0]);
    // Past the start: hold SDA low while the chip sends its first bit, a one.
    wire.run(12 * US);
    wire.pull[1] = true;
    wire.run(MS);
    assert_eq!(wire.get(RAW) & (LOST_INT | DONE_INT), LOST_INT);
    // It stops at once: that bit had the only clock pulse.
    let rises = (wire.seen.windows(2))
        .filter(|pair| !pair[0].1[0] && pair[1].1[0])
        .count();
    assert_eq!(rises, 1);
    let changes = wire.seen.len();
    wire.run(MS);
    assert_eq!(wire.seen.len(), changes);
    assert!(!driven_low(&wire.chip, SCL) && !driven_low(&wire.chip, SDA));
}

/// A faster master ends the high time, and the chip follows its clock.
#[test]
fn clocks_of_two_masters_stay_together() {
    let mut wire = i2c(MASTER);
    wire.device = Some(Memory::new());
    wire.go(&[start(), write_bytes(2), stop()], &[0xd0, 0x10]);
    // Cut the high time of the 18 bits short after 2 us.
    wire.run(14 * US);
    for _ in 0..18 {
        while !wire.lines[0] {
            wire.run(US / 4);
        }
        wire.run(2 * US);
        wire.pull[0] = true;
        wire.settle();
        wire.run(US);
        wire.pull[0] = false;
        wire.settle();
    }
    wire.run(MS);
    let highs: Vec<Ps> = (wire.seen.windows(2))
        .filter(|pair| pair[0].1[0] && !pair[1].1[0])
        .map(|pair| pair[1].0 - pair[0].0)
        .collect();
    assert!(highs.iter().filter(|high| **high < 3 * US).count() >= 17, "{highs:?}");
    assert_eq!(wire.traffic(), "S d0+ 10+ P");
}

#[test]
fn a_stuck_device_is_clocked_free() {
    let mut wire = i2c(MASTER);
    // Nine pulses and a stop: the bit clears itself.
    wire.put(0x80, 9 << 1 | 1);
    wire.run(MS);
    let rises = (wire.seen.windows(2))
        .filter(|pair| !pair[0].1[0] && pair[1].1[0])
        .count();
    assert_eq!(rises, 10);
    assert!(wire.traffic().ends_with('P'), "{}", wire.traffic());
    assert_eq!(wire.get(0x80) & 1, 0);
}

#[test]
fn a_target_answers_to_its_address() {
    let mut wire = i2c(3);
    wire.put(OWN_ADDRESS, 0x3c);
    wire.put(DATA, 0x81);
    wire.put(DATA, 0x7e);
    wire.begin();
    assert!(!wire.send(0x50), "not its address");
    wire.finish();
    assert_eq!(wire.get(RAW) & (DETECTED_INT | DONE_INT), DETECTED_INT);

    wire.put(CLEAR, !0);
    wire.begin();
    assert!(wire.send(0x78));
    assert_eq!(wire.get(STATUS) & 0x32, 0x30, "addressed, to be written");
    assert!(wire.send(0x11) && wire.send(0x22));
    wire.begin();
    assert!(wire.send(0x79));
    assert_eq!(wire.get(STATUS) & 0x22, 0x22);
    assert_eq!([wire.receive(true), wire.receive(false)], [0x81, 0x7e]);
    wire.finish();
    assert_eq!(wire.get(RAW) & (DONE_INT | STRETCH_INT), DONE_INT);
    assert_eq!([wire.get(DATA), wire.get(DATA)], [0x11, 0x22]);
    assert_eq!(wire.lines, [true; 2]);
}

#[test]
fn a_target_stretches_until_the_program_is_ready() {
    let mut wire = i2c(3);
    wire.put(OWN_ADDRESS, 0x3c);
    wire.put(STRETCH_CONF, 1 << 10);
    wire.begin();
    assert!(wire.send(0x79));
    wire.line(0, true);
    wire.run(MS);
    assert!(!wire.lines[0], "held on being read");
    assert_ne!(wire.get(RAW) & STRETCH_INT, 0);
    assert_eq!(wire.get(STATUS) >> 14 & 3, 0);
    wire.put(DATA, 0x5a);
    wire.put(STRETCH_CONF, 1 << 10 | 1 << 11);
    wire.run(US);
    assert!(wire.lines[0]);
    wire.pull[0] = false;
    assert_eq!(wire.receive(true), 0x5a);
    wire.line(1, true);
    wire.line(0, true);
    wire.run(MS);
    assert!(!wire.lines[0], "held for want of data");
    assert_eq!(wire.get(STATUS) >> 14 & 3, 1);
    wire.put(DATA, 0xc3);
    wire.put(STRETCH_CONF, 1 << 10 | 1 << 11);
    wire.run(US);
    assert_eq!(wire.receive(false), 0xc3);
    wire.finish();
}

#[test]
fn the_fifos_report_their_state() {
    let mut wire = i2c(3);
    wire.put(OWN_ADDRESS, 0x3c);
    // Watermarks: receive above 1, transmit below 2.
    wire.put(FIFO_CONF, 1 | 2 << 5);
    assert_eq!(wire.get(RAW) & 3, 2);
    wire.put(DATA, 1);
    wire.put(DATA, 2);
    assert_eq!(wire.get(RAW) & 3, 0);
    wire.begin();
    wire.send(0x78);
    for byte in 0..32 {
        assert!(wire.send(byte), "{byte}");
    }
    assert!(!wire.send(99), "full");
    assert_eq!(wire.get(RAW) & (1 << 2 | 1), 1 << 2 | 1);
    wire.put(FIFO_CONF, 1 << 12 | 1 << 13);
    assert_eq!(wire.get(STATUS) >> 8 & 0x3ff, 0);
}

#[test]
fn a_reset_releases_the_lines() {
    let mut wire = i2c(MASTER);
    wire.go(&[start(), write_bytes(1), stop()], &[]);
    wire.run(MS);
    assert!(driven_low(&wire.chip, SCL));
    let resets = get(&mut wire.chip, SYSTEM + 0x18);
    put(&mut wire.chip, SYSTEM + 0x18, resets | 1 << 7);
    put(&mut wire.chip, SYSTEM + 0x18, resets);
    wire.settle();
    assert_eq!(wire.lines, [true; 2]);
    assert_eq!(wire.get(CONTROL), 0x20b);
}

/// `peripherals/i2c/i2c_simple`: reads WHO_AM_I of an MPU9250 and resets it.
fn i2c_simple<C: Chip>(mut rig: Rig<C>) {
    let mut device = Memory::new();
    device.registers[0x75] = 0x71;
    let (scl, sda) = (6, 7);
    rig.chip.stop_on(1 << scl | 1 << sda);
    let mut pull = [false; 2];
    let mut lines = [true; 2];
    while !rig.text.contains("I2C de-initialized successfully") {
        assert!(rig.now < SEC, "{}", rig.text);
        rig.now = rig.chip.run(rig.now + MS).at;
        loop {
            let chip_side = [scl, sda].map(|pad| !driven_low(&rig.chip, pad));
            let wanted = [chip_side[0] && !pull[0], chip_side[1] && !pull[1]];
            if wanted == lines {
                break;
            }
            let line = if wanted[0] != lines[0] { 0 } else { 1 };
            let before = lines;
            lines[line] = wanted[line];
            rig.chip
                .set_pad(rig.now, [scl, sda][line], if wanted[line] { 3.3 } else { 0.0 });
            device.see(before, lines, &mut pull);
        }
        rig.collect();
    }
    assert!(rig.text.contains("WHO_AM_I = 71"), "{}", rig.text);
    assert_eq!(device.registers[0x6b], 0x80);
    rig.clean();
}

#[test]
fn the_i2c_example_c3() {
    i2c_simple(Rig::new(Model::C3, "i2c-c3.bin"));
}

#[test]
fn the_i2c_example_c6() {
    i2c_simple(Rig::new(Model::C6, "i2c-c6.bin"));
}

#[test]
fn the_i2c_example_s3() {
    i2c_simple(Rig::s3("i2c-s3.bin"));
}

// CAN

const CAN_TX: u8 = 6;
const CAN_RX: u8 = 7;

const MODE: u32 = 0x0;
const COMMAND: u32 = 0x4;
const CAN_STATUS: u32 = 0x8;
const INTERRUPTS: u32 = 0xc;
const ARBITRATION: u32 = 0x2c;
const ERROR_CODE: u32 = 0x30;
const RECEIVE_ERRORS: u32 = 0x38;
const TRANSMIT_ERRORS: u32 = 0x3c;
const BUFFER: u32 = 0x40;

fn crc15(bits: &[u8]) -> u16 {
    bits.iter().fold(0u16, |crc, bit| {
        let next = (crc << 1) & 0x7fff;
        if *bit as u16 != crc >> 14 {
            next ^ 0x4599
        } else {
            next
        }
    })
}

fn bits_of(value: u32, count: u32) -> impl Iterator<Item = u8> {
    (0..count).rev().map(move |i| (value >> i & 1) as u8)
}

#[derive(Clone, Copy)]
struct Frame {
    id: u32,
    extended: bool,
    remote: bool,
    data: &'static [u8],
}

const fn frame(id: u32, data: &'static [u8]) -> Frame {
    Frame {
        id,
        extended: false,
        remote: false,
        data,
    }
}

impl Frame {
    /// Start of frame to the last bit of the CRC, not stuffed.
    fn body(&self) -> Vec<u8> {
        let mut bits = vec![0];
        if self.extended {
            bits.extend(bits_of(self.id >> 18, 11));
            bits.extend([1, 1]);
            bits.extend(bits_of(self.id, 18));
            bits.extend([self.remote as u8, 0, 0]);
        } else {
            bits.extend(bits_of(self.id, 11));
            bits.extend([self.remote as u8, 0, 0]);
        }
        bits.extend(bits_of(self.data.len() as u32, 4));
        if !self.remote {
            self.data.iter().for_each(|byte| bits.extend(bits_of(*byte as u32, 8)));
        }
        let crc = crc15(&bits);
        bits.extend(bits_of(crc as u32, 15));
        bits
    }

    /// As sent: stuffed, then delimiter, slot, delimiter and end of frame.
    fn wire(&self) -> Vec<bool> {
        stuffed(&self.body())
    }

    /// The registers of the buffer.
    fn registers(&self) -> Vec<u32> {
        let info = (self.extended as u32) << 7 | (self.remote as u32) << 6 | self.data.len() as u32;
        let mut bytes = vec![info];
        if self.extended {
            bytes.extend((self.id << 3).to_be_bytes().map(u32::from));
        } else {
            bytes.extend(((self.id << 5) as u16).to_be_bytes().map(u32::from));
        }
        if !self.remote {
            bytes.extend(self.data.iter().map(|byte| *byte as u32));
        }
        bytes
    }
}

fn stuffed(body: &[u8]) -> Vec<bool> {
    let mut wire: Vec<bool> = Vec::new();
    for bit in body {
        wire.push(*bit != 0);
        let tail = &wire[wire.len().saturating_sub(5)..];
        if tail.len() == 5 && tail.iter().all(|level| *level == tail[0]) {
            wire.push(!tail[0]);
        }
    }
    wire.extend([true; 10]);
    wire
}

/// The check value of CRC-15/CAN.
#[test]
fn the_test_has_the_crc_of_can() {
    let bits: Vec<u8> = b"123456789".iter().flat_map(|byte| bits_of(*byte as u32, 8)).collect();
    assert_eq!(crc15(&bits), 0x059e);
}

/// 20 quanta of 8 APB clocks a bit, the sample point after 16.
const TIMING: [u32; 2] = [3, 14 | 3 << 4];

struct Bus {
    chip: Esp,
    bit: Ps,
    /// What the other node drives.
    other: bool,
    level: bool,
    /// Every change of what the chip drives.
    edges: Vec<(Ps, bool)>,
}

impl Bus {
    /// A transceiver between GPIO6, GPIO7 and the bus.
    fn new(mode: u32) -> Bus {
        let mut chip = chip(&[STOP]);
        enable(&mut chip, 19);
        // Signal 74 is TWAI both ways.
        connect(&mut chip, CAN_TX as u32, 74, 0, false);
        connect(&mut chip, CAN_RX as u32, 128, 74, false);
        put(&mut chip, TWAI + 0x18, TIMING[0]);
        put(&mut chip, TWAI + 0x1c, TIMING[1]);
        // Accept all.
        for index in 4..8 {
            put(&mut chip, TWAI + BUFFER + 4 * index, 0xff);
        }
        put(&mut chip, TWAI + 0x10, 0xff);
        chip.stop_on(1 << CAN_TX);
        let now = chip.time();
        chip.set_pad(now, CAN_RX, 3.3);
        put(&mut chip, TWAI + MODE, mode);
        let mut bus = Bus {
            chip,
            bit: 0,
            other: true,
            level: true,
            edges: Vec::new(),
        };
        // Found out from the chip itself, then checked against the registers.
        bus.bit = bus.measure_bit();
        bus.run(20 * bus.bit);
        bus.edges.clear();
        bus
    }

    fn measure_bit(&mut self) -> Ps {
        // APB runs with the processor at half the crystal here: 8 clocks a quantum.
        20 * 8 * (SEC / 20_000_000)
    }

    fn settle(&mut self) {
        let level = self.other && !driven_low(&self.chip, CAN_TX);
        if level != self.level {
            self.level = level;
            let t = self.chip.time();
            self.chip.set_pad(t, CAN_RX, if level { 3.3 } else { 0.0 });
        }
    }

    fn until(&mut self, until: Ps) {
        loop {
            self.settle();
            let run = self.chip.run(until);
            for event in self.chip.drain_events() {
                let Event::Pad { pin, pad } = event.event;
                if pin == CAN_TX {
                    self.edges.push((event.t, pad.drive.is_some_and(|d| d.volts > 1.65)));
                }
            }
            if run.at >= until && run.stop == RunStop::Until {
                self.settle();
                return;
            }
        }
    }

    fn run(&mut self, time: Ps) {
        self.until(self.chip.time() + time);
    }

    /// The other node drives these bits from `start`; says what the bus showed.
    fn play_at(&mut self, start: Ps, bits: &[bool]) -> Vec<bool> {
        let mut seen = Vec::new();
        for (index, level) in bits.iter().enumerate() {
            let t = start + index as u64 * self.bit;
            self.until(t);
            self.other = *level;
            self.settle();
            self.until(t + self.bit * 3 / 4);
            seen.push(self.level);
        }
        self.until(start + bits.len() as u64 * self.bit);
        self.other = true;
        self.settle();
        seen
    }

    fn play(&mut self, bits: &[bool]) -> Vec<bool> {
        self.play_at(self.chip.time() + US, bits)
    }

    /// Waits for the chip's start bit and reads `count` bits, answering with a dominant one in
    /// the slot `acknowledge`.
    fn listen(&mut self, count: usize, acknowledge: Option<usize>) -> Vec<bool> {
        self.other = true;
        let limit = self.chip.time() + 100 * MS;
        let start = loop {
            if let Some(edge) = self.edges.iter().find(|edge| !edge.1) {
                break edge.0;
            }
            assert!(self.chip.time() < limit, "nothing sent");
            let next = self.chip.time() + US;
            self.until(next);
        };
        let bits: Vec<bool> = (0..count).map(|index| Some(index) != acknowledge).collect();
        let seen = self.play_at(start, &bits);
        self.edges.clear();
        seen
    }

    fn put(&mut self, offset: u32, value: u32) {
        put(&mut self.chip, TWAI + offset, value);
        self.settle();
    }

    fn get(&mut self, offset: u32) -> u32 {
        get(&mut self.chip, TWAI + offset)
    }

    fn send(&mut self, frame: Frame, command: u32) {
        for (index, value) in frame.registers().iter().enumerate() {
            self.put(BUFFER + 4 * index as u32, *value);
        }
        self.edges.clear();
        self.put(COMMAND, command);
    }

    fn buffer(&mut self, count: usize) -> Vec<u32> {
        (0..count).map(|index| self.get(BUFFER + 4 * index as u32)).collect()
    }
}

const FRAMES: [Frame; 5] = [
    frame(0x555, &[0x12, 0x34]),
    // Long runs of equal bits: stuffed all over.
    frame(0x000, &[0, 0, 0, 0, 0, 0, 0, 0]),
    frame(0x7f0, &[0xff, 0xff, 0x0f, 0x80]),
    Frame {
        id: 0x1234_5678,
        extended: true,
        remote: false,
        data: &[0xde, 0xad, 0xbe],
    },
    Frame {
        id: 0x123,
        extended: false,
        remote: true,
        data: &[0, 0],
    },
];

#[test]
fn frames_go_out_as_the_standard_has_them() {
    let mut bus = Bus::new(0);
    for (number, frame) in FRAMES.into_iter().enumerate() {
        let wire = frame.wire();
        let slot = wire.len() - 9;
        bus.send(frame, 1);
        assert_eq!(bus.get(CAN_STATUS) & 0x2c, 0x20, "sending");
        let seen = bus.listen(wire.len() + 3, Some(slot));
        let mut wanted = wire.clone();
        wanted[slot] = false;
        assert_eq!(seen[..wire.len()], wanted, "frame {number}");
        bus.run(2 * bus.bit);
        assert_eq!(bus.get(CAN_STATUS) & 0x2c, 0x0c, "sent {number}");
        assert_eq!(bus.get(INTERRUPTS) & 2, 2);
        assert_eq!(bus.get(TRANSMIT_ERRORS), 0);
    }
}

#[test]
fn frames_of_others_are_received_and_acknowledged() {
    let mut bus = Bus::new(0);
    for (number, frame) in FRAMES.into_iter().enumerate() {
        let wire = frame.wire();
        let seen = bus.play(&wire);
        assert!(!seen[wire.len() - 9], "acknowledged {number}");
        bus.run(4 * bus.bit);
        assert_eq!(bus.get(INTERRUPTS) & 1, 1);
        let wanted = frame.registers();
        assert_eq!(bus.buffer(wanted.len()), wanted, "frame {number}");
        bus.put(COMMAND, 4);
        assert_eq!(bus.get(CAN_STATUS) & 1, 0);
    }
    assert_eq!(bus.get(RECEIVE_ERRORS), 0);
}

#[test]
fn the_acceptance_filter_and_the_fifo() {
    let mut bus = Bus::new(1 | 8);
    // One filter for identifier 0x555, any data.
    for (index, value) in [0x555 >> 3, 0x555 << 5 & 0xff, 0, 0, 0, 0x1f, 0xff, 0xff]
        .into_iter()
        .enumerate()
    {
        bus.put(BUFFER + 4 * index as u32, value);
    }
    bus.put(MODE, 8);
    bus.run(20 * bus.bit);
    let other = frame(0x554, &[1]);
    let seen = bus.play(&other.wire());
    assert!(!seen[other.wire().len() - 9], "acknowledged all the same");
    bus.run(4 * bus.bit);
    assert_eq!(bus.get(0x74), 0);
    // Frames of 8 bytes take 11 of the 64.
    let wanted = frame(0x555, &[1, 2, 3, 4, 5, 6, 7, 8]);
    for _ in 0..6 {
        bus.play(&wanted.wire());
        bus.run(4 * bus.bit);
    }
    assert_eq!(bus.get(0x74), 5);
    assert_eq!(bus.get(CAN_STATUS) & 3, 3);
    assert_eq!(bus.get(INTERRUPTS) & 8, 8);
    bus.put(COMMAND, 8);
    assert_eq!(bus.get(CAN_STATUS) & 3, 1);
}

/// Nobody acknowledges: error flags and retries, up to error passive, and there it stays.
#[test]
fn without_a_second_node_no_frame_gets_through() {
    let mut bus = Bus::new(0);
    let sent = frame(0x555, &[0x12]);
    bus.send(sent, 1);
    let slot = sent.wire().len() - 9;
    let seen = bus.listen(slot + 8, None);
    // The error flag follows the empty slot.
    assert_eq!(
        seen[slot..slot + 8],
        [true, false, false, false, false, false, false, true]
    );
    assert_eq!(bus.get(ERROR_CODE), 3 << 6 | 0x19);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 8);
    bus.run(100 * MS);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 128);
    // Warning and passive have been reported.
    assert_eq!(bus.get(INTERRUPTS) & 0xa4, 0xa4);
    assert_eq!(bus.get(CAN_STATUS) & 0xc0, 0x40);
    bus.put(COMMAND, 2);
    bus.run(2 * MS);
    assert_eq!(bus.get(CAN_STATUS) & 0x2c, 0x04, "aborted");
}

#[test]
fn a_single_shot_is_not_repeated() {
    let mut bus = Bus::new(0);
    bus.send(frame(0x555, &[0x12]), 3);
    bus.run(10 * MS);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 8);
    assert_eq!(bus.get(CAN_STATUS) & 0x2c, 0x04);
}

#[test]
fn damaged_frames_are_refused() {
    let mut bus = Bus::new(0);
    let good = frame(0x555, &[0x12, 0x34]);
    // A wrong CRC: no acknowledge, and the flag after the delimiter of the slot.
    let mut body = good.body();
    let last = body.len() - 1;
    body[last] ^= 1;
    let wire = stuffed(&body);
    let slot = wire.len() - 9;
    let seen = bus.play(&wire);
    assert!(seen[slot] && seen[slot + 1], "no acknowledge");
    assert_eq!(seen[slot + 2..slot + 8], [false; 6]);
    bus.run(20 * bus.bit);
    assert_eq!(bus.get(ERROR_CODE), 3 << 6 | 1 << 5 | 0x08);
    assert_eq!(bus.get(RECEIVE_ERRORS), 1);

    // Six equal bits.
    let seen = bus.play(&[false, false, false, false, false, false, true, true, true, true]);
    assert_eq!(seen[6..], [false; 4], "flag");
    bus.run(30 * bus.bit);
    assert_eq!(bus.get(ERROR_CODE), 2 << 6 | 1 << 5 | 0x0a);
    assert_eq!(bus.get(RECEIVE_ERRORS), 2);

    // A dominant bit where the delimiter of the CRC belongs.
    let mut wire = good.wire();
    let delimiter = wire.len() - 10;
    wire[delimiter] = false;
    bus.play(&wire[..=delimiter]);
    bus.run(30 * bus.bit);
    assert_eq!(bus.get(ERROR_CODE), 1 << 6 | 1 << 5 | 0x1a);
    assert_eq!(bus.get(RECEIVE_ERRORS), 3);
    assert_eq!(bus.get(0x74), 0);

    // A good one counts the errors down again.
    bus.play(&good.wire());
    bus.run(4 * bus.bit);
    assert_eq!((bus.get(RECEIVE_ERRORS), bus.get(0x74)), (2, 1));
}

#[test]
fn the_lower_identifier_wins_the_bus() {
    let mut bus = Bus::new(0);
    let (mine, theirs) = (frame(0x555, &[1]), frame(0x554, &[2]));
    bus.send(mine, 1);
    let wire = theirs.wire();
    // Both start together.
    let start = bus.edges.iter().find(|edge| !edge.1).map(|edge| edge.0);
    let start = start.unwrap_or_else(|| bus.chip.time());
    let seen = bus.play_at(start, &wire);
    assert_eq!(seen[..19], wire[..19]);
    assert!(!seen[wire.len() - 9], "it receives the winner");
    bus.edges.clear();
    // The eleventh identifier bit is number 10.
    assert_eq!(bus.get(ARBITRATION), 10);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 0);
    // Then it sends its own.
    let wire = mine.wire();
    let seen = bus.listen(wire.len(), Some(wire.len() - 9));
    assert_eq!(seen[..wire.len() - 9], wire[..wire.len() - 9]);
    bus.run(4 * bus.bit);
    let interrupts = bus.get(INTERRUPTS);
    assert_eq!(interrupts & 0x43, 0x43);
    assert_eq!(bus.buffer(4), theirs.registers());
}

/// Every dominant bit that the other node adds to the frame costs 8, until the node leaves the
/// bus; it comes back after 128 pauses of 11 recessive bits.
#[test]
fn bus_off_and_back() {
    let mut bus = Bus::new(0);
    let sent = frame(0x555, &[0xff]);
    // The first recessive bit behind the arbitration field.
    let jammed = 20 + sent.wire()[20..].iter().position(|level| *level).unwrap() as u64;
    bus.send(sent, 1);
    let mut tries = 0;
    let mut start = bus.chip.time();
    while bus.get(CAN_STATUS) & 0x80 == 0 {
        // Jam the bus as soon as the chip releases it after its start bit.
        bus.until(start);
        bus.edges.clear();
        while !bus.edges.iter().any(|edge| !edge.1) {
            bus.run(US / 2);
        }
        let edge = bus.edges.iter().find(|edge| !edge.1).unwrap().0;
        bus.play_at(edge + jammed * bus.bit, &[false]);
        // Past the flag, its delimiter and the pause.
        start = bus.chip.time() + 7 * bus.bit;
        tries += 1;
        assert!(tries <= 40, "{}", bus.get(TRANSMIT_ERRORS));
        if bus.get(CAN_STATUS) & 0x80 == 0 {
            assert_eq!(bus.get(TRANSMIT_ERRORS), 8 * tries);
        }
    }
    assert_eq!(tries, 32);
    assert_eq!(bus.get(MODE) & 1, 1);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 127);
    assert_eq!(bus.get(INTERRUPTS) & 4, 4);
    bus.put(MODE, 0);
    bus.run(100 * 11 * bus.bit);
    assert_eq!(bus.get(CAN_STATUS) & 0x80, 0x80);
    assert!((20..30).contains(&bus.get(TRANSMIT_ERRORS)));
    bus.run(30 * 11 * bus.bit);
    assert_eq!(bus.get(CAN_STATUS) & 0x80, 0);
    assert_eq!(bus.get(TRANSMIT_ERRORS), 0);
    assert_eq!(bus.get(INTERRUPTS) & 4, 4);
}

#[test]
fn a_listener_stays_silent() {
    let mut bus = Bus::new(2);
    let wire = frame(0x555, &[1]).wire();
    let seen = bus.play(&wire);
    assert!(seen[wire.len() - 9], "no acknowledge");
    bus.run(4 * bus.bit);
    assert!(bus.edges.is_empty());
}

#[test]
fn a_self_test_needs_no_acknowledge() {
    let mut bus = Bus::new(4);
    let sent = frame(0x555, &[0x42]);
    bus.send(sent, 0x10);
    bus.run(MS);
    assert_eq!(bus.get(INTERRUPTS) & 3, 3);
    assert_eq!(bus.buffer(4), sent.registers());
}

/// `peripherals/twai/twai_self_test`: three rounds of a hundred frames to itself.
fn twai_self_test<C: Chip>(mut rig: Rig<C>) {
    // The transceiver: what GPIO0 sends comes back on GPIO2.
    rig.chip.stop_on(1);
    let mut high = true;
    rig.chip.set_pad(0, 2, 3.3);
    while !rig.text.contains("Driver uninstalled") {
        assert!(rig.now < 15 * SEC, "{}", rig.text);
        rig.now = rig.chip.run(rig.now + MS).at;
        if driven_low(&rig.chip, 0) == high {
            high = !high;
            rig.chip.set_pad(rig.now, 2, if high { 3.3 } else { 0.0 });
        }
        rig.collect();
    }
    for message in [0, 99] {
        let line = format!("Msg received - Data = {message}\u{1b}");
        assert!(rig.text.contains(&line), "{}", rig.text);
    }
    assert_eq!(rig.text.matches("Msg received").count(), 300);
    rig.clean();
}

#[test]
fn the_twai_example_c3() {
    twai_self_test(Rig::new(Model::C3, "twai-c3.bin"));
}

#[test]
fn the_twai_example_s3() {
    twai_self_test(Rig::s3("twai-s3.bin"));
}

// Fast GPIO

/// The processor drives a pad from a register of its own and reads another one there.
#[test]
fn the_processor_has_pads_of_its_own() {
    const WORD: u32 = RAM + 0x800;
    let program = [
        addi(5, 0, 1),
        csrw(0x805, 5),
        csrr(6, 0x804),
        lui(7, WORD + 0x800),
        sw(6, 7, 0x800),
        csrr(6, 0x805),
        sw(6, 7, 0x804),
        STOP,
    ];
    let mut chip = chip(&program);
    // Signal 28 is the first line both ways.
    connect(&mut chip, 3, 28, 0, false);
    connect(&mut chip, 5, 128, 28, false);
    let now = chip.time();
    chip.set_pad(now, 5, 3.3);
    assert!(driven_low(&chip, 3));
    pass(&mut chip, 10 * US);
    assert!(!driven_low(&chip, 3));
    assert_eq!([get(&mut chip, WORD), get(&mut chip, WORD + 4)], [1, 1]);
}

// UART wake-up

/// Light sleep ends when the receive line has risen as often as the threshold says, plus three.
#[test]
fn edges_on_the_receive_line_end_a_light_sleep() {
    let mut chip = chip(&[STOP]);
    enable(&mut chip, 5);
    put(&mut chip, UART1 + 0x78, 0x0370_0000);
    put(&mut chip, UART1 + 0x14, 347 | 4 << 20);
    put(&mut chip, UART1 + 0x20, 3 << 2 | 1 << 4);
    connect(&mut chip, 5, 128, 9, false);
    let now = chip.time();
    chip.set_pad(now, 5, 3.3);
    // Threshold 2: five rising edges.
    put(&mut chip, UART1 + 0x38, 2);
    put(&mut chip, LOW_POWER + 0x3c, 1 << (15 + 7));
    put(&mut chip, LOW_POWER + 0x18, 1 << 31);
    let asleep = |chip: &mut Esp| get(chip, LOW_POWER + 0x18) >> 31 != 0;
    for edge in 1..=5 {
        assert!(asleep(&mut chip), "before edge {edge}");
        let t = chip.time() + 10 * US;
        chip.run(t);
        chip.set_pad(t, 5, 0.0);
        chip.set_pad(t + 5 * US, 5, 3.3);
        pass(&mut chip, MS);
    }
    assert!(!asleep(&mut chip));
    assert_eq!(get(&mut chip, LOW_POWER + 0xf8), 1 << 7);
    // The characters that woke it are lost.
    assert_eq!(get(&mut chip, UART1 + 0x1c) & 0x3ff, 0);
}
