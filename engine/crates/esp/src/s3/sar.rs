//! The two SAR ADCs. Single conversions go through the RTC controller in SENS,
//! timed ones with DMA through the digital controller in APB_SARADC, which
//! only serves ADC1 (`soc_caps.h`).

use crate::gdma::{Gdma, Peripheral};
use crate::misc::{Analog, SAR_ADC};
use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::s3::*;
use crate::sys::{periods, Source, Sys};
use silicon::chip::Severity;
use silicon::mem::Mem;
use silicon::time::{Ps, NEVER};

/// Channel 0 of each unit; the others follow in order (data sheet table 2-8,
/// `adc_periph.c`).
const FIRST: [usize; 2] = [1, 11];
const CHANNELS: usize = 10;

/// What a converter reads at 850 mV, for each attenuation. The fuses hold
/// differences to these base values (`esp_efuse_rtc_calib.c`), and this chip
/// has zeros in them. That puts the ends of the ranges at 1.09, 1.45, 2.05 and
/// 3.87 V; ESP-IDF names 1.1, 1.5, 2.2 and 3.9 V.
const CALIBRATED_AT: f64 = 850.0;
const READINGS: [[u32; 4]; 2] = [[3200, 2400, 1700, 900], [3240, 2410, 1720, 915]];
/// Offset trim of the comparator that goes with it.
const TRIM: [[i32; 4]; 2] = [[1850, 1940, 1940, 2010], [2020, 2020, 2020, 2020]];

/// Second step of the calibration (`curve_fitting_coefficients.c` of the S3).
const BEND: [[&[f64]; 4]; 2] = [
    [
        &[-2.7856531419538344, -5.0871540569528e-3, 9.798249589e-6],
        &[-2.9831022915028695, -4.9393185868806e-3, 1.01379430548e-5],
        &[-2.3285545746296417, -1.47640181047414e-2, 2.08385525314e-5],
        &[
            -0.644403418269478,
            -6.44334888647536e-2,
            1.297891447611e-4,
            -7.0769718e-8,
            1.3515e-11,
        ],
    ],
    [
        &[-2.5668651654328927, 1.353548869615e-4, 3.6615265189e-6],
        &[-2.3690184690298404, -6.6319894226185e-3, 1.18964995959e-5],
        &[-0.9452499397020617, -2.00996773954387e-2, 2.59011467956e-5],
        &[
            1.2247719764336924,
            -7.55717904943462e-2,
            1.478791187119e-4,
            -7.9672528e-8,
            1.5038e-11,
        ],
    ],
];

/// The 12-bit reading for a voltage at the pad: the inverse of the vendor's
/// calibration.
fn convert(unit: usize, attenuation: usize, millivolts: f64) -> f64 {
    let slope = CALIBRATED_AT / READINGS[unit][attenuation] as f64;
    let seen = |raw: f64| {
        let v = raw * slope;
        v - BEND[unit][attenuation].iter().rev().fold(0.0, |a, k| a * v + k)
    };
    let (mut low, mut high) = (0.0, 4096.0);
    for _ in 0..20 {
        let mid = (low + high) / 2.0;
        if seen(mid) < millivolts {
            low = mid
        } else {
            high = mid
        }
    }
    low
}

const DONE1: u32 = 1 << 31;

pub struct Sar {
    /// SENS from its start, and APB_SARADC.
    sens: Regs,
    apb: Regs,
    raw: u32,
    /// End of the running single conversion of each unit, or `NEVER`.
    busy: [Ps; 2],
    done: [bool; 2],
    data: [u32; 2],
    /// Next sample of the digital controller.
    next: Ps,
    last: u32,
    slot: u32,
    count: u32,
    avg: [Option<f64>; 2],
}

impl Sar {
    pub fn new(s: &Sys) -> Sar {
        Sar {
            sens: Regs::new(s.table, "SENS", 0x200),
            apb: Regs::new(s.table, "APB_SARADC", 0x400),
            raw: 0,
            busy: [NEVER; 2],
            done: [false; 2],
            data: [0; 2],
            next: NEVER,
            last: 0,
            slot: 0,
            count: 0,
            avg: [None; 2],
        }
    }
    pub fn reset(&mut self, s: &mut Sys) {
        *self = Sar::new(s);
        s.cancel(Source::Adc);
        s.set_irq(ETS_APB_ADC_INTR_SOURCE, false);
    }
    /// The reset bit of the digital controller leaves SENS alone.
    pub fn reset_digital(&mut self, s: &mut Sys) {
        let new = Sar::new(s);
        (
            self.apb, self.raw, self.next, self.last, self.slot, self.count, self.avg,
        ) = (new.apb, 0, NEVER, 0, 0, 0, [None; 2]);
        self.settle(s);
    }

    /// Which registers of SENS belong here.
    pub fn owns(offset: u32) -> bool {
        matches!(
            offset,
            SENS_SAR_READER1_CTRL_REG
                ..=SENS_SAR_ATTEN2_REG
                    | SENS_SAR_SLAVE_ADDR1_REG
                    | SENS_SAR_PERI_CLK_GATE_CONF_REG
                    | SENS_SAR_PERI_RESET_CONF_REG
        )
    }

    fn channel(&self, unit: usize) -> usize {
        let c = self.sens[if unit == 0 {
            SENS_SAR_MEAS1_CTRL2_REG
        } else {
            SENS_SAR_MEAS2_CTRL2_REG
        }];
        SENS_SAR1_EN_PAD.get(c).trailing_zeros() as usize
    }

    /// Pattern entry `slot`: attenuation from bit 0, channel from bit 2; four
    /// to a register, the first one on top.
    fn entry(&self, slot: u32) -> (usize, usize) {
        let e = self.apb[APB_SARADC_SAR1_PATT_TAB1_REG + 4 * (slot / 4)] >> (18 - 6 * (slot % 4)) & 0x3f;
        ((e & 3) as usize, (e >> 2) as usize)
    }

    fn sample(&self, pins: &Pins, analog: &Analog, unit: usize, channel: usize, attenuation: usize) -> u32 {
        if channel >= CHANNELS {
            return 0;
        }
        let base = 3 * unit as u8;
        let grounded = analog.get(SAR_ADC, 7) >> (5 + 2 * unit) & 1 != 0;
        let code = ((analog.get(SAR_ADC, base + 1) & 15) as i32) << 8 | analog.get(SAR_ADC, base) as i32;
        let shift = if code == 0 { 0 } else { TRIM[unit][attenuation] - code };
        let millivolts = if grounded {
            0.0
        } else {
            pins.volts(FIRST[unit] + channel) * 1000.0
        };
        (convert(unit, attenuation, millivolts).round() as i32 + shift).clamp(0, 4095) as u32
    }

    // Times

    /// One conversion of the RTC controller. The manual gives no number of
    /// clocks: a sample and twelve bits is the least it takes.
    fn single(&self, s: &Sys, unit: usize) -> Ps {
        let c = self.sens[if unit == 0 {
            SENS_SAR_READER1_CTRL_REG
        } else {
            SENS_SAR_READER2_CTRL_REG
        }];
        periods(13 * SENS_SAR1_CLK_DIV.get(c).max(1) as u64, s.hz.rc_fast)
    }
    fn interval(&self, s: &Sys) -> Ps {
        let c = self.apb[APB_SARADC_APB_ADC_CLKM_CONF_REG];
        let hz = if APB_SARADC_CLK_SEL.get(c) == 2 {
            s.hz.apb
        } else {
            240_000_000
        };
        let (num, a, b) = (
            APB_SARADC_CLKM_DIV_NUM.get(c) as u64 + 1,
            APB_SARADC_CLKM_DIV_A.get(c) as u64,
            APB_SARADC_CLKM_DIV_B.get(c) as u64,
        );
        // As on the C3, the timer runs at half the converter clock.
        let n = 2 * APB_SARADC_TIMER_TARGET.get(self.apb[APB_SARADC_CTRL2_REG]).max(1) as u64;
        // A over B is the fraction (`adc_hal.c`).
        if b == 0 {
            periods(n * num, hz)
        } else {
            periods(n * (num * b + a), hz * b)
        }
    }

    fn settle(&self, s: &mut Sys) {
        s.set_irq(
            ETS_APB_ADC_INTR_SOURCE,
            self.raw & self.apb[APB_SARADC_INT_ENA_REG] != 0,
        );
        match self.busy[0].min(self.busy[1]).min(self.next) {
            NEVER => s.cancel(Source::Adc),
            t => s.at(Source::Adc, t.max(s.now)),
        }
    }

    pub fn fire(&mut self, s: &mut Sys, mem: &mut Mem, dma: &mut Gdma, pins: &Pins, analog: &Analog) {
        for unit in 0..2 {
            if self.busy[unit] <= s.now {
                (self.busy[unit], self.done[unit]) = (NEVER, true);
                let channel = self.channel(unit);
                let attenuation = self.sens[if unit == 0 {
                    SENS_SAR_ATTEN1_REG
                } else {
                    SENS_SAR_ATTEN2_REG
                }] >> (2 * channel.min(15))
                    & 3;
                let v = self.sample(pins, analog, unit, channel, attenuation as usize);
                let inverted = if unit == 0 {
                    SENS_SAR1_DATA_INV.on(self.sens[SENS_SAR_READER1_CTRL_REG])
                } else {
                    SENS_SAR2_DATA_INV.on(self.sens[SENS_SAR_READER2_CTRL_REG])
                };
                self.data[unit] = if inverted { 4095 - v } else { v };
            }
        }
        if self.next <= s.now {
            let len = APB_SARADC_SAR1_PATT_LEN.get(self.apb[APB_SARADC_CTRL_REG]) + 1;
            let slot = self.slot % len;
            self.slot = (slot + 1) % len;
            let (attenuation, channel) = self.entry(slot);
            let v = self.sample(pins, analog, 0, channel, attenuation);
            let v = self.watch(channel, v);
            self.last = v;
            self.raw |= DONE1;
            let c = self.apb[APB_SARADC_DMA_CONF_REG];
            if APB_SARADC_APB_ADC_TRANS.on(c) {
                self.count += 1;
                let eof = self.count >= APB_SARADC_APB_ADC_EOF_NUM.get(c).max(1);
                if eof {
                    self.count = 0;
                }
                dma.give(
                    s,
                    mem,
                    Peripheral::Adc,
                    &(v | (channel as u32) << 13).to_le_bytes(),
                    eof,
                );
            }
            self.next += self.interval(s);
        }
        self.settle(s);
    }

    /// Filters and window comparators of the digital controller. A filter
    /// counts units from one (`adc_ll_digi_filter_set_factor`), a comparator
    /// from zero (`adc_ll_digi_monitor_set_thres`).
    fn watch(&mut self, channel: usize, v: u32) -> u32 {
        let channel = channel as u32 & 7;
        let (f0, f1) = (
            self.apb[APB_SARADC_FILTER_CTRL0_REG],
            self.apb[APB_SARADC_FILTER_CTRL1_REG],
        );
        let mut out = v;
        for i in 0..2 {
            let k = f1 >> (29 - 3 * i) & 7;
            if k != 0 && f0 >> (19 - 5 * i) & 31 == 8 | channel {
                let a = self.avg[i as usize].get_or_insert(v as f64);
                *a += (v as f64 - *a) / (1u32 << k) as f64;
                out = *a as u32;
            }
        }
        for i in 0..2u32 {
            let t = self.apb[APB_SARADC_THRES0_CTRL_REG + 4 * i];
            if self.apb[APB_SARADC_THRES_CTRL_REG] >> (31 - i) & 1 != 0 && t & 31 == channel {
                if out > t >> 5 & 0x1fff {
                    self.raw |= 1 << (29 - i);
                }
                if out < t >> 18 & 0x1fff {
                    self.raw |= 1 << (27 - i);
                }
            }
        }
        out
    }

    // Registers

    pub fn sens_read(&self, offset: u32) -> u32 {
        match offset {
            SENS_SAR_MEAS1_CTRL2_REG | SENS_SAR_MEAS2_CTRL2_REG => {
                let unit = (offset == SENS_SAR_MEAS2_CTRL2_REG) as usize;
                self.sens[offset] & 0xfffe_0000 | (self.done[unit] as u32) << 16 | self.data[unit]
            }
            _ => self.sens[offset],
        }
    }
    pub fn sens_write(&mut self, s: &mut Sys, offset: u32, v: u32) {
        let old = self.sens.store(offset, v);
        let start = SENS_MEAS1_START_SAR;
        if matches!(offset, SENS_SAR_MEAS1_CTRL2_REG | SENS_SAR_MEAS2_CTRL2_REG)
            && start.on(v)
            && !start.on(old)
            && SENS_MEAS1_START_FORCE.on(v)
        {
            let unit = (offset == SENS_SAR_MEAS2_CTRL2_REG) as usize;
            if unit == 0 && SENS_SAR1_DIG_FORCE.on(self.sens[SENS_SAR_MEAS1_MUX_REG]) {
                s.find(Severity::Warning, "adc-wrong-controller", 0, || {
                    "a single conversion of ADC1 was started while the digital controller owns it: it never ends".into()
                });
                self.done[unit] = false;
            } else {
                (self.busy[unit], self.done[unit]) = (s.now + self.single(s, unit), false);
            }
        }
        self.settle(s);
    }

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            APB_SARADC_APB_SARADC1_DATA_STATUS_REG => self.last,
            APB_SARADC_INT_RAW_REG => self.raw,
            APB_SARADC_INT_ST_REG => self.raw & self.apb[APB_SARADC_INT_ENA_REG],
            _ => self.apb[offset & 0x3fc],
        }
    }
    pub fn write(&mut self, s: &mut Sys, offset: u32, v: u32) {
        let old = self.apb.store(offset & 0x3fc, v);
        match offset {
            APB_SARADC_CTRL_REG if APB_SARADC_SAR1_PATT_P_CLEAR.on(v) => self.slot = 0,
            APB_SARADC_CTRL2_REG if APB_SARADC_TIMER_EN.on(v) != APB_SARADC_TIMER_EN.on(old) => {
                self.next = NEVER;
                if APB_SARADC_TIMER_EN.on(v) {
                    let c = self.apb[APB_SARADC_CTRL_REG];
                    let both = APB_SARADC_WORK_MODE.get(c) != 0 || APB_SARADC_SAR_SEL.on(c);
                    // The boot loader runs both units to gather noise and
                    // never looks at the samples.
                    if both && APB_SARADC_APB_ADC_TRANS.on(self.apb[APB_SARADC_DMA_CONF_REG]) {
                        s.find(Severity::Note, "unmodelled-adc2", 0, || "continuous conversion of ADC2, which ESP-IDF does not support on this chip, is not modelled: only ADC1 delivers samples".into());
                    }
                    self.next = s.now + self.interval(s);
                }
            }
            APB_SARADC_FILTER_CTRL0_REG if APB_SARADC_FILTER_RESET.on(v) => self.avg = [None; 2],
            APB_SARADC_INT_CLR_REG => self.raw &= !v,
            APB_SARADC_DMA_CONF_REG if APB_SARADC_APB_ADC_RESET_FSM.on(v) => (self.slot, self.count) = (0, 0),
            _ => {}
        }
        self.settle(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cali_raw_to_voltage` of `adc_cali_curve_fitting.c`, in its integers.
    fn vendor(unit: usize, attenuation: usize, raw: u64) -> i64 {
        let v = raw * (65536 * 850 / READINGS[unit][attenuation] as u64) / 65536;
        let err: i64 = BEND[unit][attenuation]
            .iter()
            .enumerate()
            .map(|(i, k)| (k.abs() * (v as f64).powi(i as i32)) as i64 * k.signum() as i64)
            .sum();
        v as i64 - err
    }

    #[test]
    fn calibrated_readings_return_the_voltage() {
        // Ranges with good accuracy, from `adc_oneshot_ll_set_atten`.
        for unit in 0..2 {
            for (attenuation, top) in [950, 1250, 1750, 2450].into_iter().enumerate() {
                for millivolts in (100..=top).step_by(50) {
                    let got = vendor(
                        unit,
                        attenuation,
                        convert(unit, attenuation, millivolts as f64).round() as u64,
                    );
                    assert!(
                        (got - millivolts).abs() <= 4,
                        "ADC{} {attenuation} {millivolts} mV reads {got}",
                        unit + 1
                    );
                }
            }
        }
    }
}
