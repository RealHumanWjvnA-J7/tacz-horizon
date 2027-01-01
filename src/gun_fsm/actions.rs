//! What a player's gun does on the server when they act, and in every tick: by the gun's own script
//! where it has one, else by the built-in rules (`entity.shooter`, `ModernKineticGunItem`).

use crate::gun_fsm::attachment_cache::AttachmentCacheProperty;
use crate::gun_fsm::item_state::GunItemState;
use crate::gun_fsm::reload_bolt::{effective_max_ammo, mag_extend_level, resolved_bolt_times};
use crate::gun_fsm::script::{GunScripts, ScriptInput};
use crate::gun_fsm::service::{FsmOutput, GunFsmService, ShooterTickInput};
use crate::gun_fsm::shoot::ShootResult;
use crate::gun_fsm::shooter_state::ShooterState;
use crate::gunpack::gun_data::{BoltType, GunData};
use crate::gunpack::store::GunPackStore;

/// One player's gun at one moment.
pub struct Turn<'a> {
    pub fsm: &'a GunFsmService,
    /// None when no script can run: the built-in rules then stand in.
    pub scripts: Option<&'a mut GunScripts>,
    pub store: &'a GunPackStore,
    pub gun: &'a GunData,
    pub cache: &'a AttachmentCacheProperty,
    /// The scripts' name for the player.
    pub shooter: u64,
    pub now_ms: i64,
    /// Rounds they carry for it.
    pub reserve: u32,
    pub health: f32,
    pub creative: bool,
    /// Shots cost them nothing.
    pub free: bool,
}
impl<'a> Turn<'a> {
    fn input(&self, item: &GunItemState) -> ScriptInput<'a> {
        ScriptInput {
            shooter: self.shooter,
            now_ms: self.now_ms,
            reserve: self.reserve,
            health: self.health,
            reloading_consumes: !self.creative,
            shooting_consumes: !self.free,
            max_ammo: effective_max_ammo(self.gun, item, Some(self.store)),
            mag_level: mag_extend_level(self.gun, item, Some(self.store)),
            gun: self.gun,
            cache: self.cache,
        }
    }
    fn top_up(&self, item: &mut GunItemState) {
        if self.free && !self.gun.reload.fed_from_inventory() {
            item.ammo_count = effective_max_ammo(self.gun, item, Some(self.store));
            item.has_bullet_in_barrel |= self.gun.bolt != BoltType::OpenBolt;
        }
    }

    fn touch_up(
        &mut self,
        item: &mut GunItemState,
        state: &mut ShooterState,
        out: &mut [FsmOutput],
        first: bool,
    ) {
        let input = self.input(item);
        if let (Some(s), Some(_)) = (&mut self.scripts, &self.gun.script) {
            s.touch_up(&input, item, state, out, first);
        }
    }

    pub fn shoot(
        &mut self,
        timestamp: i64,
        charge: f32,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> (ShootResult, Vec<FsmOutput>) {
        state.heard = state.heard.wrapping_add(1);
        if self.free && item.ammo_count == 0 {
            self.top_up(item);
        }
        // A gun fed from the inventory has what is carried for a magazine.
        let fed = self.gun.reload.fed_from_inventory();
        let lent = if self.gun.bolt == BoltType::ManualAction { 0 } else { self.reserve.min(1) };
        if fed {
            item.ammo_count = lent;
        }
        state.charge_progress = charge;
        let input = self.input(item);
        let shot = match (&mut self.scripts, &self.gun.script) {
            (Some(s), Some(_)) => s.fire(self.fsm, timestamp, &input, item, state),
            _ => None,
        };
        let (res, mut out) = shot.unwrap_or_else(|| {
            self.fsm.try_shoot(self.now_ms, timestamp, self.gun, self.cache, item, state)
        });
        if res == ShootResult::Success {
            self.touch_up(item, state, &mut out, true);
        }
        if fed {
            let used = lent.saturating_sub(item.ammo_count);
            item.ammo_count = 0;
            if res == ShootResult::Success && used > 0 {
                out.push(FsmOutput::ConsumeAmmo { ammo_id: self.gun.ammo.clone(), count: used });
            }
        }
        self.top_up(item);
        (res, out)
    }

    pub fn reload(&mut self, item: &mut GunItemState, state: &mut ShooterState) -> Vec<FsmOutput> {
        if self.gun.reload.fed_from_inventory() {
            return Vec::new();
        }
        let (now, rpm, store) = (self.now_ms, self.cache.rpm, Some(self.store));
        let (_, mut out) =
            self.fsm.try_reload(now, self.reserve, rpm, self.gun, store, item, self.creative, state);
        let input = self.input(item);
        if let (Some(s), Some(_), false) = (&mut self.scripts, &self.gun.script, out.is_empty()) {
            let mut more = Vec::new();
            if !s.start_reload(&input, item, state, &mut more) {
                out.clear();
            }
            out.extend(more);
        }
        out
    }
    /// Only a script can stop a reload: a magazine that is out has to go in.
    pub fn cancel_reload(&mut self, item: &mut GunItemState, state: &mut ShooterState) -> Vec<FsmOutput> {
        let input = self.input(item);
        match (&mut self.scripts, &self.gun.script) {
            (Some(s), Some(_)) => s.interrupt_reload(&input, item, state),
            _ => Vec::new(),
        }
    }
    /// The script's own way to empty the gun.
    pub fn unload(&mut self, item: &mut GunItemState, state: &mut ShooterState) -> Vec<FsmOutput> {
        let input = self.input(item);
        match &mut self.scripts {
            Some(s) => s.unload(&input, item, state),
            None => Vec::new(),
        }
    }
    pub fn bolt(&mut self, item: &mut GunItemState, state: &mut ShooterState) -> Vec<FsmOutput> {
        let (now, rpm) = (self.now_ms, self.cache.rpm);
        let (_, mut out) = self.fsm.try_bolt(now, rpm, self.reserve, self.gun, item, state);
        let input = self.input(item);
        if let (Some(s), Some(_), false) = (&mut self.scripts, &self.gun.script, out.is_empty())
            && !s.start_bolt(&input, item, state)
        {
            out.clear();
        }
        out
    }

    /// `LivingEntityMixin.onTickServerSide`.
    pub fn tick(
        &mut self,
        sprinting: bool,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Vec<FsmOutput> {
        let (bolt_feed_time_s, bolt_action_time_s) = resolved_bolt_times(self.gun);
        let mut out = Vec::new();
        let mut tick = ShooterTickInput {
            now_ms: self.now_ms,
            is_sprinting: sprinting,
            available_reserve_ammo: self.reserve,
            bolt_feed_time_s,
            bolt_action_time_s,
            ..ShooterTickInput::default()
        };
        let input = self.input(item);
        if let (Some(s), Some(_)) = (&mut self.scripts, &self.gun.script) {
            s.tasks(&input, item, state);
            if let Some(o) = s.tick_reload(&input, item, state) {
                tick.reload_done = true;
                out.extend(o);
            }
            if let Some(o) = s.tick_bolt(&input, item, state) {
                tick.bolt_done = true;
                out.extend(o);
            }
            tick.heat_done = s.tick_heat(&input, item, state);
        }
        let store = Some(self.store);
        out.extend(self.fsm.tick_shooter(tick, self.gun, self.cache, store, item, state));
        self.touch_up(item, state, &mut out, false);
        self.top_up(item);
        out
    }
}
