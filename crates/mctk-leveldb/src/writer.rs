//! Writing a database whose entries arrive one at a time, in any order.
//!
//! Entries are collected until they reach a memory limit, then written to the database folder
//! as a sorted run. [`DbWriter::finish`] merges the runs into the final tables and removes
//! them, so the result is the same as [`crate::write_db`] on the whole set.

use std::collections::{BTreeMap, BinaryHeap};
use std::cmp::Reverse;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::{Error, WriteOptions};

/// Raw key and value bytes held before a run is written.
const RUN_LIMIT: usize = 128 * 1024 * 1024;

type Entry = (Vec<u8>, Vec<u8>);

/// Writes a new database into an empty or missing folder, one entry at a time. A key
/// inserted again replaces the earlier value.
pub struct DbWriter {
    dir: PathBuf,
    options: WriteOptions,
    buffer: BTreeMap<Vec<u8>, Vec<u8>>,
    buffered: usize,
    limit: usize,
    runs: Vec<PathBuf>,
}

impl DbWriter {
    pub fn create(dir: impl AsRef<Path>, options: WriteOptions) -> Result<Self, Error> {
        let dir = dir.as_ref().to_path_buf();
        crate::empty_dir(&dir)?;
        Ok(DbWriter {
            dir,
            options,
            buffer: BTreeMap::new(),
            buffered: 0,
            limit: RUN_LIMIT,
            runs: Vec::new(),
        })
    }

    pub fn insert(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<(), Error> {
        self.buffered += key.len() + value.len();
        self.buffer.insert(key, value);
        if self.buffered >= self.limit {
            self.spill()?;
        }
        Ok(())
    }

    fn spill(&mut self) -> Result<(), Error> {
        let path = self.dir.join(format!("run-{}.tmp", self.runs.len()));
        let mut out = BufWriter::new(File::create(&path)?);
        for (k, v) in std::mem::take(&mut self.buffer) {
            out.write_all(&(k.len() as u32).to_le_bytes())?;
            out.write_all(&(v.len() as u32).to_le_bytes())?;
            out.write_all(&k)?;
            out.write_all(&v)?;
        }
        out.flush()?;
        self.buffered = 0;
        self.runs.push(path);
        Ok(())
    }

    /// Writes the tables, manifest and `CURRENT`.
    pub fn finish(self) -> Result<(), Error> {
        let mut sources: Vec<Box<dyn Iterator<Item = Result<Entry, Error>>>> = Vec::new();
        for path in &self.runs {
            let mut reader = BufReader::new(File::open(path)?);
            sources.push(Box::new(std::iter::from_fn(move || {
                read_entry(&mut reader).transpose()
            })));
        }
        sources.push(Box::new(self.buffer.into_iter().map(Ok)));

        // Smallest key first; of equal keys the oldest source first, so the newest is the
        // last one seen.
        let mut heap = BinaryHeap::new();
        for (i, source) in sources.iter_mut().enumerate() {
            if let Some(entry) = source.next() {
                let (key, value) = entry?;
                heap.push(Reverse((key, i, value)));
            }
        }
        let merged = std::iter::from_fn(move || {
            let mut take = || -> Result<Option<Entry>, Error> {
                loop {
                    let Some(Reverse((key, i, value))) = heap.pop() else {
                        return Ok(None);
                    };
                    if let Some(next) = sources[i].next() {
                        let (k, v) = next?;
                        heap.push(Reverse((k, i, v)));
                    }
                    let replaced = heap.peek().is_some_and(|Reverse((k, _, _))| *k == key);
                    if !replaced {
                        return Ok(Some((key, value)));
                    }
                }
            };
            take().transpose()
        });

        let dir = &self.dir;
        crate::build_tables(merged, self.options, &mut |name, bytes| {
            Ok(std::fs::write(dir.join(name), bytes)?)
        })?;
        for path in &self.runs {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }
}

fn read_entry(r: &mut impl Read) -> Result<Option<Entry>, Error> {
    let mut len = [0u8; 8];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let mut key = vec![0; u32::from_le_bytes(len[..4].try_into().unwrap()) as usize];
    let mut value = vec![0; u32::from_le_bytes(len[4..].try_into().unwrap()) as usize];
    r.read_exact(&mut key)?;
    r.read_exact(&mut value)?;
    Ok(Some((key, value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_merge_into_the_same_database_as_one_write() {
        let base = std::env::temp_dir().join(format!("mctk-dbwriter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let options = WriteOptions { table_size: 2000, ..WriteOptions::default() };
        let mut all = BTreeMap::new();
        let mut writer = DbWriter::create(base.join("streamed"), options).unwrap();
        writer.limit = 700;
        for i in 0..900u32 {
            // Scrambled order, with every seventh key written twice.
            let n = (i * 577) % 800;
            let (key, value) = (format!("key{n:05}").into_bytes(), format!("value {i}").into_bytes());
            all.insert(key.clone(), value.clone());
            writer.insert(key, value).unwrap();
        }
        assert!(writer.runs.len() > 3);
        writer.finish().unwrap();
        crate::write_db(base.join("whole"), &all, options).unwrap();

        let read = |d: &str| {
            let mut files: Vec<_> = std::fs::read_dir(base.join(d))
                .unwrap()
                .map(|f| f.unwrap())
                .map(|f| (f.file_name(), std::fs::read(f.path()).unwrap()))
                .collect();
            files.sort();
            files
        };
        assert_eq!(read("streamed"), read("whole"));
        assert_eq!(crate::Db::open(base.join("streamed")).unwrap().entries, all);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
