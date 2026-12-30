//! DMA (DMAC, DS 20): twelve channels with descriptors in RAM.

use crate::soc::{due, irq, Lanes, Soc};
use silicon::chip::Severity;

const CHANNELS: usize = 12;
/// Core cycles for one beat over both buses. The datasheet gives none; one for each access, one
/// for each change of direction. Own estimate.
const BEAT: u64 = 4;

const ERROR: u32 = 1;
const COMPLETE: u32 = 2;
const SUSPENDED: u32 = 4;

#[derive(Clone, Copy, Default)]
struct Channel {
    a: u32,
    b: u32,
    inten: u32,
    flags: u32,
    /// Triggers not yet served, and beats left of the one being served.
    pending: bool,
    burst: u32,
    active: bool,
    suspended: bool,
    /// The descriptor at work: control and count, source, destination, next.
    work: [u32; 4],
}

#[derive(Default)]
pub struct Dma {
    control: u32,
    priority: u32,
    base: u32,
    back: u32,
    shown: usize,
    channel: [Channel; CHANNELS],
}

impl Dma {
    fn on(&self) -> bool {
        self.control & 2 != 0
    }

    pub fn waits_for_timers(&self) -> bool {
        self.on()
            && self
                .channel
                .iter()
                .any(|c| c.a & 2 != 0 && (0x0d..0x27).contains(&(c.b >> 8 & 0x3f)))
    }
}

impl Soc {
    pub fn dma_read(&self, o: u32) -> u32 {
        let dma = &self.dma;
        let c = &dma.channel[dma.shown];
        let bits = |f: fn(&Channel) -> bool| (0..CHANNELS).fold(0, |v, i| v | (f(&dma.channel[i]) as u32) << i);
        match o {
            0x00 => dma.control,
            0x14 => dma.priority,
            0x20 => {
                // The lowest channel that asks for an interrupt.
                let asks = (0..CHANNELS).find(|i| dma.channel[*i].flags & dma.channel[*i].inten != 0);
                asks.map_or(0, |i| i as u32 | dma.channel[i].flags << 8)
            }
            0x24 => bits(|c| c.flags & c.inten != 0),
            0x28 => bits(|c| c.active),
            0x2c => bits(|c| c.pending),
            0x34 => dma.base,
            0x38 => dma.back,
            0x3c => (dma.shown as u32) << 24,
            0x40 => c.a,
            0x44 => c.b,
            0x4c => (c.inten * 0x101) | (c.flags << 16) | (c.active as u32) << 25 | (c.pending as u32) << 24,
            _ => 0,
        }
    }

    pub fn dma_write(&mut self, o: u32, w: Lanes) {
        let dma = &mut self.dma;
        let shown = dma.shown;
        let c = &mut dma.channel[shown];
        match o {
            0x00 => {
                let v = w.half(0, dma.control).unwrap_or(dma.control);
                if v & 1 != 0 {
                    *dma = Dma::default();
                } else {
                    dma.control = v & 0xf06;
                }
                if w.m >> 16 != 0 && w.v >> 16 != 0 {
                    self.unmodelled(0x4100_4800, "checksums");
                }
            }
            0x10 => {
                for i in (0..CHANNELS).filter(|i| w.v >> i & 1 != 0) {
                    dma.channel[i].pending |= dma.channel[i].a & 2 != 0;
                }
            }
            0x14 => dma.priority = w.over(dma.priority),
            0x20 => {
                let i = w.byte(0).map_or(0, |v| v as usize & 15);
                if let Some(c) = dma.channel.get_mut(i) {
                    c.flags &= !(w.byte(1).unwrap_or(0) & 7);
                }
            }
            0x34 => dma.base = w.over(dma.base) & !15,
            0x38 => dma.back = w.over(dma.back) & !15,
            0x3c => dma.shown = w.byte(3).map_or(shown, |v| (v as usize & 15).min(CHANNELS - 1)),
            0x40 => {
                if let Some(v) = w.byte(0) {
                    if v & 1 != 0 {
                        *c = Channel::default();
                    } else if v & 2 != 0 && c.a & 2 == 0 {
                        c.a = 2;
                        let at = self.dma.base + 16 * shown as u32;
                        self.dma_fetch(shown, at);
                    } else if v & 2 == 0 {
                        (c.a, c.active, c.pending, c.burst) = (0, false, false, 0);
                    }
                }
            }
            0x44 => {
                let v = w.over(c.b);
                c.b = v & 0x00ff_ffff;
                match v >> 24 & 3 {
                    1 => {
                        c.suspended = true;
                        c.flags |= SUSPENDED;
                    }
                    2 => c.suspended = false,
                    _ => {}
                }
            }
            0x4c => {
                c.inten &= !w.byte(0).unwrap_or(0);
                c.inten |= w.byte(1).unwrap_or(0) & 7;
                c.flags &= !w.byte(2).unwrap_or(0);
            }
            _ => {}
        }
        self.dma_irq();
        self.dma_poll();
        // Timers tell the DMA only while somebody listens.
        if o == 0x40 && self.dma.waits_for_timers() {
            for n in 0..crate::timer::TIMERS {
                self.timer_routed(crate::port::signal::TIMER[n]);
            }
        }
    }

    fn dma_irq(&mut self) {
        let on = self.dma.channel.iter().any(|c| c.flags & c.inten != 0);
        self.interrupt(irq::DMAC, on);
    }

    fn dma_fetch(&mut self, i: usize, at: u32) {
        let work = [0, 4, 8, 12].map(|o| self.mem.read(at + o, 4).ok());
        let c = &mut self.dma.channel[i];
        if let [Some(control), Some(from), Some(to), Some(next)] = work {
            if control & 1 != 0 {
                c.work = [control, from, to, next];
                (c.active, c.suspended) = (true, false);
                return;
            }
        }
        // An invalid descriptor: DS 20.6.2.5.
        c.active = false;
        c.flags |= ERROR | SUSPENDED;
        c.suspended = true;
        self.find(Severity::Warning, "dma-descriptor", i as u32, |_| {
            format!("DMA channel {i} reads a descriptor at {at:#010x} that is not valid (DS 20.6.2.5)")
        });
    }

    /// Whether the block behind a trigger asks now: DS table 20-2.
    fn dma_asks(&self, trigger: u32) -> bool {
        match trigger {
            1..=12 => self.serial_request((trigger as usize - 1) / 2, trigger.is_multiple_of(2)),
            0x27 => self.adc_ready(),
            0x28 => self.dac_empty(),
            _ => false,
        }
    }

    /// A timer triggers.
    pub fn dma_pulse(&mut self, trigger: u32) {
        if !self.dma.on() {
            return;
        }
        for c in &mut self.dma.channel {
            c.pending |= c.a & 2 != 0 && c.b >> 8 & 0x3f == trigger;
        }
        self.dma_poll();
    }

    pub fn dma_event(&mut self, i: usize) {
        let c = &mut self.dma.channel[i];
        if c.b & 8 != 0 {
            match c.b & 7 {
                1 | 2 => c.pending |= c.a & 2 != 0,
                4 => c.suspended = true,
                5 => c.suspended = false,
                _ => {}
            }
            self.dma_poll();
        }
    }

    fn dma_ready(&self) -> Option<usize> {
        let level = |i: usize| self.dma.channel[i].b >> 5 & 3;
        (0..CHANNELS)
            .filter(|i| {
                let c = &self.dma.channel[*i];
                let asks = c.pending || c.burst != 0 || self.dma_asks(c.b >> 8 & 0x3f);
                c.active && !c.suspended && c.a & 2 != 0 && asks
            })
            .max_by_key(|i| (level(*i), CHANNELS - i))
    }

    /// Something may have changed for the DMA.
    pub fn dma_poll(&mut self) {
        if self.dma.on() && !self.armed(due::DMA) && self.dma_ready().is_some() {
            let at = self.cycles.time(self.cycles.count(self.now) + BEAT);
            self.arm(due::DMA, at);
        }
    }

    /// One beat.
    pub fn dma_due(&mut self) {
        let Some(i) = self.dma_ready().filter(|_| self.dma.on()) else {
            return;
        };
        let c = &mut self.dma.channel[i];
        let control = c.work[0];
        let count = control >> 16;
        if c.burst == 0 {
            c.pending = false;
            // How much one trigger moves: a block, a beat, or everything.
            c.burst = match c.b >> 22 & 3 {
                0 => count.max(1),
                2 => 1,
                _ => !0,
            };
        }
        c.burst = if c.burst == !0 { !0 } else { c.burst - 1 };
        let size = 1u32 << (control >> 8 & 3).min(2);
        let step = 1u32 << (control >> 13 & 7);
        let (up_from, up_to) = (control & 0x400 != 0, control & 0x800 != 0);
        let (step_from, step_to) = if control & 0x1000 != 0 { (step, 1) } else { (1, step) };
        // The addresses in the descriptor are those after the last beat: DS 20.6.2.7.
        let back = |up: bool, step: u32| up as u32 * count * size * step;
        let from = c.work[1].wrapping_sub(back(up_from, step_from));
        let to = c.work[2].wrapping_sub(back(up_to, step_to));
        c.work[0] = control & 0xffff | count.wrapping_sub(1) << 16;
        let value = self.mem.read(from, size).ok().or_else(|| self.io_read(from, size));
        let done = value.is_some_and(|v| self.mem.write(to, size, v).is_ok() || self.io_write(to, size, v));
        if !done {
            let c = &mut self.dma.channel[i];
            c.flags |= ERROR;
            (c.active, c.a) = (false, 0);
            self.find(Severity::Error, "dma-bus-error", i as u32, |_| {
                format!("DMA channel {i} cannot copy from {from:#010x} to {to:#010x}")
            });
        } else if count <= 1 {
            self.dma_block(i);
        }
        self.dma_irq();
        self.dma_poll();
    }

    /// A block is complete.
    fn dma_block(&mut self, i: usize) {
        let c = &mut self.dma.channel[i];
        let (action, next) = (c.work[0] >> 3 & 3, c.work[3]);
        // The state goes back to RAM: DS 20.6.2.6.
        let work = c.work;
        let at = self.dma.back + 16 * i as u32;
        for (word, value) in work.into_iter().enumerate() {
            let _ = self
                .mem
                .write(at + 4 * word as u32, 4, value & if word == 0 { !1 } else { !0 });
        }
        let c = &mut self.dma.channel[i];
        if action & 1 != 0 || next == 0 {
            c.flags |= COMPLETE;
        }
        if action & 2 != 0 {
            c.suspended = true;
            c.flags |= SUSPENDED;
        }
        if c.burst != !0 {
            c.burst = 0;
        }
        let event = c.b & 0x10 != 0 && work[0] & 2 != 0;
        if next == 0 {
            (c.active, c.a, c.burst) = (false, 0, 0);
        } else {
            let suspended = c.suspended;
            self.dma_fetch(i, next);
            self.dma.channel[i].suspended |= suspended;
        }
        if event && i < 4 {
            self.event(30 + i as u32);
        }
    }
}
