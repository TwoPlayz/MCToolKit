//! What ties entities to each other: riders, leashes and whose pet one is.
//!
//! Java nests riders inside their vehicle and names a leash's holder by UUID or fence
//! position. Bedrock keeps every actor apart: a vehicle lists its riders (`LinksTag`), a
//! leashed mob names its holder (`LeasherID`), and a fence post is held by a `leash_knot`
//! actor. Either way all actors must be known before the ties can be made.

use std::collections::{BTreeMap, HashMap, HashSet};

use mctk_nbt::{Compound, List, Tag, TagType};

use crate::entity::{Actor, ActorIds, PLAYER_ID, entity_to_actor, uuid_from};
use crate::java_bedrock::EditionReport;

type Uuid = Vec<i32>;

fn uuid_of(c: &Compound, key: &str) -> Option<Uuid> {
    match c.get(key) {
        Some(Tag::IntArray(a)) if a.len() == 4 => Some(a.clone()),
        _ => None,
    }
}

fn compound_list(items: Vec<Compound>) -> Tag {
    if items.is_empty() {
        return Tag::List(List::new(TagType::End));
    }
    Tag::List(List::from_tags(TagType::Compound, items.into_iter().map(Tag::Compound).collect()).expect("compounds"))
}

fn link(entity: i64, seat: usize) -> Compound {
    Compound::from([("entityID".to_string(), Tag::Long(entity)), ("linkID".to_string(), Tag::Int(seat as i32))])
}

fn unique_id(actor: &Compound) -> i64 {
    actor.get("UniqueID").and_then(Tag::as_i64).unwrap_or(-1)
}

// ------------------------------------------------------------------ Java → Bedrock

enum Holder {
    Entity(Uuid),
    Fence([i32; 3]),
}

/// What holds a Java mob's leash, in any of the forms Java has saved it.
fn holder_of(java: &Compound, offset: (i32, i32)) -> Option<Holder> {
    let fence = |x: i64, y: i64, z: i64| Holder::Fence([x as i32 + offset.0 * 16, y as i32, z as i32 + offset.1 * 16]);
    match java.get("leash").or_else(|| java.get("Leash"))? {
        Tag::IntArray(a) if a.len() == 3 => Some(fence(a[0].into(), a[1].into(), a[2].into())),
        Tag::Compound(c) => match uuid_of(c, "UUID") {
            Some(uuid) => Some(Holder::Entity(uuid)),
            None => {
                let at = |k: &str| c.get(k).and_then(Tag::as_i64);
                Some(fence(at("X")?, at("Y")?, at("Z")?))
            }
        },
        _ => None,
    }
}

/// The Bedrock actors of a world, held until all are converted and can be tied together.
#[derive(Default)]
pub(crate) struct BedrockActors {
    /// (Bedrock dimension, actor)
    pub list: Vec<(i32, Actor)>,
    by_uuid: HashMap<Uuid, i64>,
    leashes: Vec<(usize, Holder)>,
}

impl BedrockActors {
    /// Converts a Java entity and its riders (who stay when it is left out); returns its place in the list.
    pub fn add(
        &mut self,
        java: &Compound,
        dimension: i32,
        offset: (i32, i32),
        ids: &mut ActorIds,
        report: &mut EditionReport,
    ) -> Option<usize> {
        let riders = crate::java_entities::riders_of(java);
        let Some(actor) = entity_to_actor(java, offset, ids, report) else {
            for rider in &riders {
                self.add(rider, dimension, offset, ids, report);
            }
            return None;
        };
        let at = self.list.len();
        if let Some(uuid) = uuid_of(java, "UUID") {
            self.by_uuid.insert(uuid, unique_id(&actor.nbt));
        }
        if let Some(holder) = holder_of(java, offset) {
            self.leashes.push((at, holder));
        }
        self.list.push((dimension, actor));
        let mut seated = Vec::new();
        for rider in &riders {
            if let Some(i) = self.add(rider, dimension, offset, ids, report) {
                seated.push(link(unique_id(&self.list[i].1.nbt), seated.len()));
            }
        }
        if !seated.is_empty() {
            self.list[at].1.nbt.insert("LinksTag".into(), compound_list(seated));
        }
        Some(at)
    }

    /// The vehicle the player sits in, which Java keeps with the player, not in the world.
    pub fn add_player_vehicle(
        &mut self,
        player: &Compound,
        dimension: i32,
        offset: (i32, i32),
        ids: &mut ActorIds,
        report: &mut EditionReport,
    ) {
        let Some(root) = player.get("RootVehicle").and_then(Tag::as_compound) else { return };
        let Some(vehicle) = root.get("Entity").and_then(Tag::as_compound) else { return };
        let Some(first) = self.add(vehicle, dimension, offset, ids, report) else { return };
        // `Attach` is the one the player sits on, which may be a rider of the root vehicle.
        let seat = uuid_of(root, "Attach").and_then(|u| self.by_uuid.get(&u).copied());
        let seat = seat.unwrap_or_else(|| unique_id(&self.list[first].1.nbt));
        let Some((_, actor)) = self.list.iter_mut().find(|(_, a)| unique_id(&a.nbt) == seat) else { return };
        // The player takes the first seat (the driver's); the others move back.
        let mut riders = vec![link(PLAYER_ID, 0)];
        for old in actor.nbt.get("LinksTag").and_then(Tag::as_list).into_iter().flat_map(|l| l.iter()) {
            if let Some(id) = old.get("entityID").and_then(Tag::as_i64) {
                riders.push(link(id, riders.len()));
            }
        }
        actor.nbt.insert("LinksTag".into(), compound_list(riders));
    }

    /// Ties the leashes, adding a knot for each fence post that holds one.
    pub fn tie(&mut self, player: Option<&[i32]>, ids: &mut ActorIds, report: &mut EditionReport) {
        let mut knots: HashMap<(i32, [i32; 3]), i64> = HashMap::new();
        for (at, holder) in std::mem::take(&mut self.leashes) {
            let dimension = self.list[at].0;
            let id = match holder {
                Holder::Entity(uuid) => match self.by_uuid.get(&uuid) {
                    Some(id) => *id,
                    None if Some(uuid.as_slice()) == player => PLAYER_ID,
                    None => {
                        report.skip("leashes whose holder is not converted", 1);
                        continue;
                    }
                },
                Holder::Fence(post) => match knots.get(&(dimension, post)) {
                    Some(id) => *id,
                    None => {
                        let Some(knot) = knot(post, ids, report) else {
                            report.skip("leashes on fences", 1);
                            continue;
                        };
                        let id = unique_id(&knot.nbt);
                        knots.insert((dimension, post), id);
                        self.list.push((dimension, knot));
                        id
                    }
                },
            };
            self.list[at].1.nbt.insert("LeasherID".into(), Tag::Long(id));
        }
    }
}

/// A `leash_knot` actor on the fence post at `post` (already offset).
fn knot(post: [i32; 3], ids: &mut ActorIds, report: &mut EditionReport) -> Option<Actor> {
    let pos = vec![
        Tag::Double(post[0] as f64 + 0.5),
        Tag::Double(post[1] as f64 + 0.5),
        Tag::Double(post[2] as f64 + 0.5),
    ];
    let java = Compound::from([
        ("id".to_string(), Tag::String("minecraft:leash_knot".into())),
        ("Pos".to_string(), Tag::List(List::from_tags(TagType::Double, pos).expect("doubles"))),
    ]);
    entity_to_actor(&java, (0, 0), ids, report)
}

// ------------------------------------------------------------------ Bedrock → Java

/// The ties of one Bedrock actor, by unique id.
pub(crate) struct Ties {
    id: i64,
    riders: Vec<i64>,
    holder: Option<i64>,
}

pub(crate) fn ties_of(actor: &Compound) -> Option<Ties> {
    let id = actor.get("UniqueID").and_then(Tag::as_i64)?;
    let mut links: Vec<(i64, i64)> = actor
        .get("LinksTag")
        .and_then(Tag::as_list)
        .into_iter()
        .flat_map(|l| l.iter())
        .filter_map(|l| Some((l.get("linkID").and_then(Tag::as_i64)?, l.get("entityID").and_then(Tag::as_i64)?)))
        .collect();
    links.sort_unstable();
    let riders: Vec<i64> = links.into_iter().map(|(_, id)| id).collect();
    let holder = actor.get("LeasherID").and_then(Tag::as_i64).filter(|h| *h != -1);
    (!riders.is_empty() || holder.is_some()).then_some(Ties { id, riders, holder })
}

/// Java's UUID for the entity with a Bedrock unique id; the player's is their account's,
/// when it is known.
struct Uuids {
    player: i64,
    account: Option<[i32; 4]>,
}

impl Uuids {
    fn of(&self, id: i64) -> Tag {
        match self.account {
            Some(account) if id == self.player => Tag::IntArray(account.to_vec()),
            _ => uuid_from(id),
        }
    }
}

/// Ties the converted Java entities of a world (by dimension and chunk) together: leashes,
/// riders, the player's vehicle and the player's pets.
pub(crate) fn tie_java(
    chunks: &mut BTreeMap<(usize, i32, i32), Vec<Compound>>,
    player: &mut Option<Compound>,
    player_id: i64,
    account: Option<[i32; 4]>,
    ties: Vec<Ties>,
    report: &mut EditionReport,
) {
    let uuids = Uuids { player: player_id, account };
    if let Some(player) = player.as_mut() {
        player.insert("UUID".into(), uuids.of(player_id));
    }
    let key = |tag: &Tag| match tag {
        Tag::IntArray(a) => a.clone(),
        _ => Vec::new(),
    };
    let placeholder = key(&uuid_from(player_id));
    // Fence knots are not saved as entities by Java: the leash names the post.
    let mut posts: HashMap<Uuid, [i32; 3]> = HashMap::new();
    for entities in chunks.values_mut() {
        entities.retain(|e| {
            if e.get("id").and_then(Tag::as_str) != Some("minecraft:leash_knot") {
                return true;
            }
            let at = |i: usize| {
                e.get("Pos").and_then(Tag::as_list).and_then(|p| p.get(i)).and_then(Tag::as_f64).unwrap_or(0.0).floor() as i32
            };
            posts.insert(uuid_of(e, "UUID").unwrap_or_default(), [at(0), at(1), at(2)]);
            false
        });
        if account.is_some() {
            for e in entities.iter_mut() {
                if uuid_of(e, "Owner").as_ref() == Some(&placeholder) {
                    e.insert("Owner".into(), uuids.of(player_id));
                }
            }
        }
    }

    // Leashes.
    let holders: HashMap<Uuid, i64> = ties.iter().filter_map(|t| Some((key(&uuid_from(t.id)), t.holder?))).collect();
    for e in chunks.values_mut().flatten() {
        let Some(holder) = uuid_of(e, "UUID").and_then(|u| holders.get(&u).copied()) else { continue };
        let leash = match posts.get(&key(&uuid_from(holder))) {
            Some(post) => Tag::IntArray(post.to_vec()),
            None => Tag::Compound(Compound::from([("UUID".to_string(), uuids.of(holder))])),
        };
        e.insert("leash".into(), leash);
    }

    // Riders: take every rider out of its chunk, then seat them in their vehicles. (Those of one that is not there stay where they are.)
    let there: HashSet<Uuid> = chunks.values().flatten().filter_map(|e| uuid_of(e, "UUID")).collect();
    let seats: HashMap<Uuid, Vec<Uuid>> = ties
        .iter()
        .filter(|t| !t.riders.is_empty())
        .map(|t| (key(&uuid_from(t.id)), t.riders.iter().map(|r| key(&uuid_from(*r))).collect()))
        .filter(|(vehicle, _)| there.contains(vehicle))
        .collect();
    if seats.is_empty() {
        return;
    }
    let riders: HashSet<&Uuid> = seats.values().flatten().collect();
    let mut riding: HashMap<Uuid, Compound> = HashMap::new();
    for entities in chunks.values_mut() {
        entities.retain(|e| match uuid_of(e, "UUID") {
            Some(u) if riders.contains(&u) => {
                riding.insert(u, e.clone());
                false
            }
            _ => true,
        });
    }
    fn seat(e: &mut Compound, seats: &HashMap<Uuid, Vec<Uuid>>, riding: &mut HashMap<Uuid, Compound>) {
        let Some(wanted) = uuid_of(e, "UUID").and_then(|u| seats.get(&u)) else { return };
        let mut seated = Vec::new();
        for uuid in wanted {
            if let Some(mut rider) = riding.remove(uuid) {
                seat(&mut rider, seats, riding);
                seated.push(rider);
            }
        }
        if !seated.is_empty() {
            e.insert("Passengers".into(), compound_list(seated));
        }
    }
    for entities in chunks.values_mut() {
        for e in entities.iter_mut() {
            seat(e, &seats, &mut riding);
        }
    }

    // The vehicle holding the player moves from the world into the player.
    let player_uuid = key(&uuid_from(player_id));
    let attach = seats.iter().find(|(_, r)| r.contains(&player_uuid)).map(|(v, _)| v.clone());
    if let (Some(attach), Some(player)) = (attach, player.as_mut()) {
        fn holds(e: &Compound, uuid: &Uuid) -> bool {
            uuid_of(e, "UUID").as_ref() == Some(uuid)
                || e.get("Passengers").and_then(Tag::as_list).is_some_and(|l| l.iter().filter_map(Tag::as_compound).any(|p| holds(p, uuid)))
        }
        for entities in chunks.values_mut() {
            if let Some(i) = entities.iter().position(|e| holds(e, &attach)) {
                let root = entities.remove(i);
                let vehicle = Compound::from([
                    ("Attach".to_string(), Tag::IntArray(attach.clone())),
                    ("Entity".to_string(), Tag::Compound(root)),
                ]);
                player.insert("RootVehicle".into(), Tag::Compound(vehicle));
                break;
            }
        }
    }
    chunks.retain(|_, entities| !entities.is_empty());
    if !riding.is_empty() {
        report.skip("riders whose vehicle is not converted", riding.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mob(id: &str, uuid: i32) -> Compound {
        let pos = vec![Tag::Double(1.0), Tag::Double(64.0), Tag::Double(1.0)];
        Compound::from([
            ("id".to_string(), Tag::String(id.into())),
            ("UUID".to_string(), Tag::IntArray(vec![uuid; 4])),
            ("Health".to_string(), Tag::Float(10.0)),
            ("Pos".to_string(), Tag::List(List::from_tags(TagType::Double, pos).unwrap())),
        ])
    }

    #[test]
    fn riders_leashes_and_the_players_vehicle_go_there_and_back() {
        let mut spider = mob("minecraft:spider", 1);
        spider.insert("Passengers".into(), compound_list(vec![mob("minecraft:skeleton", 2)]));
        let mut cow = mob("minecraft:cow", 3);
        cow.insert("leash".into(), Tag::IntArray(vec![5, 64, 5]));
        let mut sheep = mob("minecraft:sheep", 4);
        sheep.insert("leash".into(), Tag::Compound(Compound::from([("UUID".to_string(), Tag::IntArray(vec![9; 4]))])));
        let root = Compound::from([
            ("Attach".to_string(), Tag::IntArray(vec![5; 4])),
            ("Entity".to_string(), Tag::Compound(mob("minecraft:pig", 5))),
        ]);
        let player = Compound::from([("RootVehicle".to_string(), Tag::Compound(root))]);

        let mut report = EditionReport::default();
        let mut ids = ActorIds::default();
        ids.player = Some(vec![9; 4]);
        let mut actors = BedrockActors::default();
        for e in [&spider, &cow, &sheep] {
            actors.add(e, 0, (0, 0), &mut ids, &mut report);
        }
        actors.add_player_vehicle(&player, 0, (0, 0), &mut ids, &mut report);
        actors.tie(Some(&[9; 4]), &mut ids, &mut report);
        // Spider, skeleton, cow, sheep, pig and the fence knot.
        assert_eq!(actors.list.len(), 6, "{:?}", report.skipped);

        let mut chunks: BTreeMap<(usize, i32, i32), Vec<Compound>> = BTreeMap::new();
        let mut ties = Vec::new();
        for (_, a) in &actors.list {
            ties.extend(ties_of(&a.nbt));
            let java = crate::entity::actor_to_java(&a.nbt, (0, 0), &mut report).unwrap();
            chunks.entry((0, 0, 0)).or_default().push(java);
        }
        let mut back = Some(Compound::new());
        let account = [7, 7, 7, 7];
        tie_java(&mut chunks, &mut back, PLAYER_ID, Some(account), ties, &mut report);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);

        let entities = &chunks[&(0, 0, 0)];
        let by_id = |id: &str| entities.iter().find(|e| e.get("id").and_then(Tag::as_str) == Some(id)).unwrap();
        assert_eq!(entities.len(), 3);
        let rider = by_id("minecraft:spider").get("Passengers").and_then(Tag::as_list).and_then(|l| l.get(0)).unwrap();
        assert_eq!(rider.get("id").and_then(Tag::as_str), Some("minecraft:skeleton"));
        assert_eq!(by_id("minecraft:cow").get("leash"), Some(&Tag::IntArray(vec![5, 64, 5])));
        assert_eq!(by_id("minecraft:sheep").get("leash").and_then(|l| l.get("UUID")), Some(&Tag::IntArray(account.to_vec())));
        let player = back.unwrap();
        assert_eq!(player.get("UUID"), Some(&Tag::IntArray(account.to_vec())));
        let vehicle = player.get("RootVehicle").and_then(|v| v.get("Entity")).unwrap();
        assert_eq!(vehicle.get("id").and_then(Tag::as_str), Some("minecraft:pig"));
    }

    #[test]
    fn riders_stay_when_their_vehicle_is_left_out() {
        // There...
        let mut cart = mob("somemod:cart", 1);
        cart.insert("Passengers".into(), compound_list(vec![mob("minecraft:cow", 2), mob("minecraft:pig", 3)]));
        let mut boat = mob("minecraft:oak_boat", 4);
        boat.insert("Passengers".into(), compound_list(vec![mob("minecraft:sheep", 5)]));
        let mut report = EditionReport::default();
        let mut ids = ActorIds::default();
        let mut actors = BedrockActors::default();
        assert!(actors.add(&cart, 0, (0, 0), &mut ids, &mut report).is_none());
        assert_eq!(actors.list.len(), 2);
        assert!(actors.list.iter().all(|(_, a)| !a.nbt.contains_key("LinksTag")));
        // ...and back: the boat does not come along, the sheep in it does.
        let boat = actors.add(&boat, 0, (0, 0), &mut ids, &mut report).unwrap();
        let ties = actors.list.iter().filter_map(|(_, a)| ties_of(&a.nbt)).collect();
        actors.list.remove(boat);
        let there = actors.list.iter().map(|(_, a)| crate::entity::actor_to_java(&a.nbt, (0, 0), &mut report).unwrap()).collect();
        let mut chunks = BTreeMap::from([((0, 0, 0), there)]);
        tie_java(&mut chunks, &mut None, PLAYER_ID, None, ties, &mut EditionReport::default());
        let names: Vec<&str> = chunks[&(0, 0, 0)].iter().filter_map(|e| e.get("id")?.as_str()).collect();
        assert_eq!(names, ["minecraft:cow", "minecraft:pig", "minecraft:sheep"]);
    }
}
