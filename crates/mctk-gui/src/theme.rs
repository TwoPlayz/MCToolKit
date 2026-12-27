//! Colors, fonts and base style: the dark theme, and a light one (see [`set_light`]).

use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};

/// The colors that change with the theme: the page, cards, borders, fields, buttons and text.
struct Palette {
    bg: Color32,
    card: Color32,
    border: Color32,
    separator: Color32,
    deep: Color32,
    field: Color32,
    button: Color32,
    button_hover: Color32,
    tile: Color32,
    chip: Color32,
    text: Color32,
    text_muted: Color32,
    text_dim: Color32,
}

const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x1D, 0x21, 0x28),
    card: Color32::from_rgb(0x23, 0x28, 0x30),
    border: Color32::from_rgb(0x2C, 0x32, 0x3A),
    separator: Color32::from_rgb(0x3A, 0x41, 0x4C),
    deep: Color32::from_rgb(0x16, 0x18, 0x1E),
    field: Color32::from_rgb(0x18, 0x1C, 0x22),
    button: Color32::from_rgb(0x2D, 0x33, 0x3E),
    button_hover: Color32::from_rgb(0x36, 0x3C, 0x47),
    tile: Color32::from_rgb(0x2A, 0x2F, 0x38),
    chip: Color32::from_rgb(0x37, 0x3F, 0x49),
    text: Color32::from_rgb(0xD7, 0xDC, 0xE2),
    text_muted: Color32::from_rgb(0x8A, 0x93, 0x9E),
    text_dim: Color32::from_rgb(0x58, 0x60, 0x6B),
};

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF2, 0xF3, 0xF5),
    card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    border: Color32::from_rgb(0xD3, 0xD7, 0xDD),
    separator: Color32::from_rgb(0xC4, 0xC9, 0xD1),
    deep: Color32::from_rgb(0xE4, 0xE7, 0xEB),
    field: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    button: Color32::from_rgb(0xE1, 0xE4, 0xE9),
    button_hover: Color32::from_rgb(0xD2, 0xD6, 0xDD),
    tile: Color32::from_rgb(0xE8, 0xEB, 0xEF),
    chip: Color32::from_rgb(0xC9, 0xCE, 0xD6),
    text: Color32::from_rgb(0x1E, 0x22, 0x28),
    text_muted: Color32::from_rgb(0x55, 0x5D, 0x68),
    text_dim: Color32::from_rgb(0x98, 0x9F, 0xA9),
};

static LIGHT_ON: AtomicBool = AtomicBool::new(false);

fn pal() -> &'static Palette {
    if LIGHT_ON.load(Ordering::Relaxed) { &LIGHT } else { &DARK }
}

/// Whether the light theme is in use.
pub fn is_light() -> bool {
    LIGHT_ON.load(Ordering::Relaxed)
}

/// Whether the system is set to light, for the System theme.
///
/// On Windows its own setting is read. The window library's answer is no good there: it first asks which Windows
/// this is, and Windows tells a program it runs in a compatibility mode that it is an old one, for which the
/// answer is always light. (Windows remembers those modes by the program's file, so the app came up white under
/// one name and not under another.)
pub fn system_is_light(ctx: &egui::Context) -> bool {
    #[cfg(windows)]
    if let Some(light) = windows_is_light() {
        return light;
    }
    ctx.system_theme() == Some(egui::Theme::Light)
}

/// "Choose your mode" for apps in Windows' settings (asked for at each frame, so it is followed while the app runs: some
/// microseconds); `None` on a Windows from before there was one.
#[cfg(windows)]
fn windows_is_light() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: the names are constant and end in a zero, and `size` is the size of `value`, which takes the number.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            windows_sys::w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (result == 0).then_some(value != 0)
}

/// The page's background.
pub fn bg() -> Color32 {
    pal().bg
}
pub fn card() -> Color32 {
    pal().card
}
pub fn border() -> Color32 {
    pal().border
}
/// The lines that divide the window into parts (under the title bar, beside the left panels).
pub fn separator() -> Color32 {
    pal().separator
}
pub fn deep() -> Color32 {
    pal().deep
}
pub fn field() -> Color32 {
    pal().field
}
pub fn button() -> Color32 {
    pal().button
}
pub fn button_hover() -> Color32 {
    pal().button_hover
}
pub fn tile() -> Color32 {
    pal().tile
}
pub fn chip() -> Color32 {
    pal().chip
}
pub fn text() -> Color32 {
    pal().text
}
pub fn text_muted() -> Color32 {
    pal().text_muted
}
pub fn text_dim() -> Color32 {
    pal().text_dim
}

/// Text or an icon picked out from the rest (selected, hovered): white on dark, near black on
/// light.
pub fn strong() -> Color32 {
    if is_light() { Color32::from_rgb(0x10, 0x12, 0x16) } else { Color32::WHITE }
}

/// A see-through wash over something hovered: white over dark, black over light.
pub fn wash(alpha: u8) -> Color32 {
    if is_light() { Color32::from_black_alpha(alpha / 2 + alpha / 4) } else { Color32::from_white_alpha(alpha) }
}

/// The lighter cell a labeled field's label sits in, and the well its value is in (the Locate
/// bar, number fields).
pub fn cell() -> Color32 {
    if is_light() { Color32::from_rgb(0xDC, 0xE0, 0xE6) } else { Color32::from_rgb(43, 48, 59) }
}
pub fn well() -> Color32 {
    if is_light() { Color32::from_rgb(0xFB, 0xFB, 0xFC) } else { Color32::from_rgb(12, 14, 18) }
}

/// [`deep`] a little see-through, for cards and panels over the map.
pub fn deep_alpha(alpha: u8) -> Color32 {
    let d = deep();
    Color32::from_rgba_unmultiplied(d.r(), d.g(), d.b(), alpha)
}
pub const GREEN: Color32 = Color32::from_rgb(0x43, 0xA9, 0x75);
pub const GREEN_HOVER: Color32 = Color32::from_rgb(0x52, 0xBF, 0x88);
pub const BLUE: Color32 = Color32::from_rgb(0x3D, 0x7F, 0xE0);
pub const BLUE_HOVER: Color32 = Color32::from_rgb(0x55, 0x92, 0xEA);
pub const RED: Color32 = Color32::from_rgb(0xE0, 0x52, 0x52);
pub const YELLOW: Color32 = Color32::from_rgb(0xD9, 0xB4, 0x3C);

pub const EDITOR_ACCENT: Color32 = Color32::from_rgb(0x2D, 0xC2, 0x73);
pub const CONVERTER_ACCENT: Color32 = Color32::from_rgb(0x4A, 0x7D, 0xF0);
pub const PRUNER_ACCENT: Color32 = Color32::from_rgb(0xD9, 0x4A, 0x4A);

pub const BADGE_BYTE: Color32 = Color32::from_rgb(0xD8, 0x71, 0x7C);
pub const BADGE_SHORT: Color32 = Color32::from_rgb(0xD8, 0x9A, 0x5A);
pub const BADGE_INT: Color32 = Color32::from_rgb(0x59, 0x5F, 0xDA);
pub const BADGE_LONG: Color32 = Color32::from_rgb(0x6B, 0x77, 0x86);
pub const BADGE_FLOAT: Color32 = Color32::from_rgb(0x4F, 0xB0, 0x9E);
pub const BADGE_DOUBLE: Color32 = Color32::from_rgb(0x9B, 0x6A, 0xD8);
pub const FOLDER: Color32 = Color32::from_rgb(0xB2, 0x90, 0x5E);

/// The color of the letter on a number tag's badge (`B`, `S`, `I`, `L`, `F`, `D`): the bright
/// colors on the dark theme's tile, deeper ones that stay readable on the light theme's.
pub fn tag_letter(letter: char) -> Color32 {
    let (dark, light) = match letter {
        'B' => ((0xF5, 0x7C, 0x87), (0xD0, 0x40, 0x58)),
        'S' => ((0xA3, 0xBB, 0x82), (0x4F, 0x82, 0x2E)),
        'I' => ((0x60, 0x66, 0xF5), (0x3A, 0x41, 0xD6)),
        'L' => ((0x6D, 0x9E, 0xCF), (0x2A, 0x6C, 0xB4)),
        'F' => ((0xB6, 0xA6, 0x65), (0x86, 0x6F, 0x14)),
        _ => ((0xA8, 0x68, 0xE3), (0x86, 0x42, 0xCC)),
    };
    let (r, g, b) = if is_light() { light } else { dark };
    Color32::from_rgb(r, g, b)
}

/// The color a page uses for what is active or primary in it: green in the NBT editor, blue in
/// the converter, red in the pruner and blue on the other pages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    Green,
    Blue,
    Red,
}

static ACCENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// Sets the accent for everything drawn from now on (the app does this once per frame).
pub fn set_accent(a: Accent) {
    ACCENT.store(a as u8, std::sync::atomic::Ordering::Relaxed);
}

pub fn current_accent() -> Accent {
    match ACCENT.load(std::sync::atomic::Ordering::Relaxed) {
        0 => Accent::Green,
        2 => Accent::Red,
        _ => Accent::Blue,
    }
}

pub fn accent() -> Color32 {
    match current_accent() {
        Accent::Green => GREEN,
        Accent::Blue => BLUE,
        Accent::Red => PRUNER_ACCENT,
    }
}

pub fn accent_hover() -> Color32 {
    match current_accent() {
        Accent::Green => GREEN_HOVER,
        Accent::Blue => BLUE_HOVER,
        Accent::Red => Color32::from_rgb(0xE2, 0x60, 0x60),
    }
}

/// The accent at partial strength over the page background: a quiet selection fill.
pub fn accent_wash(t: f32) -> Color32 {
    let (a, b) = (accent(), bg());
    let mix = |x: u8, y: u8| (y as f32 + (x as f32 - y as f32) * t) as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// The accent with the given opacity, for a translucent fill over something.
pub fn accent_alpha(alpha: u8) -> Color32 {
    let a = accent();
    Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), alpha)
}

/// A shade darker than [`accent`], for a part that sits against something of the accent color.
pub fn accent_dark() -> Color32 {
    match current_accent() {
        Accent::Green => Color32::from_rgb(0x3A, 0x97, 0x68),
        Accent::Blue => Color32::from_rgb(0x33, 0x69, 0xBD),
        Accent::Red => Color32::from_rgb(0xB9, 0x3E, 0x3E),
    }
}

/// How much smaller a toolbar being squeezed into a narrow window is drawn (1 normally); the
/// buttons and segmented choices in it read this.
static UI_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

pub fn ui_scale() -> f32 {
    f32::from_bits(UI_SCALE.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_ui_scale(k: f32) {
    UI_SCALE.store(k.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn italic(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("italic".into()))
}

pub fn radius(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

pub fn install(ctx: &egui::Context) {
    set_fonts(ctx);
    set_light(ctx, false);
}

/// The system's fonts for Japanese, Korean and Chinese, which Lato lacks: the language that
/// reads it, the file, and the face within it.
#[cfg(windows)]
const CJK: [(&str, &str, u32); 4] = [
    ("ja_JP", r"C:\Windows\Fonts\YuGothM.ttc", 0),
    ("ko_KR", r"C:\Windows\Fonts\malgun.ttf", 0),
    ("zh_CN", r"C:\Windows\Fonts\msyh.ttc", 0),
    ("zh_TW", r"C:\Windows\Fonts\msjh.ttc", 0),
];
#[cfg(not(windows))]
const CJK: [(&str, &str, u32); 4] = [
    ("ja_JP", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("ko_KR", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 1),
    ("zh_CN", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
    ("zh_TW", "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 3),
];

/// A font file mapped into memory, so only the parts that get drawn are read; `None` when the
/// system has no such file.
fn system_font(index: usize) -> Option<&'static [u8]> {
    static MAPPED: [OnceLock<Option<memmap2::Mmap>>; CJK.len()] = [const { OnceLock::new() }; CJK.len()];
    MAPPED[index]
        .get_or_init(|| {
            let file = std::fs::File::open(CJK[index].1).ok()?;
            // SAFETY: a system font is not rewritten while programs use it.
            unsafe { memmap2::Mmap::map(&file) }.ok()
        })
        .as_deref()
}

/// Loads the fonts again when the app's language has changed: a character shared by Japanese and
/// Chinese is drawn as the chosen language writes it.
pub fn follow_language(ctx: &egui::Context) {
    let loaded: Option<&'static str> = ctx.data(|d| d.get_temp(egui::Id::new("font-language")));
    if loaded != Some(crate::i18n::code()) {
        set_fonts(ctx);
    }
}

/// Lato (SIL Open Font License, see `assets/fonts/OFL.txt`), with egui's fonts as
/// fallback for symbols and the system's for CJK text.
fn set_fonts(ctx: &egui::Context) {
    let language = crate::i18n::code();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("font-language"), language));
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "lato".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Lato-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "lato-bold".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Lato-Bold.ttf"
        ))),
    );
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts
        .families
        .get_mut(&FontFamily::Proportional)
        .expect("proportional family")
        .insert(0, "lato".into());
    fonts.font_data.insert(
        "lato-italic".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Lato-Italic.ttf"
        ))),
    );
    let mut bold = vec!["lato-bold".to_string()];
    bold.extend(fallback.clone());
    fonts.families.insert(FontFamily::Name("bold".into()), bold);
    let mut italic = vec!["lato-italic".to_string()];
    italic.extend(fallback);
    fonts
        .families
        .insert(FontFamily::Name("italic".into()), italic);
    let mut order: Vec<usize> = (0..CJK.len()).collect();
    order.sort_by_key(|&i| CJK[i].0 != language);
    for i in order {
        let Some(bytes) = system_font(i) else { continue };
        let name = CJK[i].0.to_string();
        let mut data = FontData::from_static(bytes);
        data.index = CJK[i].2;
        // Yu Gothic sits high in its line: down to where Lato's letters stand.
        if cfg!(windows) && CJK[i].0 == "ja_JP" {
            data.tweak.y_offset_factor = 0.3;
        }
        fonts.font_data.insert(name.clone(), Arc::new(data));
        for family in fonts.families.values_mut() {
            family.push(name.clone());
        }
    }
    ctx.set_fonts(fonts);
}

/// Picks the theme: light or dark. The app's own drawing reads the colors above; egui's
/// widgets get a style made from them. (egui keeps a style for each of its themes and follows
/// Windows' light or dark mode: it is told which one is used, so Windows' mode never picks
/// egui's own defaults.)
pub fn set_light(ctx: &egui::Context, light: bool) {
    LIGHT_ON.store(light, Ordering::Relaxed);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        // Labels are not selectable text (no I-beam cursor over them).
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        *v = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = bg();
        v.window_fill = card();
        v.window_stroke = Stroke::new(1.0_f32, border());
        v.extreme_bg_color = field();
        v.faint_bg_color = card();
        v.code_bg_color = field();
        v.override_text_color = Some(text());
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.0_f32, text());
        v.hyperlink_color = BLUE;
        // Anything that can be clicked shows the pointing hand.
        v.interact_cursor = Some(egui::CursorIcon::PointingHand);
        v.window_corner_radius = radius(6);
        v.menu_corner_radius = radius(4);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = radius(4);
        }
        v.widgets.noninteractive.bg_fill = card();
        v.widgets.noninteractive.weak_bg_fill = card();
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border());
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text());
        v.widgets.inactive.bg_fill = button();
        v.widgets.inactive.weak_bg_fill = button();
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text());
        v.widgets.hovered.bg_fill = button_hover();
        v.widgets.hovered.weak_bg_fill = button_hover();
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, text());
        v.widgets.active.bg_fill = chip();
        v.widgets.active.weak_bg_fill = chip();
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, text());
        v.widgets.open.weak_bg_fill = button_hover();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.text_styles = [
            (TextStyle::Small, regular(11.0)),
            (TextStyle::Body, regular(14.0)),
            (TextStyle::Button, regular(14.0)),
            (TextStyle::Heading, regular(22.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
    });
}
