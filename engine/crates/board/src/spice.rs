//! SPICE models in the words of our own part rules: a `.model` becomes a rule, a `.subckt` a
//! module (see `parts/rules.txt` and `parts/modules.txt`). The result is text that belongs into
//! `rules` of the project file. What has no counterpart here is named, never dropped in silence,
//! and a subcircuit with such an element is left out as a whole: half a circuit would be wrong.
//!
//! Meaning and defaults of the parameters: ngspice manual, chapters on the devices.

use std::collections::BTreeMap;
use std::fmt::Write;

/// Subcircuits inside subcircuits, at most. Own choice; deeper means that one contains itself.
const DEEPEST: usize = 10;

/// An Early voltage or a knee current so large that it says nothing.
const WITHOUT: f64 = 1e30;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Converted {
    /// Rules and modules.
    pub rules: String,
    /// The names that parts can now have.
    pub names: Vec<String>,
    /// Line of the SPICE file, and what of it is not taken over or needs a look.
    pub notes: Vec<(usize, String)>,
}

/// A line with its continuations, split into words. `=` is a word of its own.
#[derive(Clone, Debug)]
struct Line {
    number: usize,
    words: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Diode,
    Bipolar,
    Mosfet,
}

/// A `.model` with the parameters of its rule.
#[derive(Clone, Debug)]
struct Model {
    kind: Kind,
    params: BTreeMap<&'static str, f64>,
    p: bool,
}

#[derive(Clone, Debug)]
struct Subcircuit {
    line: usize,
    name: String,
    nodes: Vec<String>,
    lines: Vec<Line>,
    models: BTreeMap<String, Model>,
    /// Why it cannot be used, if that is known already.
    trouble: Option<(usize, String)>,
}

type Trouble = (usize, String);

/// A number as SPICE writes it: `4.7k`, `1MEG`, `100nF`. Letters after the scale say nothing.
fn number(text: &str) -> Option<f64> {
    let end = (1..=text.len())
        .rev()
        .filter(|&end| text.is_char_boundary(end))
        .find(|&end| {
            text[..end].ends_with(|c: char| c.is_ascii_digit() || c == '.') && text[..end].parse::<f64>().is_ok()
        })?;
    let unit = text[end..].to_ascii_lowercase();
    if !unit.chars().all(|c| c.is_alphabetic()) {
        return None;
    }
    let power = match unit.as_bytes() {
        [b'm', b'e', b'g', ..] => 6,
        [b'm', b'i', b'l', ..] => return Some(text[..end].parse::<f64>().ok()? * 25.4e-6),
        [b't', ..] => 12,
        [b'g', ..] => 9,
        [b'k', ..] => 3,
        [b'm', ..] => -3,
        [b'u', ..] => -6,
        [b'n', ..] => -9,
        [b'p', ..] => -12,
        [b'f', ..] => -15,
        _ => 0,
    };
    // Read as one number, so that `100u` is exactly `1e-4`.
    match text[..end].contains(['e', 'E']) {
        true => Some(text[..end].parse::<f64>().ok()? * 10f64.powi(power)),
        false => format!("{}e{power}", &text[..end]).parse().ok(),
    }
}

/// A name that may stand in a rule.
fn plain(name: &str) -> String {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '+');
    name.chars().map(|c| if fits(c) { c } else { '_' }).collect()
}

fn lines(text: &str) -> Vec<Line> {
    let mut joined: Vec<(usize, String)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.split(';').next().unwrap_or("").trim();
        let line = line.split(" $ ").next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('*') || line.starts_with('$') {
            continue;
        }
        match (line.strip_prefix('+'), joined.last_mut()) {
            (Some(more), Some((_, before))) => {
                before.push(' ');
                before.push_str(more);
            }
            _ => joined.push((index + 1, line.into())),
        }
    }
    joined
        .into_iter()
        .map(|(number, line)| Line {
            number,
            words: line
                .replace(['(', ')', ','], " ")
                .replace('=', " = ")
                .split_whitespace()
                .map(String::from)
                .collect(),
        })
        .collect()
}

/// Splits the words into those before the first `name = value` and the pairs, names in capitals.
/// A word between pairs that belongs to none, such as `pchan`, gets an empty value.
fn pairs(words: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let mut alone = Vec::new();
    let mut pairs = Vec::new();
    let mut k = 0;
    while k < words.len() {
        if words.get(k + 1).is_some_and(|word| word == "=") {
            let value = words.get(k + 2).cloned().unwrap_or_default();
            pairs.push((words[k].to_ascii_uppercase(), value));
            k += 3;
        } else {
            if pairs.is_empty() {
                alone.push(words[k].clone());
            } else {
                pairs.push((words[k].to_ascii_uppercase(), String::new()));
            }
            k += 1;
        }
    }
    (alone, pairs)
}

impl Model {
    /// Reads `.model NAME TYPE name = value ...`.
    fn read(line: &Line, notes: &mut Vec<(usize, String)>) -> Result<(String, Model), Trouble> {
        let bad = |what: String| (line.number, what);
        let [_, name, kind, rest @ ..] = &line.words[..] else {
            return Err(bad(".model needs a name and a type".into()));
        };
        let (flags, pairs) = pairs(rest);
        let mut vertical = false;
        let (kind, mut p) = match kind.to_ascii_uppercase().as_str() {
            "D" => (Kind::Diode, false),
            "NPN" => (Kind::Bipolar, false),
            "PNP" => (Kind::Bipolar, true),
            "NMOS" => (Kind::Mosfet, false),
            "PMOS" => (Kind::Mosfet, true),
            "VDMOS" | "VDMOSN" | "VDMOSP" => {
                vertical = true;
                (Kind::Mosfet, kind.eq_ignore_ascii_case("VDMOSP"))
            }
            other => return Err(bad(format!("{name}: a model of type {other} has no counterpart here"))),
        };
        // Name in SPICE, name in the rule, default.
        let known: &[(&str, &'static str, Option<f64>)] = match kind {
            Kind::Diode => &[
                ("IS", "is", Some(1e-14)),
                ("N", "n", Some(1.0)),
                ("RS", "rs", None),
                ("BV", "bv", None),
                ("IBV", "ibv", None),
            ],
            Kind::Bipolar => &[
                ("IS", "is", Some(1e-16)),
                ("BF", "bf", Some(100.0)),
                ("BR", "br", Some(1.0)),
                ("VAF", "vaf", None),
                ("VA", "vaf", None),
                ("IKF", "ikf", None),
                ("IK", "ikf", None),
                ("RB", "rb", None),
                ("RC", "rc", None),
                ("RE", "re", None),
            ],
            Kind::Mosfet => &[
                ("VTO", "vt", Some(0.0)),
                ("VTH0", "vt", None),
                ("KP", "kp", None),
                ("LAMBDA", "lambda", None),
                ("RD", "rd", None),
                ("RS", "rs", None),
                ("IS", "bis", Some(1e-14)),
                ("N", "bn", Some(1.0)),
                ("RB", "brs", None),
                ("BV", "bbv", None),
                ("IBV", "bibv", None),
            ],
        };
        let mut params: BTreeMap<_, _> = known
            .iter()
            .filter_map(|&(_, name, default)| Some((name, default?)))
            .collect();
        if kind == Kind::Mosfet {
            // Level 1 and the vertical transistor have different ones.
            params.insert("kp", if vertical { 1.0 } else { 2e-5 });
        }
        let mut unused = Vec::new();
        for (key, value) in flags
            .iter()
            .map(|flag| (flag.to_ascii_uppercase(), ""))
            .chain(pairs.iter().map(|(key, value)| (key.clone(), value.as_str())))
        {
            match key.as_str() {
                "PCHAN" => p = true,
                "NCHAN" => {}
                // What the makers of the part write for people.
                "MFG" | "TYPE" | "VCEO" | "ICRATING" | "IAVE" | "VPK" | "VDS" | "RON" | "QG" => {}
                "LEVEL" if kind == Kind::Mosfet && number(value) != Some(1.0) => {
                    return Err(bad(format!(
                        "{name}: MOSFET model of level {value}, only level 1 and VDMOS fit"
                    )));
                }
                "LEVEL" => {}
                _ => match known.iter().find(|(spice, ..)| *spice == key) {
                    Some(&(_, own, _)) => {
                        let value = number(value)
                            .filter(|value| value.is_finite())
                            .ok_or_else(|| bad(format!("{name}: {key} is not a number: {value}")))?;
                        params.insert(own, value);
                    }
                    None => unused.push(key),
                },
            }
        }
        // Zero stands for "without" in these.
        for own in ["vaf", "ikf", "bv", "bbv", "rs", "rb", "rc", "re", "rd", "brs", "lambda"] {
            if params.get(own) == Some(&0.0) {
                params.remove(own);
            }
        }
        for own in ["bv", "bbv"] {
            params.entry(own).and_modify(|volts| *volts = volts.abs());
        }
        // Our rules assume more than SPICE where nothing is said.
        match kind {
            Kind::Diode => {
                let reverse = params.get("bv").copied().unwrap_or(0.0);
                params.insert("vr", reverse);
            }
            Kind::Bipolar => {
                params.entry("vaf").or_insert(WITHOUT);
                params.entry("ikf").or_insert(WITHOUT);
            }
            Kind::Mosfet => {}
        }
        let positive = |own: &str| params.get(own).is_none_or(|&value| value > 0.0);
        if let Some(own) = ["is", "n", "bf", "br", "kp", "bis", "bn"]
            .iter()
            .find(|own| !positive(own))
        {
            return Err(bad(format!("{name}: {} must be above zero", own.to_uppercase())));
        }
        if !unused.is_empty() {
            unused.sort();
            unused.dedup();
            notes.push((line.number, format!("{name}: not used: {}", unused.join(" "))));
        }
        Ok((name.clone(), Model { kind, params, p }))
    }

    /// `count` of them side by side.
    fn times(&self, count: f64) -> Model {
        let mut model = self.clone();
        for (own, value) in &mut model.params {
            match *own {
                "is" | "bis" | "ikf" | "kp" | "ibv" | "bibv" => *value *= count,
                "rs" | "rb" | "rc" | "re" | "rd" | "brs" => *value /= count,
                _ => {}
            }
        }
        model
    }

    fn rule(&self, name: &str, line: usize) -> String {
        let (kind, polarity) = match self.kind {
            Kind::Diode => ("diode", ""),
            Kind::Bipolar => ("bjt", if self.p { "type=pnp " } else { "type=npn " }),
            Kind::Mosfet => ("mos", if self.p { "type=p " } else { "type=n " }),
        };
        let params: Vec<_> = self
            .params
            .iter()
            .map(|(own, value)| format!("{own}={value:e}"))
            .collect();
        format!(
            "{kind} | {name} | {polarity}{} | | SPICE model, line {line}\n",
            params.join(" ")
        )
    }
}

impl Subcircuit {
    fn read(head: &Line) -> Result<Subcircuit, Trouble> {
        let words = head.words.get(1..).unwrap_or(&[]);
        let (alone, pairs) = pairs(words);
        let alone: Vec<_> = alone
            .into_iter()
            .filter(|word| !word.eq_ignore_ascii_case("params:"))
            .collect();
        let [name, nodes @ ..] = &alone[..] else {
            return Err((head.number, ".subckt needs a name".into()));
        };
        let trouble = if !pairs.is_empty() {
            Some((head.number, "has parameters of its own".to_string()))
        } else if nodes.is_empty() {
            Some((head.number, "has no pins".to_string()))
        } else {
            None
        };
        Ok(Subcircuit {
            line: head.number,
            name: name.clone(),
            nodes: nodes.iter().map(|node| net(node)).collect(),
            lines: Vec::new(),
            models: BTreeMap::new(),
            trouble,
        })
    }
}

/// Nets have the same name in small letters and capitals.
fn net(name: &str) -> String {
    plain(name).to_ascii_uppercase()
}

/// What is needed to write one module.
struct Writer<'a> {
    models: &'a BTreeMap<String, Model>,
    subcircuits: &'a [Subcircuit],
    parts: String,
    rules: String,
    notes: Vec<(usize, String)>,
    /// Name of the module; its own models are called after it.
    name: String,
}

impl Writer<'_> {
    fn part(&mut self, id: &str, symbol: &str, value: &str, pins: &[(&str, &String)]) {
        write!(self.parts, "  part {id} {symbol} {value}").unwrap();
        for (pin, net) in pins {
            write!(self.parts, " {pin}={net}").unwrap();
        }
        self.parts.push('\n');
    }

    /// Writes the elements of `circuit`; `before` is put before their names and the inner nets.
    fn write(
        &mut self,
        circuit: &Subcircuit,
        before: &str,
        outside: &BTreeMap<String, String>,
        depth: usize,
    ) -> Result<(), Trouble> {
        if let Some((line, what)) = &circuit.trouble {
            return Err((*line, what.clone()));
        }
        for line in &circuit.lines {
            let id = format!("{before}{}", net(&line.words[0]));
            let bad = |what: String| (line.number, what);
            let node = |name: &String| {
                let name = net(name);
                match outside.get(&name) {
                    Some(net) => Ok(net.clone()),
                    None if name == "0" || name == "GND" => Err(bad(format!(
                        "{id} uses the ground of the whole circuit, which is no pin of it"
                    ))),
                    None => Ok(format!("{before}{name}")),
                }
            };
            let (words, pairs) = pairs(&line.words[1..]);
            let letter = line.words[0].chars().next().unwrap_or(' ').to_ascii_uppercase();
            match letter {
                'R' | 'C' | 'L' => {
                    let [a, b, value, ..] = &words[..] else {
                        return Err(bad(format!("{id} needs two nets and a value")));
                    };
                    let value = number(value)
                        .filter(|value| *value > 0.0 && value.is_finite())
                        .ok_or_else(|| bad(format!("{id}: the value is no number above zero: {value}")))?;
                    if words.len() > 3 || !pairs.is_empty() {
                        self.notes.push((line.number, format!("{id}: only its value is used")));
                    }
                    let (a, b) = (node(a)?, node(b)?);
                    self.part(
                        &id,
                        &format!("Device:{letter}"),
                        &format!("{value:e}"),
                        &[("1", &a), ("2", &b)],
                    );
                }
                'V' => {
                    let volts: Vec<&String> = words[2.min(words.len())..]
                        .iter()
                        .filter(|word| !word.eq_ignore_ascii_case("dc"))
                        .collect();
                    let volts = match volts[..] {
                        [] => Some(0.0),
                        [volts] => number(volts),
                        _ => None,
                    };
                    let (Some(volts), [a, b, ..], true) = (volts, &words[..], pairs.is_empty()) else {
                        return Err(bad(format!("{id}: only sources of a constant voltage fit")));
                    };
                    let (a, b) = (node(a)?, node(b)?);
                    let (plus, minus) = if volts < 0.0 { (&b, &a) } else { (&a, &b) };
                    if volts == 0.0 {
                        // Written to measure a current; a wire.
                        self.part(&id, "Device:R", "1e-3", &[("1", plus), ("2", minus)]);
                    } else {
                        let value = format!("{}V", volts.abs());
                        self.part(&id, "Simulation_SPICE:VDC", &value, &[("1", plus), ("2", minus)]);
                    }
                }
                'D' | 'Q' | 'M' => self.transistor(circuit, line, &id, letter, &words, &pairs, &node)?,
                'X' => {
                    let Some((name, nets)) = words.split_last() else {
                        return Err(bad(format!("{id} needs nets and a name")));
                    };
                    let inner = self
                        .subcircuits
                        .iter()
                        .find(|circuit| circuit.name.eq_ignore_ascii_case(name))
                        .ok_or_else(|| bad(format!("{id}: there is no subcircuit {name} in this file")))?;
                    if depth >= DEEPEST {
                        return Err(bad(format!("subcircuits more than {DEEPEST} deep")));
                    }
                    if nets.len() != inner.nodes.len() || !pairs.is_empty() {
                        return Err(bad(format!("{id} does not fit the pins of {name}")));
                    }
                    let nets = nets.iter().map(&node).collect::<Result<Vec<_>, _>>()?;
                    let inside = inner.nodes.iter().cloned().zip(nets).collect();
                    self.write(inner, &format!("{id}_"), &inside, depth + 1)?;
                }
                _ => {
                    return Err(bad(format!(
                        "{id}: an element of type {letter} has no counterpart here"
                    )));
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn transistor(
        &mut self,
        circuit: &Subcircuit,
        line: &Line,
        id: &str,
        letter: char,
        words: &[String],
        pairs: &[(String, String)],
        node: &dyn Fn(&String) -> Result<String, Trouble>,
    ) -> Result<(), Trouble> {
        let bad = |what: String| (line.number, what);
        let find = |name: &String| {
            let name = name.to_ascii_uppercase();
            circuit.models.get(&name).or_else(|| self.models.get(&name))
        };
        let least = if letter == 'D' { 2 } else { 3 };
        let place = (least..words.len())
            .find(|&k| find(&words[k]).is_some())
            .ok_or_else(|| bad(format!("{id}: its model is not in this file or does not fit")))?;
        let model = find(&words[place]).expect("just found").clone();
        let kind = match letter {
            'D' => Kind::Diode,
            'Q' => Kind::Bipolar,
            _ => Kind::Mosfet,
        };
        if model.kind != kind {
            return Err(bad(format!(
                "{id}: {} is a model for another kind of part",
                words[place]
            )));
        }
        let nets = words[..place].iter().map(node).collect::<Result<Vec<_>, _>>()?;
        match (letter, nets.len()) {
            ('D', 2) | ('Q' | 'M', 3) => {}
            ('Q', 4) => self
                .notes
                .push((line.number, format!("{id}: the substrate is not connected"))),
            ('M', 4) if nets[3] == nets[2] => {}
            ('M', 4) => return Err(bad(format!("{id}: its body is not joined to its source"))),
            _ => return Err(bad(format!("{id} has the wrong number of nets"))),
        }
        let mut count = match words.get(place + 1) {
            Some(area) if letter != 'M' => {
                number(area).ok_or_else(|| bad(format!("{id}: the area is no number: {area}")))?
            }
            _ => 1.0,
        };
        // 100 um each if not given.
        let mut sizes = [1e-4, 1e-4];
        for (key, value) in pairs {
            let value = number(value).ok_or_else(|| bad(format!("{id}: {key} is not a number: {value}")))?;
            match key.as_str() {
                "W" if letter == 'M' => sizes[0] = value,
                "L" if letter == 'M' => sizes[1] = value,
                "M" => count *= value,
                "AREA" if letter != 'M' => count *= value,
                _ => self.notes.push((line.number, format!("{id}: not used: {key}"))),
            }
        }
        let shape = sizes[0] / sizes[1];
        if !(count > 0.0 && count.is_finite() && shape > 0.0 && shape.is_finite()) {
            return Err(bad(format!("{id}: its size must be above zero")));
        }
        let mut model = model.times(count);
        if let Some(factor) = model.params.get_mut("kp") {
            *factor *= shape;
        }
        // Each gets a rule of its own: the size belongs to it, and no name can clash.
        let name = format!("{}.{id}", self.name);
        self.rules.push_str(&model.rule(&name, line.number));
        let (symbol, pins): (_, &[&str]) = match (letter, model.p) {
            ('D', _) => ("Device:D", &["A", "K"]),
            ('Q', false) => ("Device:Q_NPN", &["C", "B", "E"]),
            ('Q', true) => ("Device:Q_PNP", &["C", "B", "E"]),
            (_, false) => ("Device:Q_NMOS", &["D", "G", "S"]),
            (_, true) => ("Device:Q_PMOS", &["D", "G", "S"]),
        };
        let pins: Vec<_> = pins.iter().copied().zip(&nets).collect();
        self.part(id, symbol, &name, &pins);
        Ok(())
    }
}

/// Converts the text of a `.lib`, `.mod` or `.sub` file.
pub fn convert(text: &str) -> Converted {
    let mut result = Converted::default();
    let mut models = BTreeMap::new();
    let mut top: Vec<(usize, String, Model)> = Vec::new();
    let mut subcircuits: Vec<Subcircuit> = Vec::new();
    let mut open: Option<Subcircuit> = None;
    for line in lines(text) {
        let word = line
            .words
            .first()
            .map(|word| word.to_ascii_lowercase())
            .unwrap_or_default();
        let note = |what: String| (line.number, what);
        match word.as_str() {
            ".model" => match (Model::read(&line, &mut result.notes), &mut open) {
                (Ok((name, model)), Some(circuit)) => {
                    circuit.models.insert(name.to_ascii_uppercase(), model);
                }
                (Ok((name, model)), None) => {
                    models.insert(name.to_ascii_uppercase(), model.clone());
                    top.push((line.number, name, model));
                }
                (Err(trouble), _) => result.notes.push(trouble),
            },
            ".subckt" => match (&mut open, Subcircuit::read(&line)) {
                (Some(circuit), _) => {
                    circuit.trouble = Some(note("has another .subckt inside".into()));
                }
                (None, Ok(circuit)) => open = Some(circuit),
                (None, Err(trouble)) => result.notes.push(trouble),
            },
            ".ends" => match open.take() {
                Some(circuit) => subcircuits.push(circuit),
                None => result.notes.push(note(".ends without .subckt".into())),
            },
            ".end" => {}
            _ if word.starts_with('.') => match &mut open {
                Some(circuit) => circuit.trouble = Some(note(format!("{word} has no counterpart here"))),
                None => result.notes.push(note(format!("{word} is not used"))),
            },
            _ => match &mut open {
                Some(circuit) => circuit.lines.push(line),
                None => result
                    .notes
                    .push(note(format!("{} stands outside of a .subckt", line.words.join(" ")))),
            },
        }
    }
    if let Some(circuit) = open {
        let what = format!("{}: left out: .subckt without .ends", circuit.name);
        result.notes.push((circuit.line, what));
    }

    for (line, name, model) in &top {
        let name = plain(name);
        result.rules.push_str(&model.rule(&name, *line));
        result.names.push(name);
    }
    for circuit in &subcircuits {
        let mut writer = Writer {
            models: &models,
            subcircuits: &subcircuits,
            parts: String::new(),
            rules: String::new(),
            notes: Vec::new(),
            name: plain(&circuit.name),
        };
        let outside = circuit.nodes.iter().map(|node| (node.clone(), node.clone())).collect();
        match writer.write(circuit, "", &outside, 0) {
            Err((line, what)) => {
                result.notes.push((line, format!("{}: left out: {what}", circuit.name)));
            }
            Ok(()) => {
                let name = writer.name;
                result.rules.push_str(&writer.rules);
                writeln!(
                    result.rules,
                    "module {name} | {name} | SPICE model, line {}",
                    circuit.line
                )
                .unwrap();
                for node in circuit.nodes.iter().filter(|node| node.parse::<u32>().is_err()) {
                    writeln!(result.rules, "  net {node} = {node}").unwrap();
                }
                let order = circuit.nodes.iter().enumerate();
                let pads: Vec<_> = order.map(|(k, node)| format!("{}={node}", k + 1)).collect();
                writeln!(result.rules, "  pads {}", pads.join(" ")).unwrap();
                result.rules.push_str(&writer.parts);
                result.notes.append(&mut writer.notes);
                // A package numbers its pins in its own way, and the file does not say how.
                let what = format!(
                    "{name}: pins in the order of .subckt, compare with the package: {}",
                    pads.join(" ")
                );
                result.notes.push((circuit.line, what));
                result.names.push(name);
            }
        }
    }
    result.notes.sort();
    result
}
