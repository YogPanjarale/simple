//! Pins: port registers of both families, pin function routing (AFIO remap or
//! alternate function numbers), what each pad drives and what it sees.

use crate::base::{Drive, Pin, Pull, NO_PIN};
use crate::bus::{td, Bus};
use crate::data::{Dev, Sig, RX};
use crate::part::{Kind, Part};
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;
use std::collections::VecDeque;

pub const PORTS: usize = 9;
pub const PINS: usize = PORTS * 16;
/// The BOOT0 pad has no port; the board drives it under this number.
pub const BOOT0: Pin = 127;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Input,
    Output,
    Af,
    Analog,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Cfg {
    pub mode: Mode,
    pub od: bool,
    pub pull: Pull,
    pub af: u8,
}

#[derive(Clone, Copy, Default)]
struct Port {
    /// F1: CRL, CRH. F4: MODER, OTYPER, OSPEEDR, PUPDR, AFRL, AFRH.
    cr: [u32; 2],
    moder: u32,
    otyper: u32,
    ospeedr: u32,
    pupdr: u32,
    afr: [u32; 2],
    odr: u32,
    lckr: u32,
    /// Progress of the lock key sequence, and the pins it froze.
    lock_step: u8,
    locked: u32,
    /// What the pads see, and what the board last said about them.
    level: u16,
    ext: u16,
    ext_known: u16,
}

pub struct Gpio {
    f4: bool,
    port: [Port; PORTS],
    pub cfg: [Cfg; PINS],
    pad: [Drive; PINS],
    /// AFIO_MAPR / MAPR2 / EVCR on F1.
    pub mapr: u32,
    mapr2: u32,
    evcr: u32,
    /// EXTI line sources, AFIO or SYSCFG.
    exticr: [u32; 4],
    memrmp: u32,
    pmc: u32,
    /// Peripheral signals that reach a pin now.
    outs: Vec<(Sig, Pin)>,
    ins: Vec<(Sig, Pin)>,
    /// Pins some timer or serial input listens to.
    listen: u128,
    queue: VecDeque<(Ps, Pin, bool)>,
    pub boot0: bool,
}

impl Gpio {
    pub fn new(part: &'static Part) -> Gpio {
        Gpio {
            f4: part.f4(),
            port: [Port::default(); PORTS],
            cfg: [Cfg::default(); PINS],
            pad: [Drive::default(); PINS],
            mapr: 0,
            mapr2: 0,
            evcr: 0,
            exticr: [0; 4],
            memrmp: 0,
            pmc: 0,
            outs: vec![],
            ins: vec![],
            listen: 0,
            queue: VecDeque::new(),
            boot0: false,
        }
    }
    pub fn level(&self, pin: Pin) -> bool {
        (pin as usize) < PINS && self.port[pin as usize >> 4].level >> (pin & 15) & 1 != 0
    }
    /// What the board last said about a pin.
    pub fn outside(&self, pin: Pin) -> bool {
        self.port[pin as usize >> 4].ext >> (pin & 15) & 1 != 0
    }
    pub fn pad(&self, pin: Pin) -> Drive {
        self.pad[pin as usize]
    }
    /// Pin on which a peripheral output appears.
    pub fn out_pin(&self, dev: Dev, n: u8, f: u8) -> Pin {
        let s = Sig::new(dev, n, f);
        self.outs.iter().find(|o| o.0 == s).map_or(NO_PIN, |o| o.1)
    }
    pub fn out_pins(&self, dev: Dev, n: u8, f: u8) -> impl Iterator<Item = Pin> + '_ {
        let s = Sig::new(dev, n, f);
        self.outs.iter().filter(move |o| o.0 == s).map(|o| o.1)
    }
    /// Pin that feeds a peripheral input.
    pub fn in_pin(&self, dev: Dev, n: u8, f: u8) -> Pin {
        let s = Sig::new(dev, n, f);
        self.ins.iter().find(|o| o.0 == s).map_or(NO_PIN, |o| o.1)
    }
    /// Level at a peripheral input; `idle` when no pin is connected.
    pub fn in_level(&self, dev: Dev, n: u8, f: u8, idle: bool) -> bool {
        match self.in_pin(dev, n, f) {
            NO_PIN => idle,
            p => self.level(p),
        }
    }
    pub fn exti_port(&self, line: usize) -> usize {
        (self.exticr[line >> 2] >> (4 * (line & 3)) & 0xf) as usize
    }
}

impl Bus {
    fn port_base(&self, p: usize) -> u32 {
        const NAMES: [&str; PORTS] = [
            "GPIOA", "GPIOB", "GPIOC", "GPIOD", "GPIOE", "GPIOF", "GPIOG", "GPIOH", "GPIOI",
        ];
        self.d.base(NAMES[p]).unwrap_or(0)
    }

    pub fn gpio_reset(&mut self, p: usize) {
        let base = self.port_base(p);
        let r = |off: u32| self.d.regs.get(&(base + off)).map_or(0, |r| r.reset);
        let keep = self.gpio.port[p];
        self.gpio.port[p] = if self.gpio.f4 {
            Port {
                moder: r(f4::O_GPIO_MODER),
                otyper: r(f4::O_GPIO_OTYPER),
                ospeedr: r(f4::O_GPIO_OSPEEDR),
                pupdr: r(f4::O_GPIO_PUPDR),
                ext: keep.ext,
                ext_known: keep.ext_known,
                level: keep.level,
                ..Default::default()
            }
        } else {
            Port {
                cr: [r(f1::O_GPIO_CRL), r(f1::O_GPIO_CRH)],
                ext: keep.ext,
                ext_known: keep.ext_known,
                level: keep.level,
                ..Default::default()
            }
        };
        self.port_config(p, 0xffff);
    }
    pub fn afio_reset(&mut self) {
        self.gpio.mapr = 0;
        self.gpio.mapr2 = 0;
        self.gpio.evcr = 0;
        self.gpio.exticr = [0; 4];
        self.adc_remap(0);
        self.reroute();
    }
    pub fn syscfg_reset(&mut self) {
        self.gpio.exticr = [0; 4];
        self.gpio.memrmp = 0;
        self.gpio.pmc = 0;
    }

    pub fn gpio_read(&mut self, p: usize, off: u32) -> Option<u32> {
        let r = if self.gpio.f4 {
            let r = &self.gpio.port[p];
            match off {
                f4::O_GPIO_MODER => r.moder,
                f4::O_GPIO_OTYPER => r.otyper,
                f4::O_GPIO_OSPEEDR => r.ospeedr,
                f4::O_GPIO_PUPDR => r.pupdr,
                f4::O_GPIO_IDR => self.idr(p),
                f4::O_GPIO_ODR => r.odr,
                f4::O_GPIO_BSRR => 0,
                f4::O_GPIO_LCKR => r.lckr,
                0x20 => r.afr[0],
                0x24 => r.afr[1],
                _ => return None,
            }
        } else {
            let r = &self.gpio.port[p];
            match off {
                f1::O_GPIO_CRL => r.cr[0],
                f1::O_GPIO_CRH => r.cr[1],
                f1::O_GPIO_IDR => self.idr(p),
                f1::O_GPIO_ODR => r.odr,
                f1::O_GPIO_BSRR | f1::O_GPIO_BRR => 0,
                f1::O_GPIO_LCKR => r.lckr,
                _ => return None,
            }
        };
        Some(r)
    }

    fn idr(&self, p: usize) -> u32 {
        self.gpio.port[p].level as u32
    }

    pub fn gpio_write(&mut self, p: usize, off: u32, v: u32, lanes: u32) -> bool {
        let r = &mut self.gpio.port[p];
        if self.gpio.f4 {
            let mix = |old: u32| old & !lanes | v & lanes;
            // Two-bit fields of locked pins keep their value.
            let lock2 = |old: u32, new: u32, l: u32| {
                let m = (0..16).filter(|i| l >> i & 1 != 0).fold(0u32, |a, i| a | 3 << (2 * i));
                old & m | new & !m
            };
            let l = r.locked;
            let old = (r.moder, r.otyper, r.pupdr, r.afr);
            match off {
                f4::O_GPIO_BSRR => {
                    let v = v & lanes;
                    let o = r.odr & !(v >> 16) | v & 0xffff;
                    self.set_odr(p, o);
                    return true;
                }
                f4::O_GPIO_ODR => {
                    let o = mix(r.odr) & 0xffff;
                    self.set_odr(p, o);
                    return true;
                }
                f4::O_GPIO_IDR => return true,
                f4::O_GPIO_LCKR => {
                    let v = mix(r.lckr);
                    self.lock_key(p, v);
                    return true;
                }
                f4::O_GPIO_OSPEEDR => r.ospeedr = lock2(r.ospeedr, mix(r.ospeedr), l),
                f4::O_GPIO_MODER => r.moder = lock2(r.moder, mix(r.moder), l),
                f4::O_GPIO_OTYPER => r.otyper = (r.otyper & l | mix(r.otyper) & !l) & 0xffff,
                f4::O_GPIO_PUPDR => r.pupdr = lock2(r.pupdr, mix(r.pupdr), l),
                0x20 | 0x24 => {
                    let h = (off == 0x24) as usize;
                    let m = (0..8)
                        .filter(|i| l >> (8 * h + i) & 1 != 0)
                        .fold(0u32, |a, i| a | 15 << (4 * i));
                    r.afr[h] = r.afr[h] & m | mix(r.afr[h]) & !m;
                }
                _ => return false,
            }
            // Pins whose configuration this write touched.
            let two = |x: u32| (0..16).filter(|i| x >> (2 * i) & 3 != 0).fold(0u32, |a, i| a | 1 << i);
            let four = |x: u32| (0..8).filter(|i| x >> (4 * i) & 15 != 0).fold(0u32, |a, i| a | 1 << i);
            let ch = two(old.0 ^ r.moder)
                | (old.1 ^ r.otyper)
                | two(old.2 ^ r.pupdr)
                | four(old.3[0] ^ r.afr[0])
                | four(old.3[1] ^ r.afr[1]) << 8;
            if ch != 0 {
                self.port_config(p, ch);
            }
            return true;
        }
        match off {
            f1::O_GPIO_BSRR => {
                let o = r.odr & !(v >> 16) | v & 0xffff;
                self.set_odr(p, o);
            }
            f1::O_GPIO_BRR => {
                let o = r.odr & !(v & 0xffff);
                self.set_odr(p, o);
            }
            f1::O_GPIO_ODR => self.set_odr(p, v & 0xffff),
            f1::O_GPIO_IDR => {}
            f1::O_GPIO_LCKR => self.lock_key(p, v),
            f1::O_GPIO_CRL | f1::O_GPIO_CRH => {
                let h = (off == f1::O_GPIO_CRH) as usize;
                let m = (0..8)
                    .filter(|i| r.locked >> (8 * h + i) & 1 != 0)
                    .fold(0u32, |a, i| a | 15 << (4 * i));
                let x = r.cr[h] ^ (r.cr[h] & m | v & !m);
                r.cr[h] ^= x;
                let ch = (0..8).filter(|i| x >> (4 * i) & 15 != 0).fold(0u32, |a, i| a | 1 << i) << (8 * h);
                if ch != 0 {
                    self.port_config(p, ch);
                }
            }
            _ => return false,
        }
        true
    }

    /// Lock key: 1, 0, 1 in bit 16 with the same pin mask, then a read.
    fn lock_key(&mut self, p: usize, v: u32) {
        let r = &mut self.gpio.port[p];
        if r.locked != 0 {
            return;
        }
        let (key, pins) = (v >> 16 & 1, v & 0xffff);
        r.lock_step = match (r.lock_step, key) {
            (1, 0) if pins == r.lckr & 0xffff => 2,
            (2, 1) if pins == r.lckr & 0xffff => 3,
            (_, 1) => 1,
            _ => 0,
        };
        r.lckr = pins;
        if r.lock_step == 3 {
            r.locked = pins;
            r.lckr |= 1 << 16;
        }
    }

    fn set_odr(&mut self, p: usize, o: u32) {
        let r = &mut self.gpio.port[p];
        let mut ch = r.odr ^ o;
        r.odr = o;
        while ch != 0 {
            let i = ch.trailing_zeros() as usize;
            ch &= ch - 1;
            let pin = p * 16 + i;
            if self.gpio.cfg[pin].mode == Mode::Output {
                self.refresh_pad(pin as Pin);
            } else if !self.gpio.f4 && self.gpio.cfg[pin].mode == Mode::Input {
                // ODR picks the pull direction of an F1 input.
                self.port_config(p, 1 << i);
            }
        }
    }

    /// Debug pins that the JTAG/SWD port holds on an F1 (RM0008 9.3.5).
    fn debug_pin(&self, pin: usize) -> Option<Pull> {
        if self.gpio.f4 {
            return None;
        }
        let swj = self.gpio.mapr >> 24 & 7;
        match pin {
            13 if swj != 4 => Some(Pull::Up),
            14 if swj != 4 => Some(Pull::Down),
            15 if swj < 2 => Some(Pull::Up),
            19 if swj < 2 => Some(Pull::None),
            20 if swj == 0 => Some(Pull::Up),
            _ => None,
        }
    }

    /// Recompute the pins in `mask` of port `p` from its registers.
    fn port_config(&mut self, p: usize, mask: u32) {
        let r = self.gpio.port[p];
        let mut route = false;
        for i in (0..16).filter(|i| mask >> i & 1 != 0) {
            let pin = p * 16 + i;
            let c = if self.gpio.f4 {
                Cfg {
                    mode: [Mode::Input, Mode::Output, Mode::Af, Mode::Analog][(r.moder >> (2 * i) & 3) as usize],
                    od: r.otyper >> i & 1 != 0,
                    pull: [Pull::None, Pull::Up, Pull::Down, Pull::None][(r.pupdr >> (2 * i) & 3) as usize],
                    af: (r.afr[i >> 3] >> (4 * (i & 7)) & 15) as u8,
                }
            } else {
                let c = r.cr[i >> 3] >> (4 * (i & 7)) & 15;
                match (c & 3, c >> 2) {
                    (0, 0) => Cfg {
                        mode: Mode::Analog,
                        ..Default::default()
                    },
                    (0, 2) => Cfg {
                        pull: if r.odr >> i & 1 != 0 { Pull::Up } else { Pull::Down },
                        ..Default::default()
                    },
                    (0, _) => Cfg::default(),
                    (_, k) => Cfg {
                        mode: if k & 2 != 0 { Mode::Af } else { Mode::Output },
                        od: k & 1 != 0,
                        ..Default::default()
                    },
                }
            };
            let c = match self.debug_pin(pin) {
                Some(pull) => {
                    if c.mode == Mode::Output || c.mode == Mode::Af {
                        self.find(Severity::Warning, "debug-pin", pin as u32, "RM0008 9.3.5: JTAG/SWD alternate function remapping", |_| {
                            format!("P{}{} is configured as an output but still belongs to the JTAG/SWD port; AFIO_MAPR SWJ_CFG has to release it", (b'A' + p as u8) as char, i)
                        });
                    }
                    Cfg {
                        pull,
                        ..Default::default()
                    }
                }
                None => c,
            };
            let old = std::mem::replace(&mut self.gpio.cfg[pin], c);
            if old == c && self.gpio.pad[pin] != Drive::default() {
                continue;
            }
            // Input routing on F1 does not depend on the mode, except analog.
            route |=
                old.mode != c.mode && (!self.gpio.f4 || old.mode == Mode::Af || c.mode == Mode::Af) || old.af != c.af;
            self.refresh_pad(pin as Pin);
        }
        if route {
            self.reroute();
        }
    }

    /// Work out which peripheral signals are connected to which pins.
    pub fn reroute(&mut self) {
        let g = &mut self.gpio;
        let before = std::mem::take(&mut g.outs);
        g.ins.clear();
        g.listen = 0;
        for a in &self.d.afs {
            let c = g.cfg[a.pin as usize];
            let (o, i) = if g.f4 {
                let on = c.mode == Mode::Af && c.af as u32 == a.val;
                (on, on)
            } else {
                let on = if a.second { g.mapr2 } else { g.mapr } & a.mask == a.val;
                (on && c.mode == Mode::Af, on && c.mode != Mode::Analog)
            };
            if a.sig.dev == Dev::Other {
                continue;
            }
            if o {
                g.outs.push((a.sig, a.pin));
            }
            if i {
                g.ins.push((a.sig, a.pin));
                if matches!(a.sig.dev, Dev::Tim | Dev::Usart | Dev::Spi | Dev::I2c | Dev::Can) {
                    g.listen |= 1u128.checked_shl(a.pin as u32).unwrap_or(0);
                }
            }
        }
        if g.outs != before {
            let pins: Vec<Pin> = g
                .outs
                .iter()
                .chain(&before)
                .filter(|o| !(g.outs.contains(o) && before.contains(o)))
                .map(|o| o.1)
                .collect();
            for i in 0..self.tim.len() {
                self.tim_sync(i);
                self.tim_outputs(i);
                self.tim_rearm(i);
            }
            for p in pins {
                self.refresh_pad(p);
            }
        }
        for i in 0..self.usart.len() {
            self.usart_rx_pin(i);
        }
    }

    /// Whether a pin interrupt or a peripheral other than this one listens to a pin.
    pub fn pin_heard(&self, pin: Pin, dev: Dev, n: u8) -> bool {
        let (p, b) = (pin as usize >> 4, pin as usize & 15);
        let line = self.exti.watch >> b & 1 != 0 && self.gpio.exti_port(b) == p;
        line || pin == 0
            || self.gpio.ins.iter().any(|&(s, q)| {
                q == pin
                    && (s.dev != dev || s.n != n)
                    && match s.dev {
                        Dev::Tim => self.tim.iter().any(|t| t.n == s.n && t.listens()),
                        Dev::Spi => self.spi.iter().any(|spi| spi.n == s.n && spi.on()),
                        Dev::I2c => self.i2c.iter().any(|c| c.n == s.n && c.on()),
                        Dev::Usart => self.usart.iter().any(|u| u.n == s.n && u.enabled()),
                        Dev::Can => self.can.iter().any(|c| c.n == s.n && c.listens()),
                        _ => false,
                    }
            })
    }

    /// Level a peripheral puts on this pin. `None`: nothing drives it.
    pub fn sig_level(&mut self, pin: Pin) -> Option<bool> {
        for k in 0..self.gpio.outs.len() {
            let (s, p) = self.gpio.outs[k];
            if p != pin {
                continue;
            }
            let l = match s.dev {
                Dev::Tim => self.tim_level(s.n, s.f),
                Dev::Usart => self.usart_level(s.n, s.f),
                Dev::Spi | Dev::I2s => self.spi_level(s),
                Dev::I2c => self.i2c_level(s.n, s.f),
                Dev::Can => self.can_level(s.n, s.f),
                _ => None,
            };
            if l.is_some() {
                return l;
            }
        }
        None
    }

    /// Bring a pad's output stage in line with its configuration.
    pub fn refresh_pad(&mut self, pin: Pin) {
        let i = pin as usize;
        let c = self.gpio.cfg[i];
        let level = match c.mode {
            Mode::Output => Some(self.gpio.port[i >> 4].odr >> (i & 15) & 1 != 0),
            Mode::Af => self.sig_level(pin),
            _ => None,
        };
        let out = if c.od && level == Some(true) { None } else { level };
        let pad = Drive {
            out,
            pull: c.pull,
            // 8 mA with VOL below 0.4 V; PC13 to PC15 hang on the backup
            // domain's switch and are limited to 3 mA (DS5319 note to table 5).
            ma: if (45..48).contains(&i) { 3 } else { 8 },
            input: c.mode != Mode::Analog,
        };
        if pad != self.gpio.pad[i] {
            self.gpio.pad[i] = pad;
            self.emit(pin);
        }
        self.settle(pin);
    }

    /// The same for all pins that show this output of a peripheral.
    pub fn refresh_signal(&mut self, dev: Dev, n: u8, f: u8) {
        let signal = Sig::new(dev, n, f);
        for k in 0..self.gpio.outs.len() {
            if self.gpio.outs[k].0 == signal {
                self.refresh_pad(self.gpio.outs[k].1);
            }
        }
    }

    /// Level the pad sees, after its own driver, the board and the pull.
    fn settle(&mut self, pin: Pin) {
        let (p, b) = (pin as usize >> 4, pin & 15);
        let (r, pad) = (&self.gpio.port[p], self.gpio.pad[pin as usize]);
        let l = if !pad.input {
            false
        } else if let Some(o) = pad.out {
            o
        } else if r.ext_known >> b & 1 != 0 {
            r.ext >> b & 1 != 0
        } else {
            pad.pull == Pull::Up
        };
        self.set_level(pin, l);
    }

    fn set_level(&mut self, pin: Pin, high: bool) {
        let (p, b) = (pin as usize >> 4, pin & 15);
        let r = &mut self.gpio.port[p];
        if (r.level >> b & 1 != 0) == high {
            return;
        }
        r.level ^= 1 << b;
        if self.exti.watch >> b & 1 != 0 && self.gpio.exti_port(b as usize) == p {
            self.exti_edge(b as usize, high);
        }
        if pin == 0 {
            self.wakeup_pin(high);
        }
        if (self.gpio.listen.checked_shr(pin as u32).unwrap_or(0)) & 1 != 0 {
            for k in 0..self.gpio.ins.len() {
                let (s, q) = self.gpio.ins[k];
                if q == pin {
                    match s.dev {
                        Dev::Tim => self.tim_input(s.n, s.f, high),
                        Dev::Spi => self.spi_input(s.n, s.f, high),
                        Dev::I2c => self.i2c_input(s.n, s.f, high),
                        Dev::Can if s.f == RX => self.can_input(s.n, high),
                        Dev::Usart if s.f == crate::data::CTS => self.usart_cts_edge(s.n, high),
                        _ => {}
                    }
                }
            }
        }
    }

    // ---- the board's side --------------------------------------------------

    /// The board says what a pad sees from time `t` on.
    pub fn board_level(&mut self, t: Ps, pin: Pin, high: bool) {
        if pin == BOOT0 {
            self.gpio.boot0 = high;
            return;
        }
        if pin as usize >= PINS {
            return;
        }
        for k in 0..self.gpio.ins.len() {
            let (s, q) = self.gpio.ins[k];
            if q == pin && s.dev == Dev::Usart && s.f <= RX {
                self.usart_edge(s.n, s.f, t, high);
            }
        }
        self.later(t, pin, high);
    }

    fn later(&mut self, t: Ps, pin: Pin, high: bool) {
        if t <= self.ps() && self.gpio.queue.is_empty() {
            self.seen(pin, high);
            return;
        }
        let q = &mut self.gpio.queue;
        let at = q.iter().rposition(|e| e.0 <= t).map_or(0, |i| i + 1);
        q.insert(at, (t, pin, high));
        let head = q[0].0;
        self.arm_ps(td::INPUT, head);
    }

    pub fn input_due(&mut self, t: Ps) {
        while let Some(&(at, pin, high)) = self.gpio.queue.front() {
            if at > t {
                self.arm_ps(td::INPUT, at);
                break;
            }
            self.gpio.queue.pop_front();
            self.seen(pin, high);
        }
    }

    fn seen(&mut self, pin: Pin, high: bool) {
        let (p, b) = (pin as usize >> 4, pin & 15);
        let r = &mut self.gpio.port[p];
        r.ext_known |= 1 << b;
        r.ext = r.ext & !(1 << b) | (high as u16) << b;
        if self.gpio.pad[pin as usize].input {
            // The board resolved the net, including this pad's own driver.
            self.set_level(pin, high);
        }
    }

    // ---- AFIO, SYSCFG ------------------------------------------------------

    pub fn afio_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_AFIO_EVCR => self.gpio.evcr,
            // SWJ_CFG is write-only.
            O_AFIO_MAPR => self.gpio.mapr & !AFIO_MAPR_SWJ_CFG,
            0x08..=0x14 => self.gpio.exticr[(off as usize - 8) / 4],
            O_AFIO_MAPR2 => self.gpio.mapr2,
            _ => return None,
        })
    }
    pub fn afio_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_AFIO_EVCR => self.gpio.evcr = v & 0xff,
            O_AFIO_MAPR => {
                let known = self
                    .d
                    .regs
                    .get(&(self.d.base("AFIO").unwrap_or(0) + off))
                    .map_or(!0, |r| r.known);
                let old = std::mem::replace(&mut self.gpio.mapr, v & known);
                self.adc_remap(v);
                self.reroute();
                if (old ^ v) & AFIO_MAPR_SWJ_CFG != 0 {
                    self.port_config(0, 0xe000);
                    self.port_config(1, 0x0018);
                }
            }
            0x08..=0x14 => {
                self.gpio.exticr[(off as usize - 8) / 4] = v & 0xffff;
                self.exti_rewatch();
            }
            O_AFIO_MAPR2 => {
                self.gpio.mapr2 = v;
                self.reroute();
            }
            _ => return false,
        }
        true
    }
    pub fn syscfg_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_SYSCFG_MEMRMP => self.gpio.memrmp,
            O_SYSCFG_PMC => self.gpio.pmc,
            0x08..=0x14 => self.gpio.exticr[(off as usize - 8) / 4],
            // Compensation cell: ready as soon as it is enabled.
            O_SYSCFG_CMPCR => 0,
            _ => return None,
        })
    }
    pub fn syscfg_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_SYSCFG_MEMRMP => {
                self.gpio.memrmp = v & 3;
                self.ask(crate::bus::Ask::Remap([0, 1, 0, 3][(v & 3) as usize]));
            }
            O_SYSCFG_PMC => self.gpio.pmc = v,
            0x08..=0x14 => {
                self.gpio.exticr[(off as usize - 8) / 4] = v & 0xffff;
                self.exti_rewatch();
            }
            _ => return false,
        }
        true
    }
    /// Alias at address 0: 0 = flash, 1 = system memory, 3 = SRAM.
    pub fn map_zero(&mut self, mem: &mut crate::base::Mem, what: u32) {
        let (bank, len) = match what {
            1 => (self.banks.sys, self.part.sysmem.1),
            3 => (self.banks.sram, self.part.sram),
            _ => (self.banks.flash, self.part.flash),
        };
        mem.unmap(0);
        mem.map(0, bank, len.min(0x10_0000), what == 3);
    }
    pub fn gpio_present(&self, p: usize) -> bool {
        self.slots
            .iter()
            .any(|s| s.info.kind == Kind::Gpio && s.info.n as usize == p)
    }
}
