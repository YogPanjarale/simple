//! The USB cable: the computer at its other end and whichever controller this chip has.

use crate::bus::{td, Bus};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER};
use silicon::usb_host::{Device, Rx, Tx};

impl Bus {
    /// The device's pull-up appeared or went away.
    pub fn usb_attach(&mut self) {
        let up = if self.part.f4() {
            self.otg_pulled_up()
        } else {
            self.fs_pulled_up()
        };
        let t = self.ps();
        self.host.attach(up, t);
        self.usb_host_arm();
    }

    /// The device changed an endpoint.
    pub fn usb_kick(&mut self) {
        let t = self.ps();
        self.host.kick(t);
        self.usb_host_arm();
    }

    pub fn usb_type(&mut self, data: &[u8]) {
        let t = self.ps();
        self.host.send(data, t);
        self.usb_host_arm();
    }

    /// Also when the device's wish for start-of-frame interrupts changed.
    pub fn usb_host_arm(&mut self) {
        let (t, frames) = (self.ps(), self.wants_frames());
        match self.host.next(frames, t) {
            NEVER => self.disarm_ps(td::USB),
            at => self.arm_ps(td::USB, at.max(t)),
        }
    }

    pub fn usb_host_due(&mut self, t: Ps) {
        let mut host = std::mem::take(&mut self.host);
        host.due(self, t);
        self.host = host;
        if let Some(why) = self.host.failure.take() {
            self.find(
                Severity::Error,
                "usb-enumeration",
                0,
                "USB 2.0 specification 9.1.2: bus enumeration",
                |_| why,
            );
        }
        self.usb_host_arm();
    }
}

impl Device for Bus {
    fn transact(&mut self, address: u8, tx: Tx) -> Rx {
        if self.part.f4() {
            self.otg_xact(address, tx)
        } else {
            self.fs_xact(address, tx)
        }
    }

    fn bus_reset(&mut self, start: bool) {
        if self.part.f4() {
            self.otg_bus_reset(start)
        } else {
            self.fs_bus_reset(start)
        }
    }

    fn wants_frames(&self) -> bool {
        if self.part.f4() {
            self.otg_wants_sof()
        } else {
            self.fs_wants_sof()
        }
    }

    fn frame(&mut self) {
        if self.part.f4() {
            self.otg_sof()
        } else {
            self.fs_sof()
        }
    }
}
