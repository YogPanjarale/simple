//! Supply current, as a fit to the consumption tables of the datasheets:
//! a constant part, a part per HCLK that depends on whether the core runs, and
//! a part per clocked peripheral.

use crate::bus::Bus;
use silicon::time::Ps;
use silicon::time::SEC;

#[derive(Default)]
pub struct Meter {
    pub dirty: bool,
    charge: f64,
    at: Ps,
    asked: Ps,
}

impl Bus {
    /// Amperes with the core running for the fraction `awake` of the time.
    fn amps(&self, awake: f64) -> f64 {
        let f4 = self.part.f4();
        if self.stopped.is_some() {
            return if self.pwr_lpds() {
                if f4 {
                    40e-6
                } else {
                    14e-6
                }
            } else if f4 {
                280e-6
            } else {
                24e-6
            };
        }
        let mhz = self.clk.hz() as f64 / 1e6;
        // Milliamperes per MHz: sleeping, extra while running, per peripheral.
        let (idle, sleep, run, each) = match (f4, self.part.max_hclk) {
            (false, _) => (1.5, 0.11, 0.24, 0.006),
            (true, 100_000_000) => (0.6, 0.025, 0.075, 0.002),
            (true, _) => (1.5, 0.045, 0.19, 0.007),
        };
        let clocked = self.rcc.enr.iter().map(|e| e.count_ones()).sum::<u32>() as f64;
        (idle + mhz * (sleep + run * awake + each * clocked) + self.adc_active() as f64 * if f4 { 1.6 } else { 1.0 })
            * 1e-3
    }
    /// Add the charge used up to `t`.
    pub fn meter(&mut self, t: Ps, awake: f64, on: bool) {
        let dt = t.saturating_sub(self.power.at);
        if dt != 0 {
            let a = if on { self.amps(awake) } else { 0.0 };
            self.power.charge += a * dt as f64 / SEC as f64;
            self.power.at = t;
        }
    }
    /// Mean current since the last call.
    pub fn mean_current(&mut self, t: Ps) -> f32 {
        let dt = t.saturating_sub(self.power.asked) as f64 / SEC as f64;
        self.power.asked = t;
        let q = std::mem::take(&mut self.power.charge);
        if dt > 0.0 {
            (q / dt) as f32
        } else {
            0.0
        }
    }
}
