//! Reads what was said on a bus from its lines going high and low.

use crate::record::seconds;
use serde_json::{Value, json};
use silicon::time::Ps;

/// Usual speeds of a serial line, in bits per second.
const BAUDS: [u32; 14] = [
    300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 74880, 115_200, 230_400, 460_800, 921_600, 1_000_000,
];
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
            _ => Err("a bus is i2c, spi or serial".into()),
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
            Self::Serial { line, .. } => vec![Some(line)],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub from: Ps,
    pub to: Ps,
    /// I2C: the address, and whether it is read from.
    pub address: Option<(u16, bool)>,
    pub bytes: Vec<u8>,
    /// SPI: what came back meanwhile.
    pub back: Vec<u8>,
    /// I2C: whether the address and then each byte was answered.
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
            "trouble": self.trouble, "open": self.open,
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
        Bus::Serial { baud, .. } => match baud.or_else(|| speed(line(0))) {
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
                message.address = Some((bits >> 1, bits & 1 != 0));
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
fn speed(line: &[(Ps, bool)]) -> Option<u32> {
    let shortest = line
        .get(1..)?
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .filter(|time| *time > 0)
        .min()?;
    let baud = 1e12 / shortest as f64;
    let far = |usual: u32| (f64::from(usual) / baud - 1.0).abs();
    BAUDS
        .into_iter()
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
