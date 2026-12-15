//! The boxes a world's game rules mark out (named areas, kill zones and the like), shown in the
//! World Explorer's Edit tab. While they are on, clicks on the map pick boxes, the picked one
//! has handles of its own (apart from the block selection), and it is written back to the `.grf`
//! as it changes.

use eframe::egui::{self, Color32, Ui, vec2};
use mctk_nbt::Compound;

use crate::grf_view::{children, children_mut, get, name_of, new_rule, set};
use crate::icons::Icon;
use crate::theme;
use crate::widgets;
use crate::workspace::{DocSource, Workspace};

type Corners = ([i32; 3], [i32; 3]);

#[derive(Default)]
pub struct State {
    pub on: bool,
    /// The `.grf` of the world being shown.
    entry: String,
    /// The picked box, by its place in the rules.
    picked: Option<Vec<usize>>,
    /// The picked box as last given to the map, to tell when it was dragged.
    shown: Option<Corners>,
    /// The boxes the map was given besides the picked one, in its order.
    drawn: Vec<(Vec<usize>, Corners)>,
    /// The blocks that were selected when the boxes were turned on, for the next new box.
    blocks: Option<Corners>,
    /// A drag on the picked box is one undo step.
    dragging: bool,
}

struct Area {
    path: Vec<usize>,
    rule: String,
    name: String,
    corners: Corners,
}

fn corners(rule: &Compound) -> Option<Corners> {
    let n = |key: &str| get(rule, key).and_then(|v| v.parse::<f64>().ok()).map(|v| v.floor() as i32);
    let (x0, x1, z0, z1) = (n("x0")?, n("x1")?, n("z0")?, n("z1")?);
    // Some leave the height out: the whole world's.
    let (y0, y1) = (n("y0").unwrap_or(0), n("y1").unwrap_or(255));
    Some(([x0.min(x1), y0.min(y1), z0.min(z1)], [x0.max(x1), y0.max(y1), z0.max(z1)]))
}

fn set_corners(rule: &mut Compound, (lo, hi): Corners) {
    let whole = lo[1] == 0 && hi[1] >= 255 && get(rule, "y0").is_none();
    for (key, v) in [("x0", lo[0]), ("y0", lo[1]), ("z0", lo[2]), ("x1", hi[0]), ("y1", hi[1]), ("z1", hi[2])] {
        if !(whole && key.starts_with('y')) {
            set(rule, key, Some(v.to_string()));
        }
    }
}

fn areas(rule: &Compound, dimension: i32, path: &mut Vec<usize>, out: &mut Vec<Area>) {
    let Some(list) = children(rule) else { return };
    for (i, t) in list.iter().enumerate() {
        let Some(r) = t.as_compound() else { continue };
        let name = name_of(r).to_string();
        // (A structure's boxes are measured from the structure, not the world.)
        if matches!(name.as_str(), "GenerateStructure" | "ApplySchematic") {
            continue;
        }
        path.push(i);
        if let Some(corners) = corners(r) {
            if get(r, "dimension").and_then(|d| d.parse::<i32>().ok()).unwrap_or(0) == dimension {
                out.push(Area { path: path.clone(), name: get(r, "name").unwrap_or_default(), rule: name, corners });
            }
        }
        areas(r, dimension, path, out);
        path.pop();
    }
}

fn at_mut<'a>(root: &'a mut Compound, path: &[usize]) -> Option<&'a mut Compound> {
    path.iter().try_fold(root, |c, &i| children_mut(c)?.get_mut(i)?.as_compound_mut())
}

fn color(rule: &str) -> Color32 {
    match rule {
        "NamedArea" => Color32::from_rgb(90, 190, 255),
        "Killbox" => Color32::from_rgb(255, 90, 80),
        "PlayerBoundsVolume" => Color32::from_rgb(110, 220, 120),
        _ => Color32::from_rgb(240, 190, 80),
    }
}

fn label(rule: &str, name: &str) -> String {
    let kind = match rule {
        "NamedArea" => t!("common.area"),
        "Killbox" => t!("common.kill_zone"),
        "PlayerBoundsVolume" => t!("grf_boxes.keep_inside"),
        other => other,
    };
    if name.is_empty() { kind.to_string() } else { format!("{kind}: {name}") }
}

/// The world's `.grf` files.
fn entries(ws: &Workspace) -> Vec<String> {
    ws.console.as_ref().map_or_else(Vec::new, |save| save.archive.entries.iter().map(|e| e.name.clone()).filter(|n| crate::workspace::is_grf_name(n)).collect())
}

/// The open document of `entry`, opened behind the World Explorer when it is not.
fn doc(ws: &mut Workspace, entry: &str) -> Option<usize> {
    let source = DocSource::ConsoleEntry(entry.to_string());
    if let Some(i) = ws.docs.iter().position(|d| d.source == source) {
        return Some(i);
    }
    let (active, explorer) = (ws.active, ws.show_explorer);
    let opened = ws.open_doc(source.clone());
    ws.active = active;
    ws.show_explorer = explorer;
    opened.ok()?;
    ws.docs.iter().position(|d| d.source == source)
}

fn dimension_number(name: &str) -> i32 {
    match name {
        "minecraft:the_nether" => -1,
        "minecraft:the_end" => 1,
        _ => 0,
    }
}

/// The areas of the world shown, and the document they are in.
fn read(ws: &mut Workspace) -> Option<(usize, Vec<Area>)> {
    let found = entries(ws);
    if !found.contains(&ws.grf_boxes.entry) {
        ws.grf_boxes.entry = found.iter().find(|n| n.ends_with("GameRules.grf")).or(found.first())?.clone();
        ws.grf_boxes.picked = None;
    }
    let entry = ws.grf_boxes.entry.clone();
    let i = doc(ws, &entry)?;
    let dimension = dimension_number(&ws.map.dimension);
    let mut out = Vec::new();
    areas(ws.docs[i].tree.root.tag.as_compound()?, dimension, &mut Vec::new(), &mut out);
    Some((i, out))
}

/// Forgets which box was picked.
fn drop_picked(ws: &mut Workspace) {
    ws.grf_boxes.picked = None;
    ws.grf_boxes.shown = None;
    ws.map.rule_pick = None;
}

/// Keeps the map and the rules in step, before the map is drawn.
pub fn sync(ui: &Ui, ws: &mut Workspace, shown: bool) {
    ws.map.rule_boxes.clear();
    let active = ws.grf_boxes.on && shown && ws.console.is_some();
    if active != ws.map.rules_on {
        ws.map.rules_on = active;
        if active {
            // The block selection is put away, so nothing else acts on it meanwhile.
            ws.grf_boxes.blocks = ws.map.sel_box.take();
            ws.map.selected.clear();
            ws.map.box_mode = false;
        }
    }
    if !active {
        drop_picked(ws);
        return;
    }
    let Some((i, found)) = read(ws) else { return };
    let down = ui.input(|input| input.pointer.any_down());
    if let Some(clicked) = ws.map.rule_clicked.take() {
        match clicked.and_then(|n| ws.grf_boxes.drawn.get(n).cloned()) {
            Some((path, _)) => pick(ws, path),
            None => drop_picked(ws),
        }
    }
    let picked = ws.grf_boxes.picked.as_ref().and_then(|path| found.iter().position(|a| &a.path == path));
    if picked.is_none() {
        drop_picked(ws);
    }
    let mut found = found;
    if let Some(at) = picked {
        let dragged = ws.map.rule_pick.as_ref().map(|r| (r.0, r.1)).filter(|&new| ws.grf_boxes.shown.is_some_and(|old| old != new));
        if let Some(new) = dragged {
            // A handle was dragged: the whole drag is one undo step.
            let merge = ws.grf_boxes.dragging && down;
            let path = found[at].path.clone();
            write(ws, i, &path, merge, |rule| set_corners(rule, new));
            ws.grf_boxes.dragging = down;
            found[at].corners = new;
        }
        let area = &found[at];
        ws.map.rule_pick = Some((area.corners.0, area.corners.1, color(&area.rule), label(&area.rule, &area.name)));
        ws.grf_boxes.shown = Some(area.corners);
    }
    if !down {
        ws.grf_boxes.dragging = false;
    }
    ws.grf_boxes.drawn.clear();
    for (n, area) in found.into_iter().enumerate() {
        if picked != Some(n) {
            ws.map.rule_boxes.push((area.corners.0, area.corners.1, color(&area.rule), label(&area.rule, &area.name)));
            ws.grf_boxes.drawn.push((area.path, area.corners));
        }
    }
}

/// Changes one rule of the `.grf` in document `i`, as an undo step.
fn write(ws: &mut Workspace, i: usize, path: &[usize], merge: bool, change: impl FnOnce(&mut Compound)) {
    let tree = &mut ws.docs[i].tree;
    let mut tag = tree.root.tag.clone();
    let Some(root) = tag.as_compound_mut() else { return };
    let Some(rule) = at_mut(root, path) else { return };
    change(rule);
    tree.replace_tag(tag, merge);
}

/// Adds a box rule under `LevelRules` and picks it.
fn add(ws: &mut Workspace, i: usize, rule: &str, at: Corners) {
    let tree = &mut ws.docs[i].tree;
    let mut tag = tree.root.tag.clone();
    let Some(root) = tag.as_compound_mut() else { return };
    let level = |root: &Compound| children(root).and_then(|l| l.iter().position(|r| r.as_compound().is_some_and(|r| name_of(r) == "LevelRules")));
    if level(root).is_none() {
        let Some(list) = children_mut(root) else { return };
        if list.push(new_rule("LevelRules", &[])).is_err() {
            return;
        }
    }
    let Some(at_level) = level(root) else { return };
    let Some(list) = at_mut(root, &[at_level]).and_then(children_mut) else { return };
    let mut made = new_rule(rule, &[]);
    let Some(c) = made.as_compound_mut() else { return };
    if rule != "PlayerBoundsVolume" {
        set(c, "name", Some(if rule == "Killbox" { "Killbox".into() } else { format!("Area{}", list.len() + 1) }));
    }
    set_corners(c, at);
    let dimension = dimension_number(&ws.map.dimension);
    if dimension != 0 {
        set(c, "dimension", Some(dimension.to_string()));
    }
    if list.push(made).is_err() {
        return;
    }
    let path = vec![at_level, list.len() - 1];
    ws.docs[i].tree.replace_tag(tag, false);
    pick(ws, path);
}

fn pick(ws: &mut Workspace, path: Vec<usize>) {
    drop_picked(ws);
    ws.grf_boxes.picked = Some(path);
}

/// A world without game rules gets an empty `requiredGameRules.grf`.
fn create(ws: &mut Workspace, status: &mut String) {
    let (packing, root) = mctk_console::grf_new(mctk_console::Platform::Ps3);
    let explorer = ws.show_explorer;
    let active = ws.active;
    let result = mctk_console::grf_write(packing, &root).map_err(|e| e.to_string()).and_then(|data| ws.put_grf(None, data));
    ws.show_explorer = explorer;
    ws.active = active;
    if let Err(e) = result {
        *status = e;
    }
}

/// The part of the Edit tab's side panel for the boxes.
pub fn panel(ui: &mut Ui, ws: &mut Workspace, status: &mut String) {
    if ws.console.is_none() {
        return;
    }
    let mut on = ws.grf_boxes.on;
    if widgets::toggle(ui, &mut on, t!("grf_boxes.game_rule_boxes"), true).changed() {
        ws.grf_boxes.on = on;
    }
    if !ws.grf_boxes.on {
        return;
    }
    let muted = |ui: &mut Ui, text: &str| {
        ui.add(egui::Label::new(egui::RichText::new(text).color(theme::text_muted()).size(12.0)).wrap());
    };
    if entries(ws).is_empty() {
        muted(ui, t!("grf_boxes.this_world_has_no_game_rules_file"));
        if widgets::button(ui, Some(Icon::Plus), t!("grf_boxes.add_requiredgamerules_grf"), 0.0, true).clicked() {
            create(ws, status);
        }
        return;
    }
    let Some((i, found)) = read(ws) else {
        muted(ui, t!("grf_boxes.the_game_rules_file_could_not_be_opened"));
        return;
    };
    let files = entries(ws);
    if files.len() > 1 {
        egui::ComboBox::from_id_salt("grf-box-file").selected_text(ws.grf_boxes.entry.clone()).show_ui(ui, |ui| {
            for name in files {
                if ui.selectable_label(name == ws.grf_boxes.entry, &name).clicked() {
                    drop_picked(ws);
                    ws.grf_boxes.entry = name;
                }
            }
        });
    }
    muted(ui, t!("grf_boxes.click_a_box_on_the_map_to_pick_it_drag_a"));
    // A new box: the blocks that were selected, else one round the middle of the view.
    let blocks = ws.grf_boxes.blocks;
    let at = blocks.unwrap_or_else(|| {
        let (x, z) = (ws.map.center.x.floor() as i32, ws.map.center.y.floor() as i32);
        ([x - 8, 60, z - 8], [x + 7, 75, z + 7])
    });
    ui.horizontal_wrapped(|ui| {
        for (text, rule, tip) in [
            (t!("common.area"), "NamedArea", t!("grf_boxes.a_named_area_from_the_blocks_selected")),
            (t!("common.kill_zone"), "Killbox", t!("grf_boxes.players_in_it_die")),
            (t!("grf_boxes.keep_inside"), "PlayerBoundsVolume", t!("grf_boxes.the_lobby_keeps_players_in_these_untested")),
        ] {
            if widgets::button(ui, Some(Icon::Plus), text, 0.0, true).on_hover_text(tip).clicked() {
                add(ws, i, rule, at);
                ws.grf_boxes.blocks = None;
            }
        }
    });
    ui.add_space(4.0);
    if found.is_empty() {
        muted(ui, t!("grf_boxes.no_boxes_in_this_dimension_yet"));
    }
    for area in &found {
        let picked = ws.grf_boxes.picked.as_ref() == Some(&area.path);
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(dot, 2.0, color(&area.rule));
            if ui.selectable_label(picked, label(&area.rule, &area.name)).clicked() {
                if picked {
                    drop_picked(ws);
                } else {
                    pick(ws, area.path.clone());
                    let (lo, hi) = area.corners;
                    ws.map.center = vec2((lo[0] + hi[0] + 1) as f32 / 2.0, (lo[2] + hi[2] + 1) as f32 / 2.0);
                }
            }
        });
    }
    let Some(area) = found.iter().find(|a| ws.grf_boxes.picked.as_ref() == Some(&a.path)) else { return };
    ui.separator();
    muted(ui, t!("grf_boxes.or_type_the_corners"));
    if area.rule != "PlayerBoundsVolume" {
        let mut name = area.name.clone();
        ui.horizontal(|ui| {
            muted(ui, t!("common.name"));
            if ui.text_edit_singleline(&mut name).changed() {
                write(ws, i, &area.path, true, |rule| set(rule, "name", Some(name.clone())));
            }
        });
    }
    let (mut lo, mut hi) = area.corners;
    let mut changed = false;
    for (text, corner) in [(t!("grf_boxes.from"), &mut lo), (t!("grf_boxes.to"), &mut hi)] {
        ui.horizontal(|ui| {
            muted(ui, text);
            for v in corner.iter_mut() {
                changed |= ui.add(egui::DragValue::new(v)).changed();
            }
        });
    }
    if changed {
        let down = ui.input(|input| input.pointer.any_down());
        let new = ([lo[0].min(hi[0]), lo[1].min(hi[1]), lo[2].min(hi[2])], [lo[0].max(hi[0]), lo[1].max(hi[1]), lo[2].max(hi[2])]);
        let merge = ws.grf_boxes.dragging && down;
        write(ws, i, &area.path, merge, |rule| set_corners(rule, new));
        ws.grf_boxes.dragging = down;
    }
    ui.horizontal_wrapped(|ui| {
        if widgets::button(ui, Some(Icon::Trash), t!("grf_boxes.delete_box"), 0.0, true).clicked() {
            let tree = &mut ws.docs[i].tree;
            let mut tag = tree.root.tag.clone();
            let mut parent = area.path.clone();
            if let (Some(n), Some(root)) = (parent.pop(), tag.as_compound_mut()) {
                if let Some(list) = at_mut(root, &parent).and_then(children_mut) {
                    list.remove(n);
                    tree.replace_tag(tag, false);
                    drop_picked(ws);
                }
            }
        }
        if ui.button(t!("common.undo")).on_hover_text(t!("grf_boxes.undoes_the_last_change_to_the_game_rules")).clicked() {
            ws.docs[i].tree.undo();
        }
    });
}
