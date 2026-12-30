//! Watchdog (WDT, DS 18).

use crate::clocks::channel;
use crate::soc::{due, irq, Cause, Lanes, Soc};
use silicon::chip::Severity;
use silicon::time::Ps;

const ENABLE: u32 = 2;
const WINDOW: u32 = 4;
const ALWAYS: u32 = 0x80;
const CLEAR_KEY: u32 = 0xa5;

#[derive(Default)]
pub struct Watchdog {
    control: u32,
    config: u32,
    warning: u32,
    inten: bool,
    flag: bool,
    /// When it was last cleared, and whether the early warning is over.
    since: Ps,
    warned: bool,
}

impl Soc {
    pub fn watchdog_reset(&mut self) {
        self.watchdog = Watchdog {
            config: 0xbb,
            warning: 0x0b,
            since: self.now,
            ..Watchdog::default()
        };
        // The user row can start it: DS table 10-4.
        let row = self.mem.read(0x0080_4000, 4).unwrap_or(!0);
        if row != !0 && row >> 25 & 3 != 0 {
            self.watchdog.control = (row >> 25 & 1) << 1 | (row >> 26 & 1) << 7;
            self.watchdog.config = row >> 27 & 15;
        }
        self.watchdog_arm();
    }

    pub fn watchdog_read(&self, o: u32) -> u32 {
        let dog = &self.watchdog;
        match o {
            0x00 => dog.control | dog.config << 8 | dog.warning << 16,
            0x04 => ((dog.inten as u32) * 0x101) | ((dog.flag as u32) << 16),
            _ => 0,
        }
    }

    pub fn watchdog_write(&mut self, o: u32, w: Lanes) {
        let dog = &mut self.watchdog;
        let locked = dog.control & (ENABLE | ALWAYS) != 0;
        match o {
            0x00 => {
                if let Some(v) = w.byte(0).filter(|_| dog.control & ALWAYS == 0) {
                    if v & (ENABLE | ALWAYS) != 0 && !locked {
                        (dog.since, dog.warned) = (self.now, false);
                    }
                    dog.control = v & 0x86;
                }
                if w.m >> 8 != 0 {
                    if locked {
                        self.locked(0x4000_1000);
                    } else {
                        dog.config = w.byte(1).unwrap_or(dog.config);
                        dog.warning = w.byte(2).map_or(dog.warning, |v| v & 15);
                    }
                }
            }
            0x04 => {
                dog.inten &= w.byte(0).is_none_or(|v| v & 1 == 0);
                dog.inten |= w.byte(1).is_some_and(|v| v & 1 != 0);
                dog.flag &= w.byte(2).is_none_or(|v| v & 1 == 0);
            }
            0x08 if locked => {
                if w.byte(0) != Some(CLEAR_KEY) {
                    return self.bite("a wrong value was written to WDT.CLEAR");
                }
                let window = 8u64 << (dog.config >> 4).min(11);
                let gone = self.clocks.channel(channel::WDT).ticks(self.now - dog.since);
                if dog.control & WINDOW != 0 && gone < window {
                    return self.bite("WDT.CLEAR was written inside the closed window");
                }
                (dog.since, dog.warned) = (self.now, false);
            }
            _ => {}
        }
        self.watchdog_arm();
    }

    pub fn watchdog_arm(&mut self) {
        let dog = &self.watchdog;
        self.interrupt(irq::WDT, dog.flag && dog.inten);
        let dog = &self.watchdog;
        if dog.control & (ENABLE | ALWAYS) == 0 {
            return self.disarm(due::WATCHDOG);
        }
        // Periods of 8 clocks and its doubles: DS 18.8.2. With a window its time comes first.
        let clocks = |field: u32| 8u64 << field.min(11);
        let mut whole = clocks(dog.config & 15);
        if dog.control & WINDOW != 0 {
            whole += clocks(dog.config >> 4);
        }
        let warn = clocks(dog.warning);
        let ticks = if dog.warned || warn >= whole { whole } else { warn };
        let at = dog.since.saturating_add(self.rate(channel::WDT).len(ticks));
        self.arm(due::WATCHDOG, at);
    }

    pub fn watchdog_due(&mut self) {
        let dog = &mut self.watchdog;
        let warn = 8u64 << dog.warning.min(11);
        if !dog.warned && warn < 8u64 << (dog.config & 15).min(11) {
            (dog.warned, dog.flag) = (true, true);
            return self.watchdog_arm();
        }
        self.bite("the program did not write WDT.CLEAR in time");
    }

    fn bite(&mut self, why: &'static str) {
        self.find(Severity::Warning, "watchdog-reset", 0, |_| {
            format!("the watchdog resets the chip: {why} (DS 18.6.2)")
        });
        self.reset = Some(Cause::Watchdog);
        self.end = true;
    }
}
