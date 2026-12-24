//! The outlines a printer's presets draw on its bed.

use super::presets::Target;

/// Lengths below this are nothing, in mm.
const HAIR: f64 = 1e-6;

/// The points of one of the printer's outlines, in order.
pub(super) fn points(target: &Target, key: &str) -> Vec<[f64; 2]> {
    target
        .printer
        .strings(key)
        .iter()
        .flat_map(|item| item.split(','))
        .filter_map(|corner| {
            // some presets pad a corner with spaces
            let (x, y) = corner.trim().split_once('x')?;
            Some([x.parse().ok()?, y.parse().ok()?])
        })
        .collect()
}

/// Whether a point is in the polygon or on its edge. Every point is, where
/// there is no polygon to speak of.
pub(super) fn inside(polygon: &[[f64; 2]], [x, y]: [f64; 2]) -> bool {
    if polygon.len() < 3 {
        return true;
    }
    let mut within = false;
    for [from, to] in edges(polygon) {
        let along = (to[0] - from[0]) * (y - from[1]) - (to[1] - from[1]) * (x - from[0]);
        let between = |axis: usize, v: f64| {
            v >= from[axis].min(to[axis]) - HAIR && v <= from[axis].max(to[axis]) + HAIR
        };
        if along.abs() < HAIR && between(0, x) && between(1, y) {
            return true;
        }
        if (from[1] > y) != (to[1] > y)
            && x < from[0] + (y - from[1]) / (to[1] - from[1]) * (to[0] - from[0])
        {
            within = !within;
        }
    }
    within
}

fn edges(polygon: &[[f64; 2]]) -> impl Iterator<Item = [[f64; 2]; 2]> {
    (0..polygon.len()).map(|at| [polygon[at], polygon[(at + 1) % polygon.len()]])
}

/// A strip of an area between two heights, its sides straight.
struct Strip {
    y: [f64; 2],
    /// x of the left and of the right side, at the lower and the upper height.
    left: [f64; 2],
    right: [f64; 2],
}

/// An area of the bed the slicer keeps the tower off, such as
/// `bed_exclude_area`. OrcaSlicer reads all its points as one polygon and
/// fills whatever that winds around: presets list several small spots as one
/// outline, joined by edges run there and back, or a frame with a hole in it.
#[derive(Default)]
pub(super) struct Area(Vec<Strip>);

impl Area {
    pub fn new(polygon: &[[f64; 2]]) -> Self {
        if polygon.len() < 3 {
            return Self::default();
        }
        let sides: Vec<_> = edges(polygon).collect();
        // between two of these heights no side ends or crosses another
        let mut heights: Vec<f64> = polygon.iter().map(|point| point[1]).collect();
        for (at, &[a, b]) in sides.iter().enumerate() {
            for &[c, d] in &sides[at + 1..] {
                let (r, s) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
                let cross = r[0] * s[1] - r[1] * s[0];
                if cross.abs() < HAIR {
                    continue;
                }
                let along = |t: [f64; 2]| ((c[0] - a[0]) * t[1] - (c[1] - a[1]) * t[0]) / cross;
                let (t, u) = (along(s), along(r));
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                    heights.push(a[1] + t * r[1]);
                }
            }
        }
        heights.sort_by(f64::total_cmp);
        heights.dedup_by(|a, b| (*a - *b).abs() < HAIR);

        let mut strips = Vec::new();
        for y in heights.windows(2) {
            let y = [y[0], y[1]];
            let middle = (y[0] + y[1]) / 2.0;
            let x = |[from, to]: [[f64; 2]; 2], at: f64| {
                from[0] + (at - from[1]) / (to[1] - from[1]) * (to[0] - from[0])
            };
            let mut crossed: Vec<_> = sides
                .iter()
                .filter(|[from, to]| (from[1] > middle) != (to[1] > middle))
                .collect();
            crossed.sort_by(|a, b| x(**a, middle).total_cmp(&x(**b, middle)));
            let mut winding = 0;
            let mut left = None;
            for &side in crossed {
                let before = winding;
                winding += if side[1][1] > side[0][1] { 1 } else { -1 };
                if before == 0 {
                    left = Some(side);
                } else if winding == 0
                    && let Some(left) = left.take()
                    && x(side, middle) - x(left, middle) > HAIR
                {
                    strips.push(Strip {
                        y,
                        left: y.map(|at| x(left, at)),
                        right: y.map(|at| x(side, at)),
                    });
                }
            }
        }
        Self(strips)
    }

    /// Whether the rectangle and the area have more than an edge in common.
    pub fn overlaps(&self, low: [f64; 2], high: [f64; 2]) -> bool {
        self.0.iter().any(|strip| {
            let [bottom, top] = strip.y;
            let span = [bottom.max(low[1]), top.min(high[1])];
            if span[1] - span[0] <= HAIR {
                return false;
            }
            // the part of the span where a value going from `ends[0]` to
            // `ends[1]` over the strip is above zero
            let above = |[from, to]: [f64; 2], [a, b]: [f64; 2]| {
                let value = |y: f64| from + (y - bottom) / (top - bottom) * (to - from);
                let (first, last) = (value(a), value(b));
                let zero = || a + (b - a) * first / (first - last);
                match (first > HAIR, last > HAIR) {
                    (true, true) => [a, b],
                    (true, false) => [a, zero()],
                    (false, true) => [zero(), b],
                    (false, false) => [a, a],
                }
            };
            let span = above(strip.left.map(|x| high[0] - x), span);
            let span = above(strip.right.map(|x| x - low[0]), span);
            span[1] - span[0] > HAIR
        })
    }

    /// The heights and widths where the area begins or ends, one list per
    /// axis: a rectangle that just avoids it may stand against one of these.
    pub fn bounds(&self) -> [Vec<f64>; 2] {
        [
            self.0
                .iter()
                .flat_map(|strip| strip.left.into_iter().chain(strip.right))
                .collect(),
            self.0.iter().flat_map(|strip| strip.y).collect(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(area: &Area, [x, y]: [f64; 2]) -> bool {
        area.overlaps([x - 0.1, y - 0.1], [x + 0.1, y + 0.1])
    }

    #[test]
    fn spots_joined_by_edges_run_both_ways_are_only_the_spots() {
        // two 10 mm squares, at the front left and the back right
        let area = Area::new(&[
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [0.0, 10.0],
            [0.0, 0.0],
            [90.0, 90.0],
            [100.0, 90.0],
            [100.0, 100.0],
            [90.0, 100.0],
            [90.0, 90.0],
        ]);
        assert!(covers(&area, [5.0, 5.0]));
        assert!(covers(&area, [95.0, 95.0]));
        for free in [[50.0, 50.0], [50.0, 5.0], [5.0, 95.0], [95.0, 5.0]] {
            assert!(!covers(&area, free), "{free:?}");
        }
        // touching is not overlapping
        assert!(!area.overlaps([10.0, 0.0], [20.0, 10.0]));
    }

    #[test]
    fn a_frame_wound_both_ways_leaves_its_hole() {
        let area = Area::new(&[
            [0.0, 0.0],
            [100.0, 0.0],
            [100.0, 100.0],
            [0.0, 100.0],
            [0.0, 0.0],
            [10.0, 10.0],
            [10.0, 90.0],
            [90.0, 90.0],
            [90.0, 10.0],
            [10.0, 10.0],
        ]);
        assert!(covers(&area, [5.0, 50.0]));
        assert!(covers(&area, [50.0, 95.0]));
        assert!(!covers(&area, [50.0, 50.0]));
        assert!(!area.overlaps([10.0, 10.0], [90.0, 90.0]));
    }

    #[test]
    fn a_slanted_side_is_followed() {
        let area = Area::new(&[[0.0, 0.0], [100.0, 0.0], [0.0, 100.0]]);
        assert!(area.overlaps([45.0, 45.0], [55.0, 55.0]));
        assert!(!area.overlaps([50.0, 50.0], [60.0, 60.0]));
        assert!(!area.overlaps([51.0, 49.0], [60.0, 60.0]));
    }
}
