//! Copper outlines and whether two of them touch.

use std::f64::consts::TAU;

/// Whole nanometres, y points down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub x: i64,
    pub y: i64,
}

impl Point {
    pub fn plus(self, other: Point) -> Point {
        Point {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    fn minus(self, other: Point) -> Point {
        Point {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }

    /// Turns around the origin as KiCad does: counterclockwise on the screen.
    pub fn turned(self, degrees: f64) -> Point {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (x, y) = (self.x as f64, self.y as f64);
        Point {
            x: (x * cos + y * sin).round() as i64,
            y: (y * cos - x * sin).round() as i64,
        }
    }

    pub fn distance(self, other: Point) -> f64 {
        ((self.x - other.x) as f64).hypot((self.y - other.y) as f64)
    }
}

// The reader keeps points within `LARGEST` of the origin, so no product below leaves an i128.

fn dot(a: Point, b: Point) -> i128 {
    a.x as i128 * b.x as i128 + a.y as i128 * b.y as i128
}

fn cross(a: Point, b: Point) -> i128 {
    a.x as i128 * b.y as i128 - a.y as i128 * b.x as i128
}

/// Arcs become chains of lines that leave the true arc by at most this much, in nm.
/// A board house etches to some 10000 nm, KiCad itself allows 5000 nm.
const ARC_ERROR: f64 = 100.0;

/// Points on a circle, from one angle on over `sweep`, both in radians.
pub fn circle_points(center: (f64, f64), radius: f64, from: f64, sweep: f64) -> Vec<Point> {
    let step = 2.0 * (1.0 - ARC_ERROR / radius.max(2.0 * ARC_ERROR)).acos();
    let count = (sweep.abs() / step).ceil().max(1.0) as usize;
    let at = |i: usize| {
        let (sin, cos) = (from + sweep * i as f64 / count as f64).sin_cos();
        Point {
            x: (center.0 + radius * cos).round() as i64,
            y: (center.1 + radius * sin).round() as i64,
        }
    };
    (0..=count).map(at).collect()
}

/// An arc through three points: middle, radius, first angle and sweep. Nothing if they lie on a line.
pub fn arc(start: Point, mid: Point, end: Point) -> Option<((f64, f64), f64, f64, f64)> {
    let (a, b) = (mid.minus(start), end.minus(start));
    let double_area = 2.0 * cross(a, b) as f64;
    if double_area == 0.0 {
        return None;
    }
    let (a2, b2) = (dot(a, a) as f64, dot(b, b) as f64);
    let x = (b.y as f64 * a2 - a.y as f64 * b2) / double_area;
    let y = (a.x as f64 * b2 - b.x as f64 * a2) / double_area;
    let from = (-y).atan2(-x);
    let to = (b.y as f64 - y).atan2(b.x as f64 - x);
    // The sign of the area says which way round the middle point lies.
    let sweep = if double_area > 0.0 {
        (to - from).rem_euclid(TAU)
    } else {
        -(from - to).rem_euclid(TAU)
    };
    Some(((start.x as f64 + x, start.y as f64 + y), x.hypot(y), from, sweep))
}

pub fn arc_points(start: Point, mid: Point, end: Point) -> Vec<Point> {
    match arc(start, mid, end) {
        Some((center, radius, from, sweep)) => {
            let mut points = circle_points(center, radius, from, sweep);
            // The ends are known exactly, and neighbours meet there.
            points[0] = start;
            *points.last_mut().unwrap() = end;
            points
        }
        None => vec![start, mid, end],
    }
}

/// Everything within `radius` of a line through `points`, or of the area inside them if `filled`.
/// One point is a disc, two are a track.
pub struct Shape {
    points: Vec<Point>,
    radius: i64,
    filled: bool,
    min: Point,
    max: Point,
    /// Edges by height: strip i holds every edge that enters it. Large fills have 100000 edges.
    strips: Vec<Vec<u32>>,
}

/// So many edges in one strip are as quickly looked through as sorted.
const EDGES_PER_STRIP: usize = 16;

impl Shape {
    pub fn new(points: Vec<Point>, radius: i64, filled: bool) -> Shape {
        let of = |get: fn(&Point) -> i64| {
            let values = points.iter().map(get);
            (
                values.clone().min().expect("a shape has points") - radius,
                values.max().unwrap() + radius,
            )
        };
        let ((x1, x2), (y1, y2)) = (of(|p| p.x), of(|p| p.y));
        let mut shape = Shape {
            points,
            radius,
            filled,
            min: Point { x: x1, y: y1 },
            max: Point { x: x2, y: y2 },
            strips: Vec::new(),
        };
        let count = shape.edge_count();
        let mut strips = vec![Vec::new(); count.div_ceil(EDGES_PER_STRIP)];
        for i in 0..count {
            let (a, b) = shape.edge(i);
            for strip in shape.strips_between(strips.len(), a.y.min(b.y), a.y.max(b.y)) {
                strips[strip].push(i as u32);
            }
        }
        shape.strips = strips;
        shape
    }

    /// Its points, the distance from them that still belongs to it, and whether the inside does.
    pub fn outline(&self) -> (&[Point], i64, bool) {
        (&self.points, self.radius, self.filled)
    }

    pub fn min(&self) -> Point {
        self.min
    }

    pub fn max(&self) -> Point {
        self.max
    }

    fn edge_count(&self) -> usize {
        if self.filled {
            self.points.len()
        } else {
            (self.points.len() - 1).max(1)
        }
    }

    fn edge(&self, i: usize) -> (Point, Point) {
        (self.points[i], self.points[(i + 1) % self.points.len()])
    }

    fn strips_between(&self, count: usize, low: i64, high: i64) -> std::ops::RangeInclusive<usize> {
        let height = (self.max.y - self.min.y) / count as i64 + 1;
        let strip = |y: i64| ((y - self.min.y).max(0) / height).min(count as i64 - 1) as usize;
        strip(low)..=strip(high)
    }

    fn edges_between(&self, low: i64, high: i64) -> impl Iterator<Item = (Point, Point)> + '_ {
        let strips = self.strips_between(self.strips.len(), low, high);
        self.strips[strips].iter().flatten().map(|&i| self.edge(i as usize))
    }

    /// Whether the outline goes around this point. A fill with holes is one outline with slits, which cancel out.
    fn goes_around(&self, p: Point) -> bool {
        self.edges_between(p.y, p.y)
            .filter(|&(a, b)| (a.y > p.y) != (b.y > p.y) && (cross(b.minus(a), p.minus(a)) > 0) == (b.y > a.y))
            .count()
            % 2
            == 1
    }

    /// Whether the two share copper, and about where. Shapes that meet in no more than
    /// a point or a line of no width are apart, for tracks and pads as KiCad sees it.
    pub fn touch(&self, other: &Shape) -> Option<Point> {
        let (low, high) = (self.min.y.max(other.min.y), self.max.y.min(other.max.y));
        let (left, right) = (self.min.x.max(other.min.x), self.max.x.min(other.max.x));
        if low > high || left > right {
            return None;
        }
        let reach = self.radius + other.radius;
        // An edge can matter if its own strip of width `radius` enters the common box.
        let near = |shape: &'_ Shape, (a, b): (Point, Point)| {
            let r = shape.radius;
            a.x.min(b.x) - r <= right && a.x.max(b.x) + r >= left && a.y.min(b.y) - r <= high && a.y.max(b.y) + r >= low
        };
        for e in self
            .edges_between(low - self.radius, high + self.radius)
            .filter(|&e| near(self, e))
        {
            let (e_low, e_high) = (e.0.y.min(e.1.y) - reach, e.0.y.max(e.1.y) + reach);
            for f in other.edges_between(e_low, e_high).filter(|&f| near(other, f)) {
                if let Some(at) = lines_meet(e, f, reach) {
                    return Some(at);
                }
            }
        }
        if self.filled && self.goes_around(other.points[0]) {
            return Some(other.points[0]);
        }
        (other.filled && other.goes_around(self.points[0])).then(|| self.points[0])
    }
}

/// Where two lines come closer than `reach`, or cross.
fn lines_meet((a, b): (Point, Point), (c, d): (Point, Point), reach: i64) -> Option<Point> {
    let (ab, cd) = (b.minus(a), d.minus(c));
    let sides = |line: Point, from: Point, p: Point, q: Point| {
        cross(line, p.minus(from)).signum() * cross(line, q.minus(from)).signum()
    };
    if sides(ab, a, c, d) < 0 && sides(cd, c, a, b) < 0 {
        let share = cross(c.minus(a), cd) as f64 / cross(ab, cd) as f64;
        return Some(a.plus(Point {
            x: (ab.x as f64 * share).round() as i64,
            y: (ab.y as f64 * share).round() as i64,
        }));
    }
    let near = |p, line| is_near(p, line, reach);
    [(a, (c, d)), (b, (c, d)), (c, (a, b)), (d, (a, b))]
        .into_iter()
        .find(|&(p, line)| near(p, line))
        .map(|(p, _)| p)
}

/// Whether the point is on the line or closer to it than `reach`.
fn is_near(p: Point, (a, b): (Point, Point), reach: i64) -> bool {
    let (ab, ap) = (b.minus(a), p.minus(a));
    let (along, length2, reach2) = (dot(ap, ab), dot(ab, ab), reach as i128 * reach as i128);
    let less = |distance2: i128, limit: i128| distance2 == 0 || distance2 < limit;
    if along <= 0 {
        less(dot(ap, ap), reach2)
    } else if along >= length2 {
        less(dot(p.minus(b), p.minus(b)), reach2)
    } else {
        let off = cross(ab, ap);
        less(off * off, reach2 * length2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i64, y: i64) -> Point {
        Point { x, y }
    }

    fn line(a: Point, b: Point, radius: i64) -> Shape {
        Shape::new(vec![a, b], radius, false)
    }

    #[test]
    fn one_nanometre_decides() {
        let slanted = line(p(1_100_000, -200_000), p(-100_000, 1_400_000), 100_000);
        // The line is 4x + 3y = 3800000, so the origin is 3800000 / 5 = 760000 away from it.
        let disc = |radius| Shape::new(vec![p(0, 0)], radius, false);
        assert!(slanted.touch(&disc(660_000)).is_none(), "meets in a point only");
        assert!(slanted.touch(&disc(660_001)).is_some());
        assert!(slanted.touch(&disc(659_999)).is_none());
    }

    #[test]
    fn far_corners_of_the_board_do_not_overflow() {
        let edge = 1_000_000_000;
        let diagonal = line(p(-edge, -edge), p(edge, edge), 1);
        assert!(diagonal.touch(&line(p(-edge, edge), p(edge, -edge), 1)) == Some(p(0, 0)));
        assert!(diagonal
            .touch(&line(p(-edge, 3 - edge), p(edge - 3, edge), 1))
            .is_none());
        assert!(
            diagonal
                .touch(&line(p(-edge, 2 - edge), p(edge - 2, edge), 1))
                .is_some(),
            "1.41 nm apart, 2 nm wide"
        );
    }

    #[test]
    fn a_hole_is_not_inside() {
        let ring = [
            (0, 0),
            (90, 0),
            (90, 90),
            (0, 90),
            (0, 45),
            (30, 45),
            (30, 60),
            (60, 60),
            (60, 30),
            (30, 30),
            (30, 45),
            (0, 45),
        ];
        let ring = Shape::new(ring.map(|(x, y)| p(x, y)).to_vec(), 0, true);
        let disc = |x, y| Shape::new(vec![p(x, y)], 5, false);
        assert!(ring.touch(&disc(45, 45)).is_none());
        assert!(ring.touch(&disc(45, 34)).is_some(), "over the rim of the hole");
        assert!(ring.touch(&disc(75, 45)).is_some());
        assert!(disc(75, 75).touch(&ring).is_some());
        assert!(ring.touch(&disc(120, 45)).is_none());
    }

    #[test]
    fn strips_change_nothing() {
        // A comb with 400 teeth has several strips; every tooth is hit in its middle and missed in the gap.
        let mut points = vec![p(-1000, 40_000), p(-1000, 0)];
        for i in 0..400 {
            points.extend([p(0, i * 100), p(5000, i * 100 + 25), p(0, i * 100 + 50)]);
        }
        let comb = Shape::new(points, 0, true);
        for i in 0..400i64 {
            let dot = |y| Shape::new(vec![p(2000, i * 100 + y)], 2, false);
            assert!(
                comb.touch(&dot(25)).is_some() && comb.touch(&dot(75)).is_none(),
                "tooth {i}"
            );
        }
    }

    #[test]
    fn arcs_keep_to_the_circle() {
        // A quarter and three quarters of a circle of 10 mm between the same ends.
        let (r, d) = (10_000_000, 7_071_068);
        for (mid, sweep) in [(p(d, d), 90.0), (p(-d, -d), -270.0)] {
            let (_, radius, _, turn) = arc(p(r, 0), mid, p(0, r)).unwrap();
            assert!(
                (radius - r as f64).abs() < 1.0 && (turn.to_degrees() - sweep).abs() < 1e-4,
                "{radius} {}",
                turn.to_degrees()
            );
            let points = arc_points(p(r, 0), mid, p(0, r));
            for pair in points.windows(2) {
                let middle = p((pair[0].x + pair[1].x) / 2, (pair[0].y + pair[1].y) / 2);
                assert!(middle.distance(p(0, 0)) > r as f64 - ARC_ERROR - 2.0);
            }
        }
        assert_eq!(arc_points(p(0, 0), p(5, 5), p(10, 10)), [p(0, 0), p(5, 5), p(10, 10)]);
    }
}
