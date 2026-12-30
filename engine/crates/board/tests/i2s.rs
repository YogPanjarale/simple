//! A program's sound from the pins of the chip through a MAX98357A to the speaker.

use board::parts::sound::tone;
use board::{Design, Session, Sidecar};
use silicon::chip::Severity;
use silicon::elf;
use std::f64::consts::SQRT_2;

fn session(design: &str) -> Session {
    Session::new(
        Design::from_text(design).unwrap(),
        &Sidecar::default(),
        &board::chips::registry,
    )
    .unwrap()
}

/// The sine program on an ESP32-S3: 440 Hz at 48 kHz, amplitude 16000, both channels.
fn play(gain: &str, shutdown: &str, seconds: f64) -> Session {
    let mut session = session(&format!(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         U1 ESP32-S3: 3V3=3V3 GND=GND EN=EN GPIO4=BCLK GPIO5=LRC GPIO6=DIN\n\
         R1 10k: 3V3 EN\n\
         U2 MAX98357A: VIN=5V GND=GND BCLK=BCLK LRC=LRC DIN=DIN GAIN={gain} SD={shutdown} OUT+=OP OUT-=ON\n\
         R2 1M: 5V SDM\n\
         LS1 Speaker Symbol=Device:Speaker Sim.Params=ohm=8,w=5,f0=100: 1=OP 2=ON"
    ));
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/sine-s3.bin");
    let image = elf::raw(&std::fs::read(path).unwrap(), 0);
    session.board.load("U1", &image).unwrap();
    session.run(seconds).unwrap();
    session
}

/// Sound pressure at 1 m of the last tenth of a second, at 440 Hz.
fn heard(session: &Session) -> f32 {
    let (rate, _, samples) = session.sound("LS1", 0).unwrap();
    assert_eq!(rate, 48_000);
    tone(&samples[samples.len() - 4800..], 48_000.0, 440.0) as f32
}

/// What the program's sine gives at a gain in dB, into 8 ohm behind two transistors of 0.31 ohm.
fn expected(decibels: f64, share: f64) -> f32 {
    let peak = share * 16000.0 / 32768.0 * SQRT_2 * 10f64.powf((2.1 + decibels) / 20.0);
    let ohms = f64::hypot(8.62, 2.0 * std::f64::consts::PI * 440.0 * 60e-6);
    (peak / ohms * 8f64.sqrt() * 20e-6 * 10f64.powf(85.0 / 20.0)) as f32
}

/// The boot takes a fifth of a second; then the sine plays.
const LONG: f64 = 0.5;

#[test]
fn a_program_is_heard() {
    // GAIN open: 9 dB. SD_MODE through 1 Mohm against the 100 kohm inside: both channels mixed.
    let started = std::time::Instant::now();
    let session = play("G", "SDM", LONG);
    println!(
        "board with amplifier and speaker: {:.4} simulated seconds per second",
        LONG / started.elapsed().as_secs_f64()
    );
    let (sound, wanted) = (heard(&session), expected(9.0, 1.0));
    assert!((sound / wanted - 1.0).abs() < 0.03, "{sound} {wanted}");
    let (_, _, samples) = session.sound("LS1", 0).unwrap();
    let late = &samples[samples.len() - 4800..];
    assert!(tone(late, 48_000.0, 880.0) < 0.02 * sound as f64);
    let states = session.states();
    assert!((states["LS1"]["hz"].as_f64().unwrap() - 440.0).abs() < 1.0, "{states}");
    assert!(
        (states["U2"]["rate"].as_f64().unwrap() - 48_000.0).abs() < 100.0,
        "{states}"
    );
    assert_eq!(states["U2"]["bits"], 16);
    let errors: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note && finding.code != "console")
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn gain_and_shutdown_pins_count() {
    // GAIN on ground: 12 dB, and SD_MODE high: the left channel.
    let sound = heard(&play("GND", "3V3", LONG));
    let wanted = expected(12.0, 1.0);
    assert!((sound / wanted - 1.0).abs() < 0.03, "{sound} {wanted}");
    // SD_MODE low: silence.
    assert!(heard(&play("GND", "GND", LONG)) < 0.001 * wanted);
}
