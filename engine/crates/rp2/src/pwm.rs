//! The eight PWM slices. Counters are computed when somebody looks; only an edge on a pad or a
//! wrap that something waits for is an event.

use crate::registers::{id, irq, pwm};
use crate::soc::{Soc, Source};
use silicon::time::NEVER;

pub const SLICES: usize = 8;
/// Bytes of registers for each slice.
const SPACING: u32 = 0x14;

// Bits of CSR
const ENABLE: u32 = 1;
const PHASE_CORRECT: u32 = 1 << 1;
const PHASE_BACK: u32 = 1 << 6;
const PHASE_ON: u32 = 1 << 7;

/// What makes a slice count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Free,
    WhileHigh,
    Rising,
    Falling,
}

/// Slice and channel of a pad.
pub fn channel(pad: usize) -> (usize, usize) {
    (pad / 2 % SLICES, pad % 2)
}

#[derive(Clone, Copy)]
pub struct Slice {
    control: u32,
    /// Divider in sixteenths.
    divider: u32,
    /// Position in the period, in counts; the second half of a phase-correct one goes down.
    position: u32,
    /// Sixteenths of a cycle since the last count, at cycle `at`.
    fraction: u64,
    at: u64,
    /// Values in use; written ones take over at the next wrap.
    compare: u32,
    top: u32,
    next_compare: u32,
    next_top: u32,
    /// Level of input B.
    input: bool,
    /// clk_sys does not reach the block.
    gated: bool,
}

impl Slice {
    pub fn new(at: u64) -> Slice {
        Slice {
            control: 0,
            divider: 16,
            position: 0,
            fraction: 0,
            at,
            compare: 0,
            top: 0xFFFF,
            next_compare: 0,
            next_top: 0xFFFF,
            input: false,
            gated: false,
        }
    }

    fn mode(&self) -> Mode {
        [Mode::Free, Mode::WhileHigh, Mode::Rising, Mode::Falling][(self.control >> 4 & 3) as usize]
    }

    fn period(&self) -> u32 {
        (self.top + 1) * if self.control & PHASE_CORRECT != 0 { 2 } else { 1 }
    }

    fn counter(&self) -> u32 {
        if self.position > self.top {
            (2 * self.top + 1).saturating_sub(self.position)
        } else {
            self.position
        }
    }

    /// Whether it counts as time passes.
    fn runs(&self) -> bool {
        let gate = match self.mode() {
            Mode::Free => true,
            Mode::WhileHigh => self.input,
            Mode::Rising | Mode::Falling => false,
        };
        self.control & ENABLE != 0 && gate && !self.gated
    }

    fn until_wrap(&self) -> u32 {
        self.period().saturating_sub(self.position).max(1)
    }

    /// Goes on by a number of counts; true if it wrapped.
    fn count(&mut self, mut counts: u64) -> bool {
        let mut wrapped = false;
        while counts >= self.until_wrap() as u64 {
            counts -= self.until_wrap() as u64;
            self.position = 0;
            wrapped = true;
            if (self.compare, self.top) == (self.next_compare, self.next_top) {
                counts %= self.period() as u64;
            }
            (self.compare, self.top) = (self.next_compare, self.next_top);
        }
        self.position += counts as u32;
        wrapped
    }

    /// Brings the counter to a cycle; true if it wrapped.
    fn settle(&mut self, now: u64) -> bool {
        let gone = now - self.at;
        self.at = now;
        if !self.runs() {
            return false;
        }
        self.sixteenths(gone * 16)
    }

    fn sixteenths(&mut self, gone: u64) -> bool {
        let all = self.fraction + gone;
        self.fraction = all % self.divider as u64;
        self.count(all / self.divider as u64)
    }

    /// The cycle in which some more counts are done.
    fn cycle_after(&self, counts: u32) -> u64 {
        self.at + (counts as u64 * self.divider as u64 - self.fraction).div_ceil(16)
    }

    pub fn level(&self, channel: usize) -> bool {
        let inverted = self.control >> (2 + channel) & 1 != 0;
        (self.counter() < self.compare >> (16 * channel) & 0xFFFF) != inverted
    }

    /// Counts until an output may change.
    fn until_edge(&self) -> u32 {
        let period = self.period();
        let edges = (0..2).flat_map(|channel| {
            let compare = self.compare >> (16 * channel) & 0xFFFF;
            // Where the counter passes the compare value, up and down again.
            [compare, period.saturating_sub(compare)]
        });
        edges
            .filter(|&edge| edge > self.position && edge < period)
            .map(|edge| edge - self.position)
            .fold(self.until_wrap(), u32::min)
    }
}

impl Soc {
    pub fn reset_pwm(&mut self) {
        let gated = self.pwm[0].gated;
        self.pwm = [Slice::new(self.now); SLICES];
        self.pwm.iter_mut().for_each(|slice| slice.gated = gated);
        self.pwm_settled(0..SLICES);
    }

    pub fn gate_pwm(&mut self, gated: bool) {
        if gated != self.pwm[0].gated {
            (0..SLICES).for_each(|slice| self.settle_slice(slice));
            self.pwm.iter_mut().for_each(|slice| slice.gated = gated);
            self.pwm_settled(0..SLICES);
        }
    }

    fn pwm_pads(&self, slice: usize) -> u64 {
        self.pins.with_pwm & (3 | 3 << 16) << (2 * slice)
    }

    fn settle_slice(&mut self, slice: usize) {
        if self.pwm[slice].settle(self.now) {
            self.slice_wrapped(slice);
        }
    }

    fn slice_wrapped(&mut self, slice: usize) {
        let raw = self.value(id::PWM, pwm::INTR) | 1 << slice;
        self.set_value(id::PWM, pwm::INTR, raw);
        self.dma_pulse(crate::dma::request::PWM_WRAP0 + slice as u32);
    }

    /// Brings pads, interrupt and the next event in line with the slices.
    fn pwm_settled(&mut self, slices: std::ops::Range<usize>) {
        for slice in slices {
            self.refresh_pads(self.pwm_pads(slice));
        }
        let read = |offset| self.value(id::PWM, offset);
        let status = read(pwm::INTR) & read(pwm::INTE) | read(pwm::INTF);
        self.set_line(irq::PWM_IRQ_WRAP, status != 0);
        let next = (0..SLICES).filter_map(|slice| self.next_of_slice(slice)).min();
        self.arm(Source::Pwm, next.map_or(NEVER, |cycle| self.cycles.time(cycle)));
    }

    fn next_of_slice(&self, slice: usize) -> Option<u64> {
        let state = &self.pwm[slice];
        if !state.runs() {
            return None;
        }
        if self.pwm_pads(slice) != 0 {
            return Some(state.cycle_after(state.until_edge()));
        }
        let read = |offset| self.value(id::PWM, offset) >> slice & 1 != 0;
        let interrupts = read(pwm::INTE) && !read(pwm::INTR);
        let feeds = self.dma_waits_for(crate::dma::request::PWM_WRAP0 + slice as u32);
        (interrupts || feeds).then(|| state.cycle_after(state.until_wrap()))
    }

    pub fn pwm_due(&mut self) {
        (0..SLICES).for_each(|slice| self.settle_slice(slice));
        self.pwm_settled(0..SLICES);
    }

    /// Something else changed what a slice is watched for.
    pub fn plan_pwm(&mut self) {
        if self.pwm.iter().any(Slice::runs) {
            self.pwm_due();
        }
    }

    /// Output of a pad, and whether the slice drives it: channel B can be an input.
    pub fn pwm_output(&self, pad: usize) -> (bool, bool) {
        let (slice, channel) = channel(pad);
        let state = &self.pwm[slice];
        (state.level(channel), channel == 0 || state.mode() == Mode::Free)
    }

    /// Input B of a slice may have changed.
    pub fn pwm_input_changed(&mut self, slice: usize) {
        let high = self.pwm_input(slice);
        let (mode, before) = (self.pwm[slice].mode(), self.pwm[slice].input);
        if mode == Mode::Free || high == before {
            return;
        }
        self.settle_slice(slice);
        let state = &mut self.pwm[slice];
        state.input = high;
        let counts = mode == Mode::Rising && high || mode == Mode::Falling && !high;
        if state.control & ENABLE != 0 && !state.gated && counts && state.sixteenths(16) {
            self.slice_wrapped(slice);
        }
        self.pwm_settled(slice..slice + 1);
    }

    pub fn read_pwm(&mut self, offset: u32) -> Option<u32> {
        (0..SLICES).for_each(|slice| self.settle_slice(slice));
        let slice = (offset / SPACING) as usize;
        Some(match offset {
            pwm::EN => (0..SLICES).fold(0, |all, slice| all | (self.pwm[slice].control & ENABLE) << slice),
            pwm::INTS => {
                let read = |offset| self.value(id::PWM, offset);
                read(pwm::INTR) & read(pwm::INTE) | read(pwm::INTF)
            }
            _ if slice < SLICES && offset % SPACING == pwm::CH0_CTR => self.pwm[slice].counter(),
            _ => return None,
        })
    }

    pub fn write_pwm(&mut self, offset: u32, value: u32) {
        let slice = (offset / SPACING) as usize;
        if slice < SLICES {
            self.settle_slice(slice);
            self.write_slice(slice, offset % SPACING, value);
            return self.pwm_settled(slice..slice + 1);
        }
        (0..SLICES).for_each(|slice| self.settle_slice(slice));
        if offset == pwm::EN {
            for slice in 0..SLICES {
                let enable = value >> slice & 1;
                if self.pwm[slice].control & ENABLE != enable {
                    let control = self.pwm[slice].control ^ ENABLE;
                    self.write_slice(slice, pwm::CH0_CSR, control);
                    self.set_value(id::PWM, SPACING * slice as u32, control);
                }
            }
        }
        self.pwm_settled(0..SLICES);
    }

    fn write_slice(&mut self, slice: usize, offset: u32, value: u32) {
        let input = self.pwm_input(slice);
        let state = &mut self.pwm[slice];
        let mut wrapped = false;
        match offset {
            pwm::CH0_CSR => {
                let before = std::mem::replace(&mut state.control, value & 0x3F);
                if (before ^ value) & 0x31 != 0 {
                    state.fraction = 0;
                }
                state.input = input;
                if state.runs() && value & PHASE_ON != 0 {
                    wrapped = state.count(1);
                } else if state.runs() && value & PHASE_BACK != 0 {
                    state.position = state.position.saturating_sub(1);
                }
            }
            pwm::CH0_DIV => {
                // A whole part of 0 divides by 256.
                state.divider = if value & 0xFF0 == 0 {
                    0x1000 | value & 15
                } else {
                    value & 0xFFF
                };
                state.fraction %= state.divider as u64;
            }
            pwm::CH0_CTR => (state.position, state.fraction) = (value & 0xFFFF, 0),
            pwm::CH0_CC => state.next_compare = value,
            _ => state.next_top = value & 0xFFFF,
        }
        if state.control & ENABLE == 0 {
            (state.compare, state.top) = (state.next_compare, state.next_top);
        }
        if wrapped {
            self.slice_wrapped(slice);
        }
    }
}
