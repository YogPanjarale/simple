//! Oscillators (SYSCTRL, DS 17) and generic clocks (GCLK, DS 15).

use crate::soc::{Lanes, Soc};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER, SEC};

const GENERATORS: usize = 9;
const CHANNELS: usize = 37;
/// Channels of the blocks: DS table 15-7.
pub mod channel {
    pub const DFLL: usize = 0;
    pub const DPLL: usize = 1;
    pub const WDT: usize = 3;
    pub const RTC: usize = 4;
    pub const USB: usize = 6;
    pub const SERCOM: usize = 20;
    pub const TIMER: [usize; 6] = [26, 26, 27, 27, 28, 28];
    pub const ADC: usize = 30;
}

const ENABLE: u32 = 2;
/// DFLLCTRL: closed loop, and the reference taken from the USB host.
const CLOSED: u32 = 4;
const USB_RECOVERY: u32 = 0x20;
/// The most the flash can do without wait states at 2.7 V and more: DS table 37-42.
const ZERO_WAIT_HZ: u64 = 24_000_000;

/// A frequency as a fraction: `hz / div`. All zero while the clock is off.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Rate {
    pub hz: u64,
    pub div: u64,
}

impl Rate {
    pub fn on(self) -> bool {
        self.hz != 0
    }
    pub fn slower(self, by: u64) -> Rate {
        Rate {
            hz: self.hz,
            div: self.div * by,
        }
    }
    pub fn hertz(self) -> u64 {
        self.hz.checked_div(self.div).unwrap_or(0)
    }
    /// How long `n` periods last.
    pub fn len(self, n: u64) -> Ps {
        if self.on() {
            (n as u128 * self.div as u128 * SEC as u128)
                .div_ceil(self.hz as u128)
                .min(NEVER as u128) as Ps
        } else {
            NEVER
        }
    }
    /// How many whole periods fit in `t`.
    pub fn ticks(self, t: Ps) -> u64 {
        if self.on() {
            (t as u128 * self.hz as u128 / (SEC as u128 * self.div as u128)) as u64
        } else {
            0
        }
    }
}

pub struct Clocks {
    /// Crystals the board fits: the main one and the one for the clock.
    pub crystal: [Option<u32>; 2],
    genctrl: [u32; GENERATORS],
    gendiv: [u32; GENERATORS],
    clkctrl: [u32; CHANNELS],
    /// The generator or channel each register shows.
    shown: [usize; 3],
    /// SYSCTRL by word.
    sys: [u32; 21],
    rates: [Rate; GENERATORS],
}

impl Default for Clocks {
    fn default() -> Clocks {
        Clocks {
            crystal: [None, Some(32_768)],
            genctrl: [0; GENERATORS],
            gendiv: [0; GENERATORS],
            clkctrl: [0; CHANNELS],
            shown: [0; 3],
            sys: [0; 21],
            rates: [Rate::default(); GENERATORS],
        }
    }
}

impl Clocks {
    pub fn channel(&self, channel: usize) -> Rate {
        let control = self.clkctrl[channel];
        if control & 0x4000 == 0 {
            return Rate::default();
        }
        self.rates
            .get((control >> 8 & 15) as usize)
            .copied()
            .unwrap_or_default()
    }

    /// The low-power oscillator, which never stops.
    fn osc32(&self, at: usize) -> Rate {
        Rate {
            hz: if self.sys[at] & ENABLE != 0 { 32_768 } else { 0 },
            div: 1,
        }
    }

    fn crystal32(&self) -> Rate {
        let on = self.sys[5] & ENABLE != 0;
        Rate {
            hz: self.crystal[1].filter(|_| on).unwrap_or(0) as u64,
            div: 1,
        }
    }

    fn crystal(&self) -> Rate {
        let on = self.sys[4] & ENABLE != 0;
        Rate {
            hz: self.crystal[0].filter(|_| on).unwrap_or(0) as u64,
            div: 1,
        }
    }

    fn dfll(&self) -> Rate {
        let control = self.sys[9];
        if control & ENABLE == 0 {
            return Rate::default();
        }
        let reference = self.channel(channel::DFLL);
        if control & (CLOSED | USB_RECOVERY) == CLOSED && reference.on() {
            return Rate {
                hz: reference.hz * (self.sys[11] as u64 & 0xffff).max(1),
                div: reference.div,
            };
        }
        // Open loop, or with the USB frames as the reference.
        Rate { hz: 48_000_000, div: 1 }
    }

    /// The fractional PLL: DS 17.6.8.4.
    fn dpll(&self) -> Rate {
        if self.sys[17] & ENABLE == 0 {
            return Rate::default();
        }
        let b = self.sys[19];
        let reference = match b >> 4 & 3 {
            0 => self.crystal32(),
            1 => self.crystal().slower(2 * ((b >> 16 & 0x7ff) as u64 + 1)),
            _ => self.channel(channel::DPLL),
        };
        let ratio = self.sys[18];
        let times = 16 * ((ratio & 0xfff) as u64 + 1) + (ratio >> 16 & 15) as u64;
        Rate {
            hz: reference.hz * times,
            div: reference.div * 16,
        }
    }

    /// Works out the generators. A generator can feed the reference of an oscillator that feeds
    /// another, so this goes round until nothing changes.
    fn update(&mut self) {
        for _ in 0..4 {
            let mut rates = self.rates;
            for i in 0..GENERATORS {
                rates[i] = self.generator(i, rates[1]);
            }
            if rates == self.rates {
                break;
            }
            self.rates = rates;
        }
    }

    fn generator(&self, i: usize, first: Rate) -> Rate {
        let control = self.genctrl[i];
        if control & 1 << 16 == 0 {
            return Rate::default();
        }
        let source = match control >> 8 & 31 {
            0 => self.crystal(),
            2 if i != 1 => first,
            3 => Rate { hz: 32_768, div: 1 },
            4 => self.osc32(6),
            5 => self.crystal32(),
            6 if self.sys[8] & ENABLE != 0 => Rate {
                hz: 8_000_000 >> (self.sys[8] >> 8 & 3),
                div: 1,
            },
            7 => self.dfll(),
            8 => self.dpll(),
            _ => Rate::default(),
        };
        // DS table 15-8: how many bits of the divider each generator has.
        let bits = [8, 16, 5, 8, 8, 8, 8, 8, 8][i];
        let field = (self.gendiv[i] >> 8) as u64 & ((1 << bits) - 1);
        source.slower(if control & 1 << 20 != 0 {
            1 << (field + 1).min(bits + 1)
        } else {
            field.max(1)
        })
    }
}

impl Soc {
    pub fn clocks_reset(&mut self, power: bool) {
        let clocks = &mut self.clocks;
        if power {
            *clocks = Clocks {
                crystal: clocks.crystal,
                ..Clocks::default()
            };
        }
        // Channels with a write lock outlive every reset but that of the power: DS 15.6.3.5.
        for (i, control) in clocks.clkctrl.iter_mut().enumerate() {
            if *control & 0x8000 == 0 {
                *control = i as u32;
            }
        }
        clocks.genctrl = std::array::from_fn(|i| i as u32);
        clocks.gendiv = clocks.genctrl;
        // The 8 MHz oscillator divided by 8 feeds generator 0: DS 15.8.4 and 17.8.8.
        clocks.genctrl[0] |= 1 << 16 | 6 << 8;
        clocks.sys = [0; 21];
        for (word, value) in [
            (4, 0x80),
            (5, 0x80),
            (6, 0x003f_0080),
            (7, 0x1f),
            (8, 0x8707_0382),
            (9, 0x80),
            (17, 0x80),
        ] {
            clocks.sys[word] = value;
        }
        self.clocks_changed();
    }

    /// Follows a change: the core's clock, and whatever counts on a generic clock.
    pub fn clocks_changed(&mut self) {
        let before: Vec<Rate> = (0..CHANNELS).map(|i| self.clocks.channel(i)).collect();
        self.clocks.update();
        let main = self.clocks.rates[0];
        if main.on() {
            let hz = main.hertz() >> (self.selects & 7);
            self.cycles.retune(self.now, hz);
            self.end = true;
            self.flash_speed();
        } else {
            self.find(Severity::Error, "no-main-clock", 0, |_| {
                "generic clock generator 0 runs from an oscillator that is off or not fitted; a real chip stops here, this one keeps its old clock (DS 15.6.2.6)".into()
            });
        }
        for (i, before) in before.into_iter().enumerate() {
            if self.clocks.channel(i) != before {
                self.channel_changed(i);
            }
        }
    }

    fn channel_changed(&mut self, i: usize) {
        match i {
            channel::RTC => self.rtc_arm(),
            channel::WDT => self.watchdog_arm(),
            channel::USB => self.usb_attach(),
            26..=28 => {
                for timer in (0..6).filter(|t| channel::TIMER[*t] == i) {
                    self.timer_clock(timer);
                }
            }
            _ => {}
        }
    }

    /// The flash needs a wait state above 24 MHz.
    pub fn flash_speed(&mut self) {
        let hz = self.cycles.hz();
        if hz > ZERO_WAIT_HZ * (self.nvm.waits() as u64 + 1) {
            self.find(Severity::Error, "flash-wait-states", 0, |soc| {
                format!(
                    "the core runs at {} MHz with {} wait states of the flash; above 24 MHz it needs NVMCTRL.CTRLB.RWS = 1 (DS table 37-42)",
                    hz / 1_000_000,
                    soc.nvm.waits()
                )
            });
        }
    }

    pub fn sysctrl_read(&self, o: u32) -> u32 {
        let clocks = &self.clocks;
        match o {
            // Ready bits: DS 17.8.4. An oscillator is ready as soon as it is on.
            0x00 | 0x04 | 0x34 => self.bod_read(o),
            // The brown-out detector has its flags and status beside the ready bits.
            0x08 | 0x0c => {
                let sys = &clocks.sys;
                let dfll = sys[9] & ENABLE != 0;
                let locked = dfll && sys[9] & CLOSED != 0;
                self.bod_read(o)
                    | clocks.crystal().on() as u32
                    | (clocks.crystal32().on() as u32) << 1
                    | (clocks.osc32(6).on() as u32) << 2
                    | ((sys[8] & ENABLE != 0) as u32 * 8)
                    | 1 << 4
                    | ((locked as u32) * 0xc0)
                    | (clocks.dpll().on() as u32) << 15
            }
            // DPLL: locked and ready.
            0x50 => (clocks.dpll().on() as u32) * 0xf,
            _ => clocks.sys.get(o as usize / 4).copied().unwrap_or(0),
        }
    }

    pub fn sysctrl_write(&mut self, o: u32, w: Lanes) {
        if o <= 0x0c || o == 0x34 {
            // Interrupts of the oscillators are not modelled; status cannot be written.
            if o == 0x04 && w.v & !crate::bod::BITS != 0 {
                self.unmodelled(0x4000_0804, "interrupts of the oscillators");
            }
            return self.bod_write(o, w);
        }
        let Some(word) = self.clocks.sys.get_mut(o as usize / 4) else {
            return;
        };
        *word = w.over(*word);
        self.clocks_changed();
        let missing = match o {
            0x10 => self.clocks.sys[4] & ENABLE != 0 && self.clocks.crystal[0].is_none(),
            0x14 => self.clocks.sys[5] & ENABLE != 0 && self.clocks.crystal[1].is_none(),
            _ => false,
        };
        if missing {
            self.find(Severity::Error, "crystal-missing", o, |_| {
                format!(
                    "SYSCTRL.{} is switched on, but the board has no such crystal; the ready bit never comes",
                    if o == 0x10 { "XOSC" } else { "XOSC32K" }
                )
            });
        }
    }

    pub fn gclk_read(&self, o: u32) -> u32 {
        let clocks = &self.clocks;
        let [channel, generator, divider] = clocks.shown;
        match o {
            0x00 => clocks.clkctrl[channel] << 16,
            0x04 => clocks.genctrl[generator],
            0x08 => clocks.gendiv[divider],
            _ => 0,
        }
    }

    pub fn gclk_write(&mut self, o: u32, w: Lanes) {
        let clocks = &mut self.clocks;
        match o {
            0x00 => {
                if w.byte(0).is_some_and(|v| v & 1 != 0) {
                    self.clocks_reset(false);
                    return;
                }
                // A byte chooses which channel the register shows.
                if let Some(i) = w.byte(2).map(|v| v as usize & 0x3f).filter(|i| *i < CHANNELS) {
                    clocks.shown[0] = i;
                    if w.m >> 24 != 0 && clocks.clkctrl[i] & 0x8000 == 0 {
                        clocks.clkctrl[i] = w.v >> 16;
                    }
                }
            }
            0x04 | 0x08 => {
                let which = o as usize / 4;
                if let Some(i) = w.byte(0).map(|v| v as usize & 15).filter(|i| *i < GENERATORS) {
                    clocks.shown[which] = i;
                    if w.m != 0xff {
                        let register = if o == 4 {
                            &mut clocks.genctrl
                        } else {
                            &mut clocks.gendiv
                        };
                        register[i] = w.v;
                    }
                }
            }
            _ => return,
        }
        self.clocks_changed();
    }
}
