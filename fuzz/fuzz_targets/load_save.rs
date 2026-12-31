//! Hands the save loader a damaged file. A save may be refused. One that is
//! accepted has to play for a few turns, and save and load again.
//!
//!   cargo +nightly fuzz run load_save fuzz/corpus/load_save fuzz/seeds/load_save
//!
//! The seeds are real saves of this build's `SAVE_VERSION`. After a bump, write
//! new ones with `cargo run --manifest-path fuzz/Cargo.toml --bin seeds`: the
//! loader refuses the old ones at the first byte, and the fuzzer learns nothing.
#![no_main]

#[path = "../play.rs"]
mod play;

use libfuzzer_sys::fuzz_target;
use std::path::PathBuf;
use std::sync::LazyLock;

const TURNS: u32 = 12;

static FILE: LazyLock<PathBuf> = LazyLock::new(|| {
    std::env::temp_dir().join(format!("nihilurk-fuzz-{}.sav", std::process::id()))
});

fuzz_target!(|bytes: &[u8]| {
    std::fs::write(&*FILE, bytes).unwrap();
    if !matches!(models::clear_data(&*FILE), Ok(None)) {
        return;
    }
    let mut world = play::empty_world();
    if models::load_game(&mut world, &*FILE).is_err() {
        return;
    }
    play::play(&mut world, TURNS);
    if world.resource::<models::Ending>().player_dead {
        return;
    }
    models::save_game(&mut world, &*FILE).unwrap();
    models::load_game(&mut play::empty_world(), &*FILE).unwrap();
});
