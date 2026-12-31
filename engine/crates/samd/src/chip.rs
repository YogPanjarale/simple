//! The whole chip: core and blocks on one time line, resets, sleep, the supply, and what a
//! board sees of it.

use crate::port::PINS;
use crate::soc::{Cause, Soc, FLASH_SIZE, RAM, RAM_SIZE};
use arm::{number, Config, Cpu};
use silicon::chip::{BitRow, BitWires, Chip, Finding, Halt, Pad, Run, RunStop, Severity, Stamped, Supply};
use silicon::core::{Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, NEVER, SEC, US};

/// Where the falling supply resets the chip and the rising one lets it go: DS table 37-20,
/// typical.
const FALLING: f64 = 0.99;
const RISING: f64 = 1.45;
/// From power or reset to the first instruction, and from standby: the first is an own
/// estimate, the second DS table 37-11.
const START_TIME: Ps = 100 * US;
const WAKE_TIME: Ps = 196 * US / 10;

pub struct Samd21 {
    pub(crate) soc: Soc,
    pub(crate) cpu: Cpu,
    pub(crate) time: Ps,
    image: Image,
    powered: bool,
    held: bool,
    /// In reset by the brown-out detector: the voltage that releases it, and what RCAUSE then says.
    browned: Option<(f64, Cause)>,
    /// The core sleeps.
    waiting: bool,
    locked: bool,
    /// The flash is empty.
    no_code: bool,
    /// Since when it is in standby.
    standby: Option<Ps>,
    pub(crate) debugged: bool,
    pub(crate) single: bool,
    halted: Option<Halt>,
    /// Cycles at work; charge used, and when it was last worked out and asked for.
    busy: u64,
    mark: (u64, Ps),
    charge: f64,
    asked: Ps,
}

impl Default for Samd21 {
    fn default() -> Samd21 {
        Samd21::new()
    }
}

impl Samd21 {
    /// A bare chip at 3.3 V with a crystal of 32.768 kHz.
    pub fn new() -> Samd21 {
        let config = Config {
            interrupts: 28,
            mpu_regions: 0,
            io_port: Some((0x6000_0000, 0x6000_01FF)),
            ..Config::cortex_m0plus()
        };
        let mut chip = Samd21 {
            soc: Soc::new(),
            cpu: Cpu::new(config),
            time: 0,
            image: Image::default(),
            powered: true,
            held: false,
            browned: None,
            waiting: false,
            locked: false,
            no_code: true,
            standby: None,
            debugged: false,
            single: false,
            halted: None,
            busy: 0,
            mark: (0, 0),
            charge: 0.0,
            asked: 0,
        };
        chip.begin(Cause::Power);
        chip
    }

    /// The board fits or removes a crystal: 0 is the main one, 1 the one for the clock.
    pub fn set_crystal(&mut self, index: u8, hz: Option<u32>) {
        if let Some(crystal) = self.soc.clocks.crystal.get_mut(index as usize) {
            *crystal = hz;
            self.soc.clocks_changed();
        }
    }

    /// Temperature of the chip in degrees Celsius, for its own sensor.
    pub fn set_temperature(&mut self, celsius: f64) {
        self.soc.adc.celsius = celsius;
    }

    /// Memory and registers as the program would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        let memory = self.soc.mem.read(address, size).ok();
        memory.or_else(|| self.soc.io_read(address, size))
    }

    /// Writes as the program would, and flash like memory.
    pub(crate) fn write(&mut self, address: u32, size: u32, value: u32) -> bool {
        if address < FLASH_SIZE {
            let bytes = &value.to_le_bytes()[..size as usize];
            return self.soc.mem.poke(self.soc.flash, address, bytes).is_ok();
        }
        let done = self.soc.mem.write(address, size, value).is_ok() || self.soc.io_write(address, size, value);
        self.settle();
        done
    }

    pub(crate) fn runs(&self) -> bool {
        self.powered && !self.in_reset() && !self.waiting && !self.locked && !self.no_code
    }

    /// Starts from a reset.
    fn begin(&mut self, cause: Cause) {
        self.thaw();
        self.soc.now = self.soc.now.max(self.time);
        if cause == Cause::Power {
            let zeros = vec![0; RAM_SIZE as usize];
            let _ = self.soc.mem.poke(self.soc.ram, 0, &zeros);
        }
        self.soc.restart(cause);
        self.no_code = self.soc.mem.read(4, 4) == Ok(!0);
        (self.waiting, self.locked) = (false, false);
        self.cpu.reset(&mut self.soc, 0);
        let wait = if cause == Cause::Software || cause == Cause::Watchdog {
            0
        } else {
            START_TIME
        };
        self.cpu.skip_to(self.soc.cycles.next(self.soc.now + wait));
        self.soc.bod_look();
        self.brown_out(cause);
    }

    /// Holds the chip in reset if the brown-out detector asks for it. `cause` is what RCAUSE
    /// shows afterwards: a supply that was still rising from power-on stays a power-on reset.
    fn brown_out(&mut self, cause: Cause) {
        let Some(release) = self.soc.brownout.take() else {
            return;
        };
        let cause = if cause == Cause::Power { cause } else { Cause::Brownout };
        self.browned = Some((release, cause));
        self.quiet(Cause::Brownout);
    }

    /// Held by the RESETN pin or by the brown-out detector.
    fn in_reset(&self) -> bool {
        self.held || self.browned.is_some()
    }

    fn step_core(&mut self) {
        let before = self.cpu.cycles;
        self.soc.pc = self.cpu.pc;
        self.soc.cycle = before;
        let stop = self.cpu.step(&mut self.soc);
        self.busy += self.cpu.cycles - before;
        self.waiting = stop == Stop::Waiting;
        if self.debugged {
            self.halted = match stop {
                Stop::Breakpoint { .. } => Some(Halt::Breakpoint),
                Stop::Fault { .. } => Some(Halt::Fault),
                _ if self.single => Some(Halt::Breakpoint),
                _ => None,
            };
            self.soc.end |= self.halted.is_some();
        }
        match stop {
            Stop::Fault { pc, value, bus, .. } => self.fault(pc, value, bus.is_some()),
            Stop::Lockup { pc } => {
                self.locked = true;
                let place = self.place(pc);
                self.soc.find(Severity::Error, "lockup", 0, |_| {
                    format!("the core is locked up after a fault inside its fault handler, at {place} (ARMv6-M ARM B1.5.13)")
                });
            }
            _ => {}
        }
        if self.cpu.reset_requested {
            self.soc.reset = Some(Cause::Software);
            self.soc.end = true;
        }
    }

    /// Follows up on what the core or a block did.
    fn settle(&mut self) {
        if let Some(cause) = self.soc.reset.take() {
            self.begin(cause);
        }
        self.brown_out(Cause::Brownout);
        if std::mem::take(&mut self.soc.eic.nmi_pending) {
            self.cpu.pend(number::NMI);
            self.waiting = false;
        }
        if self.soc.irq_changed {
            self.waiting = false;
        }
        self.soc.end = false;
    }

    /// One slice or one batch of events. `true` when `until` is reached.
    fn step(&mut self, until: Ps) -> bool {
        if self.standby.is_some() {
            return self.standby_step(until);
        }
        let cycles = &self.soc.cycles;
        let c = self.cpu.cycles;
        let end = cycles.next(until);
        let due = cycles.next(self.soc.next);
        if due <= c.min(end) {
            let t = self.soc.next;
            self.soc.fire(t);
            self.settle();
            return false;
        }
        if c >= end {
            self.soc.now = self.soc.now.max(until);
            return true;
        }
        if self.waiting || self.locked || self.no_code {
            if self.waiting && self.cpu.sleeps_deeply() {
                self.soc.now = self.soc.now.max(cycles.time(c));
                self.standby = Some(self.soc.now);
                return false;
            }
            let tick = self.cpu.wake().filter(|_| self.waiting).unwrap_or(NEVER);
            self.cpu.skip_to(due.min(end).min(tick));
            self.waiting &= tick > self.cpu.cycles;
            return false;
        }
        if self.soc.flash_busy() && self.cpu.pc < FLASH_SIZE {
            // The next instruction waits for the flash.
            self.cpu.skip_to(due.min(end));
            return false;
        }
        let stop = due.min(end);
        self.soc.limit = self.soc.next.min(until);
        self.soc.end = false;
        while self.cpu.cycles < stop && !self.soc.end && !self.waiting && !self.locked {
            self.step_core();
        }
        self.soc.limit = 0;
        let now = self.soc.cycles.time(self.cpu.cycles.min(stop));
        self.soc.now = self.soc.now.max(now.min(until));
        self.settle();
        false
    }

    // ---- standby ---------------------------------------------------------------

    /// Only the RTC and the watchdog go on; edges on the pins still arrive.
    fn standby_step(&mut self, until: Ps) -> bool {
        let next = self.soc.next_asleep();
        if next <= until {
            self.soc.fire_asleep(next);
        } else {
            self.soc.now = self.soc.now.max(until);
        }
        self.standby_end();
        self.standby.is_some() && next > until
    }

    fn standby_end(&mut self) {
        if self.standby.is_none() || !self.powered || self.in_reset() {
            return;
        }
        self.settle();
        if self.standby.is_some() && !self.waiting {
            // Only an enabled interrupt really wakes the core.
            self.waiting = !self.wakes();
        }
        if self.standby.is_some() && !self.waiting {
            self.thaw();
            self.cpu.skip_to(self.soc.cycles.next(self.soc.now + WAKE_TIME));
        }
    }

    /// Lets the core look at its interrupts without giving it time.
    fn wakes(&mut self) -> bool {
        self.soc.cycle = self.cpu.cycles;
        let before = self.cpu.cycles;
        let woke = self.cpu.step(&mut self.soc) != Stop::Waiting;
        self.busy += self.cpu.cycles - before;
        woke
    }

    fn thaw(&mut self) {
        if let Some(since) = self.standby.take() {
            let gone = self.soc.now.saturating_sub(since);
            self.soc.thaw(gone);
            // The core's clock stood still.
            let hz = self.soc.cycles.hz();
            self.soc.cycles.set(self.soc.now, self.cpu.cycles, hz);
        }
    }

    // ---- reports ---------------------------------------------------------------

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

    fn fault(&mut self, pc: u32, value: u32, from_bus: bool) {
        let name = self.image.lookup(pc).map(|(name, _)| name);
        if !from_bus && name.is_some_and(|name| name == "_exit" || name == "exit") {
            self.soc.find(Severity::Note, "program-ended", 0, |_| {
                "main() returned or exit() was called".into()
            });
            return;
        }
        let place = self.place(pc);
        let why = if from_bus {
            format!("the access to {value:#010x} failed")
        } else {
            "the instruction cannot be executed".into()
        };
        self.soc.find(Severity::Error, "hard-fault", pc, |_| {
            format!("{place}: {why} (ARMv6-M ARM B1.5.4)")
        });
    }

    /// Adds the charge used since the last time.
    fn meter(&mut self) {
        let span = self.time.saturating_sub(self.mark.1);
        if span == 0 {
            return;
        }
        let hz = self.soc.cycles.hz() as f64;
        let all = hz * span as f64 / SEC as f64;
        let awake = ((self.busy - self.mark.0) as f64 / all.max(1.0)).min(1.0);
        self.mark = (self.busy, self.time);
        let amps = if !self.powered {
            0.0
        } else if self.browned.is_some() {
            BASE_AMPS
        } else if self.standby.is_some() {
            STANDBY_AMPS
        } else {
            let idle = IDLE_AMPS_PER_MHZ[self.soc.sleep as usize & 3];
            BASE_AMPS + hz / 1e6 * (idle + awake * (RUN_AMPS_PER_MHZ - idle))
        };
        self.charge += amps * span as f64 / SEC as f64;
    }

    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        self.soc.now = self.soc.now.max(self.time);
    }

    /// Something changed from outside.
    fn react(&mut self) {
        if self.standby.is_some() {
            self.standby_end();
        } else if self.powered && !self.in_reset() {
            self.settle();
            if !self.waiting {
                self.cpu.skip_to(self.soc.cycles.next(self.time));
            }
        }
    }

    /// Everything off: pads float until the chip starts again.
    fn quiet(&mut self, cause: Cause) {
        self.thaw();
        self.soc.restart(cause);
    }
}

/// Supply current as a fit to DS table 37-8 at 3.3 V and 25 degrees: CoreMark at 48 MHz, the three
/// idle modes, standby with the RTC running.
const STANDBY_AMPS: f64 = 4.06e-6;
const BASE_AMPS: f64 = 0.1e-3;
const RUN_AMPS_PER_MHZ: f64 = 0.13e-3;
const IDLE_AMPS_PER_MHZ: [f64; 4] = [0.0404e-3, 0.0283e-3, 0.0223e-3, 0.0223e-3];

impl Chip for Samd21 {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || self.in_reset() || until <= self.time {
            self.time = self.time.max(until);
            self.meter();
            let stop = if self.powered { RunStop::Until } else { RunStop::Waiting };
            return Run { at: self.time, stop };
        }
        self.settle();
        let stop = loop {
            let done = self.step(until);
            if let Some(pin) = self.soc.stop_hit.take() {
                self.time = self.time.max(self.soc.now.min(until));
                break RunStop::Pad(pin);
            }
            if let Some(by) = self.halted.take() {
                self.time = self.time.max(self.soc.now.min(until));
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
        if !self.powered || self.in_reset() {
            return NEVER;
        }
        if self.standby.is_some() {
            return self.soc.next_asleep().max(self.time);
        }
        if !self.waiting && !self.locked && !self.no_code {
            return self.time;
        }
        let tick = self.cpu.wake().filter(|_| self.waiting);
        let tick = tick.map_or(NEVER, |cycle| self.soc.cycles.time(cycle));
        tick.min(self.soc.next).max(self.time)
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.soc.stop_pins = pins as u64;
        true
    }

    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.soc.passing = wires.to_vec();
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.soc.rows)
    }

    fn pad(&self, pin: u8) -> Pad {
        if self.powered {
            self.soc.pad(pin)
        } else {
            Pad::default()
        }
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if self.pad_name(pin).is_some() {
            self.meet(t);
            self.soc.set_pin(self.time, pin, volts);
            self.react();
        }
    }

    fn pad_count(&self) -> usize {
        PINS
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        self.soc.port.name(pin)
    }

    /// VDDIN, VDDIO and VDDANA are one net on every board: DS table 37-4.
    fn supply(&self, index: u8) -> Option<Supply> {
        (index == 0).then_some(Supply { min: 1.62, max: 3.63 })
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        if index != 0 {
            return;
        }
        self.meet(t);
        self.meter();
        self.soc.volts = volts;
        let enough = volts >= if self.powered { FALLING } else { RISING };
        if self.powered && !enough {
            self.powered = false;
            self.browned = None;
            self.quiet(Cause::Power);
        } else if !self.powered && enough {
            self.powered = true;
            if !self.held {
                self.begin(Cause::Power);
            }
        } else if let Some((release, cause)) = self.browned {
            if volts >= release {
                self.browned = None;
                if !self.held {
                    self.begin(cause);
                }
            }
        } else if self.powered && !self.held {
            self.soc.bod_look();
            self.brown_out(Cause::Brownout);
        }
        for pin in 0..PINS as u8 {
            self.soc.refresh(pin);
        }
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
        self.set_supply(t, 0, if on { 3.3 } else { 0.0 });
    }

    /// The RESETN input.
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        self.meter();
        if asserted && !self.held {
            self.held = true;
            self.quiet(Cause::Pin);
        } else if !asserted && self.held {
            self.held = false;
            if self.powered && self.browned.is_none() {
                self.begin(Cause::Pin);
            }
        }
    }

    fn load(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, false)?;
        if self.powered && !self.in_reset() {
            self.begin(Cause::Power);
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, true)?;
        // What the old program left in RAM is gone, as after power-on.
        let _ = self.soc.mem.poke(self.soc.ram, 0, &vec![0; RAM_SIZE as usize]);
        Ok(())
    }

    fn serial_read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.soc.usb.host.text)
    }

    fn serial_write(&mut self, t: Ps, data: &[u8]) -> bool {
        self.meet(t);
        self.soc.usb_type(data);
        true
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.soc.out)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.soc.findings)
    }
}

impl Samd21 {
    /// Puts a program into the flash. With `erase` the rows that it touches are erased first, as
    /// a flasher does. Nothing is changed if any of it does not fit.
    fn put_program(&mut self, image: &Image, erase: bool) -> Result<(), String> {
        /// Smallest unit that the flash can erase: one row, DS40001882 22.6.
        const ROW: u32 = 256;
        let mut flash = Vec::new();
        for segment in image.segments.iter().filter(|segment| !segment.bytes.is_empty()) {
            let end = segment.load as u64 + segment.bytes.len() as u64;
            if segment.load < FLASH_SIZE {
                if end > FLASH_SIZE as u64 {
                    return Err(format!(
                        "the program ends at {end:#x}, beyond the 256 KiB of flash of the SAMD21G18"
                    ));
                }
                flash.push(segment);
            } else if segment.load < RAM || end > (RAM + RAM_SIZE) as u64 {
                return Err(format!(
                    "the program has bytes for {:#010x}, which is neither flash nor RAM of the SAMD21G18",
                    segment.load
                ));
            }
        }
        let Some(first) = flash.iter().map(|segment| segment.load).min() else {
            return Err("the program has nothing for the flash".into());
        };
        if erase {
            // A program behind the boot loader is started by it. There is none here, so what
            // is left in its place, a program without one or the jump behind it, goes too.
            if first >= 0x2000 {
                let _ = self.soc.mem.poke(self.soc.flash, 0, &vec![0xFF; 0x2000]);
            }
            for segment in &flash {
                let from = segment.load / ROW * ROW;
                let to = (segment.load + segment.bytes.len() as u32)
                    .next_multiple_of(ROW)
                    .min(FLASH_SIZE);
                let _ = self
                    .soc
                    .mem
                    .poke(self.soc.flash, from, &vec![0xFF; (to - from) as usize]);
            }
        }
        for segment in flash {
            let _ = self.soc.mem.poke(self.soc.flash, segment.load, &segment.bytes);
        }
        self.image = image.clone();
        self.boot_from();
        self.soc.forget();
        Ok(())
    }

    /// Programs for boards with a boot loader begin behind it. Without a copy of the boot loader
    /// the program's vector table is used directly, which is what a boot loader does in the end.
    fn boot_from(&mut self) {
        let table = |at: &u32| {
            let word = |o| self.soc.mem.read(at + o, 4).unwrap_or(!0);
            let (stack, entry) = (word(0), word(4));
            (RAM + 1..=RAM + RAM_SIZE).contains(&stack) && entry & 1 != 0 && entry < FLASH_SIZE
        };
        // A table starts at a multiple of 256 bytes: ARMv6-M ARM B3.2.5.
        let Some(start) = (0..FLASH_SIZE).step_by(256).find(table).filter(|start| *start != 0) else {
            return;
        };
        let stub = [
            0x4803u16, // ldr r0, [pc, #12]   the program's vector table
            0x4904,    // ldr r1, [pc, #16]   SCB->VTOR
            0x6008,    // str r0, [r1]
            0xC806,    // ldmia r0!, {r1, r2}
            0x468D,    // mov sp, r1
            0x4710,    // bx r2
            0xBF00, 0xBF00,
        ];
        let mut bytes = Vec::new();
        for word in [RAM + RAM_SIZE, 9] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(stub.iter().flat_map(|half| half.to_le_bytes()));
        for word in [start, 0xE000_ED08] {
            bytes.extend(word.to_le_bytes());
        }
        let _ = self.soc.mem.poke(self.soc.flash, 0, &bytes);
    }
}
