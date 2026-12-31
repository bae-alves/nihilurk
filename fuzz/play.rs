//! A world to load a save into, and a bot that plays it for a few turns.

use bevy_ecs::prelude::*;
use models::*;
use rand::Rng;

/// Every resource the engine puts in place before it reads a save.
pub fn empty_world() -> World {
    let mut w = World::new();
    w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(1)));
    w.insert_resource(RngSeed(1));
    w.insert_resource(PlayerName {
        what: "FUZZ".into(),
    });
    w.insert_resource(Depth { what: 1 });
    w.init_resource::<OfferMenu>();
    w.init_resource::<BarterMenu>();
    w.init_resource::<DungeonLord>();
    w.init_resource::<Ending>();
    w.init_resource::<AutoExplore>();
    w.init_resource::<AutoPickup>();
    w.init_resource::<LeftBehind>();
    w.init_resource::<FastMove>();
    w.init_resource::<TravelCursor>();
    w.init_resource::<MagicMapReveal>();
    w.init_resource::<ScoreFlash>();
    w.init_resource::<Combo>();
    w.init_resource::<AttackQueue>();
    w.init_resource::<UseQueue>();
    w.init_resource::<ThrowQueue>();
    w.init_resource::<SpellQueue>();
    w.init_resource::<PlayerActionQueue>();
    w.init_resource::<PlayerTempo>();
    w.init_resource::<ExtraMonsterRound>();
    w.init_resource::<GameLog>();
    w.insert_resource(Particles::new());
    w.insert_resource(Shake::new());
    w.init_resource::<StartingBody>();
    w.init_resource::<Endless>();
    w
}

/// Plays up to `turns` turns through the real schedule: a verb on something in
/// the pack, a spell, the stairs, or a step. Stops when the run ends.
pub fn play(w: &mut World, turns: u32) {
    let mut rng = ChaCha12Rng::seed_from_u64(7);
    let mut schedule = turn_schedule();
    schedule.run(w);
    for _ in 0..turns {
        let ending = w.resource::<Ending>();
        if ending.player_dead || ending.player_won {
            return;
        }
        let player = w.query_filtered::<Entity, With<Player>>().single(w);
        act(w, player, &mut rng);
        schedule.run(w);
    }
}

fn act(w: &mut World, player: Entity, rng: &mut ChaCha12Rng) {
    let Some(&here) = w.get::<Position>(player) else {
        return;
    };
    let near = Position {
        x: (here.x + rng.gen_range(0..=6))
            .saturating_sub(3)
            .min(MAP_WIDTH - 1),
        y: (here.y + rng.gen_range(0..=6))
            .saturating_sub(3)
            .min(MAP_HEIGHT - 1),
    };
    let item = pick(w.get::<Backpack>(player).map(|b| &b.items[..]), rng);
    let spell = pick(w.get::<Spellset>(player).map(|s| &s.slots[..]), rng);
    let acted = match (rng.gen_range(0..8), item, spell) {
        (0 | 1, Some(item), _) => {
            let aim = w.get::<Ranged>(item).is_some().then_some(near);
            queue_use(w, player, item, aim)
        }
        (2, Some(item), _) => queue_throw(w, player, item, near),
        (3, Some(item), _) => queue_drop(w, player, item),
        (4, _, Some(spell)) => queue_cast(w, player, spell, near),
        (5, _, _) => queue_stairs(w, true) || queue_stairs(w, false),
        _ => false,
    };
    if acted {
        return;
    }
    let toward = match auto_fight_target(w) {
        Some(foe) => fight_step(w, foe),
        None => explore_step(w),
    };
    let (dx, dy) = toward.unwrap_or_else(|| (rng.gen_range(-1..=1), rng.gen_range(-1..=1)));
    if (dx, dy) != (0, 0) {
        queue_step(w, dx, dy);
    }
}

fn pick<T: Copy>(from: Option<&[T]>, rng: &mut ChaCha12Rng) -> Option<T> {
    let from = from.filter(|all| !all.is_empty())?;
    Some(from[rng.gen_range(0..from.len())])
}
