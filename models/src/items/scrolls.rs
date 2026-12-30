//! Reading a scroll.
//!
//! The catalog ([`crate::catalog::SCROLLS`]) names each scroll and the handler
//! here where the words on it take effect. A scroll read aloud by a *monster*
//! you threw it at runs the same handler, with the monster as the reader (see
//! [`super::throwing`]).

use crate::Color;
use bevy_ecs::{entity::Entity, prelude::With, world::World};
use rand::Rng;

use crate::components::*;
use crate::conditions::{confuse, snare};
use crate::constants::scrolls::*;
use crate::effects::{
    AlwaysHelper, ArmorBonus, ArmorDie, Asleep, ConfusingTouch, ExplodesOnDeath, Grant, Lifetime,
    PowerBonus, PowerDie, Protected, Rooted, ThrowBonus, lend,
};
use crate::equipment::{
    Slot, destroy_worn, equipped_in, equipped_items, force_unequip, lift_curse,
};
use crate::helpers::{
    actor_line, free_adjacent_tile, hostiles_in_view, item_label, mark_conditions, spark_burst_at,
    tile_of,
};
use crate::identify::article_for;
use crate::magicmap::{MagicMapReveal, MagicMapStyle};
use crate::map::{GameRng, MAP_HEIGHT, MAP_WIDTH};
use crate::monsters::{BESTIARY, MonsterDef, spawn_monster};
use crate::particles::Particles;
use crate::traps::{random_open_tile, trapdoor_effect};

use super::potions::{is_the_relic, worth_detecting};

/// Destroys every cursed item `user` currently has equipped (a scroll of remove
/// curse): each one is unequipped, pulled out of the pack and despawned. Cursed
/// items sitting unequipped in the pack are left untouched, and so is anything
/// [`MegaCurse`]d. Returns how many items were destroyed.
pub fn lift_curses(world: &mut World, user: Entity) -> usize {
    let doomed: Vec<Entity> = equipped_items(world, user)
        .into_iter()
        .filter(|&e| world.get::<Curse>(e).is_some() && world.get::<MegaCurse>(e).is_none())
        .collect();
    destroy_worn(world, user, &doomed);
    doomed.len()
}

/// Whether `e` is a weapon, suit of armour or launcher with an enchantment
/// plus or a curse still hidden — the one thing a scroll of identify can teach
/// about it. Skips gear with nothing to reveal (a plain +0, uncursed item) so
/// the scroll never claims to have taught something it didn't.
fn has_hidden_quality(world: &World, e: Entity) -> bool {
    if world.get::<KnownQuality>(e).is_some() {
        return false;
    }
    world.get::<Curse>(e).is_some()
        || world.get::<PowerBonus>(e).is_some_and(|b| b.0 != 0)
        || world.get::<ArmorBonus>(e).is_some_and(|b| b.0 != 0)
        || world.get::<ThrowBonus>(e).is_some_and(|b| b.0 != 0)
}

/// Reveals every piece of gear in `user`'s backpack with a hidden enchantment
/// plus or curse ([`has_hidden_quality`]) in one read — a potion, scroll, wand
/// or ring has nothing left to teach, since its true type is always shown.
/// The scroll of identify.
pub fn identify_everything_hidden(world: &mut World, user: Entity) {
    let candidates: Vec<Entity> = world
        .get::<Backpack>(user)
        .map(|bp| bp.items.clone())
        .unwrap_or_default();

    let revealed: Vec<Entity> = candidates
        .into_iter()
        .filter(|&e| has_hidden_quality(world, e))
        .collect();

    if revealed.is_empty() {
        world
            .resource_mut::<GameLog>()
            .add(strings::already_recognise_everything());
        return;
    }

    for &item in &revealed {
        world.entity_mut(item).insert(KnownQuality);
    }

    world
        .resource_mut::<GameLog>()
        .add(strings::identify_everything());
}

/// Scroll of remove curse ([`lift_curses`]).
pub fn remove_curse(world: &mut World, user: Entity) {
    let freed = lift_curses(world, user);
    let (msg, category) = if freed > 0 {
        (strings::remove_curse_freed(), LogCategory::Curse)
    } else {
        (strings::remove_curse_nothing(), LogCategory::Plain)
    };
    world
        .resource_mut::<GameLog>()
        .add_colored(msg.to_string(), category);
}

/// Scroll of scare monster: every monster in view turns tail for good
/// ([`scare_in_view`]).
pub fn scare_monster(world: &mut World, user: Entity) {
    let scared = scare_in_view(world, user);
    let msg = if scared > 0 {
        strings::scare_monster_some()
    } else {
        strings::scare_monster_none()
    };
    world.resource_mut::<GameLog>().add(msg.to_string());
}

/// Scroll of blank paper, what a wand of cancellation leaves of a scroll: it
/// reads as nothing happening, and means it.
pub fn blank_paper(world: &mut World, _user: Entity) {
    world.resource_mut::<GameLog>().add(strings::blank_paper());
}

/// Scroll of enchant weapon: a permanent plus on the wielded weapon, and its
/// curse lifted. Fizzles with an empty hand.
pub fn enchant_weapon(world: &mut World, user: Entity) {
    enchant_gear(world, user, Slot::Hand);
}

/// Scroll of enchant armor: a permanent plus on the worn armour, and its curse
/// lifted. Fizzles with nothing worn.
pub fn enchant_armor(world: &mut World, user: Entity) {
    enchant_gear(world, user, Slot::Body);
}

/// Scroll of pitfall: a trapdoor opens under the reader.
pub fn pitfall(world: &mut World, user: Entity) {
    let is_player = world.get::<Player>(user).is_some();
    trapdoor_effect(world, user, is_player, true);
}

/// Scroll of teleport to stairs: the reader lands on the down stair, or the up
/// stair while the Element of Yoord is in the pack.
pub fn teleport_to_stairs(world: &mut World, user: Entity) {
    let up = crate::map::holding_element_of_yoord(world);
    if move_to_stair(world, user, up) {
        world
            .resource_mut::<GameLog>()
            .add(strings::scroll_to_stair(up).to_string());
    }
}

/// Scroll of atonement ([`crate::spirits::atone`]).
pub fn atonement(world: &mut World, _user: Entity) {
    crate::spirits::atone(world);
}

/// Scroll of charming ([`charm_room`]).
pub fn charming(world: &mut World, user: Entity) {
    let charmed = charm_room(world, user);
    let msg = if charmed > 0 {
        strings::charm_room_some()
    } else {
        strings::charm_room_none()
    };
    world.resource_mut::<GameLog>().add(msg.to_string());
}

/// Scroll of charming: every monster the reader can see is tamed — a plain
/// ally each, not the Helper (see [`crate::companion::charm`]). Returns how
/// many were caught.
fn charm_room(world: &mut World, user: Entity) -> usize {
    let targets = hostiles_in_view(world, user);
    for &t in &targets {
        crate::companion::charm(world, t);
    }
    mark_conditions(world, &targets, '♥', Color::Magenta);
    targets.len()
}

// ---------------------------------------------------------------------------
// Amnesia
// ---------------------------------------------------------------------------

/// Arms the magic-map wipe centred on `user` and logs its flavour line. The
/// scroll and the Element's climb share it.
pub fn map_the_floor(world: &mut World, user: Entity) {
    let hero = world
        .get::<Position>(user)
        .map(|p| (p.x, p.y))
        .unwrap_or((MAP_WIDTH / 2, MAP_HEIGHT / 2));
    let style = std::env::var("NIHILURK_MAGICMAP")
        .ok()
        .and_then(|v| MagicMapStyle::from_name(&v))
        .unwrap_or_else(|| MagicMapStyle::roll(&mut world.resource_mut::<GameRng>().0));
    if let Some(mut reveal) = world.get_resource_mut::<MagicMapReveal>() {
        reveal.start(hero, style);
    }
    world
        .resource_mut::<GameLog>()
        .add(style.flavour().to_string());
}

/// Scroll of amnesia: 1... 2... Poof! One random spell vanishes off the
/// reader's [`Spellset`] — chosen fresh each time, exactly as unpredictable as
/// a hero coin was in teaching it — and every tile they have ever seen on
/// this floor is wiped from memory, [`crate::magicmap::MagicMapReveal`]'s own
/// wipe in reverse.
pub fn read_amnesia(world: &mut World, user: Entity) {
    let slot_count = world.get::<Spellset>(user).map_or(0, |m| m.slots.len());
    let mut lines = vec![strings::amnesia_poof().to_string()];
    match slot_count {
        0 => lines.push(strings::amnesia_nothing_to_forget().to_string()),
        _ => {
            let idx = world.resource_mut::<GameRng>().0.gen_range(0..slot_count);
            let mut spellset = world.get_mut::<Spellset>(user).expect("checked above");
            let name = spellset.slots.remove(idx).display_name();
            lines.push(strings::amnesia_forgotten(name));
        }
    }
    if let Some(mut vs) = world.get_mut::<Viewshed>(user) {
        vs.revealed_tiles.clear();
        vs.dirty = true;
    }
    lines.push(strings::amnesia_dungeon_slips_away().to_string());
    let mut log = world.resource_mut::<GameLog>();
    for line in lines {
        log.add(line);
    }
}

/// Scroll of teleportation: whisk the reader to a random open tile somewhere on
/// the current floor.
pub fn teleport_reader(world: &mut World, user: Entity) {
    if let Some(tile) = random_open_tile(world) {
        move_reader_to(world, user, tile);
    }
    world
        .resource_mut::<GameLog>()
        .add(strings::teleport_scroll_blonk());
}

/// Whisks `user` to `(x, y)`: the magenta puff a teleport always leaves where
/// its victim stood (the wand of teleportation's calling card, and the teleport
/// trap's), and out of whatever was holding them in place — otherwise a bear
/// trap's snare survives the jump and keeps thrashing a leg on a tile nowhere
/// near the actual trap. Shared with the deck's Child and Crone.
pub fn move_reader_to(world: &mut World, user: Entity, (x, y): (u16, u16)) {
    if let Some(was) = world.get::<Position>(user).copied() {
        crate::helpers::leave_tinted_smoke(world, was, Color::Magenta);
    }
    if let Some(mut pos) = world.get_mut::<Position>(user) {
        pos.x = x;
        pos.y = y;
    }
    if let Some(mut vs) = world.get_mut::<Viewshed>(user) {
        vs.dirty = true;
    }
    crate::effects::revoke_any(world, user, &crate::effects::HOLDS);
}

/// Scroll of aggravate monsters: every creature on the floor drops what it was
/// doing and homes in on the reader's tile, out of sight; in sight it fights
/// the way it always does. See [`Aggravated`].
pub fn aggravate_floor(world: &mut World, user: Entity) {
    let _heard = aggravate_all_monsters(world, user);
    world
        .resource_mut::<GameLog>()
        .add(strings::aggravate_scroll_shriek());
}

/// The bare mechanic: point every hostile on the floor at `origin`'s tile. The
/// scroll of aggravate monsters wraps this in its own flavour; so does the
/// [`crate::effects::AggravatesMonsters`] passive (see [`crate::abilities`]).
///
/// Returns whether anything heard it. An empty floor makes no noise, which is
/// what keeps a cursed ring from announcing itself in a dungeon with nothing
/// left alive on it.
pub fn aggravate_all_monsters(world: &mut World, origin: Entity) -> bool {
    let Some(&hero) = world.get::<Position>(origin) else {
        return false;
    };
    let mobs: Vec<Entity> = world
        .query_filtered::<Entity, With<Mob>>()
        .iter(world)
        .collect();
    let mut heard = false;
    for m in mobs {
        if world.get::<Faction>(m) != Some(&Faction::Monster) {
            continue;
        }
        if world.get::<Mob>(m).is_some() {
            world.entity_mut(m).insert(Aggravated {
                tx: hero.x,
                ty: hero.y,
            });
            heard = true;
        }
    }
    heard
}

/// Scroll of scare monster: every monster currently in the reader's view turns
/// tail for good. Returns how many were scared.
fn scare_in_view(world: &mut World, user: Entity) -> usize {
    let targets = hostiles_in_view(world, user);
    for t in &targets {
        if let Some(mut mob) = world.get_mut::<Mob>(*t) {
            mob.movement_type = MovementType::Flee;
        }
    }
    mark_conditions(world, &targets, '!', Color::Yellow);
    targets.len()
}

/// Scroll of create monster: conjure any creature from the bestiary next to the
/// reader (or, failing an open adjacent tile, anywhere on the floor).
pub fn create_monster(world: &mut World, user: Entity) {
    let Some((x, y)) = summon_spot(world, user) else {
        world
            .resource_mut::<GameLog>()
            .add(strings::create_monster_nowhere());
        return;
    };
    let pool: Vec<&MonsterDef> = BESTIARY
        .iter()
        .filter(|m| m.spirit_kind.is_none())
        .collect();
    let idx = {
        let mut rng = world.resource_mut::<GameRng>();
        rng.0.gen_range(0..pool.len())
    };
    let e = spawn_monster(world, pool[idx], Position { x, y });
    let name = item_label(world, e);
    world
        .resource_mut::<GameLog>()
        .add(strings::create_monster_line(article_for(&name), &name));

    use crate::constants::helpers::{CREATE_ALLY_CHANCE, CREATE_HELPER_CHANCE};
    let roll = world.resource_mut::<GameRng>().0.gen_range(0.0..1.0);
    let always_helper = world.get::<AlwaysHelper>(e).is_some();
    match roll {
        _ if always_helper => crate::companion::recruit(world, e),
        r if r < CREATE_HELPER_CHANCE => crate::companion::recruit(world, e),
        r if r < CREATE_HELPER_CHANCE + CREATE_ALLY_CHANCE => {
            crate::companion::charm(world, e);
            world
                .resource_mut::<GameLog>()
                .add(strings::charm_target_line(&name));
        }
        _ => {}
    }
}

/// Where a conjured creature arrives: beside `user`, or failing an open
/// adjacent tile, anywhere on the floor.
pub fn summon_spot(world: &mut World, user: Entity) -> Option<(u16, u16)> {
    let origin = world.get::<Position>(user).copied();
    origin
        .and_then(|o| free_adjacent_tile(world, o))
        .or_else(|| random_open_tile(world))
}

/// Scroll of vorpalize weapon: brand the reader's wielded weapon [`Vorpal`]
/// against one random species (it already bites clean through any Jabberwock).
/// A weapon can only take the edge once — read it over an already-vorpal weapon
/// and the blade can't hold the second enchantment: it crumbles to nothing.
///
/// A bow or crossbow in hand doesn't count — the edge has nothing to bite
/// with — so it fizzles exactly as if the hand were empty.
pub fn vorpalize_wielded_weapon(world: &mut World, user: Entity) {
    let weapon =
        equipped_in(world, user, Slot::Hand).filter(|&e| world.get::<Launcher>(e).is_none());
    let Some(weapon) = weapon else {
        world
            .resource_mut::<GameLog>()
            .add(strings::vorpalize_fizzles());
        return;
    };
    if world.get::<Vorpal>(weapon).is_some() {
        let wname = item_label(world, weapon);
        force_unequip(world, weapon);
        if let Some(mut bp) = world.get_mut::<Backpack>(user) {
            bp.items.retain(|&i| i != weapon);
        }
        world.entity_mut(weapon).despawn();
        world
            .resource_mut::<GameLog>()
            .add(strings::vorpalize_crumbles(&wname));
        return;
    }
    let bane = {
        let mut rng = world.resource_mut::<GameRng>();
        BESTIARY[rng.0.gen_range(0..BESTIARY.len())]
            .display_name()
            .to_string()
    };
    world
        .entity_mut(weapon)
        .insert(Vorpal { bane: bane.clone() });
    let wname = item_label(world, weapon);
    world
        .resource_mut::<GameLog>()
        .add(strings::vorpalize_branded(&wname, &bane));
}

// ---------------------------------------------------------------------------
// Enchantment
// ---------------------------------------------------------------------------

/// What a plus becomes when a scroll of enchantment is read over it: one better,
/// unless it was *negative*, in which case the whole minus is mended at once.
///
/// A badly cursed sword is not a project. One scroll makes it an honest +0
/// blade, and — since the same reading burns the [`Curse`] off — one you can
/// finally take out of your hand.
fn mended_plus(bonus: i32) -> i32 {
    if bonus < 0 {
        return 0;
    }
    bonus + ENCHANT_BONUS
}

/// Adds a point to whichever flat modifier `item` wears its plus in. Which one
/// that is, is read off the item exactly the way `catalog::enchant_equipment`
/// reads it when the dungeon rolls a drop: a thing with a [`PowerDie`] is a
/// weapon, a thing with an [`ArmorDie`] is armour, a [`Launcher`] is a bow whose
/// enchantment has no melee roll to land on and so lands on the throw. Returns
/// whether there was anything on it to improve.
fn raise_plus(world: &mut World, item: Entity) -> bool {
    shift_plus(world, item, mended_plus)
}

/// [`raise_plus`] with any rule for the new plus: `to` maps the old one to it.
/// Returns whether there was anything on `item` to change.
pub fn shift_plus(world: &mut World, item: Entity, to: fn(i32) -> i32) -> bool {
    let mut e = world.entity_mut(item);
    let mut shifted = false;
    if e.contains::<PowerDie>() {
        let base = e.get::<PowerBonus>().map_or(0, |b| b.0);
        e.insert(PowerBonus(to(base)));
        shifted = true;
    }
    if e.contains::<ArmorDie>() {
        let base = e.get::<ArmorBonus>().map_or(0, |b| b.0);
        e.insert(ArmorBonus(to(base)));
        shifted = true;
    }
    if e.contains::<Launcher>() {
        let base = e.get::<ThrowBonus>().map_or(0, |b| b.0);
        e.insert(ThrowBonus(to(base)));
        shifted = true;
    }
    shifted
}

/// Scroll of enchant weapon / enchant armor: the gear in the reader's `slot`
/// gains a permanent point of plus ([`mended_plus`]) and loses its curse, in a
/// shower of orange sparks. Reading it also settles what the item *is* — you
/// watched the enchantment take, so there is nothing left to be coy about
/// ([`KnownQuality`]).
///
/// Read over an empty hand (or an unarmoured back) it gutters out the way a
/// scroll of vorpalize weapon does: the words need something to bite into.
pub fn enchant_gear(world: &mut World, user: Entity, slot: Slot) {
    if enchant_equipped(world, user, slot) {
        return;
    }
    world
        .resource_mut::<GameLog>()
        .add(missing_gear_line(slot).to_string());
}

/// The enchantment itself, with no word for the case where there was nothing to
/// enchant: a point of plus onto whatever `user` has in `slot`, the curse burnt
/// off with it, and the item's quality settled. Returns whether it landed.
///
/// Split out from [`enchant_gear`] because a forge coin
/// ([`crate::items::pickups`]) buys the same enchantment but has two slots to
/// try and wants to move on to the second when the first is empty, rather than
/// telling the player about bare skin.
pub fn enchant_equipped(world: &mut World, user: Entity, slot: Slot) -> bool {
    let Some(item) = equipped_in(world, user, slot) else {
        return false;
    };
    let was_cursed = world.get::<Curse>(item).is_some();
    if !raise_plus(world, item) {
        return false;
    }
    let mega = world.get::<MegaCurse>(item).is_some();
    lift_curse(world, item);
    world.entity_mut(item).insert(KnownQuality);

    let name = item_label(world, item);
    spark_burst_at(world, user, Color::DarkYellow);
    world
        .resource_mut::<GameLog>()
        .add(strings::enchant_sparks(&name));
    if !was_cursed || mega {
        return true;
    }
    world
        .resource_mut::<GameLog>()
        .add(strings::enchant_curse_burns(&name));
    true
}

/// Why an enchantment found nothing to land on — an empty hand for the weapon
/// scroll, bare skin for the armour one.
pub fn missing_gear_line(slot: Slot) -> &'static str {
    match slot {
        Slot::Body => strings::enchant_missing_armor(),
        _ => strings::enchant_missing_weapon(),
    }
}

// ---------------------------------------------------------------------------
// Monster confusion
// ---------------------------------------------------------------------------

/// Scroll of monster confusion: instead of going off now, the charm settles into
/// the reader's hands and waits ([`ConfusingTouch`]). The next blow they *land*
/// spends it, and whatever they hit reels — see
/// [`crate::combat::resolve_attack`], which is where the charge is discharged.
///
/// Reading a second one before spending the first is not wasted so much as
/// redundant: the hands can only be charged, not more charged.
pub fn charm_hands(world: &mut World, user: Entity) {
    let already = world.get::<ConfusingTouch>(user).is_some();
    if !already {
        crate::effects::lend(
            world,
            user,
            Grant::of::<ConfusingTouch>(),
            Lifetime::Permanent,
        );
    }
    spark_burst_at(world, user, Color::Magenta);
    let fresh = actor_line(
        world,
        user,
        strings::confusing_touch_fresh_player(),
        strings::confusing_touch_fresh_mob(),
    );
    let deeper = actor_line(
        world,
        user,
        strings::confusing_touch_deeper_player(),
        strings::confusing_touch_deeper_mob(),
    );
    let msg = match already {
        true => deeper,
        false => fresh,
    };
    world.resource_mut::<GameLog>().add(msg);
}

/// Spends a charged [`ConfusingTouch`] on whatever `attacker` just landed a blow
/// on: the charm passes into the victim and the hands go dark again. A no-op for
/// an attacker whose hands were never charged, which is every attacker in the
/// dungeon that has not read the scroll.
///
/// Lives here rather than in `crate::combat` because *what the charm does* is
/// the scroll's business; combat only knows when a blow landed.
pub fn discharge_confusing_touch(world: &mut World, attacker: Entity, victim: Entity) {
    if world.get::<ConfusingTouch>(attacker).is_none() {
        return;
    }
    crate::effects::revoke(world, attacker, Grant::of::<ConfusingTouch>());
    spark_burst_at(world, victim, Color::Magenta);
    confuse(
        world,
        victim,
        strings::confusing_touch_discharge_player(),
        LogCategory::Plain,
        strings::confusing_touch_discharge_mob(),
    );
}

// ---------------------------------------------------------------------------
// Hold monster
// ---------------------------------------------------------------------------

/// Scroll of hold monster: everything in sight is rooted where it stands for
/// [`HOLD_TURNS`] turns ([`crate::effects::Rooted`]). A held monster is pinned, not
/// helpless — walk into its reach and it still bites — so what the scroll buys
/// is the room to leave, or the range to shoot from.
pub fn hold_in_view(world: &mut World, user: Entity) {
    let caught = hostiles_in_view(world, user);
    for &t in &caught {
        snare(world, t, Grant::of::<Rooted>(), HOLD_TURNS);
    }
    mark_conditions(world, &caught, '#', Color::Cyan);
    let msg = match caught.is_empty() {
        true => strings::hold_monster_none(),
        false => strings::hold_monster_some(),
    };
    world.resource_mut::<GameLog>().add(msg.to_string());
}

// ---------------------------------------------------------------------------
// Sleep
// ---------------------------------------------------------------------------

/// Scroll of sleep: a drowsiness that rolls out over everything in sight and
/// drops it for [`SLEEP_TURNS`] turns — most of the time. On a
/// [`SLEEP_BACKFIRE_CHANCE`] roll the words turn in the reader's mouth and put
/// *them* out instead, which is the whole character of the scroll: a panic
/// button that is occasionally the emergency.
///
/// A sleeper is helpless, not merely pinned — no action of any kind until it
/// wears off — so this is the one scroll that hands out free kills, in either
/// direction.
pub fn read_sleep(world: &mut World, user: Entity) {
    let backfires = world
        .resource_mut::<GameRng>()
        .0
        .gen_bool(SLEEP_BACKFIRE_CHANCE);
    if backfires {
        sleep_the_reader(world, user);
        return;
    }
    let caught = hostiles_in_view(world, user);
    for &t in &caught {
        snare(world, t, Grant::of::<Asleep>(), SLEEP_TURNS);
    }
    mark_conditions(world, &caught, 'z', Color::Blue);
    let msg = match caught.is_empty() {
        true => strings::sleep_scroll_none(),
        false => strings::sleep_scroll_some(),
    };
    world.resource_mut::<GameLog>().add(msg.to_string());
}

/// The backfire: the reader reads themselves to sleep.
fn sleep_the_reader(world: &mut World, user: Entity) {
    snare(world, user, Grant::of::<Asleep>(), SLEEP_TURNS);
    if let Some((x, y)) = tile_of(world, user) {
        if let Some(mut fx) = world.get_resource_mut::<Particles>() {
            fx.condition_mark(x, y, 'z', Color::Blue, 0.0);
        }
    }
    let msg = actor_line(
        world,
        user,
        strings::sleep_backfire_player(),
        strings::sleep_backfire_mob(),
    );
    world.resource_mut::<GameLog>().add(msg);
}

// ---------------------------------------------------------------------------
// Mundane detection
// ---------------------------------------------------------------------------

/// Scroll of mundane detection: the mundane half of a floor's contents —
/// everything a potion of magic detection would sniff past as beneath its notice
/// — is [`crate::Detected`] where it lies, drawn dimly until the reader leaves
/// the floor, and turned up if it was stashed
/// ([`super::potions::detect_item`]).
///
/// The two detections divide the floor exactly between them
/// ([`worth_detecting`] is the line), with one deliberate exception: the Element
/// of Yoord shows up for both. It is the run. No sense that reaches across a
/// floor is going to miss it on a technicality about what counts as magic.
///
/// Like the potions, it is only worth anything to the player: a monster that
/// reads one aloud has learned where the coins are and no way to care.
pub fn detect_mundane_items(world: &mut World, user: Entity) {
    if world.get::<Player>(user).is_none() {
        world
            .resource_mut::<GameLog>()
            .add(strings::food_detection_not_player());
        return;
    }
    let loose: Vec<Entity> = world
        .query_filtered::<Entity, (With<Item>, With<Position>)>()
        .iter(world)
        .collect();
    let found: Vec<Entity> = loose
        .into_iter()
        .filter(|&e| is_the_relic(world, e) || !worth_detecting(world, e))
        .collect();
    for item in &found {
        super::potions::detect_item(world, *item);
    }
    spark_burst_at(world, user, Color::Green);
    let msg = match found.is_empty() {
        true => strings::food_detection_none(),
        false => strings::food_detection_some(),
    };
    world.resource_mut::<GameLog>().add(msg.to_string());
}

// ---------------------------------------------------------------------------
// Recharging, protection, inner flame
// ---------------------------------------------------------------------------

/// Scroll of recharging: [`RECHARGE_STEP`] more in every wand `user` carries,
/// never past [`RECHARGE_CAP`] and never lowering one that is already there.
pub fn recharging(world: &mut World, user: Entity) {
    let carried = world
        .get::<Backpack>(user)
        .map(|bp| bp.items.clone())
        .unwrap_or_default();
    let mut found = false;
    for item in carried {
        if world.get::<Wand>(item).is_none() {
            continue;
        }
        if let Some(mut battery) = world.get_mut::<Battery>(item) {
            found = true;
            let topped = (battery.charges + RECHARGE_STEP).min(RECHARGE_CAP);
            battery.charges = battery.charges.max(topped);
        }
    }
    let line = match found {
        true => strings::scroll_recharged(),
        false => strings::scroll_recharge_nothing(),
    };
    world.resource_mut::<GameLog>().add(line.to_string());
}

/// Scroll of protection: no damage at all for [`PROTECTION_TURNS`] turns
/// ([`Protected`]).
pub fn protection(world: &mut World, user: Entity) {
    lend(
        world,
        user,
        Grant::of::<Protected>(),
        Lifetime::Turns(PROTECTION_TURNS),
    );
    let line = strings::scroll_protection_cast(PROTECTION_TURNS);
    world.resource_mut::<GameLog>().add(line);
}

/// Scroll of inner flame: every hostile in view will burst when it dies
/// ([`ExplodesOnDeath`]). Held for the floor, which is as long as they live.
pub fn inner_flame(world: &mut World, user: Entity) {
    let watchers = hostiles_in_view(world, user);
    let line = match watchers.is_empty() {
        true => strings::scroll_inner_flame_nobody(),
        false => strings::scroll_inner_flame_marks(),
    };
    for watcher in watchers {
        lend(
            world,
            watcher,
            Grant::of::<ExplodesOnDeath>(),
            Lifetime::Floor,
        );
    }
    world.resource_mut::<GameLog>().add(line.to_string());
}

/// Moves `user` to the stair, saying only that there is none when it cannot.
/// Returns whether it moved. The stair's own tile if nothing stands on it,
/// else a free one beside it.
pub fn move_to_stair(world: &mut World, user: Entity, up: bool) -> bool {
    use crate::map::{Map, TileType};
    let want = if up {
        TileType::Upstairs
    } else {
        TileType::Downstairs
    };
    let none = |world: &mut World| {
        world
            .resource_mut::<GameLog>()
            .add(strings::scroll_no_stair().to_string());
        false
    };
    let Some(stair) = crate::map::find_tile(&world.resource::<Map>().tiles, want) else {
        return none(world);
    };
    let at = Position {
        x: stair.0,
        y: stair.1,
    };
    let occupied = crate::helpers::mob_at(world, at).is_some()
        || world
            .query_filtered::<&Position, With<Player>>()
            .iter(world)
            .any(|p| *p == at);
    let tile = match occupied {
        false => Some(stair),
        true => crate::helpers::free_adjacent_tile(world, at),
    };
    let Some(tile) = tile else {
        return none(world);
    };
    move_reader_to(world, user, tile);
    true
}
