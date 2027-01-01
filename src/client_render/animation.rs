//! Bedrock `.animation.json` files: their clips, keyframes and the ways between two of them
//! (`Animations`, `ObjectAnimationChannel`, `CustomInterpolator`).

use std::collections::HashMap;

use serde_json::Value;

use crate::gunpack::jsonc::from_jsonc_str;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimLoopMode {
    Once,
    Loop,
    HoldOnLastFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeLerpMode {
    Linear,
    CatmullRom,
    Step,
    SphericalLinear,
    SphericalSquad,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimKeyframe {
    pub time_s: f32,
    pub pre: [f32; 3],
    pub post: [f32; 3],
    pub lerp_mode: KeyframeLerpMode,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnimChannel {
    Static([f32; 3]),
    Keyframes(Vec<AnimKeyframe>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoneTimeline {
    pub position: Option<AnimChannel>,
    pub rotation: Option<AnimChannel>,
    pub scale: Option<AnimChannel>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoneTransform {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for BoneTransform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BedrockAnimation {
    pub loop_mode: AnimLoopMode,
    pub animation_length: f32,
    pub bones: HashMap<String, BoneTimeline>,
    pub sound_effects: Vec<(f32, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BedrockAnimationFile {
    pub animations: HashMap<String, BedrockAnimation>,
}

fn parse_vec3(v: &Value) -> Option<[f32; 3]> {
    if let Some(s) = v.as_f64() {
        let f = s as f32;
        return Some([f, f, f]);
    }
    let arr = v.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64().unwrap_or(0.0) as f32,
        arr[1].as_f64().unwrap_or(0.0) as f32,
        arr[2].as_f64().unwrap_or(0.0) as f32,
    ])
}

fn parse_lerp_mode(kf_obj: &serde_json::Map<String, Value>) -> KeyframeLerpMode {
    match kf_obj.get("lerp_mode").and_then(|m| m.as_str()) {
        Some("catmullrom") => KeyframeLerpMode::CatmullRom,
        Some("step") => KeyframeLerpMode::Step,
        Some("spherical_linear") => KeyframeLerpMode::SphericalLinear,
        Some("spherical_squad") => KeyframeLerpMode::SphericalSquad,
        _ => KeyframeLerpMode::Linear,
    }
}

fn parse_channel(v: &Value) -> Option<AnimChannel> {
    if let Some(vec3) = parse_vec3(v) {
        return Some(AnimChannel::Static(vec3));
    }
    let obj = v.as_object()?;
    let mut frames = Vec::new();
    for (time_str, val) in obj {
        let Ok(time_s) = time_str.parse::<f32>() else {
            continue;
        };
        if let Some(vec3) = parse_vec3(val) {
            frames.push(AnimKeyframe {
                time_s,
                pre: vec3,
                post: vec3,
                lerp_mode: KeyframeLerpMode::Linear,
            });
        } else if let Some(kf_obj) = val.as_object() {
            let post = kf_obj
                .get("post")
                .and_then(parse_vec3)
                .unwrap_or([0.0; 3]);
            let pre = kf_obj.get("pre").and_then(parse_vec3).unwrap_or(post);
            let lerp_mode = parse_lerp_mode(kf_obj);
            frames.push(AnimKeyframe {
                time_s,
                pre,
                post,
                lerp_mode,
            });
        }
    }
    frames.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
    Some(AnimChannel::Keyframes(frames))
}

/// Parses a Bedrock `.animation.json` file.
pub fn parse_bedrock_animations(json_text: &str) -> Result<BedrockAnimationFile, String> {
    let root: Value = from_jsonc_str(json_text).map_err(|e| format!("anim json: {e}"))?;
    let mut animations = HashMap::new();
    let Some(anims_obj) = root.get("animations").and_then(|v| v.as_object()) else {
        return Ok(BedrockAnimationFile { animations });
    };

    for (name, anim_val) in anims_obj {
        let loop_mode = match anim_val.get("loop") {
            Some(Value::Bool(true)) => AnimLoopMode::Loop,
            Some(Value::String(s)) if s == "hold_on_last_frame" => AnimLoopMode::HoldOnLastFrame,
            _ => AnimLoopMode::Once,
        };
        // A clip ends with its last keyframe or sound. TaCZ doesn't look at `animation_length`.
        let mut max_time = 0.0_f32;

        let mut bones = HashMap::new();
        if let Some(bones_obj) = anim_val.get("bones").and_then(|v| v.as_object()) {
            for (bone_name, bone_val) in bones_obj {
                let position = bone_val.get("position").and_then(parse_channel);
                let rotation = bone_val.get("rotation").and_then(parse_channel);
                let scale = bone_val.get("scale").and_then(parse_channel);
                for ch in [&position, &rotation, &scale].into_iter().flatten() {
                    if let AnimChannel::Keyframes(kfs) = ch
                        && let Some(last) = kfs.last()
                    {
                        max_time = max_time.max(last.time_s);
                    }
                }
                bones.insert(
                    bone_name.clone(),
                    BoneTimeline {
                        position,
                        rotation,
                        scale,
                    },
                );
            }
        }

        let mut sound_effects = Vec::new();
        if let Some(se_obj) = anim_val.get("sound_effects").and_then(|v| v.as_object()) {
            for (time_str, val) in se_obj {
                if let Ok(t) = time_str.parse::<f32>()
                    && let Some(effect) = val.get("effect").and_then(|e| e.as_str())
                {
                    // Match `ObjectAnimation.java:68-74`: sound channel extends `maxEndTimeS`.
                    max_time = max_time.max(t);
                    sound_effects.push((t, effect.to_owned()));
                }
            }
            sound_effects.sort_by(|a, b| a.0.total_cmp(&b.0));
        }

        animations.insert(
            name.clone(),
            BedrockAnimation {
                loop_mode,
                animation_length: max_time.max(0.0),
                bones,
                sound_effects,
            },
        );
    }

    Ok(BedrockAnimationFile { animations })
}

/// Quartic ease-out (`1 - (1 - t)^4`), matching TaCZ `ObjectAnimationRunner.easeOutCubic` bytecode.
pub fn ease_out_quartic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4)
}

/// Converts intrinsic Z-Y-X Bedrock Euler angles (degrees) `[rx, ry, rz]` into a unit quaternion
/// `[w, x, y, z]` representing `Qz(rz) * Qy(ry) * Qx(rx)`.
fn euler_zyx_deg_to_quat(deg: [f32; 3]) -> [f32; 4] {
    let (sx, cx) = (deg[0].to_radians() * 0.5).sin_cos();
    let (sy, cy) = (deg[1].to_radians() * 0.5).sin_cos();
    let (sz, cz) = (deg[2].to_radians() * 0.5).sin_cos();
    let w = cz * cy * cx + sz * sy * sx;
    let x = cz * cy * sx - sz * sy * cx;
    let y = cz * sy * cx + sz * cy * sx;
    let z = sz * cy * cx - cz * sy * sx;
    let len = (w * w + x * x + y * y + z * z).sqrt().max(1e-9);
    [w / len, x / len, y / len, z / len]
}

/// Extracts intrinsic Z-Y-X Bedrock Euler angles (degrees) `[rx, ry, rz]` from a unit quaternion
/// `[w, x, y, z]` representing `Qz(rz) * Qy(ry) * Qx(rx)`, handling gimbal lock at `ry = ±90°`.
fn quat_to_euler_zyx_deg(q: [f32; 4]) -> [f32; 3] {
    let [w, x, y, z] = q;
    let sin_ry = (2.0 * (w * y - x * z)).clamp(-1.0, 1.0);
    let (rx, ry, rz) = if sin_ry.abs() >= 0.99999 {
        let ry = std::f32::consts::FRAC_PI_2.copysign(sin_ry);
        let r01 = 2.0 * (x * y - w * z);
        let r11 = 1.0 - 2.0 * (x * x + z * z);
        let rx = if sin_ry >= 0.0 {
            r01.atan2(r11)
        } else {
            (-r01).atan2(r11)
        };
        (rx, ry, 0.0)
    } else {
        let ry = sin_ry.asin();
        let rx = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
        let rz = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
        (rx, ry, rz)
    };
    [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]
}

fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn quat_conj(q: [f32; 4]) -> [f32; 4] {
    [q[0], -q[1], -q[2], -q[3]]
}

fn quat_log(q: [f32; 4]) -> [f32; 4] {
    let v_len = (q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let theta = v_len.atan2(q[0]);
    let s = if v_len > 5.0e-4 { theta / v_len } else { 1.0 };
    [0.0, q[1] * s, q[2] * s, q[3] * s]
}

fn quat_exp(q: [f32; 4]) -> [f32; 4] {
    let v_len = (q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let cw = v_len.cos();
    let s = if cw < 0.9995 && v_len > 1e-9 {
        v_len.sin() / v_len
    } else {
        1.0
    };
    [cw, q[1] * s, q[2] * s, q[3] * s]
}

fn slerp_quat(q1: [f32; 4], mut q2: [f32; 4], t: f32) -> [f32; 4] {
    let mut dot = q1[0] * q2[0] + q1[1] * q2[1] + q1[2] * q2[2] + q1[3] * q2[3];
    if dot < 0.0 {
        dot = -dot;
        q2 = [-q2[0], -q2[1], -q2[2], -q2[3]];
    }
    let dot = dot.clamp(0.0, 1.0);
    // Match `SLerp.java:37` / `ObjectAnimationRunner.java:423`: `1.0 - dot <= 1e-6`.
    let raw = if 1.0 - dot <= 1e-6 {
        [
            q1[0] + (q2[0] - q1[0]) * t,
            q1[1] + (q2[1] - q1[1]) * t,
            q1[2] + (q2[2] - q1[2]) * t,
            q1[3] + (q2[3] - q1[3]) * t,
        ]
    } else {
        let theta = dot.acos();
        let sin_theta = theta.sin().max(1e-9);
        let w1 = ((1.0 - t) * theta).sin() / sin_theta;
        let w2 = (t * theta).sin() / sin_theta;
        [
            q1[0] * w1 + q2[0] * w2,
            q1[1] * w1 + q2[1] * w2,
            q1[2] * w1 + q2[2] * w2,
            q1[3] * w1 + q2[3] * w2,
        ]
    };
    let len = (raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2] + raw[3] * raw[3])
        .sqrt()
        .max(1e-9);
    [raw[0] / len, raw[1] / len, raw[2] / len, raw[3] / len]
}

fn squad_intermediate(mut q0: [f32; 4], q1: [f32; 4], mut q2: [f32; 4]) -> [f32; 4] {
    if q1[0] * q0[0] + q1[1] * q0[1] + q1[2] * q0[2] + q1[3] * q0[3] < 0.0 {
        q0 = [-q0[0], -q0[1], -q0[2], -q0[3]];
    }
    if q1[0] * q2[0] + q1[1] * q2[1] + q1[2] * q2[2] + q1[3] * q2[3] < 0.0 {
        q2 = [-q2[0], -q2[1], -q2[2], -q2[3]];
    }
    let l1 = quat_log(quat_mul(quat_conj(q0), q1));
    let l2 = quat_log(quat_mul(quat_conj(q1), q2));
    let sum = [
        (l1[0] - l2[0]) * 0.25,
        (l1[1] - l2[1]) * 0.25,
        (l1[2] - l2[2]) * 0.25,
        (l1[3] - l2[3]) * 0.25,
    ];
    quat_mul(q1, quat_exp(sum))
}

/// Spherical quadrangle interpolation (SQUAD) between intrinsic Z-Y-X Bedrock Euler triples,
/// matching `CustomInterpolator.java:121-192`.
pub(crate) fn squad_euler_zyx_deg(
    a0: [f32; 3],
    a1: [f32; 3],
    a2: [f32; 3],
    a3: [f32; 3],
    t: f32,
) -> [f32; 3] {
    let q0 = euler_zyx_deg_to_quat(a0);
    let q1 = euler_zyx_deg_to_quat(a1);
    let q2 = euler_zyx_deg_to_quat(a2);
    let q3 = euler_zyx_deg_to_quat(a3);
    let s1 = squad_intermediate(q0, q1, q2);
    let s2 = squad_intermediate(q1, q2, q3);
    let p = slerp_quat(q1, q2, t);
    let c = slerp_quat(s1, s2, t);
    quat_to_euler_zyx_deg(slerp_quat(p, c, 2.0 * t * (1.0 - t)))
}

/// Spherical linear interpolation (SLERP) between two intrinsic Z-Y-X Bedrock Euler angle triples
/// (in degrees), taking the shortest rotational hemisphere.
pub(crate) fn slerp_euler_zyx_deg(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let q1 = euler_zyx_deg_to_quat(a);
    let q2 = euler_zyx_deg_to_quat(b);
    quat_to_euler_zyx_deg(slerp_quat(q1, q2, t))
}

pub(crate) fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Interpolates Euler angles (degrees) along the shortest arc per axis (`[-180, 180]`),
/// preventing 360-degree flips during clip cross-fade transitions.
#[allow(dead_code)]
pub(crate) fn lerp_euler_shortest_deg(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let mut out = [0.0; 3];
    for i in 0..3 {
        let delta = ((b[i] - a[i] + 180.0).rem_euclid(360.0)) - 180.0;
        out[i] = a[i] + delta * t;
    }
    out
}

fn catmull_rom3(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], t: f32) -> [f32; 3] {
    let t2 = t * t;
    let t3 = t2 * t;
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] = 0.5
            * ((2.0 * p1[i])
                + (-p0[i] + p2[i]) * t
                + (2.0 * p0[i] - 5.0 * p1[i] + 4.0 * p2[i] - p3[i]) * t2
                + (-p0[i] + 3.0 * p1[i] - 3.0 * p2[i] + p3[i]) * t3);
    }
    out
}

pub(crate) fn sample_channel(ch: &AnimChannel, time_s: f32) -> [f32; 3] {
    match ch {
        AnimChannel::Static(v) => *v,
        AnimChannel::Keyframes(kfs) => {
            if kfs.is_empty() {
                return [0.0; 3];
            }
            if time_s < kfs[0].time_s {
                // Match `ObjectAnimationChannel.computeAlpha -> 0` + `Linear.interpolate(0, 1, 0)` (`post`).
                return kfs[0].post;
            }
            let last = kfs.len() - 1;
            if time_s >= kfs[last].time_s {
                return kfs[last].post;
            }
            let idx = kfs.partition_point(|k| k.time_s <= time_s).saturating_sub(1);
            let k1 = &kfs[idx];
            let k2 = &kfs[(idx + 1).min(last)];
            let dt = (k2.time_s - k1.time_s).max(1e-6);
            let alpha = ((time_s - k1.time_s) / dt).clamp(0.0, 1.0);
            if k1.lerp_mode == KeyframeLerpMode::Step {
                // Match `Step.java:22-33`: switch to `k2.pre` at `alpha >= 1.0` when advancing.
                return if alpha >= 1.0 && idx != last {
                    k2.pre
                } else {
                    k1.post
                };
            }
            if k1.lerp_mode == KeyframeLerpMode::SphericalLinear
                && k2.lerp_mode == KeyframeLerpMode::SphericalLinear
            {
                slerp_euler_zyx_deg(k1.post, k2.pre, alpha)
            } else if k1.lerp_mode == KeyframeLerpMode::SphericalSquad
                || k2.lerp_mode == KeyframeLerpMode::SphericalSquad
            {
                let k0 = &kfs[idx.saturating_sub(1)];
                let k3 = &kfs[(idx + 2).min(last)];
                squad_euler_zyx_deg(k0.post, k1.pre, k2.pre, k3.pre, alpha)
            } else if k1.lerp_mode == KeyframeLerpMode::CatmullRom
                || k2.lerp_mode == KeyframeLerpMode::CatmullRom
            {
                let k0 = &kfs[idx.saturating_sub(1)];
                let k3 = &kfs[(idx + 2).min(last)];
                // Match `CustomInterpolator.java:92-95`: `(k0.post, k1.pre, k2.pre, k3.pre)`.
                catmull_rom3(k0.post, k1.pre, k2.pre, k3.pre, alpha)
            } else {
                lerp3(k1.post, k2.pre, alpha)
            }
        }
    }
}

#[cfg(test)]
/// Per-channel sampled bone transform: `Some` only for channels explicitly present on the bone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BoneChannelSamples {
    pub position: Option<[f32; 3]>,
    pub rotation: Option<[f32; 3]>,
    pub scale: Option<[f32; 3]>,
}

#[cfg(test)]
pub(crate) fn sample_timeline_channels(tl: &BoneTimeline, time_s: f32) -> BoneChannelSamples {
    BoneChannelSamples {
        position: tl.position.as_ref().map(|c| sample_channel(c, time_s)),
        rotation: tl.rotation.as_ref().map(|c| sample_channel(c, time_s)),
        scale: tl.scale.as_ref().map(|c| sample_channel(c, time_s)),
    }
}

#[cfg(test)]
pub(crate) fn sample_anim_bone_channels(
    anim: &BedrockAnimation,
    bone_name: &str,
    time_s: f32,
) -> BoneChannelSamples {
    let Some(tl) = anim.bones.get(bone_name) else {
        return BoneChannelSamples::default();
    };
    sample_timeline_channels(tl, time_s)
}

#[cfg(test)]
pub(crate) fn sample_anim_bone(anim: &BedrockAnimation, bone_name: &str, time_s: f32) -> BoneTransform {
    let ch = sample_anim_bone_channels(anim, bone_name, time_s);
    BoneTransform {
        position: ch.position.unwrap_or([0.0; 3]),
        rotation: ch.rotation.unwrap_or([0.0; 3]),
        scale: ch.scale.unwrap_or([1.0, 1.0, 1.0]),
    }
}

/// A rotation turned by degrees about its own x, then y.
pub(crate) fn turned(rotation: [f32; 3], [x, y]: [f32; 2]) -> [f32; 3] {
    let by = quat_mul(euler_zyx_deg_to_quat([x, 0.0, 0.0]), euler_zyx_deg_to_quat([0.0, y, 0.0]));
    quat_to_euler_zyx_deg(quat_mul(euler_zyx_deg_to_quat(rotation), by))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_and_sounds_are_read() {
        let src = r#"{
            "format_version": "1.8.0",
            "animations": {
                "reload_empty": {
                    "animation_length": 1.0,
                    "bones": {
                        "magazine": {
                            "position": {
                                "0.0": [0, 0, 0],
                                "0.5": [0, -10, 0],
                                "1.0": [0, 0, 0]
                            }
                        }
                    },
                    "sound_effects": {
                        "0.25": { "effect": "tacz:ak47/ak47_reload_empty_magout" }
                    }
                }
            }
        }"#;
        let file = parse_bedrock_animations(src).expect("parse anims");
        let anim = &file.animations["reload_empty"];
        assert_eq!(anim.sound_effects, [(0.25, "tacz:ak47/ak47_reload_empty_magout".to_owned())]);
        assert!((sample_anim_bone(anim, "magazine", 0.25).position[1] + 5.0).abs() < 1e-4);
        assert_eq!(sample_anim_bone(anim, "magazine", 1.3).position[1], 0.0);
    }

    #[test]
    fn steps_curves_and_single_numbers() {
        let src = r#"{
            "format_version": "1.8.0",
            "animations": {
                "clip_a": {
                    "animation_length": 1.0,
                    "bones": {
                        "bolt": {
                            "position": {
                                "0.0": { "post": [0, 0, 10], "lerp_mode": "step" },
                                "0.5": { "post": [0, 0, 20], "lerp_mode": "linear" }
                            },
                            "scale": 0.5
                        }
                    }
                },
                "clip_b": {
                    "animation_length": 1.0,
                    "bones": {
                        "bolt": {
                            "position": {
                                "0.0": { "post": [0, 0, 0], "lerp_mode": "catmullrom" },
                                "0.5": { "post": [0, 0, 4], "lerp_mode": "catmullrom" },
                                "1.0": { "post": [0, 0, 8], "lerp_mode": "catmullrom" }
                            }
                        }
                    }
                }
            }
        }"#;
        let file = parse_bedrock_animations(src).unwrap();
        let bolt = sample_anim_bone(&file.animations["clip_a"], "bolt", 0.25);
        // A step keeps its value until the next keyframe, and one number is a scale of all three.
        assert_eq!((bolt.position[2], bolt.scale), (10.0, [0.5; 3]));
        let curve = sample_anim_bone(&file.animations["clip_b"], "bolt", 0.25).position[2];
        assert!((curve - 1.75).abs() < 0.3, "{curve}");
    }

    #[test]
    fn respects_pre_and_post_on_single_and_boundary_keyframes_and_shortest_arc_euler() {
        let src = r#"{
            "format_version": "1.8.0",
            "animations": {
                "toggle": {
                    "animation_length": 2.5,
                    "bones": {
                        "bullet_in_barrel": {
                            "scale": {
                                "2.0": { "pre": [0, 0, 0], "post": [1, 1, 1] }
                            }
                        }
                    }
                }
            }
        }"#;
        let file = parse_bedrock_animations(src).unwrap();
        let anim = &file.animations["toggle"];
        // Match `ObjectAnimationChannel.computeAlpha -> 0.0` + `Linear.interpolate(0, 0, 0)` (`post`).
        assert_eq!(sample_anim_bone(anim, "bullet_in_barrel", 0.5).scale, [1.0, 1.0, 1.0]);
        assert_eq!(sample_anim_bone(anim, "bullet_in_barrel", 2.0).scale, [1.0, 1.0, 1.0]);
        assert_eq!(sample_anim_bone(anim, "bullet_in_barrel", 2.4).scale, [1.0, 1.0, 1.0]);

        let mid = lerp_euler_shortest_deg([0.0, -350.0, 0.0], [0.0, 10.0, 0.0], 0.5);
        // -350 deg and +10 deg are the exact same orientation (0 deg delta).
        assert!((mid[1] - (-350.0)).abs() < 1e-3);
    }

    #[test]
    fn ease_out_quartic_and_slerp_euler_zyx_round_trip_and_shortest_arc() {
        assert!((ease_out_quartic(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out_quartic(0.5) - 0.9375).abs() < 1e-6);
        assert!((ease_out_quartic(1.0) - 1.0).abs() < 1e-6);

        // Round-trip Z-Y-X Euler -> Quat -> Euler (general + gimbal lock).
        for euler in [
            [25.0, -40.0, 15.0],
            [-60.0, 30.0, -110.0],
            [45.0, 90.0, 0.0],
            [-30.0, -90.0, 0.0],
        ] {
            let q = euler_zyx_deg_to_quat(euler);
            let back = quat_to_euler_zyx_deg(q);
            let q_back = euler_zyx_deg_to_quat(back);
            let dot = (q[0] * q_back[0] + q[1] * q_back[1] + q[2] * q_back[2] + q[3] * q_back[3]).abs();
            assert!(dot > 0.9999, "round-trip mismatch for {euler:?} -> {back:?} (dot={dot})");
        }

        // Shortest-arc SLERP from 170° to -170° crosses 180° (20° total arc -> midpoint ±180°).
        let mid_wrap = slerp_euler_zyx_deg([0.0, 0.0, 170.0], [0.0, 0.0, -170.0], 0.5);
        assert!(
            mid_wrap[2].abs() > 179.5 && mid_wrap[0].abs() < 1e-3 && mid_wrap[1].abs() < 1e-3,
            "expected ±180 deg shortest-arc midpoint, got {mid_wrap:?}"
        );

        // Exact half-angle on simple single-axis rotation.
        let half = slerp_euler_zyx_deg([0.0, 0.0, 0.0], [0.0, 60.0, 0.0], 0.5);
        assert!((half[1] - 30.0).abs() < 1e-3, "expected 30 deg, got {half:?}");
    }

    #[test]
    fn lengths_edges_and_turns_on_a_sphere() {
        let src = r#"{
            "format_version": "1.8.0",
            "animations": {
                "pre_post_test": {
                    "bones": {
                        "bolt": {
                            "position": {
                                "0.2": { "pre": [1, 0, 0], "post": [5, 0, 0] },
                                "0.6": { "pre": [9, 0, 0], "post": [9, 0, 0] }
                            }
                        }
                    },
                    "sound_effects": {
                        "0.85": { "effect": "tacz:test_tail" }
                    }
                },
                "rot_slerp_squad": {
                    "animation_length": 1.0,
                    "bones": {
                        "a": {
                            "rotation": {
                                "0.0": { "post": [0, 0, 0], "lerp_mode": "spherical_linear" },
                                "1.0": { "post": [0, 90, 0], "lerp_mode": "spherical_linear" }
                            }
                        },
                        "b": {
                            "rotation": {
                                "0.0": { "post": [0, 0, 0], "lerp_mode": "spherical_squad" },
                                "0.5": { "post": [0, 45, 0], "lerp_mode": "spherical_squad" },
                                "1.0": { "post": [0, 90, 0], "lerp_mode": "spherical_squad" }
                            }
                        }
                    }
                },
                "empty_zero": {
                    "bones": {}
                }
            }
        }"#;
        let file = parse_bedrock_animations(src).unwrap();
        let a1 = &file.animations["pre_post_test"];
        // sound_effects at 0.85 extends animation_length past 0.6.
        assert!((a1.animation_length - 0.85).abs() < 1e-5, "got {}", a1.animation_length);
        // empty clip is no longer forced to 0.01.
        assert_eq!(file.animations["empty_zero"].animation_length, 0.0);
        // t < kfs[0].time_s returns post (5.0), matching ObjectAnimationChannel + Linear.
        assert!((sample_anim_bone(a1, "bolt", 0.0).position[0] - 5.0).abs() < 1e-5);
        // spherical_linear and spherical_squad produce smooth midpoints.
        let r = &file.animations["rot_slerp_squad"];
        assert!((sample_anim_bone(r, "a", 0.5).rotation[1] - 45.0).abs() < 1e-3);
        let sq = sample_anim_bone(r, "b", 0.25).rotation[1];
        assert!(sq > 10.0 && sq < 35.0, "expected smooth squad midpoint, got {sq}");
    }
}
