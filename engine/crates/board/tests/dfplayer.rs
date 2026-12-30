//! DFPlayer Mini, spoken to over its serial line and heard through a speaker. The frames are
//! made here, not by the model.

use board::parts::sound::tone;
use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;

const CIRCUIT: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
     V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
     U1 DFPlayer-Mini: VCC=5V GND=GND RX=RX TX=TX BUSY=BUSY SPK1=S1 SPK2=S2 DAC_R=RIGHT DAC_L=LEFT\n\
     LS1 Speaker Symbol=Device:Speaker Sim.Params=ohm=8,w=3,f0=100: 1=S1 2=S2\n\
     R1 100k: RIGHT GND\n\
     U9 script: 3V3=3V3 GND=GND IO1=RX IO2=TX IO3=BUSY\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn board(script: &str) -> Session {
    let mut side = Sidecar::default();
    let script = format!("out 1 1\nuarton 2 9600\n{script}");
    side.parts
        .insert("U9".into(), BTreeMap::from([("script".to_string(), script)]));
    Session::new(Design::from_text(CIRCUIT).unwrap(), &side, &no_chips).unwrap()
}

/// Data sheet, section 3.2: the checksum is the negative sum of version to parameter.
fn frame(command: u8, answer: u8, value: u16) -> [u8; 10] {
    let [high, low] = value.to_be_bytes();
    let sum = 0xffu16 + 6 + u16::from(command) + u16::from(answer) + u16::from(high) + u16::from(low);
    let [first, second] = (0x1_0000 - u32::from(sum)).to_be_bytes()[2..] else {
        unreachable!()
    };
    [0x7e, 0xff, 6, command, answer, high, low, first, second, 0xef]
}

fn say(frame: [u8; 10], wait: u32) -> String {
    let bytes: Vec<String> = frame.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("uarthex 1 9600 {}\nwait {wait}ms\n", bytes.join(" "))
}

/// Waits until the module is ready and sends these, 50 ms apart.
fn run(frames: &[[u8; 10]], seconds: f64) -> Session {
    let script: String = frames.iter().map(|&frame| say(frame, 50)).collect();
    let mut session = board(&format!("wait 1100ms\n{script}"));
    session.run(seconds).unwrap();
    session
}

/// All that the module said with this command: the values.
fn told(session: &Session, command: u8) -> Vec<u16> {
    let bytes: Vec<u8> = (session.board.console.iter())
        .filter(|line| line.part == "U9")
        .filter_map(|line| line.text.trim_end().strip_prefix("rx2 [")?.strip_suffix(']'))
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect();
    let frames = bytes
        .chunks(10)
        .filter(|found| found.len() == 10 && found[3] == command);
    frames
        .map(|found| {
            let value = u16::from_be_bytes([found[5], found[6]]);
            assert_eq!(found, frame(command, 0, value));
            value
        })
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn clean(session: &Session) {
    assert!(codes(session).is_empty(), "{:?}", session.board.findings);
}

/// How loud the speaker is at a pitch, in the last tenth of a second.
fn heard(session: &Session, hertz: f64) -> f64 {
    let (_, _, samples) = session.sound("LS1", 0).unwrap();
    tone(&samples[samples.len() - 4800..], 48_000.0, hertz)
}

#[test]
fn a_file_is_heard_and_its_end_is_told() {
    let mut session = run(&[frame(0x0f, 0, 0x0101)], 1.24);
    let state = &session.states()["U1"];
    assert_eq!((&state["state"], &state["hz"]), (&json!("playing"), &json!(880.0)));
    assert_eq!(state["place"], "folder 01");
    assert!(session.board.net_volts("BUSY").unwrap() < 0.1);
    let loud = heard(&session, 880.0);
    assert!(loud > 20.0 * heard(&session, 440.0), "{loud}");
    assert!(told(&session, 0x3d).is_empty());

    session.run(0.25).unwrap();
    assert!(session.board.net_volts("BUSY").unwrap() > 3.2);
    assert_eq!(told(&session, 0x3d), [1]);
    assert_eq!(session.states()["U1"]["state"], "paused");
    clean(&session);

    // Half the volume, half the pressure.
    let half = run(&[frame(0x06, 0, 15), frame(0x0f, 0, 0x0101)], 1.29);
    let part = heard(&half, 880.0) / loud;
    assert!((part - 0.5).abs() < 0.01, "{part}");
    clean(&half);
}

#[test]
fn questions_and_answers() {
    let session = run(
        &[
            frame(0x06, 0, 15),
            frame(0x07, 0, 3),
            frame(0x12, 1, 1),
            frame(0x43, 0, 0),
            frame(0x44, 0, 0),
            frame(0x42, 0, 0),
        ],
        1.5,
    );
    assert_eq!(told(&session, 0x41), [0], "one asked for an answer");
    assert_eq!(told(&session, 0x43), [15]);
    assert_eq!(told(&session, 0x44), [3]);
    // The card, and playing.
    assert_eq!(told(&session, 0x42), [0x0201]);
    assert_eq!(session.states()["U1"]["place"], "folder MP3");
    clean(&session);
}

#[test]
fn pause_resume_and_stop() {
    let frames = [
        frame(0x03, 0, 1),
        frame(0x0e, 0, 0),
        frame(0x42, 0, 0),
        frame(0x0d, 0, 0),
        frame(0x16, 0, 0),
        frame(0x42, 0, 0),
    ];
    let session = run(&frames, 1.6);
    assert_eq!(told(&session, 0x42), [0x0202, 0x0200]);
    assert!(told(&session, 0x41).is_empty() && told(&session, 0x3d).is_empty());
    assert_eq!(session.states()["U1"]["position"], 0.0);
    clean(&session);
}

#[test]
fn a_wrong_checksum_changes_nothing() {
    let mut wrong = frame(0x0f, 1, 0x0101);
    wrong[8] ^= 1;
    let session = run(&[frame(0x06, 0, 15), wrong, frame(0x43, 0, 0)], 1.5);
    assert_eq!(told(&session, 0x40), [4]);
    assert_eq!(told(&session, 0x43), [15]);
    assert!(told(&session, 0x41).is_empty());
    assert_eq!(session.states()["U1"]["state"], "stopped");
    assert_eq!(codes(&session), ["dfplayer-checksum"]);
}

#[test]
fn it_takes_a_second_to_start_and_again_after_a_reset() {
    let script = [
        say(frame(0x03, 0, 1), 1100),
        say(frame(0x06, 0, 12), 50),
        say(frame(0x0c, 0, 0), 1100),
        say(frame(0x43, 0, 0), 50),
    ];
    let mut session = board(&script.concat());
    session.run(0.5).unwrap();
    assert_eq!(session.states()["U1"]["ready"], false);
    // Section 3.5.4: 1 is "busy".
    assert_eq!(told(&session, 0x40), [1]);
    session.run(2.0).unwrap();
    assert_eq!(told(&session, 0x3f), [2, 2], "the card is there");
    assert_eq!(told(&session, 0x43), [30], "the volume is back at its start");
    assert_eq!(codes(&session), ["dfplayer-busy"]);
}

#[test]
fn the_choice_of_a_source_takes_200_ms() {
    let script = [
        say(frame(0x09, 1, 2), 50),
        say(frame(0x03, 0, 1), 250),
        say(frame(0x03, 0, 1), 50),
    ];
    let mut session = board(&format!("wait 1100ms\n{}", script.concat()));
    session.run(1.6).unwrap();
    assert_eq!(told(&session, 0x41), [0]);
    assert_eq!(told(&session, 0x40), [1]);
    assert_eq!(session.states()["U1"]["state"], "playing");
    assert_eq!(codes(&session), ["dfplayer-busy"]);
}

#[test]
fn missing_files_wrong_values_and_the_card() {
    let mut session = run(&[frame(0x0f, 0, 0x0201), frame(0x06, 0, 31)], 1.4);
    assert_eq!(told(&session, 0x40), [6, 5]);
    assert_eq!(codes(&session), ["dfplayer-track", "dfplayer-parameter"]);
    let mut act = |name: &str| {
        session.board.command("U1", name, json!(2)).unwrap();
        session.run(0.05).unwrap();
        (
            session.states()["U1"].clone(),
            told(&session, 0x3a),
            told(&session, 0x3b),
        )
    };
    let (state, _, out) = act("remove");
    assert_eq!((&state["card"], out), (&json!(false), vec![2]));
    let (state, put, _) = act("insert");
    assert_eq!((&state["state"], put), (&json!("playing"), vec![2]));
}

#[test]
fn a_message_may_do_without_the_checksum() {
    let mut session = board(
        "wait 1100ms\nuarthex 1 9600 7e ff 06 06 00 00 0f ef\nwait 50ms\n\
         uarthex 1 9600 7e ff 06 43 00 00 00 ef\nwait 50ms\nuarthex 1 9600 7e ff 05\nwait 50ms\n",
    );
    session.run(1.4).unwrap();
    assert_eq!(told(&session, 0x43), [15]);
    assert_eq!(told(&session, 0x40), [3]);
    assert_eq!(codes(&session), ["dfplayer-frame"]);
}
