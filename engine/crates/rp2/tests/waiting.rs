//! The chip counts rounds of a waiting loop instead of doing them. With a debugger it does every
//! step, so that run is the reference: nothing may differ.

mod common;

use common::chip;
use rp2::Rp2040;
use silicon::chip::{Chip, Halt, RunStop, Stamped};
use silicon::debug::Debug;
use silicon::time::{Ps, MS, US};

/// Own choices: four times what the boot takes, and slices that end at any instruction of a loop.
const LENGTH: Ps = 40 * MS;
const SLICE: Ps = 7 * US + 1234;

#[derive(Debug, PartialEq)]
struct Outcome {
    events: Vec<Stamped>,
    findings: Vec<String>,
    amps: Vec<f64>,
    registers: Vec<Option<u32>>,
}

/// Runs for at most so many slices; how many it were is the length of `amps`.
fn outcome(chip: &mut Rp2040, slices: usize, every_step: bool, inputs: bool) -> Outcome {
    let mut found = Outcome {
        events: Vec::new(),
        findings: Vec::new(),
        amps: Vec::new(),
        registers: Vec::new(),
    };
    chip.attach(every_step);
    let (mut now, mut bits) = (0, 1u32);
    for _ in 0..slices {
        now += SLICE;
        let run = chip.run(now);
        if run.at < now {
            // The program is over: it ends in a breakpoint, where only a debugger stops.
            assert!(
                matches!(
                    run.stop,
                    RunStop::Halted {
                        by: Halt::Breakpoint,
                        ..
                    }
                ),
                "{run:?}"
            );
            break;
        }
        found.events.extend(chip.drain_events());
        found
            .findings
            .extend(chip.drain_findings().iter().map(|finding| format!("{finding:?}")));
        found.amps.push(chip.current(1));
        found.registers.extend(
            (0..2)
                .flat_map(|core| (0..17).map(move |number| (core, number)))
                .map(|(core, number)| chip.register(core, number)),
        );
        if inputs {
            // A shift register with feedback as the source of levels, taps 32, 22, 2 and 1.
            bits = bits >> 1 ^ (bits & 1).wrapping_neg() & 0x8020_0003;
            let pad = (bits >> 8) as u8 % 30;
            chip.set_pad(now, pad, if bits & 2 != 0 { 3.3 } else { 0.0 });
        }
    }
    found
}

/// Runs all programs both ways.
fn compare(inputs: bool) {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .filter_map(|file| {
            file.unwrap()
                .file_name()
                .to_str()?
                .strip_suffix(".elf")
                .map(String::from)
        })
        .collect();
    names.sort();
    let mut different = Vec::new();
    for name in &names {
        let (Some(mut stepped), Some(mut counted)) = (chip(name), chip(name)) else {
            return;
        };
        let expected = outcome(&mut stepped, (LENGTH / SLICE) as usize, true, inputs);
        if outcome(&mut counted, expected.amps.len(), false, inputs) != expected {
            different.push(name);
        }
    }
    assert!(different.is_empty(), "{different:?} of {} programs", names.len());
}

#[test]
fn counted_rounds_are_those_of_all_steps() {
    compare(false);
}

#[test]
fn a_level_from_outside_ends_a_wait_in_the_same_cycle() {
    compare(true);
}
