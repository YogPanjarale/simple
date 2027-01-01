//! The first ESP32: two Xtensa LX6 cores around one bus, started by the chip's own mask ROM.

mod bus;
mod crypto;
mod dport;
mod efuse;
mod rmt;
mod rtc;
mod sens;
mod spi;
mod timg;
mod trace;

use crate::power::{Level, Meter, Mode};
use crate::sys::{Model, Reset, Scope};
use crate::two_cores::{self, Fronts, NOWHERE};
use crate::{image, trace as places, Files, Parts, POWER_ON, POWER_ON_VOLTS, START_TIME, SUPPLY};
use bus::Bus;
use sens::Sens;
use silicon::chip::{
    BitRow, BitWires, Chip, Finding, I2cAnswer, I2cRow, I2cWires, Pad, Run, RunStop, Severity, Stamped, Supply,
};
use silicon::core::{self, Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, NEVER};
use xtensa::{Config, Cpu};

const ROM_AT: u32 = 0x4000_0000;
/// The first address behind the mask ROM.
pub const ROM_END: u32 = 0x4007_0000;
const RESET_VECTOR: u32 = 0x4000_0400;

/// PRID of the PRO CPU and of the APP CPU. ESP-IDF tells them apart by bit 13.
const PROCESSOR_IDS: [u32; 2] = [0xcdcd, 0xabab];

/// Revisions 0 to 2.
const FIRST_FILES: Files = Files {
    rom: include_bytes!("../rom/esp32-rev0.bin"),
    symbols: include_str!("../rom/esp32-rev0.sym"),
    boot: include_bytes!("../rom/boot-esp32.bin"),
};
const REVISION_3_FILES: Files = Files {
    rom: include_bytes!("../rom/esp32-rev3.bin"),
    symbols: include_str!("../rom/esp32-rev3.sym"),
    boot: include_bytes!("../rom/boot-esp32.bin"),
};

/// GPIO24 and 28 to 31 do not exist.
#[rustfmt::skip]
const PAD_NAMES: [Option<&str>; 40] = [
    Some("GPIO0"), Some("GPIO1"), Some("GPIO2"), Some("GPIO3"), Some("GPIO4"), Some("GPIO5"), Some("GPIO6"),
    Some("GPIO7"), Some("GPIO8"), Some("GPIO9"), Some("GPIO10"), Some("GPIO11"), Some("GPIO12"), Some("GPIO13"),
    Some("GPIO14"), Some("GPIO15"), Some("GPIO16"), Some("GPIO17"), Some("GPIO18"), Some("GPIO19"), Some("GPIO20"),
    Some("GPIO21"), Some("GPIO22"), Some("GPIO23"), None, Some("GPIO25"), Some("GPIO26"), Some("GPIO27"), None, None,
    None, None, Some("GPIO32"), Some("GPIO33"), Some("GPIO34"), Some("GPIO35"), Some("GPIO36"), Some("GPIO37"),
    Some("GPIO38"), Some("GPIO39"),
];

pub struct Esp32 {
    bus: Bus,
    cpu: [Cpu; 2],
    /// Held in reset, without a clock or stalled.
    held: [bool; 2],
    /// Faulted while handling a fault: only a reset helps.
    locked: [bool; 2],
    files: &'static Files,
    time: Ps,
    /// Volts at each supply pin.
    supplies: [f64; 4],
    powered: bool,
    held_in_reset: bool,
    image: Image,
    rom_symbols: Vec<(u32, &'static str)>,
    /// Cycles in which the cores worked, together.
    busy: u64,
    meter: Meter,
}

impl Esp32 {
    /// `revision`: 0, 1 or 3, the major revision of the chip. Modules of the first generation
    /// (ESP32-WROOM-32, -32D, -32U) carry revision 1, the later ones (-32E, -32UE) revision 3.
    pub fn new(revision: u8, parts: Parts) -> Result<Esp32, String> {
        parts.check()?;
        let files = match revision {
            0 | 1 => &FIRST_FILES,
            3 => &REVISION_3_FILES,
            _ => {
                return Err(format!(
                    "there is no ESP32 of revision {revision} here, only 0, 1 and 3"
                ))
            }
        };
        let mut bus = Bus::new(revision, files.rom, parts.flash);
        bus.s.xtal32k = parts.slow_crystal.unwrap_or(0) as u64;
        let mut chip = Esp32 {
            bus,
            cpu: PROCESSOR_IDS.map(|id| Cpu::new(Config::ESP32, id)),
            held: [false, true],
            locked: [false; 2],
            files,
            time: 0,
            supplies: [3.3; 4],
            powered: true,
            held_in_reset: false,
            image: Image::default(),
            rom_symbols: places::rom_symbols(files.symbols),
            busy: 0,
            meter: Meter::default(),
        };
        chip.start(POWER_ON);
        Ok(chip)
    }

    /// A processor, to look into: 0 is the PRO CPU, 1 the APP CPU.
    pub fn core(&mut self, index: usize) -> &mut Cpu {
        &mut self.cpu[index]
    }

    /// Memory and registers as a program on the PRO CPU would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        self.bus.outside();
        core::Bus::read(&mut self.bus, address, size)
            .ok()
            .map(|(value, _)| value)
    }

    /// Writes as a program would. False if nothing is there that takes it.
    pub fn write(&mut self, address: u32, size: u32, value: u32) -> bool {
        self.bus.outside();
        core::Bus::write(&mut self.bus, address, size, value).is_ok()
    }

    /// How far the chip has come.
    pub fn time(&self) -> Ps {
        self.time
    }

    /// Functions and lines for reports about a program that was loaded as a raw image.
    pub fn set_symbols(&mut self, image: &Image) {
        self.image = image.clone();
    }

    // Resets and clocks

    fn start(&mut self, reset: Reset) {
        let s = &mut self.bus.s;
        s.now = s.now.max(self.time);
        s.reset = None;
        if reset.scope >= Scope::Core {
            s.reset_second = None;
        }
        self.bus.reset(reset.scope, reset.reason);
        self.retune();
        let wait = if reset.scope == Scope::Cpu { 0 } else { START_TIME };
        self.reset_core(0, self.bus.s.now + wait);
        if reset.scope >= Scope::Core {
            self.held[1] = true;
        }
        self.switch();
    }

    fn reset_core(&mut self, core: usize, at: Ps) {
        let cpu = &mut self.cpu[core];
        cpu.skip_to(self.bus.clock.next(at));
        cpu.reset(RESET_VECTOR);
        cpu.set_interrupts(0);
        self.locked[core] = false;
        self.bus.s.irq_dirty = true;
    }

    /// Follows a change of the CPU clock. Each core has got to a time of its own, which the change
    /// must not move.
    fn retune(&mut self) {
        let hz = self.bus.s.hz.cpu;
        if hz == self.bus.clock.hz() {
            return;
        }
        // Time went by for the cores that stand still.
        let present = self.bus.clock.next(self.bus.s.now);
        for (core, cpu) in self.cpu.iter_mut().enumerate() {
            if self.held[core] || self.locked[core] {
                cpu.pass(present.saturating_sub(cpu.cycles));
            } else if cpu.waiting() {
                cpu.skip_to(present);
            }
        }
        let clock = &mut self.bus.clock;
        let times = [0, 1].map(|core| clock.time(self.cpu[core].cycles));
        clock.retune(times[0].min(times[1]), hz);
        for (cpu, time) in self.cpu.iter_mut().zip(times) {
            cpu.cycles = clock.next(time);
        }
    }

    /// Follows the switches that hold the cores.
    fn switch(&mut self) {
        if !std::mem::take(&mut self.bus.cores) {
            return;
        }
        let bus = &mut self.bus;
        let now = bus.s.now;
        let off = bus.dport.app_off();
        let released = !off && !bus.app_runs;
        bus.app_runs = !off;
        if released {
            // EXT_CPU_RESET in ESP-IDF's `rom/rtc.h`.
            bus.rtc.app_reason(14);
            self.reset_core(1, now);
        }
        let bus = &self.bus;
        let asleep = bus.sleeping.is_some();
        let present = bus.clock.next(now);
        let held = [
            asleep || bus.rtc.stalled(0),
            asleep || off || bus.dport.app_stalled() || bus.rtc.stalled(1),
        ];
        for ((cpu, before), held) in self.cpu.iter_mut().zip(self.held).zip(held) {
            if before && !held {
                cpu.pass(present.saturating_sub(cpu.cycles));
            }
        }
        self.held = held;
    }

    /// Follows up on what a core or an event did.
    fn settle(&mut self) {
        loop {
            if let Some(reset) = self.bus.s.reset {
                self.start(reset);
            } else if let Some(reason) = self.bus.s.reset_second.take() {
                self.bus.rtc.app_reason(reason);
                if self.bus.app_runs {
                    self.reset_core(1, self.bus.s.now);
                }
            } else {
                break;
            }
        }
        let changed = std::mem::take(&mut self.bus.s.end);
        self.retune();
        self.switch();
        if std::mem::take(&mut self.bus.s.irq_dirty) {
            let present = self.bus.clock.next(self.bus.s.now);
            for (core, cpu) in self.cpu.iter_mut().enumerate() {
                let waited = cpu.waiting();
                cpu.set_interrupts(self.bus.dport.lines(core, self.bus.active(core)));
                // It has let the time pass until now.
                if waited && !cpu.waiting() {
                    cpu.skip_to(present);
                }
            }
        }
        if changed {
            self.weigh();
        }
    }

    // Running

    fn fronts(&self) -> Fronts {
        Fronts([0, 1].map(|core| match self.held[core] || self.locked[core] {
            true => NOWHERE,
            false => two_cores::front(&self.cpu[core]),
        }))
    }

    fn time_of(&self, front: u64) -> Ps {
        match front {
            NOWHERE => NEVER,
            cycle => self.bus.clock.time(cycle),
        }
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
            if next.min(at) >= until {
                self.time = until;
                return RunStop::Until;
            }
            if next <= at {
                self.time = self.time.max(next);
                self.bus.s.now = self.bus.s.now.max(next);
                if let Some((source, _)) = self.bus.s.due(next) {
                    self.bus.s.pc = self.cpu[core].pc;
                    self.bus.happen(source);
                }
                continue;
            }
            self.time = self.time.max(at);
            self.bus.fronts = fronts;
            let limit = self.bus.clock.next(until.min(next));
            self.turn(core, from, fronts.end(core, limit));
        }
    }

    /// Lets one core run for a while.
    fn turn(&mut self, core: usize, from: u64, end: u64) {
        let cpu = &mut self.cpu[core];
        cpu.skip_to(from);
        match two_cores::turn(core, cpu, &mut self.bus, end) {
            Stop::Ran | Stop::Waiting => {}
            Stop::Fault { pc, cause, value, .. } => self.report_fault(core, pc, cause, value),
            Stop::Breakpoint { pc } => self.report_break(core, pc),
            Stop::Lockup { pc } => {
                self.locked[core] = true;
                let message = format!(
                    "core {core} stopped at {}: a fault, and no handler to go to",
                    self.place(pc)
                );
                self.bus.s.report(Severity::Error, "cpu-lockup", message);
            }
        }
        let cpu = &mut self.cpu[core];
        self.busy += cpu.cycles - from;
        if let Some((pc, what)) = cpu.unmodelled.take() {
            self.bus.s.pc = pc;
            self.bus.s.find(Severity::Note, "unmodelled-instruction", pc, || {
                format!("{what} is not modelled exactly")
            });
        }
    }

    // Power

    /// Carries the charge over to a new level of supply current.
    fn weigh(&mut self) {
        let level = match self.powered {
            true => self.bus.level(),
            false if self.bus.supply >= POWER_ON_VOLTS => Level::of(Model::Esp32, Mode::Off),
            false => Level { idle: 0.0, run: 0.0 },
        };
        self.meter.change(self.time, self.busy, self.bus.s.hz.cpu, level);
    }

    /// A change from outside at a time.
    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        self.bus.s.now = self.bus.s.now.max(self.time);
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
            if powered {
                self.bus.brownout();
            }
            return;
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

impl Chip for Esp32 {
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
        if s.end || s.irq_dirty || s.reset.is_some() || s.reset_second.is_some() || self.bus.cores {
            return self.time;
        }
        let fronts = self.fronts();
        let at = self.time_of(fronts.0[fronts.first()]);
        at.min(s.next).max(self.time)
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
            self.bus.check_wake(0);
        }
    }

    fn set_capacitance(&mut self, pin: u8, farads: f64) {
        if let Some(channel) = Sens::touch_channel(pin as usize) {
            self.bus.sens.farads[channel] = farads;
        }
    }

    fn pad_count(&self) -> usize {
        self.bus.pins.count
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        PAD_NAMES.get(pin as usize).copied().flatten()
    }

    /// VDDA, VDD3P3, VDD3P3_RTC, VDD3P3_CPU.
    fn supply(&self, index: u8) -> Option<Supply> {
        ((index as usize) < self.supplies.len()).then_some(SUPPLY)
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
        image::install(image, Model::Esp32, self.files.boot, &mut bus.flash, &mut bus.mem)?;
        self.set_symbols(image);
        if self.powered {
            self.start(POWER_ON);
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        let bus = &mut self.bus;
        image::update(image, Model::Esp32, self.files.boot, &mut bus.flash, &mut bus.mem)?;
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
