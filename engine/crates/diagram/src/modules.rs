//! Parts of a diagram that are several parts on a board, and the small modules.

use crate::Part;
use crate::board::{DISPLAY_PULL, Translation, plain};
use serde_json::json;

const SEGMENTS: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "DP"];
const BAR: [(&str, &str); 10] = [
    ("A1", "C1"),
    ("A2", "C2"),
    ("A3", "C3"),
    ("A4", "C4"),
    ("A5", "C5"),
    ("A6", "C6"),
    ("A7", "C7"),
    ("A8", "C8"),
    ("A9", "C9"),
    ("A10", "C10"),
];
const DIP: [(&str, &str); 8] = [
    ("1a", "1b"),
    ("2a", "2b"),
    ("3a", "3b"),
    ("4a", "4b"),
    ("5a", "5b"),
    ("6a", "6b"),
    ("7a", "7b"),
    ("8a", "8b"),
];
/// More pixels than any ring has.
const MOST_PIXELS: usize = 256;

/// The pins of these parts. Pins joined inside the part stand together.
pub(crate) fn pins(kind: &str) -> Option<&'static [&'static [&'static str]]> {
    Some(match kind {
        "wokwi-analog-joystick" => &[&["VCC"], &["VERT"], &["HORZ"], &["SEL"], &["GND"]],
        "wokwi-ky-040" => &[&["CLK"], &["DT"], &["SW"], &["VCC"], &["GND"]],
        "wokwi-rgb-led" => &[&["R"], &["G"], &["B"], &["COM"]],
        "wokwi-7segment" => &[
            &["A"],
            &["B"],
            &["C"],
            &["D"],
            &["E"],
            &["F"],
            &["G"],
            &["DP"],
            &["COM", "COM.1", "COM.2"],
            &["DIG1"],
            &["DIG2"],
            &["DIG3"],
            &["DIG4"],
            &["CLN"],
        ],
        "wokwi-led-bar-graph" => &[
            &["A1"],
            &["A2"],
            &["A3"],
            &["A4"],
            &["A5"],
            &["A6"],
            &["A7"],
            &["A8"],
            &["A9"],
            &["A10"],
            &["C1"],
            &["C2"],
            &["C3"],
            &["C4"],
            &["C5"],
            &["C6"],
            &["C7"],
            &["C8"],
            &["C9"],
            &["C10"],
        ],
        "wokwi-dip-switch-8" => &[
            &["1a"],
            &["2a"],
            &["3a"],
            &["4a"],
            &["5a"],
            &["6a"],
            &["7a"],
            &["8a"],
            &["1b"],
            &["2b"],
            &["3b"],
            &["4b"],
            &["5b"],
            &["6b"],
            &["7b"],
            &["8b"],
        ],
        "wokwi-led-ring" => &[&["GND"], &["VCC"], &["DIN"], &["DOUT"]],
        "wokwi-microsd-card" => &[&["CD"], &["DO"], &["GND"], &["SCK"], &["VCC"], &["DI"], &["CS"]],
        "wokwi-stepper-motor" => &[&["A-"], &["A+"], &["B+"], &["B-"]],
        "wokwi-a4988" => &[
            &["ENABLE"],
            &["MS1"],
            &["MS2"],
            &["MS3"],
            &["RESET"],
            &["SLEEP"],
            &["STEP"],
            &["DIR"],
            &["VMOT"],
            &["GND", "GND.1", "GND.2"],
            &["VDD"],
            &["1A"],
            &["1B"],
            &["2A"],
            &["2B"],
        ],
        "wokwi-ir-receiver" => &[&["GND"], &["VCC"], &["DAT"]],
        "wokwi-ir-remote" => &[],
        // The wires to the load cell are drawn with the part and go nowhere else.
        "wokwi-hx711" => &[
            &["VCC"],
            &["DT"],
            &["SCK"],
            &["GND"],
            &["E+"],
            &["E-"],
            &["A+"],
            &["A-"],
            &["B+"],
            &["B-"],
        ],
        "wokwi-tilt-switch" => &[&["GND"], &["VCC"], &["OUT"]],
        "wokwi-led-matrix" => &[&["DIN"], &["VDD"], &["VSS"], &["DOUT"]],
        "wokwi-ili9341" => &[
            &["VCC"],
            &["GND"],
            &["CS"],
            &["RST"],
            &["D/C"],
            &["MOSI"],
            &["SCK"],
            &["LED"],
            &["MISO"],
        ],
        "wokwi-max7219-matrix" => &[&["VCC"], &["GND"], &["DIN"], &["CS"], &["CLK"], &["DOUT"]],
        "wokwi-ntc-temperature-sensor" => &[&["GND"], &["OUT"], &["VCC"]],
        "wokwi-photoresistor-sensor" => &[&["VCC"], &["GND"], &["DO"], &["AO"]],
        "wokwi-pir-motion-sensor" => &[&["VCC"], &["OUT"], &["GND"]],
        "wokwi-mpu6050" => &[
            &["VCC"],
            &["GND"],
            &["SCL"],
            &["SDA"],
            &["XDA"],
            &["XCL"],
            &["AD0"],
            &["INT"],
        ],
        "simple-tca9548a" => &[
            &["VIN"],
            &["GND"],
            &["SDA"],
            &["SCL"],
            &["RST"],
            &["A0"],
            &["A1"],
            &["A2"],
            &["SD0"],
            &["SC0"],
            &["SD1"],
            &["SC1"],
            &["SD2"],
            &["SC2"],
            &["SD3"],
            &["SC3"],
            &["SD4"],
            &["SC4"],
            &["SD5"],
            &["SC5"],
            &["SD6"],
            &["SC6"],
            &["SD7"],
            &["SC7"],
        ],
        "simple-vl53l0x" => &[&["VIN"], &["GND"], &["SCL"], &["SDA"], &["GPIO1"], &["XSHUT"]],
        "simple-pcm5102" => &[
            &["SCK"],
            &["BCK"],
            &["DIN"],
            &["LCK"],
            &["GND", "GND.2"],
            &["VIN"],
            &["LOUT"],
            &["ROUT"],
        ],
        "simple-inmp441" => &[&["L/R"], &["WS"], &["SCK"], &["SD"], &["VDD"], &["GND"]],
        "simple-dfplayer" => &[
            &["VCC"],
            &["RX"],
            &["TX"],
            &["DAC_R"],
            &["DAC_L"],
            &["SPK2"],
            &["GND", "GND.2"],
            &["SPK1"],
            &["IO1"],
            &["IO2"],
            &["ADKEY1"],
            &["ADKEY2"],
            &["USB+"],
            &["USB-"],
            &["BUSY"],
        ],
        "simple-max98357a" => &[
            &["LRC"],
            &["BCLK"],
            &["DIN"],
            &["GAIN"],
            &["SD"],
            &["GND"],
            &["VIN"],
            &["OUT+"],
            &["OUT-"],
        ],
        "simple-speaker" => &[&["1"], &["2"]],
        "simple-sn65hvd230" => &[&["3V3"], &["GND"], &["CTX"], &["CRX"], &["CANH"], &["CANL"]],
        "simple-mcp2515" => &[
            &["INT"],
            &["SCK"],
            &["SI"],
            &["SO"],
            &["CS"],
            &["GND"],
            &["VCC"],
            &["H"],
            &["L"],
        ],
        "wokwi-ds1307" => &[&["GND"], &["5V"], &["SDA"], &["SCL"], &["SQW"]],
        "wokwi-gas-sensor" | "wokwi-flame-sensor" | "wokwi-small-sound-sensor" | "wokwi-big-sound-sensor" => {
            &[&["VCC"], &["GND"], &["DOUT"], &["AOUT"]]
        }
        "wokwi-heart-beat-sensor" => &[&["VCC"], &["OUT"], &["GND"]],
        "wokwi-tm1637-7segment" => &[&["CLK"], &["DIO"], &["VCC"], &["GND"]],
        "wokwi-ks2e-m-dc5" => &[
            &["COIL1"],
            &["COIL2"],
            &["P1"],
            &["NC1"],
            &["NO1"],
            &["P2"],
            &["NC2"],
            &["NO2"],
        ],
        "wokwi-gate-not" => &[&["IN"], &["OUT"]],
        "wokwi-gate-and-2" | "wokwi-gate-or-2" | "wokwi-gate-nand-2" | "wokwi-gate-nor-2" | "wokwi-gate-xor-2"
        | "wokwi-gate-xnor-2" => &[&["A"], &["B"], &["OUT"]],
        "wokwi-mux-2" => &[&["A"], &["B"], &["SEL"], &["OUT"]],
        "wokwi-flip-flop-d" => &[&["D"], &["CLK"], &["Q"], &["NOTQ"]],
        "wokwi-flip-flop-dr" => &[&["D"], &["CLK"], &["R"], &["Q"], &["NOTQ"]],
        "wokwi-flip-flop-dsr" => &[&["D"], &["CLK"], &["S"], &["R"], &["Q"], &["NOTQ"]],
        "wokwi-clock-generator" => &[&["CLK"]],
        "wokwi-relay-module" => &[&["VCC"], &["GND"], &["IN"], &["NC"], &["COM"], &["NO"]],
        "simple-capacitor" => &[&["1"], &["2"]],
        // Both in the DIP-8 case, pins 1 to 8.
        "simple-ne555" => &[
            &["GND"],
            &["TRIG"],
            &["OUT"],
            &["RESET"],
            &["CONT"],
            &["THRES"],
            &["DISCH"],
            &["VCC"],
        ],
        "simple-lm393" => &[
            &["1OUT"],
            &["1IN-"],
            &["1IN+"],
            &["GND"],
            &["2IN+"],
            &["2IN-"],
            &["2OUT"],
            &["VCC"],
        ],
        // Parts whose value is a model: a name of the part rules or of a SPICE file.
        "simple-diode" => &[&["A"], &["K"]],
        "simple-npn" | "simple-pnp" => &[&["C"], &["B"], &["E"]],
        "simple-nmos" => &[&["D"], &["G"], &["S"]],
        "simple-dip8" => &[&["1"], &["2"], &["3"], &["4"], &["5"], &["6"], &["7"], &["8"]],
        // In the DIP-16 case, pins 1 to 16.
        "simple-cd4017" => &[
            &["Q5"],
            &["Q1"],
            &["Q0"],
            &["Q2"],
            &["Q6"],
            &["Q7"],
            &["Q3"],
            &["VSS"],
            &["Q8"],
            &["Q4"],
            &["Q9"],
            &["COUT"],
            &["INH"],
            &["CLK"],
            &["RST"],
            &["VDD"],
        ],
        "wokwi-74hc595" => &[
            &["DS"],
            &["SHCP"],
            &["STCP"],
            &["OE"],
            &["MR"],
            &["Q0"],
            &["Q1"],
            &["Q2"],
            &["Q3"],
            &["Q4"],
            &["Q5"],
            &["Q6"],
            &["Q7"],
            &["Q7S"],
            &["GND"],
            &["VCC"],
        ],
        _ => return None,
    })
}

/// `100n`, `33u` or `470pF`, in farads.
fn farads(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('F');
    let (number, factor) = [('p', 1e-12), ('n', 1e-9), ('u', 1e-6), ('µ', 1e-6), ('m', 1e-3)]
        .into_iter()
        .find_map(|(letter, factor)| Some((text.strip_suffix(letter)?, factor)))
        .unwrap_or((text, 1.0));
    let farads = number.trim().parse::<f64>().ok()? * factor;
    (farads > 0.0 && farads < 1.0).then_some(farads)
}

impl Translation<'_> {
    /// One of several parts that a part of the diagram stands for. It is known as `id:piece`,
    /// and the first one also as `id`.
    fn piece(&mut self, part: &Part, piece: &str) -> String {
        let name = self.free(format!("{}-{piece}", self.names[&part.id]));
        self.names.insert(format!("{}:{piece}", part.id), name.clone());
        name
    }

    fn known_as(&mut self, part: &Part, piece: &str) {
        let name = self.names[&format!("{}:{piece}", part.id)].clone();
        self.names.insert(part.id.clone(), name);
    }

    fn lamp(&mut self, part: &Part, piece: &str, color: &str, anode: String, cathode: String) {
        let name = self.piece(part, piece);
        let settings = json!({"kind": "led", "color": color});
        self.write(&name, color, "Device:LED", &[("A", anode), ("K", cathode)], settings);
    }

    /// Writes the parts of this module. False if it is none of them.
    pub(crate) fn module(&mut self, part: &Part) -> bool {
        let attribute = |key: &str| {
            let text = part.attributes.get(key).map(|text| text.trim());
            text.filter(|text| !text.is_empty())
        };
        let name = self.names[&part.id].clone();
        match part.kind.as_str() {
            "wokwi-analog-joystick" => {
                let (ground, supply) = (self.net(part, "GND"), self.net(part, "VCC"));
                for (piece, pin) in [("x", "HORZ"), ("y", "VERT")] {
                    let pins = [("1", ground.clone()), ("2", self.net(part, pin)), ("3", supply.clone())];
                    let settings = json!({"kind": "pot", "value": "10k", "at": "0.5"});
                    let name = self.piece(part, piece);
                    self.write(&name, "10k", "Device:R_Potentiometer", &pins, settings);
                }
                let mut settings = json!({"kind": "button"});
                if attribute("bounce") == Some("0") {
                    settings["bounce"] = json!("0");
                }
                let pins = [("1", self.net(part, "SEL")), ("2", ground)];
                let name = self.piece(part, "button");
                self.write(&name, "button", "Switch:SW_Push", &pins, settings);
                self.known_as(part, "x");
            }
            "wokwi-ky-040" => {
                let ground = self.net(part, "GND");
                let pins = [
                    ("A", self.net(part, "CLK")),
                    ("B", self.net(part, "DT")),
                    ("C", ground.clone()),
                    ("S1", self.net(part, "SW")),
                    ("S2", ground),
                ];
                let symbol = "Device:RotaryEncoder_Switch";
                self.write(&name, "KY-040", symbol, &pins, json!({"kind": "encoder"}));
                for pin in ["CLK", "DT"] {
                    let (supply, line) = (self.net(part, "VCC"), self.net(part, pin));
                    self.resistor(format!("{name}-{pin}"), "10k", supply, line);
                }
            }
            "wokwi-rgb-led" => {
                let anode = attribute("common") != Some("cathode");
                for (pin, color) in [("R", "red"), ("G", "green"), ("B", "blue")] {
                    let (line, common) = (self.net(part, pin), self.net(part, "COM"));
                    let (from, to) = if anode { (common, line) } else { (line, common) };
                    self.lamp(part, pin, color, from, to);
                }
                self.known_as(part, "R");
            }
            "wokwi-7segment" => {
                let anode = attribute("common") != Some("cathode");
                let color = self.led_color(part, attribute("color").unwrap_or("red"));
                let digits = attribute("digits").map_or(Some(1), |text| text.parse::<usize>().ok());
                let Some(digits) = digits.filter(|digits| (1..=4).contains(digits)) else {
                    self.problem(part, "has one to four digits");
                    return true;
                };
                for digit in 1..=digits {
                    let common = if digits == 1 {
                        "COM".to_owned()
                    } else {
                        format!("DIG{digit}")
                    };
                    for segment in SEGMENTS {
                        let (line, common) = (self.net(part, segment), self.net(part, &common));
                        let (from, to) = if anode { (common, line) } else { (line, common) };
                        self.lamp(part, &format!("{digit}{segment}"), color, from, to);
                    }
                }
                if attribute("colon") == Some("1") {
                    self.note(part, "the colon stays dark");
                }
                self.known_as(part, "1A");
            }
            "wokwi-led-bar-graph" => {
                let wanted = attribute("color").unwrap_or("red");
                let own = match wanted {
                    "GYR" | "BCYR" => None,
                    color => Some(self.led_color(part, color)),
                };
                for (k, (anode, cathode)) in BAR.into_iter().enumerate() {
                    // From A1, the top, downwards. The docs name the colours of the two special
                    // values but not how many segments each has; the counts are those of the
                    // part's published drawing element.
                    let color = own.unwrap_or(match (wanted, k) {
                        ("GYR", 0..=4) => "green",
                        ("BCYR", 0) => "blue",
                        ("BCYR", 1..=4) => "cyan",
                        (_, 5..=7) => "yellow",
                        _ => "red",
                    });
                    let (from, to) = (self.net(part, anode), self.net(part, cathode));
                    self.lamp(part, &format!("{}", k + 1), color, from, to);
                }
                self.known_as(part, "1");
            }
            "wokwi-dip-switch-8" => {
                for (k, (left, right)) in DIP.into_iter().enumerate() {
                    let pins = [("1", self.net(part, left)), ("2", self.net(part, right))];
                    let name = self.piece(part, &format!("{}", k + 1));
                    self.write(&name, "switch", "Switch:SW_DIP_x01", &pins, json!({"kind": "switch"}));
                }
                self.known_as(part, "1");
            }
            "wokwi-led-ring" => {
                let pixels = attribute("pixels").map_or(Some(16), |text| text.parse::<usize>().ok());
                let Some(pixels) = pixels.filter(|pixels| (1..=MOST_PIXELS).contains(pixels)) else {
                    self.problem(part, "has 1 to 256 pixels");
                    return true;
                };
                let (supply, ground) = (self.net(part, "VCC"), self.net(part, "GND"));
                let mut line = self.net(part, "DIN");
                for k in 1..=pixels {
                    let next = if k == pixels {
                        self.net(part, "DOUT")
                    } else {
                        self.free(format!("{name}-{k}-DOUT"))
                    };
                    let pins = [
                        ("VDD", supply.clone()),
                        ("DOUT", next.clone()),
                        ("VSS", ground.clone()),
                        ("DIN", line),
                    ];
                    let name = self.piece(part, &format!("{k}"));
                    self.write(&name, "WS2812B", "LED:WS2812B", &pins, json!({"kind": "ws2812"}));
                    line = next;
                }
                self.known_as(part, "1");
            }
            // In the simulator there is always a card and its detect pin is not connected (docs
            // of the part), so `CD` stays out. The card starts formatted and empty; whoever has
            // the files of the project puts them on it with the same command.
            "wokwi-microsd-card" => {
                let pins = ["VCC", "GND", "SCK", "DI", "DO", "CS"].map(|pin| (pin, self.net(part, pin)));
                // The volume of 64 MB and the megabyte in front of it.
                let settings = json!({"kind": "sd", "bytes": "68157440"});
                self.write(&name, "microSD", "Connector:Micro_SD_Card", &pins, settings);
                self.start_with(json!({"part": name, "do": "files", "value": {}}));
            }
            "wokwi-stepper-motor" => {
                // Steps of one turn: 200, times the gear ratio (public docs of the part).
                let ratio = attribute("gearRatio").unwrap_or("1:1");
                let ratio = ratio.split_once(':').and_then(|(out, input)| {
                    let (out, input) = (out.trim().parse::<f64>().ok()?, input.trim().parse::<f64>().ok()?);
                    (out > 0.0 && input > 0.0).then(|| out / input)
                });
                let Some(ratio) = ratio else {
                    self.problem(part, "has a gear ratio such as 2:1");
                    return true;
                };
                // A shaft with nothing on it but its own friction.
                let settings = json!({"kind": "steppermotor", "steps": (200.0 * ratio).to_string(),
                    "kg": "0", "at": "0", "load": "0.005"});
                let pins = ["A+", "A-", "B+", "B-"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "stepper", "Motor:Stepper_Motor_bipolar", &pins, settings);
            }
            "wokwi-a4988" => {
                let names = [
                    "VDD", "GND", "VMOT", "STEP", "DIR", "ENABLE", "MS1", "MS2", "MS3", "RESET", "SLEEP", "1A", "1B",
                    "2A", "2B",
                ];
                let pins = names.map(|pin| (pin, self.net(part, pin)));
                // The docs: VMOT is not used in the simulation.
                let settings = json!({"kind": "a4988", "vmin": "0"});
                self.write(&name, "A4988", "Driver_Motor:Pololu_Breakout_A4988", &pins, settings);
            }
            "wokwi-ir-receiver" => {
                let pins = ["VCC", "GND", "DAT"].map(|pin| (pin, self.net(part, pin)));
                self.write(
                    &name,
                    "VS1838B",
                    "Interface_Optical:IR_Receiver",
                    &pins,
                    json!({"kind": "irreceiver"}),
                );
            }
            // The light of the remote reaches every receiver of the diagram.
            "wokwi-ir-remote" => {
                let receivers = self
                    .diagram
                    .parts
                    .iter()
                    .filter(|part| part.kind == "wokwi-ir-receiver");
                let to: Vec<_> = receivers.map(|part| self.names[&part.id].clone()).collect();
                if to.is_empty() {
                    self.note(part, "there is no receiver in the diagram");
                }
                // It has no pins; a line of the board text needs one.
                let pins = [("1", "-".to_owned())];
                let settings = json!({"kind": "irremote", "to": to.join(",")});
                self.write(&name, "IR-remote", "Wokwi:IR_Remote", &pins, settings);
            }
            "wokwi-hx711" => {
                // The most the cell takes; the docs name the three values of `type`.
                let most = match attribute("type").unwrap_or("50kg") {
                    "5kg" => "5",
                    "50kg" | "gauge" => "50",
                    _ => {
                        self.problem(part, "has the type 50kg, 5kg or gauge");
                        return true;
                    }
                };
                let pins = ["VCC", "DT", "SCK", "GND"].map(|pin| (pin, self.net(part, pin)));
                let settings = json!({"kind": "hx711", "max": most});
                self.write(&name, "HX711", "Sensor:HX711", &pins, settings);
            }
            // A ball between two contacts and a pull-up: low while the part is level, high once
            // it is tilted. The docs have no page for it, so the levels are our choice.
            "wokwi-tilt-switch" => {
                let (supply, output, ground) = (self.net(part, "VCC"), self.net(part, "OUT"), self.net(part, "GND"));
                let settings = json!({"kind": "selector", "rest": "12"});
                let pins = [("1", output.clone()), ("2", ground)];
                self.write(&name, "tilt", "Switch:SW_Tilt", &pins, settings);
                self.resistor(format!("{name}-R"), "10k", supply, output);
            }
            "wokwi-led-matrix" => {
                // One part for the whole panel: see `rgb.rs` for why.
                let side = |key| attribute(key).map_or(Some(8), |text| text.parse::<usize>().ok());
                let pixels = side("rows")
                    .zip(side("cols"))
                    .map(|(rows, cols)| rows.saturating_mul(cols));
                let Some(pixels) = pixels.filter(|pixels| (1..=1024).contains(pixels)) else {
                    self.problem(part, "has 1 to 1024 pixels");
                    return true;
                };
                // The layout only says where on the panel each pixel of the chain sits.
                if !matches!(attribute("layout"), None | Some("serpentine")) {
                    self.problem(part, "has the layout \"serpentine\" or none");
                    return true;
                }
                let pins = ["VDD", "DOUT", "VSS", "DIN"].map(|pin| (pin, self.net(part, pin)));
                let settings = json!({"kind": "ws2812", "pixels": pixels.to_string()});
                self.write(&name, "WS2812B", "LED:WS2812B", &pins, settings);
            }
            "wokwi-ili9341" => {
                let mut pins = Vec::new();
                for (pin, written) in [
                    ("VCC", "VCC"),
                    ("GND", "GND"),
                    ("CS", "CS"),
                    ("D/C", "DC"),
                    ("MOSI", "MOSI"),
                    ("SCK", "SCK"),
                    ("MISO", "MISO"),
                    ("RST", "RST"),
                ] {
                    let net = self.net(part, pin);
                    // Without a wire these two are left out: a floating reset would hold it.
                    if net != "-" || !["MISO", "RST"].contains(&pin) {
                        pins.push((written, net));
                    }
                }
                let mut settings = json!({"kind": "ili9341"});
                for (from, to) in [
                    ("flipHorizontal", "flipx"),
                    ("flipVertical", "flipy"),
                    ("swapXY", "swapxy"),
                ] {
                    if attribute(from) == Some("1") {
                        settings[to] = json!("1");
                    }
                }
                self.write(&name, "ILI9341", "Display:ILI9341", &pins, settings);
            }
            "wokwi-max7219-matrix" => {
                let chain = attribute("chain").map_or(Some(1), |text| text.parse::<usize>().ok());
                let Some(chain) = chain.filter(|chain| (1..=32).contains(chain)) else {
                    self.problem(part, "has a chain of 1 to 32 units");
                    return true;
                };
                let layout = attribute("layout").unwrap_or("parola");
                if !matches!(layout, "parola" | "fc16") {
                    self.problem(part, "has the layout \"parola\" or \"fc16\"");
                    return true;
                }
                let mut pins: Vec<_> = ["VCC", "GND", "DIN", "CS", "CLK"]
                    .map(|pin| (pin, self.net(part, pin)))
                    .into();
                let output = self.net(part, "DOUT");
                if output != "-" {
                    pins.push(("DOUT", output));
                }
                let settings = json!({"kind": "max7219", "chain": chain.to_string(), "layout": layout});
                self.write(&name, "MAX7219", "Display:MAX7219_Matrix", &pins, settings);
            }
            "wokwi-ntc-temperature-sensor" => {
                let (supply, output, ground) = (self.net(part, "VCC"), self.net(part, "OUT"), self.net(part, "GND"));
                let beta = attribute("beta").unwrap_or("3950");
                let settings = json!({"kind": "ntc", "value": "10k", "beta": beta});
                let pins = [("1", output.clone()), ("2", ground)];
                self.write(&name, "10k", "Device:Thermistor_NTC", &pins, settings);
                self.resistor(format!("{name}-R"), "10k", supply, output);
                self.starts_at(part, "temperature", "temp");
            }
            "wokwi-photoresistor-sensor" => {
                let mut settings = json!({"kind": "light"});
                for key in ["lux", "threshold", "rl10", "gamma"] {
                    if let Some(value) = attribute(key) {
                        settings[key] = json!(value);
                    }
                }
                let pins = ["VCC", "GND", "DO", "AO"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "photoresistor", "Sensor:Light", &pins, settings);
            }
            // Gas: ppm and threshold as Wokwi's page names them. The pages of the others are
            // missing, so `level` and `bpm` are our own names.
            "wokwi-gas-sensor" | "wokwi-flame-sensor" | "wokwi-small-sound-sensor" | "wokwi-big-sound-sensor" => {
                let gas = part.kind == "wokwi-gas-sensor";
                let (kind, value) = if gas { ("gas", "MQ-2") } else { ("level", "sensor") };
                let mut settings = json!({"kind": kind});
                for key in [if gas { "ppm" } else { "level" }, "threshold"] {
                    if let Some(value) = attribute(key) {
                        settings[key] = json!(value);
                    }
                }
                let pins = ["VCC", "GND", "DOUT", "AOUT"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, value, "Sensor:Module", &pins, settings);
            }
            "wokwi-heart-beat-sensor" => {
                let mut settings = json!({"kind": "heartbeat"});
                if let Some(value) = attribute("bpm") {
                    settings["bpm"] = json!(value);
                }
                let pins = ["VCC", "GND", "OUT"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "heartbeat", "Sensor:Module", &pins, settings);
            }
            "wokwi-tm1637-7segment" => {
                let pins = ["VCC", "GND", "CLK", "DIO"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "TM1637", "Display:TM1637", &pins, json!({"kind": "tm1637"}));
            }
            "wokwi-ks2e-m-dc5" => {
                let names = ["COIL1", "COIL2", "P1", "NC1", "NO1", "P2", "NC2", "NO2"];
                let pins = names.map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "KS2E-M-DC5", "Relay:DPDT", &pins, json!({"kind": "dpdt"}));
            }
            // Logic works from the supply of the controller's pins.
            "wokwi-gate-not"
            | "wokwi-gate-and-2"
            | "wokwi-gate-or-2"
            | "wokwi-gate-nand-2"
            | "wokwi-gate-nor-2"
            | "wokwi-gate-xor-2"
            | "wokwi-gate-xnor-2"
            | "wokwi-mux-2"
            | "wokwi-flip-flop-d"
            | "wokwi-flip-flop-dr"
            | "wokwi-flip-flop-dsr" => {
                let mut pins = vec![("VCC", self.rail(self.logic)), ("GND", self.rail("GND"))];
                for group in self::pins(&part.kind).expect("listed above") {
                    let net = self.net(part, group[0]);
                    // An input without a wire is left out and reads low.
                    if net != "-" {
                        pins.push((group[0], net));
                    } else if ["OUT", "Q", "NOTQ"].contains(&group[0]) {
                        let free = self.free(format!("{name}-{}", group[0]));
                        pins.push((group[0], free));
                    }
                }
                let (value, symbol, settings) = match part.kind.strip_prefix("wokwi-gate-") {
                    Some(gate) => {
                        let op = gate.trim_end_matches("-2");
                        (op, "Logic:Gate", json!({"kind": "gate", "op": op}))
                    }
                    None if part.kind == "wokwi-mux-2" => ("mux", "Logic:Gate", json!({"kind": "gate", "op": "mux"})),
                    None => ("DFF", "Logic:FlipFlop", json!({"kind": "flipflop"})),
                };
                self.write(&name, value, symbol, &pins, settings);
            }
            // `frequency` in Hz, with `k` or `m` for a thousand or a million; 10k if not said.
            "wokwi-clock-generator" => {
                let text = attribute("frequency").unwrap_or("10k");
                let (number, factor) = match text.strip_suffix(['k', 'K']) {
                    Some(number) => (number, 1e3),
                    None => text
                        .strip_suffix(['m', 'M'])
                        .map_or((text, 1.0), |number| (number, 1e6)),
                };
                let Some(hertz) = number.trim().parse::<f64>().ok().filter(|hertz| *hertz > 0.0) else {
                    self.problem(part, "has a frequency such as 1, 10k or 1.3m");
                    return true;
                };
                let hertz = hertz * factor;
                if hertz > 100e3 {
                    self.note(part, "a clock above 100 kHz makes the simulation slow");
                }
                let pins = [
                    ("VCC", self.rail(self.logic)),
                    ("GND", self.rail("GND")),
                    ("CLK", self.net(part, "CLK")),
                ];
                let settings = json!({"kind": "clock", "hertz": hertz.to_string()});
                self.write(&name, text, "Logic:Clock", &pins, settings);
            }
            "wokwi-pir-motion-sensor" => {
                let mut settings = json!({"kind": "motion"});
                for (from, to) in [
                    ("delayTime", "delay"),
                    ("inhibitTime", "inhibit"),
                    ("retrigger", "retrigger"),
                ] {
                    if let Some(value) = attribute(from) {
                        settings[to] = json!(value);
                    }
                }
                let pins = ["VCC", "GND", "OUT"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "HC-SR501", "Sensor:HC-SR501", &pins, settings);
            }
            "wokwi-relay-module" => {
                let transistor = attribute("transistor").unwrap_or("npn");
                let settings = json!({"kind": "relay", "transistor": transistor});
                let pins = ["VCC", "GND", "IN", "NC", "COM", "NO"].map(|pin| (pin, self.net(part, pin)));
                self.write(&name, "SRD-05VDC", "Relay:Module", &pins, settings);
            }
            "wokwi-74hc595" => {
                let mut pins = Vec::new();
                for group in self::pins(&part.kind).expect("listed above") {
                    let net = self.net(part, group[0]);
                    // These two have a level even without a wire; so says the part's description.
                    if net != "-" || !["OE", "MR"].contains(&group[0]) {
                        pins.push((group[0], net));
                    }
                }
                self.write(&name, "74HC595", "74xx:74HC595", &pins, json!({"kind": "hc595"}));
            }
            // `value` in farads, with `p`, `n`, `u` or `m`; 100n if not said.
            "simple-capacitor" => {
                let text = attribute("value").unwrap_or("100n");
                let Some(farads) = farads(text) else {
                    self.problem(part, "has a capacitance such as 100n or 33u");
                    return true;
                };
                let settings = json!({"kind": "capacitor", "value": farads.to_string()});
                let pins = [("1", self.net(part, "1")), ("2", self.net(part, "2"))];
                self.write(&name, &plain(text), "Device:C", &pins, settings);
            }
            // No settings: the rule of the chip's name gives its values from the data sheet.
            "simple-ne555" | "simple-lm393" => {
                let (value, symbol) = if part.kind == "simple-ne555" {
                    ("NE555", "Timer:NE555P")
                } else {
                    ("LM393", "Comparator:LM393")
                };
                let groups = self::pins(&part.kind).expect("listed above");
                let pins: Vec<_> = groups
                    .iter()
                    .map(|group| (group[0], self.net(part, group[0])))
                    .filter(|(_, net)| net != "-")
                    .collect();
                self.write(&name, value, symbol, &pins, json!({}));
            }
            // The name of the model is the part's value; the page checks that it is known. The
            // part is called `model-ID`, so that no rule for a kind of name takes it for another.
            "simple-diode" | "simple-npn" | "simple-pnp" | "simple-nmos" | "simple-dip8" => {
                let (usual, symbol) = match part.kind.as_str() {
                    "simple-diode" => ("1N4148", "Model:diode"),
                    "simple-npn" => ("2N3904", "Model:npn"),
                    "simple-pnp" => ("2N3906", "Model:pnp"),
                    "simple-nmos" => ("IRLZ44N", "Model:nmos"),
                    _ => ("", "Model:dip8"),
                };
                let model = plain(attribute("model").unwrap_or(usual));
                let own = self.free(format!("model-{name}"));
                self.names.insert(part.id.clone(), own.clone());
                let groups = self::pins(&part.kind).expect("listed above");
                let pins: Vec<_> = groups
                    .iter()
                    .map(|group| (group[0], self.net(part, group[0])))
                    .filter(|(_, net)| net != "-")
                    .collect();
                let value = if model.is_empty() { "none" } else { &model };
                self.write(&own, value, symbol, &pins, json!({"model": model}));
            }
            "simple-cd4017" => {
                let groups = self::pins(&part.kind).expect("listed above");
                let pins: Vec<_> = groups
                    .iter()
                    .map(|group| (group[0], self.net(part, group[0])))
                    .filter(|(_, net)| net != "-")
                    .collect();
                self.write(&name, "CD4017", "4xxx:4017", &pins, json!({}));
            }
            // Parts of our own, as the small boards that are sold: the names of their pins are
            // those of the models.
            "simple-tca9548a" | "simple-vl53l0x" | "simple-pcm5102" | "simple-inmp441" | "simple-dfplayer"
            | "simple-max98357a" | "simple-speaker" => {
                let (value, settings) = match part.kind.trim_start_matches("simple-") {
                    "tca9548a" => (
                        "TCA9548A",
                        json!({"kind": "i2cswitch", "ron": "7.7", "pullup": DISPLAY_PULL}),
                    ),
                    "vl53l0x" => (
                        "VL53L0X",
                        json!({"kind": "vl53l0x", "regulator": "3.3", "pullup": DISPLAY_PULL}),
                    ),
                    "pcm5102" => (
                        "PCM5102A",
                        json!({"kind": "pcm5102", "module": "1", "min": "3.3", "max": "5.5"}),
                    ),
                    "inmp441" => ("INMP441", json!({"kind": "inmp441"})),
                    "dfplayer" => ("DFPlayer-Mini", json!({"kind": "dfplayer"})),
                    "max98357a" => ("MAX98357A", json!({"kind": "max98357a", "pullup": "1M"})),
                    _ => ("speaker", json!({"kind": "speaker", "ohm": "8", "w": "3"})),
                };
                let groups = self::pins(&part.kind).expect("listed above");
                let pins: Vec<_> = groups
                    .iter()
                    .map(|group| (group[0], self.net(part, group[0])))
                    .collect();
                self.write(&name, value, &format!("Module:{value}"), &pins, settings);
                match part.kind.as_str() {
                    "simple-vl53l0x" => self.starts_at(part, "distance", "distance"),
                    "simple-inmp441" => {
                        self.starts_at(part, "spl", "spl");
                        self.starts_at(part, "hz", "hz");
                    }
                    _ => {}
                }
                if ["simple-tca9548a", "simple-vl53l0x"].contains(&part.kind.as_str()) {
                    let text = format!("with the {DISPLAY_PULL} pull-up resistors of the usual module");
                    self.note(part, &text);
                }
            }
            // The small board that is sold: the chip, and 120 ohm between its bus pins unless
            // `termination` is off.
            "simple-sn65hvd230" => {
                let mut lines = ["CANH", "CANL"].map(|pin| self.net(part, pin));
                // The resistor is between the chip's pins also where no wire leaves the board.
                for (net, pin) in lines.iter_mut().zip(["CANH", "CANL"]) {
                    if net == "-" {
                        *net = self.free(format!("{name}-{pin}"));
                    }
                }
                let [high, low] = lines;
                let pins = [
                    ("VCC", self.net(part, "3V3")),
                    ("GND", self.net(part, "GND")),
                    ("D", self.net(part, "CTX")),
                    ("R", self.net(part, "CRX")),
                    ("CANH", high.clone()),
                    ("CANL", low.clone()),
                ];
                self.write(&name, "SN65HVD230", "Interface_CAN_LIN:SN65HVD230", &pins, json!({}));
                match attribute("termination").unwrap_or("on") {
                    "on" => self.resistor(format!("{name}-R"), "120", high, low),
                    "off" => {}
                    _ => self.problem(part, "has a termination that is on or off"),
                }
            }
            // The blue board that is sold: an MCP2515 with a crystal of 8 MHz, a TJA1050 that
            // needs 5 V, and 120 ohm between the screw terminals unless `termination` is off.
            "simple-mcp2515" => {
                let mut lines = ["H", "L"].map(|pin| self.net(part, pin));
                for (net, pin) in lines.iter_mut().zip(["H", "L"]) {
                    if net == "-" {
                        *net = self.free(format!("{name}-{pin}"));
                    }
                }
                let [high, low] = lines;
                let (supply, ground) = (self.net(part, "VCC"), self.net(part, "GND"));
                let (transmit, receive) = (self.free(format!("{name}-TXCAN")), self.free(format!("{name}-RXCAN")));
                let mut pins: Vec<_> = ["CS", "SCK", "SI", "SO", "INT"]
                    .map(|pin| (pin, self.net(part, pin)))
                    .into();
                pins.extend([
                    ("VDD", supply.clone()),
                    ("VSS", ground.clone()),
                    ("TXCAN", transmit.clone()),
                    ("RXCAN", receive.clone()),
                ]);
                let settings = json!({"kind": "mcp2515", "f": "8M"});
                self.write(&name, "MCP2515", "Interface_CAN_LIN:MCP2515-xSO", &pins, settings);
                let pins = [
                    ("VCC", supply),
                    ("GND", ground.clone()),
                    ("TXD", transmit),
                    ("RXD", receive),
                    ("CANH", high.clone()),
                    ("CANL", low.clone()),
                    ("S", ground),
                ];
                let transceiver = self.piece(part, "bus");
                self.write(&transceiver, "TJA1050", "Interface_CAN_LIN:TJA1050", &pins, json!({}));
                match attribute("termination").unwrap_or("on") {
                    "on" => self.resistor(format!("{name}-R"), "120", high, low),
                    "off" => {}
                    _ => self.problem(part, "has a termination that is on or off"),
                }
            }
            "wokwi-mpu6050" => {
                let pins = ["VCC", "GND", "SCL", "SDA", "AD0", "INT"].map(|pin| (pin, self.net(part, pin)));
                // The usual module: its own 3.3 V, and the resistors of the bus to it.
                let settings = json!({"kind": "mpu6050", "regulator": "3.3", "pullup": DISPLAY_PULL});
                self.write(&name, "MPU-6050", "Sensor_Motion:MPU-6050", &pins, settings);
                for key in ["accelX", "accelY", "accelZ", "rotationX", "rotationY", "rotationZ"] {
                    self.starts_at(part, key, key);
                }
                self.starts_at(part, "temperature", "temp");
                self.note(
                    part,
                    &format!("with the {DISPLAY_PULL} pull-up resistors of the usual module, to its 3.3 V"),
                );
            }
            "wokwi-ds1307" => {
                let pins = [
                    ("VCC", "5V"),
                    ("GND", "GND"),
                    ("SCL", "SCL"),
                    ("SDA", "SDA"),
                    ("SQW", "SQW"),
                ]
                .map(|(name, pin)| (name, self.net(part, pin)));
                let settings = json!({"kind": "ds1307", "pullup": DISPLAY_PULL});
                self.write(&name, "DS1307", "Timer_RTC:DS1307", &pins, settings);
                self.note(
                    part,
                    &format!("with the {DISPLAY_PULL} pull-up resistors of the usual module, to its 5 V"),
                );
                // "now" is for the page to say; the engine does not look at a clock.
                match attribute("initTime") {
                    None | Some("now") => {}
                    Some(time) => {
                        let time = if time == "0" { "2000-01-01T00:00:00" } else { time };
                        self.start_text(part, "time", time);
                    }
                }
            }
            _ => return false,
        }
        true
    }
}
