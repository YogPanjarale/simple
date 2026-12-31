//! Reads a KiCad board and finds out which pads are really connected by copper.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use copper::{Board, Copper, Item};
//! let board = Board::read(&std::fs::read_to_string("my.kicad_pcb")?)?;
//! let copper = Copper::new(&board);
//! let whole = copper.join(&[]);
//! let cut = copper.join(&[Item::Track(3), Item::Via(0)]);
//! # Ok(()) }
//! ```
//! Nets are read from the file, but only touching copper joins anything.
//! Lengths are whole nanometres, as in KiCad; y points down.

mod board;
mod copper;
mod expression;
mod shape;

pub use board::{
    layer_name, Area, Board, Drawing, Fill, Footprint, Pad, Text, Track, Via, COPPER_RESISTIVITY, LAYER_COUNT,
};
pub use copper::{Copper, Item, Joined, Short};
pub use expression::Error;
pub use shape::{Point, Shape};
