//! A circuit board: parts on electrical nodes, chips, and simulated time.

pub mod board;
pub mod bus;
mod checks;
pub mod chips;
pub mod design;
pub mod device;
pub mod fake;
pub mod parts;
pub mod session;

pub use board::{Board, Registry, Sidecar, Status};
pub use design::{Design, NodeId, Part, Pin};
pub use device::Device;
pub use fake::Scripted;
pub use session::Session;
