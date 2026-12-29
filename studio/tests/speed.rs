//! How fast the projects run, and what their pages would have shown on the way.
//! `cargo test --release --test speed -- --ignored --nocapture --test-threads 1`

mod common;

use common::{project, root};
use serde_json::json;
use std::time::Instant;
use studio::Engine;

/// Runs a project in slices of 10 ms and keeps a snapshot, picture included, after each.
fn measure(id: &str, slices: u32, commands: &[(u32, &str)]) {
    let mut engine = Engine::open(project(id)).unwrap();
    let mut shown = Vec::new();
    let mut wall = 0.0;
    for slice in 0..slices {
        for (_, name) in commands.iter().filter(|command| command.0 == slice) {
            engine.command(&json!({"part": "SW1", "do": name})).unwrap();
        }
        let start = Instant::now();
        engine.run(0.01).unwrap();
        wall += start.elapsed().as_secs_f64();
        let mut snapshot = engine.snapshot();
        if let Some(screen) = engine.screen("M1").ok().flatten() {
            let lit = screen.rgb.iter().step_by(3).map(|&red| (red > 100) as u8);
            snapshot["screen"] = json!(lit.collect::<Vec<_>>());
        }
        shown.push(snapshot);
    }
    let seconds = slices as f64 * 0.01;
    println!(
        "{id}: {:.3} x real time, {seconds} s in {wall:.2} s, {:?}",
        seconds / wall,
        engine.work()
    );
    let directory = root().join("target/speed");
    std::fs::create_dir_all(&directory).unwrap();
    let text = serde_json::to_string_pretty(&shown).unwrap();
    std::fs::write(directory.join(format!("{id}.json")), text).unwrap();
}

#[test]
#[ignore = "a measurement, not a check"]
fn speed_of_the_display() {
    for _ in 0..2 {
        measure("display", 50, &[]);
    }
}

#[test]
#[ignore = "a measurement, not a check"]
fn speed_of_the_button() {
    for _ in 0..2 {
        measure("led-button", 150, &[(100, "press"), (120, "release")]);
    }
}

#[test]
#[ignore = "a measurement, not a check"]
fn speed_of_the_serial() {
    for _ in 0..2 {
        measure("esp-serial", 200, &[]);
    }
}
