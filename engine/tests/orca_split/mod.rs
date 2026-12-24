//! How OrcaSlicer 2.5.4 shares a project's filament settings out to its slots
//! (`PresetBundle::load_config_file_config`), written from its source and
//! sharing nothing with the writer under test.

use serde_json::{Map, Value};

/// `filament_options_with_variant`
const VARIANT_KEYS: [&str; 63] = [
    "filament_flow_ratio",
    "filament_max_volumetric_speed",
    "filament_ramming_volumetric_speed",
    "filament_pre_cooling_temperature",
    "filament_ramming_travel_time",
    "filament_ramming_volumetric_speed_nc",
    "filament_pre_cooling_temperature_nc",
    "filament_ramming_travel_time_nc",
    "filament_retract_length_nc",
    "filament_preheat_temperature_delta",
    "filament_extruder_variant",
    "filament_retraction_length",
    "filament_z_hop",
    "filament_z_hop_types",
    "filament_retract_lift_above",
    "filament_retract_lift_below",
    "filament_retract_lift_enforce",
    "filament_retract_restart_extra",
    "filament_retract_length_toolchange",
    "filament_retract_restart_extra_toolchange",
    "filament_retraction_speed",
    "filament_deretraction_speed",
    "filament_retraction_minimum_travel",
    "filament_retract_when_changing_layer",
    "filament_wipe",
    "filament_wipe_distance",
    "filament_retract_before_wipe",
    "filament_retract_after_wipe",
    "filament_long_retractions_when_cut",
    "filament_retraction_distances_when_cut",
    "long_retractions_when_ec",
    "retraction_distances_when_ec",
    "nozzle_temperature_initial_layer",
    "nozzle_temperature",
    "filament_flush_volumetric_speed",
    "filament_flush_temp",
    "filament_cooling_before_tower",
    "volumetric_speed_coefficients",
    "filament_adaptive_volumetric_speed",
    "filament_ironing_flow",
    "filament_ironing_spacing",
    "filament_ironing_inset",
    "filament_ironing_speed",
    "enable_pressure_advance",
    "pressure_advance",
    "adaptive_pressure_advance",
    "adaptive_pressure_advance_model",
    "adaptive_pressure_advance_overhangs",
    "adaptive_pressure_advance_bridges",
    "fan_min_speed",
    "fan_max_speed",
    "additional_cooling_fan_speed",
    "filament_minimal_purge_on_wipe_tower",
    "filament_multitool_ramming",
    "filament_multitool_ramming_volume",
    "filament_multitool_ramming_flow",
    "nozzle_temperature_range_low",
    "nozzle_temperature_range_high",
    "activate_air_filtration",
    "activate_air_filtration_during_print",
    "activate_air_filtration_on_completion",
    "during_print_exhaust_fan_speed",
    "complete_print_exhaust_fan_speed",
];

fn list(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        one => vec![one.clone()],
    }
}

/// The settings `keys` name, as each filament slot gets them.
pub fn split(project: &Value, keys: &[&str]) -> Vec<Map<String, Value>> {
    let slots = list(&project["filament_colour"]).len();
    let mut self_index: Vec<usize> = list(&project["filament_self_index"])
        .iter()
        .map(|item| item.as_str().expect("an index").parse().expect("a number"))
        .collect();
    if self_index.len() < slots {
        self_index = (1..=slots).collect();
    }
    let variants = project
        .get("filament_extruder_variant")
        .map_or(0, |value| list(value).len())
        .max(slots);
    // one slot takes the whole project as it stands
    if slots <= 1 {
        let own = keys
            .iter()
            .filter_map(|&key| Some((key.to_string(), Value::from(list(project.get(key)?)))))
            .collect();
        return vec![own];
    }
    let mut starts = Vec::new();
    if project.get("extruder_variant_list").is_some() {
        assert_eq!(variants, self_index.len(), "an invalid configuration file");
        if variants != slots {
            starts = vec![0; slots];
            let mut next = 1;
            for (at, &slot) in self_index.iter().enumerate() {
                if slot == next && next <= slots {
                    starts[next - 1] = at;
                    next += 1;
                }
            }
        }
    }
    (0..slots)
        .map(|slot| {
            let mut own = Map::new();
            for &key in keys {
                if matches!(key, "compatible_printers" | "compatible_prints") {
                    continue;
                }
                let Some(value) = project.get(key) else {
                    continue;
                };
                let mut joined = list(value);
                if joined.is_empty() {
                    continue;
                }
                let values = if !starts.is_empty() && VARIANT_KEYS.contains(&key) {
                    joined.resize(variants, joined[0].clone());
                    let end = starts.get(slot + 1).copied().unwrap_or(variants);
                    joined[starts[slot]..end].to_vec()
                } else {
                    vec![joined.get(slot).unwrap_or(&joined[0]).clone()]
                };
                own.insert(key.to_string(), Value::from(values));
            }
            own
        })
        .collect()
}

/// What a slot holding the preset `settings` must get: the preset's own values,
/// those of a setting with a value per variant filled up with the first.
pub fn expected(settings: &Map<String, Value>, key: &str) -> Value {
    let variants = settings
        .get("filament_extruder_variant")
        .map_or(1, |value| list(value).len().max(1));
    let mut values = list(&settings[key]);
    let count = if VARIANT_KEYS.contains(&key) {
        variants
    } else {
        1
    };
    if let Some(first) = values.first().cloned() {
        values.resize(count, first);
    }
    Value::from(values)
}

/// The settings of the preset that some slot of `project` does not get back.
pub fn wrong(project: &Value, preset: &Map<String, Value>) -> Vec<String> {
    let keys: Vec<&str> = preset
        .keys()
        .map(String::as_str)
        // the first two are not shared out; a project names its slots' preset
        // itself, over whatever the preset says
        .filter(|&key| {
            !matches!(
                key,
                "compatible_printers" | "compatible_prints" | "filament_settings_id"
            )
        })
        .filter(|&key| !list(&preset[key]).is_empty())
        .collect();
    split(project, &keys)
        .iter()
        .enumerate()
        .flat_map(|(slot, own)| {
            keys.iter()
                .filter(|&&key| own.get(key) != Some(&expected(preset, key)))
                .map(move |key| format!("slot {}: {key}", slot + 1))
        })
        .collect()
}
