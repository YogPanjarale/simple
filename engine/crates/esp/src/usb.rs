//! USB-Serial-JTAG: the serial port the chip itself presents to a PC. The host
//! side is a terminal that takes everything it is offered.

use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{Source, Sys};
use silicon::time::{Ps, MS, US};
use std::collections::VecDeque;

const PACKET: usize = 64;
const SOF: u32 = USB_SERIAL_JTAG_SOF_INT_RAW.mask();
const IN_EMPTY: u32 = USB_SERIAL_JTAG_SERIAL_IN_EMPTY_INT_RAW.mask();
const RECV: u32 = USB_SERIAL_JTAG_SERIAL_OUT_RECV_PKT_INT_RAW.mask();

pub struct Usb {
    r: Regs,
    irq: u8,
    /// A PC is plugged in and has the port open.
    pub host: bool,
    tx: Vec<u8>,
    /// Bytes handed to the USB engine.
    sending: Vec<u8>,
    /// What the computer has got and nobody has fetched.
    pub sent: Vec<u8>,
    rx: VecDeque<u8>,
    waiting: VecDeque<u8>,
    raw: u32,
    /// Start of frame seen up to this time.
    sof_at: Ps,
}

impl Usb {
    pub fn new(s: &Sys) -> Usb {
        let irq = s.each(
            c3::ETS_USB_SERIAL_JTAG_INTR_SOURCE,
            c6::ETS_USB_SERIAL_JTAG_INTR_SOURCE,
            s3::ETS_USB_SERIAL_JTAG_INTR_SOURCE,
        );
        Usb {
            r: Regs::new(s.table, "USB_SERIAL_JTAG", 0x100),
            irq,
            host: true,
            tx: vec![],
            sending: vec![],
            sent: vec![],
            rx: Default::default(),
            waiting: Default::default(),
            raw: IN_EMPTY,
            sof_at: s.now,
        }
    }

    /// The USB block survives a CPU or core reset so the PC keeps the port.
    pub fn power_up(&mut self, s: &mut Sys) {
        let (host, waiting, sent) = (
            self.host,
            std::mem::take(&mut self.waiting),
            std::mem::take(&mut self.sent),
        );
        *self = Usb::new(s);
        self.host = host;
        self.waiting = waiting;
        self.sent = sent;
        for d in [Source::UsbTx, Source::UsbRx, Source::UsbSof] {
            s.cancel(d);
        }
        self.refill(s);
        self.update(s);
    }

    fn on(&self) -> bool {
        self.host && USB_SERIAL_JTAG_USB_PAD_ENABLE.on(self.r[USB_SERIAL_JTAG_CONF0_REG])
    }
    pub fn pads(&self) -> bool {
        USB_SERIAL_JTAG_USB_PAD_ENABLE.on(self.r[USB_SERIAL_JTAG_CONF0_REG])
    }

    /// The host sends a start of frame every millisecond.
    fn sof(&mut self, now: Ps) {
        if self.on() && now / MS != self.sof_at / MS {
            self.raw |= SOF;
        }
        self.sof_at = now;
    }

    fn update(&mut self, s: &mut Sys) {
        let ena = self.r[USB_SERIAL_JTAG_INT_ENA_REG];
        s.set_irq(self.irq, self.raw & ena != 0);
        if ena & SOF != 0 && self.raw & SOF == 0 && self.on() {
            s.at(Source::UsbSof, (s.now / MS + 1) * MS);
        } else {
            s.cancel(Source::UsbSof);
        }
    }

    pub fn fire_sof(&mut self, s: &mut Sys) {
        self.raw |= SOF;
        self.sof_at = s.now;
        self.update(s);
    }

    fn flush(&mut self, s: &mut Sys) {
        if self.on() && self.sending.is_empty() && !s.armed(Source::UsbTx) {
            self.sending = std::mem::take(&mut self.tx);
            // Token, data at 12 Mbit/s with stuffing, handshake.
            s.after(Source::UsbTx, 20 * US + self.sending.len() as u64 * 750_000);
        }
    }

    pub fn fire_tx(&mut self, s: &mut Sys) {
        self.sent.append(&mut self.sending);
        self.raw |= IN_EMPTY;
        self.update(s);
    }

    pub fn input(&mut self, s: &mut Sys, data: &[u8]) {
        self.waiting.extend(data);
        self.refill(s);
    }

    fn refill(&mut self, s: &mut Sys) {
        if self.rx.is_empty() && !self.waiting.is_empty() && self.on() && !s.armed(Source::UsbRx) {
            s.after(Source::UsbRx, 60 * US);
        }
    }
    pub fn fire_rx(&mut self, s: &mut Sys) {
        let n = self.waiting.len().min(PACKET);
        self.rx.extend(self.waiting.drain(..n));
        self.raw |= RECV;
        self.update(s);
    }

    pub fn read(&mut self, s: &mut Sys, off: u32) -> u32 {
        self.sof(s.now);
        match off {
            USB_SERIAL_JTAG_EP1_REG => {
                let v = self.rx.pop_front().unwrap_or(0);
                self.refill(s);
                v as u32
            }
            USB_SERIAL_JTAG_EP1_CONF_REG => {
                let free = self.sending.is_empty() && self.tx.len() < PACKET;
                (free as u32) << 1 | (!self.rx.is_empty() as u32) << 2
            }
            USB_SERIAL_JTAG_INT_RAW_REG => self.raw,
            USB_SERIAL_JTAG_INT_ST_REG => self.raw & self.r[USB_SERIAL_JTAG_INT_ENA_REG],
            USB_SERIAL_JTAG_FRAM_NUM_REG => (s.now / MS) as u32 & 0x7ff,
            USB_SERIAL_JTAG_OUT_EP1_ST_REG => (self.rx.len() as u32) << 16,
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        self.sof(s.now);
        match off {
            USB_SERIAL_JTAG_EP1_REG => {
                if self.sending.is_empty() && self.tx.len() < PACKET {
                    self.tx.push(v as u8);
                    if self.tx.len() == PACKET {
                        self.flush(s);
                    }
                }
            }
            USB_SERIAL_JTAG_EP1_CONF_REG => {
                if v & 1 != 0 {
                    self.flush(s);
                }
            }
            USB_SERIAL_JTAG_INT_CLR_REG => {
                self.raw &= !v;
                self.update(s);
            }
            _ => {
                self.r.store(off, v);
                self.update(s);
            }
        }
    }
}
