//! What the chip reports about mistakes, and programs small enough to write by hand.

mod common;

use common::code::{addi, csrw, lui, lw, sw, RAM, STOP, WFI};
use common::{chip, fixture};
use esp::{Esp, Model, Parts};
use silicon::chip::{Chip, Finding};
use silicon::elf;
use silicon::time::{MS, US};

fn codes(findings: &[Finding]) -> Vec<&'static str> {
    findings.iter().map(|finding| finding.code).collect()
}

#[test]
fn a_null_pointer_is_reported_with_its_place() {
    let mut chip = chip(&[addi(5, 0, 12), lw(6, 5, 0)]);
    chip.run(chip.time() + US);
    let findings = chip.drain_findings();
    assert_eq!(codes(&findings)[0], "cpu-exception");
    assert_eq!(findings[0].pc, Some(RAM + 4));
    assert_eq!(
        findings[0].message,
        "load access fault at 0x40380004, address 0x0000000c"
    );
}

/// The addresses that are no memory: below the first RAM, and where the contents of the flash are
/// kept inside the simulator.
#[test]
fn holes_in_the_address_map_fault() {
    let mut chip = Esp::new(Model::C3, Parts::default()).unwrap();
    for address in [
        0x4037_0000,
        0x4037_bffc,
        0x8000_0000,
        0x3fce_0000,
        0x4040_0000,
        0x5000_2000,
        0x2000_1000,
    ] {
        assert_eq!(chip.read(address, 4), None, "{address:#x}");
        assert!(!chip.write(address, 4, 1), "{address:#x}");
    }
    assert!(chip.write(0x4037_c000, 4, 0x1234_5678));
    // The same RAM on both buses, and the ROM, which nobody can write.
    assert!(chip.write(0x3fc8_0010, 4, 0xcafe_f00d));
    assert_eq!(chip.read(0x4038_0010, 4), Some(0xcafe_f00d));
    assert_eq!(chip.read(0x3ff0_0000, 4), chip.read(0x4004_0000, 4));
    assert!(!chip.write(0x4000_0000, 4, 0));
}

#[test]
fn flash_without_its_cache_is_reported() {
    let mut chip = chip(&[lui(5, 0x4200_0000), lw(6, 5, 0)]);
    chip.run(chip.time() + US);
    let findings = chip.drain_findings();
    assert_eq!(codes(&findings), ["cache-disabled-access", "cpu-exception"]);
}

/// SYSTIMER has its clock after a reset, I2C has not.
#[test]
fn a_write_to_a_peripheral_without_clock_is_reported_and_ignored() {
    let mut chip = chip(&[lui(5, 0x6001_3000), addi(6, 0, 77), sw(6, 5, 0), sw(6, 5, 0), STOP]);
    // PERIP_CLK_EN0, bit 7.
    let gates = chip.read(0x600c_0010, 4).unwrap();
    chip.write(0x600c_0010, 4, gates & !(1 << 7));
    chip.run(chip.time() + US);
    let findings = chip.drain_findings();
    assert_eq!(codes(&findings), ["clock-gated-write"], "once, not for every write");
    assert_eq!(findings[0].pc, Some(RAM + 8));
    assert_eq!(chip.read(0x6001_3000, 4), Some(0));
}

/// Interrupt 5 from the software source, held back by the threshold: `wfi` ends, but no handler
/// runs. With the threshold down it is taken, through the vector table.
#[test]
fn the_threshold_holds_an_interrupt_back() {
    const CONTROLLER: u32 = 0x600c_2000;
    const FROM_CPU: u32 = 0x600c_0028;
    let program = [
        lui(5, RAM),
        addi(5, 5, 0x100),
        csrw(0x305, 5),
        addi(6, 0, 8),
        csrw(0x300, 6),
        WFI,
        addi(7, 0, 1),
        STOP,
    ];
    for (threshold, taken) in [(4, false), (3, true)] {
        let mut chip = chip(&program);
        for (index, word) in [addi(8, 0, 1), STOP].into_iter().enumerate() {
            assert!(chip.write(RAM + 0x100 + 4 * (5 + index as u32), 4, word));
        }
        let end = chip.time() + 10 * US;
        chip.run(end);
        assert_eq!(chip.core().x[7], 0, "asleep");
        // Source 50 to line 5, enabled, priority 3.
        for (offset, value) in [(4 * 50, 5), (0x104, 1 << 5), (0x114 + 4 * 5, 3), (0x194, threshold)] {
            assert!(chip.write(CONTROLLER + offset, 4, value));
        }
        assert!(chip.write(FROM_CPU, 4, 1));
        chip.run(end + 10 * US);
        assert_eq!(chip.core().x[8] == 1, taken, "threshold {threshold}");
        assert_eq!(chip.core().x[7] == 1, !taken, "threshold {threshold}");
        if taken {
            assert_eq!(chip.core().mcause, 1 << 31 | 5);
        }
    }
}

#[test]
fn what_does_not_fit_into_the_flash_is_refused() {
    assert!(Esp::new(
        Model::C3,
        Parts {
            flash: 3 << 20,
            slow_crystal: None
        }
    )
    .is_err());
    let mut chip = Esp::new(
        Model::C3,
        Parts {
            flash: 1 << 19,
            slow_crystal: None,
        },
    )
    .unwrap();
    let error = chip.load(&elf::raw(&vec![0; 600_000], 0)).unwrap_err();
    assert!(error.contains("600000"), "{error}");
}

/// A bare application gets a bootloader and a partition table.
#[test]
fn an_application_image_starts_too() {
    let whole = fixture("hello-c3.bin");
    let app = &whole[0x1_0000..];
    let mut chip = Esp::new(Model::C3, Parts::default()).unwrap();
    chip.load(&elf::raw(app, 0)).unwrap();
    chip.run(400 * MS);
    let mut console = common::Listener::new(21);
    chip.drain_events().iter().for_each(|event| console.hear(event));
    let text = String::from_utf8_lossy(&console.bytes).to_string();
    assert!(text.contains("Hello world!"), "{text}");
}
