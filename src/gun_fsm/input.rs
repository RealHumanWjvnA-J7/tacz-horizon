//! Client-side input interception (`client_click_input`, `interaction_key_mapping_triggered`)
//! and TaCZ keybinding registration (`KeyMappingsRegistrar`).

use mod_api::{
    ClickInput, ClientClickInputEvent, ClientHost, Flow, Hand,
    InteractionKeyMappingTriggeredEvent, ItemKey, KeyConflictContext, KeyRegistration, Registrar,
};


/// Category translation key shown under Options -> Controls.
pub const KEY_CATEGORY_TACZ: &str = "key.categories.tacz";

/// Local keybinding IDs owned by `tacz`.
pub const KEY_RELOAD: &str = "reload";
pub const KEY_FIRE_SELECT: &str = "fire_select";
pub const KEY_MELEE: &str = "melee";
pub const KEY_ZOOM: &str = "zoom";
pub const KEY_CRAWL: &str = "crawl";
pub const KEY_INSPECT: &str = "inspect";
pub const KEY_REFIT: &str = "refit";
pub const KEY_UNLOAD: &str = "unload";
pub const KEY_INTERACT: &str = "interact";

/// Registers all TaCZ keybindings on `Options -> Controls`.
pub fn register_key_mappings(r: &mut dyn Registrar) {
    let bindings = [
        (KEY_RELOAD, "key.tacz.reload.desc", "key.keyboard.r"),
        (KEY_FIRE_SELECT, "key.tacz.fire_select.desc", "key.keyboard.g"),
        (KEY_MELEE, "key.tacz.melee.desc", "key.keyboard.v"),
        (KEY_ZOOM, "key.tacz.zoom.desc", "key.keyboard.x"),
        (KEY_CRAWL, "key.tacz.crawl.desc", "key.keyboard.c"),
        (KEY_INSPECT, "key.tacz.inspect.desc", "key.keyboard.h"),
        (KEY_REFIT, "key.tacz.refit.desc", "key.keyboard.z"),
        (KEY_UNLOAD, "key.tacz.unload.desc", "key.keyboard.j"),
        // Not in the language files that came with the port.
        (KEY_INTERACT, "Interact With Gun", "key.keyboard.o"),
    ];

    for (id, label, default_key) in bindings {
        r.register_key_mapping(
            KeyRegistration::new(id, default_key)
                .label(label)
                .category(KEY_CATEGORY_TACZ)
                .context(KeyConflictContext::InGame),
        );
    }
}

fn held_gun_stack(host: &dyn ClientHost, gun_item_key: Option<ItemKey>) -> Option<mod_api::ItemStack> {
    let gun_key = gun_item_key?;
    let player = host.local_player()?;
    let living = host.living(player.entity())?;
    living
        .hand_item(host, Hand::Main)
        .filter(|stack| stack.item() == gun_key)
}

/// Returns `true` when the local player is currently holding `tacz:modern_kinetic_gun` in main hand.
pub fn is_local_player_holding_gun(host: &dyn ClientHost, gun_item_key: Option<ItemKey>) -> bool {
    held_gun_stack(host, gun_item_key).is_some()
}

/// Notices when the server has gone on for a while with another aim than the client shows.
#[derive(Clone, Copy, Debug, Default)]
pub struct AimSync {
    ticks: u8,
}
impl AimSync {
    /// Once a tick. True when it is time to tell the server again; that takes longer than an answer
    /// to the first word does on a slow connection.
    pub fn differs(&mut self, shown: bool, told: bool) -> bool {
        self.ticks = if shown == told { 0 } else { self.ticks + 1 };
        let again = self.ticks >= 8;
        if again {
            self.ticks = 0;
        }
        again
    }
}

/// The yaw and pitch at the middle of this player's screen.
pub fn look_now(host: &dyn ClientHost, recoil_due: (f32, f32)) -> [f32; 2] {
    let player = host.local_player();
    let [yaw, pitch] = player.and_then(|p| p.entity().rotation(host)).unwrap_or_default();
    [yaw + recoil_due.1, (pitch + recoil_due.0).clamp(-90.0, 90.0)]
}

/// Reads the two buttons for the gun in hand, and keeps them from the game: nothing is dug, hit or
/// used with a gun.
pub fn handle_client_click_input(
    host: &mut dyn ClientHost,
    event: &mut ClientClickInputEvent,
    gun_item_key: Option<ItemKey>,
    local: &mut crate::local_player::LocalGun,
) -> Option<ClickInput> {
    let vanilla = event.vanilla;
    // Asked twice a tick. The second time it is this mod's own answer that comes back.
    if !event.held_repeat {
        local.trigger.read(vanilla.attack_down, vanilla.attack_clicks);
        local.sights.read(vanilla.use_down, vanilla.use_clicks);
    }
    if !is_local_player_holding_gun(host, gun_item_key) {
        local.interact = Default::default();
        return None;
    }
    let use_clicks = if event.held_repeat { 0 } else { local.interact.clicks() };
    Some(ClickInput {
        attack_clicks: 0,
        use_clicks,
        attack_down: false,
        use_down: false,
        ..vanilla
    })
}

/// Cancels vanilla attack/use interaction triggers and disables arm swing while holding a gun.
pub fn handle_interaction_key_mapping_triggered(
    host: &mut dyn ClientHost,
    event: &mut InteractionKeyMappingTriggeredEvent,
    gun_item_key: Option<ItemKey>,
    interact: crate::interact::Interact,
) -> Flow {
    if !is_local_player_holding_gun(host, gun_item_key) {
        return Flow::Continue;
    }
    let verdict = interact.verdict(event.key);
    if verdict == Flow::Cancel {
        event.swing_hand = false;
    }
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_aim_is_told_again() {
        let mut sync = AimSync::default();
        assert!((0..7).all(|_| !sync.differs(true, false)));
        assert!(sync.differs(true, false));
        assert!((0..7).all(|_| !sync.differs(true, false)));
        assert!(!sync.differs(true, true) && !sync.differs(true, false));
    }
}
