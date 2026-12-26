//! All of a world too large for one picture, coarsely: it lies under the picture, so that no part of the world is empty
//! wherever the view goes. It is drawn once the picture is, by a pass over the whole world that fills the disk cache too.

use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Rect, TextureId, Vec2};

use super::sheets::{Pixels, Sheets};
use super::{chunk_at, FrameTime};
use crate::jobs::Job;
use crate::world::{Wanted, OVERVIEW_CELL};

pub struct Whole {
    progress: Wanted,
    /// Until the pass has ended.
    job: Option<Job<()>>,
    sheets: Sheets,
    /// Where the first pixel is in the world and how many blocks across each is, once known.
    place: Option<(Vec2, f32)>,
}

impl Whole {
    /// With the pass that draws it, just begun.
    pub fn new((progress, job): (Wanted, Job<()>)) -> Whole {
        Whole { progress, job: Some(job), sheets: Sheets::default(), place: None }
    }

    /// Takes over what was drawn since the last frame, that nearest `center` first (the view's middle, in the world).
    pub fn take(&mut self, ctx: &egui::Context, center: Vec2, time: &FrameTime) {
        *self.progress.focus.lock().expect("map focus") = Some(chunk_at(center));
        if self.job.as_ref().is_some_and(|j| j.take().is_some()) {
            self.job = None;
        }
        let ended = self.job.is_none();
        let mut overview = self.progress.overview.lock().expect("map overview");
        let mut left = None;
        if let Some(o) = &mut *overview {
            let place = (vec2(o.min_x as f32, o.min_z as f32) * 16.0, o.scale as f32 * 16.0 / OVERVIEW_CELL as f32);
            self.place = Some(place);
            let now = Instant::now();
            o.changed.drain(..).for_each(|(at, size)| self.sheets.changed(at, size, now));
            let pixels = Pixels { at: (0, 0), width: o.width, height: o.height, rgba: &o.rgba };
            left = self.sheets.send(ctx, &pixels, (center - place.0) / place.1, ended, time);
        }
        if let Some(wait) = left {
            ctx.request_repaint_after(wait);
        } else if !ended {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            // (The graphics card has it: up to 64 MB.)
            *overview = None;
        }
    }

    /// Its textures, and the part of the world each is over (in blocks).
    pub fn each(&self) -> impl Iterator<Item = (TextureId, Rect)> + '_ {
        let (org, across) = self.place.unwrap_or_default();
        self.sheets.each().map(move |(t, r)| (t, Rect::from_min_max((org + r.min.to_vec2() * across).to_pos2(), (org + r.max.to_vec2() * across).to_pos2())))
    }
}

#[cfg(test)]
mod tests {
    use super::super::MapView;
    use super::*;
    use crate::snapshot::Textures;
    use crate::world::{self, Edition, MapImage, MapProgress};

    /// Runs the map frame by frame until `done`. (Once there was a picture, there is one all the while.)
    fn run(ctx: &egui::Context, card: &mut Textures, m: &mut MapView, done: impl Fn(&MapView) -> bool) {
        let (began, had) = (Instant::now(), m.image.is_some());
        while !done(m) {
            assert!(began.elapsed() < Duration::from_secs(60), "it never comes to it");
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    m.show_map(ui, true);
                });
            });
            card.apply(&out.textures_delta);
            assert!(m.error.is_none() && (m.image.is_some() || !had));
            // (Nobody moves the mouse here: there are only the frames the map asks for.)
            let next = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(!m.drawing || next < Duration::from_secs(1), "no frame is asked for while it is drawn");
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    /// The picture goes where the view does, and is there as one drawn afresh, on the graphics card too. The rest of the
    /// world is on the overview.
    #[test]
    fn the_picture_goes_where_the_view_does() {
        let dir = std::env::temp_dir().join(format!("mctk-wide-map-{}", std::process::id()));
        let chunks = crate::tile_cache::tests::java_world(&dir, &[(0, 0), (1, 0), (7, 1), (40, 9)]);
        let (ctx, mut card) = (egui::Context::default(), Textures::default());
        crate::theme::install(&ctx);
        crate::icons::install_textures(&ctx);
        let mut m = MapView::new(dir.clone(), Edition::Java);
        // (With the Slicer on, nothing goes into the disk cache.)
        m.applied_slicer = Some((-64, 319));
        let drawn = |m: &MapView| m.image.is_some() && !m.drawing;
        run(&ctx, &mut card, &mut m, drawn);
        m.zoom = 1.0;
        let over = |region: (i32, i32)| vec2(region.0 as f32 * 512.0 + 90.0, region.1 as f32 * 512.0 + 200.0);
        let of = |img: &MapImage, (cx, cz): (i32, i32)| (cz - img.min_z) as usize * 16 * img.width + (cx - img.min_x) as usize * 16;
        // (In the end it moves on again and again before there is a picture.)
        for (region, hasty) in [((0, 0), false), ((7, 1), false), ((40, 9), false), ((1, 0), false), ((40, 9), true), ((7, 1), true), ((40, 9), true), ((0, 0), false)] {
            m.center = over(region);
            let here = chunk_at(m.center);
            let holds = |m: &MapView| m.image.as_ref().is_some_and(|(img, _)| img.extent().holds(here.0, here.1));
            if hasty {
                run(&ctx, &mut card, &mut m, |m| m.drawing || holds(m));
                continue;
            }
            run(&ctx, &mut card, &mut m, |m| drawn(m) && holds(m));
            let (img, sheets) = m.image.as_ref().unwrap();
            let afresh = MapProgress { around: Some((img.min_x + 128, img.min_z + 128)), ..Default::default() };
            world::render_map_with(&dir, Edition::Java, "minecraft:overworld", Some(319), -64, &afresh).unwrap();
            let afresh = world::picture(&afresh);
            assert_eq!(img.extent(), afresh.extent());
            assert!(img.blocks == afresh.blocks && img.heights == afresh.heights && img.blocks[of(img, here)..].iter().any(|b| *b != 0));
            // (But for the light on its first row and column, where the picture before had what is beside them.)
            let same = |i: usize| img.rgba[i * 4..i * 4 + 4] == afresh.rgba[i * 4..i * 4 + 4];
            assert!((0..img.blocks.len()).all(|i| i < img.width || i % img.width == 0 || same(i)));
            for (tex, r) in sheets.each() {
                let (w, _, px) = card.get(tex).expect("on the card");
                for (k, c) in px.iter().enumerate() {
                    let (x, z) = (r.left() as i32 + (k % w) as i32 - img.min_x * 16, r.top() as i32 + (k / w) as i32 - img.min_z * 16);
                    if x >= 0 && z >= 0 && (x as usize) < img.width && (z as usize) < img.height {
                        assert_eq!(c.to_array(), img.rgba[(z as usize * img.width + x as usize) * 4..][..4], "column {x}, {z}");
                    }
                }
            }
            if region == (0, 0) && m.painted.is_empty() {
                m.put_chunk_biomes(3, 21, &vec![Some("minecraft:desert".to_string()); 256]);
            }
        }
        // A biome painted before the picture went away and came back is still there.
        let (img, _) = m.image.as_ref().unwrap();
        assert!(chunks.contains(&(3, 21)) && img.biome[of(img, (3, 21))] == world::map_biome("minecraft:desert"));
        // One that changed while the picture was away is not: what it is now is read once the picture is back.
        m.center = over((40, 9));
        run(&ctx, &mut card, &mut m, |m| drawn(m) && m.chunk_surface(3, 21).is_none());
        m.biomes_unread(3, 21);
        assert!(m.to_read().is_empty(), "it is still away");
        m.center = over((0, 0));
        run(&ctx, &mut card, &mut m, |m| drawn(m) && m.chunk_surface(3, 21).is_some());
        let (img, _) = m.image.as_ref().unwrap();
        assert!(img.biome[of(img, (3, 21))] != world::map_biome("minecraft:desert"));
        assert_eq!(m.to_read(), [(3, 21)]);
        assert!(m.to_read().is_empty());
        // Every chunk is somewhere on the overview.
        run(&ctx, &mut card, &mut m, |m| m.whole.as_ref().is_some_and(|w| w.job.is_none()));
        let whole = m.whole.as_ref().unwrap();
        for (cx, cz) in chunks {
            let at = (vec2(cx as f32, cz as f32) * 16.0 + Vec2::splat(8.0)).to_pos2();
            let (tex, r) = whole.each().find(|(_, r)| r.contains(at)).expect("a texture over it");
            let (w, _, px) = card.get(tex).expect("on the card");
            let i = (at - r.min) / whole.place.unwrap().1;
            assert_eq!(px[i.y as usize * w + i.x as usize].a(), 255, "chunk {cx}, {cz}");
        }
        assert!(whole.progress.overview.lock().unwrap().is_none(), "the card has it, and nothing else");
        // Drawn anew, all of it goes.
        m.invalidate();
        assert!(m.whole.is_none() && m.image.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
