//! The real-time clock: a calendar that counts seconds of clk_rtc and an alarm. The seconds
//! are counted when somebody looks; only an alarm that is on needs events. Datasheet 4.8.

use crate::registers::{id, irq, rtc};
use crate::soc::{Soc, Source};
use silicon::time::{Ps, NEVER, SEC};

// Bits of CTRL
const ENABLE: u32 = 1;
const ACTIVE: u32 = 1 << 1;
const LOAD: u32 = 1 << 4;
const NOT_LEAP: u32 = 1 << 8;
// Bits of IRQ_SETUP_0; those of IRQ_SETUP_1 that switch a field on are its top four.
const MATCH_ENABLE: u32 = 1 << 28;
const MATCH_ACTIVE: u32 = 1 << 29;

/// A date and time as the registers hold them.
#[derive(Clone, Copy, Default)]
struct Date {
    /// Year from bit 12, month from bit 8, day.
    day: u32,
    /// Day of the week from bit 24, hour from bit 16, minute from bit 8, second.
    time: u32,
}

impl Date {
    /// One second later. Every fourth year is a leap year, unless FORCE_NOTLEAPYEAR says no.
    fn next(self, not_leap: bool) -> Date {
        let (mut second, mut minute) = (self.time & 63, self.time >> 8 & 63);
        let (mut hour, mut weekday) = (self.time >> 16 & 31, self.time >> 24 & 7);
        let (mut day, mut month, mut year) = (self.day & 31, self.day >> 8 & 15, self.day >> 12 & 0xFFF);
        second += 1;
        if second >= 60 {
            second = 0;
            minute += 1;
        }
        if minute >= 60 {
            minute = 0;
            hour += 1;
        }
        if hour >= 24 {
            hour = 0;
            day += 1;
            weekday = if weekday >= 6 { 0 } else { weekday + 1 };
            let length = match month {
                2 => 28 + (year % 4 == 0 && !not_leap) as u32,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            if day > length {
                day = 1;
                month += 1;
            }
            if month > 12 {
                month = 1;
                year = (year + 1) & 0xFFF;
            }
        }
        Date {
            day: year << 12 | month << 8 | day,
            time: weekday << 24 | hour << 16 | minute << 8 | second,
        }
    }
}

#[derive(Default)]
pub struct Rtc {
    now: Date,
    /// Start of the current second.
    at: Ps,
    /// The date as it was when RTC_0 was last read.
    latch: u32,
    /// The alarm matched when this second began.
    hit: bool,
}

impl Soc {
    fn rtc_register(&self, offset: u32) -> u32 {
        self.value(id::RTC, offset)
    }

    /// Length of a second, or `NEVER` while the clock stands.
    fn rtc_second(&self) -> Ps {
        let hz = self.clocks.rtc as u128;
        if self.rtc_register(rtc::CTRL) & ENABLE == 0 || hz == 0 {
            return NEVER;
        }
        ((self.rtc_register(rtc::CLKDIV_M1) as u128 + 1) * SEC as u128 / hz) as Ps
    }

    /// Counts the seconds that have passed. The alarm is compared when a second begins, so one
    /// that is switched on again within its own second does not come twice.
    pub fn settle_rtc(&mut self) {
        let now = self.time();
        let second = self.rtc_second();
        if second == NEVER {
            self.rtc.at = now;
            return;
        }
        let not_leap = self.rtc_register(rtc::CTRL) & NOT_LEAP != 0;
        let mut begun = false;
        while self.rtc.at + second <= now {
            self.rtc.at += second;
            self.rtc.now = self.rtc.now.next(not_leap);
            begun = true;
        }
        if begun {
            self.rtc.hit = self.rtc_matches();
        }
    }

    fn rtc_matches(&self) -> bool {
        let (first, second) = (self.rtc_register(rtc::IRQ_SETUP_0), self.rtc_register(rtc::IRQ_SETUP_1));
        let Date { day, time } = self.rtc.now;
        // The bit that switches a field on, and the field.
        let fits = |setup: u32, value: u32, bit: u32, field: u32| setup >> bit & 1 == 0 || (value ^ setup) & field == 0;
        first & MATCH_ENABLE != 0
            && fits(first, day, 26, 0xFFF << 12)
            && fits(first, day, 25, 0xF << 8)
            && fits(first, day, 24, 0x1F)
            && fits(second, time, 31, 7 << 24)
            && fits(second, time, 30, 0x1F << 16)
            && fits(second, time, 29, 0x3F << 8)
            && fits(second, time, 28, 0x3F)
    }

    /// Sets the interrupt, and asks for the next second if an alarm waits for it.
    fn rtc_settled(&mut self) {
        let on = self.rtc_register(rtc::IRQ_SETUP_0) & MATCH_ENABLE != 0;
        self.rtc.hit &= on;
        let raw = (self.rtc.hit && self.rtc_register(rtc::CTRL) & ENABLE != 0) as u32;
        let status = raw & self.rtc_register(rtc::INTE) | self.rtc_register(rtc::INTF);
        self.set_value(id::RTC, rtc::INTR, raw);
        self.set_value(id::RTC, rtc::INTS, status);
        self.set_line(irq::RTC_IRQ, status != 0);
        let second = self.rtc_second();
        let at = if on && second != NEVER {
            self.rtc.at + second
        } else {
            NEVER
        };
        self.arm(Source::Rtc, at);
    }

    pub fn rtc_due(&mut self) {
        self.settle_rtc();
        self.rtc_settled();
    }

    /// clk_rtc changed; the part of a second already gone is lost.
    pub fn rtc_clock_changed(&mut self) {
        self.rtc.at = self.time();
        self.rtc_settled();
    }

    pub fn reset_rtc(&mut self) {
        self.rtc = Rtc {
            at: self.time(),
            ..Rtc::default()
        };
        self.rtc_settled();
    }

    pub fn read_rtc(&mut self, offset: u32) -> Option<u32> {
        self.settle_rtc();
        let stored = self.rtc_register(offset);
        Some(match offset {
            rtc::CTRL => stored | if stored & ENABLE != 0 { ACTIVE } else { 0 },
            rtc::IRQ_SETUP_0 => stored | if stored & MATCH_ENABLE != 0 { MATCH_ACTIVE } else { 0 },
            rtc::RTC_1 => self.rtc.latch,
            rtc::RTC_0 => {
                self.rtc.latch = self.rtc.now.day;
                self.rtc.now.time
            }
            _ => return None,
        })
    }

    /// `value` is stored already. The seconds up to now were counted before it was.
    pub fn write_rtc(&mut self, offset: u32, value: u32, old: u32) {
        if offset == rtc::CTRL {
            // LOAD is a strobe.
            self.set_value(id::RTC, offset, value & !LOAD);
            if value & ENABLE != 0 && old & ENABLE == 0 {
                self.rtc.at = self.time();
            }
            if value & LOAD != 0 {
                self.rtc.now = Date {
                    day: self.rtc_register(rtc::SETUP_0),
                    time: self.rtc_register(rtc::SETUP_1),
                };
                self.rtc.at = self.time();
            }
        }
        self.rtc_settled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_knows_leap_years_and_the_end_of_the_year() {
        let last_second = |year: u32, month: u32, day: u32, weekday: u32| Date {
            day: year << 12 | month << 8 | day,
            time: weekday << 24 | 23 << 16 | 59 << 8 | 59,
        };
        assert_eq!(last_second(2024, 2, 28, 3).next(false).day, 2024 << 12 | 2 << 8 | 29);
        assert_eq!(last_second(2023, 2, 28, 2).next(false).day, 2023 << 12 | 3 << 8 | 1);
        assert_eq!(last_second(2100, 2, 28, 0).next(true).day, 2100 << 12 | 3 << 8 | 1);
        let new_year = last_second(2023, 12, 31, 0).next(false);
        assert_eq!((new_year.day, new_year.time), (2024 << 12 | 1 << 8 | 1, 1 << 24));
        assert_eq!(last_second(2024, 6, 8, 6).next(false).time >> 24, 0);
    }
}
