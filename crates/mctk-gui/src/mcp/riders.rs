//! Riding, in each edition's own form:
//!
//! - Java and the newer console games nest riders in their mount (`Passengers`).
//! - Bedrock keeps every actor apart; the mount lists its riders (`LinksTag`).
//! - The older console games turn it around: the rider holds what it sits on (`Riding`).

use mctk_nbt::{Compound, List, Tag, TagType};
use serde_json::{Value, json};

use super::tools::{current_console, dimension, position, scoped, text};
use crate::edit::chunks::{Base, Editor};
pub use crate::edit::tools::standing_at;
use crate::edit::tools::{self, Bounds};
use crate::workspace::Workspace;

#[derive(Clone, Copy, PartialEq)]
pub enum Riding {
    Nested,
    Linked,
    Reversed,
}

pub fn style(ed: &Editor, at: [f64; 3]) -> Riding {
    let chunk = [(at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16)];
    match ed.base {
        Base::Java { .. } => Riding::Nested,
        Base::Bedrock { .. } => Riding::Linked,
        Base::Console { .. } if current_console(ed, chunk) => Riding::Nested,
        Base::Console { .. } => Riding::Reversed,
    }
}

fn cell(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| v.floor() as i32)
}

fn set_pos(c: &mut Compound, p: [f64; 3]) {
    let kind = c.get("Pos").and_then(Tag::as_list).and_then(|l| l.get(0)).map_or(TagType::Double, |t| if matches!(t, Tag::Float(_)) { TagType::Float } else { TagType::Double });
    let tags = p.iter().map(|v| if kind == TagType::Float { Tag::Float(*v as f32) } else { Tag::Double(*v) }).collect();
    if let Ok(l) = List::from_tags(kind, tags) {
        c.insert("Pos".into(), Tag::List(l));
    }
}

fn compounds(c: &Compound, key: &str) -> Vec<Compound> {
    c.get(key).and_then(Tag::as_list).map(|l| l.iter().filter_map(Tag::as_compound).cloned().collect()).unwrap_or_default()
}

fn put_list(c: &mut Compound, key: &str, items: Vec<Compound>) {
    if items.is_empty() {
        c.shift_remove(key);
    } else if let Ok(l) = List::from_tags(TagType::Compound, items.into_iter().map(Tag::Compound).collect()) {
        c.insert(key.into(), Tag::List(l));
    }
}

fn unique(c: &Compound) -> Option<i64> {
    c.get("UniqueID").and_then(Tag::as_i64)
}

/// The Bedrock riders of `mount`, in seat order: the actors its links name.
pub fn linked_riders(ed: &Editor, mount: &Compound, at: [f64; 3]) -> Vec<Compound> {
    // (A rider sits where its mount is: the chunk and those around it are enough.)
    let c = cell(at);
    let around: Bounds = ([c[0] - 16, c[1] - 32, c[2] - 16], [c[0] + 16, c[1] + 32, c[2] + 16]);
    let all = tools::entities_in(ed, around);
    let mut links = compounds(mount, "LinksTag");
    links.sort_by_key(|l| l.get("linkID").and_then(Tag::as_i64));
    links
        .iter()
        .filter_map(|l| l.get("entityID").and_then(Tag::as_i64))
        .filter_map(|id| all.iter().find(|a| unique(a) == Some(id)).cloned())
        .collect()
}

fn links(ids: &[i64]) -> Vec<Compound> {
    ids.iter()
        .enumerate()
        .map(|(seat, id)| Compound::from([("entityID".to_string(), Tag::Long(*id)), ("linkID".to_string(), Tag::Int(seat as i32))]))
        .collect()
}

/// Where a Bedrock rider is kept: over its mount, so that each has a place of its own to be
/// named by (the game seats it when it loads).
fn seat_pos(mount: [f64; 3], seat: usize) -> [f64; 3] {
    [mount[0], mount[1] + 1.0 + 0.25 * seat as f64, mount[2]]
}

/// Puts the entity standing at `rider` on the one standing at `mount`.
pub(crate) fn mount(ed: &mut Editor, at: [f64; 3], path: &[usize], rider: [f64; 3]) -> Result<Value, String> {
    let r = standing_at(ed, rider).ok_or("no entity stands at rider_pos")?;
    let m = standing_at(ed, at).ok_or("no entity stands at pos")?;
    // (Nor what rides it already: the whole stack would leave the world with it.)
    if at == rider {
        return Err("a mob cannot ride itself".into());
    }
    let failed = || "it could not be moved there".to_string();
    match style(ed, at) {
        Riding::Nested => {
            // (The seat must be there before the rider leaves the world.)
            if tools::rider_at(&mut m.clone(), path).is_none() {
                return Err("there is no rider in that seat".into());
            }
            if !tools::delete_entity_at(ed, rider) {
                return Err(failed());
            }
            let mut found = false;
            let flag = std::cell::Cell::new(false);
            tools::edit_entity_at(ed, at, &|root| {
                if let Some(t) = tools::rider_at(root, path) {
                    let mut all = compounds(t, "Passengers");
                    all.push(r.clone());
                    put_list(t, "Passengers", all);
                    flag.set(true);
                }
            });
            found |= flag.get();
            if !found {
                return Err("there is no rider in that seat".into());
            }
        }
        Riding::Linked => {
            let (Some(mount_id), Some(rider_id)) = (unique(&m), unique(&r)) else { return Err("these actors have no ids to be tied by".into()) };
            if compounds(&r, "LinksTag").iter().any(|l| l.get("entityID").and_then(Tag::as_i64) == Some(mount_id)) {
                return Err("that mob is already riding the other way round".into());
            }
            let mut ids: Vec<i64> = compounds(&m, "LinksTag").iter().filter_map(|l| l.get("entityID").and_then(Tag::as_i64)).collect();
            if ids.contains(&rider_id) {
                return Err("it rides that already".into());
            }
            ids.push(rider_id);
            let mut r = r.clone();
            set_pos(&mut r, seat_pos(at, ids.len() - 1));
            if !tools::delete_entity_at(ed, rider) || tools::add_entities(ed, vec![r]) == 0 {
                return Err(failed());
            }
            tools::edit_entity_at(ed, at, &|e| put_list(e, "LinksTag", links(&ids)));
        }
        Riding::Reversed => {
            let mut top = r.clone();
            if top.contains_key("Riding") {
                return Err("that mob is riding something already".into());
            }
            top.insert("Riding".into(), Tag::Compound(m.clone()));
            set_pos(&mut top, seat_pos(at, 0));
            if !tools::delete_entity_at(ed, rider) || !tools::delete_entity_at(ed, at) || tools::add_entities(ed, vec![top]) == 0 {
                return Err(failed());
            }
        }
    }
    Ok(json!({"mounted": true}))
}

/// Puts a rider taken off beside its mount (which stands at `at`), the `n`th of them; where no chunk is stored there, where
/// the mount is.
fn set_down(ed: &mut Editor, mut r: Compound, at: [f64; 3], n: usize) {
    set_pos(&mut r, [at[0] + 1.5 + n as f64 * 0.25, at[1], at[2]]);
    if tools::add_entities(ed, vec![r.clone()]) == 0 {
        set_pos(&mut r, at);
        tools::add_entities(ed, vec![r]);
    }
}

/// Takes riders off (`delete`: out of the world too); how many.
pub(crate) fn unmount(ed: &mut Editor, at: [f64; 3], path: &[usize], seat: Option<usize>, delete: bool) -> Result<usize, String> {
    let m = standing_at(ed, at).ok_or("no entity stands at pos")?;
    match style(ed, at) {
        Riding::Nested => {
            let off = std::cell::RefCell::new(Vec::<Compound>::new());
            tools::edit_entity_at(ed, at, &|root| {
                let Some(t) = tools::rider_at(root, path) else { return };
                let (go, stay): (Vec<_>, Vec<_>) = compounds(t, "Passengers").into_iter().enumerate().partition(|(i, _)| seat.is_none_or(|s| s == *i));
                put_list(t, "Passengers", stay.into_iter().map(|p| p.1).collect());
                off.borrow_mut().extend(go.into_iter().map(|p| p.1));
            });
            let off = off.into_inner();
            let n = off.len();
            for (i, r) in off.into_iter().enumerate().filter(|_| !delete) {
                set_down(ed, r, at, i);
            }
            Ok(n)
        }
        Riding::Linked => {
            let riders = linked_riders(ed, &m, at);
            let gone: Vec<Compound> = riders.iter().enumerate().filter(|(i, _)| seat.is_none_or(|s| s == *i)).map(|p| p.1.clone()).collect();
            let kept: Vec<i64> = riders.iter().filter_map(unique).filter(|id| !gone.iter().any(|g| unique(g) == Some(*id))).collect();
            let mut off = Vec::new();
            for (i, r) in gone.clone().into_iter().enumerate() {
                let Some(p) = tools::entity_pos(&r) else { continue };
                if tools::delete_entity_at(ed, p) && !delete {
                    off.push((i, r));
                }
            }
            // (Before they are set down: one put in the mount's very place would be found there instead of it.)
            tools::edit_entity_at(ed, at, &|e| put_list(e, "LinksTag", links(&kept)));
            for (i, r) in off {
                set_down(ed, r, at, i);
            }
            Ok(gone.len())
        }
        Riding::Reversed => {
            // What stands in the world is the top rider; what it sits on is inside it.
            let mut top = m.clone();
            let Some(Tag::Compound(mut under)) = top.shift_remove("Riding") else { return Ok(0) };
            set_pos(&mut under, [at[0], at[1] - 1.0, at[2]]);
            if !tools::delete_entity_at(ed, at) {
                return Err("it could not be changed".into());
            }
            tools::add_entities(ed, vec![under]);
            if !delete {
                set_down(ed, top, at, 0);
            }
            Ok(1)
        }
    }
}

pub fn ride(ws: &mut Workspace, args: &Value) -> Result<Value, String> {
    let dim = dimension(args)?;
    let at = position(&args["pos"], "pos")?;
    let path = super::mobs::seats(args);
    let action = text(args, "action")?;
    let rider = if action == "mount" { Some(position(&args["rider_pos"], "rider_pos")?) } else { None };
    let seat = args["seat"].as_u64().map(|v| v as usize);
    let chunk = |p: [f64; 3]| (cell(p)[0].div_euclid(16), cell(p)[2].div_euclid(16));
    let mut chunks = vec![chunk(at)];
    chunks.extend(rider.map(chunk));
    if action == "unmount" {
        // (A rider taken off stands beside its mount, maybe in the next chunk.)
        chunks.push(chunk([at[0] + 3.0, at[1], at[2]]));
    }
    chunks.sort_unstable();
    chunks.dedup();
    let mut out: Result<Value, String> = Err("action is mount, unmount or remove".into());
    scoped(ws, &dim, None, |ws| {
        ws.edit_step("AI change riders", &chunks, false, |ed| {
            if !path.is_empty() && style(ed, at) != Riding::Nested {
                out = Err("here every rider stands on its own: give that rider's own pos, without `rider`".into());
            } else {
                out = match (action, rider) {
                    ("mount", Some(r)) => mount(ed, at, &path, r),
                    ("unmount" | "remove", _) => match unmount(ed, at, &path, seat, action == "remove") {
                        Ok(0) => Err("no rider was found there".into()),
                        Ok(n) => Ok(json!({"riders": n, "note": if action == "remove" { "removed" } else { "now standing beside the mount" }})),
                        Err(e) => Err(e),
                    },
                    _ => return String::new(),
                };
            }
            String::new()
        })
    })?;
    let mut v = out?;
    v["unsaved"] = json!("call save_world to write it");
    Ok(v)
}
