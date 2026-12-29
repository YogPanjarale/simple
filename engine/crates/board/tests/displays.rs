//! Colour TFT and LED modules: a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;
use std::fmt::Write;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// SCK on P2, MOSI on P3, CS on P4, DC on P5, MISO on P6, reset on P7.
const TFT: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                   U1 script: VDD=3V3 GND=GND IO2=SCK IO3=MOSI IO4=CS IO5=DC IO6=MISO IO7=RST\n\
                   M1 ILI9341: VCC=3V3 GND=GND CS=CS DC=DC MOSI=MOSI SCK=SCK MISO=MISO RST=RST";

fn tft(script: &str) -> Session {
    let mut side = Sidecar::default();
    let settings = |key: &str, value: &str| BTreeMap::from([(key.to_string(), value.to_string())]);
    side.parts.insert("U1".into(), settings("script", script));
    side.parts.insert("M1".into(), settings("kind", "ili9341"));
    let mut session = Session::new(Design::from_text(TFT).unwrap(), &side, &no_chips).unwrap();
    session.run(0.02).unwrap();
    session
}

fn begin() -> String {
    "out 4 1\nout 2 0\nout 5 1\nout 7 1\nwait 1ms\n".into()
}

/// A command and its parameters under one selection.
fn send(script: &mut String, command: u8, parameters: &[u8]) {
    write!(
        script,
        "out 4 0\nout 5 0\nspi 2 3 6 0 1M {command:02x}\nwait 10us\nout 5 1\n"
    )
    .unwrap();
    if !parameters.is_empty() {
        script.push_str("spi 2 3 6 0 1M");
        for byte in parameters {
            write!(script, " {byte:02x}").unwrap();
        }
        writeln!(script, "\nwait {}us", 10 + 9 * parameters.len()).unwrap();
    }
    script.push_str("out 4 1\n");
}

/// As libraries start it: awake, on, upright and in 16 bit.
fn start(script: &mut String) {
    for (command, parameters) in [(0x11, &[][..]), (0x3a, &[0x55]), (0x36, &[0x48]), (0x29, &[])] {
        send(script, command, parameters);
    }
}

fn window(script: &mut String, columns: (u16, u16), pages: (u16, u16)) {
    for (command, (from, to)) in [(0x2a, columns), (0x2b, pages)] {
        let [a, b] = from.to_be_bytes();
        let [c, d] = to.to_be_bytes();
        send(script, command, &[a, b, c, d]);
    }
}

fn pixel(session: &Session, x: usize, y: usize) -> [u8; 3] {
    let picture = session.picture("M1").unwrap();
    let at = (y * picture.width as usize + x) * 3;
    picture.rgb[at..at + 3].try_into().unwrap()
}

/// Every pixel that is not black, with its colour.
fn lit(session: &Session) -> Vec<(usize, usize, [u8; 3])> {
    let picture = session.picture("M1").unwrap();
    let width = picture.width as usize;
    let pixels = picture.rgb.as_chunks::<3>().0.iter().enumerate();
    pixels
        .filter(|(_, rgb)| **rgb != [0, 0, 0])
        .map(|(at, rgb)| (at % width, at / width, *rgb))
        .collect()
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn pixels_land_in_their_window_in_16_and_18_bit() {
    let mut script = begin();
    start(&mut script);
    window(&mut script, (10, 11), (20, 21));
    // Red, green, blue; the fourth comes with "memory write continue".
    send(&mut script, 0x2c, &[0xf8, 0x00, 0x07, 0xe0, 0x00, 0x1f]);
    send(&mut script, 0x3c, &[0xff, 0xff]);
    send(&mut script, 0x3a, &[0x66]);
    window(&mut script, (100, 100), (200, 200));
    send(&mut script, 0x2c, &[0xfc, 0x80, 0x00]);
    let session = tft(&script);
    assert_eq!(
        lit(&session),
        [
            (10, 20, RED),
            (11, 20, GREEN),
            (10, 21, BLUE),
            (11, 21, [255; 3]),
            (100, 200, [255, 130, 0]),
        ]
    );
    let state = &session.states()["M1"];
    assert_eq!((&state["width"], &state["height"]), (&240.into(), &320.into()));
    assert!(session.board.findings.iter().all(|finding| finding.code == "console"));
}

#[test]
fn rotation_order_and_inversion() {
    let shown = |access: u8, invert: bool| {
        let mut script = begin();
        start(&mut script);
        send(&mut script, 0x36, &[access]);
        window(&mut script, (1, 1), (2, 2));
        send(&mut script, 0x2c, &[0xf8, 0x00]);
        if invert {
            send(&mut script, 0x21, &[]);
        }
        tft(&script)
    };
    // Portrait, landscape and the two turned round, as libraries set them.
    for (access, at) in [(0x48, (1, 2)), (0x28, (237, 1)), (0x88, (238, 317)), (0xe8, (2, 318))] {
        assert_eq!(lit(&shown(access, false)), [(at.0, at.1, RED)], "{access:#x}");
    }
    // Without the BGR bit red and blue change places.
    assert_eq!(lit(&shown(0x40, false)), [(1, 2, BLUE)]);
    let inverted = shown(0x48, true);
    assert_eq!(pixel(&inverted, 1, 2), [0, 255, 255]);
    assert_eq!(pixel(&inverted, 0, 0), [255; 3]);
}

#[test]
fn the_picture_needs_sleep_out_and_display_on_and_scrolls() {
    let mut script = begin();
    start(&mut script);
    window(&mut script, (0, 0), (50, 50));
    send(&mut script, 0x2c, &[0x07, 0xe0]);
    let check = |extra: &[(u8, &[u8])]| {
        let mut script = script.clone();
        for (command, parameters) in extra {
            send(&mut script, *command, parameters);
        }
        lit(&tft(&script))
    };
    assert_eq!(check(&[]), [(0, 50, GREEN)]);
    assert_eq!(check(&[(0x28, &[])]), []);
    assert_eq!(check(&[(0x10, &[])]), []);
    assert_eq!(check(&[(0x01, &[])]), [], "a software reset turns it off");
    // Lines 40 to 239 scroll; the area starts with line 45, so line 50 is shown 5 higher.
    let area: (u8, &[u8]) = (0x33, &[0, 40, 0, 200, 0, 80]);
    assert_eq!(check(&[area, (0x37, &[0, 45])]), [(0, 45, GREEN)]);
    // With line 55 first it has gone round to the far end of the area.
    assert_eq!(check(&[area, (0x37, &[0, 55])]), [(0, 235, GREEN)]);
    assert_eq!(check(&[area, (0x37, &[0, 55]), (0x13, &[])]), [(0, 50, GREEN)]);
}

#[test]
fn the_controller_is_read_over_miso() {
    let mut script = begin();
    for (command, answer) in [("d3", "00 00 00 00"), ("0c", "00")] {
        // The command goes with D/C low, the answer comes with it high.
        write!(
            script,
            "out 4 0\nout 5 0\nspi 2 3 6 0 1M {command}\nwait 20us\nout 5 1\n"
        )
        .unwrap();
        write!(script, "spi 2 3 6 0 1M {answer}\nwait 60us\nout 4 1\nwait 1us\n").unwrap();
    }
    let session = tft(&script);
    let said: Vec<_> = session.board.console.iter().map(|line| line.text.trim()).collect();
    assert_eq!(said, ["spi ok 00", "spi ok 00 00 93 41", "spi ok 00", "spi ok 06"]);
}

#[test]
fn a_reset_pin_held_low_keeps_it_dark() {
    let mut script = begin().replace("out 7 1", "out 7 0");
    start(&mut script);
    send(&mut script, 0x2c, &[0xff, 0xff]);
    assert_eq!(lit(&tft(&script)), []);
}

// ---------------------------------------------------------------- MAX7219

/// CLK on P2, DIN on P3, CS on P4; DOUT comes back on P6.
fn matrix(chain: u8, layout: &str, supply: &str, words: &[&[(u8, u8)]]) -> Session {
    let mut script = String::from("out 2 0\nout 3 0\nout 4 1\nin 6\nwait 1ms\n");
    for frame in words {
        script.push_str("out 4 0\n");
        for (address, value) in *frame {
            for bit in (0..16).rev() {
                let high = (u16::from_be_bytes([*address, *value]) >> bit) & 1;
                write!(script, "out 3 {high}\nwait 1us\nout 2 1\nwait 1us\nout 2 0\n").unwrap();
                script.push_str("wait 1us\nread 6\n");
            }
        }
        script.push_str("out 4 1\nwait 1us\n");
    }
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script)]));
    let settings = [
        ("kind", "max7219".to_string()),
        ("chain", chain.to_string()),
        ("layout", layout.into()),
    ];
    side.parts.insert(
        "M1".into(),
        settings
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    );
    let design = format!(
        "V1 {supply} Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nU1 script: VDD=5V GND=GND IO2=CLK IO3=DIN IO4=CS IO6=OUT\n\
         M1 MATRIX: VCC=5V GND=GND DIN=DIN CS=CS CLK=CLK DOUT=OUT"
    );
    let mut session = Session::new(Design::from_text(&design).unwrap(), &side, &no_chips).unwrap();
    session.run(0.01).unwrap();
    session
}

fn rows(session: &Session) -> Vec<String> {
    let picture = session.states()["M1"]["picture"].clone();
    serde_json::from_value(picture).unwrap()
}

/// Findings about the module.
fn complaints(session: &Session) -> usize {
    let findings = session.board.findings.iter();
    findings.filter(|finding| finding.message.contains("MAX7219")).count()
}

const ON: &[(u8, u8)] = &[(0x0c, 1)];
const ALL_DIGITS: &[(u8, u8)] = &[(0x0b, 7)];

#[test]
fn a_module_shows_its_digits_as_rows() {
    let words: &[&[(u8, u8)]] = &[ON, ALL_DIGITS, &[(1, 0x81)], &[(2, 0x01)], &[(8, 0xc0)]];
    let parola = rows(&matrix(1, "parola", "5V", words));
    assert_eq!(
        [&parola[0], &parola[1], &parola[7]],
        ["#......#", "#.......", "......##"]
    );
    let fc16 = rows(&matrix(1, "fc16", "5V", words));
    assert_eq!([&fc16[0], &fc16[1], &fc16[7]], ["#......#", ".......#", "##......"]);
    // Before the shutdown register says so nothing shows; a test lights all in spite of it.
    let dark = rows(&matrix(1, "parola", "5V", &words[1..]));
    assert!(dark.iter().all(|row| row == "........"));
    let tested = rows(&matrix(1, "parola", "5V", &[&[(0x0f, 1)]]));
    assert!(tested.iter().all(|row| row == "########"));
    // After power-up only the first digit is scanned.
    let one = rows(&matrix(1, "parola", "5V", &[ON, &[(1, 0xff)], &[(2, 0xff)]]));
    assert_eq!([&one[0], &one[1]], ["########", "........"]);
}

#[test]
fn decoded_digits_and_brightness() {
    let words: &[&[(u8, u8)]] = &[ON, ALL_DIGITS, &[(9, 0x01)], &[(1, 0x87)], &[(2, 0x07)], &[(10, 7)]];
    let session = matrix(1, "parola", "5V", words);
    // 7 with its point is DP, A, B and C; the next digit is not decoded.
    assert_eq!(rows(&session)[0], "....####");
    assert_eq!(rows(&session)[1], "###.....");
    assert_eq!(session.states()["M1"]["duty"][0], 15.0 / 32.0);
}

#[test]
fn words_go_through_the_chain_and_out_of_the_last() {
    // Two words under one selection: the first one ends up in the module behind, at the left.
    let words: &[&[(u8, u8)]] = &[
        &[(0x0c, 1), (0x0c, 1)],
        &[(1, 0x01), (1, 0x80)],
        // A no-op for the module at DIN leaves it as it was.
        &[(2, 0xff), (0, 0)],
        &[(0x0b, 1), (0x0b, 1)],
    ];
    let session = matrix(2, "parola", "5V", words);
    assert_eq!(rows(&session)[0], "#..............#");
    assert_eq!(rows(&session)[1], "########........");
    // What went in comes out of DOUT 32 clocks later: the first word of the first frame.
    let read: String = session
        .board
        .console
        .iter()
        .map(|line| line.text.trim().rsplit('=').next().unwrap())
        .collect();
    assert_eq!(&read[31..47], "0000110000000001");
    assert_eq!(complaints(&session), 0, "{:?}", session.board.findings);
}

#[test]
fn a_module_on_3v3_is_reported() {
    let mut session = matrix(1, "parola", "3.3V", &[ON, ALL_DIGITS, &[(1, 0xff)]]);
    session.run(0.2).unwrap();
    assert!(rows(&session).iter().all(|row| row == "........"));
    assert!(complaints(&session) > 0, "{:?}", session.board.findings);
}

// ---------------------------------------------------------------- a chain of pixels as one part

#[test]
fn a_pixel_panel_keeps_its_own_bits_and_passes_on_the_rest() {
    // Green, red and blue for each of four pixels: two in the panel, two behind it.
    let bytes: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 255];
    let mut script = String::from("out 2 0\nwait 1ms\n");
    for byte in bytes {
        for bit in (0..8).rev() {
            let (high, low) = if byte >> bit & 1 != 0 { (790, 430) } else { (290, 840) };
            write!(script, "out 2 1\nwait {high}ns\nout 2 0\nwait {low}ns\n").unwrap();
        }
    }
    let mut side = Sidecar::default();
    let settings = |key: &str, value: &str| BTreeMap::from([(key.to_string(), value.to_string())]);
    side.parts.insert("U1".into(), settings("script", &script));
    side.parts.insert("D1".into(), settings("pixels", "2"));
    let design = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nU1 script: VDD=5V GND=GND IO2=P2\n\
                  D1 WS2812B: VDD=5V VSS=GND DIN=P2 DOUT=NEXT\nD2 WS2812B: VDD=5V VSS=GND DIN=NEXT DOUT=LAST\n\
                  D3 WS2812B: VDD=5V VSS=GND DIN=LAST DOUT=-";
    let mut session = Session::new(Design::from_text(design).unwrap(), &side, &no_chips).unwrap();
    session.run(0.004).unwrap();
    let states = session.states();
    assert_eq!(states["D1"]["leds"], serde_json::json!([[2, 1, 3], [5, 4, 6]]));
    assert_eq!(states["D2"]["rgb"], serde_json::json!([8, 7, 9]));
    assert_eq!(states["D3"]["rgb"], serde_json::json!([11, 10, 255]));
}
