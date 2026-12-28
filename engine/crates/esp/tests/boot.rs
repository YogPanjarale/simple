//! Unmodified programs through the mask ROM and the second-stage bootloader.

mod common;

use common::{fixture, Rig};
use esp::Model;
use silicon::chip::Chip;
use silicon::time::{MS, SEC};

/// ESP-IDF's hello_world on the C3: three boots, two of them after `esp_restart`, print what
/// Espressif's own emulator prints for the same image.
#[test]
fn hello_world_prints_what_qemu_prints() {
    let mut rig = Rig::new(Model::C3, "hello-c3.bin");
    rig.run(23 * SEC);
    let (plain, wanted) = (rig.plain(), String::from_utf8(fixture("hello-c3.qemu.txt")).unwrap());
    // Real chips show where the last reset struck; the emulator has no such record.
    let mut lines = plain.lines().filter(|line| !line.starts_with("Saved PC:"));
    for (number, wanted) in wanted.lines().enumerate() {
        // The fuses of the emulator are blank, and it forgets the read mode that the ROM sets: the
        // header of the image asks for DIO.
        let wanted = wanted
            .replace("block revision: v0.0", "block revision: v1.3")
            .replace("SLOW READ", "DIO");
        assert_eq!(lines.next().unwrap_or("(end)"), wanted, "line {}", number + 1);
    }
    assert_eq!(rig.text.matches("Saved PC:0x40048b92").count(), 2);
    rig.clean();
}

/// The emulator has no C6, so the expected lines are what the source of the program prints.
#[test]
fn hello_world_c6() {
    let mut rig = Rig::new(Model::C6, "hello-c6.bin");
    rig.run(12 * SEC);
    let wanted = [
        "ESP-ROM:esp32c6-20220919",
        "rst:0x1 (POWERON),boot:",
        "boot: ESP-IDF v5.2.3 2nd stage bootloader",
        "cpu_start: Pro cpu start user code",
        "cpu_start: cpu freq: 160000000 Hz",
        "Hello world!",
        "This is esp32c6 chip with 1 CPU core(s), WiFi/BLE, 802.15.4 (Zigbee/Thread), silicon revision v0.0, 2MB external flash",
        "Restarting in 10 seconds...",
        "Restarting in 0 seconds...",
        "Restarting now.",
        "rst:0xc (SW_CPU),boot:",
        "Hello world!",
    ];
    in_order(&rig.plain(), &wanted);
    rig.clean();
}

/// Both cores, twice through the mask ROM.
#[test]
fn hello_world_s3() {
    let mut rig = Rig::s3("hello-s3.bin");
    rig.run(12 * SEC);
    let wanted = [
        "ESP-ROM:esp32s3-20210327",
        "rst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)",
        "boot: ESP-IDF v5.2.3 2nd stage bootloader",
        "boot: Multicore bootloader",
        "cpu_start: Multicore app",
        "cpu_start: Pro cpu start user code",
        "cpu_start: cpu freq: 160000000 Hz",
        "Hello world!",
        "This is esp32s3 chip with 2 CPU core(s), WiFi/BLE, silicon revision v0.2, 2MB external flash",
        "Restarting in 10 seconds...",
        "Restarting in 0 seconds...",
        "Restarting now.",
        "rst:0xc (RTC_SW_CPU_RST),boot:0x8 (SPI_FAST_FLASH_BOOT)",
        "Hello world!",
    ];
    in_order(&rig.plain(), &wanted);
    assert_eq!(rig.text.matches("rst:").count(), 2);
    rig.clean();
}

/// Data sheet, table 3-3: GPIO0 low at reset starts the download mode, unless GPIO46 is high.
#[test]
fn boot_pins_s3() {
    for (gpio0, gpio46, wanted) in [
        (0.0, 0.0, "waiting for download"),
        (3.3, 3.3, "SPI_FAST_FLASH_BOOT"),
        (3.3, 0.0, "SPI_FAST_FLASH_BOOT"),
    ] {
        let mut rig = Rig::s3("hello-s3.bin");
        rig.chip.reset(0, true);
        rig.chip.set_pad(0, 0, gpio0);
        rig.chip.set_pad(0, 46, gpio46);
        rig.run(MS);
        rig.chip.reset(MS, false);
        rig.run(40 * MS);
        let text = &rig.text;
        assert!(text.contains(wanted), "GPIO0 {gpio0} V, GPIO46 {gpio46} V: {text}");
    }
}

/// Each line comes after the one before it.
fn in_order(text: &str, lines: &[&str]) {
    let mut from = 0;
    for line in lines {
        let at = text[from..]
            .find(line)
            .unwrap_or_else(|| panic!("{line:?} missing in\n{text}"));
        from += at + line.len();
    }
}
