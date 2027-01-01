//! Command registration and client-to-server helper senders extracted from `lib.rs`.

use std::collections::BTreeMap;

use mod_api::{
    BlockUpdateFlags, ClientHost, Command, CommandArgumentValue, CommandSource, Flow, Hand, ItemStack,
    PayloadBytes, PayloadId, PlayerRef, RegisterCommandsEvent, RunModCommandEvent, ServerHost, Text, encode_payload,
};

use crate::{config, display};
use crate::gun_fsm::item_state::{GunItemState, convert_legacy_stack};
use crate::gunpack::store::GunPackStore;
use crate::network::sync_packets::{ClientMessageStorage, ID_C2S_STORAGE};
use crate::runtime::TaczRuntime;

pub(crate) fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::op("tacz download_default", 2));
    event.commands.push(Command::op("tacz reload", 2));
    event.commands.push(Command::op("tacz list_pack", 2));
    event.commands.push(Command::op("tacz attachment_lock <target:entities> <locked:boolean>", 2));
    event.commands.push(Command::op("tacz dummy <target:entities> <amount:integer>", 2));
    event.commands.push(Command::op("tacz hide_tooltip_part <target:entities> <mask:integer>", 2));
    event.commands.push(Command::op("tacz config [key:word] [state:boolean]", 2));
    event.commands.push(Command::op("tacz debug [enable:boolean]", 2));
    event.commands.push(Command::op("tacz convert", 2));
    event.commands.push(Command::op("tacz universal_convert [mode:word]", 2));
    event.commands.push(Command::op("tacz overwrite <enable:boolean>", 2));
    event.commands.push(Command::op("tacz debug pegboard <count:integer> <mode:word> [pos:block_pos]", 2));
}

fn source_player(source: &CommandSource) -> Option<PlayerRef> {
    match source {
        CommandSource::Player { player, .. } => Some(*player),
        _ => None,
    }
}

fn has_op_level_2(source: &CommandSource) -> bool {
    match source {
        CommandSource::Player { permission, .. } | CommandSource::Console { permission } => {
            permission.level() >= 2
        }
        _ => false,
    }
}

fn arg_bool(event: &RunModCommandEvent<'_>, name: &str) -> Option<bool> {
    match event.command.argument(name)? {
        CommandArgumentValue::Boolean(v) => Some(*v),
        _ => None,
    }
}

fn arg_int(event: &RunModCommandEvent<'_>, name: &str) -> Option<i32> {
    match event.command.argument(name)? {
        CommandArgumentValue::Integer(v) => Some(*v),
        _ => None,
    }
}

fn arg_word<'a>(event: &'a RunModCommandEvent<'_>, name: &str) -> Option<&'a str> {
    match event.command.argument(name)? {
        CommandArgumentValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn arg_pos(event: &RunModCommandEvent<'_>, name: &str) -> Option<[i32; 3]> {
    match event.command.argument(name)? {
        CommandArgumentValue::BlockPos(p) => Some(*p),
        _ => None,
    }
}

/// Formats a summary of loaded gunpacks grouped by namespace.
pub(crate) fn format_pack_list(store: &GunPackStore) -> String {
    if store.guns_index.is_empty()
        && store.ammo_index.is_empty()
        && store.attachments_index.is_empty()
    {
        return "[TaCZ] No gun packs are loaded.".to_owned();
    }
    let mut packs: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for id in store.guns_index.keys() {
        packs.entry(id.namespace().to_owned()).or_default().0 += 1;
    }
    for id in store.ammo_index.keys() {
        packs.entry(id.namespace().to_owned()).or_default().1 += 1;
    }
    for id in store.attachments_index.keys() {
        packs.entry(id.namespace().to_owned()).or_default().2 += 1;
    }
    let mut lines = Vec::with_capacity(packs.len() + 1);
    lines.push(format!("[TaCZ] Packs loaded: {} (recipes: {})", packs.len(), store.recipes.len()));
    for (ns, (guns, ammo, att)) in packs {
        lines.push(format!("  - {ns}: guns={guns}, ammo={ammo}, attachments={att}"));
    }
    lines.join("\n")
}

/// Formats debug diagnostic details for a [`GunItemState`].
pub(crate) fn format_gun_debug(state: &GunItemState, store: &GunPackStore) -> String {
    let max_ammo = store.get_gun_data(&state.gun_id).map(|g| g.ammo_amount).unwrap_or(0);
    let atts: Vec<String> = state
        .attachments
        .iter()
        .map(|(slot, a)| {
            let v = if a.is_virtual { "(virtual)" } else { "" };
            format!("{slot:?}={}{v}", a.attachment_id)
        })
        .collect();
    format!(
        "[TaCZ Debug] mode={} | gun={} | fire={:?} | ammo={}/{} (barrel={}) | dummy={}/{} | lock={} | hide_tooltip=0x{:X} | heat={:.1} (over={}) | exp={} | atts=[{}]",
        if config::DEBUG_MODE.get() { "ON" } else { "OFF" },
        state.gun_id,
        state.fire_mode,
        state.ammo_count,
        max_ammo,
        state.has_bullet_in_barrel,
        state.dummy_ammo,
        state.max_dummy_ammo,
        state.attachment_lock,
        state.hide_tooltip_part,
        state.heat_amount,
        state.overheated,
        state.level_exp,
        atts.join(", "),
    )
}

/// Changes the gun in each target's hand, and says how many there were.
fn change_guns(
    host: &mut dyn ServerHost,
    event: &RunModCommandEvent<'_>,
    what: &str,
    change: impl Fn(&mut GunItemState),
) -> String {
    let targets = match event.command.argument("target") {
        Some(CommandArgumentValue::Entities(all)) => all.clone(),
        _ => Vec::new(),
    };
    let mut count = 0;
    for target in targets {
        let Some(living) = host.living(target) else { continue };
        let Some(mut stack) = living.hand_item(host, Hand::Main) else { continue };
        let Some(mut gun) = GunItemState::read_from_stack(&stack) else { continue };
        change(&mut gun);
        gun.write_to_stack(Some(&*host), &mut stack, 0);
        let _ = living.set_hand_item(host, Hand::Main, Some(stack));
        count += 1;
    }
    match count {
        0 => "[TaCZ] None of them holds a gun.".to_owned(),
        1 => format!("[TaCZ] {what} on 1 gun."),
        n => format!("[TaCZ] {what} on {n} guns."),
    }
}

/// Guns to each board of the display wall, and the places they get.
const WALL_PLACES: [usize; 4] = [1, 3, 9, 11];
/// A wall of pegboards with `count` guns on it, to see how the game copes (`PegboardStressCommand`).
fn build_wall(runtime: &TaczRuntime, host: &mut dyn ServerHost, event: &RunModCommandEvent<'_>) -> String {
    let count = arg_int(event, "count").unwrap_or(0).clamp(0, 16_384) as usize;
    let same = arg_word(event, "mode") == Some("same");
    let store = runtime.store.load_full();
    let mut ids: Vec<_> = store.guns_index.iter().map(|(id, i)| (i.sort, id.clone())).collect();
    ids.sort();
    let guns: Vec<ItemStack> = ids
        .into_iter()
        .filter_map(|(_, id)| {
            let gun = store.get_gun_data(&id)?;
            let mut stack = ItemStack::new(*runtime.gun_key.get()?, 1)?;
            GunItemState::new_for_gun(id, gun).write_to_stack(Some(&*host), &mut stack, 0);
            Some(stack)
        })
        .collect();
    let Some(player) = source_player(event.source) else {
        return "[TaCZ] Only a player can use this command.".to_owned();
    };
    let Some(level) = player.entity().level(host) else { return String::new() };
    if guns.is_empty() || count == 0 {
        return "[TaCZ] There are no guns to hang up.".to_owned();
    }
    let boards = count.div_ceil(WALL_PLACES.len());
    let wide = boards.min(32);
    let yaw = player.entity().rotation(host).map_or(0.0, |r| r[0]);
    let ahead = ((yaw / 90.0).round() as i32).rem_euclid(4) as usize;
    let (forward, right) = (display::step(ahead), display::step(ahead + 1));
    let origin = arg_pos(event, "pos").unwrap_or_else(|| {
        let at = event.command.position.map(|v| v.floor() as i32);
        let back = (wide as i32 - 1) / 2;
        [0, 1, 2].map(|i| at[i] + forward[i] * 4 - right[i] * back + i32::from(i == 1))
    });
    let places: Vec<[i32; 3]> = (0..boards)
        .map(|n| {
            let (across, up) = ((n % wide) as i32, (n / wide) as i32);
            [0, 1, 2].map(|i| origin[i] + right[i] * across + if i == 1 { up } else { 0 })
        })
        .collect();
    let free = |host: &dyn ServerHost, at: [i32; 3]| {
        let name = level.block_state(host, at).and_then(|s| host.block_state_string(s));
        name.is_some_and(|n| n.ends_with("air"))
    };
    if let Some(at) = places.iter().find(|at| !free(host, **at)) {
        return format!("[TaCZ] There is no room for the wall: {} {} {} isn't free.", at[0], at[1], at[2]);
    }
    let facing = crate::workbench::FACINGS[(ahead + 2) % 4];
    let Some(state) =
        host.block_state_id(&format!("{}[dyed=false,facing={facing},shape=straight]", display::PEGBOARD))
    else {
        return String::new();
    };
    let mut hung = 0;
    for at in &places {
        let _ = level.set_block(host, *at, state, BlockUpdateFlags::CLIENTS);
        let here: Vec<(usize, ItemStack)> = WALL_PLACES
            .iter()
            .take(count - hung)
            .enumerate()
            .map(|(i, slot)| (*slot, guns[if same { 0 } else { (hung + i) % guns.len() }].clone()))
            .collect();
        if !display::fill(host, level, *at, &here) {
            return format!("[TaCZ] The game refused a board at {} {} {}; {hung} guns hang.", at[0], at[1], at[2]);
        }
        hung += here.len();
    }
    format!("[TaCZ] {hung} guns hang on {boards} boards.")
}

pub(crate) fn handle_mod_command(
    runtime: &TaczRuntime,
    host: &mut dyn ServerHost,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let words = &event.command.literals;
    if words.len() < 2 || words[0] != "tacz" {
        return Flow::Continue;
    }
    if words[1..] == ["debug", "pegboard"] {
        let msg = build_wall(runtime, host, event);
        let _ = host.commands().feedback(Text::literal(msg));
        return Flow::Cancel;
    }
    if words.len() != 2 {
        return Flow::Continue;
    }
    let tacz_dir = host.instance_dir().join("tacz");
    let msg = match event.command.literals[1].as_str() {
        "download_default" => {
            let store = runtime.store.load_full();
            if store.guns_index.is_empty() {
                let dir_clone = tacz_dir.clone();
                let started = crate::gunpack::installer::spawn_background_install(dir_clone, move |res| {
                    match res {
                        Ok(crate::gunpack::installer::InstallOutcome::AlreadyPresent) => {
                            log::info!("[tacz] Default gunpack already present.");
                        }
                        Ok(crate::gunpack::installer::InstallOutcome::Installed { files, source_label }) => {
                            log::info!("[tacz] Installed tacz_default_gun ({files} files) from {source_label}.");
                        }
                        Err(err) => {
                            log::warn!("[tacz] /tacz download_default failed: {err}");
                        }
                    }
                });
                if started {
                    format!(
                        "[TaCZ] Installing tacz_default_gun into '{}'. It loads by itself in a few seconds (to force it: /tacz reload and F3+T).",
                        tacz_dir.display(),
                    )
                } else {
                    "[TaCZ] The default gun pack is already being installed...".to_owned()
                }
            } else {
                format!(
                    "[TaCZ] Guns loaded: {} from '{}'.",
                    store.guns_index.len(),
                    tacz_dir.display(),
                )
            }
        }
        "reload" => {
            let guns = runtime.reload_gunpacks(&tacz_dir);
            let store = runtime.store.load_full();
            format!(
                "[TaCZ] Reloaded from '{}': guns={}, ammo={}, attachments={}, recipes={}.",
                tacz_dir.display(),
                guns,
                store.ammo_index.len(),
                store.attachments_index.len(),
                store.recipes.len(),
            )
        }
        "list_pack" => {
            let store = runtime.store.load_full();
            format_pack_list(&store)
        }
        "attachment_lock" => {
            let locked = arg_bool(event, "locked").unwrap_or(true);
            let what = if locked { "Attachments locked" } else { "Attachments unlocked" };
            change_guns(host, event, what, |gun| gun.attachment_lock = locked)
        }
        "dummy" => {
            let amount = arg_int(event, "amount").unwrap_or(0).max(0) as u32;
            change_guns(host, event, &format!("{amount} rounds of spare ammo set"), |gun| {
                gun.dummy_ammo = amount;
                gun.max_dummy_ammo = gun.max_dummy_ammo.max(amount);
            })
        }
        "hide_tooltip_part" => {
            let mask = arg_int(event, "mask").unwrap_or(0).max(0) as u32;
            change_guns(host, event, "Tooltip changed", |gun| gun.hide_tooltip_part = mask)
        }
        "config" => {
            let key = arg_word(event, "key");
            let state = arg_bool(event, "state");
            match (key, state) {
                (None, _) => {
                    let items: Vec<String> = config::list_flags()
                        .into_iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect();
                    format!("[TaCZ Config] {}", items.join(", "))
                }
                (Some(k), None) => match config::find_flag(k) {
                    Some(f) => format!("[TaCZ Config] {} = {}", f.key, f.get()),
                    None => format!("[TaCZ Config] Unknown key '{k}'."),
                },
                (Some(k), Some(v)) => match config::set_flag_by_key(k, v) {
                    Some(canonical) => format!(
                        "[TaCZ Config] {canonical} -> {}",
                        if v { "enabled" } else { "disabled" }
                    ),
                    None => format!("[TaCZ Config] Unknown key '{k}'."),
                },
            }
        }
        "debug" => {
            if let Some(enable) = arg_bool(event, "enable") {
                config::set_flag_by_key("debug_mode", enable);
            }
            let store = runtime.store.load_full();
            let held_diag = source_player(event.source)
                .and_then(|p| host.living(p.entity()))
                .and_then(|l| l.hand_item(host, Hand::Main))
                .and_then(|st| GunItemState::read_from_stack(&st))
                .map(|gs| format_gun_debug(&gs, &store));
            held_diag.unwrap_or_else(|| {
                format!(
                    "TacZ Debug Mode is Turn {}",
                    if config::DEBUG_MODE.get() { "On" } else { "Off" }
                )
            })
        }
        "convert" => {
            let Some(player) = source_player(event.source) else {
                return Flow::Cancel;
            };
            let Some(living) = host.living(player.entity()) else {
                return Flow::Cancel;
            };
            let Some(mut stack) = living.hand_item(host, Hand::Main) else {
                let _ = host.commands().feedback(Text::literal("[TaCZ] Your main hand is empty."));
                return Flow::Cancel;
            };
            match convert_legacy_stack(Some(&*host), &mut stack) {
                Some(desc) => {
                    let _ = living.set_hand_item(host, Hand::Main, Some(stack));
                    format!("[TaCZ] Converted: {desc}.")
                }
                None => "[TaCZ] This item is up to date, or isn't an old TaCZ item.".to_owned(),
            }
        }
        "universal_convert" => {
            let mode = arg_word(event, "mode").unwrap_or("convert");
            let check_only = mode.eq_ignore_ascii_case("check");
            let Some(player) = source_player(event.source) else {
                let _ = host.commands().feedback(Text::literal("[TaCZ] Only a player can use this command."));
                return Flow::Cancel;
            };
            let slots = player.inventory_slots(host).unwrap_or_default();
            let mut converted = 0usize;
            for (slot, mut stack) in slots {
                if let Some(_desc) = convert_legacy_stack(Some(&*host), &mut stack) {
                    converted += 1;
                    if !check_only {
                        let _ = player.set_inventory_slot(host, slot, Some(stack));
                    }
                }
            }
            if check_only {
                format!("[TaCZ UniversalConvert] Checked: {converted} old items found.")
            } else {
                format!("[TaCZ UniversalConvert] Items converted in the inventory: {converted}.")
            }
        }
        "overwrite" => {
            if !has_op_level_2(event.source) {
                "[TaCZ] You need operator level 2 for this.".to_owned()
            } else {
                let enable = arg_bool(event, "enable").unwrap_or(false);
                config::set_flag_by_key("overwrite_pack", enable);
                format!(
                    "[TaCZ] Overwriting of gun pack data: {}.",
                    if enable { "ON" } else { "OFF" }
                )
            }
        }
        _ => return Flow::Continue,
    };
    let _ = host.commands().feedback(Text::literal(msg));
    Flow::Cancel
}

pub(crate) fn send_storage(host: &dyn ClientHost, pos: [i32; 3], op: u8, slot: usize, ammo_id: String) {
    let packet = ClientMessageStorage {
        x: pos[0],
        y: pos[1],
        z: pos[2],
        op: i32::from(op),
        slot: slot as i32,
        ammo_id,
    };
    if let Ok(bytes) = encode_payload(&packet, 4096) {
        let _ = host.queue_payload_to_server(&PayloadId(ID_C2S_STORAGE.into()), PayloadBytes(bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gunpack::ResourceId;
    use crate::gunpack::gun_data::{FireMode, GunIndex};

    #[test]
    fn config_command_flags_toggle_case_insensitively() {
        assert_eq!(config::set_flag_by_key("debug_mode", true), Some("debug_mode"));
        assert!(config::DEBUG_MODE.get());
        assert_eq!(
            config::set_flag_by_key("defaulttablelimit", true),
            Some("defaultTableLimit")
        );
        assert!(config::DEFAULT_TABLE_LIMIT.get());
        assert_eq!(config::set_flag_by_key("overwrite_pack", true), Some("overwrite_pack"));
        assert!(config::OVERWRITE_PACK.get());
        assert_eq!(config::set_flag_by_key("nonexistent_key", true), None);
        // Reset mutated global flags so other tests see defaults.
        config::set_flag_by_key("debug_mode", false);
        config::set_flag_by_key("defaultTableLimit", false);
        config::set_flag_by_key("overwrite_pack", false);
    }

    #[test]
    fn format_pack_list_groups_by_namespace_and_debug_formats_state() {
        let mut store = GunPackStore::default();
        let empty = format_pack_list(&store);
        assert!(empty.contains("No gun packs"));

        let ak = ResourceId::parse("tacz:ak47").unwrap();
        let ak_data = ResourceId::parse("tacz:ak47_data").unwrap();
        let ak_disp = ResourceId::parse("tacz:ak47_display").unwrap();
        store.guns_index.insert(
            ak.clone(),
            GunIndex {
                name: "AK-47".into(),
                display: ak_disp,
                data: ak_data,
                tooltip: None,
                gun_type: "rifle".into(),
                item_type: "modern_kinetic".into(),
                sort: 1,
            },
        );
        let listed = format_pack_list(&store);
        assert!(listed.contains("tacz: guns=1"));

        let mut state = GunItemState {
            gun_id: ak,
            display_id: None,
            fire_mode: FireMode::Auto,
            ammo_count: 25,
            has_bullet_in_barrel: true,
            dummy_ammo: 100,
            max_dummy_ammo: 100,
            attachments: BTreeMap::new(),
            slot_adapters: Default::default(),
            attachment_lock: true,
            hide_tooltip_part: 0x5,
            laser_color: None,
            heat_amount: 12.5,
            overheated: false,
            level_exp: 42,
            script_data: Default::default(),
        };
        let dbg = format_gun_debug(&state, &store);
        assert!(dbg.contains("gun=tacz:ak47"));
        assert!(dbg.contains("dummy=100/100"));
        assert!(dbg.contains("lock=true"));
        assert!(dbg.contains("hide_tooltip=0x5"));
        state.attachment_lock = false;
        assert!(format_gun_debug(&state, &store).contains("lock=false"));
    }
}
