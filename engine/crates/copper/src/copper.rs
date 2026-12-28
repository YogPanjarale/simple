//! Joins copper that touches.

use crate::board::{Area, Board, LAYER_COUNT};
use crate::shape::{Point, Shape};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// Something made of copper: an index into the list of that name in `Board`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    Pad(usize),
    Track(usize),
    Via(usize),
    Fill(usize),
    Drawing(usize),
}

/// Two nets that touch, directly or over copper that has no net.
#[derive(Debug)]
pub struct Short {
    pub nets: [usize; 2],
    pub items: [Item; 2],
    pub layer: u8,
    /// On the copper of both, or nearly so.
    pub at: Point,
    /// A footprint made for this joins them.
    pub net_tie: bool,
}

pub struct Joined {
    /// What is connected in reality, whatever the nets say.
    pub islands: Vec<Vec<Item>>,
    /// For every net the pieces its own copper falls into; one if nothing is missing.
    /// A short to another net does not count as a repair.
    pub nets: Vec<Vec<Vec<Item>>>,
    pub shorts: Vec<Short>,
}

/// An item, or one layer of it if nothing joins its layers.
struct Piece<'a> {
    item: Item,
    net: usize,
    areas: Vec<(u32, &'a Shape)>,
}

struct Touch {
    pieces: [usize; 2],
    layer: u8,
    at: Point,
}

pub struct Copper<'a> {
    board: &'a Board,
    pieces: Vec<Piece<'a>>,
    touches: Vec<Touch>,
}

impl<'a> Copper<'a> {
    /// Finds everything that touches. This is the slow part; `join` and `route` only follow it.
    pub fn new(board: &'a Board) -> Copper<'a> {
        let mut pieces = Vec::new();
        let mut add = |item, net, areas: &'a [Area], layers: u32| {
            let areas: Vec<_> = areas
                .iter()
                .map(|a| (a.layers & layers, &a.shape))
                .filter(|a| a.0 != 0)
                .collect();
            if !areas.is_empty() {
                pieces.push(Piece { item, net, areas });
            }
        };
        for (i, pad) in board.pads.iter().enumerate() {
            if pad.plated {
                add(Item::Pad(i), pad.net, &pad.copper, u32::MAX);
            } else {
                (0..LAYER_COUNT).for_each(|layer| add(Item::Pad(i), pad.net, &pad.copper, 1 << layer));
            }
        }
        for (i, track) in board.tracks.iter().enumerate() {
            add(Item::Track(i), track.net, std::slice::from_ref(&track.copper), u32::MAX);
        }
        for (i, via) in board.vias.iter().enumerate() {
            add(Item::Via(i), via.net, &via.copper, u32::MAX);
        }
        for (i, fill) in board.fills.iter().enumerate() {
            add(Item::Fill(i), fill.net, std::slice::from_ref(&fill.copper), u32::MAX);
        }
        for (i, drawing) in board.drawings.iter().enumerate() {
            add(
                Item::Drawing(i),
                drawing.net,
                std::slice::from_ref(&drawing.copper),
                u32::MAX,
            );
        }
        let touches = find_touches(board, &pieces);
        Copper { board, pieces, touches }
    }

    /// Joins what touches, without the removed items: cut tracks, vias with a cold joint.
    pub fn join(&self, removed: &[Item]) -> Joined {
        let [mut all, mut own, mut bare] = [(); 3].map(|_| Groups((0..self.pieces.len()).collect()));
        let here = self.here(removed);
        let touches: Vec<&Touch> = self
            .touches
            .iter()
            .filter(|t| t.pieces.iter().all(|&p| here[p]))
            .collect();
        for touch in &touches {
            let [a, b] = touch.pieces;
            all.join(a, b);
            if self.pieces[a].net == self.pieces[b].net {
                if self.pieces[a].net == 0 { &mut bare } else { &mut own }.join(a, b);
            }
        }
        let mut nets = vec![Vec::new(); self.board.nets.len()];
        for group in own.lists(&here) {
            if self.pieces[group[0]].net != 0 {
                nets[self.pieces[group[0]].net].push(self.items(&group));
            }
        }
        Joined {
            islands: all.lists(&here).iter().map(|g| self.items(g)).collect(),
            nets,
            shorts: self.shorts(&touches, bare),
        }
    }

    /// The way over the least length of track from one pad to another, without the two pads.
    /// Nothing if there is none. Beside it others may exist, and a track that is met in its middle counts whole.
    pub fn route(&self, from: Item, to: Item, removed: &[Item]) -> Option<Vec<Item>> {
        let here = self.here(removed);
        let mut neighbours = vec![Vec::new(); self.pieces.len()];
        for [a, b] in self
            .touches
            .iter()
            .map(|t| t.pieces)
            .filter(|p| p.iter().all(|&p| here[p]))
        {
            neighbours[a].push(b);
            neighbours[b].push(a);
        }
        let mut previous = vec![None; self.pieces.len()];
        let mut best = vec![u64::MAX; self.pieces.len()];
        let mut open = BinaryHeap::new();
        for (piece, _) in self
            .pieces
            .iter()
            .enumerate()
            .filter(|&(i, p)| p.item == from && here[i])
        {
            best[piece] = 0;
            open.push(Reverse((0, piece)));
        }
        while let Some(Reverse((length, piece))) = open.pop() {
            if self.pieces[piece].item == to {
                let way = std::iter::successors(previous[piece], |&p: &usize| previous[p]).map(|p| self.pieces[p].item);
                let mut way: Vec<Item> = way.take_while(|&item| item != from).collect();
                way.reverse();
                return Some(way);
            }
            for &next in &neighbours[piece] {
                // One nanometre per item, so that of two equal ways the one with fewer items wins.
                let step = if let Item::Track(i) = self.pieces[next].item {
                    self.board.tracks[i].length() as u64
                } else {
                    0
                } + 1;
                if length + step < best[next] {
                    best[next] = length + step;
                    previous[next] = Some(piece);
                    open.push(Reverse((length + step, next)));
                }
            }
        }
        None
    }

    fn here(&self, removed: &[Item]) -> Vec<bool> {
        self.pieces.iter().map(|p| !removed.contains(&p.item)).collect()
    }

    fn items(&self, pieces: &[usize]) -> Vec<Item> {
        let mut items: Vec<Item> = pieces.iter().map(|&p| self.pieces[p].item).collect();
        items.dedup();
        items
    }

    fn shorts(&self, touches: &[&Touch], mut bare: Groups) -> Vec<Short> {
        // The first piece with a net that touches a group of copper without one.
        let mut first_at: HashMap<usize, usize> = HashMap::new();
        let mut shorts = Vec::new();
        for touch in touches {
            let [a, b] = touch.pieces;
            let (a, b, bridge) = match (self.pieces[a].net, self.pieces[b].net) {
                (0, 0) => continue,
                (0, _) => (*first_at.entry(bare.find(a)).or_insert(b), b, a),
                (_, 0) => (*first_at.entry(bare.find(b)).or_insert(a), a, b),
                _ => (a, b, a),
            };
            let nets = [a, b].map(|p| self.pieces[p].net);
            if nets[0] != nets[1] && !self.are_one_pin(self.pieces[a].item, self.pieces[b].item) {
                let net_tie = [a, b, bridge].iter().any(|&p| self.is_net_tie(self.pieces[p].item));
                shorts.push(Short {
                    nets,
                    items: [a, b].map(|p| self.pieces[p].item),
                    layer: touch.layer,
                    at: touch.at,
                    net_tie,
                });
            }
        }
        shorts
    }

    /// Pads with the same number are one pin, even if each has a net name of its own. Pads without
    /// a number have nothing in common.
    fn are_one_pin(&self, a: Item, b: Item) -> bool {
        let (Item::Pad(a), Item::Pad(b)) = (a, b) else {
            return false;
        };
        let (a, b) = (&self.board.pads[a], &self.board.pads[b]);
        a.footprint == b.footprint && a.number == b.number && !a.number.is_empty()
    }

    fn is_net_tie(&self, item: Item) -> bool {
        let footprint = match item {
            Item::Pad(i) => Some(self.board.pads[i].footprint),
            Item::Drawing(i) => self.board.drawings[i].footprint,
            _ => None,
        };
        footprint.is_some_and(|f| self.board.footprints[f].net_tie)
    }
}

/// Goes over the board from left to right and compares each shape with those that reach as far.
fn find_touches(board: &Board, pieces: &[Piece]) -> Vec<Touch> {
    let mut shapes: Vec<(usize, u32, &Shape)> = pieces
        .iter()
        .enumerate()
        .flat_map(|(i, piece)| piece.areas.iter().map(move |&(layers, shape)| (i, layers, shape)))
        .collect();
    shapes.sort_by_key(|(_, _, shape)| shape.min().x);
    let same_zone = |a: usize, b: usize| match (pieces[a].item, pieces[b].item) {
        // Areas that a zone keeps apart may still share a corner.
        (Item::Fill(a), Item::Fill(b)) => board.fills[a].zone == board.fills[b].zone,
        _ => false,
    };
    let mut touches = Vec::new();
    let mut open: Vec<(usize, u32, &Shape)> = Vec::new();
    for (piece, layers, shape) in shapes {
        open.retain(|(_, _, other)| other.max().x >= shape.min().x);
        for &(other, other_layers, other_shape) in &open {
            let common = layers & other_layers;
            if common != 0 && other != piece && !same_zone(piece, other) {
                if let Some(at) = shape.touch(other_shape) {
                    let pieces = [piece.min(other), piece.max(other)];
                    touches.push(Touch {
                        pieces,
                        layer: common.trailing_zeros() as u8,
                        at,
                    });
                }
            }
        }
        open.push((piece, layers, shape));
    }
    touches
}

/// Disjoint sets: each entry points towards the first member of its group.
struct Groups(Vec<usize>);

impl Groups {
    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }

    /// The members of every group, those left out that are not `here`.
    fn lists(&mut self, here: &[bool]) -> Vec<Vec<usize>> {
        let mut place = HashMap::new();
        let mut lists: Vec<Vec<usize>> = Vec::new();
        for i in (0..here.len()).filter(|&i| here[i]) {
            let list = *place.entry(self.find(i)).or_insert(lists.len());
            if list == lists.len() {
                lists.push(Vec::new());
            }
            lists[list].push(i);
        }
        lists
    }
}
