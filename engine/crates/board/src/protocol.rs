//! Reads what was said on a bus from its lines going high and low.

use crate::bus::ONE_WIRE_RESET;
use crate::can;
use crate::record::seconds;
use serde_json::{Value, json};
use silicon::time::Ps;

/// Usual speeds of a serial line, in bits per second.
const BAUDS: [u32; 14] = [
    300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 74880, 115_200, 230_400, 460_800, 921_600, 1_000_000,
];
/// Usual speeds of a CAN bus.
const CAN_BAUDS: [u32; 10] = [
    10_000, 20_000, 50_000, 83_333, 100_000, 125_000, 250_000, 500_000, 800_000, 1_000_000,
];
const US: Ps = 1_000_000;
/// A pause of this many clock periods ends a message of SPI without a select line.
const PAUSE: u64 = 10;
/// Longest message kept in one piece.
const LONGEST: usize = 256;

pub enum Bus {
    I2c {
        sda: String,
        scl: String,
    },
    Spi {
        clock: String,
        out: Option<String>,
        back: Option<String>,
        select: Option<String>,
        mode: u8,
    },
    Serial {
        line: String,
        baud: Option<u32>,
    },
    OneWire {
        line: String,
    },
    Can {
        line: String,
        baud: Option<u32>,
    },
}

impl Bus {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let maybe = |name: &str| value[name].as_str().filter(|net| !net.is_empty()).map(String::from);
        let net = |name: &str| maybe(name).ok_or_else(|| format!("this bus needs \"{name}\""));
        match value["kind"].as_str() {
            Some("i2c") => Ok(Self::I2c {
                sda: net("sda")?,
                scl: net("scl")?,
            }),
            Some("spi") => {
                let (out, back) = (maybe("out"), maybe("back"));
                if out.is_none() && back.is_none() {
                    return Err("SPI needs a data line".into());
                }
                let mode = value["mode"].as_u64().unwrap_or(0).min(3) as u8;
                Ok(Self::Spi {
                    clock: net("clock")?,
                    out,
                    back,
                    select: maybe("select"),
                    mode,
                })
            }
            Some("serial") => Ok(Self::Serial {
                line: net("line")?,
                baud: value["baud"].as_u64().map(|baud| baud.clamp(1, 100_000_000) as u32),
            }),
            Some("onewire") => Ok(Self::OneWire { line: net("line")? }),
            Some("can") => Ok(Self::Can {
                line: net("line")?,
                baud: value["baud"].as_u64().map(|baud| baud.clamp(1, 100_000_000) as u32),
            }),
            _ => Err("a bus is i2c, spi, serial, onewire or can".into()),
        }
    }

    pub fn nets(&self) -> Vec<Option<&str>> {
        match self {
            Self::I2c { sda, scl } => vec![Some(sda), Some(scl)],
            Self::Spi {
                clock,
                out,
                back,
                select,
                ..
            } => {
                vec![Some(clock), out.as_deref(), back.as_deref(), select.as_deref()]
            }
            Self::Serial { line, .. } | Self::OneWire { line } | Self::Can { line, .. } => vec![Some(line)],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub from: Ps,
    pub to: Ps,
    /// I2C: the address, and whether it is read from. CAN: the identifier, and whether it only asks.
    pub address: Option<(u32, bool)>,
    /// CAN: an identifier of 29 bits.
    pub extended: bool,
    pub bytes: Vec<u8>,
    /// SPI: what came back meanwhile. 1-Wire: the address that a search found.
    pub back: Vec<u8>,
    /// I2C: whether the address and then each byte was answered. 1-Wire: whether anybody was
    /// there after the reset. CAN: whether anybody acknowledged.
    pub answered: Vec<bool>,
    /// What is wrong with it.
    pub trouble: Option<&'static str>,
    /// It goes on.
    pub open: bool,
}

impl Message {
    pub fn json(&self) -> Value {
        json!({
            "from": seconds(self.from), "to": seconds(self.to),
            "address": self.address.map(|address| address.0), "read": self.address.map(|address| address.1),
            "bytes": self.bytes, "back": self.back, "answered": self.answered,
            "trouble": self.trouble, "open": self.open, "extended": self.extended,
        })
    }
}

type Line = Vec<(Ps, bool)>;

/// The messages, and what was found out about the bus. `lines` are those of [`Bus::nets`].
pub fn read(bus: &Bus, lines: &[Option<Line>], now: Ps) -> (Vec<Message>, Value) {
    let line = |at: usize| lines[at].as_deref().unwrap_or(&[]);
    match bus {
        Bus::I2c { .. } => (i2c(line(0), line(1), now), Value::Null),
        Bus::Spi { mode, .. } => {
            let some = |at: usize| lines[at].as_deref();
            (spi(line(0), some(1), some(2), some(3), *mode, now), Value::Null)
        }
        Bus::OneWire { .. } => (one_wire(line(0), now), Value::Null),
        Bus::Can { baud, .. } => match baud.or_else(|| speed(line(0), &CAN_BAUDS)) {
            Some(baud) => (can_frames(line(0), baud, now), json!({"baud": baud})),
            None => (Vec::new(), Value::Null),
        },
        Bus::Serial { baud, .. } => match baud.or_else(|| speed(line(0), &BAUDS)) {
            Some(baud) => (serial(line(0), baud, now), json!({"baud": baud})),
            None => (Vec::new(), Value::Null),
        },
    }
}

fn state(line: &[(Ps, bool)], t: Ps) -> bool {
    let after = line.partition_point(|edge| edge.0 <= t);
    line.get(after.saturating_sub(1)).is_none_or(|edge| edge.1)
}

fn i2c(sda: &[(Ps, bool)], scl: &[(Ps, bool)], now: Ps) -> Vec<Message> {
    // At one moment the clock falls first and rises last: data moves while it is low.
    let mut edges: Vec<(Ps, u8, bool)> = Vec::new();
    edges.extend(scl.iter().skip(1).map(|&(t, high)| (t, if high { 2 } else { 0 }, high)));
    edges.extend(sda.iter().skip(1).map(|&(t, high)| (t, 1, high)));
    edges.sort_by_key(|edge| (edge.0, edge.1));
    let first = |line: &[(Ps, bool)]| line.first().is_none_or(|edge| edge.1);
    let (mut data, mut clock) = (first(sda), first(scl));
    let mut messages = Vec::new();
    let mut current: Option<Message> = None;
    let (mut bits, mut count, mut in_address) = (0u16, 0, true);
    for (t, order, high) in edges {
        if order != 1 {
            clock = high;
            let Some(message) = current.as_mut().filter(|_| high) else {
                continue;
            };
            message.to = t;
            count += 1;
            if count <= 8 {
                bits = bits << 1 | u16::from(data);
                continue;
            }
            if in_address {
                message.address = Some((u32::from(bits >> 1), bits & 1 != 0));
            } else if message.bytes.len() < LONGEST {
                message.bytes.push(bits as u8);
            }
            message.answered.push(!data);
            (bits, count, in_address) = (0, 0, false);
            continue;
        }
        data = high;
        if !clock {
            continue;
        }
        // Data that moves while the clock is high is a start or a stop.
        if let Some(mut message) = current.take() {
            // The clock is up once more before each of them.
            if count > 1 {
                message.trouble = Some("broken off in the middle of a byte");
            }
            if message.address.is_some() || message.trouble.is_some() {
                message.to = t;
                messages.push(message);
            }
        }
        if !high {
            current = Some(Message {
                from: t,
                to: t,
                ..Message::default()
            });
            (bits, count, in_address) = (0, 0, true);
        }
    }
    if let Some(mut message) = current.filter(|message| message.address.is_some()) {
        (message.open, message.to) = (true, now);
        messages.push(message);
    }
    messages
}

fn spi(
    clock: &[(Ps, bool)],
    out: Option<&[(Ps, bool)]>,
    back: Option<&[(Ps, bool)]>,
    select: Option<&[(Ps, bool)]>,
    mode: u8,
    now: Ps,
) -> Vec<Message> {
    // Modes 0 and 3 read when the clock rises, 1 and 2 when it falls.
    let rising = mode == 0 || mode == 3;
    let reads: Vec<Ps> = clock
        .iter()
        .skip(1)
        .filter(|edge| edge.1 == rising)
        .map(|edge| edge.0)
        .collect();
    let period = reads.windows(2).map(|pair| pair[1] - pair[0]).min().unwrap_or(0);
    // The stretches that belong together: from, to, and whether the end was seen.
    let mut stretches: Vec<(Ps, Ps, bool)> = Vec::new();
    match select {
        Some(select) => {
            for (at, &(t, high)) in select.iter().enumerate() {
                if !high {
                    let end = select.get(at + 1);
                    stretches.push((t, end.map_or(now, |edge| edge.0), end.is_some()));
                }
            }
        }
        None => {
            for &t in &reads {
                match stretches.last_mut() {
                    Some(last) if t - last.1 <= period * PAUSE => last.1 = t,
                    _ => stretches.push((t, t, true)),
                }
            }
        }
    }
    let mut messages = Vec::new();
    for (from, to, ended) in stretches {
        let start = reads.partition_point(|t| *t < from);
        let end = reads.partition_point(|t| *t <= to);
        let reads = &reads[start..end];
        // Without a select line a single edge is only the clock going to its resting place.
        if reads.is_empty() || select.is_none() && reads.len() == 1 {
            continue;
        }
        // What stood on a line just before the clock moved, as a chip reads it.
        let bytes = |line: Option<&[(Ps, bool)]>| -> Vec<u8> {
            let Some(line) = line else { return Vec::new() };
            reads
                .as_chunks::<8>()
                .0
                .iter()
                .take(LONGEST)
                .map(|bits| {
                    bits.iter()
                        .fold(0, |byte, &t| byte << 1 | u8::from(state(line, t.saturating_sub(1))))
                })
                .collect()
        };
        messages.push(Message {
            from,
            to,
            bytes: bytes(out),
            back: bytes(back),
            trouble: (ended && !reads.len().is_multiple_of(8)).then_some("does not end with a whole byte"),
            open: !ended,
            ..Message::default()
        });
    }
    messages
}

/// The speed that fits the shortest pulse, if it is a usual one.
fn speed(line: &[(Ps, bool)], usual: &[u32]) -> Option<u32> {
    let shortest = line
        .get(1..)?
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .filter(|time| *time > 0)
        .min()?;
    let baud = 1e12 / shortest as f64;
    let far = |usual: u32| (f64::from(usual) / baud - 1.0).abs();
    usual
        .iter()
        .copied()
        .min_by(|a, b| far(*a).total_cmp(&far(*b)))
        .filter(|usual| far(*usual) < 0.05)
}

/// Eight bits, no parity, the lowest first.
fn serial(line: &[(Ps, bool)], baud: u32, now: Ps) -> Vec<Message> {
    let bit = 1e12 / f64::from(baud);
    let mut messages: Vec<Message> = Vec::new();
    let mut free = 0;
    for &(t, high) in line.iter().skip(1) {
        if high || t < free {
            continue;
        }
        let at = |place: f64| t + (place * bit) as Ps;
        if at(9.5) > now {
            break;
        }
        let byte = (0..8).fold(0, |byte, place| {
            byte | u8::from(state(line, at(1.5 + f64::from(place)))) << place
        });
        let good = state(line, at(9.5));
        free = at(9.5);
        let end = at(10.0);
        let joins = messages.last().is_some_and(|last: &Message| {
            t < last.to + (2.0 * bit) as Ps && last.bytes.last() != Some(&b'\n') && last.bytes.len() < LONGEST
        });
        if !joins {
            messages.push(Message {
                from: t,
                ..Message::default()
            });
        }
        if let Some(message) = messages.last_mut() {
            message.bytes.push(byte);
            message.to = end;
            if !good {
                message.trouble = Some("a stop bit is missing; the speed may be another");
            }
        }
    }
    messages
}

/// 1-Wire with the usual times (Analog Devices, DS18B20 data sheet): a reset is low for 480 us
/// or more ([`ONE_WIRE_RESET`]), and whoever is there answers within 60 us. A bit begins as the line falls and stands
/// on it 15 us later, from whichever side it comes. The lowest bit comes first.
fn one_wire(line: &[(Ps, bool)], now: Ps) -> Vec<Message> {
    let mut messages: Vec<Message> = Vec::new();
    let mut bits: Vec<bool> = Vec::new();
    // The first bits come from the master, who keeps to its times.
    let mut odd = false;
    let mut presence = 0;
    let finish = |messages: &mut Vec<Message>, bits: &mut Vec<bool>, odd: &mut bool, open: bool| {
        if let Some(message) = messages.last_mut() {
            fill(message, bits, open);
            if *odd {
                message.trouble = Some("these are not the times of 1-Wire; a DHT sensor talks like this");
            }
        }
        bits.clear();
        *odd = false;
    };
    for (at, &(t, high)) in line.iter().enumerate().skip(1) {
        if high {
            continue;
        }
        let up = line.get(at + 1).map(|edge| edge.0);
        let low = up.unwrap_or(now) - t;
        if low >= ONE_WIRE_RESET {
            let Some(up) = up else { break };
            finish(&mut messages, &mut bits, &mut odd, false);
            messages.push(Message {
                from: t,
                to: up,
                answered: vec![false],
                ..Message::default()
            });
            presence = up + 60 * US;
            continue;
        }
        let Some(message) = messages.last_mut() else { continue };
        if t <= presence {
            presence = 0;
            message.answered = vec![true];
            message.to = up.unwrap_or(now);
            continue;
        }
        if t + 15 * US > now {
            break;
        }
        odd |= bits.len() < 8 && (20 * US..55 * US).contains(&low);
        if bits.len() < 8 * LONGEST {
            bits.push(state(line, t + 15 * US));
        }
        message.to = t + 60 * US;
    }
    // Nothing ends a message but the next reset, or a pause that no program makes between bits.
    let open = messages.last().is_some_and(|last| now < last.to + 1000 * US);
    finish(&mut messages, &mut bits, &mut odd, open);
    messages
}

fn fill(message: &mut Message, bits: &[bool], open: bool) {
    let byte = |bits: &[bool]| bits.iter().rev().fold(0u8, |byte, bit| byte << 1 | u8::from(*bit));
    let (first, rest) = bits.split_at(bits.len().min(8));
    let search = first.len() == 8 && matches!(byte(first), 0xf0 | 0xec);
    message.open = open;
    if search {
        // A bit of the address, its opposite, and then which way the search goes on.
        message.bytes = vec![byte(first)];
        let found: Vec<bool> = rest.as_chunks::<3>().0.iter().take(64).map(|step| step[2]).collect();
        if rest.first() == Some(&true) && rest.get(1) == Some(&true) {
            message.trouble = Some("nobody took part in the search");
        } else if found.len() == 64 {
            message.back = found.as_chunks::<8>().0.iter().map(|bits| byte(bits)).collect();
        }
        return;
    }
    let (bytes, left) = bits.as_chunks::<8>();
    message.bytes = bytes.iter().map(|bits| byte(bits)).collect();
    // A master that waits for a measurement reads single bits.
    if !open && !left.is_empty() && !bits.is_empty() && bytes.is_empty() {
        message.trouble = Some("broken off in the middle of a byte");
    }
}

/// CAN frames on the line between a transceiver and its chip, where low is dominant.
fn can_frames(line: &[(Ps, bool)], baud: u32, now: Ps) -> Vec<Message> {
    let bit = 1e12 / f64::from(baud);
    let mut messages = Vec::new();
    let mut free = 0;
    for &(start, high) in line.iter().skip(1) {
        if high || start < free {
            continue;
        }
        // Each step to dominant sets the clock right again.
        let (mut since, mut place) = (start, 0.0f64);
        let mut next = |line: &[(Ps, bool)]| -> Option<(bool, Ps)> {
            let read = since + ((place + 0.75) * bit) as Ps;
            if read > now {
                return None;
            }
            let after = line.partition_point(|edge| edge.0 <= read);
            let edge = line
                .get(after.saturating_sub(1))
                .filter(|edge| !edge.1 && edge.0 > since);
            match edge {
                Some(edge) => (since, place) = (edge.0, 1.0),
                None => place += 1.0,
            }
            Some((state(line, read), read))
        };
        let (mut bits, mut equal, mut last) = (Vec::new(), 0, true);
        let mut message = Message {
            from: start,
            ..Message::default()
        };
        let mut broken = false;
        let frame = loop {
            let Some((level, t)) = next(line) else { break None };
            message.to = t;
            if equal == 5 {
                // The stuffed bit; without it somebody is reporting an error.
                broken = level == last;
                if broken {
                    break None;
                }
                (equal, last) = (1, level);
                continue;
            }
            equal = if level == last { equal + 1 } else { 1 };
            last = level;
            bits.push(level);
            // Nothing is longer than an extended frame with eight bytes.
            if let Some(frame) = can::decode(&bits) {
                break Some(frame);
            }
        };
        if let Some((frame, good)) = frame {
            // A last stuffed bit may stand before the delimiter.
            let stuffed = equal == 5;
            let tail: Vec<bool> = (0..2 + usize::from(stuffed))
                .map_while(|_| next(line))
                .map(|bit| bit.0)
                .collect();
            let Some(&acknowledge) = tail.get(1 + usize::from(stuffed)) else {
                break;
            };
            message.address = Some((frame.id, frame.remote));
            message.extended = frame.extended;
            message.bytes = frame.bytes().to_vec();
            if frame.remote {
                message.bytes.clear();
            }
            message.answered = vec![!acknowledge];
            message.trouble = (!good).then_some("the checksum is wrong; the speed may be another");
        } else if broken {
            message.trouble = Some("broken off by an error");
        } else {
            break;
        }
        // The bus is free after it has been recessive for a while.
        free = quiet(line, message.to, (7.0 * bit) as Ps, now);
        messages.push(message);
    }
    messages
}

/// The first time from `t` on at which the line has been high for so long.
fn quiet(line: &[(Ps, bool)], t: Ps, long: Ps, now: Ps) -> Ps {
    let mut at = line.partition_point(|edge| edge.0 <= t).saturating_sub(1);
    while let Some(&(since, high)) = line.get(at) {
        let since = since.max(t);
        let end = line.get(at + 1).map_or(now, |edge| edge.0);
        if high && end >= since + long {
            return since + long;
        }
        at += 1;
    }
    Ps::MAX
}
