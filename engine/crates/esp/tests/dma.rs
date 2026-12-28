//! The general DMA controller by itself: copies in memory, its lists, and what it reports.

mod common;

use common::bench::{Bench, DMA_OWNS, LAST, MODELS};
use esp::Model;
use silicon::chip::{Chip, Severity};
use silicon::time::US;

const MEMORY: u32 = 1 << 4;
const CHECK_OWNER: u32 = 1 << 12;

/// Interrupt sources of the first channel pair: receive and transmit.
fn sources(model: Model) -> [u32; 2] {
    match model {
        Model::C3 => [44, 44],
        Model::C6 => [66, 69],
        Model::S3 | Model::Esp32 => unreachable!("these tests are for the RISC-V chips"),
    }
}

/// Raw interrupts of a pair in the order of the C6: receive and transmit side.
fn raw(bench: &mut Bench, pair: u32) -> [u32; 2] {
    if bench.model == Model::C6 {
        return [0, 0x30].map(|side| bench.get(bench.dma + side + 0x10 * pair));
    }
    let all = bench.get(bench.dma + 0x10 * pair);
    let pick = |bits: &[u32]| {
        bits.iter()
            .enumerate()
            .fold(0, |sum, (to, from)| sum | (all >> from & 1) << to)
    };
    [pick(&[0, 1, 2, 5, 7]), pick(&[3, 4, 6, 8])]
}

fn text(count: usize) -> Vec<u8> {
    (0..count).map(|index| (index * 7 + 3) as u8).collect()
}

#[test]
fn a_copy_goes_from_list_to_list() {
    for model in MODELS {
        for pair in 0..3 {
            let mut bench = Bench::new(model);
            let data = text(500);
            bench.put(bench.dma + 0xc0 * pair + 0x70, MEMORY);
            let (list, buffer) = bench.receive(pair, 63, &[128, 128, 512]);
            bench.send(pair, 63, &data, &[100, 300, 100]);
            assert_ne!(bench.get_bytes(buffer, 500), data, "it takes its time");
            bench.pass(20 * US);
            assert_eq!(bench.get_bytes(buffer, 500), data);
            // Done and end of frame; for the sender also the end of the whole list.
            assert_eq!(raw(&mut bench, pair), [0b11, 0b1011], "{model:?}");
            let lengths = [0, 12, 24].map(|at| bench.get(list + at));
            assert_eq!(
                lengths,
                [128 | 128 << 12, 128 | 128 << 12, 512 | 244 << 12 | LAST],
                "{lengths:x?}"
            );
            // The descriptors on which both sides ended.
            assert_eq!(bench.get(bench.dma + 0xc0 * pair + 0x88), list + 24);
            assert_eq!(bench.get(bench.dma + 0xc0 * pair + 0xe8), bench.ram + 0x100 * pair + 24);
            assert!(bench.drain_findings().is_empty());
        }
    }
}

#[test]
fn interrupts_are_raised_masked_and_cleared() {
    for model in MODELS {
        let mut bench = Bench::new(model);
        bench.put(bench.dma + 0x70, MEMORY);
        bench.receive(0, 63, &[64]);
        bench.send(0, 63, &text(64), &[64]);
        bench.pass(20 * US);
        let [rx, tx] = sources(model);
        assert!(!bench.interrupt(rx) && !bench.interrupt(tx));
        // End of frame of each side.
        let [(rx_enable, rx_bit), (tx_enable, tx_bit)] = match model {
            Model::C3 => [(8, 1 << 1), (8, 1 << 4)],
            Model::C6 => [(8, 1 << 1), (0x38, 1 << 1)],
            Model::S3 | Model::Esp32 => unreachable!("these tests are for the RISC-V chips"),
        };
        let dma = bench.dma;
        for (source, enable, bit) in [(rx, rx_enable, rx_bit), (tx, tx_enable, tx_bit)] {
            bench.put(dma + enable, bit);
            assert_eq!(bench.get(dma + enable - 4), bit, "status");
            assert!(bench.interrupt(source), "{model:?}");
            bench.put(dma + enable + 4, bit);
            assert!(!bench.interrupt(source));
            assert_eq!(bench.get(dma + enable - 8) & bit, 0);
        }
    }
}

/// Software owns a descriptor whose top bit is clear.
#[test]
fn ownership_is_checked_on_demand() {
    for model in MODELS {
        for (check, copied) in [(0, true), (CHECK_OWNER, false)] {
            let mut bench = Bench::new(model);
            let (dma, ram) = (bench.dma, bench.ram);
            bench.put(dma + 0x70, MEMORY);
            bench.put(dma + 0xd4, check);
            bench.receive(0, 63, &[64]);
            bench.put_bytes(ram + 0x1000, &text(64));
            bench.descriptor(ram, 64, LAST, ram + 0x1000, 0);
            bench.start_tx(0, 63, ram);
            bench.pass(20 * US);
            assert_eq!(bench.get_bytes(ram + 0x8000, 64) == text(64), copied);
            assert_eq!(raw(&mut bench, 0)[1] >> 2 & 1 == 1, !copied, "descriptor error");
        }
    }
}

#[test]
fn used_descriptors_are_handed_back_on_demand() {
    for write_back in [false, true] {
        let mut bench = Bench::new(Model::C3);
        bench.put(bench.dma + 0x70, MEMORY);
        bench.put(bench.dma + 0xd0, (write_back as u32) << 2);
        bench.receive(0, 63, &[64]);
        bench.send(0, 63, &text(64), &[64]);
        bench.pass(20 * US);
        assert_eq!(bench.get(bench.ram) & DMA_OWNS == 0, write_back);
    }
}

#[test]
fn constants_in_flash_and_the_code_side_of_the_ram_are_out_of_reach() {
    for (model, address) in [
        (Model::C3, 0x3c00_0000),
        (Model::C3, 0x4039_0000),
        (Model::C3, 0x3fcd_ffff),
        (Model::C6, 0x4200_0000),
        (Model::C6, 0x4000_0000),
    ] {
        let mut bench = Bench::new(model);
        let ram = bench.ram;
        bench.put(bench.dma + 0x70, MEMORY);
        bench.receive(0, 63, &[64]);
        bench.descriptor(ram, 64, DMA_OWNS | LAST, address, 0);
        bench.start_tx(0, 63, ram);
        bench.pass(20 * US);
        let findings = bench.drain_findings();
        assert!(
            findings
                .iter()
                .any(|finding| finding.code == "dma-address" && finding.severity == Severity::Error),
            "{findings:?}"
        );
        assert_eq!(raw(&mut bench, 0)[1], 0b100);
    }
}

/// Software appends to a list that has ended and lets it go on.
#[test]
fn a_restart_finds_what_was_appended() {
    let mut bench = Bench::new(Model::C3);
    let (dma, ram) = (bench.dma, bench.ram);
    bench.put(dma + 0x70, MEMORY);
    let (_, buffer) = bench.receive(0, 63, &[10, 100]);
    bench.send(0, 63, &text(10), &[10]);
    const PARKED: u32 = 1 << 23;
    assert_eq!(bench.get(dma + 0xe0) & PARKED, 0);
    bench.pass(20 * US);
    assert_ne!(bench.get(dma + 0xe0) & PARKED, 0);
    // Nothing new yet: it stays parked.
    bench.put(dma + 0xe0, 1 << 22);
    assert_ne!(bench.get(dma + 0xe0) & PARKED, 0);
    bench.put_bytes(ram + 0x3000, &text(33));
    bench.descriptor(ram + 0x40, 33, DMA_OWNS | LAST, ram + 0x3000, 0);
    bench.put(ram + 8, ram + 0x40);
    bench.put(dma + 0xe0, 1 << 22);
    bench.pass(20 * US);
    assert_eq!(bench.get_bytes(buffer + 10, 33), text(33));
}

/// A list may be a ring, even one of empty buffers.
#[test]
fn rings_do_not_hang() {
    let mut bench = Bench::new(Model::C6);
    let ram = bench.ram;
    bench.put(bench.dma + 0x70, MEMORY);
    bench.descriptor(ram + 0x800, 64, DMA_OWNS, ram + 0x8000, ram + 0x800);
    bench.start_rx(0, 63, ram + 0x800);
    for length in [64, 0] {
        bench.descriptor(ram, length, DMA_OWNS, ram + 0x1000, ram);
        bench.start_tx(0, 63, ram);
        bench.pass(100 * US);
    }
    // A stop ends it.
    bench.put(bench.dma + 0xe0, 1 << 20);
    assert_ne!(bench.get(bench.dma + 0xe0) & 1 << 23, 0);
}
