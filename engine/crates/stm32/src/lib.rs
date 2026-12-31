//! STM32F1 and STM32F4 microcontrollers: the registers that ST's libraries use, on the Cortex-M3
//! and M4F cores of the `arm` crate.
//!
//! Register names, masks and offsets in `regs.rs` and the tables in `data/` are generated from
//! ST's device headers and description files. Pins are numbered PA0 = 0, PB0 = 16 and so on.
//! RM0008 is the reference manual of the F1, RM0090 and RM0383 those of the F4; DS5319, DS8626
//! and DS10314 are the datasheets of F103x8/B, F405/407 and F411.

mod adc;
mod base;
mod bus;
mod can;
mod chip;
mod dac;
mod data;
mod debug;
mod dma;
mod exti;
mod flash;
mod gpio;
mod host;
mod i2c;
mod misc;
mod otg;
pub mod part;
mod power;
mod pwr;
mod rcc;
mod regs;
mod rtc;
mod spi;
mod tim;
mod usart;
mod usb;

pub use chip::Stm32;
