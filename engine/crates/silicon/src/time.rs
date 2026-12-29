use std::collections::BTreeMap;

/// Simulated time in picoseconds.
pub type Ps = u64;

/// One microsecond in picoseconds (SI).
pub const US: Ps = 1_000_000;
/// One millisecond in picoseconds (SI).
pub const MS: Ps = 1_000_000_000;
/// One second in picoseconds (SI).
pub const SEC: Ps = 1_000_000_000_000;
/// A sentinel later than any ordinary simulated deadline.
pub const NEVER: Ps = u64::MAX;

/// A fixed rational frequency in hertz.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    numerator: u64,
    denominator: u64,
    /// The period, if it is a whole number of picoseconds. Most clocks have one, and then no
    /// 128-bit division is needed.
    period: Option<u64>,
}

impl Clock {
    /// Creates a clock with a whole-hertz frequency.
    pub const fn new(hz: u64) -> Self {
        Self::from_ratio(hz, 1)
    }

    /// Creates a clock running at `numerator / denominator` hertz.
    pub const fn from_ratio(numerator: u64, denominator: u64) -> Self {
        assert!(numerator > 0, "clock frequency must be positive");
        assert!(denominator > 0, "clock denominator must be positive");
        let length = SEC as u128 * denominator as u128;
        let whole = length.is_multiple_of(numerator as u128) && length / numerator as u128 <= u64::MAX as u128;
        let period = if whole {
            Some((length / numerator as u128) as u64)
        } else {
            None
        };
        Self {
            numerator,
            denominator,
            period,
        }
    }

    /// Returns the first cycle whose exact boundary is at or after `t`.
    pub fn at_or_after(&self, t: Ps) -> u64 {
        if let Some(period) = self.period {
            return t.div_ceil(period);
        }
        let cycles = t as u128 * self.numerator as u128;
        let cycle = cycles.div_ceil(SEC as u128 * self.denominator as u128);
        u64::try_from(cycle).unwrap_or(u64::MAX)
    }

    /// Returns the last cycle whose exact boundary is before `t`, if one exists.
    pub fn before(&self, t: Ps) -> Option<u64> {
        if t == 0 {
            return None;
        }
        if let Some(period) = self.period {
            return Some((t - 1) / period);
        }
        let cycles = t as u128 * self.numerator as u128;
        let cycle = (cycles - 1) / (SEC as u128 * self.denominator as u128);
        Some(u64::try_from(cycle).unwrap_or(u64::MAX))
    }

    /// Returns a cycle boundary rounded down so `at_or_after(time(n))` is `n`.
    pub fn time(&self, cycle: u64) -> Ps {
        if let Some(period) = self.period {
            return cycle.checked_mul(period).unwrap_or(NEVER);
        }
        let dividend = (cycle as u128)
            .checked_mul(SEC as u128)
            .and_then(|value| value.checked_mul(self.denominator as u128));
        let Some(dividend) = dividend else {
            return NEVER;
        };
        let at = dividend / (self.numerator as u128);
        u64::try_from(at).unwrap_or(NEVER)
    }
}

/// One replaceable deadline slot for each event source.
#[derive(Clone, Debug, Default)]
pub struct Deadlines {
    slots: BTreeMap<u32, Ps>,
}

impl Deadlines {
    /// Arms or replaces the deadline for one source.
    pub fn arm(&mut self, source: u32, at: Ps) {
        self.slots.insert(source, at);
    }

    /// Returns the earliest deadline, breaking ties by source number.
    pub fn next(&self) -> Option<(u32, Ps)> {
        self.slots
            .iter()
            .map(|(source, at)| (*source, *at))
            .min_by_key(|(source, at)| (*at, *source))
    }

    /// Removes and returns the earliest deadline.
    pub fn take(&mut self) -> Option<(u32, Ps)> {
        let (source, at) = self.next()?;
        self.slots.remove(&source);
        Some((source, at))
    }
}
