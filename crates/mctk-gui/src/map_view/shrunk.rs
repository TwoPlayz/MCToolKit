//! The flat map zoomed out: the picture shrunk by whole numbers, in squares made when they first come into view and drawn
//! at the shrink whose pixels come nearest to one screen pixel, so it stays sharp instead of blurring. The squares go by
//! the world, not by the picture: one that is whole stays when the picture moves on to another part of the world.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Color32, TextureHandle, Vec2};

use super::{draw_turned, FrameTime, MapFrame};
use crate::world::{self, Extent, MapImage};

/// Cells across and down one square. (A cell is a pixel of it: `f` columns of the world across, at the shrink `f`.)
pub const TILE: i32 = 96;

/// The most squares kept; a square is 36 KB.
const MOST: usize = 600;

struct Square {
    texture: TextureHandle,
    /// The picture had all of it (and the cells around it) when it was made.
    whole: bool,
    /// When the first of the chunks came in that are not in it yet.
    stale: Option<Instant>,
}

/// The squares made, by shrink and place.
#[derive(Default)]
pub struct Shrunk {
    made: BTreeMap<usize, HashMap<(i32, i32), Square>>,
    /// The shrink drawn last with nothing missing: it stands in while the squares of another are made.
    last: usize,
}

/// How [`Shrunk::show`] is to draw.
pub struct Show<'a> {
    pub f: usize,
    /// The spot in the world the squares are made outward from.
    pub focus: Vec2,
    pub tint: Color32,
    /// How long a square waits to be made again once chunks came in under it; with `None` nothing is made at all.
    pub settle: Option<Duration>,
    pub(super) time: &'a mut FrameTime,
}

impl Shrunk {
    pub fn clear(&mut self) {
        self.made.clear();
    }

    /// A chunk came into the picture: the squares it is in, or beside, are to be made again.
    pub fn chunk_in(&mut self, cx: i32, cz: i32, now: Instant) {
        for (f, squares) in &mut self.made {
            let f = *f as i32;
            let over = |c: i32| ((c * 16).div_euclid(f) - 1).div_euclid(TILE)..=((c * 16 + 15).div_euclid(f) + 1).div_euclid(TILE);
            for z in over(cz) {
                for x in over(cx) {
                    if let Some(s) = squares.get_mut(&(x, z)) {
                        s.stale.get_or_insert(now);
                    }
                }
            }
        }
    }

    /// The picture is of another part of the world now: the squares that were cut off at a side of the one before, or
    /// were to be made again, go.
    pub fn moved(&mut self) {
        self.made.values_mut().for_each(|squares| squares.retain(|_, s| s.whole && s.stale.is_none()));
    }

    /// Draws the map at the shrink `f`, and makes the squares of it that are missing or out of date (`make` gives one at a
    /// place): those nearest the focus first, as many as there is time for in a frame, one at least.
    pub fn show(&mut self, p: &egui::Painter, frame: &MapFrame, img: &MapImage, how: Show, mut make: impl FnMut(i32, i32) -> TextureHandle) {
        let Show { f, focus, tint, settle, time } = how;
        let (lo, hi) = frame.world_bounds();
        let span = (TILE as usize * f) as f32;
        let last = self.last;
        // The other shrinks are kept (drawn under this one while it is made, so that zooming fast never leaves a gap)
        // until there are too many.
        if self.made.values().map(HashMap::len).sum::<usize>() > MOST {
            self.made.retain(|ff, _| *ff == f || *ff == last);
            let in_view = |at: &(i32, i32)| {
                let a = vec2(at.0 as f32, at.1 as f32) * span;
                a.x < hi.x && a.x + span > lo.x && a.y < hi.y && a.y + span > lo.y
            };
            if let Some(squares) = self.made.get_mut(&f).filter(|s| s.len() > MOST) {
                squares.retain(|at, _| in_view(at));
            }
        }
        let squares = self.made.entry(f).or_default();
        // The squares of the picture that are in view.
        let picture = img.extent();
        let mut missing: Vec<(i32, i32)> = in_picture(picture, lo, hi, f).filter(|at| !squares.contains_key(at)).collect();
        let far = |at: &(i32, i32)| (vec2(at.0 as f32 + 0.5, at.1 as f32 + 0.5) * span - focus).length_sq();
        missing.sort_by(|a, b| far(a).total_cmp(&far(b)));
        let mut left = missing.len();
        if let Some(settle) = settle {
            // Then those out of date, the oldest first: made again in place (the old one showing till then), each once it has
            // been so a moment, so that the map fills in steadily.
            let mut due: Vec<(Instant, (i32, i32))> = in_picture(picture, lo, hi, f)
                .filter_map(|at| Some((squares.get(&at)?.stale?, at)))
                .filter(|(since, _)| since.elapsed() >= settle)
                .collect();
            due.sort_unstable();
            for at in missing.into_iter().chain(due.into_iter().map(|d| d.1)) {
                let texture = time.time(|| make(at.0, at.1));
                squares.insert(at, Square { texture, whole: whole(at, f, picture), stale: None });
                left = left.saturating_sub(1);
                if time.up() {
                    p.ctx().request_repaint();
                    break;
                }
            }
        }
        // Every shrink at hand, the coarsest first and this one last (on top). (Once this one is all made, it alone: the
        // faded layers would add up otherwise.)
        if left == 0 {
            self.last = f;
        }
        for (ff, squares) in self.made.iter().rev().filter(|(ff, _)| left > 0 && **ff != f).chain(self.made.get_key_value(&f)) {
            let span = (TILE as usize * ff) as f32;
            for (at, s) in squares {
                let a = vec2(at.0 as f32, at.1 as f32) * span;
                let b = a + Vec2::splat(span);
                if a.x < hi.x && b.x > lo.x && a.y < hi.y && b.y > lo.y {
                    draw_turned(p, s.texture.id(), frame, a, b, tint);
                }
            }
        }
    }
}

/// The squares at the shrink `f` over the part of a picture from `lo` to `hi` (in the world).
fn in_picture(picture: Extent, lo: Vec2, hi: Vec2, f: usize) -> impl Iterator<Item = (i32, i32)> {
    let span = TILE * f as i32;
    let range = move |min: i32, max: i32, lo: f32, hi: f32| {
        let (first, last) = ((lo.floor() as i32).max(min * 16), (hi.floor() as i32).min(max * 16 + 15));
        // (None at all when the view is off to a side of it.)
        first.div_euclid(span)..if last < first { first.div_euclid(span) } else { last.div_euclid(span) + 1 }
    };
    let (xs, zs) = (range(picture.min_x, picture.max_x, lo.x, hi.x), range(picture.min_z, picture.max_z, lo.y, hi.y));
    zs.flat_map(move |z| xs.clone().map(move |x| (x, z)))
}

/// Whether a picture has all of a square and of the ring of cells around it.
fn whole(at: (i32, i32), f: usize, picture: Extent) -> bool {
    let f = f as i32;
    let within = |at: i32, min: i32, max: i32| (at * TILE - 1) * f >= min * 16 && ((at + 1) * TILE + 1) * f <= (max + 1) * 16;
    within(at.0, picture.min_x, picture.max_x) && within(at.1, picture.min_z, picture.max_z)
}

/// The columns of a picture (`len` of them, the first at `org` in the world) that are in the cell `c`.
pub fn columns(c: i32, f: usize, org: i32, len: usize) -> std::ops::Range<usize> {
    let at = |c: i32| (c as i64 * f as i64 - org as i64).clamp(0, len as i64) as usize;
    at(c)..at(c + 1)
}

/// One square of the terrain shrunk by `f` in both directions, each pixel standing for a block of columns: their average
/// color and height, lit again from the heights so the lie of the land stays readable (and not left to average out), as a
/// texture that is not smoothed further.
pub fn terrain(ctx: &egui::Context, img: &MapImage, f: usize, tx: i32, tz: i32) -> TextureHandle {
    const N: usize = TILE as usize;
    // One cell more above and to the left, for the lighting of the first row and column.
    const G: usize = N + 1;
    // Per cell: columns drawn, summed color, summed height, water columns and their summed depth.
    type Cell = ([u32; 3], u32, u64, u32, u32);
    let mut cells: Vec<Cell> = vec![Default::default(); G * G];
    let across: Vec<_> = (0..G).map(|cx| columns(tx * TILE - 1 + cx as i32, f, img.min_x * 16, img.width)).collect();
    for cz in 0..G {
        for row in columns(tz * TILE - 1 + cz as i32, f, img.min_z * 16, img.height) {
            let row = row * img.width;
            for (cx, over) in across.iter().enumerate() {
                let c = &mut cells[cz * G + cx];
                for i in row + over.start..row + over.end {
                    if img.blocks[i] == 0 {
                        continue;
                    }
                    for k in 0..3 {
                        c.0[k] += img.albedo[i * 3 + k] as u32;
                    }
                    c.1 += 1;
                    c.2 = c.2.wrapping_add((img.heights[i] as i64 + 4096) as u64);
                    if img.water[i] > 0 {
                        c.3 += 1;
                        c.4 += img.water[i] as u32;
                    }
                }
            }
        }
    }
    let avg_y = |c: &Cell| (c.1 > 0).then(|| (c.2 / c.1 as u64) as i32 - 4096);
    // A slope's step between cells grows with the cells' size; softened so the relief deepens only
    // gently going out (and the half-size shrink is not much more contrasted than the picture
    // itself, which looked like losing detail zooming in).
    let soften = 1.0 / (f as f32).sqrt();
    let mut out = vec![0u8; N * N * 4];
    for z in 0..N {
        for x in 0..N {
            let i = (z + 1) * G + x + 1;
            let c = &cells[i];
            let Some(y) = avg_y(c) else { continue };
            let alb = [0, 1, 2].map(|k| (c.0[k] / c.1) as u8);
            let land = world::lit(alb, y, 0, avg_y(&cells[i - G]), avg_y(&cells[i - 1]), soften);
            // The more of the cell is water, the more it takes the color of water of that depth.
            let share = c.3 as f32 / c.1 as f32;
            let wet = match c.4.checked_div(c.3) {
                Some(q) => world::lit(alb, y, q as i32, None, None, 1.0),
                None => land,
            };
            let o = (z * N + x) * 4;
            for k in 0..3 {
                out[o + k] = (land[k] as f32 + (wet[k] as f32 - land[k] as f32) * share) as u8;
            }
            out[o + 3] = 255;
        }
    }
    ctx.load_texture(format!("world-map-lod{f}-{tx}-{tz}"), egui::ColorImage::from_rgba_unmultiplied([N, N], &out), egui::TextureOptions::NEAREST)
}
