//! The USB controller in device mode: its registers, the buffers in its 4 KB of dual-port RAM
//! and the interrupts. The computer at the other end of the cable is in `usb_host.rs`.
//! Datasheet 4.1.

use crate::registers::{id, irq, usb};
use crate::soc::{Soc, Source, USB_RAM};
use crate::usb_host::Host;
use silicon::chip::{Finding, Severity};
use silicon::time::{Ps, US};

// Bits of SIE_STATUS
const VBUS_DETECTED: u32 = 1;
const LINE_J: u32 = 1 << 2;
const SUSPENDED: u32 = 1 << 4;
const CONNECTED: u32 = 1 << 16;
pub const SETUP_RECEIVED: u32 = 1 << 17;
const TRANS_COMPLETE: u32 = 1 << 18;
pub const BUS_RESET: u32 = 1 << 19;
const ACK_RECEIVED: u32 = 1 << 30;
const DATA_SEQ_ERROR: u32 = 1 << 31;

// Bits of an endpoint control word and of one half of a buffer control word, datasheet 4.1.2.5
const ENDPOINT_ENABLE: u32 = 1 << 31;
const DOUBLE_BUFFERED: u32 = 1 << 30;
const INTERRUPT_EACH: u32 = 1 << 29;
const INTERRUPT_PAIR: u32 = 1 << 28;
const FULL: u32 = 1 << 15;
const LAST: u32 = 1 << 14;
const DATA1: u32 = 1 << 13;
const STALL: u32 = 1 << 11;
const AVAILABLE: u32 = 1 << 10;
const LENGTH: u32 = 0x3FF;

/// Where the buffer control words and the buffer of endpoint 0 are in the RAM.
const BUFFER_CONTROL: u32 = 0x80;
const ENDPOINT0_BUFFER: u32 = 0x100;

/// Key of the null write in doubt, apart from the pages of the ROM.
const DOUBT: u32 = !0;
/// The two writes are a few dozen instructions apart, a part of them possibly fetched from
/// flash: an ample guess.
const DOUBT_FOR: Ps = 10 * US;

#[derive(Default)]
pub struct Usb {
    /// The number of the frame.
    pub(crate) frame: u32,
    /// A frame began since SOF_RD was last read.
    pub(crate) frame_interrupt: bool,
    /// The buffer used next, per endpoint: IN in bits 0 to 15, OUT in 16 to 31.
    pub(crate) next_buffer: u32,
    pub(crate) host: Host,
    /// What the device has sent over its serial port and nobody has fetched.
    pub(crate) received: Vec<u8>,
    /// When null writes were made that may still turn out to be TinyUSB's.
    doubts: Vec<Ps>,
}

impl Soc {
    fn usb_register(&self, offset: u32) -> u32 {
        self.value(id::USB, offset)
    }

    fn usb_set(&mut self, offset: u32, bits: u32) {
        let value = self.usb_register(offset);
        self.set_value(id::USB, offset, value | bits);
    }

    /// Sets bits of SIE_STATUS.
    pub(crate) fn usb_status(&mut self, bits: u32) {
        self.usb_set(usb::SIE_STATUS, bits);
    }

    pub(crate) fn usb_ram(&self, offset: u32, size: u32) -> u32 {
        self.mem.read(USB_RAM + (offset & 0xFFF), size).unwrap_or(0)
    }

    pub(crate) fn set_usb_ram(&mut self, offset: u32, size: u32, value: u32) {
        let written = self.mem.write(USB_RAM + (offset & 0xFFF), size, value);
        written.expect("the offset is inside the RAM");
    }

    /// INTR follows what is pending; the interrupt follows INTR, INTE and INTF.
    pub(crate) fn usb_interrupts(&mut self) {
        let status = self.usb_register(usb::SIE_STATUS);
        let bit = |on: bool, n: u32| (on as u32) << n;
        let raw = bit(status & TRANS_COMPLETE != 0, 3)
            | bit(self.usb_register(usb::BUFF_STATUS) != 0, 4)
            | bit(status & DATA_SEQ_ERROR != 0, 5)
            | bit(status & BUS_RESET != 0, 12)
            | bit(status & SETUP_RECEIVED != 0, 16)
            | bit(self.usb.frame_interrupt, 17)
            | bit(self.usb_register(usb::EP_ABORT_DONE) != 0, 18)
            | bit(self.usb_register(usb::EP_STATUS_STALL_NAK) != 0, 19);
        let pending = raw & self.usb_register(usb::INTE) | self.usb_register(usb::INTF);
        self.set_value(id::USB, usb::INTR, raw);
        self.set_value(id::USB, usb::INTS, pending);
        self.set_line(irq::USBCTRL_IRQ, pending != 0);
    }

    /// VBUS is seen on a pad, unless USB_PWR says what to see.
    fn usb_vbus(&self) -> bool {
        let power = self.usb_register(usb::USB_PWR);
        if power & 1 << 3 != 0 {
            power & 1 << 2 != 0
        } else {
            self.usb_vbus_pad()
        }
    }

    /// The pull-up on D+ is visible on the cable: MAIN_CTRL enables device mode, SIE_CTRL
    /// switches the pull-up on, USB_MUXING connects the PHY.
    pub(crate) fn usb_pulled_up(&self) -> bool {
        self.usb_register(usb::MAIN_CTRL) & 3 == 1
            && self.usb_register(usb::SIE_CTRL) & 1 << 16 != 0
            && self.usb_register(usb::USB_MUXING) & 5 != 0
            && self.usb_vbus()
    }

    pub fn read_usb(&mut self, offset: u32) -> Option<u32> {
        Some(match offset {
            usb::SOF_RD => {
                self.usb.frame_interrupt = false;
                self.usb_interrupts();
                self.usb.frame & 0x7FF
            }
            usb::SIE_STATUS => {
                let up = self.usb_pulled_up();
                self.usb_register(offset)
                    | if self.usb_vbus() { VBUS_DETECTED } else { 0 }
                    | if up { LINE_J } else { SUSPENDED }
                    | if self.usb.host.connected() { CONNECTED } else { 0 }
            }
            _ => return None,
        })
    }

    /// `value` is stored already.
    pub fn write_usb(&mut self, offset: u32, value: u32) {
        match offset {
            // A buffer that is handled needs no word on which half it was.
            usb::BUFF_STATUS => {
                let which = self.usb_register(usb::BUFF_CPU_SHOULD_HANDLE);
                let left = which & self.usb_register(usb::BUFF_STATUS);
                self.set_value(id::USB, usb::BUFF_CPU_SHOULD_HANDLE, left);
            }
            usb::EP_ABORT => self.usb_set(usb::EP_ABORT_DONE, value),
            usb::MAIN_CTRL if value & 2 != 0 => {
                self.note(Severity::Warning, "usb-host-mode", 0, || {
                    "the USB controller is switched to host mode; only device mode is simulated, no device will answer"
                        .into()
                });
            }
            _ => {}
        }
        self.usb_cable();
        self.usb_interrupts();
        self.usb_kick();
    }

    /// The program or the DMA wrote into the RAM; a buffer may be ready now.
    pub fn usb_ram_written(&mut self, offset: u32) {
        if offset & 0xFF8 == BUFFER_CONTROL {
            self.usb_control_transfer();
        }
        if (BUFFER_CONTROL..ENDPOINT0_BUFFER).contains(&offset) {
            self.usb_kick();
        }
    }

    /// The controller starts over and the computer sees the device disappear. The RAM stays.
    pub fn reset_usb(&mut self) {
        let old = std::mem::take(&mut self.usb);
        self.usb = Usb {
            frame: old.frame,
            received: old.received,
            doubts: old.doubts,
            host: Host::keeping(old.host),
            ..Usb::default()
        };
        self.usb_interrupts();
        self.arm(Source::Usb, silicon::time::NEVER);
    }

    // The device's side of a packet

    fn endpoint_control(&self, endpoint: u8, out: bool) -> u32 {
        if endpoint == 0 {
            // It has no control word: SIE_CTRL says how it is buffered and when it interrupts.
            ENDPOINT_ENABLE | self.usb_register(usb::SIE_CTRL) & (DOUBLE_BUFFERED | INTERRUPT_EACH | INTERRUPT_PAIR)
        } else {
            self.usb_ram(8 * endpoint as u32 + 4 * out as u32, 4)
        }
    }

    /// The buffer control word of an endpoint: its place, the half in use, and which that is.
    fn buffer(&self, endpoint: u8, out: bool) -> (u32, u32, u32) {
        let at = BUFFER_CONTROL + 8 * endpoint as u32 + 4 * out as u32;
        let which = if self.endpoint_control(endpoint, out) & DOUBLE_BUFFERED != 0 {
            self.usb.next_buffer >> (endpoint as u32 + 16 * out as u32) & 1
        } else {
            0
        };
        (at, self.usb_ram(at, 4) >> (16 * which) & 0xFFFF, which)
    }

    /// What the endpoint would answer: `Some(true)` data, `Some(false)` STALL, `None` NAK.
    pub(crate) fn usb_ready(&self, endpoint: u8, out: bool) -> Option<bool> {
        if self.endpoint_control(endpoint, out) & ENDPOINT_ENABLE == 0 {
            return None;
        }
        let (_, buffer, _) = self.buffer(endpoint, out);
        // Endpoint 0 stalls only if EP_STALL_ARM agrees.
        let armed = endpoint != 0 || self.usb_register(usb::EP_STALL_ARM) >> out as u32 & 1 != 0;
        if buffer & STALL != 0 && armed {
            return Some(false);
        }
        (buffer & AVAILABLE != 0 && (buffer & FULL != 0) != out).then_some(true)
    }

    /// Bytes the endpoint has ready to send.
    pub(crate) fn usb_waiting(&self, endpoint: u8) -> usize {
        (self.buffer(endpoint, false).1 & LENGTH) as usize
    }

    /// Where the data of a buffer begins in the RAM.
    fn buffer_data(&self, endpoint: u8, out: bool, which: u32) -> u32 {
        let base = if endpoint == 0 {
            ENDPOINT0_BUFFER
        } else {
            self.endpoint_control(endpoint, out) & 0xFFC0
        };
        base + 64 * which
    }

    /// One packet is through: the buffer goes back to the program.
    fn finish_buffer(&mut self, endpoint: u8, out: bool, set: u32) {
        let (at, buffer, which) = self.buffer(endpoint, out);
        let last = buffer & LAST != 0;
        let cleared = AVAILABLE | FULL | if out { LENGTH } else { 0 };
        let half = buffer & !cleared | set;
        let word = self.usb_ram(at, 4) & !(0xFFFF << (16 * which)) | half << (16 * which);
        self.set_usb_ram(at, 4, word);
        let control = self.endpoint_control(endpoint, out);
        let double = control & DOUBLE_BUFFERED != 0;
        let n = 2 * endpoint as u32 + out as u32;
        if double {
            self.usb.next_buffer ^= 1 << (endpoint as u32 + 16 * out as u32);
        }
        if control & INTERRUPT_EACH != 0 || control & INTERRUPT_PAIR != 0 && double && (which == 1 || last) {
            self.usb_set(usb::BUFF_STATUS, 1 << n);
            let halves = self.usb_register(usb::BUFF_CPU_SHOULD_HANDLE) & !(1 << n) | which << n;
            self.set_value(id::USB, usb::BUFF_CPU_SHOULD_HANDLE, halves);
        }
        self.usb_status(ACK_RECEIVED | if last { TRANS_COMPLETE } else { 0 });
    }

    /// The host reads one packet. `None`: it has the wrong data toggle and is dropped as a
    /// repeat of the one before.
    pub(crate) fn usb_take(&mut self, endpoint: u8, data1: bool) -> Option<Vec<u8>> {
        let (_, buffer, which) = self.buffer(endpoint, false);
        let from = self.buffer_data(endpoint, false, which);
        let data = (0..buffer & LENGTH).map(|i| self.usb_ram(from + i, 1) as u8).collect();
        self.finish_buffer(endpoint, false, 0);
        if (buffer & DATA1 != 0) != data1 {
            self.note(Severity::Warning, "usb-data-toggle", endpoint as u32, || {
                format!("USB endpoint {endpoint} IN sent a packet with the wrong DATA0/DATA1 toggle; the host drops it (USB 2.0, 8.6)")
            });
            return None;
        }
        Some(data)
    }

    /// The host sends one packet.
    pub(crate) fn usb_give(&mut self, endpoint: u8, data: &[u8], data1: bool) {
        let (_, buffer, which) = self.buffer(endpoint, true);
        if (buffer & DATA1 != 0) != data1 {
            self.usb_status(DATA_SEQ_ERROR);
            self.note(Severity::Warning, "usb-data-toggle", 0x80 | endpoint as u32, || {
                format!("USB endpoint {endpoint} OUT expected the other DATA0/DATA1 toggle; the packet is dropped (SIE_STATUS.DATA_SEQ_ERROR)")
            });
            return;
        }
        let to = self.buffer_data(endpoint, true, which);
        for (i, &byte) in data.iter().enumerate() {
            self.set_usb_ram(to + i as u32, 1, byte as u32);
        }
        self.finish_buffer(endpoint, true, FULL | data.len() as u32);
    }

    // TinyUSB's null write

    /// Endpoint 0 of TinyUSB has no control word: `dcd_rp2040.c` gives it a null pointer for
    /// one, and `hw_endpoint_start_next_buffer` writes there on every control transfer, the
    /// word it read with three bits set anew. A real chip's ROM ignores it. The function's next
    /// step is always the buffer control of endpoint 0, so the finding waits for that and is
    /// dropped when it comes: the last one only. Another null write shortly before it is
    /// somebody else's. Returns whether this write is such a one.
    pub fn usb_null_write(&mut self, address: u32, size: u32, value: u32) -> bool {
        let word = self.mem.read(0, 4).unwrap_or(0);
        let patterns = [word & !(5 << 28) | 1 << 29, word & !(1 << 29) | 5 << 28];
        if address != 0 || size != 4 || !patterns.contains(&value) {
            return false;
        }
        self.settle_doubts();
        if !self.silent && !self.noted("write-to-rom", DOUBT) {
            let message = "write to 0x00000000 in the boot ROM, probably through a null pointer: ignored";
            let finding = Finding::new(self.time(), Severity::Warning, "write-to-rom", message);
            self.findings.push(finding);
            self.usb.doubts.push(self.time());
        }
        true
    }

    /// The first null write that nothing has explained in time stands, once.
    fn settle_doubts(&mut self) {
        let Some(&first) = self.usb.doubts.first() else {
            return;
        };
        if self.time() > first + DOUBT_FOR {
            self.usb.doubts.remove(0);
            for t in std::mem::take(&mut self.usb.doubts) {
                self.findings.retain(|f| f.code != "write-to-rom" || f.t != t);
            }
            self.set_noted("write-to-rom", DOUBT);
        }
    }

    /// Software writes the buffer control of endpoint 0.
    fn usb_control_transfer(&mut self) {
        self.settle_doubts();
        if let Some(t) = self.usb.doubts.pop() {
            self.findings.retain(|f| f.code != "write-to-rom" || f.t != t);
        }
    }

    /// What was found since the last call, without what is still in doubt.
    pub fn take_findings(&mut self) -> Vec<Finding> {
        self.settle_doubts();
        if self.findings.is_empty() {
            return Vec::new();
        }
        let doubts = &self.usb.doubts;
        let (wait, sure) = std::mem::take(&mut self.findings)
            .into_iter()
            .partition(|f| f.code == "write-to-rom" && doubts.contains(&f.t));
        self.findings = wait;
        sure
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{resets, BLOCKS};

    #[test]
    fn a_double_buffer_is_sent_half_by_half() {
        let mut soc = Soc::new(&[], Some(12_000_000), 0);
        soc.set_value(id::RESETS, resets::RESET, 0);
        // Endpoint 1 IN with its data from 0x180 on
        let control = ENDPOINT_ENABLE | DOUBLE_BUFFERED | INTERRUPT_EACH | 0x180;
        soc.store(0, USB_RAM + 8, 4, control).unwrap();
        for (i, byte) in b"ab".iter().enumerate() {
            soc.store(0, USB_RAM + 0x180 + i as u32, 1, *byte as u32).unwrap();
        }
        soc.store(0, USB_RAM + 0x1C0, 1, b'c' as u32).unwrap();
        let halves = (FULL | AVAILABLE | 2) | (FULL | LAST | DATA1 | AVAILABLE | 1) << 16;
        soc.store(0, USB_RAM + BUFFER_CONTROL + 8, 4, halves).unwrap();

        assert_eq!(soc.usb_ready(1, false), Some(true));
        assert_eq!(soc.usb_take(1, false).unwrap(), b"ab");
        let handled = |soc: &Soc| {
            let which = soc.usb_register(usb::BUFF_CPU_SHOULD_HANDLE);
            (soc.usb_register(usb::BUFF_STATUS), which)
        };
        assert_eq!(handled(&soc), (1 << 2, 0));
        let status = |soc: &Soc| soc.usb_register(usb::SIE_STATUS) & (ACK_RECEIVED | TRANS_COMPLETE);
        assert_eq!(status(&soc), ACK_RECEIVED);
        assert_eq!(soc.usb_take(1, true).unwrap(), b"c");
        assert_eq!(handled(&soc), (1 << 2, 1 << 2));
        assert_eq!(status(&soc), ACK_RECEIVED | TRANS_COMPLETE);
        // Both halves belong to the program again, with their lengths.
        assert_eq!(soc.usb_ram(BUFFER_CONTROL + 8, 4), 2 | (LAST | DATA1 | 1) << 16);
        assert_eq!(soc.usb_ready(1, false), None);

        // A half that is handled is acknowledged with a one.
        let register = BLOCKS[id::USB].base + usb::BUFF_STATUS;
        soc.store(0, register, 4, 1 << 2).unwrap();
        assert_eq!(handled(&soc), (0, 0));
    }
}
