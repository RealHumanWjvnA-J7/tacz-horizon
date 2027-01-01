//! What players see and hear where a bullet hits a block: `HitBlockEffectHandler` and
//! `HitSurfaceParticleSpawner`.

use mod_api::{
    HostBlockStates,
    BlockState, ClientHost, LevelRef, ParticleOptions, SoundPlay, SoundSource,
};

use super::ClientRenderState;
use crate::gunpack::ResourceId;
use crate::gunpack::store::GunPackStore;
use crate::network::packets::ServerMessageBulletHitBlock;
use crate::runtime::{BLOCK_PARTICLE, LAVA_PARTICLE};
use crate::strike::normal;

/// A step sound carries this far.
const HEARD: f64 = 64.0;
/// Crumbs of one hit, unless the ammo says otherwise.
const CRUMBS: u32 = 3;
const MOST_CRUMBS: u32 = 32;

/// The part of a block that a mark at `at` sits on.
fn under(block: [i32; 3], at: [f64; 3]) -> [f64; 6] {
    let lo = |i: usize| (at[i] - 0.1).max(f64::from(block[i]));
    let hi = |i: usize| (at[i] + 0.1).min(f64::from(block[i]) + 1.0);
    [lo(0), lo(1), lo(2), hi(0), hi(1), hi(2)]
}
/// Whether the block is still there to carry a mark. Where the client doesn't know, it is.
pub fn carries(host: &dyn ClientHost, level: LevelRef, block: [i32; 3], at: [f64; 3]) -> bool {
    level.collision_boxes(host, under(block, at)).is_none_or(|boxes| !boxes.is_empty())
}

/// A number from -1 to 1, mostly near 0.
fn bell(next: &mut impl FnMut() -> f64) -> f64 {
    let sum: f64 = (0..6).map(|_| next()).sum();
    (sum - 3.0) / 1.5
}
/// Off the surface, within a cone, as `randomVelocity`.
fn away(n: [i32; 3], speed: f64, stray: f64, angle: f64, next: &mut impl FnMut() -> f64) -> [f64; 3] {
    let n = n.map(f64::from);
    let wide = angle.to_radians().tan();
    let v: [f64; 3] = std::array::from_fn(|i| n[i] + if n[i] == 0.0 { bell(next) * wide } else { 0.0 });
    let len = v.iter().map(|c| c * c).sum::<f64>().sqrt().max(1e-6);
    v.map(|c| c / len * speed + bell(next) * stray)
}

/// The texture a block's crumbs are cut from, and the colour it is tinted.
fn crumb(host: &dyn ClientHost, state: BlockState, at: [i32; 3]) -> Option<(String, u32)> {
    let sprites = host.block_sprites(&[state]).pop()??;
    // The crumbs of a block such as grass are of its lower part, which has no tint.
    let sides = &sprites.sides;
    let face = [0, 2, 1, 3, 4, 5].iter().find_map(|i| sides[*i].first())?;
    let tint = host.block_tint_color(state, face.tint_index, at).unwrap_or(0xFF_FFFF);
    // Crumbs are drawn at 0.6 of the block's light.
    let dim = |shift: u32| ((((tint >> shift) & 0xFF) as f32 * 0.6) as u32) << shift;
    Some((face.texture.clone(), dim(16) | dim(8) | dim(0)))
}

pub fn show(
    host: &mut dyn ClientHost,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    msg: &ServerMessageBulletHitBlock,
) {
    let at = [msg.hit_x, msg.hit_y, msg.hit_z];
    let block = [msg.block_x, msg.block_y, msg.block_z];
    cr.flights.ended(msg.bullet_id, at);
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let (Some(level), Some(me)) = (player.level(host), player.position(host)) else { return };
    let Some(state) = level.block_state(host, block) else { return };
    let air = host.block_states().is_air(state) == Some(true);
    let name = crate::interact::block_name(host, state);
    if air || name.as_deref() == Some(crate::props::BLOCK_TARGET) || !carries(host, level, block, at) {
        return;
    }
    let far = (0..3).map(|i| (me[i] - at[i]).powi(2)).sum::<f64>().sqrt();
    let ammo = ResourceId::parse(&msg.ammo_id)
        .ok()
        .and_then(|id| store.ammo_index.get(&id))
        .and_then(|i| cr.assets.ammo_displays.get(&i.display))
        .cloned();
    let gun = ResourceId::parse(&msg.gun_id)
        .ok()
        .and_then(|id| cr.assets.resolve_gun_display(store, &id).cloned());

    let mut seed = u64::from(msg.bullet_id as u32).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    if crate::config::HIT_PARTICLES.get() && far <= f64::from(crate::config::HIT_PARTICLE_DISTANCE.get()) {
        let n = normal(msg.direction);
        let count = ammo.as_ref().and_then(|a| a.hit_block_particle_count).unwrap_or(CRUMBS);
        let options = if msg.incendiary {
            LAVA_PARTICLE.get().map(|k| ParticleOptions::simple(*k))
        } else {
            BLOCK_PARTICLE.get().and_then(|k| {
                let (texture, tint) = crumb(host, state, block)?;
                Some(ParticleOptions::block(*k, texture, tint))
            })
        };
        if let Some(options) = options {
            for _ in 0..count.min(MOST_CRUMBS) {
                let from = std::array::from_fn(|i| at[i] + f64::from(n[i]) * 0.03 + bell(&mut next) * 0.01);
                let _ = host.add_particle(&options, from, away(n, 0.14, 0.015, 30.0, &mut next));
            }
        }
        if crate::config::HIT_EXTRA_PARTICLES.get() {
            for more in ammo.iter().flat_map(|a| &a.hit_surface_particles) {
                cr.dust.spawn(at, msg.direction, more);
            }
        }
    }

    if far <= HEARD
        && let Some(sound) = host.block_states().sound(state)
        && cr.step_sounds.insert(sound.step.to_string())
    {
        let play = SoundPlay::at(&sound.step, SoundSource::Blocks, at)
            .with_volume(sound.volume * 0.6)
            .with_pitch(sound.pitch * (0.9 + next() as f32 * 0.2));
        let _ = host.play_local_sound(&play, 0);
    }

    let holes = gun.as_ref().and_then(|g| g.ammo.as_ref()?.enable_bullet_hole);
    if holes.or_else(|| ammo.as_ref().and_then(|a| a.enable_bullet_hole)).unwrap_or(true) {
        let colour = tracer_colour(gun.as_deref(), ammo.as_ref());
        // It glows in the tracer's colour, towards red, and cools to black.
        let hot = colour.map_or(0xFF2E14, |c| {
            let r = ((c >> 16) & 0xFF).max(245);
            (r << 16) | ((((c >> 8) & 0xFF) / 4).min(90) << 8) | ((c & 0xFF) / 6).min(40)
        });
        cr.bullet_holes.spawn_on(block, at, msg.direction, hot);
    }
}

/// The gun's own colour for its tracers, else its ammo's.
pub fn tracer_colour(
    gun: Option<&super::display_data::GunDisplay>,
    ammo: Option<&super::display_data::AmmoDisplay>,
) -> Option<u32> {
    let of_gun = gun.and_then(|g| g.ammo.as_ref()?.tracer_color.as_deref());
    let text = of_gun.or_else(|| ammo.and_then(|a| a.tracer_color.as_deref()))?;
    u32::from_str_radix(text.trim_start_matches('#'), 16).ok()
}

/// The coloured faces of a projectile's model, if its ammo has one (`entity` in its display).
pub fn body_of(cr: &mut ClientRenderState, ammo: &super::display_data::AmmoDisplay) -> Option<super::flights::Body> {
    let look = ammo.entity.as_ref()?;
    let geo = super::bedrock_geo::parse_bedrock_geo(&cr.assets.read_geo_json(look.model.as_ref()?)?).ok()?;
    let texture = cr.assets.get_texture(look.texture.as_ref()?)?;
    let mut model = super::bedrock_geo::bake_model(&geo);
    super::reticle::flatten(&mut model);
    let faces = model.bones.iter().flat_map(|b| &b.faces);
    Some(
        faces
            .filter_map(|f| Some((f.corners, super::props::shaded_rgb(texture, f)?)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_looks_at_its_own_block_only() {
        let edge = under([10, 64, -4], [10.95, 64.5, -3.0]);
        assert_eq!(edge[3], 11.0);
        assert_eq!(edge[5], -3.0);
        assert!((edge[2] + 3.1).abs() < 1e-9);
    }
    #[test]
    fn crumbs_fly_off_the_wall() {
        let mut x = 0.37_f64;
        let mut next = || {
            x = (x * 7.31 + 0.13).fract();
            x
        };
        for side in 0..6 {
            let n = normal(side);
            for _ in 0..40 {
                let v = away(n, 0.14, 0.015, 30.0, &mut next);
                let out: f64 = (0..3).map(|i| v[i] * f64::from(n[i])).sum();
                assert!(out > 0.03 && out < 0.2, "{side}: {v:?}");
            }
        }
    }
    /// The default pack's rocket and grenade have bodies; its bullets have none.
    #[test]
    fn rockets_have_a_body() {
        let (Some(store), Some(dir)) =
            (crate::gunpack::store::real_packs(), std::env::var_os("TACZ_PACK_DIR"))
        else {
            return;
        };
        let mut cr = ClientRenderState::default();
        cr.assets.load_from_dir(std::path::Path::new(&dir));
        for (id, has) in [("tacz:rpg_rocket", true), ("tacz:40mm", true), ("tacz:9mm", false)] {
            let index = &store.ammo_index[&ResourceId::parse(id).unwrap()];
            let ammo = cr.assets.ammo_displays[&index.display].clone();
            assert_eq!(body_of(&mut cr, &ammo).is_some_and(|b| b.len() > 20), has, "{id}");
        }
    }
}
