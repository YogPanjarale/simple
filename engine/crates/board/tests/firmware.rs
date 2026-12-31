//! Replacing the program of a board that runs.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};

fn open(text: &str, faults: Vec<Value>) -> Session {
    let side = Sidecar {
        faults,
        ..Sidecar::default()
    };
    Session::new(Design::from_text(text).unwrap(), &side, &board::chips::registry).unwrap()
}

fn fixture(path: &str) -> Vec<u8> {
    let full = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&full).unwrap_or_else(|error| panic!("{full}: {error}"))
}

fn file(name: &str, bytes: Vec<u8>) -> Vec<(String, Vec<u8>)> {
    vec![(name.into(), bytes)]
}

fn update(session: &mut Session, part: Option<&str>, name: &str, bytes: Vec<u8>) -> Value {
    session.update_firmware(part, &file(name, bytes))
}

fn printed(session: &Session, from: usize) -> String {
    let lines = &session.board.console[from..];
    lines.iter().map(|line| line.text.as_str()).collect()
}

/// A knob for the ADC program, an LED for the fade program, and a resistor to break.
const C3: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 ESP32-C3: 3V3=3V3 GND=GND EN=EN GPIO2=KNOB GPIO8=LED GPIO9=BOOT
R1 10k: 3V3 EN
R2 10k: 3V3 BOOT
RV1 10k Symbol=Device:R_Potentiometer: 1=3V3 2=KNOB 3=GND
R3 330: LED A
D1 LED: A=A K=GND
R4 1k: 3V3 SIDE
R5 1k: SIDE GND";

fn light(session: &mut Session, seconds: f64) -> f64 {
    let mut most: f64 = 0.0;
    for _ in 0..(seconds / 0.05) as usize {
        session.run(0.05).unwrap();
        most = most.max(session.states()["D1"]["amps"].as_f64().unwrap());
    }
    most
}

#[test]
fn another_program_on_the_same_wiring() {
    let broken = json!({"kind": "open", "part": "R4", "pin": "1"});
    let mut session = open(C3, vec![broken]);
    let adc = fixture("esp/fixtures/adc-c3.bin");
    session.board.load("U1", &silicon::elf::raw(&adc, 0)).unwrap();
    session
        .command(&json!({"part": "RV1", "do": "turn", "value": 0.8}))
        .unwrap();
    session.run(1.0).unwrap();
    let knob = session.board.net_volts("KNOB").unwrap();
    assert!(light(&mut session, 0.5) < 1e-6, "the ADC program leaves the LED dark");
    let (before, at) = (session.board.t, session.board.console.len());
    assert!(at > 0);

    let answer = update(&mut session, None, "fade-c3.bin", fixture("esp/fixtures/fade-c3.bin"));
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["controller"], "U1");
    assert_eq!(answer["chip"], "esp32c3");
    assert_eq!(answer["format"], "bin");
    assert_eq!(session.board.t, before, "time goes on from where it was");
    assert!(light(&mut session, 2.0) > 1e-3, "the fade program lights the LED");
    assert!(session.board.t > before);
    assert!(printed(&session, at).contains("fade"), "{}", printed(&session, at));
    // The turned knob and the broken resistor are still what they were.
    assert!((session.board.net_volts("KNOB").unwrap() - knob).abs() < 0.05);
    assert!(session.board.net_volts("SIDE").unwrap() < 0.01);
    assert_eq!(session.board.faults.len(), 1);
}

#[test]
fn a_file_that_does_not_fit_leaves_the_old_program_running() {
    let mut session = open(C3, Vec::new());
    let fade = fixture("esp/fixtures/fade-c3.bin");
    session.board.load("U1", &silicon::elf::raw(&fade, 0)).unwrap();
    assert!(light(&mut session, 2.0) > 1e-3);
    let mut cut = fade.clone();
    cut.truncate(0x1_0100);
    for (name, bytes, says) in [
        ("hello-s3.bin", fixture("esp/fixtures/hello-s3.bin"), "an ESP32-S3"),
        ("hello-esp32.bin", fixture("esp/fixtures/hello-esp32.bin"), "an ESP32,"),
        (
            "bluepill.elf",
            fixture("../../studio/projects/bluepill/bluepill.elf"),
            "ARM",
        ),
        ("main.c", b"int main(void) { return 0; }\n".to_vec(), "source code"),
        ("cut.bin", cut, "cut off"),
        ("notes.bin", b"not a program".to_vec(), "no ESP image header"),
        ("empty.bin", Vec::new(), "empty"),
        ("broken.elf", b"\x7fELF\x01\x01\x01".to_vec(), "Truncated"),
        ("readme.txt", b"hello".to_vec(), "no program"),
    ] {
        let t = session.board.t;
        let answer = update(&mut session, Some("U1"), name, bytes);
        assert_eq!(answer["ok"], false, "{name}: {answer}");
        let problem = answer["problems"][0].as_str().unwrap();
        assert!(problem.contains(says), "{name}: {problem}");
        assert_eq!(session.board.t, t);
    }
    let answer = update(&mut session, Some("D1"), "fade-c3.bin", fade);
    assert!(
        answer["problems"][0].as_str().unwrap().contains("no controller"),
        "{answer}"
    );
    assert!(light(&mut session, 3.0) > 1e-3, "the old program still runs");
}

/// What a flasher does not write stays: the counter in NVS goes on after the program was
/// written again, as app, as the parts of a build, and starts anew after a whole flash.
#[test]
fn data_beside_the_written_range_stays() {
    let whole = fixture("esp/fixtures/nvs-c3.bin");
    let app = whole[0x1_0000..].to_vec();
    let mut session = open(C3, Vec::new());
    session.board.load("U1", &silicon::elf::raw(&whole, 0)).unwrap();
    // How often the program was restarted before, as it says.
    let count = |session: &mut Session, from: usize| {
        session.run(1.0).unwrap();
        let text = printed(session, from);
        if text.contains("not initialized yet") {
            return 0;
        }
        let after = text.split("Restart counter = ").nth(1);
        after
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u32>().ok())
            .unwrap_or_else(|| panic!("{text}"))
    };
    let first = count(&mut session, 0);
    let at = session.board.console.len();
    let answer = update(&mut session, None, "app.bin", app.clone());
    assert_eq!(answer["ok"], true, "{answer}");
    let second = count(&mut session, at);
    assert_eq!(second, first + 1);

    let at = session.board.console.len();
    let list = br#"{"flash_files": {"0x10000": "app.bin"}, "extra_esptool_args": {"chip": "esp32c3"}}"#;
    let files = [
        ("build/flasher_args.json".to_string(), list.to_vec()),
        ("build/app.bin".to_string(), app),
    ];
    let answer = session.update_firmware(None, &files);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["format"], "esp-parts");
    assert_eq!(count(&mut session, at), second + 1);

    let at = session.board.console.len();
    let answer = update(&mut session, None, "nvs-c3.bin", whole);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(count(&mut session, at), first);
}

/// The new program does nothing at all, so what the old one drove has to be let go.
#[test]
fn an_stm32_lets_its_pins_go() {
    let text = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
        U1 STM32F103C8T6: VBAT=3V3 VDD=3V3 VDDA=3V3 VSS=GND VSSA=GND NRST=NRST BOOT0=GND PA0=KNOB PA8=LED PB12=BUTTON
        C1 100nF: NRST GND
        R1 10k: 3V3 KNOB
        R3 330: LED A
        D1 LED: A=A K=GND";
    let mut session = open(text, Vec::new());
    let program = fixture("../../studio/projects/bluepill/bluepill.elf");
    session.board.load("U1", &silicon::elf::elf(&program).unwrap()).unwrap();
    assert!(light(&mut session, 0.5) > 1e-3);
    // Stack at the end of RAM, reset handler behind it: a branch to itself.
    let mut idle = Vec::new();
    for word in [0x2000_5000_u32, 0x0800_0009, 0xE7FE_E7FE] {
        idle.extend(word.to_le_bytes());
    }
    let answer = update(&mut session, None, "idle.bin", idle);
    assert_eq!(answer["ok"], true, "{answer}");
    assert!(session.states()["D1"]["amps"].as_f64().unwrap() < 1e-6);
    assert!(light(&mut session, 0.2) < 1e-6);
    let answer = update(&mut session, None, "bluepill.elf", program);
    assert_eq!(answer["ok"], true, "{answer}");
    assert!(light(&mut session, 0.5) > 1e-3);
    let other = fixture("esp/fixtures/fade-c3.bin");
    let answer = update(&mut session, None, "fade-c3.bin", other);
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(light(&mut session, 0.2) > 1e-3);
}
