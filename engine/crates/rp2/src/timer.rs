//! The microsecond timer with its four alarms.

use crate::registers::{id, irq, timer};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::counter::Counter;
use silicon::time::NEVER;

const ALARMS: [Source; 4] = [Source::Alarm0, Source::Alarm1, Source::Alarm2, Source::Alarm3];

pub struct Timer {
    /// Ticks of the watchdog's divider, one each microsecond if the program set it so.
    ticks: Counter,
    tick_hz: u64,
    /// clk_sys does not reach the timer.
    gated: bool,
}

impl Timer {
    pub fn new() -> Timer {
        Timer {
            ticks: Counter::stopped(),
            tick_hz: 0,
            gated: false,
        }
    }
}

impl Soc {
    fn timer_now(&self) -> u64 {
        self.timer.ticks.count(self.time())
    }

    /// The tick changed its speed, or the timer was paused.
    pub fn retick_timer(&mut self, hz: u64) {
        self.timer.tick_hz = hz;
        let paused = self.value(id::TIMER, timer::PAUSE) & 1 != 0;
        let stands = paused || self.timer.gated;
        self.timer.ticks.retune(self.time(), if stands { 0 } else { hz });
        self.arm_alarms();
    }

    pub fn gate_timer(&mut self, gated: bool) {
        if gated != self.timer.gated {
            self.timer.gated = gated;
            self.retick_timer(self.timer.tick_hz);
        }
    }

    pub fn reset_timer(&mut self) {
        let hz = if self.timer.gated { 0 } else { self.timer.tick_hz };
        self.timer.ticks.set(self.time(), 0, hz);
        self.arm_alarms();
        self.timer_interrupts();
    }

    fn arm_alarms(&mut self) {
        let (now, armed) = (self.timer_now(), self.value(id::TIMER, timer::ARMED));
        for (alarm, source) in ALARMS.into_iter().enumerate() {
            let target = self.value(id::TIMER, timer::ALARM0 + 4 * alarm as u32);
            // Only the lower 32 bits are compared, so a time in the past is up to 71 minutes away.
            let ahead = target.wrapping_sub(now as u32) as u64;
            let at = match armed >> alarm & 1 {
                0 => NEVER,
                _ if ahead == 0 => self.time(),
                _ => self.timer.ticks.time(now + ahead),
            };
            self.arm(source, at);
        }
    }

    pub fn alarm_due(&mut self, alarm: u32) {
        let set = |soc: &mut Soc, offset, on: bool| {
            let value = soc.value(id::TIMER, offset) & !(1 << alarm) | (on as u32) << alarm;
            soc.set_value(id::TIMER, offset, value);
        };
        set(self, timer::ARMED, false);
        set(self, timer::INTR, true);
        self.timer_interrupts();
    }

    fn timer_interrupts(&mut self) {
        let read = |offset| self.value(id::TIMER, offset);
        let status = read(timer::INTR) & read(timer::INTE) | read(timer::INTF);
        self.set_value(id::TIMER, timer::INTS, status);
        for alarm in 0..4 {
            self.set_line(irq::TIMER_IRQ_0 + alarm, status >> alarm & 1 != 0);
        }
    }

    pub fn read_timer(&mut self, offset: u32) -> Option<u32> {
        let now = self.timer_now();
        Some(match offset {
            timer::TIMELR => {
                // Keeps the upper half, so that the pair belongs together.
                self.set_value(id::TIMER, timer::TIMEHR, (now >> 32) as u32);
                now as u32
            }
            timer::TIMERAWH => (now >> 32) as u32,
            timer::TIMERAWL => now as u32,
            _ => return None,
        })
    }

    pub fn write_timer(&mut self, offset: u32, value: u32) {
        match offset {
            timer::TIMEHW => {
                let count = (value as u64) << 32 | self.value(id::TIMER, timer::TIMELW) as u64;
                let hz = self.timer.ticks.hz();
                self.timer.ticks.set(self.time(), count, hz);
            }
            timer::ALARM0 | timer::ALARM1 | timer::ALARM2 | timer::ALARM3 => {
                let alarm = (offset - timer::ALARM0) / 4;
                let armed = self.value(id::TIMER, timer::ARMED) | 1 << alarm;
                self.set_value(id::TIMER, timer::ARMED, armed);
                if self.timer.tick_hz == 0 {
                    self.note(Severity::Warning, "timer-stopped", 0, || {
                        "an alarm was set, but the timer stands still: WATCHDOG.TICK is off".into()
                    });
                }
            }
            timer::PAUSE => return self.retick_timer(self.timer.tick_hz),
            _ => {}
        }
        self.arm_alarms();
        self.timer_interrupts();
    }
}
