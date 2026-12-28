//! The circuits of `fixtures/circuits.cir` against the answers of ngspice 42
//! in `fixtures/ngspice.json`.
//!
//! A tolerance is a fraction of the largest voltage the probe reaches.

use serde_json::Value;
use solver::*;
use std::collections::HashMap;

const CIRCUITS: &str = include_str!("fixtures/circuits.cir");
const ANSWERS: &str = include_str!("fixtures/ngspice.json");

/// A number with a SPICE suffix.
fn number(text: &str) -> f64 {
    let end = text
        .find(|c: char| c.is_ascii_alphabetic() && c != 'e')
        .unwrap_or(text.len());
    let scale = match &text[end..] {
        "" => 1.0,
        "meg" => 1e6,
        "k" => 1e3,
        "m" => 1e-3,
        "u" => 1e-6,
        "n" => 1e-9,
        "p" => 1e-12,
        "f" => 1e-15,
        other => panic!("unknown suffix {other} in {text}"),
    };
    text[..end].parse::<f64>().unwrap() * scale
}

fn picoseconds(seconds: f64) -> u64 {
    (seconds * 1e12).round() as u64
}

/// The last `NAME(a b c)` of a line, split into the name and its words.
fn call(line: &str) -> Option<(&str, Vec<&str>)> {
    let (name, rest) = line.split_once('(')?;
    Some((
        name.rsplit(' ').next()?,
        rest.trim_end_matches(')').split_whitespace().collect(),
    ))
}

struct Model<'a> {
    kind: &'a str,
    values: HashMap<&'a str, f64>,
}

impl<'a> Model<'a> {
    fn read(line: &'a str) -> Self {
        let (kind, words) = call(line).unwrap();
        let values = words
            .iter()
            .map(|word| word.split_once('=').unwrap())
            .map(|(name, v)| (name, number(v)));
        Model {
            kind,
            values: values.collect(),
        }
    }

    fn get(&self, name: &str) -> f64 {
        self.values[name]
    }

    fn polarity(&self) -> Polarity {
        if self.kind.starts_with('P') {
            Polarity::P
        } else {
            Polarity::N
        }
    }

    fn diode(&self) -> Diode {
        Diode {
            saturation: self.get("IS"),
            emission: self.get("N"),
            series: self.get("RS"),
            breakdown: self.values.get("BV").map(|&volts| (volts, self.get("IBV"))),
        }
    }

    fn bipolar(&self) -> Bipolar {
        Bipolar {
            polarity: self.polarity(),
            saturation: self.get("IS"),
            forward_gain: self.get("BF"),
            reverse_gain: self.get("BR"),
            early: self.get("VAF"),
            knee: self.get("IKF"),
        }
    }

    fn mosfet(&self) -> Mosfet {
        Mosfet {
            polarity: self.polarity(),
            threshold: self.get("VTO"),
            transconductance: self.get("KP"),
            modulation: self.get("LAMBDA"),
            // The circuits leave IS out; its default in SPICE is 1e-14 A.
            body: Diode {
                saturation: 1e-14,
                emission: 1.0,
                series: 0.0,
                breakdown: None,
            },
        }
    }
}

struct Pulse {
    source: Element,
    low: f64,
    high: f64,
    /// Delay, rise, fall, width and period.
    times: [u64; 5],
}

impl Pulse {
    /// The ramps up to `end`, each with the time it begins.
    fn ramps(&self, end: u64) -> Vec<(u64, Element, Wave)> {
        let (low, high) = (self.low, self.high);
        let [delay, rise, fall, width, period] = self.times;
        let mut ramps = Vec::new();
        let mut start = delay;
        while start <= end {
            let back = start + rise + width;
            ramps.push((
                start,
                self.source,
                Wave::Ramp {
                    from: low,
                    to: high,
                    start,
                    end: start + rise,
                },
            ));
            ramps.push((
                back,
                self.source,
                Wave::Ramp {
                    from: high,
                    to: low,
                    start: back,
                    end: back + fall,
                },
            ));
            start += period;
        }
        ramps
    }
}

#[derive(Default)]
struct Bench {
    circuit: Circuit,
    nodes: HashMap<String, Node>,
    pulses: Vec<Pulse>,
    tolerance: f64,
}

impl Bench {
    fn read(title: &str) -> Bench {
        let lines: Vec<&str> = CIRCUITS
            .lines()
            .skip_while(|&line| line != title)
            .skip(1)
            .take_while(|&line| line != ".end")
            .collect();
        let models: HashMap<&str, Model> = lines
            .iter()
            .filter(|line| line.starts_with(".model"))
            .map(|line| (line.split_whitespace().nth(1).unwrap(), Model::read(line)))
            .collect();
        let mut bench = Bench::default();
        for line in lines {
            if let Some((_, tolerance)) = line.split_once("tol=") {
                bench.tolerance = tolerance.parse().unwrap();
            } else if !line.starts_with('.') {
                bench.element(line, &models);
            }
        }
        bench
    }

    fn node(&mut self, name: &str) -> Node {
        if name == "0" {
            return GROUND;
        }
        *self
            .nodes
            .entry(name.to_string())
            .or_insert_with(|| self.circuit.node())
    }

    fn element(&mut self, line: &str, models: &HashMap<&str, Model>) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (a, b) = (self.node(words[1]), self.node(words[2]));
        match &line[..1] {
            "R" => {
                self.circuit.resistor(a, b, number(words[3]));
            }
            "C" => {
                self.circuit.capacitor(a, b, number(words[3]));
            }
            "L" => {
                self.circuit.coil(a, b, number(words[3]));
            }
            "D" => {
                self.circuit.diode(a, b, models[words[3]].diode());
            }
            "Q" => {
                let emitter = self.node(words[3]);
                self.circuit.bipolar(a, b, emitter, models[words[4]].bipolar());
            }
            "M" => {
                assert_eq!(words[3], words[4], "the body has to be at the source");
                assert_eq!(words[6..], ["L=1u", "W=1u"]);
                let source = self.node(words[3]);
                self.circuit.mosfet(a, b, source, models[words[5]].mosfet());
            }
            "V" | "I" => self.source(line, a, b),
            other => panic!("unknown element {other}"),
        }
    }

    fn source(&mut self, line: &str, a: Node, b: Node) {
        let shape = call(line).map(|(name, words)| (name, words.into_iter().map(number).collect::<Vec<_>>()));
        let wave = match &shape {
            Some(("PULSE", values)) => Wave::Constant(values[0]),
            Some(("SIN", values)) => Wave::Sine {
                offset: values[0],
                amplitude: values[1],
                hertz: values[2],
            },
            Some((other, _)) => panic!("unknown source {other}"),
            None => Wave::Constant(number(line.rsplit(' ').next().unwrap())),
        };
        let source = if line.starts_with('V') {
            self.circuit.voltage_source(a, b, wave)
        } else {
            self.circuit.current_source(a, b, wave)
        };
        if let Some(("PULSE", values)) = shape {
            let times = std::array::from_fn(|k| picoseconds(values[2 + k]));
            self.pulses.push(Pulse {
                source,
                low: values[0],
                high: values[1],
                times,
            });
        }
    }

    /// The voltages of the probes at each of the times.
    fn run(mut self, times: &[u64], probes: &[Node]) -> Vec<Vec<f64>> {
        let end = *times.last().unwrap();
        let mut ramps: Vec<_> = self.pulses.iter().flat_map(|pulse| pulse.ramps(end)).collect();
        ramps.sort_by_key(|ramp| ramp.0);
        let mut ramps = ramps.into_iter().peekable();
        self.circuit.settle().unwrap();
        let mut results = vec![Vec::new(); probes.len()];
        for &time in times {
            while let Some((start, source, wave)) = ramps.next_if(|ramp| ramp.0 <= time) {
                self.circuit.run_to(start).unwrap();
                self.circuit.set_source(source, wave);
            }
            self.circuit.run_to(time).unwrap();
            for (result, &probe) in results.iter_mut().zip(probes) {
                result.push(self.circuit.voltage(probe));
            }
        }
        results
    }
}

fn numbers(value: &Value) -> Vec<f64> {
    value.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
}

fn compare(title: &str) {
    let answers: Value = serde_json::from_str(ANSWERS).unwrap();
    let answer = &answers[title];
    let names: Vec<&str> = answer["probes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let times: Vec<u64> = numbers(&answer["t"]).into_iter().map(picoseconds).collect();
    let bench = Bench::read(title);
    let tolerance = bench.tolerance;
    let probes: Vec<Node> = names.iter().map(|&name| bench.nodes[name]).collect();
    let start = std::time::Instant::now();
    let results = bench.run(&times, &probes);
    let took = start.elapsed();

    let mut worst: f64 = 0.0;
    for (k, name) in names.iter().enumerate() {
        let expected = numbers(&answer["v"][k]);
        assert_eq!(expected.len(), results[k].len());
        let peak = expected.iter().fold(0.0, |max: f64, v| max.max(v.abs()));
        let errors = expected.iter().zip(&results[k]).map(|(a, b)| (a - b).abs());
        let (at, error) = errors
            .enumerate()
            .fold((0, 0.0), |max, next| if next.1 > max.1 { next } else { max });
        println!(
            "{title}, {name}: off by {:.3} % of {peak} V, allowed {:.3} %; {:.3} mV in sample {at}; {took:?}",
            100.0 * error / peak,
            100.0 * tolerance,
            1000.0 * error,
        );
        worst = worst.max(error / peak);
    }
    assert!(worst <= tolerance, "{title}: off by {worst}, allowed {tolerance}");
}

macro_rules! circuits {
    ($($test:ident $title:literal)*) => {
        $(#[test] fn $test() { compare($title); })*

        #[test]
        fn every_circuit_has_a_test() {
            let answers: Value = serde_json::from_str(ANSWERS).unwrap();
            let mut tested = vec![$($title),*];
            tested.sort();
            let mut answered: Vec<&String> = answers.as_object().unwrap().keys().collect();
            answered.sort();
            assert_eq!(tested, answered);
            assert_eq!(tested.len(), CIRCUITS.lines().filter(|&line| line == ".end").count());
        }
    };
}

circuits! {
    rc_charge "rc charge"
    rl_switch_on "rl switch-on"
    series_rlc_ringing "series rlc ringing"
    five_stage_rc_ladder "five stage rc ladder"
    half_wave_rectifier "half wave rectifier"
    bridge_rectifier "bridge rectifier"
    zener_shunt_regulator "zener shunt regulator"
    led_and_resistor_on_a_pin "led and resistor on a pin"
    diode_clamps_to_both_rails "diode clamps to both rails"
    common_emitter_amplifier "common emitter amplifier"
    npn_drives_a_relay_coil_with_flyback_diode "npn drives a relay coil with flyback diode"
    pnp_high_side_switch "pnp high side switch"
    darlington "darlington"
    emitter_follower "emitter follower"
    current_mirror "current mirror"
    differential_pair "differential pair"
    nmos_low_side_switch "nmos low side switch"
    pwm_motor_with_flyback_diode "pwm motor with flyback diode"
    pmos_reverse_polarity_protection "pmos reverse polarity protection"
    cmos_inverter_into_rc "cmos inverter into rc"
    bidirectional_level_shifter "bidirectional level shifter"
    i2c_line_with_open_drain_driver "i2c line with open drain driver"
    supply_with_cable_inductance_feeding_ceramic_and_bulk_capacitors "supply with cable inductance feeding ceramic and bulk capacitors"
    load_step_on_a_decoupled_rail "load step on a decoupled rail"
    buck_converter_power_stage "buck converter power stage"
    boost_converter_power_stage "boost converter power stage"
    charge_pump_doubler "charge pump doubler"
    tvs_clamps_an_inductive_surge "tvs clamps an inductive surge"
    wheatstone_bridge "wheatstone bridge"
    h_bridge_drives_a_motor "h-bridge drives a motor"
    opto_style_isolated_grounds "opto style isolated grounds"
    rc_snubber_on_a_switched_inductor "rc snubber on a switched inductor"
}
