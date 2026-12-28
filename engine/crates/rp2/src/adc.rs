//! The ADC: 12 bits, 96 cycles of clk_adc for a sample, the four inputs GPIO26 to 29 and the
//! temperature sensor, round robin and a queue of four samples. Datasheet 4.9.

use crate::registers::{adc, id, irq};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER, SEC};
use std::collections::VecDeque;

// Bits of CS
const ENABLE: u32 = 1;
const SENSOR_ENABLE: u32 = 1 << 1;
const START_ONCE: u32 = 1 << 2;
const START_MANY: u32 = 1 << 3;
const READY: u32 = 1 << 8;
/// Where the number of the input to convert is, and where the mask of those that take turns.
const SELECT: u32 = 12;
const ROUND_ROBIN: u32 = 16;

// Bits of FCS
const QUEUE_ENABLE: u32 = 1;
const SHIFT: u32 = 1 << 1;
const REQUEST_ENABLE: u32 = 1 << 3;
const EMPTY: u32 = 1 << 8;
const FULL: u32 = 1 << 9;
const UNDERFLOW: u32 = 1 << 10;
const OVERFLOW: u32 = 1 << 11;

const FIRST_PAD: usize = 26;
const PADS: u32 = 4;
/// The pads and the temperature sensor.
const INPUTS: u32 = PADS + 1;
const DEPTH: usize = 4;
/// Cycles of clk_adc for one sample, datasheet 4.9.2.
const CONVERSION: u64 = 96;

/// Codes whose step is too wide (erratum RP2040-E11), and how wide, in steps. The width is
/// read off the plot of the differential nonlinearity in the datasheet.
const WIDE: [f64; 4] = [512.0, 1536.0, 2560.0, 3584.0];
const WIDTH: f64 = 9.0;

pub struct Adc {
    queue: VecDeque<u16>,
    /// End of the conversion under way, and the code it will give.
    done: Option<Ps>,
    code: u32,
    /// When the free-running mode started, and its next trigger in 256ths of a cycle from there.
    origin: Ps,
    next: u64,
    /// Temperature of the die in degrees Celsius.
    pub temperature: f64,
}

impl Adc {
    pub fn new() -> Adc {
        Adc {
            queue: VecDeque::new(),
            done: None,
            code: 0,
            origin: 0,
            next: 0,
            temperature: 27.0,
        }
    }
}

/// The code for a voltage: ideal, except that four codes take more than their share and all
/// others a little less.
fn code_of(volts: f64, reference: f64) -> u32 {
    let mut left = (volts / reference * 4096.0).clamp(0.0, 4095.999);
    let narrow = (4096.0 - 4.0 * WIDTH) / 4092.0;
    let mut code = 0.0;
    for wide in WIDE {
        let steps = wide - code;
        if left < steps * narrow {
            return (code + left / narrow) as u32;
        }
        left -= steps * narrow;
        if left < WIDTH {
            return wide as u32;
        }
        left -= WIDTH;
        code = wide + 1.0;
    }
    ((code + left / narrow) as u32).min(4095)
}

impl Soc {
    fn adc_register(&self, offset: u32) -> u32 {
        self.value(id::ADC, offset)
    }

    fn free_running(&self) -> bool {
        self.adc_register(adc::CS) & (ENABLE | START_MANY) == ENABLE | START_MANY
    }

    /// Time for a number of cycles of clk_adc.
    fn adc_cycles(&self, cycles: u64) -> Ps {
        match self.clocks.adc {
            0 => NEVER,
            hz => (cycles as u128 * SEC as u128).div_ceil(hz as u128) as Ps,
        }
    }

    fn next_trigger(&self) -> Ps {
        self.adc.origin.saturating_add(self.adc_cycles(self.adc.next / 256))
    }

    fn sample(&mut self, input: u32) -> u32 {
        // ADC_AVDD is taken to be the supply of the pads, as on a Pico.
        let reference = self.pins.supply;
        let volts = match input {
            0..PADS => {
                let pad = FIRST_PAD + input as usize;
                if self.pad_is_digital(pad) {
                    self.note(Severity::Note, "adc-pad-digital", input, || {
                        format!("ADC input {input} is sampled while the digital side of GPIO{pad} is still on; it can load or disturb the input (use adc_gpio_init)")
                    });
                }
                self.pins.volts(pad)
            }
            // The voltage across a diode, datasheet 4.9.5.
            PADS if self.adc_register(adc::CS) & SENSOR_ENABLE != 0 => 0.706 - (self.adc.temperature - 27.0) * 0.001721,
            _ => 0.0,
        };
        code_of(volts, reference)
    }

    fn start_conversion(&mut self) {
        if self.clocks.adc == 0 {
            self.note(Severity::Warning, "adc-no-clock", 0, || {
                "an ADC conversion was started but clk_adc is stopped; it never completes".into()
            });
            return;
        }
        self.adc.code = self.sample(self.adc_register(adc::CS) >> SELECT & 7);
        self.adc.done = Some(self.time().saturating_add(self.adc_cycles(CONVERSION)));
    }

    /// The queue holds as many samples as FCS.THRESH asks for.
    fn adc_filled(&self) -> bool {
        let control = self.adc_register(adc::FCS);
        let threshold = (control >> 24 & 15).max(1);
        control & QUEUE_ENABLE != 0 && self.adc.queue.len() >= threshold as usize
    }

    /// The cycle from which the DMA may take samples.
    pub fn adc_requests(&self) -> u64 {
        if self.adc_register(adc::FCS) & REQUEST_ENABLE != 0 && self.adc_filled() {
            0
        } else {
            u64::MAX
        }
    }

    fn adc_interrupt(&mut self) {
        let raw = self.adc_filled() as u32;
        let status = raw & self.adc_register(adc::INTE) | self.adc_register(adc::INTF);
        self.set_value(id::ADC, adc::INTR, raw);
        self.set_value(id::ADC, adc::INTS, status);
        self.set_line(irq::ADC_IRQ_FIFO, status != 0);
    }

    fn plan_adc(&mut self) {
        let at = match self.adc.done {
            Some(done) => done,
            None if self.free_running() && self.clocks.adc != 0 => self.next_trigger(),
            None => NEVER,
        };
        self.arm(Source::Adc, at);
    }

    /// A conversion has ended, or the next one of the free-running mode is due.
    pub fn adc_due(&mut self) {
        let now = self.time();
        if self.adc.done.is_some_and(|done| done <= now) {
            self.adc.done = None;
            self.finish_conversion();
        }
        if self.free_running() && self.adc.done.is_none() && self.next_trigger() <= now {
            self.start_conversion();
            // DIV + 1 cycles from trigger to trigger, but never less than a conversion takes.
            let period = self.adc_register(adc::DIV) as u64 + 256;
            self.adc.next += period.max(CONVERSION * 256);
        }
        self.plan_adc();
    }

    fn finish_conversion(&mut self) {
        let code = self.adc.code;
        self.set_value(id::ADC, adc::RESULT, code);
        let control = self.adc_register(adc::FCS);
        if control & QUEUE_ENABLE != 0 {
            if self.adc.queue.len() < DEPTH {
                let sample = if control & SHIFT != 0 { code >> 4 } else { code };
                self.adc.queue.push_back(sample as u16);
            } else {
                self.set_value(id::ADC, adc::FCS, control | OVERFLOW);
                self.note(Severity::Note, "adc-fifo-overflow", 0, || {
                    "the ADC FIFO was full; a sample is lost".into()
                });
            }
        }
        let select = self.adc_register(adc::CS);
        let turns = select >> ROUND_ROBIN & 0x1F;
        if turns != 0 {
            let now = select >> SELECT & 7;
            let next = (1..=INPUTS)
                .map(|step| (now + step) % INPUTS)
                .find(|&input| turns >> input & 1 != 0);
            let next = next.unwrap_or(now);
            self.set_value(id::ADC, adc::CS, select & !(7 << SELECT) | next << SELECT);
        }
        self.adc_interrupt();
    }

    /// clk_adc changed: what is under way starts over at the new rate.
    pub fn adc_clock_changed(&mut self) {
        let now = self.time();
        if self.adc.done.is_some() {
            self.adc.done = Some(now.saturating_add(self.adc_cycles(CONVERSION)));
        }
        (self.adc.origin, self.adc.next) = (now, 0);
        self.plan_adc();
    }

    pub fn reset_adc(&mut self) {
        let temperature = self.adc.temperature;
        self.adc = Adc::new();
        self.adc.temperature = temperature;
        self.adc_interrupt();
        self.plan_adc();
    }

    pub fn read_adc(&mut self, offset: u32) -> Option<u32> {
        let stored = self.adc_register(offset);
        Some(match offset {
            adc::CS => {
                let ready = stored & ENABLE != 0 && self.adc.done.is_none();
                stored | if ready { READY } else { 0 }
            }
            adc::FCS => {
                let level = self.adc.queue.len();
                let state = if level == 0 { EMPTY } else { 0 } | if level == DEPTH { FULL } else { 0 };
                stored | state | (level as u32) << 16
            }
            adc::FIFO => match self.adc.queue.pop_front() {
                Some(sample) => {
                    self.adc_interrupt();
                    sample as u32
                }
                None => {
                    let control = self.adc_register(adc::FCS);
                    self.set_value(id::ADC, adc::FCS, control | UNDERFLOW);
                    0
                }
            },
            _ => return None,
        })
    }

    /// `value` is stored already; `old` is what the register held before.
    pub fn write_adc(&mut self, offset: u32, value: u32, old: u32) {
        match offset {
            adc::CS => {
                // START_ONCE is a strobe.
                self.set_value(id::ADC, offset, self.adc_register(offset) & !START_ONCE);
                if value & ENABLE == 0 {
                    self.adc.done = None;
                } else if value & START_MANY != 0 {
                    if old & (ENABLE | START_MANY) != ENABLE | START_MANY {
                        (self.adc.origin, self.adc.next) = (self.time(), 0);
                    }
                } else if value & START_ONCE != 0 && self.adc.done.is_none() {
                    self.start_conversion();
                }
            }
            adc::FCS if value & QUEUE_ENABLE == 0 => self.adc.queue.clear(),
            _ => {}
        }
        self.adc_interrupt();
        self.plan_adc();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transfer_curve_has_the_four_wide_codes_and_no_others() {
        let mut hits = [0u32; 4096];
        for i in 0..4096 * 64 {
            hits[code_of(i as f64 / 64.0, 4096.0) as usize] += 1;
        }
        for (code, &count) in hits.iter().enumerate() {
            if [512, 1536, 2560, 3584].contains(&code) {
                assert!((570..=582).contains(&count), "{code}: {count}");
            } else {
                assert!((62..=66).contains(&count), "{code}: {count}");
            }
        }
        // The curve stays centred.
        assert_eq!(code_of(1.65, 3.3), 2048);
    }

    #[test]
    fn inputs_take_turns_and_a_sample_takes_96_cycles() {
        use crate::registers::{clocks, resets, BLOCKS};
        let mut soc = Soc::new(&[], Some(12_000_000), 0);
        let mut write = |block: usize, offset, value| {
            soc.store(0, BLOCKS[block].base + offset, 4, value).unwrap();
        };
        write(id::RESETS, resets::RESET, 0);
        // clk_adc from the ring oscillator
        write(id::CLOCKS, clocks::CLK_ADC_CTRL, 1 << 11 | 2 << 5);
        write(id::ADC, adc::FCS, QUEUE_ENABLE);
        soc.set_pad_volts(26, 0.33);
        soc.set_pad_volts(28, 2.97);
        let hz = soc.clocks.adc as u128;
        assert_ne!(hz, 0);
        let start = soc.time();
        // Inputs 0 and 2 by turns, starting with 0
        let control = ENABLE | START_MANY | 0b101 << ROUND_ROBIN;
        soc.store(0, BLOCKS[id::ADC].base + adc::CS, 4, control).unwrap();
        let mut times = Vec::new();
        while soc.adc.queue.len() < DEPTH {
            let before = soc.adc.queue.len();
            soc.now = soc.cycles.next(soc.deadline()).max(soc.now);
            soc.happen();
            if soc.adc.queue.len() > before {
                times.push(soc.time() - start);
            }
        }
        let cycle = soc.cycles.time(soc.now + 1) - soc.time();
        for (i, &time) in times.iter().enumerate() {
            let wanted = ((i as u128 + 1) * 96 * SEC as u128 / hz) as Ps;
            assert!(
                time.abs_diff(wanted) <= 2 * cycle,
                "sample {i}: {time} instead of {wanted}"
            );
        }
        let near = |code: u16, wanted: u16| code.abs_diff(wanted) <= 8;
        let samples = &soc.adc.queue;
        assert!(near(samples[0], 410) && near(samples[1], 3686), "{samples:?}");
        assert!(near(samples[2], 410) && near(samples[3], 3686), "{samples:?}");
    }
}
