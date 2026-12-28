//! USB: the computer on the cable enumerates the chip and reads its serial port. Needs the
//! boot ROM.

mod common;

use common::{chip, no_errors};
use rp2::Rp2040;
use silicon::chip::Chip;
use silicon::time::MS;

fn text(chip: &mut Rp2040) -> String {
    String::from_utf8(chip.usb_serial_read()).unwrap()
}

#[test]
fn hello_usb() {
    let Some(mut chip) = chip("hello_usb") else { return };
    chip.run(3500 * MS);
    assert_eq!(text(&mut chip), "Hello, world!\r\n".repeat(3));
    no_errors(&mut chip);
}

/// A second reset starts the program over, and the computer finds the device anew.
#[test]
fn hello_usb_after_a_reset() {
    let Some(mut chip) = chip("hello_usb") else { return };
    chip.run(1500 * MS);
    assert!(text(&mut chip).contains("Hello"));
    chip.reset(1500 * MS, true);
    chip.run(1501 * MS);
    chip.reset(1501 * MS, false);
    chip.run(5001 * MS);
    assert_eq!(text(&mut chip), "Hello, world!\r\n".repeat(3));
    no_errors(&mut chip);
}

#[test]
fn a_program_without_usb_says_nothing_there() {
    let Some(mut chip) = chip("blink-asm") else { return };
    chip.run(2000 * MS);
    assert_eq!(text(&mut chip), "");
}

#[test]
fn what_is_typed_arrives_in_the_chip() {
    let Some(mut chip) = chip("hello_usb") else { return };
    let arrived = |chip: &mut Rp2040| {
        let ram: Vec<u8> = (0..4096)
            .map(|i| chip.read(0x5010_0000 + i, 1).unwrap() as u8)
            .collect();
        ram.windows(12).any(|bytes| bytes == b"typed by me\r")
    };
    chip.run(1500 * MS);
    assert!(!arrived(&mut chip));
    chip.usb_serial_write(1500 * MS, b"typed by me\r");
    chip.run(1510 * MS);
    assert!(arrived(&mut chip));
    no_errors(&mut chip);
}
