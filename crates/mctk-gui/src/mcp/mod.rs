//! MCToolKit as an MCP (Model Context Protocol) server, so that an AI can use the app:
//! `MCToolKit.exe --mcp` speaks JSON-RPC, one message per line, on standard input and output.
//!
//! The tools work on world files with the app's own editing and saving code. Worlds the user
//! has in the running app can be worked on there instead ([`live`]).

mod build;
pub mod live;
mod chunks;
mod clouds;
pub(crate) use clouds::put as put_cloud;
mod mobs;
pub(crate) mod riders;
pub(crate) mod safety;
mod session;
mod tools;
mod view3d;

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::settings::Settings;
use session::Session;
pub use session::edition_named;

/// The protocol versions this server can speak, the newest last.
const PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

const INSTRUCTIONS: &str = "MCToolKit reads and edits Minecraft worlds: Java, Bedrock and the legacy console editions (Xbox 360, PS3, Wii U).

Work like this: list_worlds, then open_world. Prefer a copy (open_world with copy_to) when the user has not said to change the original. Look before you write: world_info, get_surface or map_image to find the ground, get_region and get_entities for what is there, list_blocks and block_info for valid names. Plan the whole build, then send it as one `build` call where you can (it is one undo step). Changes are held until save_world writes them; undo takes a step back. A world must be closed in Minecraft before it is written.

Coordinates are block coordinates; y is up, +x is east, +z is south. Block names are Java Edition names with optional states, e.g. minecraft:oak_stairs[facing=east,half=top], for every edition. Block entity, entity and item data for set_block_entity and spawn_entity is Java Edition SNBT (current format) and is converted to the world's edition; update_entity and nbt_set work in the world's own format. Blocks can only be placed in chunks the world has: create_chunks makes new ones.";

/// Runs the server until the client closes standard input.
pub fn run(settings: Settings) {
    // Tool messages are in English for the AI, whatever the app's language.
    crate::i18n::set_language("en_US");
    let folder = crate::mapping_update::installed(&settings.working_dir().join("mappings"));
    if let Some(folder) = folder {
        mctk_registry::updates::use_folder(folder);
    }
    crate::assets::set_root(crate::resource_pack::default_dir(&settings.working_dir()));
    let mut session = Session::new(crate::settings::app_dir(), settings);
    let out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Some(reply) = answer(&mut session, &line) else { continue };
        let mut out = out.lock();
        if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

/// The reply to one message; none to a notification.
fn answer(session: &mut Session, line: &str) -> Option<Value> {
    let error = |id: Value, code: i64, message: &str| Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    let Ok(message) = serde_json::from_str::<Value>(line) else { return error(Value::Null, -32700, "not JSON") };
    // Notifications (no id) and replies (no method) need no answer.
    let id = message.get("id")?.clone();
    let method = message.get("method")?.as_str()?;
    let params = &message["params"];
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = if PROTOCOLS.contains(&asked) { asked } else { PROTOCOLS[PROTOCOLS.len() - 1] };
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mctoolkit", "title": "MCToolKit", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": definitions()}),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else { return error(id, -32602, "no tool name") };
            let args = match params.get("arguments") {
                Some(a) if a.is_object() => a.clone(),
                _ => json!({}),
            };
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.call(name, &args)));
            content(run.unwrap_or_else(|_| Err("MCToolKit hit an internal error running that tool".into())))
        }
        _ => return error(id, -32601, "no such method"),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// A tool's result as MCP content: its JSON as text, and a picture as a picture.
fn content(result: Result<Value, String>) -> Value {
    match result {
        Ok(mut v) => {
            let image = v.as_object_mut().and_then(|o| o.remove("image_png_base64"));
            let mut parts = vec![json!({"type": "text", "text": v.to_string()})];
            if let Some(data) = image {
                parts.push(json!({"type": "image", "data": data, "mimeType": "image/png"}));
            }
            json!({"content": parts, "isError": false})
        }
        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
    }
}

fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    let pos = |d: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": d});
    let column = |d: &str| json!({"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 3, "description": d});
    let names = |d: &str| json!({"type": "array", "items": {"type": "string"}, "description": d});
    let turns = || json!({"type": "integer", "minimum": 0, "maximum": 3, "description": "quarter turns clockwise"});
    let mirror = || json!({"type": "boolean", "description": "mirror east to west (before turning)"});
    let edition = || json!({"type": "string", "enum": ["java", "bedrock", "xbox360", "ps3", "wiiu"]});
    let dim = || text("overworld (default), nether or end");

    let mut out = Vec::new();
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        out.push(json!({
            "name": name,
            "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required},
            "annotations": {"readOnlyHint": tools::READ_ONLY.contains(&name) || name.starts_with("list_") || matches!(name, "open_worlds" | "block_info" | "get_settings" | "check_for_updates")},
        }));
    };
    // A tool on one open world, with its `world` argument (and `dimension` when it has one).
    let in_world = |dimension: bool, mut properties: Value| {
        properties["world"] = text("the id open_world gave; needed only when more than one world is open");
        if dimension {
            properties["dimension"] = dim();
        }
        properties
    };

    add("list_worlds", "The worlds in the folders set in the app (name, edition, path, whether a game has it open) and those open in the running app.", json!({"edition": edition()}), &[]);
    add(
        "open_world",
        "Open a world by path (folder, .mcworld, GAMEDATA, savegame.dat, .bin, .wii) or by the name list_worlds shows. Returns its id and info. A world open in the running app with its AI link on is used there.",
        json!({
            "path": text("the world's folder or file"),
            "name": text("instead of path: a name from list_worlds"),
            "edition": edition(),
            "copy_to": text("first copy the world to this new path and work on the copy"),
            "in_app": flag("true: open it in the running MCToolKit window so the user watches and can undo; false: work on the files directly"),
        }),
        &[],
    );
    add("open_worlds", "The worlds open in this session and whether they have unsaved changes.", json!({}), &[]);
    add("close_world", "Close an open world.", in_world(false, json!({"discard": flag("throw unsaved changes away")})), &[]);
    add(
        "save_world",
        "Write all unsaved changes into the world. The whole world is backed up first (once per session). Refused while a game has it open or if it changed on disk since it was opened.",
        in_world(false, json!({"export_to": text("Xbox 360 only: also write the saved savegame.dat to this new file; needed for a world opened from a .bin, which is not changed itself"), "optimize": flag("Bedrock: also write the database again, which compacts it (the app's Optimize on Save)")})),
        &[],
    );
    add("undo", "Take back the last world edits (one tool call is one step).", in_world(false, json!({"steps": int("how many steps (default 1)")})), &[]);
    add("redo", "Make undone edits again.", in_world(false, json!({"steps": int("how many steps (default 1)")})), &[]);
    add("list_backups", "The backups made before saving.", json!({}), &[]);
    add("restore_backup", "Copy a backup back as a new world. Never writes over anything.", json!({"backup": text("`backup` from list_backups"), "to": text("new folder or file to restore to")}), &["backup", "to"]);

    add("world_info", "Name, version, spawn, dimensions, players and size of an open world.", in_world(false, json!({})), &[]);
    add("get_block", "The block (and block entity) at a position.", in_world(true, json!({"pos": pos("[x, y, z]")})), &["pos"]);
    add(
        "get_region",
        "The blocks in a box, as a palette and run-length rows per layer (y, then z, then x).",
        in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "include_empty_layers": flag("also list all-air layers")})),
        &["from", "to"],
    );
    add(
        "get_surface",
        "The highest block of each column in an area: heights and blocks. Use it to find the ground before building.",
        in_world(true, json!({"from": column("[x, z]"), "to": column("[x, z]"), "below_y": int("look only below this height (for the Nether or caves)")})),
        &["from", "to"],
    );
    add(
        "map_image",
        "A top-down picture of an area (north up).",
        in_world(true, json!({"from": column("[x, z]"), "to": column("[x, z]"), "below_y": int("look only below this height")})),
        &["from", "to"],
    );
    add(
        "find",
        "Find blocks and/or entities by name around a point, nearest first.",
        in_world(true, json!({"query": text("part of a block or entity name"), "center": pos("[x, y, z]"), "radius": int("blocks"), "what": {"type": "string", "enum": ["both", "blocks", "entities"]}})),
        &["query", "center"],
    );
    add(
        "get_entities",
        "Entities in a box: type, position, and their NBT with include_nbt.",
        in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "type": text("only this entity type"), "include_nbt": flag("include each entity's NBT")})),
        &["from", "to"],
    );
    add("get_block_entities", "Block entities (chests, signs, spawners...) in a box, with their NBT.", in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner")})), &["from", "to"]);

    add(
        "build",
        "Place blocks in bulk, as one undo step. `operations` run in order. Each has `op`: \"set\" {block, pos or positions:[[x,y,z],...]}; \"box\" {from, to, block, hollow?}; \"walls\" {from, to, block} (the four sides); \"outline\" {from, to, block} (the twelve edges); \"sphere\" {center, radius, block, hollow?}; \"cylinder\" {center, radius, height, block, hollow?}; \"line\" {from, to, block}; \"layers\" {origin, legend:{\"#\":\"minecraft:stone\",...}, layers:[[\"###\",\"#.#\"],...]} where layers go bottom to top, rows north to south, characters west to east, and a space leaves the block as it is. Any op takes `keep`: true (only into air) or `only`: [block names] (only over those). Use minecraft:air to remove.",
        in_world(true, json!({"operations": {"type": "array", "items": {"type": "object"}, "description": "see the tool description"}, "name": text("what is being built (shown in undo)")})),
        &["operations"],
    );
    add(
        "replace_blocks",
        "In a box, replace every block of the given kinds with another.",
        in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "replace": names("block names to replace"), "with": {"description": "a block, or a list of blocks to mix", "type": ["string", "array"]}, "keep_properties": flag("keep facing, half and so on")})),
        &["from", "to", "replace", "with"],
    );
    add("copy", "Copy a box (blocks, block entities, entities). One clipboard for all open worlds.", in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner")})), &["from", "to"]);
    add("cut", "Copy a box and empty it.", in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner")})), &["from", "to"]);
    add(
        "paste",
        "Paste the clipboard with its lowest north-west corner at `at`.",
        in_world(true, json!({"at": pos("[x, y, z]"), "quarter_turns_clockwise": turns(), "mirror": mirror(), "include_air": flag("paste air too")})),
        &["at"],
    );
    add(
        "move_box",
        "Move a box's contents to another place.",
        in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "at": pos("new lowest north-west corner"), "quarter_turns_clockwise": turns(), "mirror": mirror(), "include_air": flag("move air too")})),
        &["from", "to", "at"],
    );
    add("turn_box", "Rotate a box where it is.", in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "quarter_turns_clockwise": turns()})), &["from", "to", "quarter_turns_clockwise"]);
    add(
        "set_block_properties",
        "Change block states (facing, open, powered...) of one block or every block in a box that has them.",
        in_world(true, json!({"properties": {"type": "object", "additionalProperties": {"type": "string"}}, "pos": pos("one block"), "from": pos("or a box: one corner"), "to": pos("the other corner")})),
        &["properties"],
    );
    add("set_biome", "Set the biome of a box (see list_biomes).", in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "biome": text("e.g. minecraft:desert")})), &["from", "to", "biome"]);
    add(
        "delete_chunks",
        "Delete whole chunks: the game generates them anew. Only when the user asked for it.",
        in_world(true, json!({"chunks": {"type": "array", "items": {"type": "array", "items": {"type": "integer"}}, "description": "[[chunk x, chunk z], ...]"}, "confirm": flag("must be true")})),
        &["chunks", "confirm"],
    );
    add(
        "spawn_entity",
        "Add an entity (mob, item frame, armor stand, dropped item, minecart...).",
        in_world(true, json!({"entity": text("e.g. minecraft:zombie (see list_entities)"), "pos": pos("[x, y, z], decimals allowed"), "yaw": {"type": "number", "description": "0 faces south, 90 west"}, "facing": text("item frames and paintings: the side it faces: north, south, east, west (item frames also up, down)"), "item": text("item frames: the item it holds"), "nbt": text("more data as Java SNBT, e.g. {CustomName:\"Bob\",NoAI:1b}")})),
        &["entity", "pos"],
    );
    add(
        "update_entity",
        "Change the entity at a position (the exact pos get_entities gives): merge SNBT into it, remove tags, move or turn it. The SNBT is in the world's own format (not converted): read it with get_entities include_nbt first.",
        in_world(true, json!({"pos": pos("where the entity is"), "nbt": text("SNBT merged in, in the world's own format, e.g. {Health:5f} on Java"), "remove_keys": names("tags to remove"), "move_to": pos("new position"), "yaw": {"type": "number"}})),
        &["pos"],
    );
    add(
        "delete_entities",
        "Delete the entity at `pos` (exact), or those in a box (optionally of one type).",
        in_world(true, json!({"pos": pos("one entity"), "from": pos("or a box: one corner"), "to": pos("the other corner"), "type": text("only this entity type")})),
        &[],
    );
    add(
        "set_block_entity",
        "Set what a block entity holds (place the block first): chest items, sign text, spawner mob... e.g. {Items:[{Slot:0b,id:\"minecraft:diamond\",count:3}]} or {front_text:{messages:['\"Hello\"','\"\"','\"\"','\"\"']}}.",
        in_world(true, json!({"pos": pos("the block"), "nbt": text("Java SNBT, merged in"), "form": {"type": "string", "enum": ["java", "native"], "description": "native: the SNBT is already in the world edition's own format"}, "remove_keys": names("tags to remove")})),
        &["pos"],
    );
    add(
        "set_sign_text",
        "Write a sign's text (place the sign first). `front` and/or `back` are lists of up to 4 lines. Formatting codes work in any line: &0-&9 &a-&f colors (&c red), &l bold, &o italic, &n underlined, &m strikethrough, &k scrambled text that animates in the game, &r resets (§ works too). A line fits 90 px of the game's font (about 15 letters): longer ones are reported in `warnings`. `color` is the text's dye (default black) and `glowing` makes it glow.",
        in_world(true, json!({"pos": pos("the sign"), "front": {"type": "array", "items": {"type": "string"}, "description": "up to 4 lines"}, "back": {"type": "array", "items": {"type": "string"}, "description": "up to 4 lines"}, "color": text("dye name, e.g. red"), "glowing": flag("glowing text")})),
        &["pos"],
    );
    add("import_schematic","Load a .schem, .nbt, .mcstructure or .schematic file into the clipboard; then paste it.", in_world(true, json!({"file": text("the file")})), &["file"]);
    add(
        "export_schematic",
        "Save a box as a schematic file.",
        in_world(true, json!({"from": pos("one corner"), "to": pos("the other corner"), "file": text("new file (.schem or .schematic)"), "overwrite": flag("replace an existing file")})),
        &["from", "to", "file"],
    );

    add(
        "get_world_settings",
        "A Java or Bedrock world's settings and game rules, as the app's World settings screen shows them: game_mode, difficulty, hardcore, cheats, weather, spawn, `rules` (by the name and value the world keeps) and `rules_at_default` (rules the world does not hold yet, with the game's value).",
        in_world(false, json!({})),
        &[],
    );
    add(
        "set_world_settings",
        "Change a Java or Bedrock world's settings and game rules (held until save_world). Give only what changes. `rules` takes any edition's name for a rule (keepInventory, minecraft:keep_inventory, keepinventory). What the world cannot hold is listed in `not_in_this_world`.",
        in_world(false, json!({
            "game_mode": {"type": "string", "enum": ["survival", "creative", "adventure", "spectator"]},
            "difficulty": {"type": "string", "enum": ["peaceful", "easy", "normal", "hard"]},
            "hardcore": flag("hardcore"),
            "cheats": flag("cheats (commands) allowed"),
            "weather": {"type": "string", "enum": ["clear", "rain", "thunder"]},
            "spawn": pos("the world spawn [x, y, z]"),
            "rules": {"type": "object", "description": "rule name to true/false or a number, e.g. {\"keepInventory\": true, \"randomTickSpeed\": 3}"},
        })),
        &[],
    );
    add("nbt_documents", "The NBT documents of a world: level, players, maps, chunks, files, records.", in_world(true, json!({})), &[]);
    add(
        "nbt_get",
        "Read NBT of a document (world settings, game rules, player data and inventory...).",
        in_world(true, json!({"document": text("from nbt_documents, e.g. level or a player's name"), "path": text("names and list indices separated by /")})),
        &["document"],
    );
    add(
        "nbt_set",
        "Set one NBT tag (written by save_world).",
        in_world(true, json!({"document": text("from nbt_documents"), "path": text("e.g. Data/GameType or Inventory/0/count"), "value": text("SNBT, e.g. 1, 20.0f, \"text\", {id:\"minecraft:stick\",count:1}")})),
        &["document", "path", "value"],
    );
    add("nbt_remove", "Remove one NBT tag.", in_world(true, json!({"document": text("from nbt_documents"), "path": text("the tag")})), &["document", "path"]);
    add("nbt_revert", "Drop a document's unsaved NBT changes.", in_world(true, json!({"document": text("from nbt_documents")})), &["document"]);

    let search = || json!({"filter": text("part of the name"), "offset": int("for the next page")});
    add("list_blocks", "Block names.", search(), &[]);
    add("block_info", "A block's states, default, and which editions can hold it.", json!({"block": text("e.g. minecraft:oak_door")}), &["block"]);
    add("list_items", "Item names.", search(), &[]);
    add("list_entities", "Entity names.", search(), &[]);
    add("list_biomes", "Biome names.", search(), &[]);
    add("get_settings", "The app's settings an AI may see.", json!({}), &[]);
    add("set_setting", "Change one app setting (renderer: auto, vulkan, dx12, dx11 or gl, used from the next start). Key bindings: name key_binding, value {\"command\": \"tool_fill\", \"key\": \"G\"} (commands are in get_settings; \"default\" resets).", json!({"name": text("see get_settings"), "value": {"description": "the new value"}}), &["name", "value"]);
    add("check_for_updates", "Whether a newer MCToolKit release exists.", json!({}), &[]);
    add("install_update", "Download the newest release and replace the program. Only when the user asked for it.", json!({"confirm": flag("must be true")}), &["confirm"]);
    add("update_mappings", "Fetch newer block, item and entity mappings (what the app does at startup).", json!({}), &[]);
    add("resource_pack", "Where the game textures the app draws with are kept, and whether they are there; download: true fetches the latest.", json!({"download": flag("fetch them")}), &[]);

    let entity_at = || pos("the entity's exact pos, from get_entities");
    let rider = || json!({"type": "array", "items": {"type": "integer"}, "description": "for a rider: the seat numbers leading to it, e.g. [0] is the first rider"});
    let stack = "a stack is an item name, or {item, count, name, unbreakable, enchantments:{sharpness:5}, potion_effects:[{id,level,seconds}]}";
    let effects = || json!({"type": "array", "items": {"type": "object"}, "description": "[{id:\"speed\", level:1, seconds:30, forever?}]"});
    add(
        "view_3d",
        "A 3D picture of a place, seen from any angle (unsaved edits included). Look at what you built from several sides.",
        in_world(true, json!({"look_at": pos("[x, y, z] in the middle of the picture"), "from": pos("eye position (instead of yaw, pitch, distance)"), "yaw": {"type": "number", "description": "compass direction looked: 0 north, 90 east (default 45)"}, "pitch": {"type": "number", "description": "degrees looking down (default 35)"}, "distance": {"type": "number", "description": "blocks from look_at (default 30)"}, "cut_above_y": int("hide blocks above this height, to see inside"), "radius": int("how far around look_at to draw (up to 96)"), "entities": flag("false: leave entities out"), "width": int("pixels"), "height": int("pixels")})),
        &["look_at"],
    );
    add(
        "show_3d",
        "Point the running app's 3D view at a place, so the user sees it. Needs the world open with in_app.",
        in_world(true, json!({"look_at": pos("[x, y, z]"), "yaw": {"type": "number", "description": "compass direction looked: 0 north, 90 east"}, "distance": {"type": "number"}})),
        &["look_at"],
    );
    add("get_mob", "A mob, villager, armor stand or item frame in readable form: equipment, effects, trades (numbered), profession, riders.", in_world(true, json!({"pos": entity_at(), "rider": rider()})), &["pos"]);
    add(
        "edit_mob",
        "Change a mob, villager, armor stand or item frame as the app's menus do, in any edition. Give only what should change.",
        in_world(true, json!({
            "pos": entity_at(), "rider": rider(),
            "profession": text("villagers (older Java and consoles have no mason): none, armorer, butcher, cartographer, cleric, farmer, fisherman, fletcher, leatherworker, librarian, mason, nitwit, shepherd, toolsmith, weaponsmith"),
            "trades": {"type": "array", "items": {"type": "object"}, "description": format!("villager trades, applied in order: {{op:\"add\"|\"set\"|\"delete\"|\"move\", trade: number (not for add), buy, buy2 (null removes), sell, max_uses, uses, up}}; {stack}")},
            "equipment": {"type": "object", "description": format!("slots head, chest, legs, feet, main_hand, off_hand, each a stack, null (empty) or {{drop_chance: 0-1}}; {stack}")},
            "clear_equipment": flag("empty every slot"),
            "stand_pose": text("armor stands: a pose by name (a wrong name lists the ones this world has; Bedrock and newer console games have 13 numbered ones)"),
            "pose": {"type": "object", "description": "armor stands: {Head|Body|LeftArm|RightArm|LeftLeg|RightLeg: [x, y, z] degrees}"},
            "small": flag("armor stand"), "show_arms": flag("armor stand"), "base_plate": flag("armor stand"),
            "frame_item": {"description": "item frames: a stack, or null to empty"}, "frame_turns": int("eighth turns of the framed item"), "fixed": flag("item frame cannot be knocked off"),
            "effects": effects(), "remove_effects": names("effect names"), "clear_effects": flag("remove all"),
            "invulnerable": flag(""), "no_ai": flag(""), "invisible": flag(""), "gravity": flag(""), "pick_up_loot": flag(""),
            "loot_table": {"type": ["string", "null"], "description": "null: its own"},
            "shulker_color": text("a color, or default"),
            "retype": text("make it another kind of mob"), "add_rider": text("put a new mob of this kind on it"), "yaw": {"type": "number"},
        })),
        &["pos"],
    );
    add(
        "ride",
        "Put an existing mob on another (mount), take riders off (unmount) or delete them (remove). In Bedrock and older console worlds each rider keeps its own pos; the older console games allow one per mount.",
        in_world(true, json!({"action": {"type": "string", "enum": ["mount", "unmount", "remove"]}, "pos": pos("the mount standing in the world"), "rider": rider(), "rider_pos": pos("mount: the mob that will ride"), "seat": int("unmount, remove: one seat (default all)")})),
        &["action", "pos"],
    );
    add(
        "potion_cloud",
        "Place a lingering potion cloud, or change the one at pos with update. Bedrock cannot hide a cloud's particles.",
        in_world(true, json!({"pos": pos("[x, y, z]"), "update": flag("change the cloud there"), "radius": {"type": "number"}, "seconds": int("how long it lasts"), "forever": flag(""), "effects": effects(), "color": text("#rrggbb"), "particles": flag(""), "shrinks": flag("shrinks with age and use")})),
        &["pos"],
    );
    add(
        "edit_block",
        "Settings of a spawner, locked container, beacon or end gateway; in Bedrock also the item in an item frame.",
        in_world(true, json!({"pos": pos("the block"), "spawner_mob": text("e.g. minecraft:blaze"), "lock": text("name of the key item; \"\" unlocks"), "beacon_primary": {"type": ["string", "null"]}, "beacon_secondary": {"type": ["string", "null"]}, "gateway_exit": pos("[x, y, z]"), "gateway_exact": flag(""), "frame_item": {"description": "Bedrock frames: a stack, or null"}, "frame_turns": int("Bedrock frames: eighth turns")})),
        &["pos"],
    );
    add(
        "create_chunks",
        "Make chunks where the world has none, so blocks can be placed there (Java 1.18+, Bedrock, and consoles inside the map's fixed area): empty, or filled in layers. Chunks that exist are left alone.",
        in_world(true, json!({"from": pos("a block position [x, z]"), "to": pos("the other corner [x, z]"), "layers": {"type": "array", "items": {"type": "object"}, "description": "e.g. [{block:\"bedrock\",from_y:-64},{block:\"dirt\",from_y:-63,to_y:62},{block:\"grass_block\",from_y:63}]; none leaves them empty"}, "biome": text("Java only; default minecraft:plains")})),
        &["from", "to"],
    );
    add("hex_read", "The hex editor: the bytes of a byte, int or long array tag (heightmaps, map colors, block data...), big-endian.", in_world(true, json!({"document": text("from nbt_documents"), "path": text("the array tag"), "offset": int("first byte"), "length": int("bytes (default 256, at most 4096)")})), &["document", "path"]);
    add("hex_write", "Overwrite bytes of a byte, int or long array tag (its size is kept).", in_world(true, json!({"document": text("from nbt_documents"), "path": text("the array tag"), "offset": int("first byte"), "hex": text("e.g. \"0a ff 10\"")})), &["document", "path", "hex"]);
    add(
        "run_command",
        "Run MCToolKit's command line for whole-world jobs: convert between editions (convert java-to-bedrock IN OUT, ...), prune chunks (prune java WORLD OUT --box x,z,w,h [--invert]), NBT and .grf game-rule files (nbt dump|get|set|remove|rename|keys), console saves (console info|extract|to-java|sign-ps3|unprotect-ps3|verify-ps3|resign-ps3), world, region and bedrock info. Add --help for options. Outputs must be new; files changed in place are backed up first.",
        json!({"args": names("the words after `mctk`, one per item")}),
        &["args"],
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        let dir = std::env::temp_dir().join(format!("mctk-mcp-rpc-{}", std::process::id()));
        Session::new(dir, Settings::default())
    }

    #[test]
    fn speaks_the_protocol() {
        let mut s = session();
        let init = answer(&mut s, r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(answer(&mut s, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        let list = answer(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools_listed = list["result"]["tools"].as_array().unwrap();
        // Every world tool is described, once.
        for name in tools::WORLD_TOOLS {
            assert_eq!(tools_listed.iter().filter(|t| t["name"] == *name).count(), 1, "{name}");
        }
        let bad = answer(&mut s, r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_block","arguments":{"pos":[0,0,0]}}}"#).unwrap();
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(answer(&mut s, "not json").unwrap()["error"]["code"], -32700);
        assert_eq!(answer(&mut s, r#"{"jsonrpc":"2.0","id":4,"method":"nope"}"#).unwrap()["error"]["code"], -32601);
    }
}
