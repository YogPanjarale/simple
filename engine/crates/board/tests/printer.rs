//! What a 3D printer adds: drivers on a serial wire, axes, heat, a memory card, a knob and
//! the ST7920 display. Expected values are those of the earlier engine's tests where it had
//! some, otherwise from the data sheets named at the test.

use board::{Design, Session, Sidecar, Status};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// `settings` are words such as `M1.travel=200`.
fn board(design: &str, script: &str, settings: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U9".into(), BTreeMap::from([("script".into(), script.into())]));
    for word in settings.split_whitespace() {
        let (part, setting) = word.split_once('.').unwrap();
        let (key, value) = setting.split_once('=').unwrap();
        side.parts
            .entry(part.into())
            .or_default()
            .insert(key.into(), value.into());
    }
    let session = Session::new(Design::from_text(design).unwrap(), &side, &no_chips).unwrap();
    for (part, placed) in session.board.design.parts.iter().zip(&session.board.placed) {
        assert!(
            matches!(placed.status, Status::Simulated | Status::Chip),
            "{} is not simulated: {:?}",
            part.id,
            placed.status
        );
    }
    assert!(session.board.notes.is_empty(), "{:?}", session.board.notes);
    session
}

fn state(session: &Session, part: &str) -> Value {
    session.states()[part].clone()
}

fn number(session: &Session, part: &str, key: &str) -> f64 {
    state(session, part)[key].as_f64().unwrap()
}

fn act(session: &mut Session, part: &str, what: &str, value: Value) {
    session
        .command(&json!({ "part": part, "do": what, "value": value }))
        .unwrap();
}

fn logs(session: &Session) -> Vec<String> {
    session
        .board
        .console
        .iter()
        .map(|line| line.text.trim_end().to_string())
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    session
        .board
        .findings
        .iter()
        .map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}, tolerance {tolerance}"
    );
}

const SUPPLIES: &str = "V1 24V Symbol=Simulation_SPICE:VDC: 1=24V 2=GND\n\
V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";

/// Pulses of equal high and low time.
fn pulses(pin: u8, hertz: u32, count: usize) -> String {
    let half = 500_000_000 / hertz;
    format!("out {pin} 1\nwait {half}ns\nout {pin} 0\nwait {half}ns\n").repeat(count)
}

#[test]
fn an_unknown_kind_is_an_error() {
    let mut side = Sidecar::default();
    side.parts
        .insert("R1".into(), BTreeMap::from([("kind".into(), "nonsense".into())]));
    let design = Design::from_text("V1 5V: +=5V -=GND\nR1 1k: 5V GND").unwrap();
    let error = Session::new(design, &side, &no_chips).err().unwrap();
    assert!(error.contains("no model called"), "{error}");
}

// -- heat ----------------------------------------------------------------------------------

fn hot_end() -> String {
    format!(
        "{SUPPLIES}R9 14.4 Symbol=Device:Heater: 1=24V 2=GND\n\
TH1 100k Symbol=Device:Thermistor_NTC: 1=T 2=GND\n\
R1 4.7k: 3V3 T\n\
U9 script: 3V3=3V3 GND=GND IO1=T"
    )
}

/// 40 W into 9 J/K with 0.12 W/K lost.
fn heated(seconds: f64, loss: f64) -> f64 {
    25.0 + 40.0 / loss * (1.0 - (-seconds * loss / 9.0).exp())
}

#[test]
fn heater_warms_its_sensor() {
    let mut session = board(&hot_end(), "wait 1ms", "R9.warms=TH1");
    session.run(30.0).unwrap();
    let temperature = number(&session, "R9", "temp");
    close(temperature, heated(30.0, 0.12), 1.0);
    // The sensor follows 1.5 s behind.
    let felt = number(&session, "TH1", "temp");
    assert!(temperature - felt > 3.0 && temperature - felt < 7.0, "{felt}");
    let ohms = 100e3 * (3950.0 * (1.0 / (felt + 273.15) - 1.0 / 298.15)).exp();
    let volts = 3.3 * ohms / (ohms + 4700.0);
    close(session.board.net_volts("T").unwrap(), volts, 0.02);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    // The sensor falls out and nobody switches off.
    act(&mut session, "R9", "loose", json!(true));
    session.run(110.0).unwrap();
    assert_eq!(codes(&session), ["heater-too-hot"]);
    assert!(number(&session, "TH1", "temp") < 26.0);
}

#[test]
fn a_switched_heater_gets_its_share_of_the_power() {
    let design = format!(
        "{SUPPLIES}R9 14.4 Symbol=Device:Heater: 1=24V 2=D\n\
Q1 AO3400A: G=G S=GND D=D\n\
U9 script: 3V3=3V3 GND=GND IO1=G"
    );
    // One quarter on, with a period that does not fit the 20 ms in which heat is counted.
    let script = "loopstart\nout 1 1\nwait 1750us\nout 1 0\nwait 5250us";
    let mut session = board(&design, script, "");
    session.run(1.0).unwrap();
    let start = number(&session, "R9", "temp");
    session.run(5.0).unwrap();
    // 10 W for five seconds, less a small loss.
    let loss = 0.12 * (start - 25.0 + 2.5);
    close(number(&session, "R9", "temp") - start, (10.0 - loss) * 5.0 / 9.0, 0.1);
}

#[test]
fn a_fan_reaches_its_speed_and_cools() {
    let design = format!("{}\nM5 Fan: 1=24V 2=GND", hot_end());
    let mut session = board(&design, "wait 1ms", "M5.blows=R9");
    session.run(30.0).unwrap();
    // By definition of the fan's ratings: 5000 rpm with 50 mA at 24 V.
    close(number(&session, "M5", "rpm"), 5000.0, 25.0);
    close(number(&session, "M5", "amps"), 0.05, 0.002);
    // With the loss 1.8 times as large.
    close(number(&session, "R9", "temp"), heated(30.0, 0.12 * 1.8), 1.0);
    // Blocked, only the winding limits the current.
    act(&mut session, "M5", "block", json!(true));
    session.run(0.1).unwrap();
    assert_eq!(number(&session, "M5", "rpm"), 0.0);
    close(number(&session, "M5", "amps"), 24.0 / 60.0, 0.001);
}

// -- knob and sound ------------------------------------------------------------------------

#[test]
fn an_encoder_turns_in_quadrature() {
    let design = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
ENC1 EC11: A=A B=B C=GND S1=S S2=GND\n\
R1 10k: 3V3 A\nR2 10k: 3V3 B\nR3 10k: 3V3 S\n\
U9 script: 3V3=3V3 GND=GND";
    let turn = |detents: i64| {
        let mut session = board(design, "wait 1ms", "");
        act(&mut session, "ENC1", "turn", json!(detents));
        let mut seen = Vec::new();
        for _ in 0..60 {
            session.run(0.0005).unwrap();
            let high = |net: &str| (session.board.net_volts(net).unwrap() > 1.6) as u8;
            let pair = (high("A"), high("B"));
            if seen.last() != Some(&pair) {
                seen.push(pair);
            }
        }
        (seen, state(&session, "ENC1")["at"].clone())
    };
    // A leads clockwise; one detent goes through all four states.
    let (right, at) = turn(1);
    assert_eq!(right, [(1, 1), (0, 1), (0, 0), (1, 0), (1, 1)]);
    assert_eq!(at, json!(1));
    let (left, at) = turn(-2);
    let once = [(1, 0), (0, 0), (0, 1), (1, 1)];
    assert_eq!(left, [&[(1, 1)][..], &once, &once].concat());
    assert_eq!(at, json!(-2));

    let mut session = board(design, "wait 1ms", "");
    assert!(session.board.net_volts("S").unwrap() > 3.2);
    act(&mut session, "ENC1", "press", Value::Null);
    assert!(session.board.net_volts("S").unwrap() < 0.01);
    act(&mut session, "ENC1", "release", Value::Null);
    assert!(session.board.net_volts("S").unwrap() > 3.2);
}

#[test]
fn buzzers_sound_with_what_they_get() {
    let design = |value: &str, ground: &str| {
        format!(
            "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
LS1 {value}: +=TONE -={ground}\nU9 script: 3V3=3V3 GND=GND IO1=TONE"
        )
    };
    let tone = format!("{}wait 200ms", pulses(1, 2000, 100));
    let mut session = board(&design("PKMCS0909E4000", "GND"), &tone, "");
    session.run(0.04).unwrap();
    close(number(&session, "LS1", "hz"), 2000.0, 1.0);
    // Silent after the tone.
    session.run(0.16).unwrap();
    assert_eq!(number(&session, "LS1", "hz"), 0.0);
    // The other leg hangs in the air.
    let mut session = board(&design("PKMCS0909E4000", "OPEN"), &tone, "");
    session.run(0.04).unwrap();
    assert_eq!(number(&session, "LS1", "hz"), 0.0);
    // One with its own oscillator needs only a level.
    let mut session = board(&design("TMB12A05", "GND"), "out 1 1\nwait 10ms\nout 1 0", "");
    session.run(0.005).unwrap();
    assert_eq!(number(&session, "LS1", "hz"), 2300.0);
    session.run(0.01).unwrap();
    assert_eq!(number(&session, "LS1", "hz"), 0.0);
}

// -- display -------------------------------------------------------------------------------

fn word(data: bool, byte: u8) -> String {
    let head = if data { "fa" } else { "f8" };
    format!("{head} {:02x} {:02x} ", byte & 0xf0, byte << 4)
}

fn glass(clock: &str, wait: &str) -> Session {
    let send = |data: bool, bytes: &[u8]| {
        let words: String = bytes.iter().map(|&byte| word(data, byte)).collect();
        format!("spi 1 2 9 3 {clock} {words}\n")
    };
    // The clock rests high before the display is selected; otherwise its first rise counts
    // as a bit. Function set, on, clear, a text; graphics on; line 3, column 2 and the last
    // byte of the lower half.
    let mut script = format!(
        "wait 50ms\nout 1 1\nout 3 1\n{}wait {wait}\n",
        send(false, &[0x30, 0x0c, 0x01])
    );
    script += &send(false, &[0x80]);
    script += &send(true, b"Hi");
    script += &send(false, &[0x34, 0x36]);
    for line in 0..32u8 {
        script += &send(false, &[0x80 | line, 0x80]);
        let mut row = [0; 32];
        if line == 3 {
            row[4] = 0xa5;
        }
        if line == 31 {
            row[31] = 0x01;
        }
        script += &send(true, &row);
    }
    script += "out 3 0";
    let mut session = board(
        "V1 4.5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
M1 ST7920: VCC=5V GND=GND CS=CS SID=D SCLK=C PSB=GND\n\
U9 script: 3V3=3V3 GND=GND IO1=C IO2=D IO3=CS",
        &script,
        "",
    );
    session.run(0.2).unwrap();
    session
}

#[test]
fn st7920_shows_what_it_was_sent() {
    let session = glass("1M", "2ms");
    let display = state(&session, "M1");
    let row = |line: usize| display["picture"][line].as_str().unwrap();
    assert_eq!(&row(3)[32..40], "#.#..#.#");
    assert_eq!(display["lit"], json!(5));
    assert_eq!(&row(63)[127..], "#");
    assert_eq!(display["text"][0], "Hi");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn st7920_loses_what_comes_too_early_or_too_fast() {
    let session = glass("1M", "1us");
    assert_eq!(codes(&session), ["display-busy"]);
    assert_ne!(state(&session, "M1")["text"][0], "Hi");
    assert_eq!(codes(&glass("10M", "2ms")), ["spi-too-fast"]);
}

// -- memory card ---------------------------------------------------------------------------

const CARD: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
J1 Micro_SD_Card Symbol=Connector:Micro_SD_Card: VDD=3V3 VSS=GND CLK=SCK CMD=MOSI DAT0=MISO DAT3/CD=CS\n\
R1 10k: 3V3 CS\nR2 10k: 3V3 MISO\n\
U9 script: 3V3=3V3 GND=GND IO1=SCK IO2=MOSI IO3=MISO IO4=CS";

/// One selection of the card with these bytes.
fn select(bytes: &str) -> String {
    format!("out 4 0\nspi 1 2 3 0 4M {bytes}\nout 4 1\nwait 1us\n")
}

/// The start that the specification asks for (figure 7-2), with the checksums of its section
/// 4.5 for CMD0 and CMD8.
fn card_start() -> String {
    let poll = "77 00 00 00 00 ff ff ff";
    let ready = "69 40 00 00 00 ff ff ff";
    let mut script = String::from("out 4 1\nout 1 0\n");
    for bytes in [
        "40 00 00 00 00 95 ff ff",
        "48 00 00 01 aa 87 ff*6",
        poll,
        ready,
        poll,
        ready,
        "7a 00 00 00 00 ff ff*6",
    ] {
        script += &select(bytes);
    }
    script
}

/// The bytes a transfer read, without the first `skip`.
fn answer(line: &str, skip: usize) -> Vec<u8> {
    line.strip_prefix("spi ok ")
        .unwrap()
        .split(' ')
        .skip(skip)
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

#[test]
fn card_starts_and_keeps_a_block() {
    let script = card_start()
        + &select("51 00 00 00 07 ff ff*530")
        + &select("58 00 00 00 07 ff ff ff ff fe a5*512 00 00 ff*20")
        + &select("51 00 00 00 07 ff ff*530")
        + &select("51 7f ff ff ff ff ff ff");
    let mut session = board(CARD, &script, "");
    session.run(0.03).unwrap();
    let logs = logs(&session);
    assert_eq!(answer(&logs[0], 7), [0x01]);
    assert_eq!(answer(&logs[1], 7), [0x01, 0, 0, 0x01, 0xaa]);
    assert_eq!(answer(&logs[3], 7), [0x01], "not ready at the first question");
    assert_eq!(answer(&logs[5], 7), [0x00], "ready at the second");
    // Ready, and addressed by blocks.
    assert_eq!(answer(&logs[6], 7), [0x00, 0xc0, 0xff, 0x80, 0x00]);
    let empty = answer(&logs[7], 7);
    assert_eq!(empty[..3], [0x00, 0xff, 0xfe]);
    assert!(empty[3..517].iter().all(|&byte| byte == 0));
    // Accepted, then busy.
    let wrote = answer(&logs[8], 7);
    let token = wrote.iter().skip(1).position(|&byte| byte != 0xff).unwrap() + 1;
    assert_eq!(wrote[token..token + 3], [0x05, 0, 0]);
    let read = answer(&logs[9], 7);
    assert!(read[3..515].iter().all(|&byte| byte == 0xa5));
    // Beyond the end: a parameter error.
    assert_eq!(answer(&logs[10], 7), [0x40]);
    assert_eq!(state(&session, "J1")["used"], json!(1));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn card_ignores_a_start_with_a_wrong_checksum() {
    let script = format!("out 4 1\nout 1 0\n{}", select("40 00 00 00 00 ff ff ff"));
    let mut session = board(CARD, &script, "");
    session.run(0.003).unwrap();
    assert_eq!(answer(&logs(&session)[0], 7), [0xff]);
    assert_eq!(codes(&session), ["sd-crc"]);
}

#[test]
fn a_file_on_the_card_can_be_read_over_the_wires() {
    // First cluster of a card with one file: partition 2048, one boot sector, two tables of
    // 128 sectors and 32 sectors of names.
    let block = 2048 + 1 + 2 * 128 + 32u32;
    let script = card_start() + &select(&format!("51 00 00 {:02x} {:02x} ff ff*20", block >> 8, block & 0xff));
    let mut session = board(CARD, &script, "");
    act(&mut session, "J1", "files", json!({ "MOVES.GCO": "G91\nG1 X10" }));
    session.run(0.01).unwrap();
    let read = answer(logs(&session).last().unwrap(), 10);
    assert_eq!(&read[..10], b"G91\nG1 X10");

    // The same with no card in the socket.
    let mut session = board(CARD, &script, "");
    act(&mut session, "J1", "eject", Value::Null);
    session.run(0.01).unwrap();
    assert!(answer(&logs(&session)[0], 0).iter().all(|&byte| byte == 0xff));
}

// -- axis ----------------------------------------------------------------------------------

/// Driver, motor and an end switch as in a printer.
fn axis(wires: &str) -> String {
    format!(
        "{SUPPLIES}C1 100uF: 24V GND\n\
U1 TMC2209: VM=24V GND=GND VIO=3V3 EN=EN STEP=STEP DIR=DIR MS1=GND MS2=GND PDN_UART=UART DIAG=DIAG {wires}\n\
R2 10k: 3V3 UART\n\
M1 17HS4401: 1=A1 2=A2 3=B1 4=B2\n\
SW1 SW_Push Symbol=Switch:SW_Push: 1=STOP 2=GND\n\
R1 10k: 3V3 STOP\n\
U9 script: 3V3=3V3 GND=GND IO1=STEP IO2=DIR IO3=EN IO4=UART IO5=STOP"
    )
}

const GOOD: &str = "OA1=A1 OA2=A2 OB1=B1 OB2=B2";
const AXIS: &str = "M1.stop=SW1 M1.travel=200";

/// 400 pulses at 1/8 step are 50 steps or 10 mm, in half a second.
fn go(direction: u8) -> String {
    format!("out 3 0\nout 2 {direction}\nwait 5ms\n{}", pulses(1, 800, 400))
}

#[test]
fn a_move_arrives() {
    let mut session = board(&axis(GOOD), &go(1), &format!("{AXIS} M1.at=5 M1.load=0.03"));
    session.run(0.6).unwrap();
    println!("{} {}", state(&session, "M1"), state(&session, "U1"));
    close(number(&session, "M1", "mm"), 15.0, 0.1);
    assert_eq!(number(&session, "M1", "lost"), 0.0);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_reversed_coil_turns_the_other_way() {
    let mut session = board(
        &axis("OA1=A2 OA2=A1 OB1=B1 OB2=B2"),
        &go(1),
        &format!("{AXIS} M1.at=50 M1.load=0.03"),
    );
    session.run(0.6).unwrap();
    println!("{}", state(&session, "M1"));
    close(number(&session, "M1", "mm"), 40.0, 0.1);
}

#[test]
fn mixed_coils_do_not_turn() {
    let mut session = board(
        &axis("OA1=A1 OA2=B1 OB1=A2 OB2=B2"),
        &go(1),
        &format!("{AXIS} M1.at=50 M1.load=0.03"),
    );
    session.run(0.6).unwrap();
    println!("{}", state(&session, "M1"));
    assert!(codes(&session).contains(&"coils-mixed"), "{:?}", codes(&session));
    // The first currents pull the rotor two full steps of 0.2 mm aside. The move would be 10 mm.
    close(number(&session, "M1", "mm"), 50.0, 0.5);
}

#[test]
fn a_move_after_a_rest_arrives() {
    let move_once = pulses(1, 800, 200);
    let script = format!("out 3 0\nout 2 1\nwait 5ms\n{move_once}wait 3000ms\n{move_once}");
    let mut session = board(&axis(GOOD), &script, &format!("{AXIS} M1.at=5 M1.load=0.03"));
    session.run(3.7).unwrap();
    println!("{}", state(&session, "M1"));
    close(number(&session, "M1", "mm"), 15.0, 0.1);
    assert_eq!(number(&session, "M1", "lost"), 0.0);
}

/// Running left into the end: the switch closes at 0.5 mm; ignoring it costs steps.
#[test]
fn end_stop_and_lost_steps() {
    let mut session = board(&axis(GOOD), &go(0), &format!("{AXIS} M1.at=5 M1.load=0.03"));
    session.run(0.2).unwrap();
    assert!(session.board.net_volts("STOP").unwrap() > 3.0);
    session.run(0.4).unwrap();
    println!("{}", state(&session, "M1"));
    assert!(session.board.net_volts("STOP").unwrap() < 0.1);
    assert!(number(&session, "M1", "mm") < 0.3);
    assert!(number(&session, "M1", "lost") >= 20.0);
    assert_eq!(codes(&session), ["steps-lost"]);
}

/// The same speed with ten times the friction of the first test: too much for the torque.
#[test]
fn too_heavy() {
    let mut session = board(&axis(GOOD), &go(1), &format!("{AXIS} M1.at=50 M1.load=0.3"));
    session.run(0.6).unwrap();
    println!("{}", state(&session, "M1"));
    assert!(number(&session, "M1", "mm") < 52.0);
    assert!(codes(&session).contains(&"steps-lost"));
}

/// Peak current by section 9 of the data sheet: (CS + 1) / 32 * 0.325 V / (Rsense + 20 mohm),
/// here scaled by VREF 1.13 V of 2.5 V. After TPOWERDOWN (20 * 2^18 clocks, 0.44 s) it holds
/// with CS 16 when the serial pin is low, and goes on with CS 31 when it is high.
#[test]
fn coil_current_follows_the_registers() {
    let peak = |scale: f64| (scale + 1.0) / 32.0 * 0.325 / 0.13 * 1.13 / 2.5;
    for (serial, hold) in [(0, 16.0), (1, 31.0)] {
        let script = format!("out 4 {serial}\nout 3 0");
        let mut session = board(&axis(GOOD), &script, AXIS);
        session.run(0.3).unwrap();
        close(number(&session, "M1", "amps"), peak(31.0), 0.01);
        session.run(0.4).unwrap();
        close(number(&session, "M1", "amps"), peak(hold), 0.01);
        assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    }
    // Not enabled: no current.
    let mut session = board(&axis(GOOD), "out 3 1", AXIS);
    session.run(0.1).unwrap();
    assert!(number(&session, "M1", "amps") < 0.001);
}

/// Telegrams of section 4.1 with checksums from the TMCStepper library's calculation.
#[test]
fn registers_over_the_serial_wire() {
    fn sum(bytes: &[u8]) -> u8 {
        // Bit by bit, as in the data sheet's example code.
        let mut crc = 0u8;
        for &byte in bytes {
            let mut byte = byte;
            for _ in 0..8 {
                crc = if (crc >> 7) ^ (byte & 1) != 0 {
                    crc << 1 ^ 7
                } else {
                    crc << 1
                };
                byte >>= 1;
            }
        }
        crc
    }
    let send = |bytes: &[u8], baud: u32| {
        let text: String = bytes
            .iter()
            .chain(&[sum(bytes)])
            .map(|byte| format!(" {byte:02x}"))
            .collect();
        format!("uarthex 4 {baud}{text}\nin 4\nwait 10ms\n")
    };
    let received = |session: &Session| {
        logs(session)
            .iter()
            .filter_map(|line| u8::from_str_radix(line.strip_prefix("rx4 [")?.strip_suffix(']')?, 16).ok())
            .collect::<Vec<_>>()
    };
    let reply = |register: u8, value: u32| {
        let mut bytes = vec![5, 0xff, register];
        bytes.extend(value.to_be_bytes());
        bytes.push(sum(&bytes));
        bytes
    };
    for baud in [19_200, 115_200] {
        let script = format!("uarton 4 {baud}\nout 3 0\n")
            + &send(&[5, 0, 0x06], baud)
            + &send(&[5, 0, 0x90, 0, 1, 8, 4], baud)
            + &send(&[5, 0, 0x80, 0, 0, 0, 0xc0], baud)
            + &send(&[5, 0, 0x02], baud);
        let mut session = board(&axis(GOOD), &script, AXIS);
        session.run(0.1).unwrap();
        // Version 0x21 and the high serial pin; then two writes were counted.
        let expected = [reply(0x06, 0x2100_0040), reply(0x02, 2)].concat();
        assert_eq!(received(&session), expected, "{baud} baud");
        // IRUN 8 without the scale of VREF.
        close(number(&session, "M1", "amps"), 9.0 / 32.0 * 0.325 / 0.13, 0.01);
        assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    }
    // For another driver, and with a wrong checksum.
    let script = send(&[5, 1, 0x02], 115_200);
    let mut session = board(&axis(GOOD), &script, AXIS);
    session.run(0.05).unwrap();
    assert!(received(&session).is_empty());
    assert_eq!(codes(&session), ["uart-address"]);
    let mut session = board(&axis(GOOD), "uarthex 4 115200 05 00 02 00\nin 4", AXIS);
    session.run(0.05).unwrap();
    assert!(received(&session).is_empty());
    assert_eq!(codes(&session), ["uart-crc"]);
}

#[test]
fn a_shorted_output_switches_the_driver_off() {
    let mut session = board(&axis("OA1=A1 OA2=A1 OB1=B1 OB2=B2"), "out 3 0", AXIS);
    session.run(0.1).unwrap();
    println!("{}", state(&session, "U1"));
    assert!(codes(&session).contains(&"driver-short"), "{:?}", codes(&session));
    assert_eq!(state(&session, "U1")["off"], json!(true));
    // DIAG shows it.
    assert!(session.board.net_volts("DIAG").unwrap() > 3.2);
}

/// 2.8 A rms is above what the package can get rid of: 0.17 W + 2 * 0.17 ohm * (4 A)^2 at
/// 45 K/W is far over 150 C. The usual current stays cool.
#[test]
fn too_much_current_overheats_the_driver() {
    let settings = format!("{AXIS} U1.sense=20m M1.i=4");
    let mut session = board(&axis(GOOD), "out 3 0", &settings);
    session.run(4.0).unwrap();
    println!("{}", state(&session, "U1"));
    assert!(codes(&session).contains(&"driver-hot"), "{:?}", codes(&session));
    let mut session = board(&axis(GOOD), "out 3 0", AXIS);
    session.run(4.0).unwrap();
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// StallGuard falls when the axis gets heavy, long before a step is lost.
#[test]
fn stall_guard_feels_the_load() {
    let measure = |load: &str| {
        let script = format!("out 3 0\nout 2 1\nwait 5ms\n{}", pulses(1, 3200, 1600));
        let mut session = board(&axis(GOOD), &script, &format!("{AXIS} M1.at=50 M1.load={load}"));
        session.run(0.4).unwrap();
        println!("{} {}", state(&session, "U1"), state(&session, "M1"));
        assert_eq!(number(&session, "M1", "lost"), 0.0);
        (
            number(&session, "U1", "strain"),
            number(&session, "M1", "strain"),
            number(&session, "U1", "stall"),
        )
    };
    let (easy, easy_motor, high) = measure("0.02");
    let (hard, hard_motor, low) = measure("0.12");
    // The driver sees only voltage and current, the motor its own torque.
    close(easy, easy_motor, 0.1);
    close(hard, hard_motor, 0.1);
    assert!(high > low + 100.0, "{high} {low}");
}
