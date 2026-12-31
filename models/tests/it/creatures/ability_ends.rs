//! The far ends of the ability table: a row handed nobody, a victim that lacks
//! what the row takes, a body that refuses the hold, and the order things
//! happen in when two rows answer one blow.

use crate::common::arena::*;
use crate::common::fixtures::trap_row;
use bevy_ecs::prelude::*;
use models::constants::monsters::VAMPIRE_MAX_HP_DRAIN;
use models::*;

/// The action behind the row `marker` arms.
fn act(w: &mut World, marker: Grant, bearer: Entity, other: Option<Entity>) -> bool {
    let row = ABILITIES
        .iter()
        .find(|a| a.effect.effect_id() == marker.effect_id())
        .expect("the marker arms a row");
    (row.action)(w, bearer, other)
}

fn crowd(w: &mut World, who: Entity) {
    for hold in [
        Grant::of::<Confused>(),
        Grant::of::<Pinned>(),
        Grant::of::<Rooted>(),
    ] {
        assert!(lend(w, who, hold, Lifetime::Turns(9)));
    }
}

const CLEAN: Blow = Blow {
    glancing: false,
    lethal: false,
};

#[test]
fn a_row_that_needs_a_victim_does_nothing_without_one() {
    for marker in [
        Grant::of::<HeavySwing>(),
        Grant::of::<Spiked>(),
        Grant::of::<Freezing>(),
        Grant::of::<Venomous>(),
        Grant::of::<Vampiric>(),
        Grant::of::<Binds>(),
        Grant::of::<Gorgon>(),
        Grant::of::<RustsArmor>(),
    ] {
        let mut w = arena(1);
        let beast = creature(&mut w, at(10, 10));
        assert!(!act(&mut w, marker, beast, None));
        assert!(said(&w).is_empty());
    }
}

#[test]
fn a_drain_finds_nothing_in_what_never_fights() {
    let mut w = arena(1);
    let beast = creature(&mut w, at(10, 10));
    let crate_ = w.spawn(at(11, 10)).id();
    for marker in [Grant::of::<Venomous>(), Grant::of::<Vampiric>()] {
        assert!(!act(&mut w, marker, beast, Some(crate_)));
    }
    assert!(said(&w).is_empty());
}

/// Venom took hold only when the power fell, and the line says which of the two
/// happened to whom.
#[test]
fn venom_reports_a_resisted_bite_and_a_drained_one_apart() {
    for is_player in [true, false] {
        for sustained in [true, false] {
            let mut w = arena(1);
            let snake = creature(&mut w, at(10, 10));
            let victim = match is_player {
                true => hero(&mut w, at(11, 10)),
                false => creature(&mut w, at(11, 10)),
            };
            if sustained {
                w.entity_mut(victim).insert(SustainsStrength);
            }
            let before = w.get::<Fighter>(victim).unwrap().power;

            let took = act(&mut w, Grant::of::<Venomous>(), snake, Some(victim));

            let after = w.get::<Fighter>(victim).unwrap().power;
            assert_eq!(took, !sustained);
            assert_eq!(after < before, took);
            let line = match (sustained, is_player) {
                (true, true) => strings::venom_resisted_player().to_string(),
                (true, false) => strings::venom_resisted_mob("creature"),
                (false, true) => strings::venom_took_player().to_string(),
                (false, false) => strings::venom_took_mob("creature"),
            };
            assert_eq!(said(&w), [line]);
        }
    }
}

/// The ceiling always drops. Current HP follows only when it no longer fits.
#[test]
fn a_draining_touch_pulls_hp_down_only_to_the_new_ceiling() {
    for is_player in [true, false] {
        for full in [true, false] {
            let mut w = arena(1);
            let bat = creature(&mut w, at(10, 10));
            let victim = match is_player {
                true => hero(&mut w, at(11, 10)),
                false => creature(&mut w, at(11, 10)),
            };
            let ceiling = w.get::<Fighter>(victim).unwrap().max_hp;
            if !full {
                w.get_mut::<Fighter>(victim).unwrap().hp = 1;
            }

            assert!(act(&mut w, Grant::of::<Vampiric>(), bat, Some(victim)));

            let f = w.get::<Fighter>(victim).unwrap();
            assert_eq!(f.max_hp, ceiling - VAMPIRE_MAX_HP_DRAIN);
            assert_eq!(f.hp, if full { f.max_hp } else { 1 });
            let line = match is_player {
                true => strings::vampiric_drain_player().to_string(),
                false => strings::vampiric_drain_mob("creature"),
            };
            assert_eq!(said(&w), [line]);
        }
    }
}

/// A swing that staggers nobody still costs its wielder the beat.
#[test]
fn a_heavy_swing_costs_the_beat_whether_or_not_it_staggers() {
    for is_player in [true, false] {
        for asleep in [true, false] {
            let mut w = arena(1);
            let you = hero(&mut w, at(10, 10));
            let victim = match is_player {
                true => you,
                false => creature(&mut w, at(11, 10)),
            };
            if asleep {
                snare(&mut w, victim, Grant::of::<Asleep>(), 50);
            }

            assert!(act(&mut w, Grant::of::<HeavySwing>(), you, Some(victim)));

            assert!(w.resource::<ExtraMonsterRound>().0);
            assert!(w.get::<Asleep>(victim).is_some());
            let expected = match (asleep, is_player) {
                (true, _) => vec![],
                (false, true) => vec![strings::heavy_stagger_player().to_string()],
                (false, false) => vec![strings::heavy_stagger_mob("creature")],
            };
            assert_eq!(said(&w), expected);
        }
    }
}

#[test]
fn a_body_full_of_conditions_shrugs_off_a_bite_and_a_gaze() {
    let mut w = arena(1);
    let beast = creature(&mut w, at(10, 10));
    let you = hero(&mut w, at(11, 10));
    crowd(&mut w, you);

    assert!(!act(&mut w, Grant::of::<Binds>(), beast, Some(you)));
    assert!(!act(&mut w, Grant::of::<Gorgon>(), beast, Some(you)));

    assert!(w.get::<Clamped>(you).is_none());
    assert!(w.get::<ClampedBy>(you).is_none());
    assert!(w.get::<Petrified>(you).is_none());
}

#[test]
fn a_gaze_turns_only_the_player_to_stone() {
    let mut w = arena(1);
    let medusa = creature(&mut w, at(10, 10));
    let rat = creature(&mut w, at(11, 10));
    w.entity_mut(medusa).insert(Gorgon);

    assert!(!fire_on_targeted(&mut w, rat, medusa));
    assert!(w.get::<Petrified>(rat).is_none());

    let you = hero(&mut w, at(12, 10));
    assert!(fire_on_targeted(&mut w, you, medusa));
    assert!(w.get::<Petrified>(you).is_some());
}

/// A thief takes the thing itself, out of the hand and out of the pack, and
/// never what a curse holds on.
#[test]
fn a_thief_takes_loose_gear_from_any_wearer_and_leaves_the_cursed() {
    for has_pack in [true, false] {
        for cursed in [true, false] {
            let mut w = arena(1);
            let thief = creature(&mut w, at(10, 10));
            let victim = hero(&mut w, at(11, 10));
            let gear = w
                .spawn((
                    Name {
                        what: "gear".into(),
                    },
                    Item,
                    Equipped {
                        by: Some(victim),
                        slot: Slot::Hand,
                    },
                ))
                .id();
            let spare = w
                .spawn((
                    Name {
                        what: "spare".into(),
                    },
                    Item,
                ))
                .id();
            match has_pack {
                true => w.get_mut::<Backpack>(victim).unwrap().items = vec![spare, gear],
                false => {
                    w.entity_mut(victim).remove::<Backpack>();
                    w.despawn(spare);
                }
            }
            if cursed {
                w.entity_mut(gear).insert(Curse);
            }

            act(
                &mut w,
                Grant::of::<StealsAndVanishes>(),
                thief,
                Some(victim),
            );

            let still_worn = equipped_in(&w, victim, Slot::Hand) == Some(gear);
            assert_eq!(still_worn, cursed);
            if let Some(pack) = w.get::<Backpack>(victim) {
                assert_eq!(pack.items.contains(&gear), cursed);
            }
        }
    }
}

/// A cleave takes every foe in reach but the one already struck, and nobody
/// else: not an ally, not a thing that cannot fight, not from a monster's hand.
#[test]
fn a_cleave_strikes_each_other_foe_in_reach_and_only_foes() {
    let mut w = arena(1);
    let you = hero(&mut w, at(10, 10));
    w.entity_mut(you).insert(Cleaves);
    let struck = creature(&mut w, at(9, 10));
    let block = w
        .spawn((
            Mob {
                movement_type: MovementType::Static,
            },
            at(10, 9),
        ))
        .id();
    let friend = creature(&mut w, at(10, 11));
    *w.get_mut::<Faction>(friend).unwrap() = Faction::Ally;
    let foes = [creature(&mut w, at(11, 10)), creature(&mut w, at(11, 11))];
    let far = creature(&mut w, at(13, 10));

    for _ in 0..20 {
        cleave_attack(&mut w, you, struck);
    }

    for foe in foes {
        assert!(hp(&w, foe) < 100, "a foe in reach was spared");
    }
    for spared in [struck, friend, far] {
        assert_eq!(hp(&w, spared), 100);
    }
    assert!(w.get_entity(block).is_some());
}

#[test]
fn a_cleave_reaches_a_foe_beside_you_when_the_blow_fell_farther_off() {
    let mut w = arena(1);
    let beside = creature(&mut w, at(11, 10));
    let struck = creature(&mut w, at(14, 10));
    let you = hero(&mut w, at(10, 10));
    w.entity_mut(you).insert(Cleaves);
    for _ in 0..20 {
        cleave_attack(&mut w, you, struck);
    }
    assert!(hp(&w, beside) < 100);
    assert_eq!(hp(&w, struck), 100);
}

#[test]
fn a_cleave_needs_a_player_who_stands_somewhere() {
    let mut w = arena(1);
    let you = hero(&mut w, at(10, 10));
    let beast = creature(&mut w, at(11, 10));
    let bystander = creature(&mut w, at(12, 10));
    w.entity_mut(beast).insert(Cleaves);
    w.entity_mut(you).insert(Cleaves).remove::<Position>();

    for _ in 0..20 {
        cleave_attack(&mut w, beast, you);
        cleave_attack(&mut w, you, beast);
    }
    assert_eq!(hp(&w, bystander), 100);
    assert_eq!(hp(&w, beast), 100);
}

/// A hop needs somewhere to stand and somewhere to go.
#[test]
fn a_boxed_in_or_placeless_striker_does_not_hop() {
    let mut w = arena(1);
    let bat = creature(&mut w, at(10, 10));
    for (dx, dy) in (0..3).flat_map(|x| (0..3).map(move |y| (x, y))) {
        if (dx, dy) != (1, 1) {
            set_tile(&mut w, at(9 + dx, 9 + dy), TileType::Wall);
        }
    }
    assert!(!act(&mut w, Grant::of::<Batty>(), bat, None));
    assert_eq!(pos(&w, bat), at(10, 10));

    w.entity_mut(bat).remove::<Position>();
    assert!(!act(&mut w, Grant::of::<Batty>(), bat, None));
}

/// The hop dirties the view of a hopper that has one, and a hopper its trap
/// kills is dead at once, player or not.
#[test]
fn a_hop_onto_a_deadly_trap_ends_the_hopper_there() {
    for is_player in [true, false] {
        for frail in [true, false] {
            let mut w = arena(1);
            let hopper = match is_player {
                true => hero(&mut w, at(10, 10)),
                false => creature(&mut w, at(10, 10)),
            };
            w.get_mut::<Fighter>(hopper).unwrap().hp = if frail { 1 } else { 100 };
            for (dx, dy) in (0..3).flat_map(|x| (0..3).map(move |y| (x, y))) {
                let row = trap_row("arrow trap").unwrap();
                w.spawn(TrapBundle::from_def(
                    row,
                    TrapReveal::Triggered,
                    at(9 + dx, 9 + dy),
                ));
            }

            assert!(act(&mut w, Grant::of::<Batty>(), hopper, None));

            let fell = match is_player {
                true => w.resource::<Ending>().player_dead,
                false => w.get_entity(hopper).is_none(),
            };
            assert_eq!(fell, frail);
            if let Some(view) = w.get::<Viewshed>(hopper) {
                assert!(view.dirty);
            }
            if !fell {
                assert_ne!(pos(&w, hopper), at(10, 10));
            }
        }
    }
}

/// Two armed rows both answer one blow.
#[test]
fn one_blow_sets_off_every_row_the_striker_carries() {
    let mut w = arena(1);
    let beast = creature(&mut w, at(10, 10));
    let you = hero(&mut w, at(11, 10));
    for marker in [
        Grant::of::<Venomous>(),
        Grant::of::<Vampiric>(),
        Grant::of::<Binds>(),
    ] {
        lend(&mut w, beast, marker, Lifetime::Permanent);
    }
    let shape = |w: &World| {
        let f = w.get::<Fighter>(you).unwrap();
        (f.power, f.max_hp)
    };
    let before = shape(&w);

    fire_on_hit(&mut w, beast, you, CLEAN);

    let after = shape(&w);
    assert!(after.0 < before.0 && after.1 < before.1);
    assert_eq!(w.get::<ClampedBy>(you).map(|by| by.0), Some(beast));
}

/// A row that fires by itself speaks up only when it did something, and only
/// to the player who wears it.
#[test]
fn a_passive_speaks_only_to_the_player_it_helped() {
    for is_player in [true, false] {
        for ailing in [true, false] {
            let mut w = arena(1);
            let bearer = match is_player {
                true => hero(&mut w, at(10, 10)),
                false => creature(&mut w, at(10, 10)),
            };
            lend(
                &mut w,
                bearer,
                Grant::of::<Regenerates>(),
                Lifetime::Permanent,
            );
            if ailing {
                lend(
                    &mut w,
                    bearer,
                    Grant::of::<Confused>(),
                    Lifetime::Turns(999),
                );
            }
            for _ in 0..200 {
                ability_system(&mut w);
            }
            assert!(w.get::<Confused>(bearer).is_none());
            assert_eq!(
                heard(&w, strings::flavour_regenerates()),
                is_player && ailing,
                "{:?}",
                said(&w)
            );
        }
    }
}

/// A hopper dies exactly when its landing leaves it no hit points.
#[test]
fn a_hopper_dies_at_zero_and_not_before() {
    let mut left = std::collections::HashSet::new();
    for health in 1..=6 {
        for seed in 0..12 {
            let mut w = arena(seed);
            let you = hero(&mut w, at(10, 10));
            w.get_mut::<Fighter>(you).unwrap().hp = health;
            for (dx, dy) in (0..3).flat_map(|x| (0..3).map(move |y| (x, y))) {
                let row = trap_row("arrow trap").unwrap();
                let spot = at(9 + dx, 9 + dy);
                w.spawn(TrapBundle::from_def(row, TrapReveal::Triggered, spot));
            }
            assert!(act(&mut w, Grant::of::<Batty>(), you, None));
            assert_eq!(w.resource::<Ending>().player_dead, hp(&w, you) <= 0);
            left.insert(hp(&w, you));
        }
    }
    assert!([-1, 0, 1].iter().all(|n| left.contains(n)), "{left:?}");
}

/// A passive answers about as often as its row says it does.
#[test]
fn a_passive_keeps_its_odds() {
    let row = ABILITIES
        .iter()
        .find(|a| a.effect.effect_id() == Grant::of::<Teleportitis>().effect_id())
        .unwrap();
    let Moment::EachTurn(chance) = row.when else {
        panic!("it fires by itself");
    };
    let mut w = arena(1);
    let you = hero(&mut w, at(10, 10));
    lend(
        &mut w,
        you,
        Grant::of::<Teleportitis>(),
        Lifetime::Permanent,
    );
    let turns = 4000;
    let mut jumps = 0;
    for _ in 0..turns {
        let before = pos(&w, you);
        ability_system(&mut w);
        jumps += u32::from(pos(&w, you) != before);
    }
    let expected = f64::from(turns) * chance;
    let near = expected * 0.5..expected * 1.5;
    assert!(near.contains(&f64::from(jumps)), "{jumps} for {expected}");
}
