//! Tells Voxel Gore, where it is installed, of what the game can't tell it: rounds are no entities
//! here, so nothing else knows where one meets a body. Without that mod none of this does anything.

use mod_api::{ServerHost, ServiceKey};

/// Voxel Gore's own trait, word for word: the game compares names, methods and their order.
#[mod_api::extension]
pub trait Rounds: Send + Sync {
    fn flew(
        &self,
        host: &mut dyn ServerHost,
        dimension: &str,
        from: [f64; 3],
        to: [f64; 3],
        damage: f64,
    );
    fn meets(&self, host: &mut dyn ServerHost, victim: u32, at: [f64; 3], velocity: [f64; 3]);
    fn burst(&self, host: &mut dyn ServerHost, dimension: &str, at: [f64; 3], radius: f64);
}
const ROUNDS: ServiceKey<dyn Rounds> = ServiceKey::new("voxel_gore:rounds");

pub fn flew(
    host: &mut dyn ServerHost,
    level: mod_api::LevelRef,
    from: [f64; 3],
    to: [f64; 3],
    damage: f32,
) {
    if let Some(gore) = ROUNDS.get(host)
        && let Some(dimension) = level.dimension().id(host)
    {
        gore.flew(host, &dimension, from, to, f64::from(damage));
    }
}
pub fn meets(host: &mut dyn ServerHost, victim: u32, at: [f64; 3], velocity: [f64; 3]) {
    if let Some(gore) = ROUNDS.get(host) {
        gore.meets(host, victim, at, velocity);
    }
}
pub fn burst(host: &mut dyn ServerHost, level: mod_api::LevelRef, at: [f64; 3], radius: f32) {
    if let Some(gore) = ROUNDS.get(host)
        && let Some(dimension) = level.dimension().id(host)
    {
        gore.burst(host, &dimension, at, f64::from(radius));
    }
}
