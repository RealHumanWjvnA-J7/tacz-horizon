//! What a bullet does to the block it ends in, on the server: `EntityKineticBullet.onHitBlock`, the
//! handlers of `AmmoHitBlockEvent` (`BellRing`, `DestroyGlassBlock`), and what the game's own
//! blocks do when any projectile strikes them (`BlockBehaviour.onProjectileHit`).

use mod_api::{
    HostBlockStates,
    BlockFace, BlockState, BlockUpdateFlags, Direction, EntityRef, GameEventContext, LevelRef,
    ParticleOptions, PlayerRef, RandomSource, ServerHost, SoundSource, SupportType,
};

use crate::ballistics::raycast::{is_fragile_destructible_block, is_pot_block};
use crate::interact::{block_in, block_name};
use crate::runtime::LAVA_PARTICLE;

/// Where a bullet met a block.
#[derive(Clone, Copy, Debug)]
pub struct Strike {
    pub level: LevelRef,
    pub owner: Option<EntityRef>,
    pub block: [i32; 3],
    pub at: [f64; 3],
    /// The struck side, as the game counts them: down, up, north, south, west, east.
    pub side: u8,
}

/// The way a side faces.
pub fn normal(side: u8) -> [i32; 3] {
    [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]][usize::from(side.min(5))]
}
/// The side that faces `n`.
pub fn side_of(n: [f64; 3]) -> u8 {
    (0..6).max_by(|a, b| {
        let along = |s: &u8| normal(*s).iter().zip(n).map(|(a, b)| f64::from(*a) * b).sum::<f64>();
        along(a).total_cmp(&along(b))
    })
    .unwrap_or(1)
}

/// `TargetBlock.getRedstoneStrength`: 15 in the middle, 1 at the edge.
pub fn target_power(at: [f64; 3], side: u8) -> i32 {
    let off = |v: f64| (v - v.floor() - 0.5).abs();
    let across = match side {
        0 | 1 => [at[0], at[2]],
        2 | 3 => [at[0], at[1]],
        _ => [at[1], at[2]],
    };
    let from_middle = off(across[0]).max(off(across[1]));
    ((15.0 * ((0.5 - from_middle) / 0.5).clamp(0.0, 1.0)).ceil() as i32).max(1)
}

/// A state's name with one property changed.
pub(crate) fn with(name: &str, property: &str, value: &str) -> Option<String> {
    let (block, rest) = name.strip_suffix(']')?.split_once('[')?;
    let mut found = false;
    let all: Vec<String> = rest
        .split(',')
        .map(|p| {
            if p.split('=').next() == Some(property) {
                found = true;
                format!("{property}={value}")
            } else {
                p.to_owned()
            }
        })
        .collect();
    found.then(|| format!("{block}[{}]", all.join(",")))
}

impl Strike {
    fn set(&self, host: &mut dyn ServerHost, name: &str, flags: BlockUpdateFlags) -> bool {
        host.block_state_id(name)
            .is_some_and(|state| matches!(self.level.set_block(host, self.block, state, flags), Ok(true)))
    }
    fn sound(&self, host: &mut dyn ServerHost, name: &str, volume: f32, pitch: [f32; 2]) {
        let r = self.level.with_random(host, |r| r.next_float()).unwrap_or(0.5);
        let pitch = pitch[0] + r * (pitch[1] - pitch[0]);
        let at = self.block.map(|v| f64::from(v) + 0.5);
        let _ = self.level.play_sound(host, name, at, SoundSource::Blocks, volume, pitch);
    }
    fn changed(&self, host: &mut dyn ServerHost) {
        let at = self.block.map(|v| f64::from(v) + 0.5);
        let context = GameEventContext { source_entity: self.owner, affected_state: None };
        let _ = self.level.game_event(host, "minecraft:block_change", at, context);
    }

    /// The block's own answer. True when it broke, so that no hole is left in it.
    pub fn answer(&self, host: &mut dyn ServerHost) -> bool {
        let Some(state) = self.level.block_state(host, self.block) else { return false };
        let Some(full) = host.block_state_string(state) else { return false };
        let name = full.split('[').next().unwrap_or_default();
        let both = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
        match name {
            "minecraft:bell" => {
                if let Some(bell) = host.block_key(name) {
                    let side = i32::from(self.side);
                    let _ = self.level.block_event(host, self.block, bell, 1, side);
                    self.sound(host, "minecraft:block.bell.use", 2.0, [1.0, 1.0]);
                    self.changed(host);
                }
            }
            "minecraft:target" => {
                // One that is lit stays as it is until its time is up.
                let power = target_power(self.at, self.side).to_string();
                if full.contains("power=0")
                    && let Some(lit) = with(&full, "power", &power)
                    && self.set(host, &lit, both)
                    && let Some(key) = host.block_key(name)
                {
                    let _ = self.level.schedule_block_tick(host, self.block, key, 8);
                }
            }
            "minecraft:big_dripleaf" => {
                if let Some(tilted) = with(&full, "tilt", "full").filter(|t| *t != full)
                    && self.set(host, &tilted, both)
                    && let Some(key) = host.block_key(name)
                {
                    self.sound(host, "minecraft:block.big_dripleaf.tilt_down", 1.0, [0.8, 1.2]);
                    self.changed(host);
                    let _ = self.level.schedule_block_tick(host, self.block, key, 100);
                }
            }
            _ if name.contains("amethyst") => {
                self.sound(host, "minecraft:block.amethyst_block.chime", 1.0, [0.5, 1.7]);
            }
            _ => {}
        }
        self.breaks(host, state, &full)
    }

    /// `DestroyGlassBlock`, and the pots and flowers that an arrow would break too.
    fn breaks(&self, host: &mut dyn ServerHost, state: BlockState, full: &str) -> bool {
        if !crate::config::DESTROY_GLASS.get() {
            return false;
        }
        let name = full.split('[').next().unwrap_or_default();
        let frail = is_fragile_destructible_block(name)
            || name == "minecraft:chorus_flower"
            || block_in(host, name, "c:glass_blocks")
            || block_in(host, name, "c:glass_panes")
            || block_in(host, name, "tacz:bullet_destroy");
        let hard = host.block_states().destroy_speed(state).unwrap_or(-1.0);
        if !frail || !(0.0..=crate::config::BREAKABLE_HARDNESS.get()).contains(&hard) {
            return false;
        }
        // A cracked pot falls into its sherds.
        if let Some(cracked) = with(full, "cracked", "true") {
            let _ = self.set(host, &cracked, BlockUpdateFlags::KNOWN_SHAPE);
        }
        let drops = is_pot_block(name) || name == "minecraft:chorus_flower";
        let broke = self.level.destroy_block_with_entity(host, self.block, drops, self.owner, None, false);
        matches!(broke, Ok(Some(_)))
    }

    /// Incendiary rounds light what they hit, where a flint and steel could.
    pub fn ignite(&self, host: &mut dyn ServerHost) {
        let Some(&lava) = LAVA_PARTICLE.get() else { return };
        let lava = ParticleOptions::simple(lava);
        let _ = self.level.send_particles(host, &lava, None, self.at, [0.0; 3], 0.0, 1);
        if !crate::config::IGNITE_BLOCK.get() {
            return;
        }
        let n = normal(self.side);
        let to = [0, 1, 2].map(|i| self.block[i] + n[i]);
        let Some(there) = self.level.block_state(host, to) else { return };
        if host.block_states().is_air(there) != Some(true) {
            return;
        }
        let Some(fire) = self.fire_for(host, to) else { return };
        if self.level.can_survive(host, to, fire) != Ok(true) {
            return;
        }
        let both = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
        if matches!(self.level.set_block(host, to, fire, both), Ok(true)) {
            let mut near = || self.level.with_random(host, |r| r.next_float()).map_or(0.0, |v| f64::from(v) * 2.0 - 1.0);
            let at = [self.at[0] + near(), self.at[1], self.at[2] + near()];
            let _ = self.level.send_particles(host, &lava, None, at, [0.0; 3], 0.0, 4);
        }
    }
    /// `BaseFireBlock.getState`: soul fire on soul sand, and fire that clings to the sides that burn
    /// where there is nothing under it to stand on.
    fn fire_for(&self, host: &mut dyn ServerHost, at: [i32; 3]) -> Option<BlockState> {
        let below = [at[0], at[1] - 1, at[2]];
        let under = self.level.block_state(host, below)?;
        if block_name(host, under).is_some_and(|n| block_in(host, &n, "minecraft:soul_fire_base_blocks")) {
            return host.block_state_id("minecraft:soul_fire");
        }
        let burns = |pos: [i32; 3]| {
            self.level.block_state(host, pos).is_some_and(|s| {
                matches!(self.level.fire_odds(host, pos, s, Direction::Up), Ok((ignite, _)) if ignite > 0)
            })
        };
        let stands = self.level.block_face_sturdy(host, below, BlockFace::Up, SupportType::Full) == Some(true);
        if stands || burns(below) {
            return host.block_state_id("minecraft:fire");
        }
        let sides = [(1, "up"), (2, "north"), (3, "south"), (4, "west"), (5, "east")].map(|(side, name)| {
            let n = normal(side);
            format!("{name}={}", burns([0, 1, 2].map(|i| at[i] + n[i])))
        });
        host.block_state_id(&format!("minecraft:fire[{}]", sides.join(",")))
    }
}

/// The players of a level within `reach` of a place, whoever fired included.
pub fn near(
    host: &dyn ServerHost,
    level: LevelRef,
    at: [f64; 3],
    reach: f64,
    owner: Option<PlayerRef>,
) -> Vec<PlayerRef> {
    let mut all = host.players().server_players();
    all.retain(|p| {
        let e = p.entity();
        e.level(host) == Some(level)
            && (Some(*p) == owner
                || e.position(host)
                    .is_some_and(|o| (0..3).map(|i| (o[i] - at[i]).powi(2)).sum::<f64>() < reach * reach))
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_answers_by_how_near_its_middle_is() {
        assert_eq!(target_power([4.5, 70.5, 9.0], 2), 15);
        assert_eq!(target_power([4.99, 70.5, 9.0], 2), 1);
        assert_eq!(target_power([4.25, 70.5, 9.0], 3), 8);
        // Across its top the height doesn't count, nor does the depth on a side.
        assert_eq!(target_power([4.5, 71.0, 9.5], 1), 15);
        assert_eq!(target_power([-3.0, 70.5, -2.5], 4), 15);
    }
    #[test]
    fn sides_and_their_normals_agree() {
        for side in 0..6 {
            assert_eq!(side_of(normal(side).map(f64::from)), side);
        }
    }
    #[test]
    fn one_property_changes_and_the_rest_stays() {
        let pot = "minecraft:decorated_pot[cracked=false,facing=north,waterlogged=false]";
        let cracked = with(pot, "cracked", "true").unwrap();
        assert_eq!(cracked, "minecraft:decorated_pot[cracked=true,facing=north,waterlogged=false]");
        assert_eq!(with("minecraft:stone", "cracked", "true"), None);
        assert_eq!(with("minecraft:lever[face=wall]", "cracked", "true"), None);
    }
}
