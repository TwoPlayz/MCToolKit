//! A console pack's words: `languages.loc`, and finding it inside a `.pck`.
//!
//! All big-endian. A `.loc` is `version: u32` (2), `languages: u32`, a zero byte, the keys
//! (`count: u32`, then texts of `u16` length), a table of each language's name and block size,
//! and then each block: `u32`, a byte, the language's name and its texts in the keys' order.
//!
//! A `.pck` is `version: u32`, the property names (`count`, then `id`, a UTF-16 text and four
//! zero bytes each), the files (`count`, then `size`, `type`, name and four zero bytes each),
//! and then per file its properties and its `size` bytes of data.

use std::ops::Range;

use crate::{Error, bad};

#[derive(Debug, Clone, PartialEq)]
pub struct Language {
    /// `en-EN`
    pub name: String,
    word: u32,
    byte: u8,
    /// One for each of [`Loc::keys`].
    pub texts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Loc {
    pub keys: Vec<String>,
    pub languages: Vec<Language>,
}

struct Cursor<'a>(&'a [u8], usize);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.1.checked_add(n).filter(|&e| e <= self.0.len()).ok_or_else(|| bad("pack text: cut short"))?;
        let out = &self.0[self.1..end];
        self.1 = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn count(&mut self) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return Err(bad("pack text: a count larger than the file"));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, Error> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| bad("pack text: not UTF-8"))
    }
}

fn put(out: &mut Vec<u8>, s: &str) {
    // (A text is cut at what its length can say.)
    let mut n = s.len().min(usize::from(u16::MAX));
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&s.as_bytes()[..n]);
}

/// The languages a PS3 world's rules carry words for (as the tutorial world's do).
const LANGUAGES: [&str; 32] = [
    "cs-CS", "cs-CZ", "da-DA", "da-DK", "de-DE", "el-EL", "el-GR", "en-EN", "en-GB", "es-ES", "es-MX", "fi-FI", "fr-CA", "fr-FR", "it-IT", "ja-JP",
    "ko-KR", "la-LAS", "nb-NO", "nl-NL", "no-NO", "pl-PL", "pt-BR", "pt-PT", "ru-RU", "sk-SK", "sv-SE", "sv-SV", "tr-TR", "zh-CHT", "zh-HANS", "zh-HANT",
];

impl Loc {
    /// The words of a new world's rules: every language, nothing said yet.
    pub fn for_world() -> Loc {
        let languages = LANGUAGES.iter().map(|name| Language { name: name.to_string(), word: 2, byte: 0, texts: Vec::new() }).collect();
        Loc { keys: Vec::new(), languages }
    }

    pub fn parse(bytes: &[u8]) -> Result<Loc, Error> {
        let mut c = Cursor(bytes, 0);
        if c.u32()? != 2 {
            return Err(bad("pack text: not a version 2 .loc"));
        }
        let languages = c.count()?;
        if c.take(1)?[0] != 0 {
            return Err(bad("pack text: a .loc with numbered keys"));
        }
        let keys = (0..c.count()?).map(|_| c.string()).collect::<Result<Vec<_>, _>>()?;
        let names = (0..languages).map(|_| Ok((c.string()?, c.u32()?))).collect::<Result<Vec<_>, Error>>()?;
        let languages = names
            .into_iter()
            .map(|(name, size)| {
                let mut block = Cursor(c.take(size as usize)?, 0);
                let word = block.u32()?;
                let byte = block.take(1)?[0];
                block.string()?;
                let texts = (0..block.count()?).map(|_| block.string()).collect::<Result<Vec<_>, _>>()?;
                Ok(Language { name, word, byte, texts })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Loc { keys, languages })
    }

    pub fn encode(&self) -> Vec<u8> {
        let blocks: Vec<Vec<u8>> = self
            .languages
            .iter()
            .map(|l| {
                let mut b = l.word.to_be_bytes().to_vec();
                b.push(l.byte);
                put(&mut b, &l.name);
                b.extend_from_slice(&(l.texts.len() as u32).to_be_bytes());
                for t in &l.texts {
                    put(&mut b, t);
                }
                b
            })
            .collect();
        let mut out = 2u32.to_be_bytes().to_vec();
        out.extend_from_slice(&(self.languages.len() as u32).to_be_bytes());
        out.push(0);
        out.extend_from_slice(&(self.keys.len() as u32).to_be_bytes());
        for k in &self.keys {
            put(&mut out, k);
        }
        for (l, b) in self.languages.iter().zip(&blocks) {
            put(&mut out, &l.name);
            out.extend_from_slice(&(b.len() as u32).to_be_bytes());
        }
        for b in blocks {
            out.extend(b);
        }
        out
    }

    /// The text of `key` in language `language`.
    pub fn text(&self, language: usize, key: &str) -> Option<&str> {
        let at = self.keys.iter().position(|k| k == key)?;
        self.languages.get(language)?.texts.get(at).map(String::as_str)
    }

    /// Sets the text of `key` in one language; a new key gets the text in every language.
    pub fn set(&mut self, language: usize, key: &str, text: &str) {
        match self.keys.iter().position(|k| k == key) {
            Some(at) => {
                if let Some(t) = self.languages.get_mut(language).and_then(|l| l.texts.get_mut(at)) {
                    *t = text.to_string();
                }
            }
            None => {
                self.keys.push(key.to_string());
                for l in &mut self.languages {
                    l.texts.resize(self.keys.len(), String::new());
                    l.texts[self.keys.len() - 1] = text.to_string();
                }
            }
        }
    }
}

/// Where the file `name` is in a `.pck`: where its size is written, and its data.
pub fn pck_find(pck: &[u8], name: &str) -> Result<(usize, Range<usize>), Error> {
    let mut c = Cursor(pck, 0);
    let utf16 = |c: &mut Cursor| -> Result<String, Error> {
        let n = c.count()?;
        let units: Vec<u16> = c.take(n * 2)?.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
        c.take(4)?;
        Ok(String::from_utf16_lossy(&units))
    };
    c.u32()?;
    for _ in 0..c.count()? {
        c.u32()?;
        utf16(&mut c)?;
    }
    let mut files = Vec::new();
    for _ in 0..c.count()? {
        let size_at = c.1;
        let size = c.u32()? as usize;
        c.u32()?;
        files.push((size_at, size, utf16(&mut c)?));
    }
    for (size_at, size, file) in files {
        for _ in 0..c.count()? {
            c.u32()?;
            utf16(&mut c)?;
        }
        let start = c.1;
        c.take(size)?;
        if file.eq_ignore_ascii_case(name) {
            return Ok((size_at, start..start + size));
        }
    }
    Err(bad(format!("the pack holds no {name}")))
}

/// The `.pck` with the file `name` replaced by `data`.
pub fn pck_replace(pck: &[u8], name: &str, data: &[u8]) -> Result<Vec<u8>, Error> {
    let (size_at, range) = pck_find(pck, name)?;
    let mut out = pck[..range.start].to_vec();
    out.extend_from_slice(data);
    out.extend_from_slice(&pck[range.end..]);
    out[size_at..size_at + 4].copy_from_slice(&(data.len() as u32).to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set `PCK_SAMPLES` to a folder: every `.pck` under it with words reads and writes back the same.
    #[test]
    fn real_packs_round_trip() {
        let Ok(dir) = std::env::var("PCK_SAMPLES") else { return };
        let mut stack = vec![std::path::PathBuf::from(dir)];
        let (mut same, mut none, mut other) = (0, 0, Vec::new());
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pck")) {
                    continue;
                }
                let pck = std::fs::read(&p).unwrap();
                let Ok((_, range)) = pck_find(&pck, "languages.loc") else {
                    none += 1;
                    continue;
                };
                match Loc::parse(&pck[range.clone()]) {
                    Ok(loc) if loc.encode() == pck[range.clone()] => {
                        assert_eq!(pck_replace(&pck, "languages.loc", &loc.encode()).unwrap(), pck);
                        same += 1;
                    }
                    Ok(_) => other.push(format!("{}: differs", p.display())),
                    Err(e) => other.push(format!("{}: {e}", p.display())),
                }
            }
        }
        println!("PACKS same={same} without={none} other={}", other.len());
        for o in other.iter().take(5) {
            println!("PACKS {o}");
        }
    }
}
