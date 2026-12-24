//! What plates ask of a printer, and whether one offers it.

use super::check::TOLERANCE;
use super::write::color_need;
use crate::parsing::slicer::Plate;
use crate::printers::Printer;

/// The most any of some plates needs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Needs {
    /// The bed, width and depth in mm, that holds every part where it lies.
    pub bed: [f32; 2],
    pub height: f32,
    /// Filaments loaded at once.
    pub filaments: usize,
}

impl Needs {
    pub fn of(plates: &[Plate]) -> Needs {
        let mut needs = Needs {
            filaments: color_need(plates).plates.into_iter().max().unwrap_or(0),
            ..Needs::default()
        };
        for bounds in (plates.iter().flat_map(|plate| &plate.parts)).filter_map(|part| part.aabb())
        {
            for axis in [0, 1] {
                // the bed's center is at 0
                let reach = bounds.max[axis].max(-bounds.min[axis]);
                needs.bed[axis] = needs.bed[axis].max(2.0 * reach);
            }
            needs.height = needs.height.max(bounds.max[2]);
        }
        needs
    }

    /// Whether `printer`, loading `slots` filaments, prints all of them. What
    /// is not known of the printer, its height or `slots`, is taken to do.
    pub fn met_by(&self, printer: &Printer, slots: Option<u8>) -> bool {
        let wide = [0, 1]
            .iter()
            .all(|&axis| self.bed[axis] <= printer.bed[axis] as f32 + 2.0 * TOLERANCE);
        let tall = (printer.height).is_none_or(|height| self.height <= height as f32 + TOLERANCE);
        wide && tall && slots.is_none_or(|slots| self.filaments <= usize::from(slots))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsing::Part;
    use crate::printers::PrinterSource;

    /// A triangle spanning x and y from `low` to `high`, up to `top`.
    fn part(low: [f32; 2], high: [f32; 2], top: f32) -> Part {
        Part {
            name: String::new(),
            positions: vec![
                [low[0], low[1], 0.0],
                [high[0], low[1], 0.0],
                [high[0], high[1], top],
            ],
            triangle_colors: vec![None],
        }
    }

    fn plate(parts: Vec<Part>) -> Plate {
        Plate {
            name: String::new(),
            parts,
        }
    }

    #[test]
    fn the_largest_need_of_any_plate_counts_and_a_part_off_center_needs_more_bed() {
        let needs = Needs::of(&[
            plate(vec![part([-10.0, -20.0], [90.0, 20.0], 5.0)]),
            plate(vec![part([-10.0, -60.0], [10.0, 20.0], 30.0)]),
        ]);
        assert_eq!(needs.bed, [180.0, 120.0]);
        assert_eq!((needs.height, needs.filaments), (30.0, 1));

        let printer = |bed, height| Printer {
            source: PrinterSource::Manual,
            name: "Mine".into(),
            bed,
            height,
            nozzles: vec![0.4],
            filaments: Vec::new(),
        };
        assert!(needs.met_by(&printer([180.0, 120.0], Some(30.0)), Some(1)));
        assert!(needs.met_by(&printer([180.0, 120.0], None), Some(1)));
        assert!(!needs.met_by(&printer([179.0, 120.0], None), Some(1)));
        assert!(!needs.met_by(&printer([180.0, 119.0], None), Some(1)));
        assert!(!needs.met_by(&printer([180.0, 120.0], Some(29.0)), Some(1)));
        assert!(!needs.met_by(&printer([180.0, 120.0], None), Some(0)));
        assert!(needs.met_by(&printer([180.0, 120.0], None), None));
    }
}
