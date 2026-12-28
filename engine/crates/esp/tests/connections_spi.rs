//! SPI2 as master and as slave, seen from its pads.

mod common;

use common::bench::{Bench, LAST, MODELS};
use common::Rig;
use esp::{Esp, Model};
use silicon::chip::{Chip, Event, Stamped};
use silicon::time::{Ps, SEC, US};

const TRIGGER: u32 = 0;

// Registers
const COMMAND: u32 = 0;
const ADDRESS: u32 = 4;
const CONTROL: u32 = 8;
const CLOCK: u32 = 0xc;
const USER: u32 = 0x10;
const USER1: u32 = 0x14;
const USER2: u32 = 0x18;
const LENGTH: u32 = 0x1c;
const MISC: u32 = 0x20;
const DMA: u32 = 0x30;
const RAW: u32 = 0x3c;
const BUFFER: u32 = 0x98;
const SLAVE: u32 = 0xe0;
const SLAVE1: u32 = 0xe4;

// Bits of USER
const DUPLEX: u32 = 1;
const HOLD: u32 = 1 << 6;
const SETUP: u32 = 1 << 7;
const OUT_EDGE: u32 = 1 << 9;
const WRITE_DUAL: u32 = 1 << 12;
const WRITE_QUAD: u32 = 1 << 13;
const ONE_LINE: u32 = 1 << 17;
const READ_HIGH: u32 = 1 << 24;
const WRITE_HIGH: u32 = 1 << 25;
const MOSI: u32 = 1 << 27;
const MISO: u32 = 1 << 28;
const DUMMY: u32 = 1 << 29;
const HAS_ADDRESS: u32 = 1 << 30;
const HAS_COMMAND: u32 = 1 << 31;

const DONE: u32 = 1 << 12;
const RUN: u32 = 1 << 24;
const RX_DMA: u32 = 1 << 27;
const TX_DMA: u32 = 1 << 28;

// Pads, the same for both chips
const D: u8 = 2;
const Q: u8 = 3;
const WP: u8 = 4;
const HD: u8 = 5;
const CLK: u8 = 6;
const CS: u8 = 7;

/// SPI2 through the GPIO matrix at 1 MHz from the 40 MHz crystal.
fn bench(model: Model) -> Bench {
    let mut bench = Bench::new(model);
    let (gpio, mux) = match model {
        Model::C3 => (0x6000_4000, 0x6000_9000),
        Model::C6 => (0x6009_1000, 0x6009_0000),
        Model::S3 | Model::Esp32 => unreachable!("these tests are for the RISC-V chips"),
    };
    let through = if model == Model::C3 { 1 << 6 } else { 1 << 7 };
    for (pad, signal) in [(D, 0x41), (Q, 0x40), (WP, 0x43), (HD, 0x42), (CLK, 0x3f), (CS, 0x44)] {
        bench.put(gpio + 0x554 + 4 * pad as u32, signal);
        bench.put(gpio + 0x154 + 4 * signal, pad as u32 | through);
        bench.put(mux + 4 + 4 * pad as u32, 1 << 12 | 2 << 10 | 1 << 9);
    }
    let spi = bench.spi;
    bench.put(spi + CLOCK, 39 << 12 | 19 << 6 | 39);
    bench.put(spi + USER, 0);
    bench.drain_events();
    bench
}

fn high(event: &Stamped) -> Option<(u8, Option<bool>)> {
    let Event::Pad { pin, pad } = event.event;
    Some((pin, pad.drive.map(|drive| drive.volts > 1.65)))
}

/// What the pads show over time.
struct Trace {
    changes: Vec<(Ps, u8, Option<bool>)>,
    first: [Option<bool>; 8],
}

impl Trace {
    fn at(&self, pad: u8, t: Ps) -> Option<bool> {
        let mut changes = self.changes.iter().rev();
        changes
            .find(|change| change.1 == pad && change.0 <= t)
            .map_or(self.first[pad as usize], |change| change.2)
    }

    fn edges(&self, pad: u8, level: bool) -> Vec<Ps> {
        let mut changes = self.changes.iter();
        std::iter::from_fn(|| changes.find(|change| change.1 == pad && change.2 == Some(level)))
            .map(|change| change.0)
            .collect()
    }

    /// The bits on a pad at these times.
    fn bits(&self, pad: u8, times: &[Ps]) -> u64 {
        times
            .iter()
            .fold(0, |bits, t| bits << 1 | (self.at(pad, *t) == Some(true)) as u64)
    }
}

/// Runs a transfer to its end. `board` sees every change of a pad at its time.
fn transfer(bench: &mut Bench, mut board: impl FnMut(&mut Esp, u8, Option<bool>, Ps)) -> Trace {
    let spi = bench.spi;
    bench.chip.drain_events();
    let level = |pad: u8| bench.chip.pad(pad).drive.map(|drive| drive.volts > 1.65);
    let mut trace = Trace {
        first: std::array::from_fn(|pad| level(pad as u8)),
        changes: Vec::new(),
    };
    bench.chip.stop_on(u128::MAX);
    bench.put(spi + RAW + 4, 0);
    bench.put(spi + 0x38, u32::MAX);
    bench.put(spi + COMMAND, RUN);
    let until = bench.time() + 2000 * US;
    while bench.get(spi + RAW) & DONE == 0 {
        assert!(bench.time() < until, "the transfer does not end");
        let slice = bench.time() + 100 * US;
        bench.chip.run(slice);
        for event in bench.chip.drain_events() {
            if let Some((pad, level)) = high(&event) {
                trace.changes.push((event.t, pad, level));
                board(&mut bench.chip, pad, level, event.t);
            }
        }
    }
    assert_eq!(bench.get(spi + COMMAND) & RUN, 0);
    bench.chip.stop_on(0);
    trace
}

fn quiet(_: &mut Esp, _: u8, _: Option<bool>, _: Ps) {}

/// Sets clock polarity and phase as the driver of ESP-IDF does.
fn mode(mode: u32) -> (u32, u32) {
    let idle_high = (mode >= 2) as u32;
    let out_edge = if mode == 1 || mode == 2 { OUT_EDGE } else { 0 };
    (idle_high << 29, out_edge)
}

/// Changes and samples are where the four modes want them, and the select frames it all.
#[test]
fn a_byte_in_each_mode() {
    for model in MODELS {
        for number in 0..4 {
            let mut bench = bench(model);
            let spi = bench.spi;
            let (misc, user) = mode(number);
            // Only the first of the chip selects.
            bench.put(spi + MISC, 0x3e | misc);
            bench.put(spi + USER, MOSI | user | SETUP | HOLD);
            // 3 periods of setup, 2 of hold.
            bench.put(spi + USER1, 2 << 17 | 2 << 22);
            bench.put(spi + LENGTH, 7);
            bench.put(spi + BUFFER, 0xa6);
            let trace = transfer(&mut bench, quiet);

            let idle = number >= 2;
            assert_eq!(trace.first[CLK as usize], Some(idle));
            assert_eq!(trace.first[CS as usize], Some(true));
            let (leading, trailing) = (trace.edges(CLK, !idle), trace.edges(CLK, idle));
            assert_eq!((leading.len(), trailing.len()), (8, 8), "mode {number}");
            assert!(leading.windows(2).all(|pair| pair[1] - pair[0] == US));
            assert!(trailing[0] - leading[0] == US / 2);
            let samples = if number % 2 == 0 { &leading } else { &trailing };
            assert_eq!(trace.bits(D, samples), 0xa6, "{model:?} mode {number}");
            // No change of the data for half a period on either side.
            for t in samples {
                assert_eq!(trace.at(D, t - US / 2 + 1), trace.at(D, t + US / 2 - 1));
            }
            let (down, up) = (trace.edges(CS, false), trace.edges(CS, true));
            assert_eq!((down.len(), up.len()), (1, 1));
            let before = if number % 2 == 0 { US / 2 } else { 0 };
            assert_eq!(leading[0] - down[0], 3 * US + before);
            assert_eq!(up[0] - trailing[7], 2 * US + US / 2 - before);
            assert!(bench.drain_findings().is_empty());
        }
    }
}

/// A memory is read: command, address, dummy bits, then data from the other side.
#[test]
fn phases_follow_one_another() {
    let mut bench = bench(Model::C3);
    let spi = bench.spi;
    bench.put(spi + MISC, 0x3e);
    bench.put(spi + USER, HAS_COMMAND | HAS_ADDRESS | DUMMY | MISO);
    bench.put(spi + USER1, 23 << 27 | 4);
    bench.put(spi + USER2, 7 << 28 | 0x0b);
    bench.put(spi + ADDRESS, 0x1234_5600);
    bench.put(spi + LENGTH, 47);
    let reply = 0xc0ff_ee12_3456u64;
    let mut falls = 0;
    let trace = transfer(&mut bench, |chip, pad, level, t| {
        if (pad, level) == (CLK, Some(false)) {
            falls += 1;
            // The first data bit follows on 8 + 24 + 5 clocks.
            if (37..85).contains(&falls) {
                let bit = reply >> (84 - falls) & 1;
                chip.set_pad(t, Q, 3.3 * bit as f64);
            }
        }
    });
    let samples = trace.edges(CLK, true);
    assert_eq!(samples.len(), 8 + 24 + 5 + 48);
    assert_eq!(trace.bits(D, &samples[..32]), 0x0b12_3456);
    assert_eq!(
        bench.get_bytes(spi + BUFFER, 6),
        [0xc0, 0xff, 0xee, 0x12, 0x34, 0x56],
        "the first byte is the lowest"
    );
}

/// Without the setting for both directions at once a transfer writes first and then reads.
#[test]
fn half_duplex_writes_and_then_reads() {
    for (duplex, clocks) in [(DUPLEX, 16), (0, 32)] {
        let mut bench = bench(Model::C6);
        let spi = bench.spi;
        bench.put(spi + USER, MOSI | MISO | duplex);
        bench.put(spi + LENGTH, 15);
        bench.put(spi + BUFFER, 0x5aa5);
        let trace = transfer(&mut bench, |chip, pad, level, t| {
            // The other side sends back the opposite.
            if let (D, Some(high)) = (pad, level) {
                chip.set_pad(t, Q, if high { 0.0 } else { 3.3 });
            }
        });
        let samples = trace.edges(CLK, true);
        assert_eq!(samples.len(), clocks);
        assert_eq!(trace.bits(D, &samples[..16]), 0xa55a);
        let received = bench.get(spi + BUFFER) & 0xffff;
        assert_eq!(received, if duplex != 0 { 0xa55a } else { 0xffff });
    }
}

#[test]
fn the_lowest_bit_can_go_first() {
    for model in MODELS {
        let mut bench = bench(model);
        let spi = bench.spi;
        let (read, write) = if model == Model::C3 {
            (1 << 25, 1 << 26)
        } else {
            (1 << 23, 1 << 25)
        };
        for (order, sent, received) in [(write, 0b1100_1010, 0b1100_1010), (read, 0b0101_0011, 0b1100_1010)] {
            // 0x53 goes out; the line comes back to the input.
            let control = bench.get(spi + CONTROL) & !(read | write);
            bench.put(spi + CONTROL, control | order);
            bench.put(spi + USER, MOSI | MISO | DUPLEX | ONE_LINE);
            bench.put(spi + LENGTH, 7);
            bench.put(spi + BUFFER, 0x53);
            let trace = transfer(&mut bench, quiet);
            assert_eq!(trace.bits(D, &trace.edges(CLK, true)), sent);
            assert_eq!(bench.get(spi + BUFFER), received);
        }
    }
}

/// Dual and quad transfers: the lowest line carries the lowest bit of each group.
#[test]
fn several_lines_at_once() {
    let mut bench = bench(Model::C3);
    let spi = bench.spi;
    for (setting, control, lanes) in [(WRITE_DUAL, 1 << 14, 2), (WRITE_QUAD, 1 << 15, 4)] {
        let lines = [D, Q, WP, HD];
        let groups = |trace: &Trace, times: &[Ps]| {
            times.iter().fold(0, |value, t| {
                (0..lanes)
                    .rev()
                    .fold(value, |value, lane| value << 1 | trace.bits(lines[lane], &[*t]))
            })
        };
        bench.put(spi + USER, MOSI | setting);
        bench.put(spi + LENGTH, 15);
        bench.put(spi + BUFFER, 0x2d91);
        let trace = transfer(&mut bench, quiet);
        let samples = trace.edges(CLK, true);
        assert_eq!(samples.len(), 16 / lanes);
        assert_eq!(groups(&trace, &samples), 0x912d, "{lanes} lines");
        // WP and HD stay high while they are not in use.
        assert_eq!(trace.at(HD, samples[1]), Some(lanes == 2 || 0x912d >> 11 & 1 == 1));

        // Reading, the master lets go of the lines.
        let old = bench.get(spi + CONTROL) & !(3 << 14);
        bench.put(spi + CONTROL, old | control);
        bench.put(spi + USER, MISO);
        let mut group = 0;
        let trace = transfer(&mut bench, |chip, pad, level, t| {
            if (pad, level) == (CS, Some(false)) || (pad, level) == (CLK, Some(false)) {
                let shift = 16 - lanes as i32 * (group + 1);
                group += 1;
                for (lane, line) in lines[..lanes].iter().enumerate().filter(|_| shift >= 0) {
                    let bit = 0x3b6c >> shift >> lane & 1;
                    chip.set_pad(t, *line, 3.3 * bit as f64);
                }
            }
        });
        let samples = trace.edges(CLK, true);
        for (lane, line) in lines.iter().enumerate() {
            assert_eq!(
                trace.at(*line, samples[1]).is_none(),
                lane < lanes,
                "{lanes} lines, {line}"
            );
        }
        assert_eq!(bench.get(spi + BUFFER) & 0xffff, 0x6c3b);
    }
}

/// Either direction can use the upper half of the buffer.
#[test]
fn the_buffer_has_two_halves() {
    let mut bench = bench(Model::C3);
    let spi = bench.spi;
    for (half, sent, at) in [(READ_HIGH, 0x11, 32), (WRITE_HIGH, 0x22, 0)] {
        bench.put(spi + USER, MOSI | MISO | DUPLEX | ONE_LINE | half);
        bench.put(spi + LENGTH, 7);
        bench.put(spi + BUFFER, 0x11);
        bench.put(spi + BUFFER + 32, 0x22);
        transfer(&mut bench, quiet);
        assert_eq!(bench.get(spi + BUFFER + at), sent);
    }
}

/// The clock comes from the source over both dividers, or is the source itself.
#[test]
fn the_clock_divides_its_source() {
    let mut bench = bench(Model::C3);
    let spi = bench.spi;
    // From the 80 MHz of the PLL on: C3 only.
    for (clock, gate, period) in [
        (3 << 18 | 9 << 12, 0, US),
        (3 << 18 | 9 << 12, 4, US / 2),
        (1 << 31, 4, US / 80),
    ] {
        bench.put(spi + CLOCK, clock);
        bench.put(spi + 0xe8, gate | 3);
        bench.put(spi + USER, MOSI);
        bench.put(spi + LENGTH, 31);
        let trace = transfer(&mut bench, quiet);
        let edges = trace.edges(CLK, true);
        assert_eq!(edges.len(), 32);
        assert_eq!(edges[31] - edges[0], 31 * period);
    }
}

fn pattern(count: usize) -> Vec<u8> {
    (0..count).map(|index| (index * 5 + 1) as u8).collect()
}

#[test]
fn a_master_sends_and_receives_by_dma() {
    for model in MODELS {
        let mut bench = bench(model);
        let spi = bench.spi;
        let data = pattern(103);
        let (list, buffer) = bench.receive(2, TRIGGER, &[50, 200]);
        bench.send(0, TRIGGER, &data, &[7, 96]);
        bench.put(spi + DMA, RX_DMA | TX_DMA);
        bench.put(spi + USER, MOSI | MISO | DUPLEX | ONE_LINE);
        bench.put(spi + LENGTH, 103 * 8 - 1);
        transfer(&mut bench, quiet);
        assert_eq!(bench.get_bytes(buffer, 103), data);
        let second = bench.get(list + 12);
        assert_eq!((second & LAST, second >> 12 & 0xfff), (LAST, 53));
        assert_eq!(bench.get(spi + RAW) & 3, 0);
        assert!(bench.drain_findings().is_empty());
    }
}

#[test]
fn lists_that_are_too_short_are_reported() {
    let mut bench = bench(Model::C3);
    let spi = bench.spi;
    bench.receive(1, TRIGGER, &[8]);
    bench.send(0, TRIGGER, &pattern(6), &[6]);
    bench.put(spi + DMA, RX_DMA | TX_DMA);
    bench.put(spi + USER, MOSI | MISO | DUPLEX | ONE_LINE);
    bench.put(spi + LENGTH, 12 * 8 - 1);
    transfer(&mut bench, quiet);
    assert_eq!(bench.get(spi + RAW) & 3, 3);
    let codes: Vec<_> = bench.drain_findings().iter().map(|finding| finding.code).collect();
    assert_eq!(codes, ["spi-dma-underrun", "spi-dma-overrun"]);
}

#[test]
fn the_end_of_a_transfer_interrupts() {
    for (model, source) in [(Model::C3, 19), (Model::C6, 72)] {
        let mut bench = bench(model);
        let spi = bench.spi;
        bench.put(spi + USER, MOSI);
        bench.put(spi + LENGTH, 7);
        transfer(&mut bench, quiet);
        assert!(!bench.interrupt(source));
        bench.put(spi + 0x34, DONE);
        assert!(bench.interrupt(source));
        bench.put(spi + 0x38, DONE);
        assert!(!bench.interrupt(source));
    }
}

// Slave

/// Makes SPI2 a slave in one of the modes, as ESP-IDF's `spi_ll_slave_set_mode` does.
fn slave(model: Model, number: u32) -> Bench {
    let mut bench = bench(model);
    let spi = bench.spi;
    let falling = if number == 1 || number == 2 { 1 << 5 | 1 << 8 } else { 0 };
    bench.put(spi + MISC, ((number >= 2) as u32) << 29);
    bench.put(spi + USER, MOSI | MISO | DUPLEX | falling);
    bench.put(spi + SLAVE, 1 << 26 | (number % 2) << 2);
    let now = bench.time();
    bench.set_pad(now, CS, 3.3);
    bench.set_pad(now, CLK, if number >= 2 { 3.3 } else { 0.0 });
    bench.drain_events();
    bench
}

/// A master outside sends bits at 1 MHz and gives those that come back. The select stays active.
fn exchange(bench: &mut Bench, number: u32, bits: &str) -> String {
    let mut start = bench.time() + US;
    let set = |bench: &mut Bench, t: Ps, pad: u8, high: bool| {
        bench.chip.run(t);
        bench.set_pad(t, pad, if high { 3.3 } else { 0.0 });
    };
    let idle = number >= 2;
    set(bench, start, CS, false);
    start += US;
    let mut back = String::new();
    for bit in bits.chars() {
        if number.is_multiple_of(2) {
            set(bench, start, D, bit == '1');
        } else {
            set(bench, start, CLK, !idle);
            set(bench, start, D, bit == '1');
        }
        bench.chip.run(start + US / 2 - 1);
        let line = bench.chip.pad(Q).drive.expect("a selected slave drives its line");
        back.push(if line.volts > 1.65 { '1' } else { '0' });
        set(bench, start + US / 2, CLK, idle != number.is_multiple_of(2));
        if number.is_multiple_of(2) {
            set(bench, start + US, CLK, idle);
        }
        start += US;
    }
    back
}

fn release(bench: &mut Bench) {
    bench.pass(US);
    let now = bench.time();
    bench.set_pad(now, CS, 3.3);
}

fn text(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:08b}")).collect()
}

#[test]
fn a_slave_answers_in_each_mode() {
    for model in MODELS {
        for number in 0..4 {
            let mut bench = slave(model, number);
            let spi = bench.spi;
            let (sent, reply) = ([0x96, 0x0f, 0xe1], [0x35, 0xca, 0x81]);
            bench.put_bytes(spi + BUFFER, &reply);
            assert_eq!(bench.pad(Q).drive, None, "not selected");
            let back = exchange(&mut bench, number, &text(&sent));
            assert_eq!(back, text(&reply), "{model:?} mode {number}");
            assert_eq!(bench.get(spi + RAW) & DONE, 0);
            release(&mut bench);
            assert_eq!(bench.pad(Q).drive, None);
            assert_ne!(bench.get(spi + RAW) & DONE, 0);
            assert_eq!(bench.get_bytes(spi + BUFFER, 3), sent);
            assert_eq!(bench.get(spi + SLAVE1) & 0x3_ffff, 24);
        }
    }
}

/// The master may stop within a byte; the next transfer starts afresh.
#[test]
fn a_slave_takes_what_there_is_of_a_byte() {
    let mut bench = slave(Model::C3, 0);
    let spi = bench.spi;
    exchange(&mut bench, 0, "10101100101");
    release(&mut bench);
    assert_eq!(bench.get(spi + SLAVE1) & 0x3_ffff, 11);
    assert_eq!(bench.get(spi + BUFFER) & 0xffff, 0b1010_0000_1010_1100);
    bench.put(spi + BUFFER, 0x7e);
    assert_eq!(exchange(&mut bench, 0, "11110000"), text(&[0x7e]));
    release(&mut bench);
    assert_eq!(bench.get(spi + BUFFER) & 0xff, 0xf0);
}

#[test]
fn a_slave_that_is_not_selected_ignores_the_clock() {
    let mut bench = slave(Model::C6, 0);
    let spi = bench.spi;
    bench.put(spi + BUFFER, 0x1234);
    for _ in 0..8 {
        for volts in [3.3, 0.0] {
            let t = bench.time() + US;
            bench.set_pad(t, CLK, volts);
        }
    }
    assert_eq!(bench.get(spi + BUFFER), 0x1234);
    assert_eq!(bench.get(spi + RAW), 0);
    // It takes part when the select is wanted high.
    bench.put(spi + MISC, 1 << 23);
    let now = bench.time();
    bench.set_pad(now, CS, 0.0);
    bench.set_pad(now + US, CS, 3.3);
    assert!(bench.pad(Q).drive.is_some());
}

#[test]
fn a_slave_uses_dma() {
    for model in MODELS {
        let mut bench = slave(model, 0);
        let spi = bench.spi;
        let (sent, reply) = (pattern(21), pattern(40)[19..].to_vec());
        let (list, buffer) = bench.receive(1, TRIGGER, &[8, 100]);
        bench.send(0, TRIGGER, &reply, &[4, 17]);
        bench.put(spi + DMA, RX_DMA | TX_DMA);
        assert_eq!(exchange(&mut bench, 0, &text(&sent)), text(&reply));
        release(&mut bench);
        assert_eq!(bench.get_bytes(buffer, 21), sent);
        // The end of the transfer closes the descriptor.
        let second = bench.get(list + 12);
        assert_eq!((second & LAST, second >> 12 & 0xfff), (LAST, 13));
        assert_eq!(bench.get(spi + RAW) & 3, 0, "nothing was missing");
        assert!(bench.drain_findings().is_empty());

        // No list any more.
        bench.put(bench.dma + 0xe0, 1 << 20);
        exchange(&mut bench, 0, "1");
        assert_eq!(bench.get(spi + RAW) & 2, 2);
    }
}

// Programs

/// `fixtures/spi`: polling, DMA, and the phases of a memory through the driver of ESP-IDF. The
/// first device sends the opposite of what it gets, the second one counts from 0x11 on after a
/// command, an address and eight dummy bits.
fn master<C: Chip>(mut rig: Rig<C>) {
    const MISO: u8 = 2;
    const CLK: u8 = 6;
    const MOSI: u8 = 7;
    const FULL: usize = 10;
    const HALF: usize = 3;
    rig.chip
        .stop_on(1 << CLK | 1 << MOSI | 1 << FULL as u128 | 1 << HALF as u128);
    let mut levels = [true; 64];
    let (mut heard, mut rises, mut periods) = (0u64, 0, Vec::new());
    let (mut full_clocks, mut last) = (0, 0);
    rig.expect_with("done", 2 * SEC, |chip, event| {
        let Some((pad, Some(level))) = high(event) else { return };
        let set = |chip: &mut C, high: bool| chip.set_pad(event.t, MISO, if high { 3.3 } else { 0.0 });
        let before = std::mem::replace(&mut levels[pad as usize], level);
        if !levels[FULL] {
            if pad == MOSI || pad as usize == FULL {
                set(chip, !levels[MOSI as usize]);
            }
            if pad == CLK && level {
                full_clocks += 1;
            }
        } else if !levels[HALF] && pad == CLK && before != level {
            if level {
                // Mode 3 samples at the rising edge.
                heard = heard << 1 | levels[MOSI as usize] as u64;
                rises += 1;
                if rises > 1 {
                    periods.push(event.t - last);
                }
                last = event.t;
            } else if rises >= 40 {
                let bit = rises - 40;
                set(chip, (0x11 + bit / 8) >> (7 - bit % 8) & 1 != 0);
            }
            if rises == 32 && level {
                assert_eq!(heard, 0x0b12_3456, "command and address");
            }
        }
    });
    assert!(rig.text.contains("short 60 fe 7f 01"), "{}", rig.text);
    // FNV-1a over what the program sends and over its opposite.
    let sum = |change: u8| {
        (0..6000u32).fold(2_166_136_261u32, |sum, index| {
            let byte = (index * 7 + (index >> 8)) as u8 ^ change;
            (sum ^ byte as u32).wrapping_mul(16_777_619)
        })
    };
    let line = format!("dma tx {:08x} rx {:08x}, about 4800 us", sum(0), sum(0xff));
    assert!(rig.text.contains(&line), "{line}\n{}", rig.text);
    assert!(rig.text.contains("read 11 12 13 14 15"), "{}", rig.text);
    assert_eq!((full_clocks, rises), (32 + 6000 * 8, 80));
    assert!(periods.iter().all(|period| *period == US), "{periods:?}");
    rig.clean();
}

#[test]
fn spi_master_c3() {
    master(Rig::new(Model::C3, "spi-c3.bin"));
}

#[test]
fn spi_master_c6() {
    master(Rig::new(Model::C6, "spi-c6.bin"));
}

#[test]
fn spi_master_s3() {
    master(Rig::s3("spi-s3.bin"));
}
