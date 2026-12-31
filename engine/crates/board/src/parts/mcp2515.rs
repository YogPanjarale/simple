//! MCP2515 CAN controller on SPI (Microchip, data sheet DS20001801). The bus is followed bit
//! by bit on TXCAN and RXCAN by `silicon::can::Controller`; a transceiver part drives the
//! lines. Instructions of table 12-1, registers of table 11-1.
//!
//! Not modelled: CLKOUT and the start-of-frame signal, the wake-up filter, three samples a bit
//! (SAM), the start-up time of the oscillator and the time a mode change takes.

use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::can::{Controller, Event, Frame, Mode, Timing};
use silicon::chip::Severity;
use silicon::time::{NEVER, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "mcp2515" => boxed(Mcp2515::new(spec)),
        _ => None,
    }
}

// Registers, table 11-1. CANSTAT and CANCTRL appear in every row of sixteen.
const BFPCTRL: usize = 0x0c;
const TXRTSCTRL: usize = 0x0d;
const CANSTAT: usize = 0x0e;
const CANCTRL: usize = 0x0f;
const TEC: usize = 0x1c;
const REC: usize = 0x1d;
const CNF3: usize = 0x28;
const CNF2: usize = 0x29;
const CNF1: usize = 0x2a;
const CANINTE: usize = 0x2b;
const CANINTF: usize = 0x2c;
const EFLG: usize = 0x2d;
const TXCTRL: [usize; 3] = [0x30, 0x40, 0x50];
const RXCTRL: [usize; 2] = [0x60, 0x70];

// CANINTF and CANINTE
const TX0IF: u8 = 1 << 2;
const ERRIF: u8 = 1 << 5;
const WAKIF: u8 = 1 << 6;
const MERRF: u8 = 1 << 7;
// TXBnCTRL
const ABTF: u8 = 1 << 6;
const MLOA: u8 = 1 << 5;
const TXERR: u8 = 1 << 4;
const TXREQ: u8 = 1 << 3;
// CANCTRL
const ABAT: u8 = 1 << 4;
const OSM: u8 = 1 << 3;
// RXB0CTRL
const BUKT: u8 = 1 << 2;

// Operating modes, section 10.
const NORMAL: u8 = 0;
const SLEEP: u8 = 1;
const LOOPBACK: u8 = 2;
const LISTEN: u8 = 3;
const CONFIGURATION: u8 = 4;

struct Mcp2515 {
    /// Frequency of the crystal.
    hz: f64,
    registers: [u8; 128],
    mode: u8,
    bus: Controller,
    /// The buffer whose frame the controller has.
    loaded: Option<usize>,
    /// That frame was aborted while on the bus.
    aborting: bool,
    /// What each of the two receive buffers holds, for RX STATUS: kind and filter.
    taken: [u8; 2],
    /// The deadline a timer is set for, and the number of that timer.
    armed: Ps,
    timer: u32,

    wire: Option<SpiWire>,
    command: Vec<u8>,
    supply: NodeId,
    ground: NodeId,
    rx: NodeId,
    heard: bool,
    reset: Option<NodeId>,
    /// TXCAN and INT, then RX0BF and RX1BF, and the level of each.
    outputs: [Option<PushPull>; 4],
    driven: [Option<bool>; 4],
    txd: bool,
    requests: [Option<NodeId>; 3],
    powered: bool,
}

impl Mcp2515 {
    fn new(spec: &Spec) -> Self {
        let mut chip = Self {
            hz: spec.num("f", 16e6),
            registers: [0; 128],
            mode: CONFIGURATION,
            bus: Controller::new(),
            loaded: None,
            aborting: false,
            taken: [0; 2],
            armed: NEVER,
            timer: 0,
            wire: None,
            command: Vec::new(),
            supply: 0,
            ground: 0,
            rx: 0,
            heard: true,
            reset: None,
            outputs: [None; 4],
            driven: [None; 4],
            txd: true,
            requests: [None; 3],
            powered: false,
        };
        chip.clear();
        chip
    }

    /// As after power-up and the RESET instruction.
    fn clear(&mut self) {
        self.registers = [0; 128];
        self.registers[CANCTRL] = 0x87;
        self.registers[CANSTAT] = CONFIGURATION << 5;
        self.mode = CONFIGURATION;
        self.bus = Controller::new();
        self.loaded = None;
        self.taken = [0; 2];
        self.command.clear();
        self.txd = true;
    }

    /// Section 5: a time quantum is two periods of the crystal times BRP + 1.
    fn timing(&self) -> Timing {
        let [first, second, third] = [CNF1, CNF2, CNF3].map(|register| self.registers[register]);
        let quantum = 2.0 * f64::from((first & 63) + 1) / self.hz * 1e12;
        let propagation = u32::from(second & 7) + 1;
        let one = u32::from(second >> 3 & 7) + 1;
        // Without BTLMODE phase segment 2 is the longer of segment 1 and two quanta.
        let two = if second & 0x80 != 0 {
            u32::from(third & 7) + 1
        } else {
            one.max(2)
        };
        let of = |quanta: u32| (f64::from(quanta) * quantum).round() as Ps;
        Timing {
            sample: of(1 + propagation + one),
            bit: of(1 + propagation + one + two),
            jump: of(u32::from(first >> 6) + 1),
        }
    }

    fn pending(&self) -> bool {
        TXCTRL.iter().any(|&control| self.registers[control] & TXREQ != 0)
    }

    /// The mode that CANCTRL asks for, once nothing waits to be sent (section 10).
    fn change_mode(&mut self, context: &mut Context) {
        let wanted = self.registers[CANCTRL] >> 5;
        if wanted == self.mode || wanted > CONFIGURATION || self.mode == NORMAL && self.pending() {
            return;
        }
        if wanted != CONFIGURATION && (self.hz.is_nan() || self.hz <= 0.0) {
            return context.note(Severity::Error, "can-no-clock", "the MCP2515 has no crystal");
        }
        self.bus.stop();
        self.bus.withdraw();
        self.loaded = None;
        self.mode = wanted;
        self.bus.mode = Mode {
            listen_only: wanted == LISTEN,
            self_test: wanted == LOOPBACK,
            silent: wanted == LOOPBACK,
            loop_back: wanted == LOOPBACK,
        };
        // Listen-only mode resets the error counters and keeps them there (section 10.3).
        // Configuration mode clears them: the data sheet of the MCP25625, which holds the same
        // controller, says so.
        if matches!(wanted, LISTEN | CONFIGURATION) {
            self.bus.clear_errors();
        }
        if matches!(wanted, NORMAL | LOOPBACK | LISTEN) {
            self.bus.start(context.t, self.timing());
        }
    }

    /// Gives the controller the pending buffer of the highest priority, the higher number at
    /// equal priority (section 3.2).
    fn load(&mut self, now: Ps) {
        if !self.bus.running() || self.bus.on_bus() {
            return;
        }
        let next = (0..3)
            .filter(|&n| self.registers[TXCTRL[n]] & TXREQ != 0 && matches!(self.mode, NORMAL | LOOPBACK))
            .max_by_key(|&n| (self.registers[TXCTRL[n]] & 3, n));
        if next != self.loaded || next.is_some() != self.bus.pending() {
            self.bus.withdraw();
            self.loaded = next;
            self.aborting = false;
            if let Some(n) = next {
                let frame = self.frame(n);
                self.bus.send(now, frame, self.registers[CANCTRL] & OSM != 0);
            }
        }
    }

    /// The frame in transmit buffer `n`.
    fn frame(&self, n: usize) -> Frame {
        let buffer = &self.registers[TXCTRL[n] + 1..TXCTRL[n] + 14];
        let extended = buffer[1] & 8 != 0;
        let mut data = [0; 8];
        data.copy_from_slice(&buffer[5..13]);
        Frame {
            id: identifier(&buffer[..4], extended),
            extended,
            remote: buffer[4] & 0x40 != 0,
            length: buffer[4] & 15,
            data,
        }
    }

    /// TXREQ of buffer `n` was set or cleared by the program or a pin.
    fn request(&mut self, n: usize, on: bool) {
        let control = TXCTRL[n];
        let was = self.registers[control] & TXREQ != 0;
        if on {
            if !was {
                self.registers[control] = self.registers[control] & !(ABTF | MLOA | TXERR) | TXREQ;
            }
        } else if was {
            // A frame that is on the bus is finished, but not tried again.
            if self.loaded == Some(n) && self.bus.on_bus() {
                self.bus.abort();
                self.aborting = true;
            } else {
                if self.loaded == Some(n) {
                    self.bus.withdraw();
                    self.loaded = None;
                }
                self.registers[control] = self.registers[control] & !TXREQ | ABTF;
            }
        }
    }

    /// Which filter of receive buffer `n` takes the frame (section 4.5).
    fn filter(&self, frame: &Frame, n: usize) -> Option<u8> {
        let filters: &[usize] = if n == 0 {
            &[0x00, 0x04]
        } else {
            &[0x08, 0x10, 0x14, 0x18]
        };
        let number = if n == 0 { 0 } else { 2 };
        if self.registers[RXCTRL[n]] & 0x60 == 0x60 {
            return Some(number);
        }
        let mask = &self.registers[0x20 + 4 * n..0x24 + 4 * n];
        let found = filters.iter().position(|&at| {
            let filter = &self.registers[at..at + 4];
            if (filter[1] & 8 != 0) != frame.extended {
                return false;
            }
            let care = identifier(mask, frame.extended);
            let differs = (identifier(filter, frame.extended) ^ frame.id) & care != 0;
            // For a standard frame the extended bits test the first two data bytes.
            let data = !frame.extended
                && !frame.remote
                && (0..frame.bytes().len().min(2)).any(|k| (filter[2 + k] ^ frame.data[k]) & mask[2 + k] != 0);
            !differs && !data
        });
        found.map(|index| number + index as u8)
    }

    /// A valid frame: into a receive buffer, figure 4-3.
    fn receive(&mut self, frame: &Frame) {
        let full = |registers: &[u8; 128], n: usize| registers[CANINTF] >> n & 1 != 0;
        let (buffer, filter) = if let Some(filter) = self.filter(frame, 0) {
            if !full(&self.registers, 0) {
                (0, filter)
            } else if self.registers[RXCTRL[0]] & BUKT == 0 {
                return self.overflow(0);
            } else if full(&self.registers, 1) {
                return self.overflow(1);
            } else {
                (1, filter)
            }
        } else if let Some(filter) = self.filter(frame, 1) {
            if full(&self.registers, 1) {
                return self.overflow(1);
            }
            (1, filter)
        } else {
            return;
        };
        let control = RXCTRL[buffer];
        let rolled = buffer == 1 && filter < 2;
        // RXRTR and the filter hit.
        let hit = if buffer == 0 {
            self.registers[control] & (0x60 | BUKT) | (self.registers[control] & BUKT) >> 1 | filter & 1
        } else {
            self.registers[control] & 0x60 | filter
        };
        self.registers[control] = hit | (frame.remote as u8) << 3;
        let id = frame.id;
        let standard = if frame.extended { id >> 18 } else { id };
        let srr = frame.remote && !frame.extended;
        let registers = &mut self.registers[control + 1..control + 14];
        registers[0] = (standard >> 3) as u8;
        registers[1] = (standard << 5) as u8 | (srr as u8) << 4 | (frame.extended as u8) << 3;
        (registers[2], registers[3]) = (0, 0);
        if frame.extended {
            registers[1] |= (id >> 16) as u8 & 3;
            (registers[2], registers[3]) = ((id >> 8) as u8, id as u8);
        }
        registers[4] = frame.length | ((frame.remote && frame.extended) as u8) << 6;
        registers[5..13].copy_from_slice(&frame.data);
        let kind = (frame.extended as u8) << 1 | frame.remote as u8;
        self.taken[buffer] = kind << 3 | if rolled { 6 + filter } else { filter };
        self.registers[CANINTF] |= 1 << buffer;
    }

    fn overflow(&mut self, n: usize) {
        self.registers[EFLG] |= 0x40 << n;
        self.registers[CANINTF] |= ERRIF;
    }

    /// EFLG: the overflow bits are kept, the others show the counters (register 6-3).
    fn errors(&self) -> u8 {
        let off = self.bus.bus_off();
        let transmit = if off { 256 } else { self.bus.transmit_errors };
        let receive = self.bus.receive_errors;
        self.registers[EFLG] & 0xc0
            | (off as u8) << 5
            | ((transmit >= 128) as u8) << 4
            | ((receive >= 128) as u8) << 3
            | ((transmit >= 96) as u8) << 2
            | ((receive >= 96) as u8) << 1
            | (transmit >= 96 || receive >= 96) as u8
    }

    /// Takes the controller's news, gives it the next frame, and waits for its next deadline.
    fn follow(&mut self, context: &mut Context) {
        loop {
            let events = self.bus.take_events();
            if events.is_empty() {
                break;
            }
            for event in events {
                self.take(context.t, event);
            }
        }
        self.change_mode(context);
        self.load(context.t);
        if let Some(level) = self.bus.take_drive() {
            self.txd = level;
        }
        self.registers[CANSTAT] = self.mode << 5;
        let at = self.bus.deadline();
        if at != self.armed {
            self.armed = at;
            // Timers cannot be taken back: an old one is known by its number.
            self.timer = self.timer.wrapping_add(1) % 0x8000_0000;
            if at != NEVER {
                context.timer(self.timer, at.saturating_sub(context.t));
            }
        }
        self.show(context);
    }

    fn take(&mut self, now: Ps, event: Event) {
        match event {
            Event::Received { frame, own } => {
                // Its own frames the chip receives in loopback mode only.
                if !own || self.mode == LOOPBACK {
                    self.receive(&frame);
                }
            }
            Event::Sent => {
                if let Some(n) = self.loaded.take() {
                    self.registers[TXCTRL[n]] &= !TXREQ;
                    self.registers[CANINTF] |= TX0IF << n;
                }
            }
            Event::Lost { dropped, .. } => {
                if let Some(n) = self.loaded {
                    self.registers[TXCTRL[n]] |= MLOA;
                    self.give_up(n, dropped);
                }
            }
            Event::Error {
                transmitting, dropped, ..
            } => {
                self.registers[CANINTF] |= MERRF;
                if let Some(n) = self.loaded.filter(|_| transmitting) {
                    self.registers[TXCTRL[n]] |= TXERR;
                    self.give_up(n, dropped);
                }
            }
            Event::Warning(on) | Event::Passive(on) => {
                if on {
                    self.registers[CANINTF] |= ERRIF;
                }
            }
            Event::BusOff { .. } => {
                self.registers[CANINTF] |= ERRIF;
                // It comes back by itself after 128 times 11 recessive bits (section 6.6).
                self.bus.start(now, self.timing());
            }
            Event::Recovered => {}
        }
    }

    /// A frame to be sent once, in one-shot mode or after an abort, is given up.
    fn give_up(&mut self, n: usize, dropped: bool) {
        if dropped {
            let aborted = if self.aborting { ABTF } else { 0 };
            self.registers[TXCTRL[n]] = self.registers[TXCTRL[n]] & !TXREQ | aborted;
            self.loaded = None;
        }
    }

    /// TXCAN, INT and the two buffer-full pins.
    fn show(&mut self, context: &mut Context) {
        let pending = self.registers[CANINTF] & self.registers[CANINTE];
        let buffer = |n: u8| {
            let control = self.registers[BFPCTRL];
            // BnBFE turns the pin on, BnBFM makes it follow the flag, else BnBFS is its level.
            (control & 4 << n != 0).then(|| {
                if control & 1 << n != 0 {
                    self.registers[CANINTF] & 1 << n == 0
                } else {
                    control & 16 << n != 0
                }
            })
        };
        let levels = [Some(self.txd), Some(pending == 0), buffer(0), buffer(1)];
        let levels = if self.powered { levels } else { [None; 4] };
        for ((output, driven), level) in self.outputs.iter().zip(&mut self.driven).zip(levels) {
            if let (Some(output), true) = (output, *driven != level) {
                *driven = level;
                output.drive(context, level);
            }
        }
    }

    fn read(&mut self, address: usize) -> u8 {
        let address = address & 127;
        match address {
            a if a & 15 == CANSTAT => {
                // ICOD: the enabled interrupt that comes first (register 10-2).
                let pending = self.registers[CANINTF] & self.registers[CANINTE];
                let code = [ERRIF, WAKIF, TX0IF, TX0IF << 1, TX0IF << 2, 1, 2]
                    .iter()
                    .position(|&flag| pending & flag != 0)
                    .map_or(0, |index| index as u8 + 1);
                self.mode << 5 | code << 1
            }
            a if a & 15 == CANCTRL => self.registers[CANCTRL],
            TEC => {
                if self.bus.bus_off() {
                    255
                } else {
                    self.bus.transmit_errors.min(255) as u8
                }
            }
            REC => self.bus.receive_errors.min(255) as u8,
            EFLG => self.errors(),
            // Filters and masks read as zero outside configuration mode (section 4.5).
            0x00..=0x0b | 0x10..=0x1b | 0x20..=0x27 if self.mode != CONFIGURATION => 0,
            _ => self.registers[address],
        }
    }

    fn write(&mut self, context: &mut Context, address: usize, value: u8) {
        let address = address & 127;
        let keep = |old: u8, mask: u8| old & !mask | value & mask;
        let configuring = self.mode == CONFIGURATION;
        match address {
            a if a & 15 == CANSTAT => {}
            a if a & 15 == CANCTRL => {
                self.registers[CANCTRL] = value;
                if value & ABAT != 0 {
                    (0..3).for_each(|n| self.request(n, false));
                }
                self.change_mode(context);
            }
            TEC | REC => {}
            0x00..=0x0b | 0x10..=0x1b | 0x20..=0x27 | CNF3..=CNF1 => {
                if configuring {
                    self.registers[address] = value;
                }
            }
            TXRTSCTRL => {
                if configuring {
                    self.registers[address] = keep(self.registers[address], 7);
                }
            }
            BFPCTRL => self.registers[address] = value & 0x3f,
            CANINTF => {
                self.registers[address] = value;
                // Setting WAKIF wakes it as the bus would (section 10.2).
                if value & WAKIF != 0 && self.mode == SLEEP {
                    self.wake(context);
                }
            }
            EFLG => self.registers[address] = value & 0xc0,
            0x30 | 0x40 | 0x50 => {
                let n = (address - 0x30) >> 4;
                self.registers[address] = keep(self.registers[address], 3);
                self.request(n, value & TXREQ != 0);
            }
            0x60 => self.registers[address] = keep(self.registers[address], 0x60 | BUKT),
            0x70 => self.registers[address] = keep(self.registers[address], 0x60),
            0x61..=0x6d | 0x71..=0x7d => {}
            _ => {
                // A buffer that waits to be sent is write protected.
                let waits = (0x30..0x60).contains(&address) && self.registers[address & 0x70] & TXREQ != 0;
                if !waits {
                    self.registers[address] = value;
                }
            }
        }
    }

    /// Out of sleep into listen-only mode.
    fn wake(&mut self, context: &mut Context) {
        self.registers[CANCTRL] = self.registers[CANCTRL] & 0x1f | LISTEN << 5;
        self.change_mode(context);
    }

    /// The changes of the supply and of the pins of the CAN side and RESET.
    fn pins(&mut self, context: &mut Context, node: NodeId) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 2.0;
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if powered != self.powered || held {
            self.powered = powered;
            self.clear();
            self.heard = context.level(self.rx);
        }
        if !self.powered || held {
            return;
        }
        if node == self.rx {
            let level = context.level(self.rx);
            if level != std::mem::replace(&mut self.heard, level) {
                if self.mode == SLEEP && !level && self.registers[CANINTE] & WAKIF != 0 {
                    self.registers[CANINTF] |= WAKIF;
                    self.wake(context);
                } else {
                    self.bus.edge(context.t, level);
                }
            }
        }
        for n in 0..3 {
            if self.requests[n] == Some(node) {
                let level = context.level(node);
                let state = 8 << n;
                let was = self.registers[TXRTSCTRL] & state != 0;
                self.registers[TXRTSCTRL] = self.registers[TXRTSCTRL] & !state | if level { state } else { 0 };
                // BnRTSM: a falling edge requests transmission (section 3.3).
                if was && !level && self.registers[TXRTSCTRL] & 1 << n != 0 {
                    self.request(n, true);
                }
            }
        }
    }
}

/// The identifier in SIDH, SIDL, EID8, EID0.
fn identifier(bytes: &[u8], extended: bool) -> u32 {
    let standard = u32::from(bytes[0]) << 3 | u32::from(bytes[1]) >> 5;
    if extended {
        standard << 18 | u32::from(bytes[1] & 3) << 16 | u32::from(bytes[2]) << 8 | u32::from(bytes[3])
    } else {
        standard
    }
}

impl SpiModel for Mcp2515 {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8 {
        // Reading a receive buffer with its own instruction clears its flag (section 12.4).
        if let Some(&instruction) = self.command.first()
            && !selected
            && instruction & 0xf9 == 0x90
        {
            self.registers[CANINTF] &= !(1 << (instruction >> 2 & 1));
            self.follow(context);
        }
        self.command.clear();
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if !self.powered {
            return 0;
        }
        self.command.push(byte);
        let (instruction, count) = (self.command[0], self.command.len());
        match instruction {
            0xc0 if count == 1 => {
                self.clear();
                self.follow(context);
                // Nothing more counts until the chip select rises.
                self.command.push(0xc0);
            }
            0x03 if count >= 2 => return self.read(usize::from(self.command[1]) + count - 2),
            0x02 if count >= 3 => {
                self.write(context, usize::from(self.command[1]) + count - 3, byte);
                self.follow(context);
            }
            0x05 if count == 4 => {
                let address = usize::from(self.command[1]) & 127;
                // On other registers the mask is taken as FFh (section 12.10).
                let modifiable = matches!(
                    address,
                    BFPCTRL | TXRTSCTRL | CNF3..=EFLG | 0x30 | 0x40 | 0x50 | 0x60 | 0x70
                ) || address & 15 == CANCTRL;
                let mask = if modifiable { self.command[2] } else { 0xff };
                let old = if address == EFLG {
                    self.errors()
                } else {
                    self.read(address)
                };
                self.write(context, address, old & !mask | byte & mask);
                self.follow(context);
            }
            0x40..=0x45 if count >= 2 => {
                let start = [0x31, 0x36, 0x41, 0x46, 0x51, 0x56][usize::from(instruction & 7)];
                self.write(context, start + count - 2, byte);
            }
            0x81..=0x87 if count == 1 => {
                (0..3)
                    .filter(|n| instruction >> n & 1 != 0)
                    .for_each(|n| self.request(n, true));
                self.follow(context);
            }
            0x90..=0x97 if instruction & 1 == 0 => {
                let start = [0x61, 0x66, 0x71, 0x76][usize::from(instruction >> 1 & 3)];
                return self.read(start + count - 1);
            }
            0xa0 => {
                let flags = self.registers[CANINTF];
                let mut status = flags & 3;
                for n in 0..3 {
                    status |= u8::from(self.registers[TXCTRL[n]] & TXREQ != 0) << (2 + 2 * n);
                    status |= u8::from(flags & TX0IF << n != 0) << (3 + 2 * n);
                }
                return status;
            }
            0xb0 => {
                let full = self.registers[CANINTF] & 3;
                let shown = if full & 1 != 0 { self.taken[0] } else { self.taken[1] };
                return full << 6 | if full != 0 { shown } else { 0 };
            }
            _ => {}
        }
        0
    }
}

impl Device for Mcp2515 {
    fn build(&mut self, build: &mut Build) {
        let source = "MCP2515 data sheet DS20001801".to_string();
        self.supply = build.pin("VDD|VCC");
        self.ground = build.pin("VSS|GND");
        let cs = build.pin("CS");
        let sck = build.pin("SCK|CLK");
        let si = build.pin("SI|MOSI");
        let so = build.pin("SO|MISO");
        self.wire = Some(SpiWire::new(build, self.supply, cs, sck, si, Some(so), 0));
        self.rx = build.pin("RXCAN|RX");
        let tx = build.pin("TXCAN|TX");
        self.outputs[0] = Some(PushPull::new(build, tx, self.supply));
        for (place, name) in [(1, "INT"), (2, "RX0BF"), (3, "RX1BF")] {
            self.outputs[place] = build.try_pin(name).map(|node| PushPull::new(build, node, self.supply));
        }
        for (n, name) in ["TX0RTS", "TX1RTS", "TX2RTS"].iter().enumerate() {
            self.requests[n] = build.try_pin(name);
            // The pins have pull-ups of 100 kohm (section 3.3).
            if let Some(node) = self.requests[n] {
                build.add(ElementDef::Resistor {
                    a: node,
                    b: self.supply,
                    ohms: 100e3,
                });
            }
        }
        // A RESET pin that nothing else is on is taken as pulled up.
        self.reset = build.try_pin("RESET").filter(|&node| build.design.nodes[node].pins > 1);
        build.power(self.supply, self.ground, 2.7, 5.5, source);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.pins(context, node);
        let mut wire = self.wire.take().unwrap();
        if self.powered {
            wire.input(context, node, self);
        }
        self.wire = Some(wire);
        self.follow(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id != self.timer || !self.powered {
            return;
        }
        self.armed = NEVER;
        let level = context.level(self.rx);
        self.bus.fire(context.t, level);
        self.follow(context);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        self.wire.as_ref().map(SpiWire::bit_wires)
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        let mut wire = self.wire.take().unwrap();
        wire.bits(context, bits, count, self);
        self.wire = Some(wire);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mode = ["normal", "sleep", "loopback", "listen only", "configuration"];
        json!({
            "kind": "can controller",
            "mode": mode[usize::from(self.mode)],
            "tec": self.bus.transmit_errors,
            "rec": self.bus.receive_errors,
            "bus off": self.bus.bus_off(),
        })
    }
}
