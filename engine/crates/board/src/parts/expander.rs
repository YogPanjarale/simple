//! Port expanders on I2C: PCF8574 and PCF8574A (TI SCPS068 and SCPS069) and MCP23017
//! (Microchip DS20001952).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::US;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "pcf8574" => boxed(Pcf8574::new(spec)),
        "mcp23017" => boxed(Mcp23017::new(spec)),
        _ => None,
    }
}

const OPEN: f64 = f64::INFINITY;
/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = 0;
/// The levels of the ports have settled after a write.
const SETTLED: u32 = 1;
/// The end of the strong pull-up of a PCF8574.
const RELAXED: u32 = 2;

/// What both chips have: supply, ground and three address pins.
#[derive(Clone, Copy, Default)]
struct Body {
    supply: NodeId,
    ground: NodeId,
    straps: [Option<NodeId>; 3],
}

impl Body {
    fn volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    /// Above half the supply.
    fn high(&self, context: &Context, node: NodeId) -> bool {
        context.volts(node) - context.volts(self.ground) >= 0.5 * self.volts(context)
    }

    fn address(&self, base: u8, high: impl Fn(NodeId) -> bool) -> u8 {
        self.straps.iter().enumerate().fold(base, |address, (bit, node)| {
            address | (node.is_some_and(&high) as u8) << bit
        })
    }

    fn strapped(&self, base: u8, volts: &[f64]) -> u8 {
        let half = 0.5 * (volts[self.supply] - volts[self.ground]);
        self.address(base, |node| half > 0.0 && volts[node] - volts[self.ground] >= half)
    }

    fn build(build: &mut Build, min: f64, max: f64, source: &str) -> (Self, NodeId, NodeId) {
        let supply = build.pin("VCC|VDD");
        let ground = build.pin("GND|VSS");
        let scl = build.pin("SCL|SCK");
        let sda = build.pin("SDA");
        build.power(supply, ground, min, max, source.into());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.into());
        }
        let straps = [build.try_pin("A0"), build.try_pin("A1"), build.try_pin("A2")];
        let body = Self { supply, ground, straps };
        (body, scl, sda)
    }
}

/// One pin of a PCF8574: a strong switch to ground and a weak source to the supply.
#[derive(Clone, Copy, Default)]
struct Quasi {
    node: NodeId,
    low: ElId,
    high: ElId,
}

struct Pcf8574 {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    ports: [Quasi; 8],
    interrupt: Option<OpenDrain>,
    latch: u8,
    /// The ports as they were at the last read or write: INT tells of a difference.
    known: u8,
    settling: u32,
    strong: bool,
    powered: bool,
    active: bool,
}

impl Pcf8574 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            ports: Default::default(),
            interrupt: None,
            latch: 0xff,
            known: 0xff,
            settling: 0,
            strong: false,
            powered: false,
            active: false,
        }
    }

    fn base(&self) -> u8 {
        self.spec.num("addr", 0x20 as f64) as u8
    }

    fn levels(&self, context: &Context) -> u8 {
        (0..8).fold(0, |byte, bit| {
            byte | (self.body.high(context, self.ports[bit].node) as u8) << bit
        })
    }

    fn drive(&self, context: &mut Context) {
        // A high is a current source of 100 uA, and of 1 mA for a moment after a write
        // (electrical characteristics, IOH and IOHT). Here a resistor that gives that
        // current into ground, so that the pin never leaves the supply.
        let amps = if self.strong { 1e-3 } else { 100e-6 };
        let volts = self.body.volts(context);
        for (bit, port) in self.ports.iter().enumerate() {
            let high = self.latch >> bit & 1 != 0;
            // 25 mA at 1 V on a low output (IOL).
            context.resistance(port.low, if self.powered && !high { 40.0 } else { OPEN });
            context.resistance(port.high, if self.powered && high { volts / amps } else { OPEN });
        }
    }

    fn interrupt(&mut self, context: &mut Context) {
        let active = self.powered && self.settling == 0 && self.levels(context) != self.known;
        if active != self.active {
            self.active = active;
            if let Some(output) = self.interrupt {
                output.low(context, active);
            }
        }
    }

    fn check_power(&mut self, context: &mut Context) {
        // VCC from 2.5 V (recommended operating conditions).
        let powered = self.body.volts(context) >= 2.5;
        if powered != self.powered {
            self.powered = powered;
            self.latch = 0xff;
            self.drive(context);
            self.settle(context);
        }
    }

    /// The outputs are valid 4 us after the write (tpv); until then INT rests.
    fn settle(&mut self, context: &mut Context) {
        self.settling += 1;
        context.timer(SETTLED, 4 * US);
    }
}

impl I2cModel for Pcf8574 {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.powered && address == self.body.address(self.base(), |node| self.body.high(context, node))
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.latch = byte;
        self.strong = true;
        context.timer(RELAXED, 5 * US);
        self.drive(context);
        self.settle(context);
        self.interrupt(context);
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        self.known = self.levels(context);
        self.interrupt(context);
        self.known
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Pcf8574 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        let (body, scl, sda) = Body::build(build, 2.5, 6.0, &source);
        self.body = body;
        for (bit, port) in self.ports.iter_mut().enumerate() {
            port.node = build.pin(&format!("P{bit}|P0{bit}"));
            port.low = build.add(ElementDef::Resistor {
                a: port.node,
                b: body.ground,
                ohms: OPEN,
            });
            port.high = build.add(ElementDef::Resistor {
                a: body.supply,
                b: port.node,
                ohms: OPEN,
            });
            // Recommended operating conditions: IOL 25 mA at most.
            build.limit(
                port.low,
                &format!("output P{bit}"),
                Limit {
                    amps: 0.025,
                    source: source.clone(),
                    ..Limit::default()
                },
            );
        }
        self.interrupt = build.try_pin("INT").map(|node| OpenDrain::new(build, node));
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
        self.interrupt(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            FIRST_LOOK => self.check_power(context),
            SETTLED => {
                self.settling -= 1;
                if self.settling == 0 {
                    self.known = self.levels(context);
                    self.interrupt(context);
                }
            }
            _ => {
                self.strong = false;
                self.drive(context);
            }
        }
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: self.base(),
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.body.strapped(self.base(), volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "expander", "out": self.latch, "interrupt": self.active })
    }
}

// Registers of the MCP23017 by their place within one port (table 3-5, BANK = 1).
const IODIR: usize = 0;
const IPOL: usize = 1;
const GPINTEN: usize = 2;
const DEFVAL: usize = 3;
const INTCON: usize = 4;
const IOCON: usize = 5;
const GPPU: usize = 6;
const INTF: usize = 7;
const INTCAP: usize = 8;
const GPIO: usize = 9;
const OLAT: usize = 10;

// Bits of IOCON.
const BANK: u8 = 0x80;
const MIRROR: u8 = 0x40;
const SEQOP: u8 = 0x20;
const ODR: u8 = 0x04;
const INTPOL: u8 = 0x02;

#[derive(Clone, Copy, Default)]
struct Gpio {
    node: NodeId,
    low: ElId,
    high: ElId,
    pull: ElId,
}

#[derive(Clone, Copy, Default)]
struct Interrupt {
    low: ElId,
    high: ElId,
    present: bool,
}

struct Mcp23017 {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    /// Port A, then port B.
    pins: [Gpio; 16],
    outputs: [Interrupt; 2],
    reset: Option<NodeId>,
    reset_open: bool,
    name: String,
    /// Per port; INTF, INTCAP and OLAT are kept here, GPIO is read from the pins.
    registers: [[u8; 11]; 2],
    /// The values of the last look, for interrupt on change.
    previous: [u8; 2],
    at: u8,
    first: bool,
    /// Powered and not held in reset.
    running: bool,
}

impl Mcp23017 {
    fn new(spec: &Spec) -> Self {
        let mut chip = Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            pins: [Gpio::default(); 16],
            outputs: Default::default(),
            reset: None,
            reset_open: false,
            name: String::new(),
            registers: [[0; 11]; 2],
            previous: [0; 2],
            at: 0,
            first: false,
            running: false,
        };
        chip.clear();
        chip
    }

    /// Table 3-1: all inputs, everything else zero.
    fn clear(&mut self) {
        self.registers = [[0; 11]; 2];
        self.registers[0][IODIR] = 0xff;
        self.registers[1][IODIR] = 0xff;
        self.at = 0;
    }

    fn iocon(&self) -> u8 {
        self.registers[0][IOCON]
    }

    /// Port and register of an address (tables 3-4 and 3-5).
    fn place(&self, address: u8) -> Option<(usize, usize)> {
        let (port, register) = if self.iocon() & BANK != 0 {
            (address as usize >> 4, address as usize & 15)
        } else {
            (address as usize & 1, address as usize >> 1)
        };
        (port < 2 && register <= OLAT).then_some((port, register))
    }

    /// Section 3.2.1: in sequential mode the pointer counts on; in byte mode it stays, or
    /// goes to and fro between the two ports when BANK = 0.
    fn advance(&mut self) {
        let bank = self.iocon() & BANK != 0;
        self.at = match (self.iocon() & SEQOP != 0, bank) {
            (true, true) => self.at,
            (true, false) => self.at ^ 1,
            (false, false) => (self.at + 1) % 0x16,
            (false, true) => match self.at {
                0x0a => 0x10,
                0x1a.. => 0,
                at => at + 1,
            },
        };
    }

    /// What GPIO reads.
    fn value(&self, context: &Context, port: usize) -> u8 {
        let levels = (0..8).fold(0, |byte, bit| {
            byte | (self.body.high(context, self.pins[port * 8 + bit].node) as u8) << bit
        });
        levels ^ self.registers[port][IPOL] & self.registers[port][IODIR]
    }

    fn drive(&self, context: &mut Context) {
        for (index, pin) in self.pins.iter().enumerate() {
            let (registers, mask) = (&self.registers[index / 8], 1 << (index % 8));
            let output = self.running && registers[IODIR] & mask == 0;
            let high = registers[OLAT] & mask != 0;
            // Within VOL 0.6 V at 8 mA and VOH VDD - 0.7 V at 3 mA (section 2.0).
            context.resistance(pin.low, if output && !high { 50.0 } else { OPEN });
            context.resistance(pin.high, if output && high { 80.0 } else { OPEN });
            // GPPU: 100 kohm on a pin that is an input.
            let pulled = self.running && !output && registers[GPPU] & mask != 0;
            context.resistance(pin.pull, if pulled { 100e3 } else { OPEN });
        }
    }

    fn drive_interrupts(&self, context: &mut Context) {
        let iocon = self.iocon();
        for (port, output) in self.outputs.iter().enumerate() {
            if !output.present {
                continue;
            }
            let pending = |port: usize| self.registers[port][INTF] != 0;
            let active = if iocon & MIRROR != 0 {
                pending(0) || pending(1)
            } else {
                pending(port)
            };
            // Section 3.5.6: ODR overrides INTPOL.
            let level = if iocon & ODR != 0 {
                active.then_some(false)
            } else {
                Some(active == (iocon & INTPOL != 0))
            };
            let level = level.filter(|_| self.running);
            context.resistance(output.low, if level == Some(false) { 50.0 } else { OPEN });
            context.resistance(output.high, if level == Some(true) { 80.0 } else { OPEN });
        }
    }

    /// Section 3.7: interrupt on change, or while a pin differs from DEFVAL.
    fn look(&mut self, context: &mut Context) {
        if !self.running {
            return;
        }
        for port in 0..2 {
            let value = self.value(context, port);
            let registers = &mut self.registers[port];
            let cause = registers[GPINTEN]
                & (registers[INTCON] & (value ^ registers[DEFVAL])
                    | !registers[INTCON] & (value ^ self.previous[port]));
            // While one is pending, INTF and INTCAP keep what they have.
            if registers[INTF] == 0 && cause != 0 {
                registers[INTF] = cause;
                registers[INTCAP] = value;
            }
            self.previous[port] = value;
        }
        self.drive_interrupts(context);
    }

    fn check_power(&mut self, context: &mut Context) {
        // VDD from 1.8 V (section 2.0); RESET low holds the chip.
        let powered = self.body.volts(context) >= 1.8;
        let released = self.reset.is_none_or(|node| self.body.high(context, node));
        let running = powered && released;
        if running != self.running {
            self.running = running;
            self.clear();
            self.previous = [self.value(context, 0), self.value(context, 1)];
            self.drive(context);
            self.drive_interrupts(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, byte: u8) {
        let Some((port, register)) = self.place(self.at) else {
            return;
        };
        match register {
            INTF | INTCAP => return,
            IOCON => {
                // One register for both ports; bit 0 is not there.
                self.registers[0][IOCON] = byte & 0xfe;
                self.registers[1][IOCON] = byte & 0xfe;
            }
            // A write to GPIO goes to the output latch.
            GPIO | OLAT => self.registers[port][OLAT] = byte,
            GPINTEN => {
                self.registers[port][register] = byte;
                self.previous[port] = self.value(context, port);
            }
            _ => self.registers[port][register] = byte,
        }
        self.drive(context);
        self.look(context);
        // And once more when the pins have followed.
        context.timer(SETTLED, 2 * US);
    }
}

impl I2cModel for Mcp23017 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        let own = self.body.address(0x20, |node| self.body.high(context, node));
        if !self.running || address != own {
            return false;
        }
        self.first = !read;
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte;
        } else {
            self.write_register(context, byte);
            self.advance();
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let mut byte = 0;
        if let Some((port, register)) = self.place(self.at) {
            byte = match register {
                GPIO => self.value(context, port),
                _ => self.registers[port][register],
            };
            // Reading GPIO or INTCAP ends the interrupt of the port; a pin that still
            // differs from DEFVAL raises it again.
            if matches!(register, GPIO | INTCAP) {
                self.registers[port][INTF] = 0;
                self.look(context);
            }
        }
        self.advance();
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Mcp23017 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        let (body, scl, sda) = Body::build(build, 1.8, 5.5, &source);
        self.body = body;
        self.name = build.part().id.clone();
        for index in 0..16 {
            let name = format!("GP{}{}", ['A', 'B'][index / 8], index % 8);
            let node = build.pin(&name);
            let mut switch = |a, b| build.add(ElementDef::Resistor { a, b, ohms: OPEN });
            let pin = Gpio {
                node,
                low: switch(node, body.ground),
                high: switch(body.supply, node),
                pull: switch(body.supply, node),
            };
            // Absolute maximum ratings: 25 mA sunk or sourced by one pin.
            for element in [pin.low, pin.high] {
                let limit = Limit {
                    amps: 0.025,
                    source: source.clone(),
                    ..Limit::default()
                };
                build.limit(element, &format!("output {name}"), limit);
            }
            self.pins[index] = pin;
        }
        for (port, name) in ["INTA", "INTB"].into_iter().enumerate() {
            if let Some(node) = build.try_pin(name) {
                let mut switch = |a, b| build.add(ElementDef::Resistor { a, b, ohms: OPEN });
                self.outputs[port] = Interrupt {
                    low: switch(node, body.ground),
                    high: switch(body.supply, node),
                    present: true,
                };
            }
        }
        self.reset = build.try_pin("RESET");
        if let Some(node) = self.reset {
            self.reset_open = build.design.nodes[node].pins <= 1;
            build.logic(
                "RESET",
                node,
                body.supply,
                body.ground,
                Levels::Supply(0.2, 0.8),
                source.clone(),
            );
        }
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            if self.reset_open {
                let message = format!(
                    "RESET of {} is not connected: it has to be tied to the supply or driven; MCP23017 data sheet, table 1-1",
                    self.name
                );
                context.note(Severity::Warning, "reset-open", message);
            }
            self.check_power(context);
        }
        self.look(context);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: 0x20,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.body.strapped(0x20, volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        let word = |register: usize| u16::from_le_bytes([self.registers[0][register], self.registers[1][register]]);
        json!({
            "kind": "expander",
            "inputs": word(IODIR),
            "out": word(OLAT),
            "interrupt": word(INTF) != 0,
        })
    }
}
