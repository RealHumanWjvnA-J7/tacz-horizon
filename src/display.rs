//! Gun pegboards and display cases: walls of 4x4 places that each show one thing (`GunPegboardBlock`,
//! `GunDisplayCaseBlock`, their block entities, slot helpers and interaction events).

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use mod_api::{
    BlockClick, BlockEntityOnLoadEvent, BlockEntityPart, BlockEntityRef, BlockPart, BlockState, BlockUpdateFlags,
    CloneItemStackEvent, Compound, Direction, Hand, Host, HostSide, Identifier, InteractionResult, ItemKey, ItemStack,
    LevelHost, LevelRandomHost, LevelRef, LevelTicksHost, LevelWriteHost, OnPlaceEvent, PlacementContext, PlayerRef,
    PreRemoveSideEffectsEvent, ServerHost, SetPlacedByEvent, SoundSource, StateForPlacementEvent, Tag,
    UpdateShapeEvent, UseItemOnEvent, UseWithoutItemEvent,
};

use crate::runtime::TaczRuntime;
use crate::strike::with;
use crate::workbench::FACINGS;

pub const PEGBOARD: &str = "tacz:gun_pegboard";
pub const GLOW_PEGBOARD: &str = "tacz:glow_gun_pegboard";
pub const CASE: &str = "tacz:gun_display_case";

/// Places to a side, on a face, and of a pegboard that goes round a corner.
pub const GRID: usize = 4;
pub const FACE: usize = GRID * GRID;
pub const SLOTS: usize = FACE * 2;
/// How far the board's face stands from the wall.
const PLATE: f64 = 3.0 / 16.0;
/// A lock turns in at most this many cases joined together.
const MOST_JOINED: usize = 512;

/// The value of a state's property.
pub fn property<'a>(state: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = state.strip_suffix(']')?.split_once('[')?;
    rest.split(',').find_map(|p| p.strip_prefix(key)?.strip_prefix('='))
}
pub fn facing_of(state: &str) -> usize {
    property(state, "facing").and_then(|f| FACINGS.iter().position(|n| *n == f)).unwrap_or(2)
}
/// The way a facing looks, as `FACINGS` has them: each is clockwise of the one before.
pub fn step(facing: usize) -> [i32; 3] {
    [[0, 0, 1], [-1, 0, 0], [0, 0, -1], [1, 0, 0]][facing % 4]
}
fn add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| a[i] + b[i])
}
/// A direction among `FACINGS`. None for up and down.
fn flat(d: Direction) -> Option<usize> {
    match d {
        Direction::South => Some(0),
        Direction::West => Some(1),
        Direction::North => Some(2),
        Direction::East => Some(3),
        _ => None,
    }
}
/// The way whoever places a block looks.
pub fn looking(context: &PlacementContext) -> usize {
    ((crate::workbench::placement_yaw(context) / 90.0).round() as i32).rem_euclid(4) as usize
}
const fn left(facing: usize) -> usize {
    (facing + 3) % 4
}
const fn right(facing: usize) -> usize {
    (facing + 1) % 4
}

/// What a block with places is, as its state says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wall {
    pub facing: usize,
    /// The facing of the second face of a board that goes round a corner.
    pub corner: Option<usize>,
    pub case: bool,
    pub glows: bool,
    /// A locked case has its glass shut.
    pub locked: bool,
}
impl Wall {
    pub fn parse(state: &str) -> Option<Self> {
        let facing = facing_of(state);
        let (case, glows) = match state.split('[').next()? {
            PEGBOARD => (false, false),
            GLOW_PEGBOARD => (false, true),
            CASE => (true, true),
            _ => return None,
        };
        let corner = match property(state, "shape") {
            Some("corner_left") => Some(left(facing)),
            Some("corner_right") => Some(right(facing)),
            _ => None,
        };
        Some(Self { facing, corner, case, glows, locked: case && property(state, "locked") == Some("true") })
    }
    /// The facing of the face a place is on.
    pub fn slot_facing(&self, slot: usize) -> usize {
        if slot < FACE { self.facing } else { self.corner.unwrap_or(self.facing) }
    }
    /// Whether a place is there: in a corner, the boards take a column from each other.
    pub fn active(&self, slot: usize) -> bool {
        let second = slot >= FACE;
        match self.corner {
            _ if slot >= SLOTS => false,
            None => !second,
            Some(corner) => {
                let is_left = corner == left(self.facing);
                slot % GRID != if is_left == second { 0 } else { GRID - 1 }
            }
        }
    }
    /// The place at a point of the block's surface.
    pub fn slot_at(&self, pos: [i32; 3], at: [f64; 3]) -> Option<usize> {
        let [x, y, z] = std::array::from_fn(|i| at[i] - f64::from(pos[i]));
        let on = |facing: usize| {
            let depth = [z, 1.0 - x, 1.0 - z, x][facing];
            (depth - PLATE).abs() < 0.001
        };
        let (facing, first) = match self.corner {
            Some(corner) if !on(self.facing) => {
                if !on(corner) {
                    return None;
                }
                (corner, FACE)
            }
            _ => (self.facing, 0),
        };
        let u = [1.0 - x, 1.0 - z, x, z][facing];
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&y) {
            return None;
        }
        let cell = |v: f64| ((v * GRID as f64) as usize).min(GRID - 1);
        let slot = first + cell(y) * GRID + cell(u);
        self.active(slot).then_some(slot)
    }
    /// The middle of a place, right and up from the middle of its face.
    pub fn middle(slot: usize) -> [f32; 2] {
        let at = |n: usize| (n as f32 + 0.5) / GRID as f32 - 0.5;
        [at(slot % GRID), at(slot % FACE / GRID)]
    }
    /// The box drawn round a place.
    pub fn slot_box(&self, pos: [i32; 3], slot: usize) -> [[f64; 3]; 2] {
        let cell = |n: usize| n as f64 / GRID as f64;
        let (u0, y0) = (cell(slot % GRID), cell(slot % FACE / GRID));
        let (u1, y1) = (u0 + cell(1), y0 + cell(1));
        let (d0, d1) = (PLATE + 0.004, PLATE + 0.0165);
        let ([x0, x1], [z0, z1]) = match self.slot_facing(slot) {
            0 => ([1.0 - u1, 1.0 - u0], [d0, d1]),
            1 => ([1.0 - d1, 1.0 - d0], [1.0 - u1, 1.0 - u0]),
            2 => ([u0, u1], [1.0 - d1, 1.0 - d0]),
            _ => ([d0, d1], [u0, u1]),
        };
        let [x, y, z] = pos.map(f64::from);
        [[x + x0 - 0.002, y + y0 - 0.002, z + z0 - 0.002], [x + x1 + 0.002, y + y1 + 0.002, z + z1 + 0.002]]
    }
}

// The game keeps `Items` for containers, so what hangs here has a name of its own.
const SHOWN: &str = "Shown";
const TURNS: &str = "Rotations";
const COLOUR: &str = "Color";
const INHERITED: &str = "InheritedColor";
const SHAPE: &str = "SlotShape";

/// What a block entity of these holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// Each thing with its place, as the game saves a stack.
    pub items: Vec<(usize, Compound)>,
    /// How far each is turned, in eighths.
    pub turns: [u8; SLOTS],
    pub colour: Option<u32>,
    /// The colour is its neighbour's and not the item's, which comes back plain.
    pub inherited: bool,
    /// The shape the places were filled for.
    pub shape: String,
}
impl Shown {
    pub fn read(data: &Compound) -> Self {
        let mut out = Self::default();
        if let Some(Tag::List(list)) = data.get(&SHOWN.into()) {
            for entry in list {
                if let Tag::Compound(entry) = entry
                    && let Some(Tag::Byte(slot)) = entry.get(&"Slot".into())
                    && let Some(Tag::Compound(item)) = entry.get(&"Item".into())
                    && (*slot as usize) < SLOTS
                {
                    out.items.push((*slot as usize, item.clone()));
                }
            }
        }
        if let Some(Tag::ByteArray(turns)) = data.get(&TURNS.into()) {
            out.turns.iter_mut().zip(turns).for_each(|(a, b)| *a = b & 7);
        }
        if let Some(Tag::Int(colour)) = data.get(&COLOUR.into())
            && *colour >= 0
        {
            out.colour = Some(*colour as u32 & 0xFF_FFFF);
        }
        out.inherited = out.colour.is_some() && data.get(&INHERITED.into()) == Some(&Tag::Byte(1));
        if let Some(Tag::String(shape)) = data.get(&SHAPE.into()) {
            out.shape = shape.to_string_lossy().to_string();
        }
        out
    }
    pub fn data(&self) -> Compound {
        let list = self.items.iter().map(|(slot, item)| {
            let entry: Compound =
                [("Slot".into(), Tag::Byte(*slot as i8)), ("Item".into(), Tag::Compound(item.clone()))].into();
            Tag::Compound(entry)
        });
        [
            (SHOWN.into(), Tag::List(list.collect())),
            (TURNS.into(), Tag::ByteArray(self.turns.to_vec())),
            // Always there, as a client only ever adds to what it has.
            (COLOUR.into(), Tag::Int(self.colour.map_or(-1, |c| c as i32))),
            (INHERITED.into(), Tag::Byte(self.inherited.into())),
            (SHAPE.into(), Tag::String(self.shape.as_str().into())),
        ]
        .into()
    }
    pub fn at(&self, slot: usize) -> Option<&Compound> {
        self.items.iter().find(|i| i.0 == slot).map(|i| &i.1)
    }
    fn take(&mut self, slot: usize) -> Option<Compound> {
        let i = self.items.iter().position(|i| i.0 == slot)?;
        self.turns[slot] = 0;
        Some(self.items.remove(i).1)
    }
    /// What has no place any more: the board was filled for another shape.
    fn homeless(&mut self, wall: &Wall, shape: &str) -> Vec<Compound> {
        let moved = self.shape != shape;
        self.shape = shape.to_owned();
        let gone: Vec<usize> =
            self.items.iter().map(|i| i.0).filter(|s| !wall.active(*s) || (moved && *s >= FACE)).collect();
        gone.into_iter().filter_map(|s| self.take(s)).collect()
    }
}

/// Names of things seen on display, for where the game gives no way to look one up.
static KNOWN: Mutex<Vec<(String, ItemKey)>> = Mutex::new(Vec::new());

fn id_of(item: &Compound) -> Option<String> {
    match item.get(&"id".into())? {
        Tag::String(id) => Some(id.to_string_lossy().to_string()),
        _ => None,
    }
}
fn remember(host: &dyn Host, shown: &Shown) {
    let Ok(mut known) = KNOWN.lock() else { return };
    for id in shown.items.iter().filter_map(|i| id_of(&i.1)) {
        if !known.iter().any(|k| k.0 == id)
            && let Some(key) = Identifier::parse(&id).ok().and_then(|i| host.item_key(&i))
        {
            known.push((id, key));
        }
    }
}
/// A saved stack, without asking the game.
fn recall(item: &Compound) -> Option<ItemStack> {
    let id = id_of(item)?;
    let key = KNOWN.lock().ok()?.iter().find(|k| k.0 == id)?.1;
    let mut stack = ItemStack::new(key, 1)?;
    if let Some(Tag::Compound(components)) = item.get(&"components".into()) {
        stack.set_components(components.clone()).ok()?;
    }
    Some(stack)
}

/// Blocks to look after at the end of the tick: where, and whether what it saved is an old version's.
static ODD: Mutex<Vec<(String, [i32; 3])>> = Mutex::new(Vec::new());

fn look_after(dimension: &str, pos: [i32; 3]) {
    if let Ok(mut odd) = ODD.lock()
        && !odd.iter().any(|o| o.0 == dimension && o.1 == pos)
    {
        odd.push((dimension.to_owned(), pos));
    }
}

/// Gives back what lost its place, and hangs up what an older version of this mod saved.
pub fn tick(runtime: &TaczRuntime, host: &mut dyn ServerHost) {
    let odd = ODD.lock().map(|mut o| std::mem::take(&mut *o)).unwrap_or_default();
    for (dimension, pos) in odd {
        let Some(level) = host.level(&dimension) else { continue };
        let Some(name) = level.block_state(host, pos).and_then(|s| host.block_state_string(s)) else { continue };
        let Some(wall) = Wall::parse(&name) else { continue };
        let Some(entity) = host.block_entity(level, pos) else { continue };
        let Some(data) = entity.data(host) else { continue };
        let mut shown = Shown::read(&data);
        if let Some(old) = old_gun(runtime, host, &data)
            && shown.items.is_empty()
        {
            shown.items.push((GRID + 1, old));
        }
        let gone = shown.homeless(&wall, property(&name, "shape").unwrap_or_default());
        if shown.data() != data {
            let _ = entity.replace_data(host, shown.data());
        }
        for item in gone {
            if let Some(stack) = ItemStack::from_saved_nbt(host, &item) {
                let _ = level.pop_resource(host, add(pos, step(wall.facing)), stack);
            }
        }
    }
}
/// The one gun that versions before 0.8 hung on a board.
fn old_gun(runtime: &TaczRuntime, host: &dyn ServerHost, data: &Compound) -> Option<Compound> {
    let text = |key: &str| match data.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    };
    let gun: crate::gun_fsm::item_state::GunItemState = serde_json::from_str(&text("DisplayedGunState")?).ok()?;
    let store = runtime.store.load_full();
    let max = crate::gun_fsm::reload_bolt::effective_max_ammo(store.get_gun_data(&gun.gun_id)?, &gun, Some(&store));
    let mut stack = ItemStack::new(*runtime.gun_key.get()?, 1)?;
    gun.write_to_stack(Some(host), &mut stack, max);
    stack.to_saved_nbt(host)
}

/// Whether an item has a tag, as the world's data packs have it now.
fn item_in(host: &dyn Host, item: ItemKey, tag: &str) -> bool {
    let tags = host.tags();
    tags.item_tags(item).is_some_and(|all| all.iter().any(|t| tags.name(*t).is_some_and(|n| n.to_string() == tag)))
}
/// Whether a thing may go on display (`GunPegboardItemConfigRead.canPlace`).
pub fn can_show(runtime: &TaczRuntime, host: &dyn Host, item: ItemKey) -> bool {
    if item_in(host, item, "tacz:gun_pegboard/blacklist") {
        return false;
    }
    [&runtime.gun_key, &runtime.attachment_key, &runtime.ammo_key, &runtime.ammo_box_key]
        .iter()
        .any(|k| k.get() == Some(&item))
        || item_in(host, item, "tacz:gun_pegboard/whitelist")
}

fn click_sound(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], name: &str, volume: f32, pitch: f32) {
    let _ = level.play_sound(host, name, pos.map(|v| f64::from(v) + 0.5), SoundSource::Blocks, volume, pitch);
}

fn hint(host: &mut dyn ServerHost, player: PlayerRef, key: &str, words: &str) {
    let keys = vec![mod_api::Text::literal("Sneak + Use")];
    let line = mod_api::Text::translate_with_fallback(format!("gui.tacz.display_case.{key}"), words, keys);
    let _ = player.action_bar(host, line);
}

/// Hangs the held thing in the place clicked, or turns what is there.
fn used(runtime: &TaczRuntime, host: &mut dyn ServerHost, click: &BlockClick<'_>, name: &str) -> InteractionResult {
    let Some(wall) = Wall::parse(name) else { return InteractionResult::Pass };
    let (Some(player), pos) = (host.player(click.player), click.pos) else { return InteractionResult::Pass };
    let Some(level) = player.entity().level(host) else { return InteractionResult::Pass };
    let held = click.stack;
    if player.entity().is_crouching(host) == Some(true) {
        if wall.case && held.is_none() && click.hand == Hand::Main {
            turn_lock(host, level, pos, name);
            return InteractionResult::Success;
        }
        return InteractionResult::Pass;
    }
    if wall.locked {
        let gun = held.is_some_and(|s| Some(&s.item()) == runtime.gun_key.get());
        if gun || held.is_none() {
            hint(host, player, "locked_hint", "Locked: sneak and use it with an empty hand to open it");
        }
        return if gun || held.is_none() { InteractionResult::Success } else { InteractionResult::Pass };
    }
    let Some(slot) = wall.slot_at(pos, click.hit.point) else { return InteractionResult::Pass };
    let Some((entity, mut shown)) = open(host, level, pos) else { return InteractionResult::Pass };
    let sound = if shown.at(slot).is_some() {
        shown.turns[slot] = (shown.turns[slot] + 1) & 7;
        "minecraft:entity.item_frame.rotate_item"
    } else {
        if wall.case && held.is_none() && click.hand == Hand::Main {
            hint(host, player, "unlocked_hint", "Open: sneak and use it with an empty hand to lock it");
        }
        let Some(stack) = held.filter(|s| can_show(runtime, host, s.item())) else {
            return if wall.case && held.is_none() { InteractionResult::Consume } else { InteractionResult::Pass };
        };
        let mut one = stack.clone();
        let Some(item) = one.set_count(1).ok().and_then(|()| one.to_saved_nbt(host)) else {
            return InteractionResult::Pass;
        };
        shown.items.push((slot, item));
        shown.turns[slot] = 0;
        if player.has_infinite_materials(host) != Some(true)
            && let Some(living) = host.living(player.entity())
        {
            let _ = living.set_hand_item(host, click.hand, stack.clone().shrink(1));
        }
        "minecraft:entity.item_frame.add_item"
    };
    shown.shape = property(name, "shape").unwrap_or_default().to_owned();
    remember(host, &shown);
    let _ = entity.replace_data(host, shown.data());
    click_sound(host, level, pos, sound, 1.0, 1.0);
    if held.is_some() {
        crate::advancements::placed(host, player, name.split('[').next().unwrap_or_default());
    }
    InteractionResult::Consume
}
fn open(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<(BlockEntityRef, Shown)> {
    let entity = host.block_entity(level, pos)?;
    let shown = Shown::read(&entity.data(host)?);
    Some((entity, shown))
}

/// A left click takes down what it hits, and doesn't dig. True when it did.
pub fn taken(host: &mut dyn ServerHost, player: PlayerRef, pos: [i32; 3], state: BlockState) -> bool {
    let Some(name) = host.block_state_string(state) else { return false };
    let Some(wall) = Wall::parse(&name).filter(|w| !w.locked) else { return false };
    let Some(hit) = player.entity().pick(host, 6.0).filter(|h| !h.miss && h.block == pos) else { return false };
    let Some(slot) = wall.slot_at(pos, hit.location) else { return false };
    let Some(level) = player.entity().level(host) else { return false };
    let Some((entity, mut shown)) = open(host, level, pos) else { return false };
    let Some(item) = shown.take(slot) else { return false };
    let _ = entity.replace_data(host, shown.data());
    let drops = player.has_infinite_materials(host) != Some(true) || player.entity().is_crouching(host) == Some(true);
    if drops && let Some(stack) = ItemStack::from_saved_nbt(host, &item) {
        let _ = level.pop_resource(host, add(pos, step(wall.slot_facing(slot))), stack);
    }
    click_sound(host, level, pos, "minecraft:entity.item_frame.remove_item", 1.0, 1.0);
    true
}

/// Puts `things` in the places given, for the display wall command.
pub fn fill(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], things: &[(usize, ItemStack)]) -> bool {
    let Some((entity, mut shown)) = open(host, level, pos) else { return false };
    shown.shape = "straight".to_owned();
    for (slot, stack) in things {
        let Some(item) = stack.to_saved_nbt(host) else { return false };
        shown.items.push((*slot, item));
    }
    remember(host, &shown);
    entity.replace_data(host, shown.data()).is_ok()
}

// ---- cases joined together

/// The sides a case joins on, by property: left, right, up, down.
fn sides(facing: usize) -> [(&'static str, &'static str, [i32; 3]); 4] {
    [
        ("left", "right", step(left(facing))),
        ("right", "left", step(right(facing))),
        ("up", "down", [0, 1, 0]),
        ("down", "up", [0, -1, 0]),
    ]
}
fn joined(name: &str, side: &str) -> bool {
    property(name, side) == Some("true")
}
fn case_facing(name: &str) -> Option<usize> {
    name.starts_with(CASE).then(|| facing_of(name))
}
/// All cases joined to the one at `start`, with their states.
fn group(start: [i32; 3], facing: usize, state: impl Fn([i32; 3]) -> Option<String>) -> Vec<([i32; 3], String)> {
    let (mut queue, mut seen, mut out) = (VecDeque::from([start]), HashSet::new(), Vec::new());
    while let Some(pos) = queue.pop_front() {
        if seen.len() >= MOST_JOINED {
            break;
        }
        if !seen.insert(pos) {
            continue;
        }
        let Some(name) = state(pos).filter(|n| case_facing(n) == Some(facing)) else { continue };
        queue.extend(sides(facing).iter().filter(|s| joined(&name, s.0)).map(|s| add(pos, s.2)));
        out.push((pos, name));
    }
    out
}
fn turn_lock(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], name: &str) {
    let locks = property(name, "locked") != Some("true");
    let all = group(pos, facing_of(name), |p| host.block_state_string(level.block_state(host, p)?));
    for (at, name) in all {
        if let Some(state) = with(&name, "locked", if locks { "true" } else { "false" })
            .and_then(|n| host.block_state_id(&n))
        {
            let _ = level.set_block(host, at, state, BlockUpdateFlags::KNOWN_SHAPE | BlockUpdateFlags::CLIENTS);
        }
    }
    click_sound(host, level, pos, "minecraft:block.iron_door.open", 0.8, if locks { 0.9 } else { 1.1 });
}

// ---- placing

/// The board a new one was placed against, to take its colour from.
static AGAINST: Mutex<Option<([i32; 3], [i32; 3])>> = Mutex::new(None);

/// The shape of a board at `pos`: it goes round a corner with the board in front of it, unless a
/// straight one is beside it there.
fn shape_of(facing: usize, pos: [i32; 3], state: impl Fn([i32; 3]) -> Option<String>) -> &'static str {
    let board = |at: [i32; 3]| state(at).filter(|n| Wall::parse(n).is_some_and(|w| !w.case)).map(|n| facing_of(&n));
    let straight = |to: usize| board(add(pos, step(to))) == Some(facing);
    match board(add(pos, step(facing))) {
        Some(other) if other == left(facing) && !straight(right(facing)) => "corner_left",
        Some(other) if other == right(facing) && !straight(left(facing)) => "corner_right",
        _ => "straight",
    }
}

/// The server's side of the pegboards.
#[derive(Clone)]
pub struct PegboardBlock {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl BlockPart for PegboardBlock {
    fn state_for_placement(&self, level: &dyn LevelHost, event: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let name = level.state_string(event.state)?;
        let c = event.context;
        let pos = [c.pos.x, c.pos.y, c.pos.z];
        let state = |p: [i32; 3]| level.state_string(level.block_state(p)?);
        let towards = (looking(c) + 2) % 4;
        let face = flat(c.face);
        let behind = match face {
            Some(f) => add(pos, step(f).map(|v| -v)),
            None => add(pos, if c.face == Direction::Up { [0, -1, 0] } else { [0, 1, 0] }),
        };
        let against = state(behind).and_then(|n| Wall::parse(&n)).filter(|w| !w.case && !c.replace_clicked);
        let facing = match (against, face) {
            (Some(wall), _) => {
                let to = wall.corner.filter(|k| face == Some(*k)).unwrap_or(wall.facing);
                // Looked at from the front the wall goes on; along it, a board stands across.
                if to % 2 == towards % 2 { to } else { towards }
            }
            (None, Some(f)) => f,
            (None, None) => towards,
        };
        if let Ok(mut a) = AGAINST.lock() {
            *a = (against.is_some() && !c.sneaking).then_some((pos, behind));
        }
        let name = with(&name, "facing", FACINGS[facing])?;
        let name = with(&name, "dyed", "false")?;
        level.block_state_id(&with(&name, "shape", shape_of(facing, pos, state))?).map(Some)
    }

    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        let own = event.stack.and_then(dyed);
        let against = AGAINST.lock().ok().and_then(|mut a| a.take()).filter(|a| a.0 == event.pos);
        let theirs = || Some(open(host, event.level, against?.1)?.1.colour?);
        let Some(colour) = own.or_else(theirs) else { return };
        let Some((entity, mut shown)) = open(host, event.level, event.pos) else { return };
        shown.colour = Some(colour);
        shown.inherited = own.is_none();
        if let Some(state) = host
            .block_state_string(event.state)
            .and_then(|n| with(&n, "dyed", "true"))
            .and_then(|n| host.block_state_id(&n))
        {
            let _ = event.level.set_block(host, event.pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
        let _ = entity.replace_data(host, shown.data());
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, event: &mut UpdateShapeEvent) -> Option<BlockState> {
        let name = level.state_string(event.state)?;
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        let beside = [event.neighbour_pos.x, event.neighbour_pos.y, event.neighbour_pos.z];
        let shape = shape_of(facing_of(&name), pos, |p| {
            level.state_string(if p == beside { event.neighbour } else { level.block_state(p)? })
        });
        if property(&name, "shape") == Some(shape) {
            return None;
        }
        look_after(event.dimension.key().id(), pos);
        level.block_state_id(&with(&name, "shape", shape)?)
    }

    fn use_item_on(&self, host: &mut dyn ServerHost, event: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let Some(stack) = event.click.stack else { return Some(InteractionResult::TryWithEmptyHand) };
        // Another board goes beside this one.
        if self.runtime.pegboard_items.get().is_some_and(|k| k.contains(&stack.item())) {
            return Some(InteractionResult::Pass);
        }
        let name = host.block_state_string(event.state)?;
        Some(used(&self.runtime, host, event.click, &name))
    }
    fn use_without_item(&self, host: &mut dyn ServerHost, event: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let name = host.block_state_string(event.state)?;
        Some(used(&self.runtime, host, event.click, &name))
    }

    fn clone_item_stack(&self, host: &dyn Host, event: &mut CloneItemStackEvent<'_>) -> Option<ItemStack> {
        let level = host.level(event.dimension.key().id())?;
        let data = host.block_entity(level, [event.pos.x, event.pos.y, event.pos.z])?.data(host)?;
        let colour = Shown::read(&data).colour?;
        let mut stack = ItemStack::new(host.item_key(&Identifier::parse(event.block).ok()?)?, 1)?;
        dye(&mut stack, colour);
        Some(stack)
    }
}

/// The colour an item is dyed.
pub fn dyed(stack: &ItemStack) -> Option<u32> {
    match stack.components()?.as_nbt().get(&"minecraft:dyed_color".into())? {
        Tag::Int(c) => Some(*c as u32 & 0xFF_FFFF),
        _ => None,
    }
}
pub fn dye(stack: &mut ItemStack, colour: u32) {
    let patch: Compound = [("minecraft:dyed_color".into(), Tag::Int(colour as i32))].into();
    let _ = stack.apply_components(&patch);
}

/// The server's side of the display case.
#[derive(Clone)]
pub struct CaseBlock {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl BlockPart for CaseBlock {
    fn state_for_placement(&self, level: &dyn LevelHost, event: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let c = event.context;
        let pos = [c.pos.x, c.pos.y, c.pos.z];
        let state = |p: [i32; 3]| level.state_string(level.block_state(p)?);
        let face = flat(c.face);
        let behind = match face {
            Some(f) => add(pos, step(f).map(|v| -v)),
            None => add(pos, if c.face == Direction::Up { [0, -1, 0] } else { [0, 1, 0] }),
        };
        let against = state(behind).as_deref().and_then(case_facing);
        let facing = against.or(face).unwrap_or((looking(c) + 2) % 4);
        let mut name = with(&level.state_string(event.state)?, "facing", FACINGS[facing])?;
        let forced: Vec<[i32; 3]> = match against {
            Some(_) => group(behind, facing, state).into_iter().map(|g| g.0).collect(),
            None => Vec::new(),
        };
        for (side, back, to) in sides(facing) {
            let beside = add(pos, to);
            let joins = !c.sneaking
                && state(beside).is_some_and(|n| {
                    case_facing(&n) == Some(facing) && (forced.contains(&beside) || joined(&n, back))
                });
            name = with(&name, side, if joins { "true" } else { "false" })?;
        }
        level.block_state_id(&name).map(Some)
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, event: &mut UpdateShapeEvent) -> Option<BlockState> {
        let name = level.state_string(event.state)?;
        let (pos, by) = (event.pos, event.neighbour_pos);
        let to = [by.x - pos.x, by.y - pos.y, by.z - pos.z];
        let facing = facing_of(&name);
        let (side, ..) = sides(facing).into_iter().find(|s| s.2 == to)?;
        let still = level.state_string(event.neighbour).as_deref().and_then(case_facing) == Some(facing);
        if !joined(&name, side) || still {
            return None;
        }
        level.block_state_id(&with(&name, side, "false")?)
    }

    fn on_place(&self, level: &mut dyn LevelWriteHost, event: &mut OnPlaceEvent) -> mod_api::Flow {
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        if let Some(name) = level.state_string(event.state)
            && level.state_string(event.old).as_deref().and_then(case_facing).is_none()
        {
            let facing = facing_of(&name);
            for (_, back, to) in sides(facing).into_iter().filter(|s| joined(&name, s.0)) {
                let beside = add(pos, to);
                let Some(there) = level.block_state(beside).and_then(|s| level.state_string(s)) else { continue };
                if case_facing(&there) == Some(facing)
                    && !joined(&there, back)
                    && let Some(state) = with(&there, back, "true").and_then(|n| level.block_state_id(&n))
                {
                    level.set_block(beside, state, BlockUpdateFlags::KNOWN_SHAPE | BlockUpdateFlags::CLIENTS);
                }
            }
        }
        mod_api::Flow::Continue
    }

    fn use_item_on(&self, host: &mut dyn ServerHost, event: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        if event.click.stack.is_none() {
            return Some(InteractionResult::TryWithEmptyHand);
        }
        let name = host.block_state_string(event.state)?;
        Some(used(&self.runtime, host, event.click, &name))
    }
    fn use_without_item(&self, host: &mut dyn ServerHost, event: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let name = host.block_state_string(event.state)?;
        Some(used(&self.runtime, host, event.click, &name))
    }
}

/// What both keep: it falls out when the block goes.
#[derive(Clone)]
pub struct DisplayEntity;

#[mod_api::horizon_part]
impl BlockPart for DisplayEntity {}
#[mod_api::horizon_part]
impl BlockEntityPart for DisplayEntity {
    fn block_entity_on_load(&self, side: HostSide<'_>, event: &mut BlockEntityOnLoadEvent) {
        let HostSide::Server(host) = side else { return };
        let Some(data) = event.entity.data(host) else { return };
        remember(host, &Shown::read(&data));
        if data.contains_key(&"DisplayedGunState".into())
            && let Some(dimension) = event.level.dimension().id(host)
        {
            look_after(&dimension, event.pos);
        }
    }

    fn pre_remove_side_effects(&self, _: &mut dyn LevelRandomHost, event: &mut PreRemoveSideEffectsEvent<'_>) {
        event.drops.extend(Shown::read(&event.entity.nbt).items.iter().filter_map(|i| recall(&i.1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(facing: &str, shape: &str) -> Wall {
        Wall::parse(&format!("{PEGBOARD}[dyed=false,facing={facing},shape={shape}]")).unwrap()
    }

    #[test]
    fn every_place_is_hit_in_its_middle_and_nowhere_else() {
        let pos = [-3, 64, 7];
        let cases = FACINGS.iter().map(|f| Wall::parse(&format!("{CASE}[facing={f},locked=false]")).unwrap());
        let boards = FACINGS
            .iter()
            .flat_map(|f| ["straight", "corner_left", "corner_right"].map(|s| board(f, s)));
        for wall in boards.chain(cases) {
            let mut there = 0;
            for slot in 0..SLOTS {
                let [lo, hi] = wall.slot_box(pos, slot);
                let mut at: [f64; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
                // Onto the face itself.
                let facing = wall.slot_facing(slot);
                let axis = if facing % 2 == 0 { 2 } else { 0 };
                let depth = if matches!(facing, 0 | 3) { PLATE } else { 1.0 - PLATE };
                at[axis] = f64::from(pos[axis]) + depth;
                let hit = wall.slot_at(pos, at);
                if wall.active(slot) {
                    assert_eq!(hit, Some(slot), "{wall:?}");
                    there += 1;
                } else if slot < FACE {
                    assert_ne!(hit, Some(slot), "{wall:?}");
                }
            }
            assert_eq!(there, if wall.corner.is_some() { 24 } else { 16 }, "{wall:?}");
        }
        assert_eq!(Wall::middle(0), [-0.375, -0.375]);
        assert_eq!(Wall::middle(FACE + 15), [0.375, 0.375]);
    }

    #[test]
    fn boards_go_round_corners_unless_the_wall_goes_on() {
        let world = |all: Vec<([i32; 3], &'static str)>| {
            move |p: [i32; 3]| all.iter().find(|a| a.0 == p).map(|a| format!("{PEGBOARD}[facing={}]", a.1))
        };
        // North is -z: in front of a board facing north stands one facing west, its left.
        assert_eq!(shape_of(2, [0; 3], world(vec![([0, 0, -1], "west")])), "corner_left");
        assert_eq!(shape_of(2, [0; 3], world(vec![([0, 0, -1], "east")])), "corner_right");
        assert_eq!(shape_of(2, [0; 3], world(vec![([0, 0, -1], "west"), ([1, 0, 0], "north")])), "straight");
        assert_eq!(shape_of(2, [0; 3], world(vec![([0, 0, -1], "north")])), "straight");
        assert_eq!(shape_of(2, [0; 3], world(vec![])), "straight");
    }

    #[test]
    fn what_hangs_there_is_kept_and_falls_when_its_face_goes() {
        let item: Compound = [("id".into(), Tag::String("tacz:ammo".into()))].into();
        let mut shown = Shown { colour: Some(0xB0_2E26), shape: "corner_left".into(), ..Shown::default() };
        for slot in [0, 5, 20] {
            shown.items.push((slot, item.clone()));
            shown.turns[slot] = 3;
        }
        assert_eq!(Shown::read(&shown.data()), shown);
        let mut straight = shown.clone();
        assert_eq!(straight.homeless(&board("north", "straight"), "straight").len(), 1);
        assert!(straight.at(20).is_none() && straight.turns[20] == 0 && straight.at(5).is_some());
        // The second face went to the other side.
        assert_eq!(shown.homeless(&board("north", "corner_right"), "corner_right").len(), 2);
        assert!(shown.homeless(&board("north", "corner_right"), "corner_right").is_empty());
    }

    #[test]
    fn a_lock_turns_in_all_cases_joined_and_in_no_other() {
        let case = |joins: &str| format!("{CASE}[facing=north,locked=true,{joins}]");
        let (none, l, r) = ("left=false,right=false", "left=true,right=false", "left=false,right=true");
        // To a case facing north, left is west.
        let all = [([0, 0, 0], case(l)), ([-1, 0, 0], case(r)), ([1, 0, 0], case(none))];
        let state = |p: [i32; 3]| all.iter().find(|a| a.0 == p).map(|a| a.1.clone());
        let found: Vec<_> = group([0; 3], 2, state).into_iter().map(|g| g.0).collect();
        assert_eq!(found, [[0, 0, 0], [-1, 0, 0]]);
    }
}
