//! The first ESP32, with both cores.

mod common;

use common::{fixture, Rig};
use esp::{Esp32, Parts};
use silicon::chip::Chip;
use silicon::core::Processor;
use silicon::time::{MS, SEC, US};

/// Two boots of ESP-IDF's hello_world print what Espressif's emulator prints for the same image.
/// `revision` picks the mask ROM, which says when it was `built`.
fn hello_world(revision: u8, built: &str) {
    let mut rig = Rig::esp32(revision, "hello-esp32.bin");
    rig.run(12 * SEC);
    let (plain, wanted) = (rig.plain(), String::from_utf8(fixture("hello-esp32.qemu.txt")).unwrap());
    let mut lines = plain.lines();
    for (number, wanted) in wanted.lines().enumerate() {
        // The emulator has the newer ROM but blank fuses (revision 0), and its GPIO5 reads low.
        let wanted = wanted
            .replace("v0.0, 2MB", &format!("v{revision}.0, 2MB"))
            .replace("boot:0x12", "boot:0x13")
            .replace("ets Jul 29 2019 12:21:46", built)
            .replace("chip revision: v0.0", &format!("chip revision: v{revision}.0"))
            .replace("Chip rev:         v0.0", &format!("Chip rev:         v{revision}.0"));
        assert_eq!(
            lines.next().unwrap_or("(end)"),
            wanted,
            "line {}\n{plain}{:#?}",
            number + 1,
            rig.findings
        );
    }
    // One start, and one reset by software.
    assert_eq!(rig.text.matches("rst:0x").count(), 2);
    assert_eq!(rig.text.matches("rst:0xc (SW_CPU_RESET)").count(), 1);
    rig.clean();
}

#[test]
fn hello_world_revision_3() {
    hello_world(3, "ets Jul 29 2019 12:21:46");
}

#[test]
fn hello_world_revision_1() {
    hello_world(1, "ets Jun  8 2016 00:22:57");
}

/// Runs a build of `fixtures/spin.cpp`, which prints lines "SPIN sample count ..." at 1 MBd. The
/// builds contain the Arduino core (LGPL) and are not part of this repository; without them the
/// test is skipped.
fn sketch(image: &str) -> Option<Rig<Esp32>> {
    if !std::path::Path::new(&format!("{}/fixtures/{image}", env!("CARGO_MANIFEST_DIR"))).is_file() {
        eprintln!("skipped: {image} is not installed");
        return None;
    }
    let mut rig = Rig::esp32(3, image);
    rig.console.baud = 1_000_000;
    rig.chip.set_pad(0, 4, 0.0);
    Some(rig)
}

fn lines(rig: &Rig<Esp32>) -> Vec<Vec<String>> {
    let words = |line: &str| line.split_whitespace().map(String::from).collect();
    let whole = rig.text.rsplit_once('\n').map_or("", |text| text.0);
    whole
        .lines()
        .filter(|line| line.starts_with("SPIN "))
        .map(words)
        .collect()
}

/// Every rising edge on GPIO4 runs the handler of the program once.
fn counts_edges(image: &str) {
    const EDGES: u64 = 20;
    let Some(mut rig) = sketch(image) else { return };
    rig.expect("SPIN 1 ", SEC);
    for edge in 0..2 * EDGES {
        let t = rig.now + 1_700 * US;
        rig.run(t);
        rig.chip.set_pad(t, 4, if edge % 2 == 0 { 3.3 } else { 0.0 });
    }
    rig.run_for(10 * MS);
    let lines = lines(&rig);
    let last = lines.last().unwrap();
    assert_eq!(last[2], EDGES.to_string(), "{}", rig.text);
    // Sample 0 stands on one line with the text of the ROM, which comes at another speed.
    for (number, line) in (1..).zip(&lines) {
        assert_eq!(line[1], number.to_string(), "{}", rig.text);
    }
    rig.clean();
}

#[test]
fn a_sketch_counts_edges() {
    counts_edges("spin-pin-esp32.bin");
}

/// The same with a task that keeps the PRO CPU busy; the sketch runs on the APP CPU.
#[test]
fn a_sketch_counts_edges_beside_a_busy_core() {
    counts_edges("spin-dual-esp32.bin");
}

/// Tasks on both cores wake each other while the touch driver measures. More capacitance on the pad
/// gives a lower count.
#[test]
fn a_finger_lowers_the_touch_count() {
    let Some(mut rig) = sketch("spin-touch-esp32.bin") else {
        return;
    };
    rig.expect("SPIN 5 ", 2 * SEC);
    let before = lines(&rig);
    assert!(rig.chip.set_capacitance(4, 30e-12));
    rig.run_for(100 * MS);
    let after = lines(&rig);
    let number = |line: &[String], word: usize| line[word].parse::<u32>().unwrap();
    let (first, last) = (before.last().unwrap(), after.last().unwrap());
    assert!(number(last, 2) > number(first, 2) + 10, "{}", rig.text);
    assert!(number(last, 4) < number(first, 4) / 2, "{}", rig.text);
    rig.clean();
}

/// CHIP_PU low stops everything and floats the pads; high again is a power-on reset.
#[test]
fn the_reset_pin_starts_the_chip_again() {
    let mut rig = Rig::esp32(3, "hello-esp32.bin");
    rig.expect("Hello world!", SEC);
    rig.chip.reset(rig.now, true);
    assert_eq!(rig.chip.pad(1).drive, None);
    rig.run_for(50 * MS);
    rig.chip.reset(rig.now, false);
    rig.run_for(SEC);
    assert_eq!(rig.text.matches("rst:0x1 (POWERON_RESET)").count(), 2, "{}", rig.text);
    assert_eq!(rig.text.matches("Hello world!").count(), 2, "{}", rig.text);
    rig.clean();
}

/// A jump to nowhere: the program's own panic handler runs, and the chip says what happened.
#[test]
fn a_crash_is_reported() {
    let mut rig = Rig::esp32(3, "hello-esp32.bin");
    rig.expect("Restarting in 9", 3 * SEC);
    rig.chip.core(0).set_pc(0x2000_0000);
    rig.expect(
        "Guru Meditation Error: Core  0 panic'ed (InstrFetchProhibited)",
        rig.now + SEC,
    );
    let crash = rig.findings.iter().find(|finding| finding.code == "crash").unwrap();
    assert_eq!(crash.pc, Some(0x2000_0000));
    assert!(crash
        .message
        .starts_with("instruction fetch from an address with nothing behind it"));
}

/// A chip whose cores have not started yet, to set registers by hand.
fn fresh() -> Esp32 {
    Esp32::new(3, Parts::default()).unwrap()
}

fn put(chip: &mut Esp32, address: u32, value: u32) {
    assert!(chip.write(address, 4, value), "{address:#x}");
}

fn volts(chip: &Esp32, pad: u8) -> Option<f64> {
    chip.pad(pad).drive.map(|drive| drive.volts)
}

const GPIO: u32 = 0x3ff4_4000;
const RTC_IO: u32 = 0x3ff4_8400;

/// GPIO32 to 39 are in the second word; from GPIO34 on there is no output stage. Data sheet, table
/// "IO_MUX".
#[test]
fn the_second_word_of_pads() {
    let mut chip = fresh();
    for (pad, mux) in [(33, 0x3ff4_9020), (34, 0x3ff4_9014)] {
        put(&mut chip, GPIO + 0x530 + 4 * pad, 0x100);
        put(&mut chip, mux, 2 << 12 | 1 << 9);
    }
    // GPIO_ENABLE1_W1TS and GPIO_OUT1_W1TS.
    put(&mut chip, GPIO + 0x30, 0b110);
    put(&mut chip, GPIO + 0x14, 0b110);
    assert_eq!((volts(&chip, 33), volts(&chip, 34)), (Some(3.3), None));
    // GPIO_IN1.
    assert_eq!(chip.read(GPIO + 0x40, 4).unwrap() & 0b110, 0b010);
    let now = chip.time();
    chip.set_pad(now, 34, 3.3);
    assert_eq!(chip.read(GPIO + 0x40, 4).unwrap() & 0b110, 0b110);
    // GPIO_OUT1_W1TC.
    put(&mut chip, GPIO + 0x18, 0b010);
    assert_eq!(volts(&chip, 33), Some(0.0));
}

/// Reference manual, "RTC_MUX": the RTC domain takes a pad over from the digital side.
#[test]
fn the_rtc_domain_overrides_a_pad() {
    let mut chip = fresh();
    put(&mut chip, GPIO + 0x530 + 4 * 4, 0x100);
    put(&mut chip, 0x3ff4_9048, 2 << 12);
    put(&mut chip, GPIO + 0x24, 1 << 4);
    assert_eq!(volts(&chip, 4), Some(0.0));
    // GPIO4 is RTC_GPIO10; the outputs begin at bit 14.
    put(&mut chip, RTC_IO + 0x04, 1 << 24);
    put(&mut chip, RTC_IO + 0x10, 1 << 24);
    assert_eq!(volts(&chip, 4), Some(0.0));
    put(&mut chip, RTC_IO + 0x94, 1 << 19);
    assert_eq!(volts(&chip, 4), Some(3.3));
    put(&mut chip, RTC_IO + 0x94, 0);
    assert_eq!(volts(&chip, 4), Some(0.0));
}

/// Each core has its own enable bit for the interrupt of a pad: GPIO_PINn_INT_ENA, bit 13 for the
/// APP CPU and bit 15 for the PRO CPU.
#[test]
fn a_pad_interrupts_the_core_that_wants_it() {
    for (enable, wanted) in [(1 << 13, (0, 1)), (1 << 15, (1, 0))] {
        let mut chip = fresh();
        put(&mut chip, 0x3ff4_9048, 2 << 12 | 1 << 9);
        let now = chip.time();
        chip.set_pad(now, 4, 0.0);
        put(&mut chip, GPIO + 0x88 + 4 * 4, enable | 1 << 7);
        chip.set_pad(now, 4, 3.3);
        // DPORT_PRO_INTR_STATUS_0 and DPORT_APP_INTR_STATUS_0; GPIO is source 22.
        let mut source = |address| chip.read(address, 4).unwrap() >> 22 & 1;
        assert_eq!((source(0x3ff0_00ec), source(0x3ff0_00f8)), wanted);
    }
}

/// Reference manual, "DAC": the pad gets VDD3P3_RTC times the value over 255.
#[test]
fn a_converter_drives_its_pad() {
    let mut chip = fresh();
    // RTCIO_PAD_DAC1: force, power, value.
    put(&mut chip, RTC_IO + 0x84, 1 << 10 | 1 << 18 | 51 << 19);
    let level = volts(&chip, 25).unwrap();
    assert!((level - 0.66).abs() < 1e-9, "{level}");
    put(&mut chip, RTC_IO + 0x84, 0);
    assert_eq!(volts(&chip, 25), None);
}
