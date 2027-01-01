//! Rules that choose a part model, and the basic electrical models.

mod a4988;
mod acs712;
mod adxl345;
mod apa102;
mod as5600;
mod basic;
mod bh1750;
mod bipolar;
mod bmp280;
mod breakout;
mod buffers;
mod cable;
mod car;
mod charge;
mod comparator;
mod compass;
mod contacts;
mod converters;
mod dac;
mod dcs;
mod dfplayer;
mod dht;
mod display;
mod dpdt;
mod ds1307;
mod encoder;
mod expander;
mod fan;
mod fat;
mod fram;
mod hbridge;
mod hc165;
mod heat;
mod ht16k33;
mod humidity;
mod hx711;
mod i2c;
mod i2s;
mod igniter;
mod ili9341;
mod infrared;
mod inmp441;
mod keypad;
mod lcd;
mod lis3mdl;
mod logic;
mod max6373;
mod max7219;
mod mcp2515;
mod mcp3x0x;
mod motor;
mod mpr121;
mod mpu6050;
mod onewire;
mod opamp;
mod optocoupler;
mod packages;
mod pca9685;
mod pcd8544;
mod pcm5102;
mod power;
mod radio;
mod rail;
mod rgb;
mod rtc;
mod sd;
mod sensor;
mod servo;
mod shunt;
mod solar;
mod sonar;
pub mod sound;
mod spi;
mod st77xx;
mod st7920;
mod stepper;
mod switching;
mod tca9548a;
mod terminal;
mod thermocouple;
mod timer555;
mod tlc5947;
mod tm1637;
mod tmc2209;
mod transceiver;
mod translators;
mod vl53l0x;
mod watch;
mod wires;

use crate::design::Part;
use crate::device::Device;
use std::collections::BTreeMap;

/// Number in base units and the text after it: `4k7`, `100n`, `10uF/16V`.
pub fn value(text: &str) -> Option<(f64, String)> {
    let text = text.trim();
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != 'e' && c != 'E' && c != '+')
        .unwrap_or(text.len());
    let (mut number, mut rest) = (&text[..end], &text[end..]);
    if number.parse::<f64>().is_err() {
        let cut = number
            .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
            .unwrap_or(number.len());
        (number, rest) = (&text[..cut], &text[cut..]);
    }
    let decimal = number.contains('.');
    let mut number: f64 = number.parse().ok()?;
    let rest = rest.trim_start();
    let mut chars = rest.chars();
    let (multiplier, letter) = match chars.next() {
        Some('p') => (1e-12, true),
        Some('n') => (1e-9, true),
        Some('f') => (1e-15, true),
        Some('u' | 'µ' | 'μ') => (1e-6, true),
        Some('m') if !rest.starts_with("mm") => (1e-3, true),
        Some('k' | 'K') => (1e3, true),
        Some('M') => (1e6, true),
        Some('G') => (1e9, true),
        Some('R' | 'V' | 'A') => (1.0, true),
        _ => (1.0, false),
    };
    let mut tail = if letter { chars.as_str() } else { rest };
    let digits = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
    if letter && digits > 0 && !decimal {
        number +=
            tail[..digits].parse::<f64>().ok()? / 10f64.powi(digits as i32) * if number < 0.0 { -1.0 } else { 1.0 };
        tail = &tail[digits..];
    }
    for unit in ["ohms", "ohm", "Ohm", "OHM", "Ω", "Hz", "HZ", "F", "H", "V", "A", "W"] {
        if let Some(after) = tail.strip_prefix(unit) {
            tail = after;
            break;
        }
    }
    Some((
        number * multiplier,
        tail.trim_start_matches(['/', ' ', ',', '_', '-']).into(),
    ))
}

pub fn with_unit(text: &str, unit: char) -> Option<f64> {
    text.split([' ', '/', ',', '_', ';']).find_map(|word| {
        let word = word.trim_start_matches(['(', '<', '±', '+']).trim_end_matches(')');
        if !word.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return None;
        }
        let body = word
            .strip_suffix(unit)
            .or_else(|| word.contains(unit).then_some(word))?;
        value(body).map(|value| value.0)
    })
}

#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub kind: String,
    pub params: BTreeMap<String, String>,
    pub source: String,
    pub by: String,
}

impl Spec {
    pub fn num(&self, key: &str, default: f64) -> f64 {
        self.opt(key).unwrap_or(default)
    }

    pub fn opt(&self, key: &str) -> Option<f64> {
        let text = self.params.get(key)?;
        if let Some(hex) = text.strip_prefix("0x") {
            return u32::from_str_radix(hex, 16).ok().map(|number| number as f64);
        }
        value(text).map(|value| value.0)
    }

    pub fn text<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.params.get(key).map_or(default, String::as_str)
    }

    pub fn points(&self, key: &str) -> Vec<(f64, f64)> {
        self.text(key, "")
            .split(',')
            .filter_map(|point| point.split_once('@'))
            .filter_map(|(a, b)| Some((value(a)?.0, value(b)?.0)))
            .collect()
    }
}

#[derive(Clone, Debug)]
struct Rule {
    kind: String,
    patterns: Vec<String>,
    params: BTreeMap<String, String>,
    pins: Vec<(String, String)>,
    source: String,
    line: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    rules: Vec<Rule>,
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .flat_map(char::to_uppercase)
        .collect()
}

pub fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') => (0..=text.len()).any(|index| glob(&pattern[1..], &text[index..])),
        Some(b'?') => !text.is_empty() && glob(&pattern[1..], &text[1..]),
        Some(c) => text.first() == Some(c) && glob(&pattern[1..], &text[1..]),
    }
}

impl Rule {
    fn parse(text: &str, line: usize) -> Result<Rule, String> {
        let columns: Vec<_> = text.split('|').map(str::trim).collect();
        if columns.len() < 2 {
            return Err(format!(
                "rule line {line}: expected `kind | patterns | params | pins | source`"
            ));
        }
        let pairs = |text: &str| {
            text.split_whitespace()
                .filter_map(|word| word.split_once('='))
                .map(|(key, value)| (key.into(), value.into()))
                .collect::<Vec<_>>()
        };
        let get = |index: usize| columns.get(index).copied().unwrap_or("");
        Ok(Rule {
            kind: columns[0].into(),
            patterns: columns[1].split_whitespace().map(String::from).collect(),
            params: pairs(get(2)).into_iter().collect(),
            pins: pairs(get(3)),
            source: get(4).into(),
            line,
        })
    }

    fn matches(&self, part: &Part) -> bool {
        let symbol = part.symbol.rsplit(':').next().unwrap_or("");
        let names = [
            part.value.as_str(),
            part.field(&[
                "MPN",
                "Manufacturer Part Number",
                "Mfr. Part #",
                "PartNumber",
                "Part Number",
            ])
            .unwrap_or(""),
            symbol,
        ];
        let one = |pattern: &str| {
            let matches =
                |pattern: &str, text: &str| !text.is_empty() && glob(plain(pattern).as_bytes(), plain(text).as_bytes());
            match pattern.split_once(':') {
                Some(("s", pattern)) => matches(pattern, &part.symbol) || matches(pattern, symbol),
                Some(("!s", pattern)) => !(matches(pattern, &part.symbol) || matches(pattern, symbol)),
                Some(("f", pattern)) => {
                    matches(pattern, &part.footprint)
                        || matches(pattern, part.footprint.rsplit(':').next().unwrap_or(""))
                }
                Some(("r", pattern)) => part
                    .short()
                    .trim_end_matches(|c: char| c.is_ascii_digit() || c == '?')
                    .eq_ignore_ascii_case(pattern),
                _ => names.iter().any(|name| matches(pattern, name)),
            }
        };
        self.patterns.iter().any(|pattern| pattern.split('&').all(one))
    }
}

impl Table {
    pub fn standard() -> Table {
        let mut table = Table::default();
        table.add(include_str!("rules.txt"), false).expect("built-in rules");
        table
    }

    pub fn add(&mut self, text: &str, first: bool) -> Result<(), String> {
        let mut new = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                new.push(Rule::parse(line, index + 1)?);
            }
        }
        if first {
            new.append(&mut self.rules);
        }
        self.rules.extend(new);
        Ok(())
    }

    pub fn find(&self, part: &mut Part) -> Option<Spec> {
        let rule = self.rules.iter().find(|rule| rule.matches(part))?;
        for (number, name) in &rule.pins {
            for pin in part.pins.iter_mut().filter(|pin| pin.number == *number) {
                if pin.function == pin.given || pin.function == "~" || pin.function == pin.number {
                    pin.function = name.clone();
                }
            }
        }
        // Settings beside the part itself win over the rule: `Sim.Params=ohm=8,w=5`.
        let mut params = rule.params.clone();
        let own = part.field(&["Sim.Params"]).unwrap_or("");
        params.extend(
            own.split([',', ' '])
                .filter_map(|word| word.split_once('='))
                .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        Some(Spec {
            kind: rule.kind.clone(),
            params,
            source: rule.source.clone(),
            by: format!("rule {}", rule.line),
        })
    }
}

pub enum Made {
    Device(Box<dyn Device>),
    Chip(String),
    Open,
    /// The part is known, but the project does not give what its model needs.
    Missing(&'static str, String),
}

pub fn make(spec: &Spec, part: &Part) -> Result<Made, String> {
    if spec.kind == "open" {
        return Ok(Made::Open);
    }
    if spec.kind == "solar" {
        return Ok(match solar::make(spec, part) {
            Ok(device) => Made::Device(device),
            Err(why) => Made::Missing("solar-ratings", why),
        });
    }
    if spec.kind == "mcu" {
        return Ok(Made::Chip(spec.text("chip", &part.value).into()));
    }
    basic::make(spec, part)
        .or_else(|| a4988::make(spec, part))
        .or_else(|| power::make(spec, part))
        .or_else(|| charge::make(spec, part))
        .or_else(|| contacts::make(spec, part))
        .or_else(|| breakout::make(spec, part))
        .or_else(|| rgb::make(spec, part))
        .or_else(|| sound::make(spec, part))
        .or_else(|| i2c::make(spec, part))
        .or_else(|| i2s::make(spec, part))
        .or_else(|| inmp441::make(spec, part))
        .or_else(|| pcm5102::make(spec, part))
        .or_else(|| dfplayer::make(spec, part))
        .or_else(|| spi::make(spec, part))
        .or_else(|| display::make(spec, part))
        .or_else(|| onewire::make(spec, part))
        .or_else(|| dht::make(spec, part))
        .or_else(|| sonar::make(spec, part))
        .or_else(|| servo::make(spec, part))
        .or_else(|| keypad::make(spec, part))
        .or_else(|| lcd::make(spec, part))
        .or_else(|| heat::make(spec, part))
        .or_else(|| hx711::make(spec, part))
        .or_else(|| infrared::make(spec, part))
        .or_else(|| encoder::make(spec, part))
        .or_else(|| fan::make(spec, part))
        .or_else(|| st7920::make(spec, part))
        .or_else(|| sd::make(spec, part))
        .or_else(|| stepper::make(spec, part))
        .or_else(|| terminal::make(spec, part))
        .or_else(|| tmc2209::make(spec, part))
        .or_else(|| transceiver::make(spec, part))
        .or_else(|| ds1307::make(spec, part))
        .or_else(|| mpu6050::make(spec, part))
        .or_else(|| ili9341::make(spec, part))
        .or_else(|| max7219::make(spec, part))
        .or_else(|| mcp2515::make(spec, part))
        .or_else(|| expander::make(spec, part))
        .or_else(|| converters::make(spec, part))
        .or_else(|| bmp280::make(spec, part))
        .or_else(|| hc165::make(spec, part))
        .or_else(|| buffers::make(spec, part))
        .or_else(|| translators::make(spec, part))
        .or_else(|| packages::make(spec, part))
        .or_else(|| sensor::make(spec, part))
        .or_else(|| logic::make(spec, part))
        .or_else(|| tm1637::make(spec, part))
        .or_else(|| dpdt::make(spec, part))
        .or_else(|| humidity::make(spec, part))
        .or_else(|| bh1750::make(spec, part))
        .or_else(|| as5600::make(spec, part))
        .or_else(|| vl53l0x::make(spec, part))
        .or_else(|| mcp3x0x::make(spec, part))
        .or_else(|| pca9685::make(spec, part))
        .or_else(|| tca9548a::make(spec, part))
        .or_else(|| motor::make(spec, part))
        .or_else(|| hbridge::make(spec, part))
        .or_else(|| st77xx::make(spec, part))
        .or_else(|| pcd8544::make(spec, part))
        .or_else(|| bipolar::make(spec, part))
        .or_else(|| rtc::make(spec, part))
        .or_else(|| dac::make(spec, part))
        .or_else(|| acs712::make(spec, part))
        .or_else(|| thermocouple::make(spec, part))
        .or_else(|| compass::make(spec, part))
        .or_else(|| adxl345::make(spec, part))
        .or_else(|| opamp::make(spec, part))
        .or_else(|| comparator::make(spec, part))
        .or_else(|| timer555::make(spec, part))
        .or_else(|| shunt::make(spec, part))
        .or_else(|| optocoupler::make(spec, part))
        .or_else(|| igniter::make(spec, part))
        .or_else(|| switching::make(spec, part))
        .or_else(|| ht16k33::make(spec, part))
        .or_else(|| mpr121::make(spec, part))
        .or_else(|| apa102::make(spec, part))
        .or_else(|| tlc5947::make(spec, part))
        .or_else(|| cable::make(spec, part))
        .or_else(|| car::make(spec, part))
        .or_else(|| lis3mdl::make(spec, part))
        .or_else(|| fram::make(spec, part))
        .or_else(|| radio::make(spec, part))
        .or_else(|| max6373::make(spec, part))
        .ok_or_else(|| format!("no model called {:?}", spec.kind))?
        .map(Made::Device)
}

pub(crate) fn boxed(device: impl Device + 'static) -> Option<Result<Box<dyn Device>, String>> {
    Some(Ok(Box::new(device)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        for (text, expected) in [
            ("4k7", 4700.0),
            ("100n", 1e-7),
            ("0R1", 0.1),
            ("10uF/16V", 1e-5),
            ("2.2 kohm 1%", 2200.0),
            ("4R7", 4.7),
            ("1M", 1e6),
            ("22pF", 22e-12),
            ("4.7uH", 4.7e-6),
            ("6V3", 6.3),
            ("33m", 0.033),
            ("1e3", 1000.0),
            ("4µ7", 4.7e-6),
            ("12MHz", 12e6),
            ("20mA", 0.02),
        ] {
            let actual = value(text).unwrap().0;
            assert!((actual - expected).abs() <= expected.abs() * 1e-9, "{text}: {actual}");
        }
        assert!(value("DNP").is_none() && value("LM358").is_none());
        assert_eq!(with_unit("10uF 6V3", 'V'), Some(6.3));
        assert_eq!(with_unit("2.1V 20mA", 'A'), Some(0.02));
    }

    #[test]
    fn a_connector_named_after_a_part_stays_a_connector() {
        let table = Table::standard();
        let kind = |symbol: &str, value: &str| {
            let mut part = Part {
                id: "D1".into(),
                symbol: symbol.into(),
                value: value.into(),
                ..Part::default()
            };
            table.find(&mut part).map(|spec| spec.kind).unwrap_or_default()
        };
        for value in ["LED", "script", "AP2112K-3.3", "2N3904"] {
            assert_eq!(kind("Connector:Conn_01x04", value), "open", "{value}");
        }
        assert_eq!(kind("Device:LED", "LED"), "led");
        assert_eq!(kind("Custom:Script", "script"), "mcu");
        assert_eq!(kind("", "RaspberryPi_Pico"), "mcu");
    }
}
