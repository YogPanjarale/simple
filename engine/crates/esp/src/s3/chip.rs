//! The whole ESP32-S3: two LX7 cores around the bus, started by the mask ROM.

use super::bus::Bus;
use crate::power::{Level, Meter, Mode, RadioState};
use crate::regs::s3::*;
use crate::soc::ROM_END;
use crate::sys::{Model, Reset, Scope};
use crate::trace::{self, PLUMBING};
use crate::two_cores::{self, Fronts, NOWHERE};
use crate::{image, Parts, POWER_ON, POWER_ON_VOLTS, START_TIME, SUPPLY};
use silicon::chip::{
    BitRow, BitWires, Chip, Finding, I2cAnswer, I2cRow, I2cWires, Pad, Run, RunStop, Severity, Stamped, Supply,
};
use silicon::core::{Bus as _, Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, NEVER};
use xtensa::{Config, Cpu};

const ROM: &[u8] = include_bytes!("../rom/s3.bin");
const ROM_SYMBOLS: &str = include_str!("../rom/s3.sym");
/// The second-stage bootloader that goes before a program that comes without one.
const BOOTLOADER: &[u8] = include_bytes!("../rom/boot-s3.bin");
const RESET_VECTOR: u32 = 0x4000_0400;

/// What the register PRID reads on each core (`soc/soc.h`, `cpu_ll_get_core_id`).
const PROCESSOR_IDS: [u32; 2] = [0xcdcd, 0xabab];

/// Frames followed at most, and callers named in a report.
const FRAMES: usize = 24;
const NAMED: usize = 8;

/// Causes above those of EXCCAUSE, for reports.
const BREAKPOINT: u32 = 0x100;

/// VDD3P3, VDD3P3_RTC, VDD3P3_CPU and VDDA.
const SUPPLIES: usize = 4;

/// An empty name stands for a pad that the chip does not have.
const PAD_NAMES: [&str; 49] = [
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11",
    "GPIO12", "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21", "", "", "", "",
    "GPIO26", "GPIO27", "GPIO28", "GPIO29", "GPIO30", "GPIO31", "GPIO32", "GPIO33", "GPIO34", "GPIO35", "GPIO36",
    "GPIO37", "GPIO38", "GPIO39", "GPIO40", "GPIO41", "GPIO42", "GPIO43", "GPIO44", "GPIO45", "GPIO46", "GPIO47",
    "GPIO48",
];

pub struct Esp32S3 {
    cores: [Cpu; 2],
    /// Held in reset, without a clock or stalled.
    held: [bool; 2],
    /// The second core is out of reset.
    second_runs: bool,
    bus: Bus,
    time: Ps,
    /// Volts at each supply pin.
    supplies: [f64; SUPPLIES],
    powered: bool,
    held_in_reset: bool,
    image: Image,
    rom_symbols: Vec<(u32, &'static str)>,
    /// Cycles in which the cores worked, taken together.
    busy: u64,
    meter: Meter,
}

impl Esp32S3 {
    pub fn new(parts: Parts) -> Result<Esp32S3, String> {
        parts.check()?;
        let mut bus = Bus::new(ROM, parts.flash);
        bus.s.xtal32k = parts.slow_crystal.unwrap_or(0) as u64;
        let mut chip = Esp32S3 {
            cores: PROCESSOR_IDS.map(|id| Cpu::new(Config::ESP32S3, id)),
            held: [false, true],
            second_runs: false,
            bus,
            time: 0,
            supplies: [3.3; SUPPLIES],
            powered: true,
            held_in_reset: false,
            image: Image::default(),
            rom_symbols: trace::rom_symbols(ROM_SYMBOLS),
            busy: 0,
            meter: Meter::default(),
        };
        chip.start(POWER_ON);
        Ok(chip)
    }

    /// A core, to look into.
    pub fn core(&mut self, core: usize) -> &mut Cpu {
        &mut self.cores[core]
    }

    /// Memory and registers as a program on the first core would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        self.bus.outside();
        self.bus.read(address, size).ok().map(|(value, _)| value)
    }

    /// Writes as a program would. False if nothing is there that takes it.
    pub fn write(&mut self, address: u32, size: u32, value: u32) -> bool {
        self.bus.outside();
        self.bus.write(address, size, value).is_ok()
    }

    /// How far the chip has come.
    pub fn time(&self) -> Ps {
        self.time
    }

    /// Functions and lines for reports about a program that was loaded as a raw image.
    pub fn set_symbols(&mut self, image: &Image) {
        self.image = image.clone();
    }

    /// What the program has sent over its USB serial port since the last call. A computer is
    /// always on the cable and has the port open.
    pub fn usb_serial_read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bus.usb.sent)
    }

    /// Sends text to the program over its USB serial port, as a terminal would.
    pub fn usb_serial_write(&mut self, t: Ps, data: &[u8]) {
        if self.powered {
            self.meet(t);
            self.bus.usb.input(&mut self.bus.s, data);
        }
    }

    // Resets

    fn start(&mut self, reset: Reset) {
        self.bus.s.now = self.time;
        self.bus.s.reset = None;
        self.bus.s.pc = self.cores[0].pc;
        if reset.scope >= Scope::Core {
            self.bus.s.reset_second = None;
            // It waits for the first core to start it.
            (self.held[1], self.second_runs) = (true, false);
        }
        self.bus.reset(reset.scope, reset.reason);
        self.retune();
        let time = self.time + if reset.scope == Scope::Cpu { 0 } else { START_TIME };
        self.reset_core(0, time);
        self.hold_cores();
    }

    fn reset_core(&mut self, core: usize, time: Ps) {
        let cpu = &mut self.cores[core];
        cpu.set_interrupts(0);
        cpu.skip_to(self.bus.clock.next(time));
        cpu.reset(RESET_VECTOR);
        self.bus.s.irq_dirty = true;
    }

    /// Follows a change of the clock of the cores. Each has got to a time of its own, which the
    /// change must not move.
    fn retune(&mut self) {
        let hz = self.bus.s.hz.cpu;
        if hz == self.bus.clock.hz() {
            return;
        }
        let times = [0, 1].map(|core| match self.held[core] {
            true => None,
            false => Some(self.bus.clock.time(self.cores[core].cycles)),
        });
        let first = times.iter().flatten().copied().min().unwrap_or(NEVER);
        self.bus.clock.retune(first.min(self.bus.s.now), hz);
        for (cpu, time) in self.cores.iter_mut().zip(times) {
            if let Some(time) = time {
                cpu.cycles = self.bus.clock.next(time);
            }
        }
    }

    /// Follows the switches that stop the cores.
    fn hold_cores(&mut self) {
        if !std::mem::take(&mut self.bus.cores_changed) {
            return;
        }
        let control = self.bus.system[SYSTEM_CORE_1_CONTROL_0_REG];
        let runs = !SYSTEM_CONTROL_CORE_1_RESETING.on(control) && SYSTEM_CONTROL_CORE_1_CLKGATE_EN.on(control);
        if self.second_runs != runs {
            self.second_runs = runs;
            if runs {
                self.reset_core(1, self.bus.s.now);
            }
        }
        let asleep = self.bus.sleeping.is_some();
        let stalled = SYSTEM_CONTROL_CORE_1_RUNSTALL.on(control);
        let held = [
            asleep || self.bus.rtc.stalled(0),
            asleep || !runs || stalled || self.bus.rtc.stalled(1),
        ];
        let now = self.bus.clock.next(self.bus.s.now);
        for (core, held) in held.into_iter().enumerate() {
            if self.held[core] && !held {
                let cpu = &mut self.cores[core];
                cpu.pass(now.saturating_sub(cpu.cycles));
            }
            self.held[core] = held;
        }
    }

    // Running

    fn fronts(&self) -> Fronts {
        Fronts([0, 1].map(|core| match self.held[core] {
            true => NOWHERE,
            false => two_cores::front(&self.cores[core]),
        }))
    }

    fn time_of(&self, front: u64) -> Ps {
        match front {
            NOWHERE => NEVER,
            cycle => self.bus.clock.time(cycle),
        }
    }

    /// Follows up on what a core or an event did.
    fn settle(&mut self) {
        loop {
            if let Some(reset) = self.bus.s.reset {
                self.time = self.time.max(self.bus.s.now);
                self.start(reset);
            } else if let Some(reason) = self.bus.s.reset_second.take() {
                self.bus.rtc.app_reason(reason);
                if self.second_runs {
                    self.reset_core(1, self.bus.s.now);
                }
            } else {
                break;
            }
        }
        self.bus.s.end = false;
        self.retune();
        self.hold_cores();
        if std::mem::take(&mut self.bus.s.irq_dirty) {
            let now = self.bus.clock.next(self.bus.s.now);
            for (core, cpu) in self.cores.iter_mut().enumerate() {
                let slept = cpu.waiting();
                cpu.set_interrupts(self.bus.lines(core));
                if slept && !cpu.waiting() {
                    // It has let the time pass until now.
                    cpu.skip_to(now);
                }
            }
        }
        self.weigh();
    }

    fn advance(&mut self, until: Ps) -> RunStop {
        loop {
            self.settle();
            if let Some(pad) = self.bus.s.stopped.take() {
                self.time = self.time.max(self.bus.s.now);
                return RunStop::Pad(pad);
            }
            if std::mem::take(&mut self.bus.s.asked) {
                self.time = self.time.max(self.bus.s.now);
                return RunStop::Waiting;
            }
            if self.time >= until {
                return RunStop::Until;
            }
            let fronts = self.fronts();
            let core = fronts.first();
            let from = fronts.0[core];
            let (at, next) = (self.time_of(from), self.bus.s.next);
            if at.min(next) > until || at.min(next) == NEVER || next > at && at == until {
                self.time = until;
                continue;
            }
            self.time = self.time.max(at.min(next));
            if next <= at {
                self.bus.s.now = self.bus.s.now.max(next);
                if let Some((source, _)) = self.bus.s.due(next) {
                    self.bus.happen(source);
                }
                continue;
            }
            self.bus.fronts = fronts;
            let limit = self.bus.clock.next(until.min(next));
            self.turn(core, from, fronts.end(core, limit));
        }
    }

    fn turn(&mut self, core: usize, from: u64, end: u64) {
        let cpu = &mut self.cores[core];
        cpu.skip_to(from);
        let stop = two_cores::turn(core, cpu, &mut self.bus, end);
        self.busy += cpu.cycles - from;
        if let Some((pc, what)) = cpu.unmodelled.take() {
            self.bus.s.pc = pc;
            self.bus.s.find(Severity::Note, "unmodelled-instruction", pc, || {
                format!("{what} is not modelled exactly")
            });
        }
        match stop {
            Stop::Fault { pc, cause, value, .. } => self.report_fault(core, pc, cause, value),
            Stop::Breakpoint { pc } => self.report_fault(core, pc, BREAKPOINT, 0),
            // Only a watchdog or a reset gets it out of there.
            Stop::Lockup { pc } => {
                self.held[core] = true;
                let message = format!("core {core} found no exception vector at {pc:#010x} and stands still");
                self.bus.s.report(Severity::Error, "lockup", message);
            }
            Stop::Ran | Stop::Waiting => {}
        }
    }

    // Reports

    fn place(&self, address: u32) -> String {
        trace::place(address, RESET_VECTOR..ROM_END, &self.rom_symbols, &self.image)
    }

    /// Code addresses from the innermost frame outwards. Windows that are still in the register
    /// file have not been written to the stack yet ("Windowed Procedure-Call Protocol").
    fn walk(&self, core: usize, pc: u32) -> Vec<u32> {
        let cpu = &self.cores[core];
        let mut window = cpu.window_base as u32;
        let (mut return_to, mut stack) = (cpu.a(0), cpu.a(1));
        let mut calls = vec![pc];
        let mut in_file = true;
        while calls.len() < FRAMES {
            // The top two bits hold the size of the call.
            let size = return_to >> 30;
            let caller = return_to & 0x3fff_ffff | 0x4000_0000;
            if size == 0 || self.bus.inspect(core, caller, 1).is_none() {
                break;
            }
            calls.push(caller - 3);
            window = window.wrapping_sub(size) & 15;
            in_file &= cpu.window_start >> window & 1 != 0;
            let word = |below: u32| self.bus.inspect(core, stack.wrapping_sub(below), 4);
            let saved = match in_file {
                true => {
                    let first = 4 * window as usize;
                    Some((cpu.registers[first], cpu.registers[first + 1]))
                }
                false => word(16).zip(word(12)),
            };
            let Some(saved) = saved else { break };
            (return_to, stack) = saved;
        }
        calls
    }

    /// A core took an exception that programs do not use on purpose. The program's own handler
    /// then runs as in a real chip.
    fn report_fault(&mut self, core: usize, pc: u32, cause: u32, address: u32) {
        // Section "Exception Causes" of the Xtensa manual.
        let what = match cause {
            0 => "illegal instruction",
            2 => "instruction fetch error",
            3 => "load or store error",
            6 => "integer divide by zero",
            9 => "misaligned load or store",
            20 => "instruction fetch from an address with nothing behind it",
            28 => "load from an address with nothing behind it",
            29 => "store to an address with nothing behind it",
            BREAKPOINT => "breakpoint without a debugger",
            _ => return,
        };
        let mut calls = self.walk(core, pc);
        let plumbing = |pc| self.image.lookup(pc).is_some_and(|(name, _)| PLUMBING.contains(&name));
        let mut aborted = false;
        while calls.len() > 1 && plumbing(calls[0]) {
            aborted = true;
            calls.remove(0);
        }
        let place = self.place(calls[0]);
        let mut message = match cause {
            _ if aborted => format!("the program gave up (abort), in {place}"),
            3 | 9 | 28 | 29 => format!("{what} {address:#010x}, in {place}"),
            _ => format!("{what}, in {place}"),
        };
        for (index, &call) in calls.iter().skip(1).take(NAMED).enumerate() {
            message += if index == 0 { "; called from " } else { " < " };
            message += &self.place(call);
        }
        let time = self.bus.clock.time(self.cores[core].cycles);
        let now = std::mem::replace(&mut self.bus.s.now, time);
        self.bus.s.pc = calls[0];
        self.bus.s.report(Severity::Error, "crash", message);
        // The other core may still have something to do before.
        self.bus.s.now = now;
    }

    // Power

    /// Carries the charge over to a new level of supply current.
    fn weigh(&mut self) {
        let mode = match self.bus.sleeping {
            _ if !self.powered => Mode::Off,
            Some(nap) if nap.deep => Mode::DeepSleep,
            Some(_) => Mode::LightSleep,
            None => Mode::On {
                hz: self.bus.s.hz.cpu,
                radio: RadioState::Off,
            },
        };
        let level = match self.powered || self.bus.supply >= POWER_ON_VOLTS {
            true => Level::of(Model::S3, mode),
            false => Level::default(),
        };
        self.meter.change(self.time, self.busy, self.bus.s.hz.cpu, level);
    }

    /// A change from outside at a time.
    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        self.bus.s.now = self.time;
    }

    /// Decides whether the chip runs, after a supply or CHIP_PU changed. The lowest supply pin
    /// decides.
    fn supplies_changed(&mut self) {
        let volts = self.supplies.iter().copied().fold(f64::MAX, f64::min);
        self.weigh();
        self.bus.supply = volts;
        if self.bus.pins.supply != volts && volts > 0.0 {
            self.bus.pins.supply = volts;
            if self.powered {
                self.bus.pins.refresh(&mut self.bus.s);
            }
        }
        let powered = volts >= POWER_ON_VOLTS && !self.held_in_reset;
        if powered == self.powered {
            return if powered {
                self.bus.brownout()
            };
        }
        self.powered = powered;
        if powered {
            self.start(POWER_ON);
        } else {
            self.bus.pins.power_off(&mut self.bus.s);
        }
        self.weigh();
    }
}

impl Chip for Esp32S3 {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || until <= self.time {
            self.time = self.time.max(until);
            let stop = if self.powered { RunStop::Until } else { RunStop::Waiting };
            return Run { at: self.time, stop };
        }
        let stop = self.advance(until);
        Run { at: self.time, stop }
    }

    fn wake(&self) -> Ps {
        if !self.powered {
            return NEVER;
        }
        let s = &self.bus.s;
        if s.end || s.irq_dirty || self.bus.cores_changed {
            return self.time;
        }
        let Fronts([first, second]) = self.fronts();
        self.time_of(first.min(second)).min(s.next).max(self.time)
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.bus.s.stop_on = pins as u64;
        true
    }

    fn pad(&self, pin: u8) -> Pad {
        self.bus.pins.pad(pin as usize)
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if pin as usize >= self.bus.pins.count {
            return;
        }
        self.meet(t);
        // Without power as well, because the boot mode is read from the pads at the start.
        self.bus.pins.set_volts(pin as usize, volts);
        if self.powered {
            self.bus.route();
            self.bus.check_wake();
        }
    }

    fn pad_count(&self) -> usize {
        self.bus.pins.count
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        PAD_NAMES.get(pin as usize).copied().filter(|name| !name.is_empty())
    }

    fn supply(&self, index: u8) -> Option<Supply> {
        ((index as usize) < SUPPLIES).then_some(SUPPLY)
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        self.meet(t);
        if let Some(supply) = self.supplies.get_mut(index as usize) {
            *supply = volts;
            self.supplies_changed();
        }
    }

    /// All of it at the first supply: how it divides among the pins is not published.
    fn current(&mut self, index: u8) -> f64 {
        if index != 0 {
            return 0.0;
        }
        self.weigh();
        self.meter.read(self.time, self.busy)
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.meet(t);
        self.supplies.fill(if on { 3.3 } else { 0.0 });
        self.supplies_changed();
    }

    /// CHIP_PU.
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        self.held_in_reset = asserted;
        self.supplies_changed();
    }

    /// Takes an ELF file, an application image, or an image of the whole flash from address 0.
    fn load(&mut self, image: &Image) -> Result<(), String> {
        let bus = &mut self.bus;
        image::install(image, Model::S3, BOOTLOADER, &mut bus.flash, &mut bus.mem)?;
        self.set_symbols(image);
        if self.powered {
            self.start(POWER_ON);
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        let bus = &mut self.bus;
        image::update(image, Model::S3, BOOTLOADER, &mut bus.flash, &mut bus.mem)?;
        self.set_symbols(image);
        Ok(())
    }

    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.bus.s.passing = wires.to_vec();
        self.bus.pins.version += 1;
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.bus.s.rows)
    }

    fn pass_i2c(&mut self, wires: &[I2cWires]) {
        self.bus.s.passing_i2c = wires.to_vec();
    }

    fn drain_i2c(&mut self) -> Vec<I2cRow> {
        std::mem::take(&mut self.bus.s.i2c_rows)
    }

    fn answer_i2c(&mut self, wires: I2cWires, answer: Option<I2cAnswer>) {
        let bus = &mut self.bus;
        for i2c in &mut bus.i2c {
            i2c.answer(&mut bus.s, &mut bus.pins, wires, answer);
        }
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.bus.s.events)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.bus.s.findings)
    }
}
