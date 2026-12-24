//! Which filament type each color of a project prints in: what the user set
//! for the project, else what the design agent wrote in the manifest, else
//! the default of the settings, else the printer's own.

use std::collections::BTreeMap;
use std::path::Path;

use crate::printers::Printer;
use crate::project::folder;
use crate::project::manifest::Manifest;
use crate::project::store::{ProjectMetadata, ProjectStoreError, update_metadata};
use crate::settings::Settings;

/// The usual filament types, the most printed first.
const COMMON: [&str; 8] = ["PLA", "PETG", "TPU", "ABS", "ASA", "PC", "PA", "PVA"];

/// The key of a project's own choice for every color without one.
pub const EVERY_COLOR: &str = "";

/// The filament types to offer for `printer`: the usual ones among those its
/// presets name, then the others. The usual ones where they name none.
/// `chosen` is always among them.
pub fn offered(printer: Option<&Printer>, chosen: Option<&String>) -> Vec<String> {
    let named = printer.map_or(&[][..], |printer| &printer.filaments);
    let mut types: Vec<String> = COMMON.map(String::from).to_vec();
    if !named.is_empty() {
        types.retain(|kind| named.contains(kind));
        types.extend(
            (named.iter())
                .filter(|kind| !COMMON.contains(&kind.as_str()))
                .cloned(),
        );
    }
    types.extend(chosen.filter(|kind| !types.contains(kind)).cloned());
    types
}

/// The filament types of a project's colors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Materials {
    /// The type of every color `colors` does not name; `None` leaves it to
    /// the printer.
    pub default: Option<String>,
    pub colors: BTreeMap<[u8; 3], String>,
}

impl Materials {
    pub fn of(&self, color: [u8; 3]) -> Option<&str> {
        self.colors
            .get(&color)
            .or(self.default.as_ref())
            .map(String::as_str)
    }

    /// The types `colors` print in, without those of any other color.
    pub fn only(&self, colors: &[[u8; 3]]) -> Materials {
        let unnamed = colors.iter().any(|color| !self.colors.contains_key(color));
        Materials {
            default: self.default.clone().filter(|_| unnamed),
            colors: (self.colors.iter())
                .filter(|(color, _)| colors.contains(color))
                .map(|(color, kind)| (*color, kind.clone()))
                .collect(),
        }
    }

    /// The types in force. A choice of the user's for every color outranks
    /// the agent's for one.
    pub fn resolve(
        metadata: &ProjectMetadata,
        manifest: Option<&Manifest>,
        settings: &Settings,
    ) -> Materials {
        let mut designed = Materials::designed(manifest);
        let own = &metadata.filament_types;
        if let Some(every) = own.get(EVERY_COLOR) {
            designed = Materials {
                default: Some(every.clone()),
                colors: BTreeMap::new(),
            };
        }
        designed.colors.extend(
            own.iter()
                .filter_map(|(key, kind)| Some((color(key)?, kind.clone()))),
        );
        designed.default = designed.default.or_else(|| settings.filament_type.clone());
        designed
    }

    /// What the agent wrote in the manifest.
    pub fn designed(manifest: Option<&Manifest>) -> Materials {
        let mut designed = Materials::default();
        for filament in manifest.iter().flat_map(|manifest| &manifest.filaments) {
            match filament.color.as_deref() {
                None => designed.default = Some(filament.kind.clone()),
                Some(key) => {
                    if let Some(color) = color(key) {
                        designed.colors.insert(color, filament.kind.clone());
                    }
                }
            }
        }
        designed
    }

    /// [`Self::resolve`] for the project at `root` as it is on disk.
    pub fn load(root: &Path, metadata: &ProjectMetadata, settings: &Settings) -> Materials {
        let manifest = Manifest::load(&folder::output_dir(root).join(folder::MANIFEST)).ok();
        Materials::resolve(metadata, manifest.as_ref(), settings)
    }
}

/// `#RRGGBB`, or with a transparency after it, as a color.
fn color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// How a color is written in the project file.
pub fn key([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Set the user's own type for `color`, or for every color without one of its
/// own; `None` goes back to the agent's.
pub fn choose(
    project_root: &Path,
    color: Option<[u8; 3]>,
    kind: Option<&str>,
) -> Result<(), ProjectStoreError> {
    let key = color.map_or_else(|| EVERY_COLOR.to_string(), key);
    update_metadata(project_root, |metadata| {
        match kind {
            Some(kind) => metadata.filament_types.insert(key, kind.to_string()),
            None => metadata.filament_types.remove(&key),
        };
    })
    .map(drop)
}

/// What the design agent is told about the user's own choices, on one line;
/// empty without any.
pub fn briefing(metadata: &ProjectMetadata) -> String {
    let word = |kind: &str| -> String {
        let plain = |c: &char| c.is_alphanumeric() || "-+ ".contains(*c);
        kind.chars().filter(plain).collect()
    };
    let choices: Vec<String> = metadata
        .filament_types
        .iter()
        .filter_map(|(at, kind)| match at.as_str() {
            EVERY_COLOR => Some(word(kind)),
            _ => Some(format!("{} for {}", word(kind), key(color(at)?))),
        })
        .collect();
    if choices.is_empty() {
        return String::new();
    }
    format!("filament set by the user: {}", choices.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printers::PrinterSource;
    use crate::project::store::load_metadata_or_new;

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    #[test]
    fn the_users_choice_comes_before_the_agents_and_that_before_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let manifest: Manifest = serde_json::from_str(
            r##"{"filaments": [{"type": "PETG"}, {"color": "#ff0000", "type": "TPU"},
                {"color": "red", "type": "ABS"}, {"color": "#00F", "type": "ABS"},
                {"color": "#0000FF", "type": " "}, 7]}"##,
        )
        .unwrap();
        let settings = Settings {
            filament_type: Some("PLA".into()),
            ..Settings::default()
        };
        let types = |manifest: Option<&Manifest>| {
            let metadata = load_metadata_or_new(dir.path());
            let materials = Materials::resolve(&metadata, manifest, &settings);
            [RED, BLUE].map(|color| materials.of(color).unwrap().to_string())
        };
        assert_eq!(types(None), ["PLA", "PLA"]);
        assert_eq!(types(Some(&manifest)), ["TPU", "PETG"]);
        choose(dir.path(), Some(BLUE), Some("ASA")).unwrap();
        assert_eq!(types(Some(&manifest)), ["TPU", "ASA"]);
        choose(dir.path(), None, Some("PC")).unwrap();
        assert_eq!(types(Some(&manifest)), ["PC", "ASA"]);
        assert_eq!(
            briefing(&load_metadata_or_new(dir.path())),
            "filament set by the user: PC, ASA for #0000FF"
        );
        choose(dir.path(), None, None).unwrap();
        choose(dir.path(), Some(BLUE), None).unwrap();
        assert_eq!(types(Some(&manifest)), ["TPU", "PETG"]);
        assert_eq!(briefing(&load_metadata_or_new(dir.path())), "");
    }

    #[test]
    fn the_usual_types_a_printer_prints_are_offered_first() {
        let printer = |filaments: &[&str]| Printer {
            filaments: filaments.iter().map(|kind| kind.to_string()).collect(),
            source: PrinterSource::Manual,
            name: "P".into(),
            bed: [200.0, 200.0],
            height: None,
            nozzles: vec![0.4],
        };
        let many = printer(&["ABS", "ASA-CF", "PLA"]);
        let other = "PEEK".to_string();
        assert_eq!(offered(Some(&many), None), ["PLA", "ABS", "ASA-CF"]);
        assert_eq!(
            offered(Some(&many), Some(&other)),
            ["PLA", "ABS", "ASA-CF", "PEEK"]
        );
        assert_eq!(offered(Some(&printer(&[])), None)[0], "PLA");
        assert_eq!(offered(None, Some(&"PLA".into())).len(), COMMON.len());
    }

    #[test]
    fn the_types_of_some_colors_leave_out_the_others() {
        let all = Materials {
            default: Some("PLA".into()),
            colors: BTreeMap::from([(RED, "TPU".to_string()), (BLUE, "PETG".to_string())]),
        };
        let red = all.only(&[RED]);
        assert_eq!(red.of(RED), Some("TPU"));
        assert_eq!((red.default, red.colors.len()), (None, 1));
        assert_eq!(all.only(&[RED, [1, 1, 1]]).default.as_deref(), Some("PLA"));
    }
}
