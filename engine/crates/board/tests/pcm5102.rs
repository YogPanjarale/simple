//! PCM5102A, driven at its pins and by a program.

use board::parts::sound::tone;
use board::{Design, Session, Sidecar};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::{Ps, SEC};
use std::collections::BTreeMap;
use std::f64::consts::{SQRT_2, TAU};

const BOARD: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
     U1 PCM5102A: CPVDD=3V3 CPGND=GND AVDD=3V3 AGND=GND DVDD=3V3 DGND=GND OUTL=OUTL OUTR=OUTR DEMP=DEMP FLT=FLT \
     SCK=SCK BCK=BCK DIN=DIN LRCK=LRCK FMT=FMT XSMT=XSMT\n\
     R1 10k: OUTL GND\nR2 10k: OUTR GND\n\
     U2 script: 3V3=3V3 GND=GND IO1=BCK IO2=DIN IO3=LRCK IO5=FMT IO6=XSMT IO7=FLT IO8=DEMP\n";
/// Its own chip for SCK, or a wire to ground.
const MASTER: &str = "U3 script: 3V3=3V3 GND=GND IO1=SCK\n";
const NO_MASTER: &str = "R3 1: SCK GND\n";
/// The scripts begin this long after power-on.
const BEGIN: f64 = 0.001;

#[derive(Clone, Copy)]
struct Wires {
    bits: u32,
    left_justified: bool,
    /// SCK in a frame, or none.
    master: u32,
    rate: u64,
    audible: bool,
    fast: bool,
    emphasis: bool,
}

const PLAIN: Wires = Wires {
    bits: 16,
    left_justified: false,
    master: 0,
    rate: 48_000,
    audible: true,
    fast: false,
    emphasis: false,
};

/// The script for these samples. Every line that sets a pin takes 10 ns.
fn serial(samples: &[[i32; 2]], wires: Wires) -> String {
    let Wires {
        bits, left_justified, ..
    } = wires;
    let mut text = format!(
        "out 1 0\nout 2 0\nout 3 1\nout 5 {}\nout 6 {}\nout 7 {}\nout 8 {}\n",
        left_justified as u8, wires.audible as u8, wires.fast as u8, wires.emphasis as u8
    );
    let bit = |word: i32, place: u32| word >> (bits - 1 - place) & 1 != 0;
    let mut edges: Vec<(Ps, u8, bool)> = Vec::new();
    for (index, frame) in samples.iter().enumerate() {
        for half in 0..2 {
            let clock = |step: u32| {
                let steps = u128::from(4 * bits) * index as u128 + u128::from(2 * bits * half + step);
                (steps * u128::from(SEC) / u128::from(4 * u64::from(bits) * wires.rate)) as Ps
            };
            let (left, own) = (half == 0, frame[half as usize]);
            let before = if left {
                samples[index.saturating_sub(1)][1]
            } else {
                frame[0]
            };
            edges.push((clock(0), 1, false));
            edges.push((clock(0), 3, left == left_justified));
            let first = if left_justified {
                bit(own, 0)
            } else {
                bit(before, bits - 1)
            };
            edges.push((clock(0), 2, first));
            for place in 0..bits {
                edges.push((clock(2 * place + 1), 1, true));
                edges.push((clock(2 * place + 2), 1, false));
                let next = if left_justified { place + 1 } else { place };
                if next < bits {
                    edges.push((clock(2 * place + 2), 2, bit(own, next)));
                }
            }
        }
    }
    edges.sort_by_key(|edge| edge.0);
    let mut now = 70_000;
    for (at, pin, high) in edges {
        if at > now {
            text += &format!("wait {}ps\n", at - now);
            now = at;
        }
        text += &format!("out {pin} {}\n", high as u8);
        now += 10_000;
    }
    text
}

fn session(script: &str, wires: Wires) -> Session {
    let mut side = Sidecar::default();
    let mut add = |part: &str, script: String| {
        side.parts
            .insert(part.into(), BTreeMap::from([("script".to_string(), script)]));
    };
    add("U2", script.into());
    let master = if wires.master > 0 {
        // One frame is a whole number of clocks, so all of them fit in one loop of many.
        let period = SEC / (wires.rate * u64::from(wires.master));
        let half = period / 2 - 10_000;
        let clock = format!("out 1 1\nwait {half}ps\nout 1 0\nwait {}ps\n", period - 20_000 - half);
        add("U3", clock.repeat(6000.max(wires.master as usize * 320)));
        MASTER
    } else {
        NO_MASTER
    };
    let design = Design::from_text(&format!("{BOARD}{master}")).unwrap();
    Session::new(design, &side, &board::chips::registry).unwrap()
}

fn play(samples: &[[i32; 2]], wires: Wires, seconds: f64) -> Session {
    let mut session = session(&serial(samples, wires), wires);
    session.run(BEGIN + seconds).unwrap();
    session
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn out(session: &Session) -> [f64; 2] {
    ["OUTL", "OUTR"].map(|net| session.board.net_volts(net).unwrap())
}

/// Amplitudes at the outputs, one look in each frame, over so many frames.
fn amplitudes(session: &mut Session, hertz: f64, frames: u32) -> [f64; 2] {
    let mut heard = [Vec::new(), Vec::new()];
    for _ in 0..frames {
        session.run(1.0 / 48_000.0).unwrap();
        for (heard, volts) in heard.iter_mut().zip(out(session)) {
            heard.push(volts as f32);
        }
    }
    heard.map(|heard| tone(&heard, 48_000.0, hertz))
}

fn close(value: f64, wanted: f64, within: f64) {
    assert!((value - wanted).abs() < within, "{value} instead of {wanted}");
}

/// Data sheet: 2.1 V RMS at full scale.
const PEAK: f64 = 2.1 * SQRT_2;

#[test]
fn a_sine_of_24_bits() {
    let samples: Vec<[i32; 2]> = (0..320)
        .map(|index| {
            let sine = (TAU * f64::from(index) / 48.0).sin() * f64::from(1 << 23);
            [(0.5 * sine).round() as i32, (-0.25 * sine).round() as i32]
        })
        .collect();
    let wires = Wires {
        bits: 24,
        master: 384,
        ..PLAIN
    };
    let mut session = play(&samples, wires, 0.0045);
    let [left, right] = amplitudes(&mut session, 1000.0, 96);
    close(left, 0.5 * PEAK, 0.005);
    close(right, 0.25 * PEAK, 0.003);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn words_of_16_24_and_32_bits() {
    for bits in [16, 24, 32] {
        let left = 1i32 << (bits - 2);
        let wires = Wires {
            bits,
            master: if bits == 24 { 384 } else { 0 },
            ..PLAIN
        };
        let session = play(&vec![[left, -left]; 260], wires, 0.0052);
        let [l, r] = out(&session);
        close(l, PEAK / 2.0, 0.001);
        close(r, -PEAK / 2.0, 0.001);
        assert_eq!(session.states()["U1"]["bits"], bits);
        assert!(codes(&session).is_empty(), "{bits}: {:?}", session.board.findings);
    }
}

#[test]
fn fmt_selects_left_justified_data_and_i2s_there_is_reported() {
    let left_justified = Wires {
        left_justified: true,
        ..PLAIN
    };
    let session = play(&[[1 << 14, -(1 << 13)]; 260], left_justified, 0.0052);
    close(out(&session)[0], 0.5 * PEAK, 0.001);
    close(out(&session)[1], -0.25 * PEAK, 0.001);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);

    // A quiet tone with every value of the lowest bit.
    let quiet: Vec<[i32; 2]> = (0..260)
        .map(|index| {
            let sample = (1000.0 * (TAU * f64::from(index) / 48.0).sin()).round() as i32;
            [sample, -sample]
        })
        .collect();
    assert!(codes(&play(&quiet, PLAIN, 0.0052)).is_empty());
    let script = serial(&quiet, PLAIN).replacen("out 5 0", "out 5 1", 1);
    let mut wrong = self::session(&script, PLAIN);
    wrong.run(BEGIN + 0.0052).unwrap();
    assert_eq!(codes(&wrong), ["format-mismatch"]);
    // The chip has no way to know: it plays the noise.
    assert_eq!(wrong.states()["U1"]["on"], true);
}

#[test]
fn loud_left_justified_sound_is_no_mismatch() {
    let tone = |index: i32| (32767.0 * (TAU * f64::from(index) / 48.0).sin()).round() as i32;
    let square = |index: i32| if index / 24 % 2 == 0 { 32767 } else { -32768 };
    let wires = Wires {
        left_justified: true,
        ..PLAIN
    };
    for samples in [
        vec![[24_000, -24_000]; 260],
        (0..260).map(|index| [tone(index), -tone(index)]).collect(),
        (0..260).map(|index| [square(index); 2]).collect(),
    ] {
        let session = play(&samples, wires, 0.0052);
        assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
        assert_eq!(session.states()["U1"]["on"], true);
    }
}

#[test]
fn halted_clocks_are_standby_and_no_fault() {
    let sound = serial(&[[1 << 14, -(1 << 13)]; 60], PLAIN);
    let mut session = session(&format!("wait 20ms\n{sound}wait 20ms\n{sound}"), PLAIN);
    session.run(BEGIN + 0.021).unwrap();
    close(out(&session)[0], PEAK / 2.0, 0.001);
    session.run(0.015).unwrap();
    assert_eq!(session.states()["U1"]["on"], false);
    assert_eq!(out(&session)[0], 0.0);
    session.run(0.0063).unwrap();
    close(out(&session)[0], PEAK / 2.0, 0.001);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn clocks_that_do_not_fit_are_reported() {
    let ticks = "out 1 1\nwait 300ns\nout 1 0\nwait 300ns\n".repeat(2000);
    let mut no_select = session(
        &format!("out 2 0\nout 3 0\nout 5 0\nout 6 1\nout 7 0\nout 8 0\n{ticks}"),
        PLAIN,
    );
    no_select.run(BEGIN + 0.001).unwrap();
    assert_eq!(codes(&no_select), ["dac-clock"]);

    let samples = [[1 << 14, 1 << 14]; 300];
    // 24 BCK in a half do not work without SCK, nor do 200 SCK in a frame.
    for wires in [Wires { bits: 24, ..PLAIN }, Wires { master: 200, ..PLAIN }] {
        let session = play(&samples, wires, 0.002);
        assert_eq!(codes(&session), ["dac-clock"]);
        assert_eq!(out(&session), [0.0; 2]);
    }
    let session = play(&samples, Wires { master: 256, ..PLAIN }, 0.0052);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    close(out(&session)[0], PEAK / 2.0, 0.001);
}

#[test]
fn mute_and_silence() {
    let samples = [[1 << 14, 1 << 14]; 300];
    let muted = Wires {
        audible: false,
        ..PLAIN
    };
    let session = play(&samples, muted, 0.0052);
    let state = &session.states()["U1"];
    assert_eq!((&state["soft_mute"], &state["mute"]), (&104.into(), &true.into()));
    assert_eq!(out(&session), [0.0; 2]);

    // 1 dB in each frame: four whole frames of these five.
    let sound = serial(&samples[..5], muted);
    let mut short = self::session(&format!("wait 5ms\n{sound}"), muted);
    short.run(BEGIN + 0.02).unwrap();
    assert_eq!(short.states()["U1"]["soft_mute"], 4);

    let silent = play(&vec![[0, 0]; 1100], PLAIN, 0.0225);
    assert_eq!(silent.states()["U1"]["mute"], true);
}

#[test]
fn deemphasis_at_44_100_hertz() {
    let wires = Wires {
        rate: 44_100,
        emphasis: true,
        ..PLAIN
    };
    // IEC 60908, 50 us and 15 us: nothing at low frequencies, 0.3 at the highest.
    let low = play(&[[1 << 14, 1 << 14]; 300], wires, 0.0062);
    close(out(&low)[0], PEAK / 2.0, 0.002);
    let highest: Vec<[i32; 2]> = (0..300).map(|index| [(1 - index % 2 * 2) << 14; 2]).collect();
    let high = play(&highest, wires, 0.0062);
    close(out(&high)[0].abs(), 0.3 * PEAK / 2.0, 0.002);
}

#[test]
fn the_filter_takes_22_frames() {
    let wires = Wires { master: 256, ..PLAIN };
    let sound = serial(&[[1 << 14, -(1 << 13)]; 60], wires);
    // Clocks need no lock with SCK, and power-on is long over.
    let mut session = session(&sound.replacen("out 1 0", "wait 5ms\nout 1 0", 1), wires);
    let frame = 1.0 / 48_000.0;
    // The first frame is whole one bit into the second; the first LRCK comes 70 ns in.
    session.run(BEGIN + 0.005 + 22.5 * frame).unwrap();
    assert_eq!(out(&session)[0], 0.0);
    session.run(2.0 * frame).unwrap();
    close(out(&session)[0], PEAK / 2.0, 0.001);
}

/// The sine program on an ESP32-S3: 440 Hz at 48 kHz, amplitude 16000, both channels.
fn program(dac: &str) -> Session {
    let design = format!(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         V2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         U1 ESP32-S3: 3V3=3V3 GND=GND EN=EN GPIO4=BCK GPIO5=LCK GPIO6=DIN\n\
         R1 10k: 3V3 EN\n{dac}\nR2 10k: OUTL GND\nR3 10k: OUTR GND"
    );
    let design = Design::from_text(&design).unwrap();
    let mut session = Session::new(design, &Sidecar::default(), &board::chips::registry).unwrap();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/sine-s3.bin");
    let image = elf::raw(&std::fs::read(path).unwrap(), 0);
    session.board.load("U1", &image).unwrap();
    session.run(0.5).unwrap();
    session
}

#[test]
fn a_program_plays_through_the_module() {
    let mut session = program("U2 GY-PCM5102: VIN=5V GND=GND LCK=LCK DIN=DIN BCK=BCK SCK=GND LOUT=OUTL ROUT=OUTR");
    for amplitude in amplitudes(&mut session, 440.0, 1200) {
        close(amplitude, 16000.0 / 32768.0 * PEAK, 0.01);
    }
    let state = &session.states()["U2"];
    close(state["rate"].as_f64().unwrap(), 48_000.0, 100.0);
    let bad = session.board.findings.iter();
    let bad: Vec<_> = bad
        .filter(|finding| finding.severity != Severity::Note && finding.code != "console")
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn an_open_sck_is_reported() {
    let session = program("U2 GY-PCM5102: VIN=5V GND=GND LCK=LCK DIN=DIN BCK=BCK SCK=S LOUT=OUTL ROUT=OUTR");
    assert!(codes(&session).contains(&"input-open"), "{:?}", session.board.findings);
}
