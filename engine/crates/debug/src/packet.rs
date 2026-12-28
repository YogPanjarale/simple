//! Packets of GDB's remote protocol: `$text#checksum`, each answered with `+`.
//! GDB manual, appendix E, "Remote Protocol".

use std::io::{ErrorKind, Read, Result, Write};
use std::net::TcpStream;

/// GDB sends this byte without a packet around it to stop a running program.
const INTERRUPT: u8 = 3;
const ESCAPE: u8 = b'}';

pub struct Connection {
    stream: TcpStream,
    /// Bytes that have come and are not used yet.
    input: Vec<u8>,
    pub acknowledges: bool,
}

impl Connection {
    pub fn new(stream: TcpStream) -> Result<Connection> {
        stream.set_nodelay(true)?;
        Ok(Connection {
            stream,
            input: Vec::new(),
            acknowledges: true,
        })
    }

    /// Waits for a packet; `None` once GDB has gone.
    pub fn receive(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            if let Some((packet, length)) = self.first_packet() {
                self.input.drain(..length);
                if self.acknowledges {
                    self.stream.write_all(if packet.is_some() { b"+" } else { b"-" })?;
                }
                if packet.is_some() {
                    return Ok(packet);
                }
            } else if !self.read_more()? {
                return Ok(None);
            }
        }
    }

    /// The first complete packet, `None` in its place if its checksum is wrong, and where it ends.
    fn first_packet(&self) -> Option<(Option<Vec<u8>>, usize)> {
        let start = self.input.iter().position(|&byte| byte == b'$')? + 1;
        let end = start + self.input[start..].iter().position(|&byte| byte == b'#')?;
        let sum = self.input.get(end + 1..end + 3)?;
        let sum = std::str::from_utf8(sum)
            .ok()
            .and_then(|sum| u8::from_str_radix(sum, 16).ok());
        let text = &self.input[start..end];
        let good = sum == Some(checksum(text));
        Some((good.then(|| unescaped(text)), end + 3))
    }

    fn read_more(&mut self) -> Result<bool> {
        let mut bytes = [0; 4096];
        let count = match self.stream.read(&mut bytes) {
            Err(error) if error.kind() == ErrorKind::ConnectionReset => 0,
            other => other?,
        };
        self.input.extend_from_slice(&bytes[..count]);
        Ok(count != 0)
    }

    /// Whether GDB wants the running program to stop, or has gone. Does not wait.
    pub fn interrupted(&mut self) -> Result<bool> {
        self.stream.set_nonblocking(true)?;
        let more = self.read_more();
        self.stream.set_nonblocking(false)?;
        match more {
            Ok(false) => return Ok(true),
            Err(error) if error.kind() != ErrorKind::WouldBlock => return Err(error),
            _ => {}
        }
        let place = self.input.iter().position(|&byte| byte == INTERRUPT);
        if let Some(place) = place {
            self.input.remove(place);
        }
        Ok(place.is_some())
    }

    pub fn send(&mut self, text: &[u8]) -> Result<()> {
        let mut packet = vec![b'$'];
        for &byte in text {
            if matches!(byte, b'$' | b'#' | b'*' | ESCAPE) {
                packet.extend([ESCAPE, byte ^ 0x20]);
            } else {
                packet.push(byte);
            }
        }
        let sum = checksum(&packet[1..]);
        packet.extend(format!("#{sum:02x}").bytes());
        self.stream.write_all(&packet)
    }
}

fn checksum(text: &[u8]) -> u8 {
    text.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

fn unescaped(text: &[u8]) -> Vec<u8> {
    let mut bytes = text.iter();
    let mut plain = Vec::with_capacity(text.len());
    while let Some(&byte) = bytes.next() {
        match byte {
            ESCAPE => plain.extend(bytes.next().map(|byte| byte ^ 0x20)),
            _ => plain.push(byte),
        }
    }
    plain
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn from_hex(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let pairs = text.chunks(2).map(|pair| match pair {
        [high, low] => Some(digit(*high)? << 4 | digit(*low)?),
        _ => None,
    });
    pairs.collect()
}
