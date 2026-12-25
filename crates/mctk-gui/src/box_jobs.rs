//! Work on a big selection of the World Explorer, done a few chunks each frame so the window never
//! stands still: setting a biome on it, and counting the kinds of block in it (Replace's list). Also
//! what the box tools need to know of the world's shape: its heights, and how it keeps its biomes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::edit::tools::{self, BiomeDone, Bounds};
use crate::workspace::{Workspace, box_chunks};

/// How many chunks a biome is set on at a time (each lot opens the world once).
const LOT: usize = 8;

/// A biome being set on a box, all of it one step to undo.
pub struct BiomeJob {
    /// The dimension the box is in: another may be shown before it is done.
    dim: String,
    /// The box, in cells of 4 blocks.
    lo: [i32; 3],
    hi: [i32; 3],
    biome: String,
    chunks: Vec<(i32, i32)>,
    /// How many of the chunks are done.
    at: usize,
    done: BiomeDone,
    /// The changes as this left them: when they are others, something else was changed (or undone)
    /// in between, and going on would join this to that step.
    generation: u64,
    /// Whether a step to undo was begun (none is while nothing had to change).
    began: bool,
}

/// The kinds of block in a box, most first, as last counted.
pub struct Counted {
    /// What was counted: the dimension, the box and the state of the changes.
    of: (String, Bounds, u64),
    /// The chunks still to look through.
    left: Vec<(i32, i32)>,
    all: usize,
    counts: HashMap<String, usize>,
    /// The finished list (the one before stays until then, when it was the same box).
    list: Option<Arc<Vec<(String, usize)>>>,
}

/// What setting a biome came to, in words. (A cell that was that biome already is no failure.)
pub fn biome_said(done: &BiomeDone, biome: &str) -> String {
    let name = crate::item_picker::display_name(biome);
    let counted = crate::i18n::counted;
    match done {
        BiomeDone { set: 0, same: 0, .. } => t!("workspace.this_world_keeps_no_such_biome_there").to_string(),
        BiomeDone { set: 0, .. } => t!("workspace.it_is_all_that_biome_already", biome = name),
        _ => t!("workspace.set_the_biome_in", biome = name, chunks = counted(done.chunks, "chunk")),
    }
}

impl Workspace {
    /// How often the explorer's changes changed.
    fn edits_generation(&self) -> u64 {
        self.map.edits.read().map_or(0, |l| l.generation)
    }

    /// Starts setting the Biome tool's biome on the box selected; [`Workspace::run_biome_job`] does it.
    pub fn start_biome_job(&mut self) -> Result<(), String> {
        let (lo, hi) = self.map.whole_box().ok_or(t!("workspace.select_a_box_first_box_select"))?;
        self.finish_biome_job()?;
        let chunks = box_chunks(lo, hi);
        // (A tab with changes of its own stops it here, not half way.)
        self.release_tabs(&chunks)?;
        self.biome_job = Some(BiomeJob {
            dim: self.map.dimension.clone(),
            lo: lo.map(|v| v.div_euclid(4)),
            hi: hi.map(|v| v.div_euclid(4)),
            biome: self.map.biome.id.clone(),
            chunks,
            at: 0,
            done: BiomeDone::default(),
            generation: self.edits_generation(),
            began: false,
        });
        Ok(())
    }

    /// How far the biome being set is (0 to 1), while one is.
    pub fn biome_progress(&self) -> Option<f32> {
        self.biome_job.as_ref().map(|j| j.at as f32 / j.chunks.len().max(1) as f32)
    }

    /// Goes on with the biome being set, for about as long as `budget`. Gives what there is to say
    /// once it is done (or could not go on).
    pub fn run_biome_job(&mut self, budget: Duration) -> Option<Result<String, String>> {
        let mut job = self.biome_job.take()?;
        let start = Instant::now();
        while job.at < job.chunks.len() {
            if self.edits_generation() != job.generation {
                return Some(Err(t!("workspace.the_biome_was_stopped_the_world_changed").into()));
            }
            let lot = job.chunks[job.at..(job.at + LOT).min(job.chunks.len())].to_vec();
            let mut done = BiomeDone::default();
            let said = self.in_dimension(&job.dim, |ws| {
                ws.edit_step(t!("workspace.paint_biome"), &lot, job.began, |ed| {
                    for &(cx, cz) in &lot {
                        // (The part of the box in this chunk, in cells.)
                        let lo = [job.lo[0].max(cx * 4), job.lo[1], job.lo[2].max(cz * 4)];
                        let hi = [job.hi[0].min(cx * 4 + 3), job.hi[1], job.hi[2].min(cz * 4 + 3)];
                        done += tools::set_biome(ed, lo, hi, &job.biome);
                    }
                    String::new()
                })
            });
            if let Err(e) = said {
                return Some(Err(e));
            }
            job.done += done;
            job.at += lot.len();
            let now = self.edits_generation();
            job.began |= now != job.generation;
            job.generation = now;
            if start.elapsed() >= budget {
                break;
            }
        }
        if job.at < job.chunks.len() {
            self.biome_job = Some(job);
            return None;
        }
        Some(Ok(biome_said(&job.done, &job.biome)))
    }

    /// Does the rest of a biome being set at once: before something else changes the world, or it is
    /// saved. `Err` says why not all of it could be set.
    pub fn finish_biome_job(&mut self) -> Result<(), String> {
        while self.biome_job.is_some() {
            if let Some(Err(why)) = self.run_biome_job(Duration::MAX) {
                return Err(why);
            }
        }
        Ok(())
    }

    /// The kinds of block in the box selected with how many of each (most first; air last), counted
    /// again whenever the box or the world changes. Works on it for about as long as `budget`; `Err`
    /// says how far it is (0 to 1) while there is no list yet.
    pub fn blocks_in_box(&mut self, budget: Duration) -> Result<Arc<Vec<(String, usize)>>, f32> {
        let Some(b) = self.map.whole_box() else { return Err(0.0) };
        let of = (self.map.dimension.clone(), b, self.edits_generation());
        if self.counted.as_ref().is_none_or(|c| c.of != of) {
            // (The same box after an edit keeps its list till the new one is there: no flicker.)
            let before = self.counted.take().filter(|c| c.of.0 == of.0 && c.of.1 == of.1).and_then(|c| c.list);
            let left = box_chunks(b.0, b.1);
            self.counted = Some(Counted { of, all: left.len(), left, counts: HashMap::new(), list: before });
        }
        let Some(mut c) = self.counted.take() else { return Err(0.0) };
        if !c.left.is_empty() {
            let start = Instant::now();
            if let Ok(base) = self.edit_base(&self.map.dimension) {
                let edits = self.map.edits.clone();
                if let Ok(mut layer) = edits.write() {
                    let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: self.map.dimension.clone(), notes: Vec::new() };
                    while let Some(chunk) = c.left.pop() {
                        tools::count_blocks(&ed, b, chunk, &mut c.counts);
                        if start.elapsed() >= budget {
                            break;
                        }
                    }
                }
            } else {
                c.left.clear();
            }
            if c.left.is_empty() {
                let mut list: Vec<(String, usize)> = std::mem::take(&mut c.counts).into_iter().collect();
                list.sort_by(|a, b| tools::is_air(&a.0).cmp(&tools::is_air(&b.0)).then(b.1.cmp(&a.1)).then_with(|| a.0.cmp(&b.0)));
                // (What is no longer in the box is no longer to be replaced.)
                self.map.replace_from.retain(|f| list.iter().any(|(name, _)| name == f));
                c.list = Some(Arc::new(list));
            }
        }
        let said = match &c.list {
            Some(list) => Ok(list.clone()),
            None => Err(1.0 - c.left.len() as f32 / c.all.max(1) as f32),
        };
        self.counted = Some(c);
        said
    }

    /// The kinds of block in the box selected as last counted, if they were.
    pub fn counts(&self) -> Option<&[(String, usize)]> {
        self.counted.as_ref().filter(|c| Some(c.of.1) == self.map.whole_box()).and_then(|c| c.list.as_deref()).map(Vec::as_slice)
    }

    /// Whether the blocks of the box are still being counted.
    pub fn counting(&self) -> bool {
        self.counted.as_ref().is_some_and(|c| !c.left.is_empty())
    }

    /// Learns the world's heights and how it keeps its biomes from a chunk of the dimension shown (the
    /// one pointed at, else the one in the middle of the view), once for each dimension.
    pub fn learn_shape(&mut self) {
        let at = self.map.pointed_at.map_or((self.map.center.x.floor() as i32, self.map.center.y.floor() as i32), |p| (p[0], p[2]));
        let chunk = (at.0.div_euclid(16), at.1.div_euclid(16));
        if self.shape_of.as_ref().is_some_and(|(dim, known, tried)| *dim == self.map.dimension && (*known || *tried == chunk)) {
            return;
        }
        let shape = self.edit_base(&self.map.dimension).ok().and_then(|base| {
            let edits = self.map.edits.clone();
            let mut layer = edits.write().ok()?;
            let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: self.map.dimension.clone(), notes: Vec::new() };
            tools::chunk_shape(&ed, chunk.0, chunk.1)
        });
        if let Some((lo, hi, columns)) = shape {
            // (Java's Nether and End begin at 0, however deep the overworld is. A dimension of a data
            // pack may be as deep.)
            let low = matches!(self.map.dimension.as_str(), "minecraft:the_nether" | "minecraft:the_end");
            let (lo, hi) = if low { (lo.max(0), hi.min(255)) } else { (lo, hi) };
            self.map.heights = (lo, hi);
            self.map.biome.columns = columns;
            // (A box made before this was known is made to fit it.)
            self.map.sel_box = self.map.sel_box.map(|b| self.map.fitted(b));
        }
        self.shape_of = Some((self.map.dimension.clone(), shape.is_some(), chunk));
    }
}
