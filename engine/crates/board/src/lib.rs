//! A circuit board: parts on electrical nodes, chips, and simulated time.

pub mod board;
pub mod bus;
pub mod cables;
pub mod can;
mod checks;
pub mod chips;
pub mod design;
pub mod device;
pub mod fake;
pub mod faults;
pub mod firmware;
mod modules;
pub mod parts;
pub mod protocol;
pub mod record;
pub mod script;
pub mod session;
pub mod spice;
mod stray;

pub use board::{Board, Registry, Sidecar, Status};
pub use design::{Design, NodeId, Part, Pin};
pub use device::Device;
pub use fake::Scripted;
pub use session::Session;
