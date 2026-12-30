//! INMP441 at its pins: the bits on the wire, two microphones on one, its modes and currents.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;
use std::f64::consts::TAU;

const POWER: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     R1 100k: SD GND\n\
                     U9 script: 3V3=3V3 GND=GND IO1=SCK IO3=WS IO4=EN\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn microphone(id: &str, side: &str) -> String {
    format!("{id} INMP441 Sim.Params=spl=94: SCK=SCK SD=SD WS=WS L/R={side} CHIPEN=3V3 VDD=3V3 GND=GND\n")
}

fn session(parts: &str, scripts: &[(&str, &str)]) -> Session {
    let mut side = Sidecar::default();
    for (part, script) in scripts {
        let script = BTreeMap::from([("script".to_string(), script.to_string())]);
        side.parts.insert(part.to_string(), script);
    }
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

/// U8 only listens; it also takes the wires for serial lines, which is no fault of the board.
fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    let own = findings.filter(|finding| finding.part.as_deref() != Some("U8"));
    own.map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect()
}

/// Stereo frames without end: `bits` clocks of 320 ns in each half of WS, which changes 10 ns
/// after a falling clock. The loop itself takes a microsecond, once in 50 frames.
fn frames(bits: u32) -> String {
    let mut frame = String::new();
    for select in 0..2 {
        frame += &format!("out 3 {select}\nwait 140ns\nout 1 1\nwait 150ns\nout 1 0\n");
        frame += &"wait 150ns\nout 1 1\nwait 150ns\nout 1 0\n".repeat(bits as usize - 1);
    }
    format!("out 1 0\nout 3 1\nloopstart\n{}loop\n", frame.repeat(50))
}

/// One bit of a word for every clock, read while SCK is high, after so many frames.
fn listen(from: f64) -> String {
    let mut script = format!("in 1\nin 2\nin 3\nwait {from}ms\nuntil 3 1\nuntil 3 0\n");
    for clock in 0..64 {
        // Nobody drives after the 24 bits: a pull-up shows it.
        if clock % 32 == 25 {
            script += "in 2 up\n";
        }
        if clock % 32 == 31 {
            script += "in 2\n";
        }
        script += "until 1 1\nread 2\nuntil 1 0\n";
    }
    script
}

fn word(bits: &[bool]) -> i32 {
    let raw = bits[1..25].iter().fold(0u32, |word, &bit| word << 1 | bit as u32);
    (raw << 8) as i32 >> 8
}

#[test]
fn two_microphones_share_the_wire_and_send_the_sine() {
    let parts = format!(
        "{}{}U8 script: 3V3=3V3 GND=GND IO1=SCK IO2=SD IO3=WS\n",
        microphone("U1", "GND"),
        microphone("U2", "3V3")
    );
    // The scripts begin after 1 ms, and 2^18 clocks of 320 ns take 83.9 ms. After that, close to
    // a peak of the sine.
    let mut session = session(&parts, &[("U9", &frames(32)), ("U8", &listen(85.74))]);
    session.run(0.0869).unwrap();
    let lines: Vec<_> = (session.board.console.iter())
        .filter(|line| line.part == "U8" && line.text.starts_with("2="))
        .collect();
    let bits: Vec<bool> = (lines.iter())
        .map(|line| match line.text.trim_end() {
            "2=0" => false,
            "2=1" => true,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(bits.len(), 64);
    // Data sheet: -26 dBFS at 94 dB SPL, a peak of 420426.
    let wanted = |t: f64| 420_426.0 * (TAU * 1000.0 * t).sin();
    // WS fell half a clock before the first bit was read.
    let begin = lines[0].t as f64 * 1e-12 - 160e-9;
    for half in bits.as_chunks::<32>().0 {
        assert!(!half[0], "the first clock is the delay of I2S: the wire is still low");
        let value = word(half) as f64;
        assert!(value < -300_000.0, "{value}");
        assert!((value - wanted(begin)).abs() < 200.0, "{value} {}", wanted(begin));
        assert!(half[26..31].iter().all(|&bit| bit), "nobody drives after 24 bits");
    }
    assert_eq!(word(&bits[..32]), word(&bits[32..]), "both hear the same");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn half_frames_of_16_clocks_are_reported() {
    let mut session = session(&microphone("U1", "GND"), &[("U9", &frames(16))]);
    session.run(0.087).unwrap();
    assert_eq!(codes(&session), ["i2s-format"]);
}

#[test]
fn either_channel_is_legal_but_one_that_never_comes_is_reported() {
    for side in ["GND", "3V3"] {
        let mut session = session(&microphone("U1", side), &[("U9", &frames(32))]);
        session.run(0.002).unwrap();
        assert!(codes(&session).is_empty(), "{side}: {:?}", session.board.findings);
    }
    let stuck = format!("out 3 0\n{}", "out 1 1\nwait 150ns\nout 1 0\nwait 150ns\n".repeat(200));
    let mut stuck_session = session(&microphone("U1", "3V3"), &[("U9", &stuck)]);
    stuck_session.run(0.0015).unwrap();
    assert_eq!(codes(&stuck_session), ["wrong-channel"]);
    let mut open = session(&microphone("U1", "L"), &[("U9", &frames(32))]);
    open.run(0.0015).unwrap();
    assert_eq!(codes(&open), ["lr-open"]);
}

/// Mode and supply current.
fn draw(script: &str) -> (String, f64) {
    let parts = microphone("U1", "GND").replace("CHIPEN=3V3", "CHIPEN=EN");
    let mut session = session(&parts, &[("U9", script)]);
    session.run(0.005).unwrap();
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    let state = &session.states()["U1"];
    (state["mode"].as_str().unwrap().into(), state["amps"].as_f64().unwrap())
}

#[test]
fn current_follows_chipen_and_the_clock() {
    // Data sheet, at 3.3 V: 2.2 mA, 4.5 uA switched off, 0.8 mA in standby.
    let (mode, amps) = draw(&format!("out 4 1\n{}", frames(32)));
    assert_eq!(mode, "starting");
    assert!((amps - 2.2e-3).abs() < 1e-6, "{amps}");
    let (mode, amps) = draw("out 4 0\nout 1 0\nout 3 0\n");
    assert_eq!(mode, "off");
    assert!((amps - 4.5e-6).abs() < 1e-8, "{amps}");
    let some = "out 1 1\nwait 150ns\nout 1 0\nwait 150ns\n".repeat(100);
    let (mode, amps) = draw(&format!("out 4 1\nout 3 0\n{some}"));
    assert_eq!(mode, "standby");
    assert!((amps - 0.8e-3).abs() < 1e-8, "{amps}");
}
