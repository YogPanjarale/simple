//! The ESP32-S3: two Xtensa LX7 cores. The blocks around them are mostly those of the C3.
//!
//! Without a model: external RAM, the vector instructions, the radio, I2S, LCD and camera, MCPWM,
//! PCNT, SDMMC, touch, the ULP processor and USB OTG.

mod bus;
mod chip;
mod rtc;
mod sar;

pub use chip::Esp32S3;
