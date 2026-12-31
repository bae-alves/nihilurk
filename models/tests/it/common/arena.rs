//! An empty, open floor and the few bodies a test puts on it by hand: no
//! generated map, no scattered loot, nothing drawn from a content table.

use super::monster::plain_monster;
use bevy_ecs::prelude::*;
use fixedbitset::FixedBitSet;
use models::*;

/// Every tile open and lit, and every resource a rule under test reads.
/// Motes and the cosmetic dice are left out; [`with_effects`] adds them.
pub fn arena(seed: u64) -> World {
    let mut w = World::new();
    w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
    w.insert_resource(RngSeed(seed));
    w.insert_resource(PlayerName {
        what: "TESTER".into(),
    });
    w.init_resource::<GameLog>();
    w.init_resource::<ExtraMonsterRound>();
    w.init_resource::<AttackQueue>();
    w.init_resource::<UseQueue>();
    w.init_resource::<ThrowQueue>();
    w.init_resource::<SpellQueue>();
    w.init_resource::<Ending>();
    w.init_resource::<DungeonLord>();
    w.init_resource::<Smoke>();
    w.init_resource::<BloodStains>();
    w.init_resource::<Corpses>();
    w.init_resource::<Kills>();
    w.init_resource::<Endless>();
    w.init_resource::<Floors>();
    w.insert_resource(Depth { what: 1 });
    w.insert_resource(Map {
        tiles: vec![TileType::Room; MAP_TILE_COUNT],
        dark: FixedBitSet::with_capacity(MAP_TILE_COUNT),
        special: vec![None; MAP_TILE_COUNT],
        level: None,
    });
    w
}

/// Adds the cosmetic layer a real run has: motes, shake and their own dice.
pub fn with_effects(mut w: World) -> World {
    w.init_resource::<Particles>();
    w.init_resource::<Shake>();
    w.insert_resource(FxRng::new(1));
    w
}

pub fn at(x: u16, y: u16) -> Position {
    Position { x, y }
}

/// The player, bare: fights, sees, carries nothing.
pub fn hero(w: &mut World, pos: Position) -> Entity {
    w.spawn((
        Player,
        Name { what: "you".into() },
        Fighter {
            hp: 100,
            max_hp: 100,
            power: 5,
            max_power: 5,
            power_bonus: 0,
            armor: 0,
            armor_bonus: 0,
        },
        Renderable {
            glyph: '@',
            color: Color::White,
        },
        pos,
        Faction::Player,
        Backpack { items: Vec::new() },
        Speed::new(SpeedKind::Normal),
        Viewshed {
            visible_tiles: Vec::new(),
            revealed_tiles: FixedBitSet::with_capacity(MAP_TILE_COUNT),
            range: 12,
            dirty: false,
        },
    ))
    .id()
}

/// A plain hostile monster.
pub fn creature(w: &mut World, pos: Position) -> Entity {
    plain_monster(w, "creature", pos)
}

/// Puts `tiles` in the player's sight, and nothing else.
pub fn sees(w: &mut World, tiles: &[Position]) {
    let mut q = w.query_filtered::<&mut Viewshed, With<Player>>();
    q.single_mut(w).visible_tiles = tiles.iter().map(|p| (p.x, p.y)).collect();
}

/// Turns one tile to `tile`.
pub fn set_tile(w: &mut World, pos: Position, tile: TileType) {
    w.resource_mut::<Map>().tiles[tile_index(pos.x, pos.y)] = tile;
}

/// Everything the log has said so far.
pub fn said(w: &World) -> Vec<String> {
    w.resource::<GameLog>().history.iter().cloned().collect()
}

/// Whether the log holds exactly this line.
pub fn heard(w: &World, line: &str) -> bool {
    said(w).iter().any(|l| l == line)
}

pub fn hp(w: &World, e: Entity) -> i32 {
    w.get::<Fighter>(e).unwrap().hp
}

pub fn pos(w: &World, e: Entity) -> Position {
    *w.get::<Position>(e).unwrap()
}
