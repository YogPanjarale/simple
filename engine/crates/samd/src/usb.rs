//! USB device (DS 32), and the cable to a computer. Packets go through endpoint descriptors in
//! RAM. Not modelled: isochronous endpoints, two banks for one direction, suspend and link power
//! management. Host mode gives a note.

use crate::clocks::channel;
use crate::port::signal;
use crate::soc::{due, irq, Lanes, Soc};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER};
use silicon::usb_host::{Device, Host, Rx, Tx};

const BASE: u32 = 0x4100_5000;
const RESET: u32 = 1;
const ENABLE: u32 = 2;
const HOST_MODE: u32 = 0x80;
/// CTRLB.
const DETACH: u32 = 1;
const NREPLY: u32 = 0x10;
/// DADD.
const ADDRESSED: u32 = 0x80;
/// INTFLAG.
const SOF: u32 = 4;
const END_OF_RESET: u32 = 8;
const RAM_ERROR: u32 = 0x80;
/// EPSTATUS.
const TOGGLE: [u32; 2] = [1, 2];
const CURRENT: u32 = 4;
const STALL: [u32; 2] = [0x10, 0x20];
const READY: [u32; 2] = [0x40, 0x80];
/// EPINTFLAG.
const COMPLETE: [u32; 2] = [1, 2];
const FAILED: [u32; 2] = [4, 8];
const SETUP: u32 = 0x10;
const STALLED: [u32; 2] = [0x20, 0x40];
/// EPCFG.EPTYPE: control, bulk and interrupt.
const CONTROL: u32 = 1;
const KINDS: [u32; 3] = [CONTROL, 3, 4];

#[derive(Clone, Copy, Default)]
struct Endpoint {
    config: u32,
    status: u32,
    flags: u32,
    enabled: u32,
}

pub struct Usb {
    control: u32,
    control_b: u32,
    address: u32,
    flags: u32,
    enabled: u32,
    descriptors: u32,
    pads: u32,
    quality: u32,
    endpoints: [Endpoint; 8],
    pub host: Host,
}

impl Default for Usb {
    fn default() -> Usb {
        Usb {
            control: 0,
            // DS 32.10.1 gives 0 for the register and 1 for this bit; programs clear it to attach.
            control_b: DETACH,
            address: 0,
            flags: 0,
            enabled: 0,
            descriptors: 0,
            pads: 0,
            quality: 0,
            endpoints: [Endpoint::default(); 8],
            host: Host::default(),
        }
    }
}

/// The part of a descriptor for one bank: where it is, its buffer, and PCKSIZE.
struct Bank {
    at: u32,
    buffer: u32,
    sizes: u32,
}

impl Bank {
    fn count(&self) -> u32 {
        self.sizes & 0x3fff
    }
    fn multi(&self) -> u32 {
        self.sizes >> 14 & 0x3fff
    }
    fn size(&self) -> u32 {
        [8, 16, 32, 64, 128, 256, 512, 1023][(self.sizes >> 28 & 7) as usize]
    }
    fn zero_ends(&self) -> bool {
        self.sizes >> 31 != 0
    }
}

impl Soc {
    /// After a reset of the chip; the computer keeps what it has read and what waits to be sent.
    pub fn usb_reset(&mut self) {
        let host = std::mem::take(&mut self.usb.host);
        self.usb = Usb { host, ..Usb::default() };
        self.usb_flags();
        self.usb_attach();
    }

    /// The pull-up on D+ comes and goes with the block, its clock and its pins.
    pub fn usb_attach(&mut self) {
        let usb = &self.usb;
        let up = usb.control & (ENABLE | HOST_MODE) == ENABLE
            && usb.control_b & DETACH == 0
            && self.rate(channel::USB).on()
            && self.port.routed(signal::USB)
            && self.port.routed(signal::USB + 1);
        self.usb.host.attach(up, self.now);
        self.usb_arm();
    }

    fn usb_arm(&mut self) {
        let frames = self.wants_frames();
        let at = self.usb.host.next(frames, self.now);
        self.arm(due::USB, if at == NEVER { NEVER } else { at.max(self.now) });
    }

    fn usb_kick(&mut self) {
        self.usb.host.kick(self.now);
        self.usb_arm();
    }

    pub fn usb_type(&mut self, data: &[u8]) {
        self.usb.host.send(data, self.now);
        self.usb_arm();
    }

    pub fn usb_due(&mut self) {
        let mut host = std::mem::take(&mut self.usb.host);
        host.due(self, self.now);
        self.usb.host = host;
        if let Some(why) = self.usb.host.failure.take() {
            self.find(Severity::Error, "usb-enumeration", 0, |_| {
                format!("{why} (USB 2.0 specification 9.1.2)")
            });
        }
        self.usb_arm();
    }

    fn usb_flags(&mut self) {
        let usb = &self.usb;
        let own = usb.flags & usb.enabled != 0;
        let on = own || usb.endpoints.iter().any(|end| end.flags & end.enabled != 0);
        self.interrupt(irq::USB, on);
    }

    pub fn usb_read(&self, o: u32) -> u32 {
        let usb = &self.usb;
        match o {
            0x00 => usb.control | usb.quality << 24,
            0x08 => usb.control_b | usb.address << 16,
            // Full speed, the lines idle.
            0x0c => 0x40,
            0x10 => ((self.now / MS) as u32 & 0x7ff) << 3,
            0x14 | 0x18 => usb.enabled,
            0x1c => usb.flags,
            0x20 => (0..8).fold(0, |v, n| {
                let end = &usb.endpoints[n];
                v | ((end.flags & end.enabled != 0) as u32) << n
            }),
            0x24 => usb.descriptors,
            0x28 => usb.pads,
            0x100..=0x1ff => {
                let end = &usb.endpoints[(o >> 5 & 7) as usize];
                match o & 0x1c {
                    0x00 => end.config,
                    0x04 => end.status << 16 | end.flags << 24,
                    0x08 => end.enabled * 0x101,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    pub fn usb_write(&mut self, o: u32, w: Lanes) {
        let usb = &mut self.usb;
        match o {
            0x00 => {
                usb.quality = w.byte(3).unwrap_or(usb.quality);
                let Some(v) = w.byte(0) else { return };
                if v & RESET != 0 {
                    return self.usb_reset();
                }
                usb.control = v & 0x86;
                if v & HOST_MODE != 0 {
                    self.unmodelled(BASE, "host mode chosen");
                } else if v & ENABLE != 0 {
                    self.usb_clock();
                }
                self.usb_attach();
            }
            0x08 => {
                usb.control_b = w.half(0, usb.control_b).unwrap_or(usb.control_b) & 0xf1f;
                usb.address = w.byte(2).unwrap_or(usb.address);
                self.usb_attach();
                self.usb_kick();
            }
            0x14 | 0x18 => {
                let bits = w.half(0, 0).unwrap_or(0) & 0x3ff;
                usb.enabled = usb.enabled & !bits | if o == 0x18 { bits } else { 0 };
                self.usb_flags();
                self.usb_arm();
            }
            0x1c => {
                usb.flags &= !w.half(0, 0).unwrap_or(0);
                self.usb_flags();
            }
            0x24 => usb.descriptors = w.over(usb.descriptors) & !3,
            0x28 => usb.pads = w.half(0, usb.pads).unwrap_or(usb.pads),
            0x100..=0x1ff => {
                let end = &mut usb.endpoints[(o >> 5 & 7) as usize];
                match o & 0x1c {
                    0x00 => end.config = w.byte(0).unwrap_or(end.config),
                    0x04 => {
                        end.status &= !w.byte(0).unwrap_or(0);
                        end.status |= w.byte(1).unwrap_or(0) & 0xf7;
                        end.flags &= !w.byte(3).unwrap_or(0);
                    }
                    0x08 => {
                        end.enabled &= !w.byte(0).unwrap_or(0);
                        end.enabled |= w.byte(1).unwrap_or(0) & 0x7f;
                    }
                    _ => {}
                }
                self.usb_flags();
                self.usb_kick();
            }
            _ => {}
        }
    }

    /// 48 MHz to a quarter of a percent: DS 32.5.3, USB 2.0 specification 7.1.11.
    fn usb_clock(&mut self) {
        let rate = self.rate(channel::USB);
        if !rate.on() {
            return self.clockless(BASE, channel::USB);
        }
        let hz = rate.hertz();
        if hz.abs_diff(48_000_000) > 120_000 {
            self.find(Severity::Error, "usb-clock", 0, |_| {
                format!(
                    "the USB block runs at {:.3} MHz and needs 48 MHz (DS 32.5.3)",
                    hz as f64 / 1e6
                )
            });
        }
    }

    // ---- descriptors in RAM: DS 32.13 to 32.15 --------------------------------

    fn bank(&mut self, n: usize, bank: u32) -> Option<Bank> {
        let at = self.usb.descriptors + 0x20 * n as u32 + 0x10 * bank;
        match (self.mem.read(at, 4), self.mem.read(at + 4, 4)) {
            (Ok(buffer), Ok(sizes)) => Some(Bank { at, buffer, sizes }),
            _ => {
                self.ram_error(at);
                None
            }
        }
    }

    fn ram_error(&mut self, at: u32) {
        self.usb.flags |= RAM_ERROR;
        self.find(Severity::Error, "usb-memory", at, |_| {
            format!("the USB block uses {at:#010x} for its packets, which is not RAM (DS 32.6.2.2)")
        });
    }

    fn store(&mut self, at: u32, data: &[u8]) {
        for (at, byte) in (at..).zip(data) {
            if self.mem.write(at, 1, *byte as u32).is_err() {
                return self.ram_error(at);
            }
        }
    }

    fn fetch(&mut self, at: u32, count: u32) -> Vec<u8> {
        let bytes: Vec<u8> = (at..at + count)
            .map_while(|at| self.mem.read(at, 1).ok())
            .map(|byte| byte as u8)
            .collect();
        if bytes.len() < count as usize {
            self.ram_error(at + bytes.len() as u32);
        }
        bytes
    }

    fn setup(&mut self, data: &[u8]) -> Rx {
        let end = &self.usb.endpoints[0];
        if end.config & 7 != CONTROL || end.flags & SETUP != 0 {
            return Rx::Silent;
        }
        let Some(bank) = self.bank(0, 0) else {
            return Rx::Silent;
        };
        self.store(bank.buffer, data);
        self.store(bank.at + 4, &(bank.sizes & !0x3fff | data.len() as u32).to_le_bytes());
        self.usb.control_b &= !NREPLY;
        let end = &mut self.usb.endpoints[0];
        end.status = TOGGLE[0] | TOGGLE[1] | CURRENT | READY[0];
        end.flags |= SETUP;
        Rx::Ack
    }

    fn receive(&mut self, n: usize, data: &[u8], second: bool) -> Rx {
        let end = &mut self.usb.endpoints[n];
        if !KINDS.contains(&(end.config & 7)) {
            return Rx::Silent;
        }
        if end.status & STALL[0] != 0 {
            end.flags |= STALLED[0];
            return Rx::Stall;
        }
        if (end.status & TOGGLE[0] != 0) != second {
            // A repeat: acknowledged and dropped.
            return Rx::Ack;
        }
        if end.status & READY[0] != 0 {
            end.flags |= FAILED[0];
            return Rx::Nak;
        }
        let Some(bank) = self.bank(n, 0) else {
            return Rx::Silent;
        };
        let taken = data.len().min(bank.size() as usize);
        let before = if bank.multi() == 0 { 0 } else { bank.count() };
        let count = before + taken as u32;
        self.store(bank.buffer + before, &data[..taken]);
        self.store(bank.at + 4, &(bank.sizes & !0x3fff | count & 0x3fff).to_le_bytes());
        let end = &mut self.usb.endpoints[n];
        end.status ^= TOGGLE[0];
        // The datasheet does not say that a short packet ends a long transfer; it is taken so.
        if count >= bank.multi() || (taken as u32) < bank.size() {
            end.status |= READY[0];
            end.flags |= COMPLETE[0];
        }
        Rx::Ack
    }

    fn transmit(&mut self, n: usize) -> Rx {
        let end = &mut self.usb.endpoints[n];
        if !KINDS.contains(&(end.config >> 4 & 7)) {
            return Rx::Silent;
        }
        if end.status & STALL[1] != 0 {
            end.flags |= STALLED[1];
            return Rx::Stall;
        }
        if end.status & READY[1] == 0 {
            end.flags |= FAILED[1];
            return Rx::Nak;
        }
        let Some(bank) = self.bank(n, 1) else {
            return Rx::Silent;
        };
        let left = bank.count().saturating_sub(bank.multi());
        let length = left.min(bank.size());
        let data = self.fetch(bank.buffer + bank.multi(), length);
        let done = length < bank.size() || length == left && !bank.zero_ends();
        // The count of bytes already sent is back at 0 after a transfer. DS 32.6.2.10 does not say
        // so, but Arduino's core never clears it between transfers.
        let sent = if done { 0 } else { bank.multi() + length };
        self.store(bank.at + 4, &(bank.sizes & !(0x3fff << 14) | sent << 14).to_le_bytes());
        let end = &mut self.usb.endpoints[n];
        let second = end.status & TOGGLE[1] != 0;
        end.status ^= TOGGLE[1];
        if done {
            end.status &= !READY[1];
            end.flags |= COMPLETE[1];
        }
        Rx::Data(data, Some(second))
    }
}

impl Device for Soc {
    fn transact(&mut self, address: u8, tx: Tx) -> Rx {
        let own = self.usb.address;
        let named = own & 0x7f == address as u32 && (address == 0 || own & ADDRESSED != 0);
        if !named || self.usb.control_b & NREPLY != 0 && !matches!(tx, Tx::Setup(_)) {
            return Rx::Silent;
        }
        let answer = match tx {
            Tx::Setup(data) => self.setup(&data),
            Tx::Out(n, data, second) => self.receive(n as usize & 7, &data, second),
            Tx::In(n) => self.transmit(n as usize & 7),
        };
        self.usb_flags();
        answer
    }

    fn bus_reset(&mut self, start: bool) {
        let usb = &mut self.usb;
        if start {
            usb.address = 0;
            for (n, end) in usb.endpoints.iter_mut().enumerate() {
                if n > 0 {
                    end.config = 0;
                }
                end.status &= !(STALL[0] | STALL[1]);
                (end.flags, end.enabled) = (0, 0);
            }
        } else {
            usb.flags |= END_OF_RESET;
        }
        self.usb_flags();
    }

    fn wants_frames(&self) -> bool {
        self.usb.enabled & SOF != 0
    }

    fn frame(&mut self) {
        self.usb.flags |= SOF;
        self.usb_flags();
    }
}
