//! The boxes a console world's game rules mark out, as the map shows and handles them: drawn with
//! their names, picked with a click, dragged by their handles, and put down where the pointer is.
//! What they stand for and how they are written back is in [`crate::grf_boxes`], which fills
//! [`RuleView`] before the map is drawn and reads what was done to them off it.

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};

use super::handles::{self, Corners, Drag, Handle};
use super::{Camera, MapFrame, MapView, Street};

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

    /// Lets go of a handle still held as its tool is put down: the map sees the end of a drag only with the tool in hand, and
    /// the camera is not turned while one is held.
    pub fn let_go(&mut self) {
        self.drag = None;
    }

    /// Where a box's name was last drawn (`None`: the picked one's).
    #[cfg(test)]
    pub fn label(&self, index: Option<usize>) -> Option<Rect> {
        self.labels.iter().find(|l| l.0 == index).map(|l| l.1)
    }

    /// Where the handle of a side was last drawn.
    #[cfg(test)]
    pub fn handle(&self, axis: usize, max: bool) -> Option<Pos2> {
        self.handles.iter().find(|h| h.grip == handles::Grip::Side(axis, max)).map(|h| h.at)
    }

    /// The handle the pointer is on.
    fn handle_at(&self, p: Pos2) -> Option<Handle> {
        handles::under_pointer(&self.handles, p)
    }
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
        if response.drag_started_by(egui::PointerButton::Primary) && self.rules.new.is_none() {
            self.rules.drag = self.rules.pick.as_ref().and_then(|b| Drag::start(&self.rules.handles, (b.lo, b.hi), response, self.camera));
        }
        let Some(drag) = self.rules.drag else { return false };
        if let (Some(p), Some(pick)) = (response.interact_pointer_pos(), &mut self.rules.pick) {
            // (Past the horizon there is no place under the pointer: it stays where it was.)
            if let Some(by) = drag.by(p, self.camera, 1) {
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
        self.rules.over = None;
        if std::mem::take(&mut self.rules.focus) {
            self.focus(frame.rect);
        }
        if self.rules.new.is_some() {
            let spot = self.rule_spot(frame).filter(|_| !self.moving_view && !self.looking);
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
        if let Some(p) = self.pointer_on(frame).filter(|_| !self.moving_view && self.rules.drag.is_none()) {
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
    pub(super) fn draw_rule_boxes(&mut self, p: &egui::Painter, frame: &MapFrame, view3d: Option<Camera>) {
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
            (Some(b), None) => handles::of((b.lo, b.hi), view3d.as_ref(), &project),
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
        handles::draw(p, frame.rect, &self.rules.handles, self.rules.drag.map(|d| d.handle.grip), self.pointer_on(frame));
    }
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
    use super::super::handles::tests::camera;
    use super::*;

    fn rule_box(lo: [i32; 3], hi: [i32; 3]) -> RuleBox {
        RuleBox { lo, hi, color: Color32::WHITE, label: String::new(), push: None }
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
                let frame = |street| MapFrame { rect: cam.rect, center: egui::Vec2::ZERO, zoom: 13.0, response: response.clone(), hover: None, street, yaw: 0.0 };
                let at = cam.rect.center() + vec2(6.0, 6.0);
                assert_eq!(map.rule_at(&frame(false), at), Some(Some(0)));
                assert_eq!(map.rule_at(&frame(true), at), None);
            });
        });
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
