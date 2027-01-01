//! The whole chip: core and registers on one time line, reset, sleep, the supply, and what a
//! board sees of it.

use crate::core::{Core, Did, I, WORDS};
use crate::io::{vector, Io};
use crate::port::{self, PINS, RESET_PIN};
use silicon::chip::{Chip, Finding, Measured, Pad, Run, RunStop, Severity, Stamped, Supply};
use silicon::elf::Image;
use silicon::time::{Ps, MS, NEVER, SEC};

/// The crystal of the Uno.
const HZ: u64 = 16_000_000;
/// The brown-out detector as the Uno's fuses set it: 2.7 V typical with 80 mV of hysteresis,
/// DS tables 28-4 and 28-5.
const BROWNOUT: f64 = 2.7;
const HYSTERESIS: f64 = 0.08;
/// Below this nothing of the chip is alive; the power-on reset of DS 10.3.
const POWER_ON: f64 = 1.4;
/// What the speed grade asks for at 16 MHz, DS figure 28-1.
const FULL_SPEED: f64 = 4.5;
/// From a reset to the first instruction with the Uno's fuses: the 65 ms of the start-up
/// delay, DS table 8-6.
const START_TIME: Ps = 65 * MS;
/// Cycles to leave power-down or power-save (16 K cycles of the crystal) and standby, and those
/// that any wake-up adds to the interrupt: DS 9.5, 9.7 and 6.7.1.
const FROM_DOWN: u64 = 16384;
const FROM_STANDBY: u64 = 6;
const WAKE: u64 = 4;
/// Supply current in amperes at 16 MHz and 5 V, typical values of DS 28.3. For power-down that
/// table has only upper limits (40 uA, with the watchdog 44 uA at 3 V); these typical values are
/// from memory of the industrial version and not checked.
const ACTIVE_AMPS: f64 = 9.2e-3;
const IDLE_AMPS: f64 = 1.9e-3;
const DOWN_AMPS: f64 = 0.1e-6;
const WATCHDOG_AMPS: f64 = 4.2e-6;

/// Sleep modes, SM of SMCR: DS table 9-2.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idle,
    Noise,
    Down,
    Standby,
}

#[derive(Clone, Copy)]
enum Cause {
    Power,
    Pin,
    Brownout,
    Watchdog,
}

pub struct Atmega328p {
    core: Core,
    io: Io,
    time: Ps,
    powered: bool,
    /// The reset input, by the board's button or by the level of the pin.
    held: bool,
    pin_low: bool,
    browned: bool,
    /// Held by the brown-out detector since power-on.
    rising: bool,
    /// In sleep: the mode and the cycle since which.
    asleep: Option<(Mode, u64)>,
    /// The flash is empty.
    no_code: bool,
    /// What MCUSR shows after the reset to come.
    mcusr: u8,
    charge: f64,
    metered: Ps,
    asked: Ps,
}

impl Default for Atmega328p {
    fn default() -> Atmega328p {
        Atmega328p::new()
    }
}

impl Atmega328p {
    /// A bare chip at 5 V with empty flash.
    pub fn new() -> Atmega328p {
        let mut chip = Atmega328p {
            core: Core::new(),
            io: Io::new(HZ),
            time: 0,
            powered: true,
            held: false,
            pin_low: false,
            browned: false,
            rising: false,
            asleep: None,
            no_code: true,
            mcusr: 0,
            charge: 0.0,
            metered: 0,
            asked: 0,
        };
        chip.begin(Cause::Power);
        chip
    }

    /// A byte of the data space as the program would read it, without side effects in RAM.
    pub fn data(&self, address: u16) -> u8 {
        match address {
            0..0x20 => self.core.r[address as usize],
            0x100.. => *self.io.ram.get(address as usize - 0x100).unwrap_or(&0),
            _ => self.io.regs[address as usize],
        }
    }

    pub fn eeprom(&self) -> &[u8] {
        &self.io.eeprom.bytes
    }

    /// Cycles of the crystal so far.
    pub fn cycles(&self) -> u64 {
        self.core.cycles
    }

    fn in_reset(&self) -> bool {
        self.held || self.pin_low || self.browned
    }

    fn runs(&self) -> bool {
        self.powered && !self.in_reset()
    }

    /// Starts from a reset: DS 10.
    fn begin(&mut self, cause: Cause) {
        self.meter();
        let old = self.mcusr | self.io.regs[0x54];
        self.mcusr = match cause {
            Cause::Power => 1,
            Cause::Pin => old | 2,
            Cause::Brownout => old | 4,
            Cause::Watchdog => old | 8,
        };
        let now = self.time.max(self.io.time());
        self.asleep = None;
        self.io.off = false;
        self.io.cycle = self.io.clock.next(now);
        self.io.restart(self.mcusr);
        self.mcusr = 0;
        self.core.pc = 0;
        self.core.sreg = 0;
        self.core.sp = 0x8ff;
        self.core.shadow = false;
        self.core.cycles = self.core.cycles.max(self.io.clock.next(now + START_TIME));
        // The watchdog counts from the end of the delay.
        self.io.watchdog.pet(now + START_TIME);
    }

    /// Everything off: the pads float until the chip starts again.
    fn quiet(&mut self) {
        self.meter();
        self.mcusr |= self.io.regs[0x54];
        self.asleep = None;
        self.io.off = true;
        self.io.cycle = self.io.clock.next(self.time);
        self.io.restart(0);
    }

    /// Charge since the last call, in the state the chip was in.
    fn meter(&mut self) {
        let span = self.time.saturating_sub(self.metered);
        self.metered = self.metered.max(self.time);
        let amps = if !self.powered {
            0.0
        } else if self.in_reset() {
            IDLE_AMPS
        } else {
            match self.asleep {
                None => ACTIVE_AMPS,
                Some((Mode::Idle | Mode::Noise, _)) => IDLE_AMPS,
                Some(_) if self.io.watchdog.runs() => WATCHDOG_AMPS,
                Some(_) => DOWN_AMPS,
            }
        };
        self.charge += amps * span as f64 / SEC as f64;
    }

    fn sleep(&mut self) {
        let control = self.io.regs[0x53];
        if control & 1 == 0 {
            return;
        }
        let mode = match control >> 1 & 7 {
            0 => Mode::Idle,
            1 => Mode::Noise,
            2 | 3 => Mode::Down,
            _ => Mode::Standby,
        };
        self.time = self.time.max(self.io.clock.time(self.core.cycles));
        self.meter();
        self.io.cycle = self.core.cycles;
        self.io.timers_to(self.core.cycles);
        if mode != Mode::Idle {
            self.io.frozen = true;
            self.io.quiet_adc = mode == Mode::Noise;
            if mode == Mode::Noise {
                self.io.adc.start(self.core.cycles);
            }
        }
        self.asleep = Some((mode, self.core.cycles));
        if self.core.sreg & I == 0 {
            self.io.note(
                "sleep-for-good",
                0,
                "the processor sleeps with interrupts off: only a reset wakes it (DS 9.1)".into(),
            );
        }
    }

    /// Wakes the processor if a source asks that can in this mode: DS table 9-1.
    fn wake_up(&mut self) {
        let Some((mode, since)) = self.asleep else { return };
        if self.core.sreg & I == 0 {
            return;
        }
        let pins = 0x1f << vector::INT0 | 1 << vector::WDT;
        let mut can = match mode {
            Mode::Idle => !0,
            Mode::Noise => pins | 1 << vector::ADC | 1 << vector::EEPROM | 1 << vector::TWI,
            Mode::Down | Mode::Standby => pins,
        };
        if mode != Mode::Idle {
            // INT0 and INT1 wake by their level only: DS 12.
            for n in 0..2 {
                if self.io.regs[0x69] >> (2 * n) & 3 != 0 {
                    can &= !(1 << (vector::INT0 + n));
                }
            }
        }
        if self.io.pending() & can == 0 {
            return;
        }
        self.time = self.time.max(self.io.clock.time(self.core.cycles));
        self.meter();
        self.core.cycles += WAKE
            + match mode {
                Mode::Down => FROM_DOWN,
                Mode::Standby => FROM_STANDBY,
                _ => 0,
            };
        if mode != Mode::Idle {
            self.io.slept(self.core.cycles - since);
        }
        self.asleep = None;
    }

    /// Runs instructions up to the cycle `stop`, or until something changes what comes next.
    fn work(&mut self, stop: u64) {
        self.io.changed = false;
        let mut pending = self.io.pending();
        self.io.dirty = false;
        while self.core.cycles < stop && !self.io.changed {
            if self.io.dirty {
                pending = self.io.pending();
                self.io.dirty = false;
            }
            if pending != 0 && self.core.sreg & I != 0 && !self.core.shadow {
                let number = pending.trailing_zeros() as u8;
                self.io.cycle = self.core.cycles;
                self.io.served(number);
                self.core.interrupt(&mut self.io, 2 * (number as u16 - 1));
                continue;
            }
            self.io.pc = 2 * self.core.pc as u32;
            let did = self.core.step(&mut self.io);
            self.core.cycles += std::mem::take(&mut self.io.stall);
            match did {
                Did::Ran => {}
                Did::Sleep => {
                    self.sleep();
                    if self.asleep.is_some() {
                        return;
                    }
                }
                Did::Watchdog => {
                    self.io.cycle = self.core.cycles;
                    let now = self.io.time();
                    self.io.watchdog.pet(now);
                    self.io.changed = true;
                }
                Did::Store => self.io.note(
                    "spm",
                    0,
                    "SPM, writing the flash by the program, is not modelled (DS 25)".into(),
                ),
                Did::Break => {}
                Did::Unknown => {
                    let pc = self.io.pc;
                    self.io.find(
                        Severity::Error,
                        "bad-instruction",
                        pc,
                        format!("no instruction of the ATmega328P at {pc:#06x}"),
                    );
                }
            }
        }
    }

    /// Something changed from outside.
    fn react(&mut self) {
        if self.runs() && self.asleep.is_some() {
            // Its clock has run on to the time of the change.
            self.core.cycles = self.core.cycles.max(self.io.cycle);
            self.wake_up();
        }
    }

    fn meet(&mut self, t: Ps) {
        if t > self.time {
            // What is due on the way happens first.
            self.advance(t, false);
            self.time = self.time.max(t);
        }
        self.io.cycle = self.io.clock.next(self.time);
    }

    /// Runs to `until`, or to a watched pad if `stops`.
    fn advance(&mut self, until: Ps, stops: bool) -> RunStop {
        if !self.runs() || until <= self.time {
            self.time = self.time.max(until);
            self.meter();
            return if self.powered { RunStop::Until } else { RunStop::Waiting };
        }
        let end = self.io.clock.next(until);
        loop {
            if stops {
                if let Some((pin, t)) = self.io.stop_hit.take() {
                    self.time = self.time.max(t.min(until));
                    self.meter();
                    return RunStop::Pad(pin);
                }
            }
            let due = self.io.next();
            if due <= self.core.cycles.min(end) {
                self.io.fire(due);
                if std::mem::take(&mut self.io.bite) {
                    self.time = self.time.max(self.io.time().min(until));
                    self.begin(Cause::Watchdog);
                } else {
                    self.wake_up();
                }
                continue;
            }
            self.wake_up();
            if self.core.cycles >= end {
                break;
            }
            if self.asleep.is_some() || self.no_code {
                self.core.cycles = due.min(end);
                continue;
            }
            self.work(due.min(end));
        }
        self.time = until;
        self.meter();
        RunStop::Until
    }

    /// Puts a program into the flash and the EEPROM; nothing is changed if it does not fit.
    fn put_program(&mut self, image: &Image, all: bool) -> Result<(), String> {
        /// Where avr-gcc puts the EEPROM and the fuses.
        const EEPROM: u32 = 0x81_0000;
        const FUSES: u32 = 0x82_0000;
        const FLASH: u32 = 2 * WORDS as u32;
        /// One page of flash, DS table 27-9.
        const PAGE: u32 = 128;
        let (mut flash, mut eeprom) = (Vec::new(), Vec::new());
        for segment in image.segments.iter().filter(|segment| !segment.bytes.is_empty()) {
            let end = segment.load as u64 + segment.bytes.len() as u64;
            if end <= FLASH as u64 {
                flash.push(segment);
            } else if segment.load >= EEPROM && end <= (EEPROM + 1024) as u64 {
                eeprom.push(segment);
            } else if segment.load < FUSES {
                return Err(format!(
                    "the program has bytes for {:#x} to {end:#x}, beyond the 32 KiB of flash of the ATmega328P",
                    segment.load
                ));
            }
        }
        if flash.is_empty() {
            return Err("the program has nothing for the flash".into());
        }
        if all {
            self.core.flash.fill(0xffff);
        }
        let mut bytes: Vec<u8> = self.core.flash.iter().flat_map(|word| word.to_le_bytes()).collect();
        for segment in &flash {
            let from = (segment.load / PAGE * PAGE) as usize;
            let to = (segment.load as usize + segment.bytes.len()).next_multiple_of(PAGE as usize);
            bytes[from..to].fill(0xff);
        }
        for segment in &flash {
            let at = segment.load as usize;
            bytes[at..at + segment.bytes.len()].copy_from_slice(&segment.bytes);
        }
        self.core.flash = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|word| u16::from_le_bytes(*word))
            .collect();
        for segment in eeprom {
            let at = (segment.load - EEPROM) as usize;
            self.io.eeprom.bytes[at..at + segment.bytes.len()].copy_from_slice(&segment.bytes);
        }
        self.no_code = self.core.flash[0] == 0xffff;
        Ok(())
    }
}

impl Chip for Atmega328p {
    fn run(&mut self, until: Ps) -> Run {
        let stop = self.advance(until, true);
        Run { at: self.time, stop }
    }

    fn wake(&self) -> Ps {
        if !self.runs() {
            return NEVER;
        }
        if self.asleep.is_none() && !self.no_code {
            return self.io.clock.time(self.core.cycles).max(self.time);
        }
        match self.io.next() {
            u64::MAX => NEVER,
            due => self.io.clock.time(due).max(self.time),
        }
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.io.stop_pins = pins;
        true
    }

    fn pad(&self, pin: u8) -> Pad {
        self.io.port.pads.get(pin as usize).copied().unwrap_or_default()
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if port::name(pin).is_none() {
            return;
        }
        self.meet(t);
        self.io.set_volts(pin, volts);
        if pin == RESET_PIN && self.powered {
            let low = !self.io.port.high(RESET_PIN);
            if low != self.pin_low {
                self.pulled(low, self.held);
            }
        }
        self.react();
    }

    fn pad_count(&self) -> usize {
        PINS
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        port::name(pin)
    }

    /// VCC and AVCC are one net on every board: DS 1.1.1 and 1.1.7.
    fn supply(&self, index: u8) -> Option<Supply> {
        (index == 0).then_some(Supply { min: 1.8, max: 5.5 })
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        if index != 0 {
            return;
        }
        self.meet(t);
        self.meter();
        self.io.volts = volts.max(0.0);
        let limit = if self.browned || !self.powered {
            BROWNOUT + HYSTERESIS / 2.0
        } else {
            BROWNOUT - HYSTERESIS / 2.0
        };
        if volts < POWER_ON {
            if self.powered {
                self.quiet();
                self.powered = false;
                self.browned = false;
                self.io.ram.fill(0);
                self.mcusr = 0;
            }
        } else if volts < limit {
            let was = self.powered;
            self.powered = true;
            if !self.browned {
                self.quiet();
                (self.browned, self.rising) = (true, !was);
            }
        } else {
            let (was, browned) = (self.powered, self.browned);
            (self.powered, self.browned) = (true, false);
            if (!was || browned) && !self.in_reset() {
                let cause = if !was || browned && self.rising {
                    Cause::Power
                } else {
                    Cause::Brownout
                };
                self.begin(cause);
            }
            if volts < FULL_SPEED {
                let mut finding = Finding::new(
                    self.time,
                    Severity::Warning,
                    "supply-too-low-for-clock",
                    format!("16 MHz asks for {FULL_SPEED} V; the supply is {volts:.2} V (DS 28.4)"),
                );
                finding.measured = Some(Measured {
                    value: volts,
                    limit: FULL_SPEED,
                    unit: "V",
                    across: None,
                    source: "DS40002061B 29.3, speed grades".into(),
                });
                self.io.once("supply-too-low-for-clock", finding);
            }
        }
        self.io.refresh_all();
    }

    fn current(&mut self, index: u8) -> f64 {
        if index != 0 {
            return 0.0;
        }
        self.meter();
        let span = self.time.saturating_sub(self.asked) as f64 / SEC as f64;
        self.asked = self.time;
        let charge = std::mem::take(&mut self.charge);
        if span > 0.0 {
            charge / span
        } else {
            0.0
        }
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.set_supply(t, 0, if on { 5.0 } else { 0.0 });
    }

    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        if asserted != self.held {
            self.pulled(self.pin_low, asserted);
        }
    }

    fn load(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, true)?;
        if self.runs() {
            self.begin(Cause::Power);
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, false)?;
        self.io.ram.fill(0);
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.io.out)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.io.findings)
    }
}

impl Atmega328p {
    /// One of the two ways to hold the reset input changed.
    fn pulled(&mut self, pin_low: bool, held: bool) {
        self.meter();
        let was = self.pin_low || self.held;
        let is = pin_low || held;
        if is && !was && self.powered && !self.browned {
            self.quiet();
        }
        (self.pin_low, self.held) = (pin_low, held);
        if was && !is && self.runs() {
            self.begin(Cause::Pin);
        }
    }
}
