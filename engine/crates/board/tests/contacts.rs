//! Knobs, slide switches, solder jumpers, touch pads and the LEDs of the demos.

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

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn log(session: &Session) -> Vec<&str> {
    session.board.console.iter().map(|line| line.text.trim_end()).collect()
}

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";

/// Clockwise A closes first, the other way round B does.
#[test]
fn a_knob_gives_quadrature() {
    let text = format!(
        "{POWER}R1 10k: 3V3 CLK\nR2 10k: 3V3 DT\nR3 10k: 3V3 KNOB\n\
         EN1 EC11E Symbol=Device:RotaryEncoder_Switch: A=CLK B=DT C=GND S1=KNOB S2=GND"
    );
    let mut session = board(&text, &[]);
    let mut seen = |value: i64| {
        act(&mut session, "EN1", "turn", json!(value));
        let mut levels = vec![(true, true)];
        for _ in 0..80 {
            session.run(0.0005).unwrap();
            let now = (volts(&session, "CLK") > 1.0, volts(&session, "DT") > 1.0);
            if *levels.last().unwrap() != now {
                levels.push(now);
            }
        }
        (levels, session.states()["EN1"]["at"].as_i64().unwrap())
    };
    let detent = [(false, true), (false, false), (true, false), (true, true)];
    let forward: Vec<_> = [(true, true)].into_iter().chain(detent).chain(detent).collect();
    assert_eq!(seen(2), (forward, 2));
    let back = [(true, true), (true, false), (false, false), (false, true), (true, true)];
    assert_eq!(seen(-1), (back.to_vec(), 1));
    act(&mut session, "EN1", "press", json!(null));
    assert!(volts(&session, "KNOB") < 0.01);
    act(&mut session, "EN1", "release", json!(null));
    assert!(volts(&session, "KNOB") > 3.29);
}

#[test]
fn slide_switches_and_solder_jumpers_join_their_pads() {
    let text = format!(
        "{POWER}SW1 Slide_Switch_SPDT_P3mm: 1=5V 2=OUT 3=3V3\nR1 10k: OUT GND\n\
         JP1 SolderJumper_3_Bridged12: 1=5V 2=J1 3=3V3\nR2 10k: J1 GND\n\
         JP2 SolderJumper_2_Bridged: 1=5V 2=J2\nR3 10k: J2 GND\n\
         JP3 SolderJumper_2_Open: 1=5V 2=J3\nR4 10k: J3 GND\n\
         JP4 SolderJumper_2_Bridged: 1=5V 2=J4\nR5 10k: J4 GND"
    );
    let mut session = board(&text, &[("JP4", "closed", "0")]);
    let nets = ["OUT", "J1", "J2", "J3", "J4"];
    let seen = |session: &Session| nets.map(|net| (volts(session, net) * 10.0).round() / 10.0);
    assert_eq!(seen(&session), [3.3, 5.0, 5.0, 0.0, 0.0]);
    act(&mut session, "SW1", "set", json!(12));
    act(&mut session, "JP1", "set", json!(23));
    assert_eq!(seen(&session), [5.0, 3.3, 5.0, 0.0, 0.0]);
    assert_eq!(session.states()["SW1"]["at"], "12");
}

/// A pad charged through 1 Mohm: 40 pF of a finger make it 40 us slower at
/// 63 %. The chip reads after 28 us, half of the supply.
#[test]
fn a_finger_slows_the_pad_down() {
    let text = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=S1 IO2=S2 IO3=GO\nR1 1M: GO S1\nR2 1M: GO S2\nJ5 INPUTS: 1=S1 2=S2 3=GND"
    );
    let script = "in 1\nin 2\nout 3 0\nwait 1ms\nout 3 1\nwait 20us\nread 1\nread 2\nwait 180us\nread 1\nread 2";
    let run = |finger: Option<&str>| {
        let mut session = board(&text, &[("J5", "kind", "touchpads"), ("U1", "script", script)]);
        if let Some(pad) = finger {
            act(&mut session, "J5", "touch", json!(pad));
        }
        session.run(0.004).unwrap();
        log(&session).iter().map(|line| line.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(run(None), ["1=1", "2=1", "1=1", "2=1"]);
    assert_eq!(run(Some("S1")), ["1=0", "2=1", "1=1", "2=1"]);
    assert_eq!(run(Some("2")), ["1=1", "2=0", "1=1", "2=1"]);
}

/// Pulses of the data sheet for these bytes, and `extra` ones more.
fn pulses(bytes: &[u8], extra: usize) -> String {
    let mut script = String::from("out 5 0\nwait 1ms\n");
    let bits = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 != 0));
    for bit in std::iter::repeat_n(true, extra).chain(bits) {
        let (high, low) = if bit { (790, 430) } else { (290, 840) };
        script += &format!("out 5 1\nwait {high}ns\nout 5 0\nwait {low}ns\n");
    }
    script + "wait 1ms"
}

const CHAIN: &str = "U1 script: 3V3=3V3 GND=GND IO5=P5\n\
                     D1 WS2812B: VDD=5V VSS=GND DIN=P5 DOUT=NEXT\nD2 WS2812B: VDD=5V VSS=GND DIN=NEXT DOUT=-";

#[test]
fn leds_in_a_chain_decode_pulses() {
    let script = pulses(&[0x10, 0x20, 0x30, 0x00, 0xff, 0x80], 0);
    let mut session = board(&format!("{POWER}{CHAIN}"), &[("U1", "script", &script)]);
    session.run(0.01).unwrap();
    assert_eq!(session.states()["D1"]["rgb"], json!([0x20, 0x10, 0x30]));
    assert_eq!(session.states()["D2"]["rgb"], json!([0xff, 0x00, 0x80]));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    // 12 mA for a full colour, 0.6 mA for each chip.
    let light = 12e-3 * (0x20 + 0x10 + 0x30 + 0xff + 0x80) as f64 / 255.0;
    let amps = session.states()["V1"]["amps"].as_f64().unwrap();
    assert!((amps - light - 1.2e-3).abs() < 1e-5, "{amps}");
}

#[test]
fn wrong_numbers_of_bits_are_findings() {
    for (bytes, extra, code) in [(&[0u8; 6][..], 1, "frame-shift"), (&[0u8; 2][..], 0, "short-frame")] {
        let script = pulses(bytes, extra);
        let mut session = board(&format!("{POWER}{CHAIN}"), &[("U1", "script", &script)]);
        session.run(0.01).unwrap();
        assert!(codes(&session).contains(&code), "{:?}", codes(&session));
    }
}

/// 3.0 V are too little for the LED, 5 V in the chain above are not.
#[test]
fn an_led_without_enough_supply() {
    let text = format!("{POWER}V3 3V Symbol=Simulation_SPICE:VDC: 1=LOW 2=GND\n{CHAIN}").replace("VDD=5V", "VDD=LOW");
    let mut session = board(&text, &[("U1", "script", "out 5 0")]);
    session.run(0.2).unwrap();
    assert_eq!(codes(&session), ["supply-low", "supply-low"]);
}

const LIGHT: &str = "LR1 light: VCC=5V GND=GND DO=DARK AO=AO";

/// 50 k at 10 lux and 0.7 decades less for each decade of light, below 10 k.
#[test]
fn a_light_sensor_reads_the_light_and_compares_it() {
    let mut session = board(&format!("{POWER}{LIGHT}"), &[("LR1", "kind", "light")]);
    for (lux, expected, dark) in [
        (10.0, 4.17, true),
        (100.0, 2.50, true),
        (1000.0, 0.83, false),
        (10.0, 4.17, true),
    ] {
        // The threshold is at 100 lux; stay clear of it.
        act(&mut session, "LR1", "lux", json!(if lux == 100.0 { 98.0 } else { lux }));
        session.run(0.001).unwrap();
        assert!(
            (volts(&session, "AO") - expected).abs() < 0.03,
            "{lux} {}",
            volts(&session, "AO")
        );
        assert_eq!(volts(&session, "DARK") > 4.5, dark, "{lux}");
    }
    assert_eq!(codes(&session), [""; 0]);
}

#[test]
fn a_motion_sensor_stays_high_and_then_rests() {
    let settings = [
        ("PIR1", "kind", "motion"),
        ("PIR1", "delay", "1"),
        ("PIR1", "inhibit", "0.5"),
    ];
    let mut session = board(&format!("{POWER}PIR1 pir: VCC=5V GND=GND OUT=OUT"), &settings);
    let high = |session: &mut Session, seconds: f64| {
        session.run(seconds).unwrap();
        let volts = volts(session, "OUT");
        assert!(volts < 0.01 || (volts - 3.3).abs() < 0.01, "{volts}");
        volts > 1.0
    };
    assert!(!high(&mut session, 0.1));
    act(&mut session, "PIR1", "move", json!(null));
    assert!(high(&mut session, 0.9));
    // Another motion makes it last longer.
    act(&mut session, "PIR1", "move", json!(null));
    assert!(high(&mut session, 0.9));
    assert!(!high(&mut session, 0.2));
    act(&mut session, "PIR1", "move", json!(null));
    assert!(!high(&mut session, 0.5), "it does not look right after its pulse");
    act(&mut session, "PIR1", "move", json!(null));
    assert!(high(&mut session, 0.1));
}

/// The contacts move some milliseconds after the coil has its current, and not at 3.3 V.
#[test]
fn a_relay_throws_its_contacts_over() {
    for (transistor, supply, off, on) in [("npn", "5V", "GND", "3V3"), ("pnp", "5V", "5V", "GND")] {
        let text = |input: &str, supply: &str| {
            format!(
                "{POWER}SW1 x Symbol=Switch:SW_SPDT: 1={off} 2=IN 3={input}\nK1 relay: VCC={supply} GND=GND IN=IN NC=NC COM=3V3 NO=NO\n\
                 R1 1k: NC GND\nR2 1k: NO GND"
            )
        };
        let settings = [
            ("K1", "kind", "relay"),
            ("K1", "transistor", transistor),
            ("SW1", "rest", "12"),
        ];
        let mut session = board(&text(on, supply), &settings);
        let thrown = |session: &mut Session, seconds: f64| {
            session.run(seconds).unwrap();
            (volts(session, "NC") > 3.2, volts(session, "NO") > 3.2)
        };
        assert_eq!(thrown(&mut session, 0.02), (true, false), "{transistor}");
        act(&mut session, "SW1", "set", json!("23"));
        assert_eq!(thrown(&mut session, 0.005), (true, false));
        assert_eq!(thrown(&mut session, 0.006), (false, true));
        act(&mut session, "SW1", "set", json!("12"));
        assert_eq!(thrown(&mut session, 0.004), (false, true));
        assert_eq!(thrown(&mut session, 0.002), (true, false));
        assert_eq!(codes(&session), [""; 0]);

        let mut session = board(&text(on, "3V3"), &settings);
        act(&mut session, "SW1", "set", json!("23"));
        assert_eq!(
            thrown(&mut session, 0.2),
            (true, false),
            "3.3 V is too little for the coil"
        );
        assert!(codes(&session).contains(&"supply-low"), "{:?}", codes(&session));
    }
}

/// Two chips in a row take 16 bits; the outputs change with the store clock only.
#[test]
fn shift_registers_in_a_row() {
    let bits = 0b1010_0011_0101_1100u16;
    let mut script = String::new();
    for k in (0..16).rev() {
        script += &format!(
            "out 1 {}\nwait 1us\nout 2 1\nwait 1us\nout 2 0\nwait 1us\n",
            bits >> k & 1
        );
    }
    let first = script.clone() + "wait 1s";
    let all = script + "out 4 1\nwait 1us\nout 4 0\nwait 1s";
    let text = |script: &str| {
        let outs = |n: usize| {
            (0..8)
                .map(|k| format!("Q{k}=Q{}", 8 * n + k))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let text = format!(
            "{POWER}U9 script: 3V3=3V3 GND=GND IO1=DS IO2=SH IO4=ST\n\
             U1 74HC595: VCC=3V3 GND=GND DS=DS SHCP=SH STCP=ST MR=3V3 OE=GND Q7S=NEXT {}\n\
             U2 74HC595: VCC=3V3 GND=GND DS=NEXT SHCP=SH STCP=ST {}",
            outs(0),
            outs(1)
        );
        board(&text, &[("U9", "script", script)])
    };
    let read = |session: &Session| {
        (0..16)
            .map(|k| ((volts(session, &format!("Q{k}")) > 1.65) as u16) << k)
            .sum::<u16>()
    };
    let mut session = text(&first);
    session.run(0.02).unwrap();
    assert_eq!(read(&session), 0);
    let mut session = text(&all);
    session.run(0.02).unwrap();
    assert_eq!(read(&session), bits);
}
