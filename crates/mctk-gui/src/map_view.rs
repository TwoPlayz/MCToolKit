//! The world map used by the World Explorer and the Pruner: rulers, pan and zoom, a
//! chunk/block tooltip, the Locate bar, dimension buttons and the Slicer.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2, pos2, vec2,
};

use crate::atlas;
use crate::icons::{self, Icon};
use crate::jobs::Job;
use crate::keys::Cmd;
use crate::street_view::{Camera, FOV_Y, Hit, Street};
use crate::theme;
use crate::widgets;
use crate::world::{self, Edition, MapImage, MapProgress};

const RULER: f32 = 20.0;
/// The closest the top-down map goes (pixels a block); zooming in further tilts into the
/// street view.
const TOP_MAX: f32 = 16.0;
/// Zoomed out past this (pixels a block) the map is all Biome Atlas; in from `ATLAS_END` it is
/// all terrain, and in between the one fades into the other.
const ATLAS_FULL: f32 = 0.2;
const ATLAS_END: f32 = 0.45;
/// How much the street view tilts for each unit of scroll (in the map's zoom steps): about
/// eight notches of a mouse wheel from top-down to fully tilted.
const TILT_RATE: f32 = 1.2;
/// How much faster the wheel zooms the flat map and Top-down than it moves through 3D.
const FLAT_ZOOM: f32 = 2.5;
/// From this zoom in the Prune tab reads the blocks, so they are there by the time they show.
const PRELOAD_FROM: f32 = 0.5;
/// How much scroll (in the map's zoom steps, about five notches of a mouse wheel) is taken up
/// at the Top-down view before going on: into 3D, or back out of it, is never by accident.
const TOP_DETENT: f32 = 0.2 * FLAT_ZOOM;
/// The Prune tab's close view has a lens this narrow, from far off: all but orthographic, so
/// every block stands where the flat map has its column, and the shapes drawn over it line up.
const ORTHO_FOV: f32 = 0.5 * std::f32::consts::PI / 180.0;
/// How much of the tilt (0 to 1) it takes the lens to widen from orthographic to perspective.
const TILT_LENS: f32 = 0.3;
/// The nearest (in blocks) the usual 3D camera comes to what it looks at.
const USUAL_NEAREST: f32 = 8.0;
/// From this zoom in (pixels a block), where the flat map would stop showing the lie of the land,
/// the map is drawn in 3D looking straight down (the "above view"), with cliffs and trees standing.
/// The furthest the map zooms out (a world of any size fits: its overview is one pixel a few chunks).
const MIN_ZOOM: f32 = 0.004;
const ABOVE_FROM: f32 = 4.0;
/// From this zoom in (looking down) the block under the pointer is outlined; further out the
/// blocks are too small to be seen as blocks and only the chunk is.
const OUTLINE_FROM: f32 = 8.0;
/// The most chunks Open Chunks opens for a box selected, a tab each: a bigger box opens none.
const OPEN_MOST: i64 = 20_000;

/// The time of day the 3D view is lit for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeOfDay {
    World,
    /// The sun low in the west (11,500), still daylight: to see the sun.
    Day,
    Night,
}

const DIMS: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];

/// What a right-click in the blocks' views was on: an entity (its saved data and where it
/// stands), or a block (where, its Java name and properties).
#[derive(Clone)]
pub enum MenuTarget {
    Entity(Arc<mctk_nbt::Tag>, [f64; 3]),
    Block([i32; 3], String, String),
}

/// Search's Find: what is looked for (0 blocks and mobs, 1 blocks, 2 mobs), how far from the
/// camera, the search running (chunks done of all, and the way to stop it) and what it found.
struct Find {
    /// The item picked to find (a block's id, or a spawn egg's for its mob).
    query: String,
    radius: f32,
    job: Option<Job<Vec<crate::gpu_world::Found>>>,
    done: Arc<std::sync::atomic::AtomicUsize>,
    total: Arc<std::sync::atomic::AtomicUsize>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    results: Vec<crate::gpu_world::Found>,
    note: Option<String>,
    /// Its text box has the keyboard (the panel stays open).
    typing: bool,
    /// For development: search as soon as the panel is drawn.
    start_soon: bool,
}

impl Default for Find {
    fn default() -> Self {
        Find {
            query: String::new(),
            radius: 128.0,
            job: None,
            done: Default::default(),
            total: Default::default(),
            stop: Default::default(),
            results: Vec::new(),
            note: None,
            typing: false,
            start_soon: false,
        }
    }
}

/// What the World Explorer is being used for: its tabs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    /// Looking around, searching, and changing what is there.
    #[default]
    Edit,
    /// The same in 3D with the free camera.
    FreeCam,
    /// Deleting chunks by shapes drawn on the flat map.
    Prune,
}
/// The view's options that are kept for the next time: each as a number under its name.
pub type ViewOptions = Vec<(String, i64)>;

impl MapView {
    pub fn view_options(&self) -> ViewOptions {
        let time = match self.time_of_day {
            TimeOfDay::World => 0,
            TimeOfDay::Day => 1,
            TimeOfDay::Night => 2,
        };
        [
            ("chunk_grid", self.chunk_grid as i64),
            ("land_outline", self.land_outline as i64),
            ("chunk_highlight", self.chunk_highlight as i64),
            ("overview", self.overview as i64),
            ("show_details", self.show_details as i64),
            ("pick_liquids", self.pick_liquids as i64),
            ("show_barriers", self.show_barriers as i64),
            ("full_bright", self.full_bright as i64),
            ("time_of_day", time),
            ("render_distance", self.render_distance as i64),
        ]
        .map(|(name, v)| (name.to_string(), v))
        .to_vec()
    }

    /// Takes the options saved; any not among them stays as it is.
    pub fn set_view_options(&mut self, saved: &ViewOptions) {
        for (name, v) in saved {
            let on = *v != 0;
            match name.as_str() {
                "chunk_grid" => self.chunk_grid = on,
                "land_outline" => self.land_outline = on,
                "chunk_highlight" => self.chunk_highlight = on,
                "overview" => self.overview = on,
                "show_details" => self.show_details = on,
                "pick_liquids" => self.pick_liquids = on,
                "show_barriers" => self.show_barriers = on,
                "full_bright" => self.full_bright = on,
                "time_of_day" => {
                    self.time_of_day = match v {
                        1 => TimeOfDay::Day,
                        2 => TimeOfDay::Night,
                        _ => TimeOfDay::World,
                    }
                }
                "render_distance" => self.render_distance = (*v).clamp(8, 64) as i32,
                _ => {}
            }
        }
    }
}

/// Where the fixed camera was when the Free Cam tab was chosen, to come back to.
#[derive(Clone)]
struct FixedView {
    dimension: String,
    center: Vec2,
    zoom: f32,
    tilt: f32,
    dolly: f32,
    lens: f32,
    yaw: f32,
    pitch_hand: Option<f32>,
    look_y: Option<f32>,
    lift: f32,
}

mod handles;
mod land;
mod rule_boxes;
mod sheets;
pub(crate) mod shrunk;
mod whole;
pub use handles::Corners;
pub use rule_boxes::{Push, RuleBox, RuleView};
use land::High;
use sheets::{Pixels, Sheets};
use shrunk::{Show, Shrunk};
use whole::Whole;

pub struct MapView {
    pub task: Task,
    /// The saved options this map last took or gave.
    pub options_seen: Option<ViewOptions>,
    /// Where the view's buttons go instead of over the map (the World Explorer's right panel).
    pub dock: Option<Rect>,
    /// How tall the docked icon's panel was last drawn (it folds out upward).
    pop_h: f32,
    /// What is under the pointer (chunk, position, biome, block), for the status bar.
    pub info: Option<String>,
    /// How wide the coordinate rulers are: nothing in 3D, where they cannot follow the camera.
    ruler: f32,
    fixed_view: Option<FixedView>,
    /// The Free Cam tab was chosen: the camera starts on the next frame it can.
    start_free: bool,
    /// "Locate in Explorer": how far from the place the free camera is to be put, once it starts.
    locating: Option<f32>,
    pub path: PathBuf,
    pub edition: Edition,
    pub dimension: String,
    /// The picture of the world, a pixel a block, and as the graphics card has it. (Shared only while the next one is made
    /// from it: the picture of a world too large for one moves on with the view.)
    image: Option<(Arc<MapImage>, Sheets)>,
    /// The picture zoomed out (see `shrunk`): shaded for the lie of the land, and in the flat colors of the Biome Atlas.
    terrain: Shrunk,
    biomes: Shrunk,
    /// All of a world too large for one picture, coarsely (see `whole`).
    whole: Option<Whole>,
    /// The biomes painted in each chunk since the map was first drawn (0 for a column left as it was): a picture is drawn
    /// from the save, which does not have them yet.
    painted: std::collections::HashMap<(i32, i32), Vec<u16>>,
    /// Chunks whose biomes changed (in another way, with an undo) while the picture did not have them: theirs are still to
    /// be read.
    unread: std::collections::HashSet<(i32, i32)>,
    /// How much smaller the locate bar, dimension buttons and slicer are drawn (narrow window).
    ui_k: f32,
    job: Option<Job<()>>,
    progress: Option<world::Wanted>,
    /// From the start of a render until the last of its chunks is in the picture, and on the graphics card where the map is
    /// seen. (What came while it was not is sent once it is, see `show_map`.)
    drawing: bool,
    /// The picture that render puts its chunks in is still to come.
    awaited: bool,
    /// The chunks a render has done that are not in the picture yet (see `stream`).
    arriving: std::collections::VecDeque<world::Tile>,
    /// Since when the view has been near a side of the picture that the world goes on beyond (see `moves_on`).
    near_side: Option<Instant>,
    started: Option<Instant>,
    error: Option<String>,
    /// Camera center in block coordinates and scale in pixels per block.
    pub center: Vec2,
    pub zoom: f32,
    fitted: bool,
    chunk_mode: bool,
    locate: (f64, f64),
    slicer_open: bool,
    /// The Slicer's upper and lower limits; `applied_slicer` is what the map was last drawn with.
    slicer: i32,
    slicer_min: i32,
    /// The handle being dragged: `true` for the upper one.
    slicer_grab: Option<bool>,
    /// The pointer was over the Locate bar, dimension buttons or Slicer last frame, so the map
    /// under them shows no hovered chunk.
    over_controls: bool,
    applied_slicer: Option<(i32, i32)>,
    /// The chunks picked on the flat map or in Top-down, for Open Chunks: a click picks one, Shift+click
    /// adds or takes one away. A block, box or mob selected in 3D lets them go (see `chunks_to_open`).
    pub selected: Vec<(i32, i32)>,
    /// Whether a click picks a chunk: the World Explorer does, the Pruner does not.
    pub selectable: bool,
    /// Whether the flat map and Top-down may be turned (right-drag); the World Explorer's and the
    /// Pruner's stay north-up (only 3D turns).
    pub can_rotate: bool,
    /// Box Select: clicks in 3D make a box of blocks (its lowest and highest corner blocks, inclusive).
    /// It marks no chunks; Open Chunks opens the ones it covers. `box_anchor` is the first corner
    /// while the second is being chosen.
    /// (Every tool is for 3D. On the flat map and in Top-down one in hand waits: hidden, and clicks
    /// pick chunks.)
    pub box_mode: bool,
    /// What the box is for: Fill, Replace and Biome draw theirs as Box Select does.
    pub box_tool: BoxTool,
    pub sel_box: Option<([i32; 3], [i32; 3])>,
    /// The box there was before the one being made: Esc brings it back.
    box_before: Option<([i32; 3], [i32; 3])>,
    /// The box selected as it was before the Biome tool grew it to the game's whole cells, and what it became.
    box_grown: Option<(([i32; 3], [i32; 3]), ([i32; 3], [i32; 3]))>,
    /// The lowest and highest block of this world's dimension (the explorer keeps it up to date).
    pub heights: (i32, i32),
    /// What the Biome tool sets.
    pub biome: BiomeChoice,
    /// The blocks Replace takes out (their ids).
    pub replace_from: Vec<String>,
    /// The block last under the pointer (kept when the pointer goes to the panel).
    pub pointed_at: Option<[i32; 3]>,
    /// Set by a middle click: the tool in hand takes up the block (or biome) under the pointer.
    pub pick_request: bool,
    /// Esc went to a text field or a menu this frame: the tool in hand does not see it.
    pub esc_taken: bool,
    /// The press under way (or let go of this frame) was one that closed a menu: the click it ends in is not for the tool.
    pub click_taken: bool,
    /// The dimension shown, while a tool is at work in another for a moment (see `Workspace::in_dimension`).
    pub shown: Option<String>,
    /// The brush, the thing placed and the cloud as they were when last put down, for next time.
    pub last_brush: BrushMode,
    pub last_place: PlaceMode,
    pub last_cloud: crate::cloud::Cloud,
    /// A tool for the game rules' boxes is in hand: clicks and drags are theirs, and the block and
    /// chunk selection is out of the way.
    pub rules_on: bool,
    /// Those boxes, the picked one, and what the pointer did to them.
    pub rules: RuleView,
    box_anchor: Option<[i32; 3]>,
    /// The chunk borders drawn over the map (the game's F3+G).
    pub chunk_grid: bool,
    /// In 3D: cards of what mobs and containers hold by the pointer, and mobs' name tags.
    pub show_details: bool,
    /// The editing tools' unsaved changes (the 3D view reads through them).
    pub edits: std::sync::Arc<std::sync::RwLock<crate::edit::EditLayer>>,
    /// What Copy or Cut took, for Paste.
    pub clipboard: Option<crate::edit::tools::Clipboard>,
    /// The blocks Fill, Replace and the brush put in, mixed evenly (one is a single block; never empty).
    pub block_palette: Vec<mctk_java::BlockState>,
    /// The blocks chosen lately (their ids, the last one first).
    pub recent_blocks: Vec<String>,

    /// Placing the clipboard: how it is turned and mirrored, where it would go (its lowest
    /// north-west corner, under the pointer), and how far it was nudged from there.
    pub paste: Option<PasteMode>,
    /// Set when the user placed the clipboard: where, and how; the page runs the paste.
    pub paste_request: Option<([i32; 3], crate::edit::transform::Placement)>,
    /// Painting with the brush: its size and shape, and whether it erases.
    pub brush: Option<BrushMode>,
    /// Set when the user clicked with the brush: the block painted around; the page paints.
    pub brush_request: Option<([i32; 3], bool)>,
    /// Painting by Alt+drag: the last block painted around (one step to undo for the stroke).
    brush_last: Option<[i32; 3]>,
    /// Where the brush would paint (the block under the pointer).
    pub brush_at: Option<[i32; 3]>,
    /// The biome the camera is in (it decides the sky), kept up to date by the explorer.
    pub sky_biome: Option<String>,
    /// The handle of the selection box being dragged.
    box_drag: Option<handles::Drag>,
    /// The selection box's handles as last drawn.
    handles: Vec<handles::Handle>,
    /// The pointer stops at water and lava too (to select them), not only what is in them.
    pub pick_liquids: bool,
    /// Barrier blocks shown by their icon (and selectable), as the game shows them.
    pub show_barriers: bool,
    /// A mob (or item, minecart...) clicked on in 3D: selected instead of blocks.
    pub sel_entity: Option<std::sync::Arc<mctk_nbt::Tag>>,
    /// Box Select's third step: the box's floor is set, its height follows the pointer.
    box_floor: Option<([i32; 3], [i32; 3])>,
    /// Set by the selected entity's Delete: where it stands; the page removes it.
    pub entity_delete_request: Option<[f64; 3]>,
    /// Set by the Edit button of the mob or player selected: which one; the page opens it in the NBT editor.
    pub edit_request: Option<std::sync::Arc<mctk_nbt::Tag>>,
    /// The control folded out (0 search, 1 view options, 2 dimension), and whether a click
    /// pinned it open (else it folds back when the pointer leaves it).
    fold: Option<(u8, bool)>,
    /// Where the folded-out panel was last drawn (the pointer keeps it open while over it).
    fold_panel: Option<Rect>,
    /// Search's Find: blocks and mobs near the camera.
    find: Find,
    /// What the right-click menu is about (set when it opens).
    pub menu_target: Option<MenuTarget>,
    /// Placing a single block, mob or item: a click puts it on the block under the pointer.
    pub place: Option<PlaceMode>,
    /// Set when the user clicked with the Place tool: what kind, and the block it stands in; the
    /// page places it.
    pub place_request: Option<(PlaceKind, [i32; 3])>,
    /// The settings of the lingering cloud selected, being changed in the toolbar: where it is
    /// (as a key), the cloud as the user has set it, and whether it was changed before (so the
    /// changes are one step to undo).
    pub cloud_edit: Option<([i64; 3], crate::cloud::Cloud, bool)>,
    /// Picking the mob that rides this one (the mount, as selected): a click on a mob puts it on.
    pub pick_rider: Option<Arc<mctk_nbt::Tag>>,
    /// What the last look under the pointer was for (see `show_map`), to look again only when it changes.
    pick_key: Option<(Camera, Option<(u32, u32)>, bool, u64, bool, bool)>,
    /// Set when the rider was clicked: where the mount stands and where the rider does; the page
    /// puts the one on the other.
    pub ride_request: Option<([f64; 3], Vec<usize>, [f64; 3])>,
    /// Placing lingering potion clouds: a click puts one on the block under the pointer.
    pub cloud: Option<CloudMode>,
    /// Set when the user clicked with the cloud tool: where it stands and what it is; the page
    /// places it.
    pub cloud_request: Option<([f64; 3], crate::cloud::Cloud)>,
    /// Moving the selected mob or block: it follows the pointer until a click puts it down.
    pub moving: Option<MoveMode>,
    /// Set when what was being moved was put down; the page moves it.
    pub move_request: Option<MoveOrder>,
    /// The turn handle under the selected mob or block, where it was drawn, and the turn being
    /// dragged by it. A different selection ends the turn (`turn_for` says which it was for).
    turn_handle: Option<Pos2>,
    turn_drag: Option<TurnDrag>,
    turn_for: Option<[i64; 4]>,
    /// Set while the handle is dragged: the turn to make; the page makes it.
    pub rotate_request: Option<RotateOrder>,
    /// Chunk borders in 3D also drawn along the land (besides the box around each chunk).
    pub land_outline: bool,
    /// Set by a tool that has the pointer on one of its handles: no chunk is outlined under it.
    pub hide_hover: bool,
    palette: atlas::Palette,
    /// The street view: how far it is tilted from top-down (0, the flat map, to 1), turned from
    /// north, tilted further by hand, how much nearer than its start the camera has come, and
    /// the height it looks at (eased toward the land under the middle).
    street: Street,
    tilt: f32,
    yaw: f32,
    /// The camera's angle above level when the user has turned it by hand (right-drag); `None`
    /// while it follows the scroll (straight down at Top-down, easing to 34Â° as it comes in).
    /// Kept apart from the tilt (which sets how far off the camera is), so looking up or down
    /// never moves the camera nearer or further.
    pitch_hand: Option<f32>,
    /// The Overview inset: a small north-up map around the camera showing where it is, which way
    /// it faces and the ground it sees (in the 3D views).
    overview: bool,
    /// How far the Overview is zoomed out from its own fit (the wheel over it).
    overview_zoom: f32,
    /// Whether the chunk under the pointer is outlined in 3D (the user can hide it there; on the flat
    /// map and in Top-down, where a click picks it, it always is).
    chunk_highlight: bool,
    /// The blocks around the view have all been read since the 3D view was last zoomed into (the
    /// note that they are loading is for that first wait, not for every move after it).
    blocks_settled: bool,
    /// The note at the top that the blocks are loading is shown (kept till they are in).
    blocks_note: bool,
    /// A note is shown at the top of the view (the zoom and speed note goes under it).
    top_note: bool,
    dolly: f32,
    look_y: Option<f32>,
    /// The 3D camera drawn with this frame (the street view, or the above view of the flat map
    /// zoomed in), and the block under the pointer in it.
    camera: Option<Camera>,
    picked: Option<Hit>,
    /// The entity under the pointer in the 3D view (its saved data), shown in a card.
    hover_entity: Option<std::sync::Arc<mctk_nbt::Tag>>,
    /// How much higher the camera is, so that nothing is in its way or right around its eye (eased).
    lift: f32,
    /// How high things stand in view, while the camera looks down at them, and how much higher it is for that.
    high: [Option<High>; 2],
    raised: f32,
    /// How much plants are laid down where the view looks down on them (see [`MapView::plants_lie`]).
    lie: f32,
    /// The 3D views' real blocks on the GPU (when the app draws with wgpu), how many chunks
    /// around the camera they reach, and whether they are drawn evenly lit (Full Bright) rather
    /// than by the sky's and the glowing blocks' light.
    gpu: Option<crate::gpu_world::World>,
    pub render_distance: i32,
    pub full_bright: bool,
    /// The time of day the 3D view is lit for: the world's own (as saved), day or night; and the
    /// world's saved time, once read.
    time_of_day: TimeOfDay,
    world_time: Option<Option<i64>>,
    /// Street view: the free camera (no rising over the land, no keeping out of blocks; the
    /// height looked at stays put, moved with Space and Ctrl), whether scrolling zooms the lens rather
    /// than moving the camera, and how far the lens is zoomed in (1: as normal), with the lens
    /// scroll still to be eased in.
    pub noclip: bool,
    /// How fast the free camera flies (1: as usual), set with the wheel.
    pub fly_speed: f32,
    /// The scroll still to be taken up at the Top-down view before it tilts into 3D, and after
    /// coming back from 3D before the map zooms out (see `TOP_DETENT`).
    detent_in: f32,
    detent_out: f32,
    /// The camera was flown while the right button was down: letting it go opens no menu.
    pub flew: bool,
    /// How long (seconds) the land under the camera, and the way around its eye, have been
    /// lower than it is at (it steps down only after a moment).
    drop_wait: f32,
    lift_wait: f32,
    /// How fast the height looked at and `lift` go up (blocks a second).
    look_speed: f32,
    lift_speed: f32,
    lens: f32,
    /// Easing back down to the Top-down view (the Top-down button), more slowly than a scroll.
    homing: bool,
    /// Gliding home this frame: the part of the remaining way it covers.
    home_step: Option<f32>,
    /// Scroll still to be applied (in zoom steps), eased in over the next frames, and the point
    /// zoomed around.
    pending_zoom: f32,
    zoom_anchor: Option<Pos2>,
    /// Dragging: whether the drag moves the map, how fast it is going (screen pixels a second),
    /// and the glide left after letting go.
    panning: bool,
    drag_vel: Vec2,
    momentum: Vec2,
    /// Looking around with the pointer held in place: where it was when the look began, to put it back
    /// there at the end (the movement itself is read raw, so the pointer cannot leave the view).
    look_from: Option<egui::Pos2>,
    /// The pointer is held in place, or was put back only now: it is out of sight, and nothing is under it.
    looking: bool,
    /// The look is over and its button still down: the rest of that drag moves nothing.
    looked: bool,
    /// The left and the right button: held as the window lost the focus, and not pressed again since.
    cut_off: [bool; 2],
    /// The number of the last frame this was drawn in.
    drawn_in: u64,
    moving_view: bool,
    /// The timing readout (F3 in the 3D view): on, the frame time as an average, and what the last world update took.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    perf_on: std::cell::Cell<bool>,
    /// The lines round what is pointed at, selected, placed or moved.
    outlines: std::cell::RefCell<crate::outline::Outlines>,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    perf_dt: std::cell::Cell<f32>,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    perf_update_ms: f32,
    /// This frame's own times (not smoothed): the block update, the low-detail update.
    #[cfg(debug_assertions)]
    perf_raw: (f32, f32),
    /// The worst frame since the last log line: its time, the app thread's, the world update's and the GPU send's.
    #[cfg(debug_assertions)]
    perf_worst: std::cell::Cell<[f32; 6]>,
    #[cfg(debug_assertions)]
    perf_long: std::cell::Cell<u32>,
    /// Developer builds: `spin` and `fly` in a dev preset turn the free camera (radians a second) and fly it forward
    /// (blocks a second) by themselves, to measure the frame rate of a camera on the move.
    #[cfg(debug_assertions)]
    dev_motion: (f32, f32),
}

/// Where the map was drawn this frame, for overlays and tools.
pub struct MapFrame {
    pub rect: Rect,
    pub center: Vec2,
    pub zoom: f32,
    pub response: Response,
    /// Block under the pointer.
    pub hover: Option<Vec2>,
    /// The street view is showing: `to_screen` and `to_block` do not apply, and overlays drawn
    /// on the flat map should not be drawn.
    pub street: bool,
    /// How far the map is turned from north-up (as the 3D camera's yaw; 0 in the Pruner).
    pub yaw: f32,
}

/// A block-space offset turned by the map's yaw into screen space (and back with `-yaw`), the
/// same way the 3D camera looking straight down turns it.
fn turn(d: Vec2, yaw: f32) -> Vec2 {
    if yaw == 0.0 {
        return d;
    }
    let (s, c) = yaw.sin_cos();
    vec2(d.x * c + d.y * s, -d.x * s + d.y * c)
}

impl MapFrame {
    pub fn to_screen(&self, b: Vec2) -> Pos2 {
        self.rect.center() + turn(b - self.center, self.yaw) * self.zoom
    }
    pub fn to_block(&self, p: Pos2) -> Vec2 {
        self.center + turn((p - self.rect.center()) / self.zoom, -self.yaw)
    }
    /// The area of the world the map shows (its lowest and highest corners in blocks): with the
    /// map turned, around the whole turned screen.
    pub fn world_bounds(&self) -> (Vec2, Vec2) {
        let r = self.rect;
        let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| self.to_block(p));
        let lo = pts.iter().fold(vec2(f32::MAX, f32::MAX), |m, p| m.min(*p));
        let hi = pts.iter().fold(vec2(f32::MIN, f32::MIN), |m, p| m.max(*p));
        (lo, hi)
    }
}

/// The time a frame has for the picture: chunks put into it as they are drawn, and the tiles of the zoomed-out map built.
struct FrameTime {
    began: Instant,
    /// How much there is, and how much of it goes to the chunks.
    all: Duration,
    chunks: Duration,
    /// How long the piece of work done last took.
    last: Duration,
}

impl FrameTime {
    /// Less of it where the picture is not `seen`.
    fn start(seen: bool) -> Self {
        let [all, chunks] = if seen { [7000, 4000] } else { [1500, 1000] }.map(Duration::from_micros);
        FrameTime { began: Instant::now(), all, chunks, last: Duration::ZERO }
    }

    fn time<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let began = Instant::now();
        let r = work();
        self.last = began.elapsed();
        r
    }

    /// Whether another piece of work like the last would take the frame too long.
    fn up(&self) -> bool {
        self.began.elapsed() + self.last >= self.all
    }
}

/// The pixels of the picture, for the graphics card: a pixel is where its block is in the world.
fn pixels(img: &MapImage) -> Pixels<'_> {
    Pixels { at: (img.min_x * 16, img.min_z * 16), width: img.width, height: img.height, rgba: &img.rgba }
}

/// Drops something big on a thread of its own: giving back a few hundred megabytes takes longer than a frame.
fn drop_elsewhere(big: impl Send + 'static) {
    std::thread::spawn(move || drop(big));
}

/// The chunk a spot of the world is in.
fn chunk_at(at: Vec2) -> (i32, i32) {
    ((at.x / 16.0).floor() as i32, (at.y / 16.0).floor() as i32)
}

/// Where the chunk borders from one place to another are, along either axis. (Counted: so far out that a chunk more is lost
/// in the rounding, adding them up went on for ever.)
fn chunk_borders(from: f32, to: f32) -> impl Iterator<Item = f32> {
    ((from / 16.0).floor() as i32..=(to / 16.0).floor() as i32).map(|c| c as f32 * 16.0)
}

/// The height chunk borders rise to: the top of the world (320 in the overworld, 256 elsewhere).
fn world_top(dimension: &str) -> f32 {
    if dimension == "minecraft:overworld" { 320.0 } else { 256.0 }
}

/// The box with corners at two blocks: its lowest and highest corner blocks.
fn span(a: [i32; 3], b: [i32; 3]) -> ([i32; 3], [i32; 3]) {
    ([a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])], [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])])
}

/// "snowy_taiga" as "Snowy Taiga".
fn pretty(name: &str) -> String {
    name.trim_start_matches("minecraft:")
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Draws a picture over a part of the world (`lo` to `hi`, in blocks), turned with the map.
fn draw_turned(p: &egui::Painter, tex: egui::TextureId, frame: &MapFrame, lo: Vec2, hi: Vec2, tint: Color32) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if frame.yaw == 0.0 {
        p.image(tex, Rect::from_two_pos(frame.to_screen(lo), frame.to_screen(hi)), uv, tint);
        return;
    }
    let mut m = egui::Mesh::with_texture(tex);
    let corners = [lo, vec2(hi.x, lo.y), hi, vec2(lo.x, hi.y)];
    let uvs = [uv.left_top(), uv.right_top(), uv.right_bottom(), uv.left_bottom()];
    for k in 0..4 {
        m.vertices.push(egui::epaint::Vertex { pos: frame.to_screen(corners[k]), uv: uvs[k], color: tint });
    }
    m.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    p.add(egui::Shape::mesh(m));
}

pub(crate) fn dim_tile(p: &egui::Painter, r: Rect, dim: usize) {
    let (top, side, tint) = match dim {
        0 => (
            "block/grass_block_top.png",
            "block/grass_block_side.png",
            Color32::from_rgb(0x91, 0xBD, 0x59),
        ),
        1 => (
            "block/netherrack.png",
            "block/netherrack.png",
            Color32::WHITE,
        ),
        _ => ("block/end_stone.png", "block/end_stone.png", Color32::WHITE),
    };
    if icons::block(p, r, top, side, tint) {
        return;
    }
    let (top, side, dots): (Color32, Color32, Color32) = match dim {
        0 => (
            Color32::from_rgb(0x5E, 0x9D, 0x3A),
            Color32::from_rgb(0x86, 0x60, 0x43),
            Color32::from_rgb(0x6D, 0x4A, 0x30),
        ),
        1 => (
            Color32::from_rgb(0x7A, 0x2A, 0x2A),
            Color32::from_rgb(0x6A, 0x22, 0x24),
            Color32::from_rgb(0x9A, 0x3A, 0x3A),
        ),
        _ => (
            Color32::from_rgb(0xE6, 0xE2, 0xA8),
            Color32::from_rgb(0xD7, 0xD3, 0x95),
            Color32::from_rgb(0xBE, 0xB9, 0x7C),
        ),
    };
    // A small isometric block of our own drawing.
    let c = r.center();
    let s = r.width() * 0.42;
    let t = [
        pos2(c.x, c.y - s * 0.9),
        pos2(c.x + s, c.y - s * 0.4),
        pos2(c.x, c.y + s * 0.1),
        pos2(c.x - s, c.y - s * 0.4),
    ];
    let l = [
        pos2(c.x - s, c.y - s * 0.4),
        pos2(c.x, c.y + s * 0.1),
        pos2(c.x, c.y + s),
        pos2(c.x - s, c.y + s * 0.5),
    ];
    let rr = [
        pos2(c.x, c.y + s * 0.1),
        pos2(c.x + s, c.y - s * 0.4),
        pos2(c.x + s, c.y + s * 0.5),
        pos2(c.x, c.y + s),
    ];
    p.add(egui::Shape::convex_polygon(t.to_vec(), top, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(l.to_vec(), side, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(
        rr.to_vec(),
        side.gamma_multiply(0.8),
        Stroke::NONE,
    ));
    for (dx, dy) in [(-0.4, 0.4), (0.3, 0.55), (-0.15, 0.75), (0.55, 0.2)] {
        p.circle_filled(pos2(c.x + dx * s, c.y + dy * s), s * 0.07, dots);
    }
}

impl MapView {
    pub fn new(path: PathBuf, edition: Edition) -> Self {
        MapView {
            path,
            edition,
            dimension: DIMS[0].to_string(),
            image: None,
            terrain: Shrunk::default(),
            biomes: Shrunk::default(),
            whole: None,
            painted: Default::default(),
            unread: Default::default(),
            ui_k: 1.0,
            job: None,
            progress: None,
            drawing: false,
            awaited: false,
            arriving: Default::default(),
            near_side: None,
            started: None,
            error: None,
            center: Vec2::ZERO,
            zoom: 1.0,
            fitted: false,
            task: Task::Edit,
            start_free: false,
            locating: None,
            options_seen: None,
            dock: None,
            pop_h: 80.0,
            info: None,
            ruler: RULER,
            fixed_view: None,
            chunk_mode: false,
            locate: (0.0, 0.0),
            slicer_open: false,
            slicer: 320,
            slicer_min: -64,
            slicer_grab: None,
            over_controls: false,
            applied_slicer: None,
            selected: Vec::new(),
            selectable: true,
            can_rotate: true,
            box_mode: false,
            box_tool: BoxTool::Select,
            sel_box: None,
            box_before: None,
            box_grown: None,
            heights: (-64, 319),
            biome: BiomeChoice::default(),
            replace_from: Vec::new(),
            pointed_at: None,
            pick_request: false,
            esc_taken: false,
            click_taken: false,
            shown: None,
            last_brush: BrushMode::default(),
            last_place: PlaceMode::default(),
            last_cloud: Default::default(),
            rules_on: false,
            rules: Default::default(),
            box_anchor: None,
            chunk_grid: false,
            show_details: true,
            edits: Default::default(),
            clipboard: None,
            block_palette: vec![mctk_java::BlockState::new("minecraft:stone")],
            recent_blocks: Vec::new(),
            paste: None,
            paste_request: None,
            brush: None,
            brush_request: None,
            brush_last: None,
            brush_at: None,
            sky_biome: None,
            box_drag: None,
            handles: Vec::new(),
            pick_liquids: false,
            show_barriers: true,
            sel_entity: None,
            box_floor: None,
            entity_delete_request: None,
            edit_request: None,
            fold: None,
            fold_panel: None,
            find: Find::default(),
            menu_target: None,
            place: None,
            place_request: None,
            cloud_edit: None,
            pick_rider: None,
            pick_key: None,
            ride_request: None,
            cloud: None,
            cloud_request: None,
            moving: None,
            move_request: None,
            turn_handle: None,
            turn_drag: None,
            turn_for: None,
            rotate_request: None,
            land_outline: false,
            hide_hover: false,
            palette: Default::default(),
            street: Street::default(),
            tilt: 0.0,
            yaw: 0.0,
            pitch_hand: None,
            overview: false,
            overview_zoom: 1.0,
            chunk_highlight: true,
            blocks_settled: false,
            blocks_note: false,
            top_note: false,
            dolly: 1.0,
            look_y: None,
            camera: None,
            picked: None,
            hover_entity: None,
            lift: 0.0,
            high: [None; 2],
            raised: 0.0,
            lie: 1.0,
            gpu: None,
            render_distance: crate::gpu_world::RADIUS,
            full_bright: false,
            time_of_day: TimeOfDay::World,
            world_time: None,
            noclip: false,
            fly_speed: 1.0,
            detent_in: TOP_DETENT,
            detent_out: 0.0,
            flew: false,
            drop_wait: 0.0,
            lift_wait: 0.0,
            look_speed: 0.0,
            lift_speed: 0.0,
            lens: 1.0,
            homing: false,
            home_step: None,
            pending_zoom: 0.0,
            zoom_anchor: None,
            panning: false,
            drag_vel: Vec2::ZERO,
            momentum: Vec2::ZERO,
            look_from: None,
            looking: false,
            looked: false,
            cut_off: [false; 2],
            drawn_in: 0,
            moving_view: false,
            perf_on: Default::default(),
            outlines: Default::default(),
            perf_dt: Default::default(),
            perf_update_ms: 0.0,
            #[cfg(debug_assertions)]
            perf_raw: (0.0, 0.0),
            #[cfg(debug_assertions)]
            perf_worst: std::cell::Cell::new([0.0; 6]),
            #[cfg(debug_assertions)]
            perf_long: std::cell::Cell::new(0),
            #[cfg(debug_assertions)]
            dev_motion: (0.0, 0.0),
        }
    }

    /// For development: puts the camera where a preset says, e.g.
    /// `x=100;z=-40;zoom=0.2;style=biomes` or `x=0;z=0;tilt=0.8;yaw=0.6;dolly=0.7`.
    pub fn dev_preset(&mut self, preset: &str) {
        // (`pitch` is how far the hand turned from the scroll's angle, applied after the tilt.)
        let mut hand = None;
        for part in preset.split(';') {
            let Some((k, v)) = part.split_once('=') else { continue };
            let n = v.trim().parse::<f32>().ok();
            match (k.trim(), n) {
                ("x", Some(n)) => self.center.x = n,
                ("z", Some(n)) => self.center.y = n,
                ("zoom", Some(n)) => self.zoom = n.clamp(MIN_ZOOM, TOP_MAX),
                ("tilt", Some(n)) => self.tilt = n.clamp(0.0, 1.0),
                ("yaw", Some(n)) => self.yaw = n,
                ("pitch", Some(n)) => hand = Some(n),
                ("dolly", Some(n)) => self.dolly = n.clamp(0.05, TOP_MAX / ABOVE_FROM),
                ("lens", Some(n)) => self.lens = n.clamp(1.0, 12.0),
                ("bright", Some(n)) => self.full_bright = n > 0.5,
                ("night", Some(n)) => self.time_of_day = if n > 0.5 { TimeOfDay::Night } else { TimeOfDay::Day },
                ("slicer", Some(n)) => self.slicer_open = n > 0.5,
                ("noclip", Some(n)) => self.noclip = n > 0.5,
                ("overview", Some(n)) => self.overview = n > 0.5,
                ("distance", Some(n)) => self.render_distance = (n as i32).clamp(2, 64),
                ("y", Some(n)) => self.look_y = Some(n),
                #[cfg(debug_assertions)]
                ("perf", Some(n)) => self.perf_on.set(n > 0.5),
                #[cfg(debug_assertions)]
                ("spin", Some(n)) => self.dev_motion.0 = n,
                #[cfg(debug_assertions)]
                ("fly", Some(n)) => self.dev_motion.1 = n,
                _ => {}
            }
        }
        self.pitch_hand = hand.map(|n| self.base_pitch() + n);
        self.fitted = true;
        self.pending_zoom = 0.0;
        self.momentum = Vec2::ZERO;
        self.lift = 0.0;
        self.high = [None; 2];
    }

    /// Turns the view to a dimension and puts the camera as `preset` says (see `dev_preset`).
    pub(crate) fn show_at(&mut self, dimension: &str, preset: &str) {
        // (The Prune tab would lay the view flat again at once.)
        if self.task == Task::Prune {
            self.set_task(Task::Edit);
        }
        self.forget_places();
        if self.dimension != dimension {
            self.turn_to(dimension.to_string());
        }
        self.dev_preset(preset);
    }

    /// Turns the map to another dimension. What was selected or half done was in the one before.
    fn turn_to(&mut self, dimension: String) {
        self.dimension = dimension;
        self.invalidate();
        self.drop_half_box();
        self.clear_selection();
        self.forget_places();
        self.selected.clear();
        self.pointed_at = None;
        self.fold = None;
    }

    /// All of the picture is drawn.
    #[cfg(test)]
    pub(crate) fn ready(&self) -> bool {
        self.image.is_some() && !self.drawing
    }

    /// How far the street view is tilted (0: the flat map), and how near the camera has come.
    #[cfg(test)]
    pub(crate) fn street_state(&self) -> (f32, f32) {
        (self.tilt, self.dolly)
    }

    /// How far the 3D camera drawn last is from what it looks at.
    #[cfg(test)]
    pub(crate) fn camera_dist(&self) -> Option<f32> {
        self.camera.map(|c| c.dist)
    }

    /// The 3D camera's field of view (narrower with the lens zoomed in).
    #[cfg(test)]
    pub(crate) fn camera_fov(&self) -> Option<f32> {
        self.camera.map(|c| c.fov)
    }

    /// Draws the map again (as a Slicer change does).
    #[cfg(test)]
    pub(crate) fn redraw(&mut self) {
        self.invalidate();
    }

    /// The way the map or camera faces.
    #[cfg(test)]
    pub(crate) fn yaw(&self) -> f32 {
        self.yaw
    }

    /// What the 3D camera looks at.
    #[cfg(test)]
    pub(crate) fn camera_target(&self) -> Option<[f32; 3]> {
        self.camera.map(|c| c.target)
    }

    /// Where the 3D camera's eye is.
    #[cfg(test)]
    pub(crate) fn camera_eye(&self) -> Option<[f32; 3]> {
        self.camera.map(|c| c.eye())
    }

    /// The 3D camera's tilt down from level.
    #[cfg(test)]
    pub(crate) fn camera_pitch(&self) -> Option<f32> {
        self.camera.map(|c| c.pitch)
    }

    /// Where a point of the world is on screen in the 3D view drawn last.
    #[cfg(test)]
    pub(crate) fn project(&self, p: [f32; 3]) -> Option<Pos2> {
        self.camera.and_then(|c| c.project(p)).map(|(s, _)| s)
    }

    /// The block under the pointer in the 3D view.
    #[cfg(test)]
    pub(crate) fn picked(&self) -> Option<Hit> {
        self.picked
    }

    /// The time of day the world was saved at, once it can be had without stalling.
    fn saved_time(&mut self) -> Option<i64> {
        if self.world_time.is_none() {
            self.world_time = match self.edition {
                // (From the map's drawing, which has the save open; not known till then.)
                Edition::Console => self.progress.as_ref().and_then(|p| p.console_time.get().copied()),
                _ => Some(crate::gpu_world::world_time(&self.path, self.edition)),
            };
        }
        self.world_time.flatten()
    }

    /// How bright the sky's light is for the time of day chosen (1 by day).
    /// The time of day the 3D view is for, in ticks (0 sunrise, 6000 noon, 18000 midnight).
    fn day_ticks(&mut self) -> i64 {
        match self.time_of_day {
            TimeOfDay::Day => 6000,
            TimeOfDay::Night => 18000,
            TimeOfDay::World => {
                self.saved_time().unwrap_or(6000).rem_euclid(24000)
            }
        }
    }

    fn daylight(&mut self) -> f32 {
        match self.time_of_day {
            TimeOfDay::Day => 1.0,
            TimeOfDay::Night => crate::gpu_world::daylight(18000),
            TimeOfDay::World => {
                let t = self.saved_time();
                crate::gpu_world::daylight(t.unwrap_or(6000))
            }
        }
    }

    /// Developer builds: says on stderr when the flat map, the 3D view's blocks and the land further out are all in
    /// (each once), to time the loading of a world.
    #[cfg(debug_assertions)]
    fn note_loading(&self) {
        thread_local! {
            static SAID: std::cell::Cell<[bool; 3]> = const { std::cell::Cell::new([false; 3]) };
        }
        let Some(began) = self.started else { return };
        let far = self.gpu.as_ref().is_some_and(|w| w.far_left() == 0);
        let now = [!self.drawing && self.image.is_some(), self.blocks_settled, self.blocks_settled && far];
        let mut said = SAID.get();
        for (k, what) in ["the flat map", "the 3D blocks", "the land further out"].iter().enumerate() {
            if now[k] && !said[k] {
                said[k] = true;
                eprintln!("timing: {what} complete {:.2} s after the map began", began.elapsed().as_secs_f32());
            }
        }
        SAID.set(said);
        if self.blocks_settled {
            crate::dev_shot::SETTLED.store(true, Ordering::Relaxed);
        }
        // (What is still to come, for the log of a run's frames.)
        let flat = self.progress.as_ref().filter(|_| self.drawing).map_or(0, |p| (p.total.load(Ordering::Relaxed).saturating_sub(p.done.load(Ordering::Relaxed)) + self.arriving.len()).max(1));
        let blocks = self.gpu.as_ref().map_or(0, |w| w.todo());
        let world = self.gpu.as_ref().map_or([0; 6], |w| w.dev_left());
        for (left, n) in crate::dev_shot::LEFT.iter().zip([flat as i32, blocks as i32, 0].into_iter().chain(world)).enumerate().filter(|(i, _)| *i != 2).map(|(_, l)| l) {
            left.store(n as u32, Ordering::Relaxed);
        }
    }

    /// Developer builds: writes where the camera is to mctk-camera.txt in the temp folder (when it moved, at most twice a second):
    /// a line to use as MCTK_DEV_MAP to come back to this view, and the eye's and target's blocks.
    #[cfg(debug_assertions)]
    fn dev_save_camera(&self, cam: &Camera, look_y: f32) {
        // (Not while a preset places the camera: a test run would overwrite the view the user saved.)
        if std::env::var_os("MCTK_DEV_MAP").is_some() {
            return;
        }
        thread_local! {
            static LAST: std::cell::RefCell<(Option<Instant>, String)> = const { std::cell::RefCell::new((None, String::new())) };
        }
        let pitch = self.pitch_hand.map_or(0.0, |p| p - self.base_pitch());
        let preset = format!("x={:.2};z={:.2};tilt={:.2};yaw={:.3};dolly={:.3};noclip={};y={:.2};pitch={:.3};distance={}", self.center.x, self.center.y, self.tilt, self.yaw, self.dolly, u8::from(self.noclip), look_y, pitch, self.render_distance);
        let (eye, at) = (cam.eye(), cam.target);
        let text = format!("{preset}\neye {:.1} {:.1} {:.1}\ntarget {:.1} {:.1} {:.1}\n", eye[0], eye[1], eye[2], at[0], at[1], at[2]);
        LAST.with(|l| {
            let mut l = l.borrow_mut();
            if l.1 != text && l.0.is_none_or(|t| t.elapsed().as_millis() >= 500)
                && std::fs::write(std::env::temp_dir().join("mctk-camera.txt"), &text).is_ok() {
                    *l = (Some(Instant::now()), text);
                }
        });
    }

    /// How far the flat map and the Top-down view are turned (north-up where they may not turn).
    /// Developer builds: the timing readout in the corner of the 3D view (F3): frames a second, where a frame's time
    /// goes and what the drawing was handed. Once a second the same numbers are added to mctk-perf.log in the temp folder.
    #[cfg(debug_assertions)]
    fn perf_draw(&self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect) {
        use std::sync::atomic::Ordering::Relaxed;
        if ctx.input(|i| i.key_pressed(egui::Key::F3)) {
            self.perf_on.set(!self.perf_on.get());
        }
        if !self.perf_on.get() {
            return;
        }
        let dt = ctx.input(|i| i.unstable_dt);
        let avg = if self.perf_dt.get() == 0.0 { dt } else { self.perf_dt.get() * 0.95 + dt * 0.05 };
        self.perf_dt.set(avg);
        let s = &crate::gpu_world::STATS;
        {
            let mut w = self.perf_worst.get();
            if dt * 1000.0 > w[0] {
                w = [dt * 1000.0, s.cpu_us.load(Relaxed) as f32 / 1000.0, self.perf_raw.0, s.prepare_us.load(Relaxed) as f32 / 1000.0, self.perf_raw.1, s.update_us.load(Relaxed) as f32 / 1000.0];
            }
            self.perf_worst.set(w);
            if dt > 0.02 {
                self.perf_long.set(self.perf_long.get() + 1);
            }
        }
        let text = format!(
            "{:.0} fps  ({:.1} ms a frame)\napp thread {:.1} ms, world update {:.2} ms\nGPU send {:.2} ms, {} new\ndraw recording {:.2} ms\nchunks {} / {} in view, low detail {}\n{} draws, {:.2} M triangles, low detail {:.2} M",
            1.0 / avg.max(1e-4),
            avg * 1000.0,
            s.cpu_us.load(Relaxed) as f32 / 1000.0,
            self.perf_update_ms,
            s.prepare_us.load(Relaxed) as f32 / 1000.0,
            s.uploaded.load(Relaxed),
            s.paint_us.load(Relaxed) as f32 / 1000.0,
            s.seen.load(Relaxed),
            s.chunks.load(Relaxed),
            s.lods.load(Relaxed),
            s.draws.load(Relaxed),
            s.indices.load(Relaxed) as f32 / 3.0e6,
            s.lod_indices.load(Relaxed) as f32 / 3.0e6,
        );
        thread_local! {
            static LAST_LOG: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
        }
        if LAST_LOG.with(|l| l.get()).is_none_or(|t| t.elapsed().as_secs_f32() >= 4.0) {
            LAST_LOG.with(|l| l.set(Some(Instant::now())));
            let laps: String = crate::gpu_world::LAPS.lock().map(|mut l| l.drain(..).filter(|e| e.1 >= 1500 || e.2 / u64::from(e.3.max(1)) >= 150).map(|e| format!(" {} avg {:.2} / worst {:.0} ms", e.0, e.2 as f32 / e.3.max(1) as f32 / 1000.0, e.1 as f32 / 1000.0)).collect()).unwrap_or_default();
            let w = self.perf_worst.replace([0.0; 6]);
            let line = format!("{} | worst frame {:.1} ms (app thread {:.1} of which update {:.1}, block update {:.1}, low-detail update {:.1}, GPU send {:.1}), {} frames over 20 ms, slow parts:{}\n", text.replace('\n', " | "), w[0], w[1], w[5], w[2], w[4], w[3], self.perf_long.replace(0), laps);
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("mctk-perf.log")) {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
            }
        }
        let galley = painter.layout(text, theme::regular(13.0), Color32::WHITE, 400.0);
        let at = rect.left_top() + vec2(10.0, 10.0);
        painter.rect_filled(Rect::from_min_size(at - vec2(6.0, 4.0), galley.size() + vec2(12.0, 8.0)), 4.0, Color32::from_black_alpha(170));
        painter.galley(at, galley, Color32::WHITE);
        ctx.request_repaint();
    }
    fn map_yaw(&self) -> f32 {
        if self.can_rotate { self.yaw } else { 0.0 }
    }

    /// Back to the flat map, facing north.
    /// (Back at the zoom the 3D view's distance matches: turning into 3D from the Top-down view
    /// zoomed out a little comes back there.)
    fn leave_street(&mut self) {
        if self.tilt > 0.0 {
            self.zoom = (TOP_MAX / self.dolly.max(1.0)).clamp(ABOVE_FROM, TOP_MAX);
        }
        self.tilt = 0.0;
        // The map keeps the way the camera faced (where it may turn).
        if !self.can_rotate {
            self.yaw = 0.0;
        }
        self.pitch_hand = None;
        self.dolly = 1.0;
        self.camera = None;
        self.lift = 0.0;
        self.high = [None; 2];
        self.lens = 1.0;
        // The height looked at follows the land again (the free camera may have flown off).
        self.look_y = None;
        // The free camera is for 3D: back on the map it is off.
        self.noclip = false;
        self.detent_in = TOP_DETENT;
    }

    /// The street view's camera for the current tilt, turn and nearness.
    fn street_camera(&self, rect: Rect, look_y: f32) -> Camera {
        let e = self.tilt * self.tilt * (3.0 - 2.0 * self.tilt);
        let deg = std::f32::consts::PI / 180.0;
        // The free camera may look up as well; the usual camera stays looking down at the land.
        let lowest = if self.noclip { -80.0 } else { 8.0 };
        let pitch = self.pitch_hand.unwrap_or_else(|| self.base_pitch()).clamp(lowest * deg, 90.0 * deg);
        let dist = Camera::dist_for_zoom(rect, TOP_MAX) * (1.0 - 0.5 * e) * self.dolly;
        // The lens widens from the orthographic top-down view into the usual perspective over the
        // first part of the tilt, the camera coming in as it does so (the scale at the height
        // looked at stays), so the change from one to the other is not a jump.
        let full = (FOV_Y / self.lens * 0.5).tan();
        // (The free camera is always perspective.)
        let s = if self.noclip { 1.0 } else { (self.tilt / TILT_LENS).clamp(0.0, 1.0) };
        let s = s * s * (3.0 - 2.0 * s);
        let narrow = (ORTHO_FOV * 0.5).tan();
        let wide = narrow + (full - narrow) * s;
        // (Top-down has the rulers along two of its sides, so its middle is not that of this view: over to it as little by
        // little, or the land would jump by half a ruler.)
        let by = turn(Vec2::splat(-RULER * 0.5 / TOP_MAX * self.dolly), -self.yaw) * (1.0 - s);
        Camera { target: [self.center.x + by.x, look_y, self.center.y + by.y], yaw: self.yaw, pitch, dist: dist * full / wide, rect, fov: 2.0 * wide.atan() }
    }

    /// The camera's tilt for the street view's tilt alone (before any turned by hand): straight
    /// down at the start (where it is the above view), about a third of the way above level when
    /// fully tilted.
    fn base_pitch(&self) -> f32 {
        let e = self.tilt * self.tilt * (3.0 - 2.0 * self.tilt);
        (90.0 + (34.0 - 90.0) * e) * std::f32::consts::PI / 180.0
    }

    /// How much plants are laid down where the view looks down on them (see `Camera::lay`): for the free camera they stand,
    /// as they do in the game. (They get up and lie down again little by little.)
    fn plants_lie(&mut self, ctx: &egui::Context) -> f32 {
        let want = if self.noclip && self.tilt > 0.0 { 0.0 } else { 1.0 };
        if self.lie != want {
            let step = if crate::motion::reduced() { 1.0 } else { ctx.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.1) * 4.0 };
            self.lie += (want - self.lie).clamp(-step, step);
            ctx.request_repaint();
        }
        self.lie
    }

    /// The above view: the flat map zoomed in, drawn in 3D straight down, at the same scale as the
    /// flat map at the height looked at.
    fn above_camera(&self, rect: Rect, look_y: f32) -> Camera {
        // (Orthographic, as the flat map is: from far off through a narrow lens, the same scale.
        // The street view, once tilted, has the usual perspective.)
        let fov = ORTHO_FOV;
        Camera {
            target: [self.center.x, look_y, self.center.y],
            yaw: self.map_yaw(),
            pitch: std::f32::consts::FRAC_PI_2,
            dist: Camera::dist_for_zoom(rect, self.zoom) * (FOV_Y * 0.5).tan() / (fov * 0.5).tan(),
            rect,
            fov,
        }
    }

    /// The Prune tab's blocks, over the flat map chunk by chunk as each is ready (where one is,
    /// the map is blanked first: the picture and the water are both partly see-through). Read
    /// from `PRELOAD_FROM` in, before they show (`look` is `None` till then).
    fn prune_blocks(&mut self, ctx: &egui::Context, clip: &egui::Painter, frame: &MapFrame, look: Option<f32>) {
        let rect = frame.rect;
        let cam = self.above_camera(rect, look.unwrap_or(64.0));
        if look.is_some() {
            self.camera = Some(cam);
        }
        // What the screen will show once zoomed in this far: around the point zoomed at.
        let mut at = self.center;
        if let Some(a) = self.zoom_anchor.filter(|a| rect.contains(*a) && self.zoom < ABOVE_FROM) {
            at += (a - rect.center()) / self.zoom * (1.0 - self.zoom / ABOVE_FROM);
        }
        // Enough for the whole screen at the furthest zoom that shows blocks.
        let radius = ((rect.size().length() * 0.5 / ABOVE_FROM / 16.0).ceil() as i32 + 1).clamp(4, 32);
        let Some(w) = self.gpu.as_mut() else { return };
        w.update(ctx, (at.x, at.y), radius);
        let ready = if look.is_some() { w.on_gpu() } else { Default::default() };
        let mut blank = egui::Mesh::default();
        for &(cx, cz) in &ready {
            let lo = vec2(cx as f32 * 16.0, cz as f32 * 16.0);
            let r = Rect::from_two_pos(frame.to_screen(lo), frame.to_screen(lo + Vec2::splat(16.0)));
            if r.intersects(rect) {
                blank.add_colored_rect(r, theme::bg());
            }
        }
        clip.add(egui::Shape::mesh(blank));
        if crate::gpu_world::World::can_paint(&cam) {
            clip.add(egui::Shape::Callback(w.paint_only(&cam, crate::motion::clock(ctx), ready)));
        }
        // (Blocks that move, water and fire, once they show. While they are only read in, that asks for frames itself.)
        if look.is_some() {
            crate::motion::go_on(ctx, Duration::from_millis(50));
        }
    }

    /// The height to look at: the land under the middle of the view, eased toward so the camera
    /// does not jump at every hill (and never below the column right under the middle).
    fn ease_look_y(&mut self, ctx: &egui::Context) -> f32 {
        // Gliding back to Top-down, the height looked at arrives with the camera: left to the
        // end it jumped to the land's height as the glide finished.
        if let (Some(k), Some(y)) = (self.home_step, self.look_y) {
            let want = self.look_here().unwrap_or(y);
            let y = y + (want - y) * k;
            self.look_y = Some(y);
            return y;
        }
        // The free camera keeps its height instead of following the land.
        if self.noclip && self.tilt > 0.0 {
            if let Some(y) = self.look_y {
                return y;
            }
        }
        let Some((img, _)) = &self.image else { return 64.0 };
        // While the picture is filling in, land not drawn yet says nothing about its height. (Nor before the picture of a
        // world too large for one has come there.)
        let (cx, cz) = chunk_at(self.center);
        let drawn = self.surface_y(self.center.x.floor() as i32, self.center.y.floor() as i32).is_some();
        let to_come = || !img.extent().holds(cx, cz) && self.world_extent().is_some_and(|w| w.holds(cx, cz));
        if !drawn && (self.drawing || to_come()) {
            return self.look_y.unwrap_or(64.0);
        }
        // (Over nothing it stays as it is. The free camera is flown by its height: it needs one there too.)
        let want = self.look_here().or(self.look_y).unwrap_or(64.0);
        // Up quickly (so the camera never sinks into a hill it moves onto); down only once the
        // land has stayed lower a moment, and gently (crossing a gap a block or two wide, it
        // does not dip down and back up).
        let dt = ctx.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.1);
        let lower = self.look_y.is_some_and(|y| want < y - 0.05);
        self.drop_wait = if lower { self.drop_wait + dt } else { 0.0 };
        if lower && self.drop_wait < 0.5 {
            ctx.request_repaint();
            return self.look_y.unwrap_or(want);
        }
        let (y, speed) = match self.look_y {
            None => (want, 0.0),
            Some(y) if want > y => {
                let (left, speed) = land::eased(y - want, self.look_speed, land::UP, dt);
                (want + left, speed)
            }
            Some(y) => (y + (want - y) * 0.05, 0.0),
        };
        self.look_speed = speed;
        // Settles exactly, so a still camera stays the same and its land is not built again.
        let y = if (want - y).abs() > 0.05 {
            ctx.request_repaint();
            y
        } else {
            want
        };
        self.look_y = Some(y);
        y
    }

    /// The least `dolly` may be: the camera never comes nearer than a few blocks.
    /// (The free camera may come to within a block of what it looks at.)
    fn min_dolly(&self, rect: Rect) -> f32 {
        let nearest = if self.noclip { 1.0 } else { USUAL_NEAREST };
        (nearest / (Camera::dist_for_zoom(rect, TOP_MAX) * 0.5)).min(1.0)
    }

    /// Re-renders (after the world changed on disk).
    pub fn reload(&mut self, path: PathBuf) {
        self.path = path;
        self.invalidate();
    }

    /// After chunks (by chunk x, z) were saved with changes: the 3D view reads them again.
    pub fn chunks_changed(&mut self, chunks: &[(i32, i32)]) {
        if let Some(g) = &mut self.gpu {
            g.reload_chunks(chunks);
        }
    }

    /// Changes tab. Free Cam starts the free camera (once the map can be drawn in 3D) and
    /// leaving it goes back to Top-down; Prune puts the tools down and holds the flat map.
    pub fn set_task(&mut self, task: Task) {
        if task == Task::FreeCam && !self.noclip {
            self.fixed_view = Some(FixedView {
                dimension: self.dimension.clone(),
                center: self.center,
                zoom: self.zoom,
                tilt: self.tilt,
                dolly: self.dolly,
                lens: self.lens,
                yaw: self.yaw,
                pitch_hand: self.pitch_hand,
                look_y: self.look_y,
                lift: self.lift,
            });
        }
        self.task = task;
        self.pending_zoom = 0.0;
        self.momentum = Vec2::ZERO;
        self.homing = false;
        self.start_free = task == Task::FreeCam;
        // Leaving Free Cam: straight back to the view as it was left, with no glide.
        if task != Task::FreeCam {
            if let Some(v) = self.fixed_view.take().filter(|v| v.dimension == self.dimension) {
                self.forget_places();
                self.center = v.center;
                self.zoom = v.zoom;
                self.tilt = v.tilt;
                self.dolly = v.dolly;
                self.lens = v.lens;
                self.yaw = v.yaw;
                self.pitch_hand = v.pitch_hand;
                self.look_y = v.look_y;
                self.lift = v.lift;
                self.noclip = false;
            } else if self.noclip {
                self.noclip = false;
                self.go_top_down();
            }
        }
        if task == Task::Prune {
            self.put_tools_down();
            self.sel_entity = None;
            self.fold = None;
            self.keep_flat();
            // (Already flat: what was left of leaving the free camera would zoom the map out.)
            self.pending_zoom = 0.0;
            self.homing = false;
        }
    }
    /// Holds the view looking straight down (the Prune tab's): never tilted or turned.
    fn keep_flat(&mut self) {
        if self.tilt > 0.0 {
            self.leave_street();
        }
    }

    /// Whether the view is in 3D (tilted), where the tools are: not the flat map, nor Top-down.
    pub fn in_3d(&self) -> bool {
        self.tilt > 0.0
    }

    /// Whether the last frame had blocks in it, drawn in 3D (from above too).
    pub fn draws_blocks(&self) -> bool {
        self.camera.is_some()
    }

    /// Where Box Select is in making a box, for the toolbar to say what to do next.
    pub fn box_hint(&self) -> Option<&'static str> {
        if self.moving.is_some() {
            return Some(t!("map_view.click_where_to_put_it_arrow_keys_and_page"));
        }
        if self.cloud.is_some() {
            return Some(t!("map_view.click_a_block_to_put_the_potion_cloud_on"));
        }
        if self.place.is_some() {
            return Some(t!("map_view.click_a_block_to_put_it_on_top_esc_stops"));
        }
        if self.pick_rider.is_some() {
            return Some(t!("map_view.click_the_mob_that_will_ride_it_esc"));
        }
        match (self.box_anchor.is_some(), self.box_floor.is_some()) {
            (true, _) => Some(t!("map_view.move_to_set_the_width_and_length_then")),
            (_, true) => Some(t!("map_view.move_up_or_down_for_the_height_then_click")),
            _ if self.box_mode && self.sel_box.is_none() => Some(t!("map_view.click_the_first_block_of_the_box")),
            _ => None,
        }
    }

    /// The selection box changed from outside (its height set in the toolbar, cleared): the
    /// chunks picked are let go, and so is a box half made.
    pub fn box_changed(&mut self) {
        self.box_anchor = None;
        self.box_floor = None;
        self.selected.clear();
    }

    /// Puts down whatever tool is in hand, and what it had half done: every tool starts and ends
    /// through here, so no two are ever on at once and none leaves half a box behind.
    pub fn put_tools_down(&mut self) {
        self.drop_half_box();
        // (A box the Biome tool grew, and that was not changed since, is again as it was selected: Cut or Fill would take
        // more than that.)
        if let Some((own, grown)) = self.box_grown.take() {
            if self.sel_box == Some(grown) {
                self.sel_box = Some(own);
            }
        }
        self.box_mode = false;
        self.box_tool = BoxTool::Select;
        self.box_drag = None;
        if let Some(b) = self.brush.take() {
            self.last_brush = b;
        }
        self.brush_last = None;
        self.brush_at = None;
        self.paste = None;
        if let Some(c) = self.cloud.take() {
            self.last_cloud = c.cloud;
        }
        if let Some(p) = self.place.take() {
            self.last_place = PlaceMode { at: None, ..p };
        }
        self.moving = None;
        self.pick_rider = None;
        self.end_turn(true);
    }

    /// Forgets where what a tool puts in was last held, which the pointer says anew: when the view went to another place,
    /// Enter would paste it out of sight.
    fn forget_places(&mut self) {
        self.brush_at = None;
        self.paste.iter_mut().for_each(|p| p.at = None);
        self.place.iter_mut().for_each(|p| p.at = None);
        self.cloud.iter_mut().for_each(|c| c.at = None);
        self.moving.iter_mut().for_each(|m| m.at = None);
    }

    /// Starts one of the tools that work on a box. The box selected before is taken over (for a
    /// biome, grown to the game's whole cells).
    pub fn start_box_tool(&mut self, tool: BoxTool) {
        self.put_tools_down();
        self.sel_entity = None;
        self.cloud_edit = None;
        self.box_mode = true;
        self.box_tool = tool;
        if let Some(b) = self.sel_box {
            self.take_over(b);
        }
    }

    /// Takes over the box selected before, as the tool in hand takes it. (What the Biome tool grows is given back as it was
    /// when that is put down.)
    pub fn take_over(&mut self, own: ([i32; 3], [i32; 3])) {
        self.set_box(own);
        self.box_grown = self.sel_box.filter(|_| self.biome_tool()).map(|grown| (own, grown));
    }

    /// Switches whether the Biome tool works on every height. A selection it took over is still the one that is given back.
    pub fn switch_full_height(&mut self) {
        let own = self.box_grown.filter(|(_, grown)| self.sel_box == Some(*grown)).map(|(own, _)| own);
        self.biome.full = !self.biome.full;
        if let Some(own) = own {
            self.take_over(own);
        } else if let Some((mut lo, mut hi)) = self.sel_box {
            // (Off again: as high as the land there, not the whole world.)
            if !self.biome.full {
                (lo[1], hi[1]) = self.land_between((lo[0], lo[2]), (hi[0], hi[2])).unwrap_or((lo[1], hi[1]));
            }
            self.sel_box = Some(self.fitted((lo, hi)));
        }
    }

    /// Selects a box, as the tool in hand takes it (see [`MapView::fitted`]).
    pub fn set_box(&mut self, b: ([i32; 3], [i32; 3])) {
        self.sel_box = Some(self.fitted(b));
        self.box_changed();
    }

    /// Lets go of what is selected, and of a move or a rider being picked, which are of what was selected. (A plain copy can
    /// still be pasted.)
    pub fn clear_selection(&mut self) {
        self.moving = None;
        self.pick_rider = None;
        if self.paste.as_ref().is_some_and(|p| p.move_from.is_some()) {
            self.paste = None;
        }
        // (And of what the Biome tool would give back: a box made after this is meant as it is.)
        self.box_grown = None;
        self.sel_box = None;
        self.sel_entity = None;
        self.cloud_edit = None;
        self.box_changed();
    }

    /// Whether a tool is in hand that works on what is selected in 3D or puts something in there: not one
    /// that only selects.
    fn tool_at_work(&self) -> bool {
        let puts = self.brush.is_some() || self.place.is_some() || self.cloud.is_some() || self.paste.is_some();
        puts || self.moving.is_some() || self.pick_rider.is_some() || self.box_mode && self.box_tool != BoxTool::Select
    }

    /// Whether the chunks picked are marked on the map, for Open Chunks. In 3D with a tool at work they
    /// would only be in the way of what it is about to do.
    fn marks_chunks(&self) -> bool {
        !self.rules_on && !(self.in_3d() && self.tool_at_work())
    }

    /// Picks chunks, for Open Chunks: they are what is selected then, and no longer a block, box or mob
    /// selected in 3D. (A tool at work on that keeps it: it waits for the view to come back.)
    fn pick_chunks(&mut self, chunks: Vec<(i32, i32)>) {
        if !self.tool_at_work() && (self.sel_box.is_some() || self.sel_entity.is_some()) {
            self.clear_selection();
        }
        self.selected = chunks;
    }

    /// The box whose chunks Open Chunks opens: the one selected, once it is whole. (Not a huge one: each
    /// chunk is a tab.)
    fn box_to_open(&self) -> Option<([i32; 3], [i32; 3])> {
        let across = |lo: i32, hi: i32| i64::from(hi.div_euclid(16) - lo.div_euclid(16)) + 1;
        self.whole_box().filter(|(lo, hi)| across(lo[0], hi[0]) * across(lo[2], hi[2]) <= OPEN_MOST)
    }

    /// The chunk the selected mob is in (a rider's: the one its mount is saved in, and the rider with it).
    fn mob_chunk(&self) -> Option<(i32, i32)> {
        let (at, _) = crate::explorer_ui::saved_at(self.sel_entity.as_ref()?)?;
        Some(((at[0].floor() as i32).div_euclid(16), (at[2].floor() as i32).div_euclid(16)))
    }

    /// The chunks Open Chunks opens: the ones picked. In 3D with none picked, those the box selected
    /// covers, or the selected mob's. (And the box's while a tool at work there has it, for the ones picked
    /// are not marked then.)
    pub fn chunks_to_open(&self) -> Vec<(i32, i32)> {
        let none = self.selected.is_empty();
        match self.box_to_open().filter(|_| self.in_3d() && (none || !self.marks_chunks())) {
            Some((lo, hi)) => crate::workspace::box_chunks(lo, hi),
            None if none && self.in_3d() => self.mob_chunk().into_iter().collect(),
            None => self.selected.clone(),
        }
    }

    /// Whether Open Chunks has any to open (asked every frame: it lists none).
    pub fn can_open_chunks(&self) -> bool {
        !self.selected.is_empty() || self.in_3d() && (self.box_to_open().is_some() || self.mob_chunk().is_some())
    }

    /// Whether the Biome tool is in hand.
    pub fn biome_tool(&self) -> bool {
        self.box_mode && self.box_tool == BoxTool::Biome
    }

    /// A box as the tool in hand takes it: inside the world's heights, and for a biome in the
    /// game's whole cells of 4 x 4 x 4 blocks (every height when it is set so, or when the world
    /// keeps one biome for a whole column).
    pub fn fitted(&self, (lo, hi): ([i32; 3], [i32; 3])) -> ([i32; 3], [i32; 3]) {
        let (bottom, top) = self.heights;
        let (mut lo, mut hi) = if self.biome_tool() { crate::edit::tools::whole_cells(lo, hi) } else { (lo, hi) };
        if self.biome_tool() && self.biome.every_height() {
            (lo[1], hi[1]) = (bottom, top);
        }
        lo[1] = lo[1].clamp(bottom, top);
        hi[1] = hi[1].clamp(bottom, top);
        (lo, hi)
    }

    /// The box selected, once it is whole (not while its corners or height are being set).
    pub fn whole_box(&self) -> Option<([i32; 3], [i32; 3])> {
        self.sel_box.filter(|_| self.box_anchor.is_none() && self.box_floor.is_none())
    }

    /// A box half made is let go: the one there was before it comes back.
    fn drop_half_box(&mut self) {
        let half = self.box_anchor.take().is_some() | self.box_floor.take().is_some();
        if half {
            self.sel_box = self.box_before.take();
        }
    }

    /// Makes one block all that is put in.
    pub fn choose_block(&mut self, state: mctk_java::BlockState) {
        self.used_block(&state.name);
        self.block_palette = vec![state];
    }

    /// Adds a block to the ones put in, mixed evenly (one that is in already is mixed in twice as
    /// often).
    pub fn mix_block(&mut self, state: mctk_java::BlockState) {
        self.used_block(&state.name);
        self.block_palette.push(state);
    }

    /// Takes a block out of the ones put in; the last one stays, so there is always something to
    /// put in.
    pub fn unmix_block(&mut self, i: usize) {
        if self.block_palette.len() > 1 && i < self.block_palette.len() {
            self.block_palette.remove(i);
        }
    }

    /// Keeps a block among the ones used lately. (One that is there already keeps its place: the
    /// row it is clicked in does not move under the pointer.)
    pub fn used_block(&mut self, id: &str) {
        if !id.ends_with(":air") && !self.recent_blocks.iter().any(|r| r == id) {
            self.recent_blocks.insert(0, id.to_string());
            self.recent_blocks.truncate(24);
        }
    }

    /// Whether Esc was pressed for the tool in hand: not by someone typing, nor to leave a text
    /// field or a menu.
    fn cancelled(&self, ui: &Ui) -> bool {
        !self.esc_taken && crate::keys::pressed(ui.ctx(), Cmd::Cancel) && !ui.ctx().wants_keyboard_input()
    }

    /// What the pointer is on in the blocks' views (a mob before the block behind it), for the
    /// right-click menu.
    pub fn pointed(&self) -> Option<MenuTarget> {
        // (The game rules' boxes are for picking then: a menu would select a block unseen.)
        if self.rules_on {
            return None;
        }
        if let Some(e) = &self.hover_entity {
            let l = e.get("Pos").and_then(mctk_nbt::Tag::as_list)?;
            let n = |i: usize| l.get(i).and_then(mctk_nbt::Tag::as_f64);
            return Some(MenuTarget::Entity(e.clone(), [n(0)?, n(1)?, n(2)?]));
        }
        let h = self.picked?;
        let id = self.gpu.as_ref()?.block_at(h.x, h.y, h.z)?;
        let full = world::block_name(id)?;
        let name = full.split(['#', '@']).next().unwrap_or(&full).to_string();
        let props = world::block_props(id).map(|p| p.to_string()).unwrap_or_default();
        Some(MenuTarget::Block([h.x, h.y, h.z], name, props))
    }

    /// What the block at a place holds in its block entity, as the 3D view has it (`None` where
    /// the block has none or is not loaded).
    pub fn block_entity_at(&self, p: [i32; 3]) -> Option<std::sync::Arc<mctk_nbt::Tag>> {
        self.gpu.as_ref()?.block_entity_at(p[0], p[1], p[2])
    }

    /// The block at a place, with its properties, as the 3D view has it (`None` for air or where
    /// it is not loaded).
    pub fn block_state_at(&self, p: [i32; 3]) -> Option<mctk_java::BlockState> {
        let id = self.gpu.as_ref()?.block_at(p[0], p[1], p[2])?;
        let full = world::block_name(id)?;
        let name = full.split(['#', '@']).next()?.to_string();
        if name.ends_with("air") {
            return None;
        }
        let recorded = world::block_props(id).map(|p| p.to_string()).unwrap_or_default();
        let mut s = mctk_java::BlockState::new(if name.contains(':') { name.clone() } else { format!("minecraft:{name}") });
        for (k, v) in crate::edit::states::full_properties(&name, &recorded) {
            s = s.with(&k, &v);
        }
        Some(s)
    }

    /// The block at a place, as the 3D view has it (`None` where it is not loaded).
    pub fn block_name_at(&self, p: [i32; 3]) -> Option<String> {
        let id = self.gpu.as_ref()?.block_at(p[0], p[1], p[2])?;
        Some(world::block_name(id).map(|n| pretty(n.split(['#', '@']).next().unwrap_or(&n))).unwrap_or_else(|| t!("map_view.air").into()))
    }

    /// Search's Find, under the Locate bar: a name, what to look for, how far from the camera,
    /// then the matches nearest first (a click goes there and selects it). Gives the rect drawn.
    fn find_panel(&mut self, ui: &mut Ui, at: Pos2, width: f32, ks: f32) -> Rect {
        use std::sync::atomic::Ordering;
        let running = self.find.job.is_some();
        if let Some(r) = self.find.job.as_ref().and_then(Job::take) {
            self.find.job = None;
            match r {
                Ok(found) => {
                    self.find.note = Some(match found.len() {
                        0 => t!("map_view.nothing_found_in_range").into(),
                        n if n >= 500 => t!("map_view.the_nearest_500_shown").into(),
                        1 => t!("map_view.1_found").into(),
                        n => t!("map_view.found", n = n),
                    });
                    self.find.results = found;
                }
                Err(e) => self.find.note = Some(e),
            }
        } else if running {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let bg = ui.painter().add(egui::Shape::Noop);
        let pad = 10.0 * ks;
        let inner = Rect::from_min_size(at + vec2(pad, pad), vec2(width - 2.0 * pad, 2000.0));
        let mut start = std::mem::take(&mut self.find.start_soon);
        let mut goto: Option<crate::gpu_world::Found> = None;
        let used = ui
            .scope_builder(UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                ui.style_mut().override_font_id = Some(theme::regular(14.0 * ks));
                ui.spacing_mut().item_spacing = vec2(6.0 * ks, 6.0 * ks);
                ui.spacing_mut().interact_size.y = 24.0 * ks;
                // What to find, from the one list of blocks and mobs (a mob is found by its spawn
                // egg), and the button that finds it, on one row.
                let row_h = 26.0 * ks;
                let mut picked = None;
                ui.horizontal(|ui| {
                    let find_w = 70.0 * ks;
                    let (r, pick) = ui.allocate_exact_size(vec2((ui.available_width() - find_w - ui.spacing().item_spacing.x).max(60.0 * ks), row_h), Sense::click());
                    ui.painter().rect_filled(r, theme::radius(4), if pick.hovered() { theme::button_hover() } else { theme::button() });
                    let icon = Rect::from_center_size(pos2(r.left() + 15.0 * ks, r.center().y), Vec2::splat(18.0 * ks));
                    let (label, color) = if self.find.query.is_empty() {
                        (t!("map_view.block_or_mob").to_string(), theme::text_muted())
                    } else {
                        let id = self.find.query.as_str();
                        crate::icons::item_icon(ui.painter(), icon, id, Color32::WHITE);
                        (crate::item_picker::display_name(id.strip_suffix("_spawn_egg").unwrap_or(id)), theme::text())
                    };
                    let font = theme::regular(13.5 * ks);
                    let label = crate::widgets::elide(ui, &label, &font, r.width() - 32.0 * ks);
                    ui.painter().text(pos2(r.left() + 30.0 * ks, r.center().y), Align2::LEFT_CENTER, label, font, color);
                    let pick = pick.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("map_view.pick_a_block_or_a_mob_to_find"));
                    let current = match self.find.query.strip_suffix("_spawn_egg") {
                        Some(mob) => format!("mob:{mob}"),
                        None => self.find.query.clone(),
                    };
                    crate::ctx_menu::dropdown(ui, &pick, |ui, _| {
                        picked = crate::item_picker::show_placeable(ui, &current);
                    });
                    // (The panel stays open while its list is.)
                    self.find.typing = crate::ctx_menu::is_open_for(ui.ctx(), &pick);
                    if running {
                        if ui.add_sized([find_w, row_h], egui::Button::new(t!("map_view.stop"))).clicked() {
                            self.find.stop.store(true, Ordering::Relaxed);
                        }
                    } else if ui.add_enabled(!self.find.query.trim().is_empty(), egui::Button::new(t!("common.find")).min_size(vec2(find_w, row_h))).clicked() {
                        start = true;
                    }
                });
                if let Some(key) = picked {
                    // A mob's pick is marked; it is found by its spawn egg.
                    self.find.query = match key.strip_prefix("mob:") {
                        Some(mob) => format!("{mob}_spawn_egg"),
                        None => key,
                    };
                    start = true;
                }
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(t!("map_view.within")).color(theme::text_muted()));
                    ui.add(egui::DragValue::new(&mut self.find.radius).range(16.0..=512.0).speed(2.0).suffix(t!("map_view.blocks")))
                        .on_hover_text(t!("map_view.how_far_from_the_camera_to_look_16_to_512"));
                });
                // (How far it is, and then what came of it, on a row of its own: the docked panel is too narrow
                // for it beside the distance.)
                let note = self.find.note.as_ref().map(|n| egui::RichText::new(n).color(theme::text_dim()));
                if running {
                    let total = self.find.total.load(Ordering::Relaxed).max(1);
                    let done = self.find.done.load(Ordering::Relaxed);
                    ui.add(egui::ProgressBar::new(done as f32 / total as f32).desired_width(ui.available_width()).text(t!("map_view.of_chunks", done = done, total = total)));
                } else if self.find.results.is_empty() {
                    if let Some(note) = note {
                        ui.label(note);
                    }
                } else {
                    ui.horizontal(|ui| {
                        if let Some(note) = note {
                            ui.label(note);
                        }
                        if ui.small_button(t!("common.clear")).clicked() {
                            self.find.results.clear();
                            self.find.note = None;
                        }
                    });
                }
                if !self.find.results.is_empty() {
                    egui::ScrollArea::vertical().max_height(220.0 * ks).auto_shrink([false, true]).show(ui, |ui| {
                        for f in &self.find.results {
                            let mut text = egui::text::LayoutJob::default();
                            let font = theme::regular(14.0 * ks);
                            text.append(&f.name, 0.0, egui::TextFormat::simple(font.clone(), theme::text()));
                            let at = format!("   {} {} {}   {:.0} m", f.pos[0].floor(), f.pos[1].floor(), f.pos[2].floor(), f.dist);
                            text.append(&at, 0.0, egui::TextFormat::simple(font, theme::text_muted()));
                            let mut r = ui.add(egui::Button::new(text).frame(false).wrap_mode(egui::TextWrapMode::Truncate)).on_hover_cursor(egui::CursorIcon::PointingHand);
                            // (Prune only goes there.)
                            if self.task != Task::Prune {
                                r = r.on_hover_text(if f.entity.is_some() { t!("map_view.go_to_it_and_select_it") } else { t!("map_view.go_to_it_and_select_the_block") });
                            }
                            if r.clicked() {
                                goto = Some(f.clone());
                            }
                        }
                    });
                }
            })
            .response
            .rect;
        let rect = Rect::from_min_max(at, pos2(at.x + width, used.bottom() + pad));
        ui.painter().set(bg, egui::Shape::rect_filled(rect, theme::radius(5), theme::deep()));
        if start {
            self.start_find(ui.ctx());
        }
        if let Some(f) = goto {
            self.go_to_found(&f);
        }
        rect
    }

    /// Starts Find around the camera (in 3D: the place it looks at; on the flat map: the middle,
    /// counting only the distance across).
    fn start_find(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        if self.find.query.trim().is_empty() {
            return;
        }
        if let Some(_old) = self.find.job.take() {
            self.find.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let center = match self.camera {
            Some(c) => c.target,
            None => [self.center.x, f32::NAN, self.center.y],
        };
        let (done, total, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        self.find.done = done.clone();
        self.find.total = total.clone();
        self.find.stop = stop.clone();
        self.find.results.clear();
        self.find.note = None;
        let (path, edition, dim, edits) = (self.path.clone(), self.edition, self.dimension.clone(), self.edits.clone());
        // A spawn egg finds its mob; anything else the block (exactly that one).
        let id = self.find.query.clone();
        let (query, mobs) = match id.strip_suffix("_spawn_egg") {
            Some(mob) => (mob.to_string(), true),
            None => (id.clone(), false),
        };
        let query = if query.contains(':') { query } else { format!("minecraft:{query}") };
        let radius = self.find.radius;
        self.find.job = Some(Job::spawn(t!("map_view.finding"), ctx, move || {
            crate::gpu_world::search(&path, edition, &dim, &edits, center, radius, &query, !mobs, mobs, &done, &total, &stop)
        }));
    }

    /// A player was turned: their chunk is read again so the map shows it.
    pub fn player_turned(&mut self, at: [f64; 3]) {
        if let Some(g) = &mut self.gpu {
            g.refresh_chunks(&[((at[0] / 16.0).floor() as i32, (at[2] / 16.0).floor() as i32)]);
        }
    }

    /// "Locate in Explorer": the free camera, a few blocks from `at` (in `dimension`, when that is
    /// known) and looking down at it. Leaving Free Cam goes back to the view there was.
    pub fn locate(&mut self, dimension: Option<&str>, at: [f64; 3]) {
        self.set_task(Task::FreeCam);
        self.forget_places();
        // (Players' files say it with or without the game's own prefix; the map, the tools and the tabs go by the whole name.)
        let dimension = dimension.map(|d| if d.contains(':') { d.to_string() } else { format!("minecraft:{d}") });
        if let Some(d) = dimension.filter(|d| *d != self.dimension) {
            self.turn_to(d);
        }
        self.center = vec2(at[0] as f32, at[2] as f32);
        self.momentum = Vec2::ZERO;
        self.pending_zoom = 0.0;
        self.zoom_anchor = None;
        self.homing = false;
        self.home_step = None;
        // (Not fitted to the whole map when its picture arrives: this is where it is to be.)
        self.fitted = true;
        self.zoom = TOP_MAX;
        // Tilted, looking down at it from a little above (a body's middle: a block over its feet).
        self.tilt = 1.0;
        self.lens = 1.0;
        self.lift = 0.0;
        self.pitch_hand = Some(30f32.to_radians());
        self.look_y = Some(at[1] as f32 + 1.0);
        self.locating = Some(7.0);
    }

    /// Goes to something Find found and selects it (a block as a one-block box; a mob as the
    /// selected mob).
    fn go_to_found(&mut self, f: &crate::gpu_world::Found) {
        let block = f.entity.is_none();
        let half = if block { 0.5 } else { 0.0 };
        let prune = self.task == Task::Prune;
        self.forget_places();
        if self.in_3d() || prune {
            self.center = vec2(f.pos[0] as f32 + half, f.pos[2] as f32 + half);
            self.momentum = Vec2::ZERO;
            self.pending_zoom = 0.0;
            if self.noclip {
                self.look_y = Some(f.pos[1] as f32 + half);
            }
            if prune {
                self.zoom = self.zoom.max(4.0);
            }
        } else {
            // (What is selected shows in 3D only: into 3D right by it, wherever it is under the land. It looks a block over
            // what is given it.)
            let half = f64::from(half);
            self.locate(None, [f.pos[0] + half, f.pos[1] - half, f.pos[2] + half]);
        }
        // (Prune only shows the place: what is picked there are its shapes, one of which may be half drawn.)
        if prune {
            return;
        }
        // (With what was selected before goes a move of it, or a rider being picked for it.)
        self.clear_selection();
        match &f.entity {
            Some(e) => self.sel_entity = Some(e.clone()),
            None => {
                let p = [f.pos[0] as i32, f.pos[1] as i32, f.pos[2] as i32];
                self.take_over((p, p));
                self.box_changed();
            }
        }
    }

    /// For development: folds out a control (0 search, 1 view options, 2 dimension), pinned.
    pub fn dev_fold(&mut self, which: u8) {
        self.fold = Some((which, true));
    }

    /// For development: Search folded out, finding `query` (blocks and mobs).
    pub fn dev_find(&mut self, query: &str) {
        self.fold = Some((0, true));
        self.find.query = query.to_string();
        self.find.start_soon = true;
    }

    /// Whether a panel folded out of the docked buttons lies over a place (the settings under it are drawn before it).
    pub fn folded_over(&self, p: Pos2) -> bool {
        self.dock.is_some() && self.fold.is_some() && self.fold_panel.is_some_and(|r| r.contains(p))
    }

    /// Whether the tools are at work in another dimension than the one shown.
    pub fn elsewhere(&self) -> bool {
        self.shown.as_ref().is_some_and(|d| *d != self.dimension)
    }

    /// An icon on the view that folds out its panel: hovering opens it, and it folds back once
    /// the pointer leaves the icon and the panel (not while its text box is typed in). Gives
    /// whether it is open. The caller paints the icon on top. (Pinned open only for development.)
    fn fold_button(&mut self, ui: &Ui, which: u8, icon: Rect, tip: &str, ks: f32) -> bool {
        // Only hovered: it just shows its panel, so there is nothing to click.
        let resp = ui.interact(icon, ui.id().with(("fold", which)), Sense::hover()).on_hover_text(tip);
        let mine = |f: Option<(u8, bool)>| f.is_some_and(|(w, _)| w == which);
        if resp.hovered() && !self.fold.is_some_and(|(_, pinned)| pinned) && !mine(self.fold) {
            self.fold = Some((which, false));
            self.fold_panel = None;
        }
        if let Some((w, pinned)) = self.fold {
            if w == which {
                let pointer = ui.input(|i| i.pointer.hover_pos());
                let near = pointer.is_some_and(|p| icon.expand(8.0 * ks).contains(p) || self.fold_panel.is_some_and(|r| r.expand(12.0 * ks).contains(p)));
                let esc = crate::keys::pressed(ui.ctx(), Cmd::Cancel);
                // (Not while typing in it: the pointer may wander off.)
                let typing = which == 0 && self.find.typing;
                if (!pinned && !near && pointer.is_some() && !typing) || (pinned && esc) {
                    self.fold = None;
                }
            }
        }
        let open = mine(self.fold);
        ui.painter().rect_filled(icon, theme::radius(5), if open || resp.hovered() { theme::button_hover() } else { theme::deep() });
        if open {
            ui.painter().rect_stroke(icon, theme::radius(5), Stroke::new(1.2_f32 * ks, theme::accent()), StrokeKind::Inside);
        }
        open
    }

    /// The paste preview in 3D: the copy's blocks, see-through, where a click would put them;
    /// sent again only when that changes, and taken away when pasting stops (or the view leaves 3D).
    fn sync_ghost(&mut self) {
        use std::hash::{Hash, Hasher};
        // What is shown: the copy being placed, or the brush's shape (filled with its block;
        // red glass where it erases).
        let paste = match (&self.paste, &self.clipboard) {
            (Some(p), Some(c)) => p.at.map(|at| (at, p.place, c)),
            _ => None,
        };
        let brush = match (&self.brush, self.brush_at, paste.is_none()) {
            (Some(b), Some(at), true) => Some((b.clone(), at)),
            _ => None,
        };
        // A block being moved: the block itself, where it would go (the real one stays until it is
        // put down).
        let single = match self.moving.as_ref() {
            Some(MoveMode { what: MoveWhat::Block(from), at: Some(at), .. }) => self.block_state_at(*from).map(|s| (*at, s)),
            _ => None,
        }
        // Or the block about to be placed.
        .or_else(|| match self.place.as_ref() {
            Some(m) if m.kind() == PlaceKind::Block && m.at.is_some() => m.at.map(|at| (at, m.block())),
            _ => None,
        });
        let key = if self.camera.is_none() || !self.in_3d() {
            None
        } else if let Some((at, place, c)) = &paste {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (0u8, at, place.turns, place.mirror, c.blocks.as_ptr() as usize, c.size).hash(&mut h);
            Some(h.finish())
        } else if let Some((b, at)) = &brush {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (1u8, at, b.radius, b.sphere, self.block_palette.iter().map(|s| s.to_string()).collect::<Vec<_>>(), b.only).hash(&mut h);
            Some(h.finish())
        } else if let Some((at, s)) = &single {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (2u8, at, s.to_string()).hash(&mut h);
            Some(h.finish())
        } else {
            None
        };
        let Some(g) = self.gpu.as_mut().filter(|g| g.ghost != key) else { return };
        let chunks = match (key, paste, brush) {
            (None, ..) => Vec::new(),
            (Some(_), None, None) => match &single {
                Some((at, s)) => {
                    let clip = crate::edit::tools::Clipboard { size: [1, 1, 1], palette: vec![mctk_java::BlockState::air(), s.clone()], blocks: vec![1], ..Default::default() };
                    crate::gpu_world::ghost_chunks(&clip, *at, Default::default())
                }
                None => Vec::new(),
            },
            (Some(_), Some((at, place, c)), _) => crate::gpu_world::ghost_chunks(c, at, place),
            (Some(_), None, Some((b, at))) => {
                let shape = crate::edit::tools::brush_shape(at, b.radius, b.sphere, &self.block_palette, b.only == crate::edit::tools::BrushOnly::TerrainBelow);
                let r = b.radius.max(0);
                crate::gpu_world::ghost_chunks(&shape, [at[0] - r, at[1] - r, at[2] - r], Default::default())
            }
        };
        g.set_ghost(key, chunks);
    }

    /// The biome of the map's picture at a block column (None where it is not drawn yet).
    pub fn image_biome(&self, x: i32, z: i32) -> Option<String> {
        let (img, _) = self.image.as_ref()?;
        crate::atlas::biome_at(img, x, z)
    }

    /// The block the 3D camera is in, if the view is in 3D.
    pub fn eye_block(&self) -> Option<[i32; 3]> {
        let (eye, ..) = self.camera.as_ref()?.basis();
        Some([eye[0].floor() as i32, eye[1].floor() as i32, eye[2].floor() as i32])
    }

    /// The height of the ground in each column of a chunk on the flat map (row by row), if the map has drawn it.
    pub fn chunk_surface(&self, cx: i32, cz: i32) -> Option<Vec<i32>> {
        let (img, _) = self.image.as_ref()?;
        if cx < img.min_x || cz < img.min_z {
            return None;
        }
        let (gx, gz) = ((cx - img.min_x) as usize * 16, (cz - img.min_z) as usize * 16);
        if gx + 16 > img.width || gz + 16 > img.height {
            return None;
        }
        let at = |i: usize| (gz + i / 16) * img.width + gx + i % 16;
        // (Still to be drawn: every height would be 0.)
        if self.drawing && (0..256).all(|i| img.blocks[at(i)] == 0) {
            return None;
        }
        Some((0..256).map(|i| i32::from(img.ground[at(i)])).collect())
    }

    /// The biomes of a chunk the picture does not have changed: those it had are forgotten, and what they are now is read when
    /// it is in the picture (see `to_read`).
    pub fn biomes_unread(&mut self, cx: i32, cz: i32) {
        self.painted.remove(&(cx, cz));
        self.unread.insert((cx, cz));
    }

    /// The chunks in the picture whose biomes are to be read (a few at a time).
    pub fn to_read(&mut self) -> Vec<(i32, i32)> {
        let Some((img, _)) = self.image.as_ref().filter(|_| !self.drawing && !self.unread.is_empty()) else { return Vec::new() };
        let picture = img.extent();
        let there: Vec<(i32, i32)> = self.unread.iter().copied().filter(|c| picture.holds(c.0, c.1)).take(4).collect();
        there.iter().for_each(|c| _ = self.unread.remove(c));
        there
    }

    /// Puts the biomes now in a chunk (a name for each column, row by row) into the flat map, so its Biomes view shows them.
    pub fn put_chunk_biomes(&mut self, cx: i32, cz: i32, names: &[Option<String>]) {
        let ids: Vec<u16> = names.iter().map(|n| n.as_deref().map_or(0, world::map_biome)).collect();
        // (A picture the next one is being made from stays as it is: that one gets them too.)
        if let Some(img) = self.image.as_mut().and_then(|(img, _)| Arc::get_mut(img)) {
            img.put_biomes(cx, cz, &ids);
        }
        self.biomes.chunk_in(cx, cz, Instant::now());
        self.painted.insert((cx, cz), ids);
    }

    /// After the editing tools (or undo) changed chunks in memory: the 3D view draws them again
    /// as they are now.
    pub fn edits_changed(&mut self, chunks: &[(i32, i32)]) {
        if let Some(g) = &mut self.gpu {
            g.refresh_chunks(chunks);
        }
    }

    /// Drops the picture and stops any render in flight, so the next frame starts a new one.
    fn invalidate(&mut self) {
        // (Both stop once they are let go of.)
        self.progress = None;
        self.whole = None;
        self.drop_picture();
        self.terrain.clear();
        self.biomes.clear();
        self.painted.clear();
        // (The next picture is of the save: the biomes painted since then are read once it is there.)
        self.unread = self.edits.read().map(|layer| layer.biomes.iter().filter(|(d, ..)| *d == self.dimension).map(|(_, x, z)| (*x, *z)).collect()).unwrap_or_default();
        self.palette = Default::default();
        self.street = Street::default();
        self.gpu = None;
        self.job = None;
        self.error = None;
    }

    /// Lets go of the picture, whether or not all of it was drawn.
    fn drop_picture(&mut self) {
        if let Some((img, _)) = self.image.take() {
            drop_elsewhere(img);
        }
        if !self.arriving.is_empty() {
            drop_elsewhere(std::mem::take(&mut self.arriving));
        }
        self.drawing = false;
    }

    /// Draws the map as `progress` says, on threads of their own.
    fn render(&self, ctx: &egui::Context, progress: MapProgress) -> (world::Wanted, Job<()>) {
        let (path, edition, dimension) = (self.path.clone(), self.edition, self.dimension.clone());
        let (min_y, max_y) = self.applied_slicer.map_or((i32::MIN, None), |(lo, hi)| (lo, Some(hi)));
        let progress = world::Wanted(Arc::new(progress));
        let shared = Arc::clone(&progress.0);
        let job = Job::spawn(t!("map_view.rendering_map_2"), ctx, move || world::render_map_with(&path, edition, &dimension, max_y, min_y, &shared));
        (progress, job)
    }

    /// The box the chunks of this dimension are in, once known.
    fn world_extent(&self) -> Option<world::Extent> {
        *self.progress.as_ref()?.world.lock().ok()?
    }

    /// The chunk to draw the picture of a world too large for one around next: that under the view, once it is near a side
    /// of the picture that the world goes on beyond.
    fn moves_on(&mut self, ctx: &egui::Context, view: Vec2) -> Option<(i32, i32)> {
        let at = chunk_at(self.center);
        let near = || -> Option<bool> {
            let picture = (*self.progress.as_ref()?.picture.lock().ok()?)?;
            let world = self.world_extent()?;
            // Near enough that the view would soon see past it. (One still being drawn is not left till the view is outside of
            // it. The next one has more room than this on every side.)
            let room = if self.drawing { 0 } else { ((view.max_elem() / self.zoom / 32.0) as i32 + 16).clamp(48, 96) };
            let near = |at: i32, lo: i32, hi: i32, first: i32, last: i32| (lo > first && at - lo < room) || (hi < last && hi - at < room);
            let near = near(at.0, picture.min_x, picture.max_x, world.min_x, world.max_x) || near(at.1, picture.min_z, picture.max_z, world.min_z, world.max_z);
            Some(near && world.picture(at) != picture)
        };
        // Only once it has been there a moment, zoomed in far enough for the blocks to matter: zooming out about the pointer
        // swings the view across the world, and drawing the picture again at each swing made the map jump.
        if !self.fitted || self.zoom < 0.25 || self.pending_zoom != 0.0 || self.error.is_some() || near() != Some(true) {
            self.near_side = None;
            return None;
        }
        let since = *self.near_side.get_or_insert_with(Instant::now);
        let left = Duration::from_millis(150).saturating_sub(since.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return None;
        }
        self.near_side = None;
        Some(at)
    }

    /// Puts up the picture a render has begun. What was made of the one before stays, where the new one is the same.
    fn put_up(&mut self, mut img: MapImage) {
        let (picture, now) = (img.extent(), Instant::now());
        self.arriving.retain(|c| picture.holds(c.0, c.1));
        let (old, mut sheets) = self.image.take().unzip();
        if let Some(old) = old {
            drop_elsewhere(old);
        }
        if let Some(sheets) = &mut sheets {
            sheets.moved(&pixels(&img));
        }
        self.terrain.moved();
        self.biomes.moved();
        for (&(cx, cz), ids) in &self.painted {
            img.put_biomes(cx, cz, ids);
            self.biomes.chunk_in(cx, cz, now);
        }
        self.street = Street::default();
        self.image = Some((Arc::new(img), sheets.unwrap_or_default()));
    }

    /// While a render runs, puts the chunks it has done into the picture, so the map fills in instead of appearing all at
    /// once: as many as there is time for in the frame, and no more of the picture sent to the graphics card than goes in
    /// one. (Drawn from the disk cache or after a slow frame, thousands wait at once: together they took a fifth of a
    /// second.) The render has ended only when the last of them is in. A picture that is not `seen` is not sent.
    fn stream(&mut self, ctx: &egui::Context, time: &FrameTime, seen: bool) {
        let Some(p) = &self.progress else {
            self.drawing = false;
            return;
        };
        // What the view is over is drawn first.
        if self.fitted {
            *p.focus.lock().expect("map focus") = Some(chunk_at(self.center));
        }
        let soon = Duration::from_millis(30);
        let ended = self.job.is_none();
        self.arriving.extend(std::mem::take(&mut *p.fresh.lock().expect("map tiles")));
        if self.awaited {
            // (The one there was stays up till then.)
            let Some(img) = p.blank.lock().expect("map picture").take() else {
                self.drawing = !ended;
                ctx.request_repaint_after(soon);
                return;
            };
            self.awaited = false;
            self.put_up(img);
        }
        let Some((img, sheets)) = &mut self.image else { return };
        let Some(img) = Arc::get_mut(img) else { return };
        let (now, picture) = (Instant::now(), img.extent());
        let mut put = 0;
        while let Some((cx, cz, painted)) = self.arriving.pop_front() {
            img.put(cx, cz, &painted);
            if let Some(ids) = self.painted.get(&(cx, cz)) {
                img.put_biomes(cx, cz, ids);
            }
            // (Where it meets the chunks south and east of it, those are lit again.)
            let size = |c: i32, last: i32| if c < last { 17 } else { 16 };
            sheets.changed((cx * 16, cz * 16), (size(cx, picture.max_x), size(cz, picture.max_z)), now);
            self.terrain.chunk_in(cx, cz, now);
            self.biomes.chunk_in(cx, cz, now);
            put += 1;
            if put % 32 == 0 && time.began.elapsed() >= time.chunks {
                break;
            }
        }
        let more = !self.arriving.is_empty();
        let left = seen.then(|| sheets.send(ctx, &pixels(img), self.center, ended && !more, time)).flatten();
        if more || left.is_some() && ended {
            ctx.request_repaint();
        } else if !ended {
            ctx.request_repaint_after(soon);
        } else {
            self.drawing = false;
            self.street = Street::default();
        }
    }

    /// "Rendering Map" card with a progress bar, drawn while the picture is being made.
    fn loading_card(&self, ui: &mut Ui, area: Rect) {
        let card = vec2(420.0f32.min(area.width() - 24.0).max(200.0), 120.0);
        let rect = Rect::from_center_size(area.center(), card);
        let (fraction, done, total) = self.progress.as_ref().map_or((None, 0, 0), |p| {
            (
                p.fraction(),
                p.done.load(Ordering::Relaxed),
                p.total.load(Ordering::Relaxed),
            )
        });
        let elapsed = self.started.map_or(0.0, |s| s.elapsed().as_secs_f32());
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            widgets::card(ui, 19, |ui| {
                ui.set_width(card.x - 40.0);
                ui.vertical_centered(|ui| {
                    let (headline, detail) = match fraction {
                        Some(_) => (
                            t!("map_view.rendering_map").to_string(),
                            t!("map_view.of_chunks_s", done = done, total = total, elapsed = format!("{elapsed:.0}")),
                        ),
                        None => (
                            t!("map_view.reading_world").to_string(),
                            t!("map_view.scanning_chunks_s", elapsed = format!("{elapsed:.0}")),
                        ),
                    };
                    ui.label(RichText::new(headline).size(16.0).color(theme::text()));
                    ui.add_space(8.0);
                    // Until the chunk count is known, a bar that keeps filling to show activity.
                    let shown = fraction.unwrap_or_else(|| (elapsed * 0.6).fract());
                    widgets::progress_bar(ui, shown, card.x - 40.0);
                    ui.add_space(8.0);
                    ui.label(RichText::new(detail).size(13.0).color(theme::text_muted()));
                });
            });
        });
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }

    /// Draws the map and handles pan/zoom. `primary_pans` is false while a drawing tool
    /// owns the left button (the right or middle button still pans).
    pub fn show_map(&mut self, ui: &mut Ui, primary_pans: bool) -> MapFrame {
        crate::lap!("show_map");
        let ctx = ui.ctx().clone();
        // (Tilted into 3D the map is not seen, once the blocks are in, but for the Overview: the view flies there. Where the
        // picture moves on with it, in a world too large for one, half a second of frames took 8 ms each.)
        let over_blocks = self.tilt > 0.0 && self.blocks_settled && self.camera.is_some() && self.gpu.is_some();
        let seen = !over_blocks || self.overview;
        let mut time = FrameTime::start(!over_blocks);
        if let Some(r) = self.job.as_ref().and_then(Job::take) {
            self.job = None;
            self.error = r.err();
            if self.error.is_some() {
                self.drop_picture();
            }
        }
        if self.drawing {
            crate::lap!("stream");
            self.stream(&ctx, &time, seen);
        }
        // What came while it was not seen. (While the next picture is still to come, this one is the one that shows.)
        if let (true, Some((img, sheets))) = (seen && (!self.drawing || self.awaited), &mut self.image) {
            if sheets.unsent() && sheets.send(&ctx, &pixels(img), self.center, true, &time).is_some() {
                ctx.request_repaint();
            }
        }
        let around = self.moves_on(&ctx, ui.available_size_before_wrap());
        if around.is_some() || self.image.is_none() && !self.drawing && self.error.is_none() {
            let (progress, job) = self.render(&ctx, MapProgress {
                // (Drawn again after a change, around where the view is.)
                around: self.fitted.then(|| chunk_at(self.center)),
                have: std::sync::Mutex::new(self.image.as_ref().map(|(img, _)| Arc::clone(img))),
                ..Default::default()
            });
            (self.progress, self.job) = (Some(progress), Some(job));
            (self.drawing, self.awaited) = (true, true);
            self.started = Some(Instant::now());
            // (The frames after the next are asked for by `stream`: with none, what is drawn showed only at the end, or once
            // the mouse moved.)
            ctx.request_repaint();
        }
        // The rest of a world too large for one picture, as soon as it is known to be. (It waits till the picture is drawn.)
        let picture = self.progress.as_ref().and_then(|p| *p.picture.lock().expect("map picture"));
        if self.whole.is_none() && self.error.is_none() && picture.is_some() && picture != self.world_extent() {
            self.whole = Some(Whole::new(self.render(&ctx, MapProgress { whole: true, ..Default::default() })));
        }
        if let Some(w) = &mut self.whole {
            crate::lap!("whole world");
            w.take(&ctx, self.center, &time);
        }

        self.info = None;
        let outer = ui.available_rect_before_wrap();
        // Drawn on the GPU, the 3D views read the world's blocks themselves and are there at
        // once; the software view needs the whole picture first. (It stays while that moves on with it, in a world too
        // large for one picture.)
        let can_3d = self.image.is_some() && (!self.drawing || self.camera.is_some() || crate::gpu_world::ready(&ctx).is_some());
        let in_3d = can_3d && (self.tilt > 0.0 || self.zoom >= ABOVE_FROM);
        // (Looking straight down it is the flat map's view, orthographic, with its rulers and pointer.)
        self.ruler = if in_3d && self.tilt > 0.0 { 0.0 } else { RULER };
        let rect = Rect::from_min_max(outer.min + vec2(self.ruler, self.ruler), outer.max);
        // All of the world in view to begin with. (Before anything below goes by the zoom: at the one from before, the
        // blocks of the 3D view were read in for a map that then showed the whole world.)
        if let (false, Some((img, _))) = (self.fitted, &self.image) {
            let (w, h) = (img.width as f32, img.height as f32);
            self.zoom = (rect.width() / w).min(rect.height() / h).clamp(MIN_ZOOM, 8.0);
            self.center = vec2(
                img.min_x as f32 * 16.0 + w / 2.0,
                img.min_z as f32 * 16.0 + h / 2.0,
            );
            self.fitted = true;
        }
        let mut response = ui.allocate_rect(outer, Sense::click_and_drag());
        // (A click on the map that closed a menu does nothing else: it would paint, paste or begin a new box.)
        if self.click_taken && response.clicked_by(egui::PointerButton::Primary) {
            response.flags.remove(egui::response::Flags::CLICKED);
        }
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, 0.0, theme::bg());
        // On the flat map the pointer is a crosshair, as on the Overview.
        if response.hovered() && self.ruler > 0.0 {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }

        // Zoomed in (and once the whole picture is drawn) the map is drawn in 3D: straight down
        // (the above view) or tilted (the street view).
        if self.task == Task::Prune {
            self.keep_flat();
        }
        if self.start_free && can_3d {
            self.start_free = false;
            self.set_free_camera(true, rect);
        } else if self.task == Task::FreeCam && !self.start_free && !self.noclip {
            // (Turned off from the view itself, as by going back to Top-down.)
            self.task = Task::Edit;
        }
        if let Some(d) = self.locating.filter(|_| self.noclip) {
            self.locating = None;
            // (At a full tilt the camera is this far off at a `dolly` of 1.)
            self.dolly = (d / (Camera::dist_for_zoom(rect, TOP_MAX) * 0.5)).max(self.min_dolly(rect));
        }
        if self.task != Task::FreeCam {
            self.locating = None;
        }
        // (Looking straight down, the blocks show over the flat map chunk by chunk: see `prune_blocks`.)
        let three_d = can_3d && (self.tilt > 0.0 || self.zoom >= ABOVE_FROM);
        let look = if three_d {
            Some(self.ease_look_y(&ctx))
        } else {
            // Kept while the 3D view waits for the map to be drawn again (the free camera's
            // height with it).
            if self.tilt <= 0.0 {
                self.look_y = None;
            }
            None
        };
        if !three_d {
            self.camera = None;
        }
        // How bright the sky's light is for the time of day chosen.
        let daylight = if three_d { self.daylight() } else { 1.0 };
        let (ticks, secs) = (if three_d { self.day_ticks() } else { 6000 }, crate::motion::clock(&ctx));
        // Drawing with wgpu, the 3D views are drawn on the GPU from the real blocks.
        // (Every tab reads the blocks in from `PRELOAD_FROM`, so the 3D view is ready by the time
        // it shows; the Prune tab also draws them over the flat map from there.)
        let preload = self.zoom >= PRELOAD_FROM && self.image.is_some() && self.tilt <= 0.0;
        if (three_d || preload) && crate::gpu_world::ready(&ctx).is_some() {
            let fits = self.gpu.as_ref().is_some_and(|w| w.is_for(&self.path, &self.dimension, self.applied_slicer));
            if !fits {
                self.gpu = Some(crate::gpu_world::World::new(self.path.clone(), self.edition, &self.dimension, self.applied_slicer, self.edits.clone()));
            }
        }

        // Tilted into 3D.
        let tilted = (self.image.is_some() && self.tilt > 0.0 && can_3d).then(|| self.clear_camera(&ctx, rect, look.unwrap_or(64.0)));
        let lie = self.plants_lie(&ctx);
        if let Some((img, sheets)) = &self.image {
            if let Some(cam) = tilted {
                self.camera = Some(cam);
                let clip = painter.with_clip_rect(rect);
                match self.gpu.as_mut() {
                    // On the GPU: the sky, then the chunks around the camera as real blocks.
                    Some(w) => {
                        if cam.pitch < 80f32.to_radians() {
                            crate::street_view::sky(&clip, &cam, daylight, ticks, &self.dimension, secs, self.sky_biome.as_deref());
                            // (The clouds drift.)
                            if !crate::motion::reduced() && (self.dimension == DIMS[0] || self.sky_biome.is_some()) {
                                crate::motion::go_on(&ctx, Duration::from_millis(100));
                            }
                        }
                        let began = Instant::now();
                        w.update(&ctx, (cam.target[0], cam.target[2]), self.render_distance);
                        #[cfg(debug_assertions)]
                        let mid = began.elapsed().as_secs_f32() * 1000.0;
                        w.update_lod((cam.target[0], cam.target[2]), self.render_distance);
                        #[cfg(debug_assertions)]
                        {
                            self.perf_raw = (mid, began.elapsed().as_secs_f32() * 1000.0 - mid);
                        }
                        self.perf_update_ms = self.perf_update_ms * 0.9 + began.elapsed().as_secs_f32() * 1000.0 * 0.1;
                        if crate::gpu_world::World::can_paint(&cam) {
                            clip.add(egui::Shape::Callback(w.paint(&cam, lie, crate::motion::clock(&ctx), self.full_bright, daylight)));
                        }
                        crate::motion::go_on(&ctx, Duration::from_millis(50));
                    }
                    None => self.street.draw(&ctx, &clip, img, &cam, lie),
                }
                #[cfg(debug_assertions)]
                {
                    self.dev_save_camera(&cam, look.unwrap_or(64.0));
                    self.perf_draw(&ctx, &clip, rect);
                }
            } else {
            let frame = MapFrame {
                rect,
                center: self.center,
                zoom: self.zoom,
                response: response.clone(),
                hover: None,
                street: false,
                yaw: self.map_yaw(),
            };
            // Far out the Biome Atlas, fading into the shaded terrain closer in.
            let atlas_w = ((ATLAS_END - self.zoom) / (ATLAS_END - ATLAS_FULL)).clamp(0.0, 1.0);
            let clip = painter.with_clip_rect(rect);
            // The picture itself underneath, for whatever the zoomed-out tiles have not reached yet.
            // (Not under the 3D view once it is fully in: where nothing is below the blocks â€” the
            // void, a sky island â€” the map's squares showed through.)
            // (While chunks are still coming in, it stays under them: no holes.)
            // (The Prune tab's map stays under its blocks, chunk by chunk: see `prune_blocks`.)
            let under_3d = look.is_some() && self.tilt > 0.0 && self.task != Task::Prune &&self.gpu.as_ref().is_some_and(|w| !w.unfinished());
            if let Some(w) = &self.whole {
                sheets::draw(&clip, &frame, w.each());
            }
            if !under_3d {
                sheets::draw(&clip, &frame, sheets.each());
            }
            // The shrink whose pixels come nearest to (and not under) one screen pixel.
            let nearest = |steps: &[usize]| steps.iter().copied().find(|f| *f as f32 * self.zoom >= 1.0).unwrap_or(256);
            // The spot its squares are built outward from: under the pointer if it is on the map, else the middle.
            let focus = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)).unwrap_or(rect.center());
            let focus = frame.to_block(focus);
            // Shaded for the lie of the land at every size, fading into the full picture (underneath) as the zoom nears a
            // block a pixel. (Made already while the biomes are fully shown, once the fade into terrain is near:
            // started only as the fade began, the unshrunk picture showed through meanwhile and
            // shimmered.)
            if self.zoom < 1.0 && (atlas_w < 1.0 || self.zoom > ATLAS_FULL * 0.6) {
                let f = nearest(&[2, 3, 4, 5, 6, 8, 10, 12, 16, 24, 32, 48, 64, 128, 256]);
                let tint = Color32::from_white_alpha((((1.0 - self.zoom) / 0.3).clamp(0.0, 1.0) * 255.0) as u8);
                // (None are made while chunks come in: each would be again and again.)
                let how = Show { f, focus, tint, settle: (!self.drawing).then_some(Duration::ZERO), time: &mut time };
                self.terrain.show(&clip, &frame, img, how, |tx, tz| shrunk::terrain(&ctx, img, f, tx, tz));
            }
            // The Biome Atlas over the terrain, fading in as the map is zoomed out.
            // (Also while the map is still loading: the biomes show as the chunks come in.)
            if atlas_w > 0.0 {
                let f = nearest(&[1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 24, 32, 48, 64, 128]);
                let tint = Color32::from_white_alpha((atlas_w * 255.0) as u8);
                let how = Show { f, focus, tint, settle: Some(Duration::from_millis(if self.drawing { 150 } else { 0 })), time: &mut time };
                self.biomes.show(&clip, &frame, img, how, |tx, tz| atlas::tile(&ctx, img, &mut self.palette, f, tx, tz));
            }
            // Zoomed in far enough, the land in 3D seen straight down: cliffs and trees stand,
            // and at the height looked at it lines up with the flat map exactly.
            if preload && self.gpu.is_some() {
                self.prune_blocks(&ctx, &clip, &frame, look);
            } else if let Some(y) = look {
                crate::lap!("3d world");
                let cam = self.above_camera(rect, y);
                self.camera = Some(cam);
                match self.gpu.as_mut() {
                    Some(w) => {
                        let began = Instant::now();
                        w.update(&ctx, (cam.target[0], cam.target[2]), self.render_distance);
                        #[cfg(debug_assertions)]
                        let mid = began.elapsed().as_secs_f32() * 1000.0;
                        w.update_lod((cam.target[0], cam.target[2]), self.render_distance);
                        #[cfg(debug_assertions)]
                        {
                            self.perf_raw = (mid, began.elapsed().as_secs_f32() * 1000.0 - mid);
                        }
                        self.perf_update_ms = self.perf_update_ms * 0.9 + began.elapsed().as_secs_f32() * 1000.0 * 0.1;
                        if crate::gpu_world::World::can_paint(&cam) {
                            clip.add(egui::Shape::Callback(w.paint(&cam, lie, crate::motion::clock(&ctx), self.full_bright, daylight)));
                        }
                        crate::motion::go_on(&ctx, Duration::from_millis(50));
                    }
                    None => self.street.draw(&ctx, &clip, img, &cam, lie),
                }
                #[cfg(debug_assertions)]
                {
                    self.dev_save_camera(&cam, y);
                    self.perf_draw(&ctx, &clip, rect);
                }
            }
            }
        } else if let Some(e) = &self.error {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                t!("map_view.could_not_render_the_map", e = e),
                theme::regular(15.0),
                theme::text_muted(),
            );
        } else {
            self.loading_card(ui, rect);
        }

        // A small progress note while the picture is still filling in. (Not for a moment only: where the picture moves on
        // with the view, that is nearly always all it takes. Nor where it is not seen.)
        let filling = self.drawing && seen && self.image.is_some() && self.started.is_some_and(|s| s.elapsed() >= Duration::from_millis(400));
        if filling {
            let pct = self
                .progress
                .as_ref()
                .and_then(|p| p.fraction())
                .map_or(0, |f| (f * 100.0) as u32);
            let r = Rect::from_center_size(
                pos2(rect.center().x, rect.top() + 22.0),
                vec2(170.0, 26.0),
            );
            painter.rect_filled(r, theme::radius(4), theme::card());
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                t!("map_view.rendering_map_3", pct = pct),
                theme::regular(13.0),
                theme::text_muted(),
            );
        }

        // The same note while the blocks of the 3D view are still being read in.
        // Only for the first wait after zooming in, when a good many chunks are to come (and the
        // view stands still): moving about reads chunks all the time, which needs no note, and a
        // note flickering in and out would only distract.
        let todo = self.gpu.as_ref().map_or(0, |w| w.todo());
        if !(three_d || preload) {
            self.blocks_settled = false;
            self.blocks_note = false;
            if let Some(w) = &self.gpu {
                w.rest();
            }
        } else if self.gpu.is_some() {
            if todo == 0 {
                self.blocks_settled = true;
                self.blocks_note = false;
            } else if !self.blocks_settled && todo >= 40 {
                self.blocks_note = true;
            }
            // (While they are what is being looked at, the flat map and the disk cache leave the processors to them.)
            if three_d && todo > 0 {
                world::blocks_loading();
            }
        }
        #[cfg(debug_assertions)]
        self.note_loading();
        self.top_note = filling;
        if !self.drawing && self.image.is_some() && self.blocks_note {
            self.top_note = true;
            let r = Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), vec2(170.0, 26.0));
            painter.rect_filled(r, theme::radius(4), theme::card());
            painter.text(r.center(), Align2::CENTER_CENTER, t!("map_view.loading_blocks"), theme::regular(13.0), theme::text_muted());
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        let alt = ui.input(|i| i.modifiers.alt);
        let can_tilt = can_3d && self.task != Task::Prune;
        if !ui.input(|i| i.pointer.secondary_down() || i.pointer.secondary_released()) {
            self.flew = false;
        }
        // (While the map is drawn again, after the Slicer changed, the 3D camera keeps its place
        // and comes back as it was once there is a picture.)
        let dt = ui.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.1);
        #[cfg(debug_assertions)]
        if self.dev_motion != (0.0, 0.0) {
            self.yaw += self.dev_motion.0 * dt;
            if let Some(cam) = self.camera {
                let (_, right) = cam.ground_axes();
                // (Along the way it faces on the ground; `right` is across, so forward is its quarter turn.)
                self.center.x += -right[1] * self.dev_motion.1 * dt;
                self.center.y += right[0] * self.dev_motion.1 * dt;
            }
            ctx.request_repaint();
        }
        // Scrolling is gathered and eased in over the next frames, so zooming glides. Zooming in
        // past the closest Top-down view tilts into 3D; in 3D it tilts toward the horizon, then
        // comes nearer, then zooms the lens (and scrolling out undoes these in turn).
        if response.hovered() {
            let raw = ui.input(|i| i.raw_scroll_delta.y);
            // The free camera's wheel sets how fast it flies (WASD moves it).
            if raw != 0.0 && self.noclip && self.tilt > 0.0 && !self.homing {
                self.fly_speed = (self.fly_speed * (raw * 0.002).exp()).clamp(0.1, 20.0);
            } else if raw != 0.0 {
                // (Once the blocks show, in the orthographic Top-down view, it is twice as fast: the
                // way on into 3D took too many notches.)
                let rate = if self.tilt > 0.0 { 1.0 } else if self.zoom >= ABOVE_FROM { FLAT_ZOOM * 2.0 } else { FLAT_ZOOM };
                self.pending_zoom += raw * 0.002 * rate;
                self.zoom_anchor = ui.input(|i| i.pointer.hover_pos());
                self.homing = false;
            }
            if crate::keys::pressed(&ctx, Cmd::FaceNorth) && !ctx.wants_keyboard_input() {
                self.yaw = 0.0;
            }
            if crate::keys::pressed(&ctx, Cmd::Focus) && !ctx.wants_keyboard_input() {
                self.focus(rect);
                ctx.request_repaint();
            }
        }
        self.home_step = None;
        if self.pending_zoom != 0.0 {
            // The Top-down button eases home more slowly than a scroll.
            let rate = if self.homing { 11.0 } else { 14.0 };
            // (Reduce Motion: there at once.)
            let step = if self.pending_zoom.abs() < 0.003 || crate::motion::reduced() {
                self.pending_zoom
            } else {
                self.pending_zoom * (1.0 - (-dt * rate).exp())
            };
            // (Going home: how much of what was left of the way this frame covers.)
            self.home_step = (self.homing && self.pending_zoom < 0.0).then(|| (step / self.pending_zoom).clamp(0.0, 1.0));
            self.pending_zoom -= step;
            self.zoom_by(step, rect, can_tilt);
            ctx.request_repaint();
        } else {
            self.homing = false;
        }
        // In 3D, the free camera flies with WASD the way it faces, Space (up) and Ctrl (down);
        // Shift goes faster. WASD in the usual camera turns the free one on.
        let free = self.noclip;
        if self.tilt > 0.0 && !ctx.wants_keyboard_input() {
            let (keys, fast) = ui.input(|i| {
                // (Not with Ctrl held, as in Ctrl+A, unless Ctrl is itself a flying key.)
                let shortcut = i.modifiers.command && !(free && (crate::keys::down(i, Cmd::FlyDown) || crate::keys::down(i, Cmd::FlyUp)));
                let k = |c| if !shortcut && crate::keys::down(i, c) { 1.0 } else { 0.0 };
                let up = if free { k(Cmd::FlyUp) - k(Cmd::FlyDown) } else { 0.0 };
                ([k(Cmd::Forward) - k(Cmd::Back), k(Cmd::Right) - k(Cmd::Left), up], crate::keys::down(i, Cmd::FlyFast))
            });
            if !free && keys != [0.0; 3] && self.task == Task::Edit {
                // Moving in Fixed Cam goes over to Free Cam, from the view as it is (which its
                // button brings back).
                self.flew |= ui.input(|i| i.pointer.secondary_down());
                self.set_task(Task::FreeCam);
                ctx.request_repaint();
            } else if free && keys != [0.0; 3] {
                let speed = if fast { 36.0 } else { 12.0 } * dt * self.fly_speed;
                if ui.input(|i| i.pointer.secondary_down()) {
                    self.flew = true;
                }
                if let (Some(cam), Some(y)) = (self.camera, self.look_y) {
                    // Forward is the way the camera looks (up and down too), as an editor's
                    // flying camera; right is level; Space and Ctrl go straight up and down.
                    let (_, right) = cam.ground_axes();
                    let eye = cam.eye();
                    let d = cam.dist.max(1e-3);
                    let fwd = [(cam.target[0] - eye[0]) / d, (cam.target[1] - eye[1]) / d, (cam.target[2] - eye[2]) / d];
                    self.center.x += (fwd[0] * keys[0] + right[0] * keys[1]) * speed;
                    self.center.y += (fwd[2] * keys[0] + right[1] * keys[1]) * speed;
                    self.look_y = Some((y + (fwd[1] * keys[0] + keys[2]) * speed).clamp(-4096.0, 4096.0));
                }
                ctx.request_repaint();
            }
        }
        // Right-drag turns the camera (the free one where it is, the usual one about the point it
        // looks at), Alt+drag orbits that point, and
        // middle-drag (or dragging with no tool) moves the view; let go while moving, it glides on
        // and slows. In the Top-down view (orthographic) a drag never tilts or turns it: scrolling in is the way into 3D.
        // (The flat map further out stays north-up: right-drag moves it. With the brush, Alt+drag
        // paints.)
        let alt_drag = alt && !(self.brush.is_some() && self.selectable);
        let street_now = self.in_3d();
        // (When the window loses the focus with a button held, that is let go of over another one and nobody says so here: a
        // look would hold the pointer in this window for good. The button counts again from the frame after its next press. So
        // too when frames went by without this: a minimized window draws nothing, and the word was in one of those.)
        let (now, last) = (ctx.cumulative_pass_nr(), std::mem::replace(&mut self.drawn_in, ctx.cumulative_pass_nr()));
        let mut drags = |button: egui::PointerButton| {
            let cut = &mut self.cut_off[button as usize];
            let was = *cut;
            *cut = ctx.input(|i| {
                let cut = i.events.iter().fold(was || now > last + 1, |cut, e| match e {
                    egui::Event::WindowFocused(false) => true,
                    egui::Event::PointerButton { button: b, pressed: true, .. } => cut && *b != button,
                    _ => cut,
                });
                cut && i.pointer.button_down(button)
            });
            !was && !*cut && response.dragged_by(button)
        };
        let (left, right) = (drags(egui::PointerButton::Primary), drags(egui::PointerButton::Secondary));
        // (Not with a handle in hand: it goes where the pointer is, which a look puts to the middle.)
        let can_turn = street_now && self.box_drag.is_none() && !self.rules.held() && self.turn_drag.is_none();
        let orbits = can_turn && alt_drag && left;
        let looks = can_turn && !orbits && right;
        let turns = looks || orbits;
        // (Alt let go before the button, or the view scrolled out of 3D: the pointer is put back then, and as the rest of the
        // drag that was a jump of the map.)
        self.looked = !turns && (self.looked || self.look_from.is_some()) && response.dragged();
        // On the flat map further out, right-drag turns the map (where it may turn; else it moves it).
        let turns_flat = !street_now && !self.looked && self.camera.is_none() && self.can_rotate && response.dragged_by(egui::PointerButton::Secondary);
        // The selection box dragged by a handle (in Box Select): that side moves, or the whole box up and down, a block at
        // a time, instead of the map.
        let mut grabbing = false;
        if self.rules_on && primary_pans && self.selectable && !orbits {
            grabbing = self.rule_drag_input(&response);
        }
        if street_now && !self.rules_on && self.box_mode && self.selectable && primary_pans && self.box_anchor.is_none() && self.box_floor.is_none() && self.paste.is_none() && self.brush.is_none() && !orbits {
            grabbing = self.box_drag_input(&response);
        }
        // Alt+drag with the brush paints instead of moving the map.
        let painting = street_now && self.brush.is_some() && self.selectable && alt;
        // A drag that begins on the turn handle turns the selected mob or block instead.
        let turning = street_now && !orbits && self.turn_input(&response, primary_pans);
        // (Zoomed out of 3D with a handle held: the box is as big, or the mob turned as far, as it was.)
        if !street_now {
            self.box_drag = None;
            self.end_turn(true);
        }
        let pans = !turns
            && !self.looked
            && !turns_flat
            && !grabbing
            && !painting
            && !turning
            && ((primary_pans && response.dragged_by(egui::PointerButton::Primary))
                || response.dragged_by(egui::PointerButton::Middle)
                || (!street_now && response.dragged_by(egui::PointerButton::Secondary)));
        let mut delta = response.drag_delta();
        // Looking around: the hand's own movement turns the camera and the pointer is held, out of sight, at the middle of
        // the view, so a long drag never runs it out of the view (or the window). It goes back to where the button went
        // down when the look ends. (The way it is put to the middle is part of the pointer's movement: in a frame in which
        // the hand lay still, that swung the view round.)
        let hand = ctx.input(|i| i.pointer.motion()).unwrap_or_default() / ctx.pixels_per_point();
        if turns {
            // (Held from the first movement of the hand on. A pen, or a remote desktop, tells only where the pointer is:
            // that is left alone, and the view goes by it.)
            if self.look_from.is_none() && hand != Vec2::ZERO {
                let pressed = ctx.input(|i| i.pointer.press_origin()).filter(|_| !self.moving_view);
                self.look_from = pressed.or(ctx.input(|i| i.pointer.latest_pos())).or(Some(rect.center()));
            }
            if self.look_from.is_some() {
                delta = hand;
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(rect.center()));
            }
        }
        // (Also in the frame it is let go: only after that one is it back.)
        self.looking = self.look_from.is_some();
        if let Some(from) = self.look_from.take_if(|_| !turns) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(from));
            ctx.request_repaint();
        }
        if self.looking {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        // While the view is dragged to move it, nothing under the pointer is lit.
        self.moving_view = pans;
        if turns_flat {
            self.yaw = (self.yaw - delta.x * 0.006).rem_euclid(std::f32::consts::TAU);
        }
        // Looking around, the free camera turns where it is (its eye stays put, the point it looks
        // at swings round it). (Measured from the camera as it is now, after any flying this
        // frame, so turning while flying keeps the flying.)
        let eye_before = match (looks && self.noclip, self.look_y) {
            (true, Some(y)) => Some(self.street_camera(rect, y).eye()),
            _ => None,
        };
        if turns {
            let tau = std::f32::consts::TAU;
            // Drag right, turn right; drag down, look down.
            self.yaw = (self.yaw + delta.x * 0.006).rem_euclid(tau);
            // Up and down turns only the camera's angle: how far off it is (the scroll's) stays,
            // so looking down never backs it out and scrolling never has to undo a look. From
            // here on the scroll no longer tilts it (until back at Top-down).
            let deg = std::f32::consts::PI / 180.0;
            let now = self.pitch_hand.unwrap_or_else(|| self.base_pitch());
            let lowest = if self.noclip { -80.0 } else { 8.0 };
            self.pitch_hand = Some((now + delta.y * 0.004).clamp(lowest * deg, 90.0 * deg));
        }
        if let (Some(before), Some(y)) = (eye_before, self.look_y) {
            let after = self.street_camera(rect, y).eye();
            self.center.x += before[0] - after[0];
            self.center.y += before[2] - after[2];
            self.look_y = Some(y + before[1] - after[1]);
        }
        if ui.input(|i| i.pointer.any_pressed()) && response.hovered() {
            self.momentum = Vec2::ZERO;
        }
        if pans {
            self.pan_by(delta);
            self.drag_vel = self.drag_vel * 0.5 + delta / dt * 0.5;
            self.panning = true;
        } else if self.panning {
            // Let go: what speed the drag had carries on. (Not when something else took the
            // drag over, a shape's dot or a box's face: letting that go leaves the map still.)
            self.panning = false;
            if !response.dragged() && self.drag_vel.length() > 120.0 && !crate::motion::reduced() {
                self.momentum = self.drag_vel;
            }
            self.drag_vel = Vec2::ZERO;
        }
        if !pans && self.momentum != Vec2::ZERO {
            self.pan_by(self.momentum * dt);
            self.momentum *= (-dt * 6.0).exp();
            if self.momentum.length() < 8.0 {
                self.momentum = Vec2::ZERO;
            }
            ctx.request_repaint();
        }
        let street = self.in_3d();
        // (The tools are for 3D: on the flat map and in Top-down one in hand waits.)
        let tool_active = street && (self.paste.is_some() || self.brush.is_some() || self.cloud.is_some() || self.place.is_some() || self.box_mode || self.moving.is_some()) || self.rules_on;
        // What is under the pointer only changes when the pointer, the camera, the world or what
        // is asked changes: while all stay as they were, the last answer stands.
        let pointer = response.hover_pos().filter(|p| rect.contains(*p));
        let turns = turns || self.looking;
        let pick_key = match (self.camera, self.gpu.as_ref()) {
            (Some(cam), Some(w)) => Some((cam, pointer.map(|p| (p.x.to_bits(), p.y.to_bits())), self.pick_liquids, w.rev, turns || self.moving_view, tool_active)),
            _ => None,
        };
        let pick_again = pick_key.is_none() || pick_key != self.pick_key;
        self.pick_key = pick_key;
        // The block under the pointer in the 3D views, found along the pointer's ray.
        if pick_again {
        crate::lap!("pick block");
        self.picked = match (self.camera.filter(|_| self.task != Task::Prune), &self.image, response.hover_pos().filter(|p| rect.contains(*p))) {
            // The block under the pointer: among the real blocks on the GPU, else on the land.
            (Some(cam), Some((img, _)), Some(p)) => match self.gpu.as_mut() {
                Some(w) => w.pick_with(&cam, p, self.pick_liquids),
                None => self.street.pick(img, &cam, p),
            },
            _ => None,
        };
        // Looking around or moving: nothing is under the pointer till the drag ends.
        if turns || self.moving_view {
            self.picked = None;
        }
        }
        // A mob (or armor stand, item...) under the pointer, in front of the block it is on.
        // (Not while a tool has the clicks, paint, cloud, paste, box, move: mobs are not for
        // selecting then; picking a rider is the one tool that needs them.)
        if pick_again {
        crate::lap!("pick mob");
        self.hover_entity = match (self.camera.filter(|_| self.task != Task::Prune), self.gpu.as_ref(), response.hover_pos().filter(|p| rect.contains(*p))) {
            (Some(cam), Some(w), Some(p)) if !tool_active && !turns && !self.moving_view => {
                let before = self.picked.map_or(f32::INFINITY, |h| crate::gpu_world::hit_distance(&cam, p, &h));
                w.pick_entity(&cam, p, before)
            }
            _ => None,
        };
        }
        let mut frame = MapFrame {
            rect,
            center: self.center,
            zoom: self.zoom,
            response,
            hover: None,
            street,
            yaw: if street { self.yaw } else { self.map_yaw() },
        };
        frame.hover = if turns {
            None
        } else if street {
            // Over a block, that block; over empty ground (the void, ungenerated chunks) the
            // point where the pointer's ray meets the height looked at, so the chunk there is
            // still highlighted (none above the horizon).
            // The land under the pointer as the map knows it (beyond the loaded blocks too), as
            // in Top-down; past the map's edge, the level of the sea. (Not the height looked at:
            // the free camera looks at a point beside itself, which put every miss in the
            // camera's own chunk.)
            match self.picked {
                Some(h) => Some(vec2(h.x as f32 + 0.5, h.z as f32 + 0.5)),
                None => match (self.camera, &self.image, frame.response.hover_pos().filter(|p| rect.contains(*p))) {
                    (Some(cam), Some((img, _)), Some(p)) => self.street.pick(img, &cam, p).map(|h| vec2(h.x as f32 + 0.5, h.z as f32 + 0.5)).or_else(|| {
                        let (eye, dir) = cam.ray(p);
                        let y = 63.0;
                        if dir[1] > -1e-4 || eye[1] <= y {
                            return None;
                        }
                        let t = (y - eye[1]) / dir[1];
                        (t < 4000.0).then(|| vec2(eye[0] + dir[0] * t, eye[2] + dir[2] * t))
                    }),
                    _ => None,
                },
            }
        } else {
            frame.response.hover_pos().filter(|p| rect.contains(*p)).map(|p| frame.to_block(p))
        };
        // What the pointer is on, for the panel (the biome there) and for taking it up: a middle
        // click, as in the game. (A middle drag moves the view.)
        if self.selectable && !turns && !self.moving_view {
            if let Some(b) = self.hover_block(&frame) {
                self.pointed_at = Some(b);
            }
            // (Not with a tool for the game rules' boxes, which puts no block in.)
            if street && !self.rules_on && frame.response.middle_clicked() {
                self.pick_request = true;
            }
        }
        // The tools take the clicks and keys in 3D only.
        let tools = street && primary_pans && self.selectable;
        if !street {
            self.forget_places();
        }
        if self.moving.is_some() && tools {
            self.move_input(ui, &frame);
        } else if self.pick_rider.is_some() && tools {
            self.rider_input(ui, &frame);
        } else if self.cloud.is_some() && tools {
            self.cloud_input(ui, &frame);
        } else if self.place.is_some() && tools {
            self.place_input(ui, &frame);
        } else if self.paste.is_some() && tools {
            self.paste_input(ui, &frame);
        } else if self.brush.is_some() && tools {
            // The brush: a click paints around the block under the pointer; Esc stops.
            if self.cancelled(ui) {
                self.put_tools_down();
            }
            // [ and ] make it smaller and bigger.
            if let Some(b) = self.brush.as_mut().filter(|_| !ui.ctx().wants_keyboard_input()) {
                let by = i32::from(crate::keys::pressed(ui.ctx(), Cmd::BrushBigger)) - i32::from(crate::keys::pressed(ui.ctx(), Cmd::BrushSmaller));
                b.radius = (b.radius + by).clamp(0, BRUSH_MOST);
            }
            let snap = self.brush.as_ref().is_some_and(|b| b.snap);
            match self.hover_block(&frame) {
                Some(b) => self.brush_at = Some(if snap { [b[0].div_euclid(16) * 16 + 8, b[1], b[2].div_euclid(16) * 16 + 8] } else { b }),
                // (Over the sky there is nothing to paint. With the pointer on the panel it stays where
                // it was, to see there what its settings make of it.)
                None if frame.response.hovered() => self.brush_at = None,
                None => {}
            }
            // A click paints once; Alt+drag paints along the way, one step to undo for the stroke.
            let alt = ui.input(|i| i.modifiers.alt);
            if frame.response.clicked() {
                self.brush_request = self.brush_at.map(|b| (b, false));
            } else if alt && frame.response.dragged_by(egui::PointerButton::Primary) {
                // Along a stroke the brush stays at the height it began at (else it would climb
                // onto what it just painted): where the pointer's ray meets that level.
                if let (Some(last), Some(cam), Some(p)) = (self.brush_last, self.camera, frame.response.hover_pos()) {
                    let (eye, dir) = cam.ray(p);
                    let level = last[1] as f32 + 0.5;
                    if dir[1].abs() > 1e-4 {
                        let t = (level - eye[1]) / dir[1];
                        if t > 0.0 && t < 2000.0 {
                            let (x, z) = ((eye[0] + dir[0] * t).floor() as i32, (eye[2] + dir[2] * t).floor() as i32);
                            self.brush_at = Some(if snap { [x.div_euclid(16) * 16 + 8, last[1], z.div_euclid(16) * 16 + 8] } else { [x, last[1], z] });
                        }
                    }
                }
                if let Some(b) = self.brush_at.filter(|b| Some(*b) != self.brush_last) {
                    self.brush_request = Some((b, self.brush_last.is_some()));
                    self.brush_last = Some(b);
                }
            }
            if !frame.response.dragged() {
                self.brush_last = None;
            }
        } else if self.rules_on && primary_pans && self.selectable {
            self.rule_input(ui, &frame);
        } else if self.box_mode && tools {
            self.box_input(ui, &frame);
        } else if street {
            // In 3D a click selects what it is on: a mob (or item, minecart...), else the block
            // (plants and flowers too); Shift+click adds the block clicked to the box. Esc clears
            // the selection.
            if self.selectable && self.cancelled(ui) {
                self.clear_selection();
            }
            if primary_pans && self.selectable && frame.response.clicked() && !self.pointer_on_turn_handle(&frame.response) {
                let shift = ui.input(|i| i.modifiers.shift);
                if let Some(e) = self.hover_entity.clone().filter(|_| !shift) {
                    self.sel_entity = Some(e);
                    self.sel_box = None;
                    self.selected.clear();
                } else if let Some(h) = self.picked {
                    let b = [h.x, h.y, h.z];
                    self.sel_entity = None;
                    self.sel_box = match (shift, self.sel_box) {
                        (true, Some((lo, hi))) => Some(([lo[0].min(b[0]), lo[1].min(b[1]), lo[2].min(b[2])], [hi[0].max(b[0]), hi[1].max(b[1]), hi[2].max(b[2])])),
                        _ => Some((b, b)),
                    };
                    self.selected.clear();
                }
            }
        } else {
            // The flat map and Top-down: a click picks the chunk it is on (Shift adds or takes away
            // one; Esc clears), for Open Chunks. (While a Prune shape is being drawn the clicks are
            // the shape's.)
            if self.selectable && self.cancelled(ui) {
                self.selected.clear();
            }
            if primary_pans && self.selectable && frame.response.clicked() {
                if let Some(h) = frame.hover {
                    let chunk = ((h.x / 16.0).floor() as i32, (h.y / 16.0).floor() as i32);
                    let mut picked = if ui.input(|i| i.modifiers.shift) { self.selected.clone() } else { Vec::new() };
                    match picked.iter().position(|c| *c == chunk) {
                        Some(i) => {
                            picked.remove(i);
                        }
                        None => picked.push(chunk),
                    }
                    self.pick_chunks(picked);
                }
            }
        }
        frame
    }

    /// The top block of the land in a column on the flat map: the water's surface or the ground.
    pub fn surface_y(&self, bx: i32, bz: i32) -> Option<i32> {
        let (img, _) = self.image.as_ref()?;
        let (x, z) = (bx - img.min_x * 16, bz - img.min_z * 16);
        if x < 0 || z < 0 || x as usize >= img.width || z as usize >= img.height {
            return None;
        }
        let i = z as usize * img.width + x as usize;
        (img.blocks[i] != 0).then(|| if img.water[i] > 0 { img.heights[i] as i32 } else { img.ground[i] as i32 })
    }

    /// The block under the pointer for Box Select: the one picked in 3D, else the top block of
    /// the land under the pointer on the flat map.
    fn hover_block(&self, frame: &MapFrame) -> Option<[i32; 3]> {
        if let Some(p) = self.picked.filter(|_| self.camera.is_some()) {
            return Some([p.x, p.y, p.z]);
        }
        let h = frame.hover?;
        let (bx, bz) = (h.x.floor() as i32, h.y.floor() as i32);
        Some([bx, self.surface_y(bx, bz)?, bz])
    }

    /// Starts moving the selected mob or block (the right-click menu's Move).
    pub fn start_move(&mut self, what: MoveWhat) {
        self.put_tools_down();
        self.moving = Some(MoveMode::new(what));
    }

    /// Moving: the mob or block follows the block under the pointer (standing on top of it, so
    /// always on the block grid); the arrow keys and Page Up/Down nudge it, a click puts it down
    /// and Esc stops.
    fn move_input(&mut self, ui: &Ui, frame: &MapFrame) {
        let typing = ui.ctx().wants_keyboard_input();
        let keys = |c: Cmd| !typing && crate::keys::pressed(ui.ctx(), c);
        if self.cancelled(ui) {
            self.moving = None;
            return;
        }
        let hover = self.hover_block(frame);
        let mut put_down = None;
        {
            let Some(m) = &mut self.moving else { return };
            for (k, d) in [(Cmd::NudgeWest, [-1, 0, 0]), (Cmd::NudgeEast, [1, 0, 0]), (Cmd::NudgeNorth, [0, 0, -1]), (Cmd::NudgeSouth, [0, 0, 1]), (Cmd::NudgeUp, [0, 1, 0]), (Cmd::NudgeDown, [0, -1, 0])] {
                if keys(k) {
                    for (n, dv) in m.nudge.iter_mut().zip(d) {
                        *n += dv;
                    }
                }
            }
            if let Some(h) = hover {
                m.at = Some([h[0] + m.nudge[0], h[1] + 1 + m.nudge[1], h[2] + m.nudge[2]]);
            }
            if frame.response.clicked() {
                if let Some(at) = m.at {
                    put_down = match &m.what {
                        MoveWhat::Entity(e) => tag_pos(e).map(|from| MoveOrder::Entity { from, to: [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5] }),
                        MoveWhat::Block(from) => Some(MoveOrder::Block { from: *from, to: at }),
                    };
                }
            }
        }
        if put_down.is_some() {
            self.move_request = put_down;
            self.moving = None;
        }
    }

    /// Starts picking the mob that will ride `mount` (the right-click menu's rider pick).
    pub fn start_pick_rider(&mut self, mount: Arc<mctk_nbt::Tag>) {
        self.put_tools_down();
        self.pick_rider = Some(mount);
    }

    /// Picking a rider: the mobs light up under the pointer (as when selecting); a click on one
    /// (not the mount itself) puts it on the mount; Esc stops.
    fn rider_input(&mut self, ui: &Ui, frame: &MapFrame) {
        if self.cancelled(ui) {
            self.pick_rider = None;
            return;
        }
        let Some(mount) = self.pick_rider.clone() else { return };
        if !frame.response.clicked() {
            return;
        }
        // The mount may be a rider itself: it is reached from the mob at the bottom of its stack.
        let root = mount.get("MctkRoot").and_then(mctk_nbt::Tag::as_list).map(|l| l.iter().filter_map(mctk_nbt::Tag::as_f64).collect::<Vec<_>>()).filter(|v| v.len() == 3).map(|v| [v[0], v[1], v[2]]);
        let seats: Vec<usize> = match mount.get("MctkPath") {
            Some(mctk_nbt::Tag::IntArray(p)) => p.iter().map(|v| *v as usize).collect(),
            _ => Vec::new(),
        };
        let (Some(from), Some(rider)) = (tag_pos(&mount), self.hover_entity.as_ref().and_then(|e| tag_pos(e))) else { return };
        // (Not itself: nor a mob already riding something.)
        let rides = self.hover_entity.as_ref().is_some_and(|e| crate::gpu_world::is_rider(e));
        if from != rider && !rides {
            self.ride_request = Some((root.unwrap_or(from), seats, rider));
            self.pick_rider = None;
        }
    }

    /// After the page moved what was asked: the selection follows it.
    pub fn moved(&mut self, order: &MoveOrder) {
        match order {
            MoveOrder::Entity { to, .. } => {
                if let Some(e) = &self.sel_entity {
                    self.sel_entity = Some(Arc::new(with_pos(e, *to)));
                }
            }
            MoveOrder::Block { to, .. } => self.sel_box = Some((*to, *to)),
        }
        self.selected.clear();
    }

    /// Where the moved thing would stand: its outline (a mob's model, a block's cell) in cyan.
    fn draw_move_preview(&self, p: &egui::Painter, cam: &Camera, bounds: Rect) {
        let Some(at) = self.moving.as_ref().and_then(|m| m.at) else { return };
        // (A cloud is drawn with its particles and edge, where all clouds are.)
        if matches!(self.moving.as_ref().map(|m| &m.what), Some(MoveWhat::Entity(e)) if crate::cloud::is_cloud(e)) {
            return;
        }
        let cyan = Color32::from_rgb(80, 220, 255);
        let (l, h) = ([at[0] as f32, at[1] as f32, at[2] as f32], [at[0] as f32 + 1.0, at[1] as f32 + 1.0, at[2] as f32 + 1.0]);
        // A block is outlined where it will go (with its ghost); a mob is only its own outline.
        if matches!(self.moving.as_ref().map(|m| &m.what), Some(MoveWhat::Block(_))) {
            Street::selection(p, cam, l, h, cyan);
        }
        if let Some(MoveWhat::Entity(e)) = self.moving.as_ref().map(|m| &m.what) {
            let moved = with_pos(e, [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5]);
            self.outlines.borrow_mut().draw(p, cam, &Arc::new(moved), bounds, cyan);
        }
    }

    /// The swirls round mobs that have status effects, as the game shows them: a few of the potion
    /// effect's particles about each, turning, drifting up and shrinking, in the mix of the
    /// effects' colors. Not through walls. Gives whether any is drawn (the view keeps redrawing).
    fn draw_mob_effects(&mut self, p: &egui::Painter, cam: &Camera, bounds: Rect, time: f64) -> bool {
        let eye = cam.eye();
        let Some(w) = self.gpu.as_mut() else { return false };
        let mut mobs = w.effect_mobs_near(cam.target, 48.0);
        mobs.sort_by(|a, b| {
            let d = |m: &crate::gpu_world::MobEffectsView| (0..3).map(|k| (m.pos[k] - eye[k]).powi(2)).sum::<f32>();
            d(a).total_cmp(&d(b))
        });
        mobs.truncate(24);
        if mobs.is_empty() {
            return false;
        }
        let frames = effect_frames(p.ctx());
        let focal = cam.focal();
        let tau = std::f32::consts::TAU;
        for (n, m) in mobs.iter().enumerate() {
            let mid = [m.pos[0], m.pos[1] + m.height * 0.5, m.pos[2]];
            if !w.clear_between(eye, mid, [mid[0].floor() as i32, mid[1].floor() as i32, mid[2].floor() as i32]) {
                continue;
            }
            for i in 0..8 {
                let k = n * 8 + i;
                let life = 1.0 + scatter(k, 3) * 0.8;
                let age = ((time as f32 / life) + scatter(k, 4)).rem_euclid(1.0);
                let around = m.radius.max(0.25) * (0.9 + 0.4 * scatter(k, 2));
                let a = scatter(k, 1) * tau + age * 1.5;
                let at = [m.pos[0] + a.cos() * around, m.pos[1] + scatter(k, 7) * m.height.max(0.5) * 0.9 + age * 0.4, m.pos[2] + a.sin() * around];
                let Some((s, depth)) = cam.project(at) else { continue };
                if bounds.contains(s) {
                    stamp_particle(p, &frames, s, depth, focal, age, m.color, (1.0 - age * 0.6) * 0.85);
                }
            }
        }
        true
    }

    /// Whether the turn handle may be shown and used (not while a tool has the clicks).
    fn turn_free(&self, primary_pans: bool) -> bool {
        self.paste.is_none() && self.brush.is_none() && self.cloud.is_none() && self.place.is_none() && !self.box_mode && !self.rules_on && self.moving.is_none() && self.pick_rider.is_none() && self.selectable && primary_pans
    }

    /// Placing a block, mob or item: the block under the pointer is outlined and the thing stands
    /// on top of it; a click puts one there (as often as wanted), R turns a block, Esc stops.
    fn place_input(&mut self, ui: &Ui, frame: &MapFrame) {
        if self.cancelled(ui) {
            self.put_tools_down();
            return;
        }
        let hover = self.hover_block(frame);
        let eye = self.camera.map(|c| c.eye());
        let Some(m) = &mut self.place else { return };
        if !ui.ctx().wants_keyboard_input() && crate::keys::pressed(ui.ctx(), Cmd::Rotate) {
            m.turns += 1;
        }
        if let Some(h) = hover {
            m.at = Some([h[0], h[1] + 1, h[2]]);
            m.facing = None;
            // An item frame hangs on the side of the block that faces the camera.
            if m.id().ends_with("item_frame") {
                if let Some(eye) = eye {
                    let (dx, dz) = (eye[0] - (h[0] as f32 + 0.5), eye[2] - (h[2] as f32 + 0.5));
                    let (step, face) = if dx.abs() > dz.abs() {
                        if dx > 0.0 { ([1, 0], 5u8) } else { ([-1, 0], 4) }
                    } else if dz > 0.0 {
                        ([0, 1], 3)
                    } else {
                        ([0, -1], 2)
                    };
                    m.at = Some([h[0] + step[0], h[1], h[2] + step[1]]);
                    m.facing = Some(face);
                }
            }
        }
        if frame.response.clicked() {
            if let Some(at) = m.at {
                self.place_request = Some((m.kind(), at));
            }
        }
    }

    /// What would be placed: the cell it goes in outlined, and for a mob or an item its outline
    /// there (a block is a ghost, see `sync_ghost`).
    fn draw_place_preview(&self, p: &egui::Painter, cam: &Camera, bounds: Rect) {
        let Some((m, at)) = self.place.as_ref().and_then(|m| Some((m, m.at?))) else { return };
        let cyan = Color32::from_rgb(80, 220, 255);
        Street::selection(p, cam, [at[0] as f32, at[1] as f32, at[2] as f32], [at[0] as f32 + 1.0, at[1] as f32 + 1.0, at[2] as f32 + 1.0], cyan);
        let id = match m.kind() {
            PlaceKind::Block => return,
            PlaceKind::Mob => m.id().to_string(),
            PlaceKind::Entity => m.id().to_string(),
        };
        let mut c = mctk_nbt::Compound::new();
        c.insert("id".into(), mctk_nbt::Tag::String(id));
        let mut tag = mctk_nbt::Tag::Compound(c);
        tag = with_pos(&tag, [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5]);
        self.outlines.borrow_mut().draw(p, cam, &Arc::new(tag), bounds, cyan);
    }

    /// Placing clouds: the block under the pointer is outlined and the cloud stands on top of it;
    /// a click places one (as often as wanted) and Esc stops.
    fn cloud_input(&mut self, ui: &Ui, frame: &MapFrame) {
        if self.cancelled(ui) {
            self.put_tools_down();
            return;
        }
        let hover = self.hover_block(frame);
        let Some(m) = &mut self.cloud else { return };
        if let Some(h) = hover {
            m.at = Some([h[0], h[1] + 1, h[2]]);
        }
        if frame.response.clicked() {
            if let Some(at) = m.at {
                self.cloud_request = Some(([at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5], m.cloud.clone()));
            }
        }
    }

    /// Every lingering cloud in view, as the game shows them: those in the world (always their
    /// block outlined and their particles over them, the selected one's edge too), and, as
    /// holograms, the one being placed and where the one being moved would stand (the real one
    /// stays where it is until it is put down). None is seen through a wall. Gives whether any
    /// is animated (the view is kept redrawing).
    fn draw_clouds(&mut self, p: &egui::Painter, cam: &Camera, bounds: Rect, time: f64) -> bool {
        let eye = cam.eye();
        let cyan = Color32::from_rgb(80, 220, 255);
        let gold = Color32::from_rgb(255, 220, 60);
        let same = |a: [f64; 3], b: [f32; 3]| (0..3).all(|k| (a[k] as f32 - b[k]).abs() < 0.01);
        let selected = self.sel_entity.as_ref().filter(|e| crate::cloud::is_cloud(e)).and_then(|e| tag_pos(e));
        let mut list: Vec<CloudDraw> = Vec::new();
        if let Some(w) = &self.gpu {
            for c in w.clouds_near(cam.target, 72.0) {
                let ring = selected.filter(|s| same(*s, c.pos)).map(|_| gold);
                list.push(CloudDraw { pos: c.pos, radius: c.radius, rgb: c.color, visible: c.visible, ring, holo: false });
            }
        }
        // The one being placed: where it would stand, as a hologram.
        if let Some((m, at)) = self.cloud.as_ref().and_then(|m| Some((m, m.at?))) {
            let color = m.cloud.color();
            list.push(CloudDraw { pos: [at[0] as f32 + 0.5, at[1] as f32, at[2] as f32 + 0.5], radius: m.cloud.radius, rgb: color, visible: m.cloud.particles, ring: Some(cyan), holo: true });
        }
        // The one being moved: the same, where it would stand.
        if let (Some(MoveWhat::Entity(e)), Some(at)) = (self.moving.as_ref().map(|m| &m.what), self.moving.as_ref().and_then(|m| m.at)) {
            if let Some(cl) = crate::cloud::Cloud::from_entity(e) {
                list.push(CloudDraw { pos: [at[0] as f32 + 0.5, at[1] as f32, at[2] as f32 + 0.5], radius: cl.radius, rgb: cl.color(), visible: cl.particles, ring: Some(cyan), holo: true });
            }
        }
        // The nearest few (each costs a few looks from the camera).
        list.sort_by(|a, b| {
            let d = |c: &CloudDraw| (0..3).map(|k| (c.pos[k] - eye[k]).powi(2)).sum::<f32>();
            d(a).total_cmp(&d(b))
        });
        list.truncate(12);
        let Some(w) = self.gpu.as_mut() else { return false };
        for c in &list {
            draw_cloud(p, cam, bounds, time, c, &mut |pt| w.clear_between(eye, pt, [pt[0].floor() as i32, pt[1].floor() as i32, pt[2].floor() as i32]));
        }
        !list.is_empty()
    }
    /// What the turn handle turns: the selected mob, or the one block selected when it can face
    /// another way (a `facing` with several sides, or a sign's or banner's 16-step `rotation`).
    fn turnable(&self) -> Option<Turnable> {
        if let Some(e) = &self.sel_entity {
            if !crate::gpu_world::turns(e) {
                return None;
            }
            let pos = tag_pos(e)?;
            let yaw = e.get("Rotation").and_then(mctk_nbt::Tag::as_list).and_then(|l| l.get(0)).and_then(mctk_nbt::Tag::as_f64).unwrap_or(0.0) as f32;
            let (r, _) = crate::gpu_world::entity_size(e);
            return Some(Turnable::Entity { pos, radius: r.max(0.3) + 0.5, yaw });
        }
        let (lo, hi) = self.sel_box?;
        // Several blocks together: turned as one, a quarter turn at a time.
        if lo != hi {
            return Some(Turnable::Group { lo, hi });
        }
        let id = self.gpu.as_ref()?.block_at(lo[0], lo[1], lo[2])?;
        let full = world::block_name(id)?;
        let name = full.split(['#', '@']).next()?.to_string();
        let props = world::block_props(id).map(|p| p.to_string()).unwrap_or_default();
        let full = crate::edit::states::full_properties(&name, &props);
        let prop = |k: &str| full.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
        let states = crate::edit::states::properties(&name);
        let yaw_of = |s: &str| match s {
            "south" => Some(0.0),
            "west" => Some(90.0),
            "north" => Some(180.0),
            "east" => Some(270.0),
            _ => None,
        };
        if let Some(now) = prop("facing") {
            let faces: Vec<(String, f32)> = states.iter().find(|(k, _)| k == "facing").map(|(_, v)| v.iter().filter_map(|s| Some((s.clone(), yaw_of(s)?))).collect()).unwrap_or_default();
            if let (true, Some(yaw)) = (faces.len() >= 2, yaw_of(&now)) {
                return Some(Turnable::Block { at: lo, key: "facing", faces, yaw });
            }
        }
        if let Some(n) = prop("rotation").and_then(|s| s.parse::<i32>().ok()) {
            let faces: Vec<(String, f32)> = (0..16).map(|i| (i.to_string(), i as f32 * 22.5)).collect();
            return Some(Turnable::Block { at: lo, key: "rotation", faces, yaw: n as f32 * 22.5 });
        }
        None
    }

    /// Which thing is selected, so a different selection can end a turn in progress.
    fn turn_key(&self) -> Option<[i64; 4]> {
        if let Some(p) = self.sel_entity.as_ref().and_then(|e| tag_pos(e)) {
            return Some([1, (p[0] * 1000.0) as i64, (p[1] * 1000.0) as i64, (p[2] * 1000.0) as i64]);
        }
        let (lo, hi) = self.sel_box?;
        Some([if lo == hi { 2 } else { 3 }, lo[0] as i64, lo[1] as i64, lo[2] as i64])
    }

    /// Where the pointer is on the map, for what lights up under it: nowhere while the view is turned with it.
    fn pointer_on(&self, frame: &MapFrame) -> Option<Pos2> {
        frame.response.hover_pos().filter(|p| !self.looking && frame.rect.contains(*p))
    }

    /// Whether the pointer is on the turn handle (so a click there selects nothing).
    fn pointer_on_turn_handle(&self, response: &egui::Response) -> bool {
        matches!((self.turn_handle, response.hover_pos()), (Some(h), Some(p)) if h.distance(p) < 16.0)
    }

    /// The turn handle: pressed and dragged it turns the selected mob (free, all the way round) or
    /// block (to each way it can face); the turn is one step to undo. A different selection ends
    /// it. Gives whether the handle has the drag (the map then stays still).
    fn turn_input(&mut self, response: &egui::Response, primary_pans: bool) -> bool {
        let key = self.turn_key();
        if key != self.turn_for {
            self.end_turn(false);
            self.turn_for = key;
        }
        if !self.turn_free(primary_pans) || !response.dragged() {
            self.end_turn(true);
        }
        if !self.turn_free(primary_pans) {
            return false;
        }
        if self.turn_drag.is_none() && response.drag_started_by(egui::PointerButton::Primary) && self.pointer_on_press(response) {
            // (What is selected may be from before it was made another kind, or before an undo: the one that stands there
            // now is turned.)
            let now = self.sel_entity.as_ref().and_then(|e| self.gpu.as_ref()?.drawn_entity(tag_pos(e)?).filter(|n| ["MctkPath", "MctkPlayer"].iter().all(|k| n.get(k) == e.get(k))));
            if now.is_some() {
                self.sel_entity = now;
                self.turn_for = self.turn_key();
            }
            if let Some(t) = self.turnable() {
                let yaw = match &t {
                    Turnable::Entity { yaw, .. } | Turnable::Block { yaw, .. } => *yaw,
                    Turnable::Group { .. } => 0.0,
                };
                let who = self.sel_entity.clone().filter(|_| matches!(t, Turnable::Entity { .. }));
                self.turn_drag = Some(TurnDrag { yaw, sent: None, value: None, applied: false, who, refused: false });
            }
        }
        let Some(mut drag) = self.turn_drag.take() else { return false };
        if !response.dragged() {
            return false;
        }
        if drag.refused {
            self.turn_drag = Some(drag);
            return true;
        }
        if let (Some(cam), Some(p), Some(t)) = (self.camera, response.interact_pointer_pos(), self.turnable()) {
            // Where the pointer's ray meets the level of the thing's feet: the way from it to there.
            let (cx, cy, cz) = match &t {
                Turnable::Entity { pos, .. } => (pos[0] as f32, pos[1] as f32 + 0.03, pos[2] as f32),
                Turnable::Block { at, .. } => (at[0] as f32 + 0.5, at[1] as f32 + 0.03, at[2] as f32 + 0.5),
                Turnable::Group { lo, hi } => ((lo[0] + hi[0] + 1) as f32 / 2.0, lo[1] as f32 + 0.03, (lo[2] + hi[2] + 1) as f32 / 2.0),
            };
            let (eye, dir) = cam.ray(p);
            let s = (cy - eye[1]) / if dir[1].abs() > 1e-4 { dir[1] } else { f32::NAN };
            if s.is_finite() && s > 0.0 {
                let (dx, dz) = (eye[0] + dir[0] * s - cx, eye[2] + dir[2] * s - cz);
                if dx.hypot(dz) > 0.05 {
                    let yaw = (-dx).atan2(dz).to_degrees().rem_euclid(360.0);
                    match t {
                        // Only drawn turned while the handle is held: the save is changed when it is let go (`end_turn`).
                        Turnable::Entity { .. } => {
                            drag.yaw = yaw;
                            let q = (yaw.round() as i32).rem_euclid(360);
                            if drag.sent != Some(q) {
                                if let Some(e) = &self.sel_entity {
                                    let e = Arc::new(with_yaw(e, q as f32));
                                    if let Some(g) = &mut self.gpu {
                                        g.pose(e.clone());
                                    }
                                    self.sel_entity = Some(e);
                                }
                                drag.sent = Some(q);
                            }
                        }
                        Turnable::Group { lo, hi } => {
                            // Quarter turns from where it began: the handle starts facing south.
                            let q = ((yaw / 90.0).round() as i32).rem_euclid(4);
                            drag.yaw = q as f32 * 90.0;
                            let delta = (q - drag.sent.unwrap_or(0)).rem_euclid(4);
                            if delta != 0 {
                                self.rotate_request = Some(RotateOrder::Group { from: (lo, hi), turns: delta as u8, stroke: drag.applied });
                                // The box it is now (so the next turn is of that), and the same
                                // selection, so the turn goes on.
                                self.sel_box = Some(crate::edit::tools::turned_box(lo, hi, delta as u8));
                                self.turn_for = self.turn_key();
                                drag.applied = true;
                            }
                            drag.sent = Some(q);
                        }
                        Turnable::Block { at, key, faces, yaw: now } => {
                            if let Some((value, face_yaw)) = faces.iter().min_by(|a, b| yaw_gap(a.1, yaw).total_cmp(&yaw_gap(b.1, yaw))) {
                                drag.yaw = *face_yaw;
                                let current = faces.iter().find(|f| yaw_gap(f.1, now) < 0.01).map(|f| f.0.clone());
                                if drag.value.clone().or(current).as_deref() != Some(value.as_str()) {
                                    self.rotate_request = Some(RotateOrder::Block { at, key, value: value.clone() });
                                }
                                drag.value = Some(value.clone());
                            }
                        }
                    }
                }
            }
        }
        self.turn_drag = Some(drag);
        true
    }

    /// The turn handle was let go of: a mob it turned is turned in the save now, one step to undo. With `keep` unset the turn
    /// is given up.
    fn end_turn(&mut self, keep: bool) {
        let Some(drag) = self.turn_drag.take() else { return };
        let (Some(who), Some(yaw)) = (drag.who, drag.sent) else { return };
        if keep {
            self.rotate_request = Some(RotateOrder::Entity { who, yaw: yaw as f32 });
        } else {
            self.turned(&who, false);
        }
    }

    /// The turn of a mob (`who`, as it was before) was made in the save, or could not be: what is drawn and selected follows.
    pub fn turned(&mut self, who: &Arc<mctk_nbt::Tag>, done: bool) {
        if let Some(g) = &mut self.gpu {
            g.pose_end(done);
        }
        if !done && self.sel_entity.as_ref().is_some_and(|e| crate::gpu_world::same_one(e, who)) {
            self.sel_entity = Some(who.clone());
        }
    }

    /// A box was turned (`done`), or could not be: it is selected where it is now, so that the next tool takes the blocks that
    /// were turned and no others. After a turn that could not be made, the rest of the handle's drag turns nothing.
    pub fn box_turned(&mut self, from: ([i32; 3], [i32; 3]), turns: u8, done: bool) {
        self.sel_box = Some(if done { crate::edit::tools::turned_box(from.0, from.1, turns) } else { from });
        self.turn_for = self.turn_key();
        self.box_changed();
        if let (Some(drag), false) = (&mut self.turn_drag, done) {
            drag.refused = true;
        }
    }

    /// Whether the press that began this drag was on the turn handle.
    fn pointer_on_press(&self, response: &egui::Response) -> bool {
        matches!((self.turn_handle, response.interact_pointer_pos()), (Some(h), Some(p)) if h.distance(p) < 16.0)
    }

    /// The turn handle: a ring on the ground under the selected mob or block with a handle on it
    /// (a turn symbol) at the way it faces. Dragging the handle turns it (see `turn_input`).
    fn draw_turn_handle(&mut self, p: &egui::Painter, cam: &Camera, hover: Option<Pos2>) {
        self.turn_handle = None;
        if !self.turn_free(true) {
            return;
        }
        let Some(t) = self.turnable() else { return };
        let (c, r, now) = match &t {
            Turnable::Entity { pos, radius, yaw } => ([pos[0] as f32, pos[1] as f32 + 0.03, pos[2] as f32], *radius, *yaw),
            Turnable::Block { at, yaw, .. } => ([at[0] as f32 + 0.5, at[1] as f32 + 0.03, at[2] as f32 + 0.5], 1.1, *yaw),
            Turnable::Group { lo, hi } => {
                let (w, d) = ((hi[0] - lo[0] + 1) as f32, (hi[2] - lo[2] + 1) as f32);
                ([(lo[0] + hi[0] + 1) as f32 / 2.0, lo[1] as f32 + 0.03, (lo[2] + hi[2] + 1) as f32 / 2.0], w.max(d) / 2.0 + 1.2, 0.0)
            }
        };
        let yaw = self.turn_drag.as_ref().map_or(now, |d| d.yaw);
        // The ring, in runs where it can be seen.
        let mut run: Vec<Pos2> = Vec::new();
        let mut runs: Vec<Vec<Pos2>> = Vec::new();
        for k in 0..=64 {
            let a = k as f32 / 64.0 * std::f32::consts::TAU;
            match cam.project([c[0] + r * a.cos(), c[1], c[2] + r * a.sin()]) {
                Some((s, _)) => run.push(s),
                None => runs.push(std::mem::take(&mut run)),
            }
        }
        runs.push(run);
        for run in runs.into_iter().filter(|r| r.len() > 1) {
            p.add(egui::Shape::line(run.clone(), Stroke::new(3.6_f32, Color32::from_black_alpha(110))));
            p.add(egui::Shape::line(run, Stroke::new(1.6_f32, Color32::from_white_alpha(190))));
        }
        let (dx, dz) = yaw_dir(yaw);
        let Some((s, _)) = cam.project([c[0] + r * dx, c[1], c[2] + r * dz]) else { return };
        self.turn_handle = Some(s);
        let dragging = self.turn_drag.is_some();
        let hot = dragging || hover.is_some_and(|h| h.distance(s) < 16.0);
        if hot {
            p.ctx().set_cursor_icon(if dragging { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        p.circle_filled(s, 12.0, if hot { theme::EDITOR_ACCENT } else { Color32::from_black_alpha(200) });
        p.circle_stroke(s, 12.0, Stroke::new(1.5_f32, Color32::WHITE));
        icons::paint(p, Rect::from_center_size(s, Vec2::splat(16.0)), crate::icons::Icon::Refresh, Color32::WHITE);
        // Which way it faces: a mob's in degrees (0 south, 90 west, 180 north, 270 east), a
        // block's as the side it faces.
        let text = match &t {
            Turnable::Entity { .. } | Turnable::Group { .. } => format!("{}\u{b0}", (yaw.round() as i32).rem_euclid(360)),
            Turnable::Block { faces, .. } => faces.iter().min_by(|a, b| yaw_gap(a.1, yaw).total_cmp(&yaw_gap(b.1, yaw))).map(|f| f.0.clone()).unwrap_or_default(),
        };
        let galley = p.layout_no_wrap(text, theme::regular(12.5), Color32::WHITE);
        let label = Rect::from_min_size(s + vec2(18.0, -galley.size().y / 2.0 - 2.0), galley.size() + vec2(10.0, 4.0));
        p.rect_filled(label, theme::radius(3), Color32::from_black_alpha(190));
        p.galley(label.min + vec2(5.0, 2.0), galley, Color32::WHITE);
    }

    /// Placing the clipboard: the box follows the block under the pointer (sitting on top of
    /// it); R turns it, M mirrors it, the arrow keys and Page Up/Down nudge it, a click places
    /// it (as often as wanted) and Esc stops.
    fn paste_input(&mut self, ui: &Ui, frame: &MapFrame) {
        let Some(size) = self.clipboard.as_ref().map(|c| c.size) else {
            self.paste = None;
            return;
        };
        let typing = ui.ctx().wants_keyboard_input();
        let keys = |c: Cmd| !typing && crate::keys::pressed(ui.ctx(), c);
        if self.cancelled(ui) {
            self.put_tools_down();
            return;
        }
        let hover = self.hover_block(frame);
        let Some(p) = &mut self.paste else { return };
        if keys(Cmd::Rotate) {
            p.place.turns = (p.place.turns + 1) % 4;
        }
        if keys(Cmd::Mirror) {
            p.place.mirror = !p.place.mirror;
        }
        for (k, d) in [(Cmd::NudgeWest, [-1, 0, 0]), (Cmd::NudgeEast, [1, 0, 0]), (Cmd::NudgeNorth, [0, 0, -1]), (Cmd::NudgeSouth, [0, 0, 1]), (Cmd::NudgeUp, [0, 1, 0]), (Cmd::NudgeDown, [0, -1, 0])] {
            if keys(k) {
                for (n, dv) in p.nudge.iter_mut().zip(d) {
                    *n += dv;
                }
                // (With the pointer off the land it stays where it was, and is nudged from there.)
                if let Some(at) = p.at.as_mut().filter(|_| hover.is_none()) {
                    for (n, dv) in at.iter_mut().zip(d) {
                        *n += dv;
                    }
                }
            }
        }
        // On top of the block pointed at, centered on it across.
        let placed = p.place.size(size);
        if let Some(h) = hover {
            p.at = Some([h[0] - placed[0] / 2 + p.nudge[0], h[1] + 1 + p.nudge[1], h[2] - placed[2] / 2 + p.nudge[2]]);
        }
        if frame.response.clicked() {
            if let Some(at) = p.at {
                self.paste_request = Some((at, p.place));
            }
        }
    }

    /// The lowest and highest top block of the land in an area (looked at every few columns over a
    /// big one); none where the map has no land.
    pub fn land_between(&self, (x0, z0): (i32, i32), (x1, z1): (i32, i32)) -> Option<(i32, i32)> {
        let step = (((x1 - x0 + 1) as i64 * (z1 - z0 + 1) as i64) as f64 / 250_000.0).sqrt().ceil().max(1.0) as usize;
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for z in (z0..=z1).step_by(step) {
            for x in (x0..=x1).step_by(step) {
                if let Some(y) = self.surface_y(x, z) {
                    lo = lo.min(y);
                    hi = hi.max(y);
                }
            }
        }
        (lo <= hi).then_some((lo, hi))
    }

    /// Clicks in Box Select, and in the tools that work on a box. A box takes three: one sets a corner;
    /// moving stretches the box across that block's level (width and length) and the next sets them;
    /// then its height follows the pointer up and down (over air too) and the last sets it. The arrow
    /// keys and Page Up/Down move a whole box. Esc lets go of a box half made, then of the box, then of
    /// the tool.
    fn box_input(&mut self, ui: &Ui, frame: &MapFrame) {
        if self.cancelled(ui) {
            if self.box_anchor.is_some() || self.box_floor.is_some() {
                self.drop_half_box();
            } else if self.sel_box.is_some() {
                self.clear_selection();
            } else {
                self.put_tools_down();
                return;
            }
        }
        if let Some((lo, hi)) = self.whole_box().filter(|_| !ui.ctx().wants_keyboard_input()) {
            let cell = if self.biome_tool() { 4 } else { 1 };
            let mut by = [0; 3];
            for (k, axis, d) in [(Cmd::NudgeWest, 0, -1), (Cmd::NudgeEast, 0, 1), (Cmd::NudgeNorth, 2, -1), (Cmd::NudgeSouth, 2, 1), (Cmd::NudgeUp, 1, 1), (Cmd::NudgeDown, 1, -1)] {
                if crate::keys::pressed(ui.ctx(), k) {
                    by[axis] += d * cell;
                }
            }
            // (Not out of the world: it would lose a layer there.)
            if lo[1] + by[1] < self.heights.0 || hi[1] + by[1] > self.heights.1 {
                by[1] = 0;
            }
            if by != [0; 3] {
                self.set_box((std::array::from_fn(|a| lo[a] + by[a]), std::array::from_fn(|a| hi[a] + by[a])));
            }
        }
        // (No camera while the map is being drawn again: what is half made waits.)
        let Some(cam) = self.camera else { return };
        // (A click on one of the box's own handles is not the first corner of a new box.)
        let on_handle = self.whole_box().is_some() && frame.response.interact_pointer_pos().is_some_and(|p| handles::under_pointer(&self.handles, p).is_some());
        let clicked = frame.response.clicked() && !on_handle;
        let ray = frame.response.hover_pos().filter(|p| frame.rect.contains(*p)).map(|p| cam.ray(p));
        if let Some((lo, hi)) = self.box_floor {
            if let Some((eye, dir)) = ray {
                let mid = [(lo[0] + hi[0] + 1) as f32 / 2.0, (lo[2] + hi[2] + 1) as f32 / 2.0];
                // Above the floor the height pointed at is the box's top face (pointing at the
                // floor's own top keeps it one block tall); below, its bottom face.
                let h = height_on_line(eye, dir, mid);
                let floor = lo[1];
                let (y0, y1) = if h >= floor as f32 + 0.5 {
                    (floor, (h.round() as i32 - 1).max(floor))
                } else {
                    ((h.floor() as i32).min(floor), floor)
                };
                self.sel_box = Some(self.fitted(([lo[0], y0, lo[2]], [hi[0], y1, hi[2]])));
            }
            if clicked {
                self.box_floor = None;
            }
            return;
        }
        let hover = self.hover_block(frame);
        if let Some(a) = self.box_anchor {
            // Where the pointer's ray meets the top of the first block's level.
            let level = a[1] as f32 + 1.0;
            let xz = ray
                .and_then(|(eye, dir)| {
                    if dir[1].abs() < 1e-4 {
                        return None;
                    }
                    let t = (level - eye[1]) / dir[1];
                    (t > 0.0 && t < 2000.0).then(|| [(eye[0] + dir[0] * t).floor() as i32, (eye[2] + dir[2] * t).floor() as i32])
                })
                .or(hover.map(|h| [h[0], h[2]]));
            if let Some(b) = xz {
                self.sel_box = Some(self.fitted(span(a, [b[0], a[1], b[1]])));
            }
            if clicked {
                self.box_anchor = None;
                // (A biome set on every height has no height to choose.)
                if !(self.biome_tool() && self.biome.every_height()) {
                    self.box_floor = self.sel_box;
                }
            }
        } else if let Some(b) = hover.filter(|_| clicked) {
            self.start_box(b);
        }
    }

    /// The first corner of a new box (the one there was is kept for Esc).
    fn start_box(&mut self, b: [i32; 3]) {
        self.box_before = self.sel_box;
        self.box_anchor = Some(b);
        self.sel_box = Some(self.fitted((b, b)));
        self.sel_entity = None;
        self.selected.clear();
    }

    /// Applies `d` zoom steps (positive: in) around the point zoomed at. On the flat map past the
    /// closest top-down view the rest tilts into the street view; in the street view scrolling in
    /// tilts toward the horizon and then comes nearer, and scrolling out does the reverse and,
    /// back at top-down, turns to face north.
    fn zoom_by(&mut self, d: f32, rect: Rect, can_tilt: bool) {
        if self.tilt <= 0.0 {
            let p = self.zoom_anchor.filter(|p| rect.contains(*p)).unwrap_or(rect.center());
            let yaw = self.map_yaw();
            let before = self.center + turn((p - rect.center()) / self.zoom, -yaw);
            // The point under the pointer stays under it while zooming the flat map, but the 3D view
            // that follows zooms about the middle of the screen: so the closer the zoom comes to
            // the tilt, the less the pointer holds the place, and the change into 3D does not
            // slide the view.
            let c0 = self.center;
            let hold = |zoom: f32, center: Vec2| {
                let k = ((TOP_MAX - zoom) / (TOP_MAX - ABOVE_FROM)).clamp(0.0, 1.0);
                let k = k * k * (3.0 - 2.0 * k);
                c0 + (center - c0) * k
            };
            // Back from 3D, the first of the scroll out is taken up: the Top-down view stays.
            let mut d = d;
            if d < 0.0 {
                self.detent_in = TOP_DETENT;
                if !self.homing {
                    let held = (-d).min(self.detent_out);
                    self.detent_out -= held;
                    d += held;
                }
            } else {
                self.detent_out = 0.0;
            }
            let want = self.zoom * d.exp();
            if want > TOP_MAX && can_tilt {
                // As close as top-down goes: the rest of the scroll tilts (and goes on into the
                // 3D view's own stages).
                let used = (TOP_MAX / self.zoom).ln().max(0.0);
                self.zoom = TOP_MAX;
                self.center = hold(self.zoom, before - turn((p - rect.center()) / self.zoom, -yaw));
                let mut rest = d - used;
                // (As is the first of the scroll on past it.)
                if !self.homing {
                    let held = rest.min(self.detent_in);
                    self.detent_in -= held;
                    rest -= held;
                }
                if rest > 0.0 {
                    // The scroll was gathered at the flat map's speed, several times the 3D
                    // view's: what is left of it (here and still to come) is brought down to
                    // that speed, or a quick scroll past Top-down went far into 3D.
                    let slow = FLAT_ZOOM * 2.0;
                    rest /= slow;
                    if !self.homing && self.pending_zoom > 0.0 {
                        self.pending_zoom /= slow;
                    }
                    self.tilt = 0.001;
                    self.zoom_by(rest - 0.001 / TILT_RATE, rect, can_tilt);
                }
            } else {
                self.zoom = want.clamp(MIN_ZOOM, TOP_MAX);
                self.center = hold(self.zoom, before - turn((p - rect.center()) / self.zoom, -yaw));
            }
            return;
        }
        let tau = std::f32::consts::TAU;
        // What a stage does not use of a step goes on to the next, so easing across a stage's end
        // loses nothing (the Top-down button then always gets all the way back).
        let mut d = d;
        if d > 0.0 {
            // In: tilt, then come nearer, then (as near as the camera may come) zoom the lens.
            let nearest = self.min_dolly(rect);
            if self.tilt < 1.0 {
                let used = d.min((1.0 - self.tilt) / TILT_RATE);
                self.tilt = (self.tilt + used * TILT_RATE).min(1.0);
                d -= used;
            }
            if d > 0.0 && self.dolly > nearest * 1.001 {
                let used = d.min((self.dolly / nearest).ln());
                self.dolly = (self.dolly * (-used).exp()).max(nearest);
                d -= used;
            }
            // (Not while easing to a set place, as the free camera's start: that stops at the
            // nearest and leaves the lens alone.)
            if d > 0.0 && !self.homing {
                self.lens = (self.lens * d.exp()).min(12.0);
            }
        } else if d < 0.0 {
            // Out: the lens back first, then the camera back, then the tilt.
            if self.lens > 1.0 {
                let used = d.max(-self.lens.ln());
                self.lens = (self.lens * used.exp()).max(1.0);
                d -= used;
            }
            if d < 0.0 && self.dolly < 1.0 {
                let used = d.max(self.dolly.ln());
                self.dolly = (self.dolly * (-used).exp()).min(1.0);
                d -= used;
            }
            if d < 0.0 {
                let tilt = self.tilt + d * TILT_RATE;
                if tilt <= 0.0 {
                    self.leave_street();
                    if !self.homing {
                        self.detent_out = TOP_DETENT;
                        // (What is left of this scroll is not to zoom the map out either.)
                        self.pending_zoom = self.pending_zoom.max(-TOP_DETENT);
                    }
                } else {
                    // Unwind the turn and the hand's angle with the tilt, so the camera arrives at
                    // Top-down looking straight down (and the flat map comes back facing north).
                    let k = tilt / self.tilt;
                    let down = std::f32::consts::FRAC_PI_2;
                    self.pitch_hand = self.pitch_hand.map(|p| down - (down - p) * k);
                    // (The Pruner's map is north-up: there the turn unwinds too.)
                    if !self.can_rotate {
                        self.yaw = (self.yaw + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
                        self.yaw *= k;
                    }
                    self.tilt = tilt;
                }
            }
        }
    }

    /// Eases back down to the Top-down view: the lens, nearness and tilt are undone in turn, as
    /// scrolling out would, but more slowly.
    pub(crate) fn go_top_down(&mut self) {
        let need = self.lens.max(1.0).ln() + (-self.dolly.min(1.0).ln()).max(0.0) + self.tilt / TILT_RATE;
        self.pending_zoom = -(need + 0.002);
        self.homing = true;
    }

    /// Turns the free camera on, starting with exactly the view there was, or off (easing back to
    /// Top-down), as its button does; `rect` is the map's.
    pub(crate) fn set_free_camera(&mut self, on: bool, rect: Rect) {
        if !on {
            self.noclip = false;
            self.lift = 0.0;
            self.go_top_down();
            return;
        }
        if self.noclip {
            return;
        }
        if self.tilt <= 0.0 {
            // From Top-down (or the flat map): straight down over the same spot.
            // (Not yet zoomed in to where the 3D view begins: it starts from there, over the same spot.)
            self.dolly = (TOP_MAX / self.zoom.max(ABOVE_FROM)).clamp(1.0, TOP_MAX / ABOVE_FROM);
            self.yaw = self.map_yaw();
            self.pitch_hand = Some(std::f32::consts::FRAC_PI_2);
            self.tilt = 0.001;
        } else {
            self.pitch_hand = Some(self.pitch_hand.unwrap_or_else(|| self.base_pitch()));
        }
        self.noclip = true;
        // (Its wheel does not zoom, so a zoomed lens is made up for by coming nearer.)
        self.dolly = (self.dolly / self.lens).max(self.min_dolly(rect));
        self.lens = 1.0;
        // (Raised over something tall, as the view was: not inside a tower, or right against its roof. A rise over a hill in
        // the way comes on top.)
        let lift = std::mem::take(&mut self.lift);
        if let Some(y) = self.look_y.or_else(|| self.look_here()) {
            let over = self.start_higher(rect, y);
            self.pitch_hand = Some(over.pitch);
            let (eye, now) = (over.eye(), self.street_camera(rect, y).eye());
            self.center += vec2(eye[0] - now[0], eye[2] - now[2]);
            self.look_y = Some(y + eye[1] - now[1] + lift);
        }
        self.pending_zoom = 0.0;
        self.zoom_anchor = None;
        self.homing = false;
    }

    /// The middle and the radius of what is selected: a mob, a box (of the game rules, with their
    /// tool in hand), or chunks. (A mob or box selected in 3D is that in 3D only, where it shows.)
    fn selection_sphere(&self) -> Option<([f32; 3], f32)> {
        if let Some(p) = self.sel_entity.as_ref().filter(|_| self.in_3d()).and_then(|e| tag_pos(e)) {
            return Some(([p[0] as f32, p[1] as f32 + 1.0, p[2] as f32], 2.0));
        }
        let half = |a: [f32; 3], b: [f32; 3]| {
            let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, (a[2] + b[2]) / 2.0];
            (mid, (0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f32>().sqrt() / 2.0)
        };
        if let Some((lo, hi)) = self.rules.pick.as_ref().map(|b| (b.lo, b.hi)).or(self.sel_box.filter(|_| self.in_3d())) {
            return Some(half(lo.map(|v| v as f32), hi.map(|v| v as f32 + 1.0)));
        }
        let first = *self.selected.first()?;
        let (lo, hi) = self.selected.iter().fold((first, first), |(lo, hi), c| ((lo.0.min(c.0), lo.1.min(c.1)), (hi.0.max(c.0), hi.1.max(c.1))));
        let y = self.look_y.unwrap_or(64.0);
        Some(half([(lo.0 * 16) as f32, y, (lo.1 * 16) as f32], [(hi.0 * 16 + 16) as f32, y, (hi.1 * 16 + 16) as f32]))
    }

    /// Frames what is selected: the view centers on it and, in 3D, comes to where it fills a
    /// good part of the screen.
    fn focus(&mut self, rect: Rect) {
        let Some((at, radius)) = self.selection_sphere() else { return };
        self.forget_places();
        self.center = vec2(at[0], at[2]);
        self.momentum = Vec2::ZERO;
        self.pending_zoom = 0.0;
        self.homing = false;
        if self.tilt <= 0.0 {
            return;
        }
        // (The usual camera's height follows the land.)
        if self.noclip {
            self.look_y = Some(at[1]);
        }
        self.lens = 1.0;
        let want = radius * 1.4 / (FOV_Y * 0.5).sin();
        // (How far off the camera is at a `dolly` of 1, for this tilt.)
        let plain = self.look_y.map_or(1.0, |y| self.street_camera(rect, y).dist / self.dolly);
        self.dolly = (want / plain.max(1e-3)).clamp(self.min_dolly(rect), 1.0);
    }

    /// While a tool drags something near the view's edge: scrolls that way (faster the nearer
    /// the edge), so the drag can go on past it.
    pub(crate) fn edge_scroll(&mut self, ctx: &egui::Context, rect: Rect, pointer: Pos2) {
        const EDGE: f32 = 48.0;
        let push = |lo: f32, hi: f32, v: f32| {
            if v < lo + EDGE {
                ((lo + EDGE - v) / EDGE).min(1.5)
            } else if v > hi - EDGE {
                -((v - (hi - EDGE)) / EDGE).min(1.5)
            } else {
                0.0
            }
        };
        let dir = vec2(push(rect.left(), rect.right(), pointer.x), push(rect.top(), rect.bottom(), pointer.y));
        if dir != Vec2::ZERO {
            let dt = ctx.input(|i| i.unstable_dt).clamp(1.0 / 240.0, 0.1);
            self.momentum = Vec2::ZERO;
            self.pan_by(dir * 600.0 * dt);
            ctx.request_repaint();
        }
    }

    /// Moves the map by a drag of `delta` screen pixels: the land under the pointer follows it.
    fn pan_by(&mut self, delta: Vec2) {
        match self.camera.filter(|_| self.tilt > 0.0) {
            // The free camera moves in the plane of the screen, as a 3D editor's.
            Some(cam) if self.noclip => {
                let (_, _, right, up) = cam.basis();
                let s = cam.drag_scale().max(0.02);
                self.center.x += (up[0] * delta.y - right[0] * delta.x) * s;
                self.center.y += (up[2] * delta.y - right[2] * delta.x) * s;
                self.look_y = self.look_y.map(|y| (y + up[1] * delta.y * s).clamp(-4096.0, 4096.0));
            }
            Some(cam) => {
                let (fwd, right) = cam.ground_axes();
                let s = cam.drag_scale();
                // Further away the land moves faster under the pointer, as it does.
                let k = s / cam.pitch.sin().max(0.35);
                self.center.x += -right[0] * delta.x * s + fwd[0] * delta.y * k;
                self.center.y += -right[1] * delta.x * s + fwd[1] * delta.y * k;
            }
            None => self.center -= turn(delta / self.zoom, -self.map_yaw()),
        }
    }

    /// The Overview inset in the bottom-right corner: the flat map from above (north up) around
    /// what the camera looks at, with the camera, the way it faces and the ground in view.
    /// Clicking it moves the camera there. Returns where it was drawn.
    fn overview_inset(&mut self, ui: &mut Ui, frame: &MapFrame, ks: f32) -> Option<Rect> {
        let cam = self.camera?;
        let (_, sheets) = self.image.as_ref()?;
        let size = 220.0 * ks;
        // In the corner: it stands in for the compass while it shows.
        let right = frame.rect.right() - 14.0 * ks;
        let r = Rect::from_min_size(pos2(right - size, frame.rect.bottom() - 14.0 * ks - size), Vec2::splat(size));
        let resp = ui.interact(r, ui.id().with("overview-inset"), Sense::click()).on_hover_cursor(egui::CursorIcon::Crosshair);
        // See-through once the pointer rests on it, so what it covers can be made out.
        let hover = resp.hover_pos();
        let mut p = ui.painter_at(r);
        if hover.is_some() {
            let (wheel, moved, now) = ui.input(|i| (i.raw_scroll_delta.y, i.pointer.time_since_last_movement(), i.time));
            let id = ui.id().with("overview-scrolled");
            if wheel != 0.0 {
                ui.data_mut(|d| d.insert_temp(id, now));
            }
            // (Only once it has rested there: not while choosing where to go.)
            let still = (moved as f64).min(now - ui.data(|d| d.get_temp::<f64>(id)).unwrap_or(0.0));
            if still >= 1.0 {
                p.set_opacity(0.45);
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 - still));
            }
            if wheel != 0.0 {
                self.overview_zoom = (self.overview_zoom * (-wheel * 0.004).exp()).clamp(0.4, 8.0);
                ui.ctx().request_repaint();
            }
        }
        p.rect_filled(r, 0.0, theme::deep());

        let eye = cam.eye();
        let (cx, cz) = (cam.target[0], cam.target[2]);
        let foot = cam.footprint(cam.target[1], 600.0);
        // Wide enough for the camera and the near edge of the view, with room around them.
        let reach = |q: [f32; 2]| ((q[0] - cx).powi(2) + (q[1] - cz).powi(2)).sqrt();
        let radius = (reach([eye[0], eye[2]]).max(reach(foot[2])).max(reach(foot[3])) * 1.4).clamp(24.0, 400.0);
        let radius = (radius * self.overview_zoom).clamp(16.0, 1600.0);
        let scale = size / (2.0 * radius);
        let to_px = |x: f32, z: f32| r.center() + vec2(x - cx, z - cz) * scale;

        // The map picture under the part of the world shown.
        for (tex, at) in self.whole.iter().flat_map(Whole::each).chain(sheets.each()) {
            let to = Rect::from_min_max(to_px(at.left(), at.top()), to_px(at.right(), at.bottom()));
            if to.intersects(r) {
                p.image(tex, to, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }

        // The ground in view, and the field of view's edges out from the eye.
        let e = to_px(eye[0], eye[2]);
        let pts: Vec<Pos2> = foot.iter().map(|q| to_px(q[0], q[1])).collect();
        p.add(egui::Shape::convex_polygon(pts.clone(), Color32::from_white_alpha(46), Stroke::NONE));
        p.add(egui::Shape::closed_line(pts.clone(), Stroke::new(1.2 * ks, Color32::from_white_alpha(200))));
        let fov_line = Stroke::new(1.2 * ks, Color32::from_rgba_unmultiplied(255, 220, 90, 220));
        p.line_segment([e, pts[0]], fov_line);
        p.line_segment([e, pts[1]], fov_line);
        // What the camera looks at, then the camera with an arrow the way it faces.
        let t = to_px(cx, cz);
        let cross = Stroke::new(1.5 * ks, Color32::WHITE);
        p.line_segment([t - vec2(4.0, 0.0) * ks, t + vec2(4.0, 0.0) * ks], cross);
        p.line_segment([t - vec2(0.0, 4.0) * ks, t + vec2(0.0, 4.0) * ks], cross);
        let (fwd, _) = cam.ground_axes();
        let dir = vec2(fwd[0], fwd[1]);
        let side = vec2(-dir.y, dir.x);
        let tip = e + dir * 12.0 * ks;
        p.add(egui::Shape::convex_polygon(vec![tip, e + side * 5.0 * ks - dir * 3.0 * ks, e - side * 5.0 * ks - dir * 3.0 * ks], theme::accent(), Stroke::new(1.0 * ks, Color32::BLACK)));
        p.circle_filled(e, 3.5 * ks, Color32::WHITE);

        for (letter, at, align) in [(t!("map_view.n"), r.center_top() + vec2(0.0, 3.0 * ks), Align2::CENTER_TOP), (t!("map_view.s"), r.center_bottom() - vec2(0.0, 3.0 * ks), Align2::CENTER_BOTTOM), (t!("common.w"), r.left_center() + vec2(4.0 * ks, 0.0), Align2::LEFT_CENTER), (t!("map_view.e"), r.right_center() - vec2(4.0 * ks, 0.0), Align2::RIGHT_CENTER)] {
            let colour = if letter == t!("map_view.n") { Color32::from_rgb(235, 90, 80) } else { Color32::WHITE };
            let galley = p.layout_no_wrap(letter.to_string(), theme::bold(11.0 * ks), colour);
            let spot = align.anchor_size(at, galley.size());
            p.rect_filled(spot.expand2(vec2(3.0, 0.0) * ks), 0.0, Color32::from_black_alpha(150));
            p.galley(spot.min, galley, colour);
        }
        p.rect_stroke(r, 0.0, Stroke::new(1.0 * ks, theme::border()), StrokeKind::Inside);
        // The chunk under the pointer, and where that is (in the status bar).
        if let Some(at) = hover {
            let d = (at - r.center()) / scale;
            let (x, z) = ((cx + d.x).floor() as i32, (cz + d.y).floor() as i32);
            let (x0, z0) = ((x.div_euclid(16) * 16) as f32, (z.div_euclid(16) * 16) as f32);
            let chunk = Rect::from_min_max(to_px(x0, z0), to_px(x0 + 16.0, z0 + 16.0));
            let top = ui.painter_at(r);
            top.rect_filled(chunk, 0.0, Color32::from_white_alpha(70));
            top.rect_stroke(chunk, 0.0, Stroke::new(1.5_f32, Color32::WHITE), StrokeKind::Inside);
            self.info = Some(t!("map_view.chunk_position", value = x.div_euclid(16), value2 = z.div_euclid(16), x = x, z = z));
        }

        // Click to look at that place instead (the camera keeps its angle and distance); on the N,
        // to face north.
        if resp.clicked() {
            if resp.interact_pointer_pos().is_some_and(|at| at.distance(r.center_top() + vec2(0.0, 9.0 * ks)) < 12.0 * ks) {
                self.yaw = 0.0;
            } else if let Some(at) = resp.interact_pointer_pos() {
                let d = (at - r.center()) / scale;
                self.forget_places();
                self.center = vec2(cx + d.x, cz + d.y);
                self.momentum = Vec2::ZERO;
            }
        }
        Some(r)
    }

    /// Rulers, selection, tooltip and the floating controls, drawn over any overlays.
    pub fn show_chrome(&mut self, ui: &mut Ui, frame: &MapFrame) {
        {
            crate::lap!("sync ghost");
            self.sync_ghost();
        }
        let outer = Rect::from_min_max(frame.rect.min - vec2(self.ruler, self.ruler), frame.rect.max);
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("(before chrome)");
        let p = ui.painter_at(outer);
        // On the GPU the lines in the world (block outline, chunk walls, the selection) are drawn
        // among the blocks, hidden behind them, instead of over everything.
        // (The Prune tab's close view has the flat map's marks: it lines up with them exactly.)
        // (So does the Top-down view of every tab: orthographic, it lines up with them exactly.)
        let cam3 = self.camera.filter(|_| self.task != Task::Prune && self.tilt > 0.0);
        let to_gpu = self.gpu.is_some() && cam3.is_some();
        if to_gpu {
            crate::lap!("gather lines");
            crate::street_view::gather_lines();
        }
        let inside = p.with_clip_rect(frame.rect);
        let green = Color32::from_rgb(0x1A, 0xFB, 0x2F);
        // In 3D picked chunks are drawn as the game draws chunk borders, rising from the land; on the
        // flat map and in Top-down as squares (turned with the map when it is turned).
        // (What is selected in 3D and what the tools show are drawn there only.)
        let view3d = match (cam3, &self.image) {
            (Some(cam), Some(_)) => Some(cam),
            _ => None,
        };
        let top_y = world_top(&self.dimension);
        let square = |x0: f32, z0: f32, x1: f32, z1: f32| -> Vec<Pos2> {
            vec![frame.to_screen(vec2(x0, z0)), frame.to_screen(vec2(x1, z0)), frame.to_screen(vec2(x1, z1)), frame.to_screen(vec2(x0, z1))]
        };
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: setup");
        if self.chunk_grid {
            match (frame.street, view3d, &self.image) {
                // In 3D: an upright line at each chunk corner, rising from the land.
                (true, Some(cam), Some((img, _))) => self.street.chunk_grid(&inside, img, &cam, top_y),
                // On the flat map and the Top-down view: lines along the chunk borders.
                (false, ..) if frame.zoom * 16.0 >= 6.0 => {
                    let stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 220, 60, 150));
                    let (lo, hi) = frame.world_bounds();
                    for x in chunk_borders(lo.x, hi.x) {
                        inside.line_segment([frame.to_screen(vec2(x, lo.y)), frame.to_screen(vec2(x, hi.y))], stroke);
                    }
                    for z in chunk_borders(lo.y, hi.y) {
                        inside.line_segment([frame.to_screen(vec2(lo.x, z)), frame.to_screen(vec2(hi.x, z))], stroke);
                    }
                }
                _ => {}
            }
        }
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: chunk grid");
        if self.selectable {
            if let (true, Some(cam), Some((img, _))) = (self.marks_chunks(), view3d, &self.image) {
                let stroke = Stroke::new(2.0_f32, green);
                // The first few picked chunks lined every 16 blocks up; the rest by their corners.
                for (k, &(cx, cz)) in self.selected.iter().take(400).enumerate() {
                    let up = if k < 32 { 16 } else { 100_000 };
                    self.street.chunk_walls(&inside, img, &cam, cx, cz, stroke, 16, up, top_y, self.land_outline);
                }
            }
            #[cfg(debug_assertions)]
            crate::gpu_world::mark("c: selected chunk walls");
            // Where the clipboard would be pasted: a cyan box.
            if let (Some(p), Some(clip), Some(cam)) = (&self.paste, &self.clipboard, view3d) {
                if let Some(at) = p.at {
                    let s = p.place.size(clip.size);
                    let (l3, h3) = ([at[0] as f32, at[1] as f32, at[2] as f32], [(at[0] + s[0]) as f32, (at[1] + s[1]) as f32, (at[2] + s[2]) as f32]);
                    Street::selection(&inside, &cam, l3, h3, Color32::from_rgb(80, 220, 255));
                }
            }
            // The mob under the pointer outlined in white, the one selected in yellow: the outline
            // of its model, as the game's glowing (seen through what is in front too).
            // Barriers near the camera, by their icon (as the game shows them while holding one),
            // each where nothing solid is in front of it.
            #[cfg(debug_assertions)]
            crate::gpu_world::mark("c: paste box");
            if let (Some(cam), Some(w)) = (view3d, self.gpu.as_mut()) {
                w.show_barriers = self.show_barriers;
                if self.show_barriers {
                    let f = cam.focal();
                    let eye = cam.eye();
                    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
                    let fwd = {
                        let d = sub(cam.target, eye);
                        let n = dot(d, d).sqrt().max(1e-6);
                        [d[0] / n, d[1] / n, d[2] / n]
                    };
                    for b in w.barriers_near(eye, cam.target, 48.0, 400) {
                        let c = [b[0] as f32 + 0.5, b[1] as f32 + 0.5, b[2] as f32 + 0.5];
                        if let Some((s, depth)) = cam.project(c) {
                            let size = (0.8 * f / depth.max(0.1)).clamp(4.0, 160.0);
                            let r = Rect::from_center_size(s, Vec2::splat(size));
                            if !r.intersects(frame.rect) {
                                continue;
                            }
                            // Where in the world a point of the icon's face is (the face is flat to
                            // the camera, through the block's middle).
                            let at = |u: f32, v: f32| {
                                let q = pos2(r.left() + r.width() * u, r.top() + r.height() * v);
                                let (o, d) = cam.ray(q);
                                let t = dot(sub(c, o), fwd) / dot(d, fwd).max(1e-3);
                                [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
                            };
                            // Whole when its corners and middle are all seen (the usual case);
                            // else only the parts of it nothing solid is in front of, as a particle
                            // behind a wall's edge is.
                            let whole = [(0.05, 0.05), (0.95, 0.05), (0.05, 0.95), (0.95, 0.95), (0.5, 0.5)]
                                .iter()
                                .all(|&(u, v)| w.clear_between(eye, at(u, v), b));
                            if whole {
                                icons::item_icon(&inside, r, "minecraft:barrier", Color32::WHITE);
                                continue;
                            }
                            const N: usize = 4;
                            let cell = r.width() / N as f32;
                            for j in 0..N {
                                let mut run: Option<usize> = None;
                                for i in 0..=N {
                                    let seen = i < N && w.clear_between(eye, at((i as f32 + 0.5) / N as f32, (j as f32 + 0.5) / N as f32), b);
                                    match (seen, run) {
                                        (true, None) => run = Some(i),
                                        (false, Some(from)) => {
                                            let strip = Rect::from_min_size(pos2(r.left() + from as f32 * cell, r.top() + j as f32 * cell), vec2((i - from) as f32 * cell, cell));
                                            icons::item_icon(&inside.with_clip_rect(strip.intersect(inside.clip_rect())), r, "minecraft:barrier", Color32::WHITE);
                                            run = None;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            #[cfg(debug_assertions)]
            crate::gpu_world::mark("c: barriers");
            if let Some(cam) = view3d {
                let same =|a: &Option<std::sync::Arc<mctk_nbt::Tag>>, b: &Option<std::sync::Arc<mctk_nbt::Tag>>| matches!((a, b), (Some(a), Some(b)) if crate::gpu_world::same_one(a, b));
                if let Some(e) = self.hover_entity.as_ref().filter(|_| !self.over_controls && !same(&self.hover_entity, &self.sel_entity)) {
                    self.outlines.borrow_mut().draw(&inside, &cam, e, frame.rect, Color32::from_rgba_unmultiplied(255, 255, 255, 220));
                }
                if let Some(e) = &self.sel_entity {
                    // (As drawn: a mob just turned is outlined the way it still shows, so the two agree.)
                    let drawn = tag_pos(e).and_then(|p| self.gpu.as_ref()?.drawn_entity(p));
                    self.outlines.borrow_mut().draw(&inside, &cam, drawn.as_ref().unwrap_or(e), frame.rect, Color32::from_rgb(255, 220, 60));
                }
                // Moving: where it would stand. Else the turn handle under what is selected.
                self.draw_move_preview(&inside, &cam, frame.rect);
                self.draw_place_preview(&inside, &cam, frame.rect);
                self.draw_turn_handle(&inside, &cam, self.pointer_on(frame));
                // Lingering potion clouds, as the game shows them: particles over where they are
                // (the world's own, and the one about to be placed).
                #[cfg(debug_assertions)]
                crate::gpu_world::mark("c: outlines+handles");
                let time = crate::motion::clock(ui.ctx());
                let clouds = {
                    crate::lap!("clouds");
                    self.draw_clouds(&inside, &cam, frame.rect, time)
                };
                // And the swirls round mobs with effects.
                let swirls = {
                    crate::lap!("mob effects");
                    self.draw_mob_effects(&inside, &cam, frame.rect, time)
                };
                if (clouds || swirls) && !crate::motion::reduced() {
                    crate::motion::go_on(ui.ctx(), Duration::ZERO);
                }
            }
            #[cfg(debug_assertions)]
            crate::gpu_world::mark("c: clouds+effects");
            // The brush: the block it would paint around, and how far it reaches (magenta).
            if let (Some(b), Some(at), Some(cam)) = (&self.brush, self.brush_at, view3d) {
                let r = b.radius as f32;
                let (l3, h3) = ([at[0] as f32 - r, at[1] as f32 - r, at[2] as f32 - r], [at[0] as f32 + r + 1.0, at[1] as f32 + r + 1.0, at[2] as f32 + r + 1.0]);
                Street::selection(&inside, &cam, l3, h3, Color32::from_rgb(240, 90, 220));
            }
            {
                crate::lap!("rule boxes");
                self.draw_rule_boxes(&inside, frame, view3d);
            }
            self.draw_box_handles(&inside, frame, view3d);
            if let (Some((lo, hi)), Some(cam)) = (self.sel_box.filter(|_| !self.rules_on), view3d) {
                // (The Biome tool's box is in the color of the biome it sets.)
                let color = if self.biome_tool() { biome_line(&self.biome.id) } else { Color32::WHITE };
                let (l3, h3) = ([lo[0] as f32, lo[1] as f32, lo[2] as f32], [hi[0] as f32 + 1.0, hi[1] as f32 + 1.0, hi[2] as f32 + 1.0]);
                Street::selection(&inside, &cam, l3, h3, color);
            }
        }
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: brush+rules+handles+box");
        if self.selectable && self.marks_chunks() && view3d.is_none() && !frame.street {
            for &(cx, cz) in &self.selected {
                let (x0, z0) = (cx as f32 * 16.0, cz as f32 * 16.0);
                let pts = square(x0, z0, x0 + 16.0, z0 + 16.0);
                if !Rect::from_points(&pts).intersects(frame.rect) {
                    continue;
                }
                // A green tint with a green border split by a black line.
                inside.add(egui::Shape::convex_polygon(pts.clone(), Color32::from_rgba_premultiplied(0, 83, 16, 84), Stroke::NONE));
                inside.add(egui::Shape::closed_line(pts.clone(), Stroke::new(3.0_f32, green)));
                inside.add(egui::Shape::closed_line(pts, Stroke::new(1.0_f32, Color32::BLACK)));
            }
        }
        // Chunks deleted by the editing tools and not saved yet: dark, crossed out.
        if view3d.is_none() && !frame.street {
            let gone = self.edits.read().map(|l| l.deleted_in(&self.dimension)).unwrap_or_default();
            let red = Stroke::new(1.5_f32, Color32::from_rgb(230, 80, 70));
            for (cx, cz) in gone {
                let (x0, z0) = (cx as f32 * 16.0, cz as f32 * 16.0);
                let pts = square(x0, z0, x0 + 16.0, z0 + 16.0);
                if !Rect::from_points(&pts).intersects(frame.rect) {
                    continue;
                }
                inside.add(egui::Shape::convex_polygon(pts.clone(), Color32::from_black_alpha(190), Stroke::NONE));
                inside.line_segment([pts[0], pts[2]], red);
                inside.line_segment([pts[1], pts[3]], red);
            }
        }
        // Rulers: a tick every eighth of a labelled step (16 blocks at
        // the usual zoom); the labelled ticks run the ruler's full width with the number beside.
        let top = Rect::from_min_max(
            pos2(frame.rect.left(), outer.top()),
            pos2(outer.right(), frame.rect.top()),
        );
        let left = Rect::from_min_max(
            pos2(outer.left(), frame.rect.top()),
            pos2(frame.rect.left(), outer.bottom()),
        );
        let ruler_bg = theme::button();
        let tick = Stroke::new(1.0_f32, theme::text_dim());
        let digits = theme::text_muted();
        let ruled = self.ruler > 0.0;
        if ruled {
            p.rect_filled(top, 0.0, ruler_bg);
            p.rect_filled(left, 0.0, ruler_bg);
            p.rect_filled(Rect::from_min_max(outer.min, frame.rect.min), 0.0, theme::bg());
            p.line_segment([top.left_bottom(), top.right_bottom()], tick);
            p.line_segment([left.right_top(), left.right_bottom()], tick);
        }
        let step = [16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192]
            .into_iter()
            .find(|s| *s as f32 * frame.zoom >= 96.0)
            .unwrap_or(16384) as f32;
        let mut minor = step / 8.0;
        while minor * frame.zoom < 6.0 {
            minor *= 2.0;
        }
        let b0 = frame.to_block(frame.rect.min);
        let b1 = frame.to_block(frame.rect.max);
        let short = RULER * 0.65;
        // The street view has no flat scale: its rulers stay empty.
        let ticks = ruled && !frame.street && frame.yaw == 0.0;
        let mut i = (b0.x / minor).floor() as i64;
        while ticks && i as f32 * minor <= b1.x {
            let x = i as f32 * minor;
            let sx = frame.to_screen(vec2(x, 0.0)).x;
            if sx >= frame.rect.left() && sx <= frame.rect.right() {
                let major = (x / step).fract().abs() < 1e-4;
                let from = if major { top.top() } else { top.bottom() - short };
                p.line_segment([pos2(sx, from), pos2(sx, top.bottom())], tick);
                if major {
                    // The number sits on a patch that hides the ticks behind it.
                    let galley =
                        p.layout_no_wrap(format!("{}", x as i64), theme::regular(12.0), digits);
                    let at = pos2(sx + 4.0, top.center().y - 1.0 - galley.size().y / 2.0);
                    p.rect_filled(
                        Rect::from_min_max(
                            pos2(sx + 2.0, top.top() + 1.0),
                            pos2(at.x + galley.size().x + 3.0, top.bottom() - 4.0),
                        ),
                        0.0,
                        ruler_bg,
                    );
                    p.galley(at, galley, digits);
                }
            }
            i += 1;
        }
        let mut i = (b0.y / minor).floor() as i64;
        while ticks && i as f32 * minor <= b1.y {
            let z = i as f32 * minor;
            let sy = frame.to_screen(vec2(0.0, z)).y;
            if sy >= frame.rect.top() && sy <= frame.rect.bottom() {
                let major = (z / step).fract().abs() < 1e-4;
                let from = if major { left.left() } else { left.right() - short };
                p.line_segment([pos2(from, sy), pos2(left.right(), sy)], tick);
                if major {
                    // Read upward, ending just before the tick.
                    let galley =
                        p.layout_no_wrap(format!("{}", z as i64), theme::regular(12.0), digits);
                    let at = pos2(left.left() + (left.width() - galley.size().y) / 2.0, sy - 4.0);
                    // Clipped to the ruler, so a number near the top never runs onto the corner.
                    let p = p.with_clip_rect(left);
                    p.rect_filled(
                        Rect::from_min_max(
                            pos2(left.left() + 1.0, at.y - galley.size().x - 3.0),
                            pos2(left.right() - 4.0, sy - 2.0),
                        ),
                        0.0,
                        ruler_bg,
                    );
                    p.add(
                        egui::epaint::TextShape::new(at, galley, digits)
                            .with_angle(-std::f32::consts::FRAC_PI_2),
                    );
                }
            }
            i += 1;
        }
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: rulers");
        // Named mobs' names over their heads, as the game's name tags (near enough to read).
        if let (Some(cam), Some(w)) = (self.camera.filter(|_| frame.street && self.show_details), self.gpu.as_ref()) {
            crate::lap!("names");
            let f = cam.focal();
            for (at, name) in w.named_entities() {
                let Some((s, depth)) = cam.project(at) else { continue };
                if depth > 48.0 || !frame.rect.contains(s) {
                    continue;
                }
                let size = (0.3 * f / depth).clamp(9.0, 20.0);
                let galley = inside.layout_no_wrap(name, theme::regular(size), Color32::WHITE);
                let r = Rect::from_center_size(s, galley.size() + vec2(size * 0.4, size * 0.15));
                inside.rect_filled(r, 0.0, Color32::from_black_alpha(64));
                inside.galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE);
            }
        }
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: names");
        // What the container or mob under the pointer holds, in a card by the pointer.
        // (Over everything on the view, its folded-out panels too, so nothing covers it; and not
        // while the pointer is on those, or a menu is open.)
        let menu_open = crate::ctx_menu::any_open(ui.ctx());
        if !self.over_controls && !self.hide_hover && !self.moving_view && !menu_open && !self.rules_on && self.camera.is_some() && self.show_details {
            if let Some(pointer) = frame.response.hover_pos().filter(|p| frame.rect.contains(*p)) {
                if let Some(card) = self.contents_card() {
                    let top = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("explorer-contents-card")));
                    paint_contents(&top.with_clip_rect(frame.rect), frame.rect, pointer, &card);
                }
            }
        }
        #[cfg(debug_assertions)]
        crate::gpu_world::mark("c: contents card");
        // (Set after the handles' own, so dragging the view past one keeps the hand.)
        if self.moving_view {
            crate::cursor::grabbing(ui.ctx());
        }
        if self.looking {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
        if let Some(h) = frame.hover.filter(|_| !self.over_controls && !self.hide_hover) {
            // In the 3D views, the block the pointer is on (side or top), outlined as the game
            // does; its coordinates are the ones shown.
            // Only once the blocks are big enough to be seen as blocks: in the street view, or
            // looking down from `OUTLINE_FROM` in.
            let picked = self.picked.filter(|_| self.camera.is_some() && (frame.street || self.zoom >= OUTLINE_FROM));
            let (bx, bz) = picked.map_or((h.x.floor() as i64, h.y.floor() as i64), |k| (k.x as i64, k.z as i64));
            // (Outlined where a click is for it: in 3D. With the game rules' boxes a click is for those, and only a new one,
            // from above too, stands on the block.)
            let for_block = if self.rules_on { self.rules.new.is_some() } else { frame.street };
            if let (Some(cam), Some(k), true) = (self.camera, picked, for_block && !self.moving_view) {
                Street::outline(&p.with_clip_rect(frame.rect), &cam, &k);
            }
            // The chunk under the pointer's walls: on the GPU drawn inverted over what is behind
            // them (as the game's crosshair), so they show on any ground; else dark.
            let wall = if to_gpu { Stroke::new(2.0_f32, crate::gpu_world::INVERT_LINE) } else { Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(0x14, 0x18, 0x1C, 220)) };
            // (Not with a tool for boxes in hand, before there is a box too: with a chunk marked wherever the pointer went, it
            // looked as if the tool were selecting chunks. Nor with a tool that shows where it works itself.)
            // (The highlight can be hidden in 3D. From above the chunk is what a click picks: it always shows.)
            let own_outline = self.box_mode || self.place.is_some() || self.brush.is_some() || self.paste.is_some();
            let show_chunk = !self.moving_view && !self.rules_on && self.chunk_highlight && !own_outline;
            let _pointer = if frame.street {
                if let (true, Some(cam), Some((img, _))) = (show_chunk, self.camera, &self.image) {
                    let stroke = wall;
                    // As the game draws the chunk you stand in: walls rising from the land, lined
                    // every two blocks along and four up.
                    self.street.chunk_walls(&p.with_clip_rect(frame.rect), img, &cam, bx.div_euclid(16) as i32, bz.div_euclid(16) as i32, stroke, 2, 4, world_top(&self.dimension), self.land_outline);
                }
                frame.response.hover_pos().unwrap_or(frame.rect.center())
            } else {
                // The chunk under the pointer: a square, its four corners as they fall on the screen
                // (the map may be turned), a light line inside a dark one so it shows on any ground.
                if !self.moving_view {
                    let (cx, cz) = ((h.x / 16.0).floor() * 16.0, (h.y / 16.0).floor() * 16.0);
                    let inside = p.with_clip_rect(frame.rect);
                    let corners = square(cx, cz, cx + 16.0, cz + 16.0);
                    inside.add(egui::Shape::convex_polygon(corners.clone(), Color32::from_white_alpha(28), Stroke::NONE));
                    inside.add(egui::Shape::closed_line(corners.clone(), Stroke::new(3.5_f32, Color32::from_black_alpha(200))));
                    inside.add(egui::Shape::closed_line(corners, Stroke::new(1.5_f32, Color32::from_rgb(245, 245, 245))));
                }
                // Ruler markers at the pointer (no length, so nothing, without rulers).
                let s = frame.to_screen(h);
                p.line_segment(
                    [pos2(s.x, top.top()), pos2(s.x, top.bottom())],
                    Stroke::new(1.5_f32, theme::accent()),
                );
                p.line_segment(
                    [pos2(left.left(), s.y), pos2(left.right(), s.y)],
                    Stroke::new(1.5_f32, theme::accent()),
                );
                s
            };
            let block = match picked {
                Some(k) => format!("{}, {}, {}", k.x, k.y, k.z),
                None => format!("{bx}, {bz}"),
            };
            let mut text = t!("map_view.chunk_position_2", value = bx.div_euclid(16), value2 = bz.div_euclid(16), block = block);
            if let Some((img, _)) = &self.image {
                if let Some(b) = atlas::biome_at(img, bx as i32, bz as i32) {
                    text.push_str(&t!("map_view.biome", value = pretty(&b)));
                }
                // The block highlighted itself (read from the real blocks where they are loaded);
                // else the top block of the column.
                let real = picked.and_then(|k| self.gpu.as_ref()?.block_at(k.x, k.y, k.z));
                let id = real.or_else(|| {
                    let (x, z) = (bx as i32 - img.min_x * 16, bz as i32 - img.min_z * 16);
                    (x >= 0 && z >= 0 && (x as usize) < img.width && (z as usize) < img.height).then(|| {
                        let i = z as usize * img.width + x as usize;
                        if img.over[i] != 0 { img.over[i] } else { img.blocks[i] }
                    })
                });
                if let Some(n) = id.filter(|_| picked.is_some()).and_then(world::block_name) {
                    let label = if real.is_some() { t!("common.block") } else { t!("map_view.top") };
                    text.push_str(&format!("\n{label}:  {}", pretty(n.split(['#', '@']).next().unwrap_or(&n))));
                    // Its block state, a property a line (as the game's F3 screen lists them).
                    if let Some(props) = real.and_then(world::block_props) {
                        for kv in props.split(',').filter(|s| !s.is_empty()) {
                            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                            text.push_str(&format!("\n    {k}:  {v}"));
                        }
                    }
                }
            }
            // (One line: a block's state after its name, a dot between the rest.)
            self.info = Some(text.replace("\n    ", ", ").replace(":  ", ": ").replace('\n', "    \u{b7}    "));
        }

        // Everything on the controls is drawn this much smaller in a narrow window.
        // (Docked: a row of five small icons, and under it the Slicer and Top-down.)
        let dock = self.dock;
        let ks = dock.map_or(((frame.rect.width() / 730.0).clamp(0.62, 1.0) * 50.0).round() / 50.0, |d| (d.width() / 220.0).clamp(0.8, 1.0));
        self.ui_k = ks;
        // Icons in the top-left corner that fold out: Search (going to a place) and View
        // (the view's options); in 3D, the way back to Top-down beside them.
        // Docked, the icons are the upper row, so nothing lies between one and the panel it folds
        // out above them.
        let icon = dock.map_or(44.0 * ks, |d| ((d.width() - 16.0) / 5.0).min(36.0));
        let step = dock.map_or(50.0 * ks, |_| icon + 4.0);
        let origin = dock.map_or(frame.rect.min + vec2(22.0 * ks, 22.0 * ks), |d| d.min);
        // Where a docked panel begins.
        let pop_top = dock.map_or(0.0, |d| (d.top() - 6.0 - self.pop_h).max(44.0));
        let search_icon = Rect::from_min_size(origin, Vec2::splat(icon));
        let search_open = self.fold_button(ui, 0, search_icon, t!("map_view.search_go_to_a_place_or_find_blocks_and"), ks);
        icons::paint(ui.painter(), Rect::from_center_size(search_icon.center(), Vec2::splat(20.0 * ks)), Icon::Search, theme::text());
        let view_icon = search_icon.translate(vec2(step, 0.0));
        let view_open = self.fold_button(ui, 1, view_icon, t!("map_view.view_options"), ks);
        icons::paint(ui.painter(), Rect::from_center_size(view_icon.center(), Vec2::splat(20.0 * ks)), Icon::Gear, theme::text());
        let mut corner_icons = vec![search_icon, view_icon];
        // Beside View, on the GPU: Lighting (the light and how far blocks reach) and in 3D Picking (what
        // the pointer stops at and shows), each its own button with its own panel.
        let gpu3d = self.gpu.is_some() && self.camera.is_some();
        let light_icon = view_icon.translate(vec2(step, 0.0));
        let pick_icon = light_icon.translate(vec2(step, 0.0));
        let light_open = gpu3d && self.fold_button(ui, 3, light_icon, t!("map_view.lighting_full_bright_the_time_of_day_how"), ks);
        if gpu3d {
            icons::paint(ui.painter(), Rect::from_center_size(light_icon.center(), Vec2::splat(20.0 * ks)), Icon::Sun, theme::text());
            corner_icons.push(light_icon);
        }
        let picking = gpu3d && frame.street;
        let pick_open = picking && self.fold_button(ui, 4, pick_icon, t!("map_view.picking_what_the_pointer_shows_and_stops"), ks);
        if picking {
            icons::paint(ui.painter(), Rect::from_center_size(pick_icon.center(), Vec2::splat(20.0 * ks)), Icon::Pointer, theme::text());
            corner_icons.push(pick_icon);
        }
        let last_icon = if picking {
            pick_icon
        } else if gpu3d {
            light_icon
        } else {
            view_icon
        };
        // (A docked panel lies over the tool's settings: clicks on it must not reach them.)
        if let Some(d) = dock.filter(|_| search_open || view_open || light_open || pick_open) {
            ui.interact(Rect::from_min_max(pos2(d.left(), pop_top), pos2(d.right(), d.top() - 6.0)), ui.id().with("pop-block"), Sense::click_and_drag());
            ui.painter().rect_filled(Rect::from_min_max(pos2(d.left() - 4.0, pop_top - 4.0), pos2(d.right() + 4.0, d.top() - 4.0)), theme::radius(6), theme::bg());
        }
        // (Not in Free Cam: its tabs say which camera is on.)
        let to_top_down = frame.street && self.task != Task::FreeCam;
        // The Slicer's width and the size of its text and of Top-down's beside it.
        let foot = dock.map_or((96.0 * ks, 14.0 * ks), |d| foot_row(ui, d.width(), to_top_down, ks));
        if to_top_down {
            let r = match dock {
                Some(d) => Rect::from_min_max(d.min + vec2(foot.0 + 6.0 * ks, icon + 6.0), pos2(d.right(), d.top() + icon + 6.0 + 30.0 * ks)),
                None => Rect::from_min_size(last_icon.right_top() + vec2(6.0 * ks, 0.0), vec2(124.0 * ks, 44.0 * ks)),
            };
            let resp = ui.interact(r, ui.id().with("street-back"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("map_view.back_to_the_top_down_view_or_scroll_out"));
            ui.memory_mut(|m| m.surrender_focus(resp.id));
            ui.painter().rect_filled(r, theme::radius(5), if resp.hovered() { theme::button_hover() } else { theme::deep() });
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.top_down"), theme::regular(foot.1), theme::text());
            if resp.clicked() {
                self.go_top_down();
            }
            corner_icons.push(r);
        }
        // The Locate bar (Search folded out), under the icons.
        // (Docked it is two rows: Block or Chunk with Locate, then X and Z.)
        let bar = match dock {
            Some(d) => Rect::from_min_size(pos2(d.left(), pop_top), vec2(d.width(), 80.0 * ks)),
            None => Rect::from_min_size(pos2(search_icon.left(), search_icon.bottom() + 6.0 * ks), vec2(384.0 * ks, 44.0 * ks)),
        };
        if search_open {
        self.fold_panel = Some(bar);
        ui.painter().rect_filled(bar, theme::radius(5), theme::deep());
        // Every part is the same height; a labelled part is a lighter cell beside a dark field.
        let cell = theme::cell();
        let field = theme::well();
        let h = 28.0 * ks;
        let y = if dock.is_some() { bar.top() + 8.0 * ks } else { bar.top() + (bar.height() - h) / 2.0 };
        let mut x = bar.left() + 8.0 * ks;
        let split = |ui: &Ui, r: Rect, cell_w: f32| {
            let r5 = 5;
            ui.painter().rect_filled(
                Rect::from_min_size(r.min, vec2(cell_w, h)),
                egui::CornerRadius { nw: r5, sw: r5, ne: 0, se: 0 },
                cell,
            );
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(r.left() + cell_w, r.top()), r.max),
                egui::CornerRadius { nw: 0, sw: 0, ne: r5, se: r5 },
                field,
            );
        };
        // Block / Chunk: a small square for blocks, a big one for chunks.
        let r = Rect::from_min_size(pos2(x, y), vec2(78.0 * ks, h));
        split(ui, r, 28.0 * ks);
        let resp = ui
            .interact(r, ui.id().with("loc-mode"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let side = if self.chunk_mode { 18.0 * ks } else { 8.0 * ks };
        ui.painter().rect_stroke(
            Rect::from_center_size(pos2(r.left() + 14.0 * ks, r.center().y), Vec2::splat(side)),
            // A small block would be a circle at the chunk's corner radius.
            theme::radius(if self.chunk_mode { 3 } else { 1 }),
            Stroke::new(1.3_f32 * ks, theme::strong()),
            StrokeKind::Inside,
        );
        ui.painter().text(
            pos2(r.left() + 28.0 * ks + 25.0 * ks, r.center().y),
            Align2::CENTER_CENTER,
            if self.chunk_mode { t!("map_view.chunk") } else { t!("common.block") },
            theme::regular(14.0 * ks),
            theme::strong(),
        );
        if resp.clicked() {
            self.chunk_mode = !self.chunk_mode;
        }
        // Where the Locate button goes, and X and Z.
        let after_mode = r.right() + 6.0 * ks;
        let (axis_y, axis_w) = if dock.is_some() { (y + h + 8.0 * ks, (bar.width() - 22.0 * ks) / 2.0) } else { (y, 84.0 * ks) };
        x = if dock.is_some() { bar.left() + 8.0 * ks } else { after_mode };
        for (axis, label) in [(0, "X"), (1, "Z")] {
            let r = Rect::from_min_size(pos2(x, axis_y), vec2(axis_w, h));
            split(ui, r, 22.0 * ks);
            ui.painter().text(
                pos2(r.left() + 11.0 * ks, r.center().y),
                Align2::CENTER_CENTER,
                label,
                theme::regular(14.0 * ks),
                theme::strong(),
            );
            let value = Rect::from_min_max(pos2(r.left() + 22.0 * ks + 4.0 * ks, r.top()), pos2(r.right() - 6.0 * ks, r.bottom()));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(value)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| {
                    let s = ui.style_mut();
                    for w in [
                        &mut s.visuals.widgets.inactive,
                        &mut s.visuals.widgets.hovered,
                        &mut s.visuals.widgets.active,
                    ] {
                        w.weak_bg_fill = Color32::TRANSPARENT;
                        w.bg_fill = Color32::TRANSPARENT;
                        w.bg_stroke = Stroke::NONE;
                    }
                    s.spacing.interact_size = vec2(1.0 * ks, h);
                    s.override_font_id = Some(theme::regular(14.0 * ks));
                    let v = if axis == 0 { &mut self.locate.0 } else { &mut self.locate.1 };
                    ui.add(egui::DragValue::new(v).speed(1.0 * ks));
                },
            );
            x = r.right() + 6.0 * ks;
        }
        let r = Rect::from_min_max(pos2(if dock.is_some() { after_mode } else { x }, y), pos2(bar.right() - 8.0 * ks, y + h));
        let resp = ui
            .interact(r, ui.id().with("loc-go"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(
            r,
            theme::radius(5),
            if resp.hovered() { theme::button_hover() } else { theme::button() },
        );
        ui.painter().rect_stroke(
            r,
            theme::radius(5),
            Stroke::new(1.0_f32 * ks, theme::border()),
            StrokeKind::Inside,
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(r.left() + 20.0 * ks, r.center().y), Vec2::splat(16.0 * ks)),
            Icon::Search,
            theme::strong(),
        );
        ui.painter().text(
            pos2(r.left() + 40.0 * ks, r.center().y),
            Align2::LEFT_CENTER,
            t!("map_view.locate"),
            theme::regular(14.0 * ks),
            theme::strong(),
        );
        if resp.clicked() {
            let k = if self.chunk_mode { 16.0 } else { 1.0 };
            self.forget_places();
            self.center = vec2(
                self.locate.0 as f32 * k + if self.chunk_mode { 8.0 } else { 0.5 },
                self.locate.1 as f32 * k + if self.chunk_mode { 8.0 } else { 0.5 },
            );
            self.zoom = self.zoom.max(2.0);
            self.momentum = Vec2::ZERO;
            self.pending_zoom = 0.0;
            // (Not fitted to the whole map when its picture arrives: this is where it is to be.)
            self.fitted = true;
            if self.chunk_mode {
                self.pick_chunks(vec![(self.locate.0 as i32, self.locate.1 as i32)]);
            }
        }
        }
        let bar = if search_open {
            let find = self.find_panel(ui, pos2(bar.left(), bar.bottom() + 6.0 * ks), bar.width(), ks);
            let both = bar.union(find);
            self.fold_panel = Some(both);
            if dock.is_some() && (both.height() - self.pop_h).abs() > 1.0 {
                self.pop_h = both.height();
                ui.ctx().request_repaint();
            }
            both
        } else {
            Rect::NOTHING
        };
        // Top right: the Slicer, and the dimension shown (an icon that folds out the three).
        let slicer_rect = match dock {
            Some(d) => Rect::from_min_size(d.min + vec2(0.0, icon + 6.0), vec2(foot.0, 30.0 * ks)),
            None => Rect::from_min_size(pos2(frame.rect.right() - 118.0 * ks, frame.rect.top() + 22.0 * ks), vec2(96.0 * ks, 44.0 * ks)),
        };
        let dims_icon = match dock {
            // (Next in the row: no gap where Lighting and Picking are not offered.)
            Some(_) => last_icon.translate(vec2(step, 0.0)),
            None => Rect::from_min_size(pos2(slicer_rect.left() - 50.0 * ks, slicer_rect.top()), Vec2::splat(44.0 * ks)),
        };
        let dims_open = self.fold_button(ui, 2, dims_icon, t!("map_view.dimension_overworld_nether_or_the_end"), ks);
        let now = DIMS.iter().position(|d| self.dimension == *d).unwrap_or(0);
        dim_tile(ui.painter(), Rect::from_center_size(dims_icon.center(), Vec2::splat(30.0 * ks)), now);
        corner_icons.push(dims_icon);
        // (Three tiles 48 apart from 4 in: 4 of margin on each side makes it 150 wide.)
        let dims_rect = Rect::from_min_size(pos2(dims_icon.right() - 150.0 * ks, dims_icon.bottom() + 6.0 * ks), vec2(150.0 * ks, 44.0 * ks));
        let dims_rect = match dock {
            Some(d) => Rect::from_min_size(pos2(d.left(), d.top() - 6.0 - 44.0 * ks), vec2(d.width(), 44.0 * ks)),
            None => dims_rect,
        };
        let dims_rect = if dims_open { dims_rect } else { Rect::NOTHING };
        if dims_open {
        self.fold_panel = Some(dims_rect);
        if dock.is_some() {
            ui.interact(dims_rect.expand(4.0), ui.id().with("dims-block"), Sense::click_and_drag());
            ui.painter().rect_filled(dims_rect.expand(4.0), theme::radius(6), theme::bg());
        }
        ui.painter()
            .rect_filled(dims_rect, theme::radius(5), theme::deep());
        for (i, d) in DIMS.iter().enumerate() {
            let r = Rect::from_min_size(
                // (In the middle, where the panel is wider than the three.)
                dims_rect.min + vec2((dims_rect.width() - 142.0 * ks) / 2.0 + i as f32 * 48.0 * ks, 4.0 * ks),
                vec2(46.0 * ks, 36.0 * ks),
            );
            let resp = ui
                .interact(r, ui.id().with(("dim", i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(match i {
                    0 => t!("common.overworld"),
                    1 => t!("common.nether"),
                    _ => t!("common.the_end"),
                });
            let selected = self.dimension == *d;
            if resp.hovered() && !selected {
                ui.painter()
                    .rect_filled(r, theme::radius(4), theme::button_hover());
            }
            if selected {
                ui.painter().rect_filled(r, theme::radius(4), theme::card());
                ui.painter().rect_stroke(
                    r,
                    theme::radius(4),
                    Stroke::new(1.2_f32 * ks, theme::accent()),
                    StrokeKind::Inside,
                );
            }
            dim_tile(
                ui.painter(),
                Rect::from_center_size(r.center(), Vec2::splat(30.0 * ks)),
                i,
            );
            if resp.clicked() && !selected {
                self.turn_to(d.to_string());
                self.fitted = false;
            }
        }
        }
        // The Slicer: a button that opens a panel with a track and two handles.
        // Only blocks between the handles are drawn.
        let border = theme::border();
        let open = self.slicer_open;
        // As tall as fits: down to the bottom of the map, or above the compass when it shows.
        let compass_room = if frame.street || frame.yaw != 0.0 { 84.0 * ks } else { 16.0 * ks };
        let panel_h = dock.map_or(frame.rect.bottom() - compass_room - slicer_rect.top(), |_| slicer_rect.bottom() - 60.0).clamp(170.0 * ks, if dock.is_some() { 450.0 * ks } else { 552.0 * ks });
        let size = vec2(slicer_rect.width(), if open { panel_h } else { slicer_rect.height() });
        // (Docked, it grows upward out of its button, which stays at its foot.)
        let upward = dock.is_some() && open;
        let panel = if upward {
            Rect::from_min_max(pos2(slicer_rect.left(), slicer_rect.bottom() - panel_h), slicer_rect.max)
        } else {
            Rect::from_min_size(slicer_rect.min, size)
        };
        // (What it covers must not be clicked or hovered through it.)
        if upward {
            ui.interact(panel, ui.id().with("slicer-block"), Sense::click_and_drag());
        }
        let header = if upward { slicer_rect } else { Rect::from_min_size(panel.min, slicer_rect.size()) };
        let resp = ui
            .interact(header, ui.id().with("slicer"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if open {
            ui.painter().rect_filled(panel, theme::radius(6), theme::bg());
            let (corners, line) = if upward {
                (egui::CornerRadius { nw: 0, ne: 0, sw: 6, se: 6 }, [header.left_top(), header.right_top()])
            } else {
                (egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, [header.left_bottom(), header.right_bottom()])
            };
            ui.painter().rect_filled(header, corners, theme::deep());
            ui.painter().line_segment(line, Stroke::new(1.0_f32 * ks, border));
            ui.painter().rect_stroke(
                panel,
                theme::radius(6),
                Stroke::new(1.0_f32 * ks, border),
                StrokeKind::Inside,
            );
        } else {
            ui.painter().rect_filled(
                header,
                theme::radius(5),
                if resp.hovered() { theme::button_hover() } else { theme::deep() },
            );
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(header.left_center() + vec2(22.0 * ks, 0.0), Vec2::splat(22.0 * ks)),
            Icon::Layers,
            theme::text(),
        );
        ui.painter().text(
            header.left_center() + vec2(40.0 * ks, 0.0),
            Align2::LEFT_CENTER,
            t!("map_view.slicer"),
            theme::regular(foot.1),
            theme::text(),
        );
        if resp.clicked() {
            self.slicer_open = !self.slicer_open;
        }
        if open {
            // (Its boxes and track are laid out from a title's foot to the panel's: with the title
            // below, from the panel's top to the title.)
            let (body, title) = if upward { (Rect::from_min_max(panel.min, header.right_top()), Rect::from_min_max(panel.min, panel.right_top())) } else { (panel, header) };
            self.slicer_panel(ui, body, title);
        }
        // Under the Locate bar: the map style on the flat map; in the street view a compass
        // (click to face north) and the way back to top-down.
        let mut extra = Vec::new();
        if (frame.street || frame.yaw != 0.0) && !(self.overview && self.camera.is_some()) {
            let k = ks;
            let compass = Rect::from_center_size(frame.rect.right_bottom() - vec2(44.0 * k, 44.0 * k), Vec2::splat(52.0 * k));
            let resp = ui
                .interact(compass, ui.id().with("street-compass"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(t!("map_view.face_north_n"));
            let c = compass.center();
            ui.painter().circle_filled(c, 26.0 * k, if resp.hovered() { theme::button_hover() } else { theme::deep() });
            ui.painter().circle_stroke(c, 26.0 * k, Stroke::new(1.0 * k, theme::border()));
            // North on screen: the needle turns with the camera.
            let (s, co) = self.yaw.sin_cos();
            let dir = vec2(-s, -co);
            let side = vec2(dir.y, -dir.x);
            let tip = c + dir * 18.0 * k;
            let tail = c - dir * 18.0 * k;
            ui.painter().add(egui::Shape::convex_polygon(vec![tip, c + side * 6.0 * k, c - side * 6.0 * k], Color32::from_rgb(220, 70, 60), Stroke::NONE));
            ui.painter().add(egui::Shape::convex_polygon(vec![tail, c - side * 6.0 * k, c + side * 6.0 * k], theme::text_muted(), Stroke::NONE));
            if resp.clicked() {
                self.yaw = 0.0;
            }
            extra.push(compass);
        }
        // A row of buttons under the Locate bar: back to Top-down (in 3D), the chunk grid, the
        // line along the land (in the 3D views) and the free camera (in 3D).
        // Laid out left to right under the Locate bar, onto a new row when the next does not fit.
        // (All in the View panel, folded out under its icon.)
        let pad = 8.0 * ks;
        let anchor = if light_open { light_icon } else if pick_open { pick_icon } else { view_icon };
        let (left, limit) = match dock {
            Some(d) => (d.left() + pad, d.right() - pad),
            None => (anchor.left() + pad, (frame.rect.right() - 12.0 * ks - pad).min(anchor.left() + 560.0 * ks)),
        };
        let top = if dock.is_some() { pop_top } else { anchor.bottom() + 6.0 * ks };
        let mut cursor = (left, top + pad);
        let panel_bg = ui.painter().add(egui::Shape::Noop);
        let extra_from = extra.len();
        let pill = |ui: &mut Ui, r: Rect, key: &str, on: bool, tip: &str| {
            let resp = ui.interact(r, ui.id().with(key), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
            // Never holding the keyboard, so Space (the free camera's up) cannot press it.
            ui.memory_mut(|m| m.surrender_focus(resp.id));
            ui.painter().rect_filled(r, theme::radius(5), if resp.hovered() { theme::button_hover() } else { theme::deep() });
            if on {
                ui.painter().rect_stroke(r, theme::radius(5), Stroke::new(1.2_f32 * ks, theme::accent()), StrokeKind::Inside);
            }
            resp
        };
        // (All one length: the panel's width where it is docked, else the longest one's.)
        let mut place = || {
            let w = if dock.is_some() { limit - left } else { 150.0 * ks };
            if cursor.0 + w > limit && cursor.0 > left {
                cursor = (left, cursor.1 + 38.0 * ks);
            }
            let r = Rect::from_min_size(pos2(cursor.0, cursor.1), vec2(w, 32.0 * ks));
            cursor.0 = r.right() + 6.0 * ks;
            r
        };
        if view_open || light_open || pick_open {
        // View: what is drawn over the map, and the camera.
        if view_open {
            let r = place();
            let resp = pill(ui, r, "chunk-grid", self.chunk_grid, t!("map_view.show_the_chunk_borders_as_the_games_f3_g"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.chunk_grid"), theme::regular(14.0 * ks), if self.chunk_grid { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.chunk_grid = !self.chunk_grid;
            }
            extra.push(r);
        }
        if view_open && frame.street {
            let r = place();
            let resp = pill(ui, r, "land-outline", self.land_outline, t!("map_view.also_draw_each_chunks_edge_along_the_top"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.land_outline"), theme::regular(14.0 * ks), if self.land_outline { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.land_outline = !self.land_outline;
            }
            extra.push(r);
        }
        // Picking: the cards of what mobs and containers hold, and mobs' name tags.
        if pick_open {
            let r = place();
            let resp = pill(ui, r, "show-details", self.show_details, t!("map_view.show_what_mobs_and_containers_hold_when"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.show_details"), theme::regular(14.0 * ks), if self.show_details { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.show_details = !self.show_details;
            }
            extra.push(r);
        }
        // Lighting: the light (Full Bright to see into dark places) and how far the blocks reach.
        if light_open {
            let r = place();
            let resp = pill(ui, r, "full-bright", self.full_bright, t!("map_view.draw_everything_evenly_lit_to_see_into"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.full_bright"), theme::regular(14.0 * ks), if self.full_bright { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.full_bright = !self.full_bright;
            }
            extra.push(r);
            let r = place();
            let resp = pill(ui, r, "time-of-day", false, t!("map_view.the_time_of_day_the_light_is_for_the"));
            let label = match self.time_of_day {
                TimeOfDay::World => t!("map_view.time_world", value = if self.daylight() < 0.6 { t!("map_view.night") } else { t!("map_view.day") }),
                TimeOfDay::Day => t!("map_view.time_day").to_string(),
                TimeOfDay::Night => t!("map_view.time_night").to_string(),
            };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, theme::regular(14.0 * ks), theme::text());
            if resp.clicked() {
                self.time_of_day = match self.time_of_day {
                    TimeOfDay::World => TimeOfDay::Day,
                    TimeOfDay::Day => TimeOfDay::Night,
                    TimeOfDay::Night => TimeOfDay::World,
                };
            }
            extra.push(r);
            let r = place();
            let resp = pill(ui, r, "render-distance", false, t!("map_view.how_many_chunks_around_the_camera_are"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.distance", render_distance = self.render_distance), theme::regular(14.0 * ks), theme::text());
            if resp.clicked() {
                const STEPS: [i32; 3] = [32, 48, 64];
                let next = STEPS.iter().position(|s| *s == self.render_distance).map_or(0, |i| (i + 1) % STEPS.len());
                self.render_distance = STEPS[next];
            }
            extra.push(r);
        }
        // Picking: the pointer stops at water and lava too, to select them.
        if pick_open {
            let r = place();
            let resp = pill(ui, r, "pick-liquids", self.pick_liquids, t!("map_view.let_the_pointer_stop_at_water_and_lava_to"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.water_lava"), theme::regular(14.0 * ks), if self.pick_liquids { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.pick_liquids = !self.pick_liquids;
            }
            extra.push(r);
        }
        // Picking: barriers (by their icon, as the game shows them), or not.
        if pick_open {
            let r = place();
            let resp = pill(ui, r, "barriers", self.show_barriers, t!("map_view.show_barrier_blocks_by_their_icon_and_let"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.barriers"), theme::regular(14.0 * ks), if self.show_barriers { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.show_barriers = !self.show_barriers;
            }
            extra.push(r);
        }
        if view_open && frame.street {
            let r = place();
            let resp = pill(ui, r, "chunk-highlight", self.chunk_highlight, t!("map_view.outline_the_chunk_under_the_pointer_the"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.chunk_highlight"), theme::regular(14.0 * ks), if self.chunk_highlight { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.chunk_highlight = !self.chunk_highlight;
            }
            extra.push(r);
        }
        if view_open && self.camera.is_some() {
            let r = place();
            let resp = pill(ui, r, "overview", self.overview, t!("map_view.a_small_map_from_above_showing_where_the"));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t!("map_view.overview"), theme::regular(14.0 * ks), if self.overview { theme::text() } else { theme::text_muted() });
            if resp.clicked() {
                self.overview = !self.overview;
            }
            extra.push(r);
        }
        }
        // The View panel's background, behind its buttons.
        if (view_open || light_open || pick_open) && extra.len() > extra_from {
            let mut r = extra[extra_from];
            for e in &extra[extra_from..] {
                r = r.union(*e);
            }
            let r = r.expand(pad);
            ui.painter().set(panel_bg, egui::Shape::rect_filled(r, theme::radius(6), theme::deep_alpha(235)));
            if dock.is_some() && (r.height() - self.pop_h).abs() > 1.0 {
                self.pop_h = r.height();
                ui.ctx().request_repaint();
            }
            self.fold_panel = Some(r);
            extra.push(r);
        }
        if self.camera.is_some() && self.overview {
            if let Some(r) = self.overview_inset(ui, frame, ks) {
                extra.push(r);
            }
        }
        extra.extend(corner_icons);
        // Which stage the map is showing, small in the corner: the Biome Atlas or the shaded
        // Terrain far out, the Top-down 3D view zoomed in, and the tilted 3D view.
        let stage = if frame.street {
            "3D"
        } else if self.camera.is_some() {
            t!("map_view.top_down_2")
        } else if frame.zoom < (ATLAS_FULL + ATLAS_END) * 0.5 {
            t!("map_view.biomes")
        } else {
            t!("map_view.terrain")
        };
        let tag = ui.painter().layout_no_wrap(stage.to_string(), theme::regular(11.0), theme::text_muted());
        let at = pos2(frame.rect.left() + 8.0, frame.rect.bottom() - 8.0 - tag.size().y);
        let back = Rect::from_min_size(at - vec2(5.0, 2.0), tag.size() + vec2(10.0, 4.0));
        ui.painter().rect_filled(back, theme::radius(3), theme::deep_alpha(190));
        ui.painter().galley(at, tag, theme::text_muted());
        // (What is selected, the brush's and the paste's settings: in the World Explorer's toolbar.)
        let pointer = ui.input(|i| i.pointer.hover_pos());
        self.over_controls = pointer.is_some_and(|p| {
            [bar, dims_rect, panel].iter().chain(extra.iter()).any(|r| r.expand(2.0).contains(p))
        });        if to_gpu {
            let lines = crate::street_view::take_lines();
            if let Some(w) = &self.gpu {
                w.set_lines(lines);
            }
        } else if let Some(w) = &self.gpu {
            w.set_lines(Vec::new());
        }
        // The map's buttons never keep the keyboard (Space, the free camera's up, would press them).
        let base = ui.id();
        ui.memory_mut(|m| {
            for key in ["loc-mode", "loc-go", "slicer", "street-compass"] {
                m.surrender_focus(base.with(key));
            }
            for i in 0..DIMS.len() {
                m.surrender_focus(base.with(("dim", i)));
            }
        });
        // The free camera's speed, or how far the lens is zoomed in while it is.
        if frame.street && (self.noclip || self.lens > 1.01) {
            let text = if self.noclip { t!("map_view.fly_speed", speed = format!("{:.1}", self.fly_speed)) } else { t!("map_view.zoom", lens = format!("{:.1}", self.lens)) };
            let galley = ui.painter().layout_no_wrap(text, theme::regular(13.0), theme::text());
            // (Under the note that the map or the blocks are loading, when that is shown.)
            let at = pos2(frame.rect.center().x - galley.size().x / 2.0, frame.rect.top() + 14.0 + if self.top_note { 36.0 } else { 0.0 });
            let back = Rect::from_min_size(at - vec2(10.0, 5.0), galley.size() + vec2(20.0, 10.0));
            ui.painter().rect_filled(back, theme::radius(5), theme::deep_alpha(210));
            ui.painter().galley(at, galley, theme::text());
        }
    }

    /// The open Slicer: upper and lower Y boxes around a track with a handle for each limit.
    fn slicer_panel(&mut self, ui: &mut Ui, panel: Rect, header: Rect) {
        let ks = self.ui_k;
        let cell = theme::cell();
        let handle = Color32::from_rgb(45, 194, 115);
        let mut changed = false;
        let x0 = panel.left() + 9.0 * ks;
        let top_box = Rect::from_min_size(pos2(x0, header.bottom() + 12.0 * ks), vec2(75.0 * ks, 27.0 * ks));
        let bottom_box = Rect::from_min_size(pos2(x0, panel.bottom() - 12.0 * ks - 27.0 * ks), vec2(75.0 * ks, 27.0 * ks));
        let track = Rect::from_min_max(
            pos2(x0, top_box.bottom() + 10.0 * ks),
            pos2(x0 + 47.0 * ks, bottom_box.top() - 10.0 * ks),
        );
        // Pixels along the track for its 384 heights, and the least the handles may come apart
        // (in heights) so they never sit on each other.
        let span = (track.height() - 26.0 * ks).max(1.0 * ks);
        let gap = 1;
        // The two Y boxes: a lighter cell holding the letter, a dark field with the number.
        for (r, upper) in [(top_box, true), (bottom_box, false)] {
            ui.painter().rect_filled(
                Rect::from_min_size(r.min, vec2(22.0 * ks, r.height())),
                egui::CornerRadius { nw: 5, sw: 5, ne: 0, se: 0 },
                cell,
            );
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(r.left() + 22.0 * ks, r.top()), r.max),
                egui::CornerRadius { nw: 0, sw: 0, ne: 5, se: 5 },
                theme::deep(),
            );
            ui.painter().text(
                pos2(r.left() + 11.0 * ks, r.center().y),
                Align2::CENTER_CENTER,
                "Y",
                theme::regular(14.0 * ks),
                theme::strong(),
            );
            let (lo, hi) = if upper { ((self.slicer_min + gap).min(320), 320) } else { (-64, (self.slicer - gap).max(-64)) };
            let value = Rect::from_min_max(pos2(r.left() + 26.0 * ks, r.top()), pos2(r.right() - 6.0 * ks, r.bottom()));
            let slot = if upper { &mut self.slicer } else { &mut self.slicer_min };
            let resp = ui
                .scope_builder(
                    UiBuilder::new()
                        .max_rect(value)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        let s = ui.style_mut();
                        for w in [
                            &mut s.visuals.widgets.inactive,
                            &mut s.visuals.widgets.hovered,
                            &mut s.visuals.widgets.active,
                        ] {
                            w.weak_bg_fill = Color32::TRANSPARENT;
                            w.bg_fill = Color32::TRANSPARENT;
                            w.bg_stroke = Stroke::NONE;
                        }
                        s.spacing.interact_size = vec2(1.0 * ks, r.height());
                        s.override_font_id = Some(theme::regular(14.0 * ks));
                        ui.add(egui::DragValue::new(slot).range(lo..=hi).speed(1.0 * ks))
                    },
                )
                .inner;
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                changed = true;
            }
        }
        // The track, its ticks and the two handles.
        let y_of = |v: i32| track.top() + 13.0 * ks + (320 - v) as f32 / 384.0 * span;
        let v_of = |y: f32| {
            (320.0 - (y - track.top() - 13.0 * ks) / span * 384.0)
                .round()
                .clamp(-64.0, 320.0) as i32
        };
        ui.painter().rect_filled(track, theme::radius(6), theme::deep());
        for v in [320, 256, 128, 64, 0, -64] {
            let y = y_of(v);
            if ![320, -64].contains(&v) {
                ui.painter().line_segment(
                    [pos2(track.center().x - 14.0 * ks, y), pos2(track.center().x + 14.0 * ks, y)],
                    Stroke::new(1.0_f32 * ks, theme::text_dim()),
                );
            }
            ui.painter().text(
                pos2(track.right() + 10.0 * ks, y),
                Align2::LEFT_CENTER,
                v.to_string(),
                theme::regular(12.0 * ks),
                Color32::from_rgb(130, 138, 150),
            );
        }
        for v in [self.slicer, self.slicer_min] {
            ui.painter().rect_filled(
                Rect::from_center_size(pos2(track.center().x, y_of(v)), vec2(35.0 * ks, 8.0 * ks)),
                theme::radius(4),
                handle,
            );
        }
        let resp = ui.interact(track, ui.id().with("slicer-track"), Sense::click_and_drag());
        // The handle nearer the pointer is the one that moves.
        let nearer = |me: &Self, y: f32| (y - y_of(me.slicer)).abs() <= (y - y_of(me.slicer_min)).abs();
        let set = |me: &mut Self, upper: bool, y: f32| {
            let v = v_of(y);
            // A handle stops against the other one.
            if upper {
                me.slicer = v.max(me.slicer_min + gap).min(320);
            } else {
                me.slicer_min = v.min(me.slicer - gap).max(-64);
            }
        };
        if resp.drag_started() {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                self.slicer_grab = Some(nearer(self, p.y));
            }
        }
        if resp.dragged() {
            if let (Some(upper), Some(p)) = (self.slicer_grab, resp.interact_pointer_pos()) {
                set(self, upper, p.y);
            }
        }
        if resp.drag_stopped() {
            self.slicer_grab = None;
            changed = true;
        } else if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let upper = nearer(self, p.y);
                set(self, upper, p.y);
                changed = true;
            }
        }
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if changed {
            self.applied_slicer = (self.slicer_min > -64 || self.slicer < 320)
                .then_some((self.slicer_min, self.slicer));
            self.invalidate();
            self.error = None;
        }
    }}

// ---------------------------------------------------------------------------------------------
// What a container or mob holds, shown by the pointer in the 3D view
// ---------------------------------------------------------------------------------------------

/// The most blocks from the brush's middle to its edge.
pub const BRUSH_MOST: i32 = 32;

/// The docked row with the Slicer and, `both`, Top-down beside it: the Slicer's width, and the size of both
/// texts. They are long in German or Dutch: the Slicer gets the width its text needs, and where the row is too
/// narrow for both, both are written smaller.
fn foot_row(ui: &Ui, width: f32, both: bool, ks: f32) -> (f32, f32) {
    let font = theme::regular(14.0 * ks);
    let slicer = crate::widgets::text_width(ui, t!("map_view.slicer"), &font);
    let top_down = if both { crate::widgets::text_width(ui, t!("map_view.top_down"), &font) } else { 0.0 };
    // (Its icon and edges, and the gap and the other's edges.)
    let (left, right) = (48.0 * ks, if both { 22.0 * ks } else { 0.0 });
    let smaller = ((width - left - right) / (slicer + top_down)).clamp(0.6, 1.0);
    ((left + slicer * smaller).max(96.0 * ks), 14.0 * ks * smaller)
}

/// What the box drawn in `MapView::box_mode` is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoxTool {
    /// Box Select: selecting, no more.
    #[default]
    Select,
    Fill,
    Replace,
    Biome,
}

/// What the Biome tool sets (see `MapView::biome`).
#[derive(Clone, Debug)]
pub struct BiomeChoice {
    /// A Java id.
    pub id: String,
    /// On every height, whatever the box's own.
    pub full: bool,
    /// This world keeps one biome for a whole column (Java before 1.15, Bedrock before 1.18, the
    /// console games), so the height does not matter.
    pub columns: bool,
}

impl Default for BiomeChoice {
    fn default() -> Self {
        BiomeChoice { id: "minecraft:plains".into(), full: false, columns: false }
    }
}

impl BiomeChoice {
    /// Whether the box is as tall as the world.
    pub fn every_height(&self) -> bool {
        self.full || self.columns
    }
}

/// The color a biome's box is drawn in: the biome's own, lightened where it is too dark to be seen
/// on the land.
fn biome_line(id: &str) -> Color32 {
    let c = crate::atlas::biome_color(id).map(f32::from);
    let light = 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let t = ((130.0 - light) / 255.0).max(0.0);
    let [r, g, b] = c.map(|v| (v + (255.0 - v) * t) as u8);
    Color32::from_rgb(r, g, b)
}

/// Painting with the brush (see `MapView::brush`).
#[derive(Clone, Debug)]
pub struct BrushMode {
    /// Blocks from the middle to the edge.
    pub radius: i32,
    pub sphere: bool,
    /// Its middle across is the middle of the chunk pointed at (its height, the block's).
    pub snap: bool,
    /// What it may paint over: anything, only terrain, or only terrain below the pointer.
    pub only: crate::edit::tools::BrushOnly,
}

impl Default for BrushMode {
    fn default() -> Self {
        BrushMode { radius: 2, sphere: true, snap: false, only: Default::default() }
    }
}

/// The height on the upright line through (x, z) = `at` nearest the ray from `eye` along `dir`
/// (what height the pointer is at, above or beside a box's floor, over air too).
fn height_on_line(eye: [f32; 3], dir: [f32; 3], at: [f32; 2]) -> f32 {
    // The line: (at.x, s, at.z), up; the ray: eye + t dir.
    let w0 = [at[0] - eye[0], -eye[1], at[1] - eye[2]];
    let b = dir[1];
    let c = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
    let d = w0[1];
    let e = dir[0] * w0[0] + dir[1] * w0[1] + dir[2] * w0[2];
    let denom = c - b * b;
    if denom.abs() < 1e-6 {
        return eye[1];
    }
    (b * e - c * d) / denom
}

#[cfg(test)]
mod height_tests {
    /// Looking at an upright line from the side: the height pointed at is where the ray
    /// passes it, above the eye, below it, or level.
    #[test]
    fn the_height_pointed_at_on_an_upright_line() {
        let eye = [0.0, 70.0, -10.0];
        for want in [60.0f32, 70.0, 95.0] {
            let d = [0.0, want - 70.0, 10.0];
            let n = (d[1] * d[1] + d[2] * d[2]).sqrt();
            let got = super::height_on_line(eye, [0.0, d[1] / n, d[2] / n], [0.0, 0.0]);
            assert!((got - want).abs() < 1e-3, "{got} vs {want}");
        }
    }
}

/// Placing the clipboard (see `MapView::paste`).
#[derive(Clone, Debug, Default)]
pub struct PasteMode {
    pub place: crate::edit::transform::Placement,
    /// How far the arrow keys moved it from under the pointer.
    pub nudge: [i32; 3],
    /// Its lowest north-west corner, once the pointer was over the land.
    pub at: Option<[i32; 3]>,
    /// Air in the clipboard is pasted too (else what is there stays).
    pub with_air: bool,
    /// Moving a box rather than pasting a copy: the box it came from, cleared as it is placed.
    pub move_from: Option<([i32; 3], [i32; 3])>,
}

/// Moving the selected mob or block (see `MapView::moving`): it follows the block under the
/// pointer (on top of it, locked to the block grid), and a click puts it there.
#[derive(Clone)]
pub struct MoveMode {
    pub what: MoveWhat,
    /// How far the arrow keys moved it from on top of the block under the pointer.
    nudge: [i32; 3],
    /// The block it would stand in, once the pointer was over the land.
    pub at: Option<[i32; 3]>,
}

impl MoveMode {
    pub fn new(what: MoveWhat) -> Self {
        MoveMode { what, nudge: [0; 3], at: None }
    }
}

/// What is being moved.
#[derive(Clone)]
pub enum MoveWhat {
    /// A mob (item, minecart...): its saved data, which says where it stands.
    Entity(Arc<mctk_nbt::Tag>),
    Block([i32; 3]),
}

/// What a click of the Place tool puts down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Block,
    Mob,
    /// An armor stand, an item frame, a minecart...
    Entity,
}

/// Placing a single block, mob or item (see `MapView::place`): what was picked from the one list
/// (`minecraft:stone`, `minecraft:diamond`, or `mob:minecraft:pig`), how many (items), and the
/// block it would stand on.
#[derive(Clone, Debug)]
pub struct PlaceMode {
    pub pick: String,
    pub at: Option<[i32; 3]>,
    /// For an item frame: which way it faces (the Facing byte: 2 north, 3 south, 4 west, 5 east),
    /// from the side of the block the camera sees.
    pub facing: Option<u8>,
    /// How often R turned the block.
    pub turns: usize,
}

impl Default for PlaceMode {
    fn default() -> Self {
        PlaceMode { pick: "minecraft:stone".into(), at: None, facing: None, turns: 0 }
    }
}

impl PlaceMode {
    /// A block, a mob or an item: a mob is marked in the pick, a block is told by the game's list.
    pub fn kind(&self) -> PlaceKind {
        if self.pick.starts_with("mob:") {
            PlaceKind::Mob
        } else if self.pick.starts_with("ent:") {
            PlaceKind::Entity
        } else {
            PlaceKind::Block
        }
    }

    /// The id picked, without the mark.
    pub fn id(&self) -> &str {
        self.pick.strip_prefix("mob:").or_else(|| self.pick.strip_prefix("ent:")).unwrap_or(&self.pick)
    }

    /// The block picked as it would be put down: its usual state, turned as often as asked.
    pub fn block(&self) -> mctk_java::BlockState {
        turned_by_hand(&crate::edit::states::default_state(self.id()), self.turns)
    }

    /// Whether what is picked can be turned: a block that looks another way for it.
    pub fn turnable(&self) -> bool {
        self.kind() == PlaceKind::Block && {
            let usual = crate::edit::states::default_state(self.id());
            turned_by_hand(&usual, 1) != usual
        }
    }
}

/// A block turned `n` times: a log or pillar stands, then lies along x, then along z; a block that
/// can look up and down too looks each way in turn; the rest go a quarter turn clockwise each time.
/// The same block when it has no way to turn.
fn turned_by_hand(s: &mctk_java::BlockState, n: usize) -> mctk_java::BlockState {
    let values = |key: &str| crate::edit::states::properties(&s.name).iter().find(|(k, _)| k == key).map(|(_, v)| v.as_slice());
    let order: Option<(&str, &[&str])> = if values("axis").is_some_and(|v| v.iter().any(|a| a == "y")) {
        Some(("axis", &["y", "x", "z"]))
    } else if values("facing").is_some_and(|v| v.iter().any(|f| f == "up" || f == "down")) {
        Some(("facing", &["north", "east", "south", "west", "up", "down"]))
    } else {
        None
    };
    let Some((key, order)) = order else {
        return crate::edit::transform::Placement { turns: (n % 4) as u8, mirror: false }.state(s);
    };
    let can = values(key).unwrap_or(&[]);
    let ways: Vec<&str> = order.iter().copied().filter(|w| can.iter().any(|c| c == w)).collect();
    let now = s.properties.get(key).and_then(|v| ways.iter().position(|w| w == v)).unwrap_or(0);
    match ways.get((now + n) % ways.len().max(1)) {
        Some(way) => s.clone().with(key, *way),
        None => s.clone(),
    }
}

/// Placing lingering potion clouds (see `MapView::cloud`): what the cloud is, and the block it
/// would stand on, once the pointer was over the land.
#[derive(Clone, Default)]
pub struct CloudMode {
    pub cloud: crate::cloud::Cloud,
    pub at: Option<[i32; 3]>,
}

/// What the user asked to move, and where to (see `MapView::move_request`).
pub enum MoveOrder {
    Entity { from: [f64; 3], to: [f64; 3] },
    Block { from: [i32; 3], to: [i32; 3] },
}

/// A turn asked for with the turn handle (see `MapView::rotate_request`).
pub enum RotateOrder {
    /// A mob (as it was before) to face `yaw` degrees.
    Entity { who: Arc<mctk_nbt::Tag>, yaw: f32 },
    /// A block's `facing` or `rotation` made `value`.
    Block { at: [i32; 3], key: &'static str, value: String },
    /// A box of blocks turned `turns` quarter turns clockwise about its middle (`stroke`: going on
    /// with a turn under way, one step to undo).
    Group { from: ([i32; 3], [i32; 3]), turns: u8, stroke: bool },
}

/// What the turn handle turns.
enum Turnable {
    /// A mob: where it stands, the radius of its ring, and the way it faces (yaw in degrees).
    Entity { pos: [f64; 3], radius: f32, yaw: f32 },
    /// A block: where, the property that turns it, each value it can take with the yaw it
    /// stands for, and the yaw it faces now.
    Block { at: [i32; 3], key: &'static str, faces: Vec<(String, f32)>, yaw: f32 },
    /// A box of several blocks: turned in quarter turns about its middle.
    Group { lo: [i32; 3], hi: [i32; 3] },
}

/// A turn being dragged: the yaw the handle shows, the last one sent (entity), the value last
/// chosen (block).
struct TurnDrag {
    yaw: f32,
    sent: Option<i32>,
    value: Option<String>,
    /// A turn of the box has been made (the ones after it are the same step to undo).
    applied: bool,
    /// The mob being turned, as it was before.
    who: Option<Arc<mctk_nbt::Tag>>,
    /// The box could not be turned (see `MapView::box_turned`).
    refused: bool,
}

/// Which way yaw 0 faces: south (+Z); a positive yaw turns toward the west.
fn yaw_dir(yaw: f32) -> (f32, f32) {
    let a = yaw.to_radians();
    (-a.sin(), a.cos())
}

/// The smallest angle between two yaws, in degrees.
fn yaw_gap(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// One lingering potion cloud to draw: where, how wide, the color of its particles, whether the
/// game shows them, the color of its edge when it has one (selected, moved or placed), and
/// whether it is a hologram (what a click would put there, not what is there).
struct CloudDraw {
    pos: [f32; 3],
    radius: f32,
    rgb: [u8; 3],
    visible: bool,
    ring: Option<Color32>,
    holo: bool,
}

/// The pack's pictures of the potion effect's particle (`particle/effect_0` biggest to
/// `effect_7` smallest), loaded once and kept while the pack stays the same (none: `None`s).
fn effect_frames(ctx: &egui::Context) -> std::sync::Arc<Vec<Option<egui::TextureHandle>>> {
    type Kept = (Vec<Option<std::path::PathBuf>>, std::sync::Arc<Vec<Option<egui::TextureHandle>>>, Instant);
    static KEPT: std::sync::Mutex<Option<Kept>> = std::sync::Mutex::new(None);
    let mut kept = KEPT.lock().expect("effect particle pictures");
    // (Whether the resource pack changed is looked at twice a second, not every frame: finding a file
    // in it takes a lock and a look at the disk.)
    if let Some((_, frames, at)) = kept.as_ref() {
        if at.elapsed().as_millis() < 500 {
            return frames.clone();
        }
    }
    let files: Vec<_> = (0..8).map(|i| icons::pack_texture(&format!("particle/effect_{i}.png"))).collect();
    if let Some((of, frames, at)) = kept.as_mut() {
        if *of == files {
            *at = Instant::now();
            return frames.clone();
        }
    }
    let frames = std::sync::Arc::new(files.iter().map(|f| icons::file_texture(ctx, f.as_deref()?)).collect::<Vec<_>>());
    *kept = Some((files, frames.clone(), Instant::now()));
    frames
}

/// One particle of a potion effect: the pack's picture for its age (little squares where the pack
/// has none), tinted by the effect's color.
fn stamp_particle(p: &egui::Painter, frames: &[Option<egui::TextureHandle>], at: Pos2, depth: f32, focal: f32, age: f32, rgb: [u8; 3], alpha: f32) {
    let tint = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (alpha.clamp(0.0, 1.0) * 255.0) as u8);
    match &frames[((age * 8.0) as usize).min(7)] {
        Some(tex) => {
            let size = (0.26 * focal / depth.max(0.1)).clamp(3.0, 24.0);
            p.image(tex.id(), Rect::from_center_size(at, Vec2::splat(size)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
        }
        None => {
            let size = (0.1 * focal / depth.max(0.1)).clamp(1.5, 8.0);
            p.rect_filled(Rect::from_center_size(at, Vec2::splat(size)), 0.0, tint);
        }
    }
}

/// A steady scatter of numbers for particle `i` (the same each frame): 0 to 1 for each `k`.
fn scatter(i: usize, k: u32) -> f32 {
    let mut x = (i as u32).wrapping_mul(2_654_435_761).wrapping_add(k.wrapping_mul(97_531));
    x ^= x >> 13;
    x = x.wrapping_mul(0x5bd1_e995);
    x ^= x >> 15;
    (x & 0xFFFF) as f32 / 65_535.0
}

/// A lingering potion cloud as it looks in the game: the particles of the potion effect drifting
/// up from the ground over the whole circle, each shrinking as it ages. Only what can be seen from
/// the camera is drawn (`seen` says whether a point can: walls hide the rest; asked for a few
/// spots over the circle, shared by the particles near them). A cloud whose particles the game
/// hides still shows them, fainter, so it can be found and edited. The block it stands in is
/// outlined as the pointer's block is; its edge too when `ring` is set. A hologram is cyan and
/// see-through.
fn draw_cloud(p: &egui::Painter, cam: &Camera, bounds: Rect, time: f64, c: &CloudDraw, seen: &mut dyn FnMut([f32; 3]) -> bool) {
    let r = c.radius.max(0.2);
    let tau = std::f32::consts::TAU;
    let pos = c.pos;
    let cell = [pos[0].floor(), pos[1].floor(), pos[2].floor()];
    // The block it stands in, outlined like the block the pointer is on (not through walls); a
    // hologram instead has the outline a cloud gets when it is pointed at or selected.
    if seen([cell[0] + 0.5, cell[1] + 0.5, cell[2] + 0.5]) {
        // (The outline a cloud gets when it is pointed at: white, cyan for a hologram.)
        let mut tag = mctk_nbt::Compound::new();
        tag.insert("id".into(), mctk_nbt::Tag::String("minecraft:area_effect_cloud".into()));
        let tag = with_pos(&mctk_nbt::Tag::Compound(tag), [pos[0] as f64, pos[1] as f64, pos[2] as f64]);
        let color = if c.holo { Color32::from_rgb(80, 220, 255) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 220) };
        crate::outline::boxed(p, cam, &tag, color);
        if let Some(color) = c.ring {
            let mut run: Vec<Pos2> = Vec::new();
            let mut runs: Vec<Vec<Pos2>> = Vec::new();
            for k in 0..=64 {
                let a = k as f32 / 64.0 * tau;
                match cam.project([pos[0] + r * a.cos(), pos[1] + 0.04, pos[2] + r * a.sin()]) {
                    Some((s, _)) => run.push(s),
                    None => runs.push(std::mem::take(&mut run)),
                }
            }
            runs.push(run);
            for run in runs.into_iter().filter(|r| r.len() > 1) {
                p.add(egui::Shape::line(run, Stroke::new(1.5_f32, color)));
            }
        }
    }
    let focal = cam.focal();
    let n = ((r * r * std::f32::consts::PI * 5.0) as usize).clamp(10, 160);
    // A hologram is cyan and see-through; one the game hides, fainter.
    let rgb = if c.holo { [(c.rgb[0] as u16 / 3 + 50) as u8, (c.rgb[1] as u16 / 3 + 150) as u8, (c.rgb[2] as u16 / 3 + 170) as u8] } else { c.rgb };
    let faint = if c.holo { 0.5 } else if c.visible { 1.0 } else { 0.45 };
    let frames = effect_frames(p.ctx());
    // Which spots of the circle can be seen from the camera, asked when first wanted.
    const G: usize = 5;
    let mut view: [Option<bool>; G * G] = [None; G * G];
    for i in 0..n {
        let (a, d) = (scatter(i, 1) * tau, scatter(i, 2).sqrt() * r);
        let life = 1.4 + scatter(i, 3);
        let age = ((time as f32 / life) + scatter(i, 4)).rem_euclid(1.0);
        let (x, z) = (pos[0] + a.cos() * d + (scatter(i, 5) - 0.5) * 0.3 * age, pos[2] + a.sin() * d + (scatter(i, 6) - 0.5) * 0.3 * age);
        let y = pos[1] + 0.05 + age * 0.7 + scatter(i, 7) * 0.12;
        let Some((s, depth)) = cam.project([x, y, z]) else { continue };
        if !bounds.contains(s) {
            continue;
        }
        // The spot of the circle it is over, and whether that is seen.
        let gx = (((x - (pos[0] - r)) / (2.0 * r) * G as f32) as usize).min(G - 1);
        let gz = (((z - (pos[2] - r)) / (2.0 * r) * G as f32) as usize).min(G - 1);
        let spot = *view[gz * G + gx].get_or_insert_with(|| {
            let (cx, cz) = (pos[0] - r + (gx as f32 + 0.5) * 2.0 * r / G as f32, pos[2] - r + (gz as f32 + 0.5) * 2.0 * r / G as f32);
            seen([cx, pos[1] + 0.4, cz])
        });
        if !spot {
            continue;
        }
        stamp_particle(p, &frames, s, depth, focal, age, rgb, (1.0 - age * 0.6) * 0.9 * faint);
    }
}
/// Where a mob (item, minecart...) stands, from its saved data.
pub fn tag_pos(e: &mctk_nbt::Tag) -> Option<[f64; 3]> {
    let l = e.get("Pos")?.as_list()?;
    let n = |i: usize| l.get(i).and_then(mctk_nbt::Tag::as_f64);
    Some([n(0)?, n(1)?, n(2)?])
}

/// The same for what may be a player, as their file has it. (Only Bedrock's players have a `DimensionId`.)
pub fn feet(c: &mctk_nbt::Compound) -> Option<[f64; 3]> {
    let l = c.get("Pos")?.as_list()?;
    let n = |i: usize| l.get(i).and_then(mctk_nbt::Tag::as_f64);
    let eyes = if c.contains_key("DimensionId") { mctk_convert::BEDROCK_PLAYER_EYE_HEIGHT } else { 0.0 };
    Some([n(0)?, n(1)? - eyes, n(2)?])
}

/// The saved data of a mob moved to stand at `to`.
fn with_pos(e: &mctk_nbt::Tag, to: [f64; 3]) -> mctk_nbt::Tag {
    let mut t = e.clone();
    if let Some(c) = t.as_compound_mut() {
        crate::edit::tools::set_entity_pos(c, to);
    }
    t
}

/// The saved data of a mob turned to face `yaw`.
fn with_yaw(e: &mctk_nbt::Tag, yaw: f32) -> mctk_nbt::Tag {
    let mut t = e.clone();
    if let Some(c) = t.as_compound_mut() {
        crate::edit::tools::set_yaw(c, yaw);
    }
    t
}

/// One slot of the card: what is in it, and the game's picture for it while empty.
struct CardSlot {
    item: Option<(String, i64)>,
    empty: Option<&'static str>,
}

/// A card of what something holds: its name (and what it is, when named), and rows of slots
/// laid out `cols` across.
struct Card {
    title: String,
    named: bool,
    kind: Option<String>,
    /// A mob's health (and the most it can have), armor points and status effects.
    stats: Option<CardStats>,
    /// Lines of text under the title: what a spawner spawns, what a potion does.
    lines: Vec<String>,
    grids: Vec<(usize, Vec<CardSlot>)>,
}

struct CardStats {
    health: f64,
    max: Option<f64>,
    armor: i64,
    effects: Vec<crate::mob_edit::Effect>,
}

/// An effect's level and time as the game's inventory shows them: "Speed II", "1:30".
fn effect_text(e: &crate::mob_edit::Effect) -> (String, String) {
    (crate::effects::effect_name(e), crate::effects::time_text(e.duration))
}

/// The slots of an item list: by each stack's `Slot` where it has one (from `first`), else in
/// order; `size` slots at least.
fn list_slots(list: Option<&mctk_nbt::Tag>, size: usize, first: i64) -> Vec<CardSlot> {
    let mut placed: Vec<(usize, (String, i64))> = Vec::new();
    for (k, t) in list.and_then(mctk_nbt::Tag::as_list).into_iter().flat_map(|l| l.iter()).enumerate() {
        let Some(c) = t.as_compound() else { continue };
        let Some(stack) = crate::mob_edit::stack_of(c) else { continue };
        let at = c.get("Slot").and_then(mctk_nbt::Tag::as_i64).map_or(k as i64, |s| s - first);
        if at >= 0 {
            placed.push((at as usize, stack));
        }
    }
    let n = placed.iter().map(|(at, _)| at + 1).max().unwrap_or(0).max(size);
    let mut out: Vec<CardSlot> = (0..n).map(|_| CardSlot { item: None, empty: None }).collect();
    for (at, s) in placed {
        out[at].item = Some(s);
    }
    out
}

/// How many slots a container block has, and how many across (by its block entity's id).
fn container_shape(id: &str) -> (usize, usize) {
    let n = id.trim_start_matches("minecraft:");
    match n {
        "hopper" => (5, 5),
        "dispenser" | "dropper" | "crafter" => (9, 3),
        "furnace" | "smoker" | "blast_furnace" => (3, 3),
        "brewing_stand" => (5, 5),
        "chiseled_bookshelf" => (6, 3),
        "campfire" | "soul_campfire" => (4, 4),
        "decorated_pot" | "jukebox" | "lectern" => (1, 1),
        _ => (27, 9),
    }
}

impl MapView {
    /// What the mob or container under the pointer holds, if anything.
    fn contents_card(&self) -> Option<Card> {
        let w = self.gpu.as_ref()?;
        if let Some(e) = &self.hover_entity {
            let c = e.as_compound()?;
            let id = mctk_convert::view::java_entity_id(c).unwrap_or_default();
            let name = crate::naming::mob_name(c);
            let mut grids = Vec::new();
            // What it wears and holds (living things and armor stands).
            if c.contains_key("MctkPlayer") {
                // A player wears what its inventory holds in slots 100 to 103 (feet to head), holds the
                // hotbar slot selected, and the off hand in -106.
                let inv = c.get("Inventory").and_then(mctk_nbt::Tag::as_list);
                let held = c.get("SelectedItemSlot").and_then(mctk_nbt::Tag::as_i64).unwrap_or(0);
                let slot = |n: i64| {
                    inv.into_iter()
                        .flat_map(|l| l.iter())
                        .filter_map(mctk_nbt::Tag::as_compound)
                        .find(|s| s.get("Slot").and_then(mctk_nbt::Tag::as_i64) == Some(n))
                        .and_then(crate::mob_edit::stack_of)
                };
                use crate::mob_edit::Slot;
                let gear: Vec<CardSlot> = [(Slot::Head, 103), (Slot::Chest, 102), (Slot::Legs, 101), (Slot::Feet, 100), (Slot::MainHand, held), (Slot::OffHand, -106)]
                    .into_iter()
                    .map(|(s, n)| CardSlot { item: slot(n), empty: Some(s.empty_picture()) })
                    .collect();
                grids.push((gear.len(), gear));
            } else if c.contains_key("Health") || id.ends_with("armor_stand") {
                let gear: Vec<CardSlot> = crate::mob_edit::equipment(c, None).into_iter().map(|(s, item)| CardSlot { item, empty: Some(s.empty_picture()) }).collect();
                if !gear.is_empty() {
                    grids.push((gear.len(), gear));
                }
            }
            // Its own inventory (villagers, piglins, allays) and a chest it carries (donkeys,
            // minecarts with chests: from slot 2 for the animals, past their saddle and armor).
            if c.contains_key("MctkPlayer") {
                // A player's: the pack, then the hotbar (what they wear and hold is above).
                let inv = c.get("Inventory").and_then(mctk_nbt::Tag::as_list);
                let slots = |from: i64, to: i64| -> Vec<CardSlot> {
                    (from..to)
                        .map(|n| CardSlot {
                            item: inv
                                .into_iter()
                                .flat_map(|l| l.iter())
                                .filter_map(mctk_nbt::Tag::as_compound)
                                .find(|s| s.get("Slot").and_then(mctk_nbt::Tag::as_i64) == Some(n))
                                .and_then(crate::mob_edit::stack_of),
                            empty: None,
                        })
                        .collect()
                };
                grids.push((9, slots(9, 36)));
                grids.push((9, slots(0, 9)));
            } else if c.contains_key("Inventory") {
                grids.push((9, list_slots(c.get("Inventory"), 0, 0)));
            }
            if c.contains_key("Items") {
                let first = if id.ends_with("minecart") || id.ends_with("boat") || id.ends_with("raft") { 0 } else { 2 };
                grids.push((9, list_slots(c.get("Items"), if first == 0 { 27 } else { 0 }, first)));
            }
            // An item frame's or a dropped item's one stack (and what it does, for a potion).
            let mut lines = Vec::new();
            if let Some(item) = c.get("Item").and_then(mctk_nbt::Tag::as_compound) {
                grids.push((1, vec![CardSlot { item: crate::mob_edit::stack_of(item), empty: None }]));
                lines = crate::effects::potion_lines(item);
            }
            grids.retain(|(_, g)| !g.is_empty());
            // A living thing's health, armor and status effects.
            let stats = crate::mob_edit::health(c).map(|health| CardStats {
                health,
                max: crate::mob_edit::max_health(c, &id),
                armor: crate::mob_edit::armor_points(c, &id, None),
                effects: crate::mob_edit::effects(c),
            });
            if grids.is_empty() && name.is_none() && stats.is_none() {
                return None;
            }
            return Some(Card { title: name.clone().unwrap_or_else(|| pretty(&id)), named: name.is_some(), kind: name.map(|_| pretty(&id)), stats, lines, grids });
        }
        let h = self.picked?;
        let be = w.block_entity_at(h.x, h.y, h.z)?;
        let c = be.as_compound()?;
        // A spawner: the mob it spawns (and the others it may pick from), how many at a time.
        if crate::mob_edit::is_spawner(c) {
            let mut lines = vec![match crate::mob_edit::spawner_mob(c) {
                Some(m) => t!("map_view.spawns", value = pretty(&m)),
                None => t!("map_view.spawns_nothing").to_string(),
            }];
            let others: Vec<String> = c
                .get("SpawnPotentials")
                .and_then(mctk_nbt::Tag::as_list)
                .into_iter()
                .flat_map(|l| l.iter())
                .filter_map(|p| {
                    let p = p.as_compound()?;
                    let data = p.get("data").or_else(|| p.get("Entity")).and_then(mctk_nbt::Tag::as_compound)?;
                    let e = data.get("entity").and_then(mctk_nbt::Tag::as_compound).unwrap_or(data);
                    e.get("id").and_then(mctk_nbt::Tag::as_str).map(pretty)
                })
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if others.len() > 1 {
                lines.push(t!("map_view.or", value = others.join(", ")));
            }
            let n = |k: &str| c.get(k).and_then(mctk_nbt::Tag::as_i64);
            if let (Some(count), Some(range)) = (n("SpawnCount"), n("RequiredPlayerRange")) {
                lines.push(t!("map_view.up_to_at_a_time_with_a_player_within", count = count, range = range));
            }
            return Some(Card { title: t!("map_view.monster_spawner").into(), named: false, kind: None, stats: None, lines, grids: Vec::new() });
        }
        // A beacon: its two powers (the first one's level), the pyramid it was saved with and what that
        // reaches, and its lock.
        if crate::mob_edit::is_beacon(c) {
            let (primary, secondary) = crate::mob_edit::beacon_powers(c);
            let levels = crate::mob_edit::beacon_levels(c);
            let (range, seconds, level) = crate::mob_edit::beacon_reach(levels, primary.as_deref(), secondary.as_deref());
            let shown = |e: &str| crate::item_picker::display_name(e);
            let mut lines = vec![
                match &primary {
                    Some(p) => t!("map_view.primary", value = shown(p), value2 = if level == 2 { t!("map_view.ii") } else { "" }),
                    None => t!("map_view.primary_none").to_string(),
                },
                match (&secondary, &primary) {
                    (Some(s), Some(p)) if s == p => t!("map_view.secondary_the_primary_again_makes_it").to_string(),
                    (Some(s), _) => t!("map_view.secondary", value = shown(s)),
                    _ => t!("map_view.secondary_none").to_string(),
                },
                t!("map_view.pyramid_of_4_levels", levels = levels),
                if levels > 0 { t!("map_view.reaches_blocks_each_renewal_lasts_s", range = range, seconds = seconds) } else { t!("map_view.not_active_no_pyramid_under_it").to_string() },
            ];
            let key = crate::mob_edit::lock(c);
            if !key.is_empty() {
                lines.push(t!("map_view.locked_with", key = key));
            }
            let name = crate::naming::mob_name(c);
            return Some(Card { title: name.clone().unwrap_or_else(|| t!("common.beacon").into()), named: name.is_some(), kind: name.map(|_| t!("common.beacon").to_string()), stats: None, lines, grids: Vec::new() });
        }
        if !c.contains_key("Items") {
            return None;
        }
        let id = mctk_convert::view::java_block_entity_id(c).unwrap_or_default();
        let (size, cols) = container_shape(&id);
        let mut slots = list_slots(c.get("Items"), size, 0);
        let mut name = crate::naming::mob_name(c);
        let mut double = false;
        // A large chest: both halves, the right half's first (as the game puts them).
        if let Some(block) = w.block_at(h.x, h.y, h.z) {
            let props = world::block_props(block).unwrap_or_default();
            let prop = |k: &str| props.split(',').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
            let half = prop("type");
            if half == "left" || half == "right" {
                // The other half is clockwise of the facing for the left half, else anticlockwise.
                let (dx, dz) = match (prop("facing").as_str(), half == "left") {
                    ("north", true) | ("south", false) => (1, 0),
                    ("south", true) | ("north", false) => (-1, 0),
                    ("east", true) | ("west", false) => (0, 1),
                    _ => (0, -1),
                };
                if let Some(other) = w.block_entity_at(h.x + dx, h.y, h.z + dz) {
                    if let Some(oc) = other.as_compound() {
                        let theirs = list_slots(oc.get("Items"), 27, 0);
                        slots = if half == "right" { slots.into_iter().chain(theirs).collect() } else { theirs.into_iter().chain(slots).collect() };
                        name = name.or_else(|| crate::naming::mob_name(oc));
                        double = true;
                    }
                }
            }
        }
        let kind = if double { t!("common.large_chest").to_string() } else { pretty(&id) };
        // (And the key that locks it, when it is locked.)
        let key = crate::mob_edit::lock(c);
        let lines = if key.is_empty() { Vec::new() } else { vec![t!("map_view.locked_with", key = key)] };
        Some(Card { title: name.clone().unwrap_or_else(|| kind.clone()), named: name.is_some(), kind: name.map(|_| kind), stats: None, lines, grids: vec![(cols, slots)] })
    }
}

/// Paints a [`Card`] beside the pointer, kept inside `bounds`.
fn paint_contents(p: &egui::Painter, bounds: Rect, pointer: Pos2, card: &Card) {
    const SLOT: f32 = 22.0;
    const PAD: f32 = 8.0;
    let title_font = if card.named { theme::italic(13.5) } else { theme::regular(13.5) };
    let title = p.layout_no_wrap(card.title.clone(), title_font, theme::text());
    let kind = card.kind.as_ref().map(|k| p.layout_no_wrap(k.clone(), theme::regular(11.5), theme::text_muted()));
    const LINE: f32 = 18.0;
    let grids_w = card.grids.iter().map(|(cols, s)| cols.min(&s.len()).max(&1) * SLOT as usize).max().unwrap_or(0) as f32;
    let grids_h: f32 = card.grids.iter().map(|(cols, s)| s.len().div_ceil((*cols).max(1)) as f32 * SLOT + 6.0).sum();
    // The kind sits beside the title, on its line.
    let head_h = title.size().y + 6.0;
    // Health and armor on one line, then a line per effect: its picture, name and time left.
    let small = theme::regular(12.0);
    let num = |v: f64| if (v - v.round()).abs() < 0.05 { format!("{}", v.round()) } else { format!("{v:.1}") };
    let health_text = card.stats.as_ref().map(|s| match s.max {
        Some(m) => format!("{} / {}", num(s.health), num(m)),
        None => num(s.health),
    });
    let effect_texts: Vec<(String, String)> = card.stats.iter().flat_map(|s| s.effects.iter().map(effect_text)).collect();
    let text_w = |t: &str| p.layout_no_wrap(t.to_string(), small.clone(), theme::text()).size().x;
    let stats_w = card.stats.as_ref().map_or(0.0, |s| {
        let line = 16.0 + text_w(health_text.as_deref().unwrap_or("")) + if s.armor > 0 { 14.0 + 16.0 + text_w(&s.armor.to_string()) } else { 0.0 };
        effect_texts.iter().map(|(n, t)| 20.0 + text_w(n) + 14.0 + text_w(t)).fold(line, f32::max)
    });
    let stats_h = card.stats.as_ref().map_or(0.0, |_| LINE * (1 + effect_texts.len()) as f32 + 6.0);
    let lines_w = card.lines.iter().map(|l| text_w(l)).fold(0.0, f32::max);
    let lines_h = if card.lines.is_empty() { 0.0 } else { LINE * card.lines.len() as f32 + 6.0 };
    let w = (title.size().x + kind.as_ref().map_or(0.0, |k| k.size().x + 8.0)).max(grids_w).max(stats_w).max(lines_w) + PAD * 2.0;
    let h = head_h + lines_h + stats_h + grids_h + PAD * 2.0 - 6.0;
    let mut at = pointer + vec2(18.0, 18.0);
    if at.x + w > bounds.right() - 4.0 {
        at.x = pointer.x - 18.0 - w;
    }
    if at.y + h > bounds.bottom() - 4.0 {
        at.y = pointer.y - 18.0 - h;
    }
    // A tall card that fits neither above nor below the pointer is kept inside the view (over the
    // pointer if it must), not left half out of it.
    at.x = at.x.min(bounds.right() - 4.0 - w).max(bounds.left() + 4.0);
    at.y = at.y.min(bounds.bottom() - 4.0 - h).max(bounds.top() + 4.0);
    let r = Rect::from_min_size(at, vec2(w, h));
    p.rect_filled(r, theme::radius(5), theme::deep_alpha(240));
    p.rect_stroke(r, theme::radius(5), Stroke::new(1.0_f32, theme::wash(28)), egui::StrokeKind::Inside);
    let mut y = r.top() + PAD;
    let title_h = title.size().y;
    let title_w = title.size().x;
    p.galley(pos2(r.left() + PAD, y), title, theme::text());
    if let Some(k) = kind {
        p.galley(pos2(r.left() + PAD + title_w + 8.0, y + title_h - k.size().y), k, theme::text_muted());
    }
    y += head_h;
    for l in &card.lines {
        p.text(pos2(r.left() + PAD, y + LINE / 2.0), Align2::LEFT_CENTER, l, small.clone(), theme::text());
        y += LINE;
    }
    if !card.lines.is_empty() {
        y += 6.0;
    }
    if let Some(s) = &card.stats {
        let left = r.left() + PAD;
        let mid = |y: f32| y + LINE / 2.0;
        // The game's own heart and armor pictures (a plain mark where the pack has none).
        let picture = |file: &str, at: Rect, fallback: Color32| {
            if icons::texture_ready(p, at, file) == Some(false) {
                p.circle_filled(at.center(), at.width() * 0.4, fallback);
            }
        };
        picture("gui/sprites/hud/heart/full.png", Rect::from_center_size(pos2(left + 6.0, mid(y)), vec2(12.0, 12.0)), theme::RED);
        let ht = health_text.clone().unwrap_or_default();
        let hw = text_w(&ht);
        p.text(pos2(left + 16.0, mid(y)), Align2::LEFT_CENTER, &ht, small.clone(), theme::text());
        if s.armor > 0 {
            let ax = left + 16.0 + hw + 14.0;
            picture("gui/sprites/hud/armor_full.png", Rect::from_center_size(pos2(ax + 6.0, mid(y)), vec2(12.0, 12.0)), theme::text_muted());
            p.text(pos2(ax + 16.0, mid(y)), Align2::LEFT_CENTER, s.armor.to_string(), small.clone(), theme::text());
        }
        y += LINE;
        for (e, (name, time)) in s.effects.iter().zip(&effect_texts) {
            let icon = Rect::from_center_size(pos2(left + 8.0, mid(y)), vec2(16.0, 16.0));
            if icons::texture_ready(p, icon, &crate::effects::icon_texture(&e.id)) == Some(false) {
                p.circle_filled(icon.center(), 5.0, theme::text_muted());
            }
            p.text(pos2(left + 20.0, mid(y)), Align2::LEFT_CENTER, name, small.clone(), theme::text());
            p.text(pos2(r.right() - PAD, mid(y)), Align2::RIGHT_CENTER, time, small.clone(), theme::text_muted());
            y += LINE;
        }
        y += 6.0;
    }
    for (cols, slots) in &card.grids {
        let cols = (*cols).max(1);
        for (i, s) in slots.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(r.left() + PAD + (i % cols) as f32 * SLOT, y + (i / cols) as f32 * SLOT), vec2(SLOT, SLOT)).shrink(1.0);
            // (On the light theme the tile is as pale as the card: a clearly darker gray there.)
            p.rect_filled(cell, theme::radius(2), if theme::is_light() { Color32::from_rgb(0xCB, 0xD0, 0xD8) } else { theme::tile() });
            let icon = cell.shrink(2.0);
            match &s.item {
                Some((id, count)) => {
                    // (Made by other threads: a player can carry dozens of things whose pictures are still to be got, and the
                    // view stood still until all of them were there.)
                    match icons::item_icon_ready(p, icon, id, Color32::WHITE) {
                        None => widgets::waiting_on(p, icon, id),
                        Some(true) => {}
                        Some(false) => {
                            p.rect_stroke(icon, theme::radius(2), Stroke::new(1.0_f32, theme::text_muted()), egui::StrokeKind::Inside);
                        }
                    }
                    if *count > 1 {
                        let t = count.to_string();
                        let at = cell.right_bottom() + vec2(0.0, 1.0);
                        p.text(at + vec2(1.0, 1.0), Align2::RIGHT_BOTTOM, &t, theme::regular(11.0), Color32::BLACK);
                        p.text(at, Align2::RIGHT_BOTTOM, &t, theme::regular(11.0), Color32::WHITE);
                    }
                }
                None => {
                    if let Some(file) = s.empty {
                        icons::texture_ready(p, icon, file);
                    }
                }
            }
        }
        y += slots.len().div_ceil(cols) as f32 * SLOT + 6.0;
    }
}
/// Paints sample cards (a mob's gear, a large chest) for looking at in a snapshot.
#[cfg(test)]
pub(crate) fn sample_cards(p: &egui::Painter, bounds: Rect) {
    let s = |id: &str, n: i64| CardSlot { item: Some((format!("minecraft:{id}"), n)), empty: None };
    let gear: Vec<CardSlot> = crate::mob_edit::Slot::ALL
        .iter()
        .map(|sl| CardSlot { item: matches!(sl, crate::mob_edit::Slot::Chest | crate::mob_edit::Slot::MainHand).then(|| (if *sl == crate::mob_edit::Slot::Chest { "minecraft:iron_chestplate" } else { "minecraft:iron_sword" }.to_string(), 1)), empty: Some(sl.empty_picture()) })
        .collect();
    let stats = CardStats {
        health: 15.0,
        max: Some(20.0),
        armor: 8,
        effects: vec![
            crate::mob_edit::Effect { id: "speed".into(), amplifier: 1, duration: 1800 },
            crate::mob_edit::Effect { id: "fire_resistance".into(), amplifier: 0, duration: -1 },
        ],
    };
    paint_contents(p, bounds, bounds.min + vec2(4.0, 4.0), &Card { title: "Bob".into(), named: true, kind: Some("Zombie".into()), stats: Some(stats), lines: Vec::new(), grids: vec![(6, gear)] });
    let mut chest: Vec<CardSlot> = (0..54).map(|_| CardSlot { item: None, empty: None }).collect();
    chest[0] = s("diamond", 12);
    chest[5] = s("oak_log", 64);
    chest[30] = s("golden_apple", 1);
    paint_contents(p, bounds, bounds.min + vec2(4.0, 170.0), &Card { title: "Large Chest".into(), named: false, kind: None, stats: None, lines: Vec::new(), grids: vec![(9, chest)] });
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    fn view() -> MapView {
        MapView::new(PathBuf::from("no-such-world"), Edition::Java)
    }

    /// Only the hand turns the camera. The pointer is held at the middle of the view meanwhile, and the way it was put there
    /// turned it too in a frame in which the hand lay still: the view jumped at the click. It is back where the button went
    /// down once that is let go, and out of sight till then.
    #[test]
    fn a_look_goes_by_the_hand_alone() {
        use egui::{CursorIcon, Event, Modifiers, PointerButton};
        let ctx = egui::Context::default();
        theme::install(&ctx);
        icons::install_textures(&ctx);
        let mut m = view();
        (m.tilt, m.error) = (1.0, Some("no world".into()));
        // What the window is told: where to put the pointer, and how it is to look.
        let time = std::cell::Cell::new(0.0);
        let frame = |m: &mut MapView, modifiers: Modifiers, events: Vec<Event>| {
            time.set(time.get() + 0.006);
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(time.get()), modifiers, events, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    let f = m.show_map(ui, true);
                    m.show_chrome(ui, &f);
                });
            });
            let put = out.viewport_output[&egui::ViewportId::ROOT].commands.iter().filter_map(|c| if let egui::ViewportCommand::CursorPosition(p) = c { Some(*p) } else { None }).last();
            (put, out.platform_output.cursor_icon)
        };
        let press = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        let hand = |x: f32| Event::MouseMoved(vec2(x, 0.0));
        let at = pos2(200.0, 150.0);
        for (button, held) in [(PointerButton::Secondary, Modifiers::NONE), (PointerButton::Primary, Modifiers::ALT)] {
            (m.yaw, m.center) = (1.0, vec2(5.0, 6.0));
            frame(&mut m, held, vec![Event::PointerMoved(at)]);
            frame(&mut m, held, vec![press(at, button, true)]);
            let (put, icon) = frame(&mut m, held, vec![Event::PointerMoved(at + vec2(10.0, 0.0)), hand(10.0)]);
            let middle = put.expect("the pointer is held");
            assert!(icon == CursorIcon::None && middle.distance(at) > 200.0);
            assert!((m.yaw - 1.06).abs() < 1e-4, "ten points of the hand: {}", m.yaw);
            let turned = (m.yaw, m.pitch_hand);
            frame(&mut m, held, vec![Event::PointerMoved(middle)]);
            frame(&mut m, held, vec![]);
            assert_eq!((m.yaw, m.pitch_hand), turned, "the hand lay still");
            frame(&mut m, held, vec![Event::PointerMoved(middle + vec2(5.0, 0.0)), hand(5.0)]);
            assert!((m.yaw - 1.09).abs() < 1e-4, "{}", m.yaw);
            // Let go: back, unseen till it is there. (Alt first: the rest of the drag is not one of the map.)
            if button == PointerButton::Primary {
                assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(middle)]), (Some(at), CursorIcon::None));
                frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at)]);
                frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at + vec2(30.0, 0.0)), hand(30.0)]);
                frame(&mut m, Modifiers::NONE, vec![press(at, button, false)]);
            } else {
                assert_eq!(frame(&mut m, held, vec![press(middle, button, false)]), (Some(at), CursorIcon::None));
                assert_eq!(frame(&mut m, held, vec![Event::PointerMoved(at)]).0, None);
            }
            assert_ne!(frame(&mut m, Modifiers::NONE, vec![]).1, CursorIcon::None);
            assert!((m.yaw - 1.09).abs() < 1e-4 && m.center == vec2(5.0, 6.0) && !m.looking && !m.looked);
        }
        // The window loses the focus meanwhile: the pointer is free, also when the focus is back (that the button was let go
        // of elsewhere is not known here), till the button goes down again.
        (m.yaw, m.center) = (1.0, vec2(5.0, 6.0));
        let look = [Event::PointerMoved(at + vec2(10.0, 0.0)), hand(10.0)];
        frame(&mut m, Modifiers::NONE, vec![press(at, PointerButton::Secondary, true)]);
        assert_ne!(frame(&mut m, Modifiers::NONE, look.to_vec()).0, None);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::WindowFocused(false)]).0, Some(at));
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at + vec2(50.0, 0.0))]).0, None);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::WindowFocused(true), Event::PointerMoved(at + vec2(90.0, 0.0)), hand(40.0)]).0, None);
        assert!((m.yaw - 1.06).abs() < 1e-4 && m.center == vec2(5.0, 6.0), "{} {:?}", m.yaw, m.center);
        frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at), press(at, PointerButton::Secondary, true)]);
        assert_ne!(frame(&mut m, Modifiers::NONE, look.to_vec()).0, None);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![press(at, PointerButton::Secondary, false)]).0, Some(at));
        assert!((m.yaw - 1.12).abs() < 1e-4, "{}", m.yaw);
        // The same, and then the left button: it moves the map as ever, and nothing turns.
        frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at), press(at, PointerButton::Secondary, true)]);
        assert_ne!(frame(&mut m, Modifiers::NONE, look.to_vec()).0, None);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::WindowFocused(false)]).0, Some(at));
        for _ in 0..2 {
            frame(&mut m, Modifiers::NONE, vec![Event::WindowFocused(true), Event::PointerMoved(at), press(at, PointerButton::Primary, true)]);
            assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at + vec2(30.0, 0.0)), hand(30.0)]).0, None);
            frame(&mut m, Modifiers::NONE, vec![press(at + vec2(30.0, 0.0), PointerButton::Primary, false)]);
        }
        assert!((m.yaw - 1.18).abs() < 1e-4 && m.center != vec2(5.0, 6.0), "{} {:?}", m.yaw, m.center);
        // Minimized meanwhile: nothing is drawn, so the map hears of it only by the frames it was not in.
        m.yaw = 1.0;
        frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at), press(at, PointerButton::Secondary, true)]);
        assert_ne!(frame(&mut m, Modifiers::NONE, look.to_vec()).0, None);
        let _ = ctx.run(egui::RawInput { time: Some(time.get()), events: vec![Event::WindowFocused(false)], ..Default::default() }, |_| {});
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::WindowFocused(true), Event::PointerMoved(at + vec2(90.0, 0.0)), hand(40.0)]).0, Some(at));
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at), hand(-90.0)]).0, None);
        assert!((m.yaw - 1.06).abs() < 1e-4, "{}", m.yaw);
        frame(&mut m, Modifiers::NONE, vec![press(at, PointerButton::Secondary, false)]);
        // The button down and the focus gone in one slow frame. (And the other way round it is a press like any other.)
        let down = press(at, PointerButton::Secondary, true);
        for (events, held) in [(vec![down.clone(), Event::WindowFocused(false)], false), (vec![Event::WindowFocused(false), Event::WindowFocused(true), down], true)] {
            m.yaw = 1.0;
            frame(&mut m, Modifiers::NONE, events);
            assert_eq!(frame(&mut m, Modifiers::NONE, look.to_vec()).0.is_some(), held);
            assert!((m.yaw - if held { 1.06 } else { 1.0 }).abs() < 1e-4, "{}", m.yaw);
            frame(&mut m, Modifiers::NONE, vec![press(at, PointerButton::Secondary, false)]);
        }
        // A pen tells only where it is: the view goes by that, and the pointer is left with it.
        m.yaw = 1.0;
        frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at)]);
        frame(&mut m, Modifiers::NONE, vec![press(at, PointerButton::Secondary, true)]);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at + vec2(10.0, 0.0))]).0, None);
        assert_eq!(frame(&mut m, Modifiers::NONE, vec![Event::PointerMoved(at + vec2(20.0, 0.0))]).0, None);
        assert!((m.yaw - 1.12).abs() < 1e-4, "{}", m.yaw);
    }

    /// The palette is never empty, a plain choice makes it that one block, and adding mixes (the same
    /// block twice is twice as much of it).
    #[test]
    fn the_palette_always_has_a_block() {
        let mut m = view();
        let names = |m: &MapView| m.block_palette.iter().map(|s| s.name.trim_start_matches("minecraft:").to_string()).collect::<Vec<_>>();
        let block = |id: &str| mctk_java::BlockState::new(format!("minecraft:{id}"));
        assert_eq!(names(&m), ["stone"]);
        m.unmix_block(0);
        assert_eq!(names(&m), ["stone"], "the last one stays");
        m.mix_block(block("dirt"));
        m.mix_block(block("dirt"));
        assert_eq!(names(&m), ["stone", "dirt", "dirt"]);
        m.unmix_block(0);
        m.unmix_block(7);
        assert_eq!(names(&m), ["dirt", "dirt"]);
        m.choose_block(block("air"));
        assert_eq!(names(&m), ["air"]);
        assert_eq!(m.recent_blocks, ["minecraft:dirt"], "air has a place of its own");
    }

    /// The Biome tool's box goes by whole cells of 4 blocks and stays in the world; the others take
    /// a box as it is.
    #[test]
    fn a_box_is_taken_as_the_tool_needs_it() {
        let mut m = view();
        m.sel_box = Some(([-1, 62, -5], [-1, 62, 3]));
        m.start_box_tool(BoxTool::Fill);
        assert_eq!(m.sel_box, Some(([-1, 62, -5], [-1, 62, 3])));
        m.start_box_tool(BoxTool::Biome);
        assert_eq!(m.sel_box, Some(([-4, 60, -8], [-1, 63, 3])));
        m.biome.full = true;
        assert_eq!(m.fitted(([0, 5, 0], [0, 5, 0])), ([0, -64, 0], [3, 319, 3]));
        // (A world with one biome for a whole column takes every height, whatever was chosen.)
        (m.biome.full, m.biome.columns, m.heights) = (false, true, (0, 127));
        assert_eq!(m.fitted(([0, 5, 0], [0, 5, 0])), ([0, 0, 0], [3, 127, 3]));
        // The next tool has the box as it was selected, not as the Biome tool grew it...
        m.start_box_tool(BoxTool::Fill);
        assert_eq!(m.sel_box, Some(([-1, 62, -5], [-1, 62, 3])));
        // ...unless it was made another one meanwhile.
        m.start_box_tool(BoxTool::Biome);
        m.set_box(([0, 0, 0], [9, 9, 9]));
        m.put_tools_down();
        assert_eq!(m.sel_box, Some(([0, 0, 0], [11, 127, 11])));
    }

    /// A box that could not be turned is still the one selected (the handle selects it where it would be as it asks for the
    /// turn), or the next turn would take other blocks than those chosen; and that drag turns nothing more.
    #[test]
    fn a_box_that_was_not_turned_stays_selected() {
        let mut m = view();
        let from = ([4, 100, 5], [22, 103, 15]);
        let there = crate::edit::tools::turned_box(from.0, from.1, 1);
        m.sel_box = Some(there);
        m.turn_drag = Some(TurnDrag { yaw: 90.0, sent: Some(1), value: None, applied: true, who: None, refused: false });
        m.box_turned(from, 1, false);
        assert_eq!(m.sel_box, Some(from));
        assert!(m.turn_drag.as_ref().is_some_and(|d| d.refused) && m.turn_for == m.turn_key());
        // One that was is where it went.
        m.turn_drag = None;
        m.box_turned(from, 1, true);
        assert_eq!(m.sel_box, Some(there));
    }

    /// A box half made is let go with its tool: the one there was before comes back.
    #[test]
    fn half_a_box_is_not_left_behind() {
        let mut m = view();
        let old = Some(([0, 60, 0], [5, 65, 5]));
        m.sel_box = old;
        m.start_box_tool(BoxTool::Select);
        m.start_box([40, 70, 40]);
        assert!(m.whole_box().is_none() && m.sel_box != old);
        m.put_tools_down();
        assert_eq!((m.whole_box(), m.box_mode), (old, false));
    }

    /// A box is of blocks: it picks no chunks (so none is marked on the map), and lets go of the ones picked. Open Chunks
    /// opens those it covers, in 3D, where it shows.
    #[test]
    fn a_box_picks_no_chunks() {
        let mut m = view();
        m.tilt = 1.0;
        m.selected = vec![(9, 9)];
        m.start_box_tool(BoxTool::Select);
        assert_eq!(m.chunks_to_open(), [(9, 9)], "picked from above");
        m.start_box([1, 64, 1]);
        assert!(m.selected.is_empty() && !m.can_open_chunks(), "half a box opens nothing");
        m.set_box(([1, 64, 1], [40, 70, 20]));
        assert!(m.selected.is_empty() && m.can_open_chunks());
        assert_eq!(m.chunks_to_open(), [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]);
        m.tilt = 0.0;
        assert!(!m.can_open_chunks() && m.chunks_to_open().is_empty(), "it does not show from above");
        m.tilt = 1.0;
        m.set_box(([0, 0, 0], [16 * 200, 0, 16 * 200]));
        assert!(!m.can_open_chunks() && m.chunks_to_open().is_empty(), "too many to open a tab each");
    }

    /// Chunks picked are what is selected, and no longer what was selected in 3D. A tool at work on that keeps it.
    #[test]
    fn chunks_picked_take_the_place_of_a_selection() {
        let mut m = view();
        let b = Some(([0, 60, 0], [5, 65, 5]));
        m.sel_box = b;
        m.pick_chunks(vec![(1, 2)]);
        m.pick_chunks(vec![(1, 2), (3, 4)]);
        assert_eq!((m.sel_box, m.selected.as_slice()), (None, [(1, 2), (3, 4)].as_slice()));
        m.sel_box = b;
        m.start_box_tool(BoxTool::Fill);
        m.pick_chunks(vec![(1, 2)]);
        assert!(m.sel_box == b && m.marks_chunks(), "Fill waits for 3D with its box");
        m.tilt = 1.0;
        assert!(!m.marks_chunks(), "and is not in the way of its marks there");
        assert_eq!(m.chunks_to_open(), [(0, 0)], "the box is what shows then");
        m.put_tools_down();
        assert_eq!(m.chunks_to_open(), [(1, 2)]);
    }

    /// Find goes to what it found: from above in the free camera, in Prune on the map there, which stays and comes near
    /// enough to see it. What was held somewhere to be pasted is no longer there, nor wherever else the view goes by itself.
    #[test]
    fn find_goes_to_what_it_found() {
        let mut m = view();
        let hold = |m: &mut MapView| m.paste.iter_mut().for_each(|p| p.at = Some([1, 2, 3]));
        let held = |m: &MapView| m.paste.as_ref().is_some_and(|p| p.at.is_some());
        let block = |x: i32| crate::gpu_world::Found { name: "Stone".into(), pos: [f64::from(x), 20.0, -7.0], dist: 1.0, entity: None };
        m.paste = Some(PasteMode::default());
        hold(&mut m);
        assert!(held(&m));
        m.moving = Some(MoveMode::new(MoveWhat::Block([0; 3])));
        m.go_to_found(&block(100));
        assert!(m.in_3d() && m.task == Task::FreeCam && m.paste.is_some() && !held(&m));
        assert!(m.moving.is_none(), "a move of what was selected before ends");
        assert_eq!((m.center, m.sel_box), (vec2(100.5, -6.5), Some(([100, 20, -7], [100, 20, -7]))));
        hold(&mut m);
        m.focus(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
        assert!(!held(&m), "after F");
        hold(&mut m);
        m.set_task(Task::Edit);
        assert!(m.center == Vec2::ZERO && m.paste.is_some() && !held(&m), "back where Fixed Cam was");
        m.set_task(Task::Prune);
        m.zoom = 0.1;
        m.go_to_found(&block(300));
        assert!(m.task == Task::Prune && !m.in_3d() && m.zoom == 4.0);
        assert_eq!((m.center, m.sel_box), (vec2(300.5, -6.5), Some(([100, 20, -7], [100, 20, -7]))));
        // What an AI shows in 3D is seen in 3D from there too.
        let dimension = m.dimension.clone();
        m.show_at(&dimension, "x=5;z=6;zoom=16;tilt=1");
        assert!(m.task == Task::Edit && m.in_3d() && m.center == vec2(5.0, 6.0));
    }

    /// A biome set, or taken back, while the picture did not have its chunk is on the map once the picture does; so is one
    /// not saved yet when the map is drawn again, and one saved before the map had it.
    #[test]
    fn a_biome_is_on_the_map_once_its_chunk_is() {
        use crate::workspace::{EditTool, Workspace};
        let dir = std::env::temp_dir().join(format!("mctk-map-biome-{}", std::process::id()));
        let (cx, cz) = crate::tile_cache::tests::java_world(&dir, &[(0, 0)])[20];
        let mut ws = Workspace::for_file(&dir.join("level.dat"), "map biome");
        // (With the Slicer on, nothing goes into the disk cache.)
        ws.map.applied_slicer = Some((-64, 319));
        let set = |ws: &mut Workspace, biome: &str| {
            ws.run_edit(EditTool::BiomeBrush { lo: [cx * 4, 0, cz * 4], hi: [cx * 4 + 3, 31, cz * 4 + 3], biome: format!("minecraft:{biome}"), stroke: false }).unwrap();
        };
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::icons::install_textures(&ctx);
        let frame = |ws: &mut Workspace| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ws.map.show_map(ui, true);
                });
            });
        };
        let draw = |ws: &mut Workspace| {
            let began = Instant::now();
            while ws.map.image.is_none() || ws.map.drawing {
                assert!(began.elapsed() < Duration::from_secs(60), "it is never drawn");
                frame(ws);
                std::thread::sleep(Duration::from_millis(3));
            }
        };
        let shown = |ws: &Workspace| ws.map.image_biome(cx * 16 + 5, cz * 16 + 5).unwrap_or_default();
        set(&mut ws, "plains");
        set(&mut ws, "desert");
        draw(&mut ws);
        assert_eq!(shown(&ws), "forest", "as saved");
        ws.read_map_biomes(&ctx);
        assert_eq!(shown(&ws), "desert", "set before there was a picture");
        ws.undo_edit(false);
        assert_eq!(shown(&ws), "plains");
        ws.undo_edit(true);
        assert_eq!(shown(&ws), "desert");
        ws.map.drop_picture();
        ws.undo_edit(false);
        draw(&mut ws);
        assert_eq!(shown(&ws), "forest", "taken back meanwhile");
        ws.read_map_biomes(&ctx);
        assert_eq!(shown(&ws), "plains");
        ws.undo_edit(true);
        ws.map.invalidate();
        draw(&mut ws);
        assert_eq!(shown(&ws), "forest", "it is not in the save");
        ws.read_map_biomes(&ctx);
        assert_eq!(shown(&ws), "desert", "drawn again");
        ws.map.put_chunk_biomes(cx, cz, &vec![Some("minecraft:plains".to_string()); 256]);
        ws.map.biomes_unread(cx, cz);
        ws.save().unwrap();
        ws.read_map_biomes(&ctx);
        assert_eq!(shown(&ws), "desert", "read from the save");
        // The sky goes by it too, also when the camera was there before the picture.
        ws.map.dev_preset(&format!("x={};z={};zoom=8", cx * 16 + 8, cz * 16 + 8));
        frame(&mut ws);
        let picture = ws.map.image.take();
        ws.update_sky_biome();
        assert_eq!(ws.map.sky_biome, None);
        ws.map.image = picture;
        ws.update_sky_biome();
        assert_eq!(ws.map.sky_biome.as_deref(), Some("desert"));
        // A chunk still to be drawn has no ground yet; an empty one has, at 0.
        let img = ws.map.image.as_mut().and_then(|(img, _)| Arc::get_mut(img)).expect("a picture nothing else uses");
        let first = (cz - img.min_z) as usize * 16 * img.width + (cx - img.min_x) as usize * 16;
        (0..256).for_each(|i| img.blocks[first + i / 16 * img.width + i % 16] = 0);
        assert!(ws.map.chunk_surface(cx, cz).is_some());
        ws.map.drawing = true;
        assert_eq!(ws.map.chunk_surface(cx, cz), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every border in view, and an end to them however far out it is.
    #[test]
    fn the_chunk_grid_comes_to_an_end() {
        assert_eq!(chunk_borders(-20.0, 33.0).collect::<Vec<_>>(), [-32.0, -16.0, 0.0, 16.0, 32.0]);
        for far in [3e7, 3e8, 3e12, f32::INFINITY] {
            assert!(chunk_borders(far, far + 900.0).count() < 100 && chunk_borders(-far - 900.0, -far).count() < 100);
        }
    }

    /// R turns what can be turned: a log lies down, a furnace faces the next way, stone stays.
    #[test]
    fn a_block_is_turned_by_hand() {
        let state = |id: &str| crate::edit::states::default_state(&format!("minecraft:{id}"));
        let ways = |id: &str, key: &str| (0..6).map(|n| turned_by_hand(&state(id), n).properties.get(key).cloned().unwrap_or_default()).collect::<Vec<_>>();
        assert_eq!(ways("oak_log", "axis"), ["y", "x", "z", "y", "x", "z"]);
        assert_eq!(ways("furnace", "facing")[..5], ["north", "east", "south", "west", "north"]);
        assert_eq!(ways("piston", "facing"), ["north", "east", "south", "west", "up", "down"]);
        let place = |id: &str| PlaceMode { pick: format!("minecraft:{id}"), ..Default::default() };
        assert!(place("oak_stairs").turnable() && !place("stone").turnable());
    }
}
