//! The converter with ten bits (DS 23).

const ENABLE: u8 = 0x80;
const START: u8 = 0x40;
const AUTO: u8 = 0x20;
pub const DONE: u8 = 0x10;
const INTERRUPT: u8 = 0x08;

const NEVER: u64 = u64::MAX;

#[derive(Default)]
pub struct Adc {
    pub mux: u8,
    control: u8,
    pub b: u8,
    data: u16,
    /// ADCL was read: the result stays until ADCH is.
    locked: bool,
    /// When the input is taken and when the result is there.
    sample: Option<u64>,
    done: Option<u64>,
    taken: u16,
    /// Where the prescaler began, and whether the next conversion is the first.
    origin: u64,
    first: bool,
    /// The trigger source as last seen.
    pub trigger: bool,
}

impl Adc {
    pub fn enabled(&self) -> bool {
        self.control & ENABLE != 0
    }

    pub fn converting(&self) -> bool {
        self.done.is_some()
    }

    pub fn control(&self) -> u8 {
        self.control | if self.converting() { START } else { 0 }
    }

    /// The source that starts conversions, ADTS of ADCSRB, if one does: DS table 23-6.
    pub fn source(&self) -> Option<u8> {
        (self.enabled() && self.control & AUTO != 0).then_some(self.b & 7)
    }

    fn clock(&self) -> u64 {
        1 << (self.control & 7).max(1)
    }

    /// A conversion from the next tick of its clock: DS 23.4, 13.5 and 25 clocks for the first.
    pub fn start(&mut self, cycle: u64) {
        if !self.enabled() || self.converting() {
            return;
        }
        let clock = self.clock();
        let at = self.origin + (cycle.saturating_sub(self.origin)).div_ceil(clock) * clock;
        let (sample, done) = if self.first { (27, 50) } else { (3, 26) };
        self.sample = Some(at + sample * clock / 2);
        self.done = Some(at + done * clock / 2);
    }

    /// A trigger restarts the prescaler: sampling after 2 clocks, 13.5 in all.
    pub fn triggered(&mut self, cycle: u64) {
        if !self.enabled() || self.converting() {
            return;
        }
        if self.first {
            return self.start(cycle);
        }
        let clock = self.clock();
        self.sample = Some(cycle + 2 * clock);
        self.done = Some(cycle + 27 * clock / 2);
    }

    pub fn write_control(&mut self, value: u8, cycle: u64) {
        let was = self.enabled();
        let flag = self.control & DONE & !value;
        self.control = value & (ENABLE | AUTO | INTERRUPT | 7) | flag;
        if !self.enabled() {
            (self.sample, self.done) = (None, None);
            return;
        }
        if !was {
            (self.origin, self.first) = (cycle, true);
        }
        if value & START != 0 {
            self.start(cycle);
        }
    }

    pub fn due(&self) -> u64 {
        self.sample.or(self.done).unwrap_or(NEVER)
    }

    /// Whether the next thing is taking the input.
    pub fn samples(&self) -> bool {
        self.sample.is_some()
    }

    pub fn take(&mut self, value: u16) {
        self.taken = value;
        self.sample = None;
    }

    pub fn finish(&mut self) {
        let Some(at) = self.done.take() else { return };
        if !self.locked {
            self.data = self.taken;
        }
        self.control |= DONE;
        self.first = false;
        // Free running: the next one follows at once.
        if self.control & AUTO != 0 && self.b & 7 == 0 {
            self.start(at);
        }
    }

    fn adjusted(&self) -> u16 {
        if self.mux & 0x20 != 0 {
            self.data << 6
        } else {
            self.data
        }
    }

    pub fn low(&mut self) -> u8 {
        self.locked = true;
        self.adjusted() as u8
    }

    pub fn high(&mut self) -> u8 {
        self.locked = false;
        (self.adjusted() >> 8) as u8
    }

    pub fn pending(&self) -> bool {
        self.control & (DONE | INTERRUPT) == DONE | INTERRUPT
    }

    pub fn served(&mut self) {
        self.control &= !DONE;
    }

    pub fn slept(&mut self, cycles: u64) {
        self.origin += cycles;
        self.sample = self.sample.map(|at| at + cycles);
        self.done = self.done.map(|at| at + cycles);
    }
}
