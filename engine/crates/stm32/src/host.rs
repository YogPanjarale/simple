//! A computer at the other end of the USB cable. It enumerates the device the
//! way an operating system does, opens the first CDC serial port it finds and
//! turns it into the console port "usb". One transaction is one deadline; a
//! poll that would end in NAK waits until the device has something new, unless
//! a transfer on endpoint 0 times out.

use crate::bus::{td, Bus};
use silicon::chip::Severity;
use silicon::time::{Ps, MS, NEVER, SEC, US};
use std::collections::VecDeque;

pub enum Tx {
    Setup([u8; 8]),
    /// Endpoint, data, DATA1.
    Out(u8, Vec<u8>, bool),
    In(u8),
}
pub enum Rx {
    Ack,
    Nak,
    Stall,
    /// Data and, if the model keeps it, whether it was sent as DATA1.
    Data(Vec<u8>, Option<bool>),
    /// Nobody answers.
    Silent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Link {
    #[default]
    Off,
    Debounce,
    Reset,
    Recover,
    Up,
    Dead,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Step {
    #[default]
    Device8,
    Address,
    Device,
    ConfigHead,
    Config,
    SetConfig,
    LineCoding,
    LineState,
    Run,
}

#[derive(Default)]
struct Control {
    setup: [u8; 8],
    data: Vec<u8>,
    /// 0 setup, 1 data, 2 status.
    stage: u8,
    done: usize,
    toggle: bool,
    until: Ps,
}

pub struct Host {
    pub cable: bool,
    link: Link,
    step: Step,
    at: Ps,
    /// The wire is taken until then.
    busy: Ps,
    sof: Ps,
    ctl: Control,
    mps0: usize,
    pub address: u8,
    /// Bulk endpoints of the serial port: IN, OUT and its packet size.
    ep_in: u8,
    ep_out: u8,
    mps_out: usize,
    iface: u8,
    toggle: [bool; 2],
    /// Endpoints that answered NAK since the device last changed anything.
    nak: [bool; 2],
    turn: bool,
    queue: VecDeque<u8>,
    /// Device descriptor: vendor and product.
    pub id: (u16, u16),
    tries: u32,
}

impl Default for Host {
    fn default() -> Self {
        Host {
            cable: true,
            link: Link::Off,
            step: Step::Device8,
            at: NEVER,
            busy: 0,
            sof: NEVER,
            ctl: Control::default(),
            mps0: 8,
            address: 0,
            ep_in: 0,
            ep_out: 0,
            mps_out: 64,
            iface: 0,
            toggle: [false; 2],
            nak: [false; 2],
            turn: false,
            queue: VecDeque::new(),
            id: (0, 0),
            tries: 0,
        }
    }
}

/// Time on the wire for a transaction with `n` data bytes: token, data and
/// handshake packets with their gaps, stuffing left out.
fn airtime(n: usize) -> Ps {
    (n as u64 * 8 + 110) * 83_333
}

impl Host {
    pub fn running(&self) -> bool {
        self.step == Step::Run && self.link == Link::Up
    }
    fn begin(&mut self, t: Ps) {
        let r = |ty: u8, req: u8, val: u16, idx: u16, len: u16| {
            let (v, i, l) = (val.to_le_bytes(), idx.to_le_bytes(), len.to_le_bytes());
            [ty, req, v[0], v[1], i[0], i[1], l[0], l[1]]
        };
        let mut data = vec![];
        let setup = match self.step {
            Step::Device8 => r(0x80, 6, 0x100, 0, 64),
            Step::Address => r(0, 5, 5, 0, 0),
            Step::Device => r(0x80, 6, 0x100, 0, 18),
            Step::ConfigHead => r(0x80, 6, 0x200, 0, 9),
            Step::Config => r(
                0x80,
                6,
                0x200,
                0,
                u16::from_le_bytes([self.ctl.data[2], self.ctl.data[3]]),
            ),
            Step::SetConfig => r(0, 9, self.ctl.data.get(5).copied().unwrap_or(1) as u16, 0, 0),
            Step::LineCoding => {
                // 115200 baud, 8N1.
                data = vec![0x00, 0xc2, 0x01, 0x00, 0, 0, 8];
                r(0x21, 0x20, 0, self.iface as u16, 7)
            }
            // DTR and RTS: a terminal is open.
            Step::LineState => r(0x21, 0x22, 3, self.iface as u16, 0),
            Step::Run => return,
        };
        self.ctl = Control {
            setup,
            data,
            stage: 0,
            done: 0,
            toggle: true,
            until: t + 5 * SEC,
        };
        self.at = t;
    }
    /// Endpoints of the first serial port in the configuration descriptor.
    fn parse(&mut self) {
        let d = self.ctl.data.clone();
        let (mut i, mut class, mut comm) = (0, 0, None);
        (self.ep_in, self.ep_out) = (0, 0);
        while i + 2 <= d.len() && d[i] >= 2 && i + d[i] as usize <= d.len() {
            let e = &d[i..i + d[i] as usize];
            match e[1] {
                4 if e.len() >= 9 => {
                    class = e[5];
                    if class == 2 && comm.is_none() {
                        comm = Some(e[2]);
                    }
                }
                5 if class == 10 && e.len() >= 7 && e[3] & 3 == 2 => {
                    if e[2] & 0x80 != 0 && self.ep_in == 0 {
                        self.ep_in = e[2] & 15;
                    } else if e[2] & 0x80 == 0 && self.ep_out == 0 {
                        (self.ep_out, self.mps_out) = (e[2], u16::from_le_bytes([e[4], e[5]]) as usize);
                    }
                }
                _ => {}
            }
            i += d[i] as usize;
        }
        self.iface = comm.unwrap_or(0);
    }
    /// The control transfer is complete.
    fn advance(&mut self, t: Ps) {
        use Step::*;
        self.tries = 0;
        let d = &self.ctl.data;
        let mut wait = 50 * US;
        self.step = match self.step {
            Device8 => {
                self.mps0 = d.get(7).copied().unwrap_or(8).max(8) as usize;
                Address
            }
            Address => {
                self.address = 5;
                // Set-address recovery time.
                wait = 2 * MS;
                Device
            }
            Device => {
                if d.len() >= 12 {
                    self.id = (u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]]));
                }
                ConfigHead
            }
            ConfigHead => Config,
            Config => {
                self.parse();
                SetConfig
            }
            SetConfig if self.ep_in != 0 => LineCoding,
            SetConfig => Run,
            LineCoding => LineState,
            _ => Run,
        };
        if self.step == Run {
            (self.toggle, self.nak) = ([false; 2], [false; 2]);
            self.at = if self.ep_in != 0 { t } else { NEVER };
        } else {
            self.begin(t + wait);
        }
    }
}

impl Bus {
    /// The device's pull-up appeared or went away.
    pub fn usb_attach(&mut self) {
        let up = self.host.cable && self.usb_pulled_up();
        let t = self.ps();
        let h = &mut self.host;
        if up && h.link == Link::Off {
            h.link = Link::Debounce;
            h.at = t + 20 * MS;
        } else if !up && h.link != Link::Off {
            let (cable, queue) = (h.cable, std::mem::take(&mut h.queue));
            *h = Host {
                cable,
                queue,
                ..Host::default()
            };
        } else {
            return;
        }
        self.usb_host_arm();
    }
    /// The device changed an endpoint: polls that ended in NAK may do better.
    pub fn usb_kick(&mut self) {
        let t = self.ps();
        let h = &mut self.host;
        if h.link != Link::Up {
            return;
        }
        h.nak = [false; 2];
        let next = h.busy.max(t + 2 * US);
        if h.at > next
            && (h.step == Step::Run && h.ep_in != 0 || h.at != NEVER && h.step != Step::Run && h.ctl.stage > 0)
        {
            h.at = next;
            self.usb_host_arm();
        }
    }
    pub fn usb_type(&mut self, d: &[u8]) {
        self.host.queue.extend(d);
        self.usb_kick();
    }
    /// The device's wish for start-of-frame interrupts changed.
    pub fn usb_host_arm(&mut self) {
        let t = self.ps();
        let want = self.host.link == Link::Up && self.usb_wants_sof();
        let h = &mut self.host;
        if !want {
            h.sof = NEVER;
        } else if h.sof == NEVER {
            h.sof = (t / MS + 1) * MS;
        }
        let at = h.at.min(h.sof);
        if at == NEVER {
            self.disarm_ps(td::USB);
        } else {
            self.arm_ps(td::USB, at.max(t));
        }
    }

    pub fn usb_host_due(&mut self, t: Ps) {
        if self.host.sof <= t {
            self.host.sof += MS;
            self.usb_sof();
        }
        if self.host.at <= t {
            self.host.at = NEVER;
            match self.host.link {
                Link::Off | Link::Dead => {}
                Link::Debounce => {
                    self.host.link = Link::Reset;
                    self.host.at = t + 10 * MS;
                    self.host.address = 0;
                    self.usb_bus_reset(true);
                }
                Link::Reset => {
                    self.host.link = Link::Recover;
                    self.host.at = t + 10 * MS;
                    self.usb_bus_reset(false);
                }
                Link::Recover => {
                    let h = &mut self.host;
                    h.link = Link::Up;
                    h.step = Step::Device8;
                    h.mps0 = 8;
                    h.begin(t);
                }
                Link::Up if self.host.step == Step::Run => self.usb_serial(t),
                Link::Up => self.usb_control(t),
            }
        }
        self.usb_host_arm();
    }

    fn usb_failed(&mut self, t: Ps, why: &str) {
        let h = &mut self.host;
        h.tries += 1;
        if h.tries < 3 {
            // Reset the port and start over.
            h.link = Link::Debounce;
            h.at = t + 100 * MS;
            return;
        }
        h.link = Link::Dead;
        h.at = NEVER;
        let step = h.step;
        self.find(
            Severity::Error,
            "usb-enumeration",
            0,
            "USB 2.0 specification 9.1.2: bus enumeration",
            |_| format!("the computer gives up on this USB device: {why} during {step:?}"),
        );
    }

    fn usb_control(&mut self, t: Ps) {
        let mps = self.host.mps0;
        let c = &self.host.ctl;
        let device_to_host = c.setup[0] & 0x80 != 0;
        let len = u16::from_le_bytes([c.setup[6], c.setup[7]]) as usize;
        let (tx, n) = match c.stage {
            0 => (Tx::Setup(c.setup), 8),
            1 if device_to_host => (Tx::In(0), mps),
            1 => {
                let d = c.data[c.done..(c.done + mps).min(c.data.len())].to_vec();
                let n = d.len();
                (Tx::Out(0, d, c.toggle), n)
            }
            // The status stage runs the other way.
            _ if device_to_host && len > 0 => (Tx::Out(0, vec![], true), 0),
            _ => (Tx::In(0), 0),
        };
        let sent = if let Tx::Out(_, d, _) = &tx { d.len() } else { 0 };
        let r = self.usb_xact(tx);
        // A NAK carries no data.
        let end = t + airtime(if matches!(r, Rx::Nak) { 0 } else { n });
        let h = &mut self.host;
        h.busy = end;
        let c = &mut h.ctl;
        match r {
            Rx::Silent => return self.usb_failed(t, "no answer"),
            Rx::Stall => {
                if h.step == Step::LineCoding || h.step == Step::LineState {
                    // A serial port may do without these.
                    h.advance(end);
                    return;
                }
                return self.usb_failed(t, "a STALL");
            }
            Rx::Nak => {
                if t > c.until {
                    return self.usb_failed(t, "nothing but NAK for five seconds");
                }
                // Asked again when the device moves, or in a frame's time.
                h.at = t + MS;
                return;
            }
            Rx::Ack if c.stage == 0 => {
                c.toggle = true;
                c.stage = if len > 0 { 1 } else { 2 };
                if device_to_host {
                    c.data.clear();
                }
            }
            Rx::Ack if c.stage == 1 => {
                c.done += sent;
                c.toggle = !c.toggle;
                if c.done >= c.data.len() {
                    c.stage = 2;
                }
            }
            Rx::Data(d, pid) if c.stage == 1 => {
                if pid.is_none_or(|p| p == c.toggle) {
                    c.toggle = !c.toggle;
                    let short = d.len() < if h.step == Step::Device8 { 8 } else { mps };
                    c.data.extend(d);
                    // Eight bytes of the first descriptor are enough.
                    if short || c.data.len() >= len || h.step == Step::Device8 {
                        c.stage = 2;
                    }
                }
            }
            Rx::Ack | Rx::Data(..) => {
                h.advance(end);
                return;
            }
        }
        h.at = end + 3 * US;
    }

    fn usb_serial(&mut self, t: Ps) {
        let h = &mut self.host;
        let out = !h.queue.is_empty() && !h.nak[1] && h.ep_out != 0;
        if h.ep_in == 0 || !out && h.nak[0] {
            return;
        }
        h.turn = !h.turn;
        if out && (h.turn || h.nak[0]) {
            let d: Vec<u8> = h.queue.iter().copied().take(h.mps_out).collect();
            let (ep, pid, n) = (h.ep_out, h.toggle[1], d.len());
            let r = self.usb_xact(Tx::Out(ep, d, pid));
            let h = &mut self.host;
            match r {
                Rx::Ack => {
                    h.queue.drain(..n);
                    h.toggle[1] = !pid;
                    h.nak[0] = false;
                }
                _ => h.nak[1] = true,
            }
            h.busy = t + airtime(n);
            h.at = h.busy;
            return;
        }
        let ep = h.ep_in;
        let r = self.usb_xact(Tx::In(ep));
        let mut n = 0;
        if let Rx::Data(d, pid) = r {
            n = d.len();
            let h = &mut self.host;
            if pid.is_none_or(|p| p == h.toggle[0]) {
                h.toggle[0] = !h.toggle[0];
                self.usb_text.extend(d);
            }
        } else {
            self.host.nak[0] = true;
        }
        let h = &mut self.host;
        let more = !h.nak[0] || !h.queue.is_empty() && !h.nak[1];
        h.busy = t + airtime(n);
        h.at = if more { h.busy } else { NEVER };
    }

    // ---- which controller this chip has ----------------------------------------

    fn usb_pulled_up(&self) -> bool {
        if self.part.f4() {
            self.otg_pulled_up()
        } else {
            self.fs_pulled_up()
        }
    }
    fn usb_xact(&mut self, tx: Tx) -> Rx {
        if self.part.f4() {
            self.otg_xact(tx)
        } else {
            self.fs_xact(tx)
        }
    }
    fn usb_bus_reset(&mut self, start: bool) {
        if self.part.f4() {
            self.otg_bus_reset(start)
        } else {
            self.fs_bus_reset(start)
        }
    }
    fn usb_wants_sof(&self) -> bool {
        if self.part.f4() {
            self.otg_wants_sof()
        } else {
            self.fs_wants_sof()
        }
    }
    fn usb_sof(&mut self) {
        if self.part.f4() {
            self.otg_sof()
        } else {
            self.fs_sof()
        }
    }
}
