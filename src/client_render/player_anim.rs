//! How players move while they hold a gun, seen from outside: the pack's `player_animator/` clips
//! (`compat/playeranimator` upstream, which hands them to the Player Animator library) and the
//! built-in poses for guns without any (`ThirdPersonManager`).
//!
//! Four layers lie over the game's own pose, each fading over 8 ticks: the legs, what the upper
//! body keeps doing, what it does once (a shot, a reload, a blow), and the turn that points the
//! body and arms where the player looks. Rotations are radians, positions model pixels with y down,
//! except the whole body's position, which the files give in blocks with y up.

use std::collections::HashMap;
use std::sync::Arc;

use mod_api::{HumanoidPart, PartPose, PlayerBodyPose};
use serde_json::{Map, Value};

use super::third_person::PLAYER_MODEL_SCALE;
use crate::gunpack::jsonc::from_jsonc_str;

const FADE_TICKS: i32 = 8;
/// Fades of a layer that may overlap.
const MAX_FADES: usize = 8;
const HEAD: usize = 0;
const TORSO: usize = 1;
const RIGHT_ARM: usize = 2;
const LEFT_ARM: usize = 3;
const RIGHT_LEG: usize = 4;
const LEFT_LEG: usize = 5;
/// The whole player, not a part of the model.
const BODY: usize = 6;
const PARTS: [HumanoidPart; 6] = [
    HumanoidPart::Head,
    HumanoidPart::Body,
    HumanoidPart::RightArm,
    HumanoidPart::LeftArm,
    HumanoidPart::RightLeg,
    HumanoidPart::LeftLeg,
];
/// Where each part stands at rest: what a file's positions are added to.
const REST: [[f32; 3]; 7] = [
    [0.0; 3],
    [0.0; 3],
    [-5.0, 2.0, 0.0],
    [5.0, 2.0, 0.0],
    [-1.9, 12.0, 0.1],
    [1.9, 12.0, 0.1],
    [0.0; 3],
];

/// Position then rotation of each part, and of the whole body.
type Frame = [[f32; 6]; 7];

fn wrap(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (a + PI).rem_euclid(TAU) - PI
}

fn ease_in_out_sine(t: f32) -> f32 {
    0.5 - 0.5 * (t * std::f32::consts::PI).cos()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ease {
    Linear,
    Hold,
    Sine,
}
impl Ease {
    fn at(self, t: f32) -> f32 {
        match self {
            Self::Linear => t,
            Self::Hold => 0.0,
            Self::Sine => ease_in_out_sine(t),
        }
    }
    fn named(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        match name.strip_prefix("ease").unwrap_or(&name) {
            "constant" | "step" => Self::Hold,
            // The library eases these in and out rather than fitting a spline.
            "catmullrom" | "inoutsine" => Self::Sine,
            _ => Self::Linear,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Key {
    tick: i32,
    value: f32,
    ease: Ease,
}

/// One animation of a player.
#[derive(Clone, Debug)]
pub struct Clip {
    end: i32,
    /// When it is over: the ticks after `end` ease back into the pose below.
    stop: i32,
    looped: bool,
    return_to: i32,
    keys: [[Vec<Key>; 6]; 7],
}

/// The clips of one `player_animator/` file, by lower-case name.
pub type ClipSet = HashMap<String, Arc<Clip>>;

fn number(v: &Value) -> Option<f32> {
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())? as f32;
    n.is_finite().then_some(n)
}

fn vector(v: &Value) -> Option<[f32; 3]> {
    let v = v.as_array().or_else(|| v.get("vector")?.as_array())?;
    match v.as_slice() {
        [x, y, z, ..] => Some([number(x)?, number(y)?, number(z)?]),
        _ => None,
    }
}

fn bone(name: &str) -> Option<usize> {
    Some(match name.to_ascii_lowercase().replace('_', "").as_str() {
        "head" => HEAD,
        "torso" => TORSO,
        "rightarm" => RIGHT_ARM,
        "leftarm" => LEFT_ARM,
        "rightleg" => RIGHT_LEG,
        "leftleg" => LEFT_LEG,
        "body" => BODY,
        _ => return None,
    })
}

impl Clip {
    fn parse(node: &Map<String, Value>) -> Option<Self> {
        let looped = node.get("loop");
        let holds = looped.and_then(Value::as_str) == Some("hold_on_last_frame");
        let loops = looped.and_then(Value::as_bool) == Some(true);
        let (end, return_to) = match node.get("animation_length").and_then(number) {
            Some(length) => {
                let end = (length * 20.0).ceil() as i32;
                match looped {
                    Some(_) if holds => (end, end),
                    // The last tick of a loop is its first again.
                    Some(_) => ((end - 1).max(0), 0),
                    None => (end, 0),
                }
            }
            None if loops => (1, 0),
            None => return None,
        };
        let mut clip = Self {
            end,
            stop: end + 3,
            looped: loops || holds,
            return_to,
            keys: Default::default(),
        };
        for (name, channels) in node.get("bones").and_then(Value::as_object)? {
            let Some(bone) = bone(name) else { continue };
            for (channel, rotates) in [("rotation", true), ("position", false)] {
                if let Some(channel) = channels.get(channel) {
                    clip.read(bone, rotates, channel)?;
                }
            }
        }
        Some(clip)
    }

    fn read(&mut self, bone: usize, rotates: bool, channel: &Value) -> Option<()> {
        if let Some(at) = vector(channel) {
            self.key(bone, rotates, 0, at, Ease::Linear);
            return Some(());
        }
        let mut times: Vec<(f32, &Value)> = channel
            .as_object()?
            .iter()
            .filter_map(|(t, v)| Some((t.parse().ok()?, v)))
            .collect();
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (time, v) in times {
            let tick = (time * 20.0) as i32;
            if v.is_array() {
                let ease = if rotates { Ease::Hold } else { Ease::Linear };
                self.key(bone, rotates, tick, vector(v)?, ease);
                continue;
            }
            let named = |k: &str| v.get(k).and_then(Value::as_str).map(Ease::named);
            let ease = named("easing").or_else(|| named("lerp_mode")).unwrap_or(Ease::Linear);
            for at in [v.get("pre"), v.get("vector").map(|_| v), v.get("post")].into_iter().flatten() {
                self.key(bone, rotates, tick, vector(at)?, ease);
            }
        }
        Some(())
    }

    fn key(&mut self, bone: usize, rotates: bool, tick: i32, at: [f32; 3], ease: Ease) {
        for (i, v) in at.into_iter().enumerate() {
            let value = match (rotates, bone == BODY) {
                (true, true) if i != 2 => -v.to_radians(),
                (true, _) => v.to_radians(),
                (false, true) => if i == 0 { -v / 16.0 } else { v / 16.0 },
                (false, false) => REST[bone][i] + if i == 1 { -v } else { v },
            };
            let keys = &mut self.keys[bone][if rotates { 3 + i } else { i }];
            let after = keys.partition_point(|k| k.tick <= tick);
            keys.insert(after, Key { tick, value, ease });
        }
    }

    /// One axis at `tick` and a part of the next, or `below` where the clip says nothing.
    fn axis(&self, bone: usize, axis: usize, tick: i32, partial: f32, below: f32) -> f32 {
        let keys = &self.keys[bone][axis];
        let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
            return below;
        };
        let rest = if axis < 3 { REST[bone][axis] } else { 0.0 };
        let key = |tick, value| Key { tick, value, ease: Ease::Linear };
        let passed = keys.partition_point(|k| k.tick <= tick);
        let mut before = match passed.checked_sub(1) {
            Some(i) => keys[i],
            None => key(if tick < self.end { 0 } else { self.end }, rest),
        };
        if !self.looped && tick >= self.end && passed == keys.len() && before.tick < self.end {
            before.tick = self.end;
        }
        let after = match keys.get(passed) {
            Some(next) => *next,
            // Round again: to the first key of the part that repeats.
            None if self.looped => {
                keys.iter().find(|k| k.tick >= self.return_to).copied().unwrap_or(*first)
            }
            None if tick < self.end => Key { tick: self.end, ..*last },
            None => key(self.stop, below),
        };
        let (mut from, mut to) = (before.tick, after.tick);
        if from >= to {
            let round = self.end - self.return_to + 1;
            if tick < from { from -= round } else { to += round }
        }
        if from == to {
            return before.value;
        }
        let t = (tick as f32 + partial - from as f32) / (to - from) as f32;
        before.value + (after.value - before.value) * before.ease.at(t.clamp(0.0, 1.0))
    }

    fn lay_over(&self, below: &Frame, tick: i32, partial: f32) -> Frame {
        std::array::from_fn(|b| {
            std::array::from_fn(|a| {
                let v = self.axis(b, a, tick, partial, below[b][a]);
                if a < 3 { v } else { wrap(v) }
            })
        })
    }
}

/// Reads a `player_animator/` file. A clip that can't be read is left out.
pub fn parse_clips(text: &str) -> ClipSet {
    let Ok(file) = from_jsonc_str::<Value>(text) else {
        return ClipSet::new();
    };
    file.get("animations")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, clip)| {
            Some((name.to_lowercase(), Arc::new(Clip::parse(clip.as_object()?)?)))
        })
        .collect()
}

#[derive(Clone, Debug)]
struct Playing {
    clip: Arc<Clip>,
    tick: i32,
    running: bool,
}
impl Playing {
    fn new(clip: &Arc<Clip>, tick: i32) -> Self {
        Self { clip: clip.clone(), tick, running: true }
    }
    fn step(&mut self) {
        if !self.running {
            return;
        }
        self.tick += 1;
        if self.clip.looped && self.tick > self.clip.end {
            self.tick = self.clip.return_to;
        }
        self.running = self.tick < self.clip.stop;
    }
}

#[derive(Clone, Debug)]
struct Fade {
    from: Option<Playing>,
    time: i32,
}

#[derive(Clone, Debug, Default)]
struct Layer {
    now: Option<Playing>,
    /// Oldest first.
    fades: Vec<Fade>,
}
impl Layer {
    fn running(&self) -> bool {
        self.now.as_ref().is_some_and(|p| p.running)
    }
    fn active(&self) -> bool {
        self.running() || self.fades.iter().any(|f| f.from.as_ref().is_some_and(|p| p.running))
    }
    fn plays(&self, clip: &Arc<Clip>) -> bool {
        self.running() && self.now.as_ref().is_some_and(|p| Arc::ptr_eq(&p.clip, clip))
    }
    fn change(&mut self, to: Option<Playing>) {
        if self.running() {
            if self.fades.len() >= MAX_FADES {
                self.fades.remove(0);
            }
            self.fades.push(Fade { from: self.now.take(), time: 0 });
        }
        self.now = to;
    }
    fn keep(&mut self, clip: &Arc<Clip>) {
        if !self.plays(clip) {
            self.change(Some(Playing::new(clip, 0)));
        }
    }
    fn step(&mut self) {
        self.fades.retain(|f| f.time < FADE_TICKS);
        if !self.active() {
            self.fades.clear();
            self.now = None;
            return;
        }
        for f in &mut self.fades {
            f.time += 1;
            if let Some(p) = &mut f.from {
                p.step();
            }
        }
        if let Some(p) = &mut self.now {
            p.step();
        }
    }
    fn lay_over(&self, below: &Frame, partial: f32, turn: Option<&Turn>) -> Frame {
        if !self.active() {
            return *below;
        }
        let show = |p: &Option<Playing>| match p {
            Some(p) if p.running => {
                let mut f = p.clip.lay_over(below, p.tick, partial);
                if let Some(turn) = turn {
                    turn.add_to(&mut f);
                }
                f
            }
            _ => *below,
        };
        let mut shown = show(&self.now);
        for f in self.fades.iter().rev() {
            let t = (f.time as f32 + partial) / FADE_TICKS as f32;
            if t < 1.0 {
                let (from, a) = (show(&f.from), ease_in_out_sine(t));
                shown = std::array::from_fn(|b| {
                    std::array::from_fn(|i| from[b][i] + (shown[b][i] - from[b][i]) * a)
                });
            }
        }
        shown
    }
}

/// Where a player looks, from the way the game turned their body (`AdjustmentYRotModifier`).
struct Turn {
    yaw: f32,
    pitch: f32,
    lying: bool,
    riding: bool,
    fixed_hand: bool,
}
impl Turn {
    fn add_to(&self, f: &mut Frame) {
        if !self.riding {
            f[BODY][if self.lying { 5 } else { 4 }] -= self.yaw;
        }
        f[HEAD][3] += self.pitch;
        if !self.fixed_hand {
            f[RIGHT_ARM][3] += self.pitch;
            f[LEFT_ARM][3] += self.pitch;
        }
    }
}

/// How a player stands and moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stance {
    pub sprinting: bool,
    pub crouching: bool,
    /// In the swimming pose, in the water or lying on the ground.
    pub flat: bool,
    pub swimming: bool,
    pub flying: bool,
    /// On a ladder, gliding or asleep: no gun pose.
    pub busy: bool,
    pub riding: bool,
}
impl Stance {
    pub fn to_bits(self) -> u8 {
        [self.sprinting, self.crouching, self.flat, self.swimming, self.flying, self.busy, self.riding]
            .into_iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | u8::from(on) << i)
    }
    pub fn from_bits(bits: u8) -> Self {
        let on = |i: u8| bits >> i & 1 == 1;
        Self {
            sprinting: on(0),
            crouching: on(1),
            flat: on(2),
            swimming: on(3),
            flying: on(4),
            busy: on(5),
            riding: on(6),
        }
    }
    fn lying(self) -> bool {
        self.flat && !self.swimming
    }
    fn poses_gun(self) -> bool {
        !self.busy && !self.swimming
    }
}

/// What a player does once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Fire,
    Reload,
    /// Which of the three blows.
    Melee(u8),
    Draw,
}
impl Action {
    pub fn to_code(self) -> u8 {
        match self {
            Self::Fire => 0,
            Self::Reload => 1,
            Self::Draw => 2,
            Self::Melee(n) => 3 + n % 3,
        }
    }
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Fire,
            1 => Self::Reload,
            2 => Self::Draw,
            3..=5 => Self::Melee(code - 3),
            _ => return None,
        })
    }
}

fn lower_clip(s: Stance, walk_speed: f32) -> Option<&'static str> {
    let walks = s.sprinting || walk_speed > 0.05;
    Some(match s {
        _ if s.lying() => return None,
        _ if s.riding => "ride_lower",
        _ if s.flying => "hold_lower",
        _ if s.crouching && walks => "crouch_walk_lower",
        _ if s.sprinting => "run_lower",
        _ if walks => "walk_lower",
        _ if s.crouching => "crouch_lower",
        _ => "hold_lower",
    })
}

fn upper_clip(s: Stance, walk_speed: f32, aims: bool) -> &'static str {
    let walks = !s.flying && walk_speed > 0.05;
    let sprints = !s.flying && s.sprinting && !aims;
    match (s.lying(), aims) {
        (true, _) if walks || sprints => "lie_move",
        (true, true) => "lie_aim",
        (true, false) => "lie",
        (false, true) => "aim_upper",
        (false, false) if s.crouching && (walks || sprints) => "crouch_walk_upper",
        (false, false) if sprints => "run_upper",
        (false, false) if walks => "walk_upper",
        (false, false) => "hold_upper",
    }
}

fn once_clip(s: Stance, action: Action, aims: bool) -> Option<&'static str> {
    Some(match (action, s.lying()) {
        (Action::Fire, false) => if aims { "aim_fire_upper" } else { "normal_fire_upper" },
        (Action::Fire, true) => if aims { "lie_aim_fire" } else { "lie_normal_fire" },
        (Action::Reload, false) => "reload_upper",
        (Action::Reload, true) => "lie_reload",
        (Action::Melee(0), _) => "melee_upper",
        (Action::Melee(1), _) => "melee_2_upper",
        (Action::Melee(_), _) => "melee_3_upper",
        (Action::Draw, _) => return None,
    })
}

/// The gun in a player's hand, as far as their pose goes.
#[derive(Clone, Debug)]
pub struct HeldGun {
    /// Its `player_animator_3rd` clips, if the packs have that file.
    pub clips: Option<Arc<ClipSet>>,
    /// `third_person_animation`, for a gun without.
    pub built_in: String,
    /// `3rd_fixed_hand`: the arms don't follow the look up and down.
    pub fixed_hand: bool,
}

/// What a frame knows of a player.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    /// Ticks lived, with the partial tick, and that partial tick.
    pub age: f32,
    pub partial: f32,
    /// The head's turn from the body, and its pitch, in degrees.
    pub head_yaw: f32,
    pub pitch: f32,
    pub walk_speed: f32,
    pub stance: Stance,
    pub aims: bool,
    pub left_handed: bool,
}

/// One player's third-person animation.
#[derive(Clone, Debug, Default)]
pub struct PlayerAnimator {
    lower: Layer,
    upper: Layer,
    once: Layer,
    once_is_shot: bool,
    turn: Layer,
    tick: Option<i32>,
    aim: [f32; 2],
    swim: [f32; 2],
    stance: Stance,
    pitch: f32,
    /// When it was last asked for, to forget players who left.
    pub seen_ms: i64,
}

impl PlayerAnimator {
    fn layers(&mut self) -> [&mut Layer; 4] {
        [&mut self.lower, &mut self.upper, &mut self.once, &mut self.turn]
    }

    fn stop_all(&mut self) {
        for layer in self.layers() {
            layer.change(None);
        }
    }

    /// Starts what the player did `ago` ticks ago. A reload or a blow takes over from a shot.
    fn act(&mut self, clips: &ClipSet, action: Action, ago: i32, aims: bool) {
        if action == Action::Draw {
            return self.stop_all();
        }
        let shot = action == Action::Fire;
        if self.once.running() && (shot || !self.once_is_shot) {
            return;
        }
        if let Some(clip) = once_clip(self.stance, action, aims).and_then(|n| clips.get(n))
            && ago < clip.end
        {
            self.once.change(Some(Playing::new(clip, ago)));
            self.once_is_shot = shot;
        }
    }

    fn step(&mut self, gun: Option<&HeldGun>, seen: &Seen) {
        for layer in self.layers() {
            layer.step();
        }
        let s = seen.stance;
        self.aim = [self.aim[1], (self.aim[1] + if seen.aims { 0.25 } else { -0.25 }).clamp(0.0, 1.0)];
        self.swim = [self.swim[1], (self.swim[1] + if s.flat { 0.09 } else { -0.09 }).clamp(0.0, 1.0)];
        let clips = gun.filter(|_| s.poses_gun()).and_then(|g| g.clips.as_deref());
        let Some(clips) = clips else {
            return self.stop_all();
        };
        // A clip the file lacks leaves the last one playing.
        match lower_clip(s, seen.walk_speed) {
            Some(name) => if let Some(clip) = clips.get(name) { self.lower.keep(clip) },
            None => self.lower.change(None),
        }
        if let Some(clip) = clips.get(upper_clip(s, seen.walk_speed, self.aim[1] > 0.0)) {
            self.upper.keep(clip);
        }
        match clips.get("empty") {
            Some(clip) if self.turn.plays(clip) => {}
            // The turn is there at once: the body would face away from the gun until it was.
            Some(clip) => self.turn = Layer { now: Some(Playing::new(clip, 0)), fades: Vec::new() },
            None => self.turn.change(None),
        }
    }

    /// Moves on to this frame and poses the player. `actions` are what they did since the last one,
    /// with how many ticks ago.
    pub fn pose(
        &mut self,
        gun: Option<&HeldGun>,
        seen: &Seen,
        actions: impl IntoIterator<Item = (Action, i32)>,
        pose: &mut PlayerBodyPose,
    ) {
        let now = (seen.age - seen.partial).round() as i32;
        self.stance = seen.stance;
        self.pitch = seen.pitch;
        let steps = match self.tick {
            Some(last) if (0..=40).contains(&(now - last)) => now - last,
            // Seen first, or again after a while: nothing to fade from.
            _ => {
                let level = |on: bool| [f32::from(u8::from(on)); 2];
                *self = Self {
                    aim: level(seen.aims),
                    swim: level(seen.stance.flat),
                    stance: seen.stance,
                    pitch: seen.pitch,
                    seen_ms: self.seen_ms,
                    ..Self::default()
                };
                1
            }
        };
        self.tick = Some(now);
        let clips = gun.filter(|_| seen.stance.poses_gun()).and_then(|g| g.clips.as_deref());
        for _ in 0..steps {
            self.step(gun, seen);
        }
        for (action, ago) in actions {
            if let Some(clips) = clips {
                self.act(clips, action, ago, self.aim[1] > 0.0);
            }
        }

        let mut vanilla: Frame = [[0.0; 6]; 7];
        for (f, part) in vanilla.iter_mut().zip(PARTS) {
            if let Some(p) = pose.vanilla(part) {
                *f = [p.x, p.y, p.z, p.x_rot, p.y_rot, p.z_rot];
            }
        }
        // The poses are a right-hander's: a left-hander's are worked out in a mirror.
        let side = if seen.left_handed { -1.0 } else { 1.0 };
        let mut base = if seen.left_handed { mirrored(&vanilla) } else { vanilla };
        let own = gun.filter(|g| g.clips.is_none() && seen.stance.poses_gun());
        if let Some(gun) = own {
            built_in_pose(&gun.built_in, self.aim[0] + (self.aim[1] - self.aim[0]) * seen.partial, &mut base);
        }
        let animated = [&self.lower, &self.upper, &self.once, &self.turn].iter().any(|l| l.active());
        if own.is_none() && !animated {
            return;
        }
        let mut frame = base;
        if animated {
            for f in &mut frame[..6] {
                for a in &mut f[3..] {
                    *a = wrap(*a);
                }
            }
            let yaw = (seen.head_yaw + 180.0).rem_euclid(360.0) - 180.0;
            let turn = Turn {
                yaw: yaw.clamp(-85.0, 85.0).to_radians() * side,
                pitch: seen.pitch.to_radians(),
                lying: seen.stance.lying(),
                riding: seen.stance.riding,
                fixed_hand: gun.is_some_and(|g| g.fixed_hand),
            };
            for layer in [&self.lower, &self.upper, &self.once] {
                frame = layer.lay_over(&frame, seen.partial, None);
            }
            frame = self.turn.lay_over(&frame, seen.partial, Some(&turn));
            carry_with_body(&mut frame);
        }
        if seen.left_handed {
            frame = mirrored(&frame);
        }
        for (f, part) in frame.iter().zip(PARTS) {
            if let Some(was) = pose.vanilla(part) {
                let [x, y, z, x_rot, y_rot, z_rot] = *f;
                let mut now: PartPose = was;
                (now.x, now.y, now.z) = (x, y, z);
                (now.x_rot, now.y_rot, now.z_rot) = (x_rot, y_rot, z_rot);
                let _ = pose.set(part, now);
            }
        }
    }

    /// How far the game has laid this player's model down, in degrees about its left-right axis at
    /// the feet, and how far it moved it then, for what is drawn beside the model
    /// (`PlayerRenderer.setupRotations`).
    pub fn laid_down(&self, partial: f32) -> Option<(f32, [f32; 3])> {
        let amount = self.swim[0] + (self.swim[1] - self.swim[0]) * partial;
        if amount <= 0.0 {
            return None;
        }
        let flat = if self.stance.swimming { 90.0 + self.pitch } else { 90.0 };
        let moved = if self.stance.flat { [0.0, -1.0, -0.3] } else { [0.0; 3] };
        Some((amount * flat, moved))
    }
}

/// Left for right.
fn mirrored(f: &Frame) -> Frame {
    [HEAD, TORSO, LEFT_ARM, RIGHT_ARM, LEFT_LEG, RIGHT_LEG, BODY].map(|b| {
        let [x, y, z, x_rot, y_rot, z_rot] = f[b];
        [-x, y, z, x_rot, -y_rot, -z_rot]
    })
}

/// `ThirdPersonManager`'s poses.
fn built_in_pose(name: &str, aim: f32, f: &mut Frame) {
    let head = f[HEAD];
    if name == "minigun" {
        f[TORSO][4] = head[4] + 0.8;
        let [torso_x, torso_y] = [f[TORSO][3], f[TORSO][4]];
        for (arm, x_rot, y_rot) in [(RIGHT_ARM, -0.1, -1.0), (LEFT_ARM, -1.0, -0.1)] {
            let x = f[arm][0];
            f[arm][0] = x * torso_y.cos();
            f[arm][2] = -x * torso_y.sin();
            f[arm][3] = x_rot + torso_x;
            f[arm][4] = y_rot + torso_y;
        }
        return;
    }
    let raised = -(1.4 + 0.2 * aim) + head[3];
    f[RIGHT_ARM][3] = raised;
    f[LEFT_ARM][3] = raised;
    f[RIGHT_ARM][4] = -(0.3 + 0.05 * aim) + head[4];
    f[LEFT_ARM][4] = 0.8 + head[4];
}

type Mat = [[f32; 3]; 3];

fn times(a: &Mat, b: &Mat) -> Mat {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

/// `z`, then `y`, then `x`, as a model part turns.
fn turned([x, y, z]: [f32; 3]) -> Mat {
    let ((sx, cx), (sy, cy), (sz, cz)) = (x.sin_cos(), y.sin_cos(), z.sin_cos());
    [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ]
}

fn angles(m: &Mat) -> [f32; 3] {
    let y = (-m[2][0]).clamp(-1.0, 1.0).asin();
    if m[2][0].abs() > 0.99999 {
        return [(-m[1][2]).atan2(m[1][1]), y, 0.0];
    }
    [m[2][1].atan2(m[2][2]), y, m[1][0].atan2(m[0][0])]
}

/// Moves and turns every part with the whole body, so that all that reads the parts (armour, a
/// held gun, other mods) finds them where they are drawn.
fn carry_with_body(f: &mut Frame) {
    let [x, y, z, x_rot, y_rot, z_rot] = f[BODY];
    if f[BODY].iter().all(|v| v.abs() < 1e-6) {
        return;
    }
    // The body's frame stands upright, a block to a block; the model's is upside down and scaled.
    // The turn is about a point 0.7 blocks up.
    let px = 16.0 / PLAYER_MODEL_SCALE;
    let turn = turned([-x_rot, -y_rot, z_rot]);
    let (pivot, moved) = (1.501 * 16.0 - 0.7 * px, [-x * px, -y * px, z * px]);
    for part in &mut f[..6] {
        let at = [part[0], part[1] - pivot, part[2]];
        let [rx, ry, rz] = angles(&times(&turn, &turned([part[3], part[4], part[5]])));
        let to = |r: usize| (0..3).map(|k| turn[r][k] * at[k]).sum::<f32>() + moved[r];
        *part = [to(0), to(1) + pivot, to(2), rx, ry, rz];
    }
    f[BODY] = [0.0; 6];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(at: [f32; 6]) -> PartPose {
        let mut p = PartPose::ZERO;
        (p.x, p.y, p.z) = (at[0], at[1], at[2]);
        (p.x_rot, p.y_rot, p.z_rot) = (at[3], at[4], at[5]);
        p
    }
    fn standing(head: [f32; 2]) -> PlayerBodyPose {
        let at = move |b: HumanoidPart| {
            let i = PARTS.iter().position(|p| *p == b).unwrap_or(0);
            let [x, y, z] = REST[i];
            part([x, y, z, 0.0, 0.0, 0.0])
        };
        PlayerBodyPose::new(at, move |b| {
            let mut p = at(b);
            if b == HumanoidPart::Head {
                (p.x_rot, p.y_rot) = (head[0], head[1]);
            }
            p
        })
    }
    fn seen(age: f32, stance: Stance) -> Seen {
        Seen {
            age,
            partial: 0.0,
            head_yaw: 0.0,
            pitch: 0.0,
            walk_speed: 0.0,
            stance,
            aims: false,
            left_handed: false,
        }
    }
    fn gun(text: &str) -> HeldGun {
        HeldGun { clips: Some(Arc::new(parse_clips(text))), built_in: String::new(), fixed_hand: false }
    }
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }
    /// Where a point of a part is in the model.
    fn put(p: PartPose, v: [f32; 3]) -> [f32; 3] {
        let m = turned([p.x_rot, p.y_rot, p.z_rot]);
        let o = [p.x, p.y, p.z];
        std::array::from_fn(|r| o[r] + (0..3).map(|k| m[r][k] * v[k]).sum::<f32>())
    }

    const PLAIN: &str = r#"{"animations": {
        "hold_upper": {"loop": true, "animation_length": 1.0, "bones": {
            "right_arm": {"rotation": {"0.0": {"post": [-90, 0, 0]}, "0.5": {"post": [-60, 0, 0]}},
                          "position": [1, 2, 3]}}},
        "Hold_Lower": {"loop": true, "bones": {"left_leg": {"rotation": [10, 0, 0]}}},
        "lie": {"loop": true, "animation_length": 1.0, "bones": {"torso": {"rotation": [5, 0, 0]}}},
        "reload_upper": {"animation_length": 0.5, "bones": {"left_arm": {"rotation": {
            "0.0": {"post": [-30, 0, 0], "lerp_mode": "catmullrom"}, "0.5": {"post": [-50, 0, 0]}}}}},
        "normal_fire_upper": {"animation_length": 0.5, "bones": {"left_arm": {"rotation": [-80, 0, 0]}}},
        "empty": {"loop": true, "bones": {"body": {"rotation": [0, 0, 0]}}}
    }}"#;

    #[test]
    fn a_clip_plays_loops_and_adds_to_where_a_part_rests() {
        let clips = parse_clips(PLAIN);
        assert_eq!(clips.len(), 6);
        let hold = &clips["hold_upper"];
        assert_eq!((hold.end, hold.return_to), (19, 0));
        let x = |tick, partial| hold.axis(RIGHT_ARM, 3, tick, partial, 7.0).to_degrees();
        assert!(near(x(0, 0.0), -90.0) && near(x(5, 0.0), -75.0) && near(x(10, 0.0), -60.0));
        // The second half goes back to the first key.
        assert!(near(x(15, 0.0), -75.0) && near(x(19, 1.0), -90.0));
        // y is up in the file and down in the model.
        let at = [0, 1, 2].map(|a| hold.axis(RIGHT_ARM, a, 3, 0.0, 0.0));
        assert_eq!(at, [-4.0, 0.0, 3.0]);
        assert_eq!(hold.axis(LEFT_ARM, 3, 3, 0.0, 7.0), 7.0, "says nothing of the other arm");
    }

    #[test]
    fn a_reload_plays_once_over_the_hold_and_gives_way_again() {
        let gun = gun(PLAIN);
        let mut a = PlayerAnimator::default();
        let at = |a: &mut PlayerAnimator, age: f32, act: Option<Action>| {
            let mut body = standing([0.0; 2]);
            a.pose(Some(&gun), &seen(age, Stance::default()), act.map(|x| (x, 0)), &mut body);
            body.get(HumanoidPart::LeftArm).unwrap().x_rot.to_degrees()
        };
        assert!(near(at(&mut a, 10.0, None), 0.0));
        assert!(near(at(&mut a, 11.0, Some(Action::Reload)), -30.0));
        assert!(near(at(&mut a, 16.0, None), -40.0), "eased half way");
        assert!(near(at(&mut a, 21.0, None), -50.0));
        let ending = at(&mut a, 22.0, None);
        assert!(ending > -50.0 && ending < 0.0, "{ending}");
        assert!(near(at(&mut a, 24.0, None), 0.0));
        // Not again until it was over; and a reload takes over from a shot, fading.
        at(&mut a, 25.0, Some(Action::Fire));
        assert!(near(at(&mut a, 26.0, Some(Action::Reload)), -80.0));
        assert!(near(at(&mut a, 35.0, None), -30.0 - 20.0 * ease_in_out_sine(0.9)));
    }

    #[test]
    fn the_body_faces_where_the_player_looks_and_the_arms_follow_up_and_down() {
        let gun = gun(PLAIN);
        let mut a = PlayerAnimator::default();
        let mut s = seen(5.0, Stance::default());
        (s.head_yaw, s.pitch) = (60.0, -20.0);
        let mut body = standing([(-20f32).to_radians(), 60f32.to_radians()]);
        a.pose(Some(&gun), &s, None, &mut body);
        let get = |p| body.get(p).unwrap();
        assert!(near(get(HumanoidPart::Body).y_rot.to_degrees(), 60.0));
        assert!(near(get(HumanoidPart::LeftLeg).y_rot.to_degrees(), 60.0));
        // The raised arm points where the head looks: this way, and a third up.
        let arm = get(HumanoidPart::RightArm);
        let (from, to) = (put(arm, [0.0; 3]), put(arm, [0.0, 1.0, 0.0]));
        let d: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
        let (yaw, pitch) = (60f32.to_radians(), 20f32.to_radians());
        let look = [-yaw.sin() * pitch.cos(), -pitch.sin(), -yaw.cos() * pitch.cos()];
        assert!((0..3).all(|i| near(d[i], look[i])), "{d:?} {look:?}");
        // A left-hander does the same with the other arm.
        let mut other = standing([(-20f32).to_radians(), 60f32.to_radians()]);
        s.left_handed = true;
        PlayerAnimator::default().pose(Some(&gun), &s, None, &mut other);
        let arm = other.get(HumanoidPart::LeftArm).unwrap();
        let (from, to) = (put(arm, [0.0; 3]), put(arm, [0.0, 1.0, 0.0]));
        assert!((0..3).all(|i| near(to[i] - from[i], look[i])));
    }

    #[test]
    fn putting_the_gun_away_fades_back_to_the_games_pose() {
        let gun = gun(PLAIN);
        let mut a = PlayerAnimator::default();
        let mut x = |age: f32, held: bool| {
            let mut body = standing([0.0; 2]);
            a.pose(held.then_some(&gun), &seen(age, Stance::default()), None, &mut body);
            (body.get(HumanoidPart::LeftLeg).unwrap().x_rot.to_degrees(), body.is_empty())
        };
        assert!(near(x(1.0, true).0, 10.0));
        let half = x(6.0, false).0;
        assert!(half > 0.5 && half < 9.5, "{half}");
        assert_eq!(x(20.0, false), (0.0, true), "the pose is the game's own again");
    }

    #[test]
    fn a_player_on_a_ladder_or_swimming_holds_no_gun_pose() {
        for stance in [
            Stance { busy: true, ..Stance::default() },
            Stance { flat: true, swimming: true, ..Stance::default() },
        ] {
            for clips in [Some(Arc::new(parse_clips(PLAIN))), None] {
                let gun = HeldGun { clips, built_in: "default".into(), fixed_hand: false };
                let mut body = standing([0.0; 2]);
                PlayerAnimator::default().pose(Some(&gun), &seen(3.0, stance), None, &mut body);
                assert!(body.is_empty());
            }
        }
    }

    #[test]
    fn a_gun_without_a_file_is_held_in_the_built_in_pose() {
        let gun = HeldGun { clips: None, built_in: "default".into(), fixed_hand: false };
        let mut body = standing([0.1, 0.2]);
        let mut s = seen(3.0, Stance::default());
        PlayerAnimator::default().pose(Some(&gun), &s, None, &mut body);
        let arm = body.get(HumanoidPart::RightArm).unwrap();
        assert!(near(arm.x_rot, -1.3) && near(arm.y_rot, -0.1));
        s.aims = true;
        PlayerAnimator::default().pose(Some(&gun), &s, None, &mut body);
        assert!(near(body.get(HumanoidPart::RightArm).unwrap().x_rot, -1.5));
        let gun = HeldGun { built_in: "minigun".into(), ..gun };
        PlayerAnimator::default().pose(Some(&gun), &s, None, &mut body);
        assert!(near(body.get(HumanoidPart::Body).unwrap().y_rot, 1.0));
    }

    #[test]
    fn each_way_of_moving_has_its_clip() {
        let s = Stance::default();
        let [run, crouch, lie] = [
            Stance { sprinting: true, ..s },
            Stance { crouching: true, ..s },
            Stance { flat: true, ..s },
        ];
        for (stance, speed, lower, upper) in [
            (s, 0.0, Some("hold_lower"), "hold_upper"),
            (s, 0.5, Some("walk_lower"), "walk_upper"),
            (run, 1.0, Some("run_lower"), "run_upper"),
            (crouch, 0.0, Some("crouch_lower"), "hold_upper"),
            (crouch, 0.3, Some("crouch_walk_lower"), "crouch_walk_upper"),
            (lie, 0.0, None, "lie"),
            (lie, 0.3, None, "lie_move"),
            (Stance { riding: true, ..s }, 0.0, Some("ride_lower"), "hold_upper"),
            (Stance { flying: true, ..run }, 1.0, Some("hold_lower"), "hold_upper"),
        ] {
            assert_eq!(lower_clip(stance, speed), lower);
            assert_eq!(upper_clip(stance, speed, false), upper);
        }
        assert_eq!(upper_clip(run, 1.0, true), "aim_upper");
        assert_eq!(upper_clip(lie, 0.0, true), "lie_aim");
        for bits in 0..128 {
            assert_eq!(Stance::from_bits(bits).to_bits(), bits);
        }
        for code in 0..6 {
            assert_eq!(Action::from_code(code).map(Action::to_code), Some(code));
        }
    }

    #[test]
    fn angles_give_back_the_turn_they_were_taken_from() {
        for a in [[0.3, -0.7, 1.2], [-2.9, 0.4, 0.1], [0.5, std::f32::consts::FRAC_PI_2, 0.0]] {
            let (m, n) = (turned(a), turned(angles(&turned(a))));
            assert!((0..9).all(|i| (m[i / 3][i % 3] - n[i / 3][i % 3]).abs() < 2e-3), "{a:?}");
        }
    }

    /// Every clip of the real packs, in every stance, with every action.
    #[test]
    fn the_packs_animations_all_play() {
        let Ok(dir) = std::env::var("TACZ_PACK_DIR") else { return };
        let mut assets = super::super::display_data::ClientAssetStore::default();
        assets.load_from_dir(std::path::Path::new(&dir));
        assert!(assets.player_clips.len() >= 3, "{}", assets.player_clips.len());
        for (id, clips) in &assets.player_clips {
            let gun = HeldGun { clips: Some(clips.clone()), built_in: String::new(), fixed_hand: false };
            let rifle = id.to_string().contains("rifle");
            for bits in 0..128u8 {
                let stance = Stance::from_bits(bits);
                for (speed, aims) in [(0.0, false), (0.8, false), (0.0, true), (0.8, true)] {
                    for clip in [lower_clip(stance, speed), Some(upper_clip(stance, speed, aims))] {
                        assert!(!rifle || clip.is_none_or(|c| clips.contains_key(c)), "{clip:?}");
                    }
                    let mut a = PlayerAnimator::default();
                    for t in 0..60 {
                        let mut s = seen(t as f32 + 0.4, stance);
                        (s.partial, s.walk_speed, s.aims) = (0.4, speed, aims);
                        (s.head_yaw, s.pitch) = (40.0, 25.0);
                        let act = (t % 7 == 3).then(|| (Action::from_code((t % 6) as u8).unwrap(), 0));
                        let mut body = standing([0.4, 0.7]);
                        a.pose(Some(&gun), &s, act, &mut body);
                        for part in PARTS {
                            let p = body.get(part).unwrap();
                            for v in [p.x, p.y, p.z, p.x_rot, p.y_rot, p.z_rot] {
                                assert!(v.is_finite() && v.abs() < 60.0, "{id} {bits} {part:?} {p:?}");
                            }
                        }
                    }
                }
            }
        }
    }
}
