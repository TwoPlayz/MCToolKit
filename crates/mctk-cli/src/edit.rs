//! `mctk nbt`: the app's NBT and game rule editors on the command line. One tag tree is opened from a file, a region
//! chunk, a console save entry or a Bedrock database record, read or changed by its path, and written back the way it
//! came, with a `_MCTBackup` copy of what was there first.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use mctk_anvil::{ChunkCompression, ChunkPos, RawChunk, Region, RegionBuilder};
use mctk_console::{ConsoleRegion, ConsoleRegionBuilder, ConsoleSave, Platform, RawConsoleChunk};
use mctk_nbt::{Compression, Flavor, NamedTag, Tag};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum NbtAction {
    /// Print a whole tree as indented SNBT
    Dump(TargetArgs),
    /// Print one tag
    Get {
        #[command(flatten)]
        target: TargetArgs,
        /// Names and list indices separated by `/`, e.g. Data/Player/Inventory/0/id
        path: String,
    },
    /// Change a tag, or add it (a new name in a compound, or `-` for the end of a list)
    Set {
        #[command(flatten)]
        target: TargetArgs,
        path: String,
        /// The value as SNBT: 5, 20.0f, "text", {Count:1b}, [1,2,3]. A plain number keeps the tag's type
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Delete a tag
    Remove {
        #[command(flatten)]
        target: TargetArgs,
        path: String,
    },
    /// Give a tag in a compound another name
    Rename {
        #[command(flatten)]
        target: TargetArgs,
        path: String,
        name: String,
    },
    /// List what can be opened in a console save (--entry) or a Bedrock world (--key)
    Keys { source: PathBuf },
}

impl NbtAction {
    pub(crate) fn writes(&self, w: &mut crate::Writes) {
        let (NbtAction::Set { target, .. } | NbtAction::Remove { target, .. } | NbtAction::Rename { target, .. }) = self else { return };
        let mut magic = [0u8; 4];
        let read = std::fs::File::open(&target.file).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic));
        w.signs_package = read.is_ok() && mctk_console::is_package(&magic);
        w.in_place.push(target.file.clone());
    }
}

#[derive(Args)]
pub struct TargetArgs {
    /// An NBT or .grf file, a region file, a console save, or a Bedrock world
    file: PathBuf,
    /// Byte order of a file [default: detected]
    #[arg(long, value_enum)]
    edition: Option<Edition>,
    /// A file inside a console save, e.g. level.dat or requiredGameRules.grf
    #[arg(long, conflicts_with_all = ["chunk", "key"])]
    entry: Option<String>,
    /// A chunk X,Z of a region file or a console save (chunk coordinates)
    #[arg(long, value_name = "X,Z", allow_hyphen_values = true, conflicts_with = "key")]
    chunk: Option<String>,
    /// Dimension of a console chunk: 0 Overworld, -1 Nether, 1 End
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    dimension: i32,
    /// A Bedrock database record, as text or as 0x followed by hex
    #[arg(long)]
    key: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Edition {
    Java,
    Bedrock,
}

/// How a tree's bytes are laid out, so that it goes back the same way.
#[derive(Clone, Copy)]
enum Format {
    Java(Compression),
    /// Little-endian; `Some(version)` with Bedrock's 8-byte `level.dat` header.
    Bedrock(Option<u32>),
    Grf(mctk_console::GrfPacking),
}

impl Format {
    fn decode(bytes: &[u8], edition: Option<Edition>) -> Result<(Format, NamedTag)> {
        if mctk_console::is_grf(bytes) {
            let (packing, root) = mctk_console::grf_read(bytes)?;
            return Ok((Format::Grf(packing), root));
        }
        let (compression, data) = mctk_nbt::decompress(bytes)?;
        let header = (data.len() >= 9 && u32::from_le_bytes(data[4..8].try_into()?) as usize == data.len() - 8 && matches!(data[8], 9 | 10))
            .then(|| u32::from_le_bytes([data[0], data[1], data[2], data[3]]));
        let java = || -> Result<(Format, NamedTag)> { Ok((Format::Java(compression), mctk_nbt::from_bytes(&data, Flavor::Java)?)) };
        let bedrock = || -> Result<(Format, NamedTag)> {
            let body = if header.is_some() { &data[8..] } else { &data[..] };
            Ok((Format::Bedrock(header), mctk_nbt::from_bytes(body, Flavor::Bedrock)?))
        };
        match edition {
            Some(Edition::Java) => java(),
            Some(Edition::Bedrock) => bedrock(),
            None if header.is_some() => bedrock(),
            None => java().or_else(|_| bedrock()),
        }
    }

    fn encode(self, root: &NamedTag) -> Result<Vec<u8>> {
        Ok(match self {
            Format::Grf(packing) => mctk_console::grf_write(packing, root)?,
            Format::Java(compression) => {
                let raw = mctk_nbt::to_bytes(root, Flavor::Java)?;
                match compression {
                    Compression::None => raw,
                    Compression::Gzip => {
                        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                        std::io::Write::write_all(&mut e, &raw)?;
                        e.finish()?
                    }
                    Compression::Zlib => {
                        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                        std::io::Write::write_all(&mut e, &raw)?;
                        e.finish()?
                    }
                }
            }
            Format::Bedrock(header) => {
                let body = mctk_nbt::to_bytes(root, Flavor::Bedrock)?;
                match header {
                    Some(version) => [&version.to_le_bytes()[..], &(body.len() as u32).to_le_bytes(), &body].concat(),
                    None => body,
                }
            }
        })
    }
}

/// Where a tree came from.
enum Source {
    File(PathBuf, Format),
    Region { file: PathBuf, x: i32, z: i32 },
    Entry { save: Box<ConsoleSave>, name: String, format: Format },
    ConsoleChunk { save: Box<ConsoleSave>, entry: String, x: i32, z: i32 },
    Bedrock { world: PathBuf, key: Vec<u8> },
}

fn chunk_of(text: &str) -> Result<(i32, i32)> {
    let (x, z) = text.split_once(',').ok_or("--chunk takes X,Z")?;
    Ok((x.trim().parse()?, z.trim().parse()?))
}

fn key_bytes(text: &str) -> Result<Vec<u8>> {
    let Some(hex) = text.strip_prefix("0x") else { return Ok(text.as_bytes().to_vec()) };
    if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("a 0x key is whole bytes of hex".into());
    }
    Ok((0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16)).collect::<std::result::Result<_, _>>()?)
}

fn open(t: &TargetArgs) -> Result<(Source, NamedTag)> {
    let file = t.file.clone();
    if let Some(key) = &t.key {
        let key = key_bytes(key)?;
        let world = mctk_bedrock::BedrockWorld::open(&file)?;
        let bytes = world.db.get(&key).ok_or("no record with that key (see `mctk nbt keys`)")?;
        let root = mctk_nbt::from_bytes(bytes, Flavor::Bedrock)?;
        return Ok((Source::Bedrock { world: file, key }, root));
    }
    if let Some(name) = &t.entry {
        let save = ConsoleSave::peek(&file)?;
        let entry = save.archive.entries.iter().find(|e| e.name == *name).ok_or("no such file in the save (see `mctk nbt keys`)")?;
        let (format, root) = Format::decode(&entry.data, t.edition.or(Some(Edition::Java)))?;
        return Ok((Source::Entry { save: Box::new(save), name: name.clone(), format }, root));
    }
    if let Some(chunk) = &t.chunk {
        let (x, z) = chunk_of(chunk)?;
        if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("mca") || e.eq_ignore_ascii_case("mcr")) {
            let (lx, lz) = ChunkPos::new(x, z).local();
            let root = Region::open(&file)?.read_chunk(lx, lz)?.ok_or("no chunk there")?;
            return Ok((Source::Region { file, x, z }, root));
        }
        let save = ConsoleSave::peek(&file)?;
        let (rx, rz) = (x.div_euclid(32), z.div_euclid(32));
        let entry = save.archive.regions().into_iter().find(|(d, x, z, _)| *d == t.dimension && *x == rx && *z == rz).ok_or("no chunk there")?.3;
        let name = entry.name.clone();
        let region = ConsoleRegion::parse(entry.data.clone())?.of_save(save.archive.original_version);
        let root = region.raw_chunk(x.rem_euclid(32) as usize, z.rem_euclid(32) as usize)?.ok_or("no chunk there")?.nbt()?;
        return Ok((Source::ConsoleChunk { save: Box::new(save), entry: name, x, z }, root));
    }
    let bytes = std::fs::read(&file)?;
    let (format, root) = Format::decode(&bytes, t.edition)?;
    Ok((Source::File(file, format), root))
}

/// Copies what is about to be written over to `<name>_MCTBackup_<date>_<time>`.
fn back_up(path: &Path) -> Result<()> {
    mctk_console::back_up_file(path)?;
    Ok(())
}

fn write_console(mut save: ConsoleSave, name: &str, data: Vec<u8>) -> Result<PathBuf> {
    save.archive.entries.iter_mut().find(|e| e.name == name).ok_or("the file left the save")?.data = data;
    let bytes = save.encode()?;
    let target = save.source.clone();
    let mut magic = [0u8; 4];
    if std::io::Read::read_exact(&mut std::fs::File::open(&target)?, &mut magic).is_ok() && mctk_console::is_package(&magic) {
        // A .bin goes back into itself, signed again; write_package keeps the backup.
        let keys = mctk_console::keyvault::load()?.map(|b| mctk_console::KeyVault::parse(&b)).transpose()?;
        let details = mctk_console::PackageDetails { name: None, profile: None, device: None, console: None };
        mctk_console::write_package(&target, &bytes, &details, None, keys.as_ref())?;
    } else {
        back_up(&target)?;
        mctk_nbt::write_whole(&target, bytes)?;
    }
    // A PS3 save folder's signature covers the file.
    if save.platform == Platform::Ps3 {
        mctk_convert::route::resign_after_change(&target)?;
    }
    Ok(target)
}

fn write(source: Source, root: &NamedTag) -> Result<PathBuf> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
    match source {
        Source::File(path, format) => {
            let bytes = format.encode(root)?;
            back_up(&path)?;
            mctk_nbt::write_whole(&path, bytes)?;
            // A Bedrock world's name is kept twice, in level.dat and in levelname.txt.
            let txt = path.with_file_name("levelname.txt");
            if matches!(format, Format::Bedrock(_)) && path.file_name().is_some_and(|n| n == "level.dat") && txt.is_file() {
                if let Some(name) = root.tag.get("LevelName").and_then(Tag::as_str) {
                    mctk_nbt::write_whole(txt, name)?;
                }
            }
            Ok(path)
        }
        Source::Region { file, x, z } => {
            let region = Region::open(&file)?;
            let mut builder = RegionBuilder::from_region(&region)?;
            let pos = ChunkPos::new(x, z);
            let (lx, lz) = pos.local();
            builder.set(lx, lz, Some(RawChunk::encode(root, ChunkCompression::Zlib, now)?));
            // (To this very file, whatever its name.)
            let region = file.file_name().and_then(|n| n.to_str()).and_then(mctk_anvil::RegionPos::from_file_name).unwrap_or(pos.region());
            back_up(&file)?;
            for (name, data) in builder.external(region) {
                let big = file.with_file_name(name);
                if std::fs::read(&big).is_ok_and(|old| old != data) {
                    back_up(&big)?;
                }
            }
            builder.write_to(&file, region)?;
            Ok(file)
        }
        Source::Entry { save, name, format } => write_console(*save, &name, format.encode(root)?),
        Source::ConsoleChunk { save, entry, x, z } => {
            let data = &save.archive.entries.iter().find(|e| e.name == entry).ok_or("region missing")?.data;
            let region = ConsoleRegion::parse(data.clone())?.of_save(save.archive.original_version);
            let mut builder = ConsoleRegionBuilder::default();
            for (lx, lz) in region.chunks().collect::<Vec<_>>() {
                builder.set(lx, lz, region.raw_chunk(lx, lz)?);
            }
            let (lx, lz) = (x.rem_euclid(32) as usize, z.rem_euclid(32) as usize);
            builder.set(lx, lz, Some(RawConsoleChunk::encode_over(root, &region, lx, lz, save.platform.chunk_codec(), now)?));
            let built = builder.build()?;
            write_console(*save, &entry, built)
        }
        Source::Bedrock { world, key } => {
            if !world.is_dir() {
                return Err("a .mcworld file is read only here: unpack it into a folder to change it".into());
            }
            let mut opened = mctk_bedrock::BedrockWorld::open(&world)?;
            opened.db.entries.insert(key, mctk_nbt::to_bytes(root, Flavor::Bedrock)?);
            let (db, new, backup) = (world.join("db"), world.join("db_mctk_new"), mctk_console::fresh_backup_path(&world.join("db"), "_MCTBackup"));
            let _ = std::fs::remove_dir_all(&new);
            mctk_leveldb::write_db(&new, &opened.db.entries, mctk_leveldb::WriteOptions::default())?;
            // The database as it was is kept, at every change.
            std::fs::rename(&db, &backup)?;
            std::fs::rename(&new, &db)?;
            Ok(world)
        }
    }
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|p| !p.is_empty()).collect()
}

fn child<'a>(tag: &'a mut Tag, part: &str) -> Option<&'a mut Tag> {
    match tag {
        Tag::Compound(c) => c.get_mut(part),
        Tag::List(list) => list.get_mut(part.parse::<usize>().ok()?),
        _ => None,
    }
}

fn find<'a>(root: &'a mut Tag, path: &[&str]) -> Result<&'a mut Tag> {
    path.iter().try_fold(root, |tag, part| child(tag, part)).ok_or_else(|| format!("no tag at {}", path.join("/")).into())
}

/// A value typed without a suffix takes the type of the tag it replaces.
fn like(old: &Tag, new: Tag) -> Result<Tag> {
    let out_of_range = || "that number does not fit the tag's type";
    Ok(match (old, new) {
        (Tag::Byte(_), Tag::Int(v)) => Tag::Byte(i8::try_from(v).map_err(|_| out_of_range())?),
        (Tag::Short(_), Tag::Int(v)) => Tag::Short(i16::try_from(v).map_err(|_| out_of_range())?),
        (Tag::Long(_), Tag::Int(v)) => Tag::Long(v.into()),
        (Tag::Float(_), Tag::Int(v)) => Tag::Float(v as f32),
        (Tag::Float(_), Tag::Double(v)) => Tag::Float(v as f32),
        (Tag::Double(_), Tag::Int(v)) => Tag::Double(v.into()),
        (_, new) => new,
    })
}

fn value_of(text: &str) -> Result<Tag> {
    match mctk_nbt::parse_snbt(text)?.pop() {
        Some((None, tag)) => Ok(tag),
        // `name: value` on its own is a compound typed without its braces.
        _ => Err("expected one SNBT value".into()),
    }
}

fn set(root: &mut Tag, path: &[&str], value: Tag) -> Result<()> {
    let (last, parent) = path.split_last().ok_or("give the path of a tag")?;
    match find(root, parent)? {
        Tag::Compound(c) => {
            let value = match c.get(*last) {
                Some(old) => like(old, value)?,
                None => value,
            };
            c.insert((*last).to_string(), value);
        }
        Tag::List(list) => {
            let at = if *last == "-" { list.len() } else { last.parse::<usize>().map_err(|_| "a list is indexed by number, or `-` for its end")? };
            if at == list.len() {
                let value = match list.get_mut(0) {
                    Some(first) => like(first, value)?,
                    None => value,
                };
                list.push(value).map_err(|_| "a list holds one type of tag")?;
            } else {
                let slot = list.get_mut(at).ok_or("no such index")?;
                let value = like(slot, value)?;
                if std::mem::discriminant(slot) != std::mem::discriminant(&value) {
                    return Err("a list holds one type of tag".into());
                }
                *slot = value;
            }
        }
        _ => return Err("only compounds and lists hold tags".into()),
    }
    Ok(())
}

fn remove(root: &mut Tag, path: &[&str]) -> Result<Tag> {
    let (last, parent) = path.split_last().ok_or("give the path of a tag")?;
    let missing = || format!("no tag at {}", path.join("/"));
    match find(root, parent)? {
        Tag::Compound(c) => Ok(c.shift_remove(*last).ok_or_else(missing)?),
        Tag::List(list) => {
            let at = last.parse::<usize>().ok().filter(|&i| i < list.len()).ok_or_else(missing)?;
            Ok(list.remove(at).ok_or_else(missing)?)
        }
        _ => Err(missing().into()),
    }
}

pub fn run(action: NbtAction) -> Result<()> {
    match action {
        NbtAction::Dump(target) => {
            let (_, root) = open(&target)?;
            println!("{root:#}");
        }
        NbtAction::Get { target, path } => {
            let (_, mut root) = open(&target)?;
            println!("{:#}", find(&mut root.tag, &parts(&path))?);
        }
        NbtAction::Set { target, path, value } => {
            let (source, mut root) = open(&target)?;
            set(&mut root.tag, &parts(&path), value_of(&value)?)?;
            println!("wrote {}", write(source, &root)?.display());
        }
        NbtAction::Remove { target, path } => {
            let (source, mut root) = open(&target)?;
            remove(&mut root.tag, &parts(&path))?;
            println!("wrote {}", write(source, &root)?.display());
        }
        NbtAction::Rename { target, path, name } => {
            let (source, mut root) = open(&target)?;
            let mut to = parts(&path);
            let old = remove(&mut root.tag, &to)?;
            to.pop();
            match find(&mut root.tag, &to)? {
                Tag::Compound(c) if !c.contains_key(&name) => {
                    c.insert(name, old);
                }
                Tag::Compound(_) => return Err("a tag with that name is already there".into()),
                _ => return Err("only a compound's tags have names".into()),
            }
            println!("wrote {}", write(source, &root)?.display());
        }
        NbtAction::Keys { source } => match mctk_bedrock::BedrockWorld::open(&source) {
            Ok(world) => {
                for key in world.db.entries.keys() {
                    if key.iter().all(|b| (0x20..0x7F).contains(b)) {
                        println!("{}", String::from_utf8_lossy(key));
                    } else {
                        println!("0x{}", key.iter().map(|b| format!("{b:02x}")).collect::<String>());
                    }
                }
            }
            Err(_) => {
                for e in &ConsoleSave::peek(&source)?.archive.entries {
                    println!("{}", e.name);
                }
            }
        },
    }
    Ok(())
}
