//! USART/UART of F1 and F4: transmitter with one-word holding register,
//! receiver that samples the line with its own baud rate, DMA, idle line,
//! parity, break, half duplex, flow control.
//!
//! The transmitter reports each frame as one `Event::Wave`. The receiver keeps
//! the line's transitions and samples them at the middle of its own bit times,
//! so a wrong baud rate on either side gives the wrong characters and framing
//! errors it would give in reality.

use crate::bus::{cd, td, Bus};
use crate::data::{Data, Dev, CTS, RTS, RX, TX};
use crate::part::Kind;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;
use silicon::time::NEVER;
use std::collections::VecDeque;

pub struct Usart {
    pub n: u8,
    apb2: bool,
    irq: Option<usize>,
    req_tx: u128,
    req_rx: u128,

    sr: u32,
    brr: u32,
    cr1: u32,
    cr2: u32,
    cr3: u32,
    gtpr: u32,

    /// Holding register, if it is full, and whether a frame is on the wire.
    tdr: Option<u32>,
    shifting: bool,
    /// Software read SR while TC was set: a data write then clears TC.
    tc_seen: bool,
    rdr: u32,
    /// Error flags seen by an SR read, cleared by the DR read after it.
    err_seen: u32,

    /// Line transitions not yet consumed, and the level before the first.
    line: VecDeque<(Ps, bool)>,
    level: bool,
    /// The frame that goes out: what is left of it, the bits up to the next edge, and its end.
    out: u64,
    left: u8,
    same: u8,
    frame_end: u64,
    /// Start of the frame being received.
    frame: Option<Ps>,
    /// Time at which the line will have been idle for one frame.
    idle_at: Ps,
    muted: bool,
    rts: bool,
}

impl Usart {
    pub fn new(n: u8, d: &Data) -> Usart {
        let name = if matches!(n, 4 | 5) {
            format!("UART{n}")
        } else {
            format!("USART{n}")
        };
        Usart {
            n,
            apb2: matches!(n, 1 | 6),
            irq: d.irq(&name),
            req_tx: d.req(&format!("{name}_TX")),
            req_rx: d.req(&format!("{name}_RX")),
            sr: 0xc0,
            brr: 0,
            cr1: 0,
            cr2: 0,
            cr3: 0,
            gtpr: 0,
            tdr: None,
            shifting: false,
            tc_seen: false,
            rdr: 0,
            err_seen: 0,
            line: VecDeque::new(),
            level: true,
            out: 0,
            left: 0,
            same: 0,
            frame_end: 0,
            frame: None,
            idle_at: NEVER,
            muted: false,
            rts: false,
        }
    }
    pub fn enabled(&self) -> bool {
        self.cr1 & USART_CR1_UE != 0
    }
    fn on(&self, bit: u32) -> bool {
        self.cr1 & USART_CR1_UE != 0 && self.cr1 & bit != 0
    }
    /// Bits after the start bit, parity included.
    fn data_bits(&self) -> u32 {
        if self.cr1 & USART_CR1_M != 0 {
            9
        } else {
            8
        }
    }
    /// Stop length in half bits.
    fn stop(&self) -> u32 {
        [2, 1, 4, 3][(self.cr2 >> 12 & 3) as usize]
    }
    fn parity(&self) -> bool {
        self.cr1 & USART_CR1_PCE != 0
    }
    fn half_duplex(&self) -> bool {
        self.cr3 & USART_CR3_HDSEL != 0
    }
}

impl Bus {
    /// Bit time in units of 1/16 bus clock (OVER8 folds into the same value).
    fn usart_div(&self, i: usize) -> u64 {
        let u = &self.usart[i];
        if u.cr1 & USART_CR1_OVER8 != 0 {
            // BRR[2:0] are eighths and the oversampling is 8.
            ((u.brr >> 4) * 8 + (u.brr & 7)) as u64
        } else {
            u.brr as u64
        }
    }
    /// HCLK cycles per bit.
    fn usart_bit(&self, i: usize) -> u64 {
        (self.usart_div(i) * self.rcc.div(self.usart[i].apb2) as u64).max(1)
    }

    pub fn usart_reset(&mut self, i: usize) {
        let (n, level) = (self.usart[i].n, self.usart[i].level);
        self.usart[i] = Usart {
            level,
            ..Usart::new(n, self.d)
        };
        self.disarm(cd::UTX + i);
        self.disarm_ps(td::URX + i);
        self.usart_flags(i);
        self.usart_pads(i);
    }

    /// Interrupt and DMA request lines follow the flags.
    fn usart_flags(&mut self, i: usize) {
        let u = &self.usart[i];
        let (s, c1, c3) = (u.sr, u.cr1, u.cr3);
        let en = c1 & USART_CR1_UE != 0;
        let int = s & USART_SR_TXE != 0 && c1 & USART_CR1_TXEIE != 0
            || s & USART_SR_TC != 0 && c1 & USART_CR1_TCIE != 0
            || s & (USART_SR_RXNE | USART_SR_ORE) != 0 && c1 & USART_CR1_RXNEIE != 0
            || s & USART_SR_IDLE != 0 && c1 & USART_CR1_IDLEIE != 0
            || s & USART_SR_PE != 0 && c1 & USART_CR1_PEIE != 0
            || s & USART_SR_LBD != 0 && u.cr2 & USART_CR2_LBDIE != 0
            || s & USART_SR_CTS != 0 && c3 & USART_CR3_CTSIE != 0
            // Under DMA reception a line error interrupts through EIE.
            || s & (USART_SR_ORE | USART_SR_NE | USART_SR_FE) != 0 && c3 & USART_CR3_EIE != 0 && c3 & USART_CR3_DMAR != 0;
        let (rt, rr) = (u.req_tx, u.req_rx);
        let tx = en && c3 & USART_CR3_DMAT != 0 && s & USART_SR_TXE != 0;
        let rx = en && c3 & USART_CR3_DMAR != 0 && s & USART_SR_RXNE != 0;
        self.dreq = self.dreq & !(rt | rr) | if tx { rt } else { 0 } | if rx { rr } else { 0 };
        if let Some(n) = u.irq {
            self.set_irq(n, en && int);
        }
    }

    fn usart_pads(&mut self, i: usize) {
        let n = self.usart[i].n;
        for f in [TX, RTS] {
            self.refresh_signal(Dev::Usart, n, f);
        }
    }

    /// Resting level of an output, `None` when the USART leaves the pin alone.
    pub fn usart_level(&mut self, n: u8, f: u8) -> Option<bool> {
        let i = self.usart.iter().position(|u| u.n == n)?;
        let u = &self.usart[i];
        match f {
            TX if u.on(USART_CR1_TE) => Some(!u.shifting || u.out & 1 != 0),
            RTS if u.on(USART_CR1_RE) && u.cr3 & USART_CR3_RTSE != 0 => Some(u.rts),
            _ => None,
        }
    }

    // ---- transmitter ---------------------------------------------------------------

    fn usart_cts(&self, i: usize) -> bool {
        let u = &self.usart[i];
        u.cr3 & USART_CR3_CTSE == 0 || !self.gpio.in_level(Dev::Usart, u.n, CTS, false)
    }

    /// Move the holding register to the shifter if both allow it.
    fn usart_shift(&mut self, i: usize) {
        if self.usart[i].shifting || !self.usart[i].on(USART_CR1_TE) || !self.usart_cts(i) {
            return;
        }
        let bit = self.usart_bit(i);
        let u = &mut self.usart[i];
        let sbk = u.cr1 & USART_CR1_SBK != 0;
        let (bits, n, halves);
        if let Some(v) = u.tdr.take() {
            let m = u.data_bits();
            let mut d = v & ((1 << m) - 1);
            if u.parity() {
                d &= (1 << (m - 1)) - 1;
                let odd = u.cr1 & USART_CR1_PS != 0;
                d |= u32::from((d.count_ones() & 1 != 0) != odd) << (m - 1);
            }
            halves = 2 + 2 * m + u.stop();
            n = halves.div_ceil(2);
            bits = (d as u64) << 1 | !0u64 << (m + 1);
            u.sr |= USART_SR_TXE;
            u.sr &= !USART_SR_TC;
        } else if sbk {
            // Break: a frame of zeros, then a stop bit.
            u.cr1 &= !USART_CR1_SBK;
            let m = if u.cr2 & USART_CR2_LINEN != 0 {
                13
            } else {
                u.data_bits() + 2
            };
            halves = 2 * m + 2;
            n = m + 1;
            bits = !0u64 << m;
            u.sr &= !USART_SR_TC;
        } else {
            return;
        }
        u.shifting = true;
        (u.out, u.left, u.frame_end) = (bits & ((1u64 << n) - 1), n as u8, self.now + bit * halves as u64 / 2);
        self.usart_next_edge(i);
        self.usart_flags(i);
    }

    /// Puts the present bit on the pin and waits for the next one that differs.
    fn usart_next_edge(&mut self, i: usize) {
        let bit = self.usart_bit(i);
        let u = &mut self.usart[i];
        let same = if u.out & 1 != 0 {
            u.out.trailing_ones()
        } else {
            u.out.trailing_zeros()
        };
        u.same = (same as u8).min(u.left);
        // The last bit is a stop bit, whose length has halves.
        let at = if u.same == u.left {
            u.frame_end
        } else {
            self.now + bit * u.same as u64
        };
        let n = u.n;
        self.arm(cd::UTX + i, at);
        self.refresh_signal(Dev::Usart, n, TX);
    }

    pub fn usart_tx_due(&mut self, i: usize) {
        let u = &mut self.usart[i];
        if u.same < u.left {
            u.out >>= u.same;
            u.left -= u.same;
            self.usart_next_edge(i);
            return;
        }
        u.shifting = false;
        self.usart_shift(i);
        let u = &mut self.usart[i];
        if !u.shifting {
            u.sr |= USART_SR_TC;
            u.tc_seen = false;
            self.usart_flags(i);
        }
    }

    // ---- receiver --------------------------------------------------------------------

    pub fn usart_edge(&mut self, n: u8, f: u8, t: Ps, high: bool) {
        let Some(i) = self.usart_listening(n, f) else { return };
        self.usart_transition(i, t, high);
        self.usart_hunt(i);
    }
    fn usart_listening(&self, n: u8, f: u8) -> Option<usize> {
        let i = self.usart.iter().position(|u| u.n == n)?;
        let u = &self.usart[i];
        let mine = f == if u.half_duplex() { TX } else { RX };
        (mine && u.on(USART_CR1_RE) && self.is_on(Kind::Usart, i)).then_some(i)
    }
    fn usart_transition(&mut self, i: usize, t: Ps, high: bool) {
        let u = &mut self.usart[i];
        let last = u.line.back().map_or(u.level, |e| e.1);
        if high != last {
            u.line.push_back((t, high));
        }
    }

    /// Look for the next start bit if no frame is being received.
    fn usart_hunt(&mut self, i: usize) {
        let bit = self.usart_bit(i);
        let bit = self.len(bit);
        let u = &mut self.usart[i];
        if u.frame.is_none() {
            while let Some(&(t, high)) = u.line.front() {
                if !high {
                    u.frame = Some(t);
                    u.idle_at = NEVER;
                    break;
                }
                u.level = true;
                u.line.pop_front();
            }
        }
        let halves = 2 + 2 * u.data_bits() as u64 + 1;
        let at = match u.frame {
            // RXNE rises in the middle of the first stop bit.
            Some(t) => t + bit * halves / 2,
            None => u.idle_at,
        };
        if at == NEVER {
            self.disarm_ps(td::URX + i);
        } else {
            let at = at.max(self.ps());
            self.arm_ps(td::URX + i, at);
        }
    }

    pub fn usart_rx_due(&mut self, i: usize, _t: Ps) {
        let bit = self.usart_bit(i);
        let bit = self.len(bit);
        let u = &mut self.usart[i];
        let Some(start) = u.frame.take() else {
            if u.idle_at != NEVER {
                u.idle_at = NEVER;
                u.muted &= u.cr1 & USART_CR1_WAKE != 0;
                u.sr |= USART_SR_IDLE;
                self.usart_flags(i);
            }
            return;
        };
        if !u.on(USART_CR1_RE) {
            u.line.clear();
            return;
        }
        let m = u.data_bits();
        let level = |t: Ps| u.line.iter().take_while(|e| e.0 <= t).last().map_or(u.level, |e| e.1);
        // A start bit must still be low in its middle.
        if level(start + bit / 2) {
            u.level = true;
            u.line.pop_front();
            self.usart_hunt(i);
            return;
        }
        let mut d = 0;
        for k in 0..m as u64 {
            d |= (level(start + bit * (2 * k + 3) / 2) as u32) << k;
        }
        let mid = start + bit * (2 * m as u64 + 3) / 2;
        let stop = level(mid);
        // Drop what is over; a line still low has to rise before the next
        // start bit counts.
        while u.line.front().is_some_and(|e| e.0 <= mid) {
            u.level = u.line.pop_front().unwrap().1;
        }
        if !stop {
            while let Some((_, h)) = u.line.pop_front() {
                if h {
                    break;
                }
            }
            u.level = true;
        }
        u.idle_at = start + bit * (2 * (m as u64 + 1) + u.stop() as u64) / 2 + bit * (m as u64 + 2);
        let own = u.half_duplex() && !u.on(USART_CR1_RE);
        if !own {
            self.usart_deliver(i, d, stop);
        }
        self.usart_hunt(i);
    }

    fn usart_deliver(&mut self, i: usize, d: u32, stop: bool) {
        let u = &mut self.usart[i];
        let m = u.data_bits();
        if u.muted {
            // Address mark wake-up: top bit set and the low nibble matches.
            let mark = d >> (m - 1) & 1 != 0;
            if u.cr1 & USART_CR1_WAKE == 0 || !mark || d & 15 != u.cr2 & 15 {
                return;
            }
            u.muted = false;
            u.cr1 &= !USART_CR1_RWU;
        }
        if !stop && d == 0 && u.cr2 & USART_CR2_LINEN != 0 {
            u.sr |= USART_SR_LBD;
        }
        if u.sr & USART_SR_RXNE != 0 {
            // The byte in the shifter is lost; the unread one stays.
            u.sr |= USART_SR_ORE;
            let n = u.n;
            self.usart_flags(i);
            self.find(
                Severity::Warning,
                "uart-overrun",
                n as u32,
                "RM0008 27.3.3 / RM0090 30.3.3: overrun error",
                |_| format!("USART{n} received a character before the previous one was read; it is lost"),
            );
            return;
        }
        u.rdr = d;
        u.sr |= USART_SR_RXNE;
        if !stop {
            u.sr |= USART_SR_FE;
        }
        if u.parity() {
            let odd = u.cr1 & USART_CR1_PS != 0;
            if (d.count_ones() & 1 != 0) != odd {
                u.sr |= USART_SR_PE;
            }
        }
        if u.cr3 & USART_CR3_RTSE != 0 {
            u.rts = true;
            self.usart_pads(i);
        }
        self.usart_flags(i);
    }

    /// The receive pin was connected or moved.
    pub fn usart_rx_pin(&mut self, i: usize) {
        let u = &self.usart[i];
        let f = if u.half_duplex() { TX } else { RX };
        let l = self.gpio.in_level(Dev::Usart, u.n, f, true);
        let u = &mut self.usart[i];
        if u.frame.is_none() && u.line.is_empty() {
            u.level = l;
        }
    }

    // ---- registers ----------------------------------------------------------------------

    pub fn usart_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let u = &mut self.usart[i];
        const ERR: u32 = USART_SR_ORE | USART_SR_NE | USART_SR_FE | USART_SR_PE | USART_SR_IDLE;
        Some(match off {
            O_USART_SR => {
                u.err_seen |= u.sr & ERR;
                u.tc_seen |= u.sr & USART_SR_TC != 0;
                u.sr
            }
            O_USART_DR => {
                let v = u.rdr & if u.cr1 & USART_CR1_M != 0 { 0x1ff } else { 0xff };
                u.sr &= !(USART_SR_RXNE | u.err_seen);
                u.err_seen = 0;
                if u.rts {
                    u.rts = false;
                    self.usart_pads(i);
                }
                self.usart_flags(i);
                v
            }
            O_USART_BRR => u.brr,
            O_USART_CR1 => u.cr1,
            O_USART_CR2 => u.cr2,
            O_USART_CR3 => u.cr3,
            O_USART_GTPR => u.gtpr,
            _ => return None,
        })
    }

    pub fn usart_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        let u = &mut self.usart[i];
        match off {
            O_USART_SR => {
                // RXNE, TC, LBD and CTS clear when written with 0.
                u.sr &= v | !(USART_SR_RXNE | USART_SR_TC | USART_SR_LBD | USART_SR_CTS);
                self.usart_flags(i);
            }
            O_USART_DR => {
                if !u.on(USART_CR1_TE) {
                    let n = u.n;
                    self.find(
                        Severity::Warning,
                        "uart-disabled-write",
                        n as u32,
                        "RM0008 27.3.2: TE must be set before writing the data",
                        |_| {
                            format!(
                                "USART{n} data register written while the transmitter is off; the character is lost"
                            )
                        },
                    );
                    return true;
                }
                if u.tc_seen {
                    u.sr &= !USART_SR_TC;
                    u.tc_seen = false;
                }
                // Writing over an unsent word replaces it.
                u.tdr = Some(v & 0x1ff);
                u.sr &= !USART_SR_TXE;
                self.usart_shift(i);
                self.usart_flags(i);
            }
            O_USART_BRR => u.brr = v & 0xffff,
            O_USART_CR1 => {
                let old = u.cr1;
                u.cr1 = v & if self.part.f4() { 0xbfff } else { 0x3fff };
                u.muted = v & USART_CR1_RWU != 0;
                let ch = old ^ u.cr1;
                if ch & (USART_CR1_UE | USART_CR1_TE | USART_CR1_RE) != 0 {
                    if !u.on(USART_CR1_RE) {
                        u.line.clear();
                        u.frame = None;
                        u.idle_at = NEVER;
                        self.disarm_ps(td::URX + i);
                    } else if ch & (USART_CR1_UE | USART_CR1_RE) != 0 {
                        self.usart_rx_pin(i);
                    }
                    if self.usart[i].on(USART_CR1_TE)
                        && ch & (USART_CR1_UE | USART_CR1_TE) != 0
                        && self.usart[i].brr == 0
                    {
                        let n = self.usart[i].n;
                        self.find(Severity::Warning, "uart-no-baud", n as u32, "RM0008 27.6.3", |_| {
                            format!("USART{n} enabled with BRR = 0; it cannot generate a bit clock")
                        });
                    }
                    self.usart_pads(i);
                }
                self.usart_shift(i);
                self.usart_flags(i);
            }
            O_USART_CR2 => u.cr2 = v & 0x7f6f,
            O_USART_CR3 => {
                u.cr3 = v & if self.part.f4() { 0xfff } else { 0x7ff };
                self.usart_pads(i);
                self.usart_flags(i);
            }
            O_USART_GTPR => u.gtpr = v & 0xffff,
            _ => return false,
        }
        true
    }

    /// CTS pins are looked at when they change.
    pub fn usart_cts_edge(&mut self, n: u8, high: bool) {
        let Some(i) = self.usart.iter().position(|u| u.n == n) else {
            return;
        };
        if self.usart[i].cr3 & USART_CR3_CTSE == 0 {
            return;
        }
        self.usart[i].sr |= USART_SR_CTS;
        if !high {
            self.usart_shift(i);
        }
        self.usart_flags(i);
    }
}
