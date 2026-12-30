//! Equations of diodes and transistors, each with its tangent.
//!
//! The equations are those of SPICE: Nagel, "SPICE2: A Computer Program to
//! Simulate Semiconductor Circuits", memorandum UCB/ERL M520, 1975. Charge
//! stored inside a part is not modelled; add capacitors where it matters.

/// k/q in volts per kelvin, from the exact SI values of both (SI brochure, 9th edition, 2019).
const BOLTZMANN_OVER_CHARGE: f64 = 1.380649e-23 / 1.602176634e-19;

/// 27 °C, the nominal temperature of SPICE (TNOM, ngspice manual), in kelvin.
const TEMPERATURE: f64 = 300.15;

const THERMAL_VOLTAGE: f64 = BOLTZMANN_OVER_CHARGE * TEMPERATURE;

/// Leakage across every junction, in siemens: default of the option GMIN (ngspice manual).
const JUNCTION_LEAK: f64 = 1e-12;

/// A diode; with a `breakdown` it is a zener or a TVS.
#[derive(Clone, Copy, Debug)]
pub struct Diode {
    /// Saturation current in amperes (SPICE: IS).
    pub saturation: f64,
    /// Emission coefficient (N).
    pub emission: f64,
    /// Series resistance in ohms (RS).
    pub series: f64,
    /// Reverse voltage and the current measured at it (BV, IBV).
    pub breakdown: Option<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Polarity {
    /// NPN transistor or N-channel MOSFET.
    N,
    /// PNP transistor or P-channel MOSFET.
    P,
}

impl Polarity {
    fn sign(self) -> f64 {
        match self {
            Polarity::N => 1.0,
            Polarity::P => -1.0,
        }
    }
}

/// A bipolar transistor. Use `f64::INFINITY` to leave out `early` or `knee`.
#[derive(Clone, Copy, Debug)]
pub struct Bipolar {
    pub polarity: Polarity,
    /// Saturation current in amperes (IS).
    pub saturation: f64,
    /// Forward and reverse current gain (BF, BR).
    pub forward_gain: f64,
    pub reverse_gain: f64,
    /// Early voltage in volts (VAF).
    pub early: f64,
    /// Collector current in amperes above which the gain falls (IKF).
    pub knee: f64,
}

/// A MOSFET with its body tied to the source, as in a discrete part.
#[derive(Clone, Copy, Debug)]
pub struct Mosfet {
    pub polarity: Polarity,
    /// Gate voltage in volts at which the channel opens; negative for P-channel (VTO).
    pub threshold: f64,
    /// Transconductance in A/V² of the whole channel (KP · W / L).
    pub transconductance: f64,
    /// Channel length modulation in 1/V (LAMBDA).
    pub modulation: f64,
    /// The diode between body and drain.
    pub body: Diode,
}

/// Amperes that need not fit: default of the option ABSTOL (ngspice manual).
const CURRENT_ABSOLUTE: f64 = 1e-12;
/// Volts within which a tangent still tells the current of a junction, well below kT/q = 26 mV.
const CLOSE: f64 = 0.01;

/// An element seen as linear: the current into pin `k` is
/// `offset[k] + sum(slope[k][j] * voltage[j])`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tangent {
    pub offset: [f64; 3],
    pub slope: [[f64; 3]; 3],
    /// Current and slope of a diode in the part at its working point, for `wanted`.
    junction: (f64, f64),
}

impl Tangent {
    /// The working point is this many volts off, and the currents fit all the same.
    pub fn hardly_moves(&self, volts: f64) -> bool {
        let slopes = self.slope.as_flattened().iter();
        volts < CLOSE && slopes.fold(0.0, |most: f64, slope| most.max(slope.abs())) * volts < CURRENT_ABSOLUTE
    }

    /// Adds a current from pin `from` to pin `to` that is `current` at the
    /// controlling voltages `at`, each measured between a pair of pins, and
    /// changes by `slope` with them.
    fn add<const N: usize>(
        &mut self,
        (from, to): (usize, usize),
        current: f64,
        controls: [(usize, usize); N],
        at: [f64; N],
        slope: [f64; N],
    ) {
        let mut offset = current;
        for k in 0..N {
            offset -= slope[k] * at[k];
            let (plus, minus) = controls[k];
            self.slope[from][plus] += slope[k];
            self.slope[from][minus] -= slope[k];
            self.slope[to][plus] -= slope[k];
            self.slope[to][minus] += slope[k];
        }
        self.offset[from] += offset;
        self.offset[to] -= offset;
    }

    pub fn is_finite(&self) -> bool {
        self.offset
            .iter()
            .chain(self.slope.iter().flatten())
            .all(|value| value.is_finite())
    }

    pub fn current(&self, pin: usize, volts: [f64; 3]) -> f64 {
        let slope = &self.slope[pin];
        self.offset[pin] + slope[0] * volts[0] + slope[1] * volts[1] + slope[2] * volts[2]
    }
}

/// A part whose tangent depends on the voltages it was taken at, its working point.
pub(crate) trait Curved {
    fn tangent(&self, point: [f64; 3]) -> Tangent;
    /// The working point that the pin voltages ask for. `used` is the point of
    /// `tangent`, which led to these voltages.
    fn wanted(&self, volts: [f64; 3], used: [f64; 3], tangent: &Tangent) -> [f64; 3];
    /// `wanted`, but no further from `used` than the tangent can be trusted. `quick` lets a
    /// junction that turns off jump to where its current says it goes.
    fn limited(&self, wanted: [f64; 3], used: [f64; 3], quick: bool) -> [f64; 3];
}

/// Limits a junction voltage where the exponential would run away:
/// Nagel, UCB/ERL M520, the function SPICE calls PNJLIM.
fn limit_junction(wanted: f64, used: f64, slope_voltage: f64, saturation: f64, quick: bool) -> f64 {
    // On the way down a tangent sees no further than one `slope_voltage`, and a diode that turns
    // off would creep. What it still carries tells at once where it goes.
    let left = 1.0 + (wanted - used) / slope_voltage;
    if quick && used > 0.0 && left > 0.0 && left < 0.5 {
        return used + slope_voltage * left.ln();
    }
    if (wanted - used).abs() <= 2.0 * slope_voltage {
        return wanted;
    }
    // Where the exponential bends most.
    let critical = slope_voltage * (slope_voltage / (std::f64::consts::SQRT_2 * saturation)).ln();
    if wanted <= critical {
        wanted
    } else if used > 0.0 {
        let ratio = 1.0 + (wanted - used) / slope_voltage;
        if ratio > 0.0 {
            used + slope_voltage * ratio.ln()
        } else {
            critical
        }
    } else {
        slope_voltage * (wanted / slope_voltage).ln()
    }
}

/// Lets a MOSFET voltage at most double, plus one volt, in one round. The
/// channel is a parabola, so any limit that still reaches the goal works.
fn limit_channel(wanted: f64, used: f64) -> f64 {
    let reach = 1.0 + used.abs();
    wanted.clamp(used - reach, used + reach)
}

impl Diode {
    fn slope_voltage(&self) -> f64 {
        self.emission * THERMAL_VOLTAGE
    }

    /// Reverse voltage at which the breakdown current equals the saturation
    /// current. From there the same exponential as forward reaches the
    /// specified current at the specified voltage.
    fn breakdown_start(&self) -> Option<f64> {
        self.breakdown
            .map(|(volts, amperes)| volts - self.slope_voltage() * (amperes / self.saturation).ln())
    }

    /// Current and its slope at a junction voltage, series resistance left out.
    fn junction(&self, volts: f64) -> (f64, f64) {
        let forward = self.saturation * (volts / self.slope_voltage()).exp();
        let reverse = self.breakdown_start().map_or(0.0, |start| {
            self.saturation * (-(volts + start) / self.slope_voltage()).exp()
        });
        (
            forward - self.saturation - reverse + JUNCTION_LEAK * volts,
            (forward + reverse) / self.slope_voltage() + JUNCTION_LEAK,
        )
    }

    /// Adds the diode between two pins. The series resistance is folded into
    /// the tangent, so it needs no node of its own.
    fn add_to(&self, tangent: &mut Tangent, pins: (usize, usize), junction_volts: f64) {
        let (current, slope) = self.junction(junction_volts);
        tangent.junction = (current, slope);
        let pin_volts = junction_volts + current * self.series;
        tangent.add(
            pins,
            current,
            [pins],
            [pin_volts],
            [slope / (1.0 + slope * self.series)],
        );
    }

    /// Junction voltage for a voltage at the pins, by the tangent at `used`.
    fn wanted_junction(&self, pin_volts: f64, used: f64, tangent: &Tangent) -> f64 {
        let (current, slope) = tangent.junction;
        used + (pin_volts - used - current * self.series) / (1.0 + slope * self.series)
    }

    fn limited_junction(&self, wanted: f64, used: f64, quick: bool) -> f64 {
        let limited = limit_junction(wanted, used, self.slope_voltage(), self.saturation, quick);
        match self.breakdown_start() {
            None => limited,
            Some(start) => {
                -start
                    - limit_junction(
                        -limited - start,
                        -used - start,
                        self.slope_voltage(),
                        self.saturation,
                        quick,
                    )
            }
        }
    }
}

/// Pins: anode, cathode. Working point: junction voltage.
impl Curved for Diode {
    fn tangent(&self, point: [f64; 3]) -> Tangent {
        let mut tangent = Tangent::default();
        self.add_to(&mut tangent, (0, 1), point[0]);
        tangent
    }

    fn wanted(&self, volts: [f64; 3], used: [f64; 3], tangent: &Tangent) -> [f64; 3] {
        [self.wanted_junction(volts[0] - volts[1], used[0], tangent), 0.0, 0.0]
    }

    fn limited(&self, wanted: [f64; 3], used: [f64; 3], quick: bool) -> [f64; 3] {
        [self.limited_junction(wanted[0], used[0], quick), 0.0, 0.0]
    }
}

/// Pins: collector, base, emitter. Working point: base-emitter and
/// base-collector voltage, both positive when the junction conducts.
impl Curved for Bipolar {
    fn tangent(&self, point: [f64; 3]) -> Tangent {
        const C: usize = 0;
        const B: usize = 1;
        const E: usize = 2;
        let (ce, be, bc) = match self.polarity {
            Polarity::N => ((C, E), (B, E), (B, C)),
            Polarity::P => ((E, C), (E, B), (C, B)),
        };
        let [vbe, vbc, _] = point;
        let forward_exp = self.saturation * (vbe / THERMAL_VOLTAGE).exp();
        let reverse_exp = self.saturation * (vbc / THERMAL_VOLTAGE).exp();
        let (forward, forward_slope) = (forward_exp - self.saturation, forward_exp / THERMAL_VOLTAGE);
        let (reverse, reverse_slope) = (reverse_exp - self.saturation, reverse_exp / THERMAL_VOLTAGE);

        // Base charge of Gummel and Poon: Early effect times high injection.
        let early = 1.0 / (1.0 - vbc / self.early);
        let root = (1.0 + 4.0 * forward / self.knee).sqrt();
        let charge = early * (1.0 + root) / 2.0;
        let charge_by_vbe = early * forward_slope / (self.knee * root);
        let charge_by_vbc = charge * early / self.early;

        let transport = (forward - reverse) / charge;
        let transport_slope = [
            (forward_slope - transport * charge_by_vbe) / charge,
            (-reverse_slope - transport * charge_by_vbc) / charge,
        ];

        let mut tangent = Tangent::default();
        tangent.add(ce, transport, [be, bc], [vbe, vbc], transport_slope);
        tangent.add(
            be,
            forward / self.forward_gain + JUNCTION_LEAK * vbe,
            [be],
            [vbe],
            [forward_slope / self.forward_gain + JUNCTION_LEAK],
        );
        tangent.add(
            bc,
            reverse / self.reverse_gain + JUNCTION_LEAK * vbc,
            [bc],
            [vbc],
            [reverse_slope / self.reverse_gain + JUNCTION_LEAK],
        );
        tangent
    }

    fn wanted(&self, volts: [f64; 3], _used: [f64; 3], _tangent: &Tangent) -> [f64; 3] {
        let [collector, base, emitter] = volts;
        let sign = self.polarity.sign();
        [sign * (base - emitter), sign * (base - collector), 0.0]
    }

    fn limited(&self, wanted: [f64; 3], used: [f64; 3], quick: bool) -> [f64; 3] {
        let limit = |k: usize| limit_junction(wanted[k], used[k], THERMAL_VOLTAGE, self.saturation, quick);
        [limit(0), limit(1), 0.0]
    }
}

impl Mosfet {
    /// Channel current and its slopes by gate and drain voltage, for a drain
    /// voltage that is not negative: Shichman and Hodges, SPICE level 1.
    fn channel(&self, vgs: f64, vds: f64) -> (f64, f64, f64) {
        let drive = vgs - self.polarity.sign() * self.threshold;
        if drive <= 0.0 {
            return (0.0, 0.0, 0.0);
        }
        let gain = self.transconductance * (1.0 + self.modulation * vds);
        let gain_slope = self.transconductance * self.modulation;
        if drive <= vds {
            let square = drive * drive / 2.0;
            (gain * square, gain * drive, gain_slope * square)
        } else {
            let area = vds * (drive - vds / 2.0);
            (gain * area, gain * vds, gain * (drive - vds) + gain_slope * area)
        }
    }
}

/// Pins: drain, gate, source. Working point: gate-source and drain-source
/// voltage, turned positive for P-channel, and the junction of the body diode.
impl Curved for Mosfet {
    fn tangent(&self, point: [f64; 3]) -> Tangent {
        const D: usize = 0;
        const G: usize = 1;
        const S: usize = 2;
        let (gs, ds, sd) = match self.polarity {
            Polarity::N => ((G, S), (D, S), (S, D)),
            Polarity::P => ((S, G), (S, D), (D, S)),
        };
        let [vgs, vds, body] = point;
        let (current, by_gate, by_drain) = if vds >= 0.0 {
            self.channel(vgs, vds)
        } else {
            // The channel is symmetric: drain and source swap roles.
            let (current, by_gate, by_drain) = self.channel(vgs - vds, -vds);
            (-current, -by_gate, by_gate + by_drain)
        };
        let mut tangent = Tangent::default();
        tangent.add(ds, current, [gs, ds], [vgs, vds], [by_gate, by_drain]);
        self.body.add_to(&mut tangent, sd, body);
        tangent
    }

    fn wanted(&self, volts: [f64; 3], used: [f64; 3], tangent: &Tangent) -> [f64; 3] {
        let [drain, gate, source] = volts;
        let sign = self.polarity.sign();
        let vds = sign * (drain - source);
        [
            sign * (gate - source),
            vds,
            self.body.wanted_junction(-vds, used[2], tangent),
        ]
    }

    fn limited(&self, wanted: [f64; 3], used: [f64; 3], quick: bool) -> [f64; 3] {
        [
            limit_channel(wanted[0], used[0]),
            limit_channel(wanted[1], used[1]),
            self.body.limited_junction(wanted[2], used[2], quick),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIODE: Diode = Diode {
        saturation: 1e-12,
        emission: 1.5,
        series: 0.0,
        breakdown: Some((5.1, 5e-3)),
    };

    /// The tangent has to follow the curve. The curve is taken from the part
    /// itself, at points moved by a microvolt.
    fn check_tangent(part: &dyn Curved, point: [f64; 3], volts: [f64; 3]) {
        const STEP: f64 = 1e-6;
        let tangent = part.tangent(point);
        for pin in 0..3 {
            for moved in 0..3 {
                let at = |change: f64| {
                    let mut volts = volts;
                    volts[moved] += change;
                    part.tangent(part.wanted(volts, point, &tangent)).current(pin, volts)
                };
                let slope = (at(STEP) - at(-STEP)) / (2.0 * STEP);
                let error = (slope - tangent.slope[pin][moved]).abs();
                assert!(
                    error <= 1e-5 * slope.abs() + 1e-7,
                    "pin {pin} by {moved}: {slope} {:?}",
                    tangent.slope
                );
            }
        }
        let sum: f64 = (0..3).map(|pin| tangent.current(pin, volts)).sum();
        assert!(sum.abs() < 1e-12, "currents into a part must cancel: {sum}");
    }

    #[test]
    fn diode_tangent() {
        for volts in [-5.05, -1.0, 0.0, 0.6, 0.75] {
            check_tangent(&DIODE, [volts, 0.0, 0.0], [volts, 0.0, 0.0]);
        }
    }

    #[test]
    fn bipolar_tangent() {
        for polarity in [Polarity::N, Polarity::P] {
            let part = Bipolar {
                polarity,
                saturation: 1e-14,
                forward_gain: 200.0,
                reverse_gain: 3.0,
                early: 50.0,
                knee: 0.05,
            };
            for [vbe, vbc] in [[0.65, -5.0], [0.75, 0.7], [-1.0, 0.6], [0.8, -1.0]] {
                let sign = polarity.sign();
                check_tangent(&part, [vbe, vbc, 0.0], [sign * (vbe - vbc), sign * vbe, 0.0]);
            }
        }
    }

    #[test]
    fn mosfet_tangent() {
        for polarity in [Polarity::N, Polarity::P] {
            let sign = polarity.sign();
            let part = Mosfet {
                polarity,
                threshold: sign * 1.5,
                transconductance: 2.0,
                modulation: 0.02,
                body: Diode {
                    breakdown: None,
                    ..DIODE
                },
            };
            for [vgs, vds] in [[1.0, 5.0], [3.0, 5.0], [3.0, 0.5], [3.0, -0.4], [0.0, -0.7]] {
                check_tangent(&part, [vgs, vds, -vds], [sign * vds, sign * vgs, 0.0]);
            }
        }
    }

    #[test]
    fn a_diode_turns_off_in_a_few_rounds() {
        // From 0.9 V, some 12 mA, to a source of 1 nA: fifteen thermal voltages down.
        let (part, wanted_current) = (
            Diode {
                breakdown: None,
                ..DIODE
            },
            1e-9,
        );
        let mut point = [0.9, 0.0, 0.0];
        let rounds = (1..100).find(|_| {
            let tangent = part.tangent(point);
            let volts = [(wanted_current - tangent.offset[0]) / tangent.slope[0][0], 0.0, 0.0];
            let wanted = part.wanted(volts, point, &tangent);
            let miss = (wanted[0] - point[0]).abs();
            point = part.limited(wanted, point, true);
            miss < 1e-6
        });
        assert!(rounds.is_some_and(|rounds| rounds <= 5), "{rounds:?}");
        // What leaks past the junction does not flow through it.
        let through = wanted_current - JUNCTION_LEAK * point[0];
        let expected = 1.5 * THERMAL_VOLTAGE * (through / 1e-12 + 1.0).ln();
        assert!((point[0] - expected).abs() < 1e-6, "{} {expected}", point[0]);
    }
}
