//! Third-person gun renderer (`Hooks::render_player_post`) and player arm pose calculations
//! (`Hooks::get_arm_pose` / `Hooks::arm_pose_transform`).

use mod_api::{BlockEntityDrawContext, HumanoidPart, PosedParts};

use super::bedrock_geo::{BakedGeoModel, to_horizon_pos};
use super::first_person::should_skip_bone;
use super::mounted::{Mounted, bone_override, mount_bone};

/// Vanilla `PlayerRenderer` uniform body scale (`0.9375 = 15/16`).
pub const PLAYER_MODEL_SCALE: f32 = 0.9375;

/// Third-person firearm stance selected for a player holding a TaCZ gun.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThirdPersonGunPose {
    /// Two-handed hipfire hold.
    Hold,
    /// Two-handed aiming down sights (raised to eye line, tracking pitch/head yaw).
    Aim,
    /// Reloading posture (gun tilted slightly inward, offhand reaching toward magazine).
    Reload,
}

/// Computes `(right_arm, left_arm)` absolute `HumanoidModel` rotations `[x_rot, y_rot, z_rot]` in
/// radians for a player holding a firearm in third person.
///
/// Mirrors vanilla `HumanoidModel` / TaCZ `ThirdPersonManager` conventions:
/// - `x_rot = -PI/2` raises an arm horizontally forward; adding `pitch_rad` aims up/down.
/// - For the right arm, negative `y_rot` swings inward across the chest; for the left arm,
///   positive `y_rot` swings inward across the chest.
/// - When `main_arm_left` is `true`, the poses are mirrored across the sagittal plane.
pub fn compute_third_person_arm_angles(
    head_yaw_rad: f32,
    pitch_rad: f32,
    pose: ThirdPersonGunPose,
    is_pistol: bool,
    main_arm_left: bool,
    reload_phase: f32,
) -> ([f32; 3], [f32; 3]) {
    let head_yaw = head_yaw_rad.clamp(-0.9, 0.9);
    let pitch = pitch_rad.clamp(-1.2, 1.2);

    // Base right-handed poses (main = right, support = left).
    let (main, off) = match pose {
        ThirdPersonGunPose::Hold => {
            if is_pistol {
                (
                    [-1.38 + pitch * 0.85, -0.18 + head_yaw * 0.85, 0.0],
                    [-1.34 + pitch * 0.85, 0.44 + head_yaw * 0.85, 0.0],
                )
            } else {
                (
                    [-1.42 + pitch * 0.85, -0.22 + head_yaw * 0.85, 0.0],
                    [-1.35 + pitch * 0.85, 0.58 + head_yaw * 0.85, 0.0],
                )
            }
        }
        ThirdPersonGunPose::Aim => {
            if is_pistol {
                (
                    [-1.54 + pitch, -0.12 + head_yaw, 0.0],
                    [-1.50 + pitch, 0.42 + head_yaw, 0.0],
                )
            } else {
                (
                    [-1.55 + pitch, -0.14 + head_yaw, 0.0],
                    [-1.45 + pitch, 0.62 + head_yaw, 0.0],
                )
            }
        }
        ThirdPersonGunPose::Reload => {
            // Smooth cycle lowering and raising the support arm toward the magazine well.
            let mag_dip = (reload_phase * std::f32::consts::TAU).sin() * 0.35;
            (
                [-1.22 + pitch * 0.35, -0.45 + head_yaw * 0.4, -0.25],
                [-0.75 + mag_dip + pitch * 0.25, 0.52 + head_yaw * 0.4, 0.12],
            )
        }
    };

    if main_arm_left {
        // Mirror across sagittal plane: swap main/off and invert Y/Z rotations.
        let right = [off[0], -off[1], -off[2]];
        let left = [main[0], -main[1], -main[2]];
        (right, left)
    } else {
        (main, off)
    }
}

/// Maps a `HumanoidModel` `PartPose` pivot `(x, y, z)` in texels (+Y down, 24 = feet) into
/// Horizon `render_player_post` block space (+X player's left, +Y up, +Z forward, origin at feet).
pub fn humanoid_pivot_to_player_draw(x_texels: f32, y_texels: f32, z_texels: f32) -> [f32; 3] {
    [
        (x_texels / 16.0) * PLAYER_MODEL_SCALE,
        ((24.0 - y_texels) / 16.0) * PLAYER_MODEL_SCALE,
        (-z_texels / 16.0) * PLAYER_MODEL_SCALE,
    ]
}

fn should_skip_third_person_bone(name: &str, ammo_count: u32, is_reloading: bool) -> bool {
    if name.eq_ignore_ascii_case("lefthand_pos")
        || name.eq_ignore_ascii_case("righthand_pos")
        || name.eq_ignore_ascii_case("muzzle_flash")
    {
        return true;
    }
    should_skip_bone(name, false, ammo_count, is_reloading)
}

pub(super) fn draw_tp_bone_recursive(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    bone_idx: usize,
    gun_sprite: &str,
    ammo_count: u32,
    is_reloading: bool,
    mounted: &[Mounted],
) {
    let bone = &model.bones[bone_idx];
    let skip = match bone_override(&bone.name, mounted) {
        Some(shown) => !shown,
        None => should_skip_third_person_bone(&bone.name, ammo_count, is_reloading),
    };
    let attached = mounted
        .iter()
        .find(|m| bone.name.eq_ignore_ascii_case(mount_bone(m.kind)))
        .and_then(|m| m.model.as_ref());
    if skip && attached.is_none() {
        return;
    }

    let pivot_blk = to_horizon_pos(bone.pivot);
    let [rx, ry, rz] = bone.bind_rotation;
    let has_rot = rx.abs() > 1e-4 || ry.abs() > 1e-4 || rz.abs() > 1e-4;

    if has_rot {
        draw.push();
        if rz.abs() > 1e-4 {
            draw.rotate_about([0.0, 0.0, 1.0], rz, pivot_blk);
        }
        if ry.abs() > 1e-4 {
            draw.rotate_about([0.0, 1.0, 0.0], -ry, pivot_blk);
        }
        if rx.abs() > 1e-4 {
            draw.rotate_about([1.0, 0.0, 0.0], -rx, pivot_blk);
        }
    }

    let is_illuminated = bone.name.to_ascii_lowercase().ends_with("_illuminated");
    let saved_light = if is_illuminated {
        let prev = draw.light();
        draw.set_light(0xF0F0);
        Some(prev)
    } else {
        None
    };

    if let Some((attachment, sprite)) = attached {
        // Attachment models are authored around their mount point.
        draw.push();
        draw.translate(pivot_blk);
        for &root in &attachment.root_bones {
            draw_tp_attachment(draw, attachment, root, sprite);
        }
        draw.pop();
    }
    if !skip
        && let Some(part) = &bone.part
    {
        let _ = draw.model_part(part, gun_sprite, 0xFFFFFF);
    }

    if let Some(prev) = saved_light {
        draw.set_light(prev);
    }

    for &child_idx in bone.children.iter().filter(|_| !skip) {
        draw_tp_bone_recursive(draw, model, child_idx, gun_sprite, ammo_count, is_reloading, mounted);
    }

    if has_rot {
        draw.pop();
    }
}

/// An attachment as others see it: no reticle, lens or eye locators.
fn draw_tp_attachment(draw: &mut dyn BlockEntityDrawContext, model: &BakedGeoModel, bone_idx: usize, sprite: &str) {
    let bone = &model.bones[bone_idx];
    if bone.name.ends_with("_view") || super::reticle::is_division(&bone.name) {
        return;
    }
    if let Some(part) = &bone.part {
        let _ = draw.model_part(part, sprite, 0xFFFFFF);
    }
    for &child in &bone.children {
        draw_tp_attachment(draw, model, child, sprite);
    }
}

/// Renders the baked 3D firearm attached to the player's posed main arm inside
/// `Hooks::render_player_post`.
#[allow(clippy::too_many_arguments)]
pub fn render_third_person_gun(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    gun_sprite: Option<&str>,
    tp_scale: [f32; 3],
    parts: &PosedParts,
    main_arm_left: bool,
    ammo_count: u32,
    is_reloading: bool,
    mounted: &[Mounted],
) {
    let arm_part = if main_arm_left {
        HumanoidPart::LeftArm
    } else {
        HumanoidPart::RightArm
    };
    let Some(posed_arm) = parts.get(arm_part) else {
        return;
    };
    let pose = posed_arm.pose;

    let active_sprite = gun_sprite.unwrap_or("block/white_concrete");

    let sx = if tp_scale[0].is_finite() && tp_scale[0] > 0.01 { tp_scale[0] } else { 0.6 };
    let sy = if tp_scale[1].is_finite() && tp_scale[1] > 0.01 { tp_scale[1] } else { 0.6 };
    let sz = if tp_scale[2].is_finite() && tp_scale[2] > 0.01 { tp_scale[2] } else { 0.6 };

    // Anchor at the `thirdperson_hand` bone pivot (or a reasonable grip fallback).
    let hand_anchor = model.thirdperson_hand.unwrap_or([0.0, 0.38, 0.34]);

    // Hand offset from shoulder pivot along the hanging arm in `draw` space (+X left, +Y up, +Z fwd).
    // Vanilla right arm cube sits at x=[-3..1], y=[-2..10], z=[-2..2] in texels -> center x=-1, fist y=+9.5;
    // shifting +1.2 texels along arm +Z lifts the gun slightly into the grip when the arm is raised forward.
    let hand_x = if main_arm_left { 1.0 / 16.0 } else { -1.0 / 16.0 };
    let hand_offset = [
        hand_x * PLAYER_MODEL_SCALE,
        (-9.5 / 16.0) * PLAYER_MODEL_SCALE,
        (1.2 / 16.0) * PLAYER_MODEL_SCALE,
    ];

    draw.push();

    // 1. Move to the shoulder pivot in entity feet space.
    draw.translate(humanoid_pivot_to_player_draw(pose.x, pose.y, pose.z));

    // 2. Apply vanilla ModelPart Z -> Y -> X rotations mapped via diag(+1, -1, -1):
    //    Rz(-z_rot), Ry(-y_rot), Rx(+x_rot).
    if pose.z_rot.abs() > 1e-4 {
        draw.rotate_about([0.0, 0.0, 1.0], -pose.z_rot.to_degrees(), [0.0; 3]);
    }
    if pose.y_rot.abs() > 1e-4 {
        draw.rotate_about([0.0, 1.0, 0.0], -pose.y_rot.to_degrees(), [0.0; 3]);
    }
    if pose.x_rot.abs() > 1e-4 {
        draw.rotate_about([1.0, 0.0, 0.0], pose.x_rot.to_degrees(), [0.0; 3]);
    }

    // 3. Move down the arm to the player's grip/fist.
    draw.translate(hand_offset);

    // 4. Orient the Bedrock gun model (barrel -Z, sights +Y, right +X) into the arm frame
    //    so that when the arm is raised forward (x_rot = -90 deg), the barrel points along
    //    entity +Z (forward) and the sights face entity +Y (up): Rx(+90 deg) * Ry(180 deg).
    draw.rotate_about([1.0, 0.0, 0.0], 90.0, [0.0; 3]);
    draw.rotate_about([0.0, 1.0, 0.0], 180.0, [0.0; 3]);

    // 5. Apply display third-person scale and align `thirdperson_hand` with the grip origin.
    draw.scale([
        sx * PLAYER_MODEL_SCALE,
        sy * PLAYER_MODEL_SCALE,
        sz * PLAYER_MODEL_SCALE,
    ]);
    draw.translate([-hand_anchor[0], -hand_anchor[1], -hand_anchor[2]]);

    for &root_idx in &model.root_bones {
        draw_tp_bone_recursive(draw, model, root_idx, active_sprite, ammo_count, is_reloading, mounted);
    }

    draw.pop();
}

/// Renders a gun hung on its owner's body, by the model's `fixed` locator
/// (`HumanoidOffhandRender.renderGunItem`).
pub fn render_gun_on_body(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    sprite: &str,
    place: &super::display_data::BodyPlace,
    fixed_scale: [f32; 3],
    ammo_count: u32,
    mounted: &[Mounted],
) {
    draw.push();
    let [px, py, pz] = place.pos;
    draw.translate(humanoid_pivot_to_player_draw(-px, 24.0 - py, pz));
    // The layer draws in the player model's own frame, which is upside down and faces back.
    draw.rotate_about([0.0, 1.0, 0.0], 180.0, [0.0; 3]);
    draw.scale(place.scale.map(|s| s * PLAYER_MODEL_SCALE));
    let [rx, ry, rz] = place.rotate;
    draw.rotate_about([0.0, 0.0, 1.0], rz, [0.0; 3]);
    draw.rotate_about([0.0, 1.0, 0.0], ry, [0.0; 3]);
    draw.rotate_about([1.0, 0.0, 0.0], rx, [0.0; 3]);
    draw.scale(fixed_scale);
    if let Some(at) = model.bones.iter().find(|b| b.name.eq_ignore_ascii_case("fixed")) {
        // Back from where the locator stands and how it is turned.
        let [bx, by, bz] = at.bind_rotation;
        draw.rotate_about([1.0, 0.0, 0.0], bx, [0.0; 3]);
        draw.rotate_about([0.0, 1.0, 0.0], by, [0.0; 3]);
        draw.rotate_about([0.0, 0.0, 1.0], -bz, [0.0; 3]);
        draw.translate(to_horizon_pos(at.pivot).map(|v| -v));
    }
    for &root in &model.root_bones {
        draw_tp_bone_recursive(draw, model, root, sprite, ammo_count, false, mounted);
    }
    draw.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_poses_raise_both_arms_and_differentiate_hold_aim_reload() {
        let (r_hold, l_hold) = compute_third_person_arm_angles(
            0.0,
            0.0,
            ThirdPersonGunPose::Hold,
            false,
            false,
            0.0,
        );
        let (r_aim, l_aim) = compute_third_person_arm_angles(
            0.0,
            0.0,
            ThirdPersonGunPose::Aim,
            false,
            false,
            0.0,
        );
        let (r_rel, l_rel) = compute_third_person_arm_angles(
            0.0,
            0.0,
            ThirdPersonGunPose::Reload,
            false,
            false,
            0.25,
        );

        // Both arms are raised forward (negative x_rot).
        assert!(r_hold[0] < -1.0 && l_hold[0] < -1.0);
        // Right arm turns inward (-y_rot), left arm turns inward (+y_rot).
        assert!(r_hold[1] < 0.0 && l_hold[1] > 0.0);
        // Aiming raises arms closer to horizontal (-PI/2) than hipfire hold.
        assert!(r_aim[0] < r_hold[0] && l_aim[0] < l_hold[0]);
        // Reload tilts main arm and moves offhand distinctly.
        assert!(r_rel[2].abs() > 0.1);
        assert!((l_rel[0] - l_hold[0]).abs() > 0.2);
    }

    #[test]
    fn arm_poses_mirror_cleanly_for_left_handed_players() {
        let (r_rh, l_rh) = compute_third_person_arm_angles(
            0.0,
            -0.2,
            ThirdPersonGunPose::Aim,
            false,
            false,
            0.0,
        );
        let (r_lh, l_lh) = compute_third_person_arm_angles(
            0.0,
            -0.2,
            ThirdPersonGunPose::Aim,
            false,
            true,
            0.0,
        );
        assert!((r_lh[0] - l_rh[0]).abs() < 1e-6);
        assert!((l_lh[0] - r_rh[0]).abs() < 1e-6);
        assert!((r_lh[1] + l_rh[1]).abs() < 1e-6);
        assert!((l_lh[1] + r_rh[1]).abs() < 1e-6);
    }

    #[test]
    fn humanoid_shoulder_pivot_maps_right_arm_to_negative_x_and_shoulder_height() {
        let p = humanoid_pivot_to_player_draw(-5.0, 2.0, 0.0);
        assert!(p[0] < -0.25 && p[0] > -0.35, "right arm must sit on -X side: {p:?}");
        assert!(p[1] > 1.25 && p[1] < 1.40, "shoulder height near 1.29 blocks: {p:?}");
        assert!(p[2].abs() < 1e-6);
    }

    /// Follows where a draw context has been moved to, and notes each part's corners.
    struct Tracker {
        at: Vec<[[f32; 4]; 3]>,
        seen: Vec<[f32; 3]>,
    }
    impl Tracker {
        fn apply(m: &[[f32; 4]; 3], v: [f32; 3]) -> [f32; 3] {
            std::array::from_fn(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2] + m[r][3])
        }
        fn then(&mut self, o: [[f32; 4]; 3]) {
            let m = self.at.last_mut().unwrap();
            let col = |c: usize| [o[0][c], o[1][c], o[2][c]];
            let zero = Self::apply(m, [0.0; 3]);
            let mut n = [[0.0; 4]; 3];
            for c in 0..4 {
                let v = Self::apply(m, col(c));
                for r in 0..3 {
                    n[r][c] = if c < 3 { v[r] - zero[r] } else { v[r] };
                }
            }
            *m = n;
        }
    }
    impl BlockEntityDrawContext for Tracker {
        fn push(&mut self) {
            self.at.push(*self.at.last().unwrap());
        }
        fn pop(&mut self) {
            self.at.pop();
        }
        fn translate(&mut self, [x, y, z]: [f32; 3]) {
            self.then([[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]]);
        }
        fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, p: [f32; 3]) {
            let (s, c) = degrees.to_radians().sin_cos();
            let a = (0..3).find(|&i| axis[i] != 0.0).unwrap();
            let (b, d) = ((a + 1) % 3, (a + 2) % 3);
            let mut m = [[0.0; 4]; 3];
            m[a][a] = 1.0;
            (m[b][b], m[b][d], m[d][b], m[d][d]) = (c, -s, s, c);
            for r in 0..3 {
                m[r][3] = p[r] - (0..3).map(|k| m[r][k] * p[k]).sum::<f32>();
            }
            self.then(m);
        }
        fn scale(&mut self, [x, y, z]: [f32; 3]) {
            self.then([[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, z, 0.0]]);
        }
        fn light(&self) -> u32 {
            0
        }
        fn set_light(&mut self, _: u32) {}
        fn quad(&mut self, _: &str, _: [[f32; 3]; 4], _: [f32; 4], _: u32) -> bool {
            true
        }
        fn model_part(&mut self, part: &mod_api::ModelPart, _: &str, _: u32) -> bool {
            let m = *self.at.last().unwrap();
            for v in part.polygons.iter().flat_map(|p| &p.vertices) {
                self.seen.push(Self::apply(&m, v.pos.map(|x| x / 16.0)));
            }
            true
        }
    }

    #[test]
    fn the_real_guns_hang_on_the_body_and_not_beside_it() {
        let Some(dir) = crate::gunpack::installer::ref_tacz_dir() else {
            return;
        };
        let mut assets = crate::client_render::display_data::ClientAssetStore::default();
        assets.load_from_dir(&dir);
        let mut tried = 0;
        for (id, disp) in assets.gun_displays.clone() {
            let model = disp.model.as_ref().and_then(|m| assets.read_geo_json(m));
            let Some(model) = model.and_then(|t| {
                let geo = crate::client_render::bedrock_geo::parse_bedrock_geo(&t).ok()?;
                Some(crate::client_render::bedrock_geo::bake_model(&geo))
            }) else {
                continue;
            };
            for place in disp.hotbar_show.values().chain(&disp.offhand_show) {
                let start = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
                let mut t = Tracker { at: vec![start], seen: Vec::new() };
                let fixed = disp.transform.scale.fixed;
                render_gun_on_body(&mut t, &model, "gun", place, fixed, 0, &[]);
                assert_eq!(t.at.len(), 1);
                let n = t.seen.len() as f32;
                let mid: [f32; 3] =
                    std::array::from_fn(|a| t.seen.iter().map(|v| v[a]).sum::<f32>() / n);
                let far = (mid[0].powi(2) + mid[2].powi(2)).sqrt();
                assert!(far < 0.75 && (0.4..1.9).contains(&mid[1]), "{id}: around {mid:?}");
                tried += 1;
            }
        }
        assert!(tried > 60, "{tried} places");
    }
}
