//! Time: how capacitors and coils get from one moment to the next.
//!
//! The method is the diagonally implicit Runge-Kutta method with two stages of
//! Alexander, SIAM Journal on Numerical Analysis 14 (1977), page 1006. It is
//! of second order, does not ring after a jump as the trapezoidal rule does,
//! and starts anew from the memories alone, so a change costs no history.

use crate::circuit::{Circuit, GROUND, Kind, Node, Wave, Work};
use crate::newton::{Error, Moment};

/// Both stages span this part of a step: 1 - 1/sqrt(2), from the paper above.
const STAGE: f64 = 1.0 - std::f64::consts::FRAC_1_SQRT_2;

/// Error of a step, as a multiple of its length cubed times the third derivative: the first term
/// that the method's answer to y' = y, (1 + (1 - 2 s) h) / (1 - s h)^2, does not share with e^h.
const MISSED: f64 = STAGE * STAGE * (3.0 - 2.0 * STAGE) - 1.0 / 6.0;
/// Share of the allowed error that this may use. Own choice: a circuit that swings adds up the
/// errors of all its steps.
const MISSED_SHARE: f64 = 0.03;

/// Allowed error of a step, relative and in volts or amperes: defaults of the
/// options RELTOL and VNTOL (ngspice manual).
const STEP_RELATIVE: f64 = 1e-3;
const STEP_ABSOLUTE: f64 = 1e-6;

/// Caution and limits when a step length is changed: Hairer, Nørsett and
/// Wanner, "Solving Ordinary Differential Equations I", section II.4.
const CAUTION: f64 = 0.9;
const MOST_SHRINKING: f64 = 0.2;
const MOST_GROWTH: f64 = 5.0;

/// A step without convergence is cut to an eighth, as SPICE does (UCB/ERL M520).
const CUT: u64 = 8;

/// So near to where they stay for ever, in volts and amperes, capacitors and coils have arrived.
const ARRIVED: f64 = STEP_ABSOLUTE;
/// Most steps between two looks whether they have. Own choice.
const LONGEST_WAIT: u32 = 1024;

/// Picoseconds. Own choice; the error estimate corrects it within a few steps.
pub(crate) const FIRST_STEP: u64 = 1_000;

/// Fewest steps in one period of a sine. Own choice: a longer step could jump
/// over a crest that a diode is waiting for.
const STEPS_PER_PERIOD: f64 = 20.0;

const PICOSECOND: f64 = 1e-12;

/// After so many time constants less than a rounding error is left of what was to go.
const OVER: f64 = 40.0;
/// First distance between the points that a probe gets, in time constants. Own choice: a line
/// between two of them misses the curve by a thousandth of the way at most.
const POINTS: f64 = 0.09;
/// Tries to find the time constant, each with a span nearer to it.
const GUESSES: usize = 8;

impl Circuit {
    /// Goes to the state that the circuit reaches if nothing changes any more,
    /// without letting time pass: capacitors full, coils with their final
    /// current. Without this call they start empty.
    pub fn settle(&mut self) -> Result<(), Error> {
        self.still = false;
        self.version += 1;
        self.known.forget();
        self.prepare();
        self.solve_far(Moment::Rest)?;
        for element in 0..self.slots.len() {
            if self.slots[element].kind.has_memory() {
                self.slots[element].memory = self.stored(element);
            }
        }
        self.changed = false;
        Ok(())
    }

    /// Lets time pass until `until`, in picoseconds. On an error the circuit
    /// stays at the last time that was solved.
    pub fn run_to(&mut self, until: u64) -> Result<(), Error> {
        assert!(
            until >= self.time,
            "time runs forward only: {until} is before {}",
            self.time
        );
        if self.changed {
            self.take_in_change()?;
            self.note(true);
        }
        if self.still {
            self.time = until;
        }
        if self.time < until && self.leap(until) {
            return Ok(());
        }
        while self.time < until {
            let room = self.next_corner().min(until) - self.time;
            self.step = self.step.min(self.longest_step());
            let length = self.step.min(room);
            self.before.clone_from(&self.solution);
            let (error, shorter) = match self.try_step(length) {
                Ok((growth, _)) if growth >= 1.0 => {
                    let next = scaled(length, CAUTION * growth);
                    // A step cut short by `room` says nothing against the longer one.
                    self.step = if length < self.step { self.step.max(next) } else { next };
                    self.time += length;
                    self.version += 1;
                    self.note(false);
                    if self.is_steady() && self.solution == self.before || self.has_arrived() {
                        self.still = true;
                        self.time = until;
                    }
                    continue;
                }
                Ok((growth, node)) => (
                    Error::StepTooSmall { time: self.time, node },
                    scaled(length, CAUTION * growth),
                ),
                Err(error) => (error, (length / CUT).max(1)),
            };
            std::mem::swap(&mut self.solution, &mut self.before);
            if length == 1 {
                return Err(error);
            }
            self.step = shorter;
        }
        Ok(())
    }

    /// Goes to `until` at once and exactly, if a single capacitor or coil is all that takes time
    /// among linear parts and constant sources. Its value then nears its end as `exp(-t/tau)`. An
    /// implicit Euler step of span `h` leaves `1 / (1 + h/tau)` of the way, which is just that for
    /// `h = tau * (exp(t/tau) - 1)`; its pace fits too, so all other voltages and currents do.
    fn leap(&mut self, until: u64) -> bool {
        let [store] = self.plan.stores[..] else { return false };
        if !self.plan.is_linear() || !self.waves().all(|wave| matches!(wave, Wave::Constant(_))) {
            return false;
        }
        let Some(tau) = self.time_constant(store) else {
            return false;
        };
        let length = (until - self.time) as f64;
        let turns = length * PICOSECOND / tau;
        self.before.clone_from(&self.solution);
        let memory = self.slots[store].memory;
        if !self.watched.is_empty() {
            self.note_way(store, tau, turns);
        }
        let Some(end) = self.euler(store, memory, tau * turns.min(OVER).exp_m1()) else {
            std::mem::swap(&mut self.solution, &mut self.before);
            return false;
        };
        self.slots[store].memory = end;
        self.time = until;
        self.version += 1;
        self.note(false);
        self.still = turns >= OVER || self.has_arrived();
        true
    }

    /// Notes points between here and the end of a leap for whoever watches. The leap itself starts
    /// from the same memory as without them, so it ends the same. They are drawing and no part of
    /// the calculation, so they are not counted as solutions.
    fn note_way(&mut self, store: usize, tau: f64, turns: f64) {
        let (from, memory, calculated) = (self.time, self.slots[store].memory, self.calculated);
        let mut at = POINTS;
        while at < turns.min(OVER) {
            if self.euler(store, memory, tau * at.exp_m1()).is_none() {
                break;
            }
            self.time = from + (at * tau / PICOSECOND) as u64;
            self.note(false);
            // A straight line misses the curve by exp(-t) d^2 / 8: about the same everywhere.
            at += POINTS * (at / 2.0).exp();
        }
        (self.time, self.calculated) = (from, calculated);
    }

    /// The value of the only capacitor or coil after an implicit Euler step from `memory`.
    fn euler(&mut self, store: usize, memory: f64, span: f64) -> Option<f64> {
        let mut base = std::mem::take(&mut self.work.base);
        base.clear();
        base.resize(self.slots.len(), 0.0);
        base[store] = memory;
        let moment = Moment::Moving {
            later: 0.0,
            span,
            base: &base,
        };
        let solved = self.solve(moment, 0.0);
        self.work.base = base;
        solved.ok().map(|()| self.stored(store))
    }

    /// The time constant of a linear circuit with one capacitor or coil, in seconds. It depends on
    /// the values of the parts alone, so it is measured once for them: from how much of a
    /// difference of one volt or ampere is left after a step.
    fn time_constant(&mut self, store: usize) -> Option<f64> {
        if let Some((values, tau)) = &self.tau
            && *values == self.values
        {
            return *tau;
        }
        let now = self.solution.clone();
        let mut span = 1e-6;
        let mut tau = None;
        for _ in 0..GUESSES {
            let (Some(low), Some(high)) = (self.euler(store, 0.0, span), self.euler(store, 1.0, span)) else {
                break;
            };
            let left = high - low;
            if (0.05..=0.95).contains(&left) {
                tau = Some(span * left / (1.0 - left));
                break;
            }
            span *= (left / (1.0 - left)).clamp(1e-6, 1e6);
        }
        self.solution = now;
        self.tau = Some((self.values.clone(), tau));
        tau
    }

    /// Finds the voltages right after a change. Capacitors and coils keep what
    /// they hold, unless the change forces a jump on them, such as a voltage
    /// source joined to a capacitor. That jump gets one picosecond.
    fn take_in_change(&mut self) -> Result<(), Error> {
        self.still = false;
        self.look = (1, 1);
        self.version += 1;
        // Without curved parts and memories nothing but the values of the elements counts.
        let known = self.recall();
        if known == Some(true) {
            self.changed = false;
            self.still = true;
            return Ok(());
        }
        if known.is_some() {
            self.prepare_simple();
        } else {
            self.known.forget();
            self.prepare();
        }
        let mut base = std::mem::take(&mut self.work.base);
        base.clear();
        base.extend(self.slots.iter().map(|slot| slot.memory));
        let solved = self.solve_far(Moment::Moving {
            later: 0.0,
            span: PICOSECOND,
            base: &base,
        });
        if let Err(error) = solved {
            self.work.base = base;
            return Err(error);
        }
        for element in 0..self.slots.len() {
            if self.slots[element].kind.has_memory() {
                let now = self.stored(element);
                if (now - base[element]).abs() > allowed(now, base[element]) {
                    self.slots[element].memory = now;
                }
            }
        }
        self.work.base = base;
        self.changed = false;
        // Without memories and moving sources this is how it stays.
        self.still = known.is_some() || self.is_steady();
        if known.is_some() {
            self.keep();
        }
        Ok(())
    }

    /// Whether all capacitors and coils are where they would stay for ever. Then the circuit is
    /// in that state from now on, and needs no steps until something changes. A look costs one
    /// solution, so the next one waits twice as long each time.
    fn has_arrived(&mut self) -> bool {
        let near = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= ARRIVED);
        if self.plan.stores.is_empty()
            || !near(&self.solution.volts, &self.before.volts)
            || !self.waves().all(|wave| matches!(wave, Wave::Constant(_)))
        {
            return false;
        }
        self.look.0 -= 1;
        if self.look.0 > 0 {
            return false;
        }
        self.before.clone_from(&self.solution);
        let arrived = self.solve(Moment::Rest, 0.0).is_ok()
            && near(&self.solution.volts, &self.before.volts)
            && (self.solution.currents.iter().zip(&self.before.currents)).all(|(a, b)| near(a, b));
        if arrived {
            for k in 0..self.plan.stores.len() {
                let k = self.plan.stores[k];
                self.slots[k].memory = self.stored(k);
            }
            self.version += 1;
        } else {
            std::mem::swap(&mut self.solution, &mut self.before);
            let wait = (2 * self.look.1).min(LONGEST_WAIT);
            self.look = (wait, wait);
        }
        arrived
    }

    /// Nothing in the circuit depends on the time.
    fn is_steady(&self) -> bool {
        self.plan.stores.is_empty() && self.waves().all(|wave| matches!(wave, Wave::Constant(_)))
    }

    /// Solves one step and keeps its result in the memories if it is good
    /// enough. Returns by how much the step could grow until its error is all
    /// that is allowed, below one if it is too long, and the node that says so.
    fn try_step(&mut self, length: u64) -> Result<(f64, Node), Error> {
        let mut work = std::mem::take(&mut self.work);
        let result = self.step_in(length as f64, &mut work);
        self.work = work;
        result
    }

    fn step_in(&mut self, length: f64, work: &mut Work) -> Result<(f64, Node), Error> {
        let Work {
            start,
            base,
            first,
            pace,
            ..
        } = work;
        let span = STAGE * length * PICOSECOND;
        start.clear();
        start.extend(self.slots.iter().map(|slot| slot.memory));
        // How far each would get at the pace it has now.
        pace.clear();
        pace.extend((self.plan.stores.iter()).map(|&k| self.pace(k) * length * PICOSECOND));

        // The second stage reads the rest anew.
        self.stored_only = true;
        let solved = self.solve(
            Moment::Moving {
                later: STAGE * length,
                span,
                base: start,
            },
            0.0,
        );
        self.stored_only = false;
        solved?;
        first.clear();
        first.resize(start.len(), 0.0);
        base.clone_from(start);
        for &k in &self.plan.stores {
            first[k] = self.stored(k) - start[k];
            base[k] += (1.0 - STAGE) / STAGE * first[k];
        }

        self.solve(
            Moment::Moving {
                later: length,
                span,
                base,
            },
            0.0,
        )?;
        // Two estimates, and the kinder one counts. The first is the difference to the method of
        // first order that uses the first stage alone: always safe, but it speaks of a worse
        // method. The second is the error of this one, from the bend of the three paces; it
        // means nothing where the pace at the start belongs to a jump that is over.
        let (mut growth, mut node) = (f64::INFINITY, GROUND);
        for (&k, &pace) in self.plan.stores.iter().zip(pace.iter()) {
            let end = self.stored(k);
            let allowed = allowed(start[k], end);
            let second = end - base[k];
            let plain = (second - first[k]).abs() / allowed;
            let bend = 2.0 * ((second - first[k]) / STAGE / (1.0 - STAGE) - (first[k] / STAGE - pace) / STAGE);
            let own = (MISSED / MISSED_SHARE * bend).abs() / allowed;
            let possible = plain.sqrt().recip().max(own.cbrt().recip());
            if possible < growth {
                (growth, node) = (possible, self.node_of(k));
            }
        }
        if growth >= 1.0 {
            for k in 0..self.plan.stores.len() {
                let k = self.plan.stores[k];
                self.slots[k].memory = self.stored(k);
            }
        }
        Ok((growth, node))
    }

    /// Volts per second of a capacitor or amperes per second of a coil in the present solution.
    fn pace(&self, element: usize) -> f64 {
        let slot = &self.slots[element];
        match slot.kind {
            Kind::Capacitor(farads) => self.solution.currents[element][0] / farads,
            Kind::Coil(henries) => (self.solution.volts[slot.pins[0]] - self.solution.volts[slot.pins[1]]) / henries,
            _ => 0.0,
        }
    }

    /// The next time at which a source bends. A step has to end there.
    fn next_corner(&self) -> u64 {
        let corners = self.waves().flat_map(|wave| match wave {
            Wave::Ramp { start, end, .. } => [start, end],
            _ => [u64::MAX; 2],
        });
        corners.filter(|&corner| corner > self.time).min().unwrap_or(u64::MAX)
    }

    fn longest_step(&self) -> u64 {
        let steps = self.waves().map(|wave| match wave {
            Wave::Sine { hertz, .. } => ((1.0 / (hertz * PICOSECOND * STEPS_PER_PERIOD)) as u64).max(1),
            _ => u64::MAX,
        });
        steps.min().unwrap_or(u64::MAX)
    }

    fn waves(&self) -> impl Iterator<Item = Wave> {
        let sources = self.plan.sources.iter().map(|&k| &self.slots[k]);
        sources.filter_map(|slot| match slot.kind {
            Kind::VoltageSource(wave) | Kind::CurrentSource(wave) | Kind::Regulated(wave) => Some(wave),
            _ => None,
        })
    }
}

fn allowed(a: f64, b: f64) -> f64 {
    STEP_RELATIVE * a.abs().max(b.abs()) + STEP_ABSOLUTE
}

/// The next step length: `length` times `factor`, within the limits.
fn scaled(length: u64, factor: f64) -> u64 {
    ((length as f64 * factor.clamp(MOST_SHRINKING, MOST_GROWTH)) as u64).max(1)
}
