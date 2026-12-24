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
    // one wholly inside the other's outline, whichever comes first
    let (outer, inner) = ([-40.0, -40.0, 40.0, 40.0], [1.0, 1.0, 3.0, 3.0]);
    assert_eq!(
        check(vec![block("outer", outer), block("inner", inner)]),
        [overlap("outer", "inner", [2.0, 2.0])]
    );
    assert_eq!(
        check(vec![block("inner", inner), block("outer", outer)]),
        [overlap("inner", "outer", [2.0, 2.0])]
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
        check(vec![angle, block("notch", [12.0, 8.0, 30.0, 30.0])]),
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
    let across = wedge("across", [[20.0, -2.0], [20.0, 20.0], [-2.0, 20.0]]);
    assert_eq!(
        check(vec![below, across]),
        [overlap("below", "across", [20.0, 20.0])]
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
