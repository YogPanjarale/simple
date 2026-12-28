use crate::elf::{ImageError, SourceLine};

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8], ImageError> {
        let end = self.at.checked_add(size).ok_or(ImageError::Truncated)?;
        let bytes = self.bytes.get(self.at..end).ok_or(ImageError::Truncated)?;
        self.at = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, ImageError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ImageError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, ImageError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, ImageError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn uleb(&mut self) -> Result<u64, ImageError> {
        let mut value = 0_u64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift >= 64 || (shift == 63 && byte > 1) {
                return Err(ImageError::Invalid("DWARF ULEB128"));
            }
            value |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    fn sleb(&mut self) -> Result<i64, ImageError> {
        let mut value = 0_i64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return Err(ImageError::Invalid("DWARF SLEB128"));
            }
            value |= ((byte & 0x7f) as i64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1_i64 << shift;
                }
                return Ok(value);
            }
        }
    }

    fn string(&mut self) -> Result<String, ImageError> {
        let tail = &self.bytes[self.at..];
        let length = tail.iter().position(|byte| *byte == 0).ok_or(ImageError::Truncated)?;
        self.at += length + 1;
        Ok(String::from_utf8_lossy(&tail[..length]).into_owned())
    }
}

struct State {
    address: u64,
    file: usize,
    line: i64,
}

impl State {
    /// The registers at the start of a sequence.
    fn new(version: u16) -> State {
        // The file register starts at 1 in every version, but version 5 counts files from 0.
        State {
            address: 0,
            file: (version >= 5) as usize,
            line: 1,
        }
    }
}

enum Value {
    Text(String),
    Number(u64),
    Other,
}

fn indirect_string(bytes: &[u8], offset: usize) -> Result<String, ImageError> {
    let tail = bytes.get(offset..).ok_or(ImageError::Truncated)?;
    let length = tail.iter().position(|byte| *byte == 0).ok_or(ImageError::Truncated)?;
    Ok(String::from_utf8_lossy(&tail[..length]).into_owned())
}

/// DWARF v5 section 7.5.5 forms used by file and directory entries.
fn form(reader: &mut Reader, kind: u64, strings: &[u8], line_strings: &[u8]) -> Result<Value, ImageError> {
    match kind {
        0x08 => Ok(Value::Text(reader.string()?)),
        0x0e => Ok(Value::Text(indirect_string(strings, reader.u32()? as usize)?)),
        0x1f => Ok(Value::Text(indirect_string(line_strings, reader.u32()? as usize)?)),
        0x0b => Ok(Value::Number(reader.u8()? as u64)),
        0x05 => Ok(Value::Number(reader.u16()? as u64)),
        0x06 | 0x17 => Ok(Value::Number(reader.u32()? as u64)),
        0x07 => Ok(Value::Number(reader.u64()?)),
        0x0f => Ok(Value::Number(reader.uleb()?)),
        0x0c => {
            reader.u8()?;
            Ok(Value::Other)
        }
        0x1e => {
            reader.take(16)?;
            Ok(Value::Other)
        }
        _ => Err(ImageError::Unsupported),
    }
}

fn formats(reader: &mut Reader) -> Result<Vec<(u64, u64)>, ImageError> {
    let count = reader.u8()?;
    let mut formats = Vec::new();
    for _ in 0..count {
        formats.push((reader.uleb()?, reader.uleb()?));
    }
    Ok(formats)
}

fn directories(reader: &mut Reader, strings: &[u8], line_strings: &[u8]) -> Result<Vec<String>, ImageError> {
    let formats = formats(reader)?;
    let count = reader.uleb()?;
    let mut directories = Vec::new();
    for _ in 0..count {
        let mut path = None;
        for (content, kind) in &formats {
            if *content == 1 {
                if let Value::Text(value) = form(reader, *kind, strings, line_strings)? {
                    path = Some(value);
                }
            } else {
                form(reader, *kind, strings, line_strings)?;
            }
        }
        directories.push(path.ok_or(ImageError::Invalid("DWARF directory"))?);
    }
    Ok(directories)
}

fn files(reader: &mut Reader, strings: &[u8], line_strings: &[u8]) -> Result<Vec<(String, Option<u64>)>, ImageError> {
    let formats = formats(reader)?;
    let count = reader.uleb()?;
    let mut files = Vec::new();
    for _ in 0..count {
        let mut path = None;
        let mut directory = None;
        for (content, kind) in &formats {
            match (content, form(reader, *kind, strings, line_strings)?) {
                (1, Value::Text(value)) => path = Some(value),
                (2, Value::Number(value)) => directory = Some(value),
                _ => {}
            }
        }
        files.push((path.ok_or(ImageError::Invalid("DWARF file"))?, directory));
    }
    Ok(files)
}

/// DWARF v2-v5 line programs, from DWARF section 6.2.
pub(crate) fn parse(bytes: &[u8], strings: &[u8], line_strings: &[u8]) -> Result<Vec<SourceLine>, ImageError> {
    let mut input = Reader { bytes, at: 0 };
    let mut rows = Vec::new();
    while input.at < bytes.len() {
        let Ok(length) = input.u32() else {
            break;
        };
        if length == u32::MAX {
            let Ok(length) = input.u64() else {
                break;
            };
            if input.take(length as usize).is_err() {
                break;
            }
            continue;
        }
        let Ok(unit) = input.take(length as usize) else {
            break;
        };
        if let Ok(mut parsed) = parse_unit(unit, strings, line_strings) {
            rows.append(&mut parsed)
        }
    }
    Ok(rows)
}

fn parse_unit(bytes: &[u8], strings: &[u8], line_strings: &[u8]) -> Result<Vec<SourceLine>, ImageError> {
    let mut unit = Reader { bytes, at: 0 };
    let version = unit.u16()?;
    if !(2..=5).contains(&version) {
        return Err(ImageError::Unsupported);
    }
    if version >= 5 {
        let address_size = unit.u8()?;
        let segment_size = unit.u8()?;
        if address_size != 4 || segment_size != 0 {
            return Err(ImageError::Unsupported);
        }
    }
    let header_length = unit.u32()? as usize;
    let program_at = unit.at.checked_add(header_length).ok_or(ImageError::Truncated)?;
    if program_at > unit.bytes.len() {
        return Err(ImageError::Truncated);
    }
    let minimum_instruction = unit.u8()? as u64;
    if version >= 4 && unit.u8()? != 1 {
        return Err(ImageError::Unsupported);
    }
    unit.u8()?;
    let line_base = unit.u8()? as i8 as i64;
    let line_range = unit.u8()? as u64;
    let opcode_base = unit.u8()?;
    if minimum_instruction == 0 || line_range == 0 || opcode_base == 0 {
        return Err(ImageError::Invalid("DWARF line header"));
    }
    let mut standard_lengths = Vec::new();
    for _ in 1..opcode_base {
        standard_lengths.push(unit.u8()?);
    }
    let (directories, mut files) = if version >= 5 {
        (
            directories(&mut unit, strings, line_strings)?,
            files(&mut unit, strings, line_strings)?,
        )
    } else {
        let mut directories = Vec::new();
        while unit.bytes.get(unit.at) != Some(&0) {
            directories.push(unit.string()?);
        }
        unit.u8()?;
        let mut files = Vec::new();
        while unit.bytes.get(unit.at) != Some(&0) {
            let name = unit.string()?;
            let directory = unit.uleb()?;
            unit.uleb()?;
            unit.uleb()?;
            files.push((name, directory.checked_sub(1)));
        }
        unit.u8()?;
        (directories, files)
    };
    unit.at = program_at;
    let mut rows = Vec::new();
    let mut state = State::new(version);
    while unit.at < unit.bytes.len() {
        let opcode = unit.u8()?;
        if opcode == 0 {
            let length = unit.uleb()? as usize;
            let end = unit.at.checked_add(length).ok_or(ImageError::Truncated)?;
            let kind = unit.u8()?;
            match kind {
                1 => {
                    emit(&mut rows, &state, &files, &directories, true)?;
                    // A unit has a sequence for each stretch of code: GCC makes one per function.
                    state = State::new(version);
                }
                2 => state.address = unit.u32()? as u64,
                3 => {
                    let name = unit.string()?;
                    let directory = unit.uleb()?;
                    unit.uleb()?;
                    unit.uleb()?;
                    files.push((name, directory.checked_sub(1)));
                }
                4 => {
                    unit.uleb()?;
                }
                _ => {}
            }
            if end > unit.bytes.len() {
                return Err(ImageError::Truncated);
            }
            unit.at = end;
        } else if opcode < opcode_base {
            match opcode {
                1 => emit(&mut rows, &state, &files, &directories, false)?,
                2 => {
                    let amount = unit
                        .uleb()?
                        .checked_mul(minimum_instruction)
                        .ok_or(ImageError::Invalid("DWARF address"))?;
                    advance(&mut state, amount)?;
                }
                3 => {
                    state.line = state
                        .line
                        .checked_add(unit.sleb()?)
                        .ok_or(ImageError::Invalid("DWARF line"))?
                }
                4 => {
                    let file = unit.uleb()?;
                    state.file = if version >= 5 {
                        file as usize
                    } else {
                        file.checked_sub(1).ok_or(ImageError::Invalid("DWARF file index"))? as usize
                    };
                }
                5 | 11 => {
                    unit.uleb()?;
                }
                6 | 7 | 10 => {}
                8 => advance(
                    &mut state,
                    ((255 - opcode_base) as u64 / line_range) * minimum_instruction,
                )?,
                9 => advance(&mut state, unit.u16()? as u64)?,
                _ => {
                    for _ in 0..standard_lengths[(opcode - 1) as usize] {
                        unit.uleb()?;
                    }
                }
            }
        } else {
            let adjusted = (opcode - opcode_base) as u64;
            advance(&mut state, (adjusted / line_range) * minimum_instruction)?;
            state.line = state
                .line
                .checked_add(line_base + (adjusted % line_range) as i64)
                .ok_or(ImageError::Invalid("DWARF line"))?;
            emit(&mut rows, &state, &files, &directories, false)?;
        }
    }
    Ok(rows)
}

fn advance(state: &mut State, amount: u64) -> Result<(), ImageError> {
    state.address = state
        .address
        .checked_add(amount)
        .ok_or(ImageError::Invalid("DWARF address"))?;
    Ok(())
}

fn emit(
    rows: &mut Vec<SourceLine>,
    state: &State,
    files: &[(String, Option<u64>)],
    directories: &[String],
    end: bool,
) -> Result<(), ImageError> {
    let Some((name, directory)) = files.get(state.file) else {
        return Err(ImageError::Invalid("DWARF file index"));
    };
    let file = if let Some(directory) = directory {
        let directory = directories
            .get(*directory as usize)
            .ok_or(ImageError::Invalid("DWARF directory index"))?;
        format!("{directory}/{name}")
    } else {
        name.clone()
    };
    rows.push(SourceLine {
        address: u32::try_from(state.address).map_err(|_| ImageError::Invalid("DWARF address"))?,
        file,
        line: u32::try_from(state.line).map_err(|_| ImageError::Invalid("DWARF line"))?,
        end,
    });
    Ok(())
}
