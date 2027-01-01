//! Using the world with a gun in hand (`InteractKey`, `InteractKeyTextOverlay`). The use button aims
//! then, so a key of its own opens doors and chests, and a line above the crosshair says so.

use mod_api::{BlockState, ClientHost, CrosshairTarget, DrawContext, Flow, Host, InteractionKey};

use crate::gun_fsm::input::KEY_INTERACT;
use crate::local_player::LocalGun;
use crate::{MOD_ID, storage};

const BLOCKS: &str = "tacz:interact_key/whitelist";
const NOT_BLOCKS: &str = "tacz:interact_key/blacklist";

/// A block's name, without its state.
pub(crate) fn block_name(host: &dyn Host, state: BlockState) -> Option<String> {
    let name = host.block_state_string(state)?;
    Some(name.split('[').next()?.to_owned())
}
/// Whether a block has a tag, as the world's data packs have it now.
pub(crate) fn block_in(host: &dyn Host, name: &str, tag: &str) -> bool {
    host.block_key(name).and_then(|key| host.block_in_tag(key, tag)) == Some(true)
}
/// Whether a kind of entity has a tag.
pub(crate) fn kind_in(host: &dyn Host, kind: &str, tag: &str) -> bool {
    let tags = host.tags();
    tags.entity_type_tags(kind)
        .is_some_and(|all| all.iter().any(|t| tags.name(*t).is_some_and(|n| n.to_string() == tag)))
}

/// What the key does to what the crosshair is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Use {
    /// What the use button does without a gun.
    Plain,
    /// Takes a stack of the gun's own ammo out of the storage there.
    Ammo([i32; 3]),
}
pub fn usable(host: &dyn ClientHost) -> Option<Use> {
    match host.crosshair_target()? {
        CrosshairTarget::Block { pos, state, .. } => {
            let name = host.block_state_string(state)?;
            if storage::parse(&name).is_some() {
                return Some(Use::Ammo([pos.x, pos.y, pos.z]));
            }
            let name = name.split('[').next()?;
            (block_in(host, name, BLOCKS) && !block_in(host, name, NOT_BLOCKS)).then_some(Use::Plain)
        }
        CrosshairTarget::Entity { entity, .. } => {
            let kind = entity.kind(host)?.id(host);
            (kind_in(host, &kind, BLOCKS) && !kind_in(host, &kind, NOT_BLOCKS)).then_some(Use::Plain)
        }
        _ => None,
    }
}

/// A tick with a gun in hand: the key, if it was pressed. Gives the storage to take ammo from.
pub fn tick(host: &mut dyn ClientHost, local: &mut LocalGun) -> Option<[i32; 3]> {
    if !host.consume_click(MOD_ID, KEY_INTERACT) {
        return None;
    }
    match usable(host)? {
        Use::Plain => {
            local.interact = Interact::Asked;
            None
        }
        Use::Ammo(pos) => Some(pos),
    }
}

/// A press of the key on its way: it is handed to the game as one click of the use button, which
/// this mod otherwise keeps from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interact {
    #[default]
    No,
    Asked,
    /// The game has the click.
    Passed,
}
impl Interact {
    /// At the start of a tick's clicks: how many the game gets.
    pub fn clicks(&mut self) -> u32 {
        let asked = *self == Self::Asked;
        *self = if asked { Self::Passed } else { Self::No };
        u32::from(asked)
    }
    /// What becomes of a click the game is about to act on.
    pub fn verdict(self, key: InteractionKey) -> Flow {
        match key {
            InteractionKey::Use if self == Self::Passed => Flow::Continue,
            InteractionKey::Attack | InteractionKey::Use => Flow::Cancel,
            _ => Flow::Continue,
        }
    }
}

/// A key's name for the line on screen: `key.keyboard.left.shift` is `Left Shift`.
fn key_name(key: &str) -> String {
    let (mouse, name) = match key.strip_prefix("key.mouse.") {
        Some(name) => (true, name),
        None => (false, key.strip_prefix("key.keyboard.").unwrap_or(key)),
    };
    let words = name.split('.').map(|w| {
        let mut letters = w.chars();
        letters.next().map_or(String::new(), |c| c.to_uppercase().chain(letters).collect())
    });
    let name = words.collect::<Vec<_>>().join(" ");
    if mouse { format!("Mouse {name}") } else { name }
}

/// `InteractKeyTextOverlay`.
pub fn draw_hint(host: &dyn ClientHost, draw: &mut dyn DrawContext) {
    let Some(usable) = usable(host) else { return };
    let Some((key, _)) = host.mod_key(MOD_ID, KEY_INTERACT) else { return };
    if key == "key.keyboard.unknown" {
        return;
    }
    let [w, h] = draw.size();
    let mut line = |text: &str, y: f32, argb: u32| {
        let x = ((w - draw.text_width(text)) / 2.0).floor();
        draw.text(text, [x, (h / 2.0 + y).floor()], argb, false);
    };
    line(&format!("[{}] to interact", key_name(&key)), -25.0, 0xFFFF_FF55);
    if matches!(usable, Use::Ammo(_)) {
        line("Pick up current weapon ammo x1 stack", -14.0, 0xFFAA_AAAA);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_press_is_one_click_and_the_use_button_still_aims() {
        let mut press = Interact::Asked;
        assert_eq!(press.clicks(), 1);
        assert_eq!(press.verdict(InteractionKey::Use), Flow::Continue);
        assert_eq!(press.verdict(InteractionKey::Attack), Flow::Cancel);
        assert_eq!(press.clicks(), 0);
        assert_eq!(press.verdict(InteractionKey::Use), Flow::Cancel);
    }
    #[test]
    fn keys_are_named_plainly() {
        assert_eq!(key_name("key.keyboard.o"), "O");
        assert_eq!(key_name("key.keyboard.left.shift"), "Left Shift");
        assert_eq!(key_name("key.mouse.4"), "Mouse 4");
    }
    /// The tags ship as the game reads them: one list each, and nothing that a missing block breaks.
    #[test]
    fn the_lists_are_whole() {
        for (file, has) in [
            ("block/interact_key/whitelist", "minecraft:lever"),
            ("entity_type/interact_key/whitelist", "minecraft:villager"),
            ("block/bullet_ignore", "#minecraft:leaves"),
        ] {
            let path = format!("{}/data/tacz/tags/{file}.json", env!("CARGO_MANIFEST_DIR"));
            let list: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            let ids: Vec<_> = list["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap_or_else(|| v["id"].as_str().unwrap()))
                .collect();
            assert!(ids.contains(&has), "{file}");
        }
    }
}
