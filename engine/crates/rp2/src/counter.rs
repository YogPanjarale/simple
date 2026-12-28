use silicon::time::{Clock, Ps, NEVER};

/// Counts the edges of a clock whose frequency changes. Nothing is stepped: the count is
/// computed when somebody looks.
#[derive(Clone, Copy, Debug)]
pub struct Counter {
    /// The count at time `at`.
    count: u64,
    at: Ps,
    hz: u64,
    /// `None` while it stands still.
    clock: Option<Clock>,
}

impl Counter {
    pub fn stopped() -> Counter {
        Counter {
            count: 0,
            at: 0,
            hz: 0,
            clock: None,
        }
    }

    pub fn hz(&self) -> u64 {
        self.hz
    }

    /// The last count reached at time `t`.
    pub fn count(&self, t: Ps) -> u64 {
        let gone = t.saturating_sub(self.at).saturating_add(1);
        self.count + self.clock.and_then(|clock| clock.before(gone)).unwrap_or(0)
    }

    /// The first count that is not before time `t`.
    pub fn next(&self, t: Ps) -> u64 {
        match self.clock {
            _ if t == NEVER => u64::MAX,
            _ if t <= self.at => self.count,
            Some(clock) => self.count.saturating_add(clock.at_or_after(t - self.at)),
            None => u64::MAX,
        }
    }

    /// When a count is reached. Counts of the past give the time of the last change.
    pub fn time(&self, count: u64) -> Ps {
        match self.clock {
            _ if count <= self.count => self.at,
            Some(clock) => self.at.saturating_add(clock.time(count - self.count)),
            None => NEVER,
        }
    }

    /// Goes on from `count` at time `t` with another frequency.
    pub fn set(&mut self, t: Ps, count: u64, hz: u64) {
        *self = Counter {
            count,
            at: t,
            hz,
            clock: (hz != 0).then(|| Clock::new(hz)),
        };
    }

    /// Changes the frequency; the part of a period already gone is lost.
    pub fn retune(&mut self, t: Ps, hz: u64) {
        if hz != self.hz {
            self.set(t, self.count(t), hz);
        }
    }
}
