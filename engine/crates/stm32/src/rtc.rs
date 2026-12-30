//! Real-time clocks: the 32-bit seconds counter of the F1 and the BCD calendar
//! of the F4 with alarms, wake-up timer, backup registers and backup SRAM.
//! Time is computed from the input clock when somebody looks.

use crate::bus::{fld, td, Bus};
use crate::exti;
use crate::part::Part;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;

pub struct Rtc {
    f4: bool,
    /// Input clock in millihertz.
    mhz: u64,
    /// Time at which `ticks` input clocks had gone by.
    base: Ps,
    ticks: u64,
    // F1.
    crh: u32,
    crl: u32,
    prl: u32,
    alr: u32,
    cnt: u32,
    busy: Ps,
    // F4.
    cr: u32,
    isr: u32,
    prer: u32,
    wutr: u32,
    alarm: [u32; 2],
    alarm_ss: [u32; 2],
    calr: u32,
    tafcr: u32,
    /// Seconds since 1 January 2000; `ticks` counts within the second.
    secs: u64,
    /// Calendar latched by a read of SSR or TR until DR is read.
    latch: Option<(u64, u32)>,
    wpr: u8,
    wut_base: Ps,
    pub bkp: [u32; 20],
    pub ram: Box<[u8; 4096]>,
}

const ISR_ALRF: [u32; 2] = [1 << 8, 1 << 9];
const ISR_WUTF: u32 = 1 << 10;
const ISR_INIT: u32 = 1 << 7;
const ISR_INITF: u32 = 1 << 6;
const ISR_RSF: u32 = 1 << 5;
const ISR_INITS: u32 = 1 << 4;

impl Rtc {
    pub fn new(part: &'static Part) -> Rtc {
        Rtc {
            f4: part.f4(),
            mhz: 0,
            base: 0,
            ticks: 0,
            crh: 0,
            crl: 0x20,
            prl: 0x8000,
            alr: !0,
            cnt: 0,
            busy: 0,
            cr: 0,
            isr: 7,
            prer: 0x007f_00ff,
            wutr: 0xffff,
            alarm: [0; 2],
            alarm_ss: [0; 2],
            calr: 0,
            tafcr: 0,
            secs: 0,
            latch: None,
            wpr: 0,
            wut_base: 0,
            bkp: [0; 20],
            ram: Box::new([0; 4096]),
        }
    }
    /// Input clocks per second of the calendar or counter.
    fn period(&self) -> u64 {
        if self.f4 {
            ((self.prer >> 16 & 0x7f) as u64 + 1) * ((self.prer & 0x7fff) as u64 + 1)
        } else {
            self.prl as u64 + 1
        }
    }
    fn after(&self, clocks: u64) -> Ps {
        self.base + (clocks as u128 * 1_000_000_000_000_000 / self.mhz.max(1) as u128) as u64 + 1
    }
}

fn bcd(v: u32) -> u32 {
    (v / 10) << 4 | (v % 10)
}
fn dec(v: u32) -> u32 {
    (v >> 4) * 10 + (v & 15)
}
/// (year since 2000, month, day, weekday with Monday = 1) of a day number.
fn date(days: u64) -> (u32, u32, u32, u32) {
    let week = ((days + 5) % 7) as u32 + 1;
    let (mut y, mut d) = (0, days as u32);
    loop {
        let n = if y % 4 == 0 { 366 } else { 365 };
        if d < n {
            break;
        }
        (y, d) = (y + 1, d - n);
    }
    let len = |m: u32| [31, 28 + (y % 4 == 0) as u32, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize];
    let mut m = 0;
    while d >= len(m) {
        d -= len(m);
        m += 1;
    }
    (y % 100, m + 1, d + 1, week)
}
fn days(y: u32, m: u32, d: u32) -> u64 {
    (0..36_525)
        .find(|n| {
            let x = date(*n);
            (x.0, x.1, x.2) == (y, m, d)
        })
        .unwrap_or(0)
}

impl Bus {
    /// The backup domain was reset.
    pub fn rtc_backup_reset(&mut self) {
        let ram = std::mem::replace(&mut self.rtc.ram, Box::new([0; 4096]));
        self.rtc = Rtc {
            ram,
            ..Rtc::new(self.part)
        };
        for i in 0..3 {
            self.disarm_ps(td::RTC + i);
        }
        self.rtc_clock();
    }
    /// The input clock was chosen, started or stopped.
    pub fn rtc_clock(&mut self) {
        self.rtc_sync();
        self.rtc.mhz = (self.rtc_hz() * 1000.0) as u64;
        self.rtc.base = self.ps();
        self.rtc_arm();
    }

    fn rtc_sync(&mut self) {
        let t = self.ps();
        let r = &mut self.rtc;
        if r.mhz == 0 || r.f4 && r.isr & ISR_INITF != 0 {
            r.base = t;
            return;
        }
        let n = (t.saturating_sub(r.base) as u128 * r.mhz as u128 / 1_000_000_000_000_000) as u64;
        if n == 0 {
            return;
        }
        // Keep the fraction of a clock in `base`.
        r.base += (n as u128 * 1_000_000_000_000_000).div_ceil(r.mhz as u128) as u64;
        r.base = r.base.min(t);
        let all = r.ticks + n;
        let p = r.period();
        r.ticks = all % p;
        let secs = all / p;
        if secs == 0 {
            return;
        }
        if r.f4 {
            r.secs += secs;
            return;
        }
        let old = r.cnt;
        r.cnt = old.wrapping_add(secs as u32);
        r.crl |= RTC_CRL_SECF;
        if old as u64 + secs > u32::MAX as u64 {
            r.crl |= RTC_CRL_OWF;
        }
        // The alarm comes at the end of the second it names.
        let hit = u64::from(r.alr.wrapping_sub(old)) < secs;
        if hit && r.crl & RTC_CRL_ALRF == 0 {
            r.crl |= RTC_CRL_ALRF;
            self.exti_edge(exti::RTC_ALARM, true);
            self.exti_edge(exti::RTC_ALARM, false);
        }
        self.rtc_flags();
    }

    fn rtc_flags(&mut self) {
        if self.rtc.f4 {
            return;
        }
        let on = self.rtc.crl & self.rtc.crh & 7 != 0;
        if let Some(v) = self.d.irq("RTC") {
            self.set_irq(v, on);
        }
    }

    /// Calendar second at which alarm `a` next matches, after `from`.
    fn rtc_alarm(&self, a: usize, from: u64) -> Option<u64> {
        let v = self.rtc.alarm[a];
        let (s, m, h) = (dec(v & 0x7f), dec(v >> 8 & 0x7f), dec(v >> 16 & 0x3f));
        let any = |b: u32| v >> b & 1 != 0;
        for day in from / 86_400..from / 86_400 + 63 {
            let d = date(day);
            let ok = any(31)
                || if any(30) {
                    d.3 == v >> 24 & 15
                } else {
                    d.2 == dec(v >> 24 & 0x3f)
                };
            if !ok {
                continue;
            }
            for hh in (0..24).filter(|x| any(23) || *x == h) {
                if day * 86_400 + hh as u64 * 3600 + 3599 <= from {
                    continue;
                }
                for mm in (0..60).filter(|x| any(15) || *x == m) {
                    for ss in (0..60).filter(|x| any(7) || *x == s) {
                        let t = day * 86_400 + hh as u64 * 3600 + mm as u64 * 60 + ss as u64;
                        if t > from {
                            return Some(t);
                        }
                    }
                }
            }
        }
        None
    }

    fn rtc_arm(&mut self) {
        for i in 0..3 {
            self.disarm_ps(td::RTC + i);
        }
        let r = &self.rtc;
        if r.mhz == 0 {
            return;
        }
        let p = r.period();
        if !r.f4 {
            // Every second if somebody listens; otherwise up to the alarm.
            let secs = if r.crh & 5 != 0 {
                1
            } else {
                r.alr.wrapping_sub(r.cnt) as u64 + 1
            };
            if r.crh != 0 || self.exti.watch >> exti::RTC_ALARM & 1 != 0 {
                let t = r.after(secs * p - r.ticks);
                self.arm_ps(td::RTC, t);
            }
            return;
        }
        if r.isr & ISR_INITF != 0 {
            return;
        }
        for a in 0..2 {
            if self.rtc.cr >> (8 + a) & 1 != 0 {
                if let Some(s) = self.rtc_alarm(a, self.rtc.secs) {
                    let r = &self.rtc;
                    let t = r.after((s - r.secs) * p - r.ticks);
                    self.arm_ps(td::RTC + a, t);
                }
            }
        }
        if self.rtc.cr & RTC_CR_WUTE != 0 {
            let (t, len) = (self.rtc.wut_base, self.rtc_wut());
            self.arm_ps(td::RTC + 2, t + len);
        }
    }
    /// Period of the wake-up timer.
    fn rtc_wut(&self) -> Ps {
        let r = &self.rtc;
        let n = (r.wutr & 0xffff) as u128 + 1;
        let clocks = match r.cr & 7 {
            k @ 0..=3 => n * (16 >> k) as u128,
            4 | 5 => n * r.period() as u128,
            _ => (n + 0x1_0000) * r.period() as u128,
        };
        (clocks * 1_000_000_000_000_000 / r.mhz.max(1) as u128) as u64
    }

    pub fn rtc_due(&mut self, i: usize, t: Ps) {
        self.rtc_sync();
        if self.rtc.f4 {
            let r = &mut self.rtc;
            let line = if i < 2 {
                r.isr |= ISR_ALRF[i];
                (r.cr >> (12 + i) & 1 != 0).then_some(exti::RTC_ALARM)
            } else {
                r.wut_base = t;
                r.isr |= ISR_WUTF;
                (r.cr & RTC_CR_WUTIE != 0).then_some(exti::RTC_WAKE)
            };
            if let Some(l) = line {
                self.exti_edge(l, true);
                self.exti_edge(l, false);
            }
        }
        self.rtc_arm();
    }

    /// An alarm or wake-up event has happened, which ends standby.
    pub fn rtc_alarmed(&self) -> bool {
        let r = &self.rtc;
        if r.f4 {
            (0..2).any(|a| r.isr & ISR_ALRF[a] != 0 && r.cr >> (12 + a) & 1 != 0)
                || r.isr & ISR_WUTF != 0 && r.cr & RTC_CR_WUTIE != 0
        } else {
            r.crl & RTC_CRL_ALRF != 0
        }
    }

    fn rtc_locked(&mut self) -> bool {
        if self.pwr_backup_open() {
            return false;
        }
        self.find(Severity::Warning, "backup-locked", 2, "RM0008 5.1.2 / RM0090 5.1.2: PWR_CR DBP", |_| "an RTC register was written while the backup domain is write-protected (PWR_CR DBP = 0); the write is ignored".into());
        true
    }

    pub fn rtc_read(&mut self, off: u32) -> Option<u32> {
        self.rtc_sync();
        let now = self.ps();
        let r = &mut self.rtc;
        if !r.f4 {
            let div = r.prl as u64 - r.ticks.min(r.prl as u64);
            return Some(match off {
                0x00 => r.crh,
                // Writes take three RTC clocks to arrive.
                0x04 => r.crl & !0x20 | if now >= r.busy { 0x20 } else { 0 } | if r.mhz != 0 { RTC_CRL_RSF } else { 0 },
                0x08 | 0x0c => 0,
                0x10 => (div >> 16) as u32 & 15,
                0x14 => div as u32 & 0xffff,
                0x18 => r.cnt >> 16,
                0x1c => r.cnt & 0xffff,
                0x20 => r.alr >> 16,
                0x24 => r.alr & 0xffff,
                _ => return None,
            });
        }
        let s = (r.prer & 0x7fff) as u64;
        let ss = (s - (r.ticks / ((r.prer >> 16 & 0x7f) as u64 + 1)).min(s)) as u32;
        let live = if r.cr & RTC_CR_BYPSHAD != 0 {
            (r.secs, ss)
        } else {
            r.latch.unwrap_or((r.secs, ss))
        };
        Some(match off {
            0x00 | 0x28 => {
                r.latch = Some(live);
                if off == 0x28 {
                    return Some(live.1);
                }
                let t = (live.0 % 86_400) as u32;
                bcd(t / 3600) << 16 | bcd(t / 60 % 60) << 8 | bcd(t % 60)
            }
            0x04 => {
                r.latch = None;
                let (y, m, d, w) = date(live.0 / 86_400);
                bcd(y) << 16 | w << 13 | bcd(m) << 8 | bcd(d)
            }
            0x08 => r.cr,
            0x0c => {
                r.isr
                    | 7
                    | if r.mhz != 0 || r.isr & ISR_INITF != 0 {
                        ISR_RSF
                    } else {
                        0
                    }
            }
            0x10 => r.prer,
            0x14 => r.wutr,
            0x1c | 0x20 => r.alarm[(off as usize - 0x1c) / 4],
            0x24 => 0,
            0x3c => r.calr,
            0x40 => r.tafcr,
            0x44 | 0x48 => r.alarm_ss[(off as usize - 0x44) / 4],
            0x50..=0x9c => r.bkp[(off as usize - 0x50) / 4],
            0x30..=0x38 => 0,
            _ => return None,
        })
    }

    pub fn rtc_write(&mut self, off: u32, v: u32) -> bool {
        self.rtc_sync();
        if self.rtc_locked() {
            return true;
        }
        let t = self.ps();
        let r = &mut self.rtc;
        if !r.f4 {
            let v = v & 0xffff;
            let cnf = r.crl & RTC_CRL_CNF != 0;
            if let Some(wait) = 3_000_000_000_000_000u64.checked_div(r.mhz) {
                r.busy = t + wait;
            }
            match off {
                0x00 => r.crh = v & 7,
                0x04 => {
                    // Flags clear when written with 0.
                    r.crl = r.crl & v & 0xf | v & RTC_CRL_CNF;
                }
                0x08..=0x24 if !cnf => {
                    self.find(
                        Severity::Warning,
                        "rtc-config",
                        0,
                        "RM0008 18.3.4: configuring RTC registers",
                        |_| "an RTC register was written without setting CNF first; the write is ignored".into(),
                    );
                    return true;
                }
                0x08 => r.prl = r.prl & 0xffff | (v & 15) << 16,
                0x0c => r.prl = r.prl & 0xf_0000 | v,
                0x18 => r.cnt = r.cnt & 0xffff | v << 16,
                0x1c => r.cnt = r.cnt & 0xffff_0000 | v,
                0x20 => r.alr = r.alr & 0xffff | v << 16,
                0x24 => r.alr = r.alr & 0xffff_0000 | v,
                _ => return false,
            }
            self.rtc_flags();
            self.rtc_arm();
            return true;
        }
        // The key sequence opens everything but the backup registers.
        if off == 0x24 {
            r.wpr = match (r.wpr, v & 0xff) {
                (_, 0xca) => 1,
                (1, 0x53) => 2,
                _ => 0,
            };
            return true;
        }
        if (0x50..=0x9c).contains(&off) {
            r.bkp[(off as usize - 0x50) / 4] = v;
            return true;
        }
        if off != 0x0c && off != 0x40 && r.wpr != 2 {
            self.find(
                Severity::Warning,
                "rtc-key",
                0,
                "RM0090 26.3.5: RTC register write protection",
                |_| "an RTC register was written without the key sequence in RTC_WPR; the write is ignored".into(),
            );
            return true;
        }
        let init = r.isr & ISR_INITF != 0;
        match off {
            0x00 if init => {
                let h = dec(v >> 16 & 0x3f) + if v >> 22 & 1 != 0 { 12 } else { 0 };
                let s = h * 3600 + dec(v >> 8 & 0x7f) * 60 + dec(v & 0x7f);
                r.secs = r.secs / 86_400 * 86_400 + s as u64;
                r.ticks = 0;
                r.isr |= ISR_INITS;
            }
            0x04 if init => {
                let d = days(dec(v >> 16 & 0xff), dec(v >> 8 & 0x1f), dec(v & 0x3f));
                r.secs = d * 86_400 + r.secs % 86_400;
                r.isr |= ISR_INITS;
            }
            0x10 if init => r.prer = v & 0x007f_7fff,
            0x00 | 0x04 | 0x10 => {}
            0x08 => {
                let was = r.cr;
                r.cr = v & 0x00ff_ffff & !(3 << 16);
                if v & 0x40 != 0 {
                    self.find(Severity::Warning, "unmodelled-register", 0x400, "not modelled", |_| {
                        "the RTC is set to 12-hour format; this model keeps 24-hour time".into()
                    });
                }
                let r = &mut self.rtc;
                if r.cr & !was & RTC_CR_WUTE != 0 {
                    r.wut_base = t;
                }
                // Daylight saving: one hour on or back.
                if v >> 16 & 1 != 0 {
                    r.secs += 3600;
                }
                if v >> 17 & 1 != 0 {
                    r.secs = r.secs.saturating_sub(3600);
                }
                let g = |c: bool, m: u32| if c { m } else { 0 };
                // Write-allowed flags follow the enables.
                r.isr = r.isr & !7 | g(r.cr & 0x100 == 0, 1) | g(r.cr & 0x200 == 0, 2) | g(r.cr & 0x400 == 0, 4);
            }
            0x0c => {
                r.isr &= v | !0x3f20;
                if v & ISR_INIT != 0 {
                    r.isr |= ISR_INIT | ISR_INITF;
                } else {
                    r.isr &= !(ISR_INIT | ISR_INITF);
                }
                r.base = t;
            }
            0x14 => r.wutr = v & 0xffff,
            0x1c | 0x20 => r.alarm[(off as usize - 0x1c) / 4] = v,
            0x3c => r.calr = v & 0xe1ff,
            0x40 => r.tafcr = v,
            0x44 | 0x48 => {
                r.alarm_ss[(off as usize - 0x44) / 4] = v & 0x0f00_7fff;
                if fld(v, 0x0f00_0000) != 0 {
                    self.find(Severity::Warning, "unmodelled-register", 0x401, "not modelled", |_| {
                        "an RTC alarm compares sub-seconds; this model fires it at the full second".into()
                    });
                }
            }
            _ => return false,
        }
        self.rtc_arm();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        // 1 January 2000 was a Saturday, 29 February 2024 a Thursday.
        assert_eq!(date(0), (0, 1, 1, 6));
        assert_eq!(date(days(24, 2, 29)), (24, 2, 29, 4));
        assert_eq!(date(days(24, 2, 29) + 1), (24, 3, 1, 5));
        assert_eq!(date(days(99, 12, 31)), (99, 12, 31, 4));
    }
}
