//! SERCOM as I2C master and slave (DS 28), edge by edge on the open-drain lines. SDA is pad 0,
//! SCL pad 1.

use crate::sercom::{base, Sercom, ERROR};
use crate::soc::{due, Soc};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER};

const SDA: usize = 0;
const SCL: usize = 1;
const NS: Ps = 1000;
/// CTRLB: smart mode answers by itself when DATA is read.
const SMART: u32 = 1 << 8;
const REFUSE: u32 = 1 << 18;

/// Flags of the master: DS 28.10.6.
const MASTER: u32 = 1;
const SLAVE: u32 = 2;
/// Flags of the slave: DS 28.8.5.
const STOPPED: u32 = 1;
const MATCH: u32 = 2;
const DATA: u32 = 4;
/// Status bits of both.
const BUS_ERROR: u32 = 1;
const LOST: u32 = 2;
const REFUSED: u32 = 4;
const READING: u32 = 8;
const REPEATED: u32 = 0x10;
const HELD: u32 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Bus {
    #[default]
    Unknown,
    Idle,
    Owner,
    Busy,
}

/// What the master does on the lines.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Task {
    #[default]
    None,
    Start,
    Send,
    Receive,
    /// The answer to a received byte; then what follows it.
    Answer(Next),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Next {
    Start,
    Receive,
    Stop,
}

/// What the slave does.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Target {
    /// Waits for a START, or is not meant.
    #[default]
    Deaf,
    Address,
    Receive,
    Transmit,
    /// The clock is held until the program says how to go on.
    HoldAnswer,
    HoldData,
    /// Its answer bit is on the line; then a byte in this direction.
    Answer(bool),
    /// The master answers.
    Listen,
}

#[derive(Default)]
pub struct Wire {
    /// Lines this block pulls low.
    sda: bool,
    scl: bool,
    bus: Bus,
    task: Task,
    /// Quarter of the present bit, and the bit.
    phase: u8,
    bit: u32,
    byte: u32,
    /// SCL is released and has not risen yet.
    rising: bool,
    /// What SDA becomes after its hold time, and the rest of the low time.
    later: Option<(bool, Ps)>,
    /// A START waits for a free bus.
    pending: bool,
    held: bool,
    reads: bool,
    target: Target,
}

impl Wire {
    pub fn status(&self) -> u32 {
        ((self.bus as u32) << 4) | (self.held as u32 * HELD)
    }

    pub fn reads(&self) -> bool {
        self.reads
    }
}

impl Sercom {
    pub fn wire_output(&self, pad: usize) -> Option<bool> {
        let low = match pad {
            SDA => self.wire.sda,
            SCL => self.wire.scl,
            _ => false,
        };
        low.then_some(false)
    }
}

impl Soc {
    /// Low and high time of the clock: DS 28.6.2.4.1.
    fn wire_times(&self, n: usize) -> (Ps, Ps) {
        let (rate, baud) = (self.serial_rate(n), self.sercom[n].baud as u64);
        let high = baud & 0xff;
        let low = match baud >> 8 & 0xff {
            0 => high,
            low => low,
        };
        (rate.len(low + 5), rate.len(high + 5))
    }

    fn wire_wait(&mut self, n: usize, time: Ps) {
        self.arm(due::SERIAL + n, if time == NEVER { NEVER } else { self.now + time });
    }

    fn lines(&mut self, n: usize, sda: bool, scl: bool) {
        (self.sercom[n].wire.sda, self.sercom[n].wire.scl) = (sda, scl);
        self.sercom_drive(n);
    }

    /// SCL falls, and SDA changes a hold time later.
    fn wire_fall(&mut self, n: usize, sda: bool, low: Ps) {
        // SDAHOLD, DS 28.10.1: 75, 450 or 600 ns. Switched off, the two registers behind each
        // other in the block still keep the order; two of its clocks are an own estimate.
        let hold = match self.sercom[n].a >> 20 & 3 {
            0 => self.serial_rate(n).len(2),
            1 => 75 * NS,
            2 => 450 * NS,
            _ => 600 * NS,
        };
        let hold = hold.min(low / 2);
        let wire = &mut self.sercom[n].wire;
        wire.later = Some((sda, low - hold));
        let now = wire.sda;
        self.lines(n, now, true);
        self.wire_wait(n, hold);
    }

    pub fn wire_start(&mut self, n: usize) {
        if self.sercom[n].a >> 24 & 3 == 2 {
            self.unmodelled(base(n), "I2C high-speed mode");
        }
    }

    // ---- master: registers -----------------------------------------------------

    pub fn wire_status(&mut self, n: usize, v: u32) {
        let sercom = &mut self.sercom[n];
        sercom.status &= !(v & 0x0743);
        // Writing 1 to the bus state forces it to idle.
        if v >> 4 & 3 == 1 && sercom.wire.task == Task::None {
            sercom.wire.bus = Bus::Idle;
            if sercom.wire.pending {
                self.wire_begin(n);
            }
        }
    }

    pub fn wire_address(&mut self, n: usize) {
        let sercom = &mut self.sercom[n];
        sercom.flags &= !(MASTER | SLAVE);
        sercom.status &= !(BUS_ERROR | LOST | REFUSED);
        if sercom.address & 0x0100_8000 != 0 {
            self.unmodelled(base(n) + 0x24, "10-bit addresses and counted transfers");
        }
        let sercom = &mut self.sercom[n];
        match sercom.wire.bus {
            Bus::Owner => {
                // A repeated START.
                (sercom.wire.held, sercom.wire.phase, sercom.wire.task) = (false, 0, Task::Start);
                self.wire_step(n);
            }
            Bus::Idle => self.wire_begin(n),
            Bus::Busy => sercom.wire.pending = true,
            Bus::Unknown => {
                sercom.wire.pending = true;
                self.find(Severity::Warning, "i2c-bus-unknown", n as u32, |_| {
                    format!("SERCOM{n} is told to start, but its bus state is still unknown; write 1 to STATUS.BUSSTATE first (DS 28.6.2.4)")
                });
            }
        }
        self.serial_irq(n);
    }

    fn wire_begin(&mut self, n: usize) {
        let wire = &mut self.sercom[n].wire;
        wire.pending = false;
        wire.bus = Bus::Owner;
        (wire.task, wire.phase) = (Task::Start, 2);
        self.wire_step(n);
    }

    pub fn wire_send(&mut self, n: usize, value: u32) {
        let sercom = &mut self.sercom[n];
        sercom.flags &= !(MASTER | SLAVE);
        let wire = &mut sercom.wire;
        if wire.bus == Bus::Owner && wire.held && !wire.reads {
            (wire.held, wire.byte) = (false, value & 0xff);
            (wire.task, wire.phase, wire.bit) = (Task::Send, 0, 0);
            self.wire_step(n);
        }
        self.serial_irq(n);
    }

    pub fn wire_data(&mut self, n: usize) -> u32 {
        let sercom = &mut self.sercom[n];
        let value = sercom.wire.byte;
        if sercom.b & SMART != 0 && sercom.wire.held && sercom.wire.reads {
            self.wire_answer(n, Next::Receive);
        }
        value
    }

    fn wire_answer(&mut self, n: usize, next: Next) {
        let sercom = &mut self.sercom[n];
        sercom.flags &= !(MASTER | SLAVE);
        let wire = &mut sercom.wire;
        (wire.held, wire.phase) = (false, 0);
        wire.task = match next {
            _ if wire.reads => Task::Answer(next),
            Next::Start => Task::Start,
            Next::Receive => Task::Receive,
            Next::Stop => Task::Stop,
        };
        self.wire_step(n);
        self.serial_irq(n);
    }

    pub fn wire_command(&mut self, n: usize) {
        let sercom = &mut self.sercom[n];
        let command = sercom.b >> 16 & 3;
        sercom.b &= !0x3_0000;
        if command == 0 || !sercom.wire.held {
            return;
        }
        let next = [Next::Stop, Next::Start, Next::Receive, Next::Stop][command as usize];
        self.wire_answer(n, next);
    }

    // ---- master: lines ---------------------------------------------------------

    /// Releases SCL and goes on once it is high; somebody may hold it.
    fn wire_rise(&mut self, n: usize, sda: bool) {
        self.sercom[n].wire.rising = true;
        self.disarm(due::SERIAL + n);
        self.lines(n, sda, false);
        // It may be high at once only where nobody shows the level.
        if self.sercom[n].wire.rising && self.sercom_level(n, SCL, true) {
            self.wire_high(n);
        }
    }

    fn wire_high(&mut self, n: usize) {
        self.sercom[n].wire.rising = false;
        let (_, high) = self.wire_times(n);
        self.wire_wait(n, high);
        let sda = self.sercom_level(n, SDA, true);
        let sercom = &mut self.sercom[n];
        match sercom.wire.task {
            Task::Send if sercom.wire.bit == 8 => {
                sercom.status = sercom.status & !REFUSED | (sda as u32 * REFUSED);
            }
            // Somebody else sends a 0 where this master sends a 1.
            Task::Send if !sercom.wire.sda && !sda => self.wire_lost(n),
            Task::Receive => sercom.wire.byte = sercom.wire.byte << 1 | sda as u32,
            _ => {}
        }
    }

    fn wire_lost(&mut self, n: usize) {
        self.disarm(due::SERIAL + n);
        let sercom = &mut self.sercom[n];
        sercom.status |= LOST;
        sercom.flags |= MASTER | ERROR;
        sercom.wire = Wire {
            bus: Bus::Busy,
            ..Wire::default()
        };
        self.sercom_drive(n);
        self.serial_irq(n);
    }

    /// The clock is low and the program decides what comes next.
    fn wire_hold(&mut self, n: usize, flag: u32) {
        let sercom = &mut self.sercom[n];
        (sercom.wire.task, sercom.wire.held) = (Task::None, true);
        sercom.flags |= flag;
        self.disarm(due::SERIAL + n);
        self.lines(n, false, true);
        self.serial_irq(n);
    }

    pub fn wire_step(&mut self, n: usize) {
        let (low, high) = self.wire_times(n);
        if let Some((sda, rest)) = self.sercom[n].wire.later.take() {
            self.lines(n, sda, true);
            return self.wire_wait(n, rest);
        }
        let wire = &mut self.sercom[n].wire;
        let phase = wire.phase;
        wire.phase += 1;
        match (wire.task, phase) {
            (Task::None, _) => {}
            // Repeated START: both lines go high first.
            (Task::Start, 0) => {
                self.lines(n, false, true);
                self.wire_wait(n, low);
            }
            (Task::Start, 1) => self.wire_rise(n, false),
            (Task::Start, 2) => {
                self.lines(n, true, false);
                self.wire_wait(n, high);
            }
            (Task::Start, _) => {
                let address = self.sercom[n].address & 0xff;
                let wire = &mut self.sercom[n].wire;
                (wire.byte, wire.reads) = (address, address & 1 != 0);
                (wire.task, wire.phase, wire.bit) = (Task::Send, 0, 0);
                self.wire_step(n);
            }
            (Task::Send, 0) => {
                let one = wire.bit == 8 || wire.byte >> (7 - wire.bit) & 1 != 0;
                self.wire_fall(n, !one, low);
            }
            (Task::Send, 1) => {
                let sda = wire.sda;
                self.wire_rise(n, sda);
            }
            (Task::Send, _) => {
                wire.bit += 1;
                wire.phase = 0;
                if wire.bit < 9 {
                    return self.wire_step(n);
                }
                let refused = self.sercom[n].status & REFUSED != 0;
                let wire = &mut self.sercom[n].wire;
                if wire.reads && !refused {
                    // The slave has the line now: its first byte follows by itself.
                    (wire.task, wire.bit, wire.byte) = (Task::Receive, 0, 0);
                    return self.wire_step(n);
                }
                self.wire_hold(n, MASTER);
            }
            (Task::Receive, 0) => {
                if wire.bit == 0 {
                    wire.byte = 0;
                }
                self.wire_fall(n, false, low);
            }
            (Task::Receive, 1) => self.wire_rise(n, false),
            (Task::Receive, _) => {
                wire.bit += 1;
                wire.phase = 0;
                if wire.bit < 8 {
                    return self.wire_step(n);
                }
                self.wire_hold(n, SLAVE);
            }
            (Task::Answer(_), 0) => {
                let refuse = self.sercom[n].b & REFUSE != 0;
                self.lines(n, !refuse, true);
                self.wire_wait(n, low);
            }
            (Task::Answer(_), 1) => {
                let sda = wire.sda;
                self.wire_rise(n, sda);
            }
            (Task::Answer(next), _) => {
                wire.task = match next {
                    Next::Start => Task::Start,
                    Next::Receive => Task::Receive,
                    Next::Stop => Task::Stop,
                };
                (wire.phase, wire.bit) = (0, 0);
                self.wire_step(n);
            }
            (Task::Stop, 0) => {
                self.lines(n, true, true);
                self.wire_wait(n, low);
            }
            (Task::Stop, 1) => self.wire_rise(n, true),
            (Task::Stop, 2) => {
                self.lines(n, false, false);
                // The bus is free after a low time.
                self.wire_wait(n, low);
            }
            (Task::Stop, _) => {
                (wire.task, wire.bus) = (Task::None, Bus::Idle);
                if wire.pending {
                    self.wire_begin(n);
                }
            }
        }
    }

    pub fn wire_input(&mut self, n: usize, pad: usize, high: bool) {
        let scl = self.sercom_level(n, SCL, true);
        let wire = &mut self.sercom[n].wire;
        if pad == SCL {
            if high && wire.rising {
                self.wire_high(n);
            }
            return;
        }
        // START and STOP of others.
        if !scl || wire.bus == Bus::Owner || wire.task != Task::None {
            return;
        }
        if !high {
            wire.bus = Bus::Busy;
        } else if wire.bus != Bus::Unknown {
            wire.bus = Bus::Idle;
            if wire.pending {
                self.wire_begin(n);
            }
        }
    }

    // ---- slave -----------------------------------------------------------------

    fn target_means(&self, n: usize, byte: u32) -> bool {
        let sercom = &self.sercom[n];
        let (seen, register) = (byte >> 1, sercom.address);
        let (address, mask) = (register >> 1 & 0x7f, register >> 17 & 0x7f);
        if register & 1 != 0 && byte == 0 {
            return true;
        }
        match sercom.b >> 14 & 3 {
            1 => seen == address || seen == mask,
            2 => (mask..=address).contains(&seen),
            _ => (seen ^ address) & !mask == 0,
        }
    }

    pub fn target_data(&mut self, n: usize) -> u32 {
        let value = self.sercom[n].wire.byte & 0xff;
        let sercom = &mut self.sercom[n];
        if sercom.b & SMART != 0 && sercom.wire.target == Target::HoldAnswer && sercom.flags & DATA != 0 {
            self.target_go(n);
        }
        value
    }

    /// Smart mode sends as soon as there is something.
    pub fn target_loaded(&mut self, n: usize) {
        let sercom = &self.sercom[n];
        if sercom.b & SMART != 0 && sercom.wire.target == Target::HoldData {
            self.target_go(n);
        }
    }

    pub fn target_command(&mut self, n: usize) {
        let sercom = &mut self.sercom[n];
        let command = sercom.b >> 16 & 3;
        sercom.b &= !0x3_0000;
        match command {
            3 => self.target_go(n),
            2 if sercom.wire.held => {
                // Answers where an answer is due, then waits for the next START.
                let answer = sercom.wire.target == Target::HoldAnswer && sercom.b & REFUSE == 0;
                sercom.wire.target = if answer { Target::Answer(false) } else { Target::Deaf };
                sercom.wire.held = false;
                sercom.flags &= !(MATCH | DATA);
                self.lines(n, answer, false);
                self.serial_irq(n);
            }
            _ => {}
        }
    }

    fn target_go(&mut self, n: usize) {
        let sercom = &mut self.sercom[n];
        if !sercom.wire.held {
            return;
        }
        sercom.flags &= !(MATCH | DATA);
        let sda = match sercom.wire.target {
            Target::HoldAnswer => {
                let refuse = sercom.b & REFUSE != 0;
                sercom.wire.target = if refuse { Target::Deaf } else { Target::Answer(true) };
                !refuse
            }
            Target::HoldData => {
                sercom.wire.byte = sercom.waiting.take().unwrap_or(0xff);
                (sercom.wire.target, sercom.wire.bit) = (Target::Transmit, 1);
                sercom.wire.byte & 0x80 == 0
            }
            _ => return,
        };
        self.sercom[n].wire.held = false;
        self.lines(n, sda, false);
        self.serial_irq(n);
    }

    fn target_hold(&mut self, n: usize, target: Target, flag: u32) {
        let sercom = &mut self.sercom[n];
        (sercom.wire.target, sercom.wire.held) = (target, true);
        sercom.flags |= flag;
        self.lines(n, false, true);
        self.serial_irq(n);
    }

    pub fn target_input(&mut self, n: usize, pad: usize, high: bool) {
        let scl = self.sercom_level(n, SCL, true);
        let sda = self.sercom_level(n, SDA, true);
        let sercom = &mut self.sercom[n];
        if pad == SDA {
            if !scl || sercom.wire.sda {
                return;
            }
            if high {
                if sercom.wire.target != Target::Deaf || sercom.wire.reads {
                    sercom.flags |= STOPPED;
                }
                (sercom.wire.target, sercom.wire.reads) = (Target::Deaf, false);
                sercom.wire.bus = Bus::Unknown;
            } else {
                let again = sercom.wire.reads as u32 * REPEATED;
                sercom.status = sercom.status & !REPEATED | again;
                (sercom.wire.target, sercom.wire.bit, sercom.wire.byte) = (Target::Address, 0, 0);
            }
            return self.serial_irq(n);
        }
        let wire = &mut sercom.wire;
        if high {
            match wire.target {
                Target::Address | Target::Receive if wire.bit < 8 => {
                    wire.byte = wire.byte << 1 | sda as u32;
                    wire.bit += 1;
                }
                Target::Listen => {
                    sercom.status = sercom.status & !REFUSED | (sda as u32 * REFUSED);
                    wire.bit = 1;
                }
                _ => {}
            }
            return;
        }
        match wire.target {
            Target::Address if wire.bit == 8 => {
                let byte = wire.byte & 0xff;
                if !self.target_means(n, byte) {
                    self.sercom[n].wire.target = Target::Deaf;
                    return;
                }
                let sercom = &mut self.sercom[n];
                sercom.status = sercom.status & !(READING | REFUSED) | ((byte & 1) * READING);
                // `reads` remembers that this slave was meant since the last STOP.
                sercom.wire.reads = true;
                if sercom.b & 1 << 10 != 0 {
                    // Automatic acknowledge.
                    sercom.wire.target = Target::Answer(true);
                    self.lines(n, true, false);
                } else {
                    self.target_hold(n, Target::HoldAnswer, MATCH);
                }
            }
            Target::Receive if wire.bit == 8 => self.target_hold(n, Target::HoldAnswer, DATA),
            Target::Answer(on) => {
                self.lines(n, false, false);
                let sercom = &mut self.sercom[n];
                if !on {
                    sercom.wire.target = Target::Deaf;
                } else if sercom.status & READING != 0 {
                    self.target_hold(n, Target::HoldData, DATA);
                } else {
                    (sercom.wire.target, sercom.wire.bit, sercom.wire.byte) = (Target::Receive, 0, 0);
                }
            }
            Target::Transmit => {
                let bit = wire.bit;
                wire.bit += 1;
                let low = bit < 8 && wire.byte >> (7 - bit) & 1 == 0;
                if bit == 8 {
                    (wire.target, wire.bit) = (Target::Listen, 0);
                }
                self.lines(n, low, false);
            }
            Target::Listen if wire.bit == 1 => self.target_hold(n, Target::HoldData, DATA),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sercom::Mode;

    #[test]
    fn a_disabled_block_leaves_the_lines_alone() {
        let sercom = Sercom::default();
        assert_eq!(sercom.mode(), Mode::Off);
        assert_eq!(sercom.wire_output(SDA), None);
    }
}
