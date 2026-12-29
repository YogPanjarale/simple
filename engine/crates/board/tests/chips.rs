//! Real microcontroller firmware on electrical board connections.

use board::{Design, Session, Sidecar, Status};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::MS;
use std::collections::BTreeMap;

fn rom_present() -> bool {
    let rom = concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf");
    let present = std::path::Path::new(rom).is_file();
    if !present {
        eprintln!("skipped: the RP2040 boot ROM is not installed");
    }
    present
}

fn session(text: &str) -> Option<Session> {
    rom_present().then(|| configured(text, &Sidecar::default()))
}

fn configured(text: &str, side: &Sidecar) -> Session {
    Session::new(Design::from_text(text).unwrap(), side, &board::chips::registry).unwrap()
}

fn load_rp2(session: &mut Session, program: &str) {
    let bytes = std::fs::read(format!("{}/../rp2/fixtures/{program}.elf", env!("CARGO_MANIFEST_DIR"))).unwrap();
    session.board.load("U1", &elf::elf(&bytes).unwrap()).unwrap();
}

fn load_handheld(session: &mut Session) {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/handheld.elf")).unwrap();
    session.board.load("U1", &elf::elf(&bytes).unwrap()).unwrap();
}

fn load_esp(session: &mut Session) {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/uart-c3.bin")).unwrap();
    session.board.load("U2", &elf::raw(&bytes, 0)).unwrap();
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}, tolerance {tolerance}"
    );
}

fn amps(session: &mut Session, part: &str) -> f64 {
    session.states()[part]["amps"].as_f64().unwrap()
}

fn no_errors(session: &Session) {
    let errors: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

fn expected_led_amps() -> f64 {
    let thermal = 1.380649e-23 / 1.602176634e-19 * 300.15;
    let emission = 1.8_f64;
    let saturation = 0.02 / (2.0 / (emission * thermal)).exp();
    // The default 4 mA GPIO driver has 0.5 V / 4 mA = 125 ohm. Its reset-state
    // pull holds the low level through 65 kohm, in parallel with the LED branch.
    let residual = |amps: f64| {
        let led = emission * thermal * (amps / saturation + 1.0).ln() + amps * 330.0;
        led + 125.0 * (amps + led / 65_000.0) - 3.3
    };
    let (mut low, mut high) = (0.0, 0.02);
    for _ in 0..80 {
        let middle = (low + high) / 2.0;
        if residual(middle) > 0.0 {
            high = middle;
        } else {
            low = middle;
        }
    }
    (low + high) / 2.0
}

fn wait_for_led(session: &mut Session, on: bool) {
    for _ in 0..80 {
        if (amps(session, "D1") > 1e-4) == on {
            return;
        }
        session.run(0.005).unwrap();
    }
    panic!(
        "LED did not turn {} by {} ms",
        if on { "on" } else { "off" },
        session.board.t / MS
    );
}

#[test]
fn rp2040_blinks_led_with_hand_calculated_current() {
    const DESIGN: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND GPIO25=LED\n\
R1 330: LED A\n\
D1 RED Rating=2V_20mA Symbol=Device:LED: A=A K=GND";
    if !rom_present() {
        return;
    }
    let mut side = Sidecar::default();
    side.parts
        .insert("D1".into(), BTreeMap::from([("f".into(), "2@20m".into())]));
    let mut session = configured(DESIGN, &side);
    load_rp2(&mut session, "blink");

    let expected = expected_led_amps();
    for on in [true, false, true] {
        wait_for_led(&mut session, on);
        let actual = amps(&mut session, "D1");
        close(actual, if on { expected } else { 0.0 }, if on { 2e-7 } else { 1e-12 });
    }
    no_errors(&session);
}

#[test]
fn rp2040_button_uart_is_echoed_by_esp32c3_over_wires() {
    const DESIGN: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND GPIO0=RP_TX GPIO1=ESP_TX GPIO2=BUTTON\n\
U2 ESP32-C3: 3V3=3V3 GND=GND EN=EN GPIO5=RP_TX GPIO4=ESP_TX GPIO9=BOOT GPIO8=BOOT2\n\
U3 script: VDD=3V3 GND=GND IO1=RP_TX IO2=ESP_TX\n\
R1 10k: 3V3 EN\n\
R2 10k: 3V3 BOOT\n\
R3 10k: 3V3 BOOT2\n\
R4 10k: 3V3 BUTTON\n\
SW1 PTS645: 1=BUTTON 2=GND";
    if !rom_present() {
        return;
    }
    let mut side = Sidecar::default();
    side.parts.insert(
        "U3".into(),
        BTreeMap::from([(
            "script".into(),
            "uarton 1 115200\nuarton 2 115200\nin 1\nin 2\nwait 3s".into(),
        )]),
    );
    side.parts
        .insert("SW1".into(), BTreeMap::from([("bounce".into(), "0".into())]));
    let mut session = configured(DESIGN, &side);
    load_rp2(&mut session, "hello_gpio_irq");
    load_esp(&mut session);
    session.run(1.2).unwrap();
    let first = session.board.console.len();

    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.08).unwrap();
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.08).unwrap();

    let heard = |pin: u8| {
        session.board.console[first..]
            .iter()
            .filter(|line| line.part == "U3")
            .filter_map(|line| line.text.strip_prefix(&format!("rx{pin} [")))
            .flat_map(|line| {
                line.trim_end_matches("]\n")
                    .split_whitespace()
                    .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let expected = b"GPIO 2 EDGE_FALL\r\nGPIO 2 EDGE_RISE\r\n";
    assert_eq!(heard(1), expected, "RP2040 UART output");
    assert_eq!(heard(2), expected, "ESP32-C3 UART echo");
    no_errors(&session);
}

#[test]
fn rp2040_i2c_display_shows_the_firmware_picture() {
    let Some(mut session) = session(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND GPIO4=SDA GPIO5=SCL\n\
         R1 4.7k: 3V3 SDA\n\
         R2 4.7k: 3V3 SCL\n\
         M1 SSD1306: VCC=3V3 GND=GND SCL=SCL SDA=SDA",
    ) else {
        return;
    };
    load_handheld(&mut session);
    let mut picture = Vec::new();
    for _ in 0..50 {
        session.run(0.005).unwrap();
        let state = session.states();
        if state["M1"]["on"] == Value::Bool(true) {
            picture = state["M1"]["picture"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row.as_str().unwrap().to_string())
                .collect();
            if picture.first().is_some_and(|row| row.chars().all(|pixel| pixel == '#'))
                && picture.get(35).and_then(|row| row.get(60..68)) == Some("########")
            {
                break;
            }
        }
    }
    assert_eq!(picture.len(), 64);
    assert!(
        picture[0].chars().all(|pixel| pixel == '#'),
        "top border\n{}",
        picture[0]
    );
    assert_eq!(&picture[1][..60], ".".repeat(60));
    for row in &picture[28..36] {
        assert_eq!(&row[60..68], "########", "box row\n{row}");
    }
    assert_eq!(session.board.placed[1].status, Status::Chip);
    no_errors(&session);
}

#[test]
fn the_order_of_the_chips_does_not_matter() {
    const DESIGN: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U2 ESP32-C3: 3V3=3V3 GND=GND EN=EN GPIO5=RP_TX GPIO4=ESP_TX GPIO9=BOOT GPIO8=BOOT2\n\
U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND GPIO0=RP_TX GPIO1=ESP_TX GPIO2=BUTTON\n\
U3 script: VDD=3V3 GND=GND IO1=RP_TX IO2=ESP_TX\n\
R1 10k: 3V3 EN\n\
R2 10k: 3V3 BOOT\n\
R3 10k: 3V3 BOOT2\n\
R4 10k: 3V3 BUTTON\n\
SW1 PTS645: 1=BUTTON 2=GND";
    if !rom_present() {
        return;
    }
    let mut side = Sidecar::default();
    side.parts.insert(
        "U3".into(),
        BTreeMap::from([(
            "script".into(),
            "uarton 1 115200\nuarton 2 115200\nin 1\nin 2\nwait 3s".into(),
        )]),
    );
    side.parts
        .insert("SW1".into(), BTreeMap::from([("bounce".into(), "0".into())]));
    let mut session = configured(DESIGN, &side);
    load_rp2(&mut session, "hello_gpio_irq");
    load_esp(&mut session);
    session.run(1.2).unwrap();
    let first = session.board.console.len();

    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.08).unwrap();
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.08).unwrap();

    let heard = |pin: u8| {
        session.board.console[first..]
            .iter()
            .filter(|line| line.part == "U3")
            .filter_map(|line| line.text.strip_prefix(&format!("rx{pin} [")))
            .flat_map(|line| {
                line.trim_end_matches("]\n")
                    .split_whitespace()
                    .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let expected = b"GPIO 2 EDGE_FALL\r\nGPIO 2 EDGE_RISE\r\n";
    assert_eq!(heard(1), expected, "RP2040 UART output");
    assert_eq!(heard(2), expected, "ESP32-C3 UART echo");
    no_errors(&session);
}

/// What the script in U2 received.
fn heard(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "U2");
    let bytes: Vec<u8> = lines
        .filter_map(|line| line.text.strip_prefix("rx1 ["))
        .flat_map(|line| line.trim_end_matches("]\n").split_whitespace())
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A button from the reset pin to ground, with 10 kohm and 1 uF as Espressif's
/// boards have them: nothing while it is held, a new start 14 ms after it.
#[test]
fn a_reset_button_starts_the_chip_again() {
    for (chip, program, tx, boot) in [("ESP32-WROOM-32", "esp32", 1, 0), ("ESP32-C3", "c3", 21, 9)] {
        let design = format!(
            "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
             U1 {chip}: 3V3=3V3 GND=GND EN=EN GPIO{tx}=TX GPIO{boot}=BOOT\n\
             U2 script: VDD=3V3 GND=GND IO1=TX\n\
             R1 10k: 3V3 EN\n\
             C1 1uF: EN GND\n\
             SW1 PTS645: 1=EN 2=GND\n\
             R2 10k: 3V3 BOOT"
        );
        let mut side = Sidecar::default();
        let script = "uarton 1 115200\nin 1\nwait 4s".to_string();
        side.parts
            .insert("U2".into(), BTreeMap::from([("script".into(), script)]));
        let mut session = configured(&design, &side);
        let path = format!("{}/../esp/fixtures/hello-{program}.bin", env!("CARGO_MANIFEST_DIR"));
        let image = elf::raw(&std::fs::read(path).unwrap(), 0);
        session.board.load("U1", &image).unwrap();
        session.run(1.0).unwrap();
        let hellos = |session: &Session| heard(session).matches("Hello world!").count();
        assert_eq!(hellos(&session), 1, "{chip}");
        let press = |session: &mut Session, what: &str| {
            session.command(&json!({"part": "SW1", "do": what})).unwrap();
        };
        press(&mut session, "press");
        session.run(0.05).unwrap();
        let before = heard(&session).len();
        session.run(1.5).unwrap();
        assert_eq!(heard(&session).len(), before, "{chip} talks in reset");
        press(&mut session, "release");
        // 1 uF behind 10 kohm needs ln 4 = 1.39 time constants to three quarters.
        session.run(0.013).unwrap();
        assert_eq!(heard(&session).len(), before, "{chip} starts too early");
        session.run(1.0).unwrap();
        assert_eq!(hellos(&session), 2, "{chip}: {}", heard(&session));
    }
}

/// The RP2040 pulls RUN up itself, so a button alone is enough.
#[test]
fn a_run_button_stops_the_rp2040() {
    const DESIGN: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND RUN=RUN GPIO25=LED\n\
SW1 PTS645: 1=RUN 2=GND\n\
R1 330: LED A\n\
D1 RED Rating=2V_20mA Symbol=Device:LED: A=A K=GND";
    let Some(mut session) = session(DESIGN) else { return };
    load_rp2(&mut session, "blink");
    wait_for_led(&mut session, true);
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    for _ in 0..100 {
        session.run(0.01).unwrap();
        assert!(amps(&mut session, "D1") < 1e-4);
    }
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    for on in [true, false, true] {
        wait_for_led(&mut session, on);
    }
}

#[test]
fn every_esp32_says_hello_on_its_serial_wire() {
    // Name, program, serial pin, boot pin.
    for (chip, program, tx, boot) in [
        ("ESP32-WROOM-32", "esp32", 1, 0),
        ("ESP32-S3", "s3", 43, 0),
        ("ESP32-C3", "c3", 21, 9),
        ("ESP32-C6", "c6", 16, 9),
    ] {
        let design = format!(
            "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
             U1 {chip}: 3V3=3V3 GND=GND EN=EN GPIO{tx}=TX GPIO{boot}=BOOT\n\
             U2 script: VDD=3V3 GND=GND IO1=TX\n\
             R1 10k: 3V3 EN\n\
             R2 10k: 3V3 BOOT"
        );
        let mut side = Sidecar::default();
        let script = "uarton 1 115200\nin 1\nwait 2s".to_string();
        side.parts
            .insert("U2".into(), BTreeMap::from([("script".into(), script)]));
        let mut session = configured(&design, &side);
        let path = format!("{}/../esp/fixtures/hello-{program}.bin", env!("CARGO_MANIFEST_DIR"));
        let image = elf::raw(&std::fs::read(path).unwrap(), 0);
        session.board.load("U1", &image).unwrap();
        session.run(1.0).unwrap();
        let heard = heard(&session);
        assert!(heard.contains("Hello world!"), "{chip} says {heard:?}");
        no_errors(&session);
    }
}

/// The console has what a program sends over USB, once, and a chip without USB takes no text.
#[test]
fn usb_text_is_on_the_console() {
    const DESIGN: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 RP2040: IOVDD=3V3 VREGIN=3V3 GND=GND\n\
U2 script: 3V3=3V3 GND=GND";
    let Some(mut session) = session(DESIGN) else { return };
    load_rp2(&mut session, "hello_usb");
    let mut text = String::new();
    for _ in 0..5 {
        session.run(0.5).unwrap();
        for line in session.snapshot()["console"].as_array().unwrap() {
            assert_eq!(line["part"], "U1");
            text += line["text"].as_str().unwrap();
        }
    }
    assert_eq!(text, "Hello, world!\r\n".repeat(2));
    session
        .command(&json!({"do": "send", "part": "U1", "text": "typed by me\r"}))
        .unwrap();
    let send = json!({"do": "send", "part": "U2", "text": "hi"});
    assert!(session.command(&send).unwrap_err().contains("no USB serial port"));
    no_errors(&session);
}

/// The pull-up at GPIO9 is on from the start, but an ESP32-C3 without power has nothing to pull with.
#[test]
fn a_chip_without_power_does_not_feed_the_board() {
    let text = "U1 ESP32-C3: VDD=3V3 GND=GND CHIP_EN=EN GPIO9=BOOT\n\
                R1 10k: 3V3 BOOT\nR2 10k: 3V3 EN\nC1 10uF: 3V3 GND\n\
                V1 3.3V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\nSW1 SW_SPST Symbol=Switch:SW_SPST: 1=IN 2=3V3";
    let files = [("board.txt".to_string(), text.as_bytes().to_vec())];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    session.run(0.001).unwrap();
    assert!(session.board.net_volts("3V3").unwrap().abs() < 1e-3);
    session
        .command(&serde_json::json!({"part": "SW1", "do": "press"}))
        .unwrap();
    session.run(0.02).unwrap();
    assert!(session.board.net_volts("BOOT").unwrap() > 3.2);
}

/// Text goes both ways through the USB converter of a development board, over its real pads.
#[test]
fn a_development_board_talks_over_its_usb_converter() {
    let text = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nU1 ESP32-DevKitC: 5V=5V GND=GND";
    let files = [("board.txt".to_string(), text.as_bytes().to_vec())];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    let program = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/hello-esp32.bin")).unwrap();
    session.board.load("U1.MCU", &elf::raw(&program, 0)).unwrap();
    session.run(1.0).unwrap();
    let said: String = session.board.console.iter().map(|line| line.text.as_str()).collect();
    assert!(said.contains("Hello world!"), "{said}");
    let rxd = session
        .board
        .design
        .nodes
        .iter()
        .position(|node| node.name == "U1.IO3")
        .unwrap();
    session
        .command(&json!({"part": "U1.UART", "do": "send", "text": "@"}))
        .unwrap();
    // 0x40 at 115200 baud: a start bit and six zeros of 8.68 us each, then a one.
    let mut levels = Vec::new();
    for _ in 0..10 {
        session.run(4.34e-6).unwrap();
        levels.push(session.board.volts(rxd) > 1.65);
        session.run(4.34e-6).unwrap();
    }
    assert_eq!(
        levels,
        [false, false, false, false, false, false, false, true, false, true]
    );
    no_errors(&session);
}
