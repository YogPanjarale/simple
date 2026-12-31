//! Marlin on an RP2040 with everything a small printer has: four drivers on one serial
//! line, axes with end stops, two heaters, display, knob and memory card.
//!
//! The firmware is under the GPL and not part of this project. These tests run it from the
//! file that the variable `MARLIN` names and are skipped without it.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::elf;

/// The netlist and the settings of the printer are those of the example on the page.
const PRINTER: &str = include_str!("../../../../studio/projects/printer/board.txt");

const SETTINGS: &str = include_str!("../../../../studio/projects/printer/project.json");

struct Printer {
    session: Session,
    /// Lines of the console that were read already.
    read: usize,
}

impl Printer {
    fn new() -> Option<Printer> {
        let firmware = std::env::var("MARLIN").ok().and_then(|path| std::fs::read(path).ok());
        let rom = concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf");
        let (Some(firmware), true) = (firmware, std::path::Path::new(rom).is_file()) else {
            eprintln!("skipped: needs Marlin's firmware.bin in the variable MARLIN, and the RP2040 boot ROM");
            return None;
        };
        let settings: Value = serde_json::from_str(SETTINGS).unwrap();
        let mut side = Sidecar::parse(&settings).unwrap();
        // Waits for the test's command.
        side.faults = vec![json!({ "id": "stuck", "kind": "short", "pins": ["Q1.D", "Q1.S"] })];
        let mut session = Session::new(Design::from_text(PRINTER).unwrap(), &side, &board::chips::registry).unwrap();
        assert!(session.board.notes.is_empty(), "{:?}", session.board.notes);
        session.board.load("U0", &elf::raw(&firmware, 0x1000_0000)).unwrap();
        Some(Printer { session, read: 0 })
    }

    fn seconds(&self) -> f64 {
        self.session.board.t as f64 * 1e-12
    }

    fn run(&mut self, seconds: f64) {
        self.session.run(seconds).unwrap();
    }

    fn text(&mut self) -> String {
        let lines = &self.session.board.console[self.read..];
        self.read += lines.len();
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    fn say(&mut self, line: &str) {
        self.session
            .command(&json!({ "do": "send", "part": "U0", "text": format!("{line}\n") }))
            .unwrap();
    }

    fn act(&mut self, part: &str, what: &str, value: Value) {
        self.session
            .command(&json!({ "part": part, "do": what, "value": value }))
            .unwrap();
    }

    /// Runs until Marlin has said `what`; returns everything it said.
    fn until(&mut self, what: &str, seconds: f64) -> String {
        let (end, mut all) = (self.seconds() + seconds, String::new());
        while !all.contains(what) {
            assert!(
                self.seconds() < end,
                "no {what:?} in {seconds} s, only:\n{all}\n{:?}",
                self.session.board.findings
            );
            self.run(0.05);
            all += &self.text();
        }
        all
    }

    fn started() -> Option<Printer> {
        let mut printer = Printer::new()?;
        printer.until("prompt_end", 10.0);
        Some(printer)
    }

    fn state(&self, part: &str) -> Value {
        self.session.states()[part].clone()
    }

    fn number(&self, part: &str, key: &str) -> f64 {
        self.state(part)[key].as_f64().unwrap()
    }

    fn found(&self, code: &str) -> bool {
        self.session.board.findings.iter().any(|finding| finding.code == code)
    }

    /// The axis is there and lost nothing.
    fn at(&self, motor: &str, place: f64, tolerance: f64) {
        let state = self.state(motor);
        assert!(
            (self.number(motor, "mm") - place).abs() < tolerance && self.number(motor, "lost") == 0.0,
            "{motor} should be at {place}: {state}"
        );
    }
}

#[test]
fn it_boots() {
    let start = std::time::Instant::now();
    let Some(mut printer) = Printer::started() else { return };
    printer.say("M115");
    let all = printer.until("\nok", 10.0);
    assert!(all.contains("FIRMWARE_NAME:Marlin"), "{all}");
    // The status screen is on the display, and the four drivers on one wire do not take
    // each other's answers for broken telegrams.
    let display = printer.state("M5");
    let picture: Vec<_> = display["picture"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    println!("{}", picture.join("\n"));
    println!("{:.1} s took {:.1} s", printer.seconds(), start.elapsed().as_secs_f64());
    for finding in &printer.session.board.findings {
        println!("{:?} {} {}", finding.severity, finding.code, finding.message);
    }
    assert!(display["on"] == true && display["lit"].as_u64().unwrap() > 100);
    assert!(!printer.found("uart-crc"));
}

/// A file on the memory card, chosen and started over USB: 10 mm to the right, 5 mm back,
/// 4 mm to the left. The axes start at 30 and 20 mm.
#[test]
fn it_prints_from_the_card() {
    let Some(mut printer) = Printer::new() else { return };
    let moves = "; three moves\nG91\nG1 X10 F6000\nG1 Y5 F6000\nG1 X-4 F6000\nM114\n";
    printer.act("J1", "files", json!({ "MOVES.GCO": moves }));
    printer.until("prompt_end", 10.0);
    printer.say("M20");
    assert!(printer.until("End file list", 5.0).contains("MOVES.GCO"));
    printer.say("M23 MOVES.GCO\nM24");
    let all = printer.until("Done printing file", 15.0);
    assert!(all.contains("X:6.00 Y:5.00"), "{all}");
    printer.at("M1", 36.0, 0.05);
    printer.at("M2", 25.0, 0.05);
}

/// Homing runs into the three end stops and Marlin's zero is the printer's.
#[test]
fn it_finds_home() {
    let Some(mut printer) = Printer::started() else { return };
    printer.say("G28");
    printer.until("Count X:", 60.0);
    printer.run(0.2);
    // The switches close at 0.5 mm. Z backs off by 5 mm at the end.
    printer.at("M1", 0.5, 0.2);
    printer.at("M2", 0.5, 0.2);
    printer.at("M3", 5.5, 0.2);
}

/// The hot end reaches 60 C and stays there, and Marlin reads from the thermistor what the
/// block really has.
#[test]
fn it_heats() {
    let Some(mut printer) = Printer::started() else { return };
    printer.say("M104 S60");
    printer.run(25.0);
    printer.text();
    printer.say("M105");
    let all = printer.until(" /60.00", 5.0);
    let read = all.split("T:").nth(1).unwrap().split(' ').next().unwrap();
    let read: f64 = read.parse().unwrap();
    let real = printer.number("R9", "temp");
    assert!(
        (real - 60.0).abs() < 6.0 && (read - real).abs() < 3.0,
        "Marlin reads {read}, the block has {real}"
    );
}

/// A carriage that jams for a second: Marlin counts on and believes to be at the end of the
/// move. The twin runs free and is there.
#[test]
fn a_jam_loses_steps_and_marlin_does_not_know() {
    for jam in [false, true] {
        let Some(mut printer) = Printer::started() else { return };
        printer.say("G91\nG1 X60 F6000\nM400\nM114");
        let end = printer.seconds() + 5.0;
        while printer.number("M1", "mm") < 40.0 {
            assert!(printer.seconds() < end, "the axis does not move");
            printer.run(0.01);
        }
        if jam {
            printer.act("M1", "load", json!(0.4));
        }
        printer.run(1.0);
        printer.act("M1", "load", json!(0.03));
        let all = printer.until("Count", 5.0);
        assert!(all.contains("X:60.00"), "{all}");
        println!("{}", printer.state("M1"));
        let (moved, told) = (printer.number("M1", "mm") - 30.0, printer.found("steps-lost"));
        if jam {
            assert!(moved < 50.0 && told, "{moved}");
        } else {
            assert!((moved - 60.0).abs() < 0.1 && !told, "{moved}");
        }
    }
}

/// The transistor of the hot end breaks and conducts for good: Marlin
/// notices the heat, stops everything, pulls the pin low, and it goes on heating. The twin
/// holds its temperature.
#[test]
fn a_broken_transistor_heats_on() {
    for broken in [false, true] {
        let Some(mut printer) = Printer::started() else { return };
        printer.act("R9", "temp", json!(255.0));
        printer.run(0.5);
        printer.say("M104 S255");
        printer.run(1.0);
        printer.text();
        if broken {
            printer
                .session
                .command(&json!({ "do": "fault", "id": "stuck", "on": true }))
                .unwrap();
            let all = printer.until("halted", 40.0);
            let before = printer.number("R9", "temp");
            printer.run(5.0);
            assert!(all.contains("MAXTEMP"), "{all}");
            assert!(printer.session.board.net_volts("HOT").unwrap() < 0.3);
            assert!(printer.number("R9", "temp") > before + 2.0);
        } else {
            printer.run(20.0);
            let (all, held) = (printer.text(), printer.number("R9", "temp"));
            assert!(!all.contains("halted") && (held - 255.0).abs() < 8.0, "{held} {all}");
        }
    }
}

/// The example on the page from its own files, with these settings and faults added.
fn example(parts: Value, faults: Value) -> Option<Printer> {
    let firmware = std::env::var("MARLIN").ok().and_then(|path| std::fs::read(path).ok())?;
    let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
    for (part, changes) in parts.as_object().unwrap() {
        for (key, value) in changes.as_object().unwrap() {
            settings["parts"][part][key] = value.clone();
        }
    }
    settings["faults"] = faults;
    let files = [
        ("board.txt".to_string(), PRINTER.as_bytes().to_vec()),
        ("project.json".to_string(), settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    session.board.load("U0", &elf::raw(&firmware, 0x1000_0000)).unwrap();
    for command in settings["start"].as_array().unwrap() {
        session.command(command).unwrap();
    }
    Some(Printer { session, read: 0 })
}

fn example_script() -> Value {
    serde_json::from_str(include_str!("../../../../studio/projects/printer/test.json")).unwrap()
}

#[test]
fn the_example_script_passes() {
    let Some(mut printer) = example(json!({}), json!([])) else {
        return;
    };
    let start = std::time::Instant::now();
    let result = board::script::run(&mut printer.session, &example_script()).unwrap();
    println!("{:.1} s took {:.1} s", printer.seconds(), start.elapsed().as_secs_f64());
    for finding in &printer.session.board.findings {
        println!("{:?} {} {}", finding.severity, finding.code, finding.message);
    }
    assert_eq!(result["passed"], true, "{result:#}");
}

#[test]
fn the_example_with_a_stuck_heater() {
    let faults = json!([{ "kind": "short", "pins": ["Q1.D", "Q1.S"] }]);
    let Some(mut printer) = example(json!({}), faults) else {
        return;
    };
    printer.act("R9", "temp", json!(255.0));
    while !printer.found("heater-too-hot") {
        assert!(printer.seconds() < 90.0, "{}", printer.state("R9"));
        printer.run(0.5);
    }
    println!(
        "heater-too-hot after {:.1} s: {:?}",
        printer.seconds(),
        printer.text().lines().last()
    );
}

#[test]
fn the_example_with_lost_steps() {
    let Some(mut printer) = example(json!({ "M1": { "load": 0.4 } }), json!([])) else {
        return;
    };
    let result = board::script::run(&mut printer.session, &example_script()).unwrap();
    println!("{:.1} s {result:#}", printer.seconds());
    assert!(printer.found("steps-lost") && result["passed"] == false);
}

/// Marlin reads another temperature than the cold block has.
#[test]
fn the_example_with_another_thermistor() {
    let Some(mut printer) = example(json!({ "TH1": { "value": 10000 } }), json!([])) else {
        return;
    };
    printer.until("prompt_end", 10.0);
    printer.say("M105");
    let all = printer.until(" /0.00", 5.0);
    let read: f64 = all
        .split("T:")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let real = printer.number("R9", "temp");
    println!("Marlin reads {read}, the block has {real:.1}");
    assert!(read - real > 30.0, "{read} {real}");
}
