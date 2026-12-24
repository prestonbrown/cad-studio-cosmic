//! Where on the bed a plate's prime tower goes.

use super::area::{Area, inside, points};
use super::presets::Target;
use super::tower::{self, setting};
use crate::parsing::Part;
use crate::parsing::slicer::Plate;

/// The room the preferred corners are laid out for, brim included, and its
/// distance from the side and front or back edges of what every nozzle
/// reaches, in mm.
const CORNER_ROOM: [f64; 2] = [66.0, 46.0];
const CORNER_INSET: [f64; 2] = [25.0, 12.0];
/// The room wanted between the tower and the edge of the bed, in mm.
const MARGIN: f64 = 5.0;
/// What the slicer itself keeps between a tower's brim and the bed's edge.
const SLICER_MARGIN: f64 = 1.0;
/// The room wanted between the tower's brim and a part, in mm.
const PART_GAP: f64 = 1.0;
/// How far apart the spots of the search over the whole bed are, in mm.
const GRID: f64 = 5.0;

/// A rectangle by its front left and back right corners.
type Rect = ([f64; 2], [f64; 2]);

fn overlap((low, high): Rect, (from, to): Rect) -> bool {
    [0, 1]
        .into_iter()
        .all(|axis| high[axis].min(to[axis]) > low[axis].max(from[axis]))
}

fn moved((low, high): Rect, spot: [f64; 2], grown: f64) -> Rect {
    (
        [0, 1].map(|axis| spot[axis] + low[axis] - grown),
        [0, 1].map(|axis| spot[axis] + high[axis] + grown),
    )
}

/// Where the slicer is to put the tower of `plate`: its `wipe_tower_x` and
/// `wipe_tower_y`.
///
/// The four corners of what every nozzle reaches are tried first (front left,
/// back left, front right, back right), then spots stepped from each towards
/// the middle, then the whole bed, and the first is taken where the tower and
/// its brim stand on the bed, off its excluded area and clear of the parts.
/// Where no spot with room to spare is left, one with none will do, and where
/// the parts leave no spot at all, the same is tried for the smaller size the
/// slicer estimates, and then the tower goes in a corner, over them.
pub(super) fn tower_spot(plate: &Plate, target: &Target) -> [f64; 2] {
    let tower = tower::footprint(plate, target);
    let around = tower.brim + tower.overhang;
    let (spot, clear) = search(plate, target, tower.size, around);
    if clear {
        return spot;
    }
    match search(plate, target, tower.estimate, around) {
        (smaller, true) => smaller,
        _ => spot,
    }
}

/// The spot for a tower of `size`, and whether it is clear of the parts.
fn search(plate: &Plate, target: &Target, size: [f64; 2], brim: f64) -> ([f64; 2], bool) {
    let turn = setting(target, "wipe_tower_rotation_angle", 0.0).to_radians();
    let (sin, cos) = turn.sin_cos();
    // whole for the quarter turns the presets use
    let (sin, cos) = (round(sin), round(cos));
    // what a rectangle in the tower's own frame covers, turned with it
    let turned = |low: [f64; 2], high: [f64; 2]| -> Rect {
        [low, [high[0], low[1]], high, [low[0], high[1]]]
            .map(|[x, y]| [x * cos - y * sin, x * sin + y * cos])
            .iter()
            .fold(([f64::MAX; 2], [f64::MIN; 2]), |(low, high), point| {
                (
                    [0, 1].map(|axis| low[axis].min(point[axis])),
                    [0, 1].map(|axis| high[axis].max(point[axis])),
                )
            })
    };
    // what is printed, and the room the corners are laid out for
    // one color prints no tower: the spot is then for one the user may add,
    // and the usual room stands for it
    let printed = if size == [0.0; 2] {
        turned([0.0; 2], CORNER_ROOM)
    } else {
        turned([-brim; 2], size.map(|side| side + brim))
    };
    let room = [0, 1].map(|axis| CORNER_ROOM[axis].max(size[axis] + brim));
    let (near, far) = turned([0.0; 2], room);
    let corner_margin = MARGIN.max(brim);
    let roomy = turned([-corner_margin; 2], room.map(|side| side + corner_margin));

    let [low, high] = target.reach;
    // the slicer moves a tower whose unturned body it finds off the bed
    let limits = [0, 1].map(|axis| {
        let first = target.origin[axis] + brim + SLICER_MARGIN;
        let last = target.origin[axis] + target.bed[axis] - size[axis] - brim - SLICER_MARGIN;
        [first, last]
    });
    let kept =
        |spot: [f64; 2]| [0, 1].map(|axis| spot[axis].min(limits[axis][1]).max(limits[axis][0]));
    let [left, front] = [0, 1].map(|axis| low[axis] + CORNER_INSET[axis] - near[axis]);
    let [right, back] = [0, 1].map(|axis| high[axis] - CORNER_INSET[axis] - far[axis]);
    // parts are centered on the bed
    let middle = [0, 1].map(|axis| target.origin[axis] + target.bed[axis] / 2.0);
    let parts: Vec<Rect> = plate
        .parts
        .iter()
        .filter_map(Part::aabb)
        .map(|part| {
            (
                [0, 1].map(|axis| f64::from(part.min[axis]) + middle[axis]),
                [0, 1].map(|axis| f64::from(part.max[axis]) + middle[axis]),
            )
        })
        .collect();
    let clear = |room: Rect| parts.iter().all(|&part| !overlap(room, part));

    let outline = points(target, "printable_area");
    let excluded = Area::new(&points(target, "bed_exclude_area"));
    // whether `around` is on the bed and the printed tower off the excluded area
    let stands = |spot: [f64; 2], around: Rect| {
        let (from, to) = moved(around, spot, 0.0);
        let corners = [from, [to[0], from[1]], to, [from[0], to[1]]];
        let (low, high) = moved(printed, spot, 0.0);
        corners.iter().all(|&point| inside(&outline, point)) && !excluded.overlaps(low, high)
    };
    // the same for the printed tower with `spare` around it, within reach too
    let fits = |spot: [f64; 2], spare: f64| {
        let (from, to) = moved(printed, spot, 0.0);
        (0..2).all(|axis| from[axis] >= low[axis] && to[axis] <= high[axis])
            && stands(
                spot,
                (printed.0.map(|v| v - spare), printed.1.map(|v| v + spare)),
            )
    };
    let open = |spot: &[f64; 2]| fits(*spot, MARGIN) && clear(moved(printed, *spot, PART_GAP));

    let corners = [[left, front], [left, back], [right, front], [right, back]];
    let inward = (0..=20).flat_map(|step| {
        corners.map(|corner| {
            kept([0, 1].map(|axis| {
                let centered = middle[axis] - (near[axis] + far[axis]) / 2.0;
                corner[axis] + (centered - corner[axis]) * f64::from(step) / 20.0
            }))
        })
    });
    let preferred = inward.clone().find(|&spot| {
        stands(spot, roomy)
            && clear(moved((near, far), spot, 0.0))
            && clear(moved(printed, spot, 0.0))
    });
    if let Some(spot) = preferred.or_else(|| inward.clone().find(open)) {
        return (spot, true);
    }

    // the whole bed, the spots nearest a corner first
    let mut lines = limits.map(|[first, last]| {
        let steps = ((last - first) / GRID).max(0.0) as usize;
        let mut line: Vec<f64> = (0..=steps).map(|at| first + at as f64 * GRID).collect();
        line.push(last.max(first));
        line
    });
    let grid = |lines: &[Vec<f64>; 2]| -> Vec<[f64; 2]> {
        let mut spots: Vec<[f64; 2]> = lines[0]
            .iter()
            .flat_map(|&x| lines[1].iter().map(move |&y| [x, y]))
            .collect();
        let from_corner = |spot: &[f64; 2]| {
            corners
                .iter()
                .map(|corner| (spot[0] - corner[0]).hypot(spot[1] - corner[1]))
                .fold(f64::MAX, f64::min)
        };
        spots.sort_by(|a, b| from_corner(a).total_cmp(&from_corner(b)));
        spots
    };
    if let Some(spot) = grid(&lines).into_iter().find(open) {
        return (spot, true);
    }

    // with no room to spare: the spots that stand against a part, the excluded
    // area or the limit of the reach too
    let areas = excluded.bounds();
    for (axis, line) in lines.iter_mut().enumerate() {
        let ends = parts
            .iter()
            .flat_map(|(from, to)| [from[axis], to[axis]])
            .chain(areas[axis].iter().copied())
            .chain([low[axis], high[axis]]);
        for end in ends {
            line.extend([end - printed.0[axis], end - printed.1[axis]]);
        }
        let [first, last] = limits[axis];
        line.retain(|&at| at >= first - 1e-6 && at <= last.max(first) + 1e-6);
        line.sort_by(f64::total_cmp);
        line.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    }
    let spots = grid(&lines);
    let tight = spots
        .iter()
        .copied()
        .find(|&spot| fits(spot, 0.0) && clear(moved(printed, spot, -1e-6)));
    if let Some(spot) = tight {
        return (spot, true);
    }
    // the plate has no room for the tower: the slicer will say so
    let over = inward
        .clone()
        .find(|&spot| stands(spot, roomy))
        .or_else(|| spots.iter().copied().find(|&spot| fits(spot, 0.0)))
        .unwrap_or_else(|| kept([left, front]));
    (over, false)
}

fn round(value: f64) -> f64 {
    if (value - value.round()).abs() < 1e-9 {
        value.round()
    } else {
        value
    }
}

#[cfg(test)]
mod stock {
    //! Every printer OrcaSlicer ships, without slicing. This checks the search
    //! for a spot and no more: how large a tower is comes from
    //! `tower::footprint`, which `tests/slicing_write.rs` holds against depths
    //! measured in G-code.
    //!
    //! `ORCA_PROFILES=.../resources/profiles cargo test --release -p engine
    //! --lib -- --ignored --nocapture place::stock`.

    use std::path::PathBuf;

    use super::super::presets::{PresetLibrary, VendorDir};
    use super::*;
    use crate::parsing::TriangleColor;
    use crate::printers::Slicer;

    fn library() -> PresetLibrary {
        let dir = PathBuf::from(std::env::var_os("ORCA_PROFILES").expect("ORCA_PROFILES"));
        PresetLibrary::load(
            Slicer::OrcaSlicer,
            &[VendorDir {
                dir: &dir,
                only: None,
            }],
            None,
        )
    }

    /// A box 20 mm tall over the rectangle, in mm from the bed's middle.
    fn block(low: [f64; 2], high: [f64; 2], color: u8) -> Part {
        let [[a, b], [c, d]] = [low, high].map(|p| p.map(|v| v as f32));
        let color: TriangleColor = Some([color, 0, 0]);
        Part {
            name: "p".into(),
            positions: vec![[a, b, 0.0], [c, b, 0.0], [c, d, 20.0]],
            triangle_colors: vec![color],
        }
    }

    /// A part of `size` at the front left, in the middle, or 60% of the bed
    /// each way; then small ones of the other colors on top of it.
    fn plates(target: &Target, colors: u8) -> [(&'static str, Plate); 3] {
        let half = target.bed.map(|side| side / 2.0);
        let part = [0, 1].map(|axis| 90f64.min(target.bed[axis] * 0.4));
        let front_left = [0, 1].map(|axis| -half[axis] + 10.0);
        let large = target.bed.map(|side| side * 0.3);
        [
            (
                "front left",
                (front_left, [0, 1].map(|a| front_left[a] + part[a])),
            ),
            ("middle", (part.map(|s| -s / 2.0), part.map(|s| s / 2.0))),
            ("60%", (large.map(|s| -s), large)),
        ]
        .map(|(name, (low, high))| {
            let parts = (0..colors).map(|color| block(low, high, color)).collect();
            (
                name,
                Plate {
                    name: String::new(),
                    parts,
                },
            )
        })
    }

    /// Whether any spot on a 1 mm grid, or else the written one alone, holds
    /// the printed tower on the usable bed and off the parts.
    struct Bed<'a> {
        target: &'a Target,
        outline: Vec<[f64; 2]>,
        /// Excluded square millimeters, counted from the front left.
        excluded: Vec<Vec<u32>>,
        /// Body and brim in the frame of the bed, and what Orca leaves where
        /// it is.
        low: [f64; 2],
        high: [f64; 2],
        limits: [[f64; 2]; 2],
        parts: Vec<Rect>,
    }

    impl<'a> Bed<'a> {
        fn new(plate: &Plate, target: &'a Target) -> Self {
            let tower = tower::footprint(plate, target);
            let brim = tower.brim + tower.overhang;
            let turn = setting(target, "wipe_tower_rotation_angle", 0.0).to_radians();
            let (sin, cos) = turn.sin_cos();
            let corners: Vec<[f64; 2]> = [-brim, tower.size[0] + brim]
                .iter()
                .flat_map(|&x| [-brim, tower.size[1] + brim].map(|y| [x, y]))
                .map(|[x, y]| [x * cos - y * sin, x * sin + y * cos])
                .collect();
            let end = |pick: fn(f64, f64) -> f64, axis: usize| {
                corners.iter().map(|c| c[axis]).reduce(pick).unwrap()
            };
            let cells = target.bed.map(|side| side.ceil() as usize);
            let area = Area::new(&points(target, "bed_exclude_area"));
            let mut excluded = vec![vec![0u32; cells[1] + 1]; cells[0] + 1];
            for x in 0..cells[0] {
                for y in 0..cells[1] {
                    let at = [
                        target.origin[0] + x as f64 + 0.5,
                        target.origin[1] + y as f64 + 0.5,
                    ];
                    let hit = area.overlaps(at.map(|v| v - 0.01), at.map(|v| v + 0.01));
                    excluded[x + 1][y + 1] =
                        u32::from(hit) + excluded[x][y + 1] + excluded[x + 1][y] - excluded[x][y];
                }
            }
            let middle = [0, 1].map(|axis| target.origin[axis] + target.bed[axis] / 2.0);
            Bed {
                target,
                outline: points(target, "printable_area"),
                excluded,
                low: [0, 1].map(|axis| end(f64::min, axis)),
                high: [0, 1].map(|axis| end(f64::max, axis)),
                limits: [0, 1].map(|axis| {
                    let from = target.origin[axis] + brim + 1.0;
                    let to = target.origin[axis] + target.bed[axis] - tower.size[axis] - brim - 1.0;
                    [from, to.max(from)]
                }),
                parts: plate
                    .parts
                    .iter()
                    .filter_map(Part::aabb)
                    .map(|part| {
                        (
                            [0, 1].map(|a| f64::from(part.min[a]) + middle[a]),
                            [0, 1].map(|a| f64::from(part.max[a]) + middle[a]),
                        )
                    })
                    .collect(),
            }
        }

        /// What is wrong with the tower at `spot`.
        fn fault(&self, spot: [f64; 2]) -> Option<&'static str> {
            let from = [0, 1].map(|axis| spot[axis] + self.low[axis]);
            let to = [0, 1].map(|axis| spot[axis] + self.high[axis]);
            let [reach_from, reach_to] = self.target.reach;
            let inset = 1e-3;
            if (0..2).any(|a| from[a] < reach_from[a] - inset || to[a] > reach_to[a] + inset)
                || [from, [to[0], from[1]], to, [from[0], to[1]]]
                    .iter()
                    .any(|&corner| !inside(&self.outline, corner))
            {
                return Some("off the bed");
            }
            let cell = |axis: usize, v: f64| {
                (v - self.target.origin[axis])
                    .round()
                    .clamp(0.0, self.target.bed[axis].ceil()) as usize
            };
            let [x0, x1] = [cell(0, from[0]), cell(0, to[0])];
            let [y0, y1] = [cell(1, from[1]), cell(1, to[1])];
            let sum = &self.excluded;
            if sum[x1][y1] + sum[x0][y0] > sum[x0][y1] + sum[x1][y0] {
                return Some("on the excluded area");
            }
            let printed = (from.map(|v| v + inset), to.map(|v| v - inset));
            if self.parts.iter().any(|&part| overlap(printed, part)) {
                return Some("on a part");
            }
            None
        }

        fn has_room(&self) -> bool {
            let [xs, ys] = self
                .limits
                .map(|[from, to]| (0..=(to - from) as usize).map(move |at| from + at as f64));
            xs.flat_map(|x| ys.clone().map(move |y| [x, y]))
                .any(|spot| self.fault(spot).is_none())
        }
    }

    #[test]
    #[ignore = "needs OrcaSlicer's profiles"]
    fn no_tower_is_put_wrong_where_there_is_room() {
        let library = library();
        let (mut printers, mut cases, mut full, mut failed) = (0, 0, 0, Vec::new());
        let mut towerless = 0;
        for name in library.printers() {
            let Ok(target) = library.target(name) else {
                continue;
            };
            printers += 1;
            towerless += u32::from(target.printer.strings("use_relative_e_distances") == ["0"]);
            for colors in [2, 4, 8] {
                for (part, plate) in plates(&target, colors) {
                    let bed = Bed::new(&plate, &target);
                    cases += 1;
                    match bed.fault(tower_spot(&plate, &target)) {
                        None => {}
                        Some(fault) if bed.has_room() => {
                            failed.push(format!("{name}: {colors} colors, {part}: {fault}"))
                        }
                        Some(_) => full += 1,
                    }
                }
            }
        }
        println!(
            "{printers} printers ({towerless} extrude absolutely), {cases} plates, \
             {full} with no room, {} wrong",
            failed.len()
        );
        assert!(printers > 1000, "the profiles are not all there");
        assert!(failed.is_empty(), "{:#?}", &failed[..failed.len().min(40)]);
    }

    /// The slowest case: 200 parts that leave no spot anywhere.
    #[test]
    #[ignore = "a timing, for a release build"]
    fn two_hundred_parts_are_placed_around_quickly() {
        let library = library();
        for name in ["Voron 2.4 350 0.4 nozzle", "Qidi X-Max 4 0.4 nozzle"] {
            let target = library.target(name).expect("a target");
            let [w, d] = target.bed;
            for (case, pitch) in [("spread", 1.0), ("full", 1.6)] {
                let parts = (0..200)
                    .map(|at| {
                        let (x, y) = ((at % 20) as f64, (at / 20) as f64);
                        let step = [w / 20.0, d / 10.0];
                        let low = [x * step[0] - w / 2.0, y * step[1] - d / 2.0];
                        let size = step.map(|s| s * pitch / 2.0);
                        block(low, [low[0] + size[0], low[1] + size[1]], at as u8 % 4)
                    })
                    .collect();
                let plate = Plate {
                    name: String::new(),
                    parts,
                };
                let started = std::time::Instant::now();
                let spot = tower_spot(&plate, &target);
                println!("{name}, {case}: {:?} at {spot:?}", started.elapsed());
            }
        }
    }
}
