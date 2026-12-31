//! Turns a keypress into a turn: the whole input state machine, and the three
//! things that can drive it besides a human at the keyboard.
//!
//! [`process_input_and_update`] blocks for one key and hands it to
//! [`dispatch_key`], which routes through the `--MORE--` gate and whichever
//! modal (pack, spells, targeting, quit prompt) is open before falling
//! through to [`handle_movement_input`]. [`auto_explore_step`],
//! [`travel_cursor_step`] and [`fast_move_run`] are the other three ways a
//! turn gets taken, each called by the main loop in place of a blocking read
//! while its own flag is set.

use std::time::Duration;

use crate::input::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, poll, read};
use bevy_ecs::prelude::*;
use bevy_ecs::schedule::Schedule;

use crate::constants::timing::TRAVEL_BLINK_MS;
use crate::screen::MAP_TOP;
use models::*;
use models::{GameState, components::GameLog};

/// The direction of a Shift + movement-key press, for NetHack-style running.
/// Accepts the shifted vi keys (`H J K L Y U B N`), Shift + arrow keys, and
/// Shift + a numpad direction (a numpad digit never changes character under
/// Shift the way a letter does, so it only reads as a run when the modifier
/// comes through on the key event itself). `None` for anything else.
///
/// Shifted WASD does not run: `w`, `a`, `s` and `d` are commands (see
/// [`handle_movement_input`]), and a scheme whose *shifted* half still steered
/// would be a trap.
fn run_direction(code: KeyCode, mods: KeyModifiers) -> Option<(i16, i16)> {
    match code {
        KeyCode::Char('K') => Some((0, -1)),
        KeyCode::Char('J') => Some((0, 1)),
        KeyCode::Char('H') => Some((-1, 0)),
        KeyCode::Char('L') => Some((1, 0)),
        KeyCode::Char('Y') => Some((-1, -1)),
        KeyCode::Char('U') => Some((1, -1)),
        KeyCode::Char('B') => Some((-1, 1)),
        KeyCode::Char('N') => Some((1, 1)),
        KeyCode::Up if mods.contains(KeyModifiers::SHIFT) => Some((0, -1)),
        KeyCode::Down if mods.contains(KeyModifiers::SHIFT) => Some((0, 1)),
        KeyCode::Left if mods.contains(KeyModifiers::SHIFT) => Some((-1, 0)),
        KeyCode::Right if mods.contains(KeyModifiers::SHIFT) => Some((1, 0)),
        KeyCode::Char('8') if mods.contains(KeyModifiers::SHIFT) => Some((0, -1)),
        KeyCode::Char('2') if mods.contains(KeyModifiers::SHIFT) => Some((0, 1)),
        KeyCode::Char('4') if mods.contains(KeyModifiers::SHIFT) => Some((-1, 0)),
        KeyCode::Char('6') if mods.contains(KeyModifiers::SHIFT) => Some((1, 0)),
        KeyCode::Char('7') if mods.contains(KeyModifiers::SHIFT) => Some((-1, -1)),
        KeyCode::Char('9') if mods.contains(KeyModifiers::SHIFT) => Some((1, -1)),
        KeyCode::Char('1') if mods.contains(KeyModifiers::SHIFT) => Some((-1, 1)),
        KeyCode::Char('3') if mods.contains(KeyModifiers::SHIFT) => Some((1, 1)),
        _ => None,
    }
}

/// Whether the player currently carries the [`Confused`] condition.
fn player_confused(world: &mut World) -> bool {
    world
        .query_filtered::<(), (With<Player>, With<Confused>)>()
        .iter(world)
        .next()
        .is_some()
}

/// The player entity, if one exists.
fn player_entity_opt(world: &mut World) -> Option<Entity> {
    world
        .query_filtered::<Entity, With<Player>>()
        .iter(world)
        .next()
}

/// The player entity. Panics if there is none — by the time input is handled
/// there always is one.
fn player_entity(world: &mut World) -> Entity {
    player_entity_opt(world).expect("player entity exists during input handling")
}

/// One Tab press: close on — or strike — the weakest foe in sight. Each of the
/// refusals bows out early with its own line; only the last path spends a turn.
/// Returns whether the turn was consumed.
///
/// A launcher in hand changes the whole shape of the press: see
/// [`ranged_auto_fight`]. It never falls back to the walk-and-strike path
/// below — a bow means Tab either shoots or refuses, on the theory that a
/// player who drew a bow did not mean to go melee it.
fn auto_fight_turn(world: &mut World) -> bool {
    if player_confused(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::too_confused_right_now());
        return false;
    }
    if player_too_injured(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::too_injured_now());
        return false;
    }
    let player = player_entity(world);
    if wielded_launcher(world, player).is_some() || wielded_returner(world, player).is_some() {
        return ranged_auto_fight(world, player);
    }
    let Some(target) = auto_fight_target(world) else {
        world
            .resource_mut::<GameLog>()
            .add(strings::nothing_to_fight());
        return false;
    };
    match fight_step(world, target) {
        Some((dx, dy)) => {
            world.resource_mut::<GameLog>().unread.clear();
            models::queue_step(world, dx, dy)
        }
        None => {
            world
                .resource_mut::<GameLog>()
                .add(strings::cant_reach_it());
            false
        }
    }
}

/// Tab, with a launcher wielded: fire the first matching projectile at the
/// auto-fight target instead of walking toward it; with a [`Returns`] weapon
/// wielded, throw the weapon itself. Refuses — no turn spent — when there's
/// nothing to shoot at, nothing left to shoot with, or the shot to the target
/// isn't clear; it never falls back to closing the distance by hand.
fn ranged_auto_fight(world: &mut World, player: Entity) -> bool {
    let Some(target) = auto_fight_target(world) else {
        world
            .resource_mut::<GameLog>()
            .add(strings::nothing_to_fight());
        return false;
    };
    let Some(item) = wielded_returner(world, player).or_else(|| first_matching_ammo(world, player))
    else {
        world.resource_mut::<GameLog>().add(strings::out_of_ammo());
        return false;
    };
    let target_pos = *world.get::<Position>(target).unwrap();
    let player_pos = *world.get::<Position>(player).unwrap();
    if chebyshev(player_pos, target_pos) > throw_reach(world, player, item) {
        world.resource_mut::<GameLog>().add(strings::out_of_range());
        return false;
    }
    if !has_clear_shot(world, target) {
        world
            .resource_mut::<GameLog>()
            .add(strings::no_clear_shot());
        return false;
    }

    if !models::queue_throw(world, player, item, target_pos) {
        return false;
    }
    world.resource_mut::<GameLog>().unread.clear();
    true
}

/// Handles one tick of player input: forfeits the turn if the player is
/// incapacitated, otherwise blocks on a key and applies it. Returns whether a
/// turn was spent, so the caller knows to let the monsters act.
pub fn process_input_and_update(world: &mut World) -> std::io::Result<bool> {
    let more_pending = {
        let width = world.resource::<CommandBar>().log_width();
        let log = world.resource::<GameLog>();
        log_view(&log.unread, width).2
    };
    if !more_pending && player_incapacitated(world) {
        return Ok(true);
    }

    crate::ready::signal_ready()?;
    match read()? {
        Event::Key(key) => dispatch_key(world, key),
        Event::Mouse(m) => dispatch_mouse(world, m),
    }
}

/// Everything [`process_input_and_update`] does once it is holding a key:
/// Ctrl+C, the rule that no other Ctrl key does anything (Ctrl+Alt is how
/// Windows reports AltGr, so it passes), the `--MORE--` gate, the universal
/// escape hatch, and whichever menu, prompt or reticle has the keyboard.
///
/// Split out from the read so the whole modal stack can be exercised without a
/// terminal — `read()` blocks, and a state machine that can only be tested by
/// a person pressing keys is a state machine nobody tests. Everything above
/// this line needs a real keyboard; nothing below it does.
pub(crate) fn dispatch_key(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        world.resource_mut::<GameState>().is_running = false;
        return Ok(false);
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT) {
        return Ok(false);
    }

    let width = world.resource::<CommandBar>().log_width();
    let more = {
        let log = world.resource::<GameLog>();
        log_view(&log.unread, width).2
    };
    let spirit_menu = world.resource::<OfferMenu>().open || world.resource::<BarterMenu>().open;
    if more && !spirit_menu {
        if key.code == KeyCode::Char(' ') || key.code == KeyCode::Enter {
            acknowledge(&mut world.resource_mut::<GameLog>().unread, width);
        }
        return Ok(false);
    }

    let escape_hatch = matches!(key.code, KeyCode::Char('x') | KeyCode::Char('X'));
    if escape_hatch && close_all_modals(world) {
        return Ok(false);
    }

    if world.resource::<HelpMenu>().open {
        world.resource_mut::<HelpMenu>().open = false;
        return Ok(false);
    }

    if world.resource::<ItemInfo>().open {
        world.resource_mut::<ItemInfo>().open = false;
        return Ok(false);
    }

    if world.resource::<QuitPrompt>().open {
        return Ok(answer_quit_prompt(world, key));
    }
    if world.resource::<TargetingState>().active {
        return handle_targeting_input(world, key);
    }
    if world.resource::<PackIsOpen>().open {
        return handle_inventory_input(world, key);
    }
    if world.resource::<SpellsMenu>().open {
        return handle_spells_input(world, key);
    }
    if world.resource::<OfferMenu>().open {
        return handle_offer_input(world, key);
    }
    if world.resource::<BarterMenu>().open {
        return handle_barter_input(world, key);
    }
    handle_movement_input(world, key)
}

/// Whether any menu, prompt or aiming reticle has the keyboard. A paralysed
/// player's lost turn is not rolled over one: browsing a menu spends no time.
fn modal_open(world: &World) -> bool {
    world.resource::<TargetingState>().active
        || world.resource::<PackIsOpen>().open
        || world.resource::<SpellsMenu>().open
        || world.resource::<OfferMenu>().open
        || world.resource::<BarterMenu>().open
        || world.resource::<QuitPrompt>().open
        || world.resource::<HelpMenu>().open
        || world.resource::<ItemInfo>().open
}

/// Slams every modal shut and returns to plain movement. Returns whether
/// anything was actually open (so a bare `x` on the map doesn't eat the
/// keypress movement would otherwise want).
fn close_all_modals(world: &mut World) -> bool {
    let mut closed = false;
    let mut ts = world.resource_mut::<TargetingState>();
    if ts.active {
        ts.active = false;
        ts.item = None;
        ts.throwing = false;
        ts.spell_effect = None;
        ts.looking = false;
        ts.reach_attack = false;
        closed = true;
    }
    let mut pack = world.resource_mut::<PackIsOpen>();
    if pack.open {
        pack.close();
        closed = true;
    }
    let mut menu = world.resource_mut::<SpellsMenu>();
    if menu.open {
        menu.open = false;
        closed = true;
    }
    let mut offer = world.resource_mut::<OfferMenu>();
    if offer.open {
        offer.open = false;
        offer.options.clear();
        closed = true;
    }
    if world.resource::<BarterMenu>().open {
        cancel_barter(world);
        closed = true;
    }
    let mut quit = world.resource_mut::<QuitPrompt>();
    if quit.open {
        quit.open = false;
        closed = true;
    }
    let mut help = world.resource_mut::<HelpMenu>();
    if help.open {
        help.open = false;
        closed = true;
    }
    let mut info = world.resource_mut::<ItemInfo>();
    if info.open {
        info.open = false;
        closed = true;
    }
    closed
}

/// A keypress while "Really quit?" is up: `y` (or the language's own yes key,
/// [`strings::quit_yes_key`]) ends the run, `n` or `Esc` goes
/// back to the dungeon, and anything else is ignored rather than guessed at.
/// Never spends a turn. (`x` and `X` also cancel, via `close_all_modals`
/// upstream — the prompt is a modal like any other.)
fn answer_quit_prompt(world: &mut World, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(c) if [strings::quit_yes_key(), 'y'].contains(&c.to_ascii_lowercase()) => {
            world.resource_mut::<QuitPrompt>().open = false;
            world.resource_mut::<GameState>().is_running = false;
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
            world.resource_mut::<QuitPrompt>().open = false;
        }
        _ => {}
    }
    false
}

/// The key a `keymap.txt` line makes of a pressed one. Only the two handlers
/// that read commands call it; menus keep their printed labels.
fn remap_key(world: &World, mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code
        && let Some(keymap) = world.get_resource::<models::KeyMap>()
    {
        key.code = KeyCode::Char(keymap.apply(c));
    }
    key
}

/// A keypress while the aiming reticle is up: move it, jump it to the next
/// interesting thing in view, fire it, or cancel.
fn handle_targeting_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let key = remap_key(world, key);
    let mut cancel = false;
    let mut confirm = false;
    let mut cycle = false;
    let mut dx = 0i16;
    let mut dy = 0i16;
    match key.code {
        KeyCode::Esc => cancel = true,
        KeyCode::Enter | KeyCode::Char(' ') => confirm = true,
        KeyCode::Tab => cycle = true,
        KeyCode::Char('?') if world.resource::<TargetingState>().looking => {
            let ts = world.resource::<TargetingState>();
            let at = Position {
                x: ts.cursor_x as u16,
                y: ts.cursor_y as u16,
            };
            open_tile_info(world, at);
        }
        KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('8') => dy = -1,
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('2') => dy = 1,
        KeyCode::Char('h') | KeyCode::Left | KeyCode::Char('4') => dx = -1,
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Char('6') => dx = 1,
        KeyCode::Char('y') | KeyCode::Char('7') => (dx, dy) = (-1, -1),
        KeyCode::Char('u') | KeyCode::Char('9') => (dx, dy) = (1, -1),
        KeyCode::Char('b') | KeyCode::Char('1') => (dx, dy) = (-1, 1),
        KeyCode::Char('n') | KeyCode::Char('3') => (dx, dy) = (1, 1),
        _ => {}
    }

    if cancel {
        let mut ts = world.resource_mut::<TargetingState>();
        ts.active = false;
        ts.item = None;
        ts.throwing = false;
        ts.spell_effect = None;
        ts.looking = false;
        ts.reach_attack = false;
        return Ok(false);
    }
    if cycle {
        return Ok(cycle_target(world));
    }
    if dx != 0 || dy != 0 {
        return Ok(spell_target_cursor(world, dx, dy));
    }
    if confirm {
        return fire_at_target(world);
    }
    Ok(false)
}

/// `Tab`, while aiming: snap the reticle to the next monster or item in the
/// player's viewshed and within the item's own reach — the same targets a
/// manual nudge could reach, just without the walk there. Wraps around, and
/// does nothing when nothing qualifies.
fn cycle_target(world: &mut World) -> bool {
    let (item, spell_effect, looking, throwing, reach_attack, cursor_x, cursor_y) = {
        let ts = world.resource::<TargetingState>();
        (
            ts.item,
            ts.spell_effect,
            ts.looking,
            ts.throwing,
            ts.reach_attack,
            ts.cursor_x,
            ts.cursor_y,
        )
    };
    let player = player_entity(world);
    let max_range = aim_range(
        world,
        player,
        item,
        spell_effect,
        looking,
        throwing,
        reach_attack,
    );

    let mut candidates = reticle_targets(world, player, max_range, item, spell_effect, throwing);
    if candidates.is_empty() {
        return false;
    }
    candidates.sort_unstable_by_key(|&(x, y)| (y, x));
    candidates.dedup();

    let current = (cursor_x as u16, cursor_y as u16);
    let next = candidates
        .iter()
        .position(|&c| c == current)
        .map_or(0, |i| (i + 1) % candidates.len());
    let (nx, ny) = candidates[next];
    {
        let mut ts = world.resource_mut::<TargetingState>();
        ts.cursor_x = nx as i16;
        ts.cursor_y = ny as i16;
    }
    announce_look(world)
}

/// Every tile [`cycle_target`] can land on: a monster or item in `player`'s
/// view, within `max_range`, off the player's own tile, and not a monster the
/// wand or spell would be wasted on. A [`Hidden`] thing is left out.
fn reticle_targets(
    world: &mut World,
    player: Entity,
    max_range: i32,
    item: Option<Entity>,
    spell_effect: Option<&'static SpellDef>,
    throwing: bool,
) -> Vec<(u16, u16)> {
    let player_pos = *world.get::<Position>(player).unwrap();
    let visible = world.get::<Viewshed>(player).unwrap().visible_tiles.clone();
    let mut q =
        world.query_filtered::<(Entity, &Position, Option<&Mob>, Option<&Item>), Without<Hidden>>();
    let in_reach: Vec<(Entity, u16, u16, bool)> = q
        .iter(world)
        .filter(|(_, pos, mob, thing)| {
            (mob.is_some() || thing.is_some())
                && (pos.x, pos.y) != (player_pos.x, player_pos.y)
                && visible.contains(&(pos.x, pos.y))
                && chebyshev(player_pos, **pos) <= max_range
        })
        .map(|(e, pos, mob, _)| (e, pos.x, pos.y, mob.is_some()))
        .collect();
    in_reach
        .into_iter()
        .filter(|&(e, .., is_mob)| !(is_mob && wasted_on(world, item, spell_effect, throwing, e)))
        .map(|(_, x, y, _)| (x, y))
        .collect()
}

/// A directional key while aiming: nudge the reticle one tile, but only onto a
/// tile that is both in view and inside the reticle's reach.
fn spell_target_cursor(world: &mut World, dx: i16, dy: i16) -> bool {
    let (cx, cy) = {
        let ts = world.resource::<TargetingState>();
        (ts.cursor_x, ts.cursor_y)
    };
    aim_cursor_to(world, cx.saturating_add(dx), cy.saturating_add(dy))
}

/// Moves the reticle onto `(new_x, new_y)` if that tile is in view and inside
/// the reticle's reach; keys and mouse clicks both come through here.
fn aim_cursor_to(world: &mut World, new_x: i16, new_y: i16) -> bool {
    let (item, spell_effect, looking, throwing, reach_attack) = {
        let ts = world.resource::<TargetingState>();
        (
            ts.item,
            ts.spell_effect,
            ts.looking,
            ts.throwing,
            ts.reach_attack,
        )
    };

    let player = player_entity(world);
    let player_pos = *world.get::<Position>(player).unwrap();
    let visible = world.get::<Viewshed>(player).unwrap().visible_tiles.clone();
    let max_range = aim_range(
        world,
        player,
        item,
        spell_effect,
        looking,
        throwing,
        reach_attack,
    );

    let distance = (new_x - player_pos.x as i16)
        .abs()
        .max((new_y - player_pos.y as i16).abs());
    let in_view = visible.contains(&(new_x as u16, new_y as u16));
    if distance > max_range as i16 || !in_view {
        return false;
    }
    {
        let mut ts = world.resource_mut::<TargetingState>();
        ts.cursor_x = new_x;
        ts.cursor_y = new_y;
    }
    announce_look(world)
}

/// While looking, reads out whatever the reticle now sits on — called after
/// every cursor move (arrow keys, `Tab`) as well as the moment `;` opens it,
/// so `;` then `Tab Tab Tab` reads off everything in view with no `Enter`
/// needed in between. A no-op for every other reticle purpose; those only
/// ever announce on confirm ([`fire_at_target`]).
fn announce_look(world: &mut World) -> bool {
    let (looking, cx, cy) = {
        let ts = world.resource::<TargetingState>();
        (ts.looking, ts.cursor_x, ts.cursor_y)
    };
    if !looking {
        return false;
    }
    let target = Position {
        x: cx as u16,
        y: cy as u16,
    };
    for line in describe_target(world, target) {
        world.resource_mut::<GameLog>().add(line);
    }
    meet_its_eyes(world, target)
}

/// Looking is not free when the thing you are looking at looks back.
///
/// A medusa petrifies whoever turns their attention on it, and `;` is turning
/// your attention on it — the reticle is the player's eyes, and a reticle that
/// could rest on a gorgon in perfect safety would be a way to scout the floor
/// that nothing else in the game offers. So look mode fires
/// [`models::Moment::OnTargeted`] exactly as a swing or a zap does; it is the
/// fifth path through that moment and it costs one line here.
///
/// Reports whether the turn went with it. When it did, the reticle closes:
/// you are not still browsing the room.
fn meet_its_eyes(world: &mut World, target: Position) -> bool {
    let Some(seen) = models::mob_at(world, target) else {
        return false;
    };
    if !models::answers_being_looked_at(world, seen) {
        return false;
    }
    let player = player_entity(world);
    if !models::fire_on_targeted(world, player, seen) {
        return false;
    }
    world.resource_mut::<GameLog>().add(strings::well_played());
    let mut ts = world.resource_mut::<TargetingState>();
    ts.active = false;
    ts.looking = false;
    true
}

/// How far the reticle reaches: a look can range over the whole viewshed (the
/// `in_view` check does the real work of bounding it), an active spell reaches
/// as far as its own [`SpellDef::range`](models::SpellDef::range), a throw goes
/// an arm's length — or a launcher's, when what's aimed is ammunition for the
/// bow in hand — a zapped item as far as its own [`Ranged`], and anything with
/// none of those, a bare 8.
fn aim_range(
    world: &World,
    thrower: Entity,
    item: Option<Entity>,
    spell_effect: Option<&'static SpellDef>,
    looking: bool,
    throwing: bool,
    reach_attack: bool,
) -> i32 {
    if looking {
        return (MAP_WIDTH as i32).max(MAP_HEIGHT as i32);
    }
    if let Some(spell) = spell_effect {
        return spell.range;
    }
    if throwing {
        return item.map_or(THROW_RANGE, |i| throw_reach(world, thrower, i));
    }
    if reach_attack {
        return item.and_then(|i| world.get::<Reach>(i)).map_or(1, |r| r.0);
    }
    item.and_then(|i| world.get::<Ranged>(i))
        .map_or(8, |r| r.range)
}

/// Enter/Space while aiming: a look just reads the tile and closes (no turn,
/// and it's the one reticle purpose allowed on the player's own tile); a spell
/// queues itself directly, nothing to pull from a pack; anything else pulls
/// the item from the pack and hands it to the throw or use queue. A shot at
/// the player's own tile is refused for every purpose but looking.
fn fire_at_target(world: &mut World) -> std::io::Result<bool> {
    let (tx, ty, item_entity, spell_effect, looking, throwing, reach_attack) = {
        let mut ts = world.resource_mut::<TargetingState>();
        ts.active = false;
        let grabbed = (
            ts.cursor_x,
            ts.cursor_y,
            ts.item,
            ts.spell_effect,
            ts.looking,
            ts.throwing,
            ts.reach_attack,
        );
        ts.item = None;
        ts.spell_effect = None;
        ts.looking = false;
        ts.throwing = false;
        ts.reach_attack = false;
        grabbed
    };
    let player = player_entity(world);
    let target = Position {
        x: tx as u16,
        y: ty as u16,
    };

    if looking {
        return Ok(false);
    }

    let at_self = world
        .get::<Position>(player)
        .is_some_and(|p| p.x == target.x && p.y == target.y);
    if at_self {
        world
            .resource_mut::<GameLog>()
            .add(strings::great_idea_but_no());
        return Ok(false);
    }

    if reach_attack {
        let Some(weapon) = item_entity else {
            return Ok(false);
        };
        models::queue_reach_attack(world, weapon, target);
        return Ok(true);
    }

    if let Some(spell) = spell_effect {
        return Ok(models::queue_cast(world, player, spell, target));
    }

    let Some(item) = item_entity else {
        return Ok(false);
    };
    if throwing {
        return Ok(models::queue_throw(world, player, item, target));
    }
    Ok(models::queue_use(world, player, item, Some(target)))
}

/// `;`: open the aiming reticle in look mode — the one reticle purpose that
/// queues nothing and spends no turn, confirmed by [`fire_at_target`].
fn begin_look(world: &mut World) -> std::io::Result<bool> {
    let player = player_entity(world);
    open_reticle_for(world, player, None, None, true, false, false);
    Ok(announce_look(world))
}

/// Everything the player can see on `target`, in the order a look reads it:
/// creatures, then items, then revealed traps. A [`Hidden`] thing is left out.
fn things_at(world: &mut World, target: Position) -> Vec<Entity> {
    let mut q = world.query::<(Entity, &Position)>();
    let here: Vec<Entity> = q
        .iter(world)
        .filter(|(_, p)| **p == target)
        .map(|(e, _)| e)
        .filter(|&e| world.get::<Hidden>(e).is_none())
        .collect();
    let kinds: [fn(&World, Entity) -> bool; 3] = [
        |w, e| w.get::<Mob>(e).is_some() || w.get::<Player>(e).is_some(),
        |w, e| w.get::<Item>(e).is_some(),
        |w, e| w.get::<Trap>(e).is_some(),
    ];
    kinds
        .iter()
        .flat_map(|is| here.iter().copied().filter(|&e| is(world, e)))
        .collect()
}

/// `?` on the look reticle, and a look click: opens the Info popup on
/// everything on `target` — each thing's name and numbers, and what a
/// creature has on, laid out as the pack's Info row lays out an item. Opens
/// nothing on bare floor.
fn open_tile_info(world: &mut World, target: Position) {
    let mut lines: Vec<String> = Vec::new();
    for e in things_at(world, target) {
        let mut block = vec![models::with_article(world, e)];
        block.extend(models::tile_info(world, e));
        for worn in models::equipped_items(world, e) {
            block.push(String::new());
            block.extend(models::item_info(world, worn));
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(block);
    }
    if lines.is_empty() {
        return;
    }
    let mut info = world.resource_mut::<ItemInfo>();
    info.lines = lines;
    info.open = true;
}

/// What `Look` reads off the aimed tile: whichever monster or item is
/// standing there (a monster wins over something lying under it), or —
/// failing that — an already-revealed trap, or nothing at all, which logs
/// nothing: the reticle already shows bare floor. A [`Hidden`]
/// thing is passed over exactly as it is for every other purpose in the game:
/// looking is not a way to cheat a search.
///
/// Whatever it is wearing rides along in the same line — `"You see a centaur
/// (w. a short bow)."` ([`models::worn_tag`]). The sighting line leaves it out;
/// look is where gear gets read.
///
/// A monster gets a line of its own after the sighting: every notable move,
/// immunity or on-hit trick it carries, `"Beware: flying; spellcasting."`. Every creature in
/// the dungeon is a they, whatever it is — a dungeon has no business guessing
/// at what lives in it, and "its" for the ones without the wits to use items
/// was a distinction the player never asked for.
fn describe_target(world: &mut World, target: Position) -> Vec<String> {
    let Some(seen) = things_at(world, target).first().copied() else {
        return Vec::new();
    };

    let mut lines = vec![strings::you_see(
        &models::with_article(world, seen),
        &models::worn_tag(world, seen),
    )];
    if world.get::<Mob>(seen).is_some() {
        let dangers = models::dangers_of(world, seen);
        if !dangers.is_empty() {
            lines.push(strings::beware(&dangers));
        }
    }
    lines
}

/// A keypress while the pack is open: routed to the action modal (Use / Drop /
/// Throw / Info) when one is up, otherwise to the item list underneath it.
fn handle_inventory_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let (selected, action_mode, action_selected) = {
        let pack = world.resource::<PackIsOpen>();
        (pack.selected, pack.action_mode, pack.action_selected)
    };
    if let Some(item_idx) = action_mode {
        return Ok(run_action_modal(world, key, item_idx, action_selected));
    }
    Ok(navigate_pack(world, key, selected))
}

/// The Use / Throw / Drop / Info modal. Returns whether the keypress spent a turn —
/// true only when it committed to a plain (non-aimed) Use or a successful Drop.
fn run_action_modal(
    world: &mut World,
    key: KeyEvent,
    item_idx: usize,
    action_selected: usize,
) -> bool {
    const ACTION_COUNT: usize = ItemAction::MENU.len();
    let mut close = false;
    let mut confirm = false;
    let mut sel = action_selected;
    match key.code {
        KeyCode::Esc => close = true,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('8') => {
            sel = (sel + ACTION_COUNT - 1) % ACTION_COUNT;
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('2') => {
            sel = (sel + 1) % ACTION_COUNT;
        }
        KeyCode::Enter | KeyCode::Char(' ') => confirm = true,
        _ => {}
    }

    {
        let mut pack = world.resource_mut::<PackIsOpen>();
        pack.action_selected = sel;
        if close || confirm {
            pack.close();
        }
    }

    if !confirm {
        return false;
    }
    let Some(player) = player_entity_opt(world) else {
        return true;
    };
    let action = ItemAction::at(sel);
    commit_item_action(world, player, item_idx, action)
}

/// Carries out `action` on the chosen item: queue a use, open the aiming
/// reticle, drop it, or open its Info popup. Returns whether a turn was spent
/// (a plain Use or a completed Drop; aiming, Info and refusals do not).
fn commit_item_action(
    world: &mut World,
    player: Entity,
    item_idx: usize,
    action: ItemAction,
) -> bool {
    let Some(item) = pack_item(world, player, item_idx) else {
        return true;
    };
    match action {
        ItemAction::Use => use_or_aim(world, player, item),
        ItemAction::Throw => {
            aim_throw(world, player, item);
            false
        }
        ItemAction::Drop => models::queue_drop(world, player, item),
        ItemAction::Info => {
            let lines = models::item_info(world, item);
            let mut info = world.resource_mut::<ItemInfo>();
            info.lines = lines;
            info.open = true;
            false
        }
    }
}

/// Use: a plain item goes straight to the use queue (turn spent); a ranged one
/// opens the aiming reticle instead (no turn); a thing that is only ever
/// thrown says so (no turn).
fn use_or_aim(world: &mut World, player: Entity, item: Entity) -> bool {
    let needs_reticle = world.get::<Ranged>(item).is_some()
        && world.get::<Wand>(item).map_or(true, |w| w.row.needs_target);
    if !needs_reticle {
        return models::queue_use(world, player, item, None);
    }
    if let Some(refusal) =
        use_refusal(world, item).or_else(|| models::toggle_refusal(world, player, item))
    {
        world.resource_mut::<GameLog>().add(refusal);
        return false;
    }
    open_reticle(world, player, item, false);
    false
}

/// Throw: the aiming reticle opens — unless something (the Element, cursed
/// worn gear) refuses to leave the hand.
fn aim_throw(world: &mut World, player: Entity, item: Entity) {
    if let Some(refusal) = throw_refusal(world, player, item) {
        world.resource_mut::<GameLog>().add(refusal);
        return;
    }
    open_reticle(world, player, item, true);
}

/// The item at pack row `idx`, or `None` if the row is out of range (the pack
/// shifted since the menu opened).
fn pack_item(world: &World, player: Entity, idx: usize) -> Option<Entity> {
    world
        .get::<Backpack>(player)
        .and_then(|pack| pack.items.get(idx).copied())
}

/// Arms the aiming reticle on `item`, centred on the player.
fn open_reticle(world: &mut World, player: Entity, item: Entity, throwing: bool) {
    open_reticle_for(world, player, Some(item), None, false, throwing, false);
}

/// Arms the aiming reticle on whichever one of an item, a spell or a plain look
/// the caller wants — exactly one of `item` / `spell_effect` / `looking` is
/// ever set, and [`fire_at_target`] is what reads the combination back apart.
/// An aim opens on [`nearest_mob`]; a look on the nearest thing `Tab` could
/// reach, gaze and all, or on the player when there is nothing else to see.
fn open_reticle_for(
    world: &mut World,
    player: Entity,
    item: Option<Entity>,
    spell_effect: Option<&'static SpellDef>,
    looking: bool,
    throwing: bool,
    reach_attack: bool,
) {
    let pos = *world.get::<Position>(player).unwrap();
    let range = aim_range(
        world,
        player,
        item,
        spell_effect,
        looking,
        throwing,
        reach_attack,
    );
    let snap = if looking {
        reticle_targets(world, player, range, None, None, false)
            .into_iter()
            .min_by_key(|&(x, y)| (chebyshev(pos, Position { x, y }), y, x))
    } else {
        nearest_mob(world, player, range, item, spell_effect, throwing)
    };
    let (cx, cy) = snap.unwrap_or((pos.x, pos.y));
    let mut ts = world.resource_mut::<TargetingState>();
    ts.active = true;
    ts.item = item;
    ts.spell_effect = spell_effect;
    ts.looking = looking;
    ts.throwing = throwing;
    ts.reach_attack = reach_attack;
    ts.cursor_x = cx as i16;
    ts.cursor_y = cy as i16;
}

/// The closest visible monster inside `max_range`, ties broken by reading
/// order so the same floor always opens the reticle on the same tile. What
/// [`open_reticle_for`] starts on; `Tab` ([`cycle_target`]) walks the rest.
/// A [`Hidden`] thing is passed over, exactly as it is everywhere else — a
/// reticle that snapped to a disguised mimic would be a way to spot one for
/// free. So is any ally, the [`Helper`] included, which `Tab` can still reach.
fn nearest_mob(
    world: &mut World,
    player: Entity,
    max_range: i32,
    item: Option<Entity>,
    spell_effect: Option<&'static SpellDef>,
    throwing: bool,
) -> Option<(u16, u16)> {
    let player_pos = *world.get::<Position>(player)?;
    let visible = world.get::<Viewshed>(player)?.visible_tiles.clone();
    let mut q = world.query_filtered::<(Entity, &Position, &Faction), (
        With<Mob>,
        Without<Hidden>,
        Without<models::IceCube>,
    )>();
    let foes: Vec<(Entity, Position)> = q
        .iter(world)
        .filter(|(.., f)| **f != Faction::Ally)
        .map(|(e, p, _)| (e, *p))
        .collect();
    foes.into_iter()
        .filter(|&(e, p)| {
            (p.x, p.y) != (player_pos.x, player_pos.y)
                && visible.contains(&(p.x, p.y))
                && chebyshev(player_pos, p) <= max_range
                && !wasted_on(world, item, spell_effect, throwing, e)
        })
        .min_by_key(|&(_, p)| (chebyshev(player_pos, p), p.y, p.x))
        .map(|(_, p)| (p.x, p.y))
}

/// Whether the wand or spell under the reticle would do nothing to `target`
/// ([`models::wand_wasted_on`], [`SpellDef::wasted_on`]). A throw sends the
/// item as a missile, so it never counts.
fn wasted_on(
    world: &World,
    item: Option<Entity>,
    spell_effect: Option<&'static SpellDef>,
    throwing: bool,
    target: Entity,
) -> bool {
    if let Some(spell) = spell_effect {
        return (spell.wasted_on)(world, target);
    }
    !throwing
        && item
            .and_then(|i| world.get::<Wand>(i))
            .is_some_and(|w| models::wand_wasted_on(world, w.row, target))
}

/// The row `dir` steps around the ring from `from`. `rows` are backpack
/// indices and `from` is normally one of them; if it isn't (the pack shifted
/// under the cursor) the highlight lands on the first row rather than nowhere.
fn step_row(rows: &[usize], from: usize, dir: isize) -> usize {
    let fallback = rows.first().copied().unwrap_or(from);
    let Some(at) = rows.iter().position(|&r| r == from) else {
        return fallback;
    };
    let next = (at as isize + dir).rem_euclid(rows.len() as isize) as usize;
    rows[next]
}

/// A keypress in the item list: move the highlight, close the pack, or act on
/// the highlighted row.
///
/// Which rows exist at all is [`PackMode`]'s business (`pack_rows`), and so is
/// what "act" means: browsing opens the Use / Throw / Drop / Info modal, every other
/// mode carries its own verb and commits on the spot. Returns whether a turn
/// was spent — only a committed Use or Drop can.
fn navigate_pack(world: &mut World, key: KeyEvent, current_selected: usize) -> bool {
    let mode = world.resource::<PackIsOpen>().mode;
    let rows = pack_rows(world, mode);
    let mut new_selected = current_selected;
    let mut close = false;
    let mut trigger = None;
    match key.code {
        KeyCode::Esc => close = true,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('8') => {
            new_selected = step_row(&rows, new_selected, -1);
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('2') => {
            new_selected = step_row(&rows, new_selected, 1);
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            trigger = rows.contains(&new_selected).then_some(new_selected);
        }
        KeyCode::Char(c) if c.is_ascii_lowercase() => {
            let idx = (c as u32 - 'a' as u32) as usize;
            trigger = rows.contains(&idx).then_some(idx);
            new_selected = trigger.unwrap_or(new_selected);
        }
        _ => {}
    }

    {
        let mut pack = world.resource_mut::<PackIsOpen>();
        pack.selected = new_selected;
        if close {
            pack.close();
        }
    }

    let Some(idx) = trigger else {
        return false;
    };
    let Some(action) = mode.action() else {
        let mut pack = world.resource_mut::<PackIsOpen>();
        pack.action_mode = Some(idx);
        pack.action_selected = 0;
        return false;
    };
    world.resource_mut::<PackIsOpen>().close();
    let Some(player) = player_entity_opt(world) else {
        return false;
    };
    commit_item_action(world, player, idx, action)
}

/// The four `Alt`+letter shortcuts into spell slots one to four. They are
/// checked before the bare letters, so `Alt`+`q` casts and `q` still quaffs;
/// any other `Alt`-held key does what it would do bare.
const SPELL_KEYS: [char; 4] = ['q', 'w', 'e', 'r'];

/// A keypress while walking the map: a run, a command, or a single step.
///
/// Movement is vi keys, arrows and the numpad. WASD is not: `a`, `d`
/// and `w` are commands (use, drop, wield), and `W` is wear.
///
/// Quitting is `Esc`, which raises the "Really quit?" prompt, or Ctrl+C, which
/// doesn't. `Esc` only gets here with no menu open, so mashing it out of a menu
/// never reaches the prompt. `x` swaps between a melee weapon and a launcher.
fn handle_movement_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let key = remap_key(world, key);
    if let Some((rdx, rdy)) = run_direction(key.code, key.modifiers) {
        return Ok(start_run(world, rdx, rdy));
    }

    let step = match key.code {
        KeyCode::Esc => {
            world.resource_mut::<QuitPrompt>().open = true;
            return Ok(false);
        }
        KeyCode::Char('x') => {
            let player = player_entity(world);
            return Ok(models::queue_swap_weapon(world, player));
        }
        KeyCode::Char(c)
            if key.modifiers.contains(KeyModifiers::ALT)
                && SPELL_KEYS.contains(&c.to_ascii_lowercase()) =>
        {
            let slot = SPELL_KEYS
                .iter()
                .position(|&k| k == c.to_ascii_lowercase())
                .unwrap();
            return fire_spell(world, slot);
        }
        KeyCode::Char('Z') => return begin_spells_menu(world),
        KeyCode::F(1) => {
            world.resource_mut::<HelpMenu>().open = true;
            return Ok(false);
        }
        KeyCode::F(2) => {
            let mut bar = world.resource_mut::<CommandBar>();
            bar.hidden = !bar.hidden;
            return Ok(false);
        }
        KeyCode::Char(';') => return begin_look(world),
        KeyCode::Char('i') => return open_pack(world, PackMode::Browse),
        KeyCode::Char('a') => return open_pack(world, PackMode::Use),
        KeyCode::Char('t') => return open_pack(world, PackMode::Throw),
        KeyCode::Char('d') => return open_pack(world, PackMode::Drop),
        KeyCode::Char('e') => return open_pack(world, PackMode::Equip),
        KeyCode::Char('q') => return open_pack(world, PackMode::Quaff),
        KeyCode::Char('r') => return open_pack(world, PackMode::Read),
        KeyCode::Char('z') => return open_pack(world, PackMode::Zap),
        KeyCode::Char('w') => return open_pack(world, PackMode::Wield),
        KeyCode::Char('W') => return open_pack(world, PackMode::Wear),
        KeyCode::Char('P') => return open_pack(world, PackMode::PutOn),
        KeyCode::Char('o') => return begin_auto_explore(world),
        KeyCode::Char('A') => {
            toggle_auto_pickup(world);
            return Ok(false);
        }
        KeyCode::Char('f') => return begin_fire(world),
        KeyCode::Char('v') => return begin_reach_attack(world),
        KeyCode::Char('T') => return Ok(models::queue_willed_teleport(world)),
        KeyCode::Char('O') => {
            open_travel_cursor(world);
            return Ok(false);
        }
        KeyCode::Tab => return Ok(auto_fight_turn(world)),
        KeyCode::Char('>') | KeyCode::Char('.') => return Ok(travel_or_use_stairs(world, true)),
        KeyCode::Char('<') | KeyCode::Char(',') => return Ok(travel_or_use_stairs(world, false)),
        KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('8') => Some((0, -1)),
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('2') => Some((0, 1)),
        KeyCode::Char('h') | KeyCode::Left | KeyCode::Char('4') => Some((-1, 0)),
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Char('6') => Some((1, 0)),
        KeyCode::Char('y') | KeyCode::Char('7') => Some((-1, -1)),
        KeyCode::Char('u') | KeyCode::Char('9') => Some((1, -1)),
        KeyCode::Char('b') | KeyCode::Char('1') => Some((-1, 1)),
        KeyCode::Char('n') | KeyCode::Char('3') => Some((1, 1)),
        _ => None,
    };

    let Some((dx, dy)) = step else {
        return Ok(false);
    };
    world.resource_mut::<GameLog>().unread.clear();
    Ok(models::queue_step(world, dx, dy))
}

/// Shift + direction: kick off a NetHack-style run, charge a creature in view,
/// or say why neither can happen. Returns whether a turn was spent, which only
/// a charge does.
fn start_run(world: &mut World, rdx: i16, rdy: i16) -> bool {
    if player_confused(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::too_confused_right_now());
        return false;
    }
    match fast_move_plan(world, rdx, rdy) {
        FastMovePlan::MonsterInSight => {
            world
                .resource_mut::<GameLog>()
                .add(strings::not_while_monster_in_sight());
        }
        FastMovePlan::ThickOfIt => {
            world
                .resource_mut::<GameLog>()
                .add(strings::cannot_charge_in_the_thick_of_it());
        }
        FastMovePlan::Charge(target) => {
            world.resource_mut::<GameLog>().unread.clear();
            return models::queue_charge(world, target);
        }
        FastMovePlan::Blocked => {
            world
                .resource_mut::<GameLog>()
                .add(strings::cant_run_that_way());
        }
        FastMovePlan::Straight => {
            world.resource_mut::<GameLog>().unread.clear();
            world.resource_mut::<FastMove>().start(rdx, rdy, None);
        }
        FastMovePlan::Travel(tile) => {
            world.resource_mut::<GameLog>().unread.clear();
            world.resource_mut::<FastMove>().start(rdx, rdy, Some(tile));
        }
    }
    false
}

/// Any of the eleven pack keys — `i` `a` `t` `d` `e` `q` `r` `z` `w` `W` `P`:
/// open the pack in `mode` with the cursor on its first row, or — when that
/// mode has no rows to show — say so and stay on the map. Never spends a turn;
/// the row that gets picked might.
fn open_pack(world: &mut World, mode: PackMode) -> std::io::Result<bool> {
    let rows = pack_rows(world, mode);
    let Some(&first) = rows.first() else {
        world.resource_mut::<GameLog>().add(mode.nothing_line());
        world.resource_mut::<PackIsOpen>().close();
        return Ok(false);
    };
    world.resource_mut::<PackIsOpen>().open_at(mode, first);
    Ok(false)
}

/// Fires (opens the aiming reticle for) spell slot `slot` of the player's
/// [`Spellset`] — `Alt`+`Q`/`W`/`E`/`R` on the map, or a row picked from the
/// `Z` menu. Refuses, no turn spent, if the slot is empty or the pool can't
/// cover it; the check here is a courtesy so the reticle never opens on a
/// spell that can only fizzle — [`models::spell_system`] checks again before it
/// actually spends the cost.
fn fire_spell(world: &mut World, slot: usize) -> std::io::Result<bool> {
    let player = player_entity(world);
    let Some(spell) = world
        .get::<Spellset>(player)
        .and_then(|m| m.slots.get(slot).copied())
    else {
        world
            .resource_mut::<GameLog>()
            .add(strings::no_spell_there());
        return Ok(false);
    };
    if !spell.needs_target() {
        let target = world
            .get::<Position>(player)
            .copied()
            .unwrap_or(Position { x: 0, y: 0 });
        return Ok(models::queue_cast(world, player, spell, target));
    }
    if !models::can_afford_spell(world, player, spell) {
        world
            .resource_mut::<GameLog>()
            .add(strings::no_magic_for_that());
        return Ok(false);
    }
    open_reticle_for(world, player, None, Some(spell), false, false, false);
    Ok(false)
}

/// `Z`: open the spells list, cursor on the first slot. Says so and stays on
/// the map rather than opening an empty menu.
fn begin_spells_menu(world: &mut World) -> std::io::Result<bool> {
    let player = player_entity(world);
    let has_any = world
        .get::<Spellset>(player)
        .is_some_and(|m| !m.slots.is_empty());
    if !has_any {
        world.resource_mut::<GameLog>().add(strings::no_spells());
        return Ok(false);
    }
    let mut menu = world.resource_mut::<SpellsMenu>();
    menu.open = true;
    menu.selected = 0;
    Ok(false)
}

/// A keypress while the `Z` spells menu is up: navigate, jump straight to a
/// slot by its row letter, confirm, or cancel. Never spends a turn itself —
/// only the reticle [`fire_spell`] opens can do that.
///
/// Rows are lettered `a`-`d`, like the pack's, and for the same reason: the
/// digits are already the numpad's directions here, and a key that navigates
/// and selects at once is a key that does the wrong one of the two.
fn handle_spells_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let player = player_entity(world);
    let row_count = world.get::<Spellset>(player).map_or(0, |m| m.slots.len());
    let slot_count = row_count.max(1);
    let selected = world.resource::<SpellsMenu>().selected;

    let mut close = false;
    let mut fire = None;
    match key.code {
        KeyCode::Esc => close = true,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('8') => {
            world.resource_mut::<SpellsMenu>().selected = (selected + slot_count - 1) % slot_count;
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('2') => {
            world.resource_mut::<SpellsMenu>().selected = (selected + 1) % slot_count;
        }
        KeyCode::Enter | KeyCode::Char(' ') => fire = Some(selected),
        KeyCode::Char(c) if c.is_ascii_lowercase() => {
            let idx = c as usize - 'a' as usize;
            if idx < row_count {
                fire = Some(idx);
            }
        }
        _ => {}
    }

    if close {
        world.resource_mut::<SpellsMenu>().open = false;
        return Ok(false);
    }
    let Some(idx) = fire else {
        return Ok(false);
    };
    world.resource_mut::<SpellsMenu>().open = false;
    fire_spell(world, idx)
}

/// A keypress while a spirit's "choose one of three" offer menu is up:
/// navigate, jump straight to a row by its letter, confirm, or cancel. A
/// spirit's melee already spent the turn that opened this menu, so
/// confirming never spends another — [`models::spirits::confirm_offer`]
/// only applies whichever option was picked.
fn handle_offer_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let row_count = world.resource::<OfferMenu>().options.len();
    let selected = world.resource::<OfferMenu>().selected;

    let mut close = false;
    let mut pick = None;
    match key.code {
        KeyCode::Esc => close = true,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('8') => {
            world.resource_mut::<OfferMenu>().selected = (selected + row_count - 1) % row_count;
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('2') => {
            world.resource_mut::<OfferMenu>().selected = (selected + 1) % row_count;
        }
        KeyCode::Enter | KeyCode::Char(' ') => pick = Some(selected),
        KeyCode::Char(c) if c.is_ascii_lowercase() => {
            let idx = c as usize - 'a' as usize;
            if idx < row_count {
                pick = Some(idx);
            }
        }
        _ => {}
    }

    if close {
        let mut menu = world.resource_mut::<OfferMenu>();
        menu.open = false;
        menu.options.clear();
        return Ok(false);
    }
    let Some(idx) = pick else {
        return Ok(false);
    };
    let choice = world.resource::<OfferMenu>().options[idx];
    let player = player_entity(world);
    confirm_offer(world, player, choice);
    let mut menu = world.resource_mut::<OfferMenu>();
    if !menu.open {
        menu.options.clear();
    }
    Ok(false)
}

/// A keypress while the barter menu is up: left/right switches columns,
/// up/down moves the cursor within one, Enter/Space toggles the row under it
/// in or out of the trade — except on the player column's trailing "confirm
/// the trade" row, which instead closes the deal via
/// [`models::spirits::confirm_barter`]. Esc backs out with nothing moved.
/// Never spends a turn: the melee that opened this already did.
fn handle_barter_input(world: &mut World, key: KeyEvent) -> std::io::Result<bool> {
    let (column, cursor, player_rows, demon_rows) = {
        let menu = world.resource::<BarterMenu>();
        (
            menu.column,
            menu.cursor,
            menu.player_side.len(),
            menu.demon_visible().len(),
        )
    };
    let row_count = match column {
        BarterColumn::Player => player_rows + 1,
        BarterColumn::Demon => demon_rows.max(1),
    };

    let mut close = false;
    let mut confirm = false;
    let mut toggle = false;
    match key.code {
        KeyCode::Esc => close = true,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('8') => {
            world.resource_mut::<BarterMenu>().cursor = (cursor + row_count - 1) % row_count;
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('2') => {
            world.resource_mut::<BarterMenu>().cursor = (cursor + 1) % row_count;
        }
        KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('4') => {
            let mut menu = world.resource_mut::<BarterMenu>();
            menu.column = BarterColumn::Player;
            menu.cursor = 0;
        }
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('6') => {
            if demon_rows > 0 {
                let mut menu = world.resource_mut::<BarterMenu>();
                menu.column = BarterColumn::Demon;
                menu.cursor = 0;
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            confirm = column == BarterColumn::Player && cursor == player_rows;
            toggle = !confirm;
        }
        _ => {}
    }

    if close {
        cancel_barter(world);
        return Ok(false);
    }
    if toggle {
        toggle_barter_selection(world);
    }
    if confirm {
        let player = player_entity(world);
        confirm_barter(world, player);
    }
    Ok(false)
}

/// `A`: flip whether auto-explore detours to pick things up, and say which way
/// it landed. A preference, not an action — no turn is spent.
fn toggle_auto_pickup(world: &mut World) {
    let enabled = {
        let mut pickup = world.resource_mut::<AutoPickup>();
        pickup.enabled = !pickup.enabled;
        pickup.enabled
    };
    let state = if enabled {
        strings::toggle_on()
    } else {
        strings::toggle_off()
    };
    world
        .resource_mut::<GameLog>()
        .add(strings::auto_pickup_state(state));
}

/// `f`: fire the wielded launcher's first matching projectile — a shortcut for
/// the pack's `i` → item → Throw path when what's in hand is a
/// launcher. Opens the aiming reticle exactly as that path does, pre-loaded
/// with the first missile in the pack that fits it; Enter/Space looses it via
/// the ordinary [`fire_at_target`]. A [`Returns`] weapon in hand is thrown
/// instead ([`aim_returner`]).
fn begin_fire(world: &mut World) -> std::io::Result<bool> {
    let player = player_entity(world);
    if let Some(weapon) = wielded_returner(world, player) {
        return aim_returner(world, player, weapon);
    }
    if wielded_launcher(world, player).is_none() {
        world
            .resource_mut::<GameLog>()
            .add(strings::not_wielding_launcher());
        return Ok(false);
    }
    let Some(item) = first_matching_ammo(world, player) else {
        let noun = ammo_noun(world, player);
        world
            .resource_mut::<GameLog>()
            .add(strings::no_ammo_to_fire(&noun));
        return Ok(false);
    };
    if let Some(refusal) = throw_refusal(world, player, item) {
        world.resource_mut::<GameLog>().add(refusal);
        return Ok(false);
    }
    open_reticle(world, player, item, true);
    Ok(false)
}

/// `f` or `v` with a [`Returns`] weapon (a boomerang, a moon blade) in hand:
/// the reticle the pack's Throw opens, loaded with the weapon itself. Refuses,
/// no turn spent, when it can't leave the hand ([`throw_refusal`]).
fn aim_returner(world: &mut World, player: Entity, weapon: Entity) -> std::io::Result<bool> {
    if let Some(refusal) = throw_refusal(world, player, weapon) {
        world.resource_mut::<GameLog>().add(refusal);
        return Ok(false);
    }
    open_reticle(world, player, weapon, true);
    Ok(false)
}

/// `v`: a reach weapon's own strike — a bardiche, a whip. Opens the aiming
/// reticle out to the wielded weapon's own [`Reach`], pre-loaded with the
/// weapon itself so [`fire_at_target`] knows to resolve a strike in place
/// rather than a throw or a use. A [`Returns`] weapon in hand is thrown
/// instead ([`aim_returner`]).
fn begin_reach_attack(world: &mut World) -> std::io::Result<bool> {
    let player = player_entity(world);
    if let Some(weapon) = wielded_returner(world, player) {
        return aim_returner(world, player, weapon);
    }
    let Some(weapon) = wielded_reach_weapon(world, player) else {
        world
            .resource_mut::<GameLog>()
            .add(strings::not_wielding_reach_weapon());
        return Ok(false);
    };
    open_reticle_for(world, player, Some(weapon), None, false, false, true);
    Ok(false)
}

/// `o`: arm auto-explore, unless confused, a monster is in view, or the map is
/// already fully known.
fn begin_auto_explore(world: &mut World) -> std::io::Result<bool> {
    if player_confused(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::too_confused_right_now());
        return Ok(false);
    }
    if monster_in_sight(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::not_while_monster_in_sight());
        return Ok(false);
    }
    if explore_step(world).is_none() {
        world
            .resource_mut::<GameLog>()
            .add(strings::nothing_left_to_explore());
        return Ok(false);
    }
    world.resource_mut::<GameLog>().unread.clear();
    world.resource_mut::<AutoExplore>().start(None);
    Ok(false)
}

/// The map tile under grid cell `(col, row)`; `None` off the map rows or past
/// either edge.
pub(crate) fn tile_under(col: u16, row: u16) -> Option<(u16, u16)> {
    let y = row.checked_sub(MAP_TOP)?;
    (col < MAP_WIDTH && y < MAP_HEIGHT).then_some((col, y))
}

/// A mouse press, only ever seen when `-mouse` turned capture on. Left reads
/// a tile (look), moves the reticle or the `O` cursor; right travels there
/// (the `O` cursor's commit) or, on the reticle, moves and fires. Menus, the
/// `--MORE--` prompt and unseen tiles ignore it. Returns whether a turn went.
pub(crate) fn dispatch_mouse(world: &mut World, m: MouseEvent) -> std::io::Result<bool> {
    let Some((x, y)) = tile_under(m.column, m.row) else {
        return Ok(false);
    };
    let width = world.resource::<CommandBar>().log_width();
    if log_view(&world.resource::<GameLog>().unread, width).2 {
        return Ok(false);
    }
    let right = m.button == MouseButton::Right;

    if world.resource::<TravelCursor>().active {
        if !tile_is_revealed(world, x, y) {
            return Ok(false);
        }
        world.resource_mut::<TravelCursor>().open(x, y);
        if right {
            confirm_travel_cursor(world)?;
        }
        return Ok(false);
    }
    if world.resource::<TargetingState>().active {
        if aim_cursor_to(world, x as i16, y as i16) {
            return Ok(true);
        }
        let ts = world.resource::<TargetingState>();
        let landed = ts.active && (ts.cursor_x, ts.cursor_y) == (x as i16, y as i16);
        return if right && landed {
            fire_at_target(world)
        } else {
            Ok(false)
        };
    }
    if modal_open(world) || !tile_is_revealed(world, x, y) {
        return Ok(false);
    }
    if right {
        world.resource_mut::<TravelCursor>().open(x, y);
        confirm_travel_cursor(world)?;
        return Ok(false);
    }
    let player = player_entity(world);
    if !world
        .get::<Viewshed>(player)
        .unwrap()
        .visible_tiles
        .contains(&(x, y))
    {
        return Ok(false);
    }
    for line in describe_target(world, Position { x, y }) {
        world.resource_mut::<GameLog>().add(line);
    }
    open_tile_info(world, Position { x, y });
    Ok(meet_its_eyes(world, Position { x, y }))
}

/// `O`: drop the blinking travel cursor on the player's own tile to steer it.
fn open_travel_cursor(world: &mut World) {
    let pos = {
        let mut q = world.query_filtered::<&Position, With<Player>>();
        q.iter(world).next().copied()
    };
    let Some(pos) = pos else {
        return;
    };
    world.resource_mut::<GameLog>().unread.clear();
    world.resource_mut::<TravelCursor>().open(pos.x, pos.y);
}

/// Handles `>` / `<`. Standing on the matching staircase, it uses it. Otherwise,
/// if that staircase has already been discovered, the coast is clear and a route
/// to it exists, it starts an auto-walk there; if not, it just prints the usual
/// "you cannot go that way" line. Never consumes a turn itself.
fn travel_or_use_stairs(world: &mut World, going_down: bool) -> bool {
    let dir = if going_down {
        strings::dir_down()
    } else {
        strings::dir_up()
    };
    let want_tile = if going_down {
        TileType::Downstairs
    } else {
        TileType::Upstairs
    };

    let ppos = {
        let mut q = world.query_filtered::<&Position, With<Player>>();
        q.iter(world).next().copied()
    };
    let Some(ppos) = ppos else { return false };

    if world.resource::<Map>().tile(ppos.x, ppos.y) == want_tile {
        world.resource_mut::<GameLog>().unread.clear();
        return models::queue_stairs(world, going_down);
    }

    // Otherwise, offer to walk there — but only if we know where it is.
    let known_target = stair_location(world.resource::<Map>(), going_down).filter(|&(tx, ty)| {
        let mut q = world.query_filtered::<&Viewshed, With<Player>>();
        q.iter(world)
            .next()
            .is_some_and(|v| v.revealed_tiles.contains(tile_index(tx, ty)))
    });
    let Some(target) = known_target else {
        world
            .resource_mut::<GameLog>()
            .add(strings::cannot_go_direction(dir));
        return false;
    };

    if monster_in_sight(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::not_while_monster_in_sight());
        return false;
    }
    if travel_step(world, target).is_none() {
        world
            .resource_mut::<GameLog>()
            .add(strings::cant_find_path_to_stairs(dir));
        return false;
    }

    world.resource_mut::<GameLog>().unread.clear();
    world.resource_mut::<AutoExplore>().start(Some(target));
    false
}

/// Whether the player pressed a key or clicked since the last frame. The
/// event is swallowed, so it is not also read as a move on the next frame.
fn walk_interrupted() -> std::io::Result<bool> {
    if poll(Duration::from_millis(0))? {
        read()?;
        return Ok(true);
    }
    Ok(false)
}

/// One tick of an auto-walk, called by the main loop in place of
/// [`process_input_and_update`] while [`AutoExplore::active`] is set. Returns
/// whether a turn was consumed.
///
/// The walk is halted — the flag cleared — the instant anything worth the
/// player's attention happens: a key is pressed or the mouse clicked, a
/// message was logged on the previous turn (a monster spotted, a hit taken, an
/// item picked up), a monster is in plain sight, or there is nowhere left to
/// go.
pub fn auto_explore_step(world: &mut World) -> std::io::Result<bool> {
    let travelling = world.resource::<AutoExplore>().target.is_some();

    if walk_interrupted()? {
        world.resource_mut::<AutoExplore>().stop();
        world.resource_mut::<GameLog>().add(if travelling {
            strings::travel_interrupted()
        } else {
            strings::auto_explore_interrupted()
        });
        return Ok(false);
    }

    if let Some(target) = world.resource::<AutoExplore>().target {
        let arrived = {
            let mut q = world.query_filtered::<&Position, With<Player>>();
            q.iter(world).next().is_some_and(|p| (p.x, p.y) == target)
        };
        if arrived {
            world.resource_mut::<AutoExplore>().stop();
            let msg = match world.resource::<Map>().tile(target.0, target.1) {
                TileType::Upstairs | TileType::Downstairs => strings::arrive_at_staircase(),
                _ => strings::you_stop(),
            };
            world.resource_mut::<GameLog>().add(msg);
            return Ok(false);
        }
    }

    if !world.resource::<GameLog>().unread.is_empty() {
        world.resource_mut::<AutoExplore>().stop();
        return Ok(false);
    }

    if monster_in_sight(world) {
        world.resource_mut::<AutoExplore>().stop();
        world
            .resource_mut::<GameLog>()
            .add(strings::monster_nearby());
        return Ok(false);
    }

    {
        let mut auto = world.resource_mut::<AutoExplore>();
        auto.steps += 1;
        if auto.steps > AUTO_EXPLORE_STEP_CAP {
            auto.stop();
            return Ok(false);
        }
    }

    let next = match world.resource::<AutoExplore>().target {
        Some(target) => travel_step(world, target),
        None => explore_step(world),
    };
    let Some((dx, dy)) = next else {
        world.resource_mut::<AutoExplore>().stop();
        world.resource_mut::<GameLog>().add(if travelling {
            strings::cant_find_path_there()
        } else {
            strings::explored_everywhere()
        });
        return Ok(false);
    };

    let moved = models::queue_step(world, dx, dy);
    if !moved {
        world.resource_mut::<AutoExplore>().stop();
    }
    Ok(moved)
}

/// One tick of the `O` travel cursor, called by the main loop in place of
/// [`process_input_and_update`] while [`TravelCursor::active`] is set.
///
/// Blocks up to one blink interval for a keypress. Arrow / vi / numpad keys walk
/// the cursor over revealed ground — sliding along a single axis when the
/// diagonal tile is still unseen. `<` `>` jump to a staircase, and `m`/`M` and
/// `i`/`I` cycle the monsters and items in view (next/previous, nearest
/// first). Enter or Space commits the destination to an auto-travel, and Esc
/// or `O` cancels. A bare timeout just flips the
/// highlight's blink phase and repaints.
pub fn travel_cursor_step(world: &mut World) -> std::io::Result<()> {
    crate::ready::signal_ready()?;
    if !poll(Duration::from_millis(TRAVEL_BLINK_MS))? {
        let mut tc = world.resource_mut::<TravelCursor>();
        tc.blink_on = !tc.blink_on;
        return Ok(());
    }

    let key = match read()? {
        Event::Key(key) => key,
        Event::Mouse(m) => {
            dispatch_mouse(world, m)?;
            return Ok(());
        }
    };

    let (mut dx, mut dy) = (0i32, 0i32);
    match key.code {
        KeyCode::Esc | KeyCode::Char('O') | KeyCode::Char('x') | KeyCode::Char('X') => {
            world.resource_mut::<TravelCursor>().close();
            return Ok(());
        }
        KeyCode::Enter | KeyCode::Char(' ') => return confirm_travel_cursor(world),
        KeyCode::Char('k') | KeyCode::Up | KeyCode::Char('8') => dy = -1,
        KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('2') => dy = 1,
        KeyCode::Char('h') | KeyCode::Left | KeyCode::Char('4') => dx = -1,
        KeyCode::Char('l') | KeyCode::Right | KeyCode::Char('6') => dx = 1,
        KeyCode::Char('y') | KeyCode::Char('7') => {
            dx = -1;
            dy = -1;
        }
        KeyCode::Char('u') | KeyCode::Char('9') => {
            dx = 1;
            dy = -1;
        }
        KeyCode::Char('b') | KeyCode::Char('1') => {
            dx = -1;
            dy = 1;
        }
        KeyCode::Char('n') | KeyCode::Char('3') => {
            dx = 1;
            dy = 1;
        }
        KeyCode::Char(c @ ('<' | '>' | 'm' | 'M' | 'i' | 'I')) => {
            let kind = match c {
                '<' => CursorJump::UpStairs,
                '>' => CursorJump::DownStairs,
                'm' | 'M' => CursorJump::Monsters,
                _ => CursorJump::Items,
            };
            let from = {
                let tc = world.resource::<TravelCursor>();
                (tc.x, tc.y)
            };
            let forward = c.is_ascii_lowercase() || !c.is_alphabetic();
            if let Some((x, y)) = cursor_jump(world, from, kind, forward) {
                let mut tc = world.resource_mut::<TravelCursor>();
                tc.x = x;
                tc.y = y;
                tc.blink_on = true;
            }
            return Ok(());
        }
        _ => return Ok(()),
    }

    let (cx, cy) = {
        let tc = world.resource::<TravelCursor>();
        (tc.x as i32, tc.y as i32)
    };
    for (nx, ny) in [(cx + dx, cy + dy), (cx + dx, cy), (cx, cy + dy)] {
        if nx < 0 || ny < 0 || (nx == cx && ny == cy) {
            continue;
        }
        let (nx, ny) = (nx as u16, ny as u16);
        if tile_is_revealed(world, nx, ny) {
            let mut tc = world.resource_mut::<TravelCursor>();
            tc.x = nx;
            tc.y = ny;
            tc.blink_on = true;
            break;
        }
    }
    Ok(())
}

/// Commit the travel cursor's tile: with the coast clear, start an auto-travel
/// to it — or, if it's a wall or unreachable, to the nearest walkable tile the
/// player can reach. Always closes the cursor; never consumes a turn itself.
fn confirm_travel_cursor(world: &mut World) -> std::io::Result<()> {
    let (tx, ty) = {
        let tc = world.resource::<TravelCursor>();
        (tc.x, tc.y)
    };
    world.resource_mut::<TravelCursor>().close();

    if monster_in_sight(world) {
        world
            .resource_mut::<GameLog>()
            .add(strings::not_while_monster_in_sight());
        return Ok(());
    }

    let Some(goal) = nearest_reachable(world, (tx, ty)) else {
        world
            .resource_mut::<GameLog>()
            .add(strings::cant_find_path_there());
        return Ok(());
    };

    let here = {
        let mut q = world.query_filtered::<&Position, With<Player>>();
        q.iter(world).next().map(|p| (p.x, p.y))
    };
    if here == Some(goal) {
        world
            .resource_mut::<GameLog>()
            .add(strings::already_there());
        return Ok(());
    }

    world.resource_mut::<GameLog>().unread.clear();
    world.resource_mut::<AutoExplore>().start(Some(goal));
    Ok(())
}

/// Run an entire NetHack-style fast move to completion, then hand control back.
/// Called by the main loop in place of [`process_input_and_update`] while
/// [`FastMove::active`] is set.
///
/// The screen is deliberately left untouched until this returns — the whole run
/// reads as a single jump. Every step still advances the world by a full turn
/// (`schedule.run`), so running costs exactly as many turns as walking.
///
/// The run halts the instant anything wants the player's attention: a key is
/// pressed or the mouse clicked, a creature is (or comes)
/// in view, a message is logged (something
/// spotted, an item picked up, a hit taken), the beeline reaches its target, a
/// straight run meets a door / staircase / corridor branch or a wall, or the
/// step cap trips.
pub fn fast_move_run(world: &mut World, schedule: &mut Schedule) -> std::io::Result<()> {
    loop {
        if walk_interrupted()? {
            break;
        }

        {
            let mut fm = world.resource_mut::<FastMove>();
            fm.steps += 1;
            if fm.steps > FAST_MOVE_STEP_CAP {
                break;
            }
        }

        if monster_in_sight(world) {
            break;
        }

        let next = match world.resource::<FastMove>().target {
            Some(target) => travel_step(world, target),
            None => straight_step(world),
        };
        let Some((dx, dy)) = next else { break };

        if !models::queue_step(world, dx, dy) {
            break;
        }

        schedule.run(world);

        if world.resource::<Ending>().player_dead {
            break;
        }
        if monster_in_sight(world) || !world.resource::<GameLog>().unread.is_empty() {
            break;
        }

        let target = world.resource::<FastMove>().target;
        if fast_move_done(world, target) {
            break;
        }
    }

    world.resource_mut::<FastMove>().stop();
    Ok(())
}

/// Whether the fast move should stop before its next step: a beeline that has
/// reached its target, or a straight run that has met a junction.
fn fast_move_done(world: &mut World, target: Option<(u16, u16)>) -> bool {
    let Some(target) = target else {
        return straight_stop_here(world);
    };
    let mut q = world.query_filtered::<&Position, With<Player>>();
    q.iter(world).next().map(|p| (p.x, p.y)) == Some(target)
}

#[cfg(test)]
mod tests {
    use crate::fixtures::{spawn_named, spawn_weapon, spell_row};

    /// Plans a step, then lets the schedule's first step apply it, the way
    /// a real turn does.
    fn step(w: &mut World, dx: i16, dy: i16) -> bool {
        w.init_resource::<PlayerActionQueue>();
        let spent = models::queue_step(w, dx, dy);
        models::player_action_system(w);
        spent
    }

    use super::*;

    fn test_world(seed: u64) -> World {
        let mut w = World::new();
        w.insert_resource(GameRng(models::ChaCha12Rng::seed_from_u64(seed)));
        w.insert_resource(RngSeed(seed));
        w.init_resource::<GameLog>();
        w.insert_resource(PlayerName {
            what: "TESTER".into(),
        });
        initialize_world(&mut w);
        w.init_resource::<PlayerActionQueue>();
        w
    }

    /// The resources the modal stack reads, on top of a built world. `main.rs`
    /// inserts these at startup; a test world has to do it too.
    fn modal_world(seed: u64) -> World {
        let mut w = test_world(seed);
        w.init_resource::<PackIsOpen>();
        w.init_resource::<QuitPrompt>();
        w.init_resource::<Ending>();
        w.init_resource::<HelpMenu>();
        w.init_resource::<ItemInfo>();
        w.init_resource::<CommandBar>();
        w.init_resource::<AutoExplore>();
        w.init_resource::<AutoPickup>();
        w.init_resource::<FastMove>();
        w.init_resource::<TravelCursor>();
        w.init_resource::<UseQueue>();
        w.init_resource::<ThrowQueue>();
        w.init_resource::<AttackQueue>();
        w.init_resource::<SpellQueue>();
        w.init_resource::<SpellsMenu>();
        w.init_resource::<OfferMenu>();
        w.init_resource::<BarterMenu>();
        w.init_resource::<models::KeyMap>();
        w.insert_resource(TargetingState {
            active: false,
            item: None,
            throwing: false,
            spell_effect: None,
            looking: false,
            reach_attack: false,
            cursor_x: 0,
            cursor_y: 0,
        });
        w
    }

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    /// Queue enough unread messages that `log_view` has to raise `--MORE--`.
    fn flood_the_log(w: &mut World) -> usize {
        let mut log = w.resource_mut::<GameLog>();
        log.unread.clear();
        for i in 0..12 {
            log.unread.push(LogEntry::plain(format!(
                "Message number {i} is a fairly long one."
            )));
        }
        let unread = w.resource::<GameLog>().unread.len();
        assert!(
            log_view(&w.resource::<GameLog>().unread, LOG_WIDTH).2,
            "the fixture did not actually raise a --MORE-- prompt"
        );
        unread
    }

    fn player_pos(w: &mut World) -> Position {
        let mut q = w.query_filtered::<&Position, With<Player>>();
        *q.iter(w).next().unwrap()
    }

    /// Deep water is a wall to feet that cannot swim and floor to feet that
    /// can — the player's own step included, whatever body they are wearing.
    #[test]
    fn only_a_swimming_player_steps_into_deep_water() {
        for swims in [false, true] {
            let mut w = test_world(7);
            let player = player_entity(&mut w);
            let here = player_pos(&mut w);
            let east = Position {
                x: here.x + 1,
                y: here.y,
            };
            w.resource_mut::<Map>().tiles[tile_index(east.x, east.y)] = TileType::Water;
            if swims {
                lend(&mut w, player, Grant::of::<Swims>(), Lifetime::Permanent);
            }
            step(&mut w, 1, 0);
            assert_eq!(
                player_pos(&mut w) == east,
                swims,
                "swims = {swims}: the step into the water went the wrong way"
            );
        }
    }

    /// A wielded boomerang, with nothing else on the floor to fight.
    fn wield_a_boomerang(w: &mut World) -> (Entity, Entity) {
        let player = player_entity(w);
        let boomerang = spawn_weapon(w, "boomerang", Position { x: 0, y: 0 });
        w.entity_mut(boomerang).remove::<Position>();
        w.get_mut::<Backpack>(player).unwrap().items.push(boomerang);
        toggle_equipped(w, player, boomerang);
        let floor_mobs: Vec<Entity> = w
            .query_filtered::<Entity, (With<Mob>, Without<Player>)>()
            .iter(w)
            .collect();
        for mob in floor_mobs {
            w.despawn(mob);
        }
        (player, boomerang)
    }

    #[test]
    fn f_and_v_aim_a_wielded_returning_weapon_as_a_throw() {
        for begin in [begin_fire, begin_reach_attack] {
            let mut w = modal_world(2101);
            let (_, boomerang) = wield_a_boomerang(&mut w);
            begin(&mut w).unwrap();
            let t = w.resource::<TargetingState>();
            assert!(t.active, "no reticle opened");
            assert_eq!(t.item, Some(boomerang));
            assert!(t.throwing && !t.reach_attack, "aimed as a throw");
        }
    }

    #[test]
    fn tab_throws_a_wielded_returning_weapon_at_the_target() {
        let mut w = modal_world(2102);
        let (_, boomerang) = wield_a_boomerang(&mut w);
        let start = player_pos(&mut w);
        for dx in 1..=2 {
            w.resource_mut::<Map>().tiles[tile_index(start.x + dx, start.y)] = TileType::Room;
        }
        let at = Position {
            x: start.x + 2,
            y: start.y,
        };
        w.spawn((
            Name {
                what: "dummy".into(),
            },
            Mob {
                movement_type: MovementType::Static,
            },
            at,
            Fighter {
                hp: 5,
                max_hp: 5,
                armor: 0,
                power: 1,
                max_power: 1,
                armor_bonus: 0,
                power_bonus: 0,
            },
            Faction::Monster,
            Blood,
        ));

        assert!(auto_fight_turn(&mut w), "the throw spends the turn");
        let throws = &w.resource::<ThrowQueue>().throws;
        assert_eq!(throws.len(), 1, "Tab threw rather than walked");
        assert_eq!(throws[0].item, boomerang);
        assert_eq!(throws[0].target, at);
    }

    #[test]
    fn numpad_digits_move_the_same_as_their_vi_key_equivalents() {
        for (digit, letter) in [
            ('8', 'k'),
            ('2', 'j'),
            ('4', 'h'),
            ('6', 'l'),
            ('7', 'y'),
            ('9', 'u'),
            ('1', 'b'),
            ('3', 'n'),
        ] {
            let mut w = test_world(2112);
            handle_movement_input(
                &mut w,
                KeyEvent::new(KeyCode::Char(digit), KeyModifiers::NONE),
            )
            .unwrap();
            models::player_action_system(&mut w);
            let after_digit = player_pos(&mut w);

            let mut w2 = test_world(2112);
            handle_movement_input(
                &mut w2,
                KeyEvent::new(KeyCode::Char(letter), KeyModifiers::NONE),
            )
            .unwrap();
            models::player_action_system(&mut w2);
            let after_letter = player_pos(&mut w2);

            assert_eq!(
                (after_digit.x, after_digit.y),
                (after_letter.x, after_letter.y),
                "numpad {digit} should move exactly like {letter}"
            );
        }
    }

    #[test]
    fn shift_numpad_direction_reads_as_a_run_direction_like_shift_arrows() {
        assert_eq!(
            run_direction(KeyCode::Char('8'), KeyModifiers::SHIFT),
            run_direction(KeyCode::Up, KeyModifiers::SHIFT)
        );
        assert_eq!(
            run_direction(KeyCode::Char('7'), KeyModifiers::SHIFT),
            Some((-1, -1))
        );
        assert_eq!(run_direction(KeyCode::Char('8'), KeyModifiers::NONE), None);
    }

    // -----------------------------------------------------------------------
    // The --MORE-- gate
    // -----------------------------------------------------------------------

    #[test]
    fn acknowledging_drops_exactly_the_messages_that_were_on_screen() {
        for ack in [KeyCode::Char(' '), KeyCode::Enter] {
            let mut w = modal_world(4);
            let queued = flood_the_log(&mut w);
            let shown = log_view(&w.resource::<GameLog>().unread, LOG_WIDTH).1;
            assert!(shown > 0 && shown < queued, "the fixture proves nothing");

            let turn = dispatch_key(&mut w, KeyEvent::new(ack, KeyModifiers::NONE)).unwrap();
            assert!(!turn, "acknowledging a prompt is not a turn");
            assert_eq!(w.resource::<GameLog>().unread.len(), queued - shown);
        }
    }

    #[test]
    fn an_open_barter_takes_the_keys_ahead_of_a_pending_more() {
        let mut w = modal_world(10);
        let player = player_entity(&mut w);
        let item = w.get::<Backpack>(player).unwrap().items[0];
        {
            let mut menu = w.resource_mut::<BarterMenu>();
            menu.open = true;
            menu.player_side = vec![Tradeable::Item(item)];
        }
        let queued = flood_the_log(&mut w);

        dispatch_key(&mut w, press(' ')).unwrap();
        assert_eq!(
            w.resource::<BarterMenu>().player_selected,
            vec![Tradeable::Item(item)],
            "Space went to the --MORE-- prompt, not the barter"
        );
        assert_eq!(
            w.resource::<GameLog>().unread.len(),
            queued,
            "the barter's Space also acknowledged the prompt"
        );
    }

    #[test]
    fn an_open_offer_takes_the_keys_ahead_of_a_pending_more() {
        let mut w = modal_world(11);
        {
            let mut menu = w.resource_mut::<OfferMenu>();
            menu.open = true;
            menu.options = vec![
                OfferOption::Spell(spell_row("Fireball").unwrap()),
                OfferOption::Spell(spell_row("Fireball").unwrap()),
            ];
        }
        let queued = flood_the_log(&mut w);

        dispatch_key(&mut w, press('j')).unwrap();
        assert_eq!(
            w.resource::<OfferMenu>().selected,
            1,
            "the cursor key went to the --MORE-- prompt, not the offer"
        );
        assert_eq!(w.resource::<GameLog>().unread.len(), queued);
    }

    // -----------------------------------------------------------------------
    // keymap.txt
    // -----------------------------------------------------------------------

    fn with_keymap(seed: u64, text: &str) -> World {
        let mut w = modal_world(seed);
        w.insert_resource(models::parse_keymap(text).unwrap());
        w
    }

    #[test]
    fn a_remapped_key_walks_like_the_key_it_stands_for() {
        let mut mapped = with_keymap(8, "hl\n");
        let mut plain = modal_world(8);
        let start = player_pos(&mut plain);
        dispatch_key(&mut mapped, press('h')).unwrap();
        dispatch_key(&mut plain, press('l')).unwrap();
        models::player_action_system(&mut mapped);
        models::player_action_system(&mut plain);
        assert_ne!(player_pos(&mut plain), start, "the baseline did not move");
        assert_eq!(player_pos(&mut mapped), player_pos(&mut plain));
    }

    // -----------------------------------------------------------------------
    // The x / X escape hatch
    // -----------------------------------------------------------------------

    #[test]
    fn lowercase_x_on_the_bare_map_reaches_the_swap() {
        let mut w = modal_world(9);
        assert!(
            !close_all_modals(&mut w),
            "nothing was open, so nothing closed"
        );
        let turn = dispatch_key(&mut w, press('x')).unwrap();
        assert!(turn, "x on the bare map did not swap the weapon");
    }

    #[test]
    fn closing_everything_at_once_leaves_no_modal_behind() {
        let mut w = modal_world(10);
        w.resource_mut::<PackIsOpen>().open_at(PackMode::Browse, 0);
        w.resource_mut::<TargetingState>().active = true;
        w.resource_mut::<QuitPrompt>().open = true;

        assert!(close_all_modals(&mut w));
        assert!(!w.resource::<PackIsOpen>().open);
        assert!(!w.resource::<TargetingState>().active);
        assert!(w.resource::<TargetingState>().item.is_none());
        assert!(!w.resource::<QuitPrompt>().open);
    }

    // -----------------------------------------------------------------------
    // The quit prompt
    // -----------------------------------------------------------------------

    #[test]
    fn the_quit_prompt_answers_yes_and_no_and_guesses_at_nothing() {
        for yes in ['y', 'Y'] {
            let mut w = modal_world(11);
            w.resource_mut::<QuitPrompt>().open = true;
            dispatch_key(&mut w, press(yes)).unwrap();
            assert!(
                !w.resource::<GameState>().is_running,
                "'{yes}' did not quit"
            );
        }
        for no in ['n', 'N'] {
            let mut w = modal_world(11);
            w.resource_mut::<QuitPrompt>().open = true;
            dispatch_key(&mut w, press(no)).unwrap();
            assert!(
                !w.resource::<QuitPrompt>().open,
                "'{no}' left the prompt up"
            );
            assert!(w.resource::<GameState>().is_running);
        }
        for other in ['j', 'q', 'i', ' '] {
            let mut w = modal_world(11);
            w.resource_mut::<QuitPrompt>().open = true;
            dispatch_key(&mut w, press(other)).unwrap();
            assert!(
                w.resource::<QuitPrompt>().open,
                "'{other}' answered a question it was not asked"
            );
            assert!(w.resource::<GameState>().is_running);
        }
    }

    // -----------------------------------------------------------------------
    // Keys that must not shadow each other
    // -----------------------------------------------------------------------

    /// A player with `slots` spells and the magic to pay for all of them.
    fn spells_world(seed: u64, slots: &[&'static SpellDef]) -> World {
        let mut w = modal_world(seed);
        let player = player_entity(&mut w);
        w.entity_mut(player).insert(Spellset {
            slots: slots.to_vec(),
        });
        w.entity_mut(player).insert(Magic {
            points: 250,
            max_points: 250,
        });
        w
    }

    /// The four moves the shortcut tests fire, all of them aimed ones, so
    /// firing a slot is visible as the reticle it opens.
    fn four_spells() -> [&'static SpellDef; 4] {
        [
            spell_row("Fireball").unwrap(),
            spell_row("Sting").unwrap(),
            spell_row("Thunderbolt").unwrap(),
            spell_row("Force Lance").unwrap(),
        ]
    }

    #[test]
    fn semicolon_looks_and_shift_l_still_runs() {
        let mut w = modal_world(21);
        dispatch_key(&mut w, press(';')).unwrap();
        let ts = w.resource::<TargetingState>();
        assert!(ts.active && ts.looking, "`;` did not open look mode");

        let mut w = modal_world(21);
        dispatch_key(&mut w, press('L')).unwrap();
        assert!(
            !w.resource::<TargetingState>().looking,
            "`L` opened look mode instead of running east"
        );
    }

    #[test]
    fn the_moves_menu_picks_a_slot_by_letter() {
        let mut w = spells_world(22, &four_spells());
        dispatch_key(&mut w, press('Z')).unwrap();
        assert!(w.resource::<SpellsMenu>().open);

        dispatch_key(&mut w, press('c')).unwrap();
        assert!(!w.resource::<SpellsMenu>().open, "the menu stayed open");
        assert_eq!(
            w.resource::<TargetingState>().spell_effect,
            Some(four_spells()[2]),
            "`c` did not fire the third slot"
        );
    }

    #[test]
    fn digits_navigate_the_moves_menu_and_never_fire_a_slot() {
        let mut w = spells_world(24, &four_spells());
        dispatch_key(&mut w, press('Z')).unwrap();
        dispatch_key(&mut w, press('2')).unwrap();
        assert!(w.resource::<SpellsMenu>().open, "`2` closed the menu");
        assert!(
            w.resource::<TargetingState>().spell_effect.is_none(),
            "`2` fired a spell"
        );
        assert_eq!(
            w.resource::<SpellsMenu>().selected,
            1,
            "`2` did not step the highlight down"
        );
    }

    #[test]
    fn alt_on_an_empty_slot_says_so_and_does_not_fall_through_to_the_bare_letter() {
        let mut w = spells_world(27, &four_spells()[..1]);
        dispatch_key(&mut w, KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)).unwrap();
        assert!(w.resource::<TargetingState>().spell_effect.is_none());
        assert!(
            !w.resource::<PackIsOpen>().open,
            "Alt+w fell through to wield"
        );
    }

    #[test]
    fn alt_with_any_other_letter_still_does_what_the_bare_letter_does() {
        let mut w = spells_world(27, &four_spells());
        dispatch_key(&mut w, KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT)).unwrap();
        assert!(
            w.resource::<PackIsOpen>().open,
            "Alt+a did not fall through to use"
        );
    }

    #[test]
    fn ctrl_held_letters_do_nothing_but_ctrl_c_quits() {
        for letter in ['z', 'j', 'l', 'q', 'a', 'o'] {
            let mut w = spells_world(29, &four_spells());
            let player = player_entity(&mut w);
            let before = w.get::<Position>(player).copied();
            let key = KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
            let spent = dispatch_key(&mut w, key).unwrap();
            assert!(!spent, "Ctrl+{letter} spent a turn");
            assert!(
                !w.resource::<PackIsOpen>().open,
                "Ctrl+{letter} opened a pack"
            );
            assert!(w.resource::<GameState>().is_running, "Ctrl+{letter} quit");
            assert_eq!(
                w.get::<Position>(player).copied(),
                before,
                "Ctrl+{letter} moved"
            );
        }
    }

    #[test]
    fn ctrl_c_quits_from_every_context_including_a_pending_more() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

        let mut w = spells_world(28, &four_spells());
        dispatch_key(&mut w, press('Z')).unwrap();
        dispatch_key(&mut w, ctrl_c).unwrap();
        assert!(
            !w.resource::<GameState>().is_running,
            "the spells menu swallowed Ctrl+C"
        );
        assert!(
            w.resource::<TargetingState>().spell_effect.is_none(),
            "Ctrl+C fired the spell in row `c`"
        );

        let mut w = modal_world(28);
        dispatch_key(&mut w, press('i')).unwrap();
        dispatch_key(&mut w, ctrl_c).unwrap();
        assert!(
            !w.resource::<GameState>().is_running,
            "the pack swallowed Ctrl+C"
        );

        let mut w = modal_world(28);
        flood_the_log(&mut w);
        dispatch_key(&mut w, ctrl_c).unwrap();
        assert!(
            !w.resource::<GameState>().is_running,
            "the --MORE-- gate swallowed Ctrl+C"
        );

        let mut w = modal_world(28);
        dispatch_key(&mut w, ctrl_c).unwrap();
        assert!(!w.resource::<GameState>().is_running);
    }

    /// F1 raises the key list and never spends a turn.
    #[test]
    fn f1_opens_the_help_and_spends_no_turn() {
        let mut w = modal_world(40);
        let spent = dispatch_key(&mut w, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE)).unwrap();
        assert!(!spent, "F1 spent a turn");
        assert!(w.resource::<HelpMenu>().open, "F1 left the help shut");
    }

    /// F2 hides the command bar, a second F2 brings it back; neither costs a turn.
    #[test]
    fn f2_toggles_the_command_bar_and_spends_no_turn() {
        let mut w = modal_world(40);
        let f2 = KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE);
        for hidden in [true, false] {
            let spent = dispatch_key(&mut w, f2).unwrap();
            assert!(!spent, "F2 spent a turn");
            assert_eq!(w.resource::<CommandBar>().hidden, hidden);
        }
    }

    /// With the help up, the next key only closes it: `j` must not also walk
    /// south, and `x` (the escape hatch) shuts it like any other modal.
    #[test]
    fn a_key_closes_the_help_and_does_nothing_else() {
        for key in ['j', 'x', 'Q'] {
            let mut w = modal_world(41);
            let before = player_pos(&mut w);
            w.resource_mut::<HelpMenu>().open = true;
            let spent = dispatch_key(&mut w, press(key)).unwrap();
            assert!(!spent, "'{key}' spent a turn behind the help");
            assert!(!w.resource::<HelpMenu>().open, "'{key}' left the help up");
            assert_eq!(player_pos(&mut w), before, "'{key}' moved the player");
            assert!(
                !w.resource::<QuitPrompt>().open,
                "'{key}' reached the map under the help"
            );
        }
    }

    // -----------------------------------------------------------------------
    // The turn order
    // -----------------------------------------------------------------------

    /// `;` opens on the nearest thing in view that is not the player — an
    /// item counts — and on the player when there is nothing else to see.
    #[test]
    fn look_opens_on_the_closest_thing_in_view() {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();
        let row: Vec<u16> = {
            let map = w.resource::<Map>();
            (1..=4)
                .map(|d| here.x + d)
                .take_while(|&x| !map.blocks(x, here.y))
                .collect()
        };
        assert!(row.len() >= 3, "need open floor beside the player");
        w.get_mut::<Viewshed>(player).unwrap().visible_tiles =
            row.iter().map(|&x| (x, here.y)).collect();

        begin_look(&mut w).unwrap();
        let ts = w.resource::<TargetingState>();
        assert_eq!((ts.cursor_x, ts.cursor_y), (here.x as i16, here.y as i16));

        let near = Position {
            x: row[1],
            y: here.y,
        };
        let far = Position {
            x: row[2],
            y: here.y,
        };
        mob_at(&mut w, far);
        spawn_named(&mut w, "dagger", near).unwrap();
        begin_look(&mut w).unwrap();
        let ts = w.resource::<TargetingState>();
        assert_eq!((ts.cursor_x, ts.cursor_y), (near.x as i16, near.y as i16));
    }

    /// Two orcs in view beside the player, the nearer one lent `near_grant`
    /// (or slowed, without one).
    fn two_orcs(near_grant: Option<Grant>) -> (World, Entity, Position, Position) {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();
        let row: Vec<u16> = {
            let map = w.resource::<Map>();
            (1..=4)
                .map(|d| here.x + d)
                .take_while(|&x| !map.blocks(x, here.y))
                .collect()
        };
        assert!(row.len() >= 3, "need open floor beside the player");
        let near = Position {
            x: row[1],
            y: here.y,
        };
        let far = Position {
            x: row[2],
            y: here.y,
        };
        for at in [far, near] {
            let orc = w
                .spawn((
                    Name { what: "orc".into() },
                    Mob {
                        movement_type: MovementType::Static,
                    },
                    at,
                    Faction::Monster,
                    Speed::new(SpeedKind::Normal),
                ))
                .id();
            if at == near {
                match near_grant {
                    Some(g) => {
                        lend(&mut w, orc, g, Lifetime::Permanent);
                    }
                    None => w.get_mut::<Speed>(orc).unwrap().kind = SpeedKind::Slow,
                }
            }
        }
        w.get_mut::<Viewshed>(player).unwrap().visible_tiles =
            row.iter().map(|&x| (x, here.y)).collect();
        (w, player, near, far)
    }

    /// Two orcs in view, the nearer one beyond the wand's help: the reticle
    /// opens on the one it can change, and `Tab` never lands on the other.
    fn aim_wand_past_a_useless_target(
        name: &str,
        near_grant: Option<Grant>,
    ) -> (World, Position, Position) {
        let (mut w, player, near, far) = two_orcs(near_grant);
        let wand = spawn_named(&mut w, name, Position { x: 0, y: 0 }).unwrap();
        w.entity_mut(wand).remove::<Position>();
        open_reticle(&mut w, player, wand, false);
        (w, near, far)
    }

    #[test]
    fn the_reticle_skips_targets_the_wand_cannot_change() {
        let cases = [
            ("wand of fire", Some(Grant::of::<FireImmune>())),
            ("wand of cold", Some(Grant::of::<ColdImmune>())),
            ("wand of slow monster", None),
        ];
        for (name, grant) in cases {
            let (mut w, near, far) = aim_wand_past_a_useless_target(name, grant);
            let ts = w.resource::<TargetingState>();
            assert_eq!(
                (ts.cursor_x, ts.cursor_y),
                (far.x as i16, far.y as i16),
                "{name}: opened on the target it cannot change"
            );
            cycle_target(&mut w);
            let ts = w.resource::<TargetingState>();
            assert_eq!(
                (ts.cursor_x, ts.cursor_y),
                (far.x as i16, far.y as i16),
                "{name}: Tab landed on {near:?}"
            );
        }
    }

    static SKIPS_THE_FIREPROOF: SpellDef = SpellDef {
        range: 8,
        wasted_on: |w, e| w.get::<FireImmune>(e).is_some(),
        ..SpellDef::new("spell of the test", 1, |_, _| {})
    };

    #[test]
    fn the_reticle_skips_targets_the_spell_row_is_wasted_on() {
        let (mut w, player, near, far) = two_orcs(Some(Grant::of::<FireImmune>()));
        open_reticle_for(
            &mut w,
            player,
            None,
            Some(&SKIPS_THE_FIREPROOF),
            false,
            false,
            false,
        );
        let ts = w.resource::<TargetingState>();
        assert_eq!((ts.cursor_x, ts.cursor_y), (far.x as i16, far.y as i16));
        cycle_target(&mut w);
        let ts = w.resource::<TargetingState>();
        assert_eq!(
            (ts.cursor_x, ts.cursor_y),
            (far.x as i16, far.y as i16),
            "Tab landed on {near:?}"
        );
    }

    /// `?` on the look reticle opens the Info popup on what is under it: a
    /// pile lists every item, and bare floor opens nothing.
    #[test]
    fn question_mark_on_a_look_opens_info_for_the_whole_pile() {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();
        let beside = Position {
            x: here.x + 1,
            y: here.y,
        };
        let question = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
        begin_look(&mut w).unwrap();
        w.resource_mut::<TargetingState>().cursor_x = beside.x as i16;
        dispatch_key(&mut w, question).unwrap();
        assert!(!w.resource::<ItemInfo>().open, "bare floor opened info");

        for name in ["dagger", "dagger"] {
            spawn_named(&mut w, name, beside).unwrap();
        }
        dispatch_key(&mut w, question).unwrap();
        let info = w.resource::<ItemInfo>();
        assert!(info.open);
        assert_eq!(
            info.lines.iter().filter(|l| l.contains("dagger")).count(),
            2
        );
    }

    fn info_world() -> (World, Position) {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();
        (
            w,
            Position {
                x: here.x + 1,
                y: here.y,
            },
        )
    }

    fn info_at(w: &mut World, at: Position) -> Vec<String> {
        open_tile_info(w, at);
        w.resource::<ItemInfo>().lines.clone()
    }

    fn mob_at(w: &mut World, at: Position) -> Entity {
        spawn_named(w, "kestral", at).unwrap()
    }

    /// What a creature has on rides in the same popup, its Info lines under
    /// its own numbers.
    #[test]
    fn a_creature_s_gear_is_in_its_popup() {
        let (mut w, at) = info_world();
        let mob = mob_at(&mut w, at);
        let hammer = spawn_named(&mut w, "war hammer", at).unwrap();
        w.entity_mut(hammer)
            .remove::<Position>()
            .insert(models::Equipped {
                by: Some(mob),
                slot: models::Slot::Hand,
            });

        let lines = info_at(&mut w, at);
        let hammer_row = lines
            .iter()
            .position(|l| l == "war hammer")
            .expect("{lines:?}");
        let health_row = lines.iter().position(|l| l.starts_with("Health:")).unwrap();
        assert!(health_row < hammer_row, "{lines:?}");
        assert!(
            lines[hammer_row..].iter().any(|l| l.starts_with("Power:")),
            "{lines:?}"
        );
    }

    /// A creature's dangers share one line after the sighting, so a dragon
    /// costs two log lines however much it carries.
    #[test]
    fn dangers_share_one_line() {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();
        let beside = Position {
            x: here.x + 1,
            y: here.y,
        };
        let mob = w
            .spawn((
                Name {
                    what: "kestrel".into(),
                },
                Mob {
                    movement_type: MovementType::Static,
                },
                beside,
                Faction::Monster,
            ))
            .id();
        for g in [
            models::Grant::of::<models::Flies>(),
            models::Grant::of::<models::FireImmune>(),
        ] {
            models::lend(&mut w, mob, g, models::Lifetime::Permanent);
        }

        let lines = describe_target(&mut w, beside);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[1],
            strings::beware(&["fire doesn't harm them", "flying"])
        );
    }

    /// A fresh world with the floor's own monsters swept off, and a Helper
    /// planted one step east of the player.
    fn world_with_a_helper(seed: u64) -> (World, Entity, Entity) {
        let mut w = modal_world(seed);
        let strays: Vec<Entity> = w
            .query_filtered::<Entity, (With<Mob>, Without<Player>)>()
            .iter(&w)
            .collect();
        for e in strays {
            w.despawn(e);
        }
        let player = player_entity(&mut w);
        let here = player_pos(&mut w);
        let east = Position {
            x: here.x + 1,
            y: here.y,
        };
        assert!(w.resource::<Map>().walkable(east.x, east.y, false));
        let pal = w
            .spawn((
                Name { what: "rat".into() },
                Mob {
                    movement_type: MovementType::Chase,
                },
                east,
                Fighter {
                    hp: 5,
                    max_hp: 5,
                    armor: 0,
                    power: 1,
                    max_power: 1,
                    armor_bonus: 0,
                    power_bonus: 0,
                },
                Faction::Monster,
                Blood,
            ))
            .id();
        models::recruit(&mut w, pal);
        (w, player, pal)
    }

    #[test]
    fn walking_into_your_helper_swaps_places_with_it() {
        let (mut w, player, pal) = world_with_a_helper(3);
        let here = player_pos(&mut w);
        let there = *w.get::<Position>(pal).unwrap();

        assert!(
            step(&mut w, 1, 0),
            "the swap is a step, and a step is a turn"
        );

        assert_eq!(*w.get::<Position>(player).unwrap(), there);
        assert_eq!(*w.get::<Position>(pal).unwrap(), here);
        assert_eq!(w.get::<Fighter>(pal).unwrap().hp, 5, "not a swing at it");
    }

    #[test]
    fn info_opens_the_popup_on_the_item_and_costs_nothing() {
        let mut w = modal_world(3);
        let player = player_entity(&mut w);
        let element = models::spawn_element_of_yoord(&mut w, Position { x: 0, y: 0 });
        w.entity_mut(element).remove::<Position>();
        w.get_mut::<Backpack>(player)
            .unwrap()
            .items
            .insert(0, element);

        let turn = commit_item_action(&mut w, player, 0, ItemAction::Info);

        assert!(!turn, "reading is free");
        assert!(w.resource::<ItemInfo>().open);
        assert_eq!(w.get::<Backpack>(player).unwrap().items[0], element);
        let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(
            !dispatch_key(&mut w, key).unwrap(),
            "any key only closes it"
        );
        assert!(!w.resource::<ItemInfo>().open);
    }

    #[test]
    fn using_an_item_with_no_use_says_so_and_costs_nothing() {
        let mut w = modal_world(3);
        let player = player_entity(&mut w);
        let element = models::spawn_element_of_yoord(&mut w, Position { x: 0, y: 0 });
        w.entity_mut(element).remove::<Position>();
        w.get_mut::<Backpack>(player)
            .unwrap()
            .items
            .insert(0, element);

        let turn = commit_item_action(&mut w, player, 0, ItemAction::Use);

        assert!(!turn, "no turn spent on a refusal");
        assert_eq!(w.get::<Backpack>(player).unwrap().items[0], element);
        assert!(w.resource::<UseQueue>().uses.is_empty());
        assert!(
            w.resource::<GameLog>()
                .history
                .iter()
                .any(|l| l.contains("right now"))
        );
    }

    #[test]
    fn using_a_snack_says_it_is_for_throwing_and_costs_nothing() {
        let mut w = modal_world(3);
        let player = player_entity(&mut w);
        let snack = spawn_named(&mut w, "snack", Position { x: 0, y: 0 }).unwrap();
        w.entity_mut(snack).remove::<Position>();
        w.get_mut::<Backpack>(player)
            .unwrap()
            .items
            .insert(0, snack);

        let turn = commit_item_action(&mut w, player, 0, ItemAction::Use);

        assert!(!turn, "no turn spent on a refusal");
        assert_eq!(w.get::<Backpack>(player).unwrap().items[0], snack);
        assert!(w.resource::<UseQueue>().uses.is_empty());
        assert!(
            w.resource::<GameLog>()
                .history
                .iter()
                .any(|l| l.contains("for throwing"))
        );
    }

    #[test]
    fn modal_open_sees_every_menu() {
        let mut w = modal_world(1);
        assert!(!modal_open(&w));
        w.resource_mut::<PackIsOpen>().open = true;
        assert!(modal_open(&w));
        w.resource_mut::<PackIsOpen>().open = false;
        w.resource_mut::<SpellsMenu>().open = true;
        assert!(modal_open(&w));
        w.resource_mut::<SpellsMenu>().open = false;
        w.resource_mut::<HelpMenu>().open = true;
        assert!(modal_open(&w));
        w.resource_mut::<HelpMenu>().open = false;
        w.resource_mut::<TargetingState>().active = true;
        assert!(modal_open(&w));
    }

    // -----------------------------------------------------------------------
    // The mouse
    // -----------------------------------------------------------------------

    fn click(button: MouseButton, (x, y): (u16, u16)) -> MouseEvent {
        MouseEvent {
            button,
            column: x,
            row: y + MAP_TOP,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// A seen floor tile that is not the player's own, with every other
    /// creature cleared off the level so nothing is in sight.
    fn seen_floor(w: &mut World) -> (u16, u16) {
        let others: Vec<Entity> = w
            .query_filtered::<Entity, (With<Mob>, Without<Player>)>()
            .iter(w)
            .collect();
        for e in others {
            w.despawn(e);
        }
        let mut schedule = Schedule::default();
        schedule.add_systems(visibility_system);
        schedule.run(w);
        let here = player_pos(w);
        let player = player_entity(w);
        let seen = w.get::<Viewshed>(player).unwrap().visible_tiles.clone();
        *seen
            .iter()
            .find(|&&(x, y)| {
                (x, y) != (here.x, here.y)
                    && w.resource::<Map>().tiles[tile_index(x, y)] == TileType::Room
            })
            .expect("the first room has floor in view")
    }

    #[test]
    fn a_terminal_cell_maps_to_the_map_tile_under_it() {
        assert_eq!(tile_under(5, MAP_TOP + 3), Some((5, 3)));
        assert_eq!(tile_under(5, 0), None, "the status row is not map");
        assert_eq!(tile_under(5, MAP_TOP + MAP_HEIGHT), None);
        assert_eq!(tile_under(MAP_WIDTH, MAP_TOP), None);
    }

    #[test]
    fn right_click_travels_to_the_tile() {
        let mut w = modal_world(11);
        let goal = seen_floor(&mut w);
        let spent = dispatch_mouse(&mut w, click(MouseButton::Right, goal)).unwrap();
        assert!(!spent, "setting off is not a turn");
        let ae = w.resource::<AutoExplore>();
        assert!(ae.active && ae.target == Some(goal));
    }

    #[test]
    fn left_click_looks_and_spends_no_turn() {
        let mut w = modal_world(11);
        seen_floor(&mut w);
        let here = player_pos(&mut w);
        let at = (here.x, here.y);
        w.resource_mut::<GameLog>().history.clear();
        let spent = dispatch_mouse(&mut w, click(MouseButton::Left, at)).unwrap();
        assert!(!spent);
        assert!(
            !w.resource::<GameLog>().history.is_empty(),
            "nothing was read out"
        );
        assert!(!w.resource::<AutoExplore>().active, "a look must not walk");
    }

    #[test]
    fn on_the_reticle_left_moves_and_right_moves_and_fires() {
        let mut w = modal_world(11);
        let at = seen_floor(&mut w);
        {
            let mut ts = w.resource_mut::<TargetingState>();
            ts.active = true;
            ts.looking = true;
        }
        dispatch_mouse(&mut w, click(MouseButton::Left, at)).unwrap();
        let ts = w.resource::<TargetingState>();
        assert!(ts.active, "left only moves the cursor");
        assert_eq!((ts.cursor_x as u16, ts.cursor_y as u16), at);

        dispatch_mouse(&mut w, click(MouseButton::Right, at)).unwrap();
        assert!(!w.resource::<TargetingState>().active, "right fires");
    }

    #[test]
    fn on_the_travel_cursor_left_moves_and_right_goes() {
        let mut w = modal_world(11);
        let at = seen_floor(&mut w);
        let here = player_pos(&mut w);
        w.resource_mut::<TravelCursor>().open(here.x, here.y);
        dispatch_mouse(&mut w, click(MouseButton::Left, at)).unwrap();
        let tc = w.resource::<TravelCursor>();
        assert!(tc.active && (tc.x, tc.y) == at);
        assert!(!w.resource::<AutoExplore>().active);

        dispatch_mouse(&mut w, click(MouseButton::Right, at)).unwrap();
        assert!(!w.resource::<TravelCursor>().active);
        assert_eq!(w.resource::<AutoExplore>().target, Some(at));
    }

    #[test]
    fn a_click_under_a_menu_is_ignored() {
        let mut w = modal_world(11);
        let goal = seen_floor(&mut w);
        w.resource_mut::<PackIsOpen>().open = true;
        dispatch_mouse(&mut w, click(MouseButton::Right, goal)).unwrap();
        assert!(!w.resource::<AutoExplore>().active);
    }
    /// What a run has become after `keys`: the log, the place, the floor and the
    /// next roll. Two runs of one seed and one key list must agree on all four,
    /// which is what a seed promises.
    fn run_fingerprint(seed: u64, keys: &str) -> (Vec<String>, Position, u8, u64) {
        use rand::RngCore;
        let mut w = modal_world(seed);
        let mut schedule = models::turn_schedule();
        schedule.run(&mut w);
        for c in keys.chars() {
            if !w.resource::<models::GameState>().is_running {
                break;
            }
            if dispatch_key(&mut w, press(c)).unwrap() {
                schedule.run(&mut w);
            }
        }
        let log = w.resource::<GameLog>().history.clone();
        let depth = w.resource::<Depth>().what;
        let roll = w.resource_mut::<GameRng>().0.next_u64();
        (log, player_pos(&mut w), depth, roll)
    }

    /// Plays each seed twice on the same keys. The tests below share out twenty
    /// seeds, so they run side by side.
    fn assert_seeds_replay(seeds: std::ops::Range<u64>) {
        let keys: String = "hjklyubn>. "
            .chars()
            .cycle()
            .enumerate()
            .map(|(i, c)| if i % 7 == 3 { 'l' } else { c })
            .take(600)
            .collect();
        for seed in seeds {
            assert_eq!(
                run_fingerprint(seed, &keys),
                run_fingerprint(seed, &keys),
                "seed {seed}: two plays of the same keys diverged"
            );
        }
    }

    #[test]
    fn one_seed_and_one_key_list_play_out_the_same_run_0_to_4() {
        assert_seeds_replay(0..4);
    }

    #[test]
    fn one_seed_and_one_key_list_play_out_the_same_run_4_to_8() {
        assert_seeds_replay(4..8);
    }

    #[test]
    fn one_seed_and_one_key_list_play_out_the_same_run_8_to_12() {
        assert_seeds_replay(8..12);
    }

    #[test]
    fn one_seed_and_one_key_list_play_out_the_same_run_12_to_16() {
        assert_seeds_replay(12..16);
    }

    #[test]
    fn one_seed_and_one_key_list_play_out_the_same_run_16_to_20() {
        assert_seeds_replay(16..20);
    }

    /// A zap resolves against the dungeon the player aimed at, not the one the
    /// monsters have already walked through.
    ///
    /// So `item_system` runs before `ai`. After it, a wand that reads one exact
    /// tile — teleport, polymorph, haste, slow, cancellation — would find that
    /// tile empty whenever the target took a step first, though the reticle
    /// was on the monster the whole time.
    #[test]
    fn a_zap_lands_on_the_tile_the_player_aimed_at_not_the_one_the_target_left() {
        let mut w = modal_world(3);
        let player = player_entity(&mut w);
        let here = *w.get::<Position>(player).unwrap();

        let row: Vec<u16> = {
            let map = w.resource::<Map>();
            (1..=4)
                .map(|d| here.x + d)
                .take_while(|&x| !map.blocks(x, here.y))
                .collect()
        };
        assert!(row.len() >= 3, "need open floor for the walk");
        let mob = w
            .spawn((
                Name { what: "orc".into() },
                Mob {
                    movement_type: MovementType::Chase,
                },
                Position {
                    x: row[2],
                    y: here.y,
                },
                Fighter {
                    hp: 5,
                    max_hp: 5,
                    armor: 0,
                    power: 1,
                    max_power: 1,
                    armor_bonus: 0,
                    power_bonus: 0,
                },
                Faction::Monster,
                Blood,
                Speed::new(SpeedKind::Normal),
            ))
            .id();
        w.get_mut::<Viewshed>(player).unwrap().visible_tiles = row
            .iter()
            .map(|&x| (x, here.y))
            .chain([(here.x, here.y)])
            .collect();

        let aimed_at = *w.get::<Position>(mob).unwrap();
        let wand = spawn_named(&mut w, "wand of slow monster", Position { x: 0, y: 0 }).unwrap();
        w.entity_mut(wand).remove::<Position>();
        w.resource_mut::<UseQueue>().uses.push(WantsToUse {
            user: player,
            item: wand,
            target: Some(aimed_at),
            slot_idx: None,
        });

        crate::turn_schedule().run(&mut w);

        assert_eq!(
            w.get::<Speed>(mob).unwrap().kind,
            SpeedKind::Slow,
            "the zap found the target on the tile it was aimed at"
        );
    }

    /// The player alone in a wide lit field, every tile of it in view.
    fn firing_range() -> (World, Entity, Position) {
        let mut w = modal_world(5);
        let player = player_entity(&mut w);
        let here = clear_the_range(&mut w, player);
        (w, player, here)
    }

    /// Puts the range back as [`firing_range`] built it. A floor is slow to
    /// generate, so a test with many cases builds one and clears it for each.
    fn clear_the_range(w: &mut World, player: Entity) -> Position {
        let strays: Vec<Entity> = w
            .iter_entities()
            .map(|e| e.id())
            .filter(|&e| e != player)
            .collect();
        for e in strays {
            w.despawn(e);
        }
        let here = Position { x: 40, y: 11 };
        *w.get_mut::<Position>(player).unwrap() = here;
        w.get_mut::<Backpack>(player).unwrap().items.clear();
        let mut body = w.get_mut::<Fighter>(player).unwrap();
        body.hp = body.max_hp;
        sync_equipment_effects(w, player);
        revoke_matching(w, player, |h| matches!(h.lifetime, Lifetime::Turns(_)));

        let field: Vec<(u16, u16)> = (6..=16)
            .flat_map(|y| (20..=60).map(move |x| (x, y)))
            .collect();
        for &(x, y) in &field {
            w.resource_mut::<Map>().tiles[tile_index(x, y)] = TileType::Room;
        }
        let mut view = w.get_mut::<Viewshed>(player).unwrap();
        view.revealed_tiles.insert_range(..);
        view.visible_tiles = field;
        w.insert_resource(PlayerActionQueue::default());
        w.insert_resource(SpellQueue::default());
        w.insert_resource(ThrowQueue::default());
        w.insert_resource(UseQueue::default());
        w.insert_resource(ItemInfo::default());
        w.insert_resource(GameLog::default());
        aim_key(w, KeyCode::Esc);
        here
    }

    fn off(here: Position, dx: i16, dy: i16) -> Position {
        Position {
            x: (here.x as i16 + dx) as u16,
            y: (here.y as i16 + dy) as u16,
        }
    }

    fn foe_at(w: &mut World, at: Position) -> Entity {
        w.spawn((
            Name {
                what: "dummy".into(),
            },
            Mob {
                movement_type: MovementType::Static,
            },
            at,
            Fighter {
                hp: 5,
                max_hp: 5,
                armor: 0,
                power: 1,
                max_power: 1,
                armor_bonus: 0,
                power_bonus: 0,
            },
            Faction::Monster,
            Speed::new(SpeedKind::Normal),
        ))
        .id()
    }

    /// Puts a fixture item in the player's pack.
    fn carry(w: &mut World, player: Entity, name: &str) -> Entity {
        let item = spawn_named(w, name, Position { x: 0, y: 0 }).unwrap();
        w.entity_mut(item).remove::<Position>();
        w.get_mut::<Backpack>(player).unwrap().items.push(item);
        item
    }

    /// Puts a fixture item in the player's hand.
    fn wield(w: &mut World, player: Entity, name: &str) -> Entity {
        let item = carry(w, player, name);
        toggle_equipped(w, player, item);
        w.resource_mut::<GameLog>().history.clear();
        item
    }

    fn last_line(w: &World) -> String {
        let log = &w.resource::<GameLog>().history;
        log.iter().last().cloned().unwrap_or_default()
    }

    fn cursor(w: &World) -> (i16, i16) {
        let ts = w.resource::<TargetingState>();
        (ts.cursor_x, ts.cursor_y)
    }

    fn aim_key(w: &mut World, code: KeyCode) -> bool {
        handle_targeting_input(w, KeyEvent::new(code, KeyModifiers::NONE)).unwrap()
    }

    /// Every key that steers the reticle, by the step it takes.
    #[test]
    fn each_steering_key_moves_the_reticle_one_tile_its_own_way() {
        let (mut w, player, _) = firing_range();
        use KeyCode::{Char, Down, Left, Right, Up};
        let keys: [(&[KeyCode], (i16, i16)); 9] = [
            (&[Char('k'), Up, Char('8')], (0, -1)),
            (&[Char('j'), Down, Char('2')], (0, 1)),
            (&[Char('h'), Left, Char('4')], (-1, 0)),
            (&[Char('l'), Right, Char('6')], (1, 0)),
            (&[Char('y'), Char('7')], (-1, -1)),
            (&[Char('u'), Char('9')], (1, -1)),
            (&[Char('b'), Char('1')], (-1, 1)),
            (&[Char('n'), Char('3')], (1, 1)),
            (&[Char('z'), Char('?')], (0, 0)),
        ];
        for (codes, (dx, dy)) in keys {
            for &code in codes {
                let here = clear_the_range(&mut w, player);
                open_reticle_for(&mut w, player, None, None, false, true, false);
                assert!(!aim_key(&mut w, code), "aiming spent a turn");
                assert_eq!(
                    cursor(&w),
                    (here.x as i16 + dx, here.y as i16 + dy),
                    "{code:?}"
                );
                assert!(w.resource::<TargetingState>().active);
                assert!(!w.resource::<ItemInfo>().open);
            }
        }
    }

    #[test]
    fn escape_puts_the_reticle_away_whatever_it_was_for() {
        let (mut w, player, _) = firing_range();
        let spell = spell_row("Sting");
        let item = carry(&mut w, player, "dagger");
        for (looking, throwing, reach) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            open_reticle_for(&mut w, player, Some(item), spell, looking, throwing, reach);
            assert!(!aim_key(&mut w, KeyCode::Esc));
            let ts = w.resource::<TargetingState>();
            assert!(!ts.active && !ts.looking && !ts.throwing && !ts.reach_attack);
            assert!(ts.item.is_none() && ts.spell_effect.is_none());
        }
    }

    /// The reticle stops at the end of its reach and at the edge of the view,
    /// and stays where it was.
    #[test]
    fn the_reticle_stays_in_reach_and_in_view() {
        let (mut w, player, here) = firing_range();
        for (key, dx, dy) in [('l', 1, 0), ('h', -1, 0), ('j', 0, 1), ('k', 0, -1)] {
            open_reticle_for(&mut w, player, None, None, false, false, true);
            aim_key(&mut w, KeyCode::Char(key));
            aim_key(&mut w, KeyCode::Char(key));
            assert_eq!(cursor(&w), (here.x as i16 + dx, here.y as i16 + dy));
        }

        w.get_mut::<Viewshed>(player).unwrap().visible_tiles = vec![(here.x, here.y)];
        open_reticle_for(&mut w, player, None, None, true, false, false);
        aim_key(&mut w, KeyCode::Char('l'));
        assert_eq!(cursor(&w), (here.x as i16, here.y as i16));
    }

    /// `Tab` goes round everything in reach in reading order, back to the first
    /// after the last, and stays put when there is nothing.
    #[test]
    fn tab_goes_round_what_is_in_reach() {
        let (mut w, player, here) = firing_range();
        let unseen = off(here, 0, 1);
        spawn_named(&mut w, "dagger", here).unwrap();
        foe_at(&mut w, off(here, THROW_RANGE as i16 + 1, 0));
        foe_at(&mut w, unseen);
        let mut view = w.get_mut::<Viewshed>(player).unwrap();
        view.visible_tiles
            .retain(|&tile| tile != (unseen.x, unseen.y));
        open_reticle_for(&mut w, player, None, None, false, true, false);
        assert!(!aim_key(&mut w, KeyCode::Tab));
        assert_eq!(cursor(&w), (here.x as i16, here.y as i16));

        let stops = [off(here, 2, -1), off(here, -2, 0), off(here, 1, 1)];
        for at in stops {
            foe_at(&mut w, at);
        }
        for at in stops.iter().chain(&stops[..1]) {
            assert!(!aim_key(&mut w, KeyCode::Tab));
            assert_eq!(cursor(&w), (at.x as i16, at.y as i16));
        }
    }

    /// A gaze is answered only by what has one to give and only when it takes
    /// hold. It spends the turn and puts the reticle away.
    #[test]
    fn looking_a_gorgon_in_the_eye_costs_the_turn() {
        let (mut w, player, _) = firing_range();
        for (gorgon, overwhelmed, met) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let here = clear_the_range(&mut w, player);
            let at = off(here, 1, 0);
            let foe = foe_at(&mut w, at);
            if gorgon {
                lend(&mut w, foe, Grant::of::<Gorgon>(), Lifetime::Permanent);
            }
            if overwhelmed {
                for held in [
                    Grant::of::<Confused>(),
                    Grant::of::<Pinned>(),
                    Grant::of::<Rooted>(),
                ] {
                    lend(&mut w, player, held, Lifetime::Turns(9));
                }
            }
            open_reticle_for(&mut w, player, None, None, true, false, false);

            assert_eq!(aim_key(&mut w, KeyCode::Tab), met);

            let ts = w.resource::<TargetingState>();
            assert_eq!((ts.active, ts.looking), (!met, !met));
            let said = &w.resource::<GameLog>().history;
            assert_eq!(said.iter().any(|l| l == strings::well_played()), met);
            assert_eq!(w.get::<Petrified>(player).is_some(), met);
        }
    }

    /// A look says what stands there and, on a line of its own, what to beware.
    #[test]
    fn a_look_at_a_dangerous_foe_takes_two_lines() {
        let (mut w, player, _) = firing_range();
        for (at_foe, dangerous, lines) in [(true, true, 2), (true, false, 1), (false, false, 0)] {
            let here = clear_the_range(&mut w, player);
            let foe = foe_at(&mut w, off(here, 1, 0));
            if dangerous {
                let spells = vec![spell_row("Sting").unwrap()];
                w.entity_mut(foe).insert(Spellset { slots: spells });
            }
            open_reticle_for(&mut w, player, None, None, true, false, false);
            let key = if at_foe { KeyCode::Tab } else { KeyCode::Up };
            let before = w.resource::<GameLog>().history.len();
            aim_key(&mut w, key);
            assert_eq!(w.resource::<GameLog>().history.len() - before, lines);
        }
    }

    /// What confirming a shot asks the schedule to do, for every purpose the
    /// reticle has, on the player's own tile and on another.
    #[test]
    fn confirming_queues_what_the_reticle_was_for() {
        let (mut w, player, _) = firing_range();
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum For {
            Look,
            Reach,
            Spell,
            Throw,
            Use,
        }
        for purpose in [For::Look, For::Reach, For::Spell, For::Throw, For::Use] {
            for case in 0..12u32 {
                let (armed, able) = (case & 1 > 0, case & 2 > 0);
                let aim = [(0, 0), (0, 2), (2, 0)][(case / 4) as usize];
                let here = clear_the_range(&mut w, player);
                let points = if able { 99 } else { 0 };
                w.entity_mut(player).insert(Magic {
                    points,
                    max_points: 99,
                });
                let name = if purpose == For::Use {
                    "wand of fire"
                } else {
                    "whip"
                };
                let item = armed.then(|| carry(&mut w, player, name));
                if !able {
                    w.get_mut::<Backpack>(player).unwrap().items.clear();
                }
                let spell = spell_row("Sting").filter(|_| purpose == For::Spell);
                let target = off(here, aim.0, aim.1);
                {
                    let mut ts = w.resource_mut::<TargetingState>();
                    ts.active = true;
                    ts.item = item;
                    ts.spell_effect = spell;
                    ts.looking = purpose == For::Look;
                    ts.throwing = purpose == For::Throw;
                    ts.reach_attack = purpose == For::Reach;
                    ts.cursor_x = target.x as i16;
                    ts.cursor_y = target.y as i16;
                }

                let key = if able {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(' ')
                };
                let spent = aim_key(&mut w, key);

                let label = format!("{purpose:?} case {case}");
                let elsewhere = target != here;
                let queued = [
                    w.resource::<PlayerActionQueue>().actions.len(),
                    w.resource::<SpellQueue>().spells.len(),
                    w.resource::<ThrowQueue>().throws.len(),
                    w.resource::<UseQueue>().uses.len(),
                ];
                let expected = match purpose {
                    _ if !elsewhere => [0; 4],
                    For::Look => [0; 4],
                    For::Reach => [usize::from(armed), 0, 0, 0],
                    For::Spell => [0, usize::from(able), 0, 0],
                    For::Throw => [0, 0, usize::from(armed && able), 0],
                    For::Use => [0, 0, 0, usize::from(armed && able)],
                };
                assert_eq!(queued, expected, "{label}");
                assert_eq!(spent, expected != [0; 4], "{label}");
                let ts = w.resource::<TargetingState>();
                assert!(!ts.active && ts.item.is_none() && ts.spell_effect.is_none());
                assert!(!ts.looking && !ts.throwing && !ts.reach_attack);
                let scolded = last_line(&w) == strings::great_idea_but_no();
                assert_eq!(scolded, !elsewhere && purpose != For::Look, "{label}");
            }
        }
    }

    /// An item that needs aiming raises the reticle, one that does not is used
    /// at once, and one that cannot be used says why.
    #[test]
    fn using_an_item_aims_it_only_when_it_has_to_be_aimed() {
        let (mut w, player, _) = firing_range();
        let cases = [
            ("potion of healing", false, false),
            ("wand of light", false, false),
            ("wand of fire", false, true),
            ("dagger", true, true),
            ("snack", true, false),
        ];
        for (name, ranged, aims) in cases {
            for stuck in [false, true] {
                clear_the_range(&mut w, player);
                let item = carry(&mut w, player, name);
                if ranged {
                    w.entity_mut(item).insert(Ranged { range: 3 });
                }
                if stuck {
                    let worn = Equipped {
                        by: Some(player),
                        slot: Slot::Hand,
                    };
                    w.entity_mut(item).insert((worn, Curse));
                }

                let spent = use_or_aim(&mut w, player, item);

                let label = format!("{name} stuck {stuck}");
                let refused = stuck || name == "snack";
                let ts = w.resource::<TargetingState>();
                assert_eq!(ts.active, aims && !refused, "{label}");
                assert!(!ts.throwing, "{label}");
                assert_eq!(spent, !aims && !refused, "{label}");
                assert_eq!(w.resource::<UseQueue>().uses.len(), usize::from(spent));
                assert_eq!(last_line(&w).is_empty(), !refused, "{label}");
            }
        }
    }

    /// `f`, `v` and a throw from the pack, for every hand they can find: what
    /// they aim, or the line that says why not.
    #[test]
    fn a_shot_needs_the_right_thing_in_a_free_hand() {
        let (mut w, player, _) = firing_range();
        type Begin = fn(&mut World) -> std::io::Result<bool>;
        let fire: (&str, Begin) = ("f", begin_fire);
        let reach: (&str, Begin) = ("v", begin_reach_attack);
        for (key, begin) in [fire, reach] {
            for hand in ["nothing", "boomerang", "short bow", "whip"] {
                for (quiver, cursed) in [(false, false), (true, false), (true, true)] {
                    clear_the_range(&mut w, player);
                    let held = (hand != "nothing").then(|| wield(&mut w, player, hand));
                    let arrow = quiver.then(|| carry(&mut w, player, "arrow"));
                    if cursed {
                        for item in held.into_iter().chain(arrow) {
                            let worn = Equipped {
                                by: Some(player),
                                slot: w.get::<Equipped>(item).map_or(Slot::Finger, |e| e.slot),
                            };
                            w.entity_mut(item).insert((worn, Curse));
                        }
                    }

                    assert!(!begin(&mut w).unwrap(), "aiming spent a turn");

                    let aimed = match (key, hand) {
                        (_, "boomerang") => held.filter(|_| !cursed),
                        ("f", "short bow") => arrow.filter(|_| !cursed),
                        ("v", "whip") => held,
                        _ => None,
                    };
                    let label = format!("{key} with {hand}, quiver {quiver}, cursed {cursed}");
                    let ts = w.resource::<TargetingState>();
                    assert_eq!(ts.active, aimed.is_some(), "{label}");
                    assert_eq!(ts.item, aimed, "{label}");
                    assert_eq!(ts.reach_attack, key == "v" && hand == "whip", "{label}");
                    assert_eq!(last_line(&w).is_empty(), aimed.is_some(), "{label}");
                }
            }
        }
    }

    #[test]
    fn a_thing_stuck_to_your_hand_cannot_be_aimed_for_a_throw() {
        let (mut w, player, _) = firing_range();
        for cursed in [false, true] {
            clear_the_range(&mut w, player);
            let item = wield(&mut w, player, "dagger");
            if cursed {
                w.entity_mut(item).insert(Curse);
            }
            aim_throw(&mut w, player, item);
            let ts = w.resource::<TargetingState>();
            assert_eq!((ts.active, ts.throwing), (!cursed, !cursed));
            assert_eq!(last_line(&w).is_empty(), !cursed);
        }
    }

    /// Each reticle reaches as far as what it aims, and only that far.
    #[test]
    fn the_reticle_reaches_as_far_as_what_it_aims() {
        let (mut w, player, _) = firing_range();
        let whip = carry(&mut w, player, "whip");
        let wand = carry(&mut w, player, "wand of slow monster");
        let spell = spell_row("Sting").unwrap();
        let reach = |item, spell, looking, throwing, reach_attack| {
            aim_range(&w, player, item, spell, looking, throwing, reach_attack)
        };
        assert!(reach(None, None, true, false, false) >= MAP_WIDTH as i32);
        assert_eq!(reach(None, Some(spell), false, false, false), spell.range);
        assert_eq!(reach(None, None, false, true, false), THROW_RANGE);
        assert_eq!(
            reach(Some(whip), None, false, true, false),
            throw_reach(&w, player, whip)
        );
        assert_eq!(
            reach(Some(whip), None, false, false, true),
            w.get::<Reach>(whip).unwrap().0
        );
        assert_eq!(reach(None, None, false, false, true), 1);
        assert_eq!(
            reach(Some(wand), None, false, false, false),
            w.get::<Ranged>(wand).unwrap().range
        );
    }

    /// `Tab` on the bare map, through each reason it refuses and each way it
    /// takes the turn.
    #[test]
    fn tab_fights_or_says_why_not() {
        let (mut w, player, _) = firing_range();
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Then {
            Says(&'static str),
            Steps,
            Throws,
        }
        use Then::*;
        let far = off(Position { x: 40, y: 11 }, 18, 0);
        let near = off(Position { x: 40, y: 11 }, 3, 0);
        let cases: [(&str, &str, Option<Position>, Then); 14] = [
            (
                "nothing",
                "confused",
                None,
                Says(strings::too_confused_right_now()),
            ),
            ("nothing", "injured", None, Says(strings::too_injured_now())),
            ("nothing", "", None, Says(strings::nothing_to_fight())),
            (
                "nothing",
                "walled",
                Some(near),
                Says(strings::cant_reach_it()),
            ),
            ("nothing", "", Some(near), Steps),
            ("short bow", "", None, Says(strings::nothing_to_fight())),
            ("short bow", "", Some(near), Says(strings::out_of_ammo())),
            ("short bow", "arrow", Some(near), Throws),
            (
                "short bow",
                "arrow far",
                Some(far),
                Says(strings::out_of_range()),
            ),
            (
                "short bow",
                "arrow walled",
                Some(near),
                Says(strings::no_clear_shot()),
            ),
            ("boomerang", "", None, Says(strings::nothing_to_fight())),
            ("boomerang", "", Some(near), Throws),
            ("boomerang", "", Some(far), Says(strings::out_of_range())),
            ("boomerang", "cursed", Some(near), Says("")),
        ];
        for (hand, plight, foe, then) in cases {
            let here = clear_the_range(&mut w, player);
            let held = (hand != "nothing").then(|| wield(&mut w, player, hand));
            if plight.contains("arrow") {
                carry(&mut w, player, "arrow");
            }
            if let (Some(held), "cursed") = (held, plight) {
                w.entity_mut(held).insert(Curse);
            }
            if plight == "confused" {
                lend(&mut w, player, Grant::of::<Confused>(), Lifetime::Turns(9));
            }
            if plight == "injured" {
                w.get_mut::<Fighter>(player).unwrap().hp = 1;
            }
            if plight.contains("walled") {
                for (dx, dy) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))) {
                    let at = off(here, dx, dy);
                    if at != here {
                        w.resource_mut::<Map>().tiles[tile_index(at.x, at.y)] = TileType::Wall;
                    }
                }
            }
            if let Some(at) = foe {
                foe_at(&mut w, at);
            }

            let spent = auto_fight_turn(&mut w);

            let label = format!("{hand}, {plight}, foe {foe:?}");
            assert_eq!(spent, matches!(then, Steps | Throws), "{label}");
            let throws = w.resource::<ThrowQueue>().throws.len();
            assert_eq!(throws, usize::from(then == Throws), "{label}");
            let steps = w.resource::<PlayerActionQueue>().actions.len();
            assert_eq!(steps, usize::from(then == Steps), "{label}");
            match then {
                Says("") => assert!(!last_line(&w).is_empty(), "{label}"),
                Says(line) => assert_eq!(last_line(&w), line, "{label}"),
                _ => {}
            }
        }
    }

    #[test]
    fn tab_throws_at_a_foe_at_the_very_end_of_the_range_and_no_further() {
        let (mut w, player, _) = firing_range();
        for (beyond, throws) in [(0, true), (1, false)] {
            let here = clear_the_range(&mut w, player);
            let held = wield(&mut w, player, "boomerang");
            let reach = throw_reach(&w, player, held) as i16;
            foe_at(&mut w, off(here, reach + beyond, 0));
            assert_eq!(auto_fight_turn(&mut w), throws);
        }
    }

    /// `?` on a pile lists every thing on the tile, with what a creature wears
    /// under the creature.
    #[test]
    fn a_tile_s_popup_lists_everything_on_it_and_what_it_wears() {
        let (mut w, player, _) = firing_range();
        for (count, worn) in [(0, 0), (1, 0), (1, 1), (1, 2), (2, 1)] {
            let here = clear_the_range(&mut w, player);
            let at = off(here, 1, 0);
            for _ in 0..count {
                let foe = foe_at(&mut w, at);
                for slot in [Slot::Hand, Slot::Body].into_iter().take(worn) {
                    let gear = spawn_named(&mut w, "dagger", at).unwrap();
                    w.entity_mut(gear).remove::<Position>().insert(Equipped {
                        by: Some(foe),
                        slot,
                    });
                }
            }
            begin_look(&mut w).unwrap();
            {
                let mut ts = w.resource_mut::<TargetingState>();
                (ts.cursor_x, ts.cursor_y) = (at.x as i16, at.y as i16);
            }
            assert!(!aim_key(&mut w, KeyCode::Char('?')));
            let info = w.resource::<ItemInfo>();
            assert_eq!(info.open, count > 0);
            assert!(info.lines.first().is_none_or(|l| !l.is_empty()));
            let named = |what: &str| info.lines.iter().filter(|l| l.contains(what)).count();
            assert_eq!(named("a dummy"), count);
            assert!(named("dagger") >= count * worn);
        }
    }

    /// The reticle opens on, tabs to and steers to what lies at the very end of
    /// its reach, and to nothing past it.
    #[test]
    fn the_reticle_takes_in_the_last_tile_of_its_reach() {
        let (mut w, player, _) = firing_range();
        let reach = THROW_RANGE as i16;
        for (at, inside) in [(reach - 1, true), (reach, true), (reach + 1, false)] {
            let here = clear_the_range(&mut w, player);
            foe_at(&mut w, off(here, at, 0));
            let on_you = (here.x as i16, here.y as i16);
            let on_foe = (here.x as i16 + at, here.y as i16);

            assert_eq!(
                nearest_mob(&mut w, player, THROW_RANGE, None, None, true),
                inside.then_some((on_foe.0 as u16, on_foe.1 as u16))
            );
            open_reticle_for(&mut w, player, None, None, false, true, false);
            for (ready, takes) in [(on_you, inside), ((on_foe.0 - 1, on_foe.1), inside)] {
                let mut ts = w.resource_mut::<TargetingState>();
                (ts.cursor_x, ts.cursor_y) = ready;
                let key = if ready == on_you {
                    KeyCode::Tab
                } else {
                    KeyCode::Char('l')
                };
                aim_key(&mut w, key);
                assert_eq!(cursor(&w), if takes { on_foe } else { ready }, "{at}");
            }
        }
    }
}
