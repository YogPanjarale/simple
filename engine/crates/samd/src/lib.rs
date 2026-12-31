//! Microchip SAMD21G18A: a Cortex-M0+ with 256 KiB of flash and 32 KiB of RAM.
//!
//! Registers, bits and numbers are those of the datasheet DS40001882 ("DS" in the comments);
//! nothing here is taken from the vendor's headers. Pins are numbered PA00 = 0 to PA31 = 31 and
//! PB00 = 32 to PB31 = 63.
//!
//! Serial buses and timers work edge by edge on the pins. Everything runs on one time line in
//! picoseconds, because each block has a clock of its own. Synchronising between those clocks
//! and starting an oscillator take no time here.
//!
//! Not modelled: I2S, the comparators and touch inputs. Using them gives a note.

mod adc;
mod bod;
mod chip;
mod clocks;
mod debug;
mod dma;
mod eic;
mod events;
mod flash;
mod i2c;
mod port;
mod rtc;
mod sercom;
mod soc;
mod spi;
mod timer;
mod usart;
mod usb;
mod watchdog;

pub use chip::Samd21;
