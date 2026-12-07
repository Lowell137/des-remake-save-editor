//! The Rust port of `main.py`.
//!
//! Byte-identical port of the save-file parser. Every public function takes the
//! JSON transport of its Python arguments and returns the JSON transport of its
//! result: `{"$bytes": [...]}` for byte buffers, `{"$tuple": [...]}` for tuples,
//! `{"$object": Name, "attrs": {...}}` for the editor's record classes, and the
//! `{"$dict": [[k, v], ...]}` marker for dicts with non-string keys.
//!
//! Invalid inputs are reported as errors. The PyO3 layer turns an error into a
//! Python exception; the recorded contract only requires that an error happens.

#![forbid(unsafe_code)]

use serde_json::{Map, Value, json};
use std::collections::HashMap;

const FIELD_SIZE: usize = 9;
const FIELD_TYPE_UINT: u8 = 0x08;
const FIELD_TYPE_INT: u8 = 0x04;
const FIELD_TYPE_U8: u8 = 0x0C;
const FIELD_TYPE_STRING: u8 = 0x0D;
const FIELD_TYPE_FLOAT: u8 = 0x0A;
const FIELD_TYPE_VARINT: u8 = 0x0E;
const FIELD_TYPE_U8_B: u8 = 0x02;

const INV_REC_SIZE: usize = 8 * FIELD_SIZE;
const INV_FIELDS: [&str; 8] = [
    "Index",
    "Type",
    "EquipId",
    "Quantity",
    "VariationId",
    "DisplayId",
    "Durability_Current",
    "Durability_AccumulatedHits",
];
const BOX_MAX_QUANTITY: i128 = 0x3FF;
const ITEM_TYPE_WEAPON: u32 = 0x0000_0000;
const ITEM_TYPE_ARMOR: u32 = 0x1000_0000;
const ITEM_TYPE_RING: u32 = 0x2000_0000;
const ITEM_TYPE_GOOD: u32 = 0x4000_0000;
const MAGIC_LEARNED_BIT: i128 = 0x2;
const MAGIC_SELECTED_KEY: u32 = 0xC37E_AA59;
const CHAR_TENDENCY_BLACK_WHITE: u32 = 0xCD98_E106;
const CHAR_TENDENCY_LEFT_RIGHT: u32 = 0x8020_5423;
const WORLD_COUNT: usize = 7;

// (name, key, type) from `CHAR_FIELD_KEYS`, in declaration order.
const CHAR_FIELDS: [(&str, u32, u8); 22] = [
    ("Vitality", 0xF059_AB80, FIELD_TYPE_UINT),
    ("Intelligence", 0x1479_5A91, FIELD_TYPE_UINT),
    ("Endurance", 0xD02F_D40F, FIELD_TYPE_UINT),
    ("Strength", 0x5078_FC63, FIELD_TYPE_UINT),
    ("Dexterity", 0xA144_D982, FIELD_TYPE_UINT),
    ("Magic", 0xB06E_4ED9, FIELD_TYPE_UINT),
    ("Faith", 0xD6A7_2566, FIELD_TYPE_UINT),
    ("Luck", 0x7B66_4AD3, FIELD_TYPE_UINT),
    ("souls", 0x76FD_62AF, FIELD_TYPE_UINT),
    ("hp_0", 0xEC50_6126, FIELD_TYPE_UINT),
    ("hp_1", 0x8B49_9D3C, FIELD_TYPE_UINT),
    ("hp_2", 0x72FD_BAEA, FIELD_TYPE_UINT),
    ("mp_0", 0xFA49_BB6B, FIELD_TYPE_UINT),
    ("mp_1", 0x9941_6481, FIELD_TYPE_UINT),
    ("mp_2", 0x310A_1EF7, FIELD_TYPE_UINT),
    ("st_0", 0xF68A_5C75, FIELD_TYPE_UINT),
    ("st_1", 0x8D63_E3DF, FIELD_TYPE_UINT),
    ("st_2", 0x1D10_0FA9, FIELD_TYPE_UINT),
    ("class", 0x45B5_4344, FIELD_TYPE_UINT),
    ("gender_0", 0xDF23_6D58, FIELD_TYPE_U8),
    ("gender_1", 0xA3C2_D71A, FIELD_TYPE_U8),
    ("player_name", 0x324F_EFCE, FIELD_TYPE_STRING),
];

const BLOB_KEYS: [u32; 10] = [
    0x522A_D995,
    0x0AF4_946A,
    0x78A5_C2D7,
    0xB98A_1BFF,
    0xE56C_5A97,
    0x2B87_B29A,
    0x94A8_D348,
    0x6D87_F588,
    0xFB0F_AEB2, // Kyty PS5 POSITION
    0x7392_73B8, // Kyty PS5 ROTATION
];

/// `main.py` CLASS_MAP (spelling kept: "Theif").
pub const CLASS_MAP: [(u32, &str); 10] = [
    (0, "Soldier"),
    (1, "Knight"),
    (2, "Hunter"),
    (3, "Priest"),
    (4, "Magician"),
    (5, "Wanderer"),
    (6, "Barbarian"),
    (7, "Theif"),
    (8, "Temple Knight"),
    (9, "Royalty"),
];

// ---------------------------------------------------------------------------
// Small conversion helpers. A Python failure of any kind is reported as an
// error; the bindings give it the right exception type.
// ---------------------------------------------------------------------------

fn fail<T>(what: &str) -> Result<T, String> {
    Err(format!("TypeError: {what}"))
}

fn value_error<T>(what: &str) -> Result<T, String> {
    Err(format!("ValueError: {what}"))
}

fn as_bytes(v: &Value) -> Result<Vec<u8>, String> {
    match v {
        Value::Object(o) if o.len() == 1 => match o.get("$bytes") {
            Some(Value::Array(a)) => a
                .iter()
                .map(|x| {
                    let n = x
                        .as_u64()
                        .ok_or_else(|| "TypeError: invalid byte in $bytes".to_string())?;
                    u8::try_from(n).map_err(|_| "TypeError: byte out of range".to_string())
                })
                .collect(),
            _ => fail("expected bytes"),
        },
        _ => fail("expected bytes"),
    }
}

fn maybe_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Object(o) if o.len() == 1 => match o.get("$bytes") {
            Some(Value::Array(a)) => {
                Some(a.iter().map(|x| x.as_u64().unwrap_or(0) as u8).collect())
            }
            _ => None,
        },
        _ => None,
    }
}

/// Python's `bytearray(x)`: a buffer, an iterable of ints, or an int length.
fn bytearray_of(v: &Value) -> Result<Vec<u8>, String> {
    if let Some(b) = maybe_bytes(v) {
        return Ok(b);
    }
    match v {
        Value::Array(a) => a
            .iter()
            .map(|x| {
                let n = as_i128(x)?;
                u8::try_from(n).map_err(|_| "ValueError: byte must be in range(0, 256)".into())
            })
            .collect(),
        // `bytearray({})` is empty; a non-empty dict iterates its (string) keys.
        Value::Object(o) if o.is_empty() => Ok(Vec::new()),
        Value::Bool(b) => Ok(vec![0; *b as usize]),
        Value::Number(n) => {
            let len = n
                .as_i64()
                .ok_or_else(|| "TypeError: cannot convert to bytearray".to_string())?;
            if len < 0 {
                return fail("negative bytearray length");
            }
            Ok(vec![0; len as usize])
        }
        _ => fail("cannot build bytearray from this value"),
    }
}

fn as_i128(v: &Value) -> Result<i128, String> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i as i128)
            } else if let Some(u) = n.as_u64() {
                Ok(u as i128)
            } else {
                fail("expected an integer")
            }
        }
        Value::Bool(b) => Ok(*b as i128),
        Value::Object(o) if o.len() == 1 && o.contains_key("$int") => o
            .get("$int")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i128>().ok())
            .ok_or_else(|| "TypeError: invalid $int marker".to_string()),
        _ => fail("expected an integer"),
    }
}

fn as_f64(v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| "TypeError: expected a number".into()),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Object(o) if o.len() == 1 => {
            if let Some(s) = o.get("$int").and_then(Value::as_str) {
                return s.parse::<f64>().map_err(|_| "TypeError: bad $int".into());
            }
            if let Some(s) = o.get("$float").and_then(Value::as_str) {
                return s.parse::<f64>().map_err(|_| "TypeError: bad $float".into());
            }
            match o.get("$num").and_then(Value::as_str) {
                Some("NaN") => Ok(f64::NAN),
                Some("Infinity") => Ok(f64::INFINITY),
                Some("-Infinity") => Ok(f64::NEG_INFINITY),
                Some("-0") => Ok(-0.0),
                _ => fail("expected a number"),
            }
        }
        _ => fail("expected a number"),
    }
}

fn as_str(v: &Value) -> Result<&str, String> {
    v.as_str().ok_or_else(|| "TypeError: expected str".into())
}

fn is_nullish(v: &Option<Value>) -> bool {
    match v {
        None => true,
        Some(Value::Null) => true,
        Some(Value::Object(o)) => o.len() == 1 && o.get("$undefined") == Some(&Value::Bool(true)),
        _ => false,
    }
}

fn as_array(v: &Value) -> Result<&[Value], String> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "TypeError: expected a list".into())
}

/// Python's `for x in value`: lists give elements, dicts give keys, strings
/// give one-character strings. Other values are not iterable.
fn iter_python(v: &Value) -> Result<Vec<Value>, String> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::Object(o) => Ok(o.keys().map(|k| Value::String(k.clone())).collect()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        _ => fail("object is not iterable"),
    }
}

/// Python `repr` for the JSON values that can reach a formatted field name.
fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => (if *b { "True" } else { "False" }).into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) if o.len() == 1 && o.contains_key("$bytes") => {
            let b = maybe_bytes(v).unwrap_or_default();
            format!("b'{}'", b.iter().map(|x| *x as char).collect::<String>())
        }
        Value::Object(o) if o.len() == 1 && o.contains_key("$int") => {
            o.get("$int").and_then(Value::as_str).unwrap_or("0").into()
        }
        Value::Object(o) if o.len() == 1 && o.contains_key("$tuple") => {
            let a = o
                .get("$tuple")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut s = a.iter().map(py_repr).collect::<Vec<_>>().join(", ");
            if a.len() == 1 {
                s.push(',');
            }
            format!("({s})")
        }
        Value::Object(o) => {
            let mut parts = Vec::new();
            for (k, val) in o {
                parts.push(format!("'{}': {}", k.replace('\'', "\\'"), py_repr(val)));
            }
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// Python `str` (f-string default) for a formatted field name.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => py_repr(v),
    }
}

// ---------------------------------------------------------------------------
// Numeric / byte primitives
// ---------------------------------------------------------------------------

fn fnv1a32(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in data {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

/// FNV-1a32 over `name.upper()`, matching Python's `str.upper()` before ASCII
/// encoding. Rust's `char::to_uppercase` performs the same full Unicode mapping
/// (e.g. `ß` -> `SS`, `ı` -> `I`); non-ASCII leftovers are rejected like
/// Python's `encode('ascii')`.
fn ds_key_str(name: &str) -> Result<u32, String> {
    let upper = name.to_uppercase();
    if !upper.is_ascii() {
        return fail("'ascii' codec can't encode character");
    }
    Ok(fnv1a32(upper.as_bytes()))
}

fn bytes_json(bytes: &[u8]) -> Value {
    json!({ "$bytes": bytes })
}

fn read_u8(data: &[u8], off: usize) -> Result<u8, String> {
    data.get(off)
        .copied()
        .ok_or_else(|| "IndexError: index out of range".into())
}

fn read_u16(data: &[u8], off: usize) -> Result<u16, String> {
    let s = data
        .get(off..off + 2)
        .ok_or_else(|| "struct.error: unpack requires a buffer of 2 bytes".to_string())?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let s = data
        .get(off..off + 4)
        .ok_or_else(|| "struct.error: unpack requires a buffer of 4 bytes".to_string())?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn write_u8(data: &mut [u8], off: usize, v: u8) -> Result<(), String> {
    let slot = data
        .get_mut(off)
        .ok_or_else(|| "struct.error: offset out of range".to_string())?;
    *slot = v;
    Ok(())
}

fn write_u16(data: &mut [u8], off: usize, v: u16) -> Result<(), String> {
    let s = data
        .get_mut(off..off + 2)
        .ok_or_else(|| "struct.error: offset out of range".to_string())?;
    s.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn write_u32(data: &mut [u8], off: usize, v: u32) -> Result<(), String> {
    let s = data
        .get_mut(off..off + 4)
        .ok_or_else(|| "struct.error: offset out of range".to_string())?;
    s.copy_from_slice(&v.to_le_bytes());
    Ok(())
}

/// `bytearray.find` of a raw byte pattern; -1 when absent.
fn find_sub(data: &[u8], needle: &[u8], start: i64) -> i64 {
    let n = data.len() as i64;
    let mut from = if start < 0 { n + start } else { start };
    if from < 0 {
        from = 0;
    }
    if from > n || needle.is_empty() {
        return if needle.is_empty() { from.min(n) } else { -1 };
    }
    let from = from as usize;
    data[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| (i + from) as i64)
        .unwrap_or(-1)
}

fn char_field(name: &str) -> Option<(u32, u8)> {
    CHAR_FIELDS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, k, t)| (*k, *t))
}

fn find_value_off_bytes(data: &[u8], name: &str) -> Result<usize, String> {
    let (key, ftype) = char_field(name).ok_or_else(|| format!("KeyError: '{name}'"))?;
    let mut pat = key.to_le_bytes().to_vec();
    pat.push(ftype);
    let off = find_sub(data, &pat, 0);
    if off < 0 {
        return value_error(&format!("field {name} ({key:08X}) not found in save"));
    }
    Ok((off + 5) as usize)
}

// ---------------------------------------------------------------------------
// Field stream walker
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
enum FVal {
    Int(u128),
    Float(f32),
    Bytes(Vec<u8>),
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct Field {
    off: usize,
    key: u32,
    ftype: u8,
    value: FVal,
    size: usize,
}

fn fixed_size(ftype: u8) -> Option<usize> {
    match ftype {
        0x02 | 0x06 | 0x0C => Some(1),
        0x03 => Some(2),
        0x04 | 0x08 | 0x0A => Some(4),
        0x0F => Some(16),
        _ => None,
    }
}

fn read_varint(data: &[u8], mut p: usize) -> Result<(u128, usize), String> {
    let mut value: u128 = 0;
    let mut shift: u32 = 0;
    loop {
        let b = read_u8(data, p)?;
        p += 1;
        let part = ((b & 0x7F) as u128)
            .checked_shl(shift)
            .ok_or_else(|| "OverflowError: varint too long".to_string())?;
        value = value
            .checked_add(part)
            .ok_or_else(|| "OverflowError: varint overflow".to_string())?;
        shift += 7;
        if b < 0x80 {
            return Ok((value, p));
        }
    }
}

fn is_blob_key(key: u32) -> bool {
    BLOB_KEYS.contains(&key)
}

fn iter_fields(data: &[u8]) -> Result<Vec<Field>, String> {
    let mut out = Vec::new();
    let mut p = 0x10usize;
    while p + 5 <= data.len() {
        let key = read_u32(data, p)?;
        let ftype = read_u8(data, p + 4)?;
        let (value, size) = if let Some(n) = fixed_size(ftype) {
            let raw = data.get(p + 5..p + 5 + n).unwrap_or(&[]);
            if ftype == FIELD_TYPE_FLOAT {
                let mut b = [0u8; 4];
                b[..raw.len().min(4)].copy_from_slice(&raw[..raw.len().min(4)]);
                (FVal::Float(f32::from_le_bytes(b)), 5 + n)
            } else {
                let mut v: u128 = 0;
                for (i, &byte) in raw.iter().enumerate() {
                    v |= (byte as u128) << (8 * i);
                }
                (FVal::Int(v), 5 + n)
            }
        } else if ftype == FIELD_TYPE_STRING {
            let n = read_u8(data, p + 5)? as usize;
            let raw = data.get(p + 6..p + 6 + n).unwrap_or(&[]).to_vec();
            (FVal::Bytes(raw), 6 + n)
        } else if ftype == FIELD_TYPE_VARINT {
            let (value, mut q) = read_varint(data, p + 5)?;
            if is_blob_key(key) {
                let len =
                    usize::try_from(value).map_err(|_| "OverflowError: blob length".to_string())?;
                let raw = data.get(q..q + len).unwrap_or(&[]).to_vec();
                q += raw.len();
                let _ = value; // the LEB128 length is replaced by the blob bytes
                (FVal::Bytes(raw), q - p)
            } else {
                (FVal::Int(value), q - p)
            }
        } else {
            return value_error(&format!("unknown field type {ftype:#x} at {p:#x}"));
        };
        out.push(Field {
            off: p,
            key,
            ftype,
            value,
            size,
        });
        p += size;
    }
    Ok(out)
}

/// Non-byte data that Python can take `len()` of but cannot unpack: a short
/// object makes `iter_fields`'s loop never start, giving an empty field list.
fn fields_from_transport(v: &Value) -> Result<Option<Vec<Field>>, String> {
    if maybe_bytes(v).is_some() {
        return Ok(Some(iter_fields(&as_bytes(v)?)?));
    }
    let len = match v {
        Value::Array(a) => Some(a.len()),
        Value::String(s) => Some(s.chars().count()),
        Value::Object(o) => Some(o.len()),
        _ => None,
    };
    match len {
        Some(n) if n + 5 <= 0x10 => Ok(Some(Vec::new())),
        Some(_) => fail("a bytes-like object is required"),
        None => fail("object has no len()"),
    }
}

fn json_int_equals(v: &Value, n: u128) -> bool {
    match as_i128(v) {
        Ok(x) => (x >= 0) && (x as u128 == n),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// JSON resource tables
// ---------------------------------------------------------------------------

/// The `json/` tables, compiled into the binary so the app needs no files next
/// to it (Python read them from `json/` beside `main.py`).
fn embedded_json(name: &str) -> Option<&'static str> {
    Some(match name {
        "Weapons.json" => include_str!("../../../json/Weapons.json"),
        "Armor.json" => include_str!("../../../json/Armor.json"),
        "Rings.json" => include_str!("../../../json/Rings.json"),
        "Items.json" => include_str!("../../../json/Items.json"),
        "spells.json" => include_str!("../../../json/spells.json"),
        "Hairstyles.json" => include_str!("../../../json/Hairstyles.json"),
        _ => return None,
    })
}

fn load_json(name: &str) -> Result<Value, String> {
    let text = embedded_json(name).ok_or_else(|| "TypeError: file not found".to_string())?;
    serde_json::from_str(text).map_err(|_| "TypeError: invalid json file".to_string())
}

fn spells_by_id() -> Result<HashMap<u32, String>, String> {
    let obj = load_json("spells.json")?;
    let mut out = HashMap::new();
    if let Some(map) = obj.as_object() {
        for (name, id) in map {
            if let Some(id) = id.as_u64() {
                out.insert(id as u32, name.clone());
            }
        }
    }
    Ok(out)
}

fn item_id(item_name: &str, item_type: &str) -> Result<u32, String> {
    let file = match item_type {
        "Weapon" => "Weapons.json",
        "Armor" => "Armor.json",
        "Good" => "Items.json",
        "Ring" => "Rings.json",
        _ => return value_error(&format!("type not known: {item_type}")),
    };
    let obj = load_json(file)?;
    match obj.get(item_name).and_then(Value::as_u64) {
        Some(id) => Ok(id as u32),
        None => value_error(&format!("item not found: {item_name}")),
    }
}

fn item_type_bits(item_type: &str) -> Result<u32, String> {
    match item_type {
        "Weapon" => Ok(ITEM_TYPE_WEAPON),
        "Armor" => Ok(ITEM_TYPE_ARMOR),
        "Ring" => Ok(ITEM_TYPE_RING),
        "Good" => Ok(ITEM_TYPE_GOOD),
        _ => fail("unknown item type"),
    }
}

fn make_field_bytes(name: &str, value: i128, ftype: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(FIELD_SIZE);
    out.extend_from_slice(&ds_key_str(name)?.to_le_bytes());
    out.push(ftype);
    out.extend_from_slice(&(value as u32).to_le_bytes());
    Ok(out)
}

// ---------------------------------------------------------------------------
// Inventory / storage record helpers
// ---------------------------------------------------------------------------

fn inv_field_name_str(i: i128, field: &str) -> String {
    format!("Equipment_Inventory{i:02}_{field}")
}

fn box_field_name_str(i: i128, field: &str) -> String {
    format!("Equipment_StorageBox{i:02}_{field}")
}

#[derive(Clone, Debug, Default)]
struct InvItem {
    slot: u32,
    item_type: u32,
    item_id: u32,
    quantity: u32,
    variation_id: u32,
    display_id: u32,
    durability: u32,
    durability_hits: u32,
    offset: usize,
    name_index: usize,
    size: usize,
}

impl InvItem {
    fn sort_id(&self) -> u32 {
        self.display_id >> 16
    }
    fn to_json(&self) -> Value {
        json!({
            "$object": "INVENTORY",
            "attrs": {
                "slot": self.slot,
                "item_type": self.item_type,
                "item_id": self.item_id,
                "quantity": self.quantity,
                "variation_id": self.variation_id,
                "display_id": self.display_id,
                "durability": self.durability,
                "durability_hits": self.durability_hits,
                "offset": self.offset,
                "name_index": self.name_index,
                "size": self.size,
            }
        })
    }
    fn from_json(v: &Value) -> Result<Self, String> {
        let o = v
            .as_object()
            .and_then(|o| o.get("attrs"))
            .and_then(Value::as_object)
            .ok_or_else(|| "TypeError: not an INVENTORY object".to_string())?;
        let get = |k: &str| -> Result<u32, String> {
            o.get(k)
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .ok_or_else(|| format!("KeyError: {k}"))
        };
        Ok(Self {
            slot: get("slot")?,
            item_type: get("item_type")?,
            item_id: get("item_id")?,
            quantity: get("quantity")?,
            variation_id: get("variation_id")?,
            display_id: get("display_id")?,
            durability: get("durability")?,
            durability_hits: get("durability_hits")?,
            offset: o.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize,
            name_index: o.get("name_index").and_then(Value::as_u64).unwrap_or(0) as usize,
            size: o
                .get("size")
                .and_then(Value::as_u64)
                .unwrap_or(INV_REC_SIZE as u64) as usize,
        })
    }
    fn to_bytes(&self, name_index: usize) -> Result<Vec<u8>, String> {
        let vals = [
            self.slot,
            self.item_type,
            self.item_id,
            self.quantity,
            self.variation_id,
            self.display_id,
            self.durability,
            self.durability_hits,
        ];
        let mut out = Vec::with_capacity(INV_REC_SIZE);
        for (f, val) in INV_FIELDS.iter().zip(vals) {
            let t = if *f == "Quantity" {
                FIELD_TYPE_INT
            } else {
                FIELD_TYPE_UINT
            };
            out.extend_from_slice(&make_field_bytes(
                &inv_field_name_str(name_index as i128, f),
                val as i128,
                t,
            )?);
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, Default)]
struct StorageItem {
    slot: usize,
    item_type: u32,
    item_id: u32,
    display_id: u32,
    quantity: u32,
    durability: u32,
    durability_hits: u32,
    offset: usize,
}

impl StorageItem {
    fn sort_id(&self) -> u32 {
        self.display_id >> 16
    }
    fn to_json(&self) -> Value {
        json!({
            "$object": "STORAGE_ITEM",
            "attrs": {
                "slot": self.slot,
                "item_type": self.item_type,
                "item_id": self.item_id,
                "display_id": self.display_id,
                "quantity": self.quantity,
                "durability": self.durability,
                "durability_hits": self.durability_hits,
                "offset": self.offset,
            }
        })
    }
}

struct InvOff {
    start: usize,
    end: usize,
    counter: usize,
    count: u32,
}

fn get_inv_off_data(data: &[u8]) -> Result<InvOff, String> {
    let count_field = find_sub(
        data,
        &ds_key_str("Equipment_Inventory_Count")?.to_le_bytes(),
        0,
    );
    if count_field < 0 {
        return value_error("Equipment_Inventory_Count not found");
    }
    let count_field = count_field as usize;
    let counter = count_field + 5;
    let count = read_u32(data, counter)?;
    let start = count_field + FIELD_SIZE;
    let end = find_sub(
        data,
        &ds_key_str("Equipment_Slot00_InventoryId")?.to_le_bytes(),
        start as i64,
    );
    if end < 0 || !(end as usize - start).is_multiple_of(INV_REC_SIZE) {
        return value_error("inventory list end (Equipment_Slot00_InventoryId) not found");
    }
    Ok(InvOff {
        start,
        end: end as usize,
        counter,
        count,
    })
}

fn parse_inventory_data(data: &[u8]) -> Result<(Vec<InvItem>, InvOff), String> {
    let off = get_inv_off_data(data)?;
    let mut items = Vec::new();
    let mut n = 0usize;
    let mut pos = off.start;
    while pos < off.end {
        let mut vals = [0u32; 8];
        for (j, v) in vals.iter_mut().enumerate() {
            let fo = pos + j * FIELD_SIZE;
            *v = read_u32(data, fo + 5)?;
        }
        items.push(InvItem {
            slot: vals[0],
            item_type: vals[1],
            item_id: vals[2],
            quantity: vals[3],
            variation_id: vals[4],
            display_id: vals[5],
            durability: vals[6],
            durability_hits: vals[7],
            offset: pos,
            name_index: n,
            size: INV_REC_SIZE,
        });
        pos += INV_REC_SIZE;
        n += 1;
    }
    Ok((items, off))
}

fn write_inventory_data(data: &[u8], items: &mut [InvItem]) -> Result<Vec<u8>, String> {
    let off = get_inv_off_data(data)?;
    items.sort_by_key(|it| it.slot); // stable sort
    let mut seen = std::collections::HashSet::new();
    for it in items.iter() {
        if !seen.insert(it.slot) {
            return value_error("two inventory items use the same slot");
        }
    }
    let mut blob = Vec::with_capacity(items.len() * INV_REC_SIZE);
    for (n, it) in items.iter().enumerate() {
        blob.extend_from_slice(&it.to_bytes(n)?);
    }
    let mut out = data.to_vec();
    out.splice(off.start..off.end, blob);
    write_u32(&mut out, off.counter, items.len() as u32)?;
    Ok(out)
}

fn parse_storage_box_data(data: &[u8]) -> Result<(Vec<StorageItem>, i64), String> {
    let count_off = find_sub(
        data,
        &ds_key_str("Equipment_StorageBox_Count")?.to_le_bytes(),
        0,
    );
    if count_off < 0 {
        return Ok((Vec::new(), -1));
    }
    let count = read_u32(data, count_off as usize + 5)?;
    let mut values: HashMap<u32, u128> = HashMap::new();
    let mut offsets: HashMap<u32, usize> = HashMap::new();
    for f in iter_fields(data)? {
        values.insert(
            f.key,
            match f.value {
                FVal::Int(n) => n,
                _ => 0,
            },
        );
        offsets.entry(f.key).or_insert(f.off);
    }
    let mut items = Vec::new();
    for i in 0..count as usize {
        let get = |name: &str| -> Option<u128> {
            values
                .get(&ds_key_str(&box_field_name_str(i as i128, name)).ok()?)
                .copied()
        };
        let equip = match get("EquipTypeId") {
            Some(v) => v,
            None => continue,
        };
        let equip = equip as u32;
        let low = get("LowQuantity").unwrap_or(0) as u32;
        let high = get("HighQuantity").unwrap_or(0) as u32;
        let dur = match get("Durability") {
            Some(v) => v as u32,
            None => 0xFFFF_FFFF,
        };
        items.push(StorageItem {
            slot: i,
            item_type: equip & 0xF000_0000,
            item_id: equip & 0x0FFF_FFFF,
            display_id: get("DisplayId").unwrap_or(0) as u32,
            quantity: low | ((high & 3) << 8),
            durability: dur,
            durability_hits: get("Durability_AccumulatedHits").unwrap_or(0) as u32,
            offset: *offsets
                .get(&ds_key_str(&box_field_name_str(i as i128, "EquipTypeId"))?)
                .unwrap_or(&0),
        });
    }
    Ok((items, count_off))
}

fn states_map(states: &Value) -> Result<Vec<(u32, u128)>, String> {
    // Python dicts keyed by int cross as `{"$dict": [[k, v], ...]}`.
    if let Value::Object(o) = states {
        if o.len() == 1
            && let Some(pairs) = o.get("$dict").and_then(Value::as_array)
        {
            let mut out = Vec::new();
            for pair in pairs {
                let p = as_array(pair)?;
                if p.len() == 2 {
                    out.push((as_i128(&p[0])? as u32, as_i128(&p[1])? as u128));
                }
            }
            return Ok(out);
        }
        let mut out = Vec::new();
        for (k, v) in o {
            if let Ok(sid) = k.parse::<u32>() {
                out.push((sid, as_i128(v)? as u128));
            }
        }
        return Ok(out);
    }
    Ok(Vec::new())
}

fn states_to_json(states: &[(u32, u128)]) -> Value {
    if states.is_empty() {
        return json!({});
    }
    let pairs: Vec<Value> = states
        .iter()
        .map(|(sid, state)| json!([sid, state]))
        .collect();
    json!({ "$dict": pairs })
}

/// One entry of `new_states`, keeping the Python key's text so that malformed
/// (non-integer) keys still take the source's error paths.
struct StateEntry {
    sid: Option<u32>,
    key: String,
    state: u128,
}

/// Python `new_states.items()`. Non-dict inputs raise `AttributeError` in the
/// source; here they are rejected as errors (the binding maps them to Python).
fn state_entries(v: &Value) -> Result<Vec<StateEntry>, String> {
    let mut out = Vec::new();
    if let Value::Object(o) = v {
        if o.len() == 1 && o.contains_key("$dict") {
            let pairs: &[Value] = o
                .get("$dict")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for pair in pairs {
                let p = as_array(pair)?;
                if p.len() == 2 {
                    out.push(StateEntry {
                        sid: as_i128(&p[0]).ok().map(|x| x as u32),
                        key: py_str(&p[0]),
                        state: as_i128(&p[1])? as u128,
                    });
                }
            }
            return Ok(out);
        }
        for (k, val) in o {
            out.push(StateEntry {
                sid: k.parse::<u32>().ok(),
                key: k.clone(),
                state: as_i128(val)? as u128,
            });
        }
        return Ok(out);
    }
    fail("object has no attribute 'items'")
}

fn read_float_field(data: &[u8], key: u32) -> Result<f32, String> {
    let mut pat = key.to_le_bytes().to_vec();
    pat.push(FIELD_TYPE_FLOAT);
    let off = find_sub(data, &pat, 0);
    if off < 0 {
        return value_error(&format!("tendency field {key:08X} not found"));
    }
    let raw = data
        .get(off as usize + 5..off as usize + 9)
        .ok_or_else(|| "struct.error: buffer too small".to_string())?;
    Ok(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn write_float_field(data: &mut [u8], key: u32, value: f64) -> Result<(), String> {
    let mut pat = key.to_le_bytes().to_vec();
    pat.push(FIELD_TYPE_FLOAT);
    let off = find_sub(data, &pat, 0);
    if off < 0 {
        return value_error(&format!("tendency field {key:08X} not found"));
    }
    write_u32(data, off as usize + 5, (value as f32).to_bits())
}

fn tendency_key(world: usize, name: &str) -> Result<u32, String> {
    ds_key_str(&format!("Tendency_World{world:02}_{name}"))
}

// ===========================================================================
// Public port functions
// ===========================================================================

/// Port of `load_and_copy_json` (`main.py:50`).
pub fn load_and_copy_json(file_name: Value) -> Result<Value, String> {
    let name = as_str(&file_name)?;
    load_json(name)
}

/// Port of `write_value_at_offset` (`main.py:60`).
pub fn write_value_at_offset(
    data: Value,
    offset: Value,
    value: Value,
    byte_size: i64,
) -> Result<Value, String> {
    let mut out = as_bytes(&data)?;
    let off = as_i128(&offset)?;
    if off < 0 {
        return fail("negative offset");
    }
    let off = off as usize;
    let n = usize::try_from(byte_size).map_err(|_| "ValueError: negative length".to_string())?;
    let v = as_i128(&value)?;
    if v < 0 {
        return fail("can't convert negative int to unsigned");
    }
    let bytes = v.to_le_bytes();
    if n > bytes.len() {
        return fail("int too big to convert");
    }
    if off > out.len() {
        return fail("offset out of range");
    }
    let end = (off + n).min(out.len());
    out.splice(off..end, bytes[..n].iter().copied());
    Ok(bytes_json(&out))
}

/// Port of `ds_key` (`main.py:80`).
pub fn ds_key(name: String) -> Result<i64, String> {
    Ok(ds_key_str(&name)? as i64)
}

/// Port of `find_field` (`main.py:87`).
pub fn find_field(data: Value, name: Value, start: i64) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let name = as_str(&name)?;
    let key = ds_key_str(name)?;
    Ok(json!(find_sub(&data, &key.to_le_bytes(), start)))
}

/// Port of `read_field` (`main.py:92`).
pub fn read_field(data: Value, offset: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let off = as_i128(&offset)?;
    if off < 0 {
        return fail("negative offset");
    }
    let off = off as usize;
    let key = read_u32(&data, off)?;
    let ftype = read_u8(&data, off + 4)?;
    let value = read_u32(&data, off + 5)?;
    Ok(json!({ "$tuple": [key, ftype, value] }))
}

/// Port of `make_field` (`main.py:97`).
pub fn make_field(name: Value, value: Value, field_type: Option<Value>) -> Result<Value, String> {
    let name = as_str(&name)?;
    let value = as_i128(&value)?;
    let ftype = match field_type {
        None => FIELD_TYPE_UINT,
        Some(v) => {
            if is_nullish(&Some(v.clone())) {
                FIELD_TYPE_UINT
            } else {
                let n = as_i128(&v)?;
                u8::try_from(n)
                    .map_err(|_| "struct.error: uchar format requires 0 <= n <= 255".to_string())?
            }
        }
    };
    Ok(bytes_json(&make_field_bytes(name, value, ftype)?))
}

/// Port of `find_value_off` (`main.py:217`).
pub fn find_value_off(data: Value, name: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let name = as_str(&name)?;
    Ok(json!(find_value_off_bytes(&data, name)? as i64))
}

/// Port of `parse_save` (`main.py:226`).
pub fn parse_save(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let mut o: HashMap<&str, usize> = HashMap::new();
    for (name, _, _) in CHAR_FIELDS {
        o.insert(name, find_value_off_bytes(&data, name)?);
    }
    let inv_counter = find_sub(
        &data,
        &ds_key_str("Equipment_Inventory_Count")?.to_le_bytes(),
        0,
    ) + 5;

    let mut out = Map::new();
    fn put(
        out: &mut Map<String, Value>,
        o: &HashMap<&str, usize>,
        k: &str,
        name: &str,
    ) -> Result<(), String> {
        let off = *o.get(name).ok_or_else(|| format!("KeyError: {name}"))?;
        out.insert(k.to_string(), json!(off as i64));
        Ok(())
    }
    put(&mut out, &o, "Vitality_off", "Vitality")?;
    put(&mut out, &o, "Intelligence_off", "Intelligence")?;
    put(&mut out, &o, "Endurance_off", "Endurance")?;
    put(&mut out, &o, "Strength_off", "Strength")?;
    put(&mut out, &o, "Dexterity_off", "Dexterity")?;
    put(&mut out, &o, "Magic_off", "Magic")?;
    put(&mut out, &o, "Faith_off", "Faith")?;
    put(&mut out, &o, "Luck_off", "Luck")?;
    put(&mut out, &o, "souls_off", "souls")?;
    put(&mut out, &o, "player_name_size_off", "player_name")?;
    out.insert(
        "player_name_off".into(),
        json!((o["player_name"] + 1) as i64),
    );
    put(&mut out, &o, "hp_off_0", "hp_0")?;
    put(&mut out, &o, "hp_off_1", "hp_1")?;
    put(&mut out, &o, "hp_off_2", "hp_2")?;
    put(&mut out, &o, "mp_off_0", "mp_0")?;
    put(&mut out, &o, "mp_off_1", "mp_1")?;
    put(&mut out, &o, "mp_off_2", "mp_2")?;
    put(&mut out, &o, "st_off_0", "st_0")?;
    put(&mut out, &o, "st_off_1", "st_1")?;
    put(&mut out, &o, "st_off_2", "st_2")?;
    put(&mut out, &o, "class_off", "class")?;
    put(&mut out, &o, "gender_off_0", "gender_0")?;
    put(&mut out, &o, "gender_off_1", "gender_1")?;
    out.insert("inventory_counter_off".into(), json!(inv_counter));
    Ok(Value::Object(out))
}

/// Port of `inv_field_name` (`main.py:304`).
pub fn inv_field_name(i: Value, field: Value) -> Result<Value, String> {
    let n = as_i128(&i)?;
    Ok(Value::String(inv_field_name_str(n, &py_str(&field))))
}

/// Port of `get_inv_off` (`main.py:361`).
pub fn get_inv_off(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let off = get_inv_off_data(&data)?;
    Ok(json!({ "$tuple": [off.start, off.end, off.counter, off.count] }))
}

/// Port of `parse_inventory` (`main.py:385`).
pub fn parse_inventory(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let (items, _) = parse_inventory_data(&data)?;
    Ok(Value::Array(items.iter().map(InvItem::to_json).collect()))
}

/// Port of `write_inventory` (`main.py:394`).
pub fn write_inventory(data: Value, items: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let mut parsed: Vec<InvItem> = as_array(&items)?
        .iter()
        .map(InvItem::from_json)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(bytes_json(&write_inventory_data(&data, &mut parsed)?))
}

/// Inventory slots (the records' `Index`) that an equipment slot points at
/// (`Equipment_SlotNN_InventoryId`): worn gear, the equipped weapons and the item belt.
pub fn equipped_slots(data: &[u8]) -> Result<std::collections::HashSet<u32>, String> {
    Ok(equip_slot_fields(data)?.into_iter().map(|(_, v)| v).collect())
}

/// (field offset, inventory Index) of every `Equipment_SlotNN_InventoryId`.
fn equip_slot_fields(data: &[u8]) -> Result<Vec<(usize, u32)>, String> {
    let mut out = Vec::new();
    for n in 0..100 {
        let key = ds_key_str(&format!("Equipment_Slot{n:02}_InventoryId"))?;
        let off = find_sub(data, &key.to_le_bytes(), 0);
        if off < 0 {
            continue;
        }
        let off = off as usize;
        if data.get(off + 4) == Some(&FIELD_TYPE_UINT) {
            out.push((off, read_u32(data, off + 5)?));
        }
    }
    Ok(out)
}

/// Changes an inventory record's item id (e.g. Dagger -> Dagger+3). An equipment slot
/// keeps a copy of the id in the field right after its `InventoryId`; that copy is
/// updated too when it holds the old id.
pub fn set_inventory_item_id(data: &[u8], record: usize, new_id: u32) -> Result<Vec<u8>, String> {
    let (items, _) = parse_inventory_data(data)?;
    let it = items
        .get(record)
        .ok_or_else(|| format!("ValueError: inventory record {record} not found"))?;
    let mut out = data.to_vec();
    let id_off = it.offset + 2 * FIELD_SIZE;
    if read_u32(&out, id_off)? != ds_key_str(&inv_field_name_str(record as i128, "EquipId"))? {
        return value_error("inventory record layout not recognised");
    }
    write_u32(&mut out, id_off + 5, new_id)?;
    let (old, full_old) = (it.item_id, it.item_type | it.item_id);
    for (off, idx) in equip_slot_fields(data)? {
        if idx != it.slot {
            continue;
        }
        let copy = off + FIELD_SIZE;
        if out.get(copy + 4) != Some(&FIELD_TYPE_UINT) {
            continue;
        }
        let v = read_u32(&out, copy + 5)?;
        if v == old {
            write_u32(&mut out, copy + 5, new_id)?;
        } else if v == full_old {
            write_u32(&mut out, copy + 5, it.item_type | new_id)?;
        }
    }
    Ok(out)
}

/// Changes a storage box entry's item id, keeping its type bits.
pub fn set_storage_item_id(data: &[u8], slot: usize, new_id: u32) -> Result<Vec<u8>, String> {
    let (items, _) = parse_storage_box_data(data)?;
    let it = items
        .iter()
        .find(|it| it.slot == slot)
        .ok_or_else(|| format!("ValueError: storage entry {slot} not found"))?;
    let mut out = data.to_vec();
    if out.get(it.offset + 4) != Some(&FIELD_TYPE_UINT) {
        return value_error("storage entry layout not recognised");
    }
    write_u32(&mut out, it.offset + 5, it.item_type | (new_id & 0x0FFF_FFFF))?;
    Ok(out)
}

const BOX_FIELDS: [(&str, u8); 6] = [
    ("EquipTypeId", FIELD_TYPE_UINT),
    ("DisplayId", FIELD_TYPE_UINT),
    ("LowQuantity", FIELD_TYPE_U8_B),
    ("HighQuantity", FIELD_TYPE_U8_B),
    ("Durability", FIELD_TYPE_UINT),
    ("Durability_AccumulatedHits", FIELD_TYPE_UINT),
];
const BOX_REC_SIZE: usize = 4 * FIELD_SIZE + 2 * 6;

/// Removes storage box entries. The entries sit back to back right before
/// `Equipment_StorageBox_Count`; the rest are renumbered and the count is lowered.
pub fn remove_storage_items(data: &[u8], slots: &[usize]) -> Result<Vec<u8>, String> {
    let count_off = find_sub(
        data,
        &ds_key_str("Equipment_StorageBox_Count")?.to_le_bytes(),
        0,
    );
    if count_off < 0 {
        return value_error("Equipment_StorageBox_Count not found");
    }
    let count_off = count_off as usize;
    let count = read_u32(data, count_off + 5)? as usize;
    let start = count_off
        .checked_sub(count * BOX_REC_SIZE)
        .ok_or_else(|| "ValueError: storage box layout not recognised".to_string())?;
    // Check the layout field by field before touching anything.
    let mut recs: Vec<[u32; 6]> = Vec::with_capacity(count);
    let mut p = start;
    for i in 0..count {
        let mut vals = [0u32; 6];
        for (j, (f, t)) in BOX_FIELDS.iter().enumerate() {
            let key = ds_key_str(&box_field_name_str(i as i128, f))?;
            if read_u32(data, p)? != key || data.get(p + 4) != Some(t) {
                return value_error("storage box layout not recognised; nothing was deleted");
            }
            if *t == FIELD_TYPE_U8_B {
                vals[j] = read_u8(data, p + 5)? as u32;
                p += 6;
            } else {
                vals[j] = read_u32(data, p + 5)?;
                p += FIELD_SIZE;
            }
        }
        recs.push(vals);
    }
    for &s in slots {
        if s >= count {
            return value_error(&format!("storage entry {s} not found"));
        }
    }
    let mut blob = Vec::new();
    let mut n = 0usize;
    for (i, vals) in recs.iter().enumerate() {
        if slots.contains(&i) {
            continue;
        }
        for ((f, t), v) in BOX_FIELDS.iter().zip(vals) {
            if *t == FIELD_TYPE_U8_B {
                blob.extend_from_slice(&ds_key_str(&box_field_name_str(n as i128, f))?.to_le_bytes());
                blob.push(*t);
                blob.push(*v as u8);
            } else {
                blob.extend_from_slice(&make_field_bytes(
                    &box_field_name_str(n as i128, f),
                    *v as i128,
                    *t,
                )?);
            }
        }
        n += 1;
    }
    let mut out = data.to_vec();
    let removed = (count_off - start) - blob.len();
    out.splice(start..count_off, blob);
    write_u32(&mut out, count_off - removed + 5, n as u32)?;
    Ok(out)
}

/// Removes inventory records (NN in the field names) from the save. An equipped item
/// is refused, since its equipment slot would point at nothing.
pub fn remove_inventory_items(data: &[u8], records: &[usize]) -> Result<Vec<u8>, String> {
    let (items, _) = parse_inventory_data(data)?;
    let equipped = equipped_slots(data)?;
    for &r in records {
        let it = items
            .get(r)
            .ok_or_else(|| format!("ValueError: inventory record {r} not found"))?;
        if equipped.contains(&it.slot) {
            return value_error("the item is equipped; unequip it in the game first");
        }
    }
    let mut keep: Vec<InvItem> = items
        .into_iter()
        .filter(|it| !records.contains(&it.name_index))
        .collect();
    write_inventory_data(data, &mut keep)
}

/// Port of `find_key` (`main.py:497`).
pub fn find_key(data: Value, key: Value, ftype: Value) -> Result<Value, String> {
    let fields = fields_from_transport(&data)?;
    let result = match fields {
        Some(fields) => fields
            .iter()
            .find(|f| {
                json_int_equals(&key, f.key as u128) && json_int_equals(&ftype, f.ftype as u128)
            })
            .map(|f| f.off as i64)
            .unwrap_or(-1),
        None => -1,
    };
    Ok(json!(result))
}

/// Port of `box_field_name` (`main.py:523`).
pub fn box_field_name(i: Value, field: Value) -> Result<Value, String> {
    let n = as_i128(&i)?;
    Ok(Value::String(box_field_name_str(n, &py_str(&field))))
}

/// Port of `parse_storage_box` (`main.py:545`).
pub fn parse_storage_box(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let (items, count_off) = parse_storage_box_data(&data)?;
    let list = Value::Array(items.iter().map(StorageItem::to_json).collect());
    Ok(json!({ "$tuple": [list, count_off] }))
}

/// Port of `storage_box_log` (`main.py:575`).
pub fn storage_box_log(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let (items, _) = parse_storage_box_data(&data)?;
    Ok(Value::Array(
        items.iter().map(StorageItem::to_json).collect(),
    ))
}

/// Port of `spawn_items_storage` (`main.py:586`).
pub fn spawn_items_storage(data: Value, requests: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let reqs = as_array(&requests)?;
    let mut out = data.clone();
    let (items, count_off) = parse_storage_box_data(&out)?;
    if count_off < 0 {
        return value_error("Equipment_StorageBox_Count not found");
    }
    let mut count = read_u32(&out, count_off as usize + 5)?;

    // `owned` from inventory, then from storage (later writes win).
    let (inv, _) = parse_inventory_data(&out)?;
    let mut owned: HashMap<(u32, u32), (u32, u32)> = HashMap::new(); // (durability, sort_id)
    for it in &inv {
        owned.insert((it.item_type, it.item_id), (it.durability, it.sort_id()));
    }
    for it in &items {
        owned.insert((it.item_type, it.item_id), (it.durability, it.sort_id()));
    }

    let mut entry = Vec::new();
    for req in reqs {
        let o = req
            .as_object()
            .ok_or_else(|| "TypeError: request must be a dict".to_string())?;
        let name = as_str(
            o.get("name")
                .ok_or_else(|| "KeyError: 'name'".to_string())?,
        )?;
        let kind = as_str(
            o.get("type")
                .ok_or_else(|| "KeyError: 'type'".to_string())?,
        )?;
        let id = match o.get("id") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => item_id(name, kind)?,
        };
        let bits = item_type_bits(kind)?;
        let qty = match o.get("quantity") {
            Some(v) => as_i128(v)?,
            None => 1,
        };
        let quantity = qty.clamp(1, BOX_MAX_QUANTITY);
        let same = owned.get(&(bits, id)).copied();
        let durability = match o.get("durability") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => same.map(|s| s.0).unwrap_or(0),
        };
        let sort_id = match o.get("sort_id") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => same.map(|s| s.1).unwrap_or(0),
        };
        let i = count;
        count += 1;
        let values = [
            ("EquipTypeId", (bits | id) as i128, FIELD_TYPE_UINT),
            (
                "DisplayId",
                ((sort_id & 0xFFFF) << 16) as i128,
                FIELD_TYPE_UINT,
            ),
            ("LowQuantity", (quantity & 0xFF), FIELD_TYPE_U8_B),
            ("HighQuantity", ((quantity >> 8) & 3), FIELD_TYPE_U8_B),
            ("Durability", durability as i128, FIELD_TYPE_UINT),
            ("Durability_AccumulatedHits", 0, FIELD_TYPE_UINT),
        ];
        for (f, val, t) in values {
            if f == "LowQuantity" || f == "HighQuantity" {
                let mut b = ds_key_str(&box_field_name_str(i as i128, f))?
                    .to_le_bytes()
                    .to_vec();
                b.push(t);
                b.push(val as u8);
                entry.extend_from_slice(&b);
            } else {
                entry.extend_from_slice(&make_field_bytes(
                    &box_field_name_str(i as i128, f),
                    val,
                    t,
                )?);
            }
        }
    }
    let at = count_off as usize;
    out.splice(at..at, entry.iter().copied());
    // The count field moved by the length of the inserted entry.
    write_u32(&mut out, at + entry.len() + 5, count)?;
    Ok(bytes_json(&out))
}

/// Port of `spawn_item_storage` (`main.py:642`).
pub fn spawn_item_storage(
    data: Value,
    item_name: String,
    item_type: String,
    quantity: i64,
    durability: Option<Value>,
    sort_id: Option<Value>,
) -> Result<Value, String> {
    let mut req = Map::new();
    req.insert("name".into(), Value::String(item_name));
    req.insert("type".into(), Value::String(item_type));
    req.insert("quantity".into(), json!(quantity));
    req.insert("durability".into(), durability.unwrap_or(Value::Null));
    req.insert("sort_id".into(), sort_id.unwrap_or(Value::Null));
    spawn_items_storage(data, Value::Array(vec![Value::Object(req)]))
}

/// Port of `get_tendency` (`main.py:668`).
pub fn get_tendency(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let mut out = Map::new();
    let mut character = Map::new();
    character.insert(
        "BlackWhite".into(),
        json!(read_float_field(&data, CHAR_TENDENCY_BLACK_WHITE)? as f64),
    );
    character.insert(
        "LeftRight".into(),
        json!(read_float_field(&data, CHAR_TENDENCY_LEFT_RIGHT)? as f64),
    );
    out.insert("character".into(), Value::Object(character));
    for w in 0..WORLD_COUNT {
        let mut world = Map::new();
        world.insert(
            "BlackWhite".into(),
            json!(read_float_field(&data, tendency_key(w, "BlackWhite")?)? as f64),
        );
        world.insert(
            "LeftRight".into(),
            json!(read_float_field(&data, tendency_key(w, "LeftRight")?)? as f64),
        );
        out.insert(format!("world{w:02}"), Value::Object(world));
    }
    Ok(Value::Object(out))
}

/// Port of `set_world_tendency` (`main.py:678`).
pub fn set_world_tendency(
    data: Value,
    world: i64,
    black_white: Option<Value>,
    left_right: Option<Value>,
) -> Result<Value, String> {
    if is_nullish(&black_white) && is_nullish(&left_right) {
        return Ok(data);
    }
    let mut out = as_bytes(&data)?;
    if world < 0 {
        return value_error("world index out of range");
    }
    let world = world as usize;
    if let Some(v) = &black_white
        && !is_nullish(&Some(v.clone()))
    {
        write_float_field(&mut out, tendency_key(world, "BlackWhite")?, as_f64(v)?)?;
    }
    if let Some(v) = &left_right
        && !is_nullish(&Some(v.clone()))
    {
        write_float_field(&mut out, tendency_key(world, "LeftRight")?, as_f64(v)?)?;
    }
    Ok(bytes_json(&out))
}

/// Port of `set_character_tendency` (`main.py:685`).
pub fn set_character_tendency(
    data: Value,
    black_white: Option<Value>,
    left_right: Option<Value>,
) -> Result<Value, String> {
    if is_nullish(&black_white) && is_nullish(&left_right) {
        return Ok(data);
    }
    let mut out = as_bytes(&data)?;
    if let Some(v) = &black_white
        && !is_nullish(&Some(v.clone()))
    {
        write_float_field(&mut out, CHAR_TENDENCY_BLACK_WHITE, as_f64(v)?)?;
    }
    if let Some(v) = &left_right
        && !is_nullish(&Some(v.clone()))
    {
        write_float_field(&mut out, CHAR_TENDENCY_LEFT_RIGHT, as_f64(v)?)?;
    }
    Ok(bytes_json(&out))
}

/// Port of `magic_key` (`main.py:710`).
pub fn magic_key(spell_id: Value) -> Result<Value, String> {
    let sid = as_i128(&spell_id)?;
    Ok(json!(ds_key_str(&format!("Magic_State{sid:08}"))? as i64))
}

/// Port of `get_magic_states` (`main.py:714`).
pub fn get_magic_states(data: Value) -> Result<Value, String> {
    match fields_from_transport(&data)? {
        Some(fields) => {
            let wanted = spells_by_id()?;
            let mut out = Vec::new();
            for f in fields {
                if f.key == MAGIC_SELECTED_KEY {
                    continue;
                }
                for sid in wanted.keys() {
                    if ds_key_str(&format!("Magic_State{sid:08}")).ok() == Some(f.key) {
                        out.push((
                            *sid,
                            match f.value {
                                FVal::Int(n) => n,
                                _ => 0,
                            },
                        ));
                        break;
                    }
                }
            }
            Ok(states_to_json(&out))
        }
        None => Ok(json!({})),
    }
}

/// Port of `is_learned` (`main.py:720`).
pub fn is_learned(state: Value) -> Result<Value, String> {
    if is_nullish(&Some(state.clone())) {
        return Ok(json!(false));
    }
    let s = as_i128(&state)?;
    Ok(json!(s & MAGIC_LEARNED_BIT != 0))
}

/// Port of `set_magic_states` (`main.py:724`).
pub fn set_magic_states(data: Value, new_states: Value) -> Result<Value, String> {
    let mut out = bytearray_of(&data)?;
    let entries = state_entries(&new_states)?;
    if entries.is_empty() {
        return Ok(bytes_json(&out));
    }
    let by_key: HashMap<u32, u32> = spells_by_id()?
        .into_keys()
        .map(|sid| {
            (
                ds_key_str(&format!("Magic_State{sid:08}")).unwrap_or(0),
                sid,
            )
        })
        .collect();

    let mut present: HashMap<u32, usize> = HashMap::new();
    let mut selected_off: i64 = -1;
    for f in iter_fields(&out)? {
        if by_key.contains_key(&f.key) && f.ftype == FIELD_TYPE_UINT {
            present.insert(by_key[&f.key], f.off);
        } else if f.key == MAGIC_SELECTED_KEY && f.ftype == FIELD_TYPE_UINT {
            selected_off = f.off as i64;
        }
    }
    let mut missing: Vec<StateEntry> = Vec::new();
    for e in entries {
        if let Some(sid) = e.sid
            && let Some(off) = present.get(&sid)
        {
            write_u32(&mut out, off + 5, e.state as u32)?;
            continue;
        }
        missing.push(e);
    }
    // `sorted(missing, reverse=True)`: by spell id when all keys are ids,
    // otherwise by the key text (Python compares strings fine).
    if missing.iter().all(|e| e.sid.is_some()) {
        missing.sort_by_key(|e| std::cmp::Reverse(e.sid.unwrap_or_default()));
    } else {
        missing.sort_by(|a, b| b.key.cmp(&a.key));
    }
    for e in missing {
        let sid = match e.sid {
            Some(s) => s,
            None => {
                // Python compares `s > sid` (int > str) or formats with `08d`;
                // both fail on a non-integer key.
                return fail("unsupported format string passed to str.__format__");
            }
        };
        let higher: Vec<usize> = present
            .iter()
            .filter(|(s, _)| **s > sid)
            .map(|(_, off)| *off)
            .collect();
        let at = if let Some(min_off) = higher.into_iter().min() {
            min_off
        } else if let Some(last) = present.iter().max_by_key(|(s, _)| **s).map(|(_, off)| *off) {
            last + FIELD_SIZE
        } else if selected_off >= 0 {
            selected_off as usize
        } else {
            return value_error("magic block not found in save");
        };
        let field = make_field_bytes(
            &format!("Magic_State{sid:08}"),
            e.state as i128,
            FIELD_TYPE_UINT,
        )?;
        out.splice(at..at, field);
        present = present
            .into_iter()
            .map(|(s, o)| (s, if o >= at { o + FIELD_SIZE } else { o }))
            .collect();
        present.insert(sid, at);
    }
    Ok(bytes_json(&out))
}

/// Port of `learn_spells` (`main.py:766`).
pub fn learn_spells(data: Value, spell_ids: Value) -> Result<Value, String> {
    let states = get_magic_states(data.clone())?;
    let mut state_map: HashMap<u32, u128> = HashMap::new();
    if let Value::Object(o) = &states
        && o.len() == 1
        && o.contains_key("$dict")
    {
        for (sid, state) in states_map(&states)? {
            state_map.insert(sid, state);
        }
    }
    let mut new_states = Vec::new();
    for id in iter_python(&spell_ids)? {
        let sid = as_i128(&id)? as u32;
        let base = state_map.get(&sid).copied().unwrap_or(1);
        new_states.push((sid, base | MAGIC_LEARNED_BIT as u128 | 1));
    }
    let obj = states_to_json(&new_states);
    set_magic_states(data, obj)
}

/// Port of `forget_spells` (`main.py:772`).
pub fn forget_spells(data: Value, spell_ids: Value) -> Result<Value, String> {
    let states = get_magic_states(data.clone())?;
    let mut state_map: HashMap<u32, u128> = HashMap::new();
    if let Value::Object(o) = &states
        && o.len() == 1
        && o.contains_key("$dict")
    {
        for (sid, state) in states_map(&states)? {
            state_map.insert(sid, state);
        }
    }
    let mut new_states = Vec::new();
    for id in iter_python(&spell_ids)? {
        let sid = match as_i128(&id) {
            Ok(s) => s as u32,
            Err(_) => continue, // Python: `if sid in states` skips non-integer keys
        };
        if let Some(state) = state_map.get(&sid) {
            new_states.push((sid, state & !MAGIC_LEARNED_BIT as u128));
        }
    }
    let obj = states_to_json(&new_states);
    set_magic_states(data, obj)
}

/// Port of `magic_log` (`main.py:779`).
pub fn magic_log(data: Value) -> Result<Value, String> {
    match fields_from_transport(&data)? {
        Some(fields) => {
            let wanted = spells_by_id()?;
            let mut out = Vec::new();
            for f in fields {
                if f.key == MAGIC_SELECTED_KEY {
                    continue;
                }
                for sid in wanted.keys() {
                    if ds_key_str(&format!("Magic_State{sid:08}")).ok() == Some(f.key) {
                        out.push((
                            *sid,
                            match f.value {
                                FVal::Int(n) => n,
                                _ => 0,
                            },
                        ));
                        break;
                    }
                }
            }
            out.sort_by_key(|(sid, _)| *sid);
            Ok(states_to_json(&out))
        }
        None => Ok(json!({})),
    }
}

/// Port of `load_data` (`main.py:788`).
pub fn load_data(data: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    // The source recomputes every offset from `data`; do the same here.
    let mut o: HashMap<&str, usize> = HashMap::new();
    for (name, _, _) in CHAR_FIELDS {
        o.insert(name, find_value_off_bytes(&data, name)?);
    }
    let _ = read_u8(&data, o["player_name"])?;
    for stat in [
        "Vitality",
        "Intelligence",
        "Endurance",
        "Strength",
        "Dexterity",
        "Magic",
        "Faith",
        "Luck",
    ] {
        let _ = read_u16(&data, o[stat])?;
    }
    let _ = read_u32(&data, o["souls"])?;
    let _ = read_u16(&data, o["class"])?;
    let _ = read_u8(&data, o["gender_0"])?;
    for key in ["hp_2", "mp_2", "st_2"] {
        let _ = read_u32(&data, o[key])?;
    }
    Ok(Value::Null)
}

/// Port of `update_name` (`main.py:852`).
pub fn update_name(data: Value, new_name: Value) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let name = as_str(&new_name)?;
    let mut encoded = name.as_bytes().to_vec();
    let mut chars: Vec<char> = name.chars().collect();
    while encoded.len() > 16 {
        chars.pop();
        encoded = chars.iter().collect::<String>().into_bytes();
    }
    if encoded.is_empty() {
        return value_error("name cannot be empty");
    }
    let size_off = find_value_off_bytes(&data, "player_name")?;
    let name_off = size_off + 1;
    let old_size = read_u8(&data, size_off)? as usize;
    let mut out = data.clone();
    write_u8(&mut out, size_off, encoded.len() as u8)?;
    let end = (name_off + old_size).min(out.len());
    out.splice(name_off..end, encoded);
    Ok(bytes_json(&out))
}

/// Port of `update_souls` (`main.py:877`). rust-anything skipped it as a
/// command-line entry point; ported by hand and checked byte for byte against
/// `reference-py` (ADR-012).
pub fn update_souls(data: Value, new_souls: i64) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    if new_souls < 0 {
        // Python: struct.error (type name `error`) from pack_into('<I', ...)
        return Err("error: 'I' format requires 0 <= number <= 4294967295".into());
    }
    let value = (new_souls as u64).min(u32::MAX as u64) as u32;
    let off = find_value_off_bytes(&data, "souls")?;
    let mut out = data.clone();
    write_u32(&mut out, off, value)?;
    Ok(bytes_json(&out))
}

/// Port of `update_stats` (`main.py:890`).
pub fn update_stats(data: Value, stat_name: String, new_value: f64) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let stat = stat_name.trim();
    let key = format!("{stat}_off");
    let mut o: HashMap<&str, usize> = HashMap::new();
    for (name, _, _) in CHAR_FIELDS {
        o.insert(name, find_value_off_bytes(&data, name)?);
    }
    let off = o
        .iter()
        .find(|(n, _)| format!("{n}_off") == key)
        .map(|(_, off)| *off)
        .ok_or_else(|| format!("KeyError: '{key}'"))?;
    let mut value = if new_value > 999.0 { 999.0 } else { new_value };
    if value < 0.0 || value.fract() != 0.0 || value > u16::MAX as f64 {
        return fail("struct.error: integer out of range");
    }
    value = value.clamp(0.0, u16::MAX as f64);
    let mut out = data.clone();
    write_u16(&mut out, off, value as u16)?;
    Ok(bytes_json(&out))
}

/// Port of `update_gender` (`main.py:908`).
pub fn update_gender(data: Value, gender: String) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let val: u8 = match gender.as_str() {
        "Male" => 1,
        "Female" => 0,
        _ => return fail("UnboundLocalError: gender_val not set"),
    };
    let off0 = find_value_off_bytes(&data, "gender_0")?;
    let off1 = find_value_off_bytes(&data, "gender_1")?;
    let mut out = data.clone();
    write_u8(&mut out, off0, val)?;
    write_u8(&mut out, off1, val)?;
    Ok(bytes_json(&out))
}

/// Port of `update_class` (`main.py:935`).
pub fn update_class(data: Value, new_class: String) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let val = CLASS_MAP
        .iter()
        .find(|(_, name)| *name == new_class)
        .map(|(v, _)| *v as u8)
        .ok_or_else(|| "struct.error: required argument is not an integer".to_string())?;
    let off = find_value_off_bytes(&data, "class")?;
    let mut out = data.clone();
    write_u8(&mut out, off, val)?;
    Ok(bytes_json(&out))
}

fn update_u32_triple(data: Value, names: [&str; 3], new_value: i64) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    if new_value < 0 {
        return fail("struct.error: unsigned format requires 0 <= value");
    }
    let value = (new_value as u64).min(u32::MAX as u64) as u32;
    let mut out = data.clone();
    for name in names {
        let off = find_value_off_bytes(&data, name)?;
        write_u32(&mut out, off, value)?;
    }
    Ok(bytes_json(&out))
}

/// Port of `update_hp` (`main.py:951`).
pub fn update_hp(data: Value, new_hp: i64) -> Result<Value, String> {
    update_u32_triple(data, ["hp_0", "hp_1", "hp_2"], new_hp)
}

/// Port of `update_mp` (`main.py:965`).
pub fn update_mp(data: Value, new_mp: i64) -> Result<Value, String> {
    update_u32_triple(data, ["mp_0", "mp_1", "mp_2"], new_mp)
}

/// Port of `update_st` (`main.py:979`).
pub fn update_st(data: Value, new_st: i64) -> Result<Value, String> {
    update_u32_triple(data, ["st_0", "st_1", "st_2"], new_st)
}

/// Port of `spawn_items` (`main.py:1003`).
pub fn spawn_items(data: Value, requests: Value, quantity_over: bool) -> Result<Value, String> {
    let data = as_bytes(&data)?;
    let reqs = as_array(&requests)?;
    let (mut items, _) = parse_inventory_data(&data)?;
    let mut used: std::collections::HashSet<u32> = items.iter().map(|it| it.slot).collect();
    let mut next_free: u32 = 0;
    let mut variation_id: i64 = items
        .iter()
        .filter(|it| it.variation_id != 0xFFFF_FFFF)
        .map(|it| it.variation_id as i64)
        .max()
        .unwrap_or(-1);
    let mut owned: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    for it in &items {
        owned.insert((it.item_type, it.item_id), (it.durability, it.sort_id()));
    }

    for req in reqs {
        let o = req
            .as_object()
            .ok_or_else(|| "TypeError: request must be a dict".to_string())?;
        let name = as_str(
            o.get("name")
                .ok_or_else(|| "KeyError: 'name'".to_string())?,
        )?;
        let kind = as_str(
            o.get("type")
                .ok_or_else(|| "KeyError: 'type'".to_string())?,
        )?;
        let id = match o.get("id") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => item_id(name, kind)?,
        };
        let bits = item_type_bits(kind)?;
        let qty = match o.get("quantity") {
            Some(v) => as_i128(v)?,
            None => 1,
        };
        let limit = if quantity_over { 9999 } else { 99 };
        let quantity = qty.min(limit);
        let same = owned.get(&(bits, id)).copied();
        let durability = match o.get("durability") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => same.map(|s| s.0).unwrap_or(0),
        };
        let sort_id = match o.get("sort_id") {
            Some(v) if !is_nullish(&Some(v.clone())) => as_i128(v)? as u32,
            _ => same.map(|s| s.1).unwrap_or(0),
        };
        while used.contains(&next_free) {
            next_free += 1;
        }
        let slot = next_free;
        used.insert(slot);
        variation_id += 1;
        let vid = variation_id as u32;
        let display = ((sort_id & 0xFFFF) << 16) | (vid & 0xFFFF);
        let new = InvItem {
            slot,
            item_type: bits,
            item_id: id,
            quantity: quantity as u32,
            variation_id: vid,
            display_id: display,
            durability,
            durability_hits: 0,
            offset: 0,
            name_index: 0,
            size: INV_REC_SIZE,
        };
        owned.entry((bits, id)).or_insert((durability, sort_id));
        items.push(new);
    }
    Ok(bytes_json(&write_inventory_data(&data, &mut items)?))
}

// ---------------------------------------------------------------------------
// Unit tests for reasoned cases (no fixture files needed).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_matches_ds_key_constants() {
        assert_eq!(ds_key_str("hello").unwrap(), 844_380_939);
        assert_eq!(ds_key_str("").unwrap(), 2_166_136_261);
        // Python uppercases `ß` to `SS` before hashing.
        assert_eq!(ds_key_str("straße").unwrap(), 3_536_589_300);
        assert_eq!(ds_key_str("ılik ırmak").unwrap(), 548_635_742);
        assert!(ds_key_str("日本").is_err());
    }

    #[test]
    fn make_field_layout() {
        let out = make_field(Value::String("x".into()), json!(true), None).unwrap();
        assert_eq!(out, json!({"$bytes": [39, 30, 12, 221, 8, 1, 0, 0, 0]}));
        let out = make_field(Value::String("x".into()), json!(0), Some(json!(true))).unwrap();
        assert_eq!(out, json!({"$bytes": [39, 30, 12, 221, 1, 0, 0, 0, 0]}));
    }

    #[test]
    fn field_name_formatting() {
        assert_eq!(
            inv_field_name(json!(true), json!(["a", 1])).unwrap(),
            Value::String("Equipment_Inventory01_['a', 1]".into())
        );
        assert_eq!(
            box_field_name(json!(0), Value::Null).unwrap(),
            Value::String("Equipment_StorageBox00_None".into())
        );
    }

    #[test]
    fn walker_handles_all_value_kinds() {
        let mut data = vec![0u8; 0x10];
        // key=1, type u8
        data.extend_from_slice(&1u32.to_le_bytes());
        data.push(0x0C);
        data.push(0xAB);
        // key=2, string "hi"
        data.extend_from_slice(&2u32.to_le_bytes());
        data.push(0x0D);
        data.push(2);
        data.extend_from_slice(b"hi");
        // key=3, 0x0F 16-byte integer
        data.extend_from_slice(&3u32.to_le_bytes());
        data.push(0x0F);
        data.extend_from_slice(&[0xFF; 16]);
        // key=4, overlong varint 0x80 0x00
        data.extend_from_slice(&4u32.to_le_bytes());
        data.push(0x0E);
        data.extend_from_slice(&[0x80, 0x00]);
        // Kyty blob: one length byte + 16 raw bytes
        data.extend_from_slice(&0xFB0F_AEB2u32.to_le_bytes());
        data.push(0x0E);
        data.push(16);
        data.extend_from_slice(&[0x5A; 16]);

        let fields = iter_fields(&data).unwrap();
        assert_eq!(fields.len(), 5);
        assert_eq!(fields[0].value, FVal::Int(0xAB));
        assert_eq!(fields[1].value, FVal::Bytes(b"hi".to_vec()));
        assert_eq!(fields[3].value, FVal::Int(0)); // overlong zero
        assert_eq!(fields[4].value, FVal::Bytes(vec![0x5A; 16]));
        assert_eq!(fields[4].size, 5 + 1 + 16);
    }

    #[test]
    fn raw_find_is_unaligned() {
        let data = [1u8, 2, 3, 4, 5];
        assert_eq!(find_sub(&data, &[3, 4], 0), 2);
        assert_eq!(find_sub(&data, &[3, 4], 3), -1);
    }

    #[test]
    fn bytearray_semantics() {
        assert_eq!(bytearray_of(&json!(0)).unwrap(), Vec::<u8>::new());
        assert_eq!(bytearray_of(&json!(true)).unwrap(), vec![0]);
        assert_eq!(bytearray_of(&json!([3, 1, 2])).unwrap(), vec![3, 1, 2]);
        assert_eq!(bytearray_of(&json!({})).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn magic_key_format() {
        assert_eq!(magic_key(json!(0)).unwrap(), 4_085_972_778i64);
        assert_eq!(magic_key(json!(true)).unwrap(), 4_102_750_397i64);
    }

    #[test]
    fn learned_bit() {
        assert_eq!(is_learned(Value::Null).unwrap(), json!(false));
        assert_eq!(is_learned(json!(3)).unwrap(), json!(true));
        assert_eq!(is_learned(json!(1)).unwrap(), json!(false));
    }
}

#[cfg(test)]
mod souls_tests {
    use super::*;

    fn souls_save() -> Vec<u8> {
        // header (0x10) + one u32 field: key | type | value
        let key = 0x76FD_62AFu32; // "souls" constant key
        let mut d = vec![0u8; 0x10];
        d.extend_from_slice(&key.to_le_bytes());
        d.push(FIELD_TYPE_UINT);
        d.extend_from_slice(&100u32.to_le_bytes());
        d
    }

    #[test]
    fn update_souls_writes_u32() {
        let d = souls_save();
        let out = as_bytes(&update_souls(bytes_json(&d), 3506).unwrap()).unwrap();
        assert_eq!(&out[out.len() - 4..], &3506u32.to_le_bytes());
    }

    #[test]
    fn update_souls_clamps_and_rejects_negative() {
        let d = souls_save();
        let out = as_bytes(&update_souls(bytes_json(&d), 1 << 40).unwrap()).unwrap();
        assert_eq!(&out[out.len() - 4..], &u32::MAX.to_le_bytes());
        assert!(
            update_souls(bytes_json(&d), -1)
                .unwrap_err()
                .starts_with("error: 'I' format")
        );
    }
}
