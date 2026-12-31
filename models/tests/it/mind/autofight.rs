//! `Tab`'s target selection and reach: which foe it picks, when a wall or a
//! blocking mob denies a clear shot, and that it walks onto an adjacent
//! target rather than shooting one it could just as well step up to.

use std::collections::VecDeque;

use bevy_ecs::prelude::*;
use bevy_ecs::schedule::Schedule;
use models::*;

/// Eight-way neighbour offsets, matching the player's moves and the pathfinder.
const DIRS: [(i32, i32); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// A world with a generated first floor and every monster / floor item removed,
/// so the test controls exactly what is on the map. Visibility is resolved once.
fn fresh_floor(seed: u64) -> (World, Entity) {
    let mut w = World::new();
    w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
    w.insert_resource(RngSeed(seed));
    w.init_resource::<GameLog>();
    w.init_resource::<Ending>();
    w.insert_resource(PlayerName {
        what: "TESTER".into(),
    });
    initialize_world(&mut w);

    let clutter: Vec<Entity> = w
        .iter_entities()
        .filter(|e| !e.contains::<Player>() && (e.contains::<Mob>() || e.contains::<Item>()))
        .map(|e| e.id())
        .collect();
    for e in clutter {
        w.despawn(e);
    }

    let player = w.query_filtered::<Entity, With<Player>>().single(&w);
    resolve_visibility(&mut w);
    (w, player)
}

fn resolve_visibility(w: &mut World) {
    let mut schedule = Schedule::default();
    schedule.add_systems(visibility_system);
    schedule.run(w);
}

fn player_xy(w: &mut World, player: Entity) -> (u16, u16) {
    let p = w.get::<Position>(player).unwrap();
    (p.x, p.y)
}

/// Spawn a bare hostile at `(x, y)` with the given HP. No `Hidden`, so it counts
/// as "in sight" until the visibility system says otherwise.
fn spawn_enemy(w: &mut World, x: u16, y: u16, hp: i32) -> Entity {
    w.spawn((
        Name {
            what: "dummy".into(),
        },
        Mob {
            movement_type: MovementType::Static,
        },
        Position { x, y },
        Fighter {
            hp,
            max_hp: hp,
            armor: 0,
            power: 1,
            max_power: 1,
            armor_bonus: 0,
            power_bonus: 0,
        },
        Faction::Monster,
        Blood,
    ))
    .id()
}

fn set_player_hp(w: &mut World, player: Entity, hp: i32) {
    w.get_mut::<Fighter>(player).unwrap().hp = hp;
}

#[test]
fn player_too_injured_matches_the_quarter_hp_rule() {
    let (mut w, player) = fresh_floor(2112);
    let max = w.get::<Fighter>(player).unwrap().max_hp;

    set_player_hp(&mut w, player, max);
    assert!(!player_too_injured(&mut w), "full HP is fine");

    set_player_hp(&mut w, player, max / 4 + 1);
    assert!(!player_too_injured(&mut w), "just above a quarter is fine");

    set_player_hp(&mut w, player, max / 4);
    assert!(
        player_too_injured(&mut w),
        "exactly a quarter is too injured"
    );

    set_player_hp(&mut w, player, 1);
    assert!(player_too_injured(&mut w), "one HP is too injured");
}

#[test]
fn an_adjacent_foe_is_finished_before_chasing_a_weaker_distant_one() {
    let (mut w, player) = fresh_floor(2112);
    let (px, py) = player_xy(&mut w, player);

    let adjacent = spawn_enemy(&mut w, px + 1, py, 8);
    spawn_enemy(&mut w, px + 3, py, 1);

    assert_eq!(
        auto_fight_target(&mut w),
        Some(adjacent),
        "should not turn its back on an adjacent enemy"
    );
}

/// A bare corridor, x 0..=6 at y = 5, walled everywhere else — same shape
/// `autoexplore.rs`'s trap tests use, so a wall or another mob can be placed
/// exactly where wanted.
fn corridor_world(seed: u64) -> (World, Entity) {
    let mut w = World::new();
    w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
    w.insert_resource(RngSeed(seed));
    w.init_resource::<GameLog>();
    w.init_resource::<Ending>();
    w.insert_resource(PlayerName {
        what: "TESTER".into(),
    });
    initialize_world(&mut w);

    let clutter: Vec<Entity> = w
        .iter_entities()
        .filter(|e| !e.contains::<Player>() && (e.contains::<Mob>() || e.contains::<Item>()))
        .map(|e| e.id())
        .collect();
    for e in clutter {
        w.despawn(e);
    }

    {
        let mut map = w.resource_mut::<Map>();
        for t in map.tiles.iter_mut() {
            *t = TileType::Wall;
        }
        for x in 0..=6u16 {
            map.tiles[tile_index(x, 5)] = TileType::Passage;
        }
    }

    let player = w.query_filtered::<Entity, With<Player>>().single(&w);
    {
        let mut p = w.get_mut::<Position>(player).unwrap();
        p.x = 0;
        p.y = 5;
    }
    (w, player)
}

#[test]
fn has_clear_shot_is_false_when_a_wall_stands_between() {
    let (mut w, _player) = corridor_world(2112);
    let target = spawn_enemy(&mut w, 5, 5, 3);
    w.resource_mut::<Map>().tiles[tile_index(3, 5)] = TileType::Wall;
    assert!(!has_clear_shot(&mut w, target));
}

#[test]
fn has_clear_shot_is_false_when_another_mob_blocks_the_line() {
    let (mut w, _player) = corridor_world(2112);
    let target = spawn_enemy(&mut w, 5, 5, 3);
    spawn_enemy(&mut w, 3, 5, 3);
    assert!(!has_clear_shot(&mut w, target));
}

#[test]
fn tab_closes_on_and_kills_a_distant_foe() {
    for seed in [1u64, 7, 42, 2112, 55555] {
        let (mut w, player) = fresh_floor(seed);

        {
            let mut vs = w.get_mut::<Viewshed>(player).unwrap();
            for i in 0..MAP_TILE_COUNT {
                vs.revealed_tiles.insert(i);
            }
        }

        let start = player_xy(&mut w, player);
        let spot = far_reachable_tile(&mut w, start, 5)
            .unwrap_or_else(|| panic!("seed {seed}: nowhere to put a foe"));
        let foe = spawn_enemy(&mut w, spot.0, spot.1, 1);
        w.get_mut::<Viewshed>(player).unwrap().dirty = true;
        resolve_visibility(&mut w);

        let mut steps = 0;
        while let Some(target) = auto_fight_target(&mut w) {
            assert_eq!(target, foe, "seed {seed}: only one foe exists");

            let (dx, dy) = fight_step(&mut w, target)
                .unwrap_or_else(|| panic!("seed {seed}: lost the path to the foe"));
            assert!(
                dx.abs() <= 1 && dy.abs() <= 1 && (dx != 0 || dy != 0),
                "seed {seed}: bad step"
            );

            let (px, py) = player_xy(&mut w, player);
            let (nx, ny) = ((px as i16 + dx) as u16, (py as i16 + dy) as u16);
            let foe_pos = *w.get::<Position>(foe).unwrap();

            if (nx, ny) == (foe_pos.x, foe_pos.y) {
                resolve_attack(&mut w, player, foe);
            } else {
                assert!(
                    !w.resource::<Map>().blocks(nx, ny),
                    "seed {seed}: stepped into a wall"
                );
                let mut pos = w.get_mut::<Position>(player).unwrap();
                pos.x = nx;
                pos.y = ny;
                w.get_mut::<Viewshed>(player).unwrap().dirty = true;
                resolve_visibility(&mut w);
            }

            steps += 1;
            assert!(steps < 500, "seed {seed}: auto-fight never reached the foe");
        }

        assert!(
            w.get_entity(foe).is_none(),
            "seed {seed}: the foe should be dead"
        );
        assert!(steps > 0, "seed {seed}: made no moves");
    }
}

/// BFS over walkable tiles from `start`; returns the first tile found at path
/// distance `>= min_dist`, or the farthest tile if none is that far.
fn far_reachable_tile(w: &mut World, start: (u16, u16), min_dist: u32) -> Option<(u16, u16)> {
    let map = w.resource::<Map>().clone();
    let mut seen = vec![start];
    let mut queue = VecDeque::new();
    queue.push_back((start, 0u32));
    let mut farthest = None;
    while let Some(((cx, cy), d)) = queue.pop_front() {
        if (cx, cy) != start {
            farthest = Some((cx, cy));
            if d >= min_dist {
                return Some((cx, cy));
            }
        }
        for (dx, dy) in DIRS {
            let nx = cx as i32 + dx;
            let ny = cy as i32 + dy;
            if nx < 0 || ny < 0 || nx >= MAP_WIDTH as i32 || ny >= MAP_HEIGHT as i32 {
                continue;
            }
            let (nx, ny) = (nx as u16, ny as u16);
            if map.blocks(nx, ny) || seen.contains(&(nx, ny)) {
                continue;
            }
            seen.push((nx, ny));
            queue.push_back(((nx, ny), d + 1));
        }
    }
    farthest
}

/// Where the foe stands against you decides the step: a strike when it is in
/// reach, a hop toward it when it is not, nothing when no way is open.
#[test]
fn a_fight_step_strikes_closes_or_gives_up() {
    use crate::common::arena;
    let you_at = arena::at(20, 10);
    for (dx, dy) in DIRS {
        for distance in 1..=3 {
            for hemmed_in in [true, false] {
                let mut w = arena::arena(1);
                let you = arena::hero(&mut w, you_at);
                w.get_mut::<Viewshed>(you)
                    .unwrap()
                    .revealed_tiles
                    .insert_range(..);
                let foe = spawn_enemy(
                    &mut w,
                    (20 + dx * distance) as u16,
                    (10 + dy * distance) as u16,
                    5,
                );
                if hemmed_in {
                    for (bx, by) in DIRS.into_iter().filter(|&d| distance > 1 || d != (dx, dy)) {
                        spawn_enemy(&mut w, (20 + bx) as u16, (10 + by) as u16, 5);
                    }
                }

                let step = fight_step(&mut w, foe);

                match (distance, hemmed_in) {
                    (1, _) => assert_eq!(step, Some((dx as i16, dy as i16))),
                    (_, true) => assert_eq!(step, None),
                    (_, false) => {
                        let (sx, sy) = step.expect("open floor has a way");
                        let left = (dx * distance - i32::from(sx))
                            .abs()
                            .max((dy * distance - i32::from(sy)).abs());
                        assert_eq!(left, distance - 1, "the step did not close in");
                    }
                }
            }
        }
    }
}

/// Down a corridor one tile wide the only way in is straight ahead.
#[test]
fn a_foe_down_a_shaft_is_reached_head_on() {
    use crate::common::arena;
    let mut w = arena::arena(1);
    w.resource_mut::<Map>().tiles.fill(TileType::Wall);
    for y in 5..=10 {
        arena::set_tile(&mut w, arena::at(20, y), TileType::Passage);
    }
    let you = arena::hero(&mut w, arena::at(20, 10));
    w.get_mut::<Viewshed>(you)
        .unwrap()
        .revealed_tiles
        .insert_range(..);
    let foe = spawn_enemy(&mut w, 20, 5, 5);
    assert_eq!(fight_step(&mut w, foe), Some((0, -1)));
}

/// A shot needs somebody to loose it, something to hit, and nothing between.
#[test]
fn a_shot_is_clear_from_a_shooter_to_a_placed_target() {
    use crate::common::arena;
    for (dx, dy) in DIRS {
        for distance in 1..=3 {
            let mut w = arena::arena(1);
            let foe = spawn_enemy(
                &mut w,
                (20 + dx * distance) as u16,
                (10 + dy * distance) as u16,
                5,
            );
            assert!(!has_clear_shot(&mut w, foe), "nobody is there to shoot");
            arena::hero(&mut w, arena::at(20, 10));
            assert!(has_clear_shot(&mut w, foe));
            w.entity_mut(foe).remove::<Position>();
            assert!(!has_clear_shot(&mut w, foe));
        }
    }
}

/// In reach means one tile off on both axes. A nearly dead foe two tiles off
/// never draws you away from a healthy one beside you, on any side.
#[test]
fn only_a_foe_within_one_tile_counts_as_beside_you() {
    use crate::common::arena;
    for (dx, dy) in DIRS {
        for (fx, fy) in DIRS {
            let mut w = arena::arena(1);
            arena::hero(&mut w, arena::at(20, 10));
            let beside = spawn_enemy(&mut w, (20 + dx) as u16, (10 + dy) as u16, 9);
            spawn_enemy(&mut w, (20 + 2 * fx) as u16, (10 + 2 * fy) as u16, 1);
            assert_eq!(auto_fight_target(&mut w), Some(beside));
        }
    }
}

/// Steps from every tile of the arena to the nearest one beside `foe`, walking
/// around walls. `None` where no way leads.
fn walks_to(map: &Map, foe: (u16, u16)) -> Vec<Option<u32>> {
    let near = |x: u16, y: u16| x.abs_diff(foe.0) <= 1 && y.abs_diff(foe.1) <= 1;
    let mut walks = vec![None; MAP_TILE_COUNT];
    let mut queue = VecDeque::new();
    for y in 0..MAP_HEIGHT {
        for x in 0..MAP_WIDTH {
            if near(x, y) && !map.blocks(x, y) {
                walks[tile_index(x, y)] = Some(0);
                queue.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = queue.pop_front() {
        let so_far = walks[tile_index(x, y)].unwrap();
        for (dx, dy) in DIRS {
            let (nx, ny) = (i32::from(x) + dx, i32::from(y) + dy);
            if !(0..i32::from(MAP_WIDTH)).contains(&nx) || !(0..i32::from(MAP_HEIGHT)).contains(&ny)
            {
                continue;
            }
            let (nx, ny) = (nx as u16, ny as u16);
            if map.blocks(nx, ny) || walks[tile_index(nx, ny)].is_some() {
                continue;
            }
            walks[tile_index(nx, ny)] = Some(so_far + 1);
            queue.push_back((nx, ny));
        }
    }
    walks
}

/// In any maze, each step brings you one tile nearer to striking, by the
/// shortest way round. With no way round there is no step.
#[test]
fn a_fight_step_always_shortens_the_walk() {
    use crate::common::arena;
    use rand::Rng;
    let (you_at, foe_at) = (arena::at(6, 6), arena::at(10, 8));
    let (mut open, mut shut) = (0, 0);
    for seed in 0..600 {
        let mut dice = ChaCha12Rng::seed_from_u64(seed);
        let mut w = arena::arena(1);
        w.resource_mut::<Map>().tiles.fill(TileType::Wall);
        for x in 1..=14 {
            for y in 1..=12 {
                if dice.gen_bool(0.4) {
                    arena::set_tile(&mut w, arena::at(x, y), TileType::Room);
                }
            }
        }
        arena::set_tile(&mut w, you_at, TileType::Room);
        arena::set_tile(&mut w, foe_at, TileType::Room);
        let you = arena::hero(&mut w, you_at);
        w.get_mut::<Viewshed>(you)
            .unwrap()
            .revealed_tiles
            .insert_range(..);
        let foe = spawn_enemy(&mut w, foe_at.x, foe_at.y, 5);
        let walks = walks_to(w.resource::<Map>(), (foe_at.x, foe_at.y));

        let step = fight_step(&mut w, foe);

        let Some(before) = walks[tile_index(you_at.x, you_at.y)] else {
            assert_eq!(step, None, "seed {seed}");
            shut += 1;
            continue;
        };
        let (dx, dy) = step.expect("a way leads there");
        let to = tile_index(
            you_at.x.wrapping_add_signed(dx),
            you_at.y.wrapping_add_signed(dy),
        );
        assert_eq!(walks[to], Some(before - 1), "seed {seed}");
        open += 1;
    }
    assert!(open > 50 && shut > 50, "{open} open, {shut} shut");
}

/// Two ways in, one a step longer. The nearest tile beside the foe settles it,
/// be it level with the foe or right above or below it.
#[test]
fn a_fight_step_takes_the_shorter_of_two_ways() {
    use crate::common::arena;
    let mazes = [
        ["###@###", "##.#.##", "#.###.#", "#.#T.##", "##.####"],
        ["###..T#", "##.##.#", "##.#.##", "##@.###", "#######"],
    ];
    for maze in mazes {
        let mut w = arena::arena(1);
        w.resource_mut::<Map>().tiles.fill(TileType::Wall);
        let (mut you, mut foe) = (None, None);
        for (y, row) in (5u16..).zip(maze) {
            for (x, tile) in (5u16..).zip(row.chars()) {
                if tile != '#' {
                    arena::set_tile(&mut w, arena::at(x, y), TileType::Room);
                }
                match tile {
                    '@' => you = Some(arena::hero(&mut w, arena::at(x, y))),
                    'T' => foe = Some(spawn_enemy(&mut w, x, y, 5)),
                    _ => {}
                }
            }
        }
        let (you, foe) = (you.unwrap(), foe.unwrap());
        w.get_mut::<Viewshed>(you)
            .unwrap()
            .revealed_tiles
            .insert_range(..);
        let (from, goal) = (arena::pos(&w, you), arena::pos(&w, foe));
        let walks = walks_to(w.resource::<Map>(), (goal.x, goal.y));

        let (dx, dy) = fight_step(&mut w, foe).unwrap();

        let to = tile_index(
            from.x.wrapping_add_signed(dx),
            from.y.wrapping_add_signed(dy),
        );
        let before = walks[tile_index(from.x, from.y)].unwrap();
        assert_eq!(walks[to], Some(before - 1), "{maze:#?}");
    }
}

/// The cutoff itself is too injured, and one hit point's worth over it is not.
#[test]
fn auto_fight_stops_at_its_share_of_full_health() {
    use crate::common::arena;
    use models::constants::travel::AUTO_FIGHT_MIN_HP_DIVISOR;
    let mut w = arena::arena(1);
    let you = arena::hero(&mut w, arena::at(20, 10));
    let share = 5;
    for (spare, too_injured) in [(1, true), (0, true), (-1, false)] {
        let mut f = w.get_mut::<Fighter>(you).unwrap();
        f.hp = share;
        f.max_hp = share * AUTO_FIGHT_MIN_HP_DIVISOR + spare;
        assert_eq!(player_too_injured(&mut w), too_injured, "{spare:+}");
    }
}

/// The last row and the last column are floor like any other.
#[test]
fn a_fight_step_follows_the_edge_of_the_map() {
    use crate::common::arena;
    let (right, bottom) = (MAP_WIDTH - 1, MAP_HEIGHT - 1);
    for (from, foe, step) in [
        ((right, 5), (right, 9), (0, 1)),
        ((5, bottom), (9, bottom), (1, 0)),
    ] {
        let mut w = arena::arena(1);
        w.resource_mut::<Map>().tiles.fill(TileType::Wall);
        for n in 5..=9 {
            let along = if from.0 == right {
                (right, n)
            } else {
                (n, bottom)
            };
            arena::set_tile(&mut w, arena::at(along.0, along.1), TileType::Room);
        }
        let you = arena::hero(&mut w, arena::at(from.0, from.1));
        w.get_mut::<Viewshed>(you)
            .unwrap()
            .revealed_tiles
            .insert_range(..);
        let foe = spawn_enemy(&mut w, foe.0, foe.1, 5);
        assert_eq!(fight_step(&mut w, foe), Some(step));
    }
}
