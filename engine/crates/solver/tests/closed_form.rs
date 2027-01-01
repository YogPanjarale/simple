//! Circuits whose answer follows from a formula, worked out in each test.

use solver::*;

const NS: u64 = 1_000;
const US: u64 = 1_000_000;

/// kT/q at 27 °C to six digits.
const KT_Q: f64 = 0.0258649;

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} instead of {expected}, allowed {tolerance}"
    );
}

#[test]
fn divider() {
    // 9 V over 1 k + 2 k: 3 mA, 6 V in the middle.
    let mut c = Circuit::new();
    let (top, middle) = (c.node(), c.node());
    let supply = c.voltage_source(top, GROUND, Wave::Constant(9.0));
    let upper = c.resistor(top, middle, 1e3);
    let lower = c.resistor(middle, GROUND, 2e3);
    c.settle().unwrap();
    near(c.voltage(middle), 6.0, 1e-12);
    near(c.current(upper, 0), 3e-3, 1e-15);
    near(c.current(lower, 1), -3e-3, 1e-15);
    near(c.current(supply, 0), -3e-3, 1e-15);

    // The lower one becomes 500 ohm: 9 V / 1.5 k = 6 mA, 3 V.
    c.set_resistance(lower, 500.0);
    c.run_to(0).unwrap();
    near(c.voltage(middle), 3.0, 1e-12);
    near(c.current(lower, 0), 6e-3, 1e-15);

    // An open switch carries nothing and leaves the middle at 9 V.
    c.set_resistance(lower, f64::INFINITY);
    c.run_to(US).unwrap();
    near(c.voltage(middle), 9.0, 1e-12);
    assert_eq!(c.current(lower, 0), 0.0);
}

#[test]
fn bridge() {
    // 10 V on arms 100/200 and 200/100, joined by 100 ohm. By symmetry
    // va + vb = 10. At a: (10 - va)/100 = va/200 + (va - vb)/100, so va = 40/7.
    let mut c = Circuit::new();
    let (top, a, b) = (c.node(), c.node(), c.node());
    c.voltage_source(top, GROUND, Wave::Constant(10.0));
    c.resistor(top, a, 100.0);
    c.resistor(a, GROUND, 200.0);
    c.resistor(top, b, 200.0);
    c.resistor(b, GROUND, 100.0);
    let joint = c.resistor(a, b, 100.0);
    c.settle().unwrap();
    near(c.voltage(a), 40.0 / 7.0, 1e-12);
    near(c.voltage(b), 30.0 / 7.0, 1e-12);
    near(c.current(joint, 0), 1.0 / 70.0, 1e-14);
}

#[test]
fn current_source_pushes_into_its_second_node() {
    let mut c = Circuit::new();
    let a = c.node();
    let source = c.current_source(GROUND, a, Wave::Constant(2e-3));
    c.resistor(a, GROUND, 1e3);
    c.settle().unwrap();
    near(c.voltage(a), 2.0, 1e-12);
    near(c.current(source, 1), -2e-3, 1e-15);
}

#[test]
fn rc_step() {
    // 1 k and 1 nF: v = 5 (1 - exp(-t / 1 us)), i = 5 mA exp(-t / 1 us).
    let mut c = Circuit::new();
    let (top, out) = (c.node(), c.node());
    let supply = c.voltage_source(top, GROUND, Wave::Constant(0.0));
    c.resistor(top, out, 1e3);
    let capacitor = c.capacitor(out, GROUND, 1e-9);
    c.settle().unwrap();
    c.set_source(supply, Wave::Constant(5.0));
    c.run_to(0).unwrap();
    near(c.voltage(out), 0.0, 1e-4);
    near(c.current(capacitor, 0), 5e-3, 1e-7);
    for n in 1..=50 {
        c.run_to(n * 100 * NS).unwrap();
        let left = (-0.1 * n as f64).exp();
        near(c.voltage(out), 5.0 * (1.0 - left), 5e-4);
        near(c.current(capacitor, 0), 5e-3 * left, 5e-7);
        near(c.memory(capacitor), c.voltage(out), 1e-12);
    }
}

#[test]
fn rl_step() {
    // 10 ohm and 100 uH from 12 V: i = 1.2 A (1 - exp(-t / 10 us)).
    let mut c = Circuit::new();
    let (top, out) = (c.node(), c.node());
    c.voltage_source(top, GROUND, Wave::Constant(12.0));
    c.resistor(top, out, 10.0);
    let coil = c.coil(out, GROUND, 100e-6);
    for n in 1..=50 {
        c.run_to(n * US).unwrap();
        let left = (-0.1 * n as f64).exp();
        near(c.current(coil, 0), 1.2 * (1.0 - left), 1.2e-4);
        near(c.voltage(out), 12.0 * left, 1.2e-3);
    }
}

#[test]
fn settled_coil_is_a_wire_and_capacitor_is_open() {
    let mut c = Circuit::new();
    let (top, a, b) = (c.node(), c.node(), c.node());
    c.voltage_source(top, GROUND, Wave::Constant(3.0));
    let coil = c.coil(top, a, 1e-3);
    c.resistor(a, b, 1e3);
    let capacitor = c.capacitor(b, GROUND, 1e-6);
    c.resistor(b, GROUND, 2e3);
    c.settle().unwrap();
    near(c.memory(coil), 1e-3, 1e-15);
    near(c.memory(capacitor), 2.0, 1e-12);
    // Settled means that nothing moves afterwards.
    c.run_to(1000 * US).unwrap();
    near(c.voltage(b), 2.0, 1e-9);
}

#[test]
fn lc_keeps_its_energy() {
    // 1 uF at 5 V and 1 mH: 12.5 uJ, period 2 pi sqrt(LC) = 198.692 us,
    // v = 5 cos(wt), i = -5 V sqrt(C/L) sin(wt) out of the capacitor.
    let (farads, henries) = (1e-6, 1e-3);
    let mut c = Circuit::new();
    let top = c.node();
    let capacitor = c.capacitor(top, GROUND, farads);
    let coil = c.coil(top, GROUND, henries);
    c.set_memory(capacitor, 5.0);
    let turn = 1.0 / f64::sqrt(farads * henries);
    let start = 12.5e-6;
    for n in 1..=200 {
        c.run_to(n * 10 * US).unwrap();
        let (v, i) = (c.memory(capacitor), c.memory(coil));
        let energy = (farads * v * v + henries * i * i) / 2.0;
        near(energy, start, 0.005 * start);
        let angle = turn * n as f64 * 1e-5;
        let peak = 5.0 * (farads / henries).sqrt();
        near(v, 5.0 * angle.cos(), 0.02 * 5.0);
        near(i, peak * angle.sin(), 0.02 * peak);
    }
}

#[test]
fn floating_nodes_are_reported_and_harm_nobody() {
    let mut c = Circuit::new();
    let (top, middle, alone, left, right) = (c.node(), c.node(), c.node(), c.node(), c.node());
    c.voltage_source(top, GROUND, Wave::Constant(9.0));
    c.resistor(top, middle, 1e3);
    c.resistor(middle, GROUND, 2e3);
    // A battery with its load, joined to nothing else: 6 V over 0.1 + 0.2 ohm.
    let plus = c.node();
    c.voltage_source(plus, left, Wave::Constant(6.0));
    c.resistor(plus, right, 0.1);
    let load = c.resistor(right, left, 0.2);
    let capacitor = c.capacitor(right, left, 1e-3);
    c.settle().unwrap();
    for time in [0, US] {
        c.run_to(time).unwrap();
        assert_eq!(c.floating(), [alone, left, right, plus]);
        near(c.voltage(middle), 6.0, 1e-12);
        assert_eq!(c.voltage(alone), 0.0);
        near(c.voltage(right) - c.voltage(left), 4.0, 1e-9);
        near(c.current(load, 0), 20.0, 1e-8);
        near(c.memory(capacitor), 4.0, 1e-9);
    }
    // Joined to ground, the battery circuit has a place.
    c.resistor(left, GROUND, 1e6);
    c.run_to(2 * US).unwrap();
    assert_eq!(c.floating(), [alone]);
}

#[test]
fn node_behind_blocking_diodes_is_reported() {
    // Only the leakage of the diodes holds a and b, far too little against
    // the 1 milliohm between them.
    let mut c = Circuit::new();
    let (top, a, b) = (c.node(), c.node(), c.node());
    c.voltage_source(top, GROUND, Wave::Constant(5.0));
    let model = Diode {
        saturation: 1e-15,
        emission: 1.0,
        series: 0.0,
        breakdown: None,
    };
    c.diode(a, top, model);
    c.diode(GROUND, b, model);
    c.resistor(a, b, 1e-3);
    c.settle().unwrap();
    assert_eq!(c.floating().len(), 1);
    assert!(c.voltage(a) >= 0.0 && c.voltage(a) <= 5.0);
}

#[test]
fn capacitive_divider_needs_no_path_to_ground() {
    // 1 nF over 3 nF: a step of 4 V puts 1 V on the middle, and it stays.
    let mut c = Circuit::new();
    let (top, middle) = (c.node(), c.node());
    let supply = c.voltage_source(top, GROUND, Wave::Constant(0.0));
    c.capacitor(top, middle, 1e-9);
    c.capacitor(middle, GROUND, 3e-9);
    c.settle().unwrap();
    c.set_source(supply, Wave::Constant(4.0));
    c.run_to(1000 * US).unwrap();
    near(c.voltage(middle), 1.0, 1e-9);
    assert_eq!(c.floating(), [middle]);
}

#[test]
fn joined_capacitors_share_their_charge() {
    // 1 uF at 6 V and 2 uF empty, joined: 6 uC on 3 uF is 2 V.
    let mut c = Circuit::new();
    let (a, b) = (c.node(), c.node());
    let full = c.capacitor(a, GROUND, 1e-6);
    let empty = c.capacitor(b, GROUND, 2e-6);
    let switch = c.resistor(a, b, f64::INFINITY);
    c.set_memory(full, 6.0);
    c.run_to(US).unwrap();
    near(c.voltage(a), 6.0, 1e-9);
    c.set_resistance(switch, 1.0);
    c.run_to(100 * US).unwrap();
    near(c.memory(full), 2.0, 1e-3);
    near(c.memory(empty), 2.0, 1e-3);
}

#[test]
fn removing_an_element_keeps_all_other_memories() {
    let mut c = Circuit::new();
    let nodes: Vec<Node> = (0..4).map(|_| c.node()).collect();
    let capacitors: Vec<Element> = nodes.iter().map(|&n| c.capacitor(n, GROUND, 1e-6)).collect();
    let coil = c.coil(nodes[3], GROUND, 1.0);
    for (k, &capacitor) in capacitors.iter().enumerate() {
        c.set_memory(capacitor, 1.0 + k as f64);
    }
    c.set_memory(coil, 0.25);
    c.run_to(NS).unwrap();
    c.remove(capacitors[1]);
    c.run_to(2 * NS).unwrap();
    near(c.memory(capacitors[0]), 1.0, 1e-9);
    near(c.memory(capacitors[2]), 3.0, 1e-9);
    // 0.25 A out of 1 uF for 2 ns takes 0.5 mV.
    near(c.memory(capacitors[3]), 4.0 - 0.5e-3, 1e-6);
    near(c.memory(coil), 0.25, 1e-6);
    assert_eq!(c.voltage(nodes[1]), 0.0);
    assert_eq!(c.current(capacitors[1], 0), 0.0);
    assert_eq!(c.floating(), [nodes[0], nodes[1], nodes[2]]);
}

#[test]
fn ramp_into_a_capacitor() {
    // 5 V in 10 us on 100 nF: 50 mA, only while it rises.
    let mut c = Circuit::new();
    let top = c.node();
    c.voltage_source(
        top,
        GROUND,
        Wave::Ramp {
            from: 0.0,
            to: 5.0,
            start: 5 * US,
            end: 15 * US,
        },
    );
    let capacitor = c.capacitor(top, GROUND, 100e-9);
    for (time, volts, amperes) in [(4, 0.0, 0.0), (10, 2.5, 50e-3), (14, 4.5, 50e-3), (20, 5.0, 0.0)] {
        c.run_to(time * US).unwrap();
        near(c.voltage(top), volts, 1e-9);
        near(c.current(capacitor, 0), amperes, 1e-6);
    }
}

#[test]
fn short_pulse_is_not_stepped_over() {
    // Two sources in series make one pulse of 5 V for 1 us after a long rest.
    // Through 1 ms it leaves 5 V (1 - exp(-0.001)), which then decays; the
    // middle of the falling edge is at 101.005 us.
    let mut c = Circuit::new();
    let (lower, top, out) = (c.node(), c.node(), c.node());
    let edge = |from, to, start| Wave::Ramp {
        from,
        to,
        start,
        end: start + 10 * NS,
    };
    c.voltage_source(lower, GROUND, edge(0.0, 5.0, 100 * US));
    c.voltage_source(top, lower, edge(0.0, -5.0, 101 * US));
    c.resistor(top, out, 1e3);
    c.capacitor(out, GROUND, 1e-6);
    c.settle().unwrap();
    c.run_to(200 * US).unwrap();
    let expected = 5.0 * (1.0 - f64::exp(-0.001)) * f64::exp(-0.098995);
    near(c.voltage(out), expected, 0.005 * expected);
}

#[test]
fn source_switched_onto_a_bare_capacitor() {
    // No resistance: the capacitor has the full voltage at once, and no
    // current is left over.
    let mut c = Circuit::new();
    let top = c.node();
    c.voltage_source(top, GROUND, Wave::Constant(5.0));
    let capacitor = c.capacitor(top, GROUND, 100e-9);
    c.run_to(US).unwrap();
    near(c.memory(capacitor), 5.0, 1e-9);
    near(c.current(capacitor, 0), 0.0, 1e-9);
}

#[test]
fn sine_through_an_rc_filter() {
    // At the corner frequency 1/(2 pi RC) the output is 1/sqrt(2) as large
    // and 45 degrees late. Twenty time constants wipe out the start.
    let hertz = 1.0 / (std::f64::consts::TAU * 1e-6);
    let mut c = Circuit::new();
    let (top, out) = (c.node(), c.node());
    c.voltage_source(
        top,
        GROUND,
        Wave::Sine {
            offset: 1.0,
            amplitude: 2.0,
            hertz,
        },
    );
    c.resistor(top, out, 1e3);
    c.capacitor(out, GROUND, 1e-9);
    for n in 0..70 {
        let time = 20 * US + n * 100 * NS;
        c.run_to(time).unwrap();
        let angle = time as f64 * 1e-6 - std::f64::consts::FRAC_PI_4;
        near(c.voltage(out), 1.0 + 2.0 * angle.sin() / 2f64.sqrt(), 2e-3);
    }
}

#[test]
fn diode_current_by_shockley() {
    // 0.6 V at the junction: i = IS (exp(v / N Vt) - 1). With 1 ohm in series
    // the pins see i * 1 ohm more.
    let current = 1e-12 * ((0.6 / KT_Q).exp() - 1.0);
    for series in [0.0, 1.0] {
        let mut c = Circuit::new();
        let a = c.node();
        c.voltage_source(a, GROUND, Wave::Constant(0.6 + current * series));
        let model = Diode {
            saturation: 1e-12,
            emission: 1.0,
            series,
            breakdown: None,
        };
        let diode = c.diode(a, GROUND, model);
        c.settle().unwrap();
        near(c.current(diode, 0), current, 1e-4 * current);
    }
}

#[test]
fn zener_has_its_current_at_its_voltage() {
    let mut c = Circuit::new();
    let a = c.node();
    c.current_source(GROUND, a, Wave::Constant(5e-3));
    c.diode(
        GROUND,
        a,
        Diode {
            saturation: 1e-14,
            emission: 1.0,
            series: 0.0,
            breakdown: Some((5.1, 5e-3)),
        },
    );
    c.settle().unwrap();
    near(c.voltage(a), 5.1, 1e-6);
}

#[test]
fn bipolar_currents() {
    // Active, without Early effect and knee: ic = IS exp(vbe / Vt), ib = ic / BF.
    let expected = 1e-14 * (0.65 / KT_Q).exp();
    for (polarity, sign) in [(Polarity::N, 1.0), (Polarity::P, -1.0)] {
        let mut c = Circuit::new();
        let (collector, base) = (c.node(), c.node());
        c.voltage_source(collector, GROUND, Wave::Constant(5.0 * sign));
        c.voltage_source(base, GROUND, Wave::Constant(0.65 * sign));
        let model = Bipolar {
            polarity,
            saturation: 1e-14,
            forward_gain: 100.0,
            reverse_gain: 1.0,
            early: f64::INFINITY,
            knee: f64::INFINITY,
        };
        let part = c.bipolar(collector, base, GROUND, model);
        c.settle().unwrap();
        near(c.current(part, 0), sign * expected, 1e-4 * expected);
        near(c.current(part, 1), sign * expected / 100.0, 1e-6 * expected);
        near(c.current(part, 2), -sign * expected * 1.01, 1.1e-4 * expected);
    }
}

#[test]
fn mosfet_currents() {
    // K = 2 A/V², threshold 1 V, 1 % per volt.
    // Saturated at vgs 3, vds 5: K/2 * 2² * 1.05 = 4.2 A.
    // Resistive at vgs 3, vds 1: K * (2 - 0.5) * 1 * 1.01 = 3.03 A.
    // Off, reversed by 0.6 V: the body diode conducts.
    let body = 1e-12 * ((0.6 / KT_Q).exp() - 1.0);
    for (polarity, sign) in [(Polarity::N, 1.0), (Polarity::P, -1.0)] {
        for (vgs, vds, expected) in [(3.0, 5.0, 4.2), (3.0, 1.0, 3.03), (0.0, -0.6, -body)] {
            let mut c = Circuit::new();
            let (drain, gate) = (c.node(), c.node());
            c.voltage_source(drain, GROUND, Wave::Constant(vds * sign));
            c.voltage_source(gate, GROUND, Wave::Constant(vgs * sign));
            let model = Mosfet {
                polarity,
                threshold: sign,
                transconductance: 2.0,
                modulation: 0.01,
                body: Diode {
                    saturation: 1e-12,
                    emission: 1.0,
                    series: 0.0,
                    breakdown: None,
                },
            };
            let part = c.mosfet(drain, gate, GROUND, model);
            c.settle().unwrap();
            near(c.current(part, 0), sign * expected, 1e-4 * expected.abs());
            assert_eq!(c.current(part, 1), 0.0);
        }
    }
}

#[test]
fn contradicting_sources_are_an_error() {
    let mut c = Circuit::new();
    let a = c.node();
    c.voltage_source(a, GROUND, Wave::Constant(5.0));
    let second = c.voltage_source(a, GROUND, Wave::Constant(3.0));
    assert_eq!(c.settle(), Err(Error::NoSolution { time: 0, node: a }));
    assert_eq!(c.run_to(US), Err(Error::NoSolution { time: 0, node: a }));
    assert_eq!(c.time(), 0);
    c.remove(second);
    c.run_to(US).unwrap();
    assert_eq!(c.voltage(a), 5.0);
}

#[test]
fn no_convergence_is_an_error_with_the_node() {
    // 1e300 A needs a junction voltage of Vt ln(1e314) = 723 Vt, but the
    // exponential leaves the range of f64 at 709 Vt.
    let mut c = Circuit::new();
    let (other, a) = (c.node(), c.node());
    c.resistor(other, GROUND, 1.0);
    let source = c.current_source(GROUND, a, Wave::Constant(1e-3));
    c.diode(
        a,
        GROUND,
        Diode {
            saturation: 1e-14,
            emission: 1.0,
            series: 0.0,
            breakdown: None,
        },
    );
    c.settle().unwrap();
    let before = c.voltage(a);
    c.set_source(source, Wave::Constant(1e300));
    let error = Err(Error::NoConvergence { time: 0, node: a });
    assert_eq!(c.settle(), error);
    assert_eq!(c.run_to(US), error);
    assert_eq!(c.voltage(a), before);
}

#[test]
fn jump_faster_than_the_clock_is_an_error() {
    // 1 A in a coil without a way round, and its transistor closes within
    // 3 ps. No step of whole picoseconds can follow that.
    let mut c = Circuit::new();
    let (supply, top, drain, gate) = (c.node(), c.node(), c.node(), c.node());
    c.voltage_source(supply, GROUND, Wave::Constant(10.0));
    c.resistor(supply, top, 10.0);
    let coil = c.coil(top, drain, 1e-3);
    c.voltage_source(
        gate,
        GROUND,
        Wave::Ramp {
            from: 5.0,
            to: 0.0,
            start: US,
            end: US + 3,
        },
    );
    let body = Diode {
        saturation: 1e-14,
        emission: 1.0,
        series: 0.0,
        breakdown: None,
    };
    let polarity = Polarity::N;
    c.mosfet(
        drain,
        gate,
        GROUND,
        Mosfet {
            polarity,
            threshold: 1.0,
            transconductance: 2.0,
            modulation: 0.0,
            body,
        },
    );
    c.settle().unwrap();
    assert!(c.memory(coil) > 0.9);
    let error = c.run_to(2 * US);
    assert!(
        matches!(error, Err(Error::StepTooSmall { time, node }) if time >= US && node == top),
        "{error:?}"
    );
    assert!(c.time() >= US && c.time() < US + 3);
}

#[test]
fn same_input_gives_the_same_bits() {
    let run = || {
        let mut c = Circuit::new();
        let (top, out) = (c.node(), c.node());
        c.voltage_source(
            top,
            GROUND,
            Wave::Sine {
                offset: 0.0,
                amplitude: 5.0,
                hertz: 10e3,
            },
        );
        c.diode(
            top,
            out,
            Diode {
                saturation: 1e-9,
                emission: 1.8,
                series: 0.5,
                breakdown: None,
            },
        );
        let load = c.resistor(out, GROUND, 1e3);
        c.capacitor(out, GROUND, 1e-6);
        let mut bits = Vec::new();
        for n in 1..100 {
            c.set_resistance(load, 500.0 + 10.0 * n as f64);
            c.run_to(n * 3 * US + n * 7).unwrap();
            assert!(c.voltage(out) > 0.0);
            bits.push(c.voltage(out).to_bits());
        }
        bits
    };
    assert_eq!(run(), run());
}

/// The source at a node against ground is no unknown. Its current is still the sum of what all
/// others take, whichever way round it stands.
#[test]
fn current_of_a_source_against_ground() {
    let mut circuit = Circuit::new();
    let (supply, below) = (circuit.node(), circuit.node());
    let plus = circuit.voltage_source(supply, GROUND, Wave::Constant(10.0));
    let minus = circuit.voltage_source(GROUND, below, Wave::Constant(5.0));
    circuit.resistor(supply, GROUND, 100.0);
    circuit.resistor(supply, below, 1000.0);
    circuit.current_source(supply, below, Wave::Constant(0.02));
    circuit.settle().unwrap();
    assert_eq!((circuit.voltage(supply), circuit.voltage(below)), (10.0, -5.0));
    // 0.1 A to ground, 15 mA through the other resistor, 20 mA from the current source.
    near(circuit.current(plus, 0), -0.135, 1e-12);
    near(circuit.current(plus, 1), 0.135, 1e-12);
    near(circuit.current(minus, 0), -0.035, 1e-12);
}

/// The equations are kept from step to step; every kind of change has to reach them.
#[test]
fn changes_reach_the_kept_equations() {
    let mut circuit = Circuit::new();
    let (supply, out) = (circuit.node(), circuit.node());
    let source = circuit.voltage_source(supply, GROUND, Wave::Constant(6.0));
    let upper = circuit.resistor(supply, out, 1000.0);
    circuit.resistor(out, GROUND, 1000.0);
    let mut time = 0;
    let mut now = |circuit: &mut Circuit| {
        time += 1000;
        circuit.run_to(time).unwrap();
        circuit.voltage(out)
    };
    near(now(&mut circuit), 3.0, 1e-9);
    circuit.set_resistance(upper, 2000.0);
    near(now(&mut circuit), 2.0, 1e-9);
    circuit.set_source(source, Wave::Constant(12.0));
    near(now(&mut circuit), 4.0, 1e-9);
    let third = circuit.resistor(out, GROUND, 1000.0);
    near(now(&mut circuit), 2.4, 1e-9);
    circuit.remove(third);
    near(now(&mut circuit), 4.0, 1e-9);
    circuit.remove(source);
    near(now(&mut circuit), 0.0, 1e-9);
}

/// A net without memory gives the same bits again when its values come back, whatever happened in
/// between and however much time passes.
#[test]
fn a_state_seen_before_has_the_same_solution() {
    let mut circuit = Circuit::new();
    let (supply, line) = (circuit.node(), circuit.node());
    circuit.voltage_source(supply, GROUND, Wave::Constant(3.3));
    circuit.resistor(supply, line, 4700.0);
    let driver = circuit.resistor(line, GROUND, f64::INFINITY);
    let load = circuit.current_source(line, GROUND, Wave::Constant(0.0));
    circuit.settle().unwrap();
    let mut seen = Vec::new();
    for round in 0..600u64 {
        let (low, amps) = (round % 2 == 0, (round % 3) as f64 * 1e-6);
        circuit.set_resistance(driver, if low { 30.0 } else { f64::INFINITY });
        circuit.set_source(load, Wave::Constant(amps));
        circuit.run_to(1000 * round).unwrap();
        let volts = circuit.voltage(line);
        let expected = (3.3 / 4700.0 - amps) / (1.0 / 4700.0 + if low { 1.0 / 30.0 } else { 0.0 });
        assert!((volts - expected).abs() < 1e-9, "{volts} {expected}");
        assert!((circuit.current(driver, 0) - if low { volts / 30.0 } else { 0.0 }).abs() < 1e-12);
        seen.push(volts.to_bits());
        assert_eq!(seen[round as usize], seen[round as usize % 6]);
    }
}

/// A change of a part's place among the others is another circuit, even with the same values.
#[test]
fn a_changed_circuit_is_not_taken_for_a_known_one() {
    let mut circuit = Circuit::new();
    let (a, b) = (circuit.node(), circuit.node());
    circuit.voltage_source(a, GROUND, Wave::Constant(1.0));
    let first = circuit.resistor(a, b, 1000.0);
    circuit.resistor(b, GROUND, 1000.0);
    circuit.run_to(10).unwrap();
    assert!((circuit.voltage(b) - 0.5).abs() < 1e-12);
    circuit.remove(first);
    circuit.run_to(20).unwrap();
    assert!(circuit.voltage(b).abs() < 1e-12);
    circuit.resistor(a, b, 3000.0);
    circuit.run_to(30).unwrap();
    assert!((circuit.voltage(b) - 0.25).abs() < 1e-12);
}

/// A linear regulator: the output holds against the reference whatever the supply does, and the
/// supply gives the current of the output, not the reference.
#[test]
fn a_regulated_source_takes_its_current_from_the_supply() {
    let mut circuit = Circuit::new();
    let [battery, supply, reference, output] = [(); 4].map(|()| circuit.node());
    let source = circuit.voltage_source(battery, GROUND, Wave::Constant(5.0));
    circuit.resistor(battery, supply, 2.0);
    circuit.voltage_source(reference, GROUND, Wave::Constant(0.5));
    let regulator = circuit.regulated_source(output, reference, supply, Wave::Constant(3.0));
    let load = circuit.resistor(output, GROUND, 7.0);
    circuit.settle().unwrap();
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} instead of {b}");
    close(circuit.voltage(output), 3.5);
    close(circuit.current(load, 0), 0.5);
    close(circuit.voltage(supply), 5.0 - 2.0 * 0.5);
    close(circuit.current(regulator, 2), 0.5);
    close(circuit.current(source, 0), -0.5);

    // The supply right at a source, whose current is then the sum of what is taken from it.
    let direct = circuit.regulated_source(supply, reference, battery, Wave::Constant(4.0));
    circuit.run_to(1000).unwrap();
    close(circuit.voltage(supply), 4.5);
    close(
        circuit.current(direct, 2) + circuit.current(source, 0),
        -(5.0 - 4.5) / 2.0,
    );
}

/// The two transistors that start a chip over from a serial port, while nothing drives the port:
/// base and emitter are joined crosswise and hold each other by their leakage alone. The search
/// can swing between two points for ever there.
#[test]
fn crossed_transistors_that_float_come_to_rest() {
    let model = Bipolar {
        polarity: Polarity::N,
        saturation: 30e-15,
        forward_gain: 200.0,
        reverse_gain: 3.0,
        early: 60.0,
        knee: 0.6,
    };
    let mut failed = Vec::new();
    for ohms in [0.0001, 0.001, 0.01, 0.1, 10e3] {
        for leak in [1e12, 1e14, f64::INFINITY] {
            for first in 0..60 {
                for second in 0..20 {
                    let (first, second) = (
                        0.0437557561 + 0.0005 * (first - 30) as f64,
                        0.61001817 - 0.03 * second as f64,
                    );
                    let mut c = Circuit::new();
                    let [reset, boot, dtr, rts, one, two] = [(); 6].map(|_| c.node());
                    let high = c.voltage_source(reset, GROUND, Wave::Constant(0.0));
                    let low = c.voltage_source(boot, GROUND, Wave::Constant(0.0));
                    c.resistor(dtr, one, 10e3);
                    c.resistor(rts, two, ohms);
                    c.resistor(dtr, GROUND, leak);
                    c.resistor(rts, GROUND, leak);
                    c.bipolar(reset, one, rts, model);
                    c.bipolar(boot, two, dtr, model);
                    c.settle().unwrap();
                    c.set_source(high, Wave::Constant(first));
                    c.set_source(low, Wave::Constant(second));
                    if let Err(error) = c.run_to(1000) {
                        failed.push(format!("{ohms} ohm, {leak} ohm, {first} V, {second} V: {error}"));
                    }
                }
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} failed:\n{}",
        failed.len(),
        failed[..failed.len().min(12)].join("\n")
    );
}

#[test]
fn a_regulator_fed_from_behind_its_own_output_has_no_solution() {
    // 3.3 V at `out`, 10 M from there to ground, 40 ohm on to a node with nothing else.
    // With the current taken from a supply of its own, that node follows the output.
    let regulated = |own_supply: bool| {
        let mut c = Circuit::new();
        let (out, end, vcc) = (c.node(), c.node(), c.node());
        c.voltage_source(vcc, GROUND, Wave::Constant(5.0));
        let supply = if own_supply { vcc } else { end };
        c.regulated_source(out, GROUND, supply, Wave::Constant(3.3));
        c.resistor(out, GROUND, 1e7);
        c.resistor(out, end, 40.0);
        (c.settle(), c.voltage(end))
    };
    let (solved, end) = regulated(true);
    solved.unwrap();
    near(end, 3.3, 1e-12);
    // Taken from that node, the current only goes round: the 10 M would have to carry nothing
    // and yet lies at 3.3 V.
    let (solved, _) = regulated(false);
    assert!(matches!(solved, Err(Error::NoSolution { .. })), "{solved:?}");
}

#[test]
fn a_decay_takes_few_steps() {
    // 5 V run down through 1 k and 1 nF for five time constants. Every step is two solutions.
    let mut c = Circuit::new();
    let (top, out) = (c.node(), c.node());
    let supply = c.voltage_source(top, GROUND, Wave::Constant(5.0));
    c.resistor(top, out, 1e3);
    c.capacitor(out, GROUND, 1e-9);
    c.settle().unwrap();
    c.set_source(supply, Wave::Constant(0.0));
    c.run_to(0).unwrap();
    let before = c.calculated();
    c.run_to(5 * US).unwrap();
    let taken = c.calculated() - before;
    println!("{taken} solutions");
    near(c.voltage(out), 5.0 * (-5.0f64).exp(), 5e-4);
    assert!(taken < 140, "{taken}");
}

#[test]
fn one_store_among_linear_parts_goes_exactly() {
    // 1 kohm to a source and 1 kohm to ground see the capacitor as 500 ohm: 500 us with 1 uF, on
    // the way to half the source. The coil of 60 uH at 8 ohm: 7.5 us, on the way to u / 8.
    // Sound like that comes in 48,000 steps per second.
    let mut c = Circuit::new();
    let (top, middle) = (c.node(), c.node());
    let source = c.voltage_source(top, GROUND, Wave::Constant(0.0));
    let upper = c.resistor(top, middle, 1e3);
    c.resistor(middle, GROUND, 1e3);
    let capacitor = c.capacitor(middle, GROUND, 1e-6);
    let mut l = Circuit::new();
    let (head, foot) = (l.node(), l.node());
    let drive = l.voltage_source(head, GROUND, Wave::Constant(0.0));
    l.resistor(head, foot, 8.0);
    let coil = l.coil(foot, GROUND, 60e-6);
    let (mut volts, mut amps) = (0.0, 0.0);
    let (mut t, mut before) = (0, 0);
    for k in 1..2000u64 {
        let u = 3.0 * (k as f64 * 0.7).sin();
        c.set_source(source, Wave::Constant(u));
        l.set_source(drive, Wave::Constant(u));
        // Steps of very different length.
        t += [20 * US + 833_333, 3, 7 * NS, 900 * US][k as usize % 4];
        c.run_to(t).unwrap();
        l.run_to(t).unwrap();
        let passed = (t - before) as f64 * 1e-12;
        volts = u / 2.0 + (volts - u / 2.0) * (-passed / 500e-6).exp();
        amps = u / 8.0 + (amps - u / 8.0) * (-passed / 7.5e-6).exp();
        before = t;
        near(c.voltage(middle), volts, 1e-9);
        near(c.memory(capacitor), volts, 1e-9);
        near(c.current(upper, 0), (u - volts) / 1e3, 1e-11);
        near(c.current(capacitor, 0), (u - 2.0 * volts) / 1e3, 1e-11);
        near(l.memory(coil), amps, 1e-9);
        near(l.voltage(foot), u - 8.0 * amps, 1e-8);
    }
    assert!(l.calculated() < 4 * 2000, "{} solutions", l.calculated());
}

#[test]
fn a_probe_sees_the_way_and_changes_nothing() {
    // 5 V through 1 kohm into 100 nF for half a time constant, then through 10 kohm for five.
    let run = |watched: bool| {
        let mut c = Circuit::new();
        let (top, middle) = (c.node(), c.node());
        c.voltage_source(top, GROUND, Wave::Constant(5.0));
        let r = c.resistor(top, middle, 1e3);
        c.capacitor(middle, GROUND, 100e-9);
        if watched {
            c.watch(vec![middle]);
        }
        c.run_to(50 * US).unwrap();
        c.set_resistance(r, 10e3);
        c.run_to(5050 * US).unwrap();
        c.set_resistance(r, f64::INFINITY);
        c.run_to(5150 * US).unwrap();
        let points: Vec<_> = c.seen().collect();
        (c.voltage(middle), points)
    };
    let (alone, probed) = (run(false), run(true));
    assert_eq!(alone.0.to_bits(), probed.0.to_bits());
    near(alone.0, 5.0 * (1.0 - (-5.5f64).exp()), 1e-9);
    assert!(probed.1.len() > 20, "{} points", probed.1.len());
    for pair in probed.1.windows(2) {
        assert!(pair[0].time <= pair[1].time, "in order of time");
    }
    for point in &probed.1 {
        let t = point.time as f64 * 1e-12;
        let turns = if t <= 50e-6 {
            t / 100e-6
        } else {
            (0.5 + (t - 50e-6) / 1e-3).min(5.5)
        };
        // Time is counted in whole picoseconds.
        near(point.volts, 5.0 * (1.0 - (-turns).exp()), 1e-6);
    }
}
