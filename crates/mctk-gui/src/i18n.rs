//! On-screen text in the chosen language.
//!
//! Every piece of text the app shows is looked up here by key, from a file in
//! `crates/mctk-gui/lang`. `en_US.json` is the source of truth: a key another language does not
//! have is shown in English. Adding a language is one file there and one line in [`LANGUAGES`].
//!
//! ```ignore
//! t!("settings.general");                       // &'static str
//! t!("main.opening", path = path.display());    // String, with {path} filled in
//! tn!("workspace.chunks", n, n = n);            // the plural form for n
//! ```

use std::collections::HashMap;
use std::fmt::{Display, Write as _};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The text for a key, with any values filled in (then a `String`).
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::text($key)
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::text($key), &[$((stringify!($name), &&$value as &dyn std::fmt::Display)),+])
    };
}

/// The text for a plural key and a count, with values filled in.
macro_rules! tn {
    ($key:literal, $count:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::fill($crate::i18n::plural($key, $count as u64), &[$((stringify!($name), &&$value as &dyn std::fmt::Display)),*])
    };
}

/// A language the app can be shown in.
pub struct Language {
    /// What the settings file stores.
    pub code: &'static str,
    /// Its own name, as the selector shows it.
    pub name: &'static str,
    /// The text of its file in `lang/`.
    file: &'static str,
    /// The plural form for a count: "zero", "one", "two", "few", "many" or "other".
    plural: fn(u64) -> &'static str,
}

/// The languages, English first (it is what missing keys fall back to).
pub const LANGUAGES: &[Language] = &[
    Language { code: "en_US", name: "English (US)", file: include_str!("../lang/en_US.json"), plural: one_or_other },
];

/// English and many other languages: one thing, or any other number of them.
fn one_or_other(n: u64) -> &'static str {
    if n == 1 { "one" } else { "other" }
}

/// A language file, flattened: a plural `"key": {"one": .., "other": ..}` becomes the entries
/// `key#one` and `key#other`.
type Table = HashMap<String, String>;

static CHOSEN: AtomicUsize = AtomicUsize::new(0);
static TABLES: [OnceLock<Table>; LANGUAGES.len()] = [const { OnceLock::new() }; LANGUAGES.len()];

fn parse(file: &str) -> Table {
    let mut table = Table::new();
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(file.trim_start_matches('\u{feff}')) else {
        return table;
    };
    for (key, value) in map {
        match value {
            serde_json::Value::String(text) => {
                table.insert(key, text);
            }
            serde_json::Value::Object(forms) => {
                for (form, text) in forms {
                    if let serde_json::Value::String(text) = text {
                        table.insert(format!("{key}#{form}"), text);
                    }
                }
            }
            _ => {}
        }
    }
    table
}

fn table(index: usize) -> &'static Table {
    TABLES[index].get_or_init(|| parse(LANGUAGES[index].file))
}

/// What the settings file stores to follow the system's language.
pub const AUTOMATIC: &str = "auto";

/// Shows the app in the language with this code; for [`AUTOMATIC`] (or a code that is not known)
/// in the system's.
pub fn set_language(code: &str) {
    let index = LANGUAGES.iter().position(|l| l.code == code).unwrap_or_else(system_language);
    CHOSEN.store(index, Ordering::Relaxed);
}

/// The language (an index into [`LANGUAGES`]) that suits the system, English when none does.
pub fn system_language() -> usize {
    static SYSTEM: OnceLock<usize> = OnceLock::new();
    *SYSTEM.get_or_init(|| {
        let codes: Vec<&str> = LANGUAGES.iter().map(|l| l.code).collect();
        best_match(&system_locales(), &codes).unwrap_or(0)
    })
}

/// The first of the wanted locales that a code serves: the same language and region if there is
/// one, else the same language.
fn best_match(wanted: &[String], codes: &[&str]) -> Option<usize> {
    // "en_US", "en-GB", "de_DE.UTF-8", "zh-Hant-TW": the language, and the region if any.
    fn split(locale: &str) -> (String, String) {
        let mut parts = locale.split(['.', '@']).next().unwrap_or("").split(['-', '_']);
        let language = parts.next().unwrap_or("").to_ascii_lowercase();
        let region = parts.find(|p| p.len() == 2 || p.len() == 3).unwrap_or("").to_ascii_uppercase();
        (language, region)
    }
    wanted.iter().find_map(|locale| {
        let (language, region) = split(locale);
        let exact = codes.iter().position(|c| split(c) == (language.clone(), region.clone()));
        exact.or_else(|| codes.iter().position(|c| split(c).0 == language))
    })
}

/// The languages Windows shows its own text in, the preferred one first.
#[cfg(windows)]
fn system_locales() -> Vec<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buffer: *mut u16, length: *mut u32) -> i32;
    }
    const MUI_LANGUAGE_NAME: u32 = 0x8;
    let mut buffer = [0u16; 512];
    let (mut count, mut length) = (0u32, buffer.len() as u32);
    // SAFETY: the buffer is as long as `length` says, and the other pointers are to locals.
    let ok = unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buffer.as_mut_ptr(), &mut length) };
    if ok == 0 {
        return Vec::new();
    }
    // The names are null-terminated, one after another.
    buffer[..(length as usize).min(buffer.len())].split(|&c| c == 0).filter(|name| !name.is_empty()).map(String::from_utf16_lossy).collect()
}

/// The locales the environment asks for, as gettext reads them.
#[cfg(not(windows))]
fn system_locales() -> Vec<String> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let mut locales: Vec<String> = set("LANGUAGE").map(|list| list.split(':').map(str::to_string).collect()).unwrap_or_default();
    locales.extend(set("LC_ALL").or_else(|| set("LC_MESSAGES")).or_else(|| set("LANG")));
    locales
}

/// The text for a key: the chosen language's, else English, else the key itself.
pub fn text(key: &'static str) -> &'static str {
    let chosen = CHOSEN.load(Ordering::Relaxed);
    table(chosen).get(key).or_else(|| table(0).get(key)).map_or(key, String::as_str)
}

/// The template of a plural key for `count`, in the chosen language's form of it.
pub fn plural(key: &'static str, count: u64) -> &'static str {
    let chosen = CHOSEN.load(Ordering::Relaxed);
    let find = |index: usize| {
        let table = table(index);
        let form = (LANGUAGES[index].plural)(count);
        table.get(&format!("{key}#{form}")).or_else(|| table.get(&format!("{key}#other")))
    };
    find(chosen).or_else(|| find(0)).map_or(key, String::as_str)
}

/// "1 block", "3 entities": a number of the things the app counts.
pub fn counted(n: usize, thing: &str) -> String {
    match thing {
        "block" => tn!("count.blocks", n, n = n),
        "chunk" => tn!("count.chunks", n, n = n),
        "cell" => tn!("count.cells", n, n = n),
        "entity" => tn!("count.entities", n, n = n),
        "file" => tn!("count.files", n, n = n),
        "tag" => tn!("count.tags", n, n = n),
        "byte" => tn!("count.bytes", n, n = n),
        "int" => tn!("count.ints", n, n = n),
        "long" => tn!("count.longs", n, n = n),
        other => format!("{n} {other}"),
    }
}

/// The English text for a key, for matching words in messages that stay English.
pub fn english(key: &'static str) -> &'static str {
    table(0).get(key).map_or(key, String::as_str)
}

/// Puts the values into a template's `{name}` places; `{{` and `}}` are braces. A name with no
/// value stays as written.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let brace = &rest[at..=at];
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            out.push_str(brace);
            rest = after;
            continue;
        }
        let value = (brace == "{")
            .then(|| rest.find('}'))
            .flatten()
            .and_then(|end| values.iter().find(|(name, _)| *name == &rest[..end]).map(|v| (end, v.1)));
        match value {
            Some((end, value)) => {
                let _ = write!(out, "{value}");
                rest = &rest[end + 1..];
            }
            None => out.push_str(brace),
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(s: &str) -> Vec<&str> {
        let mut found: Vec<&str> = s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|p| p.0)).collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn every_key_the_sources_use_is_in_english() {
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("the sources").flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), out);
                } else if entry.file_name() != "i18n.rs" {
                    out.push(std::fs::read_to_string(entry.path()).expect("a source file"));
                }
            }
        }
        let mut sources = Vec::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut sources);
        for source in &sources {
            for (call, plural) in [("t!(\"", false), ("tn!(\"", true)] {
                // (`t!(` is also the end of `format!(`: only a call of its own counts.)
                for (at, _) in source.match_indices(call) {
                    if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let key = source[at + call.len()..].split('"').next().unwrap_or("");
                    let full = if plural { format!("{key}#other") } else { key.to_string() };
                    assert!(table(0).contains_key(&full), "en_US.json has no {key}");
                }
            }
        }
    }

    #[test]
    fn every_language_file_parses_and_uses_english_keys_and_places() {
        let english = table(0);
        assert!(!english.is_empty());
        for (index, language) in LANGUAGES.iter().enumerate().skip(1) {
            for (key, text) in table(index) {
                let base = key.split('#').next().unwrap_or(key);
                let source = english.get(key).or_else(|| english.get(&format!("{base}#other")));
                let source = source.unwrap_or_else(|| panic!("{}: unknown key {key}", language.code));
                assert!(places(text).iter().all(|p| places(source).contains(p)), "{}: {key} has a place English lacks", language.code);
            }
        }
    }

    #[test]
    fn picks_the_language_closest_to_the_system() {
        let codes = ["en_US", "de_DE", "pt_PT", "pt_BR"];
        let pick = |wanted: &[&str]| best_match(&wanted.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &codes);
        assert_eq!(pick(&["pt-BR"]), Some(3));
        assert_eq!(pick(&["de_AT.UTF-8"]), Some(1));
        assert_eq!(pick(&["en-GB"]), Some(0));
        assert_eq!(pick(&["fr-FR", "de-CH"]), Some(1));
        assert_eq!(pick(&["C"]), None);
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn fills_places_and_keeps_braces() {
        assert_eq!(fill("{a} of {b}, {{x}} {missing}", &[("a", &1), ("b", &"two")]), "1 of two, {x} {missing}");
        assert_eq!(text("no.such.key"), "no.such.key");
    }
}
