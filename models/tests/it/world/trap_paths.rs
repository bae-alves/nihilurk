//! Every way a trap goes off: who stood on it, who saw, what it broke, and
//! what a burst reaches when something sets it off from afar.

use crate::common::arena::*;
use crate::common::fixtures::{FIXTURE_TRAPS, coin_row, spawn_named, trap_row};
use bevy_ecs::prelude::*;
use models::*;
use std::collections::HashSet;

const HERE: Position = Position { x: 20, y: 10 };
const ELSEWHERE: Position = Position { x: 60, y: 18 };

fn stage(effects: bool, seed: u64) -> World {
    let w = arena(seed);
    match effects {
        true => with_effects(w),
        false => w,
    }
}

fn lay(w: &mut World, name: &str, pos: Position) -> Entity {
    let row = trap_row(name).unwrap();
    w.spawn(TrapBundle::from_def(row, TrapReveal::Sight, pos))
        .id()
}

fn plated(w: &mut World, who: Entity, plus: i32) {
    w.get_mut::<Fighter>(who).unwrap().armor_bonus = plus;
}

/// The bottom floor, so a trapdoor grinds shut and nobody leaves the arena.
fn bottom(w: &mut World) {
    let last = w.resource::<Floors>().last;
    w.insert_resource(Depth { what: last });
}

/// Each trap, under the player and under a monster, watched and not, with the
/// victim on the plate, beside it, and with the plate nowhere at all.
#[test]
fn a_sprung_trap_is_known_or_gone_and_only_a_witness_hears_of_it() {
    for row in FIXTURE_TRAPS {
        for case in 0..96u32 {
            let (is_player, watched, effects) = (case & 1 > 0, case & 2 > 0, case & 4 > 0);
            let plate = ["under", "beside", "nowhere"][(case / 8 % 3) as usize];
            let mut w = stage(effects, u64::from(case / 24));
            bottom(&mut w);
            let you = hero(&mut w, if is_player { HERE } else { ELSEWHERE });
            let victim = match is_player {
                true => you,
                false => creature(&mut w, HERE),
            };
            let spot = if plate == "beside" { at(21, 10) } else { HERE };
            let trap = lay(&mut w, row.name, spot);
            if plate == "nowhere" {
                w.entity_mut(trap).remove::<Position>();
            }
            if watched {
                sees(&mut w, &[spot]);
            }

            spring_trap(&mut w, trap, victim);

            let label = format!("{} case {case}", row.name);
            let gone = w.get_entity(trap).is_none();
            if row.always_spent {
                assert!(gone, "{label}");
            }
            if !gone {
                assert!(w.get::<Trap>(trap).unwrap().revealed, "{label}");
                assert!(w.get::<Hidden>(trap).is_none(), "{label}");
            }
            let witnessed = is_player || (watched && plate != "nowhere");
            let step = strings::steps_on_trap(
                &strings::the("creature"),
                row.display_article(),
                row.display_name(),
            );
            assert_eq!(heard(&w, &step), witnessed && !is_player, "{label}");
            let breaks = strings::trap_breaks(row.display_name());
            assert_eq!(
                heard(&w, &breaks),
                gone && witnessed && !row.always_spent,
                "{label}"
            );
            if !witnessed {
                assert!(said(&w).is_empty(), "{label}: {:?}", said(&w));
            }
        }
    }
}

#[test]
fn what_is_not_a_trap_does_not_go_off() {
    let mut w = arena(1);
    let you = hero(&mut w, HERE);
    let rock = w.spawn(HERE).id();
    spring_trap(&mut w, rock, you);
    assert!(!detonate_trap(&mut w, rock, None));
    assert!(!detonate_pickup(&mut w, rock, None));
    assert!(!detonate_ice_cube(&mut w, rock, None));
    assert_eq!(hp(&w, you), 100);
    assert!(said(&w).is_empty());
}

/// Something with no tile of its own has nowhere to burst.
#[test]
fn a_mechanism_with_no_tile_is_not_there_to_shoot() {
    let mut w = arena(1);
    let trap = lay(&mut w, "arrow trap", HERE);
    let coin = coin_row("red coin").unwrap().spawn(&mut w, HERE);
    let relic = w.spawn((Amulet, HERE)).id();
    let cube = w.spawn((IceCube, HERE)).id();
    for e in [trap, coin, relic, cube] {
        w.entity_mut(e).remove::<Position>();
    }
    assert!(!detonate_trap(&mut w, trap, None));
    assert!(!detonate_pickup(&mut w, coin, None));
    assert!(!ultimate_trick_shot(&mut w, relic, None));
    assert!(!detonate_ice_cube(&mut w, cube, None));
    for e in [trap, coin, relic, cube] {
        assert!(w.get_entity(e).is_some());
    }
}

/// A trap answers whoever moved onto it, and nobody with no tile to stand on
/// or feet that never touch the plate.
#[test]
fn only_a_mover_standing_on_a_trap_springs_it() {
    for mover in ["walks", "flies", "placeless", "clear"] {
        let mut w = arena(1);
        let you = hero(&mut w, HERE);
        lay(&mut w, "bear trap", HERE);
        match mover {
            "flies" => {
                lend(&mut w, you, Grant::of::<Flies>(), Lifetime::Permanent);
            }
            "placeless" => {
                w.entity_mut(you).remove::<Position>();
            }
            "clear" => *w.get_mut::<Position>(you).unwrap() = ELSEWHERE,
            _ => {}
        }
        w.entity_mut(you).insert(EntityMoved);
        let bystander = creature(&mut w, at(30, 10));
        w.entity_mut(bystander).insert(EntityMoved);

        trap_system(&mut w);

        assert_eq!(w.get::<Pinned>(you).is_some(), mover == "walks", "{mover}");
        assert!(w.get::<EntityMoved>(you).is_none());
        assert!(w.get::<EntityMoved>(bystander).is_none());
    }
}

#[test]
fn a_placeless_mover_springs_nothing() {
    let mut w = arena(1);
    let ghost = w.spawn(EntityMoved).id();
    lay(&mut w, "bear trap", HERE);
    spring_under(&mut w, ghost);
    trap_system(&mut w);
    assert!(w.get::<Pinned>(ghost).is_none());
    assert!(w.get::<EntityMoved>(ghost).is_none());
}

/// A nameless victim still gets a sentence.
#[test]
fn a_nameless_victim_is_something() {
    let mut w = arena(1);
    hero(&mut w, ELSEWHERE);
    sees(&mut w, &[HERE]);
    let victim = creature(&mut w, HERE);
    w.entity_mut(victim).remove::<Name>();
    let trap = lay(&mut w, "bear trap", HERE);
    let row = trap_row("bear trap").unwrap();

    spring_trap(&mut w, trap, victim);

    let line = strings::steps_on_trap("something", row.display_article(), row.display_name());
    assert!(heard(&w, &line), "{:?}", said(&w));
}

/// What goes off, and what each kind of burst leaves on the tiles.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Source {
    Trap,
    Coin,
    HeroCoin,
    Relic,
    Cube,
}

/// Every source of a burst against every crowd round it. The rules hold for
/// all of them: a shout says whether you caught yourself, unseen bursts are
/// silent, the frail die, the sturdy bleed, and bystanders are left alone.
#[test]
fn a_burst_hurts_everyone_in_reach_and_shouts_only_when_seen() {
    let sources = [
        Source::Trap,
        Source::Coin,
        Source::HeroCoin,
        Source::Relic,
        Source::Cube,
    ];
    for source in sources {
        for case in 0..252u32 {
            let (seen, effects) = (case & 1 > 0, case & 2 > 0);
            let you_are = ["away", "caught", "doomed"][(case / 4 % 3) as usize];
            let crowd: &[i32] = [
                &[] as &[i32],
                &[100],
                &[1],
                &[100, 1],
                &[1, 100],
                &[1, 1],
                &[5],
            ][(case / 12 % 7) as usize];
            let room = ["open", "cell", "solid"][(case / 84) as usize];

            let mut w = stage(effects, u64::from(case));
            let you = hero(&mut w, if you_are == "away" { ELSEWHERE } else { HERE });
            if you_are == "doomed" {
                w.get_mut::<Fighter>(you).unwrap().hp = 1;
            }
            let beasts: Vec<(Entity, i32)> = crowd
                .iter()
                .enumerate()
                .map(|(i, &health)| {
                    let e = creature(&mut w, at(20 + i as u16, 10));
                    w.get_mut::<Fighter>(e).unwrap().hp = health;
                    (e, health)
                })
                .collect();
            let bystander = creature(&mut w, at(26, 10));
            if room != "open" {
                w.resource_mut::<Map>().tiles.fill(TileType::Wall);
            }
            if room == "cell" {
                set_tile(&mut w, HERE, TileType::Room);
            }
            if seen {
                sees(&mut w, &[HERE]);
            }

            let went_off = set_off(&mut w, source, HERE);

            let label = format!("{source:?} case {case}");
            assert!(went_off, "{label}");
            for (i, (e, health)) in beasts.into_iter().enumerate() {
                let in_reach = room == "open" || (room == "cell" && i == 0);
                match health {
                    _ if !in_reach => assert_eq!(hp(&w, e), health, "{label}"),
                    1 => assert!(w.get_entity(e).is_none(), "{label}: the frail lived"),
                    _ => assert!(
                        w.get::<Fighter>(e).is_none_or(|f| f.hp < health),
                        "{label}: a sturdy one was missed"
                    ),
                }
            }
            assert_eq!(hp(&w, bystander), 100, "{label}");
            let caught = you_are != "away" && room != "solid";
            let shout = |s: &str| heard(&w, &strings::trick_shot_line(s));
            assert_eq!(shout(strings::trick_shot_shout_self()), caught, "{label}");
            assert_eq!(
                shout(strings::trick_shot_shout_other()),
                seen && !caught,
                "{label}"
            );
            assert_eq!(
                w.resource::<Ending>().player_dead,
                caught && you_are == "doomed",
                "{label}"
            );
            if caught && you_are == "doomed" {
                let row = trap_row("arrow trap").unwrap();
                let cause = &w.resource::<Ending>().cause;
                match source {
                    Source::Trap => assert_eq!(
                        *cause,
                        strings::blown_up_by(row.display_article(), row.display_name())
                    ),
                    Source::Cube => assert_eq!(*cause, strings::killed_by_ice_cube()),
                    _ => assert!(!cause.is_empty()),
                }
            }
            let smoky = w.resource::<Smoke>().is_smoky(HERE.x, HERE.y);
            let ultimate = matches!(source, Source::HeroCoin | Source::Relic);
            if ultimate {
                assert_eq!(smoky, room != "solid", "{label}");
            }
        }
    }
}

fn set_off(w: &mut World, source: Source, pos: Position) -> bool {
    match source {
        Source::Trap => {
            let trap = lay(w, "arrow trap", pos);
            detonate_trap(w, trap, None)
        }
        Source::Coin => {
            let coin = coin_row("red coin").unwrap().spawn(w, pos);
            detonate_pickup(w, coin, None)
        }
        Source::HeroCoin => {
            let coin = coin_row("hero coin").unwrap().spawn(w, pos);
            detonate_pickup(w, coin, None)
        }
        Source::Relic => {
            let relic = w.spawn((Amulet, pos)).id();
            let answered = ultimate_trick_shot(w, relic, None);
            assert!(w.get_entity(relic).is_some(), "the relic was spent");
            answered
        }
        Source::Cube => {
            let cube = w.spawn((IceCube, pos)).id();
            detonate_ice_cube(w, cube, None)
        }
    }
}

/// A trapdoor set off from afar swallows everyone the burst left standing.
#[test]
fn a_shot_trapdoor_swallows_the_survivors() {
    let mut w = arena(1);
    hero(&mut w, ELSEWHERE);
    let pack = [
        creature(&mut w, at(19, 10)),
        creature(&mut w, at(20, 10)),
        creature(&mut w, at(21, 10)),
    ];
    let trap = lay(&mut w, "trapdoor", HERE);
    assert!(detonate_trap(&mut w, trap, None));
    for e in pack {
        assert!(w.get_entity(e).is_none());
    }
}

/// A burst whose edge runs off the map stays on the map, and takes no wall.
#[test]
fn a_burst_in_the_corner_covers_only_open_floor() {
    for (corner, inside) in [
        (at(0, 0), at(1, 1)),
        (
            at(MAP_WIDTH - 1, MAP_HEIGHT - 1),
            at(MAP_WIDTH - 2, MAP_HEIGHT - 2),
        ),
        (at(MAP_WIDTH - 1, 0), at(MAP_WIDTH - 2, 1)),
        (at(0, MAP_HEIGHT - 1), at(1, MAP_HEIGHT - 2)),
    ] {
        for walled in [false, true] {
            let mut w = stage(true, 1);
            hero(&mut w, HERE);
            let beast = creature(&mut w, inside);
            if walled {
                set_tile(&mut w, inside, TileType::Wall);
            }
            assert!(set_off(&mut w, Source::Trap, corner));
            assert_eq!(hp(&w, beast) < 100, !walled);
        }
    }
}

/// Everything a blast rolls over goes off, whatever it is and however much of
/// it there is.
#[test]
fn a_chain_sets_off_every_mechanism_in_its_area() {
    for case in 0..162u32 {
        let counts = [case % 3, case / 3 % 3, case / 9 % 3, case / 27 % 3];
        let fire = case >= 81;
        let mut w = arena(1);
        hero(&mut w, at(75, 1));
        let mut area = HashSet::new();
        let mut laid = Vec::new();
        for (kind, &count) in counts.iter().enumerate() {
            for i in 0..count {
                let spot = at(5 + 10 * i as u16, 2 + 5 * kind as u16);
                area.insert((spot.x, spot.y));
                laid.push(match kind {
                    0 => lay(&mut w, "arrow trap", spot),
                    1 => coin_row("red coin").unwrap().spawn(&mut w, spot),
                    2 => spawn_named(&mut w, "potion of healing", spot).unwrap(),
                    _ => w.spawn((IceCube, spot)).id(),
                });
            }
        }
        let spared = lay(&mut w, "arrow trap", at(50, 10));

        chain_react(&mut w, &area, None, fire);

        for e in laid {
            assert!(w.get_entity(e).is_none(), "case {case}: something held");
        }
        assert!(w.get_entity(spared).is_some());
    }
}

/// An aimed shot sets off one thing, the first of these on the tile, and never
/// a trap nobody has found.
#[test]
fn an_aimed_shot_sets_off_what_lies_on_its_tile() {
    let kinds = [
        Some(TrickShot::Trap),
        Some(TrickShot::Pickup),
        Some(TrickShot::Potion),
        Some(TrickShot::IceCube),
        Some(TrickShot::Ultimate),
        None,
    ];
    for expected in kinds {
        let mut w = arena(1);
        hero(&mut w, ELSEWHERE);
        let hidden = lay(&mut w, "arrow trap", at(40, 3));
        match expected {
            Some(TrickShot::Trap) => {
                let trap = lay(&mut w, "arrow trap", HERE);
                w.entity_mut(trap).remove::<Hidden>();
            }
            Some(TrickShot::Pickup) => {
                coin_row("red coin").unwrap().spawn(&mut w, HERE);
            }
            Some(TrickShot::Potion) => {
                spawn_named(&mut w, "potion of healing", HERE);
            }
            Some(TrickShot::IceCube) => {
                w.spawn((IceCube, HERE));
            }
            Some(TrickShot::Ultimate) => {
                w.spawn((Amulet, HERE));
            }
            None => {}
        }
        assert_eq!(detonate_at(&mut w, HERE, None), expected);
        assert_eq!(detonate_at(&mut w, at(40, 3), None), None);
        assert!(w.get_entity(hidden).is_some());
    }
}

/// The drop: a monster is gone, the player goes down unless this is the last
/// floor of a run that ends.
#[test]
fn a_trapdoor_takes_a_monster_away_and_grinds_shut_on_the_last_floor() {
    for effects in [true, false] {
        for seen in [true, false] {
            for placed in [true, false] {
                let mut w = stage(effects, 1);
                hero(&mut w, ELSEWHERE);
                let beast = creature(&mut w, HERE);
                if !placed {
                    w.entity_mut(beast).remove::<Position>();
                }
                trapdoor_effect(&mut w, beast, false, seen);
                assert!(w.get_entity(beast).is_none());
                assert_eq!(
                    heard(
                        &w,
                        &strings::drops_through_trapdoor(&strings::the("creature"))
                    ),
                    seen
                );
                assert_eq!(w.resource::<Smoke>().is_smoky(HERE.x, HERE.y), placed);
            }
        }
        let mut w = stage(effects, 1);
        bottom(&mut w);
        let you = hero(&mut w, HERE);
        trapdoor_effect(&mut w, you, true, true);
        assert_eq!(pos(&w, you), HERE);
        assert!(heard(&w, strings::trapdoor_grinds_shut()));
    }
}

#[test]
fn a_trapdoor_drops_the_player_a_floor_and_never_bottoms_out_in_an_endless_run() {
    for endless in [false, true] {
        let (mut w, you) = crate::common::fresh_run(5);
        let last = w.resource::<Floors>().last;
        let from = if endless { last } else { 1 };
        w.insert_resource(Endless { enabled: endless });
        w.insert_resource(Depth { what: from });
        trapdoor_effect(&mut w, you, true, true);
        assert_eq!(w.resource::<Depth>().what, from + 1);
        assert!(heard(&w, strings::trapdoor_yawns_open()));
    }
}

/// A teleport trap moves whoever has a tile, and moves nobody in a dungeon
/// with nowhere left to stand.
#[test]
fn a_teleport_trap_needs_somewhere_to_send_you() {
    for case in 0..16u32 {
        let (is_player, walled, sighted, placed) =
            (case & 1 > 0, case & 2 > 0, case & 4 > 0, case & 8 > 0);
        let mut w = arena(1);
        let you = hero(&mut w, HERE);
        let victim = match is_player {
            true => you,
            false => creature(&mut w, at(30, 10)),
        };
        match (sighted, is_player) {
            (true, false) => {
                let view = Viewshed {
                    visible_tiles: vec![],
                    revealed_tiles: Default::default(),
                    range: 5,
                    dirty: false,
                };
                w.entity_mut(victim).insert(view);
            }
            (false, true) => {
                w.entity_mut(victim).remove::<Viewshed>();
            }
            _ => {}
        }
        let was = w.get::<Position>(victim).copied();
        if !placed {
            w.entity_mut(victim).remove::<Position>();
        }
        if walled {
            w.resource_mut::<Map>().tiles.fill(TileType::Wall);
        }
        let trap = lay(&mut w, "teleport trap", at(10, 3));

        spring_trap(&mut w, trap, victim);

        let now = w.get::<Position>(victim).copied();
        assert_eq!(now.is_some(), placed);
        if placed {
            assert_eq!(now != was, !walled, "case {case}");
        }
        if let Some(view) = w.get::<Viewshed>(victim) {
            assert_eq!(view.dirty, !walled, "case {case}");
        }
        assert_eq!(heard(&w, strings::teleport_trap_whisked()), is_player);
    }
}

/// The bolt starts six tiles off or at the edge of the map, whichever comes
/// first, from every side.
#[test]
fn a_bolt_arrives_even_at_the_edge_of_the_map() {
    let spots = [
        HERE,
        at(0, 0),
        at(3, 3),
        at(MAP_WIDTH - 1, MAP_HEIGHT - 1),
        at(5, 5),
    ];
    for spot in spots {
        for seed in 0..12 {
            for effects in [true, false] {
                let mut w = stage(effects, seed);
                let you = hero(&mut w, spot);
                let trap = lay(&mut w, "arrow trap", spot);
                spring_trap(&mut w, trap, you);
                assert!(hp(&w, you) < 100);
                if let Some(fx) = w.get_resource::<Particles>() {
                    assert!(fx.pending);
                }
            }
        }
    }
}

/// A shooting trap against armour that turns it and armour that does not, on
/// the player and on a monster, seen and unseen, with the plate placed and not.
#[test]
fn a_shooting_trap_wounds_or_glances_off_and_only_a_witness_hears() {
    for name in ["arrow trap", "dart trap"] {
        for case in 0..64u32 {
            let bit = |n: u32| case & (1 << n) > 0;
            let (is_player, seen, turned, placed) = (bit(0), bit(1), bit(2), bit(3));
            let poison = ["bites", "resisted", "nothing left", "no fighter"][(case >> 4) as usize];
            let mut w = arena(2);
            let you = hero(&mut w, if is_player { HERE } else { ELSEWHERE });
            let victim = match is_player {
                true => you,
                false => creature(&mut w, HERE),
            };
            plated(&mut w, victim, if turned { 99 } else { 0 });
            w.get_mut::<Fighter>(victim).unwrap().power = 5;
            match poison {
                "resisted" => {
                    w.entity_mut(victim).insert(SustainsStrength);
                }
                "nothing left" => w.get_mut::<Fighter>(victim).unwrap().power = 1,
                "no fighter" => {
                    w.entity_mut(victim).remove::<Fighter>();
                }
                _ => {}
            }
            let trap = lay(&mut w, name, HERE);
            if !placed {
                w.entity_mut(trap).remove::<Position>();
            }
            if seen {
                sees(&mut w, &[HERE]);
            }
            let power = |w: &World| w.get::<Fighter>(victim).map(|f| f.power);
            let before = power(&w);

            spring_trap(&mut w, trap, victim);

            let label = format!("{name} case {case}");
            let glances = turned && poison != "no fighter";
            if let Some(f) = w.get::<Fighter>(victim) {
                assert_eq!(f.hp == f.max_hp, glances, "{label}");
            }
            let drained = name == "dart trap" && !glances && poison == "bites";
            assert_eq!(power(&w) < before, drained, "{label}");
            let loose = w
                .query_filtered::<&Position, With<Item>>()
                .iter(&w)
                .filter(|p| **p == HERE)
                .count();
            let falls_short = name == "arrow trap" && glances && placed;
            assert_eq!(loose, usize::from(falls_short), "{label}");
            let witnessed = is_player || (seen && placed);
            assert_eq!(!said(&w).is_empty(), witnessed, "{label}: {:?}", said(&w));
            let took = heard(&w, strings::dart_poison_took());
            assert_eq!(took, drained && is_player, "{label}");
        }
    }
}

#[test]
fn nobody_is_held_in_a_world_with_no_player() {
    let mut w = arena(1);
    assert!(!player_held_by(&mut w, Grant::of::<Pinned>()));
    assert!(!player_incapacitated(&mut w));
    let you = hero(&mut w, HERE);
    snare(&mut w, you, Grant::of::<Pinned>(), 3);
    assert!(player_held_by(&mut w, Grant::of::<Pinned>()));
    assert!(!player_incapacitated(&mut w));
}
