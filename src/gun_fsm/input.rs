//! Client-side input interception (`client_click_input`, `interaction_key_mapping_triggered`)
//! and TaCZ keybinding registration (`KeyMappingsRegistrar`).

use std::time::{SystemTime, UNIX_EPOCH};

/// TaCZ `SoundPlayManager.DRY_SOUND_TRACK`: the empty-gun click plays once per trigger press
/// and is re-armed when the attack key is released.
pub static DRY_FIRE_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

use mod_api::{
    ClickInput, ClientClickInputEvent, ClientHost, Flow, Hand, InteractionKey,
    InteractionKeyMappingTriggeredEvent, ItemKey, KeyConflictContext, KeyRegistration, Registrar,
};

use crate::MOD_ID;
use crate::gun_fsm::item_state::GunItemState;
use crate::gunpack::gun_data::FireMode;
use crate::network::handlers::RegisteredPayloads;
use crate::network::packets::{
    ClientMessagePlayerAim, ClientMessagePlayerCrawl, ClientMessagePlayerFireSelect,
    ClientMessagePlayerMelee, ClientMessagePlayerShoot, ClientMessagePlayerZoom,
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

/// Client-side input state for firearm click interception and C2S packet dispatch.
#[derive(Clone, Debug, Default)]
pub struct ClientGunInputState {
    pub base_timestamp_ms: i64,
    pub is_aiming: bool,
    /// Pitch and yaw of recoil that the view already shows and the player isn't turned by yet.
    pub recoil_due: (f32, f32),
    pub is_crawling: bool,
    pub attack_up_streak: u32,
    /// The attack button was down in any reading since the last client tick.
    pub attack_down: bool,
    /// The charged shot of this trigger pull is fired: semi guns wait for the next pull.
    pub charge_spent: bool,
    pub charge_trigger_edge: bool,
    /// The trigger was pulled anew since the last client tick. One still held from the last shot
    /// doesn't count.
    pub trigger_pulled: bool,
    pub reload_wish: ReloadWish,
    pub last_charge_fire_ms: i64,
    pub last_charge_gun: Option<crate::gunpack::ResourceId>,
    pub charge_state: crate::gun_fsm::shooter_state::ShooterState,
    pub last_auto_send_ms: i64,
    pub use_up_streak: u32,
    pub released_before_use: bool,
    /// Remaining client ticks before another crawl toggle is allowed (`P1-H2`: 10 ticks).
    pub crawl_cooldown_ticks: u32,
    /// Prevents `AUTO_RELOAD` from sending a reload packet every tick while empty (`P1-L2`).
    pub auto_reload_sent: bool,
}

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

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl ClientGunInputState {
    /// Notes one reading of the attack button. Horizon reads the buttons twice a tick, and the
    /// second reading is this mod's own answer to the first, which is always "up": so one "down"
    /// counts for the whole tick.
    fn note_attack(&mut self, down: bool) {
        self.attack_down |= down;
    }
    /// Takes this tick's readings of the attack button: whether it is held, and whether it pulls
    /// a charged trigger. A gun that can't keep firing charges once a pull (`ShootKey.autoShoot`).
    pub fn take_charge_trigger(&mut self, mode: FireMode) -> (bool, bool) {
        let down = std::mem::take(&mut self.attack_down);
        let clicked = std::mem::take(&mut self.charge_trigger_edge);
        if clicked || !down {
            self.charge_spent = false;
        }
        let held = down || clicked;
        (held, held && (mode == FireMode::Auto || !self.charge_spent))
    }
}

/// A reload asked for that the gun isn't ready for yet: it cools down from a shot, or is pumped. It is
/// kept for a while and asked of the server when the gun is.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReloadWish {
    until_ms: i64,
    next_ms: i64,
}
impl ReloadWish {
    pub fn make(&mut self, now_ms: i64) {
        (self.until_ms, self.next_ms) = (now_ms + 1500, now_ms);
    }
    pub fn drop(&mut self) {
        self.until_ms = 0;
    }
    /// Whether to ask now. `ready`: nothing else is going on with the gun.
    pub fn due(&mut self, now_ms: i64, ready: bool) -> bool {
        let due = ready && now_ms < self.until_ms && now_ms >= self.next_ms;
        if due {
            // The server may see it otherwise: again if it didn't begin.
            self.next_ms = now_ms + 200;
        }
        due
    }
}

/// Tells a sprint that begins from one that only stops for a moment, as reloading makes it do.
#[derive(Clone, Copy, Debug, Default)]
pub struct SprintStart {
    still: u8,
}
impl SprintStart {
    /// Once a tick. True in the tick a sprint begins after a while without.
    pub fn begins(&mut self, sprints: bool) -> bool {
        let begins = sprints && self.still >= 5;
        self.still = if sprints { 0 } else { self.still.saturating_add(1) };
        begins
    }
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

/// Intercepts vanilla attack/use clicks when holding a firearm, suppressing vanilla
/// block digging / item use and dispatching C2S shoot & aim packets.
pub fn handle_client_click_input(
    host: &mut dyn ClientHost,
    event: &mut ClientClickInputEvent,
    gun_item_key: Option<ItemKey>,
    store: Option<&crate::gunpack::store::GunPackStore>,
    input_state: &mut ClientGunInputState,
    payloads: Option<&RegisteredPayloads>,
) -> Option<ClickInput> {
    let Some(stack) = held_gun_stack(host, gun_item_key) else {
        input_state.attack_up_streak = 0;
        input_state.attack_down = false;
        input_state.charge_trigger_edge = false;
        return None;
    };

    let item_state = GunItemState::read_from_stack(&stack);
    let is_auto = item_state
        .as_ref()
        .map(|s| s.fire_mode == FireMode::Auto)
        .unwrap_or(true);
    // A burst gun may go on for as long as the trigger is held.
    let is_auto = is_auto
        || store.zip(item_state.as_ref()).is_some_and(|(st, it)| {
            it.fire_mode == FireMode::Burst
                && st
                    .get_gun_data(&it.gun_id)
                    .and_then(|g| g.burst_data)
                    .is_some_and(|b| b.continuous_shoot)
        });
    let has_charging = store
        .zip(item_state.as_ref())
        .and_then(|(st, it)| st.get_gun_data(&it.gun_id).map(|g| g.charging_for(it.fire_mode).is_some()))
        .unwrap_or(false);

    let vanilla = event.vanilla;
    let now = now_millis();
    // A held button reads "up" now and then, so only several "up" readings start a new press:
    // otherwise semi and burst guns would keep firing while it is held.
    let clicked_edge = vanilla.attack_clicks > 0
        || (vanilla.attack_down && input_state.attack_up_streak >= 4);
    let held_auto =
        is_auto && vanilla.attack_down && (now - input_state.last_auto_send_ms >= 25);
    let trigger_shoot = !has_charging && (clicked_edge || held_auto);
    input_state.note_attack(vanilla.attack_down);
    input_state.trigger_pulled |= clicked_edge;
    if has_charging && clicked_edge {
        input_state.charge_trigger_edge = true;
    }
    // The hook can be consulted more than once per tick, some of those calls with the use button
    // already consumed: release aim only after several consecutive "up" readings.
    if vanilla.use_down {
        input_state.use_up_streak = 0;
    } else {
        input_state.use_up_streak = input_state.use_up_streak.saturating_add(1);
    }
    let want_aim = if crate::config::HOLD_TO_AIM.get() {
        vanilla.use_down || (input_state.is_aiming && input_state.use_up_streak < 4)
    } else {
        // Toggle on a fresh press: released for a few readings before this one.
        let pressed = vanilla.use_down && input_state.released_before_use;
        input_state.is_aiming != pressed
    };
    if vanilla.use_down {
        input_state.released_before_use = false;
    } else if input_state.use_up_streak >= 4 {
        input_state.released_before_use = true;
    }

    if let Some(net) = payloads {
        if trigger_shoot {
            input_state.last_auto_send_ms = now;
            let client_ts = now.saturating_sub(input_state.base_timestamp_ms);
            let [yaw, pitch] = look_now(host, input_state.recoil_due);
            let _ = net.c2s_shoot.send(
                host,
                &ClientMessagePlayerShoot {
                    timestamp: client_ts,
                    charge_progress: 0.0,
                    yaw,
                    pitch,
                },
            );
        }

        if want_aim != input_state.is_aiming {
            input_state.is_aiming = want_aim;
            let _ = net
                .c2s_aim
                .send(host, &ClientMessagePlayerAim { is_aim: want_aim });
        }
    } else {
        input_state.is_aiming = want_aim;
    }

    // Single "up" readings happen while the button is held (see `use_up_streak`).
    if vanilla.attack_down {
        input_state.attack_up_streak = 0;
    } else {
        input_state.attack_up_streak = input_state.attack_up_streak.saturating_add(1);
    }
    if input_state.attack_up_streak >= 4 {
        DRY_FIRE_ARMED.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    // Suppress vanilla attack/use clicks so the player does not punch blocks or swing arm.
    Some(ClickInput {
        attack_clicks: 0,
        use_clicks: 0,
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
) -> Flow {
    if !is_local_player_holding_gun(host, gun_item_key) {
        return Flow::Continue;
    }
    match event.key {
        InteractionKey::Attack | InteractionKey::Use => {
            event.swing_hand = false;
            Flow::Cancel
        }
        _ => Flow::Continue,
    }
}

/// Polls TaCZ custom keybindings during `client_tick_post` and sends corresponding C2S packets.
/// Returns `true` if `KEY_INSPECT` was pressed this tick.
pub fn poll_client_keybinds(
    host: &mut dyn ClientHost,
    gun_item_key: Option<ItemKey>,
    input_state: &mut ClientGunInputState,
    payloads: Option<&RegisteredPayloads>,
) -> bool {
    if !host.playing() {
        return false;
    }
    if !is_local_player_holding_gun(host, gun_item_key) {
        if input_state.is_crawling {
            input_state.is_crawling = false;
            if let Some(net) = payloads {
                let _ = net
                    .c2s_crawl
                    .send(host, &ClientMessagePlayerCrawl { is_crawl: false });
            }
        }
        return false;
    }
    let inspect_pressed = host.consume_click(MOD_ID, KEY_INSPECT);
    let Some(net) = payloads else {
        return inspect_pressed;
    };

    if host.consume_click(MOD_ID, KEY_RELOAD) {
        input_state.reload_wish.make(now_millis());
    }
    if host.consume_click(MOD_ID, KEY_UNLOAD) {
        let _ = net.c2s_unload.send(host, &crate::network::packets::ClientMessageUnloadGun);
    }
    if host.consume_click(MOD_ID, KEY_FIRE_SELECT) {
        let _ = net
            .c2s_fire_select
            .send(host, &ClientMessagePlayerFireSelect);
    }
    if host.consume_click(MOD_ID, KEY_MELEE) {
        let _ = net.c2s_melee.send(host, &ClientMessagePlayerMelee);
    }
    if host.consume_click(MOD_ID, KEY_ZOOM) {
        let _ = net.c2s_zoom.send(host, &ClientMessagePlayerZoom);
    }
    if input_state.crawl_cooldown_ticks > 0 {
        input_state.crawl_cooldown_ticks -= 1;
    }
    if host.consume_click(MOD_ID, KEY_CRAWL) && input_state.crawl_cooldown_ticks == 0 {
        let player_ok = host.local_player().is_none_or(|p| {
            let e = p.entity();
            let alive = host.living(e).and_then(|l| l.health(host)).is_none_or(|hp| hp > 0.0);
            let spec = p.is_spectator(host).unwrap_or(false);
            let flying = p.abilities(host).is_some_and(|a| a.flying);
            let on_ground = !flying && e.on_ground(host).unwrap_or(true);
            alive && !spec && (input_state.is_crawling || on_ground)
        });
        if player_ok {
            input_state.is_crawling = !input_state.is_crawling;
            input_state.crawl_cooldown_ticks = 10;
            let _ = net.c2s_crawl.send(
                host,
                &ClientMessagePlayerCrawl {
                    is_crawl: input_state.is_crawling,
                },
            );
        }
    }
    inspect_pressed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reload_asked_for_too_soon_comes_when_the_gun_is_ready() {
        let mut wish = ReloadWish::default();
        assert!(!wish.due(100, true), "nobody asked");
        wish.make(1000);
        assert!(!wish.due(1050, false) && !wish.due(1300, false));
        assert!(wish.due(1350, true) && !wish.due(1400, true), "once, and not every tick");
        assert!(wish.due(1550, true), "again, if it didn't begin");
        wish.drop();
        assert!(!wish.due(1800, true));
        wish.make(2000);
        assert!(!wish.due(3600, true), "long ago");
    }
    #[test]
    fn only_a_sprint_that_begins_counts() {
        let mut s = SprintStart::default();
        (0..6).for_each(|_| assert!(!s.begins(false)));
        assert!(s.begins(true) && !s.begins(true));
        assert!(!s.begins(false) && !s.begins(true), "it only stopped for a moment");
        (0..6).for_each(|_| assert!(!s.begins(false)));
        assert!(s.begins(true), "and the next one counts again");
    }
    #[test]
    fn a_lost_aim_is_told_again() {
        let mut sync = AimSync::default();
        assert!((0..7).all(|_| !sync.differs(true, false)));
        assert!(sync.differs(true, false));
        assert!((0..7).all(|_| !sync.differs(true, false)));
        assert!(!sync.differs(true, true) && !sync.differs(true, false));
    }

    use crate::gun_fsm::shoot::tick_charging;
    use crate::gunpack::gun_data::GunData;

    /// One of the default pack's revolvers, by the numbers that set its trigger.
    fn revolver(max: f32) -> GunData {
        serde_json::from_value(serde_json::json!({
            "ammo": "tacz:357mag", "ammo_amount": 6, "bolt": "open_bolt", "rpm": 200,
            "bullet": { "damage": 20.0, "speed": 200 }, "fire_mode": ["semi"],
            "charging": { "semi": {
                "type": "auto", "increase_per_tick": 0.1, "decrease_per_tick": 0.1,
                "decrease_on_fire": max, "max_charge": max, "fire_threshold": max,
                "charge_during_cooldown": false
            } }
        }))
        .expect("revolver data")
    }
    /// Shots over `ticks`, read as Horizon does: the button, then this mod's own "up".
    fn shots(gun: &GunData, input: &mut ClientGunInputState, down: bool, ticks: usize) -> usize {
        (0..ticks)
            .filter(|_| {
                input.note_attack(down);
                input.note_attack(false);
                let (_, held) = input.take_charge_trigger(FireMode::Semi);
                let state = &mut input.charge_state;
                let fired = tick_charging(held, false, gun, FireMode::Semi, state);
                input.charge_spent |= fired;
                fired
            })
            .count()
    }

    #[test]
    fn a_held_trigger_fires_each_revolver_once_a_pull() {
        // taurus943, rhino357 and taurus500: 2, 3 and 5 ticks of hammer.
        for (max, ticks) in [(0.2, 2), (0.3, 3), (0.5, 5)] {
            let gun = revolver(max);
            let mut input = ClientGunInputState::default();
            assert_eq!(shots(&gun, &mut input, true, ticks - 1), 0, "{max}");
            assert_eq!(shots(&gun, &mut input, true, 1), 1, "{max}");
            assert_eq!(shots(&gun, &mut input, true, 40), 0, "{max} fired twice a pull");
            assert_eq!(shots(&gun, &mut input, false, 2), 0);
            assert_eq!(shots(&gun, &mut input, true, 10), 1, "{max} on the next pull");
        }
    }
    #[test]
    fn a_trigger_let_go_early_fires_nothing() {
        let gun = revolver(0.5);
        let mut input = ClientGunInputState::default();
        assert_eq!(shots(&gun, &mut input, true, 3), 0);
        assert_eq!(shots(&gun, &mut input, false, 20), 0);
    }
    #[test]
    fn a_new_click_counts_even_if_the_release_was_never_seen() {
        let gun = revolver(0.2);
        let mut input = ClientGunInputState::default();
        assert_eq!(shots(&gun, &mut input, true, 5), 1);
        input.charge_trigger_edge = true;
        assert_eq!(shots(&gun, &mut input, true, 5), 1);
    }
}
