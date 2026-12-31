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

/// What the victim lost to `name` going off under it on floor `depth`, over
/// enough tries to see every roll: HP, then power.
fn toll(name: &str, depth: u8) -> (HashSet<i32>, HashSet<i32>) {
    let (mut wounds, mut drains) = (HashSet::new(), HashSet::new());
    for seed in 0..60 {
        let mut w = arena(seed);
        w.insert_resource(Depth { what: depth });
        let you = hero(&mut w, HERE);
        w.get_mut::<Fighter>(you).unwrap().power = 20;
        let trap = lay(&mut w, name, HERE);
        spring_trap(&mut w, trap, you);
        let f = w.get::<Fighter>(you).unwrap();
        wounds.insert(f.max_hp - f.hp);
        drains.insert(20 - f.power);
    }
    (wounds, drains)
}

/// Each damage tier adds its step to the arrow's bite and to the dart's
/// poison, and to nothing else.
#[test]
fn a_shooting_trap_grows_by_one_step_a_tier() {
    use models::constants::traps::*;
    let depths = [
        1,
        TRAP_DAMAGE_TIER_LAST_DEPTH[0] + 1,
        TRAP_DAMAGE_TIER_LAST_DEPTH[1] + 1,
    ];
    for (tier, depth) in (0..).zip(depths) {
        let (wounds, drains) = toll("arrow trap", depth);
        let extra = ARROW_DAMAGE_BONUS + tier * ARROW_DAMAGE_PER_TIER;
        let rolls = ARROW_DAMAGE_DICE..=ARROW_DAMAGE_DICE * ARROW_DAMAGE_SIDES;
        assert_eq!(wounds, rolls.map(|r| r + extra).collect(), "floor {depth}");
        assert_eq!(drains, HashSet::from([0]), "floor {depth}");

        let (wounds, drains) = toll("dart trap", depth);
        let rolls = DART_DAMAGE_DICE..=DART_DAMAGE_DICE * DART_DAMAGE_SIDES;
        assert_eq!(wounds, rolls.collect(), "floor {depth}");
        let drain = DART_POWER_DRAIN_BASE + tier * DART_POWER_DRAIN_PER_TIER;
        assert_eq!(drains, HashSet::from([drain]), "floor {depth}");
    }
}

/// A watcher reads how a monster's brush with a missile went, hit or miss.
/// With nobody watching, nothing is said.
#[test]
fn a_witness_reads_how_a_shot_at_a_monster_went() {
    for name in ["arrow trap", "dart trap"] {
        for turned in [true, false] {
            for watched in [true, false] {
                let mut w = arena(2);
                hero(&mut w, ELSEWHERE);
                let beast = creature(&mut w, HERE);
                plated(&mut w, beast, if turned { 99 } else { 0 });
                if watched {
                    sees(&mut w, &[HERE]);
                }
                let trap = lay(&mut w, name, HERE);
                spring_trap(&mut w, trap, beast);

                let who = strings::the("creature");
                let f = w.get::<Fighter>(beast).unwrap();
                let lost = f.max_hp - f.hp;
                let line = match (name, turned) {
                    ("arrow trap", true) => strings::arrow_whistles_past(&who),
                    ("arrow trap", false) => strings::arrow_plinks(&who, lost),
                    (_, true) => strings::dart_glances_off(&who),
                    (_, false) => strings::dart_pricks(&who, lost),
                };
                assert_eq!(heard(&w, &line), watched, "{name}: {:?}", said(&w));
            }
        }
    }
}

/// The missile comes in along a row or a column, a tile at a time, and ends on
/// the plate. It can come from any of the four sides, and a wound sparks.
#[test]
fn a_missile_flies_straight_in_from_any_side() {
    let mut sides = HashSet::new();
    for seed in 0..40 {
        let mut w = stage(true, seed);
        hero(&mut w, ELSEWHERE);
        let beast = creature(&mut w, HERE);
        sees(&mut w, &[HERE]);
        let trap = lay(&mut w, "arrow trap", HERE);
        spring_trap(&mut w, trap, beast);

        let path: Vec<Position> = motes(&w, 1).into_iter().map(|(p, _)| p).collect();
        assert!(path.len() > 2, "seed {seed}: no flight");
        assert_eq!(*path.last().unwrap(), HERE);
        let step = |p: &[Position]| {
            (
                i32::from(p[1].x) - i32::from(p[0].x),
                i32::from(p[1].y) - i32::from(p[0].y),
            )
        };
        let side = step(&path[..2]);
        assert_eq!(side.0.abs() + side.1.abs(), 1, "{path:?}");
        assert!(path.windows(2).all(|p| step(p) == side), "{path:?}");
        sides.insert(side);

        let sparks: Vec<Position> = motes(&w, 4).into_iter().map(|(p, _)| p).collect();
        assert_eq!(sparks, [HERE], "seed {seed}");
    }
    assert_eq!(sides.len(), 4);
}

/// The mechanism shows itself only when somebody stands on it. A burst that
/// works the trap on a crowd beside the plate shows the burst alone.
#[test]
fn a_shot_trap_shoots_no_missile_at_an_empty_plate() {
    let mut w = stage(true, 1);
    hero(&mut w, at(21, 10));
    creature(&mut w, at(19, 10));
    let trap = lay(&mut w, "arrow trap", HERE);
    assert!(detonate_trap(&mut w, trap, None));
    assert!(motes(&w, 1).is_empty());
}

/// A burst opens at its centre and rolls out over the open tiles in reach.
#[test]
fn a_burst_ripples_out_from_its_centre() {
    for center in [HERE, at(0, 0), at(MAP_WIDTH - 1, MAP_HEIGHT - 1)] {
        let mut w = stage(true, 1);
        hero(&mut w, at(40, 10));
        set_tile(&mut w, at(21, 11), TileType::Wall);
        assert!(set_off(&mut w, Source::Trap, center));
        let reach = models::constants::traps::TRICK_SHOT_RADIUS as u16;
        let open = open_within(&w, center, reach);
        assert_ripples_out(&motes(&w, 5), center, &open);
    }
}

/// Only the ULTIMATE TRICK SHOT leaves smoke hanging behind its flames.
#[test]
fn only_an_ultimate_burst_billows() {
    for (source, billows) in [(Source::Trap, false), (Source::Relic, true)] {
        let mut w = stage(true, 1);
        hero(&mut w, ELSEWHERE);
        assert!(set_off(&mut w, source, HERE));
        assert_eq!(!motes(&w, 3).is_empty(), billows, "{source:?}");
    }
}

/// Fire doubles a cube's reach: the last tile inside is caught and the next
/// one is not.
#[test]
fn a_scorched_cube_reaches_twice_as_far_and_no_farther() {
    let reach = 2 * models::constants::traps::TRICK_SHOT_RADIUS as u16;
    for (off, caught) in [(reach - 1, true), (reach, true), (reach + 1, false)] {
        let mut w = arena(1);
        hero(&mut w, ELSEWHERE);
        let beast = creature(&mut w, at(HERE.x + off, HERE.y));
        let cube = w.spawn((IceCube, HERE)).id();
        assert!(scorch_ice_cube(&mut w, cube, None));
        assert_eq!(hp(&w, beast) < 100, caught, "{off} tiles off");
    }
}

/// The tombstone is the player's: a monster a burst kills writes nothing on
/// it, and a player who is already dead keeps the cause they died of.
#[test]
fn a_burst_writes_an_epitaph_only_for_the_player_it_kills() {
    let mut w = arena(1);
    hero(&mut w, ELSEWHERE);
    let beast = creature(&mut w, HERE);
    w.get_mut::<Fighter>(beast).unwrap().hp = 1;
    assert!(set_off(&mut w, Source::Trap, HERE));
    assert!(w.get_entity(beast).is_none());
    assert_eq!(w.resource::<Ending>().cause, Ending::default().cause);

    let mut w = arena(1);
    let you = hero(&mut w, HERE);
    w.get_mut::<Fighter>(you).unwrap().hp = 0;
    let mut ending = w.resource_mut::<Ending>();
    ending.player_dead = true;
    ending.cause = "old age".into();
    assert!(set_off(&mut w, Source::Trap, HERE));
    assert_eq!(w.resource::<Ending>().cause, "old age");
}

/// Living jaws tear a leg the way iron ones do, and say so in other words.
#[test]
fn thrashing_costs_blood_whatever_has_your_leg() {
    use models::constants::traps::BEAR_TRAP_THRASH_DAMAGE;
    for jaws_are_alive in [false, true] {
        let (thrash, line) = match jaws_are_alive {
            true => (
                clamped_thrash as fn(&mut World, Entity),
                strings::clamped_thrash(),
            ),
            false => (bear_trap_thrash as _, strings::bear_trap_thrash()),
        };
        let mut w = arena(1);
        let you = hero(&mut w, HERE);
        thrash(&mut w, you);
        assert_eq!(hp(&w, you), 100 - BEAR_TRAP_THRASH_DAMAGE);
        assert_eq!(said(&w), [line]);
    }
}

#[test]
fn a_trap_takes_the_article_its_shown_name_needs() {
    for row in FIXTURE_TRAPS {
        assert_eq!(row.display_article(), article_for(row.display_name()));
    }
}

/// A tier's last floor still bites like the rest of it, and the next one is
/// the first of the tier below.
#[test]
fn a_damage_tier_ends_after_its_last_floor() {
    use models::constants::traps::TRAP_DAMAGE_TIER_LAST_DEPTH;
    for (tier, last) in (0..).zip(TRAP_DAMAGE_TIER_LAST_DEPTH) {
        assert_eq!(trap_damage_tier(last - 1), tier);
        assert_eq!(trap_damage_tier(last), tier);
        assert_eq!(trap_damage_tier(last + 1), tier + 1);
    }
}

/// Armour plus comes off the roll, and a roll it swallows whole does nothing:
/// the arrow drops where it fell.
#[test]
fn armour_that_matches_the_roll_turns_the_missile() {
    use models::constants::traps::*;
    let arrows = ARROW_DAMAGE_DICE + ARROW_DAMAGE_BONUS
        ..=ARROW_DAMAGE_DICE * ARROW_DAMAGE_SIDES + ARROW_DAMAGE_BONUS;
    let darts = DART_DAMAGE_DICE..=DART_DAMAGE_DICE * DART_DAMAGE_SIDES;
    for (name, rolls) in [("arrow trap", arrows), ("dart trap", darts)] {
        for plus in rolls.start() - 1..=rolls.end() + 1 {
            let mut wounds = HashSet::new();
            for seed in 0..60 {
                let mut w = arena(seed);
                let you = hero(&mut w, HERE);
                plated(&mut w, you, plus);
                let trap = lay(&mut w, name, HERE);
                spring_trap(&mut w, trap, you);
                let wound = 100 - hp(&w, you);
                let dropped = w.query::<&Item>().iter(&w).count() > 0;
                assert_eq!(dropped, wound == 0 && name == "arrow trap", "{name}");
                wounds.insert(wound);
            }
            let left = rolls.clone().map(|r| (r - plus).max(0)).collect();
            assert_eq!(wounds, left, "{name} against +{plus}");
        }
    }
}

/// A trap shot from afar works its effect on whoever its burst leaves alive,
/// and never on the dead.
#[test]
fn a_shot_trap_takes_hold_only_of_the_living() {
    use models::constants::traps::*;
    let most = TRICK_SHOT_DAMAGE_DICE * TRICK_SHOT_DAMAGE_SIDES;
    let mut left = HashSet::new();
    for health in 1..=most + 1 {
        for seed in 0..12 {
            let mut w = arena(seed);
            let you = hero(&mut w, HERE);
            w.get_mut::<Fighter>(you).unwrap().hp = health;
            let trap = lay(&mut w, "bear trap", HERE);
            assert!(detonate_trap(&mut w, trap, None));
            let alive = hp(&w, you) > 0;
            assert_eq!(player_held_by(&mut w, Grant::of::<Pinned>()), alive);
            assert_eq!(w.resource::<Ending>().player_dead, !alive);
            left.insert(hp(&w, you).signum());
        }
    }
    assert_eq!(left.len(), 3, "the hero never ended on exactly zero");
}

/// The last floor is the first one a trapdoor cannot leave.
#[test]
fn a_trapdoor_opens_on_every_floor_but_the_last() {
    for (past, opens) in [(-1, true), (0, false), (1, false)] {
        let (mut w, you) = crate::common::fresh_run(5);
        let last = w.resource::<Floors>().last;
        let depth = last.wrapping_add_signed(past);
        w.insert_resource(Depth { what: depth });
        trapdoor_effect(&mut w, you, true, true);
        assert_eq!(heard(&w, strings::trapdoor_yawns_open()), opens);
        assert_eq!(heard(&w, strings::trapdoor_grinds_shut()), !opens);
        assert_eq!(w.resource::<Depth>().what, depth + u8::from(opens));
    }
}

/// The surface counts as the first floor, which always has a trap to lay.
#[test]
fn every_depth_has_a_trap_to_lay() {
    let mut rng = ChaCha12Rng::seed_from_u64(1);
    for depth in [0, 1, 2] {
        assert!(TrapDef::pick(depth, &mut rng).min_depth <= depth.max(1));
    }
}
