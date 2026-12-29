//! Stepper driver TMC2209: step and direction inputs, a one-wire serial port and current
//! regulation in two coils. Sections are those of the data sheet, revision 1.08.

use super::{Spec, boxed};
use crate::bus::{PushPull, UartRx};
use crate::design::{Design, NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps, SEC, US};
use std::collections::VecDeque;
use std::f64::consts::FRAC_PI_2;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "tmc2209" => boxed(Tmc2209::new(spec)),
        _ => None,
    }
}

const GCONF: u8 = 0x00;
const GSTAT: u8 = 0x01;
const IFCNT: u8 = 0x02;
const SLAVECONF: u8 = 0x03;
const IOIN: u8 = 0x06;
const IHOLD_IRUN: u8 = 0x10;
const TPOWERDOWN: u8 = 0x11;
const TSTEP: u8 = 0x12;
const TPWMTHRS: u8 = 0x13;
const TCOOLTHRS: u8 = 0x14;
const VACTUAL: u8 = 0x22;
const SGTHRS: u8 = 0x40;
const SG_RESULT: u8 = 0x41;
const MSCNT: u8 = 0x6a;
const CHOPCONF: u8 = 0x6c;
const DRV_STATUS: u8 = 0x6f;
const PWMCONF: u8 = 0x70;

/// Internal clock in hertz.
const CLOCK: f64 = 12e6;
/// Unit of TPOWERDOWN: 2^18 clocks.
const POWER_DOWN_UNIT: Ps = (1 << 18) * (SEC / 12_000_000);
/// How often the current is measured and corrected. The real chopper does it about three
/// times as often; between two corrections the outputs carry the average voltage.
const CHOP: Ps = 100 * US;
const SLOW: Ps = 10 * MS;
/// A current this close to the wanted one is reached.
const REACHED: f64 = 0.02;
/// An output that is off leaks through this. Own choice, only not infinite.
const OFF_OHMS: f64 = 1e6;
/// The input pull-downs of the data sheet's order of size.
const PULL_DOWN: f64 = 166e3;

const REGULATE: u32 = 0;
const TALK: u32 = 1;
const EARS: u32 = 2;
const WARM: u32 = 3;

/// One coil output: two half bridges.
#[derive(Clone, Copy, Default)]
struct Bridge {
    sources: [ElId; 2],
    switches: [ElId; 2],
    volts: f64,
    volt_seconds: f64,
    amps: f64,
    /// Voltage that the turning motor makes itself, as measured from outside.
    emf: f64,
}

struct Tmc2209 {
    spec: Spec,
    motor_supply: NodeId,
    ground: NodeId,
    enable: Option<NodeId>,
    step: Option<NodeId>,
    direction: Option<NodeId>,
    address: [Option<NodeId>; 2],
    serial: Option<NodeId>,
    reference: Option<NodeId>,
    serial_output: PushPull,
    diag_output: Option<PushPull>,
    supply_current: ElId,
    supply_amps: f64,
    bridges: [Option<Bridge>; 2],
    coils_mixed: bool,
    powered: bool,
    enable_high: bool,
    step_high: bool,
    serial_high: bool,
    registers: [u32; 128],
    /// Position in 1/256 steps.
    position: i64,
    last_step: Ps,
    /// Time between the last two steps.
    gap: Ps,
    /// Microsteps the velocity generator still owes, and when it last gave some.
    owed: f64,
    generated: Ps,
    /// Peak coil current asked for.
    amps: f64,
    conducting: bool,
    regulating: bool,
    measured: Ps,
    applied: Ps,
    unsettled_since: Ps,
    /// Share of the motor's torque in use, from the angle between current and back-EMF.
    strain: f64,
    temperature: f64,
    hot: bool,
    shorted: bool,
    diag: bool,
    ears: Ears,
    answer: VecDeque<bool>,
    answer_bit: Ps,
    answering: bool,
    told_crc: bool,
    told_address: bool,
}

/// Receiver of the serial port. The first byte of every telegram tells its speed (4.1).
#[derive(Default)]
struct Ears {
    edges: Vec<(Ps, bool)>,
    receiver: Option<UartRx>,
    bit: Ps,
    last_edge: Ps,
    telegram: Vec<u8>,
}

impl Ears {
    fn restart(&mut self) {
        self.edges.clear();
        self.receiver = None;
        self.telegram.clear();
    }

    fn edge(&mut self, now: Ps, high: bool) {
        let pause = now - std::mem::replace(&mut self.last_edge, now);
        // A pause of 63 bit times starts anew (4.1.1). A sync byte has edges every bit; at
        // the slowest speed, 9000 baud, it is over after 1.1 ms.
        if self.receiver.is_some() && pause > 63 * self.bit || self.receiver.is_none() && pause > 1200 * US {
            self.restart();
        }
        if let Some(receiver) = &mut self.receiver {
            receiver.edge(now, high);
            return;
        }
        if self.edges.is_empty() && high {
            return;
        }
        self.edges.push((now, high));
        // Sent lowest bit first, 0101 falls at the start bit, two and four bits later.
        if self.edges.len() < 5 {
            return;
        }
        let (first, second) = (self.edges[2].0 - self.edges[0].0, self.edges[4].0 - self.edges[2].0);
        if first.abs_diff(second) > first / 4 {
            self.edges.drain(..2);
            return;
        }
        self.bit = ((first + second) / 4).max(US);
        let mut receiver = UartRx::at((SEC / self.bit) as u32);
        for (at, high) in std::mem::take(&mut self.edges) {
            receiver.edge(at, high);
        }
        self.receiver = Some(receiver);
    }

    fn due(&self) -> Option<Ps> {
        self.receiver.as_ref().and_then(UartRx::due)
    }

    /// A complete telegram, if this byte was its last one.
    fn poll(&mut self, now: Ps) -> Option<Vec<u8>> {
        let receiver = self.receiver.as_mut()?;
        if receiver.due().is_none_or(|due| due > now) {
            return None;
        }
        receiver.poll(now);
        if receiver.errors > 0 {
            self.restart();
            return None;
        }
        self.telegram.append(&mut receiver.bytes);
        let first = *self.telegram.first()?;
        if first & 15 != 5 {
            self.restart();
            return None;
        }
        // The answer of another driver goes to address 0xff and is as long as a write.
        let long = self.telegram.get(1) == Some(&0xff) || self.telegram.get(2).is_some_and(|byte| byte & 0x80 != 0);
        if self.telegram.len() < if long { 8 } else { 4 } {
            return None;
        }
        let telegram = std::mem::take(&mut self.telegram);
        self.restart();
        Some(telegram)
    }
}

/// Checksum of a telegram (4.2).
fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, &byte| {
        (0..8).fold(sum, |sum: u8, bit| {
            if (sum >> 7) ^ (byte >> bit & 1) != 0 {
                sum << 1 ^ 7
            } else {
                sum << 1
            }
        })
    })
}

/// Whether the motor behind the outputs (both ends of coil A, then of coil B) has a coil
/// between two bridges, or one with an open end.
fn coils_are_mixed(design: &Design, me: usize, outputs: [NodeId; 4]) -> bool {
    let place = |part: &Part, names: &str| {
        let node = part.pins[*part.find(names).first()?].node;
        outputs.iter().position(|&output| output == node)
    };
    design
        .parts
        .iter()
        .enumerate()
        .filter(|(index, part)| *index != me && !part.dnp && part.pins.len() == 4)
        .any(|(_, part)| {
            let ends = ["A+|1", "A-|2", "B+|3", "B-|4"].map(|names| place(part, names));
            let connected = ends.iter().flatten().count();
            let coil = |a: Option<usize>, b: Option<usize>| match (a, b) {
                (Some(a), Some(b)) if a / 2 == b / 2 && a != b => Some(a / 2),
                _ => None,
            };
            let good = matches!((coil(ends[0], ends[1]), coil(ends[2], ends[3])), (Some(a), Some(b)) if a != b);
            connected >= 2 && !good
        })
}

/// A pin that is not there reads low, as its pull-down makes it.
fn level(context: &Context, pin: Option<NodeId>) -> bool {
    pin.is_some_and(|pin| context.level(pin))
}

impl Tmc2209 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            motor_supply: 0,
            ground: 0,
            enable: None,
            step: None,
            direction: None,
            address: [None; 2],
            serial: None,
            reference: None,
            serial_output: PushPull::default(),
            diag_output: None,
            supply_current: 0,
            supply_amps: 0.0,
            bridges: [None; 2],
            coils_mixed: false,
            powered: false,
            enable_high: false,
            step_high: false,
            serial_high: false,
            registers: [0; 128],
            position: 0,
            last_step: 0,
            gap: NEVER,
            owed: 0.0,
            generated: 0,
            amps: 0.0,
            conducting: false,
            regulating: false,
            measured: 0,
            applied: 0,
            unsettled_since: 0,
            strain: 0.0,
            temperature: 25.0,
            hot: false,
            shorted: false,
            diag: false,
            ears: Ears::default(),
            answer: VecDeque::new(),
            answer_bit: 0,
            answering: false,
            told_crc: false,
            told_address: false,
        }
    }

    fn register(&self, address: u8) -> u32 {
        self.registers[address as usize]
    }

    fn flag(&self, address: u8, bit: u32) -> bool {
        self.register(address) >> bit & 1 != 0
    }

    fn reset(&mut self) {
        self.registers = [0; 128];
        for (address, value) in [
            (GCONF, 0x101),
            (GSTAT, 1),
            (IHOLD_IRUN, 0x1_1f10),
            (TPOWERDOWN, 20),
            (CHOPCONF, 0x1000_0053),
            (PWMCONF, 0xc10d_0024),
        ] {
            self.registers[address as usize] = value;
        }
        self.hot = false;
        self.shorted = false;
        self.gap = NEVER;
        self.ears.restart();
    }

    fn enabled(&self, context: &Context) -> bool {
        self.powered && !level(context, self.enable) && self.register(CHOPCONF) & 15 != 0 && !self.hot && !self.shorted
    }

    /// 1/256 steps per step pulse (5.5.1 and the table of MS1 and MS2).
    fn resolution(&self, context: &Context) -> i64 {
        if self.flag(GCONF, 7) {
            return 1 << (self.register(CHOPCONF) >> 24 & 15).min(8);
        }
        let choice = level(context, self.address[0]) as usize | (level(context, self.address[1]) as usize) << 1;
        256 / [8, 32, 64, 16][choice]
    }

    /// Speed of the velocity generator: microsteps in 2^24 clocks.
    fn velocity(&self) -> i32 {
        (self.register(VACTUAL) << 8) as i32 >> 8
    }

    fn moving(&self, now: Ps) -> bool {
        self.velocity() != 0
            || self.gap != NEVER && now - self.last_step < self.gap.saturating_mul(4).clamp(MS, 40 * MS)
    }

    /// Clocks between two 1/256 steps, as TSTEP counts them.
    fn step_time(&self, context: &Context) -> u32 {
        if !self.moving(context.t) {
            return 0xf_ffff;
        }
        let clocks = match self.velocity() {
            0 => self.gap as f64 * 1e-12 * CLOCK,
            velocity => (1 << 24) as f64 / velocity.unsigned_abs() as f64,
        };
        ((clocks / self.resolution(context) as f64) as u32).clamp(1, 0xf_ffff)
    }

    /// Full steps per second.
    fn speed(&self, context: &Context) -> f64 {
        if !self.moving(context.t) {
            return 0.0;
        }
        let steps = self.resolution(context) as f64 / 256.0;
        match self.velocity() {
            // A pulse that is late means that it is slowing down.
            0 => steps * SEC as f64 / self.gap.max(context.t - self.last_step) as f64,
            velocity => steps * velocity.unsigned_abs() as f64 * CLOCK / (1 << 24) as f64,
        }
    }

    /// Peak coil current that the registers and VREF ask for (9 and 5.2).
    fn wanted(&self, context: &Context) -> f64 {
        if !self.enabled(context) {
            return 0.0;
        }
        let currents = self.register(IHOLD_IRUN);
        // With the serial port off, a high PDN pin forbids the weak hold.
        let rest = !self.moving(context.t) && (self.flag(GCONF, 6) || !level(context, self.serial));
        let wait = self.register(TPOWERDOWN) as u64 * POWER_DOWN_UNIT;
        let scale = if rest && context.t - self.last_step > wait {
            currents & 31
        } else {
            currents >> 8 & 31
        };
        let full_scale = if self.flag(CHOPCONF, 17) { 0.18 } else { 0.325 };
        let reference = if self.flag(GCONF, 0) {
            let volts = self
                .reference
                .map_or(self.spec.num("vref", 1.13), |pin| context.volts(pin));
            (volts / 2.5).clamp(0.0, 1.0)
        } else {
            1.0
        };
        (scale + 1) as f64 / 32.0 * full_scale / (self.spec.num("sense", 0.11) + 0.02) * reference
    }

    /// Winding and both switches in its way.
    fn ohms(&self) -> f64 {
        self.spec.num("ohm", 1.65) + 2.0 * self.spec.num("rds", 0.17)
    }

    /// Reads the coil currents and works out what the motor does in between.
    fn measure(&mut self, context: &mut Context) {
        let since_change = (context.t - self.applied) as f64 * 1e-12;
        self.applied = context.t;
        for bridge in self.bridges.iter_mut().flatten() {
            bridge.volt_seconds += bridge.volts * since_change;
        }
        let trip = self.spec.num("trip", 4.0);
        let highest = self
            .bridges
            .iter()
            .flatten()
            .flat_map(|bridge| bridge.switches)
            .map(|switch| context.amps(switch).abs())
            .fold(0.0, f64::max);
        if highest > trip && !self.shorted {
            self.shorted = true;
            self.registers[GSTAT as usize] |= 2;
            context.note(
                Severity::Error,
                "driver-short",
                format!("{highest:.1} A at a motor output: the driver switches off until it is disabled and enabled"),
            );
        }
        let seconds = (context.t - self.measured) as f64 * 1e-12;
        // Too short to see a difference.
        if context.t - self.measured < CHOP / 2 {
            return;
        }
        self.measured = context.t;
        let (ohms, henries) = (self.ohms(), self.spec.num("l", 2.8e-3));
        let mut torque = 0.0;
        let (mut emf_square, mut amps_square) = (0.0, 0.0);
        for bridge in self.bridges.iter_mut().flatten() {
            let amps = (context.amps(bridge.switches[0]) - context.amps(bridge.switches[1])) / 2.0;
            let volts = std::mem::take(&mut bridge.volt_seconds) / seconds;
            let middle = (amps + bridge.amps) / 2.0;
            let emf = volts - ohms * middle - henries * (amps - bridge.amps) / seconds;
            bridge.amps = amps;
            // Half of the old value: noise of one reading does not reach the output.
            bridge.emf += (emf - bridge.emf) / 2.0;
            torque += bridge.emf * middle;
            emf_square += bridge.emf * bridge.emf;
            amps_square += middle * middle;
        }
        // The rotor's voltage stands across to its direction, so this is the sine of the
        // load angle. Own choice: under 0.3 V it means nothing.
        let used = if emf_square > 0.09 && amps_square > 1e-3 {
            (torque / (emf_square * amps_square).sqrt()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.strain += (used - self.strain) * (seconds / if used > self.strain { 2e-3 } else { 15e-3 }).min(1.0);
    }

    /// Turns the outputs towards the current that is wanted now, and goes on until it flows.
    fn regulate(&mut self, context: &mut Context) {
        self.measure(context);
        self.amps = self.wanted(context);
        let phase = self.position as f64 / 256.0 * FRAC_PI_2;
        let targets = [self.amps * phase.cos(), self.amps * phase.sin()];
        let limit = (context.volts(self.motor_supply) - context.volts(self.ground)).max(0.0);
        let now = |bridge: &Bridge| (context.amps(bridge.switches[0]) - context.amps(bridge.switches[1])) / 2.0;
        let settled = self.bridges.iter().zip(targets).all(|(bridge, target)| {
            bridge
                .as_ref()
                .is_none_or(|bridge| (target - now(bridge)).abs() < REACHED)
        });
        let moving = self.moving(context.t);
        if settled || moving {
            self.unsettled_since = context.t;
        }
        // Without a motor it never gets there; the outputs then stay where they are.
        let busy = moving || !settled && context.t - self.unsettled_since < 50 * MS;
        let conducting = self.amps > 0.0 || busy && self.conducting;
        let ohms = self.ohms();
        // Two thirds of what the coil needs to be right the next time: also stable with a
        // motor of half the inductance.
        let push = self.spec.num("l", 2.8e-3) / (CHOP as f64 * 1e-12) * 0.67;
        for (bridge, target) in self.bridges.iter_mut().zip(targets) {
            let Some(bridge) = bridge else { continue };
            let error = target - (context.amps(bridge.switches[0]) - context.amps(bridge.switches[1])) / 2.0;
            let volts = match (conducting, busy) {
                (false, _) => 0.0,
                (true, true) => (bridge.emf + ohms * target + push * error).clamp(-limit, limit),
                (true, false) if settled => (ohms * target).clamp(-limit, limit),
                (true, false) => bridge.volts,
            };
            if (volts - bridge.volts).abs() > 1e-4 {
                bridge.volts = volts;
                context.voltage(bridge.sources[0], volts.max(0.0));
                context.voltage(bridge.sources[1], (-volts).max(0.0));
            }
            if conducting != self.conducting {
                let ohms = if conducting {
                    self.spec.num("rds", 0.17)
                } else {
                    OFF_OHMS
                };
                for switch in bridge.switches {
                    context.resistance(switch, ohms);
                }
            }
        }
        self.conducting = conducting;
        self.registers[SG_RESULT as usize] = self.stall(context);
        self.show_diag(context);
        if busy && !self.regulating {
            self.regulating = true;
            context.timer(REGULATE, CHOP);
        }
    }

    /// StallGuard (11): high without load, towards 0 when the motor is about to lose its
    /// step. At rest the last measurement stays.
    fn stall(&self, context: &Context) -> u32 {
        if !self.moving(context.t) {
            return self.register(SG_RESULT);
        }
        // Own scale. At low speed there is little back-EMF to look at.
        let turns = self.speed(context) / 200.0;
        ((1.0 - self.strain) * 400.0 * (turns / 0.5).min(1.0)) as u32 & 0x3fe
    }

    fn show_diag(&mut self, context: &mut Context) {
        let step_time = self.step_time(context);
        let stalled = self.moving(context.t)
            && !self.flag(GCONF, 2)
            && step_time <= self.register(TCOOLTHRS)
            && step_time > self.register(TPWMTHRS)
            && self.stall(context) <= 2 * (self.register(SGTHRS) & 255);
        let diag = stalled || self.hot || self.shorted;
        if diag != self.diag {
            self.diag = diag;
            if let Some(output) = self.diag_output {
                output.drive(context, Some(diag));
            }
        }
    }

    fn advance(&mut self, context: &Context, by: i64) {
        if self.enabled(context) {
            self.position += if self.flag(GCONF, 3) { -by } else { by };
        }
    }

    /// Steps of the velocity generator since the last time.
    fn generate(&mut self, context: &Context) {
        let seconds = (context.t - std::mem::replace(&mut self.generated, context.t)) as f64 * 1e-12;
        let velocity = self.velocity();
        if velocity == 0 {
            return;
        }
        self.owed += velocity as f64 * CLOCK / (1 << 24) as f64 * seconds;
        let steps = self.owed.trunc();
        self.owed -= steps;
        self.last_step = context.t;
        self.advance(context, steps as i64 * self.resolution(context));
    }

    fn step_pulse(&mut self, context: &mut Context) {
        if self.velocity() != 0 {
            return;
        }
        self.gap = if self.moving(context.t) {
            context.t - self.last_step
        } else {
            100 * MS
        };
        self.last_step = context.t;
        let by = self.resolution(context);
        self.advance(context, if level(context, self.direction) { by } else { -by });
        self.regulate(context);
    }

    fn read(&self, context: &Context, address: u8) -> u32 {
        match address {
            GCONF | GSTAT | IFCNT | CHOPCONF | PWMCONF => self.register(address),
            IOIN => {
                let bit = |pin: Option<NodeId>, place: u32| (level(context, pin) as u32) << place;
                bit(self.enable, 0)
                    | bit(self.address[0], 2)
                    | bit(self.address[1], 3)
                    | (self.diag as u32) << 4
                    | bit(self.serial, 6)
                    | bit(self.step, 7)
                    | bit(self.direction, 9)
                    | 0x21 << 24
            }
            TSTEP => self.step_time(context),
            SG_RESULT => self.stall(context),
            MSCNT => self.position.rem_euclid(1024) as u32,
            DRV_STATUS => {
                let moving = self.moving(context.t);
                let scale = self.register(IHOLD_IRUN) >> if moving { 8 } else { 0 } & 31;
                let warm = [120.0, 143.0, 150.0, 157.0]
                    .iter()
                    .enumerate()
                    .fold(0, |bits, (index, &limit)| {
                        bits | ((self.temperature > limit) as u32) << (8 + index)
                    });
                (self.temperature > 120.0) as u32
                    | (self.hot as u32) << 1
                    | (self.shorted as u32) << 2
                    | warm
                    | scale << 16
                    | (!self.flag(GCONF, 2) as u32) << 30
                    | (!moving as u32) << 31
            }
            // Everything else can only be written.
            _ => 0,
        }
    }

    fn write(&mut self, context: &mut Context, address: u8, value: u32) {
        self.generate(context);
        match address {
            GSTAT => self.registers[GSTAT as usize] &= !value,
            IFCNT | IOIN | TSTEP | SG_RESULT | MSCNT | DRV_STATUS => {}
            _ => self.registers[address as usize] = value,
        }
        if address == CHOPCONF && value & 15 == 0 {
            self.shorted = false;
        }
        self.regulate(context);
    }

    fn telegram(&mut self, context: &mut Context, telegram: &[u8]) {
        let (body, sum) = telegram.split_at(telegram.len() - 1);
        if crc8(body) != sum[0] {
            if !self.told_crc {
                self.told_crc = true;
                context.note(
                    Severity::Warning,
                    "uart-crc",
                    "a telegram with a wrong checksum: the driver ignores it without a sign",
                );
            }
            return;
        }
        let me = level(context, self.address[0]) as u8 | (level(context, self.address[1]) as u8) << 1;
        if body[1] != me {
            if body[1] < 4 && !self.told_address {
                self.told_address = true;
                context.note(
                    Severity::Note,
                    "uart-address",
                    format!(
                        "a telegram for driver {}; MS1 and MS2 make this one number {me}",
                        body[1]
                    ),
                );
            }
            return;
        }
        let address = body[2] & 0x7f;
        if body.len() == 7 {
            self.registers[IFCNT as usize] = (self.register(IFCNT) + 1) & 255;
            self.write(
                context,
                address,
                u32::from_be_bytes([body[3], body[4], body[5], body[6]]),
            );
            return;
        }
        let mut answer = vec![5, 0xff, address];
        answer.extend(self.read(context, address).to_be_bytes());
        answer.push(crc8(&answer));
        self.answer = answer
            .iter()
            .flat_map(|byte| {
                let data = (0..8).map(move |bit| byte >> bit & 1 != 0);
                std::iter::once(false).chain(data).chain(std::iter::once(true))
            })
            .collect();
        self.answer_bit = self.ears.bit;
        self.answering = true;
        // SENDDELAY in units of 8 bit times, always at least one.
        let delay = (self.register(SLAVECONF) >> 8 & 15) | 1;
        context.timer(TALK, self.answer_bit * 8 * delay as u64);
    }

    fn listen(&mut self, context: &mut Context) {
        if let Some(due) = self.ears.due() {
            context.timer(EARS, due.saturating_sub(context.t));
        }
    }

    fn check_power(&mut self, context: &mut Context) {
        let volts = context.volts(self.motor_supply) - context.volts(self.ground);
        let powered = volts >= self.spec.num("min", 4.75);
        if powered == self.powered {
            return;
        }
        self.powered = powered;
        if powered {
            self.reset();
            self.enable_high = level(context, self.enable);
            self.step_high = level(context, self.step);
            self.serial_high = level(context, self.serial);
            if self.coils_mixed {
                context.note(
                    Severity::Error,
                    "coils-mixed",
                    "the two ends of a motor coil are on different bridges or open: the motor hums and does not turn",
                );
            }
        } else {
            self.answer.clear();
        }
        self.regulate(context);
    }

    /// Loss in the switches, both coils together, and the driver's own supply.
    fn warm(&mut self, context: &mut Context) {
        let watts = 0.17 + self.amps * self.amps * 2.0 * self.spec.num("rds", 0.17);
        let end = 25.0 + watts * self.spec.num("rth", 45.0);
        self.temperature += (end - self.temperature) * (SLOW as f64 * 1e-12) / self.spec.num("warm", 4.0);
        if self.temperature > 150.0 && !self.hot {
            self.hot = true;
            self.registers[GSTAT as usize] |= 2;
            context.note(
                Severity::Error,
                "driver-hot",
                format!(
                    "the driver reached {:.0} C with {:.1} A and switched itself off",
                    self.temperature,
                    self.amps / 2f64.sqrt()
                ),
            );
        } else if self.temperature < 120.0 {
            self.hot = false;
        }
        // The chopper turns the motor supply's power into coil power.
        let watts: f64 = self
            .bridges
            .iter()
            .flatten()
            .map(|bridge| bridge.volts * bridge.amps)
            .sum();
        let volts = context.volts(self.motor_supply).max(4.0);
        let amps = if self.powered {
            7e-3 + watts.max(0.0) / volts
        } else {
            0.0
        };
        if (amps - self.supply_amps).abs() > 1e-3 {
            self.supply_amps = amps;
            context.current(self.supply_current, amps);
        }
    }
}

impl Device for Tmc2209 {
    fn build(&mut self, build: &mut Build) {
        self.motor_supply = build.pin("VMOT|VM|VS");
        self.ground = build.pin("GND|PGND|GNDP");
        build.power(
            self.motor_supply,
            self.ground,
            self.spec.num("min", 4.75),
            self.spec.num("max", 29.0),
            self.spec.source.clone(),
        );
        self.supply_current = build.add(ElementDef::Current {
            from: self.motor_supply,
            to: self.ground,
            amps: 0.0,
        });
        // Inputs and outputs follow the logic supply from outside.
        let logic_supply = build.pin("VCC_IO|VIO|VDD");
        self.enable = build.try_pin("EN|ENN|ENABLE");
        self.step = build.try_pin("STEP|STP");
        self.direction = build.try_pin("DIR");
        self.address = [build.try_pin("MS1|MS1_AD0"), build.try_pin("MS2|MS2_AD1")];
        for pin in [self.step, self.direction, self.address[0], self.address[1]]
            .into_iter()
            .flatten()
        {
            build.add(ElementDef::Resistor {
                a: pin,
                b: self.ground,
                ohms: PULL_DOWN,
            });
        }
        self.serial = build.try_pin("PDN_UART|UART|PDN|RX");
        if let Some(serial) = self.serial {
            self.serial_output = PushPull::new(build, serial, logic_supply);
        }
        self.diag_output = build
            .try_pin("DIAG")
            .map(|diag| PushPull::new(build, diag, logic_supply));
        self.reference = build.try_pin("VREF");
        let mut ends = Vec::new();
        for (index, names) in [["OA1|A1|1A", "OA2|A2|2A"], ["OB1|B1|1B", "OB2|B2|2B"]]
            .into_iter()
            .enumerate()
        {
            if !build.has(names[0]) || !build.has(names[1]) {
                continue;
            }
            let mut bridge = Bridge::default();
            for (half, name) in names.into_iter().enumerate() {
                let (output, inside) = (build.pin(name), build.fresh());
                ends.push(output);
                bridge.sources[half] = build.add(ElementDef::Voltage {
                    plus: inside,
                    minus: self.ground,
                    volts: 0.0,
                });
                bridge.switches[half] = build.add(ElementDef::Resistor {
                    a: inside,
                    b: output,
                    ohms: OFF_OHMS,
                });
                build.limit(
                    bridge.switches[half],
                    "motor output",
                    Limit {
                        amps: self.spec.num("i", 2.8),
                        source: self.spec.source.clone(),
                        ..Limit::default()
                    },
                );
            }
            self.bridges[index] = Some(bridge);
        }
        if let Ok(ends) = <[NodeId; 4]>::try_from(ends) {
            self.coils_mixed = coils_are_mixed(build.design, build.part, ends);
        }
        build.timer(WARM, MS);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.motor_supply {
            self.check_power(context);
        }
        let node = Some(node);
        if node == self.enable {
            let high = level(context, self.enable);
            if high != std::mem::replace(&mut self.enable_high, high) && self.powered {
                if high {
                    self.shorted = false;
                }
                self.regulate(context);
            }
        }
        if node == self.step {
            let high = level(context, self.step);
            // DEDGE: both edges count.
            if high != std::mem::replace(&mut self.step_high, high) && self.powered && (high || self.flag(CHOPCONF, 29))
            {
                self.step_pulse(context);
            }
        }
        if node == self.serial {
            let high = level(context, self.serial);
            // Its own answer is no question.
            if high != std::mem::replace(&mut self.serial_high, high) && self.powered && !self.answering {
                self.ears.edge(context.t, high);
                self.listen(context);
            }
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            REGULATE => {
                self.regulating = false;
                self.generate(context);
                self.regulate(context);
            }
            EARS => {
                if let Some(telegram) = self.ears.poll(context.t) {
                    self.telegram(context, &telegram);
                }
                self.listen(context);
            }
            TALK => match self.answer.pop_front() {
                Some(high) => {
                    self.serial_output.drive(context, Some(high));
                    context.timer(TALK, self.answer_bit);
                }
                None => {
                    self.serial_output.drive(context, None);
                    self.answering = false;
                }
            },
            _ => {
                self.check_power(context);
                self.warm(context);
                self.regulate(context);
                context.timer(WARM, SLOW);
            }
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temp", Some(temperature)) => self.temperature = temperature,
            _ => return Err(format!("understands temp, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "stepper",
            "steps": self.position as f64 / 256.0,
            "amps": self.amps / 2f64.sqrt(),
            "temp": self.temperature,
            "diag": self.diag,
            "stall": self.register(SG_RESULT),
            "strain": self.strain,
            "off": self.hot || self.shorted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values printed by the `calcCRC` of the TMCStepper library.
    #[test]
    fn checksum() {
        assert_eq!(crc8(&[5, 0, 0]), 0x48);
        assert_eq!(crc8(&[5, 0, 6]), 0x6f);
        assert_eq!(crc8(&[5, 1, 0x90, 0, 1, 0x1f, 0x10]), 0x33);
    }
}
