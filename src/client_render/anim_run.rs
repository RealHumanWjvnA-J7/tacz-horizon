//! Plays a gun's animations: TaCZ's `AnimationController`, `ObjectAnimationRunner` and
//! `DiscreteTrackArray`, and the listeners that write what they play into the model.
//!
//! The packs' scripts start clips on numbered tracks. Every frame all tracks are played in order
//! into one pose: a blending track adds to what is there, any other sets it.

use std::collections::HashMap;
use std::sync::Arc;

use super::animation::{
    AnimChannel, BedrockAnimation, BoneTransform, ease_out_quartic, lerp3, sample_channel,
    slerp_euler_zyx_deg,
};

/// `ObjectAnimation.PlayType`, by the numbers the scripts use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    Hold,
    Stop,
    Loop,
}
impl Play {
    pub fn of(n: i64) -> Self {
        match n {
            0 => Self::Hold,
            1 => Self::Stop,
            _ => Self::Loop,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Position,
    Rotation,
    Scale,
}
impl Kind {
    fn mix(self, a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
        if self == Self::Rotation { slerp_euler_zyx_deg(a, b, t) } else { lerp3(a, b, t) }
    }
    fn rest(self) -> [f32; 3] {
        if self == Self::Scale { [1.0; 3] } else { [0.0; 3] }
    }
}

#[derive(Debug)]
struct Clip {
    name: String,
    /// By bone: what moves, and how.
    channels: Vec<(usize, Kind, AnimChannel)>,
    sounds: Vec<(f32, String)>,
    end: f64,
}
impl Clip {
    fn sample(&self, bone: usize, kind: Kind, at: f64) -> Option<[f32; 3]> {
        let found = self.channels.iter().find(|c| c.0 == bone && c.1 == kind)?;
        Some(sample_channel(&found.2, at as f32))
    }
}

/// Every clip a gun can play, with its bones numbered.
#[derive(Debug, Default)]
pub struct Clips {
    clips: HashMap<String, Arc<Clip>>,
    bones: HashMap<String, usize>,
}
impl Clips {
    /// The gun's own clips come before those it falls back on.
    pub fn new<'a>(files: impl IntoIterator<Item = &'a File>) -> Self {
        let mut out = Self::default();
        for (name, a) in files.into_iter().flatten() {
            if out.clips.contains_key(name) {
                continue;
            }
            let mut names: Vec<_> = a.bones.keys().collect();
            names.sort();
            let mut channels = Vec::new();
            for bone in names {
                let next = out.bones.len();
                let i = *out.bones.entry(bone.clone()).or_insert(next);
                let moves = &a.bones[bone];
                let all = [
                    (Kind::Position, &moves.position),
                    (Kind::Rotation, &moves.rotation),
                    (Kind::Scale, &moves.scale),
                ];
                channels.extend(all.into_iter().filter_map(|(k, c)| Some((i, k, c.clone()?))));
            }
            let clip = Clip {
                name: name.clone(),
                channels,
                sounds: a.sound_effects.clone(),
                end: a.animation_length.into(),
            };
            out.clips.insert(name.clone(), Arc::new(clip));
        }
        out
    }
    pub fn has(&self, name: &str) -> bool {
        self.clips.contains_key(name)
    }
}
/// A file's clips, by name.
pub type File = HashMap<String, BedrockAnimation>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Going,
    /// Over, with its last frame kept.
    Held,
    /// Over, and gone.
    Stopped,
}

/// `ObjectAnimationRunner`: a clip being played, and the one it is giving way to.
#[derive(Clone, Debug)]
struct Runner {
    clip: Arc<Clip>,
    play: Play,
    at: f64,
    running: bool,
    pausing: bool,
    mark: Mark,
    turn: Option<Turn>,
}
/// On the way from one clip to the next.
#[derive(Clone, Debug)]
struct Turn {
    to: Box<Runner>,
    from: Vec<From>,
    at: f64,
    long: f64,
}
/// Where a bone was as the next clip began, and whether that clip moves it too.
#[derive(Clone, Copy, Debug)]
struct From {
    bone: usize,
    kind: Kind,
    was: [f32; 3],
    shared: bool,
}

impl Runner {
    fn new(clip: Arc<Clip>, play: Play) -> Self {
        Self { clip, play, at: 0.0, running: true, pausing: false, mark: Mark::Going, turn: None }
    }
    /// The clip that counts when a script asks: the coming one, if there is one.
    fn last(&self) -> &Self {
        self.turn.as_ref().map_or(self, |t| &t.to)
    }
    fn over(&mut self, mark: Mark) {
        (self.at, self.running, self.mark) = (self.clip.end, false, mark);
    }

    /// Gives way to `to` over `long` seconds.
    fn transition(&mut self, to: Self, long: f64) {
        let mut from: Vec<From> = Vec::new();
        let mut add = |bone, kind, was| {
            if !from.iter().any(|f: &From| f.bone == bone && f.kind == kind) {
                let shared = to.clip.sample(bone, kind, 0.0).is_some();
                from.push(From { bone, kind, was, shared });
            }
        };
        match &self.turn {
            None => {
                for (bone, kind, c) in &self.clip.channels {
                    add(*bone, *kind, sample_channel(c, self.at as f32));
                }
            }
            // Caught on its way: from where the bones are by now. (TaCZ forgets those that only one
            // of the two clips moves, and they jump.)
            Some(t) => {
                for f in &t.from {
                    if let Some(v) = t.value(f, self.play) {
                        add(f.bone, f.kind, v);
                    }
                }
                for (bone, kind, c) in &t.to.clip.channels {
                    add(*bone, *kind, sample_channel(c, t.to.at as f32));
                }
            }
        }
        self.running = false;
        self.turn = Some(Turn { to: Box::new(to), from, at: 0.0, long });
    }

    /// Plays on by `dt`, and names the sounds passed on the way.
    fn advance(&mut self, dt: f64, sounds: &mut Vec<String>) {
        let was = self.at;
        if self.running {
            self.at += dt;
        }
        let end = self.clip.end;
        if self.running && self.at > end {
            match self.play {
                Play::Hold => self.over(Mark::Held),
                Play::Stop => self.over(Mark::Stopped),
                Play::Loop if end > 0.0 => self.at %= end,
                Play::Loop => self.at = 0.0,
            }
        }
        let now = self.at;
        if now == was && !(was == 0.0 && dt > 0.0) {
            return;
        }
        for (t, sound) in &self.clip.sounds {
            let t = f64::from(*t);
            let after = t > was || (was == 0.0 && t == 0.0);
            if if now < was { after || t <= now } else { after && t <= now } {
                sounds.push(sound.clone());
            }
        }
    }
}
impl Turn {
    fn done(&self) -> f32 {
        ease_out_quartic((self.at / self.long.max(1e-9)) as f32)
    }
    /// Where a bone is by now. None for one the coming clip leaves alone after a clip that stops:
    /// that one's hold on it ends at once.
    fn value(&self, f: &From, play: Play) -> Option<[f32; 3]> {
        let to = match self.to.clip.sample(f.bone, f.kind, self.to.at) {
            Some(v) => v,
            None if play == Play::Stop => return None,
            None => f.kind.rest(),
        };
        Some(f.kind.mix(f.was, to, self.done()))
    }
}

#[derive(Debug, Default)]
pub struct Controller {
    clips: Arc<Clips>,
    /// `DiscreteTrackArray`: each line's tracks, in the order they were asked for.
    lines: Vec<Vec<i64>>,
    runners: Vec<Option<Runner>>,
    blending: Vec<bool>,
    /// The pose, by the clips' numbers for bones, and whether a clip moves the bone now.
    pose: Vec<BoneTransform>,
    moved: Vec<bool>,
    constraint: Option<usize>,
}

impl Controller {
    pub fn new(clips: Arc<Clips>) -> Self {
        let n = clips.bones.len();
        Self {
            constraint: clips.bones.get("constraint").copied(),
            pose: vec![BoneTransform::default(); n],
            moved: vec![false; n],
            clips,
            ..Self::default()
        }
    }
    pub fn has(&self, name: &str) -> bool {
        self.clips.has(name)
    }
    /// The number the clips have for a bone, to ask for its pose by.
    pub fn bone(&self, name: &str) -> Option<usize> {
        self.clips.bones.get(name).copied()
    }
    pub fn pose(&self, bone: usize) -> BoneTransform {
        self.pose.get(bone).copied().unwrap_or_default()
    }
    pub fn moves(&self, bone: usize) -> bool {
        self.moved.get(bone).copied().unwrap_or(false)
    }

    // ---- tracks ----
    pub fn lines(&self) -> usize {
        self.lines.len()
    }
    pub fn ensure_lines(&mut self, n: usize) {
        if self.lines.len() < n {
            self.lines.resize(n, Vec::new());
        }
    }
    pub fn new_track(&mut self, line: usize) -> i64 {
        self.ensure_lines(line + 1);
        let track = self.lines.iter().map(Vec::len).sum::<usize>() as i64;
        self.lines[line].push(track);
        track
    }
    pub fn ensure_tracks(&mut self, line: usize, n: usize) {
        self.ensure_lines(line + 1);
        while self.lines[line].len() < n {
            self.new_track(line);
        }
    }
    pub fn track(&self, line: usize, i: usize) -> i64 {
        self.lines.get(line).and_then(|l| l.get(i)).copied().unwrap_or(-1)
    }
    pub fn idle_track(&mut self, line: usize, interrupt_holding: bool) -> i64 {
        let free = |track: &&i64| match self.runner(**track) {
            None => true,
            // Not the coming clip: this asks for the one that is there.
            Some(r) => r.mark == Mark::Stopped || (interrupt_holding && r.mark == Mark::Held),
        };
        let found = self.lines.get(line).and_then(|l| l.iter().find(free)).copied();
        found.unwrap_or_else(|| self.new_track(line))
    }
    fn runner(&self, track: i64) -> Option<&Runner> {
        self.runners.get(usize::try_from(track).ok()?)?.as_ref()
    }
    fn runner_mut(&mut self, track: i64) -> Option<&mut Runner> {
        self.runners.get_mut(usize::try_from(track).ok()?)?.as_mut()
    }

    // ---- what scripts do to them ----
    pub fn run(&mut self, name: &str, track: i64, blending: bool, play: Play, transition: f64) {
        let Ok(track) = usize::try_from(track) else { return };
        if self.blending.len() <= track {
            self.blending.resize(track + 1, false);
        }
        self.blending[track] = blending;
        let Some(clip) = self.clips.clips.get(name).cloned() else { return };
        if self.runners.len() <= track {
            self.runners.resize(track + 1, None);
        }
        let new = Runner::new(clip, play);
        match &mut self.runners[track] {
            // Also from one that is over: from its last frame.
            Some(old) if transition > 0.0 => old.transition(new, transition),
            slot => *slot = Some(new),
        }
    }
    pub fn stop(&mut self, track: i64) {
        let Some(r) = self.runner_mut(track) else { return };
        // A state that ends stops its track, also when the next one has just begun a clip there:
        // that clip goes on. One that is on its way for longer is the one that was meant. (TaCZ
        // misses it, and a shot in the first moments of an inspection doesn't end it.)
        if r.turn.as_ref().is_some_and(|t| t.at > 0.0)
            && let Some(t) = r.turn.take()
        {
            *r = *t.to;
        }
        r.over(Mark::Stopped);
    }
    pub fn hold(&mut self, track: i64) {
        if let Some(r) = self.runner_mut(track) {
            r.over(Mark::Held);
        }
    }
    pub fn pause(&mut self, track: i64) {
        if let Some(r) = self.runner_mut(track) {
            (r.running, r.pausing) = (false, true);
        }
    }
    pub fn resume(&mut self, track: i64) {
        if let Some(r) = self.runner_mut(track) {
            (r.running, r.pausing, r.mark) = (true, false, Mark::Going);
        }
    }
    /// Sets how far a clip is, or moves it by that much.
    pub fn progress(&mut self, track: i64, by: f64, of_whole: bool, relative: bool) {
        let Some(mut r) = self.runner_mut(track) else { return };
        if !(r.running || (r.pausing && !relative)) {
            match &mut r.turn {
                Some(t) => r = &mut t.to,
                None => return,
            }
        }
        let by = if of_whole { by * r.clip.end } else { by };
        r.at = if relative { r.at + by } else { by };
        r.mark = Mark::Going;
    }
    pub fn is_held(&self, track: i64) -> bool {
        self.runner(track).is_some_and(|r| r.last().mark == Mark::Held)
    }
    pub fn is_stopped(&self, track: i64) -> bool {
        self.runner(track).is_none_or(|r| r.last().mark == Mark::Stopped)
    }
    /// TaCZ's own answer: true for a clip that isn't paused.
    pub fn is_pause(&self, track: i64) -> bool {
        self.runner(track).is_some_and(|r| !r.last().pausing)
    }

    /// What plays on tracks that don't blend, with how far it is and whether it is over.
    pub fn playing(&self) -> impl Iterator<Item = (&str, f64, bool)> {
        self.lines.iter().flatten().filter_map(|t| {
            let blends = self.blending.get(*t as usize).copied().unwrap_or(false);
            let r = self.runner(*t)?.last();
            let gone = blends || r.mark == Mark::Stopped;
            (!gone).then_some((r.clip.name.as_str(), r.at, r.mark == Mark::Held))
        })
    }

    /// A frame, `dt` seconds after the last. Gives the sounds to play.
    pub fn update(&mut self, dt: f64) -> Vec<String> {
        let mut sounds = Vec::new();
        self.pose.fill(BoneTransform::default());
        self.moved.fill(false);
        let order: Vec<usize> = self.lines.iter().flatten().map(|t| *t as usize).collect();
        for track in order {
            let Some(mut r) = self.runners.get_mut(track).and_then(Option::take) else { continue };
            let blend = self.blending.get(track).copied().unwrap_or(false);
            if let Some(mut t) = r.turn.take() {
                t.at += dt;
                let over = t.at >= t.long;
                if !over {
                    // The coming clip is read where it was: it moves on only after this.
                    for f in &t.from {
                        if let Some(v) = t.value(f, r.play) {
                            self.put(f.bone, f.kind, v, blend);
                        }
                    }
                }
                let left = if over { Vec::new() } else { std::mem::take(&mut t.from) };
                t.to.advance(dt, &mut sounds);
                self.show(&t.to, &left, blend);
                t.from = left;
                if over {
                    r = *t.to;
                } else {
                    r.turn = Some(t);
                }
            } else if r.running || r.pausing || r.mark == Mark::Held {
                r.advance(dt, &mut sounds);
                self.show(&r, &[], blend);
            }
            self.runners[track] = Some(r);
        }
        sounds
    }
    /// A clip's own frame, without the bones that are still on their way to it.
    fn show(&mut self, r: &Runner, coming: &[From], blend: bool) {
        for (bone, kind, c) in &r.clip.channels {
            if !coming.iter().any(|f| f.shared && f.bone == *bone && f.kind == *kind) {
                self.put(*bone, *kind, sample_channel(c, r.at as f32), blend);
            }
        }
    }
    /// `AnimationListener.update`.
    fn put(&mut self, bone: usize, kind: Kind, v: [f32; 3], blend: bool) {
        self.moved[bone] = true;
        let p = &mut self.pose[bone];
        let at = match kind {
            Kind::Position => &mut p.position,
            Kind::Rotation => &mut p.rotation,
            Kind::Scale => &mut p.scale,
        };
        let limits = self.constraint == Some(bone) && kind != Kind::Scale;
        for (at, v) in at.iter_mut().zip(v) {
            *at = match (limits, blend, kind) {
                (true, true, _) => at.max(v.abs()),
                (true, false, _) => v.abs(),
                (_, false, _) => v,
                (_, true, Kind::Scale) => *at * v,
                (_, true, _) => *at + v,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_render::animation::parse_bedrock_animations;

    fn controller(json: &str) -> Controller {
        let file = parse_bedrock_animations(&format!(r#"{{"animations": {json}}}"#)).unwrap();
        let mut c = Controller::new(Arc::new(Clips::new([&file.animations])));
        c.ensure_tracks(0, 2);
        c.ensure_tracks(1, 1);
        c
    }
    const MOVES: &str = r#"{
        "idle": {"bones": {"root": {"position": [0, 2, 0]}}},
        "draw": {"bones": {"root": {"position": {"0.0": [0, 9, 0], "0.4": [0, 5, 0]}}}},
        "reload": {"bones": {
            "root": {"position": {"0.0": [0, 1, 0], "1.0": [0, 3, 0]}},
            "mag": {"position": {"0.0": [0, -4, 0], "1.0": [0, 0, 0]}}},
            "sound_effects": {"0.05": {"effect": "tacz:mag_out"}, "0.9": {"effect": "tacz:mag_in"}}},
        "walk": {"bones": {"root": {"position": [0, 0.5, 0], "rotation": [0, 0, 10]}}},
        "limits": {"bones": {"constraint": {"position": [-1, 0, 0.5]}}}
    }"#;
    fn root(c: &Controller) -> [f32; 3] {
        c.pose(c.bone("root").unwrap()).position
    }

    /// A clip that follows one that is over starts from that one's last frame.
    #[test]
    fn a_clip_blends_on_from_one_that_is_over() {
        let mut c = controller(MOVES);
        let t = c.track(0, 0);
        c.run("draw", t, false, Play::Stop, 0.0);
        c.update(0.5);
        assert!(c.is_stopped(t));
        c.update(0.1);
        assert_eq!(root(&c), [0.0; 3], "it holds nothing any more");
        c.run("reload", t, false, Play::Stop, 0.2);
        assert!(!c.is_stopped(t));
        c.update(0.001);
        assert!((root(&c)[1] - 5.0).abs() < 0.15, "{:?}", root(&c));
        c.update(0.3);
        assert!(root(&c)[1] < 2.0);
    }
    /// What only the coming clip moves is there at once, and its sounds are heard from the start.
    #[test]
    fn the_coming_clip_is_heard_and_seen_while_it_blends_in() {
        let mut c = controller(MOVES);
        let t = c.track(0, 0);
        c.run("idle", t, false, Play::Loop, 0.0);
        c.update(0.1);
        c.run("reload", t, false, Play::Stop, 0.2);
        let sounds = c.update(0.1);
        assert_eq!(sounds, ["tacz:mag_out"]);
        let mag = c.pose(c.bone("mag").unwrap()).position[1];
        assert!((mag + 3.6).abs() < 1e-3, "{mag}");
        assert_eq!(c.update(0.7), Vec::<String>::new());
        assert_eq!(c.update(0.15), ["tacz:mag_in"]);
    }
    #[test]
    fn a_blending_track_adds_and_another_sets() {
        let mut c = controller(MOVES);
        let (main, over) = (c.track(0, 0), c.track(1, 0));
        c.run("idle", main, false, Play::Loop, 0.0);
        c.run("walk", over, true, Play::Loop, 0.0);
        c.update(0.1);
        assert_eq!(root(&c), [0.0, 2.5, 0.0]);
        c.run("walk", over, false, Play::Loop, 0.0);
        c.update(0.1);
        assert_eq!(root(&c), [0.0, 0.5, 0.0]);
    }
    /// Turned round halfway, nothing jumps.
    #[test]
    fn a_clip_caught_on_its_way_goes_on_from_there() {
        let mut c = controller(MOVES);
        let t = c.track(0, 0);
        c.run("draw", t, false, Play::Hold, 0.0);
        c.update(0.0);
        c.run("reload", t, false, Play::Stop, 0.4);
        c.update(0.05);
        let (was, mag) = (root(&c)[1], c.pose(c.bone("mag").unwrap()).position[1]);
        c.run("idle", t, false, Play::Loop, 0.4);
        c.update(0.0);
        assert!((root(&c)[1] - was).abs() < 0.2, "{was} {:?}", root(&c));
        assert!((c.pose(c.bone("mag").unwrap()).position[1] - mag).abs() < 0.2);
    }
    #[test]
    fn scripts_ask_as_taczs_do() {
        let mut c = controller(MOVES);
        assert_eq!((c.track(0, 0), c.track(0, 1), c.track(1, 0), c.track(3, 0)), (0, 1, 2, -1));
        assert_eq!(c.idle_track(0, false), 0);
        c.run("draw", 0, false, Play::Hold, 0.0);
        assert_eq!(c.idle_track(0, false), 1);
        c.update(1.0);
        assert!(c.is_held(0) && !c.is_stopped(0));
        assert_eq!((c.idle_track(0, false), c.idle_track(0, true)), (1, 0));
        // A held clip can't be moved, one that runs can, and by its whole.
        c.progress(0, 0.5, true, false);
        assert!(c.is_held(0));
        c.run("reload", 0, false, Play::Stop, 0.0);
        c.progress(0, 0.5, true, false);
        c.update(0.0);
        assert_eq!(root(&c)[1], 2.0);
        c.run("missing", 0, false, Play::Stop, 0.0);
        assert_eq!(c.playing().next().unwrap().0, "reload");
    }
    /// The bone that says how steady an aimed gun is held takes the most any track asks for.
    #[test]
    fn limits_are_without_a_sign() {
        let mut c = controller(MOVES);
        c.run("limits", 0, false, Play::Loop, 0.0);
        c.run("limits", 2, true, Play::Loop, 0.0);
        c.update(0.1);
        assert_eq!(c.pose(c.bone("constraint").unwrap()).position, [1.0, 0.0, 0.5]);
    }
}
