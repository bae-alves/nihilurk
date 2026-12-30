//! A monster acts on what the player can see *now*, not on the view left over
//! from before the player's last step. `visibility_system` refreshes the
//! player's `Viewshed` at the end of the turn, after `ai` has run, so a mob
//! that read it would still see a player who had just walked out of its room.

use crate::common;

use bevy_ecs::prelude::*;
use fixedbitset::FixedBitSet;
use models::*;

const ROOM_DRAGON: Position = Position { x: 12, y: 7 };
const ROOM_EDGE: Position = Position { x: 15, y: 7 };
const DOOR: Position = Position { x: 16, y: 7 };
const PASSAGE_MOUTH: Position = Position { x: 17, y: 7 };

/// One lit room (x 5..=15, y 5..=10), a door on its east wall and a passage
/// running east from it. Everything else is rock.
fn room_and_passage() -> Map {
    let mut tiles = vec![TileType::Wall; MAP_TILE_COUNT];
    for y in 5..=10 {
        for x in 5..=15 {
            tiles[tile_index(x, y)] = TileType::Room;
        }
    }
    tiles[tile_index(DOOR.x, DOOR.y)] = TileType::Door;
    for x in 17..=22 {
        tiles[tile_index(x, DOOR.y)] = TileType::Passage;
    }
    Map {
        tiles,
        dark: FixedBitSet::with_capacity(MAP_TILE_COUNT),
        special: vec![None; MAP_TILE_COUNT],
        level: None,
    }
}

/// The dragon's Ma after one monster round, with the player standing at
/// `player_at` and holding the view they had from `seen_from`.
fn dragon_ma_after_a_round(player_at: Position, seen_from: Position) -> (u8, u8) {
    let (mut w, player) = common::fresh_run(1);
    let mobs: Vec<Entity> = w.query_filtered::<Entity, With<Mob>>().iter(&w).collect();
    for mob in mobs {
        w.despawn(mob);
    }
    let map = room_and_passage();
    let view: Vec<(u16, u16)> = visible_from_for_tests(&map, seen_from);
    w.insert_resource(map);
    *w.get_mut::<Position>(player).unwrap() = player_at;
    w.get_mut::<Viewshed>(player).unwrap().visible_tiles = view;
    w.get_mut::<Fighter>(player).unwrap().hp = 1000;
    w.get_mut::<Fighter>(player).unwrap().max_hp = 1000;

    let def = BESTIARY.iter().find(|d| d.name == "dragon").unwrap();
    let dragon = spawn_monster(&mut w, def, ROOM_DRAGON);
    w.get_mut::<Speed>(dragon).unwrap().energy = Speed::COST;
    let before = w.get::<Magic>(dragon).unwrap().points;
    ai(&mut w);
    (before, w.get::<Magic>(dragon).unwrap().points)
}

/// The tiles a sighted player standing at `at` sees on `map`.
fn visible_from_for_tests(map: &Map, at: Position) -> Vec<(u16, u16)> {
    let mut w = World::new();
    w.insert_resource(map.clone());
    w.init_resource::<GameLog>();
    let p = w
        .spawn((
            Player,
            at,
            Viewshed {
                visible_tiles: Vec::new(),
                revealed_tiles: FixedBitSet::with_capacity(MAP_TILE_COUNT),
                range: 8,
                dirty: true,
            },
        ))
        .id();
    let mut schedule = bevy_ecs::schedule::Schedule::default();
    schedule.add_systems(visibility_system);
    schedule.run(&mut w);
    w.get::<Viewshed>(p).unwrap().visible_tiles.clone()
}

#[test]
fn a_dragon_in_the_players_view_breathes_on_them() {
    let (before, after) = dragon_ma_after_a_round(ROOM_EDGE, ROOM_EDGE);
    assert!(after < before, "the dragon should have paid for a Fireball");
}

#[test]
fn a_dragon_the_player_just_walked_away_from_holds_its_fire() {
    let (before, after) = dragon_ma_after_a_round(PASSAGE_MOUTH, DOOR);
    assert_eq!(
        after, before,
        "from the doorway the player saw the room and this tile; one step on, they see only the passage"
    );
}
