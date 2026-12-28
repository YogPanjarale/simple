//! Control registers that Espressif's cores have beside the standard ones.

use crate::sys::Model;
use riscv::ChipCsrs;
use std::collections::HashMap;

const MIDELEG: u16 = 0x303;
const MIE: u16 = 0x304;
const MVENDORID: u16 = 0xf11;
const MARCHID: u16 = 0xf12;
const MIMPID: u16 = 0xf13;

pub struct Csrs {
    model: Model,
    /// What was written reads back.
    stored: HashMap<u16, u32>,
    /// The performance counter: running since this cycle, or stopped at a value.
    running: Option<u64>,
    count: u32,
    /// The fast GPIO lines: what the program drives, and whether that changed since the pads
    /// were last told; what the input signals show.
    pub fast_out: u8,
    pub fast_written: bool,
    pub fast_in: u8,
}

impl Csrs {
    pub fn new(model: Model) -> Csrs {
        Csrs {
            model,
            stored: HashMap::new(),
            running: None,
            count: 0,
            fast_out: 0,
            fast_written: false,
            fast_in: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Csrs::new(self.model);
    }

    fn is_stored(&self, number: u16) -> bool {
        match number {
            // Only the interrupt controller of the C3 holds interrupts back; the C6 has `mie`.
            MIE => self.model == Model::C3,
            // Interrupts for user mode, which ESP-IDF clears for each interrupt it sets up.
            MIDELEG => self.model == Model::C6,
            // Memory protection, triggers, user-level traps, and attributes of cache and bus.
            0x3a0..=0x3bf | 0x7a0..=0x7af | 0x000..=0x005 | 0x040..=0x044 => true,
            0x7c0..=0x7ff | 0x800..=0x803 | 0x806..=0x82f | 0xbc0..=0xbff | 0xfc0..=0xfff => true,
            _ => false,
        }
    }
}

// The performance counter has the registers event, mode and value. Only cycles are counted. The
// mask ROMs use numbers from 0x800, which the manuals leave out: taken as the same counter.
impl ChipCsrs for Csrs {
    fn read(&mut self, number: u16, cycles: u64) -> Option<u32> {
        match number {
            MVENDORID => Some(0x612),
            MARCHID => Some(0x8000_0000 | if self.model == Model::C6 { 2 } else { 1 }),
            MIMPID => Some(1),
            // `cpu_gpio_in` and `cpu_gpio_out` of the dedicated GPIO; 0x803, the output
            // enable, only stores: the pads are switched on through the matrix.
            0x804 => Some(self.fast_in as u32),
            0x805 => Some(self.fast_out as u32),
            0x7e2 | 0x802 => Some(
                self.running
                    .map_or(self.count, |start| cycles.wrapping_sub(start) as u32),
            ),
            _ if self.is_stored(number) => Some(self.stored.get(&number).copied().unwrap_or(0)),
            _ => None,
        }
    }

    fn write(&mut self, number: u16, value: u32, cycles: u64) -> bool {
        match number {
            0x804 => {}
            0x805 => (self.fast_out, self.fast_written) = (value as u8, true),
            0x7e1 | 0x801 if value & 1 != 0 => {
                self.running.get_or_insert(cycles.wrapping_sub(self.count as u64));
            }
            0x7e1 | 0x801 => {
                if let Some(start) = self.running.take() {
                    self.count = cycles.wrapping_sub(start) as u32;
                }
            }
            0x7e2 | 0x802 => {
                self.count = value;
                self.running = self.running.map(|_| cycles.wrapping_sub(value as u64));
            }
            _ if self.is_stored(number) => {
                self.stored.insert(number, value);
            }
            _ => return false,
        }
        true
    }
}
