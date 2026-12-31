//! A board as KiCad 8, 9 and 10 store it, reduced to what is made of copper.
//! The format: https://dev-docs.kicad.org/en/file-formats/sexpr-pcb/

use crate::expression::{error, Error, Node, Reader, Value, LARGEST};
use crate::shape::{arc, arc_points, circle_points, Point, Shape};
use std::collections::HashMap;

/// KiCad 8's first file version. Older files keep references and nets of drawings elsewhere.
const KICAD_8: f64 = 20240108.0;

/// Ohm times metre at 20 degrees Celsius: 1/58 ohm mm2/m, the standard annealed copper of IEC 60028.
pub const COPPER_RESISTIVITY: f64 = 1e-6 / 58.0;

/// What KiCad enters for copper in a new stackup: 0.035 mm, one ounce per square foot.
const DEFAULT_THICKNESS: i64 = 35_000;

/// F.Cu is 0, In1.Cu to In30.Cu are 1 to 30, B.Cu is 31, however many of them a board has.
pub const LAYER_COUNT: u8 = 32;
const BACK: u8 = LAYER_COUNT - 1;

pub fn layer_name(layer: u8) -> String {
    match layer {
        0 => "F.Cu".into(),
        BACK => "B.Cu".into(),
        inner => format!("In{inner}.Cu"),
    }
}

fn layer_index(name: &str) -> Option<u8> {
    (0..LAYER_COUNT).find(|&layer| layer_name(layer) == name)
}

/// The same copper on some layers, one bit per layer.
pub struct Area {
    pub layers: u32,
    pub shape: Shape,
}

pub struct Footprint {
    pub name: String,
    pub properties: Vec<(String, String)>,
    pub position: Point,
    /// Degrees, counterclockwise on the screen.
    pub angle: f64,
    pub back: bool,
    /// Made to join different nets.
    pub net_tie: bool,
}

impl Footprint {
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn reference(&self) -> &str {
        self.property("Reference").unwrap_or("")
    }

    pub fn value(&self) -> &str {
        self.property("Value").unwrap_or("")
    }
}

pub struct Pad {
    pub footprint: usize,
    pub number: String,
    /// What the schematic calls the pin, empty if it says nothing.
    pub function: String,
    pub net: usize,
    pub position: Point,
    /// Width and height of the hole.
    pub drill: Option<(i64, i64)>,
    /// Has copper in its hole, which joins the layers.
    pub plated: bool,
    pub copper: Vec<Area>,
}

/// A straight track, or an arc if it has a middle.
pub struct Track {
    pub net: usize,
    pub start: Point,
    pub mid: Option<Point>,
    pub end: Point,
    pub width: i64,
    pub layer: u8,
    pub copper: Area,
}

impl Track {
    /// In nanometres, along the middle.
    pub fn length(&self) -> f64 {
        match self.mid.and_then(|mid| arc(self.start, mid, self.end)) {
            Some((_, radius, _, sweep)) => radius * sweep.abs(),
            None => self.start.distance(self.end),
        }
    }
}

pub struct Via {
    pub net: usize,
    pub position: Point,
    pub drill: i64,
    pub copper: Vec<Area>,
}

/// One connected area that a zone has filled.
pub struct Fill {
    pub zone: usize,
    pub net: usize,
    pub copper: Area,
}

/// A line, circle or polygon drawn on a copper layer.
pub struct Drawing {
    pub footprint: Option<usize>,
    pub net: usize,
    pub copper: Area,
}

/// Writing on a silkscreen, for those who draw the board.
pub struct Text {
    pub words: String,
    pub at: Point,
    /// Degrees, counterclockwise on the screen.
    pub angle: f64,
    /// Height of the letters.
    pub size: i64,
    /// Where `at` lies: -1 left or top, 0 middle, 1 right or bottom.
    pub justify: (i8, i8),
    pub back: bool,
    /// The footprint whose name this is.
    pub names: Option<usize>,
}

#[derive(Default)]
pub struct Board {
    /// Names as in the file. Net 0 is no net.
    pub nets: Vec<String>,
    pub footprints: Vec<Footprint>,
    pub pads: Vec<Pad>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub fills: Vec<Fill>,
    pub drawings: Vec<Drawing>,
    /// The lines along which the board is cut out, from the layer Edge.Cuts.
    pub edges: Vec<Shape>,
    /// Shapes on the silkscreens; true for the back.
    pub silk: Vec<(bool, Shape)>,
    pub texts: Vec<Text>,
    /// Copper thickness of the layers that the stackup names, in nanometres.
    pub thickness: HashMap<u8, i64>,
    /// The line from which on the file was not read, because one bracket too many had closed the
    /// board before it. KiCad reads such files, too, and says nothing; whoever shows the board should.
    pub cut_off_at: Option<u32>,
}

impl Board {
    pub fn read(text: &str) -> Result<Board, Error> {
        let mut file = Reader::enter(text, "kicad_pcb")?;
        let mut loader = Loader::default();
        loader.net_named("");
        while let Some(item) = file.next()? {
            loader.take(&item)?;
        }
        loader.board.cut_off_at = file.rest();
        Ok(loader.board)
    }

    /// Ohm at 20 degrees Celsius from one end of the track to the other.
    pub fn resistance(&self, track: &Track) -> f64 {
        let thickness = *self.thickness.get(&track.layer).unwrap_or(&DEFAULT_THICKNESS) as f64;
        COPPER_RESISTIVITY * (track.length() * 1e-9) / (track.width as f64 * 1e-9 * thickness * 1e-9)
    }
}

/// Points, distance from them that is still copper, and whether the inside is copper too.
type Outline = (Vec<Point>, i64, bool);

#[derive(Default)]
struct Loader {
    board: Board,
    layers: u32,
    net_numbers: HashMap<String, usize>,
    net_names: HashMap<String, usize>,
    zones: usize,
}

impl Loader {
    fn take(&mut self, item: &Node) -> Result<(), Error> {
        match item.name() {
            "version" if item.number(0)? < KICAD_8 => {
                return error(
                    item.line,
                    "older than KiCad 8: open the board in KiCad and save it again",
                );
            }
            "layers" => {
                let names = item.values().iter().filter_map(|layer| layer.text(0).ok());
                self.layers = names.filter_map(layer_index).fold(0, |all, layer| all | 1 << layer);
            }
            "setup" => {
                for layer in item.find("stackup").into_iter().flat_map(|s| s.children("layer")) {
                    if let (Some(index), Some(thickness)) = (layer_index(layer.text(0)?), layer.find("thickness")) {
                        self.board.thickness.insert(index, thickness.length(0)?);
                    }
                }
            }
            "net" => {
                let net = self.net_named(item.text(1)?);
                self.net_numbers.insert(item.text(0)?.into(), net);
            }
            "footprint" => self.footprint(item)?,
            "segment" | "arc" => self.track(item)?,
            "via" => self.via(item)?,
            "zone" => self.zone(item)?,
            _ => self.drawing(item, None, &|p| p)?,
        }
        Ok(())
    }

    fn net_named(&mut self, name: &str) -> usize {
        if let Some(&net) = self.net_names.get(name) {
            return net;
        }
        self.board.nets.push(name.into());
        self.net_names.insert(name.into(), self.board.nets.len() - 1);
        self.board.nets.len() - 1
    }

    /// `(net 1)` or `(net 1 "GND")` until KiCad 9, `(net "GND")` from KiCad 10 on.
    fn net_of(&mut self, item: &Node) -> Result<usize, Error> {
        let Some(net) = item.find("net") else {
            return Ok(0);
        };
        let name = net.text(0)?;
        match net.values()[0].value {
            Value::Word(_) => self
                .net_numbers
                .get(name)
                .map_or_else(|| error(net.line, format!("there is no net {name}")), |&n| Ok(n)),
            _ => Ok(self.net_named(name)),
        }
    }

    /// The copper layers of a `(layer ...)` or `(layers ...)`. Other layers are left out.
    fn layers_of(&self, list: &Node) -> Result<u32, Error> {
        let mut layers = 0;
        for name in list.texts() {
            layers |= match (name, layer_index(name)) {
                ("*.Cu", _) => self.layers,
                ("F&B.Cu", _) => 1 | 1 << BACK,
                (_, Some(layer)) if self.layers & 1 << layer != 0 => 1 << layer,
                (_, Some(_)) => return error(list.line, format!("this board has no layer {name}")),
                _ => 0,
            };
        }
        Ok(layers)
    }

    /// For holes: from the first layer that is named to the last.
    fn layers_between(&self, list: &Node) -> Result<u32, Error> {
        let ends = self.layers_of(list)?;
        Ok(if ends == 0 {
            0
        } else {
            (u32::MAX << ends.trailing_zeros()) & (u32::MAX >> ends.leading_zeros()) & self.layers
        })
    }

    fn footprint(&mut self, item: &Node) -> Result<(), Error> {
        let (position, angle) = place_of(item)?;
        let index = self.board.footprints.len();
        let mut properties = Vec::new();
        for property in item.children("property") {
            properties.push((property.text(0)?.into(), property.text(1)?.into()));
        }
        self.board.footprints.push(Footprint {
            name: item.text(0)?.into(),
            properties,
            position,
            angle,
            back: item.child("layer")?.text(0)? == "B.Cu",
            net_tie: item.find("net_tie_pad_groups").is_some(),
        });
        for part in item.values() {
            match part.name() {
                "pad" => self.pad(part, index)?,
                "zone" => self.zone(part)?,
                _ => self.drawing(part, Some(index), &|p| position.plus(p.turned(angle)))?,
            }
        }
        Ok(())
    }

    fn pad(&mut self, item: &Node, footprint: usize) -> Result<(), Error> {
        let (offset, angle) = place_of(item)?;
        let part = &self.board.footprints[footprint];
        // The angle of a pad already contains that of its footprint.
        let position = part.position.plus(offset.turned(part.angle));
        let place = |p: Point| position.plus(p.turned(angle));

        let drill = item.find("drill");
        let hole = drill.map(hole_of).transpose()?;
        let shift = drill
            .and_then(|d| d.find("offset"))
            .map(point)
            .transpose()?
            .unwrap_or(Point { x: 0, y: 0 });
        let plated = item.text(1)? == "thru_hole";
        let layers = self.layers_of(item.child("layers")?)? & !self.drilled_away(item)?;

        let mut outlines = vec![(layers, pad_outlines(item, item.text(2)?)?, shift)];
        for layer in item.find("padstack").into_iter().flat_map(|s| s.children("layer")) {
            let own = self.stack_layers(layer)? & layers;
            outlines.iter_mut().for_each(|(others, ..)| *others &= !own);
            let shift = layer
                .find("offset")
                .map(point)
                .transpose()?
                .unwrap_or(Point { x: 0, y: 0 });
            outlines.push((own, pad_outlines(layer, layer.child("shape")?.text(0)?)?, shift));
        }

        let (width, height) = size_of(item)?;
        let only_hole = |(w, h)| !plated && shift == Point { x: 0, y: 0 } && w >= width && h >= height;
        let rings = if hole.is_some_and(only_hole) {
            0
        } else {
            self.ring_layers(item, layers)?
        };
        let mut copper = Vec::new();
        for (own, outlines, shift) in outlines {
            for (points, radius, filled) in outlines.into_iter().filter(|_| own & rings != 0) {
                let points = points.into_iter().map(|p| place(p.plus(shift))).collect();
                copper.push(Area {
                    layers: own & rings,
                    shape: shape(item, points, radius, filled)?,
                });
            }
        }
        if let (true, Some((w, h))) = (plated && layers & !rings != 0, hole) {
            let (points, radius, filled) = oval(w, h);
            copper.push(Area {
                layers: layers & !rings,
                shape: shape(item, points.into_iter().map(place).collect(), radius, filled)?,
            });
        }
        let net = self.net_of(item)?;
        let number = item.text(0)?;
        let function = item.find("pinfunction").and_then(|name| name.text(0).ok());
        self.board.pads.push(Pad {
            footprint,
            number: number.into(),
            function: pin_name(function.unwrap_or(""), number).into(),
            net,
            position,
            drill: hole,
            plated,
            copper,
        });
        Ok(())
    }

    fn track(&mut self, item: &Node) -> Result<(), Error> {
        let [start, end] = [point(item.child("start")?)?, point(item.child("end")?)?];
        let mid = item.find("mid").map(point).transpose()?;
        let width = item.child("width")?.length(0)?;
        let list = item.child("layer")?;
        let layers = self.layers_of(list)?;
        if layers.count_ones() != 1 {
            return error(list.line, "a track needs one copper layer");
        }
        let points = mid.map_or_else(|| vec![start, end], |mid| arc_points(start, mid, end));
        let copper = Area {
            layers,
            shape: shape(item, points, width / 2, false)?,
        };
        let net = self.net_of(item)?;
        self.board.tracks.push(Track {
            net,
            start,
            mid,
            end,
            width,
            layer: layers.trailing_zeros() as u8,
            copper,
        });
        Ok(())
    }

    fn via(&mut self, item: &Node) -> Result<(), Error> {
        let position = point(item.child("at")?)?;
        let drill = item.child("drill")?.length(0)?;
        let layers = self.layers_between(item.child("layers")?)? & !self.drilled_away(item)?;
        let rings = self.ring_layers(item, layers)?;
        let mut sizes = vec![(rings, item.child("size")?.length(0)?), (layers & !rings, drill)];
        for layer in item.find("padstack").into_iter().flat_map(|s| s.children("layer")) {
            let own = self.stack_layers(layer)? & rings;
            sizes[0].0 &= !own;
            sizes.push((own, layer.child("size")?.length(0)?));
        }
        let mut copper = Vec::new();
        for (layers, size) in sizes.into_iter().filter(|&(layers, _)| layers != 0) {
            copper.push(Area {
                layers,
                shape: shape(item, vec![position], size / 2, false)?,
            });
        }
        let net = self.net_of(item)?;
        self.board.vias.push(Via {
            net,
            position,
            drill,
            copper,
        });
        Ok(())
    }

    fn zone(&mut self, item: &Node) -> Result<(), Error> {
        let net = self.net_of(item)?;
        for area in item.children("filled_polygon") {
            let layers = self.layers_of(area.child("layer")?)?;
            let shape = shape(area, points(area.child("pts")?)?, 0, true)?;
            self.board.fills.push(Fill {
                zone: self.zones,
                net,
                copper: Area { layers, shape },
            });
        }
        self.zones += 1;
        Ok(())
    }

    fn drawing(&mut self, item: &Node, footprint: Option<usize>, place: &dyn Fn(Point) -> Point) -> Result<(), Error> {
        let Some(list) = item.find("layer").or(item.find("layers")) else {
            return Ok(());
        };
        let layers = self.layers_of(list)?;
        if layers == 0 {
            if list.texts().any(|name| name == "Edge.Cuts") {
                if let Some((points, radius, _)) = drawn_outline(item)? {
                    let points = points.into_iter().map(place).collect();
                    self.board.edges.push(shape(item, points, radius, false)?);
                }
            }
            let silk = list.texts().find_map(|name| match name {
                "F.SilkS" => Some(false),
                "B.SilkS" => Some(true),
                _ => None,
            });
            if let Some(back) = silk {
                self.silk(item, footprint, back, place);
            }
            return Ok(());
        }
        if let Some((points, radius, filled)) = drawn_outline(item)? {
            let shape = shape(item, points.into_iter().map(place).collect(), radius, filled)?;
            let net = self.net_of(item)?;
            self.board.drawings.push(Drawing {
                footprint,
                net,
                copper: Area { layers, shape },
            });
        }
        Ok(())
    }

    /// Silkscreen is only looked at, so what cannot be read is left out.
    fn silk(&mut self, item: &Node, footprint: Option<usize>, back: bool, place: &dyn Fn(Point) -> Point) {
        if let Ok(Some((points, radius, filled))) = drawn_outline(item) {
            let points = points.into_iter().map(place).collect();
            if let Ok(shape) = shape(item, points, radius, filled) {
                self.board.silk.push((back, shape));
            }
            return;
        }
        let word = match item.name() {
            "gr_text" => 0,
            "fp_text" | "property" => 1,
            _ => return,
        };
        let effects = item.find("effects");
        let hidden = |node: &Node| node.is_on("hide") || node.texts().any(|word| word == "hide");
        if hidden(item) || effects.is_some_and(hidden) {
            return;
        }
        let (Ok(words), Ok((at, angle))) = (item.text(word), place_of(item)) else {
            return;
        };
        let own = footprint.map(|index| &self.board.footprints[index]);
        let value = |name| own.and_then(|part| part.property(name)).unwrap_or("");
        let words = words
            .replace("${REFERENCE}", value("Reference"))
            .replace("${VALUE}", value("Value"));
        let size = effects
            .and_then(|effects| effects.find("font"))
            .and_then(|font| font.find("size"))
            .and_then(|size| size.length(0).ok());
        let justify = effects.and_then(|effects| effects.find("justify"));
        let side = |low, high| {
            let has = |wanted| justify.is_some_and(|list| list.texts().any(|word| word == wanted));
            i8::from(has(high)) - i8::from(has(low))
        };
        let names =
            item.name() == "property" && item.text(0) == Ok("Reference") || item.text(word) == Ok("${REFERENCE}");
        self.board.texts.push(Text {
            words,
            at: place(at),
            angle,
            size: size.unwrap_or(1_000_000),
            justify: (side("left", "right"), side("top", "bottom")),
            back,
            names: footprint.filter(|_| names),
        });
    }

    /// The layers of one entry in a padstack.
    fn stack_layers(&self, layer: &Node) -> Result<u32, Error> {
        if layer.text(0)? == "Inner" {
            Ok(self.layers & !(1 | 1 << BACK))
        } else {
            self.layers_of(layer)
        }
    }

    /// A back drill from either side takes the copper of the hole away, up to and with its last layer.
    fn drilled_away(&self, item: &Node) -> Result<u32, Error> {
        let mut gone = 0;
        for drill in item.children("backdrill").chain(item.children("tertiary_drill")) {
            gone |= self.layers_between(drill.child("layers")?)?;
        }
        Ok(gone)
    }

    /// Where a hole has a ring of copper. KiCad can leave it out on layers where nothing is connected;
    /// there only the wall of the hole is left.
    fn ring_layers(&self, item: &Node, layers: u32) -> Result<u32, Error> {
        let ends = if layers == 0 {
            0
        } else {
            1 << layers.trailing_zeros() | 1 << (31 - layers.leading_zeros())
        };
        if item.is_on("start_end_only") {
            return Ok(ends);
        }
        if !item.is_on("remove_unused_layers") {
            return Ok(layers);
        }
        let zones = item
            .find("zone_layer_connections")
            .map_or(Ok(0), |list| self.layers_of(list))?;
        Ok(layers & (zones | if item.is_on("keep_end_layers") { ends } else { 0 }))
    }
}

fn shape(item: &Node, points: Vec<Point>, radius: i64, filled: bool) -> Result<Shape, Error> {
    if points.is_empty() {
        return error(item.line, format!("({} ...) has no points", item.name()));
    }
    let shape = Shape::new(points, radius, filled);
    let (min, max) = (shape.min(), shape.max());
    if min.x.min(min.y) < -LARGEST || max.x.max(max.y) > LARGEST {
        return error(item.line, "this is more than 1 m away from the origin");
    }
    Ok(shape)
}

fn point(list: &Node) -> Result<Point, Error> {
    Ok(Point {
        x: list.length(0)?,
        y: list.length(1)?,
    })
}

/// `(at x y angle)`, where no angle is 0.
fn place_of(item: &Node) -> Result<(Point, f64), Error> {
    let at = item.child("at")?;
    Ok((point(at)?, if at.values().len() > 2 { at.number(2)? } else { 0.0 }))
}

fn size_of(item: &Node) -> Result<(i64, i64), Error> {
    let size = item.child("size")?;
    Ok((size.length(0)?, size.length(1)?))
}

/// Corners, with arcs taken apart.
fn points(list: &Node) -> Result<Vec<Point>, Error> {
    let mut points = Vec::new();
    for item in list.values() {
        match item.name() {
            "arc" => points.extend(arc_points(
                point(item.child("start")?)?,
                point(item.child("mid")?)?,
                point(item.child("end")?)?,
            )),
            _ => points.push(point(item)?),
        }
    }
    Ok(points)
}

/// `(drill 0.8)` or `(drill oval 0.8 1.2)`.
fn hole_of(drill: &Node) -> Result<(i64, i64), Error> {
    if drill.text(0) != Ok("oval") {
        let size = drill.length(0)?;
        return Ok((size, size));
    }
    let width = drill.length(1)?;
    Ok((width, drill.length(2).unwrap_or(width)))
}

fn oval(width: i64, height: i64) -> Outline {
    let radius = width.min(height) / 2;
    let end = Point {
        x: width / 2 - radius,
        y: height / 2 - radius,
    };
    (vec![Point { x: -end.x, y: -end.y }, end], radius, false)
}

/// The name of a pin without what tells nothing: `~`, its number again, `Pin_3` of a connector.
/// Some versions of KiCad put the number behind the name, `VCC_2`.
fn pin_name<'a>(name: &'a str, number: &str) -> &'a str {
    let short = name.strip_suffix(number).and_then(|rest| rest.strip_suffix('_'));
    let name = short.filter(|rest| !rest.is_empty()).unwrap_or(name);
    if name == "~" || name == number || name == "Pin" || name.starts_with("Pin_") {
        return "";
    }
    name
}

/// Copper of a pad around its own middle, not turned.
fn pad_outlines(item: &Node, kind: &str) -> Result<Vec<Outline>, Error> {
    let (width, height) = size_of(item)?;
    let (x, y) = (width / 2, height / 2);
    let share = |name| {
        item.find(name)
            .map_or(Ok(0.0), |n| n.number(0))
            .map(|part| (part * width.min(height) as f64).round() as i64)
    };
    // Clockwise on the screen from the top left, as the names of the corners go.
    let corners = |x: i64, y: i64| [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| Point { x, y });
    Ok(vec![match kind {
        "circle" => (vec![Point { x: 0, y: 0 }], x, false),
        "oval" => oval(width, height),
        "rect" => (corners(x, y).to_vec(), 0, true),
        "trapezoid" => {
            let delta = point(item.child("rect_delta")?)?;
            let (dx, dy) = (delta.x / 2, delta.y / 2);
            let corners = [
                (-x + dy, -y - dx),
                (x - dy, -y + dx),
                (x + dy, y - dx),
                (-x - dy, y + dx),
            ];
            (corners.map(|(x, y)| Point { x, y }).to_vec(), 0, true)
        }
        "roundrect" => {
            let radius = share("roundrect_rratio")?.min(x).min(y);
            match item.find("chamfer") {
                None => (corners(x - radius, y - radius).to_vec(), radius, true),
                Some(cut) => {
                    let depth = share("chamfer_ratio")?;
                    let mut points = Vec::new();
                    for (i, name) in ["top_left", "top_right", "bottom_right", "bottom_left"]
                        .into_iter()
                        .enumerate()
                    {
                        let is_cut = cut.texts().any(|t| t == name);
                        let inset = if is_cut { depth } else { radius };
                        let middle = corners(x - inset, y - inset)[i];
                        let from = std::f64::consts::PI + i as f64 * std::f64::consts::FRAC_PI_2;
                        let round = circle_points(
                            (middle.x as f64, middle.y as f64),
                            inset as f64,
                            from,
                            std::f64::consts::FRAC_PI_2,
                        );
                        // A chamfer is the straight line between the ends of the rounding.
                        if is_cut {
                            points.extend([round[0], round[round.len() - 1]])
                        } else {
                            points.extend(round)
                        }
                    }
                    (points, 0, true)
                }
            }
        }
        "custom" => {
            let round = item
                .find("options")
                .and_then(|o| o.find("anchor"))
                .is_some_and(|a| a.text(0) == Ok("circle"));
            let mut outlines = pad_outlines(item, if round { "circle" } else { "rect" })?;
            for part in item.find("primitives").into_iter().flat_map(Node::values) {
                outlines.extend(drawn_outline(part)?);
            }
            return Ok(outlines);
        }
        other => return error(item.line, format!("there is no pad shape \"{other}\"")),
    }])
}

/// A Bezier curve is cut into so many lines; on one of 10 mm they stay within about 1000 nm.
const CURVE_PARTS: i32 = 64;

/// The copper of a `gr_` or `fp_` drawing. Texts, pictures and what else there is give nothing.
fn drawn_outline(item: &Node) -> Result<Option<Outline>, Error> {
    let kind = item
        .name()
        .strip_prefix("gr_")
        .or(item.name().strip_prefix("fp_"))
        .unwrap_or("");
    if !["line", "arc", "circle", "rect", "poly", "curve"].contains(&kind) {
        return Ok(None);
    }
    let width = item
        .find("width")
        .or(item.find("stroke").and_then(|s| s.find("width")))
        .map_or(Ok(0), |w| w.length(0))?;
    let filled = item
        .find("fill")
        .map_or(kind == "poly", |f| matches!(f.text(0), Ok("yes" | "solid")));
    let at = |name| item.child(name).and_then(point);
    let mut radius = width / 2;
    let mut corners = match kind {
        "line" => return Ok(Some((vec![at("start")?, at("end")?], radius, false))),
        "arc" => return Ok(Some((arc_points(at("start")?, at("mid")?, at("end")?), radius, false))),
        "curve" => {
            let ends = points(item.child("pts")?)?;
            let &[a, b, c, d] = &ends[..] else {
                return error(item.line, "a curve needs four points");
            };
            let along = |i: i32| {
                let (t, s) = (i as f64 / CURVE_PARTS as f64, 1.0 - i as f64 / CURVE_PARTS as f64);
                let mix = |a: i64, b: i64, c: i64, d: i64| {
                    (s * s * s * a as f64
                        + 3.0 * s * s * t * b as f64
                        + 3.0 * s * t * t * c as f64
                        + t * t * t * d as f64)
                        .round() as i64
                };
                Point {
                    x: mix(a.x, b.x, c.x, d.x),
                    y: mix(a.y, b.y, c.y, d.y),
                }
            };
            return Ok(Some(((0..=CURVE_PARTS).map(along).collect(), radius, false)));
        }
        "circle" => {
            let (center, size) = (at("center")?, at("center")?.distance(at("end")?));
            if filled {
                radius += size.round() as i64;
                vec![center]
            } else {
                circle_points((center.x as f64, center.y as f64), size, 0.0, std::f64::consts::TAU)
            }
        }
        "rect" => {
            let (a, b) = (at("start")?, at("end")?);
            vec![a, Point { x: b.x, y: a.y }, b, Point { x: a.x, y: b.y }]
        }
        _ => points(item.child("pts")?)?,
    };
    if !filled {
        corners.extend(corners.first().copied());
    }
    Ok(Some((corners, radius, filled)))
}

#[cfg(test)]
mod tests {
    use super::pin_name;

    #[test]
    fn a_pin_name_is_kept_only_if_it_says_something() {
        for (name, number, kept) in [
            ("VDD", "8", "VDD"),
            ("VCC_2", "2", "VCC"),
            ("U0RXD/GPIO3_34", "34", "U0RXD/GPIO3"),
            ("A_1", "2", "A_1"),
            ("+", "1", "+"),
            ("~", "1", ""),
            ("~_1", "1", ""),
            ("1_1", "1", ""),
            ("2", "2", ""),
            ("Pin_3", "3", ""),
            ("Pin_3_3", "3", ""),
            ("", "1", ""),
        ] {
            assert_eq!(pin_name(name, number), kept, "{name}");
        }
    }
}
