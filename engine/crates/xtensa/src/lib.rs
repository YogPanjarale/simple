//! Interpreter for the Xtensa LX6 and LX7 as Espressif configured them for the ESP32 and the
//! ESP32-S3.
//!
//! Both have windowed registers, the code density option, zero-overhead loops, MAC16, booleans,
//! 32-bit multiply and divide, the single-precision floating point unit and seven interrupt
//! levels. Everything outside the core is behind [`silicon::core::Bus`]; its interrupt lines are
//! the 32 interrupt inputs of the core, by number.
//!
//! Not modelled: the vector extension of the ESP32-S3 and the double-precision helper
//! instructions of the ESP32, which raise an illegal instruction exception and are noted in
//! [`Cpu::unmodelled`]; the exception flags of the floating point unit; hardware breakpoints,
//! watchpoints and ICOUNT, whose registers only keep what is written to them.
//!
//! Section and instruction names in the comments are those of the Xtensa Instruction Set
//! Architecture Reference Manual. What each chip chose among its options is in `core-isa.h` of
//! ESP-IDF, components/xtensa/esp32 and esp32s3.

mod config;
mod cpu;
mod decode;
mod execute;
mod float;
mod special;
mod window;

pub use config::{Config, Timing};
pub use cpu::{cause, Cpu};
pub use decode::{
    decode, length, Accumulate, Binary, BooleanOp, Compare, Condition, Decoded, Division, Factor, Float, FloatBinary,
    FloatCompare, FloatOffset, FloatUnary, Instr, LoopCondition, MacLoad, Rounding, Shift, ShiftSource, TlbOp, Unary,
};
