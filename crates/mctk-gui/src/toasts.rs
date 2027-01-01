//! The messages shown in the top-right corner ("toasts"). They stack, each unrolls on arrival and
//! rolls up after a few seconds, or at once with the X on it. They are a little see-through and
//! take the clicks that land on them; with the pointer over one it all but fades away (to see
//! what it covers). Every page uses them.

use eframe::egui::{self, Align2, Color32, Sense, pos2, vec2};

use crate::{motion, theme};
/// One message in the corner, and when it appeared (egui time).
pub struct Toast {
    id: u64,
    text: String,
    since: f64,
    /// Frames drawn so far; the unrolling starts only once the toast is really on screen.
    frames: u32,
    /// Seconds to wait before unrolling, so the toasts it pushes down have made room first.
    delay: f64,
    /// Where it was drawn last frame (the pointer over it makes it fainter).
    rect: Option<egui::Rect>,
    /// Its X was clicked: it rolls up now, whatever the pointer is over.
    closing: bool,
}

/// How long a message stays in the corner.
const TOAST_SECS: f64 = 3.5;
/// The widest a toast gets, and the room its text leaves for the margin and the X.
const TOAST_WIDTH: f32 = 320.0;
const PAD: f32 = 12.0 + 12.0;
/// Room beside the text for the close button.
const CLOSE_ROOM: f32 = 24.0;
/// Seconds the toast takes to unroll and to roll back up.
const OPEN_SECS: f64 = 0.45;
/// How long older toasts take to move down, before the new one starts to unroll.
const PUSH_SECS: f64 = 0.18;
/// Most messages shown at once; the oldest goes when another arrives.
const MAX_TOASTS: usize = 5;
const CLOSE_SECS: f64 = 0.35;

/// Whether a message reports something that went wrong, which is shown in red.
fn is_error(text: &str) -> bool {
    let t = text.to_lowercase();
    // Messages from the libraries stay English, so the English words count in every language.
    [crate::i18n::english("toasts.problem_words"), t!("toasts.problem_words")]
        .iter()
        .flat_map(|words| words.split('|'))
        .any(|w| !w.is_empty() && t.contains(w))
}

/// Set from the settings: only messages about something that went wrong are shown.
static ONLY_WARNINGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_only_warnings(on: bool) {
    ONLY_WARNINGS.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
}

/// The number of the next message: the editor has a list of its own, and no two messages are to be taken for one.
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Toasts {
    /// Adds a message on top. Every message gets its own toast, even a repeat of one still
    /// showing: the new one pushes the others down.
    pub fn push(&mut self, ctx: &egui::Context, text: String) {
        if ONLY_WARNINGS.load(std::sync::atomic::Ordering::Relaxed) && !is_error(&text) {
            return;
        }
        let now = ctx.input(|i| i.time);
        let delay = if self.list.is_empty() || motion::reduced() { 0.0 } else { PUSH_SECS };
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.list.push(Toast { id, text, since: now, frames: 0, delay, rect: None, closing: false });
        if self.list.len() > MAX_TOASTS {
            self.list.remove(0);
        }
    }

    /// Draws the messages; call once a frame.
    pub fn show(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.list.is_empty() {
            return;
        }
        // Asked outside `input`, which holds the context's lock.
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        // Under the title bar and the two bars a page can have there: each can have the button at its right end that closes it.
        // (And under the messages of the other list, where that has any.)
        let (pass, place) = (ctx.cumulative_pass_nr(), egui::Id::new("toasts-end"));
        let mut top = ctx.data(|d| d.get_temp(place)).filter(|(p, _): &(u64, f32)| *p == pass).map_or(crate::TITLE_BAR + 40.0 + 56.0 + 8.0, |(_, end)| end);
        let mut animating = false;
        // It eases out at both ends: unrolled from the right edge, rolled back up the same way.
        let ease = |x: f64| 1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3);
        // The newest is at the top and pushes the older ones down.
        for t in self.list.iter_mut().rev() {
            let area_id = egui::Id::new(("editor-toast", t.id));
            // Clicks go through it to what is under it; with the pointer over it, it all but
            // fades away (to see what it covers) and waits (to be read when the pointer leaves).
            let over = pointer.is_some_and(|p| t.rect.is_some_and(|r| r.contains(p)));
            if over && !t.closing {
                t.since = t.since.max(now - (TOAST_SECS - 2.0)).min(now - OPEN_SECS);
            }
            // The first frames only lay the toast out (and may arrive late when the app was
            // idle), so its clock starts after them and the unrolling is always seen from the start.
            if t.frames < 2 {
                t.since = now;
                t.frames += 1;
                ctx.request_repaint();
            }
            let age = now - t.since;
            if age >= TOAST_SECS {
                continue;
            }
            // (Reduce Motion: there at once, whole, and gone at once.)
            let still = motion::reduced();
            animating |= !still && (age < t.delay + OPEN_SECS || TOAST_SECS - age < CLOSE_SECS);
            let open = if still { 1.0 } else { ease((age - t.delay) / OPEN_SECS).min(ease((TOAST_SECS - age) / CLOSE_SECS)) as f32 };
            let error = is_error(&t.text);
            let y = ctx.animate_value_with_time(egui::Id::new(("editor-toast-y", t.id)), top, motion::secs(PUSH_SECS as f32));
            let fade = if over { 0.25 } else { 0.85 };
            let mut closed = false;
            let shown = egui::Area::new(area_id)
                // A toast takes the clicks that land on it (they do not reach what is under it).
                .interactable(true)
                // Under the tooltips, so a tooltip on a toast's own button shows above it.
                .order(egui::Order::Foreground)
                .anchor(Align2::RIGHT_TOP, vec2(-12.0, y))
                .show(ctx, |ui| {
                    let (fill, text_color) = if error { (Color32::from_rgb(0xC8, 0x3C, 0x3C), Color32::WHITE) } else { (theme::BLUE, Color32::WHITE) };
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let galley = ui.fonts(|f| {
                        f.layout(t.text.clone(), font, text_color, TOAST_WIDTH - PAD - CLOSE_ROOM)
                    });
                    let height = (galley.size().y + 16.0).max(38.0);
                    // As wide as its message needs (and its close button), up to a limit.
                    let width = (galley.size().x + PAD + CLOSE_ROOM).max(150.0);
                    let (full, _) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
                    // The card itself grows leftward from its right edge, like a scroll being
                    // unrolled: its left edge, corners included, travels, and what it passes is
                    // uncovered. Nothing here is masked.
                    let card = egui::Rect::from_min_max(
                        pos2(full.right() - width * open, full.top()),
                        full.max,
                    );
                    ui.painter().rect_filled(card, theme::radius(6), fill.gamma_multiply(fade));
                    let inside = ui.painter().with_clip_rect(card);
                    inside.galley(
                        pos2(full.left() + 12.0, full.center().y - galley.size().y / 2.0),
                        galley,
                        text_color.gamma_multiply(fade),
                    );
                    // The X that closes it (once it is unrolled).
                    if open > 0.95 {
                        let x_box = egui::Rect::from_center_size(pos2(full.right() - 16.0, full.top() + 19.0), vec2(20.0, 20.0));
                        let x = ui.interact(x_box, area_id.with("close"), Sense::click());
                        if x.hovered() {
                            ui.painter().rect_filled(x_box, theme::radius(4), Color32::from_white_alpha(40));
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let c = x_box.center();
                        let line = egui::Stroke::new(1.6_f32, text_color.gamma_multiply(fade.max(0.7)));
                        ui.painter().line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], line);
                        ui.painter().line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], line);
                        closed = x.clicked();
                    }
                });
            if closed {
                // Rolls up now.
                t.closing = true;
                t.since = now - if motion::reduced() { TOAST_SECS } else { TOAST_SECS - CLOSE_SECS };
                ctx.request_repaint();
            }
            // A new toast is drawn over the older ones it pushes down.
            if t.frames <= 2 {
                ctx.move_to_top(shown.response.layer_id);
            }
            t.rect = Some(shown.response.rect);
            top += shown.response.rect.height() + 8.0;
        }
        ctx.data_mut(|d| d.insert_temp(place, (pass, top)));
        self.list
            .retain(|t| now - t.since < TOAST_SECS);
        if animating {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window and the editor each have messages of their own: they are shown under each other.
    #[test]
    fn messages_of_two_lists_do_not_cover_each_other() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let (mut a, mut b) = (Toasts::default(), Toasts::default());
        a.push(&ctx, "error: one".into());
        b.push(&ctx, "error: two".into());
        for n in 0..12 {
            let _ = ctx.run(egui::RawInput { time: Some(f64::from(n) * 0.2), ..Default::default() }, |ctx| {
                a.show(ctx);
                b.show(ctx);
            });
        }
        let (a, b) = (a.list[0].rect.unwrap(), b.list[0].rect.unwrap());
        assert!(a.height() > 10.0 && a.bottom() < b.top(), "{a:?} {b:?}");
    }
}
