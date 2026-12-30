//! The two PIO blocks, each with four state machines that share a program of 32 instructions.
//!
//! "Cycle c" is the one in which an instruction executes. What it does can be seen from cycle
//! c + 1 on, and a level on a pad reaches the instructions two cycles after that. So the event
//! for cycle c comes at c + 1. Instructions that only calculate need no event: a machine does
//! them when somebody looks, or before its next one that others can notice.

use crate::registers::{id, irq, pio0};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::NEVER;

const MACHINES: usize = 4;
/// Bytes of registers for each machine.
const SPACING: u32 = 0x18;
/// Not before something else changes.
const HELD: u64 = u64::MAX;
/// Instructions that are done in one go, at most.
const LONGEST_RUN: u32 = 10_000;

// Bits of EXECCTRL
const STICKY: u32 = 1 << 17;
const INLINE_ENABLE: u32 = 1 << 18;
const SIDE_DIRECTIONS: u32 = 1 << 29;
const SIDE_OPTIONAL: u32 = 1 << 30;

// Bits of SHIFTCTRL
const AUTOPUSH: u32 = 1 << 16;
const AUTOPULL: u32 = 1 << 17;
const IN_RIGHT: u32 = 1 << 18;
const OUT_RIGHT: u32 = 1 << 19;
const JOIN_TX: u32 = 1 << 30;
const JOIN_RX: u32 = 1 << 31;

// First bits of the four groups in FDEBUG
const RX_STALLED: usize = 0;
const RX_UNDERFLOW: usize = 8;
const TX_OVERFLOW: usize = 16;
const TX_STALLED: usize = 24;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Operation {
    #[default]
    Jump,
    Wait,
    In,
    Out,
    Push,
    Pull,
    Move,
    Interrupt,
    Set,
}

/// A decoded instruction. Side-set and delay depend on the settings of the machine, so each has
/// its own copy of the program.
#[derive(Clone, Copy, Default)]
struct Instruction {
    operation: Operation,
    /// Bits 7 to 5 and 4 to 0.
    a: u8,
    b: u8,
    delay: u8,
    /// Pads of the side-set and their values, for the levels or for the directions.
    side_directions: bool,
    side_pads: u32,
    side: u32,
    /// Pads that OUT, SET and MOV write.
    pads: u32,
    /// Changes only X, Y, the OSR and the program counter.
    calculates: bool,
}

#[derive(Clone, Copy)]
struct Queue {
    words: [u32; 8],
    first: usize,
    length: usize,
    capacity: usize,
}

impl Queue {
    fn new(capacity: usize) -> Queue {
        Queue {
            words: [0; 8],
            first: 0,
            length: 0,
            capacity,
        }
    }

    fn is_full(&self) -> bool {
        self.length >= self.capacity
    }

    fn is_empty(&self) -> bool {
        self.length == 0
    }

    fn push(&mut self, word: u32) {
        self.words[(self.first + self.length) % 8] = word;
        self.length += 1;
    }

    fn pop(&mut self) -> u32 {
        let word = self.words[self.first];
        self.first = (self.first + 1) % 8;
        self.length -= 1;
        word
    }
}

/// What a machine waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stall {
    None,
    Tx,
    Rx,
    Pad(u32, bool),
    Flag,
}

/// The last pads and values written, of levels or directions.
type Written = (u32, u32);

#[derive(Clone, Copy)]
struct Machine {
    x: u32,
    y: u32,
    isr: u32,
    osr: u32,
    /// Bits shifted in and out.
    shifted_in: u32,
    shifted_out: u32,
    pc: u8,
    enabled: bool,
    stall: Stall,
    /// An instruction from EXEC or the processor that comes before the next of the program.
    injected: Option<u16>,
    by_processor: bool,
    /// The shift of a stalled IN, or the flag of a waiting IRQ, is already done.
    half_done: bool,
    /// Divider in 256ths of a cycle.
    divider: u64,
    /// The last tick of the divided clock, and what is left over of it, in 256ths.
    tick: u64,
    phase: u64,
    /// The cycle of the next instruction, and the phase then.
    due: u64,
    due_phase: u64,
    /// The next one that others can notice.
    event: u64,
    /// The last tick of the delay before the next instruction.
    delay_end: u64,
    /// Where the program goes on after an instruction from the processor.
    resume: Option<(u64, u64)>,
    execution: u32,
    shift: u32,
    pins: u32,
    tx: Queue,
    rx: Queue,
    levels: Written,
    directions: Written,
}

/// A number of ones, turned to a first pad.
fn ones(count: u32, first: u32) -> u32 {
    let mask: u32 = if count >= 32 { !0 } else { (1 << count) - 1 };
    mask.rotate_left(first)
}

/// A field in which 0 stands for 32.
fn or_32(value: u32) -> u32 {
    if value == 0 {
        32
    } else {
        value
    }
}

/// The value after the operation of a MOV: as it is, inverted, bits reversed.
fn operated(value: u32, how: u8) -> u32 {
    match how {
        1 => !value,
        2 => value.reverse_bits(),
        _ => value,
    }
}

impl Machine {
    fn new(now: u64) -> Machine {
        Machine {
            x: 0,
            y: 0,
            isr: 0,
            osr: 0,
            shifted_in: 0,
            shifted_out: 32,
            pc: 0,
            enabled: false,
            stall: Stall::None,
            injected: None,
            by_processor: false,
            half_done: false,
            divider: 256,
            tick: now,
            phase: 0,
            due: HELD,
            due_phase: 0,
            event: HELD,
            delay_end: 0,
            resume: None,
            execution: 0x1_F000,
            shift: 0xC_0000,
            pins: 0x1400_0000,
            tx: Queue::new(4),
            rx: Queue::new(4),
            levels: (0, 0),
            directions: (0, 0),
        }
    }

    fn pull_threshold(&self) -> u32 {
        or_32(self.shift >> 25 & 31)
    }

    fn push_threshold(&self) -> u32 {
        or_32(self.shift >> 20 & 31)
    }

    fn after(&self, pc: u8) -> u8 {
        if pc as u32 == self.execution >> 12 & 31 {
            (self.execution >> 7 & 31) as u8
        } else {
            (pc + 1) % 32
        }
    }

    fn wants_pull(&self) -> bool {
        self.shift & AUTOPULL != 0 && self.shifted_out >= self.pull_threshold()
    }

    fn refill(&mut self) {
        (self.osr, self.shifted_out) = (self.tx.pop(), 0);
    }

    fn join_queues(&mut self) {
        let (rx, tx) = (self.shift & JOIN_RX != 0, self.shift & JOIN_TX != 0);
        let capacity = |both: bool, other: bool| if other { 0 } else { 4 + 4 * both as usize };
        self.tx = Queue::new(capacity(tx, rx));
        self.rx = Queue::new(capacity(rx, tx));
    }

    /// Cycle and phase of the first tick at or after a cycle.
    fn tick_from(&self, cycle: u64) -> (u64, u64) {
        let gap = ((cycle.max(self.tick + 1) - self.tick) << 8) - self.phase;
        let at = self.phase + gap.div_ceil(self.divider).max(1) * self.divider;
        (self.tick + (at >> 8), at & 255)
    }

    fn look_again(&mut self, cycle: u64) {
        if self.enabled || self.injected.is_some() {
            (self.due, self.due_phase) = self.tick_from(cycle);
        }
    }

    /// Bits that leave the OSR.
    fn shift_out(&mut self, count: u32) -> u32 {
        let value = match count {
            32 => std::mem::take(&mut self.osr),
            _ if self.shift & OUT_RIGHT != 0 => {
                let value = self.osr & ones(count, 0);
                self.osr >>= count;
                value
            }
            _ => {
                let value = self.osr >> (32 - count);
                self.osr <<= count;
                value
            }
        };
        self.shifted_out = (self.shifted_out + count).min(32);
        value
    }

    /// Does one of the jumps that need no pad. The value it tests, if any, steers loops.
    fn jumps(&mut self, condition: u8) -> bool {
        match condition {
            0 => true,
            1 => self.x == 0,
            2 => {
                self.x = self.x.wrapping_sub(1);
                self.x != !0
            }
            3 => self.y == 0,
            4 => {
                self.y = self.y.wrapping_sub(1);
                self.y != !0
            }
            5 => self.x != self.y,
            _ => self.shifted_out < self.pull_threshold(),
        }
    }

    fn decode(&self, word: u16) -> Instruction {
        let count = self.pins >> 29;
        let optional = self.execution & SIDE_OPTIONAL != 0 && count > 0;
        let delay_bits = 5 - count.min(5);
        let field = word as u32 >> 8 & 31;
        let side_bits = count.min(5) - optional as u32;
        let side = field >> delay_bits;
        let has_side = count > 0 && (!optional || side >> side_bits & 1 != 0);
        let first = self.pins >> 10 & 31;
        let (a, b) = ((word >> 5 & 7) as u8, (word & 31) as u8);
        let operation = match word >> 13 {
            0 => Operation::Jump,
            1 => Operation::Wait,
            2 => Operation::In,
            3 => Operation::Out,
            4 if a & 4 != 0 => Operation::Pull,
            4 => Operation::Push,
            5 => Operation::Move,
            6 => Operation::Interrupt,
            _ => Operation::Set,
        };
        Instruction {
            operation,
            a,
            b,
            delay: (field & ones(delay_bits, 0)) as u8,
            side_directions: self.execution & SIDE_DIRECTIONS != 0,
            side_pads: if has_side { ones(side_bits, first) } else { 0 },
            side: if has_side {
                (side & ones(side_bits, 0)).rotate_left(first)
            } else {
                0
            },
            pads: match operation {
                Operation::Out | Operation::Move => ones(self.pins >> 20 & 63, self.pins & 31),
                Operation::Set => ones(self.pins >> 26 & 7, self.pins >> 5 & 31),
                _ => 0,
            },
            calculates: match operation {
                Operation::Jump => a != 6,
                Operation::Move => matches!(a, 1 | 2) && matches!(b & 7, 1 | 2 | 3 | 6 | 7),
                Operation::Set | Operation::Out => matches!(a, 1 | 2),
                _ => false,
            },
        }
    }
}

/// One turn of a loop: where X, Y and the time were at its start, and which values that were not
/// zero steered its jumps.
struct Turn {
    head: u8,
    x: u32,
    y: u32,
    time: u64,
    /// The value, and how much X and Y count in it.
    tests: [(u32, u32, u32); 8],
    tested: usize,
    /// It only counted so far, so the next one will do the same.
    steady: bool,
}

impl Machine {
    /// Does the instructions that only calculate, until another one is next or a cycle is
    /// reached. Turns of a loop that only counts are done in one step.
    fn calculate(&mut self, program: &[Instruction; 32], until: u64, out: u32, enable: u32) {
        let waits = self.injected.is_some() || self.resume.is_some() || self.half_done || !self.enabled;
        if self.due >= until || waits || !self.tx.is_empty() && self.wants_pull() {
            return;
        }
        // In 256ths of a cycle since the first instruction was due.
        let (start, end) = (self.due, ((until - self.due).min(1 << 42)) << 8);
        let mut time = self.due_phase;
        let mut last = None;
        let mut turn = Turn {
            head: 32,
            x: 0,
            y: 0,
            time: 0,
            tests: [(0, 0, 0); 8],
            tested: 0,
            steady: false,
        };
        for _ in 0..LONGEST_RUN {
            let from = self.pc;
            let instruction = &program[from as usize];
            let shown = if instruction.side_directions { enable } else { out };
            if time >= end || !instruction.calculates || shown & instruction.side_pads != instruction.side {
                break;
            }
            let (a, b) = (instruction.a, instruction.b);
            let mut next = self.after(from);
            match instruction.operation {
                Operation::Jump => {
                    let test = match a {
                        1 | 2 => Some((self.x, 1, 0)),
                        3 | 4 => Some((self.y, 0, 1)),
                        5 => Some((self.x.wrapping_sub(self.y), 1, !0)),
                        _ => None,
                    };
                    if let Some(test) = test {
                        if test.0 == 0 || turn.tested == turn.tests.len() {
                            turn.steady = false;
                        } else {
                            turn.tests[turn.tested] = test;
                            turn.tested += 1;
                        }
                    }
                    if self.jumps(a) {
                        next = b;
                    }
                }
                Operation::Out => {
                    let count = or_32(b as u32);
                    // Others see the refill that follows.
                    let refills = self.shifted_out + count >= self.pull_threshold() && !self.tx.is_empty();
                    if self.wants_pull() || self.shift & AUTOPULL != 0 && refills {
                        break;
                    }
                    let value = self.shift_out(count);
                    *if a == 1 { &mut self.x } else { &mut self.y } = value;
                    turn.steady = false;
                }
                Operation::Move => {
                    let value = [0, self.x, self.y, 0, 0, 0, self.isr, self.osr][b as usize & 7];
                    *if a == 1 { &mut self.x } else { &mut self.y } = operated(value, b >> 3);
                    // `mov y, y` is the usual way to do nothing.
                    turn.steady &= a == b;
                }
                _ => {
                    *if a == 1 { &mut self.x } else { &mut self.y } = b as u32;
                    turn.steady = false;
                }
            }
            self.pc = next;
            let delay = instruction.delay as u64 * self.divider;
            let mut done_at = time;
            time += delay + self.divider;
            if next <= from {
                if turn.steady && turn.head == next {
                    let turns = self.repeat(&turn, time, end);
                    done_at += turns;
                    time += turns;
                }
                turn = Turn {
                    head: next,
                    x: self.x,
                    y: self.y,
                    time,
                    tested: 0,
                    steady: true,
                    ..turn
                };
            }
            last = Some((done_at, delay));
        }
        let Some((done_at, delay)) = last else { return };
        self.stall = Stall::None;
        (self.tick, self.phase) = (start + (done_at >> 8), done_at & 255);
        self.delay_end = if delay != 0 {
            start + ((done_at + delay) >> 8)
        } else {
            0
        };
        (self.due, self.due_phase) = (start + (time >> 8), time & 255);
    }

    /// Does more turns like the last one, as many as end before `end` and before a tested value
    /// gets to zero. Returns how long they take.
    fn repeat(&mut self, turn: &Turn, time: u64, end: u64) -> u64 {
        let (x, y) = (turn.x.wrapping_sub(self.x), turn.y.wrapping_sub(self.y));
        let length = time - turn.time;
        let mut turns = end.saturating_sub(time) / length;
        for &(value, of_x, of_y) in &turn.tests[..turn.tested] {
            let step = x.wrapping_mul(of_x).wrapping_add(y.wrapping_mul(of_y)) as i32;
            // `value` is from the turn that has just ended.
            let left = match step {
                0 => u64::MAX,
                1.. => (value as u64).div_ceil(step as u64) - 1,
                _ => ((1 << 32) - value as u64).div_ceil(step.unsigned_abs() as u64) - 1,
            };
            turns = turns.min(left);
        }
        self.x = self.x.wrapping_sub(x.wrapping_mul(turns as u32));
        self.y = self.y.wrapping_sub(y.wrapping_mul(turns as u32));
        turns * length
    }
}

/// A flag of IRQ and WAIT; with bit 4 the number of the machine is added to its two lowest bits.
fn flag(field: u8, machine: usize) -> u8 {
    if field & 16 != 0 {
        1 << (field & 4 | (field + machine as u8) & 3)
    } else {
        1 << (field & 7)
    }
}

pub struct Pio {
    machines: [Machine; MACHINES],
    words: [u16; 32],
    programs: [[Instruction; 32]; MACHINES],
    flags: u8,
    debug: u32,
    pub out: u32,
    pub enable: u32,
    bypass: u32,
}

impl Pio {
    pub fn new(now: u64) -> Pio {
        let mut pio = Pio {
            machines: [Machine::new(now); MACHINES],
            words: [0; 32],
            programs: [[Instruction::default(); 32]; MACHINES],
            flags: 0,
            debug: 0,
            out: 0,
            enable: 0,
            bypass: 0,
        };
        (0..MACHINES).for_each(|i| pio.decode(i));
        pio
    }

    fn decode(&mut self, i: usize) {
        self.programs[i] = self.words.map(|word| self.machines[i].decode(word));
    }

    /// A bit for each machine.
    /// Some state machine is at work.
    pub fn running(&self) -> bool {
        self.machines.iter().any(|machine| machine.enabled)
    }

    fn each(&self, test: impl Fn(&Machine) -> bool) -> u32 {
        let machines = self.machines.iter().enumerate();
        machines.fold(0, |bits, (i, machine)| bits | (test(machine) as u32) << i)
    }

    /// INTR: RX not empty, TX not full, and the first four flags.
    fn requests(&self) -> u32 {
        let (rx, tx) = (self.each(|m| !m.rx.is_empty()), self.each(|m| !m.tx.is_full()));
        rx | tx << 4 | (self.flags as u32 & 15) << 8
    }

    /// Brings what only calculates up to a cycle.
    fn settle(&mut self, until: u64) {
        for (machine, program) in self.machines.iter_mut().zip(&self.programs) {
            machine.calculate(program, until, self.out, self.enable);
        }
    }

    /// Finds the next instruction of each machine that others can notice.
    fn plan(&mut self) {
        for (machine, program) in self.machines.iter_mut().zip(&self.programs) {
            let mut ahead = *machine;
            ahead.calculate(program, HELD, self.out, self.enable);
            machine.event = ahead.due;
        }
    }

    fn next_event(&self) -> Option<u64> {
        let events = self.machines.iter().map(|machine| machine.event);
        events.min().filter(|&cycle| cycle != HELD)
    }

    /// Lets every machine that is due in this cycle do its instruction.
    fn cycle(&mut self, now: u64, input: u32, unsettled: bool) {
        let flags = self.flags;
        for i in 0..MACHINES {
            if self.machines[i].due == now {
                self.instruction(i, now, input, flags, unsettled);
            }
        }
        for machine in &self.machines {
            if machine.execution & STICKY != 0 && machine.enabled {
                let ((pads, levels), (turned, directions)) = (machine.levels, machine.directions);
                self.out = self.out & !pads | levels & pads;
                self.enable = self.enable & !turned | directions & turned;
            }
        }
        if self.flags != flags {
            self.flags_changed(now + 1);
        }
    }

    fn flags_changed(&mut self, now: u64) {
        for machine in &mut self.machines {
            if machine.stall == Stall::Flag && machine.due == HELD {
                machine.look_again(now);
            }
        }
    }

    /// Writes pads for OUT, SET and MOV; the side-set of the same instruction goes before them.
    fn drive(&mut self, i: usize, instruction: &Instruction, value: u32, data: u32, directions: bool) {
        let machine = &mut self.machines[i];
        let selected = data >> (machine.execution >> 19 & 31) & 1 != 0;
        let on = machine.execution & INLINE_ENABLE == 0 || selected;
        let pads = if on { instruction.pads } else { 0 };
        let covered = if instruction.side_directions == directions {
            instruction.side_pads
        } else {
            0
        };
        let (written, shown) = if directions {
            (&mut machine.directions, &mut self.enable)
        } else {
            (&mut machine.levels, &mut self.out)
        };
        *written = (pads, value);
        let pads = pads & !covered;
        *shown = *shown & !pads | value & pads;
    }

    /// `flags`: as they were when the cycle began. `unsettled`: a pad has just changed, and the
    /// new level is still on its way to `input`.
    fn instruction(&mut self, i: usize, now: u64, input: u32, flags: u8, unsettled: bool) {
        let machine = &mut self.machines[i];
        if machine.resume.is_none() {
            (machine.tick, machine.phase) = (now, machine.due_phase);
        }
        let instruction = match machine.injected {
            Some(word) => machine.decode(word),
            None => self.programs[i][machine.pc as usize],
        };
        let (a, b) = (instruction.a, instruction.b);
        if instruction.side_pads != 0 {
            let shown = if instruction.side_directions {
                &mut self.enable
            } else {
                &mut self.out
            };
            *shown = *shown & !instruction.side_pads | instruction.side;
        }
        let refills = instruction.operation != Operation::Out && machine.wants_pull() && !machine.tx.is_empty();
        let from_pads = input.rotate_right(machine.pins >> 15 & 31);
        let first_out = machine.pins & 31;
        let mut jump = None;
        let mut inject = None;
        let mut stall = Stall::None;
        // Tries again at the next tick, although nothing has to change for that.
        let mut again = false;
        match instruction.operation {
            Operation::Jump => {
                let go = match a {
                    6 => input >> (machine.execution >> 24 & 31) & 1 != 0,
                    _ => machine.jumps(a),
                };
                jump = go.then_some(b);
            }
            Operation::Wait if a & 3 == 2 => {
                let (flag, wanted) = (flag(b, i), a & 4 != 0);
                if (flags & flag != 0) != wanted {
                    stall = Stall::Flag;
                } else if wanted {
                    self.flags &= !flag;
                }
            }
            // The fourth source is reserved.
            Operation::Wait if a & 3 == 3 => {}
            Operation::Wait => {
                let first = if a & 3 == 1 { machine.pins >> 15 } else { 0 };
                let (pad, wanted) = ((b as u32 + first) & 31, a & 4 != 0);
                if (input >> pad & 1 != 0) != wanted {
                    stall = Stall::Pad(pad, wanted);
                    again = unsettled;
                }
            }
            Operation::In => {
                let count = or_32(b as u32);
                if !machine.half_done {
                    let value = match a {
                        0 => from_pads,
                        1 => machine.x,
                        2 => machine.y,
                        6 => machine.isr,
                        7 => machine.osr,
                        _ => 0,
                    };
                    let value = value & ones(count, 0);
                    machine.isr = match count {
                        32 => value,
                        _ if machine.shift & IN_RIGHT != 0 => machine.isr >> count | value << (32 - count),
                        _ => machine.isr << count | value,
                    };
                    machine.shifted_in = (machine.shifted_in + count).min(32);
                }
                if machine.shift & AUTOPUSH != 0 && machine.shifted_in >= machine.push_threshold() {
                    if machine.rx.is_full() {
                        machine.half_done = true;
                        stall = Stall::Rx;
                    } else {
                        machine.rx.push(machine.isr);
                        (machine.isr, machine.shifted_in) = (0, 0);
                    }
                }
            }
            Operation::Out if machine.wants_pull() => {
                stall = Stall::Tx;
                if !machine.tx.is_empty() {
                    machine.refill();
                    again = true;
                }
            }
            Operation::Out => {
                let count = or_32(b as u32);
                let value = machine.shift_out(count);
                let at_pads = value.rotate_left(first_out);
                match a {
                    1 => machine.x = value,
                    2 => machine.y = value,
                    5 => jump = Some(value as u8 & 31),
                    6 => (machine.isr, machine.shifted_in) = (value, count),
                    7 => inject = Some(value as u16),
                    _ => {}
                }
                if machine.wants_pull() && !machine.tx.is_empty() {
                    machine.refill();
                }
                if matches!(a, 0 | 4) {
                    self.drive(i, &instruction, at_pads, value, a == 4);
                }
            }
            Operation::Push => {
                let (only_if_full, block) = (a & 2 != 0, a & 1 != 0);
                if !only_if_full || machine.shifted_in >= machine.push_threshold() {
                    let full = machine.rx.is_full();
                    if full && block {
                        stall = Stall::Rx;
                    } else {
                        if full {
                            self.debug |= 1 << (RX_STALLED + i);
                        } else {
                            machine.rx.push(machine.isr);
                        }
                        (machine.isr, machine.shifted_in) = (0, 0);
                    }
                }
            }
            Operation::Pull => {
                let (only_if_empty, block) = (a & 2 != 0, a & 1 != 0);
                let not_yet = only_if_empty && machine.shifted_out < machine.pull_threshold();
                // With autopull, PULL does nothing while the OSR is full.
                let full = machine.shift & AUTOPULL != 0 && machine.shifted_out == 0;
                if not_yet || full {
                } else if !machine.tx.is_empty() {
                    machine.refill();
                } else if block {
                    stall = Stall::Tx;
                } else {
                    (machine.osr, machine.shifted_out) = (machine.x, 0);
                }
            }
            Operation::Move => {
                let value = match b & 7 {
                    0 => from_pads,
                    1 => machine.x,
                    2 => machine.y,
                    5 => {
                        let queue = if machine.execution & 16 == 0 {
                            &machine.tx
                        } else {
                            &machine.rx
                        };
                        if (queue.length as u32) < machine.execution & 15 {
                            !0
                        } else {
                            0
                        }
                    }
                    6 => machine.isr,
                    7 => machine.osr,
                    _ => 0,
                };
                let value = operated(value, b >> 3);
                match a {
                    0 => self.drive(i, &instruction, value.rotate_left(first_out), value, false),
                    1 => machine.x = value,
                    2 => machine.y = value,
                    4 => inject = Some(value as u16),
                    5 => jump = Some(value as u8 & 31),
                    6 => (machine.isr, machine.shifted_in) = (value, 0),
                    7 => (machine.osr, machine.shifted_out) = (value, 0),
                    _ => {}
                }
            }
            Operation::Interrupt => {
                let flag = flag(b, i);
                if a & 2 != 0 {
                    self.flags &= !flag;
                } else if machine.half_done {
                    if flags & flag != 0 {
                        stall = Stall::Flag;
                    }
                } else {
                    self.flags |= flag;
                    if a & 1 != 0 {
                        machine.half_done = true;
                        (stall, again) = (Stall::Flag, true);
                    }
                }
            }
            Operation::Set => match a {
                1 => machine.x = b as u32,
                2 => machine.y = b as u32,
                0 | 4 => {
                    let value = (b as u32).rotate_left(machine.pins >> 5 & 31);
                    self.drive(i, &instruction, value, !0, a == 4);
                }
                _ => {}
            },
        }

        let machine = &mut self.machines[i];
        // In every cycle without OUT, an empty OSR fills itself.
        if refills && machine.wants_pull() && !machine.tx.is_empty() {
            machine.refill();
        }
        machine.stall = stall;
        if stall != Stall::None {
            match stall {
                Stall::Rx => self.debug |= 1 << (RX_STALLED + i),
                Stall::Tx if !again => self.debug |= 1 << (TX_STALLED + i),
                _ => {}
            }
            // An instruction from the processor that has to wait takes the program's place.
            machine.resume = None;
            machine.due = HELD;
            if again {
                (machine.due, machine.due_phase) = machine.tick_from(now + 1);
            }
            return;
        }
        machine.half_done = false;
        machine.by_processor = false;
        let was_injected = machine.injected.is_some();
        machine.injected = inject;
        if let Some(pc) = jump {
            machine.pc = pc;
        } else if !was_injected {
            machine.pc = machine.after(machine.pc);
        }
        // An instruction that injects another one ignores its own delay.
        let delay = if inject.is_some() { 0 } else { instruction.delay as u64 };
        let resume = machine.resume.take();
        if !machine.enabled && inject.is_none() {
            machine.due = HELD;
            return;
        }
        match resume {
            Some((due, phase)) if jump.is_none() && delay == 0 && due != HELD => {
                (machine.due, machine.due_phase) = (due, phase);
            }
            Some(_) => {
                let (due, phase) = machine.tick_from(now + 1);
                (machine.due, machine.due_phase) = (due + ((delay * machine.divider) >> 8), phase);
            }
            None => {
                let next = machine.phase + (delay + 1) * machine.divider;
                (machine.due, machine.due_phase) = (machine.tick + (next >> 8), next & 255);
                let last_wait = machine.tick + ((next - machine.divider) >> 8);
                machine.delay_end = if delay != 0 { last_wait } else { 0 };
            }
        }
    }

    // The processor's side. The machines have done everything before the cycle `now`.

    fn push(&mut self, i: usize, word: u32, now: u64) -> bool {
        let machine = &mut self.machines[i];
        if machine.tx.is_full() {
            self.debug |= 1 << (TX_OVERFLOW + i);
            return false;
        }
        machine.tx.push(word);
        let elsewhere = !matches!(machine.stall, Stall::None | Stall::Tx) || machine.delay_end >= now;
        if machine.stall == Stall::Tx && machine.due == HELD {
            machine.look_again(now);
        } else if machine.wants_pull() && machine.tx.length == 1 && machine.enabled && elsewhere {
            // Between two OUTs the OSR fills at the next tick.
            machine.refill();
        }
        true
    }

    fn pop(&mut self, i: usize, now: u64) -> u32 {
        let machine = &mut self.machines[i];
        if machine.rx.is_empty() {
            self.debug |= 1 << (RX_UNDERFLOW + i);
            return 0;
        }
        let word = machine.rx.pop();
        if machine.stall == Stall::Rx && machine.due == HELD {
            machine.look_again(now);
        }
        word
    }

    fn control(&mut self, value: u32, now: u64) {
        for (i, machine) in self.machines.iter_mut().enumerate() {
            let bit = |first: usize| value >> (first + i) & 1 != 0;
            if bit(8) {
                // The clock divider starts over; its first tick comes in the next cycle.
                (machine.tick, machine.phase) = (now.saturating_sub(machine.divider >> 8), 0);
                if machine.due != HELD && !machine.by_processor {
                    (machine.due, machine.due_phase) = machine.tick_from(now);
                }
            }
            if bit(4) {
                (machine.isr, machine.shifted_in, machine.shifted_out) = (0, 0, 32);
                (machine.injected, machine.by_processor, machine.resume) = (None, false, None);
                (machine.half_done, machine.stall, machine.delay_end) = (false, Stall::None, 0);
                (machine.levels, machine.directions) = ((0, 0), (0, 0));
                machine.due = HELD;
                machine.look_again(now);
            }
            if bit(0) != machine.enabled {
                machine.enabled = bit(0);
                if machine.enabled && machine.due == HELD {
                    // One that stopped while it waited looks at its condition again.
                    machine.look_again(now);
                } else if !machine.enabled && machine.injected.is_none() {
                    machine.due = HELD;
                }
            }
        }
    }

    fn set_divider(&mut self, i: usize, value: u32, now: u64) {
        let machine = &mut self.machines[i];
        // A whole part of 0 stands for 65536.
        let divider = if value >> 16 == 0 { 1 << 24 } else { value as u64 >> 8 };
        let before = std::mem::replace(&mut machine.divider, divider);
        if machine.due != HELD && before != divider {
            // As many ticks as were left, at the new rate.
            let left = ((machine.due.max(now) - now) << 8).div_ceil(before);
            let next = left * divider;
            (machine.due, machine.due_phase) = (now + (next >> 8), next & 255);
            if left <= 1 {
                machine.delay_end = 0;
            }
        }
    }

    /// An instruction from the processor. It runs right away, whatever the divider says.
    /// The two cycles are inferred: `pio_sm_drain_tx_fifo` stores OUT NULL and loads FSTAT right
    /// behind it, and empties the OSR too only if that load comes too early to see the effect.
    fn inject(&mut self, i: usize, word: u16, now: u64) {
        let machine = &mut self.machines[i];
        machine.resume = Some(match machine.due {
            // An instruction that was waiting starts over.
            _ if machine.stall != Stall::None && machine.enabled => machine.tick_from(now + 2),
            HELD => (HELD, 0),
            due => (due.max(now + 2), machine.due_phase),
        });
        (machine.stall, machine.half_done) = (Stall::None, false);
        (machine.injected, machine.by_processor) = (Some(word), true);
        machine.due = now + 1;
    }

    fn write_machine(&mut self, i: usize, offset: u32, value: u32, now: u64) {
        let machine = &mut self.machines[i];
        match offset + pio0::SM0_CLKDIV {
            pio0::SM0_CLKDIV => self.set_divider(i, value, now),
            pio0::SM0_EXECCTRL => {
                machine.execution = value & 0x7FFF_FF9F;
                self.decode(i);
            }
            pio0::SM0_SHIFTCTRL => {
                let before = std::mem::replace(&mut machine.shift, value & 0xFFFF_0000);
                if (before ^ value) & (JOIN_RX | JOIN_TX) != 0 {
                    machine.join_queues();
                }
                if machine.stall != Stall::None && machine.due == HELD {
                    machine.look_again(now);
                }
            }
            pio0::SM0_INSTR => self.inject(i, value as u16, now),
            pio0::SM0_PINCTRL => {
                machine.pins = value;
                self.decode(i);
            }
            _ => {}
        }
    }

    fn read_machine(&self, i: usize, offset: u32) -> Option<u32> {
        let machine = &self.machines[i];
        Some(match offset + pio0::SM0_CLKDIV {
            pio0::SM0_CLKDIV => (machine.divider as u32) << 8,
            pio0::SM0_EXECCTRL => {
                let stalled = machine.injected.is_some() && machine.stall != Stall::None;
                machine.execution | (stalled as u32) << 31
            }
            pio0::SM0_SHIFTCTRL => machine.shift,
            pio0::SM0_ADDR => machine.pc as u32,
            pio0::SM0_INSTR => machine.injected.unwrap_or(self.words[machine.pc as usize]) as u32,
            pio0::SM0_PINCTRL => machine.pins,
            _ => return None,
        })
    }
}

/// The machine and its register, for an offset in the block.
fn machine_place(offset: u32) -> Option<(usize, u32)> {
    let offset = offset.checked_sub(pio0::SM0_CLKDIV)?;
    let i = (offset / SPACING) as usize;
    (i < MACHINES).then_some((i, offset % SPACING))
}

impl Soc {
    pub fn reset_pio(&mut self, n: usize) {
        self.pio[n] = Pio::new(self.now);
        self.pio_settled(n, None);
    }

    /// Brings pads, interrupts and the next event in line with a block. `before`: its outputs,
    /// if they were known.
    fn pio_settled(&mut self, n: usize, before: Option<(u32, u32)>) {
        let pio = &self.pio[n];
        let changed = before.map_or(!0, |(out, enable)| out ^ pio.out | enable ^ pio.enable);
        if changed != 0 {
            self.refresh_pads(changed as u64 & self.pins.with_pio[n]);
        }
        let requests = self.pio[n].requests();
        for (line, enable, force) in [
            (irq::PIO0_IRQ_0, pio0::IRQ0_INTE, pio0::IRQ0_INTF),
            (irq::PIO0_IRQ_1, pio0::IRQ1_INTE, pio0::IRQ1_INTF),
        ] {
            let read = |offset| self.value(id::PIO0 + n, offset);
            let high = requests & read(enable) | read(force) != 0;
            self.set_line(line + 2 * n as u32, high);
        }
        self.pio[n].plan();
        self.arm_pio(n);
    }

    fn arm_pio(&mut self, n: usize) {
        let next = self.pio[n].next_event();
        let source = [Source::Pio0, Source::Pio1][n];
        self.arm(source, next.map_or(NEVER, |cycle| self.cycles.time(cycle + 1)));
    }

    pub fn pio_due(&mut self, n: usize) {
        let before = (self.pio[n].out, self.pio[n].enable);
        self.run_pio(n, self.now);
        self.pio_settled(n, Some(before));
    }

    /// Lets the machines of a block do everything before a cycle.
    fn run_pio(&mut self, n: usize, until: u64) {
        while let Some(cycle) = self.pio[n].next_event().filter(|&cycle| cycle < until) {
            let pio = &mut self.pio[n];
            pio.settle(cycle);
            let input = self.pins.synchronised(cycle, pio.bypass as u64) as u32;
            pio.cycle(cycle, input, self.pins.last_change() + 2 > cycle);
            pio.plan();
        }
        self.pio[n].settle(until);
    }

    /// A machine may wait for this level.
    pub fn pio_input_changed(&mut self, pad: usize, high: bool) {
        for n in 0..2 {
            let now = self.now;
            let mut woken = false;
            for machine in &mut self.pio[n].machines {
                if machine.stall == Stall::Pad(pad as u32, high) && machine.due == HELD {
                    machine.look_again(now);
                    woken = true;
                }
            }
            if woken {
                self.pio[n].plan();
                self.arm_pio(n);
            }
        }
    }

    /// Whether a machine has room for a word (requests 0 to 3), or has one (4 to 7).
    pub fn pio_requests(&self, source: u32) -> u64 {
        let requests = self.pio[source as usize / 8].requests();
        let there = requests >> 4 & 15 | (requests & 15) << 4;
        if there >> (source % 8) & 1 != 0 {
            0
        } else {
            u64::MAX
        }
    }

    pub fn read_pio(&mut self, n: usize, offset: u32) -> Option<u32> {
        let now = self.now;
        self.pio[n].settle(now);
        if let pio0::RXF0..=pio0::RXF3 = offset {
            let word = self.pio[n].pop((offset - pio0::RXF0) as usize / 4, now);
            self.pio_settled(n, Some((self.pio[n].out, self.pio[n].enable)));
            return Some(word);
        }
        let pio = &self.pio[n];
        if let Some((i, offset)) = machine_place(offset) {
            return pio.read_machine(i, offset);
        }
        let status = |enable, force| {
            let read = |offset| self.value(id::PIO0 + n, offset);
            pio.requests() & read(enable) | read(force)
        };
        // GPIO30 and 31 do not exist.
        const PADS: u32 = (1 << crate::pins::GPIOS) - 1;
        Some(match offset {
            pio0::CTRL => pio.each(|machine| machine.enabled),
            pio0::FSTAT => {
                pio.each(|machine| machine.rx.is_full())
                    | pio.each(|machine| machine.rx.is_empty()) << 8
                    | pio.each(|machine| machine.tx.is_full()) << 16
                    | pio.each(|machine| machine.tx.is_empty()) << 24
            }
            pio0::FDEBUG => pio.debug,
            pio0::FLEVEL => pio.machines.iter().rev().fold(0, |levels, machine| {
                levels << 8 | (machine.rx.length as u32) << 4 | machine.tx.length as u32
            }),
            pio0::IRQ => pio.flags as u32,
            pio0::INPUT_SYNC_BYPASS => pio.bypass,
            pio0::DBG_PADOUT => pio.out & PADS,
            pio0::DBG_PADOE => pio.enable & PADS,
            // 32 instructions, 4 machines, 4 words in each queue
            pio0::DBG_CFGINFO => 32 << 16 | 4 << 8 | 4,
            pio0::INTR => pio.requests(),
            pio0::IRQ0_INTS => status(pio0::IRQ0_INTE, pio0::IRQ0_INTF),
            pio0::IRQ1_INTS => status(pio0::IRQ1_INTE, pio0::IRQ1_INTF),
            _ => return None,
        })
    }

    /// `kind`: a plain write, or one that flips, sets or clears bits.
    pub fn write_pio(&mut self, n: usize, kind: u32, offset: u32, value: u32) {
        // A store reaches the block one cycle after the instruction began, a load at once. The
        // SDK's `pio_sm_drain_tx_fifo` depends on it.
        let now = self.now + 1;
        let before = (self.pio[n].out, self.pio[n].enable);
        self.run_pio(n, now);
        let old = match offset {
            pio0::RXF0..=pio0::RXF3 | pio0::TXF0..=pio0::TXF3 => 0,
            _ => self
                .read_pio(n, offset)
                .unwrap_or_else(|| self.value(id::PIO0 + n, offset)),
        };
        let combined = crate::block::combine(kind, old, value);
        let pio = &mut self.pio[n];
        if let Some((i, offset)) = machine_place(offset) {
            pio.write_machine(i, offset, combined, now);
            return self.pio_settled(n, Some(before));
        }
        match offset {
            pio0::CTRL => pio.control(combined, now),
            pio0::FDEBUG => {
                // One that still stalls sets its bit again.
                pio.debug = pio.debug & !value
                    | pio.each(|machine| machine.stall == Stall::Rx) << RX_STALLED
                    | pio.each(|machine| machine.stall == Stall::Tx) << TX_STALLED;
            }
            pio0::TXF0..=pio0::TXF3 => {
                let i = (offset - pio0::TXF0) as usize / 4;
                if !pio.push(i, value, now) {
                    self.note(Severity::Warning, "pio-fifo-overflow", (4 * n + i) as u32, || {
                        format!("the TX FIFO of machine {i} in PIO{n} was full; the word is lost")
                    });
                }
            }
            pio0::IRQ | pio0::IRQ_FORCE => {
                let flags = pio.flags;
                pio.flags = match offset {
                    pio0::IRQ => flags & !(value as u8),
                    _ => flags | value as u8,
                };
                if pio.flags != flags {
                    pio.flags_changed(now);
                }
            }
            pio0::INPUT_SYNC_BYPASS => pio.bypass = combined,
            pio0::INSTR_MEM0..=pio0::INSTR_MEM31 => {
                let place = (offset - pio0::INSTR_MEM0) as usize / 4;
                pio.words[place] = value as u16;
                for i in 0..MACHINES {
                    pio.programs[i][place] = pio.machines[i].decode(value as u16);
                }
            }
            pio0::IRQ0_INTE | pio0::IRQ0_INTF | pio0::IRQ1_INTE | pio0::IRQ1_INTF => {
                self.set_value(id::PIO0 + n, offset, combined & 0xFFF);
            }
            _ => {}
        }
        self.pio_settled(n, Some(before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers without a pattern, the same in every run (xorshift).
    struct Random(u64);

    impl Random {
        fn next(&mut self, below: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 32) as u32 % below
        }

        /// Often small, sometimes of any size.
        fn number(&mut self) -> u32 {
            let bits = self.next(32);
            self.next(!0) >> bits
        }
    }

    /// Four machines with programs that make no sense but use everything.
    fn any_program(random: &mut Random) -> Pio {
        let mut pio = Pio::new(0);
        // Half of them mostly count.
        let counting = random.next(2) == 0;
        pio.words = std::array::from_fn(|_| {
            let word = random.next(1 << 16) as u16;
            match random.next(4) {
                0 => word,
                1 if counting => 0xA020 | word & 0x0F42,
                _ if counting => word & 0x0FBF,
                _ => word,
            }
        });
        for i in 0..MACHINES {
            let machine = &mut pio.machines[i];
            let (bottom, top) = (random.next(32), random.next(32));
            machine.execution = random.next(1 << 31) & !(31 << 12 | 31 << 7) | top << 12 | bottom << 7;
            machine.pins = random.next(1 << 29) | random.next(6) << 29;
            machine.shift = random.next(1 << 30);
            machine.divider = 256 + random.number() as u64 % 5000;
            (machine.x, machine.y) = (random.number(), random.number());
            machine.pc = random.next(32) as u8;
            (machine.enabled, machine.due) = (true, random.next(9) as u64);
            pio.decode(i);
        }
        pio
    }

    fn state(pio: &Pio) -> String {
        let machines = pio.machines.iter().map(|m| {
            let numbers = [m.x, m.y, m.isr, m.osr, m.shifted_in, m.shifted_out, m.pc as u32];
            let waiting = [&m.tx, &m.rx].map(|queue| queue.length);
            let times = (m.tick, m.phase, m.due as i64, m.due_phase, m.delay_end);
            format!("{numbers:x?} {waiting:?} {times:?} {:?}\n", m.injected)
        });
        let pads = (pio.out, pio.enable, pio.flags, pio.debug);
        machines.collect::<String>() + &format!("{pads:x?}")
    }

    #[test]
    fn calculating_ahead_gives_what_single_steps_give() {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        let mut saved = 0u64;
        for case in 0..300 {
            let mut ahead = any_program(&mut random);
            let mut steps = any_program(&mut Random(1));
            (steps.machines, steps.words, steps.programs) = (ahead.machines, ahead.words, ahead.programs);
            let input = random.next(!0);
            let mut now = 0;
            for _ in 0..12 {
                now += 1 + random.number() as u64 % 3000;
                ahead.plan();
                while let Some(cycle) = ahead.next_event().filter(|&cycle| cycle < now) {
                    ahead.settle(cycle);
                    ahead.cycle(cycle, input, false);
                    ahead.plan();
                    saved = saved.wrapping_sub(1);
                }
                ahead.settle(now);
                while let Some(cycle) = steps.machines.iter().map(|m| m.due).min().filter(|&cycle| cycle < now) {
                    steps.cycle(cycle, input, false);
                    saved = saved.wrapping_add(1);
                }
                assert_eq!(state(&ahead), state(&steps), "program {case}, cycle {now}");
                let (i, word) = (random.next(4) as usize, random.number());
                for pio in [&mut ahead, &mut steps] {
                    pio.push(i, word, now);
                    pio.pop(i ^ 1, now);
                }
            }
        }
        assert!(saved > 10_000, "it hardly ever calculated ahead: {saved}");
    }

    /// The first machine with a program, about to start.
    fn machine_with(words: &[u16]) -> Pio {
        let mut pio = Pio::new(0);
        pio.words[..words.len()].copy_from_slice(words);
        pio.decode(0);
        (pio.machines[0].enabled, pio.machines[0].due) = (true, 0);
        pio
    }

    fn step_until(pio: &mut Pio, end: u64, input: u32) {
        while pio.machines[0].due < end {
            pio.cycle(pio.machines[0].due, input, false);
        }
    }

    #[test]
    fn a_loop_that_does_more_than_count_is_not_skipped() {
        // mov x, ::y; jmp y--, 0
        let mut pio = machine_with(&[0xA032, 0x0080]);
        pio.machines[0].y = 10_000;
        pio.settle(1000);
        let machine = &pio.machines[0];
        assert_eq!((machine.y, machine.x), (9500, 9501u32.reverse_bits()));
    }

    #[test]
    fn out_to_the_isr_sets_its_count() {
        // out isr, 8; push iffull noblock; jmp 2. Datasheet 3.4.5.2
        let mut pio = machine_with(&[0x60C8, 0x8040, 0x0002]);
        let machine = &mut pio.machines[0];
        (machine.osr, machine.shifted_out) = (0xAB, 0);
        machine.shift |= 8 << 20;
        step_until(&mut pio, 10, 0);
        assert_eq!(pio.pop(0, 10), 0xAB);
    }

    #[test]
    fn wait_goes_on_at_the_level_it_names() {
        for (wait, waits_at) in [(0x2085, 0), (0x2005, 1 << 5)] {
            // wait 1 (or 0) gpio 5; set x, 7; jmp 2
            let mut pio = machine_with(&[wait, 0xE027, 0x0002]);
            step_until(&mut pio, 10, waits_at);
            assert_eq!(pio.machines[0].x, 0);
            pio.machines[0].look_again(10);
            step_until(&mut pio, 20, waits_at ^ 1 << 5);
            assert_eq!(pio.machines[0].x, 7);
        }
    }

    #[test]
    fn wait_for_a_flag_takes_it_away_only_when_it_is_set() {
        for (wait, waits_at) in [(0x20C0, 0), (0x2040, 1)] {
            // wait 1 (or 0) irq 0; set x, 7; jmp 2
            let mut pio = machine_with(&[wait, 0xE027, 0x0002]);
            pio.flags = waits_at;
            step_until(&mut pio, 10, 0);
            assert_eq!((pio.machines[0].x, pio.flags), (0, waits_at));
            pio.flags = waits_at ^ 1;
            pio.flags_changed(10);
            step_until(&mut pio, 20, 0);
            // Datasheet 3.4.3.2: WAIT 1 IRQ clears the flag.
            assert_eq!((pio.machines[0].x, pio.flags), (7, 0));
        }
    }
}
