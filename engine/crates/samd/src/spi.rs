//! SERCOM as SPI master and slave (DS 27), edge by edge on the pins.

use crate::clocks::Rate;
use crate::sercom::{Mode, Sercom, DONE, EMPTY, SELECTED};
use crate::soc::{due, Soc};
use silicon::time::Ps;

const PHASE: u32 = 1 << 28;
const POLARITY: u32 = 1 << 29;
const LSB_FIRST: u32 = 1 << 30;
/// CTRLB: hardware controls the select line.
const SELECTS: u32 = 1 << 13;

#[derive(Default)]
pub struct Shift {
    /// A character is under way.
    busy: bool,
    /// What goes out, first bit at bit 0, and what came in.
    out: u32,
    seen: u32,
    /// Half periods done.
    edges: u32,
    from: Ps,
    rate: Rate,
    data: bool,
    clock: bool,
    /// As master: the select line is low. As slave: somebody selects this block.
    selected: bool,
}

impl Shift {
    pub fn idle(&mut self, a: u32) {
        self.clock = a & POLARITY != 0;
    }

    pub fn later(&mut self, gone: Ps) {
        self.from += gone;
    }
}

impl Sercom {
    /// Pads for data out, clock and select: DS table 27-3.
    fn spi_pads(&self) -> [usize; 3] {
        [[0, 1, 2], [2, 3, 1], [3, 1, 2], [0, 3, 1]][(self.a >> 16 & 3) as usize]
    }

    fn data_in(&self) -> usize {
        (self.a >> 20 & 3) as usize
    }

    pub fn spi_output(&self, pad: usize) -> Option<bool> {
        let [data, clock, select] = self.spi_pads();
        let master = self.mode() == Mode::SpiMaster;
        if pad == data {
            return (master || self.shift.selected).then_some(self.shift.data);
        }
        if master && pad == clock {
            return Some(self.shift.clock);
        }
        (master && pad == select && self.b & SELECTS != 0).then_some(!self.shift.selected)
    }

    fn load(&mut self, value: u32) {
        let bits = self.bits();
        let value = value & ((1 << bits) - 1);
        self.shift.out = self.ordered(value, self.a & LSB_FIRST == 0);
        (self.shift.seen, self.shift.edges, self.shift.busy) = (0, 0, true);
        if self.a & PHASE == 0 {
            self.shift.data = self.shift.out & 1 != 0;
        }
    }

    /// One edge of the clock. `true` after the last of a character.
    fn edge(&mut self, input: bool) -> bool {
        let bits = self.bits();
        let shift = &mut self.shift;
        let i = shift.edges / 2;
        let samples = shift.edges % 2 == (self.a & PHASE != 0) as u32;
        shift.edges += 1;
        if samples {
            shift.seen |= (input as u32) << i;
        } else {
            let next = if self.a & PHASE != 0 { i } else { i + 1 };
            if next < bits {
                shift.data = shift.out >> next & 1 != 0;
            }
        }
        shift.edges == 2 * bits
    }

    fn arrived(&self) -> u32 {
        self.ordered(self.shift.seen, self.a & LSB_FIRST == 0)
    }
}

impl Soc {
    pub fn master_load(&mut self, n: usize) {
        let clock = self.serial_rate(n);
        let sercom = &mut self.sercom[n];
        if sercom.shift.busy || !clock.on() {
            return;
        }
        let Some(value) = sercom.waiting.take() else { return };
        sercom.load(value);
        // DS table 25-2: half a period is BAUD + 1 clocks.
        let rate = clock.slower((sercom.baud as u64 & 0xff) + 1);
        let shift = &mut sercom.shift;
        // The select line falls half a period before the first edge.
        (shift.from, shift.rate, shift.selected) = (self.now, rate, true);
        sercom.flags |= EMPTY;
        self.arm(due::SERIAL + n, self.now + rate.len(1));
        self.sercom_drive(n);
        self.serial_irq(n);
    }

    pub fn master_edge(&mut self, n: usize) {
        let input = self.sercom_level(n, self.sercom[n].data_in(), false);
        let sercom = &mut self.sercom[n];
        if !sercom.shift.busy {
            // Half a period after the last edge the select line rises.
            sercom.shift.selected = false;
            return self.sercom_drive(n);
        }
        sercom.shift.clock = !sercom.shift.clock;
        let done = sercom.edge(input);
        if !done {
            let shift = &sercom.shift;
            let at = shift.from + shift.rate.len(shift.edges as u64 + 1);
            self.arm(due::SERIAL + n, at);
            return self.sercom_drive(n);
        }
        sercom.shift.busy = false;
        let value = sercom.arrived();
        let half = sercom.shift.rate.len(1);
        let receiver = sercom.receiver();
        self.sercom_drive(n);
        if receiver {
            self.serial_received(n, value, 0);
        }
        self.master_load(n);
        if !self.sercom[n].shift.busy {
            self.sercom[n].flags |= DONE;
            self.serial_irq(n);
            self.arm(due::SERIAL + n, self.now + half);
        }
    }

    // ---- slave ---------------------------------------------------------------

    pub fn slave_start(&mut self, n: usize) {
        let select = self.sercom[n].spi_pads()[2];
        if !self.sercom_level(n, select, true) {
            self.slave_input(n, select, false);
        }
    }

    /// The next character goes into the shift register; nothing written is sent as zeros.
    fn slave_next(&mut self, n: usize) {
        let sercom = &mut self.sercom[n];
        let value = sercom.waiting.take().unwrap_or(0);
        sercom.load(value);
        sercom.flags |= EMPTY;
    }

    /// With PLOADEN what is written before the select goes straight on.
    pub fn slave_load(&mut self, n: usize) {
        let shift = &self.sercom[n].shift;
        if shift.selected && shift.edges == 0 && self.sercom[n].b & 1 << 6 != 0 {
            self.slave_next(n);
            self.sercom_drive(n);
        }
    }

    pub fn slave_input(&mut self, n: usize, pad: usize, high: bool) {
        let input = self.sercom_level(n, self.sercom[n].data_in(), false);
        let sercom = &mut self.sercom[n];
        let [_, clock, select] = sercom.spi_pads();
        if pad == select {
            sercom.shift.selected = !high;
            if high {
                sercom.shift.busy = false;
                sercom.flags |= DONE;
            } else {
                sercom.flags |= (sercom.b >> 9 & 1) * SELECTED;
                self.slave_next(n);
            }
            self.sercom_drive(n);
            return self.serial_irq(n);
        }
        if pad != clock || !sercom.shift.selected || high == sercom.shift.clock && sercom.shift.edges != 0 {
            return;
        }
        // The first edge has to leave the idle level.
        if sercom.shift.edges == 0 && high == (sercom.a & POLARITY != 0) {
            return;
        }
        sercom.shift.clock = high;
        if sercom.edge(input) {
            let value = sercom.arrived();
            let receiver = sercom.receiver();
            self.slave_next(n);
            if receiver {
                self.serial_received(n, value, 0);
            }
        }
        self.sercom_drive(n);
        self.serial_irq(n);
    }
}
