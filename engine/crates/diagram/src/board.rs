//! Writes a Wokwi diagram as the text form of a board, with the settings that belong to it.

use crate::controllers::{self, Controller, Role};
use crate::{Diagram, Part, Pin, find, merge, modules};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A board that can be opened, and what became of the diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    /// One part per line: `NAME VALUE: PIN=NET ...`.
    pub board: String,
    /// The settings file that belongs to it.
    pub settings: Value,
    /// Name of the part that takes the program, and its chip. Both are empty for a circuit that
    /// has a supply and no controller.
    /// Of several controller boards these are the first in the diagram.
    pub controller: String,
    pub chip: String,
    /// Every controller board, in the order of the diagram.
    pub controllers: Vec<Board>,
    /// Names on the board by the ids of the diagram.
    pub names: BTreeMap<String, String>,
    /// Nets on the board by the wired pins of the diagram, as `id:pin`.
    pub nets: BTreeMap<String, String>,
    /// Parts without a translation, as `id (kind)`. They are not on the board.
    pub missing: Vec<String>,
    /// What was assumed or works differently.
    pub notes: Vec<String>,
}

/// A controller board of an imported diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    /// Its id in the diagram and its name on the board.
    pub id: String,
    pub name: String,
    pub chip: String,
    /// Name of the part that reads its serial text; empty if that comes from its USB port alone.
    pub monitor: String,
}

/// A controller board while it is translated.
struct Host<'a> {
    part: &'a Part,
    controller: Controller,
    /// What the names of its supplies and pads begin with: nothing for the first one, `esp2.`
    /// for another.
    prefix: String,
}

impl Host<'_> {
    fn pad(&self, number: u8) -> String {
        format!("{}{}", self.prefix, self.controller.pad(number))
    }

    fn net_name(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
}

/// The serial monitor of the diagram, which is not a part.
const MONITOR: &str = "$serialMonitor";

/// The inputs of USB converters pull an open line high. On the RP2040 that would fight the
/// pull-down its pins start with.
const MONITOR_PULL: &str = "47k";

/// Pull-up resistors on the usual display module.
pub(crate) const DISPLAY_PULL: &str = "4.7k";

/// Translates every part or says by its id and kind why not. An error lists what makes the
/// whole diagram impossible to run; parts without a model only end up in `missing`.
pub fn to_board(diagram: &Diagram) -> Result<Imported, Vec<String>> {
    let controllers: Vec<_> = diagram
        .parts
        .iter()
        .filter_map(|part| controllers::find(&part.kind).map(|found| (part, found)))
        .collect();
    // A circuit of its own needs nothing but a supply, if every part of it is known: an unknown
    // one could be the controller.
    let known = diagram.parts.iter().all(|part| pins(&part.kind).is_some());
    let supplied = diagram.parts.iter().any(|part| part.kind == "wokwi-vcc");
    if controllers.is_empty() && !(known && supplied) {
        let mut problems = vec!["the diagram has no controller board that can be simulated".to_owned()];
        if known {
            problems.push("for a circuit without one, add a 5 V supply".to_owned());
        }
        problems.extend(diagram.parts.iter().map(|part| format!("not known: {}", label(part))));
        return Err(problems);
    }
    let mut translation = Translation::new(diagram);
    let hosts: Vec<Host> = controllers
        .into_iter()
        .enumerate()
        .map(|(index, (part, controller))| {
            let prefix = if index == 0 {
                String::new()
            } else {
                format!("{}.", translation.names[&part.id])
            };
            Host {
                part,
                controller,
                prefix,
            }
        })
        .collect();
    translation.logic = hosts.first().map_or("3V3", |host| host.controller.logic());
    translation.join_pins(&hosts);
    translation.name_nets(&hosts);
    let monitors = translation.monitor_owner(&hosts);
    let mut boards = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        // The monitor's wires count for the board they lead to; the others have their own reader.
        let wired = if monitors == Some(index) {
            translation.wired(MONITOR)
        } else {
            Vec::new()
        };
        boards.push(translation.controller(host, index, &wired));
    }
    if hosts.is_empty() && translation.rail("5V") != "-" {
        let part = diagram.parts.iter().find(|part| part.kind == "wokwi-vcc");
        translation.supply("5V", "5V", part, "bench");
    }
    for part in &diagram.parts {
        translation.part(part);
    }
    translation.finish(boards)
}

fn label(part: &Part) -> String {
    format!("{} ({})", part.id, part.kind)
}

/// The pins that a kind has. Pins joined inside the part stand together.
fn pins(kind: &str) -> Option<&'static [&'static [&'static str]]> {
    Some(match kind {
        "wokwi-led" => &[&["A"], &["C"]],
        "wokwi-resistor" | "wokwi-buzzer" => &[&["1"], &["2"]],
        "wokwi-pushbutton" | "wokwi-pushbutton-6mm" => &[&["1.l", "1.r"], &["2.l", "2.r"]],
        "wokwi-potentiometer" | "wokwi-slide-potentiometer" => &[&["GND"], &["SIG"], &["VCC"]],
        "wokwi-slide-switch" => &[&["1"], &["2"], &["3"]],
        "board-ssd1306" => &[&["GND"], &["VCC"], &["SCL"], &["SDA"]],
        "wokwi-ssd1306" => &[
            &["GND"],
            &["VIN"],
            &["3V3"],
            &["CLK"],
            &["DATA"],
            &["DC"],
            &["RST"],
            &["CS"],
        ],
        "wokwi-ds18b20" | "board-ds18b20" => &[&["GND"], &["DQ"], &["VCC"]],
        "wokwi-lcd1602" | "wokwi-lcd2004" => &[
            &["VSS", "GND"],
            &["VDD", "VCC"],
            &["V0"],
            &["RS"],
            &["RW"],
            &["E"],
            &["D0"],
            &["D1"],
            &["D2"],
            &["D3"],
            &["D4"],
            &["D5"],
            &["D6"],
            &["D7"],
            &["A"],
            &["K"],
            &["SDA"],
            &["SCL"],
        ],
        "wokwi-servo" => &[&["GND"], &["V+"], &["PWM"]],
        "wokwi-hc-sr04" => &[&["VCC"], &["TRIG"], &["ECHO"], &["GND"]],
        "wokwi-dht22" => &[&["VCC"], &["SDA"], &["NC"], &["GND"]],
        "wokwi-membrane-keypad" => &[&["R1"], &["R2"], &["R3"], &["R4"], &["C1"], &["C2"], &["C3"], &["C4"]],
        "wokwi-neopixel" => &[&["VDD"], &["DOUT"], &["VSS"], &["DIN"]],
        "wokwi-gnd" => &[&["GND"]],
        "wokwi-vcc" => &[&["VCC"]],
        "wokwi-junction" => &[&["J"]],
        // A label on the drawing.
        "wokwi-text" => &[],
        _ => return modules::pins(kind),
    })
}

pub(crate) struct Translation<'a> {
    pub(crate) diagram: &'a Diagram,
    indexes: BTreeMap<Pin, usize>,
    parents: Vec<usize>,
    ranks: Vec<u8>,
    nets: BTreeMap<usize, String>,
    taken: BTreeSet<String>,
    lines: Vec<String>,
    settings: Map<String, Value>,
    start: Vec<Value>,
    pub(crate) names: BTreeMap<String, String>,
    /// The supply that logic parts of the diagram work from: that of the first controller's pins.
    pub(crate) logic: &'static str,
    missing: Vec<String>,
    notes: Vec<String>,
    problems: Vec<String>,
    /// Nets that have their supply.
    fed: BTreeSet<String>,
}

fn rail(name: &str) -> Pin {
    // No part has an empty id.
    Pin {
        part: String::new(),
        pin: name.to_owned(),
    }
}

/// Only signs that the text form can hold.
pub(crate) fn plain(text: &str) -> String {
    let sign = |c: char| {
        if c.is_alphanumeric() || "-_.".contains(c) {
            c
        } else {
            '_'
        }
    };
    text.chars().map(sign).collect()
}

/// `220`, `4.7k` or `1M`, also with a unit, in ohms.
fn ohms(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let number: f64 = text[..end].parse().ok()?;
    let factor = match text[end..].trim_start().trim_end_matches(['Ω', 'Ω']).trim_end() {
        "" | "R" | "ohm" | "ohms" => 1.0,
        "k" | "K" => 1e3,
        "M" => 1e6,
        "m" => 1e-3,
        _ => return None,
    };
    Some(number * factor)
}

impl<'a> Translation<'a> {
    fn new(diagram: &'a Diagram) -> Self {
        let mut translation = Self {
            diagram,
            indexes: BTreeMap::new(),
            parents: Vec::new(),
            ranks: Vec::new(),
            nets: BTreeMap::new(),
            taken: BTreeSet::new(),
            lines: Vec::new(),
            settings: Map::new(),
            start: Vec::new(),
            names: BTreeMap::new(),
            logic: "3V3",
            missing: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            fed: BTreeSet::new(),
        };
        for part in &diagram.parts {
            let name = translation.free(plain(&part.id));
            translation.names.insert(part.id.clone(), name);
        }
        for net in &diagram.nets {
            for pin in &net.pins[1..] {
                translation.join(&net.pins[0], pin);
            }
        }
        translation
    }

    /// A name for a part or net that nothing else has.
    pub(crate) fn free(&mut self, wanted: String) -> String {
        let mut name = wanted.clone();
        let mut count = 2;
        while !self.taken.insert(name.clone()) {
            name = format!("{wanted}_{count}");
            count += 1;
        }
        name
    }

    fn at(&mut self, pin: &Pin) -> usize {
        if let Some(&index) = self.indexes.get(pin) {
            return index;
        }
        let index = self.parents.len();
        self.parents.push(index);
        self.ranks.push(0);
        self.indexes.insert(pin.clone(), index);
        index
    }

    fn join(&mut self, left: &Pin, right: &Pin) {
        let (left, right) = (self.at(left), self.at(right));
        merge(&mut self.parents, &mut self.ranks, left, right);
    }

    fn root(&mut self, pin: &Pin) -> usize {
        let index = self.at(pin);
        find(&mut self.parents, index)
    }

    /// The pins of a part that have wires.
    fn wired(&self, part: &str) -> Vec<Pin> {
        let all = self.diagram.nets.iter().flat_map(|net| &net.pins);
        all.filter(|pin| pin.part == part).cloned().collect()
    }

    /// Joins what is connected inside the parts, and all grounds and supplies.
    fn join_pins(&mut self, hosts: &[Host]) {
        for host in hosts {
            let part = host.part;
            for pin in self.wired(&part.id) {
                match host.controller.role(&pin.pin) {
                    // All boards share their ground, as their USB plugs on one computer do.
                    Some(Role::Ground) => self.join(&pin, &rail("GND")),
                    // Each board has its own regulator and its own USB supply.
                    Some(Role::Volts3) => self.join(&pin, &rail(&host.net_name("3V3"))),
                    Some(Role::Volts5) => self.join(&pin, &rail(&host.net_name("5V"))),
                    // Pins with one number are one pad, whatever the board calls them.
                    Some(Role::Gpio(number)) => self.join(&pin, &rail(&host.pad(number))),
                    Some(Role::Reset) => self.join(&pin, &rail(&host.net_name("reset"))),
                    Some(Role::Unused) => self.notes.push(format!(
                        "{}: pin {} is wired but does nothing here",
                        label(part),
                        pin.pin
                    )),
                    None => self.problems.push(format!("{} has no pin {}", label(part), pin.pin)),
                }
            }
        }
        for part in &self.diagram.parts {
            let Some(groups) = pins(&part.kind) else {
                continue;
            };
            for pin in self.wired(&part.id) {
                if !groups.iter().any(|group| group.contains(&pin.pin.as_str())) {
                    self.problems.push(format!("{} has no pin {}", label(part), pin.pin));
                }
            }
            let pin = |name: &str| Pin {
                part: part.id.clone(),
                pin: name.to_owned(),
            };
            for group in groups {
                for other in &group[1..] {
                    self.join(&pin(group[0]), &pin(other));
                }
            }
            match part.kind.as_str() {
                "wokwi-gnd" => self.join(&pin("GND"), &rail("GND")),
                "wokwi-vcc" => self.join(&pin("VCC"), &rail("5V")),
                _ => {}
            }
        }
        let mut volts3: Vec<_> = hosts.iter().map(|host| host.net_name("3V3")).collect();
        let mut volts5: Vec<_> = hosts.iter().map(|host| host.net_name("5V")).collect();
        if hosts.is_empty() {
            (volts3, volts5) = (vec!["3V3".to_owned()], vec!["5V".to_owned()]);
        }
        let ground = "GND".to_owned();
        let grounded = volts3.iter().chain(&volts5).map(|supply| (&ground, supply));
        let crossed = volts3
            .iter()
            .flat_map(|left| volts5.iter().map(move |right| (left, right)));
        for (left, right) in grounded.chain(crossed) {
            if self.root(&rail(left)) == self.root(&rail(right)) {
                self.problems
                    .push(format!("a short circuit: {left} and {right} are wired together"));
            }
        }
    }

    /// Supplies by their volts, wires at a controller by its pin, all others by their first part.
    fn name_nets(&mut self, hosts: &[Host]) {
        let mut supplies = vec!["GND".to_owned(), "3V3".to_owned(), "5V".to_owned()];
        for host in hosts.iter().skip(1) {
            supplies.extend([host.net_name("3V3"), host.net_name("5V")]);
        }
        for name in supplies {
            let root = self.root(&rail(&name));
            self.taken.insert(name.clone());
            self.nets.entry(root).or_insert(name);
        }
        for host in hosts {
            let controller = &host.controller;
            let mut numbers: BTreeSet<u8> = self
                .wired(&host.part.id)
                .iter()
                .filter_map(|pin| match controller.role(&pin.pin) {
                    Some(Role::Gpio(number)) => Some(number),
                    _ => None,
                })
                .collect();
            numbers.extend(controller.boot);
            numbers.extend(controller.lamp.map(|lamp| lamp.0));
            numbers.insert(controller.serial.0);
            if controller.converter() {
                numbers.insert(controller.serial.1);
            }
            for number in numbers {
                let name = host.pad(number);
                let root = self.root(&rail(&name));
                if !self.nets.contains_key(&root) {
                    let name = self.free(name);
                    self.nets.insert(root, name);
                }
            }
            let root = self.root(&rail(&host.net_name("reset")));
            if !self.nets.contains_key(&root) {
                let name = self.free(host.net_name(controller.reset));
                self.nets.insert(root, name);
            }
        }
        for net in &self.diagram.nets {
            let root = self.root(&net.pins[0]);
            if self.nets.contains_key(&root) {
                continue;
            }
            let pin = net.pins.iter().find(|pin| pin.part != MONITOR).unwrap_or(&net.pins[0]);
            let name = plain(&format!("{}-{}", pin.part, pin.pin));
            let name = self.free(name);
            self.nets.insert(root, name);
        }
    }

    /// The board that the wires of the monitor lead to, else the first one.
    fn monitor_owner(&mut self, hosts: &[Host]) -> Option<usize> {
        let mut wired = self.wired(MONITOR);
        // What the board sends says more than what it gets.
        wired.sort_by_key(|pin| pin.pin != "RX");
        for pin in wired {
            let root = self.root(&pin);
            for (index, host) in hosts.iter().enumerate() {
                if self.wired(&host.part.id).iter().any(|pin| self.root(pin) == root) {
                    return Some(index);
                }
            }
        }
        (!hosts.is_empty()).then_some(0)
    }

    /// The net at a pin; a pin without a wire gets a net of its own.
    pub(crate) fn net(&mut self, part: &Part, pin: &str) -> String {
        let root = self.root(&Pin {
            part: part.id.clone(),
            pin: pin.to_owned(),
        });
        self.nets.get(&root).cloned().unwrap_or_else(|| "-".to_owned())
    }

    pub(crate) fn rail(&mut self, name: &str) -> String {
        let root = self.root(&rail(name));
        self.nets.get(&root).cloned().unwrap_or_else(|| "-".to_owned())
    }

    pub(crate) fn write(&mut self, name: &str, value: &str, symbol: &str, pins: &[(&str, String)], settings: Value) {
        // A part with no wire at all is not on the board: its line could not be read.
        if pins.is_empty() {
            return;
        }
        let pins: Vec<_> = pins.iter().map(|(pin, net)| format!("{pin}={net}")).collect();
        self.lines
            .push(format!("{name} {value} Symbol={symbol}: {}", pins.join(" ")));
        // The kind is written down, because a rule could take an id such as `p1` for a connector.
        self.settings.insert(name.to_owned(), settings);
    }

    pub(crate) fn resistor(&mut self, name: String, value: &str, from: String, to: String) {
        let name = self.free(name);
        let settings = json!({"kind": "resistor", "value": value});
        self.write(&name, value, "Device:R", &[("1", from), ("2", to)], settings);
    }

    /// The supply `supply-NET` that somebody plugs in, unless the net has one. The part it is
    /// plugged into says in `power` what it is, and in `powerLimit` how many amperes it gives.
    fn supply(&mut self, net: &str, volts: &str, part: Option<&Part>, usual: &str) {
        if !self.fed.insert(net.to_owned()) {
            return;
        }
        let name = self.free(format!("supply-{net}"));
        let attribute = |key: &str| part?.attributes.get(key).filter(|text| !text.is_empty());
        let mut settings = json!({"kind": "source", "type": attribute("power").map_or(usual, String::as_str)});
        for (key, setting) in [("powerLimit", "limit"), ("powerVolts", "v")] {
            if let Some(number) = attribute(key) {
                settings[setting] = json!(number);
            }
        }
        if settings["type"] == "battery" {
            settings = json!({"kind": "battery", "mah": 2000, "soc": 0.8});
        }
        let pins = [("1", net.to_owned()), ("2", "GND".to_owned())];
        self.write(&name, volts, "Simulation_SPICE:VDC", &pins, settings);
        if let Some(part) = part {
            self.names.insert(format!("{}:supply", part.id), name);
        }
    }

    /// The regulator of a controller board: what it gives comes out of the 5 V.
    fn regulator(&mut self, net: &str, feed: &str, limit: Option<&str>) {
        if !self.fed.insert(net.to_owned()) {
            return;
        }
        let name = self.free(format!("supply-{net}"));
        let pins = [
            ("1", net.to_owned()),
            ("2", "GND".to_owned()),
            ("FEED", feed.to_owned()),
        ];
        let mut settings = json!({"kind": "source"});
        if let Some(amps) = limit {
            settings["limit"] = json!(amps);
        }
        self.write(&name, "3.3V", "Simulation_SPICE:VDC", &pins, settings);
    }

    /// Writes a controller board with what it carries. `wired` are the monitor's pins if its
    /// wires lead to this board.
    fn controller(&mut self, host: &Host, index: usize, wired: &[Pin]) -> Board {
        let (part, controller) = (host.part, &host.controller);
        let volts3 = self.rail(&host.net_name("3V3"));
        let volts5 = self.rail(&host.net_name("5V"));
        let logic = self.rail(&host.net_name(controller.logic()));
        // The AVR boards give at most 50 mA at their 3.3 V pin.
        self.regulator(&volts3, &volts5, (controller.logic() == "5V").then_some("0.05"));
        self.supply(&volts5, "5V", Some(part), "laptop");

        let name = self.names[&part.id].clone();
        let mut pins: Vec<(String, String)> = Vec::new();
        for supply in controller.supplies {
            pins.push(((*supply).to_owned(), logic.clone()));
        }
        pins.push(("GND".to_owned(), "GND".to_owned()));
        pins.push((controller.reset.to_owned(), self.rail(&host.net_name("reset"))));
        for number in 0..=u8::MAX {
            if self.indexes.contains_key(&rail(&host.pad(number))) {
                let net = self.rail(&host.pad(number));
                pins.push((controller.pad(number), net));
            }
        }
        let pins: Vec<_> = pins.iter().map(|(pin, net)| (pin.as_str(), net.clone())).collect();
        let settings = json!({"kind": "mcu", "chip": controller.chip});
        self.write(&name, controller.value, "Wokwi:Controller", &pins, settings);

        // What the board carries besides its chip.
        let reset = self.rail(&host.net_name("reset"));
        self.resistor(format!("{name}-{}", controller.reset), "10k", logic.clone(), reset);
        if let Some(number) = controller.boot {
            let net = self.rail(&host.pad(number));
            self.resistor(format!("{name}-BOOT"), "10k", logic.clone(), net);
        }
        if let Some((number, color, series)) = controller.lamp {
            let net = self.rail(&host.pad(number));
            let middle = self.free(format!("{name}-LAMP"));
            // A lamp that is low to light hangs from the supply instead of going to ground.
            let (from, to) = if controller.lamp_low {
                (logic.clone(), net)
            } else {
                (net, "GND".to_owned())
            };
            self.resistor(format!("{name}-R"), series, from, middle.clone());
            let lamp = self.free(format!("{name}-LED"));
            let pins = [("A", middle), ("K", to)];
            self.write(
                &lamp,
                color,
                "Device:LED",
                &pins,
                json!({"kind": "led", "color": color}),
            );
            self.names.insert(format!("{}:led", part.id), lamp);
        }
        if let Some(note) = controller.note {
            self.notes.push(format!("{}: {note}", label(part)));
        }
        let monitor = self.serial(host, index, wired);
        Board {
            id: part.id.clone(),
            name,
            chip: controller.chip.to_owned(),
            monitor,
        }
    }

    /// Nothing but the controller and the monitor is on the net of this pin.
    fn free_for_monitor(&mut self, controller: &Part, pin: &Pin) -> bool {
        let root = self.root(pin);
        let others = self.diagram.nets.iter().flat_map(|net| net.pins.clone());
        let others: Vec<_> = others
            .filter(|pin| pin.part != controller.id && pin.part != MONITOR)
            .collect();
        !others.iter().any(|pin| self.root(pin) == root)
    }

    /// Text goes to the monitor from the pin wired to it, else from the first serial port unless
    /// the diagram uses that pin for something else. Answers the name of the reader.
    fn serial(&mut self, host: &Host, index: usize, wired: &[Pin]) -> String {
        let (part, controller) = (host.part, &host.controller);
        // The attribute of the board in Wokwi's guide to the ESP32: the monitor is at the chip's
        // USB port instead of the pins, so the chip itself is what the monitor's name stands for.
        let interface = part.attributes.get("serialInterface").map(|text| text.trim());
        if controller.usb_serial() && interface == Some("USB_SERIAL_JTAG") {
            if index == 0 {
                self.names.insert(MONITOR.to_owned(), self.names[&part.id].clone());
            }
            return String::new();
        }
        let monitor = |pin: &str| Pin {
            part: MONITOR.to_owned(),
            pin: pin.to_owned(),
        };
        let output = rail(&host.pad(controller.serial.0));
        let from = if wired.contains(&monitor("RX")) {
            monitor("RX")
        } else {
            if !self.free_for_monitor(part, &output) {
                self.notes.push(format!(
                    "{} is used by other parts, so no serial text is read from it",
                    host.pad(controller.serial.0)
                ));
                return String::new();
            }
            output
        };
        // What is typed goes to the wired pin. Boards with a USB converter have that wire on them.
        let own = rail(&host.pad(controller.serial.1));
        let input = if wired.contains(&monitor("TX")) {
            let root = self.root(&monitor("TX"));
            self.nets.get(&root).cloned()
        } else if controller.converter() && self.free_for_monitor(part, &own) {
            let root = self.root(&own);
            self.nets.get(&root).cloned()
        } else {
            None
        };
        let input = input.unwrap_or_else(|| "-".to_owned());
        let root = self.root(&from);
        let net = self.nets.get(&root).cloned().unwrap_or_else(|| "-".to_owned());
        let name = if index == 0 {
            self.free("monitor".to_owned())
        } else {
            self.free(format!("monitor-{}", self.names[&part.id]))
        };
        // A test script reads the serial text under the name the diagram has for it.
        if index == 0 {
            self.names.insert(MONITOR.to_owned(), name.clone());
        } else {
            self.names.insert(format!("{}:monitor", part.id), name.clone());
        }
        let pins = [
            ("VCC", self.rail(&host.net_name(controller.logic()))),
            ("GND", "GND".to_owned()),
            ("RXD", net),
            ("TXD", input),
        ];
        let mut settings = json!({"kind": "terminal", "iq": 0});
        if controller.converter() {
            settings["pullup"] = json!(MONITOR_PULL);
        }
        // Programs for the AVR boards usually send at 9600 baud.
        if controller.chip == "atmega328p" {
            settings["baud"] = json!("9600");
        }
        self.write(&name, "monitor", "Wokwi:Monitor", &pins, settings);
        name
    }

    fn part(&mut self, part: &Part) {
        if controllers::find(&part.kind).is_some() {
            return;
        }
        if pins(&part.kind).is_none() {
            self.missing.push(label(part));
            self.lines
                .push(format!(" // not simulated: {}", label(part).replace(['\n', '\r'], " ")));
            return;
        }
        if self.module(part) {
            return;
        }
        let name = self.names[&part.id].clone();
        let attribute = |key: &str| {
            part.attributes
                .get(key)
                .map(|text| text.trim())
                .filter(|text| !text.is_empty())
        };
        match part.kind.as_str() {
            "wokwi-led" => {
                let color = self.led_color(part, attribute("color").unwrap_or("red"));
                let pins = [("A", self.net(part, "A")), ("K", self.net(part, "C"))];
                self.write(
                    &name,
                    color,
                    "Device:LED",
                    &pins,
                    json!({"kind": "led", "color": color}),
                );
            }
            "wokwi-resistor" => {
                let text = attribute("value").unwrap_or("1000");
                let Some(ohms) = ohms(text) else {
                    self.problems
                        .push(format!("{}: the value {text:?} is not a resistance", label(part)));
                    return;
                };
                // The solver has no resistor of exactly zero.
                let settings = json!({"kind": "resistor", "value": ohms.max(1e-3).to_string()});
                let pins = [("1", self.net(part, "1")), ("2", self.net(part, "2"))];
                self.write(&name, &plain(text), "Device:R", &pins, settings);
            }
            "wokwi-pushbutton" | "wokwi-pushbutton-6mm" => {
                let pins = [("1", self.net(part, "1.l")), ("2", self.net(part, "2.l"))];
                let mut settings = json!({"kind": "button"});
                if attribute("bounce") == Some("0") {
                    settings["bounce"] = json!("0");
                }
                self.write(&name, "button", "Switch:SW_Push", &pins, settings);
            }
            "wokwi-potentiometer" | "wokwi-slide-potentiometer" => {
                // The position goes from 0 to 1023, the reading of a 10 bit converter.
                let at = attribute("value").map_or(Some(0.0), |text| text.parse::<f64>().ok());
                let Some(at) = at.filter(|at| at.is_finite()) else {
                    self.problems
                        .push(format!("{}: its value is not a number", label(part)));
                    return;
                };
                let at = (at / 1023.0).clamp(0.0, 1.0);
                let pins = [
                    ("1", self.net(part, "GND")),
                    ("2", self.net(part, "SIG")),
                    ("3", self.net(part, "VCC")),
                ];
                let settings = json!({"kind": "pot", "value": "10k", "at": format!("{at:.4}")});
                self.write(&name, "10k", "Device:R_Potentiometer", &pins, settings);
            }
            "wokwi-slide-switch" => {
                let rest = if attribute("value") == Some("1") { "23" } else { "12" };
                let pins = [
                    ("1", self.net(part, "1")),
                    ("2", self.net(part, "2")),
                    ("3", self.net(part, "3")),
                ];
                let settings = json!({"kind": "selector", "rest": rest});
                self.write(&name, "slide", "Switch:SW_SPDT", &pins, settings);
            }
            "wokwi-buzzer" => {
                let pins = [("1", self.net(part, "1")), ("2", self.net(part, "2"))];
                let settings = json!({"kind": "buzzer", "type": "piezo"});
                self.write(&name, "piezo", "Device:Buzzer", &pins, settings);
            }
            "wokwi-neopixel" => {
                let pins = ["VDD", "DOUT", "VSS", "DIN"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "WS2812B", "LED:WS2812B", &pins, json!({"kind": "ws2812"}));
            }
            "wokwi-ds18b20" | "board-ds18b20" => {
                let pins = ["GND", "DQ", "VCC"].map(|pin| (pin, self.net(part, pin)));
                self.write(
                    &name,
                    "DS18B20",
                    "Sensor_Temperature:DS18B20",
                    &pins,
                    json!({"kind": "ds18b20"}),
                );
                self.starts_at(part, "temperature", "temp");
            }
            "wokwi-servo" => {
                let pins = [
                    ("PWM", self.net(part, "PWM")),
                    ("VCC", self.net(part, "V+")),
                    ("GND", self.net(part, "GND")),
                ];
                self.write(&name, "SG90", "Motor:Motor_Servo", &pins, json!({"kind": "servo"}));
            }
            "wokwi-hc-sr04" => {
                let pins = ["VCC", "TRIG", "ECHO", "GND"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "HC-SR04", "Sensor:HC-SR04", &pins, json!({"kind": "sonar"}));
                self.starts_at(part, "distance", "distance");
            }
            "wokwi-dht22" => {
                let pins = [
                    ("VDD", self.net(part, "VCC")),
                    ("DATA", self.net(part, "SDA")),
                    ("GND", self.net(part, "GND")),
                ];
                self.write(&name, "DHT22", "Sensor:DHT22", &pins, json!({"kind": "dht"}));
                self.starts_at(part, "temperature", "temp");
                self.starts_at(part, "humidity", "humidity");
            }
            "wokwi-lcd1602" | "wokwi-lcd2004" => {
                let (columns, rows) = if part.kind == "wokwi-lcd2004" { (20, 4) } else { (16, 2) };
                let mut settings = json!({"kind": "lcd", "cols": columns, "rows": rows});
                let names: &[&str] = if attribute("pins") == Some("i2c") {
                    settings["addr"] = json!(attribute("i2cAddress").unwrap_or("0x27"));
                    &["GND", "VCC", "SDA", "SCL"]
                } else {
                    &[
                        "VSS", "VDD", "RS", "RW", "E", "D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7", "A", "K",
                    ]
                };
                let pins: Vec<_> = names.iter().map(|&pin| (pin, self.net(part, pin))).collect();
                let value = if rows == 4 { "LCD2004" } else { "LCD1602" };
                self.write(&name, value, "Display_Character:HD44780", &pins, settings);
            }
            "wokwi-membrane-keypad" => {
                let columns = if attribute("columns") == Some("3") { 3 } else { 4 };
                let names = ["R1", "R2", "R3", "R4", "C1", "C2", "C3", "C4"];
                let pins: Vec<_> = names[..4 + columns]
                    .iter()
                    .map(|&pin| (pin, self.net(part, pin)))
                    .collect();
                let settings = json!({"kind": "keypad", "rows": 4, "cols": columns});
                self.write(&name, "keypad", "Switch:Keypad", &pins, settings);
            }
            "board-ssd1306" => self.display(part, "VCC", "SCL", "SDA"),
            "wokwi-ssd1306" => {
                // The module makes its 3.3 V from VIN; whichever of the two is wired feeds it.
                let supply = if self.net(part, "3V3") == "-" { "VIN" } else { "3V3" };
                self.display(part, supply, "CLK", "DATA");
            }
            _ => {}
        }
    }

    /// A command given before the program runs.
    pub(crate) fn start_with(&mut self, command: Value) {
        self.start.push(command);
    }

    /// A reading the part has from the start, if the drawing names one.
    pub(crate) fn starts_at(&mut self, part: &Part, attribute: &str, command: &str) {
        let Some(text) = part.attributes.get(attribute) else {
            return;
        };
        match text.trim().parse::<f64>() {
            Ok(value) => {
                let name = &self.names[&part.id];
                self.start.push(json!({"part": name, "do": command, "value": value}));
            }
            Err(_) => self
                .problems
                .push(format!("{}: its {attribute} is not a number", label(part))),
        }
    }

    /// A command with a text that the part is given at the start; the part checks it.
    pub(crate) fn start_text(&mut self, part: &Part, command: &str, value: &str) {
        let name = &self.names[&part.id];
        self.start.push(json!({"part": name, "do": command, "value": value}));
    }

    pub(crate) fn problem(&mut self, part: &Part, text: &str) {
        self.problems.push(format!("{} {text}", label(part)));
    }

    pub(crate) fn note(&mut self, part: &Part, text: &str) {
        self.notes.push(format!("{}: {text}", label(part)));
    }

    fn display(&mut self, part: &Part, supply: &str, clock: &str, data: &str) {
        let name = self.names[&part.id].clone();
        let address = part.attributes.get("i2cAddress").map_or("0x3c", |text| text.trim());
        let hex = address
            .strip_prefix("0x")
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if hex.is_none() {
            self.problems
                .push(format!("{}: {address:?} is not an I2C address", label(part)));
        }
        let (volts, clock, data) = (self.net(part, supply), self.net(part, clock), self.net(part, data));
        let pins = [
            ("GND", self.net(part, "GND")),
            ("VCC", volts.clone()),
            ("SCL", clock.clone()),
            ("SDA", data.clone()),
        ];
        let settings = json!({"kind": "ssd1306", "addr": address});
        self.write(&name, "SSD1306", "Display:SSD1306", &pins, settings);
        if volts == "-" {
            self.notes.push(format!("{} has no supply", label(part)));
            return;
        }
        for (line, net) in [("SCL", clock), ("SDA", data)] {
            if net != "-" {
                self.resistor(format!("{name}-{line}"), DISPLAY_PULL, volts.clone(), net);
            }
        }
        self.notes.push(format!(
            "{}: with the {DISPLAY_PULL} pull-up resistors of the usual module",
            label(part)
        ));
    }

    /// The nearest colour that the LED model has a forward voltage for.
    pub(crate) fn led_color(&mut self, part: &Part, color: &str) -> &'static str {
        match color.to_ascii_lowercase().as_str() {
            "red" => "red",
            "orange" => "orange",
            "yellow" | "gold" => "yellow",
            "green" | "limegreen" | "lime" => "green",
            "blue" => "blue",
            "cyan" => "cyan",
            "white" => "white",
            "pink" | "purple" | "magenta" | "violet" => "pink",
            _ => {
                self.notes.push(format!(
                    "{}: the colour {color:?} counts as red for its voltage",
                    label(part)
                ));
                "red"
            }
        }
    }

    /// The net of every pin with a wire.
    fn wires(&mut self) -> BTreeMap<String, String> {
        let diagram = self.diagram;
        let mut wires = BTreeMap::new();
        for pin in diagram.nets.iter().flat_map(|net| &net.pins) {
            let root = self.root(pin);
            if let Some(net) = self.nets.get(&root) {
                wires.insert(format!("{}:{}", pin.part, pin.pin), net.clone());
            }
        }
        wires
    }

    fn finish(mut self, controllers: Vec<Board>) -> Result<Imported, Vec<String>> {
        if !self.problems.is_empty() {
            return Err(self.problems);
        }
        let nets = self.wires();
        let mut settings = json!({"board": "board.txt", "parts": self.settings});
        if !self.start.is_empty() {
            settings["start"] = json!(self.start);
        }
        Ok(Imported {
            board: self.lines.join("\n") + "\n",
            settings,
            controller: controllers.first().map_or_else(String::new, |board| board.name.clone()),
            chip: controllers.first().map_or_else(String::new, |board| board.chip.clone()),
            controllers,
            names: self.names,
            nets,
            missing: self.missing,
            notes: self.notes,
        })
    }
}
