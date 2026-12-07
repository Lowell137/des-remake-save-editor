#![windows_subsystem = "windows"]

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

slint::include_modules!();

const STAT_KEYS: [(&str, &str); 8] = [
    ("1001", "Vitality"),
    ("1002", "Intelligence"),
    ("1003", "Endurance"),
    ("1004", "Strength"),
    ("1005", "Dexterity"),
    ("1006", "Magic"),
    ("1007", "Faith"),
    ("1008", "Luck"),
];

#[derive(Parser)]
#[command(
    name = "des-save-editor",
    about = "Demon's Souls PS5 save editor (Rust/Slint)"
)]
struct Cli {
    /// Path to USR-DATA (GUI also uses this)
    #[arg(long)]
    save: Option<String>,

    /// Start on a tab (0 Character, 1 Inventory, 2 Add Items, 3 Storage, 4 Tendency)
    #[arg(long, hide = true)]
    tab: Option<i32>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Apply the early-game Thief build (Vit 15 / Str 12 / End 18)
    ApplyBuild,
    /// Set one attribute (1..99), the GUI's stat stepper write path
    SetStat { name: String, value: i64 },
    /// Rename the character (UTF-8, trimmed to 16 bytes like main.py)
    SetName { name: String },
    /// Set souls (0..=u32::MAX)
    SetSouls { value: i64 },
    /// Set class by main.py name (e.g. Knight, Theif)
    SetClass { class: String },
    /// Set gender: Male | Female
    SetGender { gender: String },
    /// Set hp | mp | st (all three copies)
    SetPool { pool: String, value: i64 },
    /// Edit inventory record NN: quantity (1..9999) and durability (gui.py text rules)
    SetInv {
        record: i64,
        #[arg(allow_hyphen_values = true)]
        qty: String,
        #[arg(allow_hyphen_values = true)]
        dur: String,
    },
    /// Delete inventory records NN ... (refused while an item is equipped)
    DelInv { records: Vec<usize> },
    /// Delete storage box entries
    DelBox { slots: Vec<usize> },
    /// Step an inventory record's upgrade level / variant by DELTA
    InvLevel {
        record: usize,
        #[arg(allow_hyphen_values = true)]
        delta: i32,
    },
    /// Step a storage entry's upgrade level / variant by DELTA
    BoxLevel {
        slot: usize,
        #[arg(allow_hyphen_values = true)]
        delta: i32,
    },
    /// Edit storage box entry: quantity (1..1023) and durability
    SetBox {
        slot: i64,
        #[arg(allow_hyphen_values = true)]
        qty: String,
        #[arg(allow_hyphen_values = true)]
        dur: String,
    },
    /// Add Items exactly like the GUI (gui.py `_add_items`); picks are `Kind|Name`
    Add {
        #[arg(long, default_value = "Inventory")]
        dest: String,
        #[arg(long, default_value = "1", allow_hyphen_values = true)]
        qty: String,
        #[arg(long, default_value = "", allow_hyphen_values = true)]
        dur: String,
        picks: Vec<String>,
    },
    /// Forget spells/miracles: `Magic|Name` ...
    Forget { picks: Vec<String> },
    /// Tendency: 16 values = character BW LR, then World 00..06 BW LR
    SetTendency {
        #[arg(allow_hyphen_values = true, num_args = 16)]
        values: Vec<String>,
    },
    /// Spawn one item into the inventory
    Spawn {
        name: String,
        #[arg(long, default_value = "Weapon")]
        kind: String,
        #[arg(long, default_value_t = 1)]
        quantity: i64,
        #[arg(long)]
        durability: Option<i64>,
    },
}

fn bytes_json(data: &[u8]) -> Value {
    json!({ "$bytes": data })
}

fn from_bytes(value: &Value) -> Result<Vec<u8>, String> {
    let arr = value
        .get("$bytes")
        .and_then(Value::as_array)
        .ok_or_else(|| "TypeError: not a bytes value".to_string())?;
    arr.iter()
        .map(|v| {
            v.as_u64()
                .map(|n| n as u8)
                .ok_or_else(|| "TypeError: bad byte".into())
        })
        .collect()
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let b = data
        .get(off..off + 4)
        .ok_or("IndexError: u32 out of range")?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn fnv1a(data: &[u8]) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for b in data {
        h = (h ^ *b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

fn fix_header(data: &mut [u8]) {
    if data.len() < 0x10 {
        return;
    }
    let size = (data.len() - 0x10) as u32;
    data[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = fnv1a(&data[0x10..]);
    data[4..8].copy_from_slice(&sum.to_le_bytes());
}

fn labels() -> HashMap<String, String> {
    let raw = include_str!("../assets/menu_common.en.ctxt");
    let mut out = HashMap::new();
    for line in raw.lines() {
        let line = line.trim_start_matches('\u{feff}');
        if let Some((key, value)) = line.split_once('=')
            && let Some((id, _hash)) = key.split_once(':')
        {
            out.insert(id.to_string(), value.to_string());
        }
    }
    out
}

const TYPE_TABLES: [(u32, &str, &str); 4] = [
    (
        0x0000_0000,
        "Weapon",
        include_str!("../../../json/Weapons.json"),
    ),
    (
        0x1000_0000,
        "Armor",
        include_str!("../../../json/Armor.json"),
    ),
    (
        0x2000_0000,
        "Ring",
        include_str!("../../../json/Rings.json"),
    ),
    (
        0x4000_0000,
        "Good",
        include_str!("../../../json/Items.json"),
    ),
];

/// `gui.py` `NAME_BY_TYPE`: (type bits, id) -> name.
fn item_name_map() -> &'static HashMap<(u32, u32), String> {
    static MAP: std::sync::OnceLock<HashMap<(u32, u32), String>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut out = HashMap::new();
        for (bits, _, raw) in TYPE_TABLES {
            let table: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
            if let Some(map) = table.as_object() {
                for (name, id) in map {
                    if let Some(id) = id.as_u64() {
                        out.insert((bits, id as u32), name.clone());
                    }
                }
            }
        }
        out
    })
}

/// `gui.py` `item_name`.
fn item_name(bits: u32, id: u32) -> String {
    item_name_map()
        .get(&(bits, id))
        .cloned()
        .unwrap_or_else(|| format!("<unknown {id}>"))
}

/// `gui.py` `TYPE_NAMES.get(type, hex(type))`.
fn type_name(bits: u32) -> String {
    TYPE_TABLES
        .iter()
        .find(|(b, _, _)| *b == bits)
        .map(|(_, n, _)| n.to_string())
        .unwrap_or_else(|| format!("{bits:#x}"))
}

fn inv_attr<'a>(obj: &'a Value, key: &str) -> Option<&'a Value> {
    obj.get("attrs")?.get(key)
}

/// Writes the save like `gui.py`'s `_write`: the previous file is kept as
/// `<path>.bak` (overwritten each time), then size field + checksum are fixed.
/// Returns the bytes that were written.
fn write_save(path: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = data.to_vec();
    fix_header(&mut out);
    if std::path::Path::new(path).exists() {
        std::fs::copy(path, format!("{path}.bak")).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// `%APPDATA%\\DeSRemakeSaveEditor\\last-save.txt`: the save opened last time.
fn last_save_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(
        std::path::PathBuf::from(base)
            .join("DeSRemakeSaveEditor")
            .join("last-save.txt"),
    )
}

/// A path for display: the user's home folder becomes `~`, so screenshots of
/// the editor do not show the Windows user name.
fn display_path(path: &str) -> String {
    if let Some(home) = std::env::var_os("USERPROFILE").and_then(|h| h.into_string().ok())
        && !home.is_empty()
        && path
            .get(..home.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&home))
        && let Some(rest) = path.get(home.len()..)
        && rest.starts_with(['\\', '/'])
    {
        return format!("~{rest}");
    }
    path.to_string()
}

fn remembered_save() -> Option<String> {
    let text = std::fs::read_to_string(last_save_file()?).ok()?;
    let path = text.trim().to_string();
    std::path::Path::new(&path).is_file().then_some(path)
}

fn remember_save(path: &str) {
    if let Some(file) = last_save_file() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, path);
    }
}

fn load_save(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| e.to_string())
}

fn parse_offsets(data: &[u8]) -> Result<HashMap<String, usize>, String> {
    let v = save_lib::port::parse_save(bytes_json(data))?;
    let mut out = HashMap::new();
    if let Some(map) = v.as_object() {
        for (k, val) in map {
            if let Some(n) = val.as_u64() {
                out.insert(k.clone(), n as usize);
            }
        }
    }
    Ok(out)
}

fn character_name(data: &[u8], off: &HashMap<String, usize>) -> String {
    let Some(&size_off) = off.get("player_name_size_off") else {
        return "—".into();
    };
    let Some(&name_off) = off.get("player_name_off") else {
        return "—".into();
    };
    let size = data.get(size_off).copied().unwrap_or(0) as usize;
    let bytes = data.get(name_off..name_off + size).unwrap_or_default();
    String::from_utf8_lossy(bytes).into_owned()
}

fn build_stat_rows(data: &[u8], off: &HashMap<String, usize>) -> Vec<StatRow> {
    let lab = labels();
    STAT_KEYS
        .iter()
        .filter_map(|(id, stat)| {
            let off = *off.get(&format!("{stat}_off"))?;
            let value = read_u32(data, off).ok()? as i32;
            Some(StatRow {
                label: lab
                    .get(*id)
                    .cloned()
                    .unwrap_or_else(|| stat.to_string())
                    .into(),
                value,
            })
        })
        .collect()
}

fn attr_u64(obj: &Value, key: &str) -> u64 {
    inv_attr(obj, key).and_then(Value::as_u64).unwrap_or(0)
}

/// `gui.py` `_passes`.
fn passes(kind: &str, search: &str, bits: u32, name: &str) -> bool {
    if kind != "All" && type_name(bits) != kind {
        return false;
    }
    let needle = search.trim().to_lowercase();
    needle.is_empty() || name.to_lowercase().contains(&needle)
}

/// Upgrade/variant steps of an item: (all variants, position of `id`).
fn variant_steps(kind: &str, id: u32) -> Option<(Vec<(u32, String)>, usize)> {
    static MAP: std::sync::OnceLock<HashMap<(String, u32), Vec<(u32, String)>>> =
        std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut out = HashMap::new();
        for e in load_catalog() {
            if e.kind == "Magic" || e.variants.len() < 2 {
                continue;
            }
            for (vid, _) in &e.variants {
                out.insert((e.kind.clone(), *vid), e.variants.clone());
            }
        }
        out
    });
    let vars = map.get(&(kind.to_string(), id))?.clone();
    let pos = vars.iter().position(|(v, _)| *v == id)?;
    Some((vars, pos))
}

fn variant_label(kind: &str, id: u32) -> String {
    match variant_steps(kind, id) {
        Some((vars, pos)) => format!("{}  ({}/{})", vars[pos].1, pos + 1, vars.len()),
        None => String::new(),
    }
}

/// Next variant id for a +/- step, or an error when there is none.
fn step_variant_id(bits: u32, id: u32, delta: i32) -> Result<u32, String> {
    let kind = type_name(bits);
    let (vars, pos) =
        variant_steps(&kind, id).ok_or_else(|| "This item has no other levels.".to_string())?;
    let next = pos as i32 + delta;
    if next < 0 || next >= vars.len() as i32 {
        return Err("Already at the last level in that direction.".into());
    }
    Ok(vars[next as usize].0)
}

fn list_row(
    key: usize,
    slot: u64,
    bits: u32,
    id: u32,
    qty: u64,
    dur: u64,
    equipped: bool,
) -> ItemRow {
    let kind = type_name(bits);
    let (icon, has_icon) = icon_for_id(&kind, id);
    let variant = variant_label(&kind, id);
    ItemRow {
        equipped,
        marked: false,
        variant: variant.into(),
        key: key as i32,
        slot: slot as i32,
        name: item_name(bits, id).into(),
        kind: kind.into(),
        item_id: id as i32,
        qty: qty.to_string().into(),
        durability: dur.to_string().into(),
        icon,
        has_icon,
    }
}

/// `gui.py` `refresh_inventory`: rows (key = record number NN) and the info line.
fn inventory_rows(data: &[u8], kind: &str, search: &str) -> (Vec<ItemRow>, usize, String) {
    let Ok(v) = save_lib::port::parse_inventory(bytes_json(data)) else {
        return (Vec::new(), 0, String::new());
    };
    let items = v.as_array().cloned().unwrap_or_default();
    let equipped = save_lib::port::equipped_slots(data).unwrap_or_default();
    let mut rows = Vec::new();
    for obj in &items {
        let bits = attr_u64(obj, "item_type") as u32;
        let id = attr_u64(obj, "item_id") as u32;
        if !passes(kind, search, bits, &item_name(bits, id)) {
            continue;
        }
        rows.push(list_row(
            attr_u64(obj, "name_index") as usize,
            attr_u64(obj, "slot"),
            bits,
            id,
            attr_u64(obj, "quantity"),
            attr_u64(obj, "durability"),
            equipped.contains(&(attr_u64(obj, "slot") as u32)),
        ));
    }
    let mut info = format!("showing {} of {} items", rows.len(), items.len());
    let slots: std::collections::BTreeSet<u64> =
        items.iter().map(|o| attr_u64(o, "slot")).collect();
    if let Some(&max) = slots.iter().next_back() {
        let free: Vec<String> = (0..=max)
            .filter(|s| !slots.contains(s))
            .map(|s| s.to_string())
            .collect();
        if !free.is_empty() {
            info += &format!(" - free slots: [{}]", free.join(", "));
        }
    }
    let count = save_lib::port::get_inv_off(bytes_json(data))
        .ok()
        .and_then(|t| t.get("$tuple")?.get(3)?.as_u64());
    if let Some(count) = count
        && count as usize != items.len()
    {
        info += &format!(
            " - count field says {count}, will be fixed to {} on the next add",
            items.len()
        );
    }
    (rows, items.len(), info)
}

/// `gui.py` `refresh_storage` (key = box slot).
fn storage_rows(data: &[u8], kind: &str, search: &str) -> (Vec<ItemRow>, usize, String) {
    let Ok(v) = save_lib::port::parse_storage_box(bytes_json(data)) else {
        return (Vec::new(), 0, String::new());
    };
    let items = v
        .get("$tuple")
        .and_then(|t| t.get(0))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for obj in &items {
        let bits = attr_u64(obj, "item_type") as u32;
        let id = attr_u64(obj, "item_id") as u32;
        if !passes(kind, search, bits, &item_name(bits, id)) {
            continue;
        }
        let slot = attr_u64(obj, "slot");
        rows.push(list_row(
            slot as usize,
            slot,
            bits,
            id,
            attr_u64(obj, "quantity"),
            attr_u64(obj, "durability"),
            false,
        ));
    }
    let info = format!("showing {} of {} entries", rows.len(), items.len());
    (rows, items.len(), info)
}

fn marked_keys(model: &ModelRc<ItemRow>) -> Vec<usize> {
    model
        .iter()
        .filter(|r| r.marked)
        .map(|r| r.key as usize)
        .collect()
}

fn row_by_key(model: &ModelRc<ItemRow>, key: i32) -> Option<ItemRow> {
    model.iter().find(|r| r.key == key)
}

/// Rebuilds both lists with the current filters.
fn refresh_lists(win: &MainWindow, data: &[u8]) {
    let (rows, total, info) = inventory_rows(data, &win.get_inv_kind(), &win.get_inv_search());
    win.set_items(ModelRc::new(VecModel::from(rows)));
    win.set_inv_total(total as i32);
    win.set_inv_info(info.into());
    let (rows, total, info) = storage_rows(data, &win.get_box_kind(), &win.get_box_search());
    win.set_box_items(ModelRc::new(VecModel::from(rows)));
    win.set_box_total(total as i32);
    win.set_box_info(info.into());
}

// ---- inventory / storage writes (wave 3); `gui.py` write_inv_field / write_box_field

fn write_named_field(
    data: &mut [u8],
    name: &str,
    value: u32,
    one_byte: bool,
) -> Result<(), String> {
    let off = save_lib::port::find_field(bytes_json(data), json!(name), 0)?
        .as_i64()
        .unwrap_or(-1);
    if off < 0 {
        return Err(format!("ValueError: {name} not found"));
    }
    let at = off as usize + 5;
    let width = if one_byte { 1 } else { 4 };
    let dst = data.get_mut(at..at + width).ok_or_else(|| {
        format!(
            "error: pack_into requires a buffer of at least {} bytes",
            at + width
        )
    })?;
    if one_byte {
        dst[0] = value as u8;
    } else {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

fn field_name(v: Result<Value, String>) -> Result<String, String> {
    v?.as_str()
        .map(str::to_string)
        .ok_or_else(|| "TypeError: field name".into())
}

/// `gui.py` `apply_inventory_edit` (record = NN in the field names, not the slot).
fn edit_inventory(data: &[u8], record: i64, qty: &str, dur: &str) -> Result<Vec<u8>, String> {
    let mut d = data.to_vec();
    let q = parse_int(qty, "Quantity", 1, 9999)?;
    let name = field_name(save_lib::port::inv_field_name(
        json!(record),
        json!("Quantity"),
    ))?;
    write_named_field(&mut d, &name, q as u32, false)?;
    let du = parse_int(dur, "Durability", 0, 0xFFFF_FFFF)?;
    let name = field_name(save_lib::port::inv_field_name(
        json!(record),
        json!("Durability_Current"),
    ))?;
    write_named_field(&mut d, &name, du as u32, false)?;
    Ok(d)
}

/// `gui.py` `apply_storage_edit`; quantity is split into LowQuantity | HighQuantity << 8.
fn edit_storage(data: &[u8], slot: i64, qty: &str, dur: &str) -> Result<Vec<u8>, String> {
    let mut d = data.to_vec();
    let q = parse_int(qty, "Quantity", 1, 0x3FF)?;
    let low = field_name(save_lib::port::box_field_name(
        json!(slot),
        json!("LowQuantity"),
    ))?;
    write_named_field(&mut d, &low, (q & 0xFF) as u32, true)?;
    let high = field_name(save_lib::port::box_field_name(
        json!(slot),
        json!("HighQuantity"),
    ))?;
    write_named_field(&mut d, &high, ((q >> 8) & 3) as u32, true)?;
    let du = parse_int(dur, "Durability", 0, 0xFFFF_FFFF)?;
    let name = field_name(save_lib::port::box_field_name(
        json!(slot),
        json!("Durability"),
    ))?;
    write_named_field(&mut d, &name, du as u32, false)?;
    Ok(d)
}

// ---- character writes (wave 2); each mirrors one `gui.py apply_character` step

/// `gui.py` `parse_int`: Python `int(text, 0)` (0x/0o/0b prefixes, `_` between
/// digits, no leading zeros in decimal) and a range check.
fn parse_int(text: &str, what: &str, lo: i64, hi: i64) -> Result<i64, String> {
    let not_a_number = || format!("ValueError: {what}: \"{text}\" is not a number");
    let t = text.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let lower = body.to_ascii_lowercase();
    let (radix, digits) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d.trim_start_matches('_'))
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d.trim_start_matches('_'))
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d.trim_start_matches('_'))
    } else {
        (10, lower.as_str())
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return Err(not_a_number());
    }
    let clean = digits.replace('_', "");
    if radix == 10 && clean.len() > 1 && clean.starts_with('0') && clean.bytes().any(|b| b != b'0')
    {
        return Err(not_a_number());
    }
    let v = i128::from_str_radix(&clean, radix).map_err(|_| not_a_number())?;
    let v = if neg { -v } else { v };
    if v < lo as i128 || v > hi as i128 {
        return Err(format!("ValueError: {what} must be between {lo} and {hi}"));
    }
    Ok(v as i64)
}

/// `CLASS_MAP` name for the class byte, shown with the game's spelling.
fn class_display(name: &str) -> String {
    if name == "Theif" {
        "Thief".into()
    } else {
        name.to_string()
    }
}

fn class_index(data: &[u8], off: &HashMap<String, usize>) -> Option<usize> {
    let v = read_u32(data, *off.get("class_off")?).ok()?;
    save_lib::port::CLASS_MAP
        .iter()
        .position(|(id, _)| *id == v)
}

fn edit_name(data: &[u8], name: &str) -> Result<Vec<u8>, String> {
    if name.is_empty() {
        return Err("ValueError: name cannot be empty".into());
    }
    from_bytes(&save_lib::port::update_name(bytes_json(data), json!(name))?)
}

fn edit_souls(data: &[u8], value: i64) -> Result<Vec<u8>, String> {
    from_bytes(&save_lib::port::update_souls(bytes_json(data), value)?)
}

fn edit_class(data: &[u8], class: &str) -> Result<Vec<u8>, String> {
    from_bytes(&save_lib::port::update_class(
        bytes_json(data),
        class.to_string(),
    )?)
}

fn edit_gender(data: &[u8], gender: &str) -> Result<Vec<u8>, String> {
    from_bytes(&save_lib::port::update_gender(
        bytes_json(data),
        gender.to_string(),
    )?)
}

fn edit_pool(data: &[u8], pool: &str, value: i64) -> Result<Vec<u8>, String> {
    let v = match pool {
        "hp" => save_lib::port::update_hp(bytes_json(data), value)?,
        "mp" => save_lib::port::update_mp(bytes_json(data), value)?,
        "st" => save_lib::port::update_st(bytes_json(data), value)?,
        _ => return Err(format!("ValueError: unknown pool {pool}")),
    };
    from_bytes(&v)
}

// ---- tendency (wave 5); `gui.py` refresh_tendency / apply_tendency

/// Row order of the Tendency tab: character, then World 00..06; each row is
/// (BlackWhite, LeftRight). 16 values in all.
const TENDENCY_ROWS: usize = 8;

/// `gui.py` `refresh_tendency`: every value as `f'{v:.3f}'`.
fn read_tendency(data: &[u8]) -> Result<Vec<String>, String> {
    let t = save_lib::port::get_tendency(bytes_json(data))?;
    let mut out = Vec::new();
    for r in 0..TENDENCY_ROWS {
        let key = if r == 0 {
            "character".to_string()
        } else {
            format!("world{:02}", r - 1)
        };
        for field in ["BlackWhite", "LeftRight"] {
            let v = t
                .get(&key)
                .and_then(|o| o.get(field))
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("KeyError: {key}.{field}"))?;
            out.push(format!("{v:.3}"));
        }
    }
    Ok(out)
}

/// Python `float(text)`: surrounding whitespace, `_` between digits, inf/nan.
fn py_float(text: &str) -> Option<f64> {
    let t = text.trim();
    let b = t.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            let ok =
                i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit();
            if !ok {
                return None;
            }
        }
    }
    let clean = t.replace('_', "");
    let lower = clean.to_ascii_lowercase();
    let body = lower.trim_start_matches(['+', '-']);
    // Rust also takes "infinity"/"inf"/"nan" like Python; reject what Python rejects
    if body.is_empty() || body.starts_with("0x") {
        return None;
    }
    clean.parse::<f64>().ok()
}

/// A float for the port. serde_json turns inf/nan into null (which the port
/// reads as "not given"), so non-finite values use the port's `$float` form.
fn float_json(v: f64) -> Value {
    if v.is_finite() {
        json!(v)
    } else if v.is_nan() {
        json!({ "$float": "nan" })
    } else if v > 0.0 {
        json!({ "$float": "inf" })
    } else {
        json!({ "$float": "-inf" })
    }
}

/// `gui.py` `apply_tendency`'s edit: character first, then World 00..06.
fn edit_tendency(data: &[u8], values: &[String]) -> Result<Vec<u8>, String> {
    if values.len() != TENDENCY_ROWS * 2 {
        return Err(format!("ValueError: expected {} values", TENDENCY_ROWS * 2));
    }
    let mut nums = Vec::new();
    for v in values {
        nums.push(
            py_float(v).ok_or("ValueError: Tendency values must be numbers like 0.5 or -1.0")?,
        );
    }
    // struct.pack('<f') refuses finite values that do not fit an f32
    if nums
        .iter()
        .any(|v| v.is_finite() && (*v as f32).is_infinite())
    {
        return Err("OverflowError: float too large to pack with f format".into());
    }
    let mut d = from_bytes(&save_lib::port::set_character_tendency(
        bytes_json(data),
        Some(float_json(nums[0])),
        Some(float_json(nums[1])),
    )?)?;
    for w in 0..TENDENCY_ROWS - 1 {
        d = from_bytes(&save_lib::port::set_world_tendency(
            bytes_json(&d),
            w as i64,
            Some(float_json(nums[2 + 2 * w])),
            Some(float_json(nums[3 + 2 * w])),
        )?)?;
    }
    Ok(d)
}

fn apply_build(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = data.to_vec();
    for (name, value) in [("Vitality", 15.0), ("Strength", 12.0), ("Endurance", 18.0)] {
        let v = save_lib::port::update_stats(bytes_json(&out), name.to_string(), value)?;
        out = from_bytes(&v)?;
    }
    Ok(out)
}

fn spawn(
    data: &[u8],
    name: &str,
    kind: &str,
    quantity: i64,
    durability: Option<i64>,
    id: Option<u32>,
) -> Result<Vec<u8>, String> {
    let dur = durability.unwrap_or_else(|| {
        if kind == "Weapon" || kind == "Armor" {
            300
        } else {
            0
        }
    });
    let mut req = json!({
        "name": name,
        "type": kind,
        "quantity": quantity,
        "durability": dur,
        "sort_id": 0
    });
    if let Some(id) = id {
        req["id"] = json!(id);
    }
    let v = save_lib::port::spawn_items(bytes_json(data), json!([req]), false)?;
    from_bytes(&v)
}

#[derive(Clone)]
struct CatalogEntry {
    name: String,
    kind: String,
    id: u32,
    variants: Vec<(u32, String)>,
}

fn load_catalog() -> Vec<CatalogEntry> {
    let raw: Value =
        serde_json::from_str(include_str!("../assets/items.json")).unwrap_or(Value::Null);
    let Some(list) = raw.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for v in list {
        let Some(name) = v.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(kind) = v.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some(id) = v.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let variants = v
            .get("variants")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        Some((
                            x.get("id")?.as_u64()? as u32,
                            x.get("name")?.as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(CatalogEntry {
            name: name.to_string(),
            kind: kind.to_string(),
            id: id as u32,
            variants,
        });
    }
    // Magic: spells + miracles from the same table gui.py uses (`spells.json`)
    let spells: Value =
        serde_json::from_str(include_str!("../../../json/spells.json")).unwrap_or(Value::Null);
    if let Some(map) = spells.as_object() {
        for (name, id) in map {
            if let Some(id) = id.as_u64() {
                out.push(CatalogEntry {
                    name: name.clone(),
                    kind: "Magic".into(),
                    id: id as u32,
                    variants: vec![(id as u32, name.clone())],
                });
            }
        }
    }
    out
}

fn empty_cell() -> ItemCell {
    ItemCell {
        name: SharedString::from(""),
        kind: SharedString::from(""),
        id: 0,
        icon: Image::default(),
        present: false,
        has_icon: false,
        owned: SharedString::from(""),
        selected: false,
    }
}

mod icons {
    include!(concat!(env!("OUT_DIR"), "/icons.rs"));
}

/// Decodes an embedded `<prefix>-<id>.webp` icon.
fn embedded_icon(name: &str) -> Option<Image> {
    let i = icons::ICONS
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()?;
    let rgba = image::load_from_memory_with_format(icons::ICONS[i].1, image::ImageFormat::WebP)
        .ok()?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
    Some(Image::from_rgba8(buf))
}

thread_local! {
    static ICON_CACHE: RefCell<HashMap<(String, u32), (Image, bool)>> = RefCell::new(HashMap::new());
}

fn icon_for_id(kind: &str, id: u32) -> (Image, bool) {
    let key = (kind.to_string(), id);
    if let Some(hit) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let prefix = match kind {
        "Armor" => "A",
        "Good" => "G",
        "Ring" => "R",
        "Spell" | "Magic" => "S",
        _ => "W",
    };
    let result = match embedded_icon(&format!("{prefix}-{id}")) {
        Some(img) => (img, true),
        None => (Image::default(), false),
    };
    ICON_CACHE.with(|c| {
        c.borrow_mut().insert(key, result.clone());
    });
    result
}

/// One entry of the Add Items list: the shown variant (`id`, `name`) and the
/// catalog entry it belongs to (`base`).
#[derive(Clone, PartialEq, Debug)]
struct Pick {
    kind: String,
    name: String,
    id: u32,
    base: u32,
}

#[derive(Default)]
struct AddUi {
    picks: Vec<Pick>,
    listed: Vec<Pick>,
    variants: Vec<(u32, String)>,
    variant_index: usize,
}

const ADD_KINDS: [&str; 5] = ["Weapon", "Armor", "Ring", "Good", "Magic"];

fn type_bits(kind: &str) -> Option<u32> {
    TYPE_TABLES
        .iter()
        .find(|(_, n, _)| *n == kind)
        .map(|(b, _, _)| *b)
}

/// `gui.py` `JUNK_RE` (`test|dummy|debug|\?|ERROR|\(Nothing|Invoke Magic`, case-insensitive).
fn is_junk(name: &str) -> bool {
    let l = name.to_lowercase();
    [
        "test",
        "dummy",
        "debug",
        "?",
        "error",
        "(nothing",
        "invoke magic",
    ]
    .iter()
    .any(|p| l.contains(p))
}

/// `gui.py` `_owned_map`: {(type, id): durability}, storage box first, inventory wins.
fn owned_map(data: &[u8]) -> HashMap<(u32, u32), u64> {
    let mut out = HashMap::new();
    if data.is_empty() {
        return out;
    }
    let boxed = save_lib::port::parse_storage_box(bytes_json(data))
        .ok()
        .and_then(|v| v.get("$tuple")?.get(0)?.as_array().cloned())
        .unwrap_or_default();
    let inv = save_lib::port::parse_inventory(bytes_json(data))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    for obj in boxed.iter().chain(inv.iter()) {
        let key = (
            attr_u64(obj, "item_type") as u32,
            attr_u64(obj, "item_id") as u32,
        );
        out.insert(key, attr_u64(obj, "durability"));
    }
    out
}

/// `gui.py` `_learned_spells`.
fn learned_spells(data: &[u8]) -> std::collections::HashSet<u32> {
    let mut out = std::collections::HashSet::new();
    if data.is_empty() {
        return out;
    }
    // the port returns Python's {int: int} as {"$dict": [[spell_id, state], ...]}
    let states = save_lib::port::get_magic_states(bytes_json(data)).unwrap_or(Value::Null);
    let pairs = states
        .get("$dict")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for pair in pairs {
        let (Some(id), Some(state)) = (
            pair.get(0).and_then(Value::as_u64),
            pair.get(1).and_then(Value::as_u64),
        ) else {
            continue;
        };
        if state & 0x2 != 0 {
            out.insert(id as u32);
        }
    }
    out
}

/// `gui.py` `_catalog_rows` over the catalog (upgrades are variants of one card).
fn listed_picks(
    catalog: &[CatalogEntry],
    kind: &str,
    search: &str,
    hide_junk: bool,
    hide_owned: bool,
    data: &[u8],
) -> Vec<Pick> {
    let needle = search.trim().to_lowercase();
    let owned = if hide_owned {
        owned_map(data)
    } else {
        HashMap::new()
    };
    let learned = if hide_owned {
        learned_spells(data)
    } else {
        Default::default()
    };
    let kinds: Vec<&str> = if kind == "All" {
        ADD_KINDS.to_vec()
    } else {
        vec![kind]
    };
    let mut out = Vec::new();
    for k in kinds {
        for e in catalog.iter().filter(|e| e.kind == k) {
            let chosen = if needle.is_empty() {
                Some((e.id, e.name.clone()))
            } else {
                e.variants
                    .iter()
                    .find(|(_, n)| n.to_lowercase().contains(&needle))
                    .cloned()
                    .or_else(|| {
                        e.name
                            .to_lowercase()
                            .contains(&needle)
                            .then(|| (e.id, e.name.clone()))
                    })
            };
            let Some((id, name)) = chosen else { continue };
            if hide_junk && is_junk(&name) {
                continue;
            }
            if hide_owned {
                let mine = if k == "Magic" {
                    learned.contains(&id)
                } else {
                    type_bits(k).is_some_and(|b| owned.contains_key(&(b, id)))
                };
                if mine {
                    continue;
                }
            }
            out.push(Pick {
                kind: k.to_string(),
                name,
                id,
                base: e.id,
            });
        }
    }
    out
}

fn is_picked(add: &AddUi, kind: &str, base: u32) -> bool {
    add.picks.iter().any(|p| p.kind == kind && p.base == base)
}

/// Rebuilds the card grid from the filters and the open save.
fn rebuild_catalog_rows(win: &MainWindow, catalog: &[CatalogEntry], add: &mut AddUi, data: &[u8]) {
    add.listed = listed_picks(
        catalog,
        &win.get_item_kind(),
        &win.get_search(),
        win.get_hide_junk(),
        win.get_hide_owned(),
        data,
    );
    let owned = owned_map(data);
    let learned = learned_spells(data);
    let mut cells: std::collections::VecDeque<ItemCell> = add
        .listed
        .iter()
        .map(|p| {
            let (icon, has_icon) = icon_for_id(&p.kind, p.id);
            let owned_text = if p.kind == "Magic" {
                if learned.contains(&p.id) {
                    "learned".to_string()
                } else {
                    String::new()
                }
            } else {
                type_bits(&p.kind)
                    .and_then(|b| owned.get(&(b, p.id)))
                    .map(|d| format!("owned · {d}"))
                    .unwrap_or_default()
            };
            ItemCell {
                name: SharedString::from(p.name.as_str()),
                kind: SharedString::from(p.kind.as_str()),
                id: p.id as i32,
                icon,
                present: true,
                has_icon,
                owned: owned_text.into(),
                selected: is_picked(add, &p.kind, p.base),
            }
        })
        .collect();
    let mut rows = Vec::new();
    while !cells.is_empty() {
        let mut row = CatalogRow {
            c0: empty_cell(),
            c1: empty_cell(),
            c2: empty_cell(),
            c3: empty_cell(),
            c4: empty_cell(),
            c5: empty_cell(),
        };
        for slot in [
            &mut row.c0,
            &mut row.c1,
            &mut row.c2,
            &mut row.c3,
            &mut row.c4,
            &mut row.c5,
        ] {
            if let Some(cell) = cells.pop_front() {
                *slot = cell;
            }
        }
        rows.push(row);
    }
    win.set_catalog_rows(ModelRc::new(VecModel::from(rows)));
    win.set_listed_count(add.listed.len() as i32);
    selection_ui(win, add);
}

/// Updates the selected flags in place (no new model, so the grid keeps its scroll).
fn refresh_picked_flags(win: &MainWindow, add: &AddUi) {
    let model = win.get_catalog_rows();
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        let mut changed = false;
        for cell in [
            &mut row.c0,
            &mut row.c1,
            &mut row.c2,
            &mut row.c3,
            &mut row.c4,
            &mut row.c5,
        ] {
            if !cell.present {
                continue;
            }
            let base = add
                .listed
                .iter()
                .find(|p| p.kind == cell.kind.as_str() && p.id == cell.id as u32)
                .map(|p| p.base)
                .unwrap_or(cell.id as u32);
            let sel = is_picked(add, cell.kind.as_str(), base);
            if cell.selected != sel {
                cell.selected = sel;
                changed = true;
            }
        }
        if changed {
            model.set_row_data(i, row);
        }
    }
    selection_ui(win, add);
}

fn selection_ui(win: &MainWindow, add: &AddUi) {
    let n = add.picks.len();
    win.set_selection_count(n as i32);
    win.set_has_selection(n > 0);
    win.set_has_magic_selection(add.picks.iter().any(|p| p.kind == "Magic"));
    let label = match n {
        0 => String::new(),
        1 => add.picks[0].name.clone(),
        _ => format!("{n} selected"),
    };
    win.set_selected_name(label.into());
    let single_variants = n == 1 && add.variants.len() > 1;
    win.set_variant_count(if single_variants {
        add.variants.len() as i32
    } else {
        0
    });
    win.set_variant_index(add.variant_index as i32);
}

/// `gui.py` `_add_selected`: prefill durability for a single weapon/armor/ring/good.
fn prefill_durability(win: &MainWindow, add: &AddUi, data: &[u8]) {
    let [p] = add.picks.as_slice() else { return };
    if p.kind == "Magic" {
        return;
    }
    let owned = owned_map(data);
    let have = type_bits(&p.kind).and_then(|b| owned.get(&(b, p.id)));
    let text = match have {
        Some(d) => d.to_string(),
        None if p.kind == "Good" || p.kind == "Ring" => "0".into(),
        None => String::new(),
    };
    win.set_add_dur(text.into());
}

/// What `gui.py` `_add_items` would do with `picks`.
struct AddPlan {
    requests: Vec<Value>,
    spells: Vec<u32>,
    broken: Vec<String>,
    storage: bool,
    message: String,
}

fn plan_add(
    data: &[u8],
    picks: &[Pick],
    storage: bool,
    qty_text: &str,
    dur_text: &str,
) -> Result<AddPlan, String> {
    let spells: Vec<u32> = picks
        .iter()
        .filter(|p| p.kind == "Magic")
        .map(|p| p.id)
        .collect();
    let items: Vec<&Pick> = picks.iter().filter(|p| p.kind != "Magic").collect();
    if !spells.is_empty() && items.is_empty() {
        let n = spells.len();
        return Ok(AddPlan {
            requests: Vec::new(),
            spells,
            broken: Vec::new(),
            storage,
            message: format!("Learned {n} spell(s)/miracle(s)"),
        });
    }
    let max_q = if storage { 0x3FF } else { 99 };
    let qty = parse_int(qty_text, "Quantity", 1, max_q)?;
    let dur_text = dur_text.trim();
    let dur = if dur_text.is_empty() {
        None
    } else {
        Some(parse_int(dur_text, "Durability", 0, 0xFFFF_FFFF)?)
    };
    let owned = owned_map(data);
    let single = items.len() == 1;
    let mut requests = Vec::new();
    let mut broken = Vec::new();
    for p in &items {
        let bits =
            type_bits(&p.kind).ok_or_else(|| format!("ValueError: type not known: {}", p.kind))?;
        let have = owned.get(&(bits, p.id)).map(|&d| d as i64);
        let d = if p.kind == "Good" || p.kind == "Ring" {
            if !single || dur.is_none() {
                Some(0)
            } else {
                dur
            }
        } else if have.is_some() && (dur.is_none() || !single) {
            have
        } else {
            if dur.is_none() {
                broken.push(p.name.clone());
            }
            dur
        };
        let q = if single || p.kind == "Good" { qty } else { 1 };
        requests.push(json!({
            "name": p.name,
            "type": p.kind,
            "quantity": q,
            "durability": d.unwrap_or(0),
            "id": p.id,
        }));
    }
    let place = if storage { "storage box" } else { "inventory" };
    let what = if single {
        format!("{} x{qty}", items[0].name)
    } else {
        format!("{} items", items.len())
    };
    let extra = if spells.is_empty() {
        String::new()
    } else {
        format!(" and learned {} spell(s)", spells.len())
    };
    Ok(AddPlan {
        requests,
        spells,
        broken,
        storage,
        message: format!("Added {what} to the {place}{extra}"),
    })
}

fn run_add(data: &[u8], plan: &AddPlan) -> Result<Vec<u8>, String> {
    let mut d = data.to_vec();
    if !plan.requests.is_empty() {
        let reqs = Value::Array(plan.requests.clone());
        let v = if plan.storage {
            save_lib::port::spawn_items_storage(bytes_json(&d), reqs)?
        } else {
            save_lib::port::spawn_items(bytes_json(&d), reqs, false)?
        };
        d = from_bytes(&v)?;
    }
    if !plan.spells.is_empty() {
        d = from_bytes(&save_lib::port::learn_spells(
            bytes_json(&d),
            json!(plan.spells),
        )?)?;
    }
    Ok(d)
}

fn forget(data: &[u8], spells: &[u32]) -> Result<Vec<u8>, String> {
    from_bytes(&save_lib::port::forget_spells(
        bytes_json(data),
        json!(spells),
    )?)
}

/// CLI picks: `Kind|Name` (catalog variant name, or a spells.json name for Magic).
fn resolve_pick(catalog: &[CatalogEntry], text: &str) -> Result<Pick, String> {
    let (kind, name) = text
        .split_once('|')
        .ok_or_else(|| format!("ValueError: pick must be Kind|Name: {text}"))?;
    for e in catalog.iter().filter(|e| e.kind == kind) {
        if let Some((id, n)) = e.variants.iter().find(|(_, n)| n == name) {
            return Ok(Pick {
                kind: kind.into(),
                name: n.clone(),
                id: *id,
                base: e.id,
            });
        }
    }
    Err(format!("ValueError: not in the catalog: {text}"))
}

/// The open save, like `gui.py`'s `self.data / self.path / self.dirty` (ADR-010).
#[derive(Default)]
struct Session {
    data: Vec<u8>,
    path: String,
    dirty: bool,
}

type Shared = Rc<RefCell<Session>>;

/// What the modal's confirm button runs next.
type PendingAction = Rc<RefCell<Option<Box<dyn FnOnce()>>>>;

/// Native message boxes stay invisible under the frameless Slint window, so
/// errors and confirmations use the themed in-app modal.
fn show_error(win: &MainWindow, title: &str, text: &str) {
    let text = text.strip_prefix("ValueError: ").unwrap_or(text);
    win.set_modal_title(title.into());
    win.set_modal_text(text.into());
    win.set_modal_confirm("OK".into());
    win.set_modal_danger(false);
    win.set_modal_has_cancel(false);
    win.set_modal_open(true);
}

/// A yes/no question in the modal; `action` runs on confirm.
fn ask_confirm(
    win: &MainWindow,
    pending: &PendingAction,
    title: &str,
    text: &str,
    confirm: &str,
    danger: bool,
    action: Box<dyn FnOnce()>,
) {
    *pending.borrow_mut() = Some(action);
    win.set_modal_title(title.into());
    win.set_modal_text(text.into());
    win.set_modal_confirm(confirm.into());
    win.set_modal_danger(danger);
    win.set_modal_has_cancel(true);
    win.set_modal_open(true);
}

/// `gui.py` `_confirm_discard`, asked through the modal.
fn ask_discard(win: &MainWindow, pending: &PendingAction, action: Box<dyn FnOnce()>) {
    ask_confirm(
        win,
        pending,
        "Unsaved changes",
        "Discard unsaved changes?",
        "Discard",
        true,
        action,
    );
}

fn open_with_dialog(win: &MainWindow, sess: &Shared) {
    let current = sess.borrow().path.clone();
    let mut dialog = rfd::FileDialog::new().set_title("Open USR-DATA");
    if let Some(dir) = std::path::Path::new(&current).parent() {
        dialog = dialog.set_directory(dir);
    }
    let Some(file) = dialog.pick_file() else {
        return;
    };
    let selected = file.to_string_lossy().into_owned();
    if let Err(e) = load_into(win, &selected, sess) {
        show_error(
            win,
            "OPEN FAILED",
            &format!(
                "Could not read this save:
{e}"
            ),
        );
    }
}

fn stat_offset(data: &[u8], index: usize) -> Result<(&'static str, usize), String> {
    let (_, stat) = STAT_KEYS
        .get(index)
        .ok_or_else(|| format!("IndexError: stat {index}"))?;
    let offsets = parse_offsets(data)?;
    let off = offsets
        .get(&format!("{stat}_off"))
        .copied()
        .ok_or_else(|| format!("KeyError: {stat}_off"))?;
    Ok((stat, off))
}

/// Refreshes every view from the bytes (`gui.py` `refresh_all`).
fn refresh_view(win: &MainWindow, data: &[u8]) -> Result<(), String> {
    let offsets = parse_offsets(data)?;
    let stats: Vec<StatRow> = build_stat_rows(data, &offsets);
    let sum: i32 = stats.iter().map(|s| s.value).sum();
    let (left, right) = stats.split_at(4.min(stats.len()));
    win.set_stats_left(ModelRc::new(VecModel::from(left.to_vec())));
    win.set_stats_right(ModelRc::new(VecModel::from(right.to_vec())));
    refresh_lists(win, data);
    win.set_soul_level(sum - 80);
    let souls = match offsets.get("souls_off") {
        Some(&off) => read_u32(data, off).unwrap_or(0) as i32,
        None => 0,
    };
    win.set_souls(souls);
    let souls_u32 = offsets
        .get("souls_off")
        .and_then(|&o| read_u32(data, o).ok())
        .unwrap_or(0);
    win.set_souls_text(souls_u32.to_string().into());
    win.set_char_name(SharedString::from(character_name(data, &offsets)));
    let class = class_index(data, &offsets)
        .map(|i| class_display(save_lib::port::CLASS_MAP[i].1))
        .unwrap_or_default();
    win.set_char_class(class.into());
    let gender = match offsets.get("gender_off_0").and_then(|&o| data.get(o)) {
        Some(1) => "Male",
        Some(0) => "Female",
        _ => "",
    };
    win.set_char_gender(gender.into());
    let pool = |key: &str| -> SharedString {
        offsets
            .get(key)
            .and_then(|&o| read_u32(data, o).ok())
            .map(|v| v.to_string())
            .unwrap_or_default()
            .into()
    };
    fill_tendency(win, data);
    win.set_hp_text(pool("hp_off_2"));
    win.set_mp_text(pool("mp_off_2"));
    win.set_st_text(pool("st_off_2"));
    Ok(())
}

/// Puts the save's tendency values into the tab (also `Revert`).
fn fill_tendency(win: &MainWindow, data: &[u8]) {
    match read_tendency(data) {
        Ok(vals) => {
            let rows: Vec<TendencyRow> = (0..TENDENCY_ROWS)
                .map(|r| TendencyRow {
                    label: if r == 0 {
                        "Character".into()
                    } else {
                        format!("World {:02}", r - 1).into()
                    },
                    black_white: vals[2 * r].clone().into(),
                    left_right: vals[2 * r + 1].clone().into(),
                })
                .collect();
            win.set_tendency(ModelRc::new(VecModel::from(rows)));
            win.set_tendency_error("".into());
        }
        Err(e) => win.set_tendency_error(format!("Tendency not readable: {e}").into()),
    }
}

/// `gui.py` `_apply`: run an edit on a copy, keep it only if the result still parses.
fn apply_edit(
    win: &MainWindow,
    sess: &Shared,
    msg: &str,
    edit: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
) -> bool {
    let data = sess.borrow().data.clone();
    if data.is_empty() {
        win.set_status("Open a save first.".into());
        return false;
    }
    let result = edit(&data).and_then(|new| parse_offsets(&new).map(|_| new));
    match result {
        Ok(new) => {
            if let Err(e) = refresh_view(win, &new) {
                show_error(win, "EDIT FAILED", &e);
                return false;
            }
            let mut s = sess.borrow_mut();
            s.data = new;
            s.dirty = true;
            win.set_dirty(true);
            win.set_status(format!("{msg} (not saved yet)").into());
            true
        }
        Err(e) => {
            show_error(win, "EDIT FAILED", &e);
            false
        }
    }
}

fn load_into(win: &MainWindow, path: &str, sess: &Shared) -> Result<(), String> {
    let data = load_save(path)?;
    refresh_view(win, &data)?; // validates that this is a save we understand
    win.set_save_path(SharedString::from(display_path(path)));
    win.set_loaded(true);
    win.set_dirty(false);
    win.set_inv_sel_key(-1);
    win.set_box_sel_key(-1);
    win.set_status(format!("Loaded: {} ({} bytes)", display_path(path), data.len()).into());
    remember_save(path);
    *sess.borrow_mut() = Session {
        data,
        path: path.to_string(),
        dirty: false,
    };
    Ok(())
}

fn save_current(win: &MainWindow, sess: &Shared) {
    let (data, path) = {
        let s = sess.borrow();
        (s.data.clone(), s.path.clone())
    };
    if data.is_empty() {
        win.set_status("Open a save first.".into());
        return;
    }
    match write_save(&path, &data) {
        Ok(out) => {
            let mut s = sess.borrow_mut();
            s.data = out;
            s.dirty = false;
            win.set_dirty(false);
            win.set_status(format!("Saved {} (old file kept as .bak)", display_path(&path)).into());
        }
        Err(e) => show_error(win, "SAVE FAILED", &e),
    }
}

fn cli_main(cli: Cli, path: &str) -> Result<(), String> {
    let data = load_save(path)?;
    let out = match cli.command {
        Some(Commands::ApplyBuild) => apply_build(&data)?,
        Some(Commands::SetName { name }) => edit_name(&data, &name)?,
        Some(Commands::SetTendency { values }) => edit_tendency(&data, &values)?,
        Some(Commands::Add {
            dest,
            qty,
            dur,
            picks,
        }) => {
            let catalog = load_catalog();
            let picks = picks
                .iter()
                .map(|p| resolve_pick(&catalog, p))
                .collect::<Result<Vec<_>, _>>()?;
            let plan = plan_add(&data, &picks, dest == "Storage", &qty, &dur)?;
            if !plan.broken.is_empty() {
                eprintln!(
                    "warning: {} item(s) arrive broken (durability 0)",
                    plan.broken.len()
                );
            }
            println!("{}", plan.message);
            run_add(&data, &plan)?
        }
        Some(Commands::Forget { picks }) => {
            let catalog = load_catalog();
            let ids = picks
                .iter()
                .map(|p| resolve_pick(&catalog, p).map(|p| p.id))
                .collect::<Result<Vec<_>, _>>()?;
            forget(&data, &ids)?
        }
        Some(Commands::SetInv { record, qty, dur }) => edit_inventory(&data, record, &qty, &dur)?,
        Some(Commands::DelInv { records }) => save_lib::port::remove_inventory_items(&data, &records)?,
        Some(Commands::DelBox { slots }) => save_lib::port::remove_storage_items(&data, &slots)?,
        Some(Commands::InvLevel { record, delta }) => {
            let v = save_lib::port::parse_inventory(bytes_json(&data))?;
            let obj = v.get(record).ok_or("no such inventory record")?;
            let (bits, id) = (attr_u64(obj, "item_type") as u32, attr_u64(obj, "item_id") as u32);
            let new_id = step_variant_id(bits, id, delta)?;
            println!("{} -> {}", item_name(bits, id), item_name(bits, new_id));
            save_lib::port::set_inventory_item_id(&data, record, new_id)?
        }
        Some(Commands::BoxLevel { slot, delta }) => {
            let v = save_lib::port::parse_storage_box(bytes_json(&data))?;
            let list = v.get("$tuple").and_then(|t| t.get(0)).and_then(Value::as_array).cloned().unwrap_or_default();
            let obj = list.iter().find(|o| attr_u64(o, "slot") as usize == slot).ok_or("no such storage entry")?;
            let (bits, id) = (attr_u64(obj, "item_type") as u32, attr_u64(obj, "item_id") as u32);
            let new_id = step_variant_id(bits, id, delta)?;
            println!("{} -> {}", item_name(bits, id), item_name(bits, new_id));
            save_lib::port::set_storage_item_id(&data, slot, new_id)?
        }
        Some(Commands::SetBox { slot, qty, dur }) => edit_storage(&data, slot, &qty, &dur)?,
        Some(Commands::SetSouls { value }) => edit_souls(&data, value)?,
        Some(Commands::SetClass { class }) => edit_class(&data, &class)?,
        Some(Commands::SetGender { gender }) => edit_gender(&data, &gender)?,
        Some(Commands::SetPool { pool, value }) => edit_pool(&data, &pool, value)?,
        Some(Commands::SetStat { name, value }) => {
            if !(1..=99).contains(&value) {
                return Err(format!("ValueError: {name} must be 1..99"));
            }
            from_bytes(&save_lib::port::update_stats(
                bytes_json(&data),
                name,
                value as f64,
            )?)?
        }
        Some(Commands::Spawn {
            name,
            kind,
            quantity,
            durability,
        }) => spawn(&data, &name, &kind, quantity, durability, None)?,
        None => {
            println!("Use without subcommands to open the GUI, or: apply-build | spawn");
            return Ok(());
        }
    };
    write_save(path, &out)?;
    println!("saved {path} (backup {path}.bak)");
    Ok(())
}

fn gui_main(path: Option<String>, tab: Option<i32>) -> Result<(), String> {
    let window = MainWindow::new().map_err(|e| e.to_string())?;
    if let Some(t) = tab {
        window.set_active_tab(t);
    }
    let sess: Shared = Rc::new(RefCell::new(Session {
        path: path.clone().unwrap_or_default(),
        ..Session::default()
    }));

    let pending: PendingAction = Rc::new(RefCell::new(None));

    let weak = window.as_weak();
    let s = sess.clone();
    let pend = pending.clone();
    window.on_open_save(move || {
        let Some(win) = weak.upgrade() else { return };
        if s.borrow().dirty {
            let (w2, s2) = (weak.clone(), s.clone());
            ask_discard(
                &win,
                &pend,
                Box::new(move || {
                    if let Some(win) = w2.upgrade() {
                        open_with_dialog(&win, &s2);
                    }
                }),
            );
        } else {
            open_with_dialog(&win, &s);
        }
    });

    let weak = window.as_weak();
    let pend = pending.clone();
    window.on_modal_accept(move || {
        if let Some(win) = weak.upgrade() {
            win.set_modal_open(false);
        }
        let action = pend.borrow_mut().take();
        if let Some(action) = action {
            action();
        }
    });

    let weak = window.as_weak();
    let pend = pending.clone();
    window.on_modal_dismiss(move || {
        *pend.borrow_mut() = None;
        if let Some(win) = weak.upgrade() {
            win.set_modal_open(false);
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_step_stat(move |index, delta| {
        let Some(win) = weak.upgrade() else { return };
        let data = s.borrow().data.clone();
        let Ok((stat, off)) = stat_offset(&data, index as usize) else {
            return;
        };
        let current = read_u32(&data, off).unwrap_or(1) as i64;
        let next = (current + delta as i64).clamp(1, 99);
        if next == current {
            return;
        }
        apply_edit(&win, &s, &format!("{stat} {current} → {next}"), |d| {
            from_bytes(&save_lib::port::update_stats(
                bytes_json(d),
                stat.to_string(),
                next as f64,
            )?)
        });
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_commit_name(move |text| {
        let Some(win) = weak.upgrade() else { return };
        let name = text.to_string();
        apply_edit(&win, &s, &format!("Name → {name}"), |d| {
            edit_name(d, &name)
        });
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_commit_souls(move |text| {
        let Some(win) = weak.upgrade() else { return };
        match parse_int(&text, "Souls", 0, 0xFFFF_FFFF) {
            Ok(v) => {
                apply_edit(&win, &s, &format!("Souls → {v}"), |d| edit_souls(d, v));
            }
            Err(e) => show_error(&win, "INVALID VALUE", &e),
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_commit_pool(move |pool, text| {
        let Some(win) = weak.upgrade() else { return };
        let what = match pool.as_str() {
            "hp" => "HP",
            "mp" => "MP",
            _ => "Stamina",
        };
        match parse_int(&text, what, 0, 0xFFFF_FFFF) {
            Ok(v) => {
                let pool = pool.to_string();
                apply_edit(&win, &s, &format!("{what} → {v}"), |d| {
                    edit_pool(d, &pool, v)
                });
            }
            Err(e) => show_error(&win, "INVALID VALUE", &e),
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_step_class(move |delta| {
        let Some(win) = weak.upgrade() else { return };
        let data = s.borrow().data.clone();
        let Ok(offsets) = parse_offsets(&data) else {
            return;
        };
        let n = save_lib::port::CLASS_MAP.len() as i32;
        let next = match class_index(&data, &offsets) {
            Some(i) => (i as i32 + delta).rem_euclid(n),
            None => 0,
        } as usize;
        let name = save_lib::port::CLASS_MAP[next].1;
        apply_edit(
            &win,
            &s,
            &format!("Class → {}", class_display(name)),
            |d| edit_class(d, name),
        );
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_set_gender(move |gender| {
        let Some(win) = weak.upgrade() else { return };
        if win.get_char_gender() == gender {
            return;
        }
        let g = gender.to_string();
        apply_edit(&win, &s, &format!("Gender → {g}"), |d| edit_gender(d, &g));
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_lists_filter(move || {
        let Some(win) = weak.upgrade() else { return };
        let data = s.borrow().data.clone();
        refresh_lists(&win, &data);
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_apply_inv(move |record, qty, dur| {
        let Some(win) = weak.upgrade() else { return };
        let slot = win.get_inv_sel_slot();
        apply_edit(&win, &s, &format!("Inventory slot {slot} updated"), |d| {
            edit_inventory(d, record as i64, &qty, &dur)
        });
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_delete_inv(move |record| {
        let Some(win) = weak.upgrade() else { return };
        let mut keys = marked_keys(&win.get_items());
        if keys.is_empty() && record >= 0 {
            keys.push(record as usize);
        }
        if keys.is_empty() {
            return;
        }
        let msg = if keys.len() == 1 {
            format!("Deleted {}", win.get_inv_sel_label())
        } else {
            format!("Deleted {} inventory items", keys.len())
        };
        if apply_edit(&win, &s, &msg, |d| {
            save_lib::port::remove_inventory_items(d, &keys)
        }) {
            win.set_inv_sel_key(-1);
            win.set_inv_marked(0);
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_delete_box(move |slot| {
        let Some(win) = weak.upgrade() else { return };
        let mut keys = marked_keys(&win.get_box_items());
        if keys.is_empty() && slot >= 0 {
            keys.push(slot as usize);
        }
        if keys.is_empty() {
            return;
        }
        let msg = if keys.len() == 1 {
            format!("Deleted {}", win.get_box_sel_label())
        } else {
            format!("Deleted {} storage entries", keys.len())
        };
        if apply_edit(&win, &s, &msg, |d| {
            save_lib::port::remove_storage_items(d, &keys)
        }) {
            win.set_box_sel_key(-1);
            win.set_box_marked(0);
        }
    });

    let weak = window.as_weak();
    window.on_mark_row(move |list, index, sel_key| {
        let Some(win) = weak.upgrade() else { return };
        let model = if list == 1 { win.get_items() } else { win.get_box_items() };
        let none_marked = marked_keys(&model).is_empty();
        if none_marked && sel_key >= 0 {
            // the plain-clicked row becomes the first member of the multi-selection
            for i in 0..model.row_count() {
                if let Some(mut r) = model.row_data(i)
                    && r.key == sel_key
                    && i != index as usize
                {
                    r.marked = true;
                    model.set_row_data(i, r);
                }
            }
        }
        if let Some(mut r) = model.row_data(index as usize) {
            r.marked = !r.marked;
            model.set_row_data(index as usize, r);
        }
        let n = marked_keys(&model).len() as i32;
        if list == 1 { win.set_inv_marked(n) } else { win.set_box_marked(n) }
    });

    let weak = window.as_weak();
    window.on_clear_marks(move |list| {
        let Some(win) = weak.upgrade() else { return };
        let model = if list == 1 { win.get_items() } else { win.get_box_items() };
        for i in 0..model.row_count() {
            if let Some(mut r) = model.row_data(i)
                && r.marked
            {
                r.marked = false;
                model.set_row_data(i, r);
            }
        }
        if list == 1 { win.set_inv_marked(0) } else { win.set_box_marked(0) }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_step_inv_variant(move |record, delta| {
        let Some(win) = weak.upgrade() else { return };
        let Some(row) = row_by_key(&win.get_items(), record) else { return };
        let bits = type_bits(&row.kind).unwrap_or(0);
        let new_id = match step_variant_id(bits, row.item_id as u32, delta) {
            Ok(id) => id,
            Err(e) => return win.set_status(e.into()),
        };
        let name = item_name(bits, new_id);
        if apply_edit(&win, &s, &format!("Slot {} is now {name}", row.slot), |d| {
            save_lib::port::set_inventory_item_id(d, record as usize, new_id)
        }) && let Some(r) = row_by_key(&win.get_items(), record)
        {
            win.set_inv_sel_label(
                format!(
                    "Slot {}:  {}{}",
                    r.slot,
                    r.name,
                    if r.equipped { "  (equipped)" } else { "" }
                )
                .into(),
            );
            win.set_inv_variant(r.variant.clone());
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_step_box_variant(move |slot, delta| {
        let Some(win) = weak.upgrade() else { return };
        let Some(row) = row_by_key(&win.get_box_items(), slot) else { return };
        let bits = type_bits(&row.kind).unwrap_or(0);
        let new_id = match step_variant_id(bits, row.item_id as u32, delta) {
            Ok(id) => id,
            Err(e) => return win.set_status(e.into()),
        };
        let name = item_name(bits, new_id);
        if apply_edit(&win, &s, &format!("Box {slot} is now {name}"), |d| {
            save_lib::port::set_storage_item_id(d, slot as usize, new_id)
        }) && let Some(r) = row_by_key(&win.get_box_items(), slot)
        {
            win.set_box_sel_label(format!("Box {}:  {}", r.slot, r.name).into());
            win.set_box_variant(r.variant.clone());
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_apply_box(move |slot, qty, dur| {
        let Some(win) = weak.upgrade() else { return };
        apply_edit(&win, &s, &format!("Storage entry {slot} updated"), |d| {
            edit_storage(d, slot as i64, &qty, &dur)
        });
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_apply_tendency(move || {
        let Some(win) = weak.upgrade() else { return };
        let model = win.get_tendency();
        let mut values = Vec::new();
        for i in 0..model.row_count() {
            if let Some(row) = model.row_data(i) {
                values.push(row.black_white.to_string());
                values.push(row.left_right.to_string());
            }
        }
        apply_edit(&win, &s, "Tendency updated", |d| edit_tendency(d, &values));
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_revert_tendency(move || {
        if let Some(win) = weak.upgrade() {
            let data = s.borrow().data.clone();
            fill_tendency(&win, &data);
        }
    });

    let weak = window.as_weak();
    window.on_edit_tendency(move |row, col, text| {
        let Some(win) = weak.upgrade() else { return };
        let model = win.get_tendency();
        if let Some(mut r) = model.row_data(row as usize) {
            if col == 0 {
                r.black_white = text;
            } else {
                r.left_right = text;
            }
            model.set_row_data(row as usize, r);
        }
    });

    let weak = window.as_weak();
    let s = sess.clone();
    window.on_save_save(move || {
        if let Some(win) = weak.upgrade() {
            save_current(&win, &s);
        }
    });

    let catalog: Rc<Vec<CatalogEntry>> = Rc::new(load_catalog());
    let add: Rc<RefCell<AddUi>> = Rc::new(RefCell::new(AddUi::default()));

    // after any add/learn/forget the owned/learned marks change
    let rebuild = {
        let (weak, cat, add, s) = (window.as_weak(), catalog.clone(), add.clone(), sess.clone());
        Rc::new(move || {
            if let Some(win) = weak.upgrade() {
                let data = s.borrow().data.clone();
                let mut add = add.borrow_mut();
                // gui.py refills the list after every edit, which drops the selection
                add.picks.clear();
                add.variants.clear();
                rebuild_catalog_rows(&win, &cat, &mut add, &data);
            }
        })
    };

    let r = rebuild.clone();
    let a = add.clone();
    window.on_filter_items(move || {
        a.borrow_mut().picks.clear();
        a.borrow_mut().variants.clear();
        r();
    });

    let (weak, cat, a, s) = (window.as_weak(), catalog.clone(), add.clone(), sess.clone());
    window.on_select_item(move |kind, id, toggle| {
        let Some(win) = weak.upgrade() else { return };
        let mut add = a.borrow_mut();
        let Some(pick) = add
            .listed
            .iter()
            .find(|p| p.kind == kind.as_str() && p.id == id as u32)
            .cloned()
        else {
            return;
        };
        if toggle {
            if let Some(i) = add
                .picks
                .iter()
                .position(|p| p.kind == pick.kind && p.base == pick.base)
            {
                add.picks.remove(i);
            } else {
                add.picks.push(pick.clone());
            }
        } else {
            add.picks = vec![pick.clone()];
        }
        add.variants.clear();
        add.variant_index = 0;
        if let [only] = add.picks.as_slice()
            && only.kind != "Magic"
            && let Some(e) = cat
                .iter()
                .find(|e| e.kind == only.kind && e.id == only.base)
        {
            let pos = e
                .variants
                .iter()
                .position(|(i, _)| *i == only.id)
                .unwrap_or(0);
            add.variants = e.variants.clone();
            add.variant_index = pos;
        }
        let data = s.borrow().data.clone();
        prefill_durability(&win, &add, &data);
        refresh_picked_flags(&win, &add);
    });

    let (weak, a, s) = (window.as_weak(), add.clone(), sess.clone());
    window.on_cycle_variant(move |delta| {
        let Some(win) = weak.upgrade() else { return };
        let mut add = a.borrow_mut();
        if add.picks.len() != 1 || add.variants.len() < 2 {
            return;
        }
        let next =
            (add.variant_index as i32 + delta).clamp(0, add.variants.len() as i32 - 1) as usize;
        let (id, name) = add.variants[next].clone();
        add.variant_index = next;
        add.picks[0].id = id;
        add.picks[0].name = name;
        let data = s.borrow().data.clone();
        prefill_durability(&win, &add, &data);
        selection_ui(&win, &add);
    });

    // `gui.py` `_add_items`: plan, warn about broken gear, then apply in memory
    let do_add: Rc<dyn Fn(Vec<Pick>)> = {
        let (weak, s, pend, r) = (
            window.as_weak(),
            sess.clone(),
            pending.clone(),
            rebuild.clone(),
        );
        Rc::new(move |picks: Vec<Pick>| {
            let Some(win) = weak.upgrade() else { return };
            let data = s.borrow().data.clone();
            if data.is_empty() {
                win.set_status("Open a save first.".into());
                return;
            }
            let storage = win.get_add_dest() == "Storage";
            let plan = match plan_add(
                &data,
                &picks,
                storage,
                &win.get_add_qty(),
                &win.get_add_dur(),
            ) {
                Ok(plan) => plan,
                Err(e) => return show_error(&win, "Bad value", &e),
            };
            let broken = plan.broken.clone();
            let apply = {
                let (weak, s, r) = (weak.clone(), s.clone(), r.clone());
                move || {
                    let Some(win) = weak.upgrade() else { return };
                    if apply_edit(&win, &s, &plan.message, |d| run_add(d, &plan)) {
                        r();
                    }
                }
            };
            if broken.is_empty() {
                apply();
            } else {
                let n = broken.len();
                let mut sample = broken
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                if n > 5 {
                    sample += " ...";
                }
                let text = format!(
                    "{n} weapon/armor item(s) have no durability set and you do not own a copy to copy it from ({sample}).\nThey will arrive broken (durability 0). Add anyway?"
                );
                ask_confirm(
                    &win,
                    &pend,
                    "No durability",
                    &text,
                    "Add anyway",
                    true,
                    Box::new(apply),
                );
            }
        })
    };

    let (weak, a, f) = (window.as_weak(), add.clone(), do_add.clone());
    window.on_add_selected(move || {
        let Some(win) = weak.upgrade() else { return };
        let picks = a.borrow().picks.clone();
        if picks.is_empty() {
            return show_error(
                &win,
                "No item",
                "Select one or more items from the list first.",
            );
        }
        f(picks);
    });

    let (weak, a, f, pend) = (
        window.as_weak(),
        add.clone(),
        do_add.clone(),
        pending.clone(),
    );
    window.on_add_all(move || {
        let Some(win) = weak.upgrade() else { return };
        let rows = a.borrow().listed.clone();
        if rows.is_empty() {
            return show_error(
                &win,
                "Nothing listed",
                "The list is empty - change the filters first.",
            );
        }
        let place = if win.get_add_dest() == "Storage" {
            "storage box"
        } else {
            "inventory"
        };
        let n_magic = rows.iter().filter(|p| p.kind == "Magic").count();
        let mut parts = Vec::new();
        if rows.len() > n_magic {
            parts.push(format!("add {} items to the {place}", rows.len() - n_magic));
        }
        if n_magic > 0 {
            parts.push(format!("learn {n_magic} spells/miracles"));
        }
        let joined = parts.join(" and ");
        let mut chars = joined.chars();
        let text = match chars.next() {
            Some(c) => c.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase() + "?",
            None => String::new(),
        };
        let f = f.clone();
        ask_confirm(
            &win,
            &pend,
            "Add all listed",
            &text,
            "Add",
            false,
            Box::new(move || f(rows)),
        );
    });

    let (weak, a, s, r) = (window.as_weak(), add.clone(), sess.clone(), rebuild.clone());
    window.on_forget_spells(move || {
        let Some(win) = weak.upgrade() else { return };
        let spells: Vec<u32> = a
            .borrow()
            .picks
            .iter()
            .filter(|p| p.kind == "Magic")
            .map(|p| p.id)
            .collect();
        if spells.is_empty() {
            return show_error(
                &win,
                "No spells",
                "Select one or more spells/miracles (Show: Magic) first.",
            );
        }
        let msg = format!("Forgot {} spell(s)", spells.len());
        if apply_edit(&win, &s, &msg, |d| forget(d, &spells)) {
            r();
        }
    });

    let weak = window.as_weak();
    window.on_minimize_window(move || {
        if let Some(win) = weak.upgrade() {
            win.window().set_minimized(true);
        }
    });

    let quit: Box<dyn Fn() -> Box<dyn FnOnce()>> = Box::new(|| {
        Box::new(|| {
            let _ = slint::quit_event_loop();
        })
    });

    let weak = window.as_weak();
    let s = sess.clone();
    let pend = pending.clone();
    window.on_close_window(move || {
        let Some(win) = weak.upgrade() else { return };
        if s.borrow().dirty {
            ask_discard(&win, &pend, quit());
        } else {
            let _ = slint::quit_event_loop();
        }
    });

    // Alt+F4 and the taskbar's "Close window" go through here
    let weak = window.as_weak();
    let s = sess.clone();
    let pend = pending.clone();
    window.window().on_close_requested(move || {
        if !s.borrow().dirty {
            return slint::CloseRequestResponse::HideWindow;
        }
        if let Some(win) = weak.upgrade() {
            ask_discard(
                &win,
                &pend,
                Box::new(|| {
                    let _ = slint::quit_event_loop();
                }),
            );
        }
        slint::CloseRequestResponse::KeepWindowShown
    });

    match &path {
        Some(p) => {
            if let Err(e) = load_into(&window, p, &sess) {
                window.set_status(format!("Could not open {}: {e}", display_path(p)).into());
            }
        }
        None => window.set_status("Open save: pick a decrypted USR-DATA file to start.".into()),
    }
    rebuild();
    window.run().map_err(|e| e.to_string())?;
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    let result = if cli.command.is_some() {
        match cli.save.clone() {
            Some(path) => cli_main(cli, &path),
            None => Err("--save <path to USR-DATA> is required for subcommands".into()),
        }
    } else {
        gui_main(cli.save.clone().or_else(remembered_save), cli.tab)
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_int;

    /// Expected values recorded from `reference-py/gui.py` `parse_int(t, 'Souls')`.
    #[test]
    fn parse_int_matches_gui_py() {
        let hi = 0xFFFF_FFFF;
        let ok = [
            ("0", 0),
            ("3506", 3506),
            (" 42 ", 42),
            ("0x1F", 31),
            ("0o17", 15),
            ("0b101", 5),
            ("1_000", 1000),
            ("00", 0),
            ("4294967295", 4_294_967_295),
            ("+7", 7),
        ];
        for (t, v) in ok {
            assert_eq!(parse_int(t, "Souls", 0, hi), Ok(v), "{t:?}");
        }
        for t in ["007", "abc", "", "1__0", "_1", "0x"] {
            assert_eq!(
                parse_int(t, "Souls", 0, hi),
                Err(format!("ValueError: Souls: \"{t}\" is not a number")),
                "{t:?}"
            );
        }
        for t in ["-5", "4294967296"] {
            assert_eq!(
                parse_int(t, "Souls", 0, hi),
                Err("ValueError: Souls must be between 0 and 4294967295".into()),
                "{t:?}"
            );
        }
        // Known difference: Python accepts non-ASCII decimal digits ("１２" -> 12).
        assert!(parse_int("１２", "Souls", 0, hi).is_err());
    }
}
