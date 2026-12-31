//! LoRa radios and the air they share. A transmitter tells `~radio` what it
//! sends, from where and how strong; every other radio works out for itself
//! what arrives and whether something else spoils it. `Air` and `Lora` hold
//! nothing of one chip's registers, so that a second radio family can use them.
//!
//! Semtech SX1276/77/78/79 Rev. 7 (May 2020): RF and current tables on pages
//! 13-14 and 18-22, LoRa equations on pages 27 and 31, PA/OCP on pages 84-85,
//! RSSI on page 87, and registers on pages 90-115. Values not in those tables
//! are left unmodelled rather than guessed. The FSK modem is not modelled.

use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "sx1276" => boxed(Sx1276::new(spec)),
        _ => None,
    }
}

// -- the medium ---------------------------------------------------------------

/// How a transmission is modulated. Receivers only understand their own kind.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Kind {
    hz: f64,
    bw: f64,
    /// Spreading factor of LoRa.
    key: u32,
    sync: u32,
    iq: bool,
}

/// One transmission as this receiver gets it.
#[derive(Clone, Debug)]
struct Signal {
    kind: Kind,
    from: Ps,
    /// End of preamble and sync word.
    head: Ps,
    to: Ps,
    dbm: f64,
    info: u32,
    data: Vec<u8>,
    /// Its preamble went by and the receiver has made up its mind.
    tried: bool,
}

struct Air {
    signals: Vec<Signal>,
    /// Where the antenna stands, in metres.
    place: [f64; 2],
    /// Decibels per tenfold distance beyond the first metre, divided by ten.
    loss: f64,
    /// Noise figure of the receiver, and what a person added to the channel.
    figure: f64,
    noise: f64,
    gain: f64,
}

const MEDIUM: &str = "~radio";

impl Air {
    fn new(spec: &Spec) -> Air {
        // Free space has a distance exponent of two. The -174 dBm/Hz thermal
        // floor is also used by the SX1276 AGC equations on datasheet page 92.
        Air {
            signals: Vec::new(),
            place: [spec.num("x", 0.0), spec.num("y", 0.0)],
            loss: spec.num("loss", 2.0),
            figure: spec.num("nf", 6.5),
            noise: f64::NEG_INFINITY,
            gain: spec.num("gain", 0.0),
        }
    }

    fn send(&self, context: &mut Context, kind: &Kind, dbm: f64, times: [Ps; 3], info: u32, data: &[u8]) {
        let hex: String = data.iter().map(|byte| format!("{byte:02x}")).collect();
        context.tell(
            MEDIUM,
            "radio",
            json!([
                kind.hz,
                kind.bw,
                kind.key,
                kind.sync,
                kind.iq,
                times[0],
                times[1],
                times[2],
                dbm + self.gain,
                self.place[0],
                self.place[1],
                info,
                hex
            ]),
        );
    }

    /// Takes in a transmission; its place in the list.
    fn hear(&mut self, value: &Value, now: Ps) -> Option<usize> {
        let number = |at: usize| value[at].as_f64().unwrap_or(0.0);
        let whole = |at: usize| value[at].as_u64().unwrap_or(0);
        let kind = Kind {
            hz: number(0),
            bw: number(1),
            key: whole(2) as u32,
            sync: whole(3) as u32,
            iq: value[4] == true,
        };
        let distance = ((number(9) - self.place[0]).powi(2) + (number(10) - self.place[1]).powi(2))
            .sqrt()
            .max(1.0);
        // Free space for the first metre, then steeper.
        let first = 20.0 * (4.0 * std::f64::consts::PI * kind.hz / 299_792_458.0).log10();
        let dbm = number(8) + self.gain - first - 10.0 * self.loss * distance.log10();
        let data = value[12]
            .as_str()?
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        let from = whole(5);
        // A signal goes once nothing still on the air overlaps it. The new one
        // may begin later than now, after a packet that is just ending.
        let oldest = self
            .signals
            .iter()
            .filter(|signal| signal.to >= now)
            .map(|signal| signal.from)
            .min()
            .unwrap_or(now)
            .min(now);
        self.signals.retain(|signal| signal.to.saturating_add(MS) >= oldest);
        self.signals.push(Signal {
            kind,
            from,
            head: whole(6),
            to: whole(7),
            dbm,
            info: whole(11) as u32,
            data,
            tried: false,
        });
        Some(self.signals.len() - 1)
    }

    fn floor(&self, bw: f64) -> f64 {
        let own = -174.0 + 10.0 * bw.log10() + self.figure;
        10.0 * (10f64.powf(own / 10.0) + 10f64.powf(self.noise / 10.0)).log10()
    }

    /// Power in the channel at one moment.
    fn level(&self, kind: &Kind, t: Ps) -> f64 {
        let sum: f64 = self
            .signals
            .iter()
            .filter(|signal| signal.from <= t && t < signal.to && overlap(&signal.kind, kind))
            .map(|signal| 10f64.powf(signal.dbm / 10.0))
            .sum();
        10.0 * (sum + 10f64.powf(self.floor(kind.bw) / 10.0)).log10()
    }

    /// Is this signal readable between two moments? `need` is its required
    /// SNR and `capture` its documented rejection of a co-channel signal.
    fn clear(&self, at: usize, from: Ps, to: Ps, need: f64, capture: f64) -> bool {
        let signal = &self.signals[at];
        signal.dbm - self.floor(signal.kind.bw) >= need
            && self.signals.iter().enumerate().all(|(other_at, other)| {
                other_at == at
                    || other.to <= from
                    || other.from >= to
                    || !overlap(&other.kind, &signal.kind)
                    || signal.dbm - other.dbm
                        >= if other.kind.key == signal.kind.key && other.kind.bw == signal.kind.bw {
                            capture
                        } else {
                            need
                        }
            })
    }

    /// The commands every radio understands.
    fn command(&mut self, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "place" => match (value[0].as_f64(), value[1].as_f64()) {
                (Some(x), Some(y)) => self.place = [x, y],
                _ => return Err("place needs [x, y] in metres".into()),
            },
            "noise" => self.noise = value.as_f64().ok_or("noise needs a level in dBm")?,
            _ => return Err(format!("understands place and noise, not {name:?}")),
        }
        Ok(())
    }
}

fn overlap(a: &Kind, b: &Kind) -> bool {
    (a.hz - b.hz).abs() < (a.bw + b.bw) / 2.0
}

/// Linear interpolation between datasheet points, not a fitted RF curve.
/// Beyond the table its last point holds: a line drawn on gives nonsense, below
/// zero in the end.
fn between(points: &[(f64, f64)], x: f64) -> f64 {
    let x = x.clamp(points[0].0, points[points.len() - 1].0);
    let i = points.partition_point(|p| p.0 < x).clamp(1, points.len() - 1);
    let (x0, y0) = points[i - 1];
    let (x1, y1) = points[i];
    y0 + (x - x0) * (y1 - y0) / (x1 - x0)
}

// -- LoRa ---------------------------------------------------------------------

/// What a LoRa modem does: symbols, airtime, locking on to a packet.
struct Lora {
    air: Air,
    ear: Kind,
    /// Listening since, or never.
    since: Ps,
    locked: Option<(Ps, Ps)>,
    preamble: u32,
    cr: u32,
    low: bool,
    crc: bool,
    implicit: bool,
    len: usize,
    antenna: bool,
    sent: u32,
    /// The text of the last packet, or nothing if it was none.
    text: String,
    got: u32,
    lost: u32,
    /// Counts the timers for preambles.
    heads: u32,
    on_air: Ps,
    told_antenna: bool,
    told_collision: bool,
}

/// Bits of `Signal::info`: coding rate, slow symbols, checksum, no header.
fn info(cr: u32, low: bool, crc: bool, implicit: bool) -> u32 {
    cr | u32::from(low) << 4 | u32::from(crc) << 5 | u32::from(implicit) << 6
}

/// Timers. `HEAD` carries a number in the bits above, the others exist once.
const HEAD: u32 = 1;
const DONE: u32 = 2;
const SENT: u32 = 3;
const LATE: u32 = 4;
const CAD: u32 = 5;
const FIRST_LOOK: u32 = u32::MAX;

/// Signal to noise, strength, payload and checksum of a received packet.
struct Packet {
    data: Vec<u8>,
    good: bool,
    crc: bool,
    snr: f64,
    dbm: f64,
}

impl Lora {
    fn new(spec: &Spec) -> Lora {
        Lora {
            air: Air::new(spec),
            ear: Kind {
                hz: 434e6,
                bw: 125e3,
                key: 7,
                sync: 0x12,
                iq: false,
            },
            since: NEVER,
            locked: None,
            preamble: 8,
            cr: 1,
            low: false,
            crc: false,
            implicit: false,
            len: 0,
            antenna: true,
            sent: 0,
            text: String::new(),
            got: 0,
            lost: 0,
            heads: 0,
            on_air: 0,
            told_antenna: false,
            told_collision: false,
        }
    }

    fn symbol(&self) -> f64 {
        2f64.powi(self.ear.key as i32) / self.ear.bw
    }

    /// Symbols of a payload, SX1276 data sheet page 31.
    fn symbols(&self, len: usize) -> f64 {
        let sf = f64::from(self.ear.key);
        let bits = 8.0 * len as f64 - 4.0 * sf
            + 8.0
            + 16.0 * f64::from(u8::from(self.crc))
            + if self.implicit { 0.0 } else { 20.0 };
        let per = 4.0 * (sf - 2.0 * f64::from(u8::from(self.low)));
        8.0 + (bits.max(0.0) / per).ceil() * (f64::from(self.cr) + 4.0)
    }

    /// Start, end of the preamble and end of a packet that starts at `t`.
    fn times(&self, t: Ps, len: usize) -> [Ps; 3] {
        let symbol = self.symbol();
        let preamble = f64::from(self.preamble) + 4.25;
        let ps = |count: f64| (count * symbol * 1e12) as Ps;
        [t, t + ps(preamble), t + ps(preamble + self.symbols(len))]
    }

    /// SX1276 table 13 (page 27).
    fn need(&self) -> f64 {
        10.0 - 2.5 * f64::from(self.ear.key)
    }

    /// SX1276 table 10 (page 21): 6 dB with a like LoRa interferer.
    fn capture(&self) -> f64 {
        6.0
    }

    /// Puts the packet on the air; the time until it is over.
    fn send(&mut self, context: &mut Context, dbm: f64, data: &[u8], after: Ps) -> Ps {
        let times = self.times(context.t + after, data.len());
        if !self.antenna && !std::mem::replace(&mut self.told_antenna, true) {
            context.note(
                Severity::Error,
                "no-antenna",
                "sends with its antenna pin open: no radiated packet is modelled, and the unmatched output stage may be damaged; SX1276 datasheet page 84: +20 dBm operation is limited to VSWR 3:1",
            );
        }
        // An open antenna or an unwired output is an open RF path. No
        // attenuation figure is invented for it.
        if self.antenna && dbm.is_finite() {
            let info = info(self.cr, self.low, self.crc, self.implicit);
            self.air.send(context, &self.ear, dbm, times, info, data);
        }
        self.sent = self.sent.wrapping_add(1);
        let text = data.iter().all(|byte| (b' '..=b'~').contains(byte));
        self.text = if text {
            data.iter().map(|&byte| byte as char).collect()
        } else {
            String::new()
        };
        self.on_air += times[2] - times[0];
        times[2] - context.t
    }

    fn listen(&mut self, now: Ps, on: bool) {
        self.since = if on { now } else { NEVER };
        self.locked = None;
    }

    fn radio(&mut self, context: &mut Context, value: &Value) {
        if let Some(at) = self.air.hear(value, context.t) {
            let head = self.air.signals[at].head;
            // Two packets may reach their end of preamble close together, and
            // places in the list change: each timer has a number of its own.
            self.heads = self.heads % 1_000_000 + 1;
            context.timer(HEAD + 16 * self.heads, head.saturating_sub(context.t).max(1));
        }
    }

    /// The preamble of a signal is over: does the receiver follow it? Answers
    /// the time until that packet ends.
    fn head(&mut self, now: Ps) -> Option<Ps> {
        // Everything whose preamble just ended. A signal is looked at once: a
        // receiver cannot join one it let pass.
        let mut passed = Vec::new();
        for (at, signal) in self.air.signals.iter_mut().enumerate() {
            if !signal.tried && signal.head <= now {
                signal.tried = true;
                passed.push(at);
            }
        }
        passed.into_iter().find_map(|at| self.follow(now, at))
    }

    fn follow(&mut self, now: Ps, at: usize) -> Option<Ps> {
        let signal = &self.air.signals[at];
        if signal.to <= now || self.since == NEVER || self.locked.is_some() || !overlap(&signal.kind, &self.ear) {
            return None;
        }
        let same = signal.kind.key == self.ear.key && signal.kind.bw == self.ear.bw;
        // A receiver already running at the start is the supported acquisition
        // case. Mid-preamble acquisition is not specified in the datasheet, so
        // no shorter window is invented. Bit 7 of the information marks a
        // sender whose SF6 frames this receiver cannot read.
        let sf6 = signal.kind.key != 6 || signal.info & 0x80 == 0;
        if !same
            || !sf6
            || self.since > signal.from
            || (signal.kind.hz - self.ear.hz).abs() > self.ear.bw / 4.0
            || signal.kind.iq != self.ear.iq
        {
            return None;
        }
        let (from, head, to, sync) = (signal.from, signal.head, signal.to, signal.kind.sync);
        if !self.air.clear(at, from, head, self.need(), self.capture()) {
            self.lost += 1;
            return None;
        }
        if sync != self.ear.sync {
            return None;
        }
        self.locked = Some((from, to));
        Some(to.saturating_sub(now).max(1))
    }

    /// The packet is over.
    fn done(&mut self, context: &mut Context) -> Option<Packet> {
        let (from, _) = self.locked.take()?;
        let at = self.air.signals.iter().position(|signal| {
            signal.from == from && signal.kind.key == self.ear.key && signal.kind.sync == self.ear.sync
        })?;
        let signal = self.air.signals[at].clone();
        let mine = info(self.cr, self.low, self.crc, self.implicit);
        let mut good =
            self.air.clear(at, signal.head, signal.to, self.need(), self.capture()) && (signal.info ^ mine) & 0x50 == 0;
        // With a header the sender's settings count, without one both sides
        // must agree.
        let crc = if self.implicit {
            self.crc
        } else {
            signal.info & 0x20 != 0
        };
        if self.implicit {
            good &= (signal.info ^ mine) & 0x7f == 0 && signal.data.len() == self.len;
        }
        let mut data = signal.data;
        if self.implicit {
            data.resize(self.len, 0);
        }
        if good {
            self.got += 1;
        } else {
            self.lost += 1;
            if !std::mem::replace(&mut self.told_collision, true) {
                context.note(
                    Severity::Note,
                    "radio-collision",
                    "a packet arrived damaged: another transmission lay over it, or both sides use different settings; SX1276 datasheet page 21: 6 dB co-channel rejection with a like LoRa interferer; page 27: demodulator SNR",
                );
            }
        }
        Some(Packet {
            data,
            good: good || !crc,
            crc,
            snr: signal.dbm - self.air.floor(signal.kind.bw),
            dbm: signal.dbm,
        })
    }

    fn state(&self, mode: &str) -> Value {
        json!({
            "kind": "radio",
            "mode": mode,
            "hz": self.ear.hz,
            "sf": self.ear.key,
            "bw": self.ear.bw,
            "sent": self.sent,
            "text": self.text,
            "received": self.got,
            "damaged": self.lost,
            "airtime": self.on_air as f64 * 1e-12,
            "place": self.air.place,
        })
    }
}

// -- SX1276 -------------------------------------------------------------------

/// SX1276 as on the RFM95W, in LoRa mode. Its FSK registers are there, its FSK
/// modem is not.
struct Sx1276 {
    spec: Spec,
    lora_modem: Lora,
    reg: [u8; 128],
    /// Registers 0x0d to 0x3f of the FSK page.
    fsk: [u8; 128],
    fifo: [u8; 256],
    ptr: u8,
    /// Where the next received byte goes.
    rxp: u8,
    /// Address and direction of the SPI transfer under way.
    op: Option<(u8, bool)>,
    mode: u8,
    /// When the timers `DONE` to `CAD` are due.
    due: [Ps; 6],
    amps: f64,
    powered: bool,
    told_output: bool,
    told_current: bool,
    told_fsk: bool,
    supply: NodeId,
    ground: NodeId,
    current: ElId,
    wire: Option<SpiWire>,
    dio: [Option<PushPull>; 4],
    driven: [Option<bool>; 4],
    reset_pin: Option<NodeId>,
    held: bool,
}

impl Sx1276 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            lora_modem: Lora::new(spec),
            reg: [0; 128],
            fsk: [0; 128],
            fifo: [0; 256],
            ptr: 0,
            rxp: 0,
            op: None,
            mode: 1,
            due: [NEVER; 6],
            amps: 0.0,
            powered: false,
            told_output: false,
            told_current: false,
            told_fsk: false,
            supply: 0,
            ground: 0,
            current: 0,
            wire: None,
            dio: [None; 4],
            driven: [None; 4],
            reset_pin: None,
            held: false,
        }
    }

    fn arm(&mut self, context: &mut Context, id: u32, wait: Ps) {
        self.due[id as usize] = context.t.saturating_add(wait);
        context.timer(id, wait);
    }

    fn cancel(&mut self) {
        self.due = [NEVER; 6];
    }

    fn draw(&mut self, context: &mut Context, amps: f64) {
        self.amps = amps;
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    /// Power-on values from the LoRa register table on pages 102-108.
    fn reset(&mut self, context: &mut Context) {
        self.reg = [0; 128];
        for (address, value) in [
            (1, 0x09),
            (2, 0x1a),
            (3, 0x0b),
            (5, 0x52),
            (6, 0x6c),
            (7, 0x80),
            (9, 0x4f),
            (0x0a, 9),
            (0x0b, 0x2b),
            (0x0c, 0x20),
            (0x0e, 0x80),
            (0x1d, 0x72),
            (0x1e, 0x70),
            (0x1f, 0x64),
            (0x21, 8),
            (0x22, 1),
            (0x23, 0xff),
            (0x31, 0xc3),
            (0x33, 0x27),
            (0x37, 0x0a),
            (0x39, 0x12),
            (0x3b, 0x1d),
            (0x42, 0x12),
            (0x4d, 0x84),
        ] {
            self.reg[address] = value;
        }
        (self.mode, self.ptr, self.rxp) = (1, 0, 0);
        self.lora_modem.listen(context.t, false);
        self.cancel();
        self.tune();
        self.draw(context, 1.6e-3);
    }

    fn lora(&self) -> bool {
        self.reg[1] & 0x80 != 0
    }

    /// SX1276 register map on pages 102-108 and FRF equation on page 36.
    fn tune(&mut self) {
        let g = &self.reg;
        let frequency = u32::from(g[6]) << 16 | u32::from(g[7]) << 8 | u32::from(g[8]);
        let bw = [
            7812.5, 10416.7, 15625.0, 20833.3, 31250.0, 41666.7, 62500.0, 125e3, 250e3, 500e3,
        ][usize::from(g[0x1d] >> 4).min(9)];
        let modem = &mut self.lora_modem;
        modem.ear = Kind {
            hz: f64::from(frequency) * 32e6 / 524288.0,
            bw,
            key: u32::from(g[0x1e] >> 4).max(6),
            sync: u32::from(g[0x39]),
            iq: g[0x33] & 0x40 != 0,
        };
        // Table 10, pages 20 and 21, highest LNA gain at SF7/125 kHz: -123 dBm
        // on band 1 and -125 dBm on bands 2 and 3 (RFS_L125_LF). Page 27 gives
        // -7.5 dB SNR at SF7.
        modem.air.figure = if modem.ear.hz > 525e6 { 7.5 } else { 5.5 };
        modem.preamble = u32::from(g[0x20]) << 8 | u32::from(g[0x21]);
        modem.cr = u32::from(g[0x1d] >> 1 & 7).clamp(1, 4);
        modem.implicit = g[0x1d] & 1 != 0;
        modem.crc = g[0x1e] & 4 != 0;
        modem.low = g[0x26] & 8 != 0;
        modem.len = usize::from(g[0x22]);
    }

    fn raise(&mut self, context: &mut Context, bits: u8) {
        self.reg[0x12] |= bits & !self.reg[0x11];
        self.pins(context);
    }

    /// DIO0 to DIO3. Datasheet page 46: LoRa mapping; register bits on page 108.
    fn pins(&mut self, context: &mut Context) {
        let (flags, map) = (self.reg[0x12], self.reg[0x40]);
        let pick = |list: [u8; 4], shift: u8| list[usize::from(map >> shift & 3)];
        let on = [
            pick([0x40, 0x08, 0x04, 0], 6),
            pick([0x80, 0x02, 0x01, 0], 4),
            pick([0x02, 0x02, 0x02, 0], 2),
            pick([0x04, 0x10, 0x20, 0], 0),
        ];
        let lora = self.lora();
        for ((output, driven), bit) in self.dio.iter().zip(&mut self.driven).zip(on) {
            let level = self.powered.then_some(lora && flags & bit != 0);
            if let Some(output) = output
                && *driven != level
            {
                *driven = level;
                output.drive(context, level);
            }
        }
    }

    /// LoRa receive current from datasheet page 19, selected by RF band and
    /// the bandwidth groups in table 10.
    fn rx_amps(&self) -> f64 {
        let ear = self.lora_modem.ear;
        let step = match ear.bw {
            bw if bw <= 62_500.0 => 0,
            bw if bw <= 125_000.0 => 1,
            bw if bw <= 250_000.0 => 2,
            _ => 3,
        };
        if ear.hz > 525e6 {
            [9.9e-3, 10.3e-3, 11.1e-3, 12.6e-3][step]
        } else {
            [11.0e-3, 11.5e-3, 12.4e-3, 13.8e-3][step]
        }
    }

    /// PA equations from datasheet pages 84 and 92. Supply currents are the
    /// table 6 points on page 14, with straight lines between them. Answers
    /// the output in dBm and the supply current.
    fn power_out(&mut self, context: &mut Context) -> (f64, f64) {
        let (config, boost) = (self.reg[9], self.reg[0x4d] & 7 == 7);
        let steps = f64::from(config & 15);
        if config & 0x80 == 0 {
            let dbm = 10.8 + 0.6 * f64::from(config >> 4 & 7) - 15.0 + steps;
            let amps = between(&[(7.0, 0.020), (13.0, 0.029)], dbm);
            let wired = self.spec.num("rfo", 0.0) != 0.0;
            if !wired && !std::mem::replace(&mut self.told_output, true) {
                context.note(
                    Severity::Error,
                    "radio-wrong-output",
                    "sends through the RFO output, but on this module only PA_BOOST is wired to the antenna: nobody hears it; SX1276 datasheet page 92: RegPaConfig bit 7 selects RFO or PA_BOOST",
                );
            }
            return (if wired { dbm } else { f64::NEG_INFINITY }, amps);
        }
        let dbm = if boost { 5.0 + steps } else { 2.0 + steps };
        let need = between(&[(17.0, 0.087), (20.0, 0.120)], dbm);
        let protection = self.reg[0x0b];
        let trim = f64::from(protection & 31);
        // Datasheet page 85, table 37. Bit 5 disables the limiter.
        let most = if protection & 0x20 == 0 {
            f64::INFINITY
        } else if trim <= 15.0 {
            0.045 + 0.005 * trim
        } else {
            (-0.03 + 0.01 * trim).min(0.24)
        };
        // Table 6 begins at +17 dBm. Below it the current is not known, only
        // that it is no more, so nothing can be said about the limiter.
        if need <= most || dbm < 17.0 {
            return (dbm, need);
        }
        // OCP reduces output power (page 84). Scale mW by the available
        // current ratio rather than inventing a power/current exponent.
        let reduced = dbm + 10.0 * (most / need).log10();
        if !std::mem::replace(&mut self.told_current, true) {
            context.note(
                Severity::Warning,
                "radio-current-limit",
                format!(
                    "is set to {dbm:.0} dBm, which takes {:.0} mA, but its own current limit is {:.0} mA: output falls to {reduced:.1} dBm; SX1276 datasheet pages 84-85, table 37",
                    need * 1e3,
                    most * 1e3
                ),
            );
        }
        (reduced, most)
    }

    fn enter(&mut self, context: &mut Context, value: u8) {
        let was = self.mode;
        // The LoRa bit only changes in sleep. Page 102 can be read as "already
        // asleep", but arduino-LoRa and RadioHead write 0x80 once from the FSK
        // standby after reset, and RadioHead then reads 0x80 back: the write
        // that puts the chip to sleep carries the bit.
        let long = if was == 0 || value & 7 == 0 {
            value & 0x80
        } else {
            self.reg[1] & 0x80
        };
        self.reg[1] = long | value & 0x7f;
        self.mode = value & 7;
        self.tune();
        let receiving = matches!(self.mode, 5 | 6);
        if !receiving || was != self.mode {
            let on = receiving && self.lora();
            self.lora_modem.listen(context.t, on);
        }
        for id in [SENT, LATE, CAD] {
            self.due[id as usize] = NEVER;
        }
        let mut amps = [0.2e-6, 1.6e-3, 5.8e-3, 0.0, 5.8e-3, 11.5e-3, 11.5e-3, 11.5e-3][usize::from(self.mode)];
        match self.mode {
            0 => self.ptr = 0,
            _ if !self.lora() => {
                if matches!(self.mode, 3 | 5) && !std::mem::replace(&mut self.told_fsk, true) {
                    context.note(
                        Severity::Note,
                        "not-modelled",
                        "the FSK modem of this radio is not simulated, only LoRa",
                    );
                }
            }
            3 => {
                let (dbm, current) = self.power_out(context);
                amps = current;
                let base = self.reg[0x0e];
                let data: Vec<u8> = (0..self.reg[0x22])
                    .map(|at| self.fifo[usize::from(base.wrapping_add(at))])
                    .collect();
                // Datasheet page 18: TS_TR with the synthesizer enabled.
                let over = self.lora_modem.send(context, dbm, &data, 120 * US);
                self.arm(context, SENT, over);
            }
            5 | 6 => {
                amps = self.rx_amps();
                self.rxp = self.reg[0x0f];
                if self.mode == 6 {
                    let symbols = u32::from(self.reg[0x1e] & 3) << 8 | u32::from(self.reg[0x1f]);
                    let wait = (f64::from(symbols) * self.lora_modem.symbol() * 1e12) as Ps;
                    self.arm(context, LATE, wait);
                }
            }
            // Datasheet page 44: CAD receiver time is (2^SF + 32) / BW.
            7 => {
                amps = self.rx_amps();
                let ear = self.lora_modem.ear;
                let wait = (f64::from((1u32 << ear.key) + 32) / ear.bw * 1e12) as Ps;
                self.arm(context, CAD, wait);
            }
            _ => {}
        }
        self.draw(context, amps);
    }

    fn standby(&mut self, context: &mut Context) {
        self.enter(context, self.reg[1] & 0xf8 | 1);
    }

    fn load(&mut self, now: Ps, address: u8) -> u8 {
        if !self.lora() && (0x0d..0x40).contains(&address) {
            // The oscillator is calibrated at once.
            return if address == 0x3e {
                0xd0
            } else {
                self.fsk[usize::from(address)]
            };
        }
        let modem = &self.lora_modem;
        match address {
            0 => {
                if self.mode == 0 {
                    0
                } else {
                    self.fifo[usize::from(self.ptr)]
                }
            }
            0x0d => self.ptr,
            0x18 => (u8::from(modem.locked.is_some()) * 0x0b) | 0x10,
            0x1b => (modem.air.level(&modem.ear, now) + self.offset()).clamp(0.0, 255.0) as u8,
            // Noise of the band: a source of random numbers.
            0x2c => (now / 1000 % 251) as u8,
            _ => self.reg[usize::from(address & 0x7f)],
        }
    }

    /// Datasheet page 87: HF and LF LoRa RSSI offsets.
    fn offset(&self) -> f64 {
        if self.lora_modem.ear.hz > 525e6 { 157.0 } else { 164.0 }
    }

    fn store(&mut self, context: &mut Context, address: u8, value: u8) {
        if !self.lora() && (0x0d..0x40).contains(&address) {
            self.fsk[usize::from(address)] = value;
            return;
        }
        match address {
            0 => {
                if self.mode != 0 {
                    self.fifo[usize::from(self.ptr)] = value;
                }
            }
            1 => self.enter(context, value),
            0x0d => self.ptr = value,
            0x12 => {
                self.reg[0x12] &= !value;
                self.pins(context);
            }
            0x10 | 0x13..=0x1c | 0x25 | 0x28..=0x2c | 0x42 => {}
            _ => {
                self.reg[usize::from(address & 0x7f)] = value;
                self.tune();
                if address == 0x40 {
                    self.pins(context);
                }
            }
        }
    }

    /// Supply and RESET.
    fn look(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let powered = volts >= self.spec.num("min", 1.8);
        let held = self
            .reset_pin
            .is_some_and(|node| context.volts(node) - context.volts(self.ground) < 0.3 * volts);
        let changed = powered != self.powered || held != self.held;
        (self.powered, self.held) = (powered, held);
        if changed {
            if powered {
                self.reset(context);
            } else {
                self.cancel();
                self.lora_modem.listen(context.t, false);
                (self.mode, self.amps) = (1, 0.0);
            }
            self.pins(context);
        }
        self.draw(context, self.amps);
    }

    fn packet(&mut self, context: &mut Context) {
        let Some(packet) = self.lora_modem.done(context) else {
            return;
        };
        let start = self.rxp;
        for byte in &packet.data {
            self.fifo[usize::from(self.rxp)] = *byte;
            self.rxp = self.rxp.wrapping_add(1);
        }
        self.reg[0x10] = start;
        self.reg[0x13] = packet.data.len() as u8;
        self.reg[0x19] = (packet.snr * 4.0).round() as i8 as u8;
        let floor = self.lora_modem.air.floor(self.lora_modem.ear.bw);
        self.reg[0x1a] = (packet.dbm.max(floor) + self.offset()).clamp(0.0, 255.0).round() as u8;
        self.reg[0x1c] = u8::from(packet.crc) << 6;
        self.raise(context, 0x40 | if packet.good { 0 } else { 0x20 });
        if self.mode == 6 {
            self.standby(context);
        }
    }
}

impl SpiModel for Sx1276 {
    fn select(&mut self, _context: &mut Context, _selected: bool) -> u8 {
        self.op = None;
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        let Some((address, write)) = self.op else {
            self.op = Some((byte & 0x7f, byte & 0x80 != 0));
            return if byte & 0x80 == 0 {
                self.load(context.t, byte)
            } else {
                0
            };
        };
        if write {
            self.store(context, address, byte);
        }
        if address == 0 {
            self.ptr = self.ptr.wrapping_add(u8::from(self.mode != 0));
        }
        let next = if address == 0 { 0 } else { (address + 1) & 0x7f };
        self.op = Some((next, write));
        if write { 0 } else { self.load(context.t, next) }
    }
}

impl Device for Sx1276 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("3.3V|VCC|VDD|3V3|VBAT_ANA|13");
        self.ground = build.pin("GND|1");
        build.power(
            self.supply,
            self.ground,
            self.spec.num("min", 1.8),
            self.spec.num("max", 3.7),
            source,
        );
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        let cs = build.pin("NSS|CS");
        let sck = build.pin("SCK");
        let mosi = build.pin("MOSI");
        let miso = build.pin("MISO");
        self.wire = Some(SpiWire::new(build, self.supply, cs, sck, mosi, Some(miso), 0));
        for (place, names) in ["DIO0|14", "DIO1|15", "DIO2|16", "DIO3|11"].into_iter().enumerate() {
            self.dio[place] = build.try_pin(names).map(|node| PushPull::new(build, node, self.supply));
        }
        self.reset_pin = build.try_pin("RESET|NRESET|RST|6");
        if let Some(node) = self.reset_pin {
            build.add(ElementDef::Resistor {
                a: node,
                b: self.supply,
                ohms: 50e3,
            });
        }
        self.lora_modem.antenna = build
            .try_pin("ANT|RFIO|ANTENNA")
            .is_none_or(|node| build.design.nodes[node].pins > 1);
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.look(context);
        let mut wire = self.wire.take().unwrap();
        if self.powered && !self.held {
            wire.input(context, node, self);
        }
        self.wire = Some(wire);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        self.wire.as_ref().map(SpiWire::bit_wires)
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        let mut wire = self.wire.take().unwrap();
        if self.powered && !self.held {
            wire.bits(context, bits, count, self);
        }
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            return self.look(context);
        }
        if id % 16 == HEAD {
            if let Some(left) = self.lora_modem.head(context.t) {
                self.due[LATE as usize] = NEVER;
                self.arm(context, DONE, left);
                self.raise(context, 0x10);
            }
            return;
        }
        if self.due.get(id as usize) != Some(&context.t) {
            return;
        }
        self.due[id as usize] = NEVER;
        match id {
            DONE => self.packet(context),
            SENT if self.mode == 3 => {
                self.raise(context, 0x08);
                self.standby(context);
            }
            LATE if self.mode == 6 && self.lora_modem.locked.is_none() => {
                self.raise(context, 0x80);
                self.standby(context);
            }
            CAD if self.mode == 7 => {
                let modem = &self.lora_modem;
                let ear = modem.ear;
                let any = modem.air.signals.iter().any(|signal| {
                    signal.from < context.t
                        && signal.to > context.t
                        && signal.kind.key == ear.key
                        && signal.kind.bw == ear.bw
                        && overlap(&signal.kind, &ear)
                        && signal.dbm - modem.air.floor(ear.bw) > modem.need()
                });
                self.raise(context, 0x04 | u8::from(any));
                self.standby(context);
            }
            _ => {}
        }
    }

    fn medium(&self) -> Option<&'static str> {
        Some(MEDIUM)
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        if name == "radio" {
            // A radio without supply hears nothing.
            if self.powered && !self.held {
                self.lora_modem.radio(context, value);
            }
            return Ok(());
        }
        self.lora_modem.air.command(name, value)
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mode = [
            "sleep",
            "standby",
            "tuning",
            "sending",
            "tuning",
            "listening",
            "listening",
            "scanning",
        ][usize::from(self.mode)];
        self.lora_modem.state(if self.powered { mode } else { "off" })
    }
}
