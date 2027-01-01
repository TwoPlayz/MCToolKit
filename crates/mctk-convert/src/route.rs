//! Every conversion the app offers, from any edition to any other, shared by the app's Converter and the `mctk` command
//! line so that both write the same worlds. Where no converter goes straight between two, the world passes through a
//! temporary Java world.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use mctk_registry::Registry;
use mctk_replace::{Plan, ReplacementMap};

use crate::{ConvertOptions, Progress};

/// A world's edition: what it is read as or written as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Java,
    Bedrock,
    Xbox360,
    Ps3,
    WiiU,
}

impl Edition {
    pub fn is_console(self) -> bool {
        !matches!(self, Edition::Java | Edition::Bedrock)
    }
}
/// The app's logo on a dark card of this size, as an 8-bit RGB PNG (what the converter writes for
/// thumbnails).
pub fn default_png(width: u32, height: u32) -> Vec<u8> {
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    let mut canvas = RgbaImage::from_pixel(width, height, Rgba([29, 33, 40, 255]));
    if let Ok(logo) = image::load_from_memory_with_format(include_bytes!("../../mctk-gui/assets/logo.png"), ImageFormat::Png) {
        let logo = logo.to_rgba8();
        let room = width.min(height) as f32 * 0.82;
        let scale = (room / logo.width() as f32).min(room / logo.height() as f32);
        let (w, h) = (((logo.width() as f32 * scale) as u32).max(1), ((logo.height() as f32 * scale) as u32).max(1));
        let small = image::imageops::resize(&logo, w, h, image::imageops::FilterType::Lanczos3);
        image::imageops::overlay(&mut canvas, &small, i64::from((width - w) / 2), i64::from((height - h) / 2));
    }
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = DynamicImage::ImageRgba8(canvas).to_rgb8().write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

/// The icon of a PlayStation 3 save when none is picked: 320x176, the size of the console's own.
pub fn default_ps3_icon() -> Vec<u8> {
    default_png(320, 176)
}

/// The picture a converted world carries in a console save (its thumbnail), 64x64 RGB: MCToolKit's logo, whatever
/// the source's own picture was, so a converted world is told apart in the game's menu.
pub fn world_thumbnail(_world: &Path) -> Vec<u8> {
    default_png(64, 64)
}

/// Gives a Java world MCToolKit's logo as its `icon.png`: always when the world changed edition, else only when
/// it has none.
fn put_icon(world: &Path, replace: bool) {
    let file = world.join("icon.png");
    if world.is_dir() && (replace || !file.exists()) {
        let _ = std::fs::write(file, default_png(64, 64));
    }
}

/// MCToolKit's logo as the picture of a Java (`icon.png`) or Bedrock (`world_icon.jpeg`) world, replacing the one it has:
/// what saving an edited world does, so that the world is known to have been through MCToolKit. One of its own is given to `keep`
/// first, and stays when that fails.
pub fn put_logo(world: &Path, bedrock: bool, keep: impl FnOnce(&Path) -> std::io::Result<()>) {
    let (name, logo) = if bedrock { ("world_icon.jpeg", bedrock_logo()) } else { ("icon.png", Some(default_png(64, 64))) };
    let (Some(logo), true) = (logo, world.is_dir()) else { return };
    let file = world.join(name);
    match std::fs::read(&file) {
        Ok(was) if was == logo => return,
        Ok(_) if keep(&file).is_err() => return,
        _ => {}
    }
    let _ = std::fs::write(file, logo);
}

/// The same for a PlayStation 3 save folder: its menu icon (`ICON0.PNG`) and thumbnail (`THUMB`) are written again as
/// the logo, and what they were is kept beside them. The caller signs the folder afterwards, which records them.
pub fn put_ps3_logos(folder: &Path) -> Result<(), String> {
    let find = |name: &str| std::fs::read_dir(folder).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)).map(|e| e.path()));
    for (name, png) in [("ICON0.PNG", default_ps3_icon()), ("THUMB", default_png(64, 64))] {
        // (The other files' backup is of no use without these: METADATA says how long THUMB is.)
        if let Some(file) = find(name).filter(|f| std::fs::read(f).map_or(true, |was| was != png)) {
            mctk_console::back_up_file(&file).and_then(|()| std::fs::write(file, png)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The logo as a Bedrock world's picture is, in the 16:9 the game shows.
fn bedrock_logo() -> Option<Vec<u8>> {
    use image::{DynamicImage, ImageFormat};
    let png = image::load_from_memory(&default_png(640, 360)).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(png.to_rgb8()).write_to(&mut out, ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
}

/// The same for a Bedrock world: `world_icon.jpeg`.
fn put_bedrock_icon(world: &Path, replace: bool) {
    let file = world.join("world_icon.jpeg");
    if world.is_dir() && (replace || !file.exists()) {
        if let Some(logo) = bedrock_logo() {
            let _ = std::fs::write(file, logo);
        }
    }
}
/// The name a world gives itself: the `LevelName` of a Java world, the `levelname.txt` of a Bedrock one, the
/// sub-title of a PS3 save folder. `None` when it has none (the caller falls back to [`world_name`]).
pub fn world_title(world: &Path) -> Option<String> {
    let clean = |s: String| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    if let Ok((_, level)) = mctk_nbt::read_file(world.join("level.dat"), mctk_nbt::Flavor::Java)
        && let Some(name) = level.tag.get("Data").and_then(|d| d.get("LevelName")).and_then(mctk_nbt::Tag::as_str)
        && let Some(name) = clean(name.to_string())
    {
        return Some(name);
    }
    if let Some(name) = std::fs::read_to_string(world.join("levelname.txt")).ok().and_then(clean) {
        return Some(name);
    }
    if world.is_file() {
        // A console save keeps its name outside the save: in the Wii U companion, or the Xbox 360 package.
        if let Some(name) = mctk_console::read_wiiu_ext(world).and_then(|e| clean(e.name)) {
            return Some(name);
        }
        let head = |p: &Path| -> Option<Vec<u8>> {
            let mut b = vec![0u8; 0x500];
            let n = std::io::Read::read(&mut std::fs::File::open(p).ok()?, &mut b).ok()?;
            b.truncate(n);
            mctk_console::is_package(&b).then_some(b)
        };
        let package = head(world).or_else(|| mctk_console::package_of(world).and_then(|p| head(&p)));
        if let Some(name) = package.and_then(|b| mctk_console::package_name(&b)).and_then(clean) {
            return Some(name);
        }
    }
    let folder = if world.is_file() { world.parent()? } else { world };
    mctk_console::read_sfo_title(&read_case_insensitive(folder, "PARAM.SFO")?).and_then(clean)
}

/// A file of a genuine save folder, whose names are not consistently cased (`ICON0.PNG`).
pub fn read_case_insensitive(dir: &Path, name: &str) -> Option<Vec<u8>> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .and_then(|e| std::fs::read(e.path()).ok())
}

/// A time as the console names its saves: UTC, `YYMMDDHHMMSS`.
pub fn utc_stamp(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{:02}{:02}{:02}{:02}{:02}{:02}", year.rem_euclid(100), month, day, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// What a world is called: the folder for Java and Bedrock worlds (`.mcworld` files without
/// the extension), and for the console saves whose file is named alike in every save (a PS3
/// `GAMEDATA`, an Xbox 360 `savegame.dat`) the folder the file sits in.
pub fn world_name(path: &Path) -> String {
    let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let alike = file == "GAMEDATA" || file.eq_ignore_ascii_case("savegame.dat");
    let named = if alike && path.is_file() {
        path.parent().and_then(|p| p.file_name())
    } else if path.is_file() {
        path.file_stem()
    } else {
        path.file_name()
    };
    named
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Converted World".into())
}

/// What the world is called to people: the name it gives itself, else [`world_name`].
pub fn display_name(path: &Path) -> String {
    world_title(path).unwrap_or_else(|| world_name(path))
}

/// The name in a console companion for the world made from `src` into `target`: the source's own name, else the
/// name of the folder it is made in.
fn out_name(src: &Path, target: &Path) -> String {
    world_title(src).unwrap_or_else(|| target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "World".into()))
}

/// Converts `src` to `out_ed`, going through a temporary Java world (in the newest version, next to
/// the output) wherever no converter goes straight there: a console save or a Bedrock world to an
/// older Java version, a console save to Bedrock, a Bedrock world to a Bedrock world. The user
/// picks the edition and version; the steps in between are not their business.
#[allow(clippy::too_many_arguments)]
pub fn route(
    ed: Edition,
    out_ed: Edition,
    src: &Path,
    target: &Path,
    java_version: &str,
    bedrock_version: &str,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    accounts: Option<&Path>,
    p: &Progress,
) -> Result<String, String> {
    let newest = mctk_registry::builtin::java_versions()[0];
    let none = ReplacementMap::default();
    // What the first leg's output is passed on with: the offset was applied there already.
    let pass = ConvertOptions { offset: (0, 0), ..options.clone() };
    let stage = between(target);
    let console = !matches!(ed, Edition::Java | Edition::Bedrock);
    let result = (|| -> Result<String, String> {
        // A console save as the output: a Java world in the newest version first, then the
        // console writer. The file is named as the game names it.
        if let Edition::Xbox360 | Edition::Ps3 | Edition::WiiU = out_ed {
            // The same console with nothing asked to change: the save is already in the latest game's
            // format, so it is copied, and nothing is lost on a way through Java.
            if ed == out_ed && replacements.is_empty() && changes_nothing(options) {
                return copy_console_save(src, target, out_ed, p);
            }
            // Another console with nothing asked to change: the world is the same there, so it moves straight
            // across.
            if console && replacements.is_empty() && changes_nothing(options) {
                return move_console_save(src, target, out_ed, accounts, p);
            }
            let platform = match out_ed {
                Edition::Xbox360 => mctk_console::Platform::Xbox360,
                Edition::WiiU => mctk_console::Platform::WiiU,
                _ => mctk_console::Platform::Ps3,
            };
            let reg = mctk_registry::builtin::java(newest).ok_or("unknown Java version")?;
            let mut last = match ed {
                Edition::Java => {
                    java_to_java_job(src, &stage, newest, replacements, options, p)?;
                    options.clone()
                }
                // Straight across, below.
                Edition::Bedrock => options.clone(),
                _ => {
                    let save = mctk_console::ConsoleSave::open(src).map_err(|e| e.to_string())?;
                    crate::console_to_modern(&save, &stage, &reg, options, p).map_err(|e| e.to_string())?;
                    pass.clone()
                }
            };
            last.console_accounts = accounts.map(Path::to_path_buf);
            // A Java world's choices were applied on the way to the Java stage; a Bedrock world's
            // were made against that stage, so the console writer applies them.
            let choices = if ed == Edition::Bedrock { replacements } else { &none };
            std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
            let file = target.join(match out_ed {
                Edition::Xbox360 => "savegame.dat".to_string(),
                Edition::WiiU => format!("{}.wii", target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "World".into())),
                _ => "GAMEDATA".to_string(),
            });
            let report = if ed == Edition::Bedrock {
                let report = crate::bedrock_to_console(src, &stage, &file, platform, choices, &last, p).map_err(|e| e.to_string())?;
                console_report_text(&report)
            } else {
                java_to_console_job(&stage, &file, platform, choices, &last, p)?
            };
            if out_ed == Edition::WiiU {
                // The Wii U companion: the world's name and a 64x64 thumbnail (MCToolKit's logo for a Java or Bedrock world),
                // beside the save (`<name>.wii` gets `<name>.ext`).
                let name = out_name(src, target);
                mctk_console::write_wiiu_ext(&file, &name, &world_thumbnail(src)).map_err(|e| e.to_string())?;
            }
            return Ok(report);
        }
        match (ed, out_ed) {
            (Edition::Java, Edition::Java) => java_to_java_job(src, target, java_version, replacements, options, p),
            (Edition::Java, Edition::Bedrock) => java_to_bedrock_job(src, target, bedrock_version, replacements, options, p),
            (Edition::Bedrock, Edition::Java) if java_version == newest => bedrock_to_java_job(src, target, replacements, options, p),
            (Edition::Bedrock, Edition::Java) => {
                bedrock_to_java_job(src, &stage, replacements, options, p)?;
                java_to_java_job(&stage, target, java_version, &none, &pass, p)
            }
            // Moving the center, or raising a deep world, means shifting every coordinate the world holds, which
            // is done on the way through Java; everything else is done in Bedrock itself.
            (Edition::Bedrock, Edition::Bedrock) if options.offset != (0, 0) || options.depth == crate::depth::DepthMode::Raise => {
                bedrock_to_java_job(src, &stage, &none, options, p)?;
                java_to_bedrock_job(&stage, target, bedrock_version, replacements, &pass, p)
            }
            (Edition::Bedrock, Edition::Bedrock) => bedrock_to_bedrock_job(src, target, bedrock_version, replacements, options, p),
            (_, Edition::Java | Edition::Bedrock) if console => {
                let save = mctk_console::ConsoleSave::open(src).map_err(|e| e.to_string())?;
                let reg = mctk_registry::builtin::java(newest).ok_or("unknown Java version")?;
                // A console world to the newest Java is the first leg alone.
                let first = if out_ed == Edition::Java && java_version == newest { target } else { &stage };
                let r = crate::console_to_modern(&save, first, &reg, options, p).map_err(|e| e.to_string())?;
                let mut text = r.chunks.to_string();
                if r.players > 0 {
                    text += &format!("\n{} player(s) carried over", r.players);
                }
                if r.maps > 0 {
                    text += &format!("\n{} map(s) carried over", r.maps);
                }
                let mut notes: Vec<_> = r.notes.0.iter().collect();
                notes.sort_by(|a, b| b.1.cmp(a.1));
                for (what, n) in notes.iter().take(4) {
                    text += &format!("\n{n}\u{00D7} {what}");
                }
                match out_ed {
                    Edition::Bedrock => java_to_bedrock_job(&stage, target, bedrock_version, &none, &pass, p),
                    _ if java_version == newest => Ok(text),
                    _ => java_to_java_job(&stage, target, java_version, &none, &pass, p),
                }
            }
            _ => Err("this conversion is not available".into()),
        }
    })();
    // A converted Java or Bedrock world shows MCToolKit's logo; one only moved to another version of the same edition
    // keeps its own picture.
    if result.is_ok() {
        // (The converters write the world's data, not its picture: a same-edition world brings its own along.)
        let keep = |name: &str| {
            let (from, to) = (src.join(name), target.join(name));
            if ed == out_ed && from.is_file() && !to.exists() {
                let _ = std::fs::copy(from, to);
            }
        };
        match out_ed {
            Edition::Java => {
                keep("icon.png");
                put_icon(target, ed != Edition::Java);
            }
            Edition::Bedrock => {
                keep("world_icon.jpeg");
                put_bedrock_icon(target, ed != Edition::Bedrock);
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Where the world in between is put: beside the one that is made of it, by that one's whole name. (Of two that are made at the same time,
/// the names may differ only after the last dot, as "World 1.12.2" and "World 1.12.1" do.)
fn between(target: &Path) -> PathBuf {
    target.with_file_name(format!("{}.java-stage", target.file_name().unwrap_or_default().to_string_lossy()))
}

/// Whether a conversion was asked to leave anything out, move or change anything.
fn changes_nothing(o: &ConvertOptions) -> bool {
    o.overworld && o.nether && o.the_end && o.tile_entities && o.entities && o.game_mode.is_none() && o.difficulty.is_none() && o.offset == (0, 0)
}

/// A console save as a save of the same console: its file as it is. The result is the chunk count, then what
/// was done.
fn copy_console_save(src: &Path, target: &Path, edition: Edition, p: &Progress) -> Result<String, String> {
    let save = mctk_console::ConsoleSave::open(src).map_err(|e| e.to_string())?;
    let chunks: usize = save.archive.regions().iter().filter_map(|r| mctk_console::ConsoleRegion::parse(r.3.data.clone()).ok()).map(|r| r.chunks().count()).sum();
    p.chunks_total.fetch_add(chunks, Ordering::Relaxed);
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let name = out_name(src, target);
    let file = console_file(target, edition);
    // (Opened from a `.bin` or a save folder, the source is the save file inside.)
    std::fs::copy(&save.source, &file).map_err(|e| e.to_string())?;
    if edition == Edition::WiiU {
        let companion = save.source.with_extension("ext");
        if companion.is_file() {
            std::fs::copy(companion, file.with_extension("ext")).map_err(|e| e.to_string())?;
        } else {
            mctk_console::write_wiiu_ext(&file, &name, &default_png(64, 64)).map_err(|e| e.to_string())?;
        }
    }
    p.chunks_done.fetch_add(chunks, Ordering::Relaxed);
    Ok(format!("{chunks}\nSame console, nothing to change: the save was copied whole"))
}

/// The file a console save of this edition is, in `target`.
fn console_file(target: &Path, edition: Edition) -> PathBuf {
    target.join(match edition {
        Edition::Xbox360 => "savegame.dat".to_string(),
        Edition::WiiU => format!("{}.wii", target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "World".into())),
        _ => "GAMEDATA".to_string(),
    })
}

/// A console save as a save of another console. The result is the chunk count, then what changed.
fn move_console_save(src: &Path, target: &Path, edition: Edition, accounts: Option<&Path>, p: &Progress) -> Result<String, String> {
    let platform = match edition {
        Edition::Xbox360 => mctk_console::Platform::Xbox360,
        Edition::WiiU => mctk_console::Platform::WiiU,
        _ => mctk_console::Platform::Ps3,
    };
    let save = mctk_console::ConsoleSave::open(src).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let file = console_file(target, edition);
    let moved = crate::console_to_console(&save, &file, platform, accounts, p).map_err(|e| e.to_string())?;
    if edition == Edition::WiiU {
        let name = out_name(src, target);
        mctk_console::write_wiiu_ext(&file, &name, &world_thumbnail(src)).map_err(|e| e.to_string())?;
    }
    let mut text = moved.chunks.to_string();
    if moved.players > 0 {
        text += &format!("\n{} player(s) carried over", moved.players);
    }
    for (what, n) in &moved.notes.0 {
        text += &format!("\n{n}\u{00D7} {what}");
    }
    Ok(text)
}

/// Writes a Java world as a console save. The result is the chunk count on the first line, then a
/// line for each kind of thing that changed or was left out.
pub fn java_to_console_job(
    src: &Path,
    file: &Path,
    platform: mctk_console::Platform,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<String, String> {
    let report = crate::java_to_console(src, file, platform, replacements, options, progress).map_err(|e| e.to_string())?;
    Ok(console_report_text(&report))
}

/// The chunk count on the first line, then a line for each kind of thing that changed or was left out.
fn console_report_text(report: &crate::ConsoleReport) -> String {
    let mut text = report.chunks.to_string();
    // What happened to the player is always said, however long the list of blocks is.
    for warning in &report.warnings {
        text += &format!("\n{warning}");
    }
    let mut lines: Vec<(u64, String)> = Vec::new();
    for (what, (to, n)) in &report.replaced {
        lines.push((*n, format!("{} blocks replaced: {what} -> {to}", fmt_int(*n as usize))));
    }
    if report.outside > 0 {
        lines.push((report.outside, format!("{} chunks outside the largest console world (320 chunks across) left out", report.outside)));
    }
    for (what, n) in &report.notes.0 {
        lines.push((*n, format!("{n}\u{00D7} {what}")));
    }
    lines.sort_by_key(|l| std::cmp::Reverse(l.0));
    for (_, line) in lines.iter().take(6) {
        text += &format!("\n{line}");
    }
    text
}

/// Runs a Java to Java conversion. The result is the chunk count on the first line, then one
/// line for each thing that could not be carried over.
pub fn java_to_java_job(
    src: &Path,
    dst: &Path,
    version: &str,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<String, String> {
    let registry = mctk_registry::builtin::java(version).ok_or("unknown output version")?;
    let target = crate::JavaTarget::for_version(registry).map_err(|e| e.to_string())?;
    let report = crate::java_to_java(src, dst, &target, replacements, options, progress)
        .map_err(|e| e.to_string())?;
    let mut text = report.chunks.to_string();
    if report.players > 0 {
        text += &format!(
            "\n{} player(s) carried over (inventory, ender chest, health, hunger, XP, spawn point, advancements, statistics)",
            report.players
        );
    }
    if report.saved_data_files > 0 {
        text += &format!("\n{} saved-data files copied (scoreboard, maps, ...)", report.saved_data_files);
    }
    if report.unsupported_chunks > 0 {
        text += &format!(
            "\n{} chunks left out: they could not be read",
            fmt_int(report.unsupported_chunks as usize)
        );
    }
    for (what, n) in report.biomes_replaced.iter().take(3) {
        text += &format!("\n{} biome cells replaced: {what}", fmt_int(*n as usize));
    }
    let mut notes: Vec<_> = report.notes.0.iter().collect();
    notes.sort_by(|a, b| b.1.cmp(a.1));
    for (what, n) in notes.iter().take(6) {
        text += &format!("\n{n}\u{00D7} {what}");
    }
    if notes.len() > 6 {
        text += &format!("\nand {} more kinds", notes.len() - 6);
    }
    Ok(text)
}

/// Runs a Bedrock to Java conversion with the user's replacement choices. The result is the chunk
/// count on the first line, then a line for each kind of thing that changed or was left out.
pub fn bedrock_to_java_job(
    src: &Path,
    dst: &Path,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<String, String> {
    let java = mctk_registry::builtin::java(mctk_registry::builtin::java_versions()[0]).ok_or("unknown Java version")?;
    // A Bedrock world being read is read as the newest version of the game, whatever Bedrock
    // version may have been picked for an output.
    let bedrock = mctk_registry::builtin::bedrock(mctk_registry::builtin::bedrock_versions()[0]).ok_or("unknown Bedrock version")?;
    let _target = crate::set_bedrock_target(&bedrock);
    let replace = crate::JavaReplacements::new(replacements.clone(), &java, &bedrock);
    let report = crate::bedrock_to_java_replacing(src, dst, options, progress, Some(&replace))
        .map_err(|e| e.to_string())?;
    let mut text = report.chunks.values().sum::<usize>().to_string();
    let mut lines: Vec<(usize, String)> = Vec::new();
    for (what, n) in &report.replaced {
        lines.push((*n, format!("{} blocks replaced: {what}", fmt_int(*n))));
    }
    for (what, n) in &report.unmapped {
        lines.push((*n, format!("{n}\u{00D7} no Java equivalent, left as air: {what}")));
    }
    for (what, n) in &report.skipped {
        lines.push((*n, skipped_line(*n, what)));
    }
    lines.sort_by_key(|l| std::cmp::Reverse(l.0));
    for (_, line) in lines.iter().take(6) {
        text += &format!("\n{line}");
    }
    if lines.len() > 6 {
        text += &format!("\nand {} more kinds", lines.len() - 6);
    }
    Ok(text)
}

/// Runs a Java to Bedrock conversion with the user's replacement choices. The result is the chunk
/// count on the first line, then a line for each kind of thing that changed or was left out.
pub fn java_to_bedrock_job(
    src: &Path,
    dst: &Path,
    bedrock_version: &str,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<String, String> {
    let bedrock = mctk_registry::builtin::bedrock(bedrock_version).ok_or("unknown Bedrock version")?;
    let _target = crate::set_bedrock_target(&bedrock);
    let replace = crate::BedrockReplacements::new(replacements.clone(), &bedrock);
    let report = crate::java_to_bedrock_replacing(src, dst, options, progress, Some(&replace))
        .map_err(|e| e.to_string())?;
    Ok(bedrock_report_text(&report))
}

/// The chunk count on the first line, then the largest things that changed or were left out.
fn bedrock_report_text(report: &crate::EditionReport) -> String {
    let mut text = report.chunks.values().sum::<usize>().to_string();
    let mut lines: Vec<(usize, String)> = Vec::new();
    for (what, n) in &report.replaced {
        lines.push((*n, format!("{} blocks replaced: {what}", fmt_int(*n))));
    }
    for (what, n) in &report.unmapped {
        lines.push((*n, format!("{n}\u{00D7} no Bedrock equivalent, left as air: {what}")));
    }
    for (what, n) in &report.skipped {
        lines.push((*n, skipped_line(*n, what)));
    }
    lines.sort_by_key(|l| std::cmp::Reverse(l.0));
    for (_, line) in lines.iter().take(6) {
        text += &format!("\n{line}");
    }
    if lines.len() > 6 {
        text += &format!("\nand {} more kinds", lines.len() - 6);
    }
    for note in &report.notes {
        text += &format!("\n{note}");
    }
    text
}

/// A Bedrock world for a Bedrock version: copied when that version is the same or newer and nothing is to change,
/// edited where it lies otherwise.
fn bedrock_to_bedrock_job(
    src: &Path,
    dst: &Path,
    bedrock_version: &str,
    replacements: &ReplacementMap,
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<String, String> {
    let target = mctk_registry::builtin::bedrock(bedrock_version).ok_or("unknown Bedrock version")?;
    let world = mctk_bedrock::BedrockWorld::open(src).map_err(|e| e.to_string())?;
    let downgrade = crate::bedrock_native::is_downgrade(&world, bedrock_version);
    if !downgrade && replacements.is_empty() && changes_nothing(options) {
        let chunks = crate::bedrock_native::columns_of(&world).len();
        drop(world);
        progress.chunks_total.fetch_add(chunks, Ordering::Relaxed);
        crate::bedrock_native::copy_bedrock_world(src, dst).map_err(|e| e.to_string())?;
        progress.chunks_done.fetch_add(chunks, Ordering::Relaxed);
        return Ok(format!("{chunks}\nSame or newer version, nothing to change: the world was copied as it is"));
    }
    let _target = crate::set_bedrock_target(&target);
    let replace = crate::BedrockReplacements::new(replacements.clone(), &target);
    let report = crate::bedrock_native::edit_bedrock_world(world, dst, &target, downgrade, &replace, options, progress)
        .map_err(|e| e.to_string())?;
    Ok(bedrock_report_text(&report))
}

pub fn fmt_int(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A line of the report for something not carried over, saying why where it is on purpose:
/// unfinished chunks at the edge of what was explored are skipped (the option), and the game
/// makes them again; the rest is what the target has no form for.
fn skipped_line(n: usize, what: &str) -> String {
    match what {
        "partially generated chunks" => format!("{n} unfinished chunks at the explored edge skipped (the game generates them again)"),
        _ => format!("{n}\u{00D7} left out: {what}"),
    }
}

pub fn spawn_of(path: &Path, ed: Edition) -> Option<(i32, i32)> {
    match ed {
        Edition::Java => mctk_java::JavaWorld::open(path)
            .ok()?
            .level
            .spawn
            .map(|s| (s.x, s.z)),
        Edition::Bedrock => {
            let w = mctk_bedrock::BedrockWorld::open(path).ok()?;
            let g = |k: &str| {
                w.level
                    .root
                    .tag
                    .get(k)
                    .and_then(mctk_nbt::Tag::as_i64)
                    .unwrap_or(0) as i32
            };
            Some((g("SpawnX"), g("SpawnZ")))
        }
        _ => None,
    }
}

/// What the input world holds that the output cannot, with the choice each would get, and the registry to search for
/// other choices in: the app's REPLACE step. A console input has no choices to make (`Ok(None)`).
pub fn replace_plan(
    from: Edition,
    to: Edition,
    src: &Path,
    java_version: &str,
    bedrock_version: &str,
    options: &ConvertOptions,
) -> Result<Option<(Plan, Registry)>, String> {
    if from.is_console() {
        return Ok(None);
    }
    // 0: Java to Java, 1: Java to Bedrock, 2: Bedrock to Java.
    // 3: Java to a console game.
    // 4: Bedrock to Bedrock and 5: Bedrock to a console game, scanned as the Java blocks they translate to.
    let mode: u8 = match (from, to) {
        (Edition::Bedrock, Edition::Bedrock) => 4,
        (Edition::Bedrock, t) if t.is_console() => 5,
        (Edition::Bedrock, _) => 2,
        (_, Edition::Bedrock) => 1,
        (_, t) if t.is_console() => 3,
        _ => 0,
    };
    let console = matches!(mode, 3 | 5);
    let offset = options.offset;
    let dims = [options.overworld, options.nether, options.the_end];
    // A console save holds only the classic 54-chunk world (moved to the new center, in the dimensions chosen), so
    // only those chunks are scanned: what lies beyond is left out.
    let keep = move |dim: i32, cx: i32, cz: i32| {
        !console || (dims[match dim { 0 => 0, -1 => 1, _ => 2 }] && crate::classic_keeps(dim, cx, cz, offset))
    };
    let newest_java = mctk_registry::builtin::java_versions()[0];
    // Bedrock worlds are scanned against the newest Java; an older one is reached from it.
    let version = if matches!(mode, 2 | 3 | 5) { newest_java } else { java_version };
    let bedrock = || mctk_registry::builtin::bedrock(bedrock_version).ok_or("unknown Bedrock version");
    // A Bedrock world being read is read as the newest version of the game.
    let newest_bedrock = || mctk_registry::builtin::bedrock(mctk_registry::builtin::bedrock_versions()[0]).ok_or("unknown Bedrock version");
    let java = || mctk_registry::builtin::java(version).ok_or("unknown output version");
    // The registry is what the target can hold, in the source's ids: for Bedrock output the Java-side view of the
    // game, for Bedrock input the Bedrock-side view of Java.
    let (registry, scan, renames) = match mode {
        1 => (crate::bedrock_view(&bedrock()?), mctk_replace::Scan::java_world(src).map_err(|e| e.to_string())?, mctk_registry::Renames::java_blocks()),
        2 => (crate::java_view(&java()?, &newest_bedrock()?), mctk_replace::Scan::bedrock_world(src).map_err(|e| e.to_string())?, mctk_registry::Renames::default()),
        4 => (crate::bedrock_view(&bedrock()?), {
                // The same or a newer version has every block the world holds.
                let world = mctk_bedrock::BedrockWorld::open(src).map_err(|e| e.to_string())?;
                if crate::bedrock_native::is_downgrade(&world, bedrock_version) {
                    drop(world);
                    crate::java_bedrock::scan_as_java(src, options, |_, _, _| true).map_err(|e| e.to_string())?
                } else {
                    mctk_replace::Scan::default()
                }
            }, mctk_registry::Renames::java_blocks()),
        5 => (
            crate::legacy_registry_in(&java()?, true),
            crate::java_bedrock::scan_as_java(src, options, |dim, x, z| crate::classic_keeps(dim, x, z, (0, 0))).map_err(|e| e.to_string())?,
            mctk_registry::Renames::java_blocks(),
        ),
        // What a console game can hold, in Java's names (the console game's own source says which blocks exist).
        3 => (crate::legacy_registry_in(&java()?, true), mctk_replace::Scan::java_world_where(src, keep).map_err(|e| e.to_string())?, mctk_registry::Renames::java_blocks()),
        _ => (java()?, mctk_replace::Scan::java_world(src).map_err(|e| e.to_string())?, mctk_registry::Renames::java_blocks()),
    };
    // A console game also has blocks its registry does not describe (ones the conversion writes itself): they are
    // not listed.
    let plan = if console {
        let reg = java()?;
        Plan::build_where(&scan, &registry, &renames, |s| crate::console_supports(&reg, s, true))
    } else {
        Plan::build(&scan, &registry, &renames)
    };
    Ok(Some((plan, registry)))
}

/// Who a PlayStation 3 save belongs to and how it is written.
#[derive(Debug, Clone, Default)]
pub struct Ps3Save {
    pub ids: mctk_console::Ps3Ids,
    /// For an emulator: plain `METADATA`, no `PARAM.PFD`.
    pub unencrypted: bool,
}

/// A new, signed (or unencrypted) PlayStation 3 save folder around `gamedata`, named for the game and the time, as
/// the console names them.
pub fn ps3_save_folder(
    gamedata: Vec<u8>,
    icon: Vec<u8>,
    thumb: Vec<u8>,
    region: mctk_console::Ps3Region,
    name: &str,
    save: &Ps3Save,
) -> Result<mctk_console::Ps3SaveFolder, mctk_console::Error> {
    let stamp = utc_stamp(std::time::SystemTime::now());
    if save.unencrypted {
        let mut folder = mctk_console::build_save_folder_unencrypted(gamedata, icon, thumb, region, name, &stamp)?;
        mctk_console::apply_ids(&mut folder, &save.ids, None)?;
        Ok(folder)
    } else {
        let random = mctk_console::Ps3Random::generate();
        let mut folder = mctk_console::build_save_folder(gamedata, icon, thumb, region, name, &stamp, &random)?;
        mctk_console::apply_ids(&mut folder, &save.ids, Some(&random))?;
        Ok(folder)
    }
}

/// The details of an Xbox 360 package (or profile) file, from its start.
pub fn package_details_of(file: &Path) -> Result<mctk_console::PackageDetails, String> {
    let mut header = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| std::io::Read::read_to_end(&mut std::io::Read::take(f, 0x2000), &mut header))
        .map_err(|e| e.to_string())?;
    mctk_console::package_details(&header).map_err(|e| e.to_string())
}

/// The newest `.bin` of a Minecraft saved game in `folder`.
pub fn newest_minecraft_package(folder: &Path) -> Option<PathBuf> {
    let is_save = |p: &Path| {
        let mut header = [0u8; 0x364];
        std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header)).is_ok()
            && mctk_console::is_package(&header)
            && header[0x344..0x348] == 1u32.to_be_bytes()
            && header[0x360..0x364] == 0x5841_11F7u32.to_be_bytes()
    };
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) && is_save(&e.path()))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

/// Keeps the files a save folder is signed with beside them, as they were before this save.
pub fn back_up_signing(folder: &Path) -> Result<(), String> {
    for file in ["PARAM.SFO", "PARAM.PFD", "METADATA"] {
        mctk_console::back_up_file(&folder.join(file)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Signs a world's save folder again after its `GAMEDATA` was written, leaving an unencrypted one unencrypted.
/// A `GAMEDATA` on its own, not in a save folder, needs nothing.
pub fn resign_after_change(gamedata: &Path) -> Result<(), String> {
    let Some(folder) = gamedata.parent() else { return Ok(()) };
    let is_save = gamedata.file_name().is_some_and(|n| n.eq_ignore_ascii_case("GAMEDATA"))
        && ["PARAM.SFO", "METADATA", "THUMB"].iter().all(|f| folder.join(f).is_file());
    if !is_save {
        return Ok(());
    }
    let signed = folder.join("PARAM.PFD").is_file();
    back_up_signing(folder)?;
    put_ps3_logos(folder)?;
    if let Some(file) = ["PARAM.SFO", "param.sfo"].iter().map(|n| folder.join(n)).find(|f| f.is_file()) {
        let mut sfo = std::fs::read(&file).map_err(|e| e.to_string())?;
        mctk_console::patch_sfo_detail(&mut sfo, mctk_console::PS3_DETAIL).map_err(|e| e.to_string())?;
        std::fs::write(file, sfo).map_err(|e| e.to_string())?;
    }
    mctk_console::resign_save_folder(folder).map_err(|e| e.to_string())?;
    if !signed {
        mctk_console::unprotect_save_folder(folder).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    #[test]
    fn worlds_made_at_the_same_time_stay_apart() {
        let stages = ["World 1.12.2", "World 1.12.1", "World 1", "World", "."].map(|name| between(Path::new(name)));
        assert_eq!(stages.each_ref().map(|s| s.to_str().unwrap().replace('\\', "/")), ["World 1.12.2.java-stage", "World 1.12.1.java-stage", "World 1.java-stage", "World.java-stage", "./.java-stage"]);
        assert_eq!(between(Path::new("out/World/")), Path::new("out/World.java-stage"));
    }

    /// A world's own name is what the console save dialog starts with
    /// (its `level.dat`'s name, not its folder's).
    #[test]
    fn a_worlds_own_name() {
        let dir = std::env::temp_dir().join(format!("mctk-title-{}", std::process::id())).join("folder-name");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(world_title(&dir), None);
        let data = mctk_nbt::Compound::from([("LevelName".to_string(), mctk_nbt::Tag::String("My Island".into()))]);
        let root = mctk_nbt::NamedTag { name: String::new(), tag: mctk_nbt::Tag::Compound(mctk_nbt::Compound::from([("Data".to_string(), mctk_nbt::Tag::Compound(data))])) };
        std::fs::write(dir.join("level.dat"), mctk_nbt::to_bytes(&root, mctk_nbt::Flavor::Java).unwrap()).unwrap();
        assert_eq!(world_title(&dir).as_deref(), Some("My Island"));

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
