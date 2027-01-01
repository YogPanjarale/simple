//! The three timers: TC0 and TC2 with eight bits (DS 14, 17) and TC1 with sixteen (DS 15).
//!
//! Nothing is stepped. A timer knows the cycle of its last tick and goes on from there, one
//! interesting count after the other, when somebody looks or something is due. What a count
//! causes, flag and pin, happens at the tick that leaves it.

pub const OVERFLOW: u8 = 1;
pub const CAPTURE: u8 = 0x20;
const NEVER: u64 = u64::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wave {
    Normal,
    /// Back to zero after the top.
    Clear,
    Fast,
    /// Up and down. `late`: new compare values count from the bottom, not from the top.
    Phase {
        late: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Top {
    At(u16),
    Compare,
    Capture,
}

pub struct Timer {
    wide: bool,
    /// The prescaler steps of TC2 are its own.
    own: bool,
    pub a: u8,
    pub b: u8,
    count: u16,
    down: bool,
    compare: [u16; 2],
    /// Written, but not in use yet: DS 15.7.
    next: [u16; 2],
    pub capture: u16,
    pub flags: u8,
    pub mask: u8,
    /// Flags that something besides an interrupt waits for, as the trigger of the ADC.
    pub watch: u8,
    /// Levels for the two pins.
    pub out: [bool; 2],
    /// Cycle of the last tick.
    at: u64,
    /// Cycles per tick; 0 while it stands still or counts edges on its pin.
    step: u64,
    /// Where the prescaler began.
    origin: u64,
    /// GTCCR holds the prescaler.
    pub held: bool,
}

impl Timer {
    pub fn new(wide: bool, own: bool) -> Timer {
        Timer {
            wide,
            own,
            a: 0,
            b: 0,
            count: 0,
            down: false,
            compare: [0; 2],
            next: [0; 2],
            capture: 0,
            flags: 0,
            mask: 0,
            watch: 0,
            out: [false; 2],
            at: 0,
            step: 0,
            origin: 0,
            held: false,
        }
    }

    fn mode(&self) -> (Wave, Top) {
        use Wave::*;
        let phase = Phase { late: false };
        if !self.wide {
            return match self.a & 3 | self.b >> 1 & 4 {
                1 => (phase, Top::At(255)),
                2 => (Clear, Top::Compare),
                3 => (Fast, Top::At(255)),
                5 => (phase, Top::Compare),
                7 => (Fast, Top::Compare),
                _ => (Normal, Top::At(255)),
            };
        }
        // DS table 15-5.
        match self.a & 3 | self.b >> 1 & 12 {
            1 => (phase, Top::At(0xff)),
            2 => (phase, Top::At(0x1ff)),
            3 => (phase, Top::At(0x3ff)),
            4 => (Clear, Top::Compare),
            5 => (Fast, Top::At(0xff)),
            6 => (Fast, Top::At(0x1ff)),
            7 => (Fast, Top::At(0x3ff)),
            8 => (Phase { late: true }, Top::Capture),
            9 => (Phase { late: true }, Top::Compare),
            10 => (phase, Top::Capture),
            11 => (phase, Top::Compare),
            12 => (Clear, Top::Capture),
            14 => (Fast, Top::Capture),
            15 => (Fast, Top::Compare),
            _ => (Normal, Top::At(0xffff)),
        }
    }

    fn limit(&self) -> u16 {
        if self.wide {
            0xffff
        } else {
            0xff
        }
    }

    fn top(&self, top: Top) -> u16 {
        match top {
            Top::At(at) => at,
            Top::Compare => self.compare[0],
            Top::Capture => self.capture,
        }
    }

    fn com(&self, channel: usize) -> u8 {
        self.a >> (6 - 2 * channel) & 3
    }

    /// Whether the timer has the pin of a channel: DS 15.8 and tables 15-2 to 15-4.
    pub fn connected(&self, channel: usize) -> bool {
        match (self.com(channel), self.mode()) {
            (0, _) => false,
            (1, (Wave::Fast, top)) if self.wide => channel == 0 && top != Top::At(top_fixed(top)),
            (1, (Wave::Fast | Wave::Phase { .. }, top)) => channel == 0 && top == Top::Compare,
            _ => true,
        }
    }

    /// One count is left upwards or downwards.
    fn matched(&mut self, channel: usize, wave: Wave, down: bool) {
        self.flags |= 2 << channel;
        let out = &mut self.out[channel];
        match (self.a >> (6 - 2 * channel) & 3, wave) {
            (0, _) => {}
            (1, _) => *out = !*out,
            (com, Wave::Phase { .. }) => *out = (com == 2) == down,
            (com, _) => *out = com == 3,
        }
    }

    /// Goes on by at most `most` ticks, up to and over the next count that does something.
    fn hop(&mut self, most: u64) -> u64 {
        let (wave, source) = self.mode();
        let top = self.top(source);
        if self.down {
            let below = self.compare.iter().copied().filter(|at| *at <= self.count);
            let goal = below.max().unwrap_or(0);
            let far = (self.count - goal) as u64;
            if far >= most {
                self.count -= most as u16;
                return most;
            }
            self.count = goal;
            for channel in 0..2 {
                if self.compare[channel] == goal {
                    self.matched(channel, wave, goal != 0);
                }
            }
            if goal == 0 {
                self.flags |= OVERFLOW;
                self.down = false;
                self.count = top.min(1);
                if wave == (Wave::Phase { late: true }) {
                    self.compare = self.next;
                }
            } else {
                self.count -= 1;
            }
            return far + 1;
        }
        // Beyond the top it runs to the end of its range.
        let last = if self.count <= top { top } else { self.limit() };
        let above = self.compare.iter().copied().filter(|at| *at >= self.count);
        let goal = above.min().unwrap_or(last).min(last);
        let far = (goal - self.count) as u64;
        if far >= most {
            self.count += most as u16;
            return most;
        }
        self.count = goal;
        let turns = goal == top && matches!(wave, Wave::Phase { .. });
        for channel in 0..2 {
            if self.compare[channel] == goal {
                self.matched(channel, wave, turns);
            }
        }
        if goal != last {
            self.count += 1;
        } else if turns {
            self.down = top > 0;
            self.count = top.saturating_sub(1);
            if source == Top::Capture {
                self.flags |= CAPTURE;
            }
            if wave == (Wave::Phase { late: false }) {
                self.compare = self.next;
            }
        } else {
            self.count = 0;
            if wave == Wave::Fast || goal == self.limit() {
                self.flags |= OVERFLOW;
            }
            if source == Top::Capture && goal == top {
                self.flags |= CAPTURE;
            }
            if wave == Wave::Fast {
                self.compare = self.next;
                for channel in 0..2 {
                    let com = self.com(channel);
                    if com > 1 {
                        self.out[channel] = com == 2;
                    }
                }
            }
        }
        far + 1
    }

    /// Lets it run up to and including this cycle.
    pub fn advance(&mut self, cycle: u64) {
        if self.step == 0 || self.held || cycle < self.at + self.step {
            return;
        }
        let mut left = (cycle - self.at) / self.step;
        self.at += left * self.step;
        while left > 0 {
            left -= self.hop(left);
        }
    }

    /// The cycle of the next tick that somebody notices.
    pub fn due(&self) -> u64 {
        let connected = [self.connected(0), self.connected(1)];
        let mask = self.mask | self.watch;
        if self.step == 0 || self.held || mask & !self.flags == 0 && connected == [false; 2] {
            return NEVER;
        }
        let watched = |channel: usize| connected[channel] || mask & 2 << channel != 0;
        let marks = (0..2)
            .filter(|channel| watched(*channel))
            .map(|channel| self.compare[channel]);
        let far = if self.down {
            let goal = marks.filter(|at| *at <= self.count).max().unwrap_or(0);
            self.count - goal
        } else {
            let top = self.top(self.mode().1);
            let last = if self.count <= top { top } else { self.limit() };
            marks.filter(|at| *at >= self.count).min().unwrap_or(last).min(last) - self.count
        };
        self.at + (far as u64 + 1) * self.step
    }

    /// An edge on the clock input of the timer, if it counts those: DS table 15-6.
    pub fn edge(&mut self, rising: bool) {
        if self.b & 7 == 6 + rising as u8 && !self.own {
            self.hop(1);
        }
    }

    pub fn captured(&mut self) {
        if self.mode().1 != Top::Capture {
            self.capture = self.count;
            self.flags |= CAPTURE;
        }
    }

    pub fn count(&self) -> u16 {
        self.count
    }

    pub fn set_count(&mut self, value: u16) {
        self.count = value;
    }

    pub fn compare(&self, channel: usize) -> u16 {
        self.next[channel]
    }

    pub fn set_compare(&mut self, channel: usize, value: u16) {
        self.next[channel] = value;
        if matches!(self.mode().0, Wave::Normal | Wave::Clear) {
            self.compare[channel] = value;
        }
    }

    /// The control registers were written: the clock and what is buffered may be others now.
    pub fn configure(&mut self, a: u8, b: u8, cycle: u64) {
        (self.a, self.b) = (a, b);
        let steps: [u64; 8] = if self.own {
            [0, 1, 8, 32, 64, 128, 256, 1024]
        } else {
            [0, 1, 8, 64, 256, 1024, 0, 0]
        };
        self.step = steps[b as usize & 7];
        self.align(cycle);
        if matches!(self.mode().0, Wave::Normal | Wave::Clear) {
            self.compare = self.next;
        }
        if !matches!(self.mode().0, Wave::Phase { .. }) {
            self.down = false;
        }
    }

    /// FOC: what a match would do to the pin, without a flag. DS 15.7.1.
    pub fn force(&mut self, channel: usize) {
        let (wave, _) = self.mode();
        if matches!(wave, Wave::Normal | Wave::Clear) {
            let flags = self.flags;
            self.matched(channel, wave, false);
            self.flags = flags;
        }
    }

    fn align(&mut self, cycle: u64) {
        let gone = cycle.saturating_sub(self.origin);
        self.at = cycle - gone.checked_rem(self.step).unwrap_or(0);
    }

    /// The prescaler begins anew.
    pub fn restart(&mut self, cycle: u64) {
        self.origin = cycle;
        self.align(cycle);
    }

    /// The clock stood still for this many cycles.
    pub fn slept(&mut self, cycles: u64) {
        self.at += cycles;
        self.origin += cycles;
    }
}

/// The number of a fixed top; any other number for the rest.
fn top_fixed(top: Top) -> u16 {
    match top {
        Top::At(at) => at,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Levels of both outputs for the ticks 1 to `n` at a clock without prescaler.
    fn wave(timer: &mut Timer, n: u64) -> [String; 2] {
        let mut seen = [String::new(), String::new()];
        for cycle in 1..=n {
            timer.advance(cycle);
            for (channel, seen) in seen.iter_mut().enumerate() {
                seen.push(if timer.out[channel] { '1' } else { '0' });
            }
        }
        seen
    }

    fn started(wide: bool, a: u8, b: u8, compare: [u16; 2]) -> Timer {
        let mut timer = Timer::new(wide, false);
        for (channel, value) in compare.into_iter().enumerate() {
            timer.set_compare(channel, value);
        }
        timer.configure(a, b, 0);
        timer
    }

    #[test]
    fn fast_pwm_is_high_for_one_tick_more_than_the_compare_value() {
        let mut timer = started(false, 0xa3, 1, [63, 255]);
        timer.advance(256);
        let [a, b] = wave(&mut timer, 256 + 256);
        assert_eq!(a[256..].matches('1').count(), 64);
        assert_eq!(b[256..].matches('1').count(), 256);
    }

    #[test]
    fn phase_correct_pwm_has_twice_the_compare_value_in_510_ticks() {
        for value in [0, 1, 100, 254, 255] {
            let mut timer = started(false, 0x81, 1, [value, 0]);
            timer.advance(510);
            timer.flags = 0;
            let mut high = 0;
            for cycle in 511..=1020 {
                timer.advance(cycle);
                high += timer.out[0] as u16;
            }
            assert_eq!(high, 2 * value, "{value}");
            assert_eq!(timer.flags & OVERFLOW, OVERFLOW);
        }
    }

    #[test]
    fn clearing_on_compare_has_a_period_of_one_tick_more() {
        let mut timer = started(false, 0x42, 1, [9, 0]);
        let [a, _] = wave(&mut timer, 40);
        assert_eq!(a, "0000000001111111111000000000011111111110");
        assert_eq!(timer.flags & OVERFLOW, 0);
    }

    #[test]
    fn a_new_duty_waits_for_the_end_of_the_period() {
        let mut timer = started(false, 0x83, 1, [100, 0]);
        timer.advance(300);
        timer.set_compare(0, 10);
        timer.advance(256 + 60);
        assert!(timer.out[0]);
        timer.advance(512 + 12);
        assert!(!timer.out[0]);
    }

    #[test]
    fn the_next_tick_of_interest_is_neither_early_nor_late() {
        for (a, b) in [(0xa3, 0x01), (0xa1, 0x02), (0x42, 0x03), (0x23, 0x09), (0x00, 0x04)] {
            let mut timer = started(false, a, b, [57, 130]);
            timer.mask = 7;
            let mut flagged = 0;
            for _ in 0..50 {
                let due = timer.due();
                let before = (timer.flags, timer.out);
                timer.advance(due - 1);
                assert_eq!((timer.flags, timer.out), before);
                timer.advance(due);
                // The top of a phase correct count flags nothing.
                flagged += (timer.flags != 0) as u32;
                timer.flags = 0;
            }
            assert!(flagged >= 30, "{flagged}");
        }
    }

    #[test]
    fn sixteen_bits_with_the_capture_register_on_top() {
        // Mode 14 as for servos: 20 ms with prescaler 8 at 16 MHz.
        let mut timer = Timer::new(true, false);
        timer.capture = 39999;
        timer.set_compare(0, 2999);
        timer.configure(0x82, 0x1a, 0);
        timer.advance(8 * 40000);
        assert!(timer.out[0]);
        timer.advance(8 * 42999);
        assert!(timer.out[0]);
        timer.advance(8 * 43000);
        assert!(!timer.out[0]);
        timer.advance(8 * 80000);
        assert!(timer.out[0]);
    }
}
