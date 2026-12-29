//! Developer builds only: the running app saves a picture of its own window and closes, for the
//! README's screenshots.
//!
//! MCTK_DEV_SHOT=<file.png>   where the picture goes
//! MCTK_DEV_WAIT=<seconds>    how long to let the view load first (default 10)
//! MCTK_DEV_SETTLED=1         the wait begins once the 3D view has all of its blocks
//! MCTK_DEV_CLICKS=x,y;r:x,y  clicks made in the window after the wait and before the picture, one after the other, in
//!                            points (r: with the right button, m: only moves the pointer there, w: turns the wheel
//!                            by x,y there where it is, t:text types it, k:Enter or k:ctrl+Z presses a key,
//!                            d:x,y,x2,y2 drags from the one place to the other, z:ms only waits; w:x,y,ms and
//!                            d:x,y,x2,y2,ms go on for that long, the same however fast the frames come;
//!                            v:x=1,z=2,tilt=0.3 puts the map's camera there (see `MapView::dev_preset`), and s:
//!                            takes a picture before the last one, saved with its number after the name)
//! MCTK_DEV_FRAMES=<file.csv> how long each frame took and what was still to load is written there at the end, a line
//!                            a frame, to count a run's stutters
//! MCTK_DEV_SIZE, MCTK_DEV_POS  the window's size and place (another monitor, say)
//!
//! With the other `MCTK_DEV_*` switches (see `main.rs`, `editor.rs` and `season.rs`) to choose what is shown.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportCommand};

pub struct Shot {
    path: PathBuf,
    wait: Duration,
    started: Instant,
    /// Waiting for the 3D view to have all of its blocks first.
    settle: bool,
    asked: bool,
    /// The clicks still to make, the one being made's frame, when it began and when the last was done.
    clicks: std::collections::VecDeque<String>,
    frame: u8,
    began: Option<Instant>,
    clicked: Option<Instant>,
    /// Where the map's camera is to go next, and the pictures taken before the last (one is on its way: `between`).
    pub view: Option<String>,
    between: bool,
    taken: usize,
    frames: Option<Frames>,
}

/// Set by the map once the 3D view has all of its blocks (see `MapView::note_loading`).
pub static SETTLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The chunks still to come, of the flat map and of the 3D view, as the map last said (see `MapView::note_loading`), the
/// pictures of a list that the frame before had not got yet, and what `World::dev_left` says.
pub static LEFT: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];

/// `MCTK_DEV_FRAMES`: a line for each frame, written when the run ends.
struct Frames {
    path: PathBuf,
    began: Instant,
    last: Instant,
    lines: String,
}

impl Frames {
    fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("MCTK_DEV_FRAMES")?);
        // (The frame's time is from the start of the one before it to its own; the app's thread and what was sent to
        // the GPU are the frame before's too.)
        let lines = "ms,frame_ms,app_ms,send_ms,flat_left,blocks_left,steps_left,pictures_left,far_left,to_read,to_mesh,to_boil,at_work,holes,near_mtris,far_mtris\n".to_string();
        // (Whoever started the app has another clock: by this line the two are put together.)
        eprintln!("frames: timed from here");
        Some(Frames { path, began: Instant::now(), last: Instant::now(), lines })
    }

    fn note(&mut self, steps: usize) {
        use std::fmt::Write;
        let now = Instant::now();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let s = &crate::gpu_world::STATS;
        let (app, send) = (s.cpu_us.load(Relaxed) as f32 / 1000.0, s.prepare_us.swap(0, Relaxed) as f32 / 1000.0);
        let _ = write!(self.lines, "{:.2},{:.2},{app:.2},{send:.2},{},{},{steps},{}", ms(now - self.began), ms(now - self.last), LEFT[0].load(Relaxed), LEFT[1].load(Relaxed), LEFT[2].swap(0, Relaxed));
        LEFT[3..].iter().for_each(|n| _ = write!(self.lines, ",{}", n.load(Relaxed) as i32));
        // (The triangles in view, in millions.)
        [&s.indices, &s.lod_indices].iter().for_each(|n| _ = write!(self.lines, ",{:.2}", n.load(Relaxed) as f32 / 3.0e6));
        self.lines.push('\n');
        self.last = now;
    }

    /// The frames, then the worst and the average of each timed part (see `lap!`) as comments.
    fn save(&mut self) {
        use std::fmt::Write;
        if let Ok(laps) = crate::gpu_world::LAPS.lock() {
            for (label, worst, sum, n) in laps.iter() {
                let _ = writeln!(self.lines, "# {label}: worst {:.2} ms, average {:.3} ms, {n} times", *worst as f32 / 1000.0, *sum as f32 / (*n).max(1) as f32 / 1000.0);
            }
        }
        if let Err(e) = std::fs::write(&self.path, &self.lines) {
            eprintln!("frames: could not write {}: {e}", self.path.display());
        }
    }
}

impl Shot {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("MCTK_DEV_SHOT")?);
        let seconds = std::env::var("MCTK_DEV_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
        let clicks = std::env::var("MCTK_DEV_CLICKS").unwrap_or_default().split(';').map(str::to_string).filter(|s| !s.is_empty()).collect();
        Some(Shot { path, wait: Duration::from_secs(seconds), started: Instant::now(), settle: std::env::var_os("MCTK_DEV_SETTLED").is_some(), asked: false, clicks, frame: 0, began: None, clicked: None, view: None, between: false, taken: 0, frames: Frames::from_env() })
    }

    /// Before each frame: makes the next click of `MCTK_DEV_CLICKS` once the wait is over, as the mouse would (moved
    /// there, pressed, let go, each in a frame of its own, with a pause after it for what it opens).
    pub fn click(&mut self, input: &mut egui::RawInput) {
        // (As in a window that has the keyboard; this one leaves it to whoever works meanwhile.)
        input.focused |= !self.clicks.is_empty();
        let ready = !self.settle && self.started.elapsed() >= self.wait && self.clicked.is_none_or(|t| t.elapsed() >= Duration::from_millis(700));
        let Some(step) = self.clicks.front().filter(|_| ready) else { return };
        let (kind, rest) = step.split_once(':').unwrap_or(("", step));
        let at = |s: &str| s.split_once(',').and_then(|(x, y)| Some(egui::vec2(x.trim().parse().ok()?, y.trim().parse().ok()?)));
        let button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        // How long the step has gone on (in ms).
        let since = self.began.get_or_insert_with(Instant::now).elapsed().as_secs_f32() * 1000.0;
        let mut done = true;
        match (kind, at(rest)) {
            ("z", _) => done = since >= rest.trim().parse().unwrap_or(0.0),
            ("v", _) => self.view = Some(rest.replace(',', ";")),
            // (Asked for in the first of its frames; the last is the one its picture came in, see `tick`.)
            ("s", _) => {
                self.between |= self.frame == 0;
                done = !self.between;
            }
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
                // (There, pressed, on its way there for so long, let go.)
                if let [x, y, x2, y2, ms] = v[..] {
                    let (from, to) = (egui::pos2(x, y), egui::pos2(x2, y2));
                    done = self.frame > 3 && since >= ms;
                    input.events.push(match self.frame {
                        0..=2 => egui::Event::PointerMoved(from),
                        3 => button(from, true),
                        _ if done => button(to, false),
                        _ => egui::Event::PointerMoved(from.lerp(to, (since / ms).min(1.0))),
                    });
                    // (Past the last of the frames told apart it stays there.)
                    self.frame = self.frame.min(4);
                }
            }
            // (A notch each 40 ms, for so long.)
            ("w", None) => {
                let v: Vec<f32> = rest.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if let [x, y, ms] = v[..] {
                    if since >= f32::from(self.frame) * 40.0 {
                        input.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(x, y), modifiers: Default::default() });
                    } else {
                        self.frame -= 1;
                    }
                    done = since >= ms || self.frame > 250;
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
        self.frame = if done { 0 } else { self.frame.saturating_add(1) };
        if done {
            // (Only what was clicked may open something first.)
            self.clicked = (!matches!(kind, "v" | "s")).then(Instant::now);
            self.clicks.pop_front();
            self.began = None;
        }
    }

    /// Once a frame: asks for the picture when the wait is over, saves it when it comes.
    pub fn tick(&mut self, ctx: &egui::Context) {
        if let Some(f) = &mut self.frames {
            f.note(self.clicks.len());
        }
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
            let mut path = self.path.clone();
            if self.between {
                let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                path.set_file_name(format!("{name}-{:02}.png", self.taken));
                self.taken += 1;
            }
            let saved = image::RgbaImage::from_raw(w as u32, h as u32, pixels).map(|i| i.save(&path));
            match saved {
                Some(Ok(())) => eprintln!("screenshot: {} ({w}x{h})", path.display()),
                other => eprintln!("screenshot: could not save {}: {other:?}", path.display()),
            }
            if std::mem::take(&mut self.between) {
                self.asked = false;
                ctx.request_repaint();
                return;
            }
            if let Some(f) = &mut self.frames {
                f.save();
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
        if !self.asked && !self.settle && (clicked || self.between) && self.started.elapsed() >= self.wait {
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
