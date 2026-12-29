//! Capacitance of the copper of a net to everything around it, for sensors that feel a finger.

use copper::{Area, Board, LAYER_COUNT, Point, Shape};

/// Relative permittivity of FR4, KiCad's own default for a new stackup.
const FR4: f64 = 4.5;
/// The usual board of two layers, in mm.
const THICKNESS: f64 = 1.53;
/// Without copper on another layer the return path is far away, in mm. Own choice.
const FAR: f64 = 10.0;
/// Vacuum, in farad per mm.
const VACUUM: f64 = 8.854e-15;
/// Speed of light in mm per second.
const LIGHT: f64 = 2.998e11;

/// Farad per mm of a track of this width at this height over a plane: E. Hammerstad, "Equations for
/// microstrip circuit design", 5th European Microwave Conference, 1975.
fn microstrip(width: f64, height: f64) -> f64 {
    let shape = width / height;
    let mut seen = (FR4 + 1.0) / 2.0 + (FR4 - 1.0) / 2.0 / (1.0 + 12.0 / shape).sqrt();
    if shape < 1.0 {
        seen += (FR4 - 1.0) / 2.0 * 0.04 * (1.0 - shape).powi(2);
    }
    let ohms = if shape <= 1.0 {
        60.0 / seen.sqrt() * (8.0 / shape + shape / 4.0).ln()
    } else {
        120.0 * std::f64::consts::PI / (seen.sqrt() * (shape + 1.393 + 0.667 * (shape + 1.444).ln()))
    };
    seen.sqrt() / (LIGHT * ohms)
}

/// Whether a filled zone on another layer lies under or over this place.
fn height(board: &Board, at: Point, layers: u32) -> f64 {
    let spot = Shape::new(vec![at], 1, false);
    let outer = 1 | 1 << (LAYER_COUNT - 1);
    let faces = |area: &Area| area.layers & !layers & outer != 0 && area.shape.touch(&spot).is_some();
    match board.fills.iter().any(|fill| faces(&fill.copper)) {
        true => THICKNESS,
        false => FAR,
    }
}

pub fn track(board: &Board, track: &copper::Track) -> f64 {
    let middle = Point {
        x: (track.start.x + track.end.x) / 2,
        y: (track.start.y + track.end.y) / 2,
    };
    let height = height(board, middle, track.copper.layers);
    microstrip(track.width as f64 * 1e-6, height) * track.length() * 1e-6
}

/// Two plates, with the field around their edge.
pub fn pad(board: &Board, pad: &copper::Pad) -> f64 {
    let side = pad.copper.iter().map(|area| square_mm(&area.shape).sqrt());
    let side = side.fold(0.0, f64::max);
    let layers = pad.copper.iter().fold(0, |all, area| all | area.layers);
    let height = height(board, pad.position, layers);
    VACUUM * FR4 * (side + 1.5 * height.min(1.5)).powi(2) / height
}

/// Area of a shape: that of its points, and a border as wide as its radius.
fn square_mm(shape: &Shape) -> f64 {
    let (points, radius, filled) = shape.outline();
    let points: Vec<_> = points
        .iter()
        .map(|point| (point.x as f64 * 1e-6, point.y as f64 * 1e-6))
        .collect();
    let radius = radius as f64 * 1e-6;
    let ends = points.iter().zip(points.iter().cycle().skip(1));
    let (mut twice, mut around) = (0.0, 0.0);
    for (a, b) in ends {
        twice += a.0 * b.1 - b.0 * a.1;
        around += (a.0 - b.0).hypot(a.1 - b.1);
    }
    let inside = if filled { twice.abs() / 2.0 } else { 0.0 };
    inside + around * radius + std::f64::consts::PI * radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_50_ohm_has_its_known_capacitance() {
        // 3 mm over 1.6 mm of FR4: 50 ohm and about 1.2 pF per cm.
        assert!((microstrip(3.0, 1.6) * 1e13 - 1.2).abs() < 0.15);
    }

    #[test]
    fn areas_follow_from_points_and_radius() {
        let corner = |x: i64, y: i64| Point {
            x: x * 1_000_000,
            y: y * 1_000_000,
        };
        let square = Shape::new(vec![corner(0, 0), corner(2, 0), corner(2, 2), corner(0, 2)], 0, true);
        assert!((square_mm(&square) - 4.0).abs() < 1e-9);
        let disc = Shape::new(vec![corner(5, 5)], 1_000_000, false);
        assert!((square_mm(&disc) - std::f64::consts::PI).abs() < 1e-9);
        // A track of 3 mm with round ends of 1 mm radius.
        let track = Shape::new(vec![corner(0, 0), corner(3, 0)], 1_000_000, false);
        assert!((square_mm(&track) - 6.0 - std::f64::consts::PI).abs() < 1e-9);
    }
}
