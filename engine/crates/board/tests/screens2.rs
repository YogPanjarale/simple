//! SH1106, ST7735, ST7789 and PCD8544 displays: their usual start, sent over the wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;
use std::fmt::Write;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// SCK on P2, MOSI on P3, CS on P4, DC on P5, reset on P7, backlight on P10.
const BOARD: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=SCK IO3=MOSI IO4=CS IO5=DC IO7=RST IO10=BL IO8=SDA IO9=SCL\n\
                     R1 4.7k: 3V3 SDA\n\
                     R2 4.7k: 3V3 SCL\n";
const PINS: &str = "VCC=3V3 GND=GND CS=CS DC=DC SDA=MOSI SCL=SCK RES=RST";

fn open(module: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    let design = Design::from_text(&format!("{BOARD}{module}")).unwrap();
    let mut session = Session::new(design, &side, &no_chips).unwrap();
    session.run(0.6).unwrap();
    session
}

fn tft(value: &str, script: &str) -> Session {
    open(&format!("M1 {value}: {PINS} BLK=BL"), script)
}

/// Select, DC and reset high, clock low, backlight on, then a reset pulse and the time it takes.
fn begin() -> String {
    "out 4 1\nout 2 0\nout 5 1\nout 10 1\nout 7 1\nwait 1ms\nout 7 0\nwait 20us\nout 7 1\nwait 6ms\n".into()
}

/// A command and its parameters under one selection.
fn send(script: &mut String, command: u8, parameters: &[u8]) {
    write!(
        script,
        "out 4 0\nout 5 0\nspi 2 3 6 0 1M {command:02x}\nwait 10us\nout 5 1\n"
    )
    .unwrap();
    data(script, parameters);
    script.push_str("out 4 1\n");
}

fn data(script: &mut String, bytes: &[u8]) {
    if !bytes.is_empty() {
        script.push_str("spi 2 3 6 0 1M");
        for byte in bytes {
            write!(script, " {byte:02x}").unwrap();
        }
        writeln!(script, "\nwait {}us", 10 + 9 * bytes.len()).unwrap();
    }
}

fn commands(script: &mut String, list: &[(u8, &[u8])]) {
    for &(command, parameters) in list {
        send(script, command, parameters);
    }
}

/// As the libraries start them: reset by software, awake, 16 bit, the access control, on.
fn start(script: &mut String, access: u8, invert: bool) {
    commands(script, &[(0x01, &[])]);
    script.push_str("wait 150ms\n");
    commands(script, &[(0x11, &[])]);
    script.push_str("wait 10ms\n");
    let inversion: u8 = if invert { 0x21 } else { 0x20 };
    commands(
        script,
        &[(0x3a, &[0x55]), (0x36, &[access]), (inversion, &[]), (0x29, &[])],
    );
}

/// One pixel of the colour at this column and row.
fn put(script: &mut String, column: u16, row: u16, colour: u16) {
    for (command, at) in [(0x2a, column), (0x2b, row)] {
        let [high, low] = at.to_be_bytes();
        send(script, command, &[high, low, high, low]);
    }
    send(script, 0x2c, &colour.to_be_bytes());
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

fn size(session: &Session) -> (u32, u32) {
    let picture = session.picture("M1").unwrap();
    (picture.width, picture.height)
}

fn complaints(session: &Session) -> Vec<&'static str> {
    session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code != "console")
        .map(|finding| finding.code)
        .collect()
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

// ---------------------------------------------------------------- ST7789 and ST7735

#[test]
fn an_st7789_of_240_by_240_needs_inversion_and_turns_with_an_offset_of_80() {
    let shown = |access: u8, column: u16, row: u16| {
        let mut script = begin();
        start(&mut script, access, true);
        put(&mut script, column, row, 0xf800);
        tft("ST7789 240x240", &script)
    };
    let upright = shown(0x00, 3, 5);
    assert_eq!(size(&upright), (240, 240));
    assert_eq!(lit(&upright), [(3, 5, RED)], "{:?}", upright.board.findings);
    assert_eq!(complaints(&upright), [""; 0]);
    // Turned round the glass starts 80 rows into the memory of 320.
    assert_eq!(lit(&shown(0xc0, 3, 85)), [(236, 234, RED)]);
    assert_eq!(lit(&shown(0xc0, 3, 5)), [], "these rows are beside the glass");
    // BGR swaps red and blue on this panel.
    assert_eq!(lit(&shown(0x08, 3, 5)), [(3, 5, BLUE)]);
    // Without inversion an IPS panel shows the opposite colours, black ground as white.
    let mut script = begin();
    start(&mut script, 0, false);
    put(&mut script, 3, 5, 0xf800);
    let picture = tft("ST7789 240x240", &script).picture("M1").unwrap();
    assert_eq!(picture.rgb[..3], [255; 3]);
    assert_eq!(picture.rgb[(5 * 240 + 3) * 3..][..3], [0, 255, 255]);
}

#[test]
fn an_st7789_of_240_by_320_and_its_landscape() {
    let mut script = begin();
    start(&mut script, 0x60, true);
    put(&mut script, 319, 0, 0x001f);
    let session = tft("ST7789", &script);
    assert_eq!(size(&session), (240, 320));
    assert_eq!(lit(&session), [(239, 319, BLUE)]);
}

#[test]
fn an_st7735_of_128_by_160_is_upright_with_mx_and_my() {
    let mut script = begin();
    start(&mut script, 0xc0, false);
    put(&mut script, 2, 3, 0xf800);
    let session = tft("ST7735", &script);
    assert_eq!(size(&session), (128, 160));
    assert_eq!(lit(&session), [(2, 3, RED)], "{:?}", session.board.findings);
    // Landscape, as the libraries set it: exchanged and mirrored. The glass is seen upright
    // here, so the corner of the turned picture is at its right.
    let mut script = begin();
    start(&mut script, 0xa0, false);
    put(&mut script, 2, 3, 0xf800);
    assert_eq!(lit(&tft("ST7735", &script)), [(124, 2, RED)]);
}

#[test]
fn the_small_st7735_shows_the_middle_of_its_memory() {
    let shown = |column, row| {
        let mut script = begin();
        start(&mut script, 0xc8, true);
        put(&mut script, column, row, 0xf800);
        tft("ST7735 80x160", &script)
    };
    let session = shown(26, 1);
    assert_eq!(size(&session), (80, 160));
    assert_eq!(lit(&session), [(0, 0, RED)], "{:?}", session.board.findings);
    assert_eq!(lit(&shown(105, 160)), [(79, 159, RED)]);
    assert_eq!(
        lit(&shown(0, 0)),
        [],
        "a library without the offset draws beside the glass"
    );
}

#[test]
fn pixels_of_12_and_18_bit_and_scrolling() {
    let mut script = begin();
    start(&mut script, 0, true);
    commands(
        &mut script,
        &[(0x3a, &[0x53]), (0x2c, &[0xf0, 0x00, 0x0f]), (0x3a, &[0x66])],
    );
    commands(&mut script, &[(0x2a, &[0, 2, 0, 2]), (0x2c, &[0, 0, 0xfc])]);
    let session = tft("ST7789", &script);
    assert_eq!(lit(&session), [(0, 0, RED), (1, 0, BLUE), (2, 0, BLUE)]);
    commands(&mut script, &[(0x37, &[1, 0x3f])]);
    let moved = lit(&tft("ST7789", &script));
    assert_eq!(moved, [(0, 1, RED), (1, 1, BLUE), (2, 1, BLUE)]);
}

#[test]
fn sleep_display_off_reset_and_backlight_leave_it_black() {
    let mut script = begin();
    start(&mut script, 0, true);
    put(&mut script, 1, 1, 0xf800);
    let after = |more: &str| {
        let session = tft("ST7789", &format!("{script}{more}"));
        (lit(&session).len(), session.states()["M1"]["on"] == true)
    };
    assert_eq!(after(""), (1, true));
    for command in [0x10, 0x28, 0x01] {
        let mut more = String::new();
        send(&mut more, command, &[]);
        assert_eq!(after(&more), (0, false), "{command:#x}");
    }
    assert_eq!(after("out 7 0\nwait 1ms\n"), (0, false), "held in reset");
    assert_eq!(after("out 7 0\nwait 1ms\nout 7 1\n"), (0, false), "asleep after it");
    assert_eq!(after("out 10 0\n"), (0, false), "no backlight");
}

#[test]
fn without_sleep_out_nothing_shows() {
    let mut script = begin();
    commands(&mut script, &[(0x3a, &[0x55]), (0x29, &[])]);
    put(&mut script, 1, 1, 0xf800);
    assert_eq!(lit(&tft("ST7789", &script)), []);
}

#[test]
fn a_display_without_select_pin_listens_all_the_time() {
    let mut script = begin();
    start(&mut script, 0, true);
    put(&mut script, 4, 4, 0xf800);
    let session = open(
        "M1 ST7789 240x240: VCC=3V3 GND=GND DC=DC SDA=MOSI SCL=SCK RES=RST",
        &script,
    );
    assert_eq!(lit(&session), [(4, 4, RED)]);
    assert_eq!(complaints(&session), [""; 0]);
}

#[test]
fn commands_too_soon_after_a_reset_are_lost_and_reported() {
    let mut script = begin();
    start(&mut script, 0, true);
    put(&mut script, 1, 1, 0xf800);
    // Sleep out right after the reset pulse.
    let soon = script.replace("wait 6ms\n", "wait 100us\n").replace("wait 150ms\n", "");
    let session = tft("ST7789", &soon);
    assert_eq!(complaints(&session), ["display-busy"]);
    // A reset of an awake display: sleep out has to wait 120 ms.
    let mut again = script.clone();
    again.push_str("out 7 0\nwait 20us\nout 7 1\nwait 6ms\n");
    commands(&mut again, &[(0x11, &[]), (0x29, &[])]);
    put(&mut again, 1, 1, 0xf800);
    let session = tft("ST7789", &again);
    assert_eq!(complaints(&session), ["display-busy"]);
    assert_eq!(lit(&session), []);
    // A pulse of a few microseconds is not a reset for sure.
    script.push_str("out 7 0\nwait 2us\nout 7 1\n");
    let session = tft("ST7789", &script);
    assert_eq!(complaints(&session), ["display-reset"]);
    assert_eq!(lit(&session).len(), 1);
}

#[test]
fn wires_that_lead_nowhere_are_reported() {
    let mut script = begin();
    start(&mut script, 0, true);
    put(&mut script, 1, 1, 0xf800);
    for (pin, lit_pixels) in [("RES=RST", 0), ("DC=DC", 0), ("CS=CS", 1)] {
        let name = pin.split('=').next().unwrap();
        let module = format!("M1 ST7789: {} BLK=BL", PINS.replace(pin, &format!("{name}=NC")));
        let session = open(&module, &script);
        assert_eq!(complaints(&session), ["display-wiring"], "{name}");
        assert_eq!(lit(&session).len(), lit_pixels, "{name}");
    }
}

// ---------------------------------------------------------------- SH1106

const SH1106_I2C: &str = "M1 SH1106: VCC=3V3 GND=GND SCL=SCL SDA=SDA";

/// Upright as the libraries set it (segments and commons reversed) and on.
const SH1106_START: &str =
    "i2c 9 8 400k 0x3c w 00 ae d5 80 a8 3f d3 00 40 ad 8b a1 c8 da 12 81 cf d9 f1 db 40 a4 a6 af";

fn rows(session: &mut Session) -> Vec<String> {
    let rows = session.snapshot()["parts"]["M1"]["picture"].clone();
    serde_json::from_value(rows).unwrap()
}

/// Column and row of every lit dot.
fn dots(session: &mut Session) -> Vec<(usize, usize)> {
    let rows = rows(session);
    let lit = |(y, row): (usize, &String)| {
        let row: Vec<_> = row.match_indices('#').map(|(x, _)| (x, y)).collect();
        row
    };
    rows.iter().enumerate().flat_map(lit).collect()
}

#[test]
fn an_sh1106_has_132_columns_and_the_glass_in_the_middle() {
    // Page 1, column 2 is the first of the glass; a byte there and one in column 0 beside it.
    let script = format!(
        "{SH1106_START}\ni2c 9 8 400k 0x3c w 00 b1 02 10\ni2c 9 8 400k 0x3c w 40 81\n\
         i2c 9 8 400k 0x3c w 00 b0 00 10\ni2c 9 8 400k 0x3c w 40 ff\n\
         i2c 9 8 400k 0x3c w 00 b7 01 18\ni2c 9 8 400k 0x3c w 40 01 80"
    );
    let mut session = open(SH1106_I2C, &script);
    // Column 129 is the last of the glass, column 130 is beside it.
    assert_eq!(dots(&mut session), [(0, 8), (0, 15), (127, 56)]);
    assert_eq!(complaints(&session), [""; 0]);
}

#[test]
fn an_sh1106_stops_at_its_last_column_and_takes_no_windows() {
    let script = format!("{SH1106_START}\ni2c 9 8 400k 0x3c w 00 b0 02 18\ni2c 9 8 400k 0x3c w 40 01*4");
    // Page addressing only: the column runs to 131 and stays there, no next page.
    let mut session = open(SH1106_I2C, &script);
    assert_eq!(dots(&mut session), []);
    // The SSD1306 way: a window over everything. The SH1106 reads its bytes as commands.
    let script = format!("{SH1106_START}\ni2c 9 8 400k 0x3c w 00 20 00 21 00 7f 22 00 07\ni2c 9 8 400k 0x3c w 40 ff*4");
    let session = open(SH1106_I2C, &script);
    assert_eq!(complaints(&session), ["display-command"]);
}

#[test]
fn an_sh1106_on_spi_with_reset_and_without_select() {
    let module = "M1 SH1106: VCC=3V3 GND=GND CLK=SCK MOSI=MOSI RES=RST DC=DC";
    let mut script = begin();
    for command in [0xae, 0xa1, 0xc8, 0xaf, 0xb0, 0x02, 0x10] {
        send(&mut script, command, &[]);
    }
    data(&mut script, &[0x01]);
    let mut session = open(module, &script);
    assert_eq!(dots(&mut session), [(0, 0)]);
    assert_eq!(complaints(&session), [""; 0]);
    // A reset switches it off; the memory stays.
    script.push_str("out 7 0\nwait 20us\nout 7 1\nwait 1ms\n");
    let mut session = open(module, &script);
    assert_eq!(dots(&mut session), []);
    for command in [0xa1, 0xc8, 0xaf] {
        send(&mut script, command, &[]);
    }
    assert_eq!(dots(&mut open(module, &script)), [(0, 0)]);
    let session = open(&module.replace("DC=DC", "DC=NC"), &script);
    assert_eq!(complaints(&session), ["display-wiring"]);
}

// ---------------------------------------------------------------- PCD8544

const NOKIA: &str = "M1 Nokia 5110: VCC=3V3 GND=GND RST=RST CE=CS DC=DC DIN=MOSI CLK=SCK";

/// Commands go with DC low, data with it high.
fn nokia(commands: &[u8], bytes: &[u8]) -> String {
    let mut script = String::from("out 4 0\nout 5 0\n");
    data(&mut script, commands);
    script.push_str("out 5 1\n");
    data(&mut script, bytes);
    script.push_str("out 4 1\n");
    script
}

/// Contrast in the extended set, then normal mode, as the libraries start it.
const NOKIA_START: [u8; 6] = [0x21, 0x14, 0xbf, 0x04, 0x20, 0x0c];

/// Clears all 504 bytes.
fn cleared() -> String {
    let mut script = begin();
    script.push_str(&nokia(&[0x20, 0x80, 0x40], &[]));
    script.push_str("out 4 0\nout 5 1\nspi 2 3 6 0 1M 00*504\nwait 5ms\nout 4 1\n");
    script
}

#[test]
fn a_nokia_display_shows_banks_of_eight_rows() {
    let mut script = cleared();
    script.push_str(&nokia(&NOKIA_START, &[]));
    // Column 83 of the first bank: the address runs on into the second one.
    script.push_str(&nokia(&[0x80 | 83, 0x40], &[0x01, 0x80]));
    let mut session = open(NOKIA, &script);
    assert_eq!(dots(&mut session), [(83, 0), (0, 15)], "{:?}", session.board.findings);
    assert_eq!(complaints(&session), [""; 0]);
    assert_eq!(rows(&mut session).len(), 48);
    // Vertical addressing: the next byte goes below.
    let mut down = script.clone();
    down.push_str(&nokia(&[0x22, 0x85, 0x41], &[0x01, 0x01]));
    let shown = dots(&mut open(NOKIA, &down));
    assert_eq!(shown, [(83, 0), (5, 8), (0, 15), (5, 16)]);
    // Inverse, all on, blank and power down.
    for (command, count) in [(0x0d, 84 * 48 - 2), (0x09, 84 * 48), (0x08, 0), (0x24, 0)] {
        let session = &mut open(NOKIA, &format!("{script}{}", nokia(&[command], &[])));
        assert_eq!(dots(session).len(), count, "{command:#x}");
    }
}

#[test]
fn a_nokia_display_without_contrast_or_reset_stays_blank_and_says_so() {
    let mut script = cleared();
    script.push_str(&nokia(&[0x20, 0x0c, 0x80, 0x40], &[0xff]));
    let mut session = open(NOKIA, &script);
    assert_eq!(dots(&mut session), []);
    assert_eq!(complaints(&session), ["display-contrast"]);
    // Reset tied to the supply: no pulse after power-up.
    let mut script = cleared();
    script.push_str(&nokia(&NOKIA_START, &[0xff]));
    let mut session = open(&NOKIA.replace("RST=RST", "RST=3V3"), &script);
    assert_eq!(dots(&mut session), []);
    assert_eq!(complaints(&session), ["display-reset"]);
    let session = open(&NOKIA.replace("RST=RST", "RST=NC"), &script);
    assert_eq!(complaints(&session), ["display-wiring"]);
}

#[test]
fn a_nokia_display_shows_noise_until_it_is_cleared() {
    let mut script = begin();
    script.push_str(&nokia(&NOKIA_START, &[]));
    let count = dots(&mut open(NOKIA, &script)).len();
    assert!(count > 500, "{count}");
}
