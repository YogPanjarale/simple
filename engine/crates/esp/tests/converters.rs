//! The two DACs of the classic ESP32, through programs of ESP-IDF that read them back with the ADC.

mod common;

use common::Rig;
use silicon::time::{MS, SEC};

/// The two numbers of each line that the examples print.
fn readings(text: &str) -> Vec<(u32, u32)> {
    let line = |line: &str| {
        let rest = line.split_once("DAC channel 0 value:")?.1;
        let (one, two) = rest.split_once("DAC channel 1 value:")?;
        Some((one.trim().parse().ok()?, two.trim().parse().ok()?))
    };
    text.lines().filter_map(line).collect()
}

/// `peripherals/dac/dac_oneshot`: each channel climbs by 10 of 255 twice a second.
#[test]
fn the_dac_oneshot_example() {
    let mut rig = Rig::esp32(3, "dac-esp32.bin");
    rig.run(4 * SEC);
    let seen = readings(&rig.text);
    assert!(seen.len() > 20, "{}\n{:#?}", rig.text, rig.findings);
    let first: Vec<u32> = seen.iter().map(|reading| reading.0).collect();
    assert!(first.is_sorted(), "{first:?}");
    // 60 of 255 of 3.3 V is 0.78 V, and more than that has been put out.
    assert!(*first.last().unwrap() > 800, "{first:?}");
    // The second channel started half a second later.
    let last = seen.last().unwrap();
    assert!(last.1 < last.0, "{seen:?}");
    rig.clean();
}

/// `peripherals/dac/dac_cosine_wave`: 8 kHz on both, the second at half the amplitude and turned
/// round.
#[test]
fn the_dac_cosine_example() {
    let mut rig = Rig::esp32(3, "cosine-esp32.bin");
    rig.run(3 * SEC + 500 * MS);
    let seen = readings(&rig.text);
    assert!(seen.len() > 20, "{}\n{:#?}", rig.text, rig.findings);
    let spread = |values: Vec<u32>| values.iter().max().unwrap() - values.iter().min().unwrap();
    let one = spread(seen.iter().map(|reading| reading.0).collect());
    let two = spread(seen.iter().map(|reading| reading.1).collect());
    assert!(one > 2000 && two > 800 && two < one, "{one} {two}\n{seen:?}");
    rig.clean();
}
