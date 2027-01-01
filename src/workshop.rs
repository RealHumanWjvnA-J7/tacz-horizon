//! Server side of the refit screen, the gun smith table and the unload key.

use mod_api::{Hand, Identifier, ItemKey, ItemStack, PlayerRef, ServerHost};

use crate::gun_fsm::item_state::{
    AttachmentStack, GunItemState, read_attachment_from_stack, write_ammo_id_to_stack,
    write_attachment_to_stack,
};
use crate::gun_fsm::reload_bolt::effective_max_ammo;
use crate::gunpack::{ResourceId, adapters};
use crate::gunpack::item_data::AttachmentType;
use crate::gunpack::recipes::{GunSmithTableRecipe, IngredientSpec};
use crate::gunpack::store::GunPackStore;
use crate::runtime::TaczRuntime;

pub const ATTACHMENT_TYPES: [AttachmentType; 6] = [
    AttachmentType::Scope,
    AttachmentType::Muzzle,
    AttachmentType::Stock,
    AttachmentType::Grip,
    AttachmentType::Laser,
    AttachmentType::ExtendedMag,
];

pub fn type_from_index(i: u8) -> Option<AttachmentType> {
    ATTACHMENT_TYPES.iter().copied().find(|t| *t as u8 == i)
}

/// Whether `attachment` of `kind` goes on a gun of this kind as it comes, with no adapter chosen.
pub fn fits(store: &GunPackStore, gun: &ResourceId, attachment: &ResourceId, kind: AttachmentType) -> bool {
    adapters::fits(store, gun, &Default::default(), attachment, kind)
}

/// The recipes use Forge's common tags, which vanilla does not define: these are their vanilla members.
fn vanilla_members(tag: &str) -> &'static [&'static str] {
    match tag {
        "dusts/glowstone" => &["minecraft:glowstone_dust"],
        "dusts/redstone" => &["minecraft:redstone"],
        "gems/amethyst" => &["minecraft:amethyst_shard"],
        "gems/diamond" => &["minecraft:diamond"],
        "gems/lapis" => &["minecraft:lapis_lazuli"],
        "gems/quartz" => &["minecraft:quartz"],
        "glass" => &["minecraft:glass", "minecraft:tinted_glass"],
        "gunpowder" => &["minecraft:gunpowder"],
        "ingots/copper" => &["minecraft:copper_ingot"],
        "ingots/gold" => &["minecraft:gold_ingot"],
        "ingots/iron" => &["minecraft:iron_ingot"],
        "ingots/netherite" => &["minecraft:netherite_ingot"],
        "leather" => &["minecraft:leather"],
        "nuggets/iron" => &["minecraft:iron_nugget"],
        "rods/blaze" => &["minecraft:blaze_rod"],
        "rods/wooden" => &["minecraft:stick"],
        _ => &[],
    }
}

const COMMON_TAGS: [&str; 16] = [
    "dusts/glowstone", "dusts/redstone", "gems/amethyst", "gems/diamond",
    "gems/lapis", "gems/quartz", "glass", "gunpowder", "ingots/copper",
    "ingots/gold", "ingots/iron", "ingots/netherite", "leather",
    "nuggets/iron", "rods/blaze", "rods/wooden",
];

/// `(common tag, item)`; item keys can only be asked for during registration.
static VANILLA_KEYS: std::sync::OnceLock<Vec<(&'static str, ItemKey)>> = std::sync::OnceLock::new();

pub fn register_materials(r: &mut dyn mod_api::Registrar) {
    let keys = COMMON_TAGS
        .iter()
        .flat_map(|tag| vanilla_members(tag).iter().map(move |name| (*tag, *name)))
        .map(|(tag, name)| (tag, r.item_key(name)))
        .collect();
    let _ = VANILLA_KEYS.set(keys);
}

/// One item of the ingredient to picture, a different one each `turn`.
pub fn representative_item(host: &dyn mod_api::Host, spec: &IngredientSpec, turn: usize) -> Option<ItemKey> {
    match spec {
        IngredientSpec::Item { item } => host.item_key(&Identifier::parse(item).ok()?),
        IngredientSpec::Tag { tag } => {
            let path = tag.split_once(':')?.1;
            let known: Vec<ItemKey> = VANILLA_KEYS
                .get()
                .map(|keys| keys.iter().filter(|(t, _)| *t == path).map(|(_, k)| *k).collect())
                .unwrap_or_default();
            if let Some(key) = known.get(turn % known.len().max(1)) {
                return Some(*key);
            }
            // A vanilla tag such as `minecraft:logs`.
            let name = match path {
                "logs" => "minecraft:oak_log",
                "planks" => "minecraft:oak_planks",
                "wool" => "minecraft:white_wool",
                other => return host.item_key(&Identifier::parse(&format!("minecraft:{other}")).ok()?),
            };
            host.item_key(&Identifier::parse(name).ok()?)
        }
        IngredientSpec::Raw(_) => None,
    }
}

pub fn ingredient_matches(host: &dyn mod_api::Host, item: ItemKey, spec: &IngredientSpec) -> bool {
    match spec {
        IngredientSpec::Tag { tag } => {
            VANILLA_KEYS
                .get()
                .is_some_and(|keys| keys.iter().any(|(t, key)| tag.split_once(':').is_some_and(|(_, path)| path == *t) && *key == item))
                || Identifier::parse(tag)
                    .ok()
                    .and_then(|id| host.tags().key(&id))
                    .and_then(|key| host.tags().is_in_tag(item, key))
                    .unwrap_or(false)
        }
        IngredientSpec::Item { item: name } => Identifier::parse(name).ok().and_then(|id| host.item_key(&id)) == Some(item),
        IngredientSpec::Raw(_) => false,
    }
}

/// The recipe's workbench tab, as TaCZ's `GunSmithTableResult.getGroup`.
pub fn group_of(store: &GunPackStore, recipe: &GunSmithTableRecipe) -> String {
    let result = &recipe.result;
    let group = result.group.clone().or_else(|| {
        let id = result.id.as_ref()?;
        match result.result_type.as_str() {
            "gun" => store.guns_index.get(id).map(|i| i.gun_type.to_ascii_lowercase()),
            "attachment" => store
                .attachments_index
                .get(id)
                .and_then(|i| serde_json::to_value(i.attachment_type).ok()?.as_str().map(str::to_owned)),
            "ammo" => Some("ammo".into()),
            _ => None,
        }
    });
    match group {
        Some(g) if g.contains(':') => g,
        Some(g) => format!("tacz:{g}"),
        None => "tacz:misc".into(),
    }
}

/// Plain data as the game's own.
fn json_to_tag(v: &serde_json::Value) -> Option<mod_api::Tag> {
    use mod_api::Tag;
    Some(match v {
        serde_json::Value::Null => return None,
        serde_json::Value::Bool(b) => Tag::Byte((*b).into()),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => i32::try_from(i).map_or(Tag::Long(i), Tag::Int),
            None => Tag::Double(n.as_f64()?.to_bits()),
        },
        serde_json::Value::String(s) => Tag::String(s.as_str().into()),
        serde_json::Value::Array(a) => Tag::List(a.iter().filter_map(json_to_tag).collect()),
        serde_json::Value::Object(o) => {
            Tag::Compound(o.iter().filter_map(|(k, v)| Some((k.as_str().into(), json_to_tag(v)?))).collect())
        }
    })
}

/// Whether a workbench makes a recipe (`GunSmithTableMenu.getRecipe`): its filter lets it through and
/// it has a tab for it. The gun smith table makes everything while its limit is off.
pub fn offers(store: &GunPackStore, block: &str, recipe_id: &ResourceId, recipe: &GunSmithTableRecipe) -> bool {
    if block == crate::workbench::BENCHES[0].0 && !crate::config::DEFAULT_TABLE_LIMIT.get() {
        return true;
    }
    let Some(data) = ResourceId::parse(block).ok().and_then(|id| {
        store.blocks_data.get(&store.blocks_index.get(&id).map_or_else(|| id.clone(), |i| i.data.clone()))
    }) else {
        return false;
    };
    let filter = data.filter.as_ref().and_then(|f| store.compile_recipe_filter(f).ok().flatten());
    let group = group_of(store, recipe);
    filter.is_none_or(|f| f.is_allowed(recipe_id)) && data.tabs.iter().any(|t| t.id.to_string() == group)
}
/// The workbenches within a player's reach.
fn benches_near(host: &dyn ServerHost, player: PlayerRef) -> Vec<String> {
    let mut out = Vec::new();
    let (Some(level), Some(at)) = (player.entity().level(host), player.entity().position(host)) else { return out };
    let at = at.map(|v| v.floor() as i32);
    for n in 0..13_i32.pow(3) {
        let pos = [at[0] + n % 13 - 6, at[1] + n / 13 % 13 - 6, at[2] + n / 169 - 6];
        if let Some(name) = level.block_state(host, pos).and_then(|s| crate::interact::block_name(host, s))
            && crate::workbench::BENCHES.iter().any(|b| b.0 == name)
            && !out.contains(&name)
        {
            out.push(name);
        }
    }
    out
}

impl TaczRuntime {
    fn give_attachment(&self, host: &mut dyn ServerHost, player: PlayerRef, what: &AttachmentStack) {
        if let Some(key) = self.attachment_key.get().copied()
            && let Some(mut stack) = ItemStack::new(key, 1)
        {
            write_attachment_to_stack(Some(host), &mut stack, what);
            let _ = player.give_stack(host, stack);
        }
    }

    pub(crate) fn give_ammo(&self, host: &mut dyn ServerHost, player: PlayerRef, ammo: &ResourceId, mut count: u32) {
        let Some(key) = self.ammo_key.get().copied() else { return };
        let size = self
            .store
            .load_full()
            .ammo_index
            .get(ammo)
            .map_or(64, |i| i.stack_size.clamp(1, 64));
        while count > 0 {
            let n = count.min(size);
            let Some(mut stack) = ItemStack::new(key, n) else { return };
            write_ammo_id_to_stack(Some(host), &mut stack, ammo);
            let _ = player.give_stack(host, stack);
            count -= n;
        }
    }

    /// Writes the changed gun back, returning rounds that no longer fit its magazine.
    fn store_gun(&self, host: &mut dyn ServerHost, player: PlayerRef, mut stack: ItemStack, mut item: GunItemState) {
        let store = self.store.load_full();
        let Some(data) = store.get_gun_data(&item.gun_id) else { return };
        let max = effective_max_ammo(data, &item, Some(&store));
        if item.ammo_count > max {
            let extra = item.ammo_count - max;
            item.ammo_count = max;
            if !self.ammo_is_free(host, player) {
                self.give_ammo(host, player, &data.ammo, extra);
            }
        }
        item.write_to_stack(Some(host), &mut stack, max);
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, Hand::Main, Some(stack));
        }
    }

    fn held_state(&self, host: &dyn ServerHost, player: PlayerRef) -> Option<(ItemStack, GunItemState)> {
        let stack = self.held_gun(host, player)?;
        let item = GunItemState::read_from_stack(&stack)?;
        Some((stack, item))
    }

    /// Installs an attachment from inventory `slot`, or (creative, `virtual_id`) out of nothing.
    pub fn refit(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        kind: AttachmentType,
        slot: Option<u32>,
        virtual_id: Option<ResourceId>,
    ) {
        let Some((stack, mut item)) = self.held_state(host, player) else { return };
        if item.attachment_lock {
            return;
        }
        let store = self.store.load_full();
        let (new, source) = if let Some(id) = virtual_id {
            // Only what the gun itself comes with needs no item.
            let own = store.get_gun_data(&item.gun_id).and_then(|g| g.builtin_attachments.get(&kind));
            if !own.is_some_and(|b| b.contains(&id)) {
                return;
            }
            let mut new = AttachmentStack::new(id);
            new.is_virtual = true;
            (new, None)
        } else {
            let attachment_key = self.attachment_key.get().copied();
            // `slot` counts the non-empty stacks of the main inventory, as the client sees them.
            let found = player
                .inventory_slots(host)
                .unwrap_or_default()
                .into_iter()
                .filter(|(s, _)| *s < 36)
                .nth(slot.map_or(usize::MAX, |n| n as usize))
                .filter(|(_, st)| Some(st.item()) == attachment_key);
            let Some((slot, st)) = found else { return };
            let Some(new) = read_attachment_from_stack(&st) else { return };
            (new, Some((slot, st)))
        };
        if !adapters::fits(&store, &item.gun_id, &item.slot_adapters, &new.attachment_id, kind) {
            return;
        }
        let from_item = source.is_some();
        if let Some((slot, st)) = source {
            let rest = st.shrink(1);
            let _ = player.set_inventory_slot(host, slot, rest);
        }
        if let Some(old) = item.attachments.insert(kind, new)
            && !old.is_virtual
        {
            self.give_attachment(host, player, &old);
        }
        if kind == AttachmentType::ExtendedMag && from_item {
            self.drop_all_ammo(host, player, &store, &mut item);
        }
        self.store_gun(host, player, stack, item);
        crate::advancements::refit(host, player);
    }

    pub fn remove_attachment(&self, host: &mut dyn ServerHost, player: PlayerRef, kind: AttachmentType) {
        let Some((stack, mut item)) = self.held_state(host, player) else { return };
        if item.attachment_lock {
            return;
        }
        let Some(old) = item.attachments.remove(&kind) else { return };
        if !old.is_virtual {
            self.give_attachment(host, player, &old);
        }
        if kind == AttachmentType::ExtendedMag {
            let store = self.store.load_full();
            self.drop_all_ammo(host, player, &store, &mut item);
        }
        self.store_gun(host, player, stack, item);
    }

    /// Another magazine starts out empty: the rounds of the last go back to the player
    /// (`AbstractGunItem.dropAllAmmo`).
    fn drop_all_ammo(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        store: &GunPackStore,
        item: &mut GunItemState,
    ) {
        let Some(gun) = store.get_gun_data(&item.gun_id) else { return };
        if gun.reload.fed_from_inventory() || item.ammo_count == 0 {
            return;
        }
        let fuel = gun.reload.reload_type == crate::gunpack::gun_data::ReloadType::Fuel;
        let rounds = std::mem::take(&mut item.ammo_count);
        if item.uses_dummy_ammo() {
            if !fuel {
                item.add_dummy_ammo(i64::from(rounds));
            }
        } else if self.is_creative(host, player) {
            item.ammo_count = effective_max_ammo(gun, item, Some(store));
        } else if !fuel {
            self.give_ammo(host, player, &gun.ammo, rounds);
        }
    }

    /// Empties the magazine (and chamber for closed-bolt / manual-action guns) matching
    /// `LivingEntityUnload.java:23-49` and `GunAmmoUnloadHelper.java:24-84`.
    pub fn unload_ammo(&self, host: &mut dyn ServerHost, player: PlayerRef) {
        let Some((stack, mut item)) = self.held_state(host, player) else { return };
        let store = self.store.load_full();
        let Some(data) = store.get_gun_data(&item.gun_id) else { return };
        let entity = player.entity();
        let is_alive = host
            .living(entity)
            .and_then(|l| l.health(host))
            .is_none_or(|hp| hp > 0.0);
        let is_spectator = player.is_spectator(host).unwrap_or(false);
        let is_sprinting = entity.is_sprinting(host).unwrap_or(false);
        let now_ms = crate::runtime::now_millis();
        let rpm = crate::gun_fsm::attachment_cache::AttachmentCacheProperty::recompute(data, &item, &store).rpm;
        let by_script = self.script_unloads(&store, data);
        let allowed = self.shooters.lock().ok().is_some_and(|shooters| {
            let state = shooters.get(&player).cloned().unwrap_or_default();
            can_unload_ammo(
                now_ms, rpm, Some(&store), is_alive, is_spectator, is_sprinting, data, &item, &state, by_script,
            )
        });
        if !allowed {
            return;
        }
        if by_script {
            self.with_turn(host, player, |turn, item, state| ((), turn.unload(item, state)));
            self.tell_unloaded(host, player, &item);
            return;
        }
        let need_check_ammo = !self.is_creative(host, player);
        let outcome = unload_gun_item(data, &mut item, need_check_ammo, true, -1);
        match outcome {
            UnloadOutcome::Empty => return,
            UnloadOutcome::Discarded(_) | UnloadOutcome::RefundedDummy(_) => {}
            UnloadOutcome::RefundInventory { ammo_id, count } => {
                self.give_ammo(host, player, &ammo_id, count);
            }
        }
        self.store_gun(host, player, stack, item.clone());
        self.tell_unloaded(host, player, &item);
    }

    fn tell_unloaded(&self, host: &mut dyn ServerHost, player: PlayerRef, item: &GunItemState) {
        if let Some(net) = self.payloads.get() {
            let _ = net.s2c_gun_unload.send(
                host,
                player,
                &crate::network::sync_packets::ServerMessageGunUnload {
                    entity_id: player.entity().id() as i32,
                    gun_id: item.gun_id.to_string(),
                },
            );
        }
    }

    /// Takes the recipe's materials and hands over the result; creative players pay nothing.
    pub fn craft(&self, host: &mut dyn ServerHost, player: PlayerRef, recipe: &ResourceId) {
        let store = self.store.load_full();
        let id = recipe;
        let Some(recipe) = store.recipes.get(id) else { return };
        if !benches_near(host, player).iter().any(|b| offers(&store, b, id, recipe)) {
            return;
        }
        let Some(id) = recipe.result.id.clone() else { return };
        if player.has_infinite_materials(host) != Some(true) && !self.take_materials(host, player, recipe) {
            return;
        }
        match recipe.result.result_type.as_str() {
            "gun" => {
                let Some(id) = store.normalize_gun_id(&id) else { return };
                if let Some(key) = self.gun_key.get().copied()
                    && let Some(gun) = store.get_gun_data(&id)
                    && let Some(mut stack) = ItemStack::new(key, 1)
                {
                    let new = crafted_gun(id, gun, &recipe.result);
                    new.write_to_stack(Some(host), &mut stack, effective_max_ammo(gun, &new, Some(&store)));
                    let _ = player.give_stack(host, stack);
                }
            }
            "ammo" => self.give_ammo(host, player, &id, recipe.result.count),
            "attachment" => self.give_attachment(host, player, &AttachmentStack::new(id)),
            _ => {
                let key = mod_api::Identifier::parse(&id.to_string()).ok().and_then(|i| host.item_key(&i));
                let Some(key) = key else { return };
                let most = host.max_stack_size(key).unwrap_or(64).clamp(1, 99);
                let mut left = recipe.result.count;
                while left > 0 {
                    let n = left.min(most);
                    left -= n;
                    let Some(mut stack) = ItemStack::new(key, n) else { return };
                    if let Some(components) = recipe.result.item.as_ref().map(|i| &i["components"])
                        && let Some(mod_api::Tag::Compound(c)) = json_to_tag(components)
                    {
                        let _ = stack.apply_components(&c);
                    }
                    let _ = player.give_stack(host, stack);
                }
            }
        }
    }

    /// Removes the materials only when all of them are there.
    fn take_materials(&self, host: &mut dyn ServerHost, player: PlayerRef, recipe: &GunSmithTableRecipe) -> bool {
        let slots = player.inventory_slots(host).unwrap_or_default();
        let mut used: Vec<u32> = vec![0; slots.len()];
        for material in &recipe.materials {
            let mut need = material.count;
            for (i, (_, stack)) in slots.iter().enumerate() {
                if need == 0 {
                    break;
                }
                let left = stack.count() - used[i];
                if left == 0 || !ingredient_matches(host, stack.item(), &material.item) {
                    continue;
                }
                let n = need.min(left);
                need -= n;
                used[i] += n;
            }
            if need > 0 {
                return false;
            }
        }
        for ((slot, stack), n) in slots.into_iter().zip(used) {
            if n > 0 {
                let rest = stack.shrink(n);
                let _ = player.set_inventory_slot(host, slot, rest);
            }
        }
        true
    }
}

/// A gun fresh from the workbench: with the rounds and attachments its recipe names, none loaded
/// into the barrel (`RawGunTableResult.getGunStack`).
pub fn crafted_gun(
    id: ResourceId,
    gun: &crate::gunpack::gun_data::GunData,
    made: &crate::gunpack::recipes::GunSmithTableResult,
) -> GunItemState {
    let mut new = GunItemState::new_for_gun(id, gun);
    new.ammo_count = made.ammo_count;
    new.has_bullet_in_barrel = false;
    for (&slot, a) in &made.attachments {
        new.attachments.insert(slot, AttachmentStack::new(a.clone()));
    }
    new
}

/// Puts a riser or other adapter in a slot, or takes it out with an empty name. What is in the slot
/// has to fit it afterwards (`ClientMessageSetSlotAdapter`).
pub fn choose_adapter(
    store: &GunPackStore,
    gun: &crate::gunpack::gun_data::GunData,
    item: &mut GunItemState,
    slot: AttachmentType,
    name: &str,
) -> bool {
    if item.attachment_lock || !gun.allow_attachment_types.contains(&slot) {
        return false;
    }
    let on = item.attachments.get(&slot).map(|a| &a.attachment_id);
    if name.is_empty() {
        let may = on.is_none_or(|a| adapters::allows_direct(store, &item.gun_id, a));
        return may && item.slot_adapters.remove(&slot).is_some();
    }
    let found = adapters::adapters_for(store, &item.gun_id, slot)
        .into_iter()
        .find(|(id, a)| id.to_string() == name && on.is_none_or(|on| a.allows(store, on)))
        .map(|(id, _)| id.clone());
    match found {
        Some(id) => {
            item.slot_adapters.insert(slot, id);
            true
        }
        None => false,
    }
}

/// Outcome of unloading ammo from a gun via [`unload_gun_item`] (`GunAmmoUnloadHelper.java:24-84`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnloadOutcome {
    /// Neither magazine nor chamber held a round to unload.
    Empty,
    /// Rounds removed without refund (creative/no-check, infinite reload, or `ReloadType::Fuel`).
    Discarded(u32),
    /// Rounds returned to the gun's `dummy_ammo` pool.
    RefundedDummy(u32),
    /// Rounds to return to the player's inventory / ammo boxes.
    RefundInventory { ammo_id: ResourceId, count: u32 },
}

/// Server-side unload eligibility guards matching `LivingEntityUnload.java:23-49`.
#[allow(clippy::too_many_arguments)]
pub fn can_unload_ammo(
    now_ms: i64,
    rpm: u32,
    store: Option<&crate::gunpack::store::GunPackStore>,
    is_alive: bool,
    is_spectator: bool,
    is_sprinting: bool,
    gun_data: &crate::gunpack::gun_data::GunData,
    item: &GunItemState,
    state: &crate::gun_fsm::shooter_state::ShooterState,
    by_script: bool,
) -> bool {
    let can_unload = !gun_data.reload.infinite
        && gun_data.reload.reload_type != crate::gunpack::gun_data::ReloadType::Fuel
        && gun_data.reload.reload_type != crate::gunpack::gun_data::ReloadType::Inventory
        && (gun_data.script.is_none() || gun_data.allow_ammo_unload || by_script);
    if !is_alive
        || is_spectator
        || !can_unload
        || state.reload_state.is_reloading()
        || state.is_bolting
        || state.melee_prep_ticks >= 0
        || state.is_aiming
        || state.aiming_progress > 0.0
        || state.sprint_time_s > 0.0
        || is_sprinting
    {
        return false;
    }
    if crate::gun_fsm::shoot::get_draw_cooldown_ms(now_ms, gun_data, state) > 0
        || crate::gun_fsm::shoot::get_shoot_cooldown_ms_with_heat(now_ms, gun_data, rpm.max(1), item, state) > 0
        || crate::gun_fsm::aux_actions::get_melee_cooldown_ms(now_ms, gun_data, item, store, state) > 0
    {
        return false;
    }
    true
}

/// Removes up to `amount` (`-1` = all) rounds from the magazine and optionally unloads the
/// chambered round on non-open-bolt firearms (`GunAmmoUnloadHelper.java:24-84`).
pub fn unload_gun_item(
    gun_data: &crate::gunpack::gun_data::GunData,
    item: &mut GunItemState,
    need_check_ammo: bool,
    unload_barrel: bool,
    amount: i32,
) -> UnloadOutcome {
    if amount < -1 || gun_data.reload.fed_from_inventory() {
        return UnloadOutcome::Empty;
    }
    let mag = item.ammo_count;
    let take_mag = if amount == -1 {
        mag
    } else {
        mag.min(amount.max(0) as u32)
    };
    let take_barrel = unload_barrel
        && gun_data.bolt != crate::gunpack::gun_data::BoltType::OpenBolt
        && item.has_bullet_in_barrel;
    let total = take_mag + u32::from(take_barrel);
    if total == 0 {
        return UnloadOutcome::Empty;
    }
    if take_mag > 0 {
        item.ammo_count = mag - take_mag;
    }
    if take_barrel {
        item.has_bullet_in_barrel = false;
    }
    let should_refund = need_check_ammo
        && !gun_data.reload.infinite
        && gun_data.reload.reload_type != crate::gunpack::gun_data::ReloadType::Fuel;
    if !should_refund {
        return UnloadOutcome::Discarded(total);
    }
    if item.uses_dummy_ammo() {
        item.add_dummy_ammo(total as i64);
        return UnloadOutcome::RefundedDummy(total);
    }
    UnloadOutcome::RefundInventory {
        ammo_id: gun_data.ammo.clone(),
        count: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gunpack::adapters::{adapters_for, allows_direct};

    #[test]
    fn a_riser_takes_the_sights_it_is_made_for() {
        let Some(store) = crate::gunpack::store::real_packs() else { return };
        assert_eq!(store.slot_adapters_index.len(), 6);
        let (mut with, mut chosen_ones) = (0, 0);
        for gun_id in store.guns_index.keys() {
            let gun = store.get_gun_data(gun_id).unwrap();
            let risers = adapters_for(store, gun_id, AttachmentType::Scope);
            assert!(adapters_for(store, gun_id, AttachmentType::Muzzle).is_empty());
            let mut item = GunItemState::new_for_gun(gun_id.clone(), gun);
            assert!(!choose_adapter(store, gun, &mut item, AttachmentType::Scope, "tacz:no_such"));
            if risers.is_empty() || !gun.allow_attachment_types.contains(&AttachmentType::Scope) {
                continue;
            }
            with += 1;
            for (id, riser) in risers {
                item.attachments.clear();
                assert!(choose_adapter(store, gun, &mut item, AttachmentType::Scope, &id.to_string()));
                for (sight, index) in &store.attachments_index {
                    if index.attachment_type != AttachmentType::Scope {
                        continue;
                    }
                    let fits = adapters::fits(store, gun_id, &item.slot_adapters, sight, AttachmentType::Scope);
                    assert_eq!(fits, riser.allows(store, sight), "{gun_id} {id} {sight}");
                    if fits {
                        chosen_ones += 1;
                        let mut on = item.clone();
                        on.attachments.insert(AttachmentType::Scope, AttachmentStack::new(sight.clone()));
                        // A sight the gun doesn't take by itself keeps its riser.
                        let off = choose_adapter(store, gun, &mut on, AttachmentType::Scope, "");
                        assert_eq!(off, allows_direct(store, gun_id, sight), "{gun_id} {sight}");
                    }
                }
                item.attachment_lock = true;
                assert!(!choose_adapter(store, gun, &mut item, AttachmentType::Scope, ""));
                item.attachment_lock = false;
                assert!(choose_adapter(store, gun, &mut item, AttachmentType::Scope, ""));
                assert!(item.slot_adapters.is_empty());
            }
        }
        assert!(with > 20 && chosen_ones > 100, "{with} guns, {chosen_ones} sights");
    }

    #[test]
    fn what_comes_with_a_gun_goes_on_it() {
        let Some(store) = crate::gunpack::store::real_packs() else { return };
        let (mut offered, mut new) = (0, 0);
        for gun_id in store.guns_index.keys() {
            let gun = store.get_gun_data(gun_id).unwrap();
            for (&slot, own) in &gun.builtin_attachments {
                for a in own.offered() {
                    assert!(fits(store, gun_id, a, slot), "{gun_id} has no place for its own {a}");
                    offered += 1;
                }
                let on = GunItemState::new_for_gun(gun_id.clone(), gun);
                let first = on.attachments.get(&slot).map(|a| &a.attachment_id);
                assert_eq!(first, own.default_attachment.as_ref());
                new += usize::from(first.is_some());
            }
        }
        assert!(offered > 30, "{offered} offered, {new} on new guns");
    }

    #[test]
    fn a_crafted_gun_is_empty_and_has_what_its_recipe_names() {
        let Some(store) = crate::gunpack::store::real_packs() else { return };
        let mut named = 0;
        for recipe in store.recipes.values().filter(|r| r.result.result_type == "gun") {
            let id = store.normalize_gun_id(recipe.result.id.as_ref().unwrap()).unwrap();
            let gun = store.get_gun_data(&id).unwrap();
            let new = crafted_gun(id.clone(), gun, &recipe.result);
            assert_eq!((new.ammo_count, new.has_bullet_in_barrel), (0, false));
            for (slot, a) in &recipe.result.attachments {
                assert_eq!(new.attachments[slot].attachment_id, *a);
                assert!(!new.attachments[slot].is_virtual && fits(store, &id, a, *slot), "{id} {a}");
                named += 1;
            }
        }
        assert!(named >= 5, "{named}");
    }

    use crate::gun_fsm::shooter_state::{ReloadState, ShooterState};
    use crate::gunpack::jsonc::from_jsonc_str;

    fn closed_bolt_gun(reload_type: &str) -> crate::gunpack::gun_data::GunData {
        from_jsonc_str(&format!(
            r#"{{
                "ammo": "tacz:556x45",
                "ammo_amount": 30,
                "bolt": "closed_bolt",
                "rpm": 600,
                "bullet": {{ "damage": 8.0, "speed": 200 }},
                "reload": {{
                    "type": "{reload_type}",
                    "feed": {{ "empty": 1.0, "tactical": 0.8 }},
                    "cooldown": {{ "empty": 1.2, "tactical": 1.0 }}
                }},
                "melee": {{
                    "distance": 2.5,
                    "cooldown": 0.6,
                    "default": {{ "cooldown": 0.2 }}
                }},
                "fire_mode": ["semi"]
            }}"#
        ))
        .unwrap()
    }

    #[test]
    fn unload_guards_match_living_entity_unload() {
        let gun = closed_bolt_gun("magazine");
        let item = GunItemState::new_for_gun(ResourceId::parse("tacz:m4a1").unwrap(), &gun);
        let base = ShooterState::default();
        assert!(can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &base, false));
        // Dead, spectator, sprinting.
        assert!(!can_unload_ammo(5_000, 600, None, false, false, false, &gun, &item, &base, false));
        assert!(!can_unload_ammo(5_000, 600, None, true, true, false, &gun, &item, &base, false));
        assert!(!can_unload_ammo(5_000, 600, None, true, false, true, &gun, &item, &base, false));
        // Aiming / aiming_progress / sprint_time / reloading / bolting / melee prep.
        let mut st = base.clone();
        st.is_aiming = true;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.aiming_progress = 0.05;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.sprint_time_s = 0.05;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.reload_state = ReloadState::TacticalReloadFeeding;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.is_bolting = true;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.melee_prep_ticks = 0;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        // Shoot cooldown & melee cooldown.
        let mut st = base.clone();
        st.shoot_timestamp = 4_980;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        let mut st = base.clone();
        st.melee_timestamp = 4_500;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &gun, &item, &st, false));
        // Inventory-fed, fuel, infinite, and scripted guns without `allow_ammo_unload` cannot unload (`CommonGunIndex.java:157-164`).
        let inv_gun = closed_bolt_gun("inventory");
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &inv_gun, &item, &base, false));
        let fuel_gun = closed_bolt_gun("fuel");
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &fuel_gun, &item, &base, false));
        let mut inf_gun = gun.clone();
        inf_gun.reload.infinite = true;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &inf_gun, &item, &base, false));
        let mut scripted_gun = gun.clone();
        scripted_gun.script = Some(ResourceId::parse("tacz:custom_logic").unwrap());
        scripted_gun.allow_ammo_unload = false;
        assert!(!can_unload_ammo(5_000, 600, None, true, false, false, &scripted_gun, &item, &base, false));
        scripted_gun.allow_ammo_unload = true;
        assert!(can_unload_ammo(5_000, 600, None, true, false, false, &scripted_gun, &item, &base, false));
    }

    #[test]
    fn unload_handles_barrel_fuel_and_dummy_ammo() {
        // Closed bolt with chambered round only -> unloads 1.
        let gun = closed_bolt_gun("magazine");
        let mut item = GunItemState::new_for_gun(ResourceId::parse("tacz:m4a1").unwrap(), &gun);
        item.ammo_count = 0;
        item.has_bullet_in_barrel = true;
        assert_eq!(
            unload_gun_item(&gun, &mut item, true, true, -1),
            UnloadOutcome::RefundInventory {
                ammo_id: ResourceId::parse("tacz:556x45").unwrap(),
                count: 1,
            }
        );
        assert!(!item.has_bullet_in_barrel);

        // Open bolt ignores chambered flag.
        let mut open_gun = gun.clone();
        open_gun.bolt = crate::gunpack::gun_data::BoltType::OpenBolt;
        let mut open_item = GunItemState::new_for_gun(ResourceId::parse("tacz:uzi").unwrap(), &open_gun);
        open_item.ammo_count = 0;
        open_item.has_bullet_in_barrel = true;
        assert_eq!(unload_gun_item(&open_gun, &mut open_item, true, true, -1), UnloadOutcome::Empty);
        assert!(open_item.has_bullet_in_barrel);

        // Fuel discards instead of refunding.
        let fuel_gun = closed_bolt_gun("fuel");
        let mut fuel_item = GunItemState::new_for_gun(ResourceId::parse("tacz:flamer").unwrap(), &fuel_gun);
        fuel_item.ammo_count = 10;
        fuel_item.has_bullet_in_barrel = false;
        assert_eq!(unload_gun_item(&fuel_gun, &mut fuel_item, true, true, -1), UnloadOutcome::Discarded(10));
        assert_eq!(fuel_item.ammo_count, 0);

        // Dummy ammo refunds into dummy_ammo (even when dummy_ammo was drained to 0 with max_dummy_ammo > 0).
        let mut dummy_item = GunItemState::new_for_gun(ResourceId::parse("tacz:m4a1").unwrap(), &gun);
        dummy_item.ammo_count = 12;
        dummy_item.has_bullet_in_barrel = true;
        dummy_item.dummy_ammo = 0;
        dummy_item.max_dummy_ammo = 10;
        assert_eq!(
            unload_gun_item(&gun, &mut dummy_item, true, true, -1),
            UnloadOutcome::RefundedDummy(13)
        );
        assert_eq!(dummy_item.ammo_count, 0);
        assert!(!dummy_item.has_bullet_in_barrel);
        assert_eq!(dummy_item.dummy_ammo, 10); // capped at max_dummy_ammo
    }
}
