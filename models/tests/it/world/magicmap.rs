//! A scroll of magic mapping: that reading one arms the reveal and the sweep
//! turns up every tile, that a no-op step does nothing, and that every
//! [`MagicMapStyle`] both animates and finishes with the whole floor known.

use bevy_ecs::prelude::*;
use models::*;

fn test_world(seed: u64) -> World {
    let mut w = World::new();
    w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
    w.insert_resource(RngSeed(seed));
    w.init_resource::<GameLog>();
    w.init_resource::<UseQueue>();
    w.insert_resource(PlayerName {
        what: "TESTER".into(),
    });
    initialize_world(&mut w);
    w
}

fn player(w: &mut World) -> Entity {
    w.query_filtered::<Entity, With<Player>>().single(w)
}

#[test]
fn magic_map_reveal_step_is_a_noop_when_nothing_is_armed() {
    let mut w = test_world(3);
    assert!(!magic_map_reveal_step(&mut w));
    assert!(!w.resource::<MagicMapReveal>().active);
}

#[test]
fn every_style_animates_and_reveals_the_whole_floor() {
    for style in MagicMapStyle::ALL {
        let mut w = test_world(11);
        let p = player(&mut w);
        let hero = {
            let pos = w.get::<Position>(p).unwrap();
            (pos.x, pos.y)
        };

        w.resource_mut::<MagicMapReveal>().start(hero, style);
        assert_eq!(w.resource::<MagicMapReveal>().style, style);

        let mut frames = 0;
        while magic_map_reveal_step(&mut w) {
            frames += 1;
            assert!(frames < MAP_TILE_COUNT, "{style:?} must terminate");
        }

        assert!(
            !w.resource::<MagicMapReveal>().active,
            "{style:?} left the reveal armed"
        );
        let vs = w.get::<Viewshed>(p).unwrap();
        for y in 0..MAP_HEIGHT {
            for x in 0..MAP_WIDTH {
                assert!(
                    vs.revealed_tiles.contains(tile_index(x, y)),
                    "{style:?}: tile ({x},{y}) not revealed"
                );
            }
        }
    }
}

#[test]
fn style_names_and_flavour_lines_are_distinct() {
    assert_eq!(
        MagicMapStyle::from_name("rows"),
        Some(MagicMapStyle::RowByRow)
    );
    assert_eq!(
        MagicMapStyle::from_name(" Spiral "),
        Some(MagicMapStyle::Spiral)
    );
    assert_eq!(
        MagicMapStyle::from_name("BLAST"),
        Some(MagicMapStyle::Explode)
    );
    assert_eq!(MagicMapStyle::from_name("nonsense"), None);

    let lines: Vec<&str> = MagicMapStyle::ALL.iter().map(|s| s.flavour()).collect();
    assert!(
        lines.iter().collect::<std::collections::HashSet<_>>().len() == lines.len(),
        "flavour lines must differ"
    );
}

/// The styles break into different numbers of waves, so each holds its frames
/// for a different time to finish in about as long as the others.
#[test]
fn every_style_takes_about_as_long_to_play() {
    let mut w = test_world(11);
    let spans: Vec<u64> = MagicMapStyle::ALL
        .into_iter()
        .map(|style| {
            w.resource_mut::<MagicMapReveal>().start((40, 11), style);
            let pause = w.resource::<MagicMapReveal>().frame_ms();
            let mut frames = 0;
            while magic_map_reveal_step(&mut w) {
                frames += 1;
            }
            frames * pause
        })
        .collect();
    let (shortest, longest) = (spans.iter().min().unwrap(), spans.iter().max().unwrap());
    assert!(longest * 2 < shortest * 3, "{spans:?}");
}

/// The sweep needs a reveal to play and a player to show it to, and it widens
/// a memory too short to hold the map.
#[test]
fn a_reveal_plays_only_where_there_is_one_and_into_whatever_memory_there_is() {
    let mut bare = World::new();
    assert!(!magic_map_reveal_step(&mut bare));

    bare.init_resource::<MagicMapReveal>();
    bare.resource_mut::<MagicMapReveal>()
        .start((3, 3), MagicMapStyle::RowByRow);
    assert!(magic_map_reveal_step(&mut bare), "nobody to show it to");

    let mut w = test_world(3);
    let p = player(&mut w);
    w.get_mut::<Viewshed>(p).unwrap().revealed_tiles = Default::default();
    w.resource_mut::<MagicMapReveal>()
        .start((3, 3), MagicMapStyle::Explode);
    finish_magic_map_reveal(&mut w);
    let memory = &w.get::<Viewshed>(p).unwrap().revealed_tiles;
    assert_eq!(memory.count_ones(..), MAP_TILE_COUNT);
}

/// The tiles each frame of a sweep adds, for a reader standing at `hero`.
fn frames_of(hero: (u16, u16), style: MagicMapStyle) -> Vec<Vec<(u16, u16)>> {
    use crate::common::arena;
    let mut w = arena::arena(1);
    let you = arena::hero(&mut w, arena::at(hero.0, hero.1));
    w.init_resource::<MagicMapReveal>();
    w.resource_mut::<MagicMapReveal>().start(hero, style);
    let mut known = w.get::<Viewshed>(you).unwrap().revealed_tiles.clone();
    let mut frames = Vec::new();
    while magic_map_reveal_step(&mut w) {
        let now = w.get::<Viewshed>(you).unwrap().revealed_tiles.clone();
        frames.push(
            now.difference(&known)
                .map(|i| (i as u16 % MAP_WIDTH, i as u16 / MAP_WIDTH))
                .collect(),
        );
        known = now;
    }
    frames
}

/// The blast grows as a circle at one even pace, from the reader's own tile to
/// the farthest corner, in as many frames wherever it is read.
#[test]
fn an_exploding_map_grows_evenly_from_its_reader() {
    let readers = [
        (0, 0),
        (MAP_WIDTH - 1, MAP_HEIGHT - 1),
        (MAP_WIDTH / 2, MAP_HEIGHT / 2),
        (7, MAP_HEIGHT - 3),
        (MAP_WIDTH - 5, 2),
    ];
    let mut lengths = std::collections::HashSet::new();
    for hero in readers {
        let away = |(x, y): (u16, u16)| {
            (f32::from(x) - f32::from(hero.0)).hypot(f32::from(y) - f32::from(hero.1))
        };
        let frames = frames_of(hero, MagicMapStyle::Explode);
        assert!(frames[0].contains(&hero));
        let farthest = frames
            .iter()
            .flatten()
            .map(|&t| away(t))
            .fold(0.0, f32::max);
        let pace = farthest / (frames.len() - 1) as f32;
        for (i, frame) in frames.iter().enumerate() {
            for &tile in frame {
                let early = (away(tile) / pace - i as f32).abs();
                assert!(early <= 0.501, "{tile:?} in frame {i}, read at {hero:?}");
            }
        }
        lengths.insert(frames.len());
    }
    assert_eq!(lengths.len(), 1, "{lengths:?}");
}

#[test]
fn a_rolled_style_can_be_any_of_them() {
    let mut rng = ChaCha12Rng::seed_from_u64(1);
    let rolled: Vec<MagicMapStyle> = (0..60).map(|_| MagicMapStyle::roll(&mut rng)).collect();
    for style in MagicMapStyle::ALL {
        assert!(rolled.contains(&style), "{style:?} never came up");
    }
}

#[test]
fn a_sweep_widens_only_a_memory_too_short_for_the_map() {
    for length in [MAP_TILE_COUNT - 1, MAP_TILE_COUNT, MAP_TILE_COUNT + 1] {
        let mut w = test_world(3);
        let p = player(&mut w);
        w.get_mut::<Viewshed>(p).unwrap().revealed_tiles =
            fixedbitset::FixedBitSet::with_capacity(length);
        w.resource_mut::<MagicMapReveal>()
            .start((3, 3), MagicMapStyle::RowByRow);
        finish_magic_map_reveal(&mut w);
        let memory = &w.get::<Viewshed>(p).unwrap().revealed_tiles;
        assert_eq!(memory.len(), length.max(MAP_TILE_COUNT));
        assert_eq!(memory.count_ones(..), MAP_TILE_COUNT);
    }
}
