//! Oscillators, PLLs and the clock generators.

use crate::registers::{clocks, id, irq, pll_sys, rosc, xosc};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER, SEC, US};

// Passwords of the oscillators' registers.
const ENABLE: u32 = 0xFAB;
const DISABLE: u32 = 0xD1E;
const DORMANT: u32 = 0x636F_6D61;
const WAKE: u32 = 0x7761_6B65;
const BAD_WRITE: u32 = 1 << 24;

/// The datasheet gives no lock time; the SDK only waits for the lock. An assumption.
const LOCK_TIME: Ps = 40 * US;

// The registers of the four clock outputs.
const OUTPUT_CTRL: [u32; 4] = [
    clocks::CLK_GPOUT0_CTRL,
    clocks::CLK_GPOUT1_CTRL,
    clocks::CLK_GPOUT2_CTRL,
    clocks::CLK_GPOUT3_CTRL,
];
const OUTPUT_DIV: [u32; 4] = [
    clocks::CLK_GPOUT0_DIV,
    clocks::CLK_GPOUT1_DIV,
    clocks::CLK_GPOUT2_DIV,
    clocks::CLK_GPOUT3_DIV,
];

/// Frequencies in hertz, 0 for a clock that stands still.
pub struct Clocks {
    /// The crystal on XIN and XOUT.
    crystal: Option<u32>,
    /// When the crystal oscillator is stable: 0 once it is, `NEVER` while off.
    crystal_ready: Ps,
    crystal_on: bool,
    crystal_dormant: bool,
    ring_dormant: bool,
    ring_divider: u32,
    /// Countdown registers of the two oscillators: when they were written, and with what.
    countdown: [(Ps, u32); 2],
    /// State behind the random bit.
    pub random: u64,
    /// When each PLL locks, as with the crystal.
    lock: [Ps; 2],
    /// Settings the locks belong to.
    locked_with: [(u32, u32); 2],
    /// The input the two glitchless switches are really on.
    ref_input: u32,
    sys_input: u32,
    /// clk_sys stopped and was put back on clk_ref.
    resuscitated: bool,
    resus_at: Ps,
    measured: u32,
    measured_at: Ps,
    pll: [u64; 2],
    pub reference: u64,
    pub peri: u64,
    pub usb: u64,
    pub adc: u64,
    pub rtc: u64,
    /// The four clock outputs, and since when each has had its frequency.
    outputs: [(u64, Ps); 4],
}

impl Clocks {
    pub fn new(crystal: Option<u32>) -> Clocks {
        Clocks {
            crystal,
            crystal_ready: NEVER,
            crystal_on: false,
            crystal_dormant: false,
            ring_dormant: false,
            ring_divider: 16,
            countdown: [(0, 0); 2],
            random: 0x2545_F491_4F6C_DD1D,
            lock: [NEVER; 2],
            locked_with: [(0, 0); 2],
            ref_input: 0,
            sys_input: 0,
            resuscitated: false,
            resus_at: NEVER,
            measured: 0,
            measured_at: NEVER,
            pll: [0; 2],
            reference: 0,
            peri: 0,
            usb: 0,
            adc: 0,
            rtc: 0,
            outputs: [(0, 0); 4],
        }
    }

    pub fn power_on(&mut self) {
        *self = Clocks::new(self.crystal);
    }

    fn crystal_hz(&self) -> u64 {
        if self.crystal_ready == 0 && !self.crystal_dormant {
            self.crystal.unwrap_or(0) as u64
        } else {
            0
        }
    }
}

/// What is left of a value counted down since `from`.
fn count_down((from, value): (Ps, u32), hz: u64, now: Ps) -> u32 {
    let gone = (now - from) as u128 * hz as u128 / SEC as u128;
    (value as u128).saturating_sub(gone) as u32
}

impl Soc {
    /// The ring oscillator. Datasheet 2.17: about 6 MHz after reset with 8 stages divided by 16;
    /// a stage gets faster with its drive strength.
    fn ring_hz(&self) -> u64 {
        let control = self.value(id::ROSC, rosc::CTRL);
        if self.clocks.ring_dormant || control >> 12 == DISABLE {
            return 0;
        }
        let stages = match control & 0xFFF {
            0xFA5 => 6,
            0xFA7 => 4,
            0xFA6 => 2,
            _ => 8,
        };
        let delay: u64 = (0..stages)
            .map(|stage| {
                let strengths = self.value(id::ROSC, if stage < 4 { rosc::FREQA } else { rosc::FREQB });
                let valid = strengths >> 16 == 0x9696;
                let strength = if valid { strengths >> (4 * (stage % 4)) & 7 } else { 0 };
                12 / (1 + strength.count_ones() as u64)
            })
            .sum();
        96_000_000 * 96 / delay / self.clocks.ring_divider as u64
    }

    fn pll_hz(&self, pll: usize) -> u64 {
        let read = |offset| self.value(id::PLL_SYS + pll, offset);
        let (control, power, post) = (read(pll_sys::CS), read(pll_sys::PWR), read(pll_sys::PRIM));
        let crystal = self.clocks.crystal_hz();
        if control >> 8 & 1 != 0 {
            return crystal;
        }
        let dividers = (post >> 16 & 7) as u64 * (post >> 12 & 7) as u64 * (control & 63) as u64;
        // Bit 3 switches the dividers behind the oscillator off.
        if self.clocks.lock[pll] != 0 || power >> 3 & 1 != 0 || dividers == 0 {
            return 0;
        }
        crystal * read(pll_sys::FBDIV_INT) as u64 / dividers
    }

    fn pll_running(&self, pll: usize) -> bool {
        let read = |offset| self.value(id::PLL_SYS + pll, offset);
        // Bits 0 and 5 switch the PLL and its oscillator off.
        read(pll_sys::PWR) & 0x21 == 0 && read(pll_sys::FBDIV_INT) != 0
    }

    /// The auxiliary input that a generator's CTRL selects.
    fn auxiliary(&self, control_register: u32) -> u64 {
        // The clock outputs have more inputs and so one more bit to choose.
        let output = OUTPUT_CTRL.contains(&control_register);
        let mask = if output { 15 } else { 7 };
        let select = self.value(id::CLOCKS, control_register) >> 5 & mask;
        let [sys, usb] = self.clocks.pll;
        let (ring, crystal) = (self.ring_hz(), self.clocks.crystal_hz());
        // The two inputs from pads stand still: no clock from outside is simulated.
        let inputs: &[u64] = match control_register {
            clocks::CLK_REF_CTRL => &[usb],
            clocks::CLK_SYS_CTRL => &[sys, usb, ring, crystal],
            clocks::CLK_PERI_CTRL => &[self.cycles.hz(), sys, usb, ring, crystal],
            _ if output => &[
                sys,
                0,
                0,
                usb,
                ring,
                crystal,
                self.cycles.hz(),
                self.clocks.usb,
                self.clocks.adc,
                self.clocks.rtc,
                self.clocks.reference,
            ],
            _ => &[usb, sys, ring, crystal],
        };
        inputs.get(select as usize).copied().unwrap_or(0)
    }

    /// Divides by a generator's DIV, 24 bits before and 8 after the point where they exist.
    fn divided(&self, divider_register: u32, hz: u64) -> u64 {
        let divider = self.value(id::CLOCKS, divider_register) as u64;
        let whole = match divider_register {
            clocks::CLK_SYS_DIV | clocks::CLK_RTC_DIV => 1 << 24,
            _ if OUTPUT_DIV.contains(&divider_register) => 1 << 24,
            _ => 4,
        };
        // A whole part of 0 means the largest one plus one.
        let divider = if divider >> 8 == 0 { whole << 8 } else { divider };
        ((hz as u128) << 8).div_euclid(divider as u128) as u64
    }

    fn generated(&self, control: u32, divider: Option<u32>) -> u64 {
        // Bit 11 enables, bit 10 kills.
        if self.value(id::CLOCKS, control) >> 10 & 3 != 2 {
            return 0;
        }
        let hz = self.auxiliary(control);
        divider.map_or(hz, |divider| self.divided(divider, hz))
    }

    /// Works out every frequency anew after something changed, and when to look again.
    pub fn settle_clocks(&mut self) {
        let now = self.time();
        for pll in 0..2 {
            self.settle_pll(pll, now);
            self.clocks.pll[pll] = self.pll_hz(pll);
        }

        // A glitchless switch lets go of the old clock only when the new one runs.
        let reference = |soc: &Soc, input| match input {
            1 => soc.auxiliary(clocks::CLK_REF_CTRL),
            2 => soc.clocks.crystal_hz(),
            _ => soc.ring_hz(),
        };
        let wanted = self.value(id::CLOCKS, clocks::CLK_REF_CTRL) & 3;
        if reference(self, wanted) != 0 {
            self.clocks.ref_input = wanted;
        }
        let hz = reference(self, self.clocks.ref_input);
        self.clocks.reference = self.divided(clocks::CLK_REF_DIV, hz);

        let system = |soc: &Soc, input| match input {
            0 => soc.clocks.reference,
            _ => soc.auxiliary(clocks::CLK_SYS_CTRL),
        };
        let wanted = self.value(id::CLOCKS, clocks::CLK_SYS_CTRL) & 1;
        let wanted = if self.clocks.resuscitated { 0 } else { wanted };
        if system(self, wanted) != 0 {
            self.clocks.sys_input = wanted;
        }
        let hz = self.divided(clocks::CLK_SYS_DIV, system(self, self.clocks.sys_input));
        if hz != self.cycles.hz() {
            self.cycles.set(now, self.now, hz);
            self.frozen = now;
            self.deadlines_moved();
        }

        self.clocks.peri = self.generated(clocks::CLK_PERI_CTRL, None);
        self.clocks.usb = self.generated(clocks::CLK_USB_CTRL, Some(clocks::CLK_USB_DIV));
        let adc = self.generated(clocks::CLK_ADC_CTRL, Some(clocks::CLK_ADC_DIV));
        if adc != self.clocks.adc {
            self.clocks.adc = adc;
            self.adc_clock_changed();
        }
        let rtc = self.generated(clocks::CLK_RTC_CTRL, Some(clocks::CLK_RTC_DIV));
        if rtc != self.clocks.rtc {
            // The seconds so far went at the old rate.
            self.settle_rtc();
            self.clocks.rtc = rtc;
            self.rtc_clock_changed();
        }
        self.settle_tick();
        for output in 0..4 {
            let hz = self.generated(OUTPUT_CTRL[output], Some(OUTPUT_DIV[output]));
            if hz != self.clocks.outputs[output].0 {
                self.clocks.outputs[output] = (hz, now);
            }
        }
        self.clock_outputs_due();

        let c = &self.clocks;
        let resus = self.value(id::CLOCKS, clocks::CLK_SYS_RESUS_CTRL);
        let stopped = hz == 0 && resus >> 8 & 1 != 0 && c.reference != 0 && !c.resuscitated;
        let after = (resus as u64 & 0xFF) * SEC / c.reference.max(1);
        self.clocks.resus_at = if stopped { c.resus_at.min(now + after) } else { NEVER };
        let c = &self.clocks;
        let waits = [c.crystal_ready, c.lock[0], c.lock[1], c.resus_at];
        let next = waits.into_iter().filter(|&at| at != 0).min().unwrap_or(NEVER);
        self.arm(Source::Clocks, next);
    }

    /// Frequency of a clock output and the time its first period began.
    pub fn clock_output(&self, output: usize) -> (u64, Ps) {
        self.clocks.outputs[output]
    }

    fn settle_pll(&mut self, pll: usize, now: Ps) {
        let read = |offset| self.value(id::PLL_SYS + pll, offset);
        let (divider, feedback) = (read(pll_sys::CS) & 63, read(pll_sys::FBDIV_INT));
        let crystal = self.clocks.crystal_hz();
        if !self.pll_running(pll) || crystal == 0 {
            self.clocks.lock[pll] = NEVER;
            return;
        }
        if self.clocks.lock[pll] == NEVER || self.clocks.locked_with[pll] != (divider, feedback) {
            self.clocks.lock[pll] = now + LOCK_TIME;
            self.clocks.locked_with[pll] = (divider, feedback);
        }
        if self.clocks.lock[pll] > now || self.clocks.lock[pll] == 0 {
            return;
        }
        self.clocks.lock[pll] = 0;
        // Datasheet 2.18.2
        let input = crystal / divider.max(1) as u64;
        let oscillator = input * feedback as u64;
        if input < 5_000_000 || !(750_000_000..=1_600_000_000).contains(&oscillator) {
            self.note(Severity::Warning, "pll-range", pll as u32, || {
                format!(
                    "{} runs outside its limits: input {} kHz (at least 5000), oscillator {} MHz (750 to 1600)",
                    ["PLL_SYS", "PLL_USB"][pll],
                    input / 1000,
                    oscillator / 1_000_000
                )
            });
        }
    }

    pub fn clocks_due(&mut self) {
        let now = self.time();
        if self.clocks.crystal_ready <= now {
            self.clocks.crystal_ready = 0;
        }
        if self.clocks.resus_at <= now {
            self.resuscitate();
        }
        self.settle_clocks();
    }

    /// clk_sys has stopped: go on with clk_ref and tell the program.
    fn resuscitate(&mut self) {
        self.clocks.resuscitated = true;
        self.clocks.resus_at = NEVER;
        self.set_value(id::CLOCKS, clocks::INTR, 1);
        self.clock_interrupt();
    }

    fn clock_interrupt(&mut self) {
        let read = |offset| self.value(id::CLOCKS, offset);
        let status = read(clocks::INTR) & read(clocks::INTE) | read(clocks::INTF);
        self.set_value(id::CLOCKS, clocks::INTS, status);
        self.set_line(irq::CLOCKS_IRQ, status != 0);
    }

    pub fn read_clocks(&mut self, offset: u32) -> Option<u32> {
        Some(match offset {
            clocks::CLK_REF_SELECTED => 1 << self.clocks.ref_input,
            clocks::CLK_SYS_SELECTED => 1 << self.clocks.sys_input,
            // This generator has no divider, though the SDK looks for one.
            clocks::CLK_PERI_DIV => 0,
            clocks::CLK_SYS_RESUS_STATUS => self.clocks.resuscitated as u32,
            clocks::ENABLED0 => self.value(id::CLOCKS, clocks::WAKE_EN0),
            clocks::ENABLED1 => self.value(id::CLOCKS, clocks::WAKE_EN1),
            clocks::FC0_STATUS => self.measurement_status(),
            clocks::FC0_RESULT if self.time() >= self.clocks.measured_at => self.clocks.measured,
            _ => return None,
        })
    }

    pub fn write_clocks(&mut self, offset: u32, value: u32, old: u32) {
        match offset {
            clocks::CLK_REF_CTRL | clocks::CLK_SYS_CTRL if (old ^ value) & 0xE0 != 0 => {
                let (input, name) = match offset {
                    clocks::CLK_REF_CTRL => (self.clocks.ref_input, "clk_ref"),
                    _ => (self.clocks.sys_input, "clk_sys"),
                };
                if input == 1 {
                    self.note(Severity::Warning, "clock-glitch", offset, || {
                        format!("the auxiliary input of {name} was changed while in use: the clock can glitch")
                    });
                }
            }
            clocks::CLK_SYS_RESUS_CTRL => {
                if value >> 16 & 1 != 0 {
                    self.clocks.resuscitated = false;
                    self.set_value(id::CLOCKS, clocks::INTR, 0);
                }
                if value >> 12 & 1 != 0 {
                    self.resuscitate();
                }
                self.clock_interrupt();
            }
            clocks::INTE | clocks::INTF => self.clock_interrupt(),
            clocks::FC0_SRC => self.measure(value),
            // Which clocks run decides what counts while the processors sleep.
            clocks::WAKE_EN0 | clocks::WAKE_EN1 | clocks::SLEEP_EN0 | clocks::SLEEP_EN1 => self.attention = true,
            _ => {}
        }
        self.settle_clocks();
    }

    /// The frequency counter counts a clock for a number of clk_ref cycles, which the program
    /// chose for the frequency it believes clk_ref to have.
    fn measure(&mut self, source: u32) {
        let c = &self.clocks;
        let hz = match source {
            1 => c.pll[0],
            2 => c.pll[1],
            3 | 4 => self.ring_hz(),
            5 => c.crystal_hz(),
            8 => c.reference,
            9 => self.cycles.hz(),
            10 => c.peri,
            11 => c.usb,
            12 => c.adc,
            13 => c.rtc,
            _ => 0,
        };
        self.clocks.measured_at = NEVER;
        if source == 0 {
            return;
        }
        let interval = self.value(id::CLOCKS, clocks::FC0_INTERVAL);
        let believed = self.value(id::CLOCKS, clocks::FC0_REF_KHZ) as u128 * 1000;
        let real = self.clocks.reference as u128;
        // Datasheet 2.15.4: 0.98 us doubled by each step of the interval.
        let nominal = 980_000u128 << interval;
        let took = if real != 0 && believed != 0 {
            nominal * believed / real
        } else {
            nominal
        };
        // In 1/32 kHz, with a resolution of 2048 kHz halved by each step.
        let exact = hz as u128 * 32 * took / nominal / 1000;
        let step = ((2048 * 32) >> interval).max(1);
        self.clocks.measured = ((exact + step / 2) / step * step) as u32;
        self.clocks.measured_at = self.time() + took as Ps + US;
    }

    fn measurement_status(&self) -> u32 {
        const PASS: u32 = 1;
        const DONE: u32 = 1 << 4;
        const RUNNING: u32 = 1 << 8;
        const FAIL: u32 = 1 << 16;
        const SLOW: u32 = 1 << 20;
        const FAST: u32 = 1 << 24;
        const DIED: u32 = 1 << 28;
        let read = |offset| self.value(id::CLOCKS, offset);
        if read(clocks::FC0_SRC) == 0 {
            return 0;
        }
        if self.time() < self.clocks.measured_at {
            return RUNNING;
        }
        let khz = self.clocks.measured >> 5;
        let mut status = DONE;
        if khz < read(clocks::FC0_MIN_KHZ) {
            status |= SLOW;
        }
        if khz > read(clocks::FC0_MAX_KHZ) {
            status |= FAST;
        }
        status |= if status & (SLOW | FAST) != 0 { FAIL } else { PASS };
        status | if khz == 0 { DIED } else { 0 }
    }

    // The crystal oscillator

    fn start_crystal(&mut self) {
        let Some(hz) = self.clocks.crystal else {
            self.note(Severity::Error, "no-crystal", 0, || {
                "the crystal oscillator was started, but no crystal is fitted: it will never be stable".into()
            });
            return;
        };
        let startup = self.value(id::XOSC, xosc::STARTUP) as u64;
        let factor = if startup >> 20 & 1 != 0 { 4 } else { 1 };
        let cycles = ((startup & 0x3FFF) * 256 * factor).max(1);
        self.clocks.crystal_ready = self.time() + cycles * SEC / hz as u64;
    }

    pub fn read_xosc(&mut self, offset: u32) -> Option<u32> {
        let c = &self.clocks;
        Some(match offset {
            xosc::STATUS => {
                let stable = c.crystal_ready == 0 && !c.crystal_dormant;
                let bad = self.value(id::XOSC, offset) & BAD_WRITE;
                (stable as u32) << 31 | bad | (c.crystal_on as u32) << 12
            }
            xosc::DORMANT => WAKE,
            xosc::COUNT => count_down(c.countdown[0], c.crystal_hz(), self.time()),
            _ => return None,
        })
    }

    pub fn write_xosc(&mut self, offset: u32, value: u32) {
        match (offset, value) {
            (xosc::CTRL, _) => match value >> 12 {
                ENABLE if self.clocks.crystal_on => {}
                ENABLE => {
                    self.clocks.crystal_on = true;
                    self.start_crystal();
                }
                DISABLE => (self.clocks.crystal_on, self.clocks.crystal_ready) = (false, NEVER),
                _ => self.bad_write(id::XOSC, xosc::STATUS),
            },
            (xosc::DORMANT, DORMANT) => self.clocks.crystal_dormant = true,
            (xosc::DORMANT, WAKE) => self.clocks.crystal_dormant = false,
            (xosc::DORMANT, _) => self.bad_write(id::XOSC, xosc::STATUS),
            (xosc::COUNT, _) => self.clocks.countdown[0] = (self.time(), value & 0xFF),
            _ => {}
        }
        self.settle_clocks();
    }

    fn bad_write(&mut self, block: usize, status: u32) {
        self.set_value(block, status, BAD_WRITE);
    }

    // The ring oscillator

    pub fn read_rosc(&mut self, offset: u32) -> Option<u32> {
        let running = self.ring_hz() != 0;
        Some(match offset {
            rosc::STATUS => {
                let bad = self.value(id::ROSC, offset) & BAD_WRITE;
                let enabled = self.value(id::ROSC, rosc::CTRL) >> 12 != DISABLE;
                (running as u32) << 31 | bad | (running as u32) << 16 | (enabled as u32) << 12
            }
            rosc::DORMANT => WAKE,
            rosc::DIV => 0xAA0 + self.clocks.ring_divider % 32,
            rosc::RANDOMBIT => {
                // The same on every run, unlike the noise of a real ring.
                let mut x = self.clocks.random ^ self.time().wrapping_mul(0x9E37_79B9_7F4A_7C15);
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.clocks.random = x;
                (x >> 40) as u32 & 1
            }
            rosc::COUNT => count_down(self.clocks.countdown[1], self.ring_hz(), self.time()),
            _ => return None,
        })
    }

    pub fn write_rosc(&mut self, offset: u32, value: u32, old: u32) {
        match (offset, value) {
            (rosc::CTRL, _) => {
                let enable_ok = matches!(value >> 12, 0 | ENABLE | DISABLE);
                let range_ok = matches!(value & 0xFFF, 0xAA0 | 0xFA4..=0xFA7);
                if !enable_ok || !range_ok {
                    self.bad_write(id::ROSC, rosc::STATUS);
                }
            }
            (rosc::DIV, 0xAA0) => self.clocks.ring_divider = 32,
            (rosc::DIV, 0xAA1..=0xABF) => self.clocks.ring_divider = value - 0xAA0,
            (rosc::DIV, _) => {
                self.clocks.ring_divider = 31;
                self.bad_write(id::ROSC, rosc::STATUS);
            }
            (rosc::DORMANT, DORMANT) => self.clocks.ring_dormant = true,
            (rosc::DORMANT, WAKE) => self.clocks.ring_dormant = false,
            (rosc::DORMANT, _) => {
                self.set_value(id::ROSC, offset, old);
                self.bad_write(id::ROSC, rosc::STATUS);
            }
            (rosc::COUNT, _) => self.clocks.countdown[1] = (self.time(), value & 0xFF),
            _ => {}
        }
        self.settle_clocks();
    }

    pub fn reset_clocks(&mut self, ring: bool, crystal: bool, generators: bool) {
        let c = &mut self.clocks;
        if ring {
            (c.ring_dormant, c.ring_divider) = (false, 16);
        }
        if crystal {
            (c.crystal_on, c.crystal_dormant, c.crystal_ready) = (false, false, NEVER);
        }
        if generators {
            (c.ref_input, c.sys_input, c.resuscitated, c.measured_at) = (0, 0, false, NEVER);
            self.clock_interrupt();
        }
        self.settle_clocks();
    }

    /// An event on a pad ends the dormant mode of both oscillators.
    pub fn wake_oscillators(&mut self) {
        self.clocks.ring_dormant = false;
        if std::mem::take(&mut self.clocks.crystal_dormant) && self.clocks.crystal_on {
            self.start_crystal();
        }
        self.settle_clocks();
    }

    pub fn is_dormant(&self) -> bool {
        self.clocks.crystal_dormant || self.clocks.ring_dormant
    }

    // The PLLs

    pub fn read_pll(&mut self, block: usize, offset: u32) -> Option<u32> {
        let locked = self.clocks.lock[block - id::PLL_SYS] == 0;
        (offset == pll_sys::CS).then(|| self.value(block, offset) | (locked as u32) << 31)
    }
}
