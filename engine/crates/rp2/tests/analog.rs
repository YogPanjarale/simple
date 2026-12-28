//! The ADC and the real-time clock, with programs of the pico-examples.

mod common;

use common::{chip, heard_in, no_errors};
use rp2::Rp2040;
use silicon::chip::{Chip, Stamped};
use silicon::time::{Ps, MS, SEC};

/// No errors or warnings, and nothing touched that is not simulated.
fn clean(chip: &mut Rp2040) {
    let findings = chip.drain_findings();
    let bad: Vec<_> = findings
        .iter()
        .filter(|finding| finding.severity != silicon::chip::Severity::Note || finding.code.starts_with("unmodelled"))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Sends text to a pad at 115200 baud and runs for 10 ms.
fn say(chip: &mut Rp2040, events: &mut Vec<Stamped>, from: Ps, pin: u8, text: &str) {
    const BIT: Ps = SEC / 115_200;
    for (i, letter) in text.bytes().enumerate() {
        // Start bit, eight data bits, stop bit
        let frame = (letter as u32) << 1 | 1 << 9;
        for bit in 0..10 {
            let at = from + (i as Ps * 10 + bit) * BIT;
            chip.run(at);
            chip.set_pad(at, pin, if frame >> bit & 1 != 0 { 3.3 } else { 0.0 });
        }
    }
    chip.run(from + 10 * MS);
    events.append(&mut chip.drain_events());
}

/// The number after the last "0x", three digits long.
fn last_code(text: &str) -> u32 {
    let code = text
        .rsplit("0x")
        .next()
        .and_then(|rest| u32::from_str_radix(rest.get(..3)?, 16).ok());
    code.unwrap_or_else(|| panic!("{text}"))
}

#[test]
fn a_voltage_on_a_pad_is_converted() {
    let Some(mut chip) = chip("hello_adc") else { return };
    chip.set_pad(0, 26, 1.65);
    chip.run(600 * MS);
    let text = heard_in(&chip.drain_events(), 0);
    let lines: Vec<_> = text.lines().filter(|line| line.starts_with("Raw value")).collect();
    assert_eq!(lines.len(), 2, "{text}");
    let raw = lines[0].split("0x").nth(1).unwrap().split(',').next().unwrap();
    let raw = u32::from_str_radix(raw, 16).unwrap();
    assert!(raw.abs_diff(2048) <= 8, "{text}");
    clean(&mut chip);
}

#[test]
fn the_temperature_sensor_reads_the_die() {
    let Some(mut chip) = chip("onboard_temperature") else {
        return;
    };
    chip.run(50 * MS);
    let text = heard_in(&chip.drain_events(), 0);
    let degrees: f32 = text
        .split("= ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((degrees - 27.0).abs() < 2.0, "{text}");
    clean(&mut chip);
}

#[test]
fn a_console_samples_an_input_on_request() {
    let Some(mut chip) = chip("adc_console") else { return };
    chip.set_pad(0, 1, 3.3);
    chip.set_pad(0, 27, 0.8);
    chip.run(40 * MS);
    let mut events = chip.drain_events();
    say(&mut chip, &mut events, 40 * MS, 1, "c1");
    say(&mut chip, &mut events, 50 * MS, 1, "s");
    let text = heard_in(&events, 0);
    assert!(last_code(&text).abs_diff(993) <= 8, "{text}");
    no_errors(&mut chip);
}

#[test]
fn dma_takes_free_running_samples_from_the_queue() {
    let Some(mut chip) = chip("adc_dma_capture") else {
        return;
    };
    chip.set_pad(0, 26, 1.65);
    // The program waits a second before it captures.
    chip.run(1600 * MS);
    let text = heard_in(&chip.drain_events(), 0);
    assert!(text.contains("Arming DMA\n"), "{text}");
    let samples = text
        .split("Capture finished\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    // Half the range, in the eight bits the queue keeps with FCS.SHIFT.
    let samples: Vec<u32> = samples
        .split(',')
        .filter_map(|sample| sample.trim().parse().ok())
        .collect();
    assert!(
        samples.len() > 900 && samples.iter().all(|&sample| sample == 128),
        "{text}"
    );
    no_errors(&mut chip);
}

#[test]
fn the_calendar_counts_seconds() {
    let Some(mut chip) = chip("hello_rtc") else { return };
    chip.run(2500 * MS);
    let text = heard_in(&chip.drain_events(), 0);
    let both = text.contains("Friday 5 June 15:45:00 2020") && text.contains("Friday 5 June 15:45:02 2020");
    assert!(both, "{text:.200}");
    clean(&mut chip);
}

#[test]
fn an_alarm_interrupts_at_its_time() {
    let Some(mut chip) = chip("rtc_alarm") else { return };
    chip.run(5200 * MS);
    let events = chip.drain_events();
    let text = heard_in(&events, 0);
    assert!(
        text.contains("Alarm Fired At Wednesday 13 January 11:20:05 2020"),
        "{text}"
    );
    // Set to :00 at the start; the alarm is for :05. The last character goes out right after.
    let last = common::edges_in(&events, 0, true).last().unwrap().0;
    assert!(
        last.abs_diff(5 * SEC) <= 30 * MS,
        "the last character went out at {last} ps"
    );
    clean(&mut chip);
}
