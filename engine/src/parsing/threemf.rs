//! 3MF: unzip to `3D/3dmodel.model`, then a two-phase read — collect objects,
//! color tables and build items in one XML pass, resolve build items into
//! `Part`s in a second (contract §3). One `Part` per build item, flattening
//! any component tree; an empty `<build>` falls back to one `Part` per object
//! id, sorted as strings. Transforms are 3MF spec token order (4 rows × 3,
//! row-vector application, translation at tokens 9/10/11) composed
//! child-first-then-parent; the model `unit` scales the resolved geometry to
//! millimeters.
//!
//! A component may name an object in another model file of the archive (the
//! production extension's `p:path`, which is how Bambu Studio and OrcaSlicer
//! save every mesh); object ids and color tables are scoped to their file.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};

use quick_xml::Reader;
use quick_xml::events::Event;

use super::{Part, TriangleColor};

/// Row-vector identity in spec token order: ones at row-leading tokens
/// 0/4/8, translation at 9/10/11.
const IDENT: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

/// Component chains deeper than this are cyclic or hostile.
const MAX_DEPTH: usize = 16;

// What an archive may unpack to, so that a broken or hostile one is refused
// instead of taking the machine's memory and time. Each limit is many times
// what a large real project needs.
/// Bytes of one model entry.
const MAX_MODEL_BYTES: u64 = 256 << 20;
/// Bytes of one settings entry, which is read just to list a file's plates.
pub(super) const MAX_SETTINGS_BYTES: u64 = 16 << 20;
/// Triangles in all the build items together.
const MAX_TRIANGLES: usize = 10_000_000;
/// Objects walked while flattening the component trees.
const MAX_OBJECTS: usize = 100_000;

#[derive(Debug, thiserror::Error)]
pub enum ThreemfError {
    #[error("3MF zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("3MF archive has no 3D/3dmodel.model entry")]
    MissingModel,
    #[error("3MF model XML: {0}")]
    Xml(String),
    #[error("3MF slicer settings: {0}")]
    Settings(String),
    #[error("3MF component nesting deeper than {MAX_DEPTH} levels")]
    TooDeep,
    #[error("3MF entry {0} unpacks to more than is read")]
    EntryTooLarge(String),
    #[error("3MF holds more than {MAX_TRIANGLES} triangles or {MAX_OBJECTS} component objects")]
    TooMuchGeometry,
}

/// The archive's root model file.
const ROOT_MODEL: &str = "3D/3dmodel.model";

pub(super) type Archive<'a> = zip::ZipArchive<std::io::Cursor<&'a [u8]>>;

pub fn parse_3mf(bytes: &[u8]) -> Result<Vec<Part>, ThreemfError> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let items = parse_items(&mut zip, &Overrides::default())?;
    Ok(items.into_iter().map(|item| item.part).collect())
}

/// One resolved build item: the part, and which object it is an instance of.
pub(super) struct Item {
    pub object: u32,
    pub part: Part,
}

/// What a slicer project's settings say about the components of its root
/// objects, keyed by (object id, component object id).
#[derive(Default)]
pub(super) struct Overrides {
    /// The color of each filament slot, slot 1 first, for painted triangles.
    pub slots: Vec<Option<[u8; 3]>>,
    /// The filament color a component prints in, over the 3MF's own colors.
    pub colors: HashMap<(u32, u32), [u8; 3]>,
    /// Components that are not printed: modifiers, supports, negative volumes.
    pub skipped: HashSet<(u32, u32)>,
}

/// The build items of an opened archive, every referenced model file read.
pub(super) fn parse_items(
    zip: &mut Archive<'_>,
    overrides: &Overrides,
) -> Result<Vec<Item>, ThreemfError> {
    let root = read_entry(zip, ROOT_MODEL, MAX_MODEL_BYTES)?.ok_or(ThreemfError::MissingModel)?;
    let mut files = HashMap::from([(ROOT_MODEL.to_string(), collect(&root)?)]);
    let mut wanted = referenced(&files[ROOT_MODEL]);
    while let Some(path) = wanted.pop() {
        if files.contains_key(&path) {
            continue;
        }
        // a dangling path is skipped like a dangling object id
        let Some(xml) = read_entry(zip, &path, MAX_MODEL_BYTES)? else {
            continue;
        };
        let file = collect(&xml)?;
        wanted.extend(referenced(&file));
        files.insert(path, file);
    }
    resolve(&files, overrides)
}

/// The model files `file`'s components name.
fn referenced(file: &Collected) -> Vec<String> {
    file.objects
        .iter()
        .flat_map(|o| &o.components)
        .filter_map(|c| c.path.clone())
        .collect()
}

/// One archive entry as text; `None` when there is no such entry, an error
/// for one of more than `limit` bytes.
pub(super) fn read_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Option<String>, ThreemfError> {
    let mut text = String::new();
    match zip.by_name(name) {
        // the size the archive states is not to be trusted: count what comes
        Ok(entry) => entry
            .take(limit + 1)
            .read_to_string(&mut text)
            .map_err(|e| ThreemfError::Xml(e.to_string()))?,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if text.len() as u64 > limit {
        return Err(ThreemfError::EntryTooLarge(name.to_string()));
    }
    Ok(Some(text))
}

/// The filament slot `paint_color` gives a whole triangle: "4" and "8" for
/// slots 1 and 2, a hex digit before "C" from slot 3 on. `None` for no paint
/// and for a triangle painted in pieces, whose value is longer.
fn painted_slot(value: &str) -> Option<usize> {
    match value.as_bytes() {
        b"4" => Some(1),
        b"8" => Some(2),
        &[digit, b'C'] => char::from(digit)
            .to_digit(16)
            .filter(|&past| past < 15)
            .map(|past| past as usize + 3),
        _ => None,
    }
}

/// A triangle's vertex indices and raw color reference, kept until the color
/// tables are complete (tables may follow the objects in document order).
struct RawTriangle {
    v: [usize; 3],
    pid: Option<u32>,
    p1: Option<usize>,
    /// The filament slot a slicer painted the whole triangle in.
    paint: Option<usize>,
}

struct RawMesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<RawTriangle>,
}

struct RawObject {
    id: u32,
    name: String,
    pid: Option<u32>,
    pindex: Option<usize>,
    mesh: Option<RawMesh>,
    /// Accepted with or without a `<components>` wrapper.
    components: Vec<Component>,
}

struct Component {
    /// The model file holding the object; `None` is the file at hand.
    path: Option<String>,
    object: u32,
    transform: [f32; 12],
}

struct Collected {
    unit_scale: f32,
    /// basematerials and colorgroup tables alike, by resource id. Slots are
    /// positional: an unparseable color still occupies its p1 index.
    tables: HashMap<u32, Vec<Option<[u8; 3]>>>,
    objects: Vec<RawObject>,
    /// (object id, transform) per `<item>`.
    build: Vec<(u32, [f32; 12])>,
}

fn collect(xml: &str) -> Result<Collected, ThreemfError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut c = Collected {
        unit_scale: 1.0,
        tables: HashMap::new(),
        objects: Vec::new(),
        build: Vec::new(),
    };
    // Resource id of the basematerials/colorgroup currently open; `<base>`
    // colors come from `displaycolor`, `<color>` colors from `color`.
    let mut table: Option<u32> = None;
    let mut cur: Option<RawObject> = None;
    let mut in_mesh = false;

    loop {
        let ev = reader
            .read_event()
            .map_err(|e| ThreemfError::Xml(e.to_string()))?;
        match ev {
            // Leaf elements may arrive as `<vertex/>` or `<vertex></vertex>`;
            // only containers need their End events tracked.
            Event::Start(e) | Event::Empty(e)
                if matches!(
                    e.local_name().as_ref(),
                    b"base" | b"color" | b"vertex" | b"triangle" | b"component" | b"item"
                ) =>
            {
                match e.local_name().as_ref() {
                    b"base" => {
                        if let Some(id) = table {
                            let col = attr(&e, b"displaycolor").as_deref().and_then(hex_color);
                            c.tables.get_mut(&id).unwrap().push(col);
                        }
                    }
                    b"color" => {
                        if let Some(id) = table {
                            let col = attr(&e, b"color").as_deref().and_then(hex_color);
                            c.tables.get_mut(&id).unwrap().push(col);
                        }
                    }
                    b"vertex" => {
                        if in_mesh
                            && let Some(o) = cur.as_mut()
                            && let Some(m) = o.mesh.as_mut()
                        {
                            m.vertices.push([
                                attr(&e, b"x").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                                attr(&e, b"y").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                                attr(&e, b"z").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                            ]);
                        }
                    }
                    b"triangle" => {
                        if in_mesh
                            && let Some(o) = cur.as_mut()
                            && let Some(m) = o.mesh.as_mut()
                        {
                            m.triangles.push(RawTriangle {
                                v: [
                                    attr(&e, b"v1").and_then(|v| v.parse().ok()).unwrap_or(0),
                                    attr(&e, b"v2").and_then(|v| v.parse().ok()).unwrap_or(0),
                                    attr(&e, b"v3").and_then(|v| v.parse().ok()).unwrap_or(0),
                                ],
                                pid: attr(&e, b"pid").and_then(|v| v.parse().ok()),
                                p1: attr(&e, b"p1").and_then(|v| v.parse().ok()),
                                paint: attr(&e, b"paint_color").and_then(|v| painted_slot(&v)),
                            });
                        }
                    }
                    b"component" => {
                        if let Some(o) = cur.as_mut() {
                            o.components.push(Component {
                                path: attr(&e, b"path")
                                    .map(|p| p.trim_start_matches('/').to_string()),
                                object: attr(&e, b"objectid")
                                    .and_then(|v| v.parse().ok())
                                    .unwrap_or(0),
                                transform: parse_xf(attr(&e, b"transform")),
                            });
                        }
                    }
                    b"item" => {
                        c.build.push((
                            attr(&e, b"objectid")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0),
                            parse_xf(attr(&e, b"transform")),
                        ));
                    }
                    _ => {}
                }
            }
            Event::Start(e) => match e.local_name().as_ref() {
                b"model" => {
                    if let Some(u) = attr(&e, b"unit") {
                        c.unit_scale = unit_scale(&u);
                    }
                }
                b"basematerials" | b"colorgroup" => {
                    if let Some(id) = attr(&e, b"id").and_then(|v| v.parse().ok()) {
                        c.tables.entry(id).or_default();
                        table = Some(id);
                    }
                }
                b"object" => {
                    cur = Some(RawObject {
                        id: attr(&e, b"id").and_then(|v| v.parse().ok()).unwrap_or(0),
                        name: attr(&e, b"name").unwrap_or_default(),
                        pid: attr(&e, b"pid").and_then(|v| v.parse().ok()),
                        pindex: attr(&e, b"pindex").and_then(|v| v.parse().ok()),
                        mesh: None,
                        components: Vec::new(),
                    });
                    in_mesh = false;
                }
                b"mesh" => {
                    in_mesh = true;
                    if let Some(o) = cur.as_mut() {
                        o.mesh.get_or_insert_with(|| RawMesh {
                            vertices: Vec::new(),
                            triangles: Vec::new(),
                        });
                    }
                }
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                b"basematerials" | b"colorgroup" => table = None,
                b"mesh" => in_mesh = false,
                b"object" => {
                    if let Some(o) = cur.take() {
                        c.objects.push(o);
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(c)
}

pub(super) fn attr(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == key)
        .map(
            |a| match a.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                Ok(value) => value.into_owned(),
                Err(_) => String::from_utf8_lossy(&a.value).into_owned(),
            },
        )
}

/// Model units to millimeters. Millimeter (and anything unrecognized) is 1:
/// the app's native unit is mm.
fn unit_scale(unit: &str) -> f32 {
    match unit {
        "micron" => 0.001,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => 1.0,
    }
}

/// `#RRGGBB` or `#RRGGBBAA`; alpha is dropped — the renderer has no
/// per-triangle alpha. Anything else yields no color.
pub(super) fn hex_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]),
        8 => Some([(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8]),
        _ => None,
    }
}

/// Not exactly 12 numbers degrades to identity, tolerating exporter noise.
fn parse_xf(s: Option<String>) -> [f32; 12] {
    match s {
        Some(s) => {
            let t: Vec<f32> = s
                .split_whitespace()
                .map(|v| v.parse().unwrap_or(0.0))
                .collect();
            if t.len() == 12 {
                t.try_into().unwrap()
            } else {
                IDENT
            }
        }
        None => IDENT,
    }
}

/// 3MF spec token order: 4 rows × 3, row-vector application (p' = p·M);
/// tokens 9/10/11 are the translation.
fn apply(p: [f32; 3], m: &[f32; 12]) -> [f32; 3] {
    [
        p[0] * m[0] + p[1] * m[3] + p[2] * m[6] + m[9],
        p[0] * m[1] + p[1] * m[4] + p[2] * m[7] + m[10],
        p[0] * m[2] + p[1] * m[5] + p[2] * m[8] + m[11],
    ]
}

/// `child` applied first, then `parent`: p·(child·parent). Both matrices
/// carry the implicit (0,0,0,1) last column, so the 4×3 product needs no
/// homogeneous row.
fn compose(child: &[f32; 12], parent: &[f32; 12]) -> [f32; 12] {
    let mut out = [0.0f32; 12];
    for i in 0..4 {
        for j in 0..3 {
            out[3 * i + j] = child[3 * i] * parent[j]
                + child[3 * i + 1] * parent[3 + j]
                + child[3 * i + 2] * parent[6 + j]
                + if i == 3 { parent[9 + j] } else { 0.0 };
        }
    }
    out
}

/// Geometry accumulated while flattening one build item's component tree.
struct Flat {
    positions: Vec<[f32; 3]>,
    colors: Vec<TriangleColor>,
    /// First non-empty mesh-object name in walk order — the name an unnamed
    /// item object falls through to.
    mesh_name: Option<String>,
    has_mesh: bool,
}

fn resolve(
    files: &HashMap<String, Collected>,
    overrides: &Overrides,
) -> Result<Vec<Item>, ThreemfError> {
    let c = &files[ROOT_MODEL];
    let walk = Walk {
        files: files
            .iter()
            .map(|(path, file)| {
                let objects = file.objects.iter().map(|o| (o.id, o)).collect();
                (path.as_str(), (file, objects))
            })
            .collect(),
        overrides,
    };

    // No build items: one part per object id, sorted as strings ("10" < "2").
    let roots: Vec<(u32, [f32; 12])> = if c.build.is_empty() {
        let mut ids: Vec<u32> = c.objects.iter().map(|o| o.id).collect();
        ids.sort_by_key(|id| id.to_string());
        ids.into_iter().map(|id| (id, IDENT)).collect()
    } else {
        c.build.to_vec()
    };

    let mut items = Vec::new();
    let mut walked = Walked::default();
    for (oid, xf) in roots {
        let mut flat = Flat {
            positions: Vec::new(),
            colors: Vec::new(),
            mesh_name: None,
            has_mesh: false,
        };
        walk.flatten(ROOT_MODEL, oid, xf, 0, None, &mut flat, &mut walked)?;
        if !flat.has_mesh {
            continue; // dangling reference or component-only object: nothing to show
        }
        for p in &mut flat.positions {
            *p = p.map(|v| v * c.unit_scale);
        }
        let own = c.objects.iter().rfind(|o| o.id == oid);
        items.push(Item {
            object: oid,
            part: Part {
                name: match own {
                    Some(o) if !o.name.is_empty() => o.name.clone(),
                    _ => flat.mesh_name.unwrap_or_default(),
                },
                positions: flat.positions,
                triangle_colors: flat.colors,
            },
        });
    }
    // Objects with no name anywhere in their chain get a positional one.
    for (i, item) in items.iter_mut().enumerate() {
        if item.part.name.is_empty() {
            item.part.name = format!("part {}", i + 1);
        }
    }
    Ok(items)
}

/// How much the walk has taken on, over all the build items.
#[derive(Default)]
struct Walked {
    objects: usize,
    triangles: usize,
}

/// One archive's model files, each with its objects by id.
struct Walk<'a> {
    files: HashMap<&'a str, (&'a Collected, HashMap<u32, &'a RawObject>)>,
    overrides: &'a Overrides,
}

impl Walk<'_> {
    /// Depth-first walk of one object: mesh triangles append per-corner,
    /// transformed geometry in model units; components recurse with the
    /// child transform composed onto the accumulated one. `paint` is the
    /// filament color an enclosing component already settled.
    #[allow(clippy::too_many_arguments)]
    fn flatten(
        &self,
        path: &str,
        oid: u32,
        m: [f32; 12],
        depth: usize,
        paint: Option<[u8; 3]>,
        flat: &mut Flat,
        walked: &mut Walked,
    ) -> Result<(), ThreemfError> {
        if depth > MAX_DEPTH {
            return Err(ThreemfError::TooDeep);
        }
        let Some((file, objects)) = self.files.get(path) else {
            return Ok(()); // dangling path: skip the subtree
        };
        let Some(o) = objects.get(&oid).copied() else {
            return Ok(()); // dangling objectid reference: skip the subtree
        };
        walked.objects += 1;
        walked.triangles += o.mesh.as_ref().map_or(0, |mesh| mesh.triangles.len());
        if walked.objects > MAX_OBJECTS || walked.triangles > MAX_TRIANGLES {
            return Err(ThreemfError::TooMuchGeometry);
        }
        if let Some(mesh) = &o.mesh {
            flat.has_mesh = true;
            if flat.mesh_name.is_none() && !o.name.is_empty() {
                flat.mesh_name = Some(o.name.clone());
            }
            for t in &mesh.triangles {
                let corners = match (
                    mesh.vertices.get(t.v[0]),
                    mesh.vertices.get(t.v[1]),
                    mesh.vertices.get(t.v[2]),
                ) {
                    (Some(a), Some(b), Some(d)) => [*a, *b, *d],
                    _ => continue, // dangling vertex index: drop the triangle
                };
                // Triangle pid/p1, else the object's pid/pindex, else uncolored.
                let pid = t.pid.or(o.pid);
                let idx = t.p1.or(o.pindex);
                let painted = t
                    .paint
                    .and_then(|slot| *self.overrides.slots.get(slot - 1)?);
                flat.colors.push(painted.or(paint).or_else(|| {
                    let table = file.tables.get(&pid?)?;
                    table.get(idx?).copied().flatten()
                }));
                flat.positions.extend(corners.map(|v| apply(v, &m)));
            }
        }
        for c in &o.components {
            let key = (oid, c.object);
            if depth == 0 && self.overrides.skipped.contains(&key) {
                continue;
            }
            let color = (depth == 0)
                .then(|| self.overrides.colors.get(&key).copied())
                .flatten();
            self.flatten(
                c.path.as_deref().unwrap_or(path),
                c.object,
                compose(&c.transform, &m),
                depth + 1,
                paint.or(color),
                flat,
                walked,
            )?;
        }
        Ok(())
    }
}
