//! External interrupt and event controller. Lines 0 to 15 come from pins, the
//! higher ones from PVD, RTC and USB.

use crate::bus::Bus;
use crate::data::Data;
use crate::regs::*;

pub const PVD: usize = 16;
pub const RTC_ALARM: usize = 17;
pub const USB_WAKE: usize = 18;
pub const RTC_TAMPER: usize = 21;
pub const RTC_WAKE: usize = 22;

pub struct Exti {
    imr: u32,
    emr: u32,
    rtsr: u32,
    ftsr: u32,
    swier: u32,
    pr: u32,
    /// Lines whose edges matter.
    pub watch: u32,
    vector: [Option<usize>; 23],
}

impl Exti {
    pub fn new(d: &Data) -> Exti {
        let mut vector = [None; 23];
        for (i, v) in vector.iter_mut().enumerate() {
            *v = match i {
                0..=4 => d.irq(["EXTI0", "EXTI1", "EXTI2", "EXTI3", "EXTI4"][i]),
                5..=9 => d.irq("EXTI9_5"),
                10..=15 => d.irq("EXTI15_10"),
                PVD => d.irq("PVD"),
                RTC_ALARM => d.irq("RTC_Alarm"),
                USB_WAKE => d.irq("USBWakeUp").or(d.irq("OTG_FS_WKUP")),
                RTC_TAMPER => d.irq("TAMP_STAMP"),
                RTC_WAKE => d.irq("RTC_WKUP"),
                _ => None,
            };
        }
        Exti {
            imr: 0,
            emr: 0,
            rtsr: 0,
            ftsr: 0,
            swier: 0,
            pr: 0,
            watch: 0,
            vector,
        }
    }
}

impl Bus {
    pub fn exti_reset(&mut self) {
        let e = &mut self.exti;
        *e = Exti {
            imr: 0,
            emr: 0,
            rtsr: 0,
            ftsr: 0,
            swier: 0,
            pr: 0,
            watch: 0,
            vector: e.vector,
        };
        self.exti_lines();
    }

    pub fn exti_rewatch(&mut self) {
        self.exti.watch = self.exti.rtsr | self.exti.ftsr;
    }

    pub fn exti_read(&mut self, off: u32) -> Option<u32> {
        let e = &self.exti;
        Some(match off {
            O_EXTI_IMR => e.imr,
            O_EXTI_EMR => e.emr,
            O_EXTI_RTSR => e.rtsr,
            O_EXTI_FTSR => e.ftsr,
            O_EXTI_SWIER => e.swier,
            O_EXTI_PR => e.pr,
            _ => return None,
        })
    }

    pub fn exti_write(&mut self, off: u32, v: u32) -> bool {
        let v = v & self.part.exti;
        let e = &mut self.exti;
        match off {
            O_EXTI_IMR => e.imr = v,
            O_EXTI_EMR => e.emr = v,
            O_EXTI_RTSR => e.rtsr = v,
            O_EXTI_FTSR => e.ftsr = v,
            O_EXTI_SWIER => {
                let rise = v & !e.swier;
                e.swier |= v;
                for l in (0..23).filter(|l| rise >> l & 1 != 0) {
                    self.exti_fire(l);
                }
            }
            O_EXTI_PR => {
                e.pr &= !v;
                // Clearing the pending bit clears the software request too.
                e.swier &= !v;
            }
            _ => return false,
        }
        self.exti_rewatch();
        self.exti_lines();
        true
    }

    pub fn exti_edge(&mut self, line: usize, rising: bool) {
        let sel = if rising { self.exti.rtsr } else { self.exti.ftsr };
        if sel >> line & 1 != 0 {
            self.exti_fire(line);
        }
    }

    fn exti_fire(&mut self, line: usize) {
        self.exti.pr |= 1 << line;
        if self.exti.emr >> line & 1 != 0 {
            self.event = true;
            self.end = true;
        }
        self.adc_exti(line);
        self.exti_lines();
    }

    /// Interrupt lines follow the pending bits that are unmasked.
    fn exti_lines(&mut self) {
        let a = self.exti.pr & self.exti.imr;
        for l in 0..23 {
            let Some(n) = self.exti.vector[l] else { continue };
            let group = match l {
                5..=9 => 0x3e0,
                10..=15 => 0xfc00,
                _ => 1 << l,
            };
            self.set_irq(n, a & group != 0);
        }
    }
}
