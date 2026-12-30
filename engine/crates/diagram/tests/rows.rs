//! Rows of bits instead of single edges: the same result, whichever way they go.

use board::Session;
use diagram::{to_board, wokwi};
use serde_json::Value;
use silicon::elf;

fn drawn(diagram: &str) -> Session {
    let imported = to_board(&wokwi(diagram).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let files = vec![
        ("board.txt".to_string(), imported.board.clone().into_bytes()),
        ("board.json".to_string(), imported.settings.to_string().into_bytes()),
    ];
    Session::open(&files, &board::chips::registry).unwrap()
}

fn example(name: &str) -> Session {
    let folder = format!("{}/../../../studio/projects/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let mut session = drawn(&text);
    let program = std::fs::read(format!("{folder}/{name}.bin")).unwrap();
    session.board.load("esp", &elf::raw(&program, 0)).unwrap();
    session
}

/// A board with an ILI9341 on the given pins of its controller: SCK, SDI, CS and D/C. The
/// program is the `screen` of the controller's crate.
fn screen(kind: &str, ground: &str, supply: &str, pins: [&str; 4], program: &str) -> Session {
    let wires: String = [("tft:GND", ground), ("tft:VCC", supply), ("tft:LED", supply)]
        .into_iter()
        .chain(["tft:SCK", "tft:MOSI", "tft:CS", "tft:D/C"].into_iter().zip(pins))
        .map(|(part, pin)| format!(r#"["{part}", "mcu:{pin}", "", []]"#))
        .collect::<Vec<_>>()
        .join(", ");
    let mut session = drawn(&format!(
        r#"{{"version": 1, "parts": [{{"type": "{kind}", "id": "mcu"}}, {{"type": "wokwi-ili9341", "id": "tft"}}],
            "connections": [{wires}]}}"#
    ));
    let program = std::fs::read(format!("{}/../{program}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    session.board.load("mcu", &elf::elf(&program).unwrap()).unwrap();
    session
}

/// The circuit is solved at other moments, so voltages and currents agree to its accuracy only.
fn close(a: f64, b: f64, share: f64) -> bool {
    (a - b).abs() <= share * a.abs().max(b.abs()) + 1e-6
}

fn alike(a: &Value, b: &Value, share: f64) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => close(a.as_f64().unwrap(), b.as_f64().unwrap(), share),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| alike(a, b, share)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, a)| b.get(key).is_some_and(|b| alike(a, b, share)))
        }
        _ => a == b,
    }
}

/// Runs both ways side by side and answers how many moments each took.
fn compare(name: &str, screen: &str, speaker: &str, steps: usize) -> [u64; 2] {
    side_by_side(name, [example(name), example(name)], screen, speaker, steps)
}

fn side_by_side(name: &str, mut both: [Session; 2], screen: &str, speaker: &str, steps: usize) -> [u64; 2] {
    both[0].board.set_exact(true);
    for step in 0..steps {
        for session in &mut both {
            session.run(0.0137).unwrap();
        }
        let [exact, rows] = &mut both;
        let (Value::Object(states), Value::Object(others)) = (exact.states(), rows.states()) else {
            panic!("no states");
        };
        assert_eq!(states.len(), others.len());
        for (part, state) in &states {
            let other = &others[part];
            // A speaker takes the mean of its current from the values at all events, now fewer.
            let share = if part == speaker { 1e-2 } else { 1e-4 };
            assert!(
                alike(state, other, share),
                "{name}, step {step}, {part}: {state} {other}"
            );
        }
        let pictures = [&*exact, &*rows].map(|session| session.board.picture(screen).map(|picture| picture.rgb));
        assert!(pictures[0] == pictures[1], "{name}, picture at step {step}");
        let sounds = [&*exact, &*rows].map(|session| session.board.sound(speaker, 0));
        if let [Some((_, first, exact)), Some((_, start, rows))] = &sounds {
            assert_eq!(
                (first, exact.len()),
                (start, rows.len()),
                "{name}, sound at step {step}"
            );
            // The same reason as above: at most 2 % of the loudness is new.
            let power = |samples: &mut dyn Iterator<Item = f32>| samples.map(|a| (a * a) as f64).sum::<f64>();
            let apart = power(&mut exact.iter().zip(rows).map(|(a, b)| a - b));
            let whole = power(&mut exact.iter().copied());
            assert!(
                apart <= 4e-4 * whole,
                "{name}, sound at step {step}: {apart} of {whole}"
            );
        }
    }
    if !screen.is_empty() {
        let drawn = both[0].board.picture(screen).unwrap().rgb;
        assert!(drawn.iter().any(|&byte| byte != 0), "{name}: nothing was drawn");
    }
    let seen = |session: &Session| {
        let (monitor, chip): (Vec<_>, Vec<_>) = session.board.console.iter().partition(|line| line.part == "monitor");
        let monitor: Vec<_> = monitor.into_iter().map(|line| (line.t, line.text.clone())).collect();
        // Text from the chip itself is noted when the board comes to look, which may be later.
        let chip: String = chip.into_iter().map(|line| line.text.as_str()).collect();
        (monitor, chip, format!("{:?}", session.board.findings))
    };
    assert_eq!(seen(&both[0]), seen(&both[1]), "{name}");
    [&both[0], &both[1]].map(|session| session.board.work().moments)
}

#[test]
fn a_picture_over_spi_is_the_same() {
    let [exact, rows] = compare("colour", "tft", "", 50);
    assert!(rows * 10 < exact, "{rows} moments instead of {exact}");
}

#[test]
fn sound_over_i2s_is_the_same() {
    let [exact, rows] = compare("theremin", "", "speaker", 50);
    assert!(rows * 4 < exact, "{rows} moments instead of {exact}");
}

/// The programs of `programs/screen.c` of each controller send colour blocks over SPI.
fn drawing(name: &str, board: impl Fn() -> Session) {
    let [exact, rows] = side_by_side(name, [board(), board()], "tft", "", 20);
    println!("{name}: {rows} moments instead of {exact}");
    assert!(rows * 8 < exact, "{rows} moments instead of {exact}");
}

#[test]
fn an_stm32_draws_the_same_picture() {
    drawing("stm32", || {
        screen(
            "board-stm32-bluepill",
            "GND.1",
            "3V3.1",
            ["A5", "A7", "A4", "A3"],
            "stm32/fixtures/screen-f103.elf",
        )
    });
}

#[test]
fn a_samd21_draws_the_same_picture() {
    drawing("samd21", || {
        screen(
            "board-xiao-samd21",
            "GND",
            "3V3",
            ["D8", "D10", "D2", "D3"],
            "samd/fixtures/screen-d21.elf",
        )
    });
}

#[test]
fn an_rp2040_draws_the_same_picture() {
    if !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rp2/rom/rp2040-b2.elf")
        .exists()
    {
        eprintln!("skipped: scripts/rp2040-rom.sh fetches the boot ROM");
        return;
    }
    drawing("rp2040", || {
        screen(
            "wokwi-pi-pico",
            "GND.1",
            "3V3",
            ["GP18", "GP19", "GP17", "GP16"],
            "rp2/fixtures/screen.elf",
        )
    });
}

/// Whoever looks at the wires sees every edge, from then on and until they look away.
#[test]
fn a_probe_brings_the_edges_back() {
    let mut session = example("theremin");
    session.run(0.6).unwrap();
    let moments = |session: &mut Session| {
        let before = session.board.work().moments;
        session.run(0.02).unwrap();
        session.board.work().moments - before
    };
    let rows = moments(&mut session);
    session.board.probe(&["GPIO4".to_string()]).unwrap();
    let edges = moments(&mut session);
    session.board.probe(&[]).unwrap();
    let after = moments(&mut session);
    assert!(edges > 5 * rows && after < 2 * rows, "{rows} {edges} {after}");
}
