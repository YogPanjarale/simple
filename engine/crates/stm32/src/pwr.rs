//! Power control, backup registers and the two watchdogs.

use crate::base::ResetCause;
use crate::bus::{cd, fld, td, Ask, Bus};
use crate::exti;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;
use silicon::time::SEC;

#[derive(Default)]
pub struct Pwr {
    cr: u32,
    wuf: bool,
    sbf: bool,
    pvdo: bool,
    ewup: bool,
    bre: bool,
}

#[derive(Default)]
pub struct Bkp {
    dr: [u16; 11],
    rtccr: u32,
    cr: u32,
    csr: u32,
}

#[derive(Default)]
pub struct Iwdg {
    pr: u32,
    rlr: u32,
    open: bool,
    pub running: bool,
    /// The registers live in the LSI domain; until then they read as busy.
    pr_busy: Ps,
    rlr_busy: Ps,
}

#[derive(Default)]
pub struct Wwdg {
    cr: u32,
    cfr: u32,
    ewif: bool,
    /// Cycle at which the counter had the value in `cr`.
    at: u64,
    /// The last watchdog reset came from here.
    pub fired: bool,
}

impl Bus {
    // ---- PWR -----------------------------------------------------------------

    pub fn pwr_reset(&mut self, power: bool) {
        let (wuf, sbf, ewup) = (self.pwr.wuf, self.pwr.sbf, self.pwr.ewup);
        let base = self.d.base("PWR").unwrap_or(0);
        let mut cr = self.d.regs.get(&base).map_or(0, |r| r.reset);
        if self.part.f4() {
            // RM0090 5.4.1 and RM0383 5.4.1 give 0x4000 and 0x8000; the SVD says 0.
            cr = if self.part.max_hclk > 100_000_000 {
                0x4000
            } else {
                0x8000
            };
        }
        self.pwr = Pwr {
            cr,
            ..Default::default()
        };
        if !power {
            (self.pwr.wuf, self.pwr.sbf, self.pwr.ewup) = (wuf, sbf, ewup);
        }
        self.pvd();
    }
    /// Back from standby: the flags say so.
    pub fn pwr_woke(&mut self) {
        self.pwr.wuf = true;
        self.pwr.sbf = true;
    }
    pub fn pwr_backup_open(&self) -> bool {
        self.pwr.cr & PWR_CR_DBP != 0
    }
    /// SLEEPDEEP means standby rather than stop.
    pub fn pwr_standby(&self) -> bool {
        self.pwr.cr & PWR_CR_PDDS != 0
    }
    pub fn pwr_lpds(&self) -> bool {
        self.pwr.cr & PWR_CR_LPDS != 0
    }
    /// The core supply is too low for this HCLK.
    pub fn pwr_scale_problem(&self, hclk: u32) -> Option<String> {
        if !self.part.f4() {
            return None;
        }
        let f407 = self.part.max_hclk > 100_000_000;
        let max = match (f407, self.pwr.cr >> 14 & 3) {
            (true, v) => {
                if v & 1 != 0 {
                    168
                } else {
                    144
                }
            }
            (false, 3) => 100,
            (false, 2) => 84,
            (false, 1) => 64,
            (false, _) => 84,
        };
        (hclk > max * 1_000_000).then(|| {
            format!(
                "HCLK is {:.0} MHz but the regulator scale in PWR_CR VOS allows {max} MHz",
                hclk as f64 / 1e6
            )
        })
    }

    /// Programmable voltage detector.
    pub fn pvd(&mut self) {
        let p = &self.pwr;
        let lvl = fld(p.cr, PWR_CR_PLS) as usize;
        let th = if self.part.f4() {
            [2.0, 2.1, 2.3, 2.5, 2.6, 2.7, 2.8, 2.9][lvl]
        } else {
            2.2 + 0.1 * lvl as f32
        };
        // 100 mV hysteresis around the falling threshold.
        let th = if p.pvdo { th + 0.05 } else { th - 0.05 };
        let low = p.cr & PWR_CR_PVDE != 0 && self.volts[0] < th;
        if low != p.pvdo {
            self.pwr.pvdo = low;
            self.exti_edge(exti::PVD, low);
        }
    }

    pub fn wakeup_pin(&mut self, high: bool) {
        if self.pwr.ewup && high {
            self.pwr.wuf = true;
            self.end = true;
        }
    }
    pub fn pwr_wuf(&self) -> bool {
        self.pwr.wuf
    }

    pub fn pwr_read(&mut self, off: u32) -> Option<u32> {
        let p = &self.pwr;
        Some(match off {
            O_PWR_CR => p.cr,
            O_PWR_CSR => {
                p.wuf as u32 | (p.sbf as u32) << 1 | (p.pvdo as u32) << 2 | (p.ewup as u32) << 8
                    // Regulators settle long before software looks.
                    | if self.part.f4() { PWR_CSR_VOSRDY | (p.bre as u32) << 9 | (p.bre as u32) << 3 } else { 0 }
            }
            _ => return None,
        })
    }
    pub fn pwr_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_PWR_CR => {
                if v & PWR_CR_CWUF != 0 {
                    self.pwr.wuf = false;
                }
                if v & PWR_CR_CSBF != 0 {
                    self.pwr.sbf = false;
                }
                let known = self
                    .d
                    .regs
                    .get(&self.d.base("PWR").unwrap_or(0))
                    .map_or(!0, |r| r.known)
                    | if self.part.f4() { 0xc000 } else { 0 };
                self.pwr.cr = v & known & !(PWR_CR_CWUF | PWR_CR_CSBF);
                self.pvd();
                self.clock_check();
            }
            O_PWR_CSR => {
                self.pwr.ewup = v & PWR_CSR_EWUP != 0;
                self.pwr.bre = self.part.f4() && v & (1 << 9) != 0;
            }
            _ => return false,
        }
        true
    }

    // ---- BKP (F1) --------------------------------------------------------------

    pub fn bkp_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_BKP_DR1..=O_BKP_DR10 if off & 3 == 0 => self.bkp.dr[(off / 4) as usize] as u32,
            O_BKP_RTCCR => self.bkp.rtccr,
            O_BKP_CR => self.bkp.cr,
            O_BKP_CSR => self.bkp.csr,
            _ => return None,
        })
    }
    pub fn bkp_write(&mut self, off: u32, v: u32) -> bool {
        if off > O_BKP_CSR {
            return false;
        }
        if !self.pwr_backup_open() {
            self.find(Severity::Warning, "backup-locked", 1, "RM0008 5.1.2: PWR_CR DBP", |_| "a backup register was written while the backup domain is write-protected (PWR_CR DBP = 0); the write is ignored".into());
            return true;
        }
        match off {
            O_BKP_DR1..=O_BKP_DR10 if off & 3 == 0 => self.bkp.dr[(off / 4) as usize] = v as u16,
            O_BKP_RTCCR => self.bkp.rtccr = v & 0x3ff,
            O_BKP_CR => self.bkp.cr = v & 3,
            O_BKP_CSR => self.bkp.csr = v & 4,
            _ => return false,
        }
        true
    }

    // ---- IWDG --------------------------------------------------------------------

    pub fn iwdg_reset(&mut self) {
        self.iwdg = Iwdg {
            rlr: 0xfff,
            ..Default::default()
        };
        self.disarm_ps(td::IWDG);
    }
    pub fn iwdg_start(&mut self) {
        self.iwdg.running = true;
        self.rcc_lsi_on();
        self.iwdg_feed();
    }
    fn iwdg_feed(&mut self) {
        if self.iwdg.running {
            let ticks = (self.iwdg.rlr as u64 + 1) * (4u64 << self.iwdg.pr.min(6));
            let t = self.ps() + ticks * SEC / self.rcc.lsi_hz as u64;
            self.arm_ps(td::IWDG, t);
        }
    }
    pub fn iwdg_due(&mut self) {
        self.wwdg.fired = false;
        self.ask(Ask::Reset(ResetCause::Watchdog));
    }
    pub fn iwdg_read(&mut self, off: u32) -> Option<u32> {
        let t = self.ps();
        Some(match off {
            O_IWDG_KR => 0,
            O_IWDG_PR => self.iwdg.pr,
            O_IWDG_RLR => self.iwdg.rlr,
            O_IWDG_SR => (t < self.iwdg.pr_busy) as u32 | ((t < self.iwdg.rlr_busy) as u32) << 1,
            _ => return None,
        })
    }
    pub fn iwdg_write(&mut self, off: u32, v: u32) -> bool {
        // Up to five LSI periods until a new value has crossed over.
        let sync = self.ps() + 5 * SEC / self.rcc.lsi_hz as u64;
        match off {
            O_IWDG_KR => {
                self.iwdg.open = v & 0xffff == 0x5555;
                match v & 0xffff {
                    0xcccc => self.iwdg_start(),
                    0xaaaa => self.iwdg_feed(),
                    _ => {}
                }
            }
            O_IWDG_PR if self.iwdg.open => {
                self.iwdg.pr = v & 7;
                self.iwdg.pr_busy = sync;
            }
            O_IWDG_RLR if self.iwdg.open => {
                self.iwdg.rlr = v & 0xfff;
                self.iwdg.rlr_busy = sync;
            }
            O_IWDG_PR | O_IWDG_RLR | O_IWDG_SR => {}
            _ => return false,
        }
        true
    }

    // ---- WWDG --------------------------------------------------------------------

    fn wwdg_step(&self) -> u64 {
        (4096 * self.rcc.pdiv[0] as u64) << fld(self.wwdg.cfr, WWDG_CFR_WDGTB)
    }
    /// Counter value now. It runs down whether or not the watchdog is on.
    fn wwdg_count(&self) -> u32 {
        let n = (self.now - self.wwdg.at) / self.wwdg_step();
        ((self.wwdg.cr & 0x7f) as u64).wrapping_sub(n) as u32 & 0x7f
    }
    pub fn wwdg_reset(&mut self) {
        let fired = self.wwdg.fired;
        self.wwdg = Wwdg {
            cr: 0x7f,
            cfr: 0x7f,
            at: self.now,
            fired,
            ..Default::default()
        };
        self.disarm(cd::WWDG);
        self.wwdg_irq();
    }
    fn wwdg_irq(&mut self) {
        let on = self.wwdg.ewif && self.wwdg.cfr & WWDG_CFR_EWI != 0;
        if let Some(n) = self.d.irq("WWDG") {
            self.set_irq(n, on);
        }
    }
    /// Next step that matters: reaching 0x40 (early wake-up) or 0x3F (reset).
    fn wwdg_arm(&mut self) {
        let c = self.wwdg_count();
        let step = self.wwdg_step();
        let armed = self.wwdg.cr & WWDG_CR_WDGA != 0;
        let to = if c > 0x40 && (armed || self.wwdg.cfr & WWDG_CFR_EWI != 0) {
            c - 0x40
        } else if armed {
            c.saturating_sub(0x3f)
        } else {
            0
        };
        if to == 0 {
            self.disarm(cd::WWDG);
            return;
        }
        let done = (self.now - self.wwdg.at) / step;
        let at = self.wwdg.at + (done + to as u64) * step;
        self.arm(cd::WWDG, at);
    }
    pub fn wwdg_due(&mut self) {
        let c = self.wwdg_count();
        if c == 0x40 {
            self.wwdg.ewif = true;
            self.wwdg_irq();
        }
        if c & 0x40 == 0 && self.wwdg.cr & WWDG_CR_WDGA != 0 {
            self.wwdg_bite();
            return;
        }
        self.wwdg_arm();
    }
    fn wwdg_bite(&mut self) {
        self.wwdg.fired = true;
        self.ask(Ask::Reset(ResetCause::Watchdog));
    }
    pub fn wwdg_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_WWDG_CR => self.wwdg.cr & WWDG_CR_WDGA | self.wwdg_count(),
            O_WWDG_CFR => self.wwdg.cfr,
            O_WWDG_SR => self.wwdg.ewif as u32,
            _ => return None,
        })
    }
    pub fn wwdg_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_WWDG_CR => {
                let early = self.wwdg.cr & WWDG_CR_WDGA != 0 && self.wwdg_count() > self.wwdg.cfr & 0x7f;
                self.wwdg.cr = v & 0xff | self.wwdg.cr & WWDG_CR_WDGA;
                self.wwdg.at = self.now;
                if early || self.wwdg.cr & WWDG_CR_WDGA != 0 && v & 0x40 == 0 {
                    self.wwdg_bite();
                } else {
                    self.wwdg_arm();
                }
            }
            O_WWDG_CFR => {
                let c = self.wwdg_count();
                self.wwdg.cr = self.wwdg.cr & WWDG_CR_WDGA | c;
                self.wwdg.at = self.now;
                // EWI can only be cleared by a reset.
                self.wwdg.cfr = v & 0x3ff | self.wwdg.cfr & WWDG_CFR_EWI;
                self.wwdg_irq();
                self.wwdg_arm();
            }
            O_WWDG_SR => {
                self.wwdg.ewif &= v & 1 != 0;
                self.wwdg_irq();
            }
            _ => return false,
        }
        true
    }
}
