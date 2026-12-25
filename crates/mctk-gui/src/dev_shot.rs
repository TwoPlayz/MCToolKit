//! Developer builds only: the running app saves a picture of its own window and closes, for the
//! README's screenshots.
//!
//! MCTK_DEV_SHOT=<file.png>   where the picture goes
//! MCTK_DEV_WAIT=<seconds>    how long to let the view load first (default 10)
//! MCTK_DEV_SETTLED=1         the wait begins once the 3D view has all of its blocks
//! MCTK_DEV_CLICKS=x,y;r:x,y  clicks made in the window after the wait and before the picture, one after the other, in
//!                            points (r: with the right button, m: only moves the pointer there, w: turns the wheel
//!                            by x,y there where it is, t:text types it, k:Enter or k:ctrl+Z presses a key,
//!                            d:x,y,x2,y2 drags from the one place to the other)
//! MCTK_DEV_SIZE, MCTK_DEV_POS  the window's size and place (another monitor, say)
//!
//! With the other `MCTK_DEV_*` switches (see `main.rs`, `editor.rs` and `season.rs`) to choose what is shown.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportCommand};

pub struct Shot {
    path: PathBuf,
    wait: Duration,
    started: Instant,
    /// Waiting for the 3D view to have all of its blocks first.
    settle: bool,
    asked: bool,
    /// The clicks still to make, the one being made's frame, and when the last was done.
    clicks: std::collections::VecDeque<String>,
    frame: u8,
    clicked: Option<Instant>,
}

/// Set by the map once the 3D view has all of its blocks (see `MapView::note_loading`).
pub static SETTLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Shot {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("MCTK_DEV_SHOT")?);
        let seconds = std::env::var("MCTK_DEV_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
        let clicks = std::env::var("MCTK_DEV_CLICKS").unwrap_or_default().split(';').map(str::to_string).filter(|s| !s.is_empty()).collect();
        Some(Shot { path, wait: Duration::from_secs(seconds), started: Instant::now(), settle: std::env::var_os("MCTK_DEV_SETTLED").is_some(), asked: false, clicks, frame: 0, clicked: None })
    }

    /// Before each frame: makes the next click of `MCTK_DEV_CLICKS` once the wait is over, as the mouse would (moved
    /// there, pressed, let go, each in a frame of its own, with a pause after it for what it opens).
    pub fn click(&mut self, input: &mut egui::RawInput) {
        let ready = !self.settle && self.started.elapsed() >= self.wait && self.clicked.is_none_or(|t| t.elapsed() >= Duration::from_millis(700));
        let Some(step) = self.clicks.front().filter(|_| ready) else { return };
        let (kind, rest) = step.split_once(':').unwrap_or(("", step));
        let at = |s: &str| s.split_once(',').and_then(|(x, y)| Some(egui::vec2(x.trim().parse().ok()?, y.trim().parse().ok()?)));
        let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut done = true;
        match (kind, at(rest)) {
            ("t", _) => input.events.push(egui::Event::Text(rest.to_string())),
            ("k", _) => {
                let (modifiers, name) = match rest.strip_prefix("ctrl+") {
                    Some(name) => (egui::Modifiers::COMMAND, name),
                    None => (egui::Modifiers::NONE, rest),
                };
                match egui::Key::from_name(name) {
                    Some(key) => input.events.extend([true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers })),
                    None => eprintln!("dev click: no such key: {name}"),
                }
            }
            ("d", _) => {
                let v: Vec<f32> = rest.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if let [x, y, x2, y2] = v[..] {
                    // (There, pressed, over in eight steps, let go.)
                    let (from, to) = (egui::pos2(x, y), egui::pos2(x2, y2));
                    input.events.push(match self.frame {
                        0..=2 => egui::Event::PointerMoved(from),
                        3 => button(from, true),
                        n @ 4..=11 => egui::Event::PointerMoved(from.lerp(to, f32::from(n - 3) / 8.0)),
                        _ => button(to, false),
                    });
                    done = self.frame == 12;
                }
            }
            ("w", Some(delta)) => input.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers: Default::default() }),
            (_, Some(p)) => {
                let (pos, button) = (p.to_pos2(), if kind == "r" { egui::PointerButton::Secondary } else { egui::PointerButton::Primary });
                input.events.push(match self.frame {
                    0..=2 => egui::Event::PointerMoved(pos),
                    n => egui::Event::PointerButton { pos, button, pressed: n == 3, modifiers: Default::default() },
                });
                done = self.frame == if kind == "m" { 2 } else { 4 };
            }
            _ => eprintln!("dev click: not understood: {step}"),
        }
        self.frame = if done { 0 } else { self.frame + 1 };
        if done {
            self.clicks.pop_front();
            self.clicked = Some(Instant::now());
        }
    }

    /// Once a frame: asks for the picture when the wait is over, saves it when it comes.
    pub fn tick(&mut self, ctx: &egui::Context) {
        // (On a busy computer a frame can take longer than a press may last to still be a click.)
        if !self.clicks.is_empty() {
            ctx.options_mut(|o| o.input_options.max_click_duration = 60.0);
        }
        let picture = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(picture) = picture {
            let [w, h] = picture.size;
            // A minimized window has nothing to show: bring it back and try again.
            if w < 400 || h < 300 {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                self.asked = false;
                self.started = Instant::now();
                self.wait = Duration::from_secs(5);
                ctx.request_repaint();
                return;
            }
            // (The window is opaque; its see-through rounded corners stay as drawn.)
            let pixels: Vec<u8> = picture.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
            let saved = image::RgbaImage::from_raw(w as u32, h as u32, pixels).map(|i| i.save(&self.path));
            match saved {
                Some(Ok(())) => eprintln!("screenshot: {} ({w}x{h})", self.path.display()),
                other => eprintln!("screenshot: could not save {}: {other:?}", self.path.display()),
            }
            // (Not the window's Close: that would ask about unsaved changes, and a screenshot
            // run's edits are only for the picture.)
            std::process::exit(0);
        }
        if self.settle {
            self.settle = !SETTLED.load(std::sync::atomic::Ordering::Relaxed);
            self.started = Instant::now();
        }
        let clicked = self.clicks.is_empty() && self.clicked.is_none_or(|t| t.elapsed() >= Duration::from_millis(1200));
        if !self.asked && !self.settle && clicked && self.started.elapsed() >= self.wait {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
            self.asked = true;
        }
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        }
        // Frames keep coming, so the wait ends and the view keeps loading.
        ctx.request_repaint();
    }
}
