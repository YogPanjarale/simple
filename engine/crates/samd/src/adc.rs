//! Analog to digital (ADC, DS 33) and back (DAC, DS 35).

use crate::clocks::channel;
use crate::soc::{due, irq, Lanes, Soc};
use silicon::chip::{Severity, Source};
use silicon::time::Ps;

const READY: u32 = 1;
const OVERRUN: u32 = 2;
const WINDOW: u32 = 4;
/// Fastest clock of the converter: DS table 37-24.
const FASTEST: u64 = 2_100_000;
/// Volts of the internal references: DS 33.8.2 and chapter 37.11.
const REFERENCE: f64 = 1.0;
const BANDGAP: f64 = 1.1;
const CORE: f64 = 1.2;
/// The sensor: volts at 25 degrees and per degree, DS table 37-39.
const WARM: f64 = 0.667;
const PER_DEGREE: f64 = 0.0024;
/// Series resistance of the DAC's output. The datasheet names the load, 5 kilohms at least, and
/// no resistance; this is an own choice that such a load hardly moves.
const DAC_OHMS: f64 = 50.0;

/// The pin of each input, DS table 7-1; `NONE` for those this package lacks.
const NONE: u8 = 255;
const INPUTS: [u8; 20] = [
    2, 3, 40, 41, 4, 5, 6, 7, NONE, NONE, 34, 35, NONE, NONE, NONE, NONE, 8, 9, 10, 11,
];

pub struct Adc {
    a: u32,
    reference: u32,
    average: u32,
    sample: u32,
    b: u32,
    window: u32,
    input: u32,
    events: u32,
    inten: u32,
    flags: u32,
    result: u32,
    limits: [u32; 2],
    gain: u32,
    offset: u32,
    calibration: u32,
    /// The input of a scan, and what has been added up.
    scan: u32,
    sum: i64,
    left: u32,
    pub celsius: f64,
}

impl Default for Adc {
    fn default() -> Adc {
        Adc {
            a: 0,
            reference: 0,
            average: 0,
            sample: 0,
            b: 0,
            window: 0,
            input: 0,
            events: 0,
            inten: 0,
            flags: 0,
            result: 0,
            limits: [0; 2],
            gain: 0,
            offset: 0,
            calibration: 0,
            scan: 0,
            sum: 0,
            left: 0,
            celsius: 25.0,
        }
    }
}

impl Adc {
    fn on(&self) -> bool {
        self.a & 2 != 0
    }

    fn resolution(&self) -> u32 {
        [12, 12, 10, 8][(self.b >> 4 & 3) as usize]
    }
}

#[derive(Default)]
pub struct Dac {
    a: u32,
    b: u32,
    events: u32,
    inten: u32,
    flags: u32,
    data: u32,
    buffer: u32,
}

impl Dac {
    /// 0 to 1.
    fn part(&self) -> f64 {
        let data = if self.b & 4 != 0 { self.data >> 6 } else { self.data };
        (data & 0x3ff) as f64 / 1023.0
    }

    fn volts(&self, supply: f64) -> f64 {
        self.part() * if self.b >> 6 == 1 { supply } else { REFERENCE }
    }

    pub fn output(&self, pin: u8, supply: f64) -> Option<Source> {
        (pin == 2 && self.a & 2 != 0 && self.b & 1 != 0).then(|| Source {
            volts: self.volts(supply).min(supply),
            ohms: DAC_OHMS,
        })
    }
}

impl Soc {
    pub fn adc_read(&mut self, o: u32, m: u32) -> u32 {
        let adc = &mut self.adc;
        match o {
            0x00 => adc.a | adc.reference << 8 | adc.average << 16 | adc.sample << 24,
            0x04 => adc.b,
            0x08 => adc.window,
            0x10 => adc.input,
            0x14 => adc.events | adc.inten << 16 | adc.inten << 24,
            0x18 => {
                let v = adc.flags | adc.result << 16;
                if m >> 16 != 0 {
                    adc.flags &= !READY;
                    self.adc_irq();
                }
                v
            }
            0x1c => adc.limits[0],
            0x20 => adc.limits[1],
            0x24 => adc.gain | adc.offset << 16,
            0x28 => adc.calibration,
            _ => 0,
        }
    }

    pub fn adc_write(&mut self, o: u32, w: Lanes) {
        let adc = &mut self.adc;
        match o {
            0x00 => {
                adc.reference = w.byte(1).unwrap_or(adc.reference);
                adc.average = w.byte(2).unwrap_or(adc.average);
                adc.sample = w.byte(3).map_or(adc.sample, |v| v & 0x3f);
                if let Some(v) = w.byte(0) {
                    if v & 1 != 0 {
                        *adc = Adc {
                            celsius: adc.celsius,
                            ..Adc::default()
                        };
                        self.disarm(due::ADC);
                    } else {
                        adc.a = v & 6;
                        if v & 2 == 0 {
                            self.disarm(due::ADC);
                        } else if self.adc.b & 4 != 0 {
                            self.adc_start();
                        }
                    }
                    if v & 3 == 2 && !self.rate(channel::ADC).on() {
                        self.clockless(0x4200_4000, channel::ADC);
                    }
                }
            }
            0x04 => adc.b = w.over(adc.b),
            0x08 => adc.window = w.over(adc.window) & 7,
            0x0c => {
                if w.v & 1 != 0 {
                    self.disarm(due::ADC);
                }
                if w.v & 2 != 0 {
                    self.adc_start();
                }
            }
            0x10 => {
                adc.input = w.over(adc.input);
                adc.scan = adc.input >> 20 & 15;
            }
            0x14 => {
                adc.events = w.byte(0).unwrap_or(adc.events);
                adc.inten &= !w.byte(2).unwrap_or(0);
                adc.inten |= w.byte(3).unwrap_or(0) & 15;
            }
            0x18 => adc.flags &= !w.byte(0).unwrap_or(0),
            0x1c => adc.limits[0] = w.over(adc.limits[0]) & 0xffff,
            0x20 => adc.limits[1] = w.over(adc.limits[1]) & 0xffff,
            0x24 => {
                adc.gain = w.half(0, adc.gain).unwrap_or(adc.gain) & 0xfff;
                adc.offset = w.half(1, adc.offset).unwrap_or(adc.offset) & 0xfff;
            }
            0x28 => adc.calibration = w.over(adc.calibration) & 0x7ff,
            _ => {}
        }
        self.adc_irq();
    }

    fn adc_irq(&mut self) {
        self.interrupt(irq::ADC, self.adc.flags & self.adc.inten != 0);
        self.dma_poll();
    }

    pub fn adc_ready(&self) -> bool {
        self.adc.flags & READY != 0
    }

    pub fn adc_event(&mut self, start: bool) {
        if self.adc.events >> !start as u32 & 1 != 0 {
            if start {
                self.adc_start();
            } else {
                self.disarm(due::ADC);
            }
        }
    }

    /// How long one sample takes: DS 33.6.2.8.
    fn adc_time(&self) -> Ps {
        let adc = &self.adc;
        let clock = self.rate(channel::ADC).slower(4 << (adc.b >> 8 & 7));
        // In half periods: the sampling, and one period for the first bit and for each two more.
        let gain = [0, 1, 1, 2, 2][(adc.input >> 24 & 15).min(4) as usize] * 2;
        let half = (adc.sample as u64 + 1) + 2 + adc.resolution() as u64 + gain;
        clock.len(half) / 2
    }

    fn adc_start(&mut self) {
        if !self.adc.on() || self.armed(due::ADC) {
            return;
        }
        let hz = self.rate(channel::ADC).hertz() / (4 << (self.adc.b >> 8 & 7));
        if hz > FASTEST {
            self.find(Severity::Warning, "adc-clock", 0, |_| {
                format!("the ADC runs at {hz} Hz; it is specified up to 2.1 MHz (DS table 37-24)")
            });
        }
        (self.adc.sum, self.adc.left) = (0, 1 << (self.adc.average & 15).min(10));
        self.arm(due::ADC, self.now.saturating_add(self.adc_time()));
    }

    /// Volts at an input as MUXPOS counts them.
    fn adc_volts(&mut self, input: u32) -> f64 {
        match input {
            0..=0x13 => {
                let pin = INPUTS[input as usize];
                if pin == NONE {
                    return 0.0;
                }
                if !self.port.analog(pin as usize) {
                    self.find(Severity::Warning, "adc-pin", pin as u32, |soc| {
                        format!(
                            "the ADC measures {}, which is not switched to its analog function (PMUX B)",
                            soc.port.name(pin).unwrap_or("a pin")
                        )
                    });
                }
                self.port.volts[pin as usize].clamp(0.0, self.volts)
            }
            0x18 => WARM + PER_DEGREE * (self.adc.celsius - 25.0),
            0x19 => BANDGAP,
            0x1a => CORE / 4.0,
            0x1b => self.volts / 4.0,
            0x1c => self.dac.volts(self.volts),
            _ => 0.0,
        }
    }

    pub fn adc_due(&mut self) {
        let setting = self.adc.input;
        let positive = self.adc_volts((setting & 31) + self.adc.scan);
        let differential = self.adc.b & 1 != 0;
        let negative = match setting >> 8 & 31 {
            pin @ 0..=7 if differential => self.adc_volts(pin),
            _ => 0.0,
        };
        let reference = match self.adc.reference & 15 {
            0 => REFERENCE,
            1 => self.volts / 1.48,
            2 => self.volts / 2.0,
            3 => self.port.volts[3],
            _ => self.port.volts[4],
        };
        let gain = match setting >> 24 & 15 {
            15 => 0.5,
            shift => (1 << shift.min(4)) as f64,
        };
        // The offset and gain corrections work on 12 bits.
        let full = 4096.0;
        let ratio = (positive - negative) * gain / reference.max(1e-3);
        let mut code = if differential {
            (ratio * full / 2.0).floor().clamp(-2048.0, 2047.0)
        } else {
            (ratio * full).floor().clamp(0.0, 4095.0)
        } as i64;
        let adc = &mut self.adc;
        if adc.b & 8 != 0 {
            let offset = ((adc.offset << 20) as i32 >> 20) as i64;
            code = ((code - offset) * adc.gain as i64) >> 11;
            code = code.clamp(
                if differential { -2048 } else { 0 },
                if differential { 2047 } else { 4095 },
            );
        }
        adc.sum += code >> (12 - adc.resolution());
        adc.left = adc.left.saturating_sub(1);
        if adc.left != 0 {
            let at = self.now + self.adc_time();
            return self.arm(due::ADC, at);
        }
        // More than 16 samples are shifted down by themselves: DS table 33-3.
        let samples = (adc.average & 15).min(10);
        let shift = samples.saturating_sub(4) + (adc.average >> 4 & 7);
        let mut result = (adc.sum >> shift) as u32 & 0xffff;
        if adc.b & 2 != 0 {
            result = result << (16 - adc.resolution()) & 0xffff;
        }
        if adc.flags & READY != 0 {
            adc.flags |= OVERRUN;
        }
        adc.result = result;
        adc.flags |= READY;
        let [low, high] = adc.limits;
        let hit = match adc.window {
            1 => result > low,
            2 => result < high,
            3 => result > low && result < high,
            4 => result < low || result > high,
            _ => false,
        };
        adc.flags |= hit as u32 * WINDOW;
        let scans = setting >> 16 & 15;
        if scans != 0 {
            adc.scan = (adc.scan + 1) % (scans + 1);
        }
        let events = adc.events;
        let again = adc.b & 4 != 0;
        if events & 0x10 != 0 {
            self.event(66);
        }
        if events & 0x20 != 0 && hit {
            self.event(67);
        }
        self.adc_irq();
        if again {
            self.adc_start();
        }
    }

    // ---- DAC -------------------------------------------------------------------

    pub fn dac_read(&self, o: u32) -> u32 {
        let dac = &self.dac;
        match o {
            0x00 => dac.a | dac.b << 8 | dac.events << 16,
            0x04 => (dac.inten * 0x101) | (dac.flags << 16),
            0x08 => dac.data,
            0x0c => dac.buffer,
            _ => 0,
        }
    }

    pub fn dac_write(&mut self, o: u32, w: Lanes) {
        let dac = &mut self.dac;
        match o {
            0x00 => {
                dac.b = w.byte(1).unwrap_or(dac.b);
                dac.events = w.byte(2).unwrap_or(dac.events);
                if let Some(v) = w.byte(0) {
                    if v & 1 != 0 {
                        *dac = Dac::default();
                    } else {
                        dac.a = v & 6;
                        // The buffer can take a value.
                        dac.flags |= v & 2;
                    }
                }
            }
            0x04 => {
                dac.inten &= !w.byte(0).unwrap_or(0);
                dac.inten |= w.byte(1).unwrap_or(0) & 7;
                dac.flags &= !w.byte(2).unwrap_or(0);
            }
            0x08 => dac.data = w.over(dac.data) & 0xffff,
            0x0c => {
                dac.buffer = w.over(dac.buffer) & 0xffff;
                dac.flags &= !2;
            }
            _ => {}
        }
        self.dac_irq();
        self.refresh(2);
    }

    fn dac_irq(&mut self) {
        self.interrupt(irq::DAC, self.dac.flags & self.dac.inten != 0);
        self.dma_poll();
    }

    pub fn dac_empty(&self) -> bool {
        self.dac.flags & 2 != 0
    }

    pub fn dac_event(&mut self) {
        if self.dac.events & 1 != 0 {
            self.dac.data = self.dac.buffer;
            self.dac.flags |= 2;
            self.dac_irq();
            self.refresh(2);
        }
    }
}
