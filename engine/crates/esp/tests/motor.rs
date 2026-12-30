//! The motor control PWM (MCPWM) of the ESP32, ESP32-S3 and ESP32-C6: waveforms on the pads, dead
//! time, carrier, brakes, sync and capture, then programs of ESP-IDF.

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

/// GPIO4 and GPIO5 carry the outputs A and B; GPIO18 listens.
const A: u8 = 4;
const B: u8 = 5;
const IN: u8 = 18;

/// Where a chip has what the tests need (`soc/gpio_sig_map.h`, `soc/*_reg.h`).
struct Places {
    pwm: u32,
    gpio: u32,
    out_sel: u32,
    in_sel: u32,
    /// IO MUX registers of GPIO4, GPIO5 and GPIO18.
    pads: [u32; 3],
    /// The IO MUX function of the matrix.
    matrix: u32,
    out0a: u32,
    sync0: u32,
    fault0: u32,
    capture0: u32,
    /// What the capture timer counts.
    capture_hz: u64,
}

const ESP32: Places = Places {
    pwm: 0x3ff5_e000,
    gpio: 0x3ff4_4000,
    out_sel: 0x3ff4_4530,
    in_sel: 0x3ff4_4130,
    pads: [0x3ff4_9048, 0x3ff4_906c, 0x3ff4_9070],
    matrix: 2,
    out0a: 32,
    sync0: 31,
    fault0: 34,
    capture0: 109,
    capture_hz: 40_000_000,
};
const S3: Places = Places {
    pwm: 0x6001_e000,
    gpio: 0x6000_4000,
    out_sel: 0x6000_4554,
    in_sel: 0x6000_4154,
    pads: [0x6000_9014, 0x6000_9018, 0x6000_904c],
    matrix: 1,
    out0a: 160,
    sync0: 160,
    fault0: 163,
    capture0: 166,
    capture_hz: 20_000_000,
};
const C6: Places = Places {
    pwm: 0x6001_4000,
    gpio: 0x6009_1000,
    out_sel: 0x6009_1554,
    in_sel: 0x6009_1154,
    pads: [0x6009_0014, 0x6009_0018, 0x6009_004c],
    matrix: 1,
    out0a: 87,
    sync0: 87,
    fault0: 90,
    capture0: 93,
    capture_hz: 10_000_000,
};

// Offsets in the block (`soc/mcpwm_reg.h`).
const CLK_CFG: u32 = 0x00;
const TIMER0_CFG0: u32 = 0x04;
const TIMER0_CFG1: u32 = 0x08;
const TIMER0_SYNC: u32 = 0x0c;
const TIMER0_STATUS: u32 = 0x10;
const SYNCI_CFG: u32 = 0x34;
const COMPARE_A: u32 = 0x40;
const COMPARE_B: u32 = 0x44;
const FORCE: u32 = 0x4c;
const GEN_A: u32 = 0x50;
const GEN_B: u32 = 0x54;
const DT_CFG: u32 = 0x58;
const DT_FED: u32 = 0x5c;
const DT_RED: u32 = 0x60;
const CARRIER: u32 = 0x64;
const FH_CFG0: u32 = 0x68;
const FH_CFG1: u32 = 0x6c;
const FH_STATUS: u32 = 0x70;
const FAULT_DETECT: u32 = 0xe4;
const CAP_TIMER: u32 = 0xe8;
const CAP_CH0: u32 = 0xf0;
const CAP_VALUE: u32 = 0xfc;
const CAP_STATUS: u32 = 0x108;
const INT_RAW: u32 = 0x114;
const INT_CLR: u32 = 0x11c;

// Fields of GENn_A: what happens on each event, 1 low, 2 high.
const HIGH_AT_ZERO: u32 = 2;
const LOW_AT_A: u32 = 1 << 4;
const LOW_AT_B: u32 = 1 << 6;
const HIGH_AT_A: u32 = 2 << 4;
const HIGH_AT_PEAK_DOWN: u32 = 2 << 14;
const LOW_AT_A_DOWN: u32 = 1 << 16;

/// Count modes of TIMERn_CFG1.
const UP: u32 = 1;
const DOWN: u32 = 2;
const UP_DOWN: u32 = 3;

/// One group with a clock of 10 MHz and timer 0 at 1 MHz, so a tick is a microsecond.
struct Motor<C: Registers> {
    chip: C,
    at: Places,
    now: Ps,
    /// The level on the input pad.
    high: bool,
    /// Changes of the level on A, B and the input pad.
    edges: Vec<(Ps, u8, bool)>,
}

fn esp32() -> Motor<Esp32> {
    let mut chip = Esp32::new(3, Parts::default()).unwrap();
    chip.run(2 * MS);
    // DPORT_PERIP_CLK_EN: PWM0.
    let gates = chip.get(0x3ff0_00c0);
    chip.put(0x3ff0_00c0, gates | 1 << 17);
    chip.put(ESP32.pwm + CLK_CFG, 15);
    Motor::new(chip, ESP32)
}

fn s3() -> Motor<Esp32S3> {
    let mut chip = Esp32S3::new(Parts::default()).unwrap();
    chip.run(2 * MS);
    // SYSTEM_PERIP_CLK_EN0: PWM0.
    let gates = chip.get(0x600c_0018);
    chip.put(0x600c_0018, gates | 1 << 17);
    chip.put(S3.pwm + CLK_CFG, 15);
    Motor::new(chip, S3)
}

fn c6() -> Motor<Esp> {
    let mut chip = Esp::new(Model::C6, Parts::default()).unwrap();
    chip.run(2 * MS);
    // PCR_PWM_CONF and PCR_PWM_CLK_CONF: the crystal by four.
    chip.put(0x6009_609c, 1);
    chip.put(0x6009_60a0, 1 << 22 | 2 << 20 | 3 << 12);
    Motor::new(chip, C6)
}

impl<C: Registers> Motor<C> {
    fn new(mut chip: C, at: Places) -> Motor<C> {
        for pad in at.pads {
            chip.put(pad, at.matrix << 12 | 1 << 9);
        }
        chip.put(at.out_sel + 4 * A as u32, at.out0a);
        chip.put(at.out_sel + 4 * B as u32, at.out0a + 1);
        // GPIO_ENABLE_W1TS.
        chip.put(at.gpio + 0x24, 1 << A | 1 << B);
        let now = chip.now();
        chip.set_pad(now, IN, 0.0);
        for signal in [at.sync0, at.fault0, at.capture0] {
            chip.put(at.in_sel + 4 * signal, 1 << 7 | IN as u32);
        }
        Motor {
            chip,
            at,
            now,
            high: false,
            edges: Vec::new(),
        }
    }

    fn put(&mut self, offset: u32, value: u32) {
        self.chip.put(self.at.pwm + offset, value);
    }

    fn get(&mut self, offset: u32) -> u32 {
        self.chip.get(self.at.pwm + offset)
    }

    fn run(&mut self, time: Ps) {
        self.now = self.now.max(self.chip.now()) + time;
        while self.chip.now() < self.now {
            self.chip.run(self.now);
        }
        // An access from outside happens at the time the chip last looked at: a pad brings it up
        // to date.
        self.input(self.high);
    }

    fn collect(&mut self) {
        for event in self.chip.drain_events() {
            let Event::Pad { pin, pad } = event.event;
            let high = pad.drive.is_some_and(|drive| drive.volts > 1.65);
            let last = self.edges.iter().rev().find(|edge| edge.1 == pin);
            if last.map_or(high, |edge| high != edge.2) {
                self.edges.push((event.t, pin, high));
            }
        }
    }

    fn input(&mut self, high: bool) {
        self.high = high;
        self.chip.set_pad(self.now, IN, if high { 3.3 } else { 0.0 });
        self.collect();
    }

    /// Timer 0 with `period` in PERIOD, running.
    fn start(&mut self, period: u32, mode: u32) {
        self.put(TIMER0_CFG0, 9 | period << 8);
        self.put(TIMER0_CFG1, 2 | mode << 3);
    }

    /// Times of the changes of a pad to `high`.
    fn times(&self, pin: u8, high: bool) -> Vec<Ps> {
        let wanted = self.edges.iter().filter(|edge| edge.1 == pin && edge.2 == high);
        wanted.map(|edge| edge.0).collect()
    }

    /// Period and width of the pulses on a pad, which must all be alike.
    fn pulses(&self, pin: u8) -> (Ps, Ps) {
        let (rises, falls) = (self.times(pin, true), self.times(pin, false));
        assert!(rises.len() > 3, "{:?}", self.edges);
        let width = |rise: Ps| falls.iter().find(|&&fall| fall > rise).map(|fall| fall - rise);
        // The first pulse starts wherever the timer was started.
        let widths: Vec<Ps> = rises[1..rises.len() - 1].iter().filter_map(|&r| width(r)).collect();
        let periods: Vec<Ps> = rises[1..].windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(
            widths.windows(2).all(|pair| pair[0].abs_diff(pair[1]) < 2),
            "{widths:?}"
        );
        assert!(
            periods.windows(2).all(|pair| pair[0].abs_diff(pair[1]) < 2),
            "{periods:?}"
        );
        (periods[0], widths[0])
    }
}

fn three_count_modes<C: Registers>(motor: impl Fn() -> Motor<C>) {
    // Up: high from zero to each compare value.
    let mut up = motor();
    up.put(COMPARE_A, 350);
    up.put(COMPARE_B, 200);
    up.put(GEN_A, HIGH_AT_ZERO | LOW_AT_A);
    up.put(GEN_B, HIGH_AT_ZERO | LOW_AT_B);
    up.start(499, UP);
    up.run(5 * MS);
    assert_eq!(up.pulses(A), (500 * US, 350 * US));
    assert_eq!(up.pulses(B), (500 * US, 200 * US));
    assert_eq!(up.times(A, true)[1], up.times(B, true)[1]);
    // Down: from the peak to the compare value.
    let mut down = motor();
    down.put(COMPARE_A, 350);
    down.put(GEN_A, HIGH_AT_PEAK_DOWN | LOW_AT_A_DOWN);
    down.start(499, DOWN);
    down.run(5 * MS);
    assert_eq!(down.pulses(A), (500 * US, 149 * US));
    // Up and down: symmetric about the peak.
    let mut both = motor();
    both.put(COMPARE_A, 100);
    both.put(GEN_A, HIGH_AT_A | LOW_AT_A_DOWN);
    both.start(250, UP_DOWN);
    both.run(5 * MS);
    assert_eq!(both.pulses(A), (500 * US, 300 * US));
}

#[test]
fn count_modes_on_the_esp32() {
    three_count_modes(esp32);
}

#[test]
fn count_modes_on_the_s3() {
    three_count_modes(s3);
}

#[test]
fn count_modes_on_the_c6() {
    three_count_modes(c6);
}

/// The dead time of `mcpwm_generator_set_dead_time` for a half bridge: A rises 5 us late, B is the
/// inverse of A and rises 5 us after A has fallen.
fn half_bridge<C: Registers>(mut motor: Motor<C>) {
    motor.put(COMPARE_A, 300);
    motor.put(GEN_A, HIGH_AT_ZERO | LOW_AT_A);
    // Delays of 50 cycles of the group's clock.
    motor.put(DT_RED, 49);
    motor.put(DT_FED, 49);
    // No bypass; FED_OUTINVERT.
    motor.put(DT_CFG, 1 << 14);
    motor.start(499, UP);
    motor.run(5 * MS);
    assert_eq!(motor.pulses(A), (500 * US, 295 * US));
    assert_eq!(motor.pulses(B), (500 * US, 195 * US));
    let (a_rises, a_falls) = (motor.times(A, true), motor.times(A, false));
    let (b_rises, b_falls) = (motor.times(B, true), motor.times(B, false));
    let after = |times: &[Ps], t: Ps| times.iter().find(|&&edge| edge > t).map(|&edge| edge - t);
    assert_eq!(after(&b_rises, a_falls[2]), Some(5 * US));
    assert_eq!(after(&a_rises, b_falls[2]), Some(5 * US));
}

#[test]
fn dead_time() {
    half_bridge(esp32());
    half_bridge(s3());
    half_bridge(c6());
}

/// A carrier of eight group clocks with half of them high, only while the generator is high.
fn carrier<C: Registers>(mut motor: Motor<C>) {
    motor.put(COMPARE_A, 100);
    motor.put(GEN_A, HIGH_AT_ZERO | LOW_AT_A);
    // CARRIER_EN, prescale 9, duty 4/8: 8 us with 4 us high.
    motor.put(CARRIER, 1 | 9 << 1 | 4 << 5);
    motor.start(499, UP);
    motor.run(3 * MS);
    let rises = motor.times(A, true);
    let falls = motor.times(A, false);
    assert!(rises.len() > 40, "{rises:?}");
    // Inside a pulse of 100 us.
    let pair = rises.windows(2).find(|pair| pair[1] - pair[0] == 8 * US);
    assert!(pair.is_some(), "{rises:?}");
    assert!(falls
        .iter()
        .any(|&fall| rises.iter().any(|&rise| fall.wrapping_sub(rise) == 4 * US)));
    // Nothing between the pulses.
    let longest = rises.windows(2).map(|pair| pair[1] - pair[0]).max().unwrap();
    assert!(longest > 350 * US, "{longest}");
}

#[test]
fn a_carrier_chops_the_pulses() {
    carrier(esp32());
    carrier(s3());
    carrier(c6());
}

/// A fault on the input pad: one-shot holds the output until it is cleared, cycle by cycle until
/// the next zero after the fault has gone.
fn brakes<C: Registers>(mut motor: Motor<C>) {
    motor.put(COMPARE_A, 400);
    motor.put(GEN_A, HIGH_AT_ZERO | LOW_AT_A);
    // F0, high is the fault.
    motor.put(FAULT_DETECT, 1 | 1 << 3);
    // F0_OST; A goes low, counting down or up.
    motor.put(FH_CFG0, 1 << 7 | 1 << 12 | 1 << 14);
    motor.start(499, UP);
    motor.run(2 * MS);
    motor.input(true);
    let stopped = motor.now;
    motor.run(2 * MS);
    assert_eq!(motor.get(FH_STATUS), 2);
    assert_eq!(motor.get(INT_RAW) >> 9 & 1, 1, "fault 0");
    assert_eq!(motor.get(INT_RAW) >> 24 & 1, 1, "one-shot brake");
    assert!(
        motor.times(A, true).iter().all(|&rise| rise <= stopped),
        "{stopped} {:?}",
        motor.times(A, true)
    );
    assert!(motor.times(A, false).last().is_some_and(|&fall| fall <= stopped));
    // The fault goes, the brake stays.
    motor.input(false);
    motor.run(2 * MS);
    assert!(motor.times(A, true).iter().all(|&rise| rise <= stopped));
    // CLR_OST.
    motor.put(FH_CFG1, 1);
    motor.run(2 * MS);
    assert_eq!(motor.get(FH_STATUS), 0);
    assert!(motor.times(A, true).iter().any(|&rise| rise > stopped));
    // F0_CBC, released at zero (CBCPULSE).
    motor.put(FH_CFG0, 1 << 3 | 1 << 8 | 1 << 10);
    motor.put(FH_CFG1, 2);
    motor.run(MS);
    motor.input(true);
    motor.run(MS);
    assert_eq!(motor.get(FH_STATUS), 1);
    let held = motor.now;
    motor.input(false);
    motor.run(2 * MS);
    assert_eq!(motor.get(FH_STATUS), 0);
    assert!(motor.times(A, true).iter().any(|&rise| rise > held));
    // The software's force of a level holds until it is taken back: A low, continuously.
    motor.put(FORCE, 1 << 6);
    motor.run(MS);
    let forced = motor.now;
    motor.run(2 * MS);
    assert!(motor.times(A, true).iter().all(|&rise| rise <= forced));
}

#[test]
fn a_fault_stops_the_output() {
    brakes(esp32());
    brakes(s3());
    brakes(c6());
}

/// SYNC_SW and a pulse on the sync input both load PHASE.
fn sync<C: Registers>(mut motor: Motor<C>) {
    motor.start(999, UP);
    motor.run(100 * US);
    let count = |motor: &mut Motor<C>| motor.get(TIMER0_STATUS) & 0xffff;
    // SYNCI_EN, SYNC_SW toggled, phase 700.
    motor.put(TIMER0_SYNC, 1 | 1 << 1 | 700 << 4);
    assert!((700..702).contains(&count(&mut motor)));
    motor.run(50 * US);
    assert!((750..753).contains(&count(&mut motor)));
    // Timer 0 listens to SYNC0.
    motor.put(SYNCI_CFG, 4);
    motor.put(TIMER0_SYNC, 1 | 1 << 1 | 77 << 4);
    motor.run(10 * US);
    motor.input(true);
    motor.run(20 * US);
    let at = count(&mut motor);
    assert!((97..100).contains(&at), "{at}");
}

#[test]
fn a_sync_loads_the_phase() {
    sync(esp32());
    sync(s3());
    sync(c6());
}

/// Both edges of a pulse of 1234 us, and the interrupt.
fn capture<C: Registers>(mut motor: Motor<C>) {
    motor.put(CAP_TIMER, 1);
    // CAP0_EN with both edges, prescaler 1.
    motor.put(CAP_CH0, 1 | 3 << 1);
    motor.run(100 * US);
    motor.input(true);
    motor.run(US);
    assert_eq!(motor.get(INT_RAW) >> 27 & 1, 1);
    let first = motor.get(CAP_VALUE);
    assert_eq!(motor.get(CAP_STATUS) & 1, 0, "a rising edge");
    motor.put(INT_CLR, 1 << 27);
    assert_eq!(motor.get(INT_RAW) >> 27 & 1, 0);
    motor.run(1233 * US);
    motor.input(false);
    motor.run(US);
    assert_eq!(motor.get(CAP_STATUS) & 1, 1, "a falling edge");
    let width = motor.get(CAP_VALUE).wrapping_sub(first) as u64;
    assert_eq!(width, 1234 * motor.at.capture_hz / 1_000_000);
}

#[test]
fn a_pulse_is_captured() {
    capture(esp32());
    capture(s3());
    capture(c6());
}

/// `peripherals/mcpwm/mcpwm_capture_hc_sr04`: a trigger of 10 us on GPIO0, the echo on GPIO2.
/// The example takes the capture clock for the APB clock. On the C6 it is the group's clock, 80
/// MHz (`SOC_MCPWM_CAPTURE_CLK_FROM_GROUP`), against an APB of 40: it shows twice the distance.
fn distance<C: Chip>(mut rig: Rig<C>, shown: &str) {
    // The sensor: 580 us of echo, 10 cm, a moment after each trigger.
    let mut triggered = None;
    let mut high = false;
    rig.chip.set_pad(0, 2, 0.0);
    let line = format!("Measured distance: {shown}cm");
    while !rig.text.contains(&line) {
        assert!(rig.now < 5 * SEC, "{}\n{:#?}", rig.text, rig.findings);
        let mut falls = None;
        rig.run_with(rig.now + MS, |_, event| {
            let Event::Pad { pin, pad } = event.event;
            if pin == 0 {
                let level = pad.drive.is_some_and(|drive| drive.volts > 1.65);
                if high && !level {
                    falls = Some(event.t);
                }
                high = level;
            }
        });
        triggered = falls.or(triggered);
        if let Some(_at) = triggered.take() {
            let start = rig.now + MS;
            rig.run(start);
            rig.chip.set_pad(start, 2, 3.3);
            rig.run(start + 580 * US);
            rig.chip.set_pad(start + 580 * US, 2, 0.0);
        }
    }
    rig.clean();
}

#[test]
fn the_capture_example_esp32() {
    distance(Rig::esp32(3, "capture-esp32.bin"), "10.00");
}

#[test]
fn the_capture_example_s3() {
    distance(Rig::s3("capture-s3.bin"), "10.00");
}

#[test]
fn the_capture_example_c6() {
    distance(Rig::new(Model::C6, "capture-c6.bin"), "20.00");
}

/// `peripherals/mcpwm/mcpwm_sync`: three PWM signals of 1 ms with 200 us high on GPIO0, 2 and 4,
/// started apart and then brought together by a pulse on GPIO5.
fn three_timers<C: Chip>(mut rig: Rig<C>) {
    rig.expect("Now the output PWMs should in sync", 3 * SEC);
    rig.run_for(20 * MS);
    let from = rig.now - 10 * MS;
    let rises = |pin: u8| -> Vec<Ps> {
        let edges = rig.events.iter().filter_map(|event| {
            let Event::Pad { pin: at, pad } = event.event;
            (at == pin && event.t > from).then_some((event.t, pad.drive.is_some_and(|d| d.volts > 1.65)))
        });
        edges.filter(|edge| edge.1).map(|edge| edge.0).collect()
    };
    let first = rises(0);
    assert!(first.len() >= 9, "{first:?}\n{}", rig.text);
    assert_eq!(first[1] - first[0], MS);
    assert_eq!(rises(2), first);
    assert_eq!(rises(4), first);
    rig.clean();
}

#[test]
fn the_sync_example_esp32() {
    three_timers(Rig::esp32(3, "sync-esp32.bin"));
}

#[test]
fn the_sync_example_s3() {
    three_timers(Rig::s3("sync-s3.bin"));
}

#[test]
fn the_sync_example_c6() {
    three_timers(Rig::new(Model::C6, "sync-c6.bin"));
}

/// `peripherals/mcpwm/mcpwm_bldc_hall_control` on the S3: the Hall sensors on GPIO4 to 6 choose
/// which two of three half bridges conduct; GPIO10 low is the driver's fault.
#[test]
fn the_brushless_motor_example_s3() {
    // UH, UL, VH, VL, WH, WL.
    const GATES: [u8; 6] = [47, 21, 14, 13, 12, 11];
    let mut rig = Rig::s3("bldc-s3.bin");
    let sensors = |rig: &mut Rig<Esp32S3>, value: u32| {
        for (bit, pin) in [(4, 4), (2, 5), (1, 6)] {
            rig.chip.set_pad(rig.now, pin, if value & bit != 0 { 3.3 } else { 0.0 });
        }
    };
    rig.chip.set_pad(0, 10, 3.3);
    sensors(&mut rig, 2);
    rig.expect("Start the MCPWM timer", 3 * SEC);
    // The speed rises every 200 ms.
    rig.run_for(1000 * MS);
    let active = |rig: &mut Rig<Esp32S3>| -> Vec<u8> {
        rig.run_for(2 * MS);
        rig.events.clear();
        rig.run_for(MS);
        let mut seen: Vec<u8> = rig
            .events
            .iter()
            .map(|event| {
                let Event::Pad { pin, .. } = event.event;
                pin
            })
            .filter(|pin| GATES.contains(pin))
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    };
    // U+ V-: the upper and lower gate of U switch in turn, V's lower gate stays on.
    assert_eq!(active(&mut rig), [21, 47]);
    let level = |rig: &Rig<Esp32S3>, pin: u8| rig.chip.pad(pin).drive.is_some_and(|d| d.volts > 1.65);
    assert!(level(&rig, 13) && !level(&rig, 14) && !level(&rig, 11) && !level(&rig, 12));
    // W+ U-.
    sensors(&mut rig, 4);
    assert_eq!(active(&mut rig), [11, 12]);
    assert!(level(&rig, 21) && !level(&rig, 47));
    // The fault pulls all gates that the brake acts on low, cycle by cycle.
    rig.chip.set_pad(rig.now, 10, 0.0);
    assert_eq!(active(&mut rig), [0u8; 0]);
    assert!(!level(&rig, 12));
    rig.chip.set_pad(rig.now, 10, 3.3);
    assert_eq!(active(&mut rig), [11, 12]);
    rig.clean();
}
