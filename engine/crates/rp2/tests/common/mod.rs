//! What the tests share. Not every test needs all of it.
#![allow(dead_code)]

use rp2::{Parts, Rp2040};
use silicon::chip::{Chip, Event, RunStop, Severity, Source, Stamped};
use silicon::time::{Ps, SEC};

/// The boot ROM is not in the repository; without it these tests have nothing to run.
pub fn chip(program: &str) -> Option<Rp2040> {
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
pub fn edges(chip: &mut Rp2040, wanted: u8, level: bool) -> Vec<(Ps, bool)> {
    edges_in(&chip.drain_events(), wanted, level)
}

pub fn edges_in(events: &[Stamped], wanted: u8, mut level: bool) -> Vec<(Ps, bool)> {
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

pub fn no_errors(chip: &mut Rp2040) {
    let findings = chip.drain_findings();
    let errors: Vec<_> = findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

/// Stands for a character without its stop bit.
pub const BROKEN: char = '\u{FFFD}';

/// What a listener at 115200 baud hears on a pad.
pub fn heard(chip: &mut Rp2040, pin: u8) -> String {
    heard_in(&chip.drain_events(), pin)
}

pub fn heard_in(events: &[Stamped], pin: u8) -> String {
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
pub fn prints(program: &str, time: Ps, wanted: &[&str]) -> Option<String> {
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

/// Period and high time of the whole periods on a pad.
pub fn periods(chip: &mut Rp2040, pin: u8) -> Vec<(Ps, Ps)> {
    let edges = edges(chip, pin, false);
    let from = edges.iter().position(|edge| edge.1).unwrap_or(0);
    let whole = edges[from..].windows(3).step_by(2);
    whole
        .map(|edge| (edge[2].0 - edge[0].0, edge[1].0 - edge[0].0))
        .collect()
}

/// Runs with some pads wired together, without any delay in the wires. A net is low if anybody
/// pulls it down hard, then high if anybody drives it, and otherwise what the pulls make of it.
pub fn run_wired(chip: &mut Rp2040, until: Ps, nets: &[&[u8]]) -> Vec<Stamped> {
    let mut events = Vec::new();
    chip.stop_on(nets.iter().copied().flatten().fold(0, |pads, pad| pads | 1 << pad));
    loop {
        let run = chip.run(until);
        events.append(&mut chip.drain_events());
        if !matches!(run.stop, RunStop::Pad(_)) {
            return events;
        }
        // Several pads may have moved at once.
        for net in nets {
            let pads: Vec<_> = net.iter().map(|&pad| chip.pad(pad)).collect();
            let lowest =
                |sources: &mut dyn Iterator<Item = Source>| sources.map(|source| source.volts).reduce(f64::min);
            let driven = lowest(&mut pads.iter().filter_map(|pad| pad.drive));
            let highest_pull = pads
                .iter()
                .filter_map(|pad| pad.pull)
                .map(|pull| pull.volts)
                .fold(0.0, f64::max);
            for &pad in *net {
                chip.set_pad(run.at, pad, driven.unwrap_or(highest_pull));
            }
        }
    }
}
