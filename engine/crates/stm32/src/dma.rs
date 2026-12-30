//! DMA: the seven-channel controller of the F1 and the eight-stream controller
//! of the F4, with circular and double-buffer mode, packing FIFO and
//! memory-to-memory transfers.
//!
//! One transfer is one deadline. Requests of timers and the DAC are events and
//! are used up by the transfer; those of serial ports and converters are flags
//! that their data register clears.

use crate::base::Mem;
use crate::bus::{cd, fld, Bus};
use crate::data::Data;
use crate::part::Part;
use crate::regs::*;
use silicon::chip::Severity;

#[derive(Clone, Copy, Default)]
struct Stream {
    cr: u32,
    /// Items left, and the count a circular transfer starts over with.
    left: u32,
    total: u32,
    par: u32,
    mar: [u32; 2],
    fcr: u32,
    pptr: u32,
    mptr: u32,
    /// Bytes on their way through the F4's FIFO.
    fifo: u64,
    held: u32,
    /// Request lines this stream listens to.
    req: u128,
    irq: Option<usize>,
}

pub struct Dma {
    pub n: u8,
    f4: bool,
    /// F1: ISR. F4: LISR and HISR.
    isr: [u32; 2],
    st: [Stream; 8],
    lanes: usize,
    /// The controller moves one item at a time.
    free_at: u64,
    /// Streams that run without a request.
    soft: u32,
    on: u32,
    /// Requests that are events rather than levels.
    edge: u128,
}

/// Position of an F4 stream's flags in LISR/HISR.
fn shift(s: usize) -> u32 {
    [0, 6, 16, 22][s & 3]
}

const F1_TC: u32 = 2;
const F1_HT: u32 = 4;
const F1_TE: u32 = 8;
const FE: u32 = 1;
const DME: u32 = 4;
const TE: u32 = 8;
const HT: u32 = 16;
const TC: u32 = 32;

impl Dma {
    pub fn new(n: u8, part: &'static Part) -> Dma {
        let d: &Data = part.data();
        let f4 = part.f4();
        let mut st = [Stream::default(); 8];
        let lanes = if f4 {
            8
        } else if n == 1 {
            7
        } else {
            5
        };
        for (s, x) in st.iter_mut().enumerate().take(lanes) {
            x.irq = d
                .irq(&if f4 {
                    format!("DMA{n}_Stream{s}")
                } else {
                    format!("DMA{n}_Channel{}", s + 1)
                })
                .or(if !f4 && n == 2 && s >= 3 {
                    d.irq("DMA2_Channel4_5")
                } else {
                    None
                });
            x.fcr = 0x21;
        }
        let edge = d
            .reqs
            .iter()
            .enumerate()
            .filter(|(_, r)| r.starts_with("TIM") || r.starts_with("DAC"))
            .fold(0, |a, (i, _)| a | 1u128 << i);
        Dma {
            n,
            f4,
            isr: [0; 2],
            st,
            lanes,
            free_at: 0,
            soft: 0,
            on: 0,
            edge,
        }
    }
    fn requests(&self, d: &Data, s: usize) -> u128 {
        let sel = if self.f4 { self.st[s].cr >> 25 & 7 } else { 0 };
        let pos = if self.f4 { s } else { s + 1 };
        d.dma
            .iter()
            .filter(|r| r.ctl == self.n && r.stream as usize == pos && r.sel as u32 == sel)
            .fold(0, |a, r| a | 1u128 << r.req)
    }
    fn flags(&self, s: usize) -> u32 {
        if self.f4 {
            self.isr[s >> 2] >> shift(s) & 0x3d
        } else {
            self.isr[0] >> (4 * s) & 0xe
        }
    }
    fn raise(&mut self, s: usize, f: u32) {
        if self.f4 {
            self.isr[s >> 2] |= f << shift(s);
        } else {
            // GIF is the OR of the others until cleared.
            self.isr[0] |= (f | 1) << (4 * s);
        }
    }
    fn tc(&self) -> (u32, u32, u32) {
        if self.f4 {
            (TC, HT, TE)
        } else {
            (F1_TC, F1_HT, F1_TE)
        }
    }
}

impl Stream {
    fn circ(&self, f4: bool) -> bool {
        if f4 {
            self.cr & (DMA_SxCR_CIRC | DMA_SxCR_DBM) != 0
        } else {
            self.cr & DMA_CCR_CIRC != 0
        }
    }
}

impl Bus {
    pub fn dma_reset(&mut self, i: usize) {
        self.dma[i] = Dma::new(self.dma[i].n, self.part);
        self.disarm(cd::DMA + i);
        for s in 0..self.dma[i].lanes {
            self.dma_irq(i, s);
        }
        self.dma_listen();
    }

    fn dma_irq(&mut self, i: usize, s: usize) {
        let d = &self.dma[i];
        let (f, cr) = (d.flags(s), d.st[s].cr);
        let on = if d.f4 {
            // TCIE 4, HTIE 3, TEIE 2, DMEIE 1; FEIE is in FCR.
            f & TC != 0 && cr & 16 != 0
                || f & HT != 0 && cr & 8 != 0
                || f & TE != 0 && cr & 4 != 0
                || f & DME != 0 && cr & 2 != 0
                || f & FE != 0 && d.st[s].fcr & 0x80 != 0
        } else {
            f & cr & 0xe != 0
        };
        if let Some(n) = d.st[s].irq {
            self.set_irq_from(n, s as u32, on);
        }
    }

    fn dma_listen(&mut self) {
        self.dma_mask = 0;
        for d in &mut self.dma {
            (d.soft, d.on) = (0, 0);
            for s in 0..d.lanes {
                let x = &d.st[s];
                if x.cr & 1 == 0 || x.left == 0 {
                    continue;
                }
                d.on |= 1 << s;
                let m2m = if d.f4 {
                    x.cr & DMA_SxCR_DIR == DMA_SxCR_DIR_1
                } else {
                    x.cr & DMA_CCR_MEM2MEM != 0
                };
                if m2m {
                    d.soft |= 1 << s;
                } else {
                    self.dma_mask |= x.req;
                }
            }
        }
    }

    /// Serve requests that wait and whose controller is free.
    #[inline]
    pub fn dma_poll(&mut self, mem: &mut Mem) {
        if self.dreq & self.dma_mask != 0 || self.dma.iter().any(|d| d.soft != 0) {
            for i in 0..self.dma.len() {
                self.dma_due(mem, i);
            }
        }
    }

    pub fn dma_due(&mut self, mem: &mut Mem, i: usize) {
        loop {
            let d = &self.dma[i];
            // Highest priority level first, then the lowest number.
            let pick = (0..d.lanes)
                .filter(|s| d.on >> s & 1 != 0 && (d.soft >> s & 1 != 0 || d.st[*s].req & self.dreq != 0))
                .max_by_key(|s| (d.st[*s].cr >> if d.f4 { 16 } else { 12 } & 3, 8 - s));
            let Some(s) = pick else { return };
            if self.now < d.free_at {
                let at = d.free_at;
                self.arm(cd::DMA + i, at);
                return;
            }
            let cost = self.dma_item(mem, i, s);
            self.dma[i].free_at = self.now + cost;
        }
    }

    fn dma_cost(&self, addr: u32) -> u64 {
        // AN2548 and AN4031: two cycles for SRAM and AHB, a bridge crossing
        // for APB.
        match addr {
            0x4000_0000..=0x4000_ffff => 2 + 2 * self.rcc.pdiv[0] as u64,
            0x4001_0000..=0x4001_7fff => 2 + 2 * self.rcc.pdiv[1] as u64,
            _ => 2,
        }
    }

    /// Whether the controller's port reaches an address at all.
    fn dma_reach(&mut self, i: usize, s: usize, addr: u32, periph: bool) -> bool {
        if !self.part.f4() {
            return true;
        }
        let n = self.dma[i].n;
        let why = if self.part.ccm != 0 && addr >> 16 == 0x1000 {
            "core-coupled memory is not connected to the DMA controllers"
        } else if periph && n == 1 && !(0x4000_0000..0x4001_0000).contains(&addr) {
            "the peripheral port of DMA1 only reaches APB1"
        } else {
            return true;
        };
        self.find(
            Severity::Error,
            "dma-unreachable",
            (n as u32) << 8 | s as u32,
            "RM0090 2.1 and 10.3.1: bus matrix",
            |_| format!("DMA{n} stream {s} is set to {addr:#010x}, but {why}; the transfer stops with an error"),
        );
        false
    }

    fn dma_load(&mut self, mem: &mut Mem, i: usize, s: usize, addr: u32, size: u32, periph: bool) -> Option<u32> {
        let addr = addr & !(size - 1);
        if !self.dma_reach(i, s, addr, periph) {
            return None;
        }
        let v = match mem.read(addr, size) {
            Some(v) => v,
            None => self.io_read(addr, size)?,
        };
        Some(v)
    }
    #[allow(clippy::too_many_arguments)]
    fn dma_store(&mut self, mem: &mut Mem, i: usize, s: usize, addr: u32, size: u32, v: u32, periph: bool) -> bool {
        let addr = addr & !(size - 1);
        if !self.dma_reach(i, s, addr, periph) {
            return false;
        }
        match mem.write(addr, size, v) {
            Some(()) => true,
            None => match mem.resolve(addr) {
                Some((b, off, _)) => self.flash_program(mem, b, off, addr, size, v),
                None => self.io_write(addr, size, v),
            },
        }
    }

    /// Move one peripheral item of stream `s`. Returns the cycles it takes.
    fn dma_item(&mut self, mem: &mut Mem, i: usize, s: usize) -> u64 {
        let (f4, n) = (self.dma[i].f4, self.dma[i].n);
        let x = self.dma[i].st[s];
        let (psize, msize, pinc, minc, to_periph, m2m) = if f4 {
            let p = 1 << fld(x.cr, DMA_SxCR_PSIZE).min(2);
            // Direct mode ignores MSIZE.
            let direct = x.fcr & 4 == 0;
            let m = if direct {
                p
            } else {
                1 << fld(x.cr, DMA_SxCR_MSIZE).min(2)
            };
            let dir = fld(x.cr, DMA_SxCR_DIR);
            let step = if x.cr & DMA_SxCR_PINC == 0 {
                0
            } else if x.cr & DMA_SxCR_PINCOS != 0 {
                4
            } else {
                p
            };
            (
                p,
                m,
                step,
                if x.cr & DMA_SxCR_MINC != 0 { m } else { 0 },
                dir == 1,
                dir == 2,
            )
        } else {
            let p = 1 << fld(x.cr, DMA_CCR_PSIZE).min(2);
            let m = 1 << fld(x.cr, DMA_CCR_MSIZE).min(2);
            (
                p,
                m,
                if x.cr & DMA_CCR_PINC != 0 { p } else { 0 },
                if x.cr & DMA_CCR_MINC != 0 { m } else { 0 },
                x.cr & DMA_CCR_DIR != 0,
                x.cr & DMA_CCR_MEM2MEM != 0,
            )
        };
        let mask = |z: u32| if z == 4 { !0u32 } else { (1 << (8 * z)) - 1 };
        let (mut fifo, mut held, mut mptr) = (x.fifo, x.held, x.mptr);
        let mut ok = true;
        // The event is used up; during a timer's burst it stands until the
        // last register has been served.
        let taken = x.req & self.dreq & self.dma[i].edge;
        self.dreq &= !taken;
        if to_periph {
            while held < psize {
                let Some(v) = self.dma_load(mem, i, s, mptr, msize, false) else {
                    ok = false;
                    break;
                };
                fifo |= (v as u64) << (8 * held);
                // Without a FIFO the F1 pads or cuts the item.
                held += if f4 { msize } else { psize.max(msize) };
                mptr = mptr.wrapping_add(minc);
            }
            if ok {
                let v = fifo as u32 & mask(psize);
                ok = self.dma_store(mem, i, s, x.pptr, psize, v, true);
                fifo = if f4 { fifo >> (8 * psize) } else { 0 };
                held = if f4 { held - psize } else { 0 };
            }
        } else if let Some(v) = self.dma_load(mem, i, s, x.pptr, psize, !m2m || !f4) {
            fifo |= (v as u64) << (8 * held);
            held += if f4 { psize } else { psize.max(msize) };
            let last = x.left == 1;
            while held >= msize || last && held > 0 {
                ok &= self.dma_store(mem, i, s, mptr, msize, fifo as u32 & mask(msize), false);
                fifo = if f4 { fifo >> (8 * msize) } else { 0 };
                held = if f4 { held.saturating_sub(msize) } else { 0 };
                mptr = mptr.wrapping_add(minc);
            }
        } else {
            ok = false;
        }
        if taken != 0 && self.tim_bursting(x.pptr) {
            self.dreq |= taken;
        }
        let cost = 1 + self.dma_cost(x.pptr) + self.dma_cost(x.mptr);
        let d = &mut self.dma[i];
        let (tc, ht, te) = d.tc();
        let x = &mut d.st[s];
        (x.fifo, x.held, x.mptr) = (fifo, held, mptr);
        x.pptr = x.pptr.wrapping_add(pinc);
        if !ok {
            x.cr &= !1;
            d.raise(s, te);
            self.dma_irq(i, s);
            self.dma_listen();
            let (p, m) = (self.dma[i].st[s].pptr, mptr);
            self.find(
                Severity::Error,
                "dma-error",
                (n as u32) << 8 | s as u32,
                "RM0008 13.3.4 / RM0090 10.3.18: transfer error",
                |_| {
                    format!(
                        "DMA{n} {} {} got a bus error (peripheral {p:#010x}, memory {m:#010x})",
                        if f4 { "stream" } else { "channel" },
                        if f4 { s } else { s + 1 }
                    )
                },
            );
            return cost;
        }
        x.left -= 1;
        let (left, total) = (x.left, x.total);
        if left == 0 {
            if x.circ(f4) {
                x.left = total;
                x.pptr = x.par;
                if f4 && x.cr & DMA_SxCR_DBM != 0 {
                    x.cr ^= DMA_SxCR_CT;
                }
                x.mptr = x.mar[(f4 && x.cr & DMA_SxCR_DBM != 0 && x.cr & DMA_SxCR_CT != 0) as usize];
            } else if f4 {
                x.cr &= !1;
            }
            d.raise(s, tc);
            let (req, circ) = (d.st[s].req, d.st[s].circ(f4));
            self.dma_irq(i, s);
            if !circ && !to_periph {
                self.adc_eot(req);
            }
            if self.dma[i].st[s].left == 0 || self.dma[i].st[s].cr & 1 == 0 {
                self.dma_listen();
            }
        } else {
            if left == 1 && !to_periph {
                let req = d.st[s].req;
                self.i2c_eot(req);
            }
            if left == total / 2 {
                self.dma[i].raise(s, ht);
                self.dma_irq(i, s);
            }
        }
        cost
    }

    // ---- registers -----------------------------------------------------------

    pub fn dma_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let d = &self.dma[i];
        if d.f4 {
            return Some(match off {
                0x00 | 0x04 => d.isr[(off >> 2) as usize],
                0x08 | 0x0c => 0,
                0x10..=0xcf => {
                    let x = &d.st[(off as usize - 0x10) / 0x18];
                    match (off - 0x10) % 0x18 {
                        0x00 => x.cr,
                        0x04 => x.left,
                        0x08 => x.par,
                        0x0c => x.mar[0],
                        0x10 => x.mar[1],
                        // FIFO status: levels in quarters, 4 = empty.
                        _ => x.fcr & 0x87 | if x.held == 0 { 4 } else { 0 } << 3,
                    }
                }
                _ => return None,
            });
        }
        Some(match off {
            0x00 => d.isr[0],
            0x04 => 0,
            0x08..=0x93 => {
                let x = &d.st[(off as usize - 8) / 20];
                match (off - 8) % 20 {
                    0x00 => x.cr,
                    0x04 => x.left,
                    0x08 => x.par,
                    0x0c => x.mar[0],
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    pub fn dma_write(&mut self, i: usize, off: u32, v: u32, _lanes: u32) -> bool {
        let f4 = self.dma[i].f4;
        let (s, r) = if f4 {
            match off {
                0x00 | 0x04 => return true,
                0x08 | 0x0c => {
                    let h = (off as usize - 8) / 4;
                    self.dma[i].isr[h] &= !v;
                    for s in 4 * h..4 * h + 4 {
                        self.dma_irq(i, s);
                    }
                    return true;
                }
                0x10..=0xcf => ((off as usize - 0x10) / 0x18, (off - 0x10) % 0x18),
                _ => return false,
            }
        } else {
            match off {
                0x00 => return true,
                0x04 => {
                    let mut m = v;
                    for s in 0..7 {
                        // CGIF clears all four.
                        if v >> (4 * s) & 1 != 0 {
                            m |= 0xf << (4 * s);
                        }
                    }
                    let isr = &mut self.dma[i].isr[0];
                    *isr &= !m;
                    for s in 0..7 {
                        if *isr >> (4 * s) & 0xe == 0 {
                            *isr &= !(1 << (4 * s));
                        }
                    }
                    for s in 0..7 {
                        self.dma_irq(i, s);
                    }
                    return true;
                }
                0x08..=0x93 => ((off as usize - 8) / 20, (off - 8) % 20),
                _ => return false,
            }
        };
        let n = self.dma[i].n;
        let on = self.dma[i].st[s].cr & 1 != 0;
        let locked = |b: &mut Bus, what: &str| {
            b.find(
                Severity::Warning,
                "dma-busy-write",
                (n as u32) << 8 | s as u32,
                "RM0008 13.4 / RM0090 10.5: must not be written while the stream is enabled",
                |_| {
                    format!(
                        "DMA{n} {} {} {what} was written while it is enabled; the write is ignored",
                        if f4 { "stream" } else { "channel" },
                        if f4 { s } else { s + 1 }
                    )
                },
            );
        };
        let x = &mut self.dma[i].st[s];
        match r {
            0x00 if f4 => {
                let old = x.cr;
                if on && v & 1 != 0 {
                    // Only the interrupt enables may change on the fly.
                    x.cr = old & !0x1e | v & 0x1e;
                } else {
                    x.cr = v & 0x0fef_ffff;
                }
                if !on && v & 1 != 0 {
                    let t = x.cr & DMA_SxCR_DBM != 0 && x.cr & DMA_SxCR_CT != 0;
                    (x.pptr, x.mptr, x.fifo, x.held) = (x.par, x.mar[t as usize], 0, 0);
                    if x.left == 0 {
                        // Nothing to do: the stream switches itself off.
                        x.cr &= !1;
                    }
                    let fl = self.dma[i].flags(s);
                    if fl & (TC | TE) != 0 {
                        // The manual asks for clear flags; the stream runs.
                        self.find(
                            Severity::Note,
                            "dma-stale-flags",
                            (n as u32) << 8 | s as u32,
                            "RM0090 10.3.17 step 1: clear the event flags before enabling",
                            |_| format!("DMA{n} stream {s} was enabled with flags of its last transfer still set"),
                        );
                    }
                } else if on && v & 1 == 0 {
                    // Switching off mid-way reports the end of the transfer.
                    if x.left != 0 {
                        self.dma[i].raise(s, TC);
                    }
                }
                self.dma[i].st[s].req = self.dma[i].requests(self.d, s);
            }
            0x00 => {
                x.cr = v & 0x7fff;
                if !on && v & 1 != 0 {
                    (x.pptr, x.mptr, x.fifo, x.held) = (x.par, x.mar[0], 0, 0);
                }
                self.dma[i].st[s].req = self.dma[i].requests(self.d, s);
            }
            0x04 if on => locked(self, "count"),
            0x04 => (x.left, x.total) = (v & 0xffff, v & 0xffff),
            0x08 if on => locked(self, "peripheral address"),
            0x08 => x.par = v,
            // In double-buffer mode the idle buffer's address may change.
            0x0c | 0x10 if on && !(f4 && x.cr & DMA_SxCR_DBM != 0 && (x.cr & DMA_SxCR_CT != 0) == (r == 0x0c)) => {
                locked(self, "memory address")
            }
            0x0c => x.mar[0] = v,
            0x10 if f4 => x.mar[1] = v,
            0x14 if f4 => x.fcr = v & 0x87,
            _ => return false,
        }
        self.dma_irq(i, s);
        self.dma_listen();
        true
    }
}
