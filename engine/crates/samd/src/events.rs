//! Events from one block to another without the core (EVSYS, DS 24). An event arrives at once
//! on every path.

use crate::soc::{irq, Lanes, Soc};

pub const CHANNELS: usize = 12;
const USERS: usize = 29;

#[derive(Default)]
pub struct Events {
    channel: [u32; CHANNELS],
    shown: usize,
    user: [u32; USERS],
    shown_user: usize,
    inten: u32,
    flags: u32,
}

/// The place of a channel's detection flag: DS 24.8.5.
fn detected(channel: usize) -> u32 {
    1 << if channel < 8 { channel + 8 } else { channel + 16 }
}

impl Soc {
    pub fn events_read(&self, o: u32) -> u32 {
        let e = &self.events;
        match o {
            0x04 => e.channel[e.shown] | e.shown as u32,
            0x08 => e.user[e.shown_user] << 8 | e.shown_user as u32,
            // Every user is ready for the next event.
            0x0c => 0x000f_00ff,
            0x10 | 0x14 => e.inten,
            0x18 => e.flags,
            _ => 0,
        }
    }

    pub fn events_write(&mut self, o: u32, w: Lanes) {
        let e = &mut self.events;
        match o {
            0x00 if w.v & 1 != 0 => *e = Events::default(),
            0x04 => {
                if let Some(i) = w.byte(0).map(|v| v as usize & 15).filter(|i| *i < CHANNELS) {
                    e.shown = i;
                    if w.m >> 16 != 0 {
                        e.channel[i] = w.v & 0x0f7f_0000;
                    }
                    if w.v & 1 << 8 != 0 {
                        self.event_on(i);
                    }
                }
            }
            0x08 => {
                if let Some(i) = w.byte(0).map(|v| v as usize & 31).filter(|i| *i < USERS) {
                    e.shown_user = i;
                    if let Some(channel) = w.byte(1) {
                        e.user[i] = channel & 31;
                    }
                }
            }
            0x10 => e.inten &= !w.v,
            0x14 => e.inten |= w.v,
            0x18 => e.flags &= !w.v,
            _ => {}
        }
        self.events_irq();
    }

    fn events_irq(&mut self) {
        self.interrupt(irq::EVSYS, self.events.flags & self.events.inten != 0);
    }

    /// Generator `number` of DS table 24-6 gives an event.
    pub fn event(&mut self, number: u32) {
        for i in 0..CHANNELS {
            if self.events.channel[i] >> 16 & 0x7f == number {
                self.event_on(i);
            }
        }
    }

    fn event_on(&mut self, channel: usize) {
        self.events.flags |= detected(channel);
        self.events_irq();
        for user in 0..USERS {
            if self.events.user[user] as usize != channel + 1 {
                continue;
            }
            // DS table 24-5.
            match user {
                0..=3 => self.dma_event(user),
                4..=20 => self.timer_event(user),
                23 | 24 => self.adc_event(user == 23),
                27 => self.dac_event(),
                _ => self.unmodelled(0x4200_0408, "an event for a block that is not modelled"),
            }
        }
    }
}
