//! Real-time counter (RTC, DS 19): 32-bit counter, 16-bit counter, and clock with calendar.

use crate::clocks::{channel, Rate};
use crate::soc::{due, irq, Lanes, Soc};
use silicon::time::Ps;

const ENABLE: u32 = 2;
const CLEAR: u32 = 0x80;
const COMPARE: u32 = 1;
const OVERFLOW: u32 = 0x80;

#[derive(Default)]
pub struct Rtc {
    control: u32,
    events: u32,
    inten: u32,
    flags: u32,
    correction: u32,
    /// The counter at the time `at`: a number, or seconds since the start of year 0.
    count: u64,
    at: Ps,
    period: u32,
    compare: u32,
    mask: u32,
}

const MONTHS: [u64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn leap(year: u64) -> bool {
    year.is_multiple_of(4)
}

/// The clock register of mode 2 as seconds since the start of its year 0, a leap year.
fn seconds(clock: u32) -> u64 {
    let f = |shift: u32, mask: u32| (clock >> shift & mask) as u64;
    let (year, month, day) = (f(26, 63), f(22, 15).clamp(1, 12), f(17, 31).max(1));
    let mut days = year * 365 + year.div_ceil(4) + day - 1;
    days += MONTHS[..month as usize - 1].iter().sum::<u64>();
    days += (leap(year) && month > 2) as u64;
    ((days * 24 + f(12, 31)) * 60 + f(6, 63)) * 60 + f(0, 63)
}

fn calendar(seconds: u64) -> u32 {
    let (mut days, rest) = (seconds / 86_400, seconds % 86_400);
    let mut year = 0;
    while days >= 365 + leap(year) as u64 {
        days -= 365 + leap(year) as u64;
        year += 1;
    }
    let mut month = 0;
    loop {
        let len = MONTHS[month] + (month == 1 && leap(year)) as u64;
        if days < len {
            break;
        }
        days -= len;
        month += 1;
    }
    let date = (year & 63) << 26 | (month as u64 + 1) << 22 | (days + 1) << 17;
    (date | (rest / 3600) << 12 | (rest / 60 % 60) << 6 | (rest % 60)) as u32
}

impl Rtc {
    fn mode(&self) -> u32 {
        self.control >> 2 & 3
    }
    /// The value after which the counter starts again.
    fn top(&self) -> u64 {
        match self.mode() {
            1 => self.period as u64,
            0 if self.control & CLEAR != 0 => self.compare as u64,
            _ => 0xffff_ffff,
        }
    }
}

impl Soc {
    fn rtc_rate(&self) -> Rate {
        if self.rtc.control & ENABLE == 0 {
            return Rate::default();
        }
        // Prescaler up to 1024: DS 19.8.1.
        self.rate(channel::RTC)
            .slower(1 << (self.rtc.control >> 8 & 15).min(10))
    }

    /// Brings the counter to the present.
    fn rtc_now(&mut self) {
        let rate = self.rtc_rate();
        let ticks = rate.ticks(self.now.saturating_sub(self.rtc.at));
        let rtc = &mut self.rtc;
        if ticks == 0 {
            if !rate.on() {
                rtc.at = self.now;
            }
            return;
        }
        rtc.at += rate.len(ticks);
        rtc.count += ticks;
        let top = rtc.top();
        if rtc.count > top {
            rtc.count %= top + 1;
        }
    }

    /// The next moment at which something happens.
    pub fn rtc_arm(&mut self) {
        self.rtc_now();
        self.interrupt(irq::RTC, self.rtc.flags & self.rtc.inten != 0);
        let rtc = &self.rtc;
        let left = |target: u64| {
            if target > rtc.count {
                target - rtc.count
            } else {
                target + rtc.top() + 1 - rtc.count
            }
        };
        let mut next = left(0);
        match rtc.mode() {
            0 => next = next.min(left(rtc.compare as u64)),
            1 => {
                for compare in [rtc.compare & 0xffff, rtc.compare >> 16] {
                    next = next.min(left(compare as u64));
                }
            }
            // The alarm is looked at once a second.
            _ if rtc.mask != 0 => next = 1,
            _ => {}
        }
        let at = self.rtc.at.saturating_add(self.rtc_rate().len(next));
        self.arm(due::RTC, at);
    }

    pub fn rtc_due(&mut self) {
        self.rtc_now();
        let rtc = &self.rtc;
        let count = rtc.count;
        let hits = match rtc.mode() {
            0 => (count == rtc.compare as u64) as u32,
            1 => (count == (rtc.compare & 0xffff) as u64) as u32 | ((count == (rtc.compare >> 16) as u64) as u32) << 1,
            _ => {
                // DS 19.8.20: seconds, then minutes, hours, days, months, years as well.
                let fields = [0, 0x3f, 0xfff, 0x1_ffff, 0x3f_ffff, 0x3ff_ffff, !0, !0][rtc.mask as usize & 7];
                (rtc.mask != 0 && (calendar(count) ^ rtc.compare) & fields == 0) as u32
            }
        };
        let flags = (hits * COMPARE) | ((count == 0) as u32 * OVERFLOW);
        self.rtc.flags |= flags;
        let events = flags & self.rtc.events >> 8;
        for (bit, number) in [(1, 1), (2, 2), (OVERFLOW, 3)] {
            if events & bit != 0 {
                self.event(number);
            }
        }
        self.rtc_arm();
    }

    pub fn rtc_read(&mut self, o: u32) -> u32 {
        self.rtc_now();
        let rtc = &self.rtc;
        match o {
            0x00 => rtc.control,
            0x04 => rtc.events | rtc.inten << 16 | rtc.inten << 24,
            0x08 => rtc.flags,
            0x0c => rtc.correction,
            0x10 if rtc.mode() == 2 => calendar(rtc.count),
            0x10 => rtc.count as u32,
            0x14 => rtc.period,
            0x18 => rtc.compare,
            0x1c => rtc.mask,
            _ => 0,
        }
    }

    pub fn rtc_write(&mut self, o: u32, w: Lanes) {
        self.rtc_now();
        let rtc = &mut self.rtc;
        match o {
            0x00 => {
                if let Some(v) = w.half(0, rtc.control) {
                    if v & 1 != 0 {
                        *rtc = Rtc::default();
                        rtc.at = self.now;
                    } else {
                        rtc.control = v & 0xfce;
                        if v & ENABLE != 0 && !self.rate(channel::RTC).on() {
                            self.clockless(0x4000_1400, channel::RTC);
                        }
                    }
                }
            }
            0x04 => {
                rtc.events = w.half(0, rtc.events).unwrap_or(rtc.events);
                rtc.inten &= !w.byte(2).unwrap_or(0);
                rtc.inten |= w.byte(3).unwrap_or(0) & 0x83;
                if rtc.events & 0xff != 0 {
                    self.unmodelled(0x4000_1404, "periodic events");
                }
            }
            0x08 => rtc.flags &= !w.byte(0).unwrap_or(0),
            0x0c => rtc.correction = w.over(rtc.correction) & 0xff,
            0x10 => {
                let old = if rtc.mode() == 2 {
                    calendar(rtc.count)
                } else {
                    rtc.count as u32
                };
                let v = w.over(old);
                rtc.count = match rtc.mode() {
                    2 => seconds(v),
                    1 => v as u64 & 0xffff,
                    _ => v as u64,
                };
                rtc.at = self.now;
            }
            0x14 => rtc.period = w.over(rtc.period) & 0xffff,
            0x18 => rtc.compare = w.over(rtc.compare),
            0x1c => rtc.mask = w.over(rtc.mask) & 7,
            _ => {}
        }
        self.rtc_arm();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_goes_there_and_back() {
        for clock in [
            1 << 22 | 1 << 17,
            26 << 26 | 12 << 22 | 31 << 17 | 23 << 12 | 59 << 6 | 59,
            28 << 26 | 2 << 22 | 29 << 17 | 12 << 12,
            28 << 26 | 3 << 22 | 1 << 17,
        ] {
            assert_eq!(calendar(seconds(clock)), clock, "{clock:#x}");
        }
        assert_eq!(
            seconds(27 << 26 | 1 << 22 | 1 << 17) - seconds(26 << 26 | 12 << 22 | 31 << 17),
            86_400
        );
    }
}
