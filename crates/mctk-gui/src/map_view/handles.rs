//! The handles of a box on the map, for the one that is selected and for those of the game rules: a square on each side, a
//! circle for the whole box over the ground, and arrows above it for up and down. Dragged, each stays under the pointer.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};

use super::{Camera, MapFrame, MapView};

/// A box as its lowest and its highest block, both inside it.
pub type Corners = ([i32; 3], [i32; 3]);

/// How near (in points) the pointer has to be to a handle to take hold of it.
const REACH: f32 = 14.0;

/// What a handle of a box moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Grip {
    /// One side: its axis, and whether it is the one with the higher number.
    Side(usize, bool),
    /// The whole box over the ground, at its height.
    Level,
    /// The whole box up and down.
    Height,
}

impl Grip {
    /// The box with this handle moved by so many blocks along x, y and z: a side moves alone and
    /// stops at the one across from it (a box is never less than a block thick).
    pub fn moved(self, (mut lo, mut hi): Corners, by: [i32; 3]) -> Corners {
        match self {
            Grip::Side(axis, true) => hi[axis] = (hi[axis] + by[axis]).max(lo[axis]),
            Grip::Side(axis, false) => lo[axis] = (lo[axis] + by[axis]).min(hi[axis]),
            Grip::Level | Grip::Height => {
                for k in 0..3 {
                    lo[k] += by[k];
                    hi[k] += by[k];
                }
            }
        }
        (lo, hi)
    }
}

/// A handle of a box as it was last drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct Handle {
    pub grip: Grip,
    /// Where on screen, and the place in the world it stands for.
    pub at: Pos2,
    world: [f32; 3],
    /// How far on screen a block along its axis goes; for the whole box, along x and along z.
    /// (The flat map's drags go by these.)
    step: Vec2,
    step_z: Vec2,
}

/// A handle being dragged.
#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
    pub handle: Handle,
    /// The box as it was.
    pub was: Corners,
    /// Where the pointer took hold of it: on screen, and how far from it in the world (with the blocks shown).
    from: Pos2,
    from_world: Option<[f32; 3]>,
}

impl Drag {
    /// Takes hold of the handle the button went down on, if it was on one.
    pub fn start(handles: &[Handle], was: Corners, response: &egui::Response, cam: Option<Camera>) -> Option<Drag> {
        // (Where the button went down: by the time it counts as a drag the pointer is further.)
        let from = response.ctx.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos())?;
        let handle = under_pointer(handles, from)?;
        let from_world = cam.and_then(|cam| {
            let (eye, dir) = cam.ray(from);
            under(eye, dir, handle.grip, handle.world)
        });
        Some(Drag { handle, was, from, from_world })
    }

    /// How many blocks along x, y and z the pointer, now at `p`, has moved it, in whole steps of `cell` blocks. `None` past
    /// the horizon, where there is no place under the pointer.
    pub fn by(&self, p: Pos2, cam: Option<Camera>, cell: i32) -> Option<[i32; 3]> {
        // With the blocks shown the handle stays under the pointer's ray, however far off it
        // is; the flat map has one scale all over.
        let moved: [f32; 3] = match (cam, self.from_world) {
            (Some(cam), Some(start)) => {
                let (eye, dir) = cam.ray(p);
                let now = under(eye, dir, self.handle.grip, self.handle.world)?;
                std::array::from_fn(|k| now[k] - start[k])
            }
            _ => self.flat(p)?,
        };
        Some(moved.map(|v| (v.clamp(-4096.0, 4096.0) / cell as f32).round() as i32 * cell))
    }

    /// How many blocks the pointer at `p` has moved the handle on the flat map.
    fn flat(&self, p: Pos2) -> Option<[f32; 3]> {
        let (moved, a, b) = (p - self.from, self.handle.step, self.handle.step_z);
        let mut by = [0.0; 3];
        match self.handle.grip {
            Grip::Side(axis, _) => by[axis] = moved.dot(a) / a.length_sq().max(1e-3),
            Grip::Level => {
                // The pointer's movement as so many blocks of x and of z on screen.
                let det = a.x * b.y - b.x * a.y;
                if det.abs() < 1e-3 {
                    return None;
                }
                by[0] = (moved.x * b.y - b.x * moved.y) / det;
                by[2] = (a.x * moved.y - moved.x * a.y) / det;
            }
            // (There is no up and down on it.)
            Grip::Height => return None,
        }
        Some(by)
    }
}

/// The handle a place on screen is on.
pub(super) fn under_pointer(handles: &[Handle], p: Pos2) -> Option<Handle> {
    handles.iter().filter(|h| h.at.distance(p) < REACH).min_by(|a, b| a.at.distance(p).total_cmp(&b.at.distance(p))).copied()
}

/// How far from `at` the upright, or level, line through it along `axis` comes nearest the ray from
/// `eye` along `dir`: where the pointer is on the line a side is dragged along. `None` where that is
/// behind the eye, or the ray runs along the line.
fn along_axis(eye: [f32; 3], dir: [f32; 3], at: [f32; 3], axis: usize) -> Option<f32> {
    // The line: `at` with `s` more on the axis; the ray: eye + t dir. (From `at` on, not from the middle of the world: a
    // million blocks out that was a block off.)
    let w: [f32; 3] = std::array::from_fn(|k| at[k] - eye[k]);
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (b, c, d, e) = (dir[axis], dot(dir, dir), w[axis], dot(dir, w));
    let denom = c - b * b;
    if denom < 1e-5 || e - b * d <= 0.0 {
        return None;
    }
    Some((b * e - c * d) / denom)
}

/// How far from a handle at `at` the pointer (the ray from `eye` along `dir`) is on what that moves along: its
/// axis, or the level it is on. Seen from the side a level is no more than a line: the box then
/// moves sideways only, in the upright plane that faces the eye.
fn under(eye: [f32; 3], dir: [f32; 3], grip: Grip, at: [f32; 3]) -> Option<[f32; 3]> {
    let mut by = [0.0; 3];
    match grip {
        Grip::Side(axis, _) => by[axis] = along_axis(eye, dir, at, axis)?,
        Grip::Height => by[1] = along_axis(eye, dir, at, 1)?,
        Grip::Level => {
            let to = [at[0] - eye[0], at[1] - eye[1], at[2] - eye[2]];
            let level = (to[0] * to[0] + to[2] * to[2]).sqrt();
            let t = if to[1].abs() > 0.12 * level {
                to[1] / dir[1]
            } else {
                (to[0] * to[0] + to[2] * to[2]) / (to[0] * dir[0] + to[2] * dir[2])
            };
            if !t.is_finite() || t <= 0.0 || t > 4000.0 {
                return None;
            }
            (by[0], by[2]) = (dir[0] * t - to[0], dir[2] * t - to[2]);
        }
    }
    Some(by)
}

/// The handles of a box: one on each side (on the flat map the four that show), one for the whole
/// box over the ground and, in 3D, one above it for up and down. One whose way of moving points at
/// the eye is left out: no movement of the pointer would mean it.
pub(super) fn of((lo, hi): Corners, cam: Option<&Camera>, project: &impl Fn([f32; 3]) -> Option<Pos2>) -> Vec<Handle> {
    // (The highest block's far side is one further.)
    let (l, h) = (lo.map(|v| v as f32), hi.map(|v| v as f32 + 1.0));
    let middle: [f32; 3] = std::array::from_fn(|k| (l[k] + h[k]) / 2.0);
    let step = |c: [f32; 3], axis: usize| {
        let mut next = c;
        next[axis] += 1.0;
        project(c).zip(project(next)).map(|(a, b)| (a, b - a))
    };
    let across = |c: [f32; 3], axis: usize| match cam {
        Some(cam) => {
            let eye = cam.eye();
            let to = [c[0] - eye[0], c[1] - eye[1], c[2] - eye[2]];
            let len = to.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-3);
            (to[axis] / len).abs() < 0.97
        }
        None => axis != 1,
    };
    let mut out = Vec::new();
    for axis in 0..3 {
        for max in [false, true] {
            let mut c = middle;
            c[axis] = if max { h[axis] } else { l[axis] };
            if let Some((at, step)) = step(c, axis).filter(|_| across(c, axis)) {
                out.push(Handle { grip: Grip::Side(axis, max), at, world: c, step, step_z: Vec2::ZERO });
            }
        }
    }
    if let (Some((at, x)), Some((_, z))) = (step(middle, 0), step(middle, 2)) {
        out.push(Handle { grip: Grip::Level, at, world: middle, step: x, step_z: z });
    }
    let top = [middle[0], h[1], middle[2]];
    if let Some((at, y)) = step(top, 1).filter(|_| cam.is_some() && across(top, 1)) {
        out.push(Handle { grip: Grip::Height, at: at - vec2(0.0, 28.0), world: top, step: y, step_z: Vec2::ZERO });
    }
    out
}

/// Draws the handles inside `bounds`. The one held, or else the one the pointer is on, is lit, and the pointer shows how it
/// moves.
pub(super) fn draw(p: &egui::Painter, bounds: Rect, handles: &[Handle], held: Option<Grip>, pointer: Option<Pos2>) {
    let near = pointer.and_then(|q| under_pointer(handles, q)).map(|h| h.grip);
    for h in handles.iter().filter(|h| bounds.contains(h.at)) {
        let hot = held.or(near) == Some(h.grip);
        let fill = if hot { Color32::from_rgb(80, 220, 255) } else { Color32::WHITE };
        let side = if hot { 12.0 } else { 9.0 };
        let edge = Stroke::new(1.0_f32, Color32::from_black_alpha(160));
        let cursor = match h.grip {
            Grip::Side(..) => {
                let r = Rect::from_center_size(h.at, vec2(side, side));
                p.rect_filled(r, 2.0, fill);
                p.rect_stroke(r, 2.0, edge, StrokeKind::Inside);
                slant(h.step)
            }
            Grip::Level => {
                p.circle(h.at, side * 0.7, fill, edge);
                egui::CursorIcon::Move
            }
            Grip::Height => {
                // Two arrow heads, one up and one down.
                for d in [-1.0, 1.0] {
                    let y = |v: f32| h.at.y + d * v * side / 9.0;
                    let half = side * 0.62;
                    p.add(egui::Shape::convex_polygon(vec![pos2(h.at.x, y(9.0)), pos2(h.at.x - half, y(2.0)), pos2(h.at.x + half, y(2.0))], fill, edge));
                }
                egui::CursorIcon::ResizeVertical
            }
        };
        if hot {
            p.ctx().set_cursor_icon(cursor);
        }
    }
}

/// The pointer for a side that moves along `step` on screen.
fn slant(step: Vec2) -> egui::CursorIcon {
    // (Whole eighths of a turn: a line looks the same from both ends.)
    let turn = (step.angle() / std::f32::consts::FRAC_PI_4).round().rem_euclid(4.0) as i32;
    match turn {
        0 => egui::CursorIcon::ResizeHorizontal,
        1 => egui::CursorIcon::ResizeNwSe,
        2 => egui::CursorIcon::ResizeVertical,
        _ => egui::CursorIcon::ResizeNeSw,
    }
}

impl MapView {
    /// Drags a side of the box selected, or all of it up and down, by the handle taken hold of. True while it has the drag
    /// (which else moves the map).
    pub(super) fn box_drag_input(&mut self, response: &egui::Response) -> bool {
        if response.drag_started_by(egui::PointerButton::Primary) {
            self.box_drag = self.sel_box.and_then(|b| Drag::start(&self.handles, b, response, self.camera));
        }
        let Some(drag) = self.box_drag else { return false };
        // (A biome's box goes by whole cells of 4 blocks.)
        let cell = if self.biome_tool() { 4 } else { 1 };
        // (Let go of with a key meanwhile, the box stays away.)
        let by = response.interact_pointer_pos().and_then(|p| drag.by(p, self.camera, cell));
        if let Some(mut by) = by.filter(|_| self.sel_box.is_some()) {
            // (Up and down it stops at the ends of the world, as high as it was: past them it would lose a layer.)
            if drag.handle.grip == Grip::Height {
                by[1] = by[1].min(self.heights.1 - drag.was.1[1]).max(self.heights.0 - drag.was.0[1]);
            }
            self.sel_box = Some(self.fitted(drag.handle.grip.moved(drag.was, by)));
        }
        if !response.dragged() {
            self.box_drag = None;
            self.selected.clear();
        }
        true
    }

    /// The handles of the box selected, in Box Select and the other tools for a box, once both its corners are set.
    pub(super) fn draw_box_handles(&mut self, p: &egui::Painter, frame: &MapFrame, view3d: Option<Camera>) {
        self.handles.clear();
        let tool = !self.rules_on && self.box_mode && self.paste.is_none() && self.brush.is_none();
        let (true, Some(b), Some(cam)) = (tool, self.whole_box(), view3d) else { return };
        // (Over the ground it goes with the arrow keys. A biome set on every height has no top or bottom to drag.)
        let every_height = self.biome_tool() && self.biome.every_height();
        self.handles = of(b, Some(&cam), &|c| cam.project(c).map(|(s, _)| s));
        self.handles.retain(|h| match h.grip {
            Grip::Level => false,
            Grip::Side(1, _) | Grip::Height => !every_height,
            Grip::Side(..) => true,
        });
        draw(p, frame.rect, &self.handles, self.box_drag.map(|d| d.handle.grip), self.pointer_on(frame));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::BoxTool;
    use super::*;

    /// A camera south of the middle of the world and above it, looking north at it.
    pub fn camera(pitch: f32) -> Camera {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        Camera { target: [0.0, 70.0, 0.0], yaw: 0.0, pitch, dist: 40.0, rect, fov: crate::street_view::FOV_Y }
    }

    /// A side moves alone and stops a block short of turning the box inside out; the whole box
    /// moves as it is.
    #[test]
    fn a_handle_moves_its_side_or_the_whole_box() {
        let was = ([0, 60, 0], [9, 69, 9]);
        assert_eq!(Grip::Side(0, true).moved(was, [3, 0, 0]), ([0, 60, 0], [12, 69, 9]));
        assert_eq!(Grip::Side(1, false).moved(was, [0, -4, 0]), ([0, 56, 0], [9, 69, 9]));
        assert_eq!(Grip::Side(2, true).moved(was, [0, 0, -50]), ([0, 60, 0], [9, 69, 0]), "one block is left");
        assert_eq!(Grip::Level.moved(was, [5, 0, -5]), ([5, 60, -5], [14, 69, 4]));
        assert_eq!(Grip::Height.moved(was, [0, 7, 0]), ([0, 67, 0], [9, 76, 9]));
    }

    /// Every handle that shows moves by the blocks the pointer was moved over: to where the place
    /// five blocks along is drawn, five blocks, near or far, and far from the middle of the world too.
    #[test]
    fn a_handle_follows_the_pointer_in_3d() {
        for (pitch, out) in [0.05f32, 0.4, 0.9, 1.4].into_iter().flat_map(|pitch| [(pitch, 0), (pitch, 4_000_000)]) {
            let mut cam = camera(pitch);
            // (Turned a little, but for the one nearly level: sideways is along x then.)
            (cam.target[0], cam.target[2], cam.yaw) = (out as f32, -out as f32, if pitch < 0.1 { 0.0 } else { 0.7 });
            let handles = of(([out - 4, 66, -out - 6], [out + 3, 73, -out + 5]), Some(&cam), &|c| cam.project(c).map(|(s, _)| s));
            assert!(handles.len() >= 5, "{} handles at {pitch}", handles.len());
            for h in handles {
                let axes: &[usize] = match h.grip {
                    Grip::Side(axis, _) => &[[0, 1, 2][axis]],
                    Grip::Height => &[1],
                    // (Nearly level with it, the box only goes sideways.)
                    Grip::Level if pitch < 0.1 => &[0],
                    Grip::Level => &[0, 2],
                };
                let mut there = h.world;
                axes.iter().for_each(|&k| there[k] += 5.0);
                let from = cam.project(h.world).unwrap().0;
                let to = cam.project(there).unwrap().0;
                let at = |p| {
                    let (eye, dir) = cam.ray(p);
                    under(eye, dir, h.grip, h.world).expect("a place under the pointer")
                };
                let (a, z) = (at(from), at(to));
                for k in 0..3 {
                    let want = if axes.contains(&k) { 5.0 } else { 0.0 };
                    assert!((z[k] - a[k] - want).abs() < 0.2, "{:?} at {pitch}: {} along {k}", h.grip, z[k] - a[k]);
                }
            }
        }
    }

    /// Straight down, a box has no handles for up and down (they would lie on the middle one).
    #[test]
    fn from_above_there_is_no_up_and_down() {
        let cam = camera(std::f32::consts::FRAC_PI_2);
        let handles = of(([-4, 66, -6], [3, 73, 5]), Some(&cam), &|c| cam.project(c).map(|(s, _)| s));
        assert!(handles.iter().all(|h| !matches!(h.grip, Grip::Side(1, _) | Grip::Height)), "{handles:?}");
        assert_eq!(handles.len(), 5);
    }

    /// The flat map's drags go by its scale.
    #[test]
    fn a_handle_follows_the_pointer_on_the_flat_map() {
        let handle = |grip, step, step_z| Handle { grip, at: pos2(100.0, 100.0), world: [0.0; 3], step, step_z };
        let drag = |handle| Drag { handle, was: ([0; 3], [0; 3]), from: pos2(100.0, 100.0), from_world: None };
        let side = drag(handle(Grip::Side(2, true), vec2(0.0, 4.0), Vec2::ZERO));
        assert_eq!(side.by(pos2(130.0, 121.0), None, 1), Some([0, 0, 5]));
        assert_eq!(side.by(pos2(130.0, 121.0), None, 4), Some([0, 0, 4]));
        let whole = drag(handle(Grip::Level, vec2(4.0, 0.0), vec2(0.0, 4.0)));
        assert_eq!(whole.by(pos2(112.0, 92.0), None, 1), Some([3, 0, -2]));
    }

    /// The map with Box Select in hand, run frame by frame.
    struct Page {
        ctx: egui::Context,
        map: MapView,
        cam: Camera,
    }

    impl Page {
        fn frame(&mut self, event: egui::Event) {
            let (map, cam) = (&mut self.map, self.cam);
            let input = egui::RawInput { screen_rect: Some(cam.rect), events: vec![event], ..Default::default() };
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    let response = ui.allocate_rect(cam.rect, egui::Sense::click_and_drag());
                    map.box_drag_input(&response);
                    let frame = MapFrame { rect: cam.rect, center: Vec2::ZERO, zoom: 16.0, response, hover: None, street: true, yaw: 0.0 };
                    map.draw_box_handles(ui.painter(), &frame, Some(cam));
                });
            });
        }

        /// The box after a handle was dragged so many blocks: to where the place that far along is drawn.
        fn drag(&mut self, grip: Grip, blocks: f32) -> Corners {
            self.frame(egui::Event::PointerMoved(pos2(1.0, 1.0)));
            let h = *self.map.handles.iter().find(|h| h.grip == grip).expect("its handle");
            let mut there = h.world;
            there[if let Grip::Side(axis, _) = grip { axis } else { 1 }] += blocks;
            let to = h.at + (self.cam.project(there).unwrap().0 - self.cam.project(h.world).unwrap().0);
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            for e in [egui::Event::PointerMoved(h.at), button(h.at, true), egui::Event::PointerMoved(h.at.lerp(to, 0.5)), egui::Event::PointerMoved(to), button(to, false)] {
                self.frame(e);
            }
            assert!(self.map.box_drag.is_none(), "let go of");
            self.map.sel_box.expect("the box")
        }
    }

    /// The arrows above the box selected move all of it up and down, and it stops at the top and the bottom of the world with
    /// all its layers. A biome's box goes by its cells, and one for every height has nowhere to go.
    #[test]
    fn the_arrows_move_the_selected_box_up_and_down() {
        let cam = camera(0.4);
        let mut map = MapView::new(std::path::PathBuf::new(), crate::world::Edition::Java);
        map.camera = Some(cam);
        map.start_box_tool(BoxTool::Select);
        let was = ([-4, 66, -6], [3, 73, 5]);
        map.sel_box = Some(was);
        let mut page = Page { ctx: Default::default(), map, cam };
        assert_eq!(page.drag(Grip::Height, 5.0), ([-4, 71, -6], [3, 78, 5]));
        assert_eq!(page.drag(Grip::Height, -5.0), was);
        assert_eq!(page.drag(Grip::Side(0, true), 3.0), ([-4, 66, -6], [6, 73, 5]), "a side goes alone");
        page.map.sel_box = Some(was);
        page.map.heights = (60, 79);
        assert_eq!(page.drag(Grip::Height, 12.0), ([-4, 72, -6], [3, 79, 5]));
        assert_eq!(page.drag(Grip::Height, -16.0), ([-4, 60, -6], [3, 67, 5]));
        // Let go of by a key with the button still down, it does not come back.
        page.map.sel_box = Some(was);
        page.frame(egui::Event::PointerMoved(pos2(1.0, 1.0)));
        let at = page.map.handles.iter().find(|h| h.grip == Grip::Height).expect("its handle").at;
        page.frame(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        page.frame(egui::Event::PointerMoved(at + vec2(0.0, 40.0)));
        assert!(page.map.box_drag.is_some() && page.map.sel_box != Some(was));
        page.map.clear_selection();
        page.frame(egui::Event::PointerMoved(at + vec2(0.0, 60.0)));
        assert_eq!(page.map.sel_box, None);
        page.frame(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        page.map.start_box_tool(BoxTool::Biome);
        page.map.set_box(was);
        assert_eq!(page.map.sel_box, Some(([-4, 64, -8], [3, 75, 7])));
        assert_eq!(page.drag(Grip::Height, 5.0), ([-4, 68, -8], [3, 79, 7]));
        page.map.biome.full = true;
        page.frame(egui::Event::PointerMoved(pos2(1.0, 1.0)));
        assert!(!page.map.handles.is_empty() && page.map.handles.iter().all(|h| !matches!(h.grip, Grip::Side(1, _) | Grip::Height | Grip::Level)));
    }
}
