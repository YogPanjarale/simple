//! The interpolators of SIO, two for each processor.

// Bits of the lanes' CTRL
const SIGNED: u32 = 1 << 15;
const CROSS_INPUT: u32 = 1 << 16;
const CROSS_RESULT: u32 = 1 << 17;
const ADD_RAW: u32 = 1 << 18;
/// Only in the first interpolator.
const BLEND: u32 = 1 << 21;
/// Only in the second one.
const CLAMP: u32 = 1 << 22;

#[derive(Clone, Copy, Default, Debug)]
pub struct Interpolator {
    accumulator: [u32; 2],
    base: [u32; 3],
    control: [u32; 2],
    second: bool,
}

struct Lane {
    /// The accumulator, shifted and masked.
    value: u32,
    /// What is added to the base.
    added: u32,
    /// Bits were lost above the mask.
    overflow: bool,
}

impl Interpolator {
    pub fn new(second: bool) -> Interpolator {
        Interpolator {
            second,
            ..Interpolator::default()
        }
    }

    fn lane(&self, i: usize) -> Lane {
        let control = self.control[i];
        let input = self.accumulator[if control & CROSS_INPUT != 0 { 1 - i } else { i }];
        let shifted = input >> (control & 31);
        let (low, high) = (control >> 5 & 31, control >> 10 & 31);
        let below = (2u64 << high).wrapping_sub(1) as u32;
        let mut value = shifted & below & !((1 << low) - 1);
        if control & SIGNED != 0 && value >> high & 1 != 0 {
            value |= !below;
        }
        Lane {
            value,
            added: if control & ADD_RAW != 0 { input } else { value },
            overflow: shifted & !below != 0,
        }
    }

    /// The results of both lanes and of the whole.
    fn results(&self) -> [u32; 3] {
        let (first, second) = (self.lane(0), self.lane(1));
        let [a, b, c] = self.base;
        let mut results = [
            a.wrapping_add(first.added),
            b.wrapping_add(second.added),
            c.wrapping_add(first.value).wrapping_add(second.value),
        ];
        let wide = |value: u32, signed: bool| if signed { value as i32 as i64 } else { value as i64 };
        if !self.second && self.control[0] & BLEND != 0 {
            let signed = self.control[1] & SIGNED != 0;
            let (from, to) = (wide(a, signed), wide(b, signed));
            let part = (second.value & 0xFF) as i64;
            results = [
                part as u32,
                (from + ((part * (to - from)) >> 8)) as u32,
                c.wrapping_add(first.value),
            ];
        }
        if self.second && self.control[0] & CLAMP != 0 {
            let signed = self.control[0] & SIGNED != 0;
            let (value, low, high) = (wide(first.value, signed), wide(a, signed), wide(b, signed));
            results[0] = if value < low { low } else { value.min(high) } as u32;
        }
        results
    }

    /// Registers by their offset from ACCUM0.
    pub fn read(&mut self, offset: u32) -> u32 {
        let word = offset as usize / 4;
        match word {
            0..=1 => self.accumulator[word],
            2..=4 => self.base[word - 2],
            // POP takes the results over into the accumulators, PEEK does not.
            5..=10 => {
                let results = self.results();
                if word < 8 {
                    for i in 0..2 {
                        let crossed = self.control[i] & CROSS_RESULT != 0;
                        self.accumulator[i] = results[if crossed { 1 - i } else { i }];
                    }
                }
                let which = (word - 5) % 3;
                // FORCE_MSB goes only to the program.
                let forced = if which < 2 {
                    (self.control[which] >> 19 & 3) << 28
                } else {
                    0
                };
                results[which] | forced
            }
            11 => {
                let (first, second) = (self.lane(0).overflow as u32, self.lane(1).overflow as u32);
                self.control[0] | first << 23 | second << 24 | (first | second) << 25
            }
            12 => self.control[1],
            13..=14 => self.lane(word - 13).value,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        let word = offset as usize / 4;
        match word {
            0..=1 => self.accumulator[word] = value,
            2..=4 => self.base[word - 2] = value,
            11 => self.control[0] = value & if self.second { 0x005F_FFFF } else { 0x003F_FFFF },
            12 => self.control[1] = value & 0x001F_FFFF,
            13..=14 => {
                let accumulator = &mut self.accumulator[word - 13];
                *accumulator = accumulator.wrapping_add(value & 0x00FF_FFFF);
            }
            15 => {
                for i in 0..2 {
                    let half = value >> (16 * i) & 0xFFFF;
                    let signed = self.control[i] & SIGNED != 0;
                    self.base[i] = if signed { half as i16 as u32 } else { half };
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POP_LANE0: u32 = 0x14;
    const PEEK_LANE0: u32 = 0x20;
    const PEEK_LANE1: u32 = 0x24;
    const CTRL0: u32 = 0x2C;
    const CTRL1: u32 = 0x30;
    const ALL_BITS: u32 = 31 << 10;

    #[test]
    fn every_pop_goes_one_step_on() {
        let mut interpolator = Interpolator::new(false);
        interpolator.write(CTRL0, ALL_BITS);
        interpolator.write(0x08, 9);
        assert_eq!([(); 3].map(|()| interpolator.read(POP_LANE0)), [9, 18, 27]);
    }

    #[test]
    fn blends_between_two_values() {
        let mut interpolator = Interpolator::new(false);
        interpolator.write(CTRL0, BLEND | ALL_BITS);
        interpolator.write(CTRL1, ALL_BITS);
        interpolator.write(0x08, 500);
        interpolator.write(0x0C, 1000);
        interpolator.write(0x04, 128);
        assert_eq!(interpolator.read(PEEK_LANE1), 750);
        interpolator.write(CTRL1, ALL_BITS | SIGNED);
        interpolator.write(0x08, -1000i32 as u32);
        interpolator.write(0x04, 64);
        assert_eq!(interpolator.read(PEEK_LANE1) as i32, -500);
    }

    #[test]
    fn clamps_and_reports_lost_bits() {
        let mut interpolator = Interpolator::new(true);
        interpolator.write(CTRL0, CLAMP | SIGNED | 29 << 10 | 2);
        interpolator.write(0x0C, 255);
        for (value, clamped) in [(-1024i32, 0), (1024, 255), (256, 64)] {
            interpolator.write(0x00, value as u32);
            assert_eq!(interpolator.read(PEEK_LANE0), clamped, "{value}");
        }
        let mut interpolator = Interpolator::new(false);
        interpolator.write(CTRL0, 7 << 10);
        interpolator.write(0x00, 0x100);
        assert_eq!(interpolator.read(CTRL0) >> 23, 0b101);
    }
}
