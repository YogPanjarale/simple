//! The handheld console from its board file with the programs as they were
//! written, and what goes wrong with them. `console` is the board as designed,
//! `console-fixed` the corrected one.
//!
//! The programs are Arduino builds and contain code under the LGPL, so they are
//! not part of this project. The tests run them from the folder that the
//! variable `CONSOLE` names and are skipped without it.

mod shared;

use board::Session;
use esp::{Esp, Model, Parts};
use serde_json::{Value, json};
use shared::Shared;
use silicon::chip::Chip;
use silicon::debug::Debug;

const BOARDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/console");

fn programs() -> Option<String> {
    let folder = std::env::var("CONSOLE").ok().filter(|folder| !folder.is_empty());
    if folder.is_none() {
        eprintln!("skipped: needs the folder with the console's programs in the variable CONSOLE");
    }
    folder
}

/// The console with its switch closed, and its chip without a program.
fn empty_console(board: &str, charge: f64) -> (Session, Shared<Esp>) {
    let copper = std::fs::read(format!("{BOARDS}/{board}.kicad_pcb")).unwrap();
    let settings = json!({"board": format!("{board}.kicad_pcb"), "parts": {"BT1": {"kind": "battery", "mah": 2000, "soc": charge}}});
    let files = [
        (format!("{board}.kicad_pcb"), copper),
        ("project.json".to_string(), settings.to_string().into_bytes()),
    ];
    let chip = Shared::new(Esp::new(Model::C3, Parts::default()).unwrap());
    let on_board = chip.clone();
    let registry = move |_: &str| Some(Box::new(on_board.clone()) as Box<dyn Chip>);
    let mut session = Session::open(&files, &registry).unwrap();
    act(&mut session, "SW9", "press", Value::Null);
    (session, chip)
}

fn load(session: &mut Session, folder: &str, program: &str) {
    let program = std::fs::read(format!("{folder}/{program}.bin")).unwrap();
    session.board.load("U1.MCU", &silicon::elf::raw(&program, 0)).unwrap();
}

fn console(folder: &str, board: &str, program: &str, charge: f64) -> Session {
    let (mut session, _) = empty_console(board, charge);
    load(&mut session, folder, program);
    session
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    let mut codes: Vec<_> = findings.map(|finding| finding.code).collect();
    codes.retain(|code| *code != "console");
    codes.sort();
    codes.dedup();
    codes
}

/// Pixels that are lit.
fn lit(session: &Session) -> usize {
    let states = session.states();
    let rows = states["M1"]["picture"].as_array().unwrap();
    rows.iter().map(|row| row.as_str().unwrap().matches('#').count()).sum()
}

fn leds(session: &Session) -> Vec<[u8; 3]> {
    let states = session.states();
    let colour = |led: usize, part: usize| states[format!("D{led}")]["rgb"][part].as_u64().unwrap() as u8;
    (1..=16).map(|led| [0, 1, 2].map(|part| colour(led, part))).collect()
}

/// The cell feeds everything through its module and the switch.
#[test]
fn every_part_takes_part() {
    let (mut session, _) = empty_console("console-fixed", 0.8);
    for part in session.describe()["parts"].as_array().unwrap() {
        assert_ne!(part["status"], "not simulated", "{part}");
    }
    assert!(session.board.notes.is_empty(), "{:?}", session.board.notes);
    session.run(0.05).unwrap();
    let volts = |session: &Session, net: &str| session.board.net_volts(net).unwrap();
    assert!((3.9..4.1).contains(&volts(&session, "VBAT")));
    assert!((3.2..3.4).contains(&volts(&session, "+3V3")));
    assert!(session.states()["BT1"]["amps"].as_f64().unwrap() > 0.01);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "SW9", "release", Value::Null);
    session.run(1.0).unwrap();
    assert!(
        (0.0..1.5).contains(&volts(&session, "VBAT")),
        "{}",
        volts(&session, "VBAT")
    );
    assert!(
        !codes(&session).contains(&"no-headroom"),
        "{:?}",
        session.board.findings
    );
    // USB at the module charges the cell although the console is off: 1 A from
    // 1.2 kohm at PROG, within 5 % (TP4056 data sheet). A cell that is half
    // full is still far from the 4.2 V where the current goes down.
    act(&mut session, "BT1", "soc", json!(0.5));
    act(&mut session, "U2.USB", "plug", Value::Null);
    session.run(0.2).unwrap();
    let amps = session.states()["BT1"]["amps"].as_f64().unwrap();
    assert!((-1.05..-0.95).contains(&amps), "{amps}");
}

/// Pong draws, and six steps of the knob move the paddle of four red LEDs.
#[test]
fn pong_runs_and_the_knob_turns() {
    let Some(folder) = programs() else { return };
    let mut session = console(&folder, "console-fixed", "pong", 0.8);
    session.run(1.0).unwrap();
    assert!(lit(&session) > 100);
    act(&mut session, "EN1", "turn", json!(6));
    session.run(0.3).unwrap();
    let red = leds(&session).iter().filter(|led| led[0] == 255 && led[1] == 0).count();
    assert_eq!(red, 4, "{:?}", leds(&session));
    assert_eq!(session.states()["EN1"]["at"], 6);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The whole run-through on the board as designed, the way it is played.
#[test]
fn the_script_plays_pong() {
    let Some(folder) = programs() else { return };
    let (mut session, _) = empty_console("console", 0.8);
    act(&mut session, "SW9", "release", Value::Null);
    load(&mut session, &folder, "pong");
    let script = serde_json::from_str(include_str!("../../../../studio/projects/console/test-designed.json")).unwrap();
    let result = board::script::run(&mut session, &script).unwrap();
    assert_eq!(result["passed"], true, "{result:#}");
}

/// Pull-ups to the cell put 3.7 V and more on pins made for 3.6 V.
#[test]
fn knob_pull_ups_belong_on_the_chips_supply() {
    let Some(folder) = programs() else { return };
    for (board, bad) in [("console", true), ("console-fixed", false)] {
        let mut session = console(&folder, board, "pong", 0.8);
        session.run(0.05).unwrap();
        assert_eq!(
            codes(&session).contains(&"pin-voltage"),
            bad,
            "{:?}",
            session.board.findings
        );
    }
}

/// While the LED driver sets the pin up, the pull-up is on before the output
/// is. The first LED takes that for a bit, and the frame behind it moves by
/// one. 10 kohm to ground keep the wire down.
#[test]
fn one_bit_too_many() {
    let Some(folder) = programs() else { return };
    let mut session = console(&folder, "console", "memory", 0.8);
    session.run(0.3).unwrap();
    let shown = leds(&session);
    assert_eq!(shown[0][1] & 0x80, 0x80, "{shown:?}");
    let ones: u32 = shown.iter().flatten().map(|part| part.count_ones()).sum();
    assert_eq!(ones % 8, 1, "whole colours and one bit more: {shown:?}");
    assert!(codes(&session).contains(&"frame-shift"));
    let mut session = console(&folder, "console-fixed", "memory", 0.8);
    session.run(0.3).unwrap();
    let shown = leds(&session);
    assert_eq!(shown.iter().filter(|led| **led != [0; 3]).count(), 1, "{shown:?}");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The old program opens the display at an address nobody has.
#[test]
fn reaction_needs_an_address() {
    let Some(folder) = programs() else { return };
    let mut session = console(&folder, "console-fixed", "reaction", 0.8);
    session.run(2.0).unwrap();
    assert_eq!(lit(&session), 0);
    assert_eq!(session.states()["M1"]["on"], false);
}

/// The regulator needs headroom, the LEDs need 3.7 V, and at the end the chip
/// starts over and over.
#[test]
fn an_empty_cell() {
    let Some(folder) = programs() else { return };
    for (charge, low, resets) in [(0.8, false, false), (0.2, true, false), (0.01, true, true)] {
        let mut session = console(&folder, "console-fixed", "chaser", charge);
        session.run(1.0).unwrap();
        let codes = codes(&session);
        assert_eq!(codes.contains(&"supply-low"), low, "{charge}: {codes:?}");
        assert_eq!(codes.contains(&"brownout"), resets, "{charge}: {codes:?}");
    }
}

/// Every game draws something, and nothing breaks.
#[test]
#[ignore = "takes about 8 minutes"]
fn all_games_start() {
    let Some(folder) = programs() else { return };
    for program in [
        "memory",
        "chaser",
        "pong",
        "dino",
        "fixed/memory_fixed",
        "fixed/reaction_fixed",
    ] {
        let mut session = console(&folder, "console-fixed", program, 0.8);
        session.run(1.5).unwrap();
        assert!(lit(&session) > 50, "{program}: {}", lit(&session));
        let codes = codes(&session);
        let broken = ["pin-voltage", "crash", "brownout"];
        assert!(!codes.iter().any(|code| broken.contains(code)), "{program}: {codes:?}");
    }
}

/// The corrected program finds the display, waits for the button, shows the
/// yellow LED and takes the answer.
#[test]
fn the_corrected_reaction_game_is_played() {
    let Some(folder) = programs() else { return };
    let mut session = console(&folder, "console-fixed", "fixed/reaction_fixed", 0.8);
    session.run(5.4).unwrap();
    assert!(lit(&session) > 100);
    act(&mut session, "SW1", "press", Value::Null);
    session.run(0.1).unwrap();
    act(&mut session, "SW1", "release", Value::Null);
    let yellow = |session: &Session| {
        let shown = leds(session);
        let count = |colour: [u8; 3]| shown.iter().filter(|led| **led == colour).count();
        count([255, 255, 0]) == 1 && count([0; 3]) == 15
    };
    let mut looks = 0;
    while !yellow(&session) {
        session.run(0.005).unwrap();
        looks += 1;
        assert!(looks < 1000);
    }
    session.run(0.25).unwrap();
    let before = lit(&session);
    act(&mut session, "SW4", "press", Value::Null);
    session.run(0.1).unwrap();
    assert_ne!(lit(&session), before);
    assert!(!codes(&session).contains(&"pin-voltage"));
}

/// Which of the four groups of LEDs is lit.
fn light(session: &Session) -> Option<usize> {
    leds(session).iter().position(|led| *led != [0; 3]).map(|led| led / 4)
}

/// Plays Memory like a person: watches the four lights and repeats them. Gives
/// the colours of the last round.
fn play(folder: &str, program: &str, charge: f64, on_after: f64) -> Vec<usize> {
    const ROUNDS: usize = 5;
    let mut session = console(folder, "console-fixed", program, charge);
    act(&mut session, "SW9", "release", Value::Null);
    session.run(on_after).unwrap();
    act(&mut session, "SW9", "press", Value::Null);
    let mut shown = Vec::new();
    for round in 1..=ROUNDS {
        shown.clear();
        let mut before = None;
        for _ in 0..1500 {
            session.run(0.01).unwrap();
            let now = light(&session);
            if let (Some(colour), None) = (now, before) {
                shown.push(colour);
            }
            before = now;
            if shown.len() == round && now.is_none() {
                break;
            }
        }
        assert_eq!(shown.len(), round, "{program}: {shown:?} {:?}", codes(&session));
        session.run(0.3).unwrap();
        for &colour in &shown {
            let button = ["SW1", "SW2", "SW3", "SW4"][colour];
            act(&mut session, button, "press", Value::Null);
            session.run(0.1).unwrap();
            act(&mut session, button, "release", Value::Null);
            for _ in 0..100 {
                session.run(0.01).unwrap();
                if light(&session).is_none() {
                    break;
                }
            }
        }
    }
    shown
}

/// `randomSeed(analogRead(0))` reads the knob's pin, which a resistor holds
/// high: every battery and every start gives the same game.
#[test]
#[ignore = "takes about 9 minutes"]
fn memory_is_the_same_game_every_time() {
    let Some(folder) = programs() else { return };
    // `s_useRandomHW` of the Arduino core: false once a seed other than 0 came.
    for (program, hardware) in [("memory", 0), ("fixed/memory_fixed", 1)] {
        let (mut session, chip) = empty_console("console-fixed", 0.8);
        load(&mut session, &folder, program);
        session.run(0.5).unwrap();
        let mut flag = [0];
        assert!(chip.0.lock().unwrap().peek(0, 0x3fc8_d61e, &mut flag));
        assert_eq!(flag, [hardware], "{program}");
    }
    let games = |program: &str| {
        [(0.9, 0.1), (0.7, 0.137), (0.5, 0.22)].map(|(charge, on_after)| play(&folder, program, charge, on_after))
    };
    // What `rand()` of newlib makes of the seed 4095, a pin at full scale.
    let mut state = 4095_u64;
    let expected = [(); 5].map(|()| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as usize % 4
    });
    let old = games("memory");
    assert!(
        old.iter().all(|game| *game == expected),
        "{old:?}, expected {expected:?}"
    );
    let new = games("fixed/memory_fixed");
    assert!(new[0] != new[1] || new[1] != new[2], "{new:?}");
}

/// The run-through of the example on the page, which has the corrected board.
#[test]
fn the_example_script_passes() {
    let Some(folder) = programs() else { return };
    let (mut session, _) = empty_console("console-fixed", 0.8);
    act(&mut session, "SW9", "release", Value::Null);
    load(&mut session, &folder, "pong");
    let script = serde_json::from_str(include_str!("../../../../studio/projects/console/test.json")).unwrap();
    let result = board::script::run(&mut session, &script).unwrap();
    assert_eq!(result["passed"], true, "{result:#}");
}

/// Whole bytes on the I2C bus leave the same behind as every edge of the clock, and a probe on the
/// bus still gets its edges.
#[test]
fn whole_bytes_draw_the_same_pictures() {
    let Some(folder) = programs() else { return };
    let mut runs = [0, 1, 2].map(|_| console(&folder, "console-fixed", "pong", 0.8));
    runs[0].board.set_exact(true);
    runs[2].board.probe(&["SCL".to_string()]).unwrap();
    for step in 0..8 {
        for session in &mut runs {
            session.run(0.05).unwrap();
        }
        let [exact, bytes, probed] = &runs;
        let seen = |session: &Session| session.board.picture("M1").map(|picture| picture.rgb);
        assert!(seen(exact) == seen(bytes), "picture at step {step}");
        assert!(seen(exact) == seen(probed), "picture with a probe at step {step}");
        assert_eq!(codes(exact), codes(bytes), "step {step}");
    }
    let [exact, bytes, probed] = &runs;
    assert!(lit(bytes) > 0, "nothing was drawn");
    let lines = |session: &Session| {
        (session.board.console.iter())
            .map(|line| line.text.clone())
            .collect::<String>()
    };
    assert_eq!(lines(exact), lines(bytes));
    let [exact, bytes, probed] = [exact, bytes, probed].map(|session| session.board.work().moments);
    assert!(bytes * 4 < exact, "{bytes} moments instead of {exact}");
    assert_eq!(probed, exact, "with a probe every edge goes through the circuit");
}
