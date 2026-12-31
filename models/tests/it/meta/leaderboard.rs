//! A finished run, from the call that records it to the listing that shows it.

use models::leaderboard::{Board, LEADERBOARD_STORE_LIMIT, Outcome, now_epoch_secs, record, top};
use std::process::Command;

const DATA: &str = "NIHILURK_DATA";
const CHILD: &str = "NIHILURK_TEST_BOARD";

/// The boards live in the player's data directory, which only the environment
/// can move. The test runs itself again with that directory pointed at scratch
/// space, so no player's board is ever touched.
#[test]
fn a_recorded_run_ranks_on_its_own_board() {
    if std::env::var_os(CHILD).is_some() {
        return record_and_read_back();
    }
    let dir = std::env::temp_dir().join(format!("nihilurk-board-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "meta::leaderboard::a_recorded_run_ranks_on_its_own_board",
        ])
        .env(DATA, &dir)
        .env(CHILD, "1")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

fn record_and_read_back() {
    let before = now_epoch_secs();
    assert!(before > 0);
    let outcomes = [Outcome::Win, Outcome::LoseAscent, Outcome::LoseDescent];
    for n in 0..LEADERBOARD_STORE_LIMIT as i64 + 2 {
        let outcome = outcomes[n as usize % 3];
        record(Board::Fast, "BAE", outcome, n, n as u16).unwrap();
    }

    let ranked = top(Board::Fast, 3).unwrap();

    let best = LEADERBOARD_STORE_LIMIT as i64 + 1;
    let scores: Vec<i64> = ranked.iter().map(|s| s.score).collect();
    assert_eq!(scores, [best, best - 1, best - 2]);
    assert_eq!(ranked[0].outcome, outcomes[best as usize % 3]);
    assert_eq!(ranked[0].conducts, best as u16);
    assert_eq!(top(Board::Fast, 99).unwrap().len(), LEADERBOARD_STORE_LIMIT);
    assert!(top(Board::Normal, 99).unwrap().is_empty());
}

#[test]
fn each_ending_reads_differently() {
    let shown = [Outcome::Win, Outcome::LoseAscent, Outcome::LoseDescent].map(|o| o.to_string());
    assert!(shown[0] != shown[1] && shown[1] != shown[2] && shown[0] != shown[2]);
}
