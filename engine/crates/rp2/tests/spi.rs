//! SPI, seen with whole programs of the pico-examples.

mod common;

use common::prints;
use silicon::time::MS;

/// Two channels of the DMA feed SPI0 in loopback and take what it receives.
#[test]
fn spi_through_two_channels() {
    prints("spi_dma", 40 * MS, &["All good\n"]);
}
