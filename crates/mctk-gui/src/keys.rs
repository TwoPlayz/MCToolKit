//! The keyboard shortcuts: what each one is, the key it is on (as changed in Settings), the
//! Settings section that changes them and the sheet that lists them.

use std::sync::RwLock;

use eframe::egui::{self, Event, InputState, Key, Modifiers, RichText, Ui};

use crate::theme;

macro_rules! commands {
    ($($cmd:ident, $id:literal, $name:expr, $default:literal, $group:expr;)*) => {
        /// Something a key does.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Cmd { $($cmd),* }

        impl Cmd {
            pub const ALL: &'static [Cmd] = &[$(Cmd::$cmd),*];
            /// How it is saved, its name, the key it starts on and the group it is listed in.
            fn about(self) -> (&'static str, &'static str, &'static str, &'static str) {
                match self { $(Cmd::$cmd => ($id, $name, $default, $group)),* }
            }
        }
    };
}

commands! {
    Undo, "undo", t!("common.undo"), "Ctrl+Z", t!("common.general");
    Redo, "redo", t!("common.redo"), "Ctrl+Y", t!("common.general");
    RedoToo, "redo2", t!("keys.redo_second_key"), "Ctrl+Shift+Z", t!("common.general");
    SelectAll, "select_all", t!("keys.select_all"), "Ctrl+A", t!("common.general");
    Delete, "delete", t!("common.delete"), "Delete", t!("common.general");
    Find, "find", t!("common.find"), "Ctrl+F", t!("common.general");
    Help, "help", t!("keys.show_the_shortcuts"), "Questionmark", t!("common.general");
    ToolSelect, "tool_select", t!("common.select"), "V", t!("keys.world_explorer_tools");
    ToolBox, "tool_box", t!("common.box_select"), "X", t!("keys.world_explorer_tools");
    ToolRules, "tool_rules", t!("grf_boxes.game_rule_boxes"), "U", t!("keys.world_explorer_tools");
    ToolGlide, "tool_glide", t!("grf_boxes.glide"), "L", t!("keys.world_explorer_tools");
    ToolFill, "tool_fill", t!("common.fill"), "G", t!("keys.world_explorer_tools");
    ToolReplace, "tool_replace", t!("common.replace"), "H", t!("keys.world_explorer_tools");
    ToolPlace, "tool_place", t!("common.place"), "P", t!("keys.world_explorer_tools");
    ToolBrush, "tool_brush", t!("common.brush"), "B", t!("keys.world_explorer_tools");
    ToolBiome, "tool_biome", t!("common.biome"), "I", t!("keys.world_explorer_tools");
    ToolEntities, "tool_entities", t!("common.delete_entities"), "", t!("keys.world_explorer_tools");
    ToolCloud, "tool_cloud", t!("common.potion_cloud"), "C", t!("keys.world_explorer_tools");
    ToolSchematic, "tool_schematic", t!("keys.schematic"), "O", t!("keys.world_explorer_tools");
    ToolOpen, "tool_open", t!("common.open_chunks"), "", t!("keys.world_explorer_tools");
    ToolPick, "tool_pick", t!("keys.take_what_is_under_the_pointer"), "E", t!("keys.world_explorer_tools");
    BrushSmaller, "brush_smaller", t!("keys.smaller_brush"), "OpenBracket", t!("keys.world_explorer_tools");
    BrushBigger, "brush_bigger", t!("keys.bigger_brush"), "CloseBracket", t!("keys.world_explorer_tools");
    Confirm, "confirm", t!("keys.do_it_the_tools_main_button"), "Enter", t!("keys.placing_and_moving");
    Cancel, "cancel", t!("keys.stop_the_tool_clear"), "Escape", t!("keys.placing_and_moving");
    Rotate, "rotate", t!("common.turn"), "R", t!("keys.placing_and_moving");
    Mirror, "mirror", t!("common.mirror"), "M", t!("keys.placing_and_moving");
    NudgeWest, "nudge_west", t!("keys.nudge_west"), "Left", t!("keys.placing_and_moving");
    NudgeEast, "nudge_east", t!("keys.nudge_east"), "Right", t!("keys.placing_and_moving");
    NudgeNorth, "nudge_north", t!("keys.nudge_north"), "Up", t!("keys.placing_and_moving");
    NudgeSouth, "nudge_south", t!("keys.nudge_south"), "Down", t!("keys.placing_and_moving");
    NudgeUp, "nudge_up", t!("keys.nudge_up"), "PageUp", t!("keys.placing_and_moving");
    NudgeDown, "nudge_down", t!("keys.nudge_down"), "PageDown", t!("keys.placing_and_moving");
    FaceNorth, "face_north", t!("keys.face_north"), "N", t!("keys.view_and_free_cam");
    Focus, "focus", t!("keys.focus_on_the_selection"), "F", t!("keys.view_and_free_cam");
    Forward, "fly_forward", t!("keys.fly_forward"), "W", t!("keys.view_and_free_cam");
    Back, "fly_back", t!("keys.fly_back"), "S", t!("keys.view_and_free_cam");
    Left, "fly_left", t!("keys.fly_left"), "A", t!("keys.view_and_free_cam");
    Right, "fly_right", t!("keys.fly_right"), "D", t!("keys.view_and_free_cam");
    FlyUp, "fly_up", t!("keys.fly_up"), "Space", t!("keys.view_and_free_cam");
    FlyDown, "fly_down", t!("keys.fly_down"), "Ctrl", t!("keys.view_and_free_cam");
    FlyFast, "fly_fast", t!("keys.fly_faster"), "Shift", t!("keys.view_and_free_cam");
}

/// Shortcuts that are the system's (the clipboard) or the mouse's: listed, not changed.
fn fixed() -> [(&'static str, &'static str); 9] {
    [
    (t!("common.copy"), "Ctrl+C"),
    (t!("common.cut"), "Ctrl+X"),
    (t!("common.paste"), "Ctrl+V"),
    (t!("keys.add_to_the_selection"), "Shift+click"),
    (t!("keys.paint_along"), "Alt+drag"),
    (t!("keys.look_around_3d"), "Right-drag"),
    (t!("keys.orbit_3d"), "Alt+drag"),
    (t!("keys.move_the_view"), "Middle-drag"),
    (t!("common.zoom"), "Scroll"),
]
}

/// A key with what is held with it; no key at all for a held key that is only Ctrl, Shift or
/// Alt. All empty: not bound.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Binding {
    key: Option<Key>,
    command: bool,
    shift: bool,
    alt: bool,
}

impl Binding {
    fn parse(text: &str) -> Binding {
        let mut b = Binding::default();
        for part in text.split('+') {
            match part {
                "Ctrl" => b.command = true,
                "Shift" => b.shift = true,
                "Alt" => b.alt = true,
                k => b.key = Key::from_name(k),
            }
        }
        b
    }

    fn save(self) -> String {
        let held = [(self.command, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift")];
        let parts: Vec<&str> = held.iter().filter(|h| h.0).map(|h| h.1).chain(self.key.map(Key::name)).collect();
        parts.join("+")
    }

    pub fn label(self) -> String {
        self.save().replace("Questionmark", "?").replace("OpenBracket", "[").replace("CloseBracket", "]")
    }

    /// Whether pressing `key` with `m` held is this shortcut. One with Ctrl wants exactly
    /// what it names; one without only that Ctrl is not held.
    fn matches(self, key: Key, m: Modifiers) -> bool {
        if self.key != Some(key) {
            return false;
        }
        if self.command {
            m.command && m.shift == self.shift && m.alt == self.alt
        } else {
            !m.command && (!self.alt || m.alt) && (!self.shift || m.shift)
        }
    }
}

/// The bindings that differ from the ones they start on.
static CHANGED: RwLock<Vec<(Cmd, Binding)>> = RwLock::new(Vec::new());

pub fn get(cmd: Cmd) -> Binding {
    let changed = CHANGED.read().ok().and_then(|c| c.iter().find(|c| c.0 == cmd).map(|c| c.1));
    changed.unwrap_or_else(|| Binding::parse(cmd.about().2))
}

/// The key's name, for tooltips and hints.
pub fn label(cmd: Cmd) -> String {
    get(cmd).label()
}

/// Every command with the keys it is on under `saved`, and its group.
pub fn list(saved: &[(String, String)]) -> Vec<(&'static str, String, &'static str)> {
    Cmd::ALL
        .iter()
        .map(|c| {
            let (id, _, default, group) = c.about();
            (id, saved.iter().find(|s| s.0 == id).map_or_else(|| default.to_string(), |s| s.1.clone()), group)
        })
        .collect()
}

/// Puts `command` on `keys` in `saved` ("" for none, `None` or "default" for its usual keys).
pub fn rebind(saved: &mut Vec<(String, String)>, command: &str, keys: Option<&str>) -> Result<(), String> {
    let cmd = Cmd::ALL.iter().find(|c| c.about().0 == command).ok_or_else(|| format!("there is no command `{command}` (see get_settings)"))?;
    let keys = keys.filter(|k| *k != "default");
    if let Some(k) = keys.filter(|k| !k.is_empty()) {
        let unknown = k.split('+').find(|p| !matches!(*p, "Ctrl" | "Shift" | "Alt") && Key::from_name(p).is_none());
        if let Some(p) = unknown {
            return Err(format!("there is no key `{p}` (examples: G, Ctrl+Shift+Z, PageUp, Space, F5)"));
        }
    }
    saved.retain(|s| s.0 != command);
    if let Some(k) = keys {
        let binding = Binding::parse(k).save();
        if binding != cmd.about().2 {
            saved.push((command.to_string(), binding));
        }
    }
    apply(saved);
    Ok(())
}

/// Takes the changed bindings as saved (name, keys).
pub fn apply(saved: &[(String, String)]) {
    if let Ok(mut changed) = CHANGED.write() {
        *changed = saved.iter().filter_map(|(id, keys)| Cmd::ALL.iter().find(|c| c.about().0 == id).map(|c| (*c, Binding::parse(keys)))).collect();
    }
}

fn is_press(e: &Event, b: Binding) -> bool {
    matches!(e, Event::Key { key, pressed: true, modifiers, .. } if b.matches(*key, *modifiers))
}

/// How a key press reads, to compare with a binding's label.
pub fn pressed_label(key: Key, m: Modifiers) -> String {
    Binding { key: Some(key), command: m.command, shift: m.shift, alt: m.alt }.label()
}

/// Whether keys belong to something else than what is chosen on the page: to a text box, or to a dialog. (egui's own
/// `wants_keyboard_input` is also true after a plain click on a row.)
pub fn are_taken(ctx: &egui::Context) -> bool {
    let typed_in = ctx.memory(|m| m.focused()).is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
    typed_in || ctx.memory(|m| m.top_modal_layer().is_some())
}

pub fn in_input(i: &InputState, cmd: Cmd) -> bool {
    let b = get(cmd);
    i.events.iter().any(|e| is_press(e, b))
}

/// Pressed this frame.
pub fn pressed(ctx: &egui::Context, cmd: Cmd) -> bool {
    ctx.input(|i| in_input(i, cmd))
}

/// Pressed this frame, once for each press however long the key is held.
pub fn pressed_once(ctx: &egui::Context, cmd: Cmd) -> bool {
    let b = get(cmd);
    ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Key { repeat: false, .. }) && is_press(e, b)))
}

/// Pressed this frame, and taken so nothing else sees it.
pub fn consume(i: &mut InputState, cmd: Cmd) -> bool {
    let b = get(cmd);
    let before = i.events.len();
    i.events.retain(|e| !is_press(e, b));
    i.events.len() != before
}

/// Held down (other keys may be held too).
pub fn down(i: &InputState, cmd: Cmd) -> bool {
    let b = get(cmd);
    let m = i.modifiers;
    let held = (!b.command || m.command) && (!b.shift || m.shift) && (!b.alt || m.alt);
    match b.key {
        Some(k) => held && i.key_down(k),
        None => held && (b.command || b.shift || b.alt),
    }
}

/// The command whose key is being chosen in Settings.
fn capture_id() -> egui::Id {
    egui::Id::new("keys-capture")
}

pub fn capturing(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<usize>(capture_id())).is_some()
}

pub fn stop_capture(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_temp::<usize>(capture_id()));
}

/// The key pressed for the command being changed, once there is one.
fn captured(ui: &Ui, cmd: Cmd) -> Option<Binding> {
    let held_id = capture_id().with("held");
    let held_only = matches!(cmd, Cmd::FlyUp | Cmd::FlyDown | Cmd::FlyFast);
    let (events, m) = ui.input(|i| (i.events.clone(), i.modifiers));
    for e in events {
        let ctrl = |key| Some(Binding { key: Some(key), command: true, ..Default::default() });
        match e {
            // (Ctrl+C, X and V arrive as these.)
            Event::Copy => return ctrl(Key::C),
            Event::Cut => return ctrl(Key::X),
            Event::Paste(_) => return ctrl(Key::V),
            Event::Key { key, pressed: true, modifiers, .. } => {
                return Some(Binding { key: Some(key), command: modifiers.command, shift: modifiers.shift && key != Key::Questionmark, alt: modifiers.alt });
            }
            _ => {}
        }
    }
    // A held key may be Ctrl, Shift or Alt on its own: taken when it is let go.
    if held_only {
        let now = Binding { key: None, command: m.command, shift: m.shift, alt: m.alt };
        let before = ui.data(|d| d.get_temp::<(bool, bool, bool)>(held_id));
        if m.command || m.shift || m.alt {
            ui.data_mut(|d| d.insert_temp(held_id, (now.command, now.shift, now.alt)));
        } else if let Some((command, shift, alt)) = before {
            ui.data_mut(|d| d.remove_temp::<(bool, bool, bool)>(held_id));
            return Some(Binding { key: None, command, shift, alt });
        }
    }
    None
}

/// The Settings section: each shortcut with its key, changed by clicking it and pressing the
/// new one. Returns true when something changed.
pub fn settings_ui(ui: &mut Ui, saved: &mut Vec<(String, String)>) -> bool {
    let mut changed = false;
    let capture = ui.data(|d| d.get_temp::<usize>(capture_id()));
    let mut set = |saved: &mut Vec<(String, String)>, cmd: Cmd, b: Binding| {
        let (id, _, default, _) = cmd.about();
        saved.retain(|s| s.0 != id);
        if b != Binding::parse(default) {
            saved.push((id.to_string(), b.save()));
        }
        apply(saved);
        changed = true;
    };
    if let Some(cmd) = capture.and_then(|i| Cmd::ALL.get(i).copied()) {
        if let Some(b) = captured(ui, cmd) {
            // (Escape alone leaves the key as it was, except for the command it belongs to.)
            if b != Binding::parse("Escape") || cmd == Cmd::Cancel {
                set(saved, cmd, b);
            }
            ui.data_mut(|d| d.remove_temp::<usize>(capture_id()));
        }
        ui.ctx().request_repaint();
    }
    ui.label(RichText::new(t!("keys.click_a_key_then_press_the_new_one_esc")).size(13.5).color(theme::text_muted()));
    let mut group = "";
    for (i, &cmd) in Cmd::ALL.iter().enumerate() {
        let (_, name, default, g) = cmd.about();
        if g != group {
            group = g;
            ui.add_space(10.0);
            ui.label(RichText::new(g).font(theme::bold(16.0)));
        }
        let b = get(cmd);
        let clash = Cmd::ALL.iter().find(|&&o| o != cmd && b != Binding::default() && get(o) == b);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(220.0, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(220.0);
                ui.label(name);
            });
            let text = if capture == Some(i) { t!("keys.press_a_key").to_string() } else if b == Binding::default() { t!("keys.not_set").to_string() } else { b.label() };
            if ui.add_sized([150.0, 24.0], egui::Button::new(text).selected(capture == Some(i))).clicked() {
                ui.data_mut(|d| d.insert_temp(capture_id(), i));
            }
            if b != Binding::parse(default) && ui.button(t!("common.reset")).clicked() {
                set(saved, cmd, Binding::parse(default));
            }
            if b != Binding::default() && ui.button(t!("common.clear")).clicked() {
                set(saved, cmd, Binding::default());
            }
            if let Some(o) = clash {
                ui.colored_label(theme::RED, t!("keys.also", value = o.about().1));
            }
        });
    }
    ui.add_space(10.0);
    ui.label(RichText::new(t!("keys.these_stay_as_they_are")).font(theme::bold(16.0)));
    for (name, keys) in fixed() {
        ui.label(RichText::new(format!("{name}: {keys}")).color(theme::text_muted()));
    }
    ui.add_space(8.0);
    if !saved.is_empty() && ui.button(t!("keys.reset_all_shortcuts")).clicked() {
        saved.clear();
        apply(saved);
        changed = true;
    }
    ui.add_space(20.0);
    changed
}

/// The sheet listing every shortcut. Returns true when Settings was asked for.
pub fn sheet(ctx: &egui::Context, open: &mut bool) -> bool {
    let mut settings = false;
    let mut shown = *open;
    let height = (ctx.screen_rect().height() - 140.0).max(160.0);
    egui::Window::new(t!("keys.keyboard_shortcuts"))
        .open(&mut shown)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, crate::motion::window_offset(ctx, "keys-sheet"))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                egui::Grid::new("keys-sheet").num_columns(2).spacing([40.0, 4.0]).show(ui, |ui| {
                    let mut group = "";
                    for &cmd in Cmd::ALL {
                        let (_, name, _, g) = cmd.about();
                        if get(cmd) == Binding::default() {
                            continue;
                        }
                        if g != group {
                            group = g;
                            ui.label(RichText::new(g).font(theme::bold(15.0)));
                            ui.end_row();
                        }
                        ui.label(name);
                        ui.label(RichText::new(label(cmd)).color(theme::strong()));
                        ui.end_row();
                    }
                    ui.label(RichText::new(t!("keys.always")).font(theme::bold(15.0)));
                    ui.end_row();
                    for (name, keys) in fixed() {
                        ui.label(name);
                        ui.label(RichText::new(keys).color(theme::strong()));
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            settings = ui.button(t!("keys.change_in_settings")).clicked();
        });
    *open = shown && !settings;
    settings
}
