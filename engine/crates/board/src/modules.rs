//! Modules: one part on the board that is a small circuit itself. Their
//! circuits are text in `parts/modules.txt` and take part in the simulation
//! like everything else, so a finding can point at the regulator inside.

use crate::design::{Design, NodeId, Part, Pin, pin_words};
use crate::parts::Table;
use std::collections::BTreeMap;

/// A part inside a module.
#[derive(Clone, Debug, Default)]
struct Inner {
    id: String,
    symbol: String,
    value: String,
    /// Pin and net.
    pins: Vec<(String, String)>,
    settings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Module {
    pub(crate) name: String,
    pub(crate) source: String,
    /// Other names of its nets, and nets by pad number.
    names: Vec<(String, String)>,
    pads: BTreeMap<String, String>,
    parts: Vec<Inner>,
}

/// All modules with the table that recognises them; the kind of a rule in it
/// is the number of the module.
pub(crate) struct Modules {
    list: Vec<Module>,
    table: Table,
}

/// Letters and digits only, but `B+` and `B-` stay two pins.
fn canonical(name: &str) -> String {
    let sign = if name.ends_with('+') {
        "P"
    } else if name.ends_with('-') {
        "N"
    } else {
        ""
    };
    let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    letters.to_ascii_uppercase() + sign
}

/// `GPIO4`, `IO4`, `GP4` and `4` all become `IO4`.
fn gpio(name: &str) -> Option<String> {
    let digits = ["GPIO", "IO", "GP"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    digits.parse::<u8>().ok().map(|number| format!("IO{number}"))
}

impl Inner {
    fn parse(text: &str) -> Option<Inner> {
        let mut words = text.split_whitespace();
        let mut part = Inner {
            id: words.next()?.into(),
            symbol: words.next()?.into(),
            value: words.next()?.into(),
            ..Inner::default()
        };
        for word in words {
            if let Some((pin, net)) = word.split_once('=') {
                part.pins.push((pin.into(), net.into()));
            } else {
                let (name, value) = word.split_once(':')?;
                part.settings.push(format!("{name}={value}"));
            }
        }
        Some(part)
    }
}

impl Modules {
    pub(crate) fn standard() -> Modules {
        let mut modules = Modules {
            list: Vec::new(),
            table: Table::default(),
        };
        modules
            .add(include_str!("parts/modules.txt"), false)
            .expect("built-in modules");
        modules
    }

    /// Whether a line of a project's rules belongs to a module.
    pub(crate) fn owns(line: &str) -> bool {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line, ""));
        matches!(word, "module" | "net" | "pads" | "part") && !rest.trim_start().starts_with('|')
    }

    /// Takes in more modules; with `first` they win over those that are there.
    fn add(&mut self, text: &str, first: bool) -> Result<(), String> {
        let modules = self;
        let mut rules = String::new();
        for (index, line) in text.lines().enumerate() {
            let bad = |what: &str| format!("modules, line {}: {what}", index + 1);
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (word, rest) = line.split_once(' ').ok_or_else(|| bad("too short"))?;
            if word == "module" {
                let columns: Vec<&str> = rest.split('|').map(str::trim).collect();
                let [name, patterns, source] = columns[..] else {
                    return Err(bad("expected `module name | patterns | source`"));
                };
                let rule = format!("{} | {name} {patterns}", modules.list.len());
                rules += &rule;
                rules.push('\n');
                modules.list.push(Module {
                    name: name.into(),
                    source: source.into(),
                    ..Module::default()
                });
                continue;
            }
            let module = modules.list.last_mut().ok_or_else(|| bad("belongs to no module"))?;
            match word {
                "net" => {
                    let (net, names) = rest.split_once('=').ok_or_else(|| bad("expected `net name = names`"))?;
                    let names = names.split_whitespace();
                    module
                        .names
                        .extend(names.map(|name| (canonical(name), net.trim().to_string())));
                }
                "pads" => {
                    let pads = rest.split_whitespace().filter_map(|word| word.split_once('='));
                    module.pads.extend(pads.map(|(pad, net)| (pad.into(), net.into())));
                }
                "part" => {
                    let part = Inner::parse(rest).ok_or_else(|| bad("expected `part id symbol value pin=net`"))?;
                    module.parts.push(part);
                }
                _ => return Err(bad("unknown word")),
            }
        }
        modules.table.add(&rules, first)
    }

    /// The module that a part is, or that the project file says it is.
    fn find(&self, part: &Part, kind: Option<&str>) -> Option<&Module> {
        let mut part = match kind {
            Some(kind) => Part {
                value: kind.into(),
                ..Part::default()
            },
            None => part.clone(),
        };
        let number = self.table.find(&mut part)?.kind;
        self.list.get(number.parse::<usize>().ok()?)
    }
}

impl Module {
    fn has_net(&self, net: &str) -> bool {
        self.parts
            .iter()
            .any(|part| part.pins.iter().any(|(_, name)| name == net))
    }

    /// The net behind a pin of the module.
    fn net(&self, pin: &Pin) -> Option<String> {
        let known = |name: &str| {
            let name = canonical(name);
            self.names
                .iter()
                .find(|(other, _)| *other == name)
                .map(|(_, net)| net.clone())
                .or_else(|| gpio(&name).filter(|net| self.has_net(net)))
        };
        let named = pin.function != pin.given
            && !pin.function.is_empty()
            && pin.function != "~"
            && pin.function != pin.number
            && !pin.function.starts_with("Pin_");
        let name = if named {
            &pin.function
        } else if pin.number.parse::<u32>().is_err() {
            // A pad may be called `5V` or `GPIO4` instead of having a number.
            &pin.number
        } else {
            let pad = self.pads.get(&pin.number).cloned();
            return pad.or_else(|| known(&pin.given));
        };
        // One of several names will do: `GPIO8/SDA`, `GPIO20_RX`.
        known(name).or_else(|| {
            pin_words(name)
                .iter()
                .find_map(|word| known(word).or_else(|| known(word.split('_').next()?)))
        })
    }

    /// Puts the circuit of the module into the design, around the pins of `part`.
    fn insert(&self, design: &mut Design, part: usize, notes: &mut Vec<String>) {
        let id = design.parts[part].id.clone();
        let mut nodes = BTreeMap::<String, NodeId>::new();
        let mut joints = Vec::new();
        for pin in design.parts[part].pins.clone() {
            let Some(net) = self.net(&pin) else {
                notes.push(format!("{id}: the module {} has no pin {}", self.name, pin.number));
                continue;
            };
            let node = *nodes.entry(net.clone()).or_insert(pin.node);
            if node != pin.node {
                joints.push((net, pin, node));
            }
        }
        for net in self
            .parts
            .iter()
            .flat_map(|inner| inner.pins.iter().map(|(_, net)| net))
        {
            if !nodes.contains_key(net) {
                let node = design.fresh_node();
                design.nodes[node].name = format!("{id}.{net}");
                design.nodes[node].pins = 1;
                nodes.insert(net.clone(), node);
            }
        }
        // Several pads of one net are joined by the module's own copper.
        // Assumed: 10 mohm from pad to pad.
        for (net, pin, node) in joints {
            design.parts.push(Part {
                id: format!("{id}.{net}{}", pin.number),
                value: "10m".into(),
                symbol: "Device:R".into(),
                pins: [("1", pin.node), ("2", node)]
                    .map(|(number, node)| Pin {
                        number: number.into(),
                        node,
                        ..Pin::default()
                    })
                    .into(),
                inside: Some(part),
                ..Part::default()
            });
        }
        for inner in &self.parts {
            let pins = inner.pins.iter().map(|(pin, net)| Pin {
                number: pin.clone(),
                function: if pin.parse::<u32>().is_err() {
                    pin.clone()
                } else {
                    String::new()
                },
                node: nodes[net],
                ..Pin::default()
            });
            let mut fields = BTreeMap::new();
            if !inner.settings.is_empty() {
                fields.insert("Sim.Params".to_string(), inner.settings.join(","));
            }
            design.parts.push(Part {
                id: format!("{id}.{}", inner.id),
                value: inner.value.clone(),
                symbol: inner.symbol.clone(),
                fields,
                pins: pins.collect(),
                inside: Some(part),
                ..Part::default()
            });
        }
    }
}

/// Puts the circuit of every module into the design. `kind` names the module
/// of a part in the project file. Returns the modules by part.
pub(crate) fn expand(
    design: &mut Design,
    kind: &dyn Fn(&str) -> Option<String>,
    own: &str,
    notes: &mut Vec<String>,
) -> Result<BTreeMap<usize, Module>, String> {
    let mut modules = Modules::standard();
    modules.add(own, true)?;
    let mut expanded = BTreeMap::new();
    for part in 0..design.parts.len() {
        if design.parts[part].dnp {
            continue;
        }
        let kind = kind(&design.parts[part].id);
        if let Some(module) = modules.find(&design.parts[part], kind.as_deref()) {
            module.insert(design, part, notes);
            expanded.insert(part, module.clone());
        }
    }
    Ok(expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_by_name_and_by_number() {
        let modules = Modules::standard();
        let module = |value: &str| modules.list.iter().find(|module| module.name == value).unwrap();
        let net = |name: &str, number: &str, function: &str| {
            module(name)
                .net(&Pin {
                    number: number.into(),
                    function: function.into(),
                    ..Pin::default()
                })
                .unwrap_or_default()
        };
        assert_eq!(net("TP4056-Module", "4", "B+"), "BP");
        assert_eq!(net("TP4056-Module", "5", "B-"), "BM");
        assert_eq!(net("ESP32-C3-SuperMini", "13", ""), "IO8");
        assert_eq!(net("ESP32-C3-SuperMini", "99", "GPIO20_RX"), "IO20");
        assert_eq!(net("PAM8403-Module", "7", "Pin_7"), "5V");
        assert_eq!(net("PAM8403-Module", "5", "Pin_5"), "");
    }
}
