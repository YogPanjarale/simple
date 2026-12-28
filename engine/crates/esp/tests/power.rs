//! Sleep, wake-up, supply and reset, with unmodified programs.

mod common;

use common::{Rig, BAUD};
use esp::Model;
use silicon::chip::{Chip, RunStop};
use silicon::time::{MS, NEVER, SEC};

/// Deep sleep for twenty seconds, ended by the timer, then once by GPIO0.
#[test]
fn deep_sleep_ends_by_timer_and_pin_c3() {
    let mut rig = Rig::new(Model::C3, "deepsleep-c3.bin");
    rig.chip.set_pad(0, 0, 0.0);
    rig.chip.set_pad(0, 9, 3.3);
    let start = rig.expect("Entering deep sleep", 2 * SEC);
    rig.expect("Wake up from timer. Time spent in deep sleep:", 22 * SEC);
    let slept = rig.now - start;
    assert!((20 * SEC..20_500 * MS).contains(&slept), "slept {} ms", slept / MS);
    let seen = rig.text.len();
    while !rig.text[seen..].contains("Entering deep sleep") {
        rig.run_for(MS);
    }
    rig.run_for(100 * MS);
    let seen = rig.text.len();
    rig.chip.set_pad(rig.now, 0, 3.3);
    rig.run_for(500 * MS);
    let text = &rig.text[seen..];
    assert!(
        text.contains("rst:0x5 (DSLEEP)") && text.contains("Wake up from GPIO"),
        "{text}"
    );
}

#[test]
fn deep_sleep_takes_microamps_c6() {
    let mut rig = Rig::new(Model::C6, "deepsleep-c6.bin");
    rig.expect("Entering deep sleep", 2 * SEC);
    let awake = rig.chip.current(0);
    assert!((0.015..0.03).contains(&awake), "{awake} A");
    rig.run_for(SEC);
    rig.chip.current(0);
    rig.run_for(SEC);
    // Data sheet of the ESP32-C6, "Current consumption in low-power modes": 7 uA with the timer.
    let asleep = rig.chip.current(0);
    assert!((asleep - 7e-6).abs() < 1e-6, "{asleep} A");
    rig.expect("Wake up from timer. Time spent in deep sleep:", 22 * SEC);
    assert!(rig.text.contains("rst:0x5 (SLEEP_WAKEUP)"), "{}", rig.text);
}

/// The program measures its own light sleep of two seconds.
fn light_sleep<C: Chip>(mut rig: Rig<C>, button: u8) {
    rig.chip.set_pad(0, button, 3.3);
    rig.run(5 * SEC);
    let plain = rig.plain();
    let length = |line: &str| line.split("slept for ").nth(1)?.split(' ').next()?.parse::<u32>().ok();
    let naps: Vec<_> = plain
        .lines()
        .filter(|line| line.contains("reason: timer"))
        .filter_map(length)
        .collect();
    assert!(
        !naps.is_empty() && naps.iter().all(|nap| (1999..=2002).contains(nap)),
        "{naps:?}\n{plain}"
    );
}

#[test]
fn light_sleep_ends_by_timer() {
    light_sleep(Rig::new(Model::C3, "lightsleep-c3.bin"), 9);
}

#[test]
fn light_sleep_ends_by_timer_s3() {
    light_sleep(Rig::s3("lightsleep-s3.bin"), 0);
}

/// The timer, then GPIO3 through EXT0, then GPIO4 through EXT1.
#[test]
fn deep_sleep_ends_by_timer_and_pins_s3() {
    let mut rig = Rig::s3("deepsleep-s3.bin");
    let start = rig.expect("Entering deep sleep", 2 * SEC);
    rig.expect("Wake up from timer. Time spent in deep sleep:", 22 * SEC);
    let slept = rig.now - start;
    assert!((20 * SEC..20_500 * MS).contains(&slept), "slept {} ms", slept / MS);
    assert!(rig.text.contains("rst:0x5 (DSLEEP)"), "{}", rig.text);
    for (pad, wanted) in [(3, "Wake up from ext0"), (4, "Wake up from GPIO 4")] {
        let seen = rig.text.len();
        while !rig.text[seen..].contains("Entering deep sleep") {
            rig.run_for(MS);
        }
        rig.run_for(100 * MS);
        let seen = rig.text.len();
        rig.chip.set_pad(rig.now, pad, 3.3);
        rig.run_for(400 * MS);
        rig.chip.set_pad(rig.now, pad, 0.0);
        let text = &rig.text[seen..];
        assert!(text.contains(wanted), "GPIO{pad}: {text}");
    }
}

/// The supply sinks below the level that ESP-IDF sets, 2.51 V and 2.44 V on the S3: first the interrupt, then, if the
/// supply stays low, the reset that the bootloader arms. The texts come from the program and the
/// mask ROM.
fn brownout<C: Chip>(mut rig: Rig<C>, [above, below]: [f64; 2], software: &str, hardware: &str) {
    rig.expect("Restarting in 10 seconds", SEC);
    rig.chip.set_supply(rig.now, 0, above);
    rig.run_for(20 * MS);
    assert_eq!(
        rig.text.matches("rst:").count(),
        1,
        "just above the level nothing happens"
    );

    let seen = rig.text.len();
    rig.chip.set_supply(rig.now, 0, below);
    rig.run_for(MS);
    rig.chip.set_supply(rig.now, 0, 3.3);
    rig.expect("Restarting in 9 seconds", 3 * SEC);
    let text = &rig.text[seen..];
    assert!(text.contains(software) && !text.contains(hardware), "{text}");

    let seen = rig.text.len();
    rig.chip.set_supply(rig.now, 0, below);
    rig.run_for(40 * MS);
    rig.chip.set_supply(rig.now, 0, 3.3);
    rig.run_for(400 * MS);
    let text = &rig.text[seen..];
    let (first, second) = (text.find(software).unwrap(), text.find(hardware).unwrap());
    assert!(first < second, "{text}");
    assert!(rig.findings.iter().any(|finding| finding.code == "brownout"));

    // Below the level of the power-on reset nothing survives.
    let seen = rig.text.len();
    rig.chip.set_supply(rig.now, 0, 1.0);
    rig.run_for(5 * MS);
    rig.chip.set_supply(rig.now, 0, 3.3);
    rig.run_for(100 * MS);
    assert!(
        rig.text[seen..].contains("rst:0x1 (POWERON),boot:"),
        "{}",
        &rig.text[seen..]
    );
}

#[test]
fn brownout_c3() {
    let rig = Rig::new(Model::C3, "hello-c3.bin");
    brownout(
        rig,
        [2.53, 2.48],
        "rst:0x3 (RTC_SW_SYS_RST),boot:",
        "rst:0xf (BROWNOUT_RST),boot:",
    );
}

#[test]
fn brownout_s3() {
    let rig = Rig::s3("hello-s3.bin");
    brownout(
        rig,
        [2.46, 2.41],
        "rst:0x3 (RTC_SW_SYS_RST),boot:",
        "rst:0xf (BROWNOUT_RST),boot:",
    );
}

#[test]
fn brownout_c6() {
    let rig = Rig::new(Model::C6, "hello-c6.bin");
    brownout(
        rig,
        [2.53, 2.48],
        "rst:0x3 (LP_SW_HPSYS),boot:",
        "rst:0xf (LP_BOD_SYS),boot:",
    );
}

/// GPIO9 low while CHIP_EN rises: the ROM waits for a program instead of starting the one in flash.
#[test]
fn the_boot_button_leads_to_download_mode() {
    let mut rig = Rig::new(Model::C3, "hello-c3.bin");
    rig.run(20 * MS);
    rig.chip.usb_serial_read();
    rig.chip.reset(rig.now, true);
    assert_eq!(rig.chip.run(rig.now + MS).stop, RunStop::Waiting);
    assert_eq!(rig.chip.wake(), NEVER);
    assert!(
        (0..22).all(|pin| rig.chip.pad(pin).drive.is_none()),
        "nothing is driven in reset"
    );
    rig.chip.set_pad(rig.now, 9, 0.0);
    rig.chip.set_pad(rig.now, 8, 3.3);
    rig.chip.reset(rig.now + MS, false);
    let seen = rig.text.len();
    rig.run_for(200 * MS);
    let text = rig.text[seen..].to_string();
    assert!(
        text.contains("waiting for download") && !text.contains("Hello world!"),
        "{text}"
    );
    // The ROM says the same on USB.
    let usb = String::from_utf8(rig.chip.usb_serial_read()).unwrap();
    assert!(
        usb.contains("ESP-ROM:esp32c3") && usb.contains("waiting for download"),
        "{usb}"
    );

    // The greeting of esptool, and the start of the answer: "Serial Protocol" in its manual.
    let mut greeting = vec![0xc0, 0x00, 0x08, 0x24, 0x00, 0, 0, 0, 0, 0x07, 0x07, 0x12, 0x20];
    greeting.extend([0x55; 32]);
    greeting.push(0xc0);
    const ANSWER: [u8; 5] = [0xc0, 0x01, 0x08, 0x04, 0x00];
    rig.chip.usb_serial_write(rig.now, &greeting);
    rig.run_for(50 * MS);
    let answer = rig.chip.usb_serial_read();
    assert!(answer.windows(5).any(|bytes| bytes == ANSWER), "{answer:02x?}");
}

/// The same greeting over the serial port, where the ROM finds out the baud rate by itself.
fn greet_over_the_serial_port(mut rig: Rig, rx: u8) {
    rig.chip.set_pad(0, 9, 0.0);
    rig.chip.set_pad(0, 8, 3.3);
    rig.chip.set_pad(0, rx, 3.3);
    rig.chip.reset(0, true);
    rig.chip.reset(MS, false);
    rig.expect("waiting for download", SEC);
    rig.run_for(20 * MS);
    let mut greeting = vec![0xc0, 0x00, 0x08, 0x24, 0x00, 0, 0, 0, 0, 0x07, 0x07, 0x12, 0x20];
    greeting.extend([0x55; 32]);
    greeting.push(0xc0);
    rig.heard.clear();
    // esptool, too, repeats it until it gets an answer.
    for _ in 0..3 {
        rig.send(rx, BAUD, &greeting);
        rig.run_for(50 * MS);
    }
    assert!(
        rig.heard
            .windows(5)
            .any(|bytes| bytes == [0xc0, 0x01, 0x08, 0x04, 0x00]),
        "{}\n{:#?}",
        rig.text,
        rig.findings
    );
}

#[test]
fn the_rom_answers_esptool_over_the_serial_port_c3() {
    greet_over_the_serial_port(Rig::new(Model::C3, "hello-c3.bin"), 20);
}

#[test]
fn the_rom_answers_esptool_over_the_serial_port_c6() {
    greet_over_the_serial_port(Rig::new(Model::C6, "hello-c6.bin"), 17);
}
