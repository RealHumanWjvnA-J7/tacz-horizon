//! The held gun's animations: TaCZ's `GunAnimationStateContext` around the pack's own script, which
//! plays every clip (`anim_sm`, `anim_run`).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::anim_run::{Clips, Controller};
use super::anim_sm::{AnimSm, SmEnv};
use super::animation::{BedrockAnimationFile, BoneTransform, turned};
use crate::gunpack::ResourceId;

/// The running Lua state machine, if the gun's script loaded. Without it the gun keeps still.
#[derive(Default)]
pub struct SmSlot(pub Option<AnimSm>);

impl Clone for SmSlot {
    fn clone(&self) -> Self {
        SmSlot(None)
    }
}
impl std::fmt::Debug for SmSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SmSlot({})", if self.0.is_some() { "lua" } else { "none" })
    }
}

/// What the gun is doing, by the clips that play.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GunAnimState {
    #[default]
    Idle,
    Draw,
    PutAway,
    ReloadEmpty,
    ReloadTactical,
    Inspect,
    InspectEmpty,
    Bolt,
    Melee,
}
impl GunAnimState {
    fn of_clip(name: &str) -> Option<Self> {
        let empty = name.contains("empty");
        Some(match name {
            "draw" => Self::Draw,
            n if n.starts_with("put_away") => Self::PutAway,
            n if n.starts_with("reload") && empty => Self::ReloadEmpty,
            n if n.starts_with("reload") => Self::ReloadTactical,
            n if n.starts_with("inspect") && empty => Self::InspectEmpty,
            n if n.starts_with("inspect") => Self::Inspect,
            n if n.starts_with("bolt") => Self::Bolt,
            n if n.starts_with("melee") => Self::Melee,
            _ => return None,
        })
    }
}

/// A push and a turn that the gun's `root` gets on top of its animation: `[x, y, z]` in texels, then
/// degrees about x and y.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nudge {
    pub by: [f32; 3],
    pub turn: [f32; 2],
}

#[derive(Clone, Debug, Default)]
pub struct GunAnimationStateContext {
    pub state: GunAnimState,
    /// The gun is away, or as good as: its time is up.
    pub put_away_done: bool,
    /// Gun data `put_away_time`: the clip is cut off there (some clips are much longer).
    pub put_away_limit_s: Option<f32>,
    put_away_s: f32,
    clips: Arc<Clips>,
    pub sm: SmSlot,
    /// What the scripts ask for (`context:getAmmoCount()` ...).
    pub env: SmEnv,
    /// How far the server says the reload is, once it has told.
    pub told_reload_state: Option<i32>,
    /// Indices of `context:popShellFrom` calls since the last drain.
    pub shell_events: Vec<i64>,
    /// What `context:adjustClientShootInterval` added (ms) since the last drain.
    pub shoot_interval_adjust_ms: f64,
    pub hide_crosshair: bool,
    last_move: String,
    nudge: Nudge,
    /// The clips' number for each of the model's bones.
    bones: Vec<Option<usize>>,
    bound_model: String,
}

impl GunAnimationStateContext {
    /// Starts the gun's script (`entry`, e.g. `tacz:default_state_machine_v2`). False if it can't.
    pub fn attach_state_machine(
        &mut self,
        scripts: &BTreeMap<ResourceId, String>,
        entry: &ResourceId,
        params: &serde_json::Value,
    ) -> bool {
        self.attach_state_machine_shared(Arc::new(super::anim_sm::script_map(scripts)), entry, params)
    }
    /// The same with a `script_map` made before.
    pub fn attach_state_machine_shared(
        &mut self,
        scripts: Arc<BTreeMap<ResourceId, String>>,
        entry: &ResourceId,
        params: &serde_json::Value,
    ) -> bool {
        match AnimSm::new_shared(scripts, entry, self.clips.clone(), params, &self.env) {
            Ok(sm) => {
                self.sm = SmSlot(Some(sm));
                self.shell_events.clear();
                self.last_move.clear();
                true
            }
            Err(e) => {
                log::warn!("[tacz] state machine '{entry}' failed to load: {e}");
                self.sm = SmSlot(None);
                false
            }
        }
    }
    pub fn set_clips(&mut self, clips: BedrockAnimationFile, fallback: Option<BedrockAnimationFile>) {
        let files = std::iter::once(&clips).chain(&fallback).map(|f| &f.animations);
        self.clips = Arc::new(Clips::new(files));
        self.sm = SmSlot(None);
        self.bound_model.clear();
        self.state = GunAnimState::Idle;
    }
    /// Looks up the model's bones among the clips' once, for every frame to come.
    pub fn bind_model(&mut self, model: &super::bedrock_geo::BakedGeoModel) {
        if self.bound_model != model.identifier || self.bones.len() != model.bones.len() {
            self.bound_model.clone_from(&model.identifier);
            let run = Controller::new(self.clips.clone());
            self.bones = model.bones.iter().map(|b| run.bone(&b.name)).collect();
        }
    }

    fn sm_trigger(&mut self, input: &str) -> bool {
        let Some(sm) = self.sm.0.as_mut() else { return false };
        if let Err(e) = sm.trigger(input) {
            log::warn!("[tacz] state machine input '{input}' failed: {e}");
        }
        true
    }
    /// How they move (`idle`, `walk`, `run`), each client tick (`TickAnimationEvent`).
    pub fn set_movement(&mut self, kind: &str) {
        self.last_move.clear();
        self.last_move.push_str(kind);
        self.sm_trigger(kind);
    }

    pub fn is_reloading(&self) -> bool {
        matches!(self.state, GunAnimState::ReloadEmpty | GunAnimState::ReloadTactical)
    }
    pub fn is_inspecting(&self) -> bool {
        matches!(self.state, GunAnimState::Inspect | GunAnimState::InspectEmpty)
    }
    /// Whether a clip whose name begins like this is playing.
    pub fn plays(&self, name: &str) -> bool {
        let Some(sm) = &self.sm.0 else { return false };
        sm.run().playing().any(|p| p.0.starts_with(name))
    }

    /// Ends an inspection, as aiming or the refit screen does.
    pub fn interrupt_inspect_for_aim(&mut self) -> bool {
        if !self.is_inspecting() {
            return false;
        }
        self.hide_crosshair = false;
        if let Some(sm) = self.sm.0.as_mut() {
            // The scripts stop inspecting only when they see the aim begin.
            let aimed = self.env.aim_progress;
            self.env.aim_progress = aimed.max(0.01);
            sm.set_env(&self.env);
            let _ = sm.trigger("aim_interrupt");
            self.env.aim_progress = aimed;
            sm.set_env(&self.env);
            let _ = self.tick(0.0);
        }
        self.state = GunAnimState::Idle;
        true
    }
    pub fn cancel_inspect(&mut self) -> bool {
        self.interrupt_inspect_for_aim()
    }
    pub fn trigger_fire_select(&mut self) {
        self.hide_crosshair = false;
        self.sm_trigger("fire_select");
    }
    /// Nothing plays any more (on death or leaving the world).
    pub fn reset(&mut self) {
        *self = Self { env: std::mem::take(&mut self.env), ..Self::default() };
        self.env.reload_state = 0;
    }
    pub fn trigger_draw(&mut self) {
        self.state = GunAnimState::Draw;
        self.put_away_done = false;
        self.sm_trigger("draw");
    }
    /// Puts the gun away. False if it is gone at once.
    pub fn trigger_put_away(&mut self) -> bool {
        if self.put_away_limit_s.is_some_and(|limit| limit <= 0.01) || !self.clips.has("put_away") {
            return false;
        }
        if let Some(limit) = self.put_away_limit_s {
            self.env.put_away_time = limit.into();
        }
        let Some(sm) = self.sm.0.as_mut() else { return false };
        sm.set_env(&self.env);
        (self.state, self.put_away_done, self.put_away_s) = (GunAnimState::PutAway, false, 0.0);
        self.sm_trigger("put_away")
    }
    pub fn trigger_shoot(&mut self) {
        self.hide_crosshair = false;
        self.sm_trigger("shoot");
    }
    /// Ends a reload that goes round by round after the one in hand. Other guns' scripts ignore it.
    pub fn trigger_cancel_reload(&mut self) {
        self.sm_trigger("cancel_reload");
    }
    pub fn trigger_reload(&mut self, is_empty: bool) {
        self.hide_crosshair = false;
        self.told_reload_state = self.told_reload_state.map(|_| if is_empty { 1 } else { 3 });
        self.env.reload_state = if is_empty { 3 } else { 1 };
        self.sm_trigger("reload");
        self.state = if is_empty { GunAnimState::ReloadEmpty } else { GunAnimState::ReloadTactical };
    }
    pub fn trigger_inspect(&mut self, is_empty: bool) {
        // The last of an aim that is over would end it at once.
        if !self.env.aiming && self.env.aim_progress <= 0.005 {
            self.env.aim_progress = 0.0;
        }
        if let Some(sm) = self.sm.0.as_mut() {
            sm.set_env(&self.env);
        }
        self.sm_trigger("inspect");
        self.state = if is_empty { GunAnimState::InspectEmpty } else { GunAnimState::Inspect };
    }
    pub fn trigger_bolt(&mut self) {
        self.hide_crosshair = false;
        self.sm_trigger("bolt");
    }
    /// `input`: `bayonet_muzzle`, `bayonet_stock` or `bayonet_push`.
    pub fn trigger_melee(&mut self, input: &str) {
        self.hide_crosshair = false;
        self.sm_trigger(input);
    }

    /// A frame: runs the script and its clips, and gives the sounds they came to.
    pub fn tick(&mut self, dt_s: f32) -> Vec<String> {
        self.nudge = Nudge::default();
        if self.state == GunAnimState::PutAway {
            self.put_away_s += dt_s;
        }
        let Some(sm) = self.sm.0.as_mut() else {
            self.put_away_done = self.state == GunAnimState::PutAway;
            return Vec::new();
        };
        sm.set_env(&self.env);
        let sounds = match sm.update(dt_s) {
            Ok(out) => {
                self.shell_events.extend(out.shells);
                self.shoot_interval_adjust_ms += out.shoot_interval_adjust_ms;
                self.hide_crosshair = out.hide_crosshair;
                out.sounds
            }
            Err(e) => {
                log::warn!("[tacz] state machine update failed: {e}");
                Vec::new()
            }
        };
        self.look_at_clips();
        sounds
    }
    fn look_at_clips(&mut self) {
        let Some(sm) = &self.sm.0 else { return };
        let mut state = GunAnimState::Idle;
        let mut away = None;
        for (name, _, over) in sm.run().playing() {
            if let Some(s) = GunAnimState::of_clip(name) {
                state = s;
                if s == GunAnimState::PutAway {
                    away = Some(over);
                }
            }
        }
        if self.state == GunAnimState::PutAway || away.is_some() {
            self.state = GunAnimState::PutAway;
            let late = self.put_away_limit_s.is_some_and(|limit| self.put_away_s >= limit);
            self.put_away_done = late || away.unwrap_or(true);
        } else {
            self.state = state;
        }
        // The server runs the reload, by the gun's own script if it has one, and knows best. Its
        // numbers have the empty reload first, the animation scripts' the tactical one.
        self.env.reload_state = match self.told_reload_state {
            Some(1) => 3,
            Some(2) => 4,
            Some(3) => 1,
            Some(4) => 2,
            Some(_) => 0,
            None if self.is_reloading() => self.env.reload_state,
            None => 0,
        };
    }

    /// Pushes and turns the gun's `root` for the coming frame: recoil, jumps, and the lag behind a
    /// turn of the head. A gun that is aimed is held against them as against its own animation.
    pub fn nudge(&mut self, by: Nudge) {
        self.nudge = by;
    }
    fn pose(&self, bone: Option<usize>, name: &str) -> BoneTransform {
        let sm = self.sm.0.as_ref().zip(bone);
        let mut pose = sm.map_or_else(BoneTransform::default, |(sm, bone)| sm.run().pose(bone));
        if name == "root" && self.nudge != Nudge::default() {
            for (a, b) in pose.position.iter_mut().zip(self.nudge.by) {
                *a += b;
            }
            pose.rotation = turned(pose.rotation, self.nudge.turn);
        }
        pose
    }
    pub fn sample_bone(&self, name: &str) -> BoneTransform {
        let bone = self.sm.0.as_ref().and_then(|sm| sm.run().bone(name));
        self.pose(bone, name)
    }
    /// The same by the bone's place in the model last bound.
    pub fn sample_bone_idx(&self, i: usize, name: &str) -> BoneTransform {
        self.pose(self.bones.get(i).copied().flatten(), name)
    }
    /// Whether a clip moves the bone just now.
    pub fn has_bone_anim(&self, name: &str) -> bool {
        let Some(sm) = &self.sm.0 else { return false };
        let run = sm.run();
        run.bone(name).is_some_and(|b| run.moves(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_tell_what_the_gun_does() {
        for (clip, state) in [
            ("reload_tactical_drum", Some(GunAnimState::ReloadTactical)),
            ("reload_empty", Some(GunAnimState::ReloadEmpty)),
            ("inspect_empty", Some(GunAnimState::InspectEmpty)),
            ("put_away", Some(GunAnimState::PutAway)),
            ("static_idle", None),
            ("shoot", None),
        ] {
            assert_eq!(GunAnimState::of_clip(clip), state, "{clip}");
        }
    }
    #[test]
    fn a_push_lasts_one_frame_and_moves_only_the_root() {
        let mut fsm = GunAnimationStateContext::default();
        fsm.nudge(Nudge { by: [1.0, 1.5, 0.0], turn: [0.0, 4.0] });
        let root = fsm.sample_bone("root");
        assert_eq!(root.position, [1.0, 1.5, 0.0]);
        assert!((root.rotation[1] - 4.0).abs() < 1e-3, "{root:?}");
        assert_eq!(fsm.sample_bone("slide"), BoneTransform::default());
        fsm.tick(0.01);
        assert_eq!(fsm.sample_bone("root"), BoneTransform::default());
    }
    #[test]
    fn movement_follows_the_keys_and_the_stance() {
        let mut cr = crate::client_render::ClientRenderState::default();
        // Turning round on the spot, and in the air, they still walk.
        cr.set_movement_env([0.0; 3], [false, false, true, false, false], false, true, false);
        assert_eq!(cr.anim_fsm.last_move, "walk");
        cr.set_movement_env([0.0, 1.0, 0.0], [true, false, false, false, false], false, false, false);
        assert_eq!(cr.anim_fsm.last_move, "walk");
        cr.set_movement_env([0.0, 1.0, 0.0], [true, false, false, false, false], false, true, true);
        assert_eq!(cr.anim_fsm.last_move, "idle");
        cr.set_movement_env([0.0, 1.0, 0.0], [true, false, false, false, true], true, true, false);
        assert_eq!(cr.anim_fsm.last_move, "run");
    }
    #[test]
    fn the_servers_word_on_a_reload_reaches_the_scripts() {
        let mut fsm = GunAnimationStateContext::default();
        fsm.trigger_reload(false);
        assert_eq!(fsm.env.reload_state, 1);
        fsm.told_reload_state = Some(1);
        fsm.trigger_reload(true);
        assert_eq!((fsm.env.reload_state, fsm.told_reload_state), (3, Some(1)));
    }
}
