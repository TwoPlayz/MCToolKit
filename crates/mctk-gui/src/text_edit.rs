//! The screens that edit a sign's lines or a book's pages. Text is typed with the game's
//! formatting codes (see [`crate::rich_text`]); the buttons above the fields put a color or a
//! style at the cursor, so nobody has to know that `§c` is red or that `§k` is the text that
//! scrambles in the game. Each line (and page, and title) stops at the longest the game takes.
//!
//! This module only draws and holds the draft; the tree applies it (see `NbtTree::text_screen`).

use eframe::egui::{self, Align2, Color32, FontId, Id, Rect, Sense, Ui, pos2, vec2};
use mctk_nbt::Compound;

use crate::icons::Icon;
use crate::rich_text::{self, Book, Run, Side};

/// The longest a sign's line is (pixels, as the game's font draws it).
const LINE_PX: u32 = 90;
const WIDTH: f32 = 640.0;

/// What is being edited, as a copy until it is applied.
#[derive(Clone)]
pub enum Draft {
    Sign { sides: Vec<Side>, face: usize },
    Book { book: Book, page: usize },
}

pub struct State {
    pub draft: Draft,
    /// The same as the tags have it.
    was: Draft,
    /// The field the cursor was last in (0 to 3 a sign's lines; 10 a page; 11 a title), which
    /// the format buttons write into.
    last: usize,
}

pub enum Done {
    Apply,
    Cancel,
}

impl State {
    pub fn sign(c: &Compound) -> Option<State> {
        let sides = rich_text::sign_sides(c);
        (!sides.is_empty()).then(|| State::new(Draft::Sign { sides, face: 0 }, 0))
    }

    pub fn book(stack: &Compound) -> State {
        State::new(Draft::Book { book: rich_text::read_book(stack), page: 0 }, 10)
    }

    fn new(draft: Draft, last: usize) -> State {
        State { was: draft.clone(), draft, last }
    }

    pub fn title(&self) -> &'static str {
        match self.draft {
            Draft::Sign { .. } => t!("text_edit.sign_title"),
            Draft::Book { .. } => t!("text_edit.book_title"),
        }
    }

    /// Whether anything in it was changed.
    pub fn changed(&self) -> bool {
        match (&self.draft, &self.was) {
            (Draft::Sign { sides, .. }, Draft::Sign { sides: was, .. }) => sides != was,
            (Draft::Book { book, .. }, Draft::Book { book: was, .. }) => book != was,
            _ => true,
        }
    }

    /// The tags have it as it is now.
    pub fn applied(&mut self) {
        self.was = self.draft.clone();
    }

    /// Writes the draft into the sign's block entity or the book's item stack.
    pub fn apply(&self, c: &mut Compound, data_version: Option<i64>) {
        match &self.draft {
            Draft::Sign { sides, .. } => {
                for (i, s) in sides.iter().enumerate() {
                    rich_text::set_sign_side(c, i, s, data_version);
                }
            }
            Draft::Book { book, .. } => rich_text::write_book(c, book, data_version),
        }
    }
}

/// The text cut so it is no wider than the game takes.
fn fit_px(s: &mut String, max: u32) {
    while rich_text::width(s) > max {
        s.pop();
    }
}

fn fit_chars(s: &mut String, max: usize) {
    if s.chars().count() > max {
        *s = s.chars().take(max).collect();
    }
}

/// Puts `ins` at the cursor of the field `id` (where the cursor last was) and leaves the
/// cursor after it.
fn insert_at(ctx: &egui::Context, id: Id, text: &mut String, ins: &str) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let idx = state.cursor.char_range().map_or(text.chars().count(), |r| r.primary.index).min(text.chars().count());
    let byte = text.char_indices().nth(idx).map_or(text.len(), |(b, _)| b);
    text.insert_str(byte, ins);
    let at = idx + ins.chars().count();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
    state.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

fn col32(c: [f32; 3]) -> Color32 {
    Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

/// Stretches as a styled line of text for a preview (scrambled text shows as `#`s).
fn job(runs: &[Run], default: Color32, size: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for r in runs {
        let color = r.rgb.map_or(default, col32);
        let text: String = if r.scrambled { r.text.chars().map(|c| if c == ' ' { ' ' } else { '#' }).collect() } else { r.text.clone() };
        job.append(
            &text,
            0.0,
            egui::TextFormat {
                font_id: if r.bold { crate::theme::bold(size) } else { crate::theme::regular(size) },
                color,
                italics: r.italic,
                underline: if r.underline { egui::Stroke::new(1.0_f32, color) } else { egui::Stroke::NONE },
                strikethrough: if r.strike { egui::Stroke::new(1.0_f32, color) } else { egui::Stroke::NONE },
                ..Default::default()
            },
        );
    }
    job
}

/// The color and style buttons: what to put at the cursor.
fn format_bar(ui: &mut Ui) -> Option<String> {
    let mut out = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for (code, name, c) in rich_text::COLORS {
            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            ui.painter().rect_filled(r, 4.0, col32(rich_text::rgb(c)));
            ui.painter().rect_stroke(r, 4.0, egui::Stroke::new(1.0_f32, crate::theme::border()), egui::StrokeKind::Inside);
            if resp.on_hover_text(name.replace('_', " ")).clicked() {
                out = Some(format!("§{code}"));
            }
        }
        ui.add_space(8.0);
        for (code, label, tip) in [
            ('l', "B", t!("text_edit.bold")),
            ('o', "I", t!("text_edit.italic")),
            ('n', "U", t!("text_edit.underlined")),
            ('m', "S", t!("text_edit.strikethrough")),
            ('k', "?", t!("text_edit.scrambled")),
            ('r', "×", t!("text_edit.reset")),
        ] {
            let b = egui::Button::new(egui::RichText::new(label).strong()).min_size(vec2(26.0, 22.0));
            if ui.add(b).on_hover_text(tip).clicked() {
                out = Some(format!("§{code}"));
            }
        }
    });
    out
}

const DYES: [&str; 16] = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];

/// Draws the screen; says whether the user applied or cancelled.
pub fn show(ui: &mut Ui, st: &mut State, title: &str) -> Option<Done> {
    let mut done = None;
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, vec2(full.width(), 40.0));
    ui.painter().rect_filled(bar, 0.0, crate::theme::bg());
    ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], egui::Stroke::new(1.0_f32, crate::theme::border()));
    ui.painter().text(bar.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, title, crate::theme::bold(15.0), crate::theme::text());
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 5.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if crate::widgets::square_icon_button(&mut right, Icon::Close, t!("common.back_to_the_tags")).clicked() {
        done = Some(Done::Cancel);
    }
    let left = (full.center().x - WIDTH / 2.0).max(full.left() + 8.0);
    let mut inner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(pos2(left, bar.bottom() + 16.0), pos2(left + WIDTH, full.bottom())))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let ui = &mut inner;
    let mut insert: Option<String> = None;
    let mut last = st.last;
    let fields = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        match &mut st.draft {
            Draft::Sign { sides, face } => sign_body(ui, sides, face, &mut last),
            Draft::Book { book, page } => book_body(ui, book, page, &mut last),
        }
        ui.add_space(4.0);
        ui.label(egui::RichText::new(t!("text_edit.format_hint")).color(crate::theme::text_muted()).size(12.0));
        insert = format_bar(ui);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if crate::widgets::button(ui, Some(Icon::Check), t!("text_edit.apply"), 120.0, true).clicked() {
                done = Some(Done::Apply);
            }
            if crate::widgets::button(ui, None, t!("common.cancel"), 100.0, true).clicked() {
                done = Some(Done::Cancel);
            }
        });
        ui.add_space(16.0);
    });
    crate::season::fall_beside(ui.painter(), full.with_min_y(bar.bottom()), vec![crate::season::scrolled(&fields)]);
    st.last = last;
    if let Some(code) = insert {
        match &mut st.draft {
            Draft::Sign { sides, face } => {
                let f = (*face).min(sides.len() - 1);
                let i = st.last.min(3);
                insert_at(ui.ctx(), Id::new(("sign-line", f, i)), &mut sides[f].lines[i], &code);
                fit_px(&mut sides[f].lines[i], LINE_PX);
            }
            Draft::Book { book, page } => {
                if st.last == 11 {
                    insert_at(ui.ctx(), Id::new("book-title"), &mut book.title, &code);
                    fit_chars(&mut book.title, rich_text::TITLE_CHARS);
                } else if let Some(p) = book.pages.get_mut(*page) {
                    insert_at(ui.ctx(), Id::new(("book-page", *page)), p, &code);
                    fit_chars(p, rich_text::PAGE_CHARS);
                }
            }
        }
    }
    done
}

fn sign_body(ui: &mut Ui, sides: &mut [Side], face: &mut usize, last: &mut usize) {
    if sides.len() > 1 {
        ui.horizontal(|ui| {
            for (i, name) in [t!("text_edit.front"), t!("text_edit.back")].into_iter().enumerate().take(sides.len()) {
                if ui.selectable_label(*face == i, name).clicked() {
                    *face = i;
                }
            }
        });
    }
    let f = (*face).min(sides.len() - 1);
    let side = &mut sides[f];
    // The board: the lines as they will look (in the sign's color, and the ones the codes give).
    let (r, _) = ui.allocate_exact_size(vec2(WIDTH, 120.0), Sense::hover());
    let board = Rect::from_center_size(r.center(), vec2(360.0, 110.0));
    ui.painter().rect_filled(board, 4.0, Color32::from_rgb(0xA8, 0x82, 0x4E));
    ui.painter().rect_stroke(board, 4.0, egui::Stroke::new(2.0_f32, Color32::from_rgb(0x6B, 0x4F, 0x2A)), egui::StrokeKind::Inside);
    let dye = if side.color == "black" { Color32::BLACK } else {
        let d = crate::entities::dye(&side.color);
        let k = if side.glow { 1.0 } else { 0.4 };
        col32([d[0] * k, d[1] * k, d[2] * k])
    };
    for (i, line) in side.lines.iter().enumerate() {
        let galley = ui.painter().layout_job(job(&rich_text::runs_coded(line), dye, 15.0));
        let at = pos2(board.center().x - galley.size().x / 2.0, board.top() + 10.0 + i as f32 * 23.0);
        ui.painter().galley(at, galley, dye);
    }
    ui.add_space(4.0);
    for i in 0..4 {
        ui.horizontal(|ui| {
            ui.add_sized([60.0, 22.0], egui::Label::new(egui::RichText::new(t!("text_edit.line", n = i + 1)).color(crate::theme::text_dim())));
            let id = Id::new(("sign-line", f, i));
            let resp = ui.add(egui::TextEdit::singleline(&mut side.lines[i]).id(id).desired_width(380.0).font(FontId::monospace(14.0)));
            if resp.has_focus() || resp.changed() {
                *last = i;
            }
            if resp.changed() {
                fit_px(&mut side.lines[i], LINE_PX);
            }
            let used = rich_text::width(&side.lines[i]);
            let color = if used >= LINE_PX { crate::theme::RED } else { crate::theme::text_muted() };
            ui.label(egui::RichText::new(t!("text_edit.width_px", used = used, max = LINE_PX)).color(color).size(12.0));
        });
    }
    if !side.plain {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t!("text_edit.text_color")).color(crate::theme::text_dim()));
            for name in DYES {
                let (r, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                ui.painter().rect_filled(r, 4.0, col32(crate::entities::dye(name)));
                let on = side.color == name;
                ui.painter().rect_stroke(r, 4.0, egui::Stroke::new(if on { 2.0_f32 } else { 1.0 }, if on { crate::theme::text() } else { crate::theme::border() }), egui::StrokeKind::Inside);
                if resp.on_hover_text(name.replace('_', " ")).clicked() {
                    side.color = name.to_string();
                }
            }
            ui.checkbox(&mut side.glow, t!("text_edit.glowing"));
        });
    }
}

fn book_body(ui: &mut Ui, book: &mut Book, page: &mut usize, last: &mut usize) {
    if book.signed {
        ui.horizontal(|ui| {
            ui.add_sized([60.0, 22.0], egui::Label::new(egui::RichText::new(t!("text_edit.title")).color(crate::theme::text_dim())));
            let resp = ui.add(egui::TextEdit::singleline(&mut book.title).id(Id::new("book-title")).desired_width(300.0));
            if resp.has_focus() || resp.changed() {
                *last = 11;
            }
            if resp.changed() {
                fit_chars(&mut book.title, rich_text::TITLE_CHARS);
            }
            ui.add_sized([60.0, 22.0], egui::Label::new(egui::RichText::new(t!("text_edit.author")).color(crate::theme::text_dim())));
            ui.add(egui::TextEdit::singleline(&mut book.author).desired_width(160.0));
        });
    }
    *page = (*page).min(book.pages.len().saturating_sub(1));
    ui.horizontal(|ui| {
        egui::ScrollArea::horizontal().id_salt("book-pages").max_width(WIDTH - 220.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                for i in 0..book.pages.len() {
                    if ui.selectable_label(*page == i, (i + 1).to_string()).clicked() {
                        *page = i;
                    }
                }
            });
        });
        if book.pages.len() < rich_text::BOOK_PAGES && ui.button(t!("text_edit.add_page")).clicked() {
            book.pages.insert(*page + 1, String::new());
            *page += 1;
        }
        if book.pages.len() > 1 && ui.button(t!("text_edit.delete_page")).clicked() {
            book.pages.remove(*page);
            *page = (*page).min(book.pages.len() - 1);
        }
    });
    let i = *page;
    ui.label(egui::RichText::new(t!("text_edit.page", n = i + 1)).color(crate::theme::text_dim()));
    let resp = ui.add(egui::TextEdit::multiline(&mut book.pages[i]).id(Id::new(("book-page", i))).desired_width(WIDTH - 12.0).desired_rows(12).font(FontId::monospace(14.0)));
    if resp.has_focus() || resp.changed() {
        *last = 10;
    }
    if resp.changed() {
        fit_chars(&mut book.pages[i], rich_text::PAGE_CHARS);
    }
    let used = book.pages[i].chars().count();
    let color = if used >= rich_text::PAGE_CHARS { crate::theme::RED } else { crate::theme::text_muted() };
    ui.label(egui::RichText::new(t!("text_edit.chars", used = used, max = rich_text::PAGE_CHARS)).color(color).size(12.0));
    // How it reads, with the colors and styles.
    egui::Frame::new().fill(Color32::from_rgb(0xE9, 0xDC, 0xB4)).corner_radius(4.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(WIDTH - 32.0);
        let galley = ui.painter().layout_job({
            let mut j = job(&rich_text::runs_coded(&book.pages[i]), Color32::BLACK, 14.0);
            j.wrap.max_width = WIDTH - 32.0;
            j
        });
        let (r, _) = ui.allocate_exact_size(vec2(WIDTH - 32.0, galley.size().y.max(24.0)), Sense::hover());
        ui.painter().galley(r.min, galley, Color32::BLACK);
    });
}
