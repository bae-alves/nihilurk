//! Writes the fuzzer's seed saves: a new run, and runs a few floors and a few
//! dozen turns in.

mod play;

use models::*;

fn main() -> std::io::Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("seeds/load_save");
    for (seed, floor, turns) in [(1, 1, 0), (2, 3, 40), (3, 7, 25), (4, FINAL_DEPTH, 15)] {
        let mut world = play::empty_world();
        world.insert_resource(RngSeed(seed));
        world.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
        initialize_world(&mut world);
        for _ in 1..floor {
            change_level(&mut world, true);
        }
        play::play(&mut world, turns);
        assert!(!world.resource::<Ending>().player_dead, "floor {floor}");
        save_game(&mut world, dir.join(format!("floor-{floor}.bin")))?;
    }
    Ok(())
}
