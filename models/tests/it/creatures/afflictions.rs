//! Every way into and out of a condition: who takes it, who refuses it, who is
//! told, and what a cure or a staircase leaves behind.

use crate::common::arena::*;
use bevy_ecs::prelude::*;
use models::*;

/// Fills `who` up to [`CONDITION_CAP`] with holds no verb under test gives.
fn crowd(w: &mut World, who: Entity) {
    for hold in [
        Grant::of::<Asleep>(),
        Grant::of::<Pinned>(),
        Grant::of::<Rooted>(),
    ] {
        assert!(lend(w, who, hold, Lifetime::Turns(9)));
    }
}

fn muddle(w: &mut World, who: Entity) -> bool {
    confuse(w, who, "reeling", LogCategory::Plain, "reels")
}

type Verb = fn(&mut World, Entity) -> bool;

/// The three verbs that put a marker on the player, with the marker.
fn verbs() -> [(Verb, Grant); 3] {
    [
        (muddle, Grant::of::<Confused>()),
        (blind, Grant::of::<Blind>()),
        (paralyse, Grant::of::<Paralyzed>()),
    ]
}

#[test]
fn a_condition_takes_hold_once_and_a_second_dose_says_nothing() {
    for (verb, marker) in verbs() {
        let mut w = arena(1);
        let you = hero(&mut w, at(10, 10));
        assert!(verb(&mut w, you));
        assert!(marker.probe(&w, you));

        let told = said(&w).len();
        assert!(!verb(&mut w, you), "a second dose took hold");
        assert_eq!(said(&w).len(), told, "a second dose spoke");
    }
}

#[test]
fn a_body_full_of_conditions_refuses_one_more() {
    for (verb, marker) in verbs() {
        let mut w = arena(1);
        let you = hero(&mut w, at(10, 10));
        crowd(&mut w, you);

        assert!(!verb(&mut w, you));
        assert!(!marker.probe(&w, you));
        assert_eq!(said(&w), [strings::too_many_conditions()]);
    }
}

#[test]
fn only_a_monster_can_stagger() {
    let mut w = arena(1);
    let crate_ = w.spawn(at(3, 3)).id();
    assert!(!muddle(&mut w, crate_));
    assert!(said(&w).is_empty());
}

/// The voice a mended condition is reported in depends on who was mended and
/// whether the player could see it.
#[test]
fn a_cure_lifts_one_affliction_and_tells_only_whoever_can_know() {
    for affliction in AFFLICTIONS {
        for witness in ["player", "seen", "unseen"] {
            let mut w = arena(1);
            let you = hero(&mut w, at(10, 10));
            let beast = creature(&mut w, at(12, 10));
            let patient = if witness == "player" { you } else { beast };
            if witness == "seen" {
                sees(&mut w, &[at(12, 10)]);
            }
            lend(&mut w, patient, affliction.effect, Lifetime::Turns(5));
            assert!(afflicted(&w, patient));

            assert!(cure_one_condition(&mut w, patient));

            assert!(!affliction.effect.probe(&w, patient));
            assert!(!cure_one_condition(&mut w, patient), "nothing was left");
            let expected = match witness {
                "player" => vec![affliction.cured_line.to_string()],
                "seen" => vec![strings::snaps_out_of("creature", affliction.cured_noun)],
                _ => vec![],
            };
            assert_eq!(said(&w), expected);
        }
    }
}

#[test]
fn a_cure_reaches_slowness_last() {
    let mut w = arena(1);
    let you = hero(&mut w, at(10, 10));
    w.get_mut::<Speed>(you).unwrap().kind = SpeedKind::Slow;
    blind(&mut w, you);

    assert!(cure_one_condition(&mut w, you));
    assert_eq!(tempo(&w, you), SpeedKind::Slow, "blindness goes first");

    assert!(cure_one_condition(&mut w, you));
    assert_eq!(tempo(&w, you), SpeedKind::Normal);
    assert!(heard(&w, strings::sluggish_cured_line()));
}

#[test]
fn what_never_fights_has_no_strength_to_drain_or_mend() {
    let mut w = arena(1);
    let crate_ = w.spawn(at(3, 3)).id();
    assert!(matches!(
        drain_power(&mut w, crate_, 1, None),
        Drain::Nothing
    ));
    assert!(!restore_one_power(&mut w, crate_));
}

#[test]
fn a_drain_stops_at_its_floor() {
    let mut w = arena(1);
    let you = hero(&mut w, at(10, 10));
    let power = |w: &World| w.get::<Fighter>(you).unwrap().power;

    assert!(matches!(
        drain_power(&mut w, you, 100, Some(1)),
        Drain::Took
    ));
    assert_eq!(power(&w), 1);
    assert!(matches!(
        drain_power(&mut w, you, 100, Some(1)),
        Drain::Nothing
    ));
    assert_eq!(power(&w), 1);
    assert!(matches!(drain_power(&mut w, you, 100, None), Drain::Took));
    assert!(power(&w) < 1);
}

#[test]
fn a_thing_with_no_tempo_cannot_be_hurried() {
    let mut w = arena(1);
    let crate_ = w.spawn(at(3, 3)).id();
    assert!(!hasten(&mut w, crate_));
    assert!(said(&w).is_empty());
}

/// Haste and slowness, from every tempo, on the player and on a monster, born
/// quick or not: the tempo moves only when it says so, and only the player's
/// own news is coloured.
#[test]
fn a_tempo_shift_reports_what_it_did_from_every_starting_point() {
    let kinds = [
        SpeedKind::Slow,
        SpeedKind::Normal,
        SpeedKind::Quick,
        SpeedKind::Fast,
    ];
    for faster in [true, false] {
        for is_player in [true, false] {
            for quick in [true, false] {
                for before in kinds {
                    let mut w = arena(1);
                    let who = match is_player {
                        true => hero(&mut w, at(10, 10)),
                        false => creature(&mut w, at(10, 10)),
                    };
                    if quick {
                        w.entity_mut(who).insert(Lurk);
                    }
                    w.get_mut::<Speed>(who).unwrap().kind = before;

                    let changed = shift_entity_speed(&mut w, who, faster);

                    let after = tempo(&w, who);
                    assert_eq!(changed, after != before);
                    if quick && faster {
                        assert!(after.rate() >= before.rate(), "haste slowed a quick body");
                    }
                    if !faster {
                        assert!(after.rate() <= before.rate(), "slowness hurried somebody");
                    }
                    assert_eq!(said(&w), [shift_line(faster, is_player, before, after)]);
                    let overflowed = faster && after.rate() < before.rate();
                    let paint = match (is_player, faster && !overflowed) {
                        (true, true) => LogCategory::Haste,
                        (true, false) => LogCategory::Slowed,
                        (false, _) => LogCategory::Plain,
                    };
                    let news = w.resource::<GameLog>().unread.last().unwrap();
                    assert!(news.category == paint, "{}", news.text);
                }
            }
        }
    }
}

fn shift_line(faster: bool, is_player: bool, before: SpeedKind, after: SpeedKind) -> String {
    let overflowed = faster && after.rate() < before.rate();
    let extreme = match faster {
        true => strings::extreme_quick(),
        false => strings::extreme_sluggish(),
    };
    if is_player && overflowed {
        return strings::haste_overflow_player_line().to_string();
    }
    if overflowed {
        return strings::haste_overflow_mob_line("creature");
    }
    if before == after && is_player {
        return strings::already_as_extreme_player(extreme);
    }
    if before == after {
        return strings::already_as_extreme_mob("creature", extreme);
    }
    match (is_player, faster) {
        (true, true) => strings::haste_player_line().to_string(),
        (true, false) => strings::slow_player_line().to_string(),
        (false, true) => strings::haste_mob_line("creature"),
        (false, false) => strings::slow_mob_line("creature"),
    }
}

/// A staircase names each thing it took, and nothing it left. Every
/// combination of tempo, floor-long second sight, and second sight a second
/// source still lends.
#[test]
fn a_staircase_names_exactly_what_it_took() {
    let tempos = [
        None,
        Some(SpeedKind::Slow),
        Some(SpeedKind::Normal),
        Some(SpeedKind::Fast),
    ];
    let sight = Grant::of::<SeesInvisible>();
    for start in tempos {
        for (borrowed, innate) in [(false, false), (true, false), (true, true), (false, true)] {
            for dazed in [false, true] {
                let mut w = arena(1);
                let you = hero(&mut w, at(10, 10));
                match start {
                    Some(kind) => w.get_mut::<Speed>(you).unwrap().kind = kind,
                    None => {
                        w.entity_mut(you).remove::<Speed>();
                    }
                }
                if borrowed {
                    lend(&mut w, you, sight, Lifetime::Floor);
                }
                if innate {
                    lend(&mut w, you, sight, Lifetime::Permanent);
                }
                if dazed {
                    lend(&mut w, you, Grant::of::<Confused>(), Lifetime::Turns(9));
                }

                clear_player_conditions(&mut w, you);

                let mut expected = Vec::new();
                if start == Some(SpeedKind::Fast) {
                    expected.push(strings::no_longer("hasted"));
                }
                if start == Some(SpeedKind::Slow) {
                    expected.push(strings::no_longer("slowed"));
                }
                if dazed {
                    expected.push(strings::no_longer(strings::confused_lifted_adjective()));
                }
                if borrowed && !innate {
                    expected.push(strings::no_longer(strings::adjective_sees_unseen()));
                }
                assert_eq!(said(&w), expected, "{start:?} {borrowed} {innate} {dazed}");
                assert_eq!(sight.probe(&w, you), innate);
                assert!(w.get::<Confused>(you).is_none());
                assert_eq!(tempo(&w, you), SpeedKind::Normal);
                assert_eq!(
                    w.get::<Viewshed>(you).unwrap().dirty,
                    !expected.is_empty(),
                    "the view is redrawn only when something changed"
                );
            }
        }
    }
}

#[test]
fn a_staircase_leaves_a_shape_something_else_still_lends() {
    let shape = Grant::of::<Polymorphed>();
    for lent_for_good in [true, false] {
        let mut w = arena(1);
        let you = hero(&mut w, at(10, 10));
        lend(&mut w, you, shape, Lifetime::Floor);
        if lent_for_good {
            lend(&mut w, you, shape, Lifetime::Permanent);
        }

        clear_player_conditions(&mut w, you);

        assert_eq!(shape.probe(&w, you), lent_for_good);
        assert_eq!(
            heard(&w, &strings::no_longer(strings::adjective_polymorphed())),
            !lent_for_good
        );
    }
}

/// A drain that would pass its floor stops on it, and one that lands on it or
/// short of it takes its whole amount.
#[test]
fn a_drain_takes_all_it_can_above_its_floor() {
    let (floor, amount) = (1, 4);
    for spare in [-1, 0, 1] {
        let mut w = arena(1);
        let you = hero(&mut w, at(10, 10));
        w.get_mut::<Fighter>(you).unwrap().power = floor + amount + spare;
        assert!(matches!(
            drain_power(&mut w, you, amount, Some(floor)),
            Drain::Took
        ));
        let left = w.get::<Fighter>(you).unwrap().power;
        assert_eq!(left, floor + spare.max(0));
    }
}

/// Strength comes back a point at a time up to its full measure. An arm at it,
/// or somehow past it, is left alone.
#[test]
fn lost_strength_comes_back_only_up_to_full() {
    for (short, mends) in [(1, true), (0, false), (-1, false)] {
        let mut w = arena(1);
        let you = hero(&mut w, at(10, 10));
        let full = w.get::<Fighter>(you).unwrap().max_power;
        w.get_mut::<Fighter>(you).unwrap().power = full - short;
        assert_eq!(restore_one_power(&mut w, you), mends);
        let now = w.get::<Fighter>(you).unwrap().power;
        assert_eq!(now, full - short + i32::from(mends));
    }
}
