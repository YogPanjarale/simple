//! Clocks on pads, saving power, and the non-maskable interrupt.

mod common;

use common::*;
use silicon::chip::{Chip, RunStop};
use silicon::time::{Ps, MS, SEC};

const CLOCK_PADS: [u8; 4] = [21, 23, 24, 25];

#[test]
fn clocks_come_out_on_pads() {
    let Some(mut chip) = chip("hello_gpout") else { return };
    chip.run(20 * MS);
    chip.drain_events();
    // Somebody wants to see the pads from here on.
    chip.stop_on(CLOCK_PADS.iter().fold(0, |pads, pad| pads | 1 << pad));
    let mut events = Vec::new();
    while chip.run(23 * MS).stop != RunStop::Until {
        events.append(&mut chip.drain_events());
    }
    no_errors(&mut chip);
    events.append(&mut chip.drain_events());
    // clk_sys / 10, clk_usb / 10 twice, clk_rtc / 10
    for (pin, hz) in CLOCK_PADS.into_iter().zip([12_500_000, 4_800_000, 4_800_000, 4_687]) {
        // The first edge is where the watching began, in the middle of a period.
        let edges = edges_in(&events, pin, false).split_off(1);
        let rising: Vec<Ps> = edges.iter().filter(|edge| edge.1).map(|edge| edge.0).collect();
        assert!(rising.len() > 8, "GPIO{pin}: {rising:?}");
        let period = (rising[rising.len() - 1] - rising[0]) / (rising.len() as u64 - 1);
        assert!((SEC / period).abs_diff(hz) <= hz / 1000 + 1, "GPIO{pin}: {period} ps");
        let high = edges[edges.len() - 2..].windows(2).map(|pair| pair[1].0 - pair[0].0);
        for high in high {
            assert!(
                (2 * high).abs_diff(period) <= period / 10 + 16_000,
                "GPIO{pin}: {high} of {period} ps"
            );
        }
    }
}

#[test]
fn a_clock_nobody_waits_for_makes_no_events() {
    let Some(mut chip) = chip("hello_gpout") else { return };
    chip.run(20 * MS);
    no_errors(&mut chip);
    let events = chip.drain_events();
    for pin in CLOCK_PADS {
        // Set up once, and never an edge.
        assert!(edges_in(&events, pin, false).is_empty(), "GPIO{pin}");
        assert!(chip.pad(pin).drive.is_some(), "GPIO{pin} is not driven");
    }
}

/// Runs until the program has printed something, keeping what it has said so far.
fn wait_for(chip: &mut rp2::Rp2040, now: &mut Ps, said: &mut Vec<silicon::chip::Stamped>, text: &str, limit: Ps) {
    let end = *now + limit;
    while !heard_in(said, 0).contains(text) {
        assert!(*now < end, "no {text:?} in {:?}", heard_in(said, 0));
        *now += MS;
        chip.run(*now);
        said.append(&mut chip.drain_events());
    }
}

/// Runs on and tells the current of the core's supply over that time.
fn current(chip: &mut rp2::Rp2040, now: &mut Ps, time: Ps) -> f64 {
    chip.current(1);
    *now += time;
    chip.run(*now);
    chip.current(1)
}

#[test]
fn deep_sleep_and_dormant_save_power_and_end_as_asked() {
    let Some(mut chip) = chip("sleepy") else { return };
    let (mut now, mut said) = (0, Vec::new());
    wait_for(&mut chip, &mut now, &mut said, "sleep until the alarm", 200 * MS);
    current(&mut chip, &mut now, 100 * MS);
    let asleep = current(&mut chip, &mut now, SEC);
    wait_for(&mut chip, &mut now, &mut said, "alarm at 2024-02-29 00:00:01", 3 * SEC);
    wait_for(&mut chip, &mut now, &mut said, "crystal dormant", 10 * MS);
    current(&mut chip, &mut now, 100 * MS);
    let dormant = current(&mut chip, &mut now, 5 * SEC);
    said.append(&mut chip.drain_events());
    assert!(!heard_in(&said, 0).contains("woke"));

    let edge = |chip: &mut rp2::Rp2040, now: &mut Ps, volts| {
        chip.set_pad(*now, 3, volts);
        *now += MS;
        chip.run(*now);
    };
    edge(&mut chip, &mut now, 3.3);
    wait_for(&mut chip, &mut now, &mut said, "pin woke the crystal", 20 * MS);
    edge(&mut chip, &mut now, 0.0);
    now += SEC;
    chip.run(now);
    said.append(&mut chip.drain_events());
    assert!(!heard_in(&said, 0).contains("ring"));
    edge(&mut chip, &mut now, 3.3);
    wait_for(&mut chip, &mut now, &mut said, "pin woke the ring oscillator", 200 * MS);
    current(&mut chip, &mut now, 10 * MS);
    let awake = current(&mut chip, &mut now, 100 * MS);
    assert!(
        dormant < 0.0005 && dormant < asleep && asleep < awake / 3.0 && awake > 0.003,
        "{dormant} {asleep} {awake}"
    );
}

/// A program in RAM: alarm 0 of the timer is masked into the NMI of core 0, whose handler
/// counts, and clears the alarm only the second time, so the NMI has to come twice.
#[test]
fn a_masked_interrupt_arrives_as_the_nmi_while_its_line_is_high() {
    const BASE: u32 = 0x2000_0000;
    const COUNT: u32 = BASE + 0x200;
    let mut bytes = vec![0; 0x100];
    // Vectors: stack, reset, NMI.
    for (word, value) in [BASE + 0x1000, BASE + 0x41, BASE + 0x81].into_iter().enumerate() {
        bytes[4 * word..4 * word + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut put = |at: usize, code: &[u16], words: &[u32]| {
        let mut at = at;
        for half in code {
            bytes[at..at + 2].copy_from_slice(&half.to_le_bytes());
            at += 2;
        }
        at = (at + 3) & !3;
        for word in words {
            bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
            at += 4;
        }
    };
    // VTOR = BASE; SYSCFG and TIMER out of reset; PROC0_NMI_MASK = 1; TIMER.INTE = 1;
    // TIMER.INTF = 1; cpsid i; b .
    put(
        0x40,
        &[
            0x4807, 0x4908, 0x6001, 0x4808, 0x4908, 0x6001, 0x4808, 0x2101, 0x6001, 0x4808, 0x6001, 0x4808, 0x6001,
            0xB672, 0xE7FE,
        ],
        &[
            0xE000_ED08,
            BASE,
            0x4000_F000,
            1 << 18 | 1 << 21,
            0x4000_4000,
            0x4005_4038,
            0x4005_403C,
        ],
    );
    // ldr r0, =COUNT; ldr r1, [r0]; adds r1, #1; str r1, [r0]; cmp r1, #2; blt 1f;
    // ldr r0, =INTF; movs r1, #0; str r1, [r0]; 1: bx lr
    put(
        0x80,
        &[
            0x4804, 0x6801, 0x3101, 0x6001, 0x2902, 0xDB02, 0x4802, 0x2100, 0x6001, 0x4770,
        ],
        &[COUNT, 0x4005_403C],
    );
    let Some(mut chip) = chip("blink") else { return };
    let image = silicon::elf::Image {
        entry: Some(BASE + 0x41),
        segments: vec![silicon::elf::Segment {
            load: BASE,
            run: BASE,
            bytes,
            family: None,
        }],
        ..Default::default()
    };
    chip.load(&image).unwrap();
    chip.run(20 * MS);
    no_errors(&mut chip);
    assert_eq!(chip.read(COUNT, 4), Some(2));
}
