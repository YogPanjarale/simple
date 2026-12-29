//! WS2812B: an LED with three colours and a one-wire input. With `pixels=N` it is a chain of N of
//! them as one part: a panel of hundreds of single parts, each passing on the bits of all those
//! behind it, costs work with the square of its size.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    let pixels = spec.num("pixels", 1.0) as usize;
    match spec.kind.as_str() {
        "ws2812" if !(1..=MOST_PIXELS).contains(&pixels) => {
            Some(Err(format!("a chain of pixels has 1 to {MOST_PIXELS} of them")))
        }
        "ws2812" => boxed(Ws2812 {
            colours: vec![[0; 3]; pixels],
            coming: vec![[0; 3]; pixels],
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            input: 0,
            output: 0,
            current: 0,
            loaded_at: 0.0,
            awake: false,
            high: false,
            rose: 0,
            bits: 0,
            shift: 0,
            total: 0,
            pass: false,
            latch_at: 0,
            latch_waits: false,
            told: false,
        }),
        _ => None,
    }
}

const MOST_PIXELS: usize = 1024;

/// Current of the chip with its LEDs dark. Typical value of the old model, not
/// in every data sheet.
const DARK: f64 = 0.6e-3;

/// Resistance of the output, and how long a bit takes from DIN to DOUT.
const OUTPUT_OHMS: f64 = 50.0;
const PASS_ON: Ps = 200_000;

const LATCH: u32 = 0;
const OUTPUT_HIGH: u32 = 1;
const OUTPUT_LOW: u32 = 2;

/// Decodes the real pulse lengths, so wrong timing or a level below its input
/// threshold goes wrong here as it does on the bench.
struct Ws2812 {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    input: NodeId,
    output: ElId,
    current: ElId,
    /// Supply for which the current is set.
    loaded_at: f64,
    /// Has the voltage to work.
    awake: bool,
    high: bool,
    rose: Ps,
    /// Own bits so far, and all bits since the last pause.
    bits: u32,
    shift: u32,
    total: u32,
    /// The bit that comes in is for the LEDs behind.
    pass: bool,
    /// What each LED shows, and what it has been sent since the last pause.
    colours: Vec<[u8; 3]>,
    coming: Vec<[u8; 3]>,
    latch_at: Ps,
    latch_waits: bool,
    told: bool,
}

impl Ws2812 {
    fn supply_volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn set_current(&mut self, context: &mut Context) {
        let sum: u32 = self.colours.iter().flatten().map(|&part| part as u32).sum();
        let light = self.spec.num("led", 12e-3) * sum as f64 / 255.0;
        self.loaded_at = self.supply_volts(context);
        let dark = DARK * self.colours.len() as f64;
        let amps = if self.awake { dark + light } else { 0.0 };
        context.load(self.current, amps, self.loaded_at);
    }

    fn falls(&mut self, context: &mut Context) {
        self.total += 1;
        if self.pass {
            context.timer(OUTPUT_LOW, PASS_ON);
        } else {
            // T0H is 220 to 380 ns, T1H 580 to 1600 ns: decided in the middle.
            let one = context.t - self.rose > 480_000;
            self.shift = self.shift << 1 | one as u32;
            self.bits += 1;
            if self.bits.is_multiple_of(24) {
                // Green comes first, then red and blue.
                let [_, green, red, blue] = self.shift.to_be_bytes();
                self.coming[self.bits as usize / 24 - 1] = [red, green, blue];
            }
        }
        // Shows its colour after a pause, 280 us for the V5 type.
        let pause = (self.spec.num("reset", 280e-6) * 1e12) as Ps;
        self.latch_at = context.t + pause;
        if !self.latch_waits {
            self.latch_waits = true;
            context.timer(LATCH, pause);
        }
    }

    fn latch(&mut self, context: &mut Context) {
        let extra = self.total % 24;
        let whole = self.bits as usize / 24;
        if whole > 0 {
            self.colours[..whole].copy_from_slice(&self.coming[..whole]);
            self.set_current(context);
            if extra != 0 && !self.told {
                self.told = true;
                context.note(
                    Severity::Warning,
                    "frame-shift",
                    format!(
                        "got {} bits without a pause, {extra} more than whole LEDs take: colours land in the wrong place; {}",
                        self.total, self.spec.source
                    ),
                );
            }
        } else if self.bits > 0 && !self.told {
            self.told = true;
            context.note(
                Severity::Warning,
                "short-frame",
                format!(
                    "got only {} of 24 bits before the pause; {}",
                    self.bits, self.spec.source
                ),
            );
        }
        (self.bits, self.total, self.shift, self.pass) = (0, 0, 0, false);
    }
}

impl Device for Ws2812 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VDD|VCC|5V|+5V");
        self.ground = build.pin("VSS|GND");
        self.input = build.pin("DIN|DI|IN|4");
        let output = build.pin("DOUT|DO|OUT|2");
        let (supply, ground) = (self.supply, self.ground);
        let source = self.spec.source.clone();
        let (min, max) = (self.spec.num("min", 3.7), self.spec.num("max", 5.3));
        build.power(supply, ground, min, max, source.clone());
        build.logic("DIN", self.input, supply, ground, Levels::Supply(0.3, 0.7), source);
        self.current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        let inside = build.fresh();
        self.output = build.add(ElementDef::Voltage {
            plus: inside,
            minus: ground,
            volts: 0.0,
        });
        build.add(ElementDef::Resistor {
            a: inside,
            b: output,
            ohms: OUTPUT_OHMS,
        });
        build.timer(OUTPUT_LOW, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let supply = self.supply_volts(context);
        let awake = supply >= self.spec.num("works", 2.7);
        if awake != self.awake {
            self.awake = awake;
            (self.bits, self.total, self.shift, self.pass) = (0, 0, 0, false);
            self.colours.fill([0; 3]);
            self.set_current(context);
        } else if awake && (supply - self.loaded_at).abs() > 0.02 * supply {
            self.set_current(context);
        }
        if node != self.input {
            return;
        }
        // The guaranteed levels are 0.3 and 0.7 of the supply; it switches in the middle.
        let high = awake && context.volts(self.input) - context.volts(self.ground) > 0.5 * supply;
        if high == self.high {
            return;
        }
        self.high = high;
        if !awake {
            return;
        }
        if high {
            self.rose = context.t;
            self.pass = self.bits as usize >= 24 * self.colours.len();
            if self.pass {
                context.timer(OUTPUT_HIGH, PASS_ON);
            }
        } else {
            self.falls(context);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == LATCH {
            self.latch_waits = context.t < self.latch_at;
            if self.latch_waits {
                context.timer(LATCH, self.latch_at - context.t);
            } else {
                self.latch(context);
            }
            return;
        }
        let high = id == OUTPUT_HIGH && self.awake;
        let volts = if high { self.supply_volts(context) } else { 0.0 };
        context.voltage(self.output, volts);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = json!({ "kind": "rgb", "rgb": self.colours[0] });
        if self.colours.len() > 1 {
            state["leds"] = json!(self.colours);
        }
        state
    }
}
