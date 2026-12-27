//! How high the land stands where the 3D view's cameras are, so that none comes into it: by the blocks of the 3D view
//! where they are read in (with all that was changed and is not saved yet), and by the picture of the map elsewhere.

use eframe::egui::{self, Rect, Vec2};

use super::{MapView, TOP_MAX};
use crate::gpu_world::World;
use crate::street_view::{Camera, Column, Street};
use crate::world::MapImage;

/// Looking down, the camera stays above what stands in view, by this much of how far it is from what it looks at (see
/// [`room`]).
const ROOM: f32 = 0.75;
/// What stands in the middle of the view counts in full (this much of it across), and from there to its edge less and less,
/// so moving on to something tall it rises little by little.
const MIDDLE: f32 = 0.5;
/// How many columns must stand that high (a pole does not count).
const LEAST: usize = 6;
/// Tilted from the first to the second it comes down beside that, to where it is without it. (And later from above what it
/// moves back over as it tilts: it stands between then.)
const COMES_DOWN: [[f32; 2]; 2] = [[0.25, 0.7], [0.6, 1.0]];
/// How quickly a camera rises (see [`eased`]).
pub(super) const UP: f32 = 24.0;

/// How high things stand in view, eased (see [`MapView::over_tall`]).
#[derive(Clone, Copy)]
pub(super) struct High {
    y: f32,
    /// How fast it rises (blocks a second), and to where.
    speed: f32,
    to: f32,
    /// Where the view was then, and for how long (in seconds) nothing has stood as high as `to`.
    at: Vec2,
    wait: f32,
}

impl MapView {
    /// The land as the cameras ask it.
    fn land(&mut self) -> Option<Land<'_>> {
        let (img, _) = self.image.as_ref()?;
        // (Not the blocks of the dimension or of the Slicer's heights shown before.)
        let world = self.gpu.as_mut().filter(|w| w.is_for(&self.path, &self.dimension, self.applied_slicer));
        Some(Land { img, street: &mut self.street, world })
    }

    /// The height to look at under the middle of the view, where it is known.
    pub(super) fn look_here(&mut self) -> Option<f32> {
        let at = self.center;
        self.land()?.look_at(at.x, at.y)
    }

    /// The 3D view's camera (see [`MapView::street_camera`]), kept out of what stands around it.
    pub(super) fn clear_camera(&mut self, ctx: &egui::Context, rect: Rect, look_y: f32) -> Camera {
        crate::lap!("camera");
        let cam = self.street_camera(rect, look_y);
        // (The free camera goes where it is put.)
        if self.noclip {
            (self.lift, self.high) = (0.0, [None; 2]);
            return cam;
        }
        let (room, usual) = (room(&cam), cam.eye()[1]);
        let dt = ctx.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.1);
        let mut cam = self.over_tall(ctx, cam, dt);
        // Walls and hills in the way never clip the view: the whole camera rises straight up over them (its angle and
        // distance stay as the user set them; it never pulls in or tilts by itself).
        let (way, eye) = self.land().map_or((0.0, 0.0), |mut l| l.clear_lift(&cam, room));
        let want = way.max(eye);
        // (As it tilts, the one rise takes over from the other: it neither sinks into something tall nor goes up twice.)
        let raised = cam.eye()[1] - usual;
        let lift = (self.lift + self.raised - raised).clamp(0.0, want.max(self.lift));
        self.raised = raised;
        // Up out of blocks at once, and quickly over what comes between; down again eased, once the way has stayed clear a
        // moment (so passing over a lone block or gap does not bob the camera).
        self.lift_wait = if want < lift - 0.02 { self.lift_wait + dt } else { 0.0 };
        let (left, speed) = if want > lift { eased(lift - want, self.lift_speed, UP, dt) } else { (0.0, 0.0) };
        self.lift_speed = speed;
        self.lift = if let Some(k) = self.home_step {
            // (Down with the glide home, for the same reason as the height looked at.)
            (lift * (1.0 - k)).max(want)
        } else if (want - lift).abs() <= 0.02 {
            want
        } else if want > lift {
            (want + left).max(eye)
        } else if self.lift_wait < 0.5 {
            lift
        } else {
            lift + (want - lift) * 0.08
        };
        if self.home_step.is_none() && self.lift != want {
            ctx.request_repaint();
        }
        cam.target[1] += self.lift;
        cam
    }

    /// Keeps a camera that looks down above what stands high in view, a tower beside what it looks at too: it came down
    /// through its roof, or right against it. Tilted further, it comes down beside it.
    fn over_tall(&mut self, ctx: &egui::Context, cam: Camera, dt: f32) -> Camera {
        let least = allowed(&cam);
        let mut over = cam;
        for (k, there) in self.tall_below(&cam).into_iter().enumerate() {
            let Some((tall, much)) = there else {
                self.high[k] = None;
                continue;
            };
            let mut high = self.high[k].filter(|h| (h.at - self.center).length() < 64.0).unwrap_or(High { y: tall, speed: 0.0, to: tall, at: self.center, wait: 0.0 });
            high.at = self.center;
            // Up quickly, before the view is over it; down once nothing has stood as high a moment, and gently (over a town
            // it does not go down between the towers).
            high.wait = if tall < high.to { high.wait + dt } else { 0.0 };
            if high.wait == 0.0 || high.wait > 0.5 {
                high.to = tall;
            }
            // (From and at where it begins to raise it.)
            let to = high.to.max(least);
            if high.y < least {
                (high.y, high.speed) = (least, 0.0);
            }
            let (left, speed) = eased(high.y - to, high.speed, if to > high.y { UP } else { 8.0 }, dt);
            (high.y, high.speed) = (to + left, speed);
            // (Settles exactly, so a still camera stays the same.)
            if (to - high.y).abs() < 0.05 && high.speed.abs() < 1.0 {
                (high.y, high.speed) = (high.to, 0.0);
            }
            if high.speed != 0.0 || high.to != tall {
                ctx.request_repaint();
            }
            self.high[k] = Some(high);
            if high.y > least {
                over = higher(over, raised(cam, high.y, much));
            }
        }
        over
    }

    /// The view the free camera is to start with: over something tall raised above it, as [`Self::over_tall`] does.
    pub(super) fn start_higher(&mut self, rect: Rect, look_y: f32) -> Camera {
        let cam = self.street_camera(rect, look_y);
        self.tall_below(&cam).into_iter().flatten().fold(cam, |over, (tall, much)| higher(over, raised(cam, tall, much)))
    }

    /// How high things stand in what a camera shows, and in the way it moves back as it tilts; and how much (0 to 1) it is to
    /// stay above them: not at all once tilted enough, or turned by hand to look along the land.
    fn tall_below(&mut self, cam: &Camera) -> [Option<(f32, f32)>; 2] {
        let along = (self.base_pitch().min(65f32.to_radians()) - cam.pitch) / 20f32.to_radians();
        let half = cam.rect.size() * (0.5 / TOP_MAX * self.dolly);
        // (Its way is the middle of the lower half of the view, and a little on: what it would end up right in front of.)
        let (sin, cos) = cam.yaw.sin_cos();
        let back = half.y * 0.6;
        let way = [cam.target[0] - sin * back, cam.target[1], cam.target[2] + cos * back];
        let mut parts = [(cam.target, [half.x, half.y]), (way, [half.y * 0.2, back])].into_iter();
        COMES_DOWN.map(|[from, to]| {
            let (at, half) = parts.next()?;
            let x = ((self.tilt - from) / (to - from)).clamp(0.0, 1.0);
            let much = (1.0 - x * x * (3.0 - 2.0 * x)) * (1.0 - along).clamp(0.0, 1.0);
            if much <= 0.0 {
                return None;
            }
            Some((self.land()?.tallest(at, cam.yaw, half, allowed(cam)), much))
        })
    }
}

/// What is left of a way a frame later, and how fast it goes: as a spring that does not swing, it starts and stops little by
/// little (and never goes past its end).
pub(super) fn eased(left: f32, speed: f32, rate: f32, dt: f32) -> (f32, f32) {
    let (by, slows) = ((speed + rate * left) * dt, (-rate * dt).exp());
    let then = (left + by) * slows;
    if then * left <= 0.0 { (0.0, 0.0) } else { (then, (speed - rate * by) * slows) }
}

/// How much room a camera has over what it looks down at: no more than it usually is above the land.
fn room(cam: &Camera) -> f32 {
    cam.dist * cam.pitch.sin().min(ROOM)
}

/// How high things may stand in what a camera looks down at before they raise it.
fn allowed(cam: &Camera) -> f32 {
    cam.eye()[1] - room(cam)
}

/// The one of two cameras whose eye is higher.
fn higher(a: Camera, b: Camera) -> Camera {
    if b.eye()[1] > a.eye()[1] { b } else { a }
}

/// A camera that looks down moved straight up (still looking at the same place) until it has room over what stands as high as
/// `high`; `much` (0 to 1) of the way there, each part of the way as much nearer or further from the land as the others.
fn raised(cam: Camera, high: f32, much: f32) -> Camera {
    let (up, flat) = (cam.dist * cam.pitch.sin(), cam.dist * cam.pitch.cos());
    let clear = high + room(&cam) - cam.target[1];
    if up <= 0.0 || clear <= up {
        return cam;
    }
    let up = up * (clear / up).powf(much);
    Camera { pitch: up.atan2(flat).min(std::f32::consts::FRAC_PI_2), dist: up.hypot(flat), ..cam }
}

/// The columns a level line of this length each way goes through, and how far along it (0 to 1) it comes into each.
fn columns(from: [f32; 2], by: [f32; 2]) -> impl Iterator<Item = ((i32, i32), f32)> {
    let mut at = from.map(|v| v.floor() as i32);
    let mut next = Some(0.0);
    std::iter::from_fn(move || {
        let here = ((at[0], at[1]), next?);
        // (How far along it the column's own edge is each way.)
        let edge = [0, 1].map(|a| if by[a] == 0.0 { f32::INFINITY } else { ((at[a] + i32::from(by[a] > 0.0)) as f32 - from[a]) / by[a] });
        let a = usize::from(edge[1] < edge[0]);
        at[a] += if by[a] > 0.0 { 1 } else { -1 };
        next = (edge[a] < 1.0).then_some(edge[a].max(0.0));
        Some(here)
    })
}

/// The land as the cameras ask it.
struct Land<'a> {
    img: &'a MapImage,
    street: &'a mut Street,
    world: Option<&'a mut World>,
}

impl Land<'_> {
    /// How high a column stands (`None` where there is nothing, or it is not known).
    fn column(&mut self, x: i32, z: i32) -> Option<Column> {
        match self.world.as_mut().and_then(|w| w.column(x, z)) {
            Some(there) => there,
            None => self.street.column(self.img, x, z),
        }
    }

    /// The height to look at over a point: that of the land around it (the middle one of the columns near it, so one tree or
    /// hole does not throw the camera about), and never below the column right under it.
    fn look_at(&mut self, x: f32, z: f32) -> Option<f32> {
        let (x, z) = (x.floor() as i32, z.floor() as i32);
        let mut near: Vec<f32> = (0..49).filter_map(|k| self.column(x + (k % 7 - 3) * 2, z + (k / 7 - 3) * 2)).map(|c| c.ground).collect();
        near.sort_by(f32::total_cmp);
        let middle = near.get(near.len() / 2).copied();
        self.column(x, z).map(|c| c.ground).into_iter().chain(middle).reduce(f32::max)
    }

    /// The highest thing (leaves too) in the column at a point and those beside it.
    fn highest_near(&mut self, x: f32, z: f32) -> Option<f32> {
        let (x, z) = (x.floor() as i32, z.floor() as i32);
        (0..9).filter_map(|k| self.column(x + k % 3 - 1, z + k / 3 - 1)).map(|c| c.top).reduce(f32::max)
    }

    /// How far the whole camera (eye and what it looks at together, so its angle and distance stay) must rise for nothing
    /// to be in the way: the line from what it looks at to the eye passing over the land, or the eye being `room` above what
    /// it does not pass over. And how far for the eye to be clear of whatever is right around it (leaves too). 0 when clear.
    fn clear_lift(&mut self, cam: &Camera, room: f32) -> (f32, f32) {
        let (eye, to) = (cam.eye(), cam.target);
        // The line is drawn from just above the land at the target (the height looked at eases and can lag inside a hill
        // while moving; that is not land in the way, but a wall right beside it is). It only goes up, so it is lowest where
        // it comes into a column.
        let here = self.column(to[0].floor() as i32, to[2].floor() as i32).map_or(f32::MAX, |c| c.top + 2.0);
        let base = self.highest_near(to[0], to[2]).map_or(0.0, |h| (h.min(here) + 0.5 - to[1]).max(0.0));
        let mut need = 0.0f32;
        for (ex, ez) in [(0.0, 0.0), (0.4, 0.4), (-0.4, 0.4), (0.4, -0.4), (-0.4, -0.4)] {
            let by = [eye[0] + ex - to[0], eye[2] + ez - to[2]];
            // (What is right beside the target is not in the way.)
            let from = (1.25 / by[0].hypot(by[1])).min(1.0);
            for ((x, z), k) in columns([to[0] + by[0] * from, to[2] + by[1] * from], by.map(|v| v * (1.0 - from))) {
                let Some(c) = self.column(x, z) else { continue };
                let line = to[1] + base + (eye[1] - to[1]) * (from + k * (1.0 - from));
                need = need.max((c.solid + 0.6 - line).min(c.solid + room - eye[1]));
            }
        }
        let out = self.highest_near(eye[0], eye[2]).map_or(0.0, |h| (h + 0.8 - eye[1]).max(0.0));
        (need, out)
    }

    /// How high things stand in the land up to `half` blocks to either side of a point and before and behind it, as seen by a
    /// camera turned `yaw`: the height at least [`LEAST`] of its columns come to, or the point's own where no more stand above
    /// it. Those nearer to the edge count less (see [`MIDDLE`]): as if they stood less far above the point. (How high it is up
    /// to `least` does not matter: a chunk with nothing higher is not looked through.)
    fn tallest(&mut self, at: [f32; 3], yaw: f32, half: [f32; 2], least: f32) -> f32 {
        let (sin, cos) = yaw.sin_cos();
        let reach = [half[0] * cos.abs() + half[1] * sin.abs(), half[0] * sin.abs() + half[1] * cos.abs()];
        let (x0, x1) = ((at[0] - reach[0]).floor() as i32, (at[0] + reach[0]).floor() as i32);
        let (z0, z1) = ((at[2] - reach[1]).floor() as i32, (at[2] + reach[1]).floor() as i32);
        // The highest so far, the lowest of them first.
        let mut best = vec![at[1]; LEAST];
        for (cz, cx) in (z0.div_euclid(16)..=z1.div_euclid(16)).flat_map(|cz| (x0.div_euclid(16)..=x1.div_euclid(16)).map(move |cx| (cz, cx))) {
            // (Most chunks have nothing as high as what was found already. A block is a little higher than one at most.)
            let highest = self.world.as_ref().and_then(|w| w.highest_in((cx, cz)));
            if highest.is_some_and(|h| h as f32 + 2.0 < best[0].max(least)) {
                continue;
            }
            for z in z0.max(cz * 16)..=z1.min(cz * 16 + 15) {
                for x in x0.max(cx * 16)..=x1.min(cx * 16 + 15) {
                    let (dx, dz) = (x as f32 + 0.5 - at[0], z as f32 + 0.5 - at[2]);
                    let out = ((dx * cos + dz * sin).abs() / half[0]).max((dx * sin - dz * cos).abs() / half[1]);
                    if out >= 1.0 {
                        continue;
                    }
                    let Some(top) = self.column(x, z).map(|c| c.top).filter(|top| *top > best[0]) else { continue };
                    let k = ((1.0 - out) / (1.0 - MIDDLE)).min(1.0);
                    let top = at[1] + (top - at[1]) * k * k * (3.0 - 2.0 * k);
                    if top > best[0] {
                        best.insert(best.partition_point(|b| *b < top), top);
                        best.remove(0);
                    }
                }
            }
        }
        best[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_view::Sheets;
    use eframe::egui::{Pos2, vec2};
    use mctk_world::Edition;
    use std::path::PathBuf;
    use std::sync::Arc;

    const MAP: Rect = Rect { min: Pos2::ZERO, max: Pos2::new(650.0, 584.0) };

    /// The land in the tests: level up to 64, with a tower up to 181 (12 by 7 blocks), a town of others by chunks further
    /// south, a pole, and a house 6 high.
    fn land_at(x: i32, z: i32) -> i32 {
        match (x, z) {
            (8..=19, 8..=14) => 181,
            (-40, 10) => 300,
            (-30..=-22, -60..=-52) => 70,
            (-64..=63, 64..) if x.rem_euclid(16) < 10 && z.rem_euclid(16) < 10 => 80 + (x.div_euclid(16) * 37 + z.div_euclid(16) * 53).rem_euclid(120),
            _ => 64,
        }
    }

    fn view() -> MapView {
        let mut m = MapView::new(PathBuf::from("no such world"), Edition::Java);
        // (Nothing in the picture: it is not drawn again for what was changed and is not saved.)
        m.image = Some((Arc::new(MapImage::blank(-8, -8, 256, 320)), Sheets::default()));
        let mut w = World::new(m.path.clone(), m.edition, &m.dimension, m.applied_slicer, Default::default());
        let stone = crate::world::intern_state("stone", "");
        w.take_in_all((-8, -8), (7, 13), |x, y, z| if y < land_at(x, z) { stone } else { 0 });
        m.gpu = Some(w);
        m
    }

    /// The camera a frame later.
    fn step(m: &mut MapView, ctx: &egui::Context) -> Camera {
        let time = ctx.input(|i| i.time) + 1.0 / 60.0;
        ctx.begin_pass(egui::RawInput { screen_rect: Some(MAP), time: Some(time), ..Default::default() });
        let y = m.ease_look_y(ctx);
        let cam = m.clear_camera(ctx, MAP, y);
        let _ = ctx.end_pass();
        cam
    }

    /// How far a point off the middle moved on the screen from one camera to the next (none where either does not see it).
    fn moved(a: &Camera, b: &Camera, p: [f32; 3]) -> f32 {
        match (a.project(p), b.project(p)) {
            (Some((a, _)), Some((b, _))) if MAP.contains(a) && MAP.contains(b) => (a - b).length(),
            _ => 0.0,
        }
    }

    /// Zooming in past the Top-down view beside a tower, at its edge and on it, with it behind the camera too: the camera
    /// stays out of it, and goes all the way down without a jump.
    #[test]
    fn it_never_comes_through_a_tower() {
        let ctx = egui::Context::default();
        for at in [vec2(13.0, 18.5), vec2(13.0, 15.5), vec2(20.5, 11.0), vec2(6.0, 6.0), vec2(13.0, 11.0), vec2(19.4, 14.6), vec2(13.0, 6.5), vec2(13.0, 2.0), vec2(13.0, -2.0), vec2(13.0, -6.0), vec2(9.0, -4.0)] {
            for (dolly, yaw) in [(1.0, 0.0), (1.0, 2.2), (2.5, 0.9)] {
                let mut m = view();
                (m.center, m.dolly, m.yaw, m.tilt) = (at, dolly, yaw, 0.001);
                let mut last = step(&mut m, &ctx);
                let (mut most, mut closest, mut against) = (0.0f32, f32::MAX, f32::MAX);
                let (mut lowest, mut up) = (f32::MAX, 0.0f32);
                let mut ys = Vec::new();
                for k in 1..=400 {
                    m.tilt = k as f32 / 400.0;
                    let cam = step(&mut m, &ctx);
                    let [x, y, z] = cam.eye();
                    let beside = (8.0 - x).max(x - 20.0).max(8.0 - z).max(z - 15.0);
                    assert!(y > 181.7 || beside > 0.4, "in the tower at {at:?}, tilt {}: {:?}", m.tilt, cam.eye());
                    // While it still looks down on its roof it has room over it (where that is not at the edge of the view).
                    if m.tilt < 0.25 && at.y > -5.0 {
                        closest = closest.min(y - 181.0);
                    }
                    // Nor does it come down onto it from behind: where the middle of the view meets the roof is some way off.
                    let [dx, dy, dz] = [0, 1, 2].map(|k| (cam.target[k] - cam.eye()[k]) / cam.dist);
                    let far = (y - 181.0) / -dy;
                    let on = y > 181.0 && (8.0..20.0).contains(&(x + dx * far)) && (8.0..15.0).contains(&(z + dz * far));
                    // (Tilted further it looks over it.)
                    if on && m.tilt < 0.6 {
                        against = against.min(far);
                    }
                    ys.push(y);
                    lowest = lowest.min(y);
                    up = up.max(y - lowest);
                    for (dx, dz) in [(0.0, 0.0), (6.0, 0.0), (-6.0, 5.0), (0.0, 9.0)] {
                        let (px, pz) = (at.x + dx, at.y + dz);
                        most = most.max(moved(&last, &cam, [px, land_at(px as i32, pz as i32) as f32, pz]));
                    }
                    last = cam;
                }
                assert!(closest > 20.0 && against > 15.0, "right against the roof at {at:?}, {dolly} off, turned {yaw}: {closest} and {against} blocks");
                assert!(most < 25.0, "a jump of {most} pixels in a step at {at:?}, {dolly} off, turned {yaw}");
                // (Past a corner of it only it rises a little.)
                assert!(up < 8.0, "up again by {up} blocks at {at:?}, {dolly} off, turned {yaw}");
                // And back up the same way.
                for (k, there) in ys.iter().enumerate().rev() {
                    m.tilt = (k + 1) as f32 / 400.0;
                    let off = step(&mut m, &ctx).eye()[1] - there;
                    assert!((-3.0..9.0).contains(&off), "back at tilt {} it is {off} blocks off at {at:?}, {dolly} off, turned {yaw}", m.tilt);
                }
            }
        }
    }

    /// Where nothing is tall the camera is where it always was; nor does a pole, a tower out of view, or one looked along the
    /// land at raise it.
    #[test]
    fn it_is_raised_over_tall_things_only() {
        let ctx = egui::Context::default();
        let same = |m: &mut MapView, what: &str| {
            let (y, cam) = (m.look_here().unwrap(), step(m, &ctx));
            let usual = m.street_camera(MAP, y);
            assert!(cam.target == usual.target && cam.pitch == usual.pitch && cam.dist == usual.dist, "{what}, tilt {}: {:?}, not {:?}", m.tilt, cam.eye(), usual.eye());
        };
        for tilt in [0.01, 0.1, 0.25, 0.4, 0.55, 0.7, 1.0] {
            for (at, what) in [(vec2(-90.0, 0.0), "level land"), (vec2(-38.0, 12.0), "a pole"), (vec2(13.0, 38.0), "a tower further off")] {
                let mut m = view();
                (m.center, m.tilt) = (at, tilt);
                same(&mut m, what);
            }
        }
        let mut m = view();
        (m.center, m.tilt, m.pitch_hand) = (vec2(13.0, 20.0), 0.4, Some(0.6));
        same(&mut m, "turned to look along the land");
        // (A house's height more is as much further off, no more than that.)
        (m.center, m.tilt, m.pitch_hand) = (vec2(-26.0, -48.0), 0.2, None);
        let (usual, cam) = (m.street_camera(MAP, 64.0), step(&mut m, &ctx));
        let more = cam.eye()[1] - usual.eye()[1];
        assert!((0.0..6.5).contains(&more), "{more} blocks higher over a house of 6");
    }

    /// Moved over a town the camera is above its roofs in time, and comes down only once they are behind it.
    #[test]
    fn it_rises_before_it_is_over_a_roof() {
        let ctx = egui::Context::default();
        let mut m = view();
        (m.center, m.tilt) = (vec2(-55.0, 30.0), 0.2);
        let mut heights = vec![step(&mut m, &ctx).eye()[1]];
        for k in 0..600 {
            // (35 blocks a second, across the towers' corners.)
            m.center = vec2(-55.0 + k as f32 * 0.17, 30.0 + k as f32 * 0.55 * (1.0 - k as f32 / 1200.0));
            let [x, y, z] = step(&mut m, &ctx).eye();
            let roof = (0..9).map(|k| land_at(x as i32 + k % 3 - 1, z as i32 + k / 3 - 1)).max().unwrap_or(0) as f32;
            assert!(y > roof + 6.0, "{} over a roof of {roof} at {x}, {z}", y - roof);
            heights.push(y);
        }
        // (It has to be quick, this fast over a tower; but it starts and stops rising little by little.)
        let steps: Vec<f32> = heights.windows(2).map(|w| (w[1] - w[0]) / (w[0] - 64.0)).collect();
        let (fast, sudden) = (steps.iter().fold(0.0f32, |m, s| m.max(s.abs())), steps.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs())));
        assert!(fast < 0.2 && sudden < 0.05, "it jumps: up to {fast} of its height in a frame, {sudden} more than in the one before");
        // Back over level land it comes all the way down again.
        m.center = vec2(-90.0, 0.0);
        (0..240).for_each(|_| _ = step(&mut m, &ctx));
        assert!(step(&mut m, &ctx) == m.street_camera(MAP, 64.0));
    }

    /// Moved on past the end of the land it comes down little by little too, and stays over the height last looked at.
    #[test]
    fn it_comes_down_gently_where_the_land_ends() {
        let ctx = egui::Context::default();
        for tilt in [0.2, 0.45] {
            let mut m = view();
            (m.center, m.tilt) = (vec2(5.0, 200.0), tilt);
            (0..240).for_each(|_| _ = step(&mut m, &ctx));
            let mut heights = vec![step(&mut m, &ctx).eye()[1]];
            for k in 0..900 {
                m.center.y = 200.0 + (k as f32 * 0.5).min(100.0);
                heights.push(step(&mut m, &ctx).eye()[1]);
            }
            let most = heights.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            assert!(heights[0] > 110.0 && most < 6.0, "at tilt {tilt}: {} high, by up to {most} blocks in a frame", heights[0]);
            let (last, y) = (step(&mut m, &ctx), m.look_y.unwrap());
            assert!(last == m.street_camera(MAP, y), "at tilt {tilt} it ends at {:?}, looking at {y}", last.eye());
        }
    }

    /// Tilted all the way and moved onto a tower, or along behind it until it stands between: up over it quickly, but not
    /// from one frame to the next.
    #[test]
    fn it_glides_up_over_a_tower() {
        let ctx = egui::Context::default();
        for (from, to) in [(vec2(13.0, 26.0), vec2(13.0, 11.0)), (vec2(30.0, 4.0), vec2(13.0, 4.0))] {
            let mut m = view();
            (m.center, m.tilt) = (from, 1.0);
            let mut heights = vec![step(&mut m, &ctx).eye()[1]];
            for k in 1..=200 {
                m.center = from + (to - from) * (k as f32 / 100.0).min(1.0);
                heights.push(step(&mut m, &ctx).eye()[1]);
            }
            let most = heights.windows(2).fold(0.0f32, |m, w| m.max(w[1] - w[0]));
            let between = heights.iter().filter(|y| (80.0..180.0).contains(*y)).count();
            assert!(heights[0] < 80.0 && heights[200] > 181.0 && most < 20.0 && between < 15, "to {to:?}: from {} to {}, by up to {most} in a frame, {between} frames between", heights[0], heights[200]);
        }
    }

    /// Zoomed on past Top-down, where the rulers are gone from one frame to the next, the land stays where it is.
    #[test]
    fn the_land_stays_where_it_is_as_the_tilt_begins() {
        let ctx = egui::Context::default();
        let beside = Rect::from_min_max(MAP.min + Vec2::splat(crate::map_view::RULER), MAP.max);
        for (turned, dolly) in [(0.0, 1.0), (0.0, 2.5), (0.8, 1.0)] {
            let mut m = view();
            (m.center, m.can_rotate, m.yaw, m.zoom) = (vec2(-90.0, 0.0), true, turned, TOP_MAX / dolly);
            let mut last = m.above_camera(beside, 64.0);
            m.dolly = dolly;
            for k in 0..=300 {
                m.tilt = 0.001 + k as f32 * 0.001;
                let cam = step(&mut m, &ctx);
                for (dx, dz) in [(0.0, 0.0), (9.0, 0.0), (-9.0, 7.0), (0.0, -8.0)] {
                    let by = moved(&last, &cam, [m.center.x + dx, 64.0, m.center.y + dz]);
                    assert!(by < 1.0, "{by} pixels from one to the next at tilt {}, turned {turned}, {dolly} off", m.tilt);
                }
                last = cam;
            }
            assert_eq!([last.target[0], last.target[2]], [-90.0, 0.0]);
        }
    }

    /// The free camera turned on over or beside a tower starts above it, and where it was anywhere else.
    #[test]
    fn the_free_camera_starts_above_a_tower() {
        let start = |at: Vec2, tilt: f32| {
            let mut m = view();
            (m.center, m.tilt) = (at, tilt);
            m.look_y = (tilt > 0.0).then(|| m.look_here()).flatten();
            let usual = m.street_camera(MAP, m.look_y.unwrap_or(0.0)).eye()[1];
            m.set_free_camera(true, MAP);
            let y = m.look_y.expect("a height of its own");
            let ctx = egui::Context::default();
            assert!(m.clear_camera(&ctx, MAP, y) == m.street_camera(MAP, y), "it goes where it is put");
            (m.street_camera(MAP, y).eye()[1], usual)
        };
        for tilt in [0.0, 0.05, 0.2] {
            assert!(start(vec2(13.0, 18.5), tilt).0 > 181.0 + 15.0, "beside it, from tilt {tilt}");
            assert!(start(vec2(13.0, 11.0), tilt).0 > 181.0 + 15.0, "over it, from tilt {tilt}");
        }
        let (eye, usual) = start(vec2(-90.0, 0.0), 0.5);
        assert!((eye - usual).abs() < 1e-3);
        let (eye, usual) = start(vec2(13.0, 24.0), 1.0);
        assert!((eye - usual).abs() < 1e-3, "beside it already");
    }

    /// Turned on in the tilted view it starts with exactly what was seen there: raised over a tower, over one that stands
    /// between, or neither.
    #[test]
    fn the_free_camera_starts_with_the_view_there_was() {
        let ctx = egui::Context::default();
        let (mut higher, mut lifted) = (0, 0);
        for tilt in [0.3, 0.45, 0.6, 0.7, 0.75, 0.8, 0.9, 1.0] {
            for at in [vec2(13.0, 18.5), vec2(13.0, 11.0), vec2(13.0, 4.0), vec2(13.0, -2.0), vec2(-26.0, -48.0), vec2(-90.0, 0.0)] {
                for yaw in [0.0, 2.2] {
                    let mut m = view();
                    (m.center, m.tilt, m.yaw) = (at, tilt, yaw);
                    (0..240).for_each(|_| _ = step(&mut m, &ctx));
                    let (was, dolly) = (step(&mut m, &ctx), m.dolly);
                    higher += i32::from(was.pitch > m.base_pitch() + 0.05);
                    lifted += i32::from(m.lift > 1.0);
                    m.set_free_camera(true, MAP);
                    let now = step(&mut m, &ctx);
                    let off = [0, 1, 2].map(|k| now.eye()[k] - was.eye()[k]);
                    assert!(off.iter().all(|d| d.abs() < 0.05) && (now.pitch - was.pitch).abs() < 1e-3, "at {at:?}, turned {yaw}, tilt {tilt}: {off:?} blocks off, looking down by {} after {}", now.pitch, was.pitch);
                    assert_eq!(m.dolly, dolly);
                }
            }
        }
        assert!(higher > 8 && lifted > 4, "raised in {higher} of them, lifted in {lifted}");
    }

    /// Over nothing at all the free camera has a height too: without one it could not be flown there.
    #[test]
    fn the_free_camera_flies_over_nothing() {
        let ctx = egui::Context::default();
        let mut m = view();
        m.center = vec2(5000.0, 0.0);
        m.set_free_camera(true, MAP);
        step(&mut m, &ctx);
        assert_eq!(m.look_y, Some(64.0));
        m.look_y = Some(90.0);
        step(&mut m, &ctx);
        assert_eq!(m.look_y, Some(90.0));
    }

    /// How high the land stands is taken from the blocks, and from the picture where they are not read in.
    #[test]
    fn heights_come_from_the_blocks_first() {
        let mut m = view();
        let stone = crate::world::intern_state("stone", "");
        let mut img = MapImage::blank(-8, -8, 256, 320);
        img.blocks.fill(stone);
        img.heights.fill(99);
        img.ground.fill(99);
        m.image = Some((Arc::new(img), Sheets::default()));
        let mut land = m.land().unwrap();
        assert_eq!(land.look_at(13.0, 11.0), Some(181.0));
        assert_eq!(land.look_at(13.0, 40.0), Some(64.0));
        assert_eq!(land.tallest([13.5, 64.0, 25.5], 0.0, [6.0, 24.0], 70.0), 181.0);
        let edge = land.tallest([13.5, 64.0, 30.5], 0.0, [6.0, 21.0], 70.0);
        assert!(edge > 80.0 && edge < 165.0, "near the edge of the view it counts less: {edge}");
        assert_eq!(land.tallest([13.5, 64.0, 25.5], std::f32::consts::FRAC_PI_2, [6.0, 24.0], 70.0), 64.0, "turned, it is not in view");
        assert_eq!(land.tallest([-39.5, 64.0, 10.5], 0.0, [8.0, 8.0], 70.0), 64.0, "a pole");
        land.world = None;
        assert_eq!((land.look_at(13.0, 11.0), land.tallest([13.5, 64.0, 25.5], 0.0, [6.0, 24.0], 70.0)), (Some(100.0), 100.0));
        assert_eq!(land.look_at(5000.0, 0.0), None);
        // (Not those of another dimension.)
        m.dimension = crate::map_view::DIMS[1].to_string();
        assert_eq!(m.look_here(), Some(100.0));
    }
}
