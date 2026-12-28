//! SIO: what both processors reach in a single cycle. Pads, the queues between the processors,
//! spinlocks, dividers and interpolators.

use crate::interpolator::Interpolator;
use crate::pins::HIGH_PADS;
use crate::registers::{id, irq, sio, syscfg};
use crate::soc::Soc;
use silicon::chip::Severity;
use std::collections::VecDeque;

const QUEUE_DEPTH: usize = 8;
/// Cycles of a division.
const DIVISION: u64 = 8;
/// Spinlocks are meant to be held for microseconds; waiting this many cycles is a hang.
const PATIENCE: u64 = 10_000_000;
const INTERPOLATORS: u32 = sio::INTERP0_ACCUM0;
const LOCKS: u32 = sio::SPINLOCK0;

#[derive(Clone, Copy, Default)]
struct Divider {
    dividend: u32,
    divisor: u32,
    signed: bool,
    quotient: u32,
    remainder: u32,
    dirty: bool,
    ready_at: u64,
}

/// What the restoring divider gives, division by zero included.
fn divide(dividend: u32, divisor: u32, signed: bool) -> (u32, u32) {
    let (n, d) = (dividend as i32, divisor as i32);
    match (signed, divisor) {
        (false, 0) => (!0, dividend),
        (true, 0) => (if n < 0 { 1 } else { !0 }, dividend),
        (false, _) => (dividend / divisor, dividend % divisor),
        (true, _) => (n.wrapping_div(d) as u32, n.wrapping_rem(d) as u32),
    }
}

/// What each processor has for itself.
#[derive(Clone)]
struct Private {
    divider: Divider,
    interpolators: [Interpolator; 2],
    /// Words from the other processor.
    queue: VecDeque<u32>,
    wrote_full: bool,
    read_empty: bool,
    /// The lock it waits for, and since when.
    waits: Option<(u32, u64)>,
}

pub struct Sio {
    private: [Private; 2],
    locks: u32,
    owner: [usize; 32],
}

impl Sio {
    pub fn new() -> Sio {
        let private = Private {
            divider: Divider::default(),
            interpolators: [Interpolator::new(false), Interpolator::new(true)],
            queue: VecDeque::new(),
            wrote_full: false,
            read_empty: false,
            waits: None,
        };
        Sio {
            private: [private.clone(), private],
            locks: 0,
            owner: [0; 32],
        }
    }
}

impl Soc {
    pub fn reset_sio(&mut self) {
        self.sio = Sio::new();
        self.queue_interrupts();
        self.set_outputs(0, 0);
    }

    fn queue_interrupts(&mut self) {
        for core in 0..2 {
            let own = &self.sio.private[core];
            let high = !own.queue.is_empty() || own.wrote_full || own.read_empty;
            self.set_line_of(core, irq::SIO_IRQ_PROC0 + core as u32, high);
        }
    }

    pub fn read_sio(&mut self, core: usize, offset: u32) -> u32 {
        let now = self.now;
        let offset = offset & !3;
        match offset {
            sio::CPUID => core as u32,
            sio::GPIO_IN => {
                let bypass = self.value(id::SYSCFG, syscfg::PROC_IN_SYNC_BYPASS);
                self.pins.synchronised(now, bypass as u64) as u32 & 0x3FFF_FFFF
            }
            sio::GPIO_HI_IN => {
                let bypass = self.value(id::SYSCFG, syscfg::PROC_IN_SYNC_BYPASS_HI) as u64;
                (self.pins.synchronised(now, bypass << HIGH_PADS) >> HIGH_PADS) as u32 & 0x3F
            }
            sio::GPIO_OUT => self.pins.sio_out as u32,
            sio::GPIO_OE => self.pins.sio_enable as u32,
            sio::GPIO_HI_OUT => (self.pins.sio_out >> HIGH_PADS) as u32,
            sio::GPIO_HI_OE => (self.pins.sio_enable >> HIGH_PADS) as u32,
            sio::FIFO_ST => {
                let own = &self.sio.private[core];
                let room = self.sio.private[1 - core].queue.len() < QUEUE_DEPTH;
                !own.queue.is_empty() as u32
                    | (room as u32) << 1
                    | (own.wrote_full as u32) << 2
                    | (own.read_empty as u32) << 3
            }
            sio::FIFO_RD => {
                let own = &mut self.sio.private[core];
                let word = own.queue.pop_front();
                own.read_empty |= word.is_none();
                self.queue_interrupts();
                word.unwrap_or(0)
            }
            sio::SPINLOCK_ST => self.sio.locks,
            sio::DIV_UDIVIDEND..=sio::DIV_CSR => self.read_divider(core, offset),
            INTERPOLATORS..=0xFF => {
                let offset = offset - INTERPOLATORS;
                self.sio.private[core].interpolators[offset as usize / 0x40].read(offset % 0x40)
            }
            LOCKS..=sio::SPINLOCK31 => self.take_lock(core, (offset - LOCKS) / 4),
            _ => 0,
        }
    }

    fn read_divider(&mut self, core: usize, offset: u32) -> u32 {
        let ready = self.now >= self.sio.private[core].divider.ready_at;
        if !ready && matches!(offset, sio::DIV_QUOTIENT | sio::DIV_REMAINDER) {
            self.note(Severity::Warning, "divider-early", 0, || {
                "a quotient was read less than 8 cycles after the division began: a real chip gives an unfinished value"
                    .into()
            });
        }
        let divider = &mut self.sio.private[core].divider;
        match offset {
            sio::DIV_UDIVIDEND | sio::DIV_SDIVIDEND => divider.dividend,
            sio::DIV_UDIVISOR | sio::DIV_SDIVISOR => divider.divisor,
            sio::DIV_QUOTIENT => {
                divider.dirty = false;
                divider.quotient
            }
            sio::DIV_REMAINDER => divider.remainder,
            _ => ready as u32 | (divider.dirty as u32) << 1,
        }
    }

    fn write_divider(&mut self, core: usize, offset: u32, value: u32) {
        let now = self.now;
        let divider = &mut self.sio.private[core].divider;
        match offset {
            sio::DIV_UDIVIDEND | sio::DIV_SDIVIDEND => {
                (divider.dividend, divider.signed) = (value, offset == sio::DIV_SDIVIDEND);
            }
            sio::DIV_UDIVISOR | sio::DIV_SDIVISOR => {
                (divider.divisor, divider.signed) = (value, offset == sio::DIV_SDIVISOR);
            }
            // An interrupt handler puts back what it found.
            sio::DIV_QUOTIENT | sio::DIV_REMAINDER => {
                match offset {
                    sio::DIV_QUOTIENT => divider.quotient = value,
                    _ => divider.remainder = value,
                }
                (divider.dirty, divider.ready_at) = (true, 0);
                return;
            }
            _ => return,
        }
        (divider.quotient, divider.remainder) = divide(divider.dividend, divider.divisor, divider.signed);
        (divider.dirty, divider.ready_at) = (true, now + DIVISION);
    }

    /// Reading a lock takes it, and gives 0 if it is taken.
    fn take_lock(&mut self, core: usize, lock: u32) -> u32 {
        let bit = 1 << lock;
        if self.sio.locks & bit == 0 {
            self.sio.locks |= bit;
            self.sio.owner[lock as usize] = core;
            self.sio.private[core].waits = None;
            return bit;
        }
        match self.sio.private[core].waits {
            Some((waited, since)) if waited == lock => {
                if self.now - since > PATIENCE {
                    self.report_stuck(core, lock);
                }
            }
            _ => self.sio.private[core].waits = Some((lock, self.now)),
        }
        0
    }

    fn report_stuck(&mut self, core: usize, lock: u32) {
        let owner = self.sio.owner[lock as usize];
        let (locks, owners) = (self.sio.locks, self.sio.owner);
        let holds = |who: usize, lock: u32| locks >> lock & 1 != 0 && owners[lock as usize] == who;
        let other = self.sio.private[owner].waits.map(|(lock, _)| lock);
        if owner == core {
            self.note(Severity::Error, "spinlock-deadlock", lock, || {
                format!("core {core} waits for spinlock {lock}, which it holds itself")
            });
        } else if let Some(other) = other.filter(|&other| holds(core, other)) {
            self.note(Severity::Error, "spinlock-deadlock", 32, || {
                format!(
                    "core {core} waits for spinlock {lock}, held by core {owner}, which waits for spinlock {other}, \
                     held by core {core}: take locks in the same order everywhere"
                )
            });
        } else {
            self.note(Severity::Warning, "spinlock-starved", lock, || {
                format!("core {core} has waited {PATIENCE} cycles for spinlock {lock}, held by core {owner}")
            });
        }
    }

    pub fn write_sio(&mut self, core: usize, offset: u32, value: u32) {
        let offset = offset & !3;
        match offset {
            sio::GPIO_OUT..=sio::GPIO_HI_OE_XOR => self.write_outputs(offset, value),
            sio::FIFO_ST => {
                let own = &mut self.sio.private[core];
                (own.wrote_full, own.read_empty) = (false, false);
                self.queue_interrupts();
            }
            sio::FIFO_WR => {
                if self.sio.private[1 - core].queue.len() < QUEUE_DEPTH {
                    self.sio.private[1 - core].queue.push_back(value);
                } else {
                    self.sio.private[core].wrote_full = true;
                    self.note(Severity::Warning, "fifo-overflow", core as u32, || {
                        format!("core {core} wrote to the full queue to the other core: the word is lost")
                    });
                }
                self.queue_interrupts();
            }
            sio::DIV_UDIVIDEND..=sio::DIV_CSR => self.write_divider(core, offset, value),
            INTERPOLATORS..=0xFF => {
                let offset = offset - INTERPOLATORS;
                self.sio.private[core].interpolators[offset as usize / 0x40].write(offset % 0x40, value);
            }
            LOCKS..=sio::SPINLOCK31 => self.sio.locks &= !(1 << ((offset - LOCKS) / 4)),
            _ => {}
        }
    }

    /// Eight registers for GPIO0 to 29 and eight for the QSPI pads: output, then output enable,
    /// each to write, set, clear and flip.
    fn write_outputs(&mut self, offset: u32, value: u32) {
        let register = (offset - sio::GPIO_OUT) / 4;
        let (place, mask) = if register < 8 {
            (0, 0x3FFF_FFFF)
        } else {
            (HIGH_PADS, 0x3F)
        };
        let (value, mask) = (((value & mask) as u64) << place, (mask as u64) << place);
        let change = |old: u64| match register % 4 {
            0 => old & !mask | value,
            1 => old | value,
            2 => old & !value,
            _ => old ^ value,
        };
        let (out, enable) = (self.pins.sio_out, self.pins.sio_enable);
        if register % 8 < 4 {
            self.set_outputs(change(out), enable);
        } else {
            self.set_outputs(out, change(enable));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_gives_the_documented_corner_cases() {
        let minus_seven = -7i32 as u32;
        assert_eq!(divide(7, 0, false), (!0, 7));
        assert_eq!(divide(7, 0, true), (!0, 7));
        assert_eq!(divide(minus_seven, 0, true), (1, minus_seven));
        assert_eq!(divide(0x8000_0000, !0, true), (0x8000_0000, 0));
        assert_eq!(divide(minus_seven, 2, true), (-3i32 as u32, -1i32 as u32));
    }
}
