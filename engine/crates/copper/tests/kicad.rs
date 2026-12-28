//! Compares the joined copper with KiCad's own connectivity, board by board.
//! `kicad_answers.py` makes the answers, its head describes the format.

use copper::{Board, Copper, Item, LAYER_COUNT};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The tracks and vias that an answer names by their place.
fn find_removed(board: &Board, answer: &Value) -> Result<Vec<Item>, String> {
    let nm = |v: &Value| (v.as_f64().unwrap() * 1e6).round() as i64;
    let mut found = Vec::new();
    for place in answer["removed"].as_array().unwrap() {
        let [x1, y1, x2, y2] = [0, 1, 2, 3].map(|i| nm(&place[i]));
        let layer = (0..LAYER_COUNT)
            .find(|&l| copper::layer_name(l) == place[5].as_str().unwrap())
            .unwrap();
        let tracks = board.tracks.iter().enumerate().filter(|(_, t)| {
            !place[4].as_bool().unwrap()
                && t.layer == layer
                && [t.start.x, t.start.y, t.end.x, t.end.y] == [x1, y1, x2, y2]
        });
        // The older answers name the first layer of a via, which depends on its kind, so the place decides.
        let vias = board
            .vias
            .iter()
            .enumerate()
            .filter(|(_, v)| place[4].as_bool().unwrap() && [v.position.x, v.position.y] == [x1, y1]);
        let item = tracks
            .map(|(i, _)| Item::Track(i))
            .chain(vias.map(|(i, _)| Item::Via(i)))
            .find(|i| !found.contains(i));
        found.push(item.ok_or_else(|| format!("nothing to remove at {place}"))?);
    }
    Ok(found)
}

/// KiCad shows a slash in a net name, but its older files hold `{slash}`.
fn shown(net: &str) -> String {
    net.replace("{slash}", "/")
}

/// Compares every answer for one board. Returns how many copies and nets were compared, and the differences.
fn compare(board: &Board, answers: &[&Value]) -> (usize, usize, Vec<String>) {
    let copper = Copper::new(board);
    let (mut nets, mut wrong) = (0, Vec::new());
    for answer in answers {
        let removed = match find_removed(board, answer) {
            Ok(removed) => removed,
            Err(error) => {
                wrong.push(format!("another version of this board, {error}"));
                continue;
            }
        };
        let joined = copper.join(&removed);
        let mut missing = BTreeMap::new();
        for (net, pieces) in joined.nets.iter().enumerate().skip(1) {
            nets += 1;
            // KiCad does not ask for a connection to a fill that touches nothing.
            let count = pieces.iter().filter(|p| !matches!(p[..], [Item::Fill(_)])).count();
            if count > 1 {
                missing.insert(shown(&board.nets[net]), count as u64 - 1);
            }
        }
        let expected: BTreeMap<String, u64> = answer["nets"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(net, n)| (shown(net), n.as_u64().unwrap()))
            .collect();
        for net in missing
            .keys()
            .chain(expected.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            let (ours, kicad) = (missing.get(net).unwrap_or(&0), expected.get(net).unwrap_or(&0));
            if ours != kicad {
                wrong.push(format!(
                    "{} removed, {net}: {ours} missing, KiCad says {kicad}",
                    removed.len()
                ));
            }
        }
        if let Some(shorts) = answer.get("shorts") {
            // Net ties are meant to join, KiCad does not report them.
            let mut ours: Vec<[String; 2]> = joined
                .shorts
                .iter()
                .filter(|s| !s.net_tie)
                .map(|s| s.nets.map(|n| board.nets[n].clone()))
                .collect();
            ours.iter_mut().for_each(|pair| pair.sort());
            ours.sort();
            ours.dedup();
            let kicad: Vec<[String; 2]> = serde_json::from_value(shorts.clone()).unwrap();
            if ours != kicad {
                wrong.push(format!(
                    "{} removed, shorts: {ours:?}, KiCad says {kicad:?}",
                    removed.len()
                ));
            }
        }
    }
    (answers.len(), nets, wrong)
}

fn check(folder: &Path, answers: &Path, find: impl Fn(&Path, &str) -> Option<PathBuf>) {
    let answers: Vec<Value> = serde_json::from_str(&read(answers)).unwrap();
    let mut boards: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for answer in &answers {
        boards
            .entry(answer["board"].as_str().unwrap())
            .or_default()
            .push(answer);
    }
    let mut failed = boards.is_empty();
    for (name, answers) in boards {
        let Some(path) = find(folder, name) else {
            println!("{name}: NOT FOUND");
            failed = true;
            continue;
        };
        let board = match Board::read(&read(&path)) {
            Ok(board) => board,
            Err(error) => {
                println!("{name}: NOT READ, {error}");
                failed = true;
                continue;
            }
        };
        let (copies, nets, wrong) = compare(&board, &answers);
        println!("{name}: {copies} copies, {nets} nets, {} differences", wrong.len());
        wrong.iter().for_each(|w| println!("    {w}"));
        failed |= !wrong.is_empty();
    }
    assert!(!failed, "not the same as KiCad, see above");
}

#[test]
fn own_boards() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    check(&tests.join("boards"), &tests.join("boards.json"), |folder, name| {
        Some(folder.join(name))
    });
}

/// KiCad's demo boards have licences of their own and stay where KiCad put them.
/// KICAD_DEMOS is their folder, KICAD_ANSWERS a file from `kicad_answers.py`.
#[test]
#[ignore = "needs KiCad's demo boards: set KICAD_DEMOS and KICAD_ANSWERS"]
fn demo_boards() {
    fn find(folder: &Path, name: &str) -> Option<PathBuf> {
        let entries: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
        let here = entries.iter().find(|p| p.file_name().unwrap() == name).cloned();
        here.or_else(|| entries.iter().filter(|p| p.is_dir()).find_map(|p| find(p, name)))
    }
    let folder = std::env::var("KICAD_DEMOS").expect("KICAD_DEMOS is not set");
    let answers = std::env::var("KICAD_ANSWERS").expect("KICAD_ANSWERS is not set");
    check(Path::new(&folder), Path::new(&answers), find);
}
