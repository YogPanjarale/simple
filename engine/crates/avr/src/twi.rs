//! The two-wire bus TWI (DS 21) as its master. Being addressed by another master is not modelled.

const NEVER: u64 = u64::MAX;
pub const DONE: u8 = 0x80;
const ANSWER: u8 = 0x40;
const START: u8 = 0x20;
const STOP: u8 = 0x10;
const ON: u8 = 0x04;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Idle,
    /// The data line is let go below a low clock, before a repeated start.
    Again,
    /// Waits for a free bus, or for the clock to rise before the start.
    Free,
    StartHold,
    /// The clock is low and the bit is on the line.
    Low,
    /// Waits until nobody holds the clock down.
    Rise,
    High,
    Fall,
    StopLow,
    StopRise,
    StopHold,
}

pub struct Twi {
    pub rate: u8,
    pub scale: u8,
    pub address: u8,
    pub mask: u8,
    pub control: u8,
    state: u8,
    pub data: u8,
    step: Step,
    at: u64,
    /// Which of the nine bits, and what has been read.
    bit: u8,
    taken: u16,
    /// The bus is ours between start and stop.
    owner: bool,
    /// The next byte is an address; afterwards whether we read.
    addressing: bool,
    reading: bool,
    /// Lines that we hold down.
    pub clock_low: bool,
    pub data_low: bool,
}

/// Nothing to report.
const QUIET: u8 = 0xf8;

impl Twi {
    pub fn new() -> Twi {
        Twi {
            rate: 0,
            scale: 0,
            address: 0xfe,
            mask: 0,
            control: 0,
            state: QUIET,
            data: 0xff,
            step: Step::Idle,
            at: NEVER,
            bit: 0,
            taken: 0,
            owner: false,
            addressing: false,
            reading: false,
            clock_low: false,
            data_low: false,
        }
    }

    pub fn on(&self) -> bool {
        self.control & ON != 0
    }

    pub fn status(&self) -> u8 {
        self.state | self.scale
    }

    /// Cycles of half a bit: DS 21.5.2.
    fn half(&self) -> u64 {
        8 + ((self.rate as u64) << (2 * self.scale))
    }

    pub fn write_control(&mut self, value: u8, clock: bool, data: bool, cycle: u64) {
        let was = self.control;
        let done = was & DONE & !value;
        self.control = value & 0x75 | done;
        if value & ON == 0 {
            let kept = (self.rate, self.scale, self.address, self.mask, self.data);
            *self = Twi::new();
            (self.rate, self.scale, self.address, self.mask, self.data) = kept;
            self.control = value & 0x45;
            return;
        }
        // Only a written one at the flag lets the bus go on.
        if value & DONE == 0 {
            return;
        }
        if value & STOP != 0 && self.owner {
            self.data_low = true;
            self.go(Step::StopLow, cycle + self.half());
        } else if value & START != 0 {
            self.control &= !STOP;
            if self.owner {
                self.data_low = false;
                self.go(Step::Again, cycle + self.half());
            } else {
                self.wait(Step::Free, clock && data, cycle);
            }
        } else if self.owner {
            (self.bit, self.taken) = (0, 0);
            self.put_bit();
            self.go(Step::Low, cycle + self.half());
        } else {
            self.control &= !STOP;
        }
    }

    fn go(&mut self, step: Step, at: u64) {
        (self.step, self.at) = (step, at);
    }

    /// Goes on after half a bit, or once the lines are as wanted.
    fn wait(&mut self, step: Step, ready: bool, cycle: u64) {
        self.go(step, if ready { cycle + self.half() } else { NEVER });
    }

    fn put_bit(&mut self) {
        self.data_low = match (self.bit, self.reading && !self.addressing) {
            (8, true) => self.control & ANSWER != 0,
            (8, false) | (_, true) => false,
            (bit, false) => self.data >> (7 - bit) & 1 == 0,
        };
    }

    fn report(&mut self, state: u8) {
        self.state = state;
        self.control |= DONE;
        self.go(Step::Idle, NEVER);
    }

    pub fn due(&self) -> u64 {
        self.at
    }

    /// A line changed from outside.
    pub fn input(&mut self, clock: bool, data: bool, cycle: u64) {
        if self.at != NEVER {
            return;
        }
        let ready = match self.step {
            Step::Free => clock && data,
            Step::Rise | Step::StopRise => clock,
            _ => false,
        };
        if ready {
            self.at = cycle + self.half();
            if self.step == Step::Rise {
                self.step = Step::High;
                self.at = cycle + self.half() / 2;
            }
        }
    }

    pub fn fire(&mut self, clock: bool, data: bool) {
        let (now, half) = (self.at, self.half());
        match self.step {
            Step::Again => {
                self.clock_low = false;
                self.wait(Step::Free, clock && data, now);
            }
            Step::Free => {
                if !(clock && data) {
                    self.at = NEVER;
                    return;
                }
                self.data_low = true;
                self.go(Step::StartHold, now + half);
            }
            Step::StartHold => {
                self.clock_low = true;
                let state = if self.owner { 0x10 } else { 0x08 };
                (self.owner, self.addressing, self.reading) = (true, true, false);
                self.report(state);
            }
            Step::Low => {
                self.clock_low = false;
                if clock {
                    self.go(Step::High, now + half / 2);
                } else {
                    self.go(Step::Rise, NEVER);
                }
            }
            Step::High => {
                self.taken = self.taken << 1 | data as u16;
                let ours = self.bit < 8 && (self.addressing || !self.reading);
                if ours && !data && !self.data_low {
                    // Another master wrote a zero: DS 21.8.
                    (self.owner, self.data_low, self.clock_low) = (false, false, false);
                    self.report(0x38);
                    return;
                }
                self.go(Step::Fall, now + half - half / 2);
            }
            Step::Fall => {
                self.clock_low = true;
                self.bit += 1;
                if self.bit < 9 {
                    self.put_bit();
                    self.go(Step::Low, now + half);
                    return;
                }
                self.data_low = false;
                self.byte_done();
            }
            Step::StopLow => {
                self.clock_low = false;
                self.wait(Step::StopRise, clock, now);
            }
            Step::StopRise => {
                self.data_low = false;
                self.go(Step::StopHold, now + half);
            }
            Step::StopHold => {
                self.owner = false;
                self.state = QUIET;
                self.control &= !STOP;
                if self.control & START != 0 {
                    self.wait(Step::Free, clock && data, now);
                } else {
                    self.go(Step::Idle, NEVER);
                }
            }
            Step::Idle | Step::Rise => self.at = NEVER,
        }
    }

    fn byte_done(&mut self) {
        let answered = self.taken & 1 == 0;
        // DS tables 21-3 and 21-4.
        let state = if self.addressing {
            self.addressing = false;
            self.reading = self.data & 1 != 0;
            match (self.reading, answered) {
                (false, true) => 0x18,
                (false, false) => 0x20,
                (true, true) => 0x40,
                (true, false) => 0x48,
            }
        } else if self.reading {
            self.data = (self.taken >> 1) as u8;
            if answered {
                0x50
            } else {
                0x58
            }
        } else if answered {
            0x28
        } else {
            0x30
        };
        self.report(state);
    }

    pub fn slept(&mut self, cycles: u64) {
        self.at = self.at.saturating_add(cycles);
    }
}
