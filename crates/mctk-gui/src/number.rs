//! A box for a number that stays as it is when it is only clicked into. egui's own counts in fractions of 64 bits and shows a few
//! decimals, and when it is left it reads what it shows once more: a seed lost its last digits by that, and a place its decimals.

use std::cell::Cell;

use eframe::egui::emath::{Numeric, format_with_decimals_in_range};
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{DragValue, Id, Response, TextEdit, Ui, response::Flags};

pub trait Number: Numeric + Send + Sync {
    /// All of its digits.
    fn text(self) -> String;
    fn read(text: &str) -> Option<Self>;
    fn same(self, other: Self) -> bool;
}

/// As egui reads what is typed: without the spaces between digits, and with the long minus as one.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).map(|c| if c == '\u{2212}' { '-' } else { c }).collect()
}

/// Up to its last comma or point, if `cut` says so of what comes after that.
fn up_to_last(text: &str, cut: impl Fn(&str) -> bool) -> &str {
    text.rfind([',', '.']).filter(|at| cut(&text[at + 1..])).map_or(text, |at| &text[..at])
}

/// Without a comma or point at its end.
fn unended(text: &str) -> &str {
    up_to_last(text, |after| !after.contains(|c: char| c.is_ascii_digit()))
}

/// What is pasted where only a whole number goes: without its decimals (64.0; but 1.000 and 1,000 are a thousand), nor a comma at its
/// end. (Digits after a space are another number's: 12, 64, -30.)
pub fn without_decimals(text: &str) -> &str {
    up_to_last(unended(text), |after| after.starts_with(|c: char| c.is_ascii_digit()) && after.bytes().filter(u8::is_ascii_digit).count() != 3)
}

/// With a point before the decimals, where many languages have a comma (0,5 and 1.234,5), and nothing between the thousands. (In
/// 1,234.5 and 1,234,567 the commas are English. A number copied out of a list can have one at its end.)
pub fn with_point(text: &str) -> String {
    let text = unended(text);
    if !text.contains(',') && text.matches('.').count() > 1 && plain(text).split('.').skip(1).all(|t| t.len() == 3 && t.bytes().all(|b| b.is_ascii_digit())) {
        return text.replace('.', "");
    }
    let (comma, point) = (text.rfind(','), text.rfind('.'));
    if comma > point && (point.is_some() || text.matches(',').count() == 1) { text.replace('.', "").replace(',', ".") } else { text.replace(',', "") }
}

/// The same for what is pasted, where 1,000 is a thousand (and 0,125 still an eighth).
pub fn pasted(text: &str) -> String {
    let text = unended(text);
    let thousands = plain(text).rsplit_once(',').is_some_and(|(before, after)| after.len() == 3 && after.bytes().all(|b| b.is_ascii_digit()) && !before.contains('.') && before.trim_start_matches(['-', '+']) != "0");
    if thousands { text.replace(',', "") } else { with_point(text) }
}

/// egui keeps what was typed in a box by the place of that box. When one is gone into, that is forgotten: Ctrl+Z would put in what
/// was typed there when the box was another thing's.
pub fn without_old_steps(r: &Response) {
    if r.gained_focus()
        && let Some(mut state) = TextEdit::load_state(&r.ctx, r.id)
    {
        state.clear_undoer();
    }
}

macro_rules! whole {
    ($t:ident) => {
        impl Number for $t {
            fn text(self) -> String {
                self.to_string()
            }

            /// (One too big for it is the biggest it can be.)
            fn read(text: &str) -> Option<$t> {
                let text = plain(text);
                let n = text.parse().ok().or_else(|| text.parse::<f64>().ok().map(|n| n as i128))?;
                Some(n.clamp($t::MIN.into(), $t::MAX.into()) as $t)
            }

            fn same(self, other: $t) -> bool {
                self == other
            }
        }
    };
}
whole!(i32);
whole!(i64);

macro_rules! fraction {
    ($t:ident) => {
        impl Number for $t {
            /// (One that comes from a number of 32 bits is said as that one is: 0.1, not 0.10000000149011612.)
            fn text(self) -> String {
                let short = self as f32;
                if short as $t == self { format!("{short:?}") } else { format!("{self:?}") }
            }

            fn read(text: &str) -> Option<$t> {
                plain(&with_point(text)).parse().ok()
            }

            fn same(self, other: $t) -> bool {
                self.to_bits() == other.to_bits() || self.is_nan() && other.is_nan()
            }
        }
    };
}
fraction!(f32);
fraction!(f64);

/// A box to drag or type `v` in; `look` sets its range, speed and decimals. All the digits show while it is typed in, and always with
/// `whole`. It counts as changed when the number is another one.
pub fn show<N: Number>(ui: &mut Ui, v: &mut N, whole: bool, look: impl for<'a> FnOnce(DragValue<'a>) -> DragValue<'a>) -> Response {
    let id = ui.next_auto_id();
    // (The first is what the box itself does: when Tab was pressed, it is this one's turn with that.)
    let typed_in = ui.memory_mut(|m| {
        m.interested_in_focus(id, ui.layer_id());
        m.has_focus(id)
    });
    // (A damaged world can have some that are no number. egui makes infinity of one by only showing it, so it is told 0.)
    let told = |n: N| Some(n.to_f64()).filter(|n| !n.is_nan()).unwrap_or(0.0);
    let whole = whole || typed_in || N::INTEGRAL || v.to_f64().is_nan();
    let (now, read) = (Cell::new(*v), Cell::new(None::<N>));
    let mut number = DragValue::from_get_set(|to| {
        if let Some(to) = to {
            // (egui hands on what was read as a fraction, which can be a little off.)
            let n = read.take().unwrap_or(now.get());
            now.set(if told(n) == to { n } else { N::from_f64(to) });
        }
        told(now.get())
    })
    .custom_formatter(|n, decimals| if whole { now.get().text() } else { format_with_decimals_in_range(n, decimals) })
    .custom_parser(|text| {
        // (Its own digits say nothing new. Read all the same, a number beyond the box's range would be cut to that.)
        read.set(if text == now.get().text() { None } else { N::read(text) });
        read.get().map(told)
    });
    if N::INTEGRAL {
        number = number.max_decimals(0).range(N::MIN..=N::MAX).speed(0.25);
    }
    let mut r = ui.add(look(number));
    without_old_steps(&r);
    if r.clicked() && !typed_in {
        // All of it is selected, so that typing replaces it (egui counts the digits that showed).
        let mut state = TextEdit::load_state(ui.ctx(), r.id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(now.get().text().chars().count()))));
        state.store(ui.ctx(), r.id);
    }
    let changed = !now.get().same(*v);
    if changed {
        *v = now.get();
    }
    r.flags.set(Flags::CHANGED, changed);
    r
}

/// For a number that only counts once it is let go of. `row` draws its box, and says whether the number moved and whether it was let go
/// of. What is typed or dragged till then is kept under `id`, but not once the box was gone meanwhile (in a menu that was closed, say:
/// it could be another thing's that shows next). Gives the number when it is another one then.
pub fn let_go<N: Number>(ui: &mut Ui, id: Id, now: N, row: impl FnOnce(&mut Ui, &mut N) -> (bool, bool)) -> Option<N> {
    let (ctx, pass) = (ui.ctx().clone(), ui.ctx().cumulative_pass_nr());
    let kept = ctx.data(|d| d.get_temp::<(N, u64)>(id)).filter(|(_, drawn)| drawn + 2 >= pass);
    let mut v = kept.map_or(now, |(v, _)| v);
    let (moved, done) = row(ui, &mut v);
    if done {
        ctx.data_mut(|d| d.remove::<(N, u64)>(id));
    } else if moved || kept.is_some() {
        ctx.data_mut(|d| d.insert_temp(id, (v, pass)));
    }
    (done && !v.same(now)).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{CentralPanel, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
    use std::ops::RangeInclusive;

    /// How a box is entered and left.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum By {
        Click,
        Tab,
        /// (Left as when the window is closed or minimized: the focus is taken away before anything is drawn.)
        Window,
    }

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]
    }

    fn click(pos: Pos2) -> [Vec<Event>; 2] {
        [true, false].map(|pressed| vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }])
    }

    /// Goes into the box of `v`, types `typed` and leaves it again. How often it counted as changed.
    fn typed_by<N: Number>(v: &mut N, typed: &str, way_in: By, out: By, range: RangeInclusive<N>) -> usize {
        let ctx = Context::default();
        let (mut at, mut time, mut changes) = (pos2(0.0, 0.0), 0.0, 0);
        let mut frame = |events: Vec<Event>, leave: bool| {
            time += 0.5;
            let screen = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0)));
            let _ = ctx.run(RawInput { screen_rect: screen, time: Some(time), events, ..Default::default() }, |ctx| {
                if leave {
                    ctx.memory_mut(|m| m.focused().inspect(|id| m.surrender_focus(*id)));
                }
                CentralPanel::default().show(ctx, |ui| {
                    let r = show(ui, v, false, |b| b.speed(0.1).max_decimals(4).range(range.clone()).clamp_existing_to_range(false));
                    at = r.rect.center();
                    changes += usize::from(r.changed());
                });
            });
            at
        };
        frame(vec![], false);
        let at = frame(vec![], false);
        match way_in {
            By::Click => {
                click(at).into_iter().for_each(|events| _ = frame(events, false));
            }
            _ => drop(frame(key(Key::Tab), false)),
        }
        frame(vec![], false);
        for c in typed.chars() {
            frame(vec![Event::Text(c.to_string())], false);
        }
        match out {
            By::Click => {
                click(pos2(390.0, 190.0)).into_iter().for_each(|events| _ = frame(events, false));
            }
            By::Tab => drop(frame(key(Key::Tab), false)),
            By::Window => drop(frame(vec![], true)),
        }
        frame(key(Key::Escape), false);
        frame(vec![], false);
        changes
    }

    fn typed<N: Number>(v: &mut N, typed: &str) -> usize {
        typed_by(v, typed, By::Click, By::Click, N::MIN..=N::MAX)
    }

    const WAYS: [(By, By); 6] = [(By::Click, By::Click), (By::Click, By::Tab), (By::Click, By::Window), (By::Tab, By::Click), (By::Tab, By::Tab), (By::Tab, By::Window)];

    /// However it is entered and left, and also when it is beyond what can be typed there. (That is held to the range.)
    #[test]
    fn a_number_stays_whichever_way_it_is_looked_into() {
        for (way_in, out) in WAYS {
            for n in [0.00002, -1234.567890123, 30000.0625, 0.1, f64::NAN] {
                let mut v = n;
                assert!(typed_by(&mut v, "", way_in, out, f64::NEG_INFINITY..=f64::INFINITY) == 0 && v.to_bits() == n.to_bits(), "{n}: {way_in:?} {out:?}");
            }
            for n in [32767, -1, 0, 255] {
                let mut v = n;
                assert_eq!((typed_by(&mut v, "", way_in, out, 1..=255), v), (0, n), "{way_in:?} {out:?}");
                // (Come to by Tab, what is typed is added to the number there, as egui has it.)
                if way_in == By::Click {
                    typed_by(&mut v, "300", way_in, out, 1..=255);
                    assert_eq!(v, 255, "{out:?}");
                    typed_by(&mut v, "7", way_in, out, 1..=255);
                    assert_eq!(v, 7, "{out:?}");
                }
            }
            let mut v = 30.0;
            assert_eq!((typed_by(&mut v, "", way_in, out, 0.01..=20.0), v), (0, 30.0));
        }
    }

    /// Of a box that went away while it was typed in, the number is not the next one's that shows there.
    #[test]
    fn a_number_not_let_go_of_is_forgotten_with_its_box() {
        let ctx = Context::default();
        let (mut at, mut time) = (pos2(0.0, 0.0), 0.0);
        let mut frame = |events: Vec<Event>, now: Option<i64>| {
            time += 0.5;
            let (mut shown, mut got) = (0, None);
            let screen = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0)));
            let _ = ctx.run(RawInput { screen_rect: screen, time: Some(time), events, ..Default::default() }, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let Some(now) = now else { return };
                    got = let_go(ui, Id::new("a level"), now, |ui, v| {
                        let r = show(ui, v, true, |b| b);
                        (at, shown) = (r.rect.center(), *v);
                        (r.changed(), r.drag_stopped() || r.lost_focus())
                    });
                });
            });
            (at, shown, got)
        };
        frame(vec![], Some(3));
        let at = frame(vec![], Some(3)).0;
        click(at).into_iter().for_each(|events| _ = frame(events, Some(3)));
        frame(vec![Event::Text("5".into())], Some(3));
        assert_eq!(frame(vec![Event::Text("7".into())], Some(3)).1, 57);
        (0..4).for_each(|_| _ = frame(vec![], None));
        assert_eq!(frame(vec![], Some(12)).1, 12);
        // Left as usual, it is told once.
        click(at).into_iter().for_each(|events| _ = frame(events, Some(12)));
        frame(vec![Event::Text("8".into())], Some(12));
        assert_eq!(frame(key(Key::Enter), Some(12)).2, Some(8));
        assert_eq!(frame(vec![], Some(8)), (at, 8, None));
    }

    /// Ctrl+Z in a box goes back to the number it had, not to one typed at its place when that was another thing's.
    #[test]
    fn undoing_in_a_box_stays_with_its_number() {
        for way_in in [By::Click, By::Tab] {
            let (ctx, mut time) = (Context::default(), 0.0);
            // (The first is the other thing's.)
            for (number, typed, undone) in [(1461, "1000", false), (300, "20", true)] {
                let mut v = number;
                let mut frame = |events: Vec<Event>| {
                    time += 0.5;
                    let mut at = pos2(0.0, 0.0);
                    let screen = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0)));
                    let _ = ctx.run(RawInput { screen_rect: screen, time: Some(time), events, ..Default::default() }, |ctx| {
                        CentralPanel::default().show(ctx, |ui| at = show(ui, &mut v, true, |b| b).rect.center());
                    });
                    (at, v)
                };
                frame(vec![]);
                let at = frame(vec![]).0;
                let way = if way_in == By::Click { click(at).to_vec() } else { vec![key(Key::Tab)] };
                // (It stands there for a while after that: only then is it a step of its own.)
                way.into_iter().chain([vec![], vec![Event::Text(typed.into())], vec![], vec![], vec![], vec![]]).for_each(|events| _ = frame(events));
                assert_ne!(frame(vec![]).1, number);
                if undone {
                    frame(vec![Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }]);
                }
                let now = frame(key(Key::Enter)).1;
                assert_eq!(now == number, undone, "{way_in:?}: {now}");
            }
        }
    }

    #[test]
    fn a_number_only_looked_into_stays_as_it_is() {
        for n in [0, -7, 1_234_567_890_123_456_789, i64::MIN, i64::MAX] {
            let mut v = n;
            assert_eq!((typed(&mut v, ""), v), (0, n));
        }
        for n in [0.0, -0.0, 0.1, 123.456789012345, f64::from(19.333334_f32), 1e-20, 6.02e23, f64::MAX, f64::INFINITY, f64::NAN] {
            let mut v = n;
            assert!(typed(&mut v, "") == 0 && v.to_bits() == n.to_bits(), "{n}");
        }
        for n in [0.0, 0.1, 19.333334, 1e-20, f32::MAX, f32::NAN] {
            let mut v: f32 = n;
            assert!(typed(&mut v, "") == 0 && v.to_bits() == n.to_bits(), "{n}");
        }
    }

    #[test]
    fn what_is_typed_is_there_to_the_last_digit() {
        let mut n = 5;
        assert!(typed(&mut n, "-1234567890123456789") > 0 && n == -1_234_567_890_123_456_789);
        typed(&mut n, "9999999999999999999");
        assert_eq!(n, i64::MAX);
        typed(&mut n, "\u{2212}1 000 000");
        assert_eq!(n, -1_000_000);
        let mut f = f64::NAN;
        assert!(typed(&mut f, "-12.345678901234567") > 0 && f == -12.345678901234567);
        assert!(typed(&mut f, "NaN") > 0 && f.is_nan());
        let mut f = 1.5_f32;
        typed(&mut f, "0.1");
        assert_eq!(f, 0.1);
        typed(&mut f, "12,75");
        assert_eq!(f, 12.75);
        for thousands in ["1,234.5", "1.234,5"] {
            f = 0.0;
            typed(&mut f, thousands);
            assert_eq!(f, 1234.5, "{thousands}");
        }
        assert_eq!(["0,5", "1,234.5", "1.234,5", "1,234,567", "1.5"].map(with_point), ["0.5", "1234.5", "1234.5", "1234567", "1.5"]);
        // Out of a list, with what comes after it there. (And 1.21.4 is no number.)
        for read in [with_point, pasted] {
            assert_eq!(["12.75,", "12,75,", "1.234,5, ", "100.5d,", "7.", "59.999.968", "1.21.4"].map(read), ["12.75", "12.75", "1234.5", "100.5d", "7", "59999968", "1.21.4"]);
        }
        assert_eq!(["64.0", "12,5 m", "1.234,5", "1.000", "\u{2212}1,000.", "7", "12, 64, -30"].map(without_decimals), ["64", "12", "1.234", "1.000", "\u{2212}1,000", "7", "12, 64, -30"]);
        assert_eq!(["12,75", "-0,125", "1,000", "\u{2212}12,345", "1,234,567", "1.234,567"].map(pasted), ["12.75", "-0.125", "1000", "\u{2212}12345", "1234567", "1234.567"]);
    }
}
