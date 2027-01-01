//! The whole chip: core and bus on one time line, resets, sleep modes, supplies, and what a
//! board sees of it.

use crate::base::{Drive, Mem, Pull, ResetCause};
use crate::bus::{cd, Ask, Bus, Port};
use crate::gpio::BOOT0;
use crate::part::Part;
use arm::{number, Config, Cpu};
use silicon::chip::{
    BitRow, BitWires, Chip, Event, Finding, Halt, Pad, Run, RunStop, Severity, Source, Stamped, Supply,
};
use silicon::core::{Bus as _, Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, MS, NEVER, SEC, US};

pub const VDD: usize = 0;
pub const VBAT: usize = 2;

/// Volts across an output that carries its rated current: DS5319 table 36, DS8626 table 49.
const OUTPUT_DROP: f64 = 0.4;
/// Typical pull resistor: DS5319 table 35, DS8626 table 48.
const PULL_OHMS: f64 = 40e3;
/// Typical hysteresis of an input, in volts: DS5319 table 35.
const HYSTERESIS: f64 = 0.2;

pub struct Stm32 {
    mem: Mem,
    bus: Bus,
    pub(crate) cpu: Cpu,
    pub(crate) time: Ps,
    image: Image,
    powered: bool,
    nrst_low: bool,
    standby: bool,
    /// The core sleeps, or it is locked up.
    waiting: bool,
    locked: bool,
    /// The boot pins chose the factory's boot program, whose code is not here.
    no_code: bool,
    /// With a debugger: do one instruction, and why the core stands still.
    pub(crate) debugged: bool,
    pub(crate) single: bool,
    halted: Option<Halt>,
    /// Cycles at work, and both kinds when the current was last worked out.
    busy: u64,
    mark: (u64, u64),
    names: Vec<Option<&'static str>>,
}

impl Stm32 {
    /// A bare chip at 3.3 V with the crystals of its usual boards: 8 MHz for the F1, 25 MHz for
    /// the F4, and 32.768 kHz.
    pub fn new(part: &'static Part) -> Stm32 {
        let (mem, banks) = Bus::memory(part);
        let bus = Bus::new(part, banks);
        let core = if part.f4() {
            Config::cortex_m4f()
        } else {
            Config::cortex_m3()
        };
        let mut names = vec![None; 128];
        for port in (0..8).filter(|port| bus.gpio_present(*port)) {
            for bit in 0..if port == 7 { 2 } else { 16 } {
                let name = format!("P{}{bit}", (b'A' + port as u8) as char);
                names[port * 16 + bit] = Some(&*Box::leak(name.into_boxed_str()));
            }
        }
        names[BOOT0 as usize] = Some("BOOT0");
        let mut chip = Stm32 {
            mem,
            bus,
            cpu: Cpu::new(Config {
                interrupts: part.irqs,
                ..core
            }),
            time: 0,
            image: Image::default(),
            powered: true,
            nrst_low: false,
            standby: false,
            waiting: false,
            locked: false,
            no_code: false,
            debugged: false,
            single: false,
            halted: None,
            busy: 0,
            mark: (0, 0),
            names,
        };
        chip.power_on();
        chip
    }

    /// The board fits or removes a crystal: 0 is the main one, 1 the one for the clock.
    pub fn set_crystal(&mut self, index: u8, hz: Option<u32>) {
        self.bus.crystal(index, hz);
        self.settle();
    }

    /// Temperature of the chip in degrees Celsius, for its own sensor.
    pub fn set_temperature(&mut self, celsius: f64) {
        self.bus.temp = celsius as f32;
    }

    /// Memory and registers as the program would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        self.mem.read(address, size).or_else(|| self.bus.io_read(address, size))
    }

    /// Writes as the program would, and flash like memory.
    pub(crate) fn write(&mut self, address: u32, size: u32, value: u32) -> bool {
        let flash = match address >> 20 {
            0x080 => Some(address & 0xF_FFFF),
            _ => None,
        };
        if let Some(offset) = flash.filter(|offset| offset + size <= self.bus.part.flash) {
            self.mem
                .poke(self.bus.banks.flash, offset, &value.to_le_bytes()[..size as usize]);
            return true;
        }
        let done = Port {
            bus: &mut self.bus,
            mem: &mut self.mem,
        }
        .write(address, size, value)
        .is_ok();
        self.settle();
        done
    }

    pub(crate) fn runs(&self) -> bool {
        self.powered && !self.nrst_low && !self.waiting && !self.locked && !self.no_code && self.bus.stopped.is_none()
    }

    /// Puts a program into the flash and the option bytes. With `erase` the pages or sectors of
    /// the flash that it touches are erased first, as a flasher does. Nothing is changed if any
    /// of it does not fit.
    fn put_program(&mut self, image: &Image, erase: bool) -> Result<(), String> {
        let part = self.bus.part;
        let (mut flash, mut options) = (Vec::new(), Vec::new());
        for segment in image.segments.iter().filter(|segment| !segment.bytes.is_empty()) {
            let end = segment.load as u64 + segment.bytes.len() as u64;
            let within = |base: u32, len: u32| segment.load >= base && end <= base as u64 + len as u64;
            // A program linked for address 0 lands in the flash as well.
            if within(0x0800_0000, part.flash) || within(0, part.flash) {
                flash.push(segment);
            } else if (0x0800_0000..0x0810_0000).contains(&segment.load) {
                return Err(format!(
                    "the program ends at {end:#x}, beyond the {} KiB of flash of the {}",
                    part.flash / 1024,
                    part.name
                ));
            } else if within(0x1FFF_C000, 16) && part.f4() || within(0x1FFF_F800, 16) && !part.f4() {
                options.push(segment);
            } else if !(within(0x2000_0000, part.sram) || within(0x1000_0000, part.ccm)) {
                return Err(format!(
                    "the program has bytes for {:#010x}, which is neither flash nor RAM of the {}",
                    segment.load, part.name
                ));
            }
        }
        if flash.is_empty() {
            return Err("the program has nothing for the flash".into());
        }
        if erase {
            for segment in &flash {
                let at = segment.load & 0x07FF_FFFF;
                let last = at + segment.bytes.len() as u32 - 1;
                let (from, _) = erase_unit(part, at);
                let (to, size) = erase_unit(part, last);
                let length = (to + size).min(part.flash) - from;
                self.mem.poke(self.bus.banks.flash, from, &vec![0xFF; length as usize]);
            }
        }
        for segment in flash {
            self.mem
                .poke(self.bus.banks.flash, segment.load & 0x07FF_FFFF, &segment.bytes);
        }
        for segment in options {
            self.mem.poke(self.bus.banks.option, segment.load & 15, &segment.bytes);
        }
        self.image = image.clone();
        self.bus.forget();
        Ok(())
    }

    fn power_on(&mut self) {
        let sram = self.bus.banks.sram;
        self.mem.fill(sram, 0, self.mem.len(sram), 0);
        self.reset(ResetCause::PowerOn);
    }

    /// System reset. Every cause also pulses NRST.
    fn reset(&mut self, cause: ResetCause) {
        let power = cause == ResetCause::PowerOn;
        let woke = std::mem::take(&mut self.standby);
        self.bus.asks.clear();
        // The backup domain outlives VDD on a battery.
        self.bus.system_reset(power, self.bus.volts[VBAT] < 1.6);
        self.bus.rcc_reset_flags(cause);
        if woke {
            self.bus.pwr_woke();
        }
        self.bus.option_load(&self.mem);
        if self.bus.option_user().0 {
            self.bus.iwdg_start();
        }
        // BOOT0 and BOOT1 choose what appears at address 0.
        let boot1 = self.bus.gpio.level(18);
        let what = match (self.bus.gpio.boot0, boot1) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 3,
        };
        self.bus.map_zero(&mut self.mem, what);
        self.no_code = what == 1 || self.mem.read(4, 4) == Some(!0);
        (self.waiting, self.locked) = (false, false);
        if what == 1 {
            self.bus.find(Severity::Warning, "boot-mode", 0, "RM0008 3.4 / RM0090 2.4: boot configuration", |_| {
                "BOOT0 is high and BOOT1 low, so the chip starts its factory boot program instead of yours; this model has no copy of it".into()
            });
        } else if !self.no_code {
            self.cpu.reset(
                &mut Port {
                    bus: &mut self.bus,
                    mem: &mut self.mem,
                },
                0,
            );
        }
        // Reset temporisation: DS5319 table 12, DS8626 table 19.
        let hold = if power { 5 * MS / 2 } else { 20 * US };
        self.cpu
            .skip_to(self.bus.now + (self.bus.clk.hz() as u128 * hold as u128 / SEC as u128) as u64);
    }

    /// Supplies or NRST changed.
    fn supplies(&mut self) {
        // Typical power-down threshold: DS5319 table 12, DS8626 table 19.
        let enough = self.bus.volts[VDD] >= if self.bus.part.f4() { 1.68 } else { 1.88 };
        if self.powered && !enough {
            self.powered = false;
            self.quiet();
        } else if !self.powered && enough {
            self.powered = true;
            if !self.nrst_low {
                self.come_back();
                self.power_on();
            }
        }
        self.bus.pvd();
        self.bus.clock_check();
    }
    /// Everything off: pads float until the next reset.
    fn quiet(&mut self) {
        self.bus.system_reset(false, false);
        self.bus.stopped = Some(self.time);
    }
    /// Lets the clocks go on.
    fn come_back(&mut self) {
        if self.bus.stopped.take().is_some() {
            let hz = self.bus.rcc.hsi_hz as u64;
            let now = self.bus.clk.ps(self.bus.now);
            self.bus.clk.retune(0, self.time.min(now));
            self.bus.clk.retune(hz, self.time);
        }
    }

    fn step_core(&mut self) {
        let pc = self.cpu.pc;
        let before = self.cpu.cycles;
        self.bus.pc = pc;
        self.bus.now = self.bus.now.max(before);
        let stop = self.cpu.step(&mut Port {
            bus: &mut self.bus,
            mem: &mut self.mem,
        });
        self.busy += self.cpu.cycles - before;
        self.waiting = stop == Stop::Waiting;
        if self.debugged {
            self.halted = match stop {
                Stop::Breakpoint { .. } => Some(Halt::Breakpoint),
                Stop::Fault { .. } => Some(Halt::Fault),
                _ if self.single => Some(Halt::Breakpoint),
                _ => None,
            };
            self.bus.end |= self.halted.is_some();
        }
        match stop {
            Stop::Fault { pc, cause, value, bus } => self.fault(pc, cause, value, bus.is_some()),
            Stop::Lockup { pc } => {
                self.locked = true;
                let place = self.place(pc);
                self.bus.find(Severity::Error, "lockup", 0, "ARMv7-M ARM B1.5.15", |_| {
                    format!("the core is locked up after a fault inside its fault handler, at {place}")
                });
            }
            _ => {}
        }
        if self.cpu.reset_requested {
            self.bus.ask(Ask::Reset(ResetCause::Software));
        }
    }

    /// Follows up on what the core or an event did.
    fn settle(&mut self) {
        for ask in std::mem::take(&mut self.bus.asks) {
            match ask {
                Ask::Reset(cause) => {
                    self.reset(cause);
                    break;
                }
                Ask::Nmi => {}
                Ask::Remap(what) => self.bus.map_zero(&mut self.mem, what),
            }
        }
        if self.bus.css_pending() && self.cpu.ipsr != number::NMI {
            self.cpu.pend(number::NMI);
            self.waiting = false;
        }
        if std::mem::take(&mut self.bus.event) {
            self.cpu.event = true;
            self.waiting = false;
        }
        if self.bus.irq_changed {
            self.waiting = false;
        }
        self.bus.end = false;
    }

    /// One slice or one batch of events. `true` when `until` is reached.
    fn step(&mut self, until: Ps) -> bool {
        if self.bus.stopped.is_some() {
            return self.stop_step(until);
        }
        let c = self.cpu.cycles;
        let due = self.bus.cd.next().min(self.bus.td_cycle());
        let end = self.bus.clk.cycles_ceil(until);
        // An instruction may reach beyond the end; what happens there may still change.
        if due <= c.min(end) {
            self.bus.fire(&mut self.mem, c.min(end));
            self.settle();
            return false;
        }
        if c >= end {
            return true;
        }
        if self.waiting || self.locked || self.no_code {
            if self.waiting && self.cpu.sleeps_deeply() {
                self.deep_sleep();
                return false;
            }
            let tick = self.cpu.wake().filter(|_| self.waiting).unwrap_or(NEVER);
            self.cpu.skip_to(due.min(end).min(tick));
            self.waiting &= tick > self.cpu.cycles;
            return false;
        }
        if self.bus.flash.busy() && (self.cpu.pc >> 27 == 1 || self.cpu.pc < 0x0800_0000) {
            // The next instruction waits for the flash.
            self.cpu.skip_to(self.bus.cd.get(cd::FLASH).min(due).min(end));
            return false;
        }
        let stop = due.min(end);
        self.bus.limit = stop;
        self.bus.end = false;
        while self.cpu.cycles < stop && !self.bus.end && !self.waiting && !self.locked {
            self.step_core();
        }
        self.bus.limit = 0;
        self.bus.now = self.bus.now.max(self.cpu.cycles.min(stop));
        self.settle();
        false
    }

    // ---- stop and standby --------------------------------------------------

    fn deep_sleep(&mut self) {
        let t = self.bus.ps().max(self.bus.clk.ps(self.cpu.cycles));
        let (_, no_stop, no_standby) = self.bus.option_user();
        let standby = self.bus.pwr_standby();
        if if standby { no_standby } else { no_stop } {
            self.reset(ResetCause::Software);
            return;
        }
        if standby {
            self.standby = true;
            self.quiet();
        }
        self.bus.now = self.cpu.cycles;
        self.bus.clk.retune(0, t);
        self.bus.stopped = Some(t);
    }
    fn stop_step(&mut self, until: Ps) -> bool {
        let next = self.bus.td.next();
        let stopped = self.bus.stopped.unwrap_or(self.time);
        if next <= until {
            if let Some((i, t)) = self.bus.td.pop(next) {
                self.bus.stopped = Some(stopped.max(t));
                self.bus.fire_time(i, t);
            }
        } else {
            self.bus.stopped = Some(until.max(stopped));
        }
        self.stop_end();
        next > until
    }
    /// Leaves stop or standby if something asks for it.
    fn stop_end(&mut self) {
        let Some(t) = self.bus.stopped else { return };
        if !self.powered || self.nrst_low {
            return;
        }
        let reset = self.bus.asks.iter().any(|a| matches!(a, Ask::Reset(_)));
        if self.standby {
            if reset || self.bus.pwr_wuf() || self.bus.rtc_alarmed() {
                self.wake_clock(t, 0);
                self.bus.asks.clear();
                self.power_on();
            }
            return;
        }
        if reset {
            self.wake_clock(t, 0);
            self.settle();
            return;
        }
        self.settle();
        if !self.waiting {
            // Only an enabled interrupt or event really wakes the core.
            self.step_core();
        }
        if !self.waiting {
            // DS5319 table 28; F4 13 to 110 us, DS8626 table 35.
            let us = match (self.bus.part.f4(), self.bus.pwr_lpds()) {
                (false, false) => 4,
                (false, true) => 6,
                (true, false) => 14,
                (true, true) => 17,
            };
            self.wake_clock(t, us);
            self.bus.rcc_stop_exit();
        }
    }
    fn wake_clock(&mut self, t: Ps, us: u64) {
        let hz = self.bus.rcc.hsi_hz as u64;
        self.bus.stopped = None;
        self.bus.clk.retune(hz, t);
        self.bus.now = self.bus.now.max(self.cpu.cycles);
        self.cpu.skip_to(self.bus.now + us * hz / 1_000_000);
    }

    // ---- reports -----------------------------------------------------------

    /// An address with its function and line, if the program came with symbols.
    fn place(&self, address: u32) -> String {
        let mut place = match self.image.lookup(address) {
            Some((name, offset)) => format!("{name}+{offset:#x}"),
            None => format!("{address:#010x}"),
        };
        if let Some(line) = self.image.line(address) {
            place += &format!(" ({}:{})", line.file, line.line);
        }
        place
    }

    fn fault(&mut self, pc: u32, cause: u32, value: u32, from_bus: bool) {
        if !from_bus
            && self
                .image
                .lookup(pc)
                .is_some_and(|(name, _)| name == "_exit" || name == "exit")
        {
            self.bus.find(Severity::Note, "program-ended", 0, "C library", |_| {
                "main() returned or exit() was called".into()
            });
            return;
        }
        let place = self.place(pc);
        let why = match cause {
            _ if from_bus => format!("the access to {value:#010x} failed"),
            number::MEM_MANAGE => format!("the memory protection forbids the access to {value:#010x}"),
            _ => "the instruction cannot be executed".into(),
        };
        self.bus
            .find(Severity::Error, "hard-fault", pc, "ARMv7-M ARM B1.5.14", |_| {
                format!("{place}: {why}")
            });
    }

    fn meter(&mut self) {
        let total = self.cpu.cycles;
        let (busy, all) = (self.busy - self.mark.0, total.saturating_sub(self.mark.1));
        self.mark = (self.busy, total);
        let awake = if all == 0 {
            0.0
        } else {
            (busy as f64 / all as f64).min(1.0)
        };
        self.bus
            .meter(self.time, awake, self.powered && !self.nrst_low && !self.standby);
    }

    /// Something changes from outside at a time.
    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        match &mut self.bus.stopped {
            Some(at) => *at = self.time.max(*at),
            None => self.bus.now = self.bus.now.max(self.bus.clk.cycles(self.time)),
        }
    }
    /// See who notices what changed.
    fn react(&mut self) {
        self.bus.dma_poll(&mut self.mem);
        if self.bus.stopped.is_some() {
            self.stop_end();
        } else if self.powered && !self.nrst_low {
            self.settle();
            if !self.waiting {
                self.cpu.skip_to(self.bus.now);
            }
        }
    }

    fn electrical(&self, drive: Drive) -> Pad {
        if !self.powered {
            return Pad::default();
        }
        let Drive { out, pull, ma, .. } = drive;
        let volts = self.bus.volts[VDD] as f64;
        let rail = |high: bool| if high { volts } else { 0.0 };
        Pad {
            drive: out.map(|high| Source {
                volts: rail(high),
                ohms: OUTPUT_DROP / (ma.max(1) as f64 * 1e-3),
            }),
            pull: match pull {
                Pull::None => None,
                Pull::Up => Some(Source { volts, ohms: PULL_OHMS }),
                Pull::Down => Some(Source {
                    volts: 0.0,
                    ohms: PULL_OHMS,
                }),
            },
        }
    }
}

/// Start and length of the page (F1: RM0008 3.3.3) or sector (F4: RM0090 3.3) that holds this
/// offset in the flash.
fn erase_unit(part: &Part, at: u32) -> (u32, u32) {
    let size = match () {
        () if !part.f4() => {
            if part.flash > 128 * 1024 {
                0x800
            } else {
                0x400
            }
        }
        () if at < 0x1_0000 => 0x4000,
        () if at < 0x2_0000 => 0x1_0000,
        () => 0x2_0000,
    };
    (at / size * size, size)
}

impl Chip for Stm32 {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || self.nrst_low || until <= self.time {
            self.time = self.time.max(until);
            self.meter();
            return Run {
                at: self.time,
                stop: if self.powered { RunStop::Until } else { RunStop::Waiting },
            };
        }
        self.settle();
        let stop = loop {
            let done = self.step(until);
            if let Some(pin) = self.bus.stop_hit.take() {
                self.time = self.time.max(self.bus.ps().min(until));
                break RunStop::Pad(pin);
            }
            if let Some(by) = self.halted.take() {
                self.time = self.time.max(self.bus.ps().min(until));
                break RunStop::Halted { core: 0, by };
            }
            if done {
                self.time = until;
                break RunStop::Until;
            }
        };
        self.meter();
        Run { at: self.time, stop }
    }

    fn wake(&self) -> Ps {
        if !self.powered || self.nrst_low {
            return NEVER;
        }
        if self.bus.stopped.is_some() {
            return self.bus.td.next().max(self.time);
        }
        if !self.waiting && !self.locked && !self.no_code {
            return self.time;
        }
        let tick = self.cpu.wake().filter(|_| self.waiting).unwrap_or(NEVER);
        let cycle = self.bus.cd.next().min(tick);
        let t = if cycle >= NEVER / 2 {
            NEVER
        } else {
            self.bus.clk.ps(cycle.max(self.bus.now))
        };
        t.min(self.bus.td.next()).max(self.time)
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.bus.stop_pins = pins;
        true
    }

    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.bus.passing = wires.to_vec();
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.bus.rows)
    }

    fn pad(&self, pin: u8) -> Pad {
        if self.pad_name(pin).is_some() && pin != BOOT0 {
            self.electrical(self.bus.gpio.pad(pin))
        } else {
            Pad::default()
        }
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if self.pad_name(pin).is_none() {
            return;
        }
        self.meet(t);
        if let Some(analog) = self.bus.analog.get_mut(pin as usize) {
            *analog = volts as f32;
        }
        let was = if pin == BOOT0 {
            self.bus.gpio.boot0
        } else {
            self.bus.gpio.outside(pin)
        };
        let middle = self.bus.volts[VDD] as f64 / 2.0;
        let high = if was {
            volts > middle - HYSTERESIS / 2.0
        } else {
            volts > middle + HYSTERESIS / 2.0
        };
        self.bus.board_level(self.time, pin, high);
        self.react();
    }

    fn pad_count(&self) -> usize {
        self.names.len()
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        *self.names.get(pin as usize)?
    }

    /// 0 is VDD, 1 VDDA, 2 VBAT: DS5319 table 9, DS8626 table 14.
    fn supply(&self, index: u8) -> Option<Supply> {
        let (main, battery) = if self.bus.part.f4() { (1.8, 1.65) } else { (2.0, 1.8) };
        let min = *[main, main, battery].get(index as usize)?;
        Some(Supply { min, max: 3.6 })
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        self.meet(t);
        self.meter();
        if let Some(supply) = self.bus.volts.get_mut(index as usize) {
            *supply = volts as f32;
            self.supplies();
        }
    }

    fn current(&mut self, index: u8) -> f64 {
        if index != VDD as u8 {
            return 0.0;
        }
        self.meter();
        self.bus.mean_current(self.time) as f64
    }

    fn power(&mut self, t: Ps, on: bool) {
        for index in 0..3 {
            self.set_supply(t, index, if on { 3.3 } else { 0.0 });
        }
    }

    /// The NRST input.
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        self.meter();
        if asserted && !self.nrst_low {
            self.nrst_low = true;
            self.quiet();
        } else if !asserted && self.nrst_low {
            self.nrst_low = false;
            if self.powered {
                self.come_back();
                Stm32::reset(self, ResetCause::Pin);
            }
        }
    }

    fn set_clock(&mut self, t: Ps, factor: f64) {
        self.meet(t);
        let nominal = if self.bus.part.f4() { 25e6 } else { 8e6 };
        self.set_crystal(0, Some((nominal * factor) as u32));
    }

    fn serial_read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bus.host.text)
    }

    fn serial_write(&mut self, t: Ps, data: &[u8]) -> bool {
        self.meet(t);
        self.bus.usb_type(data);
        true
    }

    fn load(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, false)?;
        if self.powered && !self.nrst_low {
            self.power_on();
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, true)?;
        // What the old program left in RAM is gone, as after power-on.
        for bank in [Some(self.bus.banks.sram), self.bus.banks.ccm].into_iter().flatten() {
            let len = self.mem.len(bank);
            self.mem.fill(bank, 0, len, 0);
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        let mut changed = std::mem::take(&mut self.bus.out);
        changed.sort_by_key(|(t, _, _)| *t);
        changed
            .into_iter()
            .map(|(t, pin, drive)| Stamped {
                t,
                event: Event::Pad {
                    pin,
                    pad: self.electrical(drive),
                },
            })
            .collect()
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.bus.findings)
    }
}
