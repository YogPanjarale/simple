//! Wired buses and peripherals, with expected values from datasheets and old proofs.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn registry() -> Registry<'static> {
    &no_chips
}

fn session(text: &str, scripts: &[(&str, &str)]) -> Session {
    let mut side = Sidecar::default();
    for (part, script) in scripts {
        side.parts
            .insert((*part).into(), BTreeMap::from([("script".into(), (*script).into())]));
    }
    Session::new(Design::from_text(text).unwrap(), &side, registry()).unwrap()
}

fn configured(text: &str, script: &str, part: &str, settings: &[(&str, &str)]) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    side.parts.insert(
        part.into(),
        settings
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect(),
    );
    Session::new(Design::from_text(text).unwrap(), &side, registry()).unwrap()
}

fn logs(session: &Session, part: &str) -> Vec<String> {
    session
        .board
        .console
        .iter()
        .filter(|line| line.part == part)
        .map(|line| line.text.trim_end_matches('\n').to_string())
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code != "console")
        .map(|finding| finding.code)
        .collect()
}

const I2C_POWER: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL IO5=P5\n\
R1 4.7k: 3V3 SDA\n\
R2 4.7k: 3V3 SCL\n";

#[test]
fn eeprom_wraps_pages_and_is_busy() {
    let design = format!("{I2C_POWER}U2 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=3V3 A1=GND A2=GND WP=GND");
    let mut session = session(
        &design,
        &[(
            "U1",
            "i2c 9 8 400k 0x51 w 00 3e 11 22 33\ni2c 9 8 400k 0x51 w 00 00\nwait 6ms\ni2c 9 8 400k 0x51 w 00 3e r 3\ni2c 9 8 400k 0x51 w 00 00 r 1",
        )],
    );
    session.run(0.03).unwrap();
    assert_eq!(
        logs(&session, "U1"),
        ["i2c ok", "i2c failed", "i2c ok 11 22 ff", "i2c ok 33"]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

fn bang_i2c(address: u8, write: &[u8], read: usize) -> String {
    let mut script = String::new();
    let mut put = |line: String| script.push_str(&(line + "\n"));
    let bit = |put: &mut dyn FnMut(String), high: bool| {
        put(format!("od 8 {}", high as u8));
        put("wait 2us".into());
        put("od 9 1".into());
        put("wait 3us".into());
        put("read 8".into());
        put("od 9 0".into());
        put("wait 1us".into());
    };
    put("od 8 1".into());
    put("od 9 1".into());
    put("wait 5us".into());
    put("od 8 0".into());
    put("wait 5us".into());
    put("od 9 0".into());
    let mut bytes = vec![address << 1 | (write.is_empty() && read > 0) as u8];
    bytes.extend(write);
    for byte in bytes {
        for index in (0..8).rev() {
            bit(&mut put, byte >> index & 1 != 0);
        }
        bit(&mut put, true);
    }
    if read > 0 && !write.is_empty() {
        put("od 8 1".into());
        put("od 9 1".into());
        put("wait 5us".into());
        put("od 8 0".into());
        put("wait 5us".into());
        put("od 9 0".into());
        for index in (0..8).rev() {
            bit(&mut put, (address << 1 | 1) >> index & 1 != 0);
        }
        bit(&mut put, true);
    }
    for index in 0..read {
        for _ in 0..8 {
            bit(&mut put, true);
        }
        bit(&mut put, index + 1 == read);
    }
    put("od 8 0".into());
    put("wait 2us".into());
    put("od 9 1".into());
    put("wait 5us".into());
    put("od 8 1".into());
    script
}

#[test]
fn plain_pad_edges_make_the_same_i2c_transfer() {
    let design = format!("{I2C_POWER}U2 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND");
    let script = bang_i2c(0x50, &[0, 0], 1);
    let mut session = session(&design, &[("U1", &script)]);
    session.run(0.01).unwrap();
    let bits = logs(&session, "U1")
        .iter()
        .map(|line| line.chars().last().unwrap())
        .collect::<String>();
    let expected = [
        "10100000", "0", "00000000", "0", "00000000", "0", "10100001", "0", "11111111", "1",
    ]
    .concat();
    assert_eq!(bits, expected);
}

#[test]
fn ssd1306_shows_the_expected_picture() {
    let design = format!("{I2C_POWER}U2 SSD1306: VCC=3V3 GND=GND SCL=SCL SDA=SDA");
    let script = "i2c 9 8 400k 0x3c w 00 ae 20 00 8d 14 a1 c8 81 cf af\n\
                  i2c 9 8 400k 0x3c w 00 21 00 7f 22 00 07\n\
                  i2c 9 8 400k 0x3c w 40 ff 81 81 ff 00 3c\n\
                  i2c 9 8 400k 0x3c w 00 21 00 7f 22 01 01\n\
                  i2c 9 8 400k 0x3c w 40 ff*8";
    let mut session = session(&design, &[("U1", script)]);
    session.run(0.03).unwrap();
    assert_eq!(logs(&session, "U1"), vec!["i2c ok"; 5]);
    let snapshot = session.snapshot();
    let rows = snapshot["parts"]["U2"]["picture"].as_array().unwrap();
    assert_eq!(rows.len(), 64);
    assert_eq!(&rows[0].as_str().unwrap()[..8], "####....");
    assert_eq!(&rows[2].as_str().unwrap()[..8], "#..#.#..");
    assert_eq!(&rows[10].as_str().unwrap()[..10], "########..");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn ssd1306_spi_uses_dc_as_an_input_not_miso() {
    let design = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO18=SCK IO19=MOSI IO20=MISO IO10=CS IO6=DC\n\
U2 SSD1306: VCC=3V3 GND=GND CS=CS D0=SCK D1=MOSI DC=DC\n\
R1 100k: 3V3 MISO";
    let script = "out 18 0\nout 10 1\nout 6 0\nout 10 0\n\
spi 18 19 20 0 1M ae 20 00 8d 14 a1 c8 81 cf af 21 00 7f 22 00 07\n\
out 6 1\nspi 18 19 20 0 1M ff 81 81 ff 00 3c\n\
out 6 0\nspi 18 19 20 0 1M 21 00 7f 22 01 01\n\
out 6 1\nspi 18 19 20 0 1M ff*8\nout 10 1\nwait 1us";
    let mut session = session(design, &[("U1", script)]);
    session.run(0.01).unwrap();
    let snapshot = session.snapshot();
    let rows = snapshot["parts"]["U2"]["picture"].as_array().unwrap();
    assert_eq!(&rows[0].as_str().unwrap()[..8], "####....");
    assert_eq!(&rows[10].as_str().unwrap()[..10], "########..");
}

const SPI_BOARD: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO18=SCK IO19=MOSI IO20=MISO IO10=CS\n\
U2 W25Q16JVSS: CS=CS DO=MISO WP=3V3 GND=GND DI=MOSI CLK=SCK HOLD=3V3 VCC=3V3\n\
R1 100k: 3V3 MISO\n";

fn spi_script(mode: u8) -> String {
    let cpol = mode >> 1;
    format!("out 10 1\nout 18 {cpol}\nout 10 0\nspi 18 19 20 {mode} 1M 9f 00 00 00\nout 10 1\nwait 1us")
}

#[test]
fn spi_all_four_modes_use_real_clock_edges() {
    for mode in 0..4 {
        let mut session = configured(SPI_BOARD, &spi_script(mode), "U2", &[("mode", &mode.to_string())]);
        session.run(0.005).unwrap();
        assert_eq!(logs(&session, "U1"), ["spi ok 00 ef 40 15"], "mode {mode}");
    }

    let mut results = Vec::new();
    for mode in 0..4 {
        let mut session = session(SPI_BOARD, &[("U1", &spi_script(mode))]);
        session.run(0.005).unwrap();
        results.push(logs(&session, "U1")[0].clone());
    }
    assert_eq!(results[0], "spi ok 00 ef 40 15");
    assert_eq!(results[3], results[0]);
    assert_ne!(results[1], results[0]);
    assert_ne!(results[2], results[0]);
}

#[test]
fn flash_program_wraps_and_erase_restores_ff() {
    let select = |bytes: &str| format!("out 10 0\nspi 18 19 20 0 10M {bytes}\nout 10 1\nwait 1us\n");
    let script = format!(
        "out 18 0\nout 10 1\n{}{}wait 1ms\n{}{}{}wait 50ms\n{}",
        select("06"),
        select("02 00 10 fe 0f f0 aa"),
        select("03 00 10 fe 00 00 00"),
        select("06"),
        select("20 00 10 00"),
        select("03 00 10 fe 00")
    );
    let mut session = session(SPI_BOARD, &[("U1", &script)]);
    session.run(0.1).unwrap();
    let logs = logs(&session, "U1");
    assert_eq!(logs[2], "spi ok 00 00 00 00 0f f0 ff");
    assert_eq!(logs[5], "spi ok 00 00 00 00 ff");
}

#[test]
fn unselected_spi_targets_release_shared_miso() {
    let design = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO18=SCK IO19=MOSI IO20=MISO IO10=CS1 IO11=CS2\n\
U2 W25Q16JVSS: CS=CS1 DO=MISO WP=3V3 GND=GND DI=MOSI CLK=SCK HOLD=3V3 VCC=3V3\n\
U3 W25Q16JVSS: CS=CS2 DO=MISO WP=3V3 GND=GND DI=MOSI CLK=SCK HOLD=3V3 VCC=3V3\n\
R1 4.7k: 3V3 MISO";
    let script = "out 10 1\nout 11 1\nout 10 0\nspi 18 19 20 0 1M 9f 00 00 00\nout 10 1\nwait 2us\nout 11 0\nspi 18 19 20 0 1M 9f 00 00 00\nout 11 1\nwait 2us";
    let mut session = configured(design, script, "U3", &[("id", "0xef4016")]);
    session.run(0.005).unwrap();
    assert_eq!(logs(&session, "U1"), ["spi ok 00 ef 40 15", "spi ok 00 ef 40 16"]);
    assert!(session.board.net_volts("MISO").unwrap() > 3.0);
    let snapshot = session.snapshot();
    assert_eq!(snapshot["parts"]["U2"]["miso"], Value::Null);
    assert_eq!(snapshot["parts"]["U3"]["miso"], Value::Null);
}

#[test]
fn i2c_reports_missing_pullups_and_address_conflicts() {
    let conflict = format!(
        "{I2C_POWER}U2 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND\n\
         U3 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND"
    );
    let conflict_session = session(&conflict, &[("U1", "wait 1ms")]);
    assert_eq!(codes(&conflict_session), ["i2c-address-conflict"]);

    let mut shared = Sidecar::default();
    shared
        .parts
        .insert("U1".into(), BTreeMap::from([("script".into(), "wait 1ms".into())]));
    for part in ["U2", "U3"] {
        shared
            .parts
            .insert(part.into(), BTreeMap::from([("shared".into(), "1".into())]));
    }
    let shared_session = Session::new(Design::from_text(&conflict).unwrap(), &shared, registry()).unwrap();
    assert!(!codes(&shared_session).contains(&"i2c-address-conflict"));

    let bare = I2C_POWER
        .lines()
        .filter(|line| !line.starts_with('R'))
        .collect::<Vec<_>>()
        .join("\n");
    let design = format!("{bare}\nU2 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND");
    let mut session = session(&design, &[("U1", "i2c 9 8 100k 0x50 w 00 00")]);
    session.run(0.01).unwrap();
    assert!(codes(&session).contains(&"i2c-no-pullup"));
    assert_eq!(logs(&session, "U1"), ["i2c failed"]);
}

const UART_BOARD: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO1=A IO2=B\n\
U2 script: VDD=3V3 GND=GND IO1=B IO2=A";

#[test]
fn uart_crosses_a_real_wire_and_survives_small_capacitance() {
    for capacitor in ["", "C1 100pF: A GND"] {
        let design = format!("{UART_BOARD}\n{capacitor}");
        let mut session = session(
            &design,
            &[("U1", "wait 1ms\nuart 1 115200 hi"), ("U2", "in 2\nwait 5ms")],
        );
        session.run(0.01).unwrap();
        assert_eq!(logs(&session, "U2"), ["rx2 [68]", "rx2 [69]"]);
    }

    let mut session = session(
        &format!("{UART_BOARD}\nC1 1uF: A GND"),
        &[("U1", "wait 1ms\nuart 1 115200 hi"), ("U2", "in 2\nwait 5ms")],
    );
    session.run(0.01).unwrap();
    assert_ne!(logs(&session, "U2"), ["rx2 [68]", "rx2 [69]"]);
}

#[test]
fn uart_baud_mismatch_is_a_finding() {
    let mut session = session(
        UART_BOARD,
        &[
            ("U1", "wait 1ms\nuart 1 115200 hi"),
            ("U2", "uarton 2 57600\nin 2\nwait 5ms"),
        ],
    );
    session.run(0.01).unwrap();
    assert!(codes(&session).contains(&"uart-baud"), "{:?}", session.board.findings);
}

fn one_wire_reset(script: &mut String) {
    script.push_str("od 5 0\nwait 500us\nod 5 1\nwait 250us\n");
}

fn one_wire_write(script: &mut String, byte: u8) {
    for bit in 0..8 {
        script.push_str("od 5 0\n");
        if byte >> bit & 1 != 0 {
            script.push_str("wait 10us\nod 5 1\nwait 50us\n");
        } else {
            script.push_str("wait 60us\nod 5 1\nwait 10us\n");
        }
    }
}

fn one_wire_read(script: &mut String) {
    for _ in 0..8 {
        script.push_str("od 5 0\nwait 5us\nod 5 1\nwait 10us\nread 5\nwait 45us\n");
    }
}

#[test]
fn ds18b20_presence_and_temperature_follow_datasheet_timing() {
    let design = format!("{I2C_POWER}U2 DS18B20: VDD=3V3 GND=GND DQ=P5\nR3 4.7k: 3V3 P5");
    let mut presence = session(
        &design,
        &[(
            "U1",
            "od 5 0\nwait 500us\nod 5 1\nwait 70us\nread 5\nwait 400us\nread 5",
        )],
    );
    presence.run(0.01).unwrap();
    assert_eq!(logs(&presence, "U1"), ["5=0", "5=1"]);

    let mut script = String::new();
    one_wire_reset(&mut script);
    one_wire_write(&mut script, 0xcc);
    one_wire_write(&mut script, 0x44);
    script.push_str("wait 100ms\n");
    one_wire_read(&mut script);
    script.push_str("wait 650ms\n");
    one_wire_read(&mut script);
    one_wire_reset(&mut script);
    one_wire_write(&mut script, 0xcc);
    one_wire_write(&mut script, 0xbe);
    for _ in 0..9 {
        one_wire_read(&mut script);
    }
    let mut session = session(&design, &[("U1", &script)]);
    session
        .command(&json!({"part": "U2", "do": "temp", "value": -10.0}))
        .unwrap();
    session.run(0.82).unwrap();
    let logs = logs(&session, "U1");
    assert!(logs[..8].iter().all(|line| line == "5=0"), "busy at 100 ms");
    assert!(logs[8..16].iter().all(|line| line == "5=1"), "ready after 750 ms");
    let bits = logs[16..]
        .iter()
        .map(|line| line.ends_with("=1") as u8)
        .collect::<Vec<_>>();
    assert_eq!(bits.len(), 72);
    let scratchpad = bits
        .chunks(8)
        .map(|bits| {
            bits.iter()
                .enumerate()
                .fold(0u8, |byte, (bit, high)| byte | high << bit)
        })
        .collect::<Vec<_>>();
    assert_eq!(scratchpad, [0x60, 0xff, 0x4b, 0x46, 0x7f, 0xff, 0x0c, 0x10, 0x2f]);
    let raw = i16::from_le_bytes([scratchpad[0], scratchpad[1]]);
    assert_eq!(raw, -160);
    assert_eq!(raw as f64 / 16.0, -10.0);
}

fn dht(kind: &str, start: &str, temp: f64, humidity: f64) -> Vec<u8> {
    let design = format!("{I2C_POWER}U2 {kind}: VDD=3V3 GND=GND DATA=P5\nR3 4.7k: 3V3 P5");
    let mut script = format!("od 5 0\nwait {start}\nod 5 1\nwait 10us\nuntil 5 0\nuntil 5 1\n");
    for _ in 0..40 {
        // 27 us high are a zero, 70 us a one.
        script.push_str("until 5 0\nuntil 5 1\nwait 45us\nread 5\n");
    }
    let mut session = session(&design, &[("U1", &script)]);
    for (name, value) in [("temp", temp), ("humidity", humidity)] {
        session
            .command(&json!({"part": "U2", "do": name, "value": value}))
            .unwrap();
    }
    session.run(0.05).unwrap();
    let logs = logs(&session, "U1");
    let bits: Vec<_> = logs.iter().map(|line| line.ends_with("=1") as u8).collect();
    let byte = |bits: &[u8]| bits.iter().fold(0, |byte, bit| byte << 1 | bit);
    bits.chunks(8).map(byte).collect()
}

/// It hears itself: the end of an answer must not count as the next question.
#[test]
fn a_dht_answers_once_for_each_question() {
    let design = format!("{I2C_POWER}U2 DHT22: VDD=3V3 GND=GND DATA=P5\nR3 4.7k: 3V3 P5");
    let ask = "od 5 0\nwait 1ms\nod 5 1\nwait 10us\nuntil 5 0\nuntil 5 1\n";
    let bit = "until 5 0\nuntil 5 1\nwait 45us\nread 5\n".repeat(40);
    let script = format!(
        "{ask}{bit}wait 20ms\n{ask}{bit}wait 200us\n{}",
        "read 5\nwait 60us\n".repeat(20)
    );
    let mut session = session(&design, &[("U1", &script)]);
    session.run(0.1).unwrap();
    let logs = logs(&session, "U1");
    assert_eq!(logs.len(), 100);
    assert_eq!(logs[..40], logs[40..80]);
    assert!(
        logs[80..].iter().all(|line| line == "5=1"),
        "quiet afterwards: {:?}",
        &logs[80..]
    );
}

/// The first answer is the example of the DHT22 data sheet: 65.2 % and 35.1 degrees.
#[test]
fn dht_sensors_answer_with_forty_bits() {
    assert_eq!(dht("DHT22", "1ms", 35.1, 65.2), [0x02, 0x8c, 0x01, 0x5f, 0xee]);
    assert_eq!(dht("DHT22", "1ms", -10.1, 65.2), [0x02, 0x8c, 0x80, 0x65, 0x73]);
    assert_eq!(dht("DHT11", "20ms", 24.0, 53.0), [53, 0, 24, 0, 77]);
    assert!(dht("DHT11", "1ms", 24.0, 53.0).is_empty(), "a DHT11 wants 18 ms");
}
