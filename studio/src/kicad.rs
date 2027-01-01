//! A KiCad board as the user drops it: what it still needs to run, and how it looks.

use board::board::Status;
use board::Session;
use copper::{Board, Shape};
use serde_json::{json, Map, Value};
use std::fmt::Write;

type Files = Vec<(String, Vec<u8>)>;

const BACK: u8 = copper::LAYER_COUNT - 1;

/// The board files of a project, or none for projects of another kind. With `boards` in the
/// settings each comes with its name; else there is one, without a name.
pub fn read(files: &Files) -> Result<Vec<(String, Board)>, String> {
    let settings = files
        .iter()
        .filter_map(|file| serde_json::from_slice::<Value>(&file.1).ok())
        .find(is_settings)
        .unwrap_or_default();
    let parse = |(name, bytes): &(String, Vec<u8>)| {
        let text = std::str::from_utf8(bytes).map_err(|_| format!("{name} is not text"))?;
        Board::read(text).map_err(|error| format!("{name}: {error}"))
    };
    let mut boards = files.iter().filter(|file| file.0.ends_with(".kicad_pcb"));
    if let Some(named) = settings["boards"].as_object() {
        let mut list = Vec::new();
        for (name, wanted) in named {
            let wanted = wanted.as_str().unwrap_or_default();
            // A file that is missing or of another kind is for the board engine to judge.
            let file = boards
                .clone()
                .find(|file| file.0 == wanted || file.0.ends_with(&format!("/{wanted}")));
            if let Some(file) = file {
                list.push((name.clone(), parse(file)?));
            }
        }
        return Ok(list);
    }
    let Some(file) = boards.next() else {
        return Ok(Vec::new());
    };
    if boards.next().is_some() {
        return Err(
            "more than one .kicad_pcb file: name each under \"boards\" in project.json".into(),
        );
    }
    Ok(vec![(String::new(), parse(file)?)])
}

/// Fills in what a board file cannot say, as long as there is only one sensible answer: which chip
/// the program is for, and where power comes in. Answers whether the board has to be opened again.
pub fn complete(session: &Session, files: &mut Files) -> Result<bool, String> {
    let at = files.iter().position(|file| {
        serde_json::from_slice::<Value>(&file.1).is_ok_and(|value| is_settings(&value))
    });
    let mut settings = at.map_or_else(
        || json!({}),
        |at| serde_json::from_slice(&files[at].1).unwrap_or_default(),
    );
    let before = settings.clone();
    if settings["board"].is_null() {
        let name = files.iter().map(|file| &file.0);
        settings["board"] = json!(name.clone().find(|name| name.ends_with(".kicad_pcb")));
    }
    if settings["firmware"].is_null() {
        if let Some((chip, program)) = only_program(session, files)? {
            settings["firmware"] = json!({ chip: program });
        }
    }
    if settings["power"].is_null() && !has_supply(session) {
        // A cell on a cable is a connector on the board. Its reference says what plugs into it.
        let cell = open_cells(session).find(|cell| settings["parts"][cell].is_null());
        if let Some(cell) = cell {
            settings["parts"][cell] = json!({ "kind": "battery" });
        } else if let Some((net, volts)) = rail(&nets(session, "")) {
            let usb = net.to_uppercase().contains("BUS") || net.to_uppercase().contains("USB");
            let kind = if usb { "laptop" } else { "bench" };
            settings["power"] = json!([{ "net": net, "volts": volts, "type": kind }]);
        }
    }
    if settings == before {
        return Ok(false);
    }
    let again = settings["power"] != before["power"] || settings["parts"] != before["parts"];
    let bytes = settings.to_string().into_bytes();
    match at {
        Some(at) => files[at].1 = bytes,
        None => files.push(("project.json".into(), bytes)),
    }
    Ok(again)
}

/// As the board engine recognises its settings among other JSON files.
fn is_settings(value: &Value) -> bool {
    ["board", "boards", "parts", "power", "rules"]
        .iter()
        .any(|key| !value[*key].is_null())
}

fn only_program(session: &Session, files: &Files) -> Result<Option<(String, String)>, String> {
    let ends = [".bin", ".elf", ".uf2", ".hex"];
    let programs: Vec<_> = files
        .iter()
        .map(|file| &file.0)
        .filter(|name| ends.iter().any(|end| name.to_lowercase().ends_with(end)))
        .collect();
    let chips = chips(session);
    match (&programs[..], &chips[..]) {
        ([], _) => Ok(None),
        ([program], [chip]) => Ok(Some((chip.clone(), program.to_string()))),
        ([_], []) => Err("this board has no chip that can run a program here".into()),
        ([_], _) => Err(format!(
            "several chips could run this program: {}. Name one in project.json: {{\"firmware\": {{\"{}\": \"{}\"}}}}",
            chips.join(", "), chips[0], programs[0],
        )),
        _ => Err("more than one program: give only one, or say in project.json which chip runs which".into()),
    }
}

fn chips(session: &Session) -> Vec<String> {
    let board = &session.board;
    let parts = board.design.parts.iter().zip(&board.placed);
    parts
        .filter(|(_, placed)| {
            let script = |spec: &board::parts::Spec| spec.text("chip", "") == "script";
            placed.status == Status::Chip && !placed.spec.as_ref().is_some_and(script)
        })
        .map(|(part, _)| part.id.clone())
        .collect()
}

/// A battery or supply on the board itself. The sockets inside of modules are not plugged in.
fn has_supply(session: &Session) -> bool {
    session.board.placed.iter().any(|placed| {
        placed.spec.as_ref().is_some_and(|spec| {
            matches!(spec.kind.as_str(), "battery" | "source")
                && spec.text("plugged", "1") != "0"
                && placed.status == Status::Simulated
        })
    })
}

/// Reference BT is a battery in IEEE 315.
fn open_cells(session: &Session) -> impl Iterator<Item = String> + '_ {
    let board = &session.board;
    let parts = board.design.parts.iter().zip(&board.placed);
    parts
        .filter(|(part, placed)| {
            let number = part.id.strip_prefix("BT").unwrap_or_default();
            placed.status == Status::Open && number.parse::<u32>().is_ok()
        })
        .map(|(part, _)| part.id.clone())
}

fn nets(session: &Session, prefix: &str) -> Vec<String> {
    let nodes = session.board.design.nodes.iter();
    let mut names: Vec<_> = nodes
        .filter(|node| node.pins > 0)
        .filter_map(|node| Some((node.name.as_str(), node.name.strip_prefix(prefix)?)))
        .filter(|(_, own)| !own.is_empty() && !own.starts_with("Net-("))
        .filter(|(_, own)| !own.starts_with("unconnected-") && !own.contains(['#', '@', '.']))
        .map(|(name, _)| name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Where the power most likely comes in: USB, or else the rail with the highest voltage in its name.
fn rail(nets: &[String]) -> Option<(String, f64)> {
    let volts = |net: &String| {
        let name = net.trim_start_matches(['/', '+']).to_uppercase();
        if matches!(name.as_str(), "VBUS" | "VUSB" | "USB_VBUS") {
            return Some((1, 5.0));
        }
        // 5V, 3V3, 3.3V
        let (whole, part) = name.split_once('V')?;
        let number = match part {
            "" => whole.parse(),
            digits if digits.bytes().all(|byte| byte.is_ascii_digit()) => {
                format!("{whole}.{digits}").parse()
            }
            _ => return None,
        };
        number.ok().map(|volts: f64| (0, volts))
    };
    nets.iter()
        .filter_map(|net| volts(net).map(|key| (net, key)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(net, (_, volts))| (net.clone(), volts))
}

/// Everything the page needs to draw one board, in mm. Paths are in the language of SVG. `name`
/// is that of the board among several, and empty for a single one; names of parts and nets
/// get it in front, as the session has them.
pub fn look(name: &str, board: &Board, session: &Session, files: &Files) -> Value {
    let prefix = if name.is_empty() {
        String::new()
    } else {
        format!("{name}.")
    };
    let net = |net: &str| {
        if prefix.is_empty() || net.is_empty() {
            net.to_string()
        } else {
            format!("{prefix}{}", net.trim_start_matches('/'))
        }
    };
    let settings = files
        .iter()
        .filter_map(|file| serde_json::from_slice::<Value>(&file.1).ok())
        .find(is_settings);
    let mut parts: Vec<Value> = Vec::new();
    for (index, footprint) in board.footprints.iter().enumerate() {
        let mut edge = Extent::default();
        let mut pads = Vec::new();
        for pad in board.pads.iter().filter(|pad| pad.footprint == index) {
            for area in &pad.copper {
                if area.layers & (1 | 1 << BACK) == 0 {
                    continue;
                }
                edge.add(&area.shape);
                let mut value = path(&area.shape);
                value["name"] = json!(pad.number);
                value["function"] = json!(pad.function);
                value["net"] = json!(net(&board.nets[pad.net]));
                value["front"] = json!(area.layers & 1 != 0);
                value["back"] = json!(area.layers & 1 << BACK != 0);
                if let Some((width, height)) = pad.drill {
                    value["hole"] = json!(mm(width.min(height)));
                }
                pads.push(value);
            }
        }
        if pads.is_empty() {
            continue;
        }
        parts.push(json!({
            "id": format!("{prefix}{}", footprint.reference()),
            "value": footprint.value(),
            "footprint": footprint.name,
            "back": footprint.back,
            "at": [mm(footprint.position.x), mm(footprint.position.y)],
            "angle": footprint.angle,
            // Its name stands on the silkscreen.
            "named": board.texts.iter().any(|text| text.names == Some(index)),
            "box": edge.value(),
            "pads": pads,
        }));
    }
    let mut edge = Extent::default();
    board.edges.iter().for_each(|shape| edge.add(shape));
    if board.edges.is_empty() {
        let pads = board.pads.iter().flat_map(|pad| &pad.copper);
        let tracks = board.tracks.iter().map(|track| &track.copper);
        pads.chain(tracks).for_each(|area| edge.add(&area.shape));
    }
    let holes = board.pads.iter().filter_map(|pad| {
        let (width, height) = pad.drill?;
        Some((pad.position, width.min(height)))
    });
    let round = |(at, size): (copper::Point, i64)| json!([mm(at.x), mm(at.y), mm(size)]);
    // Copper drawn with a net, such as the plates that a finger touches.
    let areas = board.drawings.iter().filter(|drawing| drawing.net != 0);
    let areas = areas
        .filter(|drawing| drawing.copper.shape.outline().2)
        .map(|drawing| {
            let mut value = path(&drawing.copper.shape);
            value["net"] = json!(net(&board.nets[drawing.net]));
            value["back"] = json!(drawing.copper.layers & 1 << BACK != 0);
            value
        });
    json!({
        "box": edge.value(),
        "edges": board.edges.iter().map(|shape| path(shape)["d"].clone()).collect::<Vec<_>>(),
        "front": layer(board, 0),
        "back": layer(board, BACK),
        "holes": holes.map(round).collect::<Vec<_>>(),
        "vias": board.vias.iter().map(|via| round((via.position, via.drill))).collect::<Vec<_>>(),
        "areas": areas.collect::<Vec<_>>(),
        "parts": parts,
        "nets": nets(session, &prefix),
        "chips": chips(session).into_iter().filter(|chip| chip.starts_with(&prefix)).collect::<Vec<_>>(),
        "settings": settings,
        "cut_off_at": board.cut_off_at,
    })
}

/// Fills, and the lines of one layer by their width.
fn layer(board: &Board, layer: u8) -> Value {
    let here = |area: &copper::Area| area.layers & 1 << layer != 0;
    let mut fills = String::new();
    for fill in board.fills.iter().filter(|fill| here(&fill.copper)) {
        draw(&mut fills, &fill.copper.shape);
    }
    let vias = board.vias.iter().flat_map(|via| &via.copper);
    let lines = board
        .tracks
        .iter()
        .map(|track| &track.copper)
        .chain(vias)
        .chain(board.drawings.iter().map(|drawing| &drawing.copper))
        .filter(|area| here(area));
    let mut widths = Map::new();
    for area in lines {
        let (_, radius, filled) = area.shape.outline();
        if filled {
            draw(&mut fills, &area.shape);
            continue;
        }
        let entry = widths
            .entry(mm(2 * radius).to_string())
            .or_insert_with(|| json!(""));
        let mut text = entry.as_str().unwrap_or_default().to_string();
        draw(&mut text, &area.shape);
        *entry = json!(text);
    }
    json!({ "fills": fills, "lines": widths, "silk": silk(board, layer == BACK) })
}

fn silk(board: &Board, back: bool) -> Value {
    let mut fills = String::new();
    let mut widths = std::collections::BTreeMap::<String, String>::new();
    for (_, shape) in board.silk.iter().filter(|drawn| drawn.0 == back) {
        let (_, radius, filled) = shape.outline();
        if filled {
            draw(&mut fills, shape);
        } else {
            draw(widths.entry(mm(2 * radius).to_string()).or_default(), shape);
        }
    }
    let texts = board
        .texts
        .iter()
        .filter(|text| text.back == back)
        .map(|text| {
            json!([
                text.words,
                mm(text.at.x),
                mm(text.at.y),
                text.angle,
                mm(text.size),
                text.justify.0,
                text.justify.1
            ])
        });
    json!({ "fills": fills, "lines": widths, "texts": texts.collect::<Vec<_>>() })
}

/// Hundredths of a millimetre are finer than a pixel.
fn mm(nanometres: i64) -> f64 {
    (nanometres as f64 / 1e4).round() / 100.0
}

fn path(shape: &Shape) -> Value {
    let (_, radius, filled) = shape.outline();
    let mut text = String::new();
    draw(&mut text, shape);
    json!({ "d": text, "width": mm(2 * radius), "filled": filled })
}

fn draw(text: &mut String, shape: &Shape) {
    let (points, _, filled) = shape.outline();
    let mut last = None;
    for point in points {
        let place = (mm(point.x), mm(point.y));
        if last == Some(place) {
            continue;
        }
        let letter = if last.is_none() { 'M' } else { 'L' };
        let _ = write!(text, "{letter}{} {}", place.0, place.1);
        last = Some(place);
    }
    // A dot is a line of no length with round ends.
    text.push_str(if filled {
        "Z"
    } else if points.len() == 1 {
        "h0"
    } else {
        ""
    });
}

/// The rectangle around some shapes.
#[derive(Default)]
struct Extent(Option<[i64; 4]>);

impl Extent {
    fn add(&mut self, shape: &Shape) {
        let (min, max) = (shape.min(), shape.max());
        let [x1, y1, x2, y2] = self.0.unwrap_or([min.x, min.y, max.x, max.y]);
        self.0 = Some([x1.min(min.x), y1.min(min.y), x2.max(max.x), y2.max(max.y)]);
    }

    fn value(&self) -> Value {
        let [x1, y1, x2, y2] = self.0.unwrap_or_default();
        json!([mm(x1), mm(y1), mm(x2 - x1), mm(y2 - y1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_comes_in_at_usb_or_the_highest_rail() {
        let rail = |names: &[&str]| {
            rail(
                &names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(rail(&["+12V", "VBUS", "GND"]), Some(("VBUS".into(), 5.0)));
        assert_eq!(rail(&["+3V3", "/5V", "GND"]), Some(("/5V".into(), 5.0)));
        assert_eq!(rail(&["3.3V", "SDA"]), Some(("3.3V".into(), 3.3)));
        assert_eq!(
            rail(&["+3V3", "V", "VCC", "LV1"]),
            Some(("+3V3".into(), 3.3))
        );
        assert_eq!(rail(&["VCC", "GND"]), None);
    }
}
