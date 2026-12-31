//! What one look round the room does to each thing in it: who is drawn, who is
//! hidden, what is news, and which traps come to light.

use crate::common::arena::*;
use crate::common::fixtures::trap_row;
use bevy_ecs::prelude::*;
use bevy_ecs::schedule::Schedule;
use models::*;

/// The middle of a five-by-five lit room cut out of solid rock.
const HERE: Position = Position { x: 20, y: 10 };
/// Beside the player.
const NEAR: Position = Position { x: 21, y: 10 };
/// In the room, out of arm's reach.
const ACROSS: Position = Position { x: 22, y: 12 };
/// Straight down the room, out of arm's reach.
const BELOW: Position = Position { x: 20, y: 12 };
/// Buried in the rock.
const BEYOND: Position = Position { x: 40, y: 10 };

fn room() -> (World, Entity) {
    let mut w = arena(1);
    w.resource_mut::<Map>().tiles.fill(TileType::Wall);
    for x in 18..=22 {
        for y in 8..=12 {
            set_tile(&mut w, at(x, y), TileType::Room);
        }
    }
    let you = hero(&mut w, HERE);
    (w, you)
}

fn look(w: &mut World, you: Entity) {
    w.get_mut::<Viewshed>(you).unwrap().dirty = true;
    let mut s = Schedule::default();
    s.add_systems(visibility_system);
    s.run(w);
}

/// Every mix of the facts one look weighs up, against the rule stated plainly.
#[test]
fn a_look_draws_what_can_be_perceived_and_announces_only_news() {
    for case in 0..512u32 {
        let bit = |n: u32| case & (1 << n) > 0;
        let (is_mob, invisible, spotted) = (bit(0), bit(1), bit(2));
        let (in_room, second_sight, blind) = (bit(3), bit(4), bit(5));
        let (named, helper, stacked) = (bit(6), bit(7) && bit(0), bit(8) && !bit(0));
        if spotted && invisible && !is_mob {
            continue;
        }
        let (mut w, you) = room();
        if second_sight {
            w.entity_mut(you).insert(SeesInvisible);
        }
        if blind {
            w.entity_mut(you).insert(Blind);
        }
        let mut thing = w.spawn(if in_room { ACROSS } else { BEYOND });
        match is_mob {
            true => thing.insert(Mob {
                movement_type: MovementType::Static,
            }),
            false => thing.insert(Item),
        };
        if invisible {
            thing.insert((Invisible, Hidden));
        }
        if spotted {
            thing.insert(Spotted);
        }
        if named {
            thing.insert(Name {
                what: "gizmo".into(),
            });
        }
        if helper {
            thing.insert(Helper);
        }
        if stacked {
            thing.insert(Stack { count: 3 });
        }
        let thing = thing.id();

        look(&mut w, you);

        let perceived = in_room && !blind && (!invisible || second_sight);
        let found = perceived && !is_mob && invisible;
        let familiar = perceived && !found && !helper;
        if is_mob {
            assert_eq!(w.get::<Hidden>(thing).is_none(), perceived, "case {case}");
        }
        if !is_mob && invisible {
            assert_eq!(w.get::<Invisible>(thing).is_none(), found, "case {case}");
        }
        assert_eq!(
            w.get::<Spotted>(thing).is_some(),
            familiar || found,
            "case {case}"
        );
        let lines = said(&w);
        let news = familiar && !spotted;
        assert_eq!(
            lines.len(),
            usize::from(news || found),
            "case {case}: {lines:?}"
        );
        if found {
            assert_eq!(lines[0], strings::hidden_item_found());
        }
        if news {
            let what = if named { "gizmo" } else { "item" };
            assert!(lines[0].contains(what), "case {case}: {lines:?}");
            assert_eq!(lines[0].contains('3'), stacked, "case {case}: {lines:?}");
        }
    }
}

/// Things that read the same are one sighting with one total, and a creature
/// that has settled into a form is announced as the form.
#[test]
fn like_things_are_counted_together_and_a_form_hides_the_name() {
    let (mut w, you) = room();
    let gizmo = || Name {
        what: "gizmo".into(),
    };
    w.spawn((Item, NEAR, gizmo(), Stack { count: 4 }));
    w.spawn((Item, ACROSS, gizmo()));
    let changed = creature(&mut w, at(18, 8));
    w.entity_mut(changed).insert(Typhon);
    let form = chimeric_form(&w, changed).unwrap().name;

    look(&mut w, you);

    let lines = said(&w);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("5 gizmos")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains(form)), "{lines:?}");
}

/// Light, the ground underfoot and the eyes themselves each decide whether the
/// player sees the room or only what is in arm's reach.
#[test]
fn a_lit_room_is_seen_whole_and_anything_else_only_at_arms_length() {
    let grounds = [
        (TileType::Room, true),
        (TileType::Door, true),
        (TileType::Upstairs, true),
        (TileType::Downstairs, true),
        (TileType::Water, true),
        (TileType::Passage, false),
        (TileType::Wall, false),
    ];
    for (ground, opens_up) in grounds {
        for case in 0..4u32 {
            let (dark, blind) = (case & 1 > 0, case & 2 > 0);
            let (mut w, you) = room();
            set_tile(&mut w, HERE, ground);
            if blind {
                w.entity_mut(you).insert(Blind);
            }
            if dark {
                w.resource_mut::<Map>().dark.insert_range(..);
            }

            look(&mut w, you);

            let view = w.get::<Viewshed>(you).unwrap();
            let sees_room = opens_up && !dark && !blind;
            let label = format!("{ground:?} dark {dark} blind {blind}");
            assert_eq!(
                view.visible_tiles.contains(&(ACROSS.x, ACROSS.y)),
                sees_room,
                "{label}"
            );
            assert!(view.visible_tiles.contains(&(NEAR.x, NEAR.y)), "{label}");
            if !sees_room {
                assert_eq!(view.visible_tiles.len(), 9, "{label}");
            }
            for &(x, y) in &view.visible_tiles {
                assert!(view.revealed_tiles.contains(tile_index(x, y)), "{label}");
            }
            assert!(!view.dirty);
        }
    }
}

#[test]
fn a_view_from_the_corner_of_the_map_stops_at_the_edge() {
    for corner in [at(0, 0), at(MAP_WIDTH - 1, MAP_HEIGHT - 1)] {
        for blind in [true, false] {
            let (mut w, you) = room();
            *w.get_mut::<Position>(you).unwrap() = corner;
            w.get_mut::<Viewshed>(you).unwrap().revealed_tiles = Default::default();
            if blind {
                w.entity_mut(you).insert(Blind);
            }
            look(&mut w, you);
            let view = w.get::<Viewshed>(you).unwrap();
            assert_eq!(view.visible_tiles.len(), 4);
            assert_eq!(view.revealed_tiles.count_ones(..), 4);
        }
    }
}

#[test]
fn a_view_nothing_disturbed_is_left_alone() {
    let (mut w, you) = room();
    let mut s = Schedule::default();
    s.add_systems(visibility_system);
    s.run(&mut w);
    assert!(w.get::<Viewshed>(you).unwrap().visible_tiles.is_empty());
}

/// Each reveal style, at each distance, with and without second sight and
/// eyes, on a trap nobody has found and on one that is already known.
#[test]
fn a_trap_comes_to_light_by_its_own_rule_or_by_second_sight() {
    let styles = [
        TrapReveal::Sight,
        TrapReveal::Adjacent,
        TrapReveal::Triggered,
    ];
    for reveal in styles {
        for spot in [NEAR, ACROSS, BELOW, BEYOND] {
            for case in 0..8u32 {
                let (second_sight, blind, known) = (case & 1 > 0, case & 2 > 0, case & 4 > 0);
                let (mut w, you) = room();
                if second_sight {
                    w.entity_mut(you).insert(SeesInvisible);
                }
                if blind {
                    w.entity_mut(you).insert(Blind);
                }
                let row = trap_row("arrow trap").unwrap();
                if blind {
                    let old = TrapBundle::from_def(row, TrapReveal::Sight, at(18, 12));
                    let old = w.spawn(old).id();
                    w.get_mut::<Trap>(old).unwrap().revealed = true;
                }
                let trap = w.spawn(TrapBundle::from_def(row, reveal, spot)).id();
                w.get_mut::<Trap>(trap).unwrap().revealed = known;

                look(&mut w, you);

                let in_view = spot != BEYOND;
                let tripped = match reveal {
                    TrapReveal::Sight => in_view,
                    TrapReveal::Adjacent => spot == NEAR,
                    TrapReveal::Triggered => false,
                };
                let found = !known && !blind && (tripped || (second_sight && in_view));
                let label = format!("{reveal:?} at {spot:?} case {case}");
                assert_eq!(w.get::<Hidden>(trap).is_none(), found, "{label}");
                assert_eq!(
                    w.get::<Trap>(trap).unwrap().revealed,
                    found || known,
                    "{label}"
                );
                let line = strings::trap_spotted(row.display_article(), row.display_name());
                assert_eq!(heard(&w, &line), found, "{label}");
            }
        }
    }
}

/// A lit room is seen to its last corner, whatever its shape: every tile of it
/// and everything that touches one.
#[test]
fn a_lit_room_of_any_shape_is_seen_to_its_walls_and_no_farther() {
    let shapes: [Vec<Position>; 5] = [
        (0..49).map(|i| at(17 + i % 7, 7 + i / 7)).collect(),
        (6..=14).map(|y| at(20, y)).collect(),
        (16..=24).map(|x| at(x, 10)).collect(),
        (0..9).map(|i| at(16 + i, 6 + i)).collect(),
        (0..9).map(|i| at(16 + i, 14 - i)).collect(),
    ];
    for shape in shapes {
        let (mut w, you) = room();
        w.resource_mut::<Map>().tiles.fill(TileType::Wall);
        for &tile in &shape {
            set_tile(&mut w, tile, TileType::Room);
        }

        look(&mut w, you);

        let mut seen = w.get::<Viewshed>(you).unwrap().visible_tiles.clone();
        seen.sort_unstable();
        let touches = |x: u16, y: u16| {
            shape
                .iter()
                .any(|p| p.x.abs_diff(x) <= 1 && p.y.abs_diff(y) <= 1)
        };
        let expected: Vec<(u16, u16)> = (0..MAP_WIDTH)
            .flat_map(|x| (0..MAP_HEIGHT).map(move |y| (x, y)))
            .filter(|&(x, y)| touches(x, y))
            .collect();
        assert_eq!(seen, expected);
    }
}

/// Memory too short for the map grows to hold it, and memory that already does
/// is kept, spare room and all.
#[test]
fn a_look_widens_only_a_memory_too_short_for_the_map() {
    for length in [MAP_TILE_COUNT - 1, MAP_TILE_COUNT, MAP_TILE_COUNT + 1] {
        let (mut w, you) = room();
        w.get_mut::<Viewshed>(you).unwrap().revealed_tiles =
            fixedbitset::FixedBitSet::with_capacity(length);
        look(&mut w, you);
        let memory = &w.get::<Viewshed>(you).unwrap().revealed_tiles;
        assert_eq!(memory.len(), length.max(MAP_TILE_COUNT));
        assert!(memory.contains(tile_index(HERE.x, HERE.y)));
    }
}

/// A sighting counts like things up to the most one count can say.
#[test]
fn a_sighting_counts_no_higher_than_a_count_goes() {
    let most = u32::from(u8::MAX);
    for total in [most - 1, most, most + 1] {
        let (mut w, you) = room();
        for (spot, count) in [(NEAR, total - 100), (ACROSS, 100)] {
            let what = "gizmo".into();
            let count = count as u8;
            w.spawn((Item, spot, Name { what }, Stack { count }));
        }
        look(&mut w, you);
        let told = format!("{} gizmos", total.min(most));
        assert!(said(&w)[0].contains(&told), "{:?}", said(&w));
    }
}
