//! I2C of F1 and F4: the event-driven controller with SB, ADDR, BTF and the
//! rules about which register read clears which flag. Both lines move edge by edge,
//! and a clock that somebody else holds low is waited for.

use crate::base::{I2cOp, I2cReply};
use crate::bus::{cd, Bus};
use crate::data::{Data, Dev, SCL, SDA};
use crate::part::Kind;
use crate::regs::*;
use silicon::chip::Severity;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Idle,
    Start,
    Addr,
    Write,
    Read,
    ReadAck(bool),
    /// The master holds SCL low until software does something.
    Wait,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    None,
    /// START seen, address byte next.
    Listening,
    /// The first part of the own 10-bit address went by.
    Ten,
    Rx,
    Tx,
}

/// How a target follows the bus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Heard {
    /// Waits for a START.
    Nothing,
    /// Eight bits come in, then the answer goes out.
    Byte,
    Answer,
    /// Eight bits go out, then the master answers.
    Sends,
    Asks,
}

pub struct I2c {
    pub n: u8,
    irq_ev: Option<usize>,
    irq_er: Option<usize>,
    req_tx: u128,
    req_rx: u128,

    cr1: u32,
    cr2: u32,
    oar1: u32,
    oar2: u32,
    sr1: u32,
    sr2: u32,
    ccr: u32,
    trise: u32,
    fltr: u32,

    rdr: u8,
    tdr: Option<u8>,
    /// Received byte that waits behind a full data register.
    shift: Option<u8>,
    st: St,
    addr: u8,
    got: u8,
    /// The address or a byte was refused; only STOP or START go on.
    dead: bool,
    /// Receiver: another byte is wanted, none has come yet, and the
    /// acknowledge decided one byte ahead (POS).
    more: bool,
    fresh: bool,
    ahead: bool,
    /// DMA announced that the next byte is the last.
    last: bool,
    /// SR1 was read while these flags were set.
    seen: u32,
    /// What the pins do now; `true` lets go of the line.
    scl: bool,
    sda: bool,
    op: I2cOp,
    /// Master: steps done of the phase on the bus, bits still to send, bits read.
    step: u32,
    out: u32,
    read: u32,
    lost: bool,
    /// As a target: the byte on the bus, what is done with it, and an answer the program owes.
    heard: Heard,
    bits: u32,
    byte: u32,
    owes: Option<I2cOp>,
    /// Master: a 10-bit header went out, the rest of the address follows.
    head: bool,
    target: Target,
    /// Addressed by its 10-bit address since the last STOP.
    ten: bool,
    /// F1 erratum: the analog filter holds BUSY until SWRST.
    pub jammed: bool,
}

const ERRS: u32 =
    I2C_SR1_BERR | I2C_SR1_ARLO | I2C_SR1_AF | I2C_SR1_OVR | I2C_SR1_PECERR | I2C_SR1_TIMEOUT | I2C_SR1_SMBALERT;

impl I2c {
    pub fn new(n: u8, d: &Data) -> I2c {
        let name = format!("I2C{n}");
        I2c {
            n,
            irq_ev: d.irq(&format!("{name}_EV")),
            irq_er: d.irq(&format!("{name}_ER")),
            req_tx: d.req(&format!("{name}_TX")),
            req_rx: d.req(&format!("{name}_RX")),
            cr1: 0,
            cr2: 0,
            oar1: 0,
            oar2: 0,
            sr1: 0,
            sr2: 0,
            ccr: 0,
            trise: 2,
            fltr: 0,
            rdr: 0,
            tdr: None,
            shift: None,
            st: St::Idle,
            addr: 0,
            got: 0,
            dead: false,
            more: false,
            fresh: false,
            ahead: true,
            last: false,
            seen: 0,
            scl: true,
            sda: true,
            op: I2cOp::Stop,
            step: 0,
            out: 0,
            read: 0,
            lost: false,
            heard: Heard::Nothing,
            bits: 0,
            byte: 0,
            owes: None,
            head: false,
            target: Target::None,
            ten: false,
            jammed: false,
        }
    }
    pub fn on(&self) -> bool {
        self.cr1 & I2C_CR1_PE != 0
    }
    fn sending(&self) -> bool {
        self.sr2 & I2C_SR2_TRA != 0
    }
    /// Bus clock periods per half bit: high, low.
    fn half(&self) -> (u64, u64) {
        let c = (self.ccr & I2C_CCR_CCR).max(1) as u64;
        if self.ccr & I2C_CCR_FS == 0 {
            (c, c)
        } else if self.ccr & I2C_CCR_DUTY == 0 {
            (c, 2 * c)
        } else {
            (9 * c, 16 * c)
        }
    }
    fn deliver(&mut self, v: u8) {
        if self.sr1 & I2C_SR1_RXNE != 0 {
            self.shift = Some(v);
            self.sr1 |= I2C_SR1_BTF;
        } else {
            self.rdr = v;
            self.sr1 |= I2C_SR1_RXNE;
        }
    }
}

impl Bus {
    pub fn i2c_reset(&mut self, i: usize) {
        let old = &self.i2c[i];
        let (n, jammed) = (old.n, old.jammed);
        self.i2c[i] = I2c {
            jammed,
            ..I2c::new(n, self.d)
        };
        self.disarm(cd::I2C + i);
        self.i2c_flags(i);
        self.i2c_pads(i);
    }
    fn i2c_pads(&mut self, i: usize) {
        let n = self.i2c[i].n;
        for f in [SCL, SDA] {
            for p in self.gpio.out_pins(Dev::I2c, n, f).collect::<Vec<_>>() {
                self.refresh_pad(p);
            }
        }
    }
    /// A released open-drain pad floats; a push-pull one drives high, as the real pad does.
    pub fn i2c_level(&mut self, n: u8, f: u8) -> Option<bool> {
        let c = self.i2c.iter().find(|c| c.n == n)?;
        match f {
            SCL if c.on() => Some(c.scl),
            SDA if c.on() => Some(c.sda),
            _ => None,
        }
    }

    fn i2c_flags(&mut self, i: usize) {
        let c = &self.i2c[i];
        let (s, c2) = (c.sr1, c.cr2);
        let slow = I2C_SR1_SB | I2C_SR1_ADDR | I2C_SR1_ADD10 | I2C_SR1_STOPF | I2C_SR1_BTF;
        let ev = c2 & I2C_CR2_ITEVTEN != 0
            && (s & slow != 0 || c2 & I2C_CR2_ITBUFEN != 0 && s & (I2C_SR1_TXE | I2C_SR1_RXNE) != 0);
        let er = c2 & I2C_CR2_ITERREN != 0 && s & ERRS != 0;
        let dma = c2 & I2C_CR2_DMAEN != 0;
        let l = |b: bool, m: u128| if b { m } else { 0 };
        let set = l(dma && s & I2C_SR1_TXE != 0, c.req_tx) | l(dma && s & I2C_SR1_RXNE != 0, c.req_rx);
        self.dreq = self.dreq & !(c.req_tx | c.req_rx) | set;
        let (a, b) = (c.irq_ev, c.irq_er);
        if let Some(n) = a {
            self.set_irq(n, ev);
        }
        if let Some(n) = b {
            self.set_irq(n, er);
        }
    }

    /// Cycles that SCL is high and low.
    fn i2c_halves(&self, i: usize) -> (u64, u64) {
        let (high, low) = self.i2c[i].half();
        let div = self.rcc.pdiv[0] as u64;
        (high * div, low * div)
    }

    fn i2c_lines(&mut self, i: usize, scl: bool, sda: bool) {
        let c = &mut self.i2c[i];
        let n = c.n;
        // Never both at once: data moves while the clock is low.
        if c.sda != sda && !scl {
            c.scl = false;
            self.refresh_signal(Dev::I2c, n, SCL);
            self.i2c[i].sda = sda;
            self.refresh_signal(Dev::I2c, n, SDA);
        } else {
            c.sda = sda;
            self.refresh_signal(Dev::I2c, n, SDA);
            self.i2c[i].scl = scl;
            self.refresh_signal(Dev::I2c, n, SCL);
        }
    }

    /// Starts a phase on the bus.
    fn i2c_put(&mut self, i: usize, st: St, op: I2cOp) {
        let (high, low) = self.i2c_halves(i);
        let c = &mut self.i2c[i];
        (c.st, c.op, c.step, c.read, c.lost) = (st, op, 0, 0, false);
        let wait = match op {
            I2cOp::Start if c.scl => {
                // The bus is free: SDA falls at once.
                c.step = 2;
                self.i2c_lines(i, true, false);
                high
            }
            I2cOp::Start => {
                self.i2c_lines(i, false, true);
                low
            }
            I2cOp::Stop => {
                self.i2c_lines(i, false, false);
                low
            }
            I2cOp::Write(byte) => {
                c.out = (byte as u32) << 1 | 1;
                self.i2c_lines(i, false, byte >> 7 != 0);
                low
            }
            I2cOp::Read => {
                c.out = !0;
                self.i2c_lines(i, false, true);
                low
            }
            I2cOp::ReadAck(ack) => {
                c.out = !ack as u32;
                self.i2c_lines(i, false, !ack);
                low
            }
        };
        self.arm(cd::I2C + i, self.now + wait);
    }

    /// The next step of the phase on the bus. The answer comes with the last one.
    fn i2c_step(&mut self, i: usize) -> Option<I2cReply> {
        let (high, low) = self.i2c_halves(i);
        let (n, op, step) = (self.i2c[i].n, self.i2c[i].op, self.i2c[i].step);
        let on_scl = self.gpio.in_level(Dev::I2c, n, SCL, true);
        let on_sda = self.gpio.in_level(Dev::I2c, n, SDA, true);
        let bits = match op {
            I2cOp::Write(_) => 9,
            I2cOp::Read => 8,
            I2cOp::ReadAck(_) => 1,
            I2cOp::Start | I2cOp::Stop => 0,
        };
        // SCL was let go and is still low: a target needs time, or the pull-up is weak.
        let released = if bits > 0 { step % 2 == 1 } else { step == 1 };
        if released && !on_scl {
            self.arm(cd::I2C + i, self.now + (high / 4).max(1));
            return None;
        }
        self.i2c[i].step += 1;
        let done = Some(I2cReply::default());
        let wait = match (op, step) {
            (I2cOp::Start, 0) => {
                self.i2c_lines(i, true, true);
                high
            }
            (I2cOp::Start, 1) => {
                self.i2c_lines(i, true, false);
                high
            }
            (I2cOp::Start, _) => {
                self.i2c_lines(i, false, false);
                return done;
            }
            (I2cOp::Stop, 0) => {
                self.i2c_lines(i, true, false);
                high
            }
            (I2cOp::Stop, 1) => {
                self.i2c_lines(i, true, true);
                low
            }
            (I2cOp::Stop, _) => return done,
            _ if step % 2 == 0 => {
                let sda = self.i2c[i].sda;
                self.i2c_lines(i, true, sda);
                high
            }
            _ => {
                let bit = step / 2;
                let c = &mut self.i2c[i];
                c.read = c.read << 1 | on_sda as u32;
                // Sent a one, and somebody else holds the line low.
                let own = bit < 8 && matches!(op, I2cOp::Write(_)) || matches!(op, I2cOp::ReadAck(false));
                if own && c.sda && !on_sda {
                    self.i2c_lines(i, true, true);
                    return Some(I2cReply {
                        lost: true,
                        ..I2cReply::default()
                    });
                }
                if bit + 1 == bits {
                    let read = c.read;
                    self.i2c_lines(i, false, true);
                    return Some(I2cReply {
                        ack: read & 1 == 0,
                        data: read as u8,
                        lost: false,
                    });
                }
                let next = c.out >> (bits - 2 - bit) & 1 != 0;
                self.i2c_lines(i, false, next);
                low
            }
        };
        self.arm(cd::I2C + i, self.now + wait);
        None
    }

    fn i2c_line_low(&self, i: usize) -> Option<&'static str> {
        let n = self.i2c[i].n;
        if self.i2c[i].jammed {
            return Some("the analog input filter is stuck (F1 erratum: BUSY flag locked); only SWRST frees it");
        }
        match (
            self.gpio.in_level(Dev::I2c, n, SCL, false),
            self.gpio.in_level(Dev::I2c, n, SDA, false),
        ) {
            (false, _) => Some("SCL is low"),
            (_, false) => Some("SDA is low"),
            _ => None,
        }
    }

    /// Do whatever the registers ask for, if no bus phase is running.
    fn i2c_go(&mut self, i: usize) {
        let c = &self.i2c[i];
        if !c.on() || !matches!(c.st, St::Idle | St::Wait) {
            return;
        }
        let n = c.n;
        if c.st == St::Idle {
            if c.cr1 & I2C_CR1_START == 0 || !matches!(c.target, Target::None) {
                return;
            }
            if let Some(why) = self.i2c_line_low(i) {
                self.find(Severity::Warning, "i2c-bus-busy", n as u32, "RM0008 26.3.3 / RM0090 27.3.3: a START is sent when the bus is free (BUSY = 0)", |_| {
                    format!("I2C{n} wants to send a START but {why}; pull-up resistors missing, or the pins are not set to this function?")
                });
                return;
            }
            self.i2c[i].sr2 |= I2C_SR2_BUSY;
            self.i2c_put(i, St::Start, I2cOp::Start);
            return;
        }
        if c.sr1 & (I2C_SR1_SB | I2C_SR1_ADD10) != 0 {
            let c = &mut self.i2c[i];
            if let Some(a) = c.tdr.take() {
                c.addr = a;
                c.sr1 &= !(I2C_SR1_SB | I2C_SR1_ADD10);
                self.i2c_put(i, St::Addr, I2cOp::Write(a));
            }
            return;
        }
        if c.sr1 & I2C_SR1_ADDR != 0 {
            return;
        }
        let first = !c.sending() && c.fresh && !c.dead;
        if !first && c.cr1 & I2C_CR1_STOP != 0 {
            self.i2c_put(i, St::Stop, I2cOp::Stop);
            return;
        }
        if !first && c.cr1 & I2C_CR1_START != 0 {
            let c = &mut self.i2c[i];
            c.sr1 &= !(I2C_SR1_TXE | I2C_SR1_BTF);
            c.sr2 &= !I2C_SR2_TRA;
            c.dead = false;
            self.i2c_put(i, St::Start, I2cOp::Start);
            return;
        }
        if c.dead {
            return;
        }
        let c = &mut self.i2c[i];
        if c.sending() {
            if let Some(v) = c.tdr.take() {
                c.sr1 |= I2C_SR1_TXE;
                c.sr1 &= !I2C_SR1_BTF;
                self.i2c_put(i, St::Write, I2cOp::Write(v));
            }
        } else if c.more && c.shift.is_none() {
            c.fresh = false;
            self.i2c_put(i, St::Read, I2cOp::Read);
        }
    }

    pub fn i2c_due(&mut self, i: usize) {
        let Some(r) = self.i2c_step(i) else { return };
        let c = &mut self.i2c[i];
        if r.lost {
            c.sr1 |= I2C_SR1_ARLO;
            c.sr1 &= !(I2C_SR1_TXE | I2C_SR1_BTF);
            c.sr2 &= !(I2C_SR2_MSL | I2C_SR2_TRA | I2C_SR2_BUSY);
            c.cr1 &= !(I2C_CR1_START | I2C_CR1_STOP);
            (c.st, c.tdr) = (St::Idle, None);
            self.i2c_flags(i);
            return;
        }
        match c.st {
            St::Start => {
                c.cr1 &= !I2C_CR1_START;
                c.sr1 |= I2C_SR1_SB;
                c.sr2 |= I2C_SR2_MSL | I2C_SR2_BUSY;
                (c.st, c.tdr, c.dead, c.last, c.head) = (St::Wait, None, false, false, false);
            }
            St::Addr => {
                c.st = St::Wait;
                if !r.ack {
                    c.sr1 |= I2C_SR1_AF;
                    c.dead = true;
                } else if c.addr & 0xf9 == 0xf0 && !c.head {
                    c.head = true;
                    c.sr1 |= I2C_SR1_ADD10;
                } else {
                    c.sr1 |= I2C_SR1_ADDR;
                    let read = c.addr & 1 != 0 && !std::mem::take(&mut c.head);
                    c.sr2 = c.sr2 & !I2C_SR2_TRA | if read { 0 } else { I2C_SR2_TRA };
                    (c.more, c.fresh, c.ahead) = (read, read, true);
                }
            }
            St::Write => {
                c.st = St::Wait;
                if !r.ack {
                    c.sr1 |= I2C_SR1_AF;
                    c.dead = true;
                } else if c.tdr.is_none() {
                    c.sr1 |= I2C_SR1_BTF;
                }
            }
            St::Read => {
                c.got = r.data;
                let on = c.cr1 & I2C_CR1_ACK != 0;
                let ack = if c.cr1 & I2C_CR1_POS != 0 {
                    std::mem::replace(&mut c.ahead, on)
                } else {
                    on
                } && !std::mem::take(&mut c.last);
                self.i2c_put(i, St::ReadAck(ack), I2cOp::ReadAck(ack));
                return;
            }
            St::ReadAck(ack) => {
                c.st = St::Wait;
                c.more = ack;
                let v = c.got;
                c.deliver(v);
            }
            St::Stop => {
                c.st = St::Idle;
                c.cr1 &= !I2C_CR1_STOP;
                c.sr1 &= !(I2C_SR1_TXE | I2C_SR1_BTF);
                c.sr2 &= !(I2C_SR2_MSL | I2C_SR2_TRA | I2C_SR2_BUSY);
                (c.tdr, c.dead, c.more) = (None, false, false);
            }
            St::Idle | St::Wait => {}
        }
        self.i2c_go(i);
        self.i2c_flags(i);
    }

    /// DMA moved the last but one byte; with LAST set the next one gets a NACK.
    pub fn i2c_eot(&mut self, req: u128) {
        for c in &mut self.i2c {
            if c.req_rx & req != 0 && c.cr2 & I2C_CR2_LAST != 0 {
                c.last = true;
            }
        }
    }

    // ---- registers -----------------------------------------------------------

    pub fn i2c_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let value = self.i2c_register(i, off);
        self.i2c_settle(i);
        value
    }
    fn i2c_register(&mut self, i: usize, off: u32) -> Option<u32> {
        let busy = self.i2c[i].on() && self.i2c_line_low(i).is_some();
        let c = &mut self.i2c[i];
        Some(match off {
            O_I2C_CR1 => c.cr1,
            O_I2C_CR2 => c.cr2,
            O_I2C_OAR1 => c.oar1,
            O_I2C_OAR2 => c.oar2,
            O_I2C_DR => {
                let v = c.rdr;
                if let Some(x) = c.shift.take() {
                    c.rdr = x;
                    c.sr1 &= !I2C_SR1_BTF;
                } else {
                    c.sr1 &= !(I2C_SR1_RXNE | I2C_SR1_BTF);
                }
                self.i2c_go(i);
                self.i2c_flags(i);
                v as u32
            }
            O_I2C_SR1 => {
                c.seen = c.sr1;
                c.sr1
            }
            O_I2C_SR2 => {
                let v = c.sr2 | if busy { I2C_SR2_BUSY } else { 0 };
                if c.seen & c.sr1 & I2C_SR1_ADDR != 0 {
                    c.sr1 &= !I2C_SR1_ADDR;
                    if c.sending() {
                        c.sr1 |= I2C_SR1_TXE;
                    }
                    self.i2c_go(i);
                    self.i2c_flags(i);
                }
                v
            }
            O_I2C_CCR => c.ccr,
            O_I2C_TRISE => c.trise,
            0x24 if self.part.f4() => c.fltr,
            _ => return None,
        })
    }

    pub fn i2c_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        let pclk = self.rcc.hclk / self.rcc.pdiv[0];
        let c = &mut self.i2c[i];
        let n = c.n;
        match off {
            O_I2C_CR1 => {
                if c.seen & c.sr1 & I2C_SR1_STOPF != 0 {
                    c.sr1 &= !I2C_SR1_STOPF;
                }
                if v & I2C_CR1_SWRST != 0 {
                    c.jammed = false;
                    self.i2c_reset(i);
                    self.i2c[i].cr1 = I2C_CR1_SWRST;
                    return true;
                }
                let old = c.cr1;
                // START and STOP stay until they have happened.
                c.cr1 = v & 0xffff & !I2C_CR1_SWRST;
                if old & I2C_CR1_PE != 0 && !c.on() {
                    let keep = I2c {
                        cr1: c.cr1,
                        cr2: c.cr2,
                        oar1: c.oar1,
                        oar2: c.oar2,
                        ccr: c.ccr,
                        trise: c.trise,
                        fltr: c.fltr,
                        jammed: c.jammed,
                        ..I2c::new(n, self.d)
                    };
                    self.disarm(cd::I2C + i);
                    self.i2c[i] = keep;
                }
                if v & (I2C_CR1_ENPEC | I2C_CR1_SMBUS) != 0 {
                    self.find(
                        Severity::Warning,
                        "unmodelled-register",
                        0x100 + n as u32,
                        "not modelled",
                        |_| format!("I2C{n} is set to SMBus or packet error checking, which this model does not have"),
                    );
                }
                if self.i2c[i].on() && old & I2C_CR1_PE == 0 {
                    self.i2c_check(i, pclk);
                }
                if (old ^ v) & I2C_CR1_PE != 0 {
                    self.i2c_pads(i);
                }
                self.i2c_go(i);
            }
            O_I2C_CR2 => c.cr2 = v & 0x1f3f,
            O_I2C_OAR1 => c.oar1 = v & 0xc3ff,
            O_I2C_OAR2 => c.oar2 = v & 0xff,
            O_I2C_DR => {
                c.tdr = Some(v as u8);
                c.sr1 &= !(I2C_SR1_TXE | I2C_SR1_BTF);
                self.i2c_go(i);
            }
            // Error flags clear when written with 0.
            O_I2C_SR1 => c.sr1 &= v | !ERRS,
            O_I2C_SR2 => {}
            O_I2C_CCR | O_I2C_TRISE => {
                if c.on() {
                    self.find(
                        Severity::Warning,
                        "i2c-timing-locked",
                        n as u32,
                        "RM0008 26.6.8 / RM0090 27.6.8: only when the I2C is disabled",
                        |_| format!("I2C{n} CCR or TRISE was written while PE = 1"),
                    );
                }
                let c = &mut self.i2c[i];
                if off == O_I2C_CCR {
                    c.ccr = v & 0xcfff;
                } else {
                    c.trise = v & 0x3f;
                }
            }
            0x24 if self.part.f4() => c.fltr = v & 0x1f,
            _ => return false,
        }
        self.i2c_flags(i);
        self.i2c_settle(i);
        true
    }

    /// Clock settings the reference manual forbids.
    fn i2c_check(&mut self, i: usize, pclk: u32) {
        let c = &self.i2c[i];
        let (n, freq, fast) = (c.n, c.cr2 & I2C_CR2_FREQ, c.ccr & I2C_CCR_FS != 0);
        let mhz = pclk / 1_000_000;
        let (hi, lo) = c.half();
        let khz = pclk as f64 / (hi + lo) as f64 / 1000.0;
        let max = if fast { 400.0 } else { 100.0 };
        if freq != mhz {
            self.find(
                Severity::Warning,
                "i2c-freq",
                n as u32,
                "RM0008 26.6.2 / RM0090 27.6.2: FREQ must hold the APB clock frequency",
                |_| {
                    format!("I2C{n} CR2 FREQ is {freq} but PCLK1 runs at {mhz} MHz; setup and hold times will be wrong")
                },
            );
        }
        if pclk < if fast { 4_000_000 } else { 2_000_000 } {
            self.find(
                Severity::Warning,
                "i2c-pclk",
                n as u32,
                "RM0008 26.3.3 / RM0090 27.3.3: at least 2 MHz (Sm) or 4 MHz (Fm)",
                |_| format!("PCLK1 is only {mhz} MHz for I2C{n}"),
            );
        }
        if khz > max * 1.02 {
            self.find(
                Severity::Warning,
                "i2c-too-fast",
                n as u32,
                "I2C-bus specification UM10204, table 10",
                |_| format!("I2C{n} clocks at {khz:.0} kHz; the selected mode allows {max:.0} kHz"),
            );
        }
    }

    // ---- target --------------------------------------------------------------

    /// Another master acts on this controller's pins. `None`: not addressed.
    /// `Some(Err)`: SCL stays low until the program has done its part.
    fn i2c_op(&mut self, i: usize, op: I2cOp) -> Option<Result<I2cReply, ()>> {
        if !self.is_on(Kind::I2c, i) || !self.i2c[i].on() || self.i2c[i].sr2 & I2C_SR2_MSL != 0 {
            return None;
        }
        let ok = |ack: bool, data: u8| {
            Some(Ok(I2cReply {
                ack,
                data,
                ..I2cReply::default()
            }))
        };
        let c = &mut self.i2c[i];
        let addressed = c.sr1 & I2C_SR1_ADDR != 0;
        let r = match (op, c.target) {
            (I2cOp::Start, _) => {
                c.target = Target::Listening;
                c.sr2 |= I2C_SR2_BUSY;
                ok(false, 0xff)
            }
            (I2cOp::Write(b), Target::Listening) if c.oar1 & 0x8000 != 0 && b & 0xf8 == 0xf0 => {
                let own = (b >> 1 & 3) as u32 == c.oar1 >> 8 & 3 && c.cr1 & I2C_CR1_ACK != 0;
                // To read, the master repeats only the first part.
                if !own || b & 1 != 0 && !c.ten {
                    c.target = Target::None;
                    return None;
                }
                if b & 1 != 0 {
                    c.sr1 |= I2C_SR1_ADDR;
                    c.sr2 = c.sr2 & !I2C_SR2_DUALF | I2C_SR2_TRA;
                    c.target = Target::Tx;
                    c.tdr = None;
                } else {
                    c.target = Target::Ten;
                }
                ok(true, 0xff)
            }
            (I2cOp::Write(b), Target::Ten) => {
                c.ten = b as u32 == c.oar1 & 0xff;
                if !c.ten {
                    c.target = Target::None;
                    return None;
                }
                c.sr1 |= I2C_SR1_ADDR;
                c.sr2 &= !(I2C_SR2_TRA | I2C_SR2_DUALF | I2C_SR2_GENCALL);
                c.target = Target::Rx;
                ok(true, 0xff)
            }
            (I2cOp::Write(b), Target::Listening) => {
                let own = c.oar1 & 0x8000 == 0 && (b >> 1) as u32 == c.oar1 >> 1 & 0x7f;
                let dual = c.oar2 & 1 != 0 && (b >> 1) as u32 == c.oar2 >> 1 & 0x7f;
                let call = b == 0 && c.cr1 & I2C_CR1_ENGC != 0;
                if c.cr1 & I2C_CR1_ACK == 0 || !(own || dual || call) {
                    c.target = Target::None;
                    return None;
                }
                c.sr1 |= I2C_SR1_ADDR;
                let m = I2C_SR2_TRA | I2C_SR2_DUALF | I2C_SR2_GENCALL;
                c.sr2 = c.sr2 & !m
                    | if b & 1 != 0 { I2C_SR2_TRA } else { 0 }
                    | if dual && !own { I2C_SR2_DUALF } else { 0 }
                    | if call { I2C_SR2_GENCALL } else { 0 };
                c.target = if b & 1 != 0 { Target::Tx } else { Target::Rx };
                c.tdr = None;
                ok(true, 0xff)
            }
            (I2cOp::Write(b), Target::Rx) => {
                if addressed || c.shift.is_some() {
                    Some(Err(()))
                } else {
                    c.deliver(b);
                    ok(c.cr1 & I2C_CR1_ACK != 0, 0xff)
                }
            }
            (I2cOp::Read, Target::Tx) => match c.tdr {
                Some(v) if !addressed => {
                    c.tdr = None;
                    c.sr1 |= I2C_SR1_TXE;
                    ok(false, v)
                }
                _ => {
                    if !addressed && c.fresh {
                        c.sr1 |= I2C_SR1_BTF;
                    }
                    Some(Err(()))
                }
            },
            (I2cOp::ReadAck(a), Target::Tx) => {
                c.fresh = a;
                if !a {
                    c.sr1 |= I2C_SR1_AF;
                    c.sr1 &= !I2C_SR1_TXE;
                }
                ok(false, 0xff)
            }
            (I2cOp::Stop, t) => {
                c.sr2 &= !(I2C_SR2_BUSY | I2C_SR2_TRA);
                c.target = Target::None;
                c.fresh = false;
                c.ten = false;
                if t == Target::Rx {
                    c.sr1 |= I2C_SR1_STOPF;
                }
                (t != Target::None).then(|| Ok(I2cReply::default()))
            }
            _ => None,
        };
        self.i2c_go(i);
        self.i2c_flags(i);
        r
    }

    fn i2c_drive_sda(&mut self, i: usize, high: bool) {
        self.i2c[i].sda = high;
        self.refresh_signal(Dev::I2c, self.i2c[i].n, SDA);
    }

    /// A line of the bus changed, while another master may be at work.
    pub fn i2c_input(&mut self, n: u8, f: u8, high: bool) {
        let Some(i) = self.i2c.iter().position(|c| c.n == n) else {
            return;
        };
        let c = &self.i2c[i];
        if !self.is_on(Kind::I2c, i) || !c.on() || c.st != St::Idle {
            return;
        }
        if f == SDA {
            if !self.gpio.in_level(Dev::I2c, n, SCL, false) || c.owes.is_some() {
                return;
            }
            let op = if high { I2cOp::Stop } else { I2cOp::Start };
            self.i2c_op(i, op);
            let c = &mut self.i2c[i];
            (c.heard, c.bits, c.byte) = (if high { Heard::Nothing } else { Heard::Byte }, 0, 0);
            return;
        }
        let level = self.gpio.in_level(Dev::I2c, n, SDA, true) as u32;
        let c = &mut self.i2c[i];
        if high {
            match c.heard {
                Heard::Byte | Heard::Asks => (c.byte, c.bits) = (c.byte << 1 | level, c.bits + 1),
                Heard::Sends | Heard::Answer => c.bits += 1,
                Heard::Nothing => {}
            }
            return;
        }
        match (c.heard, c.bits) {
            (Heard::Byte, 8) => {
                let byte = c.byte as u8;
                self.i2c_owe(i, I2cOp::Write(byte));
            }
            (Heard::Answer, 1) => {
                (c.bits, c.byte) = (0, 0);
                let sends = c.target == Target::Tx;
                c.heard = Heard::Byte;
                self.i2c_drive_sda(i, true);
                if sends {
                    self.i2c_owe(i, I2cOp::Read);
                }
            }
            (Heard::Sends, 8) => {
                (c.heard, c.bits, c.byte) = (Heard::Asks, 0, 0);
                self.i2c_drive_sda(i, true);
            }
            (Heard::Sends, k) => {
                let bit = c.byte >> (7 - k) & 1 != 0;
                self.i2c_drive_sda(i, bit);
            }
            (Heard::Asks, 1) => {
                let ack = c.byte & 1 == 0;
                self.i2c_op(i, I2cOp::ReadAck(ack));
                if ack {
                    self.i2c_owe(i, I2cOp::Read);
                } else {
                    self.i2c[i].heard = Heard::Nothing;
                }
            }
            _ => {}
        }
    }

    /// Answers as a target, or holds SCL low until the program has done its part.
    fn i2c_owe(&mut self, i: usize, op: I2cOp) {
        self.i2c[i].owes = None;
        let answer = self.i2c_op(i, op);
        let c = &mut self.i2c[i];
        match answer {
            Some(Ok(r)) => {
                c.bits = 0;
                let first = if op == I2cOp::Read {
                    (c.heard, c.byte) = (Heard::Sends, r.data as u32);
                    r.data >> 7 != 0
                } else {
                    c.heard = Heard::Answer;
                    !r.ack
                };
                self.i2c_drive_sda(i, first);
                self.i2c_hold(i, false);
            }
            Some(Err(())) => {
                c.owes = Some(op);
                self.i2c_hold(i, true);
            }
            None => {
                c.heard = Heard::Nothing;
                self.i2c_drive_sda(i, true);
                self.i2c_hold(i, false);
            }
        }
    }
    fn i2c_hold(&mut self, i: usize, hold: bool) {
        self.i2c[i].scl = !hold;
        self.refresh_signal(Dev::I2c, self.i2c[i].n, SCL);
    }
    /// The program used a register: perhaps it has done what the master waits for.
    fn i2c_settle(&mut self, i: usize) {
        if let Some(op) = self.i2c[i].owes {
            self.i2c_owe(i, op);
        }
    }
}
