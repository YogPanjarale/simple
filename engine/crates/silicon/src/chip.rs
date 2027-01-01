use crate::elf::Image;
use crate::time::Ps;

/// A voltage source behind a series resistance, in volts and ohms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    pub volts: f64,
    pub ohms: f64,
}

/// The output driver and optional independent pull of one pad.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    /// The active output stage, or `None` for high impedance.
    pub drive: Option<Source>,
    /// A separate pull-up or pull-down source, if fitted.
    pub pull: Option<Source>,
}

/// A board-visible event produced by a chip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Pad { pin: u8, pad: Pad },
}

/// An event stamped when it happened, rather than when it was drained.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamped {
    pub t: Ps,
    pub event: Event,
}

/// Why a chip stopped before or at the requested time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStop {
    Until,
    Pad(u8),
    Waiting,
    /// Only with a debugger: this core stands still, and everything else with it.
    Halted {
        core: u8,
        by: Halt,
    },
}

/// What a debugger is told about a halt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    /// A breakpoint, or the end of a single step.
    Breakpoint,
    /// A fault; the next instruction is the first of its handler.
    Fault,
}

/// The time reached and reason for ending a run slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub at: Ps,
    pub stop: RunStop,
}

/// The allowed supply range in volts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Supply {
    pub min: f64,
    pub max: f64,
}

/// The importance of a diagnostic finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Note,
    Warning,
    Error,
}

/// A timed diagnostic with a stable code and optional program address.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub t: Ps,
    pub pc: Option<u32>,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    /// The part it is about, by its name on the board.
    pub part: Option<String>,
    /// The net it was measured on.
    pub net: Option<String>,
    pub measured: Option<Measured>,
}

/// What was measured against which limit, both in `unit`.
#[derive(Clone, Debug, PartialEq)]
pub struct Measured {
    pub value: f64,
    pub limit: f64,
    pub unit: &'static str,
    /// Volts across the part at that moment.
    pub across: Option<f64>,
    /// Where the limit comes from.
    pub source: String,
}

impl Finding {
    /// Creates a diagnostic with no known program address.
    pub fn new(t: Ps, severity: Severity, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            t,
            pc: None,
            severity,
            code,
            message: message.into(),
            part: None,
            net: None,
            measured: None,
        }
    }

    /// Names the part, unless it is named already.
    pub fn of(mut self, part: &str) -> Self {
        self.part.get_or_insert_with(|| part.into());
        self
    }

    pub fn on(mut self, net: impl Into<String>) -> Self {
        self.net = Some(net.into());
        self
    }

    pub fn measured(mut self, value: f64, limit: f64, unit: &'static str, source: &str) -> Self {
        self.measured = Some(Measured {
            value,
            limit,
            unit,
            across: None,
            source: source.into(),
        });
        self
    }

    pub fn across(mut self, volts: f64) -> Self {
        if let Some(measured) = &mut self.measured {
            measured.across = Some(volts);
        }
        self
    }
}

/// A clock and a data pad behind which only parts wait that take bits in rows, at the rising or at
/// the falling edges of the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitWires {
    pub clock: u8,
    pub data: u8,
    pub rising: bool,
}

/// Bits that a chip clocked out on such a pair, the first one at the top of `count` bits. The clock
/// ends as it began, and the data pad shows the last bit once the transfer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitRow {
    /// When the last bit is taken.
    pub t: Ps,
    pub wires: BitWires,
    pub bits: u32,
    pub count: u8,
}

/// The pads of an I2C bus on which a chip may hand over whole bytes that it writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cWires {
    pub scl: u8,
    pub sda: u8,
}

/// Bytes that a master is about to write, from just after SCL fell for the acknowledge before
/// them. The chip then rests until `Chip::answer_i2c`; its pads show SCL low and SDA released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct I2cRow {
    pub t: Ps,
    pub wires: I2cWires,
    pub bytes: Vec<u8>,
    /// What one clock lasted on these wires just before.
    pub clock: Ps,
    /// The first byte that nobody acknowledges is the last one.
    pub check: bool,
}

/// How many bytes of a row went over the wires, and whether the last one was acknowledged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cAnswer {
    pub taken: usize,
    pub acknowledged: bool,
}

/// The object-safe electrical and scheduling contract between a board and chip.
/// Time never moves backwards. After `RunStop::Waiting`, `Run.at` is still the
/// chip's time; a later input or `run` call may use a later time.
pub trait Chip: Send {
    /// Advances to `until`, or stops early for a watched pad or external input.
    fn run(&mut self, until: Ps) -> Run;
    /// Returns the next autonomous action time, or `NEVER` when externally driven.
    fn wake(&self) -> Ps;
    /// Selects pads that end a run immediately after changing.
    fn stop_on(&mut self, _pins: u128) -> bool {
        false
    }
    /// Returns the electrical output state of a pad.
    fn pad(&self, pin: u8) -> Pad;
    /// Applies the analog voltage present on a pad at a given time.
    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64);
    /// The pairs of pads on which the chip may hand over rows of bits instead of single edges. It
    /// need not do so.
    fn pass_bits(&mut self, _wires: &[BitWires]) {}
    /// The crystal runs at `factor` times its frequency from now on. A chip model without a
    /// clock that can be set ignores it.
    fn set_clock(&mut self, _t: Ps, _factor: f64) {}
    /// Removes and returns the rows of bits since the last call, in time order.
    fn drain_bits(&mut self) -> Vec<BitRow> {
        Vec::new()
    }
    /// The I2C buses on which the chip may hand over whole bytes instead of single edges. It need
    /// not do so.
    fn pass_i2c(&mut self, _wires: &[I2cWires]) {}
    /// Removes and returns the bytes that wait for an answer.
    fn drain_i2c(&mut self) -> Vec<I2cRow> {
        Vec::new()
    }
    /// What became of a row. `None`: it has to go over the wires edge by edge.
    fn answer_i2c(&mut self, _wires: I2cWires, _answer: Option<I2cAnswer>) {}
    /// Tells what is connected to a pad, in farads, for chips that feel a touch.
    fn set_capacitance(&mut self, _pin: u8, _farads: f64) {}
    /// Returns the number of named pads.
    fn pad_count(&self) -> usize;
    /// Returns a pad's datasheet name.
    fn pad_name(&self, pin: u8) -> Option<&'static str>;
    /// Finds a pad number by its exact datasheet name.
    fn pad_by_name(&self, name: &str) -> Option<u8> {
        (0..self.pad_count())
            .find(|pin| self.pad_name(*pin as u8) == Some(name))
            .map(|pin| pin as u8)
    }
    /// Returns the allowed range for an indexed supply, if present.
    fn supply(&self, index: u8) -> Option<Supply>;
    /// Applies volts to a supply; index 0 is the main supply and later indexes
    /// follow the chip model's documented order.
    fn set_supply(&mut self, t: Ps, index: u8, volts: f64);
    /// Returns mean current in amps for the same supply indexes as `set_supply`.
    fn current(&mut self, index: u8) -> f64;
    /// Switches chip power on or off.
    fn power(&mut self, t: Ps, on: bool);
    /// Asserts or releases the external reset input.
    fn reset(&mut self, t: Ps, asserted: bool);
    /// What the program has sent over its USB serial port since the last call.
    fn serial_read(&mut self) -> Vec<u8> {
        Vec::new()
    }
    /// Sends text to the program over its USB serial port; `false` without such a port.
    fn serial_write(&mut self, _t: Ps, _data: &[u8]) -> bool {
        false
    }
    /// Loads a parsed firmware image into the chip.
    fn load(&mut self, image: &Image) -> Result<(), String>;
    /// Writes a new program over the old one, as a flasher does: the sectors that the image
    /// covers are erased and written, all other flash stays. Nothing starts here; the caller
    /// pulses the reset input. An image that does not fit is refused and nothing is changed.
    fn flash(&mut self, _image: &Image) -> Result<(), String> {
        Err("this chip takes no firmware".into())
    }
    /// Removes and returns all pending events in time order.
    fn drain_events(&mut self) -> Vec<Stamped>;
    /// Removes and returns all pending findings in time order.
    fn drain_findings(&mut self) -> Vec<Finding>;
}
