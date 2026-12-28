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
        Self { numerator, denominator }
    }

    /// Returns the first cycle whose exact boundary is at or after `t`.
    pub fn at_or_after(&self, t: Ps) -> u64 {
        let cycles = t as u128 * self.numerator as u128;
        let cycle = cycles.div_ceil(SEC as u128 * self.denominator as u128);
        u64::try_from(cycle).unwrap_or(u64::MAX)
    }

    /// Returns the last cycle whose exact boundary is before `t`, if one exists.
    pub fn before(&self, t: Ps) -> Option<u64> {
        if t == 0 {
            return None;
        }
        let cycles = t as u128 * self.numerator as u128;
        let cycle = (cycles - 1) / (SEC as u128 * self.denominator as u128);
        Some(u64::try_from(cycle).unwrap_or(u64::MAX))
    }

    /// Returns a cycle boundary rounded down so `at_or_after(time(n))` is `n`.
    pub fn time(&self, cycle: u64) -> Ps {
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
