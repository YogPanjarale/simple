//! LEDC, RMT and the ADC: through their registers while the processor does nothing, and with
//! examples of ESP-IDF.

mod common;

use common::code::{RAM, STOP};
use common::{chip, Rig};
use esp::{Esp, Esp32S3, Model, Parts};
use silicon::chip::{Chip, Event, Stamped};
use silicon::core::Processor;
use silicon::time::{Ps, MS, SEC, US};

/// Where the two chips have the blocks of this file.
struct Map {
    gpio: u32,
    rmt: u32,
    ledc: u32,
    adc: u32,
    io_mux: u32,
    ledc_signal: u32,
    rmt_signal: u32,
    /// Bit of the input selection that takes the signal from the matrix.
    in_matrix: u32,
}

const C3: Map = Map {
    gpio: 0x6000_4000,
    rmt: 0x6001_6000,
    ledc: 0x6001_9000,
    adc: 0x6004_0000,
    io_mux: 0x6000_9000,
    ledc_signal: 0x2d,
    rmt_signal: 0x33,
    in_matrix: 1 << 6,
};
const C6: Map = Map {
    gpio: 0x6009_1000,
    rmt: 0x6000_6000,
    ledc: 0x6000_7000,
    adc: 0x6000_e000,
    io_mux: 0x6009_0000,
    ledc_signal: 0,
    rmt_signal: 0x47,
    in_matrix: 1 << 7,
};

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

/// A C3 with the clocks of the three blocks on.
fn c3() -> Esp {
    let mut chip = chip(&[STOP]);
    let gates = get(&mut chip, 0x600c_0010);
    put(&mut chip, 0x600c_0010, gates | 1 << 9 | 1 << 11 | 1 << 28);
    chip
}

/// A C6 likewise, with the crystal as the clock of the LEDC and the RMT.
fn c6() -> Esp {
    let mut chip = Esp::new(Model::C6, Parts::default()).unwrap();
    chip.run(MS / 5);
    assert!(chip.write(RAM + 0x48_0000, 4, STOP));
    chip.core().set_pc(RAM + 0x48_0000);
    for (gate, clock) in [(0x2c, 0x30), (0x34, 0x38)] {
        put(&mut chip, 0x6009_6000 + gate, 1);
        put(&mut chip, 0x6009_6000 + clock, 3 << 20 | 1 << 22);
    }
    chip
}

/// Gives a pad to an output signal, with its input on as well.
fn route(chip: &mut Esp, map: &Map, pad: u32, signal: u32) {
    put(chip, map.io_mux + 4 + 4 * pad, 1 << 12 | 2 << 10 | 1 << 9);
    put(chip, map.gpio + 0x554 + 4 * pad, signal);
}

/// The changes of the level of a driven pad.
fn edges(events: &[Stamped], pad: u8) -> Vec<(Ps, bool)> {
    let mut edges: Vec<(Ps, bool)> = Vec::new();
    for event in events {
        let Event::Pad { pin, pad: state } = event.event;
        if let (true, Some(drive)) = (pin == pad, state.drive) {
            let high = drive.volts > 1.65;
            if edges.last().is_none_or(|last| last.1 != high) {
                edges.push((event.t, high));
            }
        }
    }
    edges
}

/// Times between a rise and the next fall, and the times of the rises.
fn pulses(edges: &[(Ps, bool)]) -> (Vec<Ps>, Vec<Ps>) {
    let whole = edges.windows(2).filter(|w| w[0].1);
    (
        whole.clone().map(|w| w[1].0 - w[0].0).collect(),
        whole.map(|w| w[0].0).collect(),
    )
}

fn near(got: Ps, wanted: Ps) -> bool {
    got.abs_diff(wanted) <= 1000
}

// LEDC

/// Timer 0 at 1 kHz from the 40 MHz crystal, with ten bits.
fn ledc_timer(chip: &mut Esp, model: Model) {
    let map = if model == Model::C3 { &C3 } else { &C6 };
    let config = match model {
        Model::C3 => {
            put(chip, map.ledc + 0xd0, 3);
            10 | 10_000 << 4 | 1 << 25
        }
        Model::C6 => 10 | 10_000 << 5 | 1 << 26,
        Model::S3 | Model::Esp32 => unreachable!("these tests are for the RISC-V chips"),
    };
    put(chip, map.ledc + 0xa0, config);
}

/// Duty in counts of the timer, high point likewise.
fn ledc_channel(chip: &mut Esp, map: &Map, n: u32, duty: u32, hpoint: u32) {
    let base = map.ledc + 0x14 * n;
    put(chip, base + 4, hpoint);
    put(chip, base + 8, duty << 4);
    put(chip, base + 0xc, 1 << 31 | 1 << 30 | 1 << 20 | 1 << 10);
    put(chip, base, 1 << 2 | 1 << 4);
}

#[test]
fn ledc_frequency_duty_and_high_point() {
    for (mut chip, model) in [(c3(), Model::C3), (c6(), Model::C6)] {
        let map = if model == Model::C3 { &C3 } else { &C6 };
        ledc_timer(&mut chip, model);
        route(&mut chip, map, 4, map.ledc_signal);
        route(&mut chip, map, 5, map.ledc_signal + 1);
        ledc_channel(&mut chip, map, 0, 256, 0);
        ledc_channel(&mut chip, map, 1, 256, 512);
        pass(&mut chip, 2 * MS);
        chip.drain_events();
        pass(&mut chip, 5 * MS);
        let events = chip.drain_events();
        let (first, rises) = pulses(&edges(&events, 4));
        let (second, shifted) = pulses(&edges(&events, 5));
        assert!(
            first.len() >= 4 && first.iter().all(|high| near(*high, 250 * US)),
            "{model:?} {first:?}"
        );
        assert!(rises.windows(2).all(|w| near(w[1] - w[0], MS)), "{model:?} {rises:?}");
        assert!(second.iter().all(|high| near(*high, 250 * US)), "{second:?}");
        assert!(
            near((shifted[0] + MS - rises[0]) % MS, 500 * US),
            "{rises:?} {shifted:?}"
        );
        // The overflow of the timer and the end of the duty change are reported.
        assert_eq!(get(&mut chip, map.ledc + 0xc0) & 0x31, 0x31);
        put(&mut chip, map.ledc + 0xcc, !0);
        assert_eq!(get(&mut chip, map.ledc + 0xc0), 0);
        pass(&mut chip, MS);
        assert_eq!(get(&mut chip, map.ledc + 0xc0), 1);
    }
}

#[test]
fn ledc_fades_in_steps() {
    let mut chip = c3();
    ledc_timer(&mut chip, Model::C3);
    route(&mut chip, &C3, 4, C3.ledc_signal);
    ledc_channel(&mut chip, &C3, 0, 100, 0);
    pass(&mut chip, 3 * MS);
    put(&mut chip, C3.ledc + 0xcc, !0);
    chip.drain_events();
    // Ten steps up, one every second period, by 50 each.
    put(&mut chip, C3.ledc + 0xc, 1 << 31 | 1 << 30 | 10 << 20 | 2 << 10 | 50);
    put(&mut chip, C3.ledc, 1 << 2 | 1 << 4);
    pass(&mut chip, 15 * MS);
    assert_eq!(get(&mut chip, C3.ledc + 0xc0) & 1 << 4, 0);
    pass(&mut chip, 10 * MS);
    assert_eq!(get(&mut chip, C3.ledc + 0xc0) & 1 << 4, 1 << 4);
    assert_eq!(get(&mut chip, C3.ledc + 0x10), 600 << 4);
    let (highs, _) = pulses(&edges(&chip.drain_events(), 4));
    let counts: Vec<Ps> = highs.iter().map(|high| (high * 1024 + MS / 2) / MS).collect();
    // Two periods at each duty.
    for step in 1..10 {
        let at_step = counts.iter().filter(|c| **c == 100 + 50 * step).count();
        assert_eq!(at_step, 2, "{counts:?}");
    }
    assert!(counts.windows(2).all(|w| w[1] >= w[0]), "{counts:?}");
    // Down again from there, without gaps between the steps.
    put(&mut chip, C3.ledc + 8, 600 << 4);
    put(&mut chip, C3.ledc + 0xc, 1 << 31 | 5 << 20 | 1 << 10 | 100);
    put(&mut chip, C3.ledc, 1 << 2 | 1 << 4);
    pass(&mut chip, 10 * MS);
    assert_eq!(get(&mut chip, C3.ledc + 0x10), 100 << 4);
}

#[test]
fn ledc_gamma_ramps_of_the_c6() {
    let mut chip = c6();
    ledc_timer(&mut chip, Model::C6);
    route(&mut chip, &C6, 4, C6.ledc_signal);
    // Up by 4 times 100, then down by 2 times 50.
    for (index, entry) in [1 | 1 << 1 | 100 << 11 | 4 << 21, 1 << 1 | 50 << 11 | 2 << 21]
        .into_iter()
        .enumerate()
    {
        put(&mut chip, C6.ledc + 0x104, index as u32);
        put(&mut chip, C6.ledc + 0x100, entry);
    }
    put(&mut chip, C6.ledc + 0x108, 1);
    assert_eq!(get(&mut chip, C6.ledc + 0x10c), 1 << 1 | 50 << 11 | 2 << 21);
    put(&mut chip, C6.ledc + 0x180, 2);
    ledc_channel(&mut chip, &C6, 0, 100, 0);
    pass(&mut chip, 4 * MS);
    assert!((200 << 4..=500 << 4).contains(&get(&mut chip, C6.ledc + 0x10)));
    pass(&mut chip, 6 * MS);
    assert_eq!(get(&mut chip, C6.ledc + 0x10), 400 << 4);
    assert_eq!(get(&mut chip, C6.ledc + 0xc0) & 1 << 4, 1 << 4);
}

#[test]
fn ledc_pause_idle_overflow_count_and_reset() {
    let mut chip = c3();
    ledc_timer(&mut chip, Model::C3);
    route(&mut chip, &C3, 4, C3.ledc_signal);
    ledc_channel(&mut chip, &C3, 0, 512, 0);
    pass(&mut chip, 2 * MS);
    // Three overflows are counted.
    put(&mut chip, C3.ledc + 0xc8, 1 << 10);
    put(&mut chip, C3.ledc, 1 << 2 | 1 << 4 | 3 << 5 | 1 << 15);
    pass(&mut chip, 2 * MS);
    assert_eq!(get(&mut chip, C3.ledc + 0xc4), 0);
    pass(&mut chip, 2 * MS);
    assert_eq!(get(&mut chip, C3.ledc + 0xc4), 1 << 10);
    let count = get(&mut chip, C3.ledc + 0xa4);
    assert!(count < 1024);
    // A paused timer makes no edges.
    put(&mut chip, C3.ledc + 0xa0, 10 | 10_000 << 4 | 1 << 22);
    chip.drain_events();
    pass(&mut chip, 3 * MS);
    assert_eq!(edges(&chip.drain_events(), 4), []);
    // Without the signal the pad has the idle level.
    for idle in [true, false] {
        put(&mut chip, C3.ledc, (idle as u32) << 3 | 1 << 4);
        pass(&mut chip, MS);
        assert_eq!(get(&mut chip, C3.gpio + 0x3c) >> 4 & 1, idle as u32);
    }
    put(&mut chip, 0x600c_0018, 1 << 11);
    put(&mut chip, 0x600c_0018, 0);
    assert_eq!(get(&mut chip, C3.ledc + 8), 0);
    assert_eq!(get(&mut chip, C3.ledc + 0xc0), 0);
}

// RMT

/// A symbol of two pulses, lengths in ticks.
fn symbol(first: (bool, u32), second: (bool, u32)) -> u32 {
    let half = |(level, ticks): (bool, u32)| ticks | (level as u32) << 15;
    half(first) | half(second) << 16
}

const H: bool = true;
const L: bool = false;
/// Ticks of 1 us from the 40 MHz crystal, one memory block, the output idle low.
const TX: u32 = 40 << 8 | 1 << 16 | 1 << 6;
const START: u32 = 1;
const WRAP: u32 = 1 << 4;
const LOOP: u32 = 1 << 3;

/// The C3 with the crystal as group clock of the RMT, its channel 0 on pad 4.
fn rmt() -> Esp {
    let mut chip = c3();
    put(&mut chip, C3.rmt + 0x68, 3 << 24 | 1 << 26);
    route(&mut chip, &C3, 4, C3.rmt_signal);
    chip
}

fn load(chip: &mut Esp, map: &Map, at: u32, symbols: &[u32]) {
    for (index, word) in symbols.iter().enumerate() {
        put(chip, map.rmt + 0x400 + 4 * (at + index as u32), *word);
    }
}

/// Lengths of the stretches between the edges, in microseconds.
fn lengths(edges: &[(Ps, bool)]) -> Vec<(bool, Ps)> {
    edges
        .windows(2)
        .map(|w| (w[0].1, (w[1].0 - w[0].0 + US / 2) / US))
        .collect()
}

#[test]
fn rmt_sends_the_pulses_of_its_memory() {
    let mut chip = rmt();
    load(
        &mut chip,
        &C3,
        0,
        &[
            symbol((H, 10), (L, 20)),
            symbol((H, 30), (L, 40)),
            symbol((H, 5), (L, 0)),
        ],
    );
    chip.drain_events();
    put(&mut chip, C3.rmt + 0x10, TX | START);
    pass(&mut chip, 50 * US);
    // Busy, and no end yet.
    assert_eq!(get(&mut chip, C3.rmt + 0x28) >> 9 & 7, 1);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 0);
    pass(&mut chip, 200 * US);
    let seen = lengths(&edges(&chip.drain_events(), 4));
    assert_eq!(seen, [(H, 10), (L, 20), (H, 30), (L, 40), (H, 5)]);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1);
    assert_eq!(get(&mut chip, C3.rmt + 0x28) >> 9 & 7, 0);
    put(&mut chip, C3.rmt + 0x44, 1);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 0);
}

#[test]
fn rmt_modulates_a_carrier_of_38_khz() {
    let mut chip = rmt();
    // 526 and 526 periods of the crystal.
    put(&mut chip, C3.rmt + 0x48, 525 << 16 | 525);
    load(
        &mut chip,
        &C3,
        0,
        &[symbol((H, 200), (L, 100)), symbol((H, 100), (L, 0))],
    );
    chip.drain_events();
    put(&mut chip, C3.rmt + 0x10, TX | 1 << 21 | 1 << 22 | START);
    pass(&mut chip, 500 * US);
    let edges = edges(&chip.drain_events(), 4);
    let half = 526 * 25_000;
    let (highs, rises) = pulses(&edges);
    let burst: Vec<&Ps> = rises.iter().filter(|t| **t < edges[0].0 + 200 * US).collect();
    assert_eq!(burst.len(), 8, "{rises:?}");
    assert!(burst.windows(2).all(|w| near(w[1] - w[0], 2 * half)), "{burst:?}");
    assert!(highs[..7].iter().all(|high| near(*high, half)), "{highs:?}");
    // The space has no carrier, and the second burst starts on time.
    assert!(!rises
        .iter()
        .any(|t| (edges[0].0 + 200 * US..edges[0].0 + 300 * US).contains(t)));
    assert!(rises.iter().any(|t| near(*t, edges[0].0 + 300 * US)), "{rises:?}");
}

#[test]
fn rmt_wraps_around_its_memory_and_asks_for_more() {
    let mut chip = rmt();
    load(&mut chip, &C3, 0, &[symbol((H, 1), (L, 1)); 48]);
    put(&mut chip, C3.rmt + 0x58, 24);
    chip.drain_events();
    put(&mut chip, C3.rmt + 0x10, TX | WRAP | START);
    pass(&mut chip, 47 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 0);
    pass(&mut chip, 2 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1 << 8);
    put(&mut chip, C3.rmt + 0x44, 1 << 8);
    // Refill the first half with an end in it while the second half goes out.
    load(&mut chip, &C3, 0, &[symbol((H, 1), (L, 1)), symbol((H, 1), (L, 0))]);
    pass(&mut chip, 100 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1 | 1 << 8);
    let (_, rises) = pulses(&edges(&chip.drain_events(), 4));
    assert_eq!(rises.len(), 48 + 2);

    // Without wrapping the end of the memory is an error.
    put(&mut chip, C3.rmt + 0x44, !0);
    load(&mut chip, &C3, 0, &[symbol((H, 1), (L, 1)); 48]);
    chip.drain_findings();
    put(&mut chip, C3.rmt + 0x10, TX | 1 << 1 | START);
    pass(&mut chip, 200 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1 << 4 | 1 << 8);
    let findings = chip.drain_findings();
    assert!(
        findings.iter().any(|finding| finding.code == "rmt-no-end"),
        "{findings:?}"
    );
}

#[test]
fn rmt_loops_until_stopped_or_counted() {
    let mut chip = rmt();
    load(&mut chip, &C3, 0, &[symbol((H, 1), (L, 3)), 0]);
    // Count three turns.
    put(&mut chip, C3.rmt + 0x58, 128 | 3 << 9 | 1 << 19);
    chip.drain_events();
    put(&mut chip, C3.rmt + 0x10, TX | LOOP | START);
    pass(&mut chip, 11 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38) & 1 << 12, 0);
    pass(&mut chip, 2 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38) & 1 << 12, 1 << 12);
    pass(&mut chip, 27 * US);
    let (_, rises) = pulses(&edges(&chip.drain_events(), 4));
    assert!(
        rises.len() >= 9 && rises.windows(2).all(|w| near(w[1] - w[0], 4 * US)),
        "{rises:?}"
    );
    put(&mut chip, C3.rmt + 0x10, TX | LOOP | 1 << 7);
    chip.drain_events();
    pass(&mut chip, 20 * US);
    assert_eq!(edges(&chip.drain_events(), 4), []);
    // A loop over nothing ends.
    load(&mut chip, &C3, 0, &[0]);
    put(&mut chip, C3.rmt + 0x10, TX | LOOP | 1 << 1 | START);
    pass(&mut chip, 10 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x28) >> 9 & 7, 0);

    // The C6 can stop by itself after the counted turns.
    let mut chip = c6();
    route(&mut chip, &C6, 4, C6.rmt_signal);
    load(&mut chip, &C6, 0, &[symbol((H, 1), (L, 3)), 0]);
    put(&mut chip, C6.rmt + 0x58, 128 | 3 << 9 | 1 << 19 | 1 << 21);
    chip.drain_events();
    put(&mut chip, C6.rmt + 0x10, TX | LOOP | START);
    pass(&mut chip, 100 * US);
    let (_, rises) = pulses(&edges(&chip.drain_events(), 4));
    assert_eq!(rises.len(), 3, "{rises:?}");
}

/// Receiver 0 on a pad: ticks of 1 us, the end after 500 us of silence, one block.
fn rmt_listen(chip: &mut Esp, pad: u32, filter: u32) {
    put(chip, C3.gpio + 0x154 + 4 * C3.rmt_signal, pad | C3.in_matrix);
    put(chip, C3.rmt + 0x18, 40 | 500 << 8 | 1 << 23);
    put(chip, C3.rmt + 0x1c, 1 << 1 | filter);
    put(chip, C3.rmt + 0x1c, 1 | filter);
}

fn received(chip: &mut Esp, count: u32) -> Vec<u32> {
    (0..count)
        .map(|index| get(chip, C3.rmt + 0x400 + 4 * (96 + index)))
        .collect()
}

#[test]
fn rmt_receives_what_it_sends() {
    let mut chip = rmt();
    let symbols = [
        symbol((H, 10), (L, 20)),
        symbol((H, 300), (L, 40)),
        symbol((H, 5), (L, 0)),
    ];
    load(&mut chip, &C3, 0, &symbols);
    rmt_listen(&mut chip, 4, 0);
    put(&mut chip, C3.rmt + 0x10, TX | START);
    pass(&mut chip, 2 * MS);
    // The last pulse has no end: the silence after it closes the frame.
    let low = symbol((H, 5), (L, 0));
    assert_eq!(received(&mut chip, 3), [symbols[0], symbols[1], low]);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1 | 1 << 2);
    assert_eq!(get(&mut chip, C3.rmt + 0x30) >> 22 & 7, 0);
}

#[test]
fn rmt_filters_glitches_and_ends_on_silence() {
    let mut chip = rmt();
    let now = chip.time();
    chip.set_pad(now, 5, 0.0);
    // Pulses shorter than 80 periods of the group clock (2 us) do not count.
    rmt_listen(&mut chip, 5, 1 << 4 | 80 << 5);
    put(&mut chip, C3.io_mux + 4 + 4 * 5, 1 << 12 | 1 << 9);
    let start = chip.time() + 10 * US;
    for (at, volts) in [(0, 3.3), (50, 0.0), (51, 3.3), (100, 0.0), (130, 3.3), (150, 0.0)] {
        chip.run(start + at * US);
        chip.set_pad(start + at * US, 5, volts);
    }
    pass(&mut chip, 400 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 0);
    pass(&mut chip, 200 * US);
    assert_eq!(get(&mut chip, C3.rmt + 0x38), 1 << 2);
    assert_eq!(
        received(&mut chip, 2),
        [symbol((H, 100), (L, 30)), symbol((H, 20), (L, 0))]
    );
}

// ADC

/// One conversion of the one-shot controller.
fn convert(chip: &mut Esp, map: &Map, unit: u32, channel: u32, attenuation: u32) -> u32 {
    let word = 1 << (31 - unit) | channel << 25 | attenuation << 23;
    put(chip, map.adc + 0x4c, !0);
    put(chip, map.adc + 0x20, word);
    put(chip, map.adc + 0x20, word | 1 << 29);
    assert_eq!(get(chip, map.adc + 0x44), 0, "done at once");
    pass(chip, 100 * US);
    assert_eq!(get(chip, map.adc + 0x44), 1 << (31 - unit));
    get(chip, map.adc + 0x2c + 4 * unit)
}

fn volts(chip: &mut Esp, pad: u8, volts: f64) {
    let now = chip.time();
    chip.set_pad(now, pad, volts);
}

#[test]
fn adc_codes_follow_voltage_and_attenuation() {
    for (mut chip, map) in [(c3(), &C3), (chip_c6_adc(), &C6)] {
        volts(&mut chip, 2, 0.0);
        assert!(convert(&mut chip, map, 0, 2, 3) < 50);
        volts(&mut chip, 2, 3.3);
        assert_eq!(convert(&mut chip, map, 0, 2, 0), 4095);
        let mut last = 0;
        for millivolts in [100, 300, 500, 700] {
            volts(&mut chip, 2, millivolts as f64 / 1000.0);
            let code = convert(&mut chip, map, 0, 2, 0);
            assert!(code > last + 300 && code < 4095, "{millivolts} mV: {code}");
            last = code;
        }
        // More attenuation, smaller code.
        let codes: Vec<u32> = (0..4)
            .map(|attenuation| convert(&mut chip, map, 0, 2, attenuation))
            .collect();
        assert!(codes.windows(2).all(|w| w[1] < w[0]), "{codes:?}");
    }
    // ADC2 of the C3 has its one channel on GPIO5.
    let mut chip = c3();
    volts(&mut chip, 5, 1.0);
    assert!((1000..3000).contains(&convert(&mut chip, &C3, 1, 0, 3)));
}

fn chip_c6_adc() -> Esp {
    let mut chip = c6();
    put(&mut chip, 0x6009_6080, 1);
    put(&mut chip, 0x6009_6084, 1 << 22);
    chip
}

#[test]
fn adc_timer_mode_follows_its_table_and_watches_limits() {
    let mut chip = c3();
    volts(&mut chip, 0, 0.2);
    volts(&mut chip, 1, 0.6);
    // Two entries: channel 0 and channel 1 of ADC1, without attenuation.
    put(&mut chip, C3.adc + 0x18, (1 << 2) << 12);
    put(&mut chip, C3.adc, 1 << 6 | 1 << 15 | 4 << 7);
    // Window 0 watches ADC1 channel 1 against 1000 to 2000.
    put(&mut chip, C3.adc + 0x34, 1 << 3 | 1 | 2000 << 5 | 1000 << 18);
    put(&mut chip, C3.adc + 0x3c, 1 << 31);
    put(&mut chip, C3.adc + 0x4c, !0);
    put(&mut chip, C3.adc + 4, 1 << 24 | 100 << 12);
    let mut seen = Vec::new();
    for _ in 0..2000 {
        pass(&mut chip, US);
        let value = get(&mut chip, C3.adc + 0x2c);
        if value != 0 && seen.last() != Some(&value) {
            seen.push(value);
        }
    }
    assert!(seen.len() >= 4, "{seen:?}");
    assert!(seen.windows(3).all(|w| w[0] == w[2] && w[0] != w[1]), "{seen:?}");
    // The high limit of window 0 is passed by the second channel.
    assert_eq!(get(&mut chip, C3.adc + 0x44) & (1 << 29 | 1 << 27), 1 << 29);
    chip.drain_findings();
    put(&mut chip, C3.adc + 0x50, 1 << 31 | 4);
    pass(&mut chip, MS);
    // Without a list for the DMA controller the results are lost, and that is no fault.
    assert_eq!(chip.drain_findings().len(), 0);
    put(&mut chip, C3.adc + 4, 0);
    put(&mut chip, C3.adc + 0x4c, !0);
    pass(&mut chip, MS);
    assert_eq!(get(&mut chip, C3.adc + 0x44), 0);
    put(&mut chip, 0x600c_0018, 1 << 28);
    put(&mut chip, 0x600c_0018, 0);
    assert_eq!(get(&mut chip, C3.adc + 0x2c), 0);
}

#[test]
fn temperature_sensor_reads_the_die() {
    let mut chip = c3();
    let off = get(&mut chip, C3.adc + 0x58);
    assert_eq!(off & 0xff, 0);
    put(&mut chip, C3.adc + 0x58, off | 1 << 22);
    // 0.4386 raw - 20.52 in the middle range of the converter: about 32 degrees.
    let raw = get(&mut chip, C3.adc + 0x58) & 0xff;
    let celsius = 0.4386 * raw as f64 - 20.52;
    assert!((31.0..33.0).contains(&celsius), "{celsius}");
}

// Examples of ESP-IDF

/// `ledc_basic`: 4 kHz, half on, on GPIO5.
fn ledc_basic<C: Chip>(mut rig: Rig<C>) {
    rig.expect("Returned from app_main", SEC);
    rig.run_for(MS);
    rig.events.clear();
    rig.run_for(2 * MS);
    let (highs, rises) = pulses(&edges(&rig.events, 5));
    assert!(
        highs.len() >= 7 && highs.iter().all(|high| near(*high, 125 * US)),
        "{highs:?}"
    );
    assert!(rises.windows(2).all(|w| near(w[1] - w[0], 250 * US)), "{rises:?}");
    rig.clean();
}

#[test]
fn ledc_basic_example() {
    ledc_basic(Rig::new(Model::C3, "ledc-c3.bin"));
}

#[test]
fn ledc_basic_example_s3() {
    ledc_basic(Rig::s3("ledc-s3.bin"));
}

/// `ledc_fade`: three seconds up to 4000 of 8192 and three down, on GPIO8 and, inverted, on 4.
fn ledc_fade<C: Chip>(mut rig: Rig<C>) {
    let up = rig.expect("1. LEDC fade up to duty = 4000", SEC);
    let down = rig.expect("2. LEDC fade down to duty = 0", 5 * SEC);
    assert!((down - up).abs_diff(3 * SEC) < 20 * MS, "{} ms", (down - up) / MS);
    let full = 250 * US * 4000 / 8192;
    let (highs, rises) = pulses(&edges(&rig.events, 8));
    let half = rises.iter().zip(&highs).find(|(_, high)| **high >= full / 2).unwrap().0;
    assert!(
        (half - up).abs_diff(1500 * MS) < 30 * MS,
        "half way after {} ms",
        (half - up) / MS
    );
    let top = highs.iter().position(|high| near(*high, full)).expect("full duty");
    assert!(highs[..=top].windows(2).all(|w| w[1] + 1000 >= w[0]));
    assert!((rises[top] - up).abs_diff(3 * SEC) < 20 * MS);
    let (inverted, _) = pulses(&edges(&rig.events, 4));
    assert!(inverted.iter().any(|high| near(*high, 250 * US - full)));
    rig.clean();
}

#[test]
fn ledc_fade_example() {
    ledc_fade(Rig::new(Model::C3, "fade-c3.bin"));
}

#[test]
fn ledc_fade_example_s3() {
    ledc_fade(Rig::s3("fade-s3.bin"));
}

/// Colours of a WS2812 chain from its data pin: a bit is one if the line stays high for more
/// than 0.6 us, 50 us low end a frame.
fn ws2812(edges: &[(Ps, bool)]) -> Vec<Vec<u8>> {
    let (mut frames, mut bits) = (Vec::new(), Vec::new());
    for (index, w) in edges.windows(2).enumerate() {
        if w[0].1 {
            let high = w[1].0 - w[0].0;
            assert!((200_000..=1_000_000).contains(&high), "pulse of {high} ps");
            bits.push(high > 600_000);
            if edges.get(index + 2).is_none_or(|next| next.0 - w[1].0 > 50 * US) {
                let byte = |c: &[bool]| c.iter().fold(0, |a, b| a << 1 | *b as u8);
                frames.push(bits.chunks(8).map(byte).collect());
                bits.clear();
            }
        }
    }
    frames
}

/// `led_strip`: a rainbow chase on 24 LEDs at GPIO0.
fn led_strip<C: Chip>(mut rig: Rig<C>) {
    let start = rig.expect("Start LED rainbow chase", SEC);
    rig.run(start + 200 * MS);
    let frames = ws2812(&edges(&rig.events, 0));
    assert!(frames.len() >= 6, "{} frames", frames.len());
    // `led_strip_hsv2rgb(hue, 100, 100)` of the example, in its byte order.
    let colour = |hue: u32| {
        let up = 255 * (hue % 60) / 60;
        let (r, g, b) = match hue / 60 % 6 {
            0 => (255, up, 0),
            1 => (255 - up, 255, 0),
            2 => (0, 255, up),
            3 => (0, 255 - up, 255),
            4 => (up, 0, 255),
            _ => (255, 0, 255 - up),
        };
        [g as u8, b as u8, r as u8]
    };
    for (k, frame) in frames.iter().take(6).enumerate() {
        let lit = |j: u32| {
            if k % 2 == 0 && j as usize % 3 == k / 2 {
                colour(j * 15)
            } else {
                [0; 3]
            }
        };
        let wanted: Vec<u8> = (0..24).flat_map(lit).collect();
        assert_eq!(*frame, wanted, "frame {k}");
    }
    rig.clean();
}

#[test]
fn led_strip_c3() {
    led_strip(Rig::new(Model::C3, "rmt-c3.bin"));
}

#[test]
fn led_strip_c6() {
    led_strip(Rig::new(Model::C6, "rmt-c6.bin"));
}

#[test]
fn led_strip_s3() {
    led_strip(Rig::s3("rmt-s3.bin"));
}

/// `ir_nec_transceiver`: a remote control into GPIO19, as an infrared receiver passes it on (high
/// at rest), and the example's own frame on its carrier at GPIO18.
#[test]
fn infrared_both_ways_s3() {
    let mut rig = Rig::s3("ir-s3.bin");
    rig.chip.set_pad(0, 19, 3.3);
    rig.expect("enable RMT TX and RX channels", SEC);
    rig.run_for(10 * MS);
    let send = |rig: &mut Rig<Esp32S3>, marks: &[(u64, u64)]| {
        for (low, high) in marks {
            for (level, time) in [(0.0, low), (3.3, high)] {
                rig.chip.set_pad(rig.now, 19, level);
                rig.run_for(time * US);
            }
        }
        // 12 ms of rest end the frame; the console needs most of the time.
        rig.run_for(150 * MS);
    };
    let bit = |index: u32| (560, if 0x55aa_12edu32 >> index & 1 != 0 { 1690 } else { 560 });
    let mut frame = vec![(9000, 4500)];
    frame.extend((0..32).map(bit));
    frame.push((560, 0));
    send(&mut rig, &frame);
    assert!(rig.text.contains("Address=12ED, Command=55AA"), "{}", rig.text);
    // More than one block of 48 words.
    let seen = rig.text.len();
    let long: Vec<(u64, u64)> = (0..60).map(|index| (100 + index, 200 + index)).collect();
    send(&mut rig, &long);
    let low = |line: &str| line.strip_prefix("{0:")?.split('}').next()?.parse::<u64>().ok();
    let heard: Vec<u64> = rig.text[seen..].lines().filter_map(low).collect();
    assert!(
        heard.len() == 60 && heard.iter().zip(&long).all(|(heard, sent)| heard.abs_diff(sent.0) <= 1),
        "{}",
        &rig.text[seen..]
    );
    // After a second without a frame it sends its own. Every mark is a burst of 38 kHz, a third of
    // it high.
    rig.events.clear();
    rig.run_for(1200 * MS);
    let (highs, rises) = pulses(&edges(&rig.events, 18));
    let period = 1e12 / 38e3;
    let mut marks = vec![rises[0]];
    for (index, pair) in rises.windows(2).enumerate() {
        let distance = (pair[1] - pair[0]) as f64;
        if distance > 2.0 * period {
            // The end of a mark can cut its last pulse short.
            marks.push(pair[1]);
            continue;
        }
        assert!((distance / period - 1.0).abs() < 0.01, "{distance}");
        assert!((highs[index] as f64 / distance - 0.33).abs() < 0.01, "{}", highs[index]);
    }
    assert_eq!(marks.len(), 34);
    // From mark to mark: 13.5 ms, then 1.12 ms for a zero and 2.25 ms for a one.
    let gaps: Vec<u64> = marks.windows(2).map(|pair| (pair[1] - pair[0]) / US).collect();
    let is_bit = |gap: &u64| gap.abs_diff(1120) <= 2 || gap.abs_diff(2250) <= 2;
    assert!(
        gaps[0].abs_diff(13_500) <= 2 && gaps[1..].iter().all(is_bit),
        "{gaps:?}"
    );
    let bits = gaps[1..].iter().enumerate();
    let word = bits.fold(0u32, |word, (index, gap)| word | ((*gap > 1700) as u32) << index);
    assert_eq!(word, 0x3003_0440);
    rig.clean();
}

/// `oneshot_read`: calibrated readings are within the converter's step of the voltage.
fn adc_oneshot<C: Chip>(rig: &mut Rig<C>, pads: [u8; 2]) {
    rig.chip.set_pad(0, pads[0], 1.234);
    rig.chip.set_pad(0, pads[1], 0.4);
    rig.run(2500 * MS);
    for (channel, wanted) in [("ADC1 Channel[2]", 1234), ("ADC1 Channel[3]", 400)] {
        calibrated(&rig.plain(), channel, wanted);
    }
}

/// All readings of a channel are within the step of the converter.
fn calibrated(text: &str, channel: &str, wanted: i32) {
    let reading = |line: &str| {
        let millivolts = line.split("Voltage: ").nth(1).unwrap();
        millivolts.trim_end_matches(" mV").parse::<i32>().unwrap()
    };
    let readings: Vec<i32> = text
        .lines()
        .filter(|line| line.contains(channel) && line.contains("Cali Voltage"))
        .map(reading)
        .collect();
    assert!(
        !readings.is_empty() && readings.iter().all(|millivolts| (millivolts - wanted).abs() <= 3),
        "{channel}: {readings:?}\n{text}"
    );
}

#[test]
fn adc_oneshot_example() {
    adc_oneshot(&mut Rig::new(Model::C3, "adc-c3.bin"), [2, 3]);
}

/// Channels 2 and 3 are GPIO3 and GPIO4 here, and the second converter is read as well.
#[test]
fn adc_oneshot_example_s3() {
    let mut rig = Rig::s3("adc-s3.bin");
    rig.chip.set_pad(0, 11, 2.0);
    adc_oneshot(&mut rig, [3, 4]);
    calibrated(&rig.plain(), "ADC2 Channel[0]", 2000);
    rig.clean();
}

/// The comparator trim that the driver writes over the analog bus: a code below the one that
/// cancels the offset raises the reading by the difference.
#[test]
fn adc_trim_code_shifts_the_reading() {
    let mut chip = c3();
    volts(&mut chip, 2, 0.5);
    let straight = convert(&mut chip, &C3, 0, 2, 0);
    // The fuses ask for 1500 on the C3: low byte in register 0 of slave 0x69, the rest in 1.
    for (register, value) in [(0, 1400 & 0xff), (1, 1400 >> 8)] {
        put(&mut chip, 0x6000_e000, 1 << 24 | value << 16 | register << 8 | 0x69);
    }
    assert_eq!(convert(&mut chip, &C3, 0, 2, 0), straight + 100);
}

/// `continuous_read`: the results come through the DMA controller, as raw readings. At 0 dB the
/// factory calibration has 400 mV at 2060.
#[test]
fn adc_continuous_example() {
    let mut rig = Rig::new(Model::C3, "adcdma-c3.bin");
    let means = adc_continuous(&mut rig, [(2, 0.2), (3, 0.6)]);
    for (mean, wanted) in means.into_iter().zip([1030.0, 3090.0]) {
        assert!((mean / wanted - 1.0).abs() < 0.03, "{mean}, wanted {wanted}");
    }
}

/// Here the second voltage is three times the first one: its readings are more than twice as high.
#[test]
fn adc_continuous_example_s3() {
    let mut rig = Rig::s3("adcdma-s3.bin");
    let [low, high] = adc_continuous(&mut rig, [(3, 0.3), (4, 0.9)]);
    assert!(high > 2.0 * low, "{low} {high}");
}

/// The means of the raw readings of channels 2 and 3, with these voltages on their pads.
fn adc_continuous<C: Chip>(rig: &mut Rig<C>, pads: [(u8, f64); 2]) -> [f64; 2] {
    for (pad, volts) in pads {
        rig.chip.set_pad(0, pad, volts);
    }
    rig.run(700 * MS);
    let text = rig.plain();
    ["Channel: 2", "Channel: 3"].map(|channel| {
        let readings: Vec<f64> = (text.lines().filter(|line| line.contains(channel)))
            .filter_map(|line| u32::from_str_radix(line.rsplit("Value: ").next()?, 16).ok())
            .map(f64::from)
            .collect();
        assert!(readings.len() > 10, "{text}");
        readings.iter().sum::<f64>() / readings.len() as f64
    })
}
