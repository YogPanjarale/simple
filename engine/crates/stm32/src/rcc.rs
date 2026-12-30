//! Reset and clock control: oscillators, PLL, bus prescalers, peripheral
//! gates, reset flags, clock security system.

use crate::base::{ResetCause, NO_PIN};
use crate::bus::{fld, td, Ask, Bus};
use crate::data::Dev;
use crate::part::Part;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;
use silicon::time::{MS, SEC, US};

/// Oscillators, numbered like their bits in RCC_CIR.
const LSI: usize = 0;
const LSE: usize = 1;
const HSI: usize = 2;
const HSE: usize = 3;
const PLL: usize = 4;
const PLLI2S: usize = 5;

pub struct Rcc {
    f4: bool,
    cr: u32,
    pllcfgr: u32,
    cfgr: u32,
    cir: u32,
    pub bdcr: u32,
    csr: u32,
    sscgr: u32,
    plli2scfgr: u32,
    dckcfgr: u32,
    /// AHB1, AHB2, AHB3, APB1, APB2.
    pub enr: [u32; 5],
    pub rstr: [u32; 5],
    lpenr: [u32; 5],
    /// Fitted crystals: main and 32 kHz.
    pub hse: Option<u32>,
    pub lse: Option<u32>,
    pub hsi_hz: u32,
    pub lsi_hz: u32,
    pub sysclk: u32,
    pub hclk: u32,
    /// HCLK cycles per PCLK1 and PCLK2 period, and per timer clock on each.
    pub pdiv: [u32; 2],
    pub tdiv: [u32; 2],
    /// USB, SDIO and RNG clock.
    pub clk48: u32,
    pub i2s: u32,
    mco: [(u8, u64); 2],
}

impl Rcc {
    pub fn new(part: &'static Part) -> Rcc {
        let f4 = part.f4();
        Rcc {
            f4,
            cr: 0,
            pllcfgr: 0,
            cfgr: 0,
            cir: 0,
            bdcr: 0,
            csr: 0,
            sscgr: 0,
            plli2scfgr: 0,
            dckcfgr: 0,
            enr: [0; 5],
            rstr: [0; 5],
            lpenr: [0; 5],
            // What a Blue Pill (8 MHz) and a Black Pill (25 MHz) carry; the
            // board replaces it.
            hse: Some(if f4 { 25_000_000 } else { 8_000_000 }),
            lse: Some(32_768),
            hsi_hz: if f4 { 16_000_000 } else { 8_000_000 },
            lsi_hz: if f4 { 32_000 } else { 40_000 },
            sysclk: 0,
            hclk: 0,
            pdiv: [1; 2],
            tdiv: [1; 2],
            clk48: 0,
            i2s: 0,
            mco: [(NO_PIN, 0); 2],
        }
    }
    fn hpre(&self) -> u32 {
        [2, 4, 8, 16, 64, 128, 256, 512]
            .get((fld(self.cfgr, RCC_CFGR_HPRE) as usize).wrapping_sub(8))
            .copied()
            .unwrap_or(1)
    }
    fn ppre(&self, i: usize) -> u32 {
        let m = match (self.f4, i) {
            (false, 0) => f1::RCC_CFGR_PPRE1,
            (false, _) => f1::RCC_CFGR_PPRE2,
            (true, 0) => f4::RCC_CFGR_PPRE1,
            (true, _) => f4::RCC_CFGR_PPRE2,
        };
        [2, 4, 8, 16]
            .get((fld(self.cfgr, m) as usize).wrapping_sub(4))
            .copied()
            .unwrap_or(1)
    }
    /// PLL input and VCO, or (input, output) on F1.
    fn pll(&self) -> (u32, u64) {
        let hse = self.hse.unwrap_or(0);
        if self.f4 {
            let src = if self.pllcfgr & RCC_PLLCFGR_PLLSRC != 0 {
                hse
            } else {
                self.hsi_hz
            };
            let m = fld(self.pllcfgr, RCC_PLLCFGR_PLLM).max(1);
            (
                src / m,
                src as u64 * fld(self.pllcfgr, RCC_PLLCFGR_PLLN) as u64 / m as u64,
            )
        } else {
            let src = if self.cfgr & RCC_CFGR_PLLSRC != 0 {
                hse >> (self.cfgr & RCC_CFGR_PLLXTPRE != 0) as u32
            } else {
                self.hsi_hz / 2
            };
            (src, src as u64 * (fld(self.cfgr, RCC_CFGR_PLLMULL) + 2).min(16) as u64)
        }
    }
    fn pll_out(&self) -> u32 {
        let v = self.pll().1;
        if self.f4 {
            (v / (2 * fld(self.pllcfgr, RCC_PLLCFGR_PLLP) as u64 + 2)) as u32
        } else {
            v as u32
        }
    }
    pub fn lse_ready(&self) -> bool {
        self.bdcr & RCC_BDCR_LSERDY != 0
    }
    pub fn lsi_ready(&self) -> bool {
        self.csr & RCC_CSR_LSIRDY != 0
    }
    pub fn hse_ready(&self) -> bool {
        self.cr & RCC_CR_HSERDY != 0
    }
    pub fn pll_ready(&self) -> bool {
        self.cr & RCC_CR_PLLRDY != 0
    }
    /// HCLK cycles per bus clock period of a device on APB2 or APB1.
    pub fn div(&self, apb2: bool) -> u32 {
        self.pdiv[apb2 as usize]
    }
}

impl Bus {
    pub fn rcc_reset(&mut self, power: bool, _t: Ps) {
        let r = &mut self.rcc;
        let f4 = r.f4;
        // HSI runs and clocks everything.
        r.cr = 0x83;
        r.cfgr = 0;
        r.cir = 0;
        r.pllcfgr = if f4 { f4::RCC_PLLCFGR_RST_VALUE } else { 0 };
        r.sscgr = 0;
        r.plli2scfgr = if f4 { 0x2000_3000 } else { 0 };
        r.dckcfgr = 0;
        r.rstr = [0; 5];
        r.enr = [0; 5];
        if f4 {
            r.enr[0] = 0x0010_0000;
            r.lpenr = [0x7e67_91ff, 0xf1, 1, 0x36fe_c9ff, 0x0007_5f33];
        } else {
            r.enr[0] = 0x14;
        }
        r.csr &= !(RCC_CSR_LSION | RCC_CSR_LSIRDY);
        if power {
            r.csr = 0;
        }
        for i in [LSI, HSI, HSE, PLL, PLLI2S] {
            self.disarm_ps(td::CLOCKS + i);
        }
        if self.iwdg.running {
            self.rcc_lsi_on();
        }
        self.rcc_apply();
    }

    /// Set the reset flags for a cause. Every internal reset also pulls NRST.
    pub fn rcc_reset_flags(&mut self, cause: ResetCause) {
        let bor = if self.rcc.f4 { RCC_CSR_BORRSTF } else { 0 };
        self.rcc.csr |= RCC_CSR_PINRSTF
            | match cause {
                ResetCause::PowerOn => RCC_CSR_PORRSTF | bor,
                ResetCause::Pin => 0,
                ResetCause::Watchdog => {
                    if self.wwdg.fired {
                        RCC_CSR_WWDGRSTF
                    } else {
                        RCC_CSR_IWDGRSTF
                    }
                }
                ResetCause::Software => RCC_CSR_SFTRSTF,
            };
    }

    pub fn backup_reset(&mut self) {
        self.rcc.bdcr = 0;
        self.disarm_ps(td::CLOCKS + LSE);
        self.bkp = Default::default();
        self.rtc_backup_reset();
    }

    /// The independent watchdog keeps the LSI on whatever RCC_CSR says.
    pub fn rcc_lsi_on(&mut self) {
        self.rcc.csr |= RCC_CSR_LSION | RCC_CSR_LSIRDY;
    }

    fn rcc_start(&mut self, osc: usize) {
        // Typical start-up times: DS5319 tables 21 to 27, DS8626 tables 39 to 43.
        let f4 = self.rcc.f4;
        let dt = match osc {
            LSI => {
                if f4 {
                    15 * US
                } else {
                    85 * US
                }
            }
            LSE => 2 * SEC,
            HSI => 2 * US,
            // With HSEBYP an external clock is there at once.
            HSE => {
                if self.rcc.cr & RCC_CR_HSEBYP != 0 {
                    10 * US
                } else {
                    2 * MS
                }
            }
            _ => 200 * US,
        };
        let ok = match osc {
            HSE => self.rcc.hse.is_some(),
            LSE => self.rcc.lse.is_some(),
            PLL => {
                if f4 {
                    self.rcc.pllcfgr & RCC_PLLCFGR_PLLSRC == 0 || self.rcc.hse_ready()
                } else {
                    self.rcc.cfgr & RCC_CFGR_PLLSRC == 0 || self.rcc.hse_ready()
                }
            }
            _ => true,
        };
        if ok {
            let t = self.ps();
            self.arm_ps(td::CLOCKS + osc, t + dt);
        } else {
            let (code, what) = match osc {
                HSE => (
                    "no-crystal",
                    "HSE is switched on but no crystal is fitted; HSERDY will never be set",
                ),
                LSE => (
                    "no-crystal",
                    "LSE is switched on but no 32.768 kHz crystal is fitted; LSERDY will never be set",
                ),
                _ => (
                    "pll-no-input",
                    "the PLL is switched on while its input clock is not running",
                ),
            };
            self.find(Severity::Warning, code, osc as u32, "RM0008 7.2 / RM0090 7.2", |_| {
                what.into()
            });
        }
    }

    pub fn rcc_ready(&mut self, osc: usize) {
        let r = &mut self.rcc;
        match osc {
            LSI => r.csr |= RCC_CSR_LSIRDY,
            LSE => r.bdcr |= RCC_BDCR_LSERDY,
            HSI => r.cr |= RCC_CR_HSIRDY,
            HSE => r.cr |= RCC_CR_HSERDY,
            PLL => r.cr |= RCC_CR_PLLRDY,
            _ => r.cr |= RCC_CR_PLLI2SRDY,
        }
        r.cir |= 1 << osc;
        self.rcc_irq();
        if osc == LSE || osc == LSI || osc == HSE {
            self.rtc_clock();
        }
        if osc == PLL {
            self.pll_check();
        }
        self.rcc_apply();
    }

    fn rcc_irq(&mut self) {
        let on = self.rcc.cir & (self.rcc.cir >> 8) & 0x3f != 0;
        if let Some(n) = self.d.irq("RCC") {
            self.set_irq(n, on);
        }
    }

    fn pll_check(&mut self) {
        let (input, vco) = self.rcc.pll();
        let mhz = |x: u64| x as f64 / 1e6;
        let bad = if self.rcc.f4 {
            let lo = 100_000_000;
            if !(950_000..=2_100_000).contains(&input) {
                Some(format!("PLL input is {:.3} MHz, allowed 1 to 2 MHz", mhz(input as u64)))
            } else if !(lo..=432_000_000).contains(&vco) {
                Some(format!("PLL VCO runs at {:.1} MHz, allowed 100 to 432 MHz", mhz(vco)))
            } else {
                None
            }
        } else if !(1_000_000..=25_000_000).contains(&input) {
            Some(format!(
                "PLL input is {:.3} MHz, allowed 1 to 25 MHz",
                mhz(input as u64)
            ))
        } else if !(16_000_000..=72_000_000).contains(&vco) {
            Some(format!("PLL output is {:.1} MHz, allowed 16 to 72 MHz", mhz(vco)))
        } else {
            None
        };
        if let Some(d) = bad {
            self.find(Severity::Error, "pll-range", 0, "datasheet, PLL characteristics", |_| d);
        }
    }

    /// Recompute every clock from the registers and tell those who care.
    pub fn rcc_apply(&mut self) {
        let r = &mut self.rcc;
        // The switch follows SW once the chosen source is ready.
        let sw = r.cfgr & RCC_CFGR_SW;
        let ready = match sw {
            RCC_CFGR_SW_HSI => r.cr & RCC_CR_HSIRDY != 0,
            RCC_CFGR_SW_HSE => r.hse_ready(),
            RCC_CFGR_SW_PLL => r.pll_ready(),
            _ => false,
        };
        if ready {
            r.cfgr = r.cfgr & !RCC_CFGR_SWS | sw << 2;
        }
        let sys = match r.cfgr & RCC_CFGR_SWS {
            RCC_CFGR_SWS_HSE => r.hse.unwrap_or(0),
            RCC_CFGR_SWS_PLL => r.pll_out(),
            _ => r.hsi_hz,
        };
        let hclk = sys / r.hpre();
        let pdiv = [r.ppre(0), r.ppre(1)];
        let timpre = r.dckcfgr & RCC_DCKCFGR_TIMPRE != 0;
        let tdiv = pdiv.map(|p| {
            if timpre {
                if p <= 4 {
                    1
                } else {
                    p / 4
                }
            } else if p == 1 {
                1
            } else {
                p / 2
            }
        });
        let vco = r.pll().1;
        let clk48 = if !r.pll_ready() {
            0
        } else if r.f4 {
            (vco / fld(r.pllcfgr, RCC_PLLCFGR_PLLQ).max(1) as u64) as u32
        } else if r.cfgr & RCC_CFGR_USBPRE != 0 {
            vco as u32
        } else {
            (vco * 2 / 3) as u32
        };
        r.i2s = if !r.f4 {
            sys
        } else if r.cr & RCC_CR_PLLI2SRDY != 0 {
            let m = if r.plli2scfgr & 0x3f != 0 {
                r.plli2scfgr & 0x3f
            } else {
                fld(r.pllcfgr, RCC_PLLCFGR_PLLM)
            }
            .max(1);
            let src = if r.pllcfgr & RCC_PLLCFGR_PLLSRC != 0 {
                r.hse.unwrap_or(0)
            } else {
                r.hsi_hz
            };
            (src as u64 * fld(r.plli2scfgr, RCC_PLLI2SCFGR_PLLI2SN) as u64
                / m as u64
                / fld(r.plli2scfgr, RCC_PLLI2SCFGR_PLLI2SR).max(1) as u64) as u32
        } else {
            0
        };
        r.clk48 = clk48;
        let changed = (r.sysclk, r.hclk, r.pdiv, r.tdiv) != (sys, hclk, pdiv, tdiv);
        if changed {
            for i in 0..self.tim.len() {
                self.tim_sync(i);
            }
            let r = &mut self.rcc;
            (r.sysclk, r.hclk, r.pdiv, r.tdiv) = (sys, hclk, pdiv, tdiv);
            if self.stopped.is_none() {
                self.set_hclk(hclk as u64);
            }
            for i in 0..self.tim.len() {
                self.tim_restate(i);
            }
            self.clock_check();
        }
        self.mco_update();
    }

    /// Limits of the reference manual and datasheet for the present clocks.
    pub fn clock_check(&mut self) {
        let (p, r) = (self.part, &self.rcc);
        let (h, p1, p2) = (r.hclk, r.hclk / r.pdiv[0], r.hclk / r.pdiv[1]);
        let mhz = |x: u32| x as f64 / 1e6;
        for (code, v, max, name) in [
            ("overclock", h, p.max_hclk, "HCLK"),
            ("apb1-clock", p1, p.max_pclk1, "PCLK1"),
            ("apb2-clock", p2, p.max_pclk2, "PCLK2"),
        ] {
            if v > max {
                self.find(
                    Severity::Error,
                    code,
                    0,
                    "datasheet, general operating conditions",
                    |_| format!("{name} runs at {:.1} MHz, the limit is {:.0} MHz", mhz(v), mhz(max)),
                );
            }
        }
        let (ws, need) = (self.flash.latency(), self.flash_need(h));
        if ws < need {
            self.find(
                Severity::Error,
                "flash-latency",
                h,
                "RM0008 3.3.3 / RM0090 3.5.1: relation between CPU clock and flash read time",
                |b| {
                    format!(
                        "HCLK is {:.1} MHz at {:.1} V with {ws} flash wait states, {need} are required",
                        mhz(h),
                        b.volts[0]
                    )
                },
            );
        }
        if let Some(d) = self.pwr_scale_problem(h) {
            self.find(
                Severity::Error,
                "voltage-scale",
                h,
                "RM0090 5.1.4 / RM0383 5.1.4: voltage regulator scaling",
                |_| d,
            );
        }
    }

    fn mco_update(&mut self) {
        let r = &self.rcc;
        let pick = if r.f4 {
            let src = |sel: u32, i: usize| match (i, sel) {
                (0, 0) => r.hsi_hz,
                (0, 1) => {
                    if r.lse_ready() {
                        r.lse.unwrap_or(0)
                    } else {
                        0
                    }
                }
                (0, 2) | (1, 2) => {
                    if r.hse_ready() {
                        r.hse.unwrap_or(0)
                    } else {
                        0
                    }
                }
                (0, _) | (1, 3) => {
                    if r.pll_ready() {
                        r.pll_out()
                    } else {
                        0
                    }
                }
                (1, 0) => r.sysclk,
                _ => r.i2s,
            };
            let pre = |v: u32| if v & 4 != 0 { (v & 3) + 2 } else { 1 };
            [
                src(fld(r.cfgr, RCC_CFGR_MCO1), 0) / pre(fld(r.cfgr, RCC_CFGR_MCO1PRE)),
                src(fld(r.cfgr, RCC_CFGR_MCO2), 1) / pre(fld(r.cfgr, RCC_CFGR_MCO2PRE)),
            ]
        } else {
            let f = match fld(r.cfgr, RCC_CFGR_MCO) {
                4 => r.sysclk,
                5 => r.hsi_hz,
                6 => r.hse.unwrap_or(0),
                7 => r.pll_out() / 2,
                _ => 0,
            };
            [f, 0]
        };
        for (i, hz) in pick.into_iter().enumerate() {
            let pin = self.gpio.out_pin(Dev::Mco, i as u8 + 1, 0);
            let period = if hz == 0 { 0 } else { SEC / hz as u64 };
            if (pin, period) != self.rcc.mco[i] {
                self.rcc.mco[i] = (pin, period);
                if pin != NO_PIN && period != 0 {
                    self.find(
                        Severity::Note,
                        "unmodelled-register",
                        0x200 + i as u32,
                        "not modelled",
                        |_| "a clock is put out on MCO; the pin stays low in this model".into(),
                    );
                }
            }
        }
    }
    pub fn rcc_read(&mut self, off: u32) -> Option<u32> {
        let r = &self.rcc;
        if r.f4 {
            Some(match off {
                f4::O_RCC_CR => r.cr,
                f4::O_RCC_PLLCFGR => r.pllcfgr,
                f4::O_RCC_CFGR => r.cfgr,
                f4::O_RCC_CIR => r.cir,
                0x10..=0x18 => r.rstr[(off as usize - 0x10) / 4],
                0x20 | 0x24 => r.rstr[(off as usize - 0x20) / 4 + 3],
                0x30..=0x38 => r.enr[(off as usize - 0x30) / 4],
                0x40 | 0x44 => r.enr[(off as usize - 0x40) / 4 + 3],
                0x50..=0x58 => r.lpenr[(off as usize - 0x50) / 4],
                0x60 | 0x64 => r.lpenr[(off as usize - 0x60) / 4 + 3],
                f4::O_RCC_BDCR => r.bdcr,
                f4::O_RCC_CSR => r.csr,
                O_RCC_SSCGR => r.sscgr,
                O_RCC_PLLI2SCFGR => r.plli2scfgr,
                O_RCC_DCKCFGR if self.d.regs.contains_key(&(self.d.base("RCC").unwrap() + off)) => r.dckcfgr,
                _ => return None,
            })
        } else {
            Some(match off {
                f1::O_RCC_CR => r.cr,
                f1::O_RCC_CFGR => r.cfgr,
                f1::O_RCC_CIR => r.cir,
                f1::O_RCC_APB2RSTR if !r.f4 => r.rstr[4],
                f1::O_RCC_APB1RSTR => r.rstr[3],
                O_RCC_AHBENR => r.enr[0],
                f1::O_RCC_APB2ENR => r.enr[4],
                f1::O_RCC_APB1ENR => r.enr[3],
                f1::O_RCC_BDCR => r.bdcr,
                f1::O_RCC_CSR => r.csr,
                _ => return None,
            })
        }
    }

    pub fn rcc_write(&mut self, off: u32, v: u32, lanes: u32) -> bool {
        // AHB block: narrow writes reach only their byte lanes.
        let v = if lanes == !0 {
            v
        } else {
            self.rcc_read(off).unwrap_or(0) & !lanes | v & lanes
        };
        let f4 = self.rcc.f4;
        match (f4, off) {
            (_, 0) => self.rcc_cr(v),
            (true, f4::O_RCC_PLLCFGR) => {
                if self.rcc.cr & RCC_CR_PLLON != 0 {
                    self.pll_busy(self.rcc.pllcfgr != v);
                } else {
                    self.rcc.pllcfgr = v & 0x0f43_7fff;
                }
            }
            (true, f4::O_RCC_CFGR) | (false, f1::O_RCC_CFGR) => {
                let r = &mut self.rcc;
                let mut v = v & !RCC_CFGR_SWS | r.cfgr & RCC_CFGR_SWS;
                if !f4 && r.cr & RCC_CR_PLLON != 0 {
                    let m = RCC_CFGR_PLLSRC | RCC_CFGR_PLLXTPRE | RCC_CFGR_PLLMULL;
                    let ch = r.cfgr & m != v & m;
                    v = v & !m | r.cfgr & m;
                    self.pll_busy(ch);
                }
                self.rcc.cfgr = v;
                self.rcc_apply();
                self.adc_clock();
            }
            (true, f4::O_RCC_CIR) | (false, f1::O_RCC_CIR) => {
                let r = &mut self.rcc;
                let flags = r.cir & 0xff & !(v >> 16 & 0xff);
                r.cir = flags | v & 0x3f00;
                self.rcc_irq();
            }
            (true, f4::O_RCC_BDCR) | (false, f1::O_RCC_BDCR) => self.rcc_bdcr(v),
            (true, f4::O_RCC_CSR) | (false, f1::O_RCC_CSR) => {
                let r = &mut self.rcc;
                if v & RCC_CSR_RMVF != 0 {
                    r.csr &= 0x3;
                }
                let on = v & RCC_CSR_LSION != 0;
                if on && r.csr & RCC_CSR_LSION == 0 {
                    r.csr |= RCC_CSR_LSION;
                    self.rcc_start(LSI);
                } else if !on && !self.iwdg.running {
                    r.csr &= !(RCC_CSR_LSION | RCC_CSR_LSIRDY);
                    self.disarm_ps(td::CLOCKS + LSI);
                    self.rtc_clock();
                }
            }
            (true, 0x10..=0x18) => self.rcc_rstr((off as usize - 0x10) / 4, v),
            (true, 0x20 | 0x24) => self.rcc_rstr((off as usize - 0x20) / 4 + 3, v),
            (true, 0x30..=0x38) => self.rcc_enr((off as usize - 0x30) / 4, v),
            (true, 0x40 | 0x44) => self.rcc_enr((off as usize - 0x40) / 4 + 3, v),
            (true, 0x50..=0x58) => self.rcc.lpenr[(off as usize - 0x50) / 4] = v,
            (true, 0x60 | 0x64) => self.rcc.lpenr[(off as usize - 0x60) / 4 + 3] = v,
            (true, O_RCC_SSCGR) => self.rcc.sscgr = v,
            (true, O_RCC_PLLI2SCFGR) => {
                self.rcc.plli2scfgr = v;
                self.rcc_apply();
            }
            (true, O_RCC_DCKCFGR) if self.d.regs.contains_key(&(self.d.base("RCC").unwrap() + off)) => {
                self.rcc.dckcfgr = v;
                self.rcc_apply();
            }
            (false, f1::O_RCC_APB2RSTR) => self.rcc_rstr(4, v),
            (false, f1::O_RCC_APB1RSTR) => self.rcc_rstr(3, v),
            (false, O_RCC_AHBENR) => self.rcc_enr(0, v),
            (false, f1::O_RCC_APB2ENR) => self.rcc_enr(4, v),
            (false, f1::O_RCC_APB1ENR) => self.rcc_enr(3, v),
            _ => return false,
        }
        true
    }

    fn pll_busy(&mut self, changed: bool) {
        if changed {
            self.find(
                Severity::Warning,
                "pll-locked",
                0,
                "RM0008 7.3.2 / RM0090 7.3.2: written only if the PLL is disabled",
                |_| "the PLL configuration was written while the PLL is on; the write is ignored".into(),
            );
        }
    }

    fn rcc_enr(&mut self, i: usize, v: u32) {
        self.rcc.enr[i] = v;
        self.gates();
        self.power.dirty = true;
    }

    fn rcc_rstr(&mut self, i: usize, v: u32) {
        let rise = v & !self.rcc.rstr[i];
        self.rcc.rstr[i] = v;
        for s in 0..self.slots.len() {
            let info = self.slots[s].info;
            if info.dom as usize == i && info.rst & rise != 0 {
                self.dev_reset(s);
            }
        }
        if self.rcc.f4 && i == 1 && rise & RCC_AHB2RSTR_OTGFSRST != 0 {
            self.otg_reset_block();
        }
        self.gates();
    }

    fn rcc_cr(&mut self, v: u32) {
        let sws = self.rcc.cfgr & RCC_CFGR_SWS;
        let via_hse = |r: &Rcc| {
            if r.f4 {
                r.pllcfgr & RCC_PLLCFGR_PLLSRC != 0
            } else {
                r.cfgr & RCC_CFGR_PLLSRC != 0
            }
        };
        // The source of SYSCLK cannot be switched off.
        let pll_used = sws == RCC_CFGR_SWS_PLL;
        let hse_used = sws == RCC_CFGR_SWS_HSE || pll_used && via_hse(&self.rcc);
        let hsi_used = sws == RCC_CFGR_SWS_HSI || pll_used && !via_hse(&self.rcc);
        let r = &mut self.rcc;
        let hold = if pll_used { RCC_CR_PLLON } else { 0 }
            | if hse_used { RCC_CR_HSEON } else { 0 }
            | if hsi_used { RCC_CR_HSION } else { 0 };
        let on = RCC_CR_HSION | RCC_CR_HSEON | RCC_CR_PLLON | if r.f4 { RCC_CR_PLLI2SON } else { 0 };
        let rw = on | RCC_CR_HSITRIM | RCC_CR_HSEBYP | RCC_CR_CSSON;
        let v = v & rw | hold & r.cr;
        let old = r.cr;
        r.cr = old & !rw | v;
        for (osc, bit) in [
            (HSI, RCC_CR_HSION),
            (HSE, RCC_CR_HSEON),
            (PLL, RCC_CR_PLLON),
            (PLLI2S, RCC_CR_PLLI2SON),
        ] {
            if v & !old & bit != 0 {
                self.rcc_start(osc);
            } else if old & !v & bit != 0 {
                self.rcc.cr &= !(bit << 1);
                self.disarm_ps(td::CLOCKS + osc);
            }
        }
        if (v ^ old) & RCC_CR_PLLON != 0 {
            self.rcc_apply();
        }
    }

    fn rcc_bdcr(&mut self, v: u32) {
        if !self.pwr_backup_open() {
            self.find(Severity::Warning, "backup-locked", 0, "RM0008 5.1.2 / RM0090 5.1.2: PWR_CR DBP", |_| "RCC_BDCR was written while the backup domain is write-protected (PWR_CR DBP = 0); the write is ignored".into());
            return;
        }
        if v & RCC_BDCR_BDRST != 0 {
            self.backup_reset();
            self.rcc.bdcr |= RCC_BDCR_BDRST;
            return;
        }
        let r = &mut self.rcc;
        let old = r.bdcr;
        // RTCSEL can be chosen once per backup domain reset.
        let sel = if old & RCC_BDCR_RTCSEL != 0 { old } else { v } & RCC_BDCR_RTCSEL;
        r.bdcr = v & (RCC_BDCR_LSEON | RCC_BDCR_LSEBYP | RCC_BDCR_RTCEN) | sel | old & RCC_BDCR_LSERDY;
        if v & !old & RCC_BDCR_LSEON != 0 {
            self.rcc_start(LSE);
        } else if old & !v & RCC_BDCR_LSEON != 0 {
            r.bdcr &= !RCC_BDCR_LSERDY;
            self.disarm_ps(td::CLOCKS + LSE);
        }
        self.rtc_clock();
    }

    /// The board fits or removes a crystal.
    pub fn crystal(&mut self, index: u8, hz: Option<u32>) {
        if index == 0 {
            self.rcc.hse = hz;
            if hz.is_none() && self.rcc.cr & RCC_CR_HSERDY != 0 {
                self.hse_failed();
            } else {
                self.rcc_apply();
            }
        } else {
            self.rcc.lse = hz;
            if hz.is_none() {
                self.rcc.bdcr &= !RCC_BDCR_LSERDY;
            }
            self.rtc_clock();
        }
    }

    /// HSE stops while running. With the security system on, the chip falls
    /// back to HSI and raises NMI; otherwise it hangs without a clock.
    fn hse_failed(&mut self) {
        let r = &mut self.rcc;
        r.cr &= !(RCC_CR_HSERDY | RCC_CR_PLLRDY);
        if r.cr & RCC_CR_CSSON != 0 {
            r.cr &= !(RCC_CR_HSEON | RCC_CR_PLLON);
            r.cr |= RCC_CR_HSION | RCC_CR_HSIRDY;
            r.cfgr &= !(RCC_CFGR_SW | RCC_CFGR_SWS);
            r.cir |= RCC_CIR_CSSF;
            self.ask(Ask::Nmi);
        }
        self.rcc_apply();
    }
    pub fn css_pending(&self) -> bool {
        self.rcc.cir & RCC_CIR_CSSF != 0
    }

    /// Wake-up from stop: HSI clocks the chip again, HSE and PLL are off.
    pub fn rcc_stop_exit(&mut self) {
        let r = &mut self.rcc;
        r.cr = r.cr
            & !(RCC_CR_HSEON | RCC_CR_HSERDY | RCC_CR_PLLON | RCC_CR_PLLRDY | RCC_CR_PLLI2SON | RCC_CR_PLLI2SRDY)
            | RCC_CR_HSION
            | RCC_CR_HSIRDY;
        r.cfgr &= !(RCC_CFGR_SW | RCC_CFGR_SWS);
        for i in [HSI, HSE, PLL, PLLI2S] {
            self.disarm_ps(td::CLOCKS + i);
        }
        self.rcc.hclk = 0;
        self.rcc_apply();
    }

    /// RTC input clock in Hz from the BDCR selection, 0 while it is not running.
    pub fn rtc_hz(&self) -> f64 {
        let r = &self.rcc;
        if r.bdcr & RCC_BDCR_RTCEN == 0 {
            return 0.0;
        }
        match fld(r.bdcr, RCC_BDCR_RTCSEL) {
            1 if r.lse_ready() => r.lse.unwrap_or(0) as f64,
            2 if r.lsi_ready() => r.lsi_hz as f64,
            3 if r.hse_ready() => {
                r.hse.unwrap_or(0) as f64
                    / if r.f4 {
                        fld(r.cfgr, RCC_CFGR_RTCPRE).max(1) as f64
                    } else {
                        128.0
                    }
            }
            _ => 0.0,
        }
    }
    pub fn adc_div(&self) -> u32 {
        // Checked by `adc_clock`; F4 keeps its own prescaler in ADC_CCR.
        2 * (fld(self.rcc.cfgr, RCC_CFGR_ADCPRE) + 1)
    }
}
