//! What a gun is with the attachments that are on it (`AttachmentCacheProperty` and TaCZ's
//! `resource.modifier.custom`).
//!
//! Every number starts from the gun's own data, with its fire mode's change and the server's
//! multipliers in it, and then takes on its attachments' modifiers:
//! `(base + addends) * max(1 + percents, 0) * multipliers`, and each modifier's Lua function after
//! that. Only an attachment that names a property has a say in it.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use crate::gun_fsm::item_state::GunItemState;
use crate::gunpack::gun_data::{
    DistanceBound, DistanceDamagePair, ExplosionData, GunData, GunRecoilPushData, IgniteData,
    RecoilKeyFrame,
};
use crate::gunpack::item_data::{AttachmentData, ModifierValue};
use crate::gunpack::lua_sandbox::LuaSandbox;
use crate::gunpack::store::GunPackStore;

/// Display clamp for effective range diagram (`EffectiveRangeModifier.java:78-79`).
pub const MAX_EFFECTIVE_RANGE_DISPLAY: f32 = 1024.0;

/// The stances a gun has a spread for, and the spread of one its data doesn't name
/// (`InaccuracyType.getDefaultInaccuracy`).
pub const STANCES: [(&str, f32); 5] =
    [("stand", 5.0), ("move", 5.75), ("sneak", 3.5), ("lie", 2.5), ("aim", 0.15)];

/// A gun and its attachments.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachmentCacheProperty {
    /// Seconds from the hip to the sights.
    pub ads_time: f32,
    /// Metres a second.
    pub ammo_speed: f32,
    /// The share of the damage that armour doesn't stop. The bullet keeps it within 0 and 1.
    pub armor_ignore: f32,
    /// At the muzzle.
    pub damage: f32,
    /// By distance; never empty.
    pub damage_adjust: Vec<DistanceDamagePair>,
    /// Where the first of `damage_adjust` ends, in blocks.
    pub effective_range: f32,
    pub explosion: ExplosionData,
    pub head_shot_multiplier: f32,
    pub ignite: IgniteData,
    /// By stance; has all of [`STANCES`].
    pub inaccuracy: BTreeMap<String, f32>,
    pub knockback: f32,
    /// Bullets in one round: a slug makes it one.
    pub bullet_amount: u32,
    pub pierce: i32,
    pub recoil_push: Option<GunRecoilPushData>,
    pub recoil_pitch: RecoilCache,
    pub recoil_yaw: RecoilCache,
    /// Shots a minute, at least 1.
    pub rpm: u32,
    /// How far others hear a shot, in blocks.
    pub sound_distance: i32,
    pub use_silence_sound: bool,
    /// An attachment says something of the gun's sound: mobs don't mind the shots then.
    pub has_silencer: bool,
    pub weight: f32,
    pub movement_speed_base: f32,
    pub movement_speed_aim: f32,
    pub movement_speed_reload: f32,
}

/// `AttachmentPropertyManager.eval`.
pub fn aggregate_numeric(base: f64, modifiers: &[&ModifierValue]) -> f64 {
    RecoilCache::new(modifiers, 0.0).eval(base)
}

/// Modifiers whose number is only known when they are used (`ParameterizedCache`).
#[derive(Clone, Debug, PartialEq)]
pub struct RecoilCache {
    /// The gun's own, for the refit screen's bars.
    pub base: f32,
    addend: f64,
    percent: f64,
    multiplier: f64,
    functions: Vec<String>,
}
impl Default for RecoilCache {
    fn default() -> Self {
        Self::new(&[], 0.0)
    }
}
impl RecoilCache {
    fn new(modifiers: &[&ModifierValue], base: f32) -> Self {
        Self {
            base,
            addend: modifiers.iter().map(|m| m.addend).sum(),
            percent: 1.0 + modifiers.iter().map(|m| m.percent).sum::<f64>(),
            multiplier: modifiers.iter().map(|m| m.multiplier.max(0.0)).product(),
            functions: modifiers.iter().filter_map(|m| m.function.clone()).collect(),
        }
    }
    pub fn eval(&self, input: f64) -> f64 {
        let value = (input + self.addend) * self.percent.max(0.0) * self.multiplier;
        self.functions.iter().fold(value, |v, f| eval_function(f, v, input))
    }
}

/// Runs a modifier's Lua function: `x` is the value so far, `r` the gun's own, `y` its answer. One
/// that fails, or answers with no number, changes nothing (`AttachmentScriptManager`).
fn eval_function(script: &str, value: f64, base: f64) -> f64 {
    type Known = HashMap<(String, u64, u64), f64>;
    thread_local! {
        static LUA: RefCell<(Option<LuaSandbox>, Known)> = RefCell::default();
    }
    if script.is_empty() {
        return value;
    }
    LUA.with_borrow_mut(|(lua, known)| {
        let key = (script.to_owned(), value.to_bits(), base.to_bits());
        if let Some(y) = known.get(&key) {
            return *y;
        }
        if lua.is_none() {
            *lua = LuaSandbox::new(BTreeMap::new())
                .inspect_err(|e| log::warn!("[tacz] attachment functions are off: {e}"))
                .ok();
        }
        let Some(vm) = lua else { return value };
        let y = match vm.eval_modifier(script, value, base) {
            Ok(y) => y.unwrap_or(value),
            Err(e) => {
                log::warn!("[tacz] attachment function '{script}' failed: {e}");
                value
            }
        };
        if known.len() >= 512 {
            known.clear();
        }
        known.insert(key, y);
        y
    })
}

/// The data of the attachments on a gun, in the order of the slots. What the gun itself says of an
/// attachment goes before what the attachment says (`AttachmentDataUtils.getAllAttachmentData`).
pub fn attachment_data<'a>(
    gun: &'a GunData,
    item: &'a GunItemState,
    store: &'a GunPackStore,
) -> impl Iterator<Item = &'a AttachmentData> {
    item.attachments.values().filter_map(|a| data_of(gun, &a.attachment_id, store))
}

pub fn data_of<'a>(
    gun: &'a GunData,
    id: &crate::gunpack::ResourceId,
    store: &'a GunPackStore,
) -> Option<&'a AttachmentData> {
    gun.exclusive_attachments
        .get(id)
        .or_else(|| store.attachments_data.get(&store.attachments_index.get(id)?.data))
        .or_else(|| store.attachments_data.get(id))
}

/// Whether the magazine on the gun is one of slugs (`DefaultPropertyModification`).
pub fn holds_slugs(item: &GunItemState, store: &GunPackStore) -> bool {
    static SLUGS: std::sync::LazyLock<crate::gunpack::ResourceId> =
        std::sync::LazyLock::new(|| crate::gunpack::ResourceId::new("tacz", "intrinsic/slug").expect("an id"));
    item.attachment(crate::gunpack::item_data::AttachmentType::ExtendedMag)
        .is_some_and(|a| store.allow_attachment_tags.has(&SLUGS, &a.attachment_id))
}

fn strongest(frames: &[RecoilKeyFrame]) -> f32 {
    // `getMaxInGunRecoilKeyFrame`
    frames.first().map_or(0.0, |f| f.value[0].abs().max(f.value[1].abs()))
}

impl AttachmentCacheProperty {
    pub fn recompute(gun: &GunData, item: &GunItemState, store: &GunPackStore) -> Self {
        let on: Vec<&AttachmentData> = attachment_data(gun, item, store).collect();
        let mode = gun.fire_mode_adjust.get(&item.fire_mode).cloned().unwrap_or_default();
        let bullet = &gun.bullet;
        let extra = bullet.extra_damage.as_ref();
        // A number of the gun with every attachment's modifier for it.
        let with = |base: f32, of: &dyn Fn(&AttachmentData) -> Option<ModifierValue>| {
            let mods: Vec<ModifierValue> = on.iter().filter_map(|a| of(a)).collect();
            aggregate_numeric(f64::from(base), &mods.iter().collect::<Vec<_>>())
        };
        // The older of two spellings adds, and only counts without the newer.
        let or_plus = |new: &Option<ModifierValue>, old: Option<f32>| {
            new.clone().or_else(|| old.map(|v| ModifierValue::plus(f64::from(v))))
        };

        let own_damage = |d: f32| (d + mode.damage) * crate::config::DAMAGE_MULTIPLIER.get();
        let steps = extra.map_or(&[][..], |e| &e.damage_adjust);
        let mut damage_adjust: Vec<DistanceDamagePair> = steps
            .iter()
            .map(|p| DistanceDamagePair {
                distance: p.distance,
                damage: with(own_damage(p.damage), &|a| a.damage.clone()) as f32,
            })
            .collect();
        if damage_adjust.is_empty() {
            damage_adjust.push(DistanceDamagePair {
                distance: DistanceBound::Finite(i32::MAX as f32),
                damage: with(own_damage(bullet.damage), &|a| a.damage.clone()) as f32,
            });
        }
        let first_step = match damage_adjust[0].distance {
            DistanceBound::Finite(d) => d,
            DistanceBound::Infinite => f32::MAX,
        };

        let mut recoil = [Vec::new(), Vec::new()];
        for a in &on {
            match (&a.recoil, a.recoil_modifier) {
                (Some(r), _) => {
                    recoil[0].extend(r.pitch.clone());
                    recoil[1].extend(r.yaw.clone());
                }
                (None, Some(old)) => {
                    for (to, share) in recoil.iter_mut().zip([old.pitch, old.yaw]) {
                        to.push(ModifierValue { percent: f64::from(share), ..Default::default() });
                    }
                }
                (None, None) => {}
            }
        }
        let [recoil_pitch, recoil_yaw] = [0, 1].map(|n| {
            let own = gun.recoil.as_ref().map_or(0.0, |r| strongest([&r.pitch, &r.yaw][n]));
            RecoilCache::new(&recoil[n].iter().collect::<Vec<_>>(), own)
        });

        let inaccuracy = STANCES
            .iter()
            .map(|&(stance, usual)| {
                let own = gun.inaccuracy.get(stance).copied().unwrap_or(usual);
                let more = if stance == "aim" { mode.aim_inaccuracy } else { mode.other_inaccuracy };
                let v = with((own + more).max(0.0), &|a| match stance {
                    "aim" => a.aim_inaccuracy.clone(),
                    "sneak" => a.sneak_inaccuracy.clone(),
                    "lie" => a.lie_inaccuracy.clone(),
                    _ => or_plus(&a.inaccuracy, a.inaccuracy_addend),
                });
                (stance.to_owned(), v as f32)
            })
            .collect();

        let mut ignite = bullet.ignite.unwrap_or_default();
        for i in on.iter().filter_map(|a| a.ignite) {
            ignite.ignite_entity |= i.ignite_entity;
            ignite.ignite_block |= i.ignite_block;
        }

        let silences: Vec<_> = on.iter().filter_map(|a| a.silence.as_ref()).collect();
        let sound_distance = with(crate::config::DEFAULT_GUN_FIRE_SOUND_DISTANCE as f32, &|a| {
            let s = a.silence.as_ref()?;
            or_plus(&s.distance, Some(s.distance_addend as f32))
        });

        // The gun's own slows it down as written; TaCZ only keeps the sum from below 0 once an
        // attachment has a say in it (`MoveSpeed.of`).
        let moves: Vec<_> = on.iter().filter_map(|a| a.movement_speed).collect();
        let speed = |own: f32, more: f32| if moves.is_empty() { own } else { (own + more).max(0.0) };

        let own_armor = extra.map_or(0.0, |e| e.armor_ignore) + mode.armor_ignore;
        let own_head = extra.map_or(0.0, |e| e.head_shot_multiplier) + mode.head_shot_multiplier;
        Self {
            ads_time: with(gun.aim_time, &|a| or_plus(&a.ads, a.ads_addend)) as f32,
            ammo_speed: with(bullet.speed + mode.speed, &|a| a.ammo_speed.clone()) as f32,
            armor_ignore: with(own_armor * crate::config::ARMOR_IGNORE_MULTIPLIER.get(), &|a| {
                a.armor_ignore.clone()
            }) as f32,
            damage: damage_adjust[0].damage,
            effective_range: with(first_step, &|a| a.effective_range.clone()) as f32,
            damage_adjust,
            explosion: explosion_of(bullet.explosion, &on),
            head_shot_multiplier: with(own_head * crate::config::HEADSHOT_MULTIPLIER.get(), &|a| {
                a.head_shot.clone()
            }) as f32,
            ignite,
            inaccuracy,
            knockback: with(bullet.knockback + mode.knockback, &|a| a.knockback.clone()) as f32,
            bullet_amount: if holds_slugs(item, store) { 1 } else { bullet.bullet_amount.max(1) },
            pierce: with(bullet.pierce as f32, &|a| a.pierce.clone()).round() as i32,
            recoil_push: on.iter().rev().find_map(|a| a.recoil_push).or(gun.recoil_push),
            recoil_pitch,
            recoil_yaw,
            rpm: with(gun.rpm_in(item.fire_mode) as f32, &|a| a.rpm.clone()).round().max(1.0) as u32,
            sound_distance: sound_distance.round() as i32,
            use_silence_sound: silences.iter().any(|s| s.use_silence_sound),
            has_silencer: !silences.is_empty(),
            weight: with(gun.weight, &|a| {
                or_plus(&a.weight_modifier, (a.weight != 0.0).then_some(a.weight))
            }) as f32,
            movement_speed_base: speed(gun.movement_speed.base, moves.iter().map(|m| m.base).sum()),
            movement_speed_aim: speed(gun.movement_speed.aim, moves.iter().map(|m| m.aim).sum()),
            movement_speed_reload: speed(
                gun.movement_speed.reload,
                moves.iter().map(|m| m.reload).sum(),
            ),
        }
    }

    /// The spread of a stance of [`STANCES`].
    pub fn spread(&self, stance: &str) -> f32 {
        self.inaccuracy.get(stance).copied().unwrap_or(0.0)
    }
}

/// `ExplosionModifier.eval`. As long as nothing makes the round explode it stays as it was.
fn explosion_of(own: Option<ExplosionData>, on: &[&AttachmentData]) -> ExplosionData {
    let base = own.unwrap_or(ExplosionData {
        explode: false,
        radius: 0.5,
        damage: 2.0,
        knockback: false,
        destroy_block: false,
        delay: 30.0,
    });
    let mods: Vec<_> = on.iter().filter_map(|a| a.explosion.as_ref()).collect();
    if !base.explode && !mods.iter().any(|m| m.explode) {
        return base;
    }
    let eval = |own: f32, of: fn(&crate::gunpack::item_data::ExplosionModifier) -> &ModifierValue| {
        aggregate_numeric(f64::from(own), &mods.iter().map(|m| of(m)).collect::<Vec<_>>()) as f32
    };
    ExplosionData {
        explode: true,
        radius: eval(base.radius, |m| &m.radius),
        damage: eval(base.damage, |m| &m.damage),
        delay: eval(base.delay, |m| &m.delay),
        knockback: base.knockback || mods.iter().any(|m| m.knockback),
        destroy_block: base.destroy_block || mods.iter().any(|m| m.destroy_block),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gun_fsm::item_state::AttachmentStack;
    use crate::gunpack::ResourceId;
    use crate::gunpack::item_data::AttachmentType;
    use crate::gunpack::jsonc::from_gson_str;
    use serde_json::{Value, json};

    fn id(s: &str) -> ResourceId {
        ResourceId::parse(s).unwrap()
    }
    /// A gun with these attachments on it, each given as its data.
    fn with(gun: Value, on: &[(AttachmentType, Value)]) -> AttachmentCacheProperty {
        let mut store = GunPackStore::default();
        let mut whole = json!({ "ammo": "tacz:9mm", "fire_mode": ["auto", "semi"] });
        whole.as_object_mut().unwrap().extend(gun.as_object().unwrap().clone());
        let gun: GunData = serde_json::from_value(whole).unwrap();
        let mut item = GunItemState::new_for_gun(id("tacz:gun"), &gun);
        for (n, (slot, data)) in on.iter().enumerate() {
            let name = id(&format!("tacz:a{n}"));
            store.attachments_data.insert(name.clone(), serde_json::from_value(data.clone()).unwrap());
            item.install_attachment(*slot, AttachmentStack::new(name));
        }
        AttachmentCacheProperty::recompute(&gun, &item, &store)
    }
    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4 * b.abs().max(1.0), "{a} is not {b}");
    }
    use AttachmentType::{ExtendedMag, Grip, Laser, Muzzle, Stock};

    #[test]
    fn modifiers_add_then_scale_then_run_their_functions() {
        let m = |addend, percent, multiplier, function: Option<&str>| ModifierValue {
            addend,
            percent,
            multiplier,
            function: function.map(str::to_owned),
        };
        let a = m(2.0, 0.25, 1.2, None);
        let b = m(3.0, -0.05, 0.5, None);
        assert!((aggregate_numeric(10.0, &[&a, &b]) - 10.8).abs() < 1e-9);
        // `x` is the number so far and `r` the gun's own; capitals are read as small letters.
        let c = m(0.0, 0.0, 1.0, Some("IF (x > 8) THEN y = 8 + r ELSE y = x END"));
        assert!((aggregate_numeric(10.0, &[&a, &b, &c]) - 18.0).abs() < 1e-9);
        // The next function gets what the last one made.
        let d = m(0.0, 0.0, 1.0, Some("y = math.floor(x / 4)"));
        assert_eq!(aggregate_numeric(10.0, &[&a, &b, &c, &d]), 4.0);
        for wrong in ["y = nil", "local z = x", "y = 'a'", "error('no')", "y = = 1", "", "y = x.y"] {
            assert_eq!(aggregate_numeric(3.0, &[&m(1.0, 0.0, 1.0, Some(wrong))]), 4.0, "{wrong}");
        }
        assert_eq!(aggregate_numeric(10.0, &[&m(0.0, -2.0, 1.0, None)]), 0.0);
        assert_eq!(aggregate_numeric(10.0, &[&m(0.0, 0.0, -3.0, None)]), 0.0);
    }

    #[test]
    fn a_bare_gun_is_what_its_data_says() {
        let c = with(json!({}), &[]);
        near(c.damage, 5.0);
        near(c.ammo_speed, 5.0);
        near(c.effective_range, i32::MAX as f32);
        assert_eq!((c.rpm, c.pierce, c.bullet_amount, c.sound_distance), (300, 1, 1, 64));
        assert_eq!((c.armor_ignore, c.head_shot_multiplier), (0.0, 0.0));
        assert!(!c.explosion.explode && !c.has_silencer);
        assert_eq!(STANCES.map(|(s, _)| c.spread(s)), [5.0, 5.75, 3.5, 2.5, 0.15]);
        // How a gun slows its shooter counts as it is written, below 0 as well.
        let slow = json!({ "movement_speed": { "aim": -0.2, "reload": -0.1 } });
        let c = with(slow.clone(), &[]);
        near(c.movement_speed_aim, -0.2);
        // An attachment with a say in it brings TaCZ's floor of 0 with it.
        let c = with(slow, &[(Stock, json!({ "movement_speed": { "base": 0.05, "aim": 0.1 } }))]);
        near(c.movement_speed_base, 0.05);
        assert_eq!((c.movement_speed_aim, c.movement_speed_reload), (0.0, 0.0));
    }

    #[test]
    fn a_fire_mode_changes_the_gun_before_its_attachments_do() {
        let gun = json!({
            "rpm": 600, "inaccuracy": { "stand": 1.0, "aim": 0.3 },
            "bullet": { "damage": 10, "speed": 100, "knockback": 0.5, "extra_damage": {
                "armor_ignore": 0.1, "head_shot_multiplier": 1.5, "damage_adjust": [
                    { "distance": 20, "damage": 10 }, { "distance": "infinite", "damage": 6 }] } },
            "fire_mode_adjust": { "auto": { "damage": 2, "rpm": 100, "speed": 10, "knockback": 0.5,
                "armor_ignore": 0.1, "head_shot_multiplier": 0.5, "aim_inaccuracy": 0.2,
                "other_inaccuracy": -3 } }
        });
        let double = json!({ "multiplier": 2 });
        let all = json!({ "damage": double, "rpm": double, "ammo_speed": double, "knockback": double,
            "armor_ignore": double, "head_shot": double, "aim_inaccuracy": double,
            "effective_range": double, "inaccuracy": { "addend": 1 } });
        let c = with(gun, &[(Muzzle, all)]);
        assert_eq!(c.damage_adjust.iter().map(|p| p.damage).collect::<Vec<_>>(), [24.0, 16.0]);
        assert_eq!((c.rpm, c.damage, c.effective_range), (1400, 24.0, 40.0));
        near(c.ammo_speed, 220.0);
        near(c.knockback, 2.0);
        near(c.armor_ignore, 0.4);
        near(c.head_shot_multiplier, 4.0);
        near(c.spread("aim"), 1.0);
        // 1 - 3 is kept at 0 before the attachment adds its 1.
        near(c.spread("stand"), 1.0);
        near(c.spread("sneak"), 0.5);
    }

    #[test]
    fn each_stance_has_modifiers_of_its_own() {
        let c = with(
            json!({}),
            &[(Laser, json!({ "inaccuracy": { "multiplier": 0.5 }, "aim_inaccuracy": { "multiplier": 0 } })),
              (Grip, json!({ "inaccuracy_addend": 1.0, "lie_inaccuracy": { "percent": 1.0 } }))],
        );
        assert_eq!(STANCES.map(|(s, _)| c.spread(s)), [3.0, 3.375, 3.5, 5.0, 0.0]);
    }

    #[test]
    fn the_older_spellings_count_without_the_newer() {
        let old = json!({ "ads_addend": 0.1, "weight": 0.5, "recoil_modifier": { "pitch": -0.25, "yaw": 0.5 } });
        let c = with(json!({ "weight": 4 }), &[(Grip, old.clone())]);
        near(c.ads_time, 0.3);
        near(c.weight, 4.5);
        assert!((c.recoil_pitch.eval(0.8) - 0.6).abs() < 1e-6);
        assert!((c.recoil_yaw.eval(1.0) - 1.5).abs() < 1e-6);
        let mut both = old;
        both["ads"] = json!({ "multiplier": 0.5 });
        both["weight_modifier"] = json!({ "percent": -0.25 });
        both["recoil"] = json!({ "pitch": { "addend": -0.1 }, "yaw": { "multiplier": 2 } });
        let c = with(json!({ "weight": 4 }), &[(Grip, both)]);
        near(c.ads_time, 0.1);
        near(c.weight, 3.0);
        assert!((c.recoil_pitch.eval(0.8) - 0.7).abs() < 1e-6);
        assert!((c.recoil_yaw.eval(0.8) - 1.6).abs() < 1e-6);
    }

    #[test]
    fn a_silencer_changes_how_far_a_shot_is_heard() {
        let c = with(json!({}), &[(Muzzle, json!({ "silence": { "distance_addend": -40, "use_silence_sound": true } }))]);
        assert_eq!((c.sound_distance, c.use_silence_sound, c.has_silencer), (24, true, true));
        let quiet = json!({ "silence": { "distance_addend": -40, "distance": { "multiplier": 0.25 } } });
        let c = with(json!({}), &[(Muzzle, quiet)]);
        assert_eq!((c.sound_distance, c.use_silence_sound, c.has_silencer), (16, false, true));
    }

    #[test]
    fn attachments_make_rounds_explode_and_burn() {
        let he = json!({ "explosion": { "explode": true, "radius": { "addend": 1.5 }, "delay": -10 } });
        let c = with(json!({}), &[(ExtendedMag, he.clone())]);
        let e = c.explosion;
        assert_eq!((e.explode, e.radius, e.damage, e.delay, e.knockback), (true, 2.0, 2.0, 20.0, false));
        // What the gun's own rounds do is where the attachment starts from.
        let own = json!({ "bullet": { "explosion": { "explode": false, "radius": 3, "damage": 40, "delay": 5 } } });
        let e = with(own.clone(), &[(ExtendedMag, he)]).explosion;
        assert_eq!((e.explode, e.radius, e.damage, e.delay), (true, 4.5, 40.0, -5.0));
        // One that doesn't make them explode changes nothing.
        let more = json!({ "explosion": { "radius": { "addend": 9 }, "knockback": true } });
        let e = with(own, &[(ExtendedMag, more)]).explosion;
        assert_eq!((e.explode, e.radius, e.knockback), (false, 3.0, false));

        let c = with(json!({ "bullet": { "ignite": { "entity": true } } }), &[(ExtendedMag, json!({ "ignite": { "block": true } }))]);
        assert_eq!((c.ignite.ignite_entity, c.ignite.ignite_block), (true, true));
        assert!(with(json!({}), &[(ExtendedMag, json!({ "ignite": true }))]).ignite.ignite_entity);
    }

    #[test]
    fn the_last_slot_decides_the_push_and_a_gun_overrides_an_attachment() {
        let push = |s: f64| json!({ "recoil_push": { "ground_strength": s } });
        let c = with(push(0.1), &[(Muzzle, push(0.2)), (Stock, push(0.3)), (Grip, json!({}))]);
        assert_eq!(c.recoil_push.unwrap().ground_strength, 0.3);
        let own = json!({ "exclusive_attachments": { "tacz:a0": { "damage": 5 } } });
        near(with(own, &[(Stock, json!({ "damage": 100, "weight": 3 }))]).damage, 10.0);
    }

    /// One attachment's or gun's data as the pack has it, before any of this module's types.
    fn raw(dir: &std::path::Path, kind: &str, data: &ResourceId) -> Value {
        let path = dir.join(data.namespace()).join("data").join(kind).join(format!("{}.json", data.path()));
        from_gson_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))).unwrap()
    }
    fn num(v: &Value) -> Option<f64> {
        v.as_f64()
    }
    /// TaCZ's sum over raw modifiers, written out a second time.
    fn eval(base: f64, mods: &[Value]) -> f64 {
        let (mut add, mut share, mut times) = (base, 1.0, 1.0);
        for m in mods {
            add += num(&m["addend"]).unwrap_or(0.0);
            share += num(&m["percent"]).unwrap_or(0.0);
            times *= num(&m["multiplier"]).unwrap_or(1.0).max(0.0);
        }
        let mut x = add * f64::max(share, 0.0) * times;
        for m in mods {
            x = match m["function"].as_str() {
                None => x,
                Some("y = 1") => 1.0,
                Some("if (x > 2) then y = x + 2 else y = x end") => if x > 2.0 { x + 2.0 } else { x },
                Some("if (x > 0.5) then y = x*1.5 else y = x*1.75 end") => x * if x > 0.5 { 1.5 } else { 1.75 },
                Some(other) => panic!("the test doesn't know {other}"),
            };
        }
        x
    }
    fn check(name: &str, g: &Value, mode: &str, on: &[Value], c: &AttachmentCacheProperty) {
        let of = |new: &str, old: &str| -> Vec<Value> {
            on.iter()
                .filter_map(|a| {
                    a.get(new).cloned().or_else(|| Some(json!({ "addend": a.get(old)? })))
                })
                .collect()
        };
        let adj = |k: &str| num(&g["fire_mode_adjust"][mode][k]).unwrap_or(0.0);
        let or = |v: &Value, d: f64| num(v).unwrap_or(d);
        let same = |what: &str, got: f64, want: f64| {
            assert!(
                (got - want).abs() <= 1e-4 * want.abs().max(1.0),
                "{name}: {what} is {got}, TaCZ has {want}"
            );
        };
        let b = &g["bullet"];
        let x = &b["extra_damage"];
        let steps = x["damage_adjust"].as_array().cloned().unwrap_or_default();
        same("aim time", c.ads_time.into(), eval(or(&g["aim_time"], 0.2), &of("ads", "ads_addend")));
        same("speed", c.ammo_speed.into(), eval(or(&b["speed"], 5.0) + adj("speed"), &of("ammo_speed", "")));
        same("armour", c.armor_ignore.into(), eval(or(&x["armor_ignore"], 0.0) + adj("armor_ignore"), &of("armor_ignore", "")));
        let head = or(&x["head_shot_multiplier"], if x.is_null() { 0.0 } else { 1.0 });
        same("head", c.head_shot_multiplier.into(), eval(head + adj("head_shot_multiplier"), &of("head_shot", "")));
        same("knockback", c.knockback.into(), eval(or(&b["knockback"], 0.0) + adj("knockback"), &of("knockback", "")));
        same("pierce", c.pierce.into(), eval(or(&b["pierce"], 1.0), &of("pierce", "")).round());
        let rpm = or(&g["rpm"], 300.0) + adj("rpm");
        same("rpm", c.rpm.into(), eval(if rpm <= 0.0 { 300.0 } else { rpm }, &of("rpm", "")).round());
        same("weight", c.weight.into(), eval(or(&g["weight"], 0.0), &of("weight_modifier", "weight")));
        if steps.is_empty() {
            same("damage", c.damage.into(), eval(or(&b["damage"], 5.0) + adj("damage"), &of("damage", "")));
        } else {
            assert_eq!(steps.len(), c.damage_adjust.len());
            for (s, got) in steps.iter().zip(&c.damage_adjust) {
                same("damage", got.damage.into(), eval(or(&s["damage"], 0.0) + adj("damage"), &of("damage", "")));
            }
            if let Some(d) = num(&steps[0]["distance"]) {
                same("range", c.effective_range.into(), eval(d, &of("effective_range", "")));
            }
        }
        for (stance, usual) in [("stand", 5.0), ("move", 5.75), ("sneak", 3.5), ("lie", 2.5), ("aim", 0.15)] {
            let more = adj(if stance == "aim" { "aim_inaccuracy" } else { "other_inaccuracy" });
            let own = (or(&g["inaccuracy"][stance], usual) + more).max(0.0);
            let mods = match stance {
                "stand" | "move" => of("inaccuracy", "inaccuracy_addend"),
                s => of(&format!("{s}_inaccuracy"), ""),
            };
            same(stance, c.spread(stance).into(), eval(own, &mods));
        }
        for (axis, got) in [("pitch", &c.recoil_pitch), ("yaw", &c.recoil_yaw)] {
            let mods: Vec<Value> = on
                .iter()
                .filter_map(|a| match (a.get("recoil"), a.get("recoil_modifier")) {
                    (Some(r), _) => r.get(axis).cloned(),
                    (None, Some(old)) => Some(json!({ "percent": old[axis] })),
                    (None, None) => None,
                })
                .collect();
            for share in [0.35, 1.0] {
                same(axis, got.eval(share), eval(share, &mods));
            }
        }
        let silence: Vec<Value> = of("silence", "")
            .iter()
            .map(|s| s.get("distance").cloned().unwrap_or(json!({ "addend": or(&s["distance_addend"], 0.0) })))
            .collect();
        same("sound", c.sound_distance.into(), eval(64.0, &silence).round());
        let yes = |v: &Value| v.as_bool() == Some(true);
        let explodes = yes(&b["explosion"]["explode"]) || on.iter().any(|a| yes(&a["explosion"]["explode"]));
        assert_eq!(c.explosion.explode, explodes, "{name}: explosion");
        for (key, got) in [("entity", c.ignite.ignite_entity), ("block", c.ignite.ignite_block)] {
            let burns = |v: &Value| yes(&v["ignite"]) || yes(&v["ignite"][key]);
            assert_eq!(got, burns(b) || on.iter().any(burns), "{name}: ignite {key}");
        }
        for (key, got) in [
            ("base", c.movement_speed_base),
            ("aim", c.movement_speed_aim),
            ("reload", c.movement_speed_reload),
        ] {
            assert!(on.iter().all(|a| a.get("movement_speed").is_none()), "{name}: the test needs more");
            same(key, got.into(), or(&g["movement_speed"][key], 0.0));
        }
    }

    /// Every gun of the default pack in every fire mode: bare, with each attachment it takes, and
    /// with all slots full. The numbers are worked out a second time from the pack's own files.
    #[test]
    fn every_gun_with_every_attachment_has_tacz_numbers() {
        let Ok(dir) = std::env::var("TACZ_PACK_DIR") else { return };
        let dir = std::path::Path::new(&dir);
        let store = crate::gunpack::store::real_packs().unwrap();
        let data = dir.join("tacz_default_gun/data");
        let files: HashMap<&ResourceId, Value> = store
            .attachments_index
            .iter()
            .map(|(id, i)| (id, raw(&data, "attachments", &i.data)))
            .collect();
        let (mut tried, mut slugs) = (0, 0);
        for (gun_id, index) in &store.guns_index {
            let gun = store.get_gun_data(gun_id).unwrap();
            let file = raw(&data, "guns", &index.data);
            let fitting: Vec<(&ResourceId, AttachmentType)> = store
                .attachments_index
                .iter()
                .filter(|(a, i)| crate::workshop::fits(store, gun_id, a, i.attachment_type))
                .map(|(a, i)| (a, i.attachment_type))
                .collect();
            let mut sets: Vec<Vec<(&ResourceId, AttachmentType)>> = vec![Vec::new()];
            sets.extend(fitting.iter().map(|a| vec![*a]));
            for turn in 0..12 {
                let mut full = Vec::new();
                for slot in crate::workshop::ATTACHMENT_TYPES {
                    let all: Vec<_> = fitting.iter().filter(|(_, s)| *s == slot).collect();
                    if !all.is_empty() {
                        full.push(*all[turn * 7 % all.len()]);
                    }
                }
                sets.push(full);
            }
            for mode in &gun.fire_mode {
                for set in &sets {
                    let mut item = GunItemState::new_for_gun(gun_id.clone(), gun);
                    item.attachments.clear();
                    item.fire_mode = *mode;
                    for (a, slot) in set {
                        item.install_attachment(*slot, AttachmentStack::new((*a).clone()));
                    }
                    // In the order of the slots, as the functions run in it.
                    let on: Vec<Value> = item
                        .attachments
                        .values()
                        .map(|a| {
                            let own = &file["exclusive_attachments"][a.attachment_id.to_string()];
                            if own.is_null() { files[&a.attachment_id].clone() } else { own.clone() }
                        })
                        .collect();
                    let c = AttachmentCacheProperty::recompute(gun, &item, store);
                    let mode = serde_json::to_value(mode).unwrap();
                    let name = format!("{gun_id} {mode} {set:?}");
                    check(&name, &file, mode.as_str().unwrap(), &on, &c);
                    // The pack counts its explosive rounds among the slugs.
                    let slug = set.iter().any(|(a, _)| matches!(a.path(), "ammo_mod_slug" | "ammo_mod_he"));
                    slugs += usize::from(slug && gun.bullet.bullet_amount > 1);
                    assert_eq!(c.bullet_amount, if slug { 1 } else { gun.bullet.bullet_amount }, "{name}");
                    tried += 1;
                }
            }
        }
        assert!(tried > 3000 && slugs > 0, "{tried} tried, {slugs} with slugs");
    }
}
