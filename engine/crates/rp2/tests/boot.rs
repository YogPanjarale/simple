//! Programs of the pico-examples, unchanged, started by the real boot ROM.

use rp2::{Parts, Rp2040};
use silicon::chip::{Chip, Event, RunStop, Severity, Stamped};
use silicon::time::{Ps, MS, SEC};

const LED: u8 = 25;

/// The boot ROM is not in the repository; without it these tests have nothing to run.
fn chip(program: &str) -> Option<Rp2040> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/");
    let Ok(rom) = std::fs::read(format!("{folder}rom/rp2040-b2.elf")) else {
        eprintln!("skipped: scripts/rp2040-rom.sh fetches the boot ROM");
        return None;
    };
    let mut chip = Rp2040::new(&rom, Parts::PICO).unwrap();
    let program = std::fs::read(format!("{folder}fixtures/{program}.elf")).unwrap();
    chip.load(&silicon::elf::elf(&program).unwrap()).unwrap();
    Some(chip)
}

/// Times at which a pad was driven to another level than before, starting with `level`.
fn edges(chip: &mut Rp2040, wanted: u8, level: bool) -> Vec<(Ps, bool)> {
    edges_in(&chip.drain_events(), wanted, level)
}

fn edges_in(events: &[Stamped], wanted: u8, mut level: bool) -> Vec<(Ps, bool)> {
    let mut edges = Vec::new();
    for stamped in events {
        let Event::Pad { pin, pad } = stamped.event;
        let Some(drive) = pad.drive.filter(|_| pin == wanted) else {
            continue;
        };
        let high = drive.volts > 1.0;
        if high != level {
            edges.push((stamped.t, high));
            level = high;
        }
    }
    edges
}

fn no_errors(chip: &mut Rp2040) {
    let findings = chip.drain_findings();
    let errors: Vec<_> = findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn the_real_boot_rom_starts_a_program_that_blinks() {
    let Some(mut chip) = chip("blink") else { return };
    chip.run(2 * SEC);
    no_errors(&mut chip);
    let edges = edges(&mut chip, LED, false);
    assert!(edges.len() >= 7, "{edges:?}");
    assert!(edges[0].0 < 50 * MS, "the first light comes at {} ps", edges[0].0);
    for pair in edges.windows(2) {
        let half = pair[1].0 - pair[0].0;
        assert!(half.abs_diff(250 * MS) < MS / 10, "half a period took {half} ps");
    }
}

/// Stands for a character without its stop bit.
const BROKEN: char = '\u{FFFD}';

/// What a listener at 115200 baud hears on a pad.
fn heard(chip: &mut Rp2040, pin: u8) -> String {
    heard_in(&chip.drain_events(), pin)
}

fn heard_in(events: &[Stamped], pin: u8) -> String {
    const BIT: Ps = SEC / 115_200;
    let edges = edges_in(events, pin, true);
    let level = |t: Ps| {
        let after = edges.partition_point(|edge| edge.0 <= t);
        after == 0 || edges[after - 1].1
    };
    let (mut text, mut free) = (String::new(), 0);
    for &(start, high) in &edges {
        if high || start < free {
            continue;
        }
        let bit = |n: u64| level(start + n * BIT + BIT / 2);
        if edges[edges.len() - 1].0 < start + 9 * BIT && !bit(9) {
            // The run ended in the middle of this byte.
            break;
        }
        let byte = (0..8).fold(0, |byte, n| byte | (bit(n + 1) as u8) << n);
        free = start + 9 * BIT + BIT / 2;
        text.push(if !bit(0) && bit(9) { byte as char } else { BROKEN });
    }
    text.replace('\r', "")
}

/// Runs a program and looks for what it prints when all goes well.
fn prints(program: &str, time: Ps, wanted: &[&str]) -> Option<String> {
    let mut chip = chip(program)?;
    chip.run(time);
    no_errors(&mut chip);
    let text = heard(&mut chip, 0);
    assert!(!text.contains(BROKEN), "{program}: broken characters in\n{text}");
    for line in wanted {
        assert!(text.contains(line), "{program}: no {line:?} in\n{text}");
    }
    Some(text)
}

#[test]
fn both_cores_start_and_talk_to_each_other() {
    prints(
        "hello_multicore",
        30 * MS,
        &["It's all gone well on core 0!", "Its all gone well on core 1!"],
    );
    prints("multicore_fifo_irqs", 60 * MS, &["core 0 got 123, core 1 got 321!"]);
    prints(
        "multicore_runner",
        30 * MS,
        &["Factorial 10 is 3628800\n", "Fibonacci 10 is 55\n"],
    );
}

#[test]
fn interpolators_and_dividers_calculate() {
    prints(
        "hello_interp",
        100 * MS,
        &[
            "9 times table:\n9\n18\n27\n36\n45\n",
            "Simple blend 1:\n500\n582\n666\n",
        ],
    );
    prints(
        "hello_divider",
        80 * MS,
        &[
            "123456/-321 = -384 remainder 192\n",
            "(by operator -384) (inlined -384)\n",
        ],
    );
}

#[test]
fn alarms_come_when_they_are_due() {
    let Some(text) = prints(
        "hello_timer",
        12_500 * MS,
        &["Hello Timer!\nTimer 1 fired!\n", "Done\n"],
    ) else {
        return;
    };
    let at: Vec<u64> = text
        .lines()
        .filter_map(|line| line.strip_prefix("Repeat at ")?.parse().ok())
        .collect();
    // First from the end of one call to the next, a little more than 500 ms, then from start to start.
    let first = text.split("cancelled").next().unwrap().matches("Repeat").count();
    assert!((5..=6).contains(&first) && at.len() >= 2 * first - 1, "{text}");
    for (repeats, gap, slack) in [(&at[..first], 500_030, 10), (&at[first..], 500_000, 2)] {
        for pair in repeats.windows(2) {
            assert!((pair[1] - pair[0]).abs_diff(gap) <= slack, "{pair:?}");
        }
    }
}

#[test]
fn the_watchdog_starts_the_program_again() {
    prints(
        "hello_watchdog",
        400 * MS,
        &["Clean boot\nUpdating watchdog 0\n", "Rebooted by Watchdog!\n"],
    );
}

#[test]
fn the_frequency_counter_sees_the_change_to_48_mhz() {
    let Some(text) = prints("hello_48MHz", 100 * MS, &["Hello, 48MHz"]) else {
        return;
    };
    let khz = |name: &str| -> Vec<&str> {
        let lines = text.lines().filter(|line| line.starts_with(name));
        lines.filter_map(|line| Some(line.split('=').nth(1)?.trim())).collect()
    };
    assert_eq!(khz("clk_sys"), ["125000kHz", "48000kHz"]);
    assert_eq!(khz("clk_usb"), ["48000kHz", "48000kHz"]);
    assert_eq!(khz("pll_sys")[0], "125000kHz");
}

#[test]
fn a_stopped_system_clock_is_put_back_on_the_reference() {
    let Some(mut chip) = chip("hello_resus") else { return };
    chip.run(30 * MS);
    no_errors(&mut chip);
    // The clock stops while the first letter is on its way, which breaks it.
    assert_eq!(heard(&mut chip, 0), format!("{BROKEN}Resus event fired\n"));
}

#[test]
fn the_uart_keeps_its_rate_while_the_cores_slow_down() {
    let Some(text) = prints("clocks_detached_clk_peri", 200 * MS, &[]) else {
        return;
    };
    let khz = text
        .lines()
        .filter_map(|line| line.split("counter:").nth(1)?.trim_end_matches(" kHz").parse().ok());
    let khz: Vec<u64> = khz.collect();
    assert!(khz.len() >= 8, "{text}");
    for (i, khz) in khz.into_iter().enumerate() {
        assert!(khz.abs_diff(133_000 / (i as u64 + 1)) <= 2, "{text}");
    }
}

#[test]
fn a_low_level_alarm_fires_once_a_second() {
    let Some(text) = prints("timer_lowlevel", 4100 * MS, &[]) else {
        return;
    };
    assert_eq!(text.matches("Alarm IRQ fired\n").count(), 2, "{text}");
}

#[test]
fn the_flash_can_be_erased_and_programmed() {
    prints(
        "unique_board_id",
        30 * MS,
        &["Unique identifier: e6 60 58 38 83 21 4a 2b"],
    );
    let wanted = ["Erasing target region", "Programming successful!\n"];
    let Some(text) = prints("flash_program", 400 * MS, &wanted) else {
        return;
    };
    let erased = text
        .split("Erasing target region...\n")
        .nth(1)
        .unwrap()
        .lines()
        .nth(1)
        .unwrap();
    assert_eq!(erased.trim(), ["ff"; 16].join(" "));
}

#[test]
fn dma_copies_paces_and_checks() {
    prints("hello_dma", 30 * MS, &["Hello, world! (from DMA)"]);
    prints("dma_control_blocks", 30 * MS, &["DMA finished."]);
    prints(
        "sniff_crc",
        30 * MS,
        &["DMA sniff accumulator value: 0x0\nCRC32 check is good\n"],
    );
}

#[test]
fn dma_reads_flash_past_the_cache() {
    prints("flash_ssi_dma", 50 * MS, &["Data check ok\n"]);
    prints("flash_xip_stream", 50 * MS, &["DMA complete\n"]);
}

#[test]
fn narrow_writes_reach_every_byte_of_a_register() {
    let Some(text) = prints("narrow_io_write", 80 * MS, &[]) else {
        return;
    };
    let lines = text
        .lines()
        .filter_map(|line| line.strip_prefix("Should be ")?.split_once(": "));
    let lines: Vec<_> = lines.collect();
    assert_eq!(lines.len(), 5, "{text}");
    for (wanted, real) in lines {
        assert_eq!(wanted, real, "{text}");
    }
}

/// Period and high time of the whole periods on a pad.
fn periods(chip: &mut Rp2040, pin: u8) -> Vec<(Ps, Ps)> {
    let edges = edges(chip, pin, false);
    let from = edges.iter().position(|edge| edge.1).unwrap_or(0);
    let whole = edges[from..].windows(3).step_by(2);
    whole
        .map(|edge| (edge[2].0 - edge[0].0, edge[1].0 - edge[0].0))
        .collect()
}

#[test]
fn pwm_has_the_programmed_period_and_width() {
    let Some(mut chip) = chip("hello_pwm") else { return };
    chip.run(20 * MS);
    no_errors(&mut chip);
    let events = chip.drain_events();
    // The counter wraps after four cycles of 8 ns; one pad is high for one of them, one for three.
    for (pin, high) in [(0, 8_000), (1, 24_000)] {
        let levels = events.iter().filter_map(|stamped| {
            let Event::Pad { pin: at, pad } = stamped.event;
            Some((stamped.t, pad.drive.filter(|_| at == pin)?.volts > 1.0))
        });
        let last: Vec<_> = levels.collect::<Vec<_>>().split_off(1000)[..4].to_vec();
        let first = !last[0].1 as usize;
        assert_eq!(last[first + 1].0 - last[first].0, high, "GPIO{pin}");
        assert_eq!(last[first + 2].0 - last[first].0, 32_000, "GPIO{pin}");
    }
}

#[test]
fn a_wrap_interrupt_fades_the_led() {
    let Some(mut chip) = chip("pwm_led_fade") else { return };
    chip.run(300 * MS);
    no_errors(&mut chip);
    let periods = periods(&mut chip, LED);
    assert!(periods.len() > 100);
    // 65536 counts of 4 cycles; the width is the square of a number that grows by one.
    let root = ((periods[0].1 / 32_000) as f64).sqrt() as u64;
    for (i, (period, high)) in periods.into_iter().take(100).enumerate() {
        assert_eq!((period, high / 32_000), (65536 * 4 * 8_000, (root + i as u64).pow(2)));
    }
}

#[test]
fn pwm_measures_what_another_slice_puts_out() {
    let Some(mut chip) = chip("pwm_measure_duty_cycle") else {
        return;
    };
    // A wire from GPIO2 to GPIO5
    chip.stop_on(1 << 2);
    let mut text = Vec::new();
    loop {
        let run = chip.run(100 * MS);
        if run.stop != RunStop::Pad(2) {
            break;
        }
        let volts = chip.pad(2).drive.map_or(0.0, |drive| drive.volts);
        chip.set_pad(run.at, 5, volts);
        text.append(&mut chip.drain_events());
    }
    no_errors(&mut chip);
    text.append(&mut chip.drain_events());
    let text = heard_in(&text, 0);
    let lines: Vec<_> = text.lines().filter(|line| line.starts_with("Output")).collect();
    assert_eq!(lines.len(), 5, "{text}");
    for line in lines {
        let values: Vec<f64> = line
            .split(" = ")
            .skip(1)
            .map(|part| part.split('%').next().unwrap().parse().unwrap())
            .collect();
        assert!((values[0] - values[1]).abs() < 0.2, "{line}");
    }
}

#[test]
fn a_uart_interrupt_answers_each_character() {
    const BIT: Ps = SEC / 115_200;
    let Some(mut chip) = chip("uart_advanced") else { return };
    chip.set_pad(0, 1, 3.3);
    chip.run(20 * MS);
    for (i, letter) in b"HAL".iter().enumerate() {
        let start = 20 * MS + i as Ps * 10 * BIT;
        // Start bit, eight data bits, stop bit
        let frame = (*letter as u32) << 1 | 1 << 9;
        for bit in 0..10 {
            let at = start + bit * BIT;
            chip.run(at);
            chip.set_pad(at, 1, if frame >> bit & 1 != 0 { 3.3 } else { 0.0 });
        }
    }
    chip.run(22 * MS);
    no_errors(&mut chip);
    // Each comes back plus one.
    assert_eq!(heard(&mut chip, 0), "\nHello, uart interrupts\nIBM");
}

#[test]
fn pad_interrupts_name_the_edge() {
    let Some(mut chip) = chip("hello_gpio_irq") else { return };
    chip.run(20 * MS);
    chip.drain_events();
    for (i, volts) in [3.3, 0.0, 3.3].into_iter().enumerate() {
        let now = (20 + 5 * i as Ps) * MS;
        chip.set_pad(now, 2, volts);
        chip.run(now + 5 * MS);
        let wanted = ["GPIO 2 EDGE_RISE\n", "GPIO 2 EDGE_FALL\n"][i % 2];
        assert_eq!(heard(&mut chip, 0), wanted);
    }
    no_errors(&mut chip);
}

#[test]
fn assembly_without_an_sdk_blinks() {
    let Some(mut chip) = chip("blink-asm") else { return };
    chip.run(SEC);
    no_errors(&mut chip);
    assert!(edges(&mut chip, LED, false).len() >= 2);
}
