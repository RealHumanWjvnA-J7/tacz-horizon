//! The shooting target, the statue and the target minecart (`TargetBlock`, `StatueBlock`,
//! `TargetMinecart` and their block entities).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mod_api::{
    BlockEntityPart, BlockFace, BlockPart, BlockSignalEvent, BlockState, BlockUpdateFlags, Compound, EntityPart,
    EntityRef, EntitySpawn, GeneralEntityTickEvent, Hand, Identifier, InteractionResult, IsSignalSourceEvent,
    ItemStack, LevelHost, LevelRandomHost, LevelRef, LevelTicksHost, LevelWriteHost, PlayerRef,
    PreRemoveSideEffectsEvent, RailShape, RandomSource, ServerHost, SetPlacedByEvent, SoundSource, SpawnBody,
    StateForPlacementEvent, SupportType, Tag, Text, TickBlockEvent, UpdateShapeEvent, UseItemOnEvent,
    UseWithoutItemEvent,
};

use crate::display::{facing_of, looking, property, step};
use crate::runtime::TaczRuntime;
use crate::strike::with;
use crate::workbench::{FACINGS, replaceable};

pub const BLOCK_TARGET: &str = "tacz:target";
pub const BLOCK_STATUE: &str = "tacz:statue";
pub const ENTITY_TARGET_MINECART: &str = "target_minecart";
pub const ENTITY_TARGET_MINECART_ID: &str = "tacz:target_minecart";

/// How long a target lies down once hit, in ticks.
const RESET: i32 = 5 * 20;

/// The power a hit gives: 15 in the middle of the disc, 1 at its edge or on the post. `side` is the
/// struck side, counted as the game does.
pub fn target_power(at: [f64; 3], side: u8, upper: bool) -> i32 {
    if !upper {
        return 1;
    }
    let off = |v: f64, middle: f64| (v - v.floor() - middle).abs();
    let (x, y, z) = (off(at[0], 0.5), off(at[1], 0.32), off(at[2], 0.5));
    let from_middle = match side {
        0 | 1 => x.max(z),
        2 | 3 => x.max(y),
        _ => y.max(z),
    };
    ((15.0 * ((0.25 - from_middle) / 0.25).clamp(0.0, 1.0)).ceil() as i32).max(1)
}

/// A shot at a target, and who it was by.
#[derive(Clone, Copy, Debug)]
pub struct Shot {
    pub at: [f64; 3],
    pub side: u8,
    pub by: Option<PlayerRef>,
    /// What it would have hurt. Only bullets know.
    pub damage: Option<f32>,
}
fn tell(host: &mut dyn ServerHost, shot: &Shot, from: [f64; 3]) {
    let Some(player) = shot.by else { return };
    let Some(there) = player.entity().position(host) else { return };
    let far = (0..3).map(|i| (from[i] - there[i]).powi(2)).sum::<f64>().sqrt();
    if let Some(damage) = shot.damage {
        let words = [format!("{damage:.1}"), format!("{far:.2}")].map(Text::literal);
        let _ = player.action_bar(host, Text::translate_with_fallback(
            "message.tacz.target_minecart.hit",
            "Damage: %s, distance: %s",
            words.to_vec(),
        ));
    }
    crate::advancements::target_hit(host, player, far);
}
fn ring(host: &mut dyn ServerHost, level: LevelRef, at: [f64; 3]) {
    let volume = crate::config::TARGET_SOUND_DISTANCE.get() / 16.0;
    let pitch = 0.9 + level.with_random(host, |r| r.next_float()).unwrap_or(0.5) * 0.1;
    let _ = level.play_sound(host, "tacz:target_block_hit", at, SoundSource::Blocks, volume, pitch);
}

/// A projectile met a standing target's face: it falls and gives its signal.
pub fn target_struck(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], name: &str, shot: Shot) {
    let faces = step(facing_of(name));
    let from = crate::strike::normal(shot.side);
    if !name.starts_with(BLOCK_TARGET) || from != faces.map(|v| -v) || property(name, "stand") != Some("true") {
        return;
    }
    tell(host, &shot, shot.at);
    let upper = property(name, "half") == Some("upper");
    let post = if upper { [pos[0], pos[1] - 1, pos[2]] } else { pos };
    let Some(name) = level.block_state(host, post).and_then(|s| host.block_state_string(s)) else { return };
    let power = target_power(shot.at, shot.side, upper);
    let Some(state) = with(&name, "stand", "false")
        .and_then(|n| with(&n, "power", &power.to_string()))
        .and_then(|n| host.block_state_id(&n))
    else {
        return;
    };
    let _ = level.set_block(host, post, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    if let Some(key) = Identifier::parse(BLOCK_TARGET).ok().and_then(|_| host.block_key(BLOCK_TARGET)) {
        level.schedule_block_tick(host, post, key, RESET);
    }
    ring(host, level, post.map(|v| f64::from(v) + 0.5));
}

/// The other half of a two-block thing: `low` and `high` are its property's values.
fn halves(name: &str, key: &str, low: &str) -> [i32; 3] {
    if property(name, key) == Some(low) { [0, 1, 0] } else { [0, -1, 0] }
}
/// Places the upper half.
fn stand_up(host: &mut dyn ServerHost, event: &SetPlacedByEvent<'_>, key: &str, high: &str) {
    let [x, y, z] = event.pos;
    if let Some(state) = host
        .block_state_string(event.state)
        .and_then(|n| with(&n, key, high))
        .and_then(|n| host.block_state_id(&n))
    {
        let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
        let _ = event.level.set_block(host, [x, y + 1, z], state, flags);
    }
}
fn room_above(level: &dyn LevelHost, event: &StateForPlacementEvent<'_>) -> bool {
    let p = event.context.pos;
    level.block_state([p.x, p.y + 1, p.z]).and_then(|s| level.state_string(s)).is_some_and(|n| replaceable(&n))
}

const NAME: &str = "TargetName";
/// Whom a target is named after.
pub fn target_name(data: &Compound) -> Option<String> {
    match data.get(&NAME.into())? {
        Tag::String(s) => Some(s.to_string_lossy().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}
/// Gives a stack a name, as an anvil does.
pub fn name_stack(stack: &mut ItemStack, name: &str) {
    let patch: Compound = [("minecraft:custom_name".into(), Tag::String(name.into()))].into();
    let _ = stack.apply_components(&patch);
}

#[derive(Clone)]
pub struct TargetBlock;

#[mod_api::horizon_part]
impl BlockPart for TargetBlock {
    fn state_for_placement(&self, level: &dyn LevelHost, event: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        if !room_above(level, event) {
            return Some(None);
        }
        // Its back to whoever places it, as they will shoot at it from there.
        let name = with(&level.state_string(event.state)?, "facing", FACINGS[looking(event.context)])?;
        level.block_state_id(&name).map(Some)
    }

    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        stand_up(host, event, "half", "upper");
        if let Some(name) = event.stack.and_then(name_of)
            && let Some(entity) = host.block_entity(event.level, event.pos)
        {
            let _ = entity.replace_data(host, [(NAME.into(), Tag::String(name.as_str().into()))].into());
        }
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, event: &mut UpdateShapeEvent) -> Option<BlockState> {
        let name = level.state_string(event.state)?;
        let (pos, by) = (event.pos, event.neighbour_pos);
        if [by.x - pos.x, by.y - pos.y, by.z - pos.z] != halves(&name, "half", "lower") {
            return None;
        }
        let other = level.state_string(event.neighbour).filter(|n| n.starts_with(BLOCK_TARGET));
        let Some(other) = other else { return level.block_state_id("minecraft:air") };
        let stands = property(&other, "stand")?;
        if property(&name, "stand") == Some(stands) {
            return None;
        }
        level.block_state_id(&with(&with(&name, "stand", stands)?, "power", property(&other, "power")?)?)
    }

    fn tick_block(&self, level: &mut dyn LevelWriteHost, event: &mut TickBlockEvent) -> mod_api::Flow {
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        if let Some(name) = level.state_string(event.state)
            && property(&name, "stand") == Some("false")
            && let Some(state) = with(&name, "stand", "true")
                .and_then(|n| with(&n, "power", "0"))
                .and_then(|n| level.block_state_id(&n))
        {
            level.set_block(pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
        mod_api::Flow::Cancel
    }

    fn is_signal_source(&self, _: &dyn LevelHost, event: &mut IsSignalSourceEvent) {
        event.source = true;
    }
    fn block_signal(&self, level: &dyn LevelHost, event: &mut BlockSignalEvent) {
        if !event.direct {
            event.signal = level.state_property(event.state, "power").and_then(|p| p.parse().ok()).unwrap_or(0);
        }
    }
}

// ---- the statue

const GUN: &str = "Gun";

/// The gun a statue holds up, as the game saves a stack.
pub fn statue_gun(data: &Compound) -> Option<&Compound> {
    match data.get(&GUN.into())? {
        Tag::Compound(gun) if gun.contains_key(&"id".into()) => Some(gun),
        _ => None,
    }
}

#[derive(Clone)]
pub struct StatueBlock {
    pub runtime: Arc<TaczRuntime>,
}
impl StatueBlock {
    fn used(&self, host: &mut dyn ServerHost, click: &mod_api::BlockClick<'_>, state: BlockState) -> Option<InteractionResult> {
        let name = host.block_state_string(state)?;
        let [x, y, z] = click.pos;
        let foot = if property(&name, "part") == Some("other") { [x, y - 1, z] } else { [x, y, z] };
        let player = host.player(click.player)?;
        let level = player.entity().level(host)?;
        let gun = click.stack.filter(|s| Some(&s.item()) == self.runtime.gun_key.get());
        if gun.is_none() && click.stack.is_some() {
            return Some(InteractionResult::Consume);
        }
        let entity = host.block_entity(level, foot)?;
        let data = entity.data(host)?;
        if let Some(stack) = statue_gun(&data).and_then(|g| ItemStack::from_saved_nbt(host, g)) {
            let to = step(facing_of(&name));
            let _ = level.pop_resource(host, [foot[0] + to[0], foot[1] + 1, foot[2] + to[2]], stack);
        }
        let shown = gun.and_then(|g| g.to_saved_nbt(host)).unwrap_or_default();
        if let Some(stack) = gun
            && let Some(living) = host.living(player.entity())
        {
            let _ = living.set_hand_item(host, click.hand, stack.clone().shrink(1));
        }
        let _ = entity.replace_data(host, [(GUN.into(), Tag::Compound(shown))].into());
        if gun.is_some() {
            crate::advancements::placed(host, player, BLOCK_STATUE);
        }
        Some(InteractionResult::Success)
    }
}

#[mod_api::horizon_part]
impl BlockPart for StatueBlock {
    fn state_for_placement(&self, level: &dyn LevelHost, event: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        if !room_above(level, event) {
            return Some(None);
        }
        let facing = FACINGS[(looking(event.context) + 2) % 4];
        level.block_state_id(&with(&level.state_string(event.state)?, "facing", facing)?).map(Some)
    }

    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        stand_up(host, event, "part", "other");
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, event: &mut UpdateShapeEvent) -> Option<BlockState> {
        let name = level.state_string(event.state)?;
        let (pos, by) = (event.pos, event.neighbour_pos);
        if [by.x - pos.x, by.y - pos.y, by.z - pos.z] != halves(&name, "part", "main")
            || level.state_string(event.neighbour).is_some_and(|n| n.starts_with(BLOCK_STATUE))
        {
            return None;
        }
        level.block_state_id("minecraft:air")
    }

    fn use_item_on(&self, host: &mut dyn ServerHost, event: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        if event.click.stack.is_none() {
            return Some(InteractionResult::TryWithEmptyHand);
        }
        self.used(host, event.click, event.state)
    }
    fn use_without_item(&self, host: &mut dyn ServerHost, event: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        self.used(host, event.click, event.state)
    }
}

/// The gun falls out when the statue goes.
#[derive(Clone)]
pub struct StatueEntity {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl BlockPart for StatueEntity {}
#[mod_api::horizon_part]
impl BlockEntityPart for StatueEntity {
    fn pre_remove_side_effects(&self, _: &mut dyn LevelRandomHost, event: &mut PreRemoveSideEffectsEvent<'_>) {
        if let Some(gun) = statue_gun(&event.entity.nbt)
            && let Some(mut stack) = self.runtime.gun_key.get().and_then(|k| ItemStack::new(*k, 1))
        {
            if let Some(Tag::Compound(components)) = gun.get(&"components".into()) {
                let _ = stack.set_components(components.clone());
            }
            event.drops.push(stack);
        }
    }
}

// ---- the minecart

/// The fastest it goes on rails, in blocks a tick.
const CART_SPEED: f64 = 0.2;

/// A rail's shape, and for a powered rail whether it is on.
fn rail_at(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<(RailShape, Option<bool>)> {
    let name = level.block_state(host, pos).and_then(|s| host.block_state_string(s))?;
    let block = name.split('[').next()?;
    if !crate::interact::block_in(host, block, "minecraft:rails") {
        return None;
    }
    let power = (block == "minecraft:powered_rail").then(|| property(&name, "powered") == Some("true"));
    Some((RailShape::from_name(property(&name, "shape")?)?, power))
}
/// A detector rail under the cart gives its signal. The game's own tick lets go of it again.
fn press(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) {
    const RAIL: &str = "minecraft:detector_rail";
    let Some(name) = level.block_state(host, pos).and_then(|s| host.block_state_string(s)) else { return };
    if !name.starts_with(RAIL) || property(&name, "powered") != Some("false") {
        return;
    }
    if let Some(on) = with(&name, "powered", "true").and_then(|n| host.block_state_id(&n))
        && let Some(key) = host.block_key(RAIL)
    {
        let _ = level.set_block(host, pos, on, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        // What the block below is next to hears of it too.
        let below = [pos[0], pos[1] - 1, pos[2]];
        if let Some(under) = level.block_state(host, below) {
            let _ = level.update_neighbors(host, below, under, mod_api::NeighbourUpdate::Neighbours);
        }
        level.schedule_block_tick(host, pos, key, 20);
    }
}
/// The two ends of a track, from the middle of its block's floor.
fn ends(shape: RailShape) -> [[f64; 3]; 2] {
    let (n, s, e, w) = ([0.0, 0.0, -0.5], [0.0, 0.0, 0.5], [0.5, 0.0, 0.0], [-0.5, 0.0, 0.0]);
    let up = |v: [f64; 3]| [v[0], 1.0, v[2]];
    match shape {
        RailShape::NorthSouth => [n, s],
        RailShape::EastWest => [w, e],
        RailShape::AscendingEast => [w, up(e)],
        RailShape::AscendingWest => [up(w), e],
        RailShape::AscendingNorth => [up(n), s],
        RailShape::AscendingSouth => [n, up(s)],
        RailShape::SouthEast => [s, e],
        RailShape::SouthWest => [s, w],
        RailShape::NorthWest => [n, w],
        RailShape::NorthEast => [n, e],
    }
}
/// Where a cart on a track at `rail` is after a tick, and how fast. `full` tells whether a block
/// stands before the track's ends, off which a powered rail pushes.
fn roll(rail: [i32; 3], shape: RailShape, power: Option<bool>, at: [f64; 3], v: [f64; 3], full: [bool; 2]) -> ([f64; 3], [f64; 3]) {
    let base = [f64::from(rail[0]) + 0.5, f64::from(rail[1]) + 0.0625, f64::from(rail[2]) + 0.5];
    let [a, b] = ends(shape);
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    let long = dx.hypot(dz);
    // Along the track, from its first end to its second.
    let (ux, uz) = (dx / long, dz / long);
    let speed = v[0].hypot(v[2]);
    let along = v[0] * ux + v[2] * uz;
    let mut s = if along < 0.0 { -speed } else { speed };
    s -= (b[1] - a[1]) * 0.0078125;
    match power {
        Some(false) => s = if s.abs() < 0.03 { 0.0 } else { s * 0.5 },
        Some(true) if s.abs() > 0.01 => s += 0.06 * s.signum(),
        Some(true) => s += if full[0] { 0.02 } else if full[1] { -0.02 } else { 0.0 },
        None => {}
    }
    s = s.clamp(-CART_SPEED, CART_SPEED);
    let on = ((at[0] - base[0] - a[0]) * ux + (at[2] - base[2] - a[2]) * uz).clamp(0.0, long) + s;
    let t = on / long;
    let to = [base[0] + a[0] + ux * on, base[1] + a[1] + (b[1] - a[1]) * t.clamp(0.0, 1.0), base[2] + a[2] + uz * on];
    let kept = s * 0.96;
    (to, [ux * kept, 0.0, uz * kept])
}

/// How battered each cart is, and when it was last struck.
static BATTERED: Mutex<Option<HashMap<EntityRef, (f32, i64)>>> = Mutex::new(None);

#[derive(Clone)]
pub struct TargetCart;

#[mod_api::horizon_part]
impl EntityPart for TargetCart {
    fn general_entity_tick(&self, host: &mut dyn ServerHost, event: &mut GeneralEntityTickEvent<'_>) {
        let cart = event.entity;
        let (Some(level), Some(at), Some(box_)) = (cart.level(host), cart.position(host), cart.bounding_box(host)) else {
            return;
        };
        let mut v = cart.velocity(host).unwrap_or_default();
        // Whoever walks into it pushes it.
        for other in level.entities_in(host, box_[0], box_[1]).unwrap_or_default() {
            if other == cart || host.living(other).is_none() {
                continue;
            }
            let Some(p) = other.position(host) else { continue };
            let (dx, dz) = (at[0] - p[0], at[2] - p[2]);
            let most = dx.abs().max(dz.abs());
            if most >= 0.01 {
                let by = 0.05 * (1.0 / most.sqrt()).min(1.0) / most.sqrt();
                v[0] += dx * by;
                v[2] += dz * by;
            }
        }
        let mut block = at.map(|c| c.floor() as i32);
        let below = [block[0], block[1] - 1, block[2]];
        let mut rail = rail_at(host, level, below);
        if rail.is_some() {
            block = below;
        } else {
            rail = rail_at(host, level, block);
        }
        if let Some((shape, power)) = rail {
            press(host, level, block);
            let full = ends(shape).map(|e| {
                let beside = [block[0] + (e[0] * 2.0) as i32, block[1], block[2] + (e[2] * 2.0) as i32];
                power == Some(true)
                    && level.block_face_sturdy(host, beside, BlockFace::Up, SupportType::Full) == Some(true)
            });
            let (to, kept) = roll(block, shape, power, at, v, full);
            let yaw = match kept[0].hypot(kept[2]) > 1e-3 {
                true => (-kept[0]).atan2(kept[2]).to_degrees() as f32,
                false => cart.rotation(host).map_or(0.0, |r| r[0]),
            };
            // Turning round on the spot would only look odd.
            let old = cart.rotation(host).map_or(yaw, |r| r[0]);
            let yaw = if (yaw - old + 540.0).rem_euclid(360.0) - 180.0 > 90.0
                || (yaw - old + 540.0).rem_euclid(360.0) - 180.0 < -90.0
            {
                yaw + 180.0
            } else {
                yaw
            };
            if to != at || yaw != old {
                cart.teleport_to(host, to, Some([yaw, 0.0]));
            }
            cart.set_velocity(host, kept);
        } else {
            v[1] -= 0.04;
            cart.move_self(host, v);
            let slow = if cart.on_ground(host) == Some(true) { 0.5 } else { 0.95 };
            let fall = if cart.on_ground(host) == Some(true) { 0.0 } else { v[1] * 0.95 };
            cart.set_velocity(host, [v[0] * slow, fall, v[2] * slow]);
        }
    }
}

/// What each player's shots have done together, and when the last one hit.
static COUNTED: Mutex<Option<HashMap<PlayerRef, (f32, i64)>>> = Mutex::new(None);

/// A projectile struck the cart: it says how hard and from where, and stays whole.
pub fn cart_struck(host: &mut dyn ServerHost, cart: EntityRef, mut shot: Shot) {
    let (Some(level), Some(at)) = (cart.level(host), cart.position(host)) else { return };
    if let (Some(by), Some(damage)) = (shot.by, &mut shot.damage)
        && let Ok(mut all) = COUNTED.lock()
    {
        let now = crate::runtime::now_millis();
        let all = all.get_or_insert_default();
        let (sum, last) = all.entry(by).or_insert((0.0, 0));
        let goes_on = (now - *last) as f32 <= crate::config::DAMAGE_COUNTER_RESET.get();
        *sum = if goes_on { *sum + *damage } else { *damage };
        *last = now;
        *damage = *sum;
    }
    tell(host, &shot, at);
    ring(host, level, at);
}
/// A player hits the cart by hand: a few blows take it apart, as any minecart.
pub fn cart_beaten(runtime: &TaczRuntime, host: &mut dyn ServerHost, cart: EntityRef, player: PlayerRef) {
    let free = player.has_infinite_materials(host) == Some(true);
    let Some(level) = cart.level(host) else { return };
    let now = level.game_time(host).unwrap_or(0);
    let broken = free
        || BATTERED.lock().is_ok_and(|mut all| {
            let all = all.get_or_insert_default();
            all.retain(|_, v| now - v.1 < 100);
            let (hurt, last) = all.entry(cart).or_insert((0.0, now));
            *hurt = (*hurt - (now - *last) as f32).max(0.0) + 10.0;
            *last = now;
            *hurt > 40.0
        });
    if !broken {
        return;
    }
    if !free
        && let Some(at) = cart.position(host)
        && let Some(mut stack) = runtime.target_minecart_item_key.get().and_then(|k| ItemStack::new(*k, 1))
    {
        if let Ok(Some(name)) = cart.custom_name(host) {
            let _ = stack.set_display(host, Some(&name), &[]);
        }
        let _ = level.pop_resource(host, at.map(|c| c.floor() as i32), stack);
    }
    cart.discard(host);
}
/// Sets a cart on the rail at `pos`. False when there is none.
pub fn cart_placed(host: &mut dyn ServerHost, player: PlayerRef, pos: [i32; 3], stack: &ItemStack) -> bool {
    let Some(level) = player.entity().level(host) else { return false };
    let Some((shape, _)) = rail_at(host, level, pos) else { return false };
    let up = if shape.is_slope() { 0.5 } else { 0.0 };
    let at = [f64::from(pos[0]) + 0.5, f64::from(pos[1]) + 0.0625 + up, f64::from(pos[2]) + 0.5];
    let [a, b] = ends(shape);
    let mut spawn = EntitySpawn::new(SpawnBody::General);
    spawn.rotation = Some([(a[0] - b[0]).atan2(b[2] - a[2]).to_degrees() as f32, 0.0]);
    let Some(cart) = level.spawn_entity(host, ENTITY_TARGET_MINECART_ID, at, &spawn) else {
        log::warn!("[tacz] the game refused a target minecart");
        return false;
    };
    if let Some(name) = name_of(stack) {
        let _ = cart.set_custom_name(host, Some(Text::literal(name)));
    }
    if player.has_infinite_materials(host) != Some(true)
        && let Some(living) = host.living(player.entity())
    {
        let _ = living.set_hand_item(host, Hand::Main, stack.clone().shrink(1));
    }
    true
}
/// The name an anvil gave a stack, without its style.
fn name_of(stack: &ItemStack) -> Option<String> {
    match stack.components()?.as_nbt().get(&"minecraft:custom_name".into())? {
        Tag::String(s) => Some(s.to_string_lossy().to_string()),
        Tag::Compound(c) => match c.get(&"text".into())? {
            Tag::String(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_the_disc_is_worth_most_and_the_post_least() {
        assert_eq!(target_power([0.5, 65.32, 0.5], 2, false), 1);
        assert_eq!(target_power([0.5, 65.32, 0.5], 2, true), 15);
        assert_eq!(target_power([-0.5, 65.32, 7.41], 5, true), 10);
        assert_eq!(target_power([0.9, 65.9, 0.5], 2, true), 1);
    }

    #[test]
    fn a_cart_keeps_to_the_track_round_bends_and_over_hills() {
        // East along a straight, round to the south.
        let (mut at, mut v) = ([0.1, 64.0625, 0.5], [0.15, 0.0, 0.0]);
        let world = |p: [i32; 3]| match p {
            [0, 64, 0] => RailShape::EastWest,
            [1, 64, 0] => RailShape::SouthWest,
            _ => RailShape::NorthSouth,
        };
        for _ in 0..16 {
            let block = at.map(|c: f64| c.floor() as i32);
            (at, v) = roll(block, world(block), None, at, v, [false; 2]);
        }
        assert!(v[2] > 0.05 && v[0].abs() < 1e-9 && (at[0] - 1.5).abs() < 1e-9, "{at:?} {v:?}");

        // Left alone on a slope, it rolls down.
        let (mut at, mut v) = ([0.5, 64.5625, 0.5], [0.0; 3]);
        for _ in 0..10 {
            (at, v) = roll([0, 64, 0], RailShape::AscendingEast, None, at, v, [false; 2]);
        }
        assert!(v[0] < -0.02 && at[1] < 64.5 && at[0] < 0.5);
        // It never goes faster than it may, and brakes on a rail without power.
        let (_, fast) = roll([0, 64, 0], RailShape::EastWest, Some(true), [0.5; 3], [3.0, 0.0, 0.0], [false; 2]);
        assert!(fast[0] <= CART_SPEED);
        let (_, slow) = roll([0, 64, 0], RailShape::EastWest, Some(false), [0.5; 3], [0.02, 0.0, 0.0], [false; 2]);
        assert_eq!(slow[0], 0.0);
    }
}
