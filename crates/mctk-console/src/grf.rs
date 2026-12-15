//! GRF (game rules) files, read and written as an NBT-shaped tree so they can be edited like one.
//!
//! All integers are big-endian:
//! - header: `version: u16` (1), `level: u8`, `crc: u32`, 4 reserved bytes
//! - levels 1 and up: `plain_size: u32`, `packed_size: u32`, then the packed body. Level 2 and up
//!   run-length encode the body (as console chunks are) before compressing it. On PS3 the packed
//!   body is `run_length_size: u32` and a raw deflate stream.
//! - body: a string table, embedded files, then the rules (names and parameter keys are indices
//!   into the table), padded with zeros.
//!
//! The tree: `Compression` (`PS3`, `Xbox360`, `WiiU` or `None`), `Files` (name to bytes) and
//! `Rules`, a list of `{Name, Parameters, Rules}`.
//!
//! A world's `requiredGameRules.grf` is wrapped once more: the header has level 0 and the real
//! level in the last reserved byte, the sizes come packed first, and the unpacked body is
//! `loc_size: u32`, the pack's language file (see `loc`), an 11 byte inner header and then the
//! body above. The tree keeps that language file in `Words`.
//!
//! The PS3, Xbox 360 and Wii U wrappings of a world's file, and the shipped `GameRules.grf` files, were
//! checked against real files. The `crc` is zero in every one of them, so a new file writes zero and a file
//! that carried a value keeps it.

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use flate2::write::{DeflateEncoder, ZlibEncoder};
use mctk_nbt::{Compound, List, NamedTag, Tag, TagType};

use crate::{Error, Platform, bad, rle_decode, rle_encode, xmem_compress, xmem_decompress_all};

/// The most a body may unpack to.
const LIMIT: usize = 64 << 20;
/// The deepest rules may nest.
const DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrfCodec {
    Deflate,
    Zlib,
    XMem,
}

impl GrfCodec {
    fn label(self) -> &'static str {
        match self {
            GrfCodec::Deflate => "PS3",
            GrfCodec::XMem => "Xbox360",
            GrfCodec::Zlib => "WiiU",
        }
    }
}

/// How a file was stored, to store it the same way again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrfPacking {
    pub level: u8,
    pub crc: u32,
    reserved: [u8; 4],
    codec: GrfCodec,
    /// The packed body begins with the size of what was compressed.
    sized: bool,
    /// The body's length with its padding.
    body_len: u32,
    /// A saved world's file: its inner header, and the zero bytes after the packed body.
    world: Option<([u8; 11], u8)>,
}

impl GrfPacking {
    /// The same file, stored the way `platform` stores it.
    fn for_platform(self, platform: Platform) -> Self {
        let new = GrfPacking::new(platform);
        let mut out = GrfPacking { codec: new.codec, sized: new.sized, ..self };
        // A world's file also says which console's it is, and ends differently (as in each game's own saves).
        if let Some((inner, _)) = out.world {
            let (kind, trailing) = match platform {
                Platform::Xbox360 => (2, 1),
                Platform::Ps3 => (4, 1),
                _ => (3, 0),
            };
            out.reserved = [0, 0, 0, kind];
            out.world = Some((inner, trailing));
        }
        out
    }

    /// How a new file for `platform` is stored.
    pub fn new(platform: Platform) -> Self {
        let codec = match platform {
            Platform::Ps3 => GrfCodec::Deflate,
            Platform::Xbox360 => GrfCodec::XMem,
            _ => GrfCodec::Zlib,
        };
        GrfPacking { level: 4, crc: 0, reserved: [0; 4], codec, sized: codec == GrfCodec::Deflate, body_len: 0, world: None }
    }
}

/// Whether `bytes` look like a GRF file (no NBT, plain or compressed, starts this way).
pub fn is_grf(bytes: &[u8]) -> bool {
    bytes.len() >= 11 && bytes[0] == 0 && bytes[1] == 1 && bytes[2] <= 4
}

/// The same rules laid out as the game keeps them in a world (`requiredGameRules.grf`), carrying
/// `words` (a `languages.loc`; a new one when `None`). A file already laid out so is given back
/// as it is. Only the PS3 one has been seen; the others are taken to differ in compression alone.
pub fn grf_for_world(data: &[u8], words: Option<Vec<u8>>) -> Result<Vec<u8>, Error> {
    let (mut packing, mut tree) = grf_read(data)?;
    if packing.world.is_some() {
        return Ok(data.to_vec());
    }
    packing = GrfPacking {
        level: 0,
        crc: 0,
        reserved: [0, 0, 0, 4],
        codec: packing.codec,
        sized: packing.codec == GrfCodec::Deflate,
        body_len: 0,
        world: Some(([0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0], 1)),
    };
    let words = words.unwrap_or_else(|| crate::Loc::for_world().encode());
    let root = tree.tag.as_compound_mut().ok_or_else(|| bad("GRF: the root must be a compound"))?;
    root.insert("Compression".into(), Tag::String(packing.codec.label().into()));
    root.insert("Words".into(), Tag::ByteArray(words.into_iter().map(|b| b as i8).collect()));
    grf_write(packing, &tree)
}

/// A game rules file of one console as that of another: the same rules, packed its way.
pub fn grf_for_platform(data: &[u8], platform: Platform) -> Result<Vec<u8>, Error> {
    let (packing, mut tree) = grf_read(data)?;
    let packing = packing.for_platform(platform);
    if let Some(root) = tree.tag.as_compound_mut()
        && root.get("Compression").and_then(Tag::as_str) != Some("None")
    {
        root.insert("Compression".into(), Tag::String(packing.codec.label().into()));
    }
    grf_write(packing, &tree)
}

/// A file with no rules yet.
pub fn grf_new(platform: Platform) -> (GrfPacking, NamedTag) {
    let packing = GrfPacking::new(platform);
    let mut root = Compound::default();
    root.insert("Compression".into(), Tag::String(packing.codec.label().into()));
    root.insert("Files".into(), Tag::Compound(Compound::default()));
    root.insert("Rules".into(), Tag::List(List::new(TagType::Compound)));
    (packing, NamedTag { name: String::new(), tag: Tag::Compound(root) })
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len()).ok_or_else(|| bad("GRF: cut short"))?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A count of things that each take at least `each` bytes.
    fn count(&mut self, each: usize) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n > (self.data.len() - self.at) / each {
            return Err(bad(format!("GRF: a count of {n} is more than the file holds")));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, Error> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| bad("GRF: text that is not UTF-8"))
    }
}

fn read_rules(c: &mut Cursor, names: &[String], depth: usize) -> Result<List, Error> {
    if depth > DEPTH {
        return Err(bad("GRF: rules nested too deep"));
    }
    let name = |i: u32| names.get(i as usize).cloned().ok_or_else(|| bad("GRF: a name outside the string table"));
    let mut rules = Vec::new();
    for _ in 0..c.count(12)? {
        let mut rule = Compound::default();
        rule.insert("Name".into(), Tag::String(name(c.u32()?)?));
        let mut parameters = Compound::default();
        for _ in 0..c.count(6)? {
            let key = name(c.u32()?)?;
            let value = Tag::String(c.string()?);
            if parameters.insert(key.clone(), value).is_some() {
                return Err(bad(format!("GRF: a rule has the parameter {key} twice")));
            }
        }
        rule.insert("Parameters".into(), Tag::Compound(parameters));
        rule.insert("Rules".into(), Tag::List(read_rules(c, names, depth + 1)?));
        rules.push(Tag::Compound(rule));
    }
    list(rules)
}

fn list(items: Vec<Tag>) -> Result<List, Error> {
    let mut out = List::new(TagType::Compound);
    for item in items {
        out.push(item)?;
    }
    Ok(out)
}

fn inflate(codec: GrfCodec, data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let limit = LIMIT as u64 + 1;
    match codec {
        GrfCodec::Deflate => DeflateDecoder::new(data).take(limit).read_to_end(&mut out).ok()?,
        GrfCodec::Zlib => ZlibDecoder::new(data).take(limit).read_to_end(&mut out).ok()?,
        GrfCodec::XMem => {
            out = xmem_decompress_all(data, lzxd::WindowSize::KB128).ok()?;
            out.len()
        }
    };
    (!out.is_empty() && out.len() <= LIMIT).then_some(out)
}

/// Unpacks a compressed body, finding which way it was packed.
fn unpack(payload: &[u8]) -> Result<(GrfCodec, bool, Vec<u8>), Error> {
    if payload.len() > 4 {
        let size = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        for codec in [GrfCodec::Deflate, GrfCodec::Zlib, GrfCodec::XMem] {
            if let Some(raw) = inflate(codec, &payload[4..]).filter(|r| r.len() == size) {
                return Ok((codec, true, raw));
            }
        }
    }
    for codec in [GrfCodec::Zlib, GrfCodec::Deflate, GrfCodec::XMem] {
        if let Some(raw) = inflate(codec, payload) {
            return Ok((codec, false, raw));
        }
    }
    Err(bad("GRF: the body is not deflate, zlib or XMem"))
}

/// Reads a GRF file into the tree described at the top of this file.
pub fn grf_read(bytes: &[u8]) -> Result<(GrfPacking, NamedTag), Error> {
    if !is_grf(bytes) {
        return Err(bad("not a GRF file"));
    }
    let level = bytes[2];
    let mut packing = GrfPacking {
        level,
        crc: u32::from_be_bytes(bytes[3..7].try_into().unwrap()),
        reserved: bytes[7..11].try_into().unwrap(),
        codec: GrfCodec::Deflate,
        sized: true,
        body_len: 0,
        world: None,
    };
    // A saved world's file (see the top of this file).
    let world = level == 0 && bytes[7..10] == [0; 3] && (1..=4).contains(&bytes[10]) && bytes.len() > 19;
    let mut words = None;
    let body = if world {
        let mut c = Cursor { data: bytes, at: 11 };
        let packed = c.u32()? as usize;
        let plain = c.u32()? as usize;
        let payload = c.take(packed)?;
        let trailing = &bytes[c.at..];
        if trailing.len() > 255 || trailing.iter().any(|&b| b != 0) || plain > LIMIT {
            return Err(bad("GRF: a saved world's file with data after its body"));
        }
        let (codec, sized, raw) = unpack(payload)?;
        packing.codec = codec;
        packing.sized = sized;
        let whole = if bytes[10] >= 2 { rle_decode(&raw, Some(plain))? } else { raw };
        if whole.len() != plain {
            return Err(bad("GRF: the body is not the size the header gives"));
        }
        let mut c = Cursor { data: &whole, at: 0 };
        let size = c.u32()? as usize;
        words = Some(c.take(size)?.to_vec());
        let inner: [u8; 11] = c.take(11)?.try_into().unwrap();
        packing.world = Some((inner, trailing.len() as u8));
        whole[c.at..].to_vec()
    } else if level == 0 {
        bytes[11..].to_vec()
    } else {
        let mut c = Cursor { data: bytes, at: 11 };
        let plain = c.u32()? as usize;
        let packed = c.u32()? as usize;
        let payload = c.take(packed)?;
        let (codec, sized, raw) = unpack(payload)?;
        packing.codec = codec;
        packing.sized = sized;
        let body = if level >= 2 { rle_decode(&raw, Some(plain))? } else { raw };
        if body.len() != plain {
            return Err(bad("GRF: the body is not the size the header gives"));
        }
        body
    };
    packing.body_len = body.len() as u32;

    let mut c = Cursor { data: &body, at: 0 };
    let mut names = Vec::new();
    for _ in 0..c.count(2)? {
        names.push(c.string()?);
    }
    let mut files = Compound::default();
    for _ in 0..c.count(6)? {
        let name = c.string()?;
        let size = c.u32()? as usize;
        let data = c.take(size)?.iter().map(|&b| b as i8).collect();
        if files.insert(name.clone(), Tag::ByteArray(data)).is_some() {
            return Err(bad(format!("GRF: the file {name} is in it twice")));
        }
    }
    let rules = read_rules(&mut c, &names, 0)?;
    if body[c.at..].iter().any(|&b| b != 0) {
        return Err(bad("GRF: there is data after the rules that is not understood"));
    }

    let mut root = Compound::default();
    let compression = if level == 0 && !world { "None" } else { packing.codec.label() };
    root.insert("Compression".into(), Tag::String(compression.into()));
    root.insert("Files".into(), Tag::Compound(files));
    root.insert("Rules".into(), Tag::List(rules));
    if let Some(words) = words {
        root.insert("Words".into(), Tag::ByteArray(words.into_iter().map(|b| b as i8).collect()));
    }
    Ok((packing, NamedTag { name: String::new(), tag: Tag::Compound(root) }))
}

fn put_string(out: &mut Vec<u8>, s: &str) -> Result<(), Error> {
    let n = u16::try_from(s.len()).map_err(|_| bad("GRF: a text longer than 65535 bytes"))?;
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

/// A parameter's value as the text the file holds (a number typed as a number tag is fine).
fn text(tag: &Tag) -> Option<String> {
    Some(match tag {
        Tag::String(s) => s.clone(),
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => v.to_string(),
        Tag::Double(v) => v.to_string(),
        _ => return None,
    })
}

/// The string table being built.
#[derive(Default)]
struct Names(Vec<String>);

impl Names {
    fn index(&mut self, s: &str) -> u32 {
        let at = self.0.iter().position(|n| n == s).unwrap_or_else(|| {
            self.0.push(s.to_string());
            self.0.len() - 1
        });
        at as u32
    }
}

fn write_rules(out: &mut Vec<u8>, rules: Option<&Tag>, names: &mut Names, depth: usize) -> Result<(), Error> {
    if depth > DEPTH {
        return Err(bad("GRF: rules nested too deep"));
    }
    let empty = List::new(TagType::Compound);
    let rules = match rules {
        None => &empty,
        Some(t) => t.as_list().ok_or_else(|| bad("GRF: Rules must be a list"))?,
    };
    out.extend_from_slice(&(rules.len() as u32).to_be_bytes());
    for rule in rules.iter() {
        let rule = rule.as_compound().ok_or_else(|| bad("GRF: each rule must be a compound"))?;
        let name = rule.get("Name").and_then(Tag::as_str).ok_or_else(|| bad("GRF: each rule needs a Name (text)"))?;
        out.extend_from_slice(&names.index(name).to_be_bytes());
        let none = Compound::default();
        let parameters = match rule.get("Parameters") {
            None => &none,
            Some(t) => t.as_compound().ok_or_else(|| bad(format!("GRF: {name}'s Parameters must be a compound")))?,
        };
        out.extend_from_slice(&(parameters.len() as u32).to_be_bytes());
        for (key, value) in parameters {
            let value = text(value).ok_or_else(|| bad(format!("GRF: {name}'s {key} must be text or a number")))?;
            out.extend_from_slice(&names.index(key).to_be_bytes());
            put_string(out, &value)?;
        }
        write_rules(out, rule.get("Rules"), names, depth + 1)?;
    }
    Ok(())
}

/// Packs a body the way `codec` does; `sized` puts the unpacked size first (as PS3 does).
fn compress(codec: GrfCodec, sized: bool, raw: &[u8]) -> Result<Vec<u8>, Error> {
    let mut payload = Vec::new();
    if sized {
        payload.extend_from_slice(&(raw.len() as u32).to_be_bytes());
    }
    Ok(match codec {
        GrfCodec::Deflate => {
            let mut z = DeflateEncoder::new(payload, Compression::best());
            z.write_all(raw)?;
            z.finish()?
        }
        GrfCodec::Zlib => {
            let mut z = ZlibEncoder::new(payload, Compression::best());
            z.write_all(raw)?;
            z.finish()?
        }
        GrfCodec::XMem => {
            payload.extend(crate::xmem::terminated(xmem_compress(raw)));
            payload
        }
    })
}

/// Writes the tree back as a GRF file, stored as `packing` says (its `Compression` tag chooses
/// the platform).
pub fn grf_write(packing: GrfPacking, root: &NamedTag) -> Result<Vec<u8>, Error> {
    let root = root.tag.as_compound().ok_or_else(|| bad("GRF: the root must be a compound"))?;
    let mut packing = packing;
    match root.get("Compression").and_then(Tag::as_str) {
        // (A saved world's file is only known as the PS3 writes it.)
        _ if packing.world.is_some() => {}
        None => {}
        Some("None") => packing.level = 0,
        Some(label) => {
            let codec = [GrfCodec::Deflate, GrfCodec::XMem, GrfCodec::Zlib]
                .into_iter()
                .find(|c| c.label().eq_ignore_ascii_case(label))
                .ok_or_else(|| bad("GRF: Compression must be PS3, Xbox360, WiiU or None"))?;
            if codec != packing.codec {
                packing.codec = codec;
                packing.sized = codec == GrfCodec::Deflate;
            }
            if packing.level == 0 {
                packing.level = 4;
            }
        }
    }

    let mut names = Names::default();
    names.index("__ROOT__");
    let mut rules = Vec::new();
    write_rules(&mut rules, root.get("Rules"), &mut names, 0)?;

    let mut body = (names.0.len() as u32).to_be_bytes().to_vec();
    for name in &names.0 {
        put_string(&mut body, name)?;
    }
    let none = Compound::default();
    let files = match root.get("Files") {
        None => &none,
        Some(t) => t.as_compound().ok_or_else(|| bad("GRF: Files must be a compound"))?,
    };
    body.extend_from_slice(&(files.len() as u32).to_be_bytes());
    for (name, data) in files {
        let Tag::ByteArray(data) = data else {
            return Err(bad(format!("GRF: the file {name} must be a byte array")));
        };
        put_string(&mut body, name)?;
        body.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend(data.iter().map(|&b| b as u8));
    }
    body.extend_from_slice(&rules);
    // Padded to the length it had, or to the next 512 once it has outgrown that.
    let len = match packing.world {
        _ if body.len() <= packing.body_len as usize => packing.body_len as usize,
        Some(_) => body.len(),
        None => body.len().next_multiple_of(512),
    };
    body.resize(len, 0);

    if let Some((inner, trailing)) = packing.world {
        let words = match root.get("Words") {
            Some(Tag::ByteArray(w)) => w.iter().map(|&b| b as u8).collect::<Vec<u8>>(),
            _ => return Err(bad("GRF: a saved world's file needs its Words (a byte array)")),
        };
        let mut whole = (words.len() as u32).to_be_bytes().to_vec();
        whole.extend(words);
        whole.extend_from_slice(&inner);
        whole.extend(body);
        let level = packing.reserved[3];
        let raw = if level >= 2 { rle_encode(&whole) } else { whole.clone() };
        let payload = compress(packing.codec, packing.sized, &raw)?;
        let mut out = vec![0, 1, 0];
        out.extend_from_slice(&packing.crc.to_be_bytes());
        out.extend_from_slice(&packing.reserved);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&(whole.len() as u32).to_be_bytes());
        out.extend(payload);
        out.resize(out.len() + usize::from(trailing), 0);
        return Ok(out);
    }

    let mut out = vec![0, 1, packing.level];
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&packing.reserved);
    if packing.level == 0 {
        out.extend_from_slice(&body);
    } else {
        let raw = if packing.level >= 2 { rle_encode(&body) } else { body.clone() };
        let payload = compress(packing.codec, packing.sized, &raw)?;
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&payload);
    }
    // Genuine files keep zero here (every shipped GameRules.grf and the one in each saved world checked); a
    // file that carried a value keeps it.
    out[3..7].copy_from_slice(&packing.crc.to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, parameters: &[(&str, &str)], inner: Vec<Tag>) -> Tag {
        let mut c = Compound::default();
        c.insert("Name".into(), Tag::String(name.into()));
        c.insert("Parameters".into(), Tag::Compound(parameters.iter().map(|(k, v)| (k.to_string(), Tag::String(v.to_string()))).collect()));
        c.insert("Rules".into(), Tag::List(list(inner).unwrap()));
        Tag::Compound(c)
    }

    #[test]
    fn a_tree_comes_back_the_same_for_every_platform() {
        for platform in [Platform::Ps3, Platform::Xbox360, Platform::WiiU] {
            let (packing, mut tree) = grf_new(platform);
            let root = tree.tag.as_compound_mut().unwrap();
            root.insert("Files".into(), Tag::Compound([("a.sch".to_string(), Tag::ByteArray(vec![-1, -1, 0, 5]))].into_iter().collect()));
            let inner = rule("AddItem", &[("itemId", "264"), ("quantity", "3")], Vec::new());
            root.insert("Rules".into(), Tag::List(list(vec![rule("LevelRules", &[], vec![inner])]).unwrap()));
            let bytes = grf_write(packing, &tree).unwrap();
            let (read, back) = grf_read(&bytes).unwrap();
            assert_eq!(back, tree, "{platform:?}");
            assert_eq!(grf_write(read, &back).unwrap(), bytes, "{platform:?}");
        }
    }

    #[test]
    fn a_world_file_carries_its_words() {
        for platform in [Platform::Ps3, Platform::Xbox360, Platform::WiiU] {
        let (packing, tree) = grf_new(platform);
        let bytes = grf_for_world(&grf_write(packing, &tree).unwrap(), None).unwrap();
        let (read, back) = grf_read(&bytes).unwrap();
        let Some(Tag::ByteArray(words)) = back.tag.get("Words") else { panic!("no words") };
        let words: Vec<u8> = words.iter().map(|&b| b as u8).collect();
        assert_eq!(crate::Loc::parse(&words).unwrap(), crate::Loc::for_world());
        assert_eq!(grf_write(read, &back).unwrap(), bytes);
        assert_eq!(grf_for_world(&bytes, None).unwrap(), bytes);
        }
    }

    /// Set `GRF_SAMPLES` to a folder to check every `.grf` under it reads and rewrites.
    #[test]
    fn real_files_round_trip() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("grf")) {
                    out.push(p);
                }
            }
        }
        let Ok(dir) = std::env::var("GRF_SAMPLES") else { return };
        let mut files = Vec::new();
        walk(dir.as_ref(), &mut files);
        assert!(!files.is_empty());
        for path in files {
            let bytes = std::fs::read(&path).unwrap();
            let (packing, tree) = grf_read(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let (again, back) = grf_read(&grf_write(packing, &tree).unwrap()).unwrap();
            assert_eq!(back, tree, "{}", path.display());
            assert_eq!(again.body_len, packing.body_len, "{}", path.display());
            let root = tree.tag.as_compound().unwrap();
            let rules = root["Rules"].as_list().unwrap();
            let top: Vec<_> = rules.iter().filter_map(|r| r.as_compound()?.get("Name")?.as_str()).collect();
            let files: Vec<_> = root["Files"].as_compound().unwrap().keys().collect();
            println!("{} {:?} body {} files {:?} top {:?}", path.display(), packing.codec, packing.body_len, files, top);
        }
    }
}
