//! The seasonal themes (Settings, on by default): leaves fall behind the app's plain pages in the fall and snow in the
//! winter, and in December lights hang in the title bar and the logo wears a hat. All of it is drawn in little squares,
//! crisp like the game's own pictures.
//!
//! One field of pieces falls behind the whole window, and each part of it (the title bar, the sidebar, a page) draws
//! what of the field is in it, before its own content: so a piece passes from one into the next, and cards, buttons
//! and texts cover it. Where each piece is follows from the season's clock and the piece's number; nothing is kept for
//! them. Behind a world, its map or its data nothing falls: there only the still touches in the title bar stay.
//!
//! It costs a frame 30 times a second at most, and only while the window is the one being used and such a page is
//! open; otherwise the picture stands still (see `advance`). With Reduce Motion nothing falls at all.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Mesh, Painter, Pos2, Rangef, Rect, Shape, pos2, vec2};

use crate::{motion, theme};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Season {
    /// A month with nothing to show, or the setting is off.
    #[default]
    None,
    /// Leaves.
    Fall,
    /// Snow.
    Winter,
    /// December: snow, lights and a hat.
    Festive,
}

impl Season {
    /// The season of a month, 1 to 12.
    fn of_month(month: u32) -> Season {
        match month {
            9..=11 => Season::Fall,
            12 => Season::Festive,
            1 | 2 => Season::Winter,
            _ => Season::None,
        }
    }
}

/// The season today by this PC's clock, looked up again every minute (the app may be open as a month begins).
fn today() -> Season {
    static SEEN: Mutex<Option<(Instant, Season)>> = Mutex::new(None);
    #[cfg(debug_assertions)]
    if let Some(season) = dev().0 {
        return season;
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    match *seen {
        Some((at, season)) if at.elapsed() < Duration::from_secs(60) => season,
        _ => {
            let season = Season::of_month(mctk_console::local_now()[1]);
            *seen = Some((Instant::now(), season));
            season
        }
    }
}

/// Developer builds, for pictures and measurements: MCTK_DEV_SEASON=fall|winter|festive|none is the season whatever the
/// date, and `,awake` after it (`fall,awake`) lets things move in a window that is not the one being used.
#[cfg(debug_assertions)]
fn dev() -> (Option<Season>, bool) {
    static ASKED: std::sync::OnceLock<(Option<Season>, bool)> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| {
        let asked = std::env::var("MCTK_DEV_SEASON").unwrap_or_default();
        let season = match asked.split(',').next() {
            Some("fall") => Some(Season::Fall),
            Some("winter") => Some(Season::Winter),
            Some("festive") => Some(Season::Festive),
            Some("none") => Some(Season::None),
            _ => None,
        };
        (season, asked.ends_with(",awake"))
    })
}

/// The season's own time. It goes on only while the pieces may move, so a picture that stood still goes on from where
/// it was instead of jumping.
#[derive(Debug, Clone, Copy, Default)]
struct Air {
    /// What is shown now.
    season: Season,
    /// Whether pieces fall: a plain page is open, and Reduce Motion is off.
    falls: bool,
    /// Whether anything moves at all (not with Reduce Motion).
    moves: bool,
    /// Seconds, for swaying and twinkling.
    clock: f64,
    /// How far something falling one point a second has come, in heights of the window. (Kept as a share of the height,
    /// so the pieces keep their places while the window is resized.)
    fallen: f64,
    /// When the last frame was drawn.
    seen: f64,
}

/// The time between two frames of the falling pieces.
const FRAME: Duration = Duration::from_micros(33_400);

fn air_id() -> egui::Id {
    egui::Id::new("season-air")
}

/// What is shown now, as [`step`] left it.
fn air(ctx: &egui::Context) -> Air {
    ctx.data(|d| d.get_temp(air_id())).unwrap_or_default()
}

/// Once a frame, before anything is drawn. `on` is the setting, `plain` whether the page open is one that pieces fall
/// behind (not a world, its map or its data).
pub fn step(ctx: &egui::Context, on: bool, plain: bool) {
    advance(ctx, if on { today() } else { Season::None }, plain, motion::reduced());
}

/// Lets the season's time go on, and asks for the next frame when something falls. Nothing moves while the window is
/// not the one being used: an app left open behind others does not keep the PC busy with snow.
fn advance(ctx: &egui::Context, season: Season, plain: bool, reduced: bool) {
    let mut air = air(ctx);
    let (now, used, height, frame) = ctx.input(|i| (i.time, i.focused, i.screen_rect().height(), i.predicted_dt));
    #[cfg(debug_assertions)]
    let used = used || dev().1;
    air.season = season;
    air.moves = season != Season::None && !reduced;
    air.falls = air.moves && plain;
    if air.moves && used {
        // (After a pause it goes on from where it was.)
        let dt = (now - air.seen).clamp(0.0, 0.1);
        air.clock += dt;
        air.fallen += dt / f64::from(height + 2.0 * MARGIN).max(1.0);
        if air.falls {
            // (egui takes the time a frame lasts off what it is asked for.)
            ctx.request_repaint_after(FRAME + Duration::try_from_secs_f32(frame).unwrap_or_default());
        }
    }
    air.seen = now;
    ctx.data_mut(|d| d.insert_temp(air_id(), air));
}

// ---- Pictures ----

/// A picture in little squares, as many across as down, a text to a row: `.` where there is nothing, and 1, 2 and 3 for
/// the first, second and third of its colors.
type Sprite = &'static [&'static str];

/// The leaves, the big one first: a light half, a darker one, and the vein and stem.
const MAPLE: Sprite = &[
    ".....1.....",
    "....132....",
    "11..132..22",
    ".111132222.",
    ".131132232.",
    "..1313232..",
    "1111332222.",
    "..11132222.",
    "....132....",
    ".....3.....",
    ".....3.....",
];
const BIRCH: Sprite = &[
    "...1...",
    "..132..",
    ".11322.",
    ".11322.",
    "..132..",
    "...3...",
    "...3...",
];
const LAUREL: Sprite = &[
    "....113",
    "..11132",
    ".111322",
    ".11322.",
    ".13222.",
    ".3222..",
    "3......",
];
const LEAFLET: Sprite = &[
    "...13",
    ".1132",
    ".1322",
    ".322.",
    "3....",
];

/// Leaves that have come down, as they lie on something.
const LYING: [Sprite; 3] = [
    &[
        ".......",
        ".......",
        ".......",
        "....11.",
        "..11131",
        ".113322",
        "3.222..",
    ],
    &[
        "......",
        "......",
        "1.....",
        "1113..",
        ".13222",
        "..33..",
    ],
    LEAFLET,
];

/// The snowflakes, from the nearest to a far one.
const FLAKE: Sprite = &[
    "...2...",
    ".2.1.2.",
    "..111..",
    "2111112",
    "..111..",
    ".2.1.2.",
    "...2...",
];
const STAR: Sprite = &[
    "2.1.2",
    ".111.",
    "11111",
    ".111.",
    "2.1.2",
];
const CROSS: Sprite = &[
    ".2.",
    "212",
    ".2.",
];
const SPECK: Sprite = &["2"];

/// The hat on the logo in December: red, its shadow, and the white of the brim and the bobble.
const HAT: Sprite = &[
    ".........",
    ".........",
    ".........",
    "...1111..",
    "..111122.",
    ".11111233",
    ".11112.33",
    "33333333.",
    "33333333.",
];

/// A light on the string: its color, a glint on it, and the cap it hangs by.
const BULB: Sprite = &[
    "..3..",
    ".111.",
    ".211.",
    ".111.",
    "..1..",
];

/// The colors of a leaf, light half, dark half and vein: orange, red, gold, rust and brown.
const LEAF_COLORS: [[[u8; 3]; 3]; 5] = [
    [[0xF0, 0x9A, 0x3E], [0xD8, 0x77, 0x28], [0x93, 0x49, 0x17]],
    [[0xD9, 0x5B, 0x43], [0xB4, 0x3B, 0x30], [0x75, 0x23, 0x20]],
    [[0xEB, 0xBE, 0x4C], [0xCF, 0x97, 0x2D], [0x8C, 0x60, 0x1A]],
    [[0xDB, 0x74, 0x33], [0xB5, 0x51, 0x22], [0x78, 0x31, 0x16]],
    [[0xB0, 0x7D, 0x50], [0x87, 0x5A, 0x37], [0x56, 0x37, 0x22]],
];

/// The lights on the string, one after another.
const LIGHT_COLORS: [[u8; 3]; 5] = [[0xE8, 0x4B, 0x45], [0xF2, 0xB9, 0x3B], [0x43, 0xB8, 0x6A], [0x4C, 0x8D, 0xF0], [0xD0, 0x6A, 0xD8]];

/// How a picture is held: turned by quarters, mirrored, and seen from its side (`wide` or `high` below its own size).
#[derive(Debug, Clone, Copy)]
struct Turn {
    quarter: u32,
    mirrored: bool,
    wide: usize,
    high: usize,
}

impl Turn {
    /// As it is drawn above.
    fn flat(sprite: Sprite) -> Turn {
        Turn { quarter: 0, mirrored: false, wide: sprite.len(), high: sprite.len() }
    }
}

/// The square of `sprite` that shows at a column and row of it held as `turn` says.
fn shade(sprite: Sprite, turn: Turn, col: usize, row: usize) -> u8 {
    let n = sprite.len();
    // (Seen from the side fewer columns or rows show, picked evenly.)
    let (c, r) = ((2 * col + 1) * n / (2 * turn.wide), (2 * row + 1) * n / (2 * turn.high));
    let c = if turn.mirrored { n - 1 - c } else { c };
    let (r, c) = match turn.quarter % 4 {
        0 => (r, c),
        1 => (n - 1 - c, r),
        2 => (n - 1 - r, n - 1 - c),
        _ => (c, n - 1 - r),
    };
    sprite[r].as_bytes()[c]
}

/// Draws `sprite` with its top left corner at `at`: a rectangle for each run of squares of one color.
fn stamp(mesh: &mut Mesh, sprite: Sprite, turn: Turn, at: Pos2, square: f32, colors: &[Color32; 3]) {
    for row in 0..turn.high {
        let (mut from, mut last) = (0, b'.');
        for col in 0..=turn.wide {
            // (One past the end closes the last run.)
            let here = if col < turn.wide { shade(sprite, turn, col, row) } else { b'.' };
            if here == last {
                continue;
            }
            if last != b'.' {
                let min = at + square * vec2(from as f32, row as f32);
                mesh.add_colored_rect(Rect::from_min_size(min, square * vec2((col - from) as f32, 1.0)), colors[usize::from(last - b'1')]);
            }
            (from, last) = (col, here);
        }
    }
}

/// The side of one square of the pictures: two points, in whole pixels of the screen so it is crisp.
fn square(pixels_per_point: f32) -> f32 {
    (2.0 * pixels_per_point).round().max(1.0) / pixels_per_point
}

/// The nearest edge between two pixels.
fn snap(p: Pos2, pixels_per_point: f32) -> Pos2 {
    (p * pixels_per_point).round() / pixels_per_point
}

/// A color as see-through as `alpha` says. (As the screen mixes colors: made from the see-through color itself, a pale
/// one would come out brighter than it is, and vanish on the light theme.)
fn rgba([r, g, b]: [u8; 3], alpha: f32) -> Color32 {
    Color32::from_rgb(r, g, b).gamma_multiply(alpha.clamp(0.0, 1.0))
}

/// Snow lying on something: lit, a shade darker, and in its own shadow. (On the light theme it is a soft blue-grey:
/// white would not be seen.)
fn snow_colors(alpha: f32) -> [Color32; 3] {
    let colors = if theme::is_light() { [[0xC6, 0xD8, 0xED], [0xAE, 0xC5, 0xE1], [0x8C, 0xA9, 0xCC]] } else { [[0xEC, 0xF3, 0xFC], [0xC6, 0xD6, 0xEA], [0x93, 0xA9, 0xC4]] };
    colors.map(|c| rgba(c, alpha))
}

/// A snowflake in the air: its heart and its arms. (Darker than lying snow on the light theme: it is so small.)
fn flake_colors(alpha: f32) -> [Color32; 3] {
    if theme::is_light() { [[0x8F, 0xAD, 0xD2], [0x9F, 0xB9, 0xDA], [0; 3]].map(|c| rgba(c, alpha)) } else { snow_colors(alpha) }
}

/// A number from 0 to 1 that looks random and is always the same for the same `n` and `salt`.
fn random(n: u32, salt: u32) -> f32 {
    let mut h = n.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B).rotate_left(13);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) >> 8) as f32 / 16_777_216.0
}

/// A line that wanders between 0 and 1, about one hill or hollow for each 1 of `x`.
fn wander(x: f32, salt: u32) -> f32 {
    let (at, t) = (x.floor(), x - x.floor());
    let end = |n: f32| random(n as i32 as u32, salt);
    egui::lerp(end(at)..=end(at + 1.0), t * t * (3.0 - 2.0 * t))
}

// ---- What falls ----

/// How far outside the window a piece begins and ends its fall, so none appears or goes in sight.
const MARGIN: f32 = 24.0;
/// The most pieces falling at a time, however big the window is.
const MOST: u32 = 60;

/// How many pieces fall in a window, by its size. (Leaves are bigger than flakes, so there are fewer of them.)
fn pieces(season: Season, window: Rect) -> u32 {
    let room = if season == Season::Fall { 20_000.0 } else { 17_000.0 };
    if window.is_positive() { ((window.area() / room) as u32).min(MOST) } else { 0 }
}

/// A piece in the air.
#[derive(Debug, Clone, Copy)]
struct Piece {
    /// Its middle.
    at: Pos2,
    sprite: Sprite,
    turn: Turn,
    /// How near it is, 0 to 2: the nearer, the bigger, the faster and the clearer.
    near: usize,
    /// Which of the leaves' colors it has.
    color: usize,
}

/// Where the piece numbered `i` is now, and how it is held.
fn piece(i: u32, window: Rect, air: &Air) -> Piece {
    use std::f64::consts::TAU;
    let leaf = air.season == Season::Fall;
    // (Nine to a round: with the numbers the places are made from below, the big ones then come spread over the window.
    // With seven they would all fall side by side.)
    let (sprite, near) = if leaf {
        [(MAPLE, 2), (LEAFLET, 0), (LAUREL, 1), (BIRCH, 1), (LEAFLET, 0), (MAPLE, 2), (LAUREL, 2), (BIRCH, 0), (LAUREL, 1)][i as usize % 9]
    } else {
        [(FLAKE, 2), (SPECK, 0), (STAR, 1), (CROSS, 0), (SPECK, 0), (CROSS, 1), (STAR, 1), (SPECK, 1), (CROSS, 0)][i as usize % 9]
    };
    // Points a second, no two alike.
    let speed = (if leaf { [21.0, 29.0, 38.0] } else { [14.0, 22.0, 32.0] })[near] * (0.84 + 0.32 * random(i, 1));
    // How many times it has fallen, and how far it is on its way down now. (The pieces start spread evenly over the
    // window, by a sequence that leaves no gaps or heaps; each fall is in another place than the one before.)
    let way = f64::from(i) * 0.569_840_291 + air.fallen * f64::from(speed);
    let (fall, down) = (way.floor() as u32, way.fract() as f32);
    let lane = (f64::from(i) * 0.754_877_666 + f64::from(fall) * 0.618_033_989).fract() as f32;

    // It sways from side to side. A leaf turns over at each end of a swing, hangs there a moment and slips down faster
    // through the middle of it.
    let (wide, seconds) = if leaf { (15.0 + 15.0 * random(i, 2), 4.2 + 2.6 * random(i, 3)) } else { (4.0 + 7.0 * random(i, 2), 5.0 + 4.0 * random(i, 3)) };
    let swing = air.clock / f64::from(seconds) + f64::from(random(i, 4));
    let angle = (swing.fract() * TAU) as f32;
    let mut at = window.min + vec2(lane * window.width() + wide * angle.sin(), down * (window.height() + 2.0 * MARGIN) - MARGIN);
    // (And all of it drifts a little with the air, what is near more than what is far.)
    at.x += (3.0 + 3.0 * near as f32) * ((air.clock * 0.23) as f32 + at.y * 0.006).sin();
    let mut turn = Turn::flat(sprite);
    if leaf {
        at.y += 5.0 * (2.0 * angle).sin();
        let n = sprite.len();
        // Twelve steps to a swing: seen whole for half of them, from its edge only at the two ends (so small, a leaf on
        // its edge looks like a beetle), and its other side on the way back.
        let step = (swing.fract() * 12.0 + 0.5) as usize % 12;
        turn.wide = [n, n, n - 2, 3, n - 2, n][step % 6];
        turn.mirrored = (4..10).contains(&step);
        // (At every other end, on its edge, it also comes round by a quarter.)
        turn.quarter = (random(i.wrapping_add(fall.wrapping_mul(977)), 5) * 4.0) as u32 + (swing + 0.75).floor() as u32;
    }
    Piece { at, sprite, turn, near, color: (random(i, 6) * LEAF_COLORS.len() as f32) as usize }
}

/// How clearly a piece is seen, by how near it is: soft enough to read a text over it.
fn clearness(season: Season, near: usize) -> f32 {
    match (season, theme::is_light()) {
        (Season::Fall, false) => [0.46, 0.66, 0.86][near],
        (Season::Fall, true) => [0.62, 0.80, 0.94][near],
        (_, false) => [0.38, 0.54, 0.74][near],
        (_, true) => [0.62, 0.80, 0.95][near],
    }
}

/// How far `x` is from the texts lying in `texts`: 0 at them, 1 from some way beside them on.
fn beside(texts: Rangef, x: f32) -> f32 {
    ((texts.min - x).max(x - texts.max) / 50.0).clamp(0.0, 1.0)
}

/// What of the season lies behind `part` of the window: the pieces falling through it and what has come down at the
/// window's foot. To be called before the part's own content is drawn, after its background. `texts` is where in its
/// width texts lie right on it, not on cards: there the pieces are much fainter and nothing has come down, so each word
/// stays easy to read. `strength` is 1, or less where all of it should be quieter.
pub fn behind(painter: &Painter, part: Rect, texts: Rangef, strength: f32) {
    let ctx = painter.ctx();
    let air = air(ctx);
    if air.season == Season::None {
        return;
    }
    let (window, ppp) = (ctx.screen_rect(), ctx.pixels_per_point());
    let side = square(ppp);
    let mut mesh = Mesh::default();
    if air.falls {
        for i in 0..pieces(air.season, window) {
            let p = piece(i, window, &air);
            let size = side * vec2(p.turn.wide as f32, p.turn.high as f32);
            let r = Rect::from_min_size(snap(p.at - size / 2.0, ppp), size);
            if !r.intersects(part) {
                continue;
            }
            let alpha = strength * clearness(air.season, p.near) * egui::lerp(0.4..=1.0, beside(texts, p.at.x));
            let colors = if air.season == Season::Fall { LEAF_COLORS[p.color].map(|c| rgba(c, alpha)) } else { flake_colors(alpha) };
            stamp(&mut mesh, p.sprite, p.turn, r.min, side, &colors);
        }
    }
    if part.bottom() > window.bottom() - 1.0 {
        // (The squares of the window's lower edge that are in this part.)
        let ground = snap(window.left_bottom(), ppp);
        let along = |x: f32| ((x - ground.x) / side).max(0.0);
        foot(&mut mesh, air.season, ground, along(part.left()).floor() as u32..along(part.right()).ceil() as u32, texts, side, strength);
    }
    if !mesh.is_empty() {
        painter.with_clip_rect(part).add(Shape::mesh(mesh));
    }
}

/// What has come down and lies along the window's lower edge, whose left end is `ground`: a low drift of snow, or heaps
/// of leaves with bare ground between them. `squares` are the ones of the edge to draw it on.
fn foot(mesh: &mut Mesh, season: Season, ground: Pos2, squares: std::ops::Range<u32>, texts: Rangef, side: f32, strength: f32) {
    let light = theme::is_light();
    if season == Season::Fall {
        /// Every so many squares a leaf may lie.
        const PLACE: u32 = 6;
        // (Not see-through but nearer the background's color: they lie on each other.)
        let clear = if light { 0.88 } else { 0.7 };
        let paint = |c: [u8; 3]| theme::bg().lerp_to_gamma(rgba(c, 1.0), clear).gamma_multiply(strength);
        // The ones on top of a heap first: they lie behind.
        for row in [1, 0] {
            for place in (squares.start / PLACE).saturating_sub(1)..=squares.end / PLACE {
                let n = 2 * place + row;
                let at = ground + side * vec2((place * PLACE) as f32 + (random(n, 13) * 4.0).floor(), -2.0 * row as f32);
                let heap = wander(place as f32 / 7.0, 11);
                if heap > [0.5, 0.68][row as usize] && random(n, 12) > 0.2 && beside(texts, at.x) >= 1.0 {
                    lie(mesh, at, 1000 + n, side, paint);
                }
            }
        }
        return;
    }
    let colors = snow_colors(strength * if light { 0.8 } else { 0.42 });
    let high = |col: u32| {
        let drift = 0.7 + 2.5 * wander(col as f32 / 26.0, 21) + 1.2 * wander(col as f32 / 7.0, 22);
        (drift * beside(texts, ground.x + side * col as f32)).round()
    };
    runs(squares.start, squares.end, high, |a, b, high| {
        let top = ground.y - side * high;
        let (left, right) = (ground.x + side * a as f32, ground.x + side * b as f32);
        if high > 0.0 {
            mesh.add_colored_rect(Rect::from_min_max(pos2(left, top), pos2(right, top + side)), colors[0]);
        }
        if high > 1.0 {
            mesh.add_colored_rect(Rect::from_min_max(pos2(left, top + side), pos2(right, ground.y)), colors[1]);
        }
    });
}

/// A leaf that has come down: which one, its color and the way it lies are for `n` to say. `at` is the lower left
/// corner of where it lies, and `paint` makes the color to draw out of a leaf's own.
fn lie(mesh: &mut Mesh, at: Pos2, n: u32, side: f32, paint: impl Fn([u8; 3]) -> Color32) {
    let sprite = LYING[(random(n, 14) * LYING.len() as f32) as usize];
    let turn = Turn { mirrored: random(n, 15) > 0.5, ..Turn::flat(sprite) };
    let colors = LEAF_COLORS[(random(n, 16) * LEAF_COLORS.len() as f32) as usize];
    stamp(mesh, sprite, turn, at - vec2(0.0, side * sprite.len() as f32), side, &colors.map(paint));
}

/// Calls `draw` for each run of columns from `from` to `to` that `of` gives the same value for.
fn runs<T: PartialEq + Copy>(from: u32, to: u32, of: impl Fn(u32) -> T, mut draw: impl FnMut(u32, u32, T)) {
    let mut start = from;
    while start < to {
        let value = of(start);
        let end = (start + 1..to).find(|&c| of(c) != value).unwrap_or(to);
        draw(start, end, value);
        start = end;
    }
}

// ---- What lies on things and hangs from them ----

/// Snow lying on the upper edge of `on` and hanging over it a little, uneven as on the side of a snowy block.
fn cap(mesh: &mut Mesh, on: Rect, side: f32, ppp: f32, seed: u32) {
    let columns = (on.width() / side) as u32;
    let edge = snap(on.left_top(), ppp);
    let colors = snow_colors(1.0);
    // How many squares it reaches above the edge and below it; it thins out at both ends.
    let reach = |col: u32| {
        let end = col.min(columns - 1 - col);
        let up = (1.0 + 1.7 * wander(col as f32 / 11.0, seed)).round().min(end as f32);
        let down = (0.6 + 3.0 * wander(col as f32 / 3.3, seed + 1)).round().min(end as f32);
        (up, down)
    };
    runs(0, columns, reach, |a, b, (up, down)| {
        let across = Rangef::new(edge.x + side * a as f32, edge.x + side * b as f32);
        let mut row = |from: f32, to: f32, color: Color32| {
            if to > from {
                mesh.add_colored_rect(Rect::from_x_y_ranges(across, edge.y + side * from..=edge.y + side * to), color);
            }
        };
        // Lit on top, and the last square of what hangs down in its own shadow.
        let lit = (1.0 - up).min(down);
        let shadow = if down > 1.0 { down - 1.0 } else { down };
        row(-up, lit, colors[0]);
        row(lit, shadow, colors[1]);
        row(shadow.max(lit), down, colors[2]);
    });
}

/// The season on a card of a plain page, numbered `n` so that no two are alike: snow on its upper edge, or a few
/// leaves that have come down on it. To be called after the card is drawn.
pub fn on_card(painter: &Painter, card: Rect, n: u32) {
    let ctx = painter.ctx();
    let season = air(ctx).season;
    let ppp = ctx.pixels_per_point();
    let side = square(ppp);
    let mut mesh = Mesh::default();
    match season {
        Season::None => return,
        Season::Winter | Season::Festive => cap(&mut mesh, card.shrink2(vec2(4.0, 0.0)), side, ppp, 31 + 7 * n),
        Season::Fall => {
            for i in 0..3 {
                let seed = 100 * (n + 1) + i;
                // (One in each third of the edge, so they do not lie on each other.)
                let third = card.width() / 3.0;
                let at = pos2(card.left() + 8.0 + third * i as f32 + (third - 30.0) * random(seed, 41), card.top() + 1.0);
                lie(&mut mesh, snap(at, ppp), seed, side, |c| rgba(c, 1.0));
            }
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// What the logo in the title bar wears: a hat in December, snow in the winter, a leaf in the fall.
pub fn on_logo(painter: &Painter, logo: Rect) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point();
    let side = square(ppp);
    let mut mesh = Mesh::default();
    match air(ctx).season {
        Season::None => return,
        Season::Winter => cap(&mut mesh, logo, side, ppp, 5),
        Season::Festive => {
            let at = pos2(logo.left() - side, logo.top() + 2.0 * side - 9.0 * side);
            let colors = [rgba([0xE0, 0x46, 0x40], 1.0), rgba([0xAE, 0x2C, 0x2E], 1.0), if theme::is_light() { rgba([0xD6, 0xE2, 0xF0], 1.0) } else { Color32::WHITE }];
            stamp(&mut mesh, HAT, Turn::flat(HAT), snap(at, ppp), side, &colors);
        }
        Season::Fall => {
            let at = logo.right_top() - side * vec2(3.0, 2.0);
            stamp(&mut mesh, LEAFLET, Turn::flat(LEAFLET), snap(at, ppp), side, &LEAF_COLORS[0].map(|c| rgba(c, 1.0)));
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// December's string of lights, hung from the window's upper edge in the free part of the title bar.
pub fn lights(painter: &Painter, across: Rangef, top: f32) {
    /// The length of one bow of the string, about.
    const BOW: f32 = 96.0;
    /// How many lights hang on a bow, and how deep it hangs.
    const EACH: u32 = 3;
    const DEEP: f32 = 7.0;
    let ctx = painter.ctx();
    let air = air(ctx);
    if air.season != Season::Festive || across.span() < BOW {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let side = square(ppp);
    let bows = (across.span() / BOW).round().max(1.0);
    let bow = across.span() / bows;
    // How low the string is at a place along it.
    let hangs = |x: f32| {
        let t = (x / bow).fract();
        4.0 * DEEP * t * (1.0 - t)
    };
    let mut mesh = Mesh::default();
    let wire = if theme::is_light() { rgba([0x5E, 0x82, 0x6C], 1.0) } else { rgba([0x3E, 0x62, 0x50], 1.0) };
    let start = snap(pos2(across.min, top), ppp);
    let low = |col: u32| (hangs(side * (col as f32 + 0.5)) / side).round();
    runs(0, (across.span() / side) as u32, low, |a, b, low| {
        // (A square wider at each end, so the steps of the string touch.)
        let min = start + side * vec2(a as f32, low);
        mesh.add_colored_rect(Rect::from_min_size(min, vec2(side * (b - a) as f32, side)), wire);
    });
    for i in 0..bows as u32 * EACH {
        let x = bow * (i as f32 + 0.5) / EACH as f32;
        // Each brightens and dims slowly in its own time (all lit when nothing moves).
        let lit = if air.moves {
            let turns = air.clock / f64::from(3.4 + 2.4 * random(i, 51)) + f64::from(random(i, 52));
            0.5 + 0.5 * (turns.fract() * std::f64::consts::TAU).sin() as f32
        } else {
            0.8
        };
        let color = LIGHT_COLORS[i as usize % LIGHT_COLORS.len()];
        let middle = snap(start + vec2(x, hangs(x) + side), ppp);
        // Its glow, softer towards the edge.
        for (wide, high) in [(11.0, 5.0), (9.0, 9.0), (5.0, 11.0), (7.0, 7.0)] {
            let size = side * vec2(wide, high);
            mesh.add_colored_rect(Rect::from_min_size(middle + side * vec2(-wide / 2.0, 2.5 - high / 2.0), size), rgba(color, 0.055 * lit));
        }
        let least = if theme::is_light() { 0.78 } else { 0.58 };
        let body = color.map(|v| (f32::from(v) * egui::lerp(least..=1.0, lit)) as u8);
        let glint = body.map(|v| (f32::from(v) + (255.0 - f32::from(v)) * (0.25 + 0.45 * lit)) as u8);
        stamp(&mut mesh, BULB, Turn::flat(BULB), middle - side * vec2(2.5, 0.0), side, &[rgba(body, 1.0), rgba(glint, 1.0), wire]);
    }
    painter.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1250.0, 686.0) };

    /// A moment `seconds` into the season, in a window as high as [`WINDOW`].
    fn moment(season: Season, seconds: f64) -> Air {
        Air { season, falls: true, moves: true, clock: seconds, fallen: seconds / f64::from(WINDOW.height() + 2.0 * MARGIN), seen: seconds }
    }

    #[test]
    fn every_month_has_its_season() {
        let year: Vec<Season> = (1..=12).map(Season::of_month).collect();
        use Season::*;
        assert_eq!(year, [Winter, Winter, None, None, None, None, None, None, Fall, Fall, Fall, Festive]);
        assert_eq!((Season::of_month(0), Season::of_month(13)), (None, None));
        // (And the clock it is read from gives a month there is.)
        assert!((1..=12).contains(&mctk_console::local_now()[1]));
    }

    #[test]
    fn pictures_are_square_and_have_their_colors() {
        for sprite in [MAPLE, BIRCH, LAUREL, LEAFLET, LYING[0], LYING[1], FLAKE, STAR, CROSS, SPECK, HAT, BULB] {
            assert!(sprite.iter().all(|row| row.len() == sprite.len() && row.bytes().all(|b| b".123".contains(&b))), "{sprite:?}");
            // However it is held, every place shows a square of it, and turned about it shows as many.
            let count = |turn: Turn| (0..turn.high).flat_map(|row| (0..turn.wide).map(move |col| (col, row))).filter(|&(col, row)| shade(sprite, turn, col, row) != b'.').count();
            let flat = count(Turn::flat(sprite));
            for quarter in 0..4 {
                for mirrored in [false, true] {
                    assert_eq!(count(Turn { quarter, mirrored, ..Turn::flat(sprite) }), flat);
                    assert!(count(Turn { quarter, mirrored, wide: 1, ..Turn::flat(sprite) }) > 0);
                }
            }
        }
    }

    #[test]
    fn a_big_window_has_no_more_pieces_than_the_most() {
        for season in [Season::Fall, Season::Winter, Season::Festive] {
            assert_eq!(pieces(season, Rect::NOTHING), 0);
            assert_eq!(pieces(season, Rect::from_min_size(Pos2::ZERO, vec2(0.0, 500.0))), 0);
            let small = pieces(season, Rect::from_min_size(Pos2::ZERO, vec2(800.0, 490.0)));
            let usual = pieces(season, WINDOW);
            assert!((15..usual).contains(&small) && (40..=MOST).contains(&usual), "{season:?}: {small} {usual}");
            assert_eq!(pieces(season, Rect::from_min_size(Pos2::ZERO, vec2(3840.0, 2160.0))), MOST);
        }
    }

    #[test]
    fn the_big_pieces_are_spread_over_the_window() {
        for season in [Season::Fall, Season::Winter] {
            for seconds in [0.0, 45.0, 600.0] {
                let air = moment(season, seconds);
                let big: Vec<Pos2> = (0..pieces(season, WINDOW)).map(|i| piece(i, WINDOW, &air)).filter(|p| p.near == 2).map(|p| p.at).collect();
                let share = |inside: &dyn Fn(&&Pos2) -> bool| big.iter().filter(inside).count() as f32 / big.len() as f32;
                let (upper, left) = (share(&|p| p.y < WINDOW.center().y), share(&|p| p.x < WINDOW.center().x));
                assert!(big.len() >= 5 && (0.15..=0.85).contains(&upper) && (0.15..=0.85).contains(&left), "{season:?} {seconds}: {} big, {upper} above, {left} left", big.len());
            }
        }
    }

    #[test]
    fn pieces_stay_about_the_window_and_what_is_drawn_in_its_part() {
        // From just above the window to just below it, and not beyond its sides by more than they sway.
        let room = WINDOW.expand2(vec2(45.0, MARGIN + 6.0));
        for season in [Season::Fall, Season::Winter] {
            for seconds in [0.0, 0.7, 31.0, 977.3, 86_400.0] {
                let air = moment(season, seconds);
                for i in 0..MOST {
                    let p = piece(i, WINDOW, &air);
                    assert!(room.contains(p.at), "{season:?} {seconds} {i}: {:?}", p.at);
                    assert!(p.near < 3 && p.color < LEAF_COLORS.len() && p.turn.wide >= 1 && p.turn.wide <= p.sprite.len());
                }
            }
        }
        // A part of the window is drawn with nothing over its edges.
        let (clip, drawn) = drawn(moment(Season::Winter, 12.0), Rangef::NOTHING);
        assert_eq!(clip, PART);
        assert!(drawn.iter().any(|v| PART.contains(v.pos)));
    }

    /// The lower part of a page, as [`drawn`] draws it.
    const PART: Rect = Rect { min: pos2(300.0, 200.0), max: pos2(700.0, 686.0) };

    /// What `behind` draws in [`PART`] with texts lying in `texts`: what it is clipped to, and the corners of it all.
    fn drawn(air: Air, texts: Rangef) -> (Rect, Vec<egui::epaint::Vertex>) {
        let ctx = egui::Context::default();
        let out = ctx.run(egui::RawInput { screen_rect: Some(WINDOW), ..Default::default() }, |ctx| {
            ctx.data_mut(|d| d.insert_temp(air_id(), air));
            behind(&ctx.layer_painter(egui::LayerId::background()), PART, texts, 1.0);
        });
        assert!(out.shapes.len() <= 1, "one mesh for all of it");
        out.shapes.first().map_or((PART, Vec::new()), |s| match &s.shape {
            Shape::Mesh(mesh) => (s.clip_rect, mesh.vertices.clone()),
            other => panic!("a mesh, not {other:?}"),
        })
    }

    #[test]
    fn texts_stay_easy_to_read() {
        for season in [Season::Fall, Season::Winter, Season::Festive] {
            // With nothing falling only what has come down is left: none of it where texts lie.
            let still = Air { falls: false, ..moment(season, 12.0) };
            assert!(!drawn(still, Rangef::NOTHING).1.is_empty(), "{season:?}");
            assert!(drawn(still, PART.x_range()).1.is_empty(), "{season:?}");
            let beside_them = drawn(still, Rangef::new(300.0, 450.0)).1;
            assert!(!beside_them.is_empty() && beside_them.iter().all(|v| v.pos.x > 450.0), "{season:?}");
            // And what falls behind them is faint.
            let boldest = |texts: Rangef| drawn(moment(season, 12.0), texts).1.iter().map(|v| v.color.a()).max().unwrap_or(0);
            assert!((1..=120).contains(&boldest(PART.x_range())), "{season:?}: {}", boldest(PART.x_range()));
            assert!(boldest(Rangef::NOTHING) > 130, "{season:?}: {}", boldest(Rangef::NOTHING));
        }
    }

    #[test]
    fn pieces_fall_and_never_in_step() {
        for season in [Season::Fall, Season::Winter] {
            let (then, now) = (moment(season, 20.0), moment(season, 21.0));
            let mut moves: Vec<i32> = Vec::new();
            for i in 0..MOST {
                let (a, b) = (piece(i, WINDOW, &then), piece(i, WINDOW, &now));
                // (One that has just come round to the top again is left out.)
                if b.at.y > a.at.y - 20.0 {
                    let by = b.at - a.at;
                    assert!(by.y > 0.0 && by.y < 70.0 && by.x.abs() < 60.0, "{season:?} {i}: {by:?}");
                    moves.push((by.y * 10.0) as i32);
                }
            }
            moves.sort_unstable();
            moves.dedup();
            assert!(moves.len() > MOST as usize / 2, "{season:?}: {} ways to fall", moves.len());
        }
    }

    /// When the next frame is asked for, after a few at rest with these settings.
    fn next_frame(season: Season, used: bool, plain: bool, reduced: bool) -> (Duration, Air) {
        let ctx = egui::Context::default();
        let mut delay = Duration::ZERO;
        for i in 0..5 {
            let input = egui::RawInput { time: Some(f64::from(i) / 30.0), focused: used, screen_rect: Some(WINDOW), ..Default::default() };
            let out = ctx.run(input, |ctx| advance(ctx, season, plain, reduced));
            delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        (delay, air(&ctx))
    }

    #[test]
    fn frames_are_asked_for_only_while_something_falls() {
        let (delay, seen) = next_frame(Season::Winter, true, true, false);
        assert!(delay >= Duration::from_millis(33) && delay < Duration::from_millis(40), "30 a second: {delay:?}");
        assert!(seen.falls && seen.clock > 0.1);
        // Another window is used, the page is not a plain one, Reduce Motion is on, or there is no season: at rest.
        for (season, used, plain, reduced) in [(Season::Winter, false, true, false), (Season::Festive, true, false, false), (Season::Fall, true, true, true), (Season::None, true, true, false)] {
            let (delay, seen) = next_frame(season, used, plain, reduced);
            assert_eq!(delay, Duration::MAX, "{season:?} {used} {plain} {reduced}");
            assert_eq!(seen.season, season);
            assert_eq!(seen.falls, plain && !reduced && season != Season::None);
            assert_eq!(seen.clock > 0.0, used && !reduced && season != Season::None);
        }
    }

    #[test]
    fn time_away_is_not_made_up_for() {
        let ctx = egui::Context::default();
        let frame = |time: f64| {
            let _ = ctx.run(egui::RawInput { time: Some(time), screen_rect: Some(WINDOW), ..Default::default() }, |ctx| advance(ctx, Season::Fall, true, false));
            air(&ctx).clock
        };
        let before = frame(1.0);
        assert!(frame(4000.0) - before <= 0.1, "the picture goes on from where it stood");
    }
}
