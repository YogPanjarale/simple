//! Pads, IO MUX and GPIO matrix.
//!
//! A peripheral drives a signal; the matrix decides which pads carry it, and which pad each
//! input signal listens to. A few signals also have a fixed pad of their own.

use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{Model, Sys};
use silicon::chip::{BitWires, Event, I2cWires, Pad, Source as Volts};

const SIGNALS: usize = 257;

/// Drive strengths in amps, and the voltage left across the driver there: the output is at
/// least 0.8 VDD. ESP32-C3 data sheet, "DC Characteristics".
const DRIVER_AMPS: [f64; 4] = [0.005, 0.010, 0.020, 0.040];
const DRIVER_VOLTS: f64 = 0.66;
/// "Internal weak pull-up resistor", same table.
const PULL_OHMS: f64 = 45_000.0;
/// Input levels as parts of the supply, same table; in between the input keeps its level.
const HIGH_FROM: f64 = 0.75;
const LOW_UP_TO: f64 = 0.25;

/// Where a chip keeps things that all of them have.
struct Layout {
    count: usize,
    /// IO MUX function that hands the pad to the matrix.
    matrix: u32,
    /// The value of `out_select` that lets the pad follow GPIO_OUT, `SIG_GPIO_OUT_IDX`.
    plain: u32,
    out_select: Field,
    out_inverted: Field,
    /// GPIO_ENABLE decides instead of the peripheral.
    enable_select: Field,
    enable_inverted: Field,
    in_select: Field,
    in_inverted: Field,
    /// The input signal comes through the matrix.
    in_matrix: Field,
    /// Values of `in_select` that stand for a constant level.
    one: u32,
    zero: u32,
    direct: &'static [Direct],
    reset: &'static [(usize, bool, bool)],
    /// Pads with their pull-down on after reset.
    pulled_down: &'static [usize],
    /// Signals that are high while their block does nothing.
    idle_high: &'static [u8],
    /// D- and D+ of the USB serial port.
    usb: Option<[usize; 2]>,
    /// The first pad without an output stage.
    outputs: usize,
    /// First register of each array: settings of the pads, input signals, outputs of the pads.
    pads_at: u32,
    inputs_at: u32,
    outputs_at: u32,
    /// The pending pads of each interrupt output: registers for the first 32 pads and for the rest.
    interrupts: &'static [(u32, u32)],
}

const C3: Layout = Layout {
    count: 22,
    matrix: 1,
    out_select: c3::GPIO_FUNC0_OUT_SEL,
    out_inverted: c3::GPIO_FUNC0_OUT_INV_SEL,
    enable_select: c3::GPIO_FUNC0_OEN_SEL,
    enable_inverted: c3::GPIO_FUNC0_OEN_INV_SEL,
    plain: SIG_GPIO_OUT_IDX as u32,
    in_select: c3::GPIO_FUNC0_IN_SEL,
    in_inverted: c3::GPIO_FUNC0_IN_INV_SEL,
    in_matrix: Field(6, 1),
    one: 0x1e,
    zero: 0x1f,
    direct: C3_DIRECT,
    reset: C3_RESET,
    pulled_down: &[],
    usb: Some([18, 19]),
    outputs: 22,
    pads_at: GPIO_PIN0_REG,
    inputs_at: GPIO_FUNC0_IN_SEL_CFG_REG,
    outputs_at: GPIO_FUNC0_OUT_SEL_CFG_REG,
    interrupts: &[
        (GPIO_PCPU_INT_REG, s3::GPIO_PCPU_INT1_REG),
        (GPIO_PCPU_NMI_INT_REG, s3::GPIO_PCPU_NMI_INT1_REG),
    ],
    idle_high: &[U0TXD_OUT_IDX, U1TXD_OUT_IDX],
};
const C6: Layout = Layout {
    count: 31,
    in_select: c6::GPIO_FUNC0_IN_SEL,
    in_inverted: c6::GPIO_FUNC0_IN_INV_SEL,
    in_matrix: Field(7, 1),
    one: 0x38,
    zero: 0x3c,
    direct: C6_DIRECT,
    reset: C6_RESET,
    usb: Some([12, 13]),
    outputs: 31,
    ..C3
};
/// The pads 22 to 25 do not exist.
const S3: Layout = Layout {
    count: 49,
    matrix: 1,
    out_select: s3::GPIO_FUNC0_OUT_SEL,
    out_inverted: s3::GPIO_FUNC0_OUT_INV_SEL,
    enable_select: s3::GPIO_FUNC0_OEN_SEL,
    enable_inverted: s3::GPIO_FUNC0_OEN_INV_SEL,
    plain: 256,
    in_select: s3::GPIO_FUNC0_IN_SEL,
    in_inverted: s3::GPIO_FUNC0_IN_INV_SEL,
    in_matrix: Field(7, 1),
    one: 0x38,
    zero: 0x3c,
    direct: S3_DIRECT,
    reset: S3_RESET,
    pulled_down: &[45, 46],
    idle_high: &[s3::U0TXD_OUT_IDX, s3::U1TXD_OUT_IDX, s3::U2TXD_OUT_IDX],
    usb: Some([19, 20]),
    outputs: 49,
    ..C3
};
const ESP32: Layout = Layout {
    count: 40,
    matrix: 2,
    plain: 256,
    out_select: esp32::GPIO_FUNC0_OUT_SEL,
    out_inverted: esp32::GPIO_FUNC0_OUT_INV_SEL,
    enable_select: esp32::GPIO_FUNC0_OEN_SEL,
    enable_inverted: esp32::GPIO_FUNC0_OEN_INV_SEL,
    in_select: esp32::GPIO_FUNC0_IN_SEL,
    in_inverted: esp32::GPIO_FUNC0_IN_INV_SEL,
    in_matrix: Field(7, 1),
    one: 0x38,
    zero: 0x30,
    direct: ESP32_DIRECT,
    reset: ESP32_RESET,
    pulled_down: &[],
    usb: None,
    outputs: 34,
    pads_at: esp32::GPIO_PIN0_REG,
    inputs_at: esp32::GPIO_FUNC0_IN_SEL_CFG_REG,
    outputs_at: esp32::GPIO_FUNC0_OUT_SEL_CFG_REG,
    // Each core has its own.
    interrupts: &[
        (esp32::GPIO_ACPU_INT_REG, esp32::GPIO_ACPU_INT1_REG),
        (esp32::GPIO_ACPU_NMI_INT_REG, esp32::GPIO_ACPU_NMI_INT1_REG),
        (esp32::GPIO_PCPU_INT_REG, esp32::GPIO_PCPU_INT1_REG),
        (esp32::GPIO_PCPU_NMI_INT_REG, esp32::GPIO_PCPU_NMI_INT1_REG),
    ],
    idle_high: &[esp32::U0TXD_OUT_IDX, esp32::U1TXD_OUT_IDX, esp32::U2TXD_OUT_IDX],
};

/// Fixed IO MUX functions: pad, function, output signal, input signal.
type Direct = (usize, u32, Option<u8>, Option<u8>);

const C3_DIRECT: &[Direct] = &[
    (2, 2, Some(c3::FSPIQ_OUT_IDX), Some(c3::FSPIQ_IN_IDX)),
    (4, 2, Some(c3::FSPIHD_OUT_IDX), Some(c3::FSPIHD_IN_IDX)),
    (5, 2, Some(c3::FSPIWP_OUT_IDX), Some(c3::FSPIWP_IN_IDX)),
    (6, 2, Some(c3::FSPICLK_OUT_IDX), Some(c3::FSPICLK_IN_IDX)),
    (7, 2, Some(c3::FSPID_OUT_IDX), Some(c3::FSPID_IN_IDX)),
    (10, 2, Some(c3::FSPICS0_OUT_IDX), Some(c3::FSPICS0_IN_IDX)),
    (20, 0, None, Some(U0RXD_IN_IDX)),
    (21, 0, Some(U0TXD_OUT_IDX), None),
];
const C6_DIRECT: &[Direct] = &[
    (2, 2, Some(c6::FSPIQ_OUT_IDX), Some(c6::FSPIQ_IN_IDX)),
    (4, 2, Some(c6::FSPIHD_OUT_IDX), Some(c6::FSPIHD_IN_IDX)),
    (5, 2, Some(c6::FSPIWP_OUT_IDX), Some(c6::FSPIWP_IN_IDX)),
    (6, 2, Some(c6::FSPICLK_OUT_IDX), Some(c6::FSPICLK_IN_IDX)),
    (7, 2, Some(c6::FSPID_OUT_IDX), Some(c6::FSPID_IN_IDX)),
    (16, 0, Some(U0TXD_OUT_IDX), None),
    (16, 2, Some(c6::FSPICS0_OUT_IDX), Some(c6::FSPICS0_IN_IDX)),
    (17, 0, None, Some(U0RXD_IN_IDX)),
    (17, 2, Some(c6::FSPICS1_OUT_IDX), None),
    (18, 2, Some(c6::FSPICS2_OUT_IDX), None),
    (19, 2, Some(c6::FSPICS3_OUT_IDX), None),
    (20, 2, Some(c6::FSPICS4_OUT_IDX), None),
    (21, 2, Some(c6::FSPICS5_OUT_IDX), None),
];

/// `soc/io_mux_reg.h` of the S3. The bus of the flash, GPIO26 to 32, is not listed: it shows no
/// levels here.
const S3_DIRECT: &[Direct] = &[
    (9, 4, Some(s3::FSPIHD_OUT_IDX), Some(s3::FSPIHD_IN_IDX)),
    (10, 4, Some(s3::FSPICS0_OUT_IDX), Some(s3::FSPICS0_IN_IDX)),
    (11, 4, Some(s3::FSPID_OUT_IDX), Some(s3::FSPID_IN_IDX)),
    (12, 4, Some(s3::FSPICLK_OUT_IDX), Some(s3::FSPICLK_IN_IDX)),
    (13, 4, Some(s3::FSPIQ_OUT_IDX), Some(s3::FSPIQ_IN_IDX)),
    (14, 4, Some(s3::FSPIWP_OUT_IDX), Some(s3::FSPIWP_IN_IDX)),
    (33, 2, Some(s3::FSPIHD_OUT_IDX), Some(s3::FSPIHD_IN_IDX)),
    (34, 2, Some(s3::FSPICS0_OUT_IDX), Some(s3::FSPICS0_IN_IDX)),
    (35, 2, Some(s3::FSPID_OUT_IDX), Some(s3::FSPID_IN_IDX)),
    (36, 2, Some(s3::FSPICLK_OUT_IDX), Some(s3::FSPICLK_IN_IDX)),
    (37, 2, Some(s3::FSPIQ_OUT_IDX), Some(s3::FSPIQ_IN_IDX)),
    (38, 2, Some(s3::FSPIWP_OUT_IDX), Some(s3::FSPIWP_IN_IDX)),
    (17, 2, Some(s3::U1TXD_OUT_IDX), None),
    (18, 2, None, Some(s3::U1RXD_IN_IDX)),
    (19, 2, Some(s3::U1RTS_OUT_IDX), None),
    (20, 2, None, Some(s3::U1CTS_IN_IDX)),
    (43, 0, Some(s3::U0TXD_OUT_IDX), None),
    (44, 0, None, Some(s3::U0RXD_IN_IDX)),
];

/// From the IO MUX table of the ESP32 data sheet. The flash bus (GPIO6 to 11) is not listed: its
/// controllers do not go through here.
const ESP32_DIRECT: &[Direct] = &[
    (1, 0, Some(esp32::U0TXD_OUT_IDX), None),
    (3, 0, None, Some(esp32::U0RXD_IN_IDX)),
    (2, 1, Some(esp32::HSPIWP_OUT_IDX), Some(esp32::HSPIWP_IN_IDX)),
    (4, 1, Some(esp32::HSPIHD_OUT_IDX), Some(esp32::HSPIHD_IN_IDX)),
    (12, 1, Some(esp32::HSPIQ_OUT_IDX), Some(esp32::HSPIQ_IN_IDX)),
    (13, 1, Some(esp32::HSPID_OUT_IDX), Some(esp32::HSPID_IN_IDX)),
    (14, 1, Some(esp32::HSPICLK_OUT_IDX), Some(esp32::HSPICLK_IN_IDX)),
    (15, 1, Some(esp32::HSPICS0_OUT_IDX), Some(esp32::HSPICS0_IN_IDX)),
    (5, 1, Some(esp32::VSPICS0_OUT_IDX), Some(esp32::VSPICS0_IN_IDX)),
    (18, 1, Some(esp32::VSPICLK_OUT_IDX), Some(esp32::VSPICLK_IN_IDX)),
    (19, 1, Some(esp32::VSPIQ_OUT_IDX), Some(esp32::VSPIQ_IN_IDX)),
    (21, 1, Some(esp32::VSPIHD_OUT_IDX), Some(esp32::VSPIHD_IN_IDX)),
    (22, 1, Some(esp32::VSPIWP_OUT_IDX), Some(esp32::VSPIWP_IN_IDX)),
    (23, 1, Some(esp32::VSPID_OUT_IDX), Some(esp32::VSPID_IN_IDX)),
    (9, 4, None, Some(esp32::U1RXD_IN_IDX)),
    (10, 4, Some(esp32::U1TXD_OUT_IDX), None),
    (16, 4, None, Some(esp32::U2RXD_IN_IDX)),
    (17, 4, Some(esp32::U2TXD_OUT_IDX), None),
];

/// Pads with their input or pull-up on after reset: pad, input, pull-up. From the pin tables of
/// the data sheets (S3: version 2.2, table 2-1, without the bus of the flash).
#[rustfmt::skip]
const C3_RESET: &[(usize, bool, bool)] = &[
    (2, true, false), (3, true, false), (4, true, false), (5, true, false), (6, true, false), (7, true, false),
    (8, true, false), (9, true, true), (10, true, false), (20, true, true), (21, false, true),
];
#[rustfmt::skip]
const C6_RESET: &[(usize, bool, bool)] = &[
    (4, true, false), (5, true, false), (6, true, false), (7, true, false), (8, true, false), (9, true, true),
    (15, true, false), (16, false, true), (17, true, true), (18, true, true), (19, true, true), (20, true, true),
    (21, true, true), (22, true, true), (23, true, true),
];
#[rustfmt::skip]
const S3_RESET: &[(usize, bool, bool)] = &[
    (0, true, true), (1, true, false), (2, true, false), (3, true, false), (9, true, false), (10, true, false),
    (11, true, false), (12, true, false), (13, true, false), (14, true, false), (17, true, false), (18, true, false),
    (33, true, false), (34, true, false), (35, true, false), (36, true, false), (37, true, false), (38, true, false),
    (39, true, false), (40, true, false), (41, true, false), (42, true, false), (43, true, true), (44, true, true),
    (45, true, false), (46, true, false), (47, true, false), (48, true, false),
];

/// The pulls of pads that the RTC domain can reach are its business, see `Pins::rtc`.
#[rustfmt::skip]
const ESP32_RESET: &[(usize, bool, bool)] = &[
    (0, true, false), (1, true, true), (2, true, false), (3, true, true), (4, true, false), (5, true, true),
    (12, true, false), (13, true, false), (14, true, false), (15, true, false), (16, true, false), (17, true, false),
    (18, true, false), (19, true, false), (21, true, false), (22, true, false), (23, true, false),
];

/// What the RTC domain of the S3 or the ESP32 does with one of its pads.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RtcPad {
    /// It has taken the pad over from the digital side: the level it drives, if it does.
    pub taken: Option<Option<bool>>,
    /// The pulls, up and down, which it sets whoever has the pad.
    pub pulls: (bool, bool),
}

pub struct Pins {
    pub count: usize,
    layout: &'static Layout,
    /// Registers other than levels, enables and interrupt status.
    pub gpio: Regs,
    out: u64,
    enable: u64,
    /// Latched interrupts.
    pub status: u64,
    /// IO MUX register of each pad.
    mux: Vec<u32>,
    signals: [bool; SIGNALS],
    /// Signals whose block has its output stage off.
    released: [bool; SIGNALS],
    shown: Vec<Pad>,
    /// Pads the board has given a level, and the level.
    wired: u64,
    outside: u64,
    level: u64,
    /// Volts that the board has put on pads.
    applied: Vec<f64>,
    /// Voltage of the pads' supply.
    pub supply: f64,
    /// Pads whose output is frozen for sleep.
    pub hold: u64,
    /// The pads that the RTC domain of the S3 or the ESP32 has a say in.
    pub rtc: Vec<Option<RtcPad>>,
    /// ESP32: the voltage that a converter puts on a pad.
    pub dac: Vec<Option<f64>>,
    /// The USB pads belong to the USB transceiver.
    usb: bool,
    /// Level changes that other blocks have not looked at yet.
    pub edges: Vec<(usize, bool)>,
    /// A level or the way to the input signals changed: the processor has to look again at its
    /// fast GPIO inputs.
    pub inputs_changed: bool,
    /// What `driver` says of each pad, kept because every edge of a peripheral asks it of all of
    /// them. `connect` after each change of the multiplexer or of an output selection.
    drivers: Vec<Option<usize>>,
    /// Goes up when `passing` may have another answer than before.
    pub version: u32,
}

impl Pins {
    pub fn new(sys: &Sys) -> Pins {
        let layout = match sys.model {
            Model::C3 => &C3,
            Model::C6 => &C6,
            Model::S3 => &S3,
            Model::Esp32 => &ESP32,
        };
        let mut pins = Pins {
            count: layout.count,
            layout,
            gpio: Regs::new(sys.table, "GPIO", 0x800),
            out: 0,
            enable: 0,
            status: 0,
            mux: vec![0; layout.count],
            signals: [false; SIGNALS],
            released: [false; SIGNALS],
            shown: vec![Pad::default(); layout.count],
            wired: 0,
            outside: 0,
            level: 0,
            applied: vec![0.0; layout.count],
            supply: 3.3,
            hold: 0,
            rtc: vec![None; layout.count],
            dac: vec![None; layout.count],
            usb: true,
            edges: Vec::new(),
            inputs_changed: true,
            drivers: vec![None; layout.count],
            version: 0,
        };
        pins.defaults();
        pins
    }

    fn defaults(&mut self) {
        self.mux.fill(FUN_DRV.put(2));
        for &(pad, input, up) in self.layout.reset {
            self.mux[pad] |= FUN_IE.put(input as u32) | FUN_PU.put(up as u32);
        }
        for &pad in self.layout.pulled_down {
            self.mux[pad] |= FUN_PD.mask();
        }
        // The boot mode is sampled at power-up only.
        let straps = self.gpio[GPIO_STRAP_REG];
        self.gpio.reset();
        self.gpio[GPIO_STRAP_REG] = straps;
        (self.out, self.enable, self.status) = (0, 0, 0);
        self.signals = [false; SIGNALS];
        self.released = [false; SIGNALS];
        for &idle in self.layout.idle_high {
            self.signals[idle as usize] = true;
        }
        self.usb = true;
        (0..self.count).for_each(|pad| self.connect(pad));
    }

    /// Reset of the digital core. Held pads keep driving.
    pub fn reset(&mut self, sys: &mut Sys) {
        self.defaults();
        self.refresh(sys);
    }

    pub fn refresh(&mut self, sys: &mut Sys) {
        self.version += 1;
        for pad in 0..self.count {
            self.update(sys, pad);
        }
    }

    /// Without power nothing is driven, held or not.
    pub fn power_off(&mut self, sys: &mut Sys) {
        (self.hold, self.edges) = (0, Vec::new());
        for (pin, shown) in self.shown.iter_mut().enumerate() {
            if *shown != Pad::default() {
                *shown = Pad::default();
                sys.emit(Event::Pad {
                    pin: pin as u8,
                    pad: *shown,
                });
            }
        }
    }

    /// The digital core loses its power in deep sleep: pads float unless held.
    pub fn power_down(&mut self, sys: &mut Sys) {
        for pad in 0..self.count {
            if self.hold >> pad & 1 == 0 {
                self.mux[pad] = 0;
                let select = self.out_register(pad);
                self.gpio[select] = self.layout.plain;
                self.connect(pad);
            }
        }
        self.enable = 0;
        self.refresh(sys);
    }

    pub fn set_hold(&mut self, sys: &mut Sys, hold: u64) {
        self.hold = hold;
        self.refresh(sys);
    }

    pub fn set_usb(&mut self, sys: &mut Sys, on: bool) {
        self.usb = on;
        self.refresh(sys);
    }

    /// Whether the matrix or a fixed function leads this output signal to any pad.
    pub fn drives(&self, signal: u8) -> bool {
        self.drivers.contains(&Some(signal as usize))
    }

    /// The pads of an I2C master, if whole bytes may be handed over there: each line has one pad
    /// that nothing else in the chip listens to.
    pub fn passing_i2c(&self, sys: &Sys, scl: u8, sda: u8) -> Option<I2cWires> {
        let only = |signal: u8| {
            let mut pads = (0..self.count).filter(|&pad| self.drivers[pad] == Some(signal as usize));
            let (pad, None) = (pads.next()?, pads.next()) else {
                return None;
            };
            let select = self.gpio[self.out_register(pad)];
            let inverted = self.function(pad) == self.layout.matrix && self.layout.out_inverted.on(select);
            let heard =
                (0..=u8::MAX).any(|input| input != signal && self.in_pad(input) == Ok(pad) && self.input_enabled(pad));
            let free = !inverted && !heard && self.hold >> pad & 1 == 0 && self.interrupt_type(pad) == 0;
            (free && self.in_pad(signal) == Ok(pad)).then_some(pad as u8)
        };
        if sys.passing_i2c.is_empty() {
            return None;
        }
        let wires = I2cWires {
            scl: only(scl)?,
            sda: only(sda)?,
        };
        sys.passing_i2c.contains(&wires).then_some(wires)
    }

    /// The clock and data pads of a master, if rows of bits may be handed over there: each signal
    /// drives one pad and nothing inside the chip listens to it.
    pub fn passing(&self, sys: &Sys, clock: u8, data: u8, rising: bool) -> Option<BitWires> {
        let only = |signal: u8| {
            let mut pads = (0..self.count).filter(|&pad| self.drivers[pad] == Some(signal as usize));
            let (pad, None) = (pads.next()?, pads.next()) else {
                return None;
            };
            let select = self.gpio[self.out_register(pad)];
            let inverted = self.function(pad) == self.layout.matrix && self.layout.out_inverted.on(select);
            let heard =
                (0..=u8::MAX).any(|input| input != signal && self.in_pad(input) == Ok(pad) && self.input_enabled(pad));
            let free = !inverted && !heard && self.hold >> pad & 1 == 0;
            let quiet = self.interrupt_type(pad) == 0 && !GPIO_PIN0_PAD_DRIVER.on(self.settings(pad));
            (free && quiet && self.shown[pad].drive.is_some()).then_some(pad as u8)
        };
        // Nearly always there is nothing to look at.
        if sys.passing.is_empty() {
            return None;
        }
        let wires = BitWires {
            clock: only(clock)?,
            data: only(data)?,
            rising,
        };
        sys.passing.contains(&wires).then_some(wires)
    }

    pub fn pad(&self, pad: usize) -> Pad {
        self.shown.get(pad).copied().unwrap_or_default()
    }

    fn function(&self, pad: usize) -> u32 {
        MCU_SEL.get(self.mux[pad])
    }

    fn connect(&mut self, pad: usize) {
        self.version += 1;
        self.drivers[pad] = self.driver(pad);
    }

    /// The signal that drives a pad, if any.
    fn driver(&self, pad: usize) -> Option<usize> {
        let function = self.function(pad);
        if function == self.layout.matrix {
            let selected = self.layout.out_select.get(self.gpio[self.out_register(pad)]);
            return Some(selected.min(self.layout.plain) as usize);
        }
        let direct = self
            .layout
            .direct
            .iter()
            .find(|direct| (direct.0, direct.1) == (pad, function))?;
        direct.2.map(usize::from)
    }

    /// Level and enable of the output stage.
    fn output(&self, pad: usize) -> Option<bool> {
        let layout = self.layout;
        if pad >= layout.outputs {
            return None;
        }
        debug_assert_eq!(self.drivers[pad], self.driver(pad));
        let (signal, enabled) = (self.drivers[pad]?, self.enable >> pad & 1 != 0);
        let (mut level, mut enable) = match signal == layout.plain as usize {
            true => (self.out >> pad & 1 != 0, enabled),
            false => (self.signals[signal], !self.released[signal]),
        };
        if self.function(pad) == self.layout.matrix {
            let select = self.gpio[self.out_register(pad)];
            level ^= layout.out_inverted.on(select);
            if layout.enable_select.on(select) {
                enable = enabled;
            }
            enable ^= layout.enable_inverted.on(select);
        }
        let open_drain = GPIO_PIN0_PAD_DRIVER.on(self.settings(pad));
        (enable && !(open_drain && level)).then_some(level)
    }

    fn wanted(&self, pad: usize) -> Pad {
        let to = |high: bool| if high { self.supply } else { 0.0 };
        let pulled = |high| {
            Some(Volts {
                volts: to(high),
                ohms: PULL_OHMS,
            })
        };
        if let Some(usb) = self.layout.usb.filter(|usb| self.usb && usb.contains(&pad)) {
            // The pull-up on D+ tells the computer that a device is there.
            let pull = if pad == usb[1] { pulled(true) } else { None };
            return Pad { drive: None, pull };
        }
        let (mux, rtc) = (self.mux[pad], self.rtc[pad]);
        let pulls = rtc.map_or((FUN_PU.on(mux), FUN_PD.on(mux)), |rtc| rtc.pulls);
        let output = rtc.and_then(|rtc| rtc.taken).unwrap_or_else(|| self.output(pad));
        let ohms = DRIVER_VOLTS / DRIVER_AMPS[FUN_DRV.get(mux) as usize];
        let digital = output.map(|high| Volts { volts: to(high), ohms });
        // The resistance of a converter's output is not published.
        let converter = self.dac[pad].map(|volts| Volts { volts, ohms });
        Pad {
            drive: converter.or(digital),
            pull: match pulls {
                (false, false) => None,
                (true, false) => pulled(true),
                (false, true) => pulled(false),
                // With both the pad keeps its level.
                (true, true) => pulled(self.level(pad)),
            },
        }
    }

    /// Works out a pad again after something behind it changed.
    pub fn update(&mut self, sys: &mut Sys, pad: usize) {
        let before = self.shown[pad];
        let wanted = if self.hold >> pad & 1 != 0 {
            before
        } else {
            self.wanted(pad)
        };
        if wanted != before {
            self.shown[pad] = wanted;
            sys.emit(Event::Pad {
                pin: pad as u8,
                pad: wanted,
            });
            if sys.stop_on >> pad & 1 != 0 {
                (sys.stopped, sys.end) = (Some(pad as u8), true);
            }
        }
        let high = |volts: Volts| volts.volts > self.supply / 2.0;
        // Until the board says otherwise, a driven pad has the level it is driven to.
        let level = match (wanted.drive, wanted.pull) {
            (Some(drive), _) if before.drive != wanted.drive => high(drive),
            (Some(_), _) => self.level(pad),
            _ if self.wired >> pad & 1 != 0 => self.outside >> pad & 1 != 0,
            (None, Some(pull)) => high(pull),
            (None, None) => self.level(pad),
        };
        self.set_level(pad, level);
    }

    fn set_level(&mut self, pad: usize, high: bool) {
        if high != self.level(pad) {
            self.level ^= 1 << pad;
            self.inputs_changed = true;
            self.edges.push((pad, high));
        }
    }

    /// The voltage on a pad, from the board.
    pub fn set_volts(&mut self, pad: usize, volts: f64) {
        let part = volts / self.supply;
        let high = part >= HIGH_FROM || part > LOW_UP_TO && self.level(pad);
        self.wired |= 1 << pad;
        self.applied[pad] = volts;
        self.outside = self.outside & !(1 << pad) | (high as u64) << pad;
        self.set_level(pad, high);
    }

    /// The voltage on a pad, as the converter sees it: the board's, else what the level says.
    pub fn volts(&self, pad: usize) -> f64 {
        match self.wired >> pad & 1 != 0 {
            true => self.applied[pad],
            // A pad that nothing on the board holds has what its converter puts out.
            false => self.dac[pad].unwrap_or(if self.level(pad) { self.supply } else { 0.0 }),
        }
    }

    /// The level on a pad, whether anybody can read it or not.
    pub fn level(&self, pad: usize) -> bool {
        self.level >> pad & 1 != 0
    }

    fn input_enabled(&self, pad: usize) -> bool {
        FUN_IE.on(self.mux[pad])
    }

    // Signals

    /// A peripheral gives its output signal a level.
    pub fn set(&mut self, sys: &mut Sys, signal: u8, high: bool) {
        if std::mem::replace(&mut self.signals[signal as usize], high) != high {
            self.update_signal(sys, signal);
        }
    }

    /// A peripheral turns the output stage behind one of its signals off or on.
    pub fn release(&mut self, sys: &mut Sys, signal: u8, off: bool) {
        if std::mem::replace(&mut self.released[signal as usize], off) != off {
            self.version += 1;
            self.update_signal(sys, signal);
        }
    }

    fn update_signal(&mut self, sys: &mut Sys, signal: u8) {
        for pad in 0..self.count {
            if self.drivers[pad] == Some(signal as usize) {
                self.update(sys, pad);
            }
        }
    }

    fn in_register(&self, signal: u8) -> u32 {
        self.gpio[self.layout.inputs_at + 4 * signal as u32]
    }

    /// The pad an input signal listens to, or its constant level.
    pub fn in_pad(&self, signal: u8) -> Result<usize, bool> {
        let (register, layout) = (self.in_register(signal), self.layout);
        if !layout.in_matrix.on(register) {
            // Only its fixed pad can feed it then.
            let mut direct = layout.direct.iter();
            let own = direct.find(|direct| direct.3 == Some(signal) && self.function(direct.0) == direct.1);
            return own.map(|direct| direct.0).ok_or(true);
        }
        match layout.in_select.get(register) {
            one if one == layout.one => Err(true),
            pad if pad == layout.zero || pad as usize >= self.count => Err(false),
            pad => Ok(pad as usize),
        }
    }

    pub fn input(&self, signal: u8) -> bool {
        let level = match self.in_pad(signal) {
            Err(level) => level,
            Ok(pad) => self.input_enabled(pad) && self.level(pad),
        };
        let routed = self.layout.in_matrix.on(self.in_register(signal));
        level ^ (routed && self.layout.in_inverted.on(self.in_register(signal)))
    }

    // Fast GPIO of the processor

    /// Gives the eight output signals of the processor their levels.
    pub fn set_fast(&mut self, sys: &mut Sys, levels: u8) {
        for line in 0..8 {
            self.set(sys, CPU_GPIO_OUT0_IDX + line, levels >> line & 1 != 0);
        }
    }

    pub fn fast_inputs(&self) -> u8 {
        // A line that no pad feeds through the matrix reads as 0.
        (0..8).fold(0, |levels, line| {
            let signal = CPU_GPIO_IN0_IDX + line;
            let routed = self.layout.in_matrix.on(self.in_register(signal));
            levels | ((routed && self.input(signal)) as u8) << line
        })
    }

    // Interrupts of the pads

    /// Latched and enabled interrupts of output 0 (normal) or 1 (not maskable). On the ESP32 these
    /// two are the APP CPU's, and 2 and 3 the PRO CPU's.
    pub fn pending(&self, which: u32) -> u64 {
        (0..self.count)
            .filter(|&pad| {
                let enable = GPIO_PIN0_INT_ENA.get(self.settings(pad));
                self.status >> pad & 1 != 0 && enable >> which & 1 != 0
            })
            .fold(0, |pads, pad| pads | 1 << pad)
    }

    /// 1 rising, 2 falling, 3 both edges, 4 low, 5 high level.
    fn interrupt_type(&self, pad: usize) -> u32 {
        GPIO_PIN0_INT_TYPE.get(self.settings(pad))
    }

    /// A level interrupt is latched for as long as the level lasts.
    fn sense_levels(&mut self) {
        for pad in 0..self.count {
            let kind = self.interrupt_type(pad);
            if (4..=5).contains(&kind) && self.input_enabled(pad) && self.level(pad) == (kind == 5) {
                self.status |= 1 << pad;
            }
        }
    }

    pub fn edge_interrupt(&mut self, pad: usize, high: bool) {
        let hit = match self.interrupt_type(pad) {
            1 | 5 => high,
            2 | 4 => !high,
            3 => true,
            _ => false,
        };
        if hit && self.input_enabled(pad) {
            self.status |= 1 << pad;
        }
    }

    /// Whether a pad has the level that shall end a light sleep.
    pub fn wakes(&self) -> bool {
        (0..self.count).any(|pad| {
            let config = self.settings(pad);
            let kind = GPIO_PIN0_INT_TYPE.get(config);
            GPIO_PIN0_WAKEUP_ENABLE.on(config) && (4..=5).contains(&kind) && self.level(pad) == (kind == 5)
        })
    }

    // Registers

    fn inputs(&self) -> u64 {
        (0..self.count)
            .filter(|&pad| self.input_enabled(pad) && self.level(pad))
            .fold(0, |pads, pad| pads | 1 << pad)
    }

    /// Chips with more than 32 pads have a second word of each kind, all at the same places. On the
    /// others it is empty.
    pub fn read(&self, offset: u32) -> u32 {
        let high = |pads: u64| (pads >> 32) as u32;
        for (which, &(first, second)) in (0..).zip(self.layout.interrupts) {
            if offset == first {
                return self.pending(which) as u32;
            } else if offset == second {
                return high(self.pending(which));
            }
        }
        match offset {
            GPIO_IN_REG => self.inputs() as u32,
            esp32::GPIO_IN1_REG => high(self.inputs()),
            GPIO_OUT_REG => self.out as u32,
            esp32::GPIO_OUT1_REG => high(self.out),
            GPIO_ENABLE_REG => self.enable as u32,
            esp32::GPIO_ENABLE1_REG => high(self.enable),
            GPIO_STATUS_REG => self.status as u32,
            esp32::GPIO_STATUS1_REG => high(self.status),
            GPIO_OUT_W1TS_REG | GPIO_OUT_W1TC_REG | GPIO_ENABLE_W1TS_REG | GPIO_ENABLE_W1TC_REG
            | GPIO_STATUS_W1TS_REG | GPIO_STATUS_W1TC_REG => 0,
            _ => self.gpio[offset],
        }
    }

    pub fn write(&mut self, sys: &mut Sys, offset: u32, value: u32) {
        const LOW: u64 = u32::MAX as u64;
        let all = (1u64 << self.count) - 1;
        // The value for the first word and for the second one.
        let (first, second) = (value as u64, (value as u64) << 32 & all);
        let (out, enable) = (self.out, self.enable);
        match offset {
            GPIO_OUT_REG => self.drive(sys, out & !LOW | first, enable),
            GPIO_OUT_W1TS_REG => self.drive(sys, out | first, enable),
            GPIO_OUT_W1TC_REG => self.drive(sys, out & !first, enable),
            esp32::GPIO_OUT1_REG => self.drive(sys, out & LOW | second, enable),
            esp32::GPIO_OUT1_W1TS_REG => self.drive(sys, out | second, enable),
            esp32::GPIO_OUT1_W1TC_REG => self.drive(sys, out & !second, enable),
            GPIO_ENABLE_REG => self.drive(sys, out, enable & !LOW | first),
            GPIO_ENABLE_W1TS_REG => self.drive(sys, out, enable | first),
            GPIO_ENABLE_W1TC_REG => self.drive(sys, out, enable & !first),
            esp32::GPIO_ENABLE1_REG => self.drive(sys, out, enable & LOW | second),
            esp32::GPIO_ENABLE1_W1TS_REG => self.drive(sys, out, enable | second),
            esp32::GPIO_ENABLE1_W1TC_REG => self.drive(sys, out, enable & !second),
            GPIO_STATUS_REG => self.status = self.status & !LOW | first & all,
            GPIO_STATUS_W1TS_REG => self.status |= first & all,
            GPIO_STATUS_W1TC_REG => self.acknowledge(first),
            esp32::GPIO_STATUS1_REG => self.status = self.status & LOW | second,
            esp32::GPIO_STATUS1_W1TS_REG => self.status |= second,
            esp32::GPIO_STATUS1_W1TC_REG => self.acknowledge(second),
            GPIO_STRAP_REG => {}
            _ => self.set_up(sys, offset, value),
        }
    }

    fn acknowledge(&mut self, pads: u64) {
        self.status &= !pads;
        self.sense_levels();
    }

    /// Registers of single pads and signals.
    fn set_up(&mut self, sys: &mut Sys, offset: u32, value: u32) {
        self.version += 1;
        let pad_of = |first: u32| {
            let pad = offset.checked_sub(first)? as usize / 4;
            (pad < self.count).then_some(pad)
        };
        let (settings, output) = (pad_of(self.layout.pads_at), pad_of(self.layout.outputs_at));
        if (self.layout.inputs_at..self.layout.outputs_at).contains(&offset) {
            self.gpio[offset] = value & 0xff;
            self.inputs_changed = true;
            return;
        }
        self.gpio.store(offset, value);
        if settings.is_some() {
            self.sense_levels();
        }
        if let Some(pad) = settings.or(output) {
            self.connect(pad);
            self.update(sys, pad);
        }
    }

    /// New levels and output enables.
    fn drive(&mut self, sys: &mut Sys, out: u64, enable: u64) {
        self.version += (enable != self.enable) as u32;
        let mut changed = self.out ^ out | self.enable ^ enable;
        (self.out, self.enable) = (out, enable);
        changed &= (1 << self.count) - 1;
        while changed != 0 {
            self.update(sys, changed.trailing_zeros() as usize);
            changed &= changed - 1;
        }
    }

    pub fn read_mux(&self, offset: u32) -> u32 {
        let pad = offset.checked_sub(4).map(|offset| offset as usize / 4);
        pad.and_then(|pad| self.mux.get(pad)).copied().unwrap_or(0)
    }

    pub fn write_mux(&mut self, sys: &mut Sys, offset: u32, value: u32) {
        let pad = offset.checked_sub(4).map(|offset| offset as usize / 4);
        if let Some(pad) = pad.filter(|&pad| pad < self.count) {
            self.mux[pad] = value;
            self.inputs_changed = true;
            self.connect(pad);
            self.update(sys, pad);
            self.sense_levels();
        }
    }

    /// GPIO_PINn: interrupt, open drain.
    fn settings(&self, pad: usize) -> u32 {
        self.gpio[self.layout.pads_at + 4 * pad as u32]
    }

    fn out_register(&self, pad: usize) -> u32 {
        self.layout.outputs_at + 4 * pad as u32
    }
}
