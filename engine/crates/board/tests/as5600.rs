//! AS5600, read by a scripted controller over the real wires. Page numbers: data sheet v1-06.

#[path = "bench/mod.rs"]
mod bench;

use bench::{act, board, codes, log, run, state};
use serde_json::json;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL\n\
                     R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";

fn part(fields: &str, dir: &str) -> String {
    format!("{POWER}U2 AS5600 {fields}: VDD3V3=3V3 GND=GND SDA=SDA SCL=SCL DIR={dir}\n")
}

fn i2c(rest: &str) -> String {
    format!("i2c 9 8 400k 0x36 {rest}\n")
}

/// The bytes of each read, without the lines of the writes.
fn reads(session: &board::Session) -> Vec<String> {
    let lines = log(session, "U1").into_iter();
    lines.filter(|line| line != "i2c ok").collect()
}

#[test]
fn as5600_answers_after_power_up_and_reads_angle_and_status() {
    let script = [
        // Page 6: nothing in the first 10 ms.
        "wait 5ms\n".to_string(),
        i2c("w 0b r 1"),
        "wait 7ms\n".into(),
        i2c("w 0b r 1"),
        // 90 degrees are 1024 counts. The pointer stays with the two bytes of a result.
        i2c("w 0c r 2"),
        i2c("r 2"),
        i2c("w 0e r 2"),
        i2c("w 1a r 1"),
        // ZPOS 256 counts: ANGLE moves, RAW ANGLE does not. MANG 512 counts: the end holds.
        i2c("w 01 01 00"),
        i2c("w 01 r 2"),
        i2c("w 0e r 2"),
        i2c("w 05 02 00"),
        i2c("w 0e r 2"),
        i2c("w 0c r 2"),
        // CONF, and the burn that is not there.
        i2c("w 07 ff ff"),
        i2c("w 07 r 2"),
        i2c("w ff 80"),
        i2c("w ff 40"),
        "wait 1ms\n".into(),
    ]
    .concat();
    let mut session = board(&part("Sim.Params=angle=90", "GND"), &[&script]);
    run(&mut session, 0.05);
    assert_eq!(
        reads(&session),
        [
            "i2c failed",
            "i2c ok 20",
            "i2c ok 04 00",
            "i2c ok 04 00",
            "i2c ok 04 00",
            "i2c ok 40",
            "i2c ok 01 00",
            "i2c ok 03 00",
            "i2c ok 02 00",
            "i2c ok 04 00",
            "i2c ok 3f ff",
        ]
    );
    assert_eq!(codes(&session), ["as5600-burn"]);
}

#[test]
fn as5600_shows_the_magnet_and_dir_reverses() {
    for (magnet, status) in [("none", "10"), ("weak", "30"), ("ok", "20"), ("strong", "28")] {
        let script = ["wait 12ms\n".to_string(), i2c("w 0b r 1")].concat();
        let mut session = board(&part(&format!("Sim.Params=magnet={magnet}"), "GND"), &[&script]);
        run(&mut session, 0.02);
        assert_eq!(reads(&session), [format!("i2c ok {status}")], "{magnet}");
    }
    let script = [
        "wait 12ms\n".to_string(),
        i2c("w 0c r 2"),
        "wait 10ms\n".into(),
        i2c("r 2"),
    ]
    .concat();
    let mut session = board(&part("Sim.Params=angle=90", "3V3"), &[&script]);
    run(&mut session, 0.015);
    act(&mut session, "U2", "angle", json!(180));
    run(&mut session, 0.02);
    assert_eq!(reads(&session), ["i2c ok 0c 00", "i2c ok 08 00"]);
}

#[test]
fn as5600_follows_the_shaft_of_a_motor() {
    let script = [
        "wait 1s\n".to_string(),
        i2c("w 0c r 2"),
        "wait 20ms\n".into(),
        i2c("r 2"),
    ]
    .concat();
    let parts = part("Sim.Params=motor=M1,gear=30", "GND")
        + "V1 6V Symbol=Simulation_SPICE:VDC: 1=6V 2=GND\nM1 motor Symbol=Motor:Motor_DC: 6V GND\n";
    let mut session = board(&parts, &[&script]);
    run(&mut session, 1.1);
    let counts: Vec<i32> = reads(&session)
        .iter()
        .map(|line| i32::from_str_radix(&line[7..].replace(' ', ""), 16).unwrap())
        .collect();
    // 8950 rpm through 30: 1790 degrees a second, 407 counts in 20 ms.
    let moved = (counts[1] - counts[0]).rem_euclid(4096);
    assert!((380..440).contains(&moved), "{counts:?}");
    let rpm = state(&mut session, "M1")["rpm"].as_f64().unwrap();
    assert!((rpm - 8950.0).abs() < 250.0, "{rpm}");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}
