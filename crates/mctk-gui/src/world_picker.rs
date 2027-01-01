//! "Open a … World" dialog: installed worlds sorted by last played or name, plus Browse.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::icons::{self, Icon};
use crate::jobs::Job;
use crate::settings::Settings;
use crate::theme;
use crate::widgets;
use crate::world::Edition;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEdition {
    Java,
    Bedrock,
    Xbox360,
    Ps3,
    WiiU,
}

impl UiEdition {
    pub const ALL: [UiEdition; 5] = [
        UiEdition::Java,
        UiEdition::Bedrock,
        UiEdition::Xbox360,
        UiEdition::Ps3,
        UiEdition::WiiU,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UiEdition::Java => t!("world_picker.java"),
            UiEdition::Bedrock => t!("world_picker.bedrock"),
            UiEdition::Xbox360 => t!("world_picker.xbox_360"),
            UiEdition::Ps3 => t!("world_picker.playstation_3"),
            UiEdition::WiiU => t!("world_picker.wii_u"),
        }
    }

    /// What to call a world in a message: its name for Java and Bedrock, which have world
    /// names, and "This <edition> world" for the consoles, whose saves are all called alike
    /// (GAMEDATA, savegame.dat...).
    pub fn subject(self, name: &str) -> String {
        match self {
            UiEdition::Java | UiEdition::Bedrock => name.to_string(),
            other => t!("world_picker.this_world", value = other.label()),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            UiEdition::Java => Icon::Java,
            UiEdition::Bedrock => Icon::Bedrock,
            UiEdition::Xbox360 => Icon::Xbox360,
            UiEdition::Ps3 => Icon::PlayStation3,
            UiEdition::WiiU => Icon::WiiU,
        }
    }

    pub fn world(self) -> Edition {
        match self {
            UiEdition::Java => Edition::Java,
            UiEdition::Bedrock => Edition::Bedrock,
            _ => Edition::Console,
        }
    }
}

#[derive(Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    last_played: i64,
    icon: Option<PathBuf>,
    /// The folder a Java or Bedrock world is in, shown after its name when that differs.
    folder: String,
    /// Game mode and difficulty, as the game lists them ("Creative, Normal").
    detail: String,
    /// "BIN" or "DAT" for an Xbox 360 world, which can be either; empty otherwise.
    tag: &'static str,
}

pub enum Picked {
    Nothing,
    Cancelled,
    Open(PathBuf),
}

pub struct WorldPicker {
    pub edition: UiEdition,
    entries: Vec<Entry>,
    by_name: bool,
    selected: Option<usize>,
    browsed: Option<Entry>,
    error: Option<String>,
    /// The file window being shown, and what was chosen in it once it closes.
    browsing: Option<Job<Option<PathBuf>>>,
    /// Wii U: the address typed, whether it was taken from Settings yet, the worlds on the console, the
    /// listing being fetched, and the world being copied off it.
    ip: String,
    ip_loaded: bool,
    remote: Vec<crate::wiiu_ftp::RemoteSave>,
    listing: Option<Job<Vec<crate::wiiu_ftp::RemoteSave>>>,
    fetching: Option<Job<PathBuf>>,
    /// Which place on the console is listed: 0 for all of them, else one of `places`.
    place: usize,
}

/// What a Browse button asks the file window for.
struct Ask {
    title: String,
    /// The kind of file offered; none for a folder.
    filter: Option<(String, Vec<String>)>,
}

impl Ask {
    fn folder(title: &str) -> Ask {
        Ask { title: title.into(), filter: None }
    }

    fn file(title: &str, name: &str, extensions: &[&str]) -> Ask {
        Ask { title: title.into(), filter: Some((name.into(), extensions.iter().map(|e| e.to_string()).collect())) }
    }

    /// Shows the window (until it is closed), starting in `start`.
    fn run(self, start: Option<PathBuf>) -> Option<PathBuf> {
        let mut d = rfd::FileDialog::new().set_title(self.title);
        if let Some(p) = start {
            d = d.set_directory(p);
        }
        match self.filter {
            Some((name, extensions)) => d.add_filter(name, &extensions).pick_file(),
            None => d.pick_folder(),
        }
    }
}

fn mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// "Creative, Normal": how the game lists a world's mode and difficulty.
fn world_detail(mode: Option<i64>, difficulty: Option<i64>, hardcore: bool) -> String {
    let mode = match mode {
        Some(0) => Some(t!("common.survival")),
        Some(1) => Some(t!("common.creative")),
        Some(2) => Some(t!("common.adventure")),
        Some(3) => Some(t!("common.spectator")),
        _ => None,
    };
    let difficulty = match difficulty {
        Some(0) => Some(t!("common.peaceful")),
        Some(1) => Some(t!("common.easy")),
        Some(2) => Some(t!("common.normal")),
        Some(3) => Some(t!("common.hard")),
        _ => None,
    };
    let mode = if hardcore { Some(t!("world_picker.hardcore")) } else { mode };
    [mode, difficulty].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// A world's picture, or the game's own when it has none.
fn draw_picture(p: &egui::Painter, rect: Rect, e: &Entry) {
    if !e.icon.as_deref().is_some_and(|i| icons::file_image(p, rect, i))
        && !icons::pack_file(crate::resource_pack::WORLD_ICON).is_some_and(|i| icons::file_image(p, rect, &i))
    {
        p.rect_filled(rect, theme::radius(3), theme::chip());
    }
}

/// A path with its middle left out when it is long.
fn short_path(path: &Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    if path.chars().count() > 40 {
        let tail: String = path.chars().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect();
        format!("{}...{}", path.chars().take(17).collect::<String>(), tail)
    } else {
        path
    }
}

/// Opens the file explorer on the world: its folder, or the folder holding its file.
fn show_in_explorer(path: &Path) {
    let mut command = std::process::Command::new("explorer");
    if path.is_file() {
        command.arg(format!("/select,{}", path.display()));
    } else {
        command.arg(path);
    }
    let _ = command.spawn();
}

/// The days since 1970-01-01 as (year, month, day).
fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `utc` seconds since 1970 as seconds in the user's time zone (as it was on that date).
#[cfg(windows)]
fn to_local(utc: i64) -> i64 {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(zone: *const u8, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    }
    let (year, month, day) = civil_date(utc.div_euclid(86_400));
    let rest = utc.rem_euclid(86_400);
    let from = SystemTime {
        year: year as u16,
        month: month as u16,
        day: day as u16,
        hour: (rest / 3600) as u16,
        minute: (rest % 3600 / 60) as u16,
        second: (rest % 60) as u16,
        ..Default::default()
    };
    let mut to = SystemTime::default();
    // SAFETY: both pointers are to live structs of the layout Windows documents; a null zone
    // means the current one.
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &from, &mut to) } == 0 {
        return utc;
    }
    // Back to seconds since 1970 (the same days arithmetic, the other way).
    let (y, m) = (i64::from(to.year) - i64::from(to.month <= 2), i64::from(to.month));
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(to.day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + i64::from(to.hour) * 3600 + i64::from(to.minute) * 60 + i64::from(to.second)
}

#[cfg(not(windows))]
fn to_local(utc: i64) -> i64 {
    utc
}

/// "11:33pm, Oct 28, 2026": when a world was last played, in the user's time zone.
fn last_played_text(utc: i64) -> String {
    if utc <= 0 {
        return String::new();
    }
    let local = to_local(utc);
    let (year, month, day) = civil_date(local.div_euclid(86_400));
    let rest = local.rem_euclid(86_400);
    let (hour, minute) = (rest / 3600, rest % 3600 / 60);
    if let Some(written) = crate::i18n::date_time(year, i64::from(month), i64::from(day), hour, minute) {
        return written;
    }
    let months = [t!("world_picker.jan"), t!("world_picker.feb"), t!("world_picker.mar"), t!("world_picker.apr"), t!("common.may_short"), t!("world_picker.jun"), t!("world_picker.jul"), t!("world_picker.aug"), t!("world_picker.sep"), t!("world_picker.oct"), t!("world_picker.nov"), t!("world_picker.dec")];
    format!(
        "{}:{minute:02}{}, {} {day}, {year}",
        if hour % 12 == 0 { 12 } else { hour % 12 },
        if hour < 12 { t!("world_picker.am") } else { t!("world_picker.pm") },
        months[month as usize - 1]
    )
}
/// Name, last-played time and icon of a world folder, if it is one.
fn describe(path: &Path, edition: UiEdition) -> Option<Entry> {
    match edition {
        UiEdition::Java => {
            let level = path.join("level.dat");
            if !level.is_file() {
                return None;
            }
            let root = mctk_nbt::read_file(&level, mctk_nbt::Flavor::Java)
                .ok()
                .map(|(_, r)| r);
            let data = root.as_ref().and_then(|r| r.tag.get("Data"));
            let name = data
                .and_then(|d| d.get("LevelName"))
                .and_then(mctk_nbt::Tag::as_str)
                .map(str::to_string);
            let played = data
                .and_then(|d| d.get("LastPlayed"))
                .and_then(mctk_nbt::Tag::as_i64)
                .map(|ms| ms / 1000);
            let mode = data.and_then(|d| d.get("GameType")).and_then(mctk_nbt::Tag::as_i64);
            // 26.x keeps the difficulty in difficulty_settings as a word; before it was a byte.
            let difficulty = data
                .and_then(|d| d.get("Difficulty").and_then(mctk_nbt::Tag::as_i64))
                .or_else(|| {
                    let word = data?.get("difficulty_settings")?.get("difficulty")?.as_str()?;
                    ["peaceful", "easy", "normal", "hard"].iter().position(|d| *d == word).map(|i| i as i64)
                });
            let hardcore = data
                .and_then(|d| d.get("hardcore").or_else(|| d.get("difficulty_settings")?.get("hardcore")))
                .and_then(mctk_nbt::Tag::as_i64)
                == Some(1);
            Some(Entry {
                folder: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                detail: world_detail(mode, difficulty, hardcore),
                name: name.unwrap_or_else(|| {
                    path.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                }),
                path: path.to_path_buf(),
                last_played: played.unwrap_or_else(|| mtime(&level)),
                icon: Some(path.join("icon.png")),
                tag: t!("world_picker.folder"),
            })
        }
        UiEdition::Bedrock => {
            let packed = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mcworld")) && path.is_file();
            // (Its database may have been left aside: see `db_back` in `workspace`.)
            if !packed && !["db"].iter().chain(&mctk_world::DB_ASIDE).any(|d| path.join(d).is_dir()) {
                return None;
            }
            let [name, level, picture] = if packed {
                mcworld_files(path, ["levelname.txt", "level.dat", "world_icon.jpeg"])
            } else {
                ["levelname.txt", "level.dat", "world_icon.jpeg"].map(|f| std::fs::read(path.join(f)).ok())
            };
            let name = name.map(|b| String::from_utf8_lossy(&b).trim().to_string()).filter(|n| !n.is_empty());
            let level = level.and_then(|b| mctk_bedrock::LevelDat::parse(&b).ok());
            let number = |key: &str| level.as_ref().and_then(|l| l.root.tag.get(key)).and_then(mctk_nbt::Tag::as_i64);
            let file = || path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            Some(Entry {
                folder: file(),
                detail: world_detail(number("GameType"), number("Difficulty"), false),
                name: name.unwrap_or_else(file),
                path: path.to_path_buf(),
                last_played: number("LastPlayed").unwrap_or_else(|| mtime(path)),
                icon: if packed { picture.and_then(|b| picture_file(&b, "jpeg")) } else { Some(path.join("world_icon.jpeg")) },
                tag: if packed { "MCWORLD" } else { t!("world_picker.folder") },
            })
        }
        _ => {
            if !path.is_file() {
                return None;
            }
            // A PS3 GAMEDATA file is named after, and shows the icon of, its save folder; an
            // Xbox 360 savegame.dat is named after its folder.
            let folder = path.parent().filter(|_| path.ends_with("GAMEDATA"));
            let generic = path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("savegame.dat"));
            let shown = folder
                .or_else(|| path.parent().filter(|_| generic))
                .unwrap_or(path);
            // The save keeps its own level.dat: the game mode and difficulty are in it.
            let package = minecraft_package(path);
            let data = mctk_console::ConsoleSave::peek(path).ok().and_then(|save| {
                let entry = save.archive.get("level.dat")?;
                let (_, raw) = mctk_nbt::decompress(&entry.data).ok()?;
                let root = mctk_nbt::from_bytes(&raw, mctk_nbt::Flavor::Java).ok()?;
                root.tag.get("Data").cloned()
            });
            let number = |key: &str| data.as_ref().and_then(|d| d.get(key)).and_then(mctk_nbt::Tag::as_i64);
            let detail = world_detail(number("GameType"), number("Difficulty"), number("hardcore") == Some(1));
            let played = number("LastPlayed").filter(|ms| *ms > 1_000_000_000_000).map(|ms| ms / 1000);
            // The name the console shows: inside an Xbox 360 package, or in the .ext beside a Wii U save.
            let companion = (edition == UiEdition::WiiU).then(|| mctk_console::read_wiiu_ext(path)).flatten();
            let titled = if package {
                std::fs::read(path).ok().and_then(|b| mctk_console::package_name(&b))
            } else {
                companion.as_ref().map(|c| c.name.clone()).filter(|n| !n.trim().is_empty())
            };
            Some(Entry {
                name: titled.unwrap_or_else(|| shown.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                path: path.to_path_buf(),
                last_played: played.unwrap_or_else(|| mtime(path)),
                // A PS3 save folder has ICON0.PNG; an Xbox 360 package holds its picture, which is also
                // left beside a savegame.dat taken out of one.
                icon: if package {
                    cached_picture(path)
                } else if let Some(c) = &companion {
                    picture_file(&c.thumbnail, "png")
                } else {
                    folder.map(|f| f.join("ICON0.PNG")).or_else(|| generic.then(|| path.with_file_name("icon.png")))
                },
                folder: String::new(),
                detail,
                tag: match edition {
                    UiEdition::Xbox360 if package => "BIN",
                    UiEdition::Xbox360 => "DAT",
                    UiEdition::Ps3 => "GAMEDATA",
                    UiEdition::WiiU if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ext")) => "EXT",
                    UiEdition::WiiU => "WII",
                    _ => "",
                },
            })
        }
    }
}

/// The worlds of an edition in its worlds folder from Settings, newest first: each one's name, path and
/// when it was last played (seconds since 1970).
pub(crate) fn installed(settings: &Settings, edition: UiEdition) -> Vec<(String, PathBuf, i64)> {
    let Some(dir) = WorldPicker::new(edition).folder(settings) else { return Vec::new() };
    let paths: Vec<PathBuf> = match edition {
        UiEdition::Java | UiEdition::Bedrock => std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect(),
        console => {
            let mut found = Vec::new();
            scan_console(&dir, console, &mut found);
            found
        }
    };
    let mut worlds: Vec<(String, PathBuf, i64)> = paths.iter().filter_map(|p| describe(p, edition)).map(|e| (e.name, e.path, e.last_played)).collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.2));
    worlds
}

/// Whether the file is a Minecraft package from an Xbox 360 (a `.bin` off a USB stick): read from its header
/// alone, since other games' packages can be huge.
fn minecraft_package(path: &Path) -> bool {
    let mut head = [0u8; 0x364];
    let read = std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head));
    read.is_ok() && mctk_console::is_package(&head) && head[0x360..] == 0x5841_11F7u32.to_be_bytes()
}

/// The picture inside an Xbox 360 package, as a file the list can draw (in the temporary folder, so that
/// listing worlds leaves them alone).
fn cached_picture(path: &Path) -> Option<PathBuf> {
    let mut head = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::open(path).ok()?, mctk_console::PACKAGE_HEADER as u64), &mut head).ok()?;
    picture_file(mctk_console::package_picture(&head)?, "png")
}

/// A picture held inside a save, as a file in the temporary folder that the list can draw.
fn picture_file(picture: &[u8], extension: &str) -> Option<PathBuf> {
    if picture.is_empty() {
        return None;
    }
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(picture, &mut hash);
    let folder = std::env::temp_dir().join("mctk-pictures");
    let file = folder.join(format!("{:016x}.{extension}", std::hash::Hasher::finish(&hash)));
    if !file.is_file() {
        std::fs::create_dir_all(&folder).ok()?;
        std::fs::write(&file, picture).ok()?;
    }
    Some(file)
}

/// Files from the top of a `.mcworld` (a zip), each None when it is not there.
fn mcworld_files<const N: usize>(path: &Path, names: [&str; N]) -> [Option<Vec<u8>>; N] {
    let mut zip = std::fs::File::open(path).ok().and_then(|f| zip::ZipArchive::new(f).ok());
    names.map(|name| {
        let mut file = zip.as_mut()?.by_name(name).ok()?;
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(&mut file, 16 << 20), &mut out).ok()?;
        Some(out)
    })
}

/// Whether a file found while scanning a console worlds folder is a save of that console.
fn console_candidate(path: &Path, edition: UiEdition) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match edition {
        UiEdition::Ps3 => name == "gamedata",
        UiEdition::Xbox360 => {
            if minecraft_package(path) {
                return true;
            }
            // savegame.dat: a length (of what follows it, or of the stream), 4 bytes, the
            // decompressed length (big-endian), then the stream. Checking the header skips other .dat files (level.dat, …).
            if ext != "dat" {
                return false;
            }
            let Ok(mut f) = std::fs::File::open(path) else {
                return false;
            };
            let mut h = [0u8; 12];
            if std::io::Read::read_exact(&mut f, &mut h).is_err() {
                return false;
            }
            let len = f.metadata().map_or(0, |m| m.len());
            let compressed = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
            let decompressed = u32::from_be_bytes([h[8], h[9], h[10], h[11]]) as u64;
            compressed > 0 && compressed + 4 <= len && decompressed >= compressed
        }
        _ => ext == "wii" || (ext == "ext" && !path.with_extension("wii").is_file()),
    }
}

/// Console saves under `dir` and its subfolders (a bounded walk).
fn scan_console(dir: &Path, edition: UiEdition, out: &mut Vec<PathBuf>) {
    let mut stack = vec![(dir.to_path_buf(), 0)];
    let mut visited = 0;
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > 20_000 {
                return;
            }
            let p = e.path();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() && depth < 8 {
                stack.push((p, depth + 1));
            } else if t.is_file() && console_candidate(&p, edition) {
                out.push(p);
            }
        }
    }
}

impl WorldPicker {
    /// Takes what was chosen with a Browse button.
    fn browsed_to(&mut self, picked: Option<PathBuf>, settings: &mut Settings) {
        let Some(p) = picked else { return };
        settings.visited(&p);
        match describe(&p, self.edition) {
            Some(e) => {
                self.browsed = Some(e);
                self.error = None;
            }
            None => self.error = Some(t!("world_picker.that_is_not_a_world", value = self.edition.label())),
        }
    }

    pub fn new(edition: UiEdition) -> Self {
        WorldPicker {
            browsing: None,
            edition,
            entries: Vec::new(),
            by_name: false,
            selected: None,
            browsed: None,
            error: None,
            ip: String::new(),
            ip_loaded: false,
            remote: Vec::new(),
            listing: None,
            fetching: None,
            place: 0,
        }
    }

    /// The places on the console that have worlds (a region's game and a player), as shown in the list.
    fn places(&self) -> Vec<String> {
        let mut v: Vec<String> = self.remote.iter().map(|r| format!("{} \u{b7} {}", r.region, crate::wiiu_ftp::user_label(&r.user))).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Looks at the Wii U at the address typed.
    fn connect(&mut self, ctx: &egui::Context) {
        let ip = self.ip.trim().to_string();
        self.error = None;
        self.listing = Some(Job::spawn("wii u list", ctx, move || crate::wiiu_ftp::list(&ip)));
    }

    /// A world on the console as a row; its path is not a file, but names it (`wiiu://user/id`).
    fn remote_entry(rs: &crate::wiiu_ftp::RemoteSave) -> Entry {
        Entry {
            name: rs.name.clone(),
            path: PathBuf::from(format!("wiiu://{}/{}", rs.user, rs.id)),
            last_played: crate::wiiu_ftp::id_time(&rs.id),
            icon: picture_file(&rs.thumbnail, "png"),
            folder: String::new(),
            detail: format!("{:.1} MB \u{b7} {} \u{b7} {}", rs.size as f64 / 1_000_000.0, rs.region, crate::wiiu_ftp::user_label(&rs.user)),
            tag: "WII U",
        }
    }

    /// Starts copying the console's world named by `path`, to open when done. False when `path` is not one.
    fn fetch(&mut self, ctx: &egui::Context, path: &Path) -> bool {
        let text = path.to_string_lossy();
        let Some(save) = self.remote.iter().find(|r| text == format!("wiiu://{}/{}", r.user, r.id)).cloned() else { return false };
        let ip = self.ip.trim().to_string();
        let into = std::env::temp_dir().join("mctk-wiiu").join(&save.id);
        self.error = None;
        self.fetching = Some(Job::spawn("wii u copy", ctx, move || crate::wiiu_ftp::download(&ip, &save, &into)));
        true
    }

    fn folder(&self, settings: &Settings) -> Option<PathBuf> {
        let f = match self.edition {
            UiEdition::Java => &settings.java_worlds,
            UiEdition::Bedrock => &settings.bedrock_worlds,
            UiEdition::WiiU => &settings.wiiu_worlds,
            UiEdition::Xbox360 => &settings.xbox_worlds,
            UiEdition::Ps3 => &settings.ps3_worlds,
        };
        (!f.is_empty()).then(|| PathBuf::from(f))
    }

    pub fn refresh(&mut self, ctx: &egui::Context, settings: &Settings) {
        self.entries.clear();
        self.selected = None;
        let _ = ctx;
        if let Some(dir) = self.folder(settings) {
            let paths: Vec<PathBuf> = match self.edition {
                UiEdition::Java | UiEdition::Bedrock => std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .collect(),
                console => {
                    let mut v = Vec::new();
                    scan_console(&dir, console, &mut v);
                    v
                }
            };
            self.entries
                .extend(paths.iter().filter_map(|p| describe(p, self.edition)));
        }
        let places = self.places();
        let want = self.place.checked_sub(1).and_then(|i| places.get(i)).cloned();
        self.entries.extend(
            self.remote
                .iter()
                .filter(|r| want.as_ref().is_none_or(|w| *w == format!("{} \u{b7} {}", r.region, crate::wiiu_ftp::user_label(&r.user))))
                .map(Self::remote_entry),
        );
        self.sort();
    }

    fn sort(&mut self) {
        if self.by_name {
            self.entries.sort_by_key(|e| e.name.to_lowercase());
        } else {
            self.entries
                .sort_by_key(|e| std::cmp::Reverse(e.last_played));
        }
    }

    fn row(ui: &mut egui::Ui, e: &Entry, selected: bool, height: f32) -> egui::Response {
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 0.0, Color32::from_rgb(0x26, 0x3A, 0x55));
        } else if resp.hovered() {
            p.rect_filled(rect, 0.0, theme::button());
        }
        let icon = Rect::from_min_size(rect.min + vec2(8.0, 6.0), Vec2::splat(height - 12.0));
        if !e
            .icon
            .as_deref()
            .is_some_and(|i| icons::file_image(p, icon, i))
            // The game's picture for worlds without an image.
            && !icons::pack_file(crate::resource_pack::WORLD_ICON).is_some_and(|i| icons::file_image(p, icon, &i))
        {
            p.rect_filled(icon, theme::radius(3), theme::chip());
        }
        let x = icon.right() + 14.0;
        let name = p.layout_no_wrap(e.name.clone(), theme::bold(15.0), theme::text());
        let name_width = name.size().x;
        p.galley(pos2(x, rect.center().y - 9.0 - name.size().y / 2.0), name, theme::text());
        // Which kind of file or folder the world is, between its name and its folder.
        let mut after = x + name_width + 6.0;
        if !e.tag.is_empty() {
            let label = p.layout_no_wrap(e.tag.to_string(), theme::bold(11.0), theme::text_dim());
            let chip = Rect::from_min_size(pos2(after + 2.0, rect.center().y - 17.0), label.size() + vec2(10.0, 3.0));
            after = chip.right() + 8.0;
            p.rect_filled(chip, theme::radius(3), theme::chip());
            p.galley(chip.center() - label.size() / 2.0, label, theme::text_dim());
        }
        // The folder, after the name (console worlds have none to show).
        if !e.folder.is_empty() {
            p.text(
                pos2(after, rect.center().y - 9.0),
                Align2::LEFT_CENTER,
                format!("- {}", e.folder),
                theme::regular(14.0),
                theme::text_dim(),
            );
        }
        let when = last_played_text(e.last_played);
        if !when.is_empty() {
            p.text(
                pos2(rect.right() - 12.0, rect.center().y + 11.0),
                Align2::RIGHT_CENTER,
                when,
                theme::regular(12.5),
                theme::text_muted(),
            );
        }
        // Java and Bedrock worlds show their game mode and difficulty; a console save has only a
        // path to show.
        if !e.detail.is_empty() {
            p.text(
                pos2(x, rect.center().y + 11.0),
                Align2::LEFT_CENTER,
                &e.detail,
                theme::regular(14.0),
                theme::text_muted(),
            );
            return resp;
        }
        let path = e.path.display().to_string().replace('\\', "/");
        let short = if path.chars().count() > 40 {
            let tail: String = path
                .chars()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("{}...{}", path.chars().take(17).collect::<String>(), tail)
        } else {
            path
        };
        p.text(
            pos2(x, rect.center().y + 11.0),
            Align2::LEFT_CENTER,
            short,
            theme::regular(12.5),
            theme::text_muted(),
        );
        resp
    }

    /// The chosen world under the list: its picture, name and path, as one card that lights up
    /// under the pointer. Clicking it shows the world in the file explorer.
    fn footer(ui: &mut egui::Ui, e: &Entry, height: f32) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let resp = resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t!("world_picker.show_in_the_file_explorer"));
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, 0.0, theme::button());
        }
        let icon = Rect::from_min_size(rect.min + vec2(8.0, 6.0), Vec2::splat(height - 12.0));
        draw_picture(p, icon, e);
        let x = icon.right() + 14.0;
        p.text(
            pos2(x, rect.center().y - 9.0),
            Align2::LEFT_CENTER,
            &e.name,
            theme::bold(15.0),
            theme::text(),
        );
        p.text(
            pos2(x, rect.center().y + 11.0),
            Align2::LEFT_CENTER,
            short_path(&e.path),
            theme::regular(12.5),
            theme::text_muted(),
        );
        if resp.clicked() {
            show_in_explorer(&e.path);
        }
    }
    /// Draws the dialog; returns what the user did this frame.
    pub fn show(&mut self, ctx: &egui::Context, settings: &mut Settings) -> Picked {
        let mut result = Picked::Nothing;
        let mut want: Option<PathBuf> = None;
        let mut copied: Option<PathBuf> = None;
        if self.edition == UiEdition::WiiU {
            if !self.ip_loaded {
                self.ip_loaded = true;
                self.ip = settings.wiiu_ip.clone();
                if !self.ip.trim().is_empty() {
                    self.connect(ctx);
                }
            }
            if let Some(r) = self.listing.as_ref().and_then(Job::take) {
                self.listing = None;
                match r {
                    Ok(saves) => {
                        self.remote = saves;
                        self.refresh(ctx, settings);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            if let Some(r) = self.fetching.as_ref().and_then(Job::take) {
                self.fetching = None;
                match r {
                    Ok(path) => copied = Some(path),
                    Err(e) => self.error = Some(e),
                }
            }
        }
        let size = vec2(520.0, 650.0f32.min(ctx.screen_rect().height() - 40.0));
        let modal = crate::motion::modal(ctx, egui::Id::new("world-picker")).frame(
            egui::Frame::new()
                .fill(theme::card())
                .stroke(Stroke::new(1.0_f32, theme::border()))
                .corner_radius(theme::radius(6)),
        );
        let response = modal.show(ctx, |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            // Title bar.
            let (bar, _) = ui.allocate_exact_size(vec2(size.x, 38.0), Sense::hover());
            ui.painter().text(
                bar.left_center() + vec2(16.0, 0.0),
                Align2::LEFT_CENTER,
                t!("world_picker.open_a_world", value = self.edition.label()),
                theme::regular(16.0),
                theme::text(),
            );
            // The small X of the tabs and the messages: it lights up under the pointer.
            let close = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
            let cr = crate::editor::close_button(ui, close, egui::Id::new("picker-close"));
            if cr.clicked() {
                result = Picked::Cancelled;
            }
            // Sort / folder / refresh row.
            ui.horizontal(|ui| {
                ui.add_space(30.0);
                ui.label(egui::RichText::new(t!("world_picker.sort_by")).color(theme::text()));
                let mut sort = self.by_name as usize;
                if widgets::segmented(ui, &mut sort, &[t!("world_picker.last_played"), t!("common.name")], 0.0, true) {
                    self.by_name = sort == 1;
                    self.sort();
                }
                // Chooses the folder whose worlds are listed.
                let folder = self.folder(settings);
                let resp = widgets::button(ui, Some(Icon::Folder), t!("world_picker.world_folder"), 0.0, true);
                let resp = match &folder {
                    Some(f) => resp.on_hover_text(f.display().to_string()),
                    None => resp,
                };
                if resp.clicked() {
                    let mut d = rfd::FileDialog::new().set_title(t!("world_picker.select_worlds_folder", value = self.edition.label()));
                    if let Some(f) = folder.as_ref().filter(|f| f.is_dir()) {
                        d = d.set_directory(f);
                    }
                    if let Some(mut f) = d.pick_folder() {
                        // Picking the game's own folder means the worlds inside it.
                        let inside = match self.edition {
                            UiEdition::Java => Some("saves"),
                            UiEdition::Bedrock => Some("minecraftWorlds"),
                            _ => None,
                        };
                        if let Some(worlds) = inside.map(|name| f.join(name)).filter(|p| p.is_dir()) {
                            f = worlds;
                        }
                        let f = f.display().to_string();
                        match self.edition {
                            UiEdition::Java => settings.java_worlds = f,
                            UiEdition::Bedrock => settings.bedrock_worlds = f,
                            UiEdition::Xbox360 => settings.xbox_worlds = f,
                            UiEdition::Ps3 => settings.ps3_worlds = f,
                            UiEdition::WiiU => settings.wiiu_worlds = f,
                        }
                        settings.save();
                        self.refresh(ctx, settings);
                    }
                }
                if widgets::button(ui, Some(Icon::Refresh), t!("world_picker.refresh"), 0.0, true).clicked() {
                    self.refresh(ctx, settings);
                }
            });
            if self.edition == UiEdition::WiiU {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    ui.label(egui::RichText::new(t!("wiiu_ftp.address")).color(theme::text()));
                    let field = ui.add(egui::TextEdit::singleline(&mut self.ip).desired_width(112.0).hint_text("192.168.1.50"));
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let idle = self.listing.is_none();
                    if (widgets::button(ui, Some(Icon::Refresh), t!("wiiu_ftp.connect"), 0.0, idle).clicked() || (enter && idle)) && !self.ip.trim().is_empty() {
                        settings.wiiu_ip = self.ip.trim().to_string();
                        settings.save();
                        self.connect(ctx);
                    }
                    if !idle {
                        ui.label(egui::RichText::new(t!("wiiu_ftp.looking")).color(theme::text_dim()));
                    } else if !self.remote.is_empty() {
                        // Which player's (and which region's game) worlds are listed.
                        let places = self.places();
                        let mut labels: Vec<&str> = vec![t!("wiiu_ftp.all_players")];
                        labels.extend(places.iter().map(String::as_str));
                        if let Some(i) = widgets::choice_wide(ui, "wiiu-place", self.place.min(labels.len() - 1), &labels, 170.0) {
                            self.place = i;
                            self.refresh(ctx, settings);
                        }
                    }
                });
            }
            ui.add_space(6.0);
            let list_h = size.y - 38.0 - 44.0 - 108.0 - 86.0 - if self.edition == UiEdition::WiiU { 34.0 } else { 0.0 };
            egui::Frame::new()
                .fill(theme::bg())
                .stroke(Stroke::new(1.0_f32, theme::border()))
                .inner_margin(egui::Margin::same(1))
                .show(ui, |ui| {
                    ui.set_height(list_h);
                    ui.set_width(size.x - 10.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            if self.entries.is_empty() {
                                ui.add_space(list_h / 2.0 - 10.0);
                                ui.vertical_centered(|ui| {
                                    let console = self.edition.world() == Edition::Console;
                                    let text = match (console, self.folder(settings)) {
                                        (true, None) => {
                                            t!("world_picker.choose_a_world_folder_to_list_its_saves")
                                        }
                                        (true, Some(_)) => {
                                            t!("world_picker.no_saves_found_in_the_world_folder_or_its")
                                        }
                                        _ => t!("world_picker.no_worlds_found_in_the_configured_folder"),
                                    };
                                    ui.label(egui::RichText::new(text).color(theme::text_dim()));
                                });
                            }
                            for i in 0..self.entries.len() {
                                let resp = Self::row(
                                    ui,
                                    &self.entries[i],
                                    self.selected == Some(i) && self.browsed.is_none(),
                                    64.0,
                                );
                                if resp.clicked() {
                                    self.selected = Some(i);
                                    self.browsed = None;
                                }
                                if resp.double_clicked() {
                                    want = Some(self.entries[i].path.clone());
                                }
                            }
                        });
                });
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(t!("world_picker.or")).size(15.0));
                ui.add_space(8.0);
                // Java worlds are folders, Bedrock worlds folders or .mcworld files, and
                // console saves single files; each dialog only offers that kind.
                let mut ask: Option<Ask> = None;
                // One file window at a time: a click while one is still coming up is not a
                // second window, whose opening would look like the choice being ignored.
                let free = self.browsing.is_none();
                let label = self.edition.label();
                let button = |ui: &mut egui::Ui, icon, text| widgets::button(ui, Some(icon), text, 200.0, free).clicked();
                match self.edition {
                    UiEdition::Java => {
                        if button(ui, Icon::Folder, t!("world_picker.browse_for_a_world")) {
                            ask = Some(Ask::folder(t!("world_picker.select_java_world_folder")));
                        }
                    }
                    UiEdition::Bedrock => {
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 416.0) / 2.0);
                            if button(ui, Icon::Folder, t!("world_picker.browse_for_a_folder")) {
                                ask = Some(Ask::folder(t!("world_picker.select_bedrock_world_folder")));
                            }
                            ui.add_space(8.0);
                            if button(ui, Icon::File, t!("world_picker.browse_for_a_world_file")) {
                                ask = Some(Ask::file(t!("world_picker.select_bedrock_world_file"), t!("world_picker.bedrock_world_mcworld"), &["mcworld"]));
                            }
                        });
                    }
                    console => {
                        if button(ui, Icon::File, t!("world_picker.browse_for_a_world")) {
                            let (name, exts): (&str, &[&str]) = match console {
                                UiEdition::Xbox360 => {
                                    (t!("world_picker.xbox_360_save_dat_bin"), &["dat", "bin"])
                                }
                                // rfd 0.15.3 (pinned) writes each extension as "*.{ext}" into
                                // a ';'-separated Windows pattern, so this yields
                                // "*.GAMEDATA;GAMEDATA": the exact, extension-less file name.
                                UiEdition::Ps3 => {
                                    (t!("world_picker.playstation_3_save_data_gamedata"), &["GAMEDATA;GAMEDATA"])
                                }
                                _ => (t!("world_picker.wii_u_save_ext_wii"), &["ext", "wii"]),
                            };
                            ask = Some(Ask::file(&t!("world_picker.select_world_file", label = label), name, exts));
                        }
                    }
                }
                if let Some(ask) = ask {
                    let start = settings.remember_dirs.then(|| settings.last_dir.clone()).flatten().filter(|p| p.is_dir());
                    // (macOS only allows a file window from the main thread.)
                    if cfg!(target_os = "macos") {
                        self.browsed_to(ask.run(start), settings);
                    } else {
                        self.browsing = Some(Job::spawn(t!("world_picker.file_window"), ctx, move || Ok(ask.run(start))));
                    }
                }
                if let Some(picked) = self.browsing.as_ref().and_then(Job::take) {
                    self.browsing = None;
                    self.browsed_to(picked.ok().flatten(), settings);
                }
                if self.fetching.is_some() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(t!("wiiu_ftp.copying")).color(theme::text_dim()));
                }
                if let Some(e) = &self.error {
                    ui.add_space(4.0);
                    ui.colored_label(theme::RED, e);
                }
            });
            // Footer with the selection.
            let footer = Rect::from_min_max(
                pos2(ui.min_rect().left(), ui.max_rect().bottom() - 84.0),
                ui.max_rect().right_bottom(),
            );
            ui.painter().line_segment(
                [footer.left_top(), footer.right_top()],
                Stroke::new(1.0_f32, theme::border()),
            );
            let chosen = self
                .browsed
                .as_ref()
                .or_else(|| self.selected.and_then(|i| self.entries.get(i)));
            if let Some(e) = chosen {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    footer.min + vec2(0.0, 6.0),
                    vec2(footer.width() - 180.0, 72.0),
                )));
                Self::footer(&mut child, e, 72.0);
            }
            let br = Rect::from_min_size(
                pos2(footer.right() - 160.0, footer.top() + 16.0),
                vec2(148.0, 50.0),
            );
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(br));
            if widgets::primary(&mut child, t!("world_picker.open_world"), br.size(), chosen.is_some()).clicked() {
                if let Some(e) = chosen {
                    want = Some(e.path.clone());
                }
            }
            ui.painter().rect_stroke(
                ui.max_rect(),
                theme::radius(6),
                Stroke::new(1.0_f32, theme::border()),
                StrokeKind::Inside,
            );
        });
        if let Some(path) = want
            && !self.fetch(ctx, &path)
        {
            result = Picked::Open(path);
        }
        if let Some(path) = copied {
            result = Picked::Open(path);
        }
        if response.should_close() && matches!(result, Picked::Nothing) {
            result = Picked::Cancelled;
        }
        // An Xbox 360 package is not opened itself: its savegame.dat is unpacked to the temporary
        // folder, and that is the world. Nothing is written beside the package until a save.
        if let Picked::Open(path) = &result
            && minecraft_package(path)
        {
            match mctk_console::extract_savegame(path) {
                Ok(save) => result = Picked::Open(save),
                Err(e) => {
                    self.error = Some(e.to_string());
                    result = Picked::Nothing;
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Bedrock world whose save was cut off has its database under another name: it is still a world to pick, and to open.
    #[test]
    fn a_world_whose_database_was_left_aside_is_still_one() {
        let dir = std::env::temp_dir().join(format!("mctk-left-aside-{}", std::process::id()));
        for name in ["db", "db_mctk_old", "db_mctk_new", "other"] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join("level.dat"), b"x").unwrap();
            let bedrock = name != "other";
            assert_eq!(describe(&dir, UiEdition::Bedrock).is_some(), bedrock, "{name}");
            assert_eq!(mctk_world::detect(&dir) == Some(mctk_world::Edition::Bedrock), bedrock, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
