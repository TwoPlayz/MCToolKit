//! `mctk convert`: the app's Converter on the command line. The routes are the app's own
//! ([`mctk_convert::route`]); what the app asks in its OPTIONS, REPLACE and SAVE steps are flags here.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use mctk_console::{PackageDetails, Platform, Ps3Region};
use mctk_convert::route::{self, Edition};
use mctk_convert::{ConsoleFormat, ConvertOptions, Progress, depth::DepthMode};
use mctk_replace::{Action, ReplacementMap};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum ConvertAction {
    /// Java world to another Java version (--java-version), or the same with changes
    JavaToJava(PlainArgs),
    /// Java world to Bedrock
    JavaToBedrock(BedrockOutArgs),
    /// Java world to a console save
    JavaToConsole(ConsoleOutArgs),
    /// Bedrock world (folder or .mcworld) to Java
    BedrockToJava(PlainArgs),
    /// Bedrock world to a chosen Bedrock version
    BedrockToBedrock(BedrockOutArgs),
    /// Bedrock world to a console save
    BedrockToConsole(ConsoleOutArgs),
    /// Legacy Console save to Java
    ConsoleToJava(ConsoleToJavaArgs),
    /// Legacy Console save to Bedrock
    ConsoleToBedrock(BedrockOutArgs),
    /// Legacy Console save to a save of another console (or the same one)
    ConsoleToConsole(ConsoleOutArgs),
}

/// What the app's OPTIONS and REPLACE steps ask.
#[derive(Args)]
pub struct Options {
    /// Java version written [default: the newest]
    #[arg(long)]
    java_version: Option<String>,
    /// Bedrock version written [default: the newest]
    #[arg(long)]
    bedrock_version: Option<String>,
    /// Leave out the Overworld
    #[arg(long)]
    no_overworld: bool,
    /// Leave out the Nether
    #[arg(long)]
    no_nether: bool,
    /// Leave out the End
    #[arg(long)]
    no_end: bool,
    /// Keep chunks the game had not finished generating
    #[arg(long)]
    keep_partial: bool,
    /// Leave chests, signs and other block entities empty
    #[arg(long)]
    no_block_entities: bool,
    /// Leave out mobs, dropped items and other entities
    #[arg(long)]
    no_entities: bool,
    /// Drop scheduled block and fluid ticks (Java to Java)
    #[arg(long)]
    no_ticks: bool,
    /// Leave out chunks written by versions older than the world's own
    #[arg(long)]
    no_older_chunks: bool,
    /// What to do below y 0 when the target starts there
    #[arg(long, value_enum, default_value_t = Depth::ClipBedrock)]
    depth: Depth,
    /// Game mode of the output [default: as the source]
    #[arg(long, value_enum)]
    game_mode: Option<GameMode>,
    /// Difficulty of the output [default: as the source]
    #[arg(long, value_enum)]
    difficulty: Option<Difficulty>,
    /// Move the world so its spawn point is at the center
    #[arg(long, conflicts_with = "center")]
    center_spawn: bool,
    /// Move the world so block X,Z is at the center
    #[arg(long, value_name = "X,Z", allow_hyphen_values = true)]
    center: Option<String>,
    /// UUID of your Java account, so a Bedrock player's inventory and pets are yours
    #[arg(long)]
    java_uuid: Option<String>,
    /// Replace a block the target cannot hold: FROM=TO, where TO is a block, `air` or `keep` (repeatable)
    #[arg(long = "replace", value_name = "FROM=TO")]
    replace: Vec<String>,
    /// A file of replacements (from<TAB>replace|block<TAB>to, or from<TAB>air|keep)
    #[arg(long, value_name = "FILE")]
    replacements: Option<PathBuf>,
    /// Only list the blocks the target cannot hold and what each would become
    #[arg(long)]
    list_replacements: bool,
}

#[derive(Args)]
pub struct PlainArgs {
    /// The world or save to convert
    input: PathBuf,
    /// Folder to create
    output: PathBuf,
    #[command(flatten)]
    options: Options,
}

#[derive(Args)]
pub struct ConsoleToJavaArgs {
    #[command(flatten)]
    plain: PlainArgs,
    /// Write the pre-1.9 layout for the game to upgrade itself, instead of a finished world
    #[arg(long = "pre-1.9")]
    pre_1_9: bool,
}

#[derive(Args)]
pub struct BedrockOutArgs {
    #[command(flatten)]
    plain: PlainArgs,
    /// The world's name [default: the input's]
    #[arg(long)]
    name: Option<String>,
    /// Also write the world as a .mcworld file beside the folder
    #[arg(long)]
    mcworld: bool,
}

#[derive(Args)]
pub struct ConsoleOutArgs {
    /// The world or save to convert
    input: PathBuf,
    /// Folder to write into (created if missing)
    output: PathBuf,
    #[command(flatten)]
    options: Options,
    #[command(flatten)]
    save: SaveArgs,
}

/// What the app's console Save dialogs ask.
#[derive(Args)]
pub struct SaveArgs {
    /// ps3, xbox360 or wiiu
    #[arg(long, default_value = "ps3")]
    platform: String,
    /// current (the latest game's format) or legacy (readable by older game versions)
    #[arg(long, default_value = "current")]
    format: String,
    /// Use the smallest world size that holds every chunk, instead of the classic 54-chunk world
    #[arg(long)]
    fit_size: bool,
    /// The world's name as the console shows it [default: the input's]
    #[arg(long)]
    name: Option<String>,
    /// Folder of your saves of the console written, for the account a player file is named after
    #[arg(long)]
    accounts: Option<PathBuf>,
    /// PS3: us-digital, us-disc, eu-digital, eu-disc, jp-digital (or a title id)
    #[arg(long, default_value = "us-digital")]
    region: String,
    /// PS3: ICON0.png [default: the --ids-from save's, else the logo]
    #[arg(long)]
    icon: Option<PathBuf>,
    /// PS3 THUMB and the Wii U thumbnail, 64x64
    #[arg(long)]
    thumb: Option<PathBuf>,
    /// PS3: write the save unencrypted, for an emulator such as RPCS3
    #[arg(long)]
    unencrypted: bool,
    /// PS3: write only the GAMEDATA file, not a save folder
    #[arg(long)]
    gamedata_only: bool,
    /// PS3 Account ID (16 hex digits)
    #[arg(long)]
    account_id: Option<String>,
    /// PS3 PSID (32 hex digits)
    #[arg(long)]
    psid: Option<String>,
    /// PS3 user number
    #[arg(long)]
    user_id: Option<u32>,
    /// Take identifiers from a save of yours: a PS3 save folder; or an Xbox 360 .bin, profile or folder of .bins
    #[arg(long)]
    ids_from: Option<PathBuf>,
    /// Xbox 360: write a .bin package instead of savegame.dat
    #[arg(long)]
    bin: bool,
    /// Xbox 360 Profile ID (16 hex digits)
    #[arg(long)]
    profile: Option<String>,
    /// Xbox 360 Device ID (40 hex digits)
    #[arg(long)]
    device: Option<String>,
    /// Xbox 360 Console ID (10 hex digits)
    #[arg(long)]
    console_id: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Depth {
    ClipBedrock,
    Clip,
    Raise,
}

#[derive(Clone, Copy, ValueEnum)]
enum GameMode {
    Survival,
    Creative,
    Adventure,
}

#[derive(Clone, Copy, ValueEnum)]
enum Difficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

impl ConvertAction {
    pub(crate) fn writes(&self, w: &mut crate::Writes) {
        use ConvertAction as A;
        match self {
            A::JavaToJava(a) | A::BedrockToJava(a) => a.writes(w),
            A::ConsoleToJava(a) => a.plain.writes(w),
            A::JavaToBedrock(a) | A::BedrockToBedrock(a) | A::ConsoleToBedrock(a) => {
                a.plain.writes(w);
                if a.mcworld && !a.plain.options.list_replacements {
                    w.outputs.push(a.plain.output.with_extension("mcworld"));
                }
            }
            A::JavaToConsole(a) | A::BedrockToConsole(a) | A::ConsoleToConsole(a) => {
                if !a.options.list_replacements {
                    w.signs_package = a.save.bin && matches!(a.save.platform.to_ascii_lowercase().as_str(), "xbox360" | "xbox" | "x360");
                    w.into.push(a.output.clone());
                }
            }
        }
    }
}

impl PlainArgs {
    fn writes(&self, w: &mut crate::Writes) {
        if !self.options.list_replacements {
            w.outputs.push(self.output.clone());
        }
    }
}

pub fn run(action: ConvertAction) -> Result<()> {
    use ConvertAction as A;
    match action {
        A::JavaToJava(a) => to_java(Edition::Java, a),
        A::BedrockToJava(a) => to_java(Edition::Bedrock, a),
        A::ConsoleToJava(a) if a.pre_1_9 => pre_1_9(&a.plain.input, &a.plain.output),
        A::ConsoleToJava(a) => to_java(console_edition(&a.plain.input)?, a.plain),
        A::JavaToBedrock(a) => to_bedrock(Edition::Java, a),
        A::BedrockToBedrock(a) => to_bedrock(Edition::Bedrock, a),
        A::ConsoleToBedrock(a) => to_bedrock(console_edition(&a.plain.input)?, a),
        A::JavaToConsole(a) => to_console(Edition::Java, a),
        A::BedrockToConsole(a) => to_console(Edition::Bedrock, a),
        A::ConsoleToConsole(a) => to_console(console_edition(&a.input)?, a),
    }
}

/// The older console converter: classic Anvil chunks with no data version, which the game upgrades.
pub fn pre_1_9(input: &Path, output: &Path) -> Result<()> {
    let save = mctk_console::ConsoleSave::open(input)?;
    let report = mctk_convert::console_to_java(&save, output)?;
    for (folder, n) in &report.chunks {
        println!("{}: {n} chunks", if folder.is_empty() { "overworld" } else { folder });
    }
    for note in &report.notes {
        println!("note: {note}");
    }
    println!("wrote {} (pre-1.9 format: open it in Java Edition to upgrade)", output.display());
    Ok(())
}

/// `mctk console to-java`: a console save to the newest Java with every option at its default.
pub fn console_to_java(input: &Path, output: &Path) -> Result<()> {
    #[derive(clap::Parser)]
    struct Defaults {
        #[command(flatten)]
        options: Options,
    }
    let options = <Defaults as clap::Parser>::parse_from(["mctk"]).options;
    to_java(console_edition(input)?, PlainArgs { input: input.into(), output: output.into(), options })
}

fn console_edition(input: &Path) -> Result<Edition> {
    Ok(match mctk_console::ConsoleSave::open(input)?.platform {
        Platform::Xbox360 => Edition::Xbox360,
        Platform::Ps3 => Edition::Ps3,
        Platform::WiiU => Edition::WiiU,
        other => return Err(format!("{other:?} saves cannot be converted").into()),
    })
}

/// The output must not already hold anything.
fn fresh(path: &Path) -> Result<()> {
    if path.is_file() || path.is_dir() && std::fs::read_dir(path)?.next().is_some() {
        return Err(format!("{} already exists and is not empty", path.display()).into());
    }
    Ok(())
}

impl Options {
    fn java_version(&self) -> Result<&'static str> {
        version(self.java_version.as_deref(), mctk_registry::builtin::java_versions(), "Java")
    }

    fn bedrock_version(&self) -> Result<&'static str> {
        version(self.bedrock_version.as_deref(), mctk_registry::builtin::bedrock_versions(), "Bedrock")
    }

    fn convert_options(&self, from: Edition, input: &Path) -> Result<ConvertOptions> {
        let center = if self.center_spawn {
            route::spawn_of(input, from).unwrap_or((0, 0))
        } else if let Some(text) = &self.center {
            let (x, z) = text.split_once(',').ok_or("--center takes X,Z")?;
            (x.trim().parse()?, z.trim().parse()?)
        } else {
            (0, 0)
        };
        let java_account = match &self.java_uuid {
            Some(text) => Some(mctk_convert::parse_uuid(text).ok_or("that is not a UUID (32 hex digits)")?),
            None => None,
        };
        Ok(ConvertOptions {
            overworld: !self.no_overworld,
            nether: !self.no_nether,
            the_end: !self.no_end,
            skip_partial_chunks: !self.keep_partial,
            tile_entities: !self.no_block_entities,
            entities: !self.no_entities,
            ticks: !self.no_ticks,
            older_chunks: !self.no_older_chunks,
            depth: match self.depth {
                Depth::ClipBedrock => DepthMode::ClipBedrock,
                Depth::Clip => DepthMode::Clip,
                Depth::Raise => DepthMode::Raise,
            },
            game_mode: self.game_mode.map(|g| g as i32),
            difficulty: self.difficulty.map(|d| d as i32),
            offset: (-center.0.div_euclid(16), -center.1.div_euclid(16)),
            console_format: ConsoleFormat::Current,
            classic_world_size: true,
            java_account,
            console_accounts: None,
        })
    }

    /// The choices given on the command line and in the file.
    fn chosen(&self) -> Result<ReplacementMap> {
        let mut map = match &self.replacements {
            Some(file) => ReplacementMap::from_text(&std::fs::read_to_string(file)?)?,
            None => ReplacementMap::default(),
        };
        for spec in &self.replace {
            // The `=` that separates the two is the first one outside a state's brackets.
            let mut depth = 0;
            let at = spec
                .char_indices()
                .find(|&(_, c)| {
                    depth += i32::from(c == '[') - i32::from(c == ']');
                    c == '=' && depth == 0
                })
                .map(|(i, _)| i)
                .ok_or_else(|| format!("--replace takes FROM=TO, got '{spec}'"))?;
            let (from, to) = (&spec[..at], &spec[at + 1..]);
            let action = match to {
                "air" => Action::Air,
                "keep" => Action::Keep,
                name if !name.contains('[') => Action::Block(name.to_string()),
                state => Action::Replace(mctk_replace::parse_state(state).ok_or_else(|| format!("bad block state '{state}'"))?),
            };
            map.set(from, action);
        }
        Ok(map)
    }
}

fn version(asked: Option<&str>, known: Vec<&'static str>, edition: &str) -> Result<&'static str> {
    match asked {
        None => Ok(known[0]),
        Some(v) => known.iter().find(|k| **k == v).copied().ok_or_else(|| format!("unknown {edition} version '{v}' (known: {})", known.join(", ")).into()),
    }
}

/// Runs the route into `target`. `Ok(false)` when only the replacements were asked for.
fn convert(from: Edition, to: Edition, input: &Path, target: &Path, options: &Options, convert_options: &ConvertOptions, accounts: Option<&Path>) -> Result<bool> {
    let (java, bedrock) = (options.java_version()?, options.bedrock_version()?);
    // As in the app: the smart choices for what the target cannot hold, then the user's over them.
    let chosen = options.chosen()?;
    let map = match route::replace_plan(from, to, input, java, bedrock, convert_options)? {
        Some((mut plan, _)) => {
            plan.apply_map(&chosen);
            let map = plan.to_map();
            if options.list_replacements {
                print!("{}", map.to_text());
                return Ok(false);
            }
            map
        }
        None => {
            if options.list_replacements || !chosen.is_empty() {
                return Err("a console save's blocks are all carried over: there is nothing to replace".into());
            }
            chosen
        }
    };
    let summary = route::route(from, to, input, target, java, bedrock, &map, convert_options, accounts, &Progress::default())?;
    // The first line is the chunk count, then what changed or was left out.
    let mut lines = summary.lines();
    println!("{} chunks", lines.next().unwrap_or("0"));
    for line in lines {
        println!("{line}");
    }
    Ok(true)
}

fn to_java(from: Edition, a: PlainArgs) -> Result<()> {
    let options = a.options.convert_options(from, &a.input)?;
    if !a.options.list_replacements {
        fresh(&a.output)?;
    }
    if convert(from, Edition::Java, &a.input, &a.output, &a.options, &options, None)? {
        println!("wrote {}", a.output.display());
    }
    Ok(())
}

fn to_bedrock(from: Edition, a: BedrockOutArgs) -> Result<()> {
    let PlainArgs { input, output, options: asked } = a.plain;
    let options = asked.convert_options(from, &input)?;
    let file = output.with_extension("mcworld");
    if !asked.list_replacements {
        fresh(&output)?;
        if a.mcworld {
            fresh(&file)?;
        }
    }
    if !convert(from, Edition::Bedrock, &input, &output, &asked, &options, None)? {
        return Ok(());
    }
    set_world_name(&output, a.name.as_deref().unwrap_or(&route::display_name(&input)))?;
    println!("wrote {}", output.display());
    if a.mcworld {
        zip_dir(&output, &file)?;
        println!("wrote {}", file.display());
    }
    Ok(())
}

/// Writes a Bedrock world's name into its folder: `levelname.txt` and `level.dat`.
fn set_world_name(world: &Path, name: &str) -> Result<()> {
    let level = world.join("level.dat");
    let mut dat = mctk_bedrock::LevelDat::parse(&std::fs::read(&level)?)?;
    if let Some(c) = dat.root.tag.as_compound_mut() {
        c.insert("LevelName".into(), mctk_nbt::Tag::String(name.into()));
    }
    std::fs::write(&level, dat.encode()?)?;
    std::fs::write(world.join("levelname.txt"), name)?;
    Ok(())
}

fn zip_dir(src: &Path, zip_path: &Path) -> Result<()> {
    let mut z = zip::ZipWriter::new(std::fs::File::create(zip_path)?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir)? {
            let p = e?.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                z.start_file(p.strip_prefix(src)?.to_string_lossy().replace('\\', "/"), opts)?;
                std::io::Write::write_all(&mut z, &std::fs::read(&p)?)?;
            }
        }
    }
    z.finish()?;
    Ok(())
}

fn hex_id<const N: usize>(text: Option<&str>, what: &str) -> Result<Option<[u8; N]>> {
    let Some(text) = text else { return Ok(None) };
    let mut id = [0u8; N];
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{what} is {} hex digits", N * 2).into());
    }
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)?;
    }
    Ok(Some(id))
}

pub fn ps3_region(text: &str) -> Result<Ps3Region> {
    Ok(match text.to_ascii_lowercase().as_str() {
        "us-digital" | "us" => Ps3Region::UsDigital,
        "us-disc" => Ps3Region::UsDisc,
        "eu-digital" | "eu" => Ps3Region::EuDigital,
        "eu-disc" => Ps3Region::EuDisc,
        "jp-digital" | "jp" => Ps3Region::JpDigital,
        other => Ps3Region::from_title_id(&other.to_ascii_uppercase()).ok_or_else(|| format!("unknown region '{other}'"))?,
    })
}

fn to_console(from: Edition, a: ConsoleOutArgs) -> Result<()> {
    let s = &a.save;
    let to = match s.platform.to_ascii_lowercase().as_str() {
        "ps3" => Edition::Ps3,
        "xbox360" | "xbox" | "x360" => Edition::Xbox360,
        "wiiu" | "wii-u" => Edition::WiiU,
        other => return Err(format!("unknown platform '{other}' (ps3, xbox360 or wiiu)").into()),
    };
    let mut options = a.options.convert_options(from, &a.input)?;
    options.console_format = match s.format.to_ascii_lowercase().as_str() {
        "current" => ConsoleFormat::Current,
        "legacy" => ConsoleFormat::Legacy,
        other => return Err(format!("unknown format '{other}' (current or legacy)").into()),
    };
    options.classic_world_size = !s.fit_size;
    let name = s.name.clone().unwrap_or_else(|| route::display_name(&a.input));
    // A file name of the world's name, without what a file name cannot hold.
    let safe: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let safe = safe.trim().trim_end_matches('.').to_string();
    let safe = if safe.is_empty() { "World".to_string() } else { safe };

    // The converter writes into a folder beside the result, which the save is then packed from.
    std::fs::create_dir_all(&a.output)?;
    let stage = a.output.join(format!(".{safe}.stage"));
    let _ = std::fs::remove_dir_all(&stage);
    // (The Wii U save is named after the folder it is written in.)
    let made = stage.join(&safe);
    // The player file is named after the console account, which a save of the user's says: the folder given,
    // else the save the identifiers come from, else one already in the output folder.
    let accounts = s.accounts.as_deref().or(s.ids_from.as_deref()).unwrap_or(&a.output);
    let result = convert(from, to, &a.input, &made, &a.options, &options, Some(accounts))
        .and_then(|wrote| if wrote { pack(to, &a, &made, &name, &safe) } else { Ok(()) });
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Puts the converted save where and as it was asked for: the app's console Save dialogs.
fn pack(to: Edition, a: &ConsoleOutArgs, made: &Path, name: &str, safe: &str) -> Result<()> {
    let s = &a.save;
    let output = &a.output;
    let read = |p: &Option<PathBuf>| -> Result<Option<Vec<u8>>> { Ok(match p { Some(p) => Some(std::fs::read(p)?), None => None }) };
    match to {
        Edition::Ps3 => {
            let gamedata = made.join("GAMEDATA");
            if s.gamedata_only {
                let dest = output.join("GAMEDATA");
                fresh(&dest)?;
                std::fs::copy(gamedata, &dest)?;
                println!("wrote {}", dest.display());
                return Ok(());
            }
            let mut ids = mctk_console::Ps3Ids { account_id: String::new(), psid: String::new(), user_id: 1 };
            let mut region = ps3_region(&s.region)?;
            let from = s.ids_from.as_deref();
            if let Some(folder) = from {
                let sfo = route::read_case_insensitive(folder, "PARAM.SFO").ok_or("--ids-from: that save folder has no PARAM.SFO")?;
                ids = mctk_console::read_sfo_ids(&sfo);
                let title = folder.file_name().and_then(|n| n.to_str()).and_then(|n| n.split("--").next()).and_then(Ps3Region::from_title_id);
                region = title.unwrap_or(region);
            }
            if let Some(v) = &s.account_id {
                ids.account_id = v.clone();
            }
            if let Some(v) = &s.psid {
                ids.psid = v.clone();
            }
            if let Some(v) = s.user_id {
                ids.user_id = v;
            }
            // MCToolKit's logo unless --icon / --thumb say otherwise: --ids-from is for the account, not the images.
            let icon = read(&s.icon)?.unwrap_or_else(route::default_ps3_icon);
            // (The thumbnail is the logo for a Java or Bedrock world, a console save's own picture otherwise.)
            let thumb = read(&s.thumb)?.unwrap_or_else(|| route::world_thumbnail(&a.input));
            let save = route::Ps3Save { ids, unencrypted: s.unencrypted };
            // Players are named after the accounts of the save the identifiers come from.
            let mut gamedata = std::fs::read(gamedata)?;
            if let Some(f) = from
                && let Some((renamed, n)) = mctk_convert::rename_ps3_players(&gamedata, f)?
            {
                println!("{n} player file(s) named after the accounts of {}", f.display());
                gamedata = renamed;
            }
            let folder = route::ps3_save_folder(gamedata, icon, thumb, region, name, &save)?;
            let dest = mctk_console::write_save_folder(output, &folder)?;
            println!("wrote {} ({})", dest.display(), if s.unencrypted { "unencrypted, for an emulator" } else { "signed" });
        }
        Edition::Xbox360 if s.bin => {
            let dest = output.join(format!("{safe}.bin"));
            fresh(&dest)?;
            let mut details = match s.ids_from.as_deref() {
                Some(from) if from.is_dir() => {
                    let newest = route::newest_minecraft_package(from).ok_or("--ids-from: no Minecraft .bin in that folder")?;
                    route::package_details_of(&newest)?
                }
                Some(from) => {
                    let mut d = route::package_details_of(from)?;
                    // A profile is a file named by its identifier.
                    if d.profile.is_none() {
                        d.profile = hex_id(from.file_name().and_then(|n| n.to_str()), "Profile ID").ok().flatten();
                    }
                    d
                }
                None => PackageDetails { name: None, profile: None, device: None, console: None },
            };
            details.name = Some(name.to_string());
            details.profile = hex_id(s.profile.as_deref(), "Profile ID")?.or(details.profile);
            details.device = hex_id(s.device.as_deref(), "Device ID")?.or(details.device);
            details.console = hex_id(s.console_id.as_deref(), "Console ID")?.or(details.console);
            let keys = mctk_console::keyvault::load()?.as_deref().map(mctk_console::KeyVault::parse).transpose()?;
            let picture = route::world_thumbnail(&a.input);
            mctk_console::write_package(&dest, &std::fs::read(made.join("savegame.dat"))?, &details, Some(&picture), keys.as_ref())?;
            println!("wrote {} ({})", dest.display(), if keys.is_some() { "signed" } else { "unsigned" });
        }
        Edition::Xbox360 => {
            let dest = output.join("savegame.dat");
            fresh(&dest)?;
            std::fs::copy(made.join("savegame.dat"), &dest)?;
            println!("wrote {}", dest.display());
        }
        _ => {
            let (from, dest) = (made.join(format!("{safe}.wii")), output.join(format!("{safe}.wii")));
            fresh(&dest)?;
            std::fs::copy(&from, &dest)?;
            let thumb = read(&s.thumb)?;
            match thumb {
                Some(t) => {
                    mctk_console::write_wiiu_ext(&dest, name, &t)?;
                }
                None => {
                    std::fs::copy(from.with_extension("ext"), dest.with_extension("ext"))?;
                    // The companion names the world; give it the name asked for.
                    if let Some(ext) = mctk_console::read_wiiu_ext(&dest) {
                        mctk_console::write_wiiu_ext(&dest, name, &ext.thumbnail)?;
                    }
                }
            }
            println!("wrote {} and its .ext", dest.display());
        }
    }
    Ok(())
}
