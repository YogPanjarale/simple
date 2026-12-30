//! MCPWM, the PWM for motors: two groups on the ESP32 and ESP32-S3, one on the ESP32-C6. A group
//! has three timers, three operators (two comparators, two generators, dead time, carrier and
//! fault handler each), three fault and three sync inputs, and a capture timer with three
//! channels.
//!
//! The counters are worked out from the time. An event is asked for only where something happens:
//! a generator acts, a value is taken over, an interrupt is wanted or another timer is set.
//!
//! Sources: `soc/mcpwm_reg.h` of the three chips, `hal/mcpwm_ll.h`, `driver/mcpwm` and what
//! `driver/test_apps/mcpwm` of ESP-IDF 5.2.3 expects of the real part. "Reference manual" is the
//! MCPWM chapter of the ESP32's Technical Reference Manual.

use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{Model, Source, Sys};
use silicon::time::{Ps, NEVER, SEC};

/// The clock in front of the prescaler on the ESP32 and the S3, PLL_160M
/// (`soc/clk_tree_defs.h`). The C6 selects and divides its clock in PCR.
const PLL_160M: u64 = 160_000_000;

// Offsets (`mcpwm_reg.h`, the same on all three chips). Four words per timer, fourteen per
// operator.
const CLK_CFG: u32 = 0x00;
const TIMER0: u32 = 0x04;
const SYNCI_CFG: u32 = 0x34;
const TIMERSEL: u32 = 0x38;
const OPERATOR0: u32 = 0x3c;
const OPERATOR_SIZE: u32 = 0x38;
const FAULT_DETECT: u32 = 0xe4;
const CAP_TIMER_CFG: u32 = 0xe8;
const CAP_PHASE: u32 = 0xec;
const CAP_CONFIG: u32 = 0xf0;
const CAP_VALUE: u32 = 0xfc;
const CAP_STATUS: u32 = 0x108;
const UPDATE_CFG: u32 = 0x10c;
const INT_ENA: u32 = 0x110;
const INT_RAW: u32 = 0x114;
const INT_ST: u32 = 0x118;
const INT_CLR: u32 = 0x11c;

// Registers of an operator, from its first.
const STMP_CFG: u32 = 0x00;
const COMPARE: u32 = 0x04;
const GEN_CFG: u32 = 0x0c;
const FORCE: u32 = 0x10;
const ACTIONS: u32 = 0x14;
const DT_CFG: u32 = 0x1c;
const DT_FED: u32 = 0x20;
const DT_RED: u32 = 0x24;
const CARRIER: u32 = 0x28;
const FH_CFG0: u32 = 0x2c;
const FH_CFG1: u32 = 0x30;
const FH_STATUS: u32 = 0x34;

// TIMERn_CFG0, CFG1 and SYNC
const PRESCALE: Field = Field(0, 8);
const PERIOD: Field = Field(8, 16);
const PERIOD_METHOD: Field = Field(24, 2);
const START: Field = Field(0, 3);
const MODE: Field = Field(3, 2);
const SYNCI_EN: Field = Field(0, 1);
const SYNC_SW: Field = Field(1, 1);
const SYNCO_SEL: Field = Field(2, 2);
const PHASE: Field = Field(4, 16);
const PHASE_DOWN: Field = Field(20, 1);
// DTn_CFG; S0 to S8 of the reference manual's picture of the dead time.
const DT_DEB: Field = Field(8, 1);
const DT_A_SWAP: Field = Field(9, 1);
const DT_B_SWAP: Field = Field(10, 1);
const DT_RED_FROM_B: Field = Field(11, 1);
const DT_FED_FROM_B: Field = Field(12, 1);
const DT_RED_INVERT: Field = Field(13, 1);
const DT_FED_INVERT: Field = Field(14, 1);
const DT_A_BYPASS: Field = Field(15, 1);
const DT_B_BYPASS: Field = Field(16, 1);
const DT_TIMER_CLOCK: Field = Field(17, 1);
// CARRIERn_CFG
const CARRIER_EN: Field = Field(0, 1);
const CARRIER_PRESCALE: Field = Field(1, 4);
const CARRIER_DUTY: Field = Field(5, 3);
const CARRIER_FIRST: Field = Field(8, 4);
const CARRIER_OUT_INVERT: Field = Field(12, 1);
const CARRIER_IN_INVERT: Field = Field(13, 1);
// CAP_TIMER_CFG and CAP_CHn_CFG
const CAP_EN: Field = Field(0, 1);
const CAP_SYNCI_EN: Field = Field(1, 1);
const CAP_SYNCI_SEL: Field = Field(2, 3);
const CAP_SYNC_SW: Field = Field(5, 1);
const CH_NEGATIVE: Field = Field(1, 1);
const CH_POSITIVE: Field = Field(2, 1);
const CH_PRESCALE: Field = Field(3, 8);
const CH_INVERT: Field = Field(11, 1);
const CH_SOFT: Field = Field(12, 1);

// Interrupt bits (`mcpwm_ll.h`, MCPWM_LL_EVENT_*).
const INT_STOP: u32 = 0;
const INT_TEZ: u32 = 3;
const INT_TEP: u32 = 6;
const INT_FAULT: u32 = 9;
const INT_FAULT_END: u32 = 12;
const INT_COMPARE: u32 = 15;
const INT_CBC: u32 = 21;
const INT_OST: u32 = 24;
const INT_CAPTURE: u32 = 27;

// What can take over a shadow register. The bits of TEZ, TEP and sync are those of the update
// methods of compare values, actions and dead times.
const AT_TEZ: u32 = 1;
const AT_TEP: u32 = 2;
const AT_SYNC: u32 = 4;
const AT_TEA: u32 = 8;
const AT_TEB: u32 = 16;
/// Right after a write.
const AT_ONCE: u32 = 0;

// Shadow registers of an operator that wait.
const WAITS_A: u8 = 1;
const WAITS_ACTIONS: u8 = 4;
const WAITS_FORCE: u8 = 8;
const WAITS_FED: u8 = 16;
const WAITS_RED: u8 = 32;

// Events of the action qualifier, in the order of the fields in GENn_A: TEZ, TEP, TEA, TEB, T0
// and T1.
const TEA: usize = 2;
const T0: usize = 4;
/// From the lowest priority to the highest, counting up and counting down. Reference manual,
/// "PWM Timing and Priority".
const PRIORITY: [[usize; 6]; 2] = [[0, 2, 3, 5, 4, 1], [1, 2, 3, 5, 4, 0]];

/// Ticks of a clock of `hz / divisor` that are over after `time`.
fn over(time: Ps, hz: u64, divisor: u64) -> u64 {
    (time as u128 * hz as u128 / (divisor as u128 * SEC as u128)) as u64
}

/// The first picosecond at which `n` such ticks are over.
fn after(n: u64, hz: u64, divisor: u64) -> Ps {
    let time = (n as u128 * divisor as u128 * SEC as u128).div_ceil(hz.max(1) as u128);
    time.min(NEVER as u128 / 4) as u64
}

#[derive(Clone, Copy)]
struct Timer {
    /// 0 frozen, 1 up, 2 down, 3 up and down.
    mode: u32,
    started: bool,
    /// The active register.
    period: u32,
    period_waits: bool,
    /// Latched when the timer starts.
    prescale: u64,
    /// Ticks per second are `hz / divisor`.
    hz: u64,
    divisor: u64,
    /// The place in the cycle, at `anchor` while the timer runs.
    anchor: Ps,
    phase: u32,
    /// The first tick after `anchor` that has not been looked at.
    next: u64,
    /// Stop at zero (1) or at the peak (2), from this tick on.
    stop: u32,
    stop_from: u64,
    /// When a sync signal last set it: a ring of timers ends there.
    synced: Ps,
}

impl Timer {
    fn new() -> Timer {
        Timer {
            mode: 0,
            started: false,
            period: 0xff,
            period_waits: false,
            prescale: 1,
            hz: 0,
            divisor: 1,
            anchor: 0,
            phase: 0,
            next: 0,
            stop: 0,
            stop_from: 0,
            synced: NEVER,
        }
    }

    fn runs(&self) -> bool {
        self.started && self.mode != 0 && self.hz != 0
    }

    /// Ticks of a full cycle.
    fn length(&self) -> u32 {
        match self.mode {
            3 => (2 * self.period).max(1),
            _ => self.period + 1,
        }
    }

    fn phase_at(&self, t: Ps) -> u32 {
        if !self.runs() {
            return self.phase;
        }
        let ticks = over(t.saturating_sub(self.anchor), self.hz, self.divisor);
        ((self.phase as u64 + ticks) % self.length() as u64) as u32
    }

    /// Count and whether it goes down, at a place in the cycle.
    fn count(&self, phase: u32) -> (u32, bool) {
        match self.mode {
            2 => (self.period.saturating_sub(phase), true),
            3 if phase >= self.period && self.period != 0 => (2 * self.period - phase, true),
            _ => (phase.min(self.period), false),
        }
    }

    /// The place in the cycle of a count and a direction.
    fn place(&self, count: u32, down: bool) -> u32 {
        let count = count.min(self.period);
        match self.mode {
            2 => self.period - count,
            3 if down => (2 * self.period - count) % self.length(),
            _ => count % self.length(),
        }
    }

    /// Moves the anchor to the last tick at or before `t`.
    fn rebase(&mut self, t: Ps) {
        if !self.runs() {
            self.anchor = t;
            return;
        }
        let ticks = over(t.saturating_sub(self.anchor), self.hz, self.divisor);
        self.phase = ((self.phase as u64 + ticks) % self.length() as u64) as u32;
        self.anchor += after(ticks, self.hz, self.divisor);
        self.next = self.next.saturating_sub(ticks);
        self.stop_from = self.stop_from.saturating_sub(ticks);
    }

    /// The first tick not looked at whose place is `phase`.
    fn tick_of(&self, phase: u32) -> u64 {
        let length = self.length() as u64;
        let at = (self.phase as u64 + self.next) % length;
        self.next + (phase as u64 + length - at) % length
    }
}

/// An edge of the dead time: the output follows the input at once in one direction and late in the
/// other.
#[derive(Clone, Copy, Default)]
struct Delay {
    out: bool,
    /// When the late edge comes.
    due: Option<Ps>,
}

impl Delay {
    /// `rising`: the rising edge is the late one.
    fn follow(&mut self, input: bool, rising: bool, now: Ps, time: Ps) -> bool {
        if input == rising && input != self.out && time != 0 {
            match self.due {
                None => self.due = Some(now + time),
                Some(due) if due <= now => (self.out, self.due) = (input, None),
                Some(_) => {}
            }
        } else {
            (self.out, self.due) = (input, None);
        }
        self.out
    }
}

#[derive(Clone, Copy, Default)]
struct Operator {
    // Active registers.
    compare: [u32; 2],
    actions: [u32; 2],
    force: u32,
    fed: u32,
    red: u32,
    waits: u8,
    /// Outputs of the action qualifier.
    generators: [bool; 2],
    delays: [Delay; 2],
    /// Carrier: when the input rose, and the next edge.
    rose: [Option<Ps>; 2],
    edge: [Ps; 2],
    /// Fault handler: cycle-by-cycle and one-shot, with the levels they hold.
    cbc: Option<[Option<bool>; 2]>,
    ost: Option<[Option<bool>; 2]>,
    /// What leaves the operator.
    out: [bool; 2],
}

#[derive(Clone, Copy, Default)]
struct Capture {
    value: u32,
    falling: bool,
    /// Rising edges since the last one that the prescaler let through.
    edges: u32,
    /// The next falling edge belongs to a rising edge that got through.
    armed: bool,
}

pub struct Mcpwm {
    r: Regs,
    group: usize,
    source: Source,
    interrupt: u8,
    /// Matrix signals: first output, first sync, fault and capture input.
    out: u8,
    inputs: [u8; 3],
    raw: u32,
    timers: [Timer; 3],
    operators: [Operator; 3],
    /// Levels of the sync, fault and capture inputs, as last seen.
    seen: [[bool; 3]; 3],
    faults: [bool; 3],
    channels: [Capture; 3],
    /// Capture counter: its value at `cap_anchor`, and its rate.
    cap_count: u32,
    cap_anchor: Ps,
    cap_hz: u64,
}

impl Mcpwm {
    /// The C3 has none; the block is never reached there.
    pub fn new(s: &Sys, group: usize) -> Mcpwm {
        let (interrupt, out, inputs, block) = match (s.model, group) {
            (Model::Esp32, 0) => (
                esp32::ETS_PWM0_INTR_SOURCE,
                esp32::PWM0_OUT0A_IDX,
                [esp32::PWM0_SYNC0_IN_IDX, esp32::PWM0_F0_IN_IDX, esp32::PWM0_CAP0_IN_IDX],
                "PWM0",
            ),
            (Model::Esp32, _) => (
                esp32::ETS_PWM1_INTR_SOURCE,
                esp32::PWM1_OUT0A_IDX,
                [esp32::PWM1_SYNC0_IN_IDX, esp32::PWM1_F0_IN_IDX, esp32::PWM1_CAP0_IN_IDX],
                "PWM0",
            ),
            (Model::S3, 0) => (
                s3::ETS_PWM0_INTR_SOURCE,
                s3::PWM0_OUT0A_IDX,
                [s3::PWM0_SYNC0_IN_IDX, s3::PWM0_F0_IN_IDX, s3::PWM0_CAP0_IN_IDX],
                "PWM0",
            ),
            (Model::S3, _) => (
                s3::ETS_PWM1_INTR_SOURCE,
                s3::PWM1_OUT0A_IDX,
                [s3::PWM1_SYNC0_IN_IDX, s3::PWM1_F0_IN_IDX, s3::PWM1_CAP0_IN_IDX],
                "PWM0",
            ),
            (Model::C6, _) => (
                c6::ETS_MCPWM0_INTR_SOURCE,
                c6::PWM0_OUT0A_IDX,
                [c6::PWM0_SYNC0_IN_IDX, c6::PWM0_F0_IN_IDX, c6::PWM0_CAP0_IN_IDX],
                "MCPWM",
            ),
            (Model::C3, _) => (0, 0, [0; 3], ""),
        };
        let operator = Operator {
            edge: [NEVER; 2],
            ..Operator::default()
        };
        Mcpwm {
            r: Regs::new(s.table, block, 0x200),
            group,
            source: if group == 0 { Source::Mcpwm0 } else { Source::Mcpwm1 },
            interrupt,
            out,
            inputs,
            raw: 0,
            timers: [Timer::new(); 3],
            operators: [operator; 3],
            seen: [[false; 3]; 3],
            faults: [false; 3],
            channels: [Capture::default(); 3],
            cap_count: 0,
            cap_anchor: 0,
            cap_hz: 0,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        if s.model == Model::C3 {
            return;
        }
        *self = Mcpwm::new(s, self.group);
        s.cancel(self.source);
        s.set_irq(self.interrupt, false);
        for n in 0..6 {
            p.set(s, self.out + n, false);
        }
    }

    // Clocks

    /// The clock behind the prescalers of the group.
    fn source_hz(s: &Sys) -> u64 {
        match s.model {
            Model::C6 => s.hz.pwm,
            _ => PLL_160M,
        }
    }

    /// The divider from that clock to PWM_clk.
    fn group_divider(&self) -> u64 {
        PRESCALE.get(self.r[CLK_CFG]) as u64 + 1
    }

    /// The capture timer counts APB_CLK; on the C6 it shares the clock of the group.
    fn capture_hz(&self, s: &Sys) -> u64 {
        match s.model {
            Model::C6 => s.hz.pwm / self.group_divider(),
            _ => s.hz.apb,
        }
    }

    fn capture_count(&self, t: Ps) -> u32 {
        if !CAP_EN.on(self.r[CAP_TIMER_CFG]) {
            return self.cap_count;
        }
        let ticks = over(t.saturating_sub(self.cap_anchor), self.cap_hz, 1);
        self.cap_count.wrapping_add(ticks as u32)
    }

    fn set_capture_count(&mut self, t: Ps, count: u32) {
        (self.cap_count, self.cap_anchor) = (count, t);
    }

    /// The clocks of the chip changed.
    pub fn retime(&mut self, s: &mut Sys, p: &mut Pins) {
        if s.model == Model::C3 {
            return;
        }
        self.advance(s, p);
        let now = s.now;
        let (source, group) = (Mcpwm::source_hz(s), self.group_divider());
        for timer in &mut self.timers {
            timer.rebase(now);
            (timer.hz, timer.divisor) = (source, group * timer.prescale);
        }
        let count = self.capture_count(now);
        self.set_capture_count(now, count);
        self.cap_hz = self.capture_hz(s);
        self.arm(s);
    }

    // Events

    fn selected(&self, operator: usize) -> usize {
        (self.r[TIMERSEL] >> (2 * operator) & 3).min(2) as usize
    }

    fn operators_of(&self, timer: usize) -> impl Iterator<Item = usize> {
        let select = self.r[TIMERSEL];
        (0..3).filter(move |&o| (select >> (2 * o) & 3).min(2) as usize == timer)
    }

    fn register(&self, operator: usize, offset: u32) -> u32 {
        self.r[OPERATOR0 + OPERATOR_SIZE * operator as u32 + offset]
    }

    fn timer_register(&self, timer: usize, offset: u32) -> u32 {
        self.r[TIMER0 + 16 * timer as u32 + offset]
    }

    /// UPDATE_CFG: the global enable and the one of the operator.
    fn updates(&self, operator: usize) -> bool {
        let config = self.r[UPDATE_CFG];
        config & 1 != 0 && config >> (2 + 2 * operator) & 1 != 0
    }

    /// Whether a shadow register with update method `method` is taken over at `cause`.
    fn takes(method: u32, cause: u32, force: bool) -> bool {
        // The last bit of a method switches updates off.
        let (off, mask) = if force {
            // TEZ, TEP, TEA, TEB, sync
            let at = [AT_TEZ, AT_TEP, AT_TEA, AT_TEB, AT_SYNC];
            let mask = (0..5).filter(|&n| method >> n & 1 != 0).fold(0, |all, n| all | at[n]);
            (method & 32 != 0, mask)
        } else {
            (method & 8 != 0, method & 7)
        };
        !off && match cause {
            AT_ONCE => method == 0,
            _ => mask & cause != 0,
        }
    }

    fn method(&self, operator: usize, waits: u8) -> (u32, bool) {
        let stamps = self.register(operator, STMP_CFG);
        let dead = self.register(operator, DT_CFG);
        match waits {
            WAITS_A => (stamps & 15, false),
            2 => (stamps >> 4 & 15, false),
            WAITS_ACTIONS => (self.register(operator, GEN_CFG) & 15, false),
            WAITS_FORCE => (self.register(operator, FORCE) & 63, true),
            WAITS_FED => (dead & 15, false),
            _ => (dead >> 4 & 15, false),
        }
    }

    /// Whether something waits that `cause` would take over.
    fn would_transfer(&self, operator: usize, cause: u32) -> bool {
        let waits = self.operators[operator].waits;
        self.updates(operator)
            && (0..6).any(|bit| {
                let one = 1 << bit;
                let (method, force) = self.method(operator, one);
                waits & one != 0 && Mcpwm::takes(method, cause, force)
            })
    }

    /// Takes over the shadow registers that `cause` moves; `all`: a forced update.
    fn transfer(&mut self, operator: usize, cause: u32, all: bool) {
        for bit in 0..6 {
            let one = 1u8 << bit;
            let (method, force) = self.method(operator, one);
            let taken = all || self.updates(operator) && Mcpwm::takes(method, cause, force);
            if self.operators[operator].waits & one == 0 || !taken {
                continue;
            }
            let compare = [0, 1].map(|n| self.register(operator, COMPARE + 4 * n) & 0xffff);
            let actions = [0, 1].map(|n| self.register(operator, ACTIONS + 4 * n));
            let [forced, fed, red] = [FORCE, DT_FED, DT_RED].map(|offset| self.register(operator, offset));
            let state = &mut self.operators[operator];
            state.waits &= !one;
            match one {
                WAITS_A => state.compare[0] = compare[0],
                2 => state.compare[1] = compare[1],
                WAITS_ACTIONS => state.actions = actions,
                WAITS_FORCE => {
                    state.force = forced;
                    for (n, generator) in state.generators.iter_mut().enumerate() {
                        // Continuous software force: 1 low, 2 high.
                        match forced >> (6 + 2 * n) & 3 {
                            1 => *generator = false,
                            2 => *generator = true,
                            _ => {}
                        }
                    }
                }
                WAITS_FED => state.fed = fed & 0xffff,
                _ => state.red = red & 0xffff,
            }
        }
    }

    /// The events of an operator at a count.
    fn events(&self, operator: usize, count: u32, down: bool, period: u32) -> [bool; 6] {
        let compare = self.operators[operator].compare;
        // Up and down, zero belongs to the way up and the peak to the way down.
        let mode = self.timers[self.selected(operator)].mode;
        let zero = count == 0 && !(mode == 3 && down);
        let peak = count == period && !(mode == 3 && !down && period != 0);
        [zero, peak, count == compare[0], count == compare[1], false, false]
    }

    /// Lets the generators of an operator act on the events that happened together.
    fn act(&mut self, operator: usize, events: [bool; 6], down: bool) {
        let state = &mut self.operators[operator];
        for n in 0..2 {
            // A continuous force holds its level whatever happens.
            if matches!(state.force >> (6 + 2 * n) & 3, 1 | 2) {
                continue;
            }
            let actions = state.actions[n] >> if down { 12 } else { 0 };
            let action = PRIORITY[down as usize]
                .into_iter()
                .filter(|&event| events[event])
                .map(|event| actions >> (2 * event) & 3)
                .rfind(|&action| action != 0);
            match action {
                Some(1) => state.generators[n] = false,
                Some(2) => state.generators[n] = true,
                Some(_) => state.generators[n] ^= true,
                None => {}
            }
        }
    }

    /// Fault event 0 to 2 (`source`), or a sync that was taken (3), as event T0 or T1.
    fn trigger(&mut self, operator: usize, source: u32) {
        let config = self.register(operator, GEN_CFG);
        let mut events = [false; 6];
        for n in 0..2 {
            events[T0 + n] = config >> (4 + 3 * n) & 7 == source;
        }
        let timer = self.timers[self.selected(operator)];
        let down = timer.count(timer.phase).1;
        self.act(operator, events, down);
    }

    /// Sync outputs of a timer that somebody listens to.
    fn listened(&self, timer: usize) -> bool {
        let select = self.r[SYNCI_CFG];
        let capture = self.r[CAP_TIMER_CFG];
        (0..3).any(|n| select >> (3 * n) & 7 == timer as u32 + 1)
            || CAP_SYNCI_EN.on(capture) && CAP_SYNCI_SEL.get(capture) == timer as u32 + 1
    }

    /// Whether anything happens when the timer is at `phase`.
    fn matters(&self, n: usize, phase: u32) -> bool {
        let timer = &self.timers[n];
        let (count, down) = timer.count(phase);
        let zero = count == 0;
        let peak = count == timer.period;
        let wanted = self.r[INT_ENA] & !self.raw;
        let synco = SYNCO_SEL.get(self.timer_register(n, 8));
        if zero && (wanted >> (INT_TEZ + n as u32) & 1 != 0 || timer.stop == 1 || timer.period_waits)
            || peak && (wanted >> (INT_TEP + n as u32) & 1 != 0 || timer.stop == 2)
            || (synco == 1 && zero || synco == 2 && peak) && self.listened(n)
        {
            return true;
        }
        let ends = (zero as u32 * AT_TEZ) | (peak as u32 * AT_TEP);
        self.operators_of(n).any(|o| {
            let state = &self.operators[o];
            let events = self.events(o, count, down, timer.period);
            let shift = if down { 12 } else { 0 };
            let acts = state
                .actions
                .iter()
                .any(|actions| (0..4).any(|event| events[event] && actions >> (shift + 2 * event) & 3 != 0));
            let compares =
                (0..2).any(|c| events[TEA + c] && wanted >> (INT_COMPARE + o as u32 + 3 * c as u32) & 1 != 0);
            let cause = ends | (events[TEA] as u32 * AT_TEA) | (events[TEA + 1] as u32 * AT_TEB);
            // CBCPULSE: refresh at zero, at the peak or both.
            let released = state.cbc.is_some() && self.register(o, FH_CFG1) >> 1 & ends != 0;
            acts || compares || released || cause != 0 && self.would_transfer(o, cause)
        })
    }

    /// The places of a timer's cycle where something can happen.
    fn places(&self, n: usize) -> impl Iterator<Item = u32> + '_ {
        let timer = &self.timers[n];
        let ends = [
            timer.place(0, timer.mode == 2),
            timer.place(timer.period, timer.mode == 3),
        ];
        let compares = self.operators_of(n).flat_map(move |o| {
            let ways: &[bool] = match timer.mode {
                2 => &[true],
                3 => &[false, true],
                _ => &[false],
            };
            let values = self.operators[o].compare.into_iter();
            values
                .filter(move |&value| value <= timer.period)
                .flat_map(move |value| ways.iter().map(move |&down| timer.place(value, down)))
        });
        ends.into_iter().chain(compares)
    }

    /// The next tick of a timer at which something happens.
    fn next_tick(&self, n: usize) -> Option<u64> {
        let timer = &self.timers[n];
        if !timer.runs() {
            return None;
        }
        self.places(n)
            .filter(|&place| self.matters(n, place))
            .map(|place| timer.tick_of(place))
            .min()
    }

    /// The first deadline, and the timer if it is one of a timer.
    fn due(&self) -> (Ps, Option<(usize, u64)>) {
        let mut first = (NEVER, None);
        for n in 0..3 {
            if let Some(tick) = self.next_tick(n) {
                let timer = &self.timers[n];
                let at = timer.anchor + after(tick, timer.hz, timer.divisor);
                if at < first.0 {
                    first = (at, Some((n, tick)));
                }
            }
        }
        for state in &self.operators {
            let delays = state.delays.iter().filter_map(|delay| delay.due);
            let at = delays.chain(state.edge).min().unwrap_or(NEVER);
            if at < first.0 {
                first = (at, None);
            }
        }
        first
    }

    /// Marks the interrupts of the places a timer has passed without an event, and takes the ticks
    /// up to `t` as looked at.
    fn pass(&mut self, n: usize, t: Ps) {
        let timer = self.timers[n];
        if !timer.runs() || t < timer.anchor {
            return;
        }
        let last = over(t - timer.anchor, timer.hz, timer.divisor);
        if last < timer.next {
            return;
        }
        let mut raised = 0;
        if timer.tick_of(timer.place(0, timer.mode == 2)) <= last {
            raised |= 1 << (INT_TEZ + n as u32);
        }
        if timer.tick_of(timer.place(timer.period, timer.mode == 3)) <= last {
            raised |= 1 << (INT_TEP + n as u32);
        }
        for o in self.operators_of(n) {
            for (c, value) in self.operators[o].compare.into_iter().enumerate() {
                let ways: &[bool] = match timer.mode {
                    2 => &[true],
                    3 => &[false, true],
                    _ => &[false],
                };
                if value <= timer.period && ways.iter().any(|&down| timer.tick_of(timer.place(value, down)) <= last) {
                    raised |= 1 << (INT_COMPARE + o as u32 + 3 * c as u32);
                }
            }
        }
        self.raw |= raised;
        self.timers[n].next = last + 1;
    }

    /// One tick of a timer.
    fn tick(&mut self, s: &mut Sys, n: usize, tick: u64) {
        let timer = &mut self.timers[n];
        let at = timer.anchor + after(tick, timer.hz, timer.divisor);
        timer.next = tick + 1;
        let phase = ((timer.phase as u64 + tick) % timer.length() as u64) as u32;
        let (count, down) = timer.count(phase);
        let old_period = timer.period;
        let zero = count == 0;
        let peak = count == old_period;
        let ends = (zero as u32 * AT_TEZ) | (peak as u32 * AT_TEP);
        let update = self.r[TIMER0 + 16 * n as u32];
        if zero && timer.period_waits && PERIOD_METHOD.get(update) & 1 != 0 {
            timer.rebase(at);
            (timer.period, timer.period_waits) = (PERIOD.get(update), false);
            timer.phase = timer.place(0, down);
            // The tick at the anchor is this one.
            timer.next = 1;
        }
        let period = timer.period;
        for o in self.operators_of(n) {
            self.transfer(o, ends, false);
            let events = self.events(o, count, down, period);
            self.transfer(
                o,
                (events[TEA] as u32 * AT_TEA) | (events[TEA + 1] as u32 * AT_TEB),
                false,
            );
            self.act(o, events, down);
            for c in 0..2 {
                if events[TEA + c] {
                    self.raw |= 1 << (INT_COMPARE + o as u32 + 3 * c as u32);
                }
            }
            if self.register(o, FH_CFG1) >> 1 & ends != 0 && !self.cbc_source(o) {
                self.operators[o].cbc = None;
            }
        }
        self.raw |= (zero as u32) << (INT_TEZ + n as u32) | (peak as u32) << (INT_TEP + n as u32);
        let timer = &mut self.timers[n];
        if (timer.stop == 1 && zero || timer.stop == 2 && peak) && tick >= timer.stop_from {
            timer.phase = timer.place(count, down);
            (timer.started, timer.stop) = (false, 0);
            self.raw |= 1 << (INT_STOP + n as u32);
        }
        let synco = SYNCO_SEL.get(self.timer_register(n, 8));
        if synco == 1 && zero || synco == 2 && peak {
            self.sync_out(s, n, at);
        }
    }

    /// Brings everything up to now.
    fn advance(&mut self, s: &mut Sys, p: &mut Pins) {
        let now = s.now;
        loop {
            let (at, timer) = self.due();
            if at > now {
                break;
            }
            s.now = at;
            if let Some((n, tick)) = timer {
                self.tick(s, n, tick);
            }
            self.drive(s, p);
        }
        s.now = now;
        for n in 0..3 {
            self.pass(n, now);
        }
    }

    fn arm(&mut self, s: &mut Sys) {
        let at = self.due().0;
        if at == NEVER {
            s.cancel(self.source);
        } else {
            s.at(self.source, at.max(s.now));
        }
        let enabled = self.r[INT_ENA];
        s.set_irq(self.interrupt, self.raw & enabled != 0);
    }

    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins) {
        self.advance(s, p);
        self.arm(s);
    }

    // Sync

    /// A sync signal reaches a timer at `at`. `software`: by the toggle in its register.
    fn sync(&mut self, s: &mut Sys, n: usize, at: Ps, software: bool) {
        if std::mem::replace(&mut self.timers[n].synced, at) == at {
            return;
        }
        let register = self.timer_register(n, 8);
        if SYNCI_EN.on(register) {
            self.pass(n, at);
            let update = self.timer_register(n, 0);
            let timer = &mut self.timers[n];
            let old = timer.phase_at(at);
            let looked = timer.runs() && timer.next > 0;
            timer.rebase(at);
            if timer.period_waits && PERIOD_METHOD.get(update) & 2 != 0 {
                (timer.period, timer.period_waits) = (PERIOD.get(update), false);
            }
            let down = match timer.mode {
                2 => true,
                3 => PHASE_DOWN.on(register),
                _ => false,
            };
            timer.phase = timer.place(PHASE.get(register), down);
            // A tick that was looked at is not looked at again.
            timer.next = (looked && timer.phase == old) as u64;
            (timer.anchor, timer.stop_from) = (at, 0);
            for o in self.operators_of(n) {
                self.transfer(o, AT_SYNC, false);
                self.trigger(o, 3);
            }
        }
        if software || SYNCO_SEL.get(register) == 0 {
            self.sync_out(s, n, at);
        }
    }

    fn sync_out(&mut self, s: &mut Sys, from: usize, at: Ps) {
        let select = self.r[SYNCI_CFG];
        for n in 0..3 {
            if select >> (3 * n) & 7 == from as u32 + 1 {
                self.sync(s, n, at, false);
            }
        }
        self.sync_capture(at, from as u32 + 1);
    }

    /// CAP_SYNCI_SEL: 1 to 3 the sync outputs of the timers, 4 to 6 the inputs.
    fn sync_capture(&mut self, at: Ps, source: u32) {
        let config = self.r[CAP_TIMER_CFG];
        if CAP_SYNCI_EN.on(config) && CAP_SYNCI_SEL.get(config) == source {
            self.set_capture_count(at, self.r[CAP_PHASE]);
        }
    }

    // Inputs

    fn capture(&mut self, at: Ps, n: usize, falling: bool) {
        self.channels[n].value = self.capture_count(at);
        self.channels[n].falling = falling;
        self.raw |= 1 << (INT_CAPTURE + n as u32);
    }

    /// Reads the inputs through the matrix and acts on what changed.
    fn look(&mut self, s: &mut Sys, p: &Pins) {
        let now = s.now;
        for n in 0..3 {
            let [sync, fault, capture] = self.inputs.map(|first| p.input(first + n as u8));
            let [old_sync, _, old_capture] = [0, 1, 2].map(|kind| self.seen[kind][n]);
            (self.seen[0][n], self.seen[1][n], self.seen[2][n]) = (sync, fault, capture);
            // EXTERNAL_SYNCIn_INVERT.
            let inverted = self.r[SYNCI_CFG] >> (9 + n) & 1 != 0;
            if sync != old_sync && sync != inverted {
                let select = self.r[SYNCI_CFG];
                for timer in 0..3 {
                    if select >> (3 * timer) & 7 == 4 + n as u32 {
                        self.pass(timer, now);
                        self.sync(s, timer, now, false);
                    }
                }
                self.sync_capture(now, 4 + n as u32);
            }
            let config = self.r[CAP_CONFIG + 4 * n as u32];
            if capture == old_capture || !CAP_EN.on(config) {
                continue;
            }
            let rising = capture != CH_INVERT.on(config);
            let channel = &mut self.channels[n];
            if rising {
                channel.edges += 1;
                channel.armed = channel.edges > CH_PRESCALE.get(config);
                if !channel.armed {
                    continue;
                }
                channel.edges = 0;
                if CH_POSITIVE.on(config) {
                    self.capture(now, n, false);
                }
            } else if (channel.armed || CH_PRESCALE.get(config) == 0) && CH_NEGATIVE.on(config) {
                channel.armed = false;
                self.capture(now, n, true);
            }
        }
    }

    /// The level of a pad changed.
    pub fn pad_changed(&mut self, s: &mut Sys, p: &mut Pins, pad: usize) {
        if s.model == Model::C3 {
            return;
        }
        let listens = self
            .inputs
            .iter()
            .any(|&first| (0..3).any(|n| p.in_pad(first + n) == Ok(pad)));
        if !listens {
            return;
        }
        self.advance(s, p);
        self.look(s, p);
        self.check_faults();
        self.drive(s, p);
        self.arm(s);
    }

    // Fault handler

    /// Whether a fault that is active feeds the cycle-by-cycle brake of an operator.
    fn cbc_source(&self, operator: usize) -> bool {
        let config = self.register(operator, FH_CFG0);
        (0..3).any(|f| self.faults[f] && config >> (3 - f) & 1 != 0)
    }

    fn ost_source(&self, operator: usize) -> bool {
        let config = self.register(operator, FH_CFG0);
        (0..3).any(|f| self.faults[f] && config >> (7 - f) & 1 != 0)
    }

    /// The levels that a brake holds; `one_shot` selects its actions.
    fn brake(&self, operator: usize, one_shot: bool) -> [Option<bool>; 2] {
        let config = self.register(operator, FH_CFG0);
        let timer = self.timers[self.selected(operator)];
        let up = !timer.count(timer.phase).1;
        [0, 1].map(|n| {
            let shift = 8 + 8 * n + 4 * one_shot as usize + 2 * up as usize;
            match config >> shift & 3 {
                1 => Some(false),
                2 => Some(true),
                3 => Some(!self.operators[operator].out[n]),
                _ => None,
            }
        })
    }

    fn engage(&mut self, operator: usize, one_shot: bool) {
        let state = &self.operators[operator];
        if if one_shot { state.ost } else { state.cbc }.is_some() {
            return;
        }
        let levels = Some(self.brake(operator, one_shot));
        let state = &mut self.operators[operator];
        if one_shot {
            state.ost = levels;
            self.raw |= 1 << (INT_OST + operator as u32);
        } else {
            state.cbc = levels;
            self.raw |= 1 << (INT_CBC + operator as u32);
        }
    }

    /// Looks at the fault events: enable and polarity of FAULT_DETECT.
    fn check_faults(&mut self) {
        let config = self.r[FAULT_DETECT];
        for f in 0..3 {
            let active = config >> f & 1 != 0 && self.seen[1][f] == (config >> (3 + f) & 1 != 0);
            if std::mem::replace(&mut self.faults[f], active) == active {
                continue;
            }
            let bit = if active { INT_FAULT } else { INT_FAULT_END };
            self.raw |= 1 << (bit + f as u32);
            if active {
                for o in 0..3 {
                    self.trigger(o, f as u32);
                }
            }
        }
        for o in 0..3 {
            if self.ost_source(o) {
                self.engage(o, true);
            }
            if self.cbc_source(o) {
                self.engage(o, false);
            }
        }
    }

    // Outputs

    /// Takes the outputs of the generators through dead time, carrier and fault handler.
    fn drive(&mut self, s: &mut Sys, p: &mut Pins) {
        let now = s.now;
        let source = Mcpwm::source_hz(s);
        let group = self.group_divider();
        for o in 0..3 {
            let dead = self.register(o, DT_CFG);
            let carrier = self.register(o, CARRIER);
            let divider = match DT_TIMER_CLOCK.on(dead) {
                true => group * self.timers[self.selected(o)].prescale,
                false => group,
            };
            let state = &mut self.operators[o];
            let inputs = state.generators;
            // The registers hold one less than the ticks of the delay (`mcpwm_ll.h`).
            let [rising, falling] = [state.red, state.fed].map(|ticks| match source {
                0 => 0,
                hz => after(ticks as u64 + 1, hz, divider),
            });
            let deb = DT_DEB.on(dead);
            let (a_through, b_through) = (DT_A_BYPASS.on(dead), DT_B_BYPASS.on(dead));
            let red_in = inputs[DT_RED_FROM_B.on(dead) as usize];
            // A delay that leads nowhere keeps no time.
            let red_used = if deb { !(a_through && b_through) } else { !a_through };
            state.delays[0].follow(red_in, true, now, if red_used { rising } else { 0 });
            let (fed_in, fed_used) = match deb {
                true => (state.delays[0].out, red_used),
                false => (inputs[DT_FED_FROM_B.on(dead) as usize], !b_through),
            };
            state.delays[1].follow(fed_in, false, now, if fed_used { falling } else { 0 });
            let fed = state.delays[1].out ^ DT_FED_INVERT.on(dead);
            let red = state.delays[0].out ^ DT_RED_INVERT.on(dead);
            let a = match (a_through, deb) {
                (true, _) => inputs[0],
                (false, true) => fed,
                (false, false) => red,
            };
            let b = if b_through { inputs[1] } else { fed };
            let branches = [a, b];
            let after_dead = [
                branches[DT_A_SWAP.on(dead) as usize],
                branches[!DT_B_SWAP.on(dead) as usize],
            ];
            for n in 0..2 {
                let mut level = after_dead[n];
                state.edge[n] = NEVER;
                if CARRIER_EN.on(carrier) && source != 0 {
                    // The carrier period is eight ticks of the prescaled clock; the first pulse
                    // lasts whole carrier periods (`mcpwm_oper.c`).
                    let eighth = after(CARRIER_PRESCALE.get(carrier) as u64 + 1, source, group);
                    let period = 8 * eighth;
                    let high = CARRIER_DUTY.get(carrier) as u64 * eighth;
                    let input = level ^ CARRIER_IN_INVERT.on(carrier);
                    level = false;
                    if !input {
                        state.rose[n] = None;
                    } else {
                        let first =
                            *state.rose[n].get_or_insert(now) + (CARRIER_FIRST.get(carrier) as u64 + 1) * period;
                        if now < first {
                            (level, state.edge[n]) = (true, first);
                        } else if high != 0 {
                            let into = now % period;
                            level = into < high;
                            state.edge[n] = now - into + if level { high } else { period };
                        }
                    }
                    level ^= CARRIER_OUT_INVERT.on(carrier);
                } else {
                    state.rose[n] = None;
                }
                // The one-shot brake goes before the other.
                let held = state
                    .ost
                    .and_then(|held| held[n])
                    .or(state.cbc.and_then(|held| held[n]));
                state.out[n] = held.unwrap_or(level);
                p.set(s, self.out + 2 * o as u8 + n as u8, state.out[n]);
            }
        }
    }

    // Registers

    pub fn read(&mut self, s: &mut Sys, offset: u32) -> u32 {
        if s.model == Model::C3 {
            return 0;
        }
        for n in 0..3 {
            self.pass(n, s.now);
        }
        match offset {
            _ if (TIMER0..SYNCI_CFG).contains(&offset) && (offset - TIMER0) % 16 == 12 => {
                let timer = &self.timers[(offset - TIMER0) as usize / 16];
                let phase = timer.phase_at(s.now);
                let (count, down) = timer.count(phase);
                // The register holds the count that comes next, unless the timer is frozen
                // (`mcpwm_ll_timer_get_count_value`).
                let value = match timer.mode {
                    0 => count,
                    _ => timer.count((phase + 1) % timer.length()).0,
                };
                value | (down as u32) << 16
            }
            OPERATOR0..FAULT_DETECT => {
                let (o, at) = (
                    (offset - OPERATOR0) / OPERATOR_SIZE,
                    (offset - OPERATOR0) % OPERATOR_SIZE,
                );
                let state = &self.operators[o as usize];
                match at {
                    STMP_CFG => self.r[offset] & 0xff | (state.waits as u32 & 3) << 8,
                    FH_STATUS => state.cbc.is_some() as u32 | (state.ost.is_some() as u32) << 1,
                    _ => self.r[offset],
                }
            }
            FAULT_DETECT => {
                let events = (0..3).fold(0, |all, f| all | (self.faults[f] as u32) << (6 + f));
                self.r[offset] & 0x3f | events
            }
            CAP_VALUE..CAP_STATUS => self.channels[(offset - CAP_VALUE) as usize / 4].value,
            CAP_STATUS => (0..3).fold(0, |all, n| all | (self.channels[n].falling as u32) << n),
            INT_RAW => self.raw,
            INT_ST => self.raw & self.r[INT_ENA],
            INT_CLR => 0,
            _ => self.r[offset & 0x1fc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        if s.model == Model::C3 {
            return;
        }
        self.advance(s, p);
        // What the inputs did before the write counts by the old settings.
        self.look(s, p);
        let now = s.now;
        let old = self.r.store(offset & 0x1fc, value);
        match offset {
            CLK_CFG => self.retime(s, p),
            _ if (TIMER0..SYNCI_CFG).contains(&offset) => {
                let n = (offset - TIMER0) as usize / 16;
                self.write_timer(s, n, (offset - TIMER0) % 16, old, value);
            }
            TIMERSEL => {}
            OPERATOR0..FAULT_DETECT => {
                let o = ((offset - OPERATOR0) / OPERATOR_SIZE) as usize;
                self.write_operator(o, (offset - OPERATOR0) % OPERATOR_SIZE, old, value);
            }
            CAP_TIMER_CFG => {
                // Enable and software sync.
                let count = match CAP_EN.on(old) {
                    true => self
                        .cap_count
                        .wrapping_add(over(now.saturating_sub(self.cap_anchor), self.cap_hz, 1) as u32),
                    false => self.cap_count,
                };
                self.cap_hz = self.capture_hz(s);
                self.set_capture_count(now, count);
                if CAP_SYNC_SW.on(value) && CAP_SYNCI_EN.on(value) {
                    self.set_capture_count(now, self.r[CAP_PHASE]);
                }
            }
            CAP_CONFIG..CAP_VALUE => {
                let n = (offset - CAP_CONFIG) as usize / 4;
                if !CAP_EN.on(value) {
                    self.channels[n] = Capture {
                        edges: 0,
                        armed: false,
                        ..self.channels[n]
                    };
                } else if CH_SOFT.on(value) {
                    let falling = self.channels[n].falling;
                    self.capture(now, n, falling);
                }
            }
            UPDATE_CFG => {
                // A change of a force bit takes everything over.
                let changed = old ^ value;
                for o in 0..3 {
                    if changed & (2 | 8 << (2 * o)) != 0 {
                        self.transfer(o, AT_ONCE, true);
                    }
                }
                if changed & 2 != 0 {
                    for n in 0..3 {
                        let register = self.timer_register(n, 0);
                        self.set_period(n, now, register);
                    }
                }
            }
            INT_CLR => self.raw &= !value,
            _ => {}
        }
        self.check_faults();
        self.drive(s, p);
        // A timer that was just started has its first tick now.
        self.advance(s, p);
        self.arm(s);
    }

    fn set_period(&mut self, n: usize, now: Ps, register: u32) {
        let timer = &mut self.timers[n];
        timer.rebase(now);
        let (count, down) = timer.count(timer.phase);
        (timer.period, timer.period_waits) = (PERIOD.get(register), false);
        // A count beyond the new peak starts from the peak.
        timer.phase = timer.place(count, down);
    }

    fn write_timer(&mut self, s: &mut Sys, n: usize, offset: u32, old: u32, value: u32) {
        let now = s.now;
        match offset {
            // CFG0
            0 => {
                if PERIOD_METHOD.get(value) == 0 && self.r[UPDATE_CFG] & 1 != 0 {
                    self.set_period(n, now, value);
                } else {
                    self.timers[n].period_waits = true;
                }
            }
            // CFG1
            4 => {
                let (source, group) = (Mcpwm::source_hz(s), self.group_divider());
                let prescale = PRESCALE.get(self.timer_register(n, 0)) as u64 + 1;
                let timer = &mut self.timers[n];
                timer.rebase(now);
                let (count, down) = timer.count(timer.phase);
                timer.mode = MODE.get(value);
                timer.phase = timer.place(count, down && timer.mode == 3);
                let command = START.get(value);
                let starts = matches!(command, 2..=4) && !timer.started;
                if starts {
                    // The prescaler takes effect when the timer starts.
                    timer.prescale = prescale;
                    (timer.started, timer.anchor, timer.next) = (true, now, 0);
                }
                (timer.hz, timer.divisor) = (source, group * timer.prescale);
                timer.stop = match command {
                    0 | 3 => 1,
                    1 | 4 => 2,
                    _ => 0,
                };
                if !timer.started {
                    timer.stop = 0;
                }
                // Not at the tick the command was given.
                timer.stop_from = timer.next + starts as u64;
            }
            // SYNC
            8 if (old ^ value) & SYNC_SW.mask() != 0 => {
                self.pass(n, now);
                self.timers[n].synced = NEVER;
                self.sync(s, n, now, true);
            }
            _ => {}
        }
    }

    fn write_operator(&mut self, o: usize, offset: u32, old: u32, value: u32) {
        let waits = match offset {
            COMPARE => WAITS_A,
            8 => 2,
            GEN_CFG | ACTIONS | 0x18 => WAITS_ACTIONS,
            FORCE => WAITS_FORCE,
            DT_FED => WAITS_FED,
            DT_RED => WAITS_RED,
            _ => 0,
        };
        self.operators[o].waits |= waits;
        if offset == FORCE {
            // A change of the trigger bit forces the level once, until the next event.
            for (n, generator) in self.operators[o].generators.iter_mut().enumerate() {
                if (old ^ value) >> (10 + 3 * n) & 1 != 0 {
                    match value >> (11 + 3 * n) & 3 {
                        1 => *generator = false,
                        2 => *generator = true,
                        _ => {}
                    }
                }
            }
        }
        self.transfer(o, AT_ONCE, false);
        if offset == FH_CFG1 {
            let toggled = old ^ value;
            let config = self.register(o, FH_CFG0);
            // CLR_OST
            if value & !old & 1 != 0 {
                self.operators[o].ost = None;
            }
            // FORCE_CBC and FORCE_OST act where the software source is enabled.
            if toggled & 8 != 0 && config & 1 != 0 {
                self.engage(o, false);
            }
            if toggled & 16 != 0 && config & 16 != 0 {
                self.engage(o, true);
            }
        }
    }
}
