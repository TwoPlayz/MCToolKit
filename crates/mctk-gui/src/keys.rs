//! The keyboard shortcuts: what each one is, the key it is on (as changed in Settings), the
//! Settings section that changes them and the sheet that lists them.

use std::sync::RwLock;

use eframe::egui::{self, Event, InputState, Key, Modifiers, RichText, Ui};

use crate::theme;

macro_rules! commands {
    ($($cmd:ident, $id:literal, $name:literal, $default:literal, $group:literal;)*) => {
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
    Undo, "undo", "Undo", "Ctrl+Z", "General";
    Redo, "redo", "Redo", "Ctrl+Y", "General";
    RedoToo, "redo2", "Redo (second key)", "Ctrl+Shift+Z", "General";
    SelectAll, "select_all", "Select all", "Ctrl+A", "General";
    Delete, "delete", "Delete", "Delete", "General";
    Find, "find", "Find", "Ctrl+F", "General";
    Help, "help", "Show the shortcuts", "Questionmark", "General";
    ToolSelect, "tool_select", "Select", "V", "World Explorer tools";
    ToolBox, "tool_box", "Box Select", "X", "World Explorer tools";
    ToolFill, "tool_fill", "Fill", "F", "World Explorer tools";
    ToolReplace, "tool_replace", "Replace", "H", "World Explorer tools";
    ToolPlace, "tool_place", "Place", "P", "World Explorer tools";
    ToolBrush, "tool_brush", "Brush", "B", "World Explorer tools";
    ToolBiome, "tool_biome", "Biome", "I", "World Explorer tools";
    ToolEntities, "tool_entities", "Delete Entities", "", "World Explorer tools";
    ToolCloud, "tool_cloud", "Potion Cloud", "C", "World Explorer tools";
    ToolSchematic, "tool_schematic", "Schematic", "O", "World Explorer tools";
    ToolOpen, "tool_open", "Open Chunks", "", "World Explorer tools";
    Cancel, "cancel", "Stop the tool / clear", "Escape", "Placing and moving";
    Rotate, "rotate", "Turn", "R", "Placing and moving";
    Mirror, "mirror", "Mirror", "M", "Placing and moving";
    NudgeWest, "nudge_west", "Nudge west", "Left", "Placing and moving";
    NudgeEast, "nudge_east", "Nudge east", "Right", "Placing and moving";
    NudgeNorth, "nudge_north", "Nudge north", "Up", "Placing and moving";
    NudgeSouth, "nudge_south", "Nudge south", "Down", "Placing and moving";
    NudgeUp, "nudge_up", "Nudge up", "PageUp", "Placing and moving";
    NudgeDown, "nudge_down", "Nudge down", "PageDown", "Placing and moving";
    FaceNorth, "face_north", "Face north", "N", "View and Free Cam";
    Forward, "fly_forward", "Fly forward", "W", "View and Free Cam";
    Back, "fly_back", "Fly back", "S", "View and Free Cam";
    Left, "fly_left", "Fly left", "A", "View and Free Cam";
    Right, "fly_right", "Fly right", "D", "View and Free Cam";
    FlyUp, "fly_up", "Fly up", "Space", "View and Free Cam";
    FlyDown, "fly_down", "Fly down", "Ctrl", "View and Free Cam";
    FlyFast, "fly_fast", "Fly faster", "Shift", "View and Free Cam";
}

/// Shortcuts that are the system's (the clipboard) or the mouse's: listed, not changed.
const FIXED: &[(&str, &str)] = &[
    ("Copy", "Ctrl+C"),
    ("Cut", "Ctrl+X"),
    ("Paste", "Ctrl+V"),
    ("Add to the selection", "Shift+click"),
    ("Paint along", "Alt+drag"),
    ("Look around (3D)", "Right-drag"),
    ("Zoom", "Scroll"),
];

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
        self.save().replace("Questionmark", "?")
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

pub fn in_input(i: &InputState, cmd: Cmd) -> bool {
    let b = get(cmd);
    i.events.iter().any(|e| is_press(e, b))
}

/// Pressed this frame.
pub fn pressed(ctx: &egui::Context, cmd: Cmd) -> bool {
    ctx.input(|i| in_input(i, cmd))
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
    ui.label(RichText::new("Click a key, then press the new one (Esc keeps the old one).").size(13.5).color(theme::text_muted()));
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
            let text = if capture == Some(i) { "Press a key\u{2026}".to_string() } else if b == Binding::default() { "Not set".to_string() } else { b.label() };
            if ui.add_sized([150.0, 24.0], egui::Button::new(text).selected(capture == Some(i))).clicked() {
                ui.data_mut(|d| d.insert_temp(capture_id(), i));
            }
            if b != Binding::parse(default) && ui.button("Reset").clicked() {
                set(saved, cmd, Binding::parse(default));
            }
            if b != Binding::default() && ui.button("Clear").clicked() {
                set(saved, cmd, Binding::default());
            }
            if let Some(o) = clash {
                ui.colored_label(theme::RED, format!("Also \u{201c}{}\u{201d}", o.about().1));
            }
        });
    }
    ui.add_space(10.0);
    ui.label(RichText::new("These stay as they are").font(theme::bold(16.0)));
    for (name, keys) in FIXED {
        ui.label(RichText::new(format!("{name}: {keys}")).color(theme::text_muted()));
    }
    ui.add_space(8.0);
    if !saved.is_empty() && ui.button("Reset all shortcuts").clicked() {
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
    egui::Window::new("Keyboard shortcuts")
        .open(&mut shown)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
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
                    ui.label(RichText::new("Always").font(theme::bold(15.0)));
                    ui.end_row();
                    for (name, keys) in FIXED {
                        ui.label(*name);
                        ui.label(RichText::new(*keys).color(theme::strong()));
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            settings = ui.button("Change in Settings").clicked();
        });
    *open = shown && !settings;
    settings
}
