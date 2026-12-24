//! Slicer projects read back as plates, over small archives built here in
//! the shapes Bambu Studio and OrcaSlicer save.

use engine::parsing::Part;
use engine::parsing::slicer::{SlicerProject, parse_slicer_project, plate_center};
use std::io::Write as _;

const TRIANGLE: &str = r#"<mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh>"#;

fn archive(entries: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn meta(key: &str, value: &str) -> String {
    format!(r#"<metadata key="{key}" value="{value}"/>"#)
}

fn plate(id: usize, name: &str, instances: &[(u32, u32)]) -> String {
    let instances: String = instances
        .iter()
        .map(|(object, instance)| {
            format!(
                "<model_instance>{}{}</model_instance>",
                meta("object_id", &object.to_string()),
                meta("instance_id", &instance.to_string())
            )
        })
        .collect();
    format!(
        "<plate>{}{}{instances}</plate>",
        meta("plater_id", &id.to_string()),
        meta("plater_name", name)
    )
}

/// Object 3 has a component in slot 2, one that inherits slot 1 and a
/// modifier; every mesh sits in its own file under `3D/Objects/`.
fn project(items: &str, plates: &str, settings: &str) -> Vec<u8> {
    let component =
        |id: u32| format!(r#"<component p:path="/3D/Objects/a &amp; b.model" objectid="{id}"/>"#);
    let mesh = |id: u32| format!(r#"<object id="{id}">{TRIANGLE}</object>"#);
    archive(&[
        (
            "3D/3dmodel.model",
            format!(
                r#"<model xmlns:p="p"><resources><object id="3"><components>{}{}{}</components></object></resources><build>{items}</build></model>"#,
                component(1),
                component(2),
                component(4)
            ),
        ),
        (
            "3D/Objects/a & b.model",
            format!(
                "<model><resources>{}{}{}</resources></model>",
                mesh(1),
                mesh(2),
                mesh(4)
            ),
        ),
        (
            "Metadata/model_settings.config",
            format!(
                r#"<config><object id="3">{}{}<part id="1" subtype="normal_part">{}{}</part><part id="2" subtype="normal_part">{}</part><part id="4" subtype="modifier_part"></part></object>{plates}</config>"#,
                meta("name", "Lid &amp; pin"),
                meta("extruder", "1"),
                meta("name", "inlay"),
                meta("extruder", "2"),
                meta("extruder", "0"),
            ),
        ),
        ("Metadata/project_settings.config", settings.to_string()),
    ])
}

const SETTINGS: &str = r##"{"printable_area": ["0x0", "200x0", "200x100", "0x100"], "filament_colour": ["#112233", "#445566FF"]}"##;

fn item(x: f64, y: f64) -> String {
    format!(r#"<item objectid="3" transform="1 0 0 0 1 0 0 0 1 {x} {y} 0"/>"#)
}

fn read(bytes: &[u8]) -> SlicerProject {
    parse_slicer_project(bytes)
        .unwrap()
        .expect("lists its plates")
}

fn corner(part: &Part) -> [f32; 3] {
    part.positions[0]
}

#[test]
fn a_plain_3mf_is_not_a_slicer_project() {
    let bytes = archive(&[("3D/3dmodel.model", "<model/>".into())]);
    assert_eq!(parse_slicer_project(&bytes).unwrap(), None);
}

#[test]
fn components_print_in_their_slots_color_and_modifiers_do_not_print() {
    let bytes = project(&item(100.0, 50.0), &plate(1, "", &[(3, 0)]), SETTINGS);
    let project = read(&bytes);
    assert_eq!(project.bed, Some([200.0, 100.0]));
    let part = &project.plates[0].parts[0];
    assert_eq!(part.name, "Lid & pin");
    assert_eq!(
        part.triangle_colors,
        [Some([0x44, 0x55, 0x66]), Some([0x11, 0x22, 0x33])],
        "the component's own slot, then the object's"
    );
}

/// Four plates make a 2 by 2 grid, 1.2 beds apart, the second row toward
/// -Y. Instances at each bed's center all come back at the origin, on the
/// plate that lists them, and one parked off the plates is dropped.
#[test]
fn every_plate_comes_back_centered_on_its_own_bed() {
    let items: String = [
        (100.0, 50.0),
        (340.0, 50.0),
        (100.0, -70.0),
        (340.0, -70.0),
        (900.0, 900.0),
    ]
    .map(|(x, y)| item(x, y))
    .concat();
    // listed out of order: plater_id decides
    let plates = [
        plate(3, "three", &[(3, 2)]),
        plate(1, "one", &[(3, 0)]),
        plate(4, "", &[(3, 3)]),
        plate(2, "two", &[(3, 1)]),
    ]
    .concat();
    let project = read(&project(&items, &plates, SETTINGS));
    let names: Vec<&str> = project.plates.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["one", "two", "three", ""]);
    for plate in &project.plates {
        assert_eq!(plate.parts.len(), 1, "{}", plate.name);
        assert_eq!(corner(&plate.parts[0]), [0.0; 3], "{}", plate.name);
    }
}

#[test]
fn without_a_bed_a_plate_is_centered_on_its_parts() {
    let bytes = project(&item(500.0, 70.0), &plate(1, "", &[(3, 0)]), "{}");
    let project = read(&bytes);
    assert_eq!(project.bed, None);
    assert_eq!(corner(&project.plates[0].parts[0]), [-5.0, -5.0, 0.0]);
}

#[test]
fn an_empty_plate_keeps_its_place() {
    let plates = [plate(1, "", &[]), plate(2, "b", &[(3, 0)])].concat();
    let project = read(&project(&item(340.0, 50.0), &plates, SETTINGS));
    assert!(project.plates[0].parts.is_empty());
    assert_eq!(corner(&project.plates[1].parts[0]), [0.0; 3]);
}

#[test]
fn plates_fill_the_smallest_square_grid() {
    let bed = [100.0, 100.0];
    assert_eq!(plate_center(0, 1, bed), [50.0, 50.0]);
    assert_eq!(plate_center(1, 2, bed), [170.0, 50.0]);
    assert_eq!(plate_center(2, 3, bed), [50.0, -70.0]);
    assert_eq!(plate_center(2, 5, bed), [290.0, 50.0]);
}

#[test]
fn a_bed_outline_that_does_not_start_at_zero_moves_the_plates() {
    let settings = r#"{"printable_area": ["-125x-100", "125x-100", "125x100", "-125x100"]}"#;
    // two plates, each with its part at the middle of its bed
    let items = [item(0.0, 0.0), item(300.0, 0.0)].concat();
    let plates = [plate(1, "one", &[(3, 0)]), plate(2, "two", &[(3, 1)])].concat();
    let project = read(&project(&items, &plates, settings));
    assert_eq!(project.bed, Some([250.0, 200.0]));
    for plate in &project.plates {
        assert_eq!(corner(&plate.parts[0]), [0.0; 3], "{}", plate.name);
    }
}

/// The settings name the components of the object on the plate; one deeper
/// down with the same id is another thing.
#[test]
fn a_modifiers_id_does_not_hide_a_mesh_deeper_down() {
    let bytes = archive(&[
        (
            "3D/3dmodel.model",
            format!(
                r#"<model><resources><object id="4">{TRIANGLE}</object><object id="1"><components><component objectid="4"/></components></object><object id="3"><components><component objectid="1"/></components></object></resources><build>{}</build></model>"#,
                item(0.0, 0.0)
            ),
        ),
        (
            "Metadata/model_settings.config",
            format!(
                r#"<config><object id="3"><part id="1" subtype="normal_part"></part><part id="4" subtype="modifier_part"></part></object>{}</config>"#,
                plate(1, "one", &[(3, 0)])
            ),
        ),
    ]);
    assert_eq!(read(&bytes).plates[0].parts.len(), 1);
}
