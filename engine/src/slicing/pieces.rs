//! Which parts of a plate are one print. A plate holds a solid for every
//! color, so an inlay or a raised letter is a part of its own, and has to
//! stay where it is relative to what it is printed in or on.
//!
//! Two parts belong together when their footprints share ground, their
//! heights touch or overlap, and either one's outline box lies inside the
//! other's or one of them does not stand on the bed. Belonging carries over:
//! letters on a backing plate are one print with each other.
//!
//! What this cannot tell from a print of several colors: a part drawn by
//! mistake inside another's outline box (a copy on top of its original, a
//! block in the crook of an L), and one resting on or sunk into another it
//! should stand beside. What it cannot join: an inlay that fills a hole
//! right through its surround, whose footprints only touch. Both then stand
//! on the bed, where the slicer keeps them in place.

use super::check::{TOLERANCE, shared_ground};
use crate::parsing::{Box3, Part};

/// For each part, the index of the first part of the print it belongs to.
pub(super) fn pieces(parts: &[Part]) -> Vec<usize> {
    let boxes: Vec<Option<Box3>> = parts.iter().map(Part::aabb).collect();
    let mut piece: Vec<usize> = (0..parts.len()).collect();
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            let (Some(a), Some(b)) = (&boxes[i], &boxes[j]) else {
                continue;
            };
            let (kept, merged) = (piece[i].min(piece[j]), piece[i].max(piece[j]));
            if kept != merged && one_print(&parts[i], a, &parts[j], b) {
                for of in &mut piece {
                    if *of == merged {
                        *of = kept;
                    }
                }
            }
        }
    }
    piece
}

fn one_print(a: &Part, a_box: &Box3, b: &Part, b_box: &Box3) -> bool {
    let touching =
        a_box.min[2] <= b_box.max[2] + TOLERANCE && b_box.min[2] <= a_box.max[2] + TOLERANCE;
    let inside = |inner: &Box3, outer: &Box3| {
        [0, 1].into_iter().all(|axis| {
            inner.min[axis] >= outer.min[axis] - TOLERANCE
                && inner.max[axis] <= outer.max[axis] + TOLERANCE
        })
    };
    let off_bed = |part: &Box3| part.min[2].abs() > TOLERANCE;
    touching
        && (inside(a_box, b_box) || inside(b_box, a_box) || off_bed(a_box) || off_bed(b_box))
        && shared_ground(a, a_box, b, b_box).is_some()
}
