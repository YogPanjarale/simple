//! Reading board files.

use copper::{Board, Point};

fn board(items: &str) -> String {
    format!(
        "(kicad_pcb\n(version 20241229)\n(layers (0 \"F.Cu\" signal) (4 \"In1.Cu\" signal) (2 \"B.Cu\" signal) (1 \"F.Mask\" user))\n(net 0 \"\")\n(net 1 \"GND\")\n(net 2 \"OUT\")\n{items}\n)\n"
    )
}

fn error(text: &str) -> String {
    Board::read(text).err().expect("this has to fail").to_string()
}

fn nm(x: f64, y: f64) -> Point {
    Point {
        x: (x * 1e6).round() as i64,
        y: (y * 1e6).round() as i64,
    }
}

#[test]
fn a_footprint_with_its_pads() {
    let text = board(
        r#"(footprint "Resistor_SMD:R_0603" (layer "B.Cu") (at 100 50 90)
            (property "Reference" "R7" (at 0 0) (layer "B.SilkS"))
            (property "Value" "4k7 \"1%\"" (at 0 0) (layer "B.Fab"))
            (property "MPN" "RC0603" (at 0 0) (layer "B.Fab"))
            (something_new (from the future) 5)
            (pad "1" smd roundrect (at -0.8 0.1 90) (size 0.8 0.9) (layers "B.Cu" "B.Mask") (roundrect_rratio 0.25) (net 1 "GND"))
            (pad "2" thru_hole circle (at 0.8 0.1 90) (size 1.6 1.6) (drill oval 0.8 1) (layers "*.Cu" "*.Mask") (net 2 "OUT"))
            (pad "" np_thru_hole circle (at 0 3) (size 1 1) (drill 1) (layers "*.Cu" "*.Mask")))"#,
    );
    let board = Board::read(&text).unwrap();
    let part = &board.footprints[0];
    assert_eq!(
        (part.name.as_str(), part.reference(), part.value()),
        ("Resistor_SMD:R_0603", "R7", "4k7 \"1%\"")
    );
    assert_eq!(part.property("MPN"), Some("RC0603"));
    assert_eq!((part.position, part.angle, part.back), (nm(100.0, 50.0), 90.0, true));

    let [first, second, hole] = &board.pads[..] else {
        panic!("{} pads", board.pads.len())
    };
    // KiCad turns counterclockwise on the screen, where y points down: (-0.8, 0.1) goes to (0.1, 0.8).
    assert_eq!(
        (first.number.as_str(), first.footprint, first.position),
        ("1", 0, nm(100.1, 50.8))
    );
    assert_eq!(second.position, nm(100.1, 49.2));
    assert_eq!(board.nets[second.net], "OUT");
    assert_eq!(second.drill, Some((800_000, 1_000_000)));
    let layers = |i: usize| board.pads[i].copper.iter().fold(0, |all, c| all | c.layers);
    assert_eq!(layers(0), 1 << 31, "back copper only");
    assert_eq!(layers(1), 1 | 1 << 1 | 1 << 31, "all copper layers of this board");
    assert!(!first.plated && second.plated && !hole.plated);
    assert!(hole.copper.is_empty(), "the hole takes all of the copper away");
}

#[test]
fn tracks_arcs_and_vias() {
    let text = board(
        r#"(segment (start 1 2) (end 3.000001 -4.5) (width 0.25) (layer "In1.Cu") (net 2) (uuid "a"))
           (arc (start 1 0) (mid 0 1) (end -1 0) (width 0.2) (layer "F.Cu") (net 1))
           (via blind (at 5 5) (size 0.6) (drill 0.3) (layers "In1.Cu" "B.Cu") (net 1))"#,
    );
    let board = Board::read(&text).unwrap();
    let [line, arc] = &board.tracks[..] else { panic!() };
    assert_eq!(
        (line.start, line.end, line.width, line.layer),
        (
            nm(1.0, 2.0),
            Point {
                x: 3_000_001,
                y: -4_500_000
            },
            250_000,
            1
        )
    );
    assert_eq!(arc.mid, Some(nm(0.0, 1.0)));
    assert!(
        (arc.length() - std::f64::consts::PI * 1e6).abs() < 1.0,
        "half a circle of 1 mm radius: {}",
        arc.length()
    );
    assert_eq!(board.vias[0].copper[0].layers, 1 << 1 | 1 << 31);
    assert_eq!(board.vias[0].drill, 300_000);
}

#[test]
fn nets_are_numbers_until_kicad_9_and_names_in_kicad_10() {
    for (version, table, net) in [
        ("20240108", "(net 0 \"\") (net 7 \"3\")", "7"),
        ("20260206", "", "\"3\""),
    ] {
        let text = format!(
            "(kicad_pcb (version {version}) (layers (0 \"F.Cu\" signal)) {table} (segment (start 0 0) (end 1 0) (width 1) (layer \"F.Cu\") (net {net})))"
        );
        let board = Board::read(&text).unwrap();
        assert_eq!(board.nets[board.tracks[0].net], "3", "version {version}");
    }
}

#[test]
fn a_zone_keeps_its_filled_areas_apart() {
    let text = board(
        r#"(zone (net 1) (net_name "GND") (layers "F.Cu" "B.Cu") (polygon (pts (xy 0 0) (xy 9 0) (xy 9 9)))
            (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 1 0) (xy 1 1)))
            (filled_polygon (layer "B.Cu") (island) (pts (xy 0 0) (arc (start 1 0) (mid 2 1) (end 1 2)) (xy 0 2))))
           (zone (net 0) (net_name "") (layer "F.Cu") (keepout (tracks not_allowed)) (polygon (pts (xy 0 0) (xy 9 0) (xy 9 9))))"#,
    );
    let board = Board::read(&text).unwrap();
    assert_eq!(
        board
            .fills
            .iter()
            .map(|f| (f.zone, f.copper.layers))
            .collect::<Vec<_>>(),
        [(0, 1), (0, 1 << 31)]
    );
}

#[test]
fn a_broken_file_names_the_line() {
    let ok = board("(segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net 1))");
    assert!(Board::read(&ok).is_ok());
    // Seven lines of head, so the item is in line 7.
    for (item, line, word) in [
        (
            "(segment (start 0 0) (end 1 x) (width 0.2) (layer \"F.Cu\") (net 1))",
            7,
            "x",
        ),
        ("(segment (start 0 0) (width 0.2)\n(layer \"F.Cu\") (net 1))", 7, "end"),
        (
            "(segment (start 0 0) (end 1 0) (width 0.2)\n(layer \"F.Cu\") (net 9))",
            8,
            "net 9",
        ),
        (
            "(segment (start 0 0) (end 1 0) (width 0.2)\n(layer \"In7.Cu\") (net 1))",
            8,
            "In7.Cu",
        ),
        (
            "(via (at 0\n1200) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net 1))",
            8,
            "1 m",
        ),
        (
            "(footprint \"a\" (layer \"F.Cu\") (at 0 0)\n(pad \"1\" smd blob (at 0 0) (size 1 1) (layers \"F.Cu\")))",
            8,
            "blob",
        ),
    ] {
        let message = error(&board(item));
        assert!(
            message.starts_with(&format!("line {line}:")) && message.contains(word),
            "{item}: {message}"
        );
    }
    assert!(error("(kicad_pcb (version 20241229)\n(net 1 \"GND").starts_with("line 2:"));
    assert!(error("(kicad_pcb (version 20241229)\n(net 1 \"GND\")\n").starts_with("line 3:"));
    assert!(error("(kicad_sch (version 20241229))").contains("kicad_pcb"));
    assert!(
        error("(kicad_pcb (version 20221018))").contains("KiCad 8"),
        "KiCad 7 keeps other names"
    );
    assert!(error("").starts_with("line 1:"));
    assert!(error(&format!("(kicad_pcb {}", "(".repeat(100_000))).contains("deep"));
}

#[test]
fn a_bracket_too_many_is_reported_and_not_fatal() {
    let whole = Board::read("(kicad_pcb (version 20241229) (net 1 \"GND\"))\n").unwrap();
    assert_eq!((whole.nets.len(), whole.cut_off_at), (2, None));
    let cut = Board::read("(kicad_pcb (version 20241229) (net 1 \"GND\"))\n(net 2 \"VCC\"))").unwrap();
    assert_eq!((cut.nets.len(), cut.cut_off_at), (2, Some(2)));
}

#[test]
fn the_outline_of_the_board_is_not_copper() {
    let text =
        board(r#"(gr_rect (start 5 5) (end 95 60) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))"#);
    let board = Board::read(&text).unwrap();
    assert!(board.drawings.is_empty());
    let (points, radius, filled) = board.edges[0].outline();
    assert_eq!((points.len(), radius, filled), (5, 50_000, false));
    assert_eq!(points[2], nm(95.0, 60.0));
}
