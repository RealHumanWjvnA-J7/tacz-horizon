//! The advancements gun packs bring, and the loot they put into chests.
//!
//! A pack writes both for Minecraft 1.20.1, whose conditions this game reads no more. So each of an
//! advancement's criteria is handed to the game as one that is never met by itself, and this module
//! watches for what the pack asks and grants it.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use mod_api::{EntityRef, Identifier, ItemStack, PlayerRef, ServerHost};
use serde_json::{Value, json};

use crate::gun_fsm::item_state::GunItemState;
use crate::gunpack::ResourceId;
use crate::gunpack::item_data::AttachmentType;
use crate::runtime::TaczRuntime;

/// What a pack asks of an item: its kind, and of a gun what is on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    items: Vec<String>,
    gun: Option<String>,
    /// Slots that hold something, and which thing if it matters.
    attached: Vec<(String, Option<String>)>,
}
impl Wanted {
    fn read(v: &Value) -> Self {
        let list = |v: &Value| match v {
            Value::String(s) => vec![s.clone()],
            _ => v.as_array().into_iter().flatten().filter_map(|i| Some(i.as_str()?.to_owned())).collect(),
        };
        let nbt = v["nbt"].as_str().unwrap_or_default();
        let value = |text: &str, key: &str| {
            let rest = text.split_once(key)?.1.trim_start().strip_prefix(':')?.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            Some(rest[1..].split_once(quote)?.0.to_owned())
        };
        let attached = nbt.split("Attachment").skip(1).filter_map(|part| {
            let (slot, rest) = part.split_once(':')?;
            // The next one's own text is cut off, but for its id.
            let id = nbt.split_once(&format!("Attachment{slot}"))?.1;
            let own = id.split("}}").next()?;
            slot.chars().all(|c| c.is_ascii_uppercase() || c == '_').then(|| {
                let _ = rest;
                (slot.trim().to_owned(), value(own, "AttachmentId"))
            })
        });
        Self { items: list(&v["items"]), gun: value(nbt, "GunId"), attached: attached.collect() }
    }
    fn met(&self, name: &str, gun: Option<&GunItemState>) -> bool {
        if !self.items.is_empty() && !self.items.iter().any(|i| i == name) {
            return false;
        }
        if self.gun.is_none() && self.attached.is_empty() {
            return true;
        }
        let Some(gun) = gun else { return false };
        self.gun.as_ref().is_none_or(|id| *id == gun.gun_id.to_string())
            && self.attached.iter().all(|(slot, id)| {
                let on = gun.attachments.iter().find(|(s, _)| slot_name(**s) == slot);
                on.is_some_and(|(_, a)| id.as_ref().is_none_or(|id| *id == a.attachment_id.to_string()))
            })
    }
}
fn slot_name(slot: AttachmentType) -> &'static str {
    match slot {
        AttachmentType::Scope => "SCOPE",
        AttachmentType::Muzzle => "MUZZLE",
        AttachmentType::Stock => "STOCK",
        AttachmentType::Grip => "GRIP",
        AttachmentType::Laser => "LASER",
        AttachmentType::ExtendedMag => "EXTENDED_MAG",
        _ => "",
    }
}

/// What meets a criterion.
#[derive(Clone, Debug, PartialEq)]
pub enum When {
    AtOnce,
    Has(Vec<Wanted>),
    Crafted(String),
    Placed(Vec<String>),
    Refit,
    Hit(f64),
    Killed { with: Wanted, gliding: bool, kind: Option<String>, from: f64 },
}
impl When {
    /// None for what this port doesn't watch for.
    fn read(criterion: &Value) -> Option<Self> {
        let c = &criterion["conditions"];
        Some(match criterion["trigger"].as_str()? {
            "minecraft:location" | "minecraft:tick" if c.is_null() => Self::AtOnce,
            "minecraft:inventory_changed" => Self::Has(c["items"].as_array()?.iter().map(Wanted::read).collect()),
            "minecraft:recipe_crafted" => Self::Crafted(c["recipe_id"].as_str()?.to_owned()),
            "minecraft:item_used_on_block" => {
                let blocks = c["location"].as_array()?.iter().flat_map(|l| {
                    l["predicate"]["block"]["blocks"].as_array().into_iter().flatten()
                });
                Self::Placed(blocks.filter_map(|b| Some(b.as_str()?.to_owned())).collect())
            }
            "tacz:gun_refit" => Self::Refit,
            "tacz:target_hit" => Self::Hit(c["distance"]["min"].as_f64().unwrap_or(0.0)),
            "minecraft:player_killed_entity" => Self::Killed {
                with: Wanted::read(&c["player"]["equipment"]["mainhand"]),
                gliding: c["player"]["nbt"].as_str().is_some_and(|n| n.contains("FallFlying")),
                kind: c["entity"]["type"].as_str().map(str::to_owned),
                from: c["entity"]["distance"]["absolute"]["min"].as_f64().unwrap_or(0.0),
            },
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Rule {
    advancement: String,
    criterion: String,
    when: When,
}
static RULES: Mutex<Vec<Rule>> = Mutex::new(Vec::new());
/// What has been granted since the world opened, to ask the game only once.
static DONE: Mutex<Option<HashSet<(u128, usize)>>> = Mutex::new(None);

/// Names and explanations in the port's own words, for languages that lack TaCZ's.
const WORDS: &[(&str, &str, &str)] = &[
    ("ammo_reserve", "Ammo to Go", "Carry an ammo box"),
    ("ammo_workbench", "Rolling Your Own", "Craft an ammo workbench"),
    ("arms_exhibition", "On Show", "Get a pegboard, a display case or a statue"),
    ("attachment_workbench", "Made to Measure", "Craft an attachment workbench"),
    ("bigger_ammo_reserve", "Stocked Up", "Get an ammo storage"),
    ("craft_first_attachment", "Some Assembly Required", "Change what is on a gun"),
    ("craft_first_gun", "Armed", "Get your first gun"),
    ("display_case_place_gun", "Behind Glass", "Put a gun in a display case"),
    ("dodge_this", "Too Slow", "Kill an enderman with a gun"),
    ("faith_into_chamber", "For the Statue", "Give a statue a gun to hold"),
    ("full_assault", "Nothing Left to Add", "Carry a gun with an attachment in every slot"),
    ("gun_smith_table", "Gunsmith", "Craft a gun smith table"),
    ("gunship", "Gunship", "Kill something with a gun while gliding"),
    ("hunt_showdown", "One Shot, Long Ago", "Kill from 75 blocks away with a Springfield 1873"),
    ("invisible", "Nobody Was Here", "Kill with a silenced MK23 that has a laser on it"),
    ("pegboard_place_gun", "Interior Design", "Dye a gun pegboard"),
    ("range_time", "Range Day", "Get a target or a target minecart"),
    ("root", "TaCZ", "Guns for Minecraft"),
    ("sniper_showdown", "Duel of Archers", "Kill a skeleton from 100 blocks away with a gun"),
    ("target_hit", "Bullseye From Afar", "Hit a target from 128 blocks away"),
    ("timeless_zero", "Timeless", "Get the Timeless .50"),
    ("times_changed", "Times Have Changed", "Kill something with a gun"),
    ("wings_of_theve", "Anti-Air", "Shoot down a phantom with an RPG-7 while gliding"),
];

/// The picture on an advancement. The port draws its own items by hand, which the game's list of
/// advancements knows nothing of, so they are stood in for.
fn picture(item: &str) -> &str {
    match item.strip_prefix("tacz:") {
        None => item,
        Some("modern_kinetic_gun") => "minecraft:crossbow",
        Some("attachment") => "minecraft:spyglass",
        Some("target" | "target_minecart") => "minecraft:target",
        Some("statue") => "minecraft:armor_stand",
        Some("gun_pegboard" | "glow_gun_pegboard") => "minecraft:item_frame",
        Some("gun_display_case") => "minecraft:glass",
        Some("ammo_box") => "minecraft:chest",
        Some(name) if name.starts_with("ammo_storage") => "minecraft:barrel",
        Some(_) => "minecraft:smithing_table",
    }
}

/// An advancement as the game now reads it, and what this module watches for it.
fn convert(id: &ResourceId, old: &Value) -> Option<(Value, Vec<Rule>)> {
    let mut rules = Vec::new();
    let mut criteria = serde_json::Map::new();
    for (name, criterion) in old["criteria"].as_object()? {
        if let Some(when) = When::read(criterion) {
            rules.push(Rule { advancement: id.to_string(), criterion: name.clone(), when });
        }
        criteria.insert(name.clone(), json!({ "trigger": "minecraft:impossible" }));
    }
    let mut new = json!({ "criteria": criteria });
    for key in ["parent", "requirements"] {
        if !old[key].is_null() {
            new[key] = old[key].clone();
        }
    }
    let shown = &old["display"];
    if !shown.is_null() {
        let words = WORDS.iter().find(|w| w.0 == id.path());
        let text = |key: &str, own: Option<&str>| {
            let mut text = shown[key].clone();
            if let (Some(own), true) = (own, text["translate"].is_string()) {
                text["fallback"] = json!(own);
            }
            text
        };
        let mut display = json!({
            "icon": { "id": picture(shown["icon"]["item"].as_str().unwrap_or("minecraft:crossbow")) },
            "title": text("title", words.map(|w| w.1)),
            "description": text("description", words.map(|w| w.2)),
        });
        for key in ["frame", "show_toast", "announce_to_chat", "hidden"] {
            if !shown[key].is_null() {
                display[key] = shown[key].clone();
            }
        }
        if !shown["background"].is_null() {
            display["background"] = json!("minecraft:gui/advancements/backgrounds/stone");
        }
        new["display"] = display;
    }
    Some((new, rules))
}

/// The packs' advancements, as the server gathers its data.
pub fn files(packs: &BTreeMap<ResourceId, Value>, files: &mut Vec<(String, Vec<u8>)>) {
    let mut all = Vec::new();
    for (id, old) in packs {
        let Some((new, rules)) = convert(id, old) else {
            log::warn!("[tacz] advancement {id} has no criteria");
            continue;
        };
        all.extend(rules);
        files.push((format!("advancement/{id}"), new.to_string().into_bytes()));
    }
    if let Ok(mut rules) = RULES.lock() {
        *rules = all;
    }
    if let Ok(mut done) = DONE.lock() {
        *done = None;
    }
}

fn grant(host: &mut dyn ServerHost, player: PlayerRef, met: impl Fn(&dyn ServerHost, &When) -> bool) {
    let Some(who) = player.entity().known_uuid(host) else { return };
    let rules = RULES.lock().map(|r| r.clone()).unwrap_or_default();
    for (i, rule) in rules.iter().enumerate() {
        let known = DONE.lock().is_ok_and(|d| d.as_ref().is_some_and(|d| d.contains(&(who, i))));
        if known || !met(host, &rule.when) {
            continue;
        }
        if let Ok(id) = Identifier::parse(&rule.advancement) {
            let _ = player.award_advancement(host, &id, Some(&rule.criterion));
        }
        if let Ok(mut done) = DONE.lock() {
            done.get_or_insert_default().insert((who, i));
        }
    }
}

/// Once a second: what each player carries.
pub fn look(runtime: &TaczRuntime, host: &mut dyn ServerHost, player: PlayerRef) {
    if RULES.lock().is_ok_and(|r| r.is_empty()) {
        return;
    }
    let carried: Vec<(String, Option<GunItemState>)> = player
        .inventory_slots(host)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, s)| {
            let name = s.item().id(host);
            let gun = (Some(&s.item()) == runtime.gun_key.get()).then(|| GunItemState::read_from_stack(&s)).flatten();
            Some((name, gun))
        })
        .collect();
    grant(host, player, |_, when| match when {
        When::AtOnce => true,
        When::Has(all) => all.iter().all(|w| carried.iter().any(|(name, gun)| w.met(name, gun.as_ref()))),
        _ => false,
    });
}
pub fn crafted(host: &mut dyn ServerHost, player: PlayerRef, recipe: &str) {
    // Each kind of board has a recipe of its own here.
    let recipe = if recipe == "tacz:glow_gun_pegboard_dye" { "tacz:gun_pegboard_dye" } else { recipe };
    grant(host, player, |_, when| matches!(when, When::Crafted(id) if id == recipe));
}
/// Something was hung, stood or laid in a block.
pub fn placed(host: &mut dyn ServerHost, player: PlayerRef, block: &str) {
    grant(host, player, |_, when| matches!(when, When::Placed(all) if all.iter().any(|b| b == block)));
}
pub fn refit(host: &mut dyn ServerHost, player: PlayerRef) {
    grant(host, player, |_, when| *when == When::Refit);
}
pub fn target_hit(host: &mut dyn ServerHost, player: PlayerRef, far: f64) {
    grant(host, player, |_, when| matches!(when, When::Hit(min) if far >= *min));
}
/// A player killed something with what is in their hand.
pub fn killed(host: &mut dyn ServerHost, player: PlayerRef, victim: EntityRef, victim_kind: &str) {
    let Some(body) = host.living(player.entity()) else { return };
    let Some(held) = body.hand_item(host, mod_api::Hand::Main) else { return };
    let name = held.item().id(host);
    let gun = GunItemState::read_from_stack(&held);
    let glides = body.is_gliding(host) == Some(true);
    let far = match (player.entity().position(host), victim.position(host)) {
        (Some(a), Some(b)) => (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt(),
        _ => 0.0,
    };
    grant(host, player, |_, when| match when {
        When::Killed { with, gliding, kind, from } => {
            with.met(&name, gun.as_ref())
                && (!gliding || glides)
                && kind.as_ref().is_none_or(|k| k == victim_kind)
                && far >= *from
        }
        _ => false,
    });
}

// ---- loot

/// A number a loot table gives as it is or as a range.
fn number(v: &Value, default: f64, random: &mut dyn FnMut() -> f64) -> f64 {
    match (v.as_f64(), v["min"].as_f64(), v["max"].as_f64()) {
        (Some(n), ..) => n,
        (None, Some(min), Some(max)) => (min + random() * (max - min + 1.0)).floor().min(max),
        _ => default,
    }
}
/// Whether a player had a hand in it, for what is asked of loot.
fn holds(v: &Value, by_player: bool, random: &mut dyn FnMut() -> f64) -> bool {
    v["conditions"].as_array().into_iter().flatten().all(|c| condition(c, by_player, random))
}
fn condition(c: &Value, by_player: bool, random: &mut dyn FnMut() -> f64) -> bool {
    let terms = || c["terms"].as_array().into_iter().flatten();
    match c["condition"].as_str().unwrap_or_default().trim_start_matches("minecraft:") {
        "random_chance" | "random_chance_with_looting" => random() < c["chance"].as_f64().unwrap_or(1.0),
        "random_chance_with_enchanted_bonus" => random() < c["unenchanted_chance"].as_f64().unwrap_or(1.0),
        "table_bonus" => random() < c["chances"][0].as_f64().unwrap_or(1.0),
        "killed_by_player" => by_player,
        "inverted" => !condition(&c["term"], by_player, random),
        "any_of" | "alternative" => terms().any(|t| condition(t, by_player, random)),
        "all_of" => terms().all(|t| condition(t, by_player, random)),
        // What can't be told here is taken as it comes.
        _ => true,
    }
}
/// What a pack adds to a loot table: each item's name, its data and how many of it
/// (`LootTableInjection`).
pub fn injected(
    packs: &BTreeMap<ResourceId, Value>,
    table: &str,
    by_player: bool,
    random: &mut dyn FnMut() -> f64,
) -> Vec<(String, String, u32)> {
    let mut out = Vec::new();
    let wants = |v: &Value| {
        v["loot_table"].as_str() == Some(table)
            || v["loot_tables"].as_array().into_iter().flatten().any(|t| t.as_str() == Some(table))
    };
    for pool in packs.values().filter(|v| wants(v)).flat_map(|v| v["pools"].as_array().into_iter().flatten()) {
        if !holds(pool, by_player, random) {
            continue;
        }
        for _ in 0..number(&pool["rolls"], 1.0, random) as u32 {
            let entries: Vec<&Value> =
                pool["entries"].as_array().into_iter().flatten().filter(|e| holds(e, by_player, random)).collect();
            let weight = |e: &Value| e["weight"].as_f64().unwrap_or(1.0);
            let mut at = random() * entries.iter().map(|e| weight(e)).sum::<f64>();
            let chosen = entries.iter().find(|e| {
                at -= weight(e);
                at < 0.0
            });
            let Some(entry) = chosen.filter(|e| e["type"] == "minecraft:item") else { continue };
            let Some(name) = entry["name"].as_str() else { continue };
            let (mut nbt, mut count) = (String::new(), 1);
            for f in entry["functions"].as_array().into_iter().flatten() {
                match f["function"].as_str().unwrap_or_default().trim_start_matches("minecraft:") {
                    "set_nbt" => nbt = f["tag"].as_str().unwrap_or_default().to_owned(),
                    "set_count" => count = number(&f["count"], 1.0, random) as u32,
                    _ => {}
                }
            }
            if count > 0 {
                out.push((name.to_owned(), nbt, count));
            }
        }
    }
    out
}
/// Makes the stacks. Only TaCZ's own items come in question here.
pub fn loot(runtime: &TaczRuntime, table: &str, by_player: bool) -> Vec<ItemStack> {
    let store = runtime.store.load_full();
    if store.loot_injectors.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, nbt, count) in injected(&store.loot_injectors, table, by_player, &mut || runtime.next_rand()) {
        let id = |key: &str| {
            let value = nbt.split_once(key)?.1.split('"').nth(1)?;
            ResourceId::parse(value).ok()
        };
        let stack = |key: &std::sync::OnceLock<mod_api::ItemKey>, n: u32| ItemStack::new(*key.get()?, n);
        match name.as_str() {
            "tacz:modern_kinetic_gun" => {
                if let (Some(id), Some(mut s)) = (id("GunId"), stack(&runtime.gun_key, 1)) {
                    crate::gun_fsm::item_state::write_gun_request(None, &mut s, &id);
                    out.push(s);
                }
            }
            "tacz:ammo" => {
                if let (Some(id), Some(mut s)) = (id("AmmoId"), stack(&runtime.ammo_key, count)) {
                    crate::gun_fsm::item_state::write_ammo_id_to_stack(None, &mut s, &id);
                    out.push(s);
                }
            }
            "tacz:attachment" => {
                if let (Some(id), Some(mut s)) = (id("AttachmentId"), stack(&runtime.attachment_key, 1)) {
                    crate::gun_fsm::item_state::write_attachment_id_to_stack(None, &mut s, &id);
                    out.push(s);
                }
            }
            other => log::debug!("[tacz] {other} in the loot of a gun pack is unknown here"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_packs_advancements_are_all_understood() {
        let Some(packs) = crate::gunpack::store::real_packs() else { return };
        assert_eq!(packs.advancements.len(), WORDS.len());
        for (id, old) in &packs.advancements {
            let (new, rules) = convert(id, old).unwrap();
            assert!(!rules.is_empty(), "{id}");
            assert_eq!(rules.len(), new["criteria"].as_object().unwrap().len(), "{id}");
            assert!(WORDS.iter().any(|w| w.0 == id.path()), "{id}");
            assert!(new["display"]["title"]["fallback"].is_string(), "{id}");
            assert!(new["display"]["icon"]["id"].as_str().unwrap().starts_with("minecraft:"), "{id}");
        }
        let rule = |name: &str| {
            let id = ResourceId::parse(&format!("tacz:{name}")).unwrap();
            convert(&id, &packs.advancements[&id]).unwrap().1.remove(0).when
        };
        let When::Killed { with, .. } = rule("invisible") else { panic!() };
        assert_eq!(with.gun.as_deref(), Some("tacz:hk_mk23"));
        let on = |slot: &str| with.attached.iter().find(|a| a.0 == slot).unwrap().1.clone();
        assert_eq!(on("MUZZLE").as_deref(), Some("tacz:muzzle_silencer_wraith"));
        assert_eq!(on("LASER").as_deref(), Some("tacz:laser_peq6"));
        let When::Has(all) = rule("full_assault") else { panic!() };
        assert_eq!(all[0].attached.len(), 6);
        assert!(all[0].attached.iter().all(|a| a.1.is_none()));
        assert_eq!(rule("target_hit"), When::Hit(128.0));
        let When::Killed { gliding, kind, .. } = rule("wings_of_theve") else { panic!() };
        assert!(gliding && kind.as_deref() == Some("minecraft:phantom"));
    }

    #[test]
    fn the_bonus_chest_holds_a_pistol_and_its_rounds() {
        let Some(packs) = crate::gunpack::store::real_packs() else { return };
        for r in [0.0, 0.5, 0.999] {
            let got = injected(&packs.loot_injectors, "minecraft:chests/spawn_bonus_chest", true, &mut || r);
            assert_eq!(got.len(), 2);
            assert!(got[0].0 == "tacz:modern_kinetic_gun" && got[0].1.contains("tacz:taurus943"));
            assert!((38..=45).contains(&got[1].2), "{}", got[1].2);
        }
        assert!(injected(&packs.loot_injectors, "minecraft:chests/igloo_chest", true, &mut || 0.0).is_empty());
    }

    #[test]
    fn loot_asks_who_killed_and_counts_its_chances() {
        let c = |v: Value, by: bool, r: f64| condition(&v, by, &mut || r);
        let killed = json!({ "condition": "minecraft:killed_by_player" });
        assert!(c(killed.clone(), true, 0.0) && !c(killed.clone(), false, 0.0));
        assert!(c(json!({ "condition": "minecraft:inverted", "term": killed }), false, 0.0));
        let chance = json!({ "condition": "minecraft:random_chance_with_looting", "chance": 0.1, "looting_multiplier": 0.1 });
        assert!(c(chance.clone(), true, 0.05) && !c(chance, true, 0.5));
    }
}
