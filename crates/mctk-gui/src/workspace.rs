//! An opened world: its working copy, open NBT documents, and saving back with backups.
//!
//! Saving never loses what it replaces: a copied workspace is written back after the
//! original is zipped to `<name>_MCTBackup.zip`; an in-place Java world backs up each
//! file as `<file>_MCTBackup` before overwriting it; console saves keep `<file>_MCTBackup`.
//! Every save keeps its own, named with the date and time of the save
//! (`<file>_MCTBackup_2026-12-19_23-45-12`; see `fresh_backup_name`), so none is written over.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use mctk_anvil::{ChunkCompression, ChunkPos, RawChunk, Region, RegionBuilder};
use mctk_bedrock::{BedrockWorld, ChunkKey, ChunkTag, Key};
use mctk_console::{ConsoleRegion, ConsoleRegionBuilder, ConsoleSave, RawConsoleChunk};
use mctk_nbt::{Compound, Compression, Flavor, List, NamedTag, Tag, TagType, write_whole};

use eframe::egui::{Context, Rect, Vec2};

use crate::map_view::MapView;
use crate::mcp::safety;
use crate::nbt_view::{self, Format, NbtTree};
use crate::settings::Settings;
use crate::world_picker::UiEdition;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocSource {
    File(PathBuf),
    JavaChunk {
        region: PathBuf,
        x: i32,
        z: i32,
    },
    BedrockKey(Vec<u8>),
    /// A Bedrock chunk's NBT records gathered in one tree (block entities, pending ticks,
    /// entities), each saved back to where it came from.
    BedrockChunk {
        dim: i32,
        x: i32,
        z: i32,
    },
    ConsoleEntry(String),
    ConsoleChunk {
        entry: String,
        x: i32,
        z: i32,
    },
}

impl DocSource {
    /// The file it is, or that it is a chunk of.
    fn file(&self) -> Option<&Path> {
        match self {
            DocSource::File(p) | DocSource::JavaChunk { region: p, .. } => Some(p),
            _ => None,
        }
    }
}

/// Why a world is not saved before that was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InTheWay {
    /// Something else wrote to it since it was read here.
    Newer,
    /// The game has it open.
    InGame,
}

/// One change to an entity (see `EditTool::Change`).
#[derive(Clone, Debug, PartialEq)]
pub enum EntityChange {
    /// Which way it faces, in degrees.
    Yaw(f32),
    /// Another kind of mob (a Java id).
    Retype(String),
    /// Puts a new mob (a Java id) on it, to ride it (a rider carrying a rider).
    AddRider(String),
    /// Any change the mob menus make to a mob's own data (a villager's job...).
    Mob(crate::mob_edit::MobEdit),
    /// Puts an item (a Java id) on a slot of an armor stand or mob, or empties it.
    #[cfg_attr(not(test), allow(dead_code))]
    Equip(crate::mob_edit::Slot, Option<String>),
    /// The item in an item frame (or none).
    FrameItem(Option<String>),
    /// Turns the item in a frame an eighth of a turn.
    FrameTurn,
    /// Empties every slot of an armor stand.
    #[cfg_attr(not(test), allow(dead_code))]
    ClearGear,
    /// A byte flag of the entity on or off (an armor stand's `Small`, `ShowArms`, `NoBasePlate`; a
    /// frame's `Fixed`).
    Flag(String, bool),
    /// An armor stand put in a pose (one of `tools::STAND_POSES`, by name).
    StandPose(String),
    /// A stand's pose by number (Bedrock and the newer console games keep it so).
    StandNumber(i64),
}

impl EntityChange {
    /// What the change did, for the note after it.
    pub fn note(&self) -> String {
        match self {
            EntityChange::Mob(edit) => edit.note(),
            EntityChange::Yaw(_) => t!("workspace.turned_it").into(),
            _ => t!("workspace.changed_it").into(),
        }
    }
}

/// One of the World Explorer's editing tools.
#[derive(Clone, Debug, PartialEq)]
pub enum EditTool {
    /// Makes every block in the selected box air.
    DeleteBlocks,
    /// Removes the entities standing in the selected box.
    DeleteEntities,
    /// Deletes the selected chunks.
    DeleteChunks,
    /// Fills the box with a block, or a palette of blocks mixed evenly.
    Fill(Vec<mctk_java::BlockState>),
    /// In the box, makes the blocks named `from` the block `to` (keeping the properties both
    /// have when `keep` is set).
    Replace { from: Vec<String>, to: Vec<mctk_java::BlockState>, keep: bool },
    /// Clears the box after it was copied.
    Cut,
    /// Places the copied box with its lowest north-west corner at `origin`.
    Paste { origin: [i32; 3], place: crate::edit::transform::Placement, with_air: bool },
    /// Paints a ball (or cube) of a block (air erases) around a block.
    /// `stroke`: going on with the brush stroke before (dragged), one step to undo with it.
    /// `palette`: the blocks mixed evenly (one is a single block); `only`: what it may paint over.
    Brush { center: [i32; 3], radius: i32, sphere: bool, palette: Vec<mctk_java::BlockState>, only: crate::edit::tools::BrushOnly, stroke: bool },
    /// Removes the one entity (mob, item...) standing at a place (the one selected).
    DeleteEntity([f64; 3]),
    /// Makes one block another (air removes it).
    SetBlock([i32; 3], mctk_java::BlockState),
    /// Sets properties of one block (waterlogged...), keeping what it holds.
    BlockProps([i32; 3], Vec<(String, String)>),
    /// Paints a biome (a Java id) on the 4 x 4 x 4 block cells from `lo` to `hi` (inclusive, in cells). `stroke`: going on with the
    /// strokes before (dragged), one step to undo.
    BiomeBrush { lo: [i32; 3], hi: [i32; 3], biome: String, stroke: bool },
    /// Changes what a block holds in its block entity: a container's lock, a beacon's powers.
    BlockEntity([i32; 3], crate::mob_edit::MobEdit),
    /// Moves the entity standing at a place to another.
    MoveEntity([f64; 3], [f64; 3]),
    /// Moves one block, with what it holds, to another place (air is left behind).
    MoveBlock([i32; 3], [i32; 3]),
    /// Turns the entity standing at a place to face a direction (yaw in degrees). `stroke`: going
    /// on with a turn begun before (dragged), one step to undo with it.
    SetYaw { at: [f64; 3], yaw: f32, stroke: bool },
    /// Puts a new mob (a Java id) on the entity standing at a place, to ride it.
    Ride([f64; 3], String),
    /// Turns a box of blocks `turns` quarter turns clockwise about its middle, in place. `stroke`:
    /// going on with a turn begun before (dragged), one step to undo.
    TurnBox { from: ([i32; 3], [i32; 3]), turns: u8, stroke: bool },
    /// Sets properties of every block in a box that has them (facing...), keeping the rest.
    BoxProps { bounds: ([i32; 3], [i32; 3]), props: Vec<(String, String)> },
    /// Moves a box (what was copied from it): it is cleared, and placed at `origin` as Paste would.
    MoveBox { from: ([i32; 3], [i32; 3]), origin: [i32; 3], place: crate::edit::transform::Placement, with_air: bool },
    /// Puts a new mob (a Java id) at a place (Java worlds).
    PlaceMob { at: [f64; 3], id: String },
    /// Puts a lingering potion cloud at a place (Java worlds).
    PlaceCloud { at: [f64; 3], cloud: crate::cloud::Cloud },
    /// Changes the cloud standing at a place to this one. `stroke`: going on with changes made
    /// before to it (one step to undo).
    UpdateCloud { at: [f64; 3], cloud: crate::cloud::Cloud, stroke: bool },
    /// Puts the mob standing at the second place on the one at the first, to ride it (Java).
    MountMob { mount: [f64; 3], path: Vec<usize>, rider: [f64; 3] },
    /// Puts a thing that stands on its own (armor stand, item frame, minecart...) in a block.
    PlaceEntity { cell: [i32; 3], id: String, facing: Option<u8> },
    /// Changes the entity standing at `at` (or the rider in `seat` of the mount there).
    Change { at: [f64; 3], path: Vec<usize>, change: EntityChange },
    /// Takes the rider in `seat` (or every one) off the mount at `mount`; with `delete`, removes them.
    Unmount { mount: [f64; 3], path: Vec<usize>, seat: Option<usize>, delete: bool },
}

impl EditTool {
    pub fn label(&self) -> &'static str {
        match self {
            EditTool::DeleteBlocks => t!("workspace.delete_blocks"),
            EditTool::DeleteEntities => t!("common.delete_entities"),
            EditTool::DeleteChunks => t!("workspace.delete_chunks"),
            EditTool::Fill(_) => t!("common.fill"),
            EditTool::Replace { .. } => t!("common.replace"),
            EditTool::Cut => t!("common.cut"),
            EditTool::Paste { .. } => t!("common.paste"),
            EditTool::Brush { .. } => t!("common.brush"),
            EditTool::DeleteEntity(_) => t!("workspace.delete_entity"),
            EditTool::SetBlock(..) => t!("workspace.change_block"),
            EditTool::BlockProps(..) => t!("workspace.change_block"),
            EditTool::BlockEntity(..) => t!("workspace.change_block"),
            EditTool::BiomeBrush { .. } => t!("workspace.paint_biome"),
            EditTool::MoveEntity(..) => t!("workspace.move_entity"),
            EditTool::MoveBlock(..) => t!("workspace.move_block"),
            EditTool::SetYaw { .. } => t!("workspace.turn_entity"),
            EditTool::Ride(..) => t!("workspace.add_rider"),
            EditTool::MoveBox { .. } => t!("common.move"),
            EditTool::TurnBox { .. } => t!("common.turn"),
            EditTool::BoxProps { .. } => t!("workspace.change_blocks"),
            EditTool::PlaceMob { .. } => t!("workspace.place_mob"),
            EditTool::PlaceCloud { .. } => t!("workspace.place_potion_cloud"),
            EditTool::UpdateCloud { .. } => t!("workspace.change_potion_cloud"),
            EditTool::MountMob { .. } => t!("workspace.add_rider"),
            EditTool::PlaceEntity { .. } => t!("common.place"),
            EditTool::Change { .. } => t!("workspace.change_entity"),
            EditTool::Unmount { delete: false, .. } => t!("common.unmount"),
            EditTool::Unmount { .. } => t!("workspace.delete_rider"),
        }
    }
}

/// The size of a file, or of everything in a folder.
fn dir_size(path: &Path) -> u64 {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| dir_size(&e.path())).sum(),
        Err(_) => 0,
    }
}

/// "12.3 MB", "640 KB".
fn human_size(bytes: u64) -> String {
    if bytes >= 1 << 20 { t!("workspace.mb", f64 = format!("{:.1}", bytes as f64 / (1 << 20) as f64)) } else { t!("workspace.kb", value = bytes.div_ceil(1024)) }
}

/// The chunks a box of blocks covers.
pub(crate) fn box_chunks(lo: [i32; 3], hi: [i32; 3]) -> Vec<(i32, i32)> {
    let mut v = Vec::new();
    for cz in lo[2].div_euclid(16)..=hi[2].div_euclid(16) {
        for cx in lo[0].div_euclid(16)..=hi[0].div_euclid(16) {
            v.push((cx, cz));
        }
    }
    v
}

/// The folder a Java region file is in: `region` (the chunks themselves), `entities` or `poi`.
fn region_folder(region: &Path) -> String {
    region.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The dimension of a Java region file, from its folder: the world's own, `DIM-1`, `DIM1`, or, since 26.1 (and for a
/// world's own dimensions before), `dimensions/<namespace>/<name>`.
fn region_dimension(region: &Path) -> String {
    let name = |p: Option<&Path>| p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = region.parent().and_then(Path::parent);
    let space = dir.and_then(Path::parent);
    match name(dir).as_str() {
        "DIM-1" => "minecraft:the_nether".into(),
        "DIM1" => "minecraft:the_end".into(),
        own if name(space.and_then(Path::parent)) == "dimensions" => format!("{}:{own}", name(space)),
        _ => "minecraft:overworld".into(),
    }
}

/// A console chunk's tags packed for its region, over the chunk `region` holds now (see
/// [`RawConsoleChunk::encode_over`]).
fn console_chunk_over(root: &NamedTag, region: &ConsoleRegion, lx: usize, lz: usize, codec: mctk_console::ChunkCodec, now: u32) -> Result<RawConsoleChunk, String> {
    RawConsoleChunk::encode_over(root, region, lx, lz, codec, now).map_err(|e| e.to_string())
}

/// The console dimension number for a dimension name (0, -1 the Nether, 1 the End).
fn console_dim(dim: &str) -> i32 {
    match dim {
        "minecraft:the_nether" => -1,
        "minecraft:the_end" => 1,
        _ => 0,
    }
}

/// A region file's position from its name (`r.-1.2.mca`).
fn region_pos(file: &Path) -> Option<mctk_anvil::RegionPos> {
    let name = file.file_name()?.to_str()?;
    let mut parts = name.strip_prefix("r.")?.strip_suffix(".mca")?.split('.');
    let x = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    Some(mctk_anvil::RegionPos { x, z })
}

/// A number no other tab has had, so a tab keeps its identity when tabs are reordered.
/// The entities region file beside a Java chunk region file (`<dimension>/entities/r.x.z.mca` for
/// `<dimension>/region/r.x.z.mca`); `None` for a region file not in a `region` folder.
fn entities_file(region: &Path) -> Option<PathBuf> {
    let dir = region.parent()?;
    let name = region.file_name()?;
    (dir.file_name()? == "region").then(|| dir.parent().unwrap_or(Path::new(".")).join("entities").join(name))
}

/// A Java chunk's entities, kept apart since 1.17 (in `entities/`): their list, empty when none
/// are saved (so some can be added). `None` for chunks from before, which hold their own, and when that file is there but cannot
/// be read: shown without them, the chunk leaves it alone when it is saved.
fn chunk_entities(region: &Path, x: i32, z: i32, chunk: &NamedTag) -> Option<Tag> {
    // 1.17 (data version 2724) moved them out.
    let version = chunk.tag.get("DataVersion").and_then(Tag::as_i64).unwrap_or(0);
    if version < 2724 {
        return None;
    }
    let file = entities_file(region)?;
    let (lx, lz) = ChunkPos::new(x, z).local();
    let stored = match Region::open(&file) {
        Err(mctk_anvil::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => None,
        r => r.ok()?.read_chunk(lx, lz).ok()?,
    };
    Some(match stored.as_ref().and_then(|s| s.tag.get("Entities")) {
        Some(list @ Tag::List(_)) => list.clone(),
        _ => Tag::List(List::new(TagType::Compound)),
    })
}

/// A short name for a file or record, for messages.
pub fn source_name(source: &DocSource) -> String {
    match source {
        DocSource::File(p) => p.file_name().unwrap_or_default().to_string_lossy().to_string(),
        DocSource::ConsoleEntry(n) => n.rsplit(['/', '\\']).next().unwrap_or(n).to_string(),
        DocSource::BedrockKey(k) => crate::db_browser::key_label(k),
        _ => t!("workspace.the_item").to_string(),
    }
}

fn next_uid() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A player turned in the World Explorer: a step of their own file's tab, opened behind it, which the next Undo there takes
/// back.
pub(crate) struct PlayerTurn {
    /// That tab, and its generation and the editing tools' as the turn left them (others: something was done since).
    pub doc: u64,
    pub tree: u64,
    pub tools: u64,
    /// Who it is, and where they stand.
    pub who: String,
    pub at: [f64; 3],
    /// How many turns of theirs there were one after another, each a step of that tab.
    pub steps: usize,
}

/// Which way the player of a player's file faces (a world's `level.dat` keeps its player under Data).
fn player_yaw(root: &Tag) -> Option<f32> {
    let p = if root.get("Pos").is_some() { root } else { root.get("Data")?.get("Player")? };
    p.get("Rotation").and_then(Tag::as_list).and_then(|l| l.get(0)).and_then(Tag::as_f64).map(|v| v as f32)
}

/// How the 3D view names the player whose file or record a document is (see `MctkPlayer`).
fn player_of(source: &DocSource) -> Option<String> {
    Some(match source {
        DocSource::File(p) => p.display().to_string(),
        DocSource::BedrockKey(k) => String::from_utf8_lossy(k).to_string(),
        DocSource::ConsoleEntry(name) => name.clone(),
        _ => return None,
    })
}

pub struct Doc {
    pub uid: u64,
    pub title: String,
    pub source: DocSource,
    format: Option<Format>,
    pub tree: NbtTree,
    /// Tree generation the styles were computed for.
    pub styled: Option<u64>,
    /// Last generation seen, and when it changed (styles wait for edits to settle).
    pub seen: (u64, f64),
    /// The tree generation the history clock last saw, and when (on `Workspace::op_clock`) the
    /// tree last changed, so Undo can tell what happened most recently.
    clock_seen: u64,
    stamp: u64,
    /// A Bedrock chunk's tab: its tags as they were read or saved (see `changed`).
    stored: Option<Tag>,
}

/// A change made to the files on the left, kept so the side panel's Undo and Redo can take it back.
#[derive(Clone, PartialEq)]
pub enum FileOp {
    Delete(DocSource),
    Rename(PathBuf, PathBuf),
}

impl Doc {
    /// Whether something was changed in one of the three lists that a Bedrock chunk's tab holds. (Only such a list is written: in a
    /// world that something else wrote to since, the others would go over newer ones.)
    fn changed(&self, list: &str) -> bool {
        self.stored.as_ref().is_some_and(|was| self.tree.deletes_in(list) || was.get(list) != self.tree.root.tag.get(list))
    }

    /// What the tab holds is what is stored now.
    fn note_stored(&mut self) {
        self.stored = matches!(self.source, DocSource::BedrockChunk { .. }).then(|| self.tree.root.tag.clone());
    }

    /// `FILE_TYPE` flags for style extensions.
    pub fn file_type(&self) -> u32 {
        use crate::info::file_type::*;
        let name = |s: &str| {
            let base = s
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(s)
                .to_ascii_lowercase();
            if base.starts_with("level.dat") {
                LEVEL
            } else if base.starts_with("map_") {
                MAP
            } else if base.starts_with("p_")
                || base.starts_with("player_")
                || base == "~local_player"
            {
                PLAYER
            } else {
                OTHER
            }
        };
        match &self.source {
            DocSource::File(p) => {
                let parent = p
                    .parent()
                    .and_then(|d| d.file_name())
                    .map(|n| n.to_string_lossy().to_ascii_lowercase());
                match parent.as_deref() {
                    Some("playerdata") => PLAYER,
                    Some("data")
                        if p.parent()
                            .and_then(|d| d.parent())
                            .is_some_and(|d| d.ends_with("players")) =>
                    {
                        PLAYER
                    }
                    _ => name(&p.to_string_lossy()),
                }
            }
            DocSource::BedrockKey(k) => name(&String::from_utf8_lossy(k)),
            DocSource::ConsoleEntry(e) if mctk_console::is_player_entry(e) => PLAYER,
            DocSource::ConsoleEntry(e) => name(e),
            DocSource::JavaChunk { .. }
            | DocSource::BedrockChunk { .. }
            | DocSource::ConsoleChunk { .. } => CHUNK,
        }
    }
}

pub struct Workspace {
    pub name: String,
    pub edition: UiEdition,
    /// Where the world came from.
    pub original: PathBuf,
    /// The folder or file being worked on (a copy when `copied`).
    pub path: PathBuf,
    pub copied: bool,
    /// The Xbox 360 `.bin` it was unpacked from, if it was. What is read and written here is the file unpacked from that, in the
    /// temporary folder: the world is saved once it is in the package again, or in another file of the user's.
    pub from_package: Option<PathBuf>,
    pub bedrock: Option<BedrockWorld>,
    pub console: Option<ConsoleSave>,
    pub docs: Vec<Doc>,
    pub active: Option<usize>,
    /// The DATABASE section's search (Bedrock).
    pub db_search: crate::db_browser::DbSearch,
    pub map: MapView,
    /// Where the camera's biome was last read (cell and edits generation), see `update_sky_biome`.
    sky_key: Option<([i32; 3], u64)>,
    /// A biome being set on a big box, and the blocks counted in the box selected (see `box_jobs`).
    pub biome_job: Option<crate::box_jobs::BiomeJob>,
    /// The last thing done in the World Explorer, when that was turning a player.
    pub(crate) player_turn: Option<PlayerTurn>,
    pub counted: Option<crate::box_jobs::Counted>,
    /// The dimension whose heights the explorer knows, whether it does, and the chunk last asked.
    pub shape_of: Option<(String, bool, (i32, i32))>,
    pub show_explorer: bool,
    /// The working copy differs from the original (e.g. after pruning).
    pub world_changed: bool,
    /// A Bedrock world's database is written again, compacted, on the next save (giving back
    /// the space the game leaves behind when it deletes records), even with nothing else changed.
    pub optimize_on_save: bool,
    pub expanded: HashSet<String>,
    /// The file or folder picked in the side panel (the target of its shortcuts).
    pub selected_file: Option<PathBuf>,
    /// A file or folder cut (`true`) or copied (`false`) in the side panel.
    pub file_clip: Option<(Vec<PathBuf>, bool)>,
    /// Every file or folder picked in the side panel (the one in `selected_file` is among them).
    pub selected_files: Vec<PathBuf>,
    /// The side panel's rows as drawn this frame and last frame, for range and drag selection.
    pub file_rows: Vec<(PathBuf, Rect)>,
    pub file_rows_prev: Vec<(PathBuf, Rect)>,
    /// A drag-select over the side panel in progress.
    pub file_marquee: Option<FileMarquee>,
    /// The file being renamed, and the name typed so far.
    pub renaming_file: Option<(PathBuf, String)>,
    /// Files renamed since the last save (the open ones with unsaved edits count too).
    pub edited_files: Vec<PathBuf>,
    /// Renames since the last save as (old, new), and the ones taken back (to redo).
    pub rename_log: Vec<(PathBuf, PathBuf)>,
    pub rename_redo: Vec<(PathBuf, PathBuf)>,
    /// File changes (deletes, renames) in the order made, each with its place on `op_clock`, and
    /// the ones undone, for the Undo and Redo buttons.
    pub ops: Vec<(u64, FileOp)>,
    pub ops_redo: Vec<(u64, FileOp)>,
    op_clock: u64,
    /// The last Undo took back a file change (so Redo brings that back first).
    last_undone_file: bool,
    /// Waiting for the user to confirm deleting this.
    pub pending_delete: Vec<DocSource>,
    /// Files and records deleted in the side panel but kept (red, faint) until the world is saved.
    pub gone: Vec<DocSource>,
    /// Files pasted since the last save, marked green in the side panel.
    pub fresh_files: Vec<PathBuf>,
    /// A tab with unsaved edits the user asked to close (its `uid`); waiting for their answer.
    pub pending_close: Option<u64>,
    /// How far the tab strip is scrolled, and the tab and tab count it last made room for.
    pub tab_scroll: f32,
    pub tab_seen: (Option<u64>, usize),
    /// A Bedrock database record or console archive entry picked in the side panel.
    pub selected_entry: Option<DocSource>,
    /// The rows that are not files on disk (console entries, Bedrock records) picked in the side
    /// panel, and where each was drawn this and last frame (for range and drag selection).
    pub selected_entries: Vec<DocSource>,
    pub entry_rows: Vec<(DocSource, Rect)>,
    pub entry_rows_prev: Vec<(DocSource, Rect)>,
    /// The row picked in the side panel when it is neither a file nor a record, by a key of its own (Settings and game
    /// rules, a chunk under its region). Nothing else is picked then, so the panel's shortcuts have nothing to act on.
    pub selected_row: Option<String>,
    /// Deletions made together are one step to undo.
    batch_open: bool,
    /// Records or entries were removed and the database or archive must be rewritten on save.
    db_dirty: bool,
    console_dirty: bool,
    /// Files put into the console game's save here (see `put_grf`) whose tab was not saved yet: closed without, they go with it.
    added: Vec<String>,
    /// The game rules' boxes in the World Explorer.
    pub grf_boxes: crate::grf_boxes::State,
    /// What the last file operation did, for the status line.
    pub file_note: String,
    backed_up: HashSet<PathBuf>,
    /// A file or record read for its right-click menu (a player's effects), and what it holds.
    pub peeked: Option<(DocSource, Option<mctk_nbt::Compound>)>,
    /// What the files that a save writes were like when they were read, or last written from here (see `changed_on_disk`).
    on_disk: Vec<(PathBuf, u64)>,
}

/// A file or folder, and what is in it now (see `safety::stamp`).
fn stamped(path: PathBuf) -> (PathBuf, u64) {
    let stamp = safety::stamp(&path);
    (path, stamp)
}

pub fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let (from, to) = (e.path(), dst.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else if e.file_type()?.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn file_label(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_string()
}

fn copy_any(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        copy_dir(src, dst)
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Where `p` is once `from` is at `to`, for that itself and what is in it.
fn moved(p: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let inside = p.strip_prefix(from).ok()?;
    // (Joined with nothing, a file's path would end like a folder's.)
    Some(if inside.as_os_str().is_empty() { to.to_path_buf() } else { to.join(inside) })
}

/// `name` in `dir`, or "name - Copy", "name - Copy (2)", â€¦ when that is taken.
fn unused_name(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let as_path = Path::new(name);
    let stem = as_path.file_stem().unwrap_or(name).to_string_lossy().to_string();
    let ext = as_path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 1.. {
        let tag = if n == 1 { t!("workspace.copy").to_string() } else { t!("workspace.copy_2", n = n) };
        let candidate = dir.join(format!("{stem}{tag}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

pub(crate) fn zip_dir(src: &Path, zip_path: &Path) -> std::io::Result<()> {
    let zipped = zip_into(src, std::fs::File::create(zip_path)?);
    if zipped.is_err() {
        // (Half of one is no backup.)
        let _ = std::fs::remove_file(zip_path);
    }
    zipped
}

fn zip_into(src: &Path, file: std::fs::File) -> std::io::Result<()> {
    let mut z = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir)? {
            let p = e?.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(src)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                z.start_file(rel, opts).map_err(std::io::Error::other)?;
                z.write_all(&std::fs::read(&p)?)?;
            }
        }
    }
    z.finish().map_err(std::io::Error::other)?;
    Ok(())
}

/// Unpacks a `.mcworld` into `dst` (an archive may hold the world inside one top-level folder: that folder is dropped).
fn unpack_mcworld(archive: &Path, dst: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).map_err(e)?).map_err(|e| e.to_string())?;
    let mut names: Vec<(usize, String)> = Vec::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if let (false, Some(n)) = (entry.is_dir(), entry.enclosed_name()) {
            names.push((i, n.to_string_lossy().replace('\\', "/")));
        }
    }
    let prefix = if names.iter().any(|(_, n)| n == "level.dat") {
        String::new()
    } else {
        names.iter().find_map(|(_, n)| n.strip_suffix("level.dat").filter(|p| p.ends_with('/')).map(str::to_string)).unwrap_or_default()
    };
    for (i, name) in names {
        let Some(rel) = name.strip_prefix(&prefix) else { continue };
        let out = dst.join(rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(e)?;
        }
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let mut f = std::fs::File::create(out).map_err(e)?;
        std::io::copy(&mut entry, &mut f).map_err(e)?;
    }
    Ok(())
}

/// Where the backup of `path` goes: `<name><suffix>` with the date and time of the save (before
/// the extension, for a zip), so every save keeps what it replaced and none is written over.
fn fresh_backup_name(path: &Path, suffix: &str) -> PathBuf {
    mctk_console::fresh_backup_path(path, suffix)
}

fn bedrock_nbt(bytes: &[u8]) -> Option<NamedTag> {
    mctk_nbt::from_bytes(bytes, Flavor::Bedrock).ok()
}

impl Workspace {
    /// Opens a world for the NBT Editor, copying it first when the settings ask for it.
    pub fn open(
        path: &Path,
        edition: UiEdition,
        settings: &Settings,
        copy_java: bool,
        copy_bedrock: bool,
    ) -> Result<Self, String> {
        let we = edition.world();
        db_back(path);
        // (Before any of it is read, so what is written while a big world is being read is seen to be new.)
        let on_disk = vec![stamped(path.to_path_buf())];
        let mut ws = Workspace {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            edition,
            original: path.to_path_buf(),
            path: path.to_path_buf(),
            copied: false,
            from_package: None,
            bedrock: None,
            console: None,
            docs: Vec::new(),
            db_search: Default::default(),
            active: None,
            map: MapView::new(path.to_path_buf(), we),
            sky_key: None,
            biome_job: None,
            player_turn: None,
            counted: None,
            shape_of: None,
            show_explorer: false,
            world_changed: false,
            optimize_on_save: false,
            expanded: HashSet::from(["level".to_string()]),
            selected_file: None,
            file_clip: None,
            selected_files: Vec::new(),
            file_rows: Vec::new(),
            file_rows_prev: Vec::new(),
            file_marquee: None,
            renaming_file: None,
            edited_files: Vec::new(),
            rename_log: Vec::new(),
            rename_redo: Vec::new(),
            ops: Vec::new(),
            ops_redo: Vec::new(),
            op_clock: 0,
            last_undone_file: false,
            pending_delete: Vec::new(),
            gone: Vec::new(),
            fresh_files: Vec::new(),
            pending_close: None,
            tab_scroll: 0.0,
            tab_seen: (None, 0),
            selected_entry: None,
            selected_entries: Vec::new(),
            selected_row: None,
            entry_rows: Vec::new(),
            entry_rows_prev: Vec::new(),
            batch_open: false,
            db_dirty: false,
            console_dirty: false,
            added: Vec::new(),
            grf_boxes: Default::default(),
            file_note: String::new(),
            peeked: None,
            backed_up: HashSet::new(),
            on_disk,
        };
        match edition {
            UiEdition::Java => {
                let w = mctk_java::JavaWorld::open(path).map_err(|e| e.to_string())?;
                ws.name = w.level.name.clone();
                if copy_java {
                    let dst = settings
                        .new_workspace("EDITOR", &ws.name)
                        .map_err(|e| e.to_string())?;
                    copy_dir(path, &dst).map_err(|e| e.to_string())?;
                    ws.path = dst;
                    ws.copied = true;
                }
            }
            UiEdition::Bedrock => {
                if path.is_file() {
                    // A .mcworld: unpacked straight into the working folder (not read whole, written out again
                    // and read again, which took most of a minute on a big world), then opened once.
                    let stem = path.file_stem().map_or_else(|| "World".to_string(), |s| s.to_string_lossy().into_owned());
                    let dst = settings.new_workspace("EDITOR", &stem).map_err(|e| e.to_string())?;
                    unpack_mcworld(path, &dst)?;
                    let w = BedrockWorld::open(&dst).map_err(|e| e.to_string())?;
                    ws.name = w.level_name_txt.clone().or_else(|| w.level.level_name().map(str::to_string)).unwrap_or(stem);
                    ws.path = dst;
                    ws.copied = true;
                    ws.bedrock = Some(w);
                } else {
                    let w = BedrockWorld::open(path).map_err(|e| e.to_string())?;
                    ws.name = w
                        .level_name_txt
                        .clone()
                        .or_else(|| w.level.level_name().map(str::to_string))
                        .unwrap_or(ws.name);
                    if copy_bedrock {
                        let dst = settings
                            .new_workspace("EDITOR", &ws.name)
                            .map_err(|e| e.to_string())?;
                        w.save_to_folder(&dst).map_err(|e| e.to_string())?;
                        ws.path = dst;
                        ws.copied = true;
                        ws.bedrock = Some(BedrockWorld::open(&ws.path).map_err(|e| e.to_string())?);
                    } else {
                        ws.bedrock = Some(w);
                    }
                }
            }
            _ => {
                let save = ConsoleSave::open(path).map_err(|e| e.to_string())?;
                // (Of a .bin, the map too reads the file unpacked from it: the package is as it was until the world is saved.)
                ws.from_package = mctk_console::unpacked_from(&save.source);
                if ws.from_package.is_some() {
                    ws.path = save.source.clone();
                }
                ws.console = Some(save);
            }
        }
        ws.map = MapView::new(ws.path.clone(), we);
        ws.on_disk.extend(ws.written_by_save().into_iter().skip(1).map(stamped));
        Ok(ws)
    }

    /// A pseudo-workspace holding one loose NBT file (More â†’ Open/New NBT File).
    pub fn for_file(path: &Path, name: &str) -> Workspace {
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut expanded = HashSet::new();
        expanded.insert("single".to_string());
        Workspace {
            name: name.to_string(),
            edition: UiEdition::Java,
            original: dir.clone(),
            path: dir.clone(),
            copied: false,
            from_package: None,
            bedrock: None,
            console: None,
            docs: Vec::new(),
            db_search: Default::default(),
            active: None,
            map: MapView::new(dir, crate::world::Edition::Java),
            sky_key: None,
            biome_job: None,
            player_turn: None,
            counted: None,
            shape_of: None,
            show_explorer: false,
            world_changed: false,
            optimize_on_save: false,
            expanded,
            selected_file: None,
            file_clip: None,
            selected_files: Vec::new(),
            file_rows: Vec::new(),
            file_rows_prev: Vec::new(),
            file_marquee: None,
            renaming_file: None,
            edited_files: Vec::new(),
            rename_log: Vec::new(),
            rename_redo: Vec::new(),
            ops: Vec::new(),
            ops_redo: Vec::new(),
            op_clock: 0,
            last_undone_file: false,
            pending_delete: Vec::new(),
            gone: Vec::new(),
            fresh_files: Vec::new(),
            pending_close: None,
            tab_scroll: 0.0,
            tab_seen: (None, 0),
            selected_entry: None,
            selected_entries: Vec::new(),
            selected_row: None,
            entry_rows: Vec::new(),
            entry_rows_prev: Vec::new(),
            batch_open: false,
            db_dirty: false,
            console_dirty: false,
            added: Vec::new(),
            grf_boxes: Default::default(),
            file_note: String::new(),
            peeked: None,
            backed_up: HashSet::new(),
            on_disk: Vec::new(),
        }
    }

    pub fn is_single_file(&self) -> bool {
        self.expanded.contains("single")
    }

    /// Everything a save writes: the world itself and, for one out of an Xbox 360 `.bin`, the file unpacked from it and the
    /// package. A file opened on its own is just that, not the folder it is in.
    pub fn written_by_save(&self) -> Vec<PathBuf> {
        if self.is_single_file() {
            return self.docs.iter().filter_map(|d| if let DocSource::File(p) = &d.source { Some(p.clone()) } else { None }).collect();
        }
        let mut all = vec![self.original.clone()];
        if let Some(file) = self.console_file()
            && !safety::overlaps(&file, &self.original)
        {
            all.push(file);
        }
        if self.is_xbox360()
            && let Some(package) = self.package()
            && !all.iter().any(|p| safety::overlaps(p, &package))
        {
            all.push(package);
        }
        all
    }

    /// Whether something else (the game, another program) wrote to the world since it was read or last written from here.
    pub fn changed_on_disk(&self) -> bool {
        // (What is no longer there has nothing newer in it, as the unpacked file once the temporary folder was tidied.)
        self.written_by_save().iter().any(|p| p.exists() && self.on_disk.iter().any(|(q, was)| q == p && *was != safety::stamp(p)))
    }

    /// What is on disk now is known here, or written from here.
    pub fn note_on_disk(&mut self) {
        let now = self.written_by_save().into_iter().map(stamped).collect();
        let was = std::mem::replace(&mut self.on_disk, now);
        // (A package on a drive that was taken out is still known as it was, for when it is back.)
        let away = self.from_package.as_ref().filter(|p| !p.is_file());
        self.on_disk.extend(was.into_iter().filter(|(p, _)| Some(p) == away));
    }

    /// What was written just now is not where the user has the world (of one out of a `.bin`, only the file unpacked from it was
    /// written): it is still to be saved.
    pub fn still_unsaved(&mut self) {
        self.world_changed = true;
        self.console_dirty |= self.from_package.is_some();
    }

    /// Whether something is being written in one of its tabs.
    pub fn is_written_in(&self) -> bool {
        self.docs.iter().any(|d| d.tree.is_written_in())
    }

    /// Before it is saved or closed: what is being written in its tabs counts as written.
    pub fn take_in_text(&mut self) {
        self.docs.iter_mut().for_each(|d| d.tree.take_in_text());
    }

    /// Does something that writes to the world's files at once, not with the next save (renaming one, pasting one): that is no
    /// change by something else. One there was before it still is.
    fn writing<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let known = !self.changed_on_disk();
        let out = run(self);
        if known {
            self.note_on_disk();
        }
        out
    }

    /// Puts `data` in the console save as the game rules file `name` (a new one when `name` is
    /// `None`) and opens it, unsaved: Save writes the save.
    pub fn put_grf(&mut self, name: Option<String>, data: Vec<u8>) -> Result<(), String> {
        // A world's own rules are laid out as the game writes them.
        let data = if name.as_deref().is_none_or(|n| n.ends_with("requiredGameRules.grf")) {
            mctk_console::grf_for_world(&data, None).map_err(|e| e.to_string())?
        } else {
            data
        };
        let (format, root) = nbt_view::load(&data)?;
        let save = self.console.as_mut().ok_or(t!("common.save_not_loaded"))?;
        let name = name.unwrap_or_else(|| {
            // The name the game looks for, else the first free one like it.
            (1..)
                .map(|i| if i == 1 { "requiredGameRules.grf".to_string() } else { format!("GameRules{i}.grf") })
                .find(|n| save.archive.get(n).is_none())
                .unwrap_or_default()
        });
        let newest = save.archive.entries.iter().map(|e| e.timestamp).max().unwrap_or(0);
        // Until they are saved, only their tab has them: the save keeps what is there.
        let was = match save.archive.entries.iter_mut().find(|e| e.name == name) {
            Some(e) => Some(std::mem::replace(&mut e.data, data)),
            None => {
                save.archive.entries.push(mctk_console::ArchiveEntry::new(name.clone(), data, newest));
                self.added.push(name.clone());
                None
            }
        };
        let source = DocSource::ConsoleEntry(name.clone());
        let opened = self.open_doc(source.clone());
        if let (Some(was), Some(s)) = (was, &mut self.console) {
            s.archive.entries.iter_mut().filter(|e| e.name == name).for_each(|e| e.data = was.clone());
        }
        if opened.is_err() {
            self.take_back(&name);
        }
        opened?;
        if let Some(d) = self.docs.iter_mut().find(|d| d.source == source) {
            d.format = Some(format);
            d.tree = NbtTree::new(root);
            d.tree.mark_unsaved();
        }
        Ok(())
    }

    /// A file that was put into the console game's save here and never saved is out of it again.
    fn take_back(&mut self, name: &str) {
        if let Some(at) = self.added.iter().position(|n| n == name) {
            self.added.remove(at);
            if let Some(s) = &mut self.console {
                s.archive.entries.retain(|e| e.name != name);
            }
        }
    }

    /// Adds a document for a file that does not exist yet ("New NBT File").
    pub fn push_new_doc(&mut self, path: PathBuf, tree: NbtTree) {
        let format = if is_grf_name(&path.to_string_lossy()) {
            Format::Grf(mctk_console::GrfPacking::new(mctk_console::Platform::Ps3))
        } else {
            Format::Java(Compression::Gzip)
        };
        self.docs.push(Doc {
            uid: next_uid(),
            title: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            source: DocSource::File(path),
            format: Some(format),
            tree,
            styled: None,
            seen: (0, 0.0),
            clock_seen: 0,
            stamp: 0,
            stored: None,
        });
        self.active = Some(self.docs.len() - 1);
    }

    /// `EDITION` value for style extensions.
    pub fn style_edition(&self) -> i64 {
        match self.edition {
            UiEdition::Java => crate::info::edition::JAVA,
            UiEdition::Bedrock => crate::info::edition::BEDROCK,
            _ => crate::info::edition::CONSOLE,
        }
    }

    pub fn dirty(&self) -> bool {
        self.world_changed || !self.gone.is_empty() || self.docs.iter().any(|d| d.tree.dirty) || self.has_edits() || self.optimize_on_save
    }

    /// Whether the World Explorer's tools changed anything not saved yet.
    pub fn has_edits(&self) -> bool {
        self.map.edits.read().is_ok_and(|l| l.is_dirty())
    }

    /// Whether a file or record is marked deleted (or sits inside a deleted folder).
    pub fn is_gone(&self, source: &DocSource) -> bool {
        self.gone.iter().any(|g| match (g, source) {
            (DocSource::File(folder), DocSource::File(p)) => p.starts_with(folder),
            _ => g == source,
        })
    }

    /// Marks a file or record deleted; it goes when the world is saved.
    pub fn mark_deleted(&mut self, source: DocSource) {
        if self.is_gone(&source) {
            return;
        }
        if let DocSource::File(folder) = &source {
            self.gone.retain(|g| !matches!(g, DocSource::File(p) if p.starts_with(folder)));
        }
        self.gone.push(source.clone());
        self.record(FileOp::Delete(source));
    }

    /// Changes made between `begin_batch` and `end_batch` are one step for Undo and Redo.
    pub fn begin_batch(&mut self) {
        self.op_clock += 1;
        self.batch_open = true;
    }

    pub fn end_batch(&mut self) {
        self.batch_open = false;
    }

    /// Remembers a file change for the Undo button; a new change ends any Redo.
    fn record(&mut self, op: FileOp) {
        if !self.batch_open {
            self.op_clock += 1;
        }
        self.ops.push((self.op_clock, op));
        self.ops_redo.clear();
    }

    /// The deleted entry that covers `source` (itself, or the folder it is in).
    pub fn gone_root(&self, source: &DocSource) -> Option<DocSource> {
        self.gone
            .iter()
            .find(|g| match (g, source) {
                (DocSource::File(folder), DocSource::File(p)) => p.starts_with(folder),
                _ => *g == source,
            })
            .cloned()
    }

    pub fn restore_deleted(&mut self, source: &DocSource) {
        self.gone.retain(|g| g != source);
        self.ops.retain(|(_, op)| *op != FileOp::Delete(source.clone()));
    }

    /// Whether a file is changed: renamed since the last save, or open with unsaved edits.
    pub fn is_edited(&self, path: &Path) -> bool {
        self.edited_files.iter().any(|f| f == path)
            || self
                .docs
                .iter()
                .any(|d| d.tree.dirty && matches!(&d.source, DocSource::File(p) if p == path))
    }

    /// Renames a file or folder in place. Open tabs, the selection and the open folders follow.
    pub fn rename_file(&mut self, path: &Path, new_name: &str) -> Result<String, String> {
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.contains(['/', '\\']) {
            return Err(t!("workspace.that_name_is_empty_or_not_allowed").into());
        }
        let Some(parent) = path.parent() else {
            return Err(t!("workspace.that_cannot_be_renamed").into());
        };
        let target = parent.join(new_name);
        if target == path {
            return Ok(String::new());
        }
        self.move_to(path, &target)?;
        self.record(FileOp::Rename(path.to_path_buf(), target.clone()));
        self.rename_log.push((path.to_path_buf(), target));
        self.rename_redo.clear();
        Ok(t!("workspace.renamed_to", new_name = new_name))
    }

    /// Moves the file or folder and carries everything that points at it along.
    fn move_to(&mut self, path: &Path, target: &Path) -> Result<(), String> {
        // (Undoing a rename, something else may have that name by now: it would be written over.)
        if target.exists() {
            return Err(t!("common.that_name_is_already_used").into());
        }
        let new_name = target.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.writing(|_| std::fs::rename(path, target)).map_err(|e| e.to_string())?;
        for d in &mut self.docs {
            if matches!(&d.source, DocSource::File(p) if p == path) {
                d.title = new_name.clone();
            }
        }
        self.follow(path, target);
        if !self.is_fresh(target) {
            self.edited_files.push(target.to_path_buf());
        }
        self.world_changed = true;
        Ok(())
    }

    /// The file or folder at `path` is at `target` now: all that points at it, or at something in it, does so there.
    fn follow(&mut self, path: &Path, target: &Path) {
        let mut files: Vec<&mut PathBuf> = [&mut self.selected_files, &mut self.fresh_files, &mut self.edited_files].into_iter().flatten().collect();
        files.extend(&mut self.selected_file);
        files.extend(self.file_clip.iter_mut().flat_map(|(cut, _)| cut));
        files.extend(self.docs.iter_mut().filter_map(|d| match &mut d.source {
            DocSource::File(p) | DocSource::JavaChunk { region: p, .. } => Some(p),
            _ => None,
        }));
        // (What is marked deleted too. Left behind, the mark would be that of whatever comes to its old place.)
        files.extend(self.gone.iter_mut().filter_map(|g| if let DocSource::File(p) = g { Some(p) } else { None }));
        let (mut renames, ops) = (Vec::new(), self.ops.iter_mut().chain(&mut self.ops_redo));
        for (_, op) in ops {
            match op {
                FileOp::Delete(DocSource::File(p)) => files.push(p),
                FileOp::Delete(_) => {}
                FileOp::Rename(old, new) => renames.extend([old, new]),
            }
        }
        // (A rename is between two names of one thing: those change only with a folder it is in.)
        renames.extend(self.rename_log.iter_mut().chain(&mut self.rename_redo).flat_map(|(old, new)| [old, new]));
        files.extend(renames.into_iter().filter(|p| p.as_path() != path));
        for p in files {
            if let Some(now) = moved(p, path, target) {
                *p = now;
            }
        }
        // Folders that were open stay open under their new name.
        let (old_key, new_key) = (path.display().to_string(), target.display().to_string());
        let reopened: Vec<String> = self
            .expanded
            .iter()
            .filter(|k| k.starts_with(&old_key))
            .cloned()
            .collect();
        for k in reopened {
            self.expanded.remove(&k);
            self.expanded.insert(format!("{new_key}{}", &k[old_key.len()..]));
        }
    }

    /// What the side panel's Undo and Redo do for a file: the open tab's own history first, then
    /// a rename.
    pub fn file_can_undo(&self, path: &Path) -> bool {
        self.doc_at(path).is_some_and(|d| d.tree.can_undo())
            || self.rename_log.iter().any(|(_, new)| new == path)
    }

    pub fn file_can_redo(&self, path: &Path) -> bool {
        self.doc_at(path).is_some_and(|d| d.tree.can_redo())
            || self.rename_redo.iter().any(|(old, _)| old == path)
    }

    fn doc_at(&self, path: &Path) -> Option<&Doc> {
        self.docs
            .iter()
            .find(|d| matches!(&d.source, DocSource::File(p) if p == path))
    }

    pub fn file_undo(&mut self, path: &Path) -> Result<(), String> {
        if let Some(d) = self
            .docs
            .iter_mut()
            .find(|d| matches!(&d.source, DocSource::File(p) if p == path) && d.tree.can_undo())
        {
            d.tree.undo();
            return Ok(());
        }
        if let Some(i) = self.rename_log.iter().rposition(|(_, new)| new == path) {
            let (old, new) = self.rename_log[i].clone();
            self.move_to(&new, &old)?;
            self.rename_log.remove(i);
            self.edited_files.retain(|f| *f != old);
            self.ops.retain(|(_, op)| *op != FileOp::Rename(old.clone(), new.clone()));
            self.rename_redo.push((old, new));
        }
        Ok(())
    }

    pub fn file_redo(&mut self, path: &Path) -> Result<(), String> {
        if let Some(d) = self
            .docs
            .iter_mut()
            .find(|d| matches!(&d.source, DocSource::File(p) if p == path) && d.tree.can_redo())
        {
            d.tree.redo();
            return Ok(());
        }
        if let Some(i) = self.rename_redo.iter().rposition(|(old, _)| old == path) {
            let (old, new) = self.rename_redo[i].clone();
            self.move_to(&old, &new)?;
            self.rename_redo.remove(i);
            // (A step like any other again, for the side panel's Undo.)
            let op = FileOp::Rename(old.clone(), new.clone());
            self.ops_redo.retain(|(_, o)| *o != op);
            self.op_clock += 1;
            self.ops.push((self.op_clock, op));
            self.rename_log.push((old, new));
        }
        Ok(())
    }

    /// Notes edits the open tabs have had since the last call, so Undo can order them against
    /// file changes. Call once a frame.
    pub fn sync_clock(&mut self) {
        let mut faces = Vec::new();
        for d in &mut self.docs {
            if d.tree.generation != d.clock_seen {
                d.clock_seen = d.tree.generation;
                self.op_clock += 1;
                d.stamp = self.op_clock;
                faces.extend(player_of(&d.source).zip(player_yaw(&d.tree.root.tag)));
            }
        }
        faces.into_iter().for_each(|(who, yaw)| self.player_faces(&who, yaw));
    }

    /// A player turned in the World Explorer is shown there facing the way their document says now: the turn may have been taken
    /// back in their own tab, or another one typed there.
    fn player_faces(&mut self, who: &str, yaw: f32) {
        if !self.map.edits.read().is_ok_and(|l| l.turns.get(who).is_some_and(|t| t.0 != yaw)) {
            return;
        }
        let at = self.map.edits.write().ok().and_then(|mut l| l.turns.get_mut(who).map(|t| (t.0 = yaw, t.1).1));
        if let Some(at) = at {
            self.map.player_turned(at);
        }
    }

    /// The document whose tag edits Undo and Redo go through: the open tab's; in the World
    /// Explorer the game rules file its box tools change, while one of them is in hand.
    fn history_index(&self) -> Option<usize> {
        if self.show_explorer { crate::grf_boxes::document(self) } else { self.active.filter(|i| *i < self.docs.len()) }
    }

    fn history_doc(&self) -> Option<&Doc> {
        self.history_index().and_then(|i| self.docs.get(i))
    }

    /// Whether the Undo button has anything to take back: the open tab's tag edits or a file
    /// change on the left.
    pub fn can_undo_any(&self) -> bool {
        self.turned_player().is_some() || self.edit_history(false) || self.history_doc().is_some_and(|d| d.tree.can_undo()) || !self.ops.is_empty()
    }

    pub fn can_redo_any(&self) -> bool {
        self.edit_history(true) || self.history_doc().is_some_and(|d| d.tree.can_redo()) || !self.ops_redo.is_empty()
    }

    /// In the World Explorer: the tab of the player just turned, while nothing was done since.
    pub(crate) fn turned_player(&self) -> Option<usize> {
        let t = self.player_turn.as_ref().filter(|_| self.show_explorer && self.grf_boxes.tool.is_none())?;
        let tools = self.map.edits.read().map_or(0, |l| l.generation);
        self.docs.iter().position(|d| tools == t.tools && d.uid == t.doc && d.tree.generation == t.tree && d.tree.can_undo())
    }

    /// In the World Explorer: whether its tools have a step to undo (or redo). (Not those for the
    /// game rules' boxes, whose steps are their file's.)
    fn edit_history(&self, redo: bool) -> bool {
        self.show_explorer && self.grf_boxes.tool.is_none() && self.map.edits.read().is_ok_and(|l| if redo { l.can_redo() } else { l.can_undo() })
    }

    /// Takes back whichever happened last, a tag edit in the open tab or a file change (in the
    /// World Explorer, its tools' last step). Returns what was undone, to tell the user.
    pub fn undo_any(&mut self) -> Result<String, String> {
        if let Some(i) = self.turned_player() {
            let turn = self.player_turn.take();
            self.docs[i].tree.undo();
            if let (Some(t), Some(yaw)) = (turn, player_yaw(&self.docs[i].tree.root.tag)) {
                if let Ok(mut l) = self.map.edits.write() {
                    l.turns.insert(t.who.clone(), (yaw, t.at));
                }
                self.map.player_turned(t.at);
                // (Turned more than once: the next Undo is for the turn before.)
                if t.steps > 1 {
                    self.player_turn = Some(PlayerTurn { tree: self.docs[i].tree.generation, steps: t.steps - 1, ..t });
                }
            }
            return Ok(std::mem::take(&mut self.docs[i].tree.status));
        }
        if self.edit_history(false) {
            return Ok(self.undo_edit(false).unwrap_or_default());
        }
        let tag = self.history_doc().filter(|d| d.tree.can_undo()).map(|d| d.stamp);
        let file = self.ops.last().map(|(s, _)| *s);
        if file.is_some() && file > tag {
            let stamp = file.unwrap_or_default();
            self.last_undone_file = true;
            let mut notes = Vec::new();
            while let Some((_, op)) = self.ops.last().filter(|(s, _)| *s == stamp).cloned() {
                notes.push(match &op {
                    FileOp::Delete(source) => {
                        self.gone.retain(|g| g != source);
                        t!("common.restored", value = source_name(source))
                    }
                    FileOp::Rename(old, new) => {
                        let back = self.move_to(new, old);
                        // (What is no longer there never can be: the step goes, or Undo would come no further than this one.)
                        if back.is_err() && !new.exists() {
                            self.ops.pop();
                        }
                        back?;
                        self.rename_log.retain(|(o, n)| !(o == old && n == new));
                        self.edited_files.retain(|f| f != old);
                        self.rename_redo.push((old.clone(), new.clone()));
                        t!("workspace.renamed_back_to", value = old.file_name().unwrap_or_default().to_string_lossy())
                    }
                });
                self.ops.pop();
                self.ops_redo.push((stamp, op));
            }
            return Ok(match notes.len() {
                1 => notes.remove(0),
                n => t!("workspace.restored_items", n = n),
            });
        }
        if let Some(i) = self.history_index().filter(|_| tag.is_some()) {
            if let Some(d) = self.docs.get_mut(i) {
                d.tree.undo();
                self.last_undone_file = false;
                return Ok(std::mem::take(&mut d.tree.status));
            }
        }
        Ok(String::new())
    }

    pub fn redo_any(&mut self) -> Result<String, String> {
        if self.edit_history(true) {
            return Ok(self.undo_edit(true).unwrap_or_default());
        }
        let tag = self.history_doc().is_some_and(|d| d.tree.can_redo());
        let file = !self.ops_redo.is_empty();
        if file && (!tag || self.last_undone_file) {
            let stamp = self.ops_redo.last().map(|(s, _)| *s).unwrap_or_default();
            let mut notes = Vec::new();
            while let Some((_, op)) = self.ops_redo.last().filter(|(s, _)| *s == stamp).cloned() {
                notes.push(match &op {
                    FileOp::Delete(source) => {
                        self.gone.push(source.clone());
                        t!("workspace.deleted_again", value = source_name(source))
                    }
                    FileOp::Rename(old, new) => {
                        let again = self.move_to(old, new);
                        if again.is_err() && !old.exists() {
                            self.ops_redo.pop();
                        }
                        again?;
                        self.rename_redo.retain(|(o, n)| !(o == old && n == new));
                        self.rename_log.push((old.clone(), new.clone()));
                        t!("workspace.renamed_to_2", value = new.file_name().unwrap_or_default().to_string_lossy())
                    }
                });
                self.ops_redo.pop();
                self.ops.push((stamp, op));
            }
            return Ok(match notes.len() {
                1 => notes.remove(0),
                n => t!("workspace.deleted_items_again", n = n),
            });
        }
        if tag {
            if let Some(i) = self.history_index() {
                if let Some(d) = self.docs.get_mut(i) {
                    d.tree.redo();
                    return Ok(std::mem::take(&mut d.tree.status));
                }
            }
        }
        Ok(String::new())
    }

    /// Whether a file was pasted since the last save (or is inside a folder that was).
    pub fn is_fresh(&self, path: &Path) -> bool {
        self.fresh_files.iter().any(|f| path.starts_with(f))
    }

    /// Carries out the deletions that were waiting for a save; tabs open on them close. (When one cannot be, it and those
    /// after it go on waiting.)
    fn apply_deletions(&mut self, held: &mut Unwritten) -> Result<(), String> {
        while let Some(source) = self.gone.first().cloned() {
            while let Some(i) = self.docs.iter().position(|d| match &source {
                DocSource::File(folder) => d.source.file().is_some_and(|p| p.starts_with(folder)),
                _ => d.source == source,
            }) {
                self.close_doc(i);
            }
            let entry = match (&source, &self.console) {
                (DocSource::ConsoleEntry(name), Some(s)) => s.archive.entries.iter().position(|e| e.name == *name).map(|at| (at, s.archive.entries[at].clone())),
                _ => None,
            };
            let record = match (&source, &self.bedrock) {
                (DocSource::BedrockKey(k), Some(w)) => Some((k.clone(), w.db.entries.get(k).cloned())),
                _ => None,
            };
            self.delete_source(&source)?;
            held.removed.extend(entry);
            held.records.extend(record);
            self.gone.remove(0);
        }
        Ok(())
    }

    // -------------------------------------------------------------- sources

    pub fn level_source(&self) -> DocSource {
        match self.edition {
            UiEdition::Java | UiEdition::Bedrock => DocSource::File(self.path.join("level.dat")),
            _ => DocSource::ConsoleEntry("level.dat".into()),
        }
    }

    /// (label, source) for player data.
    pub fn players(&self) -> Vec<(String, DocSource)> {
        let mut out = Vec::new();
        match self.edition {
            UiEdition::Java => {
                out = java_players(&self.path);
            }
            UiEdition::Bedrock => {
                if let Some(w) = &self.bedrock {
                    for k in w.db.entries.keys() {
                        if is_bedrock_player_key(k) {
                            out.push((
                                String::from_utf8_lossy(k).to_string(),
                                DocSource::BedrockKey(k.clone()),
                            ));
                        }
                    }
                }
            }
            _ => {
                if let Some(s) = &self.console {
                    for e in &s.archive.entries {
                        // Listed by the identifier the save uses for the player (the account
                        // number, or `P_<machine>_<user>_` on PS3), wherever the game put the file.
                        if mctk_console::is_player_entry(&e.name) {
                            out.push((mctk_console::player_id(&e.name).to_string(), DocSource::ConsoleEntry(e.name.clone())));
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The `UUID` a console save keeps inside a player's file (their name or identifier as the
    /// game wrote it), if the file has one.
    pub fn console_player_uuid(&self, entry: &str) -> Option<String> {
        let e = self.console.as_ref()?.archive.get(entry)?;
        let (_, raw) = mctk_nbt::decompress(&e.data).ok()?;
        let root = mctk_nbt::from_bytes(&raw, Flavor::Java).ok()?;
        match root.tag.as_compound()?.get("UUID")? {
            Tag::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    }

    pub fn maps(&self) -> Vec<(String, DocSource)> {
        let mut out = Vec::new();
        match self.edition {
            UiEdition::Java => {
                let mut stack = vec![self.path.join("data")];
                while let Some(d) = stack.pop() {
                    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                        let p = e.path();
                        let n = e.file_name().to_string_lossy().to_string();
                        if p.is_dir() {
                            stack.push(p);
                        } else if n.starts_with("map_") && n.ends_with(".dat") {
                            out.push((n.trim_end_matches(".dat").to_string(), DocSource::File(p)));
                        }
                    }
                }
            }
            UiEdition::Bedrock => {
                if let Some(w) = &self.bedrock {
                    for k in w.db.entries.keys().filter(|k| k.starts_with(b"map_")) {
                        out.push((
                            String::from_utf8_lossy(k).to_string(),
                            DocSource::BedrockKey(k.clone()),
                        ));
                    }
                }
            }
            _ => {
                if let Some(s) = &self.console {
                    for e in s
                        .archive
                        .entries
                        .iter()
                        .filter(|e| e.name.starts_with("data/map_"))
                    {
                        out.push((
                            e.name.trim_start_matches("data/").to_string(),
                            DocSource::ConsoleEntry(e.name.clone()),
                        ));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The source for the chunk at (x, z) in the map's current dimension.
    pub fn chunk_source(&self, x: i32, z: i32) -> Option<DocSource> {
        let dim = self.map.dimension.as_str();
        match self.edition {
            UiEdition::Java => {
                let w = mctk_java::JavaWorld::open(&self.path).ok()?;
                let d = w.dimension(dim)?;
                let region = d
                    .region_dir()
                    .join(ChunkPos::new(x, z).region().file_name());
                region
                    .is_file()
                    .then_some(DocSource::JavaChunk { region, x, z })
            }
            UiEdition::Bedrock => {
                let id = match dim {
                    "minecraft:the_nether" => 1,
                    "minecraft:the_end" => 2,
                    _ => 0,
                };
                Some(DocSource::BedrockChunk { dim: id, x, z })
            }
            _ => {
                let s = self.console.as_ref()?;
                let want = match dim {
                    "minecraft:the_nether" => -1,
                    "minecraft:the_end" => 1,
                    _ => 0,
                };
                let entry = s
                    .archive
                    .regions()
                    .into_iter()
                    .find(|(d, rx, rz, _)| {
                        *d == want && *rx == x.div_euclid(32) && *rz == z.div_euclid(32)
                    })?
                    .3
                    .name
                    .clone();
                Some(DocSource::ConsoleChunk { entry, x, z })
            }
        }
    }

    /// Writes a Bedrock chunk's tags back to the records they were gathered from: its block
    /// entities and pending ticks to the chunk's own records, and each entity to its record
    /// (found by its `UniqueID` among those the chunk lists), the chunk's list made to match.
    /// An entity with no record yet goes in the chunk's old entity record when it has one, else
    /// gets a record of its own. One no longer there has its record removed.
    /// (`changed`: which of the three, block entities, ticks and entities. The others stay as they are.)
    fn save_bedrock_chunk(&mut self, dim: i32, x: i32, z: i32, root: &NamedTag, changed: [bool; 3], held: &mut Unwritten) -> Result<(), String> {
        let w = self.bedrock.as_mut().ok_or(t!("workspace.world_not_loaded"))?;
        let d = mctk_bedrock::Dimension::from_id(dim).ok_or(t!("workspace.bad_dimension"))?;
        let key = |tag| ChunkKey { x, z, dimension: d, tag, subchunk: None }.encode();
        let list = |name: &str| -> Vec<Compound> {
            root.tag.get(name).and_then(Tag::as_list).map(|l| l.iter().filter_map(Tag::as_compound).cloned().collect()).unwrap_or_default()
        };
        let bytes = |c: &Compound| mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c.clone()) }, Flavor::Bedrock).map_err(|e| e.to_string());
        let joined = |items: &[Compound]| -> Result<Vec<u8>, String> {
            let mut out = Vec::new();
            for c in items {
                out.extend(bytes(c)?);
            }
            Ok(out)
        };
        for (name, tag, changed) in [("BlockEntities", ChunkTag::BlockEntity, changed[0]), ("PendingTicks", ChunkTag::PendingTicks, changed[1])] {
            if changed {
                let items = list(name);
                held.put(&mut w.db.entries, key(tag), if items.is_empty() { None } else { Some(joined(&items)?) });
            }
        }
        if !changed[2] {
            return Ok(());
        }
        // The entities' own records, by the `UniqueID` each holds.
        let digp = Key::ActorDigest { x, z, dimension: d }.encode();
        let listed: Vec<Vec<u8>> = w.db.get(&digp).unwrap_or_default().chunks_exact(8).map(<[u8]>::to_vec).collect();
        let mut by_id: std::collections::HashMap<i64, Vec<u8>> = std::collections::HashMap::new();
        for uid in &listed {
            let id = w.db.get(&Key::Actor(uid.clone()).encode()).and_then(bedrock_nbt).and_then(|t| t.tag.get("UniqueID").and_then(Tag::as_i64));
            if let Some(id) = id {
                by_id.insert(id, uid.clone());
            }
        }
        let had_old = w.db.get(&key(ChunkTag::Entity)).is_some();
        let (mut kept, mut old) = (Vec::new(), Vec::new());
        for a in list("Entities") {
            let id = a.get("UniqueID").and_then(Tag::as_i64);
            let uid = match id.and_then(|i| by_id.get(&i).cloned()) {
                Some(uid) => uid,
                None if had_old => {
                    old.push(a);
                    continue;
                }
                // New here: a record of its own, named by its id.
                None => id.unwrap_or_else(|| kept.len() as i64 + 1).to_le_bytes().to_vec(),
            };
            held.put(&mut w.db.entries, Key::Actor(uid.clone()).encode(), Some(bytes(&a)?));
            kept.push(uid);
        }
        for uid in listed.iter().filter(|u| !kept.contains(u)) {
            held.put(&mut w.db.entries, Key::Actor(uid.clone()).encode(), None);
        }
        held.put(&mut w.db.entries, digp, if kept.is_empty() { None } else { Some(kept.concat()) });
        if had_old {
            held.put(&mut w.db.entries, key(ChunkTag::Entity), if old.is_empty() { None } else { Some(joined(&old)?) });
        }
        Ok(())
    }

    /// Before saving a Java chunk shown with its entities (see `chunk_entities`): the chunk
    /// without them, its `Entities` written to the entities file they came from (one made for it
    /// when there was none and it now has some).
    fn split_entities(&mut self, region: &Path, x: i32, z: i32, mut root: NamedTag, now: u32) -> Result<NamedTag, String> {
        // (Its folder may be called something else by now: the entities are still beside it. What is in a file of entities has no blocks.)
        let blocks = ["sections", "Level"].iter().any(|k| root.tag.get(k).is_some());
        let beside = || Some(region.parent()?.parent()?.join("entities").join(region.file_name()?)).filter(|f| blocks && f.starts_with(&self.path));
        let Some(file) = entities_file(region).or_else(beside) else { return Ok(root) };
        let Some(Tag::List(list)) = root.tag.as_compound_mut().and_then(|c| c.shift_remove("Entities")) else { return Ok(root) };
        let pos = ChunkPos::new(x, z);
        let (lx, lz) = pos.local();
        let old = self.region_at(&file)?;
        let stored = old.as_ref().map(|r| r.read_chunk(lx, lz)).transpose().map_err(|e| e.to_string())?.flatten();
        if stored.is_none() && list.is_empty() {
            return Ok(root);
        }
        let mut record = match stored {
            Some(NamedTag { tag: Tag::Compound(c), .. }) => c,
            _ => {
                let mut c = Compound::new();
                let version = root.tag.get("DataVersion").and_then(Tag::as_i64).unwrap_or(0) as i32;
                c.insert("DataVersion".into(), Tag::Int(version));
                c.insert("Position".into(), Tag::IntArray(vec![x, z]));
                c
            }
        };
        record.insert("Entities".into(), Tag::List(list));
        let record = NamedTag { name: String::new(), tag: Tag::Compound(record) };
        let mut b = old.as_ref().map(RegionBuilder::from_region).transpose().map_err(|e| e.to_string())?.unwrap_or_default();
        b.set(lx, lz, Some(RawChunk::encode(&record, ChunkCompression::Zlib, now).map_err(|e| e.to_string())?));
        self.put_region(&file, &b, pos)?;
        Ok(root)
    }

    // -------------------------------------------------------------- documents

    fn load(&self, source: &DocSource) -> Result<(String, Option<Format>, NamedTag, bool), String> {
        // A chunk the World Explorer's tools changed opens once those changes are saved (the
        // tab would show it as it was).
        match source {
            DocSource::File(p) => {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
                let (f, root) = nbt_view::load(&bytes).map_err(|e| not_nbt(&name, &e.to_string()))?;
                Ok((
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    Some(f),
                    root,
                    false,
                ))
            }
            DocSource::JavaChunk { region, x, z } => {
                let r = Region::open(region).map_err(|e| e.to_string())?;
                let (lx, lz) = ChunkPos::new(*x, *z).local();
                let mut root = r.read_chunk(lx, lz).map_err(|e| e.to_string())?.ok_or(t!("workspace.that_chunk_is_not_stored"))?;
                // The same kind of file holds a chunk's entities (in `entities/`).
                let entities = region.parent().and_then(|d| d.file_name()).is_some_and(|n| n == "entities");
                let title = if entities { t!("workspace.entities", x = x, z = z) } else { t!("common.chunk", x = x, z = z) };
                // Since 1.17 a chunk's mobs, items and other entities are kept apart, in
                // `entities/`: shown here among the chunk's tags, as `Entities`, and put back
                // there on saving (see `split_entities`).
                if !entities {
                    if let Some(list) = chunk_entities(region, *x, *z, &root) {
                        if let Some(c) = root.tag.as_compound_mut() {
                            c.insert("Entities".into(), list);
                        }
                    }
                }
                Ok((title, None, root, false))
            }
            DocSource::BedrockKey(k) => {
                let w = self.bedrock.as_ref().ok_or(t!("workspace.world_not_loaded"))?;
                let v = w.db.get(k).ok_or(t!("workspace.record_not_found"))?;
                // Records that are not one NBT tree open to be looked at only.
                let (root, read_only) = crate::db_browser::read_record(v);
                Ok((
                    crate::db_browser::key_label(k),
                    Some(Format::Bedrock(None)),
                    root,
                    read_only,
                ))
            }
            DocSource::BedrockChunk { dim, x, z } => {
                let root = self.bedrock_chunk_root(*dim, *x, *z, false)?;
                // Editable: saving puts each part back (see `save_bedrock_chunk`).
                Ok((t!("common.chunk", x = x, z = z), None, root, false))
            }
            DocSource::ConsoleEntry(name) => {
                let s = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
                let e = s.archive.get(name).ok_or(t!("workspace.file_not_in_the_save"))?;
                if mctk_console::is_grf(&e.data) {
                    let (f, root) = nbt_view::load(&e.data)?;
                    return Ok((name.rsplit('/').next().unwrap_or(name).to_string(), Some(f), root, false));
                }
                let (c, raw) = mctk_nbt::decompress(&e.data).map_err(|e| e.to_string())?;
                let root = mctk_nbt::from_bytes(&raw, Flavor::Java)
                    .map_err(|e| not_nbt(name, &e.to_string()))?;
                Ok((
                    name.rsplit('/').next().unwrap_or(name).to_string(),
                    Some(Format::Java(c)),
                    root,
                    false,
                ))
            }
            DocSource::ConsoleChunk { entry, x, z } => {
                let s = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
                let e = s.archive.get(entry).ok_or(t!("workspace.region_not_in_the_save"))?;
                let r = ConsoleRegion::parse(e.data.clone()).map_err(|e| e.to_string())?.of_save(s.archive.original_version);
                let raw = r
                    .raw_chunk(x.rem_euclid(32) as usize, z.rem_euclid(32) as usize)
                    .map_err(|e| e.to_string())?
                    .ok_or(t!("workspace.that_chunk_is_not_stored"))?;
                Ok((
                    t!("common.chunk", x = x, z = z),
                    None,
                    raw.nbt().map_err(|e| e.to_string())?,
                    false,
                ))
            }
        }
    }

    /// A Bedrock chunk's records (block entities, ticks, entities) as one document root: as the database has them,
    /// or (`layered`) as the World Explorer's unsaved edits leave them.
    fn bedrock_chunk_root(&self, dim: i32, x: i32, z: i32, layered: bool) -> Result<NamedTag, String> {
        let w = self.bedrock.as_ref().ok_or(t!("workspace.world_not_loaded"))?;
        let d = mctk_bedrock::Dimension::from_id(dim).ok_or(t!("workspace.bad_dimension"))?;
        let layer = if layered { self.map.edits.read().ok() } else { None };
        let get = |k: &Vec<u8>| -> Option<Vec<u8>> {
            if let Some(l) = &layer {
                if let Some(v) = l.bedrock.get(k) {
                    return v.clone();
                }
            }
            w.db.get(k).map(<[u8]>::to_vec)
        };
        let mut root = Compound::new();
        let mut push = |name: &str, bytes: Option<Vec<u8>>| {
            let mut list = List::new(TagType::Compound);
            let owned = bytes.unwrap_or_default();
            let mut s: &[u8] = &owned;
            while !s.is_empty() {
                match mctk_nbt::read_root(&mut s, Flavor::Bedrock) {
                    Ok(t) => {
                        let _ = list.push(t.tag);
                    }
                    Err(_) => break,
                }
            }
            root.insert(name.into(), Tag::List(list));
        };
        let key = |tag| ChunkKey { x, z, dimension: d, tag, subchunk: None }.encode();
        push("BlockEntities", get(&key(ChunkTag::BlockEntity)));
        push("PendingTicks", get(&key(ChunkTag::PendingTicks)));
        let digp = Key::ActorDigest { x, z, dimension: d }.encode();
        let mut actors = List::new(TagType::Compound);
        for uid in get(&digp).unwrap_or_default().chunks_exact(8) {
            if let Some(t) = get(&Key::Actor(uid.to_vec()).encode()).as_deref().and_then(bedrock_nbt) {
                let _ = actors.push(t.tag);
            }
        }
        // Before 1.18.30 a chunk kept its entities in a record of its own.
        let owned = get(&key(ChunkTag::Entity)).unwrap_or_default();
        let mut s: &[u8] = &owned;
        while !s.is_empty() {
            match mctk_nbt::read_root(&mut s, Flavor::Bedrock) {
                Ok(t) => {
                    let _ = actors.push(t.tag);
                }
                Err(_) => break,
            }
        }
        root.insert("Entities".into(), Tag::List(actors));
        Ok(NamedTag { name: String::new(), tag: Tag::Compound(root) })
    }

    /// What a chunk tab would show with the World Explorer's unsaved changes in it (`None` when it has none
    /// there), in any edition: opened over the saved chunk, so each change shows as one in the tree.
    fn layered_root(&self, source: &DocSource) -> Option<NamedTag> {
        let id = self.tab_chunk(source)?;
        match source {
            DocSource::JavaChunk { region, x, z } => {
                let jc = self.layer_java(source)?;
                match region_folder(region).as_str() {
                    "region" => {}
                    // The entities' own file: what the World Explorer changed of them, if it did.
                    "entities" => return jc.entities.flatten(),
                    // (A chunk's points of interest are none of the explorer's.)
                    _ => return None,
                }
                let mut root = jc.root.clone()?;
                // The World Explorer's own record of the entities, if it changed them (they are among the
                // chunk's tags here).
                let own = jc.entities.clone().map(|rec| rec.and_then(|r| r.tag.get("Entities").cloned()));
                let list = match own {
                    Some(list) => list,
                    None => chunk_entities(region, *x, *z, &root),
                };
                if let (Some(list), Some(c)) = (list, root.tag.as_compound_mut()) {
                    c.insert("Entities".into(), list);
                }
                Some(root)
            }
            DocSource::ConsoleChunk { .. } => self.map.edits.read().ok()?.console.get(&id)?.clone(),
            DocSource::BedrockChunk { dim, x, z } => {
                if !self.map.edits.read().ok()?.has_chunk(&id) {
                    return None;
                }
                self.bedrock_chunk_root(*dim, *x, *z, true).ok()
            }
            _ => None,
        }
    }
    /// Opens (or focuses) a document tab.
    /// What a file or record holds at its root (as open, if it is), read once for a menu and
    /// kept until `peeked` is cleared.
    pub fn peek_root(&mut self, source: &DocSource) -> Option<mctk_nbt::Compound> {
        if let Some((s, c)) = &self.peeked {
            if s == source {
                return c.clone();
            }
        }
        let c = match self.docs.iter().find(|d| d.source == *source) {
            Some(d) => d.tree.root.tag.as_compound().cloned(),
            None => self.load(source).ok().and_then(|(_, _, root, _)| root.tag.as_compound().cloned()),
        };
        self.peeked = Some((source.clone(), c.clone()));
        c
    }

    pub fn open_doc(&mut self, source: DocSource) -> Result<(), String> {
        // Something marked deleted is only waiting to go; it is not opened.
        if self.is_gone(&source) {
            return Ok(());
        }
        if let Some(i) = self.docs.iter().position(|d| d.source == source) {
            self.active = Some(i);
            self.show_explorer = false;
            return Ok(());
        }
        // (A file opened on its own is looked at now, a world was when it was opened.)
        if self.is_single_file()
            && let DocSource::File(p) = &source
        {
            self.on_disk.retain(|(q, _)| q != p);
            self.on_disk.push(stamped(p.clone()));
        }
        let layered = self.layered_root(&source);
        let (title, format, root, read_only) = self.load(&source)?;
        let stored = matches!(source, DocSource::BedrockChunk { .. }).then(|| root.tag.clone());
        let mut tree = NbtTree::new(root);
        tree.read_only = read_only;
        // A chunk with the World Explorer's unsaved changes opens over the saved chunk, and the changes are
        // made in the tree as edits (each marked): saving the tab writes them, and the explorer lets go of
        // its copy then.
        if let Some(new) = layered {
            tree.adopt(new);
        }
        self.docs.push(Doc {
            uid: next_uid(),
            title,
            source,
            format,
            tree,
            styled: None,
            seen: (0, 0.0),
            clock_seen: 0,
            stamp: 0,
            stored,
        });
        self.active = Some(self.docs.len() - 1);
        self.show_explorer = false;
        Ok(())
    }

    pub fn close_doc(&mut self, i: usize) {
        let closed = self.docs.remove(i);
        self.active = match self.active {
            Some(a) if a > i => Some(a - 1),
            Some(a) if a == i => (!self.docs.is_empty()).then(|| i.min(self.docs.len() - 1)),
            other => other,
        };
        if let DocSource::ConsoleEntry(name) = &closed.source {
            self.take_back(name);
        }
        // (A turn that was not saved goes with it: the player faces as their file has it.)
        if closed.tree.dirty
            && let Some(who) = player_of(&closed.source)
            && self.map.edits.read().is_ok_and(|l| l.turns.contains_key(&who))
            && let Ok((_, _, root, _)) = self.load(&closed.source)
            && let Some(yaw) = player_yaw(&root.tag)
        {
            self.player_faces(&who, yaw);
        }
    }

    /// Closes the tabs open on `path` (or inside it); fails if one has unsaved edits.
    fn close_docs_under(&mut self, path: &Path) -> Result<(), String> {
        self.close_docs_where(|d| d.source.file().is_some_and(|p| p.starts_with(path)))
    }

    fn close_docs_where(&mut self, under: impl Fn(&Doc) -> bool) -> Result<(), String> {
        if let Some(d) = self.docs.iter().find(|d| under(d) && d.tree.dirty) {
            return Err(t!("workspace.save_or_close_first_it_has_unsaved", title = d.title));
        }
        while let Some(i) = self.docs.iter().position(&under) {
            self.close_doc(i);
        }
        Ok(())
    }

    /// Deletes what a side-panel row stands for: a file or folder on disk, a Bedrock database
    /// record or a console archive entry (the last two are written when the world is saved).
    pub fn delete_source(&mut self, source: &DocSource) -> Result<String, String> {
        match source {
            DocSource::File(p) => self.delete_file(p),
            DocSource::BedrockKey(k) => {
                self.close_docs_where(|d| d.source == *source)?;
                let w = self.bedrock.as_mut().ok_or(t!("workspace.world_not_loaded"))?;
                w.db.entries.remove(k);
                self.db_dirty = true;
                self.world_changed = true;
                self.selected_entry = None;
                self.selected_entries.clear();
                Ok(t!("common.deleted", value = String::from_utf8_lossy(k)))
            }
            DocSource::ConsoleEntry(name) => {
                self.close_docs_where(|d| match &d.source {
                    DocSource::ConsoleEntry(n) => n == name,
                    DocSource::ConsoleChunk { entry, .. } => entry == name,
                    _ => false,
                })?;
                let s = self.console.as_mut().ok_or(t!("workspace.save_not_loaded"))?;
                s.archive.entries.retain(|e| e.name != *name);
                self.console_dirty = true;
                self.world_changed = true;
                self.selected_entry = None;
                self.selected_entries.clear();
                Ok(t!("workspace.deleted", name = name))
            }
            _ => Err(t!("workspace.that_cannot_be_deleted").into()),
        }
    }

    /// Cut or copied: remembers the files and folders for a later paste.
    pub fn clip_files(&mut self, paths: &[PathBuf], cut: bool) {
        // (What is in a folder of them goes with that.)
        let paths: Vec<PathBuf> = paths.iter().filter(|p| !paths.iter().any(|folder| folder != *p && p.starts_with(folder))).cloned().collect();
        self.file_clip = Some((paths.clone(), cut));
        let what = match paths.as_slice() {
            [one] => file_label(one),
            many => t!("workspace.items", many = many.len()),
        };
        self.file_note = if cut { t!("workspace.cut_what", what = what) } else { t!("workspace.copied_what", what = what) };
    }

    /// Pastes the clipped files and folders into `dir` (a cut moves them, a copy duplicates them).
    pub fn paste_file(&mut self, dir: &Path) -> Result<String, String> {
        self.writing(|ws| ws.paste_clipped(dir))
    }

    fn paste_clipped(&mut self, dir: &Path) -> Result<String, String> {
        let Some((sources, cut)) = self.file_clip.clone() else {
            return Err(t!("workspace.nothing_to_paste").into());
        };
        // (Into a folder that goes with the next save, it would go with it.)
        if self.is_gone(&DocSource::File(dir.to_path_buf())) {
            return Err(t!("workspace.that_cannot_be_pasted").into());
        }
        let mut notes = Vec::new();
        for src in &sources {
            notes.push(self.paste_one(src, cut, dir)?);
        }
        if cut {
            self.file_clip = None;
        }
        Ok(if notes.len() == 1 {
            notes.remove(0)
        } else {
            t!("workspace.items_2", value = if cut { t!("workspace.moved") } else { t!("workspace.pasted") }, notes = notes.len())
        })
    }

    fn paste_one(&mut self, src: &Path, cut: bool, dir: &Path) -> Result<String, String> {
        let src = src.to_path_buf();
        let name = src.file_name().ok_or(t!("workspace.that_cannot_be_pasted"))?.to_os_string();
        if dir.starts_with(&src) {
            return Err(t!("workspace.a_folder_cannot_be_pasted_into_itself").into());
        }
        if cut && src.parent() == Some(dir) {
            return Ok(t!("workspace.already_there").into());
        }
        let dest = unused_name(dir, &name);
        if cut {
            self.close_docs_under(&src)?;
            if std::fs::rename(&src, &dest).is_err() {
                copy_any(&src, &dest).map_err(|e| e.to_string())?;
                remove_any(&src).map_err(|e| e.to_string())?;
            }
            self.follow(&src, &dest);
            // (Moving it is no step that can be undone, so another name it had before is none any more.)
            self.ops.retain(|(_, op)| !matches!(op, FileOp::Rename(_, new) if *new == src));
            self.ops_redo.retain(|(_, op)| !matches!(op, FileOp::Rename(old, _) if *old == src));
            self.rename_log.retain(|(_, new)| *new != src);
            self.rename_redo.retain(|(old, _)| *old != src);
        } else {
            copy_any(&src, &dest).map_err(|e| e.to_string())?;
        }
        self.world_changed = true;
        self.fresh_files.push(dest.clone());
        self.selected_file = Some(dest.clone());
        self.selected_files = vec![dest.clone()];
        Ok(if cut { t!("workspace.moved_what", what = file_label(&dest)) } else { t!("workspace.pasted_what", what = file_label(&dest)) })
    }

    /// Deletes a file or folder from the world on disk.
    pub fn delete_file(&mut self, path: &Path) -> Result<String, String> {
        self.close_docs_under(path)?;
        // (One that is no longer there is as good as deleted.)
        match remove_any(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        if self.file_clip.as_ref().is_some_and(|(p, _)| p.iter().any(|f| f.starts_with(path))) {
            self.file_clip = None;
        }
        if self.selected_file.as_deref().is_some_and(|p| p.starts_with(path)) {
            self.selected_file = None;
        }
        self.selected_files.retain(|p| !p.starts_with(path));
        self.world_changed = true;
        Ok(t!("common.deleted", value = file_label(path)))
    }

    // -----------------------------------------------------------------------------------------
    // The World Explorer's editing tools
    // -----------------------------------------------------------------------------------------

    /// The world under the edit layer, for the map's dimension `dim`.
    pub(crate) fn edit_base(&self, dim: &str) -> Result<crate::edit::chunks::Base<'_>, String> {
        use crate::edit::chunks::Base;
        Ok(match self.edition {
            UiEdition::Java => {
                let w = mctk_java::JavaWorld::open(&self.path).map_err(|e| e.to_string())?;
                let d = w.dimension(dim).ok_or(t!("common.no_such_dimension"))?;
                Base::Java { region_dir: d.region_dir(), entities_dir: d.entities_dir() }
            }
            UiEdition::Bedrock => {
                let world = self.bedrock.as_ref().ok_or(t!("workspace.world_not_loaded"))?;
                let d = match dim {
                    "minecraft:the_nether" => mctk_bedrock::Dimension::Nether,
                    "minecraft:the_end" => mctk_bedrock::Dimension::End,
                    _ => mctk_bedrock::Dimension::Overworld,
                };
                Base::Bedrock { world, dim: d }
            }
            _ => {
                let save = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
                Base::Console { save, dim: console_dim(dim) }
            }
        })
    }

    /// What the World Explorer's edit layer holds of the Java chunk a tab would show (changed and not saved).
    fn layer_java(&self, source: &DocSource) -> Option<crate::edit::layer::JavaChunk> {
        let id = self.tab_chunk(source)?;
        self.map.edits.read().ok()?.java.get(&id).cloned()
    }

    /// After chunks changed: the flat map's Biomes view takes the biomes they have now (at each column's ground). Only of
    /// those a biome was painted in: reading every chunk a brush went over again held the window up at each stroke.
    fn refresh_map_biomes(&mut self, chunks: &[(i32, i32)]) {
        let chunks: Vec<(i32, i32)> = {
            let Ok(layer) = self.map.edits.read() else { return };
            if layer.biomes.is_empty() {
                return;
            }
            let dim = &self.map.dimension;
            chunks.iter().copied().filter(|(x, z)| layer.biomes.contains(&(dim.clone(), *x, *z))).collect()
        };
        match chunks.len() {
            0 => {}
            1..=96 => self.put_map_biomes(&chunks),
            // (So many at once would hold the window up: a few in each of the next frames.)
            _ => chunks.into_iter().for_each(|(cx, cz)| self.map.biomes_unread(cx, cz)),
        }
    }

    /// Reads the biomes of some chunks and puts them into the flat map; those its picture does not have are read later.
    fn put_map_biomes(&mut self, chunks: &[(i32, i32)]) {
        let Ok(base) = self.edit_base(&self.map.dimension) else { return };
        let edits = self.map.edits.clone();
        let Ok(mut layer) = edits.write() else { return };
        let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: self.map.dimension.clone(), notes: Vec::new() };
        let (mut found, mut away) = (Vec::new(), Vec::new());
        for &(cx, cz) in chunks {
            match self.map.chunk_surface(cx, cz) {
                Some(h) => found.push((cx, cz, crate::edit::tools::biome_columns(&ed, cx, cz, &h))),
                None => away.push((cx, cz)),
            }
        }
        drop(layer);
        for (cx, cz, names) in found {
            self.map.put_chunk_biomes(cx, cz, &names);
        }
        away.into_iter().for_each(|(cx, cz)| self.map.biomes_unread(cx, cz));
    }

    /// The same for those that changed while the flat map's picture did not have them, now that it does: as many as can be
    /// read without holding the window up, the rest in the next frames.
    pub fn read_map_biomes(&mut self, ctx: &Context) {
        let began = std::time::Instant::now();
        loop {
            let chunks = self.map.to_read();
            if chunks.is_empty() {
                return;
            }
            self.put_map_biomes(&chunks);
            if began.elapsed() > std::time::Duration::from_millis(4) {
                ctx.request_repaint();
                return;
            }
        }
    }

    /// The biome the 3D camera is in, kept for the sky (read again when it moves to another cell or the world changes).
    pub fn update_sky_biome(&mut self) {
        let Some(eye) = self.map.eye_block() else {
            self.map.sky_biome = None;
            return;
        };
        let chunk = (self.map.dimension.clone(), eye[0].div_euclid(16), eye[2].div_euclid(16));
        let (generation, painted) = self.map.edits.read().map_or((0, false), |l| (l.generation, l.biomes.contains(&chunk)));
        let key = ([eye[0].div_euclid(4), eye[1].div_euclid(4), eye[2].div_euclid(4)], generation);
        if self.sky_key == Some(key) {
            return;
        }
        let edited = painted && self.sky_key.is_some_and(|(_, g)| g != generation);
        // Moving, the biome comes from the picture of the map (a look-up in a list): reading the
        // chunk itself decodes it from the save, which stalled every frame that crossed into a new cell.
        // Only after a change to a chunk a biome was painted in is the chunk read.
        if edited {
            self.map.sky_biome = self.biome_at(eye);
        } else if let Some(b) = self.map.image_biome(eye[0], eye[2]) {
            self.map.sky_biome = Some(b);
        } else {
            // (The picture is not there yet: looked up again till it is.)
            return;
        }
        self.sky_key = Some(key);
    }

    /// The biome (a Java id) at a block as the world is now, with the explorer's unsaved changes (any edition).
    pub fn biome_at(&self, p: [i32; 3]) -> Option<String> {
        let base = self.edit_base(&self.map.dimension).ok()?;
        let edits = self.map.edits.clone();
        let mut layer = edits.write().ok()?;
        let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: self.map.dimension.clone(), notes: Vec::new() };
        crate::edit::tools::biome_at(&ed, p)
    }

    /// The chunk a chunk tab shows (dimension, x, z).
    pub(crate) fn tab_chunk(&self, source: &DocSource) -> Option<crate::edit::layer::ChunkId> {
        match source {
            DocSource::JavaChunk { region, x, z } => Some((region_dimension(region), *x, *z)),
            DocSource::BedrockChunk { dim, x, z } => Some((["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"].get(*dim as usize).copied().unwrap_or("minecraft:overworld").to_string(), *x, *z)),
            DocSource::ConsoleChunk { entry, x, z } => {
                let regions = self.console.as_ref().map(|s| s.archive.regions()).unwrap_or_default();
                let number = regions.into_iter().find(|r| r.3.name == *entry).map_or(0, |r| r.0);
                let dim = ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"].into_iter().find(|d| console_dim(d) == number)?;
                Some((dim.to_string(), *x, *z))
            }
            _ => None,
        }
    }

    /// Before a tool changes chunks: a tab with unsaved changes open on one of them stops it;
    /// tabs without changes close (they would show the chunk as it was).
    pub(crate) fn release_tabs(&mut self, chunks: &[(i32, i32)]) -> Result<(), String> {
        let dim = self.map.dimension.clone();
        let ids: Vec<crate::edit::layer::ChunkId> = chunks.iter().map(|(x, z)| (dim.clone(), *x, *z)).collect();
        self.release_tabs_of(&ids)
    }

    /// The same for chunks of any dimension.
    fn release_tabs_of(&mut self, ids: &[crate::edit::layer::ChunkId]) -> Result<(), String> {
        let hit = |ws: &Workspace, d: &Doc| ws.tab_chunk(&d.source).is_some_and(|id| ids.contains(&id));
        // (A tab holding only the explorer's own changes is let go: it is opened again from them.)
        if let Some(d) = self.docs.iter().find(|d| hit(self, d) && d.tree.dirty && !d.tree.only_adopted()) {
            return Err(t!("workspace.save_or_close_the_tab_first_it_has", title = d.title));
        }
        while let Some(i) = self.docs.iter().position(|d| hit(self, d)) {
            self.close_doc(i);
        }
        Ok(())
    }

    /// Runs one of the World Explorer's tools on the box (or, for chunks, the chunks) selected:
    /// one step to undo, shown at once in 3D, written when the world is saved.
    pub fn run_edit(&mut self, tool: EditTool) -> Result<String, String> {
        use crate::edit::tools;
        self.finish_biome_job()?;
        let sel = self.map.sel_box;
        let chunks: Vec<(i32, i32)> = match (&tool, sel) {
            (EditTool::DeleteChunks, _) => self.map.selected.clone(),
            (EditTool::DeleteEntity(p) | EditTool::SetYaw { at: p, .. } | EditTool::Ride(p, _) | EditTool::Change { at: p, .. } | EditTool::PlaceCloud { at: p, .. } | EditTool::UpdateCloud { at: p, .. } | EditTool::PlaceMob { at: p, .. }, _) => box_chunks([p[0].floor() as i32, 0, p[2].floor() as i32], [p[0].floor() as i32, 0, p[2].floor() as i32]),
            // (A rider taken off stands beside its mount, maybe in the next chunk.)
            (EditTool::Unmount { mount: p, .. }, _) => box_chunks([p[0].floor() as i32, 0, p[2].floor() as i32], [(p[0] + 3.0).floor() as i32, 0, p[2].floor() as i32]),
            (EditTool::PlaceEntity { cell, .. }, _) => box_chunks([cell[0], 0, cell[2]], [cell[0], 0, cell[2]]),
            (EditTool::MoveBox { from, origin, place, .. }, _) => {
                let size = place.size(std::array::from_fn(|k| from.1[k] - from.0[k] + 1));
                let mut v = box_chunks(from.0, from.1);
                v.extend(box_chunks(*origin, [origin[0] + size[0] - 1, origin[1] + size[1] - 1, origin[2] + size[2] - 1]));
                v.sort();
                v.dedup();
                v
            }
            (EditTool::TurnBox { from, turns, .. }, _) => {
                let (lo, hi) = crate::edit::tools::turned_box(from.0, from.1, *turns);
                let mut v = box_chunks(from.0, from.1);
                v.extend(box_chunks(lo, hi));
                v.sort();
                v.dedup();
                v
            }
            (EditTool::BoxProps { bounds, .. }, _) => box_chunks(bounds.0, bounds.1),
            (EditTool::MountMob { mount: a, rider: b, .. }, _) => {
                let cell = |p: &[f64; 3]| [p[0].floor() as i32, 0, p[2].floor() as i32];
                let mut v = box_chunks(cell(a), cell(a));
                v.extend(box_chunks(cell(b), cell(b)));
                v.sort();
                v.dedup();
                v
            }
            (EditTool::MoveEntity(a, b), _) => {
                let mut v = box_chunks([a[0].floor() as i32, 0, a[2].floor() as i32], [a[0].floor() as i32, 0, a[2].floor() as i32]);
                v.extend(box_chunks([b[0].floor() as i32, 0, b[2].floor() as i32], [b[0].floor() as i32, 0, b[2].floor() as i32]));
                v.sort();
                v.dedup();
                v
            }
            (EditTool::MoveBlock(a, b), _) => {
                let mut v = box_chunks(*a, *a);
                v.extend(box_chunks(*b, *b));
                v.sort();
                v.dedup();
                v
            }
            (EditTool::SetBlock(p, _) | EditTool::BlockProps(p, _) | EditTool::BlockEntity(p, _), _) => box_chunks(*p, *p),
            (EditTool::BiomeBrush { lo, hi, .. }, _) => box_chunks([lo[0] * 4, lo[1] * 4, lo[2] * 4], [hi[0] * 4 + 3, hi[1] * 4 + 3, hi[2] * 4 + 3]),
            (EditTool::Brush { center: c, radius: r, .. }, _) => box_chunks([c[0] - r, c[1] - r, c[2] - r], [c[0] + r, c[1] + r, c[2] + r]),
            (EditTool::Paste { origin, place, .. }, _) => {
                let clip = self.map.clipboard.as_ref().ok_or(t!("workspace.copy_something_first"))?;
                let size = place.size(clip.size);
                box_chunks(*origin, [origin[0] + size[0] - 1, origin[1] + size[1] - 1, origin[2] + size[2] - 1])
            }
            (_, Some((lo, hi))) => box_chunks(lo, hi),
            (_, None) => return Err(t!("workspace.select_a_box_first_box_select").into()),
        };
        if chunks.is_empty() {
            return Err(t!("workspace.select_some_chunks_first").into());
        }
        let plural = crate::i18n::counted;
        let blocks = |d: &tools::Done| {
            let mut m = if d.blocks == 0 { t!("workspace.nothing_to_change").to_string() } else { t!("workspace.in", value = plural(d.blocks, "block"), value2 = plural(d.chunks, "chunk")) };
            if d.unmapped > 0 {
                m.push_str(&t!("workspace.this_kind_of_world_has_no_such_block_for", value = plural(d.unmapped, "block")));
            }
            m
        };
        let clip = self.map.clipboard.clone();
        let resume = matches!(tool, EditTool::Brush { stroke: true, .. } | EditTool::BiomeBrush { stroke: true, .. } | EditTool::SetYaw { stroke: true, .. } | EditTool::UpdateCloud { stroke: true, .. } | EditTool::TurnBox { stroke: true, .. });
        // A move that would have lost blocks (see `no_place_for`) or mobs: nothing was changed, and what was picked up stays
        // selected where it is.
        let mut refused = false;
        let (msg, notes) = self.edit_step(tool.label(), &chunks, resume, |ed| match &tool {
            EditTool::DeleteBlocks => {
                let n = tools::delete_blocks(ed, sel.expect("checked"));
                if n == 0 { t!("workspace.nothing_there_to_change").to_string() } else { t!("workspace.cleared_the_box", value = plural(n, "chunk")) }
            }
            EditTool::DeleteEntities => t!("common.removed", value = plural(tools::delete_entities(ed, sel.expect("checked")), "entity")),
            EditTool::DeleteChunks => t!("common.deleted", value = plural(tools::delete_chunks(ed, &chunks), "chunk")),
            EditTool::Fill(palette) => t!("workspace.filled", value = blocks(&tools::fill(ed, sel.expect("checked"), palette))),
            EditTool::Replace { from, to, keep } => t!("workspace.replaced", value = blocks(&tools::replace(ed, sel.expect("checked"), from, to, *keep))),
            EditTool::Cut => {
                let n = tools::delete_blocks(ed, sel.expect("checked"));
                let e = tools::delete_entities(ed, sel.expect("checked"));
                t!("workspace.cut_the_box", value = plural(n, "chunk"), value2 = plural(e, "entity"))
            }
            EditTool::Paste { origin, place, with_air } => match &clip {
                Some(c) => {
                    let done = tools::paste(ed, c, *origin, *place, *with_air);
                    let e = tools::paste_entities(ed, c, *origin, *place);
                    let mut m = t!("workspace.pasted_2", value = blocks(&done));
                    if e > 0 {
                        m.push_str(&t!("workspace.and", value = plural(e, "entity")));
                    }
                    m
                }
                None => t!("workspace.copy_something_first").into(),
            },
            EditTool::DeleteEntity(p) => {
                if tools::delete_entity_at(ed, *p) { t!("workspace.removed_it").to_string() } else { t!("workspace.it_was_not_found_there").to_string() }
            }
            EditTool::Brush { center, radius, sphere, palette, only, .. } => t!("workspace.painted", value = blocks(&tools::brush(ed, *center, *radius, *sphere, palette, *only))),
            EditTool::SetBlock(p, state) => {
                if state.is_air() {
                    // (Cleared, not filled: a Bedrock item frame, which Java has no equal of, counts as air already.)
                    tools::delete_blocks(ed, (*p, *p));
                } else {
                    tools::fill(ed, (*p, *p), std::slice::from_ref(state));
                }
                if state.name.ends_with(":air") { t!("workspace.removed_the_block").into() } else { t!("workspace.made_it", value = crate::item_picker::display_name(&state.name)) }
            }
            EditTool::BlockProps(p, props) => {
                tools::set_block_props(ed, *p, props);
                props.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", ")
            }
            EditTool::BiomeBrush { lo, hi, biome, .. } => {
                crate::box_jobs::biome_said(&tools::set_biome(ed, *lo, *hi, biome), biome)
            }
            EditTool::BlockEntity(p, change) => {
                if tools::change_block_entity(ed, *p, change) { change.note() } else { t!("workspace.that_block_has_nothing_to_change").to_string() }
            }
            EditTool::MoveEntity(from, to) => {
                let to = *to;
                if tools::edit_entity_at(ed, *from, &move |e| tools::set_entity_pos(e, to)) { t!("workspace.moved_it").into() } else { t!("workspace.it_was_not_found_there").into() }
            }
            EditTool::MoveBlock(from, to) => {
                let done = tools::move_block(ed, *from, *to);
                refused = done.unmapped > 0;
                if refused { t!("workspace.moved_2", value = blocks(&done)) } else { t!("workspace.moved_the_block").into() }
            }
            EditTool::SetYaw { at, yaw, .. } => {
                let yaw = *yaw;
                if tools::edit_entity_at(ed, *at, &move |e| tools::set_yaw(e, yaw)) { t!("workspace.turned_it").into() } else { t!("workspace.it_was_not_found_there").into() }
            }
            EditTool::TurnBox { from, turns, .. } => {
                let done = tools::turn_box(ed, *from, *turns);
                refused = done.refused || done.unmapped > 0 && done.blocks == 0;
                if done.refused {
                    String::new()
                } else if done.unmapped > 0 { t!("workspace.changed", value = blocks(&done)) } else { t!("workspace.turned_the_blocks").into() }
            }
            EditTool::BoxProps { bounds, props } => t!("workspace.changed", value = blocks(&tools::set_box_props(ed, *bounds, props))),
            EditTool::MoveBox { from, origin, place, with_air } => {
                // What is there now is taken up (it may have changed since the move began, and the copy may be of something
                // else by now), then put where it goes.
                let c = tools::copy(ed, *from);
                let unmapped = tools::no_place_for(ed, &c, *origin, *place);
                if unmapped > 0 {
                    refused = true;
                    return t!("workspace.moved_2", value = blocks(&tools::Done { unmapped, ..Default::default() }));
                }
                if !tools::mobs_have_place(ed, &c, *origin, *place) {
                    refused = true;
                    return String::new();
                }
                tools::delete_blocks(ed, *from);
                tools::delete_entities(ed, *from);
                let done = tools::paste(ed, &c, *origin, *place, *with_air);
                let e = tools::paste_entities(ed, &c, *origin, *place);
                let mut m = t!("workspace.moved_2", value = blocks(&done));
                if e > 0 {
                    m.push_str(&t!("workspace.and", value = plural(e, "entity")));
                }
                m
            }
            EditTool::PlaceMob { at, id } => {
                if tools::place_mob(ed, id, *at) { t!("workspace.placed_a", value = crate::item_picker::display_name(id)) } else { t!("workspace.mobs_are_placed_in_java_worlds").into() }
            }
            EditTool::UpdateCloud { at, cloud, .. } => {
                if tools::update_cloud(ed, *at, cloud) { t!("workspace.changed_the_potion_cloud").into() } else { t!("workspace.the_cloud_was_not_found_there").into() }
            }
            EditTool::PlaceEntity { cell, id, facing } => {
                if tools::place_entity(ed, id, *cell, *facing) { t!("workspace.placed", value = crate::item_picker::display_name(id)) } else { t!("workspace.these_are_placed_in_java_worlds").into() }
            }
            EditTool::Change { at, path, change } => {
                if tools::change_entity(ed, *at, path, change) { t!("workspace.changed_it").into() } else { t!("workspace.it_was_not_found_there").into() }
            }
            EditTool::Unmount { mount, path, seat, delete } => {
                let n = tools::unmount(ed, *mount, path, *seat, *delete);
                match (n, *delete) {
                    (0, _) => t!("workspace.no_rider_was_found_there").into(),
                    (_, true) => t!("workspace.removed_the_rider").into(),
                    _ => t!("workspace.took_it_off_its_mount").into(),
                }
            }
            EditTool::MountMob { mount, path, rider } => {
                if tools::mount_existing(ed, *mount, path, *rider) { t!("workspace.put_it_on_as_a_rider").into() } else { t!("workspace.riders_are_set_in_java_worlds_on_mobs").into() }
            }
            EditTool::PlaceCloud { at, cloud } => {
                if tools::place_cloud(ed, cloud, *at) { t!("workspace.placed_a_potion_cloud").into() } else { t!("workspace.potion_clouds_are_placed_in_java_worlds").into() }
            }
            EditTool::Ride(p, id) => {
                let id = id.clone();
                let done = if matches!(ed.base, crate::edit::chunks::Base::Java { .. }) {
                    let version = tools::chunk_version(ed, *p);
                    tools::edit_entity_at(ed, *p, &move |e| tools::add_passenger(e, &id, (version > 0).then_some(version)))
                } else {
                    // Here each rider stands on its own: put one over the mount, then seat it.
                    let over = [p[0], p[1] + 1.0, p[2]];
                    // (Nothing there to ride: no mob is put over it either.)
                    tools::standing_at(ed, *p).is_some() && tools::place_mob(ed, &id, over) && crate::mcp::riders::mount(ed, *p, &[], over).is_ok()
                };
                if done { t!("workspace.put_a_rider_on_it").into() } else { t!("workspace.it_was_not_found_there").into() }
            }
        })?;
        if refused {
            // (Where the tool says nothing, its note does.)
            return Err(if msg.is_empty() { notes.last().cloned().unwrap_or_default() } else { msg });
        }
        Ok(match notes.first() {
            Some(first) => format!("{msg}. {first}"),
            None => msg,
        })
    }

    /// Runs `f` with the tools at work in `dim`, whichever dimension is shown (see `MapView::elsewhere`), and puts back what
    /// was.
    pub(crate) fn in_dimension<T>(&mut self, dim: &str, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = std::mem::replace(&mut self.map.dimension, dim.to_string());
        let shown = self.map.shown.clone();
        self.map.shown.get_or_insert_with(|| before.clone());
        let out = f(self);
        self.map.dimension = before;
        self.map.shown = shown;
        out
    }

    /// One step of the editing tools over `chunks`: open tabs on them dealt with, `run` given
    /// the world to change through the edit layer, the step kept to undo and the 3D view told.
    /// Gives what `run` said and what could not be done.
    pub(crate) fn edit_step(&mut self, label: &str, chunks: &[(i32, i32)], resume: bool, run: impl FnOnce(&mut crate::edit::chunks::Editor) -> String) -> Result<(String, Vec<String>), String> {
        self.release_tabs(chunks)?;
        let dim = self.map.dimension.clone();
        let edits = self.map.edits.clone();
        let mut layer = edits.write().map_err(|_| t!("common.the_edits_are_locked"))?;
        let base = self.edit_base(&dim)?;
        let mut ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: dim.clone(), notes: Vec::new() };
        if resume {
            ed.layer.resume(label);
        } else {
            ed.layer.begin(label);
        }
        let msg = run(&mut ed);
        let notes = std::mem::take(&mut ed.notes);
        let changed = ed.layer.commit();
        drop(layer);
        // (A step gone on with gives every chunk of it: only those of this part changed now.)
        let here: Vec<(i32, i32)> = changed.iter().filter(|(d, x, z)| *d == dim && (!resume || chunks.contains(&(*x, *z)))).map(|(_, x, z)| (*x, *z)).collect();
        // (What is shown has the same chunks in it, but of another dimension, when a tool is at work elsewhere.)
        if !self.map.elsewhere() {
            self.map.edits_changed(&here);
            self.refresh_map_biomes(&here);
        }
        Ok((msg, notes))
    }

    /// Copies the box selected (blocks and block entities) for Paste; with `cut`, the box is
    /// then cleared (one step to undo).
    pub fn copy_box(&mut self, cut: bool) -> Result<String, String> {
        let (lo, hi) = self.map.sel_box.ok_or(t!("workspace.select_a_box_first_box_select"))?;
        let dim = self.map.dimension.clone();
        let clip = {
            let edits = self.map.edits.clone();
            let mut layer = edits.write().map_err(|_| t!("common.the_edits_are_locked"))?;
            let base = self.edit_base(&dim)?;
            let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim, notes: Vec::new() };
            crate::edit::tools::copy(&ed, (lo, hi))
        };
        let (size, solid) = (clip.size, clip.solid());
        self.map.clipboard = Some(clip);
        let what = t!("workspace.blocks", value = size[0], value2 = size[1], value3 = size[2], solid = solid);
        if cut {
            self.run_edit(EditTool::Cut)?;
            return Ok(t!("workspace.cut_paste_to_place_it", what = what));
        }
        Ok(t!("workspace.copied_paste_to_place_it", what = what))
    }

    /// Reads a schematic file (`.schem`, `.nbt`, `.mcstructure`, `.schematic`) as the copy to
    /// paste, and starts placing it.
    pub fn import_schematic(&mut self, path: &Path) -> Result<String, String> {
        use crate::edit::schematic::{Format, read};
        let format = Format::from_path(path).ok_or(t!("workspace.not_a_schematic_file_schem_nbt"))?;
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let clip = read(&bytes, format).map_err(|e| t!("workspace.could_not_read_the", format = format.name(), e = e))?;
        let (size, solid) = (clip.size, clip.solid());
        self.map.put_tools_down();
        self.map.sel_entity = None;
        self.map.clipboard = Some(clip);
        self.map.paste = Some(Default::default());
        Ok(t!("workspace.blocks_from_click_where_it_goes", value = size[0], value2 = size[1], value3 = size[2], solid = solid, value4 = path.file_name().unwrap_or_default().to_string_lossy()))
    }

    /// Writes the box selected as a schematic file (its format by the file's extension).
    pub fn export_selection(&mut self, path: &Path) -> Result<String, String> {
        use crate::edit::schematic::{Format, write};
        let format = Format::from_path(path).ok_or(t!("workspace.pick_a_schematic_file_type_schem_nbt"))?;
        let b = self.map.sel_box.ok_or(t!("workspace.select_a_box_first_box_select"))?;
        let dim = self.map.dimension.clone();
        let clip = {
            let edits = self.map.edits.clone();
            let mut layer = edits.write().map_err(|_| t!("common.the_edits_are_locked"))?;
            let base = self.edit_base(&dim)?;
            let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim, notes: Vec::new() };
            crate::edit::tools::copy(&ed, b)
        };
        let bytes = write(&clip, format)?;
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;
        Ok(t!("workspace.saved_the_box_as_a", format = format.name(), value = path.file_name().unwrap_or_default().to_string_lossy()))
    }

    /// Takes back the editing tools' last step (in the World Explorer).
    pub(crate) fn undo_edit(&mut self, redo: bool) -> Option<String> {
        // (A biome still being set stops where it is; what it did so far is the step taken back.)
        self.biome_job = None;
        let edits = self.map.edits.clone();
        let step = |redo: bool| {
            let mut layer = edits.write().ok()?;
            if redo { layer.redo() } else { layer.undo() }
        };
        let (label, chunks) = step(redo)?;
        let dim = self.map.dimension.clone();
        let here: Vec<(i32, i32)> = chunks.iter().filter(|(d, ..)| *d == dim).map(|(_, x, z)| (*x, *z)).collect();
        // (A tab opened on such a chunk, in any dimension, holds the step too, and would save it again: it closes, as before
        // an edit. One with changes of its own stops this instead.)
        if let Err(m) = self.release_tabs_of(&chunks) {
            step(!redo);
            return Some(m);
        }
        self.map.edits_changed(&here);
        self.refresh_map_biomes(&here);
        self.drop_stale_selection();
        Some(if redo { t!("workspace.redid", label = label) } else { t!("workspace.undid", label = label) })
    }

    /// After an undo (or redo): the mob selected may be somewhere else again, or gone, and a cloud's settings on the panel are
    /// those from before it (clicked again, they are read as they are now). Either is let go of.
    fn drop_stale_selection(&mut self) {
        let Some(e) = self.map.sel_entity.clone() else { return };
        // (A player is in no chunk; a rider and what hangs on a block are not found by where they are drawn.)
        if e.get("MctkPlayer").is_some() || e.get("block_pos").is_some() || crate::gpu_world::is_rider(&e) {
            return;
        }
        let stands = |ws: &Self| {
            let (p, base) = (crate::map_view::tag_pos(&e)?, ws.edit_base(&ws.map.dimension).ok()?);
            let mut layer = ws.map.edits.write().ok()?;
            let ed = crate::edit::chunks::Editor { layer: &mut layer, base, dim: ws.map.dimension.clone(), notes: Vec::new() };
            crate::edit::tools::standing_at(&ed, p)
        };
        if crate::cloud::is_cloud(&e) || stands(self).is_none() {
            self.map.sel_entity = None;
            self.map.cloud_edit = None;
        }
    }

    /// Writes the editing tools' changes into the world (files for Java, the database for
    /// Bedrock, the save's regions for console). Gives the chunks written (in the map's
    /// dimension), and whether the database or the console save must be written out.
    fn save_edits(&mut self, now: u32, held: &mut Unwritten) -> Result<(Vec<(i32, i32)>, bool, bool, bool), String> {
        let edits = self.map.edits.clone();
        let layer = edits.read().map_err(|_| t!("common.the_edits_are_locked"))?;
        if !layer.is_dirty() {
            return Ok((Vec::new(), false, false, false));
        }
        let all = layer.chunks();
        let deleted = all.iter().any(|c| layer.is_deleted(c)) || layer.bedrock.values().any(Option::is_none);
        let here: Vec<(i32, i32)> = all.iter().filter(|(d, ..)| *d == self.map.dimension).map(|(_, x, z)| (*x, *z)).collect();
        let (mut db, mut console) = (false, false);
        // Java: each region file (and entities file) once, with all its chunks.
        if !layer.java.is_empty() {
            let w = mctk_java::JavaWorld::open(&self.path).map_err(|e| e.to_string())?;
            let mut files: std::collections::BTreeMap<PathBuf, Vec<(usize, usize, Option<NamedTag>)>> = Default::default();
            for ((dim, x, z), jc) in &layer.java {
                let d = w.dimension(dim).ok_or(t!("common.no_such_dimension"))?;
                let pos = ChunkPos::new(*x, *z);
                let (lx, lz) = pos.local();
                let name = pos.region().file_name();
                files.entry(d.region_dir().join(&name)).or_default().push((lx, lz, jc.root.clone()));
                if let Some(e) = &jc.entities {
                    files.entry(d.entities_dir().join(&name)).or_default().push((lx, lz, e.clone()));
                }
            }
            for (file, chunks) in files {
                let old = self.region_at(&file)?;
                let mut b = match &old {
                    Some(r) => RegionBuilder::from_region(r).map_err(|e| e.to_string())?,
                    None if chunks.iter().all(|c| c.2.is_none()) => continue,
                    None => RegionBuilder::default(),
                };
                for (lx, lz, root) in chunks {
                    let raw = match root {
                        Some(r) => Some(RawChunk::encode(&r, ChunkCompression::Zlib, now).map_err(|e| e.to_string())?),
                        None => None,
                    };
                    b.set(lx, lz, raw);
                }
                // (One that cannot be written stays as it was: then what was changed can still be undone.)
                self.put_region(&file, &b, region_pos(&file).ok_or(t!("workspace.bad_region_file_name"))?.chunk(0, 0))?;
                held.written = true;
            }
        }
        // Bedrock: into the database, written out with the rest.
        if !layer.bedrock.is_empty() {
            let w = self.bedrock.as_mut().ok_or(t!("workspace.world_not_loaded"))?;
            for (k, v) in &layer.bedrock {
                held.put(&mut w.db.entries, k.clone(), v.clone());
            }
            db = true;
        }
        // Console: each region entry once, with all its chunks.
        if !layer.console.is_empty() {
            // The console games keep light as saved: the chunks changed (and those beside them)
            // lit again here, so they look right when the world is loaded.
            let mut roots: std::collections::BTreeMap<crate::edit::layer::ChunkId, Option<NamedTag>> = layer.console.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let dims: std::collections::BTreeSet<String> = roots.keys().map(|k| k.0.clone()).collect();
            for dim in dims {
                let edited: Vec<(i32, i32)> = roots.iter().filter(|(k, v)| k.0 == dim && v.is_some()).map(|(k, _)| (k.1, k.2)).collect();
                for ((x, z), root) in crate::gpu_world::console_relight(&self.path, &dim, &layer, &edited) {
                    roots.insert((dim.clone(), x, z), Some(root));
                }
            }
            let s = self.console.as_mut().ok_or(t!("workspace.save_not_loaded"))?;
            let (codec, began) = (s.platform.chunk_codec(), s.archive.original_version);
            let mut by_entry: std::collections::BTreeMap<String, Vec<(usize, usize, Option<NamedTag>)>> = Default::default();
            for ((dim, x, z), root) in &roots {
                let want = console_dim(dim);
                let (rx, rz) = (x.div_euclid(32), z.div_euclid(32));
                let Some(entry) = s.archive.regions().into_iter().find(|(d, a, b, _)| *d == want && *a == rx && *b == rz).map(|e| e.3.name.clone()) else { continue };
                by_entry.entry(entry).or_default().push((x.rem_euclid(32) as usize, z.rem_euclid(32) as usize, root.clone()));
            }
            for (entry, chunks) in by_entry {
                let e = s.archive.entries.iter_mut().find(|e| e.name == entry).ok_or(t!("workspace.region_missing"))?;
                let r = ConsoleRegion::parse(e.data.clone()).map_err(|e| e.to_string())?.of_save(began);
                let mut b = ConsoleRegionBuilder::default();
                for (lx, lz) in r.chunks().collect::<Vec<_>>() {
                    b.set(lx, lz, r.raw_chunk(lx, lz).map_err(|e| e.to_string())?);
                }
                for (lx, lz, root) in chunks {
                    let raw = root.map(|root| console_chunk_over(&root, &r, lx, lz, codec, now)).transpose()?;
                    b.set(lx, lz, raw);
                }
                held.put_entry(e, b.build().map_err(|e| e.to_string())?);
            }
            console = true;
        }
        Ok((here, db, console, deleted))
    }

    fn backup_file(&mut self, path: &Path) -> std::io::Result<()> {
        if !self.copied && path.is_file() && self.backed_up.insert(path.to_path_buf()) {
            std::fs::copy(path, fresh_backup_name(path, "_MCTBackup"))?;
        }
        Ok(())
    }

    /// The region file at `file`, `None` when there is none. A damaged one counts as none too, once a backup of it is made. One that
    /// cannot be read ends the save: a new one in its place would be without all that is in it.
    fn region_at(&mut self, file: &Path) -> Result<Option<Region>, String> {
        match Region::open(file) {
            Err(mctk_anvil::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(mctk_anvil::Error::TruncatedHeader) => self.backup_file(file).map(|()| None).map_err(|e| e.to_string()),
            r => r.map(Some).map_err(|e| format!("{}: {e}", file_label(file))),
        }
    }

    /// Writes a region file with chunk `pos` in it, made with its folder when there is none. What it replaces is kept, also the
    /// files of its biggest chunks beside it (`c.x.z.mcc`) that change.
    fn put_region(&mut self, file: &Path, b: &RegionBuilder, pos: ChunkPos) -> Result<(), String> {
        let e = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).map_err(e)?;
        self.backup_file(file).map_err(e)?;
        // (Those are named by where the region is, which its own name says.)
        let pos = region_pos(file).unwrap_or(pos.region());
        for (name, data) in b.external(pos) {
            let big = file.with_file_name(name);
            if std::fs::read(&big).is_ok_and(|old| old != data) {
                self.backup_file(&big).map_err(e)?;
            }
        }
        b.write_to(file, pos).map_err(|e| e.to_string())
    }

    /// Tabs without changes of their own show what is in their files, or in the database, now. (Something else wrote to them: the
    /// next change made in such a tab would bring the old back.) So does the map, once all that was changed here is `saved`.
    fn read_again(&mut self, saved: bool) {
        // (A working copy is only written from here.)
        if saved && !self.copied {
            self.map.reload(self.path.clone());
            // (A step that was undone holds whole chunks, as they were. Done again, it would put those back.)
            if let Ok(mut l) = self.map.edits.write() {
                l.forget_steps();
            }
        }
        for i in 0..self.docs.len() {
            let d = &self.docs[i];
            if !d.tree.dirty
                && (d.source.file().is_some() || self.bedrock.is_some())
                && let Ok((_, format, root, _)) = self.load(&d.source)
                && root.tag != d.tree.root.tag
            {
                let d = &mut self.docs[i];
                d.format = format;
                d.tree.read_anew(root.tag);
                d.note_stored();
            }
        }
    }

    /// Writes every changed document, then the world (back to the original if copied).
    pub fn save(&mut self) -> Result<String, String> {
        let left = self.finish_biome_job().err();
        let newer = self.changed_on_disk();
        let saved = self.save_docs(None, newer);
        // (Also when it failed, as some of it may be written. But what something else wrote is asked about again then.)
        if saved.is_ok() || !newer {
            self.note_on_disk();
        }
        let said = saved?;
        // (A biome that could not be set on all of its box: that is said, not passed over.)
        Ok(match left {
            Some(why) => format!("{said}. {why}"),
            None => said,
        })
    }

    /// Writes just the tab at `doc` (and, for a working copy, the copy back to the original).
    pub fn save_doc(&mut self, doc: usize) -> Result<String, String> {
        let newer = self.changed_on_disk();
        let saved = self.save_docs(Some(doc), newer);
        // (What something else wrote is asked about again.)
        if !newer {
            self.note_on_disk();
        }
        // (That it goes into the package comes with the whole world.)
        if self.from_package.is_some() {
            self.still_unsaved();
        }
        saved
    }

    /// Writes the changed documents and the world, or only that one document. When that fails, all that did not get to the disk is
    /// as it was before, still to be saved. (`newer`: something else wrote to the world since it was read.)
    fn save_docs(&mut self, only: Option<usize>, newer: bool) -> Result<String, String> {
        // A Bedrock world's database is written out whole: over what something else put in it goes only what was changed here, not
        // all of it as it was when it was read. (Not with the mobs of a chunk among that. They walk from one chunk to another, and
        // where one is, its old and its new chunk have to agree on: it would be there twice, or no more.)
        let mobs = self.docs.iter().any(|d| d.tree.dirty && d.changed("Entities")) || self.map.edits.read().is_ok_and(|l| l.bedrock.keys().any(|k| is_of_mobs(&Key::decode(k))));
        if newer && !mobs && self.bedrock.is_some() && !self.copied {
            db_back(&self.path);
            self.bedrock = Some(BedrockWorld::open(&self.path).map_err(|e| e.to_string())?);
        }
        let mut held = Unwritten { gone: self.gone.clone(), ..Default::default() };
        let result = self.write_docs(only, &mut held);
        if result.is_err() {
            self.put_back(held);
        }
        if newer {
            self.read_again(only.is_none() && result.is_ok());
        }
        result
    }

    /// After a save that failed: what it put into the database (or the console game's save) held here is out of it again, or the
    /// next one would write it even when it was undone in between. What did get to the disk can no longer be undone.
    fn put_back(&mut self, held: Unwritten) {
        self.db_dirty |= held.db;
        self.console_dirty |= held.console;
        self.optimize_on_save |= held.optimize;
        self.world_changed |= held.db || held.console || held.copy;
        if let Some(w) = &mut self.bedrock {
            for (k, was) in held.records {
                match was {
                    Some(v) => drop(w.db.entries.insert(k, v)),
                    None => drop(w.db.entries.remove(&k)),
                }
            }
        }
        if let Some(s) = &mut self.console {
            let entries = &mut s.archive.entries;
            for (at, e) in held.removed.into_iter().rev() {
                entries.insert(at.min(entries.len()), e);
            }
            for (name, was) in held.entries {
                if let Some(e) = entries.iter_mut().find(|e| e.name == name) {
                    e.data = was;
                }
            }
        }
        // (A file is deleted from the disk at once: only what could not be is still to go.)
        if !held.gone.is_empty() {
            let left = std::mem::take(&mut self.gone);
            self.gone = held.gone.into_iter().filter(|g| !matches!(g, DocSource::File(_)) || left.contains(g)).collect();
        }
        self.ops.retain(|(_, op)| !matches!(op, FileOp::Delete(s) if !self.gone.contains(s)));
        if held.written
            && let Ok(mut layer) = self.map.edits.write()
        {
            layer.forget_steps();
        }
    }

    fn write_docs(&mut self, only: Option<usize>, held: &mut Unwritten) -> Result<String, String> {
        // Every save keeps what it replaces (see `fresh_backup_name`): a file is backed up once
        // within a save, not once for the whole time the world is open.
        self.backed_up.clear();
        // (Every file this save replaces is named with the same time.)
        let _stamp = mctk_console::pin_backup_stamp();
        // Files marked deleted go first, so the flags below see what they changed.
        let deleted = if only.is_none() { self.gone.len() } else { 0 };
        if only.is_none() {
            self.apply_deletions(held)?;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        let mut written = 0;
        held.db = std::mem::take(&mut self.db_dirty);
        // Optimize: the database written again whatever changed (writing it is compacting it).
        let optimize = only.is_none() && self.bedrock.is_some() && std::mem::take(&mut self.optimize_on_save);
        let db_before = if optimize { dir_size(&self.path.join("db")) } else { 0 };
        held.optimize = optimize;
        held.db |= optimize;
        // (A working copy is written back to the original with it.)
        self.world_changed |= optimize;
        held.console = std::mem::take(&mut self.console_dirty);
        let edit_count = if only.is_none() { self.map.edits.read().map_or(0, |l| l.chunks().len()) } else { 0 };
        // The World Explorer's edits (with the whole world only).
        let (edited, edit_db, edit_console, edit_deleted) = if only.is_none() { self.save_edits(now, held)? } else { Default::default() };
        // (Those in a dimension that is not shown are among them, though not in `edited`.)
        let had_edits = edit_count > 0 || edit_db || edit_console;
        // (How many chunks those edits were, in every dimension.)
        let edited_chunks = if had_edits { edit_count } else { 0 };
        held.db |= edit_db;
        held.console |= edit_console;
        let changed_world = self.world_changed || held.db || held.console || had_edits;
        let dirty: Vec<usize> = (0..self.docs.len())
            .filter(|&i| only.is_none_or(|o| o == i))
            .filter(|&i| self.docs[i].tree.dirty && !self.docs[i].tree.read_only)
            .collect();
        // The chunks written, for the World Explorer's 3D view to read again.
        let mut chunks: Vec<(i32, i32)> = edited;
        if had_edits {
            self.world_changed = true;
        }
        // The tabs that went into the database, or into the console game's save: they are saved once that is written.
        let mut taken: Vec<(usize, Option<crate::edit::layer::ChunkId>)> = Vec::new();
        for i in dirty {
            match &self.docs[i].source {
                DocSource::JavaChunk { x, z, .. } | DocSource::BedrockChunk { x, z, .. } | DocSource::ConsoleChunk { x, z, .. } => chunks.push((*x, *z)),
                _ => {}
            }
            // Deleted tags go now, and what was new counts as saved.
            self.docs[i].tree.purge_deleted();
            let (source, format, root) = {
                let d = &self.docs[i];
                (d.source.clone(), d.format, d.tree.root.clone())
            };
            let layer_id = self.tab_chunk(&source);
            let folder = match &source {
                DocSource::JavaChunk { region, .. } => region_folder(region),
                _ => "region".into(),
            };
            // (Its light was just worked out for what the World Explorer changed in it.)
            let lit = edit_console && layer_id.as_ref().is_some_and(|id| self.map.edits.read().is_ok_and(|l| l.has_chunk(id)));
            let on_disk = matches!(source, DocSource::File(_) | DocSource::JavaChunk { .. });
            match source {
                DocSource::File(p) => {
                    let bytes =
                        nbt_view::encode(format.unwrap_or(Format::Java(Compression::Gzip)), &root)?;
                    self.backup_file(&p).map_err(|e| e.to_string())?;
                    write_whole(&p, bytes).map_err(|e| e.to_string())?;
                    // A Bedrock world's name is kept twice, in level.dat and in levelname.txt (the
                    // one the game's list and a conversion read): a changed name is written to both.
                    if self.edition == UiEdition::Bedrock && p.file_name().is_some_and(|n| n == "level.dat") {
                        let txt = p.with_file_name("levelname.txt");
                        if let (true, Some(name)) = (txt.is_file(), root.tag.get("LevelName").and_then(Tag::as_str)) {
                            if std::fs::read_to_string(&txt).is_ok_and(|old| old != name) {
                                write_whole(&txt, name).map_err(|e| e.to_string())?;
                            }
                        }
                    }
                }
                DocSource::JavaChunk { region, x, z } => {
                    let r = Region::open(&region).map_err(|e| e.to_string())?;
                    let mut b = RegionBuilder::from_region(&r).map_err(|e| e.to_string())?;
                    // The entities shown among the chunk's tags go back to their own file.
                    let root = self.split_entities(&region, x, z, root, now)?;
                    let pos = ChunkPos::new(x, z);
                    let (lx, lz) = pos.local();
                    b.set(
                        lx,
                        lz,
                        Some(
                            RawChunk::encode(&root, ChunkCompression::Zlib, now)
                                .map_err(|e| e.to_string())?,
                        ),
                    );
                    self.put_region(&region, &b, pos)?;
                }
                DocSource::BedrockKey(k) => {
                    let bytes =
                        mctk_nbt::to_bytes(&root, Flavor::Bedrock).map_err(|e| e.to_string())?;
                    let w = self.bedrock.as_mut().ok_or(t!("workspace.world_not_loaded"))?;
                    held.put(&mut w.db.entries, k, Some(bytes));
                    held.db = true;
                }
                DocSource::BedrockChunk { dim, x, z } => {
                    // The tab holds the chunk's entities, block entities and ticks only. The World Explorer's other unsaved
                    // changes to it (blocks, biomes) are let go of below, so they are written with it.
                    let mut changed = ["BlockEntities", "PendingTicks", "Entities"].map(|list| self.docs[i].changed(list));
                    if let (Some(id), Ok(layer), Some(w)) = (&layer_id, self.map.edits.read(), self.bedrock.as_mut()) {
                        for (k, v) in layer.records_of(id) {
                            // (What it changed and the tab has too is as the tab has it.)
                            match Key::decode(k) {
                                Key::Chunk(c) if c.tag == ChunkTag::BlockEntity => changed[0] = true,
                                Key::Chunk(c) if c.tag == ChunkTag::PendingTicks => changed[1] = true,
                                k if is_of_mobs(&k) => changed[2] = true,
                                _ => {}
                            }
                            held.put(&mut w.db.entries, k.clone(), v.clone());
                        }
                    }
                    self.save_bedrock_chunk(dim, x, z, &root, changed, held)?;
                    held.db = true;
                }
                DocSource::ConsoleEntry(name) => {
                    let data = match format {
                        Some(Format::Java(c)) => nbt_view::compress(c, mctk_nbt::to_bytes(&root, Flavor::Java).map_err(|e| e.to_string())?)?,
                        Some(f @ Format::Grf(_)) => nbt_view::encode(f, &root)?,
                        _ => continue,
                    };
                    let s = self.console.as_mut().ok_or(t!("workspace.save_not_loaded"))?;
                    if let Some(e) = s.archive.entries.iter_mut().find(|e| e.name == name) {
                        held.put_entry(e, data);
                    }
                    held.console = true;
                }
                DocSource::ConsoleChunk { entry, x, z } => {
                    let s = self.console.as_mut().ok_or(t!("workspace.save_not_loaded"))?;
                    let (codec, began) = (s.platform.chunk_codec(), s.archive.original_version);
                    let e = s
                        .archive
                        .entries
                        .iter_mut()
                        .find(|e| e.name == entry)
                        .ok_or(t!("workspace.region_missing"))?;
                    let r = ConsoleRegion::parse(e.data.clone()).map_err(|e| e.to_string())?.of_save(began);
                    let mut b = ConsoleRegionBuilder::default();
                    for (lx, lz) in r.chunks().collect::<Vec<_>>() {
                        b.set(lx, lz, r.raw_chunk(lx, lz).map_err(|e| e.to_string())?);
                    }
                    let (lx, lz) = (x.rem_euclid(32) as usize, z.rem_euclid(32) as usize);
                    let mut root = root;
                    if lit {
                        let saved = r.raw_chunk(lx, lz).ok().flatten().and_then(|c| c.nbt().ok());
                        if let (Some(saved), Some(level)) = (saved, root.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut)) {
                            for k in ["SkyLight", "BlockLight", "HeightMap"] {
                                if let Some(t) = saved.tag.get("Level").and_then(|l| l.get(k)) {
                                    level.insert(k.into(), t.clone());
                                }
                            }
                        }
                    }
                    b.set(lx, lz, Some(console_chunk_over(&root, &r, lx, lz, codec, now)?));
                    held.put_entry(e, b.build().map_err(|e| e.to_string())?);
                    held.console = true;
                }
            }
            written += 1;
            if !on_disk {
                taken.push((i, layer_id));
                continue;
            }
            if let Some(id) = layer_id {
                if let Ok(mut layer) = self.map.edits.write() {
                    match folder.as_str() {
                        "region" => layer.forget(&id),
                        "entities" => layer.forget_entities(&id),
                        _ => {}
                    }
                }
            }
            self.docs[i].tree.mark_saved();
            // (In a working copy: it is saved once that has gone back to the original.)
            held.copy |= self.copied;
        }
        if held.db {
            db_back(&self.path);
            let w = self.bedrock.as_ref().ok_or(t!("workspace.world_not_loaded"))?;
            let backup = (!self.copied).then(|| fresh_backup_name(&self.path, "_db_MCTBackup.zip"));
            write_db_anew(&self.path, &w.db.entries, backup.as_deref())?;
            held.settled();
        }
        let mut signed = Ok(());
        if held.console {
            let s = self.console.as_mut().ok_or(t!("workspace.save_not_loaded"))?;
            // (A file that was added here is written with its own tab only.)
            let own = |name: &String| taken.iter().any(|(i, _)| matches!(&self.docs[*i].source, DocSource::ConsoleEntry(n) if n == name));
            let (later, now): (Vec<_>, Vec<_>) = std::mem::take(&mut s.archive.entries).into_iter().partition(|e| self.added.contains(&e.name) && !own(&e.name));
            s.archive.entries = now;
            let bytes = s.encode();
            s.archive.entries.extend(later);
            let bytes = bytes.map_err(|e| e.to_string())?;
            let target = s.source.clone();
            // (A .bin's save is unpacked in the temporary folder, which may since have been tidied.)
            if let Some(folder) = target.parent() {
                std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            if target.is_file() {
                std::fs::copy(&target, fresh_backup_name(&target, "_MCTBackup"))
                    .map_err(|e| e.to_string())?;
            }
            write_whole(&target, bytes).map_err(|e| e.to_string())?;
            self.added.retain(|n| !own(n));
            held.settled();
            if self.is_ps3() {
                signed = crate::ps3_save::resign_after_change(&target);
            }
        }
        for (i, id) in taken {
            if let (Some(id), Ok(mut layer)) = (id, self.map.edits.write()) {
                layer.forget(&id);
            }
            self.docs[i].tree.mark_saved();
            self.docs[i].note_stored();
            held.copy |= self.copied;
        }
        // (Those are written also when their save folder could not be signed again.)
        signed?;
        // A saved world carries MCToolKit's logo as its picture: Java and Bedrock here, a Wii U save's companion, and the
        // PlayStation 3 folder's images (signed again above). The one it had is kept.
        if written > 0 || changed_world {
            // (A file opened on its own is no world: nothing is put beside it.)
            if self.console.is_none() && self.path.is_dir() && !self.is_single_file() {
                let (path, bedrock) = (self.path.clone(), self.bedrock.is_some());
                mctk_convert::route::put_logo(&path, bedrock, |own| self.backup_file(own));
            }
            let wiiu = self.console.as_ref().filter(|s| s.platform == mctk_console::Platform::WiiU).map(|s| s.source.clone());
            if let Some(save) = wiiu
                && let Some(ext) = mctk_console::read_wiiu_ext(&save)
            {
                let logo = mctk_convert::route::default_png(64, 64);
                if ext.thumbnail != logo && self.backup_file(&mctk_console::wiiu_ext_path(&save)).is_ok() {
                    mctk_console::write_wiiu_ext(&save, &ext.name, &logo).map_err(|e| e.to_string())?;
                }
            }
        }
        if self.copied && (written > 0 || self.world_changed) {
            self.sync_back()?;
        }
        self.world_changed = false;
        if had_edits {
            if let Ok(mut l) = self.map.edits.write() {
                l.clear();
            }
        }
        if edit_deleted {
            // Chunks gone: the flat map is drawn again too.
            self.map.reload(self.path.clone());
        } else if !chunks.is_empty() {
            self.map.chunks_changed(&chunks);
        }
        if only.is_none() {
            self.fresh_files.clear();
            self.edited_files.clear();
            self.rename_log.clear();
            self.rename_redo.clear();
            self.ops.clear();
            self.ops_redo.clear();
        }
        let written = written + deleted;
        let mut msg = if written == 0 && !changed_world && !optimize {
            t!("common.nothing_to_save").to_string()
        } else {
            // Chunks edited in the World Explorer are not documents, and are counted apart.
            let parts: Vec<String> = [(written, "file"), (edited_chunks, "chunk")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| crate::i18n::counted(n, what))
                .collect();
            if parts.is_empty() { t!("common.saved_your_changes").to_string() } else { t!("workspace.saved", value = crate::i18n::list(&parts)) }
        };
        if optimize {
            let after = dir_size(&self.path.join("db"));
            let sizes = t!("workspace.down_to", value = human_size(db_before), value2 = human_size(after));
            msg = if written == 0 && !had_edits { t!("workspace.optimized_the_database", sizes = sizes) } else { t!("workspace.the_database_optimized", msg = msg, sizes = sizes) };
        }
        Ok(msg)
    }

    /// Whether this is an Xbox 360 world, which can also be saved into a `.bin` package.
    pub fn is_xbox360(&self) -> bool {
        self.console.as_ref().is_some_and(|s| s.platform == mctk_console::Platform::Xbox360)
    }

    pub fn is_ps3(&self) -> bool {
        self.console.as_ref().is_some_and(|s| s.platform == mctk_console::Platform::Ps3)
    }

    /// Whether saving this world asks what to save it as.
    pub fn asks_how_to_save(&self) -> bool {
        self.is_xbox360() || self.is_ps3() || self.bedrock.is_some()
    }

    /// Whether something is to be asked before this world is saved: how to, or whether to save over what something else wrote.
    pub fn asks_before_saving(&self) -> bool {
        self.asks_how_to_save() || self.in_the_way().is_some()
    }

    /// What speaks against saving this world now. (Not to be asked in every frame: it looks at all the world's files.)
    pub fn in_the_way(&self) -> Option<InTheWay> {
        // (Only by the lock file in a world's folder. A save that is one file could be open here just now, for the map.)
        let locks = matches!(self.edition, UiEdition::Java | UiEdition::Bedrock) && self.original.is_dir();
        if locks && safety::game_has_open(&self.original).is_some() {
            return Some(InTheWay::InGame);
        }
        self.changed_on_disk().then_some(InTheWay::Newer)
    }

    /// The file a console world was read from (a PS3 `GAMEDATA`).
    pub fn console_file(&self) -> Option<PathBuf> {
        self.console.as_ref().map(|s| s.source.clone())
    }

    /// Renames a Bedrock world (in an open `level.dat` too, or its tab would bring the old name back).
    pub fn rename_bedrock(&mut self, name: &str) -> Result<(), String> {
        let source = DocSource::File(self.path.join("level.dat"));
        let open = self.docs.iter().position(|d| matches!(&d.source, DocSource::File(p) if *p == self.path.join("level.dat")));
        let was = (self.active, self.show_explorer);
        let i = match open {
            Some(i) => i,
            None => {
                self.open_doc(source)?;
                self.docs.len().checked_sub(1).ok_or(t!("workspace.level_dat_did_not_open"))?
            }
        };
        let root = &mut self.docs[i].tree.root;
        if root.tag.get("LevelName").and_then(Tag::as_str) != Some(name) {
            if let Some(c) = root.tag.as_compound_mut() {
                c.insert("LevelName".into(), Tag::String(name.into()));
            }
            self.docs[i].tree.mark_unsaved();
            self.writing(|ws| write_whole(ws.path.join("levelname.txt"), name)).map_err(|e| e.to_string())?;
            self.world_changed = true;
            self.name = name.to_string();
        }
        self.save_doc(i)?;
        if open.is_none() {
            self.close_doc(i);
            (self.active, self.show_explorer) = was;
        }
        Ok(())
    }

    /// The package this world's `savegame.dat` came out of, while it is there.
    pub fn package(&self) -> Option<PathBuf> {
        match &self.from_package {
            Some(package) => Some(package.clone()).filter(|p| p.is_file()),
            None => mctk_console::package_of(&self.original),
        }
    }

    /// Puts the saved `savegame.dat` into the `.bin` at `package` (made if there is none), signed with the
    /// keyvault when there is one.
    pub fn pack_into(&self, package: &Path, details: &mctk_console::PackageDetails, keyvault: Option<&[u8]>) -> Result<(), String> {
        let save = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
        let bytes = std::fs::read(&save.source).map_err(|e| e.to_string())?;
        // The keyvault is read first: a bad one must leave the package as it was.
        let keys = keyvault.map(|b| mctk_console::KeyVault::parse(b).map_err(|e| e.to_string())).transpose()?;
        let picture = Some(mctk_convert::route::default_png(64, 64));
        mctk_console::write_package(package, &bytes, details, picture.as_deref(), keys.as_ref()).map_err(|e| e.to_string())
    }

    /// Adds the saved `savegame.dat` to the Xenia emulator's saves.
    pub fn save_to_xenia(&self, dialog: &crate::xbox_save::XboxDialog) -> Result<String, String> {
        let save = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
        let bytes = std::fs::read(&save.source).map_err(|e| e.to_string())?;
        let picture = Some(mctk_convert::route::default_png(64, 64));
        dialog.save_to_xenia(&bytes, picture.as_deref())
    }

    /// Copies the saved `savegame.dat` to `dest`, keeping what was there as a backup, with the world's picture
    /// beside it (unless there is one).
    pub fn copy_save_to(&self, dest: &Path) -> Result<(), String> {
        let e = |e: std::io::Error| e.to_string();
        let save = self.console.as_ref().ok_or(t!("workspace.save_not_loaded"))?;
        if dest.is_file() {
            std::fs::copy(dest, fresh_backup_name(dest, "_MCTBackup")).map_err(e)?;
        }
        write_whole(dest, std::fs::read(&save.source).map_err(e)?).map_err(e)?;
        let picture = dest.with_file_name("icon.png");
        if !picture.exists() {
            std::fs::write(picture, mctk_convert::route::default_png(64, 64)).map_err(e)?;
        }
        Ok(())
    }

    /// Writes the working copy over the original, keeping a backup of the original.
    pub fn sync_back(&mut self) -> Result<(), String> {
        let e = |e: std::io::Error| e.to_string();
        if self.original.is_dir() {
            zip_dir(
                &self.original,
                &fresh_backup_name(&self.original, "_MCTBackup.zip"),
            )
            .map_err(e)?;
            // (Moved aside in one go: deleted file by file, half of it would be gone when one of them is in use.)
            let aside = beside(&self.original, "_mctk_old");
            let _ = std::fs::remove_dir_all(&aside);
            std::fs::rename(&self.original, &aside).map_err(e)?;
            if let Err(err) = copy_dir(&self.path, &self.original) {
                let _ = std::fs::remove_dir_all(&self.original);
                let _ = std::fs::rename(&aside, &self.original);
                return Err(e(err));
            }
            let _ = std::fs::remove_dir_all(&aside);
        } else if self.edition == UiEdition::Bedrock {
            // .mcworld: packed again, beside it first. (Stopped half way, by a full disk say, it is still the old one.)
            std::fs::copy(&self.original, fresh_backup_name(&self.original, "_MCTBackup")).map_err(e)?;
            let new = beside(&self.original, "_mctk_new");
            if let Err(err) = zip_dir(&self.path, &new).and_then(|()| std::fs::rename(&new, &self.original)) {
                let _ = std::fs::remove_file(&new);
                return Err(e(err));
            }
        } else {
            std::fs::copy(&self.original, fresh_backup_name(&self.original, "_MCTBackup")).map_err(e)?;
            write_whole(&self.original, std::fs::read(&self.path).map_err(e)?).map_err(e)?;
        }
        Ok(())
    }
}

/// What a save has taken in but not written to the disk yet, and what was there before (see [`Workspace::put_back`]).
#[derive(Default)]
struct Unwritten {
    db: bool,
    console: bool,
    /// The database was to be made smaller too.
    optimize: bool,
    /// Something is written, but to a working copy.
    copy: bool,
    /// Some of the World Explorer's changes are on the disk.
    written: bool,
    /// What was marked deleted.
    gone: Vec<DocSource>,
    /// What the records of the database, and the files in the console game's save, held that this save changed or removed.
    records: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>>,
    entries: Vec<(String, Vec<u8>)>,
    removed: Vec<(usize, mctk_console::ArchiveEntry)>,
}

impl Unwritten {
    /// Puts a record into the database, or takes it out.
    fn put(&mut self, db: &mut std::collections::BTreeMap<Vec<u8>, Vec<u8>>, key: Vec<u8>, value: Option<Vec<u8>>) {
        let was = match value {
            Some(v) => db.insert(key.clone(), v),
            None => db.remove(&key),
        };
        self.records.entry(key).or_insert(was);
    }

    /// Puts a file into the console game's save.
    fn put_entry(&mut self, e: &mut mctk_console::ArchiveEntry, data: Vec<u8>) {
        let was = std::mem::replace(&mut e.data, data);
        if !self.entries.iter().any(|(name, _)| *name == e.name) {
            self.entries.push((e.name.clone(), was));
        }
    }

    /// All of that is on the disk now.
    fn settled(&mut self) {
        *self = Unwritten { db: self.db, console: self.console, optimize: self.optimize, copy: self.copy, written: true, ..Default::default() };
    }
}

/// Whether a record of a Bedrock world's database is about a chunk's mobs: which it has, or one of them.
fn is_of_mobs(key: &Key) -> bool {
    match key {
        Key::ActorDigest { .. } | Key::Actor(_) => true,
        Key::Chunk(c) => c.tag == ChunkTag::Entity,
        _ => false,
    }
}

/// `path` with `ending` after its name.
fn beside(path: &Path, ending: &str) -> PathBuf {
    path.with_file_name(format!("{}{ending}", path.file_name().unwrap_or_default().to_string_lossy()))
}

/// Writes a Bedrock world's database anew, the one it has kept in the zip `backup` first. When that fails, it has that one still,
/// and nothing else is left of it.
fn write_db_anew(world: &Path, entries: &std::collections::BTreeMap<Vec<u8>, Vec<u8>>, backup: Option<&Path>) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    let (db, new, aside) = (world.join("db"), world.join("db_mctk_new"), world.join("db_mctk_old"));
    let written = (|| {
        let _ = std::fs::remove_dir_all(&new);
        mctk_leveldb::write_db(&new, entries, mctk_leveldb::WriteOptions::default()).map_err(|e| e.to_string())?;
        if let Some(backup) = backup {
            zip_dir(&db, backup).map_err(e)?;
        }
        // The old one is moved aside in one go: deleted file by file, half of it would be gone when one of them is in use.
        let _ = std::fs::remove_dir_all(&aside);
        std::fs::rename(&db, &aside).map_err(e)?;
        std::fs::rename(&new, &db).map_err(|why| {
            let _ = std::fs::rename(&aside, &db);
            e(why)
        })
    })();
    if written.is_ok() {
        let _ = std::fs::remove_dir_all(&aside);
    } else if db.is_dir() {
        let _ = std::fs::remove_dir_all(&new);
        backup.inspect(|zip| drop(std::fs::remove_file(zip)));
    }
    written
}

/// A Bedrock world's database is moved aside when it is written anew. Stopped in between (the power went), the world is left
/// without one: then that is it. (Version 1.9.8 took the old one away first: there the new one is left, whole.)
pub(crate) fn db_back(world: &Path) {
    let db = world.join("db");
    let left = mctk_world::DB_ASIDE.map(|name| world.join(name)).into_iter().find(|p| p.is_dir());
    if let Some(left) = left.filter(|_| !db.exists()) {
        let _ = std::fs::rename(left, db);
    }
}

/// Region files list their chunks; everything else is a plain file.
pub fn region_chunks(path: &Path) -> Vec<(i32, i32)> {
    let Ok(r) = Region::open(path) else {
        return Vec::new();
    };
    let Some(pos) = r.position() else {
        return Vec::new();
    };
    r.chunks()
        .map(|(lx, lz)| {
            let c = pos.chunk(lx, lz);
            (c.x, c.z)
        })
        .collect()
}

/// Chunks stored in a console region entry, as absolute chunk coordinates.
pub fn console_region_chunks(save: &ConsoleSave, entry: &str) -> Vec<(i32, i32)> {
    let Some((_, rx, rz, e)) = save
        .archive
        .regions()
        .into_iter()
        .find(|r| r.3.name == entry)
    else {
        return Vec::new();
    };
    let Ok(r) = ConsoleRegion::parse(e.data.clone()) else {
        return Vec::new();
    };
    r.chunks()
        .map(|(lx, lz)| (rx * 32 + lx as i32, rz * 32 + lz as i32))
        .collect()
}

/// A file that will not open as NBT, such as the console's binary map-id table.
fn not_nbt(_name: &str, _why: &str) -> String {
    t!("workspace.invalid_nbt_file").to_string()
}

/// A drag-select over the side panel's rows: where it began (relative to the top of the rows, so
/// it follows scrolling), the selection it adds to, and whether it has moved far enough to count.
pub struct FileMarquee {
    pub start: Vec2,
    pub base: Vec<PathBuf>,
    pub base_entries: Vec<DocSource>,
    pub active: bool,
}

/// Whether a file's name says it is a game rules file.
pub(crate) fn is_grf_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".grf")
}

/// The player files of a Java world: `players/data` (26.x), `playerdata` (1.7.6 to 1.21) and the plain
/// `players` folder of older worlds (named after the player), whatever the case of `.dat`. `.dat_old`
/// backups are not players of their own.
pub(crate) fn java_players(world: &Path) -> Vec<(String, DocSource)> {
    let mut out = Vec::new();
    // (Spelled as the list of all files spells them: a player is known again by that, see `player_of`.)
    for dir in [Path::new("players").join("data"), "playerdata".into(), "players".into()] {
        let Ok(rd) = std::fs::read_dir(world.join(dir)) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dat")) {
                out.push((p.file_stem().unwrap_or_default().to_string_lossy().to_string(), DocSource::File(p)));
            }
        }
    }
    out
}

/// Whether a Bedrock database key holds a player: the host (`~local_player`) and every other player
/// (`player_<id>`, `player_server_<id>`).
pub(crate) fn is_bedrock_player_key(k: &[u8]) -> bool {
    k == b"~local_player" || k.starts_with(b"player_")
}

#[cfg(test)]
mod player_list_tests {
    use super::*;

    #[test]
    fn java_players_come_from_every_folder_the_versions_use() {
        let root = std::env::temp_dir().join(format!("mctk-java-players-{}", std::process::id()));
        for (dir, files) in [("players/data", &["a.dat", "a.dat_old"][..]), ("playerdata", &["b.dat", "c.DAT"]), ("players", &["Steve.dat"])] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            for f in files {
                std::fs::write(root.join(dir).join(f), b"x").unwrap();
            }
        }
        // `players/data` is a folder inside `players`, not a player.
        let mut names: Vec<String> = java_players(&root).into_iter().map(|p| p.0).collect();
        names.sort();
        assert_eq!(names, ["Steve", "a", "b", "c"]);
        let data = std::fs::read_dir(root.join("players")).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).unwrap();
        let listed = player_of(&DocSource::File(data.join("a.dat")));
        assert!(java_players(&root).iter().any(|p| player_of(&p.1) == listed), "{listed:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn bedrock_players_are_the_host_and_every_player_key() {
        for yes in [&b"~local_player"[..], b"player_1234", b"player_server_abcd"] {
            assert!(is_bedrock_player_key(yes));
        }
        assert!(!is_bedrock_player_key(b"map_1") && !is_bedrock_player_key(b"actorprefix"));
    }
}

#[cfg(test)]
mod backup_names {
    use super::*;

    #[test]
    fn every_save_gets_a_backup_of_its_own_named_by_its_time() {
        let dir = std::env::temp_dir().join(format!("mctk-backup-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("r.0.0.mca");
        let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
        let _pin = mctk_console::pin_backup_stamp();
        let stamp = mctk_console::backup_stamp();
        let mut got = Vec::new();
        for _ in 0..3 {
            let b = fresh_backup_name(&file, "_MCTBackup");
            std::fs::write(&b, b"x").unwrap();
            got.push(name(&b));
        }
        assert_eq!(got, [format!("r.0.0.mca_MCTBackup_{stamp}"), format!("r.0.0.mca_MCTBackup_{stamp}_2"), format!("r.0.0.mca_MCTBackup_{stamp}_3")]);
        assert_eq!(name(&fresh_backup_name(&dir.join("World"), "_MCTBackup.zip")), format!("World_MCTBackup_{stamp}.zip"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod on_disk_tests {
    use super::*;

    /// A folder of its own with a small Java world in it.
    fn world(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mctk-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("region")).unwrap();
        let mut data = Compound::new();
        data.insert("DataVersion".into(), Tag::Int(3465));
        let mut root = Compound::new();
        root.insert("Data".into(), Tag::Compound(data));
        let bytes = mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(root) }, Flavor::Java).unwrap();
        for f in ["level.dat", "notes.dat"] {
            std::fs::write(dir.join(f), &bytes).unwrap();
        }
        dir
    }

    /// What something else writes to an open world is noticed, until the whole of it is saved. What is written from here (a file
    /// renamed or pasted, a save, its backups) is not taken for that, and neither is a lock file.
    #[test]
    fn what_something_else_writes_to_a_world_is_noticed() {
        let dir = world("world");
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.rename_file(&dir.join("notes.dat"), "other.dat").unwrap();
        ws.clip_files(&[dir.join("other.dat")], false);
        ws.paste_file(&dir.join("region")).unwrap();
        std::fs::write(dir.join("session.lock"), b"x").unwrap();
        assert!(dir.join("region/other.dat").is_file() && !ws.changed_on_disk() && !ws.asks_before_saving());

        ws.open_doc(DocSource::File(dir.join("other.dat"))).unwrap();
        ws.open_doc(DocSource::File(dir.join("level.dat"))).unwrap();
        std::fs::write(dir.join("region/r.0.0.mca"), b"the game's").unwrap();
        assert!(ws.changed_on_disk() && ws.asks_before_saving());
        // Neither another name for a file nor one tab saved makes that good.
        ws.rename_file(&dir.join("region/other.dat"), "third.dat").unwrap();
        ws.docs[0].tree.mark_unsaved();
        ws.save_doc(0).unwrap();
        assert!(!ws.docs[0].tree.dirty && ws.changed_on_disk());
        ws.docs[1].tree.mark_unsaved();
        ws.save().unwrap();
        assert!(!ws.dirty() && !ws.changed_on_disk());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn named(k: &str, v: i32) -> NamedTag {
        let mut c = Compound::new();
        c.insert(k.into(), Tag::Int(v));
        NamedTag { name: String::new(), tag: Tag::Compound(c) }
    }

    fn level(ws: &Workspace, i: usize) -> Option<i64> {
        ws.docs[i].tree.root.tag.get("Level").and_then(Tag::as_i64)
    }

    /// A console game's save with these files in it, each with `Level` 1.
    fn console(platform: mctk_console::Platform, files: &[&str], source: &Path) -> mctk_console::ConsoleSave {
        let data = nbt_view::compress(Compression::Gzip, mctk_nbt::to_bytes(&named("Level", 1), Flavor::Java).unwrap()).unwrap();
        let entries = files.iter().map(|n| mctk_console::ArchiveEntry::new(*n, data.clone(), 0)).collect();
        mctk_console::ConsoleSave { platform, archive: mctk_console::SaveArchive::new(9, entries, false), source: source.into(), gamedata_compressed: false }
    }

    /// A save that cannot write the database, or the console game's save, leaves the world unsaved with all that was changed,
    /// and does no harm to what is on the disk. The next one writes it, but not what was undone in between.
    #[test]
    fn a_save_that_fails_leaves_the_world_unsaved() {
        let settings = Settings::default();

        let dir = world("bedrock");
        std::fs::remove_file(dir.join("notes.dat")).unwrap();
        std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
        let record = |k: &[u8]| (k.to_vec(), mctk_nbt::to_bytes(&named("Level", 1), Flavor::Bedrock).unwrap());
        let [host, guest, other, painted, new] = [&b"~local_player"[..], b"player_1", b"player_2", b"painted", b"new"].map(<[u8]>::to_vec);
        mctk_leveldb::write_db(dir.join("db"), &[&host, &guest, &other, &painted].map(|k| record(k)).into(), mctk_leveldb::WriteOptions::default()).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &settings, false, false).unwrap();
        ws.open_doc(DocSource::BedrockKey(host.clone())).unwrap();
        ws.docs[0].tree.replace_tag(named("Level", 7).tag, false);
        ws.mark_deleted(DocSource::BedrockKey(guest.clone()));
        ws.mark_deleted(DocSource::BedrockKey(other.clone()));
        for k in [&painted, &new] {
            let mut layer = ws.map.edits.write().unwrap();
            layer.begin("painted");
            layer.set_bedrock(("minecraft:overworld".into(), 0, 0), k.clone(), Some(b"x".to_vec()));
            layer.commit();
        }
        // (A file where the new database is to be written.)
        std::fs::write(dir.join("db_mctk_new"), b"x").unwrap();
        for _ in 0..2 {
            assert!(ws.save().is_err());
            assert!(ws.dirty(), "there is something to save still");
            let there = mctk_leveldb::Db::open(dir.join("db")).unwrap();
            assert!(there.entries.contains_key(&guest) && there.entries[&host] == record(&host).1, "the world is as it was");
            assert!(ws.docs[0].tree.dirty && ws.gone == [&guest, &other].map(|k| DocSource::BedrockKey(k.clone())), "and so is what was done to it");
        }
        // Undone now: the second deletion, and all that was painted.
        ws.undo_any().unwrap();
        assert_eq!(ws.gone, [DocSource::BedrockKey(guest.clone())]);
        (0..2).for_each(|_| assert!(ws.map.edits.write().unwrap().undo().is_some()));
        std::fs::remove_file(dir.join("db_mctk_new")).unwrap();
        ws.save().unwrap();
        assert!(!ws.dirty() && !dir.join("db_mctk_old").exists());
        let mut again = Workspace::open(&dir, UiEdition::Bedrock, &settings, false, false).unwrap();
        let there = &again.bedrock.as_ref().unwrap().db.entries;
        assert!(!there.contains_key(&guest) && there.contains_key(&other));
        assert!(there[&painted] == record(&painted).1 && !there.contains_key(&new));
        again.open_doc(DocSource::BedrockKey(host)).unwrap();
        assert_eq!(level(&again, 0), Some(7));
        let _ = std::fs::remove_dir_all(&dir);

        let dir = world("console");
        let file = dir.join("GAMEDATA");
        let files = ["level.dat", "first.dat", "second.dat", "notes.dat"];
        std::fs::write(&file, console(mctk_console::Platform::Ps3, &files, &file).encode().unwrap()).unwrap();
        let mut ws = Workspace::open(&file, UiEdition::Ps3, &settings, false, false).unwrap();
        let names = |ws: &Workspace| ws.console.as_ref().unwrap().archive.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        ws.open_doc(DocSource::ConsoleEntry("notes.dat".into())).unwrap();
        ws.docs[0].tree.replace_tag(named("Level", 7).tag, false);
        ws.mark_deleted(DocSource::ConsoleEntry("second.dat".into()));
        ws.mark_deleted(DocSource::ConsoleEntry("first.dat".into()));
        let locked = |on: bool| {
            let mut p = std::fs::metadata(&file).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(&file, p).unwrap();
        };
        locked(true);
        for _ in 0..2 {
            assert!(ws.save().is_err());
            assert!(ws.dirty() && ws.docs[0].tree.dirty && ws.gone.len() == 2, "there is something to save still");
            assert_eq!(names(&ws), files);
        }
        ws.undo_any().unwrap();
        locked(false);
        ws.save().unwrap();
        assert!(!ws.dirty());
        let mut again = Workspace::open(&file, UiEdition::Ps3, &settings, false, false).unwrap();
        assert_eq!(names(&again), ["level.dat", "first.dat", "notes.dat"]);
        again.open_doc(DocSource::ConsoleEntry("notes.dat".into())).unwrap();
        assert_eq!(level(&again, 0), Some(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Game rules put in the place of others, or added, are in the save once their own tab is saved. Closed without, they are gone,
    /// and another tab's save does not write them.
    #[test]
    fn game_rules_that_were_not_saved_are_not_written() {
        let dir = world("rules");
        let file = dir.join("GAMEDATA");
        std::fs::write(&file, console(mctk_console::Platform::Ps3, &["level.dat", "pack.grf"], &file).encode().unwrap()).unwrap();
        let open = || Workspace::open(&file, UiEdition::Ps3, &Settings::default(), false, false).unwrap();
        let names = |ws: &Workspace| ws.console.as_ref().unwrap().archive.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        let rules = |ws: &mut Workspace| {
            ws.open_doc(DocSource::ConsoleEntry("pack.grf".into())).unwrap();
            level(ws, ws.active.unwrap())
        };
        let other = nbt_view::compress(Compression::Gzip, mctk_nbt::to_bytes(&named("Level", 7), Flavor::Java).unwrap()).unwrap();
        let new = || {
            let (packing, root) = mctk_console::grf_new(mctk_console::Platform::Ps3);
            mctk_console::grf_write(packing, &root).unwrap()
        };
        let mut ws = open();
        // Replaced and added, each closed without saving.
        ws.put_grf(Some("pack.grf".into()), other.clone()).unwrap();
        assert!(ws.dirty() && level(&ws, 0) == Some(7));
        ws.close_doc(0);
        ws.put_grf(None, new()).unwrap();
        assert!(ws.dirty() && names(&ws) == ["level.dat", "pack.grf", "requiredGameRules.grf"]);
        ws.close_doc(0);
        assert!(!ws.dirty() && names(&ws) == ["level.dat", "pack.grf"] && rules(&mut ws) == Some(1));
        ws.close_doc(0);
        // Another tab's save leaves them out, and they are still there to be saved.
        ws.open_doc(DocSource::ConsoleEntry("level.dat".into())).unwrap();
        ws.put_grf(Some("pack.grf".into()), other).unwrap();
        ws.put_grf(None, new()).unwrap();
        ws.docs[0].tree.replace_tag(named("Level", 3).tag, false);
        ws.save_doc(0).unwrap();
        let mut now = open();
        assert!(names(&now) == ["level.dat", "pack.grf"] && rules(&mut now) == Some(1));
        assert!(ws.dirty() && names(&ws).len() == 3);
        // Saved, they are in it, and stay when their tabs are closed.
        ws.save().unwrap();
        (0..3).for_each(|_| ws.close_doc(0));
        let mut now = open();
        assert!(!ws.dirty() && names(&ws) == names(&now) && names(&now).len() == 3 && rules(&mut now) == Some(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PlayStation 3 save that is written but cannot be signed again: what was changed in it counts as saved (undone, it is a
    /// change again), and the world is still to be saved.
    #[test]
    fn a_save_that_cannot_be_signed_is_written() {
        let dir = world("unsigned");
        let (file, signing) = (dir.join("GAMEDATA"), ["PARAM.SFO", "METADATA", "THUMB"].map(|f| dir.join(f)));
        std::fs::write(&file, console(mctk_console::Platform::Ps3, &["level.dat", "notes.dat"], &file).encode().unwrap()).unwrap();
        signing.iter().for_each(|f| std::fs::write(f, b"x").unwrap());
        let open = || {
            let mut ws = Workspace::open(&file, UiEdition::Ps3, &Settings::default(), false, false).unwrap();
            ws.open_doc(DocSource::ConsoleEntry("notes.dat".into())).unwrap();
            ws
        };
        let mut ws = open();
        ws.docs[0].tree.replace_tag(named("Level", 7).tag, false);
        assert!(ws.save().is_err());
        assert_eq!((level(&open(), 0), ws.dirty(), ws.docs[0].tree.dirty), (Some(7), true, false));
        ws.docs[0].tree.undo();
        assert!(ws.docs[0].tree.dirty);
        signing.iter().for_each(|f| std::fs::remove_file(f).unwrap());
        ws.save().unwrap();
        assert!(!ws.dirty() && level(&open(), 0) == Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region file that cannot be written: nothing of the save is on the disk, so the World Explorer's steps can still be undone.
    #[test]
    fn what_was_not_written_can_be_undone() {
        let dir = world("locked");
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        let change = |ws: &Workspace, v: i32| {
            let mut layer = ws.map.edits.write().unwrap();
            layer.begin("changed");
            layer.set_java(("minecraft:overworld".into(), 0, 0), crate::edit::layer::JavaChunk { root: Some(named("Level", v)), entities: None });
            layer.commit();
        };
        let locked = |on: bool| {
            let file = dir.join("region/r.0.0.mca");
            let mut p = std::fs::metadata(&file).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(&file, p).unwrap();
        };
        change(&ws, 1);
        ws.save().unwrap();
        change(&ws, 2);
        locked(true);
        assert!(ws.save().is_err() && ws.dirty());
        assert!(ws.map.edits.write().unwrap().undo().is_some());
        locked(false);
        assert!(!ws.dirty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What was changed in a dimension other than the one shown is saved too, and counts as saved then.
    #[test]
    fn what_was_changed_in_another_dimension_is_saved() {
        let dir = world("nether");
        std::fs::create_dir_all(dir.join("DIM-1/region")).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        let chunk = crate::edit::layer::JavaChunk { root: Some(named("Level", 1)), entities: None };
        ws.map.edits.write().unwrap().java.insert(("minecraft:the_nether".into(), 0, 0), chunk);
        assert!(ws.dirty() && ws.map.dimension == "minecraft:overworld");
        ws.save().unwrap();
        assert!(!ws.dirty() && dir.join("DIM-1/region/r.0.0.mca").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Bedrock world whose save was stopped with the old database moved aside and the new one not there yet has the old one.
    #[test]
    fn a_database_left_aside_is_put_back() {
        for left in mctk_world::DB_ASIDE {
            let dir = world("aside");
            std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
            mctk_leveldb::write_db(dir.join(left), &[(b"player_1".to_vec(), b"x".to_vec())].into(), mctk_leveldb::WriteOptions::default()).unwrap();
            let ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
            assert!(ws.bedrock.as_ref().unwrap().db.entries.contains_key(&b"player_1"[..]) && !ws.changed_on_disk());
            assert!(dir.join("db").is_dir() && !dir.join(left).exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A rename whose old name something else has by now is not undone over it, and can still be undone once that is gone.
    #[test]
    fn undoing_a_rename_writes_over_nothing() {
        let dir = world("rename-back");
        let (one, two) = (dir.join("one.dat"), dir.join("two.dat"));
        std::fs::write(&one, b"mine").unwrap();
        let mut ws = Workspace::for_file(&one, "one");
        ws.rename_file(&one, "two.dat").unwrap();
        std::fs::write(&one, b"theirs").unwrap();
        assert!(ws.undo_any().is_err() && ws.file_undo(&two).is_err());
        assert!(std::fs::read(&one).unwrap() == b"theirs" && std::fs::read(&two).unwrap() == b"mine");
        std::fs::remove_file(&one).unwrap();
        ws.undo_any().unwrap();
        assert!(std::fs::read(&one).unwrap() == b"mine" && !two.exists());
        std::fs::write(&two, b"theirs").unwrap();
        assert!(ws.redo_any().is_err() && std::fs::read(&two).unwrap() == b"theirs");
        std::fs::remove_file(&two).unwrap();
        ws.redo_any().unwrap();
        assert!(two.is_file() && !one.exists() && ws.can_undo_any());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One of something that is no longer there never can be undone (or done again): that is said once, and the other steps go on.
    #[test]
    fn a_rename_of_what_is_gone_stops_nothing() {
        let dir = world("rename-gone");
        let [notes, first, one, two] = ["notes.dat", "first.dat", "one.dat", "two.dat"].map(|f| dir.join(f));
        std::fs::write(&one, b"mine").unwrap();
        let mut ws = Workspace::for_file(&one, "one");
        ws.rename_file(&notes, "first.dat").unwrap();
        ws.rename_file(&one, "two.dat").unwrap();
        std::fs::remove_file(&two).unwrap();
        assert!(ws.undo_any().is_err());
        ws.undo_any().unwrap();
        assert!(notes.is_file() && !ws.can_undo_any());
        // Done again from its own row, it is a step of the side panel's again, and not one that is still to be done again.
        ws.file_redo(&notes).unwrap();
        assert!(first.is_file() && ws.can_undo_any() && !ws.can_redo_any());
        ws.undo_any().unwrap();
        std::fs::remove_file(&notes).unwrap();
        assert!(ws.can_redo_any() && ws.redo_any().is_err() && !ws.can_redo_any());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is marked deleted is still that one when its folder has another name, or is somewhere else, by the time it is deleted.
    /// What came to its old place stays.
    #[test]
    fn a_deletion_goes_with_its_folder() {
        for cut in [false, true] {
            let dir = world(if cut { "gone-cut" } else { "gone-renamed" });
            let (old, other) = (dir.join("data"), dir.join("other"));
            let make = |what: &[u8]| {
                std::fs::create_dir_all(&old).unwrap();
                std::fs::write(old.join("map.dat"), what).unwrap();
            };
            make(b"mine");
            std::fs::create_dir_all(&other).unwrap();
            let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
            let file = |folder: &Path| DocSource::File(folder.join("map.dat"));
            ws.mark_deleted(file(&old));
            let now = if cut {
                ws.clip_files(&[old.clone()], true);
                ws.paste_file(&other).unwrap();
                other.join("data")
            } else {
                // (There and back, and there again.)
                ws.rename_file(&old, "new").unwrap();
                ws.undo_any().unwrap();
                ws.undo_any().unwrap();
                assert!(old.is_dir() && !ws.is_gone(&file(&old)) && ws.gone.is_empty());
                ws.redo_any().unwrap();
                ws.redo_any().unwrap();
                dir.join("new")
            };
            make(b"theirs");
            assert!(ws.is_gone(&file(&now)) && !ws.is_gone(&file(&old)));
            ws.save().unwrap();
            assert!(now.is_dir() && !now.join("map.dat").exists() && std::fs::read(old.join("map.dat")).unwrap() == b"theirs");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A folder that goes with the next save takes nothing more in. A rename in a folder that was moved is undone where it is now.
    #[test]
    fn what_is_pasted_is_not_lost() {
        let dir = world("pasted");
        let (data, other) = (dir.join("data"), dir.join("other"));
        for d in [&data, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(data.join("one.dat"), b"x").unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.rename_file(&data.join("one.dat"), "two.dat").unwrap();
        ws.clip_files(&[data.clone()], true);
        ws.paste_file(&other).unwrap();
        ws.undo_any().unwrap();
        assert!(other.join("data/one.dat").is_file());
        // (Cut together with a file in it, the folder goes as it is, and there and back.)
        for (from, to) in [(&other, &dir), (&dir, &other)] {
            ws.clip_files(&[from.join("data"), from.join("data/one.dat")], true);
            ws.paste_file(to).unwrap();
            assert!(to.join("data/one.dat").is_file() && !to.join("one.dat").exists() && !from.join("data").exists());
        }
        ws.mark_deleted(DocSource::File(other.clone()));
        ws.clip_files(&[dir.join("notes.dat")], false);
        assert!(ws.paste_file(&other).is_err() && ws.paste_file(&other.join("data")).is_err());
        ws.paste_file(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The tab of a file, or of a chunk in one, stays with it when it is renamed, and closes when it is deleted.
    #[test]
    fn a_tab_stays_with_its_file() {
        let dir = world("tab-follows");
        let region = dir.join("region/r.0.0.mca");
        let mut b = RegionBuilder::default();
        b.set(0, 0, Some(RawChunk::encode(&named("Level", 1), ChunkCompression::Zlib, 1).unwrap()));
        b.write_to(&region, mctk_anvil::RegionPos { x: 0, z: 0 }).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::File(dir.join("notes.dat"))).unwrap();
        ws.open_doc(DocSource::JavaChunk { region: region.clone(), x: 0, z: 0 }).unwrap();
        ws.rename_file(&dir.join("notes.dat"), "other.dat").unwrap();
        ws.rename_file(&region, "kept.mca").unwrap();
        let kept = dir.join("region/kept.mca");
        assert_eq!(ws.docs[0].title, "other.dat");
        (0..2).for_each(|i| ws.docs[i].tree.replace_tag(named("Level", 7).tag, false));
        ws.save().unwrap();
        let saved = Region::open(&kept).unwrap().read_chunk(0, 0).unwrap().unwrap();
        assert!(saved == named("Level", 7) && !region.exists() && !dir.join("notes.dat").exists());
        assert_eq!(nbt_view::load(&std::fs::read(dir.join("other.dat")).unwrap()).unwrap().1, named("Level", 7));
        ws.mark_deleted(DocSource::File(kept.clone()));
        ws.save().unwrap();
        assert!(!kept.exists() && ws.docs.len() == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A region file that is there but cannot be read ends the save. (It counted as missing, and a new one took its place, with no
    /// more than the changed chunks in it.) Of a damaged one a backup is kept.
    #[cfg(windows)]
    #[test]
    fn a_region_file_that_cannot_be_read_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = world("unreadable");
        let file = dir.join("region/r.0.0.mca");
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        let change = |ws: &Workspace, x: i32| {
            let mut layer = ws.map.edits.write().unwrap();
            layer.begin("changed");
            layer.set_java(("minecraft:overworld".into(), x, 0), crate::edit::layer::JavaChunk { root: Some(named("Level", x)), entities: None });
            layer.commit();
        };
        change(&ws, 0);
        ws.save().unwrap();
        change(&ws, 1);
        let there = std::fs::read(&file).unwrap();
        // (It may be written, but not read.)
        let held = std::fs::OpenOptions::new().read(true).share_mode(2 | 4).open(&file).unwrap();
        assert!(ws.region_at(&file).is_err() && ws.save().is_err() && ws.dirty());
        drop(held);
        assert!(std::fs::read(&file).unwrap() == there);
        ws.save().unwrap();
        assert_eq!(region_chunks(&file), [(0, 0), (1, 0)]);
        std::fs::write(&file, b"cut off").unwrap();
        change(&ws, 2);
        ws.save().unwrap();
        assert_eq!(region_chunks(&file), [(2, 0)]);
        assert!(std::fs::read_dir(dir.join("region")).unwrap().flatten().any(|e| std::fs::read(e.path()).unwrap() == b"cut off"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chunk whose entities cannot be read is shown without any, and leaves them alone when it is saved.
    #[cfg(windows)]
    #[test]
    fn entities_that_cannot_be_read_are_left_alone() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = world("entities-held");
        let (region, entities) = (dir.join("region/r.0.0.mca"), dir.join("entities/r.0.0.mca"));
        let chunk = |k: &str, t: Tag| NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("DataVersion".to_string(), Tag::Int(3465)), (k.to_string(), t)])) };
        let put = |file: &Path, root: &NamedTag| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut b = RegionBuilder::default();
            b.set(0, 0, Some(RawChunk::encode(root, ChunkCompression::Zlib, 1).unwrap()));
            b.write_to(file, mctk_anvil::RegionPos { x: 0, z: 0 }).unwrap();
        };
        put(&region, &chunk("Level", Tag::Int(1)));
        put(&entities, &chunk("Entities", Tag::List(List::from_tags(TagType::Int, vec![Tag::Int(5)]).unwrap())));
        let there = std::fs::read(&entities).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        let source = DocSource::JavaChunk { region: region.clone(), x: 0, z: 0 };
        let held = std::fs::OpenOptions::new().read(true).share_mode(2 | 4).open(&entities).unwrap();
        ws.open_doc(source.clone()).unwrap();
        drop(held);
        assert!(ws.docs[0].tree.root.tag.get("Entities").is_none());
        ws.docs[0].tree.replace_tag(chunk("Level", Tag::Int(2)).tag, false);
        ws.save().unwrap();
        assert!(std::fs::read(&entities).unwrap() == there);
        ws.close_doc(0);
        ws.open_doc(source).unwrap();
        assert!(ws.docs[0].tree.root.tag.get("Entities").is_some() && level(&ws, 0) == Some(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file of a chunk too big for its region (`c.x.z.mcc`) is backed up too when it changes, that of another one is not.
    #[test]
    fn a_big_chunks_file_is_backed_up() {
        let dir = world("mcc");
        let region = dir.join("region/r.0.0.mca");
        // (Numbers that do not get smaller by being packed.)
        let big = |mut n: u32| {
            let noise = (0..1_200_000).map(|_| (n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223), (n >> 24) as i8).1).collect();
            NamedTag { name: String::new(), tag: Tag::Compound(Compound::from([("noise".to_string(), Tag::ByteArray(noise))])) }
        };
        let mut b = RegionBuilder::default();
        for x in [3, 5] {
            b.set(x, 4, Some(RawChunk::encode(&big(x as u32), ChunkCompression::Zlib, 1).unwrap()));
        }
        b.write_to(&region, mctk_anvil::RegionPos { x: 0, z: 0 }).unwrap();
        let was = std::fs::read(dir.join("region/c.3.4.mcc")).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::JavaChunk { region: region.clone(), x: 3, z: 4 }).unwrap();
        ws.docs[0].tree.replace_tag(big(9).tag, false);
        ws.save().unwrap();
        let mut kept: Vec<PathBuf> = std::fs::read_dir(dir.join("region")).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("MCTBackup")).collect();
        kept.sort();
        assert!(kept.len() == 2 && kept[0].to_string_lossy().contains("c.3.4.mcc_") && std::fs::read(&kept[0]).unwrap() == was, "{kept:?}");
        assert!(Region::open(&region).unwrap().read_chunk(3, 4).unwrap().unwrap() == big(9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saved over what something else wrote: the tabs with no changes show what that wrote, so that the next change made in one of
    /// them does not bring the old back.
    #[test]
    fn a_save_shows_what_something_else_wrote() {
        let dir = world("read-again");
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        for f in ["level.dat", "notes.dat"] {
            ws.open_doc(DocSource::File(dir.join(f))).unwrap();
        }
        ws.docs[0].tree.mark_unsaved();
        std::fs::write(dir.join("notes.dat"), mctk_nbt::to_bytes(&named("Level", 5), Flavor::Java).unwrap()).unwrap();
        assert_eq!(ws.in_the_way(), Some(InTheWay::Newer));
        ws.save().unwrap();
        assert!(level(&ws, 1) == Some(5) && !ws.dirty() && ws.in_the_way().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saved over what the game wrote: in its database only what was changed here is as it is here. From then on that one counts, for
    /// the tabs and for the next save.
    #[test]
    fn a_database_something_else_wrote_is_read_again() {
        let dir = world("bedrock-newer");
        std::fs::remove_file(dir.join("notes.dat")).unwrap();
        std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
        let [host, guest, new] = [&b"~local_player"[..], b"player_1", b"player_2"].map(<[u8]>::to_vec);
        let put = |records: &[(&Vec<u8>, i32)]| {
            let _ = std::fs::remove_dir_all(dir.join("db"));
            let records = records.iter().map(|(k, v)| (k.to_vec(), mctk_nbt::to_bytes(&named("Level", *v), Flavor::Bedrock).unwrap())).collect();
            mctk_leveldb::write_db(dir.join("db"), &records, mctk_leveldb::WriteOptions::default()).unwrap();
        };
        let there = || {
            let db = mctk_leveldb::Db::open(dir.join("db")).unwrap().entries;
            [&host, &guest, &new].map(|k| db.get(k).and_then(|v| bedrock_nbt(v)).and_then(|t| t.tag.get("Level").and_then(Tag::as_i64)))
        };
        let change = |ws: &mut Workspace, n: i32| ws.docs[1].tree.replace_tag(named("Level", n).tag, false);
        put(&[(&host, 1), (&guest, 1)]);
        let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
        for source in [DocSource::File(dir.join("level.dat")), DocSource::BedrockKey(host.clone()), DocSource::BedrockKey(guest.clone())] {
            ws.open_doc(source).unwrap();
        }
        // (Another number of records each time, or the files could differ in their time only, and that by nothing.)
        put(&[(&host, 1), (&guest, 5), (&new, 5)]);
        assert_eq!(ws.in_the_way(), Some(InTheWay::Newer));
        change(&mut ws, 7);
        ws.save().unwrap();
        assert!(level(&ws, 2) == Some(5) && !ws.dirty() && ws.in_the_way().is_none());
        assert_eq!(there(), [Some(7), Some(5), Some(5)]);
        // Only that tab.
        put(&[(&host, 2), (&guest, 6), (&new, 6), (&b"player_3".to_vec(), 6)]);
        change(&mut ws, 8);
        ws.save_doc(1).unwrap();
        assert_eq!((there(), level(&ws, 2), ws.in_the_way()), ([Some(8), Some(6), Some(6)], Some(6), Some(InTheWay::Newer)));
        ws.save().unwrap();
        // Something else, and the tab after that.
        put(&[(&host, 3), (&guest, 9)]);
        ws.docs[0].tree.mark_unsaved();
        ws.save().unwrap();
        assert_eq!((there(), level(&ws, 1)), ([Some(3), Some(9), None], Some(3)));
        change(&mut ws, 4);
        ws.save().unwrap();
        assert_eq!(there(), [Some(4), Some(9), None]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Mobs changed here, and the world was played meanwhile: one went from chunk 0 to chunk 1, one the other way. After the save each
    /// is in one chunk.
    #[test]
    fn no_mob_is_lost_or_doubled_when_the_game_moved_it_meanwhile() {
        let digest = |x: i32| Key::ActorDigest { x, z: 0, dimension: mctk_bedrock::Dimension::Overworld }.encode();
        let actor = |n: i64| Key::Actor(n.to_le_bytes().to_vec()).encode();
        for by_tools in [false, true] {
            let dir = world(if by_tools { "bedrock-mobs-tools" } else { "bedrock-mobs-tab" });
            std::fs::remove_file(dir.join("notes.dat")).unwrap();
            std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
            // (`more` for another number of records each time.)
            let put = |chunks: [&[i64]; 2], more: bool| {
                let _ = std::fs::remove_dir_all(dir.join("db"));
                let mut records = std::collections::BTreeMap::new();
                for (x, mobs) in (0..).zip(chunks) {
                    records.insert(digest(x), mobs.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>());
                    for n in mobs {
                        let mob = Compound::from([("UniqueID".to_string(), Tag::Long(*n)), ("identifier".to_string(), Tag::String("minecraft:pig".into()))]);
                        records.insert(actor(*n), mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(mob) }, Flavor::Bedrock).unwrap());
                    }
                }
                if more {
                    records.insert(b"played".to_vec(), b"1".to_vec());
                }
                mctk_leveldb::write_db(dir.join("db"), &records, mctk_leveldb::WriteOptions::default()).unwrap();
            };
            put([&[1, 2], &[3]], false);
            let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
            if by_tools {
                let mut layer = ws.map.edits.write().unwrap();
                layer.begin("a pig more");
                layer.set_bedrock(("minecraft:overworld".into(), 0, 0), digest(0), Some([1i64, 2, 4].iter().flat_map(|n| n.to_le_bytes()).collect()));
                let pig = ws.bedrock.as_ref().unwrap().db.get(&actor(1)).unwrap().to_vec();
                layer.set_bedrock(("minecraft:overworld".into(), 0, 0), actor(4), Some(pig));
                layer.commit();
            } else {
                ws.open_doc(DocSource::BedrockChunk { dim: 0, x: 0, z: 0 }).unwrap();
                let mut root = ws.docs[0].tree.root.tag.clone();
                first_of(&mut root, "Entities").insert("CustomName".into(), Tag::String("Ham".into()));
                ws.docs[0].tree.replace_tag(root, false);
            }
            put([&[1, 3], &[2]], true);
            assert_eq!(ws.in_the_way(), Some(InTheWay::Newer));
            ws.save().unwrap();
            let db = mctk_leveldb::Db::open(dir.join("db")).unwrap().entries;
            let mut there: Vec<i64> = (0..2).flat_map(|x| db.get(&digest(x)).cloned().unwrap_or_default().chunks_exact(8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).collect::<Vec<_>>()).collect();
            there.sort();
            assert_eq!(there, if by_tools { vec![1, 2, 3, 4] } else { vec![1, 2, 3] }, "by the tools: {by_tools}");
            assert!(there.iter().all(|n| db.contains_key(&actor(*n))));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The first tag in a list at the top, to be changed.
    fn first_of<'a>(root: &'a mut Tag, list: &str) -> &'a mut Compound {
        let Some(Tag::List(l)) = root.as_compound_mut().and_then(|c| c.get_mut(list)) else { panic!("no {list}") };
        l.get_mut(0).and_then(Tag::as_compound_mut).unwrap()
    }

    /// Only a chest was changed in a chunk's tab, and the world was played meanwhile: the mobs and ticks that the game wrote stay, also
    /// when another tab was saved before, and when a save failed. The tab shows them then, and Undo does not bring the old ones back.
    #[test]
    fn a_chest_changed_in_a_tab_leaves_the_mobs_that_the_game_wrote_since() {
        let dir = world("bedrock-chest");
        std::fs::remove_file(dir.join("notes.dat")).unwrap();
        std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
        let over = mctk_bedrock::Dimension::Overworld;
        let digest = |x: i32| Key::ActorDigest { x, z: 0, dimension: over }.encode();
        let of_chunk = |tag| ChunkKey { x: 0, z: 0, dimension: over, tag, subchunk: None }.encode();
        let host = b"~local_player".to_vec();
        let written = |c: Compound| mctk_nbt::to_bytes(&NamedTag { name: String::new(), tag: Tag::Compound(c) }, Flavor::Bedrock).unwrap();
        let chest = |n: i32| written(Compound::from([("id".to_string(), Tag::String("Chest".into())), ("n".to_string(), Tag::Int(n))]));
        // (`played`: how often, for another number of records each time.)
        let put = |chunks: [&[i64]; 2], played: i32| {
            let _ = std::fs::remove_dir_all(dir.join("db"));
            let mut records = std::collections::BTreeMap::from([(host.clone(), written(Compound::from([("Level".to_string(), Tag::Int(played))]))), (of_chunk(ChunkTag::BlockEntity), chest(0))]);
            records.insert(of_chunk(ChunkTag::PendingTicks), written(Compound::from([("tick".to_string(), Tag::Int(played))])));
            for (x, mobs) in (0..).zip(chunks) {
                records.insert(digest(x), mobs.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>());
                for n in mobs {
                    records.insert(Key::Actor(n.to_le_bytes().to_vec()).encode(), written(Compound::from([("UniqueID".to_string(), Tag::Long(*n))])));
                }
            }
            (0..played).for_each(|n| drop(records.insert(format!("played{n}").into_bytes(), b"1".to_vec())));
            mctk_leveldb::write_db(dir.join("db"), &records, mctk_leveldb::WriteOptions::default()).unwrap();
        };
        // What is there: the mobs of the two chunks, the chest, the tick and the player.
        let there = || {
            let db = mctk_leveldb::Db::open(dir.join("db")).unwrap().entries;
            let number = |k: Vec<u8>, name: &str| db.get(&k).and_then(|v| bedrock_nbt(v)).and_then(|t| t.tag.get(name).and_then(Tag::as_i64));
            let mobs = [0, 1].map(|x| db.get(&digest(x)).unwrap().chunks_exact(8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).collect::<Vec<_>>());
            (mobs, number(of_chunk(ChunkTag::BlockEntity), "n"), number(of_chunk(ChunkTag::PendingTicks), "tick"), number(host.clone(), "Level"))
        };
        let change = |ws: &mut Workspace, n: i32| {
            let mut root = ws.docs[0].tree.root.tag.clone();
            first_of(&mut root, "BlockEntities").insert("n".into(), Tag::Int(n));
            ws.docs[0].tree.replace_tag(root, false);
        };
        put([&[1, 2], &[3]], 0);
        let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::BedrockChunk { dim: 0, x: 0, z: 0 }).unwrap();
        ws.open_doc(DocSource::BedrockKey(host.clone())).unwrap();
        change(&mut ws, 7);
        // The player's tab alone, with the chest still to be saved.
        put([&[1, 3], &[2]], 1);
        ws.docs[1].tree.replace_tag(named("Level", 50).tag, false);
        ws.save_doc(1).unwrap();
        assert_eq!(there(), ([vec![1, 3], vec![2]], Some(0), Some(1), Some(50)));
        // A save that fails, and one that does not.
        put([&[3], &[2, 1]], 2);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(dir.join("db/CURRENT")).unwrap();
            assert!(ws.save().is_err() && ws.docs[0].tree.dirty);
        }
        ws.save().unwrap();
        assert_eq!(there(), ([vec![3], vec![2, 1]], Some(7), Some(2), Some(2)));
        assert!(!ws.dirty() && ws.in_the_way().is_none());
        let shown: Vec<_> = ws.docs[0].tree.root.tag.get("Entities").and_then(Tag::as_list).unwrap().iter().filter_map(|e| e.get("UniqueID").and_then(Tag::as_i64)).collect();
        assert_eq!((shown, ws.docs[0].tree.can_undo()), (vec![3], false));
        // From there on as ever.
        change(&mut ws, 8);
        ws.save().unwrap();
        assert_eq!(there(), ([vec![3], vec![2, 1]], Some(8), Some(2), Some(2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saved over what something else wrote, but that failed: it is asked about again the next time. (Also of a world whose folder is
    /// called like a backup.)
    #[test]
    fn a_failed_save_leaves_what_something_else_wrote_unknown() {
        let dir = world("again_MCTBackup_1");
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::File(dir.join("level.dat"))).unwrap();
        ws.docs[0].tree.mark_unsaved();
        std::fs::write(dir.join("notes.dat"), b"the game's").unwrap();
        let locked = |on: bool| {
            let mut p = std::fs::metadata(dir.join("level.dat")).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(dir.join("level.dat"), p).unwrap();
        };
        locked(true);
        assert!(ws.save().is_err() && ws.in_the_way() == Some(InTheWay::Newer));
        locked(false);
        ws.save().unwrap();
        assert!(!ws.dirty() && ws.in_the_way().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A saved world has the logo as its picture. The one it had is kept beside it, once.
    #[test]
    fn the_picture_a_world_had_is_kept() {
        let kept = |dir: &Path| {
            let files = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path());
            files.filter(|p| p.to_string_lossy().contains("_MCTBackup") && std::fs::read(p).unwrap().ends_with(b"theirs")).count()
        };
        let dir = world("picture");
        std::fs::write(dir.join("icon.png"), b"theirs").unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::File(dir.join("level.dat"))).unwrap();
        for _ in 0..2 {
            ws.docs[0].tree.mark_unsaved();
            ws.save().unwrap();
            assert!(kept(&dir) == 1 && std::fs::read(dir.join("icon.png")).unwrap() == mctk_convert::route::default_png(64, 64));
        }
        let _ = std::fs::remove_dir_all(&dir);

        let dir = world("picture-wiiu");
        let file = dir.join("save.wii");
        std::fs::write(&file, console(mctk_console::Platform::WiiU, &["level.dat", "notes.dat"], &file).encode().unwrap()).unwrap();
        mctk_console::write_wiiu_ext(&file, "Its Name", b"theirs").unwrap();
        let mut ws = Workspace::open(&file, UiEdition::WiiU, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::ConsoleEntry("notes.dat".into())).unwrap();
        for _ in 0..2 {
            ws.docs[0].tree.mark_unsaved();
            ws.save().unwrap();
            let ext = mctk_console::read_wiiu_ext(&file).unwrap();
            assert!(kept(&dir) == 1 && ext.name == "Its Name" && ext.thumbnail == mctk_convert::route::default_png(64, 64));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chunk is shown with its entities, which are in a folder beside its own. There they are saved too when its own is called
    /// something else by then.
    #[test]
    fn a_chunks_entities_stay_where_they_are() {
        let dir = world("entities-stay");
        let (region, entities) = (dir.join("region/r.0.0.mca"), dir.join("entities/r.0.0.mca"));
        let compound = |tags: Vec<(&str, Tag)>| NamedTag { name: String::new(), tag: Tag::Compound(tags.into_iter().map(|(k, t)| (k.to_string(), t)).collect()) };
        let list = |n: i32| Tag::List(List::from_tags(TagType::Int, vec![Tag::Int(n)]).unwrap());
        let put = |file: &Path, root: &NamedTag| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut b = RegionBuilder::default();
            b.set(0, 0, Some(RawChunk::encode(root, ChunkCompression::Zlib, 1).unwrap()));
            b.write_to(file, mctk_anvil::RegionPos { x: 0, z: 0 }).unwrap();
        };
        let blocks = || ("sections", Tag::List(List::new(TagType::Compound)));
        put(&region, &compound(vec![("DataVersion", Tag::Int(3465)), blocks()]));
        put(&entities, &compound(vec![("DataVersion", Tag::Int(3465)), ("Entities", list(5))]));
        let mut ws = Workspace::open(&dir, UiEdition::Java, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::JavaChunk { region: region.clone(), x: 0, z: 0 }).unwrap();
        assert!(ws.docs[0].tree.root.tag.get("Entities") == Some(&list(5)));
        ws.rename_file(&dir.join("region"), "old").unwrap();
        ws.docs[0].tree.replace_tag(compound(vec![("DataVersion", Tag::Int(3465)), blocks(), ("Entities", list(7))]).tag, false);
        ws.save().unwrap();
        let of = |file: &Path| Region::open(file).unwrap().read_chunk(0, 0).unwrap().unwrap().tag.get("Entities").cloned();
        assert_eq!((of(&dir.join("old/r.0.0.mca")), of(&entities)), (None, Some(list(7))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One tab saved says so of one file, however many are marked deleted (those go with the whole world). A file on its own gets
    /// no picture beside it, and a folder a save is copied into keeps the one it has.
    #[test]
    fn a_save_writes_no_more_than_it_says() {
        let dir = world("just-that");
        let mut ws = Workspace::for_file(&dir.join("level.dat"), "level.dat");
        ws.open_doc(DocSource::File(dir.join("level.dat"))).unwrap();
        ws.docs[0].tree.mark_unsaved();
        let said = ws.save_doc(0).unwrap();
        ws.gone.push(DocSource::File(dir.join("notes.dat")));
        ws.docs[0].tree.mark_unsaved();
        assert_eq!(ws.save_doc(0).unwrap(), said);
        assert!(dir.join("notes.dat").is_file() && !dir.join("icon.png").exists());

        let file = dir.join("savegame.dat");
        ws.console = Some(console(mctk_console::Platform::Xbox360, &["level.dat"], &file));
        std::fs::write(&file, b"saved").unwrap();
        for picture in [None, Some(b"theirs")] {
            let to = dir.join(if picture.is_some() { "with" } else { "without" });
            std::fs::create_dir_all(&to).unwrap();
            picture.inspect(|p| std::fs::write(to.join("icon.png"), p).unwrap());
            ws.copy_save_to(&to.join("savegame.dat")).unwrap();
            let there = std::fs::read(to.join("icon.png")).unwrap();
            assert!(std::fs::read(to.join("savegame.dat")).unwrap() == b"saved" && picture.is_none_or(|p| there == p));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Bedrock save that fails (the game has the database open, say) leaves nothing: no new one beside it, and no backup of what
    /// did not change. The world itself is known to be open by its lock.
    #[cfg(windows)]
    #[test]
    fn a_failed_bedrock_save_leaves_nothing_behind() {
        use std::os::windows::fs::OpenOptionsExt;
        let out = world("bedrock-held");
        let dir = out.join("World");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("level.dat"), mctk_bedrock::LevelDat { storage_version: 10, root: named("Level", 0) }.encode().unwrap()).unwrap();
        let host = b"~local_player".to_vec();
        mctk_leveldb::write_db(dir.join("db"), &[(host.clone(), mctk_nbt::to_bytes(&named("Level", 1), Flavor::Bedrock).unwrap())].into(), mctk_leveldb::WriteOptions::default()).unwrap();
        let mut ws = Workspace::open(&dir, UiEdition::Bedrock, &Settings::default(), false, false).unwrap();
        ws.open_doc(DocSource::BedrockKey(host)).unwrap();
        ws.docs[0].tree.replace_tag(named("Level", 7).tag, false);
        let names = |of: &Path| {
            let mut all: Vec<String> = std::fs::read_dir(of).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            all.sort();
            all
        };
        let was = (names(&out), names(&dir));
        let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(dir.join("db/CURRENT")).unwrap();
        assert!(ws.save().is_err() && ws.dirty());
        assert_eq!((names(&out), names(&dir)), was);
        drop(held);
        assert_eq!(ws.in_the_way(), None);
        std::fs::write(dir.join("db/LOCK"), b"").unwrap();
        let game = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(dir.join("db/LOCK")).unwrap();
        assert_eq!(ws.in_the_way(), Some(InTheWay::InGame));
        drop(game);
        ws.save().unwrap();
        assert!(!ws.dirty() && names(&out).len() == was.0.len() + 1);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// A working copy goes back to where the world came from, a folder or a package, and leaves nothing but the backup beside it.
    #[test]
    fn a_working_copy_goes_back_whole() {
        let dir = world("goes-back");
        let (copy, folder, package) = (dir.join("copy"), dir.join("World"), dir.join("World.mcworld"));
        std::fs::create_dir_all(copy.join("db")).unwrap();
        std::fs::write(copy.join("db/CURRENT"), b"new").unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("old.txt"), b"old").unwrap();
        std::fs::write(&package, b"old").unwrap();
        let mut ws = Workspace::for_file(&copy, "World");
        (ws.path, ws.edition) = (copy.clone(), UiEdition::Bedrock);
        for original in [&folder, &package] {
            ws.original = original.clone();
            ws.sync_back().unwrap();
        }
        assert!(std::fs::read(folder.join("db/CURRENT")).unwrap() == b"new" && !folder.join("old.txt").exists());
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&package).unwrap()).unwrap();
        assert!(zip.by_name("db/CURRENT").is_ok());
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().filter(|n| n.contains("MCTBackup")).count() == 2 && !names.iter().any(|n| n.contains("_mctk_")), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A world out of an Xbox 360 `.bin` is saved once it is in the package again: a tab saved on its own only gets as far as the
    /// file unpacked from it. That one may be gone by then. What something else puts into the package is noticed.
    #[test]
    fn a_world_out_of_a_package_is_saved_when_that_is() {
        use mctk_console::Platform::Xbox360;
        let (dir, settings) = (world("package"), Settings::default());
        let package = dir.join("A World.bin");
        let details = mctk_console::PackageDetails { name: None, profile: None, device: None, console: None };
        let put = |files: &[&str]| mctk_console::write_package(&package, &console(Xbox360, files, &package).encode().unwrap(), &details, None, None).unwrap();
        put(&["level.dat", "notes.dat"]);
        let open = || {
            let mut ws = Workspace::open(&package, UiEdition::Xbox360, &settings, false, false).unwrap();
            ws.open_doc(DocSource::ConsoleEntry("notes.dat".into())).unwrap();
            ws
        };
        let mut ws = open();
        let unpacked = ws.console_file().unwrap();
        assert!(ws.is_xbox360() && ws.package() == Some(package.clone()) && ws.path == unpacked && unpacked != package);
        ws.docs[0].tree.replace_tag(named("Level", 7).tag, false);
        ws.save_doc(0).unwrap();
        assert!(!ws.docs[0].tree.dirty && ws.dirty(), "not in the package yet");
        assert_eq!(level(&open(), 0), Some(1));
        std::fs::remove_dir_all(unpacked.parent().unwrap()).unwrap();
        assert!(!ws.changed_on_disk());
        ws.save().unwrap();
        ws.pack_into(&package, &details, None).unwrap();
        ws.note_on_disk();
        assert!(!ws.dirty() && !ws.changed_on_disk());
        assert_eq!(level(&open(), 0), Some(7));
        put(&["level.dat", "notes.dat", "more.dat"]);
        // (It is as long as the one before, and may be written in the same moment.)
        std::fs::File::options().write(true).open(&package).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        assert!(ws.changed_on_disk());
        // On a drive that is not there during a save: what comes back with it is noticed too.
        ws.note_on_disk();
        std::fs::remove_file(&package).unwrap();
        ws.note_on_disk();
        assert!(!ws.changed_on_disk());
        put(&["level.dat", "notes.dat"]);
        assert!(ws.changed_on_disk());
        let _ = std::fs::remove_dir_all(unpacked.parent().unwrap().parent().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Of a file opened on its own only that file counts, not the folder it is in; and each is known from when it was read.
    #[test]
    fn a_file_on_its_own_is_only_that_file() {
        let dir = world("file");
        let (level, notes) = (dir.join("level.dat"), dir.join("notes.dat"));
        let theirs = std::fs::read(&level).unwrap();
        let change = |file: &Path| std::fs::write(file, [theirs.as_slice(), &[0; 3]].concat()).unwrap();
        let mut ws = Workspace::for_file(&level, "level.dat");
        ws.open_doc(DocSource::File(level.clone())).unwrap();
        change(&notes);
        assert!(!ws.changed_on_disk());
        // (Another tab in the same window, as the picture of a map.)
        ws.open_doc(DocSource::File(notes.clone())).unwrap();
        assert!(!ws.changed_on_disk());
        change(&level);
        assert!(ws.changed_on_disk());
        // Closed it does not count any more, and opened again it is what it is now.
        ws.close_doc(0);
        assert!(!ws.changed_on_disk());
        std::fs::write(&level, &theirs).unwrap();
        ws.open_doc(DocSource::File(level)).unwrap();
        assert!(!ws.changed_on_disk());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod chunk_tab_tests {
    use super::*;

    /// The dimension a chunk's tab is of, from where its region file is.
    #[test]
    fn a_region_file_tells_its_dimension() {
        let world = Path::new("saves").join("My DIM1 world");
        let of = |folder: &str| region_dimension(&world.join(folder).join("region").join("r.0.0.mca"));
        assert_eq!(region_dimension(&world.join("region").join("r.0.0.mca")), "minecraft:overworld");
        assert_eq!(of("DIM-1"), "minecraft:the_nether");
        assert_eq!(of("DIM1"), "minecraft:the_end");
        assert_eq!(of("dimensions/minecraft/overworld"), "minecraft:overworld");
        assert_eq!(of("dimensions/minecraft/the_nether"), "minecraft:the_nether");
        assert_eq!(of("dimensions/other/moon"), "other:moon");
    }

    /// The tab of a chunk's own entities file holds those (as the World Explorer changed them), not the chunk's blocks, which
    /// saving it would put in their place. One of its points of interest has nothing of the explorer's.
    #[test]
    fn a_tab_of_the_entities_file_holds_the_entities() {
        let named = |k: &str| {
            let mut c = Compound::new();
            c.insert(k.into(), Tag::Int(1));
            NamedTag { name: String::new(), tag: Tag::Compound(c) }
        };
        let world = Path::new("saves").join("a world");
        let ws = Workspace::for_file(&world.join("level.dat"), "a world");
        let id = ("minecraft:overworld".to_string(), 0, 0);
        ws.map.edits.write().unwrap().java.insert(id, crate::edit::layer::JavaChunk { root: Some(named("sections")), entities: Some(Some(named("Entities"))) });
        let of = |folder: &str| ws.layered_root(&DocSource::JavaChunk { region: world.join(folder).join("r.0.0.mca"), x: 0, z: 0 });
        assert_eq!(of("entities"), Some(named("Entities")));
        assert_eq!(of("poi"), None);
        let whole = of("region").expect("the chunk");
        assert!(whole.tag.get("sections").is_some() && whole.tag.get("Entities").is_some(), "the chunk's own tab has both");
    }

    /// A Version 12 console chunk saved from its tab keeps what its tags cannot say (blocks numbered above 255, water in
    /// a block) and the change made to them.
    #[test]
    fn a_console_chunk_saved_from_its_tab_keeps_its_blocks() {
        use mctk_console::{ChunkCodec, ChunkV12};
        let mut level = Compound::new();
        for k in ["xPos", "zPos"] {
            level.insert(k.into(), Tag::Int(0));
        }
        level.insert("Blocks".into(), Tag::ByteArray(vec![0; 65536]));
        for k in ["Data", "SkyLight", "BlockLight"] {
            level.insert(k.into(), Tag::ByteArray(vec![0; 32768]));
        }
        level.insert("HeightMap".into(), Tag::ByteArray(vec![0; 256]));
        level.insert("Biomes".into(), Tag::ByteArray(vec![1; 256]));
        let mut root = Compound::new();
        root.insert("Level".into(), Tag::Compound(level));
        let mut saved = ChunkV12::from_level_tree(&NamedTag { name: String::new(), tag: Tag::Compound(root) }).expect("a chunk");
        saved.blocks[5] = (300 << 4) | 2;
        saved.liquid[7] = 9 << 4;
        let mut b = ConsoleRegionBuilder::default();
        b.set(0, 0, Some(RawConsoleChunk::from_v12(&saved, ChunkCodec::Deflate, 1).expect("packed")));
        let region = ConsoleRegion::parse(b.build().unwrap()).unwrap();
        let mut tree = region.raw_chunk(0, 0).unwrap().unwrap().nbt().unwrap();
        let level = tree.tag.as_compound_mut().and_then(|c| c.get_mut("Level")).and_then(Tag::as_compound_mut).unwrap();
        let mut pig = Compound::new();
        pig.insert("id".into(), Tag::String("Pig".into()));
        level.insert("Entities".into(), Tag::List(List::from_tags(TagType::Compound, vec![Tag::Compound(pig)]).unwrap()));
        let again = console_chunk_over(&tree, &region, 0, 0, ChunkCodec::Deflate, 2).expect("packed again");
        let read = again.v12().unwrap().expect("still a Version 12 chunk");
        assert_eq!((read.blocks[5], read.liquid[7]), (saved.blocks[5], saved.liquid[7]), "its own blocks and water");
        let mobs = again.nbt().unwrap().tag.get("Level").and_then(|l| l.get("Entities")).and_then(Tag::as_list).map(List::len);
        assert_eq!(mobs, Some(1), "and the mob added");
    }
}
