//! The DATABASE section of a Bedrock world's side panel: every record of its database, filtered
//! by text or bytes, and how one is read into a tree.

use eframe::egui::{self, Ui};
use mctk_bedrock::{ChunkTag, Dimension, Key};
use mctk_nbt::{Compound, Flavor, NamedTag, Tag};

use crate::icons::Icon;
use crate::theme;
use crate::workspace::{DocSource, Workspace};

/// Rows shown at once; a narrower search finds the rest.
const SHOWN: usize = 500;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Match {
    #[default]
    Contains,
    Equals,
    StartsWith,
    EndsWith,
}

impl Match {
    fn all() -> [(Match, &'static str); 4] {
    [(Match::Contains, t!("db_browser.contains")), (Match::Equals, t!("db_browser.equals")), (Match::StartsWith, t!("db_browser.starts_with")), (Match::EndsWith, t!("db_browser.ends_with"))]
}

    fn test(self, haystack: &[u8], needle: &[u8]) -> bool {
        match self {
            Match::Contains => needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle),
            Match::Equals => haystack == needle,
            Match::StartsWith => haystack.starts_with(needle),
            Match::EndsWith => haystack.ends_with(needle),
        }
    }
}

/// What the search box asks for.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Query {
    pub text: String,
    pub how: Match,
    /// The text is bytes written in hex, not characters.
    pub hex: bool,
    /// Search what the records hold, not their names.
    pub values: bool,
}

#[derive(Default)]
pub struct DbSearch {
    query: Query,
    /// The keys found, for the query and database size they were found for.
    found: Option<(Query, usize, Vec<Vec<u8>>)>,
}

/// `0a 00 ff`, with or without spaces.
fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u32> = text.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    (digits.len() % 2 == 0).then(|| digits.chunks(2).map(|d| (d[0] * 16 + d[1]) as u8).collect())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A key in words.
pub fn key_label(key: &[u8]) -> String {
    let dimension = |d: Dimension| match d {
        Dimension::Overworld => "",
        Dimension::Nether => t!("db_browser.nether"),
        Dimension::End => t!("db_browser.end"),
    };
    match Key::decode(key) {
        Key::Chunk(c) => {
            let tag = match c.tag {
                ChunkTag::Unknown(n) => format!("tag {n}"),
                ChunkTag::SubChunkPrefix => "SubChunk".to_string(),
                t => format!("{t:?}"),
            };
            let y = c.subchunk.map(|y| format!(" {y}")).unwrap_or_default();
            t!("db_browser.chunk", x = c.x, z = c.z, value = dimension(c.dimension), tag = tag, y = y)
        }
        Key::Actor(id) => format!("actorprefix {}", hex(&id)),
        Key::ActorDigest { x, z, dimension: d } => format!("digp {x}, {z}{}", dimension(d)),
        Key::Other(name) => match std::str::from_utf8(&name) {
            Ok(s) if s.chars().all(|c| !c.is_control()) => s.to_string(),
            _ => format!("0x{}", hex(&name)),
        },
    }
}

/// The keys of the records the query picks, in database order.
pub fn search<'a>(records: impl Iterator<Item = (&'a Vec<u8>, &'a [u8])>, query: &Query) -> Vec<Vec<u8>> {
    let needle = match query.hex {
        true => match hex_bytes(&query.text) {
            Some(n) => n,
            None => return Vec::new(),
        },
        false => query.text.to_ascii_lowercase().into_bytes(),
    };
    let found = |bytes: &[u8]| {
        if query.hex {
            query.how.test(bytes, &needle)
        } else {
            query.how.test(&bytes.to_ascii_lowercase(), &needle)
        }
    };
    records
        .filter(|(key, value)| {
            if needle.is_empty() {
                true
            } else if query.values {
                found(value)
            } else {
                // By name, a chunk record is found by the words it is shown with.
                found(if query.hex { key.to_vec() } else { key_label(key).into_bytes() }.as_slice())
            }
        })
        .map(|(key, _)| key.clone())
        .collect()
}

/// A record as a tree, and whether it can only be looked at. Only a record that is exactly one
/// NBT tree can be edited: writing back one tree of several, or of a binary record, would lose
/// the rest.
pub fn read_record(bytes: &[u8]) -> (NamedTag, bool) {
    let mut rest = bytes;
    let mut roots = Vec::new();
    while matches!(rest.first(), Some(9 | 10)) {
        match mctk_nbt::read_root(&mut rest, Flavor::Bedrock) {
            Ok(t) => roots.push(t),
            Err(_) => break,
        }
    }
    let whole = rest.is_empty() && !roots.is_empty();
    if whole && roots.len() == 1 {
        return (roots.remove(0), false);
    }
    let tag: Compound = match whole {
        true => roots.into_iter().enumerate().map(|(i, t)| (i.to_string(), t.tag)).collect(),
        false => Compound::from([("bytes".to_string(), Tag::ByteArray(bytes.iter().map(|b| *b as i8).collect()))]),
    };
    (NamedTag { name: String::new(), tag: Tag::Compound(tag) }, true)
}

/// Where opening a record leads: a chunk's NBT records open together, in the chunk's tree,
/// which saves each back where it came from.
fn source_of(key: &[u8]) -> DocSource {
    match Key::decode(key) {
        Key::Chunk(c) if matches!(c.tag, ChunkTag::BlockEntity | ChunkTag::Entity | ChunkTag::PendingTicks) => {
            DocSource::BedrockChunk { dim: c.dimension.id(), x: c.x, z: c.z }
        }
        _ => DocSource::BedrockKey(key.to_vec()),
    }
}

/// The search box and the records found. Returns what was clicked; `menu` adds a row's menu.
pub fn ui(ui: &mut Ui, ws: &mut Workspace, menu: impl Fn(&mut Ui, &mut Workspace, &egui::Response, &DocSource)) -> Option<DocSource> {
    let mut state = std::mem::take(&mut ws.db_search);
    let q = &mut state.query;
    ui.add_space(2.0);
    let hint = if q.hex { t!("db_browser.bytes_in_hex_such_as_0a_00") } else { t!("db_browser.search_records") };
    ui.add(egui::TextEdit::singleline(&mut q.text).hint_text(hint).desired_width(ui.available_width() - 8.0));
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("db-match")
            .width(84.0)
            .selected_text(Match::all().iter().find(|m| m.0 == q.how).map_or("", |m| m.1))
            .show_ui(ui, |ui| {
                for (how, name) in Match::all() {
                    ui.selectable_value(&mut q.how, how, name);
                }
            });
        ui.checkbox(&mut q.hex, t!("common.hex"));
        ui.checkbox(&mut q.values, t!("db_browser.in_contents")).on_hover_text(t!("db_browser.search_what_the_records_hold_instead_of"));
    });
    let mut clicked = None;
    if let Some(world) = &ws.bedrock {
        let size = world.db.entries.len();
        if state.found.as_ref().is_none_or(|(query, n, _)| *query != state.query || *n != size) {
            let keys = search(world.db.entries.iter().map(|(k, v)| (k, v.as_slice())), &state.query);
            state.found = Some((state.query.clone(), size, keys));
        }
    }
    let keys = state.found.as_ref().map(|f| f.2.as_slice()).unwrap_or_default();
    let count = match keys.len() {
        1 => t!("db_browser.1_record").to_string(),
        n if n > SHOWN => t!("db_browser.records_first_shown", n = n, SHOWN = SHOWN),
        n => t!("db_browser.records", n = n),
    };
    let bad_hex = state.query.hex && hex_bytes(&state.query.text).is_none();
    let note = if bad_hex { t!("db_browser.hex_needs_pairs_of_0_9_and_a_f").to_string() } else { count };
    ui.label(egui::RichText::new(note).size(11.0).color(theme::text_muted()));
    for key in keys.iter().take(SHOWN) {
        let label = key_label(key);
        let resp = crate::editor::file_row(ui, 1, Icon::File, &label, None);
        menu(ui, ws, &resp, &DocSource::BedrockKey(key.clone()));
        if resp.clicked() {
            clicked = Some(source_of(key));
        }
    }
    ws.db_search = state;
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(records: &[(Vec<u8>, Vec<u8>)], query: Query) -> Vec<Vec<u8>> {
        search(records.iter().map(|(k, v)| (k, v.as_slice())), &query)
    }

    #[test]
    fn records_are_found_by_name_and_by_contents() {
        let records = vec![
            (b"portals".to_vec(), b"minecraft:Nether".to_vec()),
            (b"mVillages".to_vec(), vec![0x0a, 0x00, 0xff]),
        ];
        let q = |text: &str, how, hex, values| Query { text: text.into(), how, hex, values };
        assert_eq!(keys(&records, q("village", Match::Contains, false, false)), [b"mVillages".to_vec()]);
        assert_eq!(keys(&records, q("PORTALS", Match::Equals, false, false)), [b"portals".to_vec()]);
        assert_eq!(keys(&records, q("nether", Match::EndsWith, false, true)), [b"portals".to_vec()]);
        assert_eq!(keys(&records, q("0a00", Match::StartsWith, true, true)), [b"mVillages".to_vec()]);
        assert_eq!(keys(&records, q("zz", Match::Contains, true, true)).len(), 0);
        assert_eq!(keys(&records, q("", Match::Contains, false, false)).len(), 2);
    }

    #[test]
    fn only_a_record_of_one_tree_can_be_edited() {
        let tree = NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("a".to_string(), Tag::Byte(1))])) };
        let one = mctk_nbt::to_bytes(&tree, Flavor::Bedrock).unwrap();
        assert!(!read_record(&one).1);
        let two = [one.clone(), one].concat();
        let (root, read_only) = read_record(&two);
        assert!(read_only && root.tag.get("1").is_some());
        let (root, read_only) = read_record(&[8, 1, 2]);
        assert!(read_only && root.tag.get("bytes").is_some());
    }
}
