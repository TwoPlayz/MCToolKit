//! A picture of the flat map as the graphics card has it: squares of it, each a texture made once something in it is
//! drawn, and of which only the parts that change are sent again. The squares go by the world, not by the picture, so
//! they are still good when the picture moves on to another part of it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Color32, ColorImage, Rect, TextureHandle, TextureId, TextureOptions, Vec2};

use super::{draw_turned, FrameTime, MapFrame};

/// Pixels across and down one texture. (One for all of the picture took a long frame to make, and the picture of a long
/// world is wider than the largest texture a card takes.) A picture of part of a world is of whole squares: its sides
/// are at regions of 32 chunks.
const SHEET: i32 = 512;

/// Pixels across and down one of the parts sent again when chunks in it change.
const PART: i32 = 128;

/// How many parts' worth of pixels are sent in one frame at the most (8 MB).
const PARTS_A_FRAME: usize = 128;

/// How long a part that changed waits to be sent again: the chunks beside it are mostly on their way.
const AGAIN_AFTER: Duration = Duration::from_millis(80);

/// How many squares there are at the most, a megabyte each, with those the picture has moved away from.
const MOST: usize = 144;

/// The pixels of a picture: where the first of them is, how many there are across and down, and their colors.
pub struct Pixels<'a> {
    pub at: (i32, i32),
    pub width: usize,
    pub height: usize,
    pub rgba: &'a [u8],
}

impl Pixels<'_> {
    /// Its pixels in a square of `size` across, the first at `x`, `y`: where they begin, and what they are.
    fn cut(&self, x: i32, y: i32, size: i32) -> ((i32, i32), ColorImage) {
        let (left, top) = (x.max(self.at.0), y.max(self.at.1));
        let w = ((x + size).min(self.at.0 + self.width as i32) - left).max(0) as usize;
        let h = ((y + size).min(self.at.1 + self.height as i32) - top).max(0) as usize;
        let mut pixels = Vec::with_capacity(w * h);
        for row in (0..h).filter(|_| w > 0) {
            let from = (((top - self.at.1) as usize + row) * self.width + (left - self.at.0) as usize) * 4;
            // (A pixel is drawn solid or not at all, and then it is all zeros: nothing to multiply by.)
            pixels.extend(self.rgba[from..from + w * 4].chunks_exact(4).map(|c| Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3])));
        }
        ((left, top), ColorImage { size: [w, h], pixels })
    }

    /// Whether any of it is in a square of `size` across, the first pixel at `x`, `y`.
    fn reaches(&self, x: i32, y: i32, size: i32) -> bool {
        x < self.at.0 + self.width as i32 && x + size > self.at.0 && y < self.at.1 + self.height as i32 && y + size > self.at.1
    }
}

/// The square a part is in.
fn sheet_of(part: (i32, i32)) -> (i32, i32) {
    (part.0.div_euclid(SHEET / PART), part.1.div_euclid(SHEET / PART))
}

#[derive(Default)]
pub struct Sheets {
    /// The squares there are, and where the first pixel of each is (less than a whole square at the sides of a picture
    /// of all of a world).
    made: HashMap<(i32, i32), (TextureHandle, (i32, i32))>,
    /// The parts that changed since they were last sent, and when they first did.
    changed: HashMap<(i32, i32), Instant>,
}

impl Sheets {
    /// Some of the picture's pixels changed: `w` across and `h` down from `x`, `y`.
    pub fn changed(&mut self, (x, y): (i32, i32), (w, h): (i32, i32), now: Instant) {
        for py in y.div_euclid(PART)..=(y + h - 1).div_euclid(PART) {
            for px in x.div_euclid(PART)..=(x + w - 1).div_euclid(PART) {
                self.changed.entry((px, py)).or_insert(now);
            }
        }
    }

    /// Whether something changed that was not sent yet.
    pub fn unsent(&self) -> bool {
        !self.changed.is_empty()
    }

    /// Sends what changed, the parts nearest `middle` (in the picture's pixels) first and no more than goes in a frame. Unless
    /// this is the `last` of it, a part sent before waits a moment for more. Gives how long it is till there is more to send,
    /// if any is left.
    pub fn send(&mut self, ctx: &egui::Context, img: &Pixels, middle: Vec2, last: bool, time: &FrameTime) -> Option<Duration> {
        crate::lap!("stream: sheets");
        let across = SHEET / PART;
        let far = |part: &(i32, i32)| (vec2(part.0 as f32 + 0.5, part.1 as f32 + 0.5) * PART as f32 - middle).length_sq();
        let wait = |sheets: &Self, part: (i32, i32), since: Instant| match last || !sheets.made.contains_key(&sheet_of(part)) {
            true => Duration::ZERO,
            false => AGAIN_AFTER.saturating_sub(since.elapsed()),
        };
        let mut parts: Vec<(i32, i32)> = self.changed.iter().filter(|(part, since)| wait(self, **part, **since).is_zero()).map(|(part, _)| *part).collect();
        parts.sort_by(|a, b| far(a).total_cmp(&far(b)));
        let mut room = PARTS_A_FRAME;
        for part in parts {
            if room == 0 || room < PARTS_A_FRAME && time.began.elapsed() >= time.all {
                break;
            }
            // (Not one that has gone with the rest of its new sheet.)
            if self.changed.remove(&part).is_none() {
                continue;
            }
            let at = sheet_of(part);
            if let Some((sheet, first)) = self.made.get_mut(&at) {
                let (from, pixels) = img.cut(part.0 * PART, part.1 * PART, PART);
                sheet.set_partial([(from.0 - first.0) as usize, (from.1 - first.1) as usize], pixels, TextureOptions::NEAREST);
                room -= 1;
            } else {
                let (from, pixels) = img.cut(at.0 * SHEET, at.1 * SHEET, SHEET);
                self.made.insert(at, (ctx.load_texture("world-map", pixels, TextureOptions::NEAREST), from));
                self.changed.retain(|p, _| sheet_of(*p) != at);
                room = room.saturating_sub((across * across) as usize);
            }
        }
        self.changed.iter().map(|(part, since)| wait(self, *part, *since)).min()
    }

    /// The picture is of another part of the world now. The squares it no longer has stay (they are still what the world
    /// looks like there) until there are too many of them. One that not all of was sent goes: that is no longer there to send.
    pub fn moved(&mut self, img: &Pixels) {
        let Sheets { made, changed } = self;
        changed.retain(|p, _| {
            let there = img.reaches(p.0 * PART, p.1 * PART, PART);
            if !there {
                made.remove(&sheet_of(*p));
            }
            there
        });
        let middle = (img.at.0 + img.width as i32 / 2, img.at.1 + img.height as i32 / 2);
        let far = |s: &(i32, i32)| (s.0 * SHEET + SHEET / 2).abs_diff(middle.0).max((s.1 * SHEET + SHEET / 2).abs_diff(middle.1));
        let mut left: Vec<(i32, i32)> = self.made.keys().copied().filter(|s| !img.reaches(s.0 * SHEET, s.1 * SHEET, SHEET)).collect();
        left.sort_by_key(far);
        // (There is to be room for all of the picture's own, made yet or not.)
        let own = img.width.div_ceil(SHEET as usize) * img.height.div_ceil(SHEET as usize);
        for s in left.into_iter().skip(MOST.saturating_sub(own)) {
            self.made.remove(&s);
        }
    }

    /// The squares there are: each one's texture, and where it is (in the picture's pixels).
    pub fn each(&self) -> impl Iterator<Item = (TextureId, Rect)> + '_ {
        self.made.values().map(|(t, at)| (t.id(), Rect::from_min_size(vec2(at.0 as f32, at.1 as f32).to_pos2(), t.size_vec2())))
    }
}

/// Draws textures, each over a part of the world (in blocks), turned with the map.
pub fn draw(p: &egui::Painter, frame: &MapFrame, each: impl Iterator<Item = (TextureId, Rect)>) {
    let (lo, hi) = frame.world_bounds();
    let view = Rect::from_min_max(lo.to_pos2(), hi.to_pos2());
    for (t, r) in each.filter(|(_, r)| r.intersects(view)) {
        draw_turned(p, t, frame, r.min.to_vec2(), r.max.to_vec2(), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::Textures;

    /// Sends some of what changed, as in one frame. How long till there is more, if that was not all.
    fn frame(ctx: &egui::Context, card: &mut Textures, sheets: &mut Sheets, img: &Pixels, last: bool) -> Option<Duration> {
        let mut left = None;
        let o = ctx.run(egui::RawInput::default(), |ctx| left = sheets.send(ctx, img, vec2(700.0, 300.0), last, &FrameTime::start(true)));
        let sent: usize = o.textures_delta.set.iter().filter(|(id, _)| *id != TextureId::default()).map(|(_, d)| d.image.width() * d.image.height()).sum();
        assert!(sent <= (PARTS_A_FRAME + 16) * (PART * PART) as usize, "{sent} pixels in one frame");
        card.apply(&o.textures_delta);
        left
    }

    fn send_all(ctx: &egui::Context, card: &mut Textures, sheets: &mut Sheets, img: &Pixels) {
        let mut frames = 0;
        while let Some(wait) = frame(ctx, card, sheets, img, true) {
            assert!(wait.is_zero(), "the last of it does not wait");
            frames += 1;
            assert!(frames < 100, "it never ends");
        }
    }

    /// Every pixel of the picture gets to the card, whatever order the chunks come in and however few parts go in a frame,
    /// and what is there in the end is the picture as it is.
    #[test]
    fn all_of_the_picture_is_sent_a_little_at_a_time() {
        let (ctx, mut card, mut sheets) = (egui::Context::default(), Textures::default(), Sheets::default());
        // (All of a world: its sides are anywhere, on both sides of its middle.)
        let (left, top, w, h) = (-40 * 16, 9 * 16, 90 * 16, 70 * 16);
        let mut rgba = vec![0u8; w * h * 4];
        // Chunks from all over it, some of them put in again with something else.
        for round in 0..3u32 {
            for i in 0..90 * 70 {
                let i = (i * 577 + round as usize * 31) % (90 * 70);
                if (i + round as usize) % 3 == 0 {
                    continue;
                }
                let (x0, y0) = (i % 90 * 16, i / 90 * 16);
                for y in y0..y0 + 16 {
                    for x in x0..x0 + 16 {
                        rgba[(y * w + x) * 4..][..4].copy_from_slice(&[x as u8, y as u8, round as u8 + 1, 255]);
                    }
                }
                sheets.changed((left + x0 as i32, top + y0 as i32), (16, 16), Instant::now());
                if i % 400 == 0 {
                    frame(&ctx, &mut card, &mut sheets, &Pixels { at: (left, top), width: w, height: h, rgba: &rgba }, false);
                }
            }
        }
        send_all(&ctx, &mut card, &mut sheets, &Pixels { at: (left, top), width: w, height: h, rgba: &rgba });
        let mut seen = 0;
        for (tex, at) in sheets.each() {
            let (tw, th, px) = card.get(tex).expect("on the card");
            assert_eq!((*tw as f32, *th as f32), (at.width(), at.height()));
            for (k, c) in px.iter().enumerate() {
                let (x, y) = (at.left() as i32 - left + (k % tw) as i32, at.top() as i32 - top + (k / tw) as i32);
                let i = (y as usize * w + x as usize) * 4;
                assert_eq!(c.to_array(), rgba[i..i + 4], "pixel {x}, {y}");
            }
            seen += tw * th;
        }
        assert_eq!(seen, w * h, "the squares cover all of it, and nothing else");
    }

    /// A part that changes again soon after it was sent waits for more, and the next frame is not before it is due. A square
    /// that is new does not wait.
    #[test]
    fn a_part_sent_before_waits_a_moment() {
        let (ctx, mut card, mut sheets) = (egui::Context::default(), Textures::default(), Sheets::default());
        let (w, h) = (2 * SHEET as usize, SHEET as usize);
        let img = Pixels { at: (0, 0), width: w, height: h, rgba: &vec![9; w * h * 4] };
        sheets.changed((0, 0), (16, 16), Instant::now());
        assert_eq!(frame(&ctx, &mut card, &mut sheets, &img, false), None);
        assert!(!sheets.unsent());
        sheets.changed((16, 0), (16, 16), Instant::now());
        assert!(sheets.unsent());
        sheets.changed((SHEET, 0), (16, 16), Instant::now());
        let wait = frame(&ctx, &mut card, &mut sheets, &img, false).expect("the first square's part waits");
        assert!(sheets.made.len() == 2 && !wait.is_zero() && wait <= AGAIN_AFTER, "the next frame is in {wait:?}");
        std::thread::sleep(AGAIN_AFTER);
        assert_eq!(frame(&ctx, &mut card, &mut sheets, &img, false), None);
    }

    /// The picture moves on: what is in both is not sent again, what it had before stays as it was, and only so much of that.
    #[test]
    fn the_squares_stay_when_the_picture_moves_on() {
        let (ctx, mut card, mut sheets) = (egui::Context::default(), Textures::default(), Sheets::default());
        const ACROSS: usize = 4 * SHEET as usize;
        let color = |s: i32| [s as u8, (s >> 8) as u8, 7, 255];
        for step in 0..50 {
            let at = (step * SHEET, -2 * SHEET);
            let rgba: Vec<u8> = (0..ACROSS * ACROSS).flat_map(|i| color(step + (i % ACROSS) as i32 / SHEET)).collect();
            let img = Pixels { at, width: ACROSS, height: ACROSS, rgba: &rgba };
            sheets.moved(&img);
            // (Only its last column of squares is new.)
            let new = if step == 0 { ACROSS as i32 } else { SHEET };
            sheets.changed((at.0 + ACROSS as i32 - new, at.1), (new, ACROSS as i32), Instant::now());
            send_all(&ctx, &mut card, &mut sheets, &img);
            let there: Vec<Rect> = sheets.each().map(|(_, r)| r).collect();
            for (tex, r) in sheets.each() {
                let (_, _, px) = card.get(tex).expect("on the card");
                assert!(px.iter().all(|c| c.to_array() == color(r.left() as i32 / SHEET)), "{r} at step {step}");
            }
            assert_eq!(there.len(), MOST.min(16 + 4 * step as usize));
            assert!(there.iter().all(|r| r.right() as i32 > at.0 + 4 * SHEET - MOST as i32 / 4 * SHEET), "the nearest stay");
        }
        // One that not all of was sent does not.
        sheets.changed((49 * SHEET, -2 * SHEET), (16, 16), Instant::now());
        sheets.moved(&Pixels { at: (50 * SHEET, -2 * SHEET), width: ACROSS, height: ACROSS, rgba: &[] });
        assert!(!sheets.unsent() && !sheets.made.contains_key(&(49, -2)) && sheets.made.contains_key(&(49, -1)));
    }
}
