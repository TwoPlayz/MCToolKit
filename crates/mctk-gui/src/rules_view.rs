//! A world's settings and game rules as switches and boxes, for Java and Bedrock worlds, the way
//! the game rules (GRF) editor shows a console world's. The screen sits over the tags of a
//! `level.dat` (or, in the newest Java, of `data/minecraft/game_rules.dat`) and changes them in
//! place; the tree keeps what it changes as undo steps.
//!
//! | | Java up to 1.21 | Java 26.x | Bedrock |
//! |---|---|---|---|
//! | game mode | `Data.GameType` | `Data.GameType` | `GameType` (spectator is 6) |
//! | difficulty | `Data.Difficulty` (byte) | `Data.difficulty_settings.difficulty` (name) | `Difficulty` (int) |
//! | hardcore | `Data.hardcore` | `Data.difficulty_settings.hardcore` | `IsHardcore` |
//! | cheats | `Data.allowCommands` | `Data.allowCommands` | `cheatsEnabled`, `commandsEnabled` |
//! | spawn | `Data.SpawnX/Y/Z` | `Data.spawn.pos` | `SpawnX/Y/Z` |
//! | weather | `Data.raining`, `thundering`, `*Time` | (its own file) | `rainLevel`, `lightningLevel`, `*Time` |
//! | rules | `Data.GameRules` (text, `doDaylightCycle`) | `game_rules.dat`, `data` (numbers, `minecraft:advance_time`) | top level, lower case (`dodaylightcycle`) |

use eframe::egui::{self, Align2, Rect, Ui, Vec2, pos2, vec2};
use mctk_nbt::{Compound, Tag};

use crate::{theme, widgets};

/// Which layout a document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Java `level.dat` with its rules in `Data.GameRules` (up to 1.21).
    JavaClassic,
    /// A Java `level.dat` of 26.x: its rules are in another file.
    JavaModern,
    /// Java 26.x's `data/minecraft/game_rules.dat`.
    JavaRules,
    Bedrock,
}

/// What the screen remembers from one frame to the next.
#[derive(Default)]
pub struct State {
    /// The drag or text box whose changes are one undo step (kept by the tree).
    pub group: Option<egui::Id>,
    adding: usize,
}

/// One game rule, by the name each layout gives it.
struct Rule {
    /// `minecraft:advance_time`.
    modern: &'static str,
    /// `doDaylightCycle`.
    classic: &'static str,
    /// `dodaylightcycle`.
    bedrock: &'static str,
    number: bool,
    /// The classic rule is kept the other way round (`disableRaids`): on there is off here.
    invert: bool,
    /// What the game starts a world with (a switch: 0 or 1).
    default: i32,
    label: &'static str,
}

const fn rule(modern: &'static str, classic: &'static str, bedrock: &'static str, number: bool, invert: bool, default: i32, label: &'static str) -> Rule {
    Rule { modern, classic, bedrock, number, invert, default, label }
}

#[rustfmt::skip]
const RULES: &[Rule] = &[
    rule("minecraft:advance_time", "doDaylightCycle", "dodaylightcycle", false, false, 1, "Time advances"),
    rule("minecraft:advance_weather", "doWeatherCycle", "doweathercycle", false, false, 1, "Weather changes"),
    rule("minecraft:keep_inventory", "keepInventory", "keepinventory", false, false, 0, "Keep inventory"),
    rule("minecraft:mob_griefing", "mobGriefing", "mobgriefing", false, false, 1, "Mob griefing"),
    rule("minecraft:spawn_mobs", "doMobSpawning", "domobspawning", false, false, 1, "Mobs spawn"),
    rule("minecraft:mob_drops", "doMobLoot", "domobloot", false, false, 1, "Mobs drop loot"),
    rule("minecraft:entity_drops", "doEntityDrops", "doentitydrops", false, false, 1, "Entities drop items"),
    rule("minecraft:block_drops", "doTileDrops", "dotiledrops", false, false, 1, "Blocks drop items"),
    rule("minecraft:natural_health_regeneration", "naturalRegeneration", "naturalregeneration", false, false, 1, "Natural regeneration"),
    rule("minecraft:fall_damage", "fallDamage", "falldamage", false, false, 1, "Fall damage"),
    rule("minecraft:fire_damage", "fireDamage", "firedamage", false, false, 1, "Fire damage"),
    rule("minecraft:drowning_damage", "drowningDamage", "drowningdamage", false, false, 1, "Drowning damage"),
    rule("minecraft:freeze_damage", "freezeDamage", "freezedamage", false, false, 1, "Freeze damage"),
    rule("minecraft:immediate_respawn", "doImmediateRespawn", "doimmediaterespawn", false, false, 0, "Respawn immediately"),
    rule("minecraft:show_death_messages", "showDeathMessages", "showdeathmessages", false, false, 1, "Show death messages"),
    rule("minecraft:spawn_phantoms", "doInsomnia", "doinsomnia", false, false, 1, "Phantoms spawn"),
    rule("minecraft:limited_crafting", "doLimitedCrafting", "dolimitedcrafting", false, false, 0, "Limited crafting"),
    rule("minecraft:command_block_output", "commandBlockOutput", "commandblockoutput", false, false, 1, "Command block output"),
    rule("minecraft:send_command_feedback", "sendCommandFeedback", "sendcommandfeedback", false, false, 1, "Send command feedback"),
    rule("minecraft:random_tick_speed", "randomTickSpeed", "randomtickspeed", true, false, 3, "Random tick speed"),
    rule("minecraft:respawn_radius", "spawnRadius", "spawnradius", true, false, 10, "Spawn radius"),
    rule("minecraft:players_sleeping_percentage", "playersSleepingPercentage", "playerssleepingpercentage", true, false, 100, "Players sleeping percentage"),
    rule("minecraft:max_command_sequence_length", "maxCommandChainLength", "maxcommandchainlength", true, false, 65536, "Max command chain length"),
    rule("minecraft:tnt_explosion_drop_decay", "tntExplosionDropDecay", "tntexplosiondropdecay", false, false, 0, "TNT explosions destroy some drops"),
    rule("minecraft:spawn_wandering_traders", "doTraderSpawning", "", false, false, 1, "Wandering traders spawn"),
    rule("minecraft:spawn_patrols", "doPatrolSpawning", "", false, false, 1, "Patrols spawn"),
    rule("minecraft:spawn_wardens", "doWardenSpawning", "", false, false, 1, "Wardens spawn"),
    rule("minecraft:raids", "disableRaids", "", false, true, 1, "Raids"),
    rule("minecraft:elytra_movement_check", "disableElytraMovementCheck", "", false, true, 1, "Elytra movement check"),
    rule("minecraft:reduced_debug_info", "reducedDebugInfo", "", false, false, 0, "Reduced debug info"),
    rule("minecraft:block_explosion_drop_decay", "blockExplosionDropDecay", "", false, false, 1, "Block explosions destroy some drops"),
    rule("minecraft:mob_explosion_drop_decay", "mobExplosionDropDecay", "", false, false, 1, "Mob explosions destroy some drops"),
    rule("minecraft:spread_vines", "doVinesSpread", "", false, false, 1, "Vines spread"),
    rule("minecraft:max_entity_cramming", "maxEntityCramming", "", true, false, 24, "Max entity cramming"),
    rule("minecraft:forgive_dead_players", "forgiveDeadPlayers", "", false, false, 1, "Forgive dead players"),
    rule("minecraft:global_sound_events", "globalSoundEvents", "", false, false, 1, "Global sound events"),
    rule("minecraft:log_admin_commands", "logAdminCommands", "", false, false, 1, "Log admin commands"),
    rule("minecraft:spectators_generate_chunks", "spectatorsGenerateChunks", "", false, false, 1, "Spectators generate chunks"),
    rule("minecraft:max_block_modifications", "commandModificationBlockLimit", "", true, false, 32768, "Command block limit"),
    rule("minecraft:show_advancement_messages", "announceAdvancements", "", false, false, 1, "Announce advancements"),
    rule("minecraft:max_snow_accumulation_height", "snowAccumulationHeight", "", true, false, 1, "Snow accumulation height"),
    rule("minecraft:lava_source_conversion", "lavaSourceConversion", "", false, false, 0, "Lava source conversion"),
    rule("minecraft:water_source_conversion", "waterSourceConversion", "", false, false, 1, "Water source conversion"),
    rule("minecraft:universal_anger", "universalAnger", "", false, false, 0, "Universal anger"),
    rule("", "", "commandblocksenabled", false, false, 1, "Command blocks work"),
    rule("", "", "dofiretick", false, false, 1, "Fire spreads"),
    rule("", "", "functioncommandlimit", true, false, 10000, "Function command limit"),
    rule("", "", "projectilescanbreakblocks", false, false, 1, "Projectiles break blocks"),
    rule("", "", "pvp", false, false, 1, "Player against player"),
    rule("", "", "recipesunlock", false, false, 1, "Recipes unlock"),
    rule("", "", "respawnblocksexplode", false, false, 1, "Respawn blocks explode"),
    rule("", "", "showbordereffect", false, false, 1, "Show border effect"),
    rule("", "", "showcoordinates", false, false, 0, "Show coordinates"),
    rule("", "", "showdaysplayed", false, false, 0, "Show days played"),
    rule("", "", "showrecipemessages", false, false, 1, "Show recipe messages"),
    rule("", "", "showtags", false, false, 1, "Show tags"),
    rule("", "", "tntexplodes", false, false, 1, "TNT explodes"),
];

/// A rule's name in a layout (empty: the layout has no such rule).
fn key_of(r: &Rule, kind: Kind) -> &'static str {
    match kind {
        Kind::JavaClassic => r.classic,
        Kind::JavaRules => r.modern,
        Kind::Bedrock => r.bedrock,
        Kind::JavaModern => "",
    }
}

/// A rule's value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Val {
    On(bool),
    Num(i64),
}

fn read(c: &Compound, kind: Kind, key: &str, number: bool, invert: bool) -> Option<Val> {
    let t = c.get(key)?;
    if kind == Kind::JavaClassic {
        let s = t.as_str()?;
        return if number { s.parse().ok().map(Val::Num) } else { Some(Val::On((s == "true") != invert)) };
    }
    let v = t.as_i64()?;
    Some(if number { Val::Num(v) } else { Val::On(v != 0) })
}

fn write(c: &mut Compound, kind: Kind, key: &str, v: Val, invert: bool) {
    let tag = match (kind, v) {
        (Kind::JavaClassic, Val::On(b)) => Tag::String((b != invert).to_string()),
        (Kind::JavaClassic, Val::Num(n)) => Tag::String(n.to_string()),
        (_, Val::On(b)) => Tag::Byte(i8::from(b)),
        (_, Val::Num(n)) => Tag::Int(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32),
    };
    c.insert(key.to_string(), tag);
}

/// Which layout a document's top tag is, if it is a world's.
pub fn detect(tag: &Tag) -> Option<Kind> {
    let top = tag.as_compound()?;
    if let Some(Tag::Compound(d)) = top.get("Data") {
        if !matches!(d.get("LevelName"), Some(Tag::String(_))) {
            return None;
        }
        return Some(if d.contains_key("difficulty_settings") { Kind::JavaModern } else { Kind::JavaClassic });
    }
    if matches!(top.get("LevelName"), Some(Tag::String(_))) && matches!(top.get("GameType"), Some(Tag::Int(_))) && !top.contains_key("Data") {
        return Some(Kind::Bedrock);
    }
    if let Some(Tag::Compound(d)) = top.get("data") {
        if !d.is_empty() && d.iter().all(|(k, v)| k.starts_with("minecraft:") && matches!(v, Tag::Byte(_) | Tag::Int(_))) {
            return Some(Kind::JavaRules);
        }
    }
    None
}

/// The tags the world's settings are in.
fn settings(root: &mut Compound, kind: Kind) -> Option<&mut Compound> {
    match kind {
        Kind::JavaClassic | Kind::JavaModern => root.get_mut("Data")?.as_compound_mut(),
        Kind::Bedrock => Some(root),
        Kind::JavaRules => None,
    }
}

/// The tags the rules are in, made if there are none yet.
fn rules_of(root: &mut Compound, kind: Kind) -> Option<&mut Compound> {
    match kind {
        Kind::JavaClassic => {
            let d = root.get_mut("Data")?.as_compound_mut()?;
            d.entry("GameRules".to_string()).or_insert_with(|| Tag::Compound(Compound::new())).as_compound_mut()
        }
        Kind::JavaRules => root.get_mut("data")?.as_compound_mut(),
        Kind::Bedrock => Some(root),
        Kind::JavaModern => None,
    }
}

// ------------------------------------------------------------------------------ the settings

const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];

fn mode_names(bedrock: bool) -> Vec<(i64, &'static str)> {
    vec![(0, t!("common.survival")), (1, t!("common.creative")), (2, t!("common.adventure")), (if bedrock { 6 } else { 3 }, t!("common.spectator"))]
}

fn difficulty_names() -> [&'static str; 4] {
    [t!("common.peaceful"), t!("common.easy"), t!("common.normal"), t!("common.hard")]
}

fn flag(c: &Compound, k: &str) -> bool {
    c.get(k).and_then(Tag::as_i64).is_some_and(|v| v != 0)
}

fn set_flag(c: &mut Compound, k: &str, on: bool) {
    c.insert(k.to_string(), Tag::Byte(i8::from(on)));
}

/// The difficulty as 0 to 3.
fn difficulty(s: &Compound, kind: Kind) -> Option<i64> {
    match kind {
        Kind::JavaModern => {
            let name = s.get("difficulty_settings")?.get("difficulty")?.as_str()?;
            DIFFICULTIES.iter().position(|n| *n == name.trim_start_matches("minecraft:")).map(|i| i as i64)
        }
        _ => s.get("Difficulty").and_then(Tag::as_i64),
    }
}

fn set_difficulty(s: &mut Compound, kind: Kind, v: i64) {
    match kind {
        Kind::JavaModern => {
            if let Some(Tag::Compound(d)) = s.get_mut("difficulty_settings") {
                d.insert("difficulty".into(), Tag::String(DIFFICULTIES[v.clamp(0, 3) as usize].to_string()));
            }
        }
        Kind::Bedrock => {
            s.insert("Difficulty".into(), Tag::Int(v as i32));
        }
        _ => {
            s.insert("Difficulty".into(), Tag::Byte(v as i8));
        }
    }
}

fn hardcore(s: &Compound, kind: Kind) -> bool {
    match kind {
        Kind::JavaModern => s.get("difficulty_settings").and_then(Tag::as_compound).is_some_and(|d| flag(d, "hardcore")),
        Kind::Bedrock => flag(s, "IsHardcore"),
        _ => flag(s, "hardcore"),
    }
}

fn set_hardcore(s: &mut Compound, kind: Kind, on: bool) {
    match kind {
        Kind::JavaModern => {
            if let Some(Tag::Compound(d)) = s.get_mut("difficulty_settings") {
                set_flag(d, "hardcore", on);
            }
        }
        Kind::Bedrock => set_flag(s, "IsHardcore", on),
        _ => set_flag(s, "hardcore", on),
    }
}

fn spawn(s: &Compound, kind: Kind) -> Option<[i32; 3]> {
    if kind == Kind::JavaModern {
        let Some(Tag::IntArray(p)) = s.get("spawn")?.get("pos") else { return None };
        return <[i32; 3]>::try_from(p.as_slice()).ok();
    }
    let n = |k: &str| s.get(k).and_then(Tag::as_i64).map(|v| v as i32);
    Some([n("SpawnX")?, n("SpawnY")?, n("SpawnZ")?])
}

fn set_spawn(s: &mut Compound, kind: Kind, at: [i32; 3]) {
    if kind == Kind::JavaModern {
        if let Some(Tag::Compound(sp)) = s.get_mut("spawn") {
            sp.insert("pos".into(), Tag::IntArray(at.to_vec()));
        }
        return;
    }
    for (k, v) in ["SpawnX", "SpawnY", "SpawnZ"].into_iter().zip(at) {
        s.insert(k.into(), Tag::Int(v));
    }
}

/// Clear (0), rain (1) or thunder (2); `None` where the world keeps no weather in this file.
fn weather(s: &Compound, kind: Kind) -> Option<usize> {
    match kind {
        Kind::JavaClassic => Some(if flag(s, "thundering") { 2 } else { usize::from(flag(s, "raining")) }),
        Kind::Bedrock => {
            let level = |k: &str| s.get(k).and_then(Tag::as_f64).unwrap_or(0.0);
            Some(if level("lightningLevel") > 0.0 { 2 } else { usize::from(level("rainLevel") > 0.0) })
        }
        _ => None,
    }
}

/// How long a weather change lasts, in ticks (the game's own commands pick it by chance).
const CLEAR_TICKS: i32 = 120_000;
const STORM_TICKS: i32 = 12_000;

fn set_weather(s: &mut Compound, kind: Kind, v: usize) {
    let int = |s: &mut Compound, k: &str, n: i32| {
        s.insert(k.to_string(), Tag::Int(n));
    };
    match kind {
        Kind::JavaClassic => {
            set_flag(s, "raining", v >= 1);
            set_flag(s, "thundering", v >= 2);
            int(s, "clearWeatherTime", if v == 0 { CLEAR_TICKS } else { 0 });
            int(s, "rainTime", if v >= 1 { STORM_TICKS } else { 0 });
            int(s, "thunderTime", if v >= 2 { STORM_TICKS } else { 0 });
        }
        Kind::Bedrock => {
            s.insert("rainLevel".into(), Tag::Float(if v >= 1 { 1.0 } else { 0.0 }));
            s.insert("lightningLevel".into(), Tag::Float(if v >= 2 { 1.0 } else { 0.0 }));
            int(s, "rainTime", if v >= 1 { STORM_TICKS } else { CLEAR_TICKS });
            int(s, "lightningTime", if v >= 2 { STORM_TICKS } else { CLEAR_TICKS });
        }
        _ => {}
    }
}

fn cheats(s: &Compound, kind: Kind) -> bool {
    if kind == Kind::Bedrock { flag(s, "cheatsEnabled") } else { flag(s, "allowCommands") }
}

fn set_cheats(s: &mut Compound, kind: Kind, on: bool) {
    if kind == Kind::Bedrock {
        set_flag(s, "cheatsEnabled", on);
        set_flag(s, "commandsEnabled", on);
    } else {
        set_flag(s, "allowCommands", on);
    }
}

// ------------------------------------------------------------------------------ for the AI server

const WEATHERS: [&str; 3] = ["clear", "rain", "thunder"];

fn mode_name(v: i64) -> String {
    match v {
        0 => "survival".into(),
        1 => "creative".into(),
        2 => "adventure".into(),
        3 | 6 => "spectator".into(),
        n => n.to_string(),
    }
}

fn val(v: Val) -> serde_json::Value {
    match v {
        Val::On(b) => serde_json::Value::Bool(b),
        Val::Num(n) => serde_json::Value::from(n),
    }
}

/// A world document's settings and game rules as the AI server gives them: `game_mode`,
/// `difficulty`, `hardcore`, `cheats`, `weather`, `spawn`, and each rule under the name and with
/// the value the world keeps it by (`rules`), with the rules it does not hold and the game's value
/// for them apart (`rules_at_default`). `None` when it is not a world's document.
pub fn summary(root: &Tag) -> Option<serde_json::Value> {
    use serde_json::{Map, json};
    let kind = detect(root)?;
    let mut root = root.as_compound()?.clone();
    let mut out = Map::new();
    if let Some(s) = settings(&mut root, kind) {
        if let Some(m) = s.get("GameType").and_then(Tag::as_i64) {
            out.insert("game_mode".into(), json!(mode_name(m)));
        }
        if let Some(d) = difficulty(s, kind) {
            out.insert("difficulty".into(), json!(DIFFICULTIES.get(d as usize).copied().unwrap_or("?")));
        }
        out.insert("hardcore".into(), json!(hardcore(s, kind)));
        out.insert("cheats".into(), json!(cheats(s, kind)));
        if let Some(w) = weather(s, kind) {
            out.insert("weather".into(), json!(WEATHERS[w]));
        }
        if let Some(p) = spawn(s, kind) {
            out.insert("spawn".into(), json!(p));
        }
    }
    if let Some(c) = rules_of(&mut root, kind) {
        let (mut held, mut default) = (Map::new(), Map::new());
        for r in RULES {
            let key = key_of(r, kind);
            if key.is_empty() {
                continue;
            }
            match read(c, kind, key, r.number, false) {
                Some(v) => {
                    held.insert(key.into(), val(v));
                }
                None => {
                    // (A classic rule kept the other way round holds the opposite of the game's switch.)
                    let v = if r.number { Val::Num(i64::from(r.default)) } else { Val::On((r.default != 0) != (r.invert && kind == Kind::JavaClassic)) };
                    default.insert(key.into(), val(v));
                }
            }
        }
        out.insert("rules".into(), held.into());
        out.insert("rules_at_default".into(), default.into());
    }
    Some(out.into())
}

/// Changes a world document's settings and rules as the AI server asks (the names of
/// [`summary`]; a rule by any edition's name for it). Returns what it changed: what this document
/// does not hold is left out, for another document or for the caller to report.
pub fn apply(root: &mut Tag, changes: &serde_json::Value) -> Result<Vec<String>, String> {
    let kind = detect(root).ok_or("not a world's settings")?;
    let root = root.as_compound_mut().ok_or("not a world's settings")?;
    let mut done = Vec::new();
    if let Some(s) = settings(root, kind) {
        if let Some(m) = changes["game_mode"].as_str() {
            let v = match m.to_lowercase().as_str() {
                "survival" | "0" => 0,
                "creative" | "1" => 1,
                "adventure" | "2" => 2,
                "spectator" | "3" | "6" => if kind == Kind::Bedrock { 6 } else { 3 },
                _ => return Err("`game_mode` is survival, creative, adventure or spectator".into()),
            };
            s.insert("GameType".into(), Tag::Int(v));
            done.push("game_mode".to_string());
        }
        if let Some(d) = changes["difficulty"].as_str() {
            let v = DIFFICULTIES.iter().position(|n| n.eq_ignore_ascii_case(d)).ok_or("`difficulty` is peaceful, easy, normal or hard")?;
            if difficulty(s, kind).is_some() || kind != Kind::JavaModern {
                set_difficulty(s, kind, v as i64);
                done.push("difficulty".into());
            }
        }
        if let Some(on) = changes["hardcore"].as_bool() {
            set_hardcore(s, kind, on);
            done.push("hardcore".into());
        }
        if let Some(on) = changes["cheats"].as_bool() {
            set_cheats(s, kind, on);
            done.push("cheats".into());
        }
        if let Some(w) = changes["weather"].as_str() {
            let v = WEATHERS.iter().position(|n| n.eq_ignore_ascii_case(w)).ok_or("`weather` is clear, rain or thunder")?;
            if weather(s, kind).is_some() {
                set_weather(s, kind, v);
                done.push("weather".into());
            }
        }
        if let Some(a) = changes["spawn"].as_array() {
            let p: Vec<i32> = a.iter().filter_map(serde_json::Value::as_i64).map(|n| n.clamp(-30_000_000, 30_000_000) as i32).collect();
            let at: [i32; 3] = p.try_into().map_err(|_| "`spawn` is [x, y, z] in whole blocks")?;
            set_spawn(s, kind, at);
            done.push("spawn".into());
        }
    }
    if let Some(asked) = changes["rules"].as_object() {
        let bare = |n: &str| n.trim_start_matches("minecraft:").to_lowercase();
        for (name, value) in asked {
            let want = bare(name);
            let r = RULES
                .iter()
                .find(|r| [r.modern, r.classic, r.bedrock].iter().any(|k| !k.is_empty() && bare(k) == want))
                .ok_or_else(|| format!("there is no game rule `{name}` (get_world_settings lists them)"))?;
            let key = key_of(r, kind);
            let Some(c) = rules_of(root, kind).filter(|_| !key.is_empty()) else { continue };
            // Named the way this world keeps it, a classic rule kept the other way round is not turned.
            let invert = r.invert && bare(r.classic) != want;
            let v = if r.number {
                Val::Num(value.as_i64().ok_or_else(|| format!("`{name}` takes a number"))?)
            } else {
                Val::On(value.as_bool().ok_or_else(|| format!("`{name}` takes true or false"))?)
            };
            write(c, kind, key, v, invert);
            done.push(format!("rules.{name}"));
        }
    }
    Ok(done)
}

// ------------------------------------------------------------------------------ the screen

fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).color(theme::text_muted()).size(12.0)).wrap());
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(theme::bold(15.0)).color(theme::strong()));
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let out = widgets::card(ui, 10, add);
    ui.add_space(8.0);
    out
}

/// A labelled row: the words at the left, the control after them.
fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(vec2(150.0, 22.0), egui::Label::new(egui::RichText::new(label).color(theme::text_muted())));
        add(ui);
    });
}

/// Draws the screen; false when it is left.
pub fn show(ui: &mut Ui, root: &mut Tag, state: &mut State, title: &str) -> bool {
    let Some(kind) = detect(root) else { return false };
    let Some(root) = root.as_compound_mut() else { return false };
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::bg());
    let mut open = true;

    let bar = Rect::from_min_size(full.min, vec2(full.width(), 38.0));
    ui.painter().rect_filled(bar, 0.0, theme::deep());
    ui.painter().text(bar.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, format!("{}  {title}", t!("rules_view.title")), theme::bold(15.0), theme::strong());
    let cross = Rect::from_center_size(bar.right_center() - vec2(22.0, 0.0), Vec2::splat(28.0));
    if crate::editor::close_button(ui, cross, ui.id().with("rules-close")).on_hover_text(t!("common.back_to_the_tags")).clicked() {
        open = false;
    }

    let body = Rect::from_min_max(pos2(full.left() + 12.0, bar.bottom() + 10.0), full.max - vec2(10.0, crate::season::ROOM));
    crate::season::below(ui.painter(), full, body);
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(body));
    inner.set_clip_rect(body);
    let cards = egui::ScrollArea::vertical().id_salt("rules-page").auto_shrink(false).show(&mut inner, |ui| {
        ui.set_max_width((body.width() - 14.0).min(620.0));
        if kind != Kind::JavaRules {
            world_card(ui, root, kind);
        }
        rules_card(ui, root, kind, state);
    });
    crate::season::fall_beside(ui.painter(), full.with_min_y(bar.bottom()), vec![crate::season::scrolled(&cards)]);
    open
}

fn world_card(ui: &mut Ui, root: &mut Compound, kind: Kind) {
    let Some(s) = settings(root, kind) else { return };
    let bedrock = kind == Kind::Bedrock;
    card(ui, |ui| {
        heading(ui, t!("editor.world_settings"));
        if let Some(now) = s.get("GameType").and_then(Tag::as_i64) {
            let names = mode_names(bedrock);
            let mut pick = now;
            row(ui, t!("converter.game_mode"), |ui| {
                let shown = names.iter().find(|(v, _)| *v == now).map_or_else(|| now.to_string(), |(_, n)| (*n).to_string());
                egui::ComboBox::from_id_salt("rules-mode").selected_text(shown).show_ui(ui, |ui| {
                    for (v, n) in &names {
                        ui.selectable_value(&mut pick, *v, *n);
                    }
                });
            });
            if pick != now {
                s.insert("GameType".into(), Tag::Int(pick as i32));
            }
        }
        if let Some(now) = difficulty(s, kind) {
            let names = difficulty_names();
            let mut pick = now;
            row(ui, t!("converter.difficulty"), |ui| {
                egui::ComboBox::from_id_salt("rules-difficulty").selected_text(names.get(now as usize).copied().unwrap_or("?")).show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        ui.selectable_value(&mut pick, i as i64, *n);
                    }
                });
            });
            if pick != now {
                set_difficulty(s, kind, pick);
            }
        }
        let mut hc = hardcore(s, kind);
        if widgets::toggle(ui, &mut hc, t!("world_picker.hardcore"), true).changed() {
            set_hardcore(s, kind, hc);
        }
        let mut cheat = cheats(s, kind);
        if widgets::toggle(ui, &mut cheat, t!("rules_view.cheats"), true).changed() {
            set_cheats(s, kind, cheat);
        }
        if let Some(now) = weather(s, kind) {
            let names = [t!("rules_view.clear"), t!("rules_view.rain"), t!("rules_view.thunder")];
            let mut pick = now;
            row(ui, t!("rules_view.weather"), |ui| {
                egui::ComboBox::from_id_salt("rules-weather").selected_text(names[now]).show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        ui.selectable_value(&mut pick, i, *n);
                    }
                });
            });
            if pick != now {
                set_weather(s, kind, pick);
            }
        }
        if let Some(now) = spawn(s, kind) {
            let mut at = now;
            row(ui, t!("grf_view.world_spawn"), |ui| {
                for (v, name) in at.iter_mut().zip(["X", "Y", "Z"]) {
                    ui.label(egui::RichText::new(name).color(theme::text_muted()));
                    crate::number::show(ui, v, true, |b| b.range(-30_000_000..=30_000_000).clamp_existing_to_range(false).speed(1.0));
                }
            });
            if at != now {
                set_spawn(s, kind, at);
            }
        }
    });
}

fn rules_card(ui: &mut Ui, root: &mut Compound, kind: Kind, state: &mut State) {
    card(ui, |ui| {
        heading(ui, t!("editor.game_rules"));
        if kind == Kind::JavaModern {
            muted(ui, t!("rules_view.rules_elsewhere"));
            return;
        }
        // (A world with no rules yet gets its set made when the first one is added.)
        let present = |root: &mut Compound| -> Vec<(usize, Val)> {
            let Some(c) = rules_of(root, kind) else { return Vec::new() };
            RULES
                .iter()
                .enumerate()
                .filter(|(_, r)| !key_of(r, kind).is_empty())
                .filter_map(|(i, r)| read(c, kind, key_of(r, kind), r.number, r.invert).map(|v| (i, v)))
                .collect()
        };
        let shown = present(root);
        let Some(c) = rules_of(root, kind) else { return };
        for (i, now) in &shown {
            let r = &RULES[*i];
            let key = key_of(r, kind);
            match *now {
                Val::On(on) => {
                    let mut v = on;
                    if widgets::toggle(ui, &mut v, r.label, true).changed() {
                        write(c, kind, key, Val::On(v), r.invert);
                    }
                }
                Val::Num(n) => {
                    let mut v = n;
                    row(ui, r.label, |ui| {
                        // (Below 0 cannot be typed, but a world that has such a one keeps it.)
                        if crate::number::show(ui, &mut v, true, |b| b.range(0..=i32::MAX).clamp_existing_to_range(false).speed(1.0)).changed() {
                            write(c, kind, key, Val::Num(v), r.invert);
                        }
                    });
                }
            }
        }
        // Rules the game has, but this file does not (it uses the game's own value for them).
        let missing: Vec<usize> = (0..RULES.len()).filter(|i| !key_of(&RULES[*i], kind).is_empty() && !shown.iter().any(|(s, _)| s == i)).collect();
        if !missing.is_empty() {
            ui.add_space(4.0);
            let mut pick = None;
            row(ui, t!("rules_view.add_a_rule"), |ui| {
                egui::ComboBox::from_id_salt(("rules-add", state.adding)).selected_text("…").show_ui(ui, |ui| {
                    for i in &missing {
                        if ui.selectable_label(false, RULES[*i].label).clicked() {
                            pick = Some(*i);
                        }
                    }
                });
            });
            if let Some(i) = pick {
                let r = &RULES[i];
                let v = if r.number { Val::Num(i64::from(r.default)) } else { Val::On(r.default != 0) };
                write(c, kind, key_of(r, kind), v, r.invert);
                state.adding += 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classic() -> Tag {
        let mut rules = Compound::new();
        rules.insert("keepInventory".into(), Tag::String("false".into()));
        rules.insert("disableRaids".into(), Tag::String("false".into()));
        rules.insert("randomTickSpeed".into(), Tag::String("3".into()));
        let mut d = Compound::new();
        d.insert("LevelName".into(), Tag::String("w".into()));
        d.insert("GameRules".into(), Tag::Compound(rules));
        d.insert("raining".into(), Tag::Byte(0));
        d.insert("thundering".into(), Tag::Byte(0));
        let mut root = Compound::new();
        root.insert("Data".into(), Tag::Compound(d));
        Tag::Compound(root)
    }

    #[test]
    fn layouts_are_told_apart() {
        assert_eq!(detect(&classic()), Some(Kind::JavaClassic));
        let mut b = Compound::new();
        b.insert("LevelName".into(), Tag::String("w".into()));
        b.insert("GameType".into(), Tag::Int(0));
        assert_eq!(detect(&Tag::Compound(b)), Some(Kind::Bedrock));
        let mut rules = Compound::new();
        rules.insert("minecraft:keep_inventory".into(), Tag::Byte(1));
        let mut r = Compound::new();
        r.insert("data".into(), Tag::Compound(rules));
        assert_eq!(detect(&Tag::Compound(r)), Some(Kind::JavaRules));
        assert_eq!(detect(&Tag::Compound(Compound::new())), None);
    }

    #[test]
    fn a_classic_rule_reads_and_writes_text_and_flips_the_inverted_ones() {
        let mut t = classic();
        let c = rules_of(t.as_compound_mut().unwrap(), Kind::JavaClassic).unwrap();
        let raids = RULES.iter().find(|r| r.classic == "disableRaids").unwrap();
        // `disableRaids` false is raids on.
        assert_eq!(read(c, Kind::JavaClassic, "disableRaids", false, true), Some(Val::On(true)));
        write(c, Kind::JavaClassic, "disableRaids", Val::On(false), raids.invert);
        assert_eq!(c.get("disableRaids"), Some(&Tag::String("true".into())));
        write(c, Kind::JavaClassic, "randomTickSpeed", Val::Num(9), false);
        assert_eq!(c.get("randomTickSpeed"), Some(&Tag::String("9".into())));
    }

    /// Looking at the page changes nothing, whatever numbers the world has.
    #[test]
    fn a_number_beyond_what_can_be_typed_stays() {
        let mut t = classic();
        let data = t.as_compound_mut().unwrap().get_mut("Data").unwrap().as_compound_mut().unwrap();
        for (k, v) in [("SpawnX", 40_000_000), ("SpawnY", 64), ("SpawnZ", -40_000_000)] {
            data.insert(k.into(), Tag::Int(v));
        }
        data.get_mut("GameRules").unwrap().as_compound_mut().unwrap().insert("randomTickSpeed".into(), Tag::String("-1".into()));
        let was = t.clone();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::icons::install_textures(&ctx);
        let mut state = State::default();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| show(ui, &mut t, &mut state, "w"));
            });
        }
        assert_eq!(t, was);
    }

    #[test]
    fn the_ai_server_reads_and_changes_settings_and_rules_by_any_name() {
        let mut t = classic();
        let now = summary(&t).unwrap();
        assert_eq!(now["rules"]["disableRaids"], false);
        assert_eq!(now["rules_at_default"]["doDaylightCycle"], true);
        assert_eq!(now["weather"], "clear");
        // Named as Java 26 or Bedrock names it, the inverted classic rule is turned; named its own way, not.
        let done = apply(&mut t, &serde_json::json!({"weather": "thunder", "game_mode": "creative", "rules": {"minecraft:raids": false, "keepinventory": true, "randomTickSpeed": 5}})).unwrap();
        assert_eq!(done.len(), 5, "{done:?}");
        let now = summary(&t).unwrap();
        assert_eq!((now["rules"]["disableRaids"].clone(), now["rules"]["keepInventory"].clone(), now["rules"]["randomTickSpeed"].clone()), (true.into(), true.into(), 5.into()));
        assert_eq!((now["weather"].clone(), now["game_mode"].clone()), ("thunder".into(), "creative".into()));
        apply(&mut t, &serde_json::json!({"rules": {"disableRaids": false}})).unwrap();
        assert_eq!(summary(&t).unwrap()["rules"]["disableRaids"], false);
        // A Bedrock world: spectator is 6, and a Java-only rule is left for the caller to report.
        let mut b = Compound::new();
        b.insert("LevelName".into(), Tag::String("w".into()));
        b.insert("GameType".into(), Tag::Int(0));
        let mut b = Tag::Compound(b);
        let done = apply(&mut b, &serde_json::json!({"game_mode": "spectator", "rules": {"doTraderSpawning": false, "pvp": false}})).unwrap();
        assert_eq!(done, ["game_mode", "rules.pvp"]);
        assert_eq!(b.as_compound().unwrap().get("GameType"), Some(&Tag::Int(6)));
        assert_eq!(b.as_compound().unwrap().get("pvp"), Some(&Tag::Byte(0)));
        assert!(apply(&mut b, &serde_json::json!({"rules": {"nope": true}})).is_err());
    }

    #[test]
    fn weather_round_trips_in_both_layouts() {
        let mut t = classic();
        let s = settings(t.as_compound_mut().unwrap(), Kind::JavaClassic).unwrap();
        assert_eq!(weather(s, Kind::JavaClassic), Some(0));
        set_weather(s, Kind::JavaClassic, 2);
        assert_eq!(weather(s, Kind::JavaClassic), Some(2));
        set_weather(s, Kind::JavaClassic, 0);
        assert_eq!(weather(s, Kind::JavaClassic), Some(0));
        let mut b = Compound::new();
        set_weather(&mut b, Kind::Bedrock, 1);
        assert_eq!(weather(&b, Kind::Bedrock), Some(1));
        set_weather(&mut b, Kind::Bedrock, 2);
        assert_eq!(weather(&b, Kind::Bedrock), Some(2));
    }

    /// The screen draws over a real world of each edition (run with MCTK_ENTITY_WORLD set to a
    /// 26.x Java world with mobs), and what it changes reads back.
    #[test]
    fn the_screen_opens_on_real_worlds() {
        use crate::workspace::{DocSource, Workspace};
        let Ok(src) = std::env::var("MCTK_ENTITY_WORLD") else { return };
        let src = std::path::PathBuf::from(src);
        let tmp = std::env::temp_dir().join(format!("mctk-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let java = tmp.join("java");
        let over = std::path::Path::new("dimensions/minecraft/overworld");
        for d in ["region", "entities"] {
            std::fs::create_dir_all(java.join(over).join(d)).unwrap();
            std::fs::copy(src.join(over).join(d).join("r.-1.0.mca"), java.join(over).join(d).join("r.-1.0.mca")).unwrap();
        }
        std::fs::create_dir_all(java.join("data/minecraft")).unwrap();
        for f in std::fs::read_dir(src.join("data/minecraft")).unwrap().flatten() {
            std::fs::copy(f.path(), java.join("data/minecraft").join(f.file_name())).unwrap();
        }
        std::fs::copy(src.join("level.dat"), java.join("level.dat")).unwrap();
        let bedrock = tmp.join("bedrock");
        mctk_convert::java_to_bedrock(&java, &bedrock).expect("to Bedrock");
        let draw = |tag: &mut Tag, state: &mut State| {
            let ctx = egui::Context::default();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), ..Default::default() };
            let mut shown = false;
            // (The fonts take hold on the pass after they are set.)
            crate::theme::install(&ctx);
            let _ = ctx.run(input.clone(), |_| {});
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| shown = show(ui, tag, state, "test"));
            });
            assert!(shown, "the screen stays open");
        };
        let cases = [
            ("Java level.dat", crate::world_picker::UiEdition::Java, java.clone(), java.join("level.dat"), Kind::JavaModern),
            ("Java game_rules.dat", crate::world_picker::UiEdition::Java, java.clone(), java.join("data/minecraft/game_rules.dat"), Kind::JavaRules),
            ("Bedrock level.dat", crate::world_picker::UiEdition::Bedrock, bedrock.clone(), bedrock.join("level.dat"), Kind::Bedrock),
        ];
        for (label, edition, world, file, want) in cases {
            let mut ws = Workspace::open(&world, edition, &crate::settings::Settings::default(), false, false).expect("opens");
            ws.open_doc(DocSource::File(file)).expect("opens the file");
            let doc = &mut ws.docs[ws.active.expect("a document")];
            let tag = &mut doc.tree.root.tag;
            assert_eq!(detect(tag), Some(want), "{label}");
            let mut state = State::default();
            draw(tag, &mut state);
            match want {
                Kind::Bedrock => {
                    let root = tag.as_compound_mut().unwrap();
                    set_difficulty(root, Kind::Bedrock, 3);
                    assert_eq!(difficulty(root, Kind::Bedrock), Some(3));
                    set_weather(root, Kind::Bedrock, 2);
                    assert_eq!(weather(root, Kind::Bedrock), Some(2));
                    let rules = rules_of(root, Kind::Bedrock).unwrap();
                    write(rules, Kind::Bedrock, "keepinventory", Val::On(true), false);
                    assert_eq!(read(rules, Kind::Bedrock, "keepinventory", false, false), Some(Val::On(true)), "{label}");
                    // Still a world's tags after the changes.
                    draw(tag, &mut state);
                }
                Kind::JavaRules => {
                    let rules = rules_of(tag.as_compound_mut().unwrap(), Kind::JavaRules).unwrap();
                    write(rules, Kind::JavaRules, "minecraft:keep_inventory", Val::On(true), false);
                    assert_eq!(read(rules, Kind::JavaRules, "minecraft:keep_inventory", false, false), Some(Val::On(true)));
                    write(rules, Kind::JavaRules, "minecraft:random_tick_speed", Val::Num(7), false);
                    assert_eq!(read(rules, Kind::JavaRules, "minecraft:random_tick_speed", true, false), Some(Val::Num(7)));
                    draw(tag, &mut state);
                }
                _ => {
                    let s = settings(tag.as_compound_mut().unwrap(), Kind::JavaModern).unwrap();
                    set_difficulty(s, Kind::JavaModern, 1);
                    assert_eq!(difficulty(s, Kind::JavaModern), Some(1));
                    set_hardcore(s, Kind::JavaModern, true);
                    assert!(hardcore(s, Kind::JavaModern));
                    let was = spawn(s, Kind::JavaModern);
                    assert!(was.is_some(), "a spawn point");
                    set_spawn(s, Kind::JavaModern, [5, 70, -9]);
                    assert_eq!(spawn(s, Kind::JavaModern), Some([5, 70, -9]));
                    draw(tag, &mut state);
                }
            }
            println!("{label}: drew as {want:?} and held its changes");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rule_names_are_not_repeated() {
        for kind in [Kind::JavaClassic, Kind::JavaRules, Kind::Bedrock] {
            let mut keys: Vec<&str> = RULES.iter().map(|r| key_of(r, kind)).filter(|k| !k.is_empty()).collect();
            let n = keys.len();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), n, "{kind:?} names a rule twice");
        }
    }
}
