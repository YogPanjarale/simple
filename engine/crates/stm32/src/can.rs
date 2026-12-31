//! bxCAN of the F1 and F4: initialisation and sleep, three transmit mailboxes, two receive
//! FIFOs of three, the filter banks (14 on the F103, 28 shared by the two controllers of the
//! F405/F407), interrupts and error counters. The bus itself is followed bit by bit on the
//! CAN_TX and CAN_RX pins by `silicon::can::Controller`. RM0008 chapter 24, RM0090 chapter 32.
//!
//! Not modelled: time-triggered mode (TTCM, with its time stamps and TGT), the debug freeze,
//! and the wait for the end of a frame before initialisation or sleep is entered. The bit time
//! is not followed to a new bus clock while the bus rests.

use crate::bus::{fld, td, Bus};
use crate::data::{Data, Dev, RX, TX};
use crate::part::{Kind, Part};
use silicon::can::{Controller, Event, Fault, Frame, Mode, Timing};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER};
use std::collections::VecDeque;

// MCR
const INRQ: u32 = 1 << 0;
const SLEEP: u32 = 1 << 1;
const TXFP: u32 = 1 << 2;
const RFLM: u32 = 1 << 3;
const NART: u32 = 1 << 4;
const AWUM: u32 = 1 << 5;
const ABOM: u32 = 1 << 6;
const TTCM: u32 = 1 << 7;
const RESET: u32 = 1 << 15;
// MSR
const INAK: u32 = 1 << 0;
const SLAK: u32 = 1 << 1;
const ERRI: u32 = 1 << 2;
const WKUI: u32 = 1 << 3;
const SLAKI: u32 = 1 << 4;
// TSR, for mailbox 0; the others are eight bits further up each.
const RQCP: u32 = 1 << 0;
const TXOK: u32 = 1 << 1;
const ALST: u32 = 1 << 2;
const TERR: u32 = 1 << 3;
const ABRQ: u32 = 1 << 7;
// IER
const TMEIE: u32 = 1 << 0;
const EWGIE: u32 = 1 << 8;
const EPVIE: u32 = 1 << 9;
const BOFIE: u32 = 1 << 10;
const LECIE: u32 = 1 << 11;
const ERRIE: u32 = 1 << 15;
const WKUIE: u32 = 1 << 16;
const SLKIE: u32 = 1 << 17;
// BTR
const LBKM: u32 = 1 << 30;
const SILM: u32 = 1 << 31;
const FINIT: u32 = 1 << 0;

#[derive(Clone, Copy, Default)]
struct Mailbox {
    tir: u32,
    tdtr: u32,
    data: [u32; 2],
    /// Order of the request, for TXFP.
    order: u64,
}

pub struct Can {
    pub n: u8,
    f4: bool,
    irq: [Option<usize>; 4],
    mcr: u32,
    msr: u32,
    /// The result bits of the mailboxes, and which of them are empty.
    tsr: u32,
    empty: u8,
    ier: u32,
    btr: u32,
    /// Last error code.
    lec: u32,
    /// The transmit error counter at the time it left the bus.
    off_count: u32,
    tx: [Mailbox; 3],
    requests: u64,
    /// The mailbox whose frame the controller has.
    loaded: Option<usize>,
    /// Received frames as (RIR, RDTR, RDLR, RDHR).
    fifo: [VecDeque<[u32; 4]>; 2],
    full: [bool; 2],
    overrun: [bool; 2],
    /// Filter registers, those of CAN1 for both controllers.
    fmr: u32,
    fm: u32,
    fs: u32,
    ffa: u32,
    fa: u32,
    bank: [[u32; 2]; 28],
    ctl: Controller,
    /// Level on CAN_TX.
    txd: bool,
    /// Since when the controller waits for a quiet bus.
    since: Ps,
}

impl Can {
    pub fn new(n: u8, part: &Part, d: &Data) -> Can {
        let vector = |what: &str| {
            let name = format!("CAN{n}_{what}");
            d.irq(&name)
                .or_else(|| d.irq(&format!("USB_HP_{name}")))
                .or_else(|| d.irq(&format!("USB_LP_{name}")))
        };
        Can {
            n,
            f4: part.f4(),
            irq: [vector("TX"), vector("RX0"), vector("RX1"), vector("SCE")],
            mcr: 0x0001_0002,
            msr: SLAK,
            tsr: 0,
            empty: 7,
            ier: 0,
            btr: 0x0123_0000,
            lec: 0,
            off_count: 0,
            tx: Default::default(),
            requests: 0,
            loaded: None,
            fifo: Default::default(),
            full: [false; 2],
            overrun: [false; 2],
            fmr: 0x2a1c_0e01,
            fm: 0,
            fs: 0,
            ffa: 0,
            fa: 0,
            bank: [[0; 2]; 28],
            ctl: Controller::new(),
            txd: true,
            since: 0,
        }
    }

    /// Whether changes of CAN_RX matter.
    pub fn listens(&self) -> bool {
        self.mcr & INRQ == 0
    }

    /// The mailbox that is sent next: by identifier as arbitration would order them, or by
    /// the order of the requests.
    fn key(&self, m: usize) -> (u64, usize) {
        let b = &self.tx[m];
        if self.mcr & TXFP != 0 {
            return (b.order, m);
        }
        let (standard, remote) = (b.tir >> 21, b.tir >> 1 & 1);
        let key = if b.tir & 4 != 0 {
            (standard as u64) << 21 | 3 << 19 | ((b.tir >> 3 & 0x3_ffff) as u64) << 1 | remote as u64
        } else {
            (standard as u64) << 21 | (remote as u64) << 20
        };
        (key, m)
    }

    fn pending(&self) -> impl Iterator<Item = usize> + '_ {
        (0..3).filter(|m| self.empty >> m & 1 == 0)
    }

    fn frame(&self, m: usize) -> Frame {
        let b = &self.tx[m];
        let extended = b.tir & 4 != 0;
        let mut data = [0; 8];
        data[..4].copy_from_slice(&b.data[0].to_le_bytes());
        data[4..].copy_from_slice(&b.data[1].to_le_bytes());
        Frame {
            id: if extended { b.tir >> 3 } else { b.tir >> 21 },
            extended,
            remote: b.tir & 2 != 0,
            length: (b.tdtr & 15) as u8,
            data,
        }
    }

    /// Mailbox `m` is done with: `result` are its TSR bits.
    fn finish(&mut self, m: usize, result: u32) {
        self.empty |= 1 << m;
        self.tx[m].tir &= !1;
        self.tsr = self.tsr & !(0xf << (8 * m)) | (RQCP | result) << (8 * m);
        if self.loaded == Some(m) {
            self.loaded = None;
        }
    }

    fn tsr_value(&self) -> u32 {
        // CODE: the next free mailbox, or the one that comes last when all are taken. LOW
        // marks that one while more than one waits.
        let last = self.pending().max_by_key(|&m| self.key(m));
        let code = (0..3).find(|m| self.empty >> m & 1 != 0).or(last).unwrap_or(0);
        let low = match last {
            Some(m) if self.pending().count() > 1 => 1 << (29 + m),
            _ => 0,
        };
        self.tsr | (code as u32) << 24 | (self.empty as u32) << 26 | low
    }

    fn esr(&self) -> u32 {
        let (tx, rx, off) = (self.ctl.transmit_errors, self.ctl.receive_errors, self.ctl.bus_off());
        let warning = off || tx >= 96 || rx >= 96;
        let passive = off || tx > 127 || rx > 127;
        // TEC shows the low eight bits of a counter of nine.
        let count = if off { self.off_count } else { tx };
        warning as u32
            | (passive as u32) << 1
            | (off as u32) << 2
            | self.lec << 4
            | (count & 0xff) << 16
            | rx.min(255) << 24
    }
}

impl Bus {
    pub fn can_reset(&mut self, i: usize) {
        let n = self.can[i].n;
        self.can[i] = Can::new(n, self.part, self.d);
        self.disarm_ps(td::CAN + i);
        self.can_flags(i);
        self.refresh_signal(Dev::Can, n, TX);
    }

    fn can_flags(&mut self, i: usize) {
        let c = &self.can[i];
        let e = c.ier;
        let receive = |x: usize, shift: u32| {
            !c.fifo[x].is_empty() && e >> shift & 1 != 0
                || c.full[x] && e >> (shift + 1) & 1 != 0
                || c.overrun[x] && e >> (shift + 2) & 1 != 0
        };
        let on = [
            e & TMEIE != 0 && c.tsr & (RQCP | RQCP << 8 | RQCP << 16) != 0,
            receive(0, 1),
            receive(1, 4),
            e & ERRIE != 0 && c.msr & ERRI != 0
                || e & WKUIE != 0 && c.msr & WKUI != 0
                || e & SLKIE != 0 && c.msr & SLAKI != 0,
        ];
        for (vector, on) in c.irq.into_iter().zip(on) {
            if let Some(vector) = vector {
                self.set_irq_from(vector, 1, on);
            }
        }
    }

    /// The bit time: the quantum is BRP + 1 periods of PCLK1 (RM0008 24.7.7).
    fn can_timing(&self, i: usize) -> Timing {
        let b = self.can[i].btr;
        let quantum = (fld(b, 0x3ff) as u64 + 1) * self.rcc.div(false) as u64;
        let (first, second) = (fld(b, 0xf_0000) as u64 + 1, fld(b, 0x70_0000) as u64 + 1);
        Timing {
            sample: self.len((1 + first) * quantum),
            bit: self.len((1 + first + second) * quantum),
            jump: self.len((fld(b, 0x300_0000) as u64 + 1) * quantum),
        }
    }

    pub fn can_level(&mut self, n: u8, f: u8) -> Option<bool> {
        let i = self.can.iter().position(|c| c.n == n)?;
        (f == TX && self.is_on(Kind::Can, i)).then_some(self.can[i].txd)
    }

    /// CAN_RX changed.
    pub fn can_input(&mut self, n: u8, high: bool) {
        let Some(i) = self.can.iter().position(|c| c.n == n) else {
            return;
        };
        if !self.is_on(Kind::Can, i) {
            return;
        }
        let now = self.ps();
        let c = &mut self.can[i];
        if c.mcr & SLEEP != 0 {
            // A start of frame wakes the controller; that frame is lost.
            if !high && c.mcr & INRQ == 0 {
                c.msr |= WKUI;
                if c.mcr & AWUM != 0 {
                    c.mcr &= !SLEEP;
                    self.can_start(i, now);
                }
                self.can_flags(i);
            }
            return;
        }
        if !c.ctl.running() {
            return;
        }
        c.ctl.edge(now, high);
        self.can_follow(i, now);
    }

    /// A sample point or the start of a bit.
    pub fn can_due(&mut self, i: usize, t: Ps) {
        if !self.is_on(Kind::Can, i) {
            return;
        }
        let level = self.gpio.in_level(Dev::Can, self.can[i].n, RX, true);
        let timing = self.can_timing(i);
        let c = &mut self.can[i];
        c.ctl.retime(timing);
        c.ctl.fire(t, level);
        let (n, stuck) = (c.n, c.ctl.joining() && !level && t > c.since + 110 * timing.bit);
        if stuck {
            self.find(Severity::Warning, "can-no-recessive", n as u32, "RM0008 24.4.1 / RM0090 32.4.1: 11 consecutive recessive bits", |_| {
                format!("CAN{n} waits to join the bus but its RX input stays low; is a transceiver connected and powered?")
            });
        }
        self.can_follow(i, t);
    }

    fn can_start(&mut self, i: usize, now: Ps) {
        let timing = self.can_timing(i);
        let c = &mut self.can[i];
        c.since = now;
        // Recovering from bus-off, the controller is out of initialisation at once.
        if c.ctl.bus_off() {
            c.msr &= !(INAK | SLAK);
        }
        c.ctl.start(now, timing);
        self.can_follow(i, now);
    }

    /// Puts on the pin and the deadline what the controller wants, takes its news, and gives
    /// it the next frame.
    fn can_follow(&mut self, i: usize, now: Ps) {
        loop {
            let events = self.can[i].ctl.take_events();
            if events.is_empty() {
                break;
            }
            for event in events {
                self.can_take(i, now, event);
            }
        }
        let c = &mut self.can[i];
        if c.ctl.running() && !c.ctl.on_bus() {
            let next = c.pending().min_by_key(|&m| c.key(m));
            if next != c.loaded || next.is_some() != c.ctl.pending() {
                c.ctl.withdraw();
                c.loaded = next;
                if let Some(m) = next {
                    let (frame, once) = (c.frame(m), c.mcr & NART != 0);
                    c.ctl.send(now, frame, once);
                }
            }
        }
        // Synchronised: initialisation or sleep is over.
        if c.ctl.running() && !c.ctl.joining() && c.mcr & (INRQ | SLEEP) == 0 {
            c.msr &= !(INAK | SLAK);
        }
        let drive = c.ctl.take_drive();
        let (n, at) = (c.n, c.ctl.deadline());
        if at == NEVER {
            self.disarm_ps(td::CAN + i);
        } else {
            self.arm_ps(td::CAN + i, at);
        }
        self.can_flags(i);
        if let Some(level) = drive.filter(|&level| level != self.can[i].txd) {
            self.can[i].txd = level;
            self.refresh_signal(Dev::Can, n, TX);
        }
    }

    fn can_take(&mut self, i: usize, now: Ps, event: Event) {
        let c = &mut self.can[i];
        match event {
            Event::Received { frame, own } => {
                // Its own frames a controller receives in loop back mode only.
                if !own || c.btr & LBKM != 0 {
                    c.lec = 0;
                    self.can_receive(i, &frame);
                }
            }
            Event::Sent => {
                c.lec = 0;
                if let Some(m) = c.loaded {
                    c.finish(m, TXOK);
                }
            }
            Event::Lost { dropped, .. } => {
                if let Some(m) = c.loaded {
                    c.tsr |= ALST << (8 * m);
                    if dropped {
                        c.finish(m, ALST);
                    }
                }
            }
            Event::Error {
                fault,
                sent,
                transmitting,
                dropped,
                ..
            } => {
                c.lec = match fault {
                    Fault::Stuff => 1,
                    Fault::Form => 2,
                    Fault::Acknowledge => 3,
                    Fault::Bit if sent => 4,
                    Fault::Bit => 5,
                    Fault::Crc => 6,
                };
                if c.ier & LECIE != 0 {
                    c.msr |= ERRI;
                }
                if let Some(m) = c.loaded.filter(|_| transmitting) {
                    c.tsr |= TERR << (8 * m);
                    if dropped {
                        c.finish(m, TERR);
                    }
                }
            }
            Event::Warning(on) => {
                if on && c.ier & EWGIE != 0 {
                    c.msr |= ERRI;
                }
            }
            Event::Passive(on) => {
                if on && c.ier & EPVIE != 0 {
                    c.msr |= ERRI;
                }
            }
            Event::BusOff { count } => {
                c.off_count = count;
                if c.ier & BOFIE != 0 {
                    c.msr |= ERRI;
                }
                // With ABOM the recovery starts by itself, else after initialisation.
                if c.mcr & ABOM != 0 {
                    let timing = self.can_timing(i);
                    self.can[i].since = now;
                    self.can[i].ctl.start(now, timing);
                }
            }
            Event::Recovered => {}
        }
    }

    /// CAN and USB of the F103 share 512 bytes of RAM.
    pub fn can_usb_shared(&mut self) {
        let used = !self.part.f4() && self.can.first().is_some_and(|c| c.mcr & SLEEP == 0) && self.is_on(Kind::Can, 0);
        if used && self.fs_uses_ram() {
            self.find(Severity::Error, "can-usb-ram", 0, "RM0008 chapters 23 and 24: USB and CAN share a dedicated SRAM", |_| {
                "CAN and USB are both in use; on the STM32F103 they share their 512 bytes of RAM and cannot work at the same time".into()
            });
        }
    }

    /// The bank and number of the filter that takes a frame, as (FIFO, filter match index).
    /// RM0008 24.7.4 / RM0090 32.7.4.
    fn can_filter(&mut self, i: usize, f: &Frame) -> Option<(usize, u32)> {
        // CAN2 uses the upper banks of CAN1, whose clock has to run.
        let own = self.can.iter().position(|c| c.n == 1)?;
        if !self.is_on(Kind::Can, own) {
            self.find(
                Severity::Warning,
                "can-filter-clock",
                0,
                "RM0090 32.7.4: CAN1 manages the filters of CAN2",
                |_| "CAN2 cannot receive: the filters belong to CAN1, whose clock is off".into(),
            );
            return None;
        }
        let second = self.can[i].n == 2;
        let own = &self.can[own];
        if own.fmr & FINIT != 0 {
            return None;
        }
        let banks = if !own.f4 {
            0..14
        } else {
            let split = (fld(own.fmr, 0x3f00) as usize).min(28);
            if second {
                split..28
            } else {
                0..split
            }
        };
        let flags = (f.extended as u32) << 2 | (f.remote as u32) << 1;
        let wide = if f.extended { f.id << 3 } else { f.id << 21 } | flags;
        // STID[10:0], RTR, IDE, EXID[17:15].
        let extra = if f.extended { f.id >> 15 & 7 } else { 0 };
        let narrow = wide >> 21 << 5 | (f.remote as u32) << 4 | (f.extended as u32) << 3 | extra;
        let mut number = [0u32; 2];
        let mut best: Option<((bool, bool, u32), usize)> = None;
        for b in banks {
            let bit = |r: u32| r >> b & 1 != 0;
            let (single, list, fifo) = (bit(own.fs), bit(own.fm), bit(own.ffa) as usize);
            let [r1, r2] = own.bank[b];
            let hits: Vec<bool> = match (single, list) {
                (true, false) => vec![(wide ^ r1) & r2 & !1 == 0],
                (true, true) => vec![wide == r1 & !1, wide == r2 & !1],
                (false, false) => [r1, r2].iter().map(|r| (narrow ^ r) & (r >> 16) == 0).collect(),
                (false, true) => [r1, r1 >> 16, r2, r2 >> 16]
                    .iter()
                    .map(|r| r & 0xffff == narrow)
                    .collect(),
            };
            // Inactive filters are numbered as well.
            let from = number[fifo];
            number[fifo] += hits.len() as u32;
            if !bit(own.fa) {
                continue;
            }
            if let Some(k) = hits.iter().position(|&hit| hit) {
                // 32 bits before 16, list before mask, then the lower number.
                let rank = (!single, !list, from + k as u32);
                if best.is_none_or(|(b, _)| rank < b) {
                    best = Some((rank, fifo));
                }
            }
        }
        best.map(|(rank, fifo)| (fifo, rank.2))
    }

    fn can_receive(&mut self, i: usize, f: &Frame) {
        let Some((x, index)) = self.can_filter(i, f) else {
            return;
        };
        let c = &mut self.can[i];
        let id = if f.extended { f.id << 3 | 4 } else { f.id << 21 };
        let word = |k: usize| u32::from_le_bytes([f.data[k], f.data[k + 1], f.data[k + 2], f.data[k + 3]]);
        let entry = [
            id | (f.remote as u32) << 1,
            f.length as u32 | index << 8,
            word(0),
            word(4),
        ];
        if c.fifo[x].len() < 3 {
            c.fifo[x].push_back(entry);
            c.full[x] |= c.fifo[x].len() == 3;
            return;
        }
        c.overrun[x] = true;
        // Unlocked, the new message replaces the last one.
        if c.mcr & RFLM == 0 {
            c.fifo[x][2] = entry;
        }
        let n = c.n;
        self.find(
            Severity::Warning,
            "can-overrun",
            (n as u32) << 1 | x as u32,
            "RM0008 24.7.3 / RM0090 32.7.3: overrun",
            |_| format!("CAN{n} received a frame while FIFO {x} was full; a frame is lost"),
        );
    }

    // ---- registers -----------------------------------------------------------

    pub fn can_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let rx = self.gpio.in_level(Dev::Can, self.can[i].n, RX, true) as u32;
        let c = &self.can[i];
        let filters = c.n == 1;
        let end = if c.f4 { 0x320 } else { 0x2b0 };
        Some(match off {
            0x00 => c.mcr,
            0x04 => {
                let busy = c.ctl.running() && c.ctl.transmitter();
                c.msr | (busy as u32) << 8 | (c.ctl.receiving() as u32) << 9 | rx << 10 | rx << 11
            }
            0x08 => c.tsr_value(),
            0x0c | 0x10 => {
                let x = (off as usize - 0x0c) / 4;
                c.fifo[x].len() as u32 | (c.full[x] as u32) << 3 | (c.overrun[x] as u32) << 4
            }
            0x14 => c.ier,
            0x18 => c.esr(),
            0x1c => c.btr,
            0x180..=0x1ac => {
                let m = &c.tx[(off as usize - 0x180) / 16];
                [m.tir, m.tdtr, m.data[0], m.data[1]][(off as usize >> 2) & 3]
            }
            0x1b0..=0x1cc => {
                let x = (off as usize - 0x1b0) / 16;
                c.fifo[x].front().map_or(0, |e| e[(off as usize >> 2) & 3])
            }
            0x200 if filters => c.fmr,
            0x204 if filters => c.fm,
            0x20c if filters => c.fs,
            0x214 if filters => c.ffa,
            0x21c if filters => c.fa,
            0x240.. if filters && off < end => c.bank[(off as usize - 0x240) / 8][(off as usize >> 2) & 1],
            _ => return None,
        })
    }

    pub fn can_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        let now = self.ps();
        let c = &mut self.can[i];
        let (n, filters) = (c.n, c.n == 1);
        let mask = if c.f4 { 0x0fff_ffff } else { 0x3fff };
        let end = if c.f4 { 0x320 } else { 0x2b0 };
        match off {
            0x00 => {
                if v & RESET != 0 {
                    // The master reset leaves the filters alone.
                    let mut fresh = Can::new(n, self.part, self.d);
                    (fresh.fmr, fresh.fm, fresh.fs, fresh.ffa, fresh.fa, fresh.bank) =
                        (c.fmr, c.fm, c.fs, c.ffa, c.fa, c.bank);
                    *c = fresh;
                    self.disarm_ps(td::CAN + i);
                    self.can_flags(i);
                    self.refresh_signal(Dev::Can, n, TX);
                    return true;
                }
                let old = std::mem::replace(&mut c.mcr, v & 0x0001_00ff);
                if v & TTCM != 0 {
                    self.find(
                        Severity::Note,
                        "unmodelled-register",
                        0x400 + n as u32,
                        "not modelled",
                        |_| {
                            format!(
                                "CAN{n} is set to time-triggered mode; this model has no time stamps and sends none"
                            )
                        },
                    );
                }
                let c = &mut self.can[i];
                if v & (INRQ | SLEEP) != 0 {
                    // Off the bus; the mailboxes keep their requests.
                    if v & INRQ != 0 {
                        c.msr = c.msr & !SLAK | INAK;
                    } else {
                        if c.msr & SLAK == 0 {
                            c.msr |= SLAKI;
                        }
                        c.msr = c.msr & !INAK | SLAK;
                    }
                    c.ctl.withdraw();
                    c.loaded = None;
                    c.ctl.stop();
                    self.can_follow(i, now);
                } else if old & (INRQ | SLEEP) != 0 {
                    self.can_start(i, now);
                }
                self.can_usb_shared();
            }
            0x04 => c.msr &= !(v & (ERRI | WKUI | SLAKI)),
            0x08 => {
                for m in 0..3 {
                    let bits = v >> (8 * m);
                    // Clearing RQCP clears the results with it.
                    if bits & RQCP != 0 {
                        c.tsr &= !(0xf << (8 * m));
                    } else {
                        c.tsr &= !((bits & (TXOK | ALST | TERR)) << (8 * m));
                    }
                    if bits & ABRQ != 0 && c.empty >> m & 1 == 0 {
                        if c.loaded == Some(m) && c.ctl.on_bus() {
                            // Finished if it gets through, else given up.
                            c.ctl.abort();
                        } else {
                            if c.loaded == Some(m) {
                                c.ctl.withdraw();
                            }
                            c.finish(m, 0);
                        }
                    }
                }
                self.can_follow(i, now);
            }
            0x0c | 0x10 => {
                let x = (off as usize - 0x0c) / 4;
                if v & 8 != 0 {
                    c.full[x] = false;
                }
                if v & 16 != 0 {
                    c.overrun[x] = false;
                }
                if v & 32 != 0 {
                    c.fifo[x].pop_front();
                }
            }
            0x14 => c.ier = v & 0x3_8f7f,
            // LEC is the only field software writes.
            0x18 => c.lec = v >> 4 & 7,
            0x1c => {
                if c.msr & INAK == 0 {
                    self.find(
                        Severity::Warning,
                        "can-btr-locked",
                        n as u32,
                        "RM0008 24.9.2 / RM0090 32.9.2: only in initialization mode",
                        |_| format!("CAN{n} BTR was written outside initialisation mode; the write is ignored"),
                    );
                    return true;
                }
                c.btr = v & 0xc37f_03ff;
                c.ctl.mode = Mode {
                    listen_only: false,
                    self_test: v & LBKM != 0,
                    silent: v & SILM != 0,
                    loop_back: v & LBKM != 0,
                };
            }
            0x180..=0x1ac => {
                let m = (off as usize - 0x180) / 16;
                // A mailbox with a request is write protected.
                if c.empty >> m & 1 == 0 {
                    return true;
                }
                match (off >> 2) & 3 {
                    0 => {
                        c.tx[m].tir = v;
                        if v & 1 != 0 {
                            c.requests += 1;
                            c.tx[m].order = c.requests;
                            c.empty &= !(1 << m);
                            c.tsr &= !(0xf << (8 * m));
                            self.can_follow(i, now);
                        }
                    }
                    1 => c.tx[m].tdtr = v & 0xffff_010f,
                    k => c.tx[m].data[k as usize - 2] = v,
                }
            }
            0x1b0..=0x1cc => {}
            0x200 if filters => {
                let writable = if c.f4 { 0x3f01 } else { FINIT };
                c.fmr = c.fmr & !writable | v & writable;
            }
            // Mode, scale and FIFO change in filter initialisation mode only.
            0x204 | 0x20c | 0x214 if filters => {
                if c.fmr & FINIT != 0 {
                    match off {
                        0x204 => c.fm = v & mask,
                        0x20c => c.fs = v & mask,
                        _ => c.ffa = v & mask,
                    }
                }
            }
            0x21c if filters => c.fa = v & mask,
            0x240.. if filters && off < end => {
                let b = (off as usize - 0x240) / 8;
                if c.fmr & FINIT != 0 || c.fa >> b & 1 == 0 {
                    c.bank[b][(off as usize >> 2) & 1] = v;
                }
            }
            _ => return false,
        }
        self.can_flags(i);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::F405RG;

    /// The 28 banks of the F405: CAN2 has those from CAN2SB on, and numbers them from there.
    #[test]
    fn the_second_controller_uses_the_upper_banks() {
        let (_, banks) = Bus::memory(&F405RG);
        let mut bus = Bus::new(&F405RG, banks);
        let (rcc, one, two) = (0x4002_3840, 0x4000_6400, 0x4000_6800);
        bus.reg_write(rcc, 3 << 25, !0);
        bus.gates();
        // Banks 15 and 27: 32 bits, lists, the second one into FIFO 1; 27 is extended.
        let id = 0x123 << 21;
        for (register, value) in [
            (0x200, 0x2a1c_0e01),
            (0x204, 1 << 15 | 1 << 27),
            (0x20c, 1 << 15 | 1 << 27),
            (0x214, 1 << 27),
            (0x240 + 8 * 15, id),
            (0x240 + 8 * 27, 0x1234 << 3 | 4),
            (0x21c, 1 << 15 | 1 << 27),
        ] {
            assert!(bus.reg_write(one + register, value, !0));
        }
        let first = Frame::new(0x123, &[7]).unwrap();
        // Nothing passes while the filters are being set up.
        bus.can_receive(1, &first);
        assert_eq!(bus.reg_read(two + 0x0c), Some(0));
        bus.reg_write(one + 0x200, 0x2a1c_0e00, !0);
        bus.can_receive(1, &first);
        bus.can_receive(1, &Frame::new(0x1234, &[]).unwrap());
        // CAN1 has the banks below, where nothing is active.
        bus.can_receive(0, &first);
        assert_eq!(bus.reg_read(one + 0x0c), Some(0));
        assert_eq!(bus.reg_read(two + 0x0c), Some(1));
        assert_eq!(bus.reg_read(two + 0x10), Some(1));
        // Numbers count from bank 14: two 16-bit masks come before in FIFO 0.
        assert_eq!(bus.reg_read(two + 0x1b4), Some(1 | 2 << 8));
        assert_eq!(bus.reg_read(two + 0x1b8), Some(7));
        assert_eq!(bus.reg_read(two + 0x1c0), Some(0x1234 << 3 | 4));
    }
}
