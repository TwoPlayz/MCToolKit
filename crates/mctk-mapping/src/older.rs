//! How older Bedrock versions spell the blocks of the newest one, to write their worlds and to read them. The registry of
//! an older version has rows for it (`D` lines): a block of the newest version, and what that one calls it. The rows come
//! from changing one state of a block at a time, so a block with more of them changed has none. Its spelling is worked out
//! from the rows of its name.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use mctk_nbt::{Compound, Tag};
use mctk_registry::{BlockDef, Registry, builtin};

use crate::{BEDROCK_BLOCK_VERSION, BedrockBlock, bedrock_key, legacy::typed, mappings, newest_bedrock};

/// A block as a row spells it (`name|key=b:1,key2=s:x`): the values of its states, and its name under "", as a name can
/// change like a state does.
type Spec<'a> = BTreeMap<&'a str, &'a str>;

/// A state that changes, with its value before and after (none where the block has no such state).
type Step<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

fn spec(text: &str) -> Option<Spec<'_>> {
    let (name, states) = text.split_once('|')?;
    let states = states.split(',').filter(|s| !s.is_empty()).map(|s| s.split_once('='));
    std::iter::once(Some(("", name))).chain(states).collect()
}

fn block(s: &Spec) -> BedrockBlock {
    let states = s.iter().filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.to_string(), typed(v))).collect();
    BedrockBlock { name: s[""].to_string(), states }
}

/// A block as [`spec`] reads it.
fn text(b: &BedrockBlock) -> String {
    let b = b.to_state();
    format!("{}|{}", b.name, b.properties.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(","))
}

/// Every state a version has of a block.
fn states<'a>(name: &'a str, def: &'a BlockDef) -> Vec<Spec<'a>> {
    let mut all = vec![Spec::from([("", name)])];
    for (k, values) in &def.properties {
        let with = |s: &Spec<'a>, v: &'a str| s.iter().map(|(k, v)| (*k, *v)).chain([(k.as_str(), v)]).collect();
        all = all.iter().flat_map(|s| values.iter().map(move |v| with(s, v))).collect();
    }
    all
}

/// Whether a version has exactly this block: its name, all of its states and no other, each with a value it has there.
fn fits(version: &Registry, s: &Spec) -> bool {
    version.blocks.get(s[""]).is_some_and(|def| {
        def.properties.len() + 1 == s.len() && def.properties.iter().all(|(k, values)| s.get(k.as_str()).is_some_and(|v| values.iter().any(|x| x == v)))
    })
}

/// What has to change to make block `a` into block `b`.
fn steps<'a>(a: &Spec<'a>, b: &Spec<'a>) -> Vec<Step<'a>> {
    let more = b.keys().filter(|k| !a.contains_key(*k));
    a.keys().chain(more).map(|k| (*k, a.get(k).copied(), b.get(k).copied())).filter(|(_, before, after)| before != after).collect()
}

/// What a row says, as (block of the newest version, the older one's). The game that was asked went on meanwhile: a row for
/// air is of a block that was gone by then and says nothing, and one for a furnace, a lamp, an ore or a repeater holds for
/// the lit or powered one and the other, as they went out or lit up.
fn row<'a>(new: &'a str, old: &'a str) -> Vec<(Spec<'a>, Spec<'a>)> {
    let (Some(mut new), Some(mut old)) = (spec(new), spec(old)) else { return Vec::new() };
    if new[""] == "minecraft:air" {
        return Vec::new();
    }
    let known = |name: &str| mappings().bedrock_by_name.get_key_value(name).map(|(name, _)| name.as_str());
    let off = new[""].replacen(":lit_", ":", 1).replacen(":powered_", ":unpowered_", 1);
    let on = if off.contains(":unpowered_") { off.replacen(":un", ":", 1) } else { off.replacen(':', ":lit_", 1) };
    match (known(&off), known(&on)) {
        (Some(off), Some(on)) if old[""] == off || old[""] == on => [off, on].map(|name| {
            (new.insert("", name), old.insert("", name));
            (new.clone(), old.clone())
        }).to_vec(),
        _ => vec![(new, old)],
    }
}

/// Rows from one spelling to another.
struct Rows<'a> {
    by_name: BTreeMap<&'a str, Vec<(Spec<'a>, Spec<'a>)>>,
    /// What changes in the other spelling when one state does, as two rows of a name tell that differ in it alone. Kinds of
    /// blocks may differ in that (they count their sides in another order), so there can be several.
    changes: HashMap<Step<'a>, Vec<Vec<Step<'a>>>>,
}

impl<'a> Rows<'a> {
    fn new(rows: impl IntoIterator<Item = (Spec<'a>, Spec<'a>)>) -> Self {
        let mut by_name: BTreeMap<_, Vec<_>> = BTreeMap::new();
        rows.into_iter().for_each(|row| by_name.entry(row.0[""]).or_default().push(row));
        let mut changes: HashMap<_, Vec<_>> = HashMap::new();
        for rows in by_name.values() {
            for ((a, a_other), (b, b_other)) in rows.iter().flat_map(|a| rows.iter().map(move |b| (a, b))) {
                if let [step] = steps(a, b)[..] {
                    let (known, change) = (changes.entry(step).or_default(), steps(a_other, b_other));
                    if !known.contains(&change) {
                        known.push(change);
                    }
                }
            }
        }
        Rows { by_name, changes }
    }

    /// The other spelling of a block that has a row.
    fn row(&self, block: &Spec) -> Option<&Spec<'a>> {
        self.by_name.get(block[""])?.iter().find(|(from, _)| from == block).map(|(_, to)| to)
    }

    /// The other spelling of a block without one: the first that `fits` of those made from the rows of its name, the most
    /// alike first.
    fn other(&self, block: &Spec<'a>, fits: impl Fn(&Spec) -> bool) -> Option<Spec<'a>> {
        let mut near: Vec<_> = self.by_name.get(block[""])?.iter().map(|(from, to)| (steps(from, block), to)).collect();
        near.sort_by_key(|(steps, _)| steps.len());
        near.into_iter().find_map(|(steps, to)| {
            let mut to = to.clone();
            for step in &steps {
                let known = self.changes.get(step).into_iter().flatten().find(|change| change.iter().all(|(k, before, _)| to.get(k) == before.as_ref()));
                // A state no rows tell about is the same in both, where the other has it.
                let same = to.contains_key(step.0).then_some(std::slice::from_ref(step));
                for &(k, _, after) in known.map(Vec::as_slice).or(same).unwrap_or_default() {
                    match after {
                        Some(v) => to.insert(k, v),
                        None => to.remove(k),
                    };
                }
            }
            fits(&to).then_some(to)
        })
    }
}

/// How one older version spells the blocks of the newest: those it spells another way, by [`bedrock_key`].
pub struct Spellings(HashMap<String, Arc<BedrockBlock>>);

impl Spellings {
    /// The spellings of a version, made when they are first asked for and kept: there is one of each, however often it is
    /// converted to.
    pub fn of(version: &Registry) -> &'static Spellings {
        static MADE: Mutex<BTreeMap<String, &'static Spellings>> = Mutex::new(BTreeMap::new());
        MADE.lock().unwrap().entry(version.version.clone()).or_insert_with(|| Box::leak(Box::new(Spellings::new(version))))
    }

    fn new(version: &Registry) -> Spellings {
        if version.downgrades.is_empty() {
            return Spellings(HashMap::new());
        }
        let mut rows: Vec<(Spec, Spec)> = version.downgrades.iter().flat_map(|(new, old)| row(new, old)).collect();
        // A block the version has by its own name was not renamed: the grass died, the copper aged. (Not so where the older
        // one is no block of today: lava had a cauldron of its own.)
        rows.retain(|(new, old)| new != old && (new[""] == old[""] || !version.has_block(new[""]) || todays_states(old[""]).is_none()));
        // The same block with another value was going on too (it dried, grew or fell), unless every value that goes away
        // comes back for another one: then that version counts its sides in another order.
        let moved = |(new, old): &(Spec, Spec)| new[""] == old[""] && new.keys().eq(old.keys());
        let lost: HashSet<String> = rows.iter().filter(|r| moved(r) && !rows.iter().any(|(new, _)| *new == r.1)).map(|r| r.0[""].to_string()).collect();
        rows.retain(|r| !moved(r) || !lost.contains(r.0[""]));

        let rows = Rows::new(rows);
        let own = |s: &Spec| fits(version, s);
        // The block with the states the version has of it: a state that came later is left out.
        let fewer = |s: &Spec<'static>| {
            let def = version.blocks.get(s[""])?;
            let s: Spec = s.iter().filter(|(k, _)| k.is_empty() || def.properties.contains_key(**k)).map(|(k, v)| (*k, *v)).collect();
            own(&s).then_some(s)
        };
        let (mut table, mut made) = (HashMap::new(), HashMap::new());
        for now in newest_bedrock().into_iter().flat_map(|r| &r.blocks).flat_map(|(name, def)| states(name, def)) {
            let older = match rows.row(&now) {
                Some(older) => Some(older.clone()),
                None if own(&now) => None,
                None => rows.other(&now, own).or_else(|| fewer(&now)),
            };
            // (Many of today's blocks are one there: they share it.)
            if let Some(older) = older {
                let now = block(&now);
                table.insert(bedrock_key(&now.name, &now.states), made.entry(older).or_insert_with_key(|s| Arc::new(block(s))).clone());
            }
        }
        Spellings(table)
    }

    /// The older spelling of a block, when it is another one.
    pub fn get(&self, b: &BedrockBlock) -> Option<&BedrockBlock> {
        if self.0.is_empty() { None } else { self.0.get(&bedrock_key(&b.name, &b.states)).map(|b| &**b) }
    }
}

/// How older versions spelled the blocks of the newest: the rows of all of them together, the other way round.
struct Old {
    rows: Rows<'static>,
    /// What was asked for before: a world has the same blocks over and over.
    found: RwLock<HashMap<String, Option<BedrockBlock>>>,
}

/// The states of today's block of a name, if there is one.
fn todays_states(name: &str) -> Option<&'static Compound> {
    let m = mappings();
    m.bedrock_by_name.get(name).map(|ids| &m.bedrock[ids[0] as usize].states)
}

impl Old {
    fn new() -> Old {
        let mut lines: HashMap<&'static str, u32> = HashMap::new();
        builtin::bedrock_downgrades().for_each(|line| *lines.entry(line).or_default() += 1);
        // Two kinds of the old grass are a fern today. The rows tell of one.
        lines.insert("minecraft:fern|\tminecraft:tallgrass|tall_grass_type=s:snow", 1);
        // What versions say an old block is today, and how many of them. A block of today is what it is.
        let mut said: BTreeMap<Spec, BTreeMap<Spec, u32>> = BTreeMap::new();
        for ((new, old), versions) in lines.iter().filter_map(|(line, n)| Some((line.split_once('\t')?, n))) {
            for (new, old) in row(new, old) {
                let still = todays_states(old[""]).is_some_and(|now| now.len() + 1 == old.len() && now.keys().all(|k| old.contains_key(k.as_str())));
                if !still && todays_states(new[""]).is_some() {
                    *said.entry(old).or_default().entry(new).or_default() += versions;
                }
            }
        }
        // Where they do not agree a world went on in between, in a few of them. Where one block was several (every head was a
        // `skull`) it is the one the game takes for the bare name.
        let aliases: HashSet<_> = builtin::bedrock_versions().first().map(|v| builtin::bedrock_aliases(v)).unwrap_or_default().into_iter().collect();
        let bare = |old: &Spec, new: &Spec| aliases.contains(&(old[""], new[""]));
        let mut rows = Rows::new(said.into_iter().filter_map(|(old, new)| {
            let new = new.into_iter().max_by_key(|(new, versions)| (*versions, bare(&old, new)))?.0;
            Some((old, new))
        }));
        // That one comes first, so it is also the one for a kind no row tells of (oak for `planks`).
        rows.by_name.values_mut().for_each(|rows| rows.sort_by_key(|(old, new)| !bare(old, new)));

        // How a fence is joined no row tells: a new block has that as it was where the rows were made. It gets it as the
        // plainest block of its name has it.
        let told: HashSet<&str> = rows.changes.values().flatten().flatten().map(|(k, ..)| *k).collect();
        let m = mappings();
        for (old, new) in rows.by_name.values_mut().flatten() {
            let plain = m.bedrock_by_name[new[""]].iter().min_by_key(|id| m.rank[**id as usize]).map(|id| &m.bedrock[*id as usize].states);
            let values = newest_bedrock().and_then(|r| r.blocks.get(new[""])).map(|def| &def.properties);
            for (k, v) in new.iter_mut().filter(|(k, _)| !told.contains(*k) && !old.contains_key(*k)) {
                let same = |x: &&String| plain.and_then(|p| p.get(*k)) == Some(&typed(x));
                *v = values.and_then(|p| p.get(*k)?.iter().find(same)).map_or(*v, String::as_str);
            }
        }
        Old { rows, found: RwLock::default() }
    }

    fn block(&self, b: &BedrockBlock) -> Option<BedrockBlock> {
        let text = text(b);
        let old = spec(&text)?;
        let known = |s: &Spec| todays_states(s[""]).is_some() && newest_bedrock().is_some_and(|r| fits(r, s));
        let worked_out = || if b.states.is_empty() { None } else { self.rows.other(&old, known) };
        // One that is like no row well is still a block of that name: the most alike.
        let nearest = || self.rows.by_name.get(old[""])?.iter().min_by_key(|(from, _)| steps(from, &old).len()).map(|(_, to)| to.clone());
        let found = self.rows.row(&old).cloned().or_else(worked_out);
        found.or_else(|| todays_states(old[""]).is_none().then(nearest)?).map(|s| block(&s))
    }
}

/// What a spelling that today's game still has was in an older version, where that was another block: up to 1.18.2 a glow
/// lichen counted its sides in another order, and the stem of a mushroom was a state of its cap (of a brown one up to
/// 1.21.30, of a red one up to 1.21.50).
fn meant(b: &BedrockBlock, version: i64) -> Option<BedrockBlock> {
    let (key, &Tag::Int(n)) = b.states.iter().next()? else { return None };
    let (name, n) = match b.name.as_str() {
        "minecraft:glow_lichen" if version < 17_959_425 => (b.name.as_str(), n & 0b100011 | (n & 0b100) << 2 | (n & 0b11000) >> 1),
        "minecraft:brown_mushroom_block" if version < 18_163_713 && matches!(n, 10 | 15) => ("minecraft:mushroom_stem", n),
        "minecraft:red_mushroom_block" if version < BEDROCK_BLOCK_VERSION.into() && matches!(n, 10 | 15) => ("minecraft:mushroom_stem", n),
        _ => return None,
    };
    Some(BedrockBlock { name: name.to_string(), states: Compound::from([(key.clone(), Tag::Int(n))]) })
}

fn old() -> &'static Old {
    static OLD: OnceLock<Old> = OnceLock::new();
    OLD.get_or_init(Old::new)
}

/// Until 1.18.30 a few names had capitals (`seaLantern`): the name without them, if this is one.
fn without_capitals(name: &str) -> Option<String> {
    let name = name.strip_prefix("minecraft:").filter(|n| n.contains(|c: char| c.is_ascii_uppercase()))?;
    let name: String = name.chars().flat_map(|c| c.is_ascii_uppercase().then_some('_').into_iter().chain([c.to_ascii_lowercase()])).collect();
    Some(format!("minecraft:{name}"))
}

/// Today's names of the blocks that a name of then stood for, the one that the game takes for the bare name first.
pub(crate) fn kinds(name: &str) -> Vec<String> {
    let mut kinds: Vec<String> = Vec::new();
    for (_, new) in old().rows.by_name.get(name).into_iter().flatten() {
        if !kinds.iter().any(|k| k == new[""]) {
            kinds.push(new[""].to_string());
        }
    }
    if kinds.is_empty() && let Some(name) = without_capitals(name) {
        return if todays_states(&name).is_some() { vec![name] } else { self::kinds(&name) };
    }
    kinds
}

/// Today's block for one that a world spells as an older version did. `version` is the number the world has with it: a
/// block of today with today's number is what it says. A name of old is looked up whatever its number is, as this program
/// once wrote such ones with today's.
pub(crate) fn todays(b: &BedrockBlock, version: i64) -> Option<BedrockBlock> {
    let same_states = |now: &Compound| now.len() == b.states.len() && now.keys().all(|k| b.states.contains_key(k));
    if todays_states(&b.name).is_some_and(|now| version >= BEDROCK_BLOCK_VERSION.into() || same_states(now)) {
        return meant(b, version);
    }
    let old = old();
    // (Most of these are of an add-on: no name of old, and nothing to remember.)
    if !old.rows.by_name.contains_key(b.name.as_str()) {
        let b = BedrockBlock { name: without_capitals(&b.name)?, states: b.states.clone() };
        return todays(&b, version).or_else(|| todays_states(&b.name).is_some().then_some(b));
    }
    let key = bedrock_key(&b.name, &b.states);
    if let Some(found) = old.found.read().unwrap().get(&key) {
        return found.clone();
    }
    let found = old.block(b);
    old.found.write().unwrap().insert(key, found.clone());
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use mctk_registry::Edition;

    fn parse(text: &str) -> BedrockBlock {
        block(&spec(&format!("minecraft:{text}")).unwrap())
    }

    fn older(table: &Spellings, new: &str) -> Option<BedrockBlock> {
        table.get(&parse(new)).cloned()
    }

    /// Checks every version, all at once as each takes a while.
    fn each_version(check: impl Fn(&str, &Registry, &Spellings) + Sync) {
        std::thread::scope(|s| {
            for version in builtin::bedrock_versions() {
                let check = &check;
                s.spawn(move || {
                    let registry = builtin::bedrock(version).unwrap();
                    check(version, &registry, Spellings::of(&registry));
                });
            }
        });
    }

    #[test]
    fn a_row_of_a_block_that_went_on_meanwhile_is_ignored() {
        // As they come when a table is made anew.
        let mut version = Registry::new(Edition::Bedrock, "test");
        let rows = [
            ("air|", "snow_layer|covered_bit=b:0,height=i:0"),
            ("andesite|", "stone|stone_type=s:andesite"),
            ("farmland|moisturized_amount=i:1", "farmland|moisturized_amount=i:0"),
        ];
        version.downgrades = rows.map(|(new, old)| (format!("minecraft:{new}"), format!("minecraft:{old}"))).to_vec();
        let table = Spellings::new(&version);
        assert_eq!(older(&table, "air|"), None);
        assert_eq!(older(&table, "andesite|"), Some(parse("stone|stone_type=s:andesite")));
        assert_eq!(older(&table, "farmland|moisturized_amount=i:1"), None);
    }

    /// Blocks with more than one state changed, or a state the version does not have, have no row in its table.
    #[test]
    fn a_block_without_a_row_is_spelled_as_the_rows_of_its_name_tell() {
        let table = Spellings::of(&builtin::bedrock("1.19.50.02").unwrap());
        let joined = |side: &str| ["east", "north", "south", "west"].map(|s| format!("minecraft:connection_{s}=b:{}", i32::from(s == side))).join(",");
        for (new, old) in [
            ("birch_door|door_hinge_bit=b:0,minecraft:cardinal_direction=s:east,open_bit=b:1,upper_block_bit=b:1", "birch_door|direction=i:3,door_hinge_bit=b:0,open_bit=b:1,upper_block_bit=b:1"),
            ("spruce_fence_gate|in_wall_bit=b:1,minecraft:cardinal_direction=s:north,open_bit=b:1", "spruce_fence_gate|direction=i:2,in_wall_bit=b:1,open_bit=b:1"),
            ("oak_stairs|minecraft:corner=s:inner_left,upside_down_bit=b:1,weirdo_direction=i:2", "oak_stairs|upside_down_bit=b:1,weirdo_direction=i:2"),
            (&format!("oak_fence|{}", joined("east")), "fence|wood_type=s:oak"),
            (&format!("blue_stained_glass_pane|{}", joined("north")), "stained_glass_pane|color=s:blue"),
            (
                "mossy_cobblestone_wall|wall_connection_type_east=s:none,wall_connection_type_north=s:short,wall_connection_type_south=s:tall,wall_connection_type_west=s:short,wall_post_bit=b:1",
                "cobblestone_wall|wall_block_type=s:mossy_cobblestone,wall_connection_type_east=s:none,wall_connection_type_north=s:short,wall_connection_type_south=s:tall,wall_connection_type_west=s:short,wall_post_bit=b:1",
            ),
            // Lava had a cauldron of its own, and every head was the same block.
            ("cauldron|cauldron_liquid=s:lava,fill_level=i:6", "lava_cauldron|cauldron_liquid=s:lava,fill_level=i:6"),
            ("creeper_head|facing_direction=i:3", "skull|facing_direction=i:3"),
        ] {
            assert_eq!(older(table, new), Some(parse(old)), "{new}");
        }
        assert_eq!(older(table, "cauldron|cauldron_liquid=s:water,fill_level=i:4"), None);
    }

    /// Every state of a block a version has, under whatever name, is written as one that version has, however it was found.
    #[test]
    fn what_is_written_for_an_older_version_is_a_block_it_has() {
        let m = mappings();
        each_version(|version, registry, table| {
            let renamed: HashSet<&str> = registry.downgrades.iter().map(|(new, _)| new.split('|').next().unwrap()).collect();
            for b in m.bedrock_index.values().map(|id| &m.bedrock[*id as usize]) {
                let written = table.get(b).unwrap_or(b);
                let has = renamed.contains(b.name.as_str()) || registry.has_block(&written.name);
                assert!(!has || fits(registry, &spec(&text(written)).unwrap()), "{version}: {} as {}", text(b), text(written));
            }
        });
    }

    /// Every block written for an older version is read from its world as the same block again. Where that version has one
    /// block for several of today's it is one of those, and they differ only in what came later.
    #[test]
    fn what_is_written_for_an_older_version_is_read_back() {
        let m = mappings();
        let java = |b: &BedrockBlock| m.bedrock_to_java(&b.name, &b.states).unwrap();
        let blocks: Vec<_> = m.bedrock_index.values().map(|id| &*m.bedrock[*id as usize]).map(|b| (b, java(b))).collect();
        // The corners of stairs, how wires, fences, panes and such are joined, and what some versions lack of a new block (a
        // lightning rod that ages, a mushroom stem of its own).
        let later = |k: &str| k.starts_with("minecraft:connection_") || k.starts_with("redstone_") && k != "redstone_signal"
            || ["", "minecraft:corner", "powered_bit", "creaking_heart_state", "pillar_axis", "sculk_sensor_phase"].contains(&k);
        each_version(|version, registry, table| {
            let number = registry.meta.get("block_version").map_or(BEDROCK_BLOCK_VERSION.into(), |n| n.parse().unwrap());
            let mut written: HashMap<String, Vec<_>> = HashMap::new();
            for (b, j) in &blocks {
                let older = table.get(b).unwrap_or(b);
                if registry.has_block(&older.name) {
                    written.entry(text(older)).or_default().push((*b, *j));
                }
            }
            for (older, of) in &written {
                let older = block(&spec(older).unwrap());
                let back = java(&todays(&older, number).unwrap_or(older.clone()));
                let Some((same, _)) = of.iter().find(|(_, j)| *j == back) else {
                    // An older version has no cap with the bits of a stem.
                    assert!(of[0].0.name.ends_with("_mushroom_block"), "{version}: {of:?} as {older:?} is {back}");
                    continue;
                };
                let same = text(same);
                for (b, _) in of.iter().filter(|(_, j)| *j != back) {
                    let b = text(b);
                    assert!(steps(&spec(&same).unwrap(), &spec(&b).unwrap()).iter().all(|(k, ..)| later(k)), "{version}: {b} is {same}");
                }
            }
        });
    }

    /// (With the number of 1.19.50, whose blocks these are.)
    fn read(text: &str) -> String {
        let b = parse(text);
        super::text(&todays(&b, 17_959_425).unwrap_or(b)).replacen("minecraft:", "", 1)
    }

    #[test]
    fn a_block_spelled_as_an_older_version_did_is_todays() {
        for (old, new) in [
            ("planks|wood_type=s:oak", "oak_planks|"),
            ("wool|color=s:silver", "light_gray_wool|"),
            ("stone|stone_type=s:andesite", "andesite|"),
            ("tallgrass|tall_grass_type=s:fern", "fern|"),
            ("leaves2|new_leaf_type=s:dark_oak,persistent_bit=b:1,update_bit=b:0", "dark_oak_leaves|persistent_bit=b:1,update_bit=b:0"),
            ("log|old_log_type=s:birch,pillar_axis=s:x", "birch_log|pillar_axis=s:x"),
            ("chest|facing_direction=i:5", "chest|minecraft:cardinal_direction=s:east"),
            ("lit_furnace|facing_direction=i:5", "lit_furnace|minecraft:cardinal_direction=s:east"),
            ("powered_repeater|direction=i:1,repeater_delay=i:2", "powered_repeater|minecraft:cardinal_direction=s:west,repeater_delay=i:2"),
            ("birch_door|direction=i:3,door_hinge_bit=b:0,open_bit=b:1,upper_block_bit=b:1", "birch_door|door_hinge_bit=b:0,minecraft:cardinal_direction=s:east,open_bit=b:1,upper_block_bit=b:1"),
            ("oak_stairs|upside_down_bit=b:1,weirdo_direction=i:2", "oak_stairs|minecraft:corner=s:none,upside_down_bit=b:1,weirdo_direction=i:2"),
            // Not joined to anything: that is seen from the blocks beside it.
            ("fence|wood_type=s:oak", "oak_fence|minecraft:connection_east=b:0,minecraft:connection_north=b:0,minecraft:connection_south=b:0,minecraft:connection_west=b:0"),
            ("lava_cauldron|cauldron_liquid=s:lava,fill_level=i:6", "cauldron|cauldron_liquid=s:lava,fill_level=i:6"),
            ("creaking_heart|active=b:1,natural=b:1,pillar_axis=s:x", "creaking_heart|creaking_heart_state=s:awake,natural=b:1,pillar_axis=s:x"),
            ("coral|coral_color=s:blue,dead_bit=b:0", "tube_coral|"),
            ("tallgrass|tall_grass_type=s:snow", "fern|"),
            ("red_mushroom_block|huge_mushroom_bits=i:10", "mushroom_stem|huge_mushroom_bits=i:10"),
            // Which head it is stands in the data beside the block.
            ("skull|facing_direction=i:3", "skeleton_skull|facing_direction=i:3"),
            // Kinds that no row tells of.
            ("stonebrick|stone_brick_type=s:smooth", "stone_bricks|"),
            ("planks|wood_type=s:a_new_one", "oak_planks|"),
            // Until 1.18.30 a few names had capitals.
            ("seaLantern|", "sea_lantern|"),
            ("concretePowder|color=s:red", "red_concrete_powder|"),
            // A name alone (items have lists of them) is what the game takes for it.
            ("planks|", "oak_planks|"),
            ("grass|", "grass_block|"),
        ] {
            assert_eq!(read(old), new, "{old}");
        }
    }

    #[test]
    fn a_name_is_all_the_blocks_it_stands_for_in_the_other_edition() {
        let m = mappings();
        let bare = |names: Vec<String>| names.iter().map(|n| n.replacen("minecraft:", "", 1)).collect::<Vec<_>>().join(" ");
        let (bedrock, java) = (|n: &str| bare(m.bedrock_names(&format!("minecraft:{n}"))), |n: &str| bare(m.java_names(&format!("minecraft:{n}"))));
        assert_eq!([bedrock("furnace"), bedrock("oak_slab"), bedrock("grass_block"), bedrock("wall_torch"), bedrock("not_a_block")], ["furnace lit_furnace", "oak_slab oak_double_slab", "grass_block", "torch", ""]);
        assert_eq!([java("torch"), java("lit_furnace"), java("flower_pot"), java("cauldron")], ["torch wall_torch", "furnace", "flower_pot", "cauldron lava_cauldron powder_snow_cauldron water_cauldron"]);
        // One of then is all that it was.
        assert_eq!([java("planks"), java("seaLantern"), java("concretePowder").split(' ').count().to_string()], ["oak_planks acacia_planks birch_planks dark_oak_planks jungle_planks spruce_planks", "sea_lantern", "16"]);
        assert_eq!((java("bed").split(' ').count(), java("mod:thing")), (16, String::new()));
    }

    #[test]
    fn a_block_of_today_or_of_an_add_on_stays_what_it_is() {
        for same in ["oak_planks|", "farmland|moisturized_amount=i:1", "stone|", "a_new_one|kind=s:x", "aNewOne|kind=s:x", "glow_lichen|multi_face_direction_bits=i:10"] {
            assert_eq!(read(same), same);
        }
        // (Before 1.18.12 these were other sides.)
        assert_eq!(todays(&parse("glow_lichen|multi_face_direction_bits=i:10"), 17_879_555), Some(parse("glow_lichen|multi_face_direction_bits=i:6")));
        let add_on = BedrockBlock { name: "wool:planks".into(), states: Compound::new() };
        assert_eq!(todays(&add_on, 0), None);
        // What says it is of today is of today, unless today has no such name.
        let read = |text: &str| todays(&parse(text), BEDROCK_BLOCK_VERSION.into());
        assert_eq!(read("chest|facing_direction=i:5"), None);
        assert_eq!(read("planks|wood_type=s:oak"), Some(parse("oak_planks|")));
    }
}
