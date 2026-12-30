//! MCP3008 (10 bit) and MCP3208 (12 bit): eight channels over SPI (Microchip, data sheets
//! DS21295 and DS21298). The frame is counted bit by bit from the start bit, so any padding
//! of the program works, in SPI mode 0,0 and 1,1.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "mcp3x0x" => boxed(Mcp::new(spec)),
        _ => None,
    }
}

struct Mcp {
    spec: Spec,
    bits: u32,
    channels: [NodeId; 8],
    supply: NodeId,
    ground: NodeId,
    analog_ground: NodeId,
    reference: NodeId,
    cs: NodeId,
    clock: NodeId,
    input: NodeId,
    output: Option<PushPull>,
    current: ElId,
    selected: bool,
    clock_high: bool,
    /// Clocks since the start bit, none before it.
    count: Option<u32>,
    /// SGL/DIFF, D2, D1, D0.
    setup: u8,
    code: u16,
    volts: f64,
    name: String,
    /// What has been said once.
    told: Vec<&'static str>,
}

impl Mcp {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            bits: spec.num("bits", 10.0) as u32,
            channels: [0; 8],
            supply: 0,
            ground: 0,
            analog_ground: 0,
            reference: 0,
            cs: 0,
            clock: 0,
            input: 0,
            output: None,
            current: 0,
            selected: false,
            clock_high: false,
            count: None,
            setup: 0,
            code: 0,
            volts: 0.0,
            name: String::new(),
            told: Vec::new(),
        }
    }

    fn once(&mut self, context: &mut Context, severity: Severity, code: &'static str, message: String) {
        if !self.told.contains(&code) {
            self.told.push(code);
            context.note(severity, code, format!("{message}; {}", self.spec.source));
        }
    }

    fn drive(&self, context: &mut Context, level: Option<bool>) {
        if let Some(output) = self.output {
            output.drive(context, level);
        }
    }

    fn draw(&self, context: &mut Context) {
        // Operating current at 5 V while selected, standby otherwise.
        let (run, rest) = if self.bits == 10 {
            (425e-6, 5e-9)
        } else {
            (320e-6, 500e-9)
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let amps = if self.selected { run } else { rest };
        context.load(self.current, if volts >= 2.0 { amps } else { 0.0 }, volts);
    }

    /// The end of the sample period: the voltage becomes a code.
    fn convert(&mut self, context: &mut Context) {
        let zero = context.volts(self.analog_ground);
        let supply = context.volts(self.supply) - context.volts(self.ground);
        let reference = context.volts(self.reference) - zero;
        let channel = usize::from(self.setup & 7);
        let at = |input: usize| context.volts(self.channels[input]) - zero;
        let single = self.setup & 8 != 0;
        let plus = at(channel);
        // The pairs: the lowest bit of the channel says which of the two is positive.
        let minus = if single { 0.0 } else { at(channel ^ 1) };
        self.volts = plus - minus;
        let all = f64::from(1 << self.bits);
        self.code = (self.volts / reference.max(1e-9) * all).floor().clamp(0.0, all - 1.0) as u16;
        for (pin, volts) in [(channel, plus), (channel ^ usize::from(!single), minus)] {
            if volts < -0.65 || volts > supply + 0.65 {
                let message = format!(
                    "CH{pin} of {} is at {volts:.2} V, the pin takes -0.6 V to {:.2} V, absolute maximum ratings",
                    self.name,
                    supply + 0.6
                );
                self.once(context, Severity::Error, "pin-voltage", message);
            }
        }
        if !single && minus.abs() > 0.105 {
            let message = format!(
                "IN- of {} is at {minus:.2} V, it may be only 0.1 V from AGND",
                self.name
            );
            self.once(context, Severity::Warning, "differential-range", message);
        }
        if !(0.25..=supply + 0.05).contains(&reference) {
            let message = format!(
                "VREF of {} is at {reference:.2} V, it has to be from 0.25 V to VDD",
                self.name
            );
            self.once(context, Severity::Warning, "reference-range", message);
        }
    }

    /// The bit that goes out after clock number `count`: nothing, a null bit, the code from
    /// its top, then once more from its bottom, then zeros.
    fn bit(&self, count: u32) -> Option<bool> {
        let index = match count.checked_sub(5)? {
            0 => return Some(false),
            after if after <= self.bits => self.bits - after,
            after => after - self.bits,
        };
        Some(index < self.bits && self.code >> index & 1 != 0)
    }
}

impl Device for Mcp {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VDD|VCC");
        self.ground = build.pin("DGND|GND|VSS");
        self.analog_ground = build.try_pin("AGND").unwrap_or(self.ground);
        self.reference = build.pin("VREF");
        self.cs = build.pin("CS");
        self.clock = build.pin("CLK|SCK|SCLK");
        self.input = build.pin("DIN|MOSI");
        for (index, channel) in self.channels.iter_mut().enumerate() {
            *channel = build.pin(&format!("CH{index}"));
        }
        let output = build.pin("DOUT|MISO");
        self.output = Some(PushPull::new(build, output, self.supply));
        build.power(self.supply, self.ground, 2.7, 5.5, source.clone());
        for (name, node) in [("CS", self.cs), ("CLK", self.clock), ("DIN", self.input)] {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let selected = !context.level(self.cs) && context.volts(self.supply) - context.volts(self.ground) >= 2.0;
        let clock = context.level(self.clock);
        if selected != self.selected {
            self.selected = selected;
            self.clock_high = clock;
            self.count = None;
            self.setup = 0;
            self.drive(context, None);
            self.draw(context);
            return;
        }
        if clock == self.clock_high {
            return;
        }
        self.clock_high = clock;
        if !selected {
            return;
        }
        let bit = context.level(self.input);
        match (clock, self.count) {
            (true, None) if bit => self.count = Some(0),
            (true, Some(count)) => {
                let count = count.saturating_add(1);
                if count <= 4 {
                    self.setup = self.setup << 1 | bit as u8;
                }
                self.count = Some(count);
            }
            (false, Some(count)) => {
                if count == 5 {
                    self.convert(context);
                }
                let out = self.bit(count);
                self.drive(context, out);
            }
            _ => {}
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "adc", "channel": self.setup & 7, "volts": self.volts, "code": self.code })
    }
}
