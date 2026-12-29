//! The pulse counter (PCNT) of the ESP32, ESP32-S3 and ESP32-C6, and CAN on the first ESP32.

mod common;

use common::Rig;
use esp::{Esp, Esp32, Esp32S3, Model, Parts};
use silicon::chip::{Chip, Event};
use silicon::time::{Ps, MS, SEC, US};

trait Registers: Chip {
    fn get(&mut self, address: u32) -> u32;
    fn put(&mut self, address: u32, value: u32);
    fn now(&self) -> Ps;
}

macro_rules! registers {
    ($($chip:ty)*) => {$(
        impl Registers for $chip {
            fn get(&mut self, address: u32) -> u32 {
                // A register read is refused while an event is still due; let it happen.
                for _ in 0..8 {
                    if let Some(value) = self.read(address, 4) {
                        return value;
                    }
                    self.run(self.time() + US);
                }
                panic!("{address:#x} cannot be read");
            }
            fn put(&mut self, address: u32, value: u32) {
                assert!(self.write(address, 4, value), "{address:#x}");
            }
            fn now(&self) -> Ps {
                self.time()
            }
        }
    )*};
}
registers!(Esp Esp32 Esp32S3);

/// Where a chip has what the tests need.
struct Places {
    pcnt: u32,
    units: u32,
    /// Matrix signal of input 0 to 3 of a unit (`soc/gpio_sig_map.h`).
    signal: fn(u32, u32) -> u32,
    /// GPIO_FUNC0_IN_SEL_CFG.
    matrix: u32,
    /// IO MUX registers of GPIO4 and GPIO5.
    pads: [u32; 2],
    /// Takes new limits only while the counter is cleared.
    shadowed: bool,
}

const ESP32: Places = Places {
    pcnt: 0x3ff5_7000,
    units: 8,
    signal: |unit, input| {
        if unit < 5 {
            39 + 4 * unit + input
        } else {
            71 + 4 * (unit - 5) + input
        }
    },
    matrix: 0x3ff4_4130,
    pads: [0x3ff4_9048, 0x3ff4_906c],
    shadowed: true,
};
const S3: Places = Places {
    pcnt: 0x6001_7000,
    units: 4,
    signal: |unit, input| 33 + 4 * unit + input,
    matrix: 0x6000_4154,
    pads: [0x6000_9014, 0x6000_9018],
    shadowed: true,
};
const C6: Places = Places {
    pcnt: 0x6001_2000,
    units: 4,
    signal: |unit, input| 101 + 4 * unit + input,
    matrix: 0x6009_1154,
    pads: [0x6009_0014, 0x6009_0018],
    shadowed: false,
};

fn esp32() -> Esp32 {
    let mut chip = Esp32::new(3, Parts::default()).unwrap();
    // DPORT_PERIP_CLK_EN: the counter and CAN.
    let gates = chip.get(0x3ff0_00c0);
    chip.put(0x3ff0_00c0, gates | 1 << 10 | 1 << 19);
    chip
}

fn s3() -> Esp32S3 {
    let mut chip = Esp32S3::new(Parts::default()).unwrap();
    // SYSTEM_PERIP_CLK_EN0: the same.
    let gates = chip.get(0x600c_0018);
    chip.put(0x600c_0018, gates | 1 << 10 | 1 << 19);
    chip
}

fn c6() -> Esp {
    Esp::new(Model::C6, Parts::default()).unwrap()
}

/// One unit with the two inputs of a rotary encoder on GPIO4 and GPIO5.
struct Counter<C: Registers> {
    chip: C,
    places: Places,
    unit: u32,
}

impl<C: Registers> Counter<C> {
    /// `conf0` without the event bits; the limits and thresholds as the IDF test sets them.
    fn new(chip: C, places: Places, unit: u32, conf0: u32) -> Counter<C> {
        let mut counter = Counter { chip, places, unit };
        for pad in counter.places.pads {
            // Matrix function, input on.
            counter.chip.put(pad, 2 << 12 | 1 << 9);
        }
        counter.pad(4, true);
        counter.pad(5, true);
        // As the rotary encoder has it: channel 0 counts GPIO4 under GPIO5, channel 1 the other way.
        for (input, pad) in [4, 5, 5, 4].into_iter().enumerate() {
            let signal = (counter.places.signal)(unit, input as u32);
            counter.chip.put(counter.places.matrix + 4 * signal, 1 << 7 | pad);
        }
        counter.put(12 * unit, conf0);
        counter.put(12 * unit + 4, halves(50, -50));
        counter.put(12 * unit + 8, halves(100, -100));
        counter.control(1 << (2 * unit));
        counter.control(0);
        counter
    }

    fn put(&mut self, offset: u32, value: u32) {
        self.chip.put(self.places.pcnt + offset, value);
    }

    fn get(&mut self, offset: u32) -> u32 {
        self.chip.get(self.places.pcnt + offset)
    }

    fn control(&mut self, value: u32) {
        self.put(20 * self.places.units + 16, value);
    }

    fn count(&mut self) -> i16 {
        self.get(12 * self.places.units + 4 * self.unit) as u16 as i16
    }

    fn status(&mut self) -> u32 {
        self.get(16 * self.places.units + 16 + 4 * self.unit)
    }

    /// INT_RAW of the unit, cleared.
    fn interrupted(&mut self) -> bool {
        let raw = self.get(16 * self.places.units) >> self.unit & 1 != 0;
        self.put(16 * self.places.units + 12, 1 << self.unit);
        raw
    }

    fn pad(&mut self, pad: u8, high: bool) {
        let now = self.chip.now();
        self.chip.set_pad(now, pad, if high { 3.3 } else { 0.0 });
    }

    /// Turns the encoder by whole cycles of four edges, as `test_gpio_simulate_quadrature_signals`
    /// does, and notes what each event showed.
    fn turn(&mut self, first: u8, second: u8, cycles: u32) -> Vec<(i16, u32)> {
        let mut events = Vec::new();
        for _ in 0..cycles {
            for (a, b) in [(true, false), (false, false), (false, true), (true, true)] {
                for (pad, high) in [(first, a), (second, b)] {
                    self.pad(pad, high);
                    if self.interrupted() {
                        events.push((self.count(), self.status()));
                    }
                }
            }
        }
        events
    }
}

fn halves(first: i16, second: i16) -> u32 {
    first as u16 as u32 | (second as u16 as u32) << 16
}

/// Edge modes of both channels and control modes of the IDF's quadrature decoder, with the zero
/// event and both limits and thresholds on.
const DECODER: u32 = 1 << 16 | 2 << 18 | 1 << 22 | 2 << 24 | 1 << 26 | 1 << 30 | 0x1f << 11;

// Bits of PCNT_Un_STATUS.
const THRES1: u32 = 1 << 2;
const THRES0: u32 = 1 << 3;
const LOW_LIMIT: u32 = 1 << 4;
const HIGH_LIMIT: u32 = 1 << 5;
const ZERO: u32 = 1 << 6;

/// What `pcnt_quadrature_decode_event` of ESP-IDF expects of the real part.
fn quadrature<C: Registers>(chip: C, places: Places, unit: u32) {
    let mut counter = Counter::new(chip, places, unit, DECODER);
    let events = counter.turn(4, 5, 30);
    assert_eq!(counter.count(), -20, "unit {unit}");
    // -50, then -100, which starts again at zero.
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!((events[0].0, events[0].1 & 0x7c), (-50, THRES1));
    assert_eq!((events[1].0, events[1].1 & 0x7f), (0, LOW_LIMIT | ZERO | 1));
    let events = counter.turn(5, 4, 40);
    assert_eq!(counter.count(), 40, "unit {unit}");
    let seen: Vec<_> = events.iter().map(|event| (event.0, event.1 & 0x7c)).collect();
    assert_eq!(seen, [(0, ZERO), (50, THRES0), (0, HIGH_LIMIT | ZERO)]);
}

#[test]
fn quadrature_on_the_esp32() {
    for unit in [0, 4, 5, 7] {
        quadrature(esp32(), ESP32, unit);
    }
}

#[test]
fn quadrature_on_the_s3() {
    for unit in [0, 3] {
        quadrature(s3(), S3, unit);
    }
}

#[test]
fn quadrature_on_the_c6() {
    for unit in [0, 3] {
        quadrature(c6(), C6, unit);
    }
}

/// What `pcnt_zero_cross_mode` of ESP-IDF expects: both channels on one signal count together.
fn zero_crossing<C: Registers>(chip: C, places: Places) {
    const UP: u32 = 1 << 18;
    const DOWN: u32 = 2 << 18;
    let zero = 1 << 11;
    let mut counter = Counter::new(chip, places, 1, UP | zero);
    // Both edge inputs on GPIO4, both control inputs constantly low, which keeps (mode 0).
    for input in 0..4 {
        let signal = (counter.places.signal)(1, input);
        let pad = if input < 2 { 4 } else { 0x30 };
        counter.chip.put(counter.places.matrix + 4 * signal, 1 << 7 | pad);
    }
    counter.put(12, UP | zero);
    let mut pulses = |modes: u32, pulses: u32| {
        counter.put(12, modes | zero);
        for _ in 0..pulses {
            counter.pad(4, false);
            counter.pad(4, true);
        }
        (counter.count(), counter.status() & 3)
    };
    assert_eq!(pulses(UP, 1).0, 1);
    // PCNT_UNIT_ZERO_CROSS_POS_NEG, NEG_POS, POS_ZERO, NEG_ZERO.
    assert_eq!(pulses(DOWN | DOWN << 8, 1), (-1, 3));
    assert_eq!(pulses(UP | UP << 8, 1), (1, 2));
    assert_eq!(pulses(DOWN, 2), (-1, 0));
    assert_eq!(pulses(UP, 2), (1, 1));
}

#[test]
fn zero_crossing_modes() {
    zero_crossing(esp32(), ESP32);
    zero_crossing(s3(), S3);
    zero_crossing(c6(), C6);
}

/// Pause, clear, the interrupt enable, and when new limits take effect.
fn controls<C: Registers>(chip: C, places: Places) {
    let shadowed = places.shadowed;
    let interrupts = 16 * places.units;
    let mut counter = Counter::new(chip, places, 0, DECODER);
    counter.turn(4, 5, 1);
    assert_eq!(counter.count(), -4);
    // CNT_PAUSE: nothing is counted.
    counter.control(2);
    counter.turn(4, 5, 1);
    assert_eq!(counter.count(), -4);
    // PULSE_CNT_RST holds the counter at zero.
    counter.control(1);
    assert_eq!(counter.count(), 0);
    counter.turn(4, 5, 1);
    assert_eq!(counter.count(), 0);
    counter.control(0);
    // A new low limit of -2.
    counter.put(8, halves(100, -2));
    counter.turn(4, 5, 1);
    assert_eq!(counter.count(), if shadowed { -4 } else { 0 });
    counter.control(1);
    counter.control(0);
    // The second edge of the cycle reaches the limit; the rest of it brings -2 again.
    for (pad, high) in [(5, false), (4, false), (5, true), (4, true)] {
        counter.pad(pad, high);
    }
    assert_eq!(counter.count(), 0);
    // INT_ST shows what INT_ENA lets through; INT_CLR clears.
    assert_eq!((counter.get(interrupts) & 1, counter.get(interrupts + 4)), (1, 0));
    counter.put(interrupts + 8, 1);
    assert_eq!(counter.get(interrupts + 4), 1);
    counter.put(interrupts + 12, 1);
    assert_eq!((counter.get(interrupts), counter.get(interrupts + 4)), (0, 0));
    // Level mode 2 and 3 count nothing: with them both under high and under low control.
    let held = 1 << 16 | 2 << 18 | 2 << 20 | 3 << 22;
    counter.put(0, held);
    counter.control(1);
    counter.control(0);
    counter.turn(4, 5, 3);
    assert_eq!(counter.count(), 0);
}

#[test]
fn pause_clear_and_new_limits() {
    controls(esp32(), ESP32);
    controls(s3(), S3);
    controls(c6(), C6);
}

/// FILTER_THRES: a pulse shorter than that many APB clocks is not seen.
fn glitch_filter<C: Registers>(chip: C, places: Places) {
    // Channel 0 counts rising and falling edges of GPIO4 up; 400 clocks are 5 to 10 us.
    let mut counter = Counter::new(chip, places, 0, 1 << 16 | 1 << 18 | 1 << 10 | 400);
    let wait = |counter: &mut Counter<C>, time: Ps| {
        let end = counter.chip.now() + time;
        while counter.chip.now() < end {
            counter.chip.run(end);
        }
    };
    counter.pad(4, false);
    wait(&mut counter, US);
    counter.pad(4, true);
    wait(&mut counter, 30 * US);
    assert_eq!(counter.count(), 0);
    counter.pad(4, false);
    assert_eq!(counter.count(), 0, "not through the filter yet");
    wait(&mut counter, 30 * US);
    assert_eq!(counter.count(), 1);
    counter.pad(4, true);
    wait(&mut counter, 30 * US);
    assert_eq!(counter.count(), 2);
}

#[test]
fn a_glitch_is_filtered_out() {
    glitch_filter(esp32(), ESP32);
    glitch_filter(s3(), S3);
    glitch_filter(c6(), C6);
}

/// `peripherals/pcnt/rotary_encoder`: GPIO0 and GPIO2, watch points at both limits, both
/// thresholds and zero, an interrupt for each, and a count once a second.
fn rotary_encoder<C: Chip>(mut rig: Rig<C>) {
    rig.chip.set_pad(0, 0, 3.3);
    rig.chip.set_pad(0, 2, 3.3);
    rig.expect("Pulse count: 0", 3 * SEC);
    let turn = |rig: &mut Rig<C>, first: u8, second: u8, cycles: u32| {
        for _ in 0..cycles {
            for (a, b) in [(true, false), (false, false), (false, true), (true, true)] {
                for (pad, high) in [(first, a), (second, b)] {
                    rig.chip.set_pad(rig.now, pad, if high { 3.3 } else { 0.0 });
                    rig.run_for(MS / 2);
                }
            }
        }
    };
    turn(&mut rig, 0, 2, 30);
    rig.expect("Pulse count: -20", rig.now + 3 * SEC);
    turn(&mut rig, 2, 0, 40);
    rig.expect("Pulse count: 40", rig.now + 3 * SEC);
    let events: Vec<&str> = rig
        .text
        .lines()
        .filter_map(|line| line.split_once("Watch point event, count: "))
        .map(|event| event.1.split('\u{1b}').next().unwrap().trim())
        .collect();
    // The order of `pcnt_quadrature_decode_event` of ESP-IDF.
    assert_eq!(events, ["-50", "-100", "0", "0", "50", "100", "0"], "{}", rig.text);
    rig.clean();
}

#[test]
fn the_rotary_encoder_example_esp32() {
    rotary_encoder(Rig::esp32(3, "pcnt-esp32.bin"));
}

#[test]
fn the_rotary_encoder_example_s3() {
    rotary_encoder(Rig::s3("pcnt-s3.bin"));
}

#[test]
fn the_rotary_encoder_example_c6() {
    rotary_encoder(Rig::new(Model::C6, "pcnt-c6.bin"));
}

// CAN on the first ESP32

const CAN: u32 = 0x3ff6_b000;
const S3_CAN: u32 = 0x6002_b000;
/// GPIO4 sends, GPIO5 listens.
const TX: u8 = 4;
const RX: u8 = 5;

/// Sets up a controller with its two pads; `timing` is BUS_TIMING_0 and 1.
fn can<C: Registers>(chip: &mut C, base: u32, gpio: u32, mux: [u32; 2], signals: [u32; 2], timing: [u32; 2]) {
    let [tx_signal, rx_signal] = signals;
    // The IO MUX function of the matrix is 2 on the ESP32 and 1 on the S3.
    let matrix = if gpio == 0x3ff4_4000 { 2 } else { 1 };
    chip.put(mux[0], matrix << 12);
    chip.put(mux[1], matrix << 12 | 1 << 9);
    let now = chip.now();
    chip.set_pad(now, RX, 3.3);
    // GPIO_FUNCn_OUT_SEL_CFG and GPIO_FUNCn_IN_SEL_CFG.
    let (outputs, inputs) = if gpio == 0x3ff4_4000 {
        (0x530, 0x130)
    } else {
        (0x554, 0x154)
    };
    chip.put(gpio + outputs + 4 * TX as u32, tx_signal);
    chip.put(gpio + inputs + 4 * rx_signal, 1 << 7 | RX as u32);
    chip.put(base + 0x18, timing[0]);
    chip.put(base + 0x1c, timing[1]);
    // Accept all.
    for index in 4..8 {
        chip.put(base + 0x40 + 4 * index, 0xff);
    }
}

fn can_esp32(chip: &mut Esp32, timing: [u32; 2]) {
    can(chip, CAN, 0x3ff4_4000, ESP32.pads, [123, 94], timing);
}

/// ESP32: six bits of prescaler with the jump width above them, and `brp_div` in bit 4 of the
/// interrupt enables, which doubles the bit.
#[test]
fn the_bit_time_of_the_esp32() {
    for (doubled, quanta) in [(0, 1), (0x10, 2)] {
        let mut chip = esp32();
        // Prescaler 3, jump width 3; 15 + 4 quanta of 2 * 4 APB clocks, and the first one.
        can_esp32(&mut chip, [3 | 3 << 6, 14 | 3 << 4]);
        chip.put(CAN + 0x10, doubled);
        // It hears itself: the input is on the pad it sends on.
        chip.put(ESP32.pads[0], 2 << 12 | 1 << 9);
        chip.put(0x3ff4_4130 + 4 * 94, 1 << 7 | TX as u32);
        // Self test: out of reset.
        chip.put(CAN, 4);
        chip.stop_on(1 << TX);
        // Identifier 0x555 starts with alternate bits.
        for (index, value) in [1u32, 0xaa, 0xa0, 0x42].into_iter().enumerate() {
            chip.put(CAN + 0x40 + 4 * index as u32, value);
        }
        chip.drain_events();
        chip.put(CAN + 4, 0x10);
        let mut edges = Vec::new();
        let end = chip.time() + MS;
        while chip.time() < end && edges.len() < 3 {
            chip.run(end);
            for event in chip.drain_events() {
                let Event::Pad { pin, .. } = event.event;
                if pin == TX {
                    edges.push(event.t);
                }
            }
        }
        // APB is the crystal here, 40 MHz: a quantum is 200 ns, or 400.
        let bit = 20 * quanta * 200 * (US / 1000);
        assert_eq!(edges[2] - edges[1], bit, "brp_div {doubled:#x}");
    }
}

/// An ESP32 and an S3 on one bus with their transceivers: each acknowledges and receives what the
/// other sends.
#[test]
fn an_esp32_and_an_s3_exchange_frames() {
    let (mut old, mut new) = (esp32(), s3());
    // Until both ROMs have set their clocks: a controller takes its bit time as it leaves reset.
    old.run(2 * MS);
    new.run(2 * MS);
    // 500 kbit/s on both: the APB clock is 40 MHz on the ESP32 here, and 20 MHz on the S3, whose
    // ROM leaves the crystal divided by two. The S3 has its jump width at bit 14.
    can_esp32(&mut old, [1 | 1 << 6, 14 | 3 << 4]);
    let timing = [1 << 14, 14 | 3 << 4];
    can(&mut new, S3_CAN, 0x6000_4000, S3.pads, [116, 116], timing);
    old.put(CAN, 0);
    new.put(S3_CAN, 0);
    let mut level = true;
    let mut now = old.time().max(new.time());
    let mut run = |old: &mut Esp32, new: &mut Esp32S3, time: Ps| {
        let end = now + time;
        while now < end {
            now += US / 5;
            old.run(now);
            new.run(now);
            let low = |pad: silicon::chip::Pad| pad.drive.is_some_and(|drive| drive.volts < 1.65);
            let wanted = !low(old.pad(TX)) && !low(new.pad(TX));
            if wanted != level {
                level = wanted;
                old.set_pad(now, RX, if level { 3.3 } else { 0.0 });
                new.set_pad(now, RX, if level { 3.3 } else { 0.0 });
            }
        }
    };
    run(&mut old, &mut new, MS);
    let send = |put: &mut dyn FnMut(u32, u32), message: &[u32]| {
        for (index, value) in message.iter().enumerate() {
            put(0x40 + 4 * index as u32, *value);
        }
        put(4, 1);
    };
    // Two data bytes to identifier 0x123, then one to 0x456.
    let there = [2, 0x24, 0x60, 0xca, 0xfe];
    send(&mut |offset, value| old.put(CAN + offset, value), &there);
    run(&mut old, &mut new, MS);
    let back = [1, 0x8a, 0xc0, 0x5a];
    // A write from outside happens at the time the chip last looked at: a pad brings it up to date.
    new.set_pad(new.time(), RX, 3.3);
    send(&mut |offset, value| new.put(S3_CAN + offset, value), &back);
    run(&mut old, &mut new, MS);
    let there_seen: Vec<u32> = (0..5).map(|index| new.get(S3_CAN + 0x40 + 4 * index)).collect();
    let back_seen: Vec<u32> = (0..4).map(|index| old.get(CAN + 0x40 + 4 * index)).collect();
    assert_eq!(there_seen, there);
    assert_eq!(back_seen, back);
    // Both sent theirs through, and nobody counted an error.
    assert_eq!(old.get(CAN + 8) & 0x0c, 0x0c);
    assert_eq!(new.get(S3_CAN + 8) & 0x0c, 0x0c);
    for offset in [0x38, 0x3c] {
        assert_eq!((old.get(CAN + offset), new.get(S3_CAN + offset)), (0, 0));
    }
}

/// `peripherals/twai/twai_self_test`: three rounds of a hundred frames to itself. GPIO21 sends,
/// GPIO22 listens.
#[test]
fn the_twai_example_esp32() {
    let mut rig = Rig::esp32(3, "twai-esp32.bin");
    rig.chip.stop_on(1 << 21);
    let mut high = true;
    rig.chip.set_pad(0, 22, 3.3);
    while !rig.text.contains("Driver uninstalled") {
        assert!(rig.now < 15 * SEC, "{}\n{:#?}", rig.text, rig.findings);
        rig.now = rig.chip.run(rig.now + MS).at;
        let low = rig.chip.pad(21).drive.is_some_and(|drive| drive.volts < 1.65);
        if low == high {
            high = !low;
            rig.chip.set_pad(rig.now, 22, if high { 3.3 } else { 0.0 });
        }
        rig.collect();
    }
    assert_eq!(rig.text.matches("Msg received").count(), 300, "{}", rig.text);
    rig.clean();
}
