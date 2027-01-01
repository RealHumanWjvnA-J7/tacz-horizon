//! Reads the player and their keys for [`LocalGun`], and does what it says.

use super::{Act, Body, Cue, Held, Rules, Strike};
use crate::client_render::ClientRenderState;
use crate::client_render::now_millis;
use crate::gun_fsm::attachment_cache::AttachmentCacheProperty;
use crate::gun_fsm::input as keys;
use crate::gun_fsm::item_state::GunItemState;
use crate::gun_fsm::reload_bolt::effective_max_ammo;
use crate::gunpack::ResourceId;
use crate::gunpack::store::GunPackStore;
use crate::network::packets::*;
use crate::{MOD_ID, TaczMod, config, local_player_is_creative};
use mod_api::{ClientHost, MovementInputV2Event, Text};

/// Which gun is in hand, and in which slot: another of the same kind is another gun.
pub type HandKey = (usize, ResourceId);

impl TaczMod {
    /// The gun in hand as [`LocalGun`](super::LocalGun) wants it.
    fn with_held<R>(
        &self,
        host: &dyn ClientHost,
        f: impl FnOnce(Option<&Held<'_>>) -> R,
    ) -> R {
        let store = self.runtime.store.load_full();
        let item = self.held_gun_item_state(host);
        let gun = item.as_ref().and_then(|i| store.get_gun_data(&i.gun_id));
        let (Some(item), Some(gun)) = (&item, gun) else {
            return f(None);
        };
        let rpm = AttachmentCacheProperty::recompute(gun, item, &store).rpm;
        let reserve = if item.uses_dummy_ammo() {
            item.dummy_ammo
        } else {
            self.count_reserve_ammo(host, &gun.ammo)
        };
        f(Some(&Held {
            item,
            gun,
            store: &store,
            rpm: rpm.max(1),
            max_ammo: effective_max_ammo(gun, item, Some(&store)),
            reserve,
            free_reserve: local_player_is_creative(host),
        }))
    }
    fn body(&self, host: &dyn ClientHost, held: Option<&Held<'_>>) -> Body {
        let Some(p) = host.local_player() else {
            return Body::default();
        };
        let e = p.entity();
        let alive = e.is_alive(host) != Some(false) && p.is_spectator(host) != Some(true);
        let flies = p.abilities(host).is_some_and(|a| a.flying);
        let dry = e.is_in_water(host) != Some(true) && e.is_passenger(host) != Some(true);
        Body {
            playing: host.playing() && alive,
            on_ground: !flies && e.on_ground(host).unwrap_or(true),
            sprinting: e.is_sprinting(host) == Some(true),
            can_crawl: alive
                && dry
                && config::ENABLE_CRAWL.get()
                && held.map_or(!self.holding_gun_item(host) && config::CRAWL_WITHOUT_GUN.get(), |h| h.gun.can_crawl),
        }
    }

    /// The client's tick for the gun in hand.
    pub(crate) fn local_tick(&self, host: &mut dyn ClientHost) {
        let now = now_millis();
        let pressed = self.pressed(host);
        let aimed = self.runtime.client_render.lock().map_or(0.0, |cr| cr.aim_progress);
        let rules = Rules {
            hold_to_aim: config::HOLD_TO_AIM.get(),
            auto_reload: config::AUTO_RELOAD.get(),
        };
        let adjust = self.runtime.client_render.lock().map_or(0.0, |mut cr| {
            std::mem::take(&mut cr.anim_fsm.shoot_interval_adjust_ms)
        });
        let acts = self.with_held(host, |held| {
            let body = self.body(host, held);
            let Ok(mut local) = self.runtime.local.lock() else {
                return Vec::new();
            };
            let mut acts = std::mem::take(&mut local.later);
            if local.shoot_ms > 0 {
                // An animation may have the next shot come sooner or later.
                local.shoot_ms += adjust as i64;
            }
            for key in pressed.iter().filter(|_| body.playing) {
                if *key == keys::KEY_CRAWL && !config::HOLD_TO_CRAWL.get() {
                    let want = !local.crawling;
                    local.crawl(want, &body, &mut acts);
                }
                let Some(h) = held else { continue };
                match *key {
                    keys::KEY_UNLOAD => local.unload(now, h, &body, aimed, &mut acts),
                    keys::KEY_RELOAD => local.ask_reload(now),
                    keys::KEY_INSPECT => local.inspect(h, &mut acts),
                    keys::KEY_FIRE_SELECT => local.fire_select(&mut acts),
                    keys::KEY_MELEE => local.melee(now, h, &mut acts),
                    keys::KEY_ZOOM => local.zoom(&mut acts),
                    _ => {}
                }
            }
            if config::HOLD_TO_CRAWL.get() {
                let want = body.playing && local.keys.contains(&keys::KEY_CRAWL);
                local.crawl(want, &body, &mut acts);
            }
            local.tick(now, held, &body, rules, &mut acts);
            acts
        });
        self.perform(host, acts);
        self.show_state(now);
    }
    /// Once a frame: the shots that are due leave.
    pub(crate) fn local_frame(&self, host: &mut dyn ClientHost) {
        let Ok(mut acts) = self.runtime.local.lock().map(|mut l| std::mem::take(&mut l.later)) else {
            return;
        };
        let now = now_millis();
        if self.runtime.local.lock().is_ok_and(|l| l.shot_due(now)) {
            self.with_held(host, |held| {
                if let Ok(mut local) = self.runtime.local.lock() {
                    local.frame(now, held, &mut acts);
                }
            });
        }
        if !acts.is_empty() {
            self.perform(host, acts);
            self.show_state(now);
        }
    }
    /// What the animation script and the renderer ask of the gun handling.
    fn show_state(&self, now: i64) {
        // In this order everywhere.
        let (Ok(mut cr), Ok(local)) = (self.runtime.client_render.lock(), self.runtime.local.lock())
        else {
            return;
        };
        cr.is_aiming = local.aiming;
        let env = &mut cr.anim_fsm.env;
        env.crawl = local.crawling;
        env.charging = local.charging;
        env.charge_progress = f64::from(local.charge);
        env.last_shoot_ms = local.shoot_ms as f64;
        env.real_now_ms = now as f64;
    }

    /// The mod's own keys that went down since the last tick. One that is held gives clicks on and
    /// on; TaCZ hears only the first.
    fn pressed(&self, host: &mut dyn ClientHost) -> Vec<&'static str> {
        const KEYS: [&str; 7] = [
            // Unloading first, so that a reload on the same key doesn't come before it.
            keys::KEY_UNLOAD,
            keys::KEY_RELOAD,
            keys::KEY_INSPECT,
            keys::KEY_FIRE_SELECT,
            keys::KEY_MELEE,
            keys::KEY_ZOOM,
            keys::KEY_CRAWL,
        ];
        let was = self.runtime.local.lock().map(|mut l| std::mem::take(&mut l.keys)).unwrap_or_default();
        let (mut down, mut new) = (Vec::new(), Vec::new());
        for key in KEYS {
            let mut clicked = false;
            while host.consume_click(MOD_ID, key) {
                clicked = true;
            }
            if host.is_down(MOD_ID, key) {
                down.push(key);
            }
            if clicked && !was.contains(&key) {
                new.push(key);
            }
        }
        if let Ok(mut local) = self.runtime.local.lock() {
            local.keys = down;
        }
        new
    }

    pub(crate) fn on_movement_input(&self, event: &mut MovementInputV2Event) {
        if let Ok(mut local) = self.runtime.local.lock() {
            local.sprint_key(now_millis(), event.sprint && event.forward > 0.0);
            event.hold_sprint_off |= !local.may_sprint();
        }
    }

    pub(crate) fn perform(&self, host: &mut dyn ClientHost, acts: Vec<Act>) {
        for act in acts {
            self.act(host, act);
        }
    }
    fn act(&self, host: &mut dyn ClientHost, act: Act) {
        let Some(net) = self.payloads.get() else {
            return;
        };
        let _ = match act {
            Act::TellShoot { timestamp, charge } => {
                let due = self.runtime.client_render.lock().map(|c| c.recoil.subtick_visual_offset());
                let [yaw, pitch] = keys::look_now(host, due.unwrap_or_default());
                let word = ClientMessagePlayerShoot { timestamp, charge_progress: charge, yaw, pitch };
                net.c2s_shoot.send(host, &word)
            }
            Act::TellReload => net.c2s_reload.send(host, &ClientMessageReloadGun { timestamp: 0 }),
            Act::TellCancelReload => net.c2s_cancel_reload.send(host, &ClientMessageCancelReload),
            Act::TellBolt => net.c2s_bolt.send(host, &ClientMessagePlayerBolt),
            Act::TellAim(is_aim) => net.c2s_aim.send(host, &ClientMessagePlayerAim { is_aim }),
            Act::TellFireSelect => net.c2s_fire_select.send(host, &ClientMessagePlayerFireSelect),
            Act::TellMelee => net.c2s_melee.send(host, &ClientMessagePlayerMelee),
            Act::TellCrawl(is_crawl) => net.c2s_crawl.send(host, &ClientMessagePlayerCrawl { is_crawl }),
            Act::TellUnload => net.c2s_unload.send(host, &ClientMessageUnloadGun),
            Act::TellZoom => net.c2s_zoom.send(host, &ClientMessagePlayerZoom),
            Act::TellDraw => net.c2s_draw.send(host, &ClientMessagePlayerDraw { slot: 0 }),
            Act::Shot(gun) => return self.shot(host, &gun),
            Act::Cue(cue) => return self.cue(cue),
            Act::Sound(name) => return self.own_sound(host, name),
            Act::StopSounds => {
                if let Ok(mut cr) = self.runtime.client_render.lock() {
                    cr.sound.stop_interruptible(Some(host));
                }
                return;
            }
            Act::Say(key) => {
                let _ = host.show_action_bar(Text::translate(key, Vec::new()));
                return;
            }
        };
    }
    fn cue(&self, cue: Cue) {
        let Ok(mut cr) = self.runtime.client_render.lock() else {
            return;
        };
        let anim = &mut cr.anim_fsm;
        match cue {
            Cue::Reload { empty } => anim.trigger_reload(empty),
            Cue::CancelReload => anim.trigger_cancel_reload(),
            Cue::Bolt => anim.trigger_bolt(),
            Cue::Melee(strike) => anim.trigger_melee(match strike {
                Strike::Bayonet => "bayonet_muzzle",
                Strike::Stock => "bayonet_stock",
                Strike::Push => "bayonet_push",
            }),
            Cue::Inspect { empty } => anim.trigger_inspect(empty),
            Cue::BreakInspect => {
                anim.cancel_inspect();
            }
            Cue::FireSelect => anim.trigger_fire_select(),
        }
    }
    fn own_sound(&self, host: &mut dyn ClientHost, name: &'static str) {
        let Some(item) = self.held_gun_item_state(host) else {
            return;
        };
        let pitch = match name {
            "dry_fire" | "melee_bayonet" | "melee_stock" | "melee_push" => self.shot_pitch(),
            _ => 1.0,
        };
        self.runtime.play_sound(host, 0, &item.gun_id, name, (1.0, pitch, 16));
    }
    /// 0.9 to 1.025, so that no two shots sound the same.
    fn shot_pitch(&self) -> f32 {
        0.9 + self.runtime.next_rand() as f32 * 0.125
    }
    fn shot(&self, host: &mut dyn ClientHost, gun: &ResourceId) {
        let now = now_millis();
        self.runtime.show_shot(host, gun, now);
        let silent = self.with_held(host, |held| {
            let h = held?;
            let c = AttachmentCacheProperty::recompute(h.gun, h.item, h.store);
            let (loud, quiet) = (h.gun.fire_sound.fire_multiplier, h.gun.fire_sound.silence_multiplier);
            Some((c.use_silence_sound, loud, quiet))
        });
        let (silent, loud, quiet) = silent.unwrap_or((false, 1.0, 1.0));
        use crate::client_render::sound::{effective_volume, gun_fire_sound_distance};
        let reach = gun_fire_sound_distance(silent, loud, quiet);
        let of = (effective_volume(1.0, silent), self.shot_pitch(), reach);
        let name = if silent { "silence" } else { "shoot" };
        self.runtime.play_sound(host, 0, gun, name, of);
    }

    // --- Changing guns ------------------------------------------------------------------------

    /// Notices another gun in hand, or none: puts the last one away and then draws it. A frame or a
    /// tick may be the first to see it.
    pub(crate) fn change_gun(
        &self,
        host: &dyn ClientHost,
        store: &GunPackStore,
        cr: &mut ClientRenderState,
        held: Option<&GunItemState>,
    ) {
        let slot = host.local_player().and_then(|p| p.selected_slot(host)).unwrap_or(0);
        let key = held.map(|h| (slot, h.gun_id.clone()));
        if key == cr.hand {
            self.end_put_away(host, store, cr);
            return;
        }
        let old = std::mem::replace(&mut cr.hand, key).map(|k| k.1);
        let last = cr.last_held_gun.clone();
        let away_s = old.as_ref().and_then(|g| store.get_gun_data(g)).map_or(0.0, |g| g.put_away_time);
        let now = now_millis();
        let away_ms = self.runtime.local.lock().map_or(0, |mut l| {
            let mut acts = Vec::new();
            let ms = l.draw(now, away_s, &mut acts);
            l.later.append(&mut acts);
            ms
        });
        cr.is_aiming = false;
        cr.pending_draw_gun = held.map(|h| h.gun_id.clone());
        if cr.putting_away.is_some() {
            // The one before is still on its way out; the new one waits for the same moment.
            return;
        }
        cr.sound.stop_interruptible(Some(host));
        cr.anim_fsm.put_away_limit_s = Some(away_ms as f32 / 1000.0);
        if let Some(old) = last
            && away_ms > 0
            && cr.anim_fsm.trigger_put_away()
        {
            let disp = cr.assets.resolve_gun_display(store, &old).cloned();
            let (sound, assets) = (&mut cr.sound, &mut cr.assets);
            sound.play_gun_sound(Some(host), assets, disp.as_deref(), "put_away", 1.0, 1.0, true);
            cr.put_away_until_ms = now + away_ms;
            cr.putting_away = Some((old, cr.active_gun_uv_sprite.clone(), cr.last_held_ammo));
            cr.putting_away_mounted = cr.cached_mounted.clone();
            return;
        }
        self.draw_pending(host, store, cr);
    }
    fn end_put_away(&self, host: &dyn ClientHost, store: &GunPackStore, cr: &mut ClientRenderState) {
        if cr.putting_away.is_some() && now_millis() >= cr.put_away_until_ms {
            self.draw_pending(host, store, cr);
        }
    }
    fn draw_pending(&self, host: &dyn ClientHost, store: &GunPackStore, cr: &mut ClientRenderState) {
        cr.putting_away = None;
        cr.putting_away_mounted.clear();
        cr.put_away_until_ms = 0;
        let Some(gun) = cr.pending_draw_gun.take() else {
            cr.last_held_gun = None;
            cr.anim_fsm.reset();
            return;
        };
        if let (Some(item), Some(gd)) = (self.held_gun_item_state(host), store.get_gun_data(&gun)) {
            // The script asks for these as it begins.
            cr.set_held_item_env(&item, effective_max_ammo(gd, &item, Some(store)));
            let carries = self.count_reserve_ammo(host, &gd.ammo) > 0 || local_player_is_creative(host);
            cr.sync_held_gun_env_from_store(store, &item, carries);
        }
        cr.switch_held_gun(Some(host), store, &gun);
        let disp = cr.assets.resolve_gun_display(store, &gun).cloned();
        let (sound, assets) = (&mut cr.sound, &mut cr.assets);
        sound.play_gun_sound(Some(host), assets, disp.as_deref(), "draw", 1.0, 1.0, true);
    }
}
