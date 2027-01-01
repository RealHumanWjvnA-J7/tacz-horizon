//! The local player's gun handling, ported from TaCZ's `client.gameplay` and `client.input`.
//!
//! The client acts at once and shows it at once; the server is told, decides for itself, and tells
//! back how its own gun stands ([`Told`]). What keeps the two together is the state lock
//! (`LocalPlayerDataHolder.clientStateLock`): one thing at a time is done with a gun, and the next
//! may begin only when the server is through with the last.
//!
//! Nothing here draws, plays or sends. Every call returns what is to be done ([`Act`]), and
//! `hooks.rs` does it.

pub mod hooks;
#[cfg(test)]
mod tests;

pub use crate::gun_fsm::aux_actions::Strike;
use crate::gun_fsm::aux_actions::blow_of;
use crate::gun_fsm::item_state::GunItemState;
use crate::gun_fsm::shoot::{burst_bpm_interval_ms, burst_min_interval_ms, rpm_to_interval_ms_with_heat};
use crate::gun_fsm::shooter_state::ReloadState;
use crate::gunpack::ResourceId;
use crate::gunpack::gun_data::{BoltType, ChargingData, ChargingMode, FireMode, GunData};
use crate::gunpack::store::GunPackStore;
use std::collections::VecDeque;

/// A lock whose answer doesn't come lets go after this long.
const LOCK_TIMEOUT_MS: i64 = 250;
/// How long a reload asked for too soon is kept. TaCZ drops it.
const WISH_MS: i64 = 1500;

/// How the server says this player's gun stands (`ModSyncedEntityData`). Times are what is left, in
/// milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Told {
    pub shoot_ms: i64,
    pub draw_ms: i64,
    pub melee_ms: i64,
    pub bolting: bool,
    pub reload: ReloadState,
    pub aiming: bool,
    pub sprint_s: f32,
    /// Shots it has heard of, taken or not.
    pub heard: u32,
}

/// The gun in the player's hand, and what they carry for it.
#[derive(Clone, Copy)]
pub struct Held<'a> {
    pub item: &'a GunItemState,
    pub gun: &'a GunData,
    pub store: &'a GunPackStore,
    /// With its attachments.
    pub rpm: u32,
    pub max_ammo: u32,
    /// Rounds in the inventory, or the gun's dummy ammo.
    pub reserve: u32,
    /// Creative players need no ammo to reload.
    pub free_reserve: bool,
}
/// More shots than this are never on their way: the count began anew.
const UNHEARD: u32 = 40;
impl Held<'_> {
    fn chambered(&self) -> bool {
        self.item.has_bullet_in_barrel && self.gun.bolt != BoltType::OpenBolt
    }
    fn fed(&self) -> bool {
        self.gun.reload.fed_from_inventory()
    }
    fn rounds(&self) -> u32 {
        let own = if !self.fed() {
            self.item.ammo_count
        } else if self.free_reserve {
            u32::MAX / 2
        } else {
            self.reserve
        };
        own + u32::from(self.chambered())
    }
    /// By which reloads and inspections choose their empty form.
    fn looks_empty(&self) -> bool {
        match self.gun.bolt {
            BoltType::OpenBolt => self.rounds() == 0,
            _ => !self.item.has_bullet_in_barrel,
        }
    }
    /// `AbstractGunItem.canReload`.
    fn can_reload(&self) -> bool {
        self.item.ammo_count < self.max_ammo
            && !self.fed()
            && (self.gun.reload.infinite || self.reserve > 0)
    }
    fn interval_ms(&self) -> i64 {
        match self.item.fire_mode {
            FireMode::Burst => burst_min_interval_ms(self.gun, self.rpm),
            _ => rpm_to_interval_ms_with_heat(self.rpm, self.gun, self.item),
        }
    }
    fn charging(&self) -> Option<&ChargingData> {
        self.gun.charging_for(self.item.fire_mode)
    }
    fn overheated(&self) -> bool {
        self.gun.heat.is_some() && self.item.overheated
    }
    /// How it strikes: with what is on its muzzle, else its stock, else as the gun does.
    fn strike(&self) -> Option<Strike> {
        blow_of(self.gun, self.item, Some(self.store)).map(|b| b.kind)
    }
}

/// What the gun's animation script is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Reload { empty: bool },
    CancelReload,
    Bolt,
    Melee(Strike),
    Inspect { empty: bool },
    BreakInspect,
    FireSelect,
}
/// Something to be done, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    // The server is told.
    TellShoot { timestamp: i64, charge: f32 },
    TellReload,
    TellCancelReload,
    TellBolt,
    TellAim(bool),
    TellFireSelect,
    TellMelee,
    TellCrawl(bool),
    TellUnload,
    TellZoom,
    TellDraw,
    // And the player is shown.
    /// A shot leaves the gun: animation, sound, recoil, flash.
    Shot(ResourceId),
    Cue(Cue),
    Sound(&'static str),
    StopSounds,
    /// The line over the hotbar.
    Say(&'static str),
}

/// What the state lock waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// Nothing: held for its time (unloading).
    Timed,
    Shoot,
    Draw,
    Reload,
    Bolt,
    Melee,
}
impl Wait {
    fn met(self, told: &Told) -> bool {
        match self {
            Wait::Timed => false,
            Wait::Shoot => told.shoot_ms > 0,
            Wait::Draw => told.draw_ms > 0,
            Wait::Reload => told.reload.is_reloading(),
            Wait::Bolt => told.bolting,
            Wait::Melee => told.melee_ms > 0,
        }
    }
}
/// Why a gun doesn't fire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    CoolDown,
    Reloading,
    Drawing,
    Bolting,
    Melee,
    Sprinting,
    NoAmmo,
    Overheated,
    NeedsBolt,
}

/// One round of a trigger pull that is still to leave.
#[derive(Clone, Copy, Debug)]
struct Due {
    at_ms: i64,
    charge: f32,
    /// The server is told of the first only, and fires the rest of a burst itself.
    first: bool,
}

/// How a button stands, as the game reads it once a tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Button {
    pub down: bool,
    /// Pressed since the last tick, held on or not.
    pub pressed: bool,
}
impl Button {
    pub fn read(&mut self, down: bool, clicks: u32) {
        self.pressed |= clicks > 0 || down && !self.down;
        self.down = down;
    }
    pub fn let_go(&mut self) {
        *self = Self::default();
    }
}

/// `LocalPlayerDataHolder`, `ShootKey` and what the keys last did.
#[derive(Clone, Debug)]
pub struct LocalGun {
    pub told: Told,
    /// Shots are timed from here, so that the two computers' clocks needn't agree.
    pub base_ms: i64,
    /// When the last shot left. A shot that is due has left already here.
    pub shoot_ms: i64,
    pub last_shoot_ms: i64,
    pub charge: f32,
    pub charging: bool,
    locked: bool,
    wait: Option<Wait>,
    lock_ms: i64,
    reload_starting: bool,
    bolting: bool,
    pub aiming: bool,
    pub crawling: bool,
    crawl_wait: u32,
    /// While the last gun is put away this lies ahead.
    draw_ms: i64,
    due: VecDeque<Due>,
    /// Shots told of so far.
    sent: u32,
    /// This pull of the trigger has fired: a gun that doesn't go on waits for the next.
    fired: bool,
    dry_ready: bool,
    pub trigger: Button,
    pub sights: Button,
    /// When the trigger was last pulled, and a reload last begun.
    pulled_ms: i64,
    reload_ms: i64,
    sprint_key: bool,
    sprint_rest: u8,
    cancelled: bool,
    wish_until_ms: i64,
    /// Not until the player reloads or shoots: they have just unloaded it.
    no_auto_reload: bool,
    ticks: u64,
    /// Firing keeps the player from sprinting.
    pub stop_sprint: bool,
    pub interact: crate::interact::Interact,
    /// Keys that were down at the last tick.
    pub keys: Vec<&'static str>,
    /// Done by a hook that can't send: for the next one that can.
    pub later: Vec<Act>,
}
impl Default for LocalGun {
    fn default() -> Self {
        Self {
            told: Told::default(),
            base_ms: 0,
            shoot_ms: -1,
            last_shoot_ms: -1,
            charge: 0.0,
            charging: false,
            locked: false,
            wait: None,
            lock_ms: -1,
            reload_starting: false,
            bolting: false,
            aiming: false,
            crawling: false,
            crawl_wait: 0,
            draw_ms: -1,
            due: VecDeque::new(),
            sent: 0,
            fired: false,
            dry_ready: true,
            trigger: Button::default(),
            sights: Button::default(),
            pulled_ms: -1,
            reload_ms: -1,
            sprint_key: false,
            sprint_rest: 0,
            cancelled: false,
            wish_until_ms: -1,
            no_auto_reload: false,
            ticks: 0,
            stop_sprint: false,
            interact: Default::default(),
            keys: Vec::new(),
            later: Vec::new(),
        }
    }
}

/// How the player themself stands.
#[derive(Clone, Copy, Debug, Default)]
pub struct Body {
    /// No screen is open.
    pub playing: bool,
    pub on_ground: bool,
    pub sprinting: bool,
    /// They live, ride nothing, and the rules and the gun let them lie down.
    pub can_crawl: bool,
}

impl LocalGun {
    /// Another world, or the player rose again.
    pub fn reset(&mut self) {
        *self = Self { base_ms: self.base_ms, ..Self::default() };
    }

    fn lock(&mut self, now: i64, wait: Wait) {
        (self.locked, self.lock_ms, self.wait) = (true, now, Some(wait));
    }
    fn unloading(&self) -> bool {
        self.locked && self.wait == Some(Wait::Timed)
    }
    /// Whether anything else may begin.
    pub fn busy(&self) -> bool {
        self.locked || self.charging
    }
    /// `tickStateLock`: lets go once the server has taken note, and is through with it.
    fn tick_lock(&mut self, now: i64) {
        let fresh = (0..LOCK_TIMEOUT_MS).contains(&(now - self.lock_ms));
        if fresh && self.wait.is_some_and(|w| !w.met(&self.told)) {
            return;
        }
        self.wait = None;
        let t = &self.told;
        if t.reload.is_reloading() {
            self.reload_starting = true;
            return;
        }
        if t.shoot_ms > 0 || t.draw_ms > 0 || t.bolting || t.melee_ms > 0 {
            return;
        }
        (self.locked, self.reload_starting) = (false, false);
    }

    /// Another gun, or none, came to hand. `put_away_s`: how long the last one takes to put away.
    /// Returns for how long that is still to be shown, in milliseconds.
    pub fn draw(&mut self, now: i64, put_away_s: f32, acts: &mut Vec<Act>) -> i64 {
        self.no_auto_reload = false;
        self.lock(now, Wait::Draw);
        self.due.clear();
        (self.shoot_ms, self.last_shoot_ms) = (-1, -1);
        (self.charge, self.charging) = (0.0, false);
        self.aiming = false;
        (self.bolting, self.reload_starting) = (false, false);
        self.wish_until_ms = -1;
        // A gun only half drawn is as quickly put away again.
        let shown = if self.draw_ms < 0 { 0 } else { now - self.draw_ms };
        let away = if shown >= 0 {
            let away = shown.min((put_away_s.max(0.0) * 1000.0) as i64);
            self.draw_ms = now + away;
            away
        } else {
            -shown
        };
        acts.push(Act::TellDraw);
        away
    }

    // --- Aiming -------------------------------------------------------------------------------

    fn no_aim(&self, h: &Held<'_>) -> bool {
        let reloads = self.told.reload.is_reloading() || self.reload_starting;
        self.unloading()
            || h.gun.force_aim_exit_on_reload && reloads
            || h.gun.force_aim_exit_on_bolt && (self.bolting || self.told.bolting)
    }
    fn aim(&mut self, h: &Held<'_>, want: bool, acts: &mut Vec<Act>) {
        let aim = want && !self.no_aim(h);
        if aim != self.aiming || !want {
            self.aiming = aim;
            acts.push(Act::TellAim(aim));
        }
    }
    /// The button for the sights, held or by a press each way.
    fn sights(&mut self, now: i64, h: &Held<'_>, hold: bool, acts: &mut Vec<Act>) {
        let pressed = std::mem::take(&mut self.sights.pressed);
        if now < self.draw_ms || self.no_aim(h) {
            // Not while the last gun is put away, nor through a reload that needs both hands.
            if self.aiming {
                self.aim(h, false, acts);
            }
            return;
        }
        let want = if hold { self.sights.down } else { self.aiming ^ pressed };
        if want != self.aiming {
            self.aim(h, want, acts);
        }
    }

    // --- Firing -------------------------------------------------------------------------------

    /// The rounds left, less those of shots that the ammo shown doesn't count yet.
    fn rounds_left(&mut self, h: &Held<'_>) -> u32 {
        let mut under_way = self.sent.wrapping_sub(self.told.heard);
        if under_way > UNHEARD {
            (self.sent, under_way) = (self.told.heard, 0);
        }
        h.rounds().saturating_sub(under_way)
    }

    /// What is left of the wait after a shot.
    pub fn cool_down(&self, now: i64, h: &Held<'_>) -> i64 {
        if self.shoot_ms < 0 {
            return 0;
        }
        (h.interval_ms() - (now - self.shoot_ms)).max(0)
    }
    /// `LocalPlayerShoot.preCheck`.
    fn refusal(&mut self, now: i64, h: &Held<'_>, click: bool, acts: &mut Vec<Act>) -> Option<No> {
        let t = self.told;
        if t.reload.is_reloading() {
            return Some(No::Reloading);
        }
        if t.draw_ms != 0 {
            return Some(No::Drawing);
        }
        if t.bolting {
            return Some(No::Bolting);
        }
        if t.melee_ms != 0 {
            return Some(No::Melee);
        }
        let left = self.rounds_left(h);
        if h.gun.bolt == BoltType::ManualAction && left < h.rounds() {
            // The round shown in the chamber is the one that has just gone.
            return Some(No::NeedsBolt);
        }
        let no = if left == 0 {
            Some(No::NoAmmo)
        } else {
            h.overheated().then_some(No::Overheated)
        };
        if no.is_some() {
            if click && std::mem::take(&mut self.dry_ready) {
                acts.push(Act::Sound("dry_fire"));
            }
            return no;
        }
        if h.gun.bolt == BoltType::ManualAction && !h.chambered() {
            self.bolt(now, h, acts);
            return Some(No::NeedsBolt);
        }
        None
    }
    /// Winds up a trigger or hammer that has to be. Whether the gun fires now.
    fn wind(&mut self, now: i64, h: &Held<'_>, pull: bool, acts: &mut Vec<Act>) -> bool {
        self.charging = false;
        let Some(c) = h.charging() else {
            self.charge = 0.0;
            return pull;
        };
        let cool = c.charge_during_cooldown || self.cool_down(now, h) < 50;
        let can = cool && self.refusal(now, h, pull, acts).is_none();
        let up = (self.charge + c.increase_per_tick).min(c.max_charge);
        let winds = can
            && match c.mode {
                ChargingMode::Auto | ChargingMode::Hold => pull,
                ChargingMode::Delay => pull || self.charge > 0.0,
            };
        if winds {
            (self.charging, self.charge) = (true, up);
            return c.mode != ChargingMode::Hold && self.charge >= c.max_charge;
        }
        // One that is held is let fly by letting go.
        if c.mode == ChargingMode::Hold && cool && self.charge >= c.fire_threshold {
            return true;
        }
        self.charge = (self.charge - c.decrease_per_tick).max(0.0);
        false
    }
    /// `LocalPlayerShoot.shoot`: the shot leaves when the gun has cooled down, within this tick.
    fn shoot(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) -> Result<(), No> {
        if !self.due.is_empty() && self.due.iter().any(|d| d.first) {
            return Err(No::CoolDown);
        }
        // A gun that is just being drawn, say, isn't fired over it.
        if self.locked && self.wait.is_some_and(|w| w != Wait::Shoot) {
            return Err(No::Drawing);
        }
        let cool = self.cool_down(now, h);
        if cool >= 50 {
            return Err(No::CoolDown);
        }
        if let Some(no) = self.refusal(now, h, true, acts) {
            return Err(no);
        }
        if self.told.sprint_s > 0.0 {
            return Err(No::Sprinting);
        }
        self.lock(now, Wait::Shoot);
        let burst = h.item.fire_mode == FireMode::Burst;
        let most = if burst { h.gun.burst_data.map_or(3, |b| b.count).max(1) } else { 1 };
        let every = if burst { burst_bpm_interval_ms(h.gun, h.rpm) } else { 0 };
        let rounds = if h.gun.reload.infinite { most } else { most.min(self.rounds_left(h)) };
        for n in 0..rounds {
            let at_ms = now + cool + i64::from(n) * every;
            self.due.push_back(Due { at_ms, charge: self.charge, first: n == 0 });
        }
        if let Some(c) = h.charging() {
            self.charge = match c.mode {
                ChargingMode::Delay => 0.0,
                _ => (self.charge - c.decrease_on_fire).max(0.0),
            };
        }
        Ok(())
    }
    /// Lets the shots go that are due. As often as a frame is drawn, so that a gun fires as fast as
    /// it should and not as the ticks fall.
    pub fn frame(&mut self, now: i64, h: Option<&Held<'_>>, acts: &mut Vec<Act>) {
        while let Some(d) = self.due.front().copied().filter(|d| d.at_ms <= now) {
            let gone = h.is_none_or(|h| h.overheated()) || self.unloading();
            let other = d.first && self.locked && self.wait.is_some_and(|w| w != Wait::Shoot);
            let Some(h) = h.filter(|_| !gone && !other) else {
                self.due.clear();
                return;
            };
            self.due.pop_front();
            if d.first {
                self.last_shoot_ms = self.shoot_ms;
                self.shoot_ms = d.at_ms;
                self.sent = self.sent.wrapping_add(1);
                let timestamp = d.at_ms - self.base_ms;
                acts.push(Act::TellShoot { timestamp, charge: d.charge });
            }
            acts.push(Act::Shot(h.item.gun_id.clone()));
        }
    }
    pub fn shot_due(&self, now: i64) -> bool {
        self.due.front().is_some_and(|d| d.at_ms <= now)
    }
    /// `ShootKey.autoShoot`, once a tick.
    fn pull(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) {
        let pressed = std::mem::take(&mut self.trigger.pressed);
        // A click shorter than a tick is a pull all the same.
        let down = self.trigger.down || pressed;
        if pressed {
            (self.pulled_ms, self.fired) = (now, false);
        }
        if self.unloading() {
            return;
        }
        let burst = h.gun.burst_data.is_some_and(|b| b.continuous_shoot);
        let goes_on = match h.item.fire_mode {
            FireMode::Auto => true,
            FireMode::Burst => burst,
            _ => false,
        };
        let pull = down && (goes_on || !self.fired);
        if pull {
            self.no_auto_reload = false;
            self.stop_reload(acts);
        }
        if self.wind(now, h, pull, acts) {
            self.stop_sprint = true;
            if (goes_on || !self.fired) && self.shoot(now, h, acts).is_ok() {
                self.fired = true;
            }
        }
        if down {
            self.stop_sprint = true;
        }
        if !self.trigger.down {
            (self.fired, self.dry_ready) = (false, true);
        }
    }

    // --- Reloading and bolting ----------------------------------------------------------------

    /// The player asks for a reload. Asked for a moment too soon, it comes when the gun is ready.
    pub fn ask_reload(&mut self, now: i64) {
        self.no_auto_reload = false;
        self.wish_until_ms = now + WISH_MS;
    }
    fn reload(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) {
        if h.fed() {
            self.wish_until_ms = -1;
            return;
        }
        if self.busy() || self.bolting {
            return;
        }
        self.wish_until_ms = -1;
        if !h.free_reserve && !h.can_reload() {
            return;
        }
        self.lock(now, Wait::Reload);
        self.reload_starting = true;
        self.charge = 0.0;
        (self.reload_ms, self.cancelled) = (now, false);
        acts.push(Act::TellReload);
        if h.gun.force_aim_exit_on_reload {
            self.aim(h, false, acts);
        }
        let empty = h.looks_empty();
        acts.push(Act::StopSounds);
        acts.push(Act::Sound(if empty { "reload_empty" } else { "reload_tactical" }));
        acts.push(Act::Cue(Cue::Reload { empty }));
    }
    /// The trigger, or a sprint, ends a reload that goes round by round after the one in hand. It
    /// has to come after the reload did: a trigger still held from the last shot, or a sprint that
    /// the reload interrupts, doesn't mean to end it.
    fn stop_reload(&mut self, acts: &mut Vec<Act>) {
        if self.told.reload.is_reloading() && self.pulled_ms > self.reload_ms && !self.cancelled {
            self.cancelled = true;
            acts.push(Act::TellCancelReload);
            acts.push(Act::Cue(Cue::CancelReload));
        }
    }
    /// The sprint key with a step forward, once a tick.
    pub fn sprint_key(&mut self, now: i64, down: bool) {
        if down && self.sprint_rest >= 5 {
            self.pulled_ms = now;
            self.sprint_key = true;
        }
        self.sprint_rest = if down { 0 } else { self.sprint_rest.saturating_add(1) };
    }

    fn bolt(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) {
        if self.busy() || self.bolting {
            return;
        }
        let needs = h.gun.bolt == BoltType::ManualAction && !h.chambered();
        if !needs || h.rounds() == 0 && !h.gun.reload.infinite {
            return;
        }
        self.lock(now, Wait::Bolt);
        self.bolting = true;
        acts.push(Act::TellBolt);
        acts.push(Act::StopSounds);
        acts.push(Act::Sound("bolt"));
        acts.push(Act::Cue(Cue::Bolt));
        if h.gun.force_aim_exit_on_bolt {
            self.aim(h, false, acts);
        }
    }
    fn auto_bolt(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) {
        self.bolt(now, h, acts);
        // Done once the round is seen in the chamber. A server that didn't take it is asked again.
        if self.bolting && (h.item.has_bullet_in_barrel || !self.locked) {
            self.bolting = false;
        }
    }

    // --- The other keys -----------------------------------------------------------------------

    pub fn melee(&mut self, now: i64, h: &Held<'_>, acts: &mut Vec<Act>) {
        if self.aiming || self.busy() {
            return;
        }
        let Some(strike) = h.strike() else { return };
        self.lock(now, Wait::Melee);
        acts.push(Act::Sound(strike.sound()));
        acts.push(Act::TellMelee);
        acts.push(Act::Cue(Cue::Melee(strike)));
    }
    pub fn inspect(&mut self, h: &Held<'_>, acts: &mut Vec<Act>) {
        if self.busy() {
            return;
        }
        let empty = h.looks_empty();
        acts.push(Act::StopSounds);
        acts.push(Act::Sound(if empty { "inspect_empty" } else { "inspect" }));
        acts.push(Act::Cue(Cue::Inspect { empty }));
    }
    pub fn fire_select(&mut self, acts: &mut Vec<Act>) {
        if self.busy() {
            return;
        }
        acts.push(Act::Sound("fire_select"));
        acts.push(Act::TellFireSelect);
        acts.push(Act::Cue(Cue::FireSelect));
    }
    pub fn zoom(&mut self, acts: &mut Vec<Act>) {
        if self.aiming {
            acts.push(Act::TellZoom);
        }
    }
    pub fn unload(&mut self, now: i64, h: &Held<'_>, body: &Body, aimed: f32, acts: &mut Vec<Act>) {
        let t = self.told;
        let idle = !self.busy() && !self.bolting && !self.reload_starting && self.due.is_empty();
        let told_idle = !t.reload.is_reloading()
            && !t.bolting
            && (t.shoot_ms, t.draw_ms, t.melee_ms) == (0, 0, 0)
            && t.sprint_s <= 0.0
            && self.cool_down(now, h) == 0;
        if !body.playing || !idle || !told_idle || self.aiming || aimed > 0.0 || body.sprinting {
            acts.push(Act::Say("message.tacz.unload.cannot"));
            return;
        }
        if h.gun.reload.infinite || h.fed() || h.gun.script.is_some() && !h.gun.allow_ammo_unload {
            acts.push(Act::Say("message.tacz.unload.unsupported"));
            return;
        }
        if h.rounds() == 0 {
            acts.push(Act::Say("message.tacz.unload.no_ammo"));
            return;
        }
        self.lock(now, Wait::Timed);
        self.no_auto_reload = true;
        self.charge = 0.0;
        acts.push(Act::StopSounds);
        acts.push(Act::Cue(Cue::BreakInspect));
        acts.push(Act::TellUnload);
    }
    pub fn crawl(&mut self, want: bool, body: &Body, acts: &mut Vec<Act>) {
        let can = body.playing && body.can_crawl && body.on_ground;
        if want == self.crawling || want && (self.crawl_wait > 0 || !can) {
            return;
        }
        if want {
            self.crawl_wait = 10;
        }
        self.crawling = want;
        acts.push(Act::TellCrawl(want));
    }

    /// The client's tick, in TaCZ's order: the player's own first, then the keys that are held.
    pub fn tick(
        &mut self,
        now: i64,
        h: Option<&Held<'_>>,
        body: &Body,
        rules: Rules,
        acts: &mut Vec<Act>,
    ) {
        self.ticks += 1;
        self.stop_sprint = false;
        self.crawl_wait = self.crawl_wait.saturating_sub(1);
        if self.crawling && !(body.can_crawl && body.on_ground) {
            self.crawl(false, body, acts);
        }
        self.tick_lock(now);
        let Some(h) = h else {
            (self.charge, self.charging, self.bolting) = (0.0, false, false);
            self.aiming = false;
            self.due.clear();
            self.trigger.pressed = false;
            self.sights.pressed = false;
            return;
        };
        self.frame(now, Some(h), acts);
        self.auto_bolt(now, h, acts);
        if !body.playing {
            self.trigger.let_go();
            self.sights.let_go();
            if self.aiming {
                self.aim(h, false, acts);
            }
            return;
        }
        if std::mem::take(&mut self.sprint_key) {
            self.stop_reload(acts);
        }
        let empty = h.rounds() == 0 && !h.fed();
        if rules.auto_reload && empty && !self.no_auto_reload && self.ticks.is_multiple_of(5) {
            self.reload(now, h, acts);
        } else if now < self.wish_until_ms {
            self.reload(now, h, acts);
        }
        self.sights(now, h, rules.hold_to_aim, acts);
        self.pull(now, h, acts);
        // Due at once, it needn't wait for the frame.
        self.frame(now, Some(h), acts);
    }
    /// Whether this player may sprint (`LocalPlayerSprint`).
    pub fn may_sprint(&self) -> bool {
        let r = self.told.reload;
        !(self.told.aiming || self.aiming || self.stop_sprint || r.is_reloading() && !r.is_finishing())
    }
}

/// This player's own settings.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub hold_to_aim: bool,
    pub auto_reload: bool,
}
