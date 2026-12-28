//! The watchdog, and the divider that makes the microsecond tick of the timer.

use crate::registers::{id, watchdog};
use crate::soc::{Soc, Source};
use silicon::time::{Ps, NEVER, SEC};

/// Erratum RP2040-E1: the counter goes down by two each tick.
const STEP: u32 = 2;

const TRIGGER: u32 = 1 << 31;
const ENABLE: u32 = 1 << 30;

pub struct Watchdog {
    /// What was left to count at time `at`.
    left: u32,
    at: Ps,
    tick_hz: u64,
}

impl Watchdog {
    pub fn new() -> Watchdog {
        Watchdog {
            left: 0,
            at: 0,
            tick_hz: 0,
        }
    }
}

impl Soc {
    fn watchdog_enabled(&self) -> bool {
        self.value(id::WATCHDOG, watchdog::CTRL) & ENABLE != 0
    }

    fn watchdog_left(&self) -> u32 {
        if !self.watchdog_enabled() {
            return self.watchdog.left;
        }
        let ticks = (self.time() - self.watchdog.at) as u128 * self.watchdog.tick_hz as u128 / SEC as u128;
        (self.watchdog.left as u128).saturating_sub(ticks * STEP as u128) as u32
    }

    /// Goes on from here with `left` to count.
    fn set_watchdog(&mut self, left: u32) {
        (self.watchdog.left, self.watchdog.at) = (left, self.time());
        let hz = self.watchdog.tick_hz as u128;
        let ticks = left.div_ceil(STEP) as u128;
        let at = if self.watchdog_enabled() && hz != 0 {
            self.watchdog.at + (ticks * SEC as u128).div_ceil(hz) as Ps
        } else {
            NEVER
        };
        self.arm(Source::Watchdog, at);
    }

    /// clk_ref or the divider of the tick changed.
    pub fn settle_tick(&mut self) {
        let tick = self.value(id::WATCHDOG, watchdog::TICK);
        let divider = (tick & 0x1FF) as u64;
        let hz = match tick >> 9 & 1 {
            1 if divider != 0 => (self.clocks.reference + divider / 2) / divider,
            _ => 0,
        };
        if hz == self.watchdog.tick_hz {
            return;
        }
        let left = self.watchdog_left();
        self.watchdog.tick_hz = hz;
        self.set_watchdog(left);
        self.retick_timer(hz);
    }

    pub fn watchdog_due(&mut self) {
        self.bite(1);
    }

    fn bite(&mut self, reason: u32) {
        self.set_value(id::WATCHDOG, watchdog::REASON, reason);
        self.bitten = true;
        self.attention = true;
    }

    /// What the reset by the watchdog leaves: the scratch registers and the reason.
    pub fn restart_watchdog(&mut self) {
        for offset in [watchdog::CTRL, watchdog::TICK] {
            let reset = watchdog::REGISTERS.iter().find(|register| register.offset == offset);
            self.set_value(id::WATCHDOG, offset, reset.map_or(0, |register| register.reset));
        }
        self.set_watchdog(0);
        self.settle_tick();
    }

    pub fn read_watchdog(&mut self, offset: u32) -> Option<u32> {
        let stored = self.value(id::WATCHDOG, offset);
        Some(match offset {
            watchdog::CTRL => stored & 0x4700_0000 | self.watchdog_left(),
            watchdog::TICK => {
                let running = self.watchdog.tick_hz != 0;
                let count = if running {
                    let divider = (stored & 0x1FF) as u128;
                    let cycles = self.time() as u128 * self.clocks.reference as u128 / SEC as u128;
                    divider - 1 - cycles % divider
                } else {
                    0
                };
                stored | (running as u32) << 10 | (count as u32) << 11
            }
            _ => return None,
        })
    }

    pub fn write_watchdog(&mut self, offset: u32, value: u32) {
        match offset {
            watchdog::CTRL => {
                // The count so far belongs to the old setting; ENABLE is already the new one.
                let left = self.watchdog.left;
                self.set_value(id::WATCHDOG, offset, value & !TRIGGER);
                self.set_watchdog(left);
                if value & TRIGGER != 0 {
                    self.bite(2);
                }
            }
            watchdog::LOAD => self.set_watchdog(value & 0x00FF_FFFF),
            watchdog::TICK => self.settle_tick(),
            _ => {}
        }
    }
}
