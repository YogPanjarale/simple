//! Logic packages with several units and the analog switch, worked by a scripted controller
//! over the real wires. Each row of a table is set by the controller and read before
//! the next one, so every settled state is checked.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

/// Supplies of 3.3 V and 5 V; the controller drives pads 2 to 9, each on a net of its own name.
const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     V3 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=P2 IO3=P3 IO4=P4 IO5=P5 IO6=P6 IO7=P7 IO8=P8 IO9=P9\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn volts(session: &Session, net: &str) -> f64 {
    let node = session.board.design.find(net).unwrap();
    session.board.volts(node)
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

/// Each row sets the pads in turn and lasts 5 ms. The script starts 1 ms after the power, so the
/// nets are read 3 ms after a row starts.
fn table(parts: &str, pads: &[u8], rows: &[Vec<bool>], nets: &[&str]) -> (Session, Vec<Vec<f64>>) {
    let mut script = String::new();
    for row in rows {
        for (pad, high) in pads.iter().zip(row) {
            script += &format!("out {pad} {}\n", u8::from(*high));
        }
        script += "wait 5ms\n";
    }
    let mut session = session(parts, &script);
    session.run(0.004).unwrap();
    let mut readings = Vec::new();
    for _ in rows {
        readings.push(nets.iter().map(|net| volts(&session, net)).collect());
        session.run(0.005).unwrap();
    }
    (session, readings)
}

/// Every combination of the given number of inputs, the first input the lowest bit.
fn every_row(inputs: usize) -> Vec<Vec<bool>> {
    (0..1usize << inputs)
        .map(|value| (0..inputs).map(|bit| value >> bit & 1 == 1).collect())
        .collect()
}

/// Above or below the middle of a 3.3 V supply, with the margin of the output drivers.
fn high(volts: f64) -> bool {
    volts > 1.65
}

fn check_level(volts: f64, high_wanted: bool, what: &str) {
    if high_wanted {
        assert!(volts > 3.0, "{what}: {volts} V, wanted high");
    } else {
        assert!(volts < 0.3, "{what}: {volts} V, wanted low");
    }
}

/// 74HC138: outputs are low only for the selected line, when E1 and E2 are low and E3 high.
#[test]
fn the_138_decodes_every_row_of_its_truth_table() {
    let parts = "U2 74HC138: A0=P2 A1=P3 A2=P4 E1=P5 E2=P6 E3=P7 VCC=3V3 GND=GND \
                 Y0=O0 Y1=O1 Y2=O2 Y3=O3 Y4=O4 Y5=O5 Y6=O6 Y7=O7";
    let nets = ["O0", "O1", "O2", "O3", "O4", "O5", "O6", "O7"];
    let rows = every_row(6);
    let (session, readings) = table(parts, &[2, 3, 4, 5, 6, 7], &rows, &nets);
    for (row, readings) in rows.iter().zip(&readings) {
        let select = usize::from(row[0]) | usize::from(row[1]) << 1 | usize::from(row[2]) << 2;
        let enabled = !row[3] && !row[4] && row[5];
        for (line, volts) in readings.iter().enumerate() {
            let wanted_high = !(enabled && line == select);
            check_level(*volts, wanted_high, &format!("row {row:?} line {line}"));
        }
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The 5 V type reads the 3.3 V of the controller as high, and its outputs swing to 5 V.
#[test]
fn the_hct_138_decodes_at_five_volts() {
    let parts = "U2 74HCT138: A0=P2 A1=P3 A2=P4 E1=P5 E2=P6 E3=P7 VCC=5V GND=GND \
                 Y0=O0 Y1=O1 Y2=O2 Y3=O3 Y4=O4 Y5=O5 Y6=O6 Y7=O7";
    let rows = [
        vec![false, false, false, false, false, true],
        vec![true, false, true, false, false, true],
        vec![true, true, true, false, false, false],
    ];
    let nets = ["O0", "O1", "O2", "O3", "O4", "O5", "O6", "O7"];
    let (session, readings) = table(parts, &[2, 3, 4, 5, 6, 7], &rows, &nets);
    // Row 0 selects line 0, so Y0 is low and the others high.
    assert!(readings[0][0] < 0.1 && readings[0][1] > 4.9);
    assert!(readings[1][5] < 0.1 && readings[1][0] > 4.9);
    assert!(readings[2].iter().all(|volts| *volts > 4.9));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// 74HC14: six inverters, each unit on its own input and output.
#[test]
fn the_14_inverts_every_row_of_its_six_units() {
    let parts = "U2 74HC14: 1A=P2 2A=P3 3A=P4 4A=P5 5A=P6 6A=P7 VCC=3V3 GND=GND \
                 1Y=O1 2Y=O2 3Y=O3 4Y=O4 5Y=O5 6Y=O6";
    let nets = ["O1", "O2", "O3", "O4", "O5", "O6"];
    let rows = every_row(6);
    let (session, readings) = table(parts, &[2, 3, 4, 5, 6, 7], &rows, &nets);
    for (row, readings) in rows.iter().zip(&readings) {
        for (unit, volts) in readings.iter().enumerate() {
            check_level(*volts, !row[unit], &format!("row {row:?} unit {unit}"));
        }
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The input of the 74HC14 is a slow ramp from an RC network (10 kohm, 1 uF, 10 ms): the output
/// changes when the ramp passes 0.53 and 0.31 of the supply on the way up and down.
#[test]
fn schmitt_inputs_switch_at_their_thresholds_on_a_slow_ramp() {
    let parts = "U2 74HC14: 1A=RAMP 1Y=OUT 2A=GND 3A=GND 4A=GND 5A=GND 6A=GND VCC=3V3 GND=GND\n\
                 R1 10k: P2 RAMP\n\
                 C1 1u: RAMP GND\n";
    // Up, down, and up again.
    let script = "out 2 1\nwait 100ms\nout 2 0\nwait 100ms\nout 2 1\nwait 100ms\n";
    let mut session = session(parts, script);
    let mut last = None;
    let mut events = Vec::new();
    session.run(0.0005).unwrap();
    for _ in 0..600 {
        let output = high(volts(&session, "OUT"));
        if last.is_some_and(|before| before != output) {
            events.push((output, volts(&session, "RAMP")));
        }
        last = Some(output);
        session.run(0.0005).unwrap();
    }
    assert_eq!(events.len(), 3, "{events:?}");
    let (up, down) = (2.38 / 4.5 * 3.3, 1.40 / 4.5 * 3.3);
    assert!(!events[0].0 && (events[0].1 - up).abs() < 0.1, "{events:?}");
    assert!(events[1].0 && (events[1].1 - down).abs() < 0.1, "{events:?}");
    assert!(!events[2].0 && (events[2].1 - up).abs() < 0.1, "{events:?}");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// One row of the 74HC74 table: CLR_n, D, CLK, PRE_n, and the expected Q and bar of Q.
type Step = ([u8; 4], Option<(bool, bool)>);

/// 74HC74: clear and set without the clock, then clock edges that pass D; the table row where
/// both set and clear are low gives Q and its bar both high.
#[test]
fn the_74hc74_follows_its_table() {
    let parts = "U2 74HC74: ~{1CLR}=P2 1D=P3 1CLK=P4 ~{1PRE}=P5 1Q=O1 ~{1Q}=N1 \
                 ~{2CLR}=3V3 2D=GND 2CLK=GND ~{2PRE}=3V3 2Q=O2 ~{2Q}=N2 GND=GND VCC=3V3";
    // CLR_n, D, CLK, PRE_n, and the expected (Q, bar of Q); None where the data sheet leaves it open.
    let steps: [Step; 15] = [
        ([0, 1, 0, 1], Some((false, true))),
        ([1, 1, 0, 1], Some((false, true))),
        ([1, 1, 1, 1], Some((true, false))),
        ([1, 0, 1, 1], Some((true, false))),
        ([1, 0, 0, 1], Some((true, false))),
        ([1, 0, 1, 1], Some((false, true))),
        ([1, 1, 1, 0], Some((true, false))),
        ([1, 0, 0, 0], Some((true, false))),
        ([1, 0, 0, 1], Some((true, false))),
        ([0, 1, 0, 0], Some((true, true))),
        ([1, 1, 0, 1], None),
        ([1, 0, 1, 1], Some((false, true))),
        ([1, 1, 0, 1], Some((false, true))),
        ([1, 1, 1, 1], Some((true, false))),
        ([0, 1, 0, 1], Some((false, true))),
    ];
    let rows: Vec<Vec<bool>> = steps
        .iter()
        .map(|(row, _)| row.iter().map(|bit| *bit == 1).collect())
        .collect();
    let (session, readings) = table(parts, &[2, 3, 4, 5], &rows, &["O1", "N1"]);
    for (index, ((_, wanted), readings)) in steps.iter().zip(&readings).enumerate() {
        if let Some((q, bar)) = wanted {
            assert_eq!(high(readings[0]), *q, "step {index}: Q is {:.3} V", readings[0]);
            assert_eq!(
                high(readings[1]),
                *bar,
                "step {index}: bar of Q is {:.3} V",
                readings[1]
            );
        }
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// CD4017 at 3.3 V: the clock counts, reset returns to Q0, the carry is high for counts 0 to 4.
#[test]
fn the_cd4017_counts_twelve_clocks_and_carries_in_the_first_half() {
    let parts = "U2 CD4017: CLK=P2 INH=GND RST=P3 VDD=3V3 VSS=GND \
                 Q0=K0 Q1=K1 Q2=K2 Q3=K3 Q4=K4 Q5=K5 Q6=K6 Q7=K7 Q8=K8 Q9=K9 COUT=KC";
    // Reset, then twelve clock pulses; each row shows the count after its last rising edge.
    let mut rows = vec![vec![false, true], vec![false, false]];
    let mut counts = vec![0usize, 0];
    for clock in 1..=12 {
        rows.push(vec![true, false]);
        counts.push(clock % 10);
        rows.push(vec![false, false]);
        counts.push(clock % 10);
    }
    let mut nets: Vec<String> = (0..10).map(|line| format!("K{line}")).collect();
    nets.push("KC".into());
    let names: Vec<&str> = nets.iter().map(String::as_str).collect();
    let (session, readings) = table(parts, &[2, 3], &rows, &names);
    for (row, (readings, count)) in readings.iter().zip(&counts).enumerate() {
        for (line, volts) in readings.iter().take(10).enumerate() {
            check_level(*volts, line == *count, &format!("row {row} Q{line}"));
        }
        check_level(readings[10], *count < 5, &format!("row {row} carry"));
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// 74HC393: two 4 bit counters on their own clocks (falling edge), one reset for both. The
/// first counts five falling edges, the second three of them.
#[test]
fn the_393_counts_falling_edges_of_each_counter() {
    let parts = "U2 74HC393: 1CP=P2 2CP=P3 1MR=P4 2MR=P4 GND=GND VCC=3V3 \
                 1Q0=A0 1Q1=A1 1Q2=A2 1Q3=A3 2Q0=B0 2Q1=B1 2Q2=B2 2Q3=B3";
    let mut rows = vec![vec![false, false, true]];
    let mut expected = vec![(0usize, 0usize)];
    let (mut first, mut second) = (0usize, 0usize);
    for pulse in 0..5 {
        let second_high = pulse < 3;
        rows.push(vec![true, second_high, false]);
        expected.push((first, second));
        rows.push(vec![false, false, false]);
        first += 1;
        if second_high {
            second += 1;
        }
        expected.push((first, second));
    }
    let nets = ["A0", "A1", "A2", "A3", "B0", "B1", "B2", "B3"];
    let (session, readings) = table(parts, &[2, 3, 4], &rows, &nets);
    for (row, (readings, (first_count, second_count))) in readings.iter().zip(&expected).enumerate() {
        let value = |bits: &[f64]| {
            bits.iter()
                .enumerate()
                .fold(0, |sum, (bit, volts)| sum | usize::from(high(*volts)) << bit)
        };
        assert_eq!(value(&readings[0..4]), *first_count, "row {row} first counter");
        assert_eq!(value(&readings[4..8]), *second_count, "row {row} second counter");
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// 74HC4051: the common pin joins the channel chosen by S0 to S2 while E is low, and no other.
/// Every channel has a 100 kohm pull down, so an open channel reads 0 V.
#[test]
fn the_4051_passes_only_the_chosen_channel_when_enabled() {
    let mut parts = String::from("U2 74HC4051: S0=P2 S1=P3 S2=P4 E=P5 VEE=GND GND=GND VCC=3V3 COM=P9");
    for line in 0..8 {
        parts += &format!(" Y{line}=C{line}");
    }
    parts += "\n";
    for line in 0..8 {
        parts += &format!("R{line} 100k: C{line} GND\n");
    }
    // The signal is the pad on 9, held high in every row.
    let rows: Vec<Vec<bool>> = (0..16)
        .map(|value: usize| vec![value & 1 != 0, value & 2 != 0, value & 4 != 0, value & 8 != 0, true])
        .collect();
    let nets: Vec<String> = (0..8).map(|line| format!("C{line}")).collect();
    let names: Vec<&str> = nets.iter().map(String::as_str).collect();
    let (session, readings) = table(&parts, &[2, 3, 4, 5, 9], &rows, &names);
    for (value, readings) in readings.iter().enumerate() {
        let select = value & 7;
        let enabled = value & 8 == 0;
        for (line, volts) in readings.iter().enumerate() {
            if enabled && line == select {
                assert!(*volts > 3.2, "row {value}: channel {line} is {volts} V");
            } else {
                assert!(*volts < 0.05, "row {value}: channel {line} is {volts} V");
            }
        }
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// A divider of 3.3 V (10 kohm and 10 kohm, 1.65 V) carried through channel 3 in both
/// directions. The source is 5 kohm and the load 100 kohm, with 70 ohm in the switch.
#[test]
fn the_4051_carries_a_divider_both_ways() {
    let divider = "R2 10k: 3V3 DIV\nR3 10k: DIV GND\n";
    let expected = 1.65 * 100e3 / (100e3 + 5e3 + 70.0);
    // Divider on the common pin, load on channel 3.
    let forward = format!(
        "U2 74HC4051: S0=3V3 S1=3V3 S2=GND E=GND VEE=GND GND=GND VCC=3V3 COM=DIV Y3=C3\n\
         R4 100k: C3 GND\n{divider}"
    );
    let mut session_a = session(&forward, "wait 1s\n");
    session_a.run(0.02).unwrap();
    assert!(
        (volts(&session_a, "C3") - expected).abs() < 0.02,
        "{}",
        volts(&session_a, "C3")
    );
    // Divider on channel 3, load on the common pin.
    let back = format!(
        "U2 74HC4051: S0=3V3 S1=3V3 S2=GND E=GND VEE=GND GND=GND VCC=3V3 COM=LOAD Y3=DIV\n\
         R5 100k: LOAD GND\n{divider}"
    );
    let mut session_b = session(&back, "wait 1s\n");
    session_b.run(0.02).unwrap();
    assert!(
        (volts(&session_b, "LOAD") - expected).abs() < 0.02,
        "{}",
        volts(&session_b, "LOAD")
    );
    assert!(codes(&session_a).is_empty() && codes(&session_b).is_empty());
}

/// E high turns every channel off; an open E and an open VEE are found, and the switches stay off.
#[test]
fn the_4051_is_off_with_e_high_and_its_open_pins_are_found() {
    let parts = |enable: &str, vee: &str| {
        format!(
            "U2 74HC4051: S0=3V3 S1=3V3 S2=GND E={enable} VEE={vee} GND=GND VCC=3V3 COM=P9 Y3=C3\n\
             R4 100k: C3 GND\n"
        )
    };
    let mut off = session(&parts("3V3", "GND"), "out 9 1\nwait 1s\n");
    off.run(0.02).unwrap();
    assert!(volts(&off, "C3") < 0.05, "{}", volts(&off, "C3"));
    assert!(codes(&off).is_empty(), "{:?}", off.board.findings);

    let mut open_vee = session(&parts("GND", "-"), "out 9 1\nwait 1s\n");
    open_vee.run(0.02).unwrap();
    assert!(volts(&open_vee, "C3") < 0.05);
    assert!(
        codes(&open_vee).contains(&"input-open"),
        "{:?}",
        open_vee.board.findings
    );

    let mut open_enable = session(&parts("-", "GND"), "out 9 1\nwait 1s\n");
    open_enable.run(0.02).unwrap();
    assert!(volts(&open_enable, "C3") < 0.05);
    assert!(
        codes(&open_enable).contains(&"input-open"),
        "{:?}",
        open_enable.board.findings
    );
}

/// An input with no wire is found, and the outputs of its unit stay off.
#[test]
fn an_open_input_is_found_and_its_unit_stays_off() {
    let parts = "U2 74HC74: ~{1CLR}=- 1D=GND 1CLK=GND ~{1PRE}=3V3 1Q=O1 ~{1Q}=N1 \
                 ~{2CLR}=3V3 2D=GND 2CLK=GND ~{2PRE}=3V3 2Q=O2 ~{2Q}=N2 GND=GND VCC=3V3";
    let mut session = session(parts, "wait 1s\n");
    session.run(0.02).unwrap();
    assert!(codes(&session).contains(&"input-open"), "{:?}", session.board.findings);
    assert!(volts(&session, "O1") < 0.05 && volts(&session, "N1") < 0.05);
}

/// An input level between the low and the high of its family is found after a while.
#[test]
fn a_level_between_low_and_high_is_found_on_a_decoder_and_on_a_schmitt_input() {
    let decoder = "U2 74HC138: A0=DIV A1=GND A2=GND E1=GND E2=GND E3=3V3 VCC=3V3 GND=GND\n\
                   R2 10k: 3V3 DIV\nR3 10k: DIV GND\n";
    let mut decoder = session(decoder, "wait 1s\n");
    decoder.run(0.1).unwrap();
    assert!(codes(&decoder).contains(&"weak-level"), "{:?}", decoder.board.findings);

    let schmitt = "U2 74HC14: 1A=DIV 2A=GND 3A=GND 4A=GND 5A=GND 6A=GND VCC=3V3 GND=GND\n\
                   R2 10k: 3V3 DIV\nR3 10k: DIV GND\n";
    let mut schmitt = session(schmitt, "wait 1s\n");
    schmitt.run(0.1).unwrap();
    assert!(codes(&schmitt).contains(&"weak-level"), "{:?}", schmitt.board.findings);
}

/// A supply out of range is found: the 74HC type at 7 V is above 6 V, the 74HCT type at 3.3 V
/// is below 4.5 V.
#[test]
fn a_supply_out_of_range_is_found() {
    let high_supply = "V4 7V Symbol=Simulation_SPICE:VDC: 1=7V 2=GND\n\
                       U2 74HC138: A0=GND A1=GND A2=GND E1=GND E2=GND E3=3V3 VCC=7V GND=GND\n";
    let mut too_high = session(high_supply, "wait 1s\n");
    too_high.run(0.05).unwrap();
    assert!(
        codes(&too_high).contains(&"supply-high"),
        "{:?}",
        too_high.board.findings
    );

    let low_supply = "U2 74HCT14: 1A=GND 2A=GND 3A=GND 4A=GND 5A=GND 6A=GND VCC=3V3 GND=GND\n";
    let mut too_low = session(low_supply, "wait 1s\n");
    too_low.run(0.2).unwrap();
    assert!(codes(&too_low).contains(&"supply-low"), "{:?}", too_low.board.findings);
}

/// The clock counts only while INH is low; INH going low while the clock is high counts, too.
#[test]
fn the_cd4017_counts_on_either_side_of_its_clock_gate() {
    let parts = "U2 CD4017: CLK=P2 INH=P4 RST=P3 VDD=3V3 VSS=GND Q0=K0 Q1=K1 Q2=K2 Q3=K3";
    let row = |clock: u8, reset: u8, inhibit: u8| vec![clock == 1, reset == 1, inhibit == 1];
    let rows = [
        row(0, 1, 0),
        row(0, 0, 0),
        row(1, 0, 0),
        row(0, 0, 1),
        row(1, 0, 1),
        row(1, 0, 0),
    ];
    let (_, readings) = table(parts, &[2, 3, 4], &rows, &["K0", "K1", "K2"]);
    let counts: Vec<_> = readings
        .iter()
        .map(|row| row.iter().position(|&volts| high(volts)))
        .collect();
    assert_eq!(counts, [Some(0), Some(0), Some(1), Some(1), Some(1), Some(2)]);
}

/// A CD4051B at 5 V has 470 ohm, so with a load of 1 kohm a third of the voltage is lost.
#[test]
fn the_cd4051_has_the_resistance_of_its_supply() {
    let parts = "U2 CD4051: S0=GND S1=GND S2=GND E=GND VEE=GND VSS=GND VDD=5V COM=3V3 Y0=C0\nR4 1k: C0 GND";
    let mut session = session(parts, "wait 1s\n");
    session.run(0.02).unwrap();
    let expected = 3.3 * 1000.0 / 1470.0;
    assert!(
        (volts(&session, "C0") - expected).abs() < 0.01,
        "{}",
        volts(&session, "C0")
    );
}
