//! What keeps a plate from printing as drawn: a part off the bed, a part not
//! standing on it, two parts in the same place.
//!
//! Parts that make up one print ([`pieces`](super::pieces)) may share ground,
//! and stand on the bed together.
//!
//! Overlap is judged on the parts' footprints: their triangles seen from
//! above, for the pairs of parts whose bounding boxes overlap. Triangles
//! that share less than [`OVERLAP`] of depth only touch. A closed mesh's top
//! and bottom faces cover its whole footprint, so one part standing inside
//! another's outline is found and one standing in its hole or notch is not
//! reported. What is missed: a mesh with no faces but upright walls, and
//! overlaps thinner than [`OVERLAP`]. Heights are not compared, so a part
//! standing under another's overhang counts as overlapping.

use std::collections::HashMap;

use super::pieces::{pieces, same_box};
use crate::parsing::slicer::Plate;
use crate::parsing::{Box3, Part};

/// How far a part may stand from where it belongs, in mm.
pub const TOLERANCE: f32 = 0.05;
/// The depth two footprints have to share to overlap, in mm.
const OVERLAP: f32 = 0.01;
/// Cells along each side of the grid that pairs up nearby triangles.
const CELLS: usize = 64;

/// Plates and parts are counted from 0, in the order given.
#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    /// How far, in mm, the part reaches past the bed's edge in x and in y.
    OutsideBed {
        plate: usize,
        part: String,
        beyond: [f32; 2],
    },
    /// The height of the part's lowest point: above 0 it floats, below it
    /// sinks into the bed.
    OffBed {
        plate: usize,
        part: String,
        bottom: f32,
    },
    /// `size` is the width and depth the two bounding boxes share.
    Overlap {
        plate: usize,
        parts: [String; 2],
        size: [f32; 2],
    },
}

impl Problem {
    /// The plate the problem is on.
    pub fn plate(&self) -> usize {
        match self {
            Problem::OutsideBed { plate, .. }
            | Problem::OffBed { plate, .. }
            | Problem::Overlap { plate, .. } => *plate,
        }
    }
}

/// The problems of `plates` on a bed `bed` wide and deep, centered on
/// x = 0, y = 0. With no bed, nothing is off its edges.
pub fn check_plates(plates: &[Plate], bed: Option<[f64; 2]>) -> Vec<Problem> {
    let half = bed.map_or([f32::INFINITY; 2], |bed| {
        bed.map(|side| (side / 2.0) as f32)
    });
    let mut problems = Vec::new();
    for (at, plate) in plates.iter().enumerate() {
        let boxed: Vec<(usize, &Part, Box3)> = pieces(&plate.parts)
            .into_iter()
            .zip(&plate.parts)
            .filter_map(|(piece, part)| Some((piece, part, part.aabb()?)))
            .collect();
        // the part each piece stands on: its lowest, the first of equals
        let mut lowest: HashMap<usize, (usize, f32)> = HashMap::new();
        for (i, (piece, _, bounds)) in boxed.iter().enumerate() {
            let low = lowest.entry(*piece).or_insert((i, bounds.min[2]));
            if bounds.min[2] < low.1 {
                *low = (i, bounds.min[2]);
            }
        }
        for (i, (piece, part, bounds)) in boxed.iter().enumerate() {
            let beyond = [0, 1].map(|axis| {
                (bounds.max[axis] - half[axis])
                    .max(-half[axis] - bounds.min[axis])
                    .max(0.0)
            });
            if beyond.iter().any(|&past| past > TOLERANCE) {
                problems.push(Problem::OutsideBed {
                    plate: at,
                    part: part.name.clone(),
                    beyond,
                });
            }
            if lowest[piece].0 == i && bounds.min[2].abs() > TOLERANCE {
                problems.push(Problem::OffBed {
                    plate: at,
                    part: part.name.clone(),
                    bottom: bounds.min[2],
                });
            }
        }
        for (i, (piece, first, a)) in boxed.iter().enumerate() {
            for (other, second, b) in &boxed[i + 1..] {
                // copies can be of one print through a third part
                if (piece != other || same_box(a, b))
                    && let Some(size) = shared_ground(first, a, second, b)
                {
                    problems.push(Problem::Overlap {
                        plate: at,
                        parts: [first.name.clone(), second.name.clone()],
                        size,
                    });
                }
            }
        }
    }
    problems
}

/// The width and depth the boxes of two parts share, when their footprints
/// share ground there too.
pub(super) fn shared_ground(a: &Part, a_box: &Box3, b: &Part, b_box: &Box3) -> Option<[f32; 2]> {
    let low = [0, 1].map(|axis| a_box.min[axis].max(b_box.min[axis]));
    let high = [0, 1].map(|axis| a_box.max[axis].min(b_box.max[axis]));
    let size = [0, 1].map(|axis| high[axis] - low[axis]);
    (size.iter().all(|&side| side > OVERLAP) && footprints_overlap(a, b, low, high)).then_some(size)
}

type Triangle = [[f32; 2]; 3];

/// The part's triangles seen from above that reach into the window, those
/// seen edge-on left out.
fn footprint(part: &Part, low: [f32; 2], high: [f32; 2]) -> impl Iterator<Item = Triangle> {
    part.positions.chunks_exact(3).filter_map(move |corners| {
        let t: Triangle = [0, 1, 2].map(|i| [corners[i][0], corners[i][1]]);
        let inside = [0, 1].into_iter().all(|axis| {
            t.iter().any(|p| p[axis] > low[axis]) && t.iter().any(|p| p[axis] < high[axis])
        });
        let area =
            (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[1][1] - t[0][1]) * (t[2][0] - t[0][0]);
        (inside && area.abs() > 1e-6).then_some(t)
    })
}

/// Whether the two parts share ground inside the window their boxes share.
fn footprints_overlap(a: &Part, b: &Part, low: [f32; 2], high: [f32; 2]) -> bool {
    let cell = |axis: usize, v: f32| {
        let along = (v - low[axis]) / (high[axis] - low[axis]) * CELLS as f32;
        (along.max(0.0) as usize).min(CELLS - 1)
    };
    let cells = |t: &Triangle| {
        let span = |axis: usize| {
            let values = t.map(|p| p[axis]);
            let first = values[0].min(values[1]).min(values[2]);
            let last = values[0].max(values[1]).max(values[2]);
            cell(axis, first)..=cell(axis, last)
        };
        let columns = span(0);
        span(1).flat_map(move |row| columns.clone().map(move |column| row * CELLS + column))
    };
    let first: Vec<Triangle> = footprint(a, low, high).collect();
    let mut grid: Vec<Vec<usize>> = vec![Vec::new(); CELLS * CELLS];
    for (i, t) in first.iter().enumerate() {
        for at in cells(t) {
            grid[at].push(i);
        }
    }
    footprint(b, low, high)
        .any(|t| cells(&t).any(|at| grid[at].iter().any(|&i| triangles_overlap(&first[i], &t))))
}

/// Separating axes: two triangles share ground unless some edge's normal
/// keeps them apart.
fn triangles_overlap(a: &Triangle, b: &Triangle) -> bool {
    [a, b].into_iter().all(|t| {
        (0..3).all(|i| {
            let (from, to) = (t[i], t[(i + 1) % 3]);
            let normal = [from[1] - to[1], to[0] - from[0]];
            let length = normal[0].hypot(normal[1]);
            let range = |t: &Triangle| {
                let along = t.map(|p| (p[0] * normal[0] + p[1] * normal[1]) / length);
                (
                    along[0].min(along[1]).min(along[2]),
                    along[0].max(along[1]).max(along[2]),
                )
            };
            let ((a_low, a_high), (b_low, b_high)) = (range(a), range(b));
            // an edge of no length has no normal and separates nothing
            length == 0.0 || a_high.min(b_high) - a_low.max(b_low) > OVERLAP
        })
    })
}
