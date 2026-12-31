//! Ammo, attachment, and workbench block schemas (`index/*` and `data/*`).

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize, de};

use super::ResourceId;
use super::gun_data::{IgniteData, MovementSpeedData};

fn default_ammo_stack_size() -> u32 {
    60
}

fn default_one_f64() -> f64 {
    1.0
}

/// Attachment slot category.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentType {
    Scope,
    Muzzle,
    Stock,
    Grip,
    Laser,
    ExtendedMag,
    #[default]
    None,
}

impl AttachmentType {
    /// The name scripts know it by (`AttachmentType.java`'s own).
    pub fn script_name(self) -> &'static str {
        match self {
            Self::Scope => "SCOPE",
            Self::Muzzle => "MUZZLE",
            Self::Stock => "STOCK",
            Self::Grip => "GRIP",
            Self::Laser => "LASER",
            Self::ExtendedMag => "EXTENDED_MAG",
            Self::None => "NONE",
        }
    }
}

/// Entry from `data/<ns>/index/ammo/<id>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AmmoIndex {
    pub name: String,
    pub display: ResourceId,
    #[serde(default = "default_ammo_stack_size")]
    pub stack_size: u32,
    #[serde(default)]
    pub sort: i32,
}

/// Entry from `data/<ns>/index/attachments/<id>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttachmentIndex {
    pub name: String,
    pub display: ResourceId,
    pub data: ResourceId,
    #[serde(rename = "type")]
    pub attachment_type: AttachmentType,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub sort: i32,
    #[serde(default)]
    pub hidden: bool,
    /// Only comes with a gun: there is no item of it to find.
    #[serde(default, rename = "builtin_attachment")]
    pub builtin: bool,
}

/// Numeric attachment modifier (`addend`, `percent`, `multiplier`, optional inline Lua `function`).
///
/// Accepts either a full JSON object or a bare numeric shorthand (interpreted as `addend`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModifierValue {
    pub addend: f64,
    pub percent: f64,
    pub multiplier: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
}

impl Default for ModifierValue {
    fn default() -> Self {
        Self {
            addend: 0.0,
            percent: 0.0,
            multiplier: 1.0,
            function: None,
        }
    }
}

#[derive(Deserialize)]
struct ModifierValueObject {
    #[serde(default)]
    addend: f64,
    #[serde(default)]
    percent: f64,
    #[serde(default = "default_one_f64")]
    multiplier: f64,
    #[serde(default)]
    function: Option<String>,
}

impl ModifierValue {
    /// One that only adds.
    pub fn plus(addend: f64) -> Self {
        Self { addend, ..Self::default() }
    }
}

impl<'de> Deserialize<'de> for ModifierValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Number(n) => {
                let addend = n
                    .as_f64()
                    .ok_or_else(|| de::Error::custom("modifier number out of range"))?;
                Ok(Self::plus(addend))
            }
            serde_json::Value::Object(_) => {
                let obj: ModifierValueObject =
                    serde_json::from_value(value).map_err(de::Error::custom)?;
                Ok(Self {
                    addend: obj.addend,
                    percent: obj.percent,
                    multiplier: obj.multiplier,
                    function: obj.function,
                })
            }
            other => Err(de::Error::custom(format!(
                "expected modifier number or object, got {other}"
            ))),
        }
    }
}

/// Pitch and yaw recoil modifiers on an attachment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RecoilModifier {
    #[serde(default)]
    pub pitch: Option<ModifierValue>,
    #[serde(default)]
    pub yaw: Option<ModifierValue>,
}

/// The older form of an attachment's recoil: each number is a share of the gun's own, added to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OldRecoilModifier {
    #[serde(default)]
    pub pitch: f32,
    #[serde(default)]
    pub yaw: f32,
}

/// What an attachment makes of the gun's explosion (`ExplosionModifierValue`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExplosionModifier {
    #[serde(default)]
    pub explode: bool,
    #[serde(default)]
    pub radius: ModifierValue,
    #[serde(default)]
    pub damage: ModifierValue,
    #[serde(default)]
    pub knockback: bool,
    #[serde(default)]
    pub destroy_block: bool,
    #[serde(default)]
    pub delay: ModifierValue,
}

/// Flash hider attenuation (`bool` or `f32` scale factor in TaCZ attachments).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FlashHiderValue(pub f32);

impl<'de> Deserialize<'de> for FlashHiderValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Bool(b) => Ok(Self(if b { 1.0 } else { 0.0 })),
            serde_json::Value::Number(n) => Ok(Self(
                n.as_f64()
                    .ok_or_else(|| de::Error::custom("flash_hider number out of range"))?
                    as f32,
            )),
            other => Err(de::Error::custom(format!(
                "expected bool or number for flash_hider, got {other}"
            ))),
        }
    }
}

/// Suppressor sound attenuation settings (`SilenceModifier.java:76-99`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SilenceData {
    #[serde(default)]
    pub distance_addend: i32,
    #[serde(default)]
    pub distance: Option<ModifierValue>,
    #[serde(default)]
    pub use_silence_sound: bool,
}

/// Melee modifier provided by a bayonet or muzzle attachment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachmentMeleeData {
    #[serde(default = "one")]
    pub distance: f32,
    #[serde(default = "melee_angle")]
    pub range_angle: f32,
    #[serde(default)]
    pub cooldown: f32,
    #[serde(default)]
    pub damage: f32,
    #[serde(default)]
    pub knockback: f32,
    #[serde(default = "melee_prep")]
    pub prep: f32,
    #[serde(default)]
    pub effects: Vec<MeleeEffect>,
}
fn one() -> f32 {
    1.0
}
fn melee_angle() -> f32 {
    30.0
}
fn melee_prep() -> f32 {
    0.1
}
/// What a blow leaves its victim with (`EffectData.java`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MeleeEffect {
    #[serde(default)]
    pub id: Option<ResourceId>,
    /// In seconds.
    #[serde(default)]
    pub time: i32,
    #[serde(default)]
    pub amplifier: i32,
    #[serde(default)]
    pub hide_particles: bool,
}

/// Entry from `data/<ns>/data/attachments/<id>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachmentData {
    #[serde(default)]
    pub weight: f32,
    #[serde(default)]
    pub weight_modifier: Option<ModifierValue>,
    #[serde(default)]
    pub movement_speed: Option<MovementSpeedData>,
    #[serde(default)]
    pub ads: Option<ModifierValue>,
    #[serde(default)]
    pub ads_addend: Option<f32>,
    #[serde(default)]
    pub inaccuracy: Option<ModifierValue>,
    #[serde(default)]
    pub inaccuracy_addend: Option<f32>,
    #[serde(default)]
    pub aim_inaccuracy: Option<ModifierValue>,
    #[serde(default)]
    pub sneak_inaccuracy: Option<ModifierValue>,
    #[serde(default)]
    pub lie_inaccuracy: Option<ModifierValue>,
    #[serde(default)]
    pub recoil: Option<RecoilModifier>,
    #[serde(default)]
    pub recoil_modifier: Option<OldRecoilModifier>,
    #[serde(default)]
    pub recoil_push: Option<crate::gunpack::gun_data::GunRecoilPushData>,
    #[serde(default)]
    pub damage: Option<ModifierValue>,
    #[serde(default)]
    pub effective_range: Option<ModifierValue>,
    #[serde(default)]
    pub armor_ignore: Option<ModifierValue>,
    #[serde(default)]
    pub head_shot: Option<ModifierValue>,
    #[serde(default)]
    pub knockback: Option<ModifierValue>,
    #[serde(default)]
    pub pierce: Option<ModifierValue>,
    #[serde(default)]
    pub ammo_speed: Option<ModifierValue>,
    #[serde(default)]
    pub rpm: Option<ModifierValue>,
    #[serde(default)]
    pub extended_mag_level: i32,
    #[serde(default)]
    pub silence: Option<SilenceData>,
    #[serde(default)]
    pub flash_hider: Option<FlashHiderValue>,
    #[serde(default)]
    pub smoke_hider: Option<FlashHiderValue>,
    #[serde(default)]
    pub smoke_speed_scale: Option<f32>,
    #[serde(default)]
    pub smoke_count_scale: Option<f32>,
    #[serde(default)]
    pub smoke_directions: Option<serde_json::Value>,
    #[serde(default)]
    pub smoke_spread_angle: f32,
    #[serde(default)]
    pub ignite: Option<IgniteData>,
    #[serde(default)]
    pub explosion: Option<ExplosionModifier>,
    #[serde(default)]
    pub melee: Option<AttachmentMeleeData>,
    #[serde(default)]
    pub script: Option<ResourceId>,
    #[serde(default)]
    pub script_param: HashMap<String, serde_json::Value>,
}

/// Entry from `data/<ns>/index/blocks/<id>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockIndex {
    pub name: String,
    pub display: ResourceId,
    pub data: ResourceId,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub id: Option<ResourceId>,
    #[serde(default)]
    pub sort: i32,
}

/// Entry from `data/<ns>/data/blocks/<id>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockData {
    #[serde(default)]
    pub filter: Option<ResourceId>,
    #[serde(default)]
    pub tabs: Vec<BlockTabData>,
}

/// Workbench tab entry inside `BlockData`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockTabData {
    pub id: ResourceId,
    pub name: String,
    #[serde(default)]
    pub icon: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gunpack::jsonc::from_jsonc_str;

    #[test]
    fn deserializes_ammo_attachment_and_block_configs() {
        let ammo_jsonc = r#"
        {
            "name": "tacz.ammo.762x39.name",
            "display": "tacz:762x39_display",
            "stack_size": 60,
        }
        "#;
        let ammo: AmmoIndex = from_jsonc_str(ammo_jsonc).unwrap();
        assert_eq!(ammo.name, "tacz.ammo.762x39.name");
        assert_eq!(ammo.stack_size, 60);

        let att_idx_jsonc = r#"
        {
            "name": "tacz.attachment.muzzle_silencer_knight_qd.name",
            "display": "tacz:muzzle_silencer_knight_qd_display",
            "data": "tacz:muzzle_silencer_knight_qd_data",
            "type": "muzzle"
        }
        "#;
        let att_idx: AttachmentIndex = from_jsonc_str(att_idx_jsonc).unwrap();
        assert_eq!(att_idx.attachment_type, AttachmentType::Muzzle);

        let att_data_jsonc = r#"
        {
            "weight": 0.45,
            "ads": { "addend": 0.03, "percent": 0.05 },
            "effective_range": 10,
            "recoil": {
                "pitch": { "percent": -0.15 },
                "yaw": { "percent": -0.1 }
            },
            "silence": {
                "distance_addend": -12,
                "use_silence_sound": true
            },
            "flash_hider": true,
        }
        "#;
        let att_data: AttachmentData = from_jsonc_str(att_data_jsonc).unwrap();
        assert!((att_data.weight - 0.45).abs() < 1e-6);
        assert_eq!(att_data.effective_range.as_ref().unwrap().addend, 10.0);
        assert_eq!(att_data.effective_range.as_ref().unwrap().multiplier, 1.0);
        assert_eq!(att_data.silence.as_ref().unwrap().distance_addend, -12);
        assert!(att_data.silence.as_ref().unwrap().use_silence_sound);
        assert_eq!(att_data.flash_hider, Some(FlashHiderValue(1.0)));

        let block_idx_jsonc = r#"
        {
            "name": "tacz.block.gun_smith_table.name",
            "display": "tacz:gun_smith_table_display",
            "data": "tacz:gun_smith_table_data",
            "id": "tacz:gun_smith_table",
            "sort": 1
        }
        "#;
        let block_idx: BlockIndex = from_jsonc_str(block_idx_jsonc).unwrap();
        assert_eq!(block_idx.id.unwrap().to_string(), "tacz:gun_smith_table");

        let block_data_jsonc = r#"
        {
            "filter": "tacz:default",
            "tabs": [
                {
                    "id": "tacz:rifle",
                    "name": "tacz.type.rifle.name",
                    "icon": { "item": "tacz:modern_kinetic_gun" }
                }
            ]
        }
        "#;
        let block_data: BlockData = from_jsonc_str(block_data_jsonc).unwrap();
        assert_eq!(block_data.filter.unwrap().to_string(), "tacz:default");
        assert_eq!(block_data.tabs.len(), 1);
    }
}
