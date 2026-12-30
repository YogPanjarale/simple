//! ADC of F1 and F4: regular and injected groups, scan, continuous and
//! discontinuous modes, triggers from timers and pins, analog watchdog, DMA.
//! The channel voltage is taken when the conversion ends.
//!
//! F1 dual modes (RM0008 11.9): ADC2 is ADC1's slave. Both start together, or
//! ADC2 first and ADC1 7 or 14 ADC clocks later, or the injected groups take
//! turns. ADC2's results are the upper half of ADC1's data register.

use crate::bus::{cd, fld, Bus};
use crate::data::Data;
use crate::part::Kind;
use crate::regs::*;
use silicon::chip::Severity;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Trig {
    Cc(u8, u8),
    Trgo(u8),
    Exti(usize),
    Soft,
}
use Trig::*;

/// EXTSEL and JEXTSEL codes, from stm32f1xx_hal_adc_ex.h and
/// stm32f4xx_hal_adc(_ex).h.
const F1_REG: [Trig; 8] = [
    Cc(1, 1),
    Cc(1, 2),
    Cc(1, 3),
    Cc(2, 2),
    Trgo(3),
    Cc(4, 4),
    Exti(11),
    Soft,
];
const F1_INJ: [Trig; 8] = [Trgo(1), Cc(1, 4), Trgo(2), Cc(2, 1), Cc(3, 4), Trgo(4), Exti(15), Soft];
/// ADC3 of the bigger F1 parts listens to other timers.
const F1_REG3: [Trig; 8] = [
    Cc(3, 1),
    Cc(2, 3),
    Cc(1, 3),
    Cc(8, 1),
    Trgo(8),
    Cc(5, 1),
    Cc(5, 3),
    Soft,
];
const F1_INJ3: [Trig; 8] = [Trgo(1), Cc(1, 4), Cc(4, 3), Cc(8, 2), Cc(8, 4), Trgo(5), Cc(5, 4), Soft];
const F4_REG: [Trig; 16] = [
    Cc(1, 1),
    Cc(1, 2),
    Cc(1, 3),
    Cc(2, 2),
    Cc(2, 3),
    Cc(2, 4),
    Trgo(2),
    Cc(3, 1),
    Trgo(3),
    Cc(4, 4),
    Cc(5, 1),
    Cc(5, 2),
    Cc(5, 3),
    Cc(8, 1),
    Trgo(8),
    Exti(11),
];
const F4_INJ: [Trig; 16] = [
    Cc(1, 4),
    Trgo(1),
    Cc(2, 1),
    Trgo(2),
    Cc(3, 2),
    Cc(3, 4),
    Cc(4, 1),
    Cc(4, 2),
    Cc(4, 3),
    Trgo(4),
    Cc(5, 4),
    Trgo(5),
    Cc(8, 2),
    Cc(8, 3),
    Cc(8, 4),
    Exti(15),
];

pub struct Adc {
    pub n: u8,
    f4: bool,
    irq: Option<usize>,
    req: u128,

    sr: u32,
    cr1: u32,
    cr2: u32,
    smpr: [u32; 2],
    jofr: [u32; 4],
    htr: u32,
    ltr: u32,
    sqr: [u32; 3],
    jsqr: u32,
    jdr: [u32; 4],
    dr: u32,

    /// Conversion under way: injected?, position in its group.
    conv: Option<(bool, usize)>,
    /// A regular group was interrupted, or waits for the injected one.
    resume: Option<usize>,
    /// Next position of a discontinuous group.
    disc: [usize; 2],
    ready_at: u64,
    cal_until: u64,
    rstcal_until: u64,
    /// F4 without DDS: requests stop after the DMA's last transfer.
    dma_over: bool,
    /// Start of the conversion under way, waiting included.
    began: u64,
    /// F1 dual mode, alternate trigger: ADC2's turn.
    turn: bool,
    /// AFIO routes TIM8 in place of EXTI 15 and 11: injected, regular.
    tim8: (bool, bool),
}

#[derive(Default)]
pub struct AdcCommon {
    ccr: u32,
}

impl Adc {
    pub fn new(n: u8, d: &Data) -> Adc {
        Adc {
            n,
            f4: d.irq("ADC").is_some(),
            irq: d.irq("ADC").or(d.irq(if n == 3 { "ADC3" } else { "ADC1_2" })),
            req: d.req(&format!("ADC{n}")),
            sr: 0,
            cr1: 0,
            cr2: 0,
            smpr: [0; 2],
            jofr: [0; 4],
            htr: 0xfff,
            ltr: 0,
            sqr: [0; 3],
            jsqr: 0,
            jdr: [0; 4],
            dr: 0,
            conv: None,
            resume: None,
            disc: [0; 2],
            ready_at: 0,
            cal_until: 0,
            rstcal_until: 0,
            dma_over: false,
            began: 0,
            turn: false,
            tim8: (false, false),
        }
    }
    fn on(&self) -> bool {
        self.cr2 & 1 != 0
    }
    fn trig(&self, inj: bool) -> Option<Trig> {
        let c = self.cr2;
        if self.f4 {
            let (en, sel) = if inj {
                (c >> 20 & 3, c >> 16 & 15)
            } else {
                (c >> 28 & 3, c >> 24 & 15)
            };
            (en != 0).then(|| if inj { F4_INJ } else { F4_REG }[sel as usize])
        } else {
            let (en, sel) = if inj {
                (c >> 15 & 1, c >> 12 & 7)
            } else {
                (c >> 20 & 1, c >> 17 & 7)
            };
            let t = match (self.n, inj) {
                (3, false) => F1_REG3,
                (3, true) => F1_INJ3,
                (_, false) => F1_REG,
                (_, true) => F1_INJ,
            };
            let t = match t[sel as usize] {
                Exti(15) if self.tim8.0 => Cc(8, 4),
                Exti(11) if self.tim8.1 => Trgo(8),
                t => t,
            };
            (en != 0).then_some(t)
        }
    }
    /// Conversions in the group. Without SCAN only the first is done.
    fn group(&self, inj: bool) -> usize {
        if self.cr1 & ADC_CR1_SCAN == 0 {
            return 1;
        }
        1 + if inj {
            self.jsqr >> 20 & 3
        } else {
            self.sqr[0] >> 20 & 15
        } as usize
    }
    fn channel(&self, inj: bool, k: usize) -> u32 {
        if inj {
            // The last JL + 1 fields of JSQR are used.
            let first = if self.cr1 & ADC_CR1_SCAN == 0 {
                3 - (self.jsqr >> 20 & 3) as usize
            } else {
                4 - self.group(true)
            };
            self.jsqr >> (5 * (first + k)) & 31
        } else {
            match k {
                0..=5 => self.sqr[2] >> (5 * k) & 31,
                6..=11 => self.sqr[1] >> (5 * (k - 6)) & 31,
                _ => self.sqr[0] >> (5 * (k - 12)) & 31,
            }
        }
    }
    /// Length of a conversion in half ADC clocks.
    fn length(&self, ch: u32) -> u64 {
        let s = if ch >= 10 {
            self.smpr[0] >> (3 * (ch - 10))
        } else {
            self.smpr[1] >> (3 * ch)
        } & 7;
        if self.f4 {
            // RM0090 13.13.4 and 13.7: sampling, then one clock per bit.
            2 * ([3, 15, 28, 56, 84, 112, 144, 480][s as usize] + self.bits() as u64)
        } else {
            // RM0008 11.12.4: 1.5 to 239.5 clocks, then 12.5.
            [3, 15, 27, 57, 83, 111, 143, 479][s as usize] + 25
        }
    }
    fn bits(&self) -> u32 {
        if self.f4 {
            12 - 2 * (self.cr1 >> 24 & 3)
        } else {
            12
        }
    }
}

impl Bus {
    pub fn adc_reset(&mut self, i: usize) {
        self.adc[i] = Adc {
            tim8: self.adc[i].tim8,
            ..Adc::new(self.adc[i].n, self.d)
        };
        self.disarm(cd::ADC + i);
        self.adc_flags(i);
    }

    /// AFIO_MAPR chose the triggers of ADC1 and ADC2 (parts with TIM8).
    pub fn adc_remap(&mut self, mapr: u32) {
        if self.part.f4() || self.d.base("TIM8").is_none() {
            return;
        }
        for a in self.adc.iter_mut().filter(|a| a.n <= 2) {
            let r = mapr >> (17 + 2 * (a.n - 1));
            a.tim8 = (r & 1 != 0, r & 2 != 0);
        }
        self.adc_retime();
    }

    fn adc_flags(&mut self, i: usize) {
        let a = &self.adc[i];
        let on = a.sr & ADC_SR_EOC != 0 && a.cr1 & ADC_CR1_EOCIE != 0
            || a.sr & ADC_SR_AWD != 0 && a.cr1 & ADC_CR1_AWDIE != 0
            || a.sr & ADC_SR_JEOC != 0 && a.cr1 & ADC_CR1_JEOCIE != 0
            || a.f4 && a.sr & ADC_SR_OVR != 0 && a.cr1 & ADC_CR1_OVRIE != 0;
        let n = a.n as u32;
        if let Some(v) = a.irq {
            self.set_irq_from(v, n, on);
        }
    }

    /// HCLK cycles per half ADC clock, times one.
    fn adc_half(&self) -> u64 {
        let p2 = self.rcc.pdiv[1] as u64;
        if self.part.f4() {
            p2 * (fld(self.adcc.ccr, ADC_CCR_ADCPRE) as u64 + 1)
        } else {
            p2 * self.adc_div() as u64 / 2
        }
    }
    /// Warn when the converters are clocked faster than they work.
    pub fn adc_clock(&mut self) {
        if !self.adc.iter().any(|a| a.on()) {
            return;
        }
        let (hz, max) = (self.clk.hz() / (2 * self.adc_half()).max(1), self.part.max_adc as u64);
        if hz > max {
            self.find(
                Severity::Error,
                "adc-clock",
                0,
                "datasheet, ADC characteristics",
                |_| {
                    format!(
                        "the ADC runs at {:.1} MHz, the limit is {:.0} MHz",
                        hz as f64 / 1e6,
                        max as f64 / 1e6
                    )
                },
            );
        }
    }

    // ---- triggers --------------------------------------------------------------

    fn adc_listens(&self, f: impl Fn(Trig) -> bool) -> bool {
        self.adc
            .iter()
            .any(|a| a.on() && [false, true].iter().any(|j| a.trig(*j).is_some_and(&f)))
    }
    /// Compare channels (bit 0 = CC1) of timer `n` that start a conversion.
    pub fn adc_wants_cc(&self, n: u8) -> u32 {
        (1..=4)
            .filter(|c| self.adc_listens(|t| t == Cc(n, *c)))
            .fold(0, |a, c| a | 1 << (c - 1))
    }
    pub fn adc_wants_trgo(&self, n: u8) -> bool {
        self.adc_listens(|t| t == Trgo(n))
    }
    pub fn adc_trgo(&mut self, n: u8) {
        self.adc_trigger(Trgo(n));
    }
    pub fn adc_cc(&mut self, n: u8, ch: u8) {
        self.adc_trigger(Cc(n, ch));
    }
    pub fn adc_exti(&mut self, line: usize) {
        if line == 11 || line == 15 {
            self.adc_trigger(Exti(line));
        }
    }
    fn adc_trigger(&mut self, t: Trig) {
        for i in 0..self.adc.len() {
            for inj in [true, false] {
                if self.adc[i].on() && self.adc[i].trig(inj) == Some(t) {
                    self.adc_start(i, inj);
                }
            }
        }
    }

    /// F1: DUALMOD of ADC1; 0 when every converter works for itself.
    fn adc_dual(&self) -> u32 {
        if self.part.f4() {
            0
        } else {
            self.adc
                .iter()
                .find(|a| a.n == 1)
                .map_or(0, |a| fld(a.cr1, ADC_CR1_DUALMOD))
        }
    }
    /// ADC clocks from ADC2's start to ADC1's in the interleaved modes.
    fn adc_apart(&self) -> u64 {
        match self.adc_dual() {
            3 | 7 => 7,
            4 | 8 => 14,
            _ => 0,
        }
    }

    /// A trigger or the program starts a group.
    fn adc_start(&mut self, i: usize, inj: bool) {
        let mode = self.adc_dual();
        let slave = self.adc.iter().position(|a| a.n == 2).filter(|_| {
            self.adc[i].n == 1
                && if inj {
                    matches!(mode, 1..=5 | 9)
                } else {
                    matches!(mode, 1..=4 | 6..=8)
                }
        });
        let Some(j) = slave else { return self.adc_go(i, inj) };
        if !self.adc[i].on() {
            return;
        }
        // The slave needs its trigger enabled, whichever is selected.
        if !self.adc[j].on() || self.adc[j].trig(inj).is_none() {
            self.find(
                Severity::Warning,
                "adc-slave-off",
                inj as u32,
                "RM0008 11.9: the external triggers must be enabled on both master and slave ADCs",
                |_| "ADC1 is in dual mode, but ADC2 is off or has no trigger enabled; ADC2 converts nothing".into(),
            );
        }
        if inj && matches!(mode, 2 | 9) {
            let second = self.adc[i].turn;
            self.adc[i].turn = !second;
            return self.adc_go(if second { j } else { i }, true);
        }
        if self.adc[j].trig(inj).is_some() {
            self.adc_go(j, inj);
        }
        self.adc_go(i, inj);
    }

    fn adc_go(&mut self, i: usize, inj: bool) {
        let a = &mut self.adc[i];
        if !a.on() || a.f4 && !inj && a.sr & ADC_SR_OVR != 0 {
            return;
        }
        let disc = a.cr1 & if inj { ADC_CR1_JDISCEN } else { ADC_CR1_DISCEN } != 0;
        let k = if disc { a.disc[inj as usize] } else { 0 };
        a.sr |= if inj { ADC_SR_JSTRT } else { ADC_SR_STRT };
        match a.conv {
            Some((true, _)) => {
                if !inj {
                    a.resume = Some(k);
                }
                return;
            }
            Some((false, at)) if inj => a.resume = Some(at),
            Some(_) => return,
            None => {}
        }
        let wait = if inj || self.adc[i].n != 1 {
            0
        } else {
            2 * self.adc_apart()
        };
        self.adc_begin(i, inj, k, wait);
    }

    /// Start one conversion after `wait` half ADC clocks.
    fn adc_begin(&mut self, i: usize, inj: bool, k: usize, wait: u64) {
        let half = self.adc_half();
        let a = &mut self.adc[i];
        a.conv = Some((inj, k));
        a.began = self.now.max(a.ready_at) + wait * half;
        let at = a.began + a.length(a.channel(inj, k)) * half;
        self.arm(cd::ADC + i, at);
    }

    /// Voltage on a channel.
    fn adc_volts(&self, i: usize, ch: u32) -> f32 {
        let n = self.adc[i].n;
        if ch >= 16 {
            // DS5319 5.3.19 and DS8626 5.3.22: 1.43 V - 4.3 mV/K, and
            // 0.76 V + 2.5 mV/K, both at 25 degrees.
            let f4 = self.part.f4();
            let on = if f4 {
                self.adcc.ccr & ADC_CCR_TSVREFE != 0
            } else {
                self.adc[i].cr2 & f1::ADC_CR2_TSVREFE != 0
            };
            let bat = f4 && self.adcc.ccr & ADC_CCR_VBATE != 0;
            let div = if self.part.max_hclk == 100_000_000 { 4.0 } else { 2.0 };
            return match ch {
                _ if n != 1 => 0.0,
                18 if bat => self.volts[2] / div,
                17 if on => {
                    if f4 {
                        1.21
                    } else {
                        1.20
                    }
                }
                c if on && c == self.part.temp_ch as u32 => {
                    if f4 {
                        0.76 + 0.0025 * (self.temp - 25.0)
                    } else {
                        1.43 - 0.0043 * (self.temp - 25.0)
                    }
                }
                _ => 0.0,
            };
        }
        self.d
            .adc
            .iter()
            .find(|c| c.1 == n && c.2 as u32 == ch)
            .map_or(0.0, |c| self.analog[c.0 as usize])
    }

    pub fn adc_due(&mut self, i: usize) {
        let Some((inj, k)) = self.adc[i].conv.take() else {
            return;
        };
        let ch = self.adc[i].channel(inj, k);
        let volts = self.adc_volts(i, ch);
        let vref = self.volts[1].max(0.1);
        let a = &mut self.adc[i];
        let full = 1u32 << a.bits();
        // Quantisation step centred on the code.
        let code = ((volts / vref * full as f32 + 0.5).floor().max(0.0) as u32).min(full - 1);
        let watch = a.cr1 & if inj { ADC_CR1_JAWDEN } else { ADC_CR1_AWDEN } != 0
            && (a.cr1 & ADC_CR1_AWDSGL == 0 || a.cr1 & 31 == ch);
        let scaled = code << (12 - a.bits());
        if watch && (scaled > a.htr || scaled < a.ltr) {
            a.sr |= ADC_SR_AWD;
        }
        let left = a.cr2 & ADC_CR2_ALIGN != 0;
        let last = k + 1 >= a.group(inj);
        let step = (a.cr1 >> 13 & 7) as usize + 1;
        let mut go = None;
        let mut again = false;
        if inj {
            let v = code as i32 - (a.jofr[k & 3] & 0xfff) as i32;
            a.jdr[k & 3] = if left { v << 3 } else { v } as u32 & 0xffff;
            let disc = a.cr1 & ADC_CR1_JDISCEN != 0;
            a.disc[1] = if last { 0 } else { k + 1 };
            if last {
                a.sr |= ADC_SR_JEOC;
                if !a.f4 {
                    a.sr |= ADC_SR_EOC;
                }
            }
            if !last && !disc {
                go = Some((true, k + 1));
            } else if let Some(r) = a.resume.take() {
                go = Some((false, r));
                again = true;
            } else if last && a.cr1 & ADC_CR1_JAUTO != 0 && a.cr2 & ADC_CR2_CONT != 0 {
                go = Some((false, 0));
            }
        } else {
            let dma = a.cr2 & ADC_CR2_DMA != 0;
            let v = if left { code << 4 } else { code };
            let each = a.f4 && a.cr2 & f4::ADC_CR2_EOCS != 0;
            if a.f4 && (dma || each) && (a.sr & ADC_SR_EOC != 0 || self.dreq & a.req != 0) {
                // Unread data stays; conversions stop until OVR is cleared.
                a.sr |= ADC_SR_OVR;
                let n = a.n;
                self.dreq &= !a.req;
                self.adc_flags(i);
                self.find(
                    Severity::Warning,
                    "adc-overrun",
                    n as u32,
                    "RM0090 13.8.2: overrun",
                    |_| {
                        format!(
                            "ADC{n} finished a conversion before the previous result was read; it stops with OVR set"
                        )
                    },
                );
                return;
            }
            a.dr = v;
            let disc = a.cr1 & ADC_CR1_DISCEN != 0;
            let pause = disc && (k + 1) % step == 0;
            a.disc[0] = if last { 0 } else { k + 1 };
            if last || each || pause && a.f4 {
                a.sr |= ADC_SR_EOC;
            }
            if dma && !a.dma_over {
                self.dreq |= a.req;
            }
            if !last && !pause {
                go = Some((false, k + 1));
            } else if last && a.cr1 & ADC_CR1_JAUTO != 0 {
                go = Some((true, 0));
                a.sr |= ADC_SR_JSTRT;
            } else if last && a.cr2 & ADC_CR2_CONT != 0 {
                go = Some((false, 0));
            }
        }
        let slow = !inj && matches!(self.adc_dual(), 4 | 8) && self.adc[i].n <= 2;
        if slow && last {
            // Slow interleaved: every 28 clocks, without CONT.
            let next = self.adc[i].began + 56 * self.adc_half();
            self.adc_begin(i, false, 0, next.saturating_sub(self.now) / self.adc_half());
        } else if let Some((inj, k)) = go {
            // After an injected group the interleaving starts afresh.
            let wait = if again && self.adc[i].n == 1 {
                2 * self.adc_apart()
            } else {
                0
            };
            self.adc_begin(i, inj, k, wait);
        }
        self.adc_flags(i);
    }

    /// The DMA has moved the last item of a non-circular transfer.
    pub fn adc_eot(&mut self, req: u128) {
        for a in &mut self.adc {
            if a.f4 && a.req & req != 0 && a.cr2 & f4::ADC_CR2_DDS == 0 {
                a.dma_over = true;
            }
        }
    }

    // ---- registers -----------------------------------------------------------

    pub fn adc_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let now = self.now;
        // RM0008 11.9: only with the DMA bit set.
        let dual = self.adc[i].n == 1 && matches!(self.adc_dual(), 1..=4 | 6..=8) && self.adc[i].cr2 & ADC_CR2_DMA != 0;
        let other = if dual {
            self.adc.iter().find(|a| a.n == 2).map_or(0, |a| a.dr)
        } else {
            0
        };
        let a = &mut self.adc[i];
        Some(match off {
            0x00 => a.sr,
            0x04 => a.cr1,
            0x08 => {
                a.cr2
                    | if now < a.cal_until { f1::ADC_CR2_CAL } else { 0 }
                    | if now < a.rstcal_until { f1::ADC_CR2_RSTCAL } else { 0 }
            }
            0x0c | 0x10 => a.smpr[(off as usize - 0x0c) / 4],
            0x14..=0x20 => a.jofr[(off as usize - 0x14) / 4],
            0x24 => a.htr,
            0x28 => a.ltr,
            0x2c..=0x34 => a.sqr[(off as usize - 0x2c) / 4],
            0x38 => a.jsqr,
            0x3c..=0x48 => a.jdr[(off as usize - 0x3c) / 4],
            0x4c => {
                let v = a.dr | other << 16;
                a.sr &= !ADC_SR_EOC;
                self.dreq &= !a.req;
                self.adc_flags(i);
                v
            }
            _ => return None,
        })
    }

    pub fn adc_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        let half = self.adc_half();
        let us = self.clk.hz().div_ceil(1_000_000);
        let now = self.now;
        let f4 = self.part.f4();
        let a = &mut self.adc[i];
        let n = a.n;
        match off {
            // Flags clear when written with 0.
            0x00 => {
                a.sr &= v;
                self.adc_flags(i);
            }
            0x04 => {
                a.cr1 = v & if f4 { 0x07c0_ffff } else { 0x00cf_ffff };
                self.adc_flags(i);
                self.adc_retime();
            }
            0x08 => {
                let old = a.cr2;
                let was = a.on();
                let pulse = if f4 {
                    f4::ADC_CR2_SWSTART | f4::ADC_CR2_JSWSTART
                } else {
                    f1::ADC_CR2_SWSTART | f1::ADC_CR2_JSWSTART | f1::ADC_CR2_CAL | f1::ADC_CR2_RSTCAL
                };
                a.cr2 = v & !pulse & if f4 { 0x7f7f_0f03 } else { 0x00fe_f903 };
                if v & ADC_CR2_DMA == 0 || old & ADC_CR2_DMA == 0 {
                    a.dma_over = false;
                    if v & ADC_CR2_DMA == 0 {
                        self.dreq &= !a.req;
                    }
                }
                if !a.on() {
                    a.conv = None;
                    a.resume = None;
                    a.disc = [0; 2];
                    a.turn = false;
                    self.disarm(cd::ADC + i);
                    self.adc_retime();
                    return true;
                }
                if !was {
                    // Power-up: 1 us on F1, 3 us on F4 (datasheet, tSTAB).
                    a.ready_at = now + if f4 { 3 } else { 1 } * us;
                    self.adc_clock();
                }
                if !f4 {
                    if v & f1::ADC_CR2_RSTCAL != 0 {
                        a_set(&mut self.adc[i].rstcal_until, now + 8 * half);
                    }
                    if v & f1::ADC_CR2_CAL != 0 {
                        // 83 ADC clocks (RM0008 11.4).
                        a_set(&mut self.adc[i].cal_until, now + 166 * half);
                    }
                }
                self.adc_retime();
                let a = &self.adc[i];
                let (sw, jsw) = if f4 {
                    (v & f4::ADC_CR2_SWSTART != 0, v & f4::ADC_CR2_JSWSTART != 0)
                } else {
                    // Writing ADON over ADON, with nothing else changed, starts.
                    let again = was && (old ^ v) & !(1 << 22) == 0 && a.trig(false).is_none_or(|t| t == Soft);
                    let (r, j) = (v & f1::ADC_CR2_SWSTART != 0, v & f1::ADC_CR2_JSWSTART != 0);
                    if r && a.trig(false) != Some(Soft) {
                        self.find(Severity::Warning, "adc-no-trigger", n as u32, "RM0008 11.12.3: SWSTART starts a conversion if SWSTART is selected as trigger (EXTSEL = 111, EXTTRIG = 1)", |_| format!("ADC{n} SWSTART was set but software is not its selected trigger; nothing happens"));
                    }
                    let a = &self.adc[i];
                    (
                        r && a.trig(false) == Some(Soft) || again && !r,
                        j && a.trig(true) == Some(Soft),
                    )
                };
                if jsw {
                    self.adc_start(i, true);
                }
                if sw {
                    self.adc_start(i, false);
                }
                self.adc_flags(i);
            }
            0x0c | 0x10 => a.smpr[(off as usize - 0x0c) / 4] = v & 0x3fff_ffff,
            0x14..=0x20 => a.jofr[(off as usize - 0x14) / 4] = v & 0xfff,
            0x24 => a.htr = v & 0xfff,
            0x28 => a.ltr = v & 0xfff,
            0x2c..=0x34 => a.sqr[(off as usize - 0x2c) / 4] = v & if off == 0x2c { 0x00ff_ffff } else { 0x3fff_ffff },
            0x38 => a.jsqr = v & 0x003f_ffff,
            0x3c..=0x4c => {}
            _ => return false,
        }
        true
    }
    /// The timers may have a new listener.
    fn adc_retime(&mut self) {
        for t in 0..self.tim.len() {
            self.tim_rearm(t);
        }
    }

    pub fn adcc_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            0x00 => self
                .adc
                .iter()
                .fold(0, |x, a| x | (a.sr & 0x3f) << (8 * (a.n as u32 - 1))),
            0x04 => self.adcc.ccr,
            _ => return None,
        })
    }
    pub fn adcc_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            0x00 => {}
            0x04 => {
                self.adcc.ccr = v & 0x00c3_ef1f;
                if v & 0x1f != 0 {
                    self.find(Severity::Warning, "unmodelled-register", 0x200, "not modelled", |_| {
                        "the ADCs are set to a dual or triple mode; this model runs them independently".into()
                    });
                }
                self.adc_clock();
            }
            _ => return false,
        }
        true
    }
    pub fn adc_active(&self) -> usize {
        (0..self.adc.len())
            .filter(|i| self.adc[*i].on() && self.is_on(Kind::Adc, *i))
            .count()
    }
}

fn a_set(x: &mut u64, v: u64) {
    *x = v;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADC1 and ADC2 of an F103 at 8 MHz, on, both waiting for the program:
    /// one clock is half an ADC clock. Channel 1 takes 252 ADC clocks and is
    /// the regular group, channel 2 takes 14 and is the injected one.
    fn pair(dual: u32) -> Bus {
        let part = &crate::part::F103RB;
        let mut b = Bus::new(part, Bus::memory(part).1);
        for i in 0..2 {
            for (off, v) in [
                (0x04, if i == 0 { dual << 16 } else { 0 }),
                (0x10, 7 << 3),
                (0x34, 1),
                (0x38, 2 << 15),
                (0x08, ON),
            ] {
                assert!(b.adc_write(i, off, v));
            }
        }
        to(&mut b, 1000);
        b
    }
    const ON: u32 = 1 | 7 << 12 | 1 << 15 | 7 << 17 | 1 << 20;
    const REG: u32 = ON | 1 << 22;
    const INJ: u32 = ON | 1 << 21;

    fn to(b: &mut Bus, t: u64) {
        while let Some((d, at)) = b.cd.pop(t) {
            b.now = at;
            if d == cd::ADC || d == cd::ADC + 1 {
                b.adc_due(d - cd::ADC);
            }
        }
        b.now = t;
    }
    /// End of conversion and of the injected group, then both cleared.
    fn done(b: &mut Bus, i: usize) -> (bool, bool) {
        let s = b.adc_read(i, 0).unwrap();
        b.adc_write(i, 0, 0);
        (s & ADC_SR_EOC != 0, s & ADC_SR_JEOC != 0)
    }

    /// RM0008 11.3.9: the injected group resets the conversion it interrupts,
    /// which starts again after it.
    #[test]
    fn an_injected_group_interrupts_a_regular_conversion() {
        let mut b = pair(0);
        b.adc_write(0, 8, REG);
        to(&mut b, 1100);
        b.adc_write(0, 8, INJ);
        to(&mut b, 1127);
        assert_eq!(done(&mut b, 0), (false, false));
        to(&mut b, 1128);
        assert_eq!(done(&mut b, 0), (true, true));
        to(&mut b, 1128 + 503);
        assert_eq!(done(&mut b, 0), (false, false));
        to(&mut b, 1128 + 504);
        assert_eq!(done(&mut b, 0), (true, false));
    }

    /// RM0008 11.9.4: ADC2 at once, ADC1 7 ADC clocks later.
    #[test]
    fn fast_interleaved() {
        let mut b = pair(7);
        b.adc_write(0, 0x10, 0);
        b.adc_write(1, 0x10, 0);
        b.adc_write(0, 8, REG);
        for (t, want) in [
            (1027, [false, false]),
            (1028, [false, true]),
            (1041, [false, false]),
            (1042, [true, false]),
        ] {
            to(&mut b, t);
            assert_eq!([done(&mut b, 0).0, done(&mut b, 1).0], want, "at {t}");
        }
    }

    /// RM0008 11.9.6: the first trigger is for ADC1, the second for ADC2.
    #[test]
    fn alternate_trigger() {
        let mut b = pair(9);
        for k in 0..4 {
            b.adc_write(0, 8, INJ);
            let t = b.now + 28;
            to(&mut b, t);
            assert_eq!(
                [done(&mut b, 0).1, done(&mut b, 1).1],
                [k % 2 == 0, k % 2 == 1],
                "trigger {k}"
            );
        }
    }
}
