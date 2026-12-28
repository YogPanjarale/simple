//! Interpreter for 32-bit RISC-V microcontroller cores, machine mode only.
//!
//! RV32IMC with Zicsr and Zifencei is always there; A, Zba, Zbb, Zbs, Zbkb, Zcb and Zcmp
//! are switched on by [`Extensions`]. Everything outside the core is behind [`silicon::core::Bus`], and a
//! chip adds its own control registers through [`ChipCsrs`].
//!
//! Chapter names in the comments are those of the RISC-V ISA manual: volume I (unprivileged)
//! version 20240411, volume II (privileged) version 1.13.

mod alu;
mod cpu;
mod csr;
mod decode;

pub use alu::{Op, UnaryOp};
pub use cpu::{Costs, Cpu};
pub use csr::{ChipCsrs, NoChipCsrs};
pub use decode::{decode, AfterPop, Compare, CsrOp, Extensions, Instr};
