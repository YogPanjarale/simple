//! ATmega328P: an AVR core with 32 KiB of flash, 2 KiB of RAM and 1 KiB of EEPROM, as on the
//! Arduino Uno with a crystal of 16 MHz.
//!
//! "DS" in the comments is the ATmega328P data sheet 7810D, 01/15. Pins are numbered PB0 = 0 to
//! PB7 = 7, PC0 = 8 to PC6 = 14 and PD0 = 16 to PD7 = 23; ADC6 = 24, ADC7 = 25, AREF = 26.
//!
//! Time is counted in cycles of the crystal. Peripherals are not stepped: each says at which
//! cycle it next does something.
//!
//! Not modelled: the boot loader section and SPM, the comparator, the clock prescaler CLKPR,
//! SPI and TWI as a slave, the USART in synchronous mode, the temperature sensor, Timer 2 with
//! a crystal of its own, and the fuses (they are fixed to those of the Uno). Using one of these
//! gives a note.

mod adc;
mod chip;
pub mod core;
mod eeprom;
mod io;
mod port;
mod spi;
mod timer;
mod twi;
mod usart;
mod watchdog;

pub use chip::Atmega328p;
