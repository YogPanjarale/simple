//! When to look at the circuit again. The board calls a part at events and timers only, but a
//! comparator has to act when a capacitor passes its threshold in between. So the way of the
//! difference between its inputs is followed, and the next look is set to where it reaches zero.

use crate::device::Context;
use silicon::time::{Ps, US};

/// The longest wait. Own choice: a voltage that starts to move without any event, after it stood
/// still, is seen this late at most.
const LONGEST: Ps = 500 * US;
/// A wait may be so many times the last one, for the path may bend.
const GROWTH: Ps = 3;
/// Two looks closer than this tell nothing about the slope.
const APART: Ps = 50_000;
/// A smaller move, in volts, is standing still.
const STILL: f64 = 1e-5;

/// The way of one difference that is awaited to pass zero.
#[derive(Clone, Copy, Default)]
pub(super) struct Way {
    last: Option<(Ps, f64)>,
    slope: Option<f64>,
    wait: Ps,
    /// When the difference began to be followed.
    begun: Ps,
}

impl Way {
    /// Starts over: something made the difference turn round.
    pub fn turn(&mut self, now: Ps) {
        // The next crossing will take about as long as the last one.
        let wait = ((now - self.begun) / 32).clamp(APART, 20 * US);
        *self = Way {
            wait,
            begun: now,
            ..Way::default()
        };
    }

    /// Time until the next look; no less than `least`, the reaction time of the part.
    pub fn next(&mut self, now: Ps, difference: f64, least: Ps) -> Ps {
        let Some((then, before)) = self.last else {
            self.last = Some((now, difference));
            self.wait = self.wait.max(least);
            return self.wait;
        };
        let passed = now - then;
        if passed < APART {
            return self.wait.max(least);
        }
        let span = passed as f64;
        let moved = difference - before;
        let slope = moved / span;
        let bend = self.slope.map_or(0.0, |last| (slope - last) / span);
        self.last = Some((now, difference));
        self.slope = Some(slope);
        let most = (GROWTH * self.wait.max(least)).min(LONGEST);
        self.wait = if moved.abs() < STILL {
            most
        } else {
            // The slope is that of the middle of the last stretch.
            let slope = slope + bend * span / 2.0;
            match reaches_zero(difference, slope, bend) {
                // A little late rather than a little early, so that it is past zero then.
                Some(after) => ((1.01 * after) as Ps).saturating_add(least).min(most),
                None => most,
            }
        };
        self.wait
    }
}

/// The first positive root of `start + slope t + bend t² / 2`.
fn reaches_zero(start: f64, slope: f64, bend: f64) -> Option<f64> {
    let square = slope * slope - 2.0 * bend * start;
    if square < 0.0 {
        return None;
    }
    // This form does not lose digits when the path is nearly straight.
    let sum = slope + slope.signum() * square.sqrt();
    let roots = [-2.0 * start / sum, -sum / bend];
    roots
        .into_iter()
        .filter(|root| root.is_finite() && *root > 0.0)
        .reduce(f64::min)
}

/// One timer for many wishes: only the earliest counts, and a timer that came too early for
/// nobody starts no chain of its own.
#[derive(Clone, Copy, Default)]
pub(super) struct Alarm {
    due: Option<Ps>,
}

impl Alarm {
    pub fn set(&mut self, context: &mut Context, id: u32, wait: Ps) {
        let at = context.t.saturating_add(wait.max(1));
        if self.due.is_none_or(|due| at < due || due <= context.t) {
            self.due = Some(at);
            context.timer(id, wait.max(1));
        }
    }

    /// Whether this timer is the one that was set last.
    pub fn rings(&mut self, now: Ps) -> bool {
        let rings = self.due == Some(now);
        if rings {
            self.due = None;
        }
        rings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_charging_capacitor_is_met_in_few_looks() {
        // 1 ms, from one third to two thirds of the supply.
        let volts = |t: Ps| 1.0 - 2.0 / 3.0 * (-(t as f64) * 1e-9).exp();
        let (mut way, mut now, mut looks) = (Way::default(), 0, 0);
        while volts(now) < 2.0 / 3.0 {
            now += way.next(now, volts(now) - 2.0 / 3.0, 100_000);
            looks += 1;
        }
        let exact = 2f64.ln() * 1e9;
        assert!((now as f64 - exact).abs() < 5e-4 * exact, "{now} {exact}");
        assert!(looks < 20, "{looks}");
    }
}
