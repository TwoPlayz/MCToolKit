//! The game's formatted text: signs' lines and books' pages. A line is kept here as a plain
//! string with the game's own formatting codes (a `§` and a letter or digit: `§c` is red, `§l`
//! bold, `§k` the scrambled text that animates in the game, `§r` back to plain), which is how a
//! person types it; it is read from and written to the text components each edition stores.

use mctk_nbt::{Compound, List, Tag, TagType};
use serde_json::{Map, Value};

/// The 16 colors the codes `§0` to `§f` give: the code, the name text components use and the color.
pub const COLORS: [(char, &str, u32); 16] = [
    ('0', "black", 0x000000),
    ('1', "dark_blue", 0x0000AA),
    ('2', "dark_green", 0x00AA00),
    ('3', "dark_aqua", 0x00AAAA),
    ('4', "dark_red", 0xAA0000),
    ('5', "dark_purple", 0xAA00AA),
    ('6', "gold", 0xFFAA00),
    ('7', "gray", 0xAAAAAA),
    ('8', "dark_gray", 0x555555),
    ('9', "blue", 0x5555FF),
    ('a', "green", 0x55FF55),
    ('b', "aqua", 0x55FFFF),
    ('c', "red", 0xFF5555),
    ('d', "light_purple", 0xFF55FF),
    ('e', "yellow", 0xFFFF55),
    ('f', "white", 0xFFFFFF),
];

pub fn rgb(c: u32) -> [f32; 3] {
    [(c >> 16) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}

/// A color by a text component's name (`red`) or hex (`#FF8800`).
pub fn named_color(name: &str) -> Option<[f32; 3]> {
    if let Some(hex) = name.strip_prefix('#') {
        return u32::from_str_radix(hex, 16).ok().map(rgb);
    }
    COLORS.iter().find(|(_, n, _)| *n == name).map(|(_, _, c)| rgb(*c))
}

/// A stretch of text in one style. No color: the sign's or the book's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub rgb: Option<[f32; 3]>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub scrambled: bool,
}

#[derive(Clone, Default)]
struct Style {
    rgb: Option<[f32; 3]>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    scrambled: bool,
}

fn push(out: &mut Vec<Run>, text: &mut String, s: &Style) {
    if !text.is_empty() {
        out.push(Run { text: std::mem::take(text), rgb: s.rgb, bold: s.bold, italic: s.italic, underline: s.underline, strike: s.strike, scrambled: s.scrambled });
    }
}

/// Text with formatting codes as stretches in one style each, starting from `base`.
fn coded_runs(s: &str, base: &Style, out: &mut Vec<Run>) {
    let mut style = base.clone();
    let mut text = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '§' {
            text.push(c);
            continue;
        }
        let Some(code) = chars.next() else { break };
        push(out, &mut text, &style);
        let code = code.to_ascii_lowercase();
        if let Some((_, _, col)) = COLORS.iter().find(|(k, _, _)| *k == code) {
            // A color ends the styles before it, as in the game.
            style = Style { rgb: Some(rgb(*col)), ..Style::default() };
        } else {
            match code {
                'l' => style.bold = true,
                'o' => style.italic = true,
                'n' => style.underline = true,
                'm' => style.strike = true,
                'k' => style.scrambled = true,
                'r' => style = base.clone(),
                _ => {}
            }
        }
    }
    push(out, &mut text, &style);
}

/// A line typed with formatting codes, as stretches.
pub fn runs_coded(s: &str) -> Vec<Run> {
    let mut out = Vec::new();
    coded_runs(s, &Style::default(), &mut out);
    out
}

fn tag_value(t: &Tag) -> Value {
    match t {
        Tag::String(s) => Value::String(s.clone()),
        Tag::Byte(b) => Value::Bool(*b != 0),
        Tag::List(l) => Value::Array(l.iter().map(tag_value).collect()),
        Tag::Compound(c) => {
            // (`{"": "text"}` wraps a bare string in a list of components.)
            if c.len() == 1 {
                if let Some(Tag::String(s)) = c.get("") {
                    return Value::String(s.clone());
                }
            }
            let mut m = Map::new();
            for (k, v) in c {
                m.insert(k.clone(), tag_value(v));
            }
            Value::Object(m)
        }
        _ => Value::Null,
    }
}

/// A text stored as a string: JSON (`{"text":"Hi"}`, `"Hi"`, `["a","b"]`) or just the words.
fn string_value(s: &str) -> Value {
    let t = s.trim_start();
    if t.starts_with('{') || t.starts_with('"') || t.starts_with('[') {
        if let Ok(v) = serde_json::from_str::<Value>(s) {
            return v;
        }
    }
    Value::String(s.to_string())
}

fn value_of(t: &Tag) -> Value {
    match t {
        Tag::String(s) => string_value(s),
        other => tag_value(other),
    }
}

fn flag(o: &Map<String, Value>, k: &str, was: bool) -> bool {
    match o.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => was,
    }
}

fn walk(v: &Value, parent: &Style, out: &mut Vec<Run>) {
    match v {
        Value::String(s) => coded_runs(s, parent, out),
        Value::Array(a) => {
            for e in a {
                walk(e, parent, out);
            }
        }
        Value::Object(o) => {
            let mut s = parent.clone();
            if let Some(Value::String(c)) = o.get("color") {
                s.rgb = named_color(c).or(s.rgb);
            }
            s.bold = flag(o, "bold", s.bold);
            s.italic = flag(o, "italic", s.italic);
            s.underline = flag(o, "underlined", s.underline);
            s.strike = flag(o, "strikethrough", s.strike);
            s.scrambled = flag(o, "obfuscated", s.scrambled);
            if let Some(Value::String(t)) = o.get("text") {
                coded_runs(t, &s, out);
            }
            if let Some(Value::Array(extra)) = o.get("extra") {
                for e in extra {
                    walk(e, &s, out);
                }
            }
        }
        Value::Number(n) => coded_runs(&n.to_string(), parent, out),
        _ => {}
    }
}

/// A saved text (in any of the ways the editions store it) as stretches.
pub fn runs(t: &Tag) -> Vec<Run> {
    let mut out = Vec::new();
    walk(&value_of(t), &Style::default(), &mut out);
    out
}

/// A saved text as a line with formatting codes, to be edited.
pub fn coded(t: &Tag) -> String {
    let mut out = String::new();
    for r in runs(t) {
        let col = r.rgb.and_then(|c| COLORS.iter().find(|(_, _, k)| rgb(*k) == c));
        out.push_str("§r");
        if let Some((code, _, _)) = col {
            out.push('§');
            out.push(*code);
        }
        for (on, code) in [(r.bold, 'l'), (r.italic, 'o'), (r.underline, 'n'), (r.strike, 'm'), (r.scrambled, 'k')] {
            if on {
                out.push('§');
                out.push(code);
            }
        }
        out.push_str(&r.text);
    }
    // (The resets in front of a line that begins plain say nothing.)
    let mut s = out.as_str();
    while let Some(rest) = s.strip_prefix("§r") {
        s = rest;
    }
    s.to_string()
}

/// The glyph widths (pixels) of the game's default font that are not 5; each letter then takes
/// one more pixel to its right.
fn glyph_width(c: char) -> u32 {
    match c {
        ' ' => 3,
        '!' | '\'' | ',' | '.' | ':' | ';' | 'i' | '|' => 1,
        '"' | '(' | ')' | '*' | 'I' | 't' | '{' | '}' => 3,
        '<' | '>' | 'f' | 'k' => 4,
        '@' | '~' => 6,
        '[' | ']' | 'l' | '`' => 2,
        _ => 5,
    }
}

/// How wide a coded line is drawn in the game (pixels; bold letters take one more).
pub fn width(s: &str) -> u32 {
    let mut total = 0;
    let mut bold = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            match chars.next().map(|c| c.to_ascii_lowercase()) {
                Some('l') => bold = true,
                Some('r') => bold = false,
                Some(k) if COLORS.iter().any(|(c, _, _)| *c == k) => bold = false,
                _ => {}
            }
            continue;
        }
        total += glyph_width(c) + 1 + bold as u32;
    }
    total.saturating_sub(1)
}

/// How wide one stretch is drawn.
pub fn run_width(r: &Run) -> u32 {
    r.text.chars().map(|c| glyph_width(c) + 1 + r.bold as u32).sum()
}

/// How wide a glyph is (for drawing it), and where it is on the game's `font/ascii.png` (column
/// and row of its 8 x 8 cell); `None` for what that picture does not hold.
pub fn glyph(c: char) -> Option<(u32, u32, u32)> {
    let n = c as u32;
    (32..127).contains(&n).then(|| (glyph_width(c), n % 16, n / 16))
}

/// A line as a text component the edition's way: JSON for the versions that keep it so
/// (`existing` shows which way this document does it; else by `data_version`), else a bare
/// string.
pub fn line_tag(existing: Option<&Tag>, s: &str, data_version: Option<i64>) -> Tag {
    let json = |s: &str| {
        let mut m = Map::new();
        m.insert("text".into(), Value::String(s.to_string()));
        Value::Object(m).to_string()
    };
    match existing {
        Some(Tag::String(old)) => {
            let t = old.trim_start();
            if t.starts_with('{') || t.starts_with('"') || t.starts_with('[') || data_version.is_some_and(|v| (1393..4325).contains(&v)) {
                Tag::String(json(s))
            } else {
                Tag::String(s.to_string())
            }
        }
        Some(Tag::Compound(_)) => {
            let mut c = Compound::new();
            c.insert("text".into(), Tag::String(s.to_string()));
            Tag::Compound(c)
        }
        _ if data_version.is_some_and(|v| (1393..4325).contains(&v)) => Tag::String(json(s)),
        _ => Tag::String(s.to_string()),
    }
}

// ---------------------------------------------------------------------------------------------
// Signs
// ---------------------------------------------------------------------------------------------

/// One face of a sign.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub lines: [String; 4],
    /// The dye the sign's text is (`black`...).
    pub color: String,
    pub glow: bool,
    /// Bedrock keeps no color or glow here.
    pub plain: bool,
}

/// Whether this block entity is a sign (of any wood, hanging or not).
pub fn is_sign(c: &Compound) -> bool {
    c.contains_key("front_text") || c.contains_key("Text1") || (c.contains_key("Text") && c.get("id").and_then(Tag::as_str).is_some_and(|i| i.ends_with("sign") || i == "Sign"))
}

/// The faces of a sign (front, then back where it has one).
pub fn sign_sides(c: &Compound) -> Vec<Side> {
    let mut out = Vec::new();
    if c.contains_key("front_text") {
        for key in ["front_text", "back_text"] {
            let Some(side) = c.get(key).and_then(Tag::as_compound) else { continue };
            let mut lines: [String; 4] = Default::default();
            for (i, m) in side.get("messages").and_then(Tag::as_list).into_iter().flat_map(|l| l.iter()).take(4).enumerate() {
                lines[i] = coded(m);
            }
            out.push(Side {
                lines,
                color: side.get("color").and_then(Tag::as_str).unwrap_or("black").to_string(),
                glow: side.get("has_glowing_text").and_then(Tag::as_i64).unwrap_or(0) != 0,
                plain: false,
            });
        }
    } else if c.contains_key("Text1") {
        let mut lines: [String; 4] = Default::default();
        for (i, l) in lines.iter_mut().enumerate() {
            if let Some(t) = c.get(&format!("Text{}", i + 1)) {
                *l = coded(t);
            }
        }
        out.push(Side {
            lines,
            color: c.get("Color").and_then(Tag::as_str).unwrap_or("black").to_string(),
            glow: c.get("GlowingText").and_then(Tag::as_i64).unwrap_or(0) != 0,
            plain: false,
        });
    } else if let Some(Tag::String(text)) = c.get("Text") {
        let mut lines: [String; 4] = Default::default();
        for (i, l) in text.split('\n').take(4).enumerate() {
            lines[i] = l.to_string();
        }
        out.push(Side { lines, color: "black".into(), glow: false, plain: true });
    }
    out
}

/// Writes one face of a sign back (face 0 is the front).
pub fn set_sign_side(c: &mut Compound, face: usize, side: &Side, data_version: Option<i64>) {
    if c.contains_key("front_text") {
        let key = if face == 0 { "front_text" } else { "back_text" };
        let Some(Tag::Compound(s)) = c.get_mut(key) else { return };
        let old: Vec<Tag> = s.get("messages").and_then(Tag::as_list).map(|l| l.iter().cloned().collect()).unwrap_or_default();
        let messages: Vec<Tag> = side.lines.iter().enumerate().map(|(i, l)| line_tag(old.get(i), l, data_version)).collect();
        // (A list of compounds and strings cannot be mixed: they all come out the same way.)
        let all_str = messages.iter().all(|m| matches!(m, Tag::String(_)));
        let ty = if all_str { TagType::String } else { TagType::Compound };
        let messages = if all_str { messages } else { messages.into_iter().map(|m| if let Tag::String(s) = m { let mut c = Compound::new(); c.insert("text".into(), Tag::String(s)); Tag::Compound(c) } else { m }).collect() };
        if let Ok(l) = List::from_tags(ty, messages) {
            s.insert("messages".into(), Tag::List(l));
        }
        s.insert("color".into(), Tag::String(side.color.clone()));
        s.insert("has_glowing_text".into(), Tag::Byte(side.glow as i8));
    } else if c.contains_key("Text1") {
        for (i, l) in side.lines.iter().enumerate() {
            let k = format!("Text{}", i + 1);
            let t = line_tag(c.get(&k), l, data_version);
            c.insert(k, t);
        }
        c.insert("Color".into(), Tag::String(side.color.clone()));
        c.insert("GlowingText".into(), Tag::Byte(side.glow as i8));
    } else if c.contains_key("Text") {
        c.insert("Text".into(), Tag::String(side.lines.join("\n").trim_end_matches('\n').to_string()));
    }
}

// ---------------------------------------------------------------------------------------------
// Books
// ---------------------------------------------------------------------------------------------

/// A book as it can be edited: its pages, and (signed) its title and author.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Book {
    pub signed: bool,
    pub pages: Vec<String>,
    pub title: String,
    pub author: String,
}

/// The longest a page of a book and quill can be (characters), and how many pages it can have.
pub const PAGE_CHARS: usize = 1024;
pub const BOOK_PAGES: usize = 100;
/// The longest a signed book's title can be.
pub const TITLE_CHARS: usize = 32;

fn page_text(t: &Tag, signed: bool) -> String {
    match t {
        // 1.20.5 on: `{raw: "text"}` (or with `filtered`).
        Tag::Compound(c) if c.contains_key("raw") => c.get("raw").map(|r| if signed { coded(r) } else { r.as_str().unwrap_or_default().to_string() }).unwrap_or_default(),
        // Bedrock: `{text: "...", photoname: ""}`.
        Tag::Compound(c) if c.contains_key("text") && !signed => c.get("text").and_then(Tag::as_str).unwrap_or_default().to_string(),
        Tag::String(s) if signed => coded(&Tag::String(s.clone())),
        Tag::String(s) => s.clone(),
        other => coded(other),
    }
}

/// Where a book's text is kept in an item stack: the compound that holds `pages`.
fn book_holder(stack: &Compound) -> Option<(&Compound, bool)> {
    if let Some(comps) = stack.get("components").and_then(Tag::as_compound) {
        if let Some(c) = comps.get("minecraft:written_book_content").and_then(Tag::as_compound) {
            return Some((c, true));
        }
        if let Some(c) = comps.get("minecraft:writable_book_content").and_then(Tag::as_compound) {
            return Some((c, false));
        }
    }
    let id = stack.get("id").and_then(Tag::as_str).unwrap_or_default().trim_start_matches("minecraft:");
    let signed = id == "written_book";
    let tag = stack.get("tag").and_then(Tag::as_compound)?;
    (signed || id == "writable_book" || tag.contains_key("pages")).then_some((tag, signed))
}

/// Whether this item stack is a book and quill or a signed book (with its text kept
/// anywhere the editions keep it, even when empty).
pub fn is_book(stack: &Compound) -> bool {
    let id = stack.get("id").and_then(Tag::as_str).unwrap_or_default().trim_start_matches("minecraft:");
    matches!(id, "writable_book" | "written_book")
}

/// A book stack's pages, title and author.
pub fn read_book(stack: &Compound) -> Book {
    let id = stack.get("id").and_then(Tag::as_str).unwrap_or_default().trim_start_matches("minecraft:");
    let Some((h, signed)) = book_holder(stack) else {
        return Book { signed: id == "written_book", pages: vec![String::new()], ..Default::default() };
    };
    let pages: Vec<String> = h.get("pages").and_then(Tag::as_list).map(|l| l.iter().map(|p| page_text(p, signed)).collect()).unwrap_or_default();
    let title = h.get("title").map(|t| match t {
        Tag::Compound(c) if c.contains_key("raw") => c.get("raw").and_then(Tag::as_str).unwrap_or_default().to_string(),
        Tag::String(s) => s.clone(),
        _ => String::new(),
    });
    Book {
        signed,
        pages: if pages.is_empty() { vec![String::new()] } else { pages },
        title: title.unwrap_or_default(),
        author: h.get("author").and_then(Tag::as_str).unwrap_or_default().to_string(),
    }
}

/// Writes a book's text back into its stack, the way that stack keeps it.
pub fn write_book(stack: &mut Compound, b: &Book, data_version: Option<i64>) {
    let signed = b.signed;
    let in_components = stack.get("components").and_then(Tag::as_compound).is_some_and(|c| c.contains_key("minecraft:written_book_content") || c.contains_key("minecraft:writable_book_content"))
        || (stack.contains_key("count") && !stack.contains_key("tag"));
    let old_pages: Vec<Tag> = book_holder(stack).and_then(|(h, _)| h.get("pages").and_then(Tag::as_list).map(|l| l.iter().cloned().collect())).unwrap_or_default();
    let bedrock = old_pages.first().is_some_and(|p| matches!(p, Tag::Compound(c) if c.contains_key("text")));
    let page_tag = |i: usize, s: &str| -> Tag {
        let existing = old_pages.get(i);
        if in_components {
            let mut c = Compound::new();
            let raw = if signed { line_tag(existing.and_then(|e| e.as_compound()).and_then(|c| c.get("raw")), s, data_version) } else { Tag::String(s.to_string()) };
            c.insert("raw".into(), raw);
            Tag::Compound(c)
        } else if bedrock {
            let mut c = Compound::new();
            c.insert("photoname".into(), Tag::String(String::new()));
            c.insert("text".into(), Tag::String(s.to_string()));
            Tag::Compound(c)
        } else if signed {
            line_tag(existing, s, data_version)
        } else {
            Tag::String(s.to_string())
        }
    };
    let pages: Vec<Tag> = b.pages.iter().enumerate().map(|(i, p)| page_tag(i, p)).collect();
    let ty = pages.first().map_or(TagType::String, Tag::tag_type);
    let pages = List::from_tags(ty, pages).unwrap_or_else(|_| List::new(TagType::String));
    if in_components {
        let comps = stack.entry("components".to_string()).or_insert_with(|| Tag::Compound(Compound::new()));
        let Some(comps) = comps.as_compound_mut() else { return };
        let key = if signed { "minecraft:written_book_content" } else { "minecraft:writable_book_content" };
        let h = comps.entry(key.to_string()).or_insert_with(|| Tag::Compound(Compound::new()));
        let Some(h) = h.as_compound_mut() else { return };
        h.insert("pages".into(), Tag::List(pages));
        if signed {
            let mut t = Compound::new();
            t.insert("raw".into(), Tag::String(b.title.clone()));
            h.insert("title".into(), Tag::Compound(t));
            h.insert("author".into(), Tag::String(b.author.clone()));
        }
    } else {
        let tag = stack.entry("tag".to_string()).or_insert_with(|| Tag::Compound(Compound::new()));
        let Some(tag) = tag.as_compound_mut() else { return };
        tag.insert("pages".into(), Tag::List(pages));
        if signed {
            tag.insert("title".into(), Tag::String(b.title.clone()));
            tag.insert("author".into(), Tag::String(b.author.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Tag {
        Tag::String(v.into())
    }

    #[test]
    fn codes_make_colored_stretches() {
        let r = runs_coded("a§cb§lc§rd");
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].rgb, None);
        assert_eq!(r[1].rgb, Some(rgb(0xFF5555)));
        assert!(r[2].bold && r[2].rgb == r[1].rgb);
        assert!(!r[3].bold && r[3].rgb.is_none());
    }

    #[test]
    fn components_read_as_codes_and_back() {
        let t = s(r#"{"text":"Hi ","color":"red","extra":[{"text":"there","bold":true}]}"#);
        let line = coded(&t);
        assert_eq!(line, "§cHi §r§c§lthere");
        let back = line_tag(Some(&t), &line, None);
        assert_eq!(coded(&back), line);
    }

    #[test]
    fn widths_follow_the_game_font() {
        assert_eq!(width("iii"), 5);
        assert_eq!(width("§cabc"), 17);
        assert_eq!(width("§labc"), 20);
    }

    #[test]
    fn a_sign_reads_and_writes_both_ways() {
        let mut c = Compound::new();
        let mut front = Compound::new();
        front.insert("messages".into(), Tag::List(List::from_tags(TagType::String, vec![s(r#"{"text":"one"}"#), s(r#""two""#), s(""), s("")]).unwrap()));
        c.insert("front_text".into(), Tag::Compound(front));
        let mut sides = sign_sides(&c);
        assert_eq!(sides[0].lines[1], "two");
        sides[0].lines[2] = "§4red".into();
        set_sign_side(&mut c, 0, &sides[0], None);
        assert_eq!(sign_sides(&c)[0].lines[2], "§4red");
        let old = {
            let mut o = Compound::new();
            o.insert("Text1".into(), s(r#"{"text":"x"}"#));
            o
        };
        assert_eq!(sign_sides(&old)[0].lines[0], "x");
    }

    #[test]
    fn a_book_keeps_its_own_layout() {
        let mut item = Compound::new();
        item.insert("id".into(), s("minecraft:writable_book"));
        let mut tag = Compound::new();
        tag.insert("pages".into(), Tag::List(List::from_tags(TagType::String, vec![s("old")]).unwrap()));
        item.insert("tag".into(), Tag::Compound(tag));
        let mut b = read_book(&item);
        assert_eq!(b.pages, vec!["old".to_string()]);
        b.pages.push("new".into());
        write_book(&mut item, &b, None);
        assert_eq!(read_book(&item).pages.len(), 2);
    }
}
