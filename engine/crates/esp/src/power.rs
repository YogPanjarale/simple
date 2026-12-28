//! Supply current. Every figure is a typical value at 3.3 V and 25 degrees from
//! the tables "Current Consumption" of the two data sheets (from memory: the
//! documents could not be reached while this was written).

use crate::sys::Model;
use silicon::time::{Ps, SEC};

/// Milliamps while the CPU waits, and on top of that while it runs.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Level {
    pub idle: f64,
    pub run: f64,
}

pub enum Mode {
    /// CHIP_EN is low.
    Off,
    DeepSleep,
    LightSleep,
    On {
        hz: u64,
    },
}

impl Level {
    pub fn of(m: Model, mode: Mode) -> Level {
        let c6 = m == Model::C6;
        let flat = |idle| Level { idle, run: 0.0 };
        match mode {
            Mode::Off => flat(0.001),
            Mode::DeepSleep => flat(if c6 { 0.007 } else { 0.005 }),
            Mode::LightSleep => flat(if c6 { 0.18 } else { 0.13 }),
            Mode::On { hz } => {
                // Straight lines through the rows for 80 and 160 MHz, all
                // peripheral clocks off.
                let mhz = hz as f64 / 1e6;
                let (idle, run) = if c6 {
                    (11.0 + 0.0375 * mhz, 11.0 + 0.1 * mhz)
                } else {
                    (10.0 + 0.0375 * mhz, 11.0 + 0.075 * mhz)
                };
                Level { idle, run: run - idle }
            }
        }
    }
}

/// Adds up charge between changes of level.
#[derive(Default)]
pub struct Meter {
    level: Level,
    hz: u64,
    at: Ps,
    busy: u64,
    /// Milliamps times picoseconds since `from`.
    charge: f64,
    from: Ps,
}

impl Meter {
    fn add(&mut self, t: Ps, busy: u64) {
        let dt = t.saturating_sub(self.at);
        let ran = ((busy - self.busy) as f64 * SEC as f64 / self.hz.max(1) as f64).min(dt as f64);
        self.charge += self.level.idle * dt as f64 + self.level.run * ran;
        (self.at, self.busy) = (self.at.max(t), busy);
    }

    pub fn change(&mut self, t: Ps, busy: u64, hz: u64, level: Level) {
        if level != self.level || hz != self.hz {
            self.add(t, busy);
            (self.level, self.hz) = (level, hz);
        }
    }

    /// Mean current in amps since the last call.
    pub fn read(&mut self, t: Ps, busy: u64) -> f64 {
        self.add(t, busy);
        let dt = self.at - self.from;
        let ma = if dt == 0 {
            self.level.idle
        } else {
            self.charge / dt as f64
        };
        (self.charge, self.from) = (0.0, self.at);
        ma / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::ticks;
    use silicon::time::{MS, US};

    #[test]
    fn mean_current_weighs_every_state() {
        let mut meter = Meter::default();
        meter.change(0, 0, 160_000_000, Level::of(Model::C6, Mode::On { hz: 160_000_000 }));
        // 1 ms, half of it running: 17 mA idle, 27 mA busy.
        let half = ticks(500 * US, 160_000_000);
        assert!((meter.read(MS, half) - 0.022).abs() < 1e-6);
        // Then 1 ms of light sleep and 3 ms of deep sleep.
        meter.change(MS, half, 160_000_000, Level::of(Model::C6, Mode::LightSleep));
        meter.change(2 * MS, half, 160_000_000, Level::of(Model::C6, Mode::DeepSleep));
        assert!((meter.read(5 * MS, half) - (0.18e-3 + 3.0 * 0.007e-3) / 4.0).abs() < 1e-9);
    }
}
