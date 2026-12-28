//! Joining copper, on boards small enough to judge by eye.

use copper::{Board, Copper, Item, Joined};

const HEAD: &str = r#"(kicad_pcb (version 20260206)
(layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
(setup (stackup (layer "F.Cu" (type "copper") (thickness 0.07)) (layer "core" (type "core") (thickness 1.5))))"#;

fn read(items: &[String]) -> Board {
    Board::read(&format!("{HEAD}\n{}\n)", items.join("\n"))).unwrap()
}

fn track(from: (f64, f64), to: (f64, f64), layer: &str, net: &str) -> String {
    format!(
        "(segment (start {} {}) (end {} {}) (width 0.2) (layer \"{layer}\") (net \"{net}\"))",
        from.0, from.1, to.0, to.1
    )
}

fn via(x: f64, y: f64, more: &str, net: &str) -> String {
    format!("(via (at {x} {y}) (size 0.6) (drill 0.3) {more} (layers \"F.Cu\" \"B.Cu\") (net \"{net}\"))")
}

fn pad(number: &str, x: f64, y: f64, layers: &str, net: &str) -> String {
    format!("(pad \"{number}\" smd rect (at {x} {y}) (size 1 1) (layers {layers}) (net \"{net}\"))")
}

fn part(more: &str, pads: &[String]) -> String {
    format!(
        "(footprint \"part\" (layer \"F.Cu\") (at 0 0) {more} {})",
        pads.join(" ")
    )
}

fn together(joined: &Joined, a: Item, b: Item) -> bool {
    joined.islands.iter().any(|i| i.contains(&a) && i.contains(&b))
}

const A: Item = Item::Pad(0);
const B: Item = Item::Pad(1);

/// Two pads with two tracks in a row, and a longer way round over two vias and the back.
fn two_ways() -> Board {
    read(&[
        part(
            "",
            &[
                pad("1", 0.0, 0.0, "\"F.Cu\"", "N"),
                pad("2", 10.0, 0.0, "\"F.Cu\"", "N"),
            ],
        ),
        track((0.0, 0.0), (5.0, 0.0), "F.Cu", "N"),
        track((5.0, 0.0), (10.0, 0.0), "F.Cu", "N"),
        track((0.0, 0.0), (0.0, 5.0), "F.Cu", "N"),
        track((0.0, 5.0), (10.0, 5.0), "B.Cu", "N"),
        track((10.0, 5.0), (10.0, 0.0), "F.Cu", "N"),
        via(0.0, 5.0, "", "N"),
        via(10.0, 5.0, "", "N"),
    ])
}

#[test]
fn cutting_tracks_and_vias() {
    let board = two_ways();
    let copper = Copper::new(&board);
    let pieces = |removed: &[Item]| {
        let joined = copper.join(removed);
        (joined.nets[1].len(), together(&joined, A, B))
    };
    assert_eq!(pieces(&[]), (1, true));
    assert_eq!(pieces(&[Item::Track(0)]), (1, true), "the way round is left");
    assert_eq!(
        pieces(&[Item::Track(0), Item::Via(1)]),
        (2, false),
        "a cold via cuts it"
    );
    assert_eq!(pieces(&[Item::Track(0), Item::Track(3)]), (2, false));
    assert_eq!(pieces(&[]), (1, true), "nothing is remembered");
    let joined = copper.join(&[Item::Track(1)]);
    assert!(
        joined.islands.iter().flatten().all(|&i| i != Item::Track(1)),
        "what is removed is in no island"
    );
}

#[test]
fn the_way_between_two_pads() {
    let board = two_ways();
    let copper = Copper::new(&board);
    assert_eq!(copper.route(A, B, &[]), Some(vec![Item::Track(0), Item::Track(1)]));
    assert_eq!(
        copper.route(A, B, &[Item::Track(1)]),
        Some(vec![
            Item::Track(2),
            Item::Via(0),
            Item::Track(3),
            Item::Via(1),
            Item::Track(4)
        ])
    );
    assert_eq!(copper.route(A, B, &[Item::Track(1), Item::Via(0)]), None);
}

#[test]
fn resistance_of_a_track() {
    let board = two_ways();
    // 1/58 ohm mm2/m, 5 mm long, 0.2 mm wide, 0.07 mm thick: 6.158 mohm by hand.
    assert!(
        (board.resistance(&board.tracks[0]) - 6.158e-3).abs() < 1e-6,
        "{}",
        board.resistance(&board.tracks[0])
    );
    // The back is not in the stackup: KiCad's 0.035 mm, 10 mm long, so four times as much.
    assert!(
        (board.resistance(&board.tracks[3]) - 24.631e-3).abs() < 1e-6,
        "{}",
        board.resistance(&board.tracks[3])
    );
}

#[test]
fn two_nets_that_touch_are_one_island() {
    let board = read(&[
        track((0.0, 0.0), (4.0, 0.0), "F.Cu", "A"),
        track((2.0, -2.0), (2.0, 2.0), "F.Cu", "B"),
        track((3.0, -2.0), (3.0, 2.0), "B.Cu", "C"),
    ]);
    let joined = Copper::new(&board).join(&[]);
    assert_eq!(
        joined.islands,
        [vec![Item::Track(0), Item::Track(1)], vec![Item::Track(2)]]
    );
    let [short] = &joined.shorts[..] else {
        panic!("{:?}", joined.shorts)
    };
    assert_eq!(short.nets.map(|n| board.nets[n].as_str()), ["A", "B"]);
    assert_eq!(
        (short.at.x, short.at.y, short.layer, short.net_tie),
        (2_000_000, 0, 0, false)
    );
}

#[test]
fn a_short_does_not_mend_a_cut_net() {
    let board = read(&[
        track((0.0, 0.0), (1.0, 0.0), "F.Cu", "A"),
        track((3.0, 0.0), (4.0, 0.0), "F.Cu", "A"),
        track((0.0, 0.0), (4.0, 0.0), "F.Cu", "B"),
    ]);
    let joined = Copper::new(&board).join(&[]);
    assert_eq!(joined.nets.iter().map(Vec::len).collect::<Vec<_>>(), [0, 2, 1]);
    assert_eq!(joined.islands.len(), 1);
}

#[test]
fn drawn_copper_without_a_net_joins_too() {
    let bridge = "(fp_line (start 0 0) (end 4 0) (stroke (width 0.3) (type solid)) (layer \"F.Cu\"))";
    let pads = [pad("1", 0.0, 0.0, "\"F.Cu\"", "A"), pad("2", 4.0, 0.0, "\"F.Cu\"", "B")];
    for (tie, expected) in [("", false), ("(net_tie_pad_groups \"1,2\")", true)] {
        let board = read(&[part(&format!("{tie} {bridge}"), &pads)]);
        let joined = Copper::new(&board).join(&[]);
        assert!(together(&joined, A, B));
        assert_eq!(joined.shorts.iter().map(|s| s.net_tie).collect::<Vec<_>>(), [expected]);
    }
}

#[test]
fn only_a_plated_hole_joins_both_sides() {
    let both = "\"F.Cu\" \"B.Cu\"";
    let ends = [
        track((0.0, 0.0), (3.0, 0.0), "F.Cu", "N"),
        track((0.0, 0.0), (0.0, 3.0), "B.Cu", "N"),
    ];
    for (kind, pieces) in [("smd rect", 2), ("np_thru_hole rect", 2), ("thru_hole rect", 1)] {
        let drill = if kind.contains("hole") { "(drill 0.5)" } else { "" };
        let pad = pad("1", 0.0, 0.0, both, "N")
            .replace("smd rect", kind)
            .replace("(layers", &format!("{drill} (layers"));
        let board = read(&[part("", &[pad]), ends[0].clone(), ends[1].clone()]);
        assert_eq!(Copper::new(&board).join(&[]).nets[1].len(), pieces, "{kind}");
    }
}

/// KiCad numbers the nets of a pin without a connection when it has several pads.
#[test]
fn pads_of_one_pin_are_no_short() {
    for (first, number, shorts) in [("1", "1", 0), ("1", "2", 1), ("", "", 1)] {
        let pads = [
            pad(first, 0.0, 0.0, "\"F.Cu\"", "unconnected-(U1-Pad1)"),
            pad(number, 0.5, 0.0, "\"F.Cu\"", "unconnected-(U1-Pad1)_1"),
        ];
        let board = read(&[part("", &pads)]);
        assert_eq!(Copper::new(&board).join(&[]).shorts.len(), shorts, "pad {number}");
    }
}

/// Judged by hand: in KiCad 10 the check takes such a ring for touched or not, depending on the side,
/// while the outline that KiCad plots is a whole ring.
#[test]
fn a_ring_in_a_pad_is_copper_with_a_hole() {
    let ring = "(options (anchor rect)) (primitives (gr_circle (center 2 0) (end 3 0) (width 0.2) (fill no)))";
    let ring = pad("1", 0.0, 0.0, "\"F.Cu\"", "N")
        .replace("smd rect", "smd custom")
        .replace("(size 1 1)", &format!("(size 2.2 0.2) {ring}"));
    // The ring reaches from 0.9 to 1.1 mm around (2, 0), and a track 0.1 mm beyond its middle.
    for (x, y, pieces) in [
        (2.0, 0.0, 2),
        (2.0, 0.79, 2),
        (2.0, 0.81, 1),
        (3.19, 0.0, 1),
        (3.21, 0.0, 2),
        (2.0, -1.19, 1),
        (2.0, -1.21, 2),
    ] {
        let board = read(&[
            part("", std::slice::from_ref(&ring)),
            track((x, y), (x, y), "F.Cu", "N"),
        ]);
        assert_eq!(Copper::new(&board).join(&[]).nets[1].len(), pieces, "track at {x} {y}");
    }
}

/// KiCad's connectivity does not look at back drills, so this one is judged by hand.
#[test]
fn a_back_drill_takes_the_via_away() {
    let items = |more| {
        let ends = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"].map(|l| track((0.0, 0.0), (3.0, 0.0), l, "N"));
        read(&[&ends[..], &[via(0.0, 0.0, more, "N")]].concat())
    };
    let pieces = |more| Copper::new(&items(more)).join(&[]).nets[1].len();
    assert_eq!(pieces(""), 1);
    assert_eq!(
        pieces("(backdrill (size 0.5) (layers \"B.Cu\" \"In2.Cu\"))"),
        3,
        "front and In1 are left"
    );
    assert_eq!(pieces("(tertiary_drill (size 0.5) (layers \"F.Cu\" \"F.Cu\"))"), 2);
}
