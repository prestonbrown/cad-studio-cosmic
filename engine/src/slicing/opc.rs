//! OrcaSlicer's packed vendor presets, `<vendor>.opc`: a 20-byte header
//! (magic, format version, body length, CRC32) and a little-endian cereal
//! body holding a dictionary of option names, types and enum values, the
//! vendor's profile, and its process, filament and printer presets. The
//! layout is that of OrcaSlicer's `PresetCacheFormat.cpp`.
//!
//! Each preset comes out as the JSON object its `<name>.json` would hold, so
//! the readers of both forms share everything after this.
//!
//! The file is not trusted: every length is checked against the bytes that are
//! left before anything is allocated for it.

use serde_json::{Map, Value};

const MAGIC: u32 = 0x4F52_435A;
const VERSION: u32 = 2;
const HEADER: usize = 20;
/// The largest file read; the biggest vendors' are a few tens of MB.
pub(super) const MAX_BYTES: u64 = 64 << 20;
/// The longest option or enum name. Names are copied once per use, so an
/// unbounded one would let a small file claim a great deal of memory.
const MAX_NAME: usize = 256;
/// The most that is copied out of the dictionary, whatever the file's size:
/// a preset names an option or a value in two bytes.
const MAX_EXPANSION: usize = 128 << 20;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpcError {
    #[error("not a packed preset file")]
    NotPacked,
    #[error("packed preset format {0} is not known")]
    Version(u32),
    #[error("the file is cut short or its checksum does not match")]
    Damaged,
    #[error("malformed: {0}")]
    Malformed(&'static str),
}

/// The presets of one vendor.
#[derive(Debug, Clone, PartialEq)]
pub struct Packed {
    pub vendor: String,
    /// The version of the profile the file was packed from.
    pub version: String,
    pub processes: Vec<Map<String, Value>>,
    pub filaments: Vec<Map<String, Value>>,
    /// Printer presets, and a `machine_model` object for every printer model.
    pub machines: Vec<Map<String, Value>>,
}

struct Reader<'a> {
    left: &'a [u8],
    /// The bytes of names that may still be copied from the dictionary.
    allowance: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], OpcError> {
        if length > self.left.len() {
            return Err(OpcError::Malformed("a length runs past the end"));
        }
        let (taken, left) = self.left.split_at(length);
        self.left = left;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], OpcError> {
        let mut bytes = [0; N];
        bytes.copy_from_slice(self.take(N)?);
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, OpcError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, OpcError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, OpcError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, OpcError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32, OpcError> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn f64(&mut self) -> Result<f64, OpcError> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    /// Take a copy of a name of the dictionary out of the allowance.
    fn copy(&mut self, name: &str) -> Result<String, OpcError> {
        self.allowance = self
            .allowance
            .checked_sub(name.len())
            .ok_or(OpcError::Malformed("the dictionary expands too far"))?;
        Ok(name.to_string())
    }

    /// A count of elements of at least `size` bytes each, no more than the
    /// bytes left can hold.
    fn bounded(&self, count: u64, size: usize) -> Result<usize, OpcError> {
        usize::try_from(count)
            .ok()
            .filter(|&count| {
                count
                    .checked_mul(size)
                    .is_some_and(|bytes| bytes <= self.left.len())
            })
            .ok_or(OpcError::Malformed("a count runs past the end"))
    }

    fn count(&mut self, size: usize) -> Result<usize, OpcError> {
        let count = self.u64()?;
        self.bounded(count, size)
    }

    fn count32(&mut self, size: usize) -> Result<usize, OpcError> {
        let count = self.u32()?;
        self.bounded(count.into(), size)
    }

    fn string(&mut self) -> Result<String, OpcError> {
        let length = self.count(1)?;
        Ok(String::from_utf8_lossy(self.take(length)?).into_owned())
    }

    fn name(&mut self) -> Result<String, OpcError> {
        let name = self.string()?;
        if name.len() > MAX_NAME {
            return Err(OpcError::Malformed("a name is too long"));
        }
        Ok(name)
    }

    fn strings(&mut self) -> Result<Vec<String>, OpcError> {
        // each holds at least its length
        let count = self.count(8)?;
        (0..count).map(|_| self.string()).collect()
    }

    fn list<T>(
        &mut self,
        size: usize,
        mut item: impl FnMut(&mut Self) -> Result<T, OpcError>,
    ) -> Result<Vec<T>, OpcError> {
        let count = self.count(size)?;
        (0..count).map(|_| item(self)).collect()
    }
}

/// How `%g` writes a number, which is how the slicer's own JSON has them.
fn number(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "nil".into()
        } else {
            value.to_string()
        };
    }
    // six significant digits, so round first to find the exponent
    let scientific = format!("{value:.5e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let trim = |text: &str| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            text.to_string()
        }
    };
    if (-4..6).contains(&exponent) {
        let decimals = usize::try_from(5 - exponent).unwrap_or(0);
        trim(&format!("{value:.decimals$}"))
    } else {
        format!(
            "{}e{}{:02}",
            trim(digits),
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        )
    }
}

fn percent(value: f64) -> String {
    if value.is_nan() {
        "nil".into()
    } else {
        number(value) + "%"
    }
}

fn float_or_percent(reader: &mut Reader) -> Result<String, OpcError> {
    let value = reader.f64()?;
    Ok(if reader.u8()? != 0 {
        percent(value)
    } else {
        number(value)
    })
}

fn int(value: i32) -> String {
    // the slicer's "nil" for a whole number
    if value == i32::MAX {
        "nil".into()
    } else {
        value.to_string()
    }
}

fn boolean(value: u8) -> String {
    match value {
        u8::MAX => "nil",
        0 => "0",
        _ => "1",
    }
    .into()
}

fn point(reader: &mut Reader) -> Result<String, OpcError> {
    Ok(format!(
        "{}x{}",
        number(reader.f64()?),
        number(reader.f64()?)
    ))
}

/// The option types, as the dictionary numbers them.
mod kind {
    pub const VECTOR: u16 = 0x4000;
    pub const FLOAT: u16 = 1;
    pub const INT: u16 = 2;
    pub const STRING: u16 = 3;
    pub const PERCENT: u16 = 4;
    pub const FLOAT_OR_PERCENT: u16 = 5;
    pub const POINT: u16 = 6;
    pub const POINT3: u16 = 7;
    pub const BOOL: u16 = 8;
    pub const ENUM: u16 = 9;
    pub const POINTS_GROUPS: u16 = 10 + VECTOR;
    pub const INTS_GROUPS: u16 = 11 + VECTOR;
}

struct Dictionary {
    keys: Vec<String>,
    types: Vec<u16>,
    enums: Vec<String>,
}

impl Dictionary {
    fn read(reader: &mut Reader) -> Result<Dictionary, OpcError> {
        let keys = reader.list(8, Reader::name)?;
        let types = reader.list(2, Reader::u16)?;
        let enums = reader.list(8, Reader::name)?;
        if keys.len() != types.len() {
            return Err(OpcError::Malformed("the dictionary's tables differ"));
        }
        Ok(Dictionary { keys, types, enums })
    }

    /// An option's value, as the JSON of a preset writes it.
    fn value(&self, reader: &mut Reader, of: u16) -> Result<Value, OpcError> {
        let strings = |items: Vec<String>| Value::from(items);
        Ok(match of {
            kind::FLOAT => number(reader.f64()?).into(),
            kind::INT => int(reader.i32()?).into(),
            kind::STRING => reader.string()?.into(),
            kind::PERCENT => percent(reader.f64()?).into(),
            kind::FLOAT_OR_PERCENT => float_or_percent(reader)?.into(),
            kind::POINT => {
                let [x, y] = [reader.f64()?, reader.f64()?];
                format!("{},{}", number(x), number(y)).into()
            }
            kind::POINT3 => {
                let [x, y, z] = [reader.f64()?, reader.f64()?, reader.f64()?];
                format!("{},{},{}", number(x), number(y), number(z)).into()
            }
            kind::BOOL => boolean(reader.u8()?).into(),
            kind::ENUM => {
                let mut names = self.enum_values(reader)?;
                if names.len() != 1 {
                    return Err(OpcError::Malformed("one enum holds several values"));
                }
                names.remove(0).into()
            }
            kind::POINTS_GROUPS => strings(reader.list(8, |r| Ok(r.list(16, point)?.join(",")))?),
            kind::INTS_GROUPS => strings(reader.list(8, |r| {
                Ok(r.list(4, |r| Ok(r.i32()?.to_string()))?.join(","))
            })?),
            of => match of.checked_sub(kind::VECTOR) {
                Some(kind::FLOAT) => strings(reader.list(8, |r| Ok(number(r.f64()?)))?),
                Some(kind::INT) => strings(reader.list(4, |r| Ok(int(r.i32()?)))?),
                Some(kind::STRING) => strings(reader.strings()?),
                Some(kind::PERCENT) => strings(reader.list(8, |r| Ok(percent(r.f64()?)))?),
                Some(kind::FLOAT_OR_PERCENT) => strings(reader.list(9, float_or_percent)?),
                Some(kind::POINT) => strings(reader.list(16, point)?),
                Some(kind::BOOL) => strings(reader.list(1, |r| Ok(boolean(r.u8()?)))?),
                Some(kind::ENUM) => strings(self.enum_values(reader)?),
                _ => return Err(OpcError::Malformed("an option of an unknown type")),
            },
        })
    }

    /// Enum values are written by name; index 0 stands for a number the
    /// writer had no name for, which follows it.
    fn enum_values(&self, reader: &mut Reader) -> Result<Vec<String>, OpcError> {
        let count = reader.count32(2)?;
        (0..count)
            .map(|_| match reader.u16()? {
                0 => Ok(int(reader.i32()?)),
                at => reader.copy(
                    self.enums
                        .get(usize::from(at))
                        .ok_or(OpcError::Malformed("an enum value not in the dictionary"))?,
                ),
            })
            .collect()
    }

    fn config(&self, reader: &mut Reader) -> Result<Map<String, Value>, OpcError> {
        // an index and at least a byte of value
        let count = reader.count32(3)?;
        let mut config = Map::new();
        for _ in 0..count {
            let at = usize::from(reader.u16()?);
            let (Some(key), Some(&of)) = (self.keys.get(at), self.types.get(at)) else {
                return Err(OpcError::Malformed("an option not in the dictionary"));
            };
            let value = self.value(reader, of)?;
            config.insert(reader.copy(key)?, value);
        }
        Ok(config)
    }

    fn entries(
        &self,
        reader: &mut Reader,
        kind: &str,
    ) -> Result<Vec<Map<String, Value>>, OpcError> {
        // two names, an option count and five more fields
        let count = reader.count32(16 + 4 + 40)?;
        (0..count)
            .map(|_| {
                let name = reader.string()?;
                let _sub_path = reader.string()?;
                let mut preset = self.config(reader)?;
                let inherits = reader.string()?;
                let includes = reader.strings()?;
                let _description = reader.string()?;
                let instantiation = reader.string()?;
                let setting_id = reader.string()?;
                let filament_id = reader.string()?;
                let renamed_from = reader.strings()?;
                preset.insert("name".into(), name.into());
                preset.insert("type".into(), kind.into());
                if !includes.is_empty() {
                    preset.insert("include".into(), includes.into());
                }
                if !renamed_from.is_empty() {
                    preset.insert("renamed_from".into(), renamed_from.join(";").into());
                }
                for (key, value) in [
                    ("inherits", inherits),
                    ("instantiation", instantiation),
                    ("setting_id", setting_id),
                    ("filament_id", filament_id),
                ] {
                    if !value.is_empty() {
                        preset.insert(key.into(), value.into());
                    }
                }
                Ok(preset)
            })
            .collect()
    }
}

/// The vendor's profile, of which only the printer models are kept, as their
/// model files would have them.
fn models(reader: &mut Reader) -> Result<Vec<Map<String, Value>>, OpcError> {
    let mut models = Vec::new();
    let vendors = reader.count(8)?;
    for _ in 0..vendors {
        let _key = reader.string()?;
        // name, id, version and two addresses
        for _ in 0..5 {
            reader.string()?;
        }
        let count = reader.count(8)?;
        for _ in 0..count {
            let _id = reader.string()?;
            let name = reader.string()?;
            let model_id = reader.string()?;
            let _technology = reader.u8()?;
            let _family = reader.string()?;
            let _variants = reader.strings()?;
            let materials = reader.strings()?;
            let _unsupported_plates = reader.strings()?;
            // the bed's model and textures, and the hotend's model
            for _ in 0..9 {
                reader.string()?;
            }
            let mut model = Map::new();
            model.insert("type".into(), "machine_model".into());
            model.insert("name".into(), name.into());
            model.insert("model_id".into(), model_id.into());
            model.insert("default_materials".into(), materials.join(";").into());
            models.push(model);
        }
        let _default_filaments = reader.strings()?;
        let _default_sla_materials = reader.strings()?;
    }
    Ok(models)
}

/// The vendor's name and the profile version, from the head of the body.
fn stamps(reader: &mut Reader) -> Result<(String, String), OpcError> {
    let version = reader.u32()?;
    if version != VERSION {
        return Err(OpcError::Version(version));
    }
    Ok((reader.name()?, reader.name()?))
}

/// The presets packed in `file`.
pub fn decode(file: &[u8]) -> Result<Packed, OpcError> {
    let mut header = Reader {
        left: file,
        allowance: 0,
    };
    if header.u32().map_err(|_| OpcError::NotPacked)? != MAGIC {
        return Err(OpcError::NotPacked);
    }
    let version = header.u32().map_err(|_| OpcError::Damaged)?;
    if version != VERSION {
        return Err(OpcError::Version(version));
    }
    let length = header.u64().map_err(|_| OpcError::Damaged)?;
    let checksum = header.u32().map_err(|_| OpcError::Damaged)?;
    let body = &file[HEADER..];
    if length != body.len() as u64 || crc32fast::hash(body) != checksum {
        return Err(OpcError::Damaged);
    }

    let mut reader = Reader {
        left: body,
        allowance: body.len().saturating_mul(8).min(MAX_EXPANSION),
    };
    let (vendor, version) = stamps(&mut reader)?;
    let dictionary = Dictionary::read(&mut reader)?;
    let models = models(&mut reader)?;
    let processes = dictionary.entries(&mut reader, "process")?;
    let filaments = dictionary.entries(&mut reader, "filament")?;
    let mut machines = dictionary.entries(&mut reader, "machine")?;
    let _parse_errors = reader.u64()?;
    if !reader.left.is_empty() {
        return Err(OpcError::Malformed("bytes follow the presets"));
    }
    machines.extend(models);
    Ok(Packed {
        vendor,
        version,
        processes,
        filaments,
        machines,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// A packed file being put together.
    #[derive(Default)]
    pub(crate) struct Bytes(Vec<u8>);

    impl Bytes {
        fn raw(mut self, bytes: &[u8]) -> Bytes {
            self.0.extend_from_slice(bytes);
            self
        }
        fn u8(self, v: u8) -> Bytes {
            self.raw(&[v])
        }
        fn u16(self, v: u16) -> Bytes {
            self.raw(&v.to_le_bytes())
        }
        fn u32(self, v: u32) -> Bytes {
            self.raw(&v.to_le_bytes())
        }
        fn u64(self, v: u64) -> Bytes {
            self.raw(&v.to_le_bytes())
        }
        fn i32(self, v: i32) -> Bytes {
            self.raw(&v.to_le_bytes())
        }
        fn f64(self, v: f64) -> Bytes {
            self.raw(&v.to_le_bytes())
        }
        fn string(self, v: &str) -> Bytes {
            self.u64(v.len() as u64).raw(v.as_bytes())
        }
        fn strings(self, v: &[&str]) -> Bytes {
            v.iter().fold(self.u64(v.len() as u64), |b, s| b.string(s))
        }
        /// The body behind its header.
        pub(crate) fn file(&self) -> Vec<u8> {
            Bytes::default()
                .u32(MAGIC)
                .u32(VERSION)
                .u64(self.0.len() as u64)
                .u32(crc32fast::hash(&self.0))
                .raw(&self.0)
                .0
        }
    }

    /// Every type of option there is, by the key that names it here.
    const OPTIONS: [(&str, u16); 21] = [
        ("float", 1),
        ("int", 2),
        ("string", 3),
        ("percent", 4),
        ("float_or_percent", 5),
        ("point", 6),
        ("point3", 7),
        ("bool", 8),
        ("enum", 9),
        ("floats", 0x4001),
        ("ints", 0x4002),
        ("strings", 0x4003),
        ("percents", 0x4004),
        ("floats_or_percents", 0x4005),
        ("points", 0x4006),
        ("bools", 0x4008),
        ("enums", 0x4009),
        ("points_groups", 0x400a),
        ("ints_groups", 0x400b),
        ("unknown", 99),
        ("print_host", 3),
    ];

    /// A file with one vendor, one model and one preset of each kind, the
    /// printer preset holding `config` (an option count and the options).
    pub(crate) fn packed(config: Bytes) -> Bytes {
        let keys: Vec<&str> = OPTIONS.iter().map(|(key, _)| *key).collect();
        let mut body = Bytes::default()
            .u32(VERSION)
            .string("Acme")
            .string("1.2.0.3")
            .strings(&keys)
            .u64(OPTIONS.len() as u64);
        for (_, of) in OPTIONS {
            body = body.u16(of);
        }
        body = body.strings(&["", "Cool Plate"]);
        // the vendor map
        body = body.u64(1).string("Acme");
        for text in ["Acme", "Acme", "1.2.3", "", ""] {
            body = body.string(text);
        }
        body = body.u64(1);
        for text in ["One", "Acme One", "M1"] {
            body = body.string(text);
        }
        body = body.u8(0).string("").strings(&["0.4"]);
        body = body.strings(&["PLA A", "PLA B"]).strings(&[]);
        for _ in 0..9 {
            body = body.string("");
        }
        body = body.strings(&[]).strings(&[]);
        for name in ["fine", "pla"] {
            body = body.u32(1).string(name).string("sub").u32(0);
            body = body.string("").strings(&[]).string("");
            body = body.string("true").string("").string("").strings(&[]);
        }
        body = body
            .u32(1)
            .string("Acme One 0.4")
            .string("sub")
            .raw(&config.0);
        body = body.string("base").strings(&["extra"]).string("about");
        body = body
            .string("true")
            .string("S1")
            .string("F1")
            .strings(&["Old", "Older"]);
        body.u64(0)
    }

    fn at(key: &str) -> u16 {
        OPTIONS.iter().position(|(k, _)| *k == key).unwrap() as u16
    }

    /// A printer preset's options: one string.
    pub(crate) fn one_string(key: &str, value: &str) -> Bytes {
        Bytes::default().u32(1).u16(at(key)).string(value)
    }

    pub(crate) fn options() -> Bytes {
        let key = |b: Bytes, name: &str| b.u16(at(name));
        let mut b = Bytes::default().u32(19);
        b = key(b, "float").f64(0.42);
        b = key(b, "int").i32(-3);
        b = key(b, "string").string("G28\nG1");
        b = key(b, "percent").f64(15.0);
        b = key(b, "float_or_percent").f64(50.0).u8(1);
        b = key(b, "point").f64(1.0).f64(2.5);
        b = key(b, "point3").f64(1.0).f64(2.0).f64(3.0);
        b = key(b, "bool").u8(1);
        b = key(b, "enum").u32(1).u16(1);
        b = key(b, "floats").u64(2).f64(0.4).f64(f64::NAN);
        b = key(b, "ints").u64(2).i32(7).i32(i32::MAX);
        b = key(b, "strings").strings(&["a;b", ""]);
        b = key(b, "percents").u64(2).f64(98.0).f64(f64::NAN);
        b = key(b, "floats_or_percents")
            .u64(2)
            .f64(1.5)
            .u8(0)
            .f64(5.0)
            .u8(1);
        b = key(b, "points")
            .u64(2)
            .f64(-150.0)
            .f64(0.0)
            .f64(150.0)
            .f64(300.0);
        b = key(b, "bools").u64(3).u8(0).u8(1).u8(255);
        b = key(b, "enums").u32(2).u16(1).u16(0).i32(i32::MAX);
        b = key(b, "points_groups")
            .u64(1)
            .u64(2)
            .f64(0.0)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0);
        key(b, "ints_groups").u64(2).u64(2).i32(1).i32(2).u64(0)
    }

    #[test]
    fn a_packed_vendor_reads_as_its_json_would() {
        let packed = decode(&packed(options()).file()).unwrap();
        assert_eq!(packed.vendor, "Acme");
        assert_eq!(packed.version, "1.2.0.3");
        assert_eq!(packed.processes[0]["name"], "fine");
        assert_eq!(packed.processes[0]["type"], "process");
        assert_eq!(packed.filaments[0]["name"], "pla");
        assert_eq!(
            Value::Object(packed.machines[0].clone()),
            json!({
                "name": "Acme One 0.4", "type": "machine", "inherits": "base",
                "include": ["extra"], "instantiation": "true", "setting_id": "S1",
                "filament_id": "F1", "renamed_from": "Old;Older",
                "float": "0.42", "int": "-3", "string": "G28\nG1", "percent": "15%",
                "float_or_percent": "50%", "point": "1,2.5", "point3": "1,2,3",
                "bool": "1", "enum": "Cool Plate", "floats": ["0.4", "nil"],
                "ints": ["7", "nil"], "strings": ["a;b", ""], "percents": ["98%", "nil"],
                "floats_or_percents": ["1.5", "5%"], "points": ["-150x0", "150x300"],
                "bools": ["0", "1", "nil"], "enums": ["Cool Plate", "nil"],
                "points_groups": ["0x1,2x3"], "ints_groups": ["1,2", ""],
            })
        );
        assert_eq!(
            Value::Object(packed.machines[1].clone()),
            json!({"type": "machine_model", "name": "Acme One", "model_id": "M1",
                   "default_materials": "PLA A;PLA B"})
        );
    }

    /// A name a preset holds costs two bytes in the file and its length out
    /// of it.
    #[test]
    fn a_dictionary_that_expands_too_far_is_an_error() {
        let long = "n".repeat(MAX_NAME);
        let times = 10_000;
        let mut body = Bytes::default()
            .u32(VERSION)
            .string("Acme")
            .string("1.0")
            .strings(&["bed"])
            .u64(1)
            .u16(kind::VECTOR + kind::ENUM)
            .strings(&["", &long])
            .u64(0)
            .u32(0)
            .u32(0)
            .u32(1)
            .string("p")
            .string("sub")
            .u32(1)
            .u16(0)
            .u32(times);
        for _ in 0..times {
            body = body.u16(1);
        }
        body = body.string("").strings(&[]).string("");
        body = body
            .string("true")
            .string("")
            .string("")
            .strings(&[])
            .u64(0);
        assert_eq!(
            decode(&body.file()),
            Err(OpcError::Malformed("the dictionary expands too far"))
        );
    }

    #[test]
    fn a_file_that_is_not_whole_or_not_known_is_an_error() {
        let good = packed(options()).file();
        let with = |at: usize, byte: u8| {
            let mut bad = good.clone();
            bad[at] = byte;
            decode(&bad)
        };
        assert_eq!(decode(b"{}"), Err(OpcError::NotPacked));
        assert_eq!(with(0, 0), Err(OpcError::NotPacked));
        assert_eq!(with(4, 3), Err(OpcError::Version(3)));
        assert_eq!(with(HEADER + 30, 0xff), Err(OpcError::Damaged));
        assert_eq!(decode(&good[..good.len() - 1]), Err(OpcError::Damaged));
        assert_eq!(
            decode(&[good.clone(), vec![0]].concat()),
            Err(OpcError::Damaged)
        );
        // a body of another version behind a header of this one
        let mut other = packed(options()).0;
        other[0] = 9;
        assert_eq!(decode(&Bytes(other).file()), Err(OpcError::Version(9)));
    }

    #[test]
    fn a_body_cut_or_changed_anywhere_never_panics() {
        let body = packed(options()).0;
        for length in 0..body.len() {
            let cut = Bytes(body[..length].to_vec()).file();
            assert!(decode(&cut).is_err(), "cut at {length}");
        }
        for at in 0..body.len() {
            for byte in [0x00, 0x7f, 0xff] {
                let mut changed = body.clone();
                changed[at] = byte;
                let _ = decode(&Bytes(changed).file());
            }
        }
        // bytes after the presets
        let long = Bytes(body).u8(0).file();
        assert!(decode(&long).is_err());
    }

    #[test]
    fn a_count_larger_than_the_file_is_an_error_before_anything_is_made_for_it() {
        for huge in [u64::MAX, u64::MAX / 8, 1 << 40] {
            let body = Bytes::default()
                .u32(VERSION)
                .string("Acme")
                .string("1")
                .u64(huge);
            assert!(matches!(decode(&body.file()), Err(OpcError::Malformed(_))));
        }
        // an option count in a preset
        let config = Bytes::default().u32(u32::MAX);
        assert!(matches!(
            decode(&packed(config).file()),
            Err(OpcError::Malformed(_))
        ));
        let name = "k".repeat(MAX_NAME + 1);
        let body = Bytes::default()
            .u32(VERSION)
            .string("Acme")
            .string("1")
            .strings(&[&name]);
        assert_eq!(
            decode(&body.file()),
            Err(OpcError::Malformed("a name is too long"))
        );
    }

    #[test]
    fn an_option_that_cannot_be_read_is_an_error() {
        let key = |name| Bytes::default().u32(1).u16(at(name));
        for config in [
            key("unknown").u8(0),
            key("enum").u32(2).u16(1).u16(1),
            key("enum").u32(1).u16(7),
            Bytes::default().u32(1).u16(500).u8(0),
        ] {
            assert!(matches!(
                decode(&packed(config).file()),
                Err(OpcError::Malformed(_))
            ));
        }
    }

    #[test]
    #[ignore = "needs an installed OrcaSlicer"]
    fn every_installed_packed_vendor_decodes() {
        let home = std::env::var_os("HOME").expect("HOME");
        let system = std::path::Path::new(&home).join(".config/OrcaSlicer/system");
        let mut found = 0;
        for entry in std::fs::read_dir(&system).expect("OrcaSlicer's system presets") {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "opc") {
                let packed = decode(&std::fs::read(&path).unwrap())
                    .unwrap_or_else(|failed| panic!("{}: {failed}", path.display()));
                assert!(
                    !packed.machines.is_empty() || !packed.filaments.is_empty(),
                    "{}",
                    path.display()
                );
                found += 1;
            }
        }
        assert!(found > 0, "no packed vendor in {}", system.display());
    }

    #[test]
    fn numbers_read_as_the_slicer_writes_them() {
        for (value, written) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (0.42, "0.42"),
            (-12.5, "-12.5"),
            (300.0, "300"),
            (100000.0, "100000"),
            (1000000.0, "1e+06"),
            (123456.7, "123457"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (0.1 + 0.2, "0.3"),
            (999999.9, "1e+06"),
        ] {
            assert_eq!(number(value), written, "{value}");
        }
    }

    /// Every difference between each installed packed vendor and the JSON it
    /// was packed from, under the folder `ORCA_PROFILES` names
    /// (`resources/profiles` of OrcaSlicer's source). Printed, one line per
    /// kind of difference and option.
    #[test]
    #[ignore = "needs an installed OrcaSlicer and its profiles' source"]
    fn packed_vendors_against_their_json() {
        use std::collections::BTreeMap;
        let home = std::env::var_os("HOME").expect("HOME");
        let system = std::path::Path::new(&home).join(".config/OrcaSlicer/system");
        let source = std::env::var_os("ORCA_PROFILES").expect("ORCA_PROFILES");
        let source = std::path::PathBuf::from(source);
        fn files(folder: &std::path::Path, into: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    files(&path, into);
                } else if path.extension().is_some_and(|e| e == "json") {
                    into.push(path);
                }
            }
        }
        // one spelling for a lone value and a list of it, and for numbers
        fn items(value: &Value) -> Vec<String> {
            let text = |v: &Value| {
                let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                match text.parse::<f64>() {
                    Ok(n) => number(n),
                    Err(_) => match text.strip_suffix('%').map(str::parse::<f64>) {
                        Some(Ok(n)) => percent(n),
                        _ => text,
                    },
                }
            };
            match value {
                Value::Array(all) => all.iter().map(text).collect(),
                one => vec![text(one)],
            }
        }
        // the same value, spelled as the option's type spells it
        fn respelled(json: &Value, packed: &Value) -> bool {
            let plain = |value: &Value| {
                let text = items(value).join(",").replace("\\n", "\n").replace('"', "");
                text.split([',', ';'])
                    .map(|item| item.trim().trim_end_matches('%'))
                    .map(|item| item.parse::<f64>().map_or_else(|_| item.into(), number))
                    .collect::<Vec<String>>()
            };
            plain(json) == plain(packed)
        }
        for vendor in std::env::var("ORCA_VENDORS")
            .unwrap_or_else(|_| "Voron,Creality".into())
            .split(',')
        {
            let packed = decode(&std::fs::read(system.join(format!("{vendor}.opc"))).unwrap());
            let packed = packed.unwrap();
            let mut originals = Vec::new();
            files(&source.join(vendor), &mut originals);
            let mut originals: BTreeMap<(String, String), Map<String, Value>> = originals
                .iter()
                .filter_map(|path| {
                    let file: Map<String, Value> =
                        serde_json::from_slice(&std::fs::read(path).unwrap()).ok()?;
                    let folder = path.strip_prefix(source.join(vendor)).ok()?;
                    let folder = folder.iter().next()?.to_str()?.to_string();
                    let name = file.get("name")?.as_str()?.to_string();
                    Some(((folder, name), file))
                })
                .collect();
            let mut differences: BTreeMap<String, (usize, String)> = BTreeMap::new();
            let mut note = |kind: String, example: String| {
                differences.entry(kind).or_insert((0, example)).0 += 1;
            };
            let mut compared = 0;
            for (folder, presets) in [
                ("process", &packed.processes),
                ("filament", &packed.filaments),
                ("machine", &packed.machines),
            ] {
                for preset in presets {
                    if preset["type"] == "machine_model" {
                        continue;
                    }
                    let name = preset["name"].as_str().unwrap().to_string();
                    let Some(original) = originals.remove(&(folder.into(), name.clone())) else {
                        note("preset with no JSON".into(), name);
                        continue;
                    };
                    compared += 1;
                    for (key, value) in &original {
                        match preset.get(key) {
                            None => {
                                note(format!("only in JSON: {key}"), format!("{name}: {value}"))
                            }
                            Some(packed) if items(packed) != items(value) => note(
                                if respelled(value, packed) {
                                    format!("respelled: {key}")
                                } else {
                                    format!("differs: {key}")
                                },
                                format!("{name}: JSON {value} packed {packed}"),
                            ),
                            Some(_) => {}
                        }
                    }
                    for (key, value) in preset {
                        if !original.contains_key(key) {
                            note(format!("only packed: {key}"), format!("{name}: {value}"));
                        }
                    }
                }
            }
            println!("== {vendor}: {compared} presets compared");
            for (kind, (count, example)) in differences {
                let example: String = example.chars().take(220).collect();
                println!("{kind} [{count}] e.g. {example}");
            }
            for ((folder, name), file) in originals {
                if file.get("type").and_then(Value::as_str) != Some("machine_model") {
                    println!("JSON not packed: {folder}/{name}");
                }
            }
        }
    }
}
