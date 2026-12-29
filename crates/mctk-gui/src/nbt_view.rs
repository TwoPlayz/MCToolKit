//! The NBT tree editor: toolbar (undo/redo, add tags by type, find), rows with type
//! badges, inline value editing, readable hints (game mode, dates, durations), and a
//! context menu for rename, reorder, copy/paste and delete.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use mctk_nbt::{Compound, Compression, Flavor, List, NamedTag, Tag, TagType};

use crate::array_view;
use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::number::{self, Number};
use crate::theme;
use crate::widgets;
use crate::workspace::EntityChange;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Seg {
    Key(String),
    Index(usize),
}

pub type TagPath = Vec<Seg>;

/// How an NBT blob is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Java(Compression),
    /// Little-endian; `Some(version)` with Bedrock's 8-byte `level.dat` header.
    Bedrock(Option<u32>),
    /// A console game rules file (.grf), shown as tags.
    Grf(mctk_console::GrfPacking),
}

thread_local! {
    /// The tags cut or copied in any tab (the editor draws on one thread), so a tag copied in one
    /// tab can be pasted in another, and into the inventory screen.
    static CLIPBOARD: std::cell::RefCell<Vec<(String, Tag)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn clip_set(items: Vec<(String, Tag)>) {
    CLIPBOARD.with(|c| *c.borrow_mut() = items);
}

/// The system clipboard, kept open (some systems drop what was copied when it closes), and the
/// text last written to or read from it. Tests leave the real one alone.
#[cfg(not(test))]
fn system_clipboard<T>(f: impl FnOnce(&mut arboard::Clipboard, &mut String) -> T) -> Option<T> {
    thread_local! {
        static SYSTEM: std::cell::RefCell<(Option<arboard::Clipboard>, String)> = const { std::cell::RefCell::new((None, String::new())) };
    }
    SYSTEM.with(|s| {
        let (clipboard, last) = &mut *s.borrow_mut();
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new().ok();
        }
        Some(f(clipboard.as_mut()?, last))
    })
}

/// Puts the copied tags on the system clipboard as SNBT text.
fn clip_publish(text: String) {
    #[cfg(not(test))]
    system_clipboard(|clipboard, last| {
        if clipboard.set_text(text.clone()).is_ok() {
            *last = text;
        }
    });
    #[cfg(test)]
    let _ = text;
}

/// Takes in SNBT copied elsewhere (another window, a command, a website), if there is some.
fn clip_sync() {
    #[cfg(not(test))]
    system_clipboard(|clipboard, last| {
        let Ok(text) = clipboard.get_text() else { return };
        if text == *last {
            return;
        }
        if let Ok(tags) = mctk_nbt::parse_snbt(&text) {
            if !tags.is_empty() {
                clip_set(tags.into_iter().map(|(name, tag)| (name.unwrap_or_else(|| "copy".into()), tag)).collect());
            }
        }
        *last = text;
    });
}

fn clip_get() -> Vec<(String, Tag)> {
    CLIPBOARD.with(|c| c.borrow().clone())
}

/// The item stack on the clipboard, when what was copied is one (a compound with an item id and a
/// count): what the inventory screen's Paste Item puts in a slot.
pub(crate) fn clipboard_stack() -> Option<Compound> {
    let items = clip_get();
    let [(_, Tag::Compound(c))] = items.as_slice() else { return None };
    let has_id = matches!(c.get("id"), Some(Tag::String(_) | Tag::Short(_) | Tag::Int(_))) || matches!(c.get("Name"), Some(Tag::String(_)));
    (has_id && (c.contains_key("count") || c.contains_key("Count"))).then(|| c.clone())
}

pub fn load(bytes: &[u8]) -> Result<(Format, NamedTag), String> {
    if mctk_console::is_grf(bytes) {
        let (packing, root) = mctk_console::grf_read(bytes).map_err(|e| e.to_string())?;
        return Ok((Format::Grf(packing), root));
    }
    if bytes.len() > 9 {
        let len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        if len == bytes.len() - 8 && bytes[8] == 0x0a {
            let version = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
            let root =
                mctk_nbt::from_bytes(&bytes[8..], Flavor::Bedrock).map_err(|e| e.to_string())?;
            return Ok((Format::Bedrock(Some(version)), root));
        }
    }
    let (compression, raw) = mctk_nbt::decompress(bytes).map_err(|e| e.to_string())?;
    match mctk_nbt::from_bytes(&raw, Flavor::Java) {
        Ok(root) => Ok((Format::Java(compression), root)),
        Err(java_err) => mctk_nbt::from_bytes(&raw, Flavor::Bedrock)
            .map(|root| (Format::Bedrock(None), root))
            .map_err(|_| java_err.to_string()),
    }
}

pub fn encode(format: Format, root: &NamedTag) -> Result<Vec<u8>, String> {
    match format {
        Format::Grf(packing) => mctk_console::grf_write(packing, root).map_err(|e| e.to_string()),
        Format::Java(c) => {
            let raw = mctk_nbt::to_bytes(root, Flavor::Java).map_err(|e| e.to_string())?;
            compress(c, raw)
        }
        Format::Bedrock(header) => {
            let body = mctk_nbt::to_bytes(root, Flavor::Bedrock).map_err(|e| e.to_string())?;
            Ok(match header {
                Some(v) => {
                    let mut out = v.to_le_bytes().to_vec();
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&body);
                    out
                }
                None => body,
            })
        }
    }
}

pub fn compress(c: Compression, raw: Vec<u8>) -> Result<Vec<u8>, String> {
    let e = |e: std::io::Error| e.to_string();
    Ok(match c {
        Compression::None => raw,
        Compression::Gzip => {
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).map_err(e)?;
            z.finish().map_err(e)?
        }
        Compression::Zlib => {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&raw).map_err(e)?;
            z.finish().map_err(e)?
        }
    })
}

fn get_mut<'a>(tag: &'a mut Tag, path: &[Seg]) -> Option<&'a mut Tag> {
    let Some((first, rest)) = path.split_first() else {
        return Some(tag);
    };
    let child = match (tag, first) {
        (Tag::Compound(c), Seg::Key(k)) => c.get_mut(k)?,
        (Tag::List(l), Seg::Index(i)) => l.get_mut(*i)?,
        _ => return None,
    };
    get_mut(child, rest)
}

/// An item's wear and where it is kept: `Damage` (a short in old worlds), `tag.Damage` before
/// 1.20.5, the `minecraft:damage` component after.
/// A Bedrock item stack names itself with `Name`, not `id`.
fn is_bedrock_item(c: &Compound) -> bool {
    matches!(c.get("Name"), Some(Tag::String(_))) && !c.contains_key("id")
}

fn damage_of(c: &Compound) -> Option<(i64, TagPath)> {
    let number = |t: Option<&Tag>| match t {
        Some(Tag::Short(v)) => Some(i64::from(*v)),
        Some(Tag::Int(v)) => Some(i64::from(*v)),
        _ => None,
    };
    if let Some(v) = number(c.get("Damage")) {
        return Some((v, vec![Seg::Key("Damage".into())]));
    }
    if let Some(v) = number(c.get("tag").and_then(|t| t.get("Damage"))) {
        return Some((v, vec![Seg::Key("tag".into()), Seg::Key("Damage".into())]));
    }
    number(c.get("components").and_then(|t| t.get("minecraft:damage")))
        .map(|v| (v, vec![Seg::Key("components".into()), Seg::Key("minecraft:damage".into())]))
}

/// The key that holds the id of an item stack, if this compound is one: `id` beside a count or
/// a slot (Java; a name, or a number in console and old worlds), `Name` beside a count (Bedrock).
fn item_id_key(tag: &Tag) -> Option<&'static str> {
    let c = tag.as_compound()?;
    let is_text = |k: &str| matches!(c.get(k), Some(Tag::String(_)));
    let counted = c.contains_key("Count") || c.contains_key("count");
    let has_id = matches!(c.get("id"), Some(Tag::String(_) | Tag::Short(_) | Tag::Int(_)));
    if has_id && (counted || c.contains_key("Slot")) {
        Some("id")
    } else if is_text("Name") && counted && c.contains_key("Damage") {
        Some("Name")
    } else {
        None
    }
}

/// Of a text that is typed or pasted into the box of a number, only what a number can have stays (the long minus too: what is copied
/// from a page can have that). Whether anything is left of `e`.
fn of_a_number(e: &mut egui::Event, floating: bool) -> bool {
    // (What is typed comes letter by letter: what a comma is there, the box decides by all of it.)
    if let egui::Event::Paste(s) = &mut *e {
        *s = if floating { number::pasted(s) } else { number::without_decimals(s).to_string() };
    }
    let (egui::Event::Text(s) | egui::Event::Paste(s)) = e else { return true };
    s.retain(|c| c.is_ascii_digit() || matches!(c, '-' | '\u{2212}' | '+') || floating && matches!(c, '.' | ',' | 'e' | 'E'));
    !s.is_empty()
}

fn default_tag(t: TagType) -> Option<Tag> {
    Some(match t {
        TagType::Byte => Tag::Byte(0),
        TagType::Short => Tag::Short(0),
        TagType::Int => Tag::Int(0),
        TagType::Long => Tag::Long(0),
        TagType::Float => Tag::Float(0.0),
        TagType::Double => Tag::Double(0.0),
        TagType::String => Tag::String(String::new()),
        TagType::ByteArray => Tag::ByteArray(Vec::new()),
        TagType::IntArray => Tag::IntArray(Vec::new()),
        TagType::LongArray => Tag::LongArray(Vec::new()),
        TagType::List => Tag::List(List::new(TagType::End)),
        TagType::Compound => Tag::Compound(Compound::new()),
        TagType::End => return None,
    })
}

fn addable() -> [(TagType, &'static str); 12] {
    [
    (TagType::Compound, t!("nbt_view.compound")),
    (TagType::List, t!("nbt_view.list")),
    (TagType::String, t!("nbt_view.string")),
    (TagType::Byte, t!("nbt_view.byte")),
    (TagType::Short, t!("nbt_view.short")),
    (TagType::Int, t!("nbt_view.int")),
    (TagType::Long, t!("nbt_view.long")),
    (TagType::Float, t!("nbt_view.float")),
    (TagType::Double, t!("nbt_view.double")),
    (TagType::ByteArray, t!("nbt_view.byte_array")),
    (TagType::IntArray, t!("nbt_view.int_array")),
    (TagType::LongArray, t!("nbt_view.long_array")),
]
}

fn type_name(t: TagType) -> &'static str {
    match t {
        TagType::Byte => t!("nbt_view.byte_2"),
        TagType::Short => t!("nbt_view.short_2"),
        TagType::Int => t!("nbt_view.int_2"),
        TagType::Long => t!("nbt_view.long_2"),
        TagType::Float => t!("nbt_view.float_2"),
        TagType::Double => t!("nbt_view.double_2"),
        TagType::String => t!("nbt_view.string_2"),
        TagType::ByteArray => t!("nbt_view.byte_array_2"),
        TagType::IntArray => t!("nbt_view.int_array_2"),
        TagType::LongArray => t!("nbt_view.long_array_2"),
        TagType::List => t!("nbt_view.list_2"),
        TagType::Compound => t!("nbt_view.compound_2"),
        TagType::End => t!("nbt_view.end"),
    }
}

/// Colors extensions name: Qt/SVG color names or #rrggbb.
pub fn named_color(name: &str) -> Option<Color32> {
    let n = name.trim().to_ascii_lowercase();
    if let Some(hex) = n.strip_prefix('#') {
        let v = u32::from_str_radix(hex, 16).ok()?;
        return (hex.len() == 6)
            .then(|| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8));
    }
    Some(match n.as_str() {
        "lime" => Color32::from_rgb(0x00, 0xFF, 0x00),
        "green" => Color32::from_rgb(0x00, 0x80, 0x00),
        "gold" => Color32::from_rgb(0xFF, 0xD7, 0x00),
        "yellow" => Color32::from_rgb(0xFF, 0xFF, 0x00),
        "orange" => Color32::from_rgb(0xFF, 0xA5, 0x00),
        "red" => Color32::from_rgb(0xFF, 0x00, 0x00),
        "darkred" => Color32::from_rgb(0x8B, 0x00, 0x00),
        "cyan" | "aqua" => Color32::from_rgb(0x00, 0xFF, 0xFF),
        "blue" => Color32::from_rgb(0x00, 0x00, 0xFF),
        "lightblue" => Color32::from_rgb(0xAD, 0xD8, 0xE6),
        "magenta" | "fuchsia" => Color32::from_rgb(0xFF, 0x00, 0xFF),
        "purple" => Color32::from_rgb(0x80, 0x00, 0x80),
        "pink" => Color32::from_rgb(0xFF, 0xC0, 0xCB),
        "white" => Color32::WHITE,
        "black" => Color32::BLACK,
        "gray" | "grey" => Color32::from_rgb(0x80, 0x80, 0x80),
        "lightgray" | "lightgrey" | "silver" => Color32::from_rgb(0xC0, 0xC0, 0xC0),
        "darkgray" | "darkgrey" => Color32::from_rgb(0xA9, 0xA9, 0xA9),
        "brown" => Color32::from_rgb(0xA5, 0x2A, 0x2A),
        _ => return None,
    })
}

/// Display order of tag types within a compound.
fn type_rank(t: TagType) -> u8 {
    match t {
        TagType::Compound => 0,
        TagType::List => 1,
        TagType::Byte => 2,
        TagType::Short => 3,
        TagType::Int => 4,
        TagType::Long => 5,
        TagType::Float => 6,
        TagType::Double => 7,
        TagType::String => 8,
        TagType::ByteArray => 9,
        TagType::IntArray => 10,
        TagType::LongArray => 11,
        TagType::End => 12,
    }
}

/// Paints the icon or letter badge for a tag type.
fn type_icon(p: &egui::Painter, r: Rect, t: TagType) {
    // The tag badges, falling back to drawn ones.
    // Number tags are a tile (or brackets) with a letter, colored for the theme; the string and
    // list pictures are light gray, so on the light theme they take the text color instead.
    let letter = match t {
        TagType::Byte | TagType::ByteArray => Some(("TAG_BYTE", 'B')),
        TagType::Short => Some(("TAG_SHORT", 'S')),
        TagType::Int | TagType::IntArray => Some(("TAG_INT", 'I')),
        TagType::Long | TagType::LongArray => Some(("TAG_LONG", 'L')),
        TagType::Float => Some(("TAG_FLOAT", 'F')),
        TagType::Double => Some(("TAG_DOUBLE", 'D')),
        _ => None,
    };
    if let Some((glyph, ch)) = letter {
        let array = matches!(t, TagType::ByteArray | TagType::IntArray | TagType::LongArray);
        if icons::tag_badge(p, r, glyph, theme::tag_letter(ch), array) {
            return;
        }
    }
    let plain = if theme::is_light() { theme::text() } else { Color32::WHITE };
    let drawn = match t {
        TagType::Compound => icons::image(p, r, "TAG_COMPOUND", Color32::WHITE),
        TagType::List => icons::image(p, r, "TAG_LIST", plain),
        TagType::String => icons::image(p, r, "TAG_STRING", plain),
        _ => false,
    };
    if drawn || t == TagType::End {
        return;
    }
    match t {
        TagType::Compound => icons::paint(p, r, Icon::Compound, theme::FOLDER),
        TagType::List => icons::paint(p, r, Icon::List, theme::text()),
        TagType::String => icons::badge(p, r, "Aa", Color32::TRANSPARENT, false),
        TagType::Byte => icons::badge(p, r, "B", theme::BADGE_BYTE, false),
        TagType::Short => icons::badge(p, r, "S", theme::BADGE_SHORT, false),
        TagType::Int => icons::badge(p, r, "I", theme::BADGE_INT, false),
        TagType::Long => icons::badge(p, r, "L", theme::BADGE_LONG, false),
        TagType::Float => icons::badge(p, r, "F", theme::BADGE_FLOAT, false),
        TagType::Double => icons::badge(p, r, "D", theme::BADGE_DOUBLE, false),
        TagType::ByteArray => icons::badge(p, r, "B", theme::BADGE_BYTE, true),
        TagType::IntArray => icons::badge(p, r, "I", theme::BADGE_INT, true),
        TagType::LongArray => icons::badge(p, r, "L", theme::BADGE_LONG, true),
        TagType::End => {}
    }
}

/// Days since 1970-01-01 → (year, month, day) (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

fn date(ms: i64) -> String {
    fn months() -> [&'static str; 12] {
    [
        t!("common.january"),
        t!("common.february"),
        t!("common.march"),
        t!("common.april"),
        t!("common.may"),
        t!("common.june"),
        t!("common.july"),
        t!("common.august"),
        t!("common.september"),
        t!("common.october"),
        t!("common.november"),
        t!("common.december"),
    ]
}
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    let (h, min) = (t / 3600, t % 3600 / 60);
    if let Some(written) = crate::i18n::date_time(y, i64::from(m), i64::from(d), h, min) {
        return written;
    }
    let (h12, ampm) = match h {
        0 => (12, t!("common.am")),
        1..=11 => (h, t!("common.am")),
        12 => (12, t!("common.pm")),
        _ => (h - 12, t!("common.pm")),
    };
    // UTC.
    format!(
        "{} {d:02}, {y}, {h12:02}:{min:02}{ampm}",
        months()[(m - 1) as usize]
    )
}

fn duration(ticks: i64) -> String {
    let s = ticks / 20;
    match s {
        0..=59 => tn!("nbt_view.seconds", s, s = s),
        60..=3599 => t!("nbt_view.minutes", value = s / 60),
        3600..=86_399 => t!("nbt_view.hours", value = format!("{:.1}", s as f64 / 3600.0)),
        _ => t!("nbt_view.days", value = format!("{:.1}", s as f64 / 86_400.0)),
    }
}

/// A readable gloss for well-known tags, shown after the value.
fn hint(key: &str, tag: &Tag) -> Option<(String, bool)> {
    let n = tag.as_i64()?;
    match key {
        "GameType" | "playerGameType" | "ForceGameType" => {
            let mode = *[t!("common.survival"), t!("common.creative"), t!("common.adventure"), t!("common.spectator")].get(n as usize)?;
            Some((mode.to_string(), true))
        }
        "Difficulty" => Some((
            [t!("common.peaceful"), t!("common.easy"), t!("common.normal"), t!("common.hard")]
                .get(n as usize)?
                .to_string(),
            true,
        )),
        "LastPlayed" if n > 100_000_000_000 => Some((date(n), false)),
        "LastPlayed" if n > 1_000_000_000 => Some((date(n * 1000), false)),
        "Time" | "DayTime" | "InhabitedTime" | "currentTick" => Some((duration(n), false)),
        _ => None,
    }
}

enum Action {
    /// A value may be edited in place from here on: the first [`Action::ChangedAt`] after it is a step of its own to undo.
    Snapshot,
    Select(TagPath),
    /// Ctrl+click: add the tag to the selection, or take it out.
    SelectMore(TagPath),
    /// Shift+click: everything from the selected tag to this one.
    SelectRange(TagPath),
    Toggle(String),
    Delete(TagPath),
    Move(TagPath, isize),
    StartRename(TagPath, String),
    Add(TagPath, TagType),
    /// Make the item stack at this path another item (its id changes, nothing else).
    SetItem(TagPath, String),
    /// Open the inventory screen on the list at this path.
    OpenInventory(TagPath),
    /// Open the map file (`map_2`) of a map item in the map editor.
    OpenMap(String),
    /// Show this place (of a player, mob, item or block entity) in the World Explorer.
    Locate([f64; 3]),
    /// Open the sign or book at this path in its text screen.
    OpenText(TagPath),
    /// Give an item, mob or container this custom name (empty: none).
    SetName(TagPath, String),
    /// Make an item never wear out (true), or wear out again.
    SetUnbreakable(TagPath, bool),
    /// Change what a block entity holds (a spawner's mob, a lock, a beacon's powers), a villager's trades, or a
    /// player's file (see mob_edit).
    EditMob(TagPath, crate::mob_edit::MobEdit),
    /// Change a mob or another entity with one of its options, exactly as the World Explorer's tools do.
    ChangeEntity(TagPath, EntityChange),
    /// Open the trades screen on the villager at this path.
    OpenTrades(TagPath),
    OpenGrf,
    OpenRules,
    /// Change an item stack's attributes or adventure-mode blocks (see item_edit).
    EditItem(TagPath, crate::item_edit::ItemEdit),
    /// Put a new item stack at the end of the list at this path.
    AddStack(TagPath, Compound),
    /// Set tags that exist to new values, as one undo step called by the text.
    SetValues(Vec<(TagPath, Tag)>, String),
    /// Give an enchantment of the item stack a level, or take it off with `None`.
    SetEnchant(TagPath, crate::enchant::EnchantEdit),
    Copy(TagPath),
    Cut(TagPath),
    Paste(TagPath),
    /// Bring a deleted tag back, or return an edited one to what it was.
    Restore(TagPath),
    /// Take back what was undone for this tag.
    RedoAt(TagPath),
    /// A value was edited in place in this tag.
    ChangedAt(TagPath),
    /// Delete the file or record this document was opened from.
    DeleteDocument,
    /// Open this array tag in the hex editor.
    OpenHex(TagPath),
    /// Open a map's colors, this array tag, in the map editor.
    EditMap(TagPath),
}

/// What has happened to a tag since the document was opened or last saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// Added: a green bar.
    Fresh,
    /// Existed already and was changed (its value or its name): an orange bar.
    Edited,
    /// Deleted but kept until the save: a red bar, faint and inactive.
    Gone,
}

/// One marked tag. `base` is the name and value Undo brings it back to: what it was before the
/// edit, or what it was when it was added.
#[derive(Clone, PartialEq)]
struct Mark {
    kind: Kind,
    path: TagPath,
    base: Option<(String, Tag)>,
}

/// Something undone that the tag it concerns can take back again: Redo in that tag's menu.
#[derive(Clone)]
enum Undone {
    /// The tag had this value (and name) before it was undone.
    Value { path: TagPath, name: String, tag: Tag },
    /// The tag had been deleted.
    Delete(TagPath),
}

impl Undone {
    fn path(&self) -> &TagPath {
        match self {
            Undone::Value { path, .. } | Undone::Delete(path) => path,
        }
    }
}

/// The paths of tags whose values differ between two trees (compounds and lists compared place by
/// place), as far as `out` has room.
fn diff_values(a: &Tag, b: &Tag, path: &mut TagPath, out: &mut Vec<TagPath>) {
    if out.len() >= 24 {
        return;
    }
    match (a, b) {
        (Tag::Compound(x), Tag::Compound(y)) => {
            for (k, va) in x {
                if let Some(vb) = y.get(k) {
                    path.push(Seg::Key(k.clone()));
                    diff_values(va, vb, path, out);
                    path.pop();
                }
            }
        }
        (Tag::List(x), Tag::List(y)) if x.len() == y.len() => {
            for i in 0..x.len() {
                if let (Some(va), Some(vb)) = (x.get(i), y.get(i)) {
                    path.push(Seg::Index(i));
                    diff_values(va, vb, path, out);
                    path.pop();
                }
            }
        }
        _ => {
            if a != b {
                out.push(path.clone());
            }
        }
    }
}

/// The marks of a document. Kept as paths; the edits that move tags update them.
#[derive(Clone, Default, PartialEq)]
struct Marks {
    list: Vec<Mark>,
}

/// A menu row whose icon is drawn white, like the other icons of the menu.
pub fn white_item(ui: &mut Ui, icon: Icon, text: &str) -> bool {
    // The strong color asks for the highlighted artwork (UNDO_h, REDO_h): white on the dark theme,
    // near-black on the light one, like the other icons of the menu.
    ctx_menu::painted(ui, text, "", true, |p, r, _| icons::paint(p, r, icon, theme::strong()))
}

fn get_ref<'a>(tag: &'a Tag, path: &[Seg]) -> Option<&'a Tag> {
    let Some((first, rest)) = path.split_first() else {
        return Some(tag);
    };
    let child = match (tag, first) {
        (Tag::Compound(c), Seg::Key(k)) => c.get(k)?,
        (Tag::List(l), Seg::Index(i)) => l.get(*i)?,
        _ => return None,
    };
    get_ref(child, rest)
}

/// A tag's name: its key, or its index in a list.
/// The text with its first letter lower case, to follow "Undid: ".
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The tag named `name` in the same compound as the tag at `p`.
fn key_beside(p: &TagPath, name: &str) -> TagPath {
    let mut c = p[..p.len().saturating_sub(1)].to_vec();
    c.push(Seg::Key(name.to_string()));
    c
}

/// A dimension number as the three the map editor offers: 0 Overworld, -1 Nether, 1 End.
fn dim_index(v: i32) -> usize {
    match v {
        -1 => 1,
        1 => 2,
        _ => 0,
    }
}

/// The version of Java a document says it is of. (A schematic can keep it elsewhere, and level.dat has it in `Data`. The players of a newer
/// console game say one too, but are not saved as that has them: their UUID is text.)
fn version_of(root: &Tag) -> Option<i64> {
    let said = |t: &Tag, key: &str| t.get(key).and_then(Tag::as_i64);
    let inside = || ["Schematic", "Data"].iter().find_map(|k| said(root.get(k)?, "DataVersion"));
    let version = said(root, "DataVersion").or_else(|| said(root, "MinecraftDataVersion")).or_else(inside);
    version.filter(|_| !matches!(root.get("UUID"), Some(Tag::String(_))))
}

/// An item stack: a compound with an `id` (a name, or a number in console and old worlds) or Bedrock
/// `Name`, and a `count` or `Count`. Gives the id as Java's name and the count.
fn item_stack(c: &Compound) -> Option<(String, Option<i64>)> {
    let count = c.get("count").or_else(|| c.get("Count"))?.as_i64();
    let damage = match c.get("Damage") {
        Some(Tag::Short(d)) => *d as u16,
        _ => 0,
    };
    let id = match (c.get("id"), c.get("Name")) {
        // The current console games hold the id as text: the number (`"5"`) or, as Java 1.8 to 1.12, the name of then
        // (`minecraft:planks`), and the damage says which kind it is. (Without a damage it is a name of today.)
        (Some(Tag::String(s)), _) if crate::mob_edit::old_stack(c) || s.parse::<u16>().is_ok() => mctk_convert::single::item_of_old_stack(c).unwrap_or_else(|| s.clone()),
        (Some(Tag::String(s)), _) => s.clone(),
        (None, Some(Tag::String(s))) => mctk_mapping::item_mappings().bedrock_to_java(s, damage as i16).map_or_else(|| s.clone(), str::to_string),
        // Console and old worlds give the item as a number (a short), with its damage value.
        (Some(Tag::Short(n)), _) => mctk_mapping::legacy::legacy().item(*n as u16, damage)?.to_string(),
        (Some(Tag::Int(n)), _) => mctk_mapping::legacy::legacy().item(*n as u16, damage)?.to_string(),
        _ => return None,
    };
    Some((id, count))
}
/// What a compound that is no item stack stands for, in any edition: a block entity (an `id` and
/// its block's `x`, `y`, `z`), an entity (an `id` with its `Pos` or `UUID`, or Bedrock's
/// `identifier`) or a block state (Java's `Name` with its `Properties`, Bedrock's `name` with its
/// `states`). Gives the item to picture it by and its name.
fn thing_of(c: &Compound) -> Option<(String, String)> {
    let bare = |id: &str| id.trim_start_matches("minecraft:").to_string();
    let is_int = |k: &str| matches!(c.get(k), Some(Tag::Int(_)));
    // A block state.
    if let Some(Tag::String(n)) = c.get("Name") {
        if c.len() == 1 || (c.len() == 2 && c.contains_key("Properties")) {
            return Some((n.clone(), item_name(n)));
        }
    }
    if let (Some(Tag::String(_)), Some(Tag::Compound(_))) = (c.get("name"), c.get("states")) {
        let entry = NamedTag { name: String::new(), tag: Tag::Compound(c.clone()) };
        let java = crate::world::bedrock_java_state(&entry);
        return Some((java.name.clone(), item_name(&java.name)));
    }
    // An entity.
    let entity = c.contains_key("identifier") || crate::naming::is_mob(c) || (matches!(c.get("id"), Some(Tag::String(_))) && c.contains_key("UUID"));
    if entity {
        let id = mctk_convert::view::java_entity_id(c)?;
        let n = bare(&id);
        // A dropped item: the item it is.
        if n == "item" {
            if let Some((item, _)) = c.get("Item").and_then(Tag::as_compound).and_then(item_stack) {
                return Some((item.clone(), t!("nbt_view.dropped", value = item_name(&item))));
            }
        }
        let icon = match n.as_str() {
            "falling_block" => match (c.get("BlockState").and_then(mctk_java::BlockState::from_palette_entry), c.get("FallingBlock")) {
                (Some(state), _) => state.name,
                (None, Some(b)) => crate::world::bedrock_java_state(&NamedTag { name: String::new(), tag: b.clone() }).name,
                (None, None) => "sand".to_string(),
            },
            "experience_orb" => "experience_bottle".into(),
            "player" => "player_head".into(),
            // A mob: its spawn egg (a rabbit is not its meat); a thing with an item of its own
            // (a boat, a minecart, an armor stand): that.
            other if crate::models::item_model(&format!("{other}_spawn_egg")).is_some() => format!("{other}_spawn_egg"),
            other if crate::models::item_model(other).is_some() => other.to_string(),
            other => format!("{other}_spawn_egg"),
        };
        return Some((icon, item_name(&id)));
    }
    // A block entity.
    if matches!(c.get("id"), Some(Tag::String(_))) && is_int("x") && is_int("y") && is_int("z") {
        let id = mctk_convert::view::java_block_entity_id(c)?;
        let icon = match bare(&id).as_str() {
            "mob_spawner" => "spawner".to_string(),
            "sign" => "oak_sign".into(),
            "hanging_sign" => "oak_hanging_sign".into(),
            "banner" => "white_banner".into(),
            "bed" => "red_bed".into(),
            "skull" => "skeleton_skull".into(),
            "end_portal" | "end_gateway" => "end_portal_frame".into(),
            "piston" | "moving_piston" => "piston".into(),
            "brushable_block" => "suspicious_sand".into(),
            other => other.to_string(),
        };
        return Some((icon, item_name(&id)));
    }
    None
}

/// What is saved at `path` as its picture, name and options take it. Only a rider is ever different: one saved with
/// nothing but its kind (as older versions of this program put them on a mob) is taken with the tags every entity has.
fn as_entity<'a>(c: &'a Compound, path: &[Seg]) -> std::borrow::Cow<'a, Compound> {
    let rides = matches!(path, [.., Seg::Key(k), Seg::Index(_)] if k == "Passengers");
    if !rides || crate::naming::is_mob(c) || !matches!(c.get("id"), Some(Tag::String(_))) {
        return std::borrow::Cow::Borrowed(c);
    }
    let mut whole = c.clone();
    crate::edit::tools::mob_defaults(&mut whole, None);
    std::borrow::Cow::Owned(whole)
}

/// The picture an entity is known by in menus: its spawn egg, or what it is as an item.
pub(crate) fn entity_icon(c: &Compound) -> String {
    thing_of(c).map(|(icon, _)| icon).unwrap_or_else(|| format!("{}_spawn_egg", mctk_convert::view::java_entity_id(c).unwrap_or_default().trim_start_matches("minecraft:")))
}

/// Whether an entity (`java_id`: what it is in current Java) is a mob, a living thing, and not something that only
/// stands, rides or lies about (an armor stand, a boat, a dropped item...).
pub(crate) fn is_living(c: &Compound, java_id: &str) -> bool {
    !java_id.ends_with("armor_stand") && (crate::mob_edit::health(c).is_some() || crate::item_picker::mobs().iter().any(|(m, ..)| m == java_id))
}

/// The list of items an entity carries (a villager's pockets, a donkey's or a minecart's chest), by the name its
/// edition gives it (Bedrock: `ChestItems`); `None` when it carries none.
fn carried(c: &Compound) -> Option<&'static str> {
    ["Inventory", "Items", "ChestItems"].into_iter().find(|k| matches!(c.get(*k), Some(Tag::List(_))))
}

/// What a compound's menu can change if it is a mob (or an armor stand, an item frame) or an end
/// gateway: `None` for anything else.
fn mob_menu(c: &Compound, block_entity: bool, data_version: Option<i64>) -> Option<MobMenu> {
    use crate::mob_edit as m;
    if block_entity {
        let id = mctk_convert::view::java_block_entity_id(c)?;
        if !id.ends_with("end_gateway") {
            return None;
        }
        return Some(MobMenu { id, gateway: Some((m::gateway_exit(c).unwrap_or([0, 64, 0]), m::gateway_exact(c))), ..Default::default() });
    }
    // A player's file (Java and the console editions keep no id in it): its status effects.
    let player_file = !crate::naming::is_mob(c) && c.contains_key("abilities") && m::health(c).is_some();
    if player_file {
        return Some(MobMenu {
            id: "minecraft:player".into(),
            icon: "player_head".into(),
            effects: Some((m::effects(c), crate::effects::choices(c, crate::effects::Holder::Mob, data_version))),
            data_version,
            ..Default::default()
        });
    }
    if !crate::naming::is_mob(c) {
        return None;
    }
    let id = mctk_convert::view::java_entity_id(c)?;
    let bedrock = c.contains_key("identifier");
    let stand = id.ends_with("armor_stand");
    let living = is_living(c, &id);
    // A Java mob saved with only some of its tags (by a structure, or another tool) is shown with those a whole one
    // has, so all of it can be set.
    let whole = (living && !bedrock && m::health(c).is_none()).then(|| {
        let mut w = c.clone();
        crate::edit::tools::mob_defaults(&mut w, None);
        w
    });
    let c = whole.as_ref().unwrap_or(c);
    let health = m::health(c);
    // What it wears: living things (they have health) and armor stands.
    let wears = health.is_some() || stand;
    let icon = entity_icon(c);
    let flag = |k: &str| c.get(k).and_then(Tag::as_i64).unwrap_or(0) != 0;
    let pose_number = c.get("Pose").and_then(|p| p.get("PoseIndex"));
    let new_frames = data_version.is_some_and(|v| v >= 2566);
    Some(MobMenu {
        id: id.clone(),
        icon,
        invulnerable: Some(m::invulnerable(c)),
        no_ai: m::no_ai(c).filter(|_| health.is_some()),
        // (A frame can be invisible, and fixed, since Java 1.16.)
        invisible: m::invisible(c, &id).filter(|on| stand || *on || new_frames),
        gravity: m::gravity(c),
        equipment: if wears {
            m::equipment(c, data_version)
                .into_iter()
                .map(|(s, item)| {
                    let stack = item.as_ref().and_then(|_| m::slot_stack(c, s, data_version).cloned());
                    (s, item, stack)
                })
                .collect()
        } else {
            Vec::new()
        },
        data_version,
        form: m::StackForm::of(c, data_version),
        trades: m::trades_with(&id),
        // (An armor stand's `Items` are what it wears: they are its equipment here.)
        inventory: carried(c).filter(|_| !stand && id != "minecraft:player"),
        drops: m::drops(c, data_version).filter(|_| health.is_some() && !id.ends_with(":player")),
        effects: health.map(|_| (m::effects(c), crate::effects::choices(c, crate::effects::Holder::Mob, data_version))),
        shulker_color: m::shulker_color(c, &id),
        profession: m::profession(c),
        gateway: None,
        // (What hangs, spins or has no front does not face by it.)
        yaw: crate::gpu_world::has_front(&id).then(|| (c.get("Rotation").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_f64).unwrap_or(0.0) as f32).rem_euclid(360.0)),
        // (Bedrock and the newer console games number a stand's poses, and Bedrock keeps none of its flags.)
        stand: stand.then(|| StandMenu {
            numbered: bedrock || pose_number.is_some(),
            number: pose_number.and_then(Tag::as_i64).unwrap_or(0),
            pose: crate::edit::tools::stand_pose_name(c),
            flags: ["Small", "ShowArms", "NoBasePlate"].map(flag),
        }),
        // (Bedrock's item frame is a block, with a block entity.)
        frame: (!bedrock && id.ends_with("item_frame")).then(|| FrameMenu {
            item: c.get("Item").and_then(Tag::as_compound).and_then(m::stack_of).map(|(i, _)| i),
            fixed: (new_frames || c.contains_key("Fixed")).then(|| flag("Fixed")),
        }),
        retype: living && id != "minecraft:player",
        name: Some(crate::naming::mob_name(c).unwrap_or_default()),
    })
}

/// An armor stand pose's name as shown (`tools::STAND_POSES` keeps the English one).
fn stand_pose_label(name: &str) -> &str {
    match name {
        "Default" => t!("pose.default"),
        "Walking" => t!("pose.walking"),
        "Pointing" => t!("pose.pointing"),
        "Salute" => t!("pose.salute"),
        "Hooray" => t!("pose.hooray"),
        "Sitting" => t!("pose.sitting"),
        "Looking up" => t!("pose.looking_up"),
        "Looking down" => t!("pose.looking_down"),
        "Looking left" => t!("pose.looking_left"),
        "Looking right" => t!("pose.looking_right"),
        "Head tilted" => t!("pose.head_tilted"),
        "Arms out" => t!("pose.arms_out"),
        "Arms forward" => t!("pose.arms_forward"),
        "Waving" => t!("pose.waving"),
        "Running" => t!("pose.running"),
        "Legs apart" => t!("pose.legs_apart"),
        "Kneeling" => t!("pose.kneeling"),
        "Bowing" => t!("pose.bowing"),
        "Praying" => t!("pose.praying"),
        other => other,
    }
}

/// `Facing ▸`: one of the four ways, or straightened to the nearest of them when it looks off at an angle. Gives the
/// yaw chosen, in degrees.
fn facing_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, yaw: f32) -> Option<f32> {
    ctx_menu::submenu(ui, cx, Icon::Refresh, &t!("nbt_view.facing", value = yaw.round() as i32 % 360), |ui| {
        let mut pick = None;
        for (name, y) in [(t!("common.north"), 180.0f32), (t!("common.east"), 270.0), (t!("common.south"), 0.0), (t!("common.west"), 90.0)] {
            if ctx_menu::item(ui, Icon::ArrowRight, &format!("{name} ({}\u{b0})", y as i32), if (yaw - y).abs() < 0.5 { "\u{2713}" } else { "" }, true) {
                pick = Some(y);
            }
        }
        let straight = ((yaw / 90.0).round() * 90.0).rem_euclid(360.0);
        let gap = (yaw - straight).abs().min(360.0 - (yaw - straight).abs());
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Icon::Check, &t!("nbt_view.straighten", i32 = straight as i32), "", gap > 0.5) {
            pick = Some(straight);
        }
        pick
    })
}

/// `Pose ▸` of an armor stand: the poses by name, or by number where its edition numbers them, the one it is in ticked.
fn pose_menu(ui: &mut Ui, cx: &mut ctx_menu::Cx, s: &StandMenu) -> Option<EntityChange> {
    let pretty = |n: &str| {
        let n = n.replace('_', " ");
        let mut ch = n.chars();
        ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
    };
    // Each pose: its name, whether it is the one now, and the change it makes.
    let rows: Vec<(String, bool, EntityChange)> = if s.numbered {
        mctk_convert::single::STAND_POSE_NAMES.iter().enumerate().map(|(i, n)| (pretty(n), i as i64 == s.number, EntityChange::StandNumber(i as i64))).collect()
    } else {
        crate::edit::tools::STAND_POSES.iter().map(|(n, _)| (stand_pose_label(n).to_string(), s.pose == Some(*n), EntityChange::StandPose((*n).to_string()))).collect()
    };
    let now = rows.iter().find(|r| r.1).map_or_else(|| t!("nbt_view.custom").to_string(), |r| r.0.clone());
    let height = 20.0 + rows.len() as f32 * 26.0;
    ctx_menu::submenu_painted(ui, cx, ctx_menu::item_icon("armor_stand"), &t!("nbt_view.pose", value = now), 200.0, height, |ui| {
        let old = ctx_menu::set_row_width(ui.ctx(), 200.0);
        let mut pick = None;
        for (name, on, change) in rows {
            if ctx_menu::painted(ui, &name, if on { "\u{2713}" } else { "" }, true, |p, r, ink| icons::paint(p, r, Icon::ArrowRight, ink)) && !on {
                pick = Some(change);
            }
        }
        ctx_menu::set_row_width(ui.ctx(), old);
        pick
    })
}

/// How wide the rows of a mob's menu are.
const MOB_MENU_WIDTH: f32 = 260.0;

/// About how tall a mob's menu is, so its sub-menu is put where all of it fits on the screen.
fn mob_menu_height(m: &MobMenu) -> f32 {
    let on = |b: bool| usize::from(b);
    let rows = on(m.trades) + on(m.inventory.is_some()) + on(m.invulnerable.is_some()) + on(m.no_ai.is_some()) + on(m.invisible.is_some()) + on(m.gravity.is_some())
        + m.stand.as_ref().map_or(0, |s| if s.numbered { 1 } else { 4 })
        + m.frame.as_ref().map_or(0, |f| 3 + on(f.fixed.is_some()))
        + on(m.yaw.is_some()) + on(!m.equipment.is_empty()) + on(m.drops.is_some()) + on(m.effects.is_some())
        + on(m.profession.is_some()) + on(m.shulker_color.is_some()) + on(m.retype) + on(m.name.is_some())
        + m.gateway.map_or(0, |(_, exact)| 3 + on(exact.is_some()));
    rows as f32 * 26.0 + 30.0
}

/// What a mob's or another entity's menu offers (its trades and inventory, switches, facing, an armor stand's pose, an
/// item frame's item, equipment, drops, effects, a villager's job, a shulker's color, another kind, its name; a gateway's
/// exit), drawn as the rows of the menu being built. Gives what was chosen, for the entity at `path`. Its own right-click
/// menu and the Options button above the tree both show it.
fn mob_menu_body(ui: &mut Ui, m: &MobMenu, path: &TagPath) -> Vec<Action> {
    use crate::mob_edit::MobEdit;
    let old = ctx_menu::set_row_width(ui.ctx(), MOB_MENU_WIDTH);
    let mut inner = ctx_menu::Cx::default();
    let mut out: Vec<Action> = Vec::new();
    // (Keeps what is typed apart from other mobs' menus.)
    let key = path_key(path);
    let key = key.as_str();
    let change = |out: &mut Vec<Action>, c: EntityChange| out.push(Action::ChangeEntity(path.clone(), c));
    let edit = |out: &mut Vec<Action>, e: MobEdit| change(out, EntityChange::Mob(e));
    // What opens a screen of its own.
    if m.trades && ctx_menu::painted(ui, t!("nbt_view.edit_trades"), "", true, ctx_menu::item_icon("emerald")) {
        out.push(Action::OpenTrades(path.clone()));
    }
    if let Some(list) = m.inventory {
        if ctx_menu::painted(ui, t!("common.edit_inventory"), "", true, ctx_menu::item_icon("chest")) {
            let mut p = path.clone();
            p.push(Seg::Key(list.into()));
            out.push(Action::OpenInventory(p));
        }
    }
    if m.trades || m.inventory.is_some() {
        ctx_menu::separator(ui);
    }
    if let Some(on) = m.invulnerable {
        if ctx_menu::toggle(ui, t!("nbt_view.invulnerable"), on) {
            edit(&mut out, MobEdit::Invulnerable(!on));
        }
    }
    if let Some(on) = m.no_ai {
        if ctx_menu::toggle(ui, t!("nbt_view.no_ai"), on) {
            edit(&mut out, MobEdit::NoAi(!on));
        }
    }
    if let Some(on) = m.invisible {
        if ctx_menu::toggle(ui, t!("nbt_view.invisible"), on) {
            edit(&mut out, MobEdit::Invisible(!on));
        }
    }
    // Shown as the tag is: ticked when `NoGravity` is set (it floats).
    if let Some(falls) = m.gravity {
        if ctx_menu::toggle(ui, t!("nbt_view.no_gravity"), !falls) {
            edit(&mut out, MobEdit::Gravity(!falls));
        }
    }
    // An armor stand's size, arms and base plate, where its edition keeps them.
    if let Some(s) = m.stand.as_ref().filter(|s| !s.numbered) {
        for ((key, label), on) in [("Small", t!("nbt_view.small")), ("ShowArms", t!("nbt_view.arms")), ("NoBasePlate", t!("nbt_view.no_base_plate"))].into_iter().zip(s.flags) {
            if ctx_menu::toggle(ui, label, on) {
                change(&mut out, EntityChange::Flag(key.into(), !on));
            }
        }
    }
    if let Some(on) = m.frame.as_ref().and_then(|f| f.fixed) {
        if ctx_menu::toggle(ui, t!("nbt_view.fixed_in_place"), on) {
            change(&mut out, EntityChange::Flag("Fixed".into(), !on));
        }
    }
    if let Some(yaw) = m.yaw {
        if let Some(y) = facing_menu(ui, &mut inner, yaw) {
            change(&mut out, EntityChange::Yaw(y));
        }
    }
    if let Some(s) = &m.stand {
        if let Some(c) = pose_menu(ui, &mut inner, s) {
            change(&mut out, c);
        }
    }
    // An item frame: what is in it, and which way up.
    if let Some(f) = &m.frame {
        let label = t!("nbt_view.frame_item", value = f.item.as_ref().map_or_else(|| t!("nbt_view.frame_empty").to_string(), |i| crate::item_picker::display_name(i)));
        let shown = f.item.clone().unwrap_or_else(|| "item_frame".into());
        let got = ctx_menu::submenu_painted(ui, &mut inner, ctx_menu::item_icon(&shown), &label, crate::item_picker::WIDTH, crate::item_picker::HEIGHT, |ui| {
            crate::item_picker::show(ui, f.item.as_deref().unwrap_or(""), m.form)
        });
        if let Some(item) = got {
            change(&mut out, EntityChange::FrameItem(Some(item)));
        }
        if ctx_menu::item(ui, Icon::Refresh, t!("nbt_view.turn_the_item"), "", f.item.is_some()) {
            change(&mut out, EntityChange::FrameTurn);
        }
        if ctx_menu::item(ui, Icon::Trash, t!("nbt_view.take_the_item_out"), "", f.item.is_some()) {
            change(&mut out, EntityChange::FrameItem(None));
        }
    }
    if !m.equipment.is_empty() {
        let rows = m.equipment.len() as f32;
        let picked = ctx_menu::submenu_painted(ui, &mut inner, ctx_menu::item_icon("iron_chestplate"), t!("nbt_view.equipment"), 280.0, 20.0 + rows * 32.0, |ui| {
            let old = ctx_menu::set_row_width(ui.ctx(), 280.0);
            let mut slots = ctx_menu::Cx::default();
            let mut out = None;
            for (slot, item, stack) in &m.equipment {
                let label = match item {
                    Some((id, 1)) => format!("{}: {}", slot.name(), crate::item_picker::display_name(id)),
                    Some((id, n)) => format!("{}: {} \u{d7}{n}", slot.name(), crate::item_picker::display_name(id)),
                    None => t!("nbt_view.nothing", slot = slot.name()),
                };
                // In gray, as the menus' icons are: the item, or the game's picture of
                // the slot while empty.
                let (icon_id, empty) = (item.as_ref().map(|i| i.0.clone()), slot.empty_picture());
                let chosen = ctx_menu::submenu_painted(
                    ui,
                    &mut slots,
                    move |p, r, ink| {
                        let drawn = match &icon_id {
                            Some(id) => icons::item_icon_gray(p, r, id),
                            None => icons::pack_texture(empty).is_some_and(|f| icons::gray_image(p, r, &f)),
                        };
                        if !drawn {
                            p.rect_stroke(r.shrink(2.0), theme::radius(2), egui::Stroke::new(1.0_f32, ink), egui::StrokeKind::Inside);
                        }
                    },
                    &label,
                    260.0,
                    if stack.is_some() { 220.0 } else { 40.0 },
                    |ui| {
                        let old = ctx_menu::set_row_width(ui.ctx(), 260.0);
                        let mut rows = ctx_menu::Cx::default();
                        let mut got = None;
                        // The item, and how many at the top of the list (the count on
                        // its own too).
                        let (now_id, now_n) = item.clone().unwrap_or_default();
                        let (icon, text) = if item.is_some() { (Icon::Refresh, t!("common.change_item")) } else { (Icon::Plus, t!("common.add_item")) };
                        let picked = ctx_menu::submenu_wide(ui, &mut rows, icon, text, crate::item_picker::WIDTH, crate::item_picker::HEIGHT + 30.0, |ui| {
                            crate::item_picker::show_counted(ui, &now_id, m.form, now_n.max(1), 99)
                        });
                        match picked {
                            Some((Some(id), n)) => got = Some(MobEdit::Equip(*slot, Some((id, n)))),
                            Some((None, n)) if !now_id.is_empty() => got = Some(MobEdit::Equip(*slot, Some((now_id.clone(), n)))),
                            _ => {}
                        }
                        if item.is_some() {
                            if ctx_menu::item(ui, Icon::Trash, t!("common.remove"), "", true) {
                                got = Some(MobEdit::Equip(*slot, None));
                            }
                            ctx_menu::separator(ui);
                        }
                        // What the stack has: enchantments, attributes (and the slots
                        // they work in), unbreakable, its name.
                        if let (Some(stack), Some((id, _))) = (stack, item) {
                            let key = format!("{}-{}", key, slot.name());
                            if let Some(e) = crate::item_edit::stack_menu(ui, &mut rows, &key, id, stack, m.data_version) {
                                got = Some(MobEdit::EquipStack(*slot, e));
                            }
                        }
                        ctx_menu::set_row_width(ui.ctx(), old);
                        got
                    },
                );
                if chosen.is_some() {
                    out = chosen;
                }
            }
            ctx_menu::set_row_width(ui.ctx(), old);
            out
        });
        if let Some(e) = picked {
            edit(&mut out, e);
        }
    }
    // What it drops when it dies (each slot's chance, its loot table) and whether it
    // picks things up.
    if let Some(d) = &m.drops {
        let rows = d.chances.len() as f32 + if d.has_loot_table { 1.0 } else { 0.0 } + 1.0;
        let picked = ctx_menu::submenu_painted(ui, &mut inner, ctx_menu::item_icon("bone"), t!("nbt_view.drops"), 300.0, 20.0 + rows * 32.0, |ui| {
            let old = ctx_menu::set_row_width(ui.ctx(), 300.0);
            let mut tables = ctx_menu::Cx::default();
            let mut got: Option<MobEdit> = None;
            for (slot, chance) in &d.chances {
                // As a percentage: 100 is always (saved above 1, so it drops as it was).
                let key = egui::Id::new(("drop-chance", key.to_string(), *slot as u8));
                let now = (chance.min(1.0) * 100.0 * 100.0).round() / 100.0;
                // Pictured by what the slot holds (else the slot's own picture), in gray.
                let held = m.equipment.iter().find(|(s, ..)| s == slot).and_then(|(_, i, _)| i.as_ref().map(|i| i.0.clone()));
                let empty = slot.empty_picture();
                let icon = move |p: &egui::Painter, r: Rect, ink: Color32| {
                    let drawn = match &held {
                        Some(id) => icons::item_icon_gray(p, r, id),
                        None => icons::pack_texture(empty).is_some_and(|f| icons::gray_image(p, r, &f)),
                    };
                    if !drawn {
                        icons::paint(p, r, Icon::Rename, ink);
                    }
                };
                let new = number::let_go(ui, key, now, |ui, v| ctx_menu::decimal_row_painted(ui, icon, &format!("{} %", slot.name()), v, 0.0..=100.0));
                if let Some(v) = new {
                    got = Some(MobEdit::DropChance(*slot, if v >= 100.0 { 2.0 } else { v / 100.0 }));
                }
            }
            if d.has_loot_table {
                // Picked from the list of tables, the mob's own at the top.
                let own = format!("minecraft:entities/{}", m.id.trim_start_matches("minecraft:"));
                let label = match d.loot_table.as_deref() {
                    Some(t) => t!("nbt_view.loot_table", value = crate::item_picker::loot_tables().iter().find(|x| x.id == t).map_or_else(|| t.trim_start_matches("minecraft:").to_string(), |x| x.name.clone())),
                    None => t!("nbt_view.loot_table_default").to_string(),
                };
                let chosen = ctx_menu::submenu_painted(ui, &mut tables, ctx_menu::item_icon("chest"), &label, crate::item_picker::WIDTH, crate::item_picker::HEIGHT, |ui| {
                    crate::item_picker::show_loot_tables(ui, d.loot_table.as_deref(), &own)
                });
                if let Some(t) = chosen {
                    got = Some(MobEdit::LootTable(t));
                }
            }
            if ctx_menu::toggle(ui, t!("nbt_view.can_pick_up_loot"), d.pick_up) {
                got = Some(MobEdit::PickUp(!d.pick_up));
            }
            ctx_menu::set_row_width(ui.ctx(), old);
            got
        });
        if let Some(e) = picked {
            edit(&mut out, e);
        }
    }
    // Its status effects: each one's level and time, and adding more.
    if let Some((effects, choices)) = &m.effects {
        if let Some(e) = crate::effects::menu(ui, &mut inner, key, t!("common.status_effects"), effects, choices) {
            edit(&mut out, MobEdit::Effect(e));
        }
    }
    // A villager's job.
    if let Some(job) = &m.profession {
        if let Some(p) = crate::explorer_ui::profession_menu(ui, &mut inner, job) {
            edit(&mut out, MobEdit::Profession(p));
        }
    }
    // A shulker's color.
    if let Some(now) = m.shulker_color {
        let shown = if now == 16 { "shulker_box".to_string() } else { format!("{}_shulker_box", crate::mob_edit::COLORS.get(now as usize).copied().unwrap_or("purple")) };
        let picked = ctx_menu::submenu_painted(ui, &mut inner, ctx_menu::item_icon(&shown), t!("common.color"), 220.0, 20.0 + 17.0 * 26.0, |ui| {
            let old = ctx_menu::set_row_width(ui.ctx(), 220.0);
            let mut got = None;
            for (k, (cid, name)) in crate::item_edit::shulker_colors().into_iter().enumerate() {
                // Undyed first in the list; 16 as the shulker keeps it.
                let v = if k == 0 { 16 } else { k as i64 - 1 };
                let current = v == now;
                let clicked = ctx_menu::painted(ui, &name, if current { "\u{2713}" } else { "" }, true, move |p, r, ink| {
                    if !icons::item_icon(p, r, &cid, Color32::WHITE) {
                        icons::paint(p, r, Icon::File, ink);
                    }
                });
                if clicked && !current {
                    got = Some(v);
                }
            }
            ctx_menu::set_row_width(ui.ctx(), old);
            got
        });
        if let Some(v) = picked {
            edit(&mut out, MobEdit::ShulkerColor(v));
        }
    }
    if let Some((at, exact)) = m.gateway {
        for (k, axis) in [t!("nbt_view.exit_x"), t!("nbt_view.exit_y"), t!("nbt_view.exit_z")].iter().enumerate() {
            let key = egui::Id::new(("gateway-exit", key.to_string(), k));
            let new = number::let_go(ui, key, at[k], |ui, v| ctx_menu::number_row(ui, Icon::Rename, axis, v, -30_000_000..=30_000_000, ""));
            if let Some(v) = new {
                let mut to = at;
                to[k] = v;
                edit(&mut out, MobEdit::GatewayExit(to));
            }
        }
        if let Some(on) = exact {
            if ctx_menu::toggle(ui, t!("nbt_view.exact_teleport"), on) {
                edit(&mut out, MobEdit::GatewayExact(!on));
            }
        }
    }
    // Another kind of mob, by name (zombie to parrot...), and its own name.
    if m.retype {
        let got = ctx_menu::submenu_wide(ui, &mut inner, Icon::Rename, t!("explorer_ui.change_to"), crate::item_picker::WIDTH, crate::item_picker::HEIGHT, |ui| {
            crate::item_picker::show_mobs(ui, Some(&m.id))
        });
        if let Some(id) = got {
            change(&mut out, EntityChange::Retype(id));
        }
    }
    if let Some(current) = &m.name {
        if let Some(n) = crate::item_edit::name_menu(ui, &mut inner, current) {
            out.push(Action::SetName(path.clone(), n));
        }
    }
    ctx_menu::set_row_width(ui.ctx(), old);
    out
}

/// An item id as a name to read: `minecraft:diamond_sword` is "Diamond Sword".
fn item_name(id: &str) -> String {
    id.rsplit(':')
        .next()
        .unwrap_or(id)
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn seg_name(p: &TagPath) -> String {
    match p.last() {
        Some(Seg::Key(k)) => k.clone(),
        Some(Seg::Index(i)) => i.to_string(),
        None => String::new(),
    }
}

/// Whether a tag has the colors of a map: 128 x 128 of them.
fn is_map(tag: &Tag) -> bool {
    matches!(tag, Tag::ByteArray(a) if a.len() == 128 * 128)
}

/// An array tag open in the hex editor.
struct HexState {
    path: TagPath,
    ed: crate::hex_editor::HexEditor,
    /// The tree generation the bytes were read at; a change by anything else reloads them.
    seen: u64,
    /// When the bytes last changed (egui time), so a burst of typing is one undo step.
    last_change: f64,
    /// Showing the map whose colors the array has (the map editor) instead of the hex dump.
    map: bool,
    pic: array_view::State,
}

/// What undo and redo bring back: the tree and its marks.
#[derive(Clone)]
struct Snap {
    root: NamedTag,
    marks: Marks,
    /// What the edit made after this state was, in a few words, for the Undo and Redo messages.
    note: String,
    /// The tree's `generation` as this was taken.
    generation: u64,
}

/// One open NBT document.
pub struct NbtTree {
    pub root: NamedTag,
    pub dirty: bool,
    /// How many edits were behind the document when it was opened or last saved; being back at
    /// that point means nothing is changed. `None` once the history no longer reaches it.
    clean: Option<usize>,
    /// How many steps of history there were when the World Explorer's changes were made in this tree (see
    /// `adopt`): while it is still so, nothing else was changed here.
    adopted: Option<usize>,
    pub read_only: bool,
    /// Set by the page: the root's menu offers deleting the file or record behind this tree.
    pub deletable: bool,
    /// Set by that menu entry; the page takes it and asks to confirm.
    pub delete_requested: bool,
    marks: Marks,
    /// What undo took back, per tag, so each tag's menu can offer Redo.
    undone: Vec<Undone>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    frame_start: Option<Snap>,
    /// The next value edited in place is a new step to undo, not part of the last one.
    new_step: bool,
    expanded: HashSet<String>,
    selected: Option<TagPath>,
    /// Every selected tag (the one in `selected` is among them); cut, copy and delete act on all.
    marked: Vec<TagPath>,
    /// The visible rows, top to bottom, as of the last frame.
    row_order: Vec<TagPath>,
    /// A drag-select in progress.
    marquee: Option<Marquee>,
    /// Scroll speed while a drag-select is held past the top or bottom edge.
    autoscroll: f32,
    /// A value box had keyboard focus as of the last frame.
    typing: bool,
    find_focused: bool,
    find: String,
    finding: bool,
    /// The tags matching the search, for the search and tree generation they were found for.
    found: (String, u64, Vec<TagPath>),
    /// A tag to bring into view when its row is next drawn.
    scroll_to: Option<TagPath>,
    focus_find: bool,
    rename: Option<(TagPath, String)>,
    /// A message for the editor to show as a toast; it takes it.
    pub status: String,
    /// Labels and icons from style extensions, by tag path.
    pub styles: HashMap<TagPath, crate::info::TagStyle>,
    /// Bumped on every edit, so styles can be refreshed.
    pub generation: u64,
    /// The array tag open in the hex editor, which then takes the place of the tags.
    hex: Option<HexState>,
    /// The inventory screen open on a list of item stacks, and what it remembers.
    inventory: Option<(TagPath, crate::inventory::State)>,
    /// The second chest of a large chest, when the screen shows both (its `Items` list).
    inventory_partner: Option<TagPath>,
    /// The villager (its path) whose trades screen is open.
    trades: Option<TagPath>,
    /// The sign or book being edited (the path of its block entity or item stack) and the draft.
    text_edit: Option<(TagPath, crate::text_edit::State)>,
    /// The items are a console game's, named by number (the game rules editor's inventory).
    numbered_items: bool,
    /// The game rules editor, while it is open (see `grf_view`).
    grf: Option<crate::grf_view::State>,
    /// The world settings and game rules screen of a Java or Bedrock `level.dat`, while it is open (see `rules_view`).
    rules: Option<crate::rules_view::State>,
    /// The large chests' halves (see RowCtx::chests), and the tree generation they were found for.
    chests: (Option<u64>, HashMap<TagPath, (bool, usize)>),
    /// The document read as a Java chunk (for its block states), and the generation it was read at.
    decoded: RefCell<Option<(u64, Option<Arc<mctk_java::Chunk>>)>>,
    /// Set by "Open Map Editor" on a map item: the name of its `map_N` file; the page opens it.
    pub open_map_request: Option<String>,
    /// Set by "Locate in Explorer": the dimension of this document (if it says) and the place.
    pub locate_request: Option<(Option<String>, [f64; 3])>,
    /// Describes the edit about to be pushed on the undo stack.
    edit_note: String,
    /// The tag whose value edit has already been announced, so typing in it says so once.
    announced: Option<TagPath>,
}

/// The four numbers an entity is known by, whichever way it is saved: Java's `UUID` (two longs before 1.16), the
/// console games' (two longs, or text) and Bedrock's `UniqueID`, as the World Explorer's copies in Java's form have it.
fn identity(c: &Compound) -> Option<[i32; 4]> {
    let halves = |most: i64, least: i64| [(most >> 32) as i32, most as i32, (least >> 32) as i32, least as i32];
    let long = |k: &str| c.get(k).and_then(Tag::as_i64);
    if let Some(u) = long("UniqueID") {
        return Some([0x4D43_544B, (u >> 32) as i32, u as i32, 1]);
    }
    match c.get("UUID") {
        Some(Tag::IntArray(a)) => <[i32; 4]>::try_from(a.as_slice()).ok(),
        Some(Tag::String(text)) => {
            let hex: String = text.chars().filter(|c| *c != '-').collect();
            let u = u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32)?;
            Some(halves((u >> 64) as i64, u as i64))
        }
        _ => Some(halves(long("UUIDMost")?, long("UUIDLeast")?)),
    }
}

/// Whether a tag's name or value holds `find` (lower case). Arrays' elements are not searched.
fn tag_matches(name: Option<&str>, tag: &Tag, find: &str) -> bool {
    let value = match tag {
        Tag::String(s) => s.clone(),
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => v.to_string(),
        Tag::Double(v) => v.to_string(),
        _ => String::new(),
    };
    name.is_some_and(|n| n.to_lowercase().contains(find)) || value.to_lowercase().contains(find)
}

/// Every matching tag under `tag`, folded or not, in the order the tree shows them.
fn find_matches(tag: &Tag, name: Option<&str>, find: &str, path: &mut TagPath, out: &mut Vec<TagPath>) {
    if tag_matches(name, tag, find) {
        out.push(path.clone());
    }
    match tag {
        Tag::Compound(c) => {
            // As the tree lists them: by type, then name.
            let mut keys: Vec<&String> = c.keys().collect();
            keys.sort_by_cached_key(|k| (type_rank(c[*k].tag_type()), k.to_lowercase()));
            for k in keys {
                path.push(Seg::Key(k.clone()));
                find_matches(&c[k], Some(k), find, path, out);
                path.pop();
            }
        }
        Tag::List(l) => {
            for (i, v) in l.iter().enumerate() {
                path.push(Seg::Index(i));
                find_matches(v, None, find, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn path_key(p: &TagPath) -> String {
    format!("{p:?}")
}

/// A drag-select: where it began (relative to the top of the rows, so it follows scrolling),
/// the selection it adds to, and whether the pointer has moved far enough to count as a drag.
struct Marquee {
    start: Vec2,
    base: Vec<TagPath>,
    active: bool,
}

/// Where a row was drawn this frame, for range and drag selection.
struct RowInfo {
    path: TagPath,
    rect: Rect,
    /// The value box, where a drag edits the value instead of selecting.
    field: Option<Rect>,
}

struct RowCtx<'a> {
    find: &'a str,
    scroll_to: Option<&'a TagPath>,
    selected: &'a Option<TagPath>,
    marked: &'a HashSet<String>,
    rows: &'a RefCell<Vec<RowInfo>>,
    /// Set when a value box has keyboard focus.
    typing: &'a Cell<bool>,
    expanded: &'a HashSet<String>,
    full_precision: bool,
    read_only: bool,
    width: f32,
    styles: &'a HashMap<TagPath, crate::info::TagStyle>,
    /// Something was cut or copied, so Paste has a tag to insert.
    has_clipboard: bool,
    /// The document is a file or record the root's menu may delete.
    deletable: bool,
    /// What has happened to tags since the document was opened or saved.
    marks: &'a [Mark],
    undone: &'a [Undone],
    /// Counts the rows drawn, so every other one gets a lighter band.
    stripe: &'a Cell<usize>,
    /// How much bigger the rows are drawn than normal (the tree scale).
    k: f32,
    /// The tag whose children are being drawn is a container (a chest ...): its `Items` list can
    /// open as a screen.
    container: &'a Cell<bool>,
    /// The halves of large chests, by the path of each chest: which half it is and where the
    /// other is.
    chests: &'a HashMap<TagPath, (bool, usize)>,
    /// The document's DataVersion (Java), for laying new tags out as its version does.
    data_version: Option<i64>,
}

/// What a row's menu offers beyond the usual, worked out where the tag and its neighbors are known.
#[derive(Default)]
struct Extras {
    /// The list "Edit Inventory" opens.
    inventory: Option<TagPath>,
    /// Where it is (an entity's `Pos`, a block entity's x, y, z): "Locate in Explorer".
    locate: Option<[f64; 3]>,
    /// A sign (false) or a book (true), whose text has a screen of its own.
    text: Option<bool>,
    /// The `map_N` file of a map item.
    map: Option<String>,
    /// Something that can be given a custom name (an item; or a mob, or a container such as a
    /// chest), and the name it has now.
    name: Option<(bool, String)>,
    /// An item that wears out: whether it is made never to.
    unbreakable: Option<bool>,
    /// A mob (or armor stand, item frame, end gateway): what its menu can change.
    mob: Option<MobMenu>,
    /// An item stack: its attribute modifiers (None where its edition keeps none) and the
    /// blocks it can break and be placed on in adventure mode.
    item: Option<(Option<Vec<crate::item_edit::Modifier>>, Vec<String>, Vec<String>)>,
    /// The document's DataVersion (Java), for the menus that write by version.
    data_version: Option<i64>,
    /// A block entity's menu: a spawner's mob, a container's lock.
    block: Option<BlockMenu>,
}

/// What a block entity's menu can change.
#[derive(Default)]
struct BlockMenu {
    /// A spawner: the mob it spawns now (a Java id), if it has one.
    spawner: Option<Option<String>>,
    /// A container that can be locked: the name of the key that opens it ("" when unlocked).
    lock: Option<String>,
}

/// An armor stand's pose and parts, for its menu.
struct StandMenu {
    /// Its edition numbers the poses (Bedrock, the newer console games), and `number` is the one it is in.
    numbered: bool,
    number: i64,
    /// The named pose it is in, where it keeps the angles of its limbs.
    pose: Option<&'static str>,
    /// Small, with arms, without its base plate.
    flags: [bool; 3],
}

/// What is in an item frame, for its menu.
struct FrameMenu {
    item: Option<String>,
    /// Whether it cannot be turned or emptied; `None` where frames have no such thing.
    fixed: Option<bool>,
}

/// What a mob's (or gateway's) menu offers, and how things are now; None where it does not apply.
#[derive(Default)]
struct MobMenu {
    /// Its current Java id, and the item to picture it by (its spawn egg).
    id: String,
    icon: String,
    invulnerable: Option<bool>,
    no_ai: Option<bool>,
    invisible: Option<bool>,
    gravity: Option<bool>,
    /// What it wears and holds, slot by slot, and the stack itself.
    equipment: Vec<(crate::mob_edit::Slot, Option<(String, i64)>, Option<Compound>)>,
    /// The document's DataVersion, for the stacks' menus.
    data_version: Option<i64>,
    /// How its stacks are written: only items a world has that writes them so are offered.
    form: crate::mob_edit::StackForm,
    /// A villager or wandering trader.
    trades: bool,
    /// The list of items it carries (its key), for the inventory screen.
    inventory: Option<&'static str>,
    /// What it drops and picks up (mobs, outside Bedrock).
    drops: Option<crate::mob_edit::Drops>,
    /// Living things and players: their status effects, and those they can be given.
    effects: Option<(Vec<crate::effects::Effect>, Vec<&'static str>)>,
    /// A shulker: its color (16: its own).
    shulker_color: Option<i64>,
    /// A villager's job (the name `none` is no job).
    profession: Option<String>,
    /// An end gateway: where it sends things, and whether exactly there.
    gateway: Option<([i64; 3], Option<bool>)>,
    /// Which way it faces, in degrees (0 is south, 90 west).
    yaw: Option<f32>,
    stand: Option<StandMenu>,
    frame: Option<FrameMenu>,
    /// A mob, which can be made another kind.
    retype: bool,
    /// Its own name ("" for none), where it can have one.
    name: Option<String>,
}

/// The tree's own scale, set from the tag bar; kept by the app for every document.
pub fn tree_scale(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(Id::new("tree-scale"))).unwrap_or(1.0).clamp(0.6, 2.5)
}

fn set_tree_scale(ctx: &egui::Context, v: f32) {
    ctx.data_mut(|d| d.insert_temp(Id::new("tree-scale"), (v * 100.0).round() / 100.0));
}



const ROW: f32 = 18.0;
/// The bar on a tag that existed already and was changed.
pub const EDITED: Color32 = Color32::from_rgb(0xE8, 0x93, 0x2E);
const INDENT: f32 = 18.0;

impl NbtTree {
    pub fn new(root: NamedTag) -> Self {
        let mut expanded = HashSet::new();
        expanded.insert(path_key(&Vec::new()));
        // Open the first level, for level.dat's Data compound.
        if let Some(c) = root.tag.as_compound() {
            if c.len() == 1 {
                if let Some(k) = c.keys().next() {
                    expanded.insert(path_key(&vec![Seg::Key(k.clone())]));
                }
            }
        }
        NbtTree {
            root,
            dirty: false,
            clean: Some(0),
            adopted: None,
            read_only: false,
            deletable: false,
            delete_requested: false,
            marks: Marks::default(),
            undone: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            frame_start: None,
            expanded,
            selected: None,
            marked: Vec::new(),
            row_order: Vec::new(),
            marquee: None,
            autoscroll: 0.0,
            typing: false,
            find_focused: false,
            find: String::new(),
            finding: false,
            found: (String::new(), 0, Vec::new()),
            scroll_to: None,
            focus_find: false,
            rename: None,
            status: String::new(),
            styles: HashMap::new(),
            generation: 0,
            hex: None,
            inventory: None,
            inventory_partner: None,
            chests: (None, HashMap::new()),
            trades: None,
            text_edit: None,
            grf: None,
            rules: None,
            numbered_items: false,
            decoded: RefCell::new(None),
            open_map_request: None,
            locate_request: None,
            edit_note: String::new(),
            announced: None,
            new_step: true,
        }
    }

    fn snap(&self) -> Snap {
        Snap {
            root: self.root.clone(),
            marks: self.marks.clone(),
            note: String::new(),
            generation: self.generation,
        }
    }

    fn restore(&mut self, s: Snap) -> Snap {
        let now = self.snap();
        self.root = s.root;
        self.marks = s.marks;
        now
    }

    /// Sets what the edit being made is called, and says so.
    fn announce(&mut self, note: String) {
        self.status = note.clone();
        self.edit_note = note;
    }

    fn push_undo(&mut self, before: Snap) {
        let mut before = before;
        before.note = std::mem::take(&mut self.edit_note);
        // (An edit made after going back past the save, or past the World Explorer's changes, leads somewhere else: as many
        // steps as there were then are no longer that document.)
        let steps = self.undo.len();
        self.clean = self.clean.filter(|n| *n <= steps);
        self.adopted = self.adopted.filter(|n| *n <= steps);
        self.undo.push(before);
        if self.undo.len() > 100 {
            self.undo.remove(0);
            self.clean = None;
            self.adopted = None;
        }
        self.redo.clear();
        self.dirty = true;
        self.new_step = true;
        self.generation += 1;
    }

    /// Steps back one edit.
    pub fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            let note = prev.note.clone();
            let mut now = self.restore(prev);
            now.note = note.clone();
            self.record_undone(&now);
            self.redo.push(now);
            self.after_history();
            self.status = if note.is_empty() {
                t!("nbt_view.undid_the_last_change").into()
            } else {
                t!("nbt_view.undid", value = lower_first(&note))
            };
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.read_only && !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.read_only && !self.redo.is_empty()
    }

    /// Remembers what an undo took back, tag by tag, for each tag's Redo.
    fn record_undone(&mut self, was: &Snap) {
        self.undone.clear();
        let mut changed = Vec::new();
        diff_values(&was.root.tag, &self.root.tag, &mut Vec::new(), &mut changed);
        for path in changed {
            if let Some(tag) = get_ref(&was.root.tag, &path) {
                self.undone.push(Undone::Value {
                    name: seg_name(&path),
                    tag: tag.clone(),
                    path,
                });
            }
        }
        for m in &was.marks.list {
            let still = self
                .marks
                .list
                .iter()
                .any(|x| x.kind == Kind::Gone && x.path == m.path);
            if m.kind == Kind::Gone && !still {
                self.undone.push(Undone::Delete(m.path.clone()));
            }
        }
    }

    /// Re-applies the edit that was undone.
    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            let note = next.note.clone();
            let mut now = self.restore(next);
            now.note = note.clone();
            self.undo.push(now);
            self.undone.clear();
            self.after_history();
            self.status = if note.is_empty() {
                t!("nbt_view.redid_the_change").into()
            } else {
                t!("nbt_view.redid", value = lower_first(&note))
            };
        }
    }

    /// The document was written out: it counts as unchanged from this point of its history.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
        self.new_step = true;
        self.clean = Some(self.undo.len());
        // (The World Explorer has let go of its changes: going back to them is a change of this document's own.)
        self.adopted = None;
    }

    /// Makes this document's root the one given, as edits: a tag that is gone from it is deleted (kept, red,
    /// until the save), one that is new is added (green), one whose value differs is set (orange), and what holds
    /// any of them is marked changed. For a chunk opened with the World Explorer's unsaved changes.
    pub fn adopt(&mut self, new: NamedTag) {
        if new.tag == self.root.tag {
            return;
        }
        let start = self.snap();
        /// A tag the new root has and the old one has not: an entry at the end of a list, or a key of a compound.
        enum Add {
            Entry(TagPath, Tag),
            Key(TagPath, String, Tag),
        }
        /// Walks the old tag and the new one together: what is gone (`dels`), what is new (`adds`) and what is to be
        /// set (`sets`).
        fn walk(old: &Tag, new: &Tag, path: &mut TagPath, dels: &mut Vec<TagPath>, adds: &mut Vec<Add>, sets: &mut Vec<(TagPath, Tag)>) {
            match (old, new) {
                (Tag::Compound(a), Tag::Compound(b)) => {
                    for (k, vb) in b {
                        if !a.contains_key(k) {
                            adds.push(Add::Key(path.clone(), k.clone(), vb.clone()));
                        }
                    }
                    for (k, va) in a {
                        path.push(Seg::Key(k.clone()));
                        match b.get(k) {
                            Some(vb) => walk(va, vb, path, dels, adds, sets),
                            None => dels.push(path.clone()),
                        }
                        path.pop();
                    }
                }
                // (Lists of two kinds of tag have nothing to match: the new one is set as a whole, below.)
                (Tag::List(a), Tag::List(b)) if a.is_empty() || b.is_empty() || a.element_type() == b.element_type() => {
                    // Matched in order: an entry of the old list that is not in the new one was removed; the new
                    // list's entries past the end of the old are added. One put in the middle is not told apart:
                    // the list is set as a whole.
                    let (mut i, mut j) = (0, 0);
                    let mut removed = Vec::new();
                    let mut pairs = Vec::new();
                    let mut inserted = false;
                    while i < a.len() && j < b.len() {
                        let (x, y) = (a.get(i).expect("in range"), b.get(j).expect("in range"));
                        if x == y {
                            i += 1;
                            j += 1;
                        } else if j + 1 < b.len() && b.get(j + 1) == Some(x) {
                            inserted = true;
                            j += 1;
                        } else if i + 1 < a.len() && a.get(i + 1) == Some(y) {
                            removed.push(i);
                            i += 1;
                        } else {
                            pairs.push((i, j));
                            i += 1;
                            j += 1;
                        }
                    }
                    removed.extend(i..a.len());
                    if inserted {
                        sets.push((path.clone(), new.clone()));
                        return;
                    }
                    for k in j..b.len() {
                        adds.push(Add::Entry(path.clone(), b.get(k).expect("in range").clone()));
                    }
                    for i in removed {
                        path.push(Seg::Index(i));
                        dels.push(path.clone());
                        path.pop();
                    }
                    for (i, j) in pairs {
                        path.push(Seg::Index(i));
                        walk(a.get(i).expect("in range"), b.get(j).expect("in range"), path, dels, adds, sets);
                        path.pop();
                    }
                }
                _ => {
                    if old != new {
                        sets.push((path.clone(), new.clone()));
                    }
                }
            }
        }
        let (mut dels, mut adds, mut sets) = (Vec::new(), Vec::new(), Vec::new());
        let old = self.root.tag.clone();
        walk(&old, &new.tag, &mut Vec::new(), &mut dels, &mut adds, &mut sets);
        // What holds a changed tag is changed too (the beacon whose power was set shows edited, not only the power):
        // for what is set, what is deleted and what is added.
        let mut holders: Vec<TagPath> = Vec::new();
        for (p, _) in &sets {
            holders.extend((1..p.len()).map(|k| p[..k].to_vec()));
        }
        for p in &dels {
            holders.extend((1..p.len()).map(|k| p[..k].to_vec()));
        }
        for add in &adds {
            let p = match add {
                Add::Entry(p, _) | Add::Key(p, ..) => p,
            };
            holders.extend((1..=p.len()).map(|k| p[..k].to_vec()));
        }
        holders.sort();
        holders.dedup();
        let sets_paths: Vec<TagPath> = sets.iter().map(|(p, _)| p.clone()).collect();
        if !sets.is_empty() {
            self.frame_start = Some(self.snap());
            self.apply(Action::SetValues(sets, t!("nbt_view.changes_made_in_the_world_explorer").into()));
        }
        for p in dels {
            self.frame_start = Some(self.snap());
            self.apply(Action::Delete(p));
        }
        // What is new goes in at the end of its list or compound, marked as added: one step to undo.
        let before_adds = (!adds.is_empty()).then(|| self.snap());
        for add in adds {
            let (parent, seg, tag) = match add {
                Add::Entry(p, t) => {
                    let n = get_ref(&self.root.tag, &p).and_then(Tag::as_list).map_or(0, List::len);
                    (p, Seg::Index(n), t)
                }
                Add::Key(p, k, t) => (p, Seg::Key(k), t),
            };
            let name = seg_name(&{
                let mut q = parent.clone();
                q.push(seg.clone());
                q
            });
            let done = match (get_mut(&mut self.root.tag, &parent), &seg) {
                (Some(Tag::List(l)), Seg::Index(_)) => {
                    // (An empty list has the type it was saved with, one of bytes in the console games and old Java, and
                    // would refuse a mob put in a chunk that had none: it takes the type of what comes in.)
                    if l.is_empty() && l.element_type() != tag.tag_type() {
                        *l = List::new(tag.tag_type());
                    }
                    l.push(tag.clone()).is_ok()
                }
                (Some(Tag::Compound(c)), Seg::Key(k)) => {
                    c.insert(k.clone(), tag.clone());
                    true
                }
                _ => false,
            };
            if done {
                let mut at = parent;
                at.push(seg);
                self.marks.list.push(Mark { kind: Kind::Fresh, path: at, base: Some((name, tag)) });
            }
        }
        if let Some(before) = before_adds {
            self.push_undo(before);
        }
        for prefix in holders {
            if sets_paths.contains(&prefix) || self.marks.list.iter().any(|m| m.path == prefix) || self.under_gone(&prefix) {
                continue;
            }
            if let Some(was) = get_ref(&old, &prefix) {
                self.marks.list.push(Mark { kind: Kind::Edited, path: prefix.clone(), base: Some((seg_name(&prefix), was.clone())) });
            }
        }
        self.dirty = true;
        // (However many tags it took, it is one step to undo: half of it undone, a mob that was moved would be deleted at its
        // old place and in no other. Going back to what is saved is a change too: the World Explorer still holds this chunk
        // as it changed it.)
        self.undo = vec![Snap { note: t!("nbt_view.changes_made_in_the_world_explorer").into(), ..start }];
        self.clean = None;
        self.adopted = Some(self.undo.len());
    }
    /// Whether the only changes in this tree are the World Explorer's that it was opened with (nothing was edited here
    /// since): it can be closed and opened again from the explorer's changes without losing anything.
    pub fn only_adopted(&self) -> bool {
        self.adopted.is_some_and(|n| n == self.undo.len())
    }

    /// A document that has never been written (a new file): changed until it is saved.
    /// Puts `tag` in place of the whole tree as an undo step; `merge` adds it to the last one
    /// (a drag).
    pub(crate) fn replace_tag(&mut self, tag: Tag, merge: bool) {
        if self.read_only || tag == self.root.tag {
            return;
        }
        if merge && self.dirty {
            self.root.tag = tag;
            self.generation += 1;
        } else {
            let before = self.snap();
            self.root.tag = tag;
            self.push_undo(before);
        }
    }

    /// Shows what is in the file (or the database) now, which something else wrote. What was done here before that can no longer be
    /// undone: it would put the old back over it.
    pub(crate) fn read_anew(&mut self, tag: Tag) {
        self.root.tag = tag;
        self.marks.list.clear();
        self.undone.clear();
        self.undo.clear();
        self.redo.clear();
        self.mark_saved();
        self.after_history();
    }

    /// Whether something in the tag `name` at the top is marked deleted, or that tag is.
    pub(crate) fn deletes_in(&self, name: &str) -> bool {
        self.marks.list.iter().any(|m| m.kind == Kind::Gone && matches!(m.path.first(), Some(Seg::Key(k)) if k == name))
    }

    pub fn mark_unsaved(&mut self) {
        self.dirty = true;
        self.clean = None;
    }

    fn after_history(&mut self) {
        // What is selected stays so while it is still there (the mob whose options are being tried out).
        let root = &self.root.tag;
        self.marked.retain(|p| get_ref(root, p).is_some());
        self.selected = self.selected.take().filter(|p| get_ref(root, p).is_some());
        // Undoing back to the saved point leaves nothing changed.
        self.dirty = Some(self.undo.len()) != self.clean;
        self.new_step = true;
        self.generation += 1;
    }

    /// A value box or the find box has keyboard focus, so Ctrl+Z and the like belong to it.
    pub fn is_typing(&self) -> bool {
        self.typing()
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, theme::bg());
        ui.painter().line_segment(
            [bar.left_bottom(), bar.right_bottom()],
            Stroke::new(1.0_f32, theme::border()),
        );
        let y = bar.center().y;
        // The tree's scale: a box like the tag values, dragged left and right or typed in.
        let fr = Rect::from_min_size(pos2(bar.left() + 8.0, y - 11.0), vec2(56.0, 22.0));
        let reset = Rect::from_min_size(fr.right_top(), vec2(24.0, 22.0));
        ui.painter().rect_filled(fr.union(reset), theme::radius(3), theme::field());
        let mut pct = (tree_scale(ui.ctx()) * 100.0).round() as i32;
        {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(fr)
                    .layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            child.style_mut().visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            child.style_mut().visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
            child.style_mut().visuals.extreme_bg_color = Color32::TRANSPARENT;
            child.style_mut().spacing.button_padding = vec2(4.0, 0.0);
            child.style_mut().override_font_id = Some(theme::regular(13.0));
            let r = child
                .add_sized(fr.size(), egui::DragValue::new(&mut pct).range(60..=250).suffix("%").speed(1.0))
                .on_hover_text(t!("nbt_view.tree_scale_drag_or_ctrl_wheel_over_the"));
            if r.has_focus() {
                self.typing = true;
            }
            if r.changed() {
                set_tree_scale(ui.ctx(), pct as f32 / 100.0);
            }
        }
        // Reset: attached to the box, lit only while the scale is not 100%.
        {
            let off = pct != 100;
            let resp = ui.interact(reset, Id::new("nbt-scale-reset"), if off { Sense::click() } else { Sense::hover() });
            if resp.hovered() && off {
                ui.painter().rect_filled(reset, theme::radius(3), theme::wash(28));
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(reset.center(), Vec2::splat(14.0)),
                Icon::Undo,
                if !off {
                    theme::chip()
                } else if resp.hovered() {
                    theme::strong()
                } else {
                    theme::text_muted()
                },
            );
            if resp.on_hover_text(t!("nbt_view.reset_the_tree_scale_to_100")).clicked() && off {
                set_tree_scale(ui.ctx(), 1.0);
            }
        }
        // A divider between the scale and the tags.
        let dx = reset.right() + 8.0;
        ui.painter().line_segment(
            [pos2(dx, bar.top() + 8.0), pos2(dx, bar.bottom() - 8.0)],
            Stroke::new(1.0_f32, theme::border()),
        );
        let mut x = dx + 8.0;
        let button = |ui: &mut Ui,
                      x: &mut f32,
                      id: &str,
                      enabled: bool,
                      paint: &dyn Fn(&egui::Painter, Rect, Color32),
                      tip: &str|
         -> bool {
            let r = Rect::from_center_size(pos2(*x + 12.0, y), Vec2::splat(24.0));
            *x += 26.0;
            let resp = ui.interact(
                r,
                Id::new(("nbt-tool", id)),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if resp.hovered() && enabled {
                ui.painter()
                    .rect_filled(r, theme::radius(3), theme::button_hover());
            }
            let c = if enabled { theme::text() } else { theme::chip() };
            paint(ui.painter(), r.shrink(5.0), c);
            let clicked = resp.clicked();
            resp.on_hover_text(tip);
            clicked
        };
        // (Undo and Redo are buttons in the left panel, under Close and Save.)
        let editable = !self.read_only;
        let target = self.add_target();
        for (t, name) in addable() {
            let enabled = editable
                && target
                    .as_ref()
                    .is_some_and(|(_, only)| only.is_none_or(|o| o == t));
            let paint = move |p: &egui::Painter, r: Rect, c: Color32| {
                let _ = c;
                if enabled {
                    type_icon(p, r, t);
                } else {
                    // Faded: the types that can't be added to the selection.
                    let mut faded = p.clone();
                    faded.multiply_opacity(0.3);
                    type_icon(&faded, r, t);
                }
            };
            if button(ui, &mut x, name, enabled, &paint, &t!("nbt_view.add", name = name)) {
                if let Some((path, _)) = target.clone() {
                    self.frame_start = Some(self.snap());
                    self.apply(Action::Add(path, t));
                }
            }
        }
        let sr = Rect::from_center_size(pos2(bar.right() - 20.0, y), Vec2::splat(24.0));
        let tags_end = x;
        let resp = ui.interact(sr, Id::new("nbt-find"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(sr, theme::radius(4), theme::wash(28));
        }
        icons::paint(
            ui.painter(),
            sr.shrink(4.0),
            Icon::Search,
            if resp.hovered() || self.finding {
                theme::strong()
            } else {
                theme::text_muted()
            },
        );
        if resp.clicked() {
            self.finding = !self.finding;
            if !self.finding {
                self.find.clear();
            }
        }
        if self.finding {
            // Beside the tags when there is room; else just under the bar, over the tree and never
            // over the tags.
            let room = sr.left() - 6.0 - (tags_end + 4.0);
            let edit = if room >= 140.0 {
                let left = (sr.left() - 6.0 - 200.0).max(tags_end + 4.0);
                let fr = Rect::from_min_max(pos2(left, y - 13.0), pos2(sr.left() - 6.0, y + 13.0));
                ui.put(
                    fr,
                    egui::TextEdit::singleline(&mut self.find)
                        .hint_text(t!("nbt_view.find_tag_or_value"))
                        .background_color(theme::deep()),
                )
                .on_hover_text(t!("nbt_view.enter_next_match_shift_enter_previous"))
            } else {
                let at = pos2(bar.right() - 8.0 - 220.0, bar.bottom() + 4.0);
                egui::Area::new(Id::new("nbt-find-float"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(at)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(theme::deep())
                            .corner_radius(4)
                            .stroke(Stroke::new(1.0_f32, theme::border()))
                            .inner_margin(2.0)
                            .show(ui, |ui| {
                                ui.add_sized(
                                    vec2(216.0, 22.0),
                                    egui::TextEdit::singleline(&mut self.find)
                                        .hint_text(t!("nbt_view.find_tag_or_value"))
                                        .background_color(theme::deep()),
                                )
                            })
                            .inner
                    })
                    .inner
            };
            if std::mem::take(&mut self.focus_find) {
                edit.request_focus();
            }
            // Enter leaves a one-line box; it keeps the keyboard so Enter goes on to the next.
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let back = ui.input(|i| i.modifiers.shift);
                self.find_step(!back);
                edit.request_focus();
            }
            self.find_focused = edit.has_focus();
        } else {
            self.find_focused = false;
        }
    }

    /// The search's matches, found again when the text or the tree changed.
    fn matches(&mut self) -> &[TagPath] {
        let find = self.find.to_lowercase();
        if self.found.0 != find || self.found.1 != self.generation {
            let mut out = Vec::new();
            if !find.is_empty() {
                find_matches(&self.root.tag, None, &find, &mut Vec::new(), &mut out);
            }
            self.found = (find, self.generation, out);
        }
        &self.found.2
    }

    /// Selects the next (or previous) match, opening what it is folded in and bringing it into view.
    fn find_step(&mut self, forward: bool) {
        let selected = self.selected.clone();
        let matches = self.matches();
        let n = matches.len();
        if n == 0 {
            return;
        }
        let at = selected.and_then(|s| matches.iter().position(|p| *p == s));
        let next = match at {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None if forward => 0,
            None => n - 1,
        };
        let path = matches[next].clone();
        for depth in 0..path.len() {
            self.expanded.insert(path_key(&path[..depth].to_vec()));
        }
        self.selected = Some(path.clone());
        self.marked = vec![path.clone()];
        self.scroll_to = Some(path);
    }

    /// The selected container (or the root) that new tags are added to.
    /// Where the toolbar's add buttons insert, and the only type allowed there (
    /// updateActionStates): a selected compound takes any type, a list only its element
    /// type (any while it has none), and other tags nothing.
    /// Whether every item of the list at `p` is deleted (so it is as good as empty).
    fn list_all_gone(&self, p: &TagPath) -> bool {
        match get_ref(&self.root.tag, p) {
            Some(Tag::List(l)) => (0..l.len()).all(|i| {
                let mut c = p.clone();
                c.push(Seg::Index(i));
                self.under_gone(&c)
            }),
            _ => false,
        }
    }

    fn add_target(&mut self) -> Option<(TagPath, Option<TagType>)> {
        let path = self.selected.clone()?;
        // A list whose items are all deleted takes any type again.
        let emptied = self.list_all_gone(&path);
        match get_mut(&mut self.root.tag, &path)? {
            Tag::Compound(_) => Some((path, None)),
            Tag::List(l) => {
                let only = (l.element_type() != TagType::End && !emptied).then(|| l.element_type());
                Some((path, only))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        ui: &mut Ui,
        cx: &RowCtx,
        label: &str,
        tag: &mut Tag,
        path: TagPath,
        in_compound: bool,
        list_len: usize,
        actions: &mut Vec<Action>,
    ) {
        let depth = path.len() as f32;
        let k = cx.k;
        let rh = ROW * k;
        let (rect, resp) = ui.allocate_exact_size(vec2(cx.width, rh), Sense::click());
        let key = path_key(&path);
        let in_marked = cx.marked.contains(&key);
        let selected = in_marked || cx.selected.as_ref() == Some(&path);
        let several = in_marked && cx.marked.len() > 1;
        cx.rows.borrow_mut().push(RowInfo {
            path: path.clone(),
            rect,
            field: None,
        });
        let found = !cx.find.is_empty() && tag_matches(in_compound.then_some(label), tag, &cx.find.to_lowercase());
        if cx.scroll_to == Some(&path) {
            ui.scroll_to_rect(rect, Some(egui::Align::Center));
        }
        let p = ui.painter().clone();
        let band = cx.stripe.get();
        cx.stripe.set(band + 1);
        let gone_root = cx
            .marks
            .iter()
            .find(|m| m.kind == Kind::Gone && path.starts_with(m.path.as_slice()))
            .map(|m| m.path.clone());
        let is_gone = gone_root.is_some();
        let redoable = cx.undone.iter().any(|u| *u.path() == path);
        let own = cx.marks.iter().find(|m| m.path == path);
        let is_fresh = own.is_some_and(|m| m.kind == Kind::Fresh);
        let is_edited = own.is_some_and(|m| m.kind == Kind::Edited);
        // Undo is offered once there is something to undo: an edit, or a change to what was added.
        let undoable = own.is_some_and(|m| match (&m.kind, &m.base) {
            (Kind::Edited, _) => true,
            (Kind::Fresh, Some((name, base))) => {
                base != &*tag
                    || (matches!(path.last(), Some(Seg::Key(_))) && name.as_str() != label)
            }
            _ => false,
        });
        if band % 2 == 1 {
            p.rect_filled(rect, 0.0, Color32::from_rgba_premultiplied(7, 7, 7, 7));
        }
        if selected {
            p.rect_filled(rect, 0.0, theme::accent_wash(0.26));
        } else if found {
            p.rect_filled(rect, 0.0, Color32::from_rgb(0x4A, 0x40, 0x1C));
        } else if resp.hovered() {
            // A faint lift in the page accent; the selected row is stronger.
            p.rect_filled(rect, 0.0, theme::accent_wash(0.14));
        }
        // A bar at the left edge: red for a deleted tag, green for a new one, orange for one that
        // was changed.
        if is_fresh || is_edited || is_gone {
            p.rect_filled(
                Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                0.0,
                if is_gone {
                    theme::RED
                } else if is_fresh {
                    theme::EDITOR_ACCENT
                } else {
                    EDITED
                },
            );
        }
        let mut x = rect.left() + 6.0 * k + depth * INDENT * k;
        // Arrays open in the hex editor instead of unfolding.
        let container = matches!(tag, Tag::Compound(_) | Tag::List(_));
        let open = cx.expanded.contains(&key);
        // The arrow is only there when there is something to open.
        let has_children = match &*tag {
            Tag::Compound(c) => !c.is_empty(),
            Tag::List(l) => !l.is_empty(),
            _ => false,
        };
        if container && has_children {
            let cr = Rect::from_center_size(pos2(x + 5.0 * k, rect.center().y), Vec2::splat(9.0 * k));
            icons::paint(
                &p,
                cr,
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme::text_muted(),
            );
            if resp.clicked()
                && ui
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|pos| pos.x < x + 14.0 * k)
            {
                actions.push(Action::Toggle(key.clone()));
            }
        }
        x += 14.0 * k;
        type_icon(
            &p,
            Rect::from_min_size(pos2(x, rect.top() + 2.0 * k), Vec2::splat(14.0 * k)),
            tag.tag_type(),
        );
        x += 20.0 * k;
        // A tag in a list has no name of its own, only its place; one in a compound is named.
        if in_compound {
            let name_galley = p.layout_no_wrap(label.to_string(), theme::regular(13.0 * k), theme::text());
            let name_w = name_galley.size().x;
            p.galley(
                pos2(x, rect.center().y - name_galley.size().y / 2.0),
                name_galley,
                theme::text(),
            );
            x += name_w + 6.0 * k;
        }
        if resp.clicked() {
            let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            actions.push(if command {
                Action::SelectMore(path.clone())
            } else if shift {
                Action::SelectRange(path.clone())
            } else {
                Action::Select(path.clone())
            });
        } else if resp.secondary_clicked() && !in_marked {
            // Right-clicking inside the selection keeps it, so the menu acts on all of it.
            actions.push(Action::Select(path.clone()));
        }
        // The menu about to open offers Paste for text copied elsewhere too.
        if resp.secondary_clicked() {
            clip_sync();
        }
        if resp.double_clicked() {
            if in_compound && !is_gone && !cx.read_only {
                // Double-click renames; a folder opens and closes with its arrow.
                actions.push(Action::StartRename(path.clone(), label.to_string()));
            } else if container {
                actions.push(Action::Toggle(key.clone()));
            }
        }
        let count = crate::i18n::counted;
        let value_rect =
            |w: f32| Rect::from_min_size(pos2(x, rect.top() + 1.0 * k), vec2(w, rh - 2.0 * k));
        let counted = match &*tag {
            Tag::Compound(c) => Some(count(c.len(), "tag")),
            Tag::List(l) => Some(count(l.len(), "tag")),
            Tag::ByteArray(a) => Some(count(a.len(), "byte")),
            Tag::IntArray(a) => Some(count(a.len(), "int")),
            Tag::LongArray(a) => Some(count(a.len(), "long")),
            _ => None,
        };
        // An item stack is shown by what it holds: its picture, its name and how many.
        let item = match &*tag {
            Tag::Compound(c) => item_stack(c),
            _ => None,
        };
        // Otherwise a block entity, entity or block state: its picture and name.
        let thing = match &*tag {
            // (Not where the notes already picture it: a Bedrock player has an `identifier` too, and
            // showed the player twice, a head and then the notes' own person.)
            Tag::Compound(c) if item.is_none() && cx.styles.get(&path).is_none_or(|s| s.icon.is_none()) => thing_of(&as_entity(c, &path)),
            _ => None,
        };
        // Where an extension's icon and label (or our own hint) go.
        let mut after;
        let mut gloss = None;
        match &mut *tag {
            _ if counted.is_some() => {
                let g = p.layout_no_wrap(
                    counted.unwrap_or_default(),
                    theme::regular(12.0 * k),
                    theme::text_dim(),
                );
                let hint_w = g.size().x;
                p.galley(
                    pos2(x, rect.center().y - g.size().y / 2.0),
                    g,
                    theme::text_dim(),
                );
                after = x + hint_w + 8.0 * k;
                // An item stack: its picture, name and how many, after the count of tags.
                if let Some((id, n)) = &item {
                    let ir = Rect::from_min_size(pos2(after, rect.center().y - 8.0 * k), Vec2::splat(16.0 * k));
                    // Enchanted: tinted purple.
                    let enchanted = matches!(&*tag, Tag::Compound(c) if !crate::enchant::read(c).is_empty());
                    let tint = if enchanted { crate::enchant::PURPLE } else { Color32::WHITE };
                    // Bedrock keeps a stack with no name and no count in every empty slot: a gray
                    // grass block, and "Empty".
                    let empty = matches!(&*tag, Tag::Compound(c) if is_bedrock_item(c)) && (id.is_empty() || *n == Some(0));
                    let drawn = if empty {
                        icons::item_texture("grass_block").is_some_and(|f| icons::gray_image(&p, ir, &f))
                    } else {
                        icons::item_icon(&p, ir, id, tint)
                    };
                    if !drawn {
                        icons::paint(&p, ir, Icon::File, theme::text_dim());
                    }
                    let ink = if enchanted {
                        Color32::from_rgb(0xCF, 0xA8, 0xFF)
                    } else if empty {
                        theme::text_dim()
                    } else {
                        theme::text()
                    };
                    after += 22.0 * k;
                    let shown_name = if empty { t!("nbt_view.empty").to_string() } else { item_name(id) };
                    let name = p.layout_no_wrap(shown_name, theme::regular(13.0 * k), ink);
                    let w = name.size().x;
                    p.galley(pos2(after, rect.center().y - name.size().y / 2.0), name, ink);
                    after += w + 6.0 * k;
                    // Its custom name, in italics.
                    if let Some(custom) = tag.as_compound().and_then(crate::naming::item_name).filter(|n| !n.trim().is_empty()) {
                        let g = p.layout_no_wrap(format!("\u{201c}{custom}\u{201d}"), theme::italic(12.5 * k), theme::text_muted());
                        let w = g.size().x;
                        p.galley(pos2(after, rect.center().y - g.size().y / 2.0), g, theme::text_muted());
                        after += w + 6.0 * k;
                    }
                    if !empty && n.is_some_and(|n| n != 1) {
                        let c = p.layout_no_wrap(
                            format!("\u{d7}{}", n.unwrap_or_default()),
                            theme::regular(12.5 * k),
                            theme::text_muted(),
                        );
                        let w = c.size().x;
                        p.galley(pos2(after, rect.center().y - c.size().y / 2.0), c, theme::text_muted());
                        after += w + 8.0 * k;
                    }
                }
                if let Some((icon, name)) = &thing {
                    let ir = Rect::from_min_size(pos2(after, rect.center().y - 8.0 * k), Vec2::splat(16.0 * k));
                    if !icons::item_icon(&p, ir, icon, Color32::WHITE) {
                        icons::paint(&p, ir, Icon::File, theme::text_dim());
                    }
                    after += 22.0 * k;
                    // Half of a large chest: named so, with which half and where the other is,
                    // and a dot in a color of the pair's own.
                    let pair = cx.chests.get(&path).copied();
                    let shown = if pair.is_some() { t!("nbt_view.large", name = name) } else { name.clone() };
                    let g = p.layout_no_wrap(shown, theme::regular(13.0 * k), theme::text());
                    let w = g.size().x;
                    p.galley(pos2(after, rect.center().y - g.size().y / 2.0), g, theme::text());
                    after += w + 8.0 * k;
                    // Its custom name (a named mob, a named chest), in italics.
                    if let Some(custom) = tag.as_compound().and_then(crate::naming::mob_name).filter(|n| !n.trim().is_empty()) {
                        let g = p.layout_no_wrap(format!("\u{201c}{custom}\u{201d}"), theme::italic(12.5 * k), theme::text_muted());
                        let w = g.size().x;
                        p.galley(pos2(after, rect.center().y - g.size().y / 2.0), g, theme::text_muted());
                        after += w + 8.0 * k;
                    }
                    if let (Some((right, other)), Some(Seg::Index(me))) = (pair, path.last()) {
                        let hue = ((*me).min(other) as f32 * 0.618_034).fract();
                        let dot = Color32::from(egui::ecolor::Hsva::new(hue, 0.55, 0.95, 1.0));
                        p.circle_filled(pos2(after + 4.0 * k, rect.center().y), 4.0 * k, dot);
                        after += 12.0 * k;
                        let note = t!("nbt_view.half", value = if right { t!("nbt_view.right") } else { t!("nbt_view.left") });
                        let g = p.layout_no_wrap(note, theme::regular(12.0 * k), theme::text_dim());
                        let w = g.size().x;
                        p.galley(pos2(after, rect.center().y - g.size().y / 2.0), g, theme::text_dim());
                        after += w + 8.0 * k;
                    }
                }
                if matches!(&*tag, Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_)) && !is_gone {
                    // "Hex Edit..." is on offer on the selected or hovered row.
                    // (The row itself stops being hovered once the pointer is on the button.)
                    let over_row = ui.input(|i| i.pointer.hover_pos()).is_some_and(|q| rect.contains(q));
                    if selected || over_row {
                        let font = theme::regular(12.0 * k);
                        let w = p.layout_no_wrap(t!("nbt_view.hex_edit").into(), font.clone(), theme::text()).size().x + 16.0 * k;
                        let br = Rect::from_min_size(pos2(after, rect.top() + 2.0 * k), vec2(w, rh - 4.0 * k));
                        let bresp = ui.interact(br, ui.id().with(("hex-open", &key)), Sense::click());
                        p.rect_filled(
                            br,
                            theme::radius(3),
                            if bresp.hovered() { theme::button_hover() } else { theme::button() },
                        );
                        p.text(br.center(), Align2::CENTER_CENTER, t!("nbt_view.hex_edit"), font, theme::text());
                        if bresp.clicked() {
                            actions.push(Action::OpenHex(path.clone()));
                        }
                    }
                    after += 90.0 * k;
                }
            }
            scalar => {
                gloss = hint(label, scalar);
                let vid = Id::new(("value-box", &key));
                let typed_in = ui.data(|d| d.get_temp::<Id>(vid)).is_some_and(|id| ui.memory(|m| m.has_focus(id)));
                // (While it is typed in, a fraction shows all its digits.)
                let fraction = |digits: &dyn Fn() -> String| {
                    let usual = if cx.full_precision { 150.0 } else { 70.0 };
                    let all = if cx.full_precision || typed_in { digits().len() as f32 * 7.6 + 18.0 } else { 0.0 };
                    all.max(usual) * k
                };
                let text_len = match &*scalar {
                    Tag::String(s) => (s.chars().count().clamp(4, 60) as f32 * 7.2 + 14.0) * k,
                    Tag::Long(v) => (v.to_string().len() as f32 * 7.6 + 16.0) * k,
                    Tag::Float(v) => fraction(&|| v.text()),
                    Tag::Double(v) => fraction(&|| v.text()),
                    other => other
                        .as_i64()
                        .map_or(40.0 * k, |v| (v.to_string().len() as f32 * 7.6 + 18.0) * k),
                };
                let r = value_rect(text_len.max(36.0 * k));
                if let Some(info) = cx.rows.borrow_mut().last_mut() {
                    info.field = Some(r);
                }
                p.rect_filled(r, theme::radius(2), theme::field());
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                child.style_mut().visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                child.style_mut().visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                child.style_mut().visuals.extreme_bg_color = Color32::TRANSPARENT;
                child.style_mut().spacing.interact_size.y = rh - 2.0 * k;
                child.style_mut().spacing.button_padding = vec2(4.0 * k, 0.0);
                child.style_mut().override_font_id = Some(theme::regular(13.0 * k));
                // While a number box is being typed in, only characters a number can have get in.
                let floating = matches!(scalar, Tag::Float(_) | Tag::Double(_));
                if !matches!(scalar, Tag::String(_)) && typed_in {
                    ui.input_mut(|i| i.events.retain_mut(|e| of_a_number(e, floating)));
                }
                let resp = child
                    .add_enabled_ui(!cx.read_only && !is_gone, |ui| match scalar {
                        Tag::Byte(v) => ui.add_sized(r.size(), egui::DragValue::new(v)),
                        Tag::Short(v) => ui.add_sized(r.size(), egui::DragValue::new(v)),
                        Tag::Int(v) => ui.add_sized(r.size(), egui::DragValue::new(v)),
                        Tag::Long(v) => ui.add_sized(r.size(), |ui: &mut Ui| number::show(ui, v, true, |b| b)),
                        Tag::Float(v) => ui.add_sized(r.size(), |ui: &mut Ui| number::show(ui, v, cx.full_precision, |b| b.speed(0.1).max_decimals(4))),
                        Tag::Double(v) => ui.add_sized(r.size(), |ui: &mut Ui| number::show(ui, v, cx.full_precision, |b| b.speed(0.1).max_decimals(4))),
                        Tag::String(s) => {
                            ui.add_sized(r.size(), egui::TextEdit::singleline(s).frame(false))
                        }
                        _ => ui.label(""),
                    })
                    .inner;
                ui.data_mut(|d| d.insert_temp(vid, resp.id));
                number::without_old_steps(&resp);
                if resp.has_focus() {
                    cx.typing.set(true);
                }
                if resp.drag_started() || resp.gained_focus() {
                    actions.push(Action::Snapshot);
                }
                if resp.changed() {
                    actions.push(Action::ChangedAt(path.clone()));
                }
                after = r.right() + 10.0 * k;
            }
        }
        // The notes from info (a picture and a label), else our own hint.
        let style = cx.styles.get(&path);
        if let Some(icon) = style.and_then(|s| s.icon) {
            let ir = Rect::from_min_size(pos2(after, rect.top() + 1.0 * k), Vec2::splat(rh - 2.0 * k));
            let drawn = match icon {
                crate::info::NoteIcon::Pack(names) => names
                    .iter()
                    .find_map(|n| icons::pack_texture(n))
                    .is_some_and(|f| icons::file_image(&p, ir, &f)),
                crate::info::NoteIcon::Own(i) => {
                    icons::paint(&p, ir, i, theme::text_muted());
                    true
                }
                crate::info::NoteIcon::Image(name) => icons::image(&p, ir, name, Color32::WHITE),
            };
            if drawn {
                after += rh + 2.0 * k;
            }
        }
        let label_text = style
            .and_then(|s| {
                s.label
                    .clone()
                    .map(|l| (l, s.color.as_deref().and_then(named_color)))
            })
            .or_else(|| gloss.map(|(t, emphasis)| (t, emphasis.then_some(theme::YELLOW))));
        if let Some((text, color)) = label_text {
            p.text(
                pos2(after, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                theme::italic(12.5 * k),
                color.unwrap_or(Color32::from_rgb(0x5E, 0x68, 0x75)),
            );
        }
        // Deleted: the row fades, and the only thing left to do with it is bring it back.
        if is_gone {
            p.rect_filled(rect, 0.0, Color32::from_rgba_premultiplied(34, 14, 16, 150));
            // The bar stays bright above the fade.
            p.rect_filled(
                Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                0.0,
                theme::RED,
            );
        }
        if !cx.read_only {
            if let Some(root) = gone_root {
                ctx_menu::context(ui, &resp, |ui, _| {
                    if white_item(ui, Icon::Undo, t!("common.undo")) {
                        actions.push(Action::Restore(root.clone()));
                    }
                });
            } else if resp.secondary_clicked() || ctx_menu::is_open_for(ui.ctx(), &resp) {
                // (Worked out for the row whose menu is open only: a chunk can have thousands.)
                let extras = {
                    let mut e = Extras { data_version: cx.data_version, ..Default::default() };
                    match &*tag {
                        Tag::Compound(c) => {
                            let kind_ok = c.get("id").and_then(Tag::as_str).is_some_and(|i| crate::inventory::Kind::of_container(i).is_some());
                            // (A minecart's chest is among its own options, see `mob_menu`.)
                            if kind_ok && !crate::naming::is_mob(c) && matches!(c.get("Items"), Some(Tag::List(_))) {
                                let mut p = path.clone();
                                p.push(Seg::Key("Items".into()));
                                e.inventory = Some(p);
                            }
                            if let Some((id, n)) = &item {
                                let empty = is_bedrock_item(c) && (id.is_empty() || *n == Some(0));
                                e.map = crate::naming::map_file(c, id);
                                if !empty && item_id_key(tag).is_some() {
                                    e.name = Some((true, crate::naming::item_name(c).unwrap_or_default()));
                                    use crate::item_edit::{Rule, modifiers, rule_blocks};
                                    e.item = Some((modifiers(c, cx.data_version), rule_blocks(c, Rule::Break, cx.data_version), rule_blocks(c, Rule::Place, cx.data_version)));
                                    if crate::inventory::durability(id).is_some() {
                                        e.unbreakable = Some(crate::naming::is_unbreakable(c));
                                    }
                                }
                            }
                            let block_entity = c.contains_key("x") && c.contains_key("y") && c.contains_key("z");
                            if crate::rich_text::is_sign(c) {
                                e.text = Some(false);
                            } else if crate::rich_text::is_book(c) {
                                e.text = Some(true);
                            }
                            if let Some(at) = crate::map_view::feet(c) {
                                e.locate = Some(at);
                            } else if block_entity {
                                let n = |k: &str| c.get(k).and_then(Tag::as_f64);
                                if let (Some(x), Some(y), Some(z)) = (n("x"), n("y"), n("z")) {
                                    e.locate = Some([x, y, z]);
                                }
                            }
                            if item.is_none() {
                                e.mob = mob_menu(&as_entity(c, &path), block_entity, cx.data_version);
                            }
                            // A spawner's mob; a container's lock.
                            if block_entity {
                                let spawner = crate::mob_edit::is_spawner(c).then(|| crate::mob_edit::spawner_mob(c));
                                let lock = crate::mob_edit::lockable(c).then(|| crate::mob_edit::lock(c));
                                if spawner.is_some() || lock.is_some() {
                                    e.block = Some(BlockMenu { spawner, lock });
                                }
                            }
                            if e.name.is_none() && (crate::naming::is_mob(c) || (kind_ok && block_entity)) {
                                e.name = Some((false, crate::naming::mob_name(c).unwrap_or_default()));
                            }
                        }
                        Tag::List(l) => {
                            let named = matches!(label, "Inventory" | "EnderItems" | "EnderChestInventory" | "ChestItems") || (label == "Items" && cx.container.get());
                            if named && matches!(l.element_type(), TagType::Compound | TagType::End) {
                                e.inventory = Some(path.clone());
                            }
                        }
                        _ => {}
                    }
                    e
                };
                ctx_menu::context(ui, &resp, |ui, mcx| {
                    Self::menu(
                        ui,
                        mcx,
                        &path,
                        label,
                        tag,
                        in_compound,
                        list_len,
                        cx.has_clipboard,
                        cx.deletable,
                        several,
                        undoable,
                        redoable,
                        &extras,
                        actions,
                    )
                });
            }
        }
        if container && open {
            match tag {
                Tag::Compound(c) => {
                    // (A mob's `Items` are a donkey's chest; an armor stand's are what it wears.)
                    let carries = |i: &str| crate::naming::is_mob(c) && !i.to_ascii_lowercase().replace('_', "").ends_with("armorstand");
                    let is_container = c.get("id").and_then(Tag::as_str).is_some_and(|i| crate::inventory::Kind::of_container(i).is_some() || carries(i));
                    let outer = cx.container.replace(is_container);
                    // Shown by type, then name; the stored order is unchanged.
                    let mut keys: Vec<String> = c.keys().cloned().collect();
                    keys.sort_by_cached_key(|k| (type_rank(c[k].tag_type()), k.to_lowercase()));
                    for k in keys {
                        let mut child = path.clone();
                        child.push(Seg::Key(k.clone()));
                        if let Some(v) = c.get_mut(&k) {
                            Self::row(ui, cx, &k, v, child, true, 0, actions);
                        }
                    }
                    cx.container.set(outer);
                }
                Tag::List(l) => {
                    let len = l.len();
                    for (i, v) in l.iter_mut().enumerate() {
                        let mut child = path.clone();
                        child.push(Seg::Index(i));
                        Self::row(ui, cx, &i.to_string(), v, child, false, len, actions);
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn menu(
        ui: &mut Ui,
        cx: &mut ctx_menu::Cx,
        path: &TagPath,
        label: &str,
        tag: &Tag,
        in_compound: bool,
        list_len: usize,
        has_clipboard: bool,
        deletable: bool,
        several: bool,
        undoable: bool,
        redoable: bool,
        extras: &Extras,
        actions: &mut Vec<Action>,
    ) {
        let root = path.is_empty();
        if root && crate::grf_view::is_grf(tag) {
            if ctx_menu::item(ui, Icon::File, t!("common.edit_grf"), "", true) {
                actions.push(Action::OpenGrf);
            }
            ctx_menu::separator(ui);
        }
        if root && crate::rules_view::detect(tag).is_some() {
            if ctx_menu::item(ui, Icon::Level, t!("rules_view.edit_world_settings"), "", true) {
                actions.push(Action::OpenRules);
            }
            ctx_menu::separator(ui);
        }
        if several && !root {
            // Several tags selected: only what applies to all of them.
            let mut item = |ui: &mut Ui, icon: Icon, text: &str, hint: &str, a: Action| {
                if ctx_menu::item(ui, icon, text, hint, true) {
                    actions.push(a);
                }
            };
            item(ui, Icon::Cut, t!("common.cut"), &ctx_menu::shortcut("X"), Action::Cut(path.clone()));
            item(ui, Icon::Copy, t!("common.copy"), &ctx_menu::shortcut("C"), Action::Copy(path.clone()));
            ctx_menu::separator(ui);
            item(ui, Icon::Trash, t!("common.delete"), t!("common.del"), Action::Delete(path.clone()));
            return;
        }
        if undoable && white_item(ui, Icon::Undo, t!("common.undo")) {
            actions.push(Action::Restore(path.clone()));
        }
        if redoable && white_item(ui, Icon::Redo, t!("common.redo")) {
            actions.push(Action::RedoAt(path.clone()));
        }
        if matches!(tag, Tag::Compound(_) | Tag::List(_)) {
            let picked = ctx_menu::submenu(ui, cx, Icon::Plus, t!("nbt_view.add_tag"), |ui| {
                let mut picked = None;
                for (t, name) in addable() {
                    if let Tag::List(l) = tag {
                        if l.element_type() != TagType::End && l.element_type() != t {
                            continue;
                        }
                    }
                    if ctx_menu::painted(ui, name, "", true, |p, r, _| type_icon(p, r, t)) {
                        picked = Some(t);
                    }
                }
                picked
            });
            if let Some(t) = picked {
                actions.push(Action::Add(path.clone(), t));
            }
            ctx_menu::separator(ui);
        }
        if let Some(book) = extras.text {
            if white_item(ui, Icon::File, if book { t!("text_edit.book_title") } else { t!("text_edit.sign_title") }) {
                actions.push(Action::OpenText(path.clone()));
            }
            ctx_menu::separator(ui);
        }
        if let Some(at) = extras.locate {
            if white_item(ui, Icon::ChunkGrid, t!("nbt_view.locate_in_explorer")) {
                actions.push(Action::Locate(at));
            }
            ctx_menu::separator(ui);
        }
        // An inventory list opens as the game's inventory screen.
        if let Some(target) = &extras.inventory {
            if ctx_menu::painted(ui, t!("common.edit_inventory"), "", true, ctx_menu::item_icon("chest")) {
                actions.push(Action::OpenInventory(target.clone()));
            }
            ctx_menu::separator(ui);
        }
        // An item stack: what it is and has, together under `Item ▸`.
        if item_id_key(tag).is_some() {
            let current = tag.as_compound().and_then(item_stack).map(|(id, _)| id).unwrap_or_default();
            // Console and old worlds do not have every item, or no name or number for it: only those they have are offered.
            let form = tag.as_compound().map_or_else(Default::default, |c| crate::mob_edit::StackForm::of(c, extras.data_version));
            let icon = current.clone();
            let chosen = ctx_menu::submenu_painted(ui, cx, move |p, r, ink| {
                if !icons::item_icon_gray(p, r, &icon) {
                    icons::paint(p, r, Icon::File, ink);
                }
            }, t!("common.item"), 260.0, 380.0, |ui| {
                let old = ctx_menu::set_row_width(ui.ctx(), 260.0);
                let mut inner = ctx_menu::Cx::default();
                let mut out: Vec<Action> = Vec::new();
                // The item, and how many (at the top of the list, up to what the stack's count
                // holds: an int 99, as the game reads it; a byte 127).
                if let Some(c) = tag.as_compound() {
                    let (count_key, count) = match (c.get("count"), c.get("Count")) {
                        (Some(t), _) => ("count", t.as_i64().unwrap_or(1)),
                        (None, Some(t)) => ("Count", t.as_i64().unwrap_or(1)),
                        _ => ("count", 1),
                    };
                    let most = if count_key == "count" { 99 } else { 127 };
                    let picked = ctx_menu::submenu_wide(ui, &mut inner, Icon::Refresh, t!("common.change_item"), crate::item_picker::WIDTH, crate::item_picker::HEIGHT + 30.0, |ui| {
                        crate::item_picker::show_counted(ui, &current, form, count, most)
                    });
                    // A potion's kind and effects; a shulker box's color.
                    if let Some(e) = crate::item_edit::special_rows(ui, &mut inner, &path_key(path), &current, c, extras.data_version) {
                        out.push(Action::EditItem(path.clone(), e));
                    }
                    if let Some((id, n)) = picked {
                        if let Some(id) = id {
                            out.push(Action::SetItem(path.clone(), id));
                        }
                        if n != count {
                            let mut p = path.clone();
                            p.push(Seg::Key(count_key.into()));
                            let value = match c.get(count_key) {
                                Some(Tag::Byte(_)) => Tag::Byte(n as i8),
                                Some(Tag::Short(_)) => Tag::Short(n as i16),
                                _ => Tag::Int(n as i32),
                            };
                            out.push(Action::SetValues(vec![(p, value)], t!("nbt_view.set_the_count_to", n = n)));
                        }
                    }
                    if let Some(e) = crate::enchant::menu(ui, &mut inner, &crate::enchant::read(c), crate::mob_edit::old_stack(c)) {
                        out.push(Action::SetEnchant(path.clone(), e));
                    }
                }
                if let Some(on) = extras.unbreakable {
                    if ctx_menu::toggle(ui, t!("common.unbreakable"), on) {
                        out.push(Action::SetUnbreakable(path.clone(), !on));
                    }
                }
                if let Some((mods, breaks, places)) = &extras.item {
                    if let Some(e) = crate::item_edit::menu_rows(ui, &mut inner, &path_key(path), mods.as_deref(), breaks, places) {
                        out.push(Action::EditItem(path.clone(), e));
                    }
                }
                if let Some((true, current)) = &extras.name {
                    if let Some(n) = crate::item_edit::name_menu(ui, &mut inner, current) {
                        out.push(Action::SetName(path.clone(), n));
                    }
                }
                if let Some(map) = &extras.map {
                    if ctx_menu::painted(ui, t!("common.open_map_editor"), "", true, ctx_menu::item_icon("filled_map")) {
                        out.push(Action::OpenMap(map.clone()));
                    }
                }
                ctx_menu::set_row_width(ui.ctx(), old);
                (!out.is_empty()).then_some(out)
            });
            actions.extend(chosen.into_iter().flatten());
            ctx_menu::separator(ui);
        }
        // A mob (or armor stand, item frame, boat...): what it is and has, under its name; an end
        // gateway: where it sends things.
        if let Some(m) = &extras.mob {
            let gateway = m.gateway.is_some();
            let title = if gateway { t!("nbt_view.end_gateway").to_string() } else { item_name(&m.id) };
            let egg = if gateway { "end_portal_frame".to_string() } else { m.icon.clone() };
            let chosen = ctx_menu::submenu_painted(ui, cx, move |p, r, ink| {
                if !icons::item_icon_gray(p, r, &egg) {
                    icons::paint(p, r, Icon::File, ink);
                }
            }, &title, MOB_MENU_WIDTH, mob_menu_height(m), |ui| {
                let out = mob_menu_body(ui, m, path);
                (!out.is_empty()).then_some(out)
            });
            actions.extend(chosen.into_iter().flatten());
            ctx_menu::separator(ui);
        } else if extras.name.as_ref().is_some_and(|(item, _)| !item) || extras.block.is_some() {
            use crate::mob_edit::MobEdit;
            // A spawner: the mob it spawns, from the list of mobs.
            if let Some(spawner) = extras.block.as_ref().and_then(|b| b.spawner.as_ref()) {
                let label = t!("nbt_view.spawns", value = spawner.as_deref().map_or_else(|| t!("nbt_view.nothing_2").to_string(), item_name));
                let egg = spawner.as_deref().map_or_else(|| "spawner".to_string(), |id| format!("{}_spawn_egg", id.trim_start_matches("minecraft:")));
                let picked = ctx_menu::submenu_painted(ui, cx, ctx_menu::item_icon(&egg), &label, crate::item_picker::WIDTH, crate::item_picker::HEIGHT, |ui| {
                    crate::item_picker::show_mobs(ui, spawner.as_deref())
                });
                if let Some(id) = picked {
                    actions.push(Action::EditMob(path.clone(), MobEdit::SpawnerMob(id)));
                }
            }
            // A beacon: its powers and their level, together under Beacon.
            if let Some(c) = tag.as_compound().filter(|c| crate::mob_edit::is_beacon(c)) {
                if let Some(e) = crate::explorer_ui::beacon_submenu(ui, cx, c) {
                    actions.push(Action::EditMob(path.clone(), e));
                }
            }
            // A container: its lock (the name of the key that opens it) and its name.
            if let Some(key) = extras.block.as_ref().and_then(|b| b.lock.as_ref()) {
                let label = if key.is_empty() { t!("common.lock").to_string() } else { t!("common.lock_2", key = key) };
                let picked = ctx_menu::submenu_painted(ui, cx, ctx_menu::item_icon("tripwire_hook"), &label, 300.0, 80.0, |ui| {
                    let old = ctx_menu::set_row_width(ui.ctx(), 300.0);
                    let mut got = None;
                    if let Some(k) = ctx_menu::text_row(ui, Icon::Rename, t!("common.key_name"), key, t!("common.name_of_the_key_item")) {
                        if k.trim() != key {
                            got = Some(k.trim().to_string());
                        }
                    }
                    if !key.is_empty() && ctx_menu::item(ui, Icon::Trash, t!("common.unlock"), "", true) {
                        got = Some(String::new());
                    }
                    ctx_menu::set_row_width(ui.ctx(), old);
                    got
                });
                if let Some(k) = picked {
                    actions.push(Action::EditMob(path.clone(), MobEdit::Lock(k)));
                }
            }
            if let Some((false, current)) = &extras.name {
                if let Some(n) = crate::item_edit::name_menu(ui, cx, current) {
                    actions.push(Action::SetName(path.clone(), n));
                }
            }
            ctx_menu::separator(ui);
        }
        // Arrays open in the hex editor, and as a picture where there is one.
        if matches!(tag, Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_)) {
            if ctx_menu::item(ui, Icon::File, t!("nbt_view.hex_edit"), "", true) {
                actions.push(Action::OpenHex(path.clone()));
            }
            ctx_menu::separator(ui);
        }
        let mut item = |ui: &mut Ui, icon: Icon, text: &str, hint: &str, on: bool, a: Action| {
            if ctx_menu::item(ui, icon, text, hint, on) {
                actions.push(a);
            }
        };
        if !root {
            item(
                ui,
                Icon::Cut,
                t!("common.cut"),
                &ctx_menu::shortcut("X"),
                true,
                Action::Cut(path.clone()),
            );
        }
        item(
            ui,
            Icon::Copy,
            t!("common.copy"),
            &ctx_menu::shortcut("C"),
            true,
            Action::Copy(path.clone()),
        );
        if matches!(tag, Tag::Compound(_) | Tag::List(_)) {
            item(
                ui,
                Icon::Paste,
                t!("common.paste"),
                &ctx_menu::shortcut("V"),
                has_clipboard,
                Action::Paste(path.clone()),
            );
        }
        if !root {
            let can_move = matches!(path.last(), Some(Seg::Index(i)) if *i > 0 || i + 1 < list_len);
            if in_compound || can_move {
                ctx_menu::separator(ui);
            }
            if in_compound {
                item(
                    ui,
                    Icon::Rename,
                    t!("common.rename"),
                    t!("common.double_click"),
                    true,
                    Action::StartRename(path.clone(), label.to_string()),
                );
            }
            // Only list entries have an order that shows (compounds list by type and name).
            if let Some(Seg::Index(i)) = path.last() {
                if *i > 0 {
                    item(ui, Icon::ArrowUp, t!("nbt_view.move_up"), "", true, Action::Move(path.clone(), -1));
                }
                if i + 1 < list_len {
                    item(ui, Icon::ArrowDown, t!("nbt_view.move_down"), "", true, Action::Move(path.clone(), 1));
                }
            }
            ctx_menu::separator(ui);
            item(
                ui,
                Icon::Trash,
                t!("common.delete"),
                t!("common.del"),
                true,
                Action::Delete(path.clone()),
            );
        } else if deletable {
            // The top tag is the whole file (or database record): delete that.
            ctx_menu::separator(ui);
            item(ui, Icon::Trash, t!("nbt_view.delete_file"), "", true, Action::DeleteDocument);
        }
    }

    /// What an action on `p` applies to: the whole selection when `p` is in it, else just `p`.
    /// Tags inside another selected tag are left out, and the rest are in display order.
    fn targets(&self, p: &TagPath) -> Vec<TagPath> {
        if !self.marked.contains(p) {
            return vec![p.clone()];
        }
        let inside = |q: &TagPath, o: &TagPath| q.len() > o.len() && q[..o.len()] == o[..];
        let mut out: Vec<TagPath> = self
            .marked
            .iter()
            .filter(|q| !self.marked.iter().any(|o| inside(q, o)))
            .cloned()
            .collect();
        let order: HashMap<&TagPath, usize> =
            self.row_order.iter().enumerate().map(|(i, p)| (p, i)).collect();
        out.sort_by_key(|q| order.get(q).copied().unwrap_or(usize::MAX));
        out
    }

    /// Puts copies of the tags on the editor's clipboard.
    fn copy_tags(&mut self, paths: &[TagPath]) -> bool {
        let mut taken = Vec::new();
        let mut text = Vec::new();
        for p in paths {
            let Some(t) = get_mut(&mut self.root.tag, p) else {
                continue;
            };
            let name = match p.last() {
                Some(Seg::Key(k)) => k.clone(),
                _ => "copy".into(),
            };
            // Only a tag of a compound has a name worth writing.
            let written = if matches!(p.last(), Some(Seg::Key(_))) { name.clone() } else { String::new() };
            text.push(NamedTag { name: written, tag: t.clone() }.to_string());
            taken.push((name, t.clone()));
        }
        if taken.is_empty() {
            return false;
        }
        self.status = if taken.len() == 1 {
            t!("common.copied").into()
        } else {
            t!("nbt_view.copied_tags", taken = taken.len())
        };
        clip_set(taken);
        clip_publish(text.join("\n"));
        true
    }

    /// Whether the tag is deleted (or inside a deleted tag), so it is only waiting to go.
    fn under_gone(&self, p: &TagPath) -> bool {
        self.marks
            .list
            .iter()
            .any(|m| m.kind == Kind::Gone && p.starts_with(m.path.as_slice()))
    }

    fn is_fresh(&self, p: &TagPath) -> bool {
        self.marks.list.iter().any(|m| m.kind == Kind::Fresh && m.path == *p)
    }

    /// Takes the tag out of its compound or list.
    fn remove_at(&mut self, p: &TagPath) -> bool {
        let parent = p[..p.len() - 1].to_vec();
        match (get_mut(&mut self.root.tag, &parent), p.last()) {
            (Some(Tag::Compound(c)), Some(Seg::Key(k))) => c.shift_remove(k).is_some(),
            (Some(Tag::List(l)), Some(Seg::Index(i))) if *i < l.len() => {
                l.remove(*i);
                true
            }
            _ => false,
        }
    }

    /// Marks the tags deleted: they stay, red and faint, until the document is saved. A tag added
    /// since the last save was never kept, so that one really goes. The root cannot be deleted.
    /// `paths` is in display order, so going backwards takes higher list indices first.
    fn delete_tags(&mut self, paths: &[TagPath]) -> bool {
        let mut any = false;
        for p in paths.iter().rev().filter(|p| !p.is_empty()) {
            if self.under_gone(p) {
                continue;
            }
            if self.is_fresh(p) {
                if self.remove_at(p) {
                    self.marks.list.retain(|m| !m.path.starts_with(p.as_slice()));
                    self.undone.retain(|u| !u.path().starts_with(p.as_slice()));
                    if let Some(Seg::Index(i)) = p.last() {
                        self.close_gap(&p[..p.len() - 1].to_vec(), *i);
                    }
                    any = true;
                }
            } else {
                // Tags already deleted inside this one are part of it now.
                self.marks
                    .list
                    .retain(|m| !(m.kind == Kind::Gone && m.path.starts_with(p.as_slice())));
                self.marks.list.push(Mark {
                    kind: Kind::Gone,
                    path: p.clone(),
                    base: None,
                });
                any = true;
            }
        }
        if any {
            self.selected = None;
            self.marked.clear();
        }
        any
    }

    /// Removes the deleted tags for good (when the document is saved) and forgets what was new or
    /// changed.
    pub fn purge_deleted(&mut self) {
        let mut gone: Vec<TagPath> = self
            .marks
            .list
            .iter()
            .filter(|m| m.kind == Kind::Gone)
            .map(|m| m.path.clone())
            .collect();
        // Highest list indices first, so the others keep their places.
        gone.sort();
        gone.reverse();
        for p in gone.iter().filter(|p| !p.is_empty()) {
            self.remove_at(p);
        }
        self.marks.list.clear();
        self.undone.clear();
        if !gone.is_empty() {
            self.selected = None;
            self.marked.clear();
            self.generation += 1;
        }
    }

    /// Marks on the later items of `parent` move up one place after item `removed` is taken out.
    fn close_gap(&mut self, parent: &TagPath, removed: usize) {
        let depth = parent.len();
        for m in self.marks.list.iter_mut() {
            let q = &mut m.path;
            if q.len() > depth && q[..depth] == parent[..] {
                if let Seg::Index(i) = &mut q[depth] {
                    if *i > removed {
                        *i -= 1;
                    }
                }
            }
        }
    }

    /// Marks follow two list items that traded places.
    fn swap_marks(&mut self, parent: &TagPath, a: usize, b: usize) {
        let depth = parent.len();
        for m in self.marks.list.iter_mut() {
            let q = &mut m.path;
            if q.len() > depth && q[..depth] == parent[..] {
                if let Seg::Index(i) = &mut q[depth] {
                    if *i == a {
                        *i = b;
                    } else if *i == b {
                        *i = a;
                    }
                }
            }
        }
    }

    /// Marks follow a tag (and what is inside it) that was renamed to `key`.
    fn rename_marks(&mut self, tag: &TagPath, key: &str) {
        let depth = tag.len();
        for m in self.marks.list.iter_mut() {
            let q = &mut m.path;
            if q.len() >= depth && q[..depth] == tag[..] {
                q[depth - 1] = Seg::Key(key.to_string());
            }
        }
    }

    /// A tag that existed when the document was opened was changed (`before` is the document as
    /// this frame began): it gets an edited mark, which goes again once it is back as it was.
    fn note_edit(&mut self, p: &TagPath, before: &Snap) {
        // A fresh edit of the tag ends what it could redo.
        self.undone.retain(|u| u.path() != p);
        if self.under_gone(p) {
            return;
        }
        if self.marks.list.iter().any(|m| m.path == *p) {
            self.drop_if_reverted(p);
            return;
        }
        let (Some(was), Some(now)) = (get_ref(&before.root.tag, p), get_ref(&self.root.tag, p)) else {
            return;
        };
        if was != now {
            self.marks.list.push(Mark {
                kind: Kind::Edited,
                path: p.clone(),
                base: Some((seg_name(p), was.clone())),
            });
        }
    }

    /// Forgets an edited mark whose tag is exactly what it was.
    fn drop_if_reverted(&mut self, p: &TagPath) {
        let Some(now) = get_ref(&self.root.tag, p) else { return };
        let name = seg_name(p);
        self.marks.list.retain(|m| {
            !(m.kind == Kind::Edited
                && m.path == *p
                && m.base.as_ref().is_some_and(|(n, t)| *n == name && t == now))
        });
    }

    /// Gives the tag in a compound a new key, keeping its place; the marks follow. Returns the
    /// tag's new path, or `None` when the name is taken or the tag is not in a compound.
    fn rename_key(&mut self, p: &TagPath, new: &str) -> Option<TagPath> {
        let Some(Seg::Key(old)) = p.last() else { return None };
        let parent = p[..p.len() - 1].to_vec();
        let Some(Tag::Compound(c)) = get_mut(&mut self.root.tag, &parent) else {
            return None;
        };
        if c.contains_key(new) {
            return None;
        }
        let old = old.clone();
        let rebuilt: Compound = std::mem::take(c)
            .into_iter()
            .map(|(k, v)| if k == old { (new.to_string(), v) } else { (k, v) })
            .collect();
        *c = rebuilt;
        self.rename_marks(p, new);
        let mut at = parent;
        at.push(Seg::Key(new.to_string()));
        Some(at)
    }

    /// Puts an edited tag (or a new one that was changed since it was added) back to its base
    /// value and name. False when there is nothing to put back. What it was is kept, so the tag
    /// can offer Redo.
    fn revert(&mut self, p: &TagPath) -> bool {
        let Some(m) = self.marks.list.iter().find(|m| m.path == *p).cloned() else {
            return false;
        };
        let Some((name, base)) = m.base else { return false };
        let before = get_ref(&self.root.tag, p).cloned();
        let was_name = seg_name(p);
        if let Some(t) = get_mut(&mut self.root.tag, p) {
            *t = base;
        }
        let mut at = p.clone();
        if matches!(p.last(), Some(Seg::Key(_))) && m.kind != Kind::Gone && was_name != name {
            match self.rename_key(p, &name) {
                Some(np) => at = np,
                None => self.status = t!("common.that_name_is_already_used").into(),
            }
        }
        if m.kind == Kind::Edited {
            self.marks.list.retain(|x| !(x.kind == Kind::Edited && x.path == at));
        }
        self.undone.retain(|u| *u.path() != at);
        if let Some(tag) = before {
            self.undone.push(Undone::Value { path: at, name: was_name, tag });
        }
        true
    }

    /// Takes back what was undone for the tag at `p`.
    fn redo_tag(&mut self, p: &TagPath, before: &Snap) -> bool {
        let Some(i) = self.undone.iter().position(|u| u.path() == p) else {
            return false;
        };
        match self.undone.remove(i) {
            Undone::Delete(path) => {
                self.delete_tags(&[path]);
            }
            Undone::Value { path, name, tag } => {
                let was = get_ref(&self.root.tag, &path).cloned();
                if let Some(t) = get_mut(&mut self.root.tag, &path) {
                    *t = tag;
                }
                let mut at = path.clone();
                let old_name = seg_name(&path);
                if matches!(path.last(), Some(Seg::Key(_))) && name != old_name {
                    if let Some(np) = self.rename_key(&path, &name) {
                        at = np;
                    }
                }
                let has_mark = self.marks.list.iter().any(|m| m.path == at);
                if !has_mark && !self.under_gone(&at) {
                    if let Some(was) = was.or_else(|| get_ref(&before.root.tag, &path).cloned()) {
                        self.marks.list.push(Mark {
                            kind: Kind::Edited,
                            path: at,
                            base: Some((old_name, was)),
                        });
                    }
                }
            }
        }
        true
    }
    /// Drag-select: the pointer drawing a box over the rows, as in a file manager.
    fn drag_select(&mut self, ui: &Ui, area: Rect, top: Pos2, rows: &[RowInfo]) {
        let (pressed, down, pos, command) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.interact_pos(),
                i.modifiers.command,
            )
        });
        // Parts of the screen that handle their own dragging, such as an image being placed.
        let claimed: Vec<Rect> = ui
            .ctx()
            .data_mut(|d| d.remove_temp(egui::Id::new(array_view::NO_MARQUEE)))
            .unwrap_or_default();
        // Leave the scrollbar on the right alone.
        let inside = Rect::from_min_max(area.min, pos2(area.right() - 14.0, area.bottom()));
        if pressed {
            self.marquee = None;
            if let Some(p) = pos.filter(|p| inside.contains(*p) && ui.rect_contains_pointer(inside))
            {
                if !rows.iter().any(|r| r.field.is_some_and(|f| f.contains(p)))
                    && !claimed.iter().any(|r| r.contains(p))
                {
                    self.marquee = Some(Marquee {
                        start: p - top,
                        base: if command { self.marked.clone() } else { Vec::new() },
                        active: false,
                    });
                }
            }
        }
        self.autoscroll = 0.0;
        if !down {
            self.marquee = None;
            return;
        }
        let (Some(m), Some(cur)) = (self.marquee.as_mut(), pos) else {
            return;
        };
        let start = top + m.start;
        if !m.active && ui.ctx().dragged_id().is_none() && start.distance(cur) > 5.0 {
            m.active = true;
        }
        if !m.active {
            return;
        }
        let rect = Rect::from_two_pos(start, cur);
        let mut marked = m.base.clone();
        for r in rows.iter().filter(|r| r.rect.intersects(rect)) {
            if !marked.contains(&r.path) {
                marked.push(r.path.clone());
            }
        }
        let first = rows.iter().find(|r| r.rect.intersects(rect));
        self.selected = first.map(|r| r.path.clone()).or(self.selected.take());
        self.marked = marked;
        let edge = 24.0;
        self.autoscroll = if cur.y < area.top() + edge {
            (area.top() + edge - cur.y).min(60.0) * 0.4
        } else if cur.y > area.bottom() - edge {
            -((cur.y - (area.bottom() - edge)).min(60.0)) * 0.4
        } else {
            0.0
        };
        ui.painter().with_clip_rect(area).rect(
            rect,
            0.0,
            theme::accent_alpha(40),
            Stroke::new(1.0_f32, theme::accent()),
            egui::StrokeKind::Inside,
        );
        ui.ctx().request_repaint();
    }

    /// Ctrl+A: selects what is inside the selected compound or list, and not the compound itself.
    /// With a plain tag selected that is its siblings; with nothing selected, the whole document.
    fn select_inside(&mut self) {
        let sel = self.selected.clone().unwrap_or_default();
        let container = matches!(
            get_mut(&mut self.root.tag, &sel),
            Some(Tag::Compound(_) | Tag::List(_))
        );
        let parent = if container {
            sel
        } else {
            sel[..sel.len().saturating_sub(1)].to_vec()
        };
        let mut paths: Vec<TagPath> = self
            .row_order
            .iter()
            .filter(|q| q.len() > parent.len() && q[..parent.len()] == parent[..])
            .cloned()
            .collect();
        if paths.is_empty() {
            // Collapsed: open it and take its direct children.
            self.expanded.insert(path_key(&parent));
            let child = |seg: Seg| {
                let mut c = parent.clone();
                c.push(seg);
                c
            };
            paths = match get_mut(&mut self.root.tag, &parent) {
                Some(Tag::Compound(c)) => {
                    let mut keys: Vec<&String> = c.keys().collect();
                    keys.sort_by_cached_key(|k| (type_rank(c[*k].tag_type()), k.to_lowercase()));
                    keys.into_iter().map(|k| child(Seg::Key(k.clone()))).collect()
                }
                Some(Tag::List(l)) => (0..l.len()).map(|i| child(Seg::Index(i))).collect(),
                _ => Vec::new(),
            };
        }
        if !paths.is_empty() {
            self.selected = paths.first().cloned();
            self.marked = paths;
        }
    }

    /// A value box or the find box is being typed in, so keys belong to it. (egui's own
    /// `wants_keyboard_input` is also true after a plain click on a row, which would block the
    /// shortcuts exactly when a tag has just been selected.)
    fn typing(&self) -> bool {
        self.typing || self.find_focused
    }

    /// Ctrl+C / X / V / A and Delete on the selected tag.
    fn shortcuts(&mut self, ui: &Ui) {
        if self.rename.is_some() || self.typing() || crate::keys::are_taken(ui.ctx()) || !ui.rect_contains_pointer(ui.max_rect()) {
            return;
        }
        let (mut copy, mut cut, mut paste, mut all) = (false, false, false, false);
        ui.input(|i| {
            all |= crate::keys::in_input(i, crate::keys::Cmd::SelectAll);
            for e in &i.events {
                match e {
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    egui::Event::Paste(_) => paste = true,
                    egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                        egui::Key::C if modifiers.command => copy = true,
                        egui::Key::X if modifiers.command => cut = true,
                        egui::Key::V if modifiers.command => paste = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
        });
        if !(copy || cut || paste || all) {
            return;
        }
        let selected = self.selected.clone().filter(|p| !p.is_empty());
        let whole = self.selected.clone().unwrap_or_default();
        self.frame_start = Some(self.snap());
        if all {
            self.select_inside();
        }
        if paste {
            clip_sync();
        }
        if copy {
            self.apply(Action::Copy(whole.clone()));
        }
        if !self.read_only {
            if cut {
                if let Some(p) = selected.clone() {
                    self.apply(Action::Cut(p));
                }
            }
            if paste && !clip_get().is_empty() {
                // Into the selected compound or list, else into the one holding the selection.
                let target = match get_mut(&mut self.root.tag, &whole) {
                    Some(Tag::Compound(_) | Tag::List(_)) => whole.clone(),
                    _ => whole[..whole.len().saturating_sub(1)].to_vec(),
                };
                self.apply(Action::Paste(target));
            }
        }
    }

    fn apply(&mut self, action: Action) {
        let Some(before) = self.frame_start.clone() else {
            return;
        };
        let parent_of = |p: &TagPath| p[..p.len().saturating_sub(1)].to_vec();
        // Nothing but Restore applies to what is marked deleted.
        let blocked = match &action {
            Action::Delete(p)
            | Action::Cut(p)
            | Action::Move(p, _)
            | Action::StartRename(p, _)
            | Action::Add(p, _)
            | Action::Paste(p) => self.under_gone(p),
            _ => false,
        };
        if blocked {
            return;
        }
        let mut swapped = None;
        let mut added: Vec<Mark> = Vec::new();
        let mut name_it = None;
        match action {
            Action::Restore(p) => {
                if self.under_gone(&p) {
                    // A deleted tag comes back.
                    self.marks.list.retain(|m| !(m.kind == Kind::Gone && m.path == p));
                    self.announce(t!("nbt_view.restored", value = seg_name(&p)));
                } else if !self.revert(&p) {
                    return;
                } else {
                    self.announce(t!("nbt_view.undid_the_change_to", value = seg_name(&p)));
                }
            }
            Action::ChangedAt(p) => {
                if self.new_step {
                    self.push_undo(before.clone());
                    self.new_step = false;
                }
                self.generation += 1;
                self.note_edit(&p, &before);
                // The value edit began with a Snapshot; name it, and say so once per tag.
                let note = t!("nbt_view.edited", value = seg_name(&p));
                if let Some(s) = self.undo.last_mut() {
                    if s.note.is_empty() {
                        s.note = note.clone();
                    }
                }
                if self.announced.as_ref() != Some(&p) {
                    self.status = note;
                    self.announced = Some(p);
                }
                return;
            }
            Action::RedoAt(p) => {
                if !self.redo_tag(&p, &before) {
                    return;
                }
                self.announce(t!("nbt_view.redid_the_change_to", value = seg_name(&p)));
            }
            Action::Snapshot => {
                self.announced = None;
                self.new_step = true;
                return;
            }
            Action::DeleteDocument => {
                self.delete_requested = true;
                return;
            }
            Action::OpenHex(p) => {
                if let Some((bytes, width)) = self.array_bytes(&p) {
                    self.hex = Some(HexState {
                        path: p,
                        ed: crate::hex_editor::HexEditor::new(bytes, width),
                        seen: self.generation,
                        last_change: 0.0,
                        map: false,
                        pic: Default::default(),
                    });
                }
                return;
            }
            Action::EditMap(p) => {
                if let Some((bytes, width)) = self.array_bytes(&p) {
                    self.hex = Some(HexState {
                        path: p,
                        ed: crate::hex_editor::HexEditor::new(bytes, width),
                        seen: self.generation,
                        last_change: 0.0,
                        map: true,
                        pic: Default::default(),
                    });
                }
                return;
            }
            Action::Select(p) => {
                self.marked = vec![p.clone()];
                self.selected = Some(p);
                return;
            }
            Action::SelectMore(p) => {
                if let Some(i) = self.marked.iter().position(|m| *m == p) {
                    self.marked.remove(i);
                    self.selected = self.marked.last().cloned();
                } else {
                    // Starting from a lone selected tag keeps it in the set.
                    if self.marked.is_empty() {
                        self.marked.extend(self.selected.clone());
                    }
                    self.marked.push(p.clone());
                    self.selected = Some(p);
                }
                return;
            }
            Action::SelectRange(p) => {
                let at = |q: &TagPath| self.row_order.iter().position(|r| r == q);
                let from = self.selected.as_ref().and_then(at).or(at(&p));
                if let (Some(a), Some(b)) = (from, at(&p)) {
                    let (lo, hi) = (a.min(b), a.max(b));
                    self.marked = self.row_order[lo..=hi].to_vec();
                    // The anchor stays where it was, so the range can be stretched again.
                    if self.selected.is_none() {
                        self.selected = Some(p);
                    }
                }
                return;
            }
            Action::Toggle(k) => {
                if !self.expanded.remove(&k) {
                    self.expanded.insert(k);
                }
                return;
            }
            Action::StartRename(p, n) => {
                self.rename = Some((p, n));
                return;
            }
            Action::Copy(p) => {
                let paths = self.targets(&p);
                self.copy_tags(&paths);
                return;
            }
            Action::Cut(p) => {
                let paths = self.targets(&p);
                if !self.copy_tags(&paths) || !self.delete_tags(&paths) {
                    return;
                }
                self.announce(if paths.len() == 1 {
                    t!("common.cut").into()
                } else {
                    t!("nbt_view.cut_tags", paths = paths.len())
                });
            }
            Action::Delete(p) => {
                let paths = self.targets(&p);
                if !self.delete_tags(&paths) {
                    return;
                }
                self.announce(match paths.as_slice() {
                    [one] => t!("nbt_view.deleted", value = seg_name(one)),
                    many => t!("nbt_view.deleted_tags", many = many.len()),
                });
            }
            Action::Move(p, delta) => match (get_mut(&mut self.root.tag, &parent_of(&p)), p.last())
            {
                (Some(Tag::Compound(c)), Some(Seg::Key(k))) => {
                    let Some(i) = c.get_index_of(k) else { return };
                    let j = i as isize + delta;
                    if j < 0 || j as usize >= c.len() {
                        return;
                    }
                    c.swap_indices(i, j as usize);
                    self.edit_note = t!("nbt_view.moved", value = seg_name(&p));
                }
                (Some(Tag::List(l)), Some(Seg::Index(i))) => {
                    let j = *i as isize + delta;
                    if j < 0 || j as usize >= l.len() {
                        return;
                    }
                    l.swap(*i, j as usize);
                    swapped = Some((parent_of(&p), *i, j as usize));
                    let mut np = parent_of(&p);
                    np.push(Seg::Index(j as usize));
                    self.selected = Some(np);
                }
                _ => return,
            },
            Action::OpenInventory(p) => {
                // A chest next to another that it makes a large chest with shows both.
                let (first, partner) = match self.chest_pair(&p) {
                    Some((a, b)) => (a, Some(b)),
                    None => (p, None),
                };
                self.inventory_partner = partner;
                self.inventory = Some((first, crate::inventory::State::default()));
                return;
            }
            Action::OpenMap(name) => {
                self.open_map_request = Some(name);
                return;
            }
            Action::OpenText(path) => {
                if let Some(c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound) {
                    let state = if crate::rich_text::is_sign(c) {
                        crate::text_edit::State::sign(c)
                    } else if crate::rich_text::is_book(c) {
                        Some(crate::text_edit::State::book(c))
                    } else {
                        None
                    };
                    self.text_edit = state.map(|s| (path, s));
                }
                return;
            }
            Action::Locate(at) => {
                // A player's file says which dimension they are in; a chunk's is that of its tab (see editor).
                let dim = match (self.root.tag.get("Dimension"), self.root.tag.get("DimensionId")) {
                    (Some(Tag::String(s)), _) => Some(if s.contains(':') { s.clone() } else { format!("minecraft:{s}") }),
                    (Some(t), _) => t.as_i64().map(|n| if n == -1 { "minecraft:the_nether" } else if n == 1 { "minecraft:the_end" } else { "minecraft:overworld" }.to_string()),
                    (None, Some(t)) => t.as_i64().map(|n| if n == 1 { "minecraft:the_nether" } else if n == 2 { "minecraft:the_end" } else { "minecraft:overworld" }.to_string()),
                    _ => None,
                };
                self.locate_request = Some((dim, at));
                return;
            }
            Action::EditMob(path, edit) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                let version = version_of(&self.root.tag);
                edit.apply(&mut c, version);
                if get_ref(&self.root.tag, &path) == Some(&Tag::Compound(c.clone())) {
                    return;
                }
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], edit.note()));
            }
            Action::ChangeEntity(path, change) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                let version = version_of(&self.root.tag);
                crate::edit::tools::apply_change(&mut c, &change, version);
                if get_ref(&self.root.tag, &path) == Some(&Tag::Compound(c.clone())) {
                    return;
                }
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], change.note()));
            }
            Action::EditItem(path, edit) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                let version = version_of(&self.root.tag);
                edit.apply(&mut c, version);
                if get_ref(&self.root.tag, &path) == Some(&Tag::Compound(c.clone())) {
                    return;
                }
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], edit.note()));
            }
            Action::OpenGrf => {
                self.open_grf_editor(None);
                return;
            }
            Action::OpenRules => {
                self.open_rules_editor();
                return;
            }
            Action::OpenTrades(path) => {
                self.trades = Some(path);
                return;
            }
            Action::SetUnbreakable(path, on) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                crate::naming::set_unbreakable(&mut c, on, version_of(&self.root.tag));
                let note = if on { t!("common.made_it_unbreakable") } else { t!("common.made_it_breakable") };
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], note.into()));
            }
            Action::SetName(path, name) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                let version = version_of(&self.root.tag);
                let name = Some(name.trim()).filter(|n| !n.is_empty());
                // An item stack keeps its name its own way; a mob or a chest in `CustomName`.
                if item_stack(&c).is_some() {
                    crate::naming::set_item_name(&mut c, name, version);
                } else {
                    crate::naming::set_mob_name(&mut c, name, version);
                }
                if get_ref(&self.root.tag, &path) == Some(&Tag::Compound(c.clone())) {
                    return;
                }
                let note = match name {
                    Some(n) => t!("common.named_it", n = n),
                    None => t!("common.took_its_name_away").to_string(),
                };
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], note));
            }
            Action::SetEnchant(path, edit) => {
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                let note = edit.note(&crate::enchant::read(&c));
                crate::enchant::apply(&mut c, &edit, version_of(&self.root.tag));
                if get_ref(&self.root.tag, &path) == Some(&Tag::Compound(c.clone())) {
                    return;
                }
                return self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], note));
            }
            Action::SetValues(changes, note) => {
                let differs = changes.iter().any(|(p, t)| !self.under_gone(p) && get_ref(&self.root.tag, p).is_some_and(|c| c != t));
                if !differs {
                    return;
                }
                self.announced = None;
                self.edit_note = note.clone();
                self.push_undo(before.clone());
                for (p, t) in &changes {
                    if self.under_gone(p) {
                        continue;
                    }
                    if let Some(x) = get_mut(&mut self.root.tag, p) {
                        *x = t.clone();
                    }
                    // (A tag marked deleted that this sets anew is not deleted any more.)
                    let (was, now) = (&before.root.tag, &self.root.tag);
                    self.marks.list.retain(|m| !(m.kind == Kind::Gone && m.path.len() > p.len() && m.path.starts_with(p.as_slice()) && get_ref(now, &m.path) != get_ref(was, &m.path)));
                    self.note_edit(p, &before);
                }
                self.status = note;
                return;
            }
            Action::AddStack(p, stack) => {
                let base = Tag::Compound(stack.clone());
                match get_mut(&mut self.root.tag, &p) {
                    Some(Tag::List(l)) => {
                        if l.push(Tag::Compound(stack)).is_err() {
                            self.status = t!("nbt_view.that_does_not_fit_this_list").into();
                            return;
                        }
                        let mut child = p.clone();
                        child.push(Seg::Index(l.len() - 1));
                        added.push(Mark {
                            kind: Kind::Fresh,
                            path: child,
                            base: Some(((l.len() - 1).to_string(), base)),
                        });
                    }
                    _ => return,
                }
                self.announce(t!("nbt_view.added_an_item").into());
            }
            Action::SetItem(p, id) => {
                let Some(key) = get_ref(&self.root.tag, &p).and_then(item_id_key) else { return };
                let mut at = p.clone();
                at.push(Seg::Key(key.to_string()));
                if self.under_gone(&at) {
                    return;
                }
                let Some(stack) = get_ref(&self.root.tag, &p).and_then(Tag::as_compound).cloned() else { return };
                // (The same item again changes nothing: a tool keeps its wear.)
                if item_stack(&stack).is_some_and(|(now, _)| now == id) {
                    return;
                }
                // It becomes what its world calls that item: a name, or a number, with the damage that says which kind it is.
                let mut new = stack.clone();
                if !crate::item_edit::set_item_id(&mut new, &id, self.stack_version()) {
                    self.status = t!("nbt_view.that_item_has_no_number_in_this_kind_of").into();
                    return;
                }
                // An edit of one value, as typing into it is: one undo step, and the tag is marked.
                self.announced = None;
                self.edit_note = t!("nbt_view.changed_the_item_to", id = id);
                self.push_undo(before.clone());
                if let Some(t) = get_mut(&mut self.root.tag, &p) {
                    *t = Tag::Compound(new);
                }
                if stack.contains_key("Damage") {
                    let mut damage = p.clone();
                    damage.push(Seg::Key("Damage".into()));
                    self.note_edit(&damage, &before);
                }
                self.note_edit(&at, &before);
                self.status = t!("nbt_view.changed_the_item_to", id = id);
                return;
            }
            Action::Add(p, t) => {
                let Some(new) = default_tag(t) else { return };
                let as_added = new.clone();
                // Every item deleted: the list forgets its type, so the new tag can be any.
                let emptied = self.list_all_gone(&p);
                if emptied {
                    if let Some(Tag::List(l)) = get_ref(&self.root.tag, &p) {
                        if l.element_type() != t {
                            self.marks.list.retain(|m| m.path.len() <= p.len() || !m.path.starts_with(p.as_slice()));
                            if let Some(Tag::List(l)) = get_mut(&mut self.root.tag, &p) {
                                *l = List::new(TagType::End);
                            }
                        }
                    }
                }
                match get_mut(&mut self.root.tag, &p) {
                    Some(Tag::Compound(c)) => {
                        let base = t!("nbt_view.new", value = type_name(t));
                        let mut key = base.clone();
                        let mut n = 1;
                        while c.contains_key(&key) {
                            n += 1;
                            key = format!("{base} {n}");
                        }
                        c.insert(key.clone(), new);
                        let mut child = p.clone();
                        child.push(Seg::Key(key.clone()));
                        added.push(Mark {
                            kind: Kind::Fresh,
                            path: child.clone(),
                            base: Some((key.clone(), as_added)),
                        });
                        // The new tag is named straight away.
                        name_it = Some((child, key));
                    }
                    Some(Tag::List(l)) => {
                        if l.push(new).is_err() {
                            self.status = t!("nbt_view.that_type_does_not_fit_this_list").into();
                            return;
                        }
                        let mut child = p.clone();
                        child.push(Seg::Index(l.len() - 1));
                        added.push(Mark {
                            kind: Kind::Fresh,
                            path: child,
                            base: Some((l.len().saturating_sub(1).to_string(), as_added)),
                        });
                    }
                    _ => return,
                }
                self.expanded.insert(path_key(&p));
                self.announce(t!("nbt_view.added_a_tag", value = type_name(t).to_lowercase()));
            }
            Action::Paste(p) => {
                let items = clip_get();
                if items.is_empty() {
                    return;
                }
                let total = items.len();
                let mut skipped = 0;
                match get_mut(&mut self.root.tag, &p) {
                    Some(Tag::Compound(c)) => {
                        for (name, tag) in items {
                            let mut key = name.clone();
                            let mut n = 1;
                            while c.contains_key(&key) {
                                n += 1;
                                key = format!("{name} {n}");
                            }
                            let base = tag.clone();
                            c.insert(key.clone(), tag);
                            let mut child = p.clone();
                            child.push(Seg::Key(key.clone()));
                            added.push(Mark {
                                kind: Kind::Fresh,
                                path: child,
                                base: Some((key, base)),
                            });
                        }
                    }
                    Some(Tag::List(l)) => {
                        for (_, tag) in items {
                            let base = tag.clone();
                            let failed = l.push(tag).is_err();
                            skipped += failed as usize;
                            if !failed {
                                let mut child = p.clone();
                                child.push(Seg::Index(l.len() - 1));
                                added.push(Mark {
                                    kind: Kind::Fresh,
                                    path: child,
                                    base: Some(((l.len() - 1).to_string(), base)),
                                });
                            }
                        }
                        if skipped == total {
                            self.status = t!("nbt_view.the_copied_tags_do_not_fit_this_list").into();
                            return;
                        }
                    }
                    _ => return,
                }
                if skipped > 0 {
                    self.status = t!("nbt_view.tags_did_not_fit_this_list", skipped = skipped);
                } else {
                    let n = added.len();
                    self.announce(if n == 1 { t!("nbt_view.pasted_a_tag").into() } else { t!("nbt_view.pasted_tags", n = n) });
                }
            }
        }
        if let Some((parent, a, b)) = swapped {
            self.swap_marks(&parent, a, b);
        }
        self.marks.list.extend(added);
        if let Some(rename) = name_it {
            self.rename = Some(rename);
        }
        // Paths shift after an edit, so a multi-selection does not outlive it.
        self.marked = self.selected.iter().cloned().collect();
        self.push_undo(before);
    }

    fn finish_rename(&mut self, path: TagPath, new_name: String) {
        let before = self.snap();
        let parent = get_mut(&mut self.root.tag, &path[..path.len() - 1]);
        if let (Some(Tag::Compound(c)), Some(Seg::Key(old))) = (parent, path.last()) {
            if new_name.is_empty() || (c.contains_key(&new_name) && &new_name != old) {
                self.status = t!("nbt_view.that_name_is_empty_or_already_used").into();
                return;
            }
            let rebuilt: Compound = std::mem::take(c)
                .into_iter()
                .map(|(k, v)| {
                    if &k == old {
                        (new_name.clone(), v)
                    } else {
                        (k, v)
                    }
                })
                .collect();
            *c = rebuilt;
            let had = self.marks.list.iter().any(|m| m.path == path);
            let was = get_ref(&before.root.tag, &path).cloned();
            self.rename_marks(&path, &new_name);
            let mut now = path[..path.len() - 1].to_vec();
            now.push(Seg::Key(new_name.clone()));
            if had {
                self.drop_if_reverted(&now);
            } else if let (Some(was), false) = (was, self.under_gone(&now)) {
                if let Some(Seg::Key(old)) = path.last() {
                    self.marks.list.push(Mark {
                        kind: Kind::Edited,
                        path: now,
                        base: Some((old.clone(), was)),
                    });
                }
            }
            self.announce(t!("nbt_view.renamed_to", old = old, new_name = new_name));
            self.push_undo(before);
        }
    }

    /// Which dimension a map shows (0 Overworld, 1 Nether, 2 The End), if it says.
    fn map_dimension(&self, p: &TagPath) -> Option<usize> {
        match get_ref(&self.root.tag, &key_beside(p, "dimension"))? {
            Tag::String(s) => Some(match s.as_str() {
                "minecraft:the_nether" => 1,
                "minecraft:the_end" => 2,
                _ => 0,
            }),
            Tag::Byte(v) => Some(dim_index(*v as i32)),
            Tag::Int(v) => Some(dim_index(*v)),
            _ => None,
        }
    }

    fn set_map_dimension(&mut self, p: &TagPath, i: usize) {
        let at = key_beside(p, "dimension");
        self.frame_start = Some(self.snap());
        self.apply(Action::Snapshot);
        let names = ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"];
        let ids = [0, -1, 1];
        match get_mut(&mut self.root.tag, &at) {
            Some(Tag::String(s)) => *s = names[i].to_string(),
            Some(Tag::Byte(v)) => *v = ids[i] as i8,
            Some(Tag::Int(v)) => *v = ids[i],
            _ => {}
        }
        self.apply(Action::ChangedAt(at));
    }

    /// Changes the document's root (a player's file) as its menu would: one step to undo.
    pub fn edit_root(&mut self, e: crate::mob_edit::MobEdit) {
        self.frame_start = Some(self.snap());
        self.apply(Action::EditMob(Vec::new(), e));
    }

    /// Opens the inventory of the block entity of the block at a world position (a chest, a barrel...)
    /// in this chunk, as "Edit Inventory" does in the tree; false when there is none that holds items.
    pub fn open_block_inventory(&mut self, at: [i32; 3]) -> bool {
        let Some(mut path) = self.block_entity_at(at) else { return false };
        path.push(Seg::Key("Items".into()));
        if !matches!(get_ref(&self.root.tag, &path), Some(Tag::List(_))) {
            return false;
        }
        self.apply_open(Action::OpenInventory(path));
        true
    }

    /// Where the block entity of the block at a world position is in this chunk's tags, in any edition (one marked
    /// deleted is not it: the World Explorer's changed one follows it).
    fn block_entity_at(&self, at: [i32; 3]) -> Option<TagPath> {
        let lists: [TagPath; 4] = [
            vec![Seg::Key("block_entities".into())],
            vec![Seg::Key("BlockEntities".into())],
            vec![Seg::Key("Level".into()), Seg::Key("TileEntities".into())],
            vec![Seg::Key("TileEntities".into())],
        ];
        for list in lists {
            let Some(Tag::List(l)) = get_ref(&self.root.tag, &list) else { continue };
            for (i, c) in l.iter().enumerate().filter_map(|(i, t)| Some((i, t.as_compound()?))) {
                let n = |k: &str| c.get(k).and_then(Tag::as_i64);
                if [n("x"), n("y"), n("z")] != at.map(|v| Some(i64::from(v))) {
                    continue;
                }
                let mut path = list.clone();
                path.push(Seg::Index(i));
                if !self.under_gone(&path) {
                    return Some(path);
                }
            }
        }
        None
    }

    /// Every entity of this chunk, each rider after its mount, by where it is in the tags: the chunk's own list
    /// (`Entities`: Java since 1.17, and Bedrock) or the one in its `Level` (Java before, and the console games).
    fn entities(&self) -> Vec<TagPath> {
        fn gather(c: &Compound, path: TagPath, out: &mut Vec<TagPath>) {
            out.push(path.clone());
            for (i, r) in c.get("Passengers").and_then(Tag::as_list).into_iter().flat_map(|l| l.iter()).enumerate() {
                if let Some(r) = r.as_compound() {
                    let mut p = path.clone();
                    p.extend([Seg::Key("Passengers".into()), Seg::Index(i)]);
                    gather(r, p, out);
                }
            }
            // (Before 1.9 a rider holds its mount, not the other way round.)
            if let Some(m) = c.get("Riding").and_then(Tag::as_compound) {
                let mut p = path.clone();
                p.push(Seg::Key("Riding".into()));
                gather(m, p, out);
            }
        }
        let mut out = Vec::new();
        for list in [vec![Seg::Key("Entities".into())], vec![Seg::Key("Level".into()), Seg::Key("Entities".into())]] {
            let Some(Tag::List(l)) = get_ref(&self.root.tag, &list) else { continue };
            for (i, c) in l.iter().enumerate().filter_map(|(i, t)| Some((i, t.as_compound()?))) {
                let mut p = list.clone();
                p.push(Seg::Index(i));
                gather(c, p, &mut out);
            }
        }
        out
    }

    /// Finds an entity in this chunk's tags. `who` is the entity as the World Explorer has it (in Java's form, whatever
    /// the edition), known again by its UUID; without one (or with none that is here) it is the one standing at `at`, and
    /// for a rider the one in `seats` (seat by seat) of the mount standing there.
    fn find_entity(&self, who: Option<&Compound>, at: [f64; 3], seats: &[usize]) -> Option<TagPath> {
        let at_path = |p: &[Seg]| get_ref(&self.root.tag, p).and_then(Tag::as_compound);
        // (One the World Explorer changed is there twice: as it was, marked deleted, and as it is now.)
        let all: Vec<TagPath> = self.entities().into_iter().filter(|p| !self.under_gone(p)).collect();
        // How far from `at` it, or the mount at the bottom of its stack, stands: its entry in the list.
        let entry = |p: &TagPath| p.iter().position(|s| matches!(s, Seg::Index(_))).map_or(0, |i| i + 1);
        let off = |p: &TagPath| at_path(&p[..entry(p)]).and_then(crate::edit::tools::entity_pos).map_or(f64::MAX, |q| (0..3).map(|k| (q[k] - at[k]).abs()).fold(0.0, f64::max));
        if let Some(id) = who.and_then(identity) {
            let same = all.iter().filter(|p| at_path(p).and_then(identity) == Some(id));
            if let Some(p) = same.min_by(|a, b| off(a).total_cmp(&off(b))) {
                return Some(p.clone());
            }
        }
        // (The 3D view counts in floats: far out, a place is a little off.)
        let near = 0.01 + at.iter().fold(0.0f64, |m, v| m.max(v.abs())) * 2.5e-7;
        // (Several can stand in one place, and not all of them carry a rider: those without that seat are passed over.)
        let there: Vec<TagPath> = all
            .iter()
            .filter(|p| entry(p) == p.len() && off(p) < near)
            .map(|p| p.iter().cloned().chain(seats.iter().flat_map(|seat| [Seg::Key("Passengers".into()), Seg::Index(*seat)])).collect())
            .filter(|p: &TagPath| at_path(p).is_some())
            .collect();
        let kind = who.and_then(mctk_convert::view::java_entity_id);
        let of_kind = there.iter().find(|p| kind.is_some() && at_path(p).and_then(mctk_convert::view::java_entity_id) == kind);
        of_kind.or(there.first()).cloned()
    }

    /// Shows an entity picked in the World Explorer (see [`Self::find_entity`]) in the tree: selected, unfolded and in
    /// view. False when it is not in this chunk.
    pub fn reveal_entity(&mut self, who: Option<&Compound>, at: [f64; 3], seats: &[usize]) -> bool {
        self.take_in_text();
        let Some(path) = self.find_entity(who, at, seats) else { return false };
        self.reveal(path);
        true
    }

    /// The same for the block entity of the block at a world position (a Bedrock item frame is one).
    pub fn reveal_block_entity(&mut self, at: [i32; 3]) -> bool {
        self.take_in_text();
        let Some(path) = self.block_entity_at(at) else { return false };
        self.reveal(path);
        true
    }

    /// Brings a tag into view: what it is folded in opened, and it too, and it alone selected. A screen open over the
    /// tags (an inventory, the hex editor...) closes.
    fn reveal(&mut self, path: TagPath) {
        self.hex = None;
        self.inventory = None;
        self.inventory_partner = None;
        self.trades = None;
        self.text_edit = None;
        self.grf = None;
        self.rules = None;
        for depth in 0..=path.len() {
            self.expanded.insert(path_key(&path[..depth].to_vec()));
        }
        self.marked = vec![path.clone()];
        self.selected = Some(path.clone());
        self.scroll_to = Some(path);
    }

    /// The entity that is selected, or that what is selected belongs to (the innermost: a rider, not its mount).
    fn selected_entity(&self) -> Option<TagPath> {
        let p = self.selected.as_ref()?;
        (1..=p.len())
            .rev()
            .map(|n| p[..n].to_vec())
            .find(|q| get_ref(&self.root.tag, q).and_then(Tag::as_compound).is_some_and(|c| crate::naming::is_mob(&as_entity(c, q))))
            .filter(|q| !self.under_gone(q))
    }

    /// The bar above the tags of a chunk with mobs in it: the entity selected by its picture, name and place, the button
    /// that opens all its options (the same as in its right-click menu), and the way back to it in the World Explorer.
    /// It is there while none is selected too, saying what it is for, so the tags do not jump when one is.
    fn entity_bar(&mut self, ui: &mut Ui) {
        let some = |p: &[&str]| p.iter().try_fold(&self.root.tag, |t, k| t.get(k)).and_then(Tag::as_list).is_some_and(|l| !l.is_empty());
        if self.read_only || !(some(&["Entities"]) || some(&["Level", "Entities"])) {
            return;
        }
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        ui.painter().rect_filled(bar, 0.0, theme::bg());
        ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0_f32, theme::border()));
        let y = bar.center().y;
        let font = theme::regular(13.0);
        let version = version_of(&self.root.tag);
        let found = self.selected_entity().and_then(|p| {
            let c = get_ref(&self.root.tag, &p)?.as_compound()?;
            // (A rider saved without a place of its own is where its mount is.)
            let place = (1..=p.len()).rev().find_map(|n| crate::edit::tools::entity_pos(get_ref(&self.root.tag, &p[..n])?.as_compound()?));
            Some((mob_menu(&as_entity(c, &p), false, version)?, place, p))
        });
        let Some((menu, pos, path)) = found else {
            let hint = widgets::elide(ui, t!("nbt_view.select_a_mob_for_its_options"), &font, bar.width() - 24.0);
            ui.painter().text(pos2(bar.left() + 12.0, y), Align2::LEFT_CENTER, hint, font, theme::text_dim());
            return;
        };
        // The two buttons are measured first: they always fit, and the words before them give way (the place
        // first, then the name is cut short; in a narrow window the second button is only its icon).
        let width = |ui: &Ui, s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), theme::text()).size().x;
        let (options, locate) = (t!("nbt_view.options"), t!("nbt_view.locate_in_explorer"));
        let options_w = width(ui, options) + 58.0;
        let roomy = bar.width() >= options_w + width(ui, locate) + 40.0 + 190.0;
        let locate_w = if pos.is_none() { 0.0 } else if roomy { width(ui, locate) + 40.0 } else { 30.0 };
        let left = bar.left() + 12.0;
        let room = bar.right() - 10.0 - options_w - 6.0 - locate_w - 10.0 - (left + 28.0);
        let picture = Rect::from_center_size(pos2(left + 10.0, y), Vec2::splat(20.0));
        if !icons::item_icon(ui.painter(), picture, &menu.icon, Color32::WHITE) {
            icons::paint(ui.painter(), picture.shrink(2.0), Icon::File, theme::text_muted());
        }
        let kind = item_name(&menu.id);
        let title = match menu.name.as_deref().filter(|n| !n.is_empty()) {
            Some(n) => format!("{n} ({kind})"),
            None => kind,
        };
        let title = widgets::elide(ui, &title, &font, room.max(40.0));
        let mut x = left + 28.0;
        ui.painter().text(pos2(x, y), Align2::LEFT_CENTER, &title, font.clone(), theme::strong());
        x += width(ui, &title) + 10.0;
        if let Some(p) = pos {
            let place = t!("explorer_ui.at", value = format!("{:.1}", p[0]), value2 = format!("{:.1}", p[1]), value3 = format!("{:.1}", p[2]));
            let w = width(ui, &place);
            if x + w <= left + 28.0 + room {
                ui.painter().text(pos2(x, y), Align2::LEFT_CENTER, place, font.clone(), theme::text_muted());
                x += w + 10.0;
            }
        }
        // Options: in the page's color, the thing to press here.
        let r = Rect::from_min_size(pos2(x, y - 13.0), vec2(options_w, 26.0));
        let resp = ui.interact(r, Id::new("nbt-entity-options"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(r, theme::radius(4), if resp.hovered() { theme::accent_hover() } else { theme::accent() });
        icons::paint(ui.painter(), Rect::from_center_size(pos2(r.left() + 17.0, y), Vec2::splat(15.0)), Icon::Gear, Color32::WHITE);
        ui.painter().text(pos2(r.left() + 31.0, y), Align2::LEFT_CENTER, options, font.clone(), Color32::WHITE);
        icons::paint(ui.painter(), Rect::from_center_size(pos2(r.right() - 14.0, y), Vec2::splat(9.0)), Icon::ChevronDown, Color32::WHITE);
        let mut chosen = Vec::new();
        ctx_menu::dropdown(ui, &resp, |ui, _| {
            ctx_menu::widen(ui, MOB_MENU_WIDTH);
            chosen = mob_menu_body(ui, &menu, &path);
        });
        if let Some(p) = pos {
            let r = Rect::from_min_size(pos2(r.right() + 6.0, y - 13.0), vec2(locate_w, 26.0));
            let resp = ui.interact(r, Id::new("nbt-entity-locate"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(r, theme::radius(4), if resp.hovered() { theme::button_hover() } else { theme::button() });
            icons::paint(ui.painter(), Rect::from_center_size(pos2(r.left() + 15.0, y), Vec2::splat(15.0)), Icon::ChunkGrid, theme::text());
            if roomy {
                ui.painter().text(pos2(r.left() + 29.0, y), Align2::LEFT_CENTER, locate, font, theme::text());
            }
            if (if roomy { resp } else { resp.on_hover_text(locate) }).clicked() {
                chosen.push(Action::Locate(p));
            }
        }
        for a in chosen {
            self.apply_open(a);
        }
    }

    /// For a player's file or record: its inventory opened as the inventory screen. False when it has none.
    pub fn open_player_inventory(&mut self) -> bool {
        if !matches!(self.root.tag.get("Inventory"), Some(Tag::List(_))) {
            return false;
        }
        // (`apply_open`: a tab opened just now has not been drawn yet.)
        self.apply_open(Action::OpenInventory(vec![Seg::Key("Inventory".into())]));
        true
    }

    /// Opens the game rules editor over the tags; false when they are not a `.grf` file's.
    /// Opens the inventory screen on this document's `Inventory` as a part of another screen:
    /// items named by number, and no bar of its own.
    pub(crate) fn open_items_only(&mut self) {
        self.numbered_items = true;
        let state = crate::inventory::State::bare();
        self.inventory = Some((vec![Seg::Key("Inventory".into())], state));
    }

    /// Opens the world settings and game rules screen over the tags; false when they are not a world's.
    pub fn open_rules_editor(&mut self) -> bool {
        if crate::rules_view::detect(&self.root.tag).is_none() {
            return false;
        }
        self.hex = None;
        self.rules = Some(crate::rules_view::State::default());
        true
    }

    /// Back to the tags, if the world settings screen is over them.
    pub fn close_rules_editor(&mut self) {
        self.rules = None;
    }

    #[cfg(test)]
    pub(crate) fn shows_rules(&self) -> bool {
        self.rules.is_some()
    }

    /// Draws the world settings screen and keeps what it changes as undo steps: a drag, or the
    /// typing in one box, is one step.
    fn rules_screen(&mut self, ui: &mut Ui) {
        let Some(mut state) = self.rules.take() else { return };
        let mut tag = self.root.tag.clone();
        let title = self.root.tag.get("LevelName").or_else(|| self.root.tag.get("Data").and_then(|d| d.get("LevelName"))).and_then(Tag::as_str).unwrap_or("").to_string();
        let open = crate::rules_view::show(ui, &mut tag, &mut state, &title) && crate::rules_view::detect(&tag).is_some();
        let group = if ui.input(|i| i.pointer.any_down()) { Some(Id::new("rules-drag")) } else { ui.memory(|m| m.focused()) };
        self.typing = ui.ctx().wants_keyboard_input();
        if tag != self.root.tag && !self.read_only {
            if group.is_some() && group == state.group && self.dirty {
                self.root.tag = tag;
                self.generation += 1;
            } else {
                let before = self.snap();
                self.root.tag = tag;
                self.push_undo(before);
            }
            state.group = group;
        } else if group.is_none() {
            state.group = None;
        }
        if open {
            self.rules = Some(state);
        }
    }

    pub fn open_grf_editor(&mut self, file: Option<std::path::PathBuf>) -> bool {
        if !crate::grf_view::is_grf(&self.root.tag) {
            return false;
        }
        self.hex = None;
        self.grf = Some(crate::grf_view::State::new(file));
        true
    }

    /// Draws the game rules editor and keeps what it changes as undo steps: a drag, or the
    /// typing in one box, is one step.
    fn grf_screen(&mut self, ui: &mut Ui) {
        let Some(mut state) = self.grf.take() else { return };
        let mut tag = self.root.tag.clone();
        let title = self.root.tag.get("Compression").and_then(Tag::as_str).unwrap_or("").to_string();
        let open = crate::grf_view::show(ui, &mut tag, &mut state, &title) && crate::grf_view::is_grf(&tag);
        let group = if ui.input(|i| i.pointer.any_down()) { Some(Id::new("grf-drag")) } else { ui.memory(|m| m.focused()) };
        self.typing = ui.ctx().wants_keyboard_input();
        if tag != self.root.tag && !self.read_only {
            if group.is_some() && group == state.group && self.dirty {
                self.root.tag = tag;
                self.generation += 1;
            } else {
                let before = self.snap();
                self.root.tag = tag;
                self.push_undo(before);
            }
            state.group = group;
        } else if group.is_none() {
            state.group = None;
        }
        if open {
            self.grf = Some(state);
        }
    }

    /// Opens the map editor, if there are a map's colors in this file. Says whether there are.
    pub fn open_map_editor(&mut self) -> bool {
        fn find(t: &Tag, at: &mut TagPath) -> bool {
            let Tag::Compound(c) = t else { return false };
            for (k, v) in c {
                at.push(Seg::Key(k.clone()));
                if k == "colors" && is_map(v) {
                    return true;
                }
                if find(v, at) {
                    return true;
                }
                at.pop();
            }
            false
        }
        let mut at = TagPath::new();
        if !find(&self.root.tag, &mut at) {
            return false;
        }
        self.apply_open(Action::EditMap(at));
        true
    }

    fn apply_open(&mut self, a: Action) {
        self.frame_start = Some(self.snap());
        self.apply(a);
    }

    /// The bytes of an array tag, big-endian as they are stored, and the size of one value.
    fn array_bytes(&self, p: &TagPath) -> Option<(Vec<u8>, usize)> {
        match get_ref(&self.root.tag, p)? {
            Tag::ByteArray(a) => Some((a.iter().map(|b| *b as u8).collect(), 1)),
            Tag::IntArray(a) => Some((a.iter().flat_map(|v| v.to_be_bytes()).collect(), 4)),
            Tag::LongArray(a) => Some((a.iter().flat_map(|v| v.to_be_bytes()).collect(), 8)),
            _ => None,
        }
    }

    /// The map whose colors an array has, in the area under its bar.
    fn map_ui(&mut self, ui: &mut Ui, area: Rect, p: &TagPath, panel: &array_view::Panel, pic: &mut array_view::State) {
        // (What clearing the map or a new picture on it is undone to.)
        self.frame_start = Some(self.snap());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let mut out = array_view::Outcome::default();
        egui::ScrollArea::vertical().auto_shrink(false).id_salt("array-picture").show(&mut child, |ui| {
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    if let Some(Tag::ByteArray(a)) = get_mut(&mut self.root.tag, p).filter(|t| is_map(t)) {
                        out = array_view::show(ui, panel, pic, a);
                    }
                });
            });
        });
        if out.snapshot {
            self.apply(Action::Snapshot);
        }
        if out.changed {
            self.apply(Action::ChangedAt(p.clone()));
        }
        if let Some(note) = out.note {
            self.status = note;
        }
    }

    /// Writes edited bytes back into the array tag.
    fn set_array_bytes(&mut self, p: &TagPath, bytes: &[u8]) {
        match get_mut(&mut self.root.tag, p) {
            Some(Tag::ByteArray(a)) => *a = bytes.iter().map(|b| *b as i8).collect(),
            Some(Tag::IntArray(a)) => {
                *a = bytes.chunks_exact(4).map(|c| i32::from_be_bytes([c[0], c[1], c[2], c[3]])).collect()
            }
            Some(Tag::LongArray(a)) => {
                *a = bytes
                    .chunks_exact(8)
                    .map(|c| i64::from_be_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
                    .collect()
            }
            _ => {}
        }
    }

    /// The stacks of an inventory list as the screen shows them (deleted ones are not there).
    fn inventory_slots(&self, list: &TagPath) -> Vec<crate::inventory::SlotInfo> {
        let mut out: Vec<crate::inventory::SlotInfo> = Vec::new();
        let packed = self.packed(list);
        for (which, lp) in self.inventory_lists(list) {
          let Some(Tag::List(l)) = get_ref(&self.root.tag, &lp) else { continue };
          for (i, t) in l.iter().enumerate() {
            // Which list it is in goes in the high bits of the index (see `stack_at`).
            let index = (usize::from(which) << 16) | i;
            let mut at = lp.clone();
            at.push(Seg::Index(i));
            let Some(c) = t.as_compound() else { continue };
            if self.under_gone(&at) {
                continue;
            }
            let Some((id, count)) = item_stack(c) else { continue };
            // Bedrock keeps a stack with no name and no count in every empty slot.
            if is_bedrock_item(c) && (id.is_empty() || count == Some(0)) {
                continue;
            }
            let Some(slot) = Self::slot_of_elem(which, i, c).or_else(|| packed.then_some(i as i8)) else { continue };
            if out.iter().any(|s| s.slot == slot) {
                continue;
            }
            let count_tag = c.get("count").or_else(|| c.get("Count"));
            let number = match c.get("id") {
                Some(Tag::Short(n)) => Some(i64::from(*n)),
                Some(Tag::Int(n)) => Some(i64::from(*n)),
                _ => None,
            };
            let durability = crate::inventory::durability(&id);
            out.push(crate::inventory::SlotInfo {
                slot,
                index,
                damage: durability.and(damage_of(c).map(|(d, _)| d)),
                durability,
                enchants: crate::enchant::read(c),
                unbreakable: crate::naming::is_unbreakable(c),
                stack: c.clone(),
                id,
                number,
                count: count.unwrap_or(1),
                max_count: if matches!(count_tag, Some(Tag::Byte(_))) { 127 } else { 1000 },
            });
          }
        }
        out
    }

    /// A Bedrock player keeps its armor and offhand in lists beside `Inventory`.
    fn side_path(list: &TagPath, which: u8, partner: Option<&TagPath>) -> TagPath {
        if which == 0 {
            return list.clone();
        }
        if which == 3 {
            return partner.cloned().unwrap_or_else(|| list.clone());
        }
        let mut p = list.clone();
        p.pop();
        p.push(Seg::Key(if which == 1 { "Armor" } else { "Offhand" }.to_string()));
        p
    }

    /// The lists the inventory screen shows: this one, and for Bedrock's `Inventory` the armor
    /// (1) and offhand (2) lists too.
    fn inventory_lists(&self, list: &TagPath) -> Vec<(u8, TagPath)> {
        let mut out = vec![(0u8, list.clone())];
        if matches!(list.last(), Some(Seg::Key(k)) if k == "Inventory") {
            for which in [1u8, 2] {
                let p = Self::side_path(list, which, None);
                if matches!(get_ref(&self.root.tag, &p), Some(Tag::List(_))) {
                    out.push((which, p));
                }
            }
        }
        if let Some(p) = &self.inventory_partner {
            out.push((3, p.clone()));
        }
        out
    }

    /// The slot a stack in list `which` at place `i` is in: armor and offhand by place.
    fn slot_of_elem(which: u8, i: usize, c: &Compound) -> Option<i8> {
        match which {
            1 => (i < 4).then(|| 103 - i as i8),
            2 => Some(-106),
            // The second chest of a large chest: its slots come after the first's 27.
            3 => c.get("Slot").and_then(Tag::as_i64).map(|s| s as i8 + 27),
            _ => c.get("Slot").and_then(Tag::as_i64).map(|s| s as i8),
        }
    }

    /// What the inventory screen for this list looks like: the player's, the ender chest's, or
    /// the container (chest, hopper ...) whose `Items` it is.
    fn container_kind(&self, list: &TagPath) -> crate::inventory::Kind {
        use crate::inventory::Kind;
        match list.last() {
            Some(Seg::Key(k)) if k == "EnderItems" || k == "EnderChestInventory" => Kind::Ender,
            Some(Seg::Key(k)) if k == "Items" || k == "ChestItems" => {
                let holder = get_ref(&self.root.tag, &list[..list.len() - 1]);
                let id = holder.and_then(|t| t.get("id").or_else(|| t.get("identifier"))).and_then(Tag::as_str).unwrap_or("");
                Kind::of_container(id).unwrap_or(Kind::Chest)
            }
            // A villager's, a piglin's: a few slots of their own, not a player's.
            Some(Seg::Key(k)) if k == "Inventory" && self.carrier(list).is_some() => Kind::Pockets,
            _ => Kind::Player,
        }
    }

    /// The mob (not a player) whose list of items this is: its kind, as a Java id.
    fn carrier(&self, list: &TagPath) -> Option<String> {
        let c = get_ref(&self.root.tag, list.split_last()?.1)?.as_compound().filter(|c| crate::naming::is_mob(c))?;
        mctk_convert::view::java_entity_id(c).filter(|id| id != "minecraft:player")
    }

    /// Whether the stacks of this list say no slot: a mob's own (`Inventory`) are only one after another.
    fn packed(&self, list: &TagPath) -> bool {
        self.container_kind(list) == crate::inventory::Kind::Pockets && !matches!(get_ref(&self.root.tag, list), Some(Tag::List(l)) if l.iter().any(|t| t.get("Slot").is_some()))
    }

    /// The type of the chest block at a place in this chunk (`single`, `left`, `right`), read
    /// from the chunk's own block states by the Java chunk reader (every era's sections and
    /// packing, as the world view reads them); the chunk read once per edit.
    fn chest_type_at(&self, x: i64, y: i64, z: i64) -> Option<String> {
        let chunk = {
            let mut cache = self.decoded.borrow_mut();
            if cache.as_ref().map(|(g, _)| *g) != Some(self.generation) {
                let read = self.root.tag.get("sections").or_else(|| self.root.tag.get("Level")).is_some().then(|| mctk_java::Chunk::from_nbt_read_only(self.root.clone()).ok().map(Arc::new)).flatten();
                *cache = Some((self.generation, read));
            }
            cache.as_ref().and_then(|(_, c)| c.clone())
        };
        if let Some(chunk) = chunk {
            let s = chunk.sections.iter().find(|s| i64::from(s.y) == y >> 4)?;
            if let Some(mctk_java::BlockStorage::Palette(p)) = &s.blocks {
                let b = p.get(mctk_java::block_index((x & 15) as usize, (y & 15) as usize, (z & 15) as usize));
                return Some(b.properties.get("type").cloned().unwrap_or_else(|| "single".into()));
            }
        }
        self.chest_type_raw(x, y, z)
    }

    /// As [`Self::chest_type_at`], read straight from the tags (for a chunk the reader takes not).
    fn chest_type_raw(&self, x: i64, y: i64, z: i64) -> Option<String> {
        let root = self.root.tag.as_compound()?;
        let sections = root.get("sections").or_else(|| root.get("Level").and_then(|l| l.get("Sections")))?.as_list()?;
        for s in sections.iter().filter_map(Tag::as_compound) {
            if s.get("Y").and_then(Tag::as_i64) != Some(y >> 4) {
                continue;
            }
            let (palette, data) = match s.get("block_states") {
                Some(b) => (b.get("palette")?, b.get("data")),
                None => (s.get("Palette")?, s.get("BlockStates")),
            };
            let palette = palette.as_list()?;
            let index = ((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize;
            // Before 1.16 (data version 2526) an entry could run on into the next long.
            let spanning = root.get("DataVersion").and_then(Tag::as_i64).is_some_and(|v| v < 2526);
            let entry = match data {
                Some(Tag::LongArray(longs)) if palette.len() > 1 && !longs.is_empty() => {
                    // How wide an entry is, from how many longs hold the 4096 (as the game reads
                    // it): the width the palette's size gives when that fits, else what the
                    // length says.
                    let packed = |b: usize| if spanning { (4096 * b).div_ceil(64) } else { 4096usize.div_ceil(64 / b) };
                    let from_palette = (usize::BITS - (palette.len() - 1).leading_zeros()).max(4) as usize;
                    let bits = if packed(from_palette) == longs.len() { from_palette } else { (1..=16).find(|b| packed(*b) == longs.len())? };
                    let mask = (1u64 << bits) - 1;
                    if spanning {
                        let bit = index * bits;
                        let (word, off) = (bit / 64, bit % 64);
                        let mut v = (*longs.get(word)? as u64) >> off;
                        if off + bits > 64 {
                            v |= (*longs.get(word + 1)? as u64) << (64 - off);
                        }
                        (v & mask) as usize
                    } else {
                        let per_long = 64 / bits;
                        let word = *longs.get(index / per_long)? as u64;
                        ((word >> ((index % per_long) * bits)) & mask) as usize
                    }
                }
                _ => 0,
            };
            let state = palette.get(entry)?.as_compound()?;
            return Some(state.get("Properties").and_then(|p| p.get("type")).and_then(Tag::as_str).unwrap_or("single").to_string());
        }
        None
    }

    /// Every chest in the document's block entity lists that is half of a large chest, by its
    /// path: whether it is the right half (whose slots come first) and the place in the list of
    /// the other half.
    pub(crate) fn find_large_chests(&self) -> HashMap<TagPath, (bool, usize)> {
        let mut out = HashMap::new();
        let lists: [TagPath; 3] = [
            vec![Seg::Key("block_entities".into())],
            vec![Seg::Key("BlockEntities".into())],
            vec![Seg::Key("Level".into()), Seg::Key("TileEntities".into())],
        ];
        for list in lists {
            let Some(Tag::List(l)) = get_ref(&self.root.tag, &list) else { continue };
            for i in 0..l.len() {
                let mut chest = list.clone();
                chest.push(Seg::Index(i));
                if out.contains_key(&chest) {
                    continue;
                }
                let mut items = chest.clone();
                items.push(Seg::Key("Items".into()));
                let Some((first, second)) = self.chest_pair(&items) else { continue };
                let place = |p: &TagPath| match p.get(p.len().wrapping_sub(2)) {
                    Some(Seg::Index(k)) => Some(*k),
                    _ => None,
                };
                let (Some(a), Some(b)) = (place(&first), place(&second)) else { continue };
                let at = |k: usize| {
                    let mut p = list.clone();
                    p.push(Seg::Index(k));
                    p
                };
                out.insert(at(a), (true, b));
                out.insert(at(b), (false, a));
            }
        }
        out
    }

    /// For the `Items` of a chest that is half of a large chest: this large chest's two `Items`
    /// lists, the one whose slots come first (the right half) and then the other.
    fn chest_pair(&self, items: &TagPath) -> Option<(TagPath, TagPath)> {
        if !matches!(items.last(), Some(Seg::Key(k)) if k == "Items") || items.len() < 3 {
            return None;
        }
        let me_path = &items[..items.len() - 1];
        let Some(Seg::Index(me_index)) = me_path.last().cloned() else { return None };
        let list_path = &me_path[..me_path.len() - 1];
        let me = get_ref(&self.root.tag, me_path)?.as_compound()?;
        if crate::inventory::Kind::of_container(me.get("id")?.as_str()?) != Some(crate::inventory::Kind::Chest) || !me.get("id")?.as_str()?.to_ascii_lowercase().contains("chest") {
            return None;
        }
        let Some(Tag::List(siblings)) = get_ref(&self.root.tag, list_path) else { return None };
        let num = |c: &Compound, k: &str| c.get(k).and_then(Tag::as_i64);
        let make = |i: usize| {
            let mut p = list_path.to_vec();
            p.push(Seg::Index(i));
            p.push(Seg::Key("Items".into()));
            p
        };
        // Bedrock says which chest is the other half, and which leads.
        if let (Some(px), Some(pz)) = (num(me, "pairx"), num(me, "pairz")) {
            let other = siblings.iter().enumerate().find(|(i, t)| {
                *i != me_index && t.as_compound().is_some_and(|c| num(c, "x") == Some(px) && num(c, "z") == Some(pz) && num(c, "y") == num(me, "y"))
            })?;
            let lead = num(me, "pairlead").unwrap_or(0) != 0;
            return Some(if lead { (make(me_index), make(other.0)) } else { (make(other.0), make(me_index)) });
        }
        // Java: the neighbor in the same row of blocks, and the chunk's block states say which half.
        let (x, y, z) = (num(me, "x")?, num(me, "y")?, num(me, "z")?);
        let mine = self.chest_type_at(x, y, z)?;
        if mine != "left" && mine != "right" {
            return None;
        }
        // The chest beside it that is the other half (not just any chest beside it: a lone
        // chest, or another large chest, can stand there too).
        let want = if mine == "left" { "right" } else { "left" };
        let other = siblings.iter().enumerate().find(|(i, t)| {
            *i != me_index
                && t.as_compound().is_some_and(|c| {
                    let near = (num(c, "x").zip(num(c, "z"))).is_some_and(|(cx, cz)| (cx - x).abs() + (cz - z).abs() == 1);
                    near && num(c, "y") == Some(y)
                        && c.get("id") == me.get("id")
                        && num(c, "x").zip(num(c, "z")).and_then(|(cx, cz)| self.chest_type_at(cx, y, cz)).as_deref() == Some(want)
                })
        })?;
        // The right half is the first.
        Some(if mine == "right" { (make(me_index), make(other.0)) } else { (make(other.0), make(me_index)) })
    }

    /// A Bedrock list with a stack for an empty slot in it.
    fn has_empties(&self, list: &TagPath) -> bool {
        matches!(get_ref(&self.root.tag, list), Some(Tag::List(l)) if l.iter().filter_map(Tag::as_compound).any(|c| is_bedrock_item(c) && matches!(c.get("Name"), Some(Tag::String(s)) if s.is_empty())))
    }

    fn is_bedrock_list(&self, list: &TagPath) -> bool {
        matches!(get_ref(&self.root.tag, list), Some(Tag::List(l)) if l.iter().filter_map(Tag::as_compound).any(is_bedrock_item))
    }

    /// Where the compound for a slot is, empty or not (Bedrock has one for every slot).
    fn bedrock_slot_path(&self, list: &TagPath, slot: i8) -> Option<TagPath> {
        for (which, lp) in self.inventory_lists(list) {
            let Some(Tag::List(l)) = get_ref(&self.root.tag, &lp) else { continue };
            for (i, t) in l.iter().enumerate() {
                if t.as_compound().is_some_and(|c| Self::slot_of_elem(which, i, c) == Some(slot)) {
                    let mut p = lp.clone();
                    p.push(Seg::Index(i));
                    return Some(p);
                }
            }
        }
        None
    }

    /// What a Bedrock slot holds when it holds nothing (keeping its `Slot`).
    fn bedrock_empty(old: &Compound) -> Compound {
        let mut c = Compound::new();
        c.insert("Name".into(), Tag::String(String::new()));
        c.insert("Count".into(), Tag::Byte(0));
        c.insert("Damage".into(), Tag::Short(0));
        c.insert("WasPickedUp".into(), Tag::Byte(0));
        if let Some(s) = old.get("Slot") {
            c.insert("Slot".into(), s.clone());
        }
        c
    }

    /// Trades what two Bedrock slots hold; each keeps its own `Slot`.
    fn bedrock_swap(&mut self, list: &TagPath, a: i8, b: i8) {
        let (Some(pa), Some(pb)) = (self.bedrock_slot_path(list, a), self.bedrock_slot_path(list, b)) else { return };
        let (Some(ca), Some(cb)) = (
            get_ref(&self.root.tag, &pa).and_then(Tag::as_compound).cloned(),
            get_ref(&self.root.tag, &pb).and_then(Tag::as_compound).cloned(),
        ) else {
            return;
        };
        let keep = |mut content: Compound, own: &Compound| {
            match own.get("Slot") {
                Some(s) => {
                    content.insert("Slot".into(), s.clone());
                }
                None => {
                    content.shift_remove("Slot");
                }
            }
            Tag::Compound(content)
        };
        let (na, nb) = (keep(cb.clone(), &ca), keep(ca.clone(), &cb));
        self.apply(Action::SetValues(vec![(pa, na), (pb, nb)], t!("nbt_view.moved_an_item").into()));
    }

    /// Draws the sign or book screen, if one is open; applying it changes the tags as one undo step.
    fn text_screen(&mut self, ui: &mut Ui) {
        let Some((path, mut state)) = self.text_edit.take() else { return };
        if get_ref(&self.root.tag, &path).and_then(Tag::as_compound).is_none() {
            return;
        }
        let title = state.title();
        match crate::text_edit::show(ui, &mut state, title) {
            Some(crate::text_edit::Done::Apply) => self.put_text(path, &state),
            Some(crate::text_edit::Done::Cancel) => {}
            None => self.text_edit = Some((path, state)),
        }
    }

    /// Writes a sign's or book's text into its tags, as one step.
    fn put_text(&mut self, path: TagPath, state: &crate::text_edit::State) {
        let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
        let version = self.root.tag.get("DataVersion").and_then(Tag::as_i64);
        state.apply(&mut c, version);
        self.frame_start = Some(self.snap());
        self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], state.title().to_string()));
    }

    /// Whether something is being written that [`NbtTree::take_in_text`] would take in.
    pub fn is_written_in(&self) -> bool {
        self.rename.as_ref().is_some_and(|(path, name)| *name != seg_name(path)) || self.hex.as_ref().is_some_and(|h| h.pic.has_picture()) || self.text_edit.as_ref().is_some_and(|(_, s)| s.changed())
    }

    /// Before it is saved or closed: takes in what is being written, as if that had been confirmed. It is another name for a tag, a
    /// picture for a map, or the text of a sign or book (which stays open).
    pub fn take_in_text(&mut self) {
        if let Some((path, name)) = self.rename.take()
            && name != seg_name(&path)
        {
            self.finish_rename(path, name);
        }
        if let Some((path, ids)) = self.hex.as_mut().and_then(|h| Some((h.path.clone(), h.pic.take()?))) {
            self.frame_start = Some(self.snap());
            self.apply(Action::Snapshot);
            self.set_array_bytes(&path, &ids);
            self.apply(Action::ChangedAt(path));
        }
        let Some((path, mut state)) = self.text_edit.take() else { return };
        if state.changed() {
            self.put_text(path.clone(), &state);
            state.applied();
        }
        self.text_edit = Some((path, state));
    }

    /// Draws the trades screen, if one is open, and applies what the user does in it.
    fn trades_screen(&mut self, ui: &mut Ui) {
        let Some(path) = self.trades.clone() else { return };
        let Some(c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound) else {
            self.trades = None;
            return;
        };
        let version = version_of(&self.root.tag);
        let list = crate::mob_edit::trades(c, version);
        let who = mctk_convert::view::java_entity_id(c).map_or_else(|| t!("nbt_view.villager").to_string(), |id| item_name(&id));
        let title = match crate::naming::mob_name(c) {
            Some(n) if !n.is_empty() => t!("nbt_view.trades", n = n, who = who),
            _ => t!("nbt_view.trades_2", who = who),
        };
        let (edits, open) = crate::trades::show(ui, &list, &title, version);
        for e in edits {
            self.frame_start = Some(self.snap());
            self.apply(Action::EditMob(path.clone(), crate::mob_edit::MobEdit::Trades(e)));
        }
        if !open {
            self.trades = None;
        }
    }

    /// Draws the inventory screen, if one is open, and applies what the user does in it.
    pub(crate) fn inventory_screen(&mut self, ui: &mut Ui) {
        let Some((list, mut state)) = self.inventory.take() else { return };
        let slots = self.inventory_slots(&list);
        let name = match list.last() {
            Some(Seg::Key(k)) => k.clone(),
            _ => String::new(),
        };
        let kind = if self.inventory_partner.is_some() {
            crate::inventory::Kind::DoubleChest
        } else {
            self.container_kind(&list)
        };
        let form = self.stack_form(&list);
        let _ = name;
        // (A mob's, by whose it is.)
        let title = self.carrier(&list).map_or_else(|| kind.title().to_string(), |id| format!("{}: {}", item_name(&id), t!("common.inventory")));
        let (edits, open) = crate::inventory::show(ui, &mut state, &slots, &title, kind, form, version_of(&self.root.tag));
        for edit in edits {
            self.frame_start = Some(self.snap());
            self.inventory_edit(&list, &slots, edit, &mut state);
        }
        if open {
            self.inventory = Some((list, state));
        } else {
            self.inventory_partner = None;
        }
    }

    /// Does one thing the inventory screen asked for.
    fn inventory_edit(&mut self, list: &TagPath, slots: &[crate::inventory::SlotInfo], edit: crate::inventory::Edit, state: &mut crate::inventory::State) {
        use crate::inventory::Edit;
        // The high bits of an index say which list (see `inventory_slots`).
        let partner = self.inventory_partner.clone();
        let stack_at = |index: usize| {
            let mut p = Self::side_path(list, (index >> 16) as u8, partner.as_ref());
            p.push(Seg::Index(index & 0xFFFF));
            p
        };
        // Bedrock's player has a stack (an empty one) in every slot; a chest has only the full slots.
        let bedrock = self.is_bedrock_list(list) && self.has_empties(list);
        let double = partner.is_some();
        let half = |slot: i8| if double && slot >= 27 { 3u8 } else { 0 };
        let local = |slot: i8| i64::from(if double && slot >= 27 { slot - 27 } else { slot });
        let target = |h: u8| if h == 3 { partner.clone().unwrap_or_else(|| list.clone()) } else { list.clone() };
        let beside = |index: usize, key: &str| {
            let mut p = stack_at(index);
            p.push(Seg::Key(key.to_string()));
            p
        };
        // A number written as the tag it replaces is written: a byte stays a byte.
        let same_type = |p: &TagPath, v: i64, root: &Tag| match get_ref(root, p) {
            Some(Tag::Byte(_)) => Tag::Byte(v as i8),
            Some(Tag::Short(_)) => Tag::Short(v as i16),
            Some(Tag::Long(_)) => Tag::Long(v),
            _ => Tag::Int(v as i32),
        };
        let slot_of = |slot: i8| slots.iter().find(|s| s.slot == slot);
        match edit {
            Edit::Move { from, to } if bedrock => self.bedrock_swap(list, from, to),
            Edit::Swap(a, b) if bedrock => self.bedrock_swap(list, a, b),
            Edit::Delete(index) if bedrock => {
                let path = stack_at(index);
                let Some(old) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                self.apply(Action::SetValues(vec![(path, Tag::Compound(Self::bedrock_empty(&old)))], t!("nbt_view.removed_an_item").into()));
            }
            Edit::Add { slot, id, count } if bedrock && self.bedrock_slot_path(list, slot).is_some() => {
                let Some(path) = self.bedrock_slot_path(list, slot) else { return };
                let Some(mut c) = get_ref(&self.root.tag, &path).and_then(Tag::as_compound).cloned() else { return };
                c.extend(crate::mob_edit::make_stack(crate::mob_edit::StackForm::Bedrock, &id, count.clamp(1, 127)));
                self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], t!("nbt_view.added_an_item").into()));
                state.selected = Some(slot);
            }
            // (A list that keeps no slots: a stack is only where it comes in it, and an empty slot is past its end.)
            Edit::Move { .. } if self.packed(list) => {}
            Edit::Swap(a, b) if self.packed(list) => {
                let (Some(x), Some(y)) = (slot_of(a), slot_of(b)) else { return };
                let (px, py) = (stack_at(x.index), stack_at(y.index));
                let (Some(cx), Some(cy)) = (get_ref(&self.root.tag, &px).cloned(), get_ref(&self.root.tag, &py).cloned()) else { return };
                self.apply(Action::SetValues(vec![(px, cy), (py, cx)], t!("nbt_view.swapped_two_items").into()));
            }
            Edit::Move { from, to } => {
                let Some(s) = slot_of(from) else { return };
                let p = beside(s.index, "Slot");
                let v = same_type(&p, local(to), &self.root.tag);
                if half(from) == half(to) {
                    self.apply(Action::SetValues(vec![(p, v)], t!("nbt_view.moved_an_item").into()));
                } else {
                    // Into the other chest: the stack goes to that list.
                    let Some(mut c) = get_ref(&self.root.tag, &stack_at(s.index)).and_then(Tag::as_compound).cloned() else { return };
                    c.insert("Slot".into(), v);
                    self.apply(Action::Delete(stack_at(s.index)));
                    self.apply(Action::AddStack(target(half(to)), c));
                }
            }
            Edit::Swap(a, b) => {
                let (Some(x), Some(y)) = (slot_of(a), slot_of(b)) else { return };
                let (px, py) = (beside(x.index, "Slot"), beside(y.index, "Slot"));
                let (vx, vy) = (same_type(&px, local(b), &self.root.tag), same_type(&py, local(a), &self.root.tag));
                if half(a) == half(b) {
                    self.apply(Action::SetValues(vec![(px, vx), (py, vy)], t!("nbt_view.swapped_two_items").into()));
                } else {
                    let (Some(mut cx), Some(mut cy)) = (
                        get_ref(&self.root.tag, &stack_at(x.index)).and_then(Tag::as_compound).cloned(),
                        get_ref(&self.root.tag, &stack_at(y.index)).and_then(Tag::as_compound).cloned(),
                    ) else {
                        return;
                    };
                    cx.insert("Slot".into(), vx);
                    cy.insert("Slot".into(), vy);
                    self.apply(Action::Delete(stack_at(x.index)));
                    self.apply(Action::Delete(stack_at(y.index)));
                    self.apply(Action::AddStack(target(half(b)), cx));
                    self.apply(Action::AddStack(target(half(a)), cy));
                }
            }
            Edit::Delete(index) => self.apply(Action::Delete(stack_at(index))),
            Edit::Change { index, id } => self.apply(Action::SetItem(stack_at(index), id)),
            Edit::SetCount { index, count } => {
                let c = get_ref(&self.root.tag, &stack_at(index)).and_then(Tag::as_compound);
                let key = if c.is_some_and(|c| c.contains_key("count")) { "count" } else { "Count" };
                let p = beside(index, key);
                let v = same_type(&p, count, &self.root.tag);
                self.apply(Action::SetValues(vec![(p, v)], t!("nbt_view.set_the_count_to_2", count = count)));
            }
            Edit::Stack { index, edit } => {
                let p = stack_at(index);
                let Some(mut c) = get_ref(&self.root.tag, &p).and_then(Tag::as_compound).cloned() else { return };
                let version = version_of(&self.root.tag);
                edit.apply(&mut c, version);
                self.apply(Action::SetValues(vec![(p, Tag::Compound(c))], edit.note()));
            }
            Edit::SetDamage { index, damage } => {
                let Some((_, path)) = get_ref(&self.root.tag, &stack_at(index)).and_then(Tag::as_compound).and_then(damage_of) else { return };
                let mut p = stack_at(index);
                p.extend(path);
                let v = same_type(&p, damage, &self.root.tag);
                self.apply(Action::SetValues(vec![(p, v)], t!("nbt_view.changed_the_durability").into()));
            }
            Edit::Paste { slot, stack } => {
                let into = target(half(slot));
                let (want_bedrock, modern, legacy_count, empty) = match get_ref(&self.root.tag, &into) {
                    Some(Tag::List(l)) => (
                        l.iter().filter_map(Tag::as_compound).any(is_bedrock_item),
                        l.iter().filter_map(Tag::as_compound).any(|c| c.contains_key("count")),
                        l.iter().filter_map(Tag::as_compound).any(|c| c.contains_key("Count")),
                        l.is_empty(),
                    ),
                    _ => return,
                };
                let mut c = stack;
                if !empty && is_bedrock_item(&c) != want_bedrock {
                    self.status = t!("nbt_view.that_item_is_from_a_different_kind_of").into();
                    return;
                }
                // The count as this list writes it (an int `count`, or a byte `Count`).
                if modern {
                    if let Some(n) = c.shift_remove("Count").and_then(|t| t.as_i64()) {
                        c.insert("count".into(), Tag::Int(n as i32));
                    }
                } else if legacy_count {
                    if let Some(n) = c.shift_remove("count").and_then(|t| t.as_i64()) {
                        c.insert("Count".into(), Tag::Byte(n.clamp(1, 127) as i8));
                    }
                }
                if self.packed(list) {
                    c.shift_remove("Slot");
                } else {
                    c.insert("Slot".into(), Tag::Byte(local(slot) as i8));
                }
                let bedrock_path = if bedrock { self.bedrock_slot_path(list, slot) } else { None };
                if let Some(path) = bedrock_path {
                    self.apply(Action::SetValues(vec![(path, Tag::Compound(c))], t!("nbt_view.pasted_an_item").into()));
                } else if let Some(s) = slot_of(slot) {
                    self.apply(Action::SetValues(vec![(stack_at(s.index), Tag::Compound(c))], t!("nbt_view.pasted_an_item").into()));
                } else {
                    self.apply(Action::AddStack(into, c));
                }
                state.selected = Some(slot);
            }
            Edit::Add { slot, id, count } => {
                let into = target(half(slot));
                let Some(stack) = self.new_stack(&into, local(slot) as i8, &id) else { return };
                // As many as asked, in the stack's own count.
                let mut stack = if count > 1 { crate::mob_edit::with_count(&stack, count) } else { stack };
                if self.packed(list) {
                    stack.shift_remove("Slot");
                }
                self.apply(Action::AddStack(into, stack));
                state.selected = Some(slot);
            }
        }
    }

    /// How a stack put in this list is written: like those in it, else like what holds it (or the whole document) has them or is itself.
    fn stack_form(&self, list: &TagPath) -> crate::mob_edit::StackForm {
        if self.numbered_items {
            return crate::mob_edit::StackForm::Numeric;
        }
        let root = &self.root.tag;
        let like = (0..=list.len()).rev().find_map(|n| match get_ref(root, &list[..n])? {
            Tag::List(l) => l.iter().filter_map(Tag::as_compound).find(|c| item_stack(c).is_some()),
            Tag::Compound(c) => (n == 0 || c.contains_key("id") || c.contains_key("identifier")).then_some(c),
            _ => None,
        });
        like.map_or_else(Default::default, |c| crate::mob_edit::StackForm::of(c, self.stack_version()))
    }

    /// The version whose stacks this has. (Without one it is a chunk, a player or the level.dat of a console game or of Java 1.8. Anything
    /// else says nothing: it is taken for a newer one.)
    fn stack_version(&self) -> Option<i64> {
        let root = &self.root.tag;
        let world = ["Level", "Inventory", "UUID"].iter().any(|k| root.get(k).is_some()) || matches!(root.get("Data"), Some(Tag::Compound(_)));
        version_of(root).or_else(|| (!world).then_some(3700))
    }

    /// A new item stack for the list, written as [`Self::stack_form`] says.
    fn new_stack(&mut self, list: &TagPath, slot: i8, id: &str) -> Option<Compound> {
        let form = self.stack_form(list);
        if !form.has(id) {
            self.status = t!("nbt_view.that_item_has_no_number_in_this_kind_of").into();
            return None;
        }
        let mut c = crate::mob_edit::make_stack(form, id, 1);
        // (Some console worlds have the numbers as ints.)
        let wide = matches!(get_ref(&self.root.tag, list), Some(Tag::List(l)) if l.iter().any(|t| matches!(t.get("id"), Some(Tag::Int(_)))));
        if let (true, Some(Tag::Short(n))) = (wide, c.get("id")) {
            let n = i32::from(*n);
            c.insert("id".into(), Tag::Int(n));
        }
        c.insert("Slot".into(), Tag::Byte(slot));
        Some(c)
    }

    /// The hex editor, or the map editor, in place of the toolbar and the tags.
    fn hex_ui(&mut self, ui: &mut Ui) {
        let Some(mut h) = self.hex.take() else { return };
        // Undo, Redo or anything else that changed the tag since: read its bytes again.
        if h.seen != self.generation {
            match self.array_bytes(&h.path) {
                Some((b, _)) => h.ed.set_bytes(b),
                None => return,
            }
            h.seen = self.generation;
        }
        let name = seg_name(&h.path);
        let locked = self.read_only || self.under_gone(&h.path);
        // The map editor has a bar of its own and no hex dump.
        let out = if h.map {
            let full = ui.max_rect();
            // (It holds the dimension buttons.)
            let bar = Rect::from_min_size(full.min, vec2(full.width(), 56.0));
            ui.painter().rect_filled(bar, 0.0, theme::bg());
            ui.painter().line_segment(
                [bar.left_bottom(), bar.right_bottom()],
                Stroke::new(1.0_f32, theme::border()),
            );
            let mut right = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar.shrink2(vec2(8.0, 5.0)))
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            let mut left = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar.shrink2(vec2(10.0, 5.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            left.spacing_mut().item_spacing.x = 8.0;
            let mut out = crate::hex_editor::Outcome::default();
            if widgets::square_icon_button(&mut right, Icon::Close, t!("common.back_to_the_tags")).clicked() {
                out.close = true;
            }
            right.spacing_mut().item_spacing.x = 8.0;
            // A map says which dimension it shows; pick it as in the chunk locator.
            if let Some(cur) = self.map_dimension(&h.path) {
                if let Some(i) = widgets::dimension_buttons(&mut right, cur, !locked) {
                    self.set_map_dimension(&h.path, i);
                }
            }
            let key = path_key(&h.path);
            let panel = array_view::Panel { key: &key, name: &name, read_only: locked };
            let blank = matches!(get_ref(&self.root.tag, &h.path), Some(Tag::ByteArray(a)) if a.iter().all(|b| *b == 0));
            array_view::map_bar(&mut left, &panel, &mut h.pic, blank);
            let body = Rect::from_min_max(pos2(full.left(), bar.bottom()), full.max);
            self.map_ui(ui, body, &h.path, &panel, &mut h.pic);
            out
        } else {
            h.ed.ui(ui, &name, locked, &[t!("common.hex")], &mut 0)
        };
        if let Some(note) = out.note {
            self.status = note;
        }
        if out.changed {
            let now = ui.input(|i| i.time);
            let before = self.snap();
            self.frame_start = Some(before.clone());
            // A burst of typing is one step to undo.
            if now - h.last_change > 1.0 {
                self.edit_note = t!("nbt_view.edited_2", name = name);
                self.apply(Action::Snapshot);
                self.status = t!("nbt_view.edited_2", name = name);
            }
            h.last_change = now;
            self.set_array_bytes(&h.path, h.ed.bytes());
            self.frame_start = Some(before);
            self.apply(Action::ChangedAt(h.path.clone()));
            h.seen = self.generation;
        }
        if !out.close {
            self.hex = Some(h);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, full_precision: bool) {
        if self.hex.is_some() {
            self.hex_ui(ui);
            return;
        }
        if self.inventory.is_some() {
            self.inventory_screen(ui);
            return;
        }
        if self.trades.is_some() {
            self.trades_screen(ui);
            return;
        }
        if self.text_edit.is_some() {
            self.text_screen(ui);
            return;
        }
        if self.grf.is_some() {
            self.grf_screen(ui);
            return;
        }
        if self.rules.is_some() {
            self.rules_screen(ui);
            return;
        }
        if self.rename.is_none() && ui.input_mut(|i| crate::keys::consume(i, crate::keys::Cmd::Find)) {
            self.finding = true;
            self.focus_find = true;
        }
        self.toolbar(ui);
        self.entity_bar(ui);
        if let Some((path, mut name)) = self.rename.take() {
            let (mut keep, mut done) = (true, false);
            egui::Window::new(t!("nbt_view.rename_tag"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, crate::motion::window_offset(ui.ctx(), "tag-rename"))
                .show(ui.ctx(), |ui| {
                    let field = Id::new("rename-field");
                    let mut edit = egui::TextEdit::singleline(&mut name).id(field).show(ui);
                    edit.response.request_focus();
                    // The old name starts out selected, so typing replaces it.
                    let seen = Id::new("rename-seen");
                    let key = path_key(&path);
                    if ui.data(|d| d.get_temp::<String>(seen)).as_deref() != Some(key.as_str()) {
                        ui.data_mut(|d| d.insert_temp(seen, key));
                        let len = name.chars().count();
                        edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(len),
                        )));
                        edit.state.store(ui.ctx(), field);
                        ui.ctx().request_repaint();
                    }
                    ui.horizontal(|ui| {
                        done = ui.button(t!("common.rename")).clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter));
                        keep = !ui.button(t!("common.cancel")).clicked();
                    });
                });
            if done || !keep {
                ui.data_mut(|d| d.remove::<String>(Id::new("rename-seen")));
            }
            if done {
                self.finish_rename(path, name);
            } else if keep {
                self.rename = Some((path, name));
            }
        } else {
            // (It may have been taken in by a save.)
            ui.data_mut(|d| d.remove::<String>(Id::new("rename-seen")));
        }
        if !self.read_only
            && crate::keys::pressed(ui.ctx(), crate::keys::Cmd::Delete)
            && self.rename.is_none()
            && !self.typing()
            && !crate::keys::are_taken(ui.ctx())
            // (With the pointer over the files on the left it is for the file chosen there.)
            && ui.ctx().pointer_latest_pos().is_none_or(|p| p.x >= ui.max_rect().left())
        {
            if let Some(p) = self.selected.clone().filter(|p| !p.is_empty()) {
                self.frame_start = Some(self.snap());
                self.apply(Action::Delete(p));
            }
        }
        self.shortcuts(ui);
        // Ctrl and the wheel over the tree scale it.
        let over = ui.rect_contains_pointer(ui.max_rect());
        let wheel = ui.input(|i| {
            (over && i.modifiers.command).then_some(i.raw_scroll_delta.y + i.smooth_scroll_delta.y)
        });
        if let Some(d) = wheel.filter(|d| *d != 0.0) {
            set_tree_scale(ui.ctx(), (tree_scale(ui.ctx()) + d.signum() * 0.05).clamp(0.6, 2.5));
        }
        // (What this frame's edit is undone to. The last frame's copy does while nothing was changed or pressed since: a big
        // document takes a while to copy, and snow beside it asks for 30 frames a second.)
        let same = self.frame_start.as_ref().is_some_and(|s| s.generation == self.generation);
        let idle = ui.input(|i| !i.pointer.any_down() && i.events.iter().all(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_) | egui::Event::MouseWheel { .. })));
        if !same || !idle {
            self.frame_start = Some(self.snap());
        }
        let mut actions = Vec::new();
        let find = self.find.clone();
        let scroll_to = self.scroll_to.take();
        let selected = self.selected.clone();
        let marked: HashSet<String> = self.marked.iter().map(path_key).collect();
        let rows = RefCell::new(Vec::new());
        let top = Cell::new(Pos2::ZERO);
        let typing = Cell::new(false);
        let scroll_by = self.autoscroll;
        let expanded = self.expanded.clone();
        let read_only = self.read_only;
        let has_clipboard = !clip_get().is_empty();
        let marks = self.marks.list.clone();
        let undone = self.undone.clone();
        let stripe = Cell::new(0);
        let container = Cell::new(false);
        if self.chests.0 != Some(self.generation) {
            self.chests = (Some(self.generation), self.find_large_chests());
        }
        let chests = std::mem::take(&mut self.chests.1);
        let out = egui::ScrollArea::vertical()
            .auto_shrink(false)
            // Dragging selects rows; the wheel and scrollbar still scroll.
            .drag_to_scroll(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                top.set(ui.max_rect().min);
                if scroll_by != 0.0 {
                    ui.scroll_with_delta(vec2(0.0, scroll_by));
                }
                let cx = RowCtx {
                    find: &find,
                    scroll_to: scroll_to.as_ref(),
                    selected: &selected,
                    marked: &marked,
                    rows: &rows,
                    typing: &typing,
                    expanded: &expanded,
                    full_precision,
                    read_only,
                    width: ui.available_width(),
                    styles: &self.styles,
                    has_clipboard,
                    deletable: self.deletable,
                    marks: &marks,
                    undone: &undone,
                    stripe: &stripe,
                    k: tree_scale(ui.ctx()) / ui.ctx().zoom_factor(),
                    container: &container,
                    chests: &chests,
                    data_version: self.stack_version(),
                };
                let label = if self.root.name.is_empty() {
                    String::new()
                } else {
                    self.root.name.clone()
                };
                Self::row(
                    ui,
                    &cx,
                    &label,
                    &mut self.root.tag,
                    Vec::new(),
                    false,
                    0,
                    &mut actions,
                );
                // (Room for what `season` lets come down at the window's lower edge.)
                ui.add_space(10.0);
            });
        let rows = rows.into_inner();
        self.typing = typing.get();
        self.row_order = rows.iter().map(|r| r.path.clone()).collect();
        self.chests.1 = chests;
        self.drag_select(ui, out.inner_rect, top.get(), &rows);
        // (A row goes all the way across: beside its tag the page is not empty.)
        let view = Rect::from_min_max(out.inner_rect.min, ui.max_rect().max);
        let mut filled = vec![view.with_max_y(rows.last().map_or(view.top(), |r| r.rect.bottom()))];
        for a in actions {
            self.apply(a);
        }
        if !find.is_empty() {
            let selected = self.selected.clone();
            let matches = self.matches();
            let n = matches.len();
            let status = match selected.and_then(|s| matches.iter().position(|p| *p == s)) {
                Some(i) => t!("nbt_view.of", value = i + 1, n = n),
                None if n == 1 => t!("nbt_view.1_match").to_string(),
                None => t!("nbt_view.matches", n = n),
            };
            let corner = ui.max_rect().right_bottom() - vec2(12.0, 10.0);
            let text = ui.painter().layout_no_wrap(status, theme::regular(12.0), theme::text_muted());
            let back = Rect::from_min_size(pos2(corner.x - 52.0, corner.y - 22.0), Vec2::splat(22.0));
            let on = Rect::from_min_size(pos2(corner.x - 26.0, corner.y - 22.0), Vec2::splat(22.0));
            let at = pos2(back.left() - 8.0 - text.size().x, back.center().y - text.size().y / 2.0);
            let behind = Rect::from_min_max(pos2(at.x - 8.0, back.top() - 3.0), corner + vec2(3.0, 3.0));
            ui.painter().rect_filled(behind, theme::radius(5), theme::deep());
            filled.push(behind);
            ui.painter().galley(at, text, theme::text_muted());
            let previous = widgets::square_icon_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(back)), Icon::ArrowUp, t!("nbt_view.previous_match_shift_enter"));
            let next = widgets::square_icon_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(on)), Icon::ArrowDown, t!("nbt_view.next_match_enter"));
            if previous.clicked() || next.clicked() {
                self.find_step(next.clicked());
                ui.ctx().request_repaint();
            }
        }
        crate::season::fall_beside(ui.painter(), view, filled);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk opened with the World Explorer's changes: a block entity it removed is still in the tree, marked
    /// deleted, and the one whose value changed is marked edited.
    #[test]
    fn adopting_a_changed_root_marks_what_was_removed_and_what_was_edited() {
        let entry = |name: &str, n: i32| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(name.into()));
            c.insert("x".into(), Tag::Int(n));
            Tag::Compound(c)
        };
        let root = |entries: Vec<Tag>| {
            let mut c = Compound::new();
            c.insert("block_entities".into(), Tag::List(List::from_tags(TagType::Compound, entries).unwrap()));
            NamedTag { name: String::new(), tag: Tag::Compound(c) }
        };
        let mut tree = NbtTree::new(root(vec![entry("chest", 1), entry("beacon", 2), entry("sign", 3)]));
        // The beacon is gone.
        tree.adopt(root(vec![entry("chest", 1), entry("sign", 3)]));
        let list = tree.root.tag.get("block_entities").and_then(Tag::as_list).unwrap();
        assert_eq!(list.len(), 3, "the removed one stays until the save");
        let beacon = vec![Seg::Key("block_entities".into()), Seg::Index(1)];
        assert!(tree.marks.list.iter().any(|m| m.kind == Kind::Gone && m.path == beacon), "the beacon is marked deleted");
        assert!(tree.dirty);

        // A mob added at the end of the list is marked added, and what holds it changed.
        let mut tree = NbtTree::new(root(vec![entry("chest", 1)]));
        tree.adopt(root(vec![entry("chest", 1), entry("zombie", 9)]));
        let added = vec![Seg::Key("block_entities".into()), Seg::Index(1)];
        assert!(tree.marks.list.iter().any(|m| m.kind == Kind::Fresh && m.path == added), "the new entry is marked added");
        assert!(tree.marks.list.iter().any(|m| m.kind == Kind::Edited && m.path == vec![Seg::Key("block_entities".into())]), "the list is marked changed");
        assert_eq!(tree.root.tag.get("block_entities").and_then(Tag::as_list).map(List::len), Some(2));
        // The explorer's changes can be undone here: the added mob goes.
        tree.undo();
        assert_eq!(tree.root.tag.get("block_entities").and_then(Tag::as_list).map(List::len), Some(1), "undone");
        assert!(tree.dirty && !tree.only_adopted(), "that is a change too: the explorer still holds the chunk with the mob");

        // A mob moved (gone from its old place, there at the new one) is one step: undone, it is there once.
        let saved = root(vec![entry("pig", 1), entry("cow", 2)]);
        let mut tree = NbtTree::new(saved.clone());
        tree.adopt(root(vec![entry("cow", 2), entry("pig", 7)]));
        assert!(tree.only_adopted() && tree.can_undo());
        tree.undo();
        assert!(tree.root.tag == saved.tag && tree.marks.list.is_empty() && !tree.can_undo());
        tree.redo();
        assert!(tree.only_adopted());
    }

    #[test]
    fn formats_round_trip() {
        let mut c = Compound::new();
        c.insert("LevelName".into(), Tag::String("x".into()));
        let root = NamedTag {
            name: String::new(),
            tag: Tag::Compound(c),
        };
        for f in [
            Format::Java(Compression::Gzip),
            Format::Java(Compression::None),
            Format::Bedrock(Some(10)),
            Format::Bedrock(None),
        ] {
            let (_, back) = load(&encode(f, &root).unwrap()).unwrap();
            assert_eq!(back, root, "{f:?}");
        }
    }

    #[test]
    fn edits_and_undo() {
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        c.insert(
            "b".into(),
            Tag::List(List::from_tags(TagType::Int, vec![Tag::Int(5), Tag::Int(6)]).unwrap()),
        );
        let mut t = NbtTree::new(NamedTag {
            name: String::new(),
            tag: Tag::Compound(c),
        });
        t.frame_start = Some(t.snap());
        t.apply(Action::Move(vec![Seg::Key("b".into())], -1));
        assert_eq!(
            t.root.tag.as_compound().unwrap().keys().next().unwrap(),
            "b"
        );
        t.frame_start = Some(t.snap());
        t.apply(Action::Delete(vec![Seg::Key("b".into()), Seg::Index(0)]));
        // Deleted tags stay, marked, until the document is saved.
        assert_eq!(t.root.tag.get("b").unwrap().as_list().unwrap().len(), 2);
        assert_eq!(t.marks.list.iter().filter(|m| m.kind == Kind::Gone).count(), 1);
        t.purge_deleted();
        assert_eq!(t.root.tag.get("b").unwrap().as_list().unwrap().len(), 1);
        t.finish_rename(vec![Seg::Key("a".into())], "renamed".into());
        assert!(t.root.tag.get("renamed").is_some());
        assert_eq!(t.undo.len(), 3);
        assert!(t.dirty);
    }

    /// A frame in which nothing is done copies no document, and the first edit after such frames is undone to what was there.
    #[test]
    fn frames_with_nothing_done_copy_nothing() {
        let mut c = Compound::new();
        c.insert("bytes".into(), Tag::ByteArray(vec![1; 64]));
        c.insert("n".into(), Tag::Int(1));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let ctx = egui::Context::default();
        theme::install(&ctx);
        // Where the bytes of the copy are after a frame.
        let frame = |t: &mut NbtTree, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, false));
            });
            let Some(Tag::ByteArray(bytes)) = t.frame_start.as_ref().and_then(|s| s.root.tag.get("bytes")) else { panic!("no copy") };
            bytes.as_ptr()
        };
        let moved = |x: f32| vec![egui::Event::PointerMoved(pos2(x, 200.0))];
        let first = frame(&mut t, moved(100.0));
        assert!(frame(&mut t, vec![]) == first && frame(&mut t, moved(140.0)) == first);
        let key = egui::Event::Key { key: egui::Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        assert!(frame(&mut t, vec![key]) != first);
        // Changed by another part of the app, and then here.
        let mut new = t.root.tag.clone();
        *get_mut(&mut new, &[Seg::Key("n".into())]).unwrap() = Tag::Int(2);
        t.replace_tag(new.clone(), false);
        frame(&mut t, vec![]);
        t.apply(Action::Delete(vec![Seg::Key("bytes".into())]));
        assert!(t.marks.list.iter().any(|m| m.kind == Kind::Gone));
        t.undo();
        assert!(t.root.tag == new && t.marks.list.iter().all(|m| m.kind != Kind::Gone));
    }

    /// Snow falls where the list has no tag: below the last one, and nowhere in a list that fills the page.
    #[test]
    fn the_list_is_filled_down_to_its_last_tag() {
        let mut inside = Compound::new();
        inside.extend((0..60).map(|i| (format!("n{i}"), Tag::Int(i))));
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        c.insert("inside".into(), Tag::Compound(inside));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let time = Cell::new(0.0);
        let frame = |t: &mut NbtTree| {
            // (A second after the last one: a list that goes to a tag is there by then.)
            time.set(time.get() + 1.0);
            let window = Rect::from_min_size(Pos2::ZERO, vec2(700.0, 400.0));
            let _ = ctx.run(egui::RawInput { screen_rect: Some(window), time: Some(time.get()), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| t.ui(ui, false));
            });
            crate::season::filled(&ctx).expect("the list was drawn")
        };
        // The root and two tags in it.
        let (view, filled) = frame(&mut t);
        assert!(view.top() > 0.0 && view.max == pos2(700.0, 400.0), "from under the toolbar to the window's corner: {view:?}");
        assert_eq!(filled, [view.with_max_y(view.top() + 3.0 * ROW * tree_scale(&ctx) / ctx.zoom_factor())], "all the way across");
        // The box with how many were found is not empty either.
        t.find = "a".into();
        let (_, found) = frame(&mut t);
        assert!(found.len() == 2 && found[0] == filled[0] && found[1].right() > 680.0 && found[1].bottom() > 380.0, "{found:?}");
        t.find.clear();
        // Unfolded it goes on past the window's edge, until it is scrolled to its end: only the room below it is left there.
        t.expanded.insert(path_key(&vec![Seg::Key("inside".into())]));
        frame(&mut t);
        let last = t.row_order.len() - 1;
        for to in [1, last / 2, last] {
            t.scroll_to = Some(t.row_order[to].clone());
            for _ in 0..3 {
                frame(&mut t);
            }
            let (view, filled) = crate::season::filled(&ctx).unwrap();
            let past = filled[0].bottom() - view.bottom();
            assert!(if to == last { (past + 10.0).abs() < 1.0 } else { past > 100.0 }, "{to} of {last}: {past}");
        }
    }

    /// The map editor shows a map's colors as its picture, and the button in its bar clears them: one step to undo.
    #[test]
    fn the_map_editor_shows_a_map_and_clears_it() {
        let colors: Vec<i8> = (0..128 * 128).map(|i| (i % 100) as i8).collect();
        let mut data = Compound::new();
        data.insert("dimension".into(), Tag::String("minecraft:the_nether".into()));
        data.insert("colors".into(), Tag::ByteArray(colors.clone()));
        let mut c = Compound::new();
        c.insert("data".into(), Tag::Compound(data));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        assert!(t.open_map_editor());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let frame = |t: &mut NbtTree, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700.0, 500.0))), events, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| t.ui(ui, false));
            });
            out.shapes.into_iter().map(|s| s.shape).collect::<Vec<_>>()
        };
        let shapes = frame(&mut t, vec![]);
        let picture = |s: &egui::Shape| matches!(s, egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() && m.calc_bounds().size().min_elem() >= 256.0);
        assert!(shapes.iter().any(picture), "no picture of the map");
        let clear = shapes.iter().find_map(|s| match s {
            egui::Shape::Text(w) if w.galley.text() == t!("array_view.clear_map") => Some(w.pos + w.galley.size() / 2.0),
            _ => None,
        });
        let pos = clear.expect("the button that clears the map");
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        for events in [vec![egui::Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![]] {
            frame(&mut t, events);
        }
        let now = |t: &NbtTree| match get_ref(&t.root.tag, &[Seg::Key("data".into()), Seg::Key("colors".into())]) {
            Some(Tag::ByteArray(a)) => a.clone(),
            other => panic!("{other:?}"),
        };
        assert!(now(&t).iter().all(|c| *c == 0), "the map was not cleared");
        t.undo();
        assert!(now(&t) == colors, "clearing it was not undone");
        assert!(frame(&mut t, vec![]).iter().any(picture));
        // A picture whose options are still open is taken in before a save, as one step to undo. No other map has it.
        t.dirty = false;
        t.hex.as_mut().unwrap().pic = array_view::State::importing([255; 3]);
        frame(&mut t, vec![]);
        assert!(!t.dirty && now(&t) == colors);
        t.take_in_text();
        assert!(t.dirty && now(&t).iter().all(|c| *c == 34), "white all over");
        t.undo();
        assert!(now(&t) == colors);
        t.take_in_text();
        assert!(now(&t) == colors, "only once");
        t.hex.as_mut().unwrap().pic = array_view::State::importing([255; 3]);
        assert!(t.open_map_editor());
        frame(&mut t, vec![]);
        t.take_in_text();
        assert!(now(&t) == colors);
    }

    /// A sign's text that is still being written is taken in before a save, as one step to undo, and the screen stays open. With
    /// nothing written in it there is nothing to take in.
    #[test]
    fn a_save_takes_in_the_text_being_written() {
        let mut c = Compound::new();
        c.insert("id".into(), Tag::String("minecraft:sign".into()));
        (1..=4).for_each(|i| drop(c.insert(format!("Text{i}"), Tag::String(r#"{"text":"old"}"#.into()))));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let line = |t: &NbtTree| crate::rich_text::sign_sides(t.root.tag.as_compound().unwrap())[0].lines[1].clone();
        t.apply_open(Action::OpenText(vec![]));
        t.take_in_text();
        assert!(!t.dirty && t.text_edit.is_some());
        match t.text_edit.as_mut().map(|(_, s)| &mut s.draft) {
            Some(crate::text_edit::Draft::Sign { sides, .. }) => sides[0].lines[1] = "new".into(),
            _ => panic!("the sign's screen"),
        }
        t.take_in_text();
        assert!(t.dirty && t.text_edit.is_some());
        assert_eq!(line(&t), "new");
        t.dirty = false;
        t.take_in_text();
        assert!(!t.dirty, "only once");
        t.undo();
        assert_eq!(line(&t), "old");
    }

    #[test]
    fn cuts_and_deletes_a_selection() {
        let list = List::from_tags(
            TagType::Int,
            vec![Tag::Int(1), Tag::Int(2), Tag::Int(3), Tag::Int(4)],
        )
        .unwrap();
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        c.insert("b".into(), Tag::Int(2));
        c.insert("l".into(), Tag::List(list));
        let mut t = NbtTree::new(NamedTag {
            name: String::new(),
            tag: Tag::Compound(c),
        });
        let key = |k: &str| vec![Seg::Key(k.into())];
        let item = |i: usize| vec![Seg::Key("l".into()), Seg::Index(i)];
        t.row_order = vec![vec![], key("l"), item(0), item(1), item(2), item(3), key("a"), key("b")];
        t.marked = vec![item(0), item(2), key("a")];
        t.selected = Some(item(0));
        t.frame_start = Some(t.snap());
        t.apply(Action::Cut(item(0)));
        assert_eq!(t.marks.list.iter().filter(|m| m.kind == Kind::Gone).count(), 3);
        assert_eq!(clip_get().len(), 3);
        assert!(t.marked.is_empty());
        t.purge_deleted();
        let l = t.root.tag.get("l").unwrap().as_list().unwrap();
        assert_eq!(l.len(), 2);
        assert!(t.root.tag.get("a").is_none());
        // A tag outside the selection is acted on alone.
        t.marked = vec![key("b")];
        t.frame_start = Some(t.snap());
        t.apply(Action::Delete(item(0)));
        t.purge_deleted();
        assert!(t.root.tag.get("b").is_some());
        assert_eq!(t.root.tag.get("l").unwrap().as_list().unwrap().len(), 1);
    }

    #[test]
    fn an_item_stack_can_be_changed_to_another_item_and_undone() {
        let stack = |id: &str, count: (&str, Tag)| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(id.into()));
            c.insert(count.0.to_string(), count.1);
            c
        };
        let mut root = Compound::new();
        root.insert("item".into(), Tag::Compound(stack("minecraft:stone", ("Count", Tag::Byte(1)))));
        root.insert("not an item".into(), Tag::Compound(stack("minecraft:stone", ("other", Tag::Byte(1)))));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let item = vec![Seg::Key("item".into())];
        assert_eq!(item_id_key(get_ref(&t.root.tag, &item).unwrap()), Some("id"));
        assert_eq!(item_id_key(get_ref(&t.root.tag, &[Seg::Key("not an item".into())]).unwrap()), None);

        t.frame_start = Some(t.snap());
        t.apply(Action::SetItem(item.clone(), "minecraft:diamond".into()));
        let id = |t: &NbtTree| get_ref(&t.root.tag, &item).and_then(|c| c.get("id")).and_then(Tag::as_str).map(str::to_string);
        assert_eq!(id(&t).as_deref(), Some("minecraft:diamond"));
        // The count stayed; the edit is one undo step.
        assert_eq!(get_ref(&t.root.tag, &item).and_then(|c| c.get("Count")), Some(&Tag::Byte(1)));
        t.undo();
        assert_eq!(id(&t).as_deref(), Some("minecraft:stone"));
        // The same item again changes nothing.
        t.frame_start = Some(t.snap());
        t.apply(Action::SetItem(item.clone(), "minecraft:stone".into()));
        assert!(t.undo.is_empty());
    }

    /// Today's stone stairs have the name that the cobblestone ones had until 1.12: without a damage beside it, it is today's.
    #[test]
    fn a_name_of_today_is_not_read_as_one_of_then() {
        let stack: Compound = [("id", Tag::String("minecraft:stone_stairs".into())), ("count", Tag::Int(5))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        assert_eq!(item_stack(&stack), Some(("minecraft:stone_stairs".to_string(), Some(5))));
        let mut root = Compound::new();
        root.insert("DataVersion".into(), Tag::Int(3953));
        root.insert("Items".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(stack)]).unwrap()));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let at: TagPath = vec![Seg::Key("Items".into()), Seg::Index(0)];
        t.frame_start = Some(t.snap());
        t.apply(Action::SetItem(at.clone(), "minecraft:cobblestone_stairs".into()));
        assert_eq!(get_ref(&t.root.tag, &at).and_then(|s| s.get("id")), Some(&Tag::String("minecraft:cobblestone_stairs".into())));
    }

    /// level.dat says its version in `Data`: an item of the player in it is changed as that version writes it.
    #[test]
    fn items_in_level_dat_are_written_as_its_version_has_them() {
        let of = |pairs: Vec<(&str, Tag)>| Tag::Compound(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let text = |t: &str| Tag::String(t.into());
        let dirt = of(vec![("id", text("minecraft:dirt")), ("Damage", Tag::Short(0)), ("Count", Tag::Byte(1)), ("Slot", Tag::Byte(0))]);
        let inventory = Tag::List(List::from_tags(TagType::Compound, vec![dirt]).unwrap());
        let root = of(vec![("Data", of(vec![("DataVersion", Tag::Int(1343)), ("Player", of(vec![("Inventory", inventory)]))]))]);
        let stack: TagPath = vec![Seg::Key("Data".into()), Seg::Key("Player".into()), Seg::Key("Inventory".into()), Seg::Index(0)];
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: root });
        let mut change = |to: &str| {
            t.frame_start = Some(t.snap());
            t.apply(Action::SetItem(stack.clone(), to.into()));
            get_ref(&t.root.tag, &stack).cloned().unwrap()
        };
        assert_eq!(change("minecraft:cobblestone").get("id"), Some(&text("minecraft:cobblestone")));
        let egg = change("minecraft:pig_spawn_egg");
        assert_eq!(egg.get("tag").and_then(|t| t.get("EntityTag")).and_then(|e| e.get("id")), Some(&text("minecraft:pig")));
    }

    #[test]
    fn an_item_with_a_number_for_an_id_gets_the_number_of_the_new_item() {
        // As in the console player file: Count, Slot and Damage, and the id an int (a filled map).
        let mut c = Compound::new();
        c.insert("Count".into(), Tag::Byte(1));
        c.insert("Slot".into(), Tag::Byte(9));
        c.insert("Damage".into(), Tag::Short(3));
        c.insert("id".into(), Tag::Int(358));
        let mut root = Compound::new();
        root.insert("stack".into(), Tag::Compound(c));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let stack = vec![Seg::Key("stack".into())];
        assert_eq!(item_id_key(get_ref(&t.root.tag, &stack).unwrap()), Some("id"));
        let (number, damage) = mctk_mapping::legacy::legacy().numeric_item("minecraft:diamond").expect("diamond has a number");
        t.frame_start = Some(t.snap());
        t.apply(Action::SetItem(stack.clone(), "minecraft:diamond".into()));
        let c = get_ref(&t.root.tag, &stack).unwrap();
        assert_eq!(c.get("id"), Some(&Tag::Int(i32::from(number))));
        assert_eq!(c.get("Damage"), Some(&Tag::Short(damage as i16)));
        assert_eq!(c.get("Slot"), Some(&Tag::Byte(9)));
        t.undo();
        let c = get_ref(&t.root.tag, &stack).unwrap();
        assert_eq!((c.get("id"), c.get("Damage")), (Some(&Tag::Int(358)), Some(&Tag::Short(3))));
    }

    /// A player-like root: an inventory holding a worn sword in slot 0 and 5 apples in slot 9.
    fn inventory_tree() -> NbtTree {
        let stack = |id: &str, count: i8, slot: i8, damage: Option<i16>| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(id.into()));
            c.insert("Count".into(), Tag::Byte(count));
            c.insert("Slot".into(), Tag::Byte(slot));
            if let Some(d) = damage {
                c.insert("Damage".into(), Tag::Short(d));
            }
            Tag::Compound(c)
        };
        let list = List::from_tags(
            TagType::Compound,
            vec![stack("minecraft:diamond_sword", 1, 0, Some(500)), stack("minecraft:apple", 5, 9, None)],
        )
        .unwrap();
        let mut root = Compound::new();
        root.insert("Inventory".into(), Tag::List(list));
        NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) })
    }

    #[test]
    fn the_inventory_screen_edits_stacks_and_every_edit_undoes() {
        use crate::inventory::Edit;
        let mut t = inventory_tree();
        let list = vec![Seg::Key("Inventory".into())];
        let slot_of = |t: &NbtTree, i: usize| {
            get_ref(&t.root.tag, &[Seg::Key("Inventory".into()), Seg::Index(i), Seg::Key("Slot".into())]).and_then(Tag::as_i64)
        };
        let slots = t.inventory_slots(&list);
        assert_eq!(slots.len(), 2);
        assert_eq!((slots[0].slot, slots[0].damage, slots[0].durability), (0, Some(500), Some(1561)));
        assert_eq!((slots[1].count, slots[1].damage), (5, None));
        let mut state = crate::inventory::State::default();
        let mut run = |t: &mut NbtTree, e: Edit| {
            let slots = t.inventory_slots(&list);
            t.inventory_edit(&list, &slots, e, &mut state);
        };

        // Moving into an empty slot, swapping two stacks.
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::Move { from: 0, to: 4 });
        assert_eq!((slot_of(&t, 0), slot_of(&t, 1)), (Some(4), Some(9)));
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::Swap(4, 9));
        assert_eq!((slot_of(&t, 0), slot_of(&t, 1)), (Some(9), Some(4)));
        t.undo();
        assert_eq!((slot_of(&t, 0), slot_of(&t, 1)), (Some(4), Some(9)));
        t.undo();
        assert_eq!((slot_of(&t, 0), slot_of(&t, 1)), (Some(0), Some(9)));

        // The count and the wear keep the type of the tag they change.
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::SetCount { index: 1, count: 64 });
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::SetDamage { index: 0, damage: 20 });
        let at = |t: &NbtTree, i: usize, k: &str| get_ref(&t.root.tag, &[Seg::Key("Inventory".into()), Seg::Index(i), Seg::Key(k.into())]).cloned();
        assert_eq!(at(&t, 1, "Count"), Some(Tag::Byte(64)));
        assert_eq!(at(&t, 0, "Damage"), Some(Tag::Short(20)));

        // A new item goes in the slot, written like the others; a deleted one leaves its slot empty.
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::Add { slot: 12, id: "minecraft:stick".into(), count: 1 });
        let slots = t.inventory_slots(&list);
        let added = slots.iter().find(|s| s.slot == 12).expect("the new stack");
        assert_eq!((added.id.as_str(), added.count), ("minecraft:stick", 1));
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::Delete(1));
        assert!(t.inventory_slots(&list).iter().all(|s| s.slot != 9));
        t.frame_start = Some(t.snap());
        run(&mut t, Edit::Change { index: 0, id: "minecraft:iron_sword".into() });
        assert_eq!(at(&t, 0, "id"), Some(Tag::String("minecraft:iron_sword".into())));
    }

    /// A tag copied in one tree is pasted in another tab's tree, and a copied item goes into an
    /// inventory slot (an empty one, or over a stack), written the way that list writes its stacks.
    #[test]
    fn a_copied_item_pastes_into_another_tab_and_into_an_inventory() {
        use crate::inventory::Edit;
        let mut from = inventory_tree();
        let item = vec![Seg::Key("Inventory".into()), Seg::Index(0)];
        assert!(from.copy_tags(&[item]));
        assert!(clipboard_stack().is_some(), "an item is on the clipboard");
        // Into another tab's tree: a list takes it.
        let mut other = inventory_tree();
        other.frame_start = Some(other.snap());
        other.apply(Action::Paste(vec![Seg::Key("Inventory".into())]));
        assert_eq!(other.root.tag.get("Inventory").and_then(Tag::as_list).map(|l| l.len()), Some(3));
        // Into an inventory screen: an empty slot, then over a stack; a modern list gets `count`.
        let list = vec![Seg::Key("Inventory".into())];
        let mut state = crate::inventory::State::default();
        let mut t = inventory_tree();
        if let Some(Tag::List(l)) = t.root.tag.as_compound_mut().and_then(|c| c.get_mut("Inventory")) {
            for i in 0..l.len() {
                if let Some(c) = l.get_mut(i).and_then(Tag::as_compound_mut) {
                    if let Some(n) = c.shift_remove("Count").and_then(|t| t.as_i64()) {
                        c.insert("count".into(), Tag::Int(n as i32));
                    }
                }
            }
        }
        let stack = clipboard_stack().unwrap();
        t.frame_start = Some(t.snap());
        let slots = t.inventory_slots(&list);
        t.inventory_edit(&list, &slots, Edit::Paste { slot: 20, stack: stack.clone() }, &mut state);
        let slots = t.inventory_slots(&list);
        let pasted = slots.iter().find(|s| s.slot == 20).expect("in the empty slot");
        assert_eq!(pasted.id, "minecraft:diamond_sword");
        assert!(t.root.tag.get("Inventory").and_then(Tag::as_list).and_then(|l| l.get(2)).and_then(|c| c.get("count")).is_some(), "written as this list writes counts");
        t.frame_start = Some(t.snap());
        t.inventory_edit(&list, &slots, Edit::Paste { slot: 9, stack }, &mut state);
        let slots = t.inventory_slots(&list);
        assert_eq!(slots.iter().find(|s| s.slot == 9).map(|s| s.id.as_str()), Some("minecraft:diamond_sword"), "over the apple");
        assert_eq!(slots.len(), 3);
    }

    #[test]
    fn a_current_console_chest_reads_and_writes_text_ids() {
        use crate::inventory::Edit;
        let stack = |id: &str, damage: i16, slot: i8| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(id.into()));
            c.insert("Count".into(), Tag::Byte(1));
            c.insert("Slot".into(), Tag::Byte(slot));
            c.insert("Damage".into(), Tag::Short(damage));
            Tag::Compound(c)
        };
        // as the current games write a chest: a number as text for a block, the 1.12 name for another item
        let list = List::from_tags(TagType::Compound, vec![stack("5", 4, 0), stack("minecraft:apple", 0, 1)]).unwrap();
        let mut root = Compound::new();
        root.insert("Items".into(), Tag::List(list));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let path = vec![Seg::Key("Items".into())];
        let slots = t.inventory_slots(&path);
        assert_eq!(slots.iter().find(|s| s.slot == 0).map(|s| s.id.as_str()), Some("minecraft:acacia_planks"));
        assert_eq!(slots.iter().find(|s| s.slot == 1).map(|s| s.id.as_str()), Some("minecraft:apple"));
        // a stack added to it is written the same way
        let mut state = crate::inventory::State::default();
        t.frame_start = Some(t.snap());
        t.inventory_edit(&path, &slots, Edit::Add { slot: 5, id: "minecraft:diamond".into(), count: 1 }, &mut state);
        t.inventory_edit(&path, &t.inventory_slots(&path), Edit::Add { slot: 6, id: "minecraft:stone".into(), count: 1 }, &mut state);
        let slots = t.inventory_slots(&path);
        let id_tag = |slot: i8| slots.iter().find(|s| s.slot == slot).and_then(|s| s.stack.get("id").cloned());
        assert_eq!(id_tag(5), Some(Tag::String("minecraft:diamond".into())));
        assert_eq!(id_tag(6), Some(Tag::String("1".into())));
    }

    /// Items in worlds from before 1.13 and of the console games are shown as what they are, and put in and changed as those worlds call them.
    #[test]
    fn items_are_written_as_their_world_calls_them() {
        use crate::inventory::Edit;
        let of = |pairs: Vec<(&str, Tag)>| Tag::Compound(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let text = |t: &str| Tag::String(t.into());
        let list = |l: Vec<Tag>| Tag::List(List::from_tags(TagType::Compound, l).unwrap());
        let chest = |more: Vec<(&str, Tag)>, items: Vec<Tag>| of(more.into_iter().chain([("Items", list(items))]).collect());
        // (A chunk, with the chest in it.)
        let chunk = |version: Option<i32>, chest: Tag| of(version.into_iter().map(|v| ("DataVersion", Tag::Int(v))).chain([("Level", of(vec![("TileEntities", list(vec![chest]))]))]).collect());
        let items: TagPath = vec![Seg::Key("Level".into()), Seg::Key("TileEntities".into()), Seg::Index(0), Seg::Key("Items".into())];
        let put = |root: Tag, path: &TagPath, slot: i8, id: &str| {
            let mut t = NbtTree::new(NamedTag { name: String::new(), tag: root });
            t.frame_start = Some(t.snap());
            t.inventory_edit(path, &t.inventory_slots(path), Edit::Add { slot, id: id.into(), count: 2 }, &mut crate::inventory::State::default());
            t
        };
        let last = |t: &NbtTree, path: &TagPath| get_ref(&t.root.tag, path).and_then(Tag::as_list).and_then(|l| l.iter().last()).and_then(Tag::as_compound).cloned().unwrap_or_default();

        // An empty chest: Java 1.12 and 1.20, the newer consoles, the older ones, and Bedrock.
        let named = || vec![("id", text("minecraft:chest"))];
        for (root, id, damage) in [
            (chunk(Some(1343), chest(named(), vec![])), text("minecraft:planks"), Some(Tag::Short(1))),
            (chunk(Some(3463), chest(named(), vec![])), text("minecraft:spruce_planks"), None),
            (chunk(None, chest(named(), vec![])), text("5"), Some(Tag::Short(1))),
            (chunk(None, chest(vec![("id", text("Chest"))], vec![])), Tag::Short(5), Some(Tag::Short(1))),
        ] {
            let t = put(root, &items, 3, "minecraft:spruce_planks");
            let made = last(&t, &items);
            assert_eq!((made.get("id"), made.get("Damage").cloned(), made.get("Count")), (Some(&id), damage, Some(&Tag::Byte(2))));
            assert_eq!(t.inventory_slots(&items)[0].id, "minecraft:spruce_planks");
        }
        let top: TagPath = vec![Seg::Key("Items".into())];
        let bedrock = put(chest(vec![("id", text("Chest")), ("isMovable", Tag::Byte(1))], vec![]), &top, 0, "minecraft:short_grass");
        assert_eq!(bedrock.inventory_slots(&top)[0].id, "minecraft:short_grass");
        assert!(last(&bedrock, &top).get("Name").is_some());
        // A schematic, and a file that says nothing.
        let loose = |more| last(&put(chest(more, vec![]), &top, 0, "minecraft:spruce_planks"), &top);
        assert!([loose(vec![]), loose(named()), loose(vec![("MinecraftDataVersion", Tag::Int(3463))])].iter().all(|made| made.get("id") == Some(&text("minecraft:spruce_planks")) && !made.contains_key("Damage")));
        // A player of a newer console game, which says a version of Java.
        let pockets: TagPath = vec![Seg::Key("Inventory".into())];
        let player = of(vec![("DataVersion", Tag::Int(922)), ("UUID", text("New")), ("Inventory", list(vec![]))]);
        assert_eq!(last(&put(player, &pockets, 0, "minecraft:red_concrete"), &pockets).get("id"), Some(&text("251")));

        // Changed: another color is only another damage, and what that world does not have changes nothing.
        let wool = of(vec![("id", text("minecraft:wool")), ("Damage", Tag::Short(5)), ("Count", Tag::Byte(7)), ("Slot", Tag::Byte(0))]);
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: chunk(Some(1343), chest(named(), vec![wool])) });
        assert_eq!(t.inventory_slots(&items)[0].id, "minecraft:lime_wool");
        let stack: TagPath = items.iter().cloned().chain([Seg::Index(0)]).collect();
        let mut change = |to: &str| {
            t.frame_start = Some(t.snap());
            t.apply(Action::SetItem(stack.clone(), to.into()));
            let c = get_ref(&t.root.tag, &stack).unwrap();
            (c.get("id").cloned(), c.get("Damage").cloned(), t.undo.len())
        };
        assert_eq!(change("minecraft:netherite_ingot"), (Some(text("minecraft:wool")), Some(Tag::Short(5)), 0));
        assert_eq!(change("minecraft:white_wool"), (Some(text("minecraft:wool")), Some(Tag::Short(0)), 1));
        assert_eq!(change("minecraft:polar_bear_spawn_egg"), (Some(text("minecraft:spawn_egg")), Some(Tag::Short(0)), 2));
        assert_eq!(t.inventory_slots(&items)[0].id, "minecraft:polar_bear_spawn_egg");
    }

    #[test]
    fn a_console_inventory_gets_numbered_stacks() {
        use crate::inventory::Edit;
        // As the player file of a console world: the id a number, the count a byte.
        let mut c = Compound::new();
        c.insert("id".into(), Tag::Int(358));
        c.insert("Count".into(), Tag::Byte(1));
        c.insert("Slot".into(), Tag::Byte(9));
        c.insert("Damage".into(), Tag::Short(0));
        let list = List::from_tags(TagType::Compound, vec![Tag::Compound(c)]).unwrap();
        let mut root = Compound::new();
        root.insert("Inventory".into(), Tag::List(list));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let path = vec![Seg::Key("Inventory".into())];
        let slots = t.inventory_slots(&path);
        assert_eq!(slots[0].number, Some(358));
        let mut state = crate::inventory::State::default();
        t.frame_start = Some(t.snap());
        t.inventory_edit(&path, &slots, Edit::Add { slot: 3, id: "minecraft:diamond".into(), count: 1 }, &mut state);
        let slots = t.inventory_slots(&path);
        let diamond = slots.iter().find(|s| s.slot == 3).expect("added");
        assert_eq!(diamond.number, Some(264));
    }

    #[test]
    fn a_bedrock_inventory_has_a_stack_in_every_slot_and_armor_beside_it() {
        use crate::inventory::Edit;
        let empty = |slot: Option<i8>| {
            let mut c = NbtTree::bedrock_empty(&Compound::new());
            if let Some(s) = slot {
                c.insert("Slot".into(), Tag::Byte(s));
            }
            Tag::Compound(c)
        };
        let mut sword = NbtTree::bedrock_empty(&Compound::new());
        sword.insert("Name".into(), Tag::String("minecraft:diamond_sword".into()));
        sword.insert("Count".into(), Tag::Byte(1));
        sword.insert("Slot".into(), Tag::Byte(0));
        let mut inventory = vec![Tag::Compound(sword)];
        inventory.extend((1..4).map(|s| empty(Some(s))));
        let mut root = Compound::new();
        root.insert("Inventory".into(), Tag::List(List::from_tags(TagType::Compound, inventory).unwrap()));
        root.insert("Armor".into(), Tag::List(List::from_tags(TagType::Compound, (0..4).map(|_| empty(None)).collect()).unwrap()));
        root.insert("Offhand".into(), Tag::List(List::from_tags(TagType::Compound, vec![empty(None)]).unwrap()));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let path = vec![Seg::Key("Inventory".into())];
        let mut state = crate::inventory::State::default();
        let mut run = |t: &mut NbtTree, e: Edit| {
            let slots = t.inventory_slots(&path);
            t.frame_start = Some(t.snap());
            t.inventory_edit(&path, &slots, e, &mut state);
        };
        // Only the sword shows; the empty slots are not stacks.
        let slots = t.inventory_slots(&path);
        assert_eq!(slots.len(), 1);
        // A sword on the head: armor is a list of its own, the slot's compound is filled in.
        run(&mut t, Edit::Move { from: 0, to: 103 });
        let slots = t.inventory_slots(&path);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].slot, 103);
        let armor = get_ref(&t.root.tag, &[Seg::Key("Armor".into()), Seg::Index(0)]).and_then(Tag::as_compound).expect("head");
        assert_eq!(armor.get("Name"), Some(&Tag::String("minecraft:diamond_sword".into())));
        // The slot it left is an empty stack again, with its Slot.
        let left = get_ref(&t.root.tag, &[Seg::Key("Inventory".into()), Seg::Index(0)]).and_then(Tag::as_compound).expect("slot 0");
        assert_eq!((left.get("Name"), left.get("Slot")), (Some(&Tag::String(String::new())), Some(&Tag::Byte(0))));
        // Enchanting writes Bedrock''s numbers; removing the item empties the slot, not the list.
        for edit in [crate::enchant::EnchantEdit::Add("minecraft:sharpness".into()), crate::enchant::EnchantEdit::Level(0, 3)] {
            run(&mut t, Edit::Stack { index: 1 << 16, edit: crate::item_edit::StackEdit::Enchant(edit) });
        }
        let slots = t.inventory_slots(&path);
        assert_eq!(slots[0].enchants, vec![("minecraft:sharpness".to_string(), 3)]);
        run(&mut t, Edit::Add { slot: 2, id: "minecraft:apple".into(), count: 1 });
        assert_eq!(t.inventory_slots(&path).len(), 2);
        run(&mut t, Edit::Delete(1 << 16));
        assert_eq!(t.inventory_slots(&path).len(), 1);
        let Some(Tag::List(l)) = get_ref(&t.root.tag, &[Seg::Key("Armor".into())]) else { panic!() };
        assert_eq!(l.len(), 4);
    }
    /// In a chunk as the game saves it (block states packed in a section, chests' halves in their
    /// `type`), either half of a large chest opens the large chest; a lone chest opens alone.
    /// A villager's menu (trades, flags, health, equipment) and its trades screen, drawn for
    /// looking at (with MCTK_SNAPSHOT_WORLD and MCTK_SNAPSHOT_OUT set); trades added on the
    /// screen land in its `Offers`.
    #[test]
    fn a_villager_menu_and_trades_screen() {
        let (Ok(world), Ok(out)) = (std::env::var("MCTK_SNAPSHOT_WORLD"), std::env::var("MCTK_SNAPSHOT_OUT")) else { return };
        let r = mctk_anvil::Region::open(std::path::Path::new(&world).join("entities").join("r.0.0.mca")).unwrap();
        let mut t = NbtTree::new(r.read_chunk(2, 0).unwrap().unwrap());
        let ents = t.root.tag.get("Entities").and_then(Tag::as_list).unwrap();
        let villager = ents.iter().position(|e| e.get("id").and_then(Tag::as_str) == Some("minecraft:villager")).expect("a villager");
        let at = vec![Seg::Key("Entities".into()), Seg::Index(villager)];
        t.frame_start = Some(t.snap());
        for e in [crate::mob_edit::TradeEdit::Add, crate::mob_edit::TradeEdit::Add] {
            t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Trades(e)));
        }
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Trades(crate::mob_edit::TradeEdit::Item { n: 1, which: 2, id: Some("minecraft:bread".into()) })));
        let made = crate::mob_edit::trades(get_ref(&t.root.tag, &at).and_then(Tag::as_compound).unwrap(), None);
        assert_eq!(made.len(), 2);
        t.expanded.insert(path_key(&vec![Seg::Key("Entities".into())]));
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut tex = crate::snapshot::Textures::default();
        // (`rows`: how the words of the menu rows clicked begin, one after another, each opening its sub-menu.)
        let mut render = |t: &mut NbtTree, name: &str, click: Option<egui::Pos2>, rows: &[&str]| {
            let (w, h) = (760.0, 760.0);
            let mut last = Vec::new();
            let mut words: Vec<(String, egui::Pos2)> = Vec::new();
            let mut at = egui::Pos2::ZERO;
            for frame in 0..(6 + rows.len() * 3) {
                let mut events = Vec::new();
                // The menu left open by the last picture is closed first.
                if frame == 0 {
                    events.push(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
                }
                if let (Some(at), 2) = (click, frame) {
                    events.push(egui::Event::PointerMoved(at));
                    for pressed in [true, false] {
                        events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
                    }
                }
                if frame >= 4 && !rows.is_empty() {
                    let row = rows.get((frame - 4) / 3).filter(|_| (frame - 4) % 3 == 0);
                    if let Some(row) = row {
                        // (The menu in front is drawn last.)
                        at = words.iter().rfind(|w| w.0.starts_with(row)).unwrap_or_else(|| panic!("{name}: no row {row}")).1;
                    }
                    events.push(egui::Event::PointerMoved(at));
                    for pressed in [true, false].into_iter().filter(|_| row.is_some()) {
                        events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                    }
                }
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))), events, ..Default::default() };
                let o = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::bg())).show(ctx, |ui| t.ui(ui, false));
                });
                tex.apply(&o.textures_delta);
                words = o
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
                        _ => None,
                    })
                    .collect();
                last = ctx.tessellate(o.shapes, o.pixels_per_point);
            }
            let img = crate::snapshot::rasterize(&last, &tex, w as usize, h as usize);
            crate::snapshot::save(&img, w as usize, h as usize, &std::path::Path::new(&out).join(name));
        };
        // Its row: below the root and the `Entities` row, one row (18) per entity before it.
        let row = egui::pos2(200.0, 123.0 + 18.0 * villager as f32);
        render(&mut t, "villager_menu.png", Some(row), &[]);
        render(&mut t, "villager_group.png", Some(row), &["Villager"]);
        render(&mut t, "villager_equipment.png", Some(row), &["Villager", "Equipment"]);
        // A slot's own menu: its item, removing it, and what the stack has (kept when the item
        // changes).
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Equip(crate::mob_edit::Slot::Head, Some(("minecraft:diamond_helmet".into(), 1)))));
        let ench = crate::enchant::EnchantEdit::Add("minecraft:protection".into());
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::EquipStack(crate::mob_edit::Slot::Head, crate::item_edit::StackEdit::Enchant(ench))));
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Equip(crate::mob_edit::Slot::Head, Some(("minecraft:iron_helmet".into(), 1)))));
        let mob = get_ref(&t.root.tag, &at).and_then(Tag::as_compound).unwrap();
        let head_stack = crate::mob_edit::slot_stack(mob, crate::mob_edit::Slot::Head, None).unwrap();
        assert_eq!(crate::enchant::read(head_stack).len(), 1, "{head_stack:?}");
        render(&mut t, "villager_slot.png", Some(row), &["Villager", "Equipment", "Head"]);
        render(&mut t, "villager_drops.png", Some(row), &["Villager", "Drops"]);
        render(&mut t, "villager_loot.png", Some(row), &["Villager", "Drops", "Loot"]);
        // Its status effects, and one effect's own menu.
        t.frame_start = Some(t.snap());
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Effect(crate::effects::EffectEdit::Add("speed".into()))));
        t.apply(Action::EditMob(at.clone(), crate::mob_edit::MobEdit::Effect(crate::effects::EffectEdit::Amplifier(0, 1))));
        render(&mut t, "villager_effects.png", Some(row), &["Villager", "Status Effects"]);
        render(&mut t, "villager_effect.png", Some(row), &["Villager", "Status Effects", "Speed"]);
        t.apply(Action::OpenTrades(at.clone()));
        render(&mut t, "villager_trades.png", None, &[]);
        // A sold stack's menu: its count, enchantments, name and the rest.
        render(&mut t, "villager_trade_menu.png", Some(egui::pos2(284.0, 134.0)), &[]);
    }
    #[test]
    fn a_large_chest_in_a_saved_chunk_opens_as_one() {
        let Ok(world) = std::env::var("MCTK_SNAPSHOT_WORLD") else { return };
        let r = mctk_anvil::Region::open(std::path::Path::new(&world).join("region").join("r.0.0.mca")).unwrap();
        let mut t = NbtTree::new(r.read_chunk(1, 0).unwrap().unwrap());
        let at = |t: &NbtTree, x: i64| {
            let l = t.root.tag.get("block_entities").and_then(Tag::as_list).unwrap();
            l.iter().position(|e| e.get("id").and_then(Tag::as_str) == Some("minecraft:chest") && e.get("x").and_then(Tag::as_i64) == Some(x)).expect("the chest")
        };
        let items = |i: usize| vec![Seg::Key("block_entities".into()), Seg::Index(i), Seg::Key("Items".into())];
        let (lone, right, left) = (at(&t, 18), at(&t, 19), at(&t, 20));
        for half in [right, left] {
            t.frame_start = Some(t.snap());
            t.apply(Action::OpenInventory(items(half)));
            let list = t.inventory.as_ref().map(|(l, _)| l.clone()).expect("open");
            assert_eq!((list, t.inventory_partner.clone()), (items(right), Some(items(left))), "the large chest, its right half first");
            t.inventory = None;
            t.inventory_partner = None;
        }
        t.apply(Action::OpenInventory(items(lone)));
        assert_eq!(t.inventory_partner, None, "a lone chest alone");
        // Marked in the tree: each half knows which it is and where the other is.
        let chest = |i: usize| vec![Seg::Key("block_entities".into()), Seg::Index(i)];
        let pairs = t.find_large_chests();
        assert_eq!((pairs.get(&chest(right)), pairs.get(&chest(left)), pairs.get(&chest(lone))), (Some(&(true, left)), Some(&(false, right)), None));
        // Drawn, for looking at (with MCTK_SNAPSHOT_OUT set).
        if let Ok(out) = std::env::var("MCTK_SNAPSHOT_OUT") {
            t.expanded.insert(path_key(&vec![Seg::Key("block_entities".into())]));
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut tex = crate::snapshot::Textures::default();
            let mut render = |t: &mut NbtTree, name: &str, click: Option<egui::Pos2>, hover: Option<egui::Pos2>| {
                let (w, h) = (640.0, 460.0);
                let mut last = Vec::new();
                for frame in 0..9 {
                    let mut events = Vec::new();
                    if let (Some(at), 2) = (click, frame) {
                        events.push(egui::Event::PointerMoved(at));
                        for pressed in [true, false] {
                            events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
                        }
                    }
                    // Then over a row of the menu, to open its sub-menu.
                    if let (Some(at), true) = (hover, frame >= 4) {
                        events.push(egui::Event::PointerMoved(at));
                    }
                    let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))), events, ..Default::default() };
                    let o = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::bg())).show(ctx, |ui| t.ui(ui, false));
                    });
                    tex.apply(&o.textures_delta);
                    last = ctx.tessellate(o.shapes, o.pixels_per_point);
                }
                let img = crate::snapshot::rasterize(&last, &tex, w as usize, h as usize);
                crate::snapshot::save(&img, w as usize, h as usize, &std::path::Path::new(&out).join(name));
            };
            t.inventory = None;
            t.inventory_partner = None;
            render(&mut t, "tree_chests.png", None, None);
            // The lone chest's menu: its name, typed straight in.
            render(&mut t, "tree_chest_menu.png", Some(egui::pos2(160.0, 123.0)), None);
            // The right half's diamonds: an attribute and a block it can break, then its menu.
            let stack = { let mut p = items(right); p.push(Seg::Index(0)); p };
            t.apply(Action::EditItem(stack.clone(), crate::item_edit::ItemEdit::Attribute(crate::item_edit::AttrEdit::Add("attack_damage".into()))));
            t.apply(Action::EditItem(stack.clone(), crate::item_edit::ItemEdit::Rule(crate::item_edit::Rule::Break, "minecraft:stone".into(), true)));
            t.apply(Action::SetName(stack.clone(), "Shiny".into()));
            t.expanded.insert(path_key(&chest(right)));
            t.expanded.insert(path_key(&items(right)));
            render(&mut t, "item_menu.png", Some(egui::pos2(110.0, 177.0)), None);
            render(&mut t, "item_menu_open.png", Some(egui::pos2(110.0, 177.0)), Some(egui::pos2(200.0, 276.0)));
            render(&mut t, "item_change.png", Some(egui::pos2(110.0, 177.0)), Some(egui::pos2(200.0, 276.0)));
            t.apply(Action::OpenInventory(items(left)));
            render(&mut t, "large_chest.png", None, None);
        }
    }
    #[test]
    fn two_chests_side_by_side_open_as_one_large_chest() {
        use crate::inventory::Edit;
        let prop = |ty: &str| {
            let mut p = Compound::new();
            p.insert("type".into(), Tag::String(ty.into()));
            p
        };
        let state = |name: &str, props: Option<Compound>| {
            let mut s = Compound::new();
            s.insert("Name".into(), Tag::String(name.into()));
            if let Some(p) = props {
                s.insert("Properties".into(), Tag::Compound(p));
            }
            Tag::Compound(s)
        };
        let palette = List::from_tags(TagType::Compound, vec![state("minecraft:air", None), state("minecraft:chest", Some(prop("right"))), state("minecraft:chest", Some(prop("left")))]).unwrap();
        let mut states = Compound::new();
        states.insert("palette".into(), Tag::List(palette));
        // Blocks 0 and 1 of the section: the right chest, then the left one (4 bits each, 16
        // to a long, the 4096 in 256 longs).
        let mut data = vec![0i64; 256];
        data[0] = 0x21;
        states.insert("data".into(), Tag::LongArray(data));
        let mut section = Compound::new();
        section.insert("Y".into(), Tag::Byte(0));
        section.insert("block_states".into(), Tag::Compound(states));
        let chest = |x: i32, item: &str| {
            let mut stack = Compound::new();
            stack.insert("id".into(), Tag::String(item.into()));
            stack.insert("count".into(), Tag::Int(1));
            stack.insert("Slot".into(), Tag::Byte(3));
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String("minecraft:chest".into()));
            c.insert("x".into(), Tag::Int(x));
            c.insert("y".into(), Tag::Int(0));
            c.insert("z".into(), Tag::Int(0));
            c.insert("Items".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(stack)]).unwrap()));
            Tag::Compound(c)
        };
        let mut root = Compound::new();
        root.insert("DataVersion".into(), Tag::Int(4325));
        root.insert("sections".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(section)]).unwrap()));
        // The left chest is listed first, to show that the right one still leads.
        root.insert("block_entities".into(), Tag::List(List::from_tags(TagType::Compound, vec![chest(1, "minecraft:stick"), chest(0, "minecraft:apple")]).unwrap()));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        let items = |i: usize| vec![Seg::Key("block_entities".into()), Seg::Index(i), Seg::Key("Items".into())];
        t.frame_start = Some(t.snap());
        t.apply(Action::OpenInventory(items(0)));
        let list = t.inventory.as_ref().map(|(l, _)| l.clone()).expect("open");
        assert_eq!(list, items(1), "the right chest (x=0) leads");
        assert_eq!(t.inventory_partner, Some(items(0)));
        let slots = t.inventory_slots(&list);
        let by = |slot: i8| slots.iter().find(|s| s.slot == slot).map(|s| s.id.clone());
        assert_eq!(by(3), Some("minecraft:apple".into()));
        assert_eq!(by(30), Some("minecraft:stick".into()));
        // Carry the apple into the left chest''s empty slot 31.
        let mut state = crate::inventory::State::default();
        t.frame_start = Some(t.snap());
        t.inventory_edit(&list, &slots, Edit::Move { from: 3, to: 31 }, &mut state);
        let slots = t.inventory_slots(&list);
        assert!(slots.iter().all(|s| s.slot != 3));
        assert_eq!(slots.iter().find(|s| s.slot == 31).map(|s| s.id.as_str()), Some("minecraft:apple"));
    }
    #[test]
    fn edits_are_marked_and_undone() {
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let a = vec![Seg::Key("a".into())];
        // An edit made in place marks the tag, and the mark remembers the old value.
        t.frame_start = Some(t.snap());
        *get_mut(&mut t.root.tag, &a).unwrap() = Tag::Int(5);
        t.apply(Action::ChangedAt(a.clone()));
        assert!(matches!(t.marks.list.as_slice(), [m] if m.kind == Kind::Edited));
        // Putting the old value back clears it again.
        t.frame_start = Some(t.snap());
        t.apply(Action::Restore(a.clone()));
        assert_eq!(t.root.tag.get("a"), Some(&Tag::Int(1)));
        assert!(t.marks.list.is_empty());
        // A tag that was only just added has nothing to undo until it is changed.
        t.frame_start = Some(t.snap());
        t.apply(Action::Add(vec![], TagType::Byte));
        let added = vec![Seg::Key("New byte".into())];
        assert!(t.is_fresh(&added));
        t.finish_rename(added, "named".into());
        let named = vec![Seg::Key("named".into())];
        assert!(t.is_fresh(&named));
        t.frame_start = Some(t.snap());
        t.apply(Action::Restore(named));
        assert!(t.root.tag.get("New byte").is_some() && t.root.tag.get("named").is_none());
        assert!(t.is_fresh(&vec![Seg::Key("New byte".into())]));
    }
    #[test]
    fn a_tag_can_redo_what_was_undone() {
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let a = vec![Seg::Key("a".into())];
        // Edit in place, undo it from the tag's menu, then redo it from there.
        t.frame_start = Some(t.snap());
        *get_mut(&mut t.root.tag, &a).unwrap() = Tag::Int(5);
        t.apply(Action::ChangedAt(a.clone()));
        t.frame_start = Some(t.snap());
        t.apply(Action::Restore(a.clone()));
        assert_eq!(t.root.tag.get("a"), Some(&Tag::Int(1)));
        t.frame_start = Some(t.snap());
        t.apply(Action::RedoAt(a.clone()));
        assert_eq!(t.root.tag.get("a"), Some(&Tag::Int(5)));
        assert!(t.marks.list.iter().any(|m| m.kind == Kind::Edited && m.path == a));
        // The toolbar's undo leaves a Redo on the tags it changed.
        t.frame_start = Some(t.snap());
        t.apply(Action::Snapshot);
        *get_mut(&mut t.root.tag, &a).unwrap() = Tag::Int(9);
        t.apply(Action::ChangedAt(a.clone()));
        t.undo();
        assert_eq!(t.root.tag.get("a"), Some(&Tag::Int(5)));
        assert!(t.undone.iter().any(|u| *u.path() == a));
    }
    #[test]
    fn undoing_everything_leaves_nothing_changed() {
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let a = vec![Seg::Key("a".into())];
        t.frame_start = Some(t.snap());
        t.apply(Action::Snapshot);
        *get_mut(&mut t.root.tag, &a).unwrap() = Tag::Int(2);
        t.apply(Action::ChangedAt(a));
        assert!(t.dirty);
        t.undo();
        assert!(!t.dirty, "back at the opened state");
        t.redo();
        assert!(t.dirty);
        // After a save, undoing past it is a change again, and coming back is not.
        t.mark_saved();
        assert!(!t.dirty);
        t.undo();
        assert!(t.dirty);
        t.redo();
        assert!(!t.dirty);
    }
    /// Delete goes to what is being typed in, or to the dialog that is up, not to the tag selected behind it.
    #[test]
    fn delete_is_not_for_the_tag_while_something_else_is_written() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound([("a".to_string(), Tag::Int(1))].into()) });
        t.selected = Some(vec![Seg::Key("a".into())]);
        let key = || egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let mut name = String::from("world");
        let mut deletes = |other: usize| {
            // (The first frames bring up what the key goes to.)
            for frame in 0..4 {
                let input = egui::RawInput { events: (frame == 3).then(key).into_iter().collect(), ..Default::default() };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, false));
                    if other == 1 {
                        egui::Window::new("name").show(ctx, |ui| ui.text_edit_singleline(&mut name).request_focus());
                    } else if other == 2 {
                        egui::Modal::new(Id::new("dialog")).show(ctx, |ui| ui.label("?"));
                    } else {
                        ctx.memory_mut(|m| m.focused().map(|id| m.surrender_focus(id)));
                    }
                });
            }
            t.dirty
        };
        assert!(!deletes(1) && !deletes(2) && deletes(0));
    }

    /// Another name being written for a tag is taken in when the World Explorer shows something else.
    #[test]
    fn a_name_being_written_is_kept_when_something_else_is_shown() {
        let sign = |x: i32| Tag::Compound([("id", Tag::String("minecraft:sign".into())), ("x", Tag::Int(x)), ("y", Tag::Int(64)), ("z", Tag::Int(0))].map(|(k, v)| (k.to_string(), v)).into());
        let list = Tag::List(List::from_tags(TagType::Compound, vec![sign(1), sign(2)]).unwrap());
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound([("block_entities".to_string(), list)].into()) });
        t.rename = Some((vec![Seg::Key("block_entities".into()), Seg::Index(0), Seg::Key("x".into())], "xx".into()));
        assert!(t.reveal_block_entity([2, 64, 0]) && t.rename.is_none());
        let first = t.root.tag.get("block_entities").and_then(Tag::as_list).and_then(|l| l.get(0).cloned()).unwrap();
        assert!(first.get("xx").is_some() && first.get("x").is_none());
    }

    #[test]
    fn what_gets_into_a_number_box() {
        use egui::Event::{Paste, Text};
        for (floating, mut e, want) in [
            (true, Text(",".into()), Text(",".into())),
            (true, Paste("12,75 m".into()), Paste("12.75".into())),
            (true, Paste("1,234.5".into()), Paste("1234.5".into())),
            (true, Paste("12.75,".into()), Paste("12.75".into())),
            (false, Paste("\u{2212}1,000.".into()), Paste("\u{2212}1000".into())),
            (false, Paste("64.0,".into()), Paste("64".into())),
        ] {
            assert!(of_a_number(&mut e, floating) && e == want, "{e:?}");
        }
        assert!(!of_a_number(&mut Text(",".into()), false) && of_a_number(&mut egui::Event::PointerGone, false));
    }

    /// A box that was entered and left as it was is no change. What is typed in it is one step to undo, and another one after a
    /// save or an undo: it would not count as changed otherwise.
    #[test]
    fn a_box_counts_once_something_is_typed_in_it() {
        let mut c = Compound::new();
        c.insert("a".into(), Tag::Int(1));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
        let a = vec![Seg::Key("a".into())];
        let put = |t: &mut NbtTree, n: i32| {
            t.frame_start = Some(t.snap());
            *get_mut(&mut t.root.tag, &a).unwrap() = Tag::Int(n);
            t.apply(Action::ChangedAt(a.clone()));
        };
        let is = |t: &NbtTree, n: i64, dirty: bool, steps: usize| assert_eq!((t.root.tag.get("a").and_then(Tag::as_i64), t.dirty, t.undo.len()), (Some(n), dirty, steps));
        t.apply_open(Action::Snapshot);
        is(&t, 1, false, 0);
        put(&mut t, 2);
        put(&mut t, 25);
        is(&t, 25, true, 1);
        t.mark_saved();
        put(&mut t, 250);
        is(&t, 250, true, 2);
        t.undo();
        is(&t, 25, false, 1);
        put(&mut t, 3);
        is(&t, 3, true, 2);
        t.undo();
        is(&t, 25, false, 1);
    }

    /// An edit made after undoing past the save, or past the World Explorer's changes, makes another document: it counts as
    /// changed, and by this tab, however many steps there are (it would be let go without a word otherwise).
    #[test]
    fn an_edit_after_undoing_is_not_taken_for_what_was_there_before() {
        let root = |n: i32| {
            let mut c = Compound::new();
            c.insert("a".into(), Tag::Int(n));
            NamedTag { name: String::new(), tag: Tag::Compound(c) }
        };
        let set = |t: &mut NbtTree, n: i32| t.apply_open(Action::SetValues(vec![(vec![Seg::Key("a".into())], Tag::Int(n))], String::new()));
        let mut t = NbtTree::new(root(1));
        set(&mut t, 2);
        t.mark_saved();
        t.undo();
        set(&mut t, 3);
        set(&mut t, 4);
        t.undo();
        assert_eq!(t.root.tag, root(3).tag);
        assert!(t.dirty, "3 was never saved");
        // What the World Explorer changed, undone here and something else set.
        let mut t = NbtTree::new(root(1));
        t.adopt(root(2));
        assert!(t.only_adopted());
        t.undo();
        set(&mut t, 3);
        assert!(t.dirty && !t.only_adopted(), "3 was set here");
        // Saved with a change of its own, then that one undone: not what the explorer still holds.
        let mut t = NbtTree::new(root(1));
        t.adopt(root(2));
        set(&mut t, 3);
        t.mark_saved();
        t.undo();
        assert!(t.dirty && !t.only_adopted());
    }
    /// "Locate in Explorer" names the dimension of a player's file as the map does, whichever way the file has it.
    #[test]
    fn a_players_dimension_is_named_as_the_map_names_it() {
        for (key, tag, want) in [
            ("Dimension", Tag::String("minecraft:the_nether".into()), Some("minecraft:the_nether")),
            ("Dimension", Tag::Int(-1), Some("minecraft:the_nether")),
            ("Dimension", Tag::Int(0), Some("minecraft:overworld")),
            ("DimensionId", Tag::Int(2), Some("minecraft:the_end")),
            ("Score", Tag::Int(2), None),
        ] {
            let mut c = Compound::new();
            c.insert(key.into(), tag);
            let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(c) });
            t.apply_open(Action::Locate([1.0, 2.0, 3.0]));
            assert_eq!(t.locate_request, Some((want.map(str::to_string), [1.0, 2.0, 3.0])), "{key}");
        }
    }
    #[test]
    fn hints_read_naturally() {
        assert_eq!(
            hint("GameType", &Tag::Int(1)),
            Some(("Creative".into(), true))
        );
        assert_eq!(
            hint("Time", &Tag::Long(823)),
            Some(("41 seconds".into(), false))
        );
        // The value shown as "October 29, 2026, 03:36AM" for the sample world.
        assert_eq!(date(1_793_245_010_889), "October 29, 2026, 03:36AM");
    }

    /// A Java mob standing at a place, with an identity when given one.
    fn mob(id: &str, at: [f64; 3], who: Option<i32>) -> Compound {
        let mut c = Compound::new();
        c.insert("id".into(), Tag::String(format!("minecraft:{id}")));
        c.insert("Pos".into(), Tag::List(List::from_tags(TagType::Double, at.map(Tag::Double).to_vec()).unwrap()));
        c.insert("Rotation".into(), Tag::List(List::from_tags(TagType::Float, vec![Tag::Float(30.0), Tag::Float(0.0)]).unwrap()));
        if let Some(n) = who {
            c.insert("UUID".into(), Tag::IntArray(vec![n, -n, n + 2, n - 100]));
        }
        c
    }

    /// The tags of a chunk holding these entities, in its own list or (`level`: Java before 1.17, and the console games)
    /// in its `Level`.
    fn chunk_tags(list: Vec<Compound>, level: bool, version: Option<i32>) -> NamedTag {
        let list = Tag::List(List::from_tags(TagType::Compound, list.into_iter().map(Tag::Compound).collect()).unwrap());
        let mut root = Compound::new();
        if let Some(v) = version {
            root.insert("DataVersion".into(), Tag::Int(v));
        }
        if level {
            let mut l = Compound::new();
            l.insert("Entities".into(), list);
            root.insert("Level".into(), Tag::Compound(l));
        } else {
            root.insert("Entities".into(), list);
        }
        NamedTag { name: String::new(), tag: Tag::Compound(root) }
    }

    /// Where the entity `i` of such a chunk is.
    fn entity_path(level: bool, i: usize) -> TagPath {
        let mut p = if level { vec![Seg::Key("Level".into())] } else { vec![] };
        p.extend([Seg::Key("Entities".into()), Seg::Index(i)]);
        p
    }

    /// "Edit Mob" of the World Explorer: the mob it was asked for is the one selected, unfolded and scrolled to, also when
    /// another of its kind stands in the very same place, or right beside it.
    #[test]
    fn a_mob_is_found_among_others_of_its_kind() {
        let (here, beside) = ([10.5, 64.0, 10.5], [10.6, 64.0, 10.5]);
        let list = vec![mob("pig", here, Some(1)), mob("pig", here, Some(20)), mob("pig", beside, None), mob("cow", beside, None)];
        for level in [false, true] {
            let mut saved = list.clone();
            if level {
                // Before 1.16 an identity is two numbers.
                for c in &mut saved {
                    if let Some(Tag::IntArray(u)) = c.shift_remove("UUID") {
                        let half = |a: i32, b: i32| Tag::Long((i64::from(a) << 32) | i64::from(b as u32));
                        c.insert("UUIDMost".into(), half(u[0], u[1]));
                        c.insert("UUIDLeast".into(), half(u[2], u[3]));
                    }
                }
            }
            let mut t = NbtTree::new(chunk_tags(saved, level, Some(if level { 1343 } else { 4189 })));
            for (i, who) in list.iter().enumerate() {
                let at = crate::edit::tools::entity_pos(who).unwrap();
                assert!(t.reveal_entity(Some(who), at, &[]), "{i} found");
                let path = entity_path(level, i);
                assert_eq!(t.selected.as_ref(), Some(&path), "the one asked for");
                assert_eq!(t.marked, vec![path.clone()], "and no other");
                assert_eq!(t.scroll_to.as_ref(), Some(&path));
                assert!((0..=path.len()).all(|d| t.expanded.contains(&path_key(&path[..d].to_vec()))), "the way to it is unfolded");
                assert_eq!(t.selected_entity(), Some(path));
            }
            // One that is not here is not mistaken for another.
            let gone = [3.5, 64.0, 3.5];
            assert!(!t.reveal_entity(Some(&mob("pig", gone, Some(7))), gone, &[]));
            // A tag inside it is still that mob's: its options stay above the tree.
            let mut inside = entity_path(level, 1);
            inside.push(Seg::Key("Rotation".into()));
            t.selected = Some(inside);
            assert_eq!(t.selected_entity(), Some(entity_path(level, 1)));
        }
    }

    /// A rider is found through its mount (by its seats when it is saved without an identity), as deep as they are
    /// stacked, and has the same options as a mob that stands in the world.
    #[test]
    fn a_rider_is_found_on_its_mount() {
        let at = [10.5, 64.0, 10.5];
        let riders = |list: Vec<Compound>| Tag::List(List::from_tags(TagType::Compound, list.into_iter().map(Tag::Compound).collect()).unwrap());
        // (Saved with nothing but its kind, as riders once were put on a mob here.)
        let mut zombie = Compound::new();
        zombie.insert("id".into(), Tag::String("minecraft:zombie".into()));
        zombie.insert("Passengers".into(), riders(vec![mob("chicken", at, Some(40))]));
        let mut horse = mob("horse", at, Some(1));
        horse.insert("Passengers".into(), riders(vec![zombie.clone()]));
        let mut t = NbtTree::new(chunk_tags(vec![mob("zombie", at, Some(5)), horse], false, Some(4189)));
        let seat = |mut p: TagPath| {
            p.extend([Seg::Key("Passengers".into()), Seg::Index(0)]);
            p
        };
        // (The first entity in the place is a zombie: it has no such seat, the horse does.)
        let on_horse = seat(entity_path(false, 1));
        assert!(t.reveal_entity(Some(&zombie), at, &[0]));
        assert_eq!(t.selected_entity(), Some(on_horse.clone()));
        assert!(t.reveal_entity(Some(&mob("chicken", [10.5, 65.2, 10.5], Some(40))), at, &[0, 0]));
        assert_eq!(t.selected_entity(), Some(seat(on_horse.clone())));
        let rider = get_ref(&t.root.tag, &on_horse).and_then(Tag::as_compound).unwrap();
        assert_eq!(thing_of(&as_entity(rider, &on_horse)).map(|t| t.1).as_deref(), Some("Zombie"), "it is called what it is");
        let menu = mob_menu(&as_entity(rider, &on_horse), false, Some(4189)).expect("its options");
        assert!(menu.retype && !menu.equipment.is_empty() && menu.effects.is_some() && menu.yaw.is_some());
        // Before 1.9 the rider holds its mount.
        let mut skeleton = mob("skeleton", at, Some(60));
        skeleton.insert("Riding".into(), Tag::Compound(mob("spider", at, Some(70))));
        let mut t = NbtTree::new(chunk_tags(vec![skeleton], true, None));
        assert!(t.reveal_entity(Some(&mob("spider", at, Some(70))), at, &[]));
        let mut mount = entity_path(true, 0);
        mount.push(Seg::Key("Riding".into()));
        assert_eq!(t.selected_entity(), Some(mount));
    }

    /// The World Explorer shows every edition's mobs in Java's form: one of them is found again in its own edition's
    /// chunk, beside another in the same place, and its options are there.
    #[test]
    fn a_mob_is_found_in_every_editions_chunk() {
        let at = [10.5, 64.0, 10.5];
        let whole = |id: &str, who: i32| {
            let mut c = mob(id, at, Some(who));
            crate::edit::tools::mob_defaults(&mut c, None);
            c
        };
        let pigs = [whole("pig", 5), whole("pig", 6)];
        // Bedrock.
        let saved: Vec<Compound> = pigs.iter().zip([5u32, 6]).map(|(p, n)| mctk_convert::single::entity_for_bedrock(p, n).expect("a Bedrock pig")).collect();
        let mut t = NbtTree::new(chunk_tags(saved.clone(), false, None));
        for (i, s) in saved.iter().enumerate() {
            let shown = mctk_convert::view::bedrock_actor(s).expect("shown");
            assert!(t.reveal_entity(Some(&shown), at, &[]), "Bedrock: found");
            assert_eq!(t.selected_entity(), Some(entity_path(false, i)), "Bedrock: the right one");
            let menu = mob_menu(s, false, None).expect("its options");
            assert!(menu.retype && !menu.equipment.is_empty() && menu.effects.is_some());
        }
        // The console games, with their old names and with the newer ones.
        for current in [false, true] {
            let saved: Vec<Compound> = pigs.iter().map(|p| mctk_convert::single::entity_for_console(p, current).expect("a console pig")).collect();
            let mut root = chunk_tags(saved, true, None);
            if let Some(level) = root.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut) {
                level.insert("xPos".into(), Tag::Int(0));
                level.insert("zPos".into(), Tag::Int(0));
                level.insert("Blocks".into(), Tag::ByteArray(vec![0; 65536]));
                for k in ["Data", "SkyLight", "BlockLight"] {
                    level.insert(k.into(), Tag::ByteArray(vec![0; 32768]));
                }
            }
            let shown = mctk_convert::view::console_chunk(&mctk_console::ConsoleChunk::from_nbt(root.clone()).unwrap(), 0).expect("shown").1;
            assert_eq!(shown.len(), 2);
            let mut t = NbtTree::new(root);
            for (i, s) in shown.iter().enumerate() {
                let s = s.as_compound().unwrap();
                assert!(t.reveal_entity(Some(s), crate::edit::tools::entity_pos(s).unwrap(), &[]), "console: found");
                assert_eq!(t.selected_entity(), Some(entity_path(true, i)), "console: the right one (newer names: {current})");
                let c = get_ref(&t.root.tag, &entity_path(true, i)).and_then(Tag::as_compound).unwrap();
                let menu = mob_menu(c, false, None).expect("its options");
                assert!(menu.retype && !menu.equipment.is_empty() && menu.effects.is_some());
            }
        }
    }

    /// The console games (and old Java) save an empty list as one of bytes: a mob the World Explorer put in a chunk that
    /// had none is in the chunk's tab all the same (saving the tab would lose it otherwise), and is undone as one step.
    #[test]
    fn a_mob_put_in_a_chunk_without_any_is_in_its_tab() {
        let at = [10.5, 64.0, 10.5];
        let stand = mob("armor_stand", at, Some(1));
        for level in [false, true] {
            let list = entity_path(level, 0)[..if level { 2 } else { 1 }].to_vec();
            let mut saved = chunk_tags(Vec::new(), level, None);
            *get_mut(&mut saved.tag, &list).unwrap() = Tag::List(List::new(TagType::Byte));
            let mut t = NbtTree::new(saved.clone());
            t.adopt(chunk_tags(vec![stand.clone()], level, None));
            assert!(t.reveal_entity(Some(&stand), at, &[]), "it is there");
            assert_eq!(t.selected_entity(), Some(entity_path(level, 0)));
            assert_eq!(get_ref(&t.root.tag, &entity_path(level, 0)), Some(&Tag::Compound(stand.clone())));
            t.undo();
            assert_eq!(t.root.tag, saved.tag, "as it was saved");
        }
    }

    /// A mob the World Explorer changed is in the tree as it was too, marked deleted, when the change moved it in the
    /// list: the one opened is the one that stays.
    #[test]
    fn a_mob_changed_in_the_explorer_is_found_as_it_is_now() {
        let at = [10.5, 64.0, 10.5];
        let (pig, cow) = (mob("pig", at, Some(1)), mob("cow", at, Some(20)));
        let mut t = NbtTree::new(chunk_tags(vec![pig.clone(), cow.clone()], false, Some(4189)));
        // (The tools take a mob out and put it back changed, at the end.)
        let mut turned = pig.clone();
        crate::edit::tools::set_yaw(&mut turned, 90.0);
        t.adopt(chunk_tags(vec![cow, turned.clone()], false, Some(4189)));
        assert!(t.reveal_entity(Some(&turned), at, &[]));
        let path = t.selected_entity().expect("it is there");
        assert!(!t.under_gone(&path));
        let found = get_ref(&t.root.tag, &path).and_then(Tag::as_compound).unwrap();
        assert_eq!(found.get("Rotation"), turned.get("Rotation"), "as it is now");
        // An item frame that is a block (Bedrock) is found by its place.
        let mut root = Compound::new();
        let frame = |x: i32| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String("ItemFrame".into()));
            for (k, v) in [("x", x), ("y", 64), ("z", 3)] {
                c.insert(k.into(), Tag::Int(v));
            }
            Tag::Compound(c)
        };
        root.insert("BlockEntities".into(), Tag::List(List::from_tags(TagType::Compound, vec![frame(1), frame(2)]).unwrap()));
        let mut t = NbtTree::new(NamedTag { name: String::new(), tag: Tag::Compound(root) });
        assert!(t.reveal_block_entity([2, 64, 3]));
        assert_eq!(t.selected, Some(vec![Seg::Key("BlockEntities".into()), Seg::Index(1)]));
        assert!(!t.reveal_block_entity([9, 64, 3]));
    }

    /// Every option of a mob, an armor stand and an item frame makes the change the World Explorer's tools make, as one
    /// step that Undo takes back, and the entity stays selected through it.
    #[test]
    fn options_change_an_entity_as_the_explorer_does() {
        use crate::mob_edit::{MobEdit, Slot};
        let at = [10.5, 64.0, 10.5];
        let mut zombie = mob("zombie", at, Some(1));
        crate::edit::tools::mob_defaults(&mut zombie, Some(3700));
        let mut frame = mob("item_frame", at, Some(9));
        frame.insert("Item".into(), Tag::Compound(crate::mob_edit::make_stack(crate::mob_edit::StackForm::Counted, "minecraft:map", 1)));
        let (stand, raft) = (mob("armor_stand", at, Some(5)), mob("oak_boat", at, Some(13)));
        let list = vec![zombie, stand, frame, raft];
        let changes: Vec<(usize, EntityChange)> = vec![
            (0, EntityChange::Yaw(270.0)),
            (0, EntityChange::Retype("minecraft:parrot".into())),
            (0, EntityChange::Mob(MobEdit::NoAi(true))),
            (0, EntityChange::Mob(MobEdit::Invulnerable(true))),
            (0, EntityChange::Mob(MobEdit::Gravity(false))),
            (0, EntityChange::Mob(MobEdit::Equip(Slot::Head, Some(("minecraft:iron_helmet".into(), 1))))),
            (0, EntityChange::Mob(MobEdit::Effect(crate::effects::EffectEdit::Add("speed".into())))),
            (1, EntityChange::Yaw(180.0)),
            (1, EntityChange::Mob(MobEdit::Invisible(true))),
            (1, EntityChange::Flag("Small".into(), true)),
            (1, EntityChange::Flag("ShowArms".into(), true)),
            (1, EntityChange::Flag("NoBasePlate".into(), true)),
            (1, EntityChange::StandPose("Waving".into())),
            (1, EntityChange::StandNumber(5)),
            (1, EntityChange::Mob(MobEdit::Equip(Slot::Chest, Some(("minecraft:elytra".into(), 1))))),
            (2, EntityChange::FrameItem(Some("minecraft:clock".into()))),
            (2, EntityChange::FrameTurn),
            (2, EntityChange::FrameItem(None)),
            (2, EntityChange::Flag("Fixed".into(), true)),
            (2, EntityChange::Mob(MobEdit::Invisible(true))),
            (3, EntityChange::Yaw(90.0)),
        ];
        for (i, change) in changes {
            let mut t = NbtTree::new(chunk_tags(list.clone(), false, Some(3700)));
            assert!(t.reveal_entity(Some(&list[i]), at, &[]));
            let path = t.selected_entity().unwrap();
            t.apply_open(Action::ChangeEntity(path.clone(), change.clone()));
            let mut want = list[i].clone();
            crate::edit::tools::apply_change(&mut want, &change, Some(3700));
            assert_ne!(want, list[i], "{change:?} changes it");
            assert_eq!(get_ref(&t.root.tag, &path), Some(&Tag::Compound(want)), "{change:?}: the same data");
            assert_eq!((t.undo.len(), t.dirty), (1, true), "{change:?}: one step");
            assert_eq!(t.selected_entity(), Some(path.clone()), "{change:?}: still selected");
            t.undo();
            assert_eq!(get_ref(&t.root.tag, &path), Some(&Tag::Compound(list[i].clone())), "{change:?}: undone");
            assert_eq!(t.selected_entity(), Some(path), "{change:?}: and still selected");
        }
    }

    /// What each kind of entity is offered: all that the World Explorer's own menu had for it before.
    #[test]
    fn the_options_fit_the_entity() {
        let at = [10.5, 64.0, 10.5];
        let menu = |c: &Compound, dv: Option<i64>| mob_menu(c, false, dv).expect("its options");
        // A villager: its trades, its pockets, its job.
        let mut villager = mob("villager", at, Some(1));
        crate::edit::tools::mob_defaults(&mut villager, Some(3700));
        villager.insert("Inventory".into(), Tag::List(List::new(TagType::Compound)));
        let m = menu(&villager, Some(3700));
        assert!(m.trades && m.inventory == Some("Inventory") && m.profession.is_some() && m.retype && m.name.is_some());
        // A mob saved with next to nothing (another tool's) has the options of a whole one.
        let m = menu(&mob("cow", at, None), Some(3700));
        assert!(m.no_ai.is_some() && !m.equipment.is_empty() && m.effects.is_some() && m.retype);
        // An armor stand: what it wears, its parts and its pose; not another kind of mob, and what it wears is no inventory.
        let mut stand = mob("armor_stand", at, None);
        crate::edit::tools::apply_change(&mut stand, &EntityChange::StandPose("Waving".into()), Some(3700));
        crate::edit::tools::apply_change(&mut stand, &EntityChange::Flag("Small".into(), true), Some(3700));
        let m = menu(&stand, Some(3700));
        let s = m.stand.as_ref().expect("a stand's own");
        assert_eq!((s.numbered, s.pose, s.flags), (false, Some("Waving"), [true, false, false]));
        assert!(!m.retype && m.inventory.is_none() && !m.equipment.is_empty() && m.invisible == Some(false));
        // Bedrock's numbers its poses, and keeps no parts.
        let bedrock = mctk_convert::single::entity_for_bedrock(&stand, 7).expect("a Bedrock stand");
        let m = menu(&bedrock, None);
        assert!(m.stand.as_ref().is_some_and(|s| s.numbered) && m.invisible.is_none());
        // An item frame: its item; fixed and invisible only since Java 1.16.
        let frame = mob("item_frame", at, None);
        let m = menu(&frame, Some(3700));
        assert!(m.frame.as_ref().is_some_and(|f| f.item.is_none() && f.fixed == Some(false)) && m.invisible == Some(false) && !m.retype && m.equipment.is_empty());
        let m = menu(&frame, Some(1343));
        assert!(m.frame.is_some_and(|f| f.fixed.is_none()) && m.invisible.is_none());
        // A boat and a minecart turn, but are no mobs; the minecart's chest opens.
        let mut cart = mob("chest_minecart", at, None);
        cart.insert("Items".into(), Tag::List(List::new(TagType::Compound)));
        let m = menu(&cart, Some(3700));
        assert!(m.inventory == Some("Items") && !m.retype && m.yaw == Some(30.0) && m.effects.is_none());
        assert!(!menu(&mob("oak_boat", at, None), Some(3700)).retype);
        // Anything else has none.
        assert!(mob_menu(&Compound::new(), false, Some(3700)).is_none());
    }

    /// A villager's pockets are a list with no slots: what is put in goes to the end, two swapped trade places, and none
    /// is given a `Slot` the game does not save there.
    #[test]
    fn a_mobs_own_inventory_is_edited_without_slots() {
        use crate::inventory::Edit;
        let stack = |id: &str, n: i32| {
            let mut c = Compound::new();
            c.insert("id".into(), Tag::String(format!("minecraft:{id}")));
            c.insert("count".into(), Tag::Int(n));
            Tag::Compound(c)
        };
        let mut villager = mob("villager", [10.5, 64.0, 10.5], Some(1));
        villager.insert("Inventory".into(), Tag::List(List::from_tags(TagType::Compound, vec![stack("bread", 3), stack("wheat", 5)]).unwrap()));
        let mut t = NbtTree::new(chunk_tags(vec![villager], false, Some(4189)));
        let mut list = entity_path(false, 0);
        list.push(Seg::Key("Inventory".into()));
        assert_eq!(t.container_kind(&list), crate::inventory::Kind::Pockets);
        let held = |t: &NbtTree| -> Vec<(String, i64, bool)> {
            get_ref(&t.root.tag, &list).and_then(Tag::as_list).unwrap().iter().map(|s| (s.get("id").and_then(Tag::as_str).unwrap().to_string(), s.get("count").and_then(Tag::as_i64).unwrap_or(0), s.get("Slot").is_some())).collect()
        };
        let edit = |t: &mut NbtTree, e: Edit| {
            let slots = t.inventory_slots(&list);
            t.frame_start = Some(t.snap());
            t.inventory_edit(&list, &slots, e, &mut crate::inventory::State::default());
        };
        assert_eq!(t.inventory_slots(&list).iter().map(|s| s.slot).collect::<Vec<_>>(), [0, 1]);
        edit(&mut t, Edit::Swap(0, 1));
        assert_eq!(held(&t), [("minecraft:wheat".to_string(), 5, false), ("minecraft:bread".to_string(), 3, false)], "swapped");
        edit(&mut t, Edit::Add { slot: 6, id: "minecraft:carrot".into(), count: 2 });
        assert_eq!(held(&t).last(), Some(&("minecraft:carrot".to_string(), 2, false)), "added at the end");
    }
}
