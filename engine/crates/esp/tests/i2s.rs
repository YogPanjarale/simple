//! I2S: what arrives on the pads and in memory, at which rates, from the registers and with
//! ESP-IDF's own driver.

mod common;

use common::bench::{Bench, DMA_OWNS, LAST};
use common::Rig;
use esp::Model;
use silicon::chip::{Chip, Event, Stamped};
use silicon::time::{Ps, MS, SEC, US};

/// Reads a serial audio stream from the changes of three pads, as a converter would.
struct Wires {
    pins: [u8; 3],
    levels: [bool; 3],
    /// The data come one bit clock after the word select.
    shift: bool,
    selected: Option<bool>,
    slot: Option<bool>,
    word: u64,
    bits: u32,
    /// Slot (true: right), value and number of bits.
    words: Vec<(bool, u64, u32)>,
    /// Times of the rising edges of bit clock and word select.
    clocks: Vec<Ps>,
    selects: Vec<Ps>,
}

impl Wires {
    /// Pads of bit clock, word select and data.
    fn new(pins: [u8; 3], shift: bool) -> Wires {
        Wires {
            pins,
            levels: [false; 3],
            shift,
            selected: None,
            slot: None,
            word: 0,
            bits: 0,
            words: Vec::new(),
            clocks: Vec::new(),
            selects: Vec::new(),
        }
    }

    fn hear(&mut self, events: &[Stamped]) {
        // Changes of one moment are all there when the clock is looked at.
        for moment in events.chunk_by(|a, b| a.t == b.t) {
            let before = self.levels;
            for event in moment {
                let Event::Pad { pin, pad } = event.event;
                for (wire, level) in self.pins.iter().zip(&mut self.levels) {
                    if *wire == pin {
                        *level = pad.drive.is_some_and(|drive| drive.volts > 1.65);
                    }
                }
            }
            if self.levels[1] && !before[1] {
                self.selects.push(moment[0].t);
            }
            if self.levels[0] && !before[0] {
                self.clocks.push(moment[0].t);
                self.sample();
            }
        }
    }

    fn sample(&mut self) {
        let [_, select, data] = self.levels;
        let changed = self.selected.is_some_and(|last| last != select);
        self.selected = Some(select);
        if changed && !self.shift {
            self.finish(select);
        }
        self.word = self.word << 1 | data as u64;
        self.bits += 1;
        if changed && self.shift {
            self.finish(select);
        }
    }

    fn finish(&mut self, next: bool) {
        if let Some(slot) = self.slot {
            self.words.push((slot, self.word, self.bits));
        }
        self.slot = (self.slot.is_some() || !next).then_some(next);
        (self.word, self.bits) = (0, 0);
    }

    fn rate(times: &[Ps]) -> f64 {
        (times.len() - 1) as f64 * SEC as f64 / (times[times.len() - 1] - times[0]) as f64
    }
}

// Registers by their offsets (`soc/i2s_reg.h`).
const RX_CONF: u32 = 0x20;
const TX_CONF: u32 = 0x24;
const RX_CONF1: u32 = 0x28;
const TX_CONF1: u32 = 0x2c;
const RX_TDM: u32 = 0x50;
const TX_TDM: u32 = 0x54;
const RXEOF_NUM: u32 = 0x64;
const START: u32 = 1 << 2;
const SLAVE: u32 = 1 << 3;
const MONO: u32 = 1 << 5;
const CHAN_EQUAL: u32 = 1 << 6;
const MONO_FIRST: u32 = 1 << 9;
const PCM_BYPASS: u32 = 1 << 12;
const LEFT_ALIGN: u32 = 1 << 15;
const TDM_EN: u32 = 1 << 19;
const LOOPBACK: u32 = 1 << 27;
const CONF: u32 = PCM_BYPASS | LEFT_ALIGN | TDM_EN;

const PINS: [u8; 3] = [4, 5, 6];
const INPUT: u8 = 7;

struct Unit {
    bench: Bench,
    base: u32,
}

impl Unit {
    /// With its clock from the 160 MHz PLL divided by `whole`, and its signals on the pads.
    fn new(model: Model, whole: u32) -> Unit {
        let mut bench = Bench::new(model);
        let (base, gpio, mux) = match model {
            Model::C3 => (0x6002_d000, 0x6000_4000, 0x6000_9000),
            _ => (0x6000_c000, 0x6009_1000, 0x6009_0000),
        };
        if model == Model::C3 {
            // SYSTEM_PERIP_CLK_EN0 and RST_EN0, bit 21.
            let on = bench.get(0x600c_0010);
            bench.put(0x600c_0010, on | 1 << 21);
            bench.put(0x600c_0018, 0);
            for clock in [0x30, 0x34] {
                bench.put(base + clock, whole | 2 << 27 | 1 << 26);
            }
        } else {
            for clock in [0x6009_6070, 0x6009_6078] {
                bench.put(clock, whole << 12 | 2 << 20 | 1 << 22);
            }
        }
        // I2SO_BCK, WS and SD out, matrix signals 13 to 15; the input listens at its own pad.
        for (pin, signal) in PINS.into_iter().zip([13, 14, 15]) {
            bench.put(mux + 4 + 4 * pin as u32, 1 << 12 | 1 << 9);
            bench.put(gpio + 0x554 + 4 * pin as u32, signal);
        }
        bench.put(mux + 4 + 4 * INPUT as u32, 1 << 12 | 1 << 9);
        Unit { bench, base }
    }

    fn put(&mut self, offset: u32, value: u32) {
        self.bench.put(self.base + offset, value);
    }

    /// Connects an input signal to a pad. C3 and C6 differ in the bit that says so.
    fn listen(&mut self, signal: u32, pin: u8) {
        let (gpio, through) = match self.bench.model {
            Model::C3 => (0x6000_4000, 1 << 6),
            _ => (0x6009_1000, 1 << 7),
        };
        self.bench.put(gpio + 0x154 + 4 * signal, through | pin as u32);
    }

    /// Slots of `slot` bits with `data` bits in them, the slots of `mask` in use.
    fn format(&mut self, data: u32, slot: u32, shift: bool, mask: u32) {
        let conf1 = (slot - 1) | 3 << 7 | (data - 1) << 13 | (slot - 1) << 18 | (slot - 1) << 24 | (shift as u32) << 29;
        for (conf, tdm) in [(TX_CONF1, TX_TDM), (RX_CONF1, RX_TDM)] {
            self.put(conf, conf1);
            self.put(tdm, 1 << 16 | mask);
        }
    }

    /// Sends from a ring of memory through the DMA channel 0.
    fn send(&mut self, data: &[u8]) {
        let bench = &mut self.bench;
        let (list, buffer) = (bench.ram, bench.ram + 0x1000);
        bench.put_bytes(buffer, data);
        bench.descriptor(list, data.len() as u32, DMA_OWNS | LAST, buffer, list);
        bench.start_tx(0, 3, list);
    }

    fn events(&mut self, time: Ps) -> Vec<Stamped> {
        self.bench.pass(time);
        self.bench.drain_events()
    }
}

/// The samples of a buffer, `bytes` each.
fn samples(data: &[u8], bytes: usize) -> Vec<u64> {
    data.chunks(bytes)
        .map(|sample| sample.iter().rev().fold(0, |all, &byte| all << 8 | byte as u64))
        .collect()
}

#[test]
fn every_width_in_both_formats_on_the_pads_and_back_in_memory() {
    for model in [Model::C3, Model::C6] {
        for (data, shift) in [
            (16, false),
            (16, true),
            (24, false),
            (24, true),
            (32, false),
            (32, true),
        ] {
            let bytes = (data / 8) as usize;
            let slot = if data == 16 { 16 } else { 32 };
            // 160 MHz by 10 by 4: a bit clock of 4 MHz.
            let mut unit = Unit::new(model, 10);
            unit.format(data, slot, shift, 3);
            let sent: Vec<u8> = (0..24 * bytes).map(|index| (index * 37 + 0x81) as u8).collect();
            unit.send(&sent);
            // The receiver follows the transmitter and hears its data pad.
            unit.listen(15, PINS[2]);
            let (ram, size) = (unit.bench.ram + 0x8000, (16 * bytes) as u32);
            unit.bench.descriptor(ram - 0x100, size, DMA_OWNS, ram, 0);
            unit.bench.start_rx(1, 3, ram - 0x100);
            unit.put(RXEOF_NUM, size);
            unit.put(RX_CONF, CONF | SLAVE | START);
            unit.put(TX_CONF, CONF | LOOPBACK | START);
            let events = unit.events(300 * US);
            let mut wires = Wires::new(PINS, shift);
            wires.hear(&events);
            let expected = samples(&sent, bytes);
            let heard: Vec<u64> = wires.words.iter().map(|word| word.1 >> (word.2 - data)).collect();
            assert!(heard.len() > 30, "{model:?} {data} {shift}: {} words", heard.len());
            // The first frame has begun before the first change of the word select.
            let start = expected
                .iter()
                .position(|&value| value == heard[0])
                .expect("one of the sent");
            for (index, (&value, word)) in heard.iter().zip(&wires.words).enumerate() {
                assert_eq!(
                    value,
                    expected[(start + index) % expected.len()],
                    "{model:?} {data} {shift} {index}"
                );
                assert_eq!(word.2, slot);
                assert_eq!(word.0, (start + index) % 2 == 1, "left and right");
            }
            let bit = Wires::rate(&wires.clocks);
            assert!((bit / 4e6 - 1.0).abs() < 1e-4, "{bit}");
            let frame = Wires::rate(&wires.selects);
            assert!((frame * (2 * slot) as f64 / 4e6 - 1.0).abs() < 1e-4, "{frame}");
            let received = unit.bench.get_bytes(ram, size);
            let received = samples(&received, bytes);
            let start = expected
                .iter()
                .position(|&value| value == received[0])
                .expect("one of the sent");
            assert_eq!(start % 2, 0, "a left one first");
            for (index, &value) in received.iter().enumerate() {
                assert_eq!(
                    value,
                    expected[(start + index) % expected.len()],
                    "{model:?} {data} {shift} {index}"
                );
            }
            // Handed back with its length and the end of frame.
            assert_eq!(unit.bench.get(ram - 0x100), size | size << 12 | LAST, "{model:?}");
        }
    }
}

#[test]
fn mono_on_both_slots_or_on_one() {
    let sent: Vec<u8> = [0x1111u16, 0x2222, 0x3333, 0x4444]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    // `i2s_hal_std_set_tx_slot`: copied to both, or one slot and silence on the other.
    for (conf, mask, both) in [(MONO | CHAN_EQUAL, 1, true), (0, 1, false)] {
        let mut unit = Unit::new(Model::C3, 10);
        unit.format(16, 16, false, mask);
        unit.send(&sent);
        unit.put(TX_CONF, CONF | conf | START);
        let mut wires = Wires::new(PINS, false);
        wires.hear(&unit.events(100 * US));
        let pairs: Vec<(u64, u64)> = wires
            .words
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| (pair[0].1, pair[1].1))
            .collect();
        let at = pairs
            .iter()
            .position(|pair| pair.0 == 0x1111)
            .expect("the first sample");
        for (index, pair) in pairs[at..at + 8].iter().enumerate() {
            let left = 0x1111 * (index as u64 % 4 + 1);
            assert_eq!(*pair, (left, if both { left } else { 0 }));
        }
    }
    // A mono receiver stores its one slot only.
    let mut unit = Unit::new(Model::C3, 10);
    unit.format(16, 16, false, 1);
    unit.send(&sent);
    unit.listen(15, PINS[2]);
    let ram = unit.bench.ram + 0x8000;
    unit.bench.descriptor(ram - 0x100, 16, DMA_OWNS, ram, 0);
    unit.bench.start_rx(1, 3, ram - 0x100);
    unit.put(RXEOF_NUM, 16);
    unit.put(RX_CONF, CONF | SLAVE | MONO | MONO_FIRST | START);
    unit.put(TX_CONF, CONF | MONO | CHAN_EQUAL | LOOPBACK | START);
    unit.bench.pass(100 * US);
    let received = samples(&unit.bench.get_bytes(ram, 16), 2);
    let first = received[0];
    assert!(
        received
            .iter()
            .enumerate()
            .all(|(index, &value)| { value == 0x1111 * ((first / 0x1111 - 1 + index as u64) % 4 + 1) }),
        "{received:x?}"
    );
}

/// The bit clock and the word select come from outside; the test makes them.
#[test]
fn a_receiver_follows_clocks_from_the_pads() {
    let mut unit = Unit::new(Model::C3, 10);
    unit.format(16, 16, true, 3);
    // I2SI_SD, BCK and WS in.
    for (signal, pin) in [(16, 0), (17, 1), (15, INPUT)] {
        unit.listen(signal, pin);
        unit.bench.put(0x6000_9004 + 4 * pin as u32, 1 << 12 | 1 << 9);
    }
    let ram = unit.bench.ram + 0x8000;
    unit.bench.descriptor(ram - 0x100, 8, DMA_OWNS, ram, 0);
    unit.bench.start_rx(1, 3, ram - 0x100);
    unit.put(RXEOF_NUM, 8);
    unit.put(RX_CONF, CONF | SLAVE | START);
    let words = [0x0000u16, 0x0000, 0x8001, 0x7ffe, 0x1234, 0xabcd, 0x0000];
    let bits: Vec<(bool, bool)> = words
        .iter()
        .enumerate()
        .flat_map(|(n, &word)| (0..16).map(move |bit| (n % 2 == 1, word >> (15 - bit) & 1 != 0)))
        .collect();
    let volts = |high: bool| if high { 3.3 } else { 0.0 };
    for (index, &(_, data)) in bits.iter().enumerate() {
        // Philips: the word select changes one bit clock early.
        let select = bits.get(index + 1).is_some_and(|next| next.0);
        for (pin, level) in [(0, false), (1, select), (INPUT, data), (0, true)] {
            let now = unit.bench.time() + US / 4;
            unit.bench.set_pad(now, pin, volts(level));
            while unit.bench.run(now).at < now {}
        }
    }
    let received = samples(&unit.bench.get_bytes(ram, 8), 2);
    assert_eq!(received, [0x8001, 0x7ffe, 0x1234, 0xabcd]);
}

#[test]
fn a_receiver_with_its_own_clock_gives_it_out() {
    let mut unit = Unit::new(Model::C6, 25);
    unit.format(16, 16, true, 3);
    // I2SI_BCK and WS out, matrix signals 16 and 17.
    for (pin, signal) in [(0u32, 16), (1, 17)] {
        unit.bench.put(0x6009_0004 + 4 * pin, 1 << 12);
        unit.bench.put(0x6009_1554 + 4 * pin, signal);
    }
    unit.put(RX_CONF, CONF | START);
    let events = unit.events(MS);
    let mut wires = Wires::new([0, 1, INPUT], true);
    wires.hear(&events);
    // 160 MHz by 25 by 4.
    assert!((Wires::rate(&wires.clocks) / 1.6e6 - 1.0).abs() < 1e-4);
    assert!((Wires::rate(&wires.selects) / 50e3 - 1.0).abs() < 1e-4);
}

#[test]
fn without_data_the_clocks_stop_or_silence_goes_out() {
    for (stop, edges) in [(1 << 13, false), (0, true)] {
        let mut unit = Unit::new(Model::C3, 10);
        unit.format(16, 16, true, 3);
        unit.put(TX_CONF, CONF | stop | START);
        let mut wires = Wires::new(PINS, true);
        wires.hear(&unit.events(MS));
        assert_eq!(wires.clocks.len() > 1000, edges, "{}", wires.clocks.len());
        assert!(wires.words.iter().all(|word| word.1 == 0));
        // TX_DONE says that there was nothing left.
        assert_eq!(unit.bench.get(unit.base + 0x0c) >> 1 & 1, !edges as u32);
    }
}

/// With no pad to show it, a frame is one step: memory still moves at the frame rate.
#[test]
fn unseen_frames_move_in_time() {
    for alone in [true, false] {
        let mut unit = Unit::new(Model::C3, 10);
        // Plain GPIO again at the three pads.
        for pin in PINS {
            unit.bench.put(0x6000_4554 + 4 * pin as u32, 128);
        }
        unit.format(16, 16, true, 3);
        unit.send(&[0x55; 64]);
        let ram = unit.bench.ram + 0x8000;
        unit.bench.descriptor(ram - 0x100, 64, DMA_OWNS, ram, 0);
        unit.bench.start_rx(1, 3, ram - 0x100);
        unit.put(RXEOF_NUM, 64);
        unit.bench.drain_events();
        if alone {
            unit.put(RX_CONF, CONF | START);
        } else {
            unit.put(RX_CONF, CONF | SLAVE | START);
            unit.put(TX_CONF, CONF | LOOPBACK | START);
        }
        // 16 frames of 32 bits at 4 MHz take 128 us.
        assert!(unit.events(100 * US).is_empty());
        assert_eq!(unit.bench.get(ram - 0x100) & DMA_OWNS, DMA_OWNS, "{alone}");
        unit.bench.pass(50 * US);
        assert_eq!(unit.bench.get(ram - 0x100), 64 | 64 << 12 | LAST, "{alone}");
    }
}

/// Seconds of simulated time for each second here, printed with `--nocapture`.
fn speed<C: Chip>(rig: &mut Rig<C>, what: &str) {
    let (from, start) = (rig.now, std::time::Instant::now());
    rig.run_for(200 * MS);
    let ratio = (rig.now - from) as f64 / SEC as f64 / start.elapsed().as_secs_f64();
    println!("{what}: {ratio:.3} simulated seconds per second");
}

/// `i2s_std` as it is: 16 kHz, 32 bits, stereo, left-justified, duplex with the data output wired
/// to the input inside.
fn std_example<C: Chip>(mut rig: Rig<C>, pins: [u8; 3], what: &str) {
    rig.expect("Read Task: i2s read 2048 bytes", 2 * SEC);
    rig.expect("[4] ", 2 * SEC);
    rig.run_for(2 * MS);
    let text = rig.text.clone();
    // The eight bytes of the pattern, from a left or a right slot on.
    let pattern = [
        "12 [1] 34 [2] 56 [3] 78\n[4] 9a [5] bc [6] de [7] f0",
        "9a [1] bc [2] de [3] f0\n[4] 12 [5] 34 [6] 56 [7] 78",
    ];
    let plain = text.replace('\r', "");
    assert!(
        pattern.iter().any(|wanted| plain.contains(&format!("[0] {wanted}"))),
        "{text}"
    );
    rig.events.clear();
    rig.run_for(30 * MS);
    let mut wires = Wires::new(pins, false);
    wires.hear(&rig.events);
    let slots: [u64; 2] = [0x7856_3412, 0xf0de_bc9a];
    assert!(wires.words.len() > 900);
    for &(right, value, bits) in &wires.words {
        assert_eq!((value, bits), (slots[right as usize], 32), "{what}");
    }
    let (bit, frame) = (Wires::rate(&wires.clocks), Wires::rate(&wires.selects));
    assert!((bit / 1_024_000.0 - 1.0).abs() < 1e-4, "{what}: {bit}");
    assert!((frame / 16_000.0 - 1.0).abs() < 1e-4, "{what}: {frame}");
    speed(&mut rig, what);
    rig.clean();
}

#[test]
fn std_example_s3() {
    std_example(Rig::s3("i2s-s3.bin"), [2, 3, 4], "i2s_std S3");
}

#[test]
fn std_example_c3() {
    std_example(Rig::new(Model::C3, "i2s-c3.bin"), [2, 3, 4], "i2s_std C3");
}

#[test]
fn std_example_c6() {
    std_example(Rig::new(Model::C6, "i2s-c6.bin"), [2, 3, 4], "i2s_std C6");
}

#[test]
fn std_example_esp32() {
    std_example(Rig::esp32(3, "i2s-esp32.bin"), [4, 5, 18], "i2s_std ESP32");
}

/// The own program: a 440 Hz sine of amplitude 16000 at 48 kHz, 16 bits, Philips.
fn sine<C: Chip>(mut rig: Rig<C>, pins: [u8; 3], what: &str) {
    rig.expect("playing", 2 * SEC);
    // The first buffers that go out are the empty ones of the driver, 30 ms of them.
    rig.run_for(60 * MS);
    rig.events.clear();
    rig.run_for(20 * MS);
    let mut wires = Wires::new(pins, true);
    wires.hear(&rig.events);
    let table: Vec<u16> = (0..4800)
        .map(|i| (16000.0 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48000.0).sin()).round() as i16 as u16)
        .collect();
    let left: Vec<u16> = wires
        .words
        .iter()
        .filter(|word| !word.0)
        .map(|word| word.1 as u16)
        .collect();
    let right: Vec<u16> = wires
        .words
        .iter()
        .filter(|word| word.0)
        .map(|word| word.1 as u16)
        .collect();
    assert!(left.len() > 900, "{what}: {}", left.len());
    let start = (0..table.len())
        .find(|&from| (0..left.len()).all(|i| table[(from + i) % table.len()] == left[i]))
        .unwrap_or_else(|| panic!("{what}: not the sine that was sent: {:?}", &left[..20]));
    assert!(
        (0..right.len()).all(|i| table[(start + i) % table.len()] == right[i]),
        "{what}"
    );
    let (bit, frame) = (Wires::rate(&wires.clocks), Wires::rate(&wires.selects));
    assert!((bit / 1_536_000.0 - 1.0).abs() < 1e-3, "{what}: {bit}");
    assert!((frame / 48_000.0 - 1.0).abs() < 1e-3, "{what}: {frame}");
    speed(&mut rig, what);
    rig.clean();
}

#[test]
fn sine_s3() {
    sine(Rig::s3("sine-s3.bin"), [4, 5, 6], "sine S3");
}

#[test]
fn sine_c3() {
    sine(Rig::new(Model::C3, "sine-c3.bin"), [4, 5, 6], "sine C3");
}

#[test]
fn sine_c6() {
    sine(Rig::new(Model::C6, "sine-c6.bin"), [4, 5, 6], "sine C6");
}

#[test]
fn sine_esp32() {
    sine(Rig::esp32(3, "sine-esp32.bin"), [26, 25, 22], "sine ESP32");
}
