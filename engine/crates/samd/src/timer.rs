//! The timers: TCC0 to TCC2 (DS 31) are 0 to 2 here, TC3 to TC5 (DS 30) are 3 to 5. The count is
//! worked out when somebody looks; a deadline stands at the next moment that matters.

use crate::clocks::{channel, Rate};
use crate::port::signal;
use crate::soc::{due, irq, Lanes, Soc};
use silicon::time::Ps;

pub const TIMERS: usize = 6;
const RESET: u32 = 1;
const ENABLE: u32 = 2;

/// CTRLB: count down, hold the buffers, stop after one round.
const DOWN: u32 = 1;
const LOCK: u32 = 2;
const ONCE: u32 = 4;

const OVERFLOW: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wave {
    /// The output turns at each match.
    Turn,
    /// The same, and the count starts again at CC0.
    TurnTop,
    Pwm,
    /// CC0 is the top; output 0 shows a pulse, output 1 the PWM of CC1.
    PwmTop,
    /// Up and down.
    Both,
}

pub struct Timer {
    n: usize,
    a: u32,
    b: u32,
    c: u32,
    drive: u32,
    weave: u32,
    fault: [u32; 2],
    events: u32,
    inten: u32,
    /// Flags as INTFLAG shows them.
    flags: u32,
    wave: u32,
    pattern: u32,
    period: u32,
    compare: [u32; 4],
    /// Values that wait for the next round.
    next: [Option<u32>; 4],
    next_period: Option<u32>,
    next_pattern: Option<u32>,
    count: u32,
    /// Counting down in the second half of a two-sided wave.
    back: bool,
    at: Ps,
    rate: Rate,
    stopped: bool,
    high: [bool; 4],
}

impl Timer {
    pub fn all() -> [Timer; TIMERS] {
        std::array::from_fn(Timer::fresh)
    }

    fn fresh(n: usize) -> Timer {
        let mut timer = Timer {
            n,
            a: 0,
            b: 0,
            c: 0,
            drive: 0,
            weave: 0,
            fault: [0; 2],
            events: 0,
            inten: 0,
            flags: 0,
            wave: 0,
            pattern: 0,
            period: 0,
            compare: [0; 4],
            next: [None; 4],
            next_period: None,
            next_pattern: None,
            count: 0,
            back: false,
            at: 0,
            rate: Rate::default(),
            stopped: true,
            high: [false; 4],
        };
        timer.period = if timer.big() { timer.max() } else { 0xff };
        timer
    }

    pub fn later(&mut self, gone: Ps) {
        self.at += gone;
    }

    /// One of the TCC.
    fn big(&self) -> bool {
        self.n < 3
    }

    fn channels(&self) -> usize {
        if self.n == 0 {
            4
        } else {
            2
        }
    }

    /// DS table 31-1 and 30.6.2.3.
    fn max(&self) -> u32 {
        match self.n {
            0 | 1 => 0xff_ffff,
            2 => 0xffff,
            _ => match self.a >> 2 & 3 {
                0 => 0xffff,
                1 => 0xff,
                _ => !0,
            },
        }
    }

    fn byte_wide(&self) -> bool {
        !self.big() && self.a >> 2 & 3 == 1
    }

    fn kind(&self) -> Wave {
        if self.big() {
            match self.wave & 7 {
                0 => Wave::Turn,
                1 => Wave::TurnTop,
                2 | 3 => Wave::Pwm,
                _ => Wave::Both,
            }
        } else {
            match self.a >> 5 & 3 {
                0 => Wave::Turn,
                1 => Wave::TurnTop,
                2 => Wave::Pwm,
                _ => Wave::PwmTop,
            }
        }
    }

    fn top(&self) -> u32 {
        match self.kind() {
            Wave::TurnTop | Wave::PwmTop => self.compare[0],
            _ if self.big() || self.byte_wide() => self.period,
            _ => self.max(),
        }
    }

    fn down(&self) -> bool {
        self.b & DOWN != 0
    }

    fn runs(&self) -> bool {
        self.a & ENABLE != 0 && !self.stopped && self.rate.on()
    }

    /// The channel's flag.
    fn matched(&self, channel: usize) -> u32 {
        1 << if self.big() { 16 + channel } else { 4 + channel }
    }

    /// Whether a channel captures instead of comparing.
    fn captures(&self, channel: usize) -> bool {
        if self.big() {
            self.a >> (24 + channel) & 1 != 0
        } else {
            self.c >> (4 + channel) & 1 != 0
        }
    }

    /// Ticks until the count is `target`, at least one; `None` if it never is.
    fn until(&self, target: u32) -> Option<u64> {
        let (count, top, target) = (self.count as u64, self.top() as u64, target as u64);
        if self.kind() == Wave::Both {
            if target > top || top == 0 {
                return None;
            }
            let round = 2 * top;
            // The place in a round: up from 0 to the top, and back.
            let here = if self.back {
                round - count.min(top)
            } else {
                count.min(top)
            };
            let gap = |to: u64| match (to + round - here % round) % round {
                0 => round,
                gap => gap,
            };
            return Some(gap(target).min(gap((round - target) % round)));
        }
        if self.down() {
            return if target < count {
                Some(count - target)
            } else {
                (target <= top).then(|| count + 1 + top - target)
            };
        }
        if target > count {
            // Beyond the top the counter runs on to its end.
            (target <= top || count > top).then(|| target - count)
        } else if count > top {
            Some(self.max() as u64 - count + 1 + target)
        } else {
            Some(top - count + 1 + target)
        }
    }

    /// Moves the count on.
    fn advance(&mut self, ticks: u64) {
        let (count, top) = (self.count as u64, self.top() as u64);
        if self.kind() == Wave::Both {
            let round = (2 * top).max(1);
            let here = if self.back {
                round - count.min(top)
            } else {
                count.min(top)
            };
            let here = (here + ticks) % round;
            self.back = here >= top && top != 0;
            self.count = if here > top { round - here } else { here } as u32;
            return;
        }
        let round = top + 1;
        self.count = if self.down() {
            if ticks <= count {
                count - ticks
            } else {
                top - (ticks - count - 1) % round
            }
        } else if count > top && count + ticks <= self.max() as u64 {
            count + ticks
        } else if count > top {
            (count + ticks - self.max() as u64 - 1) % round
        } else {
            (count + ticks) % round
        } as u32;
    }

    /// Output `o` as the pin shows it.
    fn output(&self, o: usize) -> bool {
        let channel = if self.big() {
            match self.weave & 3 {
                // DS table 31-4.
                0 => o % self.channels(),
                1 => o % (self.channels() / 2).max(1),
                2 => 0,
                _ => (o != 0) as usize,
            }
        } else {
            o
        };
        let mut high = self.high[channel];
        if self.big() {
            // A pattern overrides the wave: DS 31.6.3.9.
            if self.pattern >> o & 1 != 0 {
                high = self.pattern >> (8 + o) & 1 != 0;
            }
            return high != (self.drive >> (16 + o) & 1 != 0);
        }
        high != (self.c >> o & 1 != 0)
    }

    fn pulse_width(&mut self) {
        let polarity = |channel: usize| self.big() && self.wave >> (16 + channel) & 1 != 0;
        let level: [bool; 4] = std::array::from_fn(|i| (self.count < self.compare[i]) != polarity(i));
        match self.kind() {
            Wave::Pwm | Wave::Both => self.high = level,
            Wave::PwmTop => {
                self.high = level;
                self.high[0] = self.count == self.top();
            }
            _ => {}
        }
    }
}

impl Soc {
    fn timer_base(n: usize) -> u32 {
        0x4200_2000 + 0x400 * n as u32
    }

    pub fn timer_output(&self, s: u8) -> Option<bool> {
        let n = (0..TIMERS).rev().find(|n| signal::TIMER[*n] <= s)?;
        let timer = &self.timer[n];
        (timer.a & ENABLE != 0).then(|| timer.output((s - signal::TIMER[n]) as usize))
    }

    fn timer_outputs(&self, n: usize) -> std::ops::Range<u8> {
        let end = signal::TIMER.get(n + 1).copied().unwrap_or(signal::EXTINT);
        signal::TIMER[n]..end
    }

    fn timer_show(&mut self, n: usize) {
        for s in self.timer_outputs(n) {
            self.drive(s);
        }
    }

    /// A pin was given to a timer: from now on each edge matters.
    pub fn timer_routed(&mut self, s: u8) {
        if let Some(n) = (0..TIMERS).find(|n| self.timer_outputs(*n).contains(&s)) {
            self.timer_now(n);
            self.timer_arm(n);
        }
    }

    /// Brings the count to the present.
    fn timer_now(&mut self, n: usize) {
        let now = self.now;
        let timer = &mut self.timer[n];
        if !timer.runs() {
            timer.at = now;
            return;
        }
        let ticks = timer.rate.ticks(now.saturating_sub(timer.at));
        if ticks != 0 {
            timer.at += timer.rate.len(ticks);
            timer.advance(ticks);
            timer.pulse_width();
        }
    }

    /// The generic clock changed.
    pub fn timer_clock(&mut self, n: usize) {
        self.timer_now(n);
        let scale = [1, 2, 4, 8, 16, 64, 256, 1024][(self.timer[n].a >> 8 & 7) as usize];
        let rate = self.rate(channel::TIMER[n]).slower(scale);
        let timer = &mut self.timer[n];
        timer.rate = rate;
        timer.at = self.now;
        self.timer_arm(n);
    }

    fn timer_arm(&mut self, n: usize) {
        let timer = &self.timer[n];
        self.interrupt(irq::TIMER + n, timer.flags & timer.inten != 0);
        let shown = self.timer_outputs(n).any(|s| self.port.routed(s)) || self.dma.waits_for_timers();
        let timer = &self.timer[n];
        if !timer.runs() {
            return self.disarm(due::TIMER + n);
        }
        let waits = timer.next.iter().any(Option::is_some)
            || timer.next_period.is_some()
            || timer.next_pattern.is_some()
            || timer.b & ONCE != 0
            || timer.events & 0x0f0f_3f00 != 0;
        let mut next: Option<u64> = None;
        let mut take = |ticks: Option<u64>| next = next.into_iter().chain(ticks).min();
        // Nobody notices what only sets a flag again.
        if shown || waits || timer.flags & OVERFLOW == 0 {
            take(if timer.down() && timer.kind() != Wave::Both {
                timer.until(timer.top())
            } else {
                timer.until(0)
            });
            if timer.kind() == Wave::PwmTop {
                take(timer.until(timer.top()));
            }
        }
        for channel in (0..timer.channels()).filter(|channel| !timer.captures(*channel)) {
            if shown || waits || timer.flags & timer.matched(channel) == 0 {
                take(timer.until(timer.compare[channel]));
                // Counting down, a pulse begins one tick after the match.
                if shown && timer.compare[channel] != 0 && (timer.down() || timer.kind() == Wave::Both) {
                    take(timer.until(timer.compare[channel] - 1));
                }
            }
        }
        let at = next.map_or(silicon::time::NEVER, |ticks| {
            timer.at.saturating_add(timer.rate.len(ticks))
        });
        self.arm(due::TIMER + n, at);
    }

    pub fn timer_due(&mut self, n: usize) {
        let before = self.timer[n].at;
        self.timer_now(n);
        let timer = &mut self.timer[n];
        let count = timer.count;
        // Not the count: a whole round may have gone by and left it as it was.
        if timer.at == before && timer.top() != 0 && timer.kind() != Wave::Both {
            // Rounding brought this a moment early.
            return self.timer_arm(n);
        }
        let mut news = 0;
        let start = if timer.down() && timer.kind() != Wave::Both {
            timer.top()
        } else {
            0
        };
        let round = count == start;
        if round {
            news |= OVERFLOW;
            if timer.b & LOCK == 0 {
                for channel in 0..4 {
                    if let Some(value) = timer.next[channel].take() {
                        timer.compare[channel] = value;
                    }
                }
                timer.period = timer.next_period.take().unwrap_or(timer.period);
                timer.pattern = timer.next_pattern.take().unwrap_or(timer.pattern);
            }
        }
        for channel in 0..timer.channels() {
            // With the top in CC0 the round itself is the match.
            let turn_top = timer.kind() == Wave::TurnTop && channel == 0;
            if !timer.captures(channel) && (count == timer.compare[channel] && !turn_top || turn_top && round) {
                news |= timer.matched(channel);
                if matches!(timer.kind(), Wave::Turn | Wave::TurnTop) {
                    timer.high[channel] = !timer.high[channel];
                }
            }
        }
        timer.pulse_width();
        timer.flags |= news;
        if round && timer.b & ONCE != 0 {
            timer.stopped = true;
        }
        self.timer_show(n);
        self.timer_tell(n, news);
        self.timer_arm(n);
    }

    /// Events and DMA requests of a timer. DS tables 20-2 and 24-6.
    fn timer_tell(&mut self, n: usize, news: u32) {
        let timer = &self.timer[n];
        let (events, big) = (timer.events, timer.big());
        let first_event = [34, 41, 46, 51, 54, 57][n];
        let first_request = [0x0d, 0x12, 0x15, 0x18, 0x1b, 0x1e][n];
        if news & OVERFLOW != 0 {
            if events >> 8 & 1 != 0 {
                self.event(first_event);
            }
            self.dma_pulse(first_request);
        }
        for channel in 0..self.timer[n].channels() {
            if news & self.timer[n].matched(channel) == 0 {
                continue;
            }
            let (bit, offset) = if big { (24 + channel, 3) } else { (12 + channel, 1) };
            if events >> bit & 1 != 0 {
                self.event(first_event + offset + channel as u32);
            }
            self.dma_pulse(first_request + 1 + channel as u32);
        }
    }

    /// An event for a timer: `user` as in DS table 24-5.
    pub fn timer_event(&mut self, user: usize) {
        let (n, input) = match user {
            4..=9 => (0, user - 4),
            10..=13 => (1, user - 10),
            14..=17 => (2, user - 14),
            _ => (user - 15, 0),
        };
        self.timer_now(n);
        let timer = &mut self.timer[n];
        let action = timer.events >> (3 * input.min(1)) & 7;
        if timer.big() {
            if input >= 2 {
                let channel = input - 2;
                if timer.captures(channel) {
                    timer.compare[channel] = timer.count;
                    let flag = timer.matched(channel);
                    timer.flags |= flag;
                    self.timer_tell(n, flag);
                }
                return self.timer_arm(n);
            }
            match action {
                0 => {}
                1 => self.timer_command(n, 1),
                2 if input == 0 => {
                    let timer = &mut self.timer[n];
                    timer.advance(1);
                    timer.pulse_width();
                }
                _ => self.unmodelled(Self::timer_base(n) + 0x20, "this event action"),
            }
            return self.timer_arm(n);
        }
        if timer.events >> 5 & 1 == 0 {
            return;
        }
        match action {
            0 => {
                for channel in 0..2 {
                    if self.timer[n].captures(channel) {
                        let timer = &mut self.timer[n];
                        timer.compare[channel] = timer.count;
                        let flag = timer.matched(channel);
                        timer.flags |= flag;
                        self.timer_tell(n, flag);
                    }
                }
            }
            1 => self.timer_command(n, 1),
            2 => {
                timer.advance(1);
                timer.pulse_width();
                self.timer_show(n);
            }
            3 => timer.stopped = false,
            // Period and pulse width need both edges, which an event does not tell apart here.
            _ => self.unmodelled(Self::timer_base(n) + 0x0a, "period and pulse width capture"),
        }
        self.timer_arm(n);
    }

    fn timer_command(&mut self, n: usize, command: u32) {
        let timer = &mut self.timer[n];
        match command {
            1 => {
                timer.count = if timer.down() { timer.top() } else { 0 };
                (timer.back, timer.stopped) = (false, false);
                timer.at = self.now;
                timer.pulse_width();
            }
            2 => timer.stopped = true,
            _ => {}
        }
        self.timer_show(n);
    }

    pub fn timer_read(&mut self, n: usize, o: u32) -> u32 {
        self.timer_now(n);
        let timer = &self.timer[n];
        let on = timer.a & ENABLE != 0;
        let waits = on && !timer.rate.on();
        if !timer.big() {
            let status = (timer.stopped as u32) << 3 | (waits as u32) << 7;
            let pair = if timer.byte_wide() {
                timer.compare[0] | timer.compare[1] << 8
            } else if timer.max() == 0xffff {
                timer.compare[0] | timer.compare[1] << 16
            } else {
                timer.compare[0]
            };
            return match o {
                0x00 => timer.a,
                0x04 => (timer.b * 0x101) | (timer.c << 16),
                0x08 => timer.events << 16,
                0x0c => (timer.inten * 0x101) | (timer.flags << 16) | status << 24,
                0x10 => timer.count,
                0x14 if timer.byte_wide() => timer.period,
                0x18 => pair,
                0x1c => timer.compare[1],
                _ => 0,
            };
        }
        match o {
            0x00 => timer.a,
            0x04 => timer.b * 0x101,
            0x08 => waits as u32 * 3,
            0x0c | 0x10 => timer.fault[(o as usize - 0x0c) / 4],
            0x14 => timer.weave,
            0x18 => timer.drive,
            0x20 => timer.events,
            0x24 | 0x28 => timer.inten,
            0x2c => timer.flags,
            0x30 => {
                let full = |buffer: bool, bit: u32| (buffer as u32) << bit;
                let channels = (0..4).fold(0, |v, i| v | full(timer.next[i].is_some(), 16 + i as u32));
                timer.stopped as u32
                    | full(timer.next_pattern.is_some(), 5)
                    | full(timer.next_period.is_some(), 7)
                    | channels
            }
            0x34 => timer.count,
            0x38 => timer.pattern,
            0x3c => timer.wave,
            0x40 => timer.period,
            0x44..=0x50 => timer.compare[(o as usize - 0x44) / 4],
            0x64 => timer.next_pattern.unwrap_or(timer.pattern),
            0x68 => timer.wave,
            0x6c => timer.next_period.unwrap_or(timer.period),
            0x70..=0x7c => {
                let i = (o as usize - 0x70) / 4;
                timer.next[i].unwrap_or(timer.compare[i])
            }
            _ => 0,
        }
    }

    pub fn timer_write(&mut self, n: usize, o: u32, mut w: Lanes) {
        // A TC has READREQ in the upper half of this word, DS 30.8.2. The count can always be
        // read, so asking for it does nothing.
        if o == 0 && !self.timer[n].big() {
            (w.v, w.m) = (w.v & 0xffff, w.m & 0xffff);
            if w.m == 0 {
                return;
            }
        }
        self.timer_now(n);
        if o == 0 {
            return self.timer_control(n, w);
        }
        let timer = &mut self.timer[n];
        let max = timer.max();
        if o == 0x04 {
            let command = w.byte(1).unwrap_or(0) >> 6;
            timer.b &= !(w.byte(0).unwrap_or(0) & 0x3f);
            timer.b |= w.byte(1).unwrap_or(0) & 0x3f;
            if !timer.big() {
                timer.c = w.byte(2).unwrap_or(timer.c);
            } else if w.byte(1).unwrap_or(0) >> 5 == 3 {
                // CMD 3 of a TCC: copy the buffers now.
                for channel in 0..4 {
                    timer.compare[channel] = timer.next[channel].take().unwrap_or(timer.compare[channel]);
                }
                timer.period = timer.next_period.take().unwrap_or(timer.period);
            }
            // The two kinds have the command in different bits: DS 30.8.4 and 31.8.3.
            let command = if timer.big() {
                w.byte(1).unwrap_or(0) >> 5
            } else {
                command
            };
            if matches!(command, 1 | 2) {
                self.timer_command(n, command);
            }
            self.timer_changed(n);
            return;
        }
        if !timer.big() {
            match o {
                0x08 => timer.events = w.half(1, timer.events).unwrap_or(timer.events),
                0x0c => {
                    timer.inten &= !w.byte(0).unwrap_or(0);
                    timer.inten |= w.byte(1).unwrap_or(0) & 0x3b;
                    timer.flags &= !w.byte(2).unwrap_or(0);
                }
                0x10 => timer.count = w.over(timer.count) & max,
                0x14 => timer.period = w.over(timer.period) & 0xff,
                0x18 if timer.byte_wide() => {
                    timer.compare[0] = w.byte(0).unwrap_or(timer.compare[0]);
                    timer.compare[1] = w.byte(1).unwrap_or(timer.compare[1]);
                }
                0x18 if max == 0xffff => {
                    timer.compare[0] = w.half(0, timer.compare[0]).unwrap_or(timer.compare[0]);
                    timer.compare[1] = w.half(1, timer.compare[1]).unwrap_or(timer.compare[1]);
                }
                0x18 => timer.compare[0] = w.over(timer.compare[0]),
                0x1c => timer.compare[1] = w.over(timer.compare[1]),
                _ => {}
            }
            self.timer_changed(n);
            return;
        }
        let on = timer.a & ENABLE != 0;
        match o {
            0x0c | 0x10 => {
                let fault = &mut timer.fault[(o as usize - 0x0c) / 4];
                *fault = w.over(*fault);
                if w.v != 0 {
                    self.unmodelled(Self::timer_base(n) + o, "fault inputs");
                }
            }
            0x14 | 0x18 if on => self.locked(Self::timer_base(n) + o),
            0x14 => {
                timer.weave = w.over(timer.weave);
                if timer.weave & 0xf00 != 0 {
                    self.unmodelled(Self::timer_base(n) + o, "dead times");
                }
            }
            0x18 => timer.drive = w.over(timer.drive),
            0x20 => timer.events = w.over(timer.events),
            0x24 => timer.inten &= !w.v,
            0x28 => timer.inten |= w.v,
            0x2c => timer.flags &= !w.v,
            0x34 => timer.count = w.over(timer.count) & max,
            0x38 => timer.pattern = w.over(timer.pattern),
            0x3c | 0x68 => timer.wave = w.over(timer.wave),
            0x40 => timer.period = w.over(timer.period) & max,
            0x44..=0x50 => {
                let i = (o as usize - 0x44) / 4;
                timer.compare[i] = w.over(timer.compare[i]) & max;
            }
            // Without a running counter there is no next round, and the value waits.
            0x64 => timer.next_pattern = Some(w.over(timer.next_pattern.unwrap_or(timer.pattern))),
            0x6c => timer.next_period = Some(w.over(timer.next_period.unwrap_or(timer.period)) & max),
            0x70..=0x7c => {
                let i = (o as usize - 0x70) / 4;
                timer.next[i] = Some(w.over(timer.next[i].unwrap_or(timer.compare[i])) & max);
            }
            _ => {}
        }
        self.timer_changed(n);
    }

    fn timer_changed(&mut self, n: usize) {
        self.timer[n].pulse_width();
        self.timer_show(n);
        self.timer_arm(n);
    }

    fn timer_control(&mut self, n: usize, w: Lanes) {
        let clocked = self.rate(channel::TIMER[n]).on();
        let timer = &mut self.timer[n];
        let old = timer.a;
        let v = w.over(old);
        if v & (RESET | ENABLE) == ENABLE && old & ENABLE == 0 && !clocked {
            self.clockless(Self::timer_base(n), channel::TIMER[n]);
        }
        let timer = &mut self.timer[n];
        if v & RESET != 0 {
            *timer = Timer::fresh(n);
        } else if old & ENABLE != 0 && v & ENABLE != 0 {
            if v != old {
                self.locked(Self::timer_base(n));
            }
        } else {
            timer.a = v;
            timer.stopped = v & ENABLE == 0;
            timer.back = false;
            if v & ENABLE != 0 && timer.down() && timer.count == 0 {
                timer.count = timer.top();
            }
        }
        self.timer_clock(n);
        self.timer_changed(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(wave: u32, period: u32) -> Timer {
        let mut timer = Timer::all().into_iter().next().unwrap();
        (timer.wave, timer.period) = (wave, period);
        timer
    }

    #[test]
    fn the_count_agrees_with_the_ticks_to_a_target() {
        for (wave, down) in [(2, false), (2, true), (5, false)] {
            for start in 0..10 {
                for target in 0..10 {
                    let mut t = timer(wave, 9);
                    (t.count, t.b) = (start, down as u32);
                    let ticks = t.until(target).unwrap();
                    let mut slow = 0;
                    loop {
                        t.advance(1);
                        slow += 1;
                        if t.count == target {
                            break;
                        }
                    }
                    assert_eq!(ticks, slow, "wave {wave} down {down} from {start} to {target}");
                }
            }
        }
    }

    #[test]
    fn a_two_sided_wave_has_twice_the_length() {
        let mut t = timer(5, 10);
        t.compare[0] = 3;
        let high: usize = (0..20)
            .map(|_| {
                t.advance(1);
                t.pulse_width();
                t.high[0] as usize
            })
            .sum();
        assert_eq!((t.count, high), (0, 5));
    }
}
