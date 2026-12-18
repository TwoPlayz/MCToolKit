//! Discord Rich Presence: what the user is doing in the app, shown on their Discord profile.
//!
//! It talks to the Discord app running on the same computer over its local pipe (no network, no
//! account, no login) and only says the kind of work (editing, exploring or converting a world),
//! the edition and how long the app has been open. Never a world's name, a path or a player.
//! It is off when the setting is off: nothing is opened, and a shown status is cleared.

use std::io::{Read, Write};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// MCToolKit's application in the Discord developer portal (its "Application ID"). It needs a
/// large image uploaded there under `ART`. `MCTK_DISCORD_APP_ID` replaces it (for testing).
const APP_ID: &str = "1583417137471426680";
const ART: &str = "mctoolkit";

/// What to show; `None` shows nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub details: String,
    pub state: String,
}

pub struct Presence {
    tx: Sender<Option<Activity>>,
    sent: Option<Option<Activity>>,
    /// Whether this build can show a presence at all (it has an application id).
    pub available: bool,
}

fn app_id() -> String {
    std::env::var("MCTK_DISCORD_APP_ID").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| APP_ID.to_string())
}

impl Presence {
    pub fn start() -> Self {
        let (tx, rx) = channel::<Option<Activity>>();
        let id = app_id();
        let available = !id.is_empty();
        if available {
            let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            std::thread::spawn(move || {
                let mut link: Option<Link> = None;
                let mut want: Option<Activity> = None;
                let mut shown: Option<Option<Activity>> = None;
                let mut last_try: Option<Instant> = None;
                loop {
                    match rx.recv_timeout(Duration::from_secs(5)) {
                        Ok(a) => {
                            want = a;
                            // (Take the newest of what is waiting.)
                            while let Ok(a) = rx.try_recv() {
                                want = a;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if shown.as_ref() == Some(&want) {
                        continue;
                    }
                    if link.is_none() {
                        // (Nothing shown and no Discord to tell: nothing to do. A Discord that is
                        // not running is looked for again every 15 seconds.)
                        if want.is_none() {
                            shown = Some(None);
                            continue;
                        }
                        if last_try.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
                            continue;
                        }
                        last_try = Some(Instant::now());
                        link = Link::open(&id);
                    }
                    if let Some(l) = link.as_mut() {
                        if l.set(&want, started).is_ok() {
                            shown = Some(want.clone());
                        } else {
                            link = None;
                        }
                    }
                }
            });
        }
        Presence { tx, sent: None, available }
    }

    /// Show this (or nothing); only a change is sent.
    pub fn show(&mut self, a: Option<Activity>) {
        if self.available && self.sent.as_ref() != Some(&a) {
            self.sent = Some(a.clone());
            let _ = self.tx.send(a);
        }
    }
}

struct Link {
    #[cfg(windows)]
    pipe: std::fs::File,
    #[cfg(unix)]
    pipe: std::os::unix::net::UnixStream,
    nonce: u64,
}

impl Link {
    fn open(id: &str) -> Option<Link> {
        #[cfg(windows)]
        let pipe = (0..10).find_map(|i| std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")).ok())?;
        #[cfg(unix)]
        let pipe = {
            let dirs = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].iter().filter_map(|k| std::env::var(k).ok()).chain(["/tmp".to_string()]).collect::<Vec<_>>();
            dirs.iter().find_map(|d| (0..10).find_map(|i| std::os::unix::net::UnixStream::connect(format!("{d}/discord-ipc-{i}")).ok()))?
        };
        let mut l = Link { pipe, nonce: 0 };
        l.send(0, &format!(r#"{{"v":1,"client_id":"{}"}}"#, id.replace('"', ""))).ok()?;
        l.receive().ok()?;
        Some(l)
    }

    fn send(&mut self, op: u32, json: &str) -> std::io::Result<()> {
        let mut frame = Vec::with_capacity(json.len() + 8);
        frame.extend(op.to_le_bytes());
        frame.extend((json.len() as u32).to_le_bytes());
        frame.extend(json.as_bytes());
        self.pipe.write_all(&frame)?;
        self.pipe.flush()
    }

    fn receive(&mut self) -> std::io::Result<String> {
        let mut head = [0u8; 8];
        self.pipe.read_exact(&mut head)?;
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if len > 1 << 20 {
            return Err(std::io::Error::other("reply too long"));
        }
        let mut body = vec![0u8; len];
        self.pipe.read_exact(&mut body)?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    fn set(&mut self, a: &Option<Activity>, started: u64) -> std::io::Result<()> {
        self.nonce += 1;
        let activity = a.as_ref().map(|a| {
            serde_json::json!({
                "details": a.details, "state": a.state,
                "timestamps": {"start": started},
                "assets": {"large_image": ART, "large_text": "MCToolKit"},
            })
        });
        let msg = serde_json::json!({
            "cmd": "SET_ACTIVITY", "nonce": self.nonce.to_string(),
            "args": {"pid": std::process::id(), "activity": activity},
        });
        self.send(1, &msg.to_string())?;
        self.receive().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_started_without_an_application() {
        if app_id().is_empty() {
            assert!(!Presence::start().available);
        }
    }
}
