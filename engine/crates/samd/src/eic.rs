//! External interrupts (EIC, DS 21). Levels and edges are seen at once; the filter and the
//! clock that edge detection needs are not modelled.

use crate::port::signal;
use crate::soc::{irq, Lanes, Soc};
use silicon::chip::Severity;

#[derive(Default)]
pub struct Eic {
    enabled: bool,
    nmi: u32,
    nmi_flag: bool,
    /// The core has to take the NMI.
    pub nmi_pending: bool,
    events: u32,
    inten: u32,
    flags: u32,
    wakeup: u32,
    config: [u32; 2],
}

impl Eic {
    fn sense(&self, line: usize) -> u32 {
        self.config[line / 8] >> (4 * (line % 8)) & 7
    }
}

impl Soc {
    pub fn eic_read(&self, o: u32) -> u32 {
        let eic = &self.eic;
        match o {
            0x00 => (eic.enabled as u32) << 1 | eic.nmi << 16 | (eic.nmi_flag as u32) << 24,
            0x04 => eic.events,
            0x08 | 0x0c => eic.inten,
            0x10 => eic.flags,
            0x14 => eic.wakeup,
            0x18 => eic.config[0],
            0x1c => eic.config[1],
            _ => 0,
        }
    }

    pub fn eic_write(&mut self, o: u32, w: Lanes) {
        let eic = &mut self.eic;
        match o {
            0x00 => {
                if let Some(v) = w.byte(0) {
                    if v & 1 != 0 {
                        *eic = Eic::default();
                    } else {
                        eic.enabled = v & 2 != 0;
                    }
                    if v & 2 != 0 && !self.rate(5).on() {
                        self.find(Severity::Warning, "no-generic-clock", 5, |_| {
                            "the EIC is enabled while its generic clock (GCLK channel 5) is off; a real chip then sees levels but no edges (DS 21.5.3)".into()
                        });
                    }
                }
                let eic = &mut self.eic;
                eic.nmi = w.byte(2).unwrap_or(eic.nmi);
                eic.nmi_flag &= w.byte(3).is_none_or(|v| v & 1 == 0);
            }
            0x04 => eic.events = w.over(eic.events) & 0xffff,
            0x08 => eic.inten &= !w.v,
            0x0c => eic.inten |= w.v & 0xffff,
            0x10 => eic.flags &= !w.v,
            0x14 => eic.wakeup = w.over(eic.wakeup) & 0xffff,
            0x18 => eic.config[0] = w.over(eic.config[0]),
            0x1c => eic.config[1] = w.over(eic.config[1]),
            _ => {}
        }
        // A level goes on asking.
        for line in 0..16 {
            self.eic_level(line);
        }
        self.eic_irq();
    }

    fn eic_irq(&mut self) {
        self.interrupt(irq::EIC, self.eic.flags & self.eic.inten != 0);
    }

    fn eic_level(&mut self, line: usize) {
        let s = signal::EXTINT + line as u8;
        if !self.eic.enabled || !self.port.routed(s) {
            return;
        }
        let high = self.port.input(s, false);
        if matches!((self.eic.sense(line), high), (4, true) | (5, false)) {
            self.eic.flags |= 1 << line;
        }
    }

    pub fn eic_input(&mut self, line: usize, high: bool) {
        let seen = |sense| match sense {
            1 | 4 => high,
            2 | 5 => !high,
            3 => true,
            _ => false,
        };
        if line == 16 {
            if seen(self.eic.nmi & 7) {
                self.eic.nmi_flag = true;
                self.eic.nmi_pending = true;
                self.end = true;
            }
            return;
        }
        if self.eic.enabled && seen(self.eic.sense(line)) {
            self.eic.flags |= 1 << line;
            self.eic_irq();
            if self.eic.events >> line & 1 != 0 {
                self.event(12 + line as u32);
            }
        }
    }
}
