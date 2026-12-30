//! A chip driven by a small script of pad operations and timed waits.

use crate::bus::UartRx;
use crate::can;
use silicon::chip::Severity;
use silicon::chip::{BitRow, BitWires, Chip, Event, Finding, Pad, Run, RunStop, Source, Stamped, Supply};
use silicon::elf::Image;
use silicon::time::{MS, NEVER, Ps, SEC, US};
use std::collections::VecDeque;

const PADS: usize = 128;
const OUTPUT_OHMS: f64 = 30.0;
const PULL_OHMS: f64 = 40_000.0;

#[derive(Clone, Debug, PartialEq)]
enum Op {
    Pad(u8, PadKind),
    Wait(Ps),
    Until(u8, bool),
    Read(u8),
    Adc(u8),
    UartOn(u8, u32),
    Uart(u8, Ps, Vec<u8>),
    I2c {
        scl: u8,
        sda: u8,
        bit: Ps,
        address: u8,
        write: Vec<u8>,
        read: usize,
    },
    Spi {
        sck: u8,
        mosi: u8,
        miso: u8,
        mode: u8,
        bit: Ps,
        bytes: Vec<u8>,
    },
    /// Sends only, and hands over whole bytes where the board allows it.
    SpiOut {
        sck: u8,
        mosi: u8,
        mode: u8,
        bit: Ps,
        bytes: Vec<u8>,
    },
    CanOn(u8, u8, Ps),
    Can(can::Frame),
    Say,
    Amps(f64),
    Mark,
    Loop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PadKind {
    Drive(Option<bool>),
    Input(Option<bool>),
}

#[derive(Clone, Debug)]
enum Micro {
    Pad(u8, PadKind),
    Delay(Ps),
    BusCheck(u8, u8),
    Ack(u8),
    ReadBit(u8, bool),
    /// A target may hold SCL low until it is ready.
    Stretch(u8),
    StopI2c(u8, u8, Ps),
    FinishI2c,
    FinishSpi,
    Row(BitWires, u8),
    /// The data line after rows: it takes no time of its own.
    Last(u8, bool),
}

pub struct Scripted {
    ops: Vec<(Op, String)>,
    at: usize,
    now: Ps,
    next: Ps,
    active: bool,
    enabled: bool,
    reset: bool,
    waiting: Option<(u8, bool)>,
    finished: bool,
    pads: [Pad; PADS],
    volts: [f64; PADS],
    events: Vec<Stamped>,
    findings: Vec<Finding>,
    watched: u128,
    supply: f64,
    amps: f64,
    queue: VecDeque<Micro>,
    uart: Vec<UartRx>,
    uart_enabled: Vec<bool>,
    baud: Vec<u32>,
    received: Vec<u8>,
    shift: u8,
    bits: u8,
    abort_i2c: bool,
    i2c_failed: bool,
    /// Transmit and receive pad of the node on a CAN bus.
    can: Option<(u8, u8, can::Node)>,
    passing: Vec<BitWires>,
    rows: Vec<BitRow>,
}

pub fn time(text: &str) -> Result<Ps, String> {
    let end = text
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(text.len());
    let number: f64 = text[..end].parse().map_err(|_| format!("bad time {text:?}"))?;
    let scale = match &text[end..] {
        "ps" => 1.0,
        "ns" => 1e3,
        "us" => 1e6,
        "ms" => 1e9,
        "s" => 1e12,
        _ => return Err(format!("bad time {text:?}")),
    };
    if !number.is_finite() || number < 0.0 || number * scale > NEVER as f64 {
        return Err(format!("bad time {text:?}"));
    }
    Ok((number * scale) as Ps)
}

fn rate(text: &str) -> Result<Ps, String> {
    let hertz = crate::parts::value(text)
        .map(|value| value.0)
        .ok_or_else(|| format!("bad frequency {text:?}"))?;
    if !hertz.is_finite() || hertz <= 0.0 || hertz > SEC as f64 {
        return Err(format!("bad frequency {text:?}"));
    }
    Ok((SEC as f64 / hertz) as Ps)
}

fn hex(text: &str) -> Result<u8, String> {
    u8::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|_| format!("bad byte {text:?}"))
}

fn bytes(words: &[&str]) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for word in words {
        if let Some((byte, count)) = word.split_once('*') {
            bytes.extend(vec![
                hex(byte)?;
                count.parse().map_err(|_| format!("bad repeat {word:?}"))?
            ]);
        } else {
            bytes.push(hex(word)?);
        }
    }
    Ok(bytes)
}

fn pin(word: Option<&&str>) -> Result<u8, String> {
    word.ok_or_else(|| "a pad number is missing".to_string())?
        .parse::<u8>()
        .map_err(|_| "a pad number must be from 0 to 127".to_string())
        .and_then(|pin| {
            if (pin as usize) < PADS {
                Ok(pin)
            } else {
                Err("pad is above 127".into())
            }
        })
}

fn parse(script: &str) -> Result<Vec<(Op, String)>, String> {
    let mut ops = Vec::new();
    for line in script
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let words: Vec<_> = line.split_whitespace().collect();
        let bad = || format!("cannot read {line:?}");
        let op = match words[0] {
            "out" => {
                let high = match words.get(2) {
                    Some(&"1") => true,
                    Some(&"0") => false,
                    _ => return Err(bad()),
                };
                Op::Pad(pin(words.get(1))?, PadKind::Drive(Some(high)))
            }
            "od" => {
                let low = match words.get(2) {
                    Some(&"1") => false,
                    Some(&"0") => true,
                    _ => return Err(bad()),
                };
                Op::Pad(pin(words.get(1))?, PadKind::Drive(low.then_some(false)))
            }
            "in" => Op::Pad(
                pin(words.get(1))?,
                PadKind::Input(match words.get(2) {
                    Some(&"up") => Some(true),
                    Some(&"down") => Some(false),
                    None | Some(&"analog") => None,
                    _ => return Err(bad()),
                }),
            ),
            "wait" => Op::Wait(time(words.get(1).ok_or_else(bad)?)?),
            "until" => {
                let high = match words.get(2) {
                    Some(&"1") => true,
                    Some(&"0") => false,
                    _ => return Err(bad()),
                };
                Op::Until(pin(words.get(1))?, high)
            }
            "read" => Op::Read(pin(words.get(1))?),
            "adc" => Op::Adc(pin(words.get(1))?),
            "uarton" => {
                let hertz = crate::parts::value(words.get(2).ok_or_else(bad)?)
                    .map(|value| value.0)
                    .ok_or_else(bad)?;
                if hertz <= 0.0 || hertz > u32::MAX as f64 {
                    return Err(bad());
                }
                Op::UartOn(pin(words.get(1))?, hertz as u32)
            }
            "uart" => {
                let text = line.splitn(4, ' ').nth(3).unwrap_or("").replace("\\n", "\n");
                Op::Uart(
                    pin(words.get(1))?,
                    rate(words.get(2).ok_or_else(bad)?)?,
                    text.into_bytes(),
                )
            }
            "uarthex" => Op::Uart(
                pin(words.get(1))?,
                rate(words.get(2).ok_or_else(bad)?)?,
                bytes(words.get(3..).unwrap_or_default())?,
            ),
            "i2c" => {
                let mut write = Vec::new();
                let mut read = 0;
                let mut index = 5;
                while index < words.len() {
                    match words[index] {
                        "w" => {}
                        "r" => {
                            index += 1;
                            read = words.get(index).and_then(|word| word.parse().ok()).ok_or_else(bad)?;
                        }
                        _ => write.extend(bytes(&words[index..index + 1])?),
                    }
                    index += 1;
                }
                Op::I2c {
                    scl: pin(words.get(1))?,
                    sda: pin(words.get(2))?,
                    bit: rate(words.get(3).ok_or_else(bad)?)?,
                    address: hex(words.get(4).ok_or_else(bad)?)?,
                    write,
                    read,
                }
            }
            "spi" => {
                let mode = words.get(4).and_then(|word| word.parse::<u8>().ok()).ok_or_else(bad)?;
                if mode > 3 {
                    return Err(bad());
                }
                Op::Spi {
                    sck: pin(words.get(1))?,
                    mosi: pin(words.get(2))?,
                    miso: pin(words.get(3))?,
                    mode,
                    bit: rate(words.get(5).ok_or_else(bad)?)?,
                    bytes: bytes(words.get(6..).unwrap_or_default())?,
                }
            }
            "spiout" => {
                let mode = words.get(3).and_then(|word| word.parse::<u8>().ok()).ok_or_else(bad)?;
                if mode > 3 {
                    return Err(bad());
                }
                Op::SpiOut {
                    sck: pin(words.get(1))?,
                    mosi: pin(words.get(2))?,
                    mode,
                    bit: rate(words.get(4).ok_or_else(bad)?)?,
                    bytes: bytes(words.get(5..).unwrap_or_default())?,
                }
            }
            "canon" => Op::CanOn(
                pin(words.get(1))?,
                pin(words.get(2))?,
                rate(words.get(3).ok_or_else(bad)?)?,
            ),
            "can" => {
                let id = u32::from_str_radix(words.get(1).ok_or_else(bad)?, 16).map_err(|_| bad())?;
                Op::Can(can::Frame::new(id, &bytes(&words[2..])?).ok_or_else(bad)?)
            }
            "say" => Op::Say,
            "amps" => Op::Amps(words.get(1).ok_or_else(bad)?.parse().map_err(|_| bad())?),
            "loopstart" => Op::Mark,
            "loop" => Op::Loop,
            _ => return Err(bad()),
        };
        ops.push((op, line.into()));
    }
    if ops.iter().any(|(op, _)| *op == Op::Mark) && !ops.iter().any(|(op, _)| *op == Op::Loop) {
        ops.push((Op::Loop, "loop".into()));
    }
    Ok(ops)
}

impl Scripted {
    pub fn new(script: &str) -> Result<Self, String> {
        Ok(Self {
            ops: parse(script)?,
            at: 0,
            now: 0,
            next: NEVER,
            active: false,
            enabled: true,
            reset: false,
            waiting: None,
            finished: false,
            pads: [Pad::default(); PADS],
            volts: [0.0; PADS],
            events: Vec::new(),
            findings: Vec::new(),
            watched: 0,
            supply: 0.0,
            amps: 0.02,
            queue: VecDeque::new(),
            uart: (0..PADS).map(|_| UartRx::at(115_200)).collect(),
            uart_enabled: vec![false; PADS],
            baud: vec![115_200; PADS],
            received: Vec::new(),
            shift: 0,
            bits: 0,
            abort_i2c: false,
            i2c_failed: false,
            can: None,
            passing: Vec::new(),
            rows: Vec::new(),
        })
    }

    fn level(&self, pin: u8) -> bool {
        self.volts[pin as usize] >= (self.supply * 0.5).max(0.5)
    }

    fn pad_source(&self, high: bool, ohms: f64) -> Source {
        Source {
            volts: if high { self.supply } else { 0.0 },
            ohms,
        }
    }

    fn log(&mut self, message: String) {
        self.findings
            .push(Finding::new(self.now, Severity::Note, "console", message));
    }

    fn pad_event(&mut self, pin: u8, kind: PadKind) -> Option<RunStop> {
        let pad = match kind {
            PadKind::Drive(level) => Pad {
                drive: level.map(|high| self.pad_source(high, OUTPUT_OHMS)),
                pull: None,
            },
            PadKind::Input(pull) => Pad {
                drive: None,
                pull: pull.map(|high| self.pad_source(high, PULL_OHMS)),
            },
        };
        self.pads[pin as usize] = pad;
        self.events.push(Stamped {
            t: self.now,
            event: Event::Pad { pin, pad },
        });
        self.next = self.next.saturating_add(10_000);
        (self.watched & (1u128 << pin) != 0).then_some(RunStop::Pad(pin))
    }

    fn queue_i2c_start(queue: &mut VecDeque<Micro>, scl: u8, sda: u8, bit: Ps) {
        for pin in [scl, sda] {
            queue.push_back(Micro::Pad(pin, PadKind::Drive(None)));
        }
        queue.push_back(Micro::Delay(bit / 2));
        queue.push_back(Micro::Pad(sda, PadKind::Drive(Some(false))));
        queue.push_back(Micro::Delay(bit / 2));
        queue.push_back(Micro::Pad(scl, PadKind::Drive(Some(false))));
    }

    fn queue_i2c_clock(queue: &mut VecDeque<Micro>, scl: u8, bit: Ps) {
        queue.push_back(Micro::Delay(bit / 4));
        queue.push_back(Micro::Pad(scl, PadKind::Drive(None)));
        queue.push_back(Micro::Delay(bit / 2));
        queue.push_back(Micro::Pad(scl, PadKind::Drive(Some(false))));
        queue.push_back(Micro::Delay(bit / 4));
    }

    fn queue_i2c_write(queue: &mut VecDeque<Micro>, scl: u8, sda: u8, bit: Ps, byte: u8) {
        for bit_index in (0..8).rev() {
            let high = byte >> bit_index & 1 != 0;
            queue.push_back(Micro::Pad(sda, PadKind::Drive((!high).then_some(false))));
            Self::queue_i2c_clock(queue, scl, bit);
        }
        queue.push_back(Micro::Pad(sda, PadKind::Drive(None)));
        queue.push_back(Micro::Delay(bit / 4));
        queue.push_back(Micro::Pad(scl, PadKind::Drive(None)));
        queue.push_back(Micro::Delay(bit / 2));
        queue.push_back(Micro::Ack(sda));
        queue.push_back(Micro::Pad(scl, PadKind::Drive(Some(false))));
        queue.push_back(Micro::Delay(bit / 4));
    }

    fn queue_i2c_read(queue: &mut VecDeque<Micro>, scl: u8, sda: u8, bit: Ps, ack: bool) {
        queue.push_back(Micro::Pad(sda, PadKind::Drive(None)));
        for index in 0..8 {
            queue.push_back(Micro::Delay(bit / 4));
            queue.push_back(Micro::Pad(scl, PadKind::Drive(None)));
            queue.push_back(Micro::Delay(bit / 2));
            if index == 0 {
                queue.push_back(Micro::Stretch(scl));
            }
            queue.push_back(Micro::ReadBit(sda, index == 7));
            queue.push_back(Micro::Pad(scl, PadKind::Drive(Some(false))));
            queue.push_back(Micro::Delay(bit / 4));
        }
        queue.push_back(Micro::Pad(sda, PadKind::Drive(ack.then_some(false))));
        Self::queue_i2c_clock(queue, scl, bit);
        queue.push_back(Micro::Pad(sda, PadKind::Drive(None)));
    }

    fn queue_i2c(&mut self, scl: u8, sda: u8, bit: Ps, address: u8, write: Vec<u8>, read: usize) {
        self.abort_i2c = false;
        self.i2c_failed = false;
        self.received.clear();
        self.shift = 0;
        self.bits = 0;
        let queue = &mut self.queue;
        queue.push_back(Micro::BusCheck(scl, sda));
        Self::queue_i2c_start(queue, scl, sda, bit);
        if !write.is_empty() || read == 0 {
            Self::queue_i2c_write(queue, scl, sda, bit, address << 1);
            for byte in write {
                Self::queue_i2c_write(queue, scl, sda, bit, byte);
            }
        }
        if read > 0 {
            Self::queue_i2c_start(queue, scl, sda, bit);
            Self::queue_i2c_write(queue, scl, sda, bit, address << 1 | 1);
            for index in 0..read {
                Self::queue_i2c_read(queue, scl, sda, bit, index + 1 < read);
            }
        }
        queue.push_back(Micro::StopI2c(scl, sda, bit));
        queue.push_back(Micro::FinishI2c);
    }

    fn queue_spi(&mut self, sck: u8, mosi: u8, miso: u8, mode: u8, bit: Ps, bytes: Vec<u8>) {
        self.received.clear();
        self.shift = 0;
        self.bits = 0;
        self.pad_event(sck, PadKind::Drive(Some(mode & 2 != 0)));
        self.pad_event(mosi, PadKind::Drive(Some(false)));
        self.pad_event(miso, PadKind::Input(None));
        self.uart_enabled[miso as usize] = false;
        let cpol = mode & 2 != 0;
        let cpha = mode & 1 != 0;
        for byte in bytes {
            for index in (0..8).rev() {
                let high = byte >> index & 1 != 0;
                if !cpha {
                    self.queue.push_back(Micro::Pad(mosi, PadKind::Drive(Some(high))));
                    self.queue.push_back(Micro::Delay(bit / 2));
                } else {
                    self.queue.push_back(Micro::Pad(sck, PadKind::Drive(Some(!cpol))));
                    self.queue.push_back(Micro::Pad(mosi, PadKind::Drive(Some(high))));
                    self.queue.push_back(Micro::Delay(bit / 2));
                }
                self.queue.push_back(Micro::ReadBit(miso, index == 0));
                self.queue
                    .push_back(Micro::Pad(sck, PadKind::Drive(Some(cpha == cpol))));
                self.queue.push_back(Micro::Delay(bit / 2));
                self.queue.push_back(Micro::Pad(sck, PadKind::Drive(Some(cpol))));
            }
        }
        self.queue.push_back(Micro::FinishSpi);
    }

    /// Mode, clock period and bytes of a master that only sends. A row takes the time of the
    /// edges it stands for, the 10 ns after each included.
    fn queue_spi_out(&mut self, sck: u8, mosi: u8, mode: u8, bit: Ps, bytes: Vec<u8>) {
        let (cpol, cpha) = (mode & 2 != 0, mode & 1 != 0);
        self.pad_event(sck, PadKind::Drive(Some(cpol)));
        self.pad_event(mosi, PadKind::Drive(Some(false)));
        let wires = BitWires {
            clock: sck,
            data: mosi,
            rising: cpol == cpha,
        };
        let row = self.passing.contains(&wires);
        // Pad changes in a bit, and the time from its start to the edge that samples.
        let (changes, sample) = match cpha {
            false => (3, bit / 2 + 10_000),
            true => (4, bit / 2 + 20_000),
        };
        let period = 2 * (bit / 2) + changes * 10_000;
        for &byte in &bytes {
            if row {
                self.queue.push_back(Micro::Delay(7 * period + sample));
                self.queue.push_back(Micro::Row(wires, byte));
                self.queue.push_back(Micro::Delay(period - sample));
                continue;
            }
            for index in (0..8).rev() {
                let high = byte >> index & 1 != 0;
                if cpha {
                    self.queue.push_back(Micro::Pad(sck, PadKind::Drive(Some(!cpol))));
                }
                self.queue.push_back(Micro::Pad(mosi, PadKind::Drive(Some(high))));
                self.queue.push_back(Micro::Delay(bit / 2));
                self.queue
                    .push_back(Micro::Pad(sck, PadKind::Drive(Some(cpha == cpol))));
                self.queue.push_back(Micro::Delay(bit / 2));
                self.queue.push_back(Micro::Pad(sck, PadKind::Drive(Some(cpol))));
            }
        }
        if let Some(last) = bytes.last().filter(|_| row) {
            self.queue.push_back(Micro::Last(mosi, last & 1 != 0));
        }
    }

    fn poll_uart(&mut self) {
        for pin in 0..PADS {
            if self.uart[pin].due().is_none_or(|due| due > self.now) {
                continue;
            }
            self.uart[pin].poll(self.now);
            let bytes = std::mem::take(&mut self.uart[pin].bytes);
            for byte in bytes {
                self.log(format!("rx{pin} [{byte:02x}]\n"));
            }
            if self.uart[pin].errors > 0 {
                self.uart[pin].errors = 0;
                self.findings.push(Finding::new(
                    self.now,
                    Severity::Warning,
                    "uart-baud",
                    format!(
                        "pin {pin}: invalid UART stop bit; check the configured {} baud",
                        self.baud[pin]
                    ),
                ));
            }
        }
    }

    fn step_micro(&mut self, micro: Micro) -> Option<RunStop> {
        if self.abort_i2c && !matches!(micro, Micro::StopI2c(..) | Micro::FinishI2c) {
            return None;
        }
        match micro {
            Micro::Pad(pin, kind) => return self.pad_event(pin, kind),
            Micro::Last(pin, high) => {
                let next = self.next;
                let stop = self.pad_event(pin, PadKind::Drive(Some(high)));
                self.next = next;
                return stop;
            }
            Micro::Row(wires, byte) => {
                self.rows.push(BitRow {
                    t: self.now,
                    wires,
                    bits: byte.into(),
                    count: 8,
                });
                return (self.watched & (1u128 << wires.clock) != 0).then_some(RunStop::Pad(wires.clock));
            }
            Micro::Delay(delay) => self.next = self.next.saturating_add(delay),
            Micro::BusCheck(scl, sda) => {
                if !self.level(scl) || !self.level(sda) {
                    self.abort_i2c = true;
                    self.i2c_failed = true;
                }
            }
            Micro::Ack(pin) => {
                if self.level(pin) {
                    self.abort_i2c = true;
                    self.i2c_failed = true;
                }
                self.next = self.next.saturating_add(10_000);
            }
            Micro::ReadBit(pin, last) => {
                self.shift = self.shift << 1 | self.level(pin) as u8;
                self.bits += 1;
                if last {
                    self.received.push(self.shift);
                    self.shift = 0;
                    self.bits = 0;
                }
                self.next = self.next.saturating_add(10_000);
            }
            Micro::Stretch(scl) => {
                if !self.level(scl) {
                    // Go on when SCL is high, and give the clock its time then.
                    self.waiting = Some((scl, true));
                    self.queue.push_front(Micro::Delay(US));
                }
            }
            Micro::StopI2c(scl, sda, bit) => {
                self.abort_i2c = false;
                for micro in [
                    Micro::Pad(sda, PadKind::Drive(Some(false))),
                    Micro::Delay(bit / 4),
                    Micro::Pad(scl, PadKind::Drive(None)),
                    Micro::Delay(bit / 2),
                    Micro::Pad(sda, PadKind::Drive(None)),
                    Micro::Delay(bit / 4),
                ]
                .into_iter()
                .rev()
                {
                    self.queue.push_front(micro);
                }
            }
            Micro::FinishI2c => {
                if self.i2c_failed {
                    self.log("i2c failed\n".into());
                } else {
                    let data = self
                        .received
                        .iter()
                        .map(|byte| format!(" {byte:02x}"))
                        .collect::<String>();
                    self.log(format!("i2c ok{data}\n"));
                }
            }
            Micro::FinishSpi => {
                let data = self
                    .received
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.log(format!("spi ok {data}\n"));
            }
        }
        None
    }

    fn step(&mut self) -> Option<RunStop> {
        let (op, line) = self.ops.get(self.at)?.clone();
        self.at += 1;
        match op {
            Op::Pad(pin, kind) => {
                if matches!(kind, PadKind::Input(_)) {
                    self.uart_enabled[pin as usize] = true;
                }
                return self.pad_event(pin, kind);
            }
            Op::Wait(delay) => self.next = self.next.saturating_add(delay),
            Op::Until(pin, level) => {
                if self.level(pin) != level {
                    self.waiting = Some((pin, level));
                }
            }
            Op::Read(pin) => self.log(format!("{pin}={}\n", self.level(pin) as u8)),
            Op::Adc(pin) => self.log(format!("adc{pin}={:.3}\n", self.volts[pin as usize])),
            Op::UartOn(pin, baud) => {
                self.uart_enabled[pin as usize] = true;
                self.uart[pin as usize] = UartRx::at(baud);
                self.baud[pin as usize] = baud;
            }
            Op::Uart(pin, bit, bytes) => {
                self.pad_event(pin, PadKind::Drive(Some(true)));
                self.queue.push_back(Micro::Delay(bit));
                for byte in bytes {
                    self.queue.push_back(Micro::Pad(pin, PadKind::Drive(Some(false))));
                    self.queue.push_back(Micro::Delay(bit));
                    for index in 0..8 {
                        self.queue
                            .push_back(Micro::Pad(pin, PadKind::Drive(Some(byte >> index & 1 != 0))));
                        self.queue.push_back(Micro::Delay(bit));
                    }
                    self.queue.push_back(Micro::Pad(pin, PadKind::Drive(Some(true))));
                    self.queue.push_back(Micro::Delay(bit));
                }
            }
            Op::I2c {
                scl,
                sda,
                bit,
                address,
                write,
                read,
            } => {
                self.queue_i2c(scl, sda, bit, address, write, read);
            }
            Op::Spi {
                sck,
                mosi,
                miso,
                mode,
                bit,
                bytes,
            } => {
                self.queue_spi(sck, mosi, miso, mode, bit, bytes);
            }
            Op::SpiOut {
                sck,
                mosi,
                mode,
                bit,
                bytes,
            } => {
                self.queue_spi_out(sck, mosi, mode, bit, bytes);
            }
            Op::CanOn(tx, rx, bit) => {
                self.can = Some((tx, rx, can::Node::new(bit)));
                self.pad_event(rx, PadKind::Input(None));
                return self.pad_event(tx, PadKind::Drive(Some(true)));
            }
            Op::Can(frame) => {
                if let Some((_, _, node)) = &mut self.can {
                    node.send(self.now, frame);
                } else {
                    self.log("can: canon comes first\n".into());
                }
            }
            Op::Say => self.log(format!("{}\n", line.split_once(' ').map_or("", |(_, text)| text))),
            Op::Amps(amps) => self.amps = amps,
            Op::Mark => {}
            Op::Loop => {
                self.at = self.ops.iter().position(|(op, _)| *op == Op::Mark).unwrap_or(0);
                self.next = self.next.saturating_add(US);
            }
        }
        None
    }

    /// Lets the CAN node read or send its next bit.
    fn poll_can(&mut self) -> Option<RunStop> {
        let (tx, _, node) = self.can.as_mut()?;
        let was = node.output();
        node.poll(self.now);
        let (tx, level) = (*tx, node.output());
        for event in node.take_events() {
            self.log(match event {
                can::Event::Received(frame) => format!("can rx {:x} {:02x?}\n", frame.id, frame.bytes()),
                can::Event::Sent => "can sent\n".into(),
                can::Event::LostArbitration => "can lost\n".into(),
                can::Event::Failed { error, transmitting } => {
                    format!("can error {error:?} {}\n", if transmitting { "tx" } else { "rx" })
                }
            });
        }
        if level == was {
            return None;
        }
        self.can_level(tx, level)
    }

    fn can_level(&mut self, tx: u8, level: bool) -> Option<RunStop> {
        // The script does not wait for the bus.
        let next = self.next;
        let stop = self.pad_event(tx, PadKind::Drive(Some(level)));
        self.next = next;
        stop
    }

    fn can_due(&self) -> Ps {
        self.can.as_ref().map_or(NEVER, |(_, _, node)| node.due())
    }

    fn update_power(&mut self, t: Ps) {
        let should_run = self.enabled && !self.reset && self.supply >= 2.7;
        self.now = self.now.max(t);
        if should_run == self.active {
            return;
        }
        self.active = should_run;
        self.at = 0;
        self.waiting = None;
        self.finished = false;
        self.queue.clear();
        self.received.clear();
        self.can = None;
        self.abort_i2c = false;
        self.i2c_failed = false;
        for pin in 0..PADS {
            self.uart[pin] = UartRx::at(self.baud[pin]);
        }
        if should_run {
            self.next = self.now + MS;
        } else {
            self.next = NEVER;
            for pin in 0..PADS {
                if self.pads[pin] != Pad::default() {
                    self.pads[pin] = Pad::default();
                    self.events.push(Stamped {
                        t: self.now,
                        event: Event::Pad {
                            pin: pin as u8,
                            pad: Pad::default(),
                        },
                    });
                }
            }
        }
    }
}

impl Chip for Scripted {
    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.passing = wires.to_vec();
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.rows)
    }

    fn run(&mut self, until: Ps) -> Run {
        if !self.active {
            self.now = self.now.max(until);
            return Run {
                at: self.now,
                stop: RunStop::Waiting,
            };
        }
        loop {
            let serial = self.uart.iter().filter_map(UartRx::due).min().unwrap_or(NEVER);
            let operation = if self.waiting.is_none() && !self.finished {
                self.next
            } else {
                NEVER
            };
            let bus = self.can_due();
            let at = serial.min(operation).min(bus);
            if at > until {
                break;
            }
            self.now = self.now.max(at);
            if serial == at {
                self.poll_uart();
            }
            if bus == at
                && let Some(stop) = self.poll_can()
            {
                return Run { at: self.now, stop };
            }
            if operation == at {
                let stop = if let Some(micro) = self.queue.pop_front() {
                    self.step_micro(micro)
                } else if self.at >= self.ops.len() {
                    self.finished = true;
                    None
                } else {
                    self.step()
                };
                if let Some(stop) = stop {
                    return Run { at: self.now, stop };
                }
            }
        }
        self.now = until;
        Run {
            at: until,
            stop: if (self.waiting.is_some() || self.finished) && self.can_due() == NEVER {
                RunStop::Waiting
            } else {
                RunStop::Until
            },
        }
    }

    fn wake(&self) -> Ps {
        if !self.active {
            return NEVER;
        }
        let operation = if self.waiting.is_none() && !self.finished {
            self.next
        } else {
            NEVER
        };
        self.uart
            .iter()
            .filter_map(UartRx::due)
            .min()
            .unwrap_or(NEVER)
            .min(operation)
            .min(self.can_due())
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.watched = pins;
        true
    }

    fn pad(&self, pin: u8) -> Pad {
        self.pads.get(pin as usize).copied().unwrap_or_default()
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        let old = self.level(pin);
        let Some(slot) = self.volts.get_mut(pin as usize) else {
            return;
        };
        *slot = volts;
        let high = self.level(pin);
        if self.uart_enabled[pin as usize] && self.pads[pin as usize].drive.is_none() && old != high {
            self.uart[pin as usize].edge(t, high);
        }
        let driven = self.can.as_ref().map(|(_, _, node)| node.output());
        if let Some((tx, rx, node)) = &mut self.can
            && *rx == pin
            && old != high
        {
            node.edge(t, high);
            // The start bit of another node pulls this one in when it wants to send, too.
            let (tx, level) = (*tx, node.output());
            if driven != Some(level) {
                self.now = self.now.max(t);
                self.can_level(tx, level);
            }
        }
        if self.waiting == Some((pin, high)) {
            self.waiting = None;
            self.next = self.now.max(t);
        }
    }

    fn pad_count(&self) -> usize {
        PADS
    }

    fn pad_name(&self, _pin: u8) -> Option<&'static str> {
        None
    }

    fn pad_by_name(&self, name: &str) -> Option<u8> {
        let upper = name.to_ascii_uppercase();
        let number = upper
            .strip_prefix("GPIO")
            .or_else(|| upper.strip_prefix("IO"))
            .unwrap_or(&upper);
        number.parse::<u8>().ok().filter(|pin| (*pin as usize) < PADS)
    }

    fn supply(&self, index: u8) -> Option<Supply> {
        (index == 0).then_some(Supply { min: 3.0, max: 3.6 })
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        if index == 0 {
            self.supply = volts;
            self.update_power(t);
        }
    }

    fn current(&mut self, _index: u8) -> f64 {
        if self.active { self.amps } else { 0.0 }
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.enabled = on;
        self.update_power(t);
    }

    fn reset(&mut self, t: Ps, asserted: bool) {
        self.reset = asserted;
        self.update_power(t);
    }

    fn load(&mut self, _image: &Image) -> Result<(), String> {
        Err("a scripted chip takes no firmware".into())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.events)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.findings)
    }
}
