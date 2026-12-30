//! DS3231, PCF8563, serial EEPROMs and MCP4725, read and written by a scripted controller over
//! the real wires.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO5=P5 IO6=P6 IO8=SDA IO9=SCL\n";
const PULLS: &str = "R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\nR3 10k: 3V3 P5\nR4 10k: 3V3 P6\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// The parts, with the resistors of the bus and of the two read pins.
fn session(parts: &str, script: &[String]) -> Session {
    bare(&format!("{PULLS}{parts}"), script)
}

fn bare(parts: &str, script: &[String]) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.concat())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn act(session: &mut Session, name: &str, value: Value) {
    session
        .command(&json!({"part": "U2", "do": name, "value": value}))
        .unwrap();
}

fn log(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    let lines = lines.map(|line| line.text.trim_end().to_string());
    // The scripted chip also takes a fast square wave for serial bytes.
    lines.filter(|line| !line.starts_with("rx")).collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn quiet(session: &Session) {
    assert!(codes(session).is_empty(), "{:?}", session.board.findings);
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.volts(session.board.design.find(net).unwrap())
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

fn say(text: &str) -> String {
    format!("{text}\n")
}

const DS3231: &str = "U2 DS3231: VCC=3V3 GND=GND VBAT=GND SCL=SCL SDA=SDA ~{INT}/SQW=P5 32KHZ=P6";

#[test]
fn ds3231_month_and_year_ends_and_twelve_hours() {
    let mut session = session(
        DS3231,
        &[
            // As at power-on: interrupt mode, stop flag and 32 kHz.
            i2c(0x68, "w 0e r 2"),
            // 28 February 2024 23:59:59, a Wednesday.
            i2c(0x68, "w 00 59 59 23 04 28 02 24"),
            say("wait 1100ms"),
            i2c(0x68, "w 00 r 7"),
            // 28 February 2023: no leap day.
            i2c(0x68, "w 00 59 59 23 03 28 02 23"),
            say("wait 1100ms"),
            i2c(0x68, "w 00 r 7"),
            // 31 December 2099, 11:59:59 PM in the mode of 12 hours: the century bit changes.
            i2c(0x68, "w 00 59 59 71 05 31 12 99"),
            say("wait 1100ms"),
            i2c(0x68, "w 00 r 7"),
            // 30 April.
            i2c(0x68, "w 00 59 59 23 03 30 04 25"),
            say("wait 1100ms"),
            i2c(0x68, "w 00 r 7"),
        ],
    );
    session.run(4.6).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok 1c 88",
            "i2c ok",
            "i2c ok 00 00 00 05 29 02 24",
            "i2c ok",
            "i2c ok 00 00 00 04 01 03 23",
            "i2c ok",
            "i2c ok 00 00 52 06 01 81 00",
            "i2c ok",
            "i2c ok 00 00 00 04 01 05 25",
        ]
    );
    quiet(&session);
}

#[test]
fn ds3231_alarms_pull_the_pin_low_until_cleared() {
    let mut session = session(
        DS3231,
        &[
            say("in 5"),
            // 12:00:58; alarm 1 at second 00 of minute 01, alarm 2 every minute.
            i2c(0x68, "w 00 58 00 12 01 01 01 25"),
            i2c(0x68, "w 07 00 01 12 81"),
            i2c(0x68, "w 0b 80 80 80"),
            // Both flags cleared, only alarm 1 enabled.
            i2c(0x68, "w 0f 08"),
            i2c(0x68, "w 0e 05"),
            say("read 5"),
            say("until 5 0"),
            say("say alarm"),
            i2c(0x68, "w 0f r 1"),
            // Writing ones does not set or clear; zero clears.
            i2c(0x68, "w 0f 0b"),
            say("read 5"),
            i2c(0x68, "w 0f 08"),
            say("read 5"),
        ],
    );
    session.run(3.0).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "5=1",
            "alarm",
            // Both flags, although only the first one pulls.
            "i2c ok 0b",
            "i2c ok",
            "5=0",
            "i2c ok",
            "5=1",
        ]
    );
    let alarm = session
        .board
        .console
        .iter()
        .find(|line| line.text.trim_end() == "alarm");
    let at = alarm.unwrap().t as f64 * 1e-12;
    // Seconds were written at the start: 59 after one second, 00 after two.
    assert!((1.99..2.02).contains(&at), "{at}");
    quiet(&session);
}

#[test]
fn ds3231_square_waves_and_temperature() {
    let mut session = session(
        DS3231,
        &[
            say("in 5"),
            say("in 6"),
            say("wait 10ms"),
            // 32 kHz is on from the start.
            say("until 6 0\nuntil 6 1\nuntil 6 0\nsay fast"),
            // The temperature of power-on: 25 degrees.
            i2c(0x68, "w 11 r 2"),
            // 1 Hz square wave: low for the first half of a second.
            i2c(0x68, "w 0e 00"),
            i2c(0x68, "w 00 00"),
            say("read 5\nuntil 5 1\nsay high\nuntil 5 0\nsay low"),
            // 32 kHz off.
            i2c(0x68, "w 0f 00"),
            say("read 6"),
            // A conversion by CONV takes its time; then the new temperature is there.
            say("wait 100ms"),
            i2c(0x68, "w 0e 20"),
            i2c(0x68, "w 0e r 2"),
            say("wait 250ms"),
            i2c(0x68, "w 0e r 2"),
            i2c(0x68, "w 11 r 2"),
        ],
    );
    session.run(0.005).unwrap();
    act(&mut session, "temperature", json!(-10.25));
    session.run(2.0).unwrap();
    let lines = log(&session);
    let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
    assert_eq!(
        texts,
        [
            "fast",
            "i2c ok 19 00",
            "i2c ok",
            "i2c ok",
            "5=0",
            "high",
            "low",
            "i2c ok",
            "6=1",
            "i2c ok",
            "i2c ok 20 04",
            "i2c ok 00 00",
            // -10.25 degrees.
            "i2c ok f5 c0",
        ]
    );
    let at = |word: &str| {
        let line = session.board.console.iter().find(|line| line.text.trim_end() == word);
        line.unwrap().t as f64 * 1e-12
    };
    assert!((at("low") - at("high") - 0.5).abs() < 0.001);
    quiet(&session);
}

#[test]
fn ds3231_keeps_the_time_on_its_battery() {
    // VCC through a switch, a cell at VBAT.
    let parts = "SW1 Symbol=Switch:SW_SPST: 1=3V3 2=V\nR9 1k: V GND\nB1 3V Symbol=Simulation_SPICE:VDC: 1=BAT 2=GND\n\
                 U2 DS3231: VCC=V GND=GND VBAT=BAT SCL=SCL SDA=SDA INT/SQW=- 32KHZ=-";
    let script = [
        i2c(0x68, "w 00 r 1"),
        say("wait 100ms"),
        i2c(0x68, "w 00 00 30 12 01 01 01 25"),
        i2c(0x68, "w 0f 00"),
        say("wait 2s"),
        // VCC is away: no answer.
        i2c(0x68, "w 00 r 1"),
        say("wait 2s"),
        i2c(0x68, "w 00 r 3"),
        i2c(0x68, "w 0f r 1"),
    ];
    let mut session = session(parts, &script);
    let turn = |session: &mut Session, name: &str| {
        session.command(&json!({"part": "SW1", "do": name})).unwrap();
    };
    turn(&mut session, "press");
    session.run(1.0).unwrap();
    turn(&mut session, "release");
    session.run(2.0).unwrap();
    turn(&mut session, "press");
    session.run(2.0).unwrap();
    let lines = log(&session);
    assert_eq!(lines[3], "i2c failed", "{lines:?}");
    // Four seconds later, and the stop flag still clear.
    assert_eq!(lines[4..], ["i2c ok 04 30 12", "i2c ok 00"]);
    quiet(&session);
}

#[test]
fn ds3231_findings_for_an_open_battery_pin_and_the_supply() {
    let open = "U2 DS3231: VCC=3V3 GND=GND VBAT=NC SCL=SCL SDA=SDA INT/SQW=- 32KHZ=-";
    let mut first = session(open, &[say("wait 1ms")]);
    first.run(0.2).unwrap();
    assert_eq!(codes(&first), ["vbat-open"]);
    let flat = "B1 1.5V Symbol=Simulation_SPICE:VDC: 1=BAT 2=GND\n\
                U2 DS3231: VCC=3V3 GND=GND VBAT=BAT SCL=SCL SDA=SDA INT/SQW=- 32KHZ=-";
    let mut second = session(flat, &[say("wait 1ms")]);
    second.run(0.2).unwrap();
    assert_eq!(codes(&second), ["supply-low"]);
}

#[test]
fn ds3231_module_has_its_memory_pull_ups_and_cell() {
    let module = "M1 DS3231-Module: VCC=3V3 GND=GND SCL=SCL SDA=SDA SQW=P5 32K=-";
    let mut session = bare(
        &format!("R3 10k: 3V3 P6\n{module}"),
        &[
            say("wait 1ms"),
            i2c(0x68, "w 0e r 2"),
            i2c(0x57, "w 00 10 ab"),
            say("wait 6ms"),
            i2c(0x57, "w 00 10 r 1"),
        ],
    );
    session.run(0.05).unwrap();
    assert_eq!(log(&session), ["i2c ok 1c 88", "i2c ok", "i2c ok ab"]);
    quiet(&session);
}

#[test]
fn pcf8563_time_flag_alarm_and_timer() {
    let parts = "U2 PCF8563: VDD=3V3 VSS=GND SCL=SCL SDA=SDA INT=P5 CLKOUT=P6 OSCI=X1 OSCO=X2";
    let mut session = session(
        parts,
        &[
            say("in 5"),
            say("in 6"),
            // The voltage-low flag is up at power-on.
            i2c(0x51, "w 02 r 1"),
            // 32 kHz at CLKOUT from the start.
            say("until 6 0\nuntil 6 1\nsay clock"),
            // 28 February 2024 23:59:59, Wednesday is 3.
            i2c(0x51, "w 02 59 59 23 28 03 02 24"),
            say("wait 1100ms"),
            i2c(0x51, "w 02 r 7"),
            // 31 December 2099.
            i2c(0x51, "w 02 59 59 23 31 04 12 99"),
            say("wait 1100ms"),
            i2c(0x51, "w 02 r 7"),
            // Alarm at minute 01, its interrupt on.
            i2c(0x51, "w 02 58 00"),
            i2c(0x51, "w 09 01"),
            i2c(0x51, "w 01 02"),
            say("read 5\nuntil 5 0\nsay alarm"),
            i2c(0x51, "w 01 r 1"),
            i2c(0x51, "w 01 02"),
            say("read 5"),
            // Timer: 32 ticks of 64 Hz, its flag pulls the pin.
            i2c(0x51, "w 01 01"),
            i2c(0x51, "w 0f 20"),
            i2c(0x51, "w 0e 81"),
            say("say armed\nwait 250ms"),
            i2c(0x51, "w 0f r 1"),
            say("until 5 0\nsay expired"),
            i2c(0x51, "w 01 r 1"),
            // After STOP the first second comes early, the next in full.
            i2c(0x51, "w 00 20 00 01"),
            i2c(0x51, "w 00 00"),
            say("wait 500ms"),
            i2c(0x51, "w 02 r 1"),
            say("wait 20ms"),
            i2c(0x51, "w 02 r 1"),
            say("wait 900ms"),
            i2c(0x51, "w 02 r 1"),
        ],
    );
    session.run(8.0).unwrap();
    let lines = log(&session);
    let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
    assert_eq!(
        texts,
        [
            "i2c ok 80",
            "clock",
            "i2c ok",
            "i2c ok 00 00 00 29 04 02 24",
            "i2c ok",
            "i2c ok 00 00 00 01 05 81 00",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "5=1",
            "alarm",
            "i2c ok 0a",
            "i2c ok",
            "5=1",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "armed",
            "i2c ok 10",
            "expired",
            "i2c ok 05",
            "i2c ok",
            "i2c ok",
            "i2c ok 01",
            "i2c ok 02",
            "i2c ok 02",
        ]
    );
    let at = |word: &str| {
        let line = session.board.console.iter().find(|line| line.text.trim_end() == word);
        line.unwrap().t as f64 * 1e-12
    };
    assert!(
        (at("expired") - at("armed") - 0.5).abs() < 0.002,
        "{}",
        at("expired") - at("armed")
    );
    quiet(&session);
}

#[test]
fn eeproms_of_every_size_wrap_their_pages_and_are_busy_while_writing() {
    for (name, size, page) in [
        ("AT24C32", 4096, 32),
        ("24LC64", 8192, 32),
        ("AT24C128", 16384, 64),
        ("AT24C256", 32768, 64),
    ] {
        let parts = format!("U2 {name}: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=3V3 A2=GND WP=P6");
        let last = page - 2;
        let mut session = session(
            &parts,
            &[
                say("out 6 0"),
                // Three bytes from two before the end of the first page: the third goes to 0.
                i2c(0x52, &format!("w 00 {last:02x} 11 22 33")),
                i2c(0x52, "w 00 00"),
                say("wait 4ms"),
                i2c(0x52, "w 00 00"),
                say("wait 2ms"),
                i2c(0x52, &format!("w 00 {last:02x} r 3")),
                i2c(0x52, "w 00 00 r 1"),
                // Addresses past the end fold back.
                i2c(0x52, &format!("w {:02x} 00 r 1", size >> 8)),
                // WP high: taken but not written.
                say("out 6 1"),
                i2c(0x52, "w 00 00 44"),
                i2c(0x52, "w 00 00 r 1"),
            ],
        );
        session.run(0.03).unwrap();
        assert_eq!(
            log(&session),
            [
                "i2c ok",
                "i2c failed",
                "i2c failed",
                "i2c ok 11 22 ff",
                "i2c ok 33",
                "i2c ok 33",
                "i2c ok",
                "i2c ok 33",
            ],
            "{name}"
        );
        quiet(&session);
    }
}

#[test]
fn two_memories_with_other_address_pins_do_not_clash() {
    let parts = "U2 AT24C32: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND\n\
                 U3 AT24C32: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=3V3 A1=GND A2=GND WP=GND";
    let mut session = session(parts, &[say("wait 1ms")]);
    session.run(0.05).unwrap();
    quiet(&session);
}

const DAC: &str = "U2 MCP4725A0T: VDD=3V3 VSS=GND SCL=SCL SDA=SDA VOUT=OUT A0=GND\nR9 10k: OUT GND";

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual} instead of {expected}");
}

#[test]
fn mcp4725_voltages_fast_write_rails_and_power_down() {
    let mut session = session(
        DAC,
        &[
            say("wait 10ms"),
            // Fast write: a quarter of 3.3 V.
            i2c(0x60, "w 04 00"),
            say("wait 10ms"),
            // Full scale stops below the supply, zero above ground.
            i2c(0x60, "w 0f ff"),
            say("wait 10ms"),
            i2c(0x60, "w 00 00"),
            say("wait 10ms"),
            // Power-down with 1 kohm, against a source of current below.
            i2c(0x60, "w 18 00"),
            i2c(0x60, "r 3"),
            say("wait 10ms"),
            // Write DAC register: 0x800 again, normal mode.
            i2c(0x60, "w 40 80 00"),
        ],
    );
    let at = |session: &mut Session, seconds: f64| {
        session.run(seconds).unwrap();
        volts(session, "OUT")
    };
    // Factory default: half of the supply, behind 1 ohm and into 10 kohm.
    near(at(&mut session, 0.005), 1.65, 0.001);
    near(at(&mut session, 0.01), 0.825, 0.001);
    near(at(&mut session, 0.01), 3.26, 0.001);
    near(at(&mut session, 0.01), 0.01, 0.001);
    near(at(&mut session, 0.01), 0.0, 0.001);
    near(at(&mut session, 0.01), 1.65, 0.001);
    assert_eq!(log(&session)[4..5], ["i2c ok c2 80 00"]);
    assert_eq!(session.states()["U2"]["code"], 0x800);
    quiet(&session);
}

#[test]
fn mcp4725_eeprom_write_is_busy_and_general_call_reloads() {
    let mut session = session(
        DAC,
        &[
            // 0xc00 into the DAC register and the EEPROM.
            i2c(0x60, "w 60 c0 00"),
            i2c(0x60, "r 5"),
            // Ignored while it writes.
            i2c(0x60, "w 04 00"),
            say("wait 60ms"),
            i2c(0x60, "r 5"),
            // Another value in the register only, then the general call reset.
            i2c(0x60, "w 01 00"),
            i2c(0x60, "r 3"),
            i2c(0x00, "w 06"),
            i2c(0x60, "r 3"),
        ],
    );
    session.run(0.1).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok",
            "i2c ok 40 c0 00 0c 00",
            "i2c ok",
            "i2c ok c0 c0 00 0c 00",
            "i2c ok",
            "i2c ok c0 10 00",
            "i2c ok",
            "i2c ok c0 c0 00",
        ]
    );
    near(volts(&session, "OUT"), 2.475, 0.001);
    quiet(&session);
}

#[test]
fn mcp4725_findings_and_the_breakout_module() {
    let open = "U2 MCP4725A0T: VDD=3V3 VSS=GND SCL=SCL SDA=SDA VOUT=OUT A0=NC\nR9 10k: OUT GND";
    let mut first = session(open, &[say("wait 1ms")]);
    first.run(0.1).unwrap();
    assert_eq!(codes(&first), ["addr-open"]);
    // Half of 3.3 V into 47 ohm is more than the output gives.
    let heavy = DAC.replace("R9 10k", "R9 47");
    let mut second = session(&heavy, &[say("wait 1ms")]);
    second.run(0.1).unwrap();
    assert_eq!(codes(&second), ["over-current"]);
    let module = "U2 MCP4725-Module: VCC=3V3 GND=GND SCL=SCL SDA=SDA OUT=OUT\nR9 10k: OUT GND";
    let mut third = bare(module, &[say("wait 1ms"), i2c(0x62, "w 08 00"), say("wait 1ms")]);
    third.run(0.05).unwrap();
    assert_eq!(log(&third), ["i2c ok"]);
    near(volts(&third, "OUT"), 1.65, 0.001);
    quiet(&third);
}
