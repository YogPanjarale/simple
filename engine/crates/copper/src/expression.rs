//! The bracket language of KiCad's files: `(name value "text" (name ...))`.

use std::borrow::Cow;
use std::fmt;

/// KiCad nests about ten deep. The limit keeps a broken file from using up the stack.
const DEEPEST: usize = 100;

/// 1 m in nanometres. KiCad's sheet ends at 2 m, but no board is that large, and
/// with this limit the squares of areas still fit into 128 bits.
pub const LARGEST: i64 = 1_000_000_000;

#[derive(Debug, PartialEq)]
pub struct Error {
    pub line: u32,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Error {}

pub fn error<T>(line: u32, message: impl Into<String>) -> Result<T, Error> {
    Err(Error {
        line,
        message: message.into(),
    })
}

pub enum Value<'a> {
    Word(&'a str),
    Text(Cow<'a, str>),
    List(Vec<Node<'a>>),
}

pub struct Node<'a> {
    pub line: u32,
    pub value: Value<'a>,
}

impl<'a> Node<'a> {
    fn list(&self) -> &[Node<'a>] {
        match &self.value {
            Value::List(items) => items,
            _ => &[],
        }
    }

    /// The first word of a list.
    pub fn name(&self) -> &str {
        self.list().first().and_then(Node::as_text).unwrap_or("")
    }

    pub fn as_text(&self) -> Option<&str> {
        match &self.value {
            Value::Word(word) => Some(word),
            Value::Text(text) => Some(text),
            Value::List(_) => None,
        }
    }

    /// What follows the name.
    pub fn values(&self) -> &[Node<'a>] {
        self.list().get(1..).unwrap_or(&[])
    }

    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.values().iter().filter_map(Node::as_text)
    }

    pub fn children<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'s Node<'a>> {
        self.values().iter().filter(move |n| n.name() == name)
    }

    pub fn find(&self, name: &str) -> Option<&Node<'a>> {
        self.values().iter().find(|n| n.name() == name)
    }

    pub fn child(&self, name: &str) -> Result<&Node<'a>, Error> {
        self.find(name).map_or_else(
            || error(self.line, format!("({} ...) has no ({name} ...)", self.name())),
            Ok,
        )
    }

    /// `(name yes)`, which older files write as `(name)` and leave out for no.
    pub fn is_on(&self, name: &str) -> bool {
        self.find(name).is_some_and(|n| n.text(0) != Ok("no"))
    }

    fn value(&self, index: usize) -> Result<&Node<'a>, Error> {
        self.values()
            .get(index)
            .map_or_else(|| error(self.line, format!("({} ...) is too short", self.name())), Ok)
    }

    pub fn text(&self, index: usize) -> Result<&str, Error> {
        let value = self.value(index)?;
        value.as_text().map_or_else(
            || error(value.line, format!("({} ...) needs a text here", self.name())),
            Ok,
        )
    }

    pub fn number(&self, index: usize) -> Result<f64, Error> {
        let text = self.text(index)?;
        match text.parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(number),
            _ => error(self.values()[index].line, format!("\"{text}\" is not a number")),
        }
    }

    /// Millimetres in the file, nanometres here. KiCad writes at most six decimals, so nothing is lost.
    pub fn length(&self, index: usize) -> Result<i64, Error> {
        let length = (self.number(index)? * 1e6).round();
        if length.abs() > LARGEST as f64 {
            return error(
                self.values()[index].line,
                format!("{} mm is more than 1 m", length / 1e6),
            );
        }
        Ok(length as i64)
    }
}

/// Takes a file apart one item at a time, so a board of 100 MB does not have to fit in memory twice.
pub struct Reader<'a> {
    text: &'a str,
    at: usize,
    line: u32,
}

impl<'a> Reader<'a> {
    /// Goes into the outermost list, which has to have this name.
    pub fn enter(text: &'a str, name: &str) -> Result<Self, Error> {
        let mut reader = Reader { text, at: 0, line: 1 };
        reader.skip_space();
        let start = text[reader.at..].strip_prefix('(').map(str::trim_start);
        if !start.is_some_and(|s| s.starts_with(name)) {
            return error(reader.line, format!("this file does not start with ({name}"));
        }
        reader.at += 1;
        reader.next()?;
        Ok(reader)
    }

    /// The next item of the outermost list, or nothing at its end.
    pub fn next(&mut self) -> Result<Option<Node<'a>>, Error> {
        self.item(1)
    }

    /// The line where something follows the outermost list, if anything does.
    pub fn rest(&mut self) -> Option<u32> {
        self.skip_space();
        (self.at < self.text.len()).then_some(self.line)
    }

    fn skip_space(&mut self) {
        while let Some(byte) = self.text.as_bytes().get(self.at).filter(|b| b.is_ascii_whitespace()) {
            self.line += (*byte == b'\n') as u32;
            self.at += 1;
        }
    }

    /// One item, or nothing if the list ends here.
    fn item(&mut self, depth: usize) -> Result<Option<Node<'a>>, Error> {
        self.skip_space();
        let line = self.line;
        let bytes = self.text.as_bytes();
        let value = match bytes.get(self.at) {
            None => return error(line, "the file ends before its last bracket"),
            Some(b')') => {
                self.at += 1;
                return Ok(None);
            }
            Some(b'(') => {
                if depth == DEEPEST {
                    return error(line, "brackets are too deep");
                }
                self.at += 1;
                let mut items = Vec::new();
                while let Some(item) = self.item(depth + 1)? {
                    items.push(item);
                }
                Value::List(items)
            }
            Some(b'"') => Value::Text(self.quoted()?),
            Some(_) => {
                let rest = &self.text[self.at..];
                let end = rest
                    .find(|c: char| c.is_ascii_whitespace() || "()\"".contains(c))
                    .unwrap_or(rest.len());
                self.at += end;
                Value::Word(&rest[..end])
            }
        };
        Ok(Some(Node { line, value }))
    }

    fn quoted(&mut self) -> Result<Cow<'a, str>, Error> {
        let start = self.at + 1;
        let bytes = self.text.as_bytes();
        let (mut end, mut escaped) = (start, false);
        loop {
            match bytes.get(end) {
                None => return error(self.line, "a text without its closing quote"),
                Some(b'"') => break,
                Some(b'\\') => {
                    escaped = true;
                    end += 1;
                }
                Some(_) => {}
            }
            end += 1;
        }
        let raw = &self.text[start..end];
        self.at = end + 1;
        self.line += raw.bytes().filter(|&b| b == b'\n').count() as u32;
        if !escaped {
            return Ok(raw.into());
        }
        let mut text = String::new();
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            text.push(match c {
                '\\' => match chars.next() {
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => break,
                },
                c => c,
            });
        }
        Ok(text.into())
    }
}
