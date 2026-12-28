//! The pins of the packages, modules and boards against the pads of the chips.

use esp::packages::{Package, Role, PACKAGES};
use esp::{Esp, Model, Parts};
use silicon::chip::Chip;

fn chip_of(package: &Package) -> Esp {
    let model = match package.name.contains("C6") {
        true => Model::C6,
        false => Model::C3,
    };
    Esp::new(model, Parts::default()).unwrap()
}

#[test]
fn every_pin_leads_to_a_pad_or_a_supply_of_the_chip() {
    for package in PACKAGES {
        let chip = chip_of(package);
        let mut pads = Vec::new();
        for (index, pin) in package.pins.iter().enumerate() {
            let place = format!("{} pin {}", package.name, pin.number);
            assert_eq!(pin.number as usize, index + 1, "{place}");
            match pin.role {
                Role::Io(pad) => {
                    assert!(chip.pad_name(pad).is_some(), "{place}");
                    // The library leaves the numbers out on the C3's crystal pads.
                    let named = pin.name.split('/').any(|part| part == format!("GPIO{pad}"));
                    let crystal = pin.name.starts_with("XTAL_32K") && pad < 2;
                    let uart = pin.name.starts_with("U0") || pin.name.starts_with("MT");
                    assert!(named || crystal || uart, "{place}: {}", pin.name);
                    assert!(!pads.contains(&pad), "{place}");
                    pads.push(pad);
                }
                Role::Supply(supply) => assert!((supply as usize) < package.supplies.len(), "{place}"),
                _ => {}
            }
        }
        // The bare chips have all the supplies that the model has.
        if package.form.starts_with("QFN") {
            let count = package.supplies.len() as u8;
            assert!(chip.supply(count - 1).is_some() && chip.supply(count).is_none());
        }
    }
}

/// From the pin tables of the data sheets and of the SuperMini.
#[test]
fn known_pins() {
    let role = |name: &str, number: u8| Package::by_name(name).unwrap().pin(number).unwrap().role;
    assert_eq!(role("ESP32-C3", 4), Role::Io(0));
    assert_eq!(role("ESP32-C3", 7), Role::Reset);
    assert_eq!(role("ESP32-C3", 15), Role::Io(9));
    assert_eq!(role("ESP32-C3", 27), Role::Io(20));
    assert_eq!(role("ESP32-C3", 21), Role::Flash(0));
    assert_eq!(role("ESP32-C3-MINI-1", 12), Role::Io(0));
    assert_eq!(role("ESP32-C3-SuperMini", 13), Role::Io(8));
    assert!(Package::by_name("ESP32-S3").is_none());
}
