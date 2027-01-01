//! Bullets on their way, as every player near them sees them (`EntityKineticBullet` on a client and
//! `EntityBulletRenderer`): the glowing streak of a tracer, and the rocket or grenade itself.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use mod_api::{ClientHost, WorldDepth, WorldDrawContext, WorldLine, WorldQuad};

use crate::gunpack::ResourceId;
use crate::network::packets::ServerMessageBullets;

/// More than this at once and the oldest go.
const MOST: usize = 512;
/// How thick a tracer is, in pixels.
const WIDTH: f32 = 2.0;

/// A projectile's model as coloured faces, in blocks: x right, y up, z back.
pub type Body = Vec<([[f32; 3]; 4], u32)>;

#[derive(Clone, Debug)]
pub struct Flight {
    pub id: i32,
    shooter: i32,
    /// The player's own, seen through their own eyes.
    own: bool,
    was: [f64; 3],
    pos: [f64; 3],
    vel: [f64; 3],
    gravity: f64,
    friction: f64,
    age: i32,
    life: i32,
    /// Where it ends, once the server has said so.
    end: Option<[f64; 3]>,
    tracer: Option<u32>,
    size: f32,
    /// From the eye to the muzzle, for the player's own.
    muzzle: [f64; 3],
    body: Option<Arc<Body>>,
}

fn len(v: [f64; 3]) -> f64 {
    v.iter().map(|c| c * c).sum::<f64>().sqrt()
}
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}
/// `a` and `k` times `b`.
fn add(a: [f64; 3], b: [f64; 3], k: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + b[i] * k)
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Flight {
    /// `EntityKineticBullet.tick`: on by its speed, then slower and lower.
    fn step(&mut self) -> bool {
        self.age += 1;
        self.was = self.pos;
        if let Some(end) = self.end {
            // It got there in the last step.
            if self.pos == end {
                return false;
            }
            let (left, way) = (sub(end, self.pos), len(self.vel));
            if len(left) <= way || left.iter().zip(self.vel).map(|(a, b)| a * b).sum::<f64>() <= 0.0 {
                self.pos = end;
                return true;
            }
        }
        self.pos = add(self.pos, self.vel, 1.0);
        self.vel = self.vel.map(|v| v * (1.0 - self.friction));
        self.vel[1] -= self.gravity;
        self.age < self.life
    }

    /// The streak's two ends, `t` of the way from the last tick to the next, for a shooter whose eye
    /// is at `eye`. Nothing of it shows while it is still at the barrel.
    fn streak(&self, eye: [f64; 3], t: f64) -> Option<[[f64; 3]; 2]> {
        let speed = len(self.vel);
        let head = add(self.was, sub(self.pos, self.was), t);
        let from_eye = len(sub(head, eye));
        if speed < 1e-6 || (self.age < 5 && from_eye <= 2.0) {
            return None;
        }
        let long = (0.85 * speed).min(from_eye * 0.8);
        // It leaves the barrel, and has come over to the line of sight at 50 blocks.
        let aside = if self.own { self.muzzle.map(|v| v * ((50.0 - from_eye).max(0.0) / 50.0)) } else { [0.0, -0.2, 0.0] };
        let head = add(head, aside, 1.0);
        Some([add(head, self.vel, -long / speed), head])
    }

    fn body_quads(&self, t: f64, out: &mut Vec<WorldQuad>) {
        let Some(body) = &self.body else { return };
        let speed = len(self.vel);
        if speed < 1e-6 {
            return;
        }
        let at = add(self.was, sub(self.pos, self.was), t);
        let back = self.vel.map(|v| -v / speed);
        let mut right = cross(back.map(|v| -v), [0.0, 1.0, 0.0]);
        if len(right) < 1e-6 {
            right = [1.0, 0.0, 0.0];
        }
        let l = len(right);
        let right = right.map(|v| v / l);
        let up = cross(back, right);
        for (corners, rgb) in body.iter() {
            let c = corners.map(|[x, y, z]| {
                let p = add(add(at, right, x.into()), up, y.into());
                add(p, back, z.into())
            });
            let argb = 0xFF00_0000 | rgb;
            out.push(WorldQuad::new(c, argb, WorldDepth::Tested));
            out.push(WorldQuad::new([c[3], c[2], c[1], c[0]], argb, WorldDepth::Tested));
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Flights {
    all: Vec<Flight>,
    ticked: Option<Instant>,
    /// The models of rockets and grenades, by ammo; `None` for plain bullets.
    pub bodies: HashMap<ResourceId, Option<Arc<Body>>>,
}

impl Flights {
    /// Bullets the server has just fired. `muzzle` is where the player's own barrel is from their eye.
    pub fn fired(&mut self, msg: &ServerMessageBullets, rgb: u32, own: bool, muzzle: [f64; 3], body: Option<&Arc<Body>>) {
        for (i, v) in msg.velocities.chunks_exact(3).enumerate() {
            let tracer = msg.tracers.get(i).copied().unwrap_or(false).then_some(rgb);
            if tracer.is_none() && body.is_none() {
                continue;
            }
            let at = [msg.x, msg.y, msg.z];
            self.all.push(Flight {
                id: msg.first_id.wrapping_add(i as i32),
                shooter: msg.shooter,
                own,
                was: at,
                pos: at,
                vel: [v[0].into(), v[1].into(), v[2].into()],
                gravity: msg.gravity.into(),
                friction: f64::from(msg.friction).clamp(0.0, 1.0),
                age: 0,
                life: msg.life.max(1),
                end: None,
                tracer,
                size: 1.0,
                muzzle,
                body: body.cloned(),
            });
        }
        let over = self.all.len().saturating_sub(MOST);
        self.all.drain(..over);
    }
    /// A bullet has hit something there.
    pub fn ended(&mut self, id: i32, at: [f64; 3]) {
        if let Some(f) = self.all.iter_mut().find(|f| f.id == id) {
            f.end = Some(at);
        }
    }
    pub fn tick(&mut self) {
        self.all.retain_mut(Flight::step);
        self.ticked = Some(Instant::now());
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn clear(&mut self) {
        self.all.clear();
    }

    pub fn draw(&self, host: &dyn ClientHost, ctx: &mut dyn WorldDrawContext, own_tracers: bool) {
        let t = self.ticked.map_or(1.0, |at| (at.elapsed().as_secs_f64() * 20.0).min(1.0));
        let (mut lines, mut quads) = (Vec::new(), Vec::new());
        for f in &self.all {
            f.body_quads(t, &mut quads);
            let Some(rgb) = f.tracer.filter(|_| own_tracers || !f.own) else { continue };
            let shooter = if f.own { host.local_player().map(|p| p.entity()) } else { host.entity(f.shooter as u32) };
            let Some(eye) = shooter.and_then(|e| e.eye_position(host)) else { continue };
            if let Some([tail, head]) = f.streak(eye, t) {
                lines.push(WorldLine::new(tail, head, 0xFF00_0000 | rgb, WIDTH * f.size, WorldDepth::Tested));
            }
        }
        if !lines.is_empty() {
            let _ = ctx.lines(&lines);
        }
        if !quads.is_empty() {
            let _ = ctx.quads(&quads);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(velocities: Vec<f32>, own: bool) -> Flights {
        let mut all = Flights::default();
        let msg = ServerMessageBullets {
            first_id: 7,
            shooter: 1,
            gun_id: "tacz:ak47".into(),
            ammo_id: "tacz:762x39".into(),
            x: 0.0,
            y: 65.0,
            z: 0.0,
            tracers: vec![true; velocities.len() / 3],
            velocities,
            gravity: 0.1,
            friction: 0.0,
            life: 20,
        };
        all.fired(&msg, 0x00FF_9933, own, [0.2, -0.1, 0.6], None);
        all
    }

    #[test]
    fn a_tracer_trails_behind_and_ends_where_the_bullet_hit() {
        let mut all = shot(vec![0.0, 0.0, 10.0], false);
        let eye = [0.0, 65.0, 0.0];
        assert!(all.all[0].streak(eye, 1.0).is_none(), "still in the barrel");
        all.tick();
        let [tail, head] = all.all[0].streak(eye, 1.0).unwrap();
        assert!((head[2] - 10.0).abs() < 1e-6 && (head[1] - 64.8).abs() < 1e-6);
        assert!((len(sub(head, tail)) - 8.0).abs() < 0.01, "no longer than 0.8 of the way");
        all.ended(7, [0.0, 64.9, 14.0]);
        all.tick();
        assert_eq!(all.all[0].pos, [0.0, 64.9, 14.0]);
        all.tick();
        assert!(all.is_empty());
    }
    #[test]
    fn the_players_own_starts_at_the_muzzle_and_comes_over_to_the_crosshair() {
        let mut all = shot(vec![0.0, 0.0, 25.0], true);
        let eye = [0.0, 65.0, 0.0];
        all.tick();
        let [_, near] = all.all[0].streak(eye, 1.0).unwrap();
        assert!((near[0] - 0.1).abs() < 0.01, "{near:?}");
        all.tick();
        let [_, far] = all.all[0].streak(eye, 1.0).unwrap();
        assert!(far[0].abs() < 0.01, "{far:?}");
    }
    #[test]
    fn pellets_keep_their_own_ids_and_old_ones_go() {
        let mut all = shot(vec![1.0; 9], false);
        assert_eq!(all.all.iter().map(|f| f.id).collect::<Vec<_>>(), [7, 8, 9]);
        all.ended(8, [0.5, 65.5, 0.5]);
        assert!(all.all[1].end.is_some() && all.all[0].end.is_none());
        for _ in 0..30 {
            all.tick();
        }
        assert!(all.is_empty());
    }
    #[test]
    fn a_rocket_flies_nose_first() {
        let mut all = shot(vec![0.0, 0.0, 2.0], false);
        // One face at the nose: a block ahead of the middle.
        all.all[0].body = Some(Arc::new(vec![([[0.0, 0.0, -1.0], [0.0, 0.1, -1.0], [0.1, 0.1, -1.0], [0.1, 0.0, -1.0]], 0xFFFFFF)]));
        let mut quads = Vec::new();
        all.all[0].body_quads(1.0, &mut quads);
        assert_eq!(quads.len(), 2);
        assert!((quads[0].corners[0][2] - 1.0).abs() < 1e-6, "{:?}", quads[0].corners);
        assert!(quads[0].corners[1][1] > 65.0);
    }
}
