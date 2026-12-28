//! Parts, pins and electrical nodes, from text or from physical copper.

use copper::{Copper, Item};
use std::collections::{BTreeMap, HashMap};

pub type NodeId = usize;

#[derive(Clone, Debug, Default)]
pub struct Design {
    pub parts: Vec<Part>,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub pins: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Part {
    pub id: String,
    pub value: String,
    pub footprint: String,
    pub symbol: String,
    pub fields: BTreeMap<String, String>,
    pub dnp: bool,
    pub pins: Vec<Pin>,
}

#[derive(Clone, Debug, Default)]
pub struct Pin {
    pub number: String,
    pub function: String,
    pub node: NodeId,
}

impl Part {
    pub fn short(&self) -> &str {
        self.id.rsplit('.').next().unwrap_or(&self.id)
    }

    pub fn field(&self, names: &[&str]) -> Option<&str> {
        names
            .iter()
            .find_map(|name| {
                self.fields
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
            })
            .filter(|value| !value.is_empty() && *value != "~")
    }

    pub fn find(&self, names: &str) -> Vec<usize> {
        for wanted in names.split('|') {
            let hits: Vec<_> = self
                .pins
                .iter()
                .enumerate()
                .filter(|(_, pin)| {
                    pin_words(&pin.function).iter().any(|word| {
                        word == wanted || wanted.starts_with("GPIO") && word.split('_').next() == Some(wanted)
                    })
                })
                .map(|(index, _)| index)
                .collect();
            if !hits.is_empty() {
                return hits;
            }
        }
        names
            .split('|')
            .map(|wanted| {
                self.pins
                    .iter()
                    .enumerate()
                    .filter(|(_, pin)| pin.number == wanted)
                    .map(|(index, _)| index)
                    .collect::<Vec<_>>()
            })
            .find(|hits| !hits.is_empty())
            .unwrap_or_default()
    }
}

pub fn pin_words(text: &str) -> Vec<String> {
    let clean = text
        .replace("~{", "")
        .replace("_{", "")
        .replace(['{', '}', '~'], "")
        .to_ascii_uppercase();
    clean
        .split(['/', ' ', '(', ')'])
        .filter(|word| !word.is_empty())
        .map(|word| word.trim_start_matches('#').to_string())
        .collect()
}

impl Design {
    /// One part per line: `R1 10k: 3V3 OUT`, or named pins such as `A=OUT K=GND`.
    pub fn from_text(text: &str) -> Result<Design, String> {
        let mut design = Design::default();
        design.nodes.push(Node::default());
        for (line, text) in text.lines().enumerate() {
            let text = text.split(" //").next().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            let (head, tail) = text
                .split_once(": ")
                .ok_or_else(|| format!("line {}: expected `REF value: nets`", line + 1))?;
            let mut part = Part::default();
            for (index, word) in head.split_whitespace().enumerate() {
                match (index, word.split_once('=')) {
                    (0, _) => part.id = word.into(),
                    (_, Some((key, value))) => {
                        part.fields.insert(key.into(), value.into());
                    }
                    (1, None) => part.value = word.into(),
                    (_, None) if word.contains(':') => part.footprint = word.into(),
                    (_, None) => part.value = format!("{} {word}", part.value),
                }
            }
            part.symbol = part.field(&["Symbol"]).unwrap_or("").into();
            for (index, word) in tail.split_whitespace().enumerate() {
                let (pin, net) = word
                    .split_once('=')
                    .map_or((format!("{}", index + 1), word), |(pin, net)| (pin.into(), net));
                let node = if net == "-" {
                    design.fresh(String::new())
                } else {
                    design.node(net)
                };
                design.nodes[node].pins += 1;
                part.pins.push(Pin {
                    function: if word.contains('=') { pin.clone() } else { String::new() },
                    number: pin,
                    node,
                });
            }
            if part.id.is_empty() {
                return Err(format!("line {}: a part needs a reference", line + 1));
            }
            if design.parts.iter().any(|other| other.id == part.id) {
                return Err(format!("line {}: duplicate part {}", line + 1, part.id));
            }
            design.parts.push(part);
        }
        Ok(design)
    }

    /// Uses touching copper, rather than net labels alone, to join pads.
    pub fn from_copper(board: &copper::Board) -> Design {
        let joined = Copper::new(board).join(&[]);
        let mut design = Design::default();
        design.nodes.push(Node::default());
        let mut islands = HashMap::new();
        for (index, island) in joined.islands.iter().enumerate() {
            let net = island.iter().find_map(|item| match *item {
                Item::Pad(pad) if board.pads[pad].net != 0 => Some(board.pads[pad].net),
                Item::Track(track) if board.tracks[track].net != 0 => Some(board.tracks[track].net),
                Item::Via(via) if board.vias[via].net != 0 => Some(board.vias[via].net),
                Item::Fill(fill) if board.fills[fill].net != 0 => Some(board.fills[fill].net),
                _ => None,
            });
            let name = net.map_or(String::new(), |net| board.nets[net].clone());
            let node = design.fresh(name);
            islands.insert(index, node);
        }
        let mut names = HashMap::<String, usize>::new();
        for node in &mut design.nodes {
            if node.name.is_empty() {
                continue;
            }
            let count = names.entry(node.name.clone()).or_default();
            *count += 1;
            if *count > 1 {
                node.name = format!("{}#{}", node.name, count);
            }
        }
        for (footprint_index, footprint) in board.footprints.iter().enumerate() {
            let mut part = Part {
                id: footprint.reference().into(),
                value: footprint.value().into(),
                footprint: footprint.name.clone(),
                fields: footprint.properties.iter().cloned().collect(),
                ..Part::default()
            };
            part.symbol = part.field(&["Symbol", "Sim.Library", "lib_id"]).unwrap_or("").into();
            for (pad_index, pad) in board
                .pads
                .iter()
                .enumerate()
                .filter(|(_, pad)| pad.footprint == footprint_index)
            {
                let Some((island, _)) = joined
                    .islands
                    .iter()
                    .enumerate()
                    .find(|(_, items)| items.contains(&Item::Pad(pad_index)))
                else {
                    continue;
                };
                if pad.number.is_empty() {
                    continue;
                }
                let node = islands[&island];
                design.nodes[node].pins += 1;
                part.pins.push(Pin {
                    number: pad.number.clone(),
                    function: String::new(),
                    node,
                });
            }
            design.parts.push(part);
        }
        design
    }

    fn fresh(&mut self, name: String) -> NodeId {
        self.nodes.push(Node { name, pins: 0 });
        self.nodes.len() - 1
    }

    pub fn fresh_node(&mut self) -> NodeId {
        self.fresh(String::new())
    }

    fn node(&mut self, name: &str) -> NodeId {
        if let Some(node) = self.nodes.iter().position(|node| !name.is_empty() && node.name == name) {
            return node;
        }
        self.fresh(name.into())
    }

    pub fn part(&self, id: &str) -> Option<usize> {
        self.parts.iter().position(|part| part.id == id)
    }

    pub fn find(&self, net: &str) -> Option<NodeId> {
        self.nodes.iter().position(|node| {
            !net.is_empty() && (node.name == net || node.name.trim_start_matches('/') == net.trim_start_matches('/'))
        })
    }

    pub fn ground(&self) -> Option<NodeId> {
        let score = |name: &str| match name
            .rsplit(['/', '.'])
            .next()
            .unwrap_or("")
            .to_ascii_uppercase()
            .as_str()
        {
            "GND" => 3,
            "GNDD" | "DGND" | "VSS" | "0V" | "GROUND" => 2,
            name if name.contains("GND") => 1,
            _ => 0,
        };
        (0..self.nodes.len())
            .filter(|&node| self.nodes[node].pins > 0 && score(&self.nodes[node].name) > 0)
            .max_by_key(|&node| (score(&self.nodes[node].name).min(2), self.nodes[node].pins))
    }

    pub fn net_name(&self, node: NodeId) -> String {
        let name = &self.nodes[node].name;
        if !name.is_empty() {
            return name.split(['@', '#']).next().unwrap_or(name).into();
        }
        self.parts
            .iter()
            .find_map(|part| {
                part.pins
                    .iter()
                    .find(|pin| pin.node == node)
                    .map(|pin| format!("{} pin {}", part.id, pin.number))
            })
            .unwrap_or_else(|| format!("node {node}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_form() {
        let design = Design::from_text("R1 10k: 3V3 SDA\nU1 sensor I2CAddress=0x3C: SDA=SDA GND=GND NC=-").unwrap();
        assert_eq!(design.parts[1].pins[0].node, design.parts[0].pins[1].node);
        assert_eq!(design.parts[1].field(&["i2caddress"]), Some("0x3C"));
        assert!(design.nodes[design.parts[1].pins[2].node].name.is_empty());
        assert!(Design::from_text("R1 10k").is_err());
    }
}
