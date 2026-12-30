//! SENS: the two ADCs under program control, the touch sensor, and the DACs, whose values are in
//! RTC_IO.

use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::{periods, ticks, Source, Sys};
use silicon::chip::Severity;
use silicon::time::Ps;

/// Pad of each converter's channels, `adc_channel.h`.
const ADC: [&[usize]; 2] = [
    &[36, 37, 38, 39, 32, 33, 34, 35],
    &[4, 0, 2, 15, 13, 12, 14, 27, 25, 26],
];
/// Pad of each touch channel, `touch_sensor_channel.h`. The registers have the last two the
/// other way round.
const TOUCH: [usize; 10] = [4, 0, 2, 15, 13, 12, 14, 27, 33, 32];
pub const DAC: [usize; 2] = [25, 26];

/// Factory reference voltage in millivolts, as in the fuses of this chip.
const VREF: f64 = 1100.0;
/// Slope and offset for each attenuation, and what the converters read near the top of the
/// widest range: input in millivolts for 2880, 2944, ... 4096 counts, for a reference of 1.0 and
/// of 1.2 V (`adc_cali_line_fitting.c`).
#[rustfmt::skip]
const SCALE: [[f64; 4]; 2] = [[57431.0, 76236.0, 105481.0, 196602.0], [57236.0, 76175.0, 105678.0, 197170.0]];
const OFFSET: [[f64; 4]; 2] = [[75.0, 78.0, 107.0, 142.0], [63.0, 66.0, 89.0, 128.0]];
#[rustfmt::skip]
const TOP: [[[f64; 20]; 2]; 2] = [
    [
        [2240., 2297., 2352., 2405., 2457., 2512., 2564., 2616., 2664., 2709., 2754., 2795., 2832., 2868., 2903., 2937., 2969., 3000., 3030., 3060.],
        [2667., 2706., 2745., 2780., 2813., 2844., 2873., 2901., 2928., 2956., 2982., 3006., 3032., 3059., 3084., 3110., 3135., 3160., 3184., 3209.],
    ],
    [
        [2238., 2293., 2347., 2399., 2451., 2507., 2561., 2613., 2662., 2710., 2754., 2792., 2831., 2869., 2904., 2937., 2968., 2999., 3029., 3059.],
        [2657., 2698., 2738., 2774., 2807., 2838., 2867., 2894., 2921., 2946., 2971., 2996., 3020., 3043., 3067., 3092., 3116., 3139., 3162., 3185.],
    ],
];

/// Twelve-bit reading of unit `u`: the inverse of the vendor's calibration.
fn convert(u: usize, attenuation: usize, millivolts: f64) -> u32 {
    let raw = (millivolts - OFFSET[u][attenuation]) * 65536.0 * 4096.0 / (VREF * SCALE[u][attenuation]);
    if attenuation < 3 || raw < 2880.0 {
        return raw.clamp(0.0, 4095.0) as u32;
    }
    let at = |i: usize| (TOP[u][0][i] + TOP[u][1][i]) / 2.0;
    let i = (1..20).find(|&i| at(i) > millivolts).unwrap_or(19);
    let part = (millivolts - at(i - 1)) / (at(i) - at(i - 1));
    (2880.0 + 64.0 * (i as f64 - 1.0 + part)).clamp(2880.0, 4095.0) as u32
}

/// Charging current of the touch oscillator per step of its slope setting, in amps. The manual
/// gives none; this makes a bare pad count to about 1000 with ESP-IDF's settings, as its
/// documentation shows.
const SLOPE: f64 = 0.9e-6;
/// A pad of a development board with nothing connected.
const BARE: f64 = 10e-12;

pub struct Sens {
    r: Regs,
    /// End of the conversion of each unit.
    done: [Ps; 2],
    data: [u32; 2],
    /// Capacitance on each touch channel, from the board.
    pub farads: [f64; 10],
    counts: [u16; 10],
    /// Pads whose count fell below their threshold.
    hit: u32,
    measured: bool,
    /// The timer repeats the measurement.
    repeats: bool,
    dac: [Option<u8>; 2],
    /// What the DACs have as their supply.
    supply: f64,
    /// What the DACs have put on their pads since the chip last looked: time, pad, volts.
    pub outputs: Vec<(Ps, usize, Option<f64>)>,
}

impl Sens {
    pub fn new(s: &Sys) -> Sens {
        Sens {
            r: Regs::new(s.table, "SENS", 0x100),
            done: [0; 2],
            data: [0; 2],
            farads: [BARE; 10],
            counts: [0; 10],
            hit: 0,
            measured: false,
            repeats: false,
            dac: [None; 2],
            supply: 0.0,
            outputs: Vec::new(),
        }
    }

    /// The board stays as it is; so do the DACs until `dac` sees RTC_IO again.
    pub fn reset(&mut self, s: &mut Sys) {
        *self = Sens {
            farads: self.farads,
            outputs: std::mem::take(&mut self.outputs),
            dac: self.dac,
            supply: self.supply,
            ..Sens::new(s)
        };
        s.cancel(Source::Touch);
    }

    // ADC

    fn start_conversion(&mut self, s: &mut Sys, volts: &dyn Fn(usize) -> f64, u: usize) {
        let start = self.r[[SENS_SAR_MEAS_START1_REG, SENS_SAR_MEAS_START2_REG][u]];
        let control = self.r[[SENS_SAR_READ_CTRL_REG, SENS_SAR_READ_CTRL2_REG][u]];
        let channel = SENS_SAR1_EN_PAD.get(start).trailing_zeros() as usize;
        let level = |pad| self.wave(s, pad).unwrap_or_else(|| volts(pad));
        let millivolts = ADC[u].get(channel).map_or(0.0, |&pad| level(pad) * 1000.0);
        let register = self.r[[SENS_SAR_ATTEN1_REG, SENS_SAR_ATTEN2_REG][u]];
        let attenuation = register >> (2 * channel.min(15)) & 3;
        let width = self.r[SENS_SAR_START_FORCE_REG] >> (2 * u) & 3;
        // The converter delivers the complement; programs have it turned round.
        let raw = convert(u, attenuation as usize, millivolts);
        let inverted = [SENS_SAR1_DATA_INV, SENS_SAR2_DATA_INV][u];
        let raw = if inverted.on(control) { raw } else { 4095 - raw };
        self.data[u] = raw >> (3 - width);
        // Power-up waits, sampling and one clock for each bit. All run from the 8 MHz oscillator.
        let wait = self.r[SENS_SAR_MEAS_WAIT1_REG];
        let bits = SENS_SAR1_SAMPLE_CYCLE.get(control) as u64 + 10 + width as u64;
        let clocks = (wait & 0xffff) as u64 + (wait >> 16) as u64 + bits * SENS_SAR1_CLK_DIV.get(control).max(1) as u64;
        self.done[u] = s.now + periods(clocks, s.hz.rc_fast);
    }

    // Touch sensor

    fn touch_start(&mut self, s: &mut Sys) {
        let control = self.r[SENS_SAR_TOUCH_CTRL1_REG];
        let pads = SENS_TOUCH_PAD_WORKEN
            .get(self.r[SENS_SAR_TOUCH_ENABLE_REG])
            .count_ones() as u64;
        let each = (SENS_TOUCH_MEAS_DELAY.get(control) + SENS_TOUCH_XPD_WAIT.get(control)) as u64;
        s.after(Source::Touch, periods(each * pads.max(1), s.hz.rc_fast));
        self.measured = false;
    }

    /// The deadline: a round over all pads is finished, or the pause after it is over. True if a
    /// pad raised the interrupt. `rtc_io`: the registers of RTC_IO.
    pub fn fire(&mut self, s: &mut Sys, rtc_io: &Regs) -> bool {
        if self.repeats && self.measured {
            self.touch_start(s);
            return false;
        }
        let config = rtc_io[RTC_IO_TOUCH_CFG_REG];
        let attenuation = [1.5, 1.0, 0.5, 0.0][RTC_IO_TOUCH_DRANGE.get(config) as usize];
        let high = 2.4 + 0.1 * RTC_IO_TOUCH_DREFH.get(config) as f64 - attenuation;
        let swing = high - (0.5 + 0.1 * RTC_IO_TOUCH_DREFL.get(config) as f64);
        let control = self.r[SENS_SAR_TOUCH_CTRL1_REG];
        let time = SENS_TOUCH_MEAS_DELAY.get(control) as f64 / s.hz.rc_fast as f64;
        let on = self.r[SENS_SAR_TOUCH_ENABLE_REG];
        let below = !SENS_TOUCH_OUT_SEL.on(control);
        let mut hit = 0;
        for i in (0..10).filter(|i| SENS_TOUCH_PAD_WORKEN.get(on) >> i & 1 != 0) {
            // Register order; pads 8 and 9 are crossed.
            let pad = if i >= 8 { 17 - i } else { i };
            let slope = RTC_IO_TOUCH_PAD0_DAC.get(rtc_io[RTC_IO_TOUCH_PAD0_REG + 4 * pad as u32]) as f64;
            let hz = slope * SLOPE / (2.0 * self.farads[pad] * swing.max(0.05));
            self.counts[i] = (time * hz).min(65535.0) as u16;
            let shift = if i & 1 == 0 { 16 } else { 0 };
            let limit = (self.r[SENS_SAR_TOUCH_THRES1_REG + 4 * (i as u32 / 2)] >> shift) as u16;
            if limit != 0 && (self.counts[i] < limit) == below {
                hit |= 1 << i;
            }
        }
        self.measured = true;
        self.hit |= hit;
        if self.repeats {
            let pause = SENS_TOUCH_SLEEP_CYCLES.get(self.r[SENS_SAR_TOUCH_CTRL2_REG]) as u64;
            s.after(Source::Touch, periods(pause.max(1), s.hz.slow));
        }
        let (one, two) = (hit & SENS_TOUCH_PAD_OUTEN1.get(on), hit & SENS_TOUCH_PAD_OUTEN2.get(on));
        one != 0 && (SENS_TOUCH_OUT_1EN.on(control) || two != 0)
    }

    /// `on`: the timer in RTC_CNTL that repeats the measurement. It counts while the sensor is not
    /// left to the program; programs set the two bits in either order.
    pub fn touch_timer(&mut self, s: &mut Sys, on: bool) {
        let by_program = SENS_TOUCH_START_FORCE.on(self.r[SENS_SAR_TOUCH_CTRL2_REG]);
        let on = on && !by_program;
        if on != std::mem::replace(&mut self.repeats, on) {
            s.cancel(Source::Touch);
            if on {
                self.touch_start(s);
            }
        }
    }

    pub fn touch_channel(pad: usize) -> Option<usize> {
        TOUCH.iter().position(|&p| p == pad)
    }

    // DAC

    /// RTC_IO was written: look whether a DAC has something new to say.
    pub fn dac(&mut self, s: &Sys, rtc_io: &Regs, supply: f64) {
        self.supply = supply;
        for (i, pad) in DAC.into_iter().enumerate() {
            let c = rtc_io[[RTC_IO_PAD_DAC1_REG, RTC_IO_PAD_DAC2_REG][i]];
            let powered = RTC_IO_PDAC1_DAC_XPD_FORCE.on(c) && RTC_IO_PDAC1_XPD_DAC.on(c);
            let new = powered.then(|| RTC_IO_PDAC1_DAC.get(c) as u8);
            if new != self.dac[i] {
                self.dac[i] = new;
                let volts = new.map(|n| supply * n as f64 / 255.0);
                self.outputs.push((s.now, pad, volts));
            }
        }
    }

    /// What the cosine generator puts on `pad` now, if it drives it. One generator serves both
    /// converters; `dac_ll_cw_set_freq` gives its step, a 65536th of a turn each RC_FAST cycle.
    fn wave(&self, s: &Sys, pad: usize) -> Option<f64> {
        let i = DAC.into_iter().position(|p| p == pad)?;
        let (one, two) = (self.r[SENS_SAR_DAC_CTRL1_REG], self.r[SENS_SAR_DAC_CTRL2_REG]);
        let on = [SENS_DAC_CW_EN1, SENS_DAC_CW_EN2][i].on(two) && SENS_SW_TONE_EN.on(one);
        if !on || self.dac[i].is_none() {
            return None;
        }
        let cycles = ticks(s.now, s.hz.rc_fast);
        let turn = (cycles.wrapping_mul(SENS_SW_FSTEP.get(one) as u64) % 65536) as f64 / 65536.0;
        // A signed wave: attenuated in steps of two, then shifted by the offset, then with bits
        // turned over; turning only the top one over (2) gives the cosine around half the supply.
        let amplitude = 127.0 / f64::from(1 << [SENS_DAC_SCALE1, SENS_DAC_SCALE2][i].get(two));
        let offset = [SENS_DAC_DC1, SENS_DAC_DC2][i].get(two) as u8 as i8;
        let wave = (amplitude * (turn * std::f64::consts::TAU).cos()).round() + offset as f64;
        let turned = [0, 0xff, 0x80, 0x7f][[SENS_DAC_INV1, SENS_DAC_INV2][i].get(two) as usize];
        let code = wave.clamp(-128.0, 127.0) as i8 as u8 ^ turned;
        Some(self.supply * code as f64 / 255.0)
    }

    // Registers, from 0x800 of the RTC block on

    pub fn read(&self, s: &Sys, off: u32) -> u32 {
        match off {
            SENS_SAR_MEAS_START1_REG | SENS_SAR_MEAS_START2_REG => {
                let u = (off == SENS_SAR_MEAS_START2_REG) as usize;
                let done = s.now >= self.done[u];
                self.r[off] & 0xfffe_0000 | (done as u32) << 16 | if done { self.data[u] } else { 0 }
            }
            SENS_SAR_TOUCH_OUT1_REG..=SENS_SAR_TOUCH_OUT5_REG => {
                let i = (off - SENS_SAR_TOUCH_OUT1_REG) as usize / 2;
                (self.counts[i] as u32) << 16 | self.counts[i + 1] as u32
            }
            SENS_SAR_TOUCH_CTRL2_REG => self.r[off] & !0x7ff | self.hit | (self.measured as u32) << 10,
            0..0x100 => self.r[off],
            _ => 0,
        }
    }

    /// `volts`: what is on a pad, for a conversion.
    pub fn write(&mut self, s: &mut Sys, volts: &dyn Fn(usize) -> f64, off: u32, v: u32) {
        if off >= 0x100 {
            return;
        }
        let old = self.r.store(off, v);
        match off {
            SENS_SAR_MEAS_START1_REG | SENS_SAR_MEAS_START2_REG => {
                let start = SENS_MEAS1_START_SAR;
                if start.on(v) && !start.on(old) && SENS_MEAS1_START_FORCE.on(v) {
                    self.start_conversion(s, volts, (off == SENS_SAR_MEAS_START2_REG) as usize);
                }
            }
            SENS_SAR_TOUCH_CTRL2_REG => {
                if SENS_TOUCH_MEAS_EN_CLR.on(v) {
                    self.hit = 0;
                    self.r.set(off, SENS_TOUCH_MEAS_EN_CLR, 0);
                }
                if SENS_TOUCH_START_FORCE.on(v) && SENS_TOUCH_START_EN.on(v) && !SENS_TOUCH_START_EN.on(old) {
                    self.touch_start(s);
                }
            }
            SENS_SAR_DAC_CTRL1_REG | SENS_SAR_DAC_CTRL2_REG if v != old => {
                let channels = SENS_DAC_CW_EN1.mask() | SENS_DAC_CW_EN2.mask();
                if self.r[SENS_SAR_DAC_CTRL2_REG] & channels != 0 && SENS_SW_TONE_EN.on(self.r[SENS_SAR_DAC_CTRL1_REG])
                {
                    s.find(Severity::Note, "dac-cosine", 0, || {
                        "the DAC's cosine wave is worked out where the converter reads the pad; the board sees the last \
                         value written".into()
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::Table;
    use crate::sys::Model;

    fn sys() -> Sys {
        let mut s = Sys::new(Model::C3);
        s.table = Table::esp32();
        s.hz.rc_fast = 8_000_000;
        s
    }

    #[test]
    fn readings_rise_with_the_voltage() {
        for u in 0..2 {
            for a in 0..4 {
                let v: Vec<u32> = (0..34).map(|i| convert(u, a, i as f64 * 100.0)).collect();
                assert!(v.is_sorted(), "{v:?}");
                assert_eq!((v[0], v[33]), (0, 4095));
            }
        }
        // 1.65 V at 11 dB, by the vendor's formula for a 1.1 V reference.
        assert_eq!(convert(0, 3, 1650.0), 1871);
    }

    /// The sequence of `adc_oneshot_read`: width, attenuation, inversion, pad, start, done.
    #[test]
    fn a_conversion_reads_the_pad() {
        let mut s = sys();
        let mut sens = Sens::new(&s);
        // Channel 6 of unit 1 is GPIO34.
        let volts = |pad: usize| if pad == 34 { 1.65 } else { 0.0 };
        sens.write(&mut s, &volts, SENS_SAR_START_FORCE_REG, 3);
        sens.write(&mut s, &volts, SENS_SAR_ATTEN1_REG, 3 << 12);
        let control = SENS_SAR1_DATA_INV.mask() | SENS_SAR1_CLK_DIV.put(2) | SENS_SAR1_SAMPLE_CYCLE.put(9);
        sens.write(&mut s, &volts, SENS_SAR_READ_CTRL_REG, control);
        let pad = SENS_SAR1_EN_PAD.put(1 << 6) | SENS_MEAS1_START_FORCE.mask();
        sens.write(&mut s, &volts, SENS_SAR_MEAS_START1_REG, pad);
        sens.write(
            &mut s,
            &volts,
            SENS_SAR_MEAS_START1_REG,
            pad | SENS_MEAS1_START_SAR.mask(),
        );
        let read = |sens: &Sens, s: &Sys| sens.read(s, SENS_SAR_MEAS_START1_REG);
        assert_eq!(read(&sens, &s) >> 16 & 1, 0);
        s.now += 1_000_000_000;
        assert_eq!(read(&sens, &s) & 0x1ffff, 1 << 16 | 1871);
    }

    #[test]
    fn a_finger_lowers_the_count_and_is_reported() {
        let mut s = sys();
        let mut sens = Sens::new(&s);
        let mut io = Regs::new(s.table, "RTCIO", 0x100);
        let none = |_: usize| 0.0;
        // `touch_pad_init` and `touch_pad_set_voltage`: 2.7 V, 0.5 V, 1 V of attenuation, slope 7.
        io[RTC_IO_TOUCH_CFG_REG] = RTC_IO_TOUCH_DREFH.put(3) | RTC_IO_TOUCH_DRANGE.put(1);
        // T9 is GPIO32: pad register 9 by the pins, place 8 in the sensor's registers.
        assert_eq!(Sens::touch_channel(32), Some(9));
        io[RTC_IO_TOUCH_PAD0_REG + 4 * 9] = RTC_IO_TOUCH_PAD0_DAC.put(7);
        sens.write(
            &mut s,
            &none,
            SENS_SAR_TOUCH_CTRL1_REG,
            SENS_TOUCH_MEAS_DELAY.put(0x7fff) | SENS_TOUCH_OUT_1EN.mask(),
        );
        let enable = SENS_TOUCH_PAD_WORKEN.put(1 << 8) | SENS_TOUCH_PAD_OUTEN1.put(1 << 8);
        sens.write(&mut s, &none, SENS_SAR_TOUCH_ENABLE_REG, enable);
        sens.write(&mut s, &none, SENS_SAR_TOUCH_THRES1_REG + 16, 600 << 16);
        for (farads, touched) in [(10e-12, false), (30e-12, true)] {
            sens.farads[9] = farads;
            // `touch_pad_sw_start`, then the done bit.
            let force = SENS_TOUCH_START_FORCE.mask();
            sens.write(&mut s, &none, SENS_SAR_TOUCH_CTRL2_REG, force);
            sens.write(
                &mut s,
                &none,
                SENS_SAR_TOUCH_CTRL2_REG,
                force | SENS_TOUCH_START_EN.mask(),
            );
            assert_eq!(sens.read(&s, SENS_SAR_TOUCH_CTRL2_REG) & 1 << 10, 0);
            let (source, at) = s.due(u64::MAX - 1).expect("a round");
            assert_eq!(source, Source::Touch);
            s.now = at;
            assert_eq!(sens.fire(&mut s, &io), touched);
            assert_ne!(sens.read(&s, SENS_SAR_TOUCH_CTRL2_REG) & 1 << 10, 0);
            let count = sens.read(&s, SENS_SAR_TOUCH_OUT5_REG) >> 16;
            // ESP-IDF's documentation shows about 1000 for a bare pad.
            match touched {
                false => assert!((900..1200).contains(&count), "{count}"),
                true => assert!(count < 600, "{count}"),
            }
        }
    }

    #[test]
    fn the_dac_drives_its_pad() {
        let s = sys();
        let mut sens = Sens::new(&s);
        let mut io = Regs::new(s.table, "RTCIO", 0x100);
        // `dac_ll`: power forced on, then the value.
        let on = RTC_IO_PDAC1_DAC_XPD_FORCE.mask() | RTC_IO_PDAC1_XPD_DAC.mask();
        io[RTC_IO_PAD_DAC2_REG] = on | RTC_IO_PDAC1_DAC.put(128);
        sens.dac(&s, &io, 3.3);
        sens.dac(&s, &io, 3.3);
        io[RTC_IO_PAD_DAC2_REG] = 0;
        sens.dac(&s, &io, 3.3);
        assert_eq!(sens.outputs, [(0, 26, Some(3.3 * 128.0 / 255.0)), (0, 26, None)]);
    }
}
