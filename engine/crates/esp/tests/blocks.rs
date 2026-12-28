//! Single blocks of the chip through their registers, while the processor does nothing.

mod common;

use common::chip;
use common::code::{addi, csrr, csrw, RAM, STOP, WFI};
use esp::Esp;
use silicon::chip::{Chip, Event};
use silicon::time::{Ps, MS, SEC, US};

const UART1: u32 = 0x6001_0000;
const FLASH_CONTROLLER: u32 = 0x6000_2000;
const GPIO: u32 = 0x6000_4000;
const LOW_POWER: u32 = 0x6000_8000;
const IO_MUX: u32 = 0x6000_9000;
const SHA: u32 = 0x6003_b000;
const SYSTEM: u32 = 0x600c_0000;

const BAUD: u64 = 115_200;
const BIT: Ps = SEC / BAUD;
const TX: u8 = 4;
const RX: u8 = 5;

/// Waits for an interrupt that never comes, so that changes from outside come exactly on time.
fn parked() -> Esp {
    chip(&[WFI, STOP])
}

fn put(chip: &mut Esp, address: u32, value: u32) {
    assert!(chip.write(address, 4, value), "{address:#x}");
}

fn get(chip: &mut Esp, address: u32) -> u32 {
    chip.read(address, 4).unwrap()
}

fn pass(chip: &mut Esp, time: Ps) {
    let until = chip.time() + time;
    while chip.run(until).at < until {}
}

/// UART1 on GPIO4 and GPIO5, from the crystal, with these frame settings.
fn uart(conf0: u32) -> Esp {
    let mut chip = parked();
    let gates = get(&mut chip, SYSTEM + 0x10);
    put(&mut chip, SYSTEM + 0x10, gates | 1 << 5);
    put(&mut chip, UART1 + 0x78, 0x0370_0000);
    put(&mut chip, UART1 + 0x14, 347 | 4 << 20);
    put(&mut chip, UART1 + 0x20, conf0);
    // Signal 9 is UART1 both ways.
    put(&mut chip, GPIO + 0x554 + 4 * TX as u32, 9);
    put(&mut chip, GPIO + 0x154 + 4 * 9, RX as u32 | 1 << 6);
    put(&mut chip, IO_MUX + 4 + 4 * TX as u32, 1 << 12 | 2 << 10);
    put(&mut chip, IO_MUX + 4 + 4 * RX as u32, 1 << 12 | 1 << 9);
    let now = chip.time();
    chip.set_pad(now, RX, 3.3);
    chip.drain_events();
    chip
}

/// The levels of the transmit pin in the middle of each bit from the first falling edge.
fn sent(chip: &mut Esp, count: u64) -> String {
    pass(chip, (count + 2) * BIT);
    let edges: Vec<(Ps, bool)> = (chip.drain_events().into_iter())
        .filter_map(|event| {
            let Event::Pad { pin, pad } = event.event;
            (pin == TX).then_some((event.t, pad.drive.unwrap().volts > 1.65))
        })
        .collect();
    let start = edges[0].0;
    let level = |t: Ps| edges.iter().rev().find(|edge| edge.0 <= t).unwrap().1;
    (0..count)
        .map(|bit| if level(start + bit * BIT + BIT / 2) { '1' } else { '0' })
        .collect()
}

/// Puts a frame on the receive pin, bits in the order in which they are sent.
fn receive(chip: &mut Esp, bit: Ps, bits: &str) {
    let start = chip.time() + US;
    for (index, level) in bits.chars().enumerate() {
        let t = start + index as u64 * bit;
        chip.run(t);
        chip.set_pad(t, RX, if level == '1' { 3.3 } else { 0.0 });
    }
    pass(chip, 2 * bit);
}

const EIGHT: u32 = 3 << 2;
const ONE_STOP: u32 = 1 << 4;
const EVEN: u32 = 1 << 1;
const ODD: u32 = EVEN | 1;
const PARITY_ERROR: u32 = 1 << 2;
const FRAME_ERROR: u32 = 1 << 3;
const OVERFLOW: u32 = 1 << 4;
const BREAK: u32 = 1 << 7;
const TIMEOUT: u32 = 1 << 8;

#[test]
fn frames_have_the_parity_and_length_asked_for() {
    // 0x53 has four ones: start, the byte from its lowest bit, parity, stop.
    for (conf0, wanted) in [
        (EIGHT | ONE_STOP, "0110010101"),
        (EIGHT | ONE_STOP | EVEN, "01100101001"),
        (EIGHT | ONE_STOP | ODD, "01100101011"),
        (2 << 2 | ONE_STOP, "011001011"),
    ] {
        let mut chip = uart(conf0);
        put(&mut chip, UART1, 0x53);
        // Twice, so that the length of the stop bit shows.
        put(&mut chip, UART1, 0x53);
        let twice = wanted.repeat(2);
        assert_eq!(sent(&mut chip, twice.len() as u64), twice, "{conf0:#x}");
    }
}

#[test]
fn received_frames_are_checked() {
    for (conf0, bits, errors) in [
        (EIGHT | ONE_STOP | EVEN, "01100101001", 0),
        (EIGHT | ONE_STOP | EVEN, "01100101011", PARITY_ERROR),
        (EIGHT | ONE_STOP | ODD, "01100101011", 0),
        (EIGHT | ONE_STOP | ODD, "01100101001", PARITY_ERROR),
        (EIGHT | ONE_STOP, "01100101001", FRAME_ERROR),
        (EIGHT | ONE_STOP, "00000000001", FRAME_ERROR | BREAK),
    ] {
        let mut chip = uart(conf0);
        receive(&mut chip, BIT, bits);
        let raw = get(&mut chip, UART1 + 4);
        assert_eq!(raw & (PARITY_ERROR | FRAME_ERROR | BREAK), errors, "{bits}");
        let byte = if errors & BREAK != 0 { 0 } else { 0x53 };
        assert_eq!(get(&mut chip, UART1), byte);
    }
}

/// Bits are sampled in the middle: 4 % off, too fast or too slow, still works.
#[test]
fn a_slightly_wrong_baud_rate_is_understood() {
    for bit in [BIT * 96 / 100, BIT * 104 / 100] {
        let mut chip = uart(EIGHT | ONE_STOP);
        receive(&mut chip, bit, "0110010101");
        assert_eq!(get(&mut chip, UART1), 0x53, "{bit}");
        assert_eq!(get(&mut chip, UART1 + 4) & FRAME_ERROR, 0);
    }
}

#[test]
fn a_glitch_is_no_start_bit() {
    let mut chip = uart(EIGHT | ONE_STOP);
    let t = chip.time() + US;
    chip.set_pad(t, RX, 0.0);
    chip.run(t + BIT / 4);
    chip.set_pad(t + BIT / 4, RX, 3.3);
    pass(&mut chip, 12 * BIT);
    assert_eq!(get(&mut chip, UART1 + 0x1c) & 0x3ff, 0, "bytes received");
}

#[test]
fn the_receive_buffer_takes_128_bytes() {
    let mut chip = uart(EIGHT | ONE_STOP);
    // Timeout after 20 bits of silence.
    put(&mut chip, UART1 + 0x24, 96 | 1 << 21);
    put(&mut chip, UART1 + 0x60, get_timeout(20));
    for _ in 0..128 {
        receive(&mut chip, BIT, "0110010101");
    }
    assert_eq!(get(&mut chip, UART1 + 4) & (OVERFLOW | TIMEOUT), 0);
    receive(&mut chip, BIT, "0110010101");
    assert_eq!(get(&mut chip, UART1 + 4) & (OVERFLOW | TIMEOUT), OVERFLOW);
    pass(&mut chip, 25 * BIT);
    assert_ne!(get(&mut chip, UART1 + 4) & TIMEOUT, 0);
}

fn get_timeout(bits: u32) -> u32 {
    bits << 16
}

/// The detector gives the length of the shortest pulses in clocks, less one, and starts anew when
/// it is switched on again.
#[test]
fn the_baud_rate_detector_measures_pulses() {
    const DETECT: u32 = 1 << 27;
    let mut chip = uart(EIGHT | ONE_STOP | DETECT);
    for (baud, clocks) in [(40_000, 1000), (62_500, 640)] {
        put(&mut chip, UART1 + 0x20, EIGHT | ONE_STOP);
        put(&mut chip, UART1 + 0x20, EIGHT | ONE_STOP | DETECT);
        receive(&mut chip, SEC / baud, "0101010101");
        let [low, high, edges] = [0x28, 0x2c, 0x30].map(|offset| get(&mut chip, UART1 + offset));
        assert_eq!((low, high), (clocks - 1, clocks - 1), "{baud}");
        assert_eq!(edges, 10);
        chip.set_pad(chip.time(), RX, 3.3);
    }
    // The slower one again: the shorter pulses of before are forgotten.
    put(&mut chip, UART1 + 0x20, EIGHT | ONE_STOP);
    put(&mut chip, UART1 + 0x20, EIGHT | ONE_STOP | DETECT);
    receive(&mut chip, SEC / 40_000, "0101010101");
    assert_eq!(get(&mut chip, UART1 + 0x28), 999);
}

/// Drive strengths, pulls, open drain and inversion. Data sheet of the ESP32-C3, "DC
/// Characteristics": 40 mA at full strength, pulls of 45 kOhm.
#[test]
fn pads_drive_as_set_up() {
    let mut chip = parked();
    let mux = IO_MUX + 4 + 4 * 3;
    put(&mut chip, GPIO + 0x20, 1 << 3);
    put(&mut chip, GPIO + 0x554 + 12, 128);
    let mut ohms = [0.0; 4];
    for (strength, ohms) in ohms.iter_mut().enumerate() {
        put(&mut chip, mux, 1 << 12 | (strength as u32) << 10);
        *ohms = chip.pad(3).drive.unwrap().ohms;
    }
    assert_eq!(ohms, [132.0, 66.0, 33.0, 16.5]);
    assert_eq!(chip.pad(3).drive.unwrap().volts, 0.0);
    put(&mut chip, GPIO + 0x554 + 12, 128 | 1 << 8);
    assert_eq!(chip.pad(3).drive.unwrap().volts, 3.3, "inverted");
    put(&mut chip, GPIO + 0x554 + 12, 128);

    put(&mut chip, GPIO + 0x74 + 12, 1 << 2);
    assert_eq!(chip.pad(3).drive.unwrap().volts, 0.0, "open drain pulls down");
    put(&mut chip, GPIO + 8, 1 << 3);
    assert_eq!(chip.pad(3).drive, None, "and lets go");
    put(&mut chip, mux, 1 << 12 | 1 << 8);
    let pull = chip.pad(3).pull.unwrap();
    assert_eq!((pull.volts, pull.ohms), (3.3, 45_000.0));
}

/// Digital hold of GPIO6 and more, and RTC hold of GPIO0 to 5.
#[test]
fn held_pads_keep_their_state() {
    for (pad, register) in [(3u32, 0xd0), (6, 0xd4)] {
        let mut chip = parked();
        put(&mut chip, GPIO + 0x554 + 4 * pad, 128);
        put(&mut chip, GPIO + 0x20, 1 << pad);
        put(&mut chip, GPIO + 8, 1 << pad);
        put(&mut chip, IO_MUX + 4 + 4 * pad, 1 << 12);
        put(&mut chip, LOW_POWER + register, 1 << pad);
        put(&mut chip, GPIO + 0xc, 1 << pad);
        assert_eq!(chip.pad(pad as u8).drive.unwrap().volts, 3.3, "GPIO{pad}");
        put(&mut chip, LOW_POWER + register, 0);
        assert_eq!(chip.pad(pad as u8).drive.unwrap().volts, 0.0, "GPIO{pad}");
    }
}

/// Between a quarter and three quarters of the supply an input keeps its level.
#[test]
fn inputs_have_hysteresis() {
    let mut chip = parked();
    for (volts, level) in [(0.0, 0), (2.4, 0), (2.5, 1), (0.9, 1), (0.8, 0)] {
        chip.set_pad(chip.time(), 7, volts);
        assert_eq!(get(&mut chip, GPIO + 0x3c) >> 7 & 1, level, "{volts} V");
    }
}

#[test]
fn edges_raise_the_interrupt_of_their_kind() {
    // Kind of interrupt, and whether a falling and a rising edge raise it.
    for (kind, falls, rises) in [(0, 0, 0), (1, 0, 1), (2, 1, 0), (3, 1, 1)] {
        let mut chip = parked();
        chip.set_pad(chip.time(), 7, 3.3);
        put(&mut chip, GPIO + 0x74 + 4 * 7, kind << 7);
        for (volts, wanted) in [(0.0, falls), (3.3, rises)] {
            put(&mut chip, GPIO + 0x4c, 1 << 7);
            chip.set_pad(chip.time(), 7, volts);
            assert_eq!(get(&mut chip, GPIO + 0x44) >> 7 & 1, wanted, "kind {kind}, {volts} V");
        }
    }
}

#[test]
fn text_from_the_computer_raises_the_usb_interrupt() {
    const USB: u32 = 0x6004_3000;
    const RECEIVED: u32 = 1 << 2;
    let mut chip = parked();
    put(&mut chip, USB + 0x14, !0);
    chip.usb_serial_write(chip.time(), b"hi");
    assert_eq!(get(&mut chip, USB + 8) & RECEIVED, 0);
    pass(&mut chip, MS);
    assert_ne!(get(&mut chip, USB + 8) & RECEIVED, 0);
    assert_eq!([get(&mut chip, USB), get(&mut chip, USB)], [b'h' as u32, b'i' as u32]);
}

/// One command of the flash chip, by the registers of SPI1.
fn flash(chip: &mut Esp, command: u32, address: Option<u32>, write: &[u32], read: bool) -> u32 {
    for (index, word) in write.iter().enumerate() {
        put(chip, FLASH_CONTROLLER + 0x58 + 4 * index as u32, *word);
    }
    let phases = 1 << 31 | (address.is_some() as u32) << 30 | (read as u32) << 28 | (!write.is_empty() as u32) << 27;
    put(chip, FLASH_CONTROLLER + 0x18, phases);
    put(chip, FLASH_CONTROLLER + 0x1c, 23 << 26);
    put(chip, FLASH_CONTROLLER + 0x20, 7 << 28 | command);
    put(chip, FLASH_CONTROLLER + 0x24, (32 * write.len() as u32).max(1) - 1);
    put(chip, FLASH_CONTROLLER + 0x28, 31);
    put(chip, FLASH_CONTROLLER + 4, address.unwrap_or(0));
    put(chip, FLASH_CONTROLLER, 1 << 18);
    pass(chip, 100 * US);
    get(chip, FLASH_CONTROLLER + 0x58)
}

#[test]
fn the_flash_chip_wants_its_write_enable() {
    let mut chip = parked();
    flash(&mut chip, 0x02, Some(0x1000), &[0x1234_5678], false);
    pass(&mut chip, 10 * MS);
    assert_eq!(flash(&mut chip, 0x03, Some(0x1000), &[], true), 0xffff_ffff);
    let findings = chip.drain_findings();
    assert!(
        findings.iter().any(|finding| finding.code == "flash-write-disabled"),
        "{findings:#?}"
    );

    flash(&mut chip, 0x06, None, &[], false);
    flash(&mut chip, 0x02, Some(0x1000), &[0x1234_5678], false);
    pass(&mut chip, 10 * MS);
    assert_eq!(flash(&mut chip, 0x03, Some(0x1000), &[], true), 0x1234_5678);
    // Programming only clears bits; erasing sets them.
    flash(&mut chip, 0x06, None, &[], false);
    flash(&mut chip, 0x02, Some(0x1000), &[0xffff_0000], false);
    pass(&mut chip, 10 * MS);
    assert_eq!(flash(&mut chip, 0x03, Some(0x1000), &[], true), 0x1234_0000);
    flash(&mut chip, 0x06, None, &[], false);
    flash(&mut chip, 0x20, Some(0x1000), &[], false);
    pass(&mut chip, SEC);
    assert_eq!(flash(&mut chip, 0x03, Some(0x1000), &[], true), 0xffff_ffff);
}

/// "abc" with the three algorithms: FIPS 180-2, appendices A.1 and B.1, and its change notice 1.
#[test]
fn hashes_are_right() {
    let mut chip = parked();
    let gates = get(&mut chip, SYSTEM + 0x14);
    put(&mut chip, SYSTEM + 0x14, gates | 1 << 2);
    let resets = get(&mut chip, SYSTEM + 0x1c);
    put(&mut chip, SYSTEM + 0x1c, resets & !(1 << 2));
    for (mode, first, last, words) in [
        (0, 0xa999_3e36_u32, 0x9cd0_d89d_u32, 5),
        (1, 0x2309_7d22, 0xe36c_9da7, 7),
        (2, 0xba78_16bf, 0xf200_15ad, 8),
    ] {
        put(&mut chip, SHA, mode);
        for word in 0..16 {
            let value = [0x6162_6380_u32, 0x18][(word == 15) as usize];
            put(
                &mut chip,
                SHA + 0x80 + 4 * word,
                if word % 15 == 0 { value.swap_bytes() } else { 0 },
            );
        }
        put(&mut chip, SHA + 0x10, 1);
        assert_eq!(get(&mut chip, SHA + 0x18), 1, "busy");
        pass(&mut chip, 10 * US);
        assert_eq!(get(&mut chip, SHA + 0x18), 0);
        assert_eq!(get(&mut chip, SHA + 0x40).swap_bytes(), first, "mode {mode}");
        assert_eq!(
            get(&mut chip, SHA + 0x40 + 4 * (words - 1)).swap_bytes(),
            last,
            "mode {mode}"
        );
    }
}

/// Of two interrupts the one with the higher priority goes first, not the one with the higher
/// number.
#[test]
fn the_higher_priority_goes_first() {
    const CONTROLLER: u32 = 0x600c_2000;
    let mut chip = chip(&[addi(6, 0, 8), csrw(0x305, 0), csrw(0x300, 6), STOP]);
    for (line, priority) in [(5, 3), (9, 2)] {
        put(&mut chip, CONTROLLER + 4 * (50 + (line == 9) as u32), line);
        put(&mut chip, CONTROLLER + 0x114 + 4 * line, priority);
        put(&mut chip, SYSTEM + 0x28 + 4 * (line == 9) as u32, 1);
    }
    put(&mut chip, CONTROLLER + 0x104, 1 << 5 | 1 << 9);
    put(&mut chip, CONTROLLER + 0x194, 1);
    let until = chip.time() + US;
    chip.run(until);
    assert_eq!(chip.core().mcause, 1 << 31 | 5);
}

/// The counter of the C3 counts cycles while it is on and then keeps its value.
#[test]
fn the_performance_counter_stops_and_keeps_its_value() {
    // The ROM has used it before.
    let on = [csrw(0x7e1, 0), csrw(0x7e2, 0), addi(5, 0, 1), csrw(0x7e1, 5)];
    let work = [addi(0, 0, 0); 10];
    let off = [csrw(0x7e1, 0), csrr(6, 0x7e2), addi(0, 0, 0), csrr(7, 0x7e2), STOP];
    let mut chip = chip(&[&on[..], &work, &off].concat());
    let until = chip.time() + 10 * US;
    chip.run(until);
    let [first, second] = [6, 7].map(|register| chip.core().x[register]);
    assert_eq!((first, second), (11, 11));
}

/// Interrupts for user mode exist on the C6 only: the C3 takes their register for an unknown
/// instruction.
#[test]
fn the_c3_has_no_delegation() {
    let mut chip = chip(&[csrr(5, 0x303), STOP]);
    let until = chip.time() + US;
    chip.run(until);
    assert!(chip.drain_findings()[0].message.starts_with("illegal instruction"));
}

/// After a power cycle the RAM holds noise, the same in every run.
#[test]
fn ram_comes_up_with_noise() {
    let mut chip = parked();
    let ends = [0x4038_0000 + 0x100, 0x403a_0000, 0x5000_0000 + (8 << 10) - 4];
    let first = ends.map(|address| get(&mut chip, address));
    ends.iter().for_each(|address| put(&mut chip, *address, 0));
    let now = chip.time();
    chip.power(now, false);
    chip.power(now + MS, true);
    let second = ends.map(|address| get(&mut chip, address));
    assert_eq!(first, second);
    assert!(first.iter().all(|word| *word != 0), "{first:x?}");
}

/// The watchdog of the always-on domain stands still during a sleep if it is told to.
#[test]
fn the_low_power_watchdog_bites() {
    let mut chip = parked();
    let config = 1 << 31 | 3 << 28;
    put(&mut chip, LOW_POWER + 0xa8, 0x50d8_3aa1);
    put(&mut chip, LOW_POWER + 0x94, 13_600 / 2);
    put(&mut chip, LOW_POWER + 0x90, config);
    pass(&mut chip, 95 * MS);
    assert_eq!(chip.core().pc, RAM + 4);
    // 13600 periods of the 136 kHz clock.
    pass(&mut chip, 10 * MS);
    assert_ne!(chip.core().pc, RAM + 4);
    assert_eq!(get(&mut chip, LOW_POWER + 0x38) & 63, 9, "the reason of the reset");
}
