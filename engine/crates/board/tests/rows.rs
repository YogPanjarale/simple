//! Parts that take rows of bits end up as they do with every edge of the clock.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     V3 4.5V Symbol=Simulation_SPICE:VDC: 1=4V5 2=GND\n\
                     U1 script: VDD=VDD GND=GND IO2=SCK IO3=MOSI IO4=CS IO5=DC IO6=ST IO7=MISO\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// The parts, and the net that feeds the script and so sets its high level.
fn session(parts: &str, script: &str, supply: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    // The LED module has no rule of its own.
    if parts.contains("MAX7219") {
        side.parts
            .insert("U2".into(), BTreeMap::from([("kind".into(), "max7219".into())]));
    }
    Session::new(
        Design::from_text(&format!(
            "{}{parts}",
            POWER.replace("VDD=VDD", &format!("VDD={supply}"))
        ))
        .unwrap(),
        &side,
        &no_chips,
    )
    .unwrap()
}

/// Runs the script both ways and asks that nobody can tell, but for the moments it took.
fn compare(parts: &str, script: &str, supply: &str) -> Session {
    let mut both = [session(parts, script, supply), session(parts, script, supply)];
    both[0].board.set_exact(true);
    for step in 0..10 {
        for session in &mut both {
            session.run(0.004).unwrap();
        }
        let [exact, rows] = &both;
        assert_eq!(exact.states(), rows.states(), "step {step}: {parts}");
        let pictures = [exact, rows].map(|session| session.board.picture("U2").map(|picture| picture.rgb));
        assert!(pictures[0] == pictures[1], "picture at step {step}");
    }
    let seen = |session: &Session| {
        let console = session.board.console.iter().map(|line| (line.t, line.text.clone()));
        (console.collect::<Vec<_>>(), format!("{:?}", session.board.findings))
    };
    assert_eq!(seen(&both[0]), seen(&both[1]));
    let [exact, rows] = [&both[0], &both[1]].map(|session| session.board.work().moments);
    println!("{rows} moments instead of {exact}");
    let [_, rows_session] = both;
    assert!(rows * 3 < exact, "{rows} moments instead of {exact}");
    rows_session
}

fn repeated(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!(" {byte:02x}")).collect()
}

/// A command and its parameters, with the D/C pin of the display.
fn command(command: u8, parameters: &[u8]) -> String {
    let mut script = format!("out 5 0\nspiout 2 3 0 4M {command:02x}\n");
    if !parameters.is_empty() {
        script += &format!("out 5 1\nspiout 2 3 0 4M{}\n", repeated(parameters));
    }
    script
}

#[test]
fn a_st7735_shows_the_same() {
    let part = "U2 ST7735: VCC=3V3 GND=GND CS=CS DC=DC SCK=SCK SDA=MOSI";
    let pixels: Vec<u8> = (0..400).map(|i| (i * 7) as u8).collect();
    let script = ["out 4 0\n".into(), command(0x11, &[]), "wait 6ms\n".into()].concat()
        + &command(0x29, &[])
        + &command(0x3a, &[5])
        + &command(0x2a, &[0, 10, 0, 29])
        + &command(0x2b, &[0, 10, 0, 19])
        + &command(0x2c, &pixels)
        + "out 4 1\n";
    let session = compare(part, &script, "3V3");
    assert!(
        session.board.picture("U2").unwrap().rgb.iter().any(|&byte| byte != 0),
        "nothing was drawn"
    );
}

#[test]
fn a_flash_keeps_the_same() {
    let part = "U2 W25Q16JVSS: CS=CS DO=MISO WP=3V3 GND=GND DI=MOSI CLK=SCK HOLD=3V3 VCC=3V3";
    let data: Vec<u8> = (0..200).map(|i| (i * 11 + 3) as u8).collect();
    // The clock rests at its level before the flash is selected.
    let frame = |mode: u8, bytes: &str| {
        format!("spiout 2 3 {mode} 4M\nwait 1us\nout 4 0\nspiout 2 3 {mode} 4M {bytes}\nwait 1us\nout 4 1\nwait 1us\n")
    };
    // Both modes that sample at rising edges; what is read back goes bit by bit.
    let script = String::from("out 4 1\nwait 1ms\n")
        + &frame(0, "06")
        + &frame(0, &format!("02 00 01 00{}", repeated(&data)))
        + "wait 1ms\n"
        + &frame(3, "06")
        + &frame(3, "02 00 02 00 de ad be ef")
        + "wait 1ms\nspiout 2 3 0 4M\nwait 1us\nout 4 0\nspi 2 3 7 0 4M 03 00 01 00 00 00 00 00\nout 4 1\nwait 1us\n\
           out 4 0\nspi 2 3 7 0 4M 03 00 02 00 00 00 00 00\nout 4 1\n";
    let session = compare(part, &script, "3V3");
    let text: String = session.board.console.iter().map(|line| line.text.as_str()).collect();
    assert!(text.contains("03 0e 19 24") && text.contains("de ad be ef"), "{text}");
}

#[test]
fn a_shift_register_holds_the_same() {
    let outputs: String = (0..8).map(|k| format!(" Q{k}=N{k}")).collect();
    let part = format!("U2 74HC595: VCC=3V3 GND=GND DS=MOSI SHCP=SCK STCP=ST MR=3V3 OE=GND{outputs}");
    let script: String = [0xa5u8, 0x3c, 0x81, 0x7e]
        .iter()
        .map(|byte| format!("spiout 2 3 0 4M 00 {byte:02x}\nout 6 1\nwait 1us\nout 6 0\nwait 1ms\n"))
        .collect();
    let session = compare(&part, &script, "3V3");
    assert_eq!(session.states()["U2"]["held"], 0x7e);
}

#[test]
fn more_parts_take_the_same() {
    let bytes: Vec<u8> = (0..64).map(|i| (i * 13 + 1) as u8).collect();
    let max = "U2 MAX7219: VCC=4V5 GND=GND DIN=MOSI CLK=SCK CS=CS";
    let script = String::from("out 4 1\nwait 1ms\n")
        + &[[0x0cu8, 1], [0x0b, 7], [1, 0x55], [2, 0x0f]]
            .iter()
            .map(|word| format!("out 4 0\nspiout 2 3 0 4M{}\nout 4 1\nwait 1us\n", repeated(word)))
            .collect::<String>();
    compare(max, &script, "3V3");
    let leds = "U2 APA102: VCC=4V5 GND=GND DI=MOSI CI=SCK";
    let frames = format!(
        "wait 1ms\nspiout 2 3 0 4M 00 00 00 00 ff 10 20 30{}\n",
        repeated(&bytes)
    );
    compare(leds, &frames, "3V3");
    let oled = "U2 SSD1306: VCC=3V3 GND=GND CS=CS DC=DC SCK=SCK MOSI=MOSI";
    let screen = String::from("out 4 0\n")
        + &command(0x8d, &[])
        + "out 5 0\nspiout 2 3 0 4M 14 af\n"
        + &format!("out 5 1\nspiout 2 3 0 4M{}\nout 4 1\n", repeated(&bytes));
    compare(oled, &screen, "3V3");
}
