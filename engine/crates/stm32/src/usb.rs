//! USB full-speed device interface of the F1 (packet memory, EPnR registers
//! whose status bits toggle).

use crate::bus::Bus;
use crate::data::Data;
use crate::part::Kind;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::usb_host::{Rx, Tx};

const VALID: u32 = 3;
const NAK: u32 = 2;
const STALL: u32 = 1;

pub struct Usb {
    present: bool,
    irq: Option<usize>,
    ep: [u32; 8],
    cntr: u32,
    istr: u32,
    daddr: u32,
    btable: u32,
    pma: [u16; 256],
}

impl Usb {
    pub fn new(d: &Data) -> Usb {
        Usb {
            present: d.base("USB").is_some(),
            irq: d.irq("USB_LP_CAN1_RX0"),
            ep: [0; 8],
            cntr: 3,
            istr: 0,
            daddr: 0,
            btable: 0,
            pma: [0; 256],
        }
    }
    fn table(&self, n: usize, k: usize) -> usize {
        (self.btable as usize / 2 + n * 4 + k) & 255
    }
    fn stat_rx(&self, n: usize) -> u32 {
        self.ep[n] >> 12 & 3
    }
    fn stat_tx(&self, n: usize) -> u32 {
        self.ep[n] >> 4 & 3
    }
    fn set_stat(&mut self, n: usize, rx: Option<u32>, tx: Option<u32>) {
        if let Some(s) = rx {
            self.ep[n] = self.ep[n] & !0x3000 | s << 12;
        }
        if let Some(s) = tx {
            self.ep[n] = self.ep[n] & !0x30 | s << 4;
        }
    }
    /// Store a received packet and its length for endpoint register `n`.
    fn store(&mut self, n: usize, d: &[u8]) -> bool {
        let at = self.pma[self.table(n, 2)] as usize / 2;
        let c = self.table(n, 3);
        let v = self.pma[c];
        let room = (v >> 10 & 31) as usize * if v >> 15 != 0 { 32 } else { 2 } + if v >> 15 != 0 { 32 } else { 0 };
        for (k, b) in d.chunks(2).enumerate().take(room.div_ceil(2)) {
            self.pma[(at + k) & 255] = b[0] as u16 | (b.get(1).copied().unwrap_or(0) as u16) << 8;
        }
        self.pma[c] = v & 0xfc00 | d.len().min(room) as u16;
        d.len() <= room
    }
    fn fetch(&self, n: usize) -> Vec<u8> {
        let at = self.pma[self.table(n, 0)] as usize / 2;
        let len = (self.pma[self.table(n, 1)] & 0x3ff) as usize;
        (0..len)
            .map(|k| (self.pma[(at + k / 2) & 255] >> (8 * (k & 1))) as u8)
            .collect()
    }
}

impl Bus {
    pub fn usb_reset_block(&mut self) {
        if self.usb.present {
            self.usb = Usb::new(self.d);
            self.fs_flags();
            self.usb_attach();
        }
    }
    /// The F1's USB is out of power-down and reset.
    pub fn fs_uses_ram(&self) -> bool {
        self.usb.present && self.usb.cntr & (USB_CNTR_PDWN | USB_CNTR_FRES) == 0 && self.is_on(Kind::Usb, 0)
    }
    fn fs_flags(&mut self) {
        let u = &mut self.usb;
        // CTR reports the lowest endpoint that has something to say.
        u.istr &= !(USB_ISTR_CTR | USB_ISTR_DIR | USB_ISTR_EP_ID);
        if let Some(n) = (0..8).find(|n| u.ep[*n] & 0x8080 != 0) {
            u.istr |= USB_ISTR_CTR | n as u32 | if u.ep[n] & 0x8000 != 0 { USB_ISTR_DIR } else { 0 };
        }
        let on = u.istr & u.cntr & 0xff00 != 0;
        if let Some(v) = u.irq {
            self.set_irq_from(v, 2, on);
        }
    }

    pub fn fs_pulled_up(&self) -> bool {
        // The pull-up on D+ is a resistor on the board; a computer notices the
        // device once the transceiver is on and out of reset.
        self.usb.present && self.usb.cntr & (USB_CNTR_PDWN | USB_CNTR_FRES) == 0 && self.is_on(Kind::Usb, 0)
    }
    pub fn fs_wants_sof(&self) -> bool {
        self.usb.cntr & USB_CNTR_SOFM != 0
    }
    pub fn fs_sof(&mut self) {
        self.usb.istr |= USB_ISTR_SOF;
        self.fs_flags();
    }
    pub fn fs_bus_reset(&mut self, start: bool) {
        if start {
            let u = &mut self.usb;
            u.ep = [0; 8];
            u.daddr = 0;
            u.istr |= USB_ISTR_RESET;
            if self.rcc.clk48 != 48_000_000 {
                let hz = self.rcc.clk48;
                self.find(
                    Severity::Error,
                    "usb-clock",
                    0,
                    "RM0008 23.4.2: the USB needs 48 MHz",
                    |_| format!("the USB peripheral is clocked at {:.3} MHz", hz as f64 / 1e6),
                );
            }
            self.fs_flags();
        }
    }

    pub fn fs_xact(&mut self, address: u8, tx: Tx) -> Rx {
        let addr = address as u32;
        let u = &mut self.usb;
        if u.daddr & USB_DADDR_EF == 0 || u.daddr & 0x7f != addr {
            return Rx::Silent;
        }
        let find = |u: &Usb, ep: u32, dir: u32| (0..8).find(|n| u.ep[*n] & 15 == ep && u.ep[*n] >> dir & 3 != 0);
        let r = match tx {
            Tx::Setup(d) => {
                let Some(n) = find(u, 0, 12).filter(|n| u.ep[*n] & 0x600 == 0x200) else {
                    return Rx::Silent;
                };
                u.store(n, &d);
                // Both directions go to NAK, and data starts with DATA1.
                u.set_stat(n, Some(NAK), Some(NAK));
                u.ep[n] |= 0x8000 | 0x0800 | 0x4000 | 0x0040;
                Rx::Ack
            }
            Tx::Out(ep, d, pid) => {
                let Some(n) = find(u, ep as u32, 12) else {
                    return Rx::Silent;
                };
                match u.stat_rx(n) {
                    VALID => {
                        if (u.ep[n] >> 14 & 1 != 0) != pid {
                            // A repeat: acknowledged and dropped.
                            return Rx::Ack;
                        }
                        if !u.store(n, &d) {
                            u.istr |= USB_ISTR_PMAOVR;
                        }
                        u.set_stat(n, Some(NAK), None);
                        u.ep[n] = (u.ep[n] ^ 0x4000) & !0x0800 | 0x8000;
                        Rx::Ack
                    }
                    STALL => Rx::Stall,
                    _ => Rx::Nak,
                }
            }
            Tx::In(ep) => {
                let Some(n) = find(u, ep as u32, 4) else {
                    return Rx::Silent;
                };
                match u.stat_tx(n) {
                    VALID => {
                        let d = u.fetch(n);
                        let pid = u.ep[n] >> 6 & 1 != 0;
                        u.set_stat(n, None, Some(NAK));
                        u.ep[n] = u.ep[n] ^ 0x40 | 0x80;
                        Rx::Data(d, Some(pid))
                    }
                    STALL => Rx::Stall,
                    _ => Rx::Nak,
                }
            }
        };
        self.fs_flags();
        r
    }

    pub fn usb_read(&mut self, off: u32) -> Option<u32> {
        let frame = (self.ps() / silicon::time::MS) as u32 & 0x7ff;
        let u = &self.usb;
        Some(match off {
            0x00..=0x1c if off & 3 == 0 => u.ep[off as usize / 4],
            0x40 => u.cntr,
            0x44 => u.istr,
            // Lines idle at J, locked to the host's frames.
            0x48 => frame | if self.host.running() { 0x2000 } else { 0 } | 0x8000,
            0x4c => u.daddr,
            0x50 => u.btable,
            _ => return None,
        })
    }

    pub fn usb_write(&mut self, off: u32, v: u32) -> bool {
        let u = &mut self.usb;
        match off {
            0x00..=0x1c if off & 3 == 0 => {
                let n = off as usize / 4;
                let old = u.ep[n];
                // Toggle bits change where 1 is written, CTR bits clear where 0
                // is written, the rest is plain.
                const T: u32 = 0x7070;
                let toggled = (old ^ v) & T;
                let ctr = old & v & 0x8080;
                u.ep[n] = toggled | ctr | v & 0x070f | old & 0x0800 & if ctr & 0x8000 != 0 { !0 } else { 0 };
                if v & 0x0100 != 0 && v & 0x600 == 0 {
                    self.find(Severity::Warning, "unmodelled-register", 0x300 + n as u32, "not modelled", |_| format!("USB endpoint {n} is set to double-buffered bulk; this model treats it as single-buffered"));
                }
                self.fs_flags();
                self.usb_kick();
            }
            0x40 => {
                let old = u.cntr;
                u.cntr = v & 0xff1f;
                if v & USB_CNTR_FRES != 0 && old & USB_CNTR_FRES == 0 {
                    u.ep = [0; 8];
                    u.daddr = 0;
                }
                self.fs_flags();
                self.usb_attach();
                self.usb_host_arm();
                self.can_usb_shared();
            }
            0x44 => {
                u.istr &= v | 0x801f;
                self.fs_flags();
            }
            0x48 => {}
            0x4c => {
                u.daddr = v & 0xff;
                self.usb_kick();
            }
            0x50 => u.btable = v & 0xfff8,
            _ => return false,
        }
        true
    }

    /// Packet memory: 16-bit words, one per 32-bit address step.
    pub fn pma_read(&mut self, off: u32) -> Option<u32> {
        (off < 0x400).then(|| self.usb.pma[off as usize / 4] as u32)
    }
    pub fn pma_write(&mut self, off: u32, v: u32) -> bool {
        if off < 0x400 {
            self.usb.pma[off as usize / 4] = v as u16;
        }
        off < 0x400
    }
}
