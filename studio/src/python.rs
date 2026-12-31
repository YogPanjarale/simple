//! Python files for a chip that runs MicroPython: written to it over its USB serial port, as
//! the tools for a real board do, and then started by a soft reset.
//!
//! The raw prompt is described in MicroPython's own documentation, "The MicroPython
//! Interactive Interpreter Mode": Ctrl-A enters it, Ctrl-D runs what was sent and is answered
//! with "OK", the output, a 4, the error and another 4. Ctrl-B leaves it.

use board::Session;
use serde_json::{json, Value};

/// How often the answer of the chip is looked at, in picoseconds of the board, as all times here.
const LOOK: u64 = 2_000_000_000;
/// MicroPython that says nothing for so long has another program in its place, or none at all.
const PATIENCE: u64 = 20_000_000_000_000;
/// How often the chip is asked for a prompt. Its greeting is lost: it comes before the port is open.
const KNOCK: u64 = 200_000_000_000;
/// Bytes of a file in one command. The chip keeps a command in its memory while it runs it.
const PIECE: usize = 256;
const PROMPT: &str = ">>> ";
const GREETING: &str = "MicroPython v";
const MARK: &[u8] = b"MicroPython";

#[derive(PartialEq)]
enum Wait {
    /// For the prompt after the start.
    Prompt,
    /// For the raw prompt.
    Raw,
    /// For the answer to a command.
    Answer,
    /// For the soft reset that starts the program.
    Reset,
    Nothing,
}

pub struct Python {
    part: String,
    commands: std::vec::IntoIter<String>,
    wait: Wait,
    heard: String,
    /// The next line of the console to read.
    at: usize,
    since: u64,
    knocked: u64,
    /// Between these times the port carries the files, not what the program says.
    from: Option<u64>,
    to: Option<u64>,
}

pub fn is_micropython(program: &[u8]) -> bool {
    // A UF2 file has 256 bytes of the program in each block of 512; the word may lie across two.
    if program.starts_with(b"UF2\n") {
        let joined: Vec<u8> = program
            .as_chunks::<512>()
            .0
            .iter()
            .flat_map(|block| {
                let size =
                    u32::from_le_bytes([block[16], block[17], block[18], block[19]]) as usize;
                &block[32..32 + size.min(476)]
            })
            .copied()
            .collect();
        return contains(&joined);
    }
    contains(program)
}
fn contains(bytes: &[u8]) -> bool {
    bytes.windows(MARK.len()).any(|window| window == MARK)
}

/// The commands that write a file. Any byte may be in it.
fn write(name: &str, bytes: &[u8]) -> Vec<String> {
    let folders = name.match_indices('/').map(|(at, _)| {
        let folder = quoted(&name.as_bytes()[..at]);
        format!("import os\ntry:\n os.mkdir({folder}.decode())\nexcept OSError:\n pass\n")
    });
    let mut commands: Vec<_> = folders.collect();
    commands.push(format!(
        "f=open({}.decode(),'wb')\n",
        quoted(name.as_bytes())
    ));
    commands.extend(
        bytes
            .chunks(PIECE)
            .map(|piece| format!("f.write({})\n", quoted(piece))),
    );
    commands.push("f.close()\n".into());
    commands
}
fn quoted(bytes: &[u8]) -> String {
    let letters = bytes.iter().map(|byte| match byte {
        b'\\' | b'\'' => format!("\\{}", *byte as char),
        32..=126 => (*byte as char).to_string(),
        _ => format!("\\x{byte:02x}"),
    });
    format!("b'{}'", letters.collect::<String>())
}

/// What the last error in the text says, if it is the last thing in it.
fn why(text: &str) -> Option<String> {
    let trace = &text[text.rfind("Traceback (most recent call last):")?..];
    let mut lines = trace
        .lines()
        .skip(1)
        .skip_while(|line| line.starts_with(' '));
    let error = lines.next()?.trim();
    // Ctrl-C is a wish, not a mistake.
    if lines.any(|line| !line.trim().is_empty())
        || error.is_empty()
        || error.starts_with("KeyboardInterrupt")
    {
        return None;
    }
    let place = trace
        .lines()
        .filter_map(|line| line.trim().strip_prefix("File \""))
        .next_back();
    let place = place.and_then(|place| place.split_once("\", line "));
    let at = place.map(|(file, line)| (file, line.split(',').next().unwrap_or_default()));
    Some(match at {
        Some((file, line)) => {
            format!("the Python program stopped in line {line} of {file}: {error}")
        }
        None => format!("the Python program stopped: {error}"),
    })
}

impl Python {
    /// Whether this chip is the one with MicroPython.
    pub fn is_on(&self, part: &str) -> bool {
        self.part == part
    }

    pub fn new(part: String, files: &[(String, Vec<u8>)]) -> Self {
        let commands: Vec<_> = files
            .iter()
            .flat_map(|(name, bytes)| write(name, bytes))
            .collect();
        Self {
            part,
            commands: commands.into_iter(),
            wait: Wait::Prompt,
            heard: String::new(),
            at: 0,
            since: 0,
            knocked: 0,
            from: None,
            to: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.wait != Wait::Nothing
    }

    /// A finding if an error ended the program. After its end MicroPython greets and gives a
    /// prompt; an error that the program caught and printed itself is followed by no greeting.
    pub fn ended(&mut self, session: &Session) -> Option<Value> {
        if self.busy() {
            return None;
        }
        let news = &session.board.console[self.at.min(session.board.console.len())..];
        self.at += news.len();
        let mut found = None;
        for line in news.iter().filter(|line| line.part == self.part) {
            self.heard += &line.text;
            if let Some(greeting) = self.heard.find(GREETING) {
                if let Some(why) = why(&self.heard[..greeting]) {
                    let t = line.t as f64 * 1e-12;
                    found = Some(
                        json!({"t": t, "severity": "error", "code": "python", "message": why, "part": self.part, "net": null, "measured": null}),
                    );
                }
                self.heard.drain(..greeting + GREETING.len());
            }
            // An error is not longer than this.
            if self.heard.len() > 8192 {
                let cut = (self.heard.len() - 4096..).find(|at| self.heard.is_char_boundary(*at));
                self.heard.drain(..cut.unwrap_or(0));
            }
        }
        found
    }

    /// Whether a line of the serial port at `t` belongs to the writing of the files.
    pub fn hides(&self, part: &str, seconds: f64) -> bool {
        let t = (seconds * 1e12).round() as u64;
        part == self.part
            && self.from.is_some_and(|from| t >= from)
            && self.to.is_none_or(|to| t <= to)
    }

    /// Runs the board until then, or until the files are written. Small steps, to answer soon.
    pub fn run(&mut self, session: &mut Session, until: u64) -> Result<(), String> {
        while self.busy() && session.board.t < until {
            let next = until.min(session.board.t + LOOK);
            session.board.run(next)?;
            let news = &session.board.console[self.at.min(session.board.console.len())..];
            self.at += news.len();
            let mine = news.iter().filter(|line| line.part == self.part);
            let last = mine.clone().next_back().map(|line| line.t);
            self.heard.extend(mine.map(|line| line.text.as_str()));
            if last.is_some() {
                self.since = session.board.t;
            }
            self.answer(session, last)?;
            if self.wait == Wait::Prompt && session.board.t - self.knocked >= KNOCK {
                self.knocked = session.board.t;
                self.from.get_or_insert(session.board.t);
                // Ctrl-C stops a program that is on the chip already.
                session.board.send(&self.part, "\r\x03")?;
            }
            if self.busy() && session.board.t - self.since > PATIENCE {
                return Err(
                    "MicroPython did not take the Python files: it says nothing any more".into(),
                );
            }
        }
        Ok(())
    }

    fn answer(&mut self, session: &mut Session, last: Option<u64>) -> Result<(), String> {
        match self.wait {
            Wait::Prompt if self.heard.ends_with(PROMPT) => self.say(session, "\x01", Wait::Raw),
            Wait::Raw if self.heard.ends_with("\r\n>") => self.next(session),
            Wait::Answer if self.heard.ends_with("\x04>") => {
                let error = self.heard.split('\x04').nth(1).unwrap_or_default().trim();
                if !error.is_empty() {
                    return Err(format!(
                        "MicroPython did not take the Python files: {error}"
                    ));
                }
                self.next(session)
            }
            Wait::Reset if self.heard.contains("soft reboot\r\n") => {
                self.to = last;
                self.heard.clear();
                self.wait = Wait::Nothing;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn next(&mut self, session: &mut Session) -> Result<(), String> {
        match self.commands.next() {
            Some(command) => self.say(session, &format!("{command}\x04"), Wait::Answer),
            None => self.say(session, "\x02\x04", Wait::Reset),
        }
    }

    fn say(&mut self, session: &mut Session, text: &str, wait: Wait) -> Result<(), String> {
        self.heard.clear();
        self.wait = wait;
        session.board.send(&self.part, text)
    }
}
