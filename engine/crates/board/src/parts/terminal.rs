//! USB to UART bridge with a computer behind it: CP2102N, CH340, FT232. On a header without a
//! supply pin it is the adapter that somebody plugged there: powered by the computer, it listens
//! and takes nothing from the board.

use super::{Spec, boxed};
use crate::bus::{PushPull, UartRx};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC};
use std::collections::VecDeque;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "terminal" {
        return None;
    }
    let baud = spec.num("baud", 115_200.0) as u32;
    boxed(Terminal {
        spec: spec.clone(),
        supply: 0,
        ground: 0,
        load: 0,
        rxd: 0,
        txd: PushPull::default(),
        handshake: [None; 2],
        asserted: [false; 2],
        powered: false,
        baud,
        receiver: UartRx::at(baud),
        high: true,
        own: false,
        text: Vec::new(),
        warned: false,
        bits: VecDeque::new(),
        sending: false,
    })
}

const RECEIVE: u32 = 0;
const SEND: u32 = 1;
const LOOK: u32 = 2;

struct Terminal {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    load: ElId,
    rxd: NodeId,
    txd: PushPull,
    /// DTR and RTS, low while asserted.
    handshake: [Option<PushPull>; 2],
    asserted: [bool; 2],
    powered: bool,
    baud: u32,
    receiver: UartRx,
    high: bool,
    /// The board does not power it.
    own: bool,
    /// Bytes of a character that is not complete yet.
    text: Vec<u8>,
    warned: bool,
    /// Levels still to be sent, one per bit.
    bits: VecDeque<bool>,
    sending: bool,
}

impl Terminal {
    fn bit(&self) -> Ps {
        SEC / self.baud.max(1) as Ps
    }

    fn outputs(&self, context: &mut Context) {
        if self.own {
            return;
        }
        let level = |high| self.powered.then_some(high);
        self.txd.drive(context, level(true));
        for (line, asserted) in self.handshake.iter().zip(self.asserted) {
            if let Some(line) = line {
                line.drive(context, level(!asserted));
            }
        }
    }

    fn look(&mut self, context: &mut Context) {
        let volts = self.supplied(context);
        let powered = volts >= 0.9 * self.spec.num("min", 3.0);
        if powered != self.powered {
            self.powered = powered;
            self.receiver = UartRx::at(self.baud);
            self.bits.clear();
            self.outputs(context);
        }
        let own = if powered { self.spec.num("iq", 10e-3) } else { 0.0 };
        if !self.own {
            context.load(self.load, own, volts);
        }
    }

    /// Volts that the bridge works from.
    fn supplied(&self, context: &Context) -> f64 {
        match self.own {
            // The logic level of the bridges above.
            true => 3.3,
            false => context.volts(self.supply) - context.volts(self.ground),
        }
    }

    fn receive(&mut self, context: &mut Context) {
        self.receiver.poll(context.t);
        self.text.append(&mut self.receiver.bytes);
        let whole = crate::board::whole_characters(&mut self.text);
        if !whole.is_empty() {
            context.say(whole);
        }
        if std::mem::take(&mut self.receiver.errors) > 0 && !std::mem::replace(&mut self.warned, true) {
            context.note(
                Severity::Warning,
                "uart-baud",
                format!(
                    "a byte without a valid stop bit: does the program send at {} baud?",
                    self.baud
                ),
            );
        }
        if let Some(due) = self.receiver.due() {
            context.timer(RECEIVE, due - context.t);
        }
    }

    fn send(&mut self, context: &mut Context) {
        self.sending = !self.bits.is_empty();
        if let Some(level) = self.bits.pop_front() {
            self.txd.drive(context, self.powered.then_some(level));
            context.timer(SEND, self.bit());
        }
    }
}

impl Device for Terminal {
    fn build(&mut self, build: &mut Build) {
        const SUPPLY: &str = "VCC|VDD|VREGIN|3V3|VIO";
        self.ground = build.pin("GND|VSS|EP");
        let supply = build.try_pin(SUPPLY);
        if supply.is_none() {
            self.own = true;
            self.supply = self.ground;
            self.rxd = build.pin("RXD|RX");
            build.timer(LOOK, 0);
            return;
        }
        self.supply = build.pin(SUPPLY);
        let (min, max) = (self.spec.num("min", 3.0), self.spec.num("max", 5.5));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        self.load = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.rxd = build.pin("RXD|RX");
        if let Some(ohms) = self.spec.opt("pullup") {
            build.add(ElementDef::Resistor {
                a: self.supply,
                b: self.rxd,
                ohms,
            });
        }
        let txd = build.pin("TXD|TX");
        self.txd = PushPull::new(build, txd, self.supply);
        for (line, name) in self.handshake.iter_mut().zip(["DTR", "RTS"]) {
            if let Some(node) = build.try_pin(name) {
                *line = Some(PushPull::new(build, node, self.supply));
            }
        }
        build.timer(LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, volts: f64) {
        if node == self.supply {
            self.look(context);
        }
        if node != self.rxd || !self.powered {
            return;
        }
        // CP2102N data sheet, table 3.8: high from VIO - 0.6 V on, low below 0.6 V.
        let level = volts - context.volts(self.ground);
        let supply = self.supplied(context);
        let high = if self.high { level > 0.6 } else { level >= supply - 0.6 };
        if high != self.high {
            self.high = high;
            let waited = self.receiver.due().is_some();
            self.receiver.edge(context.t, high);
            if let Some(due) = self.receiver.due().filter(|_| !waited) {
                context.timer(RECEIVE, due - context.t);
            }
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            RECEIVE => {
                if self.receiver.due().is_some_and(|due| due <= context.t) {
                    self.receive(context);
                }
            }
            SEND => self.send(context),
            _ => {
                self.look(context);
                context.timer(LOOK, MS);
            }
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value) {
            ("send", Value::String(_)) if self.own => return Err("it only listens: no TXD on this header".into()),
            ("send", Value::String(text)) => {
                for byte in text.bytes() {
                    self.bits.push_back(false);
                    self.bits.extend((0..8).map(|bit| byte >> bit & 1 != 0));
                    self.bits.push_back(true);
                }
                if !self.sending {
                    self.send(context);
                }
            }
            ("baud", _) => {
                let baud = value.as_u64().filter(|baud| (1..=3_000_000).contains(baud));
                self.baud = baud.ok_or("baud needs a number up to 3000000")? as u32;
                self.receiver = UartRx::at(self.baud);
                self.warned = false;
            }
            ("dtr" | "rts", _) => {
                let on = value.as_bool().or(value.as_f64().map(|number| number != 0.0));
                self.asserted[(name == "rts") as usize] = on.ok_or_else(|| format!("{name} needs true or false"))?;
                self.outputs(context);
            }
            _ => return Err(format!("understands send, baud, dtr and rts, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state =
            json!({ "kind": "terminal", "baud": self.baud, "dtr": self.asserted[0], "rts": self.asserted[1] });
        // Without a supply pin there is no TXD either: nothing can be typed to the board.
        if self.own {
            state["listens"] = json!(true);
        }
        state
    }
}
