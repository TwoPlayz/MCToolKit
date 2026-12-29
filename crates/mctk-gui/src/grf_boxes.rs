//! The World Explorer's two tools for the boxes a console world's game rules mark out: Game Rule
//! Boxes (named areas, kill zones and the like) and Glide Boosts (what speeds up or lifts a player
//! in the Glide mini game). With one in hand its boxes are on the map, clicks pick them, the picked
//! one has handles of its own (apart from the block selection), and it is written back to the
//! `.grf` as it changes, a step to undo at a time. How the map draws and drags them is in
//! `map_view/rule_boxes.rs`.

use eframe::egui::{self, Color32, Ui, vec2};
use mctk_nbt::Compound;

use crate::grf_view::{children, children_mut, get, name_of, new_rule, number, set, written};
use crate::icons::Icon;
use crate::keys::Cmd;
use crate::map_view::{Corners, Push, RuleBox};
use crate::theme;
use crate::widgets;
use crate::workspace::{DocSource, Workspace};

/// The rule both a boost and an updraft are.
const THERMAL: &str = "ThermalArea";

/// Which of the two tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleTool {
    /// Every box of the game rules but those of the Glide mini game.
    Rules,
    /// The Glide mini game's: its boosts and updrafts.
    Glide,
}

#[derive(Default)]
pub struct State {
    /// The tool in hand, if either is.
    pub tool: Option<RuleTool>,
    /// The one in hand when the map was last drawn, to tell when it is taken up or put down.
    was: Option<RuleTool>,
    /// The `.grf` of the world being shown.
    entry: String,
    /// The picked box, by its place in the rules.
    picked: Option<Vec<usize>>,
    /// The picked box as last read, and the state of the rules it was read from: how it is found
    /// again after an undo, which may have moved it to another place in them.
    known: Option<Area>,
    seen: u64,
    /// The picked box as last given to the map, to tell when it was dragged.
    shown: Option<Corners>,
    /// The boxes the map was given besides the picked one, in its order.
    drawn: Vec<Vec<usize>>,
    /// The kind of box being put down.
    placing: Option<New>,
    /// The blocks that were selected when the tool was taken up: the next new box is there.
    blocks: Option<Corners>,
    /// All that was selected then, given back when the tool is put down.
    kept: Option<Kept>,
    /// A drag on the picked box, or on one of its numbers, is one undo step.
    dragging: bool,
    /// So is typing its name.
    naming: bool,
    /// When an arrow key last moved it: a few in a row are one step too.
    nudged: Option<f64>,
}

/// The block or chunk selection, put away while a box tool is in hand so nothing else acts on it.
struct Kept {
    dimension: String,
    sel_box: Option<Corners>,
    selected: Vec<(i32, i32)>,
}

/// A box of the game rules.
#[derive(Clone, Debug, PartialEq)]
struct Area {
    path: Vec<usize>,
    rule: String,
    name: String,
    corners: Corners,
    thermal: Option<Thermal>,
}

/// What a box of the Glide mini game does. The game has one rule for both kinds: with a speed it
/// is a boost, without one it lifts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Thermal {
    /// Speeds a player up by `speed` blocks a tick, along x (`axis` 0) or z (2); with `both`
    /// whichever way they come through, else only toward the higher numbers (`plus`) or the lower.
    Boost { speed: f64, axis: usize, plus: bool, both: bool },
    /// Lifts them (down, below 0) as far as the height `to` (0: no end), and multiplies the lift of
    /// their wings by `wings`.
    Lift { lift: f64, to: f64, wings: f64 },
}

impl Thermal {
    /// What a rule does, if it is one of these.
    fn read(rule: &Compound) -> Option<Self> {
        if name_of(rule) != THERMAL {
            return None;
        }
        let speed = number(rule, "speedBoost", 0.0);
        if speed <= 0.0 {
            return Some(Thermal::Lift { lift: number(rule, "staticLift", 0.0), to: number(rule, "targetHeight", 0.0), wings: number(rule, "liftForceModifier", 1.0) });
        }
        let way = get(rule, "boostDirection").unwrap_or_default();
        let (both, one) = way.strip_prefix("omni_").map_or((false, way.as_str()), |rest| (true, rest));
        let (axis, plus, both) = match one {
            "plus_x" => (0, true, both),
            "minus_x" => (0, false, both),
            "plus_z" => (2, true, both),
            "minus_z" => (2, false, both),
            // (What the game takes where none is said.)
            _ => (0, true, true),
        };
        Some(Thermal::Boost { speed, axis, plus, both })
    }

    /// The arrow that shows it on the map.
    fn push(self) -> Push {
        match self {
            Thermal::Boost { axis, plus, both, .. } => Push::Along { axis, plus, both },
            Thermal::Lift { lift, to, .. } => Push::Up { down: lift < 0.0, to: (to != 0.0).then_some(to as f32) },
        }
    }
}

/// A boost's direction as the rules spell it.
fn direction(axis: usize, plus: bool, both: bool) -> String {
    format!("{}{}_{}", if both { "omni_" } else { "" }, if plus { "plus" } else { "minus" }, if axis == 0 { "x" } else { "z" })
}

impl Area {
    /// Its color: the game's own for the Glide boxes (orange where any way will do, yellow for one).
    fn color(&self) -> Color32 {
        match (self.thermal, self.rule.as_str()) {
            (Some(Thermal::Boost { both: true, .. }), _) => Color32::from_rgb(255, 150, 45),
            (Some(Thermal::Boost { .. }), _) => Color32::from_rgb(255, 225, 70),
            (Some(Thermal::Lift { lift, .. }), _) if lift < 0.0 => Color32::from_rgb(195, 155, 255),
            (Some(Thermal::Lift { .. }), _) => Color32::from_rgb(130, 230, 240),
            (_, "NamedArea") => Color32::from_rgb(90, 190, 255),
            (_, "Killbox") => Color32::from_rgb(255, 90, 80),
            (_, "PlayerBoundsVolume") => Color32::from_rgb(110, 220, 120),
            _ => Color32::from_rgb(240, 190, 80),
        }
    }

    /// Its kind, what it does in short, and its name if it has one.
    fn label(&self) -> String {
        let kind = match (self.thermal, self.rule.as_str()) {
            (Some(Thermal::Boost { speed, .. }), _) => format!("{} {}", t!("grf_boxes.boost"), written(speed)),
            (Some(Thermal::Lift { lift, to, .. }), _) => {
                let kind = if lift < 0.0 { t!("grf_boxes.downdraft") } else { t!("grf_boxes.updraft") };
                if to == 0.0 { kind.to_string() } else { t!("grf_boxes.to_height", kind = kind, y = written(to)) }
            }
            (_, "NamedArea") => t!("common.area").to_string(),
            (_, "Killbox") => t!("common.kill_zone").to_string(),
            (_, "PlayerBoundsVolume") => t!("grf_boxes.keep_inside").to_string(),
            (_, other) => other.to_string(),
        };
        if self.name.is_empty() { kind } else { format!("{kind}: {}", self.name) }
    }

    /// It as the map draws it.
    fn look(&self) -> RuleBox {
        let (lo, hi) = self.corners;
        RuleBox { lo, hi, color: self.color(), label: self.label(), push: self.thermal.map(Thermal::push) }
    }
}

/// A kind of box to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum New {
    Area,
    KillZone,
    KeepInside,
    Boost,
    Updraft,
}

impl New {
    /// The kinds a tool adds.
    fn of(tool: RuleTool) -> &'static [New] {
        match tool {
            RuleTool::Rules => &[New::Area, New::KillZone, New::KeepInside],
            RuleTool::Glide => &[New::Boost, New::Updraft],
        }
    }

    /// Its name and what it is for.
    fn texts(self) -> (&'static str, &'static str) {
        match self {
            New::Area => (t!("common.area"), t!("grf_boxes.area_tip")),
            New::KillZone => (t!("common.kill_zone"), t!("grf_boxes.players_in_it_die")),
            New::KeepInside => (t!("grf_boxes.keep_inside"), t!("grf_boxes.the_lobby_keeps_players_in_these_untested")),
            New::Boost => (t!("grf_boxes.boost"), t!("grf_boxes.boost_tip")),
            New::Updraft => (t!("grf_boxes.updraft"), t!("grf_boxes.updraft_tip")),
        }
    }

    /// How big one is when it is put down with a click. A boost is as long as it is meant to push
    /// along, `axis`.
    fn size(self, axis: usize) -> [i32; 3] {
        match self {
            New::Area => [16, 8, 16],
            New::KillZone => [9, 4, 9],
            New::KeepInside => [32, 16, 32],
            New::Boost if axis == 0 => [10, 7, 7],
            New::Boost => [7, 7, 10],
            New::Updraft => [5, 20, 5],
        }
    }

    /// The rule for one at `at`; a boost pushes the way the view faces.
    fn rule(self, at: Corners, (axis, plus): (usize, bool)) -> mctk_nbt::Tag {
        let (_, hi) = at;
        let way = direction(axis, plus, false);
        let top = (hi[1] + 1).to_string();
        let mut made = match self {
            New::Area => new_rule("NamedArea", &[]),
            New::KillZone => new_rule("Killbox", &[("name", "Killbox")]),
            New::KeepInside => new_rule("PlayerBoundsVolume", &[]),
            New::Boost => new_rule(THERMAL, &[("speedBoost", "1.5"), ("boostDirection", &way)]),
            New::Updraft => new_rule(THERMAL, &[("staticLift", "0.5"), ("targetHeight", &top)]),
        };
        if let Some(rule) = made.as_compound_mut() {
            set_corners(rule, at);
        }
        made
    }

    /// One as the map draws it on its way to its place (at the world's middle till then).
    fn look(self, facing: (usize, bool)) -> RuleBox {
        let at = ([0; 3], self.size(facing.0).map(|n| n - 1));
        let rule = self.rule(at, facing);
        let rule = rule.as_compound();
        let area = Area { path: Vec::new(), rule: rule.map_or_else(String::new, |r| name_of(r).to_string()), name: String::new(), corners: at, thermal: rule.and_then(Thermal::read) };
        // (Its kind alone: the height it lifts to is not known yet.)
        RuleBox { label: self.texts().0.to_string(), ..area.look() }
    }
}

/// The parameters for the two ends along x, y and z.
const ENDS: [(&str, &str); 3] = [("x0", "x1"), ("y0", "y1"), ("z0", "z1")];

/// As far out as any world goes. A number past it is one the game never set, and is taken as this, so
/// there is always room to move a box.
const FAR: i32 = 30_000_000;

/// The blocks a rule's box covers. The Glide boxes end where their second corner is; the others
/// count the block it is in as theirs.
fn corners(rule: &Compound) -> Option<Corners> {
    let far = name_of(rule) == THERMAL;
    let n = |key: &str| get(rule, key).and_then(|v| v.parse::<f64>().ok());
    let mut out = ([0; 3], [0; 3]);
    for (k, (a, b)) in ENDS.into_iter().enumerate() {
        // Some leave the height out: the whole world's.
        let (a, b) = if k == 1 { (n(a).unwrap_or(0.0), n(b).unwrap_or(if far { 256.0 } else { 255.0 })) } else { (n(a)?, n(b)?) };
        let (low, high) = if a > b { (b, a) } else { (a, b) };
        let [low, high] = [low, high].map(|v| v.clamp(-f64::from(FAR), f64::from(FAR)));
        out.0[k] = low.floor() as i32;
        out.1[k] = if far { high.ceil() as i32 - 1 } else { high.floor() as i32 };
        out.1[k] = out.1[k].max(out.0[k]);
    }
    Some(out)
}

/// Gives a rule's box other corners. Only the numbers that change are written, and by how much
/// they change, so fractions of a block and corners given the other way round stay as they were. An
/// updraft's height to stop at goes along when it moves up or down, or stays at its top.
fn set_corners(rule: &mut Compound, (lo, hi): Corners) {
    let far = i32::from(name_of(rule) == THERMAL);
    let was = corners(rule);
    let value = |rule: &Compound, key: &str| get(rule, key).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    let to = value(rule, "targetHeight").filter(|to| *to != 0.0);
    if let (Some((l, h)), Some(to)) = (was, to) {
        let (low, high) = (lo[1] - l[1], hi[1] - h[1]);
        if high != 0 && (low == high || (to - f64::from(h[1] + 1)).abs() < 1e-6) {
            // (0 is how the rules say there is no such height.)
            let to = to + f64::from(high);
            set(rule, "targetHeight", Some(written(if to == 0.0 { 0.01 } else { to })));
        }
    }
    for (k, (a, b)) in ENDS.into_iter().enumerate() {
        let swapped = value(rule, a).zip(value(rule, b)).is_some_and(|(a, b)| a > b);
        let (low, high) = if swapped { (b, a) } else { (a, b) };
        for (key, now, was) in [(low, lo[k], was.map(|w| w.0[k])), (high, hi[k] + far, was.map(|w| w.1[k] + far))] {
            if was == Some(now) {
                continue;
            }
            let v = match (value(rule, key), was) {
                (Some(v), Some(was)) => v + f64::from(now) - f64::from(was),
                _ => f64::from(now),
            };
            set(rule, key, Some(written(v)));
        }
    }
}

/// The boxes of the rules inside `rule` that are in a dimension.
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
                out.push(Area { path: path.clone(), name: get(r, "name").unwrap_or_default(), rule: name, corners, thermal: Thermal::read(r) });
            }
        }
        areas(r, dimension, path, out);
        path.pop();
    }
}

fn at_mut<'a>(root: &'a mut Compound, path: &[usize]) -> Option<&'a mut Compound> {
    path.iter().try_fold(root, |c, &i| children_mut(c)?.get_mut(i)?.as_compound_mut())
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

/// The document the tool in hand changes: the one Undo and Redo then go through.
pub fn document(ws: &Workspace) -> Option<usize> {
    ws.grf_boxes.tool?;
    ws.docs.iter().position(|d| matches!(&d.source, DocSource::ConsoleEntry(entry) if *entry == ws.grf_boxes.entry))
}

fn dimension_number(name: &str) -> i32 {
    match name {
        "minecraft:the_nether" => -1,
        "minecraft:the_end" => 1,
        _ => 0,
    }
}

/// The boxes of the world shown (both tools'), and the document they are in.
fn read(ws: &mut Workspace) -> Option<(usize, Vec<Area>)> {
    let found = entries(ws);
    if !found.contains(&ws.grf_boxes.entry) {
        ws.grf_boxes.entry = found.iter().find(|n| n.ends_with("GameRules.grf")).or(found.first())?.clone();
        drop_picked(ws);
    }
    let entry = ws.grf_boxes.entry.clone();
    let i = doc(ws, &entry)?;
    let dimension = dimension_number(&ws.map.dimension);
    let mut out = Vec::new();
    areas(ws.docs[i].tree.root.tag.as_compound()?, dimension, &mut Vec::new(), &mut out);
    Some((i, out))
}

/// Whether a box is one of a tool's.
fn is_of(tool: RuleTool, area: &Area) -> bool {
    area.thermal.is_some() == (tool == RuleTool::Glide)
}

/// Forgets which box was picked.
fn drop_picked(ws: &mut Workspace) {
    let s = &mut ws.grf_boxes;
    (s.picked, s.known, s.shown, s.nudged) = (None, None, None, None);
    (s.dragging, s.naming) = (false, false);
    ws.map.rules.pick = None;
}

fn pick(ws: &mut Workspace, path: Vec<usize>) {
    stop_placing(ws);
    drop_picked(ws);
    ws.grf_boxes.picked = Some(path);
}

fn stop_placing(ws: &mut Workspace) {
    ws.grf_boxes.placing = None;
    ws.map.rules.place(None);
}

/// What taking up a box tool, putting it down or changing to the other one brings with it: the
/// block selection is put away meanwhile, and given back after.
fn change_tool(ws: &mut Workspace, from: Option<RuleTool>, to: Option<RuleTool>) {
    drop_picked(ws);
    stop_placing(ws);
    ws.map.rules.clicked = None;
    ws.map.rules.let_go();
    let map = &mut ws.map;
    if from.is_none() {
        let (sel_box, selected) = (map.sel_box.take(), std::mem::take(&mut map.selected));
        map.box_changed();
        (map.sel_entity, map.cloud_edit) = (None, None);
        ws.grf_boxes.blocks = sel_box;
        ws.grf_boxes.kept = Some(Kept { dimension: map.dimension.clone(), sel_box, selected });
    } else if to.is_none() {
        ws.grf_boxes.blocks = None;
        let free = map.sel_box.is_none() && map.selected.is_empty() && map.sel_entity.is_none();
        if let Some(kept) = ws.grf_boxes.kept.take().filter(|k| free && k.dimension == map.dimension) {
            // (As the tool taken up instead takes a box: a biome is set on whole cells.)
            if let Some(b) = kept.sel_box {
                map.take_over(b);
            }
            map.selected = kept.selected;
        }
    }
}

/// Finds the picked box again when the rules were changed from elsewhere (an undo, the GRF
/// editor): its place in them may be another's now, or it may be gone.
fn find_again(ws: &mut Workspace, i: usize, found: &[Area]) {
    if ws.docs[i].tree.generation == ws.grf_boxes.seen {
        return;
    }
    // (What is done next is a step of its own, not more of one that may just have been undone.)
    (ws.grf_boxes.nudged, ws.grf_boxes.dragging, ws.grf_boxes.naming) = (None, false, false);
    let Some(known) = ws.grf_boxes.known.take() else { return };
    let same = found.iter().find(|a| (&a.rule, &a.name, a.corners) == (&known.rule, &known.name, known.corners));
    match same.or_else(|| found.iter().find(|a| a.path == known.path && a.rule == known.rule)) {
        Some(area) => ws.grf_boxes.picked = Some(area.path.clone()),
        None => drop_picked(ws),
    }
}

/// Keeps the map and the rules in step, before the map is drawn: what the pointer and the keys did
/// to the boxes goes to the rules, and the boxes as they are now to the map.
pub fn sync(ui: &Ui, ws: &mut Workspace, shown: bool) {
    // Another tool that was started some other way (a schematic to paste, Move...), or the Prune
    // tab, puts a box tool down as it does the rest.
    let m = &ws.map;
    let other = m.box_mode || m.brush.is_some() || m.paste.is_some() || m.cloud.is_some() || m.place.is_some() || m.moving.is_some() || m.pick_rider.is_some();
    // (And so does a selection made meanwhile, by Search: it is not shown with a box tool in hand, but
    // Fill and Cut would work on it.)
    let selected = ws.grf_boxes.was.is_some() && (m.sel_box.is_some() || m.sel_entity.is_some());
    if !shown || other || selected || ws.console.is_none() {
        ws.grf_boxes.tool = None;
    }
    let (was, tool) = (ws.grf_boxes.was, ws.grf_boxes.tool);
    if was != tool {
        ws.grf_boxes.was = tool;
        change_tool(ws, was, tool);
    }
    ws.map.rules_on = tool.is_some();
    ws.map.rules.boxes.clear();
    let Some(tool) = tool else { return };
    let Some((i, mut found)) = read(ws) else {
        // (No game rules, or no more: there is nothing to pick, but Esc still puts the tool down.)
        drop_picked(ws);
        stop_placing(ws);
        keys(ui, ws, None);
        return;
    };
    find_again(ws, i, &found);
    let before = ws.docs[i].tree.generation;
    let down = ui.input(|input| input.pointer.any_down());
    if let Some(clicked) = ws.map.rules.clicked.take() {
        match clicked.and_then(|n| ws.grf_boxes.drawn.get(n).cloned()) {
            Some(path) => pick(ws, path),
            None => drop_picked(ws),
        }
    }
    let dragged = ws.map.rules.pick.as_ref().map(|b| (b.lo, b.hi)).filter(|new| ws.grf_boxes.shown.is_some_and(|old| old != *new));
    if let (Some(new), Some(path)) = (dragged, ws.grf_boxes.picked.clone()) {
        // A handle was dragged: the whole drag is one undo step.
        change(ui, ws, i, &path, |rule| set_corners(rule, new));
    }
    // (The map has yet to see a handle let go this frame: where it was let go is of the same step.)
    if !down && !ws.map.rules.held() {
        ws.grf_boxes.dragging = false;
    }
    if let (Some(at), Some(new)) = (ws.map.rules.put.take(), ws.grf_boxes.placing) {
        add(ws, i, new, at);
    }
    keys(ui, ws, Some(i));
    if ws.docs[i].tree.generation != before {
        found = read(ws).map_or_else(Vec::new, |r| r.1);
    }
    // A boost on its way to its place faces the way the view does, as that turns.
    if let (Some(New::Boost), Some(b)) = (ws.grf_boxes.placing, &ws.map.rules.new) {
        let fresh = New::Boost.look(ws.map.facing());
        if fresh.push != b.push {
            ws.map.rules.new = Some(fresh);
        }
    }
    let mine = |a: &Area| is_of(tool, a);
    if !found.iter().any(|a| mine(a) && ws.grf_boxes.picked.as_ref() == Some(&a.path)) {
        drop_picked(ws);
    }
    ws.grf_boxes.seen = ws.docs[i].tree.generation;
    ws.grf_boxes.drawn.clear();
    for area in found.into_iter().filter(mine) {
        if ws.grf_boxes.picked.as_ref() == Some(&area.path) {
            ws.grf_boxes.shown = Some(area.corners);
            ws.map.rules.pick = Some(area.look());
            ws.grf_boxes.known = Some(area);
        } else {
            ws.map.rules.boxes.push(area.look());
            ws.grf_boxes.drawn.push(area.path);
        }
    }
}

/// The keys while a box tool is in hand: the arrows and Page Up and Down move the picked box (or
/// the new one) a block, Delete deletes it, and Esc lets go of one thing at a time: the new box,
/// the picked one, then the tool.
fn keys(ui: &Ui, ws: &mut Workspace, i: Option<usize>) {
    let ctx = ui.ctx();
    if ws.map.esc_taken || ctx.wants_keyboard_input() || crate::keys::capturing(ctx) || crate::ctx_menu::any_open(ctx) || ctx.memory(|m| m.any_popup_open()) {
        return;
    }
    let pressed = |c: Cmd| crate::keys::pressed(ctx, c);
    if pressed(Cmd::Cancel) {
        if ws.grf_boxes.placing.is_some() {
            stop_placing(ws);
        } else if ws.grf_boxes.picked.is_some() {
            drop_picked(ws);
        } else {
            // (Put down before the next frame's map, so this press does nothing else to it.)
            ws.grf_boxes.tool = None;
            ctx.request_repaint();
        }
        return;
    }
    let mut by = [0; 3];
    for (key, axis, d) in [(Cmd::NudgeWest, 0, -1), (Cmd::NudgeEast, 0, 1), (Cmd::NudgeNorth, 2, -1), (Cmd::NudgeSouth, 2, 1), (Cmd::NudgeUp, 1, 1), (Cmd::NudgeDown, 1, -1)] {
        if pressed(key) {
            by[axis] += d;
        }
    }
    if ws.grf_boxes.placing.is_some() {
        for (n, d) in ws.map.rules.nudge.iter_mut().zip(by) {
            *n += d;
        }
        return;
    }
    let (Some(i), Some(path)) = (i, ws.grf_boxes.picked.clone()) else { return };
    // (With the pointer over the files on the left, Delete is for the file chosen there.)
    let on_files = ctx.pointer_latest_pos().is_some_and(|p| p.x < ui.max_rect().left());
    if pressed(Cmd::Delete) && !on_files {
        delete(ws, i, &path);
    } else if by != [0; 3] {
        let now = ui.input(|i| i.time);
        let merge = ws.grf_boxes.nudged.is_some_and(|t| now - t < 0.8);
        write(ws, i, &path, merge, |rule| {
            if let Some((lo, hi)) = corners(rule) {
                set_corners(rule, (std::array::from_fn(|k| lo[k] + by[k]), std::array::from_fn(|k| hi[k] + by[k])));
            }
        });
        ws.grf_boxes.nudged = Some(now);
    }
}

/// Changes one rule of the `.grf` in document `i`, as an undo step (or, with `merge`, as part of the
/// last one).
fn write(ws: &mut Workspace, i: usize, path: &[usize], merge: bool, change: impl FnOnce(&mut Compound)) {
    let tree = &mut ws.docs[i].tree;
    let mut tag = tree.root.tag.clone();
    let Some(root) = tag.as_compound_mut() else { return };
    let Some(rule) = at_mut(root, path) else { return };
    change(rule);
    let in_step = tree.generation == ws.grf_boxes.seen;
    tree.replace_tag(tag, merge);
    // (Every box is still in its place: the picked one need not be looked for.)
    if in_step {
        ws.grf_boxes.seen = tree.generation;
    }
}

/// The same for what the pointer drags, on the map or in the panel: one step for as long as its
/// button is held.
fn change(ui: &Ui, ws: &mut Workspace, i: usize, path: &[usize], change: impl FnOnce(&mut Compound)) {
    let merge = ws.grf_boxes.dragging;
    write(ws, i, path, merge, change);
    ws.grf_boxes.dragging = ws.map.rules.held() || ui.input(|input| input.pointer.any_down());
    ws.grf_boxes.nudged = None;
}

/// Adds a box under `LevelRules` and picks it.
fn add(ws: &mut Workspace, i: usize, new: New, at: Corners) {
    let mut made = new.rule(at, ws.map.facing());
    let dimension = dimension_number(&ws.map.dimension);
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
    let Some(rule) = made.as_compound_mut() else { return };
    if new == New::Area {
        // (The game finds an area by its name: each has one of its own.)
        let taken: Vec<String> = list.iter().filter_map(|t| get(t.as_compound()?, "name")).collect();
        let free = (1..).map(|n| format!("Area{n}")).find(|n| !taken.contains(n));
        set(rule, "name", free);
    }
    if dimension != 0 {
        set(rule, "dimension", Some(dimension.to_string()));
    }
    if list.push(made).is_err() {
        return;
    }
    let path = vec![at_level, list.len() - 1];
    ws.docs[i].tree.replace_tag(tag, false);
    pick(ws, path);
}

/// Takes a box out of the rules.
fn delete(ws: &mut Workspace, i: usize, path: &[usize]) {
    let Some((n, parent)) = path.split_last() else { return };
    let tree = &mut ws.docs[i].tree;
    let mut tag = tree.root.tag.clone();
    if let Some(list) = tag.as_compound_mut().and_then(|root| at_mut(root, parent)).and_then(children_mut) {
        list.remove(*n);
        tree.replace_tag(tag, false);
        drop_picked(ws);
    }
}

/// A new box of a kind: where the blocks were that had been selected; else it follows the pointer
/// till a click. The kind's button pressed again stops that.
fn start(ws: &mut Workspace, i: usize, new: New) {
    let again = ws.grf_boxes.placing == Some(new);
    drop_picked(ws);
    stop_placing(ws);
    if again {
        return;
    }
    // (In another dimension than theirs the blocks say nothing about where it is to be. Nor from above, where they did not
    // show: it would be made out of sight.)
    let here = ws.map.in_3d() && ws.grf_boxes.kept.as_ref().is_some_and(|k| k.dimension == ws.map.dimension);
    if let Some(at) = ws.grf_boxes.blocks.take_if(|_| here) {
        add(ws, i, new, at);
    } else {
        ws.grf_boxes.placing = Some(new);
        ws.map.rules.place(Some(new.look(ws.map.facing())));
    }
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

/// What a click does with a box tool in hand, for the status bar (`None` without one).
pub fn hint(ws: &Workspace) -> Option<&'static str> {
    ws.grf_boxes.tool?;
    Some(if ws.grf_boxes.placing.is_some() {
        t!("map_view.click_where_to_put_it_arrow_keys_and_page")
    } else if ws.grf_boxes.picked.is_some() {
        t!("grf_boxes.hint_picked")
    } else {
        t!("grf_boxes.hint_pick")
    })
}

fn muted(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).color(theme::text_muted()).size(12.0)).wrap());
}

/// The side panel's settings of the box tool in hand. False when neither is: the panel is then for
/// something else.
pub fn panel(ui: &mut Ui, ws: &mut Workspace, status: &mut String) -> bool {
    let Some(tool) = ws.grf_boxes.tool.filter(|_| ws.console.is_some()) else { return false };
    let mut left = false;
    contents(ui, ws, tool, status, &mut left);
    // Esc in a box being typed in is for leaving that box: it has done so by now, and is not to put
    // the picked box down as well.
    if left {
        ui.input_mut(|i| crate::keys::consume(i, Cmd::Cancel));
    }
    true
}

/// What is in the panel; `left` is set when a box typed in was left.
fn contents(ui: &mut Ui, ws: &mut Workspace, tool: RuleTool, status: &mut String, left: &mut bool) {
    if tool == RuleTool::Glide {
        muted(ui, t!("grf_boxes.glide_only"));
    }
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
        egui::ComboBox::from_id_salt("grf-box-file").width(ui.available_width() - 8.0).truncate().selected_text(ws.grf_boxes.entry.clone()).show_ui(ui, |ui| {
            for name in files {
                if ui.selectable_label(name == ws.grf_boxes.entry, &name).clicked() {
                    drop_picked(ws);
                    ws.grf_boxes.entry = name;
                }
            }
        });
    }
    muted(ui, t!("grf_boxes.click_a_box_on_the_map_to_pick_it_drag_a"));
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        for &new in New::of(tool) {
            let (name, tip) = new.texts();
            let button = widgets::button(ui, Some(Icon::Plus), name, 0.0, true).on_hover_text(tip);
            if ws.grf_boxes.placing == Some(new) {
                ui.painter().rect_stroke(button.rect, theme::radius(4), egui::Stroke::new(1.5_f32, theme::accent()), egui::StrokeKind::Inside);
            }
            if button.clicked() {
                start(ws, i, new);
            }
        }
    });
    if let Some(area) = found.iter().find(|a| ws.grf_boxes.picked.as_ref() == Some(&a.path)) {
        ui.separator();
        settings(ui, ws, i, area, left);
    }
    ui.separator();
    if !found.iter().any(|a| is_of(tool, a)) {
        muted(ui, t!("grf_boxes.no_boxes_in_this_dimension_yet"));
    }
    ui.scope(|ui| {
        // (Closer together than the panel's buttons: a world can have dozens.)
        let spacing = ui.spacing_mut();
        (spacing.interact_size.y, spacing.item_spacing.y, spacing.button_padding.y) = (24.0, 2.0, 2.0);
        for area in found.iter().filter(|a| is_of(tool, a)) {
            let picked = ws.grf_boxes.picked.as_ref() == Some(&area.path);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(dot, 2.0, area.color());
                // (In a frame that only shows on the picked one, so every name starts at the same place.)
                let label = egui::Button::new(area.label()).selected(picked).stroke(egui::Stroke::NONE).corner_radius(theme::radius(4)).truncate();
                let label = if picked { label } else { label.fill(Color32::TRANSPARENT) };
                if ui.add(label).clicked() {
                    if picked {
                        drop_picked(ws);
                    } else {
                        pick(ws, area.path.clone());
                        ws.map.rules.focus = true;
                    }
                }
            });
        }
    });
    if tool == RuleTool::Rules && found.iter().any(|a| a.thermal.is_some()) {
        muted(ui, t!("grf_boxes.other_tool"));
    }
}

/// One number of the picked box: its name, and a box to drag or type it in. True when it changed. (One
/// outside `range` stays as the world has it till then.)
fn number_box(ui: &mut Ui, (text, tip): (&str, &str), v: &mut f64, range: std::ops::RangeInclusive<f64>, left: &mut bool) -> bool {
    // (Under its name where a long one leaves it no room beside it.)
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(text).color(theme::text_muted())).on_hover_text(tip);
        let r = crate::number::show(ui, v, false, |b| b.speed(0.02).range(range).clamp_existing_to_range(false).max_decimals(3).update_while_editing(false)).on_hover_text(tip);
        *left |= r.lost_focus();
        r.changed()
    })
    .inner
}

/// The picked box's settings: what it does (in the Glide mini game), its name, its corners, and
/// deleting it.
fn settings(ui: &mut Ui, ws: &mut Workspace, i: usize, area: &Area, left: &mut bool) {
    let path = &area.path;
    // (On the light theme's panel the map's bright colors could not be read.)
    let color = if theme::is_light() { area.color().lerp_to_gamma(Color32::BLACK, 0.5) } else { area.color() };
    ui.label(egui::RichText::new(area.label()).color(color).strong());
    // (Three places are as fine as the game's own numbers go.)
    let short = |v: f64| Some(written((v * 1000.0).round() / 1000.0));
    match area.thermal {
        Some(Thermal::Boost { mut speed, axis, plus, both }) => {
            if number_box(ui, (t!("grf_boxes.speed"), t!("grf_boxes.speed_tip")), &mut speed, 0.01..=20.0, left) {
                change(ui, ws, i, path, |rule| set(rule, "speedBoost", short(speed)));
            }
            let mut any = both;
            if widgets::toggle(ui, &mut any, t!("grf_boxes.both_ways"), true).on_hover_text(t!("grf_boxes.both_ways_tip")).changed() {
                change(ui, ws, i, path, |rule| set(rule, "boostDirection", Some(direction(axis, plus, any))));
            }
            let (n, e, s, w) = (t!("map_view.n"), t!("map_view.e"), t!("map_view.s"), t!("common.w"));
            let ends = [format!("{n}\u{2013}{s}"), format!("{w}\u{2013}{e}")];
            // (Both ways, it is only the line they are on that counts.)
            let ways: Vec<(&str, usize, bool)> = if both { vec![(ends[0].as_str(), 2, plus), (ends[1].as_str(), 0, plus)] } else { vec![(n, 2, false), (e, 0, true), (s, 2, true), (w, 0, false)] };
            let mut at = ways.iter().position(|(_, a, p)| (*a, *p) == (axis, plus)).unwrap_or(0);
            let texts: Vec<&str> = ways.iter().map(|w| w.0).collect();
            muted(ui, t!("grf_boxes.direction"));
            if widgets::segmented(ui, &mut at, &texts, 0.0, true) {
                let (_, axis, plus) = ways[at];
                change(ui, ws, i, path, |rule| set(rule, "boostDirection", Some(direction(axis, plus, both))));
            }
        }
        Some(Thermal::Lift { mut lift, mut to, mut wings }) => {
            if number_box(ui, (t!("grf_boxes.lift"), t!("grf_boxes.lift_tip")), &mut lift, -20.0..=20.0, left) {
                change(ui, ws, i, path, |rule| set(rule, "staticLift", short(lift)));
            }
            let mut stops = to != 0.0;
            ui.horizontal_wrapped(|ui| {
                let tip = t!("grf_boxes.stops_at_tip");
                if ui.checkbox(&mut stops, t!("grf_boxes.stops_at")).on_hover_text(tip).changed() {
                    let top = f64::from(area.corners.1[1] + 1);
                    change(ui, ws, i, path, |rule| set(rule, "targetHeight", short(if stops { top } else { 0.0 })));
                } else if stops {
                    let r = crate::number::show(ui, &mut to, false, |b| b.speed(0.2).range(-64.0..=1024.0).clamp_existing_to_range(false).max_decimals(2).update_while_editing(false)).on_hover_text(tip);
                    *left |= r.lost_focus();
                    if r.changed() {
                        change(ui, ws, i, path, |rule| set(rule, "targetHeight", short(to)));
                    }
                }
            });
            if number_box(ui, (t!("grf_boxes.wing_lift"), t!("grf_boxes.wing_lift_tip")), &mut wings, 0.0..=20.0, left) {
                change(ui, ws, i, path, |rule| set(rule, "liftForceModifier", short(wings)));
            }
        }
        None => {}
    }
    if area.rule != "PlayerBoundsVolume" {
        let mut name = area.name.clone();
        ui.horizontal(|ui| {
            muted(ui, t!("common.name"));
            let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY));
            *left |= r.lost_focus();
            if r.changed() {
                // (What is typed at one go is one undo step.)
                let merge = ws.grf_boxes.naming;
                let value = if name.is_empty() && area.thermal.is_some() { None } else { Some(name.clone()) };
                write(ws, i, path, merge, |rule| set(rule, "name", value));
            }
            ws.grf_boxes.naming = r.has_focus() && (r.changed() || ws.grf_boxes.naming);
        });
    }
    muted(ui, t!("grf_boxes.or_type_the_corners"));
    let (mut lo, mut hi) = area.corners;
    let mut changed = false;
    // (Close together: all three are to fit a small window's panel.)
    egui::Grid::new("grf-box-corners").num_columns(4).min_col_width(0.0).spacing(vec2(5.0, 4.0)).show(ui, |ui| {
        for (text, corner) in [(t!("grf_boxes.from"), &mut lo), (t!("grf_boxes.to"), &mut hi)] {
            // (As wide as it is: wrapped, it would be broken up to fit a column that has no width yet.)
            ui.add(egui::Label::new(egui::RichText::new(text).color(theme::text_muted()).size(12.0)).extend());
            for (v, axis) in corner.iter_mut().zip(["X", "Y", "Z"]) {
                let r = crate::number::show(ui, v, true, |b| b.speed(0.2).range(-FAR..=FAR).clamp_existing_to_range(false).update_while_editing(false)).on_hover_text(axis);
                *left |= r.lost_focus();
                changed |= r.changed();
            }
            ui.end_row();
        }
    });
    if changed {
        let new = (std::array::from_fn(|k| lo[k].min(hi[k])), std::array::from_fn(|k| lo[k].max(hi[k])));
        change(ui, ws, i, path, |rule| set_corners(rule, new));
    }
    ui.add_space(2.0);
    let button = widgets::button(ui, Some(Icon::Trash), t!("grf_boxes.delete_box"), 0.0, true);
    let key = crate::keys::label(Cmd::Delete);
    let button = if key.is_empty() { button } else { button.on_hover_text(key) };
    if button.clicked() {
        delete(ws, i, path);
    }
}

/// For screenshots (developer builds): a tool in hand, and what else `spec` says, e.g.
/// `glide;boost=10,70,-40,19,76,-34;updraft=30,64,-40,34,83,-36;pick=1`: boxes added by their
/// corners, and the one picked by its place in the list.
#[cfg(debug_assertions)]
pub fn dev_tool(ws: &mut Workspace, spec: &str) {
    let mut parts = spec.split(';');
    let tool = match parts.next() {
        Some("rules") => RuleTool::Rules,
        Some("glide") => RuleTool::Glide,
        _ => return,
    };
    ws.grf_boxes.tool = Some(tool);
    ws.grf_boxes.was = Some(tool);
    for (what, how) in parts.filter_map(|p| p.split_once('=')) {
        let n: Vec<i32> = how.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let Some((i, found)) = read(ws) else { return };
        let new = match what {
            "area" => New::Area,
            "kill" => New::KillZone,
            "boost" => New::Boost,
            "updraft" => New::Updraft,
            _ => {
                let mine: Vec<Area> = found.into_iter().filter(|a| is_of(tool, a)).collect();
                match (what, n.first().and_then(|n| mine.get(*n as usize))) {
                    ("pick", Some(area)) => pick(ws, area.path.clone()),
                    // (`set` changes the picked box: its parameter `set=name:value`.)
                    ("set", _) => {
                        if let (Some(path), Some((key, value))) = (ws.grf_boxes.picked.clone(), how.split_once(':')) {
                            write(ws, i, &path, false, |rule| set(rule, key, Some(value.to_string())));
                        }
                    }
                    _ => {}
                }
                continue;
            }
        };
        if let [x0, y0, z0, x1, y1, z1] = n[..] {
            add(ws, i, new, ([x0, y0, z0], [x1, y1, z1]));
        }
    }
    let generation = document(ws).map_or(0, |i| ws.docs[i].tree.generation);
    ws.grf_boxes.seen = generation;
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Key, Modifiers, Pos2, RawInput, Rect};
    use mctk_nbt::Tag;

    /// A console world with nothing in it but game rules of these boxes, its explorer showing.
    fn world(rules: Vec<Tag>) -> Workspace {
        let mut ws = Workspace::for_file(std::path::Path::new("GAMEDATA"), "test");
        ws.expanded.clear();
        ws.console = Some(mctk_console::ConsoleSave {
            platform: mctk_console::Platform::Ps3,
            archive: mctk_console::SaveArchive::new(9, Vec::new(), false),
            source: "GAMEDATA".into(),
            gamedata_compressed: false,
        });
        let (packing, mut root) = mctk_console::grf_new(mctk_console::Platform::Ps3);
        let mut level = new_rule("LevelRules", &[]);
        for rule in rules {
            children_mut(level.as_compound_mut().unwrap()).unwrap().push(rule).unwrap();
        }
        children_mut(root.tag.as_compound_mut().unwrap()).unwrap().push(level).unwrap();
        let data = mctk_console::grf_write(packing, &root).unwrap();
        ws.put_grf(None, data).unwrap();
        ws.show_explorer = true;
        ws
    }

    /// The world's boxes in the Overworld.
    fn boxes(ws: &mut Workspace) -> Vec<Area> {
        read(ws).expect("game rules").1
    }

    /// A box's parameter as the rules have it.
    fn parameter(ws: &mut Workspace, path: &[usize], key: &str) -> Option<String> {
        let (i, _) = read(ws)?;
        let mut tag = ws.docs[i].tree.root.tag.clone();
        get(at_mut(tag.as_compound_mut()?, path)?, key)
    }

    fn rule(name: &str, parameters: &[(&str, &str)]) -> Compound {
        new_rule(name, parameters).as_compound().unwrap().clone()
    }

    const BOX: [(&str, &str); 6] = [("x0", "0"), ("y0", "60"), ("z0", "-10"), ("x1", "9"), ("y1", "69"), ("z1", "-1")];

    /// The explorer run without a window, a frame at a time.
    struct App {
        ctx: egui::Context,
        ws: Workspace,
        time: f64,
        /// What the last frame drew.
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl App {
        fn new(ws: Workspace) -> Self {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut app = App { ctx, ws, time: 0.0, shapes: Vec::new() };
            app.ws.map.dev_preset("x=5;z=-5;zoom=0.4");
            (0..3).for_each(|_| app.frame(vec![]));
            app
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 700.0))), time: Some(self.time), events, ..Default::default() };
            let (ws, mut status) = (&mut self.ws, String::new());
            let out = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| crate::explorer_ui::show(ui, ws, &mut status, &mut Default::default()));
            });
            self.shapes = out.shapes;
        }

        /// A key pressed and let go, and the frame after it.
        fn key(&mut self, key: Key) {
            let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }

        fn click(&mut self, pos: Pos2) {
            self.button(pos, true);
            self.button(pos, false);
            self.frame(vec![]);
        }

        /// The picked box, as the map has it.
        fn picked(&self) -> Option<Corners> {
            self.ws.map.rules.pick.as_ref().map(|b| (b.lo, b.hi))
        }
    }

    /// The Glide boxes end where their second corner is, the others with the block it is in; the
    /// corners may be given either way round.
    #[test]
    fn a_rules_box_is_read_as_blocks() {
        assert_eq!(corners(&rule("NamedArea", &BOX)), Some(([0, 60, -10], [9, 69, -1])));
        assert_eq!(corners(&rule(THERMAL, &BOX)), Some(([0, 60, -10], [8, 68, -2])));
        let turned = [("x0", "9.5"), ("y0", "69"), ("z0", "-1"), ("x1", "0.5"), ("y1", "60"), ("z1", "-10")];
        assert_eq!(corners(&rule("NamedArea", &turned)), Some(([0, 60, -10], [9, 69, -1])));
        assert_eq!(corners(&rule(THERMAL, &turned)), Some(([0, 60, -10], [9, 68, -2])), "a block it is partly in is its own");
        assert_eq!(corners(&rule("Killbox", &[("x0", "1"), ("x1", "2"), ("z0", "3"), ("z1", "4")])), Some(([1, 0, 3], [2, 255, 4])), "no height: all of it");
        assert_eq!(corners(&rule("NamedArea", &[("x0", "1"), ("x1", "2")])), None);
        // (Boxes the game never set hold such numbers.)
        assert_eq!(corners(&rule("NamedArea", &[("x0", "NaN"), ("x1", "NaN"), ("z0", "1e-40"), ("z1", "1e-40"), ("y0", "NaN"), ("y1", "NaN")])), Some(([0; 3], [0; 3])));
        let (lo, hi) = corners(&rule(THERMAL, &[("x0", "-1e30"), ("x1", "1e30"), ("z0", "1e30"), ("z1", "1e30")])).unwrap();
        assert_eq!((lo[0], hi[0], lo[2], hi[2]), (-FAR, FAR - 1, FAR, FAR), "with room to move it");
    }

    /// Changing a box writes the sides that moved and nothing else, with their fractions and the
    /// way round they were in.
    #[test]
    fn only_the_sides_that_moved_are_written() {
        let mut r = rule("NamedArea", &[("x0", "9.5"), ("y0", "69"), ("z0", "-1"), ("x1", "0.25"), ("y1", "60"), ("z1", "-10")]);
        let (lo, hi) = corners(&r).unwrap();
        set_corners(&mut r, ([lo[0] - 2, lo[1], lo[2]], [hi[0] + 3, hi[1], hi[2]]));
        let have: Vec<String> = ["x0", "y0", "z0", "x1", "y1", "z1"].iter().map(|k| get(&r, k).unwrap()).collect();
        assert_eq!(have, ["12.5", "69", "-1", "-1.75", "60", "-10"]);
        assert_eq!(corners(&r), Some(([lo[0] - 2, lo[1], lo[2]], [hi[0] + 3, hi[1], hi[2]])));
        // A height left out stays left out till it is changed.
        let mut r = rule("Killbox", &[("x0", "1"), ("x1", "2"), ("z0", "3"), ("z1", "4")]);
        set_corners(&mut r, ([0, 0, 3], [2, 255, 4]));
        assert_eq!((get(&r, "y0"), get(&r, "y1"), get(&r, "x0")), (None, None, Some("0".into())));
        set_corners(&mut r, ([0, 0, 3], [2, 90, 4]));
        assert_eq!((get(&r, "y0"), corners(&r)), (None, Some(([0, 0, 3], [2, 90, 4]))));
    }

    /// An updraft carries the height its lift stops at along when it moves up or down, and keeps it
    /// at its top while it is there; one set elsewhere stays as the box is made taller.
    #[test]
    fn the_height_an_updraft_stops_at_goes_with_it() {
        let made = |to: &str| rule(THERMAL, &[("x0", "0"), ("y0", "60"), ("z0", "0"), ("x1", "5"), ("y1", "80"), ("z1", "5"), ("staticLift", "0.5"), ("targetHeight", to)]);
        let height = |mut r: Compound, (lo, hi): Corners| {
            set_corners(&mut r, (lo, hi));
            assert_eq!(corners(&r), Some((lo, hi)));
            get(&r, "targetHeight").unwrap()
        };
        assert_eq!(height(made("75"), ([0, 67, 0], [4, 86, 4])), "82", "moved up 7");
        assert_eq!(height(made("75"), ([3, 60, 0], [7, 79, 4])), "75", "moved aside");
        assert_eq!(height(made("80"), ([0, 60, 0], [4, 99, 4])), "100", "at the top, which was raised");
        assert_eq!(height(made("75"), ([0, 60, 0], [4, 99, 4])), "75", "the top was raised over it");
        assert_eq!(height(made("0"), ([0, 67, 0], [4, 86, 4])), "0", "none is none still");
    }

    /// A boost is told from an updraft by its speed, and its direction reads as it is written.
    #[test]
    fn boosts_and_updrafts_are_told_apart() {
        for axis in [0, 2] {
            for (plus, both) in [(false, false), (false, true), (true, false), (true, true)] {
                let way = direction(axis, plus, both);
                assert_eq!(Thermal::read(&rule(THERMAL, &[("speedBoost", "1.5"), ("boostDirection", &way)])), Some(Thermal::Boost { speed: 1.5, axis, plus, both }), "{way}");
            }
        }
        assert_eq!((direction(0, true, true), direction(2, false, false)), ("omni_plus_x".into(), "minus_z".into()));
        assert_eq!(Thermal::read(&rule(THERMAL, &[("speedBoost", "2")])), Some(Thermal::Boost { speed: 2.0, axis: 0, plus: true, both: true }), "the game's own choice");
        assert_eq!(Thermal::read(&rule(THERMAL, &[("staticLift", "-0.2"), ("speedBoost", "0")])), Some(Thermal::Lift { lift: -0.2, to: 0.0, wings: 1.0 }));
        assert_eq!(Thermal::read(&rule("NamedArea", &[("speedBoost", "2")])), None);
    }

    /// Each kind of new box is where it was put, does what it is for, and comes back the same from
    /// the written file; Undo takes it out again and Redo puts it back.
    #[test]
    fn new_boxes_are_written_and_undone() {
        let mut ws = world(vec![]);
        ws.grf_boxes.tool = Some(RuleTool::Glide);
        let at = ([-20, 70, 5], [-11, 76, 11]);
        for new in [New::Area, New::KillZone, New::KeepInside, New::Boost, New::Updraft] {
            let (i, before) = read(&mut ws).unwrap();
            add(&mut ws, i, new, at);
            let after = boxes(&mut ws);
            let area = after.last().unwrap().clone();
            assert_eq!((after.len(), area.corners), (before.len() + 1, at), "{new:?}");
            assert_eq!(ws.grf_boxes.picked.as_ref(), Some(&area.path), "a new box is picked");
            match new {
                New::Boost => assert_eq!(area.thermal, Some(Thermal::Boost { speed: 1.5, axis: 2, plus: false, both: false }), "north, as the flat map"),
                New::Updraft => assert_eq!(area.thermal, Some(Thermal::Lift { lift: 0.5, to: 77.0, wings: 1.0 }), "up to its top"),
                _ => assert_eq!(area.thermal, None),
            }
            // As the file would be written, and read again.
            let packing = mctk_console::grf_new(mctk_console::Platform::Ps3).0;
            let data = mctk_console::grf_write(packing, &ws.docs[i].tree.root).unwrap();
            let mut again = Vec::new();
            areas(crate::nbt_view::load(&data).unwrap().1.tag.as_compound().unwrap(), 0, &mut Vec::new(), &mut again);
            assert_eq!(again, after);
        }
        let all = boxes(&mut ws);
        assert_eq!(all[0].name, "Area1");
        for n in (0..all.len()).rev() {
            assert!(ws.can_undo_any());
            ws.undo_any().unwrap();
            assert_eq!(boxes(&mut ws), all[..n]);
        }
        ws.redo_any().unwrap();
        assert_eq!(boxes(&mut ws), all[..1]);
        // Undo in the explorer is for the rules only while one of their tools is in hand.
        ws.grf_boxes.tool = None;
        assert!(!ws.can_undo_any() && !ws.can_redo_any());
    }

    /// The Nether's boxes are kept apart from the Overworld's, and a new one there says so.
    #[test]
    fn boxes_belong_to_a_dimension() {
        let mut ws = world(vec![new_rule("NamedArea", &BOX)]);
        ws.map.dimension = "minecraft:the_nether".into();
        let (i, found) = read(&mut ws).unwrap();
        assert!(found.is_empty());
        add(&mut ws, i, New::KillZone, ([0, 30, 0], [4, 33, 4]));
        assert_eq!(boxes(&mut ws).len(), 1);
        ws.map.dimension = "minecraft:overworld".into();
        assert_eq!(boxes(&mut ws).len(), 1);
    }

    /// The tool by its key on the flat map: it is taken up, shows its own boxes only, a click on
    /// one's name picks it, Esc lets it go and then puts the tool down; what was selected before
    /// is put away meanwhile and given back.
    #[test]
    fn a_box_tool_is_taken_up_and_put_down() {
        let mut far = BOX.to_vec();
        far.extend([("speedBoost", "1.5"), ("boostDirection", "plus_x")]);
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX), new_rule(THERMAL, &far)]));
        assert!(!app.ws.map.rules_on && app.ws.map.rules.boxes.is_empty(), "nothing shows till it is asked for");
        app.ws.map.selected = vec![(3, 4)];
        app.key(Key::U);
        assert!(app.ws.map.rules_on && app.ws.map.selected.is_empty());
        assert_eq!(app.ws.map.rules.boxes.iter().map(|b| b.push.is_some()).collect::<Vec<_>>(), [false], "the area, not the boost");
        app.frame(vec![]);
        let name = app.ws.map.rules.label(Some(0)).expect("its name is on the map");
        app.click(name.center());
        assert_eq!(app.picked(), Some(([0, 60, -10], [9, 69, -1])));
        app.key(Key::Escape);
        assert!(app.picked().is_none() && app.ws.grf_boxes.tool.is_some(), "the first Esc lets the box go");
        app.key(Key::Escape);
        assert!(app.ws.grf_boxes.tool.is_none() && !app.ws.map.rules_on && app.ws.map.rules.boxes.is_empty());
        assert_eq!(app.ws.map.selected, [(3, 4)], "the chunk is selected again");
        // The other tool shows the other boxes, and its key again puts it down.
        app.key(Key::L);
        assert_eq!(app.ws.map.rules.boxes.iter().map(|b| b.push).collect::<Vec<_>>(), [Some(Push::Along { axis: 0, plus: true, both: false })]);
        app.key(Key::L);
        assert!(app.ws.grf_boxes.tool.is_none());
    }

    /// The picked box follows its handles as they are dragged, and the arrow keys; each is one
    /// step to undo. Delete takes it out.
    #[test]
    fn a_picked_box_is_dragged_nudged_and_deleted() {
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX)]));
        app.ws.map.dev_preset("x=5;z=-5;zoom=4");
        app.key(Key::U);
        app.frame(vec![]);
        app.click(app.ws.map.rules.label(Some(0)).unwrap().center());
        app.frame(vec![]);
        let from = app.ws.map.rules.handle(0, true).expect("a handle on its east side");
        app.button(from, true);
        for step in 1..=10 {
            app.frame(vec![Event::PointerMoved(from + vec2(step as f32 * 2.0, 0.0))]);
        }
        app.button(from + vec2(20.0, 0.0), false);
        app.frame(vec![]);
        assert_eq!(app.picked(), Some(([0, 60, -10], [14, 69, -1])), "five blocks at four points each");
        let path = app.ws.grf_boxes.picked.clone().unwrap();
        assert_eq!(parameter(&mut app.ws, &path, "x1").as_deref(), Some("14"));
        for key in [Key::ArrowUp, Key::ArrowUp, Key::PageUp] {
            app.key(key);
        }
        assert_eq!(app.picked(), Some(([0, 61, -12], [14, 70, -3])));
        app.ws.undo_any().unwrap();
        app.frame(vec![]);
        assert_eq!(app.picked(), Some(([0, 60, -10], [14, 69, -1])), "the nudges in a row were one step");
        app.ws.undo_any().unwrap();
        app.frame(vec![]);
        assert_eq!(app.picked(), Some(([0, 60, -10], [9, 69, -1])), "and so was the drag");
        app.key(Key::Delete);
        assert!(app.picked().is_none() && boxes(&mut app.ws).is_empty());
        app.ws.undo_any().unwrap();
        assert_eq!(boxes(&mut app.ws).len(), 1);
    }

    /// A handle let go while the pointer still moves: how far it came in that last frame is not a step
    /// of its own.
    #[test]
    fn a_drag_is_one_step_to_its_end() {
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX)]));
        app.ws.map.dev_preset("x=5;z=-5;zoom=4");
        app.key(Key::U);
        app.frame(vec![]);
        app.click(app.ws.map.rules.label(Some(0)).unwrap().center());
        app.frame(vec![]);
        let from = app.ws.map.rules.handle(0, true).unwrap();
        app.button(from, true);
        app.frame(vec![Event::PointerMoved(from + vec2(20.0, 0.0))]);
        app.frame(vec![Event::PointerMoved(from + vec2(24.0, 0.0))]);
        let end = from + vec2(40.0, 0.0);
        app.frame(vec![Event::PointerMoved(end), Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
        app.frame(vec![]);
        let path = app.ws.grf_boxes.picked.clone().unwrap();
        assert_eq!(parameter(&mut app.ws, &path, "x1").as_deref(), Some("19"), "ten blocks at four points each");
        app.ws.undo_any().unwrap();
        assert!(!app.ws.can_undo_any());
        assert_eq!(parameter(&mut app.ws, &path, "x1").as_deref(), Some("9"));
    }

    /// A handle still held as the tool is put down by its key is let go with it.
    #[test]
    fn a_handle_goes_with_its_tool() {
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX)]));
        app.ws.map.dev_preset("x=5;z=-5;zoom=4");
        app.key(Key::U);
        app.frame(vec![]);
        app.click(app.ws.map.rules.label(Some(0)).unwrap().center());
        app.frame(vec![]);
        let from = app.ws.map.rules.handle(0, true).unwrap();
        app.button(from, true);
        app.frame(vec![Event::PointerMoved(from + vec2(20.0, 0.0))]);
        assert!(app.ws.map.rules.held());
        app.key(Key::U);
        assert!(!app.ws.map.rules_on && !app.ws.map.rules.held());
        app.button(from, false);
    }

    /// A new box follows the pointer till a click puts it down, and is picked then. Esc stops one on
    /// its way without putting the tool down.
    #[test]
    fn a_new_box_is_put_where_the_click_is() {
        let mut app = App::new(world(vec![]));
        app.key(Key::L);
        let (i, _) = read(&mut app.ws).unwrap();
        let at = Pos2::new(600.0, 400.0);
        start(&mut app.ws, i, New::Boost);
        app.key(Key::Escape);
        assert!(app.ws.grf_boxes.placing.is_none() && app.ws.grf_boxes.tool.is_some());
        app.click(at);
        assert!(boxes(&mut app.ws).is_empty());
        start(&mut app.ws, i, New::Updraft);
        app.click(at);
        let found = boxes(&mut app.ws);
        let (lo, hi) = found[0].corners;
        assert_eq!((found.len(), lo[1], [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]), (1, 64, [4, 19, 4]), "at the height of the sea, with no land there");
        assert_eq!(found[0].thermal, Some(Thermal::Lift { lift: 0.5, to: 84.0, wings: 1.0 }));
        assert!(app.ws.grf_boxes.placing.is_none() && app.picked() == Some((lo, hi)));
    }

    /// A new box takes the place of the blocks that were selected, in 3D and in the dimension they are in.
    #[test]
    fn a_new_box_takes_the_place_of_the_selected_blocks() {
        let mut app = App::new(world(vec![]));
        let at = ([3, 60, -9], [8, 66, -4]);
        app.ws.map.sel_box = Some(at);
        app.key(Key::U);
        let (i, _) = read(&mut app.ws).unwrap();
        start(&mut app.ws, i, New::Area);
        assert!(boxes(&mut app.ws).is_empty() && app.ws.grf_boxes.placing == Some(New::Area), "from above they do not show");
        app.ws.map.dev_preset("x=5;z=-5;zoom=16;tilt=1");
        app.ws.map.dimension = "minecraft:the_nether".into();
        start(&mut app.ws, i, New::KillZone);
        assert!(boxes(&mut app.ws).is_empty() && app.ws.grf_boxes.placing == Some(New::KillZone), "the Nether has no such blocks");
        app.ws.map.dimension = "minecraft:overworld".into();
        start(&mut app.ws, i, New::Area);
        assert_eq!(boxes(&mut app.ws).iter().map(|a| a.corners).collect::<Vec<_>>(), [at]);
    }

    /// Picking a box writes nothing, not even where the world has numbers past those the panel offers;
    /// and once the rules file is gone, so is the picked box.
    #[test]
    fn a_picked_box_is_left_as_it_is() {
        let with = |more: &[(&str, &str)]| new_rule(THERMAL, &[&BOX[..], more].concat());
        let boost = with(&[("speedBoost", "25.12345"), ("boostDirection", "plus_x")]);
        let updraft = with(&[("staticLift", "-30"), ("targetHeight", "2000"), ("liftForceModifier", "-2")]);
        let mut app = App::new(world(vec![boost, updraft]));
        app.key(Key::L);
        for area in boxes(&mut app.ws) {
            pick(&mut app.ws, area.path);
            (0..3).for_each(|_| app.frame(vec![]));
            assert!(app.picked().is_some() && !app.ws.can_undo_any());
        }
        app.ws.console.as_mut().unwrap().archive.entries.clear();
        app.frame(vec![]);
        assert!(app.picked().is_none() && app.ws.grf_boxes.tool.is_some());
    }

    /// The words before the corners' numbers stay in one piece, though their column is only as wide as
    /// they are.
    #[test]
    fn the_corners_words_are_not_broken_up() {
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX)]));
        app.key(Key::U);
        let path = boxes(&mut app.ws)[0].path.clone();
        pick(&mut app.ws, path);
        (0..3).for_each(|_| app.frame(vec![]));
        for word in [t!("grf_boxes.from"), t!("grf_boxes.to")] {
            let lines = app.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == word => Some(t.galley.rows.len()),
                _ => None,
            });
            assert_eq!(lines, Some(1), "{word}");
        }
    }

    /// A key pressed just after an undo makes a step of its own. Of two boxes that are the same, the one
    /// picked stays picked as the panel changes it.
    #[test]
    fn a_change_after_an_undo_is_a_step_of_its_own() {
        let mut app = App::new(world(vec![new_rule("Killbox", &BOX), new_rule("Killbox", &BOX)]));
        app.key(Key::U);
        let second = boxes(&mut app.ws)[1].path.clone();
        pick(&mut app.ws, second.clone());
        app.frame(vec![]);
        app.key(Key::ArrowRight);
        app.time += 5.0;
        app.key(Key::ArrowRight);
        app.ws.undo_any().unwrap();
        app.key(Key::ArrowUp);
        assert_eq!(app.picked(), Some(([1, 60, -11], [10, 69, -2])));
        app.ws.undo_any().unwrap();
        app.frame(vec![]);
        assert_eq!(app.picked(), Some(([1, 60, -10], [10, 69, -1])), "back to the first step, not past it");
        app.ws.undo_any().unwrap();
        app.frame(vec![]);
        // (Both are the same again. As the panel does: a change between two frames' maps.)
        pick(&mut app.ws, second.clone());
        app.frame(vec![]);
        let (i, _) = read(&mut app.ws).unwrap();
        write(&mut app.ws, i, &second, false, |rule| set_corners(rule, ([0, 60, -10], [9, 80, -1])));
        app.frame(vec![]);
        assert_eq!((app.ws.grf_boxes.picked.as_ref(), app.picked()), (Some(&second), Some(([0, 60, -10], [9, 80, -1]))));
    }

    /// What Search selects while a box tool is in hand puts the tool down: it is to be seen, and what
    /// was selected before is not to come back in its place.
    #[test]
    fn a_selection_made_meanwhile_puts_the_tool_down() {
        let mut app = App::new(world(vec![new_rule("NamedArea", &BOX)]));
        app.ws.map.sel_box = Some(([0; 3], [4; 3]));
        app.key(Key::U);
        assert!(app.ws.map.sel_box.is_none() && app.ws.map.rules_on);
        app.ws.map.sel_box = Some(([7; 3], [7; 3]));
        app.frame(vec![]);
        assert!(app.ws.grf_boxes.tool.is_none() && !app.ws.map.rules_on);
        assert_eq!(app.ws.map.sel_box, Some(([7; 3], [7; 3])));
    }

    /// Worlds of other editions have neither tool: their keys do nothing.
    #[test]
    fn other_editions_have_no_box_tools() {
        let mut ws = world(vec![new_rule("NamedArea", &BOX)]);
        ws.console = None;
        let mut app = App::new(ws);
        for key in [Key::U, Key::L] {
            app.key(key);
            assert!(app.ws.grf_boxes.tool.is_none() && !app.ws.map.rules_on && app.ws.map.rules.boxes.is_empty());
        }
    }
}
