# MCToolKit

[![License: LGPL v3+](https://img.shields.io/badge/license-LGPL--3.0--or--later-blue.svg)](LICENSE)
[![Latest release](https://img.shields.io/github/v/release/TwoPlayz/MCToolKit?include_prereleases&label=release)](https://github.com/TwoPlayz/MCToolKit/releases/latest)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg?logo=rust)](https://www.rust-lang.org/tools/install)
[![Open issues](https://img.shields.io/github/issues/TwoPlayz/MCToolKit)](https://github.com/TwoPlayz/MCToolKit/issues)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)
[![Join the Discord](https://img.shields.io/badge/Discord-Join%20the%20community-5865F2?logo=discord&logoColor=white)](https://discord.gg/wC6zC93fTS)

A Minecraft world toolkit written in Rust: convert worlds between Java, Bedrock and Legacy
Console editions, prune chunks, edit NBT, and explore and edit a world in 3D.

<p align="center">
  <a href="https://discord.gg/wC6zC93fTS"><img alt="Join the MCToolKit Discord" src="https://img.shields.io/badge/Join%20the%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white"></a>
</p>

## Screenshots

| World Explorer | Map |
|:---:|:---:|
| ![The World Explorer in 3D, with its tools and the Edit and Prune tabs](docs/screenshots/world-explorer.png) | ![The World Explorer's flat map of a Java world](docs/screenshots/chunk-locator.png) |
| **Prune** | **NBT Editor** |
| ![The Prune tab with a box picking chunks on the map](docs/screenshots/pruner.png) | ![NBT Editor showing a world's level.dat](docs/screenshots/nbt-editor.png) |
| **Converter** | **GRF Editor** |
| ![The converter's Replace step listing blocks an older version cannot hold](docs/screenshots/converter.png) | ![The GRF Editor showing a PlayStation 3 world's game rules](docs/screenshots/grf-editor.png) |
| **Saving for Xbox 360** | **Saving for PlayStation 3** |
| ![The Xbox 360 save window with a .bin package's details](docs/screenshots/xbox-save.png) | ![The PlayStation 3 save window](docs/screenshots/ps3-save.png) |
| **Saving for Bedrock** | **Saving for Wii U** |
| ![The Bedrock save window: world folder, .mcworld file or both](docs/screenshots/bedrock-save.png) | ![The Wii U save window: a save folder, or sent to the console](docs/screenshots/wiiu-save.png) |

> **Early release.** Converted Java and Bedrock worlds were opened in Minecraft on a PC, and converted
> console saves were loaded in the RPCS3, Cemu and Xenia emulators. **No real Xbox 360 or Wii U console
> has been tried**: those saves were checked in emulators and by reading them back, so treat them as
> untested on a device. The Linux and macOS builds have had little use. Keep a backup of your world and
> expect missing or broken parts. Found a problem? Join the community on Discord:
> <https://discord.gg/wC6zC93fTS>
## What it does

| Tool | What you can do |
|---|---|
| **Converter** | Java 1.8 – 26.3 (every release, as source and target) ↔ Bedrock (writes 1.17.41 to 1.26.60), and Legacy Console (Xbox 360, PS3; Wii U untested) ↔ Java, with a replace step for blocks the target cannot hold. Also reads older Java worlds (before 1.13, with numeric block ids) and older Bedrock worlds (from 1.2.13) when converting. |
| **World Explorer** | A 3D view and flat map of a world (Java, Bedrock and Console) with real blocks, lighting, mobs, particles and a time of day, and the tools to change it, below. |
| **Prune** | A tab of the World Explorer: remove chunks (or keep only some) by Box, Circle, Polygon, Split or Time shapes drawn on the map, with a backup. |
| **NBT Editor** | Open worlds, players, maps and single NBT files; typed tree with undo; a hex editor for byte, int and long arrays; find by name or value (Ctrl+F, then Enter); tags copy and paste as SNBT text; search every record of a Bedrock database by text or hex; **Edit Sign** and **Edit Book** screens (right-click a sign or a book and quill / signed book) with a line or page at a time, the game's limits, and buttons for colors and styles (bold, italic, underline, strikethrough and the scrambled text that animates in the game) so no codes need typing. **World settings and game rules** of a Java or Bedrock world as switches and boxes: game mode, difficulty, hardcore, cheats, weather, spawn and every game rule (in the Files list, or right-click a `level.dat`). |
| **GRF Editor** | Read, edit and create console game rules files (`.grf`): their rules, boxes, schematics and files, and add one to a console world. |
| **AI (MCP)** | Let an AI app (Claude, ChatGPT etc.) use all of this: [Using it with an AI](#using-it-with-an-ai-mcp). |

**Discord Rich Presence** (Settings, on by default, needs the Discord app running) shows on your Discord profile what you are doing, for example *Exploring a world* and the edition, and how long MCToolKit has been open. It never shows a world's name, a path or a player, and turning it off clears it.

**Seasonal themes** (Settings, on by default) let leaves fall behind the app's pages from September to November and snow from December to February, with lights and a hat on the logo in December. They never cover a world, its map or its data, and stand still while you use another window. Nothing falls while a world is shown in 3D, or with Reduce Motion on.

**Wii U over Wi-Fi.** With FTP homebrew (FTPiiU) running on the console, the Wii U world picker takes its address, lists every world on it (filter by player and by the game's region), and opens one by copying it off. The converter's Save dialog has Send to Wii U: pick the player and region, and the world is added as a new save (nothing on the console is replaced). Untested on real hardware.

**Names and pictures.** A converted world keeps the name the source gives it, and its picture is the MCToolKit logo in every edition, so you can tell it was made with the tool. Saving edits from the editor puts the logo on the world too; a Java or Bedrock world moved to another version of the same edition keeps its own picture.

The app's shortcuts are listed by pressing `?` and can be changed in Settings, Keyboard Shortcuts.

### World Explorer

The **Edit** tab changes the world, the **Prune** tab removes chunks. **Fixed Cam** follows the
land and **Free Cam** goes anywhere; drop back to the flat map with **Top-down**. In 3D the tools are
down the left of the view and the chosen tool's settings on the right, with what it puts in always
below them: the blocks (one, or a mix), the item or mob, the biome or the effects, each in a list to
search. Every tool goes the same way: choose, see what will happen, then do it (its button, or
Enter); Esc puts it down. Every change can be undone (Ctrl+Z, or right-click Undo for the list of
steps) and is written back, with a backup, when you save. If something else has changed the world since you
opened it, such as the game, you are asked before it is written over.

On the flat map and in Top-down a click picks a chunk instead (Shift+click: one more), for **Open
Chunks** to open in the NBT Editor. A tool in hand, and what is selected with it, waits until you are
back in 3D.

Both cameras are controlled like a 3D editor's scene view:

| In 3D | Does |
| --- | --- |
| Right-drag | Look around |
| W A S D | Fly the way you look, switching to Free Cam if needed (Shift: faster; Space up, Ctrl down) |
| Alt+drag | Orbit the point looked at (with the Brush, Alt+drag paints instead) |
| Middle-drag, or drag with the Select tool | Move the view |
| Scroll | Zoom (Free Cam: change the flying speed) |
| F | Focus on the selection |

Scrolling past the Top-down view takes a few notches, so it does not tilt into 3D by accident. In
the **Prune** tab the closest zoom shows the blocks from straight above, without perspective, and
the camera never turns.

- **Select and edit.** Click a block, a mob or a box of blocks. The right-click menu moves or
  deletes it; a block is also turned there, given other states (a stair's shape, a door's
  hinge...) or changed to another. Drag the turn handle to face a mob another way.
- **Players and signs.** Every saved player stands where they were left (Java, Bedrock and console
  worlds), with their name and inventory on hover; right-click a player to edit their file, or drag
  the turn handle to face them another way. Signs show their text on both faces. In the NBT
  Editor, right-click a player or mob, a dropped item or a block entity, or a player in the
  Files list, to **Locate in Explorer**: the free camera starts a few blocks away, looking at it.
- **Box Select, Fill and Replace.** Click the corners and the height, then size the box by its
  handles or its numbers, or move it with the arrow keys, and up and down by the arrows above it.
  **Fill** puts the blocks chosen in it once you press its button; **Replace** lists the blocks in
  it with how many there are, to pick the ones to change. A middle click (or E) takes the block
  under the pointer.
- **Brush, copy and paste.** Spheres and cubes of any size, on the block pointed at or the middle of
  its chunk, with a mixed palette of blocks; paint anywhere, only where there is something, or only
  on the terrain below; paste and move boxes with a hologram, turn and mirror them.
- **Place.** One tool for a block (R turns it), an armor stand, an item frame, a minecart or boat,
  or a mob.
- **Mobs and riders.** Add a rider (a new mob or one in the world), unmount it, or delete it; a
  mount seats one rider (two in a boat or on a camel). Riders can be selected like any mob.
- **Edit Mob.** Right-click a mob in the 3D view to open it in the NBT Editor, where it is found
  and selected in its chunk. **Options** above the tree (or a right-click on the mob in it) edits
  its gear and inventory slots, a villager's occupation and trades, the way it faces and the kind
  of mob it is, and sets whole-mob defaults.
- **Armor stands and item frames.** In the same **Options**: put an item on each slot of a stand,
  pose it, make it small or armed; set, turn and take out the item of a frame, make it invisible
  or fixed.
- **Containers and beacons.** Lock chests, shulker boxes and dispensers; a **Beacon** submenu sets
  the primary and secondary power (any effect, not only the game's list), activates or disables
  the beacon, and shows its details in the 3D view.
- **Biomes.** The **Biome** tool draws a box as Box Select does, in the biome's colour and in steps
  of the game's own 4 x 4 x 4 block cells (or the full height, which it always is in worlds that keep
  one biome for a whole column). Pick a biome from a searchable list, or take the one under the
  pointer, and press **Set biome**; the flat map's Biomes view and the sky follow it (a Nether or
  End biome gives that sky). Works on Java (every era), Bedrock and Console worlds.
- **Game rule boxes.** In a console world, a tool of its own (U) shows the boxes its `.grf` marks
  out, on the flat map and in 3D: named areas, kill zones, the bounds players are kept in. Click one
  to pick it, drag its sides or type its corners, move it with the arrow keys, add and delete boxes.
  A second tool (L) does the same for the Glide mini game's boosts and updrafts, with an arrow for
  the way each pushes, its speed or lift, and the height the lift ends at. Ctrl+Z undoes their
  changes while one of the two is chosen.
- **Potion clouds and effects.** Place and edit lingering clouds (effects, strength, time or
  for ever, radius, colour, particles); mobs with effects show their particles.
- **Schematics.** Import a `.schem`, `.schematic`, Java structure `.nbt` or Bedrock `.mcstructure`
  file and place it, or export the selection as one.
- **Find.** Search a world for blocks and mobs by name and fly to them.
- **View.** Day or night, full bright, render distance, slicer, the free camera, a map overview.

Changes made in the explorer are shown in the NBT tree and chunk tabs without saving first
(marked edited, added or deleted), and share one undo history with the tree.

Every edition can place mobs, armor stands, item frames, minecarts, boats, riders and potion clouds, and
edit mob gear, villager jobs and trades, armor stand poses, beacons and locks. What an edition does not keep
is not offered: Bedrock and the newer console games pose armor stands only in their 13 numbered poses,
Bedrock potion clouds cannot hide their particles, and the older console games allow one rider per mount.

### What the converter carries over

Blocks (including waterlogging), biomes, height maps, `level.dat`, block entities (chests and
other containers, signs, spawners, banners, beds, skulls, lecterns, brewing stands and the rest),
mobs and paintings, item frames, and the local player. Items convert with enchantments, names,
lore, books, potions and container contents.

Items on the ground, falling blocks, and what chest and hopper minecarts and chest boats hold are
carried between Java, Bedrock and (to and from Java) the console editions. Item details that
both games have go across: enchantments, names and lore, armor trims, the blocks an item can be
placed on or break, fireworks and firework stars, a loaded crossbow's arrow, books, potions,
colors and container contents.

Between Java and Bedrock, mobs also keep what they wear and hold, saddles and chests, tameness,
sitting and collar color, their coat or other variant, a villager's job, biome, level and trades,
status effects, riders and leashes (including to fence posts, and a vehicle the player sits in).

Mobs keep the same between Java versions, where the older one has it: what they wear and hold, riders,
owners, jobs and trades, and their speed, health and other attributes.

Worlds of Java 1.12 and older and of the consoles hold only numbers for their blocks. What depends on the
blocks beside them is worked out when they are converted: how fences, panes and walls join, where redstone
dust runs, the halves of double chests and doors, the corners of stairs, and how far leaves are from a log.
At the edge of a chunk that is left to Java, which does it when it loads the chunk. Bedrock does not: there
a wall or a double chest that crosses the edge of a chunk stays apart.

A Bedrock world does not know your Java account. Going to Java, give your account's UUID (in the
converter's options, or `--java-uuid` on the command line) and the Bedrock player's inventory and
pets become yours; without it pets are tied to an ID no account has.

Not converted: mob AI state (targets, paths, memories, and Java's `NoAI`), effects the other
game does not have (such as Glowing and Luck), pets owned by other players, and item details with
no equivalent in the other game (Bedrock's item lock and keep-on-death, Java's attribute
modifiers on Bedrock items). The report at the end of a conversion lists what was left out.

How it was checked, on sample worlds only:

- Java 26.3 → Bedrock: all 258 million blocks of the sample match their mapping; Bedrock → Java
  matches all 2.3 million blocks of a Bedrock 1.26.60 world; a round trip of a 26.3 world
  (474.8 million blocks) returns 99.86 % identical. All but 173 of the rest are cave air, which
  Bedrock does not have, and leaf distances, which Bedrock does not store and which are worked
  out again by Java's own rule.
- Legacy Console → Java → Bedrock: 89 million blocks across a PS3 and an Xbox 360 save match, and
  all 80 containers and 388 item stacks in them match.
- Pruner: each shape selection and its inverse keep exactly the expected chunks, byte for byte.
- Older Bedrock worlds (`{name, val}` blocks and numeric ids) are covered by unit tests only.
- Older Java versions: two worlds the game had saved (4,830 and 22,247 finished chunks) went to an older version and
  back. Through 1.15.2, 1.16.5, 1.20.1 and 1.21.11 every fence, wall, pane, stair, door, chest, leaf and redstone wire
  that version has came back as the game had it. 1.12.2 holds only numbers: of the 4,929 of them inside a chunk whose
  neighbors it has too (without the leaves), all but 9 did, which the game's own structures had left unjoined. Leaves
  stay with their tree, but not always at their exact distance from it. None of these worlds was opened in those
  versions of the game.
- Older Bedrock versions: a world of 144.7 million blocks, written for eight of them from 1.17.41 to 1.21.93 and converted
  back to Java, returns every block that version can hold but for 12 joins and stair corners. None of the eight was opened
  in its version of the game.

A Bedrock world is saved as a world folder, a `.mcworld` file or both.

Console saves: a PlayStation 3 world is saved as a save folder signed for your account (region,
Account ID, PSID, User ID), unencrypted for emulators such as RPCS3, or as its `GAMEDATA` alone. An
Xbox 360 world is saved as a `savegame.dat` or a `.bin` package for your profile and console; a
`.bin` that could not be signed is rejected by a retail console. None of it has been tried on a real
console. Wii U saves are untested (no sample). Every conversion, in every direction, runs on all cores through one shared scheduler.

## Mapping updates

The block and version tables are built into the app, and it also checks this repository for
newer ones on the splash screen (with the update check). Pushing a change under
`crates/mctk-registry/data`, `crates/mctk-mapping/data` or `crates/mctk-convert/data` to `main`
is all it takes: apps built before that commit download the changed files, and new version tables
appear in the converter's version lists. If a change to a table's layout needs new code, raise the
number in `crates/mctk-registry/data/format.txt`; older apps then wait for a release. The
command-line tool uses the built-in tables only.

## Downloads

Every [release](https://github.com/TwoPlayz/MCToolKit/releases/latest) has the app (`MCToolKit`) and the
command-line tool (`mctk`) for:

| File | For |
| --- | --- |
| `MCToolKit-v<version>-windows-x64.zip` | Windows 10 and 11, 64-bit (most PCs). The in-app *Update Now* installs this one. |
| `MCToolKit-v<version>-win32-x86.zip` | Windows 7 and later: older PCs that cannot run the 64-bit build. It is a 32-bit program and needs more care with big worlds (a 32-bit program can use about 2–4 GB of memory). |
| `MCToolKit-v<version>-linux-x64.tar.gz` | Linux, 64-bit (built on Ubuntu 22.04; needs GTK 3 and a recent glibc). |
| `MCToolKit-v<version>-macos-arm64.tar.gz` | macOS on Apple silicon. |
| `MCToolKit-v<version>-macos-x64.tar.gz` | macOS on Intel. |

The Linux and macOS builds are not signed or notarized. On macOS, if the system says the program cannot be
opened, remove the quarantine mark once with `xattr -dr com.apple.quarantine MCToolKit mctk`, or allow it in
*System Settings → Privacy & Security*. On Linux, unpack with `tar -xzf` and run `./MCToolKit`.
Updates on Linux and macOS are manual: the app opens the release page.

### Graphics

The window and the 3D map view are drawn with the graphics card. By default (*Settings → Graphics → Automatic*) the app uses
Vulkan on Windows (then Direct3D 12, then Direct3D 11), Metal on macOS and Vulkan on Linux, and tries the next one
(finally OpenGL) when one cannot start. A Windows PC without a usable graphics card or driver is drawn in
software. If the window does not open, flickers, or you have an old graphics card (or a PC from before about
2012) choose another one: *Settings → Graphics*, the `--renderer vulkan|dx12|dx11|gl` switch, or the
`MCTK_RENDERER` environment variable (the switch wins over the variable, the variable over the setting).
On Windows, Direct3D 11 is the choice for old graphics cards and needs nothing installed. The 3D map view looks
the same with every choice; only an OpenGL driver too old for it (before OpenGL 3.3) gets the app's own, slower
drawing of it.

## Building from source

### 1. Prerequisites

- **Rust 1.89 or newer** (edition 2024), stable channel: install with
  [rustup](https://rustup.rs/), or run `rustup update` if you already have it.
  - Windows: [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
    with the *Desktop development with C++* workload (this is also what rustup asks for).
  - Linux: `build-essential` (or your distribution's equivalent) plus the development packages for
    the windowing and file-dialog libraries, for example on Debian/Ubuntu:
    `sudo apt install build-essential pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev libx11-dev`
  - macOS: Xcode command line tools (`xcode-select --install`).
- **Git**, to clone the repository.

MCToolKit is developed and tested on Windows. The Linux and macOS builds are made by the release workflow
from the same sources and have had little use; reports and fixes are welcome.

### 2. Get the source and build

```
git clone https://github.com/TwoPlayz/MCToolKit.git
cd MCToolKit
cargo build --release
```

The first build downloads and compiles the dependencies and takes a few minutes; later builds
are quick. Build only what you need with `-p`:

```
cargo build --release -p mctk-gui   # the desktop app
cargo build --release -p mctk-cli   # the command-line tool
```

Release builds use thin link-time optimisation, so the first one takes a few minutes longer.

The programs are written to `target/release/`: `MCToolKit.exe` (the app) and `mctk.exe`
(the command-line tool); on Linux and macOS there is no `.exe`. The app is a single file that
carries its own fonts and icons, so you can copy it anywhere.

### 3. Run

```
cargo run --release -p mctk-gui             # the desktop app
cargo run --release -p mctk-cli -- --help   # the `mctk` command-line tool
```

Use `--release`: world conversion and map rendering are many times slower in a debug build.

## Command line

The `mctk` tool covers the same conversions (every route, option and save setting of the Converter, through the same
code), pruning, and NBT and game rule editing, without the window. The World Explorer is in the app only. Examples:

```
mctk convert java-to-bedrock "New World" out-bedrock --mcworld
mctk convert bedrock-to-java "My World.mcworld" out-java
mctk convert console-to-java savegame.dat out-java --java-version 1.21.1
mctk convert java-to-console "New World" out-ps3 --platform ps3 --account-id 0123456789abcdef
mctk convert java-to-bedrock "New World" out --list-replacements
mctk prune java world pruned --circle 0,0,500 --time ">=1200"
mctk world info "path/to/world"
mctk nbt dump level.dat
mctk nbt set level.dat Data/LevelName '"New name"'
mctk nbt set my-ps3-save Rules/0/Name '"MapOptions"' --entry requiredGameRules.grf
mctk nbt get my-ps3-save Level/InhabitedTime --chunk "9,0"
```

`mctk convert <route> --help` lists a route's options. `mctk nbt set`, `remove` and `rename` change the file where it
is and keep what was there before, named with the date and time (`..._MCTBackup_2026-12-19_23-45-12`). Like the app, it uses newer block tables the app has
downloaded.
Settings are stored under `%APPDATA%\MCToolKit` (`~/.config/MCToolKit`
elsewhere). Working copies and unsaved conversion results are removed after a week, and stale
`mctk-...` folders in the system temp folder a day after a run that did not finish (a world copied from a Wii U
stays if you saved it since).

## Using it with an AI (MCP)

MCToolKit is also an [MCP](https://modelcontextprotocol.io) server, so an AI app (Claude, ChatGPT etc.) can use it:
"build a stone watchtower at 120 70 -40 in my survival world", "fill that room with chests of food", "convert this
PS3 world to Java". `MCToolKit.exe --mcp` runs the server on standard input and output, with no window.

### Set up

The server runs on your computer, so the AI app has to be able to start a local MCP server (a "stdio" server).

In the app, Settings, AI Assistant, **Copy MCP configuration** copies this with your path filled in. Add it to your
AI app's MCP settings, then restart the app:

```json
{
  "mcpServers": {
    "mctoolkit": { "command": "C:\\path\\to\\MCToolKit.exe", "args": ["--mcp"] }
  }
}
```

An app that asks for a command instead takes the path to `MCToolKit.exe` with the argument `--mcp`.

### The `mctk` skill

[skills/mctk/SKILL.md](skills/mctk/SKILL.md) tells an AI how to use these tools well: the order to work in,
coordinates, how to build and check a structure, and each edition's limits. If your AI app supports skills, add the
`skills/mctk` folder the way it asks (a copy in its skills folder, or a zip upload); otherwise give it the file as
instructions.

### Watching the AI work

By default the AI works on world files by itself. Turn on **Settings, AI Assistant, Let AI work in this window**, and
it opens and edits worlds in the running app instead: you see each change and can undo it with Ctrl+Z. The app listens
on this computer only, and only to a program that reads the token it keeps in `%APPDATA%\MCToolKit`. Keep the window
open (not minimized) while the AI works.

### What the AI can do

| Area | Tools |
|---|---|
| Worlds | `list_worlds`, `open_world` (optionally on a copy), `open_worlds`, `close_world`, `save_world`, `undo`, `redo`, `list_backups`, `restore_backup` |
| Look | `world_info`, `get_block`, `get_region`, `get_surface`, `map_image` (a top-down picture), `view_3d` (a 3D picture from any angle), `show_3d` (point the app's 3D view), `find`, `get_entities`, `get_block_entities` |
| Build | `build` (blocks, boxes, walls, outlines, spheres, cylinders, lines, layer-by-layer plans, up to 500,000 blocks a call), `replace_blocks`, `set_block_properties`, `set_biome`, `delete_chunks` |
| Move around | `copy`, `cut`, `paste`, `move_box`, `turn_box` (with rotating and mirroring), `create_chunks` (new chunks to build in), `import_schematic`, `export_schematic` |
| Entities and containers | `spawn_entity`, `update_entity`, `delete_entities`, `set_block_entity` (chest items, spawners...), `set_sign_text` (a sign's lines with `&c` colour and `&l` style codes) |
| Mobs and special blocks | `get_mob`, `edit_mob` (equipment, effects, villager jobs and trades, armor stand poses, item frames), `ride`, `potion_cloud`, `edit_block` (spawners, locks, beacons, gateways, Bedrock item frames) |
| World settings | `get_world_settings`, `set_world_settings` (game mode, difficulty, hardcore, cheats, weather, spawn and game rules of Java and Bedrock worlds, by any edition's name for a rule) |
| NBT | `nbt_documents`, `nbt_get`, `nbt_set`, `nbt_remove`, `nbt_revert` (level.dat, players and inventories, chunks, database records) |
| Hex editor | `hex_read`, `hex_write` (byte, int and long arrays) |
| Names | `list_blocks`, `block_info`, `list_items`, `list_entities`, `list_biomes` |
| Whole worlds and files | `run_command`: the converter, the pruner, NBT and `.grf` files and console saves, as the `mctk` command line has them |
| App | `get_settings`, `set_setting` (world folders, working folder, language, theme, seasonal themes, reduce motion, Discord Rich Presence, log, update check, key bindings), `check_for_updates`, `install_update`, `update_mappings`, `resource_pack` |

### Safety

- Changes are held until `save_world`; the whole world is copied to `%APPDATA%\MCToolKit\mcp-backups` before the
  first save, and every save keeps the files it replaces beside them (`_MCTBackup_2026-12-19_23-45-12`). These
  backups are not removed automatically.
- Nothing is written while a game has the world open, or if the world changed on disk since it was read. Seeing a
  game's lock works on Windows only, and some emulators take none: close the game first anyway.
- Converting, pruning, copying and restoring never write over an existing world. `nbt` and console commands that
  change a file in place back it up first.
- The AI never uses the Xbox 360 signing keyvault: it cannot write or edit a `.bin`. For a world opened from a
  `.bin` it saves a `savegame.dat` to a new file, which you put into the `.bin` with the app's Save dialog.
- Whatever the AI reads from a world (signs, books, names) is sent to the AI app you connected.

### What the AI cannot do

- Create a new world. It can add empty or layered chunks to an existing one (`create_chunks`), but not generate
  natural terrain.
- Do anything inside a running game or on a server: it works on saved worlds.
- Click the app's own screens or menus. The tools do the same work another way; `view_3d` draws blocks in their map
  colors with simple shapes and shows entities as colored boxes, not with the game's textures and models.
- Hide a potion cloud's particles in Bedrock, or write an Xbox 360 `.bin` (it signs with a private key).
- Pose armor stands limb by limb on Bedrock and the newer console games: those games store one of 13 numbered poses
  and nothing else.
- On Bedrock and console worlds, carry every Java detail of an entity or block entity: what that edition has no
  place for is dropped.
- On Java 1.20.5 to 1.21.4 worlds, translate item data to those versions' exact form: what it gives is written as
  given.
- Edit worlds of editions the app cannot open (Switch, Vita, PS4 and so on).

## Languages

The app's text is in `crates/mctk-gui/lang`, one JSON file per language. It ships with US English
(`en_US.json`, the source), British English, Spanish (Spain and Mexico), French, German, Italian, Brazilian
Portuguese, Dutch, Polish, Russian, Japanese, Korean and Chinese (Simplified and Traditional).
Japanese, Korean and Chinese are drawn with the system's own fonts. By default the app follows the system's language (the Windows display language,
or `LANGUAGE`/`LC_ALL`/`LANG` elsewhere) and uses US English when there is no file for it; Settings,
Language picks one instead. To add a language:

1. Copy `en_US.json` to `<code>.json` (for example `de_DE.json`) and translate the values. Leave the
   keys and the `{placeholders}` as they are; a placeholder may move within its sentence.
2. Add a line to `LANGUAGES` in `crates/mctk-gui/src/i18n.rs` with the code, the language's own name,
   the file and its plural rule (`one_or_other` fits English; write another function if the language
   counts differently, with the forms in the file: `{"one": .., "few": .., "other": ..}`).

Anything a file does not have is shown in English. `cargo test -p mctk-gui i18n` checks the file.
The command line, and messages and report lines from the conversion libraries, are in English only.

## Crates

| Crate | Purpose |
|---|---|
| `mctk-nbt` | NBT codec (big/little endian), compression detection, SNBT |
| `mctk-anvil` | Java Anvil region files |
| `mctk-java` | Java world model: `level.dat`, dimensions, chunks of every era, block states |
| `mctk-leveldb` | Pure-Rust LevelDB reader and writer (Mojang's zlib/deflate blocks) |
| `mctk-bedrock` | Bedrock worlds: folders and `.mcworld`, chunk keys, subchunks, biomes |
| `mctk-console` | Legacy Console saves: Xbox 360 and PS3 archives, chunk formats |
| `mctk-mapping` | Block, biome, item and entity tables, including the pre-1.13 id tables |
| `mctk-convert` | Edition conversion, every path on the shared multi-core scheduler |
| `mctk-par` | The one scheduler every converter, the database writer and the scans use to spread work over the cores |
| `mctk-prune` | The pruner |
| `mctk-registry` | The block and state registries of every Java and Bedrock version |
| `mctk-replace` | Finding and replacing blocks across editions (the converter's replace step) |
| `mctk-gen` | Developer tool that generates the data tables in `mctk-mapping` from the games' own files |
| `mctk-world` | Edition detection and chunk listing |
| `mctk-cli` | The `mctk` command-line tool |
| `mctk-gui` | The desktop app |

## Updates

A start-up screen checks GitHub for a newer release and the game assets for the newest
Minecraft. When there is a newer release, a dialog offers *Update Now* or *Later*, and a banner
in the title bar opens it again. *Later* asks again at the next start. On Windows *Update Now*
downloads the release, puts it in place of the running program and restarts; elsewhere it opens
the download page. Settings → General has a *Check for Updates* button, and
*Check for Updates on Startup* turns the start-up check off.

## Credits and data sources

MCToolKit builds on public data and open-source work. The complete list of external code, data
and Rust dependencies with their licences is in
[`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md), and in the app under
**Settings → About & Licenses**. Per-source details:

- [`crates/mctk-mapping/data/NOTICE.md`](crates/mctk-mapping/data/NOTICE.md): the block, biome,
  item and entity tables, generated from the games themselves.

Minecraft is a trademark of Mojang Synergies AB. MCToolKit is not affiliated with Mojang or
Microsoft.

## Licence

MCToolKit is free software under the **GNU Lesser General Public License, version 3 or (at your
option) any later version** (`LGPL-3.0-or-later`); the full text is in [`LICENSE`](LICENSE). In
short: you can use, modify and share it; if you distribute a modified version of the MCToolKit
code, its source must be available under the same licence.

Third-party code and data keep their own licences, all compatible with the LGPL, listed in
[`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md).

Want to help? See [`CONTRIBUTING.md`](CONTRIBUTING.md).