//! The app's movement, in one place: how long things take, how they ease, and Reduce Motion,
//! which turns all of it off. Nothing here asks for a repaint once it has come to rest.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, Id, Painter, Rect, Response, Vec2, vec2};

/// Hover, press, a highlight or a tab sliding over.
const FAST: f32 = 0.12;
/// A page or a dialog arriving.
const NORMAL: f32 = 0.18;
/// How far below its place a page or dialog starts.
const RISE: f32 = 8.0;

static REDUCED: AtomicBool = AtomicBool::new(false);

pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

/// Takes the setting, once a frame: egui's own fades, folds and scrolling follow it too.
pub fn apply(ctx: &egui::Context, reduce: bool) {
    REDUCED.store(reduce, Ordering::Relaxed);
    // (Nor does a text field's cursor blink while the screens are off: see `go_on`.)
    let (time, blink) = (secs(FAST), !reduce && !crate::pace::dark());
    let style = ctx.style();
    if style.animation_time == time && style.visuals.text_cursor.blink == blink {
        return;
    }
    ctx.style_mut(|s| {
        s.animation_time = time;
        s.scroll_animation = if reduce { egui::style::ScrollAnimation::none() } else { Default::default() };
        s.visuals.text_cursor.blink = blink;
    });
}

/// `seconds`, or none at all with Reduce Motion.
pub fn secs(seconds: f32) -> f32 {
    if reduced() { 0.0 } else { seconds }
}

/// The time for pictures that move by themselves (water, clouds): stopped with Reduce Motion.
pub fn clock(ctx: &egui::Context) -> f64 {
    if reduced() { 0.0 } else { ctx.input(|i| i.time) }
}

/// Asks for the next frame of what goes on for long, such pictures or how far a conversion has come. Not while the screens
/// are off (see `pace::dark`): one is drawn when they come on, and with that it goes on.
pub fn go_on(ctx: &egui::Context, after: Duration) {
    if !crate::pace::dark() {
        ctx.request_repaint_after(after);
    }
}

/// Quick to start, gentle to arrive.
pub fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3)
}

#[derive(Clone, Copy)]
struct Clock {
    key: u64,
    start: f64,
    /// Frames still to be drawn before the clock runs: the first may be late (something being
    /// loaded), and the movement would be over before it was seen.
    waiting: u8,
    frame: u64,
}

fn progress(ctx: &egui::Context, id: Id, key: impl Hash, on_return: bool, seconds: f32) -> f32 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let key = hasher.finish();
    let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_pass_nr());
    let old: Option<Clock> = ctx.data(|d| d.get_temp(id));
    let fresh = match old {
        Some(c) => c.key != key || (on_return && c.frame + 1 < frame),
        None => on_return,
    };
    let mut c = match old {
        Some(c) if !fresh => c,
        _ => Clock { key, start: if fresh { now } else { f64::NEG_INFINITY }, waiting: if fresh { 2 } else { 0 }, frame: u64::MAX },
    };
    if c.waiting > 0 && c.frame != frame {
        c.start = now;
        c.waiting -= 1;
    }
    c.frame = frame;
    let t = if reduced() { 1.0 } else { ((now - c.start) as f32 / seconds).clamp(0.0, 1.0) };
    if t >= 1.0 {
        (c.start, c.waiting) = (f64::NEG_INFINITY, 0);
    } else {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, c));
    ease_out(t)
}

/// From 0 to 1 as something arrives: when first drawn, when drawn again after being away, and
/// when `key` changes. Call it every frame the thing is drawn.
pub fn enter(ctx: &egui::Context, id: Id, key: impl Hash) -> f32 {
    progress(ctx, id, key, true, NORMAL)
}

/// Like [`enter`], but only when `key` changes: for a part of a page that has its own arrival.
pub fn changed(ctx: &egui::Context, id: Id, key: impl Hash) -> f32 {
    progress(ctx, id, key, false, NORMAL)
}

/// Where something arriving is drawn, `t` of the way there.
pub fn rise(t: f32) -> Vec2 {
    vec2(0.0, (RISE * (1.0 - t)).round())
}

/// Fades a part of the page in, by covering it with what is left of the page's background. Call
/// it after the part is drawn (it covers the 3D views too, which an opacity would not).
pub fn veil(painter: &Painter, rect: Rect, t: f32) {
    if t < 1.0 {
        painter.rect_filled(rect, 0.0, crate::theme::bg().gamma_multiply(1.0 - t));
    }
}

/// A modal dialog that rises into place as the page behind it dims.
pub fn modal(ctx: &egui::Context, id: Id) -> egui::Modal {
    let t = enter(ctx, id.with("enter"), ());
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, rise(t)))
        .backdrop_color(Color32::from_black_alpha((100.0 * t) as u8))
}

/// The anchor offset of a centered window that rises into place (egui fades it).
pub fn window_offset(ctx: &egui::Context, id: &str) -> Vec2 {
    rise(enter(ctx, Id::new(("window-enter", id)), ()))
}

/// How far the pointer's arrival over a control has got (0 away, 1 over it).
pub fn hover(ctx: &egui::Context, resp: &Response) -> f32 {
    let on = resp.hovered() && resp.enabled();
    ctx.animate_bool_with_time(resp.id.with("hover"), on, secs(FAST))
}

/// A control's face, drawn in a little while it is pressed.
pub fn pressed(ctx: &egui::Context, resp: &Response, rect: Rect) -> Rect {
    let on = resp.sense.senses_click() && resp.is_pointer_button_down_on();
    let t = ctx.animate_bool_with_time(resp.id.with("press"), on, secs(FAST / 2.0));
    rect.shrink(1.5 * t)
}

/// The color `t` of the way from `a` to `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t)
}

/// A value that glides to `target` (a highlight moving to what was picked).
pub fn glide(ctx: &egui::Context, id: Id, target: f32) -> f32 {
    ctx.animate_value_with_time(id, target, secs(FAST))
}

/// egui's spinner, standing still with Reduce Motion and while the screens are off.
pub fn spinner(p: &Painter, rect: Rect, color: Color32) {
    use std::f64::consts::TAU;
    if !p.clip_rect().intersects(rect) {
        return;
    }
    let (from, turn, radius, width) = if reduced() || crate::pace::dark() {
        (0.0, TAU * 0.75, rect.height() / 2.0 - 1.0, 2.0_f32)
    } else {
        // (It turns and stretches as egui's own does, which can only be drawn where a `Ui` is.)
        p.ctx().request_repaint();
        let time = p.ctx().input(|i| i.time);
        (time * TAU, 240f64.to_radians() * time.sin(), rect.height() / 2.0 - 2.0, 3.0_f32)
    };
    let points = (0..=24)
        .map(|i| {
            let (sin, cos) = (from + turn * f64::from(i) / 24.0).sin_cos();
            rect.center() + radius * vec2(cos as f32, sin as f32)
        })
        .collect();
    p.add(egui::Shape::line(points, egui::Stroke::new(width, color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame at `time`; what `enter` gives for `key`, and what `changed` gives.
    fn frame(ctx: &egui::Context, time: f64, key: u32) -> (f32, f32) {
        let mut got = (0.0, 0.0);
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            got = (enter(ctx, Id::new("enter"), key), changed(ctx, Id::new("changed"), key));
        });
        got
    }

    #[test]
    fn arrivals_play_once_and_not_with_reduce_motion() {
        let ctx = egui::Context::default();
        apply(&ctx, false);
        // Something first drawn arrives; a part that has not changed does not.
        assert_eq!(frame(&ctx, 1.0, 1), (0.0, 1.0));
        frame(&ctx, 1.1, 1);
        assert_eq!(frame(&ctx, 2.0, 1), (1.0, 1.0));
        // A new key plays both, from the start.
        assert_eq!(frame(&ctx, 3.0, 2), (0.0, 0.0));
        frame(&ctx, 3.1, 2);
        let (t, _) = frame(&ctx, 3.15, 2);
        assert!(t > 0.0 && t < 1.0, "half way: {t}");
        assert_eq!(frame(&ctx, 4.0, 2), (1.0, 1.0));

        apply(&ctx, true);
        assert_eq!(frame(&ctx, 5.0, 3), (1.0, 1.0));
        assert_eq!(ctx.style().animation_time, 0.0);
        assert_eq!(secs(FAST), 0.0);
        assert_eq!(clock(&ctx), 0.0);
        apply(&ctx, false);
        assert_eq!(ctx.style().animation_time, FAST);
    }
}
