//! The computer at the other end of the USB cable. It enumerates the device as an operating
//! system does, opens the first CDC serial port it finds and reads what it sends. Packets take
//! their real time at 12 Mbit/s; polls that end in NAK are left out.

use crate::registers::{id, usb};
use crate::soc::{Soc, Source};
use crate::usb::{BUS_RESET, SETUP_RECEIVED};
use silicon::chip::Severity;
use silicon::time::{Ps, MS, NEVER, US};
use std::collections::VecDeque;

/// One bit at full speed, 12 Mbit/s.
const BIT: Ps = 83_333;
/// How soon the host gets round to an endpoint that has become ready.
const POLL: Ps = 10 * US;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Link {
    /// No pull-up.
    #[default]
    Off,
    /// Debounce, reset and recovery, each ending at `at`.
    Attach,
    Reset,
    Recover,
    Up,
    /// The host has given up on this device.
    Dead,
}

/// The steps of enumeration, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Step {
    #[default]
    ShortDeviceDescriptor,
    Address,
    DeviceDescriptor,
    ConfigurationHeader,
    Configuration,
    SetConfiguration,
    LineCoding,
    LineState,
    Run,
}

#[derive(Clone, Copy)]
enum Transaction {
    Setup,
    /// The data and status stages of a control transfer.
    ControlIn,
    ControlOut,
    StatusIn,
    StatusOut,
    In(u8),
    Out(u8),
    /// The device answered STALL on endpoint 0.
    Stall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Setup,
    Data,
    Status,
}

struct Control {
    setup: [u8; 8],
    /// Bytes to send, or bytes received.
    data: Vec<u8>,
    sent: usize,
    stage: Stage,
    data1: bool,
    deadline: Ps,
}

/// The serial port of a CDC device: its data endpoints and its communication interface.
#[derive(Clone, Copy)]
struct Serial {
    input: u8,
    output: u8,
    interface: u8,
}

pub struct Host {
    link: Link,
    /// When the link goes on, or the next request is made.
    at: Ps,
    next_frame: Ps,
    step: Step,
    tries: u32,
    address: u32,
    /// Largest packet of endpoint 0.
    packet: usize,
    control: Option<Control>,
    running: Option<(Transaction, Ps)>,
    /// Data toggles of the host: IN in bits 0 to 15, OUT in 16 to 31.
    toggles: u32,
    configuration: Vec<u8>,
    serial: Option<Serial>,
    /// Interrupt endpoints the host listens to.
    polled: Vec<u8>,
    /// What a terminal program still has to send.
    typed: VecDeque<u8>,
}

impl Default for Host {
    fn default() -> Host {
        Host {
            link: Link::Off,
            at: NEVER,
            next_frame: NEVER,
            step: Step::default(),
            tries: 0,
            address: 0,
            packet: 64,
            control: None,
            running: None,
            toggles: 0,
            configuration: Vec::new(),
            serial: None,
            polled: Vec::new(),
            typed: VecDeque::new(),
        }
    }
}

impl Host {
    /// A host that has seen nothing of the device, with what was typed and not yet sent.
    pub fn keeping(old: Host) -> Host {
        Host {
            typed: old.typed,
            ..Host::default()
        }
    }

    pub fn connected(&self) -> bool {
        !matches!(self.link, Link::Off | Link::Dead)
    }

    /// Reads the configuration descriptor, USB 2.0 9.6 and CDC 1.2.
    fn parse(&mut self) {
        (self.serial, self.polled) = (None, Vec::new());
        let (mut i, mut class, mut interface) = (0, 0, 0);
        let (mut input, mut output) = (0, 0);
        let all = &self.configuration;
        while i + 2 <= all.len() && all[i] >= 2 && i + all[i] as usize <= all.len() {
            let one = &all[i..i + all[i] as usize];
            if one[1] == 4 && one.len() >= 9 {
                class = one[5];
                if class == 2 && self.serial.is_none() {
                    interface = one[2];
                }
            } else if one[1] == 5 && one.len() >= 7 {
                let (endpoint, kind) = (one[2], one[3] & 3);
                if kind == 3 && endpoint & 0x80 != 0 {
                    self.polled.push(endpoint & 15);
                } else if class == 10 && kind == 2 && self.serial.is_none() {
                    if endpoint & 0x80 != 0 {
                        input = endpoint & 15;
                    } else {
                        output = endpoint & 15;
                    }
                    if input != 0 && output != 0 {
                        self.serial = Some(Serial {
                            input,
                            output,
                            interface,
                        });
                    }
                }
            }
            i += one.len();
        }
    }
}

impl Soc {
    /// The pull-up came or went: the host notices, or loses the device.
    pub(crate) fn usb_cable(&mut self) {
        if !self.usb_pulled_up() {
            if self.usb.host.link != Link::Off {
                self.usb.host = Host::keeping(std::mem::take(&mut self.usb.host));
            }
            return;
        }
        if self.usb.host.link != Link::Off {
            return;
        }
        let hz = self.clocks.usb;
        // 48 MHz within the 0.25 % of a full speed device, USB 2.0 7.1.11.
        if !(47_880_000..=48_120_000).contains(&hz) {
            self.note(Severity::Error, "usb-clock", 0, || {
                format!("the USB device connects with clk_usb at {hz} Hz; no host will understand it")
            });
            return;
        }
        // Attach debounce, USB 2.0 7.1.7.3 (TATTDB).
        let at = self.time() + 100 * MS;
        (self.usb.host.link, self.usb.host.at, self.usb.host.tries) = (Link::Attach, at, 0);
    }

    /// Starts a transaction if one can start now, and asks for the next event.
    pub(crate) fn usb_kick(&mut self) {
        if self.usb.host.link == Link::Up && self.usb.host.running.is_none() {
            if let Some((transaction, bytes)) = self.choose() {
                // Token, data and handshake packets with their gaps.
                let end = self.time() + POLL + BIT * (100 + 8 * bytes as u64);
                self.usb.host.running = Some((transaction, end));
            }
        }
        self.usb_arm();
    }

    fn choose(&self) -> Option<(Transaction, usize)> {
        let host = &self.usb.host;
        // The device only listens to its own address.
        if self.time() < host.at || self.value(id::USB, usb::ADDR_ENDP) & 0x7F != host.address {
            return None;
        }
        if let Some(control) = &host.control {
            if control.stage == Stage::Setup {
                return Some((Transaction::Setup, 8));
            }
            let read = control.setup[0] & 0x80 != 0;
            let (transaction, out, bytes) = match (control.stage == Stage::Data, read) {
                (true, true) => (Transaction::ControlIn, false, host.packet),
                (true, false) => (Transaction::ControlOut, true, host.packet),
                (false, true) => (Transaction::StatusOut, true, 0),
                (false, false) => (Transaction::StatusIn, false, 0),
            };
            return match self.usb_ready(0, out)? {
                true => Some((transaction, bytes)),
                false => Some((Transaction::Stall, 0)),
            };
        }
        if host.step != Step::Run {
            return None;
        }
        if let Some(Serial { input, output, .. }) = host.serial {
            if self.usb_ready(input, false) == Some(true) {
                return Some((Transaction::In(input), self.usb_waiting(input)));
            }
            if !host.typed.is_empty() && self.usb_ready(output, true) == Some(true) {
                return Some((Transaction::Out(output), host.typed.len().min(64)));
            }
        }
        let ready = host.polled.iter().find(|&&e| self.usb_ready(e, false) == Some(true));
        ready.map(|&e| (Transaction::In(e), 8))
    }

    /// Makes the request that belongs to the current step, USB 2.0 9.4 and CDC PSTN 6.3.
    fn begin(&mut self, t: Ps) {
        let host = &self.usb.host;
        let interface = host.serial.map_or(0, |serial| serial.interface) as u16;
        let (kind, request, value, index, length): (u8, u8, u16, u16, u16) = match host.step {
            Step::ShortDeviceDescriptor => (0x80, 6, 0x100, 0, 64),
            Step::Address => (0, 5, 1, 0, 0),
            Step::DeviceDescriptor => (0x80, 6, 0x100, 0, 18),
            Step::ConfigurationHeader => (0x80, 6, 0x200, 0, 9),
            Step::Configuration => (
                0x80,
                6,
                0x200,
                0,
                u16::from_le_bytes([host.configuration[2], host.configuration[3]]),
            ),
            Step::SetConfiguration => (0, 9, host.configuration[5] as u16, 0, 0),
            Step::LineCoding => (0x21, 0x20, 0, interface, 7),
            // DTR and RTS, as a terminal program sets them.
            Step::LineState => (0x21, 0x22, 3, interface, 0),
            Step::Run => return,
        };
        // 115200 baud, 8N1.
        let data: &[u8] = match host.step {
            Step::LineCoding => &[0, 0xC2, 1, 0, 0, 0, 8],
            _ => &[],
        };
        let (value, index, length) = (value.to_le_bytes(), index.to_le_bytes(), length.to_le_bytes());
        self.usb.host.control = Some(Control {
            setup: [
                kind, request, value[0], value[1], index[0], index[1], length[0], length[1],
            ],
            data: data.to_vec(),
            sent: 0,
            stage: Stage::Setup,
            data1: true,
            // A request may take 5 s, USB 2.0 9.2.6.1.
            deadline: t + 5000 * MS,
        });
    }

    /// A control transfer ended.
    fn ended(&mut self, ok: bool) {
        let now = self.time();
        let host = &mut self.usb.host;
        let Some(control) = host.control.take() else {
            return;
        };
        // The line settings may be refused.
        if !ok && !matches!(host.step, Step::LineCoding | Step::LineState) {
            return self.failed();
        }
        host.at = now;
        host.step = match host.step {
            Step::ShortDeviceDescriptor if control.data.len() >= 8 => {
                host.packet = (control.data[7] as usize).clamp(8, 64);
                Step::Address
            }
            Step::Address => {
                host.address = 1;
                // The device gets 2 ms to change over, USB 2.0 9.2.6.3.
                host.at = now + 2 * MS;
                Step::DeviceDescriptor
            }
            Step::DeviceDescriptor if control.data.len() == 18 => Step::ConfigurationHeader,
            Step::ConfigurationHeader if control.data.len() == 9 => {
                host.configuration = control.data;
                Step::Configuration
            }
            Step::Configuration if control.data.len() >= 9 => {
                host.configuration = control.data;
                host.parse();
                Step::SetConfiguration
            }
            Step::SetConfiguration => {
                host.toggles = 0;
                if host.serial.is_some() {
                    Step::LineCoding
                } else {
                    Step::Run
                }
            }
            Step::LineCoding => Step::LineState,
            Step::LineState | Step::Run => Step::Run,
            _ => return self.failed(),
        };
        let at = host.at;
        self.begin(at);
    }

    /// Enumeration is tried three times.
    fn failed(&mut self) {
        let now = self.time();
        let host = &mut self.usb.host;
        host.tries += 1;
        host.control = None;
        if host.tries < 3 {
            (host.link, host.at) = (Link::Attach, now + 100 * MS);
            return;
        }
        (host.link, host.at, host.next_frame) = (Link::Dead, NEVER, NEVER);
        let step = host.step;
        self.note(Severity::Error, "usb-enumeration-failed", 0, || {
            format!("the USB host could not enumerate the device: step {step:?} failed three times (USB 2.0, 9.2)")
        });
    }

    fn transact(&mut self, transaction: Transaction) {
        match transaction {
            Transaction::Setup => {
                let Some(control) = self.usb.host.control.as_mut() else {
                    return;
                };
                let setup = control.setup;
                let length = u16::from_le_bytes([setup[6], setup[7]]);
                control.stage = if length == 0 { Stage::Status } else { Stage::Data };
                control.data1 = true;
                for (i, &byte) in setup.iter().enumerate() {
                    self.set_usb_ram(i as u32, 1, byte as u32);
                }
                self.usb_status(SETUP_RECEIVED);
                self.set_value(id::USB, usb::EP_STALL_ARM, 0);
            }
            Transaction::ControlIn => {
                let packet = self.usb.host.packet;
                let Some(data1) = self.usb.host.control.as_ref().map(|c| c.data1) else {
                    return;
                };
                let data = self.usb_take(0, data1);
                if let (Some(data), Some(control)) = (data, self.usb.host.control.as_mut()) {
                    control.data1 = !control.data1;
                    let length = u16::from_le_bytes([control.setup[6], control.setup[7]]) as usize;
                    control.data.extend(&data);
                    if data.len() < packet || control.data.len() >= length {
                        control.data.truncate(length);
                        control.stage = Stage::Status;
                    }
                }
            }
            Transaction::ControlOut => {
                let packet = self.usb.host.packet;
                let Some(control) = self.usb.host.control.as_mut() else {
                    return;
                };
                let end = (control.sent + packet).min(control.data.len());
                let (data, data1) = (control.data[control.sent..end].to_vec(), control.data1);
                (control.sent, control.data1) = (end, !data1);
                if end == control.data.len() {
                    control.stage = Stage::Status;
                }
                self.usb_give(0, &data, data1);
            }
            Transaction::StatusIn => {
                if self.usb_take(0, true).is_some() {
                    self.ended(true);
                }
            }
            Transaction::StatusOut => {
                self.usb_give(0, &[], true);
                self.ended(true);
            }
            Transaction::Stall => self.ended(false),
            Transaction::In(endpoint) => {
                let toggle = 1 << endpoint;
                if let Some(data) = self.usb_take(endpoint, self.usb.host.toggles & toggle != 0) {
                    self.usb.host.toggles ^= toggle;
                    if self.usb.host.serial.is_some_and(|serial| serial.input == endpoint) {
                        self.usb.received.extend(data);
                    }
                }
            }
            Transaction::Out(endpoint) => {
                let toggle = 1 << (endpoint as u32 + 16);
                let n = self.usb.host.typed.len().min(64);
                let data: Vec<u8> = self.usb.host.typed.drain(..n).collect();
                self.usb_give(endpoint, &data, self.usb.host.toggles & toggle != 0);
                self.usb.host.toggles ^= toggle;
            }
        }
        self.usb_interrupts();
    }

    pub fn usb_due(&mut self) {
        let t = self.time();
        // A start of frame every millisecond.
        if self.usb.host.next_frame <= t {
            self.usb.frame = self.usb.frame.wrapping_add(1);
            self.usb.host.next_frame += MS;
            self.usb.frame_interrupt = true;
            self.usb_interrupts();
        }
        if let Some((transaction, end)) = self.usb.host.running {
            if end <= t {
                self.usb.host.running = None;
                self.transact(transaction);
            }
        }
        if self.usb.host.at <= t {
            match self.usb.host.link {
                Link::Attach => {
                    // The reset lasts 10 ms; the controller reports it at once.
                    let host = &mut self.usb.host;
                    (host.link, host.at, host.next_frame) = (Link::Reset, t + 10 * MS, NEVER);
                    (host.address, host.packet, host.toggles) = (0, 64, 0);
                    self.usb.next_buffer = 0;
                    self.usb_status(BUS_RESET);
                    self.usb_interrupts();
                }
                Link::Reset => {
                    let host = &mut self.usb.host;
                    (host.link, host.at, host.next_frame) = (Link::Recover, t + 10 * MS, t + MS);
                }
                Link::Recover => {
                    let host = &mut self.usb.host;
                    (host.link, host.at, host.step) = (Link::Up, t, Step::default());
                    self.begin(t);
                }
                _ => {}
            }
        }
        let host = &self.usb.host;
        if host.running.is_none() && host.control.as_ref().is_some_and(|c| c.deadline <= t) {
            self.failed();
        }
        self.usb_kick();
    }

    fn usb_arm(&mut self) {
        let now = self.time();
        let host = &self.usb.host;
        let mut at = host.next_frame;
        match host.running {
            Some((_, end)) => at = at.min(end),
            None => at = at.min(host.control.as_ref().map_or(NEVER, |c| c.deadline)),
        }
        if host.at > now {
            at = at.min(host.at);
        }
        self.arm(Source::Usb, at);
    }

    /// A terminal program on the computer sends something.
    pub fn usb_type(&mut self, data: &[u8]) {
        self.usb.host.typed.extend(data);
        self.usb_kick();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{resets, BLOCKS};

    #[test]
    fn each_frame_interrupts_until_its_number_is_read() {
        let mut soc = Soc::new(&[], Some(12_000_000), 0);
        soc.set_value(id::RESETS, resets::RESET, 0);
        let read = |soc: &mut Soc, offset| soc.load(0, BLOCKS[id::USB].base + offset, 4).unwrap().0;
        soc.store(0, BLOCKS[id::USB].base + usb::INTE, 4, 1 << 17).unwrap();
        soc.usb.host.next_frame = soc.time();
        for number in 1..=2 {
            soc.usb.host.next_frame = soc.time();
            soc.usb_due();
            assert_eq!(soc.usb.host.next_frame, soc.time() + MS);
            assert_eq!(read(&mut soc, usb::INTS), 1 << 17);
            assert_eq!(read(&mut soc, usb::SOF_RD), number);
            assert_eq!(read(&mut soc, usb::INTS), 0);
        }
    }
}
