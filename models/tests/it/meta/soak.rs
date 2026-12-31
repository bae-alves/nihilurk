//! A seeded bot plays through the real turn schedule: it walks, fights, uses,
//! throws, casts, drops and takes the stairs down. After every turn the world
//! must still satisfy what each system assumes of the one before it. The
//! bot's choices come from its own RNG, never the run's [`GameRng`].
//!
//! Those assumptions are written as prose beside each system. Prose does not
//! fail when a despawn leaves a pack pointing at nothing, or a step forgets to
//! drain its queue; this does.

use std::collections::HashSet;

use bevy_ecs::prelude::*;
use models::*;
use rand::Rng;

use crate::common;

use super::determinism::take_stairs;
use common::fresh_run as new_run;

fn broken_invariant(w: &mut World) -> Option<String> {
    let dead = w.resource::<Ending>().player_dead;

    if !w.resource::<AttackQueue>().attacks.is_empty() {
        return Some("AttackQueue not drained".into());
    }
    if !w.resource::<UseQueue>().uses.is_empty() {
        return Some("UseQueue not drained".into());
    }
    if !w.resource::<ThrowQueue>().throws.is_empty() {
        return Some("ThrowQueue not drained".into());
    }
    if !w.resource::<SpellQueue>().spells.is_empty() {
        return Some("SpellQueue not drained".into());
    }

    let moved = w
        .query_filtered::<Entity, With<EntityMoved>>()
        .iter(w)
        .count();
    if moved > 0 {
        return Some(format!("{moved} entities still carry EntityMoved"));
    }

    if !dead {
        let walking_dead: Vec<Entity> = w
            .query_filtered::<(Entity, &Fighter), Without<Player>>()
            .iter(w)
            .filter(|(_, f)| f.hp <= 0)
            .map(|(e, _)| e)
            .collect();
        if !walking_dead.is_empty() {
            return Some(format!(
                "{} fighters at 0 hp survived the reaper",
                walking_dead.len()
            ));
        }
    }

    let packs: Vec<(Entity, Vec<Entity>)> = w
        .query::<(Entity, &Backpack)>()
        .iter(w)
        .map(|(e, b)| (e, b.items.clone()))
        .collect();
    let mut carried = HashSet::new();
    for (owner, items) in packs {
        for item in items {
            if !carried.insert(item) {
                return Some(format!("{item:?} sits in more than one pack slot"));
            }
            let Some(item_ref) = w.get_entity(item) else {
                return Some(format!("{owner:?} carries {item:?}, which is gone"));
            };
            if item_ref.contains::<Position>() {
                return Some(format!("{owner:?} carries {item:?}, which has a Position"));
            }
        }
    }

    let worn: Vec<(Entity, Entity)> = w
        .query::<(Entity, &Equipped)>()
        .iter(w)
        .filter_map(|(item, eq)| eq.by.map(|by| (item, by)))
        .collect();
    for (item, by) in worn {
        if w.get_entity(by).is_none() {
            return Some(format!("{item:?} is worn by {by:?}, which is gone"));
        }
    }

    let bad_stack = w
        .query::<(Entity, &Stack)>()
        .iter(w)
        .find(|(_, s)| !(1..=STACK_LIMIT).contains(&s.count))
        .map(|(e, s)| (e, s.count));
    if let Some((item, count)) = bad_stack {
        return Some(format!("{item:?} is a stack of {count}"));
    }

    let mut standing = HashSet::new();
    let shared = w
        .query_filtered::<&Position, Or<(With<Mob>, With<Player>)>>()
        .iter(w)
        .find(|p| !standing.insert((p.x, p.y)))
        .copied();
    if let Some(p) = shared {
        return Some(format!("two creatures share ({}, {})", p.x, p.y));
    }

    None
}

fn toward(from: Position, to: Position) -> (i16, i16) {
    (
        (to.x as i32 - from.x as i32).signum() as i16,
        (to.y as i32 - from.y as i32).signum() as i16,
    )
}

fn step_or_fight(w: &mut World, player: Entity) -> bool {
    let here = *w.get::<Position>(player).unwrap();
    let neighbour = w
        .query_filtered::<&Position, (With<Mob>, Without<Helper>, Without<IceCube>)>()
        .iter(w)
        .find(|p| chebyshev(here, **p) <= 1)
        .copied();
    if let Some(foe) = neighbour {
        let (dx, dy) = toward(here, foe);
        if queue_step(w, dx, dy) {
            return true;
        }
    }
    match explore_step(w) {
        Some((dx, dy)) => queue_step(w, dx, dy),
        None => false,
    }
}

/// What the bot got done across a run, so the soak can prove it exercised
/// more than walking.
#[derive(Debug, Default)]
pub(super) struct Tally {
    uses: u32,
    throws: u32,
    casts: u32,
    drops: u32,
    descents: u32,
    revivals: u32,
}

/// The tile the bot aims at: the nearest creature in sight, else a tile a few
/// steps off in a random direction. Never the player's own tile.
fn aim(w: &mut World, player: Entity, rng: &mut ChaCha12Rng) -> Position {
    let here = *w.get::<Position>(player).unwrap();
    let foe = w
        .query_filtered::<&Position, (With<Mob>, Without<Player>)>()
        .iter(w)
        .filter(|p| chebyshev(here, **p) <= 6)
        .min_by_key(|p| chebyshev(here, **p))
        .copied();
    foe.unwrap_or_else(|| {
        let (dx, dy) = loop {
            let d = (rng.gen_range(-3i32..=3), rng.gen_range(-3i32..=3));
            if d != (0, 0) {
                break d;
            }
        };
        Position {
            x: (here.x as i32 + dx).clamp(0, MAP_WIDTH as i32 - 1) as u16,
            y: (here.y as i32 + dy).clamp(0, MAP_HEIGHT as i32 - 1) as u16,
        }
    })
}

/// A random item from the pack; with `loose`, only one nobody wears, so the
/// bot does not throw or drop the gear keeping it alive.
fn random_pack_item(
    w: &World,
    player: Entity,
    rng: &mut ChaCha12Rng,
    loose: bool,
) -> Option<Entity> {
    let items: Vec<Entity> = w
        .get::<Backpack>(player)?
        .items
        .iter()
        .copied()
        .filter(|&i| !loose || w.get::<Equipped>(i).is_none_or(|e| e.by.is_none()))
        .collect();
    (!items.is_empty()).then(|| items[rng.gen_range(0..items.len())])
}

/// One of the item verbs, picked by the bot's RNG, or `None` when the roll
/// says walk. Mirrors the engine: a ranged item is aimed, anything else is not.
fn try_a_verb(
    w: &mut World,
    player: Entity,
    rng: &mut ChaCha12Rng,
    tally: &mut Tally,
) -> Option<bool> {
    match rng.gen_range(0..40) {
        0 | 1 => {
            let item = random_pack_item(w, player, rng, false)?;
            let target = w.get::<Ranged>(item).is_some().then(|| aim(w, player, rng));
            let queued = queue_use(w, player, item, target);
            tally.uses += queued as u32;
            Some(queued)
        }
        2 | 3 => {
            let item = random_pack_item(w, player, rng, true)?;
            let target = aim(w, player, rng);
            let queued = queue_throw(w, player, item, target);
            tally.throws += queued as u32;
            Some(queued)
        }
        4 => {
            let slots = w.get::<Spellset>(player).map(|s| s.slots.clone())?;
            let effect = *slots.get(rng.gen_range(0..slots.len().max(1)))?;
            let target = aim(w, player, rng);
            let queued = queue_cast(w, player, effect, target);
            tally.casts += queued as u32;
            Some(queued)
        }
        5 => {
            let item = random_pack_item(w, player, rng, true)?;
            let queued = queue_drop(w, player, item);
            tally.drops += queued as u32;
            Some(queued)
        }
        _ => None,
    }
}

/// Once the floor is explored, or the bot has spent long enough on it, it
/// walks to the downstairs it has seen and takes them.
fn head_down(w: &mut World, tally: &mut Tally) -> Option<bool> {
    let stairs = stair_location(&w.resource::<Map>().clone(), true)?;
    match travel_step(w, stairs) {
        Some((dx, dy)) => Some(queue_step(w, dx, dy)),
        None => {
            let here = player_pos(w);
            if (here.x, here.y) != stairs {
                return None;
            }
            let queued = queue_stairs(w, true);
            tally.descents += queued as u32;
            Some(queued)
        }
    }
}

fn player_pos(w: &mut World) -> Position {
    *w.query_filtered::<&Position, With<Player>>()
        .iter(w)
        .next()
        .unwrap()
}

/// The bot's turn: maybe an item verb, else the stairs when it is time to go
/// down, else a step or a blow. `false` when it has nothing left to do.
pub(super) fn bot_turn(
    w: &mut World,
    player: Entity,
    rng: &mut ChaCha12Rng,
    tally: &mut Tally,
    restless: bool,
) -> bool {
    if let Some(queued) = try_a_verb(w, player, rng, tally)
        && queued
    {
        return true;
    }
    if restless && let Some(queued) = head_down(w, tally) {
        return queued;
    }
    step_or_fight(w, player) || head_down(w, tally).unwrap_or(false)
}

/// Plays up to `turns` turns, checking the world after each. A dead bot ends
/// the run, or, with `revive`, gets up and plays on. Returns the turns played.
fn soak(
    w: &mut World,
    player: Entity,
    seed: u64,
    turns: u32,
    revive: bool,
    tally: &mut Tally,
) -> u32 {
    let mut rng = ChaCha12Rng::seed_from_u64(seed ^ 0x50a6);
    let mut schedule = turn_schedule();
    schedule.run(w);

    let started = w.resource::<Depth>().what;
    let mut on_floor = 0;
    let mut depth = started;
    for turn in 0..turns {
        if revive {
            get_back_up(w, player, tally);
        }
        if w.resource::<Ending>().player_dead
            || !bot_turn(w, player, &mut rng, tally, on_floor > 150)
        {
            return turn;
        }
        schedule.run(w);
        on_floor += 1;
        if w.resource::<Depth>().what != depth {
            depth = w.resource::<Depth>().what;
            on_floor = 0;
        }
        if let Some(why) = broken_invariant(w) {
            panic!("seed {seed} from floor {started}, floor {depth}, turn {turn}: {why}");
        }
    }
    turns
}

/// A bot whose health ran out is back at full health, and the run is on again.
fn get_back_up(w: &mut World, player: Entity, tally: &mut Tally) {
    let mut fighter = w.get_mut::<Fighter>(player).unwrap();
    if fighter.hp > 0 {
        return;
    }
    fighter.hp = fighter.max_hp;
    w.insert_resource(Ending::default());
    tally.revivals += 1;
}

#[test]
fn a_bot_that_drinks_throws_and_descends_never_breaks_what_the_schedule_assumes() {
    let mut tally = Tally::default();
    for seed in 1..=24u64 {
        let (mut w, player) = new_run(seed);
        let played = soak(&mut w, player, seed, 400, false, &mut tally);
        assert!(
            played >= 30 || w.resource::<Ending>().player_dead,
            "seed {seed}: the bot stalled after {played} turns"
        );
    }
    eprintln!("soak: {tally:?}");
    assert!(tally.uses > 0, "the bot never used an item");
    assert!(tally.throws > 0, "the bot never threw anything");
    assert!(tally.descents > 0, "the bot never took the stairs down");
}

const FIRST_DEEP_FLOOR: u8 = 5;

/// The bot above dies near the surface, so nothing it does reaches the deep
/// floors. This one starts on each of them and gets up whenever it dies. Each
/// floor has a thread of its own, to keep the suite quick.
#[test]
fn a_bot_that_will_not_stay_dead_never_breaks_the_deep_floors() {
    std::thread::scope(|s| {
        for floor in FIRST_DEEP_FLOOR..=FINAL_DEPTH {
            s.spawn(move || soak_floor(floor));
        }
    });
}

fn soak_floor(floor: u8) {
    let mut tally = Tally::default();
    for seed in 1..=2u64 {
        let (mut w, player) = new_run(seed);
        for _ in 1..floor {
            take_stairs(&mut w, true);
        }
        let played = soak(&mut w, player, seed, 300, true, &mut tally);
        assert!(
            played >= 30,
            "seed {seed}, floor {floor}: the bot stalled after {played} turns"
        );
    }
    eprintln!("soak from floor {floor}: {tally:?}");
    assert!(tally.revivals > 0, "floor {floor}: the bot never died");
}
