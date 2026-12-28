//! Programs of the pico-examples for the PIO blocks, watched at the pads.

mod common;

use common::*;
use silicon::chip::Chip;
use silicon::time::{Ps, MS, SEC, US};

#[test]
fn adds_numbers() {
    let Some(text) = prints("pio_addition", 40 * MS, &[]) else {
        return;
    };
    let sums = text.lines().filter(|line| line.contains(" + "));
    let mut count = 0;
    for line in sums {
        let numbers = line
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|number| number.parse().ok());
        let numbers: Vec<u32> = numbers.collect();
        assert_eq!(numbers[0] + numbers[1], numbers[2]);
        count += 1;
    }
    assert!(count >= 9, "{text}");
}

#[test]
fn a_fractional_divider_keeps_the_mean_frequency() {
    let Some(mut chip) = chip("pio_squarewave") else { return };
    chip.run(10 * MS);
    no_errors(&mut chip);
    let edges = edges(&mut chip, 0, false);
    let edges = &edges[edges.len() - 401..];
    // 2.5 cycles of 8 ns for each of four instructions: 12.5 MHz.
    assert_eq!(edges[400].0 - edges[0].0, 200 * 80_000);
    // Both halves have 5 cycles, never more than one more or less.
    assert!(edges
        .windows(2)
        .all(|pair| (32_000..=48_000).contains(&(pair[1].0 - pair[0].0))));
}

#[test]
fn a_counting_loop_has_the_exact_length() {
    let Some(mut chip) = chip("pio_blink") else { return };
    chip.run(1100 * MS);
    no_errors(&mut chip);
    let events = chip.drain_events();
    for (pin, hz) in [(6, 4), (11, 1)] {
        let edges = edges_in(&events, pin, false);
        assert!(edges.len() >= 2, "GPIO{pin}: {edges:?}");
        for pair in edges.windows(2) {
            assert_eq!(pair[1].0 - pair[0].0, 125_000_000 / (2 * hz) * 8_000, "GPIO{pin}");
        }
    }
}

#[test]
fn a_word_in_the_fifo_switches_the_led() {
    let Some(mut chip) = chip("hello_pio") else { return };
    chip.run(1300 * MS);
    no_errors(&mut chip);
    let edges = edges(&mut chip, 25, false);
    assert!(edges.len() >= 2);
    for pair in edges.windows(2) {
        assert!((pair[1].0 - pair[0].0).abs_diff(500 * MS) < 2 * US);
    }
}

#[test]
fn the_ws2812_signal_meets_its_datasheet() {
    let Some(mut chip) = chip("pio_ws2812") else { return };
    chip.run(300 * MS);
    no_errors(&mut chip);
    let edges = edges(&mut chip, 2, false);
    let near = |time: Ps, ns: Ps| assert!(time.abs_diff(ns * 1000) <= 8_000, "{time} ps instead of {ns} ns");
    let (mut bits, mut frames) = (0, Vec::new());
    // Ten steps of 125 ns for each bit. WS2812B-V5: a 0 is high for 220 to 380 ns, a 1 for 580 to
    // 1000 ns.
    for edge in edges.windows(3).step_by(2) {
        let (high, low) = (edge[1].0 - edge[0].0, edge[2].0 - edge[1].0);
        let one = high > 500_000;
        near(high, if one { 875 } else { 250 });
        bits += 1;
        if low > 50 * US {
            frames.push(std::mem::take(&mut bits));
        } else {
            near(low, if one { 375 } else { 1000 });
        }
    }
    // 150 pixels of 32 bits between two pauses
    assert!(
        frames.len() >= 3 && frames[1..].iter().all(|&bits| bits == 150 * 32),
        "{frames:?}"
    );
}

#[test]
fn a_uart_in_software_sends_and_receives() {
    if prints(
        "pio_uart_tx",
        20 * MS,
        &["Hello, world! (from PIO!)
"],
    )
    .is_none()
    {
        return;
    }
    let mut chip = chip("pio_uart_rx").unwrap();
    // The hardware UART of core 1 sends to the receiver in software.
    let events = run_wired(&mut chip, 100 * MS, &[&[4, 3]]);
    let text = heard_in(&events, 0);
    assert!(text.contains("Starting PIO UART RX example\n"), "{text}");
    assert!(
        text.contains("Hello, world from PIO! (Plus 2 UARTs and 2 cores, for complex reasons)"),
        "{text}"
    );
}

#[test]
fn spi_in_software_loops_back_in_all_modes() {
    let Some(text) = prints("pio_spi_loopback", 100 * MS, &[]) else {
        return;
    };
    assert_eq!(text.matches("OK\n").count(), 4, "{text}");
}

#[test]
fn i2c_in_software_finds_an_empty_bus() {
    let Some(mut chip) = chip("pio_i2c_bus_scan") else {
        return;
    };
    let events = run_wired(&mut chip, 300 * MS, &[&[2, 18], &[3, 19]]);
    let text = heard_in(&events, 0);
    assert!(
        text.contains("70 .  .  .  .  .  .  .  .  .  .  .  .  .  .  .  .\nDone.\n"),
        "{text}"
    );
}

#[test]
fn manchester_codes_survive_the_wire() {
    for program in ["pio_manchester_encoding", "pio_differential_manchester"] {
        let Some(mut chip) = chip(program) else { return };
        let text = heard_in(&run_wired(&mut chip, 50 * MS, &[&[2, 3]]), 0);
        assert!(text.ends_with("00000000\n0ff0a55a\n12345678\n"), "{program}: {text}");
    }
}

#[test]
fn infrared_has_the_right_carrier() {
    let Some(mut chip) = chip("pio_ir_loopback") else {
        return;
    };
    let events = run_wired(&mut chip, 205 * MS, &[&[14, 13]]);
    let text = heard_in(&events, 0);
    assert!(text.contains("sent: 00, 00"), "{text}");
    let up: Vec<Ps> = edges_in(&events, 14, false)
        .iter()
        .filter(|edge| edge.1)
        .map(|edge| edge.0)
        .collect();
    // 38.222 kHz
    assert!((up[2] - up[1]).abs_diff(SEC / 38_222) < 300_000);
}

#[test]
fn a_logic_analyser_sees_two_pwm_signals() {
    let Some(text) = prints("pio_logic_analyser", 60 * MS, &[]) else {
        return;
    };
    // A period of 16 samples, a quarter of it high on one pad and three quarters on the other
    for (name, high) in [("16: ", 4), ("17: ", 12)] {
        let line = text.lines().find_map(|line| line.strip_prefix(name)).unwrap().trim();
        assert_eq!(line.len(), 96, "{text}");
        let start = line.find("_-").unwrap() + 1;
        let period = "-".repeat(high) + &"_".repeat(16 - high);
        assert!(period.repeat(6).starts_with(&line[start..]), "{line}");
    }
}

#[test]
fn a_pwm_in_software_fades() {
    let Some(mut chip) = chip("pio_pwm") else { return };
    chip.run(45 * MS);
    no_errors(&mut chip);
    // The level is a square, three cycles for each count.
    let widths: Vec<Ps> = periods(&mut chip, 25).iter().map(|period| period.1 / 24_000).collect();
    assert!(widths.contains(&4) && widths.contains(&9), "{widths:?}");
}

#[test]
fn dma_feeds_a_state_machine() {
    let Some(mut chip) = chip("dma_channel_irq") else {
        return;
    };
    chip.run(150 * MS);
    no_errors(&mut chip);
    let edges = edges(&mut chip, 25, false);
    // Words with 0, 1, 2 and more ones, each 10,000 times, at 80 ns for a bit. The gap where the
    // number changes is longer.
    let short = |time: Ps| time < 32 * 80_000;
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for pair in edges.windows(2).filter(|pair| short(pair[1].0 - pair[0].0)) {
        let bits = (pair[1].0 - pair[0].0) / 80_000;
        if pair[0].1 { &mut on } else { &mut off }.push(bits);
    }
    let mut steps = on.clone();
    steps.dedup();
    assert_eq!(steps, [1, 2, 3, 4, 5]);
    assert_eq!(on.iter().filter(|&&bits| bits == 2).count(), 10_000);
    assert_eq!(off.iter().filter(|&&bits| bits == 30).count(), 10_000);
}

#[test]
fn a_clock_from_outside_shifts_bits_in() {
    let Some(mut chip) = chip("pio_clocked_input") else {
        return;
    };
    // SPI0 sends at a sixth of the system clock, the fastest the program can follow.
    let text = heard_in(&run_wired(&mut chip, 40 * MS, &[&[2, 5], &[3, 4]]), 0);
    assert_eq!(text.matches(" OK\n").count(), 8, "{text}");
    assert!(text.ends_with("Done.\n"), "{text}");
}
