use engine::parsing::threemf::{ThreemfError, parse_3mf};
use std::path::PathBuf;

fn fixture(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures")
        .join(p)
}
fn parse(p: &str) -> Vec<engine::parsing::Part> {
    parse_3mf(&std::fs::read(fixture(p)).unwrap()).unwrap()
}

#[test]
fn golden_two_named_colored_parts() {
    let parts = parse("golden/model.3mf");
    assert_eq!(parts.len(), 2, "one Part per build item");
    let by_name: std::collections::BTreeMap<&str, &engine::parsing::Part> =
        parts.iter().map(|p| (p.name.as_str(), p)).collect();
    let base = by_name.get("base").expect("name survived export");
    assert_eq!(base.triangle_count(), 12);
    assert!(base.triangle_colors.iter().all(|c| c.is_some()));
    assert_eq!(base.triangle_colors[0], Some([0x1F, 0x78, 0xB5]));
    let lid = by_name.get("lid").unwrap();
    assert_eq!(lid.triangle_count(), 12);
    assert_eq!(lid.triangle_colors[0], Some([0xD6, 0x26, 0x29]));
}

#[test]
fn component_transform_spec_order() {
    let parts = parse("handmade/component.3mf");
    assert_eq!(parts.len(), 1);
    let (_, mx) = parts[0].aabb().unwrap().pair();
    assert!(
        (mx[0] - 11.0).abs() < 1e-4,
        "+10mm x translate at tokens 9-11"
    );
}

#[test]
fn unit_centimeter_scales_x10() {
    let parts = parse("handmade/units.3mf");
    assert_eq!(parts.len(), 1);
    let (_, mx) = parts[0].aabb().unwrap().pair();
    assert!((mx[0] - 10.0).abs() < 1e-4, "1cm cube -> 10mm");
}

#[test]
fn colorgroup_and_per_triangle_p1() {
    let parts = parse("handmade/colorgroup.3mf");
    assert_eq!(parts.len(), 1);
    let p = &parts[0];
    assert_eq!(p.triangle_colors[0], Some([0, 255, 0]), "p1=0 -> green");
    assert_eq!(p.triangle_colors[1], Some([255, 0, 0]), "p1=1 -> red");
    assert_eq!(
        p.triangle_colors[2], None,
        "no p1 and object has no pindex -> uncolored"
    );
}

#[test]
fn nested_components_compose_and_name_falls_through() {
    let parts = parse("handmade/nested.3mf");
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].name, "cube", "name from first descendant mesh");
    let (_, mx) = parts[0].aabb().unwrap().pair();
    assert!((mx[0] - 6.0).abs() < 1e-4, "inner +5 x then cube span");
    assert!((mx[1] - 8.0).abs() < 1e-4, "outer +7 y then cube span");
}

#[test]
fn no_build_items_sorts_object_ids_as_strings() {
    let parts = parse("handmade/nosort.3mf");
    assert_eq!(parts.len(), 2, "one per object id");
    assert_eq!(
        parts[0].name, "ten",
        "id '10' sorts before id '2' as STRINGS"
    );
}

#[test]
fn depth_sixteen_parses_seventeen_errors() {
    // MAX_DEPTH is the boundary, not an off-by-one guess: 16 component
    // levels under the build item resolve (the bottom mesh shows up as the
    // part), one more level is TooDeep.
    let ok = parse("handmade/deep16.3mf");
    assert_eq!(ok.len(), 1, "the whole chain resolved into one part");
    assert_eq!(ok[0].name, "bottom", "the deepest object was reached");
    let bytes = std::fs::read(fixture("handmade/deep17.3mf")).unwrap();
    let err = parse_3mf(&bytes).unwrap_err();
    assert!(
        matches!(err, ThreemfError::TooDeep),
        "17 levels -> TooDeep, got {err}"
    );
}

#[test]
fn component_cycle_errors_not_stack_overflows() {
    // A→B→A has no bottom; the depth cap is what bounds that walk, so the
    // parse returns TooDeep rather than recursing forever.
    let bytes = std::fs::read(fixture("handmade/cycle.3mf")).unwrap();
    let err = parse_3mf(&bytes).unwrap_err();
    assert!(
        matches!(err, ThreemfError::TooDeep),
        "cycle -> TooDeep, got {err}"
    );
}

#[test]
fn unnamed_chain_gets_positional_part_names() {
    let parts = parse("handmade/nonames.3mf");
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0].name, "part 1",
        "no name anywhere in the chain -> positional"
    );
    assert_eq!(parts[1].name, "part 2");
}

/// An archive holding only the model entry.
fn model_only(model: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(&mut zip, model.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// `levels` objects above a leaf, each made of twenty of the one below.
fn tree(leaf: &str, levels: u32) -> Vec<u8> {
    let mut model = format!(r#"<model><resources><object id="1">{leaf}</object>"#);
    for id in 2..=levels + 1 {
        let below = format!(r#"<component objectid="{}"/>"#, id - 1).repeat(20);
        model += &format!(r#"<object id="{id}"><components>{below}</components></object>"#);
    }
    model += &format!(
        r#"</resources><build><item objectid="{}"/></build></model>"#,
        levels + 1
    );
    model_only(&model)
}

#[test]
fn a_component_tree_that_multiplies_without_end_is_refused() {
    let triangles = format!(
        r#"<mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles>{}</triangles></mesh>"#,
        r#"<triangle v1="0" v2="1" v3="2"/>"#.repeat(100)
    );
    // 800 thousand triangles are read, 16 million from as few objects are not
    assert_eq!(
        parse_3mf(&tree(&triangles, 3)).unwrap()[0].triangle_count(),
        800_000
    );
    let denser = triangles.replace(
        "<triangles>",
        &format!(
            "<triangles>{}",
            r#"<triangle v1="0" v2="1" v3="2"/>"#.repeat(1900)
        ),
    );
    assert!(matches!(
        parse_3mf(&tree(&denser, 3)),
        Err(ThreemfError::TooMuchGeometry)
    ));
    // components that hold nothing cost time all the same
    assert!(matches!(
        parse_3mf(&tree("<mesh/>", 4)),
        Err(ThreemfError::TooMuchGeometry)
    ));
}
