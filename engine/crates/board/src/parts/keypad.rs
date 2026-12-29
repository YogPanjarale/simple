//! Key matrix without diodes: three held keys at the corners of a square really show a fourth.

use super::basic::OPEN;
use super::{Spec, boxed};
use crate::design::Part;
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "keypad" {
        return None;
    }
    let (rows, columns) = (spec.num("rows", 4.0) as usize, spec.num("cols", 4.0) as usize);
    let usual = if columns == 3 {
        "123456789*0#"
    } else {
        "123A456B789C*0#D"
    };
    let keys: Vec<char> = spec.params.get("keys").map_or(usual, |keys| keys).chars().collect();
    if rows * columns != keys.len() {
        return Some(Err(format!("{rows} rows of {columns} keys need as many names in keys")));
    }
    boxed(Keypad {
        rows,
        columns,
        keys,
        contacts: Vec::new(),
        held: Vec::new(),
    })
}

/// A pressed key of a membrane, in ohm. Typical, no data sheet.
const PRESSED: f64 = 50.0;

struct Keypad {
    rows: usize,
    columns: usize,
    keys: Vec<char>,
    contacts: Vec<ElId>,
    held: Vec<usize>,
}

impl Device for Keypad {
    fn build(&mut self, build: &mut Build) {
        for row in 1..=self.rows {
            let a = build.pin(&format!("R{row}|ROW{row}|{row}"));
            for column in 1..=self.columns {
                let b = build.pin(&format!("C{column}|COL{column}|{}", self.rows + column));
                self.contacts.push(build.add(ElementDef::Resistor { a, b, ohms: OPEN }));
            }
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let key = value
            .as_str()
            .and_then(|text| self.keys.iter().position(|key| text == key.to_string()))
            .ok_or_else(|| format!("needs one of the keys {}", self.keys.iter().collect::<String>()))?;
        self.held.retain(|&held| held != key);
        match name {
            "press" => self.held.push(key),
            "release" => {}
            _ => return Err(format!("understands press and release, not {name:?}")),
        }
        context.resistance(self.contacts[key], if name == "press" { PRESSED } else { OPEN });
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        let held: String = self.held.iter().map(|&key| self.keys[key]).collect();
        json!({ "kind": "keypad", "held": held, "rows": self.rows, "keys": self.keys.iter().collect::<String>() })
    }
}
