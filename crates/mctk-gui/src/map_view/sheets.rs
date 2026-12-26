//! The flat map's picture as the graphics card has it: squares of it, each a texture made once a chunk of it is drawn, and
//! of which only the parts that change are sent again.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Color32, ColorImage, Rect, TextureHandle, TextureId, TextureOptions, Vec2};

use super::{draw_turned, FrameTime, MapFrame};
use crate::world::MapImage;

/// Pixels across and down one texture. (One for all of the picture took a long frame to make, and the picture of a long
/// world is wider than the largest texture a card takes.)
const SHEET: usize = 512;

/// Pixels across and down one of the parts sent again when chunks in it change.
const PART: usize = 128;

/// How many parts' worth of pixels are sent in one frame at the most (8 MB).
const PARTS_A_FRAME: usize = 128;

/// How long a part that changed waits to be sent again: the chunks beside it are mostly on their way.
const AGAIN_AFTER: Duration = Duration::from_millis(80);

#[derive(Default)]
pub struct Sheets {
    made: HashMap<(usize, usize), TextureHandle>,
    /// The parts that changed since they were last sent, and when they first did.
    changed: HashMap<(usize, usize), Instant>,
}

impl Sheets {
    /// A chunk was put into the picture, its first pixel at `x`, `y`: that part of it is to be sent, and the edges of the
    /// chunks east and south of it (which it lit again).
    pub fn chunk_in(&mut self, img: &MapImage, x: usize, y: usize, now: Instant) {
        self.changed.entry((x / PART, y / PART)).or_insert(now);
        if x + 16 < img.width {
            self.changed.entry(((x + 16) / PART, y / PART)).or_insert(now);
        }
        if y + 16 < img.height {
            self.changed.entry((x / PART, (y + 16) / PART)).or_insert(now);
        }
    }

    /// Sends what changed, the parts nearest `middle` (in the picture's pixels) first and no more than goes in a frame. Unless
    /// this is the `last` of it, a part sent before waits a moment for more. Whether all of it has been sent.
    pub fn send(&mut self, ctx: &egui::Context, img: &MapImage, middle: Vec2, last: bool, time: &FrameTime) -> bool {
        crate::lap!("stream: sheets");
        let across = SHEET / PART;
        let sheet_of = |part: (usize, usize)| (part.0 / across, part.1 / across);
        let far = |part: &(usize, usize)| (vec2(part.0 as f32 + 0.5, part.1 as f32 + 0.5) * PART as f32 - middle).length_sq();
        let due = |part: (usize, usize), since: Instant| last || since.elapsed() >= AGAIN_AFTER || !self.made.contains_key(&sheet_of(part));
        let mut parts: Vec<(usize, usize)> = self.changed.iter().filter(|(part, since)| due(**part, **since)).map(|(part, _)| *part).collect();
        parts.sort_by(|a, b| far(a).total_cmp(&far(b)));
        let mut room = PARTS_A_FRAME;
        for part in parts {
            if room == 0 || room < PARTS_A_FRAME && time.began.elapsed() >= FrameTime::ALL {
                break;
            }
            // (Not one that has gone with the rest of its new sheet.)
            if self.changed.remove(&part).is_none() {
                continue;
            }
            let at = sheet_of(part);
            if let Some(sheet) = self.made.get_mut(&at) {
                let (x, y) = (part.0 * PART, part.1 * PART);
                sheet.set_partial([x - at.0 * SHEET, y - at.1 * SHEET], pixels(img, x, y, PART), TextureOptions::NEAREST);
                room -= 1;
            } else {
                let sheet = ctx.load_texture("world-map", pixels(img, at.0 * SHEET, at.1 * SHEET, SHEET), TextureOptions::NEAREST);
                self.made.insert(at, sheet);
                self.changed.retain(|p, _| sheet_of(*p) != at);
                room = room.saturating_sub(across * across);
            }
        }
        self.changed.is_empty()
    }

    /// The squares there are: each one's texture, and where it is in the picture (in its pixels).
    pub fn each(&self) -> impl Iterator<Item = (TextureId, Rect)> + '_ {
        self.made.iter().map(|(at, t)| (t.id(), Rect::from_min_size(vec2((at.0 * SHEET) as f32, (at.1 * SHEET) as f32).to_pos2(), t.size_vec2())))
    }

    /// Draws the picture over the part of the world it shows, turned with the map.
    pub fn draw(&self, p: &egui::Painter, frame: &MapFrame, img: &MapImage) {
        let org = vec2(img.min_x as f32 * 16.0, img.min_z as f32 * 16.0);
        let (lo, hi) = frame.world_bounds();
        for (tex, at) in self.each() {
            let (a, b) = (org + at.min.to_vec2(), org + at.max.to_vec2());
            if a.x < hi.x && b.x > lo.x && a.y < hi.y && b.y > lo.y {
                draw_turned(p, tex, frame, a, b, Color32::WHITE);
            }
        }
    }
}

/// A square of the picture's pixels (less of it at the picture's far edges).
fn pixels(img: &MapImage, x: usize, y: usize, size: usize) -> ColorImage {
    let (w, h) = (size.min(img.width - x), size.min(img.height - y));
    let mut pixels = Vec::with_capacity(w * h);
    for row in y..y + h {
        let from = (row * img.width + x) * 4;
        // (A column is drawn solid or not at all, and then its pixel is all zeros: nothing to multiply by.)
        pixels.extend(img.rgba[from..from + w * 4].chunks_exact(4).map(|c| Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3])));
    }
    ColorImage { size: [w, h], pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel of the picture gets to the card, whatever order the chunks come in and however few parts go in a frame,
    /// and what is there in the end is the picture as it is.
    #[test]
    fn all_of_the_picture_is_sent_a_little_at_a_time() {
        let ctx = egui::Context::default();
        let mut img = MapImage::blank(-40, 9, 90 * 16, 70 * 16);
        let mut sheets = Sheets::default();
        let mut card = crate::snapshot::Textures::default();
        let mut frame = |sheets: &mut Sheets, img: &MapImage, last: bool| {
            let mut all = false;
            let o = ctx.run(egui::RawInput::default(), |ctx| all = sheets.send(ctx, img, vec2(700.0, 300.0), last, &FrameTime::start()));
            let sent: usize = o.textures_delta.set.iter().filter(|(id, _)| *id != TextureId::default()).map(|(_, d)| d.image.width() * d.image.height()).sum();
            assert!(sent <= (PARTS_A_FRAME + (SHEET / PART).pow(2)) * PART * PART, "{sent} pixels in one frame");
            card.apply(&o.textures_delta);
            all
        };
        // Chunks from all over the picture, some of them put in again with something else.
        for round in 0..3u32 {
            for i in 0..90 * 70 {
                let i = (i * 577 + round as usize * 31) % (90 * 70);
                if (i + round as usize) % 3 == 0 {
                    continue;
                }
                let (cx, cz) = (i % 90, i / 90);
                for z in cz * 16..cz * 16 + 16 {
                    for x in cx * 16..cx * 16 + 16 {
                        let k = (z * img.width + x) * 4;
                        img.rgba[k..k + 4].copy_from_slice(&[x as u8, z as u8, round as u8 + 1, 255]);
                    }
                }
                sheets.chunk_in(&img, cx * 16, cz * 16, Instant::now());
                if i % 400 == 0 {
                    frame(&mut sheets, &img, false);
                }
            }
        }
        let mut frames = 0;
        while !frame(&mut sheets, &img, true) {
            frames += 1;
            assert!(frames < 100, "it never ends");
        }
        let mut seen = 0;
        for (tex, at) in sheets.each() {
            let (w, h, px) = card.get(tex).expect("on the card");
            assert_eq!((*w as f32, *h as f32), (at.width(), at.height()));
            for (k, c) in px.iter().enumerate() {
                let i = ((at.top() as usize + k / w) * img.width + at.left() as usize + k % w) * 4;
                assert_eq!(c.to_array(), img.rgba[i..i + 4], "pixel {i}");
            }
            seen += w * h;
        }
        assert_eq!(seen, img.width * img.height, "the squares cover all of it");
    }
}
