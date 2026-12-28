//! What a sleep request asks for, independent of the chip's registers.

/// One flag per wake-up source.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Wake {
    pub gpio: bool,
    pub timer: bool,
    pub wifi: bool,
    pub uart: [bool; 2],
    pub bt: bool,
    pub usb: bool,
    pub brownout: bool,
    /// C6: EXT1, pads of the LP domain.
    pub rtc_gpio: bool,
}

impl Wake {
    pub fn any(&self) -> bool {
        *self != Wake::default()
    }
    pub fn and(&self, o: &Wake) -> Wake {
        Wake {
            gpio: self.gpio && o.gpio,
            timer: self.timer && o.timer,
            wifi: self.wifi && o.wifi,
            uart: [self.uart[0] && o.uart[0], self.uart[1] && o.uart[1]],
            bt: self.bt && o.bt,
            usb: self.usb && o.usb,
            brownout: self.brownout && o.brownout,
            rtc_gpio: self.rtc_gpio && o.rtc_gpio,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Sleep {
    pub deep: bool,
    pub wake: Wake,
    pub reject: Wake,
    pub xtal_off: bool,
    pub cpu_off: bool,
    /// The CPU comes back through the ROM instead of continuing.
    pub cpu_restarts: bool,
    pub rc_fast_on: bool,
}
