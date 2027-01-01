//! Motors and motor drivers, with real loads.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// A board with a scripted controller U1 if there is a script.
fn board(text: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    if !script.is_empty() {
        side.parts
            .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    }
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

fn after(text: &str, script: &str, seconds: f64) -> Session {
    let mut session = board(text, script);
    session.run(seconds).unwrap();
    session
}

fn number(session: &Session, part: &str, key: &str) -> f64 {
    session.states()[part][key].as_f64().unwrap()
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let mut codes: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code != "console")
        .map(|finding| finding.code)
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

/// A switch from 6 V to the motor, and a diode that carries its current when the switch opens.
const MOTOR: &str = "V1 6V Symbol=Simulation_SPICE:VDC: 1=6V 2=GND\n\
    SW1 button Symbol=Switch:SW_Push: 1=6V 2=M\n\
    D1 1N4007 Symbol=Diode:1N4007: K=M A=GND\n\
    M1 motor Symbol=Motor:Motor_DC: M GND";

#[test]
fn a_dc_motor_has_its_stall_current_idle_speed_and_run_down() {
    let mut session = board(MOTOR, "");
    act(&mut session, "M1", "block", json!(true));
    act(&mut session, "SW1", "press", Value::Null);
    session.run(0.1).unwrap();
    // 6 V through 5 ohm.
    let stall = number(&session, "M1", "amps");
    assert!((stall - 1.2).abs() < 0.05, "{stall}");
    act(&mut session, "M1", "block", json!(false));
    session.run(2.0).unwrap();
    let (rpm, idle) = (number(&session, "M1", "rpm"), number(&session, "M1", "amps"));
    assert!((rpm - 9000.0).abs() < 200.0, "{rpm}");
    assert!((idle - 0.07).abs() < 0.01, "{idle}");
    // Only friction stops it: inertia times speed over friction torque is 2.2 s.
    act(&mut session, "SW1", "release", Value::Null);
    session.run(1.0).unwrap();
    let half = number(&session, "M1", "rpm");
    assert!((half - rpm * 0.55).abs() < 500.0, "{half}");
    session.run(1.5).unwrap();
    assert_eq!(number(&session, "M1", "rpm"), 0.0);
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
}

#[test]
fn a_dc_motor_on_pulses_turns_more_slowly() {
    // Half of the time on; the diode carries the current in between.
    let text = "V1 6V Symbol=Simulation_SPICE:VDC: 1=6V 2=GND\n\
        U1 script: VDD=6V GND=GND IO2=G\n\
        Q1 IRLZ44N: G=G D=M S=GND\n\
        D1 1N5819 Symbol=Diode:1N5819: K=6V A=M\n\
        M1 motor Symbol=Motor:Motor_DC: 6V M";
    let session = after(text, "loopstart\nout 2 1\nwait 25us\nout 2 0\nwait 25us\nloop", 1.5);
    let rpm = number(&session, "M1", "rpm");
    // The diode takes some 0.3 V in the off time: (6 - 0.3) / 2 V of 6 V.
    assert!((3600.0..4800.0).contains(&rpm), "{rpm}");
}

/// A DRV8833 with a motor on bridge A: IN1 on pad 2, IN2 on pad 3, nSLEEP on pad 4.
fn drv(extra: &str, sense: &str) -> String {
    format!(
        "V1 6V Symbol=Simulation_SPICE:VDC: 1=VM 2=GND\n\
         V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=SLP\n\
         U2 DRV8833: VM=VM GND=GND nSLEEP=SLP AIN1=I1 AIN2=I2 BIN1=GND BIN2=GND AOUT1=O1 AOUT2=O2 BOUT1=- BOUT2=- AISEN={sense} BISEN=GND nFAULT=F\n\
         R9 10k: 3V3 F\n{extra}"
    )
}

const M: &str = "M1 motor Symbol=Motor:Motor_DC: O1 O2";

#[test]
fn drv8833_drives_both_ways_coasts_and_brakes() {
    for (one, two, sign) in [(1, 0, 1.0), (0, 1, -1.0)] {
        let script = format!("out 4 1\nout 2 {one}\nout 3 {two}");
        let session = after(&drv(M, "GND"), &script, 1.5);
        let rpm = number(&session, "M1", "rpm");
        // 6 V less 70 mA through 0.36 ohm.
        assert!((rpm - 8950.0 * sign).abs() < 250.0, "{rpm}");
        assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    }
    // After 1 s forward: coasting keeps most of the speed for 0.2 s, braking does not.
    let run = |then: &str| {
        let script = format!("out 4 1\nout 2 1\nout 3 0\nwait 1s\n{then}");
        number(&after(&drv(M, "GND"), &script, 1.3), "M1", "rpm")
    };
    let coast = run("out 2 0");
    assert!((coast - 8950.0 * 0.86).abs() < 500.0, "{coast}");
    let brake = run("out 3 1");
    assert!(brake < 0.2 * coast, "{brake}");
}

#[test]
fn drv8833_pulses_in_fast_and_slow_decay() {
    let run = |script: &str| {
        let session = after(&drv(M, "GND"), script, 1.5);
        for net in ["O1", "O2"] {
            assert!(
                (-1.2..7.2).contains(&volts(&session, net)),
                "{net}: {}",
                volts(&session, net)
            );
        }
        assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
        number(&session, "M1", "rpm")
    };
    // Slow decay: brake between the pulses, so the speed follows the duty cycle.
    let slow = run("out 4 1\nout 2 1\nloopstart\nout 3 0\nwait 250us\nout 3 1\nwait 250us\nloop");
    assert!((3900.0..4900.0).contains(&slow), "{slow}");
    // Fast decay: the current goes back into the supply between the pulses and ends, so the
    // lightly loaded motor turns faster. At 2 kHz: at 20 kHz this winding would not reach the
    // current that overcomes its friction.
    let fast = run("out 4 1\nout 3 0\nloopstart\nout 2 1\nwait 250us\nout 2 0\nwait 250us\nloop");
    assert!(fast > slow && fast < 8950.0, "{fast} {slow}");
}

#[test]
fn drv8833_sleeps_and_says_so_when_nsleep_is_open() {
    let session = after(&drv(M, "GND"), "out 4 0\nout 2 1\nout 3 0", 0.2);
    assert_eq!(number(&session, "M1", "rpm"), 0.0);
    assert_eq!(session.states()["U2"]["on"], false);
    let open = drv(M, "GND").replace("nSLEEP=SLP", "nSLEEP=-");
    let session = after(&open, "out 2 1\nout 3 0", 0.2);
    assert_eq!(codes(&session), ["input-open"], "{:#?}", session.board.findings);
}

#[test]
fn drv8833_switches_off_into_a_short_and_tries_again() {
    let mut session = board(&drv("R1 0.05: O1 O2", "GND"), "out 4 1\nout 3 0\nwait 10ms\nout 2 1");
    session.run(0.05).unwrap();
    assert!(
        codes(&session).contains(&"over-current"),
        "{:#?}",
        session.board.findings
    );
    assert_eq!(session.states()["U2"]["on"], false);
    assert!(volts(&session, "F") < 0.2, "{}", volts(&session, "F"));
}

#[test]
fn drv8833_holds_the_current_of_its_sense_resistor() {
    // 0.2 V across 0.4 ohm: 0.5 A, less than the 1.1 A of the blocked motor.
    let mut session = board(&drv(&format!("R2 0.4: S GND\n{M}"), "S"), "out 4 1\nout 2 1\nout 3 0");
    act(&mut session, "M1", "block", json!(true));
    session.run(0.1).unwrap();
    let amps = number(&session, "M1", "amps");
    assert!((amps - 0.5).abs() < 0.05, "{amps}");
    assert_eq!(session.states()["U2"]["limiting"], true);
    // Free again, it needs less than that and runs at full speed.
    act(&mut session, "M1", "block", json!(false));
    session.run(1.5).unwrap();
    assert!(
        number(&session, "M1", "rpm") > 8000.0,
        "{}",
        number(&session, "M1", "rpm")
    );
    assert_eq!(session.states()["U2"]["limiting"], false);
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
}

/// A TB6612FNG: IN1 pad 2, IN2 pad 3, PWMA pad 4, STBY pad 5.
fn tb(logic: &str, load: &str) -> String {
    format!(
        "V1 9V Symbol=Simulation_SPICE:VDC: 1=VM 2=GND\n\
         V2 {logic} Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=P IO5=SB\n\
         U2 TB6612FNG: VM1=VM VM2=VM VM3=VM VCC=3V3 GND=GND STBY=SB AIN1=I1 AIN2=I2 PWMA=P BIN1=GND BIN2=GND PWMB=GND AO1=O1 AO2=O2 BO1=- BO2=-\n{load}"
    )
}

#[test]
fn tb6612_follows_its_table() {
    let outputs = |one: u8, two: u8, pwm: u8, standby: u8| {
        let script = format!("out 2 {one}\nout 3 {two}\nout 4 {pwm}\nout 5 {standby}");
        // 1 kohm from each output to half of the motor supply shows what drives it.
        let load = "R1 1k: O1 H\nR2 1k: O2 H\nR3 1k: VM H\nR4 1k: H GND";
        let session = after(&tb("3.3V", load), &script, 0.02);
        ["O1", "O2"].map(|net| match volts(&session, net) {
            v if v > 8.0 => 'H',
            v if v < 1.0 => 'L',
            _ => 'Z',
        })
    };
    assert_eq!(outputs(1, 1, 0, 1), ['L', 'L']);
    assert_eq!(outputs(0, 1, 1, 1), ['L', 'H']);
    assert_eq!(outputs(0, 1, 0, 1), ['L', 'L']);
    assert_eq!(outputs(1, 0, 1, 1), ['H', 'L']);
    assert_eq!(outputs(1, 0, 0, 1), ['L', 'L']);
    assert_eq!(outputs(0, 0, 1, 1), ['Z', 'Z']);
    assert_eq!(outputs(1, 0, 1, 0), ['Z', 'Z']);
}

#[test]
fn tb6612_drives_a_motor_and_checks_its_supplies() {
    let script = "out 5 1\nout 2 1\nout 3 0\nloopstart\nout 4 1\nwait 25us\nout 4 0\nwait 25us\nloop";
    let session = after(&tb("3.3V", M), script, 1.5);
    let rpm = number(&session, "M1", "rpm");
    // Half of 9 V, with the motor braked in between.
    assert!((6000.0..7200.0).contains(&rpm), "{rpm}");
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    // 9 V on VCC is too much.
    let session = after(&tb("9V", M), "out 5 0", 0.1);
    assert!(
        codes(&session).contains(&"supply-high"),
        "{:#?}",
        session.board.findings
    );
    let open = tb("3.3V", M).replace("STBY=SB", "STBY=-");
    let session = after(&open, "out 4 1", 0.1);
    assert_eq!(codes(&session), ["input-open"], "{:#?}", session.board.findings);
}

/// The lowest and highest voltage of the nets in the half millisecond from `from` seconds on,
/// looked at every 2 us: what an opened winding does.
fn swing(session: &mut Session, nets: &[&str], from: f64) -> (f64, f64) {
    session.run(from).unwrap();
    let (mut low, mut high) = (f64::MAX, f64::MIN);
    for _ in 0..250 {
        session.run(2e-6).unwrap();
        for net in nets {
            low = low.min(volts(session, net));
            high = high.max(volts(session, net));
        }
    }
    (low, high)
}

#[test]
fn drv8833_and_tb6612_keep_an_opened_winding_within_a_diode_of_the_rails() {
    // Forward into a blocked motor, then both switches open with 1 A flowing.
    let mut session = board(&drv(M, "GND"), "out 4 1\nout 3 0\nout 2 1\nwait 10ms\nout 2 0");
    act(&mut session, "M1", "block", json!(true));
    let (low, high) = swing(&mut session, &["O1", "O2"], 0.0099);
    assert!(low > -1.3 && high < 7.3, "{low} {high}");
    let mut session = board(&tb("3.3V", M), "out 5 1\nout 3 0\nout 4 1\nout 2 1\nwait 10ms\nout 2 0");
    act(&mut session, "M1", "block", json!(true));
    let (low, high) = swing(&mut session, &["O1", "O2"], 0.0099);
    assert!(low > -1.3 && high < 10.3, "{low} {high}");
}

/// An L298N alone: IN1 on pad 2, IN2 on pad 3, ENA on pad 4.
fn l298(diodes: bool) -> String {
    let mut text = "V1 12V Symbol=Simulation_SPICE:VDC: 1=VS 2=GND\n\
         V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         V3 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=EN\n\
         U2 L298N: VS=VS VSS=5V GND=GND IN1=I1 IN2=I2 ENA=EN IN3=GND IN4=GND ENB=GND SENSEA=GND SENSEB=GND OUT1=O1 OUT2=O2 OUT3=- OUT4=-\n\
         M1 motor Symbol=Motor:Motor_DC: O1 O2"
        .to_string();
    if diodes {
        text += "\nD1 1N5819 Symbol=Diode:1N5819: K=VS A=O1\nD2 1N5819 Symbol=Diode:1N5819: K=VS A=O2\n\
                 D3 1N5819 Symbol=Diode:1N5819: K=O1 A=GND\nD4 1N5819 Symbol=Diode:1N5819: K=O2 A=GND";
    }
    text
}

#[test]
fn l298n_loses_voltage_at_its_switches() {
    let mut session = after(&l298(true), "out 4 1\nout 2 1\nout 3 0", 0.5);
    let (one, two) = (volts(&session, "O1"), volts(&session, "O2"));
    // Little current: about 0.6 V at each switch.
    assert!((11.0..11.6).contains(&one) && (0.4..0.9).contains(&two), "{one} {two}");
    assert!(number(&session, "M1", "rpm") > 15_000.0);
    act(&mut session, "M1", "block", json!(true));
    session.run(0.05).unwrap();
    // 12 V less some 3.3 V, into 5 ohm.
    let amps = number(&session, "M1", "amps");
    assert!((1.6..1.85).contains(&amps), "{amps}");
    assert!(volts(&session, "O1") - volts(&session, "O2") < 9.0);
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
}

#[test]
fn l298n_needs_diodes_around_it() {
    let script = "out 4 1\nout 3 0\nout 2 1\nwait 10ms\nout 4 0";
    let mut session = board(&l298(true), script);
    act(&mut session, "M1", "block", json!(true));
    let (low, high) = swing(&mut session, &["O1", "O2"], 0.0099);
    assert!(low > -1.3 && high < 13.3, "{low} {high}");
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    let mut session = board(&l298(false), script);
    act(&mut session, "M1", "block", json!(true));
    session.run(0.02).unwrap();
    assert_eq!(codes(&session), ["no-flyback"], "{:#?}", session.board.findings);
    let open = l298(true).replace("ENA=EN ", "ENA=- ");
    let session = after(&open, "out 2 1", 0.1);
    assert_eq!(codes(&session), ["input-open"], "{:#?}", session.board.findings);
}

#[test]
fn l298n_module_makes_its_own_5_volts() {
    let text = "V1 12V Symbol=Simulation_SPICE:VDC: 1=VS 2=GND\n\
        V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
        U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2\n\
        A1 L298N-Module: 12V=VS GND=GND 5V=OUT5 IN1=I1 IN2=I2 OUT1=O1 OUT2=O2\n\
        M1 motor Symbol=Motor:Motor_DC: O1 O2";
    // Nothing is wired to ENA: its jumper holds it high.
    let mut session = after(text, "out 2 0\nout 3 1", 0.5);
    assert!(
        (volts(&session, "OUT5") - 5.0).abs() < 0.1,
        "{}",
        volts(&session, "OUT5")
    );
    assert!(
        number(&session, "M1", "rpm") < -15_000.0,
        "{}",
        number(&session, "M1", "rpm")
    );
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    let (low, high) = swing(&mut session, &["O1", "O2"], 0.0);
    assert!(low > -1.3 && high < 13.3, "{low} {high}");
}

/// Four windings of 50 ohm from 5 V to a ULN2003A, as in a small unipolar stepper.
fn uln(common: &str) -> String {
    let mut text = format!(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=I3 IO5=I4\n\
         U2 ULN2003A: I1=I1 I2=I2 I3=I3 I4=I4 I5=- I6=- I7=- GND=GND COM={common} O1=O1 O2=O2 O3=O3 O4=O4 O5=- O6=- O7=-"
    );
    for coil in 1..=4 {
        text += &format!("\nL{coil} 30m: 5V A{coil}\nR{coil} 50: A{coil} O{coil}");
    }
    text
}

#[test]
fn uln2003a_sinks_the_windings_and_clamps_them_to_com() {
    let script = "out 2 1\nout 3 0\nout 4 0\nout 5 0\nwait 10ms\nout 2 0\nout 3 1";
    let mut session = after(&uln("5V"), script, 0.009);
    let low = volts(&session, "O1");
    // About 0.9 V of the Darlington at 80 mA.
    assert!((0.75..1.0).contains(&low), "{low}");
    assert!((volts(&session, "O2") - 5.0).abs() < 0.1);
    assert_eq!(session.states()["U2"]["outputs"][0], true);
    let amps = session.states()["U2"]["amps"][0].as_f64().unwrap();
    assert!((amps - 0.082).abs() < 0.004, "{amps}");
    let (low, high) = swing(&mut session, &["O1", "O2"], 0.0009);
    assert!(low > -1.0 && high < 7.0, "{low} {high}");
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    let session = after(&uln("-"), script, 0.02);
    assert_eq!(codes(&session), ["no-flyback"], "{:#?}", session.board.findings);
}

#[test]
fn uln2003a_output_over_its_500_ma() {
    let text = "V1 12V Symbol=Simulation_SPICE:VDC: 1=12V 2=GND\n\
        V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
        U2 ULN2003A: I1=5V GND=GND COM=12V O1=O1\n\
        R1 15: 12V O1";
    let session = after(text, "", 0.1);
    assert_eq!(codes(&session), ["over-current"], "{:#?}", session.board.findings);
}

/// The flat case has twenty pins in another order: the numbers alone have to fit.
#[test]
fn l298p_has_the_pins_of_its_own_case() {
    let text = "V1 12V Symbol=Simulation_SPICE:VDC: 1=VS 2=GND\n\
        V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
        U2 L298P: 1=GND 2=GND 3=- 4=O1 5=O2 6=VS 7=5V 8=5V 9=GND 10=GND 11=GND 12=5V 13=GND 14=GND 15=GND 16=- 17=- 18=- 19=GND 20=GND\n\
        R1 100: O1 O2";
    let session = after(text, "", 0.01);
    let across = volts(&session, "O1") - volts(&session, "O2");
    assert!((9.5..11.5).contains(&across), "{across}");
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
}

/// The square case is numbered differently from the long one, so its names count.
#[test]
fn drv8833_in_the_square_case_goes_by_its_names() {
    let board = drv("R1 100: O1 O2", "GND").replace("DRV8833:", "DRV8833RTY:");
    let session = after(&board, "out 4 1\nout 2 1\nout 3 0", 0.01);
    let across = volts(&session, "O1") - volts(&session, "O2");
    assert!((5.8..6.0).contains(&across), "{across}");
}

/// The 12 pin plug-in module by its pin numbers: no sense pins, VCP or VINT.
fn module(value: &str, sleep: &str) -> String {
    format!(
        "V1 6V Symbol=Simulation_SPICE:VDC: 1=VM 2=GND\n\
         V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2\n\
         U3 {value}: 1={sleep} 2=O1 3=O2 4=- 5=- 6=- 7=I1 8=I2 9=VM 10=GND 11=GND 12=GND\n\
         {M}"
    )
}

#[test]
fn drv8833_module_drives_both_ways_and_sleeps_with_nsleep_open() {
    for (one, two, sign) in [(1, 0, 1.0), (0, 1, -1.0)] {
        let script = format!("out 2 {one}\nout 3 {two}");
        let session = after(&module("DRV8833-Module", "3V3"), &script, 1.5);
        let rpm = number(&session, "M1", "rpm");
        assert!((rpm - 8950.0 * sign).abs() < 250.0, "{rpm}");
        assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
    }
    let session = after(&module("DRV8833-Module", "-"), "out 2 1\nout 3 0", 0.2);
    assert_eq!(number(&session, "M1", "rpm"), 0.0);
    assert_eq!(codes(&session), ["input-open"], "{:#?}", session.board.findings);
}

/// A part with no value, chosen by kind in the project, whose module pulls nSLEEP up.
#[test]
fn drv8833_module_by_kind_with_a_sleep_pull_up() {
    let mut side = Sidecar::default();
    side.parts.insert(
        "U1".into(),
        BTreeMap::from([("script".into(), "out 2 1\nout 3 0".into())]),
    );
    side.parts.insert(
        "U3".into(),
        BTreeMap::from([
            ("kind".into(), "drv8833".into()),
            ("module".into(), "1".into()),
            ("sleeppull".into(), "47k".into()),
            ("pins.1".into(), "nSLEEP".into()),
            ("pins.2".into(), "AOUT1".into()),
            ("pins.3".into(), "AOUT2".into()),
            ("pins.4".into(), "BOUT1".into()),
            ("pins.5".into(), "BOUT2".into()),
            ("pins.6".into(), "nFAULT".into()),
            ("pins.7".into(), "AIN1".into()),
            ("pins.8".into(), "AIN2".into()),
            ("pins.9".into(), "VM".into()),
            ("pins.10".into(), "GND".into()),
            ("pins.11".into(), "BIN1".into()),
            ("pins.12".into(), "BIN2".into()),
        ]),
    );
    let registry: Registry<'static> = &no_chips;
    let design = Design::from_text(&module("~", "-")).unwrap();
    let mut session = Session::new(design, &side, registry).unwrap();
    session.run(1.5).unwrap();
    let rpm = number(&session, "M1", "rpm");
    assert!((rpm - 8950.0).abs() < 250.0, "{rpm}");
    assert!(codes(&session).is_empty(), "{:#?}", session.board.findings);
}
