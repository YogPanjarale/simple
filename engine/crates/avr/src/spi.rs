//! The SPI master (DS 18), edge by edge.

const NEVER: u64 = u64::MAX;
pub const DONE: u8 = 0x80;
const COLLISION: u8 = 0x40;

pub struct Spi {
    pub control: u8,
    pub status: u8,
    /// The status was read with a flag in it; the next use of the data register clears that.
    seen: bool,
    shift: u8,
    read: u8,
    taken: u8,
    /// Edges done, of sixteen.
    edge: u8,
    at: u64,
    pub clock: bool,
    pub data: bool,
}

impl Spi {
    pub fn new() -> Spi {
        Spi {
            control: 0,
            status: 0,
            seen: false,
            shift: 0,
            read: 0,
            taken: 0,
            edge: 0,
            at: NEVER,
            clock: false,
            data: true,
        }
    }

    pub fn on(&self) -> bool {
        self.control & 0x40 != 0
    }

    pub fn master(&self) -> bool {
        self.control & 0x10 != 0
    }

    /// Cycles of half a clock: DS table 18-5.
    fn half(&self) -> u64 {
        let whole = [4, 16, 64, 128][self.control as usize & 3];
        whole >> (self.status & 1) >> 1
    }

    pub fn configure(&mut self, control: u8) {
        self.control = control;
        if self.at == NEVER {
            self.clock = control & 8 != 0;
        }
        if !self.on() {
            self.at = NEVER;
        }
    }

    pub fn read_status(&mut self) -> u8 {
        self.seen = self.status & (DONE | COLLISION) != 0;
        self.status
    }

    fn touched(&mut self) {
        if std::mem::take(&mut self.seen) {
            self.status &= !(DONE | COLLISION);
        }
    }

    pub fn read(&mut self) -> u8 {
        self.touched();
        self.read
    }

    pub fn write(&mut self, value: u8, cycle: u64) {
        self.touched();
        if self.at != NEVER {
            self.status |= COLLISION;
            return;
        }
        self.shift = value;
        if self.on() && self.master() {
            self.edge = 0;
            self.at = cycle + self.half();
            if self.control & 4 == 0 {
                self.data = self.outgoing();
            }
        }
    }

    fn outgoing(&self) -> bool {
        self.shift & if self.control & 0x20 != 0 { 1 } else { 0x80 } != 0
    }

    pub fn due(&self) -> u64 {
        self.at
    }

    pub fn fire(&mut self, input: bool) {
        let leading = self.edge & 1 == 0;
        self.clock = !self.clock;
        self.edge += 1;
        if leading == (self.control & 4 == 0) {
            let up = self.control & 0x20 != 0;
            self.taken = if up {
                self.taken >> 1 | (input as u8) << 7
            } else {
                self.taken << 1 | input as u8
            };
            self.shift = if up { self.shift >> 1 } else { self.shift << 1 };
        } else if self.edge < 16 {
            self.data = self.outgoing();
        }
        if self.edge == 16 {
            self.at = NEVER;
            self.status |= DONE;
            self.read = self.taken;
        } else {
            self.at += self.half();
        }
    }

    /// SS low as an input ends the master role: DS 18.3.2.
    pub fn deselected(&mut self) {
        self.control &= !0x10;
        self.status |= DONE;
        self.at = NEVER;
    }

    /// The interrupt was taken.
    pub fn served(&mut self) {
        self.status &= !DONE;
    }

    pub fn slept(&mut self, cycles: u64) {
        self.at = self.at.saturating_add(cycles);
    }
}
