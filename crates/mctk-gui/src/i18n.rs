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
    Language { code: "en_GB", name: "English (UK)", file: include_str!("../lang/en_GB.json"), plural: one_or_other },
    Language { code: "es_ES", name: "Español (España)", file: include_str!("../lang/es_ES.json"), plural: one_or_other },
    Language { code: "es_MX", name: "Español (México)", file: include_str!("../lang/es_MX.json"), plural: one_or_other },
    Language { code: "fr_FR", name: "Français", file: include_str!("../lang/fr_FR.json"), plural: zero_or_one },
    Language { code: "de_DE", name: "Deutsch", file: include_str!("../lang/de_DE.json"), plural: one_or_other },
    Language { code: "it_IT", name: "Italiano", file: include_str!("../lang/it_IT.json"), plural: one_or_other },
    Language { code: "pt_BR", name: "Português (Brasil)", file: include_str!("../lang/pt_BR.json"), plural: zero_or_one },
    Language { code: "nl_NL", name: "Nederlands", file: include_str!("../lang/nl_NL.json"), plural: one_or_other },
    Language { code: "pl_PL", name: "Polski", file: include_str!("../lang/pl_PL.json"), plural: polish },
    Language { code: "ru_RU", name: "Русский", file: include_str!("../lang/ru_RU.json"), plural: russian },
    Language { code: "ja_JP", name: "日本語", file: include_str!("../lang/ja_JP.json"), plural: only_other },
    Language { code: "ko_KR", name: "한국어", file: include_str!("../lang/ko_KR.json"), plural: only_other },
    Language { code: "zh_CN", name: "简体中文", file: include_str!("../lang/zh_CN.json"), plural: only_other },
    Language { code: "zh_TW", name: "繁體中文", file: include_str!("../lang/zh_TW.json"), plural: only_other },
];

/// English and many other languages: one thing, or any other number of them.
fn one_or_other(n: u64) -> &'static str {
    if n == 1 { "one" } else { "other" }
}

/// French and Brazilian Portuguese count none as one.
fn zero_or_one(n: u64) -> &'static str {
    if n <= 1 { "one" } else { "other" }
}

/// Whether a count ends in 2, 3 or 4, but not in 12, 13 or 14 (the Slavic "few").
fn ends_in_few(n: u64) -> bool {
    (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100))
}

fn polish(n: u64) -> &'static str {
    if n == 1 { "one" } else if ends_in_few(n) { "few" } else { "many" }
}

fn russian(n: u64) -> &'static str {
    if n % 10 == 1 && n % 100 != 11 { "one" } else if ends_in_few(n) { "few" } else { "many" }
}

/// Japanese, Korean and Chinese have one form.
fn only_other(_: u64) -> &'static str {
    "other"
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

/// The code of the language being shown.
pub fn code() -> &'static str {
    LANGUAGES[CHOSEN.load(Ordering::Relaxed)].code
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
        let traditional = locale.contains("Hant");
        let mut region = parts.find(|p| p.len() == 2 || p.len() == 3).unwrap_or("").to_ascii_uppercase();
        // Which of two writings or usages a place with no file of its own reads.
        if language == "zh" && (traditional || region == "HK" || region == "MO") {
            region = "TW".into();
        } else if language == "es" && !region.is_empty() && region != "ES" {
            region = "MX".into();
        } else if language == "en" && ["AU", "IE", "IN", "NZ", "ZA", "SG", "HK", "MY", "PK", "NG", "KE"].contains(&region.as_str()) {
            region = "GB".into();
        }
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

/// A date and time as the chosen language writes them in figures, on the 24-hour clock. `None`
/// for English, whose callers spell the month out.
pub fn date_time(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> Option<String> {
    written_date(code(), year, month, day, hour, minute)
}

fn written_date(code: &str, year: i64, month: i64, day: i64, hour: i64, minute: i64) -> Option<String> {
    let date = match code {
        "de_DE" | "pl_PL" | "ru_RU" => format!("{day:02}.{month:02}.{year},"),
        "es_ES" | "es_MX" | "fr_FR" | "pt_BR" => format!("{day:02}/{month:02}/{year}"),
        "en_GB" | "it_IT" => format!("{day:02}/{month:02}/{year},"),
        "nl_NL" => format!("{day:02}-{month:02}-{year}"),
        "ko_KR" => format!("{year}. {month}. {day}."),
        "ja_JP" | "zh_CN" | "zh_TW" => format!("{year}/{month:02}/{day:02}"),
        _ => return None,
    };
    Some(format!("{date} {hour:02}:{minute:02}"))
}

/// Whether times of day are told on the 12-hour clock (US English); the others use 24 hours.
pub fn twelve_hour_clock() -> bool {
    code() == "en_US"
}

/// Items as a list: commas between them, and the word for "and" before the last.
pub fn list(items: &[String]) -> String {
    match items {
        [most @ .., last] if !most.is_empty() => format!("{}{}{last}", most.join(text("common.list_comma")), text("common.and_between")),
        _ => items.concat(),
    }
}

/// Two messages one after the other, with the chosen language's full stop between them.
pub fn two_sentences(first: &str, second: &str) -> String {
    let stop = if matches!(code(), "ja_JP" | "zh_CN" | "zh_TW") { "\u{3002}" } else { ". " };
    format!("{first}{stop}{second}")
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
    fn every_language_has_every_text() {
        let english = table(0);
        for (index, language) in LANGUAGES.iter().enumerate().skip(1) {
            let table = table(index);
            for key in english.keys() {
                match key.split_once('#') {
                    None => assert!(table.contains_key(key), "{}: {key} is missing", language.code),
                    Some((base, _)) => {
                        for n in 0..=200 {
                            let form = format!("{base}#{}", (language.plural)(n));
                            assert!(table.contains_key(&form), "{}: {form} is missing", language.code);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn counts_as_each_language_does() {
        assert_eq!([zero_or_one(0), zero_or_one(2)], ["one", "other"]);
        assert_eq!([1, 2, 5, 12, 22, 21].map(polish), ["one", "few", "many", "many", "few", "many"]);
        assert_eq!([1, 2, 5, 11, 12, 21, 22].map(russian), ["one", "few", "many", "many", "many", "one", "few"]);
    }

    #[test]
    fn writes_dates_as_each_language_does() {
        assert_eq!(written_date("en_US", 2026, 3, 5, 15, 7), None);
        assert_eq!(written_date("de_DE", 2026, 3, 5, 15, 7).as_deref(), Some("05.03.2026, 15:07"));
        assert_eq!(written_date("ko_KR", 2026, 3, 5, 0, 7).as_deref(), Some("2026. 3. 5. 00:07"));
        // Every language but English has its own way.
        for language in LANGUAGES.iter().skip(1) {
            assert!(written_date(language.code, 2026, 3, 5, 15, 7).is_some(), "{}", language.code);
        }
    }

    #[test]
    fn picks_the_usage_a_place_reads() {
        let codes = ["en_US", "es_ES", "es_MX", "zh_CN", "zh_TW", "en_GB"];
        let pick = |wanted: &str| best_match(&[wanted.to_string()], &codes);
        assert_eq!([pick("es-AR"), pick("es-ES"), pick("es")], [Some(2), Some(1), Some(1)]);
        assert_eq!([pick("en-GB"), pick("en-AU"), pick("en-CA"), pick("en")], [Some(5), Some(5), Some(0), Some(0)]);
        assert_eq!([pick("zh-HK"), pick("zh-Hant"), pick("zh-SG")], [Some(4), Some(4), Some(3)]);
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
