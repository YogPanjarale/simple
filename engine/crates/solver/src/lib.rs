//! Voltages and currents of the circuit around the chips.
//!
//! Build a [`Circuit`], optionally [`Circuit::settle`] it, then alternate
//! between changing sources or resistances and [`Circuit::run_to`].
//! Units are volts, amperes, ohms, farads and henries; time is in picoseconds.

mod circuit;
mod known;
mod matrix;
mod models;
mod newton;
mod transient;

pub use circuit::{Circuit, Element, GROUND, Node, Seen, Wave};
pub use models::{Bipolar, Diode, Mosfet, Polarity};
pub use newton::Error;
