//! A kicked cube's whole flight: whom it homes on, where a wall stops it, and
//! what shows when it breaks.

use crate::common::arena::*;
use bevy_ecs::prelude::*;
use models::*;

const YOU: Position = Position { x: 20, y: 10 };

fn cube(w: &mut World, pos: Position) -> Entity {
    w.spawn((IceCube, pos)).id()
}

/// The tiles the flying cube was drawn on, in flight order.
fn flight(w: &World) -> Vec<(u16, u16)> {
    let mut tiles: Vec<(u16, u16)> = w
        .resource::<Particles>()
        .live
        .iter()
        .filter(|m| m.frames.iter().any(|f| f.0 == '#'))
        .map(|m| (m.x, m.y))
        .collect();
    tiles.dedup();
    tiles
}

#[test]
fn a_kicked_cube_slams_the_foe_in_sight() {
    for effects in [true, false] {
        for foe_health in [100, 1] {
            for watched in [true, false] {
                let mut w = arena(1);
                if effects {
                    w = with_effects(w);
                }
                let you = hero(&mut w, YOU);
                let foe_at = at(25, 10);
                let foe = creature(&mut w, foe_at);
                w.get_mut::<Fighter>(foe).unwrap().hp = foe_health;
                let ice = cube(&mut w, at(21, 10));
                match watched {
                    true => sees(&mut w, &[foe_at]),
                    false => {
                        w.entity_mut(foe).insert(Hidden);
                    }
                }

                assert!(kick_ice_cube(&mut w, you, ice));

                assert!(w.get_entity(ice).is_none());
                assert!(heard(&w, strings::ice_cube_shatters()));
                if !watched {
                    assert_eq!(hp(&w, foe), foe_health, "an unseen foe was homed on");
                } else if foe_health == 1 {
                    assert!(w.get_entity(foe).is_none(), "the frail foe lived");
                } else {
                    assert!(hp(&w, foe) < foe_health);
                }
            }
        }
    }
}

#[test]
fn a_cube_with_no_tile_cannot_be_kicked() {
    let mut w = arena(1);
    let you = hero(&mut w, YOU);
    let ice = w.spawn(IceCube).id();
    assert!(!kick_ice_cube(&mut w, you, ice));
    assert!(w.get_entity(ice).is_some());
}

/// With nobody to home on, the cube flies straight the way it was kicked and
/// breaks against the first wall or the edge of the map, on every heading.
#[test]
fn a_stray_cube_breaks_where_a_wall_or_the_edge_stops_it() {
    for dx in -1i32..=1 {
        for dy in -1i32..=1 {
            if (dx, dy) == (0, 0) {
                continue;
            }
            for free in 0..4u16 {
                for by_edge in [true, false] {
                    let mut w = with_effects(arena(u64::from(free)));
                    let from = match by_edge {
                        true => at(edge(dx, free, MAP_WIDTH), edge(dy, free, MAP_HEIGHT)),
                        false => YOU,
                    };
                    let step = |n: i32| {
                        at(
                            (from.x as i32 + dx * n) as u16,
                            (from.y as i32 + dy * n) as u16,
                        )
                    };
                    if !by_edge {
                        set_tile(&mut w, step(i32::from(free) + 1), TileType::Wall);
                    }
                    let you = hero(&mut w, step(-1));
                    let ice = cube(&mut w, from);

                    assert!(kick_ice_cube(&mut w, you, ice));

                    let crossed: Vec<(u16, u16)> = (1..=i32::from(free))
                        .map(|n| (step(n).x, step(n).y))
                        .collect();
                    assert_eq!(flight(&w), crossed, "heading {dx},{dy}");
                }
            }
        }
    }
}

/// Its flight runs out even where nothing stands in the way.
#[test]
fn a_stray_cube_does_not_fly_forever() {
    use models::constants::ice::FLIGHT_RANGE;
    let mut w = with_effects(arena(1));
    let you = hero(&mut w, at(4, 10));
    let ice = cube(&mut w, at(5, 10));
    assert!(kick_ice_cube(&mut w, you, ice));
    let crossed: Vec<(u16, u16)> = (1..=FLIGHT_RANGE as u16).map(|n| (5 + n, 10)).collect();
    assert_eq!(flight(&w), crossed);
}

/// The coordinate `free` tiles short of the edge that `heading` runs at.
fn edge(heading: i32, free: u16, size: u16) -> u16 {
    match heading {
        -1 => free,
        1 => size - 1 - free,
        _ => size / 2,
    }
}

/// A cube breaks the same however much of the scene there is to draw it with.
#[test]
fn a_cube_breaks_with_or_without_anyone_to_draw_it() {
    for (dice, motes) in [(true, true), (true, false), (false, true), (false, false)] {
        for seen in [true, false] {
            for walls in 0..4 {
                let mut w = arena(7);
                if dice {
                    w.insert_resource(FxRng::new(3));
                }
                if motes {
                    w.init_resource::<Particles>();
                }
                w.init_resource::<Shake>();
                let spot = if walls == 3 { at(0, 0) } else { YOU };
                if walls == 1 {
                    w.resource_mut::<Map>().tiles.fill(TileType::Wall);
                }
                if walls == 2 {
                    set_tile(&mut w, at(19, 9), TileType::Wall);
                    set_tile(&mut w, at(21, 11), TileType::Wall);
                }
                hero(&mut w, at(60, 18));
                if seen {
                    sees(&mut w, &[spot]);
                }
                let ice = cube(&mut w, spot);

                assert!(detonate_ice_cube(&mut w, ice, None));

                assert!(heard(&w, strings::ice_cube_shatters()));
                assert!(w.get_entity(ice).is_none());
            }
        }
    }
}

/// What dies of cold with a tile leaves a cube there; with none, it leaves
/// nothing.
#[test]
fn a_cold_death_leaves_a_cube_only_where_there_was_a_body() {
    for effects in [true, false] {
        for placed in [true, false] {
            let mut w = arena(1);
            if effects {
                w = with_effects(w);
            }
            hero(&mut w, YOU);
            let beast = creature(&mut w, at(30, 10));
            w.get_mut::<Fighter>(beast).unwrap().hp = 0;
            w.entity_mut(beast).insert(ColdSlain);
            if !placed {
                w.entity_mut(beast).remove::<Position>();
            }

            reaper_system(&mut w);

            let cubes: Vec<Position> = w
                .query_filtered::<&Position, With<IceCube>>()
                .iter(&w)
                .copied()
                .collect();
            let expected = if placed { vec![at(30, 10)] } else { vec![] };
            assert_eq!(cubes, expected);
        }
    }
}

/// Kicks a cube straight into a wall, so it breaks where it stood, and hands
/// back what flew out of it: each bone's path, and the glyph it was drawn as.
fn break_on_the_spot(w: &mut World, spot: Position) -> Vec<(Vec<Position>, char)> {
    set_tile(w, at(spot.x + 1, spot.y), TileType::Wall);
    let you = hero(w, at(spot.x - 1, spot.y));
    let ice = cube(w, spot);
    assert!(kick_ice_cube(w, you, ice));
    let mut bones: Vec<(Vec<Position>, char)> = Vec::new();
    for m in &w.resource::<Particles>().live {
        if m.frames.len() != 2 {
            continue;
        }
        if m.delay_ms == 0.0 {
            bones.push((Vec::new(), m.frames[0].0));
        }
        bones.last_mut().unwrap().0.push(at(m.x, m.y));
    }
    bones
}

/// The cold comes out over every open tile round the cube and through no wall.
#[test]
fn a_broken_cube_breathes_cold_outward_over_open_floor() {
    use models::constants::ice::VAPOR_RADIUS;
    let mut w = with_effects(arena(1));
    set_tile(&mut w, at(19, 9), TileType::Wall);
    break_on_the_spot(&mut w, YOU);
    let open = open_within(&w, YOU, VAPOR_RADIUS as u16);
    assert_ripples_out(&motes(&w, 5), YOU, &open);
}

/// Bones fly straight out, tile by tile, on every heading, and the first wall
/// stops them.
#[test]
fn a_broken_cube_throws_its_bones_straight_out_on_every_side() {
    use models::constants::ice::BONE_SHARDS;
    let spot = at(20, 10);
    let mut headings = std::collections::HashSet::new();
    for seed in 0..12 {
        let mut w = with_effects(arena(1));
        w.insert_resource(FxRng::new(seed));
        let bones = break_on_the_spot(&mut w, spot);
        assert_eq!(bones.len(), BONE_SHARDS);
        for (path, _) in &bones {
            let step = |a: Position, b: Position| {
                (
                    i32::from(b.x) - i32::from(a.x),
                    i32::from(b.y) - i32::from(a.y),
                )
            };
            let heading = step(spot, path[0]);
            assert!(heading != (0, 0) && heading.0.abs() <= 1 && heading.1.abs() <= 1);
            assert!(path.windows(2).all(|p| step(p[0], p[1]) == heading));
            let map = w.resource::<Map>();
            let flown = &path[..path.len() - 1];
            assert!(
                flown.iter().all(|p| !map.blocks(p.x, p.y)),
                "through a wall"
            );
            headings.insert(heading);
        }
        assert!(
            bones.windows(2).all(|b| b[0].1 != b[1].1),
            "two alike in a row"
        );
    }
    assert_eq!(headings.len(), 8, "{headings:?}");
}

/// A kick kills exactly when it leaves no hit points.
#[test]
fn a_kicked_cube_kills_at_zero_and_not_before() {
    let kick = |seed: u64, health: i32| {
        let mut w = arena(seed);
        let you = hero(&mut w, YOU);
        let foe_at = at(25, 10);
        let foe = creature(&mut w, foe_at);
        w.get_mut::<Fighter>(foe).unwrap().hp = health;
        let ice = cube(&mut w, at(21, 10));
        sees(&mut w, &[foe_at]);
        assert!(kick_ice_cube(&mut w, you, ice));
        w.get::<Fighter>(foe).map(|f| f.hp)
    };
    for seed in 0..8 {
        let bite = 100 - kick(seed, 100).unwrap();
        assert_eq!(kick(seed, bite - 1), None);
        assert_eq!(kick(seed, bite), None);
        assert_eq!(kick(seed, bite + 1), Some(1));
    }
}
