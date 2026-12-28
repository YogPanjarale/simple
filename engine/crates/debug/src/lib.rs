//! A server for GDB's remote protocol: to GDB a simulated chip looks like a real one behind a
//! debug probe. Each core is a thread. While the program stands still, so does simulated time.

mod packet;

use packet::{from_hex, hex, Connection};
use silicon::chip::{Halt, RunStop};
use silicon::debug::Debug;
use silicon::time::{Ps, MS, US};
use std::io::Result;
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// How long the chip runs between two looks at the connection.
const SLICE: Ps = 5 * MS;
/// The longest packet, in bytes.
const LONGEST: usize = 0x4000;

// Signals, as GDB numbers them
const INTERRUPTED: u8 = 2;
const TRAP: u8 = 5;
const BAD_ACCESS: u8 = 11;

struct Server<'a> {
    chip: &'a mut dyn Debug,
    gdb: Connection,
    now: Ps,
    /// The core whose registers GDB looks at, and the one it steps.
    core: usize,
    stepped: usize,
    breakpoints: Vec<u32>,
    stopped_by: u8,
}

/// Lets GDB control the chip until it leaves. `now` is the chip's time; returns the new one.
pub fn serve(chip: &mut dyn Debug, now: Ps, stream: TcpStream) -> Result<Ps> {
    chip.attach(true);
    let mut server = Server {
        chip,
        gdb: Connection::new(stream)?,
        now,
        core: 0,
        stepped: 0,
        breakpoints: Vec::new(),
        stopped_by: TRAP,
    };
    let result = server.answer_all();
    server.chip.attach(false);
    result.map(|()| server.now)
}

/// Splits at the first of a character.
fn split(text: &str, at: char) -> (&str, &str) {
    text.split_once(at).unwrap_or((text, ""))
}

fn number(text: &str) -> Option<u32> {
    u32::from_str_radix(text, 16).ok()
}

/// `address,length`
fn range(text: &str) -> Option<(u32, usize)> {
    let (address, length) = text.split_once(',')?;
    Some((number(address)?, number(length)? as usize))
}

fn ok_or_error(ok: bool) -> String {
    if ok { "OK" } else { "E01" }.into()
}

impl Server<'_> {
    fn answer_all(&mut self) -> Result<()> {
        while let Some(packet) = self.gdb.receive()? {
            if matches!(packet[..], [b'k', ..]) {
                break;
            }
            // The only packet that is not text: X address,length:bytes
            if packet.first() == Some(&b'X') {
                let done = self.write_plain(&packet[1..]).unwrap_or(false);
                self.gdb.send(ok_or_error(done).as_bytes())?;
                continue;
            }
            let text = String::from_utf8_lossy(&packet).into_owned();
            let answer = match text.as_str() {
                "D" | "D;1" => {
                    self.gdb.send(b"OK")?;
                    break;
                }
                "QStartNoAckMode" => {
                    self.gdb.send(b"OK")?;
                    self.gdb.acknowledges = false;
                    continue;
                }
                _ if text.starts_with("vCont;") => self.resume(&text[6..])?,
                _ if text.starts_with(['c', 's']) => self.resume(&text[..1])?,
                // An empty answer: not known here.
                _ => self.answer(&text).unwrap_or_else(|| "E01".into()),
            };
            self.gdb.send(answer.as_bytes())?;
        }
        Ok(())
    }

    /// `None` if the packet makes no sense.
    fn answer(&mut self, packet: &str) -> Option<String> {
        let (name, rest) = packet.split_at(packet.chars().next().map_or(0, char::len_utf8));
        Some(match name {
            "?" => self.stop_reply(),
            "q" => return self.query(rest),
            "v" if rest == "Cont?" => "vCont;c;C;s;S".into(),
            "H" => {
                let core = self.thread(rest.get(1..)?)?;
                if rest.starts_with('g') {
                    self.core = core;
                } else {
                    self.stepped = core;
                }
                "OK".into()
            }
            "T" => ok_or_error(self.thread(rest).is_some()),
            "g" => self.numbers().into_iter().map(|number| self.register(number)).collect(),
            "G" => {
                let words = from_hex(rest.as_bytes())?;
                let mut all = true;
                for (number, word) in self.numbers().into_iter().zip(words.as_chunks::<4>().0) {
                    let value = u32::from_le_bytes(*word);
                    all &= self.chip.set_register(self.core, number, value);
                }
                ok_or_error(all)
            }
            "p" => self.register(*self.numbers().get(number(rest)? as usize)?),
            "P" => {
                let (index, value) = rest.split_once('=')?;
                let value = u32::from_le_bytes(from_hex(value.as_bytes())?.try_into().ok()?);
                let number = *self.numbers().get(number(index)? as usize)?;
                ok_or_error(self.chip.set_register(self.core, number, value))
            }
            "m" => {
                let (address, length) = range(rest)?;
                let mut bytes = vec![0; length.min(LONGEST / 2)];
                hex(self.chip.peek(self.core, address, &mut bytes).then_some(&bytes)?)
            }
            "M" => {
                let (place, bytes) = rest.split_once(':')?;
                let bytes = from_hex(bytes.as_bytes())?;
                ok_or_error(range(place)?.1 == bytes.len() && self.chip.poke(self.core, range(place)?.0, &bytes))
            }
            // Breakpoints in the program and in the probe are the same here: neither changes it.
            "Z" | "z" if rest.starts_with(['0', '1']) => {
                let address = number(split(rest.get(2..)?, ',').0)?;
                self.breakpoints.retain(|&known| known != address);
                if name == "Z" {
                    self.breakpoints.push(address);
                }
                self.chip.stop_at(&self.breakpoints);
                "OK".into()
            }
            _ => String::new(),
        })
    }

    fn query(&mut self, query: &str) -> Option<String> {
        let (name, rest) = query.split_at(query.find([':', ',']).unwrap_or(query.len()));
        let rest = rest.get(1..).unwrap_or("");
        Some(match name {
            "Supported" => {
                format!("PacketSize={LONGEST:x};QStartNoAckMode+;vContSupported+;qXfer:features:read+")
            }
            "Attached" => "1".into(),
            "C" => format!("QC{:x}", self.core + 1),
            "fThreadInfo" => {
                let threads: Vec<_> = (1..=self.chip.cores()).map(|thread| format!("{thread:x}")).collect();
                format!("m{}", threads.join(","))
            }
            "sThreadInfo" => "l".into(),
            "ThreadExtraInfo" => hex(format!("core {}", self.thread(rest)?).as_bytes()),
            "Xfer" => {
                let (from, length) = range(rest.strip_prefix("features:read:target.xml:")?)?;
                let description = self.description();
                let rest = description.get(from as usize..)?;
                let part = &rest[..rest.len().min(length).min(LONGEST / 2)];
                format!("{}{part}", if part.len() == rest.len() { 'l' } else { 'm' })
            }
            "Rcmd" => {
                let command = from_hex(rest.as_bytes())?;
                match String::from_utf8_lossy(&command).split(' ').next()? {
                    "reset" => {
                        self.chip.restart();
                        hex(b"The chip is reset and stands before its first instruction.\n")
                    }
                    "halt" => "OK".into(),
                    _ => hex(b"There is only: monitor reset\n"),
                }
            }
            _ => String::new(),
        })
    }

    /// Threads count from 1. 0 and -1 leave the choice to us.
    fn thread(&self, id: &str) -> Option<usize> {
        match id {
            "0" | "-1" => Some(self.core),
            _ => (number(id)? as usize)
                .checked_sub(1)
                .filter(|&core| core < self.chip.cores()),
        }
    }

    /// The registers in the order of `description`, by their number in the processor.
    fn numbers(&self) -> Vec<u8> {
        let features = self.chip.layout().features.iter();
        features
            .flat_map(|feature| feature.1)
            .map(|register| register.1)
            .collect()
    }

    fn register(&self, number: u8) -> String {
        match self.chip.register(self.core, number) {
            Some(value) => hex(&value.to_le_bytes()),
            None => "xxxxxxxx".into(),
        }
    }

    /// GDB manual, appendix G, "Target Descriptions".
    fn description(&self) -> String {
        let layout = self.chip.layout();
        let mut text = format!(
            "<?xml version=\"1.0\"?><!DOCTYPE target SYSTEM \"gdb-target.dtd\"><target><architecture>{}</architecture>",
            layout.architecture
        );
        for (feature, registers) in layout.features {
            text += &format!("<feature name=\"{feature}\">");
            for (name, _) in *registers {
                let kind = match *name {
                    "sp" | "msp" | "psp" => "data_ptr",
                    "pc" => "code_ptr",
                    _ => "int",
                };
                text += &format!("<reg name=\"{name}\" bitsize=\"32\" type=\"{kind}\"/>");
            }
            text += "</feature>";
        }
        text + "</target>"
    }

    fn write_plain(&mut self, packet: &[u8]) -> Option<bool> {
        let colon = packet.iter().position(|&byte| byte == b':')?;
        let (address, length) = range(std::str::from_utf8(&packet[..colon]).ok()?)?;
        let bytes = &packet[colon + 1..];
        Some(bytes.len() == length && self.chip.poke(self.core, address, bytes))
    }

    /// Runs or steps, as in `vCont`: actions with the thread each is meant for, the first that
    /// fits a thread counts.
    fn resume(&mut self, actions: &str) -> Result<String> {
        let step = actions.split(';').find(|action| action.starts_with(['s', 'S']));
        let stop = match step {
            Some(action) => {
                let core = match split(action, ':').1 {
                    "" => Some(self.stepped),
                    id => self.thread(id),
                };
                let Some(core) = core else {
                    return Ok("E01".into());
                };
                let run = self.chip.step(core);
                self.now = run.at;
                Some(run.stop)
            }
            None => self.go_on()?,
        };
        self.stopped_by = match stop {
            Some(RunStop::Halted { core, by }) => {
                self.core = core as usize;
                match by {
                    Halt::Breakpoint => TRAP,
                    Halt::Fault => BAD_ACCESS,
                }
            }
            _ => INTERRUPTED,
        };
        self.stepped = self.core;
        self.tell_findings()?;
        self.chip.drain_events();
        Ok(self.stop_reply())
    }

    /// Runs, at most as fast as the real chip, until something stops it; `None` if that was GDB.
    fn go_on(&mut self) -> Result<Option<RunStop>> {
        let (began, from) = (Instant::now(), self.now);
        loop {
            let run = self.chip.run(self.now + SLICE);
            self.now = run.at;
            if let RunStop::Halted { .. } = run.stop {
                return Ok(Some(run.stop));
            }
            self.tell_findings()?;
            self.chip.drain_events();
            if self.gdb.interrupted()? {
                return Ok(None);
            }
            let ahead = Duration::from_micros((self.now - from) / US).saturating_sub(began.elapsed());
            std::thread::sleep(ahead);
        }
    }

    /// Shows in GDB's console what the chip has to say about the program.
    fn tell_findings(&mut self) -> Result<()> {
        for finding in self.chip.drain_findings() {
            let ms = finding.t as f64 / MS as f64;
            let line = format!("[{ms:.3} ms] {}: {}\n", finding.code, finding.message);
            self.gdb.send(format!("O{}", hex(line.as_bytes())).as_bytes())?;
        }
        Ok(())
    }

    fn stop_reply(&self) -> String {
        format!("T{:02x}thread:{:x};", self.stopped_by, self.core + 1)
    }
}
