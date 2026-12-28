//! SAR ADC with its one-shot and timer-driven (digital) controllers, the filters and window
//! comparators of the latter, and the temperature sensor.

use crate::misc::{Analog, INIT_FUSE, SAR_ADC};
use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::time::{Ps, NEVER};

/// Calibration point: input in millivolts and the raw 12-bit reading there, per attenuation.
/// The fuses hold the reading as an offset to a base value (`esp_efuse_rtc_calib.c`).
const C3_CALIBRATION: [(u32, u32); 4] = [(400, 2060), (550, 2060), (750, 2060), (1370, 2060)];
const C6_CALIBRATION: [(u32, u32); 4] = [(750, 2850), (1000, 2850), (1500, 2900), (2800, 2850)];

/// Second step of the factory calibration: the converter's own bend, as a polynomial of the
/// straight-line reading (`curve_fitting_coefficients.c`).
const C3_BEND: [&[f64]; 4] = [
    &[-0.225966470500043, -7.265418501948e-4, 1.09410402681e-5],
    &[0.4229623392600516, -7.31527490903e-5, 8.8166562521e-6],
    &[-1.017859239236435, -9.7159265299153e-3, 1.49794028038e-5],
    &[
        -1.4912262772850453,
        -2.28549975564099e-2,
        3.56391935717e-5,
        -1.79964582e-8,
        4.2046e-12,
    ],
];
const C6_BEND: [&[f64]; 4] = [
    &[-0.487166399931449, 6.436483033201e-4, 3.0410131806e-6],
    &[-0.8665498165817785, 1.5239070452946e-3, 1.3818878844e-6],
    &[-1.2277821756674387, 2.2275554717885e-3, 5.924302667e-7],
    &[-0.3801417550380255, -6.020352420772e-4, 1.2442478488e-6],
];

/// The 12-bit reading for `millivolts` at the pad: the inverse of what the vendor's calibration
/// does, so that calibrated firmware gets the voltage back.
fn convert(model: Model, attenuation: usize, millivolts: f64) -> f64 {
    let ((at, reading), bend) = match model {
        Model::C3 => (C3_CALIBRATION[attenuation], C3_BEND[attenuation]),
        Model::C6 => (C6_CALIBRATION[attenuation], C6_BEND[attenuation]),
        Model::S3 => unreachable!("the S3 has its own converters: `s3/sar.rs`"),
        Model::Esp32 => unreachable!("it has another converter"),
    };
    let slope = at as f64 / reading as f64;
    let seen = |raw: f64| {
        let line = raw * slope;
        line - bend.iter().rev().fold(0.0, |sum, k| sum * line + k)
    };
    let (mut low, mut high) = (0.0, 4096.0);
    for _ in 0..20 {
        let middle = (low + high) / 2.0;
        if seen(middle) < millivolts {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

// Registers, at the same places on both chips
const CTRL: u32 = 0x00;
const CTRL2: u32 = 0x04;
const FILTER_CTRL1: u32 = 0x08;
const FSM_WAIT: u32 = 0x0c;
const PATTERN_TABLE: u32 = 0x18;
const ONETIME: u32 = 0x20;
const FILTER_CTRL0: u32 = 0x28;
const DATA1: u32 = 0x2c;
const DATA2: u32 = 0x30;
const THRESHOLD0: u32 = 0x34;
const THRESHOLD_CTRL: u32 = 0x3c;
const INT_ENA: u32 = 0x40;
const INT_RAW: u32 = 0x44;
const INT_ST: u32 = 0x48;
const INT_CLR: u32 = 0x4c;
const DMA_CONF: u32 = 0x50;
const CLKM_CONF: u32 = 0x54;
const TEMPERATURE: u32 = 0x58;

// Interrupt bits, the same on both chips
const DONE1: u32 = 1 << 31;
const DONE2: u32 = 1 << 30;

/// Die temperature with little load in a 25 degree room. An estimate, not from a manual.
const DIE_CELSIUS: f64 = 32.0;

/// One result of the digital controller on its way to the DMA controller.
#[derive(Clone, Copy, Debug)]
pub struct DmaSample {
    /// Data in bits 0..12, channel from bit 13, unit in bit 16.
    pub word: u32,
    /// The frame length of the program is reached.
    pub end_of_frame: bool,
}

pub struct SarAdc {
    r: Regs,
    interrupt: u8,
    raw: u32,
    data: [u32; 2],
    /// One-shot conversion under way.
    single: Option<Ps>,
    /// Next sample of the timer-driven controller.
    next: Option<Ps>,
    slot: u32,
    count: u32,
    /// Running averages of the two filters.
    averages: [Option<f64>; 2],
}

impl SarAdc {
    pub fn new(s: &Sys) -> SarAdc {
        SarAdc {
            r: Regs::new(s.table, "APB_SARADC", 0x400),
            interrupt: s.of(c3::ETS_APB_ADC_INTR_SOURCE, c6::ETS_APB_ADC_INTR_SOURCE),
            raw: 0,
            data: [0; 2],
            single: None,
            next: None,
            slot: 0,
            count: 0,
            averages: [None; 2],
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = SarAdc::new(s);
        s.cancel(Source::Adc);
        s.set_irq(self.interrupt, false);
    }

    /// `n` periods of the converter clock: PCR divides it on the C6.
    fn clock(&self, s: &Sys, n: u64) -> Ps {
        if s.c6() {
            return periods(n, s.hz.adc);
        }
        let c = self.r[CLKM_CONF];
        let hz = if c >> 21 & 3 == 2 { s.hz.apb } else { s.hz.xtal };
        let whole = (c & 0xff) as u64 + 1;
        // IDF calls the numerator A and the denominator B.
        let (b, a) = ((c >> 8 & 0x3f) as u64, (c >> 14 & 0x3f) as u64);
        match b {
            0 => periods(n * whole, hz),
            _ => periods(n * (whole * b + a), hz * b),
        }
    }

    /// Power-up waits and one successive approximation. The manuals give no number of clocks;
    /// twelve bits plus one to sample is the least it takes.
    fn conversion(&self, s: &Sys) -> Ps {
        let (waits, ctrl) = (self.r[FSM_WAIT], self.r[CTRL]);
        let divider = (ctrl >> 7 & 0xff).max(1) as u64;
        self.clock(s, (waits & 0xff) as u64 + (waits >> 8 & 0xff) as u64 + 13 * divider)
    }

    /// The pad of a channel.
    fn pad(model: Model, unit: usize, channel: usize) -> Option<usize> {
        match (model, unit) {
            (Model::C3, 0) if channel < 5 => Some(channel),
            (Model::C3, 1) if channel == 0 => Some(5),
            (Model::C6, 0) if channel < 7 => Some(channel),
            _ => None,
        }
    }

    fn sample(&self, s: &Sys, p: &Pins, analog: &Analog, unit: usize, channel: usize, attenuation: usize) -> u32 {
        let Some(pad) = Self::pad(s.model, unit, channel) else {
            return 0;
        };
        let base = if unit == 0 { 0 } else { 3 };
        let grounded = analog.get(SAR_ADC, 7) >> (if unit == 0 { 5 } else { 7 }) & 1 != 0;
        let code = ((analog.get(SAR_ADC, base + 1) & 15) as i32) << 8 | analog.get(SAR_ADC, base) as i32;
        // The trim code cancels the comparator's offset. Without one the offset is taken as
        // cancelled.
        let ideal = INIT_FUSE as i32 + s.of(1000, 1600);
        let shift = if code == 0 { 0 } else { ideal - code };
        let millivolts = if grounded { 0.0 } else { p.volts(pad) * 1000.0 };
        (convert(s.model, attenuation, millivolts).round() as i32 + shift).clamp(0, 4095) as u32
    }

    fn update_interrupt(&self, s: &mut Sys) {
        s.set_irq(self.interrupt, self.raw & self.r[INT_ENA] != 0);
    }

    fn arm(&self, s: &mut Sys) {
        match (self.single, self.next) {
            (None, None) => s.cancel(Source::Adc),
            (single, next) => {
                let at = single.unwrap_or(NEVER).min(next.unwrap_or(NEVER));
                s.at(Source::Adc, at.max(s.now));
            }
        }
    }

    /// Time between two samples of the timer, which runs at half the converter clock.
    fn interval(&self, s: &Sys) -> Ps {
        self.clock(s, 2 * (self.r[CTRL2] >> 12 & 0xfff).max(1) as u64)
    }

    /// Filters and window comparators see every sample of the timer mode.
    fn watch(&mut self, unit: usize, channel: usize, value: u32) -> u32 {
        let id = ((unit as u32 + 1) << 3) | channel as u32;
        let (which, factors) = (self.r[FILTER_CTRL0], self.r[FILTER_CTRL1]);
        let mut out = value;
        for i in 0..2 {
            let factor = factors >> (29 - 3 * i) & 7;
            if factor != 0 && which >> (22 - 4 * i) & 15 == id {
                let n = (1u32 << factor) as f64;
                let average = self.averages[i as usize].get_or_insert(value as f64);
                *average += (value as f64 - *average) / n;
                out = *average as u32;
            }
        }
        let enabled = self.r[THRESHOLD_CTRL];
        for i in 0..2u32 {
            let window = self.r[THRESHOLD0 + 4 * i];
            if enabled >> (31 - i) & 1 != 0 && window & 15 == id {
                if out > window >> 5 & 0x1fff {
                    self.raw |= 1 << (29 - i);
                }
                if out < window >> 18 & 0x1fff {
                    self.raw |= 1 << (27 - i);
                }
            }
        }
        out
    }

    /// Does what is due, and returns the sample that the DMA controller has to take.
    pub fn fire(&mut self, s: &mut Sys, p: &Pins, analog: &Analog) -> Option<DmaSample> {
        let mut for_dma = None;
        if self.single.is_some_and(|t| t <= s.now) {
            self.single = None;
            let c = self.r[ONETIME];
            for unit in 0..2 {
                if c >> (31 - unit) & 1 != 0 {
                    let (channel, attenuation) = ((c >> 25 & 7) as usize, (c >> 23 & 3) as usize);
                    self.data[unit] = self.sample(s, p, analog, unit, channel, attenuation);
                    self.raw |= if unit == 0 { DONE1 } else { DONE2 };
                }
            }
        }
        if let Some(t) = self.next.filter(|t| *t <= s.now) {
            let length = (self.r[CTRL] >> 15 & 7) + 1;
            let slot = self.slot % length;
            self.slot = (slot + 1) % length;
            // Four entries of six bits per register, the first one on top: attenuation,
            // channel, unit from bit 0 up.
            let entry = self.r[PATTERN_TABLE + 4 * (slot / 4)] >> (18 - 6 * (slot % 4)) & 0x3f;
            let attenuation = (entry & 3) as usize;
            let (channel, unit) = ((entry >> 2 & 7) as usize, (entry >> 5) as usize);
            let value = self.sample(s, p, analog, unit, channel, attenuation);
            let value = self.watch(unit, channel, value);
            self.data[unit] = value;
            self.raw |= if unit == 0 { DONE1 } else { DONE2 };
            if self.r[DMA_CONF] >> 31 != 0 {
                self.count += 1;
                let end_of_frame = self.count >= (self.r[DMA_CONF] & 0xffff).max(1);
                if end_of_frame {
                    self.count = 0;
                }
                let word = value | (channel as u32) << 13 | (unit as u32) << 16;
                for_dma = Some(DmaSample { word, end_of_frame });
            }
            self.next = Some(t + self.interval(s));
        }
        self.update_interrupt(s);
        self.arm(s);
        for_dma
    }

    pub fn read(&self, analog: &Analog, offset: u32) -> u32 {
        match offset {
            DATA1 => self.data[0],
            DATA2 => self.data[1],
            INT_RAW => self.raw,
            INT_ST => self.raw & self.r[INT_ENA],
            TEMPERATURE => {
                // Celsius = 0.4386 raw - 27.88 offset - 20.52 (`temperature_sensor.c`); the DAC
                // code picks the offset.
                let step = match analog.get(SAR_ADC, 6) & 15 {
                    5 => -2.0,
                    7 => -1.0,
                    11 => 1.0,
                    10 => 2.0,
                    _ => 0.0,
                };
                let on = self.r[offset] >> 22 & 1 != 0;
                let reading = ((DIE_CELSIUS + 20.52 + 27.88 * step) / 0.4386).clamp(0.0, 255.0) as u32;
                self.r[offset] & !0xff | if on { reading } else { 0 }
            }
            _ => self.r[offset & 0x3fc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, offset: u32, value: u32) {
        match offset {
            CTRL2 => {
                let was = self.r[offset] >> 24 & 1;
                self.r.store(offset, value);
                if value >> 24 & 1 != was {
                    self.next = (was == 0).then(|| s.now + self.interval(s));
                }
            }
            CTRL => {
                self.r.store(offset, value);
                if value >> 23 & 1 != 0 {
                    self.slot = 0;
                }
            }
            ONETIME => {
                let was = self.r[offset] >> 29 & 1;
                self.r.store(offset, value);
                if value >> 29 & 1 != 0 && was == 0 && value >> 30 != 0 {
                    self.single = Some(s.now + self.conversion(s));
                }
            }
            FILTER_CTRL0 => {
                self.r.store(offset, value & 0x7fff_ffff);
                if value >> 31 != 0 {
                    self.averages = [None; 2];
                }
            }
            INT_CLR => self.raw &= !value,
            DMA_CONF => {
                self.r.store(offset, value & !(1 << 30));
                if value >> 30 & 1 != 0 {
                    (self.slot, self.count) = (0, 0);
                }
            }
            _ => {
                self.r.store(offset & 0x3fc, value);
            }
        }
        self.update_interrupt(s);
        self.arm(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cali_raw_to_voltage` of `adc_cali_curve_fitting.c`, in its integers.
    fn vendor(model: Model, attenuation: usize, raw: u64) -> i64 {
        let ((mv, reading), bend) = match model {
            Model::C3 => (C3_CALIBRATION[attenuation], C3_BEND[attenuation]),
            Model::C6 => (C6_CALIBRATION[attenuation], C6_BEND[attenuation]),
            Model::S3 => unreachable!("it has its own converters"),
            Model::Esp32 => unreachable!("it has another converter"),
        };
        let line = raw * (65536 * mv as u64 / reading as u64) / 65536;
        let term = |(i, k): (usize, &f64)| (k.abs() * (line as f64).powi(i as i32)) as i64 * k.signum() as i64;
        line as i64 - bend.iter().enumerate().map(term).sum::<i64>()
    }

    #[test]
    fn calibrated_readings_return_the_voltage() {
        // Effective ranges of the data sheets.
        let ranges = [
            (Model::C3, [750, 1050, 1300, 2500]),
            (Model::C6, [1000, 1300, 1900, 3300]),
        ];
        for (model, top) in ranges {
            for (attenuation, top) in top.into_iter().enumerate() {
                for mv in (0..=top).step_by(50) {
                    let raw = convert(model, attenuation, mv as f64).round() as u64;
                    let got = vendor(model, attenuation, raw);
                    assert!((got - mv).abs() <= 3, "{model:?} {attenuation} {mv} mV reads {got}");
                }
            }
        }
    }
}
