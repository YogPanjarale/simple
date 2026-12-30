//! SD card in SPI mode, block addressed (SDHC).
//! Sections and tables are those of the SD Physical Layer Simplified Specification.

use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed, fat};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::MS;
use std::collections::{BTreeMap, VecDeque};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "sd" => boxed(SdCard::new(spec)),
        _ => None,
    }
}

type Block = [u8; 512];

const IDLE_AMPS: f64 = 200e-6;
/// While it programs; the specification allows 100 mA.
const WRITE_AMPS: f64 = 50e-3;
const DETECT_CLOSED: f64 = 1.0;

/// Bits of the answer R1 (7.3.2.1).
const ILLEGAL_COMMAND: u8 = 0x04;
const CRC_ERROR: u8 = 0x08;
const PARAMETER_ERROR: u8 = 0x40;

struct Write {
    block: u32,
    /// Data and checksum, once the start token was there.
    data: Option<Vec<u8>>,
    many: bool,
}

struct SdCard {
    blocks: BTreeMap<u32, Box<Block>>,
    /// Number of blocks.
    size: u32,
    wire: Option<SpiWire>,
    supply_current: ElId,
    detect: Option<ElId>,
    inserted: bool,
    command: Vec<u8>,
    output: VecDeque<u8>,
    idle: bool,
    /// ACMD41 rounds until it is ready.
    rounds: u8,
    application: bool,
    check_crc: bool,
    write: Option<Write>,
    /// Next block of a read that goes on until CMD12.
    stream: Option<u32>,
    told_crc: bool,
}

impl SdCard {
    fn new(spec: &Spec) -> Self {
        Self {
            blocks: BTreeMap::new(),
            size: (spec.num("bytes", 4e9) / 512.0) as u32,
            wire: None,
            supply_current: 0,
            detect: None,
            inserted: spec.num("inserted", 1.0) != 0.0,
            command: Vec::new(),
            output: VecDeque::new(),
            idle: true,
            rounds: 2,
            application: false,
            check_crc: false,
            write: None,
            stream: None,
            told_crc: false,
        }
    }

    /// As after power-up and after CMD0.
    fn restart(&mut self) {
        self.command.clear();
        self.output.clear();
        self.idle = true;
        self.rounds = 2;
        self.application = false;
        self.check_crc = false;
        self.write = None;
        self.stream = None;
    }

    fn send_data(&mut self, data: &[u8]) {
        self.output.extend([0xff, 0xfe]);
        self.output.extend(data);
        self.output.extend(crc16(data).to_be_bytes());
    }

    fn send_block(&mut self, number: u32) {
        let block = self.blocks.get(&number).map_or([0; 512], |block| **block);
        self.send_data(&block);
    }

    /// 16 bytes that describe the card (5.3.3), for its size.
    fn description(&self) -> [u8; 16] {
        let size = (self.size / 1024).max(1) - 1;
        let mut bytes = [
            0x40, 0x0e, 0, 0x32, 0x5b, 0x59, 0, 0, 0, 0, 0x7f, 0x80, 0x0a, 0x40, 0, 0,
        ];
        bytes[7..10].copy_from_slice(&size.to_be_bytes()[1..]);
        bytes[15] = crc7(&bytes[..15]);
        bytes
    }

    fn execute(&mut self, context: &mut Context) {
        let frame = std::mem::take(&mut self.command);
        let command = frame[0] & 0x3f;
        let argument = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]);
        let application = std::mem::take(&mut self.application);
        let mut status = self.idle as u8;
        // CMD0 still comes in the other mode and CMD8 is always checked (7.2.2); all others
        // only after CMD59 has switched the check on.
        if (self.check_crc || matches!(command, 0 | 8)) && crc7(&frame[..5]) != frame[5] {
            if !self.told_crc {
                self.told_crc = true;
                context.note(
                    Severity::Warning,
                    "sd-crc",
                    format!("CMD{command} has a wrong checksum: the card does not carry it out"),
                );
            }
            if command != 0 {
                self.output.clear();
                self.output.extend([0xff, status | CRC_ERROR]);
            }
            return;
        }
        self.output.clear();
        self.output.push_back(0xff);
        match (application, command) {
            (_, 0) => {
                self.restart();
                self.output.extend([0xff, 1]);
            }
            (_, 8) => self
                .output
                .extend([status, 0, 0, (argument >> 8) as u8 & 15, argument as u8]),
            (_, 55) => {
                self.application = true;
                self.output.push_back(status);
            }
            (true, 41) => {
                // Real cards take a few rounds to start.
                self.rounds = self.rounds.saturating_sub(1);
                self.idle = self.rounds > 0;
                self.output.push_back(self.idle as u8);
            }
            // Powered up, block addresses, 2.7 to 3.6 V.
            (_, 58) => self.output.extend([status, 0xc0, 0xff, 0x80, 0]),
            (_, 9) => {
                self.output.push_back(status);
                self.send_data(&self.description());
            }
            (_, 10) => {
                let mut name = *b"\x03SDSIMPL\x10\0\0\0\x01\x01\xa1\0";
                name[15] = crc7(&name[..15]);
                self.output.push_back(status);
                self.send_data(&name);
            }
            (_, 17 | 18 | 24 | 25) if argument >= self.size => {
                status |= PARAMETER_ERROR;
                self.output.push_back(status);
            }
            (_, 17 | 18) => {
                self.output.push_back(status);
                self.send_block(argument);
                self.stream = (command == 18).then_some(argument + 1);
            }
            (_, 24 | 25) => {
                self.output.push_back(status);
                self.write = Some(Write {
                    block: argument,
                    data: None,
                    many: command == 25,
                });
            }
            (_, 12) => {
                self.stream = None;
                self.output.extend([0xff, status]);
            }
            // The same number after CMD55 asks for the SD status: R2 and 64 bytes of data
            // (7.3.1.3, table 7-4). All zero means bus of one line and no speed class (4.10.2).
            (true, 13) => {
                self.output.extend([status, 0]);
                self.send_data(&[0; 64]);
            }
            (false, 13) => self.output.extend([status, 0]),
            (_, 59) => {
                self.check_crc = argument & 1 != 0;
                self.output.push_back(status);
            }
            (_, 1 | 16) | (true, 23 | 42) => self.output.push_back(status),
            (true, 51) => {
                self.output.push_back(status);
                self.send_data(&[2, 0x35, 0x80, 0, 0, 0, 0, 0]);
            }
            _ => self.output.push_back(status | ILLEGAL_COMMAND),
        }
    }

    fn write_byte(&mut self, context: &mut Context, write: &mut Write, byte: u8) -> bool {
        // Start and stop tokens (7.3.3.2).
        let start = if write.many { 0xfc } else { 0xfe };
        let Some(data) = &mut write.data else {
            if byte == start {
                write.data = Some(Vec::with_capacity(514));
            } else if write.many && byte == 0xfd {
                self.output.extend([0xff, 0, 0]);
                return false;
            }
            return true;
        };
        data.push(byte);
        if data.len() < 514 {
            return true;
        }
        let data = write.data.take().unwrap();
        let (block, sum) = data.split_at(512);
        // Data response token (7.3.3.1), then busy while programming.
        if self.check_crc && crc16(block).to_be_bytes() != sum {
            self.output.push_back(0x0b);
        } else if write.block >= self.size {
            self.output.push_back(0x0d);
        } else {
            self.blocks.insert(write.block, Box::new(block.try_into().unwrap()));
            write.block += 1;
            self.output.push_back(0x05);
            self.output.extend([0; 16]);
            context.current(self.supply_current, WRITE_AMPS);
            context.timer(0, MS);
        }
        write.many
    }
}

impl SpiModel for SdCard {
    fn select(&mut self, _context: &mut Context, selected: bool) -> u8 {
        if !selected {
            self.command.clear();
            self.output.clear();
        }
        0xff
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if !self.inserted {
            return 0xff;
        }
        if let Some(mut write) = self.write.take() {
            if self.write_byte(context, &mut write, byte) {
                self.write = Some(write);
            }
        } else {
            if !self.command.is_empty() || byte & 0xc0 == 0x40 {
                self.command.push(byte);
                if self.command.len() == 6 {
                    self.execute(context);
                }
            }
            if let (true, Some(block)) = (self.output.is_empty(), self.stream) {
                self.send_block(block);
                self.stream = Some(block + 1);
            }
        }
        self.output.pop_front().unwrap_or(0xff)
    }
}

/// Checksum of a command with the end bit after it (4.5).
fn crc7(bytes: &[u8]) -> u8 {
    let sum = bytes.iter().fold(0u8, |sum, byte| {
        (0..8).fold(
            sum ^ byte,
            |sum, _| {
                if sum & 0x80 != 0 { sum << 1 ^ 0x12 } else { sum << 1 }
            },
        )
    });
    sum | 1
}

/// Checksum of a block (4.5).
fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ (*byte as u16) << 8, |sum, _| {
            if sum & 0x8000 != 0 { sum << 1 ^ 0x1021 } else { sum << 1 }
        })
    })
}

fn hex(text: &str) -> Result<Vec<u8>, String> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return Err("hex needs two digits for every byte".into());
    }
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[2 * index..2 * index + 2], 16).map_err(|error| error.to_string()))
        .collect()
}

impl Device for SdCard {
    fn build(&mut self, build: &mut Build) {
        let supply = build.pin("VDD|VCC|3V3");
        let ground = build.pin("VSS|GND");
        build.power(supply, ground, 2.7, 3.6, "SD specification, 6.6: supply voltage".into());
        self.supply_current = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: IDLE_AMPS,
        });
        let cs = build.pin("CS|DAT3|CD");
        let sck = build.pin("CLK|SCK|SCLK");
        let mosi = build.pin("CMD|MOSI|DI|SDI");
        let miso = build.pin("DAT0|MISO|DO|SDO");
        self.wire = Some(SpiWire::new(build, supply, cs, sck, mosi, Some(miso), 0));
        if let Some(pin) = build.try_pin("DET|DET_A|CARD_DETECT") {
            self.detect = Some(build.add(ElementDef::Resistor {
                a: pin,
                b: ground,
                ohms: if self.inserted { DETECT_CLOSED } else { f64::INFINITY },
            }));
        }
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        self.wire.as_ref().map(SpiWire::bit_wires)
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        let mut wire = self.wire.take().unwrap();
        wire.bits(context, bits, count, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        context.current(self.supply_current, IDLE_AMPS);
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "insert" | "eject" => {
                self.inserted = name == "insert";
                self.restart();
                if let Some(detect) = self.detect {
                    context.resistance(detect, if self.inserted { DETECT_CLOSED } else { f64::INFINITY });
                }
            }
            // `{"block": 0, "hex": "..."}`
            "write" => {
                let first = value["block"].as_u64().ok_or("write needs a block number")?;
                let bytes = hex(value["hex"].as_str().ok_or("write needs hex digits")?)?;
                let last = first + bytes.len().div_ceil(512) as u64;
                if last > self.size as u64 {
                    return Err(format!("the card has {} blocks", self.size));
                }
                for (number, data) in (first as u32..).zip(bytes.chunks(512)) {
                    let mut block = [0; 512];
                    block[..data.len()].copy_from_slice(data);
                    self.blocks.insert(number, Box::new(block));
                }
            }
            // `{"CUBE.GCO": "G28\n...", "data/x.bin": {"hex": "00ff"}}`: a freshly formatted
            // card with these files.
            "files" => {
                let mut files = Vec::new();
                for (name, text) in value.as_object().ok_or("files needs names with their text")? {
                    let data = match (text.as_str(), text["hex"].as_str()) {
                        (Some(text), _) => text.as_bytes().to_vec(),
                        (_, Some(digits)) => hex(digits)?,
                        _ => return Err(format!("{name:?} needs a text or hex digits")),
                    };
                    files.push((name.clone(), data));
                }
                self.blocks = fat::card(&files)?
                    .into_iter()
                    .map(|(number, block)| (number, Box::new(block)))
                    .collect();
            }
            _ => return Err(format!("understands insert, eject, files and write, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "sd", "inserted": self.inserted, "used": self.blocks.len() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Examples in section 4.5 of the specification.
    #[test]
    fn checksums() {
        assert_eq!(crc7(&[0x40, 0, 0, 0, 0]), 0x95);
        assert_eq!(crc7(&[0x51, 0, 0, 0, 0]), 0x55);
        assert_eq!(crc7(&[0x48, 0, 0, 1, 0xaa]), 0x87);
        assert_eq!(crc16(&[0xff; 512]), 0x7fa1);
    }
}
