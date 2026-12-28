//! Supply current. Every figure is a typical value at 3.3 V and 25 degrees from
//! the tables "Current Consumption" of the two data sheets (from memory: the
//! documents could not be reached while this was written).

use crate::sys::Model;
use silicon::time::{Ps, SEC, US};

/// What the radio is doing.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum RadioState {
    #[default]
    Off,
    /// Listening, or between the frames of a conversation.
    Listening,
    /// Sending, with this many milliamps.
    Sending(f64),
}

/// The modulations that the driver uses here.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rate {
    /// 802.11b, 1 Mbit/s with the long preamble: scans, joining, broadcasts.
    B1,
    /// 802.11g, 24 Mbit/s: acknowledgements.
    G24,
    /// 802.11n, 20 MHz, MCS7 with a guard interval of 800 ns: data.
    N7,
}

impl Rate {
    /// Time on air of a frame of so many bytes, checksum included. IEEE 802.11: preamble and
    /// header, then symbols of 4 us with 96 and 260 bits, 22 of them for service and tail.
    pub fn air_time(self, bytes: u32) -> Ps {
        let us = match self {
            Rate::B1 => 192 + 8 * bytes,
            Rate::G24 => 20 + 4 * (22 + 8 * bytes).div_ceil(96),
            Rate::N7 => 36 + 4 * (22 + 8 * bytes).div_ceil(260),
        };
        us as Ps * US
    }

    /// Output power in dBm and supply current in milliamps, from the row of the data sheet.
    fn typical(self, model: Model) -> (f64, f64) {
        match (model, self) {
            (Model::C6, Rate::B1) => (20.5, 382.0),
            (Model::C6, Rate::G24) => (19.0, 316.0),
            (Model::C6, Rate::N7) => (18.0, 295.0),
            (Model::C3, Rate::B1) => (21.0, 335.0),
            (Model::C3, Rate::G24) => (19.0, 285.0),
            (Model::C3, Rate::N7) => (18.5, 276.0),
            (Model::S3 | Model::Esp32, _) => unreachable!("the radio of the chips with two cores is not modelled"),
        }
    }

    /// The same when the driver allows at most `limit` dBm.
    pub fn power(self, model: Model, limit: f64) -> (f64, f64) {
        let (dbm, milliamps) = self.typical(model);
        let limited = dbm.min(limit);
        (limited, milliamps * amplifier(limited) / amplifier(dbm))
    }
}

/// How the current for sending grows with the output power: the rows for Bluetooth LE of the
/// ESP32-C6, at -15, 0, 9 and 20 dBm.
fn amplifier(dbm: f64) -> f64 {
    const ROWS: [(f64, f64); 4] = [(-15.0, 95.0), (0.0, 130.0), (9.0, 190.0), (20.0, 315.0)];
    let first = ROWS.iter().skip(1).position(|row| dbm < row.0).unwrap_or(2);
    let (low, high) = (ROWS[first], ROWS[first + 1]);
    low.1 + (high.1 - low.1) * ((dbm.max(-15.0) - low.0) / (high.0 - low.0))
}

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
        radio: RadioState,
    },
}

impl Level {
    /// ESP32-S3 data sheet v2.2, tables 5-7, 5-9 and 5-10: both cores waiting, and what one core
    /// adds with 32-bit accesses, all peripheral clocks off.
    fn s3(mode: Mode) -> Level {
        /// Megahertz, waiting, one core busy.
        const ROWS: [(f64, f64, f64); 4] = [
            (40.0, 13.2, 16.2),
            (80.0, 22.0, 28.4),
            (160.0, 27.6, 39.9),
            (240.0, 32.9, 51.2),
        ];
        let flat = |idle| Level { idle, run: 0.0 };
        match mode {
            Mode::Off => flat(0.001),
            Mode::DeepSleep => flat(0.008),
            Mode::LightSleep => flat(0.24),
            Mode::On { hz, .. } => {
                let mhz = hz as f64 / 1e6;
                let row = ROWS.iter().skip(1).position(|row| mhz <= row.0).unwrap_or(2);
                let (from, to) = (ROWS[row], ROWS[row + 1]);
                let part = ((mhz - from.0) / (to.0 - from.0)).max(0.0);
                let idle = from.1 + part * (to.1 - from.1);
                let busy = from.2 + part * (to.2 - from.2);
                Level { idle, run: busy - idle }
            }
        }
    }

    pub fn of(m: Model, mode: Mode) -> Level {
        if m == Model::S3 {
            return Level::s3(mode);
        }
        if m == Model::Esp32 {
            return Level::of_esp32(mode);
        }
        let c6 = m == Model::C6;
        let flat = |idle| Level { idle, run: 0.0 };
        match mode {
            Mode::Off => flat(0.001),
            Mode::DeepSleep => flat(if c6 { 0.007 } else { 0.005 }),
            Mode::LightSleep => flat(if c6 { 0.18 } else { 0.13 }),
            Mode::On { hz, radio } => {
                // Straight lines through the rows for 80 and 160 MHz, all
                // peripheral clocks off.
                let mhz = hz as f64 / 1e6;
                let (idle, run) = if c6 {
                    (11.0 + 0.0375 * mhz, 11.0 + 0.1 * mhz)
                } else {
                    (10.0 + 0.0375 * mhz, 11.0 + 0.075 * mhz)
                };
                let radio = match radio {
                    RadioState::Off => idle,
                    RadioState::Listening if c6 => 78.0,
                    RadioState::Listening => 84.0,
                    RadioState::Sending(milliamps) => milliamps,
                };
                Level {
                    idle: radio.max(idle),
                    run: run - idle,
                }
            }
        }
    }
}

impl Level {
    /// The rows "modem-sleep" for both cores, waiting and busy; `run` is for one core.
    fn of_esp32(mode: Mode) -> Level {
        let flat = |idle| Level { idle, run: 0.0 };
        match mode {
            Mode::Off => flat(0.001),
            Mode::DeepSleep => flat(0.01),
            Mode::LightSleep => flat(0.8),
            Mode::On { hz, .. } => {
                let mhz = hz as f64 / 1e6;
                let (idle, busy) = (15.0 + 0.0625 * mhz, 12.5 + 0.23 * mhz);
                Level {
                    idle,
                    run: (busy - idle).max(0.0) / 2.0,
                }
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
    use silicon::time::MS;

    #[test]
    fn mean_current_weighs_every_state() {
        let mut meter = Meter::default();
        let on = |radio| Level::of(Model::C6, Mode::On { hz: 160_000_000, radio });
        meter.change(0, 0, 160_000_000, on(RadioState::Off));
        // 1 ms, half of it running: 17 mA idle, 27 mA busy.
        let half = ticks(500 * US, 160_000_000);
        assert!((meter.read(MS, half) - 0.022).abs() < 1e-6);
        // Then 1 ms of light sleep and 3 ms of deep sleep.
        meter.change(MS, half, 160_000_000, Level::of(Model::C6, Mode::LightSleep));
        meter.change(2 * MS, half, 160_000_000, Level::of(Model::C6, Mode::DeepSleep));
        assert!((meter.read(5 * MS, half) - (0.18e-3 + 3.0 * 0.007e-3) / 4.0).abs() < 1e-9);
    }

    #[test]
    fn a_frame_on_air_weighs_by_its_length() {
        let mut meter = Meter::default();
        let on = |radio| Level::of(Model::C6, Mode::On { hz: 160_000_000, radio });
        meter.change(0, 0, 160_000_000, on(RadioState::Sending(382.0)));
        meter.change(250 * US, 0, 160_000_000, on(RadioState::Off));
        assert!((meter.read(MS, 0) - (0.382 + 3.0 * 0.017) / 4.0).abs() < 1e-6);
    }

    #[test]
    fn frames_take_the_time_the_standard_gives() {
        // The long preamble of 802.11b takes 192 us, an acknowledgement at 24 Mbit/s 28 us, and
        // 1500 bytes at MCS7 a little over 220 us.
        assert_eq!(Rate::B1.air_time(100), 992 * US);
        assert_eq!(Rate::G24.air_time(14), 28 * US);
        assert_eq!(Rate::N7.air_time(1500), 224 * US);
        assert_eq!(Rate::B1.power(Model::C6, 20.5), (20.5, 382.0));
        assert!(Rate::B1.power(Model::C6, 8.0).1 < 230.0);
    }
}
