//! The controller boards: which chip sits on them and what their pins are called.

/// What a pin of the controller board is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Ground,
    Volts3,
    Volts5,
    Gpio(u8),
    /// EN of the ESP32 chips, RUN of the RP2040, NRST of the STM32, RESET of the SAMD21.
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
    /// The LED hangs from the supply and lights while its pin is low.
    pub lamp_low: bool,
    /// What the person should know about this board in the simulator.
    pub note: Option<&'static str>,
    /// Pins that have a name of another meaning here and do nothing.
    idle: &'static [&'static str],
    /// Highest GPIO number, and numbers below it that do not exist.
    last: u8,
    gaps: &'static [u8],
    /// Names of single pins of this board that are not numbers.
    names: &'static [(&'static str, u8)],
}

// Pin names and numbers: the pin tables in the user guides of the boards (ESP32-DevKitC V4,
// ESP32-S3-DevKitC-1, ESP32-C3-DevKitM-1, ESP32-C6-DevKitC-1) and the Raspberry Pi Pico datasheet.
// XIAO boards: the pin maps and user LEDs on Seeed's getting-started pages (the pages give no
// polarity of the C6's LED; RIOT's board page does: it lights while low). Rust board: the header
// tables of the read-me of esp-rs/esp-rust-board.
const ESP32: Controller = Controller {
    value: "ESP32-WROOM-32",
    chip: "esp32",
    supplies: &["3V3"],
    reset: "EN",
    serial: (1, 3),
    boot: Some(0),
    lamp: None,
    lamp_low: false,
    note: None,
    idle: &[],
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

const PICO: Controller = Controller {
    value: "RP2040",
    chip: "pico",
    supplies: &["IOVDD", "VREGIN"],
    reset: "RUN",
    serial: (0, 1),
    boot: None,
    lamp: Some((25, "green", "470")),
    lamp_low: false,
    note: None,
    idle: &[],
    last: 29,
    gaps: &[],
    names: &[],
};

// The two small STM32 boards as they are sold, with an LED on PC13 that lights while the pin is low.
// The resistors at the LEDs are usual values, not read off a schematic.
const BLUE_PILL: Controller = Controller {
    value: "STM32F103C8",
    chip: "stm32f103",
    supplies: &["VDD", "VDDA", "VBAT"],
    reset: "NRST",
    serial: (9, 10),
    boot: None,
    lamp: Some((45, "green", "510")),
    lamp_low: true,
    note: None,
    idle: &["VB", "VBAT", "SWDIO", "SWCLK", "SWO"],
    last: 47,
    gaps: &[],
    names: &[],
};

// The LED L at pin 13 is drawn with its resistor alone; the amplifier in front of it on the sold
// boards is not simulated.
const ARDUINO_UNO: Controller = Controller {
    value: "ATmega328P",
    chip: "atmega328p",
    supplies: &["VCC"],
    reset: "RESET",
    serial: (17, 16),
    boot: None,
    lamp: Some((5, "yellow", "1k")),
    lamp_low: false,
    note: None,
    idle: &[],
    last: 0,
    gaps: &[0],
    names: &[
        ("0", 16),
        ("1", 17),
        ("2", 18),
        ("3", 19),
        ("4", 20),
        ("5", 21),
        ("6", 22),
        ("7", 23),
        ("8", 0),
        ("9", 1),
        ("10", 2),
        ("11", 3),
        ("12", 4),
        ("13", 5),
        ("A0", 8),
        ("A1", 9),
        ("A2", 10),
        ("A3", 11),
        ("A4", 12),
        ("A5", 13),
        ("AREF", 26),
    ],
};

pub(crate) fn find(kind: &str) -> Option<Controller> {
    Some(match kind {
        "wokwi-pi-pico" => PICO,
        // Its LED hangs on the radio chip, which is not simulated.
        "board-pi-pico-w" | "wokwi-pi-pico-w" => Controller {
            lamp: None,
            note: Some("the Pico W runs without its radio, and its LED, which hangs on the radio chip, stays dark"),
            ..PICO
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
        "board-xiao-esp32-c3" => Controller {
            value: "ESP32-C3",
            chip: "esp32c3",
            serial: (21, 20),
            boot: Some(9),
            last: 21,
            gaps: &[],
            names: &[
                ("D0", 2),
                ("D1", 3),
                ("D2", 4),
                ("D3", 5),
                ("D4", 6),
                ("D5", 7),
                ("D6", 21),
                ("D7", 20),
                ("D8", 8),
                ("D9", 9),
                ("D10", 10),
                ("TX", 21),
                ("RX", 20),
            ],
            ..ESP32
        },
        "board-xiao-esp32-s3" => Controller {
            value: "ESP32-S3",
            chip: "esp32s3",
            serial: (43, 44),
            lamp: Some((21, "yellow", "1.5k")),
            lamp_low: true,
            last: 48,
            gaps: &[22, 23, 24, 25],
            names: &[
                ("D0", 1),
                ("D1", 2),
                ("D2", 3),
                ("D3", 4),
                ("D4", 5),
                ("D5", 6),
                ("D6", 43),
                ("D7", 44),
                ("D8", 7),
                ("D9", 8),
                ("D10", 9),
                ("TX", 43),
                ("RX", 44),
            ],
            ..ESP32
        },
        // Pins and LED from the board definition and schematic on Seeed's page; the resistor at the
        // LED is a usual value.
        "board-xiao-samd21" | "seeed-xiao-samd21" => Controller {
            value: "ATSAMD21G18A",
            chip: "samd21",
            supplies: &["VDDIO", "VDDIN", "VDDANA"],
            reset: "RESET",
            serial: (40, 41),
            boot: None,
            lamp: Some((17, "yellow", "1k")),
            lamp_low: true,
            note: None,
            idle: &[],
            last: 0,
            gaps: &[0],
            names: &[
                ("D0", 2),
                ("D1", 4),
                ("D2", 10),
                ("D3", 11),
                ("D4", 8),
                ("D5", 9),
                ("D6", 40),
                ("D7", 41),
                ("D8", 7),
                ("D9", 5),
                ("D10", 6),
                ("TX", 40),
                ("RX", 41),
            ],
        },
        // Pins and LED from the variant.cpp of Arduino's SAMD core for the Zero; the resistor at the
        // LED is a usual value. "0" to "13" are the Arduino numbers, not GPIO numbers. The serial
        // port is the one of pins 0 and 1. VIN counts as the 5 V of the board: its regulator for a
        // higher voltage is not simulated.
        "board-arduino-zero" => Controller {
            value: "ATSAMD21G18A",
            chip: "samd21",
            supplies: &["VDDIO", "VDDIN", "VDDANA"],
            reset: "RESET",
            serial: (10, 11),
            boot: None,
            lamp: Some((17, "yellow", "1k")),
            lamp_low: false,
            note: None,
            // The converter's external reference is not simulated.
            idle: &["AREF"],
            last: 0,
            gaps: &[0],
            names: &[
                ("0", 11),
                ("1", 10),
                ("2", 14),
                ("3", 9),
                ("4", 8),
                ("5", 15),
                ("6", 20),
                ("7", 21),
                ("8", 6),
                ("9", 7),
                ("10", 18),
                ("11", 16),
                ("12", 19),
                ("13", 17),
                ("A0", 2),
                ("A1", 40),
                ("A2", 41),
                ("A3", 4),
                ("A4", 5),
                ("A5", 34),
                ("SDA", 22),
                ("SCL", 23),
                ("MISO", 12),
                ("MOSI", 42),
                ("SCK", 43),
            ],
        },
        // Pin names as in Wokwi's diagrams, the map from the Arduino core's pins_arduino.h for these
        // boards. The logic runs at 5 V; the 3.3 V pin is an output of its own regulator. VIN counts
        // as the 5 V of the board: its regulator for a higher voltage is not simulated. The serial
        // port is the one of pins 0 and 1. The SDA and SCL holes of the Uno are "A4.2" and "A5.2".
        "wokwi-arduino-uno" => ARDUINO_UNO,
        "wokwi-arduino-nano" => Controller {
            names: &[
                ("0", 16),
                ("1", 17),
                ("2", 18),
                ("3", 19),
                ("4", 20),
                ("5", 21),
                ("6", 22),
                ("7", 23),
                ("8", 0),
                ("9", 1),
                ("10", 2),
                ("11", 3),
                ("12", 4),
                ("13", 5),
                ("A0", 8),
                ("A1", 9),
                ("A2", 10),
                ("A3", 11),
                ("A4", 12),
                ("A5", 13),
                // Two inputs of the converter alone, on the smaller package only.
                ("A6", 24),
                ("A7", 25),
                ("AREF", 26),
            ],
            ..ARDUINO_UNO
        },
        "board-xiao-esp32-c6" => Controller {
            value: "ESP32-C6",
            chip: "esp32c6",
            serial: (16, 17),
            boot: Some(9),
            lamp: Some((15, "yellow", "1.5k")),
            lamp_low: true,
            last: 30,
            gaps: &[],
            names: &[
                ("D0", 0),
                ("D1", 1),
                ("D2", 2),
                ("D3", 21),
                ("D4", 22),
                ("D5", 23),
                ("D6", 16),
                ("D7", 17),
                ("D8", 19),
                ("D9", 20),
                ("D10", 18),
                ("TX", 16),
                ("RX", 17),
            ],
            ..ESP32
        },
        "board-esp32-c3-rust-1" => Controller {
            value: "ESP32-C3",
            chip: "esp32c3",
            serial: (21, 20),
            boot: Some(9),
            lamp: Some((7, "red", "1k")),
            note: Some(
                "of this board only the pins and the LED on GPIO7 are simulated, not its sensors or its RGB LED",
            ),
            // This EN is the one of the voltage regulator; the chip's reset is RST.
            idle: &["EN", "VBAT"],
            last: 21,
            gaps: &[],
            names: &[("TX", 21), ("RX", 20)],
            ..ESP32
        },
        "board-stm32-bluepill" | "stm32-bluepill" => BLUE_PILL,
        "board-stm32-blackpill" => Controller {
            value: "STM32F411CE",
            chip: "stm32f411",
            lamp: Some((45, "blue", "1.5k")),
            ..BLUE_PILL
        },
        _ => return None,
    })
}

impl Controller {
    /// The chip has a serial port of its own on USB (USB Serial/JTAG).
    pub fn usb_serial(&self) -> bool {
        matches!(self.chip, "esp32c3" | "esp32c6" | "esp32s3")
    }

    /// The supply that the chip and its pins work from: the board's 3.3 V, or 5 V on the AVR boards.
    pub fn logic(&self) -> &'static str {
        if self.chip == "atmega328p" { "5V" } else { "3V3" }
    }

    /// Has a USB converter at its first serial port.
    pub fn converter(&self) -> bool {
        self.chip.starts_with("esp32")
    }

    /// Name of a GPIO at the chip: the STM32 counts sixteen to a port, the SAMD21 thirty-two, the
    /// ATmega328P eight to its ports B, C and D, with three pins of the converter behind them.
    pub fn pad(&self, number: u8) -> String {
        if self.chip.starts_with("stm32") {
            format!("P{}{}", (b'A' + number / 16) as char, number % 16)
        } else if self.chip == "atmega328p" {
            match number {
                0..=7 => format!("PB{number}"),
                8..=14 => format!("PC{}", number - 8),
                16..=23 => format!("PD{}", number - 16),
                24 | 25 => format!("ADC{}", number - 18),
                _ => "AREF".to_owned(),
            }
        } else if self.chip == "samd21" {
            format!("P{}{:02}", (b'A' + number / 32) as char, number % 32)
        } else {
            format!("GPIO{number}")
        }
    }

    /// `PA5` and `A5`, which is what is printed on the boards.
    fn port_pin(&self, name: &str) -> Option<Role> {
        let name = name.strip_prefix('P').unwrap_or(name);
        let port = name.bytes().next()?.checked_sub(b'A')?;
        let bit = name.get(1..)?.parse::<u8>().ok().filter(|bit| *bit < 16)?;
        let number = port.checked_mul(16)?.checked_add(bit)?;
        (number <= self.last).then_some(Role::Gpio(number))
    }

    /// `GND.2` and `GND` are two holes of one connection; the part after the dot only counts them.
    pub fn role(&self, pin: &str) -> Option<Role> {
        // The one supply name with a dot of its own.
        if pin == "3.3V" || pin.starts_with("3.3V.") {
            return Some(Role::Volts3);
        }
        let name = pin.split('.').next().unwrap_or(pin);
        if self.idle.contains(&name) {
            return Some(Role::Unused);
        }
        match name {
            "GND" | "AGND" => return Some(Role::Ground),
            "3V3" => return Some(Role::Volts3),
            // The supply of the pins, which a shield reads.
            "IOREF" if self.logic() == "5V" => return Some(Role::Volts5),
            "IOREF" => return Some(Role::Volts3),
            "5V" | "VIN" | "VBUS" | "VSYS" => return Some(Role::Volts5),
            "EN" | "RST" | "RUN" | "NRST" | "RESET" => return Some(Role::Reset),
            "NC" | "3V3_EN" | "ADC_VREF" => return Some(Role::Unused),
            _ => {}
        }
        if let Some((_, number)) = self.names.iter().find(|entry| entry.0 == name) {
            return Some(Role::Gpio(*number));
        }
        if self.chip.starts_with("stm32") {
            return match name {
                "G" => Some(Role::Ground),
                "R" => Some(Role::Reset),
                _ => self.port_pin(name),
            };
        }
        let digits = ["GPIO", "GP", "IO", "D"]
            .iter()
            .find_map(|prefix| name.strip_prefix(prefix))
            .unwrap_or(name);
        let number = digits.parse::<u8>().ok()?;
        (number <= self.last && !self.gaps.contains(&number)).then_some(Role::Gpio(number))
    }
}
