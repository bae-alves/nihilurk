//! The seed contract.
//!
//! A run's dungeon must be reproducible, and a floor's *layout* must depend on
//! nothing but the seed and the depth. That is what lets a save rebuild its
//! floor from two numbers, and what stops a new row in a content table from
//! quietly rearranging everybody's dungeon.
//!
//! A floor's *contents* are looser: they depend on the seed, the depth, and the
//! staircase count (`FloorChanges`), so a repeat visit re-stocks the same
//! layout with different things. What they must still *not* depend on is the
//! shared `GameRng` — the blow-by-blow of the run — because that would tie a
//! floor to how a fight went rather than to a clean count.
//!
//! Decoration sits outside the contract. It draws from `FxRng`, so whatever that
//! stream holds, the run plays out the same.

use std::collections::HashSet;

use bevy_ecs::prelude::*;
use models::*;
use rand::RngCore;

use super::soak::{Tally, bot_turn};
use crate::common::{SaveFile, fresh_run};

const SEEDS: [u64; 3] = [1, 42, 7777];

fn layout(w: &World) -> Vec<u8> {
    w.resource::<Map>().tiles.iter().map(|&t| t as u8).collect()
}

/// Everything on the floor but the player, with the numbers its row rolled.
/// Sorted, so entity order cannot make two equal floors look different.
fn contents(w: &mut World) -> Vec<String> {
    let mut stock: Vec<String> = w
        .query_filtered::<(
            &Name,
            &Position,
            Option<&PowerBonus>,
            Option<&ArmorBonus>,
            Option<&Battery>,
            Option<&Stack>,
        ), Without<Player>>()
        .iter(w)
        .map(|(name, at, power, armor, battery, stack)| {
            format!(
                "{}@{},{} {:?} {:?} {:?} {:?}",
                name.what,
                at.x,
                at.y,
                power.map(|p| p.0),
                armor.map(|a| a.0),
                battery.map(|b| b.charges),
                stack.map(|s| s.count),
            )
        })
        .collect();
    stock.sort();
    stock
}

pub(super) fn take_stairs(w: &mut World, going_down: bool) {
    let stairs = match going_down {
        true => TileType::Downstairs,
        false => TileType::Upstairs,
    };
    let at = w
        .resource::<Map>()
        .tiles
        .iter()
        .position(|&t| t == stairs)
        .expect("the floor has the stairs the test takes");
    let player = w.query_filtered::<Entity, With<Player>>().single(w);
    w.entity_mut(player).insert(Position {
        x: (at % MAP_WIDTH as usize) as u16,
        y: (at / MAP_WIDTH as usize) as u16,
    });
    assert!(change_level(w, going_down));
}

/// Spends the shared stream the way a long fight would.
fn burn_game_rng(w: &mut World) {
    let mut rng = w.resource_mut::<GameRng>();
    for _ in 0..10_000 {
        rng.0.next_u64();
    }
}

/// A floor rebuilt from `(seed, depth)` alone is the floor a run walks into,
/// however many stairs it took and however much of `GameRng` it spent. No two
/// of those floors match, so the check cannot pass on one constant map.
#[test]
fn a_layout_depends_only_on_seed_and_depth() {
    let mut seen = HashSet::new();
    for seed in SEEDS {
        let (mut played, _) = fresh_run(seed);
        for depth in 1..FINAL_DEPTH {
            let mut rebuilt = World::new();
            regenerate_map(&mut rebuilt, seed, depth);
            assert!(
                layout(&played) == layout(&rebuilt),
                "seed {seed}, floor {depth}: the played floor is not the rebuilt one"
            );
            assert!(
                seen.insert(layout(&played)),
                "seed {seed}, floor {depth} repeats another floor"
            );
            burn_game_rng(&mut played);
            take_stairs(&mut played, true);
        }
    }
}

#[test]
fn contents_ignore_the_shared_stream() {
    for seed in SEEDS {
        let (mut quiet, _) = fresh_run(seed);
        let (mut busy, _) = fresh_run(seed);
        for depth in 2..FINAL_DEPTH {
            burn_game_rng(&mut busy);
            take_stairs(&mut quiet, true);
            take_stairs(&mut busy, true);
            assert_eq!(
                contents(&mut quiet),
                contents(&mut busy),
                "seed {seed}, floor {depth}: contents moved with the shared stream"
            );
        }
    }
}

/// Takes the relic, climbs from floor 3 to floor 2, and drops the relic again,
/// so the next trip down is allowed.
fn climb_with_the_relic(w: &mut World, player: Entity) {
    let relic = spawn_named(w, ELEMENT_OF_YOORD, Position { x: 0, y: 0 }).unwrap();
    w.entity_mut(relic).remove::<Position>();
    w.get_mut::<Backpack>(player).unwrap().items.push(relic);
    take_stairs(w, false);
    w.get_mut::<Backpack>(player)
        .unwrap()
        .items
        .retain(|&i| i != relic);
    w.despawn(relic);
}

/// Both visits climb into floor 2 the same way, so the staircase count is all
/// that tells them apart.
#[test]
fn a_repeat_visit_keeps_the_layout_and_rerolls_the_contents() {
    for seed in SEEDS {
        let (mut w, player) = fresh_run(seed);
        take_stairs(&mut w, true);
        take_stairs(&mut w, true);
        climb_with_the_relic(&mut w, player);
        let (walls, stock) = (layout(&w), contents(&mut w));
        take_stairs(&mut w, true);
        climb_with_the_relic(&mut w, player);

        assert_eq!(w.resource::<Depth>().what, 2);
        assert!(layout(&w) == walls, "seed {seed}: the walls moved");
        assert_ne!(contents(&mut w), stock, "seed {seed}: the same stock");
    }
}

#[test]
fn a_reload_changes_neither_this_floor_nor_the_next() {
    for seed in SEEDS {
        let save = SaveFile::new(&format!("determinism-reload-{seed}"));
        let (mut straight, _) = fresh_run(seed);
        take_stairs(&mut straight, true);
        save_game(&mut straight, save.path()).unwrap();

        let mut reloaded = World::new();
        reloaded.init_resource::<GameLog>();
        load_game(&mut reloaded, save.path()).unwrap();
        assert!(
            layout(&reloaded) == layout(&straight),
            "seed {seed}: the reload rebuilt another floor"
        );

        take_stairs(&mut straight, true);
        take_stairs(&mut reloaded, true);
        assert!(
            layout(&reloaded) == layout(&straight),
            "seed {seed}: the reload moved the next floor's walls"
        );
        assert_eq!(
            contents(&mut reloaded),
            contents(&mut straight),
            "seed {seed}: the reload moved the next floor's contents"
        );
    }
}

/// Hit points enough to outlive the bot's worst ideas, so blood gets spilt.
fn toughen(w: &mut World, player: Entity) {
    let mut fighter = w.get_mut::<Fighter>(player).unwrap();
    (fighter.hp, fighter.max_hp) = (9_999, 9_999);
}

/// Two bots play one seed. One has blood off (`-nb`), the other has it on and
/// draws it from another cosmetic stream. Blood that drew from `GameRng`, or a
/// rule that read `FxRng`, would part them.
#[test]
fn the_cosmetic_stream_never_moves_the_run() {
    for seed in SEEDS {
        let (mut plain, player) = fresh_run(seed);
        let (mut fancy, fancy_player) = fresh_run(seed);
        assert_eq!(player, fancy_player);
        let untouched = FxRng::new(seed ^ 0xFA9C).0;
        fancy.insert_resource(FxRng(untouched.clone()));
        plain.resource_mut::<BloodStains>().enabled = false;
        toughen(&mut plain, player);
        toughen(&mut fancy, player);

        let mut choices = ChaCha12Rng::seed_from_u64(seed);
        let mut same_choices = choices.clone();
        let mut schedule = turn_schedule();
        let mut same_schedule = turn_schedule();
        schedule.run(&mut plain);
        same_schedule.run(&mut fancy);
        let mut tally = Tally::default();
        for turn in 0..200 {
            let restless = turn % 150 > 100;
            let went_on = bot_turn(&mut plain, player, &mut choices, &mut tally, restless);
            assert_eq!(
                went_on,
                bot_turn(&mut fancy, player, &mut same_choices, &mut tally, restless),
                "seed {seed}, turn {turn}: the bots part"
            );
            if !went_on || plain.resource::<Ending>().player_dead {
                break;
            }
            schedule.run(&mut plain);
            same_schedule.run(&mut fancy);
            assert!(
                plain.resource::<GameRng>().0 == fancy.resource::<GameRng>().0,
                "seed {seed}, turn {turn}: decoration moved GameRng"
            );
            assert_eq!(
                contents(&mut plain),
                contents(&mut fancy),
                "seed {seed}, turn {turn}: decoration moved the floor"
            );
        }
        assert!(
            fancy.resource::<FxRng>().0 != untouched,
            "seed {seed}: the run drew no decoration, so it proves nothing"
        );
    }
}

/// Both bots above draw a colour whenever either does, so a colour drawn from
/// `GameRng` would move them together. This one looks at the stream itself.
#[test]
fn fireworks_and_score_flashes_leave_the_shared_stream_alone() {
    let (mut w, _) = fresh_run(SEEDS[0]);
    w.insert_resource(Particles::new());
    let shared = w.resource::<GameRng>().0.clone();
    let cosmetic = w.resource::<FxRng>().0.clone();

    models::rings::do_it_with_style(&mut w);
    let after_fireworks = w.resource::<FxRng>().0.clone();
    assert!(after_fireworks != cosmetic, "no firework drew a colour");
    models::score::award(&mut w, 100);
    assert!(
        w.resource::<FxRng>().0 != after_fireworks,
        "no flash drew a colour"
    );

    assert!(w.resource::<GameRng>().0 == shared);
}
