//! The controller boards: which chip sits on them and what their pins are called.

/// What a pin of the controller board is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Ground,
    Volts3,
    Volts5,
    Gpio(u8),
    /// EN of the ESP32 chips, RUN of the RP2040.
    Reset,
    /// Has no counterpart in the simulation.
    Unused,
}

pub(crate) struct Controller {
    /// Value on the board text and chip name of the part rules.
    pub value: &'static str,
    pub chip: &'static str,
    /// Pads of the chip's supplies.
    pub supplies: &'static [&'static str],
    pub reset: &'static str,
    /// First serial port: output and input.
    pub serial: (u8, u8),
    /// Pin that the board itself holds high, so that the chip starts its program.
    pub boot: Option<u8>,
    /// LED on the board: pin, colour, series resistor.
    pub lamp: Option<(u8, &'static str, &'static str)>,
    /// Highest GPIO number, and numbers below it that do not exist.
    last: u8,
    gaps: &'static [u8],
    /// Names of single pins of this board that are not numbers.
    names: &'static [(&'static str, u8)],
}

// Pin names and numbers: the pin tables in the user guides of the boards (ESP32-DevKitC V4,
// ESP32-S3-DevKitC-1, ESP32-C3-DevKitM-1, ESP32-C6-DevKitC-1) and the Raspberry Pi Pico datasheet.
const ESP32: Controller = Controller {
    value: "ESP32-WROOM-32",
    chip: "esp32",
    supplies: &["3V3"],
    reset: "EN",
    serial: (1, 3),
    boot: Some(0),
    lamp: None,
    last: 39,
    gaps: &[24, 28, 29, 30, 31],
    names: &[
        ("VP", 36),
        ("VN", 39),
        ("TX", 1),
        ("RX", 3),
        // The bus of the flash chip.
        ("CLK", 6),
        ("D0", 7),
        ("D1", 8),
        ("D2", 9),
        ("D3", 10),
        ("CMD", 11),
    ],
};

pub(crate) fn find(kind: &str) -> Option<Controller> {
    Some(match kind {
        "wokwi-pi-pico" => Controller {
            value: "RP2040",
            chip: "pico",
            supplies: &["IOVDD", "VREGIN"],
            reset: "RUN",
            serial: (0, 1),
            boot: None,
            lamp: Some((25, "green", "470")),
            last: 29,
            gaps: &[],
            names: &[],
        },
        "board-esp32-devkit-c-v4" => ESP32,
        // The same chip on a board that prints its pin names with a D.
        "wokwi-esp32-devkit-v1" | "board-esp32-devkit-v1" => Controller {
            lamp: Some((2, "blue", "1k")),
            names: &[("VP", 36), ("VN", 39), ("TX0", 1), ("RX0", 3), ("TX2", 17), ("RX2", 16)],
            ..ESP32
        },
        "board-esp32-s3-devkitc-1" => Controller {
            value: "ESP32-S3",
            chip: "esp32s3",
            serial: (43, 44),
            last: 48,
            gaps: &[22, 23, 24, 25],
            names: &[("TX", 43), ("RX", 44)],
            ..ESP32
        },
        "board-esp32-c3-devkitm-1" => Controller {
            value: "ESP32-C3",
            chip: "esp32c3",
            serial: (21, 20),
            boot: Some(9),
            last: 21,
            gaps: &[],
            names: &[("TX", 21), ("RX", 20)],
            ..ESP32
        },
        "board-esp32-c6-devkitc-1" => Controller {
            value: "ESP32-C6",
            chip: "esp32c6",
            serial: (16, 17),
            boot: Some(9),
            last: 30,
            gaps: &[],
            names: &[("TX", 16), ("RX", 17)],
            ..ESP32
        },
        _ => return None,
    })
}

impl Controller {
    /// Has a USB converter at its first serial port.
    pub fn converter(&self) -> bool {
        self.chip != "pico"
    }

    /// `GND.2` and `GND` are two holes of one connection; the part after the dot only counts them.
    pub fn role(&self, pin: &str) -> Option<Role> {
        let name = pin.split('.').next().unwrap_or(pin);
        match name {
            "GND" | "AGND" => return Some(Role::Ground),
            "3V3" => return Some(Role::Volts3),
            "5V" | "VIN" | "VBUS" | "VSYS" => return Some(Role::Volts5),
            "EN" | "RST" | "RUN" => return Some(Role::Reset),
            "NC" | "3V3_EN" | "ADC_VREF" => return Some(Role::Unused),
            _ => {}
        }
        if let Some((_, number)) = self.names.iter().find(|entry| entry.0 == name) {
            return Some(Role::Gpio(*number));
        }
        let digits = ["GPIO", "GP", "IO", "D"]
            .iter()
            .find_map(|prefix| name.strip_prefix(prefix))
            .unwrap_or(name);
        let number = digits.parse::<u8>().ok()?;
        (number <= self.last && !self.gaps.contains(&number)).then_some(Role::Gpio(number))
    }
}
