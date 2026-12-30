//! USB OTG FS core in device mode (F4): shared receive FIFO with its status
//! queue, one transmit FIFO per IN endpoint, transfer size counters.

use crate::bus::Bus;
use crate::data::Data;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::usb_host::{Rx, Tx};
use std::collections::VecDeque;

const EPS: usize = 4;
const EPENA: u32 = 1 << 31;
const EPDIS: u32 = 1 << 30;
const SNAK: u32 = 1 << 27;
const CNAK: u32 = 1 << 26;
const STALL: u32 = 1 << 21;
const NAKSTS: u32 = 1 << 17;
const ACTIVE: u32 = 1 << 15;

const XFRC: u32 = 1;
const EPDISD: u32 = 2;
const STUP: u32 = 8;
const TXFE: u32 = 0x80;

#[derive(Clone, Copy, Default)]
struct Ep {
    ctl: u32,
    int: u32,
    siz: u32,
}
impl Ep {
    fn packets(&self) -> u32 {
        self.siz >> 19 & 0x3ff
    }
    fn bytes(&self) -> u32 {
        self.siz & 0x7_ffff
    }
    fn set(&mut self, packets: u32, bytes: u32) {
        self.siz = self.siz & 0xe000_0000 | packets << 19 | bytes;
    }
}

#[derive(Default)]
pub struct Otg {
    present: bool,
    irq: Option<usize>,
    gotgctl: u32,
    gahbcfg: u32,
    gusbcfg: u32,
    /// Latched bits of GINTSTS.
    gint: u32,
    gintmsk: u32,
    grxfsiz: u32,
    /// DIEPTXF0 to 3.
    txf: [u32; EPS],
    gccfg: u32,
    hptxfsiz: u32,
    dcfg: u32,
    dctl: u32,
    diepmsk: u32,
    doepmsk: u32,
    daintmsk: u32,
    empmsk: u32,
    pcgc: u32,
    vbus: [u32; 2],
    inp: [Ep; EPS],
    out: [Ep; EPS],
    /// Status words and data words waiting in the receive FIFO.
    rx: VecDeque<(u32, VecDeque<u32>)>,
    /// Data of the entry popped last.
    head: VecDeque<u32>,
    tx: [VecDeque<u8>; EPS],
    in_reset: bool,
    /// The address before SET_ADDRESS, until its status stage is over. RM0090,
    /// "Endpoint initialization on SetAddress command", has the program write
    /// DCFG first and send the status packet after that.
    before: Option<u32>,
}

impl Otg {
    pub fn new(d: &Data) -> Otg {
        Otg {
            present: d.irq("OTG_FS").is_some(),
            irq: d.irq("OTG_FS"),
            gotgctl: 0x0001_0000,
            gusbcfg: 0x0000_1440,
            gint: 0x0400_0020 & !0x20,
            grxfsiz: 0x200,
            txf: [0x0200_0200, 0x0200_0400, 0x0200_0600, 0x0200_0800],
            hptxfsiz: 0x0200_0600,
            dcfg: 0x0220_0000,
            // Connected after reset: ST's STM32F405.svd, and ST's driver clears
            // SDIS only on the F446 and F469 (usb_core.c, USB_OTG_CoreInit).
            dctl: 0,
            vbus: [0x17d7, 0x05b8],
            inp: std::array::from_fn(|i| Ep {
                ctl: if i == 0 { ACTIVE } else { 0 },
                int: TXFE,
                siz: 0,
            }),
            out: std::array::from_fn(|i| Ep {
                ctl: if i == 0 { ACTIVE } else { 0 },
                ..Ep::default()
            }),
            ..Otg::default()
        }
    }
    fn mps(&self, n: usize) -> u32 {
        if n == 0 {
            [64, 32, 16, 8][(self.inp[0].ctl & 3) as usize]
        } else {
            self.inp[n].ctl & 0x7ff
        }
    }
    /// Free words in a transmit FIFO.
    fn space(&self, n: usize) -> u32 {
        (self.txf[n] >> 16).saturating_sub(self.tx[n].len().div_ceil(4) as u32)
    }
    fn in_int(&self, n: usize) -> u32 {
        // TXFE is a level: completely or half empty, by TXFELVL.
        let depth = self.txf[n] >> 16;
        let need = if self.gahbcfg & USB_OTG_GAHBCFG_TXFELVL != 0 {
            depth
        } else {
            depth / 2
        };
        self.inp[n].int & !TXFE | if self.space(n) >= need { TXFE } else { 0 }
    }
    fn daint(&self) -> u32 {
        let mut v = 0;
        for n in 0..EPS {
            let m = self.diepmsk & !TXFE | if self.empmsk >> n & 1 != 0 { TXFE } else { 0 };
            v |= ((self.in_int(n) & m != 0) as u32) << n | ((self.out[n].int & self.doepmsk != 0) as u32) << (16 + n);
        }
        v
    }
    fn gintsts(&self) -> u32 {
        let d = self.daint() & self.daintmsk;
        self.gint
            | if self.rx.is_empty() { 0 } else { USB_OTG_GINTSTS_RXFLVL }
            | if d & 0xffff != 0 { USB_OTG_GINTSTS_IEPINT } else { 0 }
            | if d >> 16 != 0 { USB_OTG_GINTSTS_OEPINT } else { 0 }
            | if self.dctl >> 2 & 1 != 0 {
                USB_OTG_GINTSTS_GINAKEFF
            } else {
                0
            }
            | if self.dctl >> 3 & 1 != 0 {
                USB_OTG_GINTSTS_BOUTNAKEFF
            } else {
                0
            }
    }
    fn push(&mut self, sts: u32, ep: usize, d: &[u8], pid: bool) {
        let w = d
            .chunks(4)
            .map(|c| c.iter().rev().fold(0, |a, b| a << 8 | *b as u32))
            .collect();
        self.rx
            .push_back((ep as u32 | (d.len() as u32) << 4 | (pid as u32) << 16 | sts << 17, w));
    }
    fn rx_used(&self) -> usize {
        self.rx.iter().map(|e| 1 + e.1.len()).sum::<usize>() + self.head.len()
    }
}

impl Bus {
    pub fn otg_reset_block(&mut self) {
        if self.otg.present {
            self.otg = Otg::new(self.d);
            self.otg_flags();
            self.usb_attach();
        }
    }
    fn otg_on(&self) -> bool {
        self.rcc.enr[1] & RCC_AHB2ENR_OTGFSEN != 0 && self.rcc.rstr[1] & RCC_AHB2RSTR_OTGFSRST == 0
    }
    fn otg_flags(&mut self) {
        let o = &self.otg;
        let on = o.gahbcfg & 1 != 0 && o.gintsts() & o.gintmsk != 0;
        if let Some(v) = o.irq {
            self.set_irq(v, on);
        }
    }
    pub fn otg_pulled_up(&self) -> bool {
        self.otg.present
            && self.otg_on()
            && self.otg.dctl & USB_OTG_DCTL_SDIS == 0
            && self.otg.gccfg & USB_OTG_GCCFG_PWRDWN != 0
    }
    pub fn otg_wants_sof(&self) -> bool {
        self.otg.gintmsk & USB_OTG_GINTMSK_SOFM != 0
    }
    pub fn otg_sof(&mut self) {
        self.otg.gint |= USB_OTG_GINTSTS_SOF;
        self.otg_flags();
    }
    pub fn otg_bus_reset(&mut self, start: bool) {
        let o = &mut self.otg;
        if start {
            o.in_reset = true;
            o.dcfg &= !USB_OTG_DCFG_DAD;
            o.before = None;
            o.gint |= USB_OTG_GINTSTS_USBRST;
            if self.rcc.clk48 != 48_000_000 {
                let hz = self.rcc.clk48;
                self.find(
                    Severity::Error,
                    "usb-clock",
                    0,
                    "RM0090 7.2.3: the USB OTG FS needs 48 MHz",
                    |_| format!("the USB peripheral is clocked at {:.3} MHz", hz as f64 / 1e6),
                );
            }
        } else {
            o.in_reset = false;
            o.gint |= USB_OTG_GINTSTS_ENUMDNE;
        }
        self.otg_flags();
    }

    pub fn otg_xact(&mut self, address: u8, tx: Tx) -> Rx {
        let addr = address as u32;
        let o = &mut self.otg;
        let new = (o.dcfg & USB_OTG_DCFG_DAD) >> 4 == addr;
        if !new && o.before != Some(addr) || o.pcgc & 1 != 0 {
            return Rx::Silent;
        }
        if new {
            o.before = None;
        }
        let room = (o.grxfsiz as usize).saturating_sub(o.rx_used());
        let r = match tx {
            Tx::Setup(d) => {
                if room < 4 {
                    return Rx::Silent;
                }
                // STUPCNT counts back-to-back SETUP packets.
                let left = o.out[0].siz >> 29 & 3;
                o.out[0].siz = o.out[0].siz & !(3 << 29) | left.saturating_sub(1) << 29;
                o.push(6, 0, &d, false);
                o.push(4, 0, &[], false);
                o.out[0].ctl = o.out[0].ctl & !STALL | NAKSTS;
                o.inp[0].ctl = o.inp[0].ctl & !STALL | NAKSTS;
                Rx::Ack
            }
            Tx::Out(ep, d, pid) => {
                let n = ep as usize;
                if n >= EPS || o.out[n].ctl & ACTIVE == 0 {
                    return Rx::Silent;
                }
                let e = &mut o.out[n];
                if e.ctl & STALL != 0 {
                    return Rx::Stall;
                }
                let words = d.len().div_ceil(4) + 2;
                if e.ctl & EPENA == 0 || e.ctl & NAKSTS != 0 || e.packets() == 0 || o.dctl >> 3 & 1 != 0 || room < words
                {
                    return Rx::Nak;
                }
                let e = &mut o.out[n];
                let left = e.packets() - 1;
                let bytes = e.bytes().saturating_sub(d.len() as u32);
                e.set(left, bytes);
                let mps = if n == 0 {
                    [64, 32, 16, 8][(e.ctl & 3) as usize]
                } else {
                    e.ctl & 0x7ff
                };
                let done = left == 0 || (d.len() as u32) < mps;
                if done {
                    e.ctl = e.ctl & !EPENA | NAKSTS;
                }
                o.push(2, n, &d, pid);
                if done {
                    o.push(3, n, &[], pid);
                }
                Rx::Ack
            }
            Tx::In(ep) => {
                let n = ep as usize;
                if n >= EPS || o.inp[n].ctl & ACTIVE == 0 {
                    return Rx::Silent;
                }
                let e = o.inp[n];
                if e.ctl & STALL != 0 {
                    return Rx::Stall;
                }
                if e.ctl & EPENA == 0 || e.ctl & NAKSTS != 0 || e.packets() == 0 {
                    return Rx::Nak;
                }
                // XFRSIZ counts what software has not put into the FIFO yet.
                let mps = o.mps(n) as usize;
                let have = o.tx[n].len();
                if have < mps && e.bytes() > 0 {
                    return Rx::Nak;
                }
                let d: Vec<u8> = o.tx[n].drain(..have.min(mps)).collect();
                let e = &mut o.inp[n];
                let left = e.packets() - 1;
                let bytes = e.bytes();
                e.set(left, bytes);
                e.ctl ^= 1 << 16;
                if left == 0 {
                    e.ctl &= !EPENA;
                    e.int |= XFRC;
                }
                if n == 0 {
                    o.before = None;
                }
                Rx::Data(d, None)
            }
        };
        self.otg_flags();
        r
    }

    pub fn otg_read(&mut self, off: u32) -> Option<u32> {
        if !self.otg_on() {
            self.otg_gated(off, false);
            return Some(0);
        }
        let frame = (self.ps() / silicon::time::MS) as u32 & 0x3fff;
        let o = &mut self.otg;
        Some(match off {
            0x000 => o.gotgctl | 0x000c_0000,
            0x004 => 0,
            0x008 => o.gahbcfg,
            0x00c => o.gusbcfg,
            // AHB idle; resets and flushes are over at once.
            0x010 => 0x8000_0000,
            0x014 => o.gintsts(),
            0x018 => o.gintmsk,
            0x01c => o.rx.front().map_or(0, |e| e.0),
            0x020 => {
                let Some((s, d)) = o.rx.pop_front() else { return Some(0) };
                o.head.extend(d);
                let n = (s & 15) as usize;
                match s >> 17 & 15 {
                    3 => o.out[n].int |= XFRC,
                    4 => o.out[n].int |= STUP,
                    _ => {}
                }
                self.otg_flags();
                self.usb_kick();
                s
            }
            0x024 => o.grxfsiz,
            0x028 => o.txf[0],
            0x02c => 0x0008_0200,
            0x038 => o.gccfg,
            0x03c => 0x1200,
            0x100 => o.hptxfsiz,
            0x104..=0x10c => o.txf[(off as usize - 0x100) / 4],
            0x800 => o.dcfg,
            0x804 => o.dctl,
            // Full speed, frame number.
            0x808 => frame << 8 | 6,
            0x810 => o.diepmsk,
            0x814 => o.doepmsk,
            0x818 => o.daint(),
            0x81c => o.daintmsk,
            0x828 | 0x82c => o.vbus[(off as usize - 0x828) / 4],
            0x834 => o.empmsk,
            0x900..=0x97f => {
                let n = (off as usize - 0x900) / 0x20;
                match off & 0x1f {
                    0x00 => o.inp[n].ctl,
                    0x08 => o.in_int(n),
                    0x10 => o.inp[n].siz,
                    0x18 => o.space(n),
                    _ => return self.otg_unknown(off, None),
                }
            }
            0xb00..=0xb7f => {
                let n = (off as usize - 0xb00) / 0x20;
                match off & 0x1f {
                    0x00 => o.out[n].ctl,
                    0x08 => o.out[n].int,
                    0x10 => o.out[n].siz,
                    _ => return self.otg_unknown(off, None),
                }
            }
            0xe00 => o.pcgc,
            // Any FIFO window reads the shared receive FIFO.
            0x1000..=0x4fff => o.head.pop_front().unwrap_or(0),
            _ => return self.otg_unknown(off, None),
        })
    }
    fn otg_unknown(&mut self, off: u32, w: Option<u32>) -> Option<u32> {
        // Host mode registers and channels.
        self.unmodelled(0x5000_0000 + off, w);
        Some(0)
    }
    fn otg_gated(&mut self, off: u32, write: bool) {
        self.find(
            if write { Severity::Error } else { Severity::Warning },
            if write { "clock-gated-write" } else { "clock-gated-read" },
            0x5000_0000,
            "RM0090 7.3.11: RCC_AHB2ENR OTGFSEN",
            |b| {
                format!(
                    "{} was accessed while the clock of the USB OTG FS is off",
                    b.reg_name(0x5000_0000 + off)
                )
            },
        );
    }

    pub fn otg_write(&mut self, off: u32, v: u32) {
        if !self.otg_on() {
            return self.otg_gated(off, true);
        }
        let o = &mut self.otg;
        match off {
            0x000 => o.gotgctl = v & 0xfff0_ffff | o.gotgctl & 0x000f_0000,
            0x004 => {}
            0x008 => o.gahbcfg = v & 0x181,
            0x00c => o.gusbcfg = v & 0xe000_3f7f | 0x40,
            0x010 => {
                if v & USB_OTG_GRSTCTL_CSRST != 0 {
                    let keep = (o.gccfg, o.gusbcfg);
                    self.otg = Otg::new(self.d);
                    (self.otg.gccfg, self.otg.gusbcfg) = keep;
                }
                let o = &mut self.otg;
                if v & USB_OTG_GRSTCTL_RXFFLSH != 0 {
                    o.rx.clear();
                    o.head.clear();
                }
                if v & USB_OTG_GRSTCTL_TXFFLSH != 0 {
                    let n = v >> 6 & 31;
                    for (i, t) in o.tx.iter_mut().enumerate() {
                        if n == 16 || n == i as u32 {
                            t.clear();
                        }
                    }
                }
            }
            0x014 => o.gint &= !(v & 0xf030_fc08),
            0x018 => {
                o.gintmsk = v;
                self.usb_host_arm();
            }
            0x01c | 0x020 | 0x02c => {}
            0x024 => o.grxfsiz = v & 0xffff,
            0x028 => o.txf[0] = v,
            0x038 => {
                o.gccfg = v;
                self.usb_attach();
            }
            0x03c => {}
            0x100 => o.hptxfsiz = v,
            0x104..=0x10c => o.txf[(off as usize - 0x100) / 4] = v,
            0x800 => {
                let was = o.dcfg & USB_OTG_DCFG_DAD;
                if v & USB_OTG_DCFG_DAD != was {
                    o.before = Some(was >> 4);
                }
                o.dcfg = v;
                self.usb_kick();
            }
            0x804 => {
                let mut c = o.dctl & 0xc | v & 0x803;
                for (set, clr, bit) in [(7, 8, 4), (9, 10, 8)] {
                    if v >> set & 1 != 0 {
                        c |= bit;
                    }
                    if v >> clr & 1 != 0 {
                        c &= !bit;
                    }
                }
                o.dctl = c;
                self.usb_attach();
                self.usb_kick();
            }
            0x808 | 0x818 => {}
            0x810 => o.diepmsk = v,
            0x814 => o.doepmsk = v,
            0x81c => o.daintmsk = v,
            0x828 | 0x82c => o.vbus[(off as usize - 0x828) / 4] = v,
            0x834 => o.empmsk = v,
            0x900..=0x97f | 0xb00..=0xb7f => {
                let dir_in = off < 0xb00;
                let n = (off as usize & 0x7f) / 0x20;
                let e = if dir_in { &mut o.inp[n] } else { &mut o.out[n] };
                match off & 0x1f {
                    0x00 => {
                        let keep = e.ctl & (EPENA | NAKSTS | 1 << 16) | if n == 0 { ACTIVE } else { 0 };
                        let mut c = v & 0x03ec_87ff & !(NAKSTS | 1 << 16) | keep;
                        if v & SNAK != 0 {
                            c |= NAKSTS;
                        }
                        if v & CNAK != 0 {
                            c &= !NAKSTS;
                        }
                        if v & 1 << 28 != 0 {
                            c &= !(1 << 16);
                        }
                        if v & 1 << 29 != 0 {
                            c |= 1 << 16;
                        }
                        if v & EPENA != 0 {
                            c |= EPENA;
                        }
                        if v & EPDIS != 0 && c & EPENA != 0 {
                            c &= !EPENA;
                            e.int |= EPDISD;
                        }
                        e.ctl = c;
                        self.usb_kick();
                    }
                    0x08 => e.int &= !(v & 0x3f7f),
                    0x10 => e.siz = v & 0x7fff_ffff,
                    0x18 => {}
                    _ => {
                        self.otg_unknown(off, Some(v));
                    }
                }
            }
            0xe00 => o.pcgc = v & 0x13,
            0x1000..=0x4fff => {
                let n = (off as usize >> 12) - 1;
                let take = o.inp[n].bytes().min(4);
                if o.space(n) == 0 {
                    self.find(
                        Severity::Error,
                        "usb-fifo-overflow",
                        n as u32,
                        "RM0090 34.13: transmit FIFO",
                        |_| {
                            format!(
                                "more data was written to the transmit FIFO of USB endpoint {n} than fits; it is lost"
                            )
                        },
                    );
                    return;
                }
                o.tx[n].extend(&v.to_le_bytes()[..take as usize]);
                let (p, b) = (o.inp[n].packets(), o.inp[n].bytes());
                o.inp[n].set(p, b - take);
                self.usb_kick();
            }
            _ => {
                self.otg_unknown(off, Some(v));
            }
        }
        self.otg_flags();
    }
}
