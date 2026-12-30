//! Memory with named banks, clocks that change their rate, and what the blocks of the chip tell
//! each other.

use silicon::time::{Ps, NEVER, SEC};

pub type Pin = u8;
/// A signal that is on no pin.
pub const NO_PIN: Pin = 255;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pull {
    #[default]
    None,
    Up,
    Down,
}

/// What a pad does, as its registers say it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Drive {
    /// `None`: not driving.
    pub out: Option<bool>,
    pub pull: Pull,
    /// Rated strength in mA. 0 before the first configuration.
    pub ma: u8,
    /// The digital input is connected.
    pub input: bool,
}

/// One phase on an I2C bus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum I2cOp {
    /// START or repeated START.
    Start,
    /// Master sends a byte; the first after START is the address.
    Write(u8),
    /// Master clocks in a byte.
    Read,
    /// Master's answer to the byte it just read.
    ReadAck(bool),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct I2cReply {
    /// For `Write`: somebody pulled SDA low in the acknowledge slot.
    pub ack: bool,
    /// For `Read`: what was on SDA.
    pub data: u8,
    /// Another master won the arbitration.
    pub lost: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResetCause {
    PowerOn,
    Pin,
    Watchdog,
    Software,
}

/// A clock whose rate changes. Conversion is anchored where the rate last changed and uses exact
/// fractions, so it never drifts.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    hz: u64,
    at: Ps,
    cycle: u64,
    /// Picoseconds per cycle where that is a whole number.
    whole: u64,
}

impl Clock {
    pub fn new(hz: u64) -> Self {
        Clock {
            hz,
            at: 0,
            cycle: 0,
            whole: Self::whole(hz),
        }
    }
    fn whole(hz: u64) -> u64 {
        if hz != 0 && SEC.is_multiple_of(hz) {
            SEC / hz
        } else {
            0
        }
    }
    pub fn hz(&self) -> u64 {
        self.hz
    }
    pub fn retune(&mut self, hz: u64, now: Ps) {
        *self = Clock {
            hz,
            at: now,
            cycle: self.cycles(now),
            whole: Self::whole(hz),
        };
    }
    /// Time at which cycle number `c` begins.
    pub fn ps(&self, c: u64) -> Ps {
        let d = c.saturating_sub(self.cycle);
        if self.whole != 0 {
            self.at.saturating_add(d.saturating_mul(self.whole))
        } else if self.hz == 0 {
            NEVER
        } else {
            self.at + (d as u128 * SEC as u128).div_ceil(self.hz as u128) as u64
        }
    }
    /// Cycles that have fully elapsed at time `t`.
    pub fn cycles(&self, t: Ps) -> u64 {
        let d = t.saturating_sub(self.at);
        let gone = d
            .checked_div(self.whole)
            .unwrap_or_else(|| (d as u128 * self.hz as u128 / SEC as u128) as u64);
        self.cycle + gone
    }
    /// First cycle that begins at or after `t`.
    pub fn cycles_ceil(&self, t: Ps) -> u64 {
        if t >= NEVER / 2 {
            return u64::MAX / 2;
        }
        let c = self.cycles(t);
        if self.ps(c) < t {
            c + 1
        } else {
            c
        }
    }
}

/// One deadline per source of events, with the first of them at hand.
#[derive(Clone, Debug)]
pub struct Deadlines<const N: usize> {
    at: [u64; N],
    min: u64,
}

impl<const N: usize> Default for Deadlines<N> {
    fn default() -> Self {
        Deadlines {
            at: [NEVER; N],
            min: NEVER,
        }
    }
}

impl<const N: usize> Deadlines<N> {
    pub fn next(&self) -> u64 {
        self.min
    }
    pub fn get(&self, i: usize) -> u64 {
        self.at[i]
    }
    pub fn set(&mut self, i: usize, t: u64) {
        let old = std::mem::replace(&mut self.at[i], t);
        if t <= self.min {
            self.min = t;
        } else if old == self.min {
            self.min = self.at.iter().copied().min().unwrap_or(NEVER);
        }
    }
    pub fn clear(&mut self, i: usize) {
        self.set(i, NEVER)
    }
    /// Takes the first deadline due at or before `now`, the lowest index on a tie.
    pub fn pop(&mut self, now: u64) -> Option<(usize, u64)> {
        if self.min > now {
            return None;
        }
        let t = self.min;
        let i = self.at.iter().position(|&a| a == t)?;
        self.clear(i);
        Some((i, t))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BankId(usize);

#[derive(Clone, Copy)]
struct Region {
    base: u32,
    len: u32,
    bank: usize,
    offset: u32,
    writable: bool,
}

/// Banks of memory and where they are visible. One bank can be seen at two places, as the flash
/// at address 0.
#[derive(Default)]
pub struct Mem {
    banks: Vec<Vec<u8>>,
    regions: Vec<Region>,
}

impl Mem {
    pub fn bank(&mut self, len: u32) -> BankId {
        self.banks.push(vec![0; len as usize]);
        BankId(self.banks.len() - 1)
    }
    pub fn map(&mut self, base: u32, bank: BankId, len: u32, writable: bool) {
        self.regions.push(Region {
            base,
            len,
            bank: bank.0,
            offset: 0,
            writable,
        });
    }
    pub fn unmap(&mut self, base: u32) {
        self.regions.retain(|region| region.base != base);
    }
    pub fn len(&self, bank: BankId) -> u32 {
        self.banks[bank.0].len() as u32
    }
    pub fn bytes(&self, bank: BankId) -> &[u8] {
        &self.banks[bank.0]
    }
    pub fn poke(&mut self, bank: BankId, offset: u32, data: &[u8]) {
        let bank = &mut self.banks[bank.0];
        let from = (offset as usize).min(bank.len());
        let n = data.len().min(bank.len() - from);
        bank[from..from + n].copy_from_slice(&data[..n]);
    }
    pub fn fill(&mut self, bank: BankId, offset: u32, len: u32, value: u8) {
        self.banks[bank.0][offset as usize..(offset + len) as usize].fill(value);
    }
    fn region(&self, addr: u32, size: u32) -> Option<&Region> {
        self.regions.iter().find(|r| {
            let at = addr.wrapping_sub(r.base);
            at < r.len && size <= r.len - at
        })
    }
    /// The bank behind an address, the place in it, and whether a store changes it.
    pub fn resolve(&self, addr: u32) -> Option<(BankId, u32, bool)> {
        self.region(addr, 1)
            .map(|r| (BankId(r.bank), addr - r.base + r.offset, r.writable))
    }
    pub fn read(&self, addr: u32, size: u32) -> Option<u32> {
        let r = self.region(addr, size)?;
        let at = (addr - r.base + r.offset) as usize;
        let bank = &self.banks[r.bank];
        Some(match size {
            1 => bank[at] as u32,
            2 => u16::from_le_bytes([bank[at], bank[at + 1]]) as u32,
            _ => u32::from_le_bytes([bank[at], bank[at + 1], bank[at + 2], bank[at + 3]]),
        })
    }
    /// `None` where no store is possible.
    pub fn write(&mut self, addr: u32, size: u32, value: u32) -> Option<()> {
        let r = *self.region(addr, size)?;
        if !r.writable {
            return None;
        }
        let at = (addr - r.base + r.offset) as usize;
        self.banks[r.bank][at..at + size as usize].copy_from_slice(&value.to_le_bytes()[..size as usize]);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_rates_do_not_drift() {
        for hz in [133_000_000u64, 72_000_000, 96_000_000, 12_345_678] {
            let mut clock = Clock::new(8_000_000);
            clock.retune(hz, 777);
            for cycle in [clock.cycles(777), 1 << 20, 1 << 33] {
                assert_eq!(clock.cycles(clock.ps(cycle)), cycle, "{hz} {cycle}");
                assert_eq!(clock.cycles_ceil(clock.ps(cycle)), cycle, "{hz} {cycle}");
            }
        }
    }

    #[test]
    fn deadlines_keep_the_first() {
        let mut d = Deadlines::<4>::default();
        d.set(2, 50);
        d.set(1, 30);
        d.set(3, 30);
        d.set(1, 90);
        assert_eq!(d.pop(40), Some((3, 30)));
        assert_eq!(d.pop(40), None);
        d.clear(2);
        assert_eq!(d.next(), 90);
    }

    #[test]
    fn a_bank_is_seen_at_two_places_and_no_access_leaves_it() {
        let mut mem = Mem::default();
        let flash = mem.bank(8);
        mem.poke(flash, 4, &[1, 2, 3, 4]);
        mem.map(0x0800_0000, flash, 8, false);
        mem.map(0, flash, 8, false);
        assert_eq!(mem.read(4, 4), Some(0x0403_0201));
        assert_eq!(mem.read(0x0800_0006, 2), Some(0x0403));
        assert_eq!(mem.read(0x0800_0006, 4), None);
        assert_eq!(mem.write(4, 1, 0), None);
        mem.unmap(0);
        assert_eq!(mem.read(4, 1), None);
    }
}
