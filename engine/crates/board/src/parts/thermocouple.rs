//! Thermocouple converters for type K, read over SPI: MAX6675 (Maxim 19-2235) and MAX31855
//! (Maxim 19-5793).

use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "max6675" => boxed(Thermocouple::new(spec, false)),
        "max31855" => boxed(Thermocouple::new(spec, true)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// Conversion time of the MAX6675: 0.17 s typical.
const SLOW: Ps = 170 * MS;
/// The MAX31855: 200 ms after power-on to the first result, then 70 ms typical each.
const START: Ps = 200 * MS;
const FAST: Ps = 70 * MS;
/// Reads in a row that cut a conversion short before it is said: one may be chance.
const TOO_SOON: u32 = 3;

struct Thermocouple {
    spec: Spec,
    /// The MAX31855, with its second temperature and more faults.
    long: bool,
    wire: Option<SpiWire>,
    name: String,
    supply: NodeId,
    ground: NodeId,
    cs: NodeId,
    current: ElId,
    /// Degrees Celsius at the joint and at the chip.
    celsius: f64,
    chip: f64,
    /// Open, shorted to ground, shorted to the supply.
    faults: [bool; 3],
    /// Set by `build`: T- is wired the wrong way for this chip.
    wrong_ground: bool,
    /// The last finished conversion, as it is shifted out, and the copy of a running read.
    word: u32,
    out: u32,
    sent: u32,
    selected: bool,
    converting: bool,
    aborted: u32,
    powered: bool,
    told: bool,
    round: u32,
}

impl Thermocouple {
    fn new(spec: &Spec, long: bool) -> Self {
        Self {
            spec: spec.clone(),
            long,
            wire: None,
            name: String::new(),
            supply: 0,
            ground: 0,
            cs: 0,
            current: 0,
            celsius: spec.num("temperature", 25.0),
            chip: spec.num("chip", 25.0),
            faults: [false; 3],
            wrong_ground: false,
            word: 0,
            out: 0,
            sent: 0,
            selected: false,
            converting: false,
            aborted: 0,
            powered: false,
            told: false,
            round: 0,
        }
    }

    fn convert(&mut self) {
        let [open, ground, supply] = self.faults;
        self.word = if self.long {
            // D31..D18 0.25 degrees signed, D16 fault, D15..D4 0.0625 degrees signed, D2..D0.
            let joint = (self.celsius / 0.25).round().clamp(-8192.0, 8191.0) as i32 as u32;
            let chip = (self.chip / 0.0625).round().clamp(-2048.0, 2047.0) as i32 as u32;
            let fault = (open || ground || supply) as u32;
            (joint & 0x3fff) << 18
                | fault << 16
                | (chip & 0xfff) << 4
                | (supply as u32) << 2
                | (ground as u32) << 1
                | open as u32
        } else {
            // D15 zero, D14..D3 0.25 degrees from 0, D2 open, D1 device id 0, D0 not driven.
            let code = (self.celsius / 0.25).round().clamp(0.0, 4095.0) as u32;
            (code << 3 | (open as u32) << 2) << 16
        };
    }

    /// Starts the conversion of the MAX6675, which runs while CS is high.
    fn begin(&mut self, context: &mut Context) {
        self.round += 1;
        self.converting = true;
        context.timer(self.round, SLOW);
    }

    fn check_power(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let powered = volts >= 3.0;
        if powered == self.powered {
            return;
        }
        self.powered = powered;
        self.round += 1;
        (self.word, self.converting, self.aborted) = (0, false, 0);
        // Supply current: 0.7 mA (MAX6675) and 0.9 mA (MAX31855) typical.
        let amps = match (powered, self.long) {
            (false, _) => 0.0,
            (true, false) => 0.7e-3,
            (true, true) => 0.9e-3,
        };
        context.load(self.current, amps, volts);
        if powered {
            if self.long {
                context.timer(self.round, START);
            } else if !self.selected {
                self.begin(context);
            }
        }
    }

    /// The byte of the running read that comes next.
    fn next(&mut self) -> u8 {
        let byte = self.out.to_be_bytes().get(self.sent as usize).copied().unwrap_or(0);
        self.sent += 1;
        byte
    }

    fn set(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let number = value.as_f64().or(value.as_bool().map(f64::from));
        let Some(number) = number.filter(|number| number.is_finite()) else {
            return Err(format!("{name} needs a number"));
        };
        match (name, self.long) {
            ("temperature", _) => self.celsius = number,
            ("open", _) => self.faults[0] = number >= 0.5,
            ("chipTemperature", true) => self.chip = number,
            ("shortGround", true) => self.faults[1] = number >= 0.5,
            ("shortSupply", true) => self.faults[2] = number >= 0.5,
            _ => return Err(format!("does not understand {name:?}")),
        }
        Ok(())
    }
}

impl SpiModel for Thermocouple {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8 {
        self.selected = selected;
        if !self.powered {
            (self.out, self.sent) = (0, 0);
            return 0;
        }
        if selected {
            if !self.long {
                // CS low stops the conversion; the result of the last whole one is read.
                if self.converting {
                    self.aborted += 1;
                    if self.aborted >= TOO_SOON && !self.told {
                        self.told = true;
                        let message = format!(
                            "{} is read again before its conversion of 0.17 s is over, so the reading never changes; {}, serial interface",
                            self.name, self.spec.source
                        );
                        context.note(Severity::Warning, "read-too-fast", message);
                    }
                }
                self.round += 1;
                self.converting = false;
            }
            (self.out, self.sent) = (self.word, 0);
            self.next()
        } else {
            if !self.long {
                self.begin(context);
            }
            0
        }
    }

    fn byte(&mut self, _context: &mut Context, _byte: u8) -> u8 {
        self.next()
    }
}

impl Device for Thermocouple {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD|VIN");
        self.ground = build.pin("GND");
        self.cs = build.pin("CS");
        let sck = build.pin("SCK|CLK");
        let miso = build.pin("SO|DO|MISO");
        let negative = build.try_pin("T-");
        let source = self.spec.source.clone();
        let module = self.spec.opt("module").is_some();
        let max = match (self.long, module) {
            (true, false) => 3.6,
            _ => 5.5,
        };
        build.power(self.supply, self.ground, 3.0, max, source.clone());
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        // A board with a regulator drives its 3.3 V out.
        let mut drive = self.supply;
        if let Some(volts) = self.spec.opt("regulator") {
            drive = build.fresh();
            build.add(ElementDef::Regulated {
                output: drive,
                reference: self.ground,
                supply: self.supply,
                volts,
            });
        }
        for (name, node) in [("CS", self.cs), ("SCK", sck)] {
            build.logic(name, node, drive, self.ground, Levels::Supply(0.3, 0.7), source.clone());
        }
        // The boards with screw terminals take care of T- themselves.
        if !module {
            let grounded = negative == Some(self.ground);
            self.wrong_ground = grounded == self.long;
        }
        let mosi = build.fresh();
        self.wire = Some(SpiWire::new(build, drive, self.cs, sck, mosi, Some(miso), 0));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            if self.wrong_ground {
                let message = if self.long {
                    format!(
                        "T- of {} is tied to ground; the data sheet says not to connect it to GND",
                        self.name
                    )
                } else {
                    format!(
                        "T- of {} is not tied to ground, so an open thermocouple is not noticed; {}, pin description",
                        self.name, self.spec.source
                    )
                };
                context.note(Severity::Warning, "thermocouple-ground", message);
            }
            return self.check_power(context);
        }
        if id != self.round || !self.powered {
            return;
        }
        self.converting = false;
        self.aborted = 0;
        self.convert();
        if self.long {
            context.timer(self.round, FAST);
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        self.set(name, value)
    }

    /// The temperatures of the type K tables of the data sheets, and the faults as switches.
    fn controls(&self) -> Vec<Control> {
        let range = if self.long { (-200.0, 1350.0) } else { (0.0, 1023.75) };
        let fault = |name, label, on: bool| Control::new(name, label, (0.0, 1.0), 1.0, "", f64::from(on));
        let mut controls = vec![
            Control::new(
                "temperature",
                "thermocouple temperature",
                range,
                0.25,
                "°C",
                self.celsius,
            ),
            fault("open", "thermocouple open", self.faults[0]),
        ];
        if self.long {
            controls.extend([
                Control::new(
                    "chipTemperature",
                    "chip temperature",
                    (-40.0, 125.0),
                    0.5,
                    "°C",
                    self.chip,
                ),
                fault("shortGround", "short to ground", self.faults[1]),
                fault("shortSupply", "short to supply", self.faults[2]),
            ]);
        }
        controls
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "thermocouple",
            "temperature": self.celsius,
            "chipTemperature": self.chip,
            "open": u8::from(self.faults[0]),
            "shortGround": u8::from(self.faults[1]),
            "shortSupply": u8::from(self.faults[2]),
        })
    }
}
