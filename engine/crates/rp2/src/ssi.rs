//! The flash controller (Synopsys DW_apb_ssi) and the cache in front of it. The flash can be read
//! like memory only while the controller and the flash chip agree on how to read; at any other
//! time an access fails, so that code running from flash at the wrong moment is noticed.

use crate::dma::request;
use crate::registers::{id, io_qspi, ssi, xip_ctrl};
use crate::soc::{Soc, Source, FLASH};
use silicon::chip::Severity;
use silicon::mem::Fault;
use silicon::time::NEVER;
use std::collections::VecDeque;

const DEPTH: usize = 16;
const DR_LAST: u32 = 0xEC;

// Interrupt bits
const TX_EMPTY: u32 = 1;
const TX_OVERFLOW: u32 = 1 << 1;
const RX_UNDERFLOW: u32 = 1 << 2;
const RX_OVERFLOW: u32 = 1 << 3;
const RX_FULL: u32 = 1 << 4;

pub struct Ssi {
    /// Received frames, with the cycle in which each is complete.
    rx: VecDeque<(u64, u32)>,
    /// Cycles in which frames leave the transmit FIFO.
    tx: VecDeque<u64>,
    /// End of the last frame.
    end: u64,
    /// Words of a dual or quad read so far: the command, then the address.
    head: Vec<u32>,
    /// The rest of a running read: address, `None` for nonsense, and frames.
    rest: Option<(Option<u32>, u32)>,
    errors: u32,
    /// Why the flash cannot be read like memory.
    pub(crate) blocked: Option<&'static str>,
    /// Words the cache's own streaming still has to give, and those it holds.
    stream: VecDeque<u32>,
}

impl Ssi {
    pub fn new() -> Ssi {
        Ssi {
            rx: VecDeque::new(),
            tx: VecDeque::new(),
            end: 0,
            head: Vec::new(),
            rest: None,
            errors: 0,
            blocked: None,
            stream: VecDeque::new(),
        }
    }

    fn received(&self, now: u64) -> usize {
        self.rx.iter().take_while(|frame| frame.0 <= now).count()
    }
}

impl Soc {
    fn ssi_value(&self, offset: u32) -> u32 {
        self.value(id::SSI, offset)
    }

    /// Cycles of clk_sys for a number of clocks on the bus.
    fn bus_clocks(&self, clocks: u32) -> u64 {
        clocks as u64 * (self.ssi_value(ssi::BAUDR) & 0xFFFE).max(2) as u64
    }

    /// Data lines in use: 1, 2 or 4.
    fn data_lines(&self) -> u32 {
        1 << (self.ssi_value(ssi::CTRLR0) >> 21 & 3).min(2)
    }

    fn frame_bits(&self) -> u32 {
        (self.ssi_value(ssi::CTRLR0) >> 16 & 31) + 1
    }

    /// How software overrides the select pad: 0 not at all, 2 low, 3 high.
    fn select_override(&self) -> u32 {
        self.value(id::IO_QSPI, io_qspi::GPIO_QSPI_SS_CTRL) >> 8 & 3
    }

    fn selected(&self, transfer: bool) -> bool {
        match self.select_override() {
            0 => transfer,
            1 => !transfer,
            forced => forced == 2,
        }
    }

    pub fn reset_ssi(&mut self) {
        self.ssi = Ssi::new();
        self.window_changed();
    }

    fn why_blocked(&self) -> Option<&'static str> {
        if self.flash.size == 0 {
            return Some("no flash chip is fitted");
        }
        if self.flash.busy_until > self.time() {
            return Some("the flash is busy erasing or programming");
        }
        if self.ssi_value(ssi::SSIENR) & 1 == 0 {
            return Some("the flash controller is off (SSIENR = 0)");
        }
        if self.select_override() != 0 {
            return Some("software holds the flash's select line");
        }
        if !self.pins.flash_connected() {
            return Some("the QSPI pads do not belong to the flash controller");
        }
        let control = self.ssi_value(ssi::SPI_CTRLR0);
        let command = match control >> 8 & 3 {
            0 => None,
            2 => Some((control >> 24) as u8),
            _ => return Some("the flash controller uses a command length the flash does not know"),
        };
        let (bits, wait, lines) = ((control >> 2 & 15) * 4, control >> 11 & 31, self.data_lines());
        let reads_eeprom = self.ssi_value(ssi::CTRLR0) >> 8 & 3 == 3;
        if lines > 1 && !reads_eeprom || !self.flash.understands(command, control >> 24, bits, wait, lines) {
            return Some("the flash controller and the flash chip are in different read modes");
        }
        None
    }

    /// Looks again whether the flash can be read like memory.
    pub fn window_changed(&mut self) {
        self.ssi.blocked = self.why_blocked();
        let busy_until = self.flash.busy_until;
        let busy = busy_until > self.time();
        self.arm(Source::Flash, if busy { busy_until } else { NEVER });
    }

    pub fn flash_visible(&mut self, address: u32) -> Result<(), Fault> {
        let Some(reason) = self.ssi.blocked else {
            return Ok(());
        };
        self.note(Severity::Error, "flash-not-readable", address >> 12, || {
            format!("access to flash at {address:#010x}, but {reason}")
        });
        Err(Fault::Unmapped)
    }

    /// Software moved the select pad.
    pub fn select_moved(&mut self) {
        let (on, now) = (self.selected(false), self.time());
        self.flash.select(on, &mut self.mem, now);
        self.window_changed();
    }

    /// One frame over the single data lines, whole bytes only.
    fn exchange(&mut self, word: u32, keep: bool) {
        let (bits, time) = (self.frame_bits(), self.time());
        if !self.selected(false) {
            // The controller's own select is released when it runs out of frames.
            if self.ssi.end <= self.now {
                self.flash.select(false, &mut self.mem, time);
            }
            self.flash.select(self.selected(true), &mut self.mem, time);
        }
        let mut answer = 0;
        for i in (0..bits.div_ceil(8)).rev() {
            let byte = self.flash.exchange(&self.mem, (word >> (8 * i)) as u8, time);
            answer = answer << 8 | byte as u32;
        }
        self.ssi.end = self.ssi.end.max(self.now) + self.bus_clocks(bits);
        if !keep {
            return;
        }
        if self.ssi.received(self.now) >= DEPTH {
            self.ssi.errors |= RX_OVERFLOW;
        } else {
            self.ssi.rx.push_back((self.ssi.end, answer));
        }
    }

    fn send(&mut self, word: u32) {
        if self.ssi_value(ssi::SSIENR) & 1 == 0 || self.ssi_value(ssi::SER) & 1 == 0 {
            return;
        }
        let now = self.now;
        self.ssi.tx.retain(|&leaves| leaves > now);
        if self.ssi.tx.len() >= DEPTH {
            self.ssi.errors |= TX_OVERFLOW;
            return;
        }
        if self.data_lines() > 1 {
            return self.send_wide(word);
        }
        let frames = self.ssi_value(ssi::CTRLR1) + 1;
        match self.ssi_value(ssi::CTRLR0) >> 8 & 3 {
            // Receive only, or a read with the command in front: the transfer runs by itself.
            mode @ 2..=3 => {
                if mode == 3 {
                    self.exchange(word, false);
                }
                (0..frames).for_each(|_| self.exchange(0, true));
            }
            mode => {
                self.exchange(word, mode == 0);
                let leaves = self.ssi.end - self.bus_clocks(self.frame_bits());
                self.ssi.tx.push_back(leaves);
            }
        }
    }

    /// Command and address of a read over two or four lines.
    fn send_wide(&mut self, word: u32) {
        let control = self.ssi_value(ssi::SPI_CTRLR0);
        let (has_command, bits, wait) = (control >> 8 & 3 != 0, (control >> 2 & 15) * 4, control >> 11 & 31);
        self.ssi.head.push(word);
        if self.ssi.head.len() < has_command as usize + (bits != 0) as usize {
            return;
        }
        let head = std::mem::take(&mut self.ssi.head);
        let command = has_command.then(|| head[0] as u8);
        let address = if bits != 0 { head[head.len() - 1] } else { 0 };
        let lines = self.data_lines();
        let from = self.flash.read_wide(command, address, bits, wait, lines, self.time());
        // TRANS_TYPE: how many of the two parts already use all lines.
        let (command_lines, address_lines) = match control & 3 {
            0 => (1, 1),
            1 => (1, lines),
            _ => (lines, lines),
        };
        let clocks = if has_command { 8 / command_lines } else { 0 } + bits / address_lines + wait;
        self.ssi.end = self.ssi.end.max(self.now) + self.bus_clocks(clocks);
        self.ssi.rest = Some((from, self.ssi_value(ssi::CTRLR1) + 1));
        self.go_on_reading();
    }

    /// Frames of a running read arrive as long as there is room; then the bus clock stops.
    fn go_on_reading(&mut self) {
        let Some((mut from, mut left)) = self.ssi.rest else {
            return;
        };
        let (bits, lines) = (self.frame_bits(), self.data_lines());
        let bytes = bits.div_ceil(8);
        while left != 0 && self.ssi.rx.len() < DEPTH {
            self.ssi.end = self.ssi.end.max(self.now) + self.bus_clocks(bits / lines);
            let word = (0..bytes).fold(0u32, |word, i| {
                let address = from.map(|from| FLASH + (from.wrapping_add(i) & (self.flash.size - 1)));
                let byte = address.and_then(|address| self.mem.read(address, 1).ok());
                word << 8 | byte.unwrap_or(0xFF)
            });
            from = from.map(|from| from.wrapping_add(bytes));
            self.ssi.rx.push_back((self.ssi.end, word));
            left -= 1;
        }
        self.ssi.rest = (left != 0).then_some((from, left));
    }

    fn ssi_interrupts(&self) -> u32 {
        let (sent, received) = (self.ssi.tx.len() as u32, self.ssi.received(self.now) as u32);
        let mut raw = self.ssi.errors;
        if sent <= self.ssi_value(ssi::TXFTLR) {
            raw |= TX_EMPTY;
        }
        if received > self.ssi_value(ssi::RXFTLR) {
            raw |= RX_FULL;
        }
        raw
    }

    pub fn read_ssi(&mut self, offset: u32) -> Option<u32> {
        let now = self.now;
        self.ssi.tx.retain(|&leaves| leaves > now);
        let (sent, received) = (self.ssi.tx.len(), self.ssi.received(now));
        Some(match offset {
            ssi::TXFLR => sent as u32,
            ssi::RXFLR => received as u32,
            ssi::SR => {
                let busy = self.ssi.end > now || self.ssi.rest.is_some();
                busy as u32
                    | ((sent < DEPTH) as u32) << 1
                    | ((sent == 0) as u32) << 2
                    | ((received != 0) as u32) << 3
                    | ((received >= DEPTH) as u32) << 4
            }
            ssi::ISR => self.ssi_interrupts() & self.ssi_value(ssi::IMR),
            ssi::RISR => self.ssi_interrupts(),
            ssi::TXOICR | ssi::RXOICR | ssi::RXUICR | ssi::MSTICR | ssi::ICR => {
                let which = match offset {
                    ssi::TXOICR => TX_OVERFLOW,
                    ssi::RXOICR => RX_OVERFLOW,
                    ssi::RXUICR => RX_UNDERFLOW,
                    ssi::MSTICR => 0,
                    _ => TX_OVERFLOW | RX_OVERFLOW | RX_UNDERFLOW,
                };
                let was = self.ssi.errors & which != 0;
                self.ssi.errors &= !which;
                was as u32
            }
            ssi::DR0..=DR_LAST => {
                if received == 0 {
                    self.ssi.errors |= RX_UNDERFLOW;
                    return Some(0);
                }
                let frame = self.ssi.rx.pop_front();
                self.go_on_reading();
                frame.map_or(0, |frame| frame.1)
            }
            _ => return None,
        })
    }

    pub fn write_ssi(&mut self, offset: u32, value: u32) {
        match offset {
            ssi::DR0..=DR_LAST => return self.send(value),
            ssi::SSIENR if value & 1 == 0 => {
                let end = self.ssi.end.min(self.now);
                self.ssi.rx.clear();
                self.ssi.tx.clear();
                self.ssi.head.clear();
                (self.ssi.rest, self.ssi.end) = (None, end);
            }
            _ => {}
        }
        if self.ssi.end <= self.now && !self.selected(false) {
            let time = self.time();
            self.flash.select(false, &mut self.mem, time);
        }
        self.window_changed();
    }

    /// The cycle in which a request to the DMA is there, `u64::MAX` if nothing leads to it yet.
    pub fn flash_requests(&self, source: u32) -> u64 {
        let enabled = |bit: u32| self.ssi_value(ssi::DMACR) & bit != 0 && self.ssi_value(ssi::SSIENR) & 1 != 0;
        match source {
            request::XIP_STREAM if !self.ssi.stream.is_empty() => 0,
            request::SSI_TX if enabled(2) => {
                let level = self.ssi_value(ssi::DMATDLR) as usize;
                let waiting = self.ssi.tx.iter().filter(|&&leaves| leaves > self.now).count();
                let place = (self.ssi.tx.len() - waiting) + waiting.saturating_sub(level);
                if waiting <= level {
                    0
                } else {
                    self.ssi.tx[place - 1]
                }
            }
            request::SSI_RX if enabled(1) => {
                let level = self.ssi_value(ssi::DMARDLR) as usize;
                self.ssi.rx.get(level).map_or(u64::MAX, |frame| frame.0)
            }
            _ => u64::MAX,
        }
    }

    // The cache: its control register, and the stream that copies flash in the background

    pub fn read_cache(&mut self, offset: u32) -> Option<u32> {
        Some(match offset {
            // Waits for the flush, which is over at once here.
            xip_ctrl::FLUSH => 0,
            xip_ctrl::STAT => {
                let held = self.ssi.stream.len();
                1 | ((held == 0) as u32) << 1 | ((held == 2) as u32) << 2
            }
            xip_ctrl::STREAM_FIFO => {
                let word = self.ssi.stream.pop_front().unwrap_or(0);
                self.refill_stream();
                word
            }
            _ => return None,
        })
    }

    pub fn write_cache(&mut self, offset: u32) {
        if offset == xip_ctrl::STREAM_CTR {
            if self.value(id::XIP_CTRL, offset) == 0 {
                self.ssi.stream.clear();
            }
            self.refill_stream();
        }
    }

    fn refill_stream(&mut self) {
        let (mut address, mut left) = (
            self.value(id::XIP_CTRL, xip_ctrl::STREAM_ADDR),
            self.value(id::XIP_CTRL, xip_ctrl::STREAM_CTR),
        );
        while self.ssi.stream.len() < 2 && left != 0 {
            let readable = self.ssi.blocked.is_none();
            let word = self.mem.read(FLASH + (address & 0x00FF_FFFC), 4);
            self.ssi.stream.push_back(word.ok().filter(|_| readable).unwrap_or(!0));
            address = address.wrapping_add(4);
            left -= 1;
        }
        self.set_value(id::XIP_CTRL, xip_ctrl::STREAM_ADDR, address);
        self.set_value(id::XIP_CTRL, xip_ctrl::STREAM_CTR, left);
    }
}
