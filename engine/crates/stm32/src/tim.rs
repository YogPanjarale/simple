//! Timers: basic, general purpose and advanced.
//!
//! The counter is never ticked. Its value at any cycle follows from the last
//! known one, and flags that would have been set in between are found from the
//! interval passed. A deadline exists only while somebody can notice the next
//! event: an enabled interrupt or DMA request, an output edge that is not part
//! of a steady waveform, a slave timer or converter waiting for the trigger.
//!
//! A free-running PWM output is reported once as `Event::Pwm` on a rising edge
//! and again when anything about it changes.

use crate::base::NO_PIN;
use crate::bus::{cd, fld, Bus};
use crate::data::{Data, Dev, BKIN, CHN, ETR};
use crate::part::{Kind, Part};
use crate::regs::*;

/// What one output does, in HCLK cycles.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Drive {
    #[default]
    Off,
    Level(bool),
    /// High for `high` out of `period`, rising at `phase` (mod period).
    Pwm {
        period: u64,
        high: u64,
        phase: u64,
    },
}

pub struct Tim {
    pub n: u8,
    chans: usize,
    adv: bool,
    slave: bool,
    updown: bool,
    max: u32,
    apb2: bool,

    cr1: u32,
    cr2: u32,
    smcr: u32,
    dier: u32,
    sr: u32,
    ccmr: [u32; 2],
    ccer: u32,
    bdtr: u32,
    dcr: u32,
    or: u32,
    /// Registers as written, and the shadows in use.
    psc: u32,
    arr: u32,
    rcr: u32,
    ccr: [u32; 4],
    psc_s: u32,
    arr_s: u32,
    ccr_s: [u32; 4],
    /// CCER and the output modes as last transferred by a COM event.
    ccer_s: u32,
    ccmr_s: [u32; 2],
    rep: u32,

    cnt: u32,
    down: bool,
    /// Timer clocks since `cnt` last changed.
    pres: u32,
    /// Cycle for which all of the above holds.
    at: u64,

    oc: [bool; 4],
    out: [Drive; 7],
    /// Cycle of the next edge of an output that is not yet in step.
    edge: [u64; 7],
    ti: [bool; 4],
    etr: bool,
    icp: [u8; 4],
    gate: bool,
    burst: u32,

    /// Vectors: break, update, trigger/commutation, capture/compare.
    vec: [Option<usize>; 4],
    req_up: u128,
    req_cc: [u128; 4],
    req_trig: u128,
    req_com: u128,
}

impl Tim {
    pub fn new(n: u8, part: &'static Part) -> Tim {
        let d: &Data = part.data();
        let f4 = part.f4();
        let adv = matches!(n, 1 | 8);
        let chans = match n {
            1..=5 | 8 => 4,
            9 | 12 => 2,
            6 | 7 => 0,
            _ => 1,
        };
        // Vectors that belong to this timer may be shared, e.g. TIM1_UP_TIM10.
        let has = |what: &str| {
            d.irqs
                .iter()
                .find(|(_, v)| {
                    v.split('_').any(|w| w == format!("TIM{n}"))
                        && (what.is_empty() || v.starts_with(&format!("TIM{n}_{what}")))
                })
                .map(|i| i.0)
        };
        let vec = if adv {
            [has("BRK"), has("UP"), has("TRG"), has("CC")]
        } else {
            [has(""); 4]
        };
        let r = |s: String| d.req(&s);
        Tim {
            n,
            chans,
            adv,
            slave: matches!(n, 1..=5 | 8 | 9 | 12),
            updown: matches!(n, 1..=5 | 8),
            max: if f4 && matches!(n, 2 | 5) { !0 } else { 0xffff },
            apb2: matches!(n, 1 | 8..=11),
            cr1: 0,
            cr2: 0,
            smcr: 0,
            dier: 0,
            sr: 0,
            ccmr: [0; 2],
            ccer: 0,
            bdtr: 0,
            dcr: 0,
            or: 0,
            psc: 0,
            arr: 0,
            rcr: 0,
            ccr: [0; 4],
            psc_s: 0,
            arr_s: 0,
            ccr_s: [0; 4],
            ccer_s: 0,
            ccmr_s: [0; 2],
            rep: 0,
            cnt: 0,
            down: false,
            pres: 0,
            at: 0,
            oc: [false; 4],
            out: [Drive::Off; 7],
            edge: [u64::MAX; 7],
            ti: [false; 4],
            etr: false,
            icp: [0; 4],
            gate: false,
            burst: 0,
            vec,
            req_up: r(format!("TIM{n}_UP")),
            req_cc: std::array::from_fn(|c| r(format!("TIM{n}_CH{}", c + 1))),
            req_trig: r(format!("TIM{n}_TRIG")),
            req_com: r(format!("TIM{n}_COM")),
        }
    }

    /// Edges on its inputs may matter.
    pub fn listens(&self) -> bool {
        self.cr1 & TIM_CR1_CEN != 0 || self.sms() != 0
    }
    fn sms(&self) -> u32 {
        if self.slave {
            fld(self.smcr, TIM_SMCR_SMS)
        } else {
            0
        }
    }
    fn ts(&self) -> u32 {
        fld(self.smcr, TIM_SMCR_TS)
    }
    /// Counts external edges rather than the internal clock.
    fn external(&self) -> bool {
        matches!(self.sms(), 1 | 2 | 3 | 7) || self.slave && self.smcr & TIM_SMCR_ECE != 0
    }
    fn free(&self) -> bool {
        self.cr1 & TIM_CR1_CEN != 0 && !self.external() && (self.sms() != 5 || self.gate) && self.arr_s != 0
    }
    fn center(&self) -> bool {
        self.updown && self.cr1 & TIM_CR1_CMS != 0
    }
    fn half(&self, c: usize) -> u32 {
        self.ccmr_s[c >> 1] >> (8 * (c & 1)) & 0xff
    }
    /// CCxS: 0 = output, 1 = own input, 2 = neighbour's input, 3 = TRC.
    fn ccs(&self, c: usize) -> u32 {
        self.half(c) & 3
    }
    fn ocm(&self, c: usize) -> u32 {
        self.half(c) >> 4 & 7
    }
    fn is_output(&self, c: usize) -> bool {
        c < self.chans && self.ccs(c) == 0
    }
    /// Counts until the next overflow or underflow.
    fn to_wrap(&self) -> u64 {
        let (c, a) = (self.cnt as u64, self.arr_s as u64);
        if self.center() {
            if self.down {
                c.max(1)
            } else if c < a {
                a - c
            } else {
                1
            }
        } else if self.down {
            c + 1
        } else if c <= a {
            a - c + 1
        } else {
            // Past the reload value: runs on to the end of its range.
            self.max as u64 - c + 1
        }
    }
    /// Counts until the counter shows `v` for channel `c`, if that happens
    /// before the next wrap. A compare value beyond the reload value matches at
    /// the wrap itself.
    fn to_match(&self, c: usize) -> Option<u64> {
        let (cnt, v, a) = (self.cnt, self.ccr_s[c], self.arr_s);
        if self.center() {
            let dirs = fld(self.cr1, TIM_CR1_CMS);
            let ok = if self.down { dirs & 1 != 0 } else { dirs & 2 != 0 };
            if !ok {
                return None;
            }
        }
        if self.down {
            (v < cnt).then(|| (cnt - v) as u64)
        } else if cnt <= a {
            (v > cnt && v <= a).then(|| (v - cnt) as u64)
        } else {
            (v > cnt).then(|| (v - cnt) as u64)
        }
    }
    fn preload_pending(&self) -> bool {
        self.psc != self.psc_s
            || self.arr != self.arr_s
            || (0..self.chans).any(|c| self.is_output(c) && self.ccr[c] != self.ccr_s[c])
    }
    fn trgi_source(&self) -> Option<u8> {
        // RM0008 tables 86 and 89, RM0090 tables 94 and 98.
        let t: [u8; 4] = match self.n {
            1 => [5, 2, 3, 4],
            8 => [1, 2, 4, 5],
            2 => [1, 8, 3, 4],
            3 => [1, 2, 5, 4],
            4 => [1, 2, 3, 8],
            5 => [2, 3, 4, 8],
            9 => [2, 3, 10, 11],
            12 => [4, 5, 13, 14],
            _ => return None,
        };
        (self.sms() != 0).then(|| t.get(self.ts() as usize).copied()).flatten()
    }
    /// Level of output-compare reference `c` for the present count.
    fn reference(&self, c: usize) -> bool {
        let (n, v) = (self.cnt, self.ccr_s[c]);
        match self.ocm(c) {
            4 => false,
            5 => true,
            m @ (6 | 7) => {
                let one = if self.down { n <= v } else { n < v };
                one == (m == 6)
            }
            _ => self.oc[c],
        }
    }
    fn dead_time(&self) -> u64 {
        if !self.adv {
            return 0;
        }
        let g = (self.bdtr & TIM_BDTR_DTG) as u64;
        let dts = 1u64 << fld(self.cr1, TIM_CR1_CKD).min(2);
        dts * match g >> 5 {
            0..=3 => g,
            4 | 5 => (64 + (g & 63)) * 2,
            6 => (32 + (g & 31)) * 8,
            _ => (32 + (g & 31)) * 16,
        }
    }
    /// Enable and polarity of output `k` (0..3 = OCx, 4..6 = OCxN). `Err`
    /// carries the level a disabled output shows, if it is driven at all.
    fn stage(&self, k: usize) -> Result<bool, Option<bool>> {
        let (c, neg) = if k < 4 { (k, false) } else { (k - 4, true) };
        let e = self.ccer_s >> (4 * c);
        let (en, pol) = if neg {
            (e & 4 != 0, e & 8 != 0)
        } else {
            (e & 1 != 0, e & 2 != 0)
        };
        if neg && !self.adv {
            return Err(None);
        }
        if self.adv && self.bdtr & TIM_BDTR_MOE == 0 {
            if self.bdtr & TIM_BDTR_OSSI == 0 || e & 5 == 0 {
                return Err(None);
            }
            let ois = self.cr2 >> (8 + 2 * c + neg as usize) & 1 != 0;
            return Err(Some(ois));
        }
        if en {
            return Ok(pol);
        }
        let other = self.adv && c < 3 && e & if neg { 1 } else { 4 } != 0;
        Err((other && self.bdtr & TIM_BDTR_OSSR != 0).then_some(pol))
    }
    /// Both halves of a complementary pair run, so dead time applies and the
    /// N output is the inverse of the reference.
    fn paired(&self, c: usize) -> bool {
        self.adv && c < 3 && self.ccer_s >> (4 * c) & 5 == 5
    }
}

impl Bus {
    fn tdiv(&self, i: usize) -> u64 {
        self.rcc.tdiv[self.tim[i].apb2 as usize] as u64
    }

    pub fn tim_reset(&mut self, i: usize) {
        let new = Tim {
            arr: self.tim[i].max,
            arr_s: self.tim[i].max,
            at: self.now,
            out: self.tim[i].out,
            ti: self.tim[i].ti,
            etr: self.tim[i].etr,
            ..Tim::new(self.tim[i].n, self.part)
        };
        self.tim[i] = new;
        let t = &self.tim[i];
        self.dreq &= !(t.req_up | t.req_trig | t.req_com | t.req_cc.iter().fold(0, |a, b| a | b));
        self.tim_irq(i);
        self.tim_outputs(i);
        self.tim_rearm(i);
    }

    // ---- counting ------------------------------------------------------------

    /// Bring counter and flags of timer `i` up to `now`.
    pub fn tim_sync(&mut self, i: usize) {
        let div = self.tdiv(i);
        let t = &mut self.tim[i];
        if !t.free() {
            t.at = self.now;
            return;
        }
        if self.now < t.at + div {
            return;
        }
        let ticks = (self.now - t.at) / div;
        self.tim_step(i, ticks, div, false);
    }

    /// Advance by `ticks` timer clocks, handling every wrap on the way.
    fn tim_step(&mut self, i: usize, mut ticks: u64, div: u64, ext: bool) {
        loop {
            let t = &mut self.tim[i];
            if ticks == 0 {
                return;
            }
            let per = t.psc_s as u64 + 1;
            let wrap = t.to_wrap();
            // Clocks to the wrap; the prescaler restarts with every count.
            let need = wrap * per - t.pres as u64;
            let mut hits = 0;
            if ticks < need {
                let total = t.pres as u64 + ticks;
                let n = total / per;
                t.pres = (total % per) as u32;
                for c in 0..t.chans {
                    if t.ccs(c) == 0 && t.to_match(c).is_some_and(|m| m <= n) {
                        hits |= 1 << c;
                    }
                }
                t.cnt = if t.down { t.cnt - n as u32 } else { t.cnt + n as u32 };
                if !ext {
                    t.at += ticks * div;
                }
                if hits != 0 {
                    self.tim_hits(i, hits);
                }
                return;
            }
            ticks -= need;
            if !ext {
                t.at += need * div;
            }
            t.pres = 0;
            for c in 0..t.chans {
                // Matches on the way, and those the wrap itself brings.
                if t.ccs(c) == 0 && (t.to_match(c).is_some() || t.ccr_s[c] > t.arr_s) {
                    hits |= 1 << c;
                }
            }
            let real = t.cnt <= t.arr_s;
            if t.center() {
                t.cnt = if t.down { 0 } else { t.arr_s };
                t.down = !t.down;
            } else {
                t.cnt = if t.down { t.arr_s } else { 0 };
            }
            // The update that comes with the wrap has put new compare values in
            // force by the time the counter shows its new count.
            let fresh = (real || t.down) && t.cr1 & TIM_CR1_UDIS == 0 && !(t.adv && t.rep > 0);
            for c in 0..t.chans {
                let v = if fresh { t.ccr[c] } else { t.ccr_s[c] };
                let dirs = if t.center() { fld(t.cr1, TIM_CR1_CMS) } else { 3 };
                // The value a wrap lands on belongs to the pass that ends.
                let ok = !t.center() || if t.down { dirs & 2 != 0 } else { dirs & 1 != 0 };
                if t.ccs(c) == 0 && v == t.cnt && ok {
                    hits |= 1 << c;
                }
            }
            if hits != 0 {
                self.tim_hits(i, hits);
            }
            if real || self.tim[i].down {
                self.tim_overflow(i);
            }
            // Whole periods without observers or pending changes only repeat
            // the flags already set.
            let t = &mut self.tim[i];
            if !t.free() && !ext {
                t.at = self.now;
                return;
            }
            if !t.preload_pending() && t.cr1 & TIM_CR1_OPM == 0 && !ext {
                let counts = if t.center() {
                    2 * t.arr_s as u64
                } else {
                    t.arr_s as u64 + 1
                };
                let period = counts * (t.psc_s as u64 + 1);
                let k = (ticks / period).saturating_sub(1);
                if k > 0 {
                    ticks -= k * period;
                    t.at += k * period * div;
                    if t.adv && t.rcr > 0 {
                        let wraps = k * if t.center() { 2 } else { 1 };
                        let cycle = t.rcr as u64 + 1;
                        t.rep = ((t.rep as u64 + cycle - wraps % cycle) % cycle) as u32;
                    }
                }
            }
        }
    }

    /// Output-compare events on the channels in `hits`.
    fn tim_hits(&mut self, i: usize, hits: u32) {
        let t = &mut self.tim[i];
        let mut edges = false;
        for c in 0..4 {
            if hits >> c & 1 == 0 {
                continue;
            }
            t.sr |= TIM_SR_CC1IF << c;
            match t.ocm(c) {
                1 => t.oc[c] = true,
                2 => t.oc[c] = false,
                3 => t.oc[c] = !t.oc[c],
                _ => {}
            }
            // A steady waveform needs no attention at its own edges.
            edges |= matches!(t.ocm(c), 1..=3) || t.cr1 & TIM_CR1_OPM != 0 || t.external();
            if t.dier >> (9 + c) & 1 != 0 && t.cr2 & TIM_CR2_CCDS == 0 {
                self.dreq |= t.req_cc[c];
            }
        }
        self.tim_irq(i);
        for c in 0..4 {
            if hits >> c & 1 != 0 {
                self.tim_cc_trigger(i, c);
            }
        }
        if edges {
            self.tim_outputs(i);
        }
    }

    fn tim_overflow(&mut self, i: usize) {
        let t = &mut self.tim[i];
        if t.adv && t.rep > 0 {
            t.rep -= 1;
            return;
        }
        self.tim_update(i, true);
    }

    /// Update event. `overflow`: from the counter; otherwise from UG or a
    /// slave reset, which URS keeps from raising the flag.
    fn tim_update(&mut self, i: usize, overflow: bool) {
        let t = &mut self.tim[i];
        if t.cr1 & TIM_CR1_UDIS != 0 {
            return;
        }
        let changed = t.preload_pending();
        t.psc_s = t.psc;
        t.arr_s = t.arr;
        t.ccr_s = t.ccr;
        t.rep = t.rcr;
        if overflow || t.cr1 & TIM_CR1_URS == 0 {
            t.sr |= TIM_SR_UIF;
            if t.dier & TIM_DIER_UDE != 0 {
                self.dreq |= t.req_up;
            }
            if t.cr2 & TIM_CR2_CCDS != 0 {
                for c in 0..4 {
                    if t.dier >> (9 + c) & 1 != 0 {
                        self.dreq |= t.req_cc[c];
                    }
                }
            }
        }
        let stop = t.cr1 & TIM_CR1_OPM != 0 && overflow;
        if stop {
            t.cr1 &= !TIM_CR1_CEN;
        }
        let mms = fld(t.cr2, TIM_CR2_MMS);
        self.tim_irq(i);
        if mms == 2 {
            self.tim_trgo_pulse(i);
        }
        if stop && mms == 1 {
            self.tim_trgo_level(i, false);
        }
        if changed || stop || !self.tim[i].free() {
            self.tim_outputs(i);
        }
    }

    /// Count one external event through the prescaler.
    fn tim_count(&mut self, i: usize) {
        if self.tim[i].cr1 & TIM_CR1_CEN == 0 || self.tim[i].arr_s == 0 {
            return;
        }
        self.tim_step(i, 1, 0, true);
        self.tim_outputs(i);
    }

    /// Next cycle at which something about timer `i` can be observed.
    pub fn tim_rearm(&mut self, i: usize) {
        let div = self.tdiv(i);
        let used = self.tim_trgo_used(i);
        let adc = self.adc_wants_cc(self.tim[i].n);
        let t = &self.tim[i];
        let mut next = t.edge.iter().copied().min().unwrap_or(u64::MAX);
        if t.free() {
            let cycles = |counts: u64| t.at + (counts * (t.psc_s as u64 + 1) - t.pres as u64) * div;
            let mms = fld(t.cr2, TIM_CR2_MMS);
            // Channels whose match is seen by interrupt, DMA, pin or trigger.
            let mut cc = t.dier >> 1 & 15 | t.dier >> 9 & 15 | adc;
            for c in 0..t.chans {
                let driven = t.stage(c).is_ok() || c < 3 && t.stage(c + 4).is_ok();
                if t.is_output(c) && driven && matches!(t.ocm(c), 1..=3) || t.cr1 & TIM_CR1_OPM != 0 && driven {
                    cc |= 1 << c;
                }
            }
            if used {
                cc |= match mms {
                    3 => 1,
                    m @ 4..=7 => 1 << (m - 4),
                    _ => 0,
                };
            }
            let up = t.dier & (TIM_DIER_UIE | TIM_DIER_UDE) != 0
                || used && matches!(mms, 2 | 4..=7)
                || t.cr1 & TIM_CR1_OPM != 0
                || t.cr2 & TIM_CR2_CCDS != 0 && t.dier & 0x1e00 != 0;
            let steady = t.out.iter().any(|o| matches!(o, Drive::Pwm { .. } | Drive::Level(_)));
            let mut wrap = up || (cc != 0 || steady) && t.preload_pending();
            for c in (0..t.chans).filter(|c| cc >> c & 1 != 0 && t.is_output(*c)) {
                match t.to_match(c) {
                    Some(m) => next = next.min(cycles(m)),
                    None => wrap = true,
                }
            }
            if wrap {
                next = next.min(cycles(t.to_wrap()));
            }
        }
        if next == u64::MAX {
            self.disarm(cd::TIM + i);
        } else {
            self.arm(cd::TIM + i, next);
        }
    }

    pub fn tim_due(&mut self, i: usize) {
        self.tim_sync(i);
        if self.tim[i].edge.iter().any(|e| *e <= self.now) {
            self.tim_outputs(i);
        }
        self.tim_rearm(i);
    }

    fn tim_irq(&mut self, i: usize) {
        let t = &self.tim[i];
        let a = t.sr & t.dier;
        let (n, v, adv) = (t.n as u32, t.vec, t.adv);
        let cc = a & (TIM_SR_CC1IF | TIM_SR_CC2IF | TIM_SR_CC3IF | TIM_SR_CC4IF) != 0;
        let groups = [
            a & TIM_SR_BIF != 0,
            a & TIM_SR_UIF != 0,
            a & (TIM_SR_TIF | TIM_SR_COMIF) != 0,
            cc,
        ];
        if adv {
            for (v, on) in v.into_iter().zip(groups) {
                if let Some(v) = v {
                    self.set_irq_from(v, n, on);
                }
            }
        } else if let Some(v) = v[0] {
            self.set_irq_from(v, n, groups.contains(&true));
        }
    }

    // ---- triggers between timers ------------------------------------------------

    fn tim_trgo_used(&self, i: usize) -> bool {
        let n = self.tim[i].n;
        self.tim.iter().any(|t| t.trgi_source() == Some(n)) || self.adc_wants_trgo(n) || self.dac_wants_trgo(n)
    }
    fn tim_slaves(&self, i: usize) -> impl Iterator<Item = usize> {
        let n = self.tim[i].n;
        (0..self.tim.len())
            .filter(|j| self.tim[*j].trgi_source() == Some(n))
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn tim_trgo_pulse(&mut self, i: usize) {
        for j in self.tim_slaves(i) {
            self.tim_trigger(j, true, true);
            self.tim_trigger(j, false, true);
        }
        let n = self.tim[i].n;
        self.adc_trgo(n);
        self.dac_trgo(n);
    }
    fn tim_trgo_level(&mut self, i: usize, high: bool) {
        for j in self.tim_slaves(i) {
            self.tim_trigger(j, high, false);
        }
        if high {
            let n = self.tim[i].n;
            self.adc_trgo(n);
            self.dac_trgo(n);
        }
    }
    fn tim_cc_trigger(&mut self, i: usize, c: usize) {
        let t = &self.tim[i];
        let mms = fld(t.cr2, TIM_CR2_MMS);
        let n = t.n;
        if mms == 3 && c == 0 {
            self.tim_trgo_pulse(i);
        }
        if mms == 4 + c as u32 {
            let l = self.tim[i].reference(c);
            self.tim_trgo_level(i, l);
        }
        self.adc_cc(n, c as u8 + 1);
    }

    /// Edge on the trigger input of slave timer `i`.
    fn tim_trigger(&mut self, i: usize, high: bool, pulse: bool) {
        self.tim_sync(i);
        let sms = self.tim[i].sms();
        let t = &mut self.tim[i];
        match sms {
            4 if high => {
                t.sr |= TIM_SR_TIF;
                self.tim_restart(i, false);
            }
            5 if !pulse => {
                if t.gate != high {
                    t.gate = high;
                    t.at = self.now;
                    t.sr |= TIM_SR_TIF;
                }
            }
            6 if high => {
                t.sr |= TIM_SR_TIF;
                t.cr1 |= TIM_CR1_CEN;
                t.at = self.now;
            }
            7 if high => {
                t.sr |= TIM_SR_TIF;
                self.tim_count(i);
            }
            _ if high && sms != 5 => t.sr |= TIM_SR_TIF,
            _ => {}
        }
        if high && self.tim[i].dier & TIM_DIER_TDE != 0 {
            self.dreq |= self.tim[i].req_trig;
        }
        self.tim_irq(i);
        self.tim_outputs(i);
        self.tim_rearm(i);
    }

    /// Counter back to its start, with an update event.
    fn tim_restart(&mut self, i: usize, overflow: bool) {
        let t = &mut self.tim[i];
        t.pres = 0;
        t.at = self.now;
        if t.center() {
            t.down = false;
        }
        self.tim_update(i, overflow);
        let t = &mut self.tim[i];
        t.cnt = if t.down { t.arr_s } else { 0 };
        t.rep = t.rcr;
        if fld(t.cr2, TIM_CR2_MMS) == 0 {
            self.tim_trgo_pulse(i);
        }
        self.tim_outputs(i);
    }

    // ---- inputs -------------------------------------------------------------------

    pub fn tim_input(&mut self, n: u8, f: u8, high: bool) {
        let Some(i) = self.tim.iter().position(|t| t.n == n) else {
            return;
        };
        if !self.is_on(Kind::Tim, i) {
            return;
        }
        match f {
            1..=4 => self.tim_ti(i, f as usize - 1, high),
            ETR => {
                self.tim_sync(i);
                let t = &mut self.tim[i];
                let high = high != (t.smcr & TIM_SMCR_ETP != 0);
                if t.etr == high {
                    return;
                }
                t.etr = high;
                // The external trigger prescaler divides edges by 1 to 8.
                if high {
                    t.icp[3] = t.icp[3].wrapping_add(1);
                    if !(t.icp[3] as u32).is_multiple_of(1 << fld(t.smcr, TIM_SMCR_ETPS)) {
                        return;
                    }
                }
                if t.smcr & TIM_SMCR_ECE != 0 && high {
                    self.tim_count(i);
                    self.tim_rearm(i);
                }
                if self.tim[i].ts() == 7 && self.tim[i].sms() != 0 {
                    self.tim_trigger(i, high, false);
                }
            }
            BKIN => {
                let t = &self.tim[i];
                if t.adv && t.bdtr & TIM_BDTR_BKE != 0 && high == (t.bdtr & TIM_BDTR_BKP != 0) {
                    self.tim_break(i);
                }
            }
            _ => {}
        }
    }

    fn tim_break(&mut self, i: usize) {
        self.tim_sync(i);
        let t = &mut self.tim[i];
        t.bdtr &= !TIM_BDTR_MOE;
        t.sr |= TIM_SR_BIF;
        self.tim_irq(i);
        self.tim_outputs(i);
    }

    fn tim_ti(&mut self, i: usize, k: usize, high: bool) {
        self.tim_sync(i);
        let t = &mut self.tim[i];
        t.ti[k] = high;
        // Hall sensor interface: TI1 is the XOR of the first three inputs.
        let xor = t.cr2 & TIM_CR2_TI1S != 0;
        let (k, high) = if xor && k < 3 {
            (0, t.ti[0] ^ t.ti[1] ^ t.ti[2])
        } else {
            (k, high)
        };
        let sms = t.sms();
        if (1..=3).contains(&sms) && k < 2 {
            self.tim_encoder(i, k, sms);
        }
        let t = &self.tim[i];
        // Which channels listen to this input, directly or crossed over.
        let mut take = [false; 4];
        for (c, take) in take.iter_mut().enumerate().take(t.chans) {
            let from = match t.ccs(c) {
                1 => c,
                2 => c ^ 1,
                3 if t.ts() == 4 && k == 0 => 0,
                _ => continue,
            };
            let e = t.ccer >> (4 * c);
            if from != k || e & 1 == 0 {
                continue;
            }
            // CCxP picks the edge; with CCxNP as well, both count (F4).
            *take = e & 0xa == 0xa || high != (e & 2 != 0);
        }
        for (c, take) in take.into_iter().enumerate() {
            if take {
                self.tim_capture(i, c, true);
            }
        }
        let t = &self.tim[i];
        if t.sms() >= 4 || t.sms() == 0 && t.dier & (TIM_DIER_TIE | TIM_DIER_TDE) != 0 {
            let pol = |c: usize| t.ccer >> (4 * c + 1) & 1 != 0;
            match (t.ts(), k) {
                // Edge detector: both edges of TI1 give a pulse.
                (4, 0) => self.tim_trigger(i, true, true),
                (5, 0) | (6, 1) => {
                    let l = high != pol(k);
                    self.tim_trigger(i, l, false);
                }
                _ => {}
            }
        }
        self.tim_rearm(i);
    }

    fn tim_capture(&mut self, i: usize, c: usize, prescale: bool) {
        let t = &mut self.tim[i];
        if prescale {
            t.icp[c] = t.icp[c].wrapping_add(1);
            if !(t.icp[c] as u32).is_multiple_of(1 << (t.half(c) >> 2 & 3)) {
                return;
            }
        }
        t.ccr[c] = t.cnt;
        t.ccr_s[c] = t.cnt;
        if t.sr & TIM_SR_CC1IF << c != 0 {
            t.sr |= TIM_SR_CC1OF << c;
        }
        t.sr |= TIM_SR_CC1IF << c;
        if t.dier >> (9 + c) & 1 != 0 {
            self.dreq |= t.req_cc[c];
        }
        self.tim_irq(i);
        if c == 0 && fld(self.tim[i].cr2, TIM_CR2_MMS) == 3 {
            self.tim_trgo_pulse(i);
        }
    }

    /// Quadrature step, RM0008 table 85.
    fn tim_encoder(&mut self, i: usize, k: usize, sms: u32) {
        let t = &mut self.tim[i];
        let inv = |c: usize| t.ccer >> (4 * c + 1) & 1 != 0;
        let (a, b) = (t.ti[0] != inv(0), t.ti[1] != inv(1));
        // Mode 1 counts edges of TI2, mode 2 those of TI1, mode 3 both.
        if !(sms == 3 || sms == 1 && k == 1 || sms == 2 && k == 0) {
            return;
        }
        t.down = if k == 0 { a == b } else { a != b };
        t.cr1 = t.cr1 & !TIM_CR1_DIR | if t.down { TIM_CR1_DIR } else { 0 };
        self.tim_count(i);
    }

    // ---- outputs --------------------------------------------------------------------

    /// What output `k` does from now on.
    fn tim_drive(&self, i: usize, k: usize) -> Drive {
        let t = &self.tim[i];
        let c = if k < 4 { k } else { k - 4 };
        if c >= t.chans || !t.is_output(c) {
            return Drive::Off;
        }
        let pol = match t.stage(k) {
            Err(None) => return Drive::Off,
            Err(Some(l)) => return Drive::Level(l),
            Ok(p) => p,
        };
        let paired = t.paired(c);
        // On its own, OCxN carries the reference; in a pair, its inverse.
        let inv = pol != (k >= 4 && paired);
        let steady = t.free() && t.cr1 & TIM_CR1_OPM == 0 && t.ocm(c) >= 6 && t.cnt <= t.arr_s;
        if !steady {
            return Drive::Level(t.reference(c) != inv);
        }
        let (arr, ccr) = (t.arr_s as u64, t.ccr_s[c] as u64);
        // Interval of an active reference in counts from the period's start.
        let (period, start, len, pos) = if t.center() {
            (
                2 * arr,
                2 * arr - ccr.min(arr),
                2 * ccr.min(arr),
                if t.down { 2 * arr - t.cnt as u64 } else { t.cnt as u64 },
            )
        } else if t.down {
            let l = (ccr + 1).min(arr + 1);
            (arr + 1, arr + 1 - l, l, arr - t.cnt as u64)
        } else {
            (arr + 1, 0, ccr.min(arr + 1), t.cnt as u64)
        };
        let (mut start, mut len) = (start % period, len);
        if (t.ocm(c) == 7) != inv {
            (start, len) = ((start + len) % period, period - len);
        }
        let div = self.tdiv(i);
        let unit = (t.psc_s as u64 + 1) * div;
        let (p, mut s, mut h) = (period * unit, start * unit, len * unit);
        if paired && h != 0 && h != p {
            // The active edge of each half waits for the dead time.
            let dt = t.dead_time() * div;
            if h <= dt {
                return Drive::Level(pol);
            }
            if pol {
                // Active low: the falling edge is late, so high lasts longer.
                h = (h + dt).min(p);
            } else {
                s += dt;
                h -= dt;
            }
        }
        if h == 0 || h == p {
            return Drive::Level(h != 0);
        }
        // Cycle at which the current period began, as a phase.
        let began = t.at as i128 - (pos * unit + t.pres as u64 * div) as i128;
        Drive::Pwm {
            period: p,
            high: h,
            phase: (began + s as i128).rem_euclid(p as i128) as u64,
        }
    }

    /// Compare what the outputs do with what the board was told.
    pub fn tim_outputs(&mut self, i: usize) {
        let n = self.tim[i].n;
        for k in 0..7 {
            let d = self.tim_drive(i, k);
            let f = if k < 4 { k as u8 + 1 } else { CHN + k as u8 - 3 };
            let old = self.tim[i].out[k];
            let pending = self.tim[i].edge[k] != u64::MAX;
            if d == old && !pending && !matches!(d, Drive::Pwm { .. }) {
                continue;
            }
            self.tim[i].out[k] = d;
            if let Drive::Pwm { period, high, phase } = d {
                self.tim_wave(i, k, f, period, high, phase);
                continue;
            }
            self.tim[i].edge[k] = u64::MAX;
            self.refresh_signal(Dev::Tim, n, f);
        }
    }

    /// The bus clock changed: every waveform has to be reported again.
    pub fn tim_restate(&mut self, i: usize) {
        for d in &mut self.tim[i].out {
            if matches!(d, Drive::Pwm { .. }) {
                *d = Drive::Off;
            }
        }
        self.tim_outputs(i);
        self.tim_rearm(i);
    }

    /// Brings the pins of an output into step with a periodic waveform, until its next edge.
    fn tim_wave(&mut self, i: usize, k: usize, f: u8, period: u64, high: u64, phase: u64) {
        let n = self.tim[i].n;
        self.tim[i].edge[k] = if self.gpio.out_pin(Dev::Tim, n, f) == NO_PIN {
            u64::MAX
        } else {
            let into = (self.now as i128 - phase as i128).rem_euclid(period as i128) as u64;
            self.now + if into < high { high - into } else { period - into }
        };
        self.refresh_signal(Dev::Tim, n, f);
    }

    /// Present level of a timer output, for pads that show it.
    pub fn tim_level(&mut self, n: u8, f: u8) -> Option<bool> {
        let i = self.tim.iter().position(|t| t.n == n)?;
        let k = match f {
            1..=4 => f as usize - 1,
            9..=11 => f as usize - 5,
            _ => return None,
        };
        match self.tim_drive(i, k) {
            Drive::Off => None,
            Drive::Level(l) => Some(l),
            Drive::Pwm { period, high, phase } => {
                Some(((self.now as i128 - phase as i128).rem_euclid(period as i128) as u64) < high)
            }
        }
    }

    // ---- registers --------------------------------------------------------------------

    pub fn tim_read(&mut self, i: usize, off: u32) -> Option<u32> {
        self.tim_sync(i);
        let t = &mut self.tim[i];
        Some(match off {
            O_TIM_CR1 => t.cr1 & !TIM_CR1_DIR | if t.down { TIM_CR1_DIR } else { 0 },
            O_TIM_CR2 => t.cr2,
            O_TIM_SMCR if t.slave => t.smcr,
            O_TIM_DIER => t.dier,
            O_TIM_SR => t.sr,
            O_TIM_EGR => 0,
            O_TIM_CCMR1 if t.chans > 0 => t.ccmr[0],
            O_TIM_CCMR2 if t.chans > 2 => t.ccmr[1],
            O_TIM_CCER if t.chans > 0 => t.ccer,
            O_TIM_CNT => t.cnt,
            O_TIM_PSC => t.psc,
            O_TIM_ARR => t.arr,
            O_TIM_RCR if t.adv => t.rcr,
            O_TIM_CCR1..=O_TIM_CCR4 if (off - O_TIM_CCR1) as usize / 4 < t.chans => {
                let c = (off - O_TIM_CCR1) as usize / 4;
                // Reading a capture takes the flag with it.
                if t.ccs(c) != 0 {
                    t.sr &= !(TIM_SR_CC1IF << c);
                    let v = t.ccr[c];
                    self.tim_irq(i);
                    return Some(v);
                }
                t.ccr[c]
            }
            O_TIM_BDTR if t.adv => t.bdtr,
            O_TIM_DCR if t.chans > 2 => t.dcr,
            O_TIM_DMAR if t.chans > 2 => {
                let a = self.tim_burst(i);
                return self.tim_read(i, a);
            }
            O_TIM_OR if t.max == !0 || t.n == 11 => t.or,
            _ => return None,
        })
    }

    /// Register the DMA burst window points at, stepping to the next.
    fn tim_burst(&mut self, i: usize) -> u32 {
        let t = &mut self.tim[i];
        let a = (fld(t.dcr, TIM_DCR_DBA) + t.burst) * 4;
        t.burst = if t.burst >= fld(t.dcr, TIM_DCR_DBL) {
            0
        } else {
            t.burst + 1
        };
        a.min(O_TIM_DCR - 4)
    }

    pub fn tim_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        self.tim_sync(i);
        let t = &mut self.tim[i];
        let max = t.max;
        match off {
            O_TIM_CR1 => {
                let old = t.cr1;
                t.cr1 = v & if t.chans == 0 { 0x8f } else { 0x3ff };
                if !t.center() && t.updown && !(1..=3).contains(&t.sms()) {
                    t.down = v & TIM_CR1_DIR != 0;
                }
                if t.cr1 & TIM_CR1_ARPE == 0 && t.arr_s != t.arr {
                    t.arr_s = t.arr;
                }
                let en = t.cr1 & TIM_CR1_CEN != 0;
                if en != (old & TIM_CR1_CEN != 0) {
                    t.at = self.now;
                    if t.sms() != 6 && fld(t.cr2, TIM_CR2_MMS) == 1 {
                        self.tim_trgo_level(i, en);
                    }
                }
            }
            O_TIM_CR2 => {
                t.cr2 = v & if t.adv { 0x7ffd } else { 0xf8 };
                self.tim_com(i, false);
            }
            O_TIM_SMCR if t.slave => {
                t.smcr = v & 0xfff7;
                t.at = self.now;
                self.tim_gate_level(i);
            }
            O_TIM_DIER => {
                t.dier = v & 0x7fff;
                // A request still pending for a disabled source is withdrawn.
                let mut off = 0;
                if v & TIM_DIER_UDE == 0 {
                    off |= t.req_up;
                }
                for (c, request) in t.req_cc.iter().enumerate() {
                    if v >> (9 + c) & 1 == 0 {
                        off |= request;
                    }
                }
                self.dreq &= !off;
                self.tim_irq(i);
            }
            O_TIM_SR => {
                t.sr &= v;
                self.tim_irq(i);
            }
            O_TIM_EGR => self.tim_event(i, v),
            O_TIM_CCMR1 | O_TIM_CCMR2 if t.chans > ((off - O_TIM_CCMR1) / 2) as usize => {
                let h = ((off - O_TIM_CCMR1) / 4) as usize;
                t.ccmr[h] = v & 0xffff;
                self.tim_com(i, false);
                let t = &mut self.tim[i];
                for c in 2 * h..2 * h + 2 {
                    // Without preload the compare value is live.
                    if t.half(c) & 0xb == 0 {
                        t.ccr_s[c] = t.ccr[c];
                    }
                }
            }
            O_TIM_CCER if t.chans > 0 => {
                t.ccer = v & if t.adv { 0x3fff } else { 0xffff };
                self.tim_com(i, false);
            }
            O_TIM_CNT => t.cnt = v & max,
            O_TIM_PSC => t.psc = v & 0xffff,
            O_TIM_ARR => {
                t.arr = v & max;
                if t.cr1 & TIM_CR1_ARPE == 0 {
                    t.arr_s = t.arr;
                }
            }
            O_TIM_RCR if t.adv => t.rcr = v & 0xff,
            O_TIM_CCR1..=O_TIM_CCR4 if (off - O_TIM_CCR1) as usize / 4 < t.chans => {
                let c = (off - O_TIM_CCR1) as usize / 4;
                if t.ccs(c) == 0 {
                    t.ccr[c] = v & max;
                    if t.half(c) & 8 == 0 {
                        t.ccr_s[c] = t.ccr[c];
                    }
                }
            }
            O_TIM_BDTR if t.adv => {
                // LOCK freezes dead time and break setup, once written.
                let lock = if t.bdtr & TIM_BDTR_LOCK != 0 {
                    TIM_BDTR_DTG | TIM_BDTR_BKE | TIM_BDTR_BKP | TIM_BDTR_AOE | TIM_BDTR_LOCK
                } else {
                    0
                };
                t.bdtr = v & 0xffff & !lock | t.bdtr & lock;
            }
            O_TIM_DCR if t.chans > 2 => {
                t.dcr = v & 0x1f1f;
                t.burst = 0;
            }
            O_TIM_DMAR if t.chans > 2 => {
                let a = self.tim_burst(i);
                return self.tim_write(i, a, v);
            }
            O_TIM_OR if t.max == !0 || t.n == 11 => t.or = v,
            _ => return false,
        }
        self.tim_outputs(i);
        self.tim_rearm(i);
        true
    }

    /// Transfer the preloaded channel controls. With CCPC they wait for COM.
    fn tim_com(&mut self, i: usize, com: bool) {
        let t = &mut self.tim[i];
        if com || !t.adv || t.cr2 & TIM_CR2_CCPC == 0 {
            t.ccer_s = t.ccer;
            t.ccmr_s = t.ccmr;
        } else {
            // Only OCxM waits; input selection and preload bits are direct.
            for h in 0..2 {
                t.ccmr_s[h] = t.ccmr[h] & !0x7070 | t.ccmr_s[h] & 0x7070;
            }
        }
    }

    /// Current level of the selected trigger, when a slave mode is set up.
    fn tim_gate_level(&mut self, i: usize) {
        let t = &self.tim[i];
        if t.sms() != 5 {
            return;
        }
        let pol = |c: usize| t.ccer >> (4 * c + 1) & 1 != 0;
        let g = match t.ts() {
            5 => t.ti[0] != pol(0),
            6 => t.ti[1] != pol(1),
            7 => t.etr,
            _ => {
                let src = t.trgi_source();
                self.tim
                    .iter()
                    .find(|m| Some(m.n) == src)
                    .is_some_and(|m| match fld(m.cr2, TIM_CR2_MMS) {
                        1 => m.cr1 & TIM_CR1_CEN != 0,
                        k @ 4..=7 => m.reference(k as usize - 4),
                        _ => false,
                    })
            }
        };
        self.tim[i].gate = g;
    }

    fn tim_event(&mut self, i: usize, v: u32) {
        if v & TIM_EGR_UG != 0 {
            self.tim_restart(i, false);
        }
        for c in 0..self.tim[i].chans {
            if v & TIM_EGR_CC1G << c != 0 {
                if self.tim[i].ccs(c) != 0 {
                    self.tim_capture(i, c, false);
                } else {
                    let t = &mut self.tim[i];
                    t.sr |= TIM_SR_CC1IF << c;
                    if t.dier >> (9 + c) & 1 != 0 {
                        self.dreq |= t.req_cc[c];
                    }
                }
            }
        }
        if self.tim[i].adv && v & TIM_EGR_COMG != 0 {
            self.tim_com(i, true);
            let t = &mut self.tim[i];
            t.sr |= TIM_SR_COMIF;
            if t.dier & TIM_DIER_COMDE != 0 {
                self.dreq |= t.req_com;
            }
        }
        if v & TIM_EGR_TG != 0 && self.tim[i].slave {
            self.tim_trigger(i, true, true);
        }
        if self.tim[i].adv && v & TIM_EGR_BG != 0 {
            self.tim_break(i);
        }
        self.tim_irq(i);
    }
}

impl Bus {
    /// A DMA burst through this DMAR address has registers left to serve, so
    /// the timer's request stays up.
    pub fn tim_bursting(&self, addr: u32) -> bool {
        self.slots
            .iter()
            .any(|s| s.info.kind == Kind::Tim && addr == s.base + O_TIM_DMAR && self.tim[s.i].burst != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TIM3 of an F405, PWM mode 1 with preload, period 20, compare value 0 at
    /// first. A new value must not see a match in the very wrap that puts it in
    /// force: a DMA that feeds DShot bits would lose one.
    #[test]
    fn one_compare_match_for_each_preloaded_value() {
        let part = &crate::part::F405RG;
        let mut b = Bus::new(part, Bus::memory(part).1);
        let i = b.tim.iter().position(|t| t.n == 3).unwrap();
        // CCMR1: OC1M 110, OC1PE. CCER: CC1E.
        for (off, v) in [
            (0x2c, 19),
            (0x18, 6 << 4 | 1 << 3),
            (0x20, 1),
            (0x14, 1),
            (0x10, 0),
            (0x00, 1),
        ] {
            assert!(b.tim_write(i, off, v));
        }
        let start = b.now;
        let mut seen = vec![];
        for t in 1..=100 {
            b.now = start + t;
            if t == 30 {
                b.tim_write(i, 0x34, 14);
            }
            b.tim_sync(i);
            if b.tim_read(i, 0x10).unwrap() & TIM_SR_CC1IF != 0 {
                seen.push(t);
                b.tim_write(i, 0x10, 0);
            }
        }
        // At 0 while the value is 0, at 14 from the period on that uses it.
        assert_eq!(seen, [20, 54, 74, 94]);
    }
}
