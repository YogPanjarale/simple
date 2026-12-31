//! Parts, pins and electrical nodes, from text or from physical copper.

use crate::stray;
use copper::{Copper, Item};
use std::collections::{BTreeMap, HashMap};

pub type NodeId = usize;

#[derive(Clone, Debug, Default)]
pub struct Design {
    pub parts: Vec<Part>,
    pub nodes: Vec<Node>,
    pub copper: Option<CopperLayout>,
    pub cuts: Vec<Cut>,
    /// Of several boards: the prefix of each one's names, as `engine.`, and its ground.
    /// Empty for one board.
    pub grounds: Vec<(String, NodeId)>,
}

/// A broken track: pairs of nodes that were one piece of copper before.
#[derive(Clone, Debug)]
pub struct Cut {
    pub x: f64,
    pub y: f64,
    pub pairs: Vec<(NodeId, NodeId)>,
}

#[derive(Clone, Debug, Default)]
pub struct CopperLayout {
    pub tracks: Vec<CopperTrack>,
    pub part_pads: Vec<Vec<usize>>,
    pub routes: BTreeMap<(usize, usize), Vec<usize>>,
    /// Where each pad is, in mm.
    pub places: Vec<(f64, f64)>,
}

#[derive(Clone, Debug)]
pub struct CopperTrack {
    pub node: NodeId,
    pub width: f64,
    pub thickness: f64,
    pub inner: bool,
    pub resistance: f64,
    pub x: f64,
    pub y: f64,
}

impl CopperLayout {
    pub fn pad(&self, part: usize, pin: usize) -> Option<usize> {
        self.part_pads.get(part).and_then(|pads| pads.get(pin)).copied()
    }

    pub fn place(&self, part: usize, pin: usize) -> Option<(f64, f64)> {
        self.places.get(self.pad(part, pin)?).copied()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub pins: usize,
    /// Capacitance of its copper to its surroundings.
    pub farads: f64,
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
    /// The module that this part belongs to.
    pub inside: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Pin {
    pub number: String,
    pub function: String,
    /// The name that the board file gives; the rules know better.
    pub given: String,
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
                    given: String::new(),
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
        let copper = Copper::new(board);
        let joined = copper.join(&[]);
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
        let tracks = board
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let node = joined
                    .islands
                    .iter()
                    .enumerate()
                    .find(|(_, items)| items.contains(&Item::Track(index)))
                    .map(|(island, _)| islands[&island])
                    .unwrap_or(0);
                design.nodes[node].farads += stray::track(board, track);
                CopperTrack {
                    node,
                    width: track.width as f64 * 1e-6,
                    thickness: board.thickness.get(&track.layer).copied().unwrap_or(35_000) as f64 * 1e-6,
                    inner: track.layer > 0 && track.layer < copper::LAYER_COUNT - 1,
                    resistance: board.resistance(track),
                    x: track.start.x as f64 * 1e-6,
                    y: track.start.y as f64 * 1e-6,
                }
            })
            .collect();
        let mut layout = CopperLayout {
            tracks,
            places: board
                .pads
                .iter()
                .map(|pad| (pad.position.x as f64 * 1e-6, pad.position.y as f64 * 1e-6))
                .collect(),
            ..CopperLayout::default()
        };
        for (footprint_index, footprint) in board.footprints.iter().enumerate() {
            let mut part = Part {
                id: footprint.reference().into(),
                value: footprint.value().into(),
                footprint: footprint.name.clone(),
                fields: footprint.properties.iter().cloned().collect(),
                ..Part::default()
            };
            part.symbol = part.field(&["Symbol", "Sim.Library", "lib_id"]).unwrap_or("").into();
            let mut pads = Vec::new();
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
                design.nodes[node].farads += stray::pad(board, pad);
                pads.push(pad_index);
                part.pins.push(Pin {
                    number: pad.number.clone(),
                    function: pad.function.clone(),
                    given: pad.function.clone(),
                    node,
                });
            }
            design.parts.push(part);
            layout.part_pads.push(pads);
        }
        for from in 0..board.pads.len() {
            for to in from + 1..board.pads.len() {
                if let Some(path) = copper.route(Item::Pad(from), Item::Pad(to), &[]) {
                    let tracks: Vec<usize> = path
                        .into_iter()
                        .filter_map(|item| match item {
                            Item::Track(track) => Some(track),
                            _ => None,
                        })
                        .collect();
                    layout.routes.insert((from, to), tracks.clone());
                    layout.routes.insert((to, from), tracks);
                }
            }
        }
        design.copper = Some(layout);
        design
    }

    fn fresh(&mut self, name: String) -> NodeId {
        self.nodes.push(Node {
            name,
            ..Node::default()
        });
        self.nodes.len() - 1
    }

    pub fn fresh_node(&mut self) -> NodeId {
        self.fresh(String::new())
    }

    /// A new node for a pin that can come off this one.
    pub(crate) fn detach(&mut self, node: NodeId) -> NodeId {
        self.fresh(format!("{}@{}", self.nodes[node].name, self.nodes.len()))
    }

    /// Interrupts the track nearest to a point, in mm. The board has to be the one this
    /// design was made from. `faults.rs` joins the pieces again until the fault comes.
    pub fn cut_track(&mut self, board: &copper::Board, x: f64, y: f64) -> Result<(), String> {
        let distance = |track: &copper::Track| {
            let points: Vec<_> = [Some(track.start), track.mid, Some(track.end)]
                .into_iter()
                .flatten()
                .map(|point| (point.x as f64 * 1e-6, point.y as f64 * 1e-6))
                .collect();
            points
                .windows(2)
                .map(|ends| {
                    let ((ax, ay), (bx, by)) = (ends[0], ends[1]);
                    let (dx, dy) = (bx - ax, by - ay);
                    let along = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-12);
                    let along = along.clamp(0.0, 1.0);
                    (ax + along * dx - x).hypot(ay + along * dy - y)
                })
                .fold(f64::MAX, f64::min)
        };
        let track = (0..board.tracks.len())
            .min_by(|&a, &b| distance(&board.tracks[a]).total_cmp(&distance(&board.tracks[b])))
            .filter(|&track| distance(&board.tracks[track]) < 1.0)
            .ok_or_else(|| format!("fault: no track near {x}, {y}"))?;
        let joined = Copper::new(board).join(&[Item::Track(track)]);
        let layout = self
            .copper
            .as_ref()
            .ok_or("fault: only a board file has tracks to cut")?;
        let pads = layout.part_pads.clone();
        // The first piece keeps its node, what came off gets a new one.
        let mut home = BTreeMap::new();
        let mut off = BTreeMap::new();
        let mut pairs = Vec::new();
        for (part, pads) in pads.iter().enumerate() {
            for (pin, &pad) in pads.iter().enumerate() {
                let node = self.parts[part].pins[pin].node;
                let Some(piece) = joined
                    .islands
                    .iter()
                    .position(|island| island.contains(&Item::Pad(pad)))
                else {
                    continue;
                };
                if *home.entry(node).or_insert(piece) == piece {
                    continue;
                }
                let new = match off.get(&(node, piece)) {
                    Some(&new) => new,
                    None => {
                        let new = self.detach(node);
                        off.insert((node, piece), new);
                        pairs.push((node, new));
                        new
                    }
                };
                self.parts[part].pins[pin].node = new;
            }
        }
        if pairs.is_empty() {
            return Err(format!(
                "fault: the track near {x}, {y} is bridged by other copper: cutting it changes nothing"
            ));
        }
        self.cuts.push(Cut { x, y, pairs });
        Ok(())
    }

    /// Clips a supply to a net and to the ground of its board. It is a part like any other.
    pub fn clip_supply(&mut self, id: &str, net: &str) -> Result<(), String> {
        if self.part(id).is_some() {
            return Err(format!("supply {id}: the board has a part with this name"));
        }
        let plus = self.find(net).ok_or_else(|| format!("no supply net called {net:?}"))?;
        let ground = self.ground_of(&self.nodes[plus].name).or_else(|| self.ground());
        let minus = ground.ok_or("the board has no ground net (no net name contains GND)")?;
        let pin = |number: &str, function: &str, node| Pin {
            number: number.into(),
            function: function.into(),
            given: function.into(),
            node,
        };
        self.parts.push(Part {
            id: id.into(),
            pins: vec![pin("1", "+", plus), pin("2", "-", minus)],
            ..Part::default()
        });
        if let Some(layout) = &mut self.copper {
            layout.part_pads.push(Vec::new());
        }
        Ok(())
    }

    fn node(&mut self, name: &str) -> NodeId {
        if let Some(node) = self.nodes.iter().position(|node| !name.is_empty() && node.name == name) {
            return node;
        }
        self.fresh(name.into())
    }

    /// The ground of the board that a part or net name belongs to, if there are several boards.
    pub fn ground_of(&self, name: &str) -> Option<NodeId> {
        let own = self
            .grounds
            .iter()
            .find(|(prefix, _)| name.starts_with(prefix.as_str()));
        own.map(|&(_, node)| node)
    }

    /// Puts several boards into one design. Names of parts and nets get the board's name in
    /// front, and every board keeps its own ground: only cables join them.
    pub fn join(boards: Vec<(String, Design)>) -> Result<Design, String> {
        let mut all = Design::default();
        all.nodes.push(Node::default());
        let copper = boards.iter().any(|(_, design)| design.copper.is_some());
        let mut layout = CopperLayout::default();
        for (name, design) in boards {
            let ground = design
                .ground()
                .ok_or_else(|| format!("board {name} has no ground net (no net name contains GND)"))?;
            // Node 0 stands for nothing on every board.
            let first = all.nodes.len() - 1;
            let at = |node: NodeId| if node == 0 { 0 } else { first + node };
            all.nodes.extend(design.nodes.into_iter().skip(1).map(|mut node| {
                if !node.name.is_empty() {
                    node.name = format!("{name}.{}", node.name.trim_start_matches('/'));
                }
                node
            }));
            let parts = design.parts.len();
            all.parts.extend(design.parts.into_iter().map(|mut part| {
                part.id = format!("{name}.{}", part.id);
                part.pins.iter_mut().for_each(|pin| pin.node = at(pin.node));
                part
            }));
            all.cuts.extend(design.cuts.into_iter().map(|mut cut| {
                cut.pairs.iter_mut().for_each(|pair| *pair = (at(pair.0), at(pair.1)));
                cut
            }));
            if let Some(own) = design.copper {
                let (pads, tracks) = (layout.places.len(), layout.tracks.len());
                let moved = |list: Vec<usize>, by: usize| list.into_iter().map(|one| one + by).collect();
                layout
                    .part_pads
                    .extend(own.part_pads.into_iter().map(|list| moved(list, pads)));
                let routes = own.routes.into_iter();
                layout
                    .routes
                    .extend(routes.map(|((from, to), list)| ((from + pads, to + pads), moved(list, tracks))));
                layout.places.extend(own.places);
                layout.tracks.extend(own.tracks.into_iter().map(|mut track| {
                    track.node = at(track.node);
                    track
                }));
            } else {
                layout.part_pads.extend(std::iter::repeat_with(Vec::new).take(parts));
            }
            all.grounds.push((format!("{name}."), at(ground)));
        }
        all.copper = copper.then_some(layout);
        Ok(all)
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
