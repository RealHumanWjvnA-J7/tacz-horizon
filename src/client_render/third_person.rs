//! Third-person gun renderer (`Hooks::render_player_post`) and player arm pose calculations
//! (`Hooks::get_arm_pose` / `Hooks::arm_pose_transform`).

use mod_api::{BlockEntityDrawContext, HumanoidPart, PosedParts};

use super::bedrock_geo::{BakedGeoModel, to_horizon_pos};
use super::parts::{Part, Seen};
use crate::gunpack::item_data::AttachmentType;

/// Vanilla `PlayerRenderer` uniform body scale (`0.9375 = 15/16`).
pub const PLAYER_MODEL_SCALE: f32 = 0.9375;

/// Where a humanoid that isn't a player holds its arms with a gun in hand: `(right, left)`
/// rotations of `ThirdPersonManager`'s hold, looking straight ahead. Players are posed by
/// [`super::player_anim`].
pub fn compute_third_person_arm_angles(main_arm_left: bool) -> ([f32; 3], [f32; 3]) {
    if main_arm_left {
        ([-1.4, -0.8, 0.0], [-1.4, 0.3, 0.0])
    } else {
        ([-1.4, -0.3, 0.0], [-1.4, 0.8, 0.0])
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

/// A gun from the outside: no hands, flash or shells.
pub(super) fn draw_tp_bone_recursive(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    bone_idx: usize,
    gun_sprite: &str,
    seen: &Seen<'_>,
) {
    let bone = &model.bones[bone_idx];
    let parent = bone.parent_idx.map(|p| model.bones[p].name.as_str());
    let (shown, kind) = match seen.part(&bone.name, parent) {
        Part::Seen => (true, (bone.name == "scope_pos").then_some(AttachmentType::Scope)),
        Part::Place(kind) => (false, Some(kind)),
        _ => return,
    };
    let on = seen.mounted.iter().find(|m| Some(m.kind) == kind);
    let attached = on.and_then(|m| m.model.as_ref());
    if !shown && attached.is_none() {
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
        for (model, sprite, at) in on.iter().flat_map(|m| &m.extras) {
            draw.push();
            draw.translate(*at);
            for &root in &model.root_bones {
                draw_tp_attachment(draw, model, root, sprite);
            }
            draw.pop();
        }
        draw.translate(on.map_or([0.0; 3], |m| m.offset));
        for &root in &attachment.root_bones {
            draw_tp_attachment(draw, attachment, root, sprite);
        }
        draw.pop();
    }
    if shown
        && let Some(part) = &bone.part
    {
        let _ = draw.model_part(part, gun_sprite, 0xFFFFFF);
    }

    for &child in bone.children.iter().filter(|_| shown) {
        draw_tp_bone_recursive(draw, model, child, gun_sprite, seen);
    }
    if let Some(prev) = saved_light {
        draw.set_light(prev);
    }

    if has_rot {
        draw.pop();
    }
}

/// An attachment as others see it: no reticle, lens or eye locators.
pub(super) fn draw_tp_attachment(draw: &mut dyn BlockEntityDrawContext, model: &BakedGeoModel, bone_idx: usize, sprite: &str) {
    let bone = &model.bones[bone_idx];
    if bone.name.ends_with("_view") || super::reticle::is_division(&bone.name) {
        return;
    }
    let pivot = to_horizon_pos(bone.pivot);
    let [x, y, z] = bone.bind_rotation;
    draw.push();
    for (axis, deg) in [([0.0, 0.0, 1.0], z), ([0.0, 1.0, 0.0], -y), ([1.0, 0.0, 0.0], -x)] {
        if deg.abs() > 1e-4 {
            draw.rotate_about(axis, deg, pivot);
        }
    }
    if let Some(part) = &bone.part {
        let _ = draw.model_part(part, sprite, 0xFFFFFF);
    }
    for &child in &bone.children {
        draw_tp_attachment(draw, model, child, sprite);
    }
    draw.pop();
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
    seen: &Seen<'_>,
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

    // From the shoulder to the grip: the item layer turns onto the arm and moves (1, 2, -10) model
    // pixels (`ItemInHandLayer.renderArmWithItem`), which is where the gun's hand locator goes.
    let hand_x = if main_arm_left { 1.0 } else { -1.0 };
    let hand_offset = [hand_x, -10.0, 2.0].map(|v| v / 16.0 * PLAYER_MODEL_SCALE);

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
    // Back from how the locator is turned: the minigun hangs from its handle.
    if let Some(at) = model.bones.iter().find(|b| b.name.eq_ignore_ascii_case("thirdperson_hand")) {
        let [rx, ry, rz] = at.bind_rotation;
        draw.rotate_about([1.0, 0.0, 0.0], rx, [0.0; 3]);
        draw.rotate_about([0.0, 1.0, 0.0], ry, [0.0; 3]);
        draw.rotate_about([0.0, 0.0, 1.0], -rz, [0.0; 3]);
    }
    draw.translate([-hand_anchor[0], -hand_anchor[1], -hand_anchor[2]]);

    for &root_idx in &model.root_bones {
        draw_tp_bone_recursive(draw, model, root_idx, active_sprite, seen);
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
    seen: &Seen<'_>,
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
    hang(draw, model, sprite, fixed_scale, seen);
    draw.pop();
}

/// A gun about its `fixed` locator, at the size the pack gives it there (`GunItemTransforms`).
pub fn hang(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    sprite: &str,
    fixed_scale: [f32; 3],
    seen: &Seen<'_>,
) {
    hang_by(draw, model, "fixed", sprite, fixed_scale, seen);
}
/// The same about another of its locators.
pub fn hang_by(
    draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    locator: &str,
    sprite: &str,
    scale: [f32; 3],
    seen: &Seen<'_>,
) {
    draw.push();
    draw.scale(scale);
    if let Some(at) = model.bones.iter().find(|b| b.name.eq_ignore_ascii_case(locator)) {
        // Back from where the locator stands and how it is turned.
        let [bx, by, bz] = at.bind_rotation;
        draw.rotate_about([1.0, 0.0, 0.0], bx, [0.0; 3]);
        draw.rotate_about([0.0, 1.0, 0.0], by, [0.0; 3]);
        draw.rotate_about([0.0, 0.0, 1.0], -bz, [0.0; 3]);
        draw.translate(to_horizon_pos(at.pivot).map(|v| -v));
    }
    for &root in &model.root_bones {
        draw_tp_bone_recursive(draw, model, root, sprite, seen);
    }
    draw.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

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
                render_gun_on_body(&mut t, &model, "gun", place, fixed, &Seen::outside(0, false, &[]));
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

    /// The simpler models stand where the full ones do, so that a gun doesn't jump as one walks off.
    #[test]
    fn far_off_guns_are_where_the_near_ones_are() {
        let Some(dir) = crate::gunpack::installer::ref_tacz_dir() else {
            return;
        };
        let mut assets = crate::client_render::display_data::ClientAssetStore::default();
        assets.load_from_dir(&dir);
        let (mut tried, mut bare) = (0, 0);
        for (id, disp) in assets.gun_displays.clone() {
            let (Some(full), Some(lod)) = (&disp.model, &disp.lod) else { continue };
            // One that lacks its picture is drawn in full.
            if assets.get_texture(&lod.texture).is_none() {
                bare += 1;
                continue;
            }
            let box_of = |id: &crate::gunpack::ResourceId| {
                let text = assets.read_geo_json(id)?;
                let geo = crate::client_render::bedrock_geo::parse_bedrock_geo(&text).ok()?;
                let model = crate::client_render::bedrock_geo::bake_model(&geo);
                let start = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
                let mut t = Tracker { at: vec![start], seen: Vec::new() };
                hang(&mut t, &model, "gun", [1.0; 3], &Seen::outside(0, false, &[]));
                let hand = model.thirdperson_hand?;
                let ends = [0, 1, 2].map(|a: usize| {
                    let all = || t.seen.iter().map(|v| v[a]);
                    [all().fold(f32::MAX, f32::min), all().fold(f32::MIN, f32::max)]
                });
                Some((ends, hand))
            };
            let (near, far) = (box_of(full).unwrap(), box_of(&lod.model).unwrap());
            for a in 0..3 {
                assert!((near.1[a] - far.1[a]).abs() < 0.2, "{id}: hand {:?} {:?}", near.1, far.1);
                // The stock an AK comes with is an attachment of the full model and part of the other.
                for e in 0..if a == 0 { 1 } else { 2 } {
                    assert!((near.0[a][e] - far.0[a][e]).abs() < 0.7, "{id}: {:?} {:?}", near.0, far.0);
                }
            }
            tried += 1;
        }
        assert!(tried > 40 && bare < 10, "{tried} guns, {bare} without a picture");
    }

    /// On a pegboard a gun lies flat against the wall, in the middle of its place, top up.
    #[test]
    fn the_real_guns_lie_flat_on_a_board() {
        let Some(dir) = crate::gunpack::installer::ref_tacz_dir() else {
            return;
        };
        let mut assets = crate::client_render::display_data::ClientAssetStore::default();
        assets.load_from_dir(&dir);
        let mut tried = 0;
        for (id, disp) in assets.gun_displays.clone() {
            let model = disp.model.as_ref().and_then(|m| assets.read_geo_json(m));
            let Some(geo) =
                model.and_then(|t| crate::client_render::bedrock_geo::parse_bedrock_geo(&t).ok())
            else {
                continue;
            };
            let model = crate::client_render::bedrock_geo::bake_model(&geo);
            let start = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
            let mut t = Tracker { at: vec![start], seen: Vec::new() };
            hang(&mut t, &model, "gun", disp.transform.scale.fixed, &Seen::outside(0, false, &[]));
            assert_eq!(t.at.len(), 1);
            let span: [f32; 3] = std::array::from_fn(|a| {
                let all = || t.seen.iter().map(|v| v[a]);
                all().fold(f32::MIN, f32::max) - all().fold(f32::MAX, f32::min)
            });
            let mid: [f32; 3] =
                std::array::from_fn(|a| t.seen.iter().map(|v| v[a]).sum::<f32>() / t.seen.len() as f32);
            assert!(span[0] > span[2] * 1.2, "{id}: {span:?}");
            // Long barrels reach far from the point the pack hangs them by.
            assert!(mid[0].abs() < 1.5 && mid[1].abs() < 0.6 && mid[2].abs() < 0.2, "{id}: around {mid:?}");
            tried += 1;
        }
        assert!(tried > 40, "{tried} guns");
    }

    /// Held as the packs' animations pose the arms, a gun is in its owner's hand and near the other.
    #[test]
    fn the_real_guns_are_in_the_hands_of_whoever_holds_them() {
        use crate::client_render::player_anim::{PlayerAnimator, Seen, Stance};
        use mod_api::{PartPose, PlayerBodyPose};
        let Some(dir) = crate::gunpack::installer::ref_tacz_dir() else {
            return;
        };
        let mut assets = crate::client_render::display_data::ClientAssetStore::default();
        assets.load_from_dir(&dir);
        if assets.player_clips.is_empty() {
            return;
        }
        let rest = |part: HumanoidPart| {
            let mut p = PartPose::ZERO;
            (p.x, p.y) = match part {
                HumanoidPart::RightArm => (-5.0, 2.0),
                HumanoidPart::LeftArm => (5.0, 2.0),
                HumanoidPart::RightLeg => (-1.9, 12.0),
                HumanoidPart::LeftLeg => (1.9, 12.0),
                _ => (0.0, 0.0),
            };
            p
        };
        let start = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        let mut tried = 0;
        for (id, disp) in assets.gun_displays.clone() {
            let model = disp.model.as_ref().and_then(|m| assets.read_geo_json(m));
            let Some(model) = model.and_then(|t| {
                let geo = crate::client_render::bedrock_geo::parse_bedrock_geo(&t).ok()?;
                Some(crate::client_render::bedrock_geo::bake_model(&geo))
            }) else {
                continue;
            };
            let gun = assets.held_as(&disp);
            for (aims, left_handed) in [(false, false), (true, false), (true, true)] {
                let seen = Seen {
                    age: 5.0,
                    partial: 0.5,
                    head_yaw: 30.0,
                    pitch: -10.0,
                    walk_speed: 0.0,
                    stance: Stance::default(),
                    aims,
                    left_handed,
                };
                let mut body = PlayerBodyPose::new(rest, rest);
                PlayerAnimator::default().pose(Some(&gun), &seen, None, &mut body);
                let parts = PosedParts::new(|part| {
                    let p = body.get(part)?;
                    Some(([p.x, p.y, p.z, p.x_rot, p.y_rot, p.z_rot, 1.0, 1.0, 1.0], true))
                })
                .unwrap();
                let mut t = Tracker { at: vec![start], seen: Vec::new() };
                let scale = disp.transform.scale.thirdperson;
                render_third_person_gun(&mut t, &model, None, scale, &parts, left_handed, &super::Seen::outside(30, false, &[]));
                assert_eq!(t.at.len(), 1);
                for (part, reach) in [(HumanoidPart::RightArm, 0.45), (HumanoidPart::LeftArm, 0.45)] {
                    let p = parts.get(part).unwrap().pose;
                    let mut hand = Tracker { at: vec![start], seen: Vec::new() };
                    hand.translate(humanoid_pivot_to_player_draw(p.x, p.y, p.z));
                    hand.rotate_about([0.0, 0.0, 1.0], -p.z_rot.to_degrees(), [0.0; 3]);
                    hand.rotate_about([0.0, 1.0, 0.0], -p.y_rot.to_degrees(), [0.0; 3]);
                    hand.rotate_about([1.0, 0.0, 0.0], p.x_rot.to_degrees(), [0.0; 3]);
                    let fist = Tracker::apply(hand.at.last().unwrap(), [0.0, -0.6, 0.0]);
                    let nearest = t
                        .seen
                        .iter()
                        .map(|v| (0..3).map(|i| (v[i] - fist[i]).powi(2)).sum::<f32>().sqrt())
                        .fold(f32::MAX, f32::min);
                    assert!(nearest < reach, "{id} {aims} {left_handed} {part:?}: {nearest}");
                }
                tried += 1;
            }
        }
        assert!(tried > 150, "{tried}");
    }
}
