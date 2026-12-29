//! The infrared remote with its receiver, and the HX711 with its load cell.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// Parts with settings as `part key value`.
fn board(text: &str, settings: &[(&str, &str, &str)]) -> Session {
    let mut side = Sidecar::default();
    for (part, key, value) in settings {
        let part: &mut BTreeMap<_, _> = side.parts.entry(part.to_string()).or_default();
        part.insert(key.to_string(), value.to_string());
    }
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

const SUPPLY: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";

/// How long the net stays at each level during this time, in microseconds, the level first.
fn levels(session: &mut Session, net: &str, milliseconds: u32) -> Vec<(bool, u32)> {
    let mut seen: Vec<(bool, u32)> = Vec::new();
    for _ in 0..milliseconds * 80 {
        session.run(12.5e-6).unwrap();
        let high = session.board.net_volts(net).unwrap() > 1.6;
        match seen.last_mut() {
            Some(last) if last.0 == high => last.1 += 1,
            _ => seen.push((high, 1)),
        }
    }
    seen.iter().map(|&(high, steps)| (high, steps * 25 / 2)).collect()
}

/// The 32 bits after the leader, as four bytes sent lowest bit first.
fn bytes(levels: &[(bool, u32)]) -> [u8; 4] {
    // A burst is low, a pause high; the leader is the first burst and pause.
    let start = levels.iter().position(|level| !level.0).unwrap();
    let frame = &levels[start..];
    assert!((8900..9100).contains(&frame[0].1), "{frame:?}");
    assert!((4400..4600).contains(&frame[1].1), "{frame:?}");
    let mut bytes = [0u8; 4];
    for bit in 0..32 {
        let (burst, pause) = (frame[2 + 2 * bit].1, frame[3 + 2 * bit].1);
        assert!((540..590).contains(&burst), "{burst}");
        bytes[bit / 8] |= u8::from(pause > 1000) << (bit % 8);
    }
    bytes
}

#[test]
fn a_key_of_the_remote_reaches_every_receiver_and_repeats_while_held() {
    let text =
        format!("{SUPPLY}IR1 VS1838B: VCC=3V3 GND=GND DAT=D1\nIR2 VS1838B: VCC=3V3 GND=GND DAT=D2\nR1 remote: 1=-");
    let mut session = board(
        &text,
        &[
            ("IR1", "kind", "irreceiver"),
            ("IR2", "kind", "irreceiver"),
            ("R1", "kind", "irremote"),
            ("R1", "to", "IR1,IR2"),
        ],
    );
    session.run(0.01).unwrap();
    assert!(session.board.net_volts("D1").unwrap() > 3.2, "idle high");
    act(&mut session, "R1", "press", json!("Power"));
    let seen = levels(&mut session, "D1", 300);
    // Address 0, command 162, each followed by its complement.
    assert_eq!(bytes(&seen), [0, 0xff, 162, !162]);
    // Repeats: 9 ms burst, 2.25 ms pause, one more burst, at 108 and 216 ms.
    let repeats = seen
        .windows(3)
        .filter(|w| !w[0].0 && (8900..9100).contains(&w[0].1) && (2150..2350).contains(&w[1].1) && !w[2].0)
        .count();
    assert_eq!(repeats, 2, "{seen:?}");
    for part in ["IR1", "IR2"] {
        assert_eq!(session.states()[part]["command"], 162);
        assert_eq!(session.states()[part]["frames"], 1);
    }
    act(&mut session, "R1", "release", Value::Null);
    let after = levels(&mut session, "D1", 300);
    assert!(after.iter().all(|level| level.0), "{after:?}");

    // A short press still sends its whole frame.
    act(&mut session, "R1", "press", json!("9"));
    act(&mut session, "R1", "release", Value::Null);
    let seen = levels(&mut session, "D2", 300);
    assert_eq!(bytes(&seen), [0, 0xff, 82, !82]);
    assert_eq!(
        seen.iter().filter(|level| !level.0 && level.1 > 8000).count(),
        1,
        "{seen:?}"
    );
    let wrong = session.command(&json!({"part": "R1", "do": "press", "value": "Eject"}));
    assert!(wrong.unwrap_err().contains("no key"));
}

/// What a program that clocks the converter reads: waits, then per read `pulses` clock
/// pulses, the data line looked at after each of the first 24.
fn reads(load: &str, reads: &[(u32, u32)]) -> Vec<i32> {
    let mut script = String::from("out 1 0\nin 2\n");
    for &(wait, pulses) in reads {
        script += &format!("wait {wait}ms\n");
        for pulse in 0..pulses {
            script += "out 1 1\nwait 2us\n";
            if pulse < 24 {
                script += "read 2\n";
            }
            script += "out 1 0\nwait 2us\n";
        }
    }
    let text = format!("{SUPPLY}U1 script: 3V3=3V3 GND=GND IO1=SCK IO2=DT\nM1 HX711: VCC=3V3 GND=GND SCK=SCK DT=DT");
    let mut session = board(
        &text,
        &[("M1", "kind", "hx711"), ("M1", "load", load), ("U1", "script", &script)],
    );
    session
        .run(reads.iter().map(|read| f64::from(read.0) + 1.0).sum::<f64>() * 1e-3)
        .unwrap();
    let bits: Vec<i32> = session
        .board
        .console
        .iter()
        .filter_map(|line| line.text.trim().strip_prefix("2=")?.parse().ok())
        .collect();
    bits.chunks(24)
        .map(|word| word.iter().fold(0, |sum, bit| sum << 1 | bit))
        .collect()
}

#[test]
fn the_converter_gives_the_weight_at_the_gain_chosen_by_the_pulses() {
    // 420 counts for a kilogram at gain 128. The number of pulses of one read chooses the
    // next: 25 gain 128, 27 gain 64, 26 channel B with nothing on it. A new gain takes
    // 400 ms to settle.
    let seen = reads("2.5", &[(450, 25), (110, 27), (550, 26), (550, 25), (550, 25)]);
    assert_eq!(seen, [1050, 1050, 525, 0, 1050]);
}

#[test]
fn a_clock_held_high_puts_the_converter_to_sleep() {
    let script = "in 2\nwait 450ms\nread 2\nout 1 1\nwait 1ms\nread 2\nout 1 0\nwait 100ms\nread 2\nwait 350ms\nread 2";
    let text = format!("{SUPPLY}U1 script: 3V3=3V3 GND=GND IO1=SCK IO2=DT\nM1 HX711: VCC=3V3 GND=GND SCK=SCK DT=DT");
    let mut session = board(&text, &[("M1", "kind", "hx711"), ("U1", "script", script)]);
    session.run(0.95).unwrap();
    let levels: Vec<_> = session
        .board
        .console
        .iter()
        .map(|line| line.text.trim().to_owned())
        .collect();
    // Ready, off (high), settling after the wake up, ready again.
    assert_eq!(levels, ["2=0", "2=1", "2=1", "2=0"]);
}
