//! MPR121: twelve touch electrodes on I2C with an interrupt pin (Freescale data sheet MPR121).
//!
//! The capacitance is not measured: an electrode is touched when a finger lies on copper that is
//! one signal with its pin (touch pads), or when a person says so with `touch` and `release`.
//! A touch then moves the filtered data by `COUNTS` below the baseline, and the thresholds that
//! the program wrote decide. Proximity, the GPIO and LED pins and auto-configuration are not
//! modelled.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, FELT, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "mpr121" {
        return None;
    }
    let mut chip = Mpr121 {
        spec: spec.clone(),
        wire: None,
        supply: 0,
        ground: 0,
        current: 0,
        address_pin: None,
        scl: 0,
        sda: 0,
        interrupt: None,
        electrodes: [None; 12],
        names: Vec::new(),
        fingers: [0.0; 12],
        held: [false; 12],
        touched: 0,
        registers: [0; 256],
        at: 0,
        count: 0,
        powered: false,
        waiting: false,
        told: [false; 3],
    };
    chip.reset();
    boxed(chip)
}

/// Fall of the 10 bit data under a finger of 40 pF. Own choice: it depends on the pads and on the
/// charge current; usual thresholds are around 12 counts.
const COUNTS: f64 = 100.0;
/// Filtered data of an electrode that nothing touches. Own choice.
const BASELINE: f64 = 700.0;

const STATUS: usize = 0x00;
const FILTERED: usize = 0x04;
const BASE: usize = 0x1e;
const THRESHOLD: usize = 0x41;
const FILTER: usize = 0x5d;
const ECR: usize = 0x5e;
const RESET: usize = 0x80;

/// The end of a measurement that found something new.
const MEASURED: u32 = 0;

struct Mpr121 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    current: ElId,
    address_pin: Option<NodeId>,
    scl: NodeId,
    sda: NodeId,
    interrupt: Option<OpenDrain>,
    electrodes: [Option<NodeId>; 12],
    names: Vec<(String, usize)>,
    /// Farads that fingers add to each electrode's copper.
    fingers: [f64; 12],
    /// Touched by command.
    held: [bool; 12],
    /// The status bits.
    touched: u16,
    registers: [u8; 256],
    at: u8,
    count: usize,
    powered: bool,
    waiting: bool,
    told: [bool; 3],
}

impl Mpr121 {
    /// All registers are zero but the two of the front end ("Register operation").
    fn reset(&mut self) {
        self.registers = [0; 256];
        self.registers[0x5c] = 0x10;
        self.registers[FILTER] = 0x24;
        self.touched = 0;
        self.waiting = false;
    }

    /// Electrodes that are measured: ELE bits of the configuration register.
    fn enabled(&self) -> usize {
        usize::from(self.registers[ECR] & 15).min(12)
    }

    fn running(&self) -> bool {
        self.powered && self.registers[ECR] & 0x3f != 0
    }

    fn counts(&self, electrode: usize) -> f64 {
        let finger = if self.held[electrode] {
            40e-12
        } else {
            self.fingers[electrode]
        };
        (COUNTS * finger / 40e-12).min(BASELINE)
    }

    fn note(&mut self, context: &mut Context, which: usize, code: &'static str, words: &str) {
        if !self.told[which] {
            self.told[which] = true;
            context.note(Severity::Warning, code, format!("{words}; {}", self.spec.source));
        }
    }

    /// Time of a new status: samples times sample interval, from register 0x5D.
    fn period(&self) -> Ps {
        let filter = self.registers[FILTER];
        let samples = [4, 6, 10, 18][usize::from(filter >> 3 & 3)];
        samples * (1 << (filter & 7)) * MS
    }

    fn status(&self) -> u16 {
        (0..self.enabled()).fold(0, |status, electrode| {
            let [touch, release] = [0, 1].map(|which| f64::from(self.registers[THRESHOLD + 2 * electrode + which]));
            let counts = self.counts(electrode);
            let was = self.touched >> electrode & 1 != 0;
            let is = if was { counts > release } else { counts > touch };
            status | u16::from(is) << electrode
        })
    }

    /// Something may have changed: a measurement later shows it.
    fn measure(&mut self, context: &mut Context) {
        if self.running() && !self.waiting && self.status() != self.touched {
            self.waiting = true;
            context.timer(MEASURED, self.period());
        }
    }

    fn draw(&self, context: &mut Context) {
        // Average supply current by the sample interval; 3 uA in stop mode (DC characteristics).
        let amps = if !self.powered {
            0.0
        } else if !self.running() {
            3e-6
        } else {
            [393e-6, 199e-6, 102e-6, 54e-6, 29e-6, 17e-6, 11e-6, 8e-6][usize::from(self.registers[FILTER] & 7)]
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    fn address(&self, context: &Context) -> u8 {
        let Some(node) = self.address_pin else {
            return self.spec.num("addr", 0x5a as f64) as u8;
        };
        // ADDR on VSS, VDD, SDA or SCL.
        if node == self.sda {
            0x5c
        } else if node == self.scl {
            0x5d
        } else {
            let half = 0.5 * (context.volts(self.supply) - context.volts(self.ground));
            0x5a + u8::from(half > 0.0 && context.volts(node) - context.volts(self.ground) >= half)
        }
    }

    fn set(&mut self, context: &mut Context, register: usize, byte: u8) {
        match register {
            RESET if byte == 0x63 => {
                self.reset();
                self.draw(context);
            }
            ECR => {
                let was = self.running();
                self.registers[ECR] = byte;
                if !self.running() {
                    (self.touched, self.waiting) = (0, false);
                } else if !was && (0..self.enabled()).any(|electrode| self.registers[THRESHOLD + 2 * electrode] == 0) {
                    self.note(
                        context,
                        0,
                        "mpr121-threshold",
                        "it runs with a touch threshold of 0, so noise counts as a touch: write 0x41 to 0x58 first",
                    );
                }
                self.draw(context);
                self.measure(context);
            }
            // Status and data are read only.
            STATUS..0x1e => {}
            _ if self.running() && !(0x73..=0x7a).contains(&register) => self.note(
                context,
                1,
                "mpr121-run-mode",
                "a register was written while electrodes are measured and keeps its old value: write it with ECR (0x5E) at 0",
            ),
            _ => self.registers[register] = byte,
        }
    }

    fn get(&mut self, context: &mut Context, register: usize) -> u8 {
        match register {
            0 | 1 => {
                let finger = (0..12).any(|electrode| self.counts(electrode) > 0.0);
                if !self.running() && finger {
                    self.note(
                        context,
                        2,
                        "mpr121-stopped",
                        "the touch status is read while no electrode is measured, so it stays 0: write the electrode configuration (0x5E)",
                    );
                }
                self.touched.to_le_bytes()[register]
            }
            FILTERED..BASE => {
                let electrode = (register - FILTERED) / 2;
                let data = if self.running() && electrode < self.enabled() {
                    (BASELINE - self.counts(electrode)) as u16
                } else {
                    0
                };
                data.to_le_bytes()[register % 2]
            }
            BASE..0x2a if self.running() => {
                if register - BASE < self.enabled() {
                    (BASELINE as u16 >> 2) as u8
                } else {
                    0
                }
            }
            _ => self.registers[register],
        }
    }
}

impl I2cModel for Mpr121 {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.count = 0;
        let selected = self.powered && address == self.address(context);
        if selected {
            // The interrupt is over once the program comes to look.
            if let Some(interrupt) = self.interrupt {
                interrupt.low(context, false);
            }
        }
        selected
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.count += 1;
        if self.count == 1 {
            self.at = byte;
        } else {
            self.set(context, self.at.into(), byte);
            self.at = self.at.wrapping_add(1);
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let byte = self.get(context, self.at.into());
        self.at = self.at.wrapping_add(1);
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Mpr121 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VDD|VCC|3V3|3.3V|VIN");
        self.ground = build.pin("VSS|GND");
        self.scl = build.pin("SCL");
        self.sda = build.pin("SDA");
        self.address_pin = build.try_pin("ADDR|ADD");
        self.address_pin = self.address_pin.filter(|&node| build.design.nodes[node].pins > 1);
        // Below 2.75 V the regulator is left out: VREG then joins VDD.
        let joined = build.try_pin("VREG") == Some(self.supply);
        let least = if joined { 1.71 } else { 2.0 };
        build.power(self.supply, self.ground, least, 3.6, source.clone());
        for (name, node) in [("SCL", self.scl), ("SDA", self.sda)] {
            let levels = Levels::Supply(0.3, 0.7);
            build.logic(name, node, self.supply, self.ground, levels, source.clone());
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.wire = Some(I2cWire::new(build, self.scl, self.sda));
        let listening = build.inputs.len();
        if let Some(node) = build.try_pin("IRQ|INT") {
            self.interrupt = Some(OpenDrain::new(build, node));
        }
        for electrode in 0..12 {
            if let Some(node) = build.try_pin(&format!("ELE{electrode}")) {
                self.electrodes[electrode] = Some(node);
                self.names.push((build.design.net_name(node), electrode));
            }
        }
        build.inputs.truncate(listening);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 1.35;
        if powered != self.powered {
            self.powered = powered;
            self.reset();
            self.draw(context);
        }
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FELT {
            self.measure(context);
        } else if id == MEASURED && self.waiting {
            self.waiting = false;
            let status = self.status();
            if status != self.touched {
                self.touched = status;
                if let Some(interrupt) = self.interrupt {
                    interrupt.low(context, true);
                }
            }
        }
    }

    fn electrodes(&self) -> Vec<NodeId> {
        self.electrodes.iter().flatten().copied().collect()
    }

    fn felt(&mut self, farads: &[f64]) -> bool {
        let wired = self.electrodes.iter().enumerate().filter(|(_, node)| node.is_some());
        let mut news = false;
        for ((electrode, _), &farads) in wired.zip(farads) {
            news |= self.fingers[electrode] != farads;
            self.fingers[electrode] = farads;
        }
        news
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let touched = match name {
            "touch" => true,
            "release" => false,
            _ => return Err(format!("understands touch and release, not {name:?}")),
        };
        let wanted = crate::session::text(value);
        let electrode = self
            .names
            .iter()
            .find(|(net, _)| !net.is_empty() && *net == wanted)
            .map(|(_, electrode)| *electrode)
            .or_else(|| wanted.parse().ok().filter(|&electrode| electrode < 12))
            .ok_or_else(|| format!("has electrodes 0 to 11, not {wanted}"))?;
        self.held[electrode] = touched;
        self.measure(context);
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: self.spec.num("addr", 0x5a as f64) as u8,
            scl: self.scl,
            sda: self.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        let node = self.address_pin?;
        let ground = volts[self.ground];
        Some(if node == self.sda {
            0x5c
        } else if node == self.scl {
            0x5d
        } else {
            0x5a + u8::from(volts[node] - ground >= 0.5 * (volts[self.supply] - ground) && volts[node] > ground)
        })
    }

    fn state(&self, _seen: &Seen) -> Value {
        let touched: Vec<usize> = (0..12).filter(|electrode| self.touched >> electrode & 1 != 0).collect();
        json!({ "kind": "touch-sensor", "touched": touched, "running": self.running() })
    }
}
