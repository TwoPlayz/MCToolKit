//! Developer builds only: the running app saves a picture of its own window and closes, for the
//! README's screenshots.
//!
//! MCTK_DEV_SHOT=<file.png>   where the picture goes
//! MCTK_DEV_WAIT=<seconds>    how long to let the view load first (default 10)
//! MCTK_DEV_SIZE, MCTK_DEV_POS  the window's size and place (another monitor, say)
//!
//! With the other `MCTK_DEV_*` switches (see `main.rs` and `editor.rs`) to choose what is shown.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportCommand};

pub struct Shot {
    path: PathBuf,
    wait: Duration,
    started: Instant,
    asked: bool,
}

impl Shot {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("MCTK_DEV_SHOT")?);
        let seconds = std::env::var("MCTK_DEV_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
        Some(Shot { path, wait: Duration::from_secs(seconds), started: Instant::now(), asked: false })
    }

    /// Once a frame: asks for the picture when the wait is over, saves it when it comes.
    pub fn tick(&mut self, ctx: &egui::Context) {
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
        if !self.asked && self.started.elapsed() >= self.wait {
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
