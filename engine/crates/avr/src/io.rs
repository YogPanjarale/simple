//! Everything behind the processor: RAM, the registers (DS 30) and the interrupts (DS 11).

use crate::adc::Adc;
use crate::core::Data;
use crate::eeprom::Eeprom;
use crate::port::{Port, AREF};
use crate::spi::Spi;
use crate::timer::Timer;
use crate::twi::Twi;
use crate::usart::{self, Usart};
use crate::watchdog::Watchdog;
use silicon::chip::{Event, Finding, Severity, Stamped};
use silicon::counter::Counter;
use silicon::time::Ps;
use std::collections::BTreeSet;

pub const RAM: u16 = 0x100;
pub const RAM_SIZE: usize = 0x800;
const NEVER: u64 = u64::MAX;

/// Vector numbers, DS table 11-1.
pub mod vector {
    pub const INT0: u8 = 2;
    pub const PCINT0: u8 = 4;
    pub const WDT: u8 = 7;
    pub const TIMER2: u8 = 8;
    pub const TIMER1: u8 = 11;
    pub const TIMER0: u8 = 15;
    pub const SPI: u8 = 18;
    pub const RECEIVED: u8 = 19;
    pub const EMPTY: u8 = 20;
    pub const SENT: u8 = 21;
    pub const ADC: u8 = 22;
    pub const EEPROM: u8 = 23;
    pub const TWI: u8 = 25;
}

pub struct Io {
    /// Registers that only hold what was written, by their data address.
    pub regs: [u8; 256],
    pub ram: Vec<u8>,
    pub port: Port,
    pub timers: [Timer; 3],
    pub usart: Usart,
    pub spi: Spi,
    pub twi: Twi,
    pub adc: Adc,
    pub eeprom: Eeprom,
    pub watchdog: Watchdog,
    /// The high byte that waits for the low one, DS 15.3.
    temp: u8,
    /// The cycle of the crystal at each time.
    pub clock: Counter,
    /// The cycle of the access or event in hand.
    pub cycle: u64,
    pub volts: f64,
    /// Unpowered or in reset.
    pub off: bool,
    /// A sleep mode has stopped the I/O clock; without the converter's in all but noise
    /// reduction.
    pub frozen: bool,
    pub quiet_adc: bool,
    /// Interrupt sources may have changed, and the time of the next event.
    pub dirty: bool,
    pub changed: bool,
    /// Cycles for which the processor is halted by what it did.
    pub stall: u64,
    /// The watchdog asks for a reset.
    pub bite: bool,
    pub stop_pins: u128,
    pub stop_hit: Option<(u8, Ps)>,
    pub out: Vec<Stamped>,
    pub findings: Vec<Finding>,
    told: BTreeSet<(&'static str, u32)>,
    /// Where the program is, for findings.
    pub pc: u32,
}

impl Io {
    pub fn new(hz: u64) -> Io {
        let mut clock = Counter::stopped();
        clock.set(0, 0, hz);
        Io {
            regs: [0; 256],
            ram: vec![0; RAM_SIZE],
            port: Port::new(),
            timers: [
                Timer::new(false, false),
                Timer::new(true, false),
                Timer::new(false, true),
            ],
            usart: Usart::new(),
            spi: Spi::new(),
            twi: Twi::new(),
            adc: Adc::default(),
            eeprom: Eeprom::new(),
            watchdog: Watchdog::default(),
            temp: 0,
            clock,
            cycle: 0,
            volts: 5.0,
            off: false,
            frozen: false,
            quiet_adc: false,
            dirty: true,
            changed: true,
            stall: 0,
            bite: false,
            stop_pins: 0,
            stop_hit: None,
            out: Vec::new(),
            findings: Vec::new(),
            told: BTreeSet::new(),
            pc: 0,
        }
    }

    /// Registers after a reset; RAM, EEPROM and what is outside stay.
    pub fn restart(&mut self, mcusr: u8) {
        self.regs = [0; 256];
        self.regs[0x54] = mcusr;
        (self.port.dir, self.port.out) = ([0; 3], [0; 3]);
        self.timers = [
            Timer::new(false, false),
            Timer::new(true, false),
            Timer::new(false, true),
        ];
        for timer in &mut self.timers {
            timer.restart(self.cycle);
        }
        self.usart = Usart::new();
        self.spi = Spi::new();
        self.twi = Twi::new();
        self.adc = Adc::default();
        self.eeprom.reset();
        let now = self.time();
        self.watchdog.reset(mcusr & 8 != 0, now);
        (self.temp, self.stall, self.bite) = (0, 0, false);
        (self.frozen, self.quiet_adc) = (false, false);
        (self.dirty, self.changed) = (true, true);
        self.refresh_all();
    }

    pub fn time(&self) -> Ps {
        self.clock.time(self.cycle)
    }

    pub(crate) fn emit_at(&mut self, t: Ps, pin: u8) {
        let pad = self.port.pads[pin as usize];
        self.out.push(Stamped {
            t,
            event: Event::Pad { pin, pad },
        });
        if self.stop_pins >> pin & 1 != 0 && self.stop_hit.is_none() {
            self.stop_hit = Some((pin, t));
            self.changed = true;
        }
    }

    pub(crate) fn find(&mut self, severity: Severity, code: &'static str, key: u32, message: String) {
        if self.told.insert((code, key)) {
            let mut finding = Finding::new(self.time(), severity, code, message);
            finding.pc = Some(self.pc);
            self.findings.push(finding);
        }
    }

    /// A finding with its own numbers, once.
    pub(crate) fn once(&mut self, code: &'static str, finding: Finding) {
        if self.told.insert((code, 0)) {
            self.findings.push(finding);
        }
    }

    // ---- time ------------------------------------------------------------------

    pub(crate) fn timers_to(&mut self, cycle: u64) {
        if self.frozen {
            return;
        }
        let was = [self.timers[0].out, self.timers[1].out, self.timers[2].out];
        for timer in &mut self.timers {
            timer.advance(cycle);
        }
        if was != [self.timers[0].out, self.timers[1].out, self.timers[2].out] {
            self.timer_pins();
        }
        self.look_for_trigger();
    }

    pub(crate) fn timer_pins(&mut self) {
        for pin in [22, 21, 1, 2, 3, 19] {
            self.refresh(pin);
        }
    }

    /// The flag that starts a conversion has risen: DS 23.3.
    fn look_for_trigger(&mut self) {
        let (a, b, overflow1) = (2, 4, 1);
        let level = match self.adc.source() {
            Some(2) => self.regs[0x3c] & 1 != 0,
            Some(3) => self.timers[0].flags & a != 0,
            Some(4) => self.timers[0].flags & 1 != 0,
            Some(5) => self.timers[1].flags & b != 0,
            Some(6) => self.timers[1].flags & overflow1 != 0,
            Some(7) => self.timers[1].flags & 0x20 != 0,
            _ => false,
        };
        if level && !self.adc.trigger {
            self.adc.triggered(self.cycle);
            self.changed = true;
        }
        self.adc.trigger = level;
    }

    fn watch(&mut self) {
        let source = self.adc.source();
        self.timers[0].watch = match source {
            Some(3) => 2,
            Some(4) => 1,
            _ => 0,
        };
        self.timers[1].watch = match source {
            Some(5) => 4,
            Some(6) => 1,
            Some(7) => 0x20,
            _ => 0,
        };
    }

    /// The cycle at which something next happens by itself.
    pub fn next(&self) -> u64 {
        let mut next = NEVER;
        if !self.frozen {
            for timer in &self.timers {
                next = next.min(timer.due());
            }
            next = next.min(self.usart.due()).min(self.spi.due()).min(self.twi.due());
        }
        if !self.frozen || self.quiet_adc {
            next = next.min(self.adc.due());
        }
        let own = self.watchdog.due().min(self.eeprom.done.unwrap_or(NEVER));
        if own != NEVER {
            next = next.min(self.clock.next(own));
        }
        next
    }

    /// Does what is due at this cycle.
    pub fn fire(&mut self, cycle: u64) {
        self.cycle = cycle;
        (self.dirty, self.changed) = (true, true);
        let now = self.time();
        if self.eeprom.done.is_some_and(|done| done <= now) {
            self.eeprom.done = None;
        }
        if self.watchdog.due() <= now {
            self.bite |= self.watchdog.fire(now);
        }
        if !self.frozen {
            self.timers_to(cycle);
            if self.usart.due() <= cycle {
                let input = self.port.high(16);
                if self.usart.fire(cycle, input) {
                    self.refresh(17);
                }
            }
            if self.spi.due() <= cycle {
                let input = self.port.high(4);
                self.spi.fire(input);
                self.refresh_spi();
            }
            if self.twi.due() <= cycle {
                self.twi.fire(self.port.high(13), self.port.high(12));
                self.refresh(13);
                self.refresh(12);
            }
        }
        if (!self.frozen || self.quiet_adc) && self.adc.due() <= cycle {
            if self.adc.samples() {
                let value = self.sample();
                self.adc.take(value);
            } else {
                self.adc.finish();
            }
        }
    }

    /// The I/O clock stood still for this many cycles.
    pub fn slept(&mut self, cycles: u64) {
        for timer in &mut self.timers {
            timer.slept(cycles);
        }
        self.usart.slept(cycles);
        self.spi.slept(cycles);
        self.twi.slept(cycles);
        if !self.quiet_adc {
            self.adc.slept(cycles);
        }
        (self.frozen, self.quiet_adc) = (false, false);
        (self.dirty, self.changed) = (true, true);
    }

    /// The voltage on a pin as the converter sees it.
    fn pin_volts(&self, pin: u8) -> f64 {
        let i = pin as usize;
        let pad = self.port.pads[i];
        self.port.volts[i]
            .or_else(|| pad.drive.or(pad.pull).map(|source| source.volts))
            .unwrap_or(0.0)
    }

    /// DS 23.7: the input as a part of the reference, in 1024 steps.
    fn sample(&mut self) -> u16 {
        /// The band gap, DS table 28-4.
        const BANDGAP: f64 = 1.1;
        let reference = match self.adc.mux >> 6 {
            0 => self.pin_volts(AREF),
            1 => self.volts,
            3 => BANDGAP,
            _ => {
                self.note(
                    "adc-reference",
                    0,
                    "ADMUX selects a reserved reference (DS table 23-3)".into(),
                );
                self.volts
            }
        };
        let input = match self.adc.mux & 15 {
            channel @ 0..6 => self.pin_volts(8 + channel),
            channel @ 6..8 => self.pin_volts(18 + channel),
            14 => BANDGAP,
            15 => 0.0,
            channel => {
                self.note(
                    "adc-channel",
                    channel as u32,
                    format!("ADC channel {channel}, the temperature sensor or a reserved one, is not modelled"),
                );
                0.0
            }
        };
        if reference <= 0.0 {
            return 1023;
        }
        (input / reference * 1024.0).floor().clamp(0.0, 1023.0) as u16
    }

    // ---- interrupts --------------------------------------------------------------

    /// The sources that ask, one bit for each vector number.
    pub fn pending(&self) -> u32 {
        let mut set = 0u32;
        let mut put = |vector: u8, on: bool| set |= (on as u32) << vector;
        for n in 0..2 {
            let low = self.regs[0x69] >> (2 * n) & 3 == 0 && !self.port.high(18 + n);
            put(
                vector::INT0 + n,
                self.regs[0x3d] >> n & 1 != 0 && (low || self.regs[0x3c] >> n & 1 != 0),
            );
        }
        for n in 0..3 {
            put(vector::PCINT0 + n, self.regs[0x68] & self.regs[0x3b] & 1 << n != 0);
        }
        put(vector::WDT, self.watchdog.pending());
        // Compare A, compare B and overflow, in the order of the vectors.
        let asks = |timer: &Timer| timer.flags & timer.mask;
        for (first, timer) in [(vector::TIMER2, 2), (vector::TIMER1 + 1, 1), (vector::TIMER0, 0)] {
            let asks = asks(&self.timers[timer]);
            put(first, asks & 2 != 0);
            put(first + 1, asks & 4 != 0);
            put(first + 2, asks & 1 != 0);
        }
        put(vector::TIMER1, asks(&self.timers[1]) & 0x20 != 0);
        put(vector::SPI, self.spi.control & 0x80 != 0 && self.spi.status & 0x80 != 0);
        let (b, status) = (self.usart.b, self.usart.status());
        put(vector::RECEIVED, b & status & usart::RECEIVED != 0);
        put(vector::EMPTY, b & status & usart::EMPTY != 0);
        put(vector::SENT, b & status & usart::SENT != 0);
        put(vector::ADC, self.adc.pending());
        put(vector::EEPROM, self.eeprom.pending());
        put(vector::TWI, self.twi.control & 0x81 == 0x81);
        set
    }

    /// The processor takes this interrupt: flags that go with that go.
    pub fn served(&mut self, number: u8) {
        use vector::*;
        match number {
            INT0..PCINT0 => self.regs[0x3c] &= !(1 << (number - INT0)),
            PCINT0..WDT => self.regs[0x3b] &= !(1 << (number - PCINT0)),
            WDT => self.watchdog.served(),
            TIMER2..TIMER1 => self.timers[2].flags &= ![2, 4, 1][(number - TIMER2) as usize],
            TIMER1..TIMER0 => self.timers[1].flags &= ![0x20, 2, 4, 1][(number - TIMER1) as usize],
            TIMER0..SPI => self.timers[0].flags &= ![2, 4, 1][(number - TIMER0) as usize],
            SPI => self.spi.served(),
            SENT => self.usart.sent_seen(),
            ADC => self.adc.served(),
            _ => {}
        }
        self.look_for_trigger();
        (self.dirty, self.changed) = (true, true);
    }

    // ---- registers -------------------------------------------------------------

    fn timer_register(&mut self, address: u16, value: u8) {
        let cycle = self.cycle;
        self.timers_to(cycle);
        match address {
            0x35..=0x37 => self.timers[address as usize - 0x35].flags &= !value,
            0x43 => {
                // GTCCR: TSM holds the prescalers that PSRSYNC and PSRASY name.
                let hold = value & 0x80 != 0;
                for (timer, bit) in [(0, 1), (1, 1), (2, 2)] {
                    if value & bit != 0 || self.timers[timer].held && !hold {
                        self.timers[timer].held = hold && value & bit != 0;
                        self.timers[timer].restart(cycle);
                    }
                }
                self.regs[0x43] = if hold { value & 0x83 } else { 0 };
            }
            0x44 | 0x45 | 0xb0 | 0xb1 => {
                let n = if address < 0x80 { 0 } else { 2 };
                let timer = &mut self.timers[n];
                let (mut a, mut b) = (timer.a, timer.b);
                if address == 0x44 || address == 0xb0 {
                    a = value & 0xf3;
                } else {
                    b = value & 0x0f;
                }
                timer.configure(a, b, cycle);
                if address == 0x45 || address == 0xb1 {
                    for channel in 0..2 {
                        if value & 0x80 >> channel != 0 {
                            timer.force(channel);
                        }
                    }
                }
                self.timer_pins();
            }
            0x80 | 0x81 => {
                let timer = &mut self.timers[1];
                let (mut a, mut b) = (timer.a, timer.b);
                if address == 0x80 {
                    a = value & 0xf3;
                } else {
                    b = value & 0xdf;
                }
                timer.configure(a, b, cycle);
                self.timer_pins();
            }
            0x82 => {
                for channel in 0..2 {
                    if value & 0x80 >> channel != 0 {
                        self.timers[1].force(channel);
                    }
                }
                self.timer_pins();
            }
            0x46 => self.timers[0].set_count(value as u16),
            0xb2 => self.timers[2].set_count(value as u16),
            0x47 | 0x48 => self.timers[0].set_compare(address as usize - 0x47, value as u16),
            0xb3 | 0xb4 => self.timers[2].set_compare(address as usize - 0xb3, value as u16),
            0x85 | 0x87 | 0x89 | 0x8b => self.temp = value,
            0x84 | 0x86 | 0x88 | 0x8a => {
                let word = u16::from_le_bytes([value, self.temp]);
                match address {
                    0x84 => self.timers[1].set_count(word),
                    0x86 => self.timers[1].capture = word,
                    0x88 => self.timers[1].set_compare(0, word),
                    _ => self.timers[1].set_compare(1, word),
                }
            }
            0x6e..=0x70 => {
                let n = address as usize - 0x6e;
                self.timers[n].mask = value & if n == 1 { 0x27 } else { 7 };
            }
            _ => {}
        }
        self.look_for_trigger();
    }

    fn timer_read(&mut self, address: u16) -> u8 {
        let cycle = self.cycle;
        self.timers_to(cycle);
        let low = |temp: &mut u8, word: u16| {
            *temp = (word >> 8) as u8;
            word as u8
        };
        let [t0, t1, t2] = &self.timers;
        match address {
            0x35..=0x37 => self.timers[address as usize - 0x35].flags,
            0x43 => self.regs[0x43],
            0x44 => t0.a,
            0x45 => t0.b,
            0x46 => t0.count() as u8,
            0x47 | 0x48 => t0.compare(address as usize - 0x47) as u8,
            0x6e..=0x70 => self.timers[address as usize - 0x6e].mask,
            0x80 => t1.a,
            0x81 => t1.b,
            0x84 => low(&mut self.temp, t1.count()),
            0x86 => low(&mut self.temp, t1.capture),
            0x85 | 0x87 => self.temp,
            0x88 => t1.compare(0) as u8,
            0x89 => (t1.compare(0) >> 8) as u8,
            0x8a => t1.compare(1) as u8,
            0x8b => (t1.compare(1) >> 8) as u8,
            0xb0 => t2.a,
            0xb1 => t2.b,
            0xb2 => t2.count() as u8,
            0xb3 | 0xb4 => t2.compare(address as usize - 0xb3) as u8,
            _ => 0,
        }
    }

    fn unknown(&mut self, address: u16) {
        self.note(
            "unmodelled-register",
            address as u32,
            format!("register {address:#04x} is not modelled (DS 30)"),
        );
    }

    fn get(&mut self, address: u16) -> u8 {
        match address {
            0x23 | 0x26 | 0x29 => self.port.read((address as usize - 0x23) / 3),
            0x24 | 0x27 | 0x2a => self.port.dir[(address as usize - 0x24) / 3],
            0x25 | 0x28 | 0x2b => self.port.out[(address as usize - 0x25) / 3],
            0x35..=0x37 | 0x43..=0x48 | 0x6e..=0x70 | 0x80..=0x8b | 0xb0..=0xb4 => self.timer_read(address),
            0x3f => self.eeprom.read(self.cycle),
            0x40 => self.eeprom.data,
            0x41 => self.eeprom.address as u8,
            0x42 => (self.eeprom.address >> 8) as u8,
            0x4c => self.spi.control,
            0x4d => self.spi.read_status(),
            0x4e => self.spi.read(),
            0x60 => self.watchdog.read(self.cycle),
            0x78 => self.adc.low(),
            0x79 => self.adc.high(),
            0x7a => self.adc.control(),
            0x7b => self.adc.b,
            0x7c => self.adc.mux,
            0xb8 => self.twi.rate,
            0xb9 => self.twi.status(),
            0xba => self.twi.address,
            0xbb => self.twi.data,
            0xbc => self.twi.control,
            0xbd => self.twi.mask,
            0xc0 => self.usart.status(),
            0xc1 => self.usart.control(),
            0xc2 => self.usart.c,
            0xc4 => self.usart.rate as u8,
            0xc5 => (self.usart.rate >> 8) as u8,
            0xc6 => self.usart.read(),
            0x3b..=0x3e
            | 0x4a
            | 0x4b
            | 0x53..=0x55
            | 0x57
            | 0x61
            | 0x64
            | 0x66
            | 0x68
            | 0x69
            | 0x6b..=0x6d
            | 0x7e
            | 0x7f
            | 0xb6 => self.regs[address as usize],
            0x50 => {
                self.comparator();
                0
            }
            _ => {
                self.unknown(address);
                0
            }
        }
    }

    fn comparator(&mut self) {
        self.note("comparator", 0, "the analog comparator is not modelled (DS 22)".into());
    }

    fn set(&mut self, address: u16, value: u8) {
        let cycle = self.cycle;
        match address {
            0x23..=0x2b => self.port_write(address, value),
            0x35..=0x37 | 0x43..=0x48 | 0x6e..=0x70 | 0x80..=0x8b | 0xb0..=0xb4 => self.timer_register(address, value),
            // Flags are cleared by writing a one.
            0x3b | 0x3c => self.regs[address as usize] &= !value,
            0x3d | 0x3e | 0x4a | 0x4b | 0x53 | 0x64 | 0x66 | 0x68 | 0x6b..=0x6d | 0x7e | 0x7f => {
                self.regs[address as usize] = value
            }
            0x69 => self.regs[0x69] = value & 0x0f,
            0x55 => {
                self.regs[0x55] = value;
                self.refresh_all();
            }
            0x54 => self.regs[0x54] &= value,
            0x3f => {
                let now = self.time();
                self.stall += self.eeprom.write(value, cycle, now);
            }
            0x40 => self.eeprom.data = value,
            0x41 => self.eeprom.address = self.eeprom.address & 0x300 | value as u16,
            0x42 => self.eeprom.address = self.eeprom.address & 0xff | (value as u16 & 3) << 8,
            0x4c => {
                self.spi.configure(value);
                if value & 0x50 == 0x40 {
                    self.note("spi-slave", 0, "SPI as a slave is not modelled (DS 18)".into());
                }
                self.refresh_spi();
            }
            0x4d => self.spi.status = self.spi.status & !1 | value & 1,
            0x4e => {
                self.spi.write(value, cycle);
                self.refresh_spi();
            }
            0x50 => self.comparator(),
            0x57 => self.note(
                "spm",
                0,
                "SPM, writing the flash by the program, is not modelled (DS 25)".into(),
            ),
            0x60 => {
                let now = self.time();
                let forced = self.regs[0x54] & 8 != 0;
                self.watchdog.write(value, forced, cycle, now);
            }
            0x61 => {
                if value & 0x0f != 0 {
                    self.note(
                        "clock-prescaler",
                        0,
                        "the clock prescaler CLKPR is not modelled (DS 8.11)".into(),
                    );
                }
                self.regs[0x61] = value;
            }
            0x7a => {
                self.adc.write_control(value, cycle);
                self.watch();
                self.look_for_trigger();
            }
            0x7b => {
                self.adc.b = value & 7;
                self.watch();
                self.look_for_trigger();
            }
            0x7c => self.adc.mux = value & 0xef,
            0xb6 => {
                if value & 0x20 != 0 {
                    self.note(
                        "timer2-crystal",
                        0,
                        "Timer 2 with its own crystal is not modelled (DS 17.9)".into(),
                    );
                }
            }
            0xb8 => self.twi.rate = value,
            0xb9 => self.twi.scale = value & 3,
            0xba => self.twi.address = value,
            0xbb => self.twi.data = value,
            0xbc => {
                if value & 0x44 == 0x44 && self.twi.address >> 1 != 0x7f {
                    self.note("twi-slave", 0, "TWI as a slave is not modelled (DS 21)".into());
                }
                let (clock, data) = (self.port.high(13), self.port.high(12));
                self.twi.write_control(value, clock, data, cycle);
                self.refresh(13);
                self.refresh(12);
            }
            0xbd => self.twi.mask = value,
            0xc0 => self.usart.write_status(value),
            0xc1 => {
                self.usart.write_control(value);
                self.refresh(16);
                self.refresh(17);
            }
            0xc2 => {
                if value & 0xc0 != 0 {
                    self.note(
                        "usart-synchronous",
                        0,
                        "the USART in synchronous mode is not modelled (DS 19 and 20)".into(),
                    );
                }
                self.usart.c = value;
            }
            0xc4 => self.usart.rate = self.usart.rate & 0xf00 | value as u16,
            0xc5 => self.usart.rate = self.usart.rate & 0xff | (value as u16 & 0x0f) << 8,
            0xc6 => {
                let ninth = self.usart.b & 1 != 0;
                self.usart.write(value, ninth, cycle);
                self.refresh(17);
            }
            _ => self.unknown(address),
        }
    }
}

impl Data for Io {
    fn read(&mut self, address: u16, cycle: u64) -> u8 {
        if address >= RAM {
            return match self.ram.get((address - RAM) as usize) {
                Some(byte) => *byte,
                None => {
                    self.note(
                        "no-memory",
                        address as u32,
                        format!("read of {address:#06x}, beyond the RAM (DS 7.3)"),
                    );
                    0
                }
            };
        }
        self.cycle = cycle;
        self.dirty = true;
        self.get(address)
    }

    fn write(&mut self, address: u16, value: u8, cycle: u64) {
        if address >= RAM {
            match self.ram.get_mut((address - RAM) as usize) {
                Some(byte) => *byte = value,
                None => self.note(
                    "no-memory",
                    address as u32,
                    format!("write to {address:#06x}, beyond the RAM (DS 7.3)"),
                ),
            }
            return;
        }
        self.cycle = cycle;
        (self.dirty, self.changed) = (true, true);
        self.set(address, value);
    }

    fn bit(&mut self, address: u16, bit: u8, set: bool, cycle: u64) {
        let one = 1 << bit;
        match address {
            // Only this bit is written: what is cleared or toggled by a one.
            0x23 | 0x26 | 0x29 | 0x35..=0x37 | 0x3b | 0x3c => {
                if set {
                    self.write(address, one, cycle);
                }
            }
            _ => {
                let old = self.read(address, cycle);
                self.write(address, if set { old | one } else { old & !one }, cycle);
            }
        }
    }
}
