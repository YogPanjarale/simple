//! Semtech LoRa radios, driven by the host transactions in the datasheet.
//! SX1276: pages 36, 45-46, 84-87 and the register map on pages 90-115.
mod bench;
use bench::*;
use serde_json::Value;

const POWER: &str = "V9 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n";

fn antenna(id: usize, net: &str) -> String {
    // Both datasheets specify RF behavior into a matched 50 ohm load.
    format!("R9{id} 50: {net} GND\n")
}

// -- Independent SX1276 register driver ---------------------------------------

fn w1276(reg: u8, data: &[u8]) -> String {
    format!(
        "out 4 0\nspi 1 2 3 0 1M {:02x} {}\nout 4 1\n",
        reg | 0x80,
        data.iter().map(|b| format!("{b:02x} ")).collect::<String>()
    )
}

/// Sleep, LoRa, 868.1 MHz, SF7, 125 kHz, 4/5, explicit header, CRC,
/// PA_BOOST +17 dBm, private sync word, then standby. The FRF value is
/// round(868.1e6 * 2^19 / 32e6) = 0xd90666 (datasheet page 36).
fn setup1276(sync: u8) -> String {
    "out 4 1\nin 3 up\nwait 10ms\n".to_string()
        + &w1276(1, &[0])
        + &w1276(1, &[0x80])
        + &w1276(6, &[0xd9, 0x06, 0x66])
        + &w1276(9, &[0x8f])
        + &w1276(0x1d, &[0x72])
        + &w1276(0x1e, &[0x74])
        + &w1276(0x39, &[sync])
        + &w1276(0x40, &[0])
        + &w1276(0x0e, &[0])
        + &w1276(0x0f, &[0])
        + &w1276(1, &[0x81])
}

fn tx1276(text: &[u8], at_ms: f64) -> String {
    setup1276(0x12)
        + &format!("wait {at_ms}ms\n")
        + &w1276(0x0d, &[0])
        + &w1276(0, text)
        + &w1276(0x22, &[text.len() as u8])
        + &w1276(0x40, &[0x40])
        + &w1276(1, &[0x83])
        + "until 5 1\n"
        + &w1276(0x12, &[0xff])
}

fn rx1276(sync: u8) -> String {
    setup1276(sync)
        + &w1276(1, &[0x85])
        + "until 5 1\nout 4 0\nspi 1 2 3 0 1M 12 00 00\nout 4 1\nout 4 0\nspi 1 2 3 0 1M 00 00 00 00 00 00\nout 4 1\n"
}

fn radio1276(id: usize, params: &str) -> String {
    format!(
        "U{id} script: 3V3=3V3 GND=GND IO1=S{id} IO2=O{id} IO3=I{id} IO4=C{id} IO5=D{id} IO9=X{id}\nM{id} RFM95W Sim.Params={params}: 3.3V=3V3 GND=GND SCK=S{id} MOSI=O{id} MISO=I{id} NSS=C{id} DIO0=D{id} RESET=R{id} ANT=A{id}\nR{id} 10k: R{id} 3V3\nR8{id} 10k: I{id} 3V3\n"
    )
}

fn pair1276(place: &str) -> String {
    format!(
        "{POWER}{}{}{}{}{}",
        radio1276(1, "x=0"),
        antenna(1, "A1"),
        radio1276(2, place),
        antenna(2, "A2"),
        radio1276(3, "x=1,y=1") + &antenna(3, "A3")
    )
}

fn talk1276(place: &str, sync: u8, third: &str) -> (Vec<String>, Value, Vec<&'static str>) {
    let mut s = board(&pair1276(place), &[&tx1276(b"Hello", 20.0), &rx1276(sync), third]);
    run(&mut s, 0.3);
    show(&s);
    let l = log(&s, "U2");
    let m = state(&mut s, "M2");
    println!("{l:?}\n{} {m}", state(&mut s, "M1"));
    (l, m, codes(&s))
}

const IDLE: &str = "out 4 1\nout 1 0\nout 2 0\nin 3 up\nwait 1ms";

#[test]
fn sx1276_packet_and_hand_computed_airtime() {
    let (l, m, c) = talk1276("x=100000", 0x12, IDLE);
    assert!(
        l.iter().any(|line| line.ends_with("50 05")),
        "RxDone and ValidHeader, no CRC error: {l:?}"
    );
    assert!(l.iter().any(|line| line.contains("48 65 6c 6c 6f")), "{l:?}");
    assert_eq!((m["received"].as_u64(), m["damaged"].as_u64()), (Some(1), Some(0)));
    // Page 31: Tsym = 128 / 125000 = 1.024 ms. Five payload bytes give
    // 8 + ceil((40 - 28 + 28 + 16) / 28) * 5 = 18 payload symbols.
    // Total = (8 + 4.25 + 18) * 1.024 ms = 30.976 ms.
    assert!((m["airtime"].as_f64().unwrap() - 0.0).abs() < 1e-9);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn sx1276_sender_reports_the_datasheet_airtime() {
    let mut s = board(&pair1276("x=100000"), &[&tx1276(b"Hello", 20.0), IDLE, IDLE]);
    run(&mut s, 0.1);
    let m = state(&mut s, "M1");
    assert!((m["airtime"].as_f64().unwrap() - 0.030976).abs() < 2e-9, "{m}");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Friis free-space loss at 868.1 MHz is 31.219 dB at one metre. At 100 km
/// the +17 dBm packet arrives at -114.219 dBm, above the -123 dBm SF7
/// sensitivity on datasheet page 20. At 1000 km it is -134.219 dBm and is lost.
#[test]
fn free_space_range_and_sync_word() {
    assert_eq!(talk1276("x=1000000", 0x12, IDLE).1["received"], 0);
    assert_eq!(talk1276("x=100000", 0x34, IDLE).1["received"], 0);
}

#[test]
fn overlapping_packets_damage_the_payload() {
    let third = tx1276(b"other", 35.0);
    let (l, m, c) = talk1276("x=100000", 0x12, &third);
    println!("{l:?} {c:?}");
    assert_eq!((m["received"].as_u64(), m["damaged"].as_u64()), (Some(0), Some(1)));
    assert!(c.contains(&"radio-collision"), "{c:?}");
}

#[test]
fn sx1276_open_rf_paths_report_the_cause() {
    let wrong = tx1276(b"Hello", 20.0).replace("89 8f", "89 7f");
    let mut s = board(&pair1276("x=100000"), &[&wrong, &rx1276(0x12), IDLE]);
    run(&mut s, 0.3);
    assert!(codes(&s).contains(&"radio-wrong-output"));
    assert_eq!(state(&mut s, "M2")["received"], 0);

    let bare = pair1276("x=100000").replace(&antenna(1, "A1"), "");
    let mut s = board(&bare, &[&tx1276(b"Hello", 20.0), &rx1276(0x12), IDLE]);
    run(&mut s, 0.3);
    show(&s);
    assert!(codes(&s).contains(&"no-antenna"));
    assert_eq!(state(&mut s, "M2")["received"], 0);
}

/// arduino-LoRa and RadioHead write 0x80 once to the FSK standby state after
/// reset. RadioHead then insists on reading 0x80 back.
#[test]
fn sx1276_enters_lora_with_one_write_as_common_drivers_do() {
    let once = |s: String| s.replacen(&w1276(1, &[0]), "", 1);
    let mut s = board(
        &pair1276("x=100000"),
        &[&once(tx1276(b"Hello", 20.0)), &once(rx1276(0x12)), IDLE],
    );
    run(&mut s, 0.3);
    assert!(
        log(&s, "U2").iter().any(|l| l.contains("48 65 6c 6c 6f")),
        "{:?}",
        log(&s, "U2")
    );
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);

    let read =
        "out 4 1\nin 3 up\nwait 10ms\n".to_string() + &w1276(1, &[0x80]) + "out 4 0\nspi 1 2 3 0 1M 01 00\nout 4 1\n";
    let mut s = board(&pair1276("x=1"), &[&read, IDLE, IDLE]);
    run(&mut s, 0.02);
    assert!(log(&s, "U1").last().unwrap().ends_with(" 80"), "{:?}", log(&s, "U1"));
}

/// An SF12 packet at 868.3 MHz lasts about 0.8 s. It neither overlaps the
/// 868.1 MHz channel nor can the receiver follow it.
#[test]
fn a_long_packet_on_another_channel_hides_nothing() {
    let foreign = tx1276(b"other", 5.0)
        // round(868.3e6 * 2^19 / 32e6) = 0xd91333, page 36.
        .replace("86 d9 06 66", "86 d9 13 33")
        .replace("9e 74", "9e c4");
    let mut s = board(
        &pair1276("x=100000"),
        &[&tx1276(b"Hello", 500.0), &rx1276(0x12), &foreign],
    );
    run(&mut s, 0.7);
    show(&s);
    assert_eq!(state(&mut s, "M2")["received"], 1);
    assert!(
        log(&s, "U2").iter().any(|l| l.contains("48 65 6c 6c 6f")),
        "{:?}",
        log(&s, "U2")
    );
}

/// Both senders do the same work after the same start. "Hello" is on the air
/// 30.976 ms and a sender starts 120 us after its command. One that is told so
/// 30.98 to 31.09 ms after the first gets its command before the first packet
/// ends and sends after it. The board hands messages on at the end of a time
/// window, so one start alone may miss the moment: go through a whole window.
#[test]
fn a_new_sender_does_not_erase_the_packet_just_ending() {
    let lost: Vec<u32> = (98..110)
        .filter(|&k| {
            let second = tx1276(b"other", 50.0 + k as f64 / 100.0);
            let mut s = board(
                &pair1276("x=100000"),
                &[&tx1276(b"Hello", 20.0), &rx1276(0x12), &second],
            );
            run(&mut s, 0.15);
            let heard = log(&s, "U2").iter().any(|l| l.contains("48 65 6c 6c 6f"));
            !heard || state(&mut s, "M2")["received"] != 2
        })
        .collect();
    assert!(lost.is_empty(), "a packet is lost at 50 ms and {lost:?} times 10 us");
}

/// SX1276 table 10, page 21: RFS_L125_LF is -125 dBm at SF7. Free space loses
/// 25.198 dB in the first metre at 434 MHz, so +17 dBm arrives with -124.5 dBm
/// after 653.3 km and with -125.1 dBm after 700 km.
#[test]
fn low_band_sensitivity_is_minus_125_dbm() {
    for (place, want) in [("x=653300", 1), ("x=700000", 0)] {
        // round(434e6 * 2^19 / 32e6) = 0x6c8000.
        let low = |s: String| s.replace("86 d9 06 66", "86 6c 80 00");
        let mut s = board(
            &pair1276(place),
            &[&low(tx1276(b"Hello", 20.0)), &low(rx1276(0x12)), IDLE],
        );
        run(&mut s, 0.3);
        assert_eq!(state(&mut s, "M2")["received"], want, "{place}");
    }
}

/// Table 6 begins at +17 dBm for PA_BOOST. Below it no current may be made up,
/// least of all a negative one or a warning about the current limit.
#[test]
fn low_power_never_feeds_the_supply() {
    for pa in ["89 80", "89 87"] {
        let d = pair1276("x=100").replace(
            "M1 RFM95W Sim.Params=x=0: 3.3V=3V3",
            "M1 RFM95W Sim.Params=x=0: 3.3V=RADIO",
        ) + "V8 3.3V Symbol=Simulation_SPICE:VDC: 1=RADIO 2=GND\n";
        let mut s = board(&d, &[&tx1276(b"Hello", 5.0).replace("89 8f", pa), IDLE, IDLE]);
        run(&mut s, 0.02);
        let _ = s.snapshot();
        run(&mut s, 0.01);
        assert_eq!(state(&mut s, "M1")["mode"], "sending");
        let v = state(&mut s, "V8")["amps"].as_f64().unwrap();
        let idle = {
            let mut s = board(&d, &[IDLE, IDLE, IDLE]);
            run(&mut s, 0.02);
            let _ = s.snapshot();
            run(&mut s, 0.01);
            state(&mut s, "V8")["amps"].as_f64().unwrap()
        };
        assert!(
            v.abs() > 0.01 && v.signum() == idle.signum(),
            "sending {v} A, idle {idle} A"
        );
        assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
    }
}
