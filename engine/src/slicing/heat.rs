//! Filaments that print too hot or too cold for one another.

use std::collections::BTreeSet;

use super::presets::{Preset, Target};
use super::write::plate_colors;
use crate::parsing::slicer::Plate;
use crate::printers::Slicer;

/// The types of the first two filaments on one plate that OrcaSlicer refuses
/// to print together: it wants each one's nozzle temperature inside the range
/// of the other. Bambu Studio has no such rule.
pub fn clash(plates: &[Plate], target: &Target) -> Option<[String; 2]> {
    if target.slicer != Slicer::OrcaSlicer {
        return None;
    }
    plates.iter().find_map(|plate| {
        let colors: BTreeSet<_> = plate_colors(plate);
        let filaments: Vec<_> = (colors.iter())
            .filter_map(|color| Heat::of(target.filament_of(color)))
            .collect();
        filaments.iter().enumerate().find_map(|(index, one)| {
            let other = filaments[index + 1..].iter().find(|o| !one.suits(o))?;
            Some([one.kind.clone(), other.kind.clone()])
        })
    })
}

struct Heat {
    kind: String,
    prints_at: f64,
    range: [f64; 2],
}

impl Heat {
    /// `None` when the preset leaves out any of the temperatures.
    fn of(filament: &Preset) -> Option<Heat> {
        let first = |key| filament.strings(key).first().copied();
        let degrees = |key| first(key)?.trim().parse().ok().filter(|t: &f64| *t > 0.0);
        Some(Heat {
            kind: first("filament_type")?.to_owned(),
            prints_at: degrees("nozzle_temperature")?,
            range: [
                degrees("nozzle_temperature_range_low")?,
                degrees("nozzle_temperature_range_high")?,
            ],
        })
    }

    fn suits(&self, other: &Heat) -> bool {
        let within = |one: &Heat, [low, high]: [f64; 2]| (low..=high).contains(&one.prints_at);
        within(self, other.range) && within(other, self.range)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::parsing::Part;

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn preset(settings: serde_json::Value) -> Preset {
        Preset {
            name: String::new(),
            settings: settings.as_object().unwrap().clone(),
            filament_id: None,
            inherits: None,
            overrides: Vec::new(),
        }
    }

    fn filament(kind: &str, prints_at: &str, low: &str, high: &str) -> Preset {
        preset(json!({
            "filament_type": [kind],
            "nozzle_temperature": [prints_at, "1"],
            "nozzle_temperature_range_low": [low],
            "nozzle_temperature_range_high": [high],
        }))
    }

    /// Red prints in PETG, blue in `blue`.
    fn target(slicer: Slicer, blue: Preset) -> Target {
        Target {
            slicer,
            printer: preset(json!({})),
            process: preset(json!({})),
            filament: filament("PETG", "250", "220", "270"),
            filaments: BTreeMap::from([(BLUE, blue)]),
            missing: Vec::new(),
            bed: [200.0; 2],
            origin: [0.0; 2],
            reach: [[0.0; 2], [200.0; 2]],
            bed_type: String::new(),
        }
    }

    fn plate(colors: &[[u8; 3]]) -> Plate {
        let parts = (colors.iter())
            .map(|color| Part {
                name: String::new(),
                positions: vec![[0.0; 3], [9.0, 0.0, 0.0], [0.0, 9.0, 0.0]],
                triangle_colors: vec![Some(*color)],
            })
            .collect();
        Plate {
            name: String::new(),
            parts,
        }
    }

    #[test]
    fn filaments_clash_when_one_prints_outside_the_others_range() {
        let orca = |blue| target(Slicer::OrcaSlicer, blue);
        let both = [plate(&[RED]), plate(&[RED, BLUE])];
        // PETG's 250 is too hot for TPU, though TPU's 220 suits PETG
        let tpu = || filament("TPU", "220", "215", "240");
        let clashing = clash(&both, &orca(tpu())).map(|mut kinds| {
            kinds.sort();
            kinds
        });
        assert_eq!(clashing, Some(["PETG".to_string(), "TPU".to_string()]));

        let apart = [plate(&[RED]), plate(&[BLUE])];
        assert_eq!(clash(&apart, &orca(tpu())), None);
        let hotter = filament("TPU", "220", "215", "250");
        assert_eq!(clash(&both, &orca(hotter)), None);
        let too_cold = filament("TPU", "219", "215", "250");
        assert!(clash(&both, &orca(too_cold)).is_some());
        let unknown = filament("TPU", "220", "0", "240");
        assert_eq!(clash(&both, &orca(unknown)), None);
        assert_eq!(clash(&both, &target(Slicer::BambuStudio, tpu())), None);
    }
}
