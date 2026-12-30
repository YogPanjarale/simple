//! Operational amplifiers, comparators, the timer 555, the reference TL431 and optocouplers,
//! against their data sheets and the usual formulas.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn open(parts: &str) -> Session {
    Session::new(Design::from_text(parts).unwrap(), &Sidecar::default(), &no_chips).unwrap()
}

/// With a scripted controller U9, which has its own 3.3 V. It starts after 1 ms.
fn scripted(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U9".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(parts).unwrap(), &side, &no_chips).unwrap()
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

#[track_caller]
fn near(actual: f64, expected: f64, within: f64) {
    assert!((actual - expected).abs() <= within, "{actual}, not {expected}");
}

#[track_caller]
fn clean(session: &Session) {
    assert!(codes(session).is_empty(), "{:?}", session.board.findings);
}

/// The net of a circuit after 100 ms, without any finding.
#[track_caller]
fn settled(parts: &str, net: &str) -> f64 {
    let mut session = open(parts);
    session.run(0.1).unwrap();
    clean(&session);
    volts(&session, net)
}

/// Runs in steps of `step` seconds and gives the times at which a net passes `level` upwards.
fn rises(session: &mut Session, net: &str, level: f64, step: f64, steps: usize) -> Vec<f64> {
    let mut times = Vec::new();
    let mut before = volts(session, net);
    for _ in 0..steps {
        session.run(step).unwrap();
        let now = volts(session, net);
        if before < level && now >= level {
            times.push(session.board.t as f64 * 1e-12);
        }
        before = now;
    }
    times
}

const V5: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n";
const V3: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";
const V12: &str = "V2 12V Symbol=Simulation_SPICE:VDC: 1=12V 2=GND\n";

/// A MCP6001 at 5 V: `in`, `minus` and `out` are nets.
fn single(rest: &str) -> String {
    format!("{V5}U1 MCP6001: OUT=OUT VSS=GND IN+=IN IN-=FB VDD=5V\n{rest}")
}

#[test]
fn an_amplifier_has_the_gain_of_its_resistors() {
    // 1 V times 1 + 20k / 10k.
    let parts = single("R1 40k: 5V IN\nR2 10k: IN GND\nR3 20k: OUT FB\nR4 10k: FB GND");
    near(settled(&parts, "OUT"), 3.0, 1e-3);
    // Inverting around 2.5 V: 2.5 - 2 (3.0 - 2.5).
    let parts = single(
        "R1 10k: 5V IN\nR2 10k: IN GND\nR3 2k: 5V S\nR4 3k: S GND\nU2 MCP6001: OUT=T VSS=GND IN+=S IN-=T VDD=5V\n\
         R5 10k: T FB\nR6 20k: FB OUT",
    );
    near(settled(&parts, "T"), 3.0, 1e-3);
    near(settled(&parts, "OUT"), 1.5, 2e-3);
    // LM358 by the pin numbers of its case, times 2, and the other half as a follower.
    let parts = format!(
        "{V5}U1 LM358 Symbol=Amplifier_Operational:LM358: 1=OUT 2=FB 3=IN 4=GND 5=OUT 6=TWO 7=TWO 8=5V\n\
         R1 40k: 5V IN\nR2 10k: IN GND\nR3 10k: OUT FB\nR4 10k: FB GND\nR5 2k: TWO GND"
    );
    near(settled(&parts, "OUT"), 2.0, 2e-3);
    near(settled(&parts, "TWO"), 2.0, 2e-3);
}

#[test]
fn four_amplifiers_on_two_supplies() {
    let parts = format!(
        "{V12}V3 12V Symbol=Simulation_SPICE:VDC: 1=GND 2=NEG\n\
         U1 LM324: 1=A 2=A 3=IN 4=12V 5=GND 6=N 7=B 8=C 9=C 10=B 11=NEG 12=GND 13=D 14=D\n\
         R1 50k: 12V IN\nR2 10k: IN GND\nR3 10k: A N\nR4 30k: N B\nR5 10k: C GND"
    );
    let mut session = open(&parts);
    session.run(0.05).unwrap();
    clean(&session);
    near(volts(&session, "A"), 2.0, 2e-3);
    near(volts(&session, "B"), -6.0, 5e-3);
    near(volts(&session, "C"), -6.0, 5e-3);
    near(volts(&session, "D"), 0.0, 2e-3);
}

#[test]
fn outputs_end_near_the_rails() {
    // MCP6001: within 25 mV of each rail with 10 kohm to the middle.
    let load = "R3 20k: OUT 5V\nR4 20k: OUT GND\nR5 10k: FB GND\nR6 10k: FB 5V\n";
    let high = settled(&single(&format!("{load}R1 1k: IN 5V")), "OUT");
    assert!(high > 4.975 && high < 5.0, "{high}");
    let low = settled(&single(&format!("{load}R1 1k: IN GND")), "OUT");
    assert!(low < 0.025 && low > 0.0, "{low}");
    // LM358: 1.5 V below the supply is guaranteed with 2 kohm, 5 mV typical above ground.
    let half = |ends: &str| {
        settled(
            &format!(
                "{V5}U1 LM358: 1OUT=OUT 1IN-=FB 1IN+=IN V-=GND V+=5V\nR1 1k: FB GND\nR2 9k: FB 5V\nR3 2k: OUT GND\n{ends}"
            ),
            "OUT",
        )
    };
    let high = half("R4 10k: IN 5V\nR5 10k: IN GND");
    assert!(high > 3.5 && high < 3.9, "{high}");
    let low = half("R4 100k: IN 5V\nR5 1k: IN GND");
    assert!(low < 0.02, "{low}");
}

/// The LM358 pulls only 50 uA below about 0.6 V, a well-known trap.
#[test]
fn a_lm358_hardly_sinks_near_ground() {
    let parts = format!("{V5}U1 LM358: 1OUT=OUT 1IN-=OUT 1IN+=GND V-=GND V+=5V\nR1 10k: OUT 5V");
    let volts = settled(&parts, "OUT");
    assert!(volts > 0.5 && volts < 0.8, "{volts}");
}

#[test]
fn slew_rate_and_bandwidth() {
    let steps = "out 1 0\nwait 1ms\nout 1 1\nwait 1s\n";
    // A step from 1.25 V to 2.9 V into a follower: 0.6 V/us of the MCP6001, 0.3 V/us of the LM358.
    for (part, slope) in [
        ("U1 MCP6001: OUT=OUT VSS=GND IN+=IN IN-=OUT VDD=5V", 0.6),
        ("U1 LM358: 1OUT=OUT 1IN-=OUT 1IN+=IN V-=GND V+=5V", 0.3),
    ] {
        let parts = format!(
            "{V5}V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: VDD=3V3 GND=GND IO1=S\nR1 1k: S IN\nR2 2k: IN GND\nR3 2k: IN 5V\nR4 10k: OUT GND\n{part}"
        );
        let mut session = scripted(&parts, steps);
        session.run(2.0005e-3).unwrap();
        let before = volts(&session, "OUT");
        session.run(1.5e-6).unwrap();
        near((volts(&session, "OUT") - before) / 1.5, slope, 0.05 * slope);
    }
    // Gain 101 at 1 MHz of bandwidth: a small step rises with 101 / (2 pi 1 MHz) = 16.07 us.
    let parts = format!(
        "{V5}V2 2.5V Symbol=Simulation_SPICE:VDC: 1=MID 2=GND\nV9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: VDD=3V3 GND=GND IO1=S\n\
         R1 990k: S IN\nR2 1k: IN MID\nR3 100k: OUT FB\nR4 1k: FB MID\n\
         U1 MCP6001: OUT=OUT VSS=GND IN+=IN IN-=FB VDD=5V"
    );
    let mut session = scripted(&parts, steps);
    session.run(2e-3).unwrap();
    let start = volts(&session, "OUT");
    session.run(16.07e-6).unwrap();
    let reached = volts(&session, "OUT");
    session.run(1e-3).unwrap();
    let end = volts(&session, "OUT");
    near(end - start, 3.3 / 991.0 * 101.0, 0.005);
    near((reached - start) / (end - start), 1.0 - (-1f64).exp(), 0.02);
}

#[test]
fn an_output_gives_no_more_than_its_short_circuit_current() {
    // 23 mA at 5.5 V, 6 mA at 1.8 V: about 12 mA at 3.3 V, a bit less than half into a LED.
    let parts = format!("{V3}U1 MCP6001: OUT=OUT VSS=GND IN+=3V3 IN-=FB VDD=3V3\nR1 1k: FB GND\nR2 10: OUT GND");
    let mut session = open(&parts);
    session.run(0.05).unwrap();
    let amps = volts(&session, "OUT") / 10.0;
    near(amps, 0.013, 0.002);
}

#[test]
fn supply_current_and_an_amplifier_without_supply() {
    let state = |parts: &str| {
        let mut session = open(parts);
        session.run(0.05).unwrap();
        clean(&session);
        session
    };
    // 0.7 mA for both halves of a LM358, seen at 1 kohm; 2 kohm of load on neither.
    let parts = format!(
        "{V5}R9 100: 5V VP\nU1 LM358: 1OUT=A 1IN-=A 1IN+=IN V-=GND 2IN+=IN 2IN-=B 2OUT=B V+=VP\nR1 100k: 5V IN\nR2 100k: IN GND"
    );
    let amps = (5.0 - volts(&state(&parts), "VP")) / 100.0;
    near(amps, 0.7e-3, 0.1e-3);
    let parts =
        format!("{V5}R9 100: 5V VP\nU1 MCP6001: OUT=A IN-=A IN+=IN VSS=GND VDD=VP\nR1 100k: 5V IN\nR2 100k: IN GND");
    let amps = (5.0 - volts(&state(&parts), "VP")) / 100.0;
    near(amps, 100e-6, 20e-6);
    // Without a supply the output is let go.
    let parts = format!(
        "{V5}R9 1k: VP GND\nU1 LM358: 1OUT=A 1IN-=FB 1IN+=IN V-=GND V+=VP\nR1 1k: FB GND\nR2 1k: IN 5V\nR3 100k: A 5V\nR4 100k: A GND"
    );
    near(volts(&state(&parts), "A"), 2.5, 0.3);
}

/// Thresholds 2.5 V ± 5 V · 10k / 110k / 2 of a Schmitt trigger, from a slow ramp.
#[test]
fn a_schmitt_trigger_switches_at_its_thresholds() {
    let ramp = "R1 100k: S IN\nR9 10k: S GND\nC1 1u: IN GND\n";
    for (chip, high) in [
        ("U1 MCP6001: OUT=OUT VSS=GND IN+=P IN-=IN VDD=5V\n", 5.0),
        ("U1 LM393: 1OUT=OUT 1IN-=IN 1IN+=P V-=GND V+=5V\nR5 1k: OUT 5V\n", 5.0),
    ] {
        let parts = format!(
            "{V5}V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: VDD=3V3 GND=GND IO1=S\n{ramp}{chip}R2 20k: 5V P\nR3 20k: P GND\nR4 100k: OUT P"
        );
        let mut session = scripted(&parts, "wait 1ms\nout 1 1\nwait 400ms\nout 1 0\nwait 1s\n");
        let mut thresholds = Vec::new();
        let mut before = volts(&session, "OUT") > 2.5;
        for _ in 0..8000 {
            session.run(0.1e-3).unwrap();
            let now = volts(&session, "OUT") > 2.5;
            if now != before {
                thresholds.push(volts(&session, "IN"));
            }
            before = now;
        }
        assert_eq!(thresholds.len(), 2, "{thresholds:?}");
        // The divider seen as 2.5 V behind 10 kohm.
        near(thresholds[0], (2.5 * 100.0 + high * 10.0) / 110.0, 0.02);
        near(thresholds[1], 2.5 * 100.0 / 110.0, 0.02);
        clean(&session);
    }
}

#[test]
fn four_comparators_by_pin_number() {
    // 1: 2=1OUT 4=1IN- 5=1IN+; 3: 14=3OUT 8=3IN- 9=3IN+.
    let parts = format!(
        "{V5}{V12}U1 LM339 Symbol=Comparator:LM339: 1=- 2=A 3=5V 4=LOW 5=HIGH 6=- 7=- 8=HIGH 9=LOW 10=- 11=- 12=GND 13=- 14=C\n\
         R1 10k: 5V HIGH\nR2 10k: HIGH LOW\nR3 10k: LOW GND\nR4 3k: A 12V\nR5 3k: C 12V"
    );
    let mut session = open(&parts);
    session.run(0.1).unwrap();
    clean(&session);
    // The output may go above the supply of the chip.
    near(volts(&session, "A"), 12.0, 0.01);
    // 150 mV at 4 mA, typical.
    near(volts(&session, "C"), 0.15, 0.03);
}

fn astable(chip: &str) -> String {
    format!(
        "{V5}U1 {chip}: 1=GND 2=C 3=OUT 4=5V 5=CV 6=C 7=D 8=5V\n\
         R1 4.7k: 5V D\nR2 4.7k: D C\nC1 100n: C GND\nC2 10n: CV GND\nR3 10k: OUT GND"
    )
}

fn hertz(session: &mut Session, step: f64, steps: usize) -> f64 {
    let times = rises(session, "OUT", 1.5, step, steps);
    assert!(times.len() > 3, "{times:?}");
    (times.len() - 2) as f64 / (times[times.len() - 1] - times[1])
}

#[test]
fn a_555_oscillates_as_the_formula_says() {
    // 1.44 / ((4.7k + 2 · 4.7k) 100 nF) = 1021 Hz; 1 / ln 2 is 1.4427.
    for chip in ["NE555P", "LMC555xN", "TLC555"] {
        let mut session = open(&astable(chip));
        let measured = hertz(&mut session, 2e-6, 10_000);
        let exact = 1.0 / (std::f64::consts::LN_2 * 14.1e3 * 100e-9);
        near(measured, exact, 0.01 * exact);
        clean(&session);
    }
}

#[test]
fn control_moves_the_thresholds_of_a_555() {
    // CONT held at 2.5 V: between 1.25 V and 2.5 V.
    let parts = astable("LMC555").replace("C2 10n: CV GND", "R4 100: CV 5V\nR5 100: CV GND");
    let mut session = open(&parts);
    let measured = hertz(&mut session, 2e-6, 8_000);
    let up = 9.4e-4 * (3.75f64 / 2.5).ln();
    let down = 4.7e-4 * 2f64.ln();
    near(measured, 1.0 / (up + down), 0.015 / (up + down));
}

#[test]
fn a_555_as_monostable_and_its_reset() {
    let parts = format!(
        "{V5}V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: VDD=3V3 GND=GND IO1=T IO2=RES\n\
         U1 NE555: GND=GND TRIG=T OUT=OUT RESET=RES CONT=CV THRES=C DISCH=C VCC=5V\n\
         R1 91k: 5V C\nC1 100n: C GND\nC2 10n: CV GND\nR3 1k: OUT GND"
    );
    let script = "out 1 1\nout 2 1\nwait 20ms\nout 1 0\nwait 100us\nout 1 1\nwait 40ms\n\
                  out 1 0\nwait 100us\nout 1 1\nwait 2ms\nout 2 0\nwait 1s\n";
    let mut session = scripted(&parts, script);
    session.run(20e-3).unwrap();
    assert!(volts(&session, "OUT") < 0.1);
    session.run(2e-3).unwrap();
    // About 1.4 V below the supply at a few milliamperes.
    near(volts(&session, "OUT"), 3.6, 0.2);
    // 1.1 R C = 10 ms after the trigger at 21 ms.
    session.run(8.8e-3).unwrap();
    assert!(volts(&session, "OUT") > 3.0);
    session.run(0.4e-3).unwrap();
    assert!(volts(&session, "OUT") < 0.1);
    // RESET ends the second pulse at 63.2 ms.
    session.run(31.8e-3).unwrap();
    assert!(volts(&session, "OUT") > 3.0);
    session.run(0.5e-3).unwrap();
    assert!(volts(&session, "OUT") < 0.1);
    clean(&session);
}

#[test]
fn a_tl431_holds_its_reference_times_the_divider() {
    let alone = format!("{V5}U1 TL431: K=K REF=K A=GND\nR1 250: 5V K");
    near(settled(&alone, "K"), 2.495, 0.002);
    // 2.495 (1 + 10k / 10k) and 2 uA through the upper resistor.
    let divided = format!(
        "{V12}U1 TL431 Symbol=Reference_Voltage:TL431LP: K=K REF=R A=GND\nR1 680: 12V K\nR2 10k: K R\nR3 10k: R GND\nR4 1k: K GND"
    );
    near(settled(&divided, "K"), 2.495 * 2.0 + 0.02, 0.01);
    // Below its reference it lets go, above it pulls down to about 2 V, not to ground.
    let comparator =
        |lower: &str| format!("{V5}U1 TL431: K=K REF=R A=GND\nR1 1k: 5V K\nR2 10k: 5V R\nR3 {lower}: R GND");
    near(settled(&comparator("8.2k"), "K"), 5.0, 0.01);
    near(settled(&comparator("15k"), "K"), 1.8, 0.2);
}

#[test]
fn an_optocoupler_carries_current_but_no_voltage() {
    let parts = |chip: &str, load: &str| {
        format!(
            "{V5}V2 12V Symbol=Simulation_SPICE:VDC: 1=FAR 2=FAR0\n\
             U1 {chip}: 1=A 2=GND 3=FAR0 4=C\nR1 760: 5V A\nR2 {load}: FAR C\n"
        )
    };
    let across = |chip: &str, load: &str| {
        let mut session = open(&parts(chip, load));
        session.run(0.05).unwrap();
        clean(&session);
        let volts = |net| volts(&session, net);
        near(volts("A"), 1.11, 0.05);
        (volts("FAR") - volts("C"), volts("C") - volts("FAR0"))
    };
    // 5.1 mA in; in the linear range the transfer ratio counts, 7 V at the transistor.
    let (load, _) = across("PC817", "1k");
    near(load * 1e-3, 5.1e-3, 0.4e-3);
    let (load, _) = across("PC817C", "330");
    near(load / 330.0, 15.3e-3, 1.5e-3);
    // Saturated: about 0.1 V to 0.2 V are left.
    let (_, left) = across("PC817", "10k");
    assert!(left > 0.03 && left < 0.2, "{left}");
    // The far side may stand on 300 V.
    let high = parts("PC817", "10k").replace("V2 ", "V3 300V Symbol=Simulation_SPICE:VDC: 1=FAR0 2=GND\nV2 ");
    let mut session = open(&high);
    session.run(0.05).unwrap();
    clean(&session);
    near(volts(&session, "C") - 300.0, left, 0.005);
    near(volts(&session, "A"), 1.11, 0.05);
}

#[test]
fn an_optocoupler_of_six_pins_and_its_dark_side() {
    let parts =
        format!("{V5}U1 4N35: 1=A 2=K 3=- 4=GND 5=C 6=B\nR1 10k: 5V A\nR2 10k: 5V C\nR3 100: K GND\nR4 10M: B GND");
    // 0.4 mA at a transfer ratio of 1 leave about 1 V.
    near(settled(&parts, "C"), 1.1, 0.4);
    near(settled(&parts.replace("5V A", "GND A"), "C"), 5.0, 0.01);
}

#[track_caller]
fn finds(parts: &str, code: &str) {
    let mut session = open(parts);
    session.run(0.2).unwrap();
    assert_eq!(codes(&session), [code], "{:?}", session.board.findings);
}

#[test]
fn an_open_input_is_found() {
    finds(
        &format!("{V5}U1 LM358: 1OUT=OUT 1IN-=OUT 1IN+=- V-=GND V+=5V\nR1 10k: OUT GND"),
        "input-open",
    );
    finds(
        &format!("{V5}U1 LM393: 1OUT=OUT 1IN-=- 1IN+=IN V-=GND V+=5V\nR1 10k: OUT 5V\nR2 10k: IN GND"),
        "input-open",
    );
    finds(&astable("NE555").replace("4=5V", "4=-"), "input-open");
    finds(&format!("{V5}U1 TL431: K=K REF=- A=GND\nR1 1k: 5V K"), "input-open");
}

#[test]
fn a_supply_that_is_too_high_or_too_low_is_found() {
    let follower =
        |chip: &str| format!("{V12}U1 {chip}: OUT=OUT VSS=GND IN+=IN IN-=OUT VDD=12V\nR1 10k: 12V IN\nR2 1k: IN GND");
    finds(&follower("MCP6001"), "supply-high");
    finds(
        &astable("NE555").replace("5V", "3V3").replace("V1 3V3", "V1 3.3V"),
        "supply-low",
    );
}

#[test]
fn inputs_beyond_the_range_are_found() {
    // 4.5 V into a follower on 5 V.
    finds(
        &format!(
            "{V5}U1 LM358: 1OUT=OUT 1IN-=FB 1IN+=IN V-=GND V+=5V\nR1 1k: 5V IN\nR2 9k: IN GND\nR3 100: FB 5V\nR4 1k: FB OUT"
        ),
        "input-range",
    );
    finds(
        &format!("{V5}U1 LM393: 1OUT=OUT 1IN-=IN 1IN+=5V V-=GND V+=5V\nR1 1k: 5V IN\nR2 9k: IN GND\nR3 10k: OUT 5V"),
        "input-range",
    );
    // One input within the range is enough.
    settled(
        &format!("{V5}U1 LM393: 1OUT=OUT 1IN-=IN 1IN+=5V V-=GND V+=5V\nR1 1k: 5V IN\nR2 1k: IN GND\nR3 10k: OUT 5V"),
        "OUT",
    );
    // Above the supply, and below ground.
    finds(
        &format!(
            "{V5}{V12}U1 MCP6001: OUT=OUT VSS=GND IN+=IN IN-=FB VDD=5V\nR1 1k: 12V IN\nR2 1k: IN GND\nR3 10k: OUT FB\nR4 10k: FB GND"
        ),
        "over-voltage",
    );
    finds(
        &format!(
            "{V5}V3 5V Symbol=Simulation_SPICE:VDC: 1=GND 2=NEG\nU1 LM358: 1OUT=OUT 1IN-=FB 1IN+=IN V-=GND V+=5V\nR1 1k: NEG IN\nR2 1k: IN GND\nR3 10k: OUT FB\nR4 10k: FB GND"
        ),
        "over-voltage",
    );
}

#[test]
fn an_overloaded_output_is_found() {
    let parts = "U1 LM358: 1OUT=OUT 1IN-=OUT 1IN+=IN V-=GND V+=5V\nR1 10k: 5V IN\nR2 10k: IN GND\nR3 68: OUT GND";
    finds(&format!("{V5}{parts}"), "over-current");
    let parts = "U1 LM393: 1OUT=OUT 1IN-=5V 1IN+=GND V-=GND V+=5V\nR3 560: OUT 5V";
    finds(&format!("{V5}{parts}"), "over-current");
    // DISCH straight at the supply.
    finds(
        &astable("NE555").replace("R1 4.7k", "R1 5").replace("4=5V", "4=GND"),
        "over-current",
    );
    finds(&format!("{V5}U1 TL431: K=K REF=K A=GND\nR1 15: 5V K"), "over-current");
    // LED of an optocoupler without enough resistance.
    finds(
        &format!("{V5}U1 PC817: 1=A 2=GND 3=GND 4=C\nR1 47: 5V A\nR2 1k: 5V C"),
        "over-current",
    );
}

#[test]
fn a_missing_pullup_is_found() {
    let parts = |rest: &str| format!("{V5}U1 LM393: 1OUT=OUT 1IN-=GND 1IN+=5V V-=GND V+=5V\n{rest}");
    finds(&parts("C1 100n: OUT GND"), "no-pullup");
    near(settled(&parts("R1 10k: OUT 5V"), "OUT"), 5.0, 1e-3);
}

#[test]
fn a_starved_tl431_is_found() {
    finds(&format!("{V5}U1 TL431: K=K REF=K A=GND\nR1 10k: 5V K"), "low-current");
}

#[test]
fn the_reverse_voltage_of_an_optocoupler_is_found() {
    finds(
        &format!("{V12}U1 PC817: 1=GND 2=K 3=GND 4=C\nR1 1k: 12V K\nR2 10k: 12V C"),
        "over-voltage",
    );
}

/// 1 / (2 R C ln 3) with equal resistors at the plus input; it starts by itself.
#[test]
fn an_amplifier_with_both_feedbacks_oscillates() {
    let parts = single("R1 10k: OUT IN\nR2 20k: 5V IN\nR3 20k: IN GND\nR4 10k: OUT FB\nC1 1u: FB GND");
    let mut session = open(&parts);
    let measured = hertz(&mut session, 5e-5, 5_000);
    let exact = 1.0 / (2.0 * 10e3 * 1e-6 * 3f64.ln());
    near(measured, exact, 0.01 * exact);
    clean(&session);
}

/// Feedback must not make the simulation crawl: solutions of the equations per simulated second.
#[test]
fn the_work_stays_small() {
    let mut session = open(&astable("NE555"));
    session.run(0.05).unwrap();
    let before = session.board.work().solves;
    session.run(0.2).unwrap();
    let timer = (session.board.work().solves - before) as f64 / 0.2;

    // A follower behind a PWM of 1 kHz through a filter, and the same without the follower.
    let filter = format!(
        "{V5}V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: VDD=3V3 GND=GND IO1=S\n\
         R1 10k: S IN\nC1 100n: IN GND\n"
    );
    let chip = "U1 MCP6001: OUT=OUT VSS=GND IN+=IN IN-=OUT VDD=5V\nR2 10k: OUT GND";
    let four = "U1 LM324: 1=A 2=A 3=IN 4=5V 5=A 6=B 7=B 8=C 9=C 10=B 11=GND 12=C 13=D 14=D\nR2 10k: D GND";
    let [follower, four, alone] = [format!("{filter}{chip}"), format!("{filter}{four}"), filter].map(|parts| {
        let mut session = scripted(&parts, &"out 1 1\nwait 500us\nout 1 0\nwait 500us\n".repeat(300));
        session.run(0.05).unwrap();
        let before = session.board.work().solves;
        session.run(0.2).unwrap();
        (session.board.work().solves - before) as f64 / 0.2
    });
    println!(
        "solves per second: 555 at 1 kHz {timer:.0}, follower {follower:.0}, four in a row {four:.0}, the filter alone {alone:.0}"
    );
    assert!(timer < 100e3, "{timer}");
    assert!(follower - alone < 50e3, "{follower} {alone}");
}

/// The LTV-817 stands only 35 V at its transistor, the PC817X 80 V.
#[test]
fn the_makers_of_an_optocoupler_differ() {
    let parts = |chip: &str| {
        format!(
            "{V5}V2 48V Symbol=Simulation_SPICE:VDC: 1=FAR 2=GND\nU1 {chip}: 1=A 2=GND 3=GND 4=C\nR1 1k: GND A\nR2 10k: FAR C"
        )
    };
    finds(&parts("LTV-817S"), "over-voltage");
    near(settled(&parts("PC817"), "C"), 48.0, 0.01);
}
