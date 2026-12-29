//! Sound from a signal to the listener, and what goes wrong on the way.

use board::parts::sound::tone;
use board::{Design, Registry, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;
use std::f64::consts::PI;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn board(text: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    let settings = BTreeMap::from([("script".to_string(), script.to_string())]);
    side.parts.insert("U9".into(), settings);
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

fn codes(session: &Session) -> Vec<&'static str> {
    session.board.findings.iter().map(|finding| finding.code).collect()
}

fn number(session: &Session, part: &str, name: &str) -> f64 {
    session.states()[part][name].as_f64().unwrap()
}

/// Going back to the start of the loop takes one of the 1000 us.
const SQUARE_1_KHZ: &str = "loopstart\nout 1 1\nwait 500us\nout 1 0\nwait 499us\nloop";

const AMPLIFIER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND
C1 470uF: 5V GND
U1 PAM8403: +OUT_L=LP PGND=GND -OUT_L=LN PVDD=5V VDD=5V INL=IL VREF=VR INR=IR GND=GND SHDN=5V MUTE=5V +OUT_R=RP -OUT_R=RN
C2 1uF: VR GND
C3 1uF: FL IL
C4 1uF: GND IR
R1 4.7k: P1 FL
R2 270: FL GND
C5 47nF: FL GND
V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U9 script: 3V3=3V3 GND=GND IO1=P1
";

/// A 1 kHz square wave through divider, filter, coupling capacitor and
/// amplifier. The strength of the fundamental follows from the circuit alone.
#[test]
fn amplifier_and_speaker() {
    let text = format!("{AMPLIFIER}LS1 Speaker Symbol=Device:Speaker Sim.Params=ohm=8,f0=100: 1=LP 2=LN");
    let mut session = board(&text, SQUARE_1_KHZ);
    session.run(0.5).unwrap();
    let (rate, first, all) = session.sound("LS1", 0).unwrap();
    assert_eq!((rate, first, all.len()), (48_000, 0, 24_000));
    let late = &all[all.len() - 9600..];
    let fundamental = tone(late, 48_000.0, 1000.0);
    // Square wave 0 to 3.3 V: 2/pi of 3.3 V at the fundamental, divided by about
    // 18.4 into 270 ohm parallel to 47 nF and 18 k, 8 ohm behind 2 x 0.16.
    let parallel = 1.0 / (1.0 / 4700.0 + 1.0 / 270.0 + 1.0 / 18e3);
    let filter = (1.0 + (2.0 * PI * 1000.0 * parallel * 47e-9).powi(2)).sqrt();
    let input = 2.0 / PI * 3.3 * parallel / 4700.0 / filter;
    let load = f64::hypot(8.32, 2.0 * PI * 1000.0 * 60e-6);
    let expected = input * 15.8 / load * 8f64.sqrt() * 20e-6 * 10f64.powf(85.0 / 20.0);
    assert!((fundamental / expected - 1.0).abs() < 0.03, "{fundamental} {expected}");
    let third = tone(late, 48_000.0, 3000.0);
    assert!((third / fundamental - 1.0 / 3.0).abs() < 0.03, "{third} {fundamental}");
    assert!((number(&session, "LS1", "hz") - 1000.0).abs() < 1.0);
    // What the speaker and the 16 mA of the chip take comes from the supply.
    let watts = number(&session, "LS1", "watts") * 8.32 / 8.0;
    let amps = 16e-3 + watts / 5.0 / 0.97;
    let mean = number(&session, "U1", "amps");
    assert!((mean / amps - 1.0).abs() < 0.1, "{mean} A, expected {amps}");
    // Both ends rest at half the supply.
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    // Only what is new.
    session.run(0.01).unwrap();
    let (_, first, new) = session.sound("LS1", 24_000).unwrap();
    assert_eq!((first, new.len()), (24_000, 480));
}

/// Strength of one frequency, by Goertzel's recurrence: amplitude of that sine.
fn goertzel(samples: &[f32], rate: f64, hertz: f64) -> f64 {
    let turn = 2.0 * (2.0 * PI * hertz / rate).cos();
    let (mut last, mut before) = (0.0, 0.0);
    for &sample in samples {
        (last, before) = (sample as f64 + turn * last - before, last);
    }
    2.0 * (last * last + before * before - turn * last * before).sqrt() / samples.len() as f64
}

/// Two square waves, 400 and 1000 Hz, added by two equal resistors: a chord.
/// Both are in the samples a player takes piece by piece.
#[test]
fn a_chord_arrives_in_the_samples() {
    let mut script = String::from("loopstart\n");
    // All 5000 us both are where they began.
    let edges: Vec<u32> = (0..=5000).filter(|t| t % 500 == 0 || t % 1250 == 0).collect();
    for pair in edges.windows(2) {
        let [from, to] = [pair[0], pair[1]];
        let wait = to - from - u32::from(to == 5000);
        let (low, high) = (u32::from(from / 1250 % 2 == 0), u32::from(from / 500 % 2 == 0));
        script += &format!("out 1 {low}\nout 2 {high}\nwait {wait}us\n");
    }
    script += "loop";
    let text = format!(
        "{}R5 4.7k: P2 FL\nLS1 Speaker Symbol=Device:Speaker Sim.Params=ohm=8,f0=100: 1=LP 2=LN",
        AMPLIFIER.replace("IO1=P1", "IO1=P1 IO2=P2")
    );
    let mut session = board(&text, &script);
    let mut heard = Vec::new();
    for _ in 0..50 {
        session.run(0.01).unwrap();
        let (rate, first, piece) = session.sound("LS1", heard.len() as u64).unwrap();
        assert_eq!((rate, first, piece.len()), (48_000, heard.len() as u64, 480));
        heard.extend(piece);
    }
    let late = &heard[heard.len() - 9600..];
    let [low, high, between] = [400.0, 1000.0, 700.0].map(|hertz| goertzel(late, 48_000.0, hertz));
    assert!((low / high - 1.0).abs() < 0.08, "{low} {high}");
    assert!(low > 0.02 && between < low / 50.0, "{low} {between}");
}

/// Samples that nobody takes do not pile up: the last four seconds stay.
#[test]
fn samples_nobody_takes_do_not_pile_up() {
    let mut session = board("LS1 Speaker Symbol=Device:Speaker: 1=A 2=GND", "");
    session.run(6.0).unwrap();
    let (_, first, all) = session.sound("LS1", 0).unwrap();
    assert_eq!((first, all.len()), (96_000, 192_000));
}

/// One wire of the speaker on ground: direct current through the coil. And a
/// piece of wire instead of a speaker.
#[test]
fn speaker_must_float() {
    let text = format!("{AMPLIFIER}LS1 Speaker Symbol=Device:Speaker Sim.Params=ohm=8,w=5: 1=LP 2=GND");
    let mut session = board(&text, SQUARE_1_KHZ);
    session.run(0.3).unwrap();
    assert!(codes(&session).contains(&"speaker-not-bridged"));
    let text = format!("{AMPLIFIER}R9 0.1: LP LN\nLS1 Speaker Symbol=Device:Speaker: 1=LP 2=LN");
    let mut session = board(&text, SQUARE_1_KHZ);
    session.run(0.3).unwrap();
    assert!(codes(&session).contains(&"amplifier-short"), "{:?}", codes(&session));
}

/// 3.3 V at 8 ohm are 1.4 W, too much for a speaker of 0.5 W and fine for one of 2 W.
#[test]
fn a_speaker_has_a_power_rating() {
    let run = |watts: &str| {
        let text = format!(
            "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=A 2=GND\nLS1 8R Symbol=Device:Speaker Sim.Params=w={watts}: 1=A 2=GND"
        );
        let mut session = board(&text, "");
        session.run(1.0).unwrap();
        assert!((number(&session, "LS1", "watts") - 3.3 * 3.3 / 8.0).abs() < 0.03);
        codes(&session)
    };
    assert_eq!(run("0.5"), ["over-power"]);
    assert!(run("2").is_empty());
}

/// The magnetic buzzer of the console at 2.3 kHz, and silence afterwards.
#[test]
fn a_buzzer_tells_its_tone() {
    let pin = "V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: 3V3=3V3 GND=GND IO1=P1\n";
    let tone = "out 1 1\nwait 200us\nout 1 0\nwait 234.78us\n".repeat(100) + "wait 1s";
    for kind in ["magnetic", "piezo"] {
        let text = format!("{pin}BZ1 Buzzer Symbol=Device:Buzzer Sim.Params=type={kind}: 1=P1 2=GND");
        let mut session = board(&text, &tone);
        session.run(0.03).unwrap();
        assert!(
            (number(&session, "BZ1", "hz") - 2300.0).abs() < 1.0,
            "{}",
            session.states()
        );
        session.run(0.2).unwrap();
        assert_eq!(number(&session, "BZ1", "hz"), 0.0);
        // The other leg in the air: edges, but no sound.
        let mut session = board(&text.replace(": 1=P1 2=GND", ": 1=P1 2=AIR"), &tone);
        session.run(0.03).unwrap();
        assert_eq!(number(&session, "BZ1", "hz"), 0.0, "{}", session.states());
    }
}

/// Beeps of 30 ms with pauses of 30 ms stay apart, and a pause is no tone of 33 Hz.
#[test]
fn beeps_do_not_run_into_each_other() {
    let text = "V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: 3V3=3V3 GND=GND IO1=P1\n\
                BZ1 Buzzer Symbol=Device:Buzzer: 1=P1 2=GND";
    let beep = "out 1 1\nwait 250us\nout 1 0\nwait 250us\n".repeat(60) + "wait 30ms\n";
    let mut session = board(text, &beep.repeat(3));
    for _ in 0..3 {
        let mut heard = Vec::new();
        for _ in 0..12 {
            session.run(0.005).unwrap();
            heard.push(number(&session, "BZ1", "hz").round());
        }
        assert!(heard[1..5].iter().all(|&hertz| hertz == 2000.0), "{heard:?}");
        assert!(heard[8..].iter().all(|&hertz| hertz == 0.0), "{heard:?}");
        assert!(heard.iter().all(|&hertz| hertz == 0.0 || hertz == 2000.0), "{heard:?}");
    }
}

/// LM1117T from a sagging 4.2 V: 1.1 to 1.2 V are not there. From 5 V all is
/// well, and what it gives comes from its input.
#[test]
fn regulator_without_headroom() {
    let run = |volts: &str| {
        let text = format!(
            "V1 {volts} Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\nU1 LM1117T-3.3: GND=GND VO=OUT VI=IN\n\
             C1 10uF: OUT GND\nR1 10: OUT GND"
        );
        let mut session = board(&text, "");
        session.run(0.1).unwrap();
        let output = session.board.net_volts("OUT").unwrap();
        assert!((number(&session, "V1", "amps") - output / 10.0 - 5e-3).abs() < 5e-3);
        (output, codes(&session))
    };
    let (output, codes) = run("4.2V");
    // 0.31 A: 1.09 V fixed and 0.14 ohm.
    assert!((output - 3.09).abs() < 0.05, "{output}");
    assert_eq!(codes, ["no-headroom"]);
    let (output, codes) = run("5V");
    assert!((output - 3.3).abs() < 0.01 && codes.is_empty(), "{output} {codes:?}");
}

/// The amplifier module with its knob as one part, as the music kit has it.
#[test]
fn the_amplifier_module_as_one_part() {
    let text = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                U9 script: 3V3=3V3 GND=GND IO1=P1\nR1 47k: P1 IN\nR2 4.7k: IN GND\n\
                PAM1 PAM8403-Module: 3=SP+ 4=SP- 6=GND 7=5V 9=IN 10=GND\nLS1 8R Symbol=Device:Speaker: 1=SP+ 2=SP-";
    let mut session = board(text, SQUARE_1_KHZ);
    session.run(0.3).unwrap();
    assert!((number(&session, "LS1", "hz") - 1000.0).abs() < 1.0);
    let loud = number(&session, "LS1", "watts");
    session
        .command(&json!({"part": "PAM1.KNOBL", "do": "turn", "value": 0.05}))
        .unwrap();
    session.run(0.5).unwrap();
    assert!(number(&session, "LS1", "watts") < loud / 20.0, "{loud}");
}
