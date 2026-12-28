//! Always-on functions both chips share behind different registers: the slow
//! counter, the RTC watchdog and the brownout detector.

use crate::misc::Analog;
use crate::sleep::Wake;
use crate::sys::{ticks, when, Scope, Source, Sys};
use silicon::time::{Ps, US};

/// Counter on the slow clock that keeps running through every sleep.
#[derive(Default)]
pub struct SlowTimer {
    base: u64,
    at: Ps,
}

impl SlowTimer {
    pub fn count(&self, s: &Sys) -> u64 {
        (self.base + ticks(s.now - self.at, s.hz.slow)) & 0xffff_ffff_ffff
    }
    /// Keep the count when the slow clock is about to change.
    pub fn rebase(&mut self, s: &Sys) {
        self.base = self.count(s);
        self.at = s.now;
    }
    pub fn zero(&mut self, s: &Sys) {
        (self.base, self.at) = (0, s.now);
    }
    /// When the counter reaches `target`; at once if it is already past.
    pub fn when(&self, s: &Sys, target: u64) -> Ps {
        (self.at + when(target.saturating_sub(self.base), s.hz.slow)).max(s.now)
    }
}

/// Settings of the RTC watchdog, decoded from the registers of either chip.
#[derive(Clone, Copy, Default)]
pub struct WdtCfg {
    pub en: bool,
    pub flashboot: bool,
    pub pause_in_sleep: bool,
    pub cpu_reset: bool,
    pub action: [u32; 4],
    pub hold: [u32; 4],
}

#[derive(Default)]
pub struct Rwdt {
    stage: usize,
    start: Ps,
    /// Standing still since then.
    paused: Option<Ps>,
}

impl Rwdt {
    fn limit(&self, c: &WdtCfg, delay_sel: u32) -> Option<u64> {
        if c.en {
            // eFuse WDT_DELAY_SEL stretches the first stage.
            let shift = if self.stage == 0 { 1 + delay_sel } else { 0 };
            return Some((c.hold[self.stage] as u64) << shift);
        }
        // During flash boot stage 0 runs even if the watchdog is off.
        c.flashboot.then_some((c.hold[0] as u64) << (1 + delay_sel))
    }

    pub fn feed(&mut self, s: &mut Sys, c: &WdtCfg, delay_sel: u32) {
        self.stage = 0;
        self.start = s.now;
        self.arm(s, c, delay_sel, false);
    }

    pub fn arm(&mut self, s: &mut Sys, c: &WdtCfg, delay_sel: u32, asleep: bool) {
        let pause = asleep && c.pause_in_sleep;
        if pause {
            self.paused.get_or_insert(s.now);
        } else if let Some(t) = self.paused.take() {
            self.start += s.now - t.max(self.start);
        }
        match self.limit(c, delay_sel) {
            Some(n) if !pause => {
                let t = self.start + when(n, s.hz.slow);
                s.at(Source::RtcWdt, t.max(s.now));
            }
            _ => s.cancel(Source::RtcWdt),
        }
    }

    /// A stage ran out. Returns true if its interrupt has to be raised.
    pub fn fire(&mut self, s: &mut Sys, c: &WdtCfg, delay_sel: u32) -> bool {
        let act = if c.en { c.action[self.stage] } else { 3 };
        self.stage = (self.stage + 1) & 3;
        self.start = s.now;
        self.arm(s, c, delay_sel, false);
        match act {
            1 => return true,
            2 if c.cpu_reset => s.ask_reset(Scope::Cpu, 0x0d),
            3 => s.ask_reset(Scope::Core, 0x09),
            4 => s.ask_reset(Scope::System, 0x10),
            _ => {}
        }
        false
    }
}

/// Brownout detector settings.
#[derive(Clone, Copy, Default)]
pub struct BodCfg {
    pub en: bool,
    /// Volts at which it triggers.
    pub level: f64,
    pub int_wait: u32,
    pub rst_wait: u32,
    pub rst_en: bool,
    /// Reset the whole chip, not only the digital core.
    pub chip: bool,
    /// Analog path: resets without waiting.
    pub ana: bool,
}

pub struct Bod {
    pub volts: f64,
    since: Option<Ps>,
    raised: bool,
}

impl Default for Bod {
    fn default() -> Self {
        Bod {
            volts: 0.0,
            since: None,
            raised: false,
        }
    }
}

/// The comparator needs this much more to release than to trigger.
const HYST: f64 = 0.05;

impl Bod {
    pub fn low(&self) -> bool {
        self.since.is_some()
    }

    /// Supply or settings changed.
    pub fn update(&mut self, s: &mut Sys, c: &BodCfg) {
        let limit = c.level + if self.since.is_some() { HYST } else { 0.0 };
        if !(c.en || c.ana) || self.volts >= limit {
            self.since = None;
            self.raised = false;
            return s.cancel(Source::Brownout);
        }
        if self.since.is_none() {
            self.since = Some(s.now);
            self.raised = false;
        }
        self.arm(s, c);
    }

    fn arm(&mut self, s: &mut Sys, c: &BodCfg) {
        let Some(t0) = self.since else {
            return s.cancel(Source::Brownout);
        };
        let t = if c.ana {
            t0 + US
        } else if !self.raised {
            t0 + when(c.int_wait as u64 + 1, s.hz.slow)
        } else if c.rst_en {
            t0 + when(c.rst_wait as u64 + 1, s.hz.slow)
        } else {
            return s.cancel(Source::Brownout);
        };
        s.at(Source::Brownout, t.max(s.now));
    }

    /// Returns true if the interrupt has to be raised.
    pub fn fire(&mut self, s: &mut Sys, c: &BodCfg) -> bool {
        if self.since.is_none() {
            return false;
        }
        if c.ana || self.raised {
            let scope = if c.chip || c.ana { Scope::System } else { Scope::Core };
            s.ask_reset(scope, 0x0f);
            self.raised = false;
            self.since = Some(s.now);
            return false;
        }
        self.raised = true;
        self.arm(s, c);
        true
    }

    pub fn clear(&mut self) {
        self.since = None;
        self.raised = false;
    }
}

/// The always-on domain and the clock tree as `Bus` sees them, whatever the
/// registers look like.
pub trait Domain {
    fn reset(&mut self, s: &mut Sys, scope: Scope, reason: u8);
    /// Work out every clock from the registers.
    fn clocks(&self, s: &mut Sys);
    fn timer(&mut self) -> &mut SlowTimer;
    /// The alarm has gone off.
    fn alarmed(&self) -> bool;
    fn fire_timer(&mut self, s: &mut Sys);
    fn arm_wdt(&mut self, s: &mut Sys);
    fn fire_wdt(&mut self, s: &mut Sys);
    fn set_wdt_delay(&mut self, sel: u32);
    fn bod(&mut self) -> &mut Bod;
    fn update_bod(&mut self, s: &mut Sys, a: &Analog);
    fn fire_bod(&mut self, s: &mut Sys, a: &Analog);
    /// Pads frozen by a hold function.
    fn held(&self) -> u32;
    /// Low-power pads that ask for a wake-up now.
    fn rtc_pads(&self, level: &dyn Fn(u8) -> bool) -> u32;
    fn set_wake_pads(&mut self, pads: u32);
    fn fall_asleep(&mut self, s: &mut Sys);
    fn rejected(&mut self, s: &mut Sys, w: &Wake);
    fn woke(&mut self, s: &mut Sys, w: &Wake);
}
