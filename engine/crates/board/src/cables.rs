//! Several boards of one project, and the cables between their connectors.
//!
//! ```json
//! {"boards": {"engine": "engine.kicad_pcb", "brake": "brake.kicad_pcb"},
//!  "cables": [{"id": "W1", "from": "engine.J2", "to": "brake.J1", "length": 2, "awg": 18}]}
//! ```
//!
//! `length` is in metres. Pins are wired by equal numbers; `"pins": [1, 2]` picks some, and
//! `"pins": {"1": "2"}` crosses them. A wire is one resistance: its copper and the two contacts
//! (`contact`, in ohm each), or `ohm` instead. Not modelled: inductance and capacitance.
//!
//! Wires that repair a board join two pins, with one or several boards:
//!
//! ```json
//! {"wires": [{"id": "W1", "from": "U2.2", "to": "U1.17", "ohm": 0.01}]}
//! ```

use crate::board::Sidecar;
use crate::design::{Design, Part, Pin};
use crate::session::text;
use serde_json::Value;
use std::collections::BTreeMap;

/// The most a contact of a JST XH connector has when new: 10 mohm, its data sheet. Assumed for
/// cables whose project says nothing.
const CONTACT: f64 = 0.01;

/// Resistance of a copper wire at 20 degrees in ohm per metre: the diameter in mm from the
/// American wire gauge (ASTM B258), annealed copper with 0.017241 ohm mm2/m (IEC 60028).
fn wire(awg: f64) -> f64 {
    let d = 0.127 * 92f64.powf((36.0 - awg) / 39.0);
    0.017241 / (std::f64::consts::PI * d * d / 4.0)
}

/// Reads one board file, with the tracks that faults cut.
pub(crate) type ReadBoard<'a> = dyn Fn(&str, &[Value]) -> Result<Design, String> + 'a;

/// Reads every board of `boards` with `read`, joins them and plugs the cables in. A cable
/// becomes one part under its id, whose settings go into `side`.
pub(crate) fn assemble(
    configuration: &Value,
    faults: &[Value],
    side: &mut Sidecar,
    read: &ReadBoard,
) -> Result<Design, String> {
    let boards = configuration["boards"].as_object().filter(|boards| !boards.is_empty());
    let boards = boards.ok_or("project file: boards is a table of names and files")?;
    let mut read_all = Vec::new();
    for (name, file) in boards {
        if name.is_empty() || name.contains(['.', '/']) {
            return Err(format!("project file: {name:?} is no name for a board"));
        }
        let file = file
            .as_str()
            .ok_or_else(|| format!("project file: board {name} needs the name of its file"))?;
        let own: Vec<_> = faults
            .iter()
            .filter(|fault| fault["board"].as_str() == Some(name))
            .cloned()
            .collect();
        let design = read(file, &own).map_err(|error| format!("board {name}: {error}"))?;
        read_all.push((name.clone(), design));
    }
    let mut design = Design::join(read_all)?;
    check_settings(&design, configuration, side)?;
    let cables = match &configuration["cables"] {
        Value::Null => &[][..],
        cables => cables.as_array().ok_or("project file: cables is a list")?,
    };
    for (index, cable) in cables.iter().enumerate() {
        let id = cable["id"]
            .as_str()
            .map_or_else(|| format!("CABLE{}", index + 1), String::from);
        let ohms = plug(&mut design, &id, cable)?;
        let settings = side.parts.entry(id).or_default();
        settings.insert("kind".into(), "cable".into());
        settings.insert("ohm".into(), ohms.to_string());
    }
    Ok(design)
}

/// Solders the `wires` of a project in. Each becomes a part like a cable.
pub(crate) fn solder(design: &mut Design, configuration: &Value, side: &mut Sidecar) -> Result<(), String> {
    let wires = match &configuration["wires"] {
        Value::Null => return Ok(()),
        wires => wires.as_array().ok_or("project file: wires is a list")?,
    };
    for (index, wire) in wires.iter().enumerate() {
        let id = wire["id"]
            .as_str()
            .map_or_else(|| format!("WIRE{}", index + 1), String::from);
        if design.part(&id).is_some() {
            return Err(format!("wire {id}: the id is taken"));
        }
        let ohms = wire["ohm"].as_f64().filter(|ohms| ohms.is_finite() && *ohms > 0.0);
        let ohms = ohms.ok_or_else(|| format!("wire {id}: needs ohm, above 0"))?;
        let mut part = Part {
            id: id.clone(),
            value: "cable".into(),
            ..Part::default()
        };
        for (key, number) in [("from", "a1"), ("to", "b1")] {
            let name = wire[key].as_str().unwrap_or("");
            let node = name.rsplit_once('.').and_then(|(owner, pin)| {
                let pins = &design.parts[design.part(owner)?].pins;
                pins.iter().find(|own| own.number == pin).map(|own| own.node)
            });
            let node = node.ok_or_else(|| format!("wire {id}: {key} must name a pin, as U1.17, not {name:?}"))?;
            design.nodes[node].pins += 1;
            part.pins.push(Pin {
                number: number.into(),
                function: name.into(),
                node,
                ..Pin::default()
            });
        }
        design.parts.push(part);
        let settings = side.parts.entry(id).or_default();
        settings.insert("kind".into(), "cable".into());
        settings.insert("ohm".into(), ohms.to_string());
    }
    Ok(())
}

/// Names in the project file have to be names on the boards.
fn check_settings(design: &Design, configuration: &Value, side: &Sidecar) -> Result<(), String> {
    let missing = |name: &str| format!("project file: there is no part {name}");
    for (id, settings) in &side.parts {
        let part = design.part(id).ok_or_else(|| missing(id))?;
        for (key, value) in settings {
            if let Some(number) = key.strip_prefix("pins.")
                && !design.parts[part].pins.iter().any(|pin| pin.number == number)
            {
                return Err(format!("project file: {id} has no pin {number}"));
            }
            // The parts that act on each other without a wire.
            if matches!(key.as_str(), "engine" | "wheel" | "motor") && design.part(value).is_none() {
                return Err(format!("project file: {id}: there is no part {value}"));
            }
        }
    }
    for id in configuration["firmware"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, _)| id)
    {
        design.part(id).ok_or_else(|| missing(id))?;
    }
    Ok(())
}

/// The pins of one cable, and the resistance of each of its wires.
fn plug(design: &mut Design, id: &str, cable: &Value) -> Result<f64, String> {
    if id.contains('.') || design.part(id).is_some() {
        return Err(format!("cable {id}: the id is taken or has a dot"));
    }
    let end = |key: &str| -> Result<usize, String> {
        let name = cable[key]
            .as_str()
            .ok_or_else(|| format!("cable {id}: {key} must name a connector, as board.J1"))?;
        let board = name.split_once('.').map_or(name, |(board, _)| board);
        if !design
            .grounds
            .iter()
            .any(|(prefix, _)| prefix.trim_end_matches('.') == board)
        {
            return Err(format!("cable {id}: there is no board {board} (in {name})"));
        }
        design
            .part(name)
            .ok_or_else(|| format!("cable {id}: there is no connector {name}"))
    };
    let (from, to) = (end("from")?, end("to")?);
    let number = |key: &str| match &cable[key] {
        Value::Null => Ok(None),
        value => value
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0)
            .map(Some)
            .ok_or_else(|| format!("cable {id}: {key} is not a number of 0 or more")),
    };
    let ohms = match number("ohm")? {
        Some(ohms) => ohms,
        None => {
            let (Some(length), Some(awg)) = (number("length")?, number("awg")?) else {
                return Err(format!("cable {id}: needs length in metres and awg, or ohm"));
            };
            wire(awg) * length + 2.0 * number("contact")?.unwrap_or(CONTACT)
        }
    };
    if ohms <= 0.0 {
        return Err(format!("cable {id}: a wire needs a resistance above 0"));
    }
    let pairs: Vec<(String, String)> = match &cable["pins"] {
        Value::Null => {
            let mut pairs: Vec<(String, String)> = Vec::new();
            for pin in &design.parts[from].pins {
                let number = &pin.number;
                if design.parts[to].pins.iter().any(|other| other.number == *number)
                    && !pairs.iter().any(|pair| pair.0 == *number)
                {
                    pairs.push((number.clone(), number.clone()));
                }
            }
            pairs
        }
        Value::Array(list) => list.iter().map(|pin| (text(pin), text(pin))).collect(),
        Value::Object(table) => table.iter().map(|(a, b)| (a.clone(), text(b))).collect(),
        _ => return Err(format!("cable {id}: pins is a list or a table")),
    };
    if pairs.is_empty() {
        return Err(format!(
            "cable {id}: {} and {} share no pin",
            cable["from"], cable["to"]
        ));
    }
    let mut part = Part {
        id: id.into(),
        value: "cable".into(),
        fields: BTreeMap::new(),
        ..Part::default()
    };
    for (index, (a, b)) in pairs.iter().enumerate() {
        for (at, number, side) in [(from, a, 'a'), (to, b, 'b')] {
            let pins = &design.parts[at].pins;
            // By number, or by what the pin is called.
            let pin = pins
                .iter()
                .find(|pin| pin.number == *number)
                .or_else(|| pins.iter().find(|pin| pin.function.eq_ignore_ascii_case(number)));
            let owner = &design.parts[at].id;
            let pin = pin.ok_or_else(|| format!("cable {id}: {owner} has no pin {number}"))?;
            part.pins.push(Pin {
                number: format!("{side}{}", index + 1),
                function: format!("{owner}.{number}"),
                node: pin.node,
                ..Pin::default()
            });
        }
    }
    for pin in &part.pins {
        design.nodes[pin.node].pins += 1;
    }
    design.parts.push(part);
    Ok(ohms)
}

#[cfg(test)]
mod tests {
    use super::wire;

    #[test]
    fn the_wire_table() {
        // The usual table of the gauge: AWG 18 has 20.95 ohm per km, AWG 24 84.2.
        assert!((wire(18.0) * 1000.0 - 20.95).abs() < 0.05);
        assert!((wire(24.0) * 1000.0 - 84.2).abs() < 0.2);
    }
}
