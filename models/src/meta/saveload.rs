//! The save file: one postcard blob, and the rules about what goes in it.
//!
//! There is exactly one save per run. It is written on every new floor and when
//! the player quits, destroyed when they die, and kept as "clear data" when
//! they win (see [`clear_data`]).
//!
//! ## Four things are deliberately left out
//!
//! Every one of them is cheaper to rebuild than to store, and leaving it out
//! is what keeps the file at roughly two kilobytes.
//!
//! 1. **The map.** A floor's layout is a pure function of `(seed, depth)`
//!    ([`crate::map::layout_rng`]), so [`regenerate_map`] rebuilds it exactly
//!    on load. Two things ride along: the dark-room mask, because a wand of
//!    light edits it, and the tiles a wand of digging opened.
//! 2. **The whole cosmetic layer** — bloodstains, corpse marks, lingering
//!    smoke, live particles, the screen shake, the scorekeeper's flash, and
//!    `FxRng` itself. None of it is gameplay, none of it is replayed, and
//!    none of it is worth a byte: the three map-sized overlays alone
//!    ([`BloodStains`], [`Corpses`], [`Smoke`]) would come to 2.2 KB — more
//!    than the entire save file they would be joining. [`load_game`] hands
//!    back a clean set of them, so a reloaded floor is the floor you left,
//!    scrubbed of the mess you made on it.
//! 3. **The message log.** A reload opens on a fresh welcome line rather than
//!    paying for a run's history in every write.
//! 4. **Anything a catalog row already says** — what a weapon does in flight,
//!    what a bow lends its wielder, what a ring grants. A row is the
//!    definition, so a save that stored these would only be storing the table
//!    twice; [`restore_from_catalog`] and [`ring_row`] read them back by
//!    name.
//!
//! ## Two things that must be
//!
//! * **Every serialised enum is written by variant position** and every
//!   struct by field order. Append variants and fields; never reorder one, or
//!   a saved trapdoor comes back as something else. (Appended *variants* keep
//!   their elders readable; appended *fields* do not — postcard is not
//!   self-describing and does not fill in absent fields.)
//! * **The format is versioned, and nothing migrates.** The file opens with
//!   [`SAVE_VERSION`], and a save under any other version is refused by name.
//!   `#[serde(default)]` marks the fields that joined late, but it rescues
//!   nothing: postcard is not self-describing, so a field added or removed
//!   changes every byte after it. Every field this file has ever gained has
//!   cost exactly that. Bump the constant with the change, and ship it as a
//!   minor release (`the_save_layout_only_changes_with_the_version` fails
//!   until you do, and `release/bump.lua` refuses a patch one); believe the
//!   attribute instead, and the next one ships as a change that quietly kills
//!   every run already in progress.

use crate::Color;
use bevy_ecs::prelude::*;
use fixedbitset::FixedBitSet;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::catalog::{
    coin_row, content_id_of, potion_row, restore_from_catalog, ring_row, scroll_row, spell_row,
    wand_row,
};
use crate::components::*;
use crate::constants::player::START_MAGIC;
use crate::effects::{
    ArmorBonus, ArmorDie, Grants, Held, Lifetime, MaxHpBonus, PowerBonus, PowerDie, ThrowBonus,
    attach_effects, effects_of,
};
use crate::equipment::{Equipped, Slot};
use crate::map::{
    BloodStains, Corpses, Endless, FINAL_DEPTH, Floors, FxRng, GameRng, MAP_HEIGHT, MAP_WIDTH, Map,
    RngSeed, Smoke, TileType, regenerate_map,
};
use crate::monsters::{BESTIARY, MonsterDef};
use crate::state::{Ending, GameState};
use crate::traps::TrapDef;
use rand_chacha::ChaCha12Rng;

/// The 16-colour terminal palette, packed to one byte instead of a debug string.
fn color_to_u8(c: &Color) -> u8 {
    match c {
        Color::Black => 0,
        Color::DarkGrey => 1,
        Color::Red => 2,
        Color::DarkRed => 3,
        Color::Green => 4,
        Color::DarkGreen => 5,
        Color::Yellow => 6,
        Color::DarkYellow => 7,
        Color::Blue => 8,
        Color::DarkBlue => 9,
        Color::Magenta => 10,
        Color::DarkMagenta => 11,
        Color::Cyan => 12,
        Color::DarkCyan => 13,
        Color::White => 14,
        Color::Grey => 15,
        _ => 14,
    }
}

fn u8_to_color(n: u8) -> Color {
    match n {
        0 => Color::Black,
        1 => Color::DarkGrey,
        2 => Color::Red,
        3 => Color::DarkRed,
        4 => Color::Green,
        5 => Color::DarkGreen,
        6 => Color::Yellow,
        7 => Color::DarkYellow,
        8 => Color::Blue,
        9 => Color::DarkBlue,
        10 => Color::Magenta,
        11 => Color::DarkMagenta,
        12 => Color::Cyan,
        13 => Color::DarkCyan,
        15 => Color::Grey,
        _ => Color::White,
    }
}

/// How long a saved effect was being held for.
///
/// Deliberately **not** [`Lifetime`]: there is no `WhileEquipped` variant,
/// because a gear-lent effect is never written to a save — the gear is saved,
/// and lending it again on load is how it comes back. Leaving the variant out
/// means that rule is enforced by the type rather than remembered by a mask.
#[derive(Serialize, Deserialize, Clone, Copy)]
enum SavedLifetime {
    Permanent,
    Floor,
    Turns(u32),
    NextAction,
}

/// One held effect, as it goes to disk: the stable id off its [`EFFECTS`](crate::EFFECTS) row,
/// how long it had left, and the number it was lent with.
#[derive(Serialize, Deserialize)]
struct SavedEffect {
    id: String,
    lifetime: SavedLifetime,
    count: u8,
}

impl SavedEffect {
    /// Never handed a gear-lent effect: [`effects_of`] leaves those out.
    fn of(held: &Held) -> Self {
        let lifetime = match held.lifetime {
            Lifetime::Permanent => SavedLifetime::Permanent,
            Lifetime::Floor => SavedLifetime::Floor,
            Lifetime::Turns(n) => SavedLifetime::Turns(n),
            Lifetime::NextAction => SavedLifetime::NextAction,
            Lifetime::WhileEquipped(_) => SavedLifetime::Floor,
        };
        Self {
            id: held.id.to_string(),
            lifetime,
            count: held.count,
        }
    }

    /// Back to a runtime entry, resolving the id against this build's
    /// [`EFFECTS`](crate::EFFECTS). `None` when the id is not one this build knows — a retired
    /// row, or a save from a newer build.
    fn held(&self) -> Option<Held> {
        let effect = crate::effects::Effect::by_id(&self.id)?;
        let lifetime = match self.lifetime {
            SavedLifetime::Permanent => Lifetime::Permanent,
            SavedLifetime::Floor => Lifetime::Floor,
            SavedLifetime::Turns(n) => Lifetime::Turns(n),
            SavedLifetime::NextAction => Lifetime::NextAction,
        };
        Some(Held {
            id: effect.id,
            lifetime,
            count: self.count,
        })
    }
}

/// A [`FixedBitSet`] read back with its length checked against its bytes. The
/// crate's own decoder panics on a damaged one. The bytes are the same.
struct SavedBits(FixedBitSet);

impl<'de> Deserialize<'de> for SavedBits {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let (length, data) = <(u64, &[u8])>::deserialize(from)?;
        if length > data.len() as u64 * 8 {
            return Err(serde::de::Error::custom("a tile mask longer than its data"));
        }
        let mut bits = FixedBitSet::with_capacity(length as usize);
        bits.extend((0..length as usize).filter(|i| data[i / 8] >> (i % 8) & 1 == 1));
        Ok(Self(bits))
    }
}

fn saved_tiles<'de, D: serde::Deserializer<'de>>(from: D) -> Result<FixedBitSet, D::Error> {
    SavedBits::deserialize(from).map(|bits| bits.0)
}

fn saved_viewshed<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> Result<Option<(u16, FixedBitSet)>, D::Error> {
    let saved = Option::<(u16, SavedBits)>::deserialize(from)?;
    Ok(saved.map(|(range, bits)| (range, bits.0)))
}

/// One saved entity. Every component slot is an `Option`, which postcard encodes
/// as a single discriminant byte when empty — so absent components cost 1 byte
/// each with no field-name overhead. String fields borrow straight from the ECS
/// on save and from the file buffer on load.
#[derive(Serialize, Deserialize)]
struct EntitySave<'a> {
    position: Option<(u16, u16)>,
    /// (glyph, palette index)
    renderable: Option<(char, u8)>,
    player: bool,
    hidden: bool,
    /// Intrinsically unseeable (phantom, stashed item).
    invisible: bool,
    consume: bool,
    /// Marker for the Element of Yoord.
    amulet: bool,
    #[serde(borrow)]
    name: Option<Cow<'a, str>>,
    /// (range, fog-of-war bitset). `visible_tiles` is never saved: the
    /// visibility system rebuilds it on the first frame after load.
    #[serde(deserialize_with = "saved_viewshed")]
    viewshed: Option<(u16, FixedBitSet)>,
    /// (hp, max_hp, armor, power, max_power, armor_bonus, power_bonus)
    fighter: Option<(i32, i32, i32, i32, i32, i32, i32)>,
    /// The player's magic-point pool.
    magic: Option<Magic>,
    faction: Option<Faction>,
    /// Indices into the saved entity list.
    backpack: Option<Vec<u32>>,
    score: Option<i64>,
    mob: Option<MovementType>,
    /// Marker only — the display name rides along in [`EntitySave::name`].
    item: bool,
    value: Option<i32>,
    potion: Option<String>,
    battery: Option<i8>,
    wand: Option<String>,
    ranged: Option<i32>,
    scroll: Option<String>,
    ring: Option<String>,
    /// Which slot this piece of gear occupies, and (see
    /// [`EntitySave::equipped_by`]) who is wearing it.
    equipped: Option<Slot>,
    /// The combat modifiers this entity contributes: weapon class, armour class,
    /// and the flat bonuses an enchantment rolled onto them.
    power_die: Option<i32>,
    power_bonus: Option<i32>,
    armor_die: Option<i32>,
    armor_bonus: Option<i32>,
    /// A bow's plus. Every other modifier a launcher might carry is zero, so
    /// this is the only one worth a byte.
    throw_bonus: Option<i32>,
    max_hp_bonus: Option<i32>,
    /// How many of a stacking item this slot holds — a quiver of arrows.
    stack: Option<u8>,
    /// Marker: this equipment is cursed and can't be taken off once equipped.
    curse: bool,
    /// Marker: the curse is a MEGACURSE, which nothing lifts.
    megacurse: bool,
    /// Marker: this equipment's enchantment plus and curse status are known —
    /// worn at least once, or singled out by a scroll of identify.
    known_quality: bool,
    /// A vorpalized weapon's `bane` species (scroll of vorpalize weapon).
    #[serde(borrow)]
    vorpal: Option<Cow<'a, str>>,
    /// The marker effects this entity owns in its own right — what it was born
    /// with, plus or minus whatever a wand of cancellation or a polymorph has
    /// done since, each with the lifetime it is being held for.
    ///
    /// Effects merely on loan from equipped gear are excluded, and
    /// [`SavedLifetime`] has no variant that could express one: load re-lends
    /// them to the wearer along with the gear itself.
    effects: Vec<SavedEffect>,
    /// A creature's movement tempo. The energy pool is transient and resets to 0.
    speed: Option<SpeedKind>,
    /// (row name, reveal style, already discovered) for a floor trap. The
    /// loader finds the row again by name ([`TrapDef::lookup`]).
    trap: Option<(String, TrapReveal, bool)>,
    /// A coin's row name — see `Pickup`. The loader finds the row again by
    /// name ([`coin_row`]).
    #[serde(default)]
    pickup: Option<String>,
    /// The two promises a staircase settles (`Plated`, `Forged`). Unlike every
    /// other condition they are not lifted by the stairs, so a save that forgot
    /// them would quietly eat a coin.
    #[serde(default)]
    plated: u8,
    #[serde(default)]
    forged: u8,
    /// The player's active-spell bar, by row name.
    #[serde(default)]
    spellset: Option<Vec<String>>,
    /// Who is wearing this piece of gear, as an index into the saved entity
    /// list — `None` when it is loose in a pack or on the floor. An index
    /// rather than an id because ids are ephemeral; it is remapped on load the
    /// same way [`EntitySave::backpack`] is.
    #[serde(default)]
    equipped_by: Option<u32>,
    /// Marker: the player's boon companion. Its [`Faction::Ally`] rides in
    /// [`EntitySave::faction`].
    #[serde(default)]
    helper: bool,
    /// Marker: a frozen corpse ([`crate::ice::IceCube`]).
    #[serde(default)]
    ice_cube: bool,
    /// Where an aggravated monster is heading, `(tx, ty)`. See [`Aggravated`].
    #[serde(default)]
    aggravated: Option<(u16, u16)>,
    /// The player's pull toward the cacodaemon/eudaemon poles. See
    /// [`Alignment`].
    #[serde(default)]
    alignment: Option<i8>,
    /// A deck's remaining effects, bottom first, as row names. See [`Deck`].
    /// The loader finds each row again by name ([`DeckEffect::named`]).
    #[serde(default)]
    deck: Option<Vec<String>>,
    /// The id of the catalog row this entity was made from (see
    /// [`content_id_of`]). The loader reads the row back by it, and rebuilds
    /// [`Name`] from it, so nothing depends on what a row is called in the
    /// language that wrote the save. `None` for the player, whose name is
    /// whatever they typed, and for anything with no such row.
    #[serde(borrow)]
    content: Option<Cow<'a, str>>,
    /// A xeroc still in disguise. Its saved name is the look-alike's, so
    /// [`content`](Self::content) holds the species row instead and the loader
    /// keeps the saved name. See [`Mimic`].
    #[serde(default)]
    mimic: bool,
}

/// The version of the bytes [`save_game`] writes, stored as the file's first
/// field. Bump it whenever a saved struct or enum changes shape: a field added,
/// removed or reordered, a variant inserted anywhere but the end.
///
/// A file under any other version is refused by name instead of failing as a
/// postcard parse error. `release/bump.lua` reads this line: it refuses a
/// `patch` release when the value changed since the last tag, because a changed
/// save format is a minor bump.
pub const SAVE_VERSION: u16 = 22;

/// Splits a save file into its version and the [`SaveGame`] behind it, and
/// refuses any version but [`SAVE_VERSION`]. A file written before saves were
/// versioned starts with a different number, so it is refused here too.
fn decode(bytes: &[u8]) -> std::io::Result<SaveGame<'_>> {
    let invalid = |e: postcard::Error| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
    let (version, rest) = postcard::take_from_bytes::<u16>(bytes).map_err(invalid)?;
    if version != SAVE_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "this save is version {version}, but this build reads version {SAVE_VERSION}: \
                 it was written by another release, or before saves were versioned"
            ),
        ));
    }
    postcard::from_bytes(rest).map_err(invalid)
}

#[derive(Serialize, Deserialize)]
struct SaveGame<'a> {
    #[serde(borrow)]
    entities: Vec<EntitySave<'a>>,
    #[serde(borrow)]
    player_name: Cow<'a, str>,
    /// The current dungeon depth.
    depth: u8,
    /// How many times the player has changed floors — salts `content_rng`, so a
    /// reload lands on the same re-roll of the current floor's contents.
    floor_changes: u32,
    /// The seed the run was originally created from.
    rng_seed: u64,
    /// The live RNG state, so the stream continues exactly where it left off.
    rng_state: ChaCha12Rng,
    /// The current floor's dark-room mask (see [`Map::dark`]). Rebuilt from the
    /// seed on load, then overwritten with this so any room a wand of light lit
    /// stays lit.
    #[serde(deserialize_with = "saved_tiles")]
    dark_tiles: FixedBitSet,
    /// Tiles a wand of digging turned from rock to passage: the one thing the
    /// seed cannot rebuild about the map.
    #[serde(default)]
    dug_tiles: Vec<u32>,
    /// "Clear data": set when the run was won. The file is kept rather than
    /// deleted; the loader recognises it and asks before starting over.
    cleared: bool,
    /// Whether the spirits have turned on the player for good. See
    /// [`crate::components::SpiritsHostile`].
    #[serde(default)]
    spirits_hostile: bool,
    /// The bestiary row the player wears (`-am <species>`), by [`MonsterDef::name`],
    /// the id that survives a translation. Stored, not read back from the
    /// player's [`Name`]: a nihil who typed "dragon" at the prompt has the same
    /// name as a dragon.
    #[serde(borrow)]
    monster_body: Option<Cow<'a, str>>,
    /// [`Kills`]: each name a corpse died under, and how many.
    #[serde(borrow)]
    kills: Vec<(Cow<'a, str>, u32)>,
    /// [`Floors::last`]: the run's length (`-fast` is 6), so a reload keeps it.
    floors: u8,
    /// [`Endless::enabled`]: whether the run is `-endless`, so a reload keeps it.
    endless: bool,
    /// [`crate::conduct::Conducts`]: the broken ones, a bit each.
    conducts: u16,
}

/// The winner's details, pulled from a won game's clear-data save file.
pub struct ClearData {
    /// The name the winner played under, already run through
    /// [`strip_control_chars`] so it is safe to print to a terminal.
    pub player_name: String,
}

/// Strips control characters (C0, DEL and C1) from a string read out of a save
/// file.
///
/// A save is untrusted the moment it can come from anywhere but this build's
/// own [`save_game`] — a shared file, a bug report attachment — and its
/// `player_name` reaches a real terminal verbatim (`clear_data_prompt`, the
/// status line) rather than through a bounds check like the entity indices
/// below. Without this, a crafted name carrying an escape sequence runs on
/// whoever loads the file.
///
/// ```
/// use models::strip_control_chars;
///
/// // The escape byte goes; the text around it stays.
/// assert_eq!(strip_control_chars("nihil\x1b[31m"), "nihil[31m");
/// ```
pub fn strip_control_chars(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// The most characters a player name may hold.
pub const NAME_MAX: usize = 13;

/// Why a typed player name is refused.
#[derive(Debug, PartialEq)]
pub enum NameFault {
    /// More than [`NAME_MAX`] characters.
    TooLong,
    /// Holds a control character: an escape sequence, a tab, a newline.
    ControlChar,
    /// A Windows device name (`nul`, `con`, `com1`, ...), which Windows will
    /// not let a file carry whatever its extension.
    Reserved,
    /// The leaderboard's own file name, which a save must not land on.
    Leaderboard,
}

/// What is wrong with `name` as a player name, if anything. Names come from the
/// command line and from recordings, and they reach file names, the terminal and
/// the leaderboard, so these two are refused rather than quietly repaired.
///
/// ```
/// use models::{name_fault, NameFault};
///
/// assert_eq!(name_fault("bae"), None);
/// assert_eq!(name_fault("bae\x1b[31m"), Some(NameFault::ControlChar));
/// assert_eq!(name_fault("a name far too long"), Some(NameFault::TooLong));
/// ```
pub fn name_fault(name: &str) -> Option<NameFault> {
    if name.chars().any(char::is_control) {
        Some(NameFault::ControlChar)
    } else if name.chars().count() > NAME_MAX {
        Some(NameFault::TooLong)
    } else if is_device_name(name) {
        Some(NameFault::Reserved)
    } else if is_leaderboard_name(name) {
        Some(NameFault::Leaderboard)
    } else {
        None
    }
}

/// Whether Windows reserves `name` as a device: `CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`-`COM9` and `LPT1`-`LPT9`, in any case.
fn is_device_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (name.len() == 4
            && (name.starts_with("COM") || name.starts_with("LPT"))
            && matches!(name.as_bytes()[3], b'1'..=b'9'))
}

/// Whether a save named `name` would be `leaderboard.sav`, in any case. The
/// other boards' names are longer than [`NAME_MAX`].
fn is_leaderboard_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("leaderboard")
}

/// `name` as read back from a file the game wrote: control characters dropped,
/// cut to [`NAME_MAX`] characters. A hand-edited or shared file does not get
/// to refuse a run the way a typed name does, so it is repaired instead.
pub fn clean_name(name: &str) -> String {
    strip_control_chars(name).chars().take(NAME_MAX).collect()
}

/// `name` cut down to what is safe in a file name on every OS: letters and
/// digits stay, `-` and `_` stay, everything else becomes `_`, and no more than
/// 64 characters are kept. A Windows device name such as `nul` gets a `_` in
/// front, `leaderboard` does too, and an empty name becomes `_`. A name is typed by the player, so
/// `../x` must not climb out of the data dir. Every file name built from player
/// text goes through here.
///
/// ```
/// use models::file_safe;
///
/// assert_eq!(file_safe("../x y"), "___x_y");
/// assert_eq!(file_safe(""), "_");
/// ```
pub fn file_safe(name: &str) -> String {
    let safe: String = name
        .chars()
        .take(64)
        .map(|c| match c.is_alphanumeric() || c == '-' || c == '_' {
            true => c,
            false => '_',
        })
        .collect();
    if safe.is_empty() || is_device_name(&safe) || is_leaderboard_name(&safe) {
        format!("_{safe}")
    } else {
        safe
    }
}

/// If `path` holds the clear data of a won run, returns the winner's name.
/// `Ok(None)` for an ordinary save — or one this build can no longer parse, so
/// the normal load path can report that instead.
pub fn clear_data(path: impl AsRef<Path>) -> std::io::Result<Option<ClearData>> {
    let bytes = std::fs::read(path)?;
    let Ok(save) = decode(&bytes) else {
        return Ok(None);
    };
    Ok(save.cleared.then(|| ClearData {
        player_name: clean_name(&save.player_name),
    }))
}

/// The tiles a wand of digging has opened on this floor, as indices into
/// [`Map::tiles`]: whatever the seed builds as rock that no longer is.
fn dug_tiles(world: &World) -> Vec<u32> {
    let pristine = crate::map::pristine_tiles(
        world,
        world.resource::<RngSeed>().0,
        world.resource::<Depth>().what,
    );
    world
        .resource::<Map>()
        .tiles
        .iter()
        .zip(pristine)
        .enumerate()
        .filter(|&(_, (&now, was))| was == TileType::Wall && now != TileType::Wall)
        .map(|(i, _)| i as u32)
        .collect()
}

/// Writes the whole run to `path` as a postcard file, replacing whatever was
/// there. Entities are saved by index, so [`load_game`] can rebuild every link
/// between them (a pack's items, who wears what).
///
/// Three things are left out on purpose. The map is rebuilt from the seed and
/// the depth, with only the tiles that changed (dark rooms, dug walls)
/// saved on top. The message log starts fresh on load. And [`FxRng`] and
/// [`Speed::energy`] reset: one only draws decoration, the other is a transient
/// that zero is a fair restart for.
///
/// Fails with the I/O error if `path` cannot be created or written, and wraps a
/// serialisation failure in [`std::io::ErrorKind::Other`]. A failed write leaves
/// the old file at `path` whole (see `write_atomically`).
///
/// Panics if the world has no [`PlayerName`], [`Depth`], [`RngSeed`],
/// [`GameRng`] or [`Map`] resource. A world set up by the engine and
/// [`crate::initialize_world`] has them all.
///
/// ```
/// use bevy_ecs::prelude::*;
/// use models::*;
/// use rand::{RngCore, SeedableRng};
///
/// # fn fresh(seed: u64, name: &str) -> World {
/// #     let mut w = World::new();
/// #     w.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(seed)));
/// #     w.insert_resource(RngSeed(seed));
/// #     w.init_resource::<GameLog>();
/// #     w.insert_resource(PlayerName { what: name.into() });
/// #     w
/// # }
/// let path = std::env::temp_dir().join(format!("nihilurk-doc-{}.sav", std::process::id()));
/// let path = path.to_str().unwrap();
///
/// let mut run = fresh(1, "NIHIL");
/// initialize_world(&mut run);
/// save_game(&mut run, path).unwrap();
///
/// // A reload picks the dice up where the run left them, not at a fresh draw.
/// let mut reloaded = fresh(2, "OTHER");
/// load_game(&mut reloaded, path).unwrap();
/// let a = run.resource_mut::<GameRng>().0.next_u64();
/// let b = reloaded.resource_mut::<GameRng>().0.next_u64();
/// assert_eq!(a, b);
/// assert_eq!(reloaded.resource::<PlayerName>().what, "NIHIL");
/// # std::fs::remove_file(path).unwrap();
/// ```
pub fn save_game(world: &mut World, path: impl AsRef<Path>) -> std::io::Result<()> {
    let mut ents: Vec<Entity> = world.iter_entities().map(|e| e.id()).collect();
    ents.sort_by_key(|e| e.index());
    let index_map: HashMap<Entity, u32> = ents
        .iter()
        .enumerate()
        .map(|(i, e)| (*e, i as u32))
        .collect();

    let mut entities = Vec::with_capacity(ents.len());
    for &e in &ents {
        let er = world.entity(e);
        let name = er.get::<Name>().map(|n| n.what.as_str());
        entities.push(EntitySave {
            position: er.get::<Position>().map(|p| (p.x, p.y)),
            renderable: er
                .get::<Renderable>()
                .map(|r| (r.glyph, color_to_u8(&r.color))),
            player: er.contains::<Player>(),
            hidden: er.contains::<Hidden>(),
            invisible: er.contains::<Invisible>(),
            consume: er.contains::<Consume>(),
            amulet: er.contains::<Amulet>(),
            name: name.map(Cow::Borrowed),
            viewshed: er
                .get::<Viewshed>()
                .map(|v| (v.range, v.revealed_tiles.clone())),
            fighter: er.get::<Fighter>().map(|f| {
                (
                    f.hp,
                    f.max_hp,
                    f.armor,
                    f.power,
                    f.max_power,
                    f.armor_bonus,
                    f.power_bonus,
                )
            }),
            magic: er.get::<Magic>().copied(),
            faction: er.get::<Faction>().copied(),
            backpack: er.get::<Backpack>().map(|b| {
                b.items
                    .iter()
                    .filter_map(|i| index_map.get(i).copied())
                    .collect()
            }),
            score: er.get::<Score>().map(|s| s.value),
            mob: er.get::<Mob>().map(|m| m.movement_type),
            item: er.contains::<Item>(),
            value: er.get::<Value>().map(|v| v.amount),
            potion: er.get::<Potion>().map(|p| p.row.name.to_string()),
            battery: er.get::<Battery>().map(|b| b.charges),
            wand: er.get::<Wand>().map(|w| w.row.name.to_string()),
            ranged: er.get::<Ranged>().map(|r| r.range),
            scroll: er.get::<Scroll>().map(|s| s.row.name.to_string()),
            ring: er.get::<Ring>().map(|r| r.row.name.to_string()),
            equipped: er.get::<Equipped>().map(|e| e.slot),
            power_die: er.get::<PowerDie>().map(|m| m.0),
            power_bonus: er.get::<PowerBonus>().map(|m| m.0),
            armor_die: er.get::<ArmorDie>().map(|m| m.0),
            armor_bonus: er.get::<ArmorBonus>().map(|m| m.0),
            throw_bonus: er.get::<ThrowBonus>().map(|m| m.0),
            max_hp_bonus: er.get::<MaxHpBonus>().map(|m| m.0),
            stack: er.get::<Stack>().map(|s| s.count),
            curse: er.contains::<Curse>(),
            megacurse: er.contains::<MegaCurse>(),
            known_quality: er.contains::<KnownQuality>(),
            vorpal: er.get::<Vorpal>().map(|v| Cow::Borrowed(v.bane.as_str())),
            effects: effects_of(world, e).iter().map(SavedEffect::of).collect(),
            speed: er.get::<Speed>().map(|s| s.kind),
            trap: er
                .get::<Trap>()
                .map(|t| (t.row.name.to_string(), t.reveal, t.revealed)),
            pickup: er.get::<Pickup>().map(|p| p.row.name.to_string()),
            plated: er.get::<Plated>().map_or(0, |p| p.0),
            forged: er.get::<Forged>().map_or(0, |p| p.0),
            spellset: er
                .get::<Spellset>()
                .map(|m| m.slots.iter().map(|s| s.name.to_string()).collect()),
            equipped_by: er
                .get::<Equipped>()
                .and_then(|e| e.by)
                .and_then(|w| index_map.get(&w).copied()),
            helper: er.contains::<Helper>(),
            ice_cube: er.contains::<crate::ice::IceCube>(),
            aggravated: er.get::<Aggravated>().map(|a| (a.tx, a.ty)),
            alignment: er.get::<Alignment>().map(|a| a.0),
            deck: er
                .get::<Deck>()
                .map(|d| d.effects.iter().map(|e| e.name().to_string()).collect()),
            mimic: er.contains::<Mimic>(),
            content: match (er.contains::<Player>(), er.contains::<Mimic>()) {
                (true, _) => None,
                (_, true) => BESTIARY
                    .iter()
                    .find(|m| m.mimics)
                    .map(|m| Cow::Borrowed(m.name)),
                _ => name.and_then(content_id_of).map(Cow::Borrowed),
            },
        });
    }

    let monster_body = ents.iter().find_map(|&e| {
        let er = world.entity(e);
        er.contains::<Player>()
            .then(|| {
                er.get::<crate::body::MonsterBody>()
                    .map(|b| Cow::Borrowed(b.0.name))
            })
            .flatten()
    });

    let save = SaveGame {
        entities,
        player_name: Cow::Borrowed(world.resource::<PlayerName>().what.as_str()),
        depth: world.resource::<Depth>().what,
        floor_changes: world.get_resource::<FloorChanges>().map_or(0, |c| c.count),
        rng_seed: world.resource::<RngSeed>().0,
        rng_state: world.resource::<GameRng>().0.clone(),
        dark_tiles: world.resource::<Map>().dark.clone(),
        dug_tiles: dug_tiles(world),
        cleared: world.get_resource::<Ending>().is_some_and(|e| e.player_won),
        spirits_hostile: world.get_resource::<SpiritsHostile>().is_some_and(|s| s.0),
        floors: Floors::of(world).last,
        endless: world.get_resource::<Endless>().is_some_and(|e| e.enabled),
        monster_body,
        kills: world.get_resource::<Kills>().map_or_else(Vec::new, |k| {
            k.by_name
                .iter()
                .map(|(name, count)| (Cow::Borrowed(name.as_str()), *count))
                .collect()
        }),
        conducts: world
            .get_resource::<crate::conduct::Conducts>()
            .map_or(0, |c| c.broken),
    };

    write_atomically(path, |writer| {
        postcard::to_io(&(SAVE_VERSION, &save), writer)
            .map(|_| ())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
    })
}

/// Where nihilurk keeps its files: saves and the leaderboard.
/// `NIHILURK_DATA` wins when it is set. Otherwise the OS convention:
/// `$XDG_DATA_HOME/nihilurk` (or `~/.local/share/nihilurk`) on Linux and the
/// BSDs, `~/Library/Application Support/nihilurk` on macOS,
/// `%APPDATA%\nihilurk` on Windows. With none of those set, the current
/// directory. Nothing is created until the first write.
pub fn data_dir() -> PathBuf {
    data_dir_from(std::env::consts::OS, |key| std::env::var_os(key))
}

/// [`data_dir`] with the OS and the environment passed in. An empty variable
/// counts as unset, and so does a relative `XDG_DATA_HOME`, which the XDG
/// spec says to ignore.
fn data_dir_from(os: &str, var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let set = |key: &str| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = set("NIHILURK_DATA") {
        return dir;
    }
    let base = match os {
        "windows" => set("APPDATA"),
        "macos" => set("HOME").map(|home| home.join("Library/Application Support")),
        _ => set("XDG_DATA_HOME")
            .filter(|dir| dir.is_absolute())
            .or_else(|| set("HOME").map(|home| home.join(".local/share"))),
    };
    base.map_or_else(|| PathBuf::from("."), |dir| dir.join("nihilurk"))
}

/// `path` with `suffix` stuck on the end of its file name: `lurk.sav` and
/// `.tmp` make `lurk.sav.tmp`.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Makes the directory `path` sits in, if it has one and it is missing.
pub(crate) fn make_parent_dir(path: &Path) -> std::io::Result<()> {
    match path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => std::fs::create_dir_all(dir),
        None => Ok(()),
    }
}

/// Opens a new, empty `path` for writing. Whatever sits there is removed first
/// — a symlink goes, its target does not — and `create_new` refuses to open
/// anything that appears in the gap, so a planted link is never written through.
pub fn create_fresh(path: &Path) -> std::io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Writes `path` by way of a sibling `<path>.tmp` that is synced and then
/// renamed over it, so a crash or an error mid-write leaves the old file
/// whole. Every file the game writes goes through here: the save and the
/// leaderboard. Makes the directory first if it is missing. The
/// directory is not synced after the rename, so a power cut right then can
/// come back with the old file, but never a torn one.
pub(crate) fn write_atomically(
    path: impl AsRef<Path>,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let path = path.as_ref();
    make_parent_dir(path)?;
    let tmp = with_suffix(path, ".tmp");
    let result = create_fresh(&tmp)
        .and_then(|file| {
            let mut writer = std::io::BufWriter::new(file);
            write(&mut writer)?;
            writer.into_inner().map_err(|e| e.into_error())?.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `es`, without the marks of other kinds of things if it is the player. What
/// is an item, a monster, an ice cube or a trap can be picked up or destroyed.
fn only_a_player(es: EntitySave) -> EntitySave {
    if !es.player {
        return es;
    }
    EntitySave {
        item: false,
        mob: None,
        ice_cube: false,
        trap: None,
        ..es
    }
}

/// Rebuilds the world from a postcard save file. Inserts GameState, GameLog,
/// PlayerName, Depth, FloorChanges and Kills resources; all other resources must
/// already be present.
///
/// The message log is not part of the save — a reload always starts with a
/// fresh [`GameLog`] (just the welcome line), same as a brand new run.
pub fn load_game(world: &mut World, path: impl AsRef<Path>) -> std::io::Result<()> {
    let bytes = std::fs::read(path)?;
    let save = decode(&bytes)?;
    let body_def = match save.monster_body.as_deref() {
        None => None,
        Some(id) => Some(MonsterDef::lookup(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("this save names a species, {id:?}, that this build does not know"),
            )
        })?),
    };

    world.insert_resource(GameState::new());
    world.insert_resource(BloodStains::new());
    world.insert_resource(Smoke::new());
    world.insert_resource(Corpses::new());
    world.insert_resource(GameLog::default());
    world.insert_resource(PlayerName {
        what: clean_name(&save.player_name),
    });
    world.insert_resource(Depth { what: save.depth });
    world.insert_resource(FloorChanges {
        count: save.floor_changes,
    });
    world.insert_resource(Kills {
        by_name: save
            .kills
            .iter()
            .map(|(name, count)| (strip_control_chars(name), *count))
            .collect(),
    });
    world.insert_resource(crate::conduct::Conducts {
        broken: save.conducts,
    });
    world.insert_resource(RngSeed(save.rng_seed));
    world.insert_resource(GameRng(save.rng_state));
    world.insert_resource(FxRng::new(save.rng_seed));
    world.insert_resource(DungeonLord::default());
    world.insert_resource(SpiritsHostile(save.spirits_hostile));

    if let Some(def) = body_def {
        world.insert_resource(crate::body::StartingBody(crate::body::Body::Monster(def)));
    }
    world.insert_resource(Floors::new(save.floors.max(1)));
    world.insert_resource(Endless {
        enabled: save.endless,
    });
    regenerate_map(world, save.rng_seed, save.depth);
    {
        let mut map = world.resource_mut::<Map>();
        let mut dark = save.dark_tiles;
        dark.grow(map.tiles.len());
        map.dark = dark;
        for i in save.dug_tiles {
            if let Some(tile) = map.tiles.get_mut(i as usize)
                && *tile == TileType::Wall
            {
                *tile = TileType::Passage;
            }
        }
    }

    // The deepest floor has no down-stair: the seed-built map still carries one,
    // so carve it back to plain floor. The Element of Yoord entity (or its place
    // in the pack) comes back from the save itself.
    let endless = world.get_resource::<Endless>().is_some_and(|e| e.enabled);
    let last = world
        .get_resource::<Floors>()
        .map_or(FINAL_DEPTH, |f| f.last);
    if save.depth >= last && !endless {
        let mut map = world.resource_mut::<Map>();
        if let Some(i) = map.tiles.iter().position(|&t| t == TileType::Downstairs) {
            map.tiles[i] = TileType::Room;
        }
    }

    let count = save.entities.len();

    // `backpack` and `equipped_by` are raw indices into this same list, with
    // nothing upstream bounding them — a save is untrusted the moment it can
    // come from anywhere but this build's own `save_game` (a shared file, a
    // bug report attachment). Check every one before the loop below indexes
    // `new_ents` with it, so a crafted save fails to load instead of panicking.
    let index_in_range = |idx: u32| (idx as usize) < count;
    let indices_valid = save.entities.iter().all(|es| {
        es.backpack
            .as_ref()
            .is_none_or(|items| items.iter().all(|&idx| index_in_range(idx)))
            && es.equipped_by.is_none_or(index_in_range)
    });
    if !indices_valid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file names an entity index outside its own entity list",
        ));
    }
    let on_the_map = save.entities.iter().all(|es| {
        es.position
            .is_none_or(|(x, y)| x < MAP_WIDTH && y < MAP_HEIGHT)
    });
    if !on_the_map {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file puts something off the map",
        ));
    }
    let players: Vec<&EntitySave> = save.entities.iter().filter(|es| es.player).collect();
    let one_whole_player = matches!(
        players[..],
        [es] if es.position.is_some() && es.fighter.is_some() && es.viewshed.is_some()
    );
    if !one_whole_player {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file does not hold exactly one player with a place, a body and eyes",
        ));
    }
    let player_in_a_pack = save
        .entities
        .iter()
        .filter_map(|es| es.backpack.as_ref())
        .flatten()
        .any(|&idx| save.entities[idx as usize].player);
    if player_in_a_pack {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file puts the player in a pack",
        ));
    }
    let mobs_placed = save
        .entities
        .iter()
        .all(|es| es.mob.is_none() || (es.position.is_some() && es.faction.is_some()));
    if !mobs_placed {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file holds a monster with no position or no side",
        ));
    }
    let rows_known = save.entities.iter().all(|es| {
        es.wand
            .as_deref()
            .is_none_or(|name| wand_row(name).is_some())
            && es
                .potion
                .as_deref()
                .is_none_or(|name| potion_row(name).is_some())
            && es
                .scroll
                .as_deref()
                .is_none_or(|name| scroll_row(name).is_some())
            && es
                .trap
                .as_ref()
                .is_none_or(|(name, _, _)| TrapDef::lookup(name).is_some())
            && es
                .pickup
                .as_deref()
                .is_none_or(|name| coin_row(name).is_some())
            && es
                .ring
                .as_deref()
                .is_none_or(|name| ring_row(name).is_some())
            && es
                .deck
                .iter()
                .flatten()
                .all(|name| DeckEffect::named(name).is_some())
            && es
                .spellset
                .iter()
                .flatten()
                .all(|name| spell_row(name).is_some())
    });
    if !rows_known {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "save file names a wand, potion, scroll, trap, coin, card, ring or spell this build has no row for",
        ));
    }

    let mut new_ents = Vec::with_capacity(count);
    for _ in 0..count {
        new_ents.push(world.spawn_empty().id());
    }

    let mut retired = 0usize;
    let mut bearers: Vec<Entity> = Vec::new();

    for (i, es) in save.entities.into_iter().map(only_a_player).enumerate() {
        let mut em = world.entity_mut(new_ents[i]);

        if let Some((x, y)) = es.position {
            em.insert(Position { x, y });
        }
        if let Some((glyph, color)) = es.renderable {
            em.insert(Renderable {
                glyph,
                color: u8_to_color(color),
            });
        }
        if es.player {
            em.insert(Player);
        }
        if es.hidden {
            em.insert(Hidden);
        }
        if es.invisible {
            em.insert(Invisible);
        }
        if es.consume {
            em.insert(Consume);
        }
        if es.amulet {
            em.insert(Amulet);
        }
        let content = es.content.as_deref();
        let entity_name = match content {
            Some(id) if !es.mimic => Some(strings::content_name(id).to_string()),
            _ => es.name.map(|n| n.into_owned()),
        };
        if let Some(n) = &entity_name {
            em.insert(Name { what: n.clone() });
        }
        if let Some((range, revealed_tiles)) = es.viewshed {
            em.insert(Viewshed {
                visible_tiles: Vec::new(),
                revealed_tiles,
                range,
                dirty: true,
            });
        }
        if let Some((hp, max_hp, armor, power, max_power, armor_bonus, power_bonus)) = es.fighter {
            em.insert(Fighter {
                hp,
                max_hp,
                armor,
                power,
                max_power,
                armor_bonus,
                power_bonus,
            });
        }
        // The player always carries a magic pool; fall back to a full one if the
        // save somehow lacks it.
        if let Some(magic) = es.magic.or_else(|| {
            es.player.then_some(Magic {
                points: START_MAGIC,
                max_points: START_MAGIC,
            })
        }) {
            em.insert(magic);
        }
        if let Some(f) = es.faction {
            em.insert(f);
        }
        if let Some(items) = es.backpack {
            let mapped: Vec<Entity> = items.iter().map(|&idx| new_ents[idx as usize]).collect();
            em.insert(Backpack { items: mapped });
        }
        if let Some(s) = es.score {
            em.insert(Score { value: s });
        }
        if let Some(m) = es.mob {
            let movement_type = match m {
                MovementType::Aggravated { tx, ty } => {
                    em.insert(Aggravated { tx, ty });
                    MovementType::Chase
                }
                other => other,
            };
            em.insert(Mob { movement_type });
        }
        if let Some((tx, ty)) = es.aggravated {
            em.insert(Aggravated { tx, ty });
        }
        if es.player || es.mob.is_some() {
            em.insert(Blood);
        }
        if es.item {
            em.insert(Item);
        }
        if let Some(v) = es.value {
            em.insert(Value { amount: v });
        }
        if let Some(row) = es.potion.as_deref().and_then(potion_row) {
            em.insert(Potion { row });
        }
        if let Some(b) = es.battery {
            em.insert(Battery { charges: b });
        }
        if let Some(row) = es.wand.as_deref().and_then(wand_row) {
            em.insert(Wand { row });
        }
        if let Some(r) = es.ranged {
            em.insert(Ranged { range: r });
        }
        if let Some(row) = es.scroll.as_deref().and_then(scroll_row) {
            em.insert(Scroll { row });
        }
        if let Some(def) = es.ring.as_deref().and_then(ring_row) {
            em.insert(Ring { row: def });
            em.insert(Grants(def.grants));
            if let Some(on_wear) = def.on_wear {
                em.insert(on_wear);
            }
        }
        if let Some(slot) = es.equipped {
            // The wearer comes back as an index into the saved entity list and
            // is remapped here, the same way pack contents are: gear stays on
            // across a save, in the same hand and on the same body.
            let by = es.equipped_by.map(|i| new_ents[i as usize]);
            if let Some(wearer) = by {
                if !bearers.contains(&wearer) {
                    bearers.push(wearer);
                }
            }
            em.insert(Equipped { by, slot });
        }
        if let Some(n) = es.power_die {
            em.insert(PowerDie(n));
        }
        if let Some(id) = content {
            restore_from_catalog(&mut em, id);
        }
        if let Some(n) = es.power_bonus {
            em.insert(PowerBonus(n));
        }
        if let Some(n) = es.armor_die {
            em.insert(ArmorDie(n));
        }
        if let Some(n) = es.armor_bonus {
            em.insert(ArmorBonus(n));
        }
        if let Some(n) = es.throw_bonus {
            em.insert(ThrowBonus(n));
        }
        if let Some(n) = es.max_hp_bonus {
            em.insert(MaxHpBonus(n));
        }
        if let Some(count) = es.stack {
            em.insert(Stack { count });
        }
        if es.curse {
            em.insert(Curse);
        }
        if es.megacurse {
            em.insert(MegaCurse);
        }
        if es.known_quality {
            em.insert(KnownQuality);
        }
        if let Some(bane) = es.vorpal {
            em.insert(Vorpal {
                bane: bane.into_owned(),
            });
        }
        let species = match es.player {
            true => body_def,
            false => content.and_then(MonsterDef::lookup),
        };
        if let Some(def) = species {
            if !def.grants.is_empty() {
                em.insert(Grants(def.grants));
            }
            if let Some(kind) = def.spirit_kind {
                em.insert(kind);
            }
            if let Some(event) = def.spirit_event {
                em.insert(event);
            }
            if es.player {
                em.insert(crate::body::MonsterBody(def));
            }
        }
        let held: Vec<Held> = es.effects.iter().filter_map(SavedEffect::held).collect();
        retired += es.effects.len() - held.len();
        attach_effects(&mut em, &held);
        if es.player || es.mob.is_some() {
            em.insert(Speed::new(es.speed.unwrap_or_default()));
        }
        if let Some((name, reveal, revealed)) = es.trap
            && let Some(row) = TrapDef::lookup(&name)
        {
            em.insert(Trap {
                row,
                reveal,
                revealed,
            });
        }
        if let Some(row) = es.pickup.as_deref().and_then(coin_row) {
            em.insert(Pickup { row });
        }
        if es.plated > 0 {
            em.insert(Plated(es.plated));
        }
        if es.forged > 0 {
            em.insert(Forged(es.forged));
        }
        if es.mimic {
            em.insert(Mimic);
        }
        if es.helper {
            em.insert(Helper);
        }
        if es.ice_cube {
            em.insert(crate::ice::IceCube);
        }
        if let Some(names) = es.spellset {
            let slots = names.iter().filter_map(|n| spell_row(n)).collect();
            em.insert(Spellset { slots });
        }
        if let Some(a) = es.alignment {
            em.insert(Alignment(a));
        }
        if let Some(names) = es.deck {
            let effects = names.iter().filter_map(|n| DeckEffect::named(n)).collect();
            em.insert(Deck { effects });
        }
    }

    for bearer in bearers {
        crate::equipment::seed_max_hp_ledger(world, bearer);
        crate::equipment::sync_equipment_effects(world, bearer);
    }

    if retired > 0 {
        let line = match retired {
            1 => strings::retired_enchantment_singular().to_string(),
            n => strings::retired_enchantment_plural(n),
        };
        world.resource_mut::<GameLog>().add(line);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use rand::SeedableRng;
    use std::io::Write;

    #[test]
    fn every_saved_colour_survives_the_byte_codec() {
        use Color::*;
        let palette = [
            Black,
            DarkGrey,
            Red,
            DarkRed,
            Green,
            DarkGreen,
            Yellow,
            DarkYellow,
            Blue,
            DarkBlue,
            Magenta,
            DarkMagenta,
            Cyan,
            DarkCyan,
            White,
            Grey,
        ];
        for (n, c) in palette.into_iter().enumerate() {
            assert_eq!(color_to_u8(&c), n as u8);
            assert_eq!(u8_to_color(n as u8), c);
        }
    }

    #[test]
    fn a_name_is_thirteen_characters_without_control_characters() {
        assert_eq!(name_fault("ABCDEFGHIJKLM"), None);
        assert_eq!(name_fault("Zoë Júnior"), None);
        assert_eq!(name_fault("ABCDEFGHIJKLMN"), Some(NameFault::TooLong));
        assert_eq!(name_fault("bae\x1b[31m"), Some(NameFault::ControlChar));
        assert_eq!(name_fault("a\tb"), Some(NameFault::ControlChar));
        assert_eq!(clean_name("ab\x1bcdefghijklmnop"), "abcdefghijklm");
    }

    #[test]
    fn a_windows_device_name_is_no_name() {
        for name in ["nul", "NUL", "Con", "prn", "aux", "com1", "LPT9"] {
            assert_eq!(name_fault(name), Some(NameFault::Reserved), "{name}");
            assert!(!file_safe(name).eq_ignore_ascii_case(name), "{name}");
        }
        assert_eq!(file_safe("nul"), "_nul");
        assert_eq!(name_fault("null"), None);
        assert_eq!(name_fault("com10"), None);
        assert_eq!(name_fault("console"), None);
    }

    /// A save by the leaderboard's name would sit on the leaderboard's file.
    #[test]
    fn the_leaderboards_name_is_no_name() {
        let board = crate::leaderboard::path(crate::leaderboard::Board::Normal);
        let stem = board.file_stem().unwrap().to_str().unwrap();
        for name in [stem.to_string(), stem.to_uppercase()] {
            assert!(name_fault(&name).is_some(), "{name}");
            assert!(!file_safe(&name).eq_ignore_ascii_case(stem), "{name}");
        }
        assert_eq!(name_fault("leaderboards"), None);
    }

    #[test]
    fn a_file_name_keeps_words_and_loses_paths_and_length() {
        assert_eq!(file_safe("Zoë-9_x"), "Zoë-9_x");
        assert_eq!(file_safe("/etc/passwd"), "_etc_passwd");
        assert_eq!(file_safe("..\\..\\x"), "______x");
        assert_eq!(file_safe(&"a".repeat(200)).chars().count(), 64);
    }

    #[test]
    fn a_write_that_fails_halfway_leaves_the_old_file_whole() {
        let path = Scratch::new("saveload-atomic-fails");
        std::fs::write(&path, b"the old run").unwrap();

        let result = write_atomically(&path, |w| {
            w.write_all(b"half a")?;
            w.flush()?;
            Err(std::io::Error::other("killed mid-write"))
        });

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"the old run");
        assert!(!with_suffix(path.path(), ".tmp").exists());
    }

    #[test]
    fn a_first_write_makes_the_directory_it_lands_in() {
        let dir = Scratch::new("saveload-atomic-dir");
        let path = dir.path().join("nested").join("lurk.sav");

        write_atomically(&path, |w| w.write_all(b"a run")).unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"a run");
    }

    /// The data directory `data_dir_from` picks on `os` when the environment
    /// holds only `vars`, so the test never reads the real environment.
    fn resolve(os: &str, vars: &[(&str, &str)]) -> std::path::PathBuf {
        data_dir_from(os, |key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| std::ffi::OsString::from(v))
        })
    }

    #[test]
    fn the_data_dir_follows_each_os_convention() {
        use std::path::PathBuf;
        let xdg = std::env::temp_dir();
        assert_eq!(
            resolve(
                "linux",
                &[
                    ("XDG_DATA_HOME", xdg.to_str().unwrap()),
                    ("HOME", "/home/b")
                ]
            ),
            xdg.join("nihilurk")
        );
        assert_eq!(
            resolve("freebsd", &[("HOME", "/home/b")]),
            PathBuf::from("/home/b")
                .join(".local/share")
                .join("nihilurk")
        );
        assert_eq!(
            resolve("macos", &[("HOME", "/Users/b"), ("XDG_DATA_HOME", "/xdg")]),
            PathBuf::from("/Users/b")
                .join("Library/Application Support")
                .join("nihilurk")
        );
        assert_eq!(
            resolve("windows", &[("APPDATA", "C:\\Users\\b\\AppData\\Roaming")]),
            PathBuf::from("C:\\Users\\b\\AppData\\Roaming").join("nihilurk")
        );
    }

    /// An [`EntitySave`] with every field at its empty default, so a test only
    /// has to name the field it actually cares about.
    fn blank_entity<'a>() -> EntitySave<'a> {
        EntitySave {
            position: None,
            renderable: None,
            player: false,
            hidden: false,
            invisible: false,
            consume: false,
            amulet: false,
            name: None,
            viewshed: None,
            fighter: None,
            magic: None,
            faction: None,
            backpack: None,
            score: None,
            mob: None,
            item: false,
            value: None,
            potion: None,
            battery: None,
            wand: None,
            ranged: None,
            scroll: None,
            ring: None,
            equipped: None,
            power_die: None,
            power_bonus: None,
            armor_die: None,
            armor_bonus: None,
            throw_bonus: None,
            max_hp_bonus: None,
            stack: None,
            curse: false,
            megacurse: false,
            known_quality: false,
            vorpal: None,
            effects: Vec::new(),
            speed: None,
            trap: None,
            pickup: None,
            plated: 0,
            forged: 0,
            spellset: None,
            equipped_by: None,
            helper: false,
            mimic: false,
            ice_cube: false,
            aggravated: None,
            alignment: None,
            deck: None,
            content: None,
        }
    }

    /// The least a save's player can be: somewhere, alive and with eyes.
    fn blank_player<'a>() -> EntitySave<'a> {
        EntitySave {
            player: true,
            position: Some((1, 1)),
            fighter: Some((1, 1, 0, 0, 0, 0, 0)),
            viewshed: Some((1, FixedBitSet::new())),
            ..blank_entity()
        }
    }

    /// A [`SaveGame`] with every field at its empty default.
    fn blank_save<'a>(entities: Vec<EntitySave<'a>>) -> SaveGame<'a> {
        SaveGame {
            entities,
            player_name: Cow::Borrowed("X"),
            depth: 1,
            floor_changes: 0,
            rng_seed: 1,
            rng_state: ChaCha12Rng::seed_from_u64(1),
            dark_tiles: FixedBitSet::with_capacity(1),
            dug_tiles: Vec::new(),
            cleared: false,
            spirits_hostile: false,
            monster_body: None,
            kills: Vec::new(),
            floors: FINAL_DEPTH,
            endless: false,
            conducts: 0,
        }
    }

    /// The bytes of `save` as `save_game` would write them, under `version`.
    fn encode(version: u16, save: &SaveGame) -> Vec<u8> {
        postcard::to_allocvec(&(version, save)).unwrap()
    }

    /// A save is untrusted the moment it can come from anywhere but this
    /// build's own [`save_game`] — a shared file, a bug report attachment.
    /// `backpack` and `equipped_by` are raw indices into the saved entity
    /// list with nothing upstream bounding them, so a crafted save naming an
    /// index past the end of the list must fail to load rather than index
    /// straight into `new_ents`.
    fn crafted_save_with_backpack_index(index: u32) -> Vec<u8> {
        let mut entity = blank_player();
        entity.backpack = Some(vec![index]);
        encode(SAVE_VERSION, &blank_save(vec![entity]))
    }

    /// Loads `bytes` as a save file into a world with the resources a load
    /// expects. `tag` names the scratch file.
    fn load_bytes(tag: &str, bytes: &[u8]) -> std::io::Result<World> {
        let path = Scratch::new(&format!("saveload-{tag}"));
        std::fs::write(&path, bytes).unwrap();
        let mut world = World::new();
        world.insert_resource(GameRng(ChaCha12Rng::seed_from_u64(2)));
        world.insert_resource(RngSeed(2));
        world.init_resource::<GameLog>();
        world.insert_resource(PlayerName { what: "Y".into() });
        load_game(&mut world, &path).map(|_| world)
    }

    #[test]
    fn an_out_of_range_backpack_index_is_rejected_not_indexed() {
        for index in [1, 2, u32::MAX] {
            let bytes = crafted_save_with_backpack_index(index);
            assert!(
                load_bytes("oob", &bytes).is_err(),
                "a crafted save with an out-of-range backpack index must error, not panic"
            );
        }
    }

    #[test]
    fn an_out_of_range_equipped_by_index_is_rejected_not_indexed() {
        let mut entity = blank_player();
        entity.equipped_by = Some(1);
        let err = load_bytes(
            "oob-equipped",
            &encode(SAVE_VERSION, &blank_save(vec![entity])),
        )
        .err()
        .expect("a crafted save with an out-of-range wearer must not load");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    /// [`FixedBitSet`]'s own decoder panics on a byte count that is no multiple
    /// of eight, and believes whatever length it is told.
    #[test]
    fn a_tile_mask_its_bytes_cannot_fill_is_refused() {
        for (length, data) in [(64u64, &[0u8; 3][..]), (u64::MAX, &[0; 8]), (1, &[])] {
            let bytes = postcard::to_allocvec(&(length, data)).unwrap();
            assert!(postcard::from_bytes::<SavedBits>(&bytes).is_err());
        }
    }

    #[test]
    fn a_tile_mask_comes_back_bit_for_bit() {
        for length in [0, 1, 63, 64, 65, 200] {
            let mut mask = FixedBitSet::with_capacity(length);
            mask.extend((0..length).filter(|i| i % 3 == 0));
            let bytes = postcard::to_allocvec(&mask).unwrap();
            let back: SavedBits = postcard::from_bytes(&bytes).unwrap();
            assert_eq!(back.0, mask, "{length}");
        }
    }

    /// The monsters' turn reads where each one stands and whose side it is on.
    #[test]
    fn a_monster_with_no_place_or_no_side_is_refused() {
        for (position, faction) in [(None, Some(Faction::Monster)), (Some((1, 1)), None)] {
            let mut entity = blank_entity();
            entity.mob = Some(MovementType::Chase);
            entity.position = position;
            entity.faction = faction;
            let bytes = encode(SAVE_VERSION, &blank_save(vec![blank_player(), entity]));
            let err = load_bytes("placeless", &bytes).err().unwrap();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    /// A turn reads the map under everything that has a place on it.
    #[test]
    fn a_save_with_something_off_the_map_is_refused() {
        for (x, y, loads) in [
            (MAP_WIDTH - 1, MAP_HEIGHT - 1, true),
            (MAP_WIDTH, 0, false),
            (0, MAP_HEIGHT, false),
            (MAP_WIDTH + 1, 0, false),
            (0, MAP_HEIGHT + 1, false),
            (u16::MAX, u16::MAX, false),
        ] {
            let mut thing = blank_entity();
            thing.position = Some((x, y));
            let bytes = encode(SAVE_VERSION, &blank_save(vec![blank_player(), thing]));
            let loaded = load_bytes("off-map", &bytes);
            assert_eq!(loaded.is_ok(), loads, "({x}, {y})");
        }
    }

    /// Every turn belongs to one player, who stands somewhere, sees and can be
    /// hurt.
    #[test]
    fn a_save_without_exactly_one_whole_player_is_refused() {
        let missing = |take: fn(&mut EntitySave)| {
            let mut player = blank_player();
            take(&mut player);
            vec![player]
        };
        for (what, entities, loads) in [
            ("one", vec![blank_player()], true),
            ("nobody", vec![blank_entity()], false),
            ("nothing", vec![], false),
            ("two", vec![blank_player(), blank_player()], false),
            ("placeless", missing(|p| p.position = None), false),
            ("bodiless", missing(|p| p.fighter = None), false),
            ("eyeless", missing(|p| p.viewshed = None), false),
        ] {
            let bytes = encode(SAVE_VERSION, &blank_save(entities));
            assert_eq!(load_bytes("players", &bytes).is_ok(), loads, "{what}");
        }
    }

    #[test]
    fn the_last_floor_loads_without_a_way_down() {
        for (past, goes_down) in [(-1, true), (0, false), (1, false)] {
            let mut save = blank_save(vec![blank_player()]);
            save.depth = save.floors.wrapping_add_signed(past);
            let w = load_bytes("last-floor", &encode(SAVE_VERSION, &save)).unwrap();
            let stairs = w.resource::<Map>().tiles.contains(&TileType::Downstairs);
            assert_eq!(stairs, goes_down, "{past:+}");
        }
    }

    /// A run has at least one floor, whatever the file says.
    #[test]
    fn a_run_of_no_floors_loads_as_a_run_of_one() {
        for (saved, loaded) in [(0, 1), (1, 1), (2, 2)] {
            let mut save = blank_save(vec![blank_player()]);
            save.floors = saved;
            let w = load_bytes("floors", &encode(SAVE_VERSION, &save)).unwrap();
            assert_eq!(w.resource::<Floors>().last, loaded);
        }
    }

    #[test]
    fn plating_and_forging_come_back_and_bare_gear_stays_bare() {
        let mut worked = blank_entity();
        worked.item = true;
        worked.plated = 2;
        worked.forged = 1;
        let mut thin = blank_entity();
        thin.item = true;
        thin.plated = 1;
        let mut bare = blank_entity();
        bare.item = true;
        let mut w = load_bytes(
            "plated",
            &encode(
                SAVE_VERSION,
                &blank_save(vec![blank_player(), worked, thin, bare]),
            ),
        )
        .unwrap();
        let mut plated: Vec<u8> = w.query::<&Plated>().iter(&w).map(|p| p.0).collect();
        let mut forged: Vec<u8> = w.query::<&Forged>().iter(&w).map(|f| f.0).collect();
        plated.sort();
        forged.sort();
        assert_eq!(plated, [1, 2]);
        assert_eq!(forged, [1]);
    }

    /// Loads one entity holding `effects`, and returns the game log's lines.
    fn log_after_loading_effects(tag: &str, effects: Vec<SavedEffect>) -> Vec<String> {
        let mut entity = blank_player();
        entity.effects = effects;
        let w = load_one(tag, entity);
        w.resource::<GameLog>().history.clone()
    }

    fn saved_effect(id: &str) -> SavedEffect {
        SavedEffect {
            id: id.to_string(),
            lifetime: SavedLifetime::Permanent,
            count: 1,
        }
    }

    #[test]
    fn an_effect_this_build_lacks_is_retired_with_one_line() {
        let log = log_after_loading_effects(
            "retired",
            vec![
                saved_effect(crate::effects::EFFECTS[0].id),
                saved_effect("no such effect"),
            ],
        );
        assert_eq!(log, [strings::retired_enchantment_singular()]);
    }

    #[test]
    fn a_load_that_retires_nothing_says_nothing() {
        let log = log_after_loading_effects(
            "retired-none",
            vec![saved_effect(crate::effects::EFFECTS[0].id)],
        );
        assert!(log.is_empty(), "{log:?}");
    }

    #[test]
    fn a_loaded_monster_still_bleeds() {
        let mut entity = blank_entity();
        entity.mob = Some(MovementType::Chase);
        entity.position = Some((1, 1));
        entity.faction = Some(Faction::Monster);
        let mut w = load_one("bleeds", entity);
        let mut bleeding = w.query_filtered::<&Mob, With<Blood>>();
        assert_eq!(bleeding.iter(&w).count(), 1);
    }

    #[test]
    fn clear_data_leaves_a_save_from_another_version_to_the_loader() {
        let mut save = blank_save(vec![blank_entity()]);
        save.cleared = true;
        let path = Scratch::new("saveload-clear-version");
        std::fs::write(&path, encode(SAVE_VERSION + 1, &save)).unwrap();
        let clear = clear_data(&path).unwrap();
        assert!(clear.is_none());
    }

    #[test]
    fn a_save_naming_a_species_this_build_lacks_is_refused() {
        let mut save = blank_save(vec![blank_entity()]);
        save.monster_body = Some(Cow::Borrowed("no such species"));
        let err = load_bytes("species", &encode(SAVE_VERSION, &save))
            .err()
            .expect("an unknown species must not load as a plain nihil");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("no such species"));
    }

    /// Every saved field set to a value no empty default shares, the wide ones
    /// past a one-byte varint, and each enum at its last variant: inserting a
    /// variant anywhere before it moves its index and changes the bytes, while
    /// appending one (which the module docs allow) does not. A new field is a
    /// compile error here, which is the point.
    fn full_entity<'a>() -> EntitySave<'a> {
        EntitySave {
            position: Some((700, 300)),
            renderable: Some(('@', 14)),
            player: true,
            hidden: true,
            invisible: true,
            consume: true,
            amulet: true,
            name: Some(Cow::Borrowed("name")),
            viewshed: Some((9, bits(&[3, 69]))),
            fighter: Some((300, 301, -2, 5, 6, 7, 8)),
            magic: Some(Magic {
                points: 3,
                max_points: 4,
            }),
            faction: Some(Faction::Spirits),
            backpack: Some(vec![1, 300]),
            score: Some(-5000),
            mob: Some(MovementType::Ambush),
            item: true,
            value: Some(300),
            potion: Some("a potion row".to_string()),
            battery: Some(-3),
            wand: Some("a wand row".to_string()),
            ranged: Some(300),
            scroll: Some("a scroll row".to_string()),
            ring: Some("a ring row".to_string()),
            equipped: Some(Slot::Finger),
            power_die: Some(300),
            power_bonus: Some(-300),
            armor_die: Some(301),
            armor_bonus: Some(-301),
            throw_bonus: Some(302),
            max_hp_bonus: None,
            stack: Some(200),
            curse: true,
            megacurse: true,
            known_quality: true,
            vorpal: Some(Cow::Borrowed("bane")),
            effects: vec![
                SavedEffect {
                    id: "first".into(),
                    lifetime: SavedLifetime::Turns(300),
                    count: 0,
                },
                SavedEffect {
                    id: "second".into(),
                    lifetime: SavedLifetime::NextAction,
                    count: 0,
                },
            ],
            speed: Some(SpeedKind::Quick),
            trap: Some(("a trap row".to_string(), TrapReveal::Triggered, true)),
            pickup: Some("a coin row".to_string()),
            plated: 1,
            forged: 1,
            spellset: Some(vec!["Gate Down".to_string()]),
            equipped_by: Some(300),
            helper: true,
            mimic: true,
            ice_cube: true,
            aggravated: Some((700, 701)),
            alignment: Some(-100),
            deck: Some(vec!["an effect row".to_string()]),
            content: Some(Cow::Borrowed("a content row")),
        }
    }

    /// A 70-tile set with the tiles in `set` marked.
    fn bits(set: &[usize]) -> FixedBitSet {
        let mut bits = FixedBitSet::with_capacity(70);
        bits.extend(set.iter().copied());
        bits
    }

    /// A [`SaveGame`] holding [`full_entity`] and a blank entity, with the
    /// top-level fields it names set the same way: a value no default
    /// shares, the wide ones past a one-byte varint.
    fn full_save<'a>() -> SaveGame<'a> {
        let mut save = blank_save(vec![full_entity(), blank_entity()]);
        save.player_name = Cow::Borrowed("player");
        save.depth = 200;
        save.floor_changes = 70_000;
        save.rng_seed = 0x0123_4567_89ab_cdef;
        save.dark_tiles = bits(&[0, 64]);
        save.dug_tiles = vec![1, 70_000];
        save.cleared = true;
        save.spirits_hostile = true;
        save.monster_body = Some(Cow::Borrowed("dragon"));
        save.kills = vec![(Cow::Borrowed("rat"), 70_000)];
        save
    }

    /// The version a save starts with, and the bytes after it.
    fn split_header(bytes: &[u8]) -> (u16, &[u8]) {
        postcard::take_from_bytes::<u16>(bytes).expect("a version leads the file")
    }

    const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/save.bin");

    /// The bytes of [`full_save`] are checked in. A change to a saved struct,
    /// or to a serialised dependency such as the RNG, changes them, and the
    /// test then asks for two things in order: bump [`SAVE_VERSION`], then
    /// regenerate the file. It will not regenerate under the old version, so a
    /// format change cannot slip into a release as a patch.
    #[test]
    fn the_save_layout_only_changes_with_the_version() {
        let now = encode(SAVE_VERSION, &full_save());
        let (now_version, now_body) = split_header(&now);
        let golden = std::fs::read(GOLDEN).unwrap_or_default();
        let (golden_version, golden_body) = match golden.is_empty() {
            true => (0, &golden[..]),
            false => split_header(&golden),
        };
        if now_body != golden_body {
            assert_ne!(
                now_version, golden_version,
                "the saved layout changed, but SAVE_VERSION is still {now_version}. Bump it in \
                 saveload.rs: old saves no longer load, so this ships as a minor release."
            );
        }
        if std::env::var_os("NIHILURK_REGEN_GOLDEN").is_some() {
            std::fs::create_dir_all(std::path::Path::new(GOLDEN).parent().unwrap()).unwrap();
            std::fs::write(GOLDEN, &now).unwrap();
            return;
        }
        assert!(
            now == golden,
            "tests/golden/save.bin is out of date. Regenerate it with \
             `NIHILURK_REGEN_GOLDEN=1 cargo test -p nihilurk-models --lib the_save_layout`"
        );
        decode(&golden).expect("the checked-in save still decodes");
    }

    /// Loads a save holding only `entity`, and fails the test if it refuses.
    /// Loads `entity`, with a player beside it if it is not one.
    fn load_one(tag: &str, entity: EntitySave) -> World {
        let entities = match entity.player {
            true => vec![entity],
            false => vec![entity, blank_player()],
        };
        load_bytes(tag, &encode(SAVE_VERSION, &blank_save(entities)))
            .expect("a well-formed save loads")
    }

    #[test]
    fn a_saved_content_id_wins_over_the_saved_name() {
        let mut entity = blank_entity();
        entity.name = Some(Cow::Borrowed("a name no row has"));
        entity.content = Some(Cow::Borrowed("arrow"));
        let mut w = load_one("id-wins", entity);
        let arrow = w.query_filtered::<Entity, With<Projectile>>().single(&w);
        assert_eq!(
            crate::helpers::item_label(&w, arrow),
            strings::content_name("arrow")
        );
    }

    /// A save carrying a `player_name` with control/escape bytes -- a shared
    /// save is untrusted the same way a crafted backpack index is, and this
    /// field reaches a real terminal verbatim (`clear_data_prompt`, the HUD)
    /// rather than an index bounds-check.
    fn crafted_save_with_player_name(name: &str, cleared: bool) -> Vec<u8> {
        let mut save = blank_save(vec![blank_entity()]);
        save.player_name = Cow::Borrowed(name);
        save.cleared = cleared;
        encode(SAVE_VERSION, &save)
    }

    #[test]
    fn clear_data_strips_control_bytes_from_the_winners_name() {
        let evil = "Bae\u{1b}]0;pwned\u{7}";
        let bytes = crafted_save_with_player_name(evil, true);
        let path = Scratch::new("saveload-clear-ctrl");
        std::fs::write(&path, &bytes).unwrap();
        let clear = clear_data(&path).unwrap();
        let name = clear
            .expect("cleared=true must read back as clear data")
            .player_name;
        assert!(
            !name.chars().any(|c| c.is_control()),
            "clear-data player name still has control bytes: {name:?}"
        );
    }

    fn file(tag: &str) -> Scratch {
        Scratch::new(&format!("saveload-{tag}"))
    }

    /// Saves `world` and hands back the bytes on the disk.
    fn saved(tag: &str, world: &mut World) -> Vec<u8> {
        let path = file(tag);
        save_game(world, &path).unwrap();
        std::fs::read(&path).unwrap()
    }

    /// One piece of floor loot carrying every item row and number there is.
    fn laden_item<'a>() -> EntitySave<'a> {
        EntitySave {
            position: Some((7, 9)),
            renderable: Some(('!', 6)),
            invisible: true,
            hidden: true,
            consume: true,
            amulet: true,
            item: true,
            name: Some(Cow::Borrowed("relic of all trades")),
            value: Some(300),
            potion: Some(crate::catalog::POTIONS[0].name.to_string()),
            battery: Some(-3),
            wand: Some(crate::catalog::WANDS[0].name.to_string()),
            ranged: Some(6),
            scroll: Some(crate::catalog::SCROLLS[0].name.to_string()),
            pickup: Some(crate::catalog::COINS[0].name.to_string()),
            equipped: Some(Slot::Hand),
            equipped_by: Some(0),
            power_die: Some(8),
            power_bonus: Some(-2),
            armor_die: Some(3),
            armor_bonus: Some(1),
            throw_bonus: Some(2),
            max_hp_bonus: Some(5),
            stack: Some(12),
            curse: true,
            megacurse: true,
            known_quality: true,
            vorpal: Some(Cow::Borrowed("bane")),
            plated: 2,
            forged: 1,
            deck: Some(vec![
                crate::catalog::SCROLLS[0].name.to_string(),
                crate::catalog::POTIONS[0].name.to_string(),
            ]),
            ..blank_entity()
        }
    }

    /// One creature carrying everything a body can.
    fn laden_creature<'a>(player: bool) -> EntitySave<'a> {
        let held = [
            SavedLifetime::Permanent,
            SavedLifetime::Floor,
            SavedLifetime::Turns(300),
            SavedLifetime::NextAction,
        ];
        EntitySave {
            position: Some((5, 6)),
            renderable: Some(('@', 14)),
            player,
            name: Some(Cow::Borrowed("nobody in the bestiary")),
            viewshed: Some((9, bits(&[3, 69]))),
            fighter: Some((30, 31, 2, 5, 6, 7, 8)),
            magic: Some(Magic {
                points: 3,
                max_points: 4,
            }),
            faction: Some(Faction::Ally),
            backpack: Some(vec![1, 2]),
            score: Some(-5000),
            mob: (!player).then_some(MovementType::Ambush),
            effects: held
                .into_iter()
                .zip(crate::effects::EFFECTS)
                .map(|(lifetime, effect)| SavedEffect {
                    id: effect.id.to_string(),
                    lifetime,
                    count: 1,
                })
                .collect(),
            speed: Some(SpeedKind::Quick),
            spellset: Some(vec![crate::catalog::SPELLS[0].name.to_string()]),
            helper: true,
            ice_cube: !player,
            aggravated: Some((70, 11)),
            alignment: Some(-100),
            ..blank_entity()
        }
    }

    /// Whatever goes into a save comes out of a load and goes into the next
    /// save byte for byte, so nothing is lost or invented on the way through.
    #[test]
    fn a_save_that_is_loaded_and_saved_again_is_the_same_save() {
        let mut save = blank_save(vec![
            laden_creature(true),
            laden_item(),
            blank_entity(),
            laden_creature(false),
        ]);
        save.floor_changes = 70_000;
        save.spirits_hostile = true;
        save.kills = vec![(Cow::Borrowed("rat"), 70_000), (Cow::Borrowed("bat"), 1)];
        save.conducts = 5;
        save.floors = 6;
        save.endless = true;
        save.depth = 9;
        let mut w = load_bytes("again-1", &encode(SAVE_VERSION, &save)).unwrap();

        let first = saved("again-2", &mut w);
        let again = decode(&first).unwrap();
        for (before, after) in save.entities.iter().zip(&again.entities) {
            let bytes = |e: &EntitySave| postcard::to_allocvec(e).unwrap();
            assert_eq!(bytes(before), bytes(after));
        }
        assert_eq!(again.entities.len(), save.entities.len());
        let tally = |kills: &[(Cow<str>, u32)]| {
            let mut tally: Vec<_> = kills.iter().map(|(n, c)| (n.to_string(), *c)).collect();
            tally.sort();
            tally
        };
        assert_eq!(tally(&again.kills), tally(&save.kills));
        assert_eq!(
            (again.depth, again.floors, again.endless, again.conducts),
            (9, 6, true, 5)
        );
        assert_eq!(again.floor_changes, 70_000);
        assert!(again.spirits_hostile);

        let mut reloaded = load_bytes("again-3", &first).unwrap();
        assert_eq!(saved("again-4", &mut reloaded), first);
    }

    /// The smallest worlds there are: the player alone, and the player with one
    /// entity of each other kind the save writes a different content row for.
    #[test]
    fn a_player_alone_or_with_one_thing_survives_a_save() {
        let named = |name: &'static str| EntitySave {
            name: Some(Cow::Borrowed(name)),
            ..blank_entity()
        };
        let disguise = EntitySave {
            mimic: true,
            ..named("dagger")
        };
        let you = || EntitySave {
            magic: Some(Magic {
                points: 1,
                max_points: 1,
            }),
            speed: Some(SpeedKind::Normal),
            name: Some(Cow::Borrowed("NIHIL")),
            ..blank_player()
        };
        for (i, entities) in [
            vec![you()],
            vec![you(), disguise],
            vec![you(), named("dagger")],
        ]
        .into_iter()
        .enumerate()
        {
            let count = entities.len();
            let bytes = encode(SAVE_VERSION, &blank_save(entities));
            let mut w = load_bytes(&format!("tiny-{i}"), &bytes).unwrap();
            let out = saved(&format!("tiny-out-{i}"), &mut w);
            let again = decode(&out).unwrap();
            assert_eq!(again.entities.len(), count);
            let (yours, things): (Vec<_>, Vec<_>) = again.entities.iter().partition(|e| e.player);
            assert_eq!(yours[0].name.as_deref(), Some("NIHIL"));
            assert!(yours[0].content.is_none());
            for thing in things {
                assert_eq!(thing.name.as_deref(), Some("dagger"));
                assert!(thing.content.is_some(), "case {i}");
            }
        }
    }

    /// Saving takes the world as it is, with a player or without.
    #[test]
    fn a_world_without_a_player_is_written_whole() {
        let dagger = |mimic| EntitySave {
            name: Some(Cow::Borrowed("dagger")),
            mimic,
            ..blank_entity()
        };
        for (i, things) in [vec![], vec![dagger(true)], vec![dagger(false)]]
            .into_iter()
            .enumerate()
        {
            let count = things.len();
            let entities = things.into_iter().chain([blank_player()]).collect();
            let bytes = encode(SAVE_VERSION, &blank_save(entities));
            let mut w = load_bytes(&format!("alone-{i}"), &bytes).unwrap();
            let you = w.query_filtered::<Entity, With<Player>>().single(&w);
            w.despawn(you);

            let out = saved(&format!("alone-out-{i}"), &mut w);

            let again = decode(&out).unwrap();
            assert_eq!(again.entities.len(), count);
            assert!(again.entities.iter().all(|e| e.content.is_some()));
        }
    }

    /// Items are picked up, monsters die, cubes are kicked and traps are spent.
    /// None of it happens to the player, whatever the save says.
    #[test]
    fn a_player_with_the_marks_of_other_things_loads_as_a_player_only() {
        let marked = |entity: EntitySave<'static>| EntitySave {
            item: true,
            mob: Some(MovementType::Chase),
            faction: Some(Faction::Monster),
            position: Some((1, 1)),
            ice_cube: true,
            trap: Some((
                crate::traps::TRAPS[0].name.to_string(),
                TrapReveal::Triggered,
                true,
            )),
            ..entity
        };
        let entities = vec![marked(blank_player()), marked(blank_entity())];
        let bytes = encode(SAVE_VERSION, &blank_save(entities));
        let mut w = load_bytes("marks", &bytes).unwrap();
        let mut marks = w.query::<(
            Has<Player>,
            Has<Item>,
            Has<Mob>,
            Has<crate::ice::IceCube>,
            Has<Trap>,
        )>();
        let mut loaded: Vec<_> = marks.iter(&w).collect();
        loaded.sort();
        assert_eq!(
            loaded,
            [
                (false, true, true, true, true),
                (true, false, false, false, false)
            ]
        );
    }

    /// Using what is in a pack can destroy it, so the player is never in one.
    #[test]
    fn a_save_with_the_player_in_a_pack_is_refused() {
        let with_pack = |entity: EntitySave<'static>, index| EntitySave {
            backpack: Some(vec![index]),
            ..entity
        };
        for (what, entities, loads) in [
            ("own", vec![with_pack(blank_player(), 0)], false),
            (
                "another's",
                vec![blank_player(), with_pack(blank_entity(), 0)],
                false,
            ),
            (
                "an item",
                vec![with_pack(blank_player(), 1), blank_entity()],
                true,
            ),
        ] {
            let bytes = encode(SAVE_VERSION, &blank_save(entities));
            assert_eq!(load_bytes("packed", &bytes).is_ok(), loads, "{what}");
        }
    }

    /// A retired effect is dropped from whoever held it, and the log owns up to
    /// how many went.
    #[test]
    fn several_retired_effects_are_counted() {
        let gone = || saved_effect("no such effect");
        let log = log_after_loading_effects("retired-many", vec![gone(), gone(), gone()]);
        assert_eq!(log, [strings::retired_enchantment_plural(3)]);
    }

    /// A tunnel is put back only through rock. An index past the map, or one
    /// that names floor, changes nothing, and the last floor keeps its way down
    /// in a run with no end.
    #[test]
    fn dug_tiles_open_rock_and_nothing_else() {
        let plain = load_bytes(
            "dug-0",
            &encode(SAVE_VERSION, &blank_save(vec![blank_player()])),
        )
        .unwrap();
        let tiles = plain.resource::<Map>().tiles.clone();
        let find = |t: TileType| tiles.iter().position(|&x| x == t).unwrap() as u32;
        let (rock, stair) = (find(TileType::Wall), find(TileType::Downstairs));
        for dug in [
            vec![rock],
            vec![stair],
            vec![u32::MAX],
            vec![stair, u32::MAX, rock],
        ] {
            let mut save = blank_save(vec![blank_player()]);
            let opened = dug.contains(&rock);
            save.dug_tiles = dug;
            save.depth = 1;
            save.floors = 1;
            save.endless = true;
            let w = load_bytes("dug-1", &encode(SAVE_VERSION, &save)).unwrap();
            let map = w.resource::<Map>();
            assert_eq!(map.tiles[rock as usize] == TileType::Passage, opened);
            assert_eq!(map.tiles[stair as usize], TileType::Downstairs);
        }
    }

    /// A crafted save can claim a thing wears itself. The load still ends, and
    /// the claim comes back as it was written.
    #[test]
    fn gear_that_claims_to_wear_itself_still_loads() {
        for player in [false, true] {
            let entity = EntitySave {
                equipped_by: Some(0),
                player,
                position: Some((1, 1)),
                fighter: Some((1, 1, 0, 0, 0, 0, 0)),
                viewshed: Some((1, FixedBitSet::new())),
                ..laden_item()
            };
            let mut w = load_one("self-worn", entity);
            let (worn, gear) = w.query::<(Entity, &Equipped)>().single(&w);
            assert_eq!(gear.by, Some(worn));
        }
    }

    /// A save cut short anywhere is refused as damaged rather than loaded.
    #[test]
    fn a_save_cut_short_is_refused() {
        let whole = encode(SAVE_VERSION, &blank_save(vec![blank_player()]));
        for len in [0, 1, whole.len() / 2, whole.len() - 1] {
            let err = load_bytes("cut", &whole[..len])
                .err()
                .expect("half a save must not load");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn the_terminals_own_colour_is_saved_as_white() {
        assert_eq!(u8_to_color(color_to_u8(&Color::Reset)), Color::White);
    }

    #[test]
    fn a_file_name_keeps_letters_digits_dashes_and_underscores() {
        assert_eq!(file_safe("a-b_c 9/"), "a-b_c_9_");
        assert_eq!(file_safe(&"x".repeat(200)).len(), 64);
        assert_eq!(file_safe(""), "_");
    }

    #[test]
    fn a_bare_file_name_needs_no_directory_made() {
        make_parent_dir(Path::new("lurk.sav")).unwrap();
        let dir = file("parent");
        make_parent_dir(&dir.path().join("deep").join("lurk.sav")).unwrap();
        assert!(dir.path().join("deep").is_dir());
    }

    #[test]
    fn the_game_always_has_somewhere_to_keep_its_files() {
        assert_ne!(data_dir(), PathBuf::new());
    }

    /// A fresh file replaces a stale one, and never the directory standing
    /// where it should go.
    #[test]
    fn a_fresh_file_starts_empty_or_not_at_all() {
        let path = file("fresh");
        std::fs::write(&path, "stale").unwrap();
        drop(create_fresh(path.path()).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"");

        let dir = file("fresh-dir");
        std::fs::create_dir_all(dir.path().join("inside")).unwrap();
        let why = create_fresh(dir.path()).unwrap_err();
        assert_ne!(
            why.kind(),
            std::io::ErrorKind::AlreadyExists,
            "the error names the removal that failed, not the file still there"
        );
        assert!(dir.path().join("inside").is_dir());
    }

    /// The last bytes reach the disk only as the writer closes. A disk that is
    /// full by then leaves the old file whole and no half-written one beside it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_disk_that_fills_up_leaves_the_old_save_whole() {
        let path = file("full");
        std::fs::write(&path, "the old run").unwrap();
        let full = || std::fs::OpenOptions::new().write(true).open("/dev/full");

        let result = write_atomically(&path, |writer| {
            *writer = std::io::BufWriter::new(full()?);
            writer.write_all(b"the new run")
        });

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"the old run");
        assert!(!with_suffix(path.path(), ".tmp").exists());
    }
}
