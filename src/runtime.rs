//! Server runtime glue: gunpack loading, C2S dispatch into `GunFsmService`, default gun/ammo
//! auto-initialisation and the server-side `BallisticsService` tick.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use mod_api::ActiveEffect;
use mod_api::{
    AttributeModifier, AttributeOperation, BlockFace, ClientHost, EntityRef, Hand, Identifier,
    ItemKey, ItemStack, LevelRef, ModifierLifetime, PlayerRef, ServerHost,
};
use mod_api::{
    ClipBlock, ClipFluid, ExplosionInteraction, ExplosionResistance, ParticleOptions, RandomSource,
    SoundSource,
};

use crate::ballistics::damage::DamageTargetBackend;
use crate::ballistics::explosion::{ExplosionEntityCandidate, ExplosionWorldBackend};
use crate::ballistics::hitbox_helper::Aabb;
use crate::ballistics::raycast::{
    BlockClipWorld, BlockRayHit, RaycastEntityCandidate,
};
use crate::ballistics::{BallisticsService, BulletImpactOutcome, ShooterLaunchContext};
use crate::client_render::ClientRenderState;
use crate::client_render::player_anim::{Action, Stance};

use crate::gun_fsm::actions::Turn;
use crate::gun_fsm::attachment_cache::AttachmentCacheProperty;
use crate::gun_fsm::aux_actions::{MeleeHitSpec, get_melee_cooldown_ms};
use crate::gun_fsm::item_state::{GunItemState, read_ammo_id_from_stack, write_ammo_id_to_stack};
use crate::gun_fsm::reload_bolt::effective_max_ammo;
use crate::gun_fsm::script::GunScripts;
use crate::gun_fsm::service::{BulletSpawnSpec, FsmOutput, GunFsmService};
use crate::gun_fsm::shoot::{ShootResult, get_draw_cooldown_ms, get_shoot_cooldown_ms_with_heat};
use crate::gun_fsm::shooter_state::{ReloadState, ShooterState};
use crate::gun_fsm::speed_modifier::{
    EXTRA_SPEED_MODIFIER_ID, MOVEMENT_SPEED_ATTRIBUTE,
    SpeedModifierPlan, WEIGHT_SPEED_MODIFIER_ID, compute_speed_modifiers, needs_modifier_update,
};
use crate::gunpack::ResourceId;
use crate::local_player::{LocalGun, Told};
use crate::gunpack::meta::Version;
use crate::gunpack::store::{GunPackStore, SharedGunPackStore};
use crate::network::sync_packets::{
    ClientMessageCraft, ClientMessageStorage, ClientMessageInstallVirtualAttachment, ClientMessageRefitGun,
    ClientMessageUnloadAttachment,
};
use crate::network::handlers::{NetworkPacketDispatcher, RegisteredPayloads};
use crate::network::packets::*;

/// Fake owner id used so the shooter can be excluded from bullet hits.
const OWNER_ENTITY_ID: i64 = -1;
/// From how far off players see bullets fly.
const SEEN_FROM: f64 = 192.0;
/// Minecraft version used for gunpack overlay selection.
pub(crate) const MC_VERSION: &str = "1.21.1";
/// Ammo stacks (of 64) given together with an auto-initialised gun.
const STARTER_AMMO_STACKS: u32 = 2;

/// Average opaque colour of a decoded texture (`0xRRGGBB`).
pub(crate) fn average_rgb(tex: &crate::client_render::display_data::DecodedTexture) -> u32 {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for px in tex.rgba.chunks_exact(4) {
        if px[3] > 128 {
            r += px[0] as u64;
            g += px[1] as u64;
            b += px[2] as u64;
            n += 1;
        }
    }
    if n == 0 {
        return 0xD4AF37;
    }
    (((r / n) as u32) << 16) | (((g / n) as u32) << 8) | (b / n) as u32
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Whom a gun script's caches belong to.
fn script_key(player: PlayerRef) -> u64 {
    let id = player.uuid();
    (id as u64) ^ ((id >> 64) as u64)
}

struct InFlight {
    bullet_id: u64,
    level: LevelRef,
    owner: Option<EntityRef>,
    owner_player: Option<PlayerRef>,
    trail: Option<AmmoTrail>,
    age_ticks: u32,
    gun_id: ResourceId,
}

#[derive(Clone, Copy)]
struct AmmoTrail {
    key: mod_api::ParticleKey,
    delta: [f32; 3],
    count: u32,
}

/// Synced shooter pose flags received via `ServerMessageUpdateEntityData`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RemoteEntityData {
    pub aiming: bool,
    pub aiming_progress: f32,
    pub reload_state: i32,
    pub bolting: bool,
    pub crawling: bool,
    pub stance: Stance,
}
impl RemoteEntityData {
    pub fn reloading(&self) -> bool {
        self.reload_state != 0
    }
}

/// How a player stands and moves, by the server's word.
fn stance_of(host: &dyn ServerHost, player: PlayerRef, crawling: bool, on_ground: bool) -> Stance {
    let entity = player.entity();
    let living = host.living(entity);
    let flat = crawling || entity.pose(host) == Some("swimming");
    Stance {
        sprinting: entity.is_sprinting(host).unwrap_or(false),
        crouching: entity.is_crouching(host).unwrap_or(false),
        flat,
        swimming: flat && !crawling && entity.is_in_water(host).unwrap_or(false),
        flying: !on_ground && player.abilities(host).is_some_and(|a| a.flying),
        busy: living.is_some_and(|l| {
            l.is_climbing(host) == Some(true)
                || l.is_gliding(host) == Some(true)
                || l.is_sleeping(host) == Some(true)
        }),
        riding: entity.is_passenger(host).unwrap_or(false),
    }
}

/// Shared server/client runtime owned by [`crate::TaczMod`].
#[derive(Default)]
pub struct TaczRuntime {
    pub store: SharedGunPackStore,
    loaded: AtomicBool,
    pub(crate) reload_generation: AtomicU64,
    pub(crate) last_pack_fingerprint: AtomicU64,
    /// Which state of the packs each player has been sent, and that in parts.
    sent_packs: Mutex<(u64, Vec<crate::network::sync_packets::GunPackSyncPart>, HashMap<PlayerRef, u64>)>,
    /// A client on a server: what has come of its packs, and whether they are in use.
    got_packs: Mutex<Vec<crate::gunpack::net_cache::GunPackSyncChunk>>,
    uses_server_packs: std::sync::atomic::AtomicBool,
    pub(crate) last_empty_scan_ms: AtomicI64,
    fsm: GunFsmService,
    /// The packs' own gun logic, for the packs of this `reload_generation`.
    scripts: Mutex<Option<(u64, GunScripts)>>,
    pub(crate) ballistics: Mutex<BallisticsService>,
    in_flight: Mutex<Vec<InFlight>>,
    pub(crate) shooters: Mutex<HashMap<PlayerRef, ShooterState>>,
    /// `(selected_slot, gun_id, put_away_time_s)` for draw carry-over and same-`gun_id` swap detection.
    last_held_guns: Mutex<HashMap<PlayerRef, (Option<usize>, ResourceId, f32)>>,
    last_positions: Mutex<HashMap<PlayerRef, [f64; 3]>>,
    rng: AtomicU64,
    pub gun_key: OnceLock<ItemKey>,
    pub ammo_key: OnceLock<ItemKey>,
    pub ammo_box_key: OnceLock<ItemKey>,
    pub attachment_key: OnceLock<ItemKey>,
    pub target_minecart_item_key: OnceLock<ItemKey>,
    pub pegboard_items: OnceLock<[ItemKey; 2]>,
    server_ticks: std::sync::atomic::AtomicU64,
    pub target_minecart_entity_key: OnceLock<Option<mod_api::EntityTypeKey>>,
    player_entity_key: OnceLock<Option<mod_api::EntityTypeKey>>,
    pub remote_entity_data: Mutex<HashMap<i32, RemoteEntityData>>,
    /// Where whoever is shooting this moment looks, by their own word.
    shot_looks: Mutex<HashMap<PlayerRef, [f32; 2]>>,
    /// What players did that their pose hasn't shown yet: who, what and when.
    pub player_actions: Mutex<Vec<(i32, Action, i64)>>,
    /// What each player's own state was when it was last told, and at which tick.
    told_entity_data: Mutex<HashMap<PlayerRef, (RemoteEntityData, i64)>>,
    water_fluid_key: OnceLock<Option<mod_api::FluidKey>>,
    told_gun_state: Mutex<HashMap<PlayerRef, ServerMessageGunState>>,
    /// This client's own player: what they do with their gun.
    pub local: Mutex<LocalGun>,
    pub payloads: OnceLock<Arc<RegisteredPayloads>>,
    pub hud_feedback: Arc<Mutex<crate::client_render::state::HudFeedbackState>>,
    pub client_render: Arc<Mutex<ClientRenderState>>,
}

/// Returns `true` when magazine auto-top-up should prevent ammo depletion in Creative.
/// Matches TaCZ `GunConfig.CreativePlayerConsumeAmmo` (`true` = magazine drains on shot).
#[inline]
pub fn should_top_up_magazine(is_creative: bool, creative_consumes_ammo: bool) -> bool {
    is_creative && !creative_consumes_ammo
}

pub const CRYSTAL: &str = "minecraft:end_crystal";
/// The end crystals there are: number, dimension and place. They never move.
static CRYSTALS: Mutex<Vec<(u32, String, [f64; 3])>> = Mutex::new(Vec::new());

pub fn crystal_came(id: u32, dimension: &str, at: [f64; 3]) {
    if let Ok(mut all) = CRYSTALS.lock() {
        all.retain(|c| c.0 != id);
        all.push((id, dimension.to_owned(), at));
    }
}
pub fn crystal_went(id: u32) {
    if let Ok(mut all) = CRYSTALS.lock() {
        all.retain(|c| c.0 != id);
    }
}
/// A crystal's box: two blocks each way.
fn crystal_box(at: [f64; 3]) -> Aabb {
    Aabb::new([at[0] - 1.0, at[1], at[2] - 1.0], [at[0] + 1.0, at[1] + 2.0, at[2] + 1.0])
}
/// The crystals that reach into a box.
fn crystals_in(host: &dyn ServerHost, level: LevelRef, min: [f64; 3], max: [f64; 3]) -> Vec<(EntityRef, [f64; 3])> {
    let near: Vec<_> = {
        let Ok(all) = CRYSTALS.lock() else { return Vec::new() };
        all.iter()
            .filter(|(_, _, at)| (0..3).all(|i| at[i] - 1.0 < max[i] && at[i] + 2.0 > min[i]))
            .cloned()
            .collect()
    };
    if near.is_empty() {
        return Vec::new();
    }
    let Some(here) = level.dimension().id(host) else { return Vec::new() };
    near.into_iter()
        .filter(|(_, dimension, _)| *dimension == here)
        .filter_map(|(id, _, at)| {
            let e = host.entity(id)?;
            e.kind(host).is_none_or(|k| k.id(host) == CRYSTAL).then_some((e, at))
        })
        .collect()
}

/// A script's words as the game's text: `{text}` or `{translate, with}`.
fn words_of(v: &serde_json::Value) -> mod_api::Text {
    match (v["translate"].as_str(), v["text"].as_str()) {
        (Some(key), _) => {
            let with = v["with"].as_array().into_iter().flatten().map(words_of).collect();
            mod_api::Text::translate(key, with)
        }
        (_, Some(text)) => mod_api::Text::literal(text),
        _ => mod_api::Text::literal(v.as_str().map_or_else(|| v.to_string(), str::to_owned)),
    }
}

/// Returns `true` when reserve ammo is unlimited (Creative mode, matching
/// `LivingEntityAmmoCheck.needCheckAmmo() == false`).
#[inline]
pub fn has_infinite_reserve(is_creative: bool) -> bool {
    is_creative
}

impl TaczRuntime {
    /// Reloads gunpacks and translations from `dir`, updating the fingerprint and bumping
    /// `reload_generation` so client render caches refresh cleanly.
    pub(crate) fn reload_gunpacks(&self, dir: &std::path::Path) -> usize {
        let Ok(ver) = Version::parse(MC_VERSION) else {
            return 0;
        };
        let _ = std::fs::create_dir_all(dir);
        let fp = crate::gunpack::loader::dir_fingerprint(dir);
        let count = match self.store.reload_from_dir(dir, &ver) {
            Ok(s) => s.guns_index.len(),
            Err(e) => {
                log::warn!("[tacz] gunpack reload failed for '{}': {e}", dir.display());
                self.store.load_full().guns_index.len()
            }
        };
        crate::gunpack::lang::load_from_dir(dir);
        self.last_pack_fingerprint.store(fp, Ordering::Relaxed);
        self.last_empty_scan_ms.store(now_millis(), Ordering::Relaxed);
        self.reload_generation.fetch_add(1, Ordering::SeqCst);
        count
    }

    /// Re-scans `dir` only if empty and the cooldown elapsed, or if its directory fingerprint changed.
    pub(crate) fn maybe_reload_if_changed(&self, dir: &std::path::Path) {
        if self.uses_server_packs.load(Ordering::Relaxed) {
            return;
        }
        let now = now_millis();
        let is_empty = self.store.load_full().guns_index.is_empty();
        if is_empty && now.saturating_sub(self.last_empty_scan_ms.load(Ordering::Relaxed)) < 2000 {
            return;
        }
        let fp = crate::gunpack::loader::dir_fingerprint(dir);
        if is_empty || fp != self.last_pack_fingerprint.load(Ordering::Relaxed) {
            self.reload_gunpacks(dir);
        }
    }

    /// Sends players who came from elsewhere what this server's packs say, at first and whenever it
    /// changes (`ServerMessageSyncGunPack`).
    fn send_packs(&self, host: &mut dyn ServerHost, players: &[PlayerRef]) {
        let now = self.reload_generation.load(Ordering::Relaxed);
        let Ok(mut sent) = self.sent_packs.lock() else { return };
        sent.2.retain(|p, _| players.contains(p));
        for player in players {
            if sent.2.get(player) == Some(&now) || player.is_singleplayer_owner(host) {
                continue;
            }
            if sent.0 != now || sent.1.is_empty() {
                let store = self.store.load_full();
                sent.0 = now;
                sent.1 = match store.to_network_cache() {
                    Ok(cache) => cache.split_chunks(now).into_iter().map(Into::into).collect(),
                    Err(e) => {
                        log::warn!("[tacz] the gun packs can't be sent to players: {e}");
                        Vec::new()
                    }
                };
            }
            if let Some(net) = self.payloads.get() {
                for part in &sent.1 {
                    let _ = net.s2c_gunpack_sync_part.send(host, *player, part);
                }
            }
            sent.2.insert(*player, now);
        }
    }
    /// A part of a server's packs came. With the last one, its guns are as the server has them; what
    /// they look like and sound like is still the client's own.
    fn take_pack_part(&self, part: crate::gunpack::net_cache::GunPackSyncChunk) {
        let Ok(mut got) = self.got_packs.lock() else { return };
        if got.first().is_some_and(|g| g.transfer_id != part.transfer_id) {
            got.clear();
        }
        let all = part.total_chunks as usize;
        got.push(part);
        if got.len() < all {
            return;
        }
        let parts = std::mem::take(&mut *got);
        let whole = crate::gunpack::net_cache::NetworkGunPackCache::reassemble_chunks(&parts)
            .and_then(|cache| GunPackStore::from_network_cache(&cache));
        match whole {
            Ok(mut store) => {
                store.scripts.clone_from(&self.store.load_full().scripts);
                log::info!("[tacz] using the server's gun packs: {} guns", store.guns_index.len());
                self.uses_server_packs.store(true, Ordering::Relaxed);
                self.store.swap(store);
                self.reload_generation.fetch_add(1, Ordering::SeqCst);
            }
            Err(e) => log::warn!("[tacz] the server's gun packs came broken: {e}"),
        }
    }
    /// Off the server: back to the packs in the folder.
    pub(crate) fn leave_server(&self, dir: &std::path::Path) {
        if let Ok(mut got) = self.got_packs.lock() {
            got.clear();
        }
        if self.uses_server_packs.swap(false, Ordering::Relaxed) {
            self.reload_gunpacks(dir);
        }
    }

    pub(crate) fn load_once(&self, dir: std::path::PathBuf) {
        if self.loaded.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = std::fs::create_dir_all(&dir);
        if let Some(instance) = dir.parent() {
            crate::config::load_server_file(instance);
            let rules = crate::config::LISTS.lock().map(|l| l.head_boxes.clone()).unwrap_or_default();
            if let Ok(mut b) = self.ballistics.lock() {
                for rule in rules {
                    if let Err(e) = b.headshot_registry.parse_and_register(&rule) {
                        log::warn!("[tacz] head_shot_aabb: {rule:?}: {}", e.0);
                    }
                }
            }
        }
        crate::gunpack::installer::ensure_default_pack_if_missing(&dir);
        let _ = self.reload_gunpacks(&dir);
    }

    pub(crate) fn next_rand(&self) -> f64 {
        let mut x = self.rng.load(Ordering::Relaxed);
        if x == 0 {
            x = 0x9E37_79B9_7F4A_7C15 ^ now_millis() as u64;
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng.store(x, Ordering::Relaxed);
        (x >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn held_gun(&self, host: &dyn ServerHost, player: PlayerRef) -> Option<ItemStack> {
        let key = *self.gun_key.get()?;
        host.living(player.entity())?
            .hand_item(host, Hand::Main)
            .filter(|s| s.item() == key)
    }

    /// Whether the player is in Creative mode (unlimited materials).
    pub(crate) fn is_creative(&self, host: &dyn ServerHost, player: PlayerRef) -> bool {
        player.has_infinite_materials(host) == Some(true)
    }

    /// True only when Creative players keep their magazine full (`creative_player_consume_ammo = false`).
    pub(crate) fn ammo_is_free(&self, host: &dyn ServerHost, player: PlayerRef) -> bool {
        should_top_up_magazine(
            self.is_creative(host, player),
            crate::config::CREATIVE_CONSUMES_AMMO.get(),
        )
    }

    fn effective_reserve_ammo(
        &self,
        host: &dyn ServerHost,
        player: PlayerRef,
        item: &GunItemState,
        ammo: &ResourceId,
    ) -> u32 {
        if has_infinite_reserve(self.is_creative(host, player)) {
            return 9999;
        }
        if item.uses_dummy_ammo() {
            return item.dummy_ammo;
        }
        self.reserve_ammo(host, player, ammo)
    }

    /// The rounds the player has for the gun in hand, 0 without one.
    fn held_reserve(&self, host: &dyn ServerHost, player: PlayerRef) -> u32 {
        self.held_gun(host, player)
            .and_then(|stack| GunItemState::read_from_stack(&stack))
            .and_then(|item| {
                let store = self.store.load_full();
                let gd = store.get_gun_data(&item.gun_id)?;
                Some(self.effective_reserve_ammo(host, player, &item, &gd.ammo))
            })
            .unwrap_or(0)
    }

    fn reserve_ammo(&self, host: &dyn ServerHost, player: PlayerRef, ammo: &ResourceId) -> u32 {
        if has_infinite_reserve(self.is_creative(host, player)) {
            return 9999;
        }
        let Some(key) = self.ammo_key.get().copied() else {
            return 0;
        };
        let boxed = self.ammo_box_key.get().copied();
        player
            .inventory(host)
            .unwrap_or_default()
            .iter()
            .map(|s| crate::ammo_box::rounds_in(s, key, boxed, ammo))
            .sum()
    }

    /// Loads every gun a player carries from the ammo they carry (`PlayerRespawnEvent`).
    pub(crate) fn load_all_guns(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        let store = self.store.load_full();
        let creative = self.is_creative(host, player);
        let slots: Vec<_> = player.inventory_slots(host).unwrap_or_default();
        for (slot, mut stack) in slots {
            if Some(&stack.item()) != self.gun_key.get() {
                continue;
            }
            let Some(mut gun) = GunItemState::read_from_stack(&stack) else { continue };
            let Some(data) = store.get_gun_data(&gun.gun_id) else { continue };
            let max = effective_max_ammo(data, &gun, Some(&store));
            let need = max.saturating_sub(gun.ammo_count);
            if need == 0 || data.reload.fed_from_inventory() {
                continue;
            }
            // A can of fuel fills the whole tank.
            let fuel = data.reload.reload_type == crate::gunpack::gun_data::ReloadType::Fuel;
            let asks = if fuel { 1 } else { need };
            let got = if creative { asks } else { asks.min(self.reserve_ammo(host, player, &data.ammo)) };
            if got == 0 {
                continue;
            }
            self.consume_ammo(host, player, &data.ammo, got);
            gun.ammo_count += if fuel { need } else { got };
            gun.write_to_stack(Some(&*host), &mut stack, max);
            let _ = player.set_inventory_slot(host, slot, Some(stack));
        }
    }

    fn consume_ammo(&self, host: &mut dyn ServerHost, player: PlayerRef, ammo: &ResourceId, mut n: u32) {
        let Some(key) = self.ammo_key.get().copied() else {
            return;
        };
        if has_infinite_reserve(self.is_creative(host, player)) {
            return;
        }
        for (slot, stack) in player.inventory_slots(host).unwrap_or_default() {
            if n == 0 {
                break;
            }
            if Some(stack.item()) == self.ammo_box_key.get().copied() {
                let mut data = crate::ammo_box::BoxData::read(&stack);
                let taken = data.take(ammo, n);
                if taken > 0 {
                    n -= taken;
                    let mut used = stack.clone();
                    data.write(&mut used);
                    let _ = player.set_inventory_slot(host, slot, Some(used));
                }
                continue;
            }
            if stack.item() != key || read_ammo_id_from_stack(&stack).as_ref() != Some(ammo) {
                continue;
            }
            let take = n.min(stack.count());
            n -= take;
            let rest = stack.shrink(take);
            let _ = player.set_inventory_slot(host, slot, rest);
        }
    }

    /// Gives a freshly picked-up empty gun its default `GunId`, state and starter ammo.
    fn auto_init(&self, host: &mut dyn ServerHost, player: PlayerRef, stack: &ItemStack) {
        if GunItemState::read_from_stack(stack).is_some() {
            return;
        }
        let store = self.store.load_full();
        let requested = GunItemState::read_requested_gun_id(stack)
            .and_then(|id| store.normalize_gun_id(&id));
        let Some(gun_id) = requested.or_else(|| store.default_gun_id()) else {
            return;
        };
        let Some(gun_data) = store.get_gun_data(&gun_id) else {
            return;
        };
        let mut state = GunItemState::new_for_gun(gun_id, gun_data);
        for (slot, att) in GunItemState::read_requested_attachments(stack) {
            state.install_attachment(slot, att);
        }
        let max = effective_max_ammo(gun_data, &state, Some(&store));
        let mut new_stack = stack.clone();
        state.write_to_stack(Some(host), &mut new_stack, max);
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, Hand::Main, Some(new_stack));
        }

        // Creative shoots without ammo: no starter stacks to clutter the inventory there.
        if player.has_infinite_materials(host) != Some(true)
            && let Some(ammo_key) = self.ammo_key.get().copied()
        {
            for _ in 0..STARTER_AMMO_STACKS {
                if let Some(mut ammo) = ItemStack::new(ammo_key, 64) {
                    write_ammo_id_to_stack(Some(host), &mut ammo, &gun_data.ammo);
                    let _ = player.give_stack(host, ammo);
                }
            }
        }
    }

    /// The loaded packs' gun scripts, made anew when the packs changed. None inside when the
    /// machine can't be made: the guns then follow their built-in rules.
    fn scripts_of(&self, store: &GunPackStore) -> Option<MutexGuard<'_, Option<(u64, GunScripts)>>> {
        let mut held = self.scripts.lock().ok()?;
        let now = self.reload_generation.load(Ordering::SeqCst);
        if held.as_ref().is_none_or(|(of, _)| *of != now) {
            *held = match GunScripts::new(&store.scripts) {
                Ok(s) => Some((now, s)),
                Err(e) => {
                    log::warn!("[tacz] gun scripts are off: {e}");
                    None
                }
            };
        }
        Some(held)
    }

    /// Whether the gun's script empties it itself.
    pub(crate) fn script_unloads(&self, store: &GunPackStore, gun: &crate::gunpack::gun_data::GunData) -> bool {
        gun.script.is_some()
            && self
                .scripts_of(store)
                .is_some_and(|mut h| h.as_mut().is_some_and(|(_, s)| s.has(gun, "unload_ammo")))
    }

    /// Runs `f` against the held gun; writes the stack back and applies outputs.
    fn with_gun<R>(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        f: impl FnOnce(&Self, &GunPackStore, &crate::gunpack::gun_data::GunData, &AttachmentCacheProperty, &mut GunItemState, &mut ShooterState) -> (R, Vec<FsmOutput>),
    ) -> Option<R> {
        let stack = self.held_gun(host, player)?;
        let mut item = GunItemState::read_from_stack(&stack)?;
        let store = self.store.load_full();
        let gun_data = store.get_gun_data(&item.gun_id)?;
        let cache = AttachmentCacheProperty::recompute(gun_data, &item, &store);
        let mut shooters = self.shooters.lock().ok()?;
        let state = shooters.entry(player).or_default();
        let (res, outputs) = f(self, &store, gun_data, &cache, &mut item, state);
        drop(shooters);
        self.apply_outputs(host, player, &store, gun_data, &mut item, stack, outputs);
        Some(res)
    }

    /// Runs `f` for the gun in the player's hand as [`Turn`] has it, with the packs' scripts.
    pub(crate) fn with_turn<R>(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        f: impl FnOnce(&mut Turn<'_>, &mut GunItemState, &mut ShooterState) -> (R, Vec<FsmOutput>),
    ) -> Option<R> {
        let now_ms = now_millis();
        let reserve = self.held_reserve(host, player);
        let health = host.living(player.entity()).and_then(|l| l.health(host)).unwrap_or(0.0);
        let (creative, free) = (self.is_creative(host, player), self.ammo_is_free(host, player));
        self.with_gun(host, player, |s, store, gun, cache, item, state| {
            let mut held = s.scripts_of(store);
            let scripts = held.as_mut().and_then(|h| h.as_mut()).map(|(_, s)| s);
            let (fsm, shooter) = (&s.fsm, script_key(player));
            let mut turn =
                Turn { fsm, scripts, store, gun, cache, shooter, now_ms, reserve, health, creative, free };
            f(&mut turn, item, state)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_outputs(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        store: &GunPackStore,
        gun_data: &crate::gunpack::gun_data::GunData,
        item: &mut GunItemState,
        mut stack: ItemStack,
        outputs: Vec<FsmOutput>,
    ) {
        // Deduct dummy/inventory ammo BEFORE `write_to_stack` so `dummy_ammo` edits persist.
        let is_creative = self.is_creative(host, player);
        let mut remaining = Vec::with_capacity(outputs.len());
        for out in outputs {
            match out {
                FsmOutput::RefundAmmo { ammo_id, count } => {
                    if item.uses_dummy_ammo() {
                        item.add_dummy_ammo(i64::from(count));
                    } else {
                        self.give_ammo(host, player, &ammo_id, count);
                    }
                }
                FsmOutput::ConsumeAmmo { ammo_id, count } => {
                    if !has_infinite_reserve(is_creative) {
                        if item.uses_dummy_ammo() {
                            item.extract_dummy_ammo(count);
                        } else {
                            self.consume_ammo(host, player, &ammo_id, count);
                        }
                    }
                }
                other => remaining.push(other),
            }
        }
        let max = effective_max_ammo(gun_data, item, Some(store));
        item.write_to_stack(Some(host), &mut stack, max);
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, Hand::Main, Some(stack));
        }
        self.tell_actions(host, player, &remaining);
        for out in remaining {
            match out {
                FsmOutput::SpawnBullet(spec) => self.spawn(host, player, &spec, gun_data),
                FsmOutput::MeleeHit(hit) => melee_strike(host, player, &hit),
                FsmOutput::Say { bar, text } => {
                    let words = words_of(&text);
                    let _ = if bar { player.action_bar(host, words) } else { player.tell(host, words) };
                }
                FsmOutput::HurtShooter(by) => {
                    let _ = player.entity().hurt(host, "minecraft:generic", by, None, None);
                }
                FsmOutput::PlaySound {
                    gun_id,
                    sound_name,
                    distance,
                    ..
                } => {
                    let is_fire = matches!(&*sound_name, "shoot" | "silence");
                    if is_fire && distance <= 0 {
                        continue;
                    }
                    let vol = if is_fire { 0.8 } else { 1.0 };
                    let pitch = if is_fire {
                        0.9 + self.next_rand() as f32 * 0.125
                    } else {
                        1.0
                    };
                    if let Some(net) = self.payloads.get() {
                        let pkt = ServerMessageSound {
                            entity_id: player.entity().id() as i32,
                            gun_id: gun_id.to_string(),
                            sound_name: sound_name.clone(),
                            volume: vol,
                            pitch,
                            distance,
                        };
                        // The shooter hears their own from their own client, at once.
                        // Broadcast 3P sound to nearby listeners in the same level (`P3-C5`).
                        if let Some(src_pos) = player.entity().position(host)
                            && let Some(src_lvl) = player.entity().level(host)
                        {
                            let max_d2 = f64::from(distance) * f64::from(distance);
                            let sound_3p = match sound_name.as_str() {
                                "shoot" => "shoot_3p".to_owned(),
                                "silence" => "silence_3p".to_owned(),
                                _ => sound_name.clone(),
                            };
                            let pkt_3p = ServerMessageSound {
                                sound_name: sound_3p,
                                ..pkt
                            };
                            for other in host.players().server_players() {
                                if other == player {
                                    continue;
                                }
                                if other.entity().level(host) != Some(src_lvl) {
                                    continue;
                                }
                                if let Some(op) = other.entity().position(host) {
                                    let dx = op[0] - src_pos[0];
                                    let dy = op[1] - src_pos[1];
                                    let dz = op[2] - src_pos[2];
                                    if dx * dx + dy * dy + dz * dz < max_d2 {
                                        let _ = net.s2c_sound.send(host, other, &pkt_3p);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn spawn(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        spec: &BulletSpawnSpec,
        gun_data: &crate::gunpack::gun_data::GunData,
    ) {
        let entity = player.entity();
        let Some(level) = entity.level(host) else {
            return;
        };
        let pos = entity.position(host).unwrap_or([0.0; 3]);
        let look = self.shot_looks.lock().ok().and_then(|l| l.get(&player).copied());
        let rot = look.or_else(|| entity.rotation(host)).unwrap_or([0.0, 0.0]);
        if spec.recoil_push > 0.0 && entity.is_passenger(host) != Some(true) {
            let [yaw, pitch] = rot.map(|v| f64::from(v).to_radians());
            let back = -spec.recoil_push;
            let _ = entity.push(
                host,
                [
                    -yaw.sin() * pitch.cos() * back,
                    -pitch.sin() * back,
                    yaw.cos() * pitch.cos() * back,
                ],
            );
        }
        let eye = entity.eye_height(host).unwrap_or(1.62);
        let root_vehicle_id = entity.root_vehicle(host).map(|v| v.id() as i64);
        let count = spec.bullet_amount.max(1);
        let interval = gun_data.bullet.tracer_count_interval;
        let pellet_tracers: Vec<bool> = if interval >= 0 {
            if let Ok(mut shooters) = self.shooters.lock() {
                let st = shooters.entry(player).or_default();
                (0..count)
                    .map(|_| {
                        st.shoot_count = st.shoot_count.wrapping_add(1);
                        st.shoot_count % (interval as u64 + 1) == 0
                    })
                    .collect()
            } else {
                vec![false; count as usize]
            }
        } else {
            vec![false; count as usize]
        };
        let spread = spec.spread * if spec.aimed { 1.0 } else { crate::config::HIP_SPREAD.get() };
        let deviation = crate::ballistics::bullet::INACCURACY_SCALE * spread as f64;
        let samples = (0..count)
            .map(|_| {
                std::array::from_fn(|_| deviation * (self.next_rand() - self.next_rand()))
            })
            .collect();
        let launch = ShooterLaunchContext {
            owner_id: Some(OWNER_ENTITY_ID),
            root_vehicle_id,
            // From the eye itself, not from half a tick behind it: the crosshair is there.
            old_pos: pos,
            pos,
            eye_height: eye,
            pitch_deg: rot[1],
            yaw_deg: rot[0],
            // In the game TaCZ was made for, the server keeps next to no velocity for a player, so
            // bullets go where they look. Here it knows how they move, and strafing or falling
            // would bend every shot.
            shooter_vel: [0.0; 3],
            on_ground: entity.on_ground(host).unwrap_or(true),
            spread_samples: samples,
            shot_damage_multiplier: 1.0,
            effective_range_override: Some(spec.effective_range),
            is_tracer: pellet_tracers.first().copied().unwrap_or(false),
            pellet_tracers: Some(pellet_tracers),
        };
        let mut spec = spec.clone();
        spec.speed *= crate::config::BULLET_SPEED.get();
        if let Some(blast) = &mut spec.bullet.explosion {
            blast.damage *= crate::config::DAMAGE_MULTIPLIER.get();
        }
        let spec = &spec;
        let Ok(mut b) = self.ballistics.lock() else {
            return;
        };
        let ids = b.spawn_bullet(&launch, spec, spec.gun_id.clone());
        let fired: Vec<_> = ids.iter().filter_map(|id| b.get_bullet(*id)).collect();
        let word = fired.first().map(|first| ServerMessageBullets {
            first_id: first.bullet_id as i32,
            shooter: entity.id() as i32,
            gun_id: spec.gun_id.to_string(),
            ammo_id: first.ammo_id.to_string(),
            x: first.pos[0],
            y: first.pos[1],
            z: first.pos[2],
            velocities: fired.iter().flat_map(|f| f.vel.map(|v| v as f32)).collect(),
            tracers: fired.iter().map(|f| f.is_tracer).collect(),
            gravity: first.gravity,
            friction: first.friction,
            life: first.life_ticks,
        });
        drop(b);
        if let (Some(word), Some(net)) = (word, self.payloads.get()) {
            for p in crate::strike::near(host, level, [word.x, word.y, word.z], SEEN_FROM, Some(player)) {
                let _ = net.s2c_bullets.send(host, p, &word);
            }
        }
        let trail = self.resolve_ammo_trail(&gun_data.ammo);
        if let Ok(mut fl) = self.in_flight.lock() {
            fl.extend(ids.into_iter().map(|bullet_id| InFlight {
                bullet_id,
                level,
                owner: Some(entity),
                owner_player: Some(player),
                trail,
                age_ticks: 0,
                gun_id: spec.gun_id.clone(),
            }));
        }
        // Match `GunSoundAngerEvent.java:27-93`: alert nearby neutral and hostile mobs when no silencer is installed.
        if crate::config::ENABLE_GUN_SOUND_ANGER.get()
            && !spec.has_silencer
            && !player.is_creative(host).unwrap_or(false)
            && !player.is_spectator(host).unwrap_or(false)
        {
            let neutral_radius = crate::ballistics::damage::gun_sound_anger_radius(
                crate::config::NEUTRAL_ANGER_DISTANCE.int(),
                gun_data.fire_sound.fire_multiplier,
            );
            let hostile_radius = crate::ballistics::damage::gun_sound_anger_radius(
                crate::config::HOSTILE_ANGER_DISTANCE.int(),
                gun_data.fire_sound.fire_multiplier,
            );
            let max_radius = neutral_radius.max(hostile_radius);
            if max_radius > 0
                && let Some(shooter_living) = host.living(entity)
            {
                let r = max_radius as f64;
                let neutral_r_sq = (neutral_radius as f64) * (neutral_radius as f64);
                let hostile_r_sq = (hostile_radius as f64) * (hostile_radius as f64);
                let min = [pos[0] - r, pos[1] - r, pos[2] - r];
                let max = [pos[0] + r, pos[1] + r, pos[2] + r];
                for e in level.entities_in(host, min, max).unwrap_or_default() {
                    if e == entity {
                        continue;
                    }
                    let Some(mob) = host.mob(e) else { continue };
                    let living = host.living(e);
                    let alive = living.and_then(|l| l.alive(host)).unwrap_or(false);
                    if !alive || mob.target(host).is_some() {
                        continue;
                    }
                    let type_id = e.kind(host).map(|k| k.id(host)).unwrap_or_default();
                    let is_tamed = living.and_then(|l| l.is_tamed(host)).unwrap_or(false);
                    let limit_sq = match crate::ballistics::damage::classify_anger_mob(&type_id, is_tamed) {
                        crate::ballistics::damage::AngerMobKind::Neutral => neutral_r_sq,
                        crate::ballistics::damage::AngerMobKind::Hostile => hostile_r_sq,
                        crate::ballistics::damage::AngerMobKind::Ignore => continue,
                    };
                    if let Some(ep) = e.position(host) {
                        let dx = ep[0] - pos[0];
                        let dy = ep[1] - pos[1];
                        let dz = ep[2] - pos[2];
                        if dx * dx + dy * dy + dz * dz <= limit_sq {
                            // `ServerHost` does not expose `setLastHurtByMob`; `set_target` enforces `canAttack`.
                            let _ = mob.set_target(host, Some(shooter_living));
                        }
                    }
                }
            }
        }
    }

    fn resolve_ammo_trail(&self, ammo_id: &ResourceId) -> Option<AmmoTrail> {
        let keys = TRAIL_PARTICLES.get()?;
        let store = self.store.load_full();
        let disp_id = &store.ammo_index.get(ammo_id)?.display;
        let particle = self
            .client_render
            .lock()
            .ok()
            .and_then(|cr| cr.assets.ammo_displays.get(disp_id).and_then(|d| d.particle.clone()))?;
        let name = particle
            .name
            .strip_prefix("minecraft:")
            .unwrap_or(&particle.name);
        let &key = keys.get(name)?;
        if particle.count == 0 {
            return None;
        }
        Some(AmmoTrail {
            key,
            delta: particle.delta,
            count: particle.count.min(16),
        })
    }

    /// Server tick: lazy gunpack load, auto-init, FSM timers, then bullet stepping.
    pub fn server_tick(&self, host: &mut dyn ServerHost) {
        self.load_once(host.instance_dir().join("tacz"));
        let now = now_millis();
        crate::display::tick(self, host);
        if let Ok(mut b) = self.ballistics.lock() {
            b.hitbox_helper.set_config(crate::ballistics::hitbox_helper::HitboxHelperConfig {
                latency_fix_enabled: crate::config::HITBOX_LATENCY_FIX.get(),
                max_save_ms: i64::from(crate::config::HITBOX_SAVE.int()),
                hitbox_offset: f64::from(crate::config::HITBOX_OFFSET.get()),
            });
        }
        let looks = self.server_ticks.fetch_add(1, Ordering::Relaxed) % 20 == 0;
        let players = host.players().server_players();
        self.send_packs(host, &players);
        for player in players {
            if looks {
                crate::advancements::look(self, host, player);
            }
            let dead = host
                .living(player.entity())
                .and_then(|l| l.health(host))
                .is_some_and(|hp| hp <= 0.0);
            let pe = player.entity();
            let p_id = pe.id() as i64;
            if dead || player.is_spectator(host).unwrap_or(false) {
                if let Ok(mut b) = self.ballistics.lock() {
                    b.hitbox_helper.remove_entity(p_id);
                }
            } else if let (Some(p_pos), Some(p_bb)) = (pe.position(host), pe.bounding_box(host))
                && let Ok(mut b) = self.ballistics.lock()
            {
                b.hitbox_helper.record_motion(
                    p_id,
                    p_pos,
                    Aabb::new(p_bb[0], p_bb[1]),
                    true,
                    pe.is_crouching(host).unwrap_or(false),
                    pe.is_passenger(host).unwrap_or(false),
                );
            }
            let held = if dead { None } else { self.held_gun(host, player) };
            let Some(stack) = held else {
                let may_crawl = !dead
                    && crate::config::ENABLE_CRAWL.get()
                    && crate::config::CRAWL_WITHOUT_GUN.get()
                    && pe.on_ground(host) != Some(false)
                    && pe.is_in_water(host) != Some(true)
                    && pe.is_passenger(host) != Some(true);
                let mut crawls = false;
                let was_crawling = if let Ok(mut shooters) = self.shooters.lock()
                    && let Some(st) = shooters.get_mut(&player)
                {
                    let prev = st.is_crawling;
                    st.is_crawling &= may_crawl;
                    crawls = st.is_crawling;
                    st.reload_state = crate::gun_fsm::shooter_state::ReloadState::NotReloading;
                    st.is_bolting = false;
                    st.is_aiming = false;
                    st.aiming_progress = 0.0;
                    st.burst_remaining = 0;
                    st.burst_next_shot_ms = -1;
                    st.melee_prep_ticks = -1;
                    st.heat_timestamp = -1;
                    prev
                } else {
                    false
                };
                if crawls {
                    let _ = pe.set_swimming(host, true);
                } else if was_crawling && !pe.is_in_water(host).unwrap_or(false) {
                    let _ = pe.set_swimming(host, false);
                }
                if let Ok(mut last) = self.last_held_guns.lock() {
                    last.remove(&player);
                }
                self.cool_inventory_guns(host, player, None);
                self.tell_entity_data(host, player, RemoteEntityData::default(), now);
                self.tell_gun_state(host, player, ServerMessageGunState::default());
                self.sync_player_speed_modifiers(host, player, SpeedModifierPlan::cleared());
                continue;
            };
            if GunItemState::read_from_stack(&stack).is_none() {
                self.auto_init(host, player, &stack);
                self.sync_player_speed_modifiers(host, player, SpeedModifierPlan::cleared());
                continue;
            }
            {
                let Some(mut item) = GunItemState::read_from_stack(&stack) else {
                    self.sync_player_speed_modifiers(host, player, SpeedModifierPlan::cleared());
                    continue;
                };
                let store = self.store.load_full();
                let selected = player.selected_slot(host);
                let new_put_away = store
                    .get_gun_data(&item.gun_id)
                    .map_or(0.0, |g| g.put_away_time.max(0.0));
                if let Ok(mut last) = self.last_held_guns.lock() {
                    let prev_entry = last.get(&player).cloned();
                    let changed = prev_entry
                        .as_ref()
                        .is_none_or(|(slot, gid, _)| *slot != selected || gid != &item.gun_id);
                    if changed {
                        let old_put_away = prev_entry.map_or(0.0, |(_, _, pa)| pa.max(0.0));
                        last.insert(player, (selected, item.gun_id.clone(), new_put_away));
                        if let Ok(mut shooters) = self.shooters.lock()
                            && let Some(st) = shooters.get_mut(&player)
                        {
                            // Match `LivingEntityDrawGun.java:38-44`.
                            let carry_s = if st.draw_timestamp >= 0 {
                                let elapsed_s = ((now - st.draw_timestamp).max(0) as f32) / 1000.0;
                                elapsed_s.min(old_put_away)
                            } else {
                                old_put_away
                            };
                            st.reset_for_draw(now, carry_s);
                        }
                    }
                }
                if let Some(norm) = store.normalize_gun_id(&item.gun_id)
                    && norm != item.gun_id
                    && let Some(gd) = store.get_gun_data(&norm)
                {
                    item.gun_id = norm;
                    let max = effective_max_ammo(gd, &item, Some(&store));
                    let mut new_stack = stack.clone();
                    item.write_to_stack(Some(host), &mut new_stack, max);
                    if let Some(l) = host.living(player.entity()) {
                        let _ = l.set_hand_item(host, Hand::Main, Some(new_stack));
                    }
                }
                if store.get_gun_data(&item.gun_id).is_none() {
                    self.sync_player_speed_modifiers(host, player, SpeedModifierPlan::cleared());
                    continue;
                }
            }
            // TaCZ counts a player as moving above 0.05 blocks of travel per tick.
            let entity = player.entity();
            let sneaking = entity.is_crouching(host).unwrap_or(false);
            let on_ground = entity.on_ground(host).unwrap_or(true);
            let sprinting = entity.is_sprinting(host).unwrap_or(false);
            let pos = entity.position(host).unwrap_or([0.0; 3]);
            let moving = self.last_positions.lock().is_ok_and(|mut last| {
                last.insert(player, pos).is_some_and(|old| {
                    let d: f64 = (0..3).map(|i| (pos[i] - old[i]).powi(2)).sum();
                    d > 0.05 * 0.05
                })
            });
            let allow_crawl_cfg = crate::config::ENABLE_CRAWL.get();
            let tick_res = self.with_turn(host, player, |turn, item, state| {
                let (gd, cache, store) = (turn.gun, turn.cache, turn.store);
                state.is_sneaking = sneaking;
                state.is_moving = moving;
                state.is_on_ground = on_ground;
                let was_crawling = state.is_crawling;
                if state.is_crawling && (!allow_crawl_cfg || !gd.can_crawl) {
                    state.is_crawling = false;
                }
                let out = turn.tick(sprinting, item, state);
                let plan = compute_speed_modifiers(
                    Some(cache),
                    Some(state),
                    f64::from(crate::config::WEIGHT_SPEED.get()),
                );
                let shown = RemoteEntityData {
                    aiming: state.is_aiming,
                    aiming_progress: state.aiming_progress,
                    reload_state: state.reload_state as i32,
                    bolting: state.is_bolting,
                    crawling: state.is_crawling,
                    stance: Stance::default(),
                };
                let left = |ms: i64| i32::try_from(ms).unwrap_or(i32::MAX);
                let own = ServerMessageGunState {
                    shoot_ms: left(get_shoot_cooldown_ms_with_heat(now, gd, cache.rpm.max(1), item, state)),
                    draw_ms: left(get_draw_cooldown_ms(now, gd, state)),
                    melee_ms: left(get_melee_cooldown_ms(now, gd, item, Some(store), state)),
                    bolting: state.is_bolting,
                    reload_state: state.reload_state as u8,
                    aiming: state.is_aiming,
                    sprint_s: state.sprint_time_s,
                    heard: state.heard as i32,
                };
                ((plan, was_crawling, shown, own), out)
            });
            let (speed_plan, was_crawling, shown, own) = tick_res.unwrap_or_else(|| {
                let idle = (RemoteEntityData::default(), ServerMessageGunState::default());
                (SpeedModifierPlan::cleared(), false, idle.0, idle.1)
            });
            self.tell_gun_state(host, player, own);
            let is_crawling = shown.crawling;
            let stance = stance_of(host, player, is_crawling, on_ground);
            self.tell_entity_data(host, player, RemoteEntityData { stance, ..shown }, now);
            if is_crawling {
                let _ = entity.set_swimming(host, true);
            } else if was_crawling && !entity.is_in_water(host).unwrap_or(false) {
                let _ = entity.set_swimming(host, false);
            }
            let selected = player.selected_slot(host);
            self.cool_inventory_guns(host, player, selected);
            self.sync_player_speed_modifiers(host, player, speed_plan);
        }
        self.tick_bullets(host);
    }

    /// Shows a shot, a reload, a blow or a drawn gun to everyone near, the player's own client
    /// included.
    fn tell_actions(&self, host: &mut dyn ServerHost, player: PlayerRef, outputs: &[FsmOutput]) {
        let mut told = None;
        for out in outputs {
            let action = match out {
                FsmOutput::SpawnBullet(_) => Action::Fire,
                FsmOutput::ReloadStarted { .. } => Action::Reload,
                FsmOutput::MeleeStarted => Action::Melee((self.next_rand() * 3.0) as u8),
                FsmOutput::DrawStarted { .. } => Action::Draw,
                _ => continue,
            };
            // A shotgun's pellets are one shot.
            if told.replace(action) == Some(action) {
                continue;
            }
            let entity = player.entity();
            if let Some(net) = self.payloads.get()
                && let (Some(level), Some(at)) = (entity.level(host), entity.position(host))
            {
                let msg = crate::network::sync_packets::ServerMessagePlayerAction {
                    entity_id: entity.id() as i32,
                    action: action.to_code(),
                };
                let _ = net.s2c_player_action.send_near(host, level, at, 96.0, None, &msg);
            }
        }
    }

    /// Tells a player's own client, and everyone near, how they hold their gun: when it changes, and
    /// now and then for who came near since.
    fn tell_entity_data(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        shown: RemoteEntityData,
        now: i64,
    ) {
        let same = |a: &RemoteEntityData, b: &RemoteEntityData| {
            (a.aiming, a.reload_state, a.bolting, a.crawling, a.stance)
                == (b.aiming, b.reload_state, b.bolting, b.crawling, b.stance)
                && (a.aiming_progress >= 1.0) == (b.aiming_progress >= 1.0)
        };
        {
            let Ok(mut told) = self.told_entity_data.lock() else {
                return;
            };
            let last = told.get(&player).copied();
            let idle = same(&shown, &RemoteEntityData::default());
            let known = last.is_some_and(|(d, at)| same(&d, &shown) && (idle || now - at < 2_000));
            if known || last.is_none() && idle {
                return;
            }
            told.insert(player, (shown, now));
        }
        let Some(net) = self.payloads.get() else {
            return;
        };
        let msg = crate::network::sync_packets::ServerMessageUpdateEntityData {
            entity_id: player.entity().id() as i32,
            aiming: shown.aiming,
            aiming_progress: shown.aiming_progress,
            reload_state: shown.reload_state,
            bolting: shown.bolting,
            crawling: shown.crawling,
            stance: shown.stance.to_bits(),
        };
        let entity = player.entity();
        if let (Some(level), Some(at)) = (entity.level(host), entity.position(host)) {
            let _ = net.s2c_update_entity_data.send_near(host, level, at, 96.0, None, &msg);
        }
    }

    /// Cools heated firearms stored in non-held inventory slots (`cool_in_inventory`).
    fn cool_inventory_guns(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        selected_slot: Option<usize>,
    ) {
        let Some(&gun_key) = self.gun_key.get() else {
            return;
        };
        let Some(slots) = player.inventory_slots(host) else {
            return;
        };
        let store = self.store.load_full();
        for (slot, stack) in slots {
            if Some(slot as usize) == selected_slot || stack.item() != gun_key {
                continue;
            }
            let Some(mut item) = GunItemState::read_from_stack(&stack) else {
                continue;
            };
            if item.heat_amount <= 0.0 && !item.overheated {
                continue;
            }
            let Some(gd) = store.get_gun_data(&item.gun_id) else {
                continue;
            };
            let prev_heat = item.heat_amount;
            let prev_over = item.overheated;
            crate::gun_fsm::aux_actions::cool_in_inventory(0.05, gd, &mut item);
            if (item.heat_amount - prev_heat).abs() > 1e-6 || item.overheated != prev_over {
                let max = effective_max_ammo(gd, &item, Some(&store));
                let mut next = stack;
                item.write_to_stack(Some(host), &mut next, max);
                let _ = player.set_inventory_slot(host, slot, Some(next));
            }
        }
    }

    /// Applies or removes `tacz:weight_speed_modifier` and `tacz:extra_speed_modifier` on
    /// `minecraft:movement_speed` only when the target amount changes.
    fn sync_player_speed_modifiers(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        plan: SpeedModifierPlan,
    ) {
        let Some(living) = host.living(player.entity()) else {
            return;
        };
        let existing = living.attribute_modifiers(host, MOVEMENT_SPEED_ATTRIBUTE);
        let mut changed = false;
        let pairs = [
            (
                WEIGHT_SPEED_MODIFIER_ID,
                plan.weight_add_multiplied_base,
                AttributeOperation::AddMultipliedBase,
            ),
            (
                EXTRA_SPEED_MODIFIER_ID,
                plan.extra_add_multiplied_total,
                AttributeOperation::AddMultipliedTotal,
            ),
        ];
        for (id_str, target, op) in pairs {
            let Ok(id) = Identifier::parse(id_str) else {
                continue;
            };
            let current = existing
                .as_deref()
                .and_then(|mods| mods.iter().find(|m| m.id == id).map(|m| m.amount));
            if !needs_modifier_update(current, target) {
                continue;
            }
            let ok = match target {
                Some(amount) => living.replace_attribute_modifier(
                    host,
                    MOVEMENT_SPEED_ATTRIBUTE,
                    AttributeModifier::new(id, amount, op),
                    ModifierLifetime::Transient,
                ),
                None => living.remove_attribute_modifier(host, MOVEMENT_SPEED_ATTRIBUTE, &id),
            };
            if ok {
                changed = true;
            } else {
                log::warn!(
                    "[tacz] speed modifier '{}' update failed (target={:?})",
                    id_str,
                    target
                );
            }
        }
        if changed {
            let val = living.attribute_value(host, MOVEMENT_SPEED_ATTRIBUTE);
            log::info!(
                "[tacz] movement_speed={:?} (weight={:?}, extra={:?})",
                val,
                plan.weight_add_multiplied_base,
                plan.extra_add_multiplied_total
            );
        }
    }

    fn tick_bullets(&self, host: &mut dyn ServerHost) {
        let Ok(mut fl) = self.in_flight.lock() else {
            return;
        };
        let Ok(mut ballistics) = self.ballistics.lock() else {
            return;
        };
        let list = std::mem::take(&mut *fl);
        let water_key = *self.water_fluid_key.get_or_init(|| host.fluid_key("minecraft:water"));
        for mut b in list {
            let Some(bullet) = ballistics.get_bullet(b.bullet_id) else {
                continue;
            };
            let (a, c) = bullet.current_segment();
            let round_damage = bullet.base_damage * bullet.shot_damage_multiplier;
            let incendiary = bullet.ignite.ignite_entity;
            let blast_radius = bullet.explosion.filter(|e| e.explode).map(|e| e.radius);
            b.age_ticks = b.age_ticks.saturating_add(1);
            if b.age_ticks >= 2
                && let Some(tr) = b.trail
                && tr.count > 0
            {
                let steps = tr.count.min(16);
                let opts = ParticleOptions::simple(tr.key);
                let delta = [tr.delta[0] as f64, tr.delta[1] as f64, tr.delta[2] as f64];
                for i in 0..steps {
                    let frac = (i as f64) / (steps as f64);
                    let pos = [
                        a[0] + (c[0] - a[0]) * frac,
                        a[1] + (c[1] - a[1]) * frac,
                        a[2] + (c[2] - a[2]) * frac,
                    ];
                    let _ = b.level.send_particles(host, &opts, None, pos, delta, 0.0, 1);
                }
            }
            let in_water = water_key.is_some_and(|wk| {
                b.level
                    .fluid_state(host, a.map(|v| v.floor() as i32))
                    .is_some_and(|f| !f.is_empty() && f.fluid == wk)
            });
            if in_water
                && let Some(&bubble_key) = TRAIL_PARTICLES.get().and_then(|m| m.get("bubble"))
            {
                let opts = ParticleOptions::simple(bubble_key);
                for i in 0..4 {
                    let frac = (i as f64) * 0.25;
                    let pos = [
                        a[0] + (c[0] - a[0]) * frac,
                        a[1] + (c[1] - a[1]) * frac,
                        a[2] + (c[2] - a[2]) * frac,
                    ];
                    let _ = b.level.send_particles(host, &opts, None, pos, [0.0; 3], 0.0, 1);
                }
            }
            let min = [a[0].min(c[0]) - 1.0, a[1].min(c[1]) - 1.0, a[2].min(c[2]) - 1.0];
            let max = [a[0].max(c[0]) + 1.0, a[1].max(c[1]) + 1.0, a[2].max(c[2]) + 1.0];

            let mut ents: Vec<(i64, EntityRef)> = Vec::new();
            let mut cands: Vec<RaycastEntityCandidate> = Vec::new();
            let (mut cores, mut dragons) = (Vec::new(), Vec::new());
            let cart_key = *self.target_minecart_entity_key.get_or_init(|| {
                host.registry_entry("minecraft:entity_type", crate::props::ENTITY_TARGET_MINECART_ID)
                    .and_then(|re| re.as_entity_type_key(host))
            });
            let player_key = *self.player_entity_key.get_or_init(|| {
                host.registry_entry("minecraft:entity_type", "minecraft:player")
                    .and_then(|re| re.as_entity_type_key(host))
            });
            let shooter_root_vehicle_id = b
                .owner
                .and_then(|o| o.root_vehicle(host))
                .map(|v| v.id() as i64);
            let owner_pos = b.owner.and_then(|o| o.position(host));
            for e in b.level.entities_in(host, min, max).unwrap_or_default() {
                if e.known_uuid(host)
                    .and_then(|u| host.player(u))
                    .and_then(|p| p.is_spectator(host))
                    .unwrap_or(false)
                {
                    continue;
                }
                let ekind = e.kind(host);
                let type_id = ekind.map(|k| k.id(host));
                if type_id
                    .as_deref()
                    .is_some_and(crate::ballistics::damage::is_bullet_damage_ignored_id)
                {
                    continue;
                }
                let living = host.living(e);
                // The dragon is struck in its parts, which are living only as a whole.
                if living.is_some() && e.is_multipart(host) == Some(true) {
                    dragons.push(e);
                    continue;
                }
                if living.is_none() && !type_id.as_deref().is_some_and(crate::ballistics::damage::can_be_struck) {
                    continue;
                }
                if crate::config::IGNORE_TEAM_FRIENDLY_FIRE.get()
                    && let Some(o) = b.owner
                    && e.entities_team_damage_allowed(host, o) == Some(false)
                {
                    continue;
                }
                let Some(bb) = e.bounding_box(host) else {
                    continue;
                };
                let real_id = e.id() as i64;
                let id = if Some(e) == b.owner {
                    OWNER_ENTITY_ID
                } else {
                    real_id
                };
                let e_pos = e.position(host).unwrap_or(bb[0]);
                // `HitboxHelper.java:82`: velocity is `pos - posO`, NOT raw `deltaMovement`.
                let was = e.previous_position(host).unwrap_or(e_pos);
                let pos_delta = [0, 1, 2].map(|i| e_pos[i] - was[i]);
                ents.push((id, e));
                let core = if living.is_some() { Some(e) } else { dragon_of(&dragons, host, e) };
                if let Some(core) = core {
                    cores.push((id, core));
                }
                cands.push(RaycastEntityCandidate {
                    entity_id: id,
                    entity_type: type_id,
                    pos: e_pos,
                    bbox: Aabb::new(bb[0], bb[1]),
                    velocity: pos_delta,
                    eye_height: e.eye_height(host),
                    root_vehicle_id: e.root_vehicle(host).map(|v| v.id() as i64),
                    rides: e.is_passenger(host) == Some(true),
                    is_player: player_key.is_some() && ekind == player_key,
                    is_crouching: e.is_crouching(host).unwrap_or(false),
                    is_alive: living.and_then(|l| l.health(host)).unwrap_or(1.0) > 0.0,
                    is_pickable: true,
                });
            }
            for (e, at) in crystals_in(host, b.level, min, max) {
                let id = i64::from(e.id());
                ents.push((id, e));
                cands.push(RaycastEntityCandidate {
                    entity_id: id,
                    entity_type: Some(CRYSTAL.to_owned()),
                    pos: at,
                    bbox: crystal_box(at),
                    velocity: [0.0; 3],
                    eye_height: None,
                    root_vehicle_id: None,
                    rides: false,
                    is_player: false,
                    is_crouching: false,
                    is_alive: true,
                    is_pickable: true,
                });
            }
            // Entity lookup uses real entity ids (the owner's is -1).
            let owner = b.owner;
            let owner_player = b.owner_player;
            let attacker_id = owner.map(|o| o.id() as i32).unwrap_or(0);
            let ping = owner_player
                .filter(|p| !p.is_singleplayer_owner(host))
                .map(|p| p.latency(host).map_or(0, i64::from));
            let shared = Shared {
                host: RefCell::new(host),
                level: b.level,
                ents,
                cores,
                owner,
                owner_pos,
            };
            let mut explosion = Explosion {
                shared: &shared,
                found: RefCell::new(Vec::new()),
            };
            let outcomes = ballistics.tick_bullet(
                b.bullet_id,
                in_water,
                ping,
                shooter_root_vehicle_id,
                &Clip(&shared),
                &cands,
                &mut Damage {
                    shared: &shared,
                    cart_key,
                    damage_told: RefCell::new(false),
                    knockback: RefCell::new(None),
                    knockback_applied: RefCell::new(false),
                },
                &mut explosion,
            );
            drop(explosion);
            let cores = shared.cores;
            // A boat or a picture gives no hit marker.
            let is_core = |id: i64| cores.iter().any(|(c, _)| *c == id);
            let exploded = outcomes.iter().find_map(|o| match o {
                BulletImpactOutcome::Exploded(r) => Some(r.center),
                _ => None,
            });
            if let Some(center) = exploded {
                explosion_effects(host, b.level, center);
                crate::gore::burst(host, b.level, center, blast_radius.unwrap_or(3.0));
            } else {
                // As far as it got: a wall stops it for what lies behind too.
                let end = outcomes.iter().find_map(|o| match o {
                    BulletImpactOutcome::HitBlock { hit_pos, .. } => Some(*hit_pos),
                    _ => None,
                });
                crate::gore::flew(host, b.level, a, end.unwrap_or(c), round_damage);
            }
            let mut hit_block = false;
            for outcome in outcomes {
                match outcome {
                    BulletImpactOutcome::EntityHurt {
                        bullet_id,
                        entity_id,
                        gun_id,
                        amount,
                        is_headshot,
                        ..
                    } if is_core(entity_id) => {
                        if let (Some(p), Some(net)) = (owner_player, self.payloads.get()) {
                            let _ = net.s2c_gun_hurt.send(
                                host,
                                p,
                                &ServerMessageGunHurt {
                                    bullet_id: bullet_id as i32,
                                    entity_id: entity_id as i32,
                                    attacker_id,
                                    gun_id: gun_id.to_string(),
                                    amount,
                                    is_headshot,
                                },
                            );
                        }
                    }
                    BulletImpactOutcome::EntityKill {
                        bullet_id,
                        entity_id,
                        gun_id,
                        is_headshot,
                        ..
                    } if is_core(entity_id) => {
                        if let (Some(p), Some(net)) = (owner_player, self.payloads.get()) {
                            let _ = net.s2c_gun_kill.send(
                                host,
                                p,
                                &ServerMessageGunKill {
                                    bullet_id: bullet_id as i32,
                                    entity_id: entity_id as i32,
                                    attacker_id,
                                    gun_id: gun_id.to_string(),
                                    is_headshot,
                                },
                            );
                        }
                    }
                    BulletImpactOutcome::HitBlock {
                        ammo_id,
                        block_pos,
                        block_id,
                        hit_pos,
                        normal,
                        ignite_block,
                        ..
                    } => {
                        let strike = crate::strike::Strike {
                            level: b.level,
                            owner,
                            block: block_pos,
                            at: hit_pos,
                            side: crate::strike::side_of(normal),
                        };
                        let target_state =
                            b.level.block_state(host, block_pos).and_then(|s| host.block_state_string(s));
                        let broke = strike.answer(host);
                        // An explosion leaves no hole.
                        if exploded.is_some() {
                            continue;
                        }
                        hit_block = true;
                        let target =
                            crate::ballistics::raycast::strip_block_properties(&block_id) == "tacz:target";
                        if target && let Some(name) = target_state {
                            let shot = crate::props::Shot {
                                at: hit_pos,
                                side: strike.side,
                                by: owner_player,
                                damage: Some(round_damage),
                            };
                            crate::props::target_struck(host, b.level, block_pos, &name, shot);
                        }
                        let word = ServerMessageBulletHitBlock {
                            hit_x: hit_pos[0],
                            hit_y: hit_pos[1],
                            hit_z: hit_pos[2],
                            block_x: block_pos[0],
                            block_y: block_pos[1],
                            block_z: block_pos[2],
                            direction: strike.side,
                            ammo_id: ammo_id.to_string(),
                            gun_id: b.gun_id.to_string(),
                            bullet_id: b.bullet_id as i32,
                            incendiary,
                        };
                        let reach = f64::from(crate::config::HIT_EFFECT_DISTANCE.get());
                        if let Some(net) = self.payloads.get() {
                            for p in crate::strike::near(host, b.level, hit_pos, reach, owner_player) {
                                let _ = net.s2c_bullet_hit_block.send(host, p, &word);
                            }
                        }
                        if ignite_block && !broke {
                            strike.ignite(host);
                        }
                    }
                    _ => {}
                }
            }
            if !hit_block
                && let (Some([x, y, z]), Some(net)) = (ballistics.stopped_at, self.payloads.get())
            {
                let word = ServerMessageBulletEnd { bullet_id: b.bullet_id as i32, x, y, z };
                for p in crate::strike::near(host, b.level, [x, y, z], SEEN_FROM, owner_player) {
                    let _ = net.s2c_bullet_end.send(host, p, &word);
                }
            }
            if ballistics.get_bullet(b.bullet_id).is_some() {
                fl.push(b);
            }
        }
    }

    // ---- C2S handlers -------------------------------------------------------------------

    fn on_shoot(&self, host: &mut dyn ServerHost, player: PlayerRef, ts: i64, charge: f32) {
        let res = self.with_turn(host, player, |turn, item, state| turn.shoot(ts, charge, item, state));
        if res == Some(ShootResult::InvalidTimestamp) {
            self.ask_base(host, player);
        }
    }
}

/// TaCZ `doMelee`: hurts what stands in a cone before the player, as far as they can see it. The cone
/// starts one reach behind their eyes, so that it is as wide as a gun already where it begins.
fn melee_strike(host: &mut dyn ServerHost, player: PlayerRef, hit: &MeleeHitSpec) {
    let owner = player.entity();
    let (Some(level), Some(eye), Some(me)) =
        (owner.level(host), owner.eye_position(host), host.living(owner))
    else {
        return;
    };
    let [yaw, pitch] = owner.rotation(host).unwrap_or([0.0, 0.0]).map(|v| f64::from(v).to_radians());
    let look = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
    let reach = f64::from(hit.distance);
    let Some([lo, hi]) = owner.bounding_box(host) else { return };
    let near = level.entities_in(host, lo.map(|v| v - reach), hi.map(|v| v + reach));
    // What a potion of strength adds.
    let more = me.attribute_value(host, "minecraft:attack_damage").map_or(0.0, |v| v - 1.0);
    let damage = hit.damage + more.max(0.0) as f32;
    for e in near.unwrap_or_default() {
        let (Some(target), Some(at)) = (host.living(e), e.eye_position(host)) else {
            continue;
        };
        if e == owner || !in_cone(eye, look, at, reach, f64::from(hit.range_angle)) {
            continue;
        }
        if me.has_line_of_sight(host, e) == Some(false) {
            continue;
        }
        knock_back(host, e, f64::from(hit.knockback), [yaw.sin(), -yaw.cos()]);
        let _ = e.hurt(host, "minecraft:player_attack", damage, None, Some(owner));
        if e.is_alive(host) == Some(false) {
            continue;
        }
        for m in &hit.effects {
            let Some(id) = m.id.as_ref().and_then(|id| host.effect_key(&id.to_string())) else {
                continue;
            };
            let (ticks, seen) = (m.time.max(0) * 20, !m.hide_particles);
            let effect = ActiveEffect::new(id, ticks, m.amplifier.max(0), false, seen, seen);
            let _ = target.add_effect(host, &effect);
        }
    }
    let _ = player.add_exhaustion(host, 0.1);
}
/// Whether `at` lies in the blow's cone, and past the eye.
fn in_cone(eye: [f64; 3], look: [f64; 3], at: [f64; 3], reach: f64, angle: f64) -> bool {
    let to: [f64; 3] = std::array::from_fn(|i| at[i] - eye[i] + look[i] * reach);
    let len = to.iter().map(|v| v * v).sum::<f64>().sqrt();
    let cos = (0..3).map(|i| to[i] * look[i]).sum::<f64>() / len.max(1e-6);
    len >= reach && cos > (angle / 2.0).to_radians().cos()
}
/// `LivingEntity.knockback`, away from `from`.
fn knock_back(host: &mut dyn ServerHost, e: EntityRef, strength: f64, from: [f64; 2]) {
    let resists = host
        .living(e)
        .and_then(|l| l.attribute_value(host, "minecraft:knockback_resistance"))
        .unwrap_or(0.0);
    let s = strength * (1.0 - resists).clamp(0.0, 1.0);
    let (Some(v), true) = (e.velocity(host), s > 0.0) else {
        return;
    };
    let up = if e.on_ground(host) == Some(true) { (v[1] / 2.0 + s).min(0.4) } else { v[1] };
    let to = [v[0] / 2.0 - from[0] * s, up, v[2] / 2.0 - from[1] * s];
    let _ = e.push(host, std::array::from_fn(|i| to[i] - v[i]));
}

/// What a bullet's or a blast's flight through the world shares.
struct Shared<'a> {
    host: RefCell<&'a mut dyn ServerHost>,
    level: LevelRef,
    ents: Vec<(i64, EntityRef)>,
    /// The living thing behind each: a dragon's parts are one dragon.
    cores: Vec<(i64, EntityRef)>,
    owner: Option<EntityRef>,
    owner_pos: Option<[f64; 3]>,
}

/// The dragon that `part` is of.
fn dragon_of(dragons: &[EntityRef], host: &dyn ServerHost, part: EntityRef) -> Option<EntityRef> {
    dragons.iter().copied().find(|d| d.parts(host).is_some_and(|all| all.contains(&part)))
}

impl Shared<'_> {
    fn core(&self, id: i64) -> Option<EntityRef> {
        self.cores.iter().find(|(eid, _)| *eid == id).map(|(_, e)| *e)
    }
    fn entity(&self, id: i64) -> Option<EntityRef> {
        if id == OWNER_ENTITY_ID {
            self.owner
        } else {
            self.ents.iter().find(|(eid, _)| *eid == id).map(|(_, e)| *e)
        }
    }
}

/// Sub-segment cap so fast sniper rays (`m107`, `ai_awp`, `BULLET_SPEED > 2`) do not hit
/// `level_clip` traversal limits in a single tick.
const MAX_CLIP_SUBSEG_LEN: f64 = 16.0;

struct Clip<'a, 'b>(&'b Shared<'a>);
impl BlockClipWorld for Clip<'_, '_> {
    fn clip_block(&self, from: [f64; 3], to: [f64; 3]) -> Option<BlockRayHit> {
        let host = self.0.host.borrow();
        let dx = to[0] - from[0];
        let dy = to[1] - from[1];
        let dz = to[2] - from[2];
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if len <= 1e-12 {
            return None;
        }
        let steps = (len / MAX_CLIP_SUBSEG_LEN).ceil().max(1.0) as usize;
        for step in 0..steps {
            let t0 = step as f64 / steps as f64;
            let t1 = (step + 1) as f64 / steps as f64;
            let seg_from = [from[0] + dx * t0, from[1] + dy * t0, from[2] + dz * t0];
            let seg_to = [from[0] + dx * t1, from[1] + dy * t1, from[2] + dz * t1];
            let Some(hit) = self
                .0
                .level
                .clip(&**host, seg_from, seg_to, ClipBlock::Collider, ClipFluid::None)
            else {
                continue;
            };
            if hit.miss {
                continue;
            }
            let block_id = self
                .0
                .level
                .block_state(&**host, hit.block)
                .and_then(|st| host.block_state_string(st))
                .unwrap_or_default();
            let name = crate::ballistics::raycast::strip_block_properties(&block_id);
            let passes = crate::interact::block_in(&**host, name, "tacz:bullet_ignore");
            let normal = match hit.face {
                BlockFace::Down => [0.0, -1.0, 0.0],
                BlockFace::Up => [0.0, 1.0, 0.0],
                BlockFace::North => [0.0, 0.0, -1.0],
                BlockFace::South => [0.0, 0.0, 1.0],
                BlockFace::West => [-1.0, 0.0, 0.0],
                BlockFace::East => [1.0, 0.0, 0.0],
                _ => [0.0, 1.0, 0.0],
            };
            let d = [hit.location[0] - from[0], hit.location[1] - from[1], hit.location[2] - from[2]];
            return Some(BlockRayHit {
                block_pos: hit.block,
                block_id,
                hit_pos: hit.location,
                normal,
                distance_sq: d[0] * d[0] + d[1] * d[1] + d[2] * d[2],
                passes,
            });
        }
        None
    }
}

struct Damage<'a, 'b> {
    shared: &'b Shared<'a>,
    cart_key: Option<mod_api::EntityTypeKey>,
    /// A shot says what it did to a target minecart once.
    damage_told: RefCell<bool>,
    knockback: RefCell<Option<(i64, f32)>>,
    knockback_applied: RefCell<bool>,
}
impl DamageTargetBackend for Damage<'_, '_> {
    fn reset_damage_cooldown(&mut self, target_id: i64) {
        if let Some(e) = self.shared.core(target_id) {
            let mut h = self.shared.host.borrow_mut();
            let _ = e.set_damage_cooldown_time(&mut **h, 0);
            let _ = e.set_invulnerable_time(&mut **h, 0);
        }
    }
    fn set_knockback_strength(&mut self, target_id: i64, strength: Option<f32>) {
        *self.knockback.borrow_mut() = strength.map(|s| (target_id, s));
        if strength.is_some() {
            *self.knockback_applied.borrow_mut() = false;
        }
    }
    fn ignite_entity(&mut self, target_id: i64, ticks: u32) {
        if !crate::config::IGNITE_ENTITY.get() {
            return;
        }
        if let Some(e) = self.shared.entity(target_id) {
            let mut h = self.shared.host.borrow_mut();
            let _ = e.set_remaining_fire_ticks(&mut **h, ticks as i32);
            if let (Some(&key), Some(pos)) = (LAVA_PARTICLE.get(), e.position(&**h)) {
                let eye = e.eye_height(&**h).unwrap_or(1.0);
                let _ = self.shared.level.send_particles(
                    &mut **h,
                    &ParticleOptions::simple(key),
                    None,
                    [pos[0], pos[1] + eye, pos[2]],
                    [0.0; 3],
                    0.0,
                    1,
                );
            }
        }
    }
    fn round_meets(&mut self, target_id: i64, at: [f64; 3], velocity: [f64; 3]) {
        if let Some(e) = self.shared.entity(target_id) {
            let mut h = self.shared.host.borrow_mut();
            crate::gore::meets(&mut **h, e.id(), at, velocity);
        }
    }
    fn hurt_entity(
        &mut self,
        target_id: i64,
        damage_type: &str,
        amount: f32,
        _bullet_id: Option<u64>,
        _shooter_id: Option<i64>,
    ) -> bool {
        let Some(e) = self.shared.entity(target_id) else {
            return false;
        };
        let mut h = self.shared.host.borrow_mut();
        if self.cart_key.is_some() && e.kind(&**h) == self.cart_key {
            if !self.damage_told.replace(true) {
                let by = self.shared.owner.and_then(|o| h.player(o.known_uuid(&**h)?));
                let at = e.position(&**h).unwrap_or_default();
                let shot = crate::props::Shot { at, side: 0, by, damage: Some(amount) };
                crate::props::cart_struck(&mut **h, e, shot);
            }
            return true;
        }
        let vel_before = e.velocity(&**h);
        let on_ground = e.on_ground(&**h).unwrap_or(true);
        let target_pos = e.position(&**h);
        let is_player = e
            .known_uuid(&**h)
            .and_then(|u| h.player(u))
            .is_some();
        let kb_override = self
            .knockback
            .borrow()
            .filter(|(id, _)| *id == target_id)
            .map(|(_, s)| s);
        let shooter = self.shared.owner;
        let type_id = e.kind(&**h).map(|k| k.id(&**h)).unwrap_or_default();
        let tags = e.tags(&**h).unwrap_or_default();
        let (effective_type, pretend_melee) =
            crate::ballistics::damage::resolve_entity_damage_routing(&type_id, &tags, damage_type);
        let direct = if pretend_melee { shooter } else { None };
        let mut ok = e.hurt(&mut **h, effective_type, amount, direct, shooter).unwrap_or(false);
        if !ok {
            let fallback = if effective_type.contains("ignore_armor")
                || effective_type == "minecraft:indirect_magic"
            {
                "minecraft:indirect_magic"
            } else {
                "minecraft:arrow"
            };
            let _ = e.set_damage_cooldown_time(&mut **h, 0);
            let _ = e.set_invulnerable_time(&mut **h, 0);
            ok = e.hurt(&mut **h, fallback, amount, direct, shooter).unwrap_or(false);
        }
        // Apply `KnockbackChange.java:10-16` override on living entities once per bullet impact
        // (and suppress vanilla 0.4 knockback on subsequent AP hurt phases or when strength == 0.0).
        if ok
            && let Some(strength) = kb_override
            && let (Some(vb), Some(tpos), Some(opos)) = (vel_before, target_pos, self.shared.owner_pos)
            && let Some(living) = h.living(e)
        {
            let resist = living
                .attribute_value(&**h, "minecraft:knockback_resistance")
                .unwrap_or(0.0);
            let already = *self.knockback_applied.borrow();
            let desired = if already {
                vb
            } else {
                *self.knockback_applied.borrow_mut() = true;
                crate::ballistics::damage::compute_living_knockback_velocity(
                    vb,
                    on_ground,
                    resist,
                    strength,
                    opos[0] - tpos[0],
                    opos[2] - tpos[2],
                )
            };
            if is_player {
                if let Some(va) = e.velocity(&**h) {
                    let delta = [desired[0] - va[0], desired[1] - va[1], desired[2] - va[2]];
                    if delta[0].abs() + delta[1].abs() + delta[2].abs() > 1e-6 {
                        let _ = e.push(&mut **h, delta);
                    }
                }
            } else {
                let _ = e.set_velocity(&mut **h, desired);
            }
        }
        ok
    }
    fn is_entity_dead(&self, target_id: i64) -> bool {
        let Some(e) = self.shared.core(target_id) else {
            return false;
        };
        let h = self.shared.host.borrow();
        h.living(e)
            .and_then(|l| l.health(&**h))
            .is_some_and(|hp| hp <= 0.0)
    }
}

pub static EXPLOSION_PARTICLE: std::sync::OnceLock<mod_api::ParticleKey> = std::sync::OnceLock::new();
pub static BLOCK_PARTICLE: std::sync::OnceLock<mod_api::ParticleKey> = std::sync::OnceLock::new();
pub static SPARKLE_PARTICLE: std::sync::OnceLock<mod_api::ParticleKey> = std::sync::OnceLock::new();
pub static LAVA_PARTICLE: std::sync::OnceLock<mod_api::ParticleKey> = std::sync::OnceLock::new();
pub static TRAIL_PARTICLES: std::sync::OnceLock<HashMap<String, mod_api::ParticleKey>> =
    std::sync::OnceLock::new();

/// Vanilla explosion sound and emitter particle filtered by how far off it may be seen.
fn explosion_effects(host: &mut dyn ServerHost, level: LevelRef, at: [f64; 3]) {
    let max_d_sq = f64::from(crate::config::EXPLOSION_SEEN.get()).powi(2);
    let any_viewer = host.players().server_players().into_iter().any(|p| {
        p.entity()
            .position(host)
            .is_some_and(|pp| (0..3).map(|i| (pp[i] - at[i]).powi(2)).sum::<f64>() < max_d_sq)
    });
    if !any_viewer {
        return;
    }
    let _ = level.play_sound(host, "minecraft:entity.generic.explode", at, SoundSource::Blocks, 4.0, 0.7);
    if let Some(&key) = EXPLOSION_PARTICLE.get() {
        let _ = level.send_particles_forced(host, &ParticleOptions::simple(key), None, at, [0.0; 3], 0.0, 1);
    }
    let context = mod_api::GameEventContext::default();
    let _ = level.game_event(host, "minecraft:explode", at, context);
}

struct Explosion<'a, 'b> {
    shared: &'b Shared<'a>,
    /// Entities returned by the last query; candidate ids index into it.
    found: RefCell<Vec<EntityRef>>,
}

impl Explosion<'_, '_> {
    fn found(&self, id: i64) -> Option<EntityRef> {
        self.found.borrow().get(usize::try_from(id).ok()?).copied()
    }
}

impl ExplosionWorldBackend for Explosion<'_, '_> {
    fn block_blast_resistance(&self, pos: [i32; 3], radius: f32) -> Option<f32> {
        let mut h = self.shared.host.borrow_mut();
        let center = pos.map(|v| f64::from(v) + 0.5);
        match self.shared.level.explosion_resistance(
            &mut **h,
            pos,
            self.shared.owner,
            center,
            radius,
            crate::config::EXPLOSIVE_AMMO_FIRE.get(),
            ExplosionInteraction::Block,
        ) {
            Some(ExplosionResistance::Resists(r)) => Some(r),
            _ => None,
        }
    }
    fn next_random_float(&self) -> Option<f32> {
        let mut h = self.shared.host.borrow_mut();
        self.shared
            .level
            .with_random(&mut **h, |rng| rng.next_float())
    }
    fn has_block_occlusion(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        Clip(self.shared).clip_block(from, to).is_some()
    }
    fn entities_in_aabb(&self, min: [f64; 3], max: [f64; 3]) -> Vec<ExplosionEntityCandidate> {
        let mut h = self.shared.host.borrow_mut();
        let mut found = self.found.borrow_mut();
        found.clear();
        let mut out = Vec::new();
        for e in self.shared.level.entities_in(&mut **h, min, max).unwrap_or_default() {
            let type_id = e.kind(&**h).map(|k| k.id(&**h)).unwrap_or_default();
            if crate::ballistics::damage::is_bullet_damage_ignored_id(&type_id) {
                continue;
            }
            let Some(bb) = e.bounding_box(&**h) else {
                continue;
            };
            let pos = e.position(&**h).unwrap_or(bb[0]);
            let is_living = h.living(e).is_some();
            // `TargetMinecart.java:120-122`: target minecarts are immune to explosions.
            let immune_to_explosion = type_id == crate::props::ENTITY_TARGET_MINECART_ID;
            out.push(ExplosionEntityCandidate {
                entity_id: found.len() as i64,
                pos,
                eye_pos: [pos[0], pos[1] + e.eye_height(&**h).unwrap_or(0.0), pos[2]],
                bbox: Aabb::new(bb[0], bb[1]),
                immune_to_explosion,
                is_living,
            });
            found.push(e);
        }
        for (e, at) in crystals_in(&**h, self.shared.level, min, max) {
            out.push(ExplosionEntityCandidate {
                entity_id: found.len() as i64,
                pos: at,
                eye_pos: [at[0], at[1] + 1.0, at[2]],
                bbox: crystal_box(at),
                immune_to_explosion: false,
                is_living: false,
            });
            found.push(e);
        }
        out
    }
    fn destroy_blocks(&mut self, center: [f64; 3], radius: f32, blocks: &[[i32; 3]]) {
        if !crate::config::DESTROY_BLOCKS.get() {
            return;
        }
        let mut h = self.shared.host.borrow_mut();
        let _ = self.shared.level.explosion_destroy_blocks(
            &mut **h,
            blocks,
            self.shared.owner,
            center,
            radius,
            crate::config::EXPLOSIVE_AMMO_FIRE.get(),
            ExplosionInteraction::Block,
        );
    }
    fn reset_damage_cooldown(&mut self, target_id: i64) {
        if let Some(e) = self.found(target_id) {
            let mut h = self.shared.host.borrow_mut();
            let _ = e.set_damage_cooldown_time(&mut **h, 0);
            let _ = e.set_invulnerable_time(&mut **h, 0);
        }
    }
    fn hurt_explosion_entity(
        &mut self,
        target_id: i64,
        damage_type: &str,
        amount: f32,
        _bullet_id: Option<u64>,
        _shooter_id: Option<i64>,
    ) -> bool {
        let Some(e) = self.found(target_id) else {
            return false;
        };
        let mut h = self.shared.host.borrow_mut();
        e.hurt(&mut **h, damage_type, amount, None, self.shared.owner)
            .unwrap_or(false)
    }
    fn add_entity_impulse(&mut self, target_id: i64, delta_vel: [f64; 3]) {
        if !crate::config::EXPLOSION_KNOCKBACK.get() {
            return;
        }
        if let Some(e) = self.found(target_id) {
            let mut h = self.shared.host.borrow_mut();
            // Blast Protection feeds this attribute (0.15 per level).
            let resist = h
                .living(e)
                .and_then(|l| l.attribute_value(&**h, "minecraft:explosion_knockback_resistance"))
                .unwrap_or(0.0);
            let keep = (1.0 - resist).clamp(0.0, 1.0);
            let _ = e.push(&mut **h, delta_vel.map(|v| v * keep));
        }
    }
}

impl TaczRuntime {
    /// Has a client take the time anew: at first, and when its shots seem to come from another time.
    fn ask_base(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        let now = now_millis();
        let due = self.shooters.lock().is_ok_and(|mut m| {
            let asked = &mut m.entry(player).or_default().base_asked_ms;
            let due = *asked < 0 || now - *asked > 1_000;
            if due {
                *asked = now;
            }
            due
        });
        if due && let Some(net) = self.payloads.get() {
            let word = SyncBaseTimestamp { timestamp_ms: 0 };
            let _ = net.bidi_sync_base_timestamp.1.send(host, player, &word);
        }
    }
    /// Tells a player's own client how their gun stands, in every tick that changed it.
    fn tell_gun_state(&self, host: &mut dyn ServerHost, player: PlayerRef, state: ServerMessageGunState) {
        let first = self.shooters.lock().is_ok_and(|m| m.get(&player).is_none_or(|s| s.base_asked_ms < 0));
        if first {
            self.ask_base(host, player);
        }
        let known = self
            .told_gun_state
            .lock()
            .is_ok_and(|mut told| told.insert(player, state.clone()).as_ref() == Some(&state));
        if !known && let Some(net) = self.payloads.get() {
            let _ = net.s2c_gun_state.send(host, player, &state);
        }
    }

    /// Shows a shot of the player's own: animation, recoil, flash and tracer.
    pub(crate) fn show_shot(&self, host: &mut dyn ClientHost, gun: &ResourceId, now: i64) {
        let store = self.store.load_full();
        let Ok(mut cr) = self.client_render.lock() else {
            return;
        };
        // A shot breaks off an inspection.
        cr.sound.stop_interruptible(Some(host));
        cr.anim_fsm.trigger_shoot();
        cr.fx_pending_shot = true;
        cr.muzzle_flash_until_ms = now + 50;
        cr.muzzle_light_until_ms = now + 55;
        if let Some(gd) = store.get_gun_data(gun) {
            let gun_id = gun.clone();
            let ads = cr.aim_progress;
            let held_item = host
                .local_player()
                .and_then(|p| host.living(p.entity())?.hand_item(host, Hand::Main))
                .and_then(|s| crate::gun_fsm::item_state::GunItemState::read_from_stack(&s))
                .filter(|it| it.gun_id == gun_id);
            let zoom = held_item
                .as_ref()
                .map(|it| crate::held_zoom(&cr, &store, it))
                .unwrap_or_else(|| {
                    cr.assets
                        .resolve_gun_display(&store, &gun_id)
                        .map(|d| d.iron_zoom)
                        .unwrap_or(1.2)
                });
            let shot = held_item.as_ref().map(|it| {
                crate::gun_fsm::attachment_cache::AttachmentCacheProperty::recompute(gd, it, &store)
            });
            let crawl_mul = if cr.anim_fsm.env.crawl {
                gd.crawl_recoil_multiplier.max(0.0)
            } else {
                1.0
            };
            // The attachments' numbers are worked out on the share that aiming and crawling leave.
            let share = crawl_mul * crate::client_render::recoil::aim_share(ads, zoom);
            let of = |r: Option<&crate::gun_fsm::attachment_cache::RecoilCache>| {
                r.map_or(share, |r| r.eval(f64::from(share)) as f32)
            };
            let (pitch, yaw) =
                (of(shot.as_ref().map(|c| &c.recoil_pitch)), of(shot.as_ref().map(|c| &c.recoil_yaw)));
            cr.recoil.fire(gd, pitch, yaw);
        }
    }

    /// Plays a sound of the pack's for a gun: `of` is its volume, pitch and reach.
    pub(crate) fn play_sound(
        &self,
        host: &mut dyn ClientHost,
        entity: i32,
        gun: &ResourceId,
        name: &str,
        of: (f32, f32, i32),
    ) {
        let store = self.store.load_full();
        let is_ui = matches!(name, "dry_fire" | "fire_select");
        let position = if is_ui {
            None
        } else {
            let ent = if entity > 0 {
                host.entity(entity as u32)
            } else {
                None
            }
            .or_else(|| host.local_player().map(|p| p.entity()));
            ent.and_then(|e| {
                let pos = e.position(host)?;
                let eye = e.eye_height(host).unwrap_or(1.62);
                Some([pos[0], pos[1] + eye, pos[2]])
            })
        };
        if let Ok(mut cr) = self.client_render.lock() {
            let cr = &mut *cr;
            let disp = cr.assets.resolve_gun_display(&store, gun).cloned();
            let interruptible = name.starts_with("reload")
                || name.starts_with("inspect")
                || name == "draw"
                || name == "bolt"
                || name == "put_away";
            cr.sound.play_gun_sound_at(
                Some(host),
                &mut cr.assets,
                disp.as_deref(),
                name,
                of.0,
                of.1,
                interruptible,
                position,
                of.2,
                entity,
            );
        }
    }
}

impl NetworkPacketDispatcher for TaczRuntime {
    fn on_c2s_shoot(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessagePlayerShoot) {
        if msg.yaw.is_finite()
            && msg.pitch.is_finite()
            && let Ok(mut looks) = self.shot_looks.lock()
        {
            looks.insert(player, [msg.yaw, msg.pitch.clamp(-90.0, 90.0)]);
        }
        self.on_shoot(host, player, msg.timestamp, msg.charge_progress);
        if let Ok(mut looks) = self.shot_looks.lock() {
            looks.remove(&player);
        }
    }

    fn on_c2s_reload(&self, host: &mut dyn ServerHost, player: PlayerRef, _msg: ClientMessageReloadGun) {
        self.with_turn(host, player, |turn, item, state| ((), turn.reload(item, state)));
    }

    fn on_c2s_cancel_reload(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        self.with_turn(host, player, |turn, item, state| ((), turn.cancel_reload(item, state)));
    }

    fn on_c2s_aim(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessagePlayerAim) {
        let now = now_millis();
        self.with_gun(host, player, |s, _st, gd, _c, _i, state| {
            let (r, out) = s.fsm.try_aim(now, msg.is_aim, gd, state);
            (r, out)
        });
    }

    fn on_c2s_bolt(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        self.with_turn(host, player, |turn, item, state| ((), turn.bolt(item, state)));
    }

    fn on_c2s_draw(&self, host: &mut dyn ServerHost, player: PlayerRef, _msg: ClientMessagePlayerDraw) {
        let now = now_millis();
        let selected = player.selected_slot(host);
        let Some(stack) = self.held_gun(host, player) else { return };
        let Some(item) = GunItemState::read_from_stack(&stack) else { return };
        let new_put_away = self
            .store
            .load_full()
            .get_gun_data(&item.gun_id)
            .map_or(0.0, |g| g.put_away_time.max(0.0));
        let prev_entry = self.last_held_guns.lock().ok().and_then(|m| m.get(&player).cloned());
        let recently_synced = prev_entry
            .as_ref()
            .is_some_and(|(slot, gid, _)| *slot == selected && gid == &item.gun_id)
            && self
                .shooters
                .lock()
                .ok()
                .and_then(|m| m.get(&player).map(|s| s.draw_timestamp))
                .is_some_and(|dt| dt >= 0 && now.saturating_sub(dt) < 1_000);
        if recently_synced {
            return;
        }
        let old_put_away = prev_entry.map_or(0.0, |(_, _, pa)| pa.max(0.0));
        if let Ok(mut last) = self.last_held_guns.lock() {
            last.insert(player, (selected, item.gun_id.clone(), new_put_away));
        }
        self.with_gun(host, player, |s, _st, gd, _c, item, state| {
            let carry_s = if state.draw_timestamp >= 0 {
                let elapsed_s = ((now - state.draw_timestamp).max(0) as f32) / 1000.0;
                elapsed_s.min(old_put_away)
            } else {
                old_put_away
            };
            ((), s.fsm.try_draw(now, carry_s, gd, item, state))
        });
    }

    fn on_c2s_fire_select(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        let now = now_millis();
        self.with_gun(host, player, |s, _st, gd, _c, item, state| {
            let (r, out) = s.fsm.try_fire_select(now, gd, item, state);
            (r, out)
        });
    }

    fn on_c2s_melee(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        let now = now_millis();
        self.with_gun(host, player, |s, st, gd, _c, item, state| {
            let (r, out) = s.fsm.try_melee(now, gd, Some(st), item, state);
            (r, out)
        });
    }

    /// The scope's next magnification (TaCZ counts up and takes it modulo each list; twelve is a
    /// multiple of every list length up to four).
    fn on_c2s_zoom(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        self.with_gun(host, player, |_s, _st, _gd, _c, item, _state| {
            if let Some(scope) = item.attachments.get_mut(&crate::gunpack::item_data::AttachmentType::Scope) {
                scope.zoom_number = (scope.zoom_number + 1) % 12;
            }
            ((), Vec::new())
        });
    }

    fn on_c2s_crawl(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessagePlayerCrawl) {
        let entity = player.entity();
        let mut want = msg.is_crawl && crate::config::ENABLE_CRAWL.get();
        if want {
            let alive = host
                .living(entity)
                .and_then(|l| l.health(host))
                .is_none_or(|hp| hp > 0.0);
            let spec = player.is_spectator(host).unwrap_or(false);
            let on_ground = entity.on_ground(host).unwrap_or(true);
            let in_water = entity.is_in_water(host).unwrap_or(false);
            let is_passenger = entity.root_vehicle(host).is_some_and(|v| v != entity);
            let store = self.store.load_full();
            let can_crawl = match self.held_gun(host, player) {
                Some(s) => GunItemState::read_from_stack(&s)
                    .and_then(|it| store.get_gun_data(&it.gun_id).map(|g| g.can_crawl))
                    .unwrap_or(false),
                None => crate::config::CRAWL_WITHOUT_GUN.get(),
            };
            if !alive || spec || !on_ground || in_water || is_passenger || !can_crawl {
                want = false;
            }
        }
        let was_crawling = if let Ok(mut m) = self.shooters.lock() {
            let st = m.entry(player).or_default();
            let prev = st.is_crawling;
            st.is_crawling = want;
            prev
        } else {
            false
        };
        if want {
            let _ = entity.set_swimming(host, true);
        } else if was_crawling && !entity.is_in_water(host).unwrap_or(false) {
            let _ = entity.set_swimming(host, false);
        }
    }

    fn on_c2s_unload(&self, host: &mut dyn ServerHost, player: PlayerRef, _msg: ClientMessageUnloadGun) {
        self.unload_ammo(host, player);
    }

    fn on_c2s_refit(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessageRefitGun) {
        if let Some(kind) = crate::workshop::type_from_index(msg.attachment_type) {
            self.refit(host, player, kind, u32::try_from(msg.attachment_slot).ok(), None);
        }
    }

    fn on_c2s_remove_attachment(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessageUnloadAttachment) {
        if let Some(kind) = crate::workshop::type_from_index(msg.attachment_type) {
            self.remove_attachment(host, player, kind);
        }
    }

    fn on_c2s_install_virtual(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessageInstallVirtualAttachment) {
        if let Some(kind) = crate::workshop::type_from_index(msg.attachment_type)
            && let Ok(id) = ResourceId::parse(&msg.attachment_id)
        {
            self.refit(host, player, kind, None, Some(id));
        }
    }

    fn on_c2s_set_attachment_variant(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        msg: crate::network::sync_packets::ClientMessageSetAttachmentVariant,
    ) {
        let Some(kind) = crate::workshop::type_from_index(msg.attachment_type) else {
            return;
        };
        let next_variant = (!msg.variant_id.is_empty())
            .then(|| ResourceId::parse(&msg.variant_id).ok())
            .flatten();
        if next_variant.is_none() && !msg.variant_id.is_empty() {
            return;
        }
        let changed = self.with_gun(host, player, |_s, st, _gd, _c, item, _state| {
            if item.attachment_lock {
                return (false, Vec::new());
            }
            let Some(slot) = item.attachments.get_mut(&kind) else {
                return (false, Vec::new());
            };
            let allowed = next_variant.as_ref().is_none_or(|v| {
                let look = st.attachment_variants_index.get(v);
                look.is_some_and(|l| l.applies_to(st, &slot.attachment_id))
            });
            if allowed {
                slot.display_id = next_variant;
            }
            (allowed, Vec::new())
        });
        if changed == Some(true)
            && let Some(net) = self.payloads.get()
        {
            let _ = net.s2c_refresh_refit_screen.send(
                host,
                player,
                &crate::network::sync_packets::ServerMessageRefreshRefitScreen,
            );
        }
    }

    fn on_c2s_set_slot_adapter(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        msg: crate::network::sync_packets::ClientMessageSetSlotAdapter,
    ) {
        let Some(kind) = crate::workshop::type_from_index(msg.attachment_type) else {
            return;
        };
        let changed = self.with_gun(host, player, |_s, st, gd, _c, item, _state| {
            let on = crate::workshop::choose_adapter(st, gd, item, kind, &msg.adapter_id);
            (on, Vec::new())
        });
        if changed == Some(true)
            && let Some(net) = self.payloads.get()
        {
            let _ = net.s2c_refresh_refit_screen.send(
                host,
                player,
                &crate::network::sync_packets::ServerMessageRefreshRefitScreen,
            );
        }
    }

    fn on_c2s_laser_color(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        msg: crate::network::sync_packets::ClientMessageLaserColor,
    ) {
        self.with_gun(host, player, |_s, _st, _gd, _c, item, _state| {
            for entry in msg.colors {
                if let Some(kind) = crate::workshop::type_from_index(entry.attachment_type)
                    && let Some(slot) = item.attachments.get_mut(&kind)
                {
                    slot.laser_color = Some((entry.rgb as u32) & 0xFF_FFFF);
                }
            }
            ((), Vec::new())
        });
    }

    fn on_c2s_storage(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessageStorage) {
        let (Some(&ammo), Some(&boxed)) = (self.ammo_key.get(), self.ammo_box_key.get()) else {
            return;
        };
        let store = self.store.load_full();
        if let Some(pkt) = crate::storage::serve(
            host,
            player,
            &crate::storage::Keys { ammo, boxed },
            &store,
            crate::storage::Request {
                op: u8::try_from(msg.op).unwrap_or(u8::MAX),
                pos: [msg.x, msg.y, msg.z],
                slot: usize::try_from(msg.slot).unwrap_or(usize::MAX),
                ammo: &msg.ammo_id,
            },
        ) && let Some(payloads) = self.payloads.get()
        {
            let _ = payloads.s2c_ammo_storage_contents.send(host, player, &pkt);
        }
    }

    fn on_c2s_craft(&self, host: &mut dyn ServerHost, player: PlayerRef, msg: ClientMessageCraft) {
        if let Ok(id) = ResourceId::parse(&msg.recipe_id) {
            self.craft(host, player, &id);
        }
    }

    fn on_server_sync_base_timestamp(&self, _host: &mut dyn ServerHost, player: PlayerRef) {
        if let Ok(mut m) = self.shooters.lock() {
            m.entry(player).or_default().base_timestamp = now_millis();
        }
    }

    fn on_client_sync_base_timestamp(&self, host: &mut dyn ClientHost) {
        if let Ok(mut local) = self.local.lock() {
            local.base_ms = now_millis();
        }
        if let Some(net) = self.payloads.get() {
            let _ = net.bidi_sync_base_timestamp.0.send(host, &SyncBaseTimestamp { timestamp_ms: 0 });
        }
    }

    fn on_s2c_gun_hurt(&self, host: &mut dyn ClientHost, msg: ServerMessageGunHurt) {
        if let Ok(mut hud) = self.hud_feedback.lock() {
            hud.hit_marker.record_hit(now_millis(), msg.is_headshot, false);
        }
        let store = self.store.load_full();
        if let Ok(mut cr) = self.client_render.lock() {
            let cr = &mut *cr;
            let disp = ResourceId::parse(&msg.gun_id)
                .ok()
                .and_then(|gid| cr.assets.resolve_gun_display(&store, &gid).cloned());
            let key = if msg.is_headshot {
                "head_hit"
            } else {
                "flesh_hit"
            };
            cr.sound.play_gun_sound(
                Some(host),
                &mut cr.assets,
                disp.as_deref(),
                key,
                1.0,
                1.0,
                false,
            );
        }
    }

    fn on_s2c_gun_kill(&self, host: &mut dyn ClientHost, msg: ServerMessageGunKill) {
        let now = now_millis();
        let streak_ms =
            (crate::config::KILL_AMOUNT_DURATION_SECOND.get().max(0.0) as f64 * 1000.0).round()
                as i64;
        if let Ok(mut hud) = self.hud_feedback.lock() {
            hud.hit_marker.record_hit(now, msg.is_headshot, true);
            hud.kill_streak.record_kill(now, streak_ms);
        }
        let store = self.store.load_full();
        if let Ok(mut cr) = self.client_render.lock() {
            let cr = &mut *cr;
            let disp = ResourceId::parse(&msg.gun_id)
                .ok()
                .and_then(|gid| cr.assets.resolve_gun_display(&store, &gid).cloned());
            cr.sound.play_gun_sound(
                Some(host),
                &mut cr.assets,
                disp.as_deref(),
                "kill",
                1.0,
                1.0,
                false,
            );
        }
    }

    fn on_s2c_bullet_hit_block(&self, host: &mut dyn ClientHost, msg: ServerMessageBulletHitBlock) {
        let store = self.store.load_full();
        if let Ok(mut cr) = self.client_render.lock() {
            crate::client_render::hits::show(host, &mut cr, &store, &msg);
        }
    }

    fn on_s2c_bullets(&self, host: &mut dyn ClientHost, msg: ServerMessageBullets) {
        let store = self.store.load_full();
        let (Ok(gun_id), Ok(ammo_id)) = (ResourceId::parse(&msg.gun_id), ResourceId::parse(&msg.ammo_id)) else {
            return;
        };
        let Ok(mut cr) = self.client_render.lock() else { return };
        let gun = cr.assets.resolve_gun_display(&store, &gun_id).cloned();
        let ammo = store
            .ammo_index
            .get(&ammo_id)
            .and_then(|i| cr.assets.ammo_displays.get(&i.display))
            .cloned();
        if !cr.flights.bodies.contains_key(&ammo_id) {
            let body = ammo.as_ref().and_then(|a| crate::client_render::hits::body_of(&mut cr, a));
            cr.flights.bodies.insert(ammo_id.clone(), body.map(Arc::new));
        }
        let rgb = crate::client_render::hits::tracer_colour(gun.as_deref(), ammo.as_ref());
        let me = host.local_player().map(|p| p.entity());
        let own = me.is_some_and(|e| e.id() as i32 == msg.shooter)
            && host.camera_type() == mod_api::CameraType::FirstPerson;
        // The barrel as the last frame drew it, turned from the view into the world.
        let [x, y, z] = cr.last_muzzle_view.unwrap_or([0.22, -0.14, -0.7]).map(f64::from);
        let rot = me.and_then(|e| e.rotation(host)).unwrap_or([0.0; 2]).map(|v| f64::from(v).to_radians());
        let ((sy, cy), (sp, cp)) = (rot[0].sin_cos(), rot[1].sin_cos());
        let ahead = [-sy * cp, -sp, cy * cp];
        let right = [-cy, 0.0, -sy];
        let up = [-sy * sp, cp, cy * sp];
        let muzzle = std::array::from_fn(|i| right[i] * x + up[i] * y - ahead[i] * z);
        let body = cr.flights.bodies[&ammo_id].clone();
        cr.flights.fired(&msg, rgb.unwrap_or(0xFF_FFFF), own, muzzle, body.as_ref());
    }

    fn on_s2c_bullet_end(&self, _host: &mut dyn ClientHost, msg: ServerMessageBulletEnd) {
        if let Ok(mut cr) = self.client_render.lock() {
            cr.flights.ended(msg.bullet_id, [msg.x, msg.y, msg.z]);
        }
    }

    fn on_s2c_sound(&self, host: &mut dyn ClientHost, msg: ServerMessageSound) {
        if let Ok(id) = ResourceId::parse(&msg.gun_id) {
            let of = (msg.volume, msg.pitch, msg.distance);
            self.play_sound(host, msg.entity_id, &id, &msg.sound_name, of);
        }
    }

    fn on_s2c_gun_state(&self, _host: &mut dyn ClientHost, msg: ServerMessageGunState) {
        let told = Told {
            shoot_ms: msg.shoot_ms.into(),
            draw_ms: msg.draw_ms.into(),
            melee_ms: msg.melee_ms.into(),
            bolting: msg.bolting,
            reload: ReloadState::from_code(msg.reload_state),
            aiming: msg.aiming,
            sprint_s: msg.sprint_s,
            heard: msg.heard as u32,
        };
        if let Ok(mut local) = self.local.lock() {
            local.told = told;
        }
        if let Ok(mut cr) = self.client_render.lock() {
            cr.anim_fsm.told_reload_state = Some(msg.reload_state.into());
        }
    }

    fn on_s2c_ammo_storage_contents(
        &self,
        _host: &mut dyn ClientHost,
        msg: crate::network::sync_packets::ServerMessageAmmoStorageContents,
    ) {
        let contents = crate::storage::Contents::from_sync_packet(&msg);
        crate::client_render::storage_screen::apply_synced_contents([msg.x, msg.y, msg.z], contents);
    }

    fn on_s2c_gun_unload(
        &self,
        host: &mut dyn ClientHost,
        msg: crate::network::sync_packets::ServerMessageGunUnload,
    ) {
        let store = self.store.load_full();
        if let Ok(mut cr) = self.client_render.lock() {
            let cr = &mut *cr;
            cr.sound.stop_interruptible(Some(host));
            let disp = ResourceId::parse(&msg.gun_id)
                .ok()
                .and_then(|gid| cr.assets.resolve_gun_display(&store, &gid).cloned());
            cr.sound.play_gun_sound(
                Some(host),
                &mut cr.assets,
                disp.as_deref(),
                "unload",
                0.8,
                1.0,
                false,
            );
        }
    }

    fn on_s2c_level_up(
        &self,
        host: &mut dyn ClientHost,
        msg: crate::network::sync_packets::ServerMessageLevelUp,
    ) {
        log::info!("[TaCZ] Weapon Level Up! entity={} level={}", msg.entity_id, msg.level);
        if let Ok(mut cr) = self.client_render.lock() {
            let store = self.store.load_full();
            let cr = &mut *cr;
            let disp = cr
                .last_held_gun
                .as_ref()
                .and_then(|gid| cr.assets.resolve_gun_display(&store, gid).cloned());
            cr.sound.play_gun_sound(
                Some(host),
                &mut cr.assets,
                disp.as_deref(),
                "fire_select",
                0.9,
                1.25,
                false,
            );
        }
    }

    fn on_s2c_swap_item(
        &self,
        host: &mut dyn ClientHost,
        _msg: crate::network::sync_packets::ServerMessageSwapItem,
    ) {
        if let Ok(mut cr) = self.client_render.lock() {
            cr.sound.stop_interruptible(Some(host));
            cr.anim_fsm.trigger_draw();
        }
    }

    fn on_s2c_update_entity_data(
        &self,
        _host: &mut dyn ClientHost,
        msg: crate::network::sync_packets::ServerMessageUpdateEntityData,
    ) {
        if let Ok(mut map) = self.remote_entity_data.lock() {
            map.insert(
                msg.entity_id,
                RemoteEntityData {
                    aiming: msg.aiming,
                    aiming_progress: msg.aiming_progress,
                    reload_state: msg.reload_state,
                    bolting: msg.bolting,
                    crawling: msg.crawling,
                    stance: Stance::from_bits(msg.stance),
                },
            );
        }
    }

    fn on_s2c_gunpack_part(&self, msg: crate::network::sync_packets::GunPackSyncPart) {
        self.take_pack_part(msg.into());
    }

    fn on_s2c_player_action(
        &self,
        _host: &mut dyn ClientHost,
        msg: crate::network::sync_packets::ServerMessagePlayerAction,
    ) {
        let now = now_millis();
        if let Some(action) = Action::from_code(msg.action)
            && let Ok(mut all) = self.player_actions.lock()
        {
            // No clip is longer; nobody may be there to show them.
            all.retain(|(_, _, at)| now - at < 4_000);
            all.push((msg.entity_id, action, now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creative_ammo_depletes_magazine_with_default_config_but_keeps_infinite_reserve() {
        assert!(crate::config::CREATIVE_CONSUMES_AMMO.get());
        assert!(!should_top_up_magazine(true, true));
        assert!(should_top_up_magazine(true, false));
        assert!(!should_top_up_magazine(false, false));
        assert!(has_infinite_reserve(true));
        assert!(!has_infinite_reserve(false));
    }
}
