//! Reads the parts and wire endpoints from a Wokwi diagram.

mod board;
mod breadboard;
mod controllers;
mod modules;

pub use board::{Board, Imported, to_board};

use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    pub parts: Vec<Part>,
    pub nets: Vec<Net>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub id: String,
    pub kind: String,
    pub attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    pub pins: Vec<Pin>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pin {
    pub part: String,
    pub pin: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Json(String),
    UnknownPart(String),
    BadPin(String),
    TwiceTheSameId(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Json(message) => write!(f, "invalid diagram JSON: {message}"),
            Error::UnknownPart(part) => write!(f, "connection refers to unknown part {part}"),
            Error::BadPin(pin) => write!(f, "invalid pin {pin}"),
            Error::TwiceTheSameId(id) => write!(f, "part id {id} appears more than once"),
        }
    }
}

impl std::error::Error for Error {}

/// Reads Wokwi parts and their pairwise connections.
pub fn wokwi(text: &str) -> Result<Diagram, Error> {
    let document: Value = serde_json::from_str(text).map_err(|error| Error::Json(error.to_string()))?;
    let root = document
        .as_object()
        .ok_or_else(|| Error::Json("the root must be an object".to_owned()))?;
    let part_values = root
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Json("parts must be an array".to_owned()))?;
    let connection_values = root
        .get("connections")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Json("connections must be an array".to_owned()))?;

    let mut kinds = BTreeMap::new();
    let mut parts = Vec::with_capacity(part_values.len());
    for value in part_values {
        let object = value
            .as_object()
            .ok_or_else(|| Error::Json("each part must be an object".to_owned()))?;
        let id = required_string(object, "id")?;
        let kind = required_string(object, "type")?;
        if kinds.insert(id.clone(), kind.clone()).is_some() {
            return Err(Error::TwiceTheSameId(id));
        }
        let attributes = match object.get("attrs") {
            None => BTreeMap::new(),
            Some(Value::Object(values)) => values
                .iter()
                .map(|(name, value)| attr_text(name, value))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(Error::Json("part attrs must be an object".to_owned())),
        };
        if !breadboard::is_kind(&kind) {
            parts.push(Part { id, kind, attributes });
        }
    }

    let mut wires = Vec::with_capacity(connection_values.len());
    for value in connection_values {
        let connection = value
            .as_array()
            .filter(|items| items.len() >= 2)
            .ok_or_else(|| Error::Json("each connection needs two endpoints".to_owned()))?;
        let pins = [parse_pin(&connection[0])?, parse_pin(&connection[1])?];
        for pin in &pins {
            // `$serialMonitor` belongs to the editor and is not in the list of parts.
            if !pin.part.starts_with('$') && !kinds.contains_key(&pin.part) {
                return Err(Error::UnknownPart(pin.part.clone()));
            }
        }
        wires.push(pins);
    }

    Ok(Diagram {
        parts,
        nets: join(&wires, &kinds)?,
    })
}

fn attr_text(name: &str, value: &Value) -> Result<(String, String), Error> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(value) => value.to_string(),
        _ => return Err(Error::Json(format!("attribute {name} must be a scalar"))),
    };
    Ok((name.to_owned(), text))
}

fn join(wires: &[[Pin; 2]], kinds: &BTreeMap<String, String>) -> Result<Vec<Net>, Error> {
    let mut indexes = BTreeMap::new();
    let mut pins = Vec::new();
    let mut edges = Vec::with_capacity(wires.len());
    let mut board_groups = BTreeMap::new();
    let mut internal_edges = Vec::new();
    for [left, right] in wires {
        let left = pin_index(left, &mut indexes, &mut pins);
        let right = pin_index(right, &mut indexes, &mut pins);
        for index in [left, right] {
            let board = &pins[index];
            if let Some(kind) = kinds.get(&board.part).filter(|kind| breadboard::is_kind(kind)) {
                let group = breadboard::group(kind, &board.pin)?;
                let key = (board.part.clone(), group);
                if let Some(previous) = board_groups.insert(key, index) {
                    internal_edges.push((previous, index));
                }
            }
        }
        edges.push((left, right));
    }

    let mut parents: Vec<_> = (0..pins.len()).collect();
    let mut ranks = vec![0; pins.len()];
    for (left, right) in edges.into_iter().chain(internal_edges) {
        merge(&mut parents, &mut ranks, left, right);
    }

    let mut groups = BTreeMap::<usize, Vec<Pin>>::new();
    for (index, pin) in pins.into_iter().enumerate() {
        if kinds.get(&pin.part).is_some_and(|kind| breadboard::is_kind(kind)) {
            continue;
        }
        let root = find(&mut parents, index);
        groups.entry(root).or_default().push(pin);
    }
    let mut nets: Vec<_> = groups
        .into_values()
        .filter(|pins| pins.len() > 1)
        .map(|mut pins| {
            pins.sort();
            Net { pins }
        })
        .collect();
    nets.sort_by(|left, right| left.pins.cmp(&right.pins));
    Ok(nets)
}

fn pin_index(pin: &Pin, indexes: &mut BTreeMap<Pin, usize>, pins: &mut Vec<Pin>) -> usize {
    if let Some(&index) = indexes.get(pin) {
        return index;
    }
    let index = pins.len();
    pins.push(pin.clone());
    indexes.insert(pin.clone(), index);
    index
}

fn find(parents: &mut [usize], index: usize) -> usize {
    let parent = parents[index];
    if parent == index {
        return index;
    }
    let root = find(parents, parent);
    parents[index] = root;
    root
}

fn merge(parents: &mut [usize], ranks: &mut [u8], left: usize, right: usize) {
    let (mut left, mut right) = (find(parents, left), find(parents, right));
    if left == right {
        return;
    }
    if ranks[left] < ranks[right] {
        std::mem::swap(&mut left, &mut right);
    }
    parents[right] = left;
    if ranks[left] == ranks[right] {
        ranks[left] += 1;
    }
}

fn required_string(object: &serde_json::Map<String, Value>, name: &str) -> Result<String, Error> {
    object
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Error::Json(format!("part {name} must be a string")))
}

fn parse_pin(value: &Value) -> Result<Pin, Error> {
    let text = value
        .as_str()
        .ok_or_else(|| Error::Json("connection endpoints must be strings".to_owned()))?;
    let Some((part, pin)) = text.split_once(':') else {
        return Err(Error::BadPin(text.to_owned()));
    };
    if part.is_empty() || pin.is_empty() {
        return Err(Error::BadPin(text.to_owned()));
    }
    Ok(Pin {
        part: part.to_owned(),
        pin: pin.to_owned(),
    })
}
