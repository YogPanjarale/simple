//! Generated programs and a program full of exceptions, against what QEMU 8.2 answered.
//!
//! `fixtures/<core>.elf` is a few thousand random instruction sequences, run by `src/start.S` and
//! `src/harness.c` with random registers; `<core>.crc` has a CRC-32 of the registers after each.
//! `<core>-system.elf` is `src/system.c`, and `<core>-system.out` what it logged.

mod common;

use arm::Config;
use common::{fixture, run_program};

/// CRC-32 as in zlib.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ byte as u32, |crc, _| {
            if crc & 1 != 0 {
                crc >> 1 ^ 0xEDB8_8320
            } else {
                crc >> 1
            }
        })
    })
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks()
        .0
        .iter()
        .map(|&word| u32::from_le_bytes(word))
        .collect()
}

/// QEMU's boards have 32 interrupts, and all priority bits on ARMv7-M.
fn as_in_qemu(config: Config) -> Config {
    let v7 = config.arch != arm::Arch::V6M;
    Config {
        interrupts: 32,
        priority_bits: if v7 { 8 } else { 2 },
        mpu_regions: 8,
        ..config
    }
}

/// Every case reports the registers after it, and the reference has a checksum of each report.
fn instructions(config: Config, name: &str, report: usize) {
    let expected = words(&fixture(&format!("{name}.crc")));
    let (_, output, steps) = run_program(as_in_qemu(config), &format!("{name}.elf"), 200_000_000);
    assert_eq!(output.len(), expected.len() * report);
    let wrong: Vec<usize> = (0..expected.len())
        .filter(|&i| crc32(&output[i * report..][..report]) != expected[i])
        .collect();
    println!(
        "{name}: {} of {} cases agree, {steps} steps",
        expected.len() - wrong.len(),
        expected.len()
    );
    if let Some(&first) = wrong.first() {
        let state = words(&output[first * report..][..report]);
        panic!(
            "{} cases differ: {:?}\ncase {first} ends with {state:x?}",
            wrong.len(),
            &wrong[..wrong.len().min(40)]
        );
    }
}

/// `other` lists places where QEMU differs from the manual: index, its value, ours.
fn system(config: Config, name: &str, other: &[(usize, u32, u32)]) {
    let mut expected = words(&fixture(&format!("{name}-system.out")));
    for &(at, theirs, ours) in other {
        assert_eq!(expected[at], theirs);
        expected[at] = ours;
    }
    let (_, output, _) = run_program(as_in_qemu(config), &format!("{name}-system.elf"), 50_000_000);
    let output = words(&output);
    let same = output.iter().zip(&expected).take_while(|(a, b)| a == b).count();
    println!("{name}-system: {same} of {} words agree", expected.len());
    if same < expected.len() || output.len() != expected.len() {
        let part = same.saturating_sub(40)..same + 8;
        panic!(
            "word {same} differs\n ours {:x?}\n QEMU {:x?}",
            &output[part.start..part.end.min(output.len())],
            &expected[part.start..part.end.min(expected.len())]
        );
    }
}

#[test]
fn m0_instructions() {
    instructions(Config::cortex_m0plus(), "m0", 64);
}

#[test]
fn m0_exceptions() {
    system(Config::cortex_m0plus(), "m0", &[]);
}

#[test]
fn m3_instructions() {
    instructions(Config::cortex_m3(), "m3", 64);
}

#[test]
fn m3_exceptions() {
    // ExceptionReturn(), ARMv7-M B1.5.8, keeps the lower bits of a bad return value in LR. QEMU sets
    // bit 4, which has no meaning without a floating-point unit.
    let bad_return = (9532, 0xFFFF_FFF0, 0xFFFF_FFE0);
    system(Config::cortex_m3(), "m3", &[FEATURES[0], FEATURES[1], bad_return]);
}

#[test]
fn m4_instructions() {
    instructions(Config::cortex_m4f(), "m4", 196);
}

#[test]
fn m4_exceptions() {
    system(Config::cortex_m4f(), "m4", &FEATURES);
}

/// ID_MMFR0 and ID_MMFR2 of the Cortex-M3 and M4 TRMs (table 4-1); QEMU has other values.
const FEATURES: [(usize, u32, u32); 2] = [(31, 0x30, 0x0010_0030), (35, 0, 0x0100_0000)];
