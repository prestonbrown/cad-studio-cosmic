//! The plate checks: each problem, and the arrangements that are none.

use engine::parsing::Part;
use engine::parsing::slicer::Plate;
use engine::slicing::check::{Problem, check_plates};

const BED: [f64; 2] = [200.0, 100.0];

/// The top and bottom faces and the walls of the upright prism over a
/// counterclockwise triangle.
fn prism(corners: [[f32; 2]; 3], z: [f32; 2]) -> Vec<[f32; 3]> {
    let low = corners.map(|[x, y]| [x, y, z[0]]);
    let high = corners.map(|[x, y]| [x, y, z[1]]);
    let mut out = vec![high[0], high[1], high[2], low[0], low[2], low[1]];
    for i in 0..3 {
        let j = (i + 1) % 3;
        out.extend([low[i], low[j], high[j], low[i], high[j], high[i]]);
    }
    out
}

/// Boxes from their footprint rectangles `[x0, y0, x1, y1]`, in one part.
fn blocks(name: &str, rects: &[[f32; 4]]) -> Part {
    let positions: Vec<[f32; 3]> = rects
        .iter()
        .flat_map(|&[x0, y0, x1, y1]| {
            let mut out = prism([[x0, y0], [x1, y0], [x1, y1]], [0.0, 5.0]);
            out.extend(prism([[x0, y0], [x1, y1], [x0, y1]], [0.0, 5.0]));
            out
        })
        .collect();
    let triangle_colors = vec![None; positions.len() / 3];
    Part {
        name: name.into(),
        positions,
        triangle_colors,
    }
}

fn block(name: &str, rect: [f32; 4]) -> Part {
    blocks(name, &[rect])
}

fn lifted(mut part: Part, by: f32) -> Part {
    part.positions.iter_mut().for_each(|p| p[2] += by);
    part
}

fn check(parts: Vec<Part>) -> Vec<Problem> {
    check_plates(
        &[Plate {
            name: String::new(),
            parts,
        }],
        Some(BED),
    )
}

#[test]
fn parts_that_fit_have_no_problems() {
    // filling the bed to its edges, side by side and 5 mm apart
    assert_eq!(
        check(vec![
            block("left", [-100.0, -50.0, 0.0, 50.0]),
            block("right", [5.0, -50.0, 100.0, 50.0]),
        ]),
        []
    );
    // touching, and within the tolerance of the plate
    assert_eq!(
        check(vec![
            block("a", [0.0, 0.0, 10.0, 10.0]),
            lifted(block("b", [10.0, 0.0, 20.0, 10.0]), 0.04),
        ]),
        []
    );
}

#[test]
fn a_part_past_the_edge_says_how_far() {
    let problems = check(vec![
        block("east", [90.0, 0.0, 103.0, 10.0]),
        block("southwest", [-102.0, -57.0, -90.0, -40.0]),
    ]);
    assert_eq!(
        problems,
        [
            Problem::OutsideBed {
                plate: 0,
                part: "east".into(),
                beyond: [3.0, 0.0]
            },
            Problem::OutsideBed {
                plate: 0,
                part: "southwest".into(),
                beyond: [2.0, 7.0]
            },
        ]
    );
}

#[test]
fn a_part_that_floats_or_sinks_is_reported_on_its_plate() {
    let fine = Plate {
        name: "one".into(),
        parts: vec![block("ok", [0.0, 0.0, 10.0, 10.0])],
    };
    let off = Plate {
        name: "two".into(),
        parts: vec![
            lifted(block("floats", [0.0, 0.0, 10.0, 10.0]), 0.5),
            lifted(block("sinks", [20.0, 0.0, 30.0, 10.0]), -2.0),
        ],
    };
    assert_eq!(
        check_plates(&[fine, off], Some(BED)),
        [
            Problem::OffBed {
                plate: 1,
                part: "floats".into(),
                bottom: 0.5
            },
            Problem::OffBed {
                plate: 1,
                part: "sinks".into(),
                bottom: -2.0
            },
        ]
    );
}

fn overlap(first: &str, second: &str, size: [f32; 2]) -> Problem {
    Problem::Overlap {
        plate: 0,
        parts: [first.into(), second.into()],
        size,
    }
}

#[test]
fn parts_sharing_ground_overlap() {
    assert_eq!(
        check(vec![
            block("a", [0.0, 0.0, 10.0, 10.0]),
            block("b", [8.0, 4.0, 20.0, 20.0]),
        ]),
        [overlap("a", "b", [2.0, 6.0])]
    );
}

#[test]
fn boxes_may_overlap_where_footprints_do_not() {
    // an L and a block in its notch, then a ring and a block in its hole
    let angle = blocks("L", &[[0.0, 0.0, 30.0, 10.0], [0.0, 10.0, 10.0, 30.0]]);
    assert_eq!(
        check(vec![
            angle.clone(),
            block("notch", [12.0, 12.0, 30.0, 30.0])
        ]),
        []
    );
    let ring = blocks(
        "ring",
        &[
            [-30.0, -30.0, 30.0, -20.0],
            [-30.0, 20.0, 30.0, 30.0],
            [-30.0, -20.0, -20.0, 20.0],
            [20.0, -20.0, 30.0, 20.0],
        ],
    );
    assert_eq!(
        check(vec![ring, block("hole", [-15.0, -15.0, 15.0, 15.0])]),
        []
    );
    // the same L with the block reaching into its arm
    assert_eq!(
        check(vec![angle, block("notch", [12.0, 8.0, 32.0, 30.0])]),
        [overlap("L", "notch", [18.0, 22.0])]
    );
}

#[test]
fn slanted_edges_keep_triangles_apart() {
    let wedge = |name: &str, corners: [[f32; 2]; 3]| Part {
        name: name.into(),
        positions: prism(corners, [0.0, 1.0]),
        triangle_colors: vec![None; 8],
    };
    let below = wedge("below", [[0.0, 0.0], [20.0, 0.0], [0.0, 20.0]]);
    let above = wedge("above", [[20.0, 2.0], [20.0, 20.0], [2.0, 20.0]]);
    assert_eq!(check(vec![below.clone(), above]), []);
    let across = wedge("across", [[15.0, 2.0], [22.0, 22.0], [2.0, 15.0]]);
    assert_eq!(
        check(vec![below, across]),
        [overlap("below", "across", [18.0, 18.0])]
    );
}

#[test]
fn without_a_bed_only_the_edges_go_unchecked() {
    let plate = Plate {
        name: String::new(),
        parts: vec![
            lifted(block("far", [900.0, 0.0, 910.0, 10.0]), 1.0),
            block("a", [0.0, 0.0, 10.0, 10.0]),
            block("b", [5.0, 0.0, 15.0, 10.0]),
        ],
    };
    assert_eq!(
        check_plates(&[plate], None),
        [
            Problem::OffBed {
                plate: 0,
                part: "far".into(),
                bottom: 1.0
            },
            Problem::Overlap {
                plate: 0,
                parts: ["a".into(), "b".into()],
                size: [5.0, 10.0]
            },
        ]
    );
}

/// A box over `rect` from height `z[0]` to `z[1]`.
fn slab(name: &str, rect: [f32; 4], z: [f32; 2]) -> Part {
    let mut part = block(name, rect);
    for p in &mut part.positions {
        p[2] = if p[2] == 0.0 { z[0] } else { z[1] };
    }
    part
}

const BASE: [f32; 4] = [-50.0, -20.0, 50.0, 20.0];

#[test]
fn inlays_are_one_print_with_what_surrounds_them() {
    // whichever comes first
    let lid = || slab("lid", BASE, [0.0, 17.0]);
    let logo = || slab("logo", [-10.0, -10.0, 10.0, 10.0], [0.0, 0.6]);
    assert_eq!(check(vec![lid(), logo()]), []);
    assert_eq!(check(vec![logo(), lid()]), []);
    // flush with the edge of the outline, within the tolerance
    let edge = slab("edge", [-50.04, -10.0, -30.0, 10.0], [0.0, 0.6]);
    assert_eq!(check(vec![lid(), edge]), []);
}

#[test]
fn colors_stacked_on_a_base_are_one_print() {
    assert_eq!(
        check(vec![
            slab("plate", BASE, [0.0, 1.6]),
            slab("letter", [-40.0, -10.0, -30.0, 10.0], [1.6, 3.0]),
            // reaching past the base, and resting on the letter alone
            slab("flag", [-35.0, -10.0, 70.0, 10.0], [3.0, 4.0]),
        ]),
        []
    );
    // a top wider than its base, in either order
    let base = || slab("base", [0.0, 0.0, 10.0, 10.0], [0.0, 2.0]);
    let top = || slab("top", [-5.0, -5.0, 15.0, 15.0], [2.0, 3.0]);
    assert_eq!(check(vec![base(), top()]), []);
    assert_eq!(check(vec![top(), base()]), []);
}

#[test]
fn a_print_off_the_bed_is_reported_once_by_its_lowest_part() {
    let problems = check(vec![
        slab("top", BASE, [2.5, 3.0]),
        slab("bottom", [-40.0, -10.0, 40.0, 10.0], [0.5, 2.5]),
    ]);
    assert_eq!(
        problems,
        [Problem::OffBed {
            plate: 0,
            part: "bottom".into(),
            bottom: 0.5
        }]
    );
}

#[test]
fn a_gap_in_height_leaves_a_part_floating() {
    // within the outline of what is below, and across its edge
    for rect in [[0.0, 0.0, 10.0, 10.0], [40.0, 0.0, 60.0, 10.0]] {
        assert_eq!(
            check(vec![
                slab("below", BASE, [0.0, 1.6]),
                slab("above", rect, [1.7, 3.0]),
            ])
            .into_iter()
            .filter(|problem| matches!(problem, Problem::OffBed { .. }))
            .collect::<Vec<_>>(),
            [Problem::OffBed {
                plate: 0,
                part: "above".into(),
                bottom: 1.7
            }],
            "{rect:?}"
        );
    }
}

#[test]
fn parts_apart_on_the_plate_are_prints_of_their_own() {
    // each off the bed is reported, so neither has joined the other
    let problems = check(vec![
        slab("left", [0.0, 0.0, 10.0, 10.0], [1.0, 2.0]),
        slab("right", [15.0, 0.0, 25.0, 10.0], [2.0, 3.0]),
    ]);
    assert_eq!(problems.len(), 2, "{problems:?}");
}

/// A part hanging in the hole of a ring shares no ground with it, so does not
/// stand on the bed through it.
#[test]
fn an_outline_box_alone_does_not_hold_a_part_up() {
    let ring = blocks(
        "ring",
        &[
            [-30.0, -30.0, 30.0, -20.0],
            [-30.0, 20.0, 30.0, 30.0],
            [-30.0, -20.0, -20.0, 20.0],
            [20.0, -20.0, 30.0, 20.0],
        ],
    );
    let hanging = slab("hanging", [-10.0, -10.0, 10.0, 10.0], [1.0, 3.0]);
    assert_eq!(
        check(vec![ring, hanging]),
        [Problem::OffBed {
            plate: 0,
            part: "hanging".into(),
            bottom: 1.0
        }]
    );
}

#[test]
fn a_part_drawn_twice_is_an_overlap() {
    let at = [0.0, 0.0, 10.0, 10.0];
    let copy = |name: &str, z: [f32; 2]| slab(name, at, z);
    assert_eq!(
        check(vec![copy("a", [0.0, 2.0]), copy("b", [0.04, 2.0])]),
        [overlap("a", "b", [10.0, 10.0])]
    );
    // both on one base, which makes all three one print
    assert_eq!(
        check(vec![
            slab("base", BASE, [0.0, 1.0]),
            copy("a", [1.0, 2.0]),
            copy("b", [1.0, 2.0]),
        ]),
        [overlap("a", "b", [10.0, 10.0])]
    );
    // one color stacked on another of the same outline is not a copy
    assert_eq!(
        check(vec![copy("a", [0.0, 1.0]), copy("b", [1.0, 2.0])]),
        []
    );
}

/// The shared ground lies far from where the larger triangles begin.
#[test]
fn overlaps_are_found_anywhere_in_the_shared_window() {
    let a = blocks("a", &[[0.0, 0.0, 2.0, 2.0], [50.0, 50.0, 100.0, 100.0]]);
    let b = blocks(
        "b",
        &[
            [60.0, 60.0, 70.0, 70.0],
            [0.0, 98.0, 2.0, 100.0],
            [120.0, 60.0, 122.0, 62.0],
        ],
    );
    assert!(check(vec![a, b]).contains(&overlap("a", "b", [100.0, 40.0])));
}

/// Only the slanted edge keeps the wedge off the square's corner.
#[test]
fn either_triangles_edge_can_keep_two_apart() {
    let square = block("square", [0.0, 0.0, 10.0, 10.0]);
    let corner = Part {
        name: "corner".into(),
        positions: prism([[15.0, 7.0], [15.0, 15.0], [7.0, 15.0]], [0.0, 1.0]),
        triangle_colors: vec![None; 8],
    };
    assert_eq!(check(vec![square.clone(), corner.clone()]), []);
    assert_eq!(check(vec![corner, square]), []);
}
