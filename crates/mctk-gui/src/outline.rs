//! The line round a mob, a player or a thing in the 3D view: one that is pointed at, selected, or about to be placed or
//! moved.

use std::sync::Arc;

use eframe::egui::{self, Color32, Mesh, Painter, Pos2, Rect, pos2};
use mctk_nbt::Tag;

use crate::street_view::{Camera, Street};

/// The lines drawn lately, each with what it was made from: while the figure, the camera and the color stay as they are it
/// is drawn again as it is, and a figure's faces are kept for as long as its data are the same. (With the camera close to
/// a player its faces cover the whole view many times over, and all of this is drawn again for every move of the pointer.)
#[derive(Default)]
pub struct Outlines {
    lately: Vec<Line>,
    /// Room for working one out, kept for the next.
    cells: Cells,
}

struct Line {
    of: Arc<Tag>,
    /// The corners of its faces in the world; none when it has no model here.
    faces: Vec<[[f32; 3]; 4]>,
    seen: Option<(Camera, Rect, Color32, Arc<Mesh>)>,
    /// The pass it was last drawn in.
    pass: u64,
}

impl Outlines {
    /// Draws the line round `e` in `color`: round the whole figure, not round each of its parts, two cells thick (a cell is
    /// about a pixel and a half) and through whatever stands in front of it. One with no model here gets its box.
    pub fn draw(&mut self, p: &Painter, cam: &Camera, e: &Arc<Tag>, bounds: Rect, color: Color32) {
        let pass = p.ctx().cumulative_pass_nr();
        self.lately.retain(|l| l.pass + 1 >= pass);
        let at = self.lately.iter().position(|l| Arc::ptr_eq(&l.of, e) || l.of == *e).unwrap_or_else(|| {
            let faces = crate::entities::entity(e, [0.0; 3]).map_or_else(Vec::new, |(quads, _)| quads.iter().map(|q| q.pos).collect());
            self.lately.push(Line { of: e.clone(), faces, seen: None, pass });
            self.lately.len() - 1
        });
        let line = &mut self.lately[at];
        // (The same data read again: from here on they are known at a glance.)
        (line.of, line.pass) = (e.clone(), pass);
        if !line.seen.as_ref().is_some_and(|(c, b, k, _)| c == cam && *b == bounds && *k == color) {
            line.seen = mesh(&mut self.cells, &line.faces, cam, bounds, color).map(|m| (*cam, bounds, color, Arc::new(m)));
        }
        match &line.seen {
            Some((.., mesh)) => drop(p.add(egui::Shape::mesh(mesh.clone()))),
            None => boxed(p, cam, e, color),
        }
    }
}

/// The box the game gives an entity.
pub fn boxed(p: &Painter, cam: &Camera, e: &Tag, color: Color32) {
    let Some(at) = e.get("Pos").and_then(Tag::as_list) else { return };
    let at = [0, 1, 2].map(|i| at.get(i).and_then(Tag::as_f64).unwrap_or(0.0) as f32);
    let (r, h) = crate::gpu_world::entity_size(e);
    Street::selection(p, cam, [at[0] - r, at[1], at[2] - r], [at[0] + r, at[1] + h, at[2] + r], color);
}

/// The line round `faces` as the camera sees them; empty when they are out of view, `None` when there are none before the
/// camera.
fn mesh(cells: &mut Cells, faces: &[[[f32; 3]; 4]], cam: &Camera, bounds: Rect, color: Color32) -> Option<Mesh> {
    let seen: Vec<[Pos2; 4]> = faces
        .iter()
        .filter_map(|f| {
            let [a, b, c, d] = f.map(|corner| cam.project(corner).map(|(at, _)| at));
            Some([a?, b?, c?, d?])
        })
        .collect();
    if seen.is_empty() {
        return None;
    }
    let mut out = Mesh::default();
    let Some((at, cell)) = cells.cover_all(&seen, bounds) else { return Some(out) };
    cells.around(|[x0, x1, y0, y1]| {
        let corner = |x: usize, y: usize| pos2(at.x + x as f32 * cell, at.y + y as f32 * cell);
        out.add_colored_rect(Rect::from_min_max(corner(x0, y0), corner(x1, y1)), color);
    });
    Some(out)
}

/// The cells of a grid over the view that a figure covers: a bit for each, row by row.
#[derive(Default)]
struct Cells {
    wide: usize,
    high: usize,
    /// How many numbers hold a row.
    words: usize,
    bits: Vec<u64>,
}

impl Cells {
    /// The cells `faces` cover, of a grid laid over them inside `bounds`: where it begins and how big a cell is. `None`
    /// when they are out of view.
    fn cover_all(&mut self, faces: &[[Pos2; 4]], bounds: Rect) -> Option<(Pos2, f32)> {
        let mut all = Rect::NOTHING;
        faces.iter().flatten().for_each(|c| all.extend_with(*c));
        let all = all.expand(6.0).intersect(bounds);
        if !(all.width() > 1.0 && all.height() > 1.0) {
            return None;
        }
        // About a pixel and a half each; fewer, bigger ones for a figure that fills the view.
        let cell = (all.width().max(all.height()) / 320.0).max(1.5);
        (self.wide, self.high) = ((all.width() / cell).ceil() as usize + 1, (all.height() / cell).ceil() as usize + 1);
        self.words = self.wide.div_ceil(64);
        self.bits.clear();
        self.bits.resize(self.words * self.high, 0);
        for f in faces {
            self.cover(f, all.min, cell);
        }
        Some((all.min, cell))
    }

    /// Covers what one face covers (a convex one, either way round): the cells whose middle is on the same side of all its
    /// edges. Those of a row lie side by side, so only where they begin and end is looked for.
    fn cover(&mut self, f: &[Pos2; 4], at: Pos2, cell: f32) {
        let of = Rect::from_points(f);
        let first = |v: f32| (v / cell).floor().max(0.0) as usize;
        let last = |v: f32, most: usize| ((v / cell).ceil() as usize).min(most - 1);
        let (x0, x1) = (first(of.left() - at.x), last(of.right() - at.x, self.wide));
        let (y0, y1) = (first(of.top() - at.y), last(of.bottom() - at.y, self.high));
        let edges = [0, 1, 2, 3].map(|k| (f[k], f[(k + 1) % 4]));
        // Which way round it is seen (one seen from its side, as good as a line, is tried both ways).
        let turn: f32 = edges.iter().map(|(a, b)| (a.x - f[0].x) * (b.y - f[0].y) - (b.x - f[0].x) * (a.y - f[0].y)).sum();
        let ways: &[f32] = if turn > 1.0 { &[1.0] } else if turn < -1.0 { &[-1.0] } else { &[1.0, -1.0] };
        for y in y0..=y1 {
            let mid = at.y + (y as f32 + 0.5) * cell;
            for way in ways {
                let (mut from, mut to) = (x0 as i32, x1 as i32);
                for (a, b) in &edges {
                    if from > to {
                        break;
                    }
                    let (down, across) = (b.y - a.y, (b.x - a.x) * (mid - a.y));
                    let inside = |x: i32| way * (across - down * (at.x + (x as f32 + 0.5) * cell - a.x)) >= 0.0;
                    if down == 0.0 {
                        // (A level edge has the whole row on one side.)
                        if !inside(from) {
                            to = from - 1;
                        }
                        continue;
                    }
                    // The edge's line crosses the row about here. The cells themselves say where exactly.
                    let near = ((a.x + across / down - at.x) / cell - 0.5).floor() as i32;
                    if way * down > 0.0 {
                        let mut x = near.clamp(from - 1, to);
                        while x < to && inside(x + 1) {
                            x += 1;
                        }
                        while x >= from && !inside(x) {
                            x -= 1;
                        }
                        to = x;
                    } else {
                        let mut x = near.clamp(from, to + 1);
                        while x > from && inside(x - 1) {
                            x -= 1;
                        }
                        while x <= to && !inside(x) {
                            x += 1;
                        }
                        from = x;
                    }
                }
                if from <= to {
                    self.cover_row(y, from as usize, to as usize);
                }
            }
        }
    }

    /// Covers the cells `from` to `to` of a row, both with it.
    fn cover_row(&mut self, y: usize, from: usize, to: usize) {
        let row = &mut self.bits[y * self.words..][..self.words];
        let (a, b) = (from / 64, to / 64);
        let (after, before) = (u64::MAX << (from % 64), u64::MAX >> (63 - to % 64));
        if a == b {
            row[a] |= after & before;
        } else {
            row[a] |= after;
            row[a + 1..b].fill(u64::MAX);
            row[b] |= before;
        }
    }

    /// The cells round the figure, up to two from it as the crow flies, in blocks: `each` gets one's columns and rows (from,
    /// and up to but without).
    fn around(&self, mut each: impl FnMut([usize; 4])) {
        let row = |y: usize| if y < self.high { &self.bits[y * self.words..][..self.words] } else { &[] };
        let bit = |r: &[u64], i: usize| r.get(i).copied().unwrap_or(0);
        // A row with its cells spread `by` to either side.
        let spread = |r: &[u64], i: usize, by: u32| {
            let (before, after) = (if i > 0 { r[i - 1] } else { 0 }, bit(r, i + 1));
            (1..=by).fold(r[i], |all, n| all | r[i] << n | before >> (64 - n) | r[i] >> n | after << (64 - n))
        };
        let (mut one, mut two, mut line) = (vec![0u64; self.words], vec![0u64; self.words], vec![0u64; self.words]);
        // Blocks that go on from the row above: columns, first row.
        let mut open: Vec<([usize; 2], usize)> = Vec::new();
        let mut runs: Vec<[usize; 2]> = Vec::new();
        for y in 0..self.high {
            // (There is no row above the first: a number past the last is none either.)
            let (up1, here, down1) = (row(y.wrapping_sub(1)), row(y), row(y + 1));
            let (up2, down2) = (row(y.wrapping_sub(2)), row(y + 2));
            for i in 0..self.words {
                one[i] = bit(up1, i) | here[i] | bit(down1, i);
                two[i] = bit(up2, i) | bit(down2, i);
            }
            for i in 0..self.words {
                line[i] = (spread(&one, i, 2) | spread(&two, i, 1)) & !here[i];
            }
            if self.wide % 64 != 0 {
                line[self.words - 1] &= (1 << (self.wide % 64)) - 1;
            }
            runs.clear();
            let mut x = 0;
            while let Some(from) = next(&line, x, true) {
                x = next(&line, from, false).unwrap_or(self.words * 64);
                runs.push([from, x]);
            }
            open.retain(|(r, first)| {
                let goes_on = runs.contains(r);
                if !goes_on {
                    each([r[0], r[1], *first, y]);
                }
                goes_on
            });
            for r in &runs {
                if !open.iter().any(|(o, _)| o == r) {
                    open.push((*r, y));
                }
            }
        }
        for (r, first) in open {
            each([r[0], r[1], first, self.high]);
        }
    }
}

/// The first bit from `from` on that is as asked for.
fn next(bits: &[u64], from: usize, set: bool) -> Option<usize> {
    let mut i = from / 64;
    let mut word = if set { *bits.get(i)? } else { !*bits.get(i)? } & u64::MAX << (from % 64);
    while word == 0 {
        i += 1;
        word = if set { *bits.get(i)? } else { !*bits.get(i)? };
    }
    Some(i * 64 + word.trailing_zeros() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;
    use std::collections::BTreeSet;

    fn mob(id: &str, yaw: f32) -> Arc<Tag> {
        let list = |kind, v: Vec<Tag>| Tag::List(mctk_nbt::List::from_tags(kind, v).unwrap());
        let mut c = mctk_nbt::Compound::new();
        c.insert("id".into(), Tag::String(format!("minecraft:{id}")));
        c.insert("Pos".into(), list(mctk_nbt::TagType::Double, vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]));
        c.insert("Rotation".into(), list(mctk_nbt::TagType::Float, vec![Tag::Float(yaw), Tag::Float(0.0)]));
        Arc::new(Tag::Compound(c))
    }

    fn camera(yaw: f32, pitch: f32, dist: f32, rect: Rect) -> Camera {
        Camera { target: [0.5, 65.0, 0.5], yaw, pitch, dist, rect, fov: crate::street_view::FOV_Y }
    }

    /// What is drawn in one pass.
    fn drawn(ctx: &egui::Context, lines: &mut Outlines, cam: &Camera, e: &Arc<Tag>) -> Vec<Arc<Mesh>> {
        let out = ctx.run(egui::RawInput { screen_rect: Some(cam.rect), ..Default::default() }, |ctx| {
            lines.draw(&ctx.layer_painter(egui::LayerId::background()), cam, e, cam.rect, Color32::WHITE);
        });
        out.shapes.into_iter().filter_map(|s| if let egui::Shape::Mesh(m) = s.shape { Some(m) } else { None }).collect()
    }

    /// A zombie seen from the side gets one line round the whole of it, and the middle of its body stays clear.
    #[test]
    fn a_mob_is_outlined_as_one_figure() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0));
        let cam = camera(0.0, 0.0, 6.0, rect);
        let line = drawn(&egui::Context::default(), &mut Outlines::default(), &cam, &mob("zombie", 0.0));
        let [line] = &line[..] else { panic!("one line, not {}", line.len()) };
        let blocks: Vec<Rect> = line.vertices.chunks(4).map(|v| Rect::from_points(&[v[0].pos, v[1].pos, v[2].pos, v[3].pos])).collect();
        let all = blocks.iter().fold(Rect::NOTHING, |all, b| all.union(*b));
        let mid = cam.project([0.5, 65.0, 0.5]).unwrap().0;
        assert!(all.height() > 150.0, "as tall as the zombie ({all})");
        assert!(!blocks.iter().any(|b| b.distance_to_pos(mid) < 10.0), "the middle of the body is not drawn over");
    }

    /// The line is made of the very cells that testing each cell of the grid against each face, and then each against all
    /// round it, gives: from afar, from near, from right in front (parts of it behind the camera), and from above.
    #[test]
    fn the_line_is_where_every_cell_tested_puts_it() {
        let rect = Rect::from_min_size(pos2(37.0, 21.0), vec2(913.0, 604.0));
        let mut cells = Cells::default();
        let mut lines = 0;
        for (n, id) in ["player", "zombie", "drowned", "spider", "chicken", "horse", "squid", "ghast", "villager"].into_iter().enumerate() {
            let faces: Vec<_> = crate::entities::entity(&mob(id, 37.0 * n as f32), [0.0; 3]).unwrap().0.iter().map(|q| q.pos).collect();
            for (yaw, pitch, dist) in [(0.3, 0.2, 40.0), (0.0, 0.0, 6.0), (1.1, 0.5, 5.0), (2.5, 0.35, 2.2), (4.0, 0.1, 1.2), (0.8, 1.5, 3.0), (5.2, -0.4, 0.9)] {
                let cam = camera(yaw, pitch, dist, rect);
                let seen: Vec<[Pos2; 4]> = faces.iter().filter_map(|f| { let [a, b, c, d] = f.map(|c| cam.project(c).map(|(s, _)| s)); Some([a?, b?, c?, d?]) }).collect();
                let Some((at, cell)) = cells.cover_all(&seen, rect) else { continue };
                let (w, h) = (cells.wide as i32, cells.high as i32);
                let mut covered = BTreeSet::new();
                for f in &seen {
                    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                        let c = pos2(at.x + (x as f32 + 0.5) * cell, at.y + (y as f32 + 0.5) * cell);
                        let side = [0, 1, 2, 3].map(|k| { let (a, b) = (f[k], f[(k + 1) % 4]); (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) });
                        if side.iter().all(|v| *v >= 0.0) || side.iter().all(|v| *v <= 0.0) {
                            covered.insert((x, y));
                        }
                    }
                }
                let near = |x: i32, y: i32| (-2..=2).any(|dy| (-2..=2).any(|dx| dx * dx + dy * dy <= 5 && covered.contains(&(x + dx, y + dy))));
                let want: BTreeSet<(i32, i32)> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|c| !covered.contains(c) && near(c.0, c.1)).collect();
                let (mut got, mut blocks, mut twice) = (BTreeSet::new(), 0, 0);
                cells.around(|[x0, x1, y0, y1]| {
                    blocks += 1;
                    for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x as i32, y as i32))) {
                        twice += usize::from(!got.insert((x, y)));
                    }
                });
                let off = got.symmetric_difference(&want).count();
                assert_eq!((off, twice), (0, 0), "{id} seen from {yaw} {pitch} {dist}: {} cells", want.len());
                assert!(blocks <= want.len() / 2 + 8, "{id}: {blocks} blocks for {} cells", want.len());
                lines += usize::from(!want.is_empty());
            }
        }
        assert!(lines > 50, "{lines} lines looked at");
    }

    /// While nothing changes the line is drawn again as it is, also when the same data were read again; it is made anew for
    /// another camera and for a mob that turned.
    #[test]
    fn a_line_is_made_once_while_nothing_changes() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0));
        let (ctx, mut lines, cam) = (egui::Context::default(), Outlines::default(), camera(0.0, 0.2, 5.0, rect));
        let first = drawn(&ctx, &mut lines, &cam, &mob("zombie", 0.0));
        assert!(Arc::ptr_eq(&first[0], &drawn(&ctx, &mut lines, &cam, &mob("zombie", 0.0))[0]), "the same again");
        let nearer = drawn(&ctx, &mut lines, &camera(0.0, 0.2, 4.0, rect), &mob("zombie", 0.0));
        assert_ne!(first[0].vertices.len(), 0);
        assert!(first[0] != nearer[0], "another camera");
        let turned = drawn(&ctx, &mut lines, &cam, &mob("zombie", 90.0));
        assert!(first[0] != turned[0], "it turned");
        // (What is no longer drawn is let go of.)
        drawn(&ctx, &mut lines, &cam, &mob("zombie", 90.0));
        assert_eq!(lines.lately.len(), 1);
    }

    /// Something with no model here gets the game's box round it.
    #[test]
    fn what_has_no_model_gets_its_box() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0));
        let (ctx, cam) = (egui::Context::default(), camera(0.4, 0.4, 6.0, rect));
        let out = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
            Outlines::default().draw(&ctx.layer_painter(egui::LayerId::background()), &cam, &mob("area_effect_cloud", 0.0), rect, Color32::WHITE);
        });
        assert!(out.shapes.iter().any(|s| matches!(s.shape, egui::Shape::LineSegment { .. } | egui::Shape::Path(_))), "its box");
        assert!(!out.shapes.iter().any(|s| matches!(s.shape, egui::Shape::Mesh(_))));
    }
}
