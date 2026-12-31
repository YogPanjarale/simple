//! Satellite parts checked against datasheet byte sequences, an independent
//! FRAM driver, and hand calculations.
mod bench;
use bench::*;
use serde_json::{Value, json};

const POWER: &str = "V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";
const PULLUPS: &str = "R91 4.7k: 3V3 SCL\nR92 4.7k: 3V3 SDA\n";

/// ST DS9463 Rev 7: WHO_AM_I on page 19, controls on pages 20 to 22,
/// auto-increment on page 13, and 6842 LSB/gauss at +/-4 gauss on page 4.
#[test]
fn compass_matches_hand_calculated_codes() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 LIS3MDL: VDD=3V3 GND=GND SCL=SCL SDA=SDA SDO=3V3 CS=3V3\n{PULLUPS}"
    );
    let script = "wait 5ms\ni2c 1 2 100k 0x1e w 0f r 1\ni2c 1 2 100k 0x1e w 20 14\ni2c 1 2 100k 0x1e w 22 0\nwait 60ms\ni2c 1 2 100k 0x1e w a8 r 6\ni2c 1 2 100k 0x1e w 28 r 2\ni2c 1 2 100k 0x1c w 0f r 1";
    let mut s = board(&d, &[script]);
    act(&mut s, "M1", "mx", json!(0.5));
    act(&mut s, "M1", "mz", json!(-0.25));
    run(&mut s, 0.1);
    let l = log(&s, "U1");
    println!("{l:?}");
    assert!(l[0].contains("3d"));
    // 0.5 * 6842 = 3421 = 0x0d5d; -0.25 * 6842 rounds to
    // -1711 = 0xf951. Without address bit 7, OUT_X_L repeats.
    assert!(l.iter().any(|l| l.contains("5d 0d 00 00 51 f9")), "{l:?}");
    assert!(l.iter().any(|l| l.ends_with("5d 5d")), "{l:?}");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Reserved bits must stay zero (DS9463 Rev 7, page 21). The model reports the
/// bad write instead of silently accepting an undefined configuration.
#[test]
fn compass_reports_reserved_bits() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 LIS3MDL: VDD=3V3 GND=GND SCL=SCL SDA=SDA SDO=3V3 CS=3V3\n{PULLUPS}"
    );
    let mut s = board(&d, &["wait 5ms\ni2c 1 2 100k 0x1e w 21 81"]);
    run(&mut s, 0.02);
    assert!(codes(&s).contains(&"sensor-reserved-bits"), "{:?}", s.board.findings);
}

#[test]
fn compass_cs_low_selects_spi_and_is_reported() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 LIS3MDL: VDD=3V3 GND=GND SCL=SCL SDA=SDA SDO=3V3 CS=GND\n{PULLUPS}"
    );
    let mut s = board(&d, &["wait 5ms\ni2c 1 2 100k 0x1e w 0f r 1"]);
    run(&mut s, 0.02);
    assert!(codes(&s).contains(&"lis3mdl-cs-low"), "{:?}", s.board.findings);
}

/// LibDriver fm24clxx uses base 0xa0 plus A2:A0 (driver_fm24clxx.c,
/// fm24clxx_set_addr_pin) and 16-bit memory addresses in fm24clxx_read/write.
/// These are its transactions at A2=1, A1=A0=0, followed immediately by reads.
#[test]
fn fram_libdriver_transactions_need_no_write_delay() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 FM24CL64B: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=3V3 WP=GND\n{PULLUPS}"
    );
    let script =
        "wait 2ms\ni2c 1 2 400k 0x54 w 1f fe 1 2 3 4\ni2c 1 2 400k 0x54 w 1f fe r 2\ni2c 1 2 400k 0x54 w 0 0 r 2";
    let mut s = board(&d, &[script]);
    run(&mut s, 0.05);
    let l = log(&s, "U1");
    println!("{l:?}");
    // Cypress 001-84458 Rev *K, page 6: the counter wraps 1fffh to 0000h.
    assert!(l[1].contains("01 02") && l[2].contains("03 04"), "{l:?}");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Page 6 requires a NACK and no address increment when WP is high.
#[test]
fn fram_reports_writes_blocked_by_wp() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 FM24CL64B: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=3V3 WP=3V3\n{PULLUPS}"
    );
    let script = "wait 2ms\ni2c 1 2 400k 0x54 w 0 0 aa\ni2c 1 2 400k 0x54 w 0 0 r 1";
    let mut s = board(&d, &[script]);
    run(&mut s, 0.05);
    assert!(codes(&s).contains(&"fram-write-protected"), "{:?}", s.board.findings);
    assert!(log(&s, "U1").iter().any(|l| l.ends_with("00")), "{:?}", log(&s, "U1"));
}

/// Equation fixture, not a set of built-in panel ratings. At the test ratings,
/// R = Vmp / Imp = 26.88172043 ohm. Open circuit and short circuit are
/// independent checks of I = Iph - Is * (exp(V / (n VT)) - 1).
fn panel(r: &str, extra: &str) -> f64 {
    let d = format!(
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186{extra}: +=SUN -=GND\nR1 {r}: SUN GND\n{POWER}U9 script: 3V3=3V3 GND=GND IO1=X"
    );
    let mut s = board(&d, &["wait 1ms"]);
    run(&mut s, 0.02);
    volts(&s, "SUN")
}

#[test]
fn panel_matches_one_diode_hand_calculation() {
    let (open, short, best) = (
        panel("1M", ""),
        panel("0.01", "") / 0.01,
        panel("26.881720430107527", ""),
    );
    println!("open {open}, short {short}, maximum-power voltage {best}");
    assert!((open - 6.0).abs() < 0.03, "{open}");
    assert!((short - 0.2).abs() < 0.003, "{short}");
    assert!((best - 5.0).abs() < 0.05, "{best}");
}

#[test]
fn panel_reports_backfeed() {
    let d = format!(
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186: +=GND -=SUN\nV8 3.3V Symbol=Simulation_SPICE:VDC: 1=SUN 2=GND\n{POWER}U9 script: 3V3=3V3 GND=GND IO1=X"
    );
    let mut s = board(&d, &["wait 1ms"]);
    run(&mut s, 0.06);
    assert!(codes(&s).contains(&"solar-backfeed"), "{:?}", s.board.findings);
}

// The cell has 0.1 ohm, the resistance of a 1 Ah pouch: the numbers below are
// for that, and the default of this battery model is another one.
fn charger_module(input: &str, riset: &str, cell: &str) -> String {
    format!(
        "{input}\nC1 10uF: SUN GND\nU1 CN3065: TEMP=GND ISET=SET GND=GND VIN=SUN BAT=BAT DONE=F CHRG=B FB=BAT\n{riset}\nC2 10uF: BAT GND\nBT1 LiPo Symbol=Device:Battery_Cell Sim.Params={cell},esr=0.1: +=BAT -=GND\nV9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU9 script: 3V3=3V3 GND=GND IO1=X"
    )
}

fn battery_after(s: &mut board::Session) -> Value {
    run(s, 1.5);
    state(s, "BT1");
    run(s, 0.2);
    state(s, "BT1")
}

/// CN3065 Rev 1.0 page 8: ICH = 1800 V / 2250 ohm = 0.8 A.
/// Page 5: ISET is 2 V in constant-current mode and 0.2 V in precharge.
#[test]
fn cn3065_current_follows_riset() {
    let input = "V1 5V Symbol=Simulation_SPICE:VDC: 1=SUN 2=GND";
    let mut s = board(
        &charger_module(input, "R1 2.25k: SET GND", "mah=1000,soc=0.5"),
        &["wait 1ms"],
    );
    let b = battery_after(&mut s);
    let i = b["amps"].as_f64().unwrap();
    assert!((i + 0.8).abs() < 0.02, "{b}");
    assert!((volts(&s, "SET") - 2.0).abs() < 0.02);
    assert_eq!(state(&mut s, "U1")["phase"], "charging");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);

    act(&mut s, "BT1", "soc", json!(0.01));
    run(&mut s, 0.2);
    state(&mut s, "BT1");
    run(&mut s, 0.2);
    let b = state(&mut s, "BT1");
    assert!((b["amps"].as_f64().unwrap() + 0.08).abs() < 0.01, "{b}");
    assert!((volts(&s, "SET") - 0.2).abs() < 0.02);
    assert_eq!(state(&mut s, "U1")["phase"], "trickle");
}

/// The same equation asks for 500 mA through 3.6 kohm, while the equation
/// fixture's panel supplies at most 200 mA. The charger reduces current and
/// switches off in darkness; the battery then supplies its 100 ohm load.
#[test]
fn cn3065_follows_sun_and_stops_in_darkness() {
    let input =
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186: +=SUN -=GND\nR2 100: BAT GND";
    let mut s = board(
        &charger_module(input, "R1 3.6k: SET GND", "mah=1000,soc=0.5"),
        &["wait 1ms"],
    );
    let full = battery_after(&mut s)["amps"].as_f64().unwrap();
    let vin = volts(&s, "SUN");
    assert!((-0.2..-0.05).contains(&full), "charge {full}, VIN {vin}");
    assert!(vin >= 4.35, "{vin}");
    assert_eq!(state(&mut s, "U1")["phase"], "charging");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);

    act(&mut s, "SC1", "sun", json!(0.5));
    let half = battery_after(&mut s)["amps"].as_f64().unwrap();
    assert!(half > full && half < 0.0, "full {full}, half {half}");
    act(&mut s, "SC1", "sun", json!(0.0));
    let dark = battery_after(&mut s)["amps"].as_f64().unwrap();
    assert!(dark > 0.03 && dark < 0.05, "{dark}");
    assert_eq!(state(&mut s, "U1")["phase"], "off");
}

#[test]
fn cn3065_reports_an_open_current_setting_resistor() {
    let input = "V1 5V Symbol=Simulation_SPICE:VDC: 1=SUN 2=GND";
    let mut s = board(&charger_module(input, "", "mah=1000,soc=0.5"), &["wait 1ms"]);
    run(&mut s, 0.1);
    assert!(codes(&s).contains(&"charge-program-open"), "{:?}", s.board.findings);
    assert_eq!(state(&mut s, "U1")["phase"], "off");
}

/// DS9463 Rev 7 table 35, page 24: bit 3 of INT_CFG has to be 1 and bit 4 has
/// to be 0; e8h is what the register holds after power-up.
#[test]
fn compass_int_cfg_wants_bit_3_set() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 LIS3MDL: VDD=3V3 GND=GND SCL=SCL SDA=SDA SDO=3V3 CS=3V3\n{PULLUPS}"
    );
    for (byte, bad) in [("e8", false), ("e9", false), ("08", false), ("e1", true), ("f8", true)] {
        let mut s = board(&d, &[&format!("wait 5ms\ni2c 1 2 100k 0x1e w 30 {byte}")]);
        run(&mut s, 0.02);
        assert_eq!(
            codes(&s).contains(&"sensor-reserved-bits"),
            bad,
            "{byte}: {:?}",
            s.board.findings
        );
    }
}

/// Isc and Imp so close together leave the diode no current at maximum power:
/// the equation has no solution and must not run with NaN.
#[test]
fn panel_without_a_solution_is_refused() {
    let d =
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.198: +=SUN -=GND\nR1 100: SUN GND";
    let s = board::Session::new(board::Design::from_text(d).unwrap(), &Default::default(), &|_| None).unwrap();
    let i = s.board.design.parts.iter().position(|p| p.id == "SC1").unwrap();
    assert!(
        matches!(&s.board.placed[i].status, board::Status::Missing(why) if why.contains("imp")),
        "{:?}",
        s.board.placed[i].status
    );
}

/// Ports report steps of 0.5 mV; less than that is no reverse voltage.
#[test]
fn round_off_is_no_backfeed() {
    let d = format!(
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186,sun=0: +=SUN -=GND\nV8 0V Symbol=Simulation_SPICE:VDC Sim.Params=v=-0.0002: 1=SUN 2=GND\n{POWER}U9 script: 3V3=3V3 GND=GND IO1=X"
    );
    let mut s = board(&d, &["wait 1ms"]);
    run(&mut s, 0.06);
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Rev 1.0 page 9: TEMP at GND switches the measurement off, also when that
/// ground is a fraction of a millivolt away.
#[test]
fn cn3065_temp_at_ground_with_an_offset_still_charges() {
    let input = "V1 5V Symbol=Simulation_SPICE:VDC: 1=SUN 2=GND\nV7 0V Symbol=Simulation_SPICE:VDC Sim.Params=v=0.0002: 1=TT 2=GND";
    let d = charger_module(input, "R1 2.25k: SET GND", "mah=1000,soc=0.5").replace("TEMP=GND", "TEMP=TT");
    let mut s = board(&d, &["wait 1ms"]);
    run(&mut s, 0.5);
    assert_eq!(state(&mut s, "U1")["phase"], "charging");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Power-up content is not named in the data sheet; the model starts with zero.
/// 0x5a with bit 3 changed is 0x52.
#[test]
fn a_flipped_bit_is_read_back_and_shown() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=SCL IO2=SDA IO3=X\nM1 FM24CL64B: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND\n{PULLUPS}"
    );
    let script = "wait 2ms\ni2c 1 2 400k 0x50 w 01 00 5a\nwait 10ms\ni2c 1 2 400k 0x50 w 01 00 r 1";
    let mut s = board(&d, &[script]);
    run(&mut s, 0.005);
    act(&mut s, "M1", "flip", json!({"address": 256, "bit": 3}));
    run(&mut s, 0.02);
    assert_eq!(log(&s, "U1").last().unwrap(), "i2c ok 52");
    act(&mut s, "M1", "peek", json!({"address": 255, "length": 3}));
    let m = state(&mut s, "M1");
    assert_eq!(m["window"]["hex"], "005200", "{m}");
    assert_eq!((m["flips"].as_u64(), m["writes"].as_u64()), (Some(1), Some(1)));
    for bad in [
        json!({"address": 8192, "bit": 0}),
        json!({"address": 0, "bit": 8}),
        json!(3),
    ] {
        assert!(
            s.command(&json!({"part": "M1", "do": "flip", "value": bad})).is_err(),
            "{bad}"
        );
    }
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn a_panel_without_ratings_is_a_finding() {
    let d = "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2: +=SUN -=GND\nR1 100: SUN GND";
    let s = board::Session::new(board::Design::from_text(d).unwrap(), &Default::default(), &|_| None).unwrap();
    assert_eq!(codes(&s), ["solar-ratings"]);
}

fn orbiting(extra: &str) -> board::Session {
    let d = format!(
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186{extra}: +=SUN -=GND\nR1 1M: SUN GND\n{POWER}U9 script: 3V3=3V3 GND=GND IO1=X"
    );
    board(&d, &["wait 1ms"])
}

/// Runs to a moment and tells whether the panel, nearly open, gives its 6 V or nothing.
fn lit_at(s: &mut board::Session, seconds: f64) -> bool {
    let now = s.board.t as f64 * 1e-12;
    run(s, seconds - now);
    let v = volts(s, "SUN");
    assert!(v.abs() < 0.01 || (v - 6.0).abs() < 0.03, "{v} V at {seconds} s");
    v > 3.0
}

/// A round of 10 s at 100 times speed lasts 0.1 s; with 0.4 in shadow it is
/// light until 60 ms and dark until 100 ms.
#[test]
fn a_panel_follows_day_and_night() {
    let mut s = orbiting(",orbit=10,eclipse=0.4,speed=100");
    for (at, lit) in [
        (0.001, true),
        (0.059, true),
        (0.061, false),
        (0.099, false),
        (0.101, true),
        (0.159, true),
        (0.161, false),
    ] {
        assert_eq!(lit_at(&mut s, at), lit, "{at} s");
    }
    let p = state(&mut s, "SC1");
    assert_eq!(
        (p["eclipse"].as_bool(), p["light"].as_f64(), p["sun"].as_f64()),
        (Some(true), Some(0.0), Some(1.0)),
        "{p}"
    );

    // Starting half a round in: light for another tenth of a round, 10 ms.
    let mut s = orbiting(",orbit=10,eclipse=0.4,phase=0.5,speed=100");
    for (at, lit) in [(0.009, true), (0.011, false), (0.049, false), (0.051, true)] {
        assert_eq!(lit_at(&mut s, at), lit, "{at} s");
    }
}

#[test]
fn an_orbit_is_set_and_ended_by_command() {
    let mut s = orbiting("");
    assert!(lit_at(&mut s, 0.02));
    act(
        &mut s,
        "SC1",
        "orbit",
        json!({"period": 10, "eclipse": 0.4, "speed": 100}),
    );
    assert!(lit_at(&mut s, 0.079));
    assert!(!lit_at(&mut s, 0.081));
    act(&mut s, "SC1", "orbit", json!(false));
    assert!(lit_at(&mut s, 0.2));
    for bad in [
        json!({"period": 0}),
        json!({"period": 10, "eclipse": 2}),
        json!({"period": 10, "speed": 1e9}),
        json!("day"),
    ] {
        assert!(
            s.command(&json!({"part": "SC1", "do": "orbit", "value": bad})).is_err(),
            "{bad}"
        );
    }
    act(&mut s, "SC1", "sun", json!(7));
    assert_eq!(state(&mut s, "SC1")["sun"].as_f64(), Some(1.0));
}

/// Open circuit a panel drives no current; on 26.88 ohm it gives Imp.
#[test]
fn panel_state_shows_the_current_it_gives() {
    let d = format!(
        "SC1 panel Symbol=Device:Solar_Cells Sim.Params=voc=6,isc=0.2,vmp=5,imp=0.186: +=SUN -=GND\nR1 26.881720430107527: SUN GND\n{POWER}U9 script: 3V3=3V3 GND=GND IO1=X"
    );
    let mut s = board(&d, &["wait 1ms"]);
    run(&mut s, 0.02);
    let amps = state(&mut s, "SC1")["amps"].as_f64().unwrap();
    assert!((amps - 0.186).abs() < 0.002, "{amps}");
}

// -- MAX6373 and MAX6374 ------------------------------------------------------

/// SET2 SET1 SET0 as three bits, each pin wired to a supply rail.
fn dog(part: &str, set: u8, script: &str) -> board::Session {
    let pin = |bit: u8| if set >> bit & 1 != 0 { "3V3" } else { "GND" };
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=WDI IO2=WDO\nM1 {part}: VCC=3V3 GND=GND WDI=WDI SET0={} SET1={} SET2={} WDO=WDO\n{}",
        pin(0),
        pin(1),
        pin(2),
        if part.starts_with("MAX6373") {
            "R1 10k: 3V3 WDO\n"
        } else {
            "R1 100k: WDO GND\n"
        }
    );
    board(&d, &[script])
}

/// Moments of the resets, in milliseconds.
fn resets(s: &board::Session) -> Vec<f64> {
    let found = s.board.findings.iter().filter(|f| f.code == "watchdog-reset");
    found.map(|f| f.t as f64 * 1e-9).collect()
}

fn near(got: &[f64], want: &[f64]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.002)
}

/// SET 000: 300 us setup, 3 ms startup delay, WDO low for 100 ms, then 3 ms
/// again: resets at 3.3 ms and 106.3 ms.
#[test]
fn max6373_resets_a_silent_program() {
    let mut s = dog("MAX6373", 0, "in 2\nout 1 0");
    run(&mut s, 0.0032);
    assert!(volts(&s, "WDO") > 3.0);
    run(&mut s, 0.0002);
    assert!(volts(&s, "WDO") < 0.4);
    assert_eq!(state(&mut s, "M1")["wdo"], true);
    run(&mut s, 0.0998);
    assert!(volts(&s, "WDO") < 0.4);
    run(&mut s, 0.0002);
    assert!(volts(&s, "WDO") > 3.0);
    run(&mut s, 0.004);
    show(&s);
    assert!(near(&resets(&s), &[3.3, 106.3]), "{:?}", resets(&s));
}

/// SET 000: edges every 2 ms keep it quiet. A script starts 1 ms after power-up,
/// so the last edge (the tenth) is at 21 ms and WDO falls 3 ms later.
#[test]
fn max6373_is_fed_by_both_edges() {
    let script = "out 1 0\n".to_string() + &"wait 2ms\nout 1 1\nwait 2ms\nout 1 0\n".repeat(5);
    let mut s = dog("MAX6373", 0, &script);
    run(&mut s, 0.03);
    show(&s);
    assert!(near(&resets(&s), &[24.0]), "{:?}", resets(&s));
}

/// SET 101: no timeout until the first edge, then 1 s. SET 100: 200 us and
/// 30 us. SET 110 waits for an edge as well.
#[test]
fn max6373_first_edge_and_short_modes() {
    let mut s = dog("MAX6373", 5, "out 1 0\nwait 10ms\nout 1 1");
    run(&mut s, 1.010);
    assert!(resets(&s).is_empty());
    run(&mut s, 0.002);
    assert!(near(&resets(&s), &[1011.0]), "{:?}", resets(&s));

    let mut s = dog("MAX6373", 4, "out 1 0");
    run(&mut s, 0.001);
    assert!(near(&resets(&s), &[0.5]), "{:?}", resets(&s));

    let mut s = dog("MAX6373", 6, "out 1 0");
    run(&mut s, 0.5);
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Edges during the 300 us setup time are not seen: in mode 101 the watchdog
/// still waits for its first edge.
#[test]
fn max6373_ignores_edges_during_setup() {
    // A script starts after the setup time of power-up, so the edges come in the
    // setup time of a change of SET: SET2 goes high, 001 becomes 101.
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=WDI IO3=S2\nM1 MAX6373: VCC=3V3 GND=GND WDI=WDI SET0=3V3 SET1=GND SET2=S2 WDO=WDO\nR1 10k: 3V3 WDO"
    );
    let mut s = board(&d, &["out 1 0\nout 3 1\nwait 100us\nout 1 1\nwait 100us\nout 1 0"]);
    run(&mut s, 1.5);
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn max6373_can_be_disabled() {
    let mut s = dog("MAX6373", 3, "out 1 0");
    run(&mut s, 1.0);
    assert_eq!(codes(&s), ["watchdog-disabled"]);
    assert_eq!(state(&mut s, "M1")["phase"], "disabled");
    assert!(volts(&s, "WDO") > 3.0);
}

/// Push-pull, 1 ms pulse: low from 3.3 to 4.3 ms, again from 7.3 ms.
#[test]
fn max6374_drives_both_levels() {
    let mut s = dog("MAX6374", 0, "in 2\nout 1 0");
    for (at, high) in [
        (0.0032, true),
        (0.0034, false),
        (0.0042, false),
        (0.0044, true),
        (0.0072, true),
        (0.0074, false),
    ] {
        let now = s.board.t as f64 * 1e-12;
        run(&mut s, at - now);
        assert_eq!(volts(&s, "WDO") > 3.0, high, "{at} s: {} V", volts(&s, "WDO"));
    }
    assert!(near(&resets(&s), &[3.3, 7.3]), "{:?}", resets(&s));
}

/// SET0 goes high 3 ms after power-up (2 ms after the start of the script): 000
/// becomes 001, which starts over with 300 us setup and 3 s delay.
#[test]
fn max6373_starts_over_when_set_changes() {
    let d = format!(
        "{POWER}U1 script: 3V3=3V3 GND=GND IO1=WDI IO3=S0\nM1 MAX6373: VCC=3V3 GND=GND WDI=WDI SET0=S0 SET1=GND SET2=GND WDO=WDO\nR1 10k: 3V3 WDO"
    );
    let mut s = board(&d, &["out 3 0\nout 1 0\nwait 2ms\nout 3 1"]);
    run(&mut s, 3.0);
    assert!(resets(&s).is_empty(), "{:?}", resets(&s));
    run(&mut s, 0.01);
    assert!(near(&resets(&s), &[3003.3]), "{:?}", resets(&s));
}

#[test]
fn max6373_wiring_mistakes_are_named() {
    let d = format!(
        "{POWER}M1 MAX6373: VCC=3V3 GND=GND WDI=- SET0=- SET1=GND SET2=GND WDO=WDO\nTP1 TestPoint: WDO\nR2 100k: WDO X"
    );
    let mut s = board_with_open(&d);
    run(&mut s, 0.001);
    let found = codes(&s);
    for code in ["watchdog-set-open", "watchdog-wdi-open", "watchdog-no-pullup"] {
        assert!(found.contains(&code), "{code}: {found:?}");
    }
}

/// Like `board`, but with parts that stay open, such as test points.
fn board_with_open(d: &str) -> board::Session {
    board::Session::new(board::Design::from_text(d).unwrap(), &Default::default(), &|_| None).unwrap()
}

/// Below 2.5 V the model does nothing (its own choice: the data sheet gives no
/// supply monitoring).
#[test]
fn max6373_without_supply_does_nothing() {
    let d = "V9 2V Symbol=Simulation_SPICE:VDC: 1=LOW 2=GND\nM1 MAX6373: VCC=LOW GND=GND WDI=GND SET0=GND SET1=GND SET2=GND WDO=WDO\nR1 10k: LOW WDO";
    let mut s = board(d, &[]);
    run(&mut s, 0.2);
    assert!(resets(&s).is_empty());
    assert_eq!(state(&mut s, "M1")["phase"], "off");
}
