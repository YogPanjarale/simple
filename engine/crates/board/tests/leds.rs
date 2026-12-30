//! HT16K33, MPR121, APA102/SK9822 and TLC5947, driven over the real wires by a scripted controller.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(parts).unwrap(), &side, &no_chips).unwrap()
}

fn answers(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines
        .map(|line| line.text.trim_end().to_string())
        .filter(|line| line != "i2c ok" && !line.starts_with("rx"))
        .collect()
}

/// Without what the scripted chip itself says: it is a 3.3 V model, here also used on 5 V.
fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    let told = findings.filter(|finding| finding.code != "console" && !finding.message.contains("U1 takes at most"));
    told.map(|finding| finding.code).collect()
}

fn state(session: &Session, part: &str) -> Value {
    session.states()[part].clone()
}

/// Current through a 1 ohm resistor between two nets.
fn sensed(session: &Session, from: &str, to: &str) -> f64 {
    session.board.net_volts(from).unwrap() - session.board.net_volts(to).unwrap()
}

fn near(actual: f64, expected: f64, within: f64) {
    assert!((actual - expected).abs() < within, "{actual} instead of {expected}");
}

/// A controller and an I2C bus at 5 V; R3 carries the supply current of the part.
const I2C5: &str = "V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
                    U1 script: VDD=5V GND=GND IO8=SDA IO9=SCL IO5=INT\n\
                    R1 4.7k: 5V SDA\nR2 4.7k: 5V SCL\nR3 1: 5V VM\n";

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

fn ht16k33(value: &str, commands: &[&str]) -> Session {
    let parts = format!("{I2C5}U2 {value}: VCC=VM GND=GND SCL=SCL SDA=SDA");
    let script: String = commands
        .iter()
        .map(|command| i2c(0x70, &format!("w {command}")))
        .collect();
    let mut session = session(&parts, &script);
    session.run(0.01).unwrap();
    session
}

#[test]
fn an_8x8_backpack_shows_its_ram_and_draws_for_its_lit_leds() {
    // Row 0: all eight; row 1: the dot that the library sends as bit 7, column 0.
    let session = ht16k33("HT16K33-8x8", &["21", "81", "e7", "00 ff 00 80 00 00*12"]);
    let state = state(&session, "U2");
    assert_eq!(state["kind"], "matrix");
    assert_eq!(state["picture"][0], "########");
    assert_eq!(state["picture"][1], "#.......");
    assert_eq!(state["duty"], json!([0.5]));
    // 9 LEDs, 25 mA each for 8 of 16 steps of 64 us in a frame of 9 x 1056 us, and the chip.
    near(sensed(&session, "5V", "VM"), 1e-3 + 9.0 * 25e-3 * 512.0 / 9504.0, 2e-4);
    assert_eq!(session.picture("U2").unwrap().width, 48);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn four_digits_with_their_colon_and_fourteen_segments() {
    // "12:34" as the usual library writes it: digits at 0, 2, 6 and 8, the colon at 4.
    let session = ht16k33("HT16K33-7SEG", &["21", "81", "ef", "00 06 00 5b 00 02 00 4f 00 66 00"]);
    let shown = state(&session, "U2");
    assert_eq!(shown["segments"], json!([0x06, 0x5b, 0x4f, 0x66]));
    assert_eq!(shown["colon"], true);
    // "12.34": the point belongs to the second digit and is no colon.
    let session_with_point = ht16k33("HT16K33-7SEG", &["21", "81", "ef", "00 06 00 db 00 00 00 4f 00 66 00"]);
    let shown = state(&session_with_point, "U2");
    assert_eq!(shown["segments"], json!([0x06, 0xdb, 0x4f, 0x66]));
    assert_eq!(shown["colon"], false);
    assert_eq!(
        (shown["on"].as_bool(), shown["brightness"].as_u64()),
        (Some(true), Some(7))
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    // "A" of the alphanumeric font, 0x00f7, at the first place.
    let session = ht16k33("HT16K33-14SEG", &["21", "81", "00 f7 00"]);
    assert_eq!(state(&session, "U2")["segments"], json!([0xf7, 0, 0, 0]));
    assert_eq!(session.picture("U2").unwrap().height, 32);
}

#[test]
fn data_before_the_oscillator_runs_is_lost() {
    let session = ht16k33("HT16K33-16x8", &["81", "00 ff ff"]);
    assert_eq!(state(&session, "U2")["picture"][0], "................");
    assert_eq!(codes(&session), ["ht16k33-standby"]);
}

#[test]
fn a_display_blinks_and_reads_back() {
    let parts = format!("{I2C5}U2 HT16K33-8x8: VCC=VM GND=GND SCL=SCL SDA=SDA");
    // 2 Hz: half a second a period.
    let script = [
        i2c(0x70, "w 21"),
        i2c(0x70, "w 00 ff"),
        i2c(0x70, "w 83"),
        i2c(0x70, "w 00 r 2"),
    ]
    .concat();
    let mut session = session(&parts, &script);
    session.run(0.1).unwrap();
    assert_eq!(answers(&session), ["i2c ok ff 00"]);
    assert_eq!(state(&session, "U2")["picture"][0], "########");
    session.run(0.3).unwrap();
    assert_eq!(state(&session, "U2")["picture"][0], "........");
    session.run(0.2).unwrap();
    assert_eq!(state(&session, "U2")["picture"][0], "########");
}

#[test]
fn a_bare_ht16k33_multiplexes_the_leds_on_its_pins() {
    let parts = format!(
        "{I2C5}U2 HT16K33: VDD=VM VSS=GND SCL=SCL SDA=SDA ROW0=A ROW1=B COM0=K\n\
         D1 RED Symbol=Device:LED Rating=2V/30mA: K=K A=A\nD2 RED Symbol=Device:LED Rating=2V/30mA: K=K A=B"
    );
    // Dot 0 of common 0, at full dimming.
    let script = [i2c(0x70, "w 21"), i2c(0x70, "w 81"), i2c(0x70, "w 00 01 00")].concat();
    let mut session = session(&parts, &script);
    session.run(0.005).unwrap();
    let (mut lit, mut other, samples) = (0, 0, 400);
    let mut peak = 0.0f64;
    for _ in 0..samples {
        session.run(0.000_095_04).unwrap();
        let snapshot = session.snapshot();
        let amps = |led: &str| snapshot["parts"][led]["amps"].as_f64().unwrap();
        if amps("D1") > 1e-3 {
            lit += 1;
        }
        other += usize::from(amps("D2") > 1e-3);
        peak = peak.max(amps("D1"));
    }
    near(peak, 25e-3, 1.5e-3);
    // One slot of nine, for 1024 of its 1056 us.
    near(f64::from(lit) / f64::from(samples), 1024.0 / 9504.0, 0.01);
    assert_eq!(other, 0);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

const I2C3: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                    U1 script: VDD=3V3 GND=GND IO5=IRQ IO8=SDA IO9=SCL\n\
                    R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\nR3 4.7k: 3V3 IRQ\n";
const TOUCH: &str = "U2 MPR121: VDD=3V3 VSS=GND SCL=SCL SDA=SDA ADDR=GND IRQ=IRQ ELE0=E0 ELE1=E1 ELE2=E2\n\
                     J1 touchpads Symbol=Connector:Conn_01x02: 1=E0 2=E1";

fn touch_session(script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    side.parts
        .insert("J1".into(), BTreeMap::from([("kind".into(), "touchpads".into())]));
    Session::new(Design::from_text(&format!("{I2C3}{TOUCH}")).unwrap(), &side, &no_chips).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str, value: &str) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

/// Thresholds 12 and 6 for three electrodes, then run.
fn begin() -> String {
    [
        i2c(0x5a, "w 80 63"),
        i2c(0x5a, "w 41 0c 06 0c 06 0c 06"),
        i2c(0x5a, "w 5e 83"),
    ]
    .concat()
}

#[test]
fn a_finger_on_a_touch_pad_pulls_irq_until_the_status_is_read() {
    let script = [
        begin(),
        "in 5\nwait 200ms\nread 5\n".into(),
        "until 5 0\nsay irq\n".into(),
        i2c(0x5a, "w 00 r 2"),
        "wait 1ms\nread 5\n".into(),
        "until 5 0\n".into(),
        i2c(0x5a, "w 00 r 2"),
    ]
    .concat();
    let mut session = touch_session(&script);
    session.run(0.3).unwrap();
    assert_eq!(answers(&session), ["5=1"]);
    act(&mut session, "J1", "touch", "2");
    session.run(0.2).unwrap();
    assert_eq!(state(&session, "U2")["touched"], json!([1]));
    act(&mut session, "J1", "release", "2");
    session.run(0.2).unwrap();
    assert_eq!(answers(&session), ["5=1", "irq", "i2c ok 02 00", "5=1", "i2c ok 00 00"]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_touch_can_be_set_on_the_chip_and_shows_in_the_data() {
    let script = [
        begin(),
        "wait 200ms\n".into(),
        i2c(0x5a, "w 00 r 2"),
        i2c(0x5a, "w 08 r 2"),
    ]
    .concat();
    let mut session = touch_session(&script);
    act(&mut session, "U2", "touch", "E2");
    session.run(0.3).unwrap();
    // 700 - 100 counts.
    assert_eq!(answers(&session), ["i2c ok 04 00", "i2c ok 58 02"]);
}

#[test]
fn mistakes_with_the_mpr121_are_told() {
    let run = |script: String| {
        let mut session = touch_session(&script);
        act(&mut session, "J1", "touch", "1");
        session.run(0.3).unwrap();
        codes(&session)
    };
    let never_started = ["wait 100ms\n".to_string(), i2c(0x5a, "w 00 r 2")].concat();
    assert_eq!(run(never_started), ["mpr121-stopped"]);
    assert_eq!(run(i2c(0x5a, "w 5e 8c")), ["mpr121-threshold"]);
    let late = [begin(), i2c(0x5a, "w 41 20")].concat();
    assert_eq!(run(late), ["mpr121-run-mode"]);
    // 5 V on a chip for 3.6 V at most.
    let parts = "V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nU2 MPR121: VDD=5V VSS=GND SCL=- SDA=-";
    let mut session = session(parts, "");
    session.run(0.01).unwrap();
    assert!(
        codes(&session)
            .iter()
            .any(|code| *code == "supply-range" || code.contains("supply")),
        "{:?}",
        codes(&session)
    );
}

/// DI on P3, CI on P2; the strip's supply through 1 ohm.
const STRIP: &str = "V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
                     U1 script: VDD=5V GND=GND IO2=CI IO3=DI\nR3 1: 5V VM\n";

fn frames(pixels: usize, value: &str, bytes: &str) -> Session {
    let parts = format!("{STRIP}D1 {value} Sim.Params=pixels={pixels}: VCC=VM GND=GND DI=DI CI=CI");
    let script = format!("out 2 0\nwait 1ms\nspi 2 3 6 0 1M {bytes}\n");
    let mut session = session(&parts, &script);
    session.run(0.05).unwrap();
    session
}

#[test]
fn an_apa102_strip_takes_colours_and_brightness() {
    // Red at full brightness, white at 15 of 31, and the end frame.
    let session = frames(2, "APA102", "00*4 ff 00 00 ff ef ff ff ff ff*4");
    let shown = state(&session, "D1");
    assert_eq!(shown["kind"], "rgb");
    assert_eq!(shown["leds"], json!([[255, 0, 0], [123, 123, 123]]));
    // 1 mA each, one colour of 20 mA and three at 123 of 255.
    near(
        sensed(&session, "5V", "VM"),
        2e-3 + 20e-3 * (255.0 + 3.0 * 123.0) / 255.0,
        5e-4,
    );
    assert_eq!(session.picture("D1").unwrap().width, 16);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn without_an_end_frame_the_last_leds_stay_dark() {
    let session = frames(3, "APA102", "00*4 ff 00 00 ff ff 00 00 ff ff 00 00 ff");
    assert_eq!(
        state(&session, "D1")["leds"],
        json!([[255, 0, 0], [255, 0, 0], [0, 0, 0]])
    );
    assert_eq!(codes(&session), ["end-frame"]);
    let session = frames(3, "APA102", "ff 00 00 ff");
    assert_eq!(codes(&session), ["no-start-frame"]);
}

#[test]
fn an_sk9822_shows_at_the_next_start_frame() {
    let session = frames(2, "SK9822", "00*4 ff 00 00 ff ff 00 00 ff ff*4");
    assert_eq!(state(&session, "D1")["leds"], json!([[0, 0, 0], [0, 0, 0]]));
    assert_eq!(codes(&session), ["not-latched"]);
    let session = frames(2, "SK9822", "00*4 ff 00 00 ff ff 00 00 ff 00*4 00");
    assert_eq!(state(&session, "D1")["leds"], json!([[255, 0, 0], [255, 0, 0]]));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_second_strip_gets_what_the_first_passes_on() {
    let parts =
        format!("{STRIP}D1 APA102: VCC=VM GND=GND DI=DI CI=CI DO=D2 CO=C2\nD2 APA102: VCC=VM GND=GND DI=D2 CI=C2");
    let script = "out 2 0\nwait 1ms\nspi 2 3 6 0 1M 00*4 ff ff 00 00 ff 00 ff 00 ff*4\n";
    let mut session = session(&parts, script);
    session.run(0.05).unwrap();
    assert_eq!(state(&session, "D1")["rgb"], json!([0, 0, 255]));
    assert_eq!(state(&session, "D2")["rgb"], json!([0, 255, 0]));
}

/// SIN on P3, SCLK on P2, XLAT on P4, BLANK on P5; an LED on OUT0 and on OUT23.
fn tlc(resistor: &str, bytes: &str) -> Session {
    let parts = format!(
        "V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         U1 script: VDD=5V GND=GND IO2=SCK IO3=SIN IO4=LAT IO5=BLANK\n\
         U2 TLC5947: VCC=5V GND=GND SIN=SIN SCLK=SCK XLAT=LAT BLANK=BLANK IREF=IREF OUT0=A OUT23=B\n\
         R1 {resistor}: IREF GND\n\
         D1 RED Symbol=Device:LED: K=A A=5V\nD2 RED Symbol=Device:LED: K=B A=5V"
    );
    let script =
        format!("out 5 1\nout 4 0\nout 2 0\nwait 1ms\nspi 2 3 6 0 1M {bytes}\nout 4 1\nwait 1us\nout 4 0\nout 5 0\n");
    let mut session = session(&parts, &script);
    session.run(0.02).unwrap();
    session
}

#[test]
fn a_tlc5947_sinks_what_iref_and_the_grey_value_say() {
    // Output 23 full on, output 0 at a quarter (0x400), sent from output 23 down.
    let mut session = tlc("3k", "ff f0 00*32 04 00");
    let snapshot = session.snapshot();
    let amps = |led: &str| snapshot["parts"][led]["amps"].as_f64().unwrap();
    let full = 41.0 * 1.2 / 3000.0;
    near(amps("D2"), full, 5e-4);
    near(amps("D1"), full * 1024.0 / 4095.0, 2e-4);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_tlc5947_tells_of_its_resistor_and_of_a_short_latch() {
    // The 1 kOhm resistor also drives the LED beyond its own rating.
    assert_eq!(codes(&tlc("1k", "ff f0 00*34")), ["iref-current", "over-current"]);
    assert_eq!(codes(&tlc("3k", "ff f0")), ["xlat-short"]);
    assert_eq!(codes(&tlc("3k: SPARE GND //", "ff f0 00*34")), ["iref-open"]);
}
