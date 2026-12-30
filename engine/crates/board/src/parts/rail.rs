//! The supply of a sensor that comes bare or on a small board with its own 3.3 V regulator.

use crate::design::NodeId;
use crate::device::{Build, Context, ElId, ElementDef};

#[derive(Clone, Copy, Default)]
pub(super) struct Rail {
    pub supply: NodeId,
    pub ground: NodeId,
    /// Feeds the logic: a supply of its own for the pins, the supply, or the regulator's output.
    pub logic: NodeId,
    regulator: Option<ElId>,
    regulated: f64,
    current: ElId,
}

impl Rail {
    /// `range` is what the bare chip takes and `io` the names of its supply for the pins.
    pub fn build(build: &mut Build, module: bool, range: (f64, f64), io: &str, source: &str) -> Self {
        let supply = build.pin("VS|VCC|VDD|VIN|AVDD");
        let ground = build.pin("GND");
        // A board takes what its regulator takes; 6 V is the limit of the small ones used there.
        let (min, max) = if module { (2.5, 6.0) } else { range };
        build.power(supply, ground, min, max, source.into());
        let current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        let mut rail = Self {
            supply,
            ground,
            logic: supply,
            regulator: None,
            regulated: 0.0,
            current,
        };
        if module {
            rail.logic = build.fresh();
            rail.regulator = Some(build.add(ElementDef::Regulated {
                output: rail.logic,
                reference: ground,
                supply,
                volts: 0.0,
            }));
            build.power(rail.logic, ground, 0.0, range.1, source.into());
        } else if let Some(node) = build.try_pin(io) {
            rail.logic = node;
        }
        rail
    }

    /// Follows the regulator of the board, and answers the voltage the part is fed with.
    pub fn volts(&mut self, context: &mut Context) -> f64 {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        if let Some(regulator) = self.regulator {
            let output = volts.clamp(0.0, 3.3);
            if (output - self.regulated).abs() > 0.01 {
                self.regulated = output;
                context.voltage(regulator, output);
            }
        }
        volts
    }

    pub fn draw(&self, context: &mut Context, amps: f64) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }
}
