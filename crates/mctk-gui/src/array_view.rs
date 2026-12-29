//! The map editor: a map's colors (an array of 128 x 128 color ids) as the picture they are, with a picture of the user's
//! made into map colors, or the map cleared. Other arrays open in the hex editor (`hex_editor`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use eframe::egui::{self, Color32, Sense, TextureHandle, Ui, vec2};

use crate::theme;

/// What goes on in the map editor.
#[derive(Default)]
pub struct State {
    /// A picture being imported into a map, while its options are open.
    draft: Option<Draft>,
    /// Asked for by the buttons in the editor's bar, done on the next draw.
    import: bool,
    clear: bool,
}

impl State {
    /// The picture being imported, in map colors, if there is one. Its options are closed.
    pub fn take(&mut self) -> Option<std::sync::Arc<Vec<u8>>> {
        self.draft.take()?.result.map(|r| r.1)
    }

    /// Whether there is a picture for [`State::take`].
    pub fn has_picture(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.result.is_some())
    }

    /// With a picture all in one color being imported.
    #[cfg(test)]
    pub fn importing(rgb: [u8; 3]) -> State {
        let picture = image::RgbImage::from_pixel(4, 4, image::Rgb(rgb));
        let draft = Draft { name: "a.png".into(), source: std::sync::Arc::new(picture.into()), adjust: Adjust { fit: Fit::Stretch, ..Adjust::default() }, grab: None, result: None };
        State { draft: Some(draft), ..State::default() }
    }
}

/// Which map is drawn.
pub struct Panel<'a> {
    /// Identifies the array (its path), so each keeps its picture on the graphics card.
    pub key: &'a str,
    /// The tag's name.
    pub name: &'a str,
    pub read_only: bool,
}

/// What the page has to do after drawing: an undo step, a style refresh, a message.
#[derive(Default)]
pub struct Outcome {
    pub snapshot: bool,
    pub changed: bool,
    pub note: Option<String>,
}

/// Draws the map, with nothing around it.
pub fn show(ui: &mut Ui, p: &Panel, st: &mut State, values: &mut [i8]) -> Outcome {
    let mut out = Outcome::default();
    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
    map(ui, p, st, values, &mut out);
    out
}

/// Map color ids are `base * 4 + shade`; the bases are the game's block colors.
const MAP_BASES: [[u8; 3]; 62] = [
    [0, 0, 0],
    [127, 178, 56],
    [247, 233, 163],
    [199, 199, 199],
    [255, 0, 0],
    [160, 160, 255],
    [167, 167, 167],
    [0, 124, 0],
    [255, 255, 255],
    [164, 168, 184],
    [151, 109, 77],
    [112, 112, 112],
    [64, 64, 255],
    [143, 119, 72],
    [255, 252, 245],
    [216, 127, 51],
    [178, 76, 216],
    [102, 153, 216],
    [229, 229, 51],
    [127, 204, 25],
    [242, 127, 165],
    [76, 76, 76],
    [153, 153, 153],
    [76, 127, 153],
    [127, 63, 178],
    [51, 76, 178],
    [102, 76, 51],
    [102, 127, 51],
    [153, 51, 51],
    [25, 25, 25],
    [250, 238, 77],
    [92, 219, 213],
    [74, 128, 255],
    [0, 217, 58],
    [129, 86, 49],
    [112, 2, 0],
    [209, 177, 161],
    [159, 82, 36],
    [149, 87, 108],
    [112, 108, 138],
    [186, 133, 36],
    [103, 117, 53],
    [160, 77, 78],
    [57, 41, 35],
    [135, 107, 98],
    [87, 92, 92],
    [122, 73, 88],
    [76, 62, 92],
    [76, 50, 35],
    [76, 82, 42],
    [142, 60, 46],
    [37, 22, 16],
    [189, 48, 49],
    [148, 63, 97],
    [92, 25, 29],
    [22, 126, 134],
    [58, 142, 140],
    [86, 44, 62],
    [20, 180, 133],
    [100, 100, 100],
    [216, 175, 147],
    [127, 167, 150],
];

/// The color a map id is drawn with; ids 0 to 3 are transparent, unknown bases are magenta.
fn map_rgba(id: u8) -> [u8; 4] {
    let (base, shade) = ((id >> 2) as usize, id & 3);
    if base == 0 {
        return [0, 0, 0, 0];
    }
    let Some(c) = MAP_BASES.get(base) else {
        return [255, 0, 255, 255];
    };
    let m = [180u32, 220, 255, 135][shade as usize];
    [
        (c[0] as u32 * m / 255) as u8,
        (c[1] as u32 * m / 255) as u8,
        (c[2] as u32 * m / 255) as u8,
        255,
    ]
}

fn map(ui: &mut Ui, p: &Panel, st: &mut State, values: &mut [i8], out: &mut Outcome) {
    let mut draft = st.draft.take();
    let (mut apply, mut cancel, mut other) = (false, false, false);
    // The Import image and Clear map buttons are in the editor's bar (see `map_bar`).
    let clear = std::mem::take(&mut st.clear);
    if std::mem::take(&mut st.import) && draft.is_none() {
        draft = pick_image(p);
    }
    let scale = ((ui.available_width() - 20.0) / 128.0).floor().clamp(2.0, 3.0);
    let size = vec2(128.0 * scale, 128.0 * scale);
    let sense = if draft.is_some() { Sense::click_and_drag() } else { Sense::hover() };
    // The options sit beside the map when there is room for them, otherwise under it.
    let beside = draft.is_some() && ui.available_width() >= size.x + 20.0 + 300.0;
    // A checkerboard behind it shows which pixels are transparent.
    let (rect, resp);
    if beside {
        let row = ui.horizontal_top(|ui| {
            let canvas = ui.allocate_exact_size(size, sense);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                if let Some(d) = draft.as_mut() {
                    draft_controls(ui, d, &mut apply, &mut cancel, &mut other);
                }
            });
            canvas
        });
        (rect, resp) = row.inner;
    } else {
        if let Some(d) = draft.as_mut() {
            draft_controls(ui, d, &mut apply, &mut cancel, &mut other);
        }
        (rect, resp) = ui.allocate_exact_size(size, sense);
    }
    if let Some(d) = draft.as_mut() {
        // Tells the tree not to start a drag-select box from a press on the picture.
        ui.ctx().data_mut(|data| {
            data.get_temp_mut_or_default::<Vec<egui::Rect>>(egui::Id::new(NO_MARQUEE))
                .push(rect.expand(8.0))
        });
        navigate(ui, &resp, rect, scale, d);
        refresh(ui.ctx(), p, d);
    }
    // The picture being imported takes the place of the array's own colors while it is open.
    let previewed = draft.as_ref().and_then(|d| d.result.as_ref());
    let tex = match previewed {
        Some((_, _, t)) => t.clone(),
        None => {
            let hash = {
                let mut h = DefaultHasher::new();
                values.hash(&mut h);
                h.finish()
            };
            let tex_id = egui::Id::new(("array-map", p.key));
            let cached: Option<(u64, TextureHandle)> = ui.data(|d| d.get_temp(tex_id));
            match cached {
                Some((h, t)) if h == hash => t,
                _ => {
                    let mut px = Vec::with_capacity(values.len() * 4);
                    for v in values.iter() {
                        px.extend_from_slice(&map_rgba(*v as u8));
                    }
                    let image = egui::ColorImage::from_rgba_unmultiplied([128, 128], &px);
                    let t = ui.ctx().load_texture(
                        format!("array-map-{}", p.key),
                        image,
                        egui::TextureOptions::NEAREST,
                    );
                    ui.data_mut(|d| d.insert_temp(tex_id, (hash, t.clone())));
                    t
                }
            }
        }
    };
    let step = 8.0;
    for cy in 0..(size.y / step).ceil() as usize {
        for cx in 0..(size.x / step).ceil() as usize {
            let c = if (cx + cy) % 2 == 0 {
                Color32::from_gray(0x2A)
            } else {
                Color32::from_gray(0x36)
            };
            let r = egui::Rect::from_min_size(
                rect.min + vec2(cx as f32 * step, cy as f32 * step),
                vec2(step, step),
            )
            .intersect(rect);
            ui.painter().rect_filled(r, 0.0, c);
        }
    }
    ui.painter().image(
        tex.id(),
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let at = |pos: egui::Pos2| {
        let q = (pos - rect.min) / scale;
        let (x, z) = (q.x.floor() as i32, q.y.floor() as i32);
        ((0..128).contains(&x) && (0..128).contains(&z)).then(|| (z * 128 + x) as usize)
    };
    if draft.is_none() {
        if let Some(i) = resp.hover_pos().and_then(at) {
            let id = values[i] as u8;
            resp.clone().on_hover_text(t!("array_view.x_z_id_color_shade", value = i % 128, value2 = i / 128, id = id, value3 = id >> 2, value4 = id & 3));
        }
    } else if let Some(d) = draft.as_ref() {
        outline(ui, rect, scale, d);
    }
    if clear {
        out.snapshot = true;
        out.changed = true;
        values.fill(0);
        out.note = Some(t!("array_view.map_cleared").into());
    }
    if apply {
        if let Some((_, ids, _)) = draft.as_ref().and_then(|d| d.result.as_ref()) {
            out.snapshot = true;
            out.changed = true;
            for (v, id) in values.iter_mut().zip(ids.iter()) {
                *v = *id as i8;
            }
            out.note = Some(t!("array_view.picture_imported_as_map_colors").into());
        }
        draft = None;
    } else if cancel {
        draft = None;
    } else if other {
        if let Some(next) = pick_image(p) {
            draft = Some(next);
        }
    }
    st.draft = draft;
}

/// The buttons for a map, drawn in the editor's bar: they ask the map view to import a picture or
/// clear the map. `blank` is whether the map is already empty.
pub fn map_bar(ui: &mut Ui, p: &Panel, st: &mut State, blank: bool) {
    if st.draft.is_none() {
        if crate::widgets::compact_button(ui, t!("array_view.import_image"), !p.read_only)
            .on_hover_text(t!("array_view.turn_a_png_or_jpeg_into_map_colors"))
            .clicked()
        {
            st.import = true;
        }
        if crate::widgets::compact_button(ui, t!("array_view.clear_map"), !p.read_only && !blank)
            .on_hover_text(t!("array_view.erase_the_whole_map_to_transparent"))
            .clicked()
        {
            st.clear = true;
        }
    }
}

/// The options for a picture being imported.
fn draft_controls(ui: &mut Ui, d: &mut Draft, apply: &mut bool, cancel: &mut bool, other: &mut bool) {
    ui.label(egui::RichText::new(&d.name).color(theme::text_muted()));
    let a = &mut d.adjust;
    let fit = a.fit;
    egui::Grid::new("array-import-options")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.spacing_mut().slider_width = 130.0;
            ui.label(t!("array_view.fit"));
            let labels = Fit::ALL.map(Fit::label);
            let now = Fit::ALL.iter().position(|f| *f == a.fit).unwrap_or(0);
            if let Some(i) = crate::widgets::choice(ui, "array-fit", now, &labels) {
                a.fit = Fit::ALL[i];
            }
            ui.end_row();
            ui.label(t!("common.zoom"));
            ui.add(
                egui::Slider::new(&mut a.zoom, 0.1..=8.0)
                    .logarithmic(true)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|s| {
                        s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)
                    }),
            );
            ui.end_row();
            for (label, v) in [
                (t!("array_view.brightness"), &mut a.brightness),
                (t!("array_view.contrast"), &mut a.contrast),
                (t!("common.saturation"), &mut a.saturation),
            ] {
                ui.label(label);
                ui.add(egui::Slider::new(v, -100.0..=100.0).fixed_decimals(0));
                ui.end_row();
            }
            ui.label("");
            ui.checkbox(&mut a.dither, t!("array_view.dither"))
                .on_hover_text(t!("array_view.blend_neighboring_colors_to_approximate"));
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut a.smooth, t!("array_view.smoothing"))
                .on_hover_text(t!("array_view.smooth_the_picture_when_it_is_resized_off"));
            ui.end_row();
        });
    if a.fit != fit {
        // A new fit places the picture afresh: its own proportions, centerd, not zoomed.
        a.wx = 1.0;
        a.wy = 1.0;
        a.zoom = 1.0;
        a.ox = 0.0;
        a.oy = 0.0;
    }
    ui.horizontal_wrapped(|ui| {
        *apply = ui.button(t!("common.apply")).clicked();
        *cancel = ui.button(t!("common.cancel")).clicked();
        *other = ui.button(t!("array_view.choose_another")).clicked();
        if ui
            .button(t!("common.reset"))
            .on_hover_text(t!("array_view.zoom_shape_position_and_color_adjustments"))
            .clicked()
        {
            *a = Adjust { fit: a.fit, dither: a.dither, smooth: a.smooth, ..Adjust::default() };
        }
    });
    ui.label(
        egui::RichText::new(t!("array_view.drag_to_move_drag_an_edge_to_stretch"))
            .small()
            .color(theme::text_dim()),
    );
}

/// Tells the tree which parts of the screen are not for drag-select boxes.
pub const NO_MARQUEE: &str = "array-no-marquee";

/// The picture's size in map pixels, before it is rounded and cut to the map.
fn extent(img: &image::DynamicImage, a: &Adjust) -> (f32, f32) {
    const N: f32 = 128.0;
    let (w, h) = (img.width() as f32, img.height() as f32);
    let (sx, sy) = match a.fit {
        Fit::Stretch => (N / w, N / h),
        Fit::Fit => {
            let s = (N / w).min(N / h);
            (s, s)
        }
        Fit::Fill => {
            let s = (N / w).max(N / h);
            (s, s)
        }
    };
    (w * sx * a.zoom * a.wx, h * sy * a.zoom * a.wy)
}

/// Where the picture is on screen.
fn picture_rect(d: &Draft, rect: egui::Rect, scale: f32) -> egui::Rect {
    let (w, h) = extent(&d.source, &d.adjust);
    let center = rect.center() + vec2(d.adjust.ox, d.adjust.oy) * scale;
    egui::Rect::from_center_size(center, vec2(w, h) * scale)
}

/// Which edges of the picture a point is on: -1 left or top, 1 right or bottom, 0 neither.
fn edge_at(pic: egui::Rect, pos: egui::Pos2) -> Option<(i8, i8)> {
    const GRAB: f32 = 6.0;
    if !pic.expand(GRAB).contains(pos) {
        return None;
    }
    let side = |p: f32, lo: f32, hi: f32| {
        if (p - lo).abs() <= GRAB {
            -1
        } else if (p - hi).abs() <= GRAB {
            1
        } else {
            0
        }
    };
    let e = (side(pos.x, pic.left(), pic.right()), side(pos.y, pic.top(), pic.bottom()));
    (e != (0, 0)).then_some(e)
}

fn resize_cursor(e: (i8, i8)) -> egui::CursorIcon {
    match e {
        (_, 0) => egui::CursorIcon::ResizeHorizontal,
        (0, _) => egui::CursorIcon::ResizeVertical,
        (a, b) if a == b => egui::CursorIcon::ResizeNwSe,
        _ => egui::CursorIcon::ResizeNeSw,
    }
}

/// The picture's border, so its edges can be found.
fn outline(ui: &Ui, rect: egui::Rect, scale: f32, d: &Draft) {
    let pic = picture_rect(d, rect, scale);
    ui.painter().with_clip_rect(rect).rect_stroke(
        pic,
        0.0,
        egui::Stroke::new(1.0_f32, Color32::from_white_alpha(150)),
        egui::StrokeKind::Inside,
    );
}

/// Dragging moves the picture, dragging an edge stretches it, and the wheel zooms about the pointer.
fn navigate(ui: &mut Ui, resp: &egui::Response, rect: egui::Rect, scale: f32, d: &mut Draft) {
    let pic = picture_rect(d, rect, scale);
    if resp.drag_started() {
        d.grab = ui
            .input(|i| i.pointer.press_origin())
            .and_then(|p| edge_at(pic, p));
    }
    if !resp.dragged() {
        d.grab = None;
    }
    let hover = resp.hover_pos().and_then(|p| edge_at(pic, p));
    if resp.dragged() {
        let delta = resp.drag_delta() / scale;
        match d.grab {
            Some((gx, gy)) => {
                let (w, h) = extent(&d.source, &d.adjust);
                let a = &mut d.adjust;
                for (g, size, factor, offset, step) in [
                    (gx, w, &mut a.wx, &mut a.ox, delta.x),
                    (gy, h, &mut a.wy, &mut a.oy, delta.y),
                ] {
                    if g == 0 {
                        continue;
                    }
                    let target = (size + g as f32 * step).max(4.0);
                    let next = (*factor * target / size).clamp(0.02, 50.0);
                    let grown = size * next / *factor - size;
                    *factor = next;
                    // The edge opposite the one held stays where it is.
                    *offset += g as f32 * grown / 2.0;
                }
                ui.ctx().set_cursor_icon(resize_cursor((gx, gy)));
            }
            None => {
                d.adjust.ox += delta.x;
                d.adjust.oy += delta.y;
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
    } else if let Some(e) = hover {
        ui.ctx().set_cursor_icon(resize_cursor(e));
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    let a = &mut d.adjust;
    if !resp.hovered() {
        return;
    }
    let wheel = ui.input(|i| i.smooth_scroll_delta.y);
    if wheel == 0.0 {
        return;
    }
    let zoom = (a.zoom * (wheel * 0.0025).exp()).clamp(0.1, 8.0);
    if let Some(pos) = resp.hover_pos() {
        // Keeps the part of the picture under the pointer where it is.
        let rel = (pos - rect.center()) / scale;
        let ratio = zoom / a.zoom;
        a.ox = rel.x - (rel.x - a.ox) * ratio;
        a.oy = rel.y - (rel.y - a.oy) * ratio;
    }
    a.zoom = zoom;
    // So the page behind does not scroll as well.
    ui.input_mut(|i| {
        i.smooth_scroll_delta = egui::Vec2::ZERO;
        i.raw_scroll_delta = egui::Vec2::ZERO;
    });
}

/// How the picture is placed and adjusted before it is turned into map colors.
#[derive(Clone, Copy, PartialEq)]
struct Adjust {
    fit: Fit,
    dither: bool,
    /// Smooth resizing (else hard pixel edges).
    smooth: bool,
    /// Magnification on top of what `fit` gives.
    zoom: f32,
    /// Where the picture's middle is, in map pixels from the map's middle.
    ox: f32,
    oy: f32,
    /// Stretch of the width and height set by dragging the picture's edges.
    wx: f32,
    wy: f32,
    /// -100 to 100 each.
    brightness: f32,
    contrast: f32,
    saturation: f32,
}

impl Default for Adjust {
    fn default() -> Self {
        Adjust {
            fit: Fit::Fit,
            dither: true,
            smooth: true,
            zoom: 1.0,
            ox: 0.0,
            oy: 0.0,
            wx: 1.0,
            wy: 1.0,
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
        }
    }
}

impl Adjust {
    /// Changes whenever the result would.
    fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (self.fit as u8, self.dither, self.smooth).hash(&mut h);
        for v in [
            self.zoom,
            self.ox,
            self.oy,
            self.wx,
            self.wy,
            self.brightness,
            self.contrast,
            self.saturation,
        ] {
            v.to_bits().hash(&mut h);
        }
        h.finish()
    }

    fn colors(&self, rgba: &mut [u8]) {
        if self.brightness == 0.0 && self.contrast == 0.0 && self.saturation == 0.0 {
            return;
        }
        let c = self.contrast.clamp(-99.0, 99.0);
        let factor = (259.0 * (c + 255.0)) / (255.0 * (259.0 - c));
        let sat = 1.0 + self.saturation / 100.0;
        for px in rgba.chunks_exact_mut(4) {
            let rgb = [px[0] as f32, px[1] as f32, px[2] as f32];
            let gray = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
            for (o, v) in px.iter_mut().zip(rgb) {
                let v = gray + (v - gray) * sat;
                let v = factor * (v - 128.0) + 128.0 + self.brightness * 2.55;
                *o = v.clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// A picture being imported: the source and the last result, kept until an option changes it.
struct Draft {
    name: String,
    source: std::sync::Arc<image::DynamicImage>,
    adjust: Adjust,
    /// The edge being dragged, if the drag began on one.
    grab: Option<(i8, i8)>,
    result: Option<(u64, std::sync::Arc<Vec<u8>>, TextureHandle)>,
}

/// How an imported picture is made to fit the square map.
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum Fit {
    /// Squashed to the full map.
    Stretch,
    /// Whole picture, keeping its proportions; the rest of the map stays transparent.
    Fit,
    /// Fills the map, cutting off what overflows.
    Fill,
}

impl Fit {
    const ALL: [Fit; 3] = [Fit::Fit, Fit::Fill, Fit::Stretch];

    fn label(self) -> &'static str {
        match self {
            Fit::Stretch => t!("array_view.stretch"),
            Fit::Fit => t!("array_view.fit_keep_proportions"),
            Fit::Fill => t!("array_view.fill_crop"),
        }
    }
}

/// Every id a map can draw (colors 1 up, four shades each) with its color.
fn map_palette() -> Vec<(u8, [f32; 3])> {
    (4u8..(MAP_BASES.len() as u8 * 4))
        .map(|id| {
            let c = map_rgba(id);
            (id, [c[0] as f32, c[1] as f32, c[2] as f32])
        })
        .collect()
}

/// The map id closest to a color (green counts most, as the eye is most sensitive to it).
fn nearest(palette: &[(u8, [f32; 3])], c: [f32; 3]) -> (u8, [f32; 3]) {
    let mut best = (0u8, [0.0; 3]);
    let mut best_d = f32::MAX;
    for &(id, p) in palette {
        let d = 2.0 * (c[0] - p[0]).powi(2) + 4.0 * (c[1] - p[1]).powi(2) + 3.0 * (c[2] - p[2]).powi(2);
        if d < best_d {
            best_d = d;
            best = (id, p);
        }
    }
    best
}

/// Map ids for a 128 x 128 RGBA picture; mostly transparent pixels become id 0. With `dither`
/// the color error of each pixel is passed to its neighbors (Floyd-Steinberg).
fn quantize(rgba: &[u8], dither: bool) -> Vec<u8> {
    const N: usize = 128;
    let palette = map_palette();
    let mut work: Vec<[f32; 3]> = rgba
        .chunks_exact(4)
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();
    let mut ids = vec![0u8; N * N];
    for y in 0..N {
        for x in 0..N {
            let i = y * N + x;
            if rgba[i * 4 + 3] < 128 {
                continue;
            }
            let c = work[i].map(|v| v.clamp(0.0, 255.0));
            let (id, got) = nearest(&palette, c);
            ids[i] = id;
            if dither {
                let err = [c[0] - got[0], c[1] - got[1], c[2] - got[2]];
                let mut spread = |dx: isize, dy: usize, k: f32| {
                    let (nx, ny) = (x as isize + dx, y + dy);
                    if (0..N as isize).contains(&nx) && ny < N {
                        let j = ny * N + nx as usize;
                        for (w, e) in work[j].iter_mut().zip(err) {
                            *w += e * k;
                        }
                    }
                };
                spread(1, 0, 7.0 / 16.0);
                spread(-1, 1, 3.0 / 16.0);
                spread(0, 1, 5.0 / 16.0);
                spread(1, 1, 1.0 / 16.0);
            }
        }
    }
    ids
}

/// The picture placed on a 128 x 128 transparent canvas as RGBA bytes: sized by the fit mode and
/// zoom, centerd, then moved by the offset. Anything off the canvas is cut away.
fn place(img: &image::DynamicImage, a: &Adjust) -> Vec<u8> {
    use image::imageops::FilterType::{CatmullRom, Nearest};
    const N: f32 = 128.0;
    let (w, h) = extent(img, a);
    let tw = w.round().clamp(1.0, 4096.0) as u32;
    let th = h.round().clamp(1.0, 4096.0) as u32;
    let scaled = img.resize_exact(tw, th, if a.smooth { CatmullRom } else { Nearest }).to_rgba8();
    let mut canvas = image::RgbaImage::new(128, 128);
    let x = (N / 2.0 - tw as f32 / 2.0 + a.ox).round() as i64;
    let y = (N / 2.0 - th as f32 / 2.0 + a.oy).round() as i64;
    image::imageops::replace(&mut canvas, &scaled, x, y);
    canvas.into_raw()
}

/// Asks for a picture to import; large ones are shrunk first, since the map is only 128 x 128.
fn pick_image(p: &Panel) -> Option<Draft> {
    let path = rfd::FileDialog::new()
        .set_title(t!("array_view.import_image_2"))
        .add_filter(t!("array_view.pictures"), &["png", "jpg", "jpeg"])
        .pick_file()?;
    let img = match image::open(&path) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("Could not read the picture for {}: {e}", p.name);
            return None;
        }
    };
    let img = if img.width().max(img.height()) > 512 {
        img.resize(512, 512, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    Some(Draft {
        name: path.file_name().unwrap_or_default().to_string_lossy().to_string(),
        source: std::sync::Arc::new(img),
        adjust: Adjust::default(),
        grab: None,
        result: None,
    })
}

/// Brings the draft's result up to date with its options.
fn refresh(ctx: &egui::Context, p: &Panel, d: &mut Draft) {
    let key = d.adjust.key();
    if d.result.as_ref().is_some_and(|(k, _, _)| *k == key) {
        return;
    }
    let mut rgba = place(&d.source, &d.adjust);
    d.adjust.colors(&mut rgba);
    let ids = quantize(&rgba, d.adjust.dither);
    let mut px = Vec::with_capacity(ids.len() * 4);
    for id in &ids {
        px.extend_from_slice(&map_rgba(*id));
    }
    let image = egui::ColorImage::from_rgba_unmultiplied([128, 128], &px);
    let tex = match d.result.take() {
        Some((_, _, mut t)) => {
            t.set(image, egui::TextureOptions::NEAREST);
            t
        }
        None => ctx.load_texture(
            format!("array-import-{}", p.key),
            image,
            egui::TextureOptions::NEAREST,
        ),
    };
    d.result = Some((key, std::sync::Arc::new(ids), tex));
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_ids_split_into_color_and_shade() {
        assert_eq!(map_rgba(0), [0, 0, 0, 0]);
        // Grass, brightest shade.
        assert_eq!(map_rgba(4 + 2), [127, 178, 56, 255]);
        // Darkest shade of grass.
        assert_eq!(map_rgba(4 + 3), [67, 94, 29, 255]);
        assert_eq!(map_rgba(250), [255, 0, 255, 255]);
    }

    #[test]
    fn pictures_become_map_ids() {
        let mut rgba = vec![0u8; 128 * 128 * 4];
        for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
            // Left half grass green, right half see-through.
            if i % 128 < 64 {
                px.copy_from_slice(&[127, 178, 56, 255]);
            }
        }
        for dither in [false, true] {
            let ids = quantize(&rgba, dither);
            assert_eq!(ids[0], 4 + 2, "grass at its brightest shade");
            assert_eq!(ids[127], 0, "transparent stays transparent");
            assert_eq!(ids.len(), 128 * 128);
        }
        // Pure white is snow, whose brightest shade is exactly white.
        let white = vec![255u8; 128 * 128 * 4];
        assert_eq!(quantize(&white, false)[0], 8 * 4 + 2);
    }

    #[test]
    fn pictures_zoom_and_move_on_the_map() {
        let red = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            64,
            32,
            image::Rgba([255, 0, 0, 255]),
        ));
        let alpha = |px: &[u8], x: usize, y: usize| px[(y * 128 + x) * 4 + 3];
        // Fit: 2:1 picture across the width, bars above and below.
        let mut a = Adjust::default();
        let px = place(&red, &a);
        assert_eq!(alpha(&px, 64, 64), 255);
        assert_eq!(alpha(&px, 64, 10), 0);
        // Zoomed out it is smaller; zoomed in it fills the map.
        a.zoom = 0.5;
        assert_eq!(alpha(&place(&red, &a), 10, 64), 0);
        a.zoom = 4.0;
        assert_eq!(alpha(&place(&red, &a), 10, 10), 255);
        // Moving right leaves the left edge empty.
        a.zoom = 1.0;
        a.ox = 40.0;
        assert_eq!(alpha(&place(&red, &a), 10, 64), 0);
        assert_eq!(alpha(&place(&red, &a), 120, 64), 255);
        // Fill covers the whole map; stretch too.
        for fit in [Fit::Fill, Fit::Stretch] {
            let a = Adjust { fit, ..Adjust::default() };
            assert_eq!(alpha(&place(&red, &a), 3, 3), 255);
        }
    }
}
