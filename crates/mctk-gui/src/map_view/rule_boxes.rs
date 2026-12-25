//! The boxes a console world's game rules mark out, as the map shows and handles them: drawn with
//! their names, picked with a click, dragged by their handles, and put down where the pointer is.
//! What they stand for and how they are written back is in [`crate::grf_boxes`], which fills
//! [`RuleView`] before the map is drawn and reads what was done to them off it.

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use super::{Camera, MapFrame, MapView, Street};

/// A box as its lowest and its highest block, both inside it.
pub type Corners = ([i32; 3], [i32; 3]);

/// How near (in points) the pointer has to be to a handle to take hold of it.
const REACH: f32 = 14.0;

/// How far ahead a new box floats while the pointer is on nothing but sky.
const AHEAD: f32 = 24.0;

/// What a box of the Glide mini game does to who flies through it, for the arrow drawn in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Push {
    /// On along x (`axis` 0) or z (2), toward the higher numbers with `plus`; with `both`,
    /// whichever way they come.
    Along { axis: usize, plus: bool, both: bool },
    /// Up, or `down`; `to` is the height the lift stops at.
    Up { down: bool, to: Option<f32> },
}

/// A box of the game rules as the map draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleBox {
    pub lo: [i32; 3],
    pub hi: [i32; 3],
    pub color: Color32,
    pub label: String,
    pub push: Option<Push>,
}

impl RuleBox {
    /// Its two corners in the world: the highest block's far side is one further.
    fn ends(&self) -> ([f32; 3], [f32; 3]) {
        (self.lo.map(|v| v as f32), self.hi.map(|v| v as f32 + 1.0))
    }

    /// How much it takes up along the axes given: the smallest box under the pointer is the one meant.
    fn size(&self, axes: &[usize]) -> f64 {
        axes.iter().map(|&k| f64::from(self.hi[k]) - f64::from(self.lo[k]) + 1.0).product()
    }

    /// Its middle, at the height `y`.
    fn middle(&self, y: f32) -> [f32; 3] {
        let (l, h) = self.ends();
        [(l[0] + h[0]) / 2.0, y, (l[2] + h[2]) / 2.0]
    }
}

/// What a handle of the picked box moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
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
    fn moved(self, (mut lo, mut hi): Corners, by: [i32; 3]) -> Corners {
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

/// A handle of the picked box as it was last drawn.
#[derive(Clone, Copy, Debug)]
struct Handle {
    grip: Grip,
    /// Where on screen, and the place in the world it stands for.
    at: Pos2,
    world: [f32; 3],
    /// How far on screen a block along its axis goes; for the whole box, along x and along z.
    /// (The flat map's drags go by these.)
    step: Vec2,
    step_z: Vec2,
}

/// A handle being dragged.
#[derive(Clone, Copy, Debug)]
struct Drag {
    handle: Handle,
    /// Where the pointer took hold of it: on screen, and in the world (with the blocks shown).
    from: Pos2,
    from_world: Option<[f32; 3]>,
    /// The box as it was.
    was: Corners,
}

/// The game rule boxes on the map while one of their tools is in hand (`MapView::rules_on`).
#[derive(Default)]
pub struct RuleView {
    /// The boxes besides the picked one.
    pub boxes: Vec<RuleBox>,
    /// The picked box: it has the handles, and moves as they are dragged.
    pub pick: Option<RuleBox>,
    /// A box to be put down: it follows the pointer till a click.
    pub new: Option<RuleBox>,
    /// How far the arrow keys moved the new box from under the pointer.
    pub nudge: [i32; 3],
    /// Set by a click: the box of `boxes` clicked, or `None` for bare ground.
    pub clicked: Option<Option<usize>>,
    /// Set by the click that puts the new box down: where.
    pub put: Option<Corners>,
    /// Bring the picked box into view (it was picked from the list).
    pub focus: bool,
    /// The new box has been somewhere over the map (till then it is not drawn).
    placed: bool,
    /// The box of `boxes` under the pointer.
    over: Option<usize>,
    /// Where the names were last drawn (`None`: the picked box's).
    labels: Vec<(Option<usize>, Rect)>,
    handles: Vec<Handle>,
    drag: Option<Drag>,
}

impl RuleView {
    /// Starts (or, with `None`, stops) putting a new box down.
    pub fn place(&mut self, new: Option<RuleBox>) {
        self.new = new;
        self.nudge = [0; 3];
        self.placed = false;
        self.put = None;
    }

    /// Whether a handle is being dragged (still so when it was let go and the map has yet to see it).
    pub fn held(&self) -> bool {
        self.drag.is_some()
    }

    /// Where a box's name was last drawn (`None`: the picked one's).
    #[cfg(test)]
    pub fn label(&self, index: Option<usize>) -> Option<Rect> {
        self.labels.iter().find(|l| l.0 == index).map(|l| l.1)
    }

    /// Where the handle of a side was last drawn.
    #[cfg(test)]
    pub fn handle(&self, axis: usize, max: bool) -> Option<Pos2> {
        self.handles.iter().find(|h| h.grip == Grip::Side(axis, max)).map(|h| h.at)
    }

    /// The handle the pointer is on.
    fn handle_at(&self, p: Pos2) -> Option<Handle> {
        self.handles.iter().filter(|h| h.at.distance(p) < REACH).min_by(|a, b| a.at.distance(p).total_cmp(&b.at.distance(p))).copied()
    }
}

/// How far along `axis` the upright, or level, line through `at` comes nearest the ray from `eye`
/// along `dir`: where the pointer is on the line a side is dragged along. `None` where that is
/// behind the eye, or the ray runs along the line.
fn along_axis(eye: [f32; 3], dir: [f32; 3], at: [f32; 3], axis: usize) -> Option<f32> {
    // The line: `at` with `s` on the axis; the ray: eye + t dir.
    let w: [f32; 3] = std::array::from_fn(|k| if k == axis { -eye[k] } else { at[k] - eye[k] });
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (b, c, d, e) = (dir[axis], dot(dir, dir), w[axis], dot(dir, w));
    let denom = c - b * b;
    if denom < 1e-5 || e - b * d <= 0.0 {
        return None;
    }
    Some((b * e - c * d) / denom)
}

/// Where the pointer (the ray from `eye` along `dir`) is on what a handle at `at` moves along: its
/// axis, or the level it is on. Seen from the side a level is no more than a line: the box then
/// moves sideways only, in the upright plane that faces the eye.
fn under(eye: [f32; 3], dir: [f32; 3], grip: Grip, at: [f32; 3]) -> Option<[f32; 3]> {
    let mut spot = at;
    match grip {
        Grip::Side(axis, _) => spot[axis] = along_axis(eye, dir, at, axis)?,
        Grip::Height => spot[1] = along_axis(eye, dir, at, 1)?,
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
            (spot[0], spot[2]) = (eye[0] + dir[0] * t, eye[2] + dir[2] * t);
        }
    }
    Some(spot)
}

/// How far along the ray from `eye` along `dir` the box from `lo` to `hi` begins: `None` where the
/// ray misses it, or the eye is inside.
fn ray_box(eye: [f32; 3], dir: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> Option<f32> {
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    for k in 0..3 {
        if dir[k].abs() < 1e-7 {
            if eye[k] < lo[k] || eye[k] > hi[k] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[k] - eye[k]) / dir[k], (hi[k] - eye[k]) / dir[k]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far && near > 0.0).then_some(near)
}

/// An arrow from `a` to `b`, `side` being half its shaft's width: its outline, tip first, for
/// filling as a head and a shaft. With `both` it has a head at each end.
fn arrow_points(a: [f32; 3], b: [f32; 3], side: [f32; 3], both: bool) -> (Vec<[f32; 3]>, Vec<Vec<[f32; 3]>>) {
    let dir = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = dir.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-3);
    let half = side.iter().map(|v| v * v).sum::<f32>().sqrt();
    // (The head is a little longer than wide, but never more than its share of a short arrow.)
    let head = (half * 3.0).min(len * if both { 0.36 } else { 0.5 }) / len;
    let at = |t: f32, s: f32| -> [f32; 3] { std::array::from_fn(|k| a[k] + dir[k] * t + side[k] * s) };
    let start = if both { head } else { 0.0 };
    let shaft = vec![at(start, 1.0), at(1.0 - head, 1.0), at(1.0 - head, -1.0), at(start, -1.0)];
    let tip = vec![at(1.0, 0.0), at(1.0 - head, -2.4), at(1.0 - head, 2.4)];
    let mut outline = vec![at(1.0, 0.0), at(1.0 - head, -2.4), at(1.0 - head, -1.0), at(start, -1.0)];
    let mut parts = vec![shaft, tip];
    if both {
        outline.extend([at(head, -2.4), at(0.0, 0.0), at(head, 2.4)]);
        parts.push(vec![at(0.0, 0.0), at(head, 2.4), at(head, -2.4)]);
    }
    outline.extend([at(start, 1.0), at(1.0 - head, 1.0), at(1.0 - head, 2.4)]);
    (outline, parts)
}

/// `color` brought `t` of the way to white: a box the pointer is on.
fn lit(color: Color32, t: f32) -> Color32 {
    let k = |v: u8| (f32::from(v) + (255.0 - f32::from(v)) * t) as u8;
    Color32::from_rgb(k(color.r()), k(color.g()), k(color.b()))
}

impl MapView {
    /// The way the view faces, as the axis (0 for x, 2 for z) and whether it is toward its higher
    /// numbers: north on the flat map.
    pub fn facing(&self) -> (usize, bool) {
        let Some(cam) = self.camera else { return (2, false) };
        let (fwd, _) = cam.ground_axes();
        if fwd[0].abs() > fwd[1].abs() { (0, fwd[0] > 0.0) } else { (2, fwd[1] > 0.0) }
    }

    /// Drags the picked box by the handle taken hold of: a side by itself, or the whole box. True
    /// while it has the drag (which else moves the map).
    pub(super) fn rule_drag_input(&mut self, response: &egui::Response) -> bool {
        let pointer = response.interact_pointer_pos();
        if response.drag_started_by(egui::PointerButton::Primary) && self.rules.new.is_none() {
            // (Where the button went down: by the time it counts as a drag the pointer is further.)
            let from = response.ctx.input(|i| i.pointer.press_origin()).or(pointer);
            if let (Some(from), Some(pick)) = (from, &self.rules.pick) {
                if let Some(handle) = self.rules.handle_at(from) {
                    let from_world = self.camera.and_then(|cam| {
                        let (eye, dir) = cam.ray(from);
                        under(eye, dir, handle.grip, handle.world)
                    });
                    self.rules.drag = Some(Drag { handle, from, from_world, was: (pick.lo, pick.hi) });
                }
            }
        }
        let Some(drag) = self.rules.drag else { return false };
        if let (Some(p), Some(pick)) = (pointer, &mut self.rules.pick) {
            // With the blocks shown the handle stays under the pointer's ray, however far off it
            // is; the flat map has one scale all over.
            let by = match (self.camera, drag.from_world) {
                (Some(cam), Some(start)) => {
                    let (eye, dir) = cam.ray(p);
                    under(eye, dir, drag.handle.grip, drag.handle.world).map(|now| std::array::from_fn(|k| (now[k] - start[k]).clamp(-4096.0, 4096.0).round() as i32))
                }
                _ => drag.flat(p),
            };
            // (Past the horizon there is no place under the pointer: it stays where it was.)
            if let Some(by) = by {
                (pick.lo, pick.hi) = drag.handle.grip.moved(drag.was, by);
            }
        }
        if !response.dragged() {
            self.rules.drag = None;
            // (Where it was let go is written by the next frame.)
            response.ctx.request_repaint();
        }
        true
    }

    /// The box under the pointer (`None` inside: the picked one): one whose name it is on, else the
    /// smallest it points at (in 3D, that is not behind the blocks).
    fn rule_at(&self, frame: &MapFrame, p: Pos2) -> Option<Option<usize>> {
        if let Some((index, _)) = self.rules.labels.iter().find(|l| l.1.contains(p)) {
            return Some(*index);
        }
        let all = self.rules.boxes.iter().enumerate().map(|(i, b)| (Some(i), b)).chain(self.rules.pick.iter().map(|b| (None, b)));
        // (Top-down draws them as the flat map does, over the blocks: there the ones underground can be picked too.)
        match self.camera.filter(|_| frame.street) {
            Some(cam) => {
                let (eye, dir) = cam.ray(p);
                let blocks = self.picked.map_or(f32::INFINITY, |h| crate::gpu_world::hit_distance(&cam, p, &h));
                all.filter(|(_, b)| {
                    let (l, h) = b.ends();
                    ray_box(eye, dir, l, h).is_some_and(|t| t <= blocks + 0.05)
                })
                .min_by(|a, b| a.1.size(&[0, 1, 2]).total_cmp(&b.1.size(&[0, 1, 2])))
            }
            None => {
                // (A few points of room, so a box that is a dot from far out can be hit at all.)
                let (at, room) = (frame.to_block(p), 4.0 / frame.zoom.max(1e-3));
                all.filter(|(_, b)| {
                    let (l, h) = b.ends();
                    at.x >= l[0] - room && at.x <= h[0] + room && at.y >= l[2] - room && at.y <= h[2] + room
                })
                .min_by(|a, b| a.1.size(&[0, 2]).total_cmp(&b.1.size(&[0, 2])))
            }
        }
        .map(|(index, _)| index)
    }

    /// Where a new box is to stand: on the block under the pointer; over the void at the height of
    /// the sea; and with nothing but sky under the pointer, some way ahead.
    fn rule_spot(&self, frame: &MapFrame) -> Option<[i32; 3]> {
        if let Some(b) = self.hover_block(frame) {
            return Some([b[0], b[1] + 1, b[2]]);
        }
        if let Some(h) = frame.hover {
            return Some([h.x.floor() as i32, 64, h.y.floor() as i32]);
        }
        let p = frame.response.hover_pos().filter(|p| frame.rect.contains(*p))?;
        let (eye, dir) = self.camera?.ray(p);
        Some(std::array::from_fn(|k| (eye[k] + dir[k] * AHEAD).floor() as i32))
    }

    /// The pointer while a game rule tool is in hand: a new box follows it and a click puts it
    /// down; else a click picks the box it is on, or on bare ground lets the picked one go.
    pub(super) fn rule_input(&mut self, ui: &Ui, frame: &MapFrame) {
        self.marquee = None;
        self.rules.over = None;
        if std::mem::take(&mut self.rules.focus) {
            self.focus(frame.rect);
        }
        if self.rules.new.is_some() {
            let spot = self.rule_spot(frame).filter(|_| !self.moving_view);
            let nudge = self.rules.nudge;
            if let (Some(spot), Some(new)) = (spot, &mut self.rules.new) {
                let size: [i32; 3] = std::array::from_fn(|k| new.hi[k] - new.lo[k]);
                let lo = [spot[0] - size[0] / 2 + nudge[0], spot[1] + nudge[1], spot[2] - size[2] / 2 + nudge[2]];
                // (An updraft's lift stops as far over its floor as before.)
                if let Some(Push::Up { to: Some(to), .. }) = &mut new.push {
                    *to += (lo[1] - new.lo[1]) as f32;
                }
                (new.lo, new.hi) = (lo, std::array::from_fn(|k| lo[k] + size[k]));
                self.rules.placed = true;
            }
            if frame.response.clicked() && self.rules.placed {
                self.rules.put = self.rules.new.as_ref().map(|b| (b.lo, b.hi));
                ui.ctx().request_repaint();
            }
            return;
        }
        if let Some(p) = frame.response.hover_pos().filter(|p| frame.rect.contains(*p) && !self.moving_view && self.rules.drag.is_none()) {
            if self.rules.handle_at(p).is_none() {
                self.rules.over = self.rule_at(frame, p).flatten();
                if self.rules.over.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        }
        if let Some(p) = frame.response.interact_pointer_pos().filter(|_| frame.response.clicked()) {
            if self.rules.handle_at(p).is_none() {
                match self.rule_at(frame, p) {
                    // (The picked box itself: it stays picked.)
                    Some(None) => {}
                    Some(other) => self.rules.clicked = Some(other),
                    None => self.rules.clicked = Some(None),
                }
                ui.ctx().request_repaint();
            }
        }
    }

    /// The game rules' boxes with their names and arrows, and the handles of the picked one.
    pub(super) fn draw_rule_boxes(&mut self, p: &egui::Painter, frame: &MapFrame, view3d: Option<Camera>, ui: &Ui) {
        self.rules.labels.clear();
        self.rules.handles.clear();
        if !self.rules_on || (view3d.is_none() && frame.street) {
            return;
        }
        let project = |c: [f32; 3]| match view3d {
            Some(cam) => cam.project(c).map(|(s, _)| s),
            None => Some(frame.to_screen(vec2(c[0], c[2]))),
        };
        // The one worked on last, so it is on top; the names the other way round, so it has its own.
        let new = self.rules.new.as_ref().filter(|_| self.rules.placed);
        let busy = self.rules.pick.is_some() || new.is_some();
        let over = self.rules.over;
        let mut all: Vec<(Option<usize>, &RuleBox, bool)> = self.rules.boxes.iter().enumerate().map(|(i, b)| (Some(i), b, false)).collect();
        all.sort_by_key(|(i, ..)| *i == over);
        all.extend(self.rules.pick.iter().map(|b| (None, b, new.is_none())));
        all.extend(new.map(|b| (None, b, true)));
        for &(index, b, main) in &all {
            let hot = index.is_some() && index == over;
            // The one worked on stands out; the rest keep back.
            let color = match (main, hot) {
                (true, _) => b.color,
                (_, true) => lit(b.color, 0.45),
                _ if busy => b.color.gamma_multiply(0.6),
                _ => b.color,
            };
            let (l, h) = b.ends();
            match view3d {
                Some(cam) => {
                    // (What the blocks hide of it shows through them, faintly.)
                    Street::see_through(p, &cam, l, h, color.gamma_multiply(if main || hot { 0.55 } else { 0.28 }), (main || hot).then(|| color.gamma_multiply(0.1)));
                    Street::selection(p, &cam, l, h, color);
                }
                None => {
                    let ring: Vec<Pos2> = [[l[0], l[2]], [h[0], l[2]], [h[0], h[2]], [l[0], h[2]]].iter().map(|c| frame.to_screen(vec2(c[0], c[1]))).collect();
                    p.add(egui::Shape::convex_polygon(ring.clone(), color.gamma_multiply(if main || hot { 0.2 } else { 0.07 }), Stroke::NONE));
                    p.add(egui::Shape::closed_line(ring, Stroke::new(if main { 3.0_f32 } else { 2.0 }, color)));
                }
            }
            if let Some(push) = b.push {
                draw_push(p, b, push, color, view3d.as_ref(), &project);
            }
        }
        // (A new box is no box to pick yet.)
        let handles = match (&self.rules.pick, new) {
            (Some(b), None) => handles_of(b, view3d.as_ref(), &project),
            _ => Vec::new(),
        };
        // The names, the picked box's first: one that would lie over another's or under a handle
        // is left out (it shows once the pointer is on its box).
        let mut names: Vec<(Option<usize>, Rect)> = Vec::new();
        for &(index, b, main) in all.iter().rev() {
            let hot = index.is_some() && index == over;
            let (l, h) = b.ends();
            let at = match view3d {
                Some(_) => project(b.middle(h[1])).map(|s| s - vec2(0.0, if main && index.is_none() && new.is_none() { 52.0 } else { 14.0 })),
                None => {
                    let ring = Rect::from_points(&[frame.to_screen(vec2(l[0], l[2])), frame.to_screen(vec2(h[0], h[2]))]);
                    // (Over the box where it is too small to hold its name, and over the picked one's handle.)
                    let picked = main && index.is_none() && new.is_none();
                    Some(ring.center_top() + vec2(0.0, if picked { -20.0 } else if ring.height() < 34.0 { -11.0 } else { 12.0 }))
                }
            };
            let Some(at) = at.filter(|at| frame.rect.expand(40.0).contains(*at)) else { continue };
            let galley = p.layout_no_wrap(b.label.clone(), crate::theme::regular(12.0), lit(b.color, 0.35));
            let r = Align2::CENTER_CENTER.anchor_size(at, galley.size() + vec2(10.0, 4.0));
            if !(main || hot) && (names.iter().any(|n| n.1.intersects(r)) || handles.iter().any(|h| r.expand(8.0).contains(h.at))) {
                continue;
            }
            p.rect_filled(r, 4.0, Color32::from_black_alpha(if main || hot { 200 } else { 150 }));
            if main || hot {
                p.rect_stroke(r, 4.0, Stroke::new(1.0_f32, b.color), StrokeKind::Inside);
            }
            p.galley(r.min + vec2(5.0, 2.0), galley, b.color);
            names.push((index, r));
        }
        self.rules.labels = if new.is_some() { Vec::new() } else { names };
        self.rules.handles = handles;
        self.draw_rule_handles(p, frame, ui);
    }

    /// The picked box's handles: a square on each side, a circle for the whole box over the ground
    /// and arrows above it for up and down.
    fn draw_rule_handles(&self, p: &egui::Painter, frame: &MapFrame, ui: &Ui) {
        let held = self.rules.drag.map(|d| d.handle.grip);
        let near = frame.response.hover_pos().and_then(|q| self.rules.handle_at(q)).map(|h| h.grip);
        for h in self.rules.handles.iter().filter(|h| frame.rect.contains(h.at)) {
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
                ui.ctx().set_cursor_icon(cursor);
            }
        }
    }
}

impl Drag {
    /// How many blocks the pointer at `p` has moved the handle on the flat map.
    fn flat(&self, p: Pos2) -> Option<[i32; 3]> {
        let (moved, a, b) = (p - self.from, self.handle.step, self.handle.step_z);
        let mut by = [0; 3];
        match self.handle.grip {
            Grip::Side(axis, _) => by[axis] = (moved.dot(a) / a.length_sq().max(1e-3)).round() as i32,
            Grip::Level => {
                // The pointer's movement as so many blocks of x and of z on screen.
                let det = a.x * b.y - b.x * a.y;
                if det.abs() < 1e-3 {
                    return None;
                }
                by[0] = ((moved.x * b.y - b.x * moved.y) / det).round() as i32;
                by[2] = ((a.x * moved.y - moved.x * a.y) / det).round() as i32;
            }
            // (There is no up and down on it.)
            Grip::Height => return None,
        }
        Some(by)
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

/// The handles of a box: one on each side (on the flat map the four that show), one for the whole
/// box over the ground and, in 3D, one above it for up and down. One whose way of moving points at
/// the eye is left out: no movement of the pointer would mean it.
fn handles_of(b: &RuleBox, cam: Option<&Camera>, project: &impl Fn([f32; 3]) -> Option<Pos2>) -> Vec<Handle> {
    let (l, h) = b.ends();
    let middle = b.middle((l[1] + h[1]) / 2.0);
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
    let top = b.middle(h[1]);
    if let Some((at, y)) = step(top, 1).filter(|_| cam.is_some() && across(top, 1)) {
        out.push(Handle { grip: Grip::Height, at: at - vec2(0.0, 28.0), world: top, step: y, step_z: Vec2::ZERO });
    }
    out
}

/// The arrow of a boost or an updraft, and the height an updraft's lift stops at.
fn draw_push(p: &egui::Painter, b: &RuleBox, push: Push, color: Color32, cam: Option<&Camera>, project: &impl Fn([f32; 3]) -> Option<Pos2>) {
    let (l, h) = b.ends();
    let (fill, edge) = (color.gamma_multiply(0.75), Stroke::new(1.5_f32, Color32::from_black_alpha(150)));
    let middle = b.middle((l[1] + h[1]) / 2.0);
    // From where it is seen: an arrow is turned to face it.
    let to = cam.map(|cam| {
        let eye = cam.eye();
        let v = [middle[0] - eye[0], middle[1] - eye[1], middle[2] - eye[2]];
        let len = v.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-3);
        v.map(|v| v / len)
    });
    let draw = |a: [f32; 3], b: [f32; 3], half: f32, both: bool| {
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let look = to.unwrap_or([0.0, -1.0, 0.0]);
        let side = [d[1] * look[2] - d[2] * look[1], d[2] * look[0] - d[0] * look[2], d[0] * look[1] - d[1] * look[0]];
        let len = side.iter().map(|v| v * v).sum::<f32>().sqrt();
        if len < 1e-4 {
            return;
        }
        let (outline, parts) = arrow_points(a, b, side.map(|v| v / len * half), both);
        for part in parts {
            // (Not drawn where some of it is behind the eye.)
            if let Some(pts) = part.iter().map(|c| project(*c)).collect::<Option<Vec<Pos2>>>() {
                p.add(egui::Shape::convex_polygon(pts, fill, Stroke::NONE));
            }
        }
        if let Some(pts) = outline.iter().map(|c| project(*c)).collect::<Option<Vec<Pos2>>>() {
            p.add(egui::Shape::closed_line(pts, edge));
        }
    };
    match push {
        Push::Along { axis, plus, both } => {
            let (mut a, mut z) = (middle, middle);
            let room = (h[axis] - l[axis]) * 0.08;
            (a[axis], z[axis]) = if plus { (l[axis] + room, h[axis] - room) } else { (h[axis] - room, l[axis] + room) };
            let wide = (h[1] - l[1]).min(h[2 - axis] - l[2 - axis]).min((h[axis] - l[axis]) * 0.8);
            draw(a, z, (wide * 0.09).clamp(0.12, 3.0), both);
        }
        Push::Up { down, to: stop } => {
            // From above (the flat map, Top-down) up and down are no way on screen: a mark says so.
            if to.is_none_or(|v| v[1].abs() > 0.97) {
                let Some(at) = project(middle) else { return };
                let r = project([l[0], middle[1], l[2]]).map_or(8.0, |c| (c - at).length() * 0.4).clamp(6.0, 16.0);
                p.circle(at, r, Color32::from_black_alpha(130), Stroke::new(1.5_f32, color));
                for k in [-0.35, 0.2] {
                    let d = if down { -1.0 } else { 1.0 };
                    let y = at.y + k * r;
                    p.add(egui::Shape::line(vec![pos2(at.x - r * 0.45, y + d * r * 0.22), pos2(at.x, y - d * r * 0.22), pos2(at.x + r * 0.45, y + d * r * 0.22)], Stroke::new(2.0_f32, color)));
                }
                return;
            }
            // Up to where the lift stops, if that is inside: past the box there is none.
            let top = stop.filter(|t| *t > l[1] + 1.0).map_or(h[1], |t| t.min(h[1]));
            let (a, z) = (b.middle(l[1] + 0.2), b.middle(top));
            let wide = (h[0] - l[0]).min(h[2] - l[2]).min(top - l[1]);
            let half = (wide * 0.09).clamp(0.12, 3.0);
            if down { draw(z, a, half, false) } else { draw(a, z, half, false) }
            // The height the lift stops at, where it is not simply the box's top.
            if let (Some(t), Some(cam)) = (stop.filter(|t| (*t - h[1]).abs() > 0.5), cam) {
                let ring = [[l[0], t, l[2]], [h[0], t, l[2]], [h[0], t, h[2]], [l[0], t, h[2]]];
                for k in 0..4 {
                    Street::line(p, cam, ring[k], ring[(k + 1) % 4], Stroke::new(2.0_f32, color));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera south of the middle of the world and above it, looking north at it.
    fn camera(pitch: f32) -> Camera {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        Camera { target: [0.0, 70.0, 0.0], yaw: 0.0, pitch, dist: 40.0, rect, fov: crate::street_view::FOV_Y }
    }

    fn rule_box(lo: [i32; 3], hi: [i32; 3]) -> RuleBox {
        RuleBox { lo, hi, color: Color32::WHITE, label: String::new(), push: None }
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
    /// five blocks along is drawn, five blocks, near or far.
    #[test]
    fn a_handle_follows_the_pointer_in_3d() {
        for pitch in [0.05f32, 0.4, 0.9, 1.4] {
            let cam = camera(pitch);
            let b = rule_box([-4, 66, -6], [3, 73, 5]);
            let handles = handles_of(&b, Some(&cam), &|c| cam.project(c).map(|(s, _)| s));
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
        let b = rule_box([-4, 66, -6], [3, 73, 5]);
        let handles = handles_of(&b, Some(&cam), &|c| cam.project(c).map(|(s, _)| s));
        assert!(handles.iter().all(|h| !matches!(h.grip, Grip::Side(1, _) | Grip::Height)), "{handles:?}");
        assert_eq!(handles.len(), 5);
    }

    /// The ray finds the box in front, not one beside it, behind it or round the eye.
    #[test]
    fn a_ray_meets_the_box_in_front() {
        let (eye, dir) = ([0.5, 0.5, -10.0], [0.0, 0.0, 1.0]);
        assert_eq!(ray_box(eye, dir, [0.0, 0.0, 0.0], [1.0, 1.0, 4.0]), Some(10.0));
        assert_eq!(ray_box(eye, dir, [2.0, 0.0, 0.0], [3.0, 1.0, 4.0]), None);
        assert_eq!(ray_box(eye, dir, [0.0, 0.0, -20.0], [1.0, 1.0, -15.0]), None);
        assert_eq!(ray_box(eye, dir, [-5.0, -5.0, -20.0], [5.0, 5.0, 20.0]), None, "the eye is inside");
    }

    /// Top-down draws the boxes over the blocks, and one under the ground is picked there too; tilted,
    /// the ground is in front of it.
    #[test]
    fn a_box_underground_is_picked_from_above() {
        let cam = camera(std::f32::consts::FRAC_PI_2);
        let mut map = MapView::new(std::path::PathBuf::new(), crate::world::Edition::Java);
        map.camera = Some(cam);
        map.picked = Some(crate::street_view::Hit { x: 0, y: 69, z: 0, y0: 69.0, y1: 70.0, xz: [0.0, 1.0, 0.0, 1.0] });
        map.rules.boxes = vec![rule_box([-4, 10, -4], [3, 19, 3])];
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.allocate_rect(cam.rect, egui::Sense::hover());
                let frame = |street| MapFrame { rect: cam.rect, center: Vec2::ZERO, zoom: 13.0, response: response.clone(), hover: None, street, yaw: 0.0 };
                let at = cam.rect.center() + vec2(6.0, 6.0);
                assert_eq!(map.rule_at(&frame(false), at), Some(Some(0)));
                assert_eq!(map.rule_at(&frame(true), at), None);
            });
        });
    }
    /// The flat map's drags go by its scale.
    #[test]
    fn a_handle_follows_the_pointer_on_the_flat_map() {
        let handle = |grip, step, step_z| Handle { grip, at: pos2(100.0, 100.0), world: [0.0; 3], step, step_z };
        let drag = |handle| Drag { handle, from: pos2(100.0, 100.0), from_world: None, was: ([0; 3], [0; 3]) };
        let side = drag(handle(Grip::Side(2, true), vec2(0.0, 4.0), Vec2::ZERO));
        assert_eq!(side.flat(pos2(130.0, 121.0)), Some([0, 0, 5]));
        let whole = drag(handle(Grip::Level, vec2(4.0, 0.0), vec2(0.0, 4.0)));
        assert_eq!(whole.flat(pos2(112.0, 92.0)), Some([3, 0, -2]));
    }

    /// An arrow ends in a point where it leads, and has one at each end when it goes both ways.
    #[test]
    fn an_arrow_points_where_it_pushes() {
        let (outline, parts) = arrow_points([0.0; 3], [10.0, 0.0, 0.0], [0.0, 0.0, 0.5], false);
        assert_eq!((outline[0], parts.len()), ([10.0, 0.0, 0.0], 2));
        let (outline, parts) = arrow_points([0.0; 3], [10.0, 0.0, 0.0], [0.0, 0.0, 0.5], true);
        assert!(outline.contains(&[0.0, 0.0, 0.0]) && parts.len() == 3);
    }
}
