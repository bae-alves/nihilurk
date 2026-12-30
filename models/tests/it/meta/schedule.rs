//! The turn schedule's order, read off the real dependency graph.
//!
//! An `.after()` that is dropped or pointed at the wrong step compiles and
//! plays, and only shows up as a bug a turn later. These tests catch it here.

use std::collections::BTreeSet;

use bevy_ecs::schedule::NodeId;
use models::turn_schedule;

/// The turn, first step to last. `docs/reference/input-and-turn-loop.md` says
/// why each step sits where it does.
const TURN: [&str; 17] = [
    "player_action_system",
    "smoke_system",
    "tick_effects",
    "reveal_mimics",
    "spell_system",
    "item_system",
    "throw_system",
    "ai",
    "trap_system",
    "equipment_effects_system",
    "combat_system",
    "reaper_system",
    "dungeon_lord_system",
    "ability_system",
    "sink_system",
    "visibility_system",
    "score_turn_system",
];

/// Every `.after()` and `.before()`, as `(earlier, later)` system names.
fn edges() -> BTreeSet<(String, String)> {
    let schedule = turn_schedule();
    let graph = schedule.graph();
    let name = |id: NodeId| {
        let system = graph
            .hierarchy()
            .graph()
            .neighbors(id)
            .find(|n| n.is_system())
            .unwrap_or(id);
        let path = graph.system_at(system).name().to_string();
        path.rsplit("::").next().unwrap_or(&path).to_string()
    };
    graph
        .dependency()
        .graph()
        .all_edges()
        .map(|(a, b, _)| (name(a), name(b)))
        .collect()
}

#[test]
fn the_turn_has_exactly_these_steps() {
    assert_eq!(turn_schedule().graph().systems().count(), TURN.len());
}

/// Each step has a direct edge to the one after it. That chain leaves the
/// executor one order to run, and any edge that points back makes a cycle,
/// which bevy refuses to build.
#[test]
fn every_step_is_forced_after_the_one_before_it() {
    let edges = edges();
    let loose: Vec<String> = TURN
        .windows(2)
        .filter(|pair| !edges.contains(&(pair[0].to_string(), pair[1].to_string())))
        .map(|pair| format!("{} -> {}", pair[0], pair[1]))
        .collect();
    assert!(loose.is_empty(), "no edge holds: {loose:?}");
}
