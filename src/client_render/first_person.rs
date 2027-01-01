//! First-person Bedrock firearm renderer via `BlockEntityDrawContext` inside `Hooks::render_hand`.

use mod_api::BlockEntityDrawContext;

use super::anim_fsm::GunAnimationStateContext;
use super::animation::slerp_euler_zyx_deg;
use super::bedrock_geo::{BakedBone, BakedGeoModel, player_arm, to_horizon_pos};
use super::dynamics::{SecondOrderDynamics, TACZ_SPRING_RATE_SCALE};
use super::mounted::{Mounted, scope_view};
use super::parts::{Part, Seen};
use crate::gunpack::ResourceId;
use crate::gunpack::item_data::AttachmentType;

/// Converts a gunpack UV texture `ResourceId` (e.g. `tacz:gun/uv/ak47`) into
/// the dynamic texture `Identifier` string registered under the `tacz` mod namespace.
pub fn dynamic_gun_uv_sprite_id(tex_id: &ResourceId) -> String {
    let clean_path = tex_id.path().trim_start_matches('/');
    format!("tacz:gun_uv/{}/{}", tex_id.namespace(), clean_path)
}

/// Column-major 4x4 matrix mirroring the draw context's pose stack so CPU code can learn where a
/// bone ends up in view space (the draw API only lets a pose be applied, not read back).
#[derive(Clone, Copy, Debug)]
struct Mat([f32; 16]);

impl Mat {
    const IDENTITY: Mat = Mat([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    fn mul(self, o: Mat) -> Mat {
        let mut r = [0.0f32; 16];
        for c in 0..4 {
            for row in 0..4 {
                let mut v = 0.0;
                for k in 0..4 {
                    v += self.0[k * 4 + row] * o.0[c * 4 + k];
                }
                r[c * 4 + row] = v;
            }
        }
        Mat(r)
    }

    fn translation(t: [f32; 3]) -> Mat {
        let mut m = Mat::IDENTITY;
        m.0[12] = t[0];
        m.0[13] = t[1];
        m.0[14] = t[2];
        m
    }

    fn scaling(s: [f32; 3]) -> Mat {
        let mut m = Mat::IDENTITY;
        m.0[0] = s[0];
        m.0[5] = s[1];
        m.0[10] = s[2];
        m
    }

    fn rotation(axis: [f32; 3], deg: f32) -> Mat {
        let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt().max(1e-9);
        let (x, y, z) = (axis[0] / len, axis[1] / len, axis[2] / len);
        let (s, c) = deg.to_radians().sin_cos();
        let t = 1.0 - c;
        Mat([
            t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0.0,
            t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0.0,
            t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let m = &self.0;
        [
            m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
            m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
            m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        ]
    }
}

/// Reusable per-frame scratch buffers for first-person weapon rendering.
#[derive(Default)]
pub struct FpScratch {
    pub views: Views,
    stack: Vec<Mat>,
    /// Unused placeholder retained for API compatibility (`pip_hand_drawn` uses `HandDrawn::view_proj`).
    pub view_bob: Option<(f32, f32)>,
}

/// The first-person draw context plus a mirrored pose matrix and borrowed scratch buffer.
struct TrackedDraw<'a> {
    draw: &'a mut dyn BlockEntityDrawContext,
    m: Mat,
    stack: &'a mut Vec<Mat>,
}

impl TrackedDraw<'_> {
    fn push(&mut self) {
        self.stack.push(self.m);
        self.draw.push();
    }
    fn pop(&mut self) {
        if let Some(m) = self.stack.pop() {
            self.m = m;
        }
        self.draw.pop();
    }
    fn translate(&mut self, by: [f32; 3]) {
        self.m = self.m.mul(Mat::translation(by));
        self.draw.translate(by);
    }
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        let r = Mat::translation(pivot)
            .mul(Mat::rotation(axis, degrees))
            .mul(Mat::translation([-pivot[0], -pivot[1], -pivot[2]]));
        self.m = self.m.mul(r);
        self.draw.rotate_about(axis, degrees, pivot);
    }
    fn scale(&mut self, by: [f32; 3]) {
        self.m = self.m.mul(Mat::scaling(by));
        self.draw.scale(by);
    }
    fn bone_faces(
        &mut self,
        bone: &BakedBone,
        sprite: &str,
        tint: u32,
        skip_behind_lens: bool,
    ) -> bool {
        if bone.faces.is_empty() {
            return true;
        }
        let part = if skip_behind_lens && bone.part_aim.is_some() {
            bone.part_aim.as_ref()
        } else {
            bone.part.as_ref()
        };
        part.is_none_or(|p| self.draw.model_part(p, sprite, tint))
    }
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
        self.draw.quad(sprite, corners, uv, tint)
    }
}

/// The camera's place on a gun, turned round: where the gun goes for it. `turn` is the camera's own,
/// in a bone's degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Seat {
    at: [f32; 3],
    turn: [f32; 3],
}
impl Seat {
    fn of(camera: [f32; 3], turn: [f32; 3]) -> Self {
        let [x, y, z] = turn;
        let back = Mat::rotation([1.0, 0.0, 0.0], x)
            .mul(Mat::rotation([0.0, 1.0, 0.0], y))
            .mul(Mat::rotation([0.0, 0.0, 1.0], -z));
        Self { at: back.point(camera.map(|v| -v)), turn }
    }
    /// `MathUtil.applyMatrixLerp`.
    fn towards(self, to: &Self, t: f32) -> Self {
        Self { at: lerp3(self.at, to.at, t), turn: slerp_euler_zyx_deg(self.turn, to.turn, t) }
    }
}
/// The way from one of a scope's views to another when its zoom is switched.
#[derive(Clone, Debug, Default)]
pub struct Views {
    now: Option<(u8, SecondOrderDynamics)>,
    from: (f32, Seat),
    last: Seat,
    /// Seconds since the last frame.
    pub dt: f32,
}
impl Views {
    fn at(&mut self, view: u8, seat: Seat) -> Seat {
        let to = f32::from(view);
        let (old, spring) = self.now.get_or_insert_with(|| {
            (view, SecondOrderDynamics::new(0.35 * TACZ_SPRING_RATE_SCALE, 1.2, 0.3, to))
        });
        if *old != view {
            self.from = (spring.value(), self.last);
            *old = view;
        }
        let at = spring.update(self.dt.clamp(0.001, 0.05), to);
        let span = to - self.from.0;
        let t = if span.abs() < 0.05 { 1.0 } else { (at - self.from.0) / span };
        self.last = self.from.1.towards(&seat, t);
        if (at - to).abs() < 0.001 {
            self.from = (to, seat);
        }
        self.last
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn ends_with_ignore_case(name: &str, suffix: &str) -> bool {
    let (n, s) = (name.as_bytes(), suffix.as_bytes());
    n.len() >= s.len() && n[n.len() - s.len()..].eq_ignore_ascii_case(s)
}

/// Boosts packed block light during the ~55 ms muzzle flash window (1:1 with TaCZ
/// `MuzzleParticleManager.getFirstPersonModelLight`), preserving sky light in both Horizon's
/// `0xBBSS` `(block<<8 | sky)` and vanilla's `(sky<<20 | block<<4)` encodings.
pub fn boost_muzzle_light(orig: u32, intensity: f32) -> u32 {
    let k = intensity.clamp(0.0, 1.0);
    if orig > 0xFFFF {
        let block = ((orig >> 4) & 0xF) as f32;
        let sky = (orig >> 20) & 0xF;
        let new_block = (block + 10.0 * k).min(15.0).round() as u32;
        (sky << 20) | (new_block << 4)
    } else {
        let sky = orig & 0xFF;
        let block_16 = ((orig >> 8) & 0xFF) as f32;
        let new_block_16 = (block_16 + 160.0 * k).min(240.0).round() as u32;
        (new_block_16 << 8) | sky
    }
}

fn fullbright_like(orig: u32) -> u32 {
    if orig > 0xFFFF { 0x00F0_00F0 } else { 0xF0F0 }
}

/// What one picture of a gun is drawn with.
struct Look<'a> {
    model: &'a BakedGeoModel,
    anim: &'a GunAnimationStateContext,
    ads: f32,
    seen: Seen<'a>,
    /// The old kind of muzzle flash, drawn on the muzzle itself.
    flash: bool,
    flash_sprite: &'a str,
    flash_real: Option<f32>,
    sprite: &'a str,
    tint: u32,
    arm: Option<(&'a str, bool)>,
    text_show: Option<&'a std::collections::HashMap<String, crate::client_render::display_data::TextShowEntry>>,
}

/// Turns what comes next as the bone's own rotation does.
fn bind(draw: &mut TrackedDraw<'_>, [x, y, z]: [f32; 3], pivot: [f32; 3]) {
    for (axis, angle) in [([0.0, 0.0, 1.0], z), ([0.0, 1.0, 0.0], -y), ([1.0, 0.0, 0.0], -x)] {
        if angle.abs() > 1e-4 {
            draw.rotate_about(axis, angle, pivot);
        }
    }
}

/// The double barrels' left hand, which their animations hold in the air beside the thin fore-end: how far it
/// goes to be as close to that as on the other shotguns, in blocks. The pack itself stays as it is.
fn nearer(model: &BakedGeoModel, bone: &str) -> Option<[f32; 3]> {
    // No other model spells its hand so and has a bone of that name for the rest of the gun.
    (bone == "leftHand" && model.bones.iter().any(|b| b.name == "Db")).then_some([1.4 / 16.0, 0.9 / 16.0, 0.0])
}

/// `BedrockPart.render` and `FunctionalBedrockPart.render`.
fn draw_bone(draw: &mut TrackedDraw<'_>, marks: &mut FpMarks, look: &Look<'_>, bone_idx: usize) {
    let bone = &look.model.bones[bone_idx];
    let parent = bone.parent_idx.map(|p| look.model.bones[p].name.as_str());
    let part = look.seen.part(&bone.name, parent);
    if part == Part::Hidden {
        return;
    }
    let tf = look.anim.sample_bone_idx(bone_idx, &bone.name);
    if tf.scale.iter().any(|s| s.abs() < 1e-4) {
        return;
    }
    let pivot = to_horizon_pos(bone.pivot);
    draw.push();
    if tf.position != [0.0; 3] {
        draw.translate(to_horizon_pos(tf.position));
    }
    if let Some(by) = nearer(look.model, &bone.name) {
        draw.translate(by);
    }
    bind(draw, bone.bind_rotation, pivot);
    bind(draw, tf.rotation, pivot);
    if tf.scale != [1.0; 3] {
        draw.translate(pivot);
        draw.scale(tf.scale);
        draw.translate(pivot.map(|v| -v));
    }
    // What glows makes what hangs on it glow.
    let dark = ends_with_ignore_case(&bone.name, "_illuminated").then(|| draw.draw.light());
    if let Some(light) = dark {
        draw.draw.set_light(fullbright_like(light));
    }
    match part {
        Part::Hidden => {}
        Part::Place(kind) => {
            if let Some(on) = look.seen.mounted.iter().find(|m| m.kind == kind) {
                draw_mounted(draw, marks, look, on, pivot);
            }
        }
        Part::Hand { left } => {
            if let Some((skin, slim)) = look.arm {
                draw_arm(draw, pivot, skin, slim, left, look.tint);
            }
        }
        Part::Flash => {
            let out: f32 = look.seen.mounted.iter().map(|m| m.flash_out).sum();
            marks.muzzle = Some(draw.m.point([pivot[0], pivot[1], pivot[2] - out]));
            if look.flash {
                draw_flash(draw, look, pivot);
            }
        }
        Part::Shell(n) => {
            if n == 0 {
                marks.shell = Some(draw.m.point(pivot));
            }
            if marks.shell_poses.len() <= n {
                marks.shell_poses.resize(n + 1, None);
            }
            marks.shell_poses[n] = Some(draw.m.mul(Mat::translation(pivot)).0);
        }
        Part::Seen | Part::SecondMagazine => {
            if bone.name == "scope_pos"
                && let Some(on) = look.seen.mounted.iter().find(|m| m.kind == AttachmentType::Scope)
            {
                draw_mounted(draw, marks, look, on, pivot);
            }
            let _ = draw.bone_faces(bone, look.sprite, look.tint, false);
            if let Some(entry) = look.text_show.and_then(|t| t.get(&bone.name)) {
                draw_text(draw, entry, look.seen.ammo, pivot);
            }
            for &child in &bone.children {
                draw_bone(draw, marks, look, child);
            }
            if part == Part::SecondMagazine
                && let Some(mag) = look.model.magazine_bone_idx
            {
                // The gun's own magazine once more, here (`renderAdditionalMagazine`).
                let mag = &look.model.bones[mag];
                let at = to_horizon_pos(mag.pivot);
                draw.push();
                draw.translate(std::array::from_fn(|i| pivot[i] - at[i]));
                let _ = draw.bone_faces(mag, look.sprite, look.tint, false);
                for &child in &mag.children {
                    draw_bone(draw, marks, look, child);
                }
                draw.pop();
            }
        }
    }
    if let Some(light) = dark {
        draw.draw.set_light(light);
    }
    draw.pop();
}

/// The muzzle flash as a picture on the muzzle.
fn draw_flash(draw: &mut TrackedDraw<'_>, look: &Look<'_>, pivot_blk: [f32; 3]) {
    let saved = draw.draw.light();
    draw.draw.set_light(fullbright_like(saved));
    let [px, py, pz] = pivot_blk;
    let r = match look.flash_real {
        Some(scale) => 0.6 * scale,
        None => 0.08,
    };
    let q1 = [
        [px - r, py + r, pz],
        [px - r, py - r, pz],
        [px + r, py - r, pz],
        [px + r, py + r, pz],
    ];
    if look.flash_real.is_some() {
        // Real gunpack flash texture: one camera-facing quad, untinted.
        let _ = draw.quad(look.flash_sprite, q1, [0.0, 0.0, 16.0, 16.0], 0xFFFFFF);
    } else {
        let q2 = [
            [px, py + r, pz - r],
            [px, py - r, pz - r],
            [px, py - r, pz + r],
            [px, py + r, pz + r],
        ];
        let _ = draw.quad(look.flash_sprite, q1, [0.0, 0.0, 16.0, 16.0], 0xFFEE88);
        let _ = draw.quad(look.flash_sprite, q2, [0.0, 0.0, 16.0, 16.0], 0xFFEE88);
    }
    draw.draw.set_light(saved);
}

/// Words a gun shows, such as its rounds (`TextShowRender`).
fn draw_text(
    draw: &mut TrackedDraw<'_>,
    entry: &crate::client_render::display_data::TextShowEntry,
    ammo: u32,
    pivot_blk: [f32; 3],
) {
    let label = entry.format_label(ammo, None);
    if !label.trim().is_empty() {
        let text_val = mod_api::Text::literal(label);
        let s = (entry.scale.max(0.1)) / 64.0;
        let glowing = entry.light.unwrap_or(0) >= 15;
        let prev_l = if let Some(light_lv) = entry.light
            && !glowing
        {
            let cur = draw.draw.light();
            let b16 = (u32::from(light_lv.min(15)) * 16) << 8;
            draw.draw.set_light((cur & 0x00FF) | b16);
            Some(cur)
        } else {
            None
        };
        draw.push();
        draw.translate(pivot_blk);
        draw.scale([s, -s, s]);
        let w = draw.draw.text_width(&text_val).unwrap_or(0.0);
        // Match `TextShowRender.java:64-68, 73` (`y = -9 / 2.0 = -4.5`, CENTER/RIGHT/LEFT align).
        let ax = match entry.align.as_deref() {
            Some("right") => -w,
            Some("left") => 0.0,
            _ => -w * 0.5,
        };
        let _ = draw.draw.text(&text_val, [ax, -4.5], entry.color_rgb(), entry.shadow || glowing, None);
        draw.pop();
        if let Some(cur) = prev_l {
            draw.draw.set_light(cur);
        }
    }
}

/// An attachment on the gun, at the bone that holds it.
fn draw_mounted(
    draw: &mut TrackedDraw<'_>,
    marks: &mut FpMarks,
    look: &Look<'_>,
    on: &Mounted,
    pivot_blk: [f32; 3],
) {
    // Attachment models are authored around their mount point.
    draw.push();
    draw.translate(pivot_blk);
    for (model, sprite, at) in &on.extras {
        draw.push();
        draw.translate(*at);
        for &root in &model.root_bones {
            draw_attachment_recursive(draw, model, root, sprite, look.tint, &Glass::default(), None, false);
        }
        draw.pop();
    }
    let Some((attachment, sprite)) = &on.model else {
        draw.pop();
        return;
    };
    let mount_entry = Some(on);
    draw.translate(on.offset);
    let beam = mount_entry.and_then(|m| m.beam);
    let pip_active = super::pip_scope::is_pip_enabled()
        && mount_entry.is_some_and(|m| m.lens_shade.is_some());
    // Single synchronized threshold (matches TaCZ `ads > 0.88`) so opaque `ocular` glass
    // and the PiP lens swap cleanly on the same frame with zero ghosting over the rifle.
    let aiming = look.ads >= 0.88;
    // The small sight on a scope is the one looked through: the scope's own lens is as from the hip.
    let beside = on.lens_zoom.is_some();
    let aimed = aiming && !beside;
    // The lens shows its picture from the hip too, as the glass it is: turned with the gun.
    let mut open = aimed;
    // Capture the active magnifying scope's lens circle straight from `draw.m` (O(1),
    // zero extra bone walk) so `hand_drawn` can composite the GPU PiP target + reticle.
    if pip_active
        && (aimed || crate::config::SCOPE_HIP.get())
        && let Some(m) = mount_entry
        && let Some((mid, half)) = m.lens_shade
    {
        let p_mid = draw.m.point(mid);
        let p_edge = draw.m.point([mid[0] + half, mid[1], mid[2]]);
        if p_mid[2] < -1e-4 && p_edge[2] < -1e-4 {
            let c = [p_mid[0] / -p_mid[2], p_mid[1] / -p_mid[2]];
            let e = [p_edge[0] / -p_edge[2], p_edge[1] / -p_edge[2]];
            let mut radius_ratio = (e[0] - c[0]).hypot(e[1] - c[1]) * 1.00;
            let corner = |x: f32, y: f32| draw.m.point([mid[0] + x * half, mid[1] + y * half, mid[2]]);
            let corners = [corner(-1.0, 1.0), corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0)];
            if !aimed {
                // Seen at a slant it is narrower one way.
                let up = draw.m.point([mid[0], mid[1] + half, mid[2]]);
                radius_ratio = radius_ratio.max((up[0] / -up[2] - c[0]).hypot(up[1] / -up[2] - c[1]));
            }
            if radius_ratio > 1e-4 && (aimed || super::pip_scope::faces_the_eye(&corners)) {
                open = true;
                marks.pip_lens = Some(super::pip_scope::PipLensCapture {
                    center_ratio: c,
                    radius_ratio,
                    lens_center_view: p_mid,
                    lens_edge_view: p_edge,
                    scope_mat: draw.m.0,
                    corners,
                    aimed,
                });
            }
        }
    }
    let glass = Glass {
        aiming,
        lens: on.lens_shade,
        open,
        marked: aimed && !pip_active,
        clear: on.clear,
        // With the scope's picture on it all opaque faces stay, so that metal never becomes see-through as
        // the gun is raised or at the bezel's corners.
        through: aiming && !(pip_active && aimed),
    };
    for &root in &attachment.root_bones {
        draw_attachment_recursive(
            draw,
            attachment,
            root,
            sprite,
            look.tint,
            &glass,
            beam,
            false,
        );
    }
    if aiming && !pip_active && !beside {
        for face in attachment.bones.iter().flat_map(|b| &b.faces) {
            if face.dir == super::reticle::LENS_SHADE {
                let thermal = on.thermal;
                let glass = if thermal { super::THERMAL_SPRITE } else { super::LENS_SPRITE };
                let _ = draw.quad(glass, face.corners, face.uv, 0xFFFFFF);
            }
        }
    }
    draw.pop();
}

/// What an optic's glasses show.
#[derive(Default)]
struct Glass {
    aiming: bool,
    /// The magnifying lens, and whether something shows in it.
    lens: Option<([f32; 3], f32)>,
    open: bool,
    /// Whether its reticle is drawn here, and not with its picture (`hand_drawn`).
    marked: bool,
    clear: bool,
    /// Whether what stands behind a glass is left out.
    through: bool,
}
impl Glass {
    /// Whether a bone's faces are at the lens with the picture.
    fn at_lens(&self, bone: &BakedBone) -> bool {
        let Some((mid, half)) = self.lens else { return false };
        let n = (bone.faces.len() * 4).max(1) as f32;
        let at: [f32; 3] = std::array::from_fn(|i| bone.faces.iter().flat_map(|f| f.corners).map(|c| c[i]).sum::<f32>() / n);
        (at[0] - mid[0]).hypot(at[1] - mid[1]) < half * 0.9 && (at[2] - mid[2]).abs() < half * 1.5 + 0.05
    }
    /// Whether a glass itself is seen.
    fn seen(&self, bone: &BakedBone) -> bool {
        match self.lens {
            Some(_) if self.at_lens(bone) => !self.open,
            _ => !self.aiming && !self.clear && !bone.name.to_ascii_lowercase().contains("sight"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_attachment_recursive(
    draw: &mut TrackedDraw<'_>,
    model: &BakedGeoModel,
    bone_idx: usize,
    sprite: &str,
    tint: u32,
    glass: &Glass,
    beam: Option<(u32, f32)>,
    in_reticle: bool,
) {
    let bone = &model.bones[bone_idx];
    let in_reticle = in_reticle || super::reticle::is_division(&bone.name);
    // Locators are never drawn, and a reticle only shows to an eye behind the sight.
    if ends_with_ignore_case(&bone.name, "_view") || in_reticle && !glass.aiming {
        return;
    }
    let pivot = to_horizon_pos(bone.pivot);
    let [bx, by, bz] = bone.bind_rotation;
    draw.push();
    if bz.abs() > 1e-4 {
        draw.rotate_about([0.0, 0.0, 1.0], bz, pivot);
    }
    if by.abs() > 1e-4 {
        draw.rotate_about([0.0, 1.0, 0.0], -by, pivot);
    }
    if bx.abs() > 1e-4 {
        draw.rotate_about([1.0, 0.0, 0.0], -bx, pivot);
    }
    if let Some((color, length)) = beam
        && bone.name.eq_ignore_ascii_case("laser_beam")
    {
        draw_laser(draw, pivot, color, length);
    }
    let shown = if in_reticle {
        glass.marked || !glass.at_lens(bone)
    } else {
        // The glass is its dark self until something is shown in it.
        !super::reticle::is_lens(&bone.name) || glass.seen(bone)
    };
    if shown {
        let saved = ends_with_ignore_case(&bone.name, "_illuminated").then(|| draw.draw.light());
        if let Some(light) = saved {
            draw.draw.set_light(fullbright_like(light));
        }
        let _ = draw.bone_faces(
            bone,
            sprite,
            if saved.is_some() { 0xFFFFFF } else { tint },
            glass.through,
        );
        if let Some(light) = saved {
            draw.draw.set_light(light);
        }
    }
    for &child in &bone.children {
        draw_attachment_recursive(
            draw,
            model,
            child,
            sprite,
            tint,
            glass,
            beam,
            in_reticle,
        );
    }
    draw.pop();
}

/// The visible laser beam: 4-sided hollow prism using TaCZ's default `0.008` block width.
fn draw_laser(draw: &mut TrackedDraw<'_>, [x, y, z]: [f32; 3], color: u32, length: f32) {
    const HALF: f32 = 0.004;
    let saved = draw.draw.light();
    draw.draw.set_light(fullbright_like(saved));
    let end = z - length;
    let uv = [0.0, 0.0, 16.0, 16.0];
    let sprite = if crate::config::LASER_FADE.get() { super::LASER_SPRITE } else { super::LASER_SOLID_SPRITE };
    let top = [[x - HALF, y + HALF, end], [x - HALF, y + HALF, z], [x + HALF, y + HALF, z], [x + HALF, y + HALF, end]];
    let bot = [[x + HALF, y - HALF, end], [x + HALF, y - HALF, z], [x - HALF, y - HALF, z], [x - HALF, y - HALF, end]];
    let left = [[x - HALF, y - HALF, end], [x - HALF, y - HALF, z], [x - HALF, y + HALF, z], [x - HALF, y + HALF, end]];
    let right = [[x + HALF, y + HALF, end], [x + HALF, y + HALF, z], [x + HALF, y - HALF, z], [x + HALF, y - HALF, end]];
    for quad in [top, bot, left, right] {
        let _ = draw.quad(sprite, quad, uv, color);
        let _ = draw.quad(sprite, [quad[3], quad[2], quad[1], quad[0]], uv, color);
    }
    draw.draw.set_light(saved);
}

/// The player's arm at a hand bone, skin and sleeve.
fn draw_arm(draw: &mut TrackedDraw<'_>, pivot: [f32; 3], skin: &str, slim: bool, left: bool, tint: u32) {
    draw.push();
    draw.translate(pivot);
    for face in player_arm(left, slim).iter().flatten() {
        // Plain pictures get no shade from the game; this is the one blocks have.
        let shade = match face.dir {
            "up" => 0.55f32,
            "down" => 1.0,
            "north" | "south" => 0.82,
            _ => 0.68,
        };
        let part = |at: u32| ((((tint >> at) & 0xFF) as f32 * shade).round() as u32) << at;
        let _ = draw.quad(skin, face.corners, face.uv, part(16) | part(8) | part(0));
    }
    draw.pop();
}

/// Positions and poses of marker bones found while drawing the first-person gun.
#[derive(Clone, Debug, Default)]
pub struct FpMarks {
    /// Unscaled view-space muzzle tip position (blocks, camera at origin looking down -Z).
    pub muzzle: Option<[f32; 3]>,
    /// Unscaled view-space primary `shell` bone position (blocks).
    pub shell: Option<[f32; 3]>,
    /// Captured column-major 4×4 hand-space poses (in shrunk `depth_scale` space) for `shell`,
    /// `shell1`, `shell2`, ... indexed by TaCZ's `popShellFrom(idx)`.
    pub shell_poses: Vec<Option<[f32; 16]>>,
    /// The uniform view-model depth scale used for this frame (`0.18` hipfire .. `0.28` ADS).
    pub depth_scale: f32,
    /// Active magnifying scope lens placement in hand view space for GPU PiP compositing.
    pub pip_lens: Option<super::pip_scope::PipLensCapture>,
}

/// Uniform scale of the view-model space. Keep it at 1: the hand pass clears depth, so walls never
/// cut the gun, while the game's view bob wraps our geometry from outside in full-size blocks and
/// would swing a shrunken model `1 / scale` times too far.
pub const VIEWMODEL_DEPTH_SCALE: f32 = 1.0;
pub const VIEWMODEL_ADS_DEPTH_SCALE: f32 = 1.0;

pub fn viewmodel_depth_scale(ads: f32) -> f32 {
    let a = ads.clamp(0.0, 1.0);
    VIEWMODEL_DEPTH_SCALE + (VIEWMODEL_ADS_DEPTH_SCALE - VIEWMODEL_DEPTH_SCALE) * a
}

/// Renders the baked Bedrock gun model in first-person view space using its exact TaCZ
/// `idle_view` / `iron_view` camera transform, `camera` bone animation, and uploaded UV texture.
#[allow(clippy::too_many_arguments)]
pub fn render_first_person_gun(
    raw_draw: &mut dyn BlockEntityDrawContext,
    model: &BakedGeoModel,
    anim: &GunAnimationStateContext,
    gun_sprite: Option<&str>,
    ads_progress: f32,
    ads_zoom: f32,
    game_lag_deg: [f32; 2],
    muzzle_flash_active: bool,
    muzzle_light_intensity: f32,
    (ammo, chambered): (u32, bool),
    arm_skin: Option<(&str, bool)>,
    flash_tex: Option<(&str, f32)>,
    fov_scale: f32,
    style: &super::ads::Style,
    mounted: &[Mounted],
    refit: Option<crate::client_render::gui::RefitCamera>,
    text_show: Option<&std::collections::HashMap<String, crate::client_render::display_data::TextShowEntry>>,
    scratch: &mut FpScratch,
) -> FpMarks {
    scratch.stack.clear();
    let ads = ads_progress.clamp(0.0, 1.0);
    let depth_scale = viewmodel_depth_scale(ads);
    let mut muzzle = FpMarks {
        depth_scale,
        ..FpMarks::default()
    };

    // Exact TaCZ camera positioning: idle_view / iron_view store the camera pose in model space,
    // so we apply the inverse view transform (plus animated `camera` bone) at 1:1 scale.
    let (idle_pos, idle_rot) = model
        .idle_view
        .unwrap_or(([-0.18, 0.75, 0.85], [0.0, 0.0, 0.0]));
    let (iron_pos, iron_rot) = model
        .iron_view
        .unwrap_or(([0.0, 0.70, 0.75], [0.0, 0.0, 0.0]));
    let (iron_pos, iron_rot) = match scope_view(model, mounted) {
        Some((pos, rot)) => (pos, rot),
        None => (iron_pos, iron_rot),
    };

    let hip_drop: f32 = mounted.iter().map(|m| m.hip_drop).sum();
    // `applyFirstPersonPositioningTransform`: the camera's place, turned round into the model's.
    let (way, turn) = style.way(ads);
    let refit_w = refit.as_ref().map_or(0.0, |c| c.weight.clamp(0.0, 1.0));
    let idle = Seat::of(idle_pos, idle_rot);
    let view = mounted.iter().find(|m| m.kind == AttachmentType::Scope).map_or(1, |m| m.scope_view_index);
    let aim = scratch.views.at(view, Seat::of(iron_pos, iron_rot));
    let mut seat = Seat::default().towards(&idle, 1.0 - refit_w);
    let shown = 1.0 - refit_w;
    seat.turn = slerp_euler_zyx_deg(seat.turn, aim.turn, shown * turn);
    for (i, way) in way.iter().enumerate() {
        seat.at[i] += (aim.at[i] - idle.at[i]) * shown * way;
    }
    if let Some(cam) = &refit {
        // The refit screen looks at the gun from the model's own cameras.
        let of = |slot: Option<AttachmentType>| {
            let name = slot.and_then(|s| {
                serde_json::to_value(s).ok()?.as_str().map(|n| format!("refit_{n}_view"))
            });
            let find = |n: &str| model.refit_views.iter().find(|v| v.0 == n).map(|v| v.1);
            let found = name.and_then(|n| find(&n)).or_else(|| find("refit_view"));
            found.map_or(idle, |(at, turn)| Seat::of(at, turn))
        };
        seat = seat.towards(&of(cam.from), refit_w).towards(&of(cam.to), refit_w * cam.progress);
    }
    seat.at[1] -= hip_drop * (1.0 - way[1]);

    let live_motion = 1.0 - refit_w;
    // The `camera` bone turns the view, and the gun with it, about the eye.
    let cam_tf = anim.sample_bone("camera");
    let cam_rot_scale = ((1.0 - ads) + ads / ads_zoom.max(1.0).sqrt()) * live_motion;
    let camera = cam_tf.rotation.map(|v| v * cam_rot_scale);

    // Brief warm muzzle-flash illumination on the weapon model (55 ms window, 1:1 with TaCZ).
    let flash_k = muzzle_light_intensity.clamp(0.0, 1.0);
    let saved_light = if flash_k > 0.01 {
        let orig = raw_draw.light();
        raw_draw.set_light(boost_muzzle_light(orig, flash_k));
        Some(orig)
    } else {
        None
    };
    let gun_tint = if flash_k > 0.01 {
        let g = (255.0 - 10.0 * flash_k).round().clamp(0.0, 255.0) as u32;
        let b = (255.0 - 28.0 * flash_k).round().clamp(0.0, 255.0) as u32;
        (0xFF << 16) | (g << 8) | b
    } else {
        0xFFFFFF
    };

    // `pip_hand_drawn` projects `lens_center_view` / `lens_edge_view` / reticle quads through
    // Horizon's exact `HandDrawn::view_proj` (`hand_projection * frame.bob * view`), so `root_m`
    // stays strictly in hand view space with zero manually guessed `bob_view` matrix.
    let mut root_m = Mat::IDENTITY;
    let _ = scratch.view_bob;
    raw_draw.push();

    let turn_by = |draw: &mut dyn BlockEntityDrawContext, m: &mut Mat, [x, y, z]: [f32; 3]| {
        // The inverse of `Rz(z) * Ry(-y) * Rx(-x)`, which is how a bone is turned here.
        for (axis, deg) in [([1.0, 0.0, 0.0], x), ([0.0, 1.0, 0.0], y), ([0.0, 0.0, 1.0], -z)] {
            if deg.abs() > 1e-4 {
                *m = m.mul(Mat::rotation(axis, deg));
                draw.rotate_about(axis, deg, [0.0; 3]);
            }
        }
    };
    turn_by(raw_draw, &mut root_m, camera);
    // The game has turned the hands by its own lag behind the view, which is undone: the gun has a
    // smaller one of its own on its root.
    raw_draw.rotate_about([0.0, 1.0, 0.0], -game_lag_deg[1] * live_motion, [0.0, 0.0, 0.0]);
    raw_draw.rotate_about([1.0, 0.0, 0.0], -game_lag_deg[0] * live_motion, [0.0, 0.0, 0.0]);

    root_m = root_m.mul(Mat::scaling([depth_scale, depth_scale, depth_scale]));
    raw_draw.scale([depth_scale, depth_scale, depth_scale]);
    if (fov_scale - 1.0).abs() > 1e-4 {
        root_m = root_m.mul(Mat::scaling([fov_scale, fov_scale, 1.0]));
        raw_draw.scale([fov_scale, fov_scale, 1.0]);
    }

    root_m = root_m.mul(Mat::translation(seat.at));
    raw_draw.translate(seat.at);
    turn_by(raw_draw, &mut root_m, seat.turn);

    // Apply `constraint` bone transform correction (`FirstPersonRenderGunEvent.java:343-418`, `P2-C3`).
    let held = ads * (1.0 - refit_w);
    if held > 0.001
        && let Some(c_corr) = evaluate_constraint_transform(model, anim, held)
    {
        if c_corr.pivot_rot_deg[0].abs() > 1e-4
            || c_corr.pivot_rot_deg[1].abs() > 1e-4
            || c_corr.pivot_rot_deg[2].abs() > 1e-4
        {
            let p = c_corr.animated_pivot;
            if c_corr.pivot_rot_deg[0].abs() > 1e-4 {
                root_m = root_m.mul(Mat::translation(p)).mul(Mat::rotation([1.0, 0.0, 0.0], c_corr.pivot_rot_deg[0])).mul(Mat::translation([-p[0], -p[1], -p[2]]));
                raw_draw.rotate_about([1.0, 0.0, 0.0], c_corr.pivot_rot_deg[0], p);
            }
            if c_corr.pivot_rot_deg[1].abs() > 1e-4 {
                root_m = root_m.mul(Mat::translation(p)).mul(Mat::rotation([0.0, 1.0, 0.0], c_corr.pivot_rot_deg[1])).mul(Mat::translation([-p[0], -p[1], -p[2]]));
                raw_draw.rotate_about([0.0, 1.0, 0.0], c_corr.pivot_rot_deg[1], p);
            }
            if c_corr.pivot_rot_deg[2].abs() > 1e-4 {
                root_m = root_m.mul(Mat::translation(p)).mul(Mat::rotation([0.0, 0.0, 1.0], c_corr.pivot_rot_deg[2])).mul(Mat::translation([-p[0], -p[1], -p[2]]));
                raw_draw.rotate_about([0.0, 0.0, 1.0], c_corr.pivot_rot_deg[2], p);
            }
        }
        if c_corr.translation_corr != [0.0, 0.0, 0.0] {
            root_m = root_m.mul(Mat::translation(c_corr.translation_corr));
            raw_draw.translate(c_corr.translation_corr);
        }
    }

    let (flash_sprite, flash_real) = match flash_tex {
        Some((name, scale)) => (name, Some(scale)),
        None => ("block/white_concrete", None),
    };
    let look = Look {
        model,
        anim,
        ads,
        seen: Seen {
            mounted,
            ammo,
            chambered,
            second_magazine: anim.has_bone_anim("additional_magazine"),
        },
        flash: muzzle_flash_active,
        flash_sprite,
        flash_real,
        sprite: gun_sprite.unwrap_or("block/white_concrete"),
        tint: gun_tint,
        arm: arm_skin,
        text_show,
    };

    let mut tracked = TrackedDraw {
        draw: raw_draw,
        m: root_m,
        stack: &mut scratch.stack,
    };
    for &root in &model.root_bones {
        draw_bone(&mut tracked, &mut muzzle, &look, root);
    }

    tracked.draw.pop();
    if let Some(orig) = saved_light {
        tracked.draw.set_light(orig);
    }
    // Unscale recorded view-space markers back out of the uniform depth shrink so world-space
    // tracers, ejected shells, and world-space muzzle FX spawn at true camera distance.
    let inv_depth = 1.0 / depth_scale;
    if let Some(m) = &mut muzzle.muzzle {
        m[0] *= inv_depth;
        m[1] *= inv_depth;
        m[2] *= inv_depth;
    }
    if let Some(s) = &mut muzzle.shell {
        s[0] *= inv_depth;
        s[1] *= inv_depth;
        s[2] *= inv_depth;
    }
    muzzle
}

/// Draws particle billboards (view space of the shrunk view model, camera at the origin looking
/// down -z). Particle positions, sizes and speeds are simulated in unscaled space and drawn
/// under the same uniform shrink as the gun.
pub fn draw_particles(
    draw: &mut dyn BlockEntityDrawContext,
    billboards: &[super::particles::Billboard],
    defs: &[super::particles::ParticleDef],
    sprites: &std::collections::HashMap<(usize, usize), (String, f32, f32)>,
) {
    draw.push();
    draw.scale([VIEWMODEL_DEPTH_SCALE, VIEWMODEL_DEPTH_SCALE, VIEWMODEL_DEPTH_SCALE]);
    draw_particles_unscaled(draw, billboards, defs, sprites);
    draw.pop();
}

fn draw_particles_unscaled(
    draw: &mut dyn BlockEntityDrawContext,
    billboards: &[super::particles::Billboard],
    defs: &[super::particles::ParticleDef],
    sprites: &std::collections::HashMap<(usize, usize), (String, f32, f32)>,
) {
    for b in billboards {
        let Some(def) = defs.get(b.def) else { continue };
        let a = b.rgba[3];
        let level = if a >= 0.8 {
            0
        } else if a >= 0.45 {
            1
        } else if a >= 0.15 {
            2
        } else {
            continue;
        };
        let Some((sprite, _w, _h)) = sprites.get(&(b.def, level)) else { continue };
        if sprite.is_empty() {
            continue;
        }
        // Snowstorm billboard `size` is already half-extents (matching SBM BillboardHelper).
        let (hw, hh) = (b.width, b.height);
        let (sn, cs) = b.rot.to_radians().sin_cos();
        let rot = |x: f32, y: f32| [b.pos[0] + x * cs - y * sn, b.pos[1] + x * sn + y * cs, b.pos[2]];
        let corners = [rot(-hw, hh), rot(-hw, -hh), rot(hw, -hh), rot(hw, hh)];
        let (tw, th) = (def.tex_w as f32, def.tex_h as f32);
        let uv = [
            b.uv[0] / tw * 16.0,
            b.uv[1] / th * 16.0,
            b.uv[2] / tw * 16.0,
            b.uv[3] / th * 16.0,
        ];
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
        let tint = (c(b.rgba[0]) << 16) | (c(b.rgba[1]) << 8) | c(b.rgba[2]);
        let _ = draw.quad(sprite, corners, uv, tint);
    }
}

/// Result of evaluating a firearm's `constraint` bone path
/// (`FirstPersonRenderGunEvent.java:343-418`, `FirstPersonConstraintMath.java:12-20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConstraintTransform {
    pub animated_pivot: [f32; 3],
    pub translation_corr: [f32; 3],
    pub pivot_rot_deg: [f32; 3],
}

/// Walks the `constraint` bone chain from root down to `"constraint"` and computes the
/// ADS stabilization correction matching `FirstPersonRenderGunEvent.java:343-418`.
pub fn evaluate_constraint_transform(
    model: &BakedGeoModel,
    anim: &GunAnimationStateContext,
    weight: f32,
) -> Option<ConstraintTransform> {
    if weight.abs() < 1e-5 {
        return None;
    }
    let c_idx = model
        .bones
        .iter()
        .position(|b| b.name.eq_ignore_ascii_case("constraint"))?;
    let mut path = Vec::new();
    let mut cur = Some(c_idx);
    while let Some(idx) = cur {
        path.push(idx);
        cur = model.bones[idx].parent_idx;
    }
    path.reverse();

    let c_tf = anim.sample_bone_idx(c_idx, "constraint");
    // `ConstraintTranslateListener.java:15-28` & `ConstraintRotateListener.java:20-34`.
    let t_const = [
        c_tf.position[0].abs(),
        c_tf.position[1].abs(),
        c_tf.position[2].abs(),
    ];
    let r_const = [
        c_tf.rotation[0].abs(),
        c_tf.rotation[1].abs(),
        c_tf.rotation[2].abs(),
    ];

    let mut m_anim = Mat::IDENTITY;
    let mut m_orig = Mat::IDENTITY;
    let mut rot_anim_deg = [0.0f32; 3];
    let mut rot_orig_deg = [0.0f32; 3];

    for (pos_in_path, &idx) in path.iter().enumerate() {
        let bone = &model.bones[idx];
        let is_leaf = pos_in_path + 1 == path.len();
        let pivot_blk = to_horizon_pos(bone.pivot);
        if !is_leaf {
            let tf = anim.sample_bone_idx(idx, &bone.name);
            let t_blk = to_horizon_pos(tf.position);
            m_anim = m_anim.mul(Mat::translation(t_blk));
            for k in 0..3 {
                rot_anim_deg[k] += tf.rotation[k];
            }
        }
        m_anim = m_anim.mul(Mat::translation(pivot_blk));
        m_orig = m_orig.mul(Mat::translation(pivot_blk));
        if !is_leaf {
            let tf = anim.sample_bone_idx(idx, &bone.name);
            m_anim = m_anim
                .mul(Mat::rotation([0.0, 0.0, 1.0], tf.rotation[2]))
                .mul(Mat::rotation([0.0, 1.0, 0.0], -tf.rotation[1]))
                .mul(Mat::rotation([1.0, 0.0, 0.0], -tf.rotation[0]));
        }
        let [bx, by, bz] = bone.bind_rotation;
        let bind_m = Mat::rotation([0.0, 0.0, 1.0], bz)
            .mul(Mat::rotation([0.0, 1.0, 0.0], -by))
            .mul(Mat::rotation([1.0, 0.0, 0.0], -bx));
        m_anim = m_anim.mul(bind_m);
        m_orig = m_orig.mul(bind_m);
        for k in 0..3 {
            rot_anim_deg[k] += bone.bind_rotation[k];
            rot_orig_deg[k] += bone.bind_rotation[k];
        }
    }

    let animated = [m_anim.0[12], m_anim.0[13], m_anim.0[14]];
    let origin = [m_orig.0[12], m_orig.0[13], m_orig.0[14]];
    // `FirstPersonConstraintMath.java:18`: `(origin - animated) * (1 - constraint) * weight`.
    let translation_corr = [
        (origin[0] - animated[0]) * (1.0 - t_const[0]) * weight,
        (origin[1] - animated[1]) * (1.0 - t_const[1]) * weight,
        (origin[2] - animated[2]) * (1.0 - t_const[2]) * weight,
    ];
    // `FirstPersonRenderGunEvent.java:405-410`: `(rot_anim - rot_orig) * (constraint_rot - 1) * weight`.
    let pivot_rot_deg = [
        -(rot_anim_deg[0] - rot_orig_deg[0]) * (r_const[0] - 1.0) * weight,
        -(rot_anim_deg[1] - rot_orig_deg[1]) * (r_const[1] - 1.0) * weight,
        (rot_anim_deg[2] - rot_orig_deg[2]) * (r_const[2] - 1.0) * weight,
    ];

    Some(ConstraintTransform {
        animated_pivot: animated,
        translation_corr,
        pivot_rot_deg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraint_transform_cancels_root_motion_when_unconstrained_is_zero() {
        use crate::client_render::bedrock_geo::BakedBone;
        let model = BakedGeoModel {
            bones: vec![
                BakedBone {
                    name: "root".into(),
                    parent_idx: None,
                    pivot: [0.0, 0.0, 0.0],
                    bind_rotation: [0.0, 0.0, 0.0],
                    faces: Vec::new(),
                    part: None,
                    part_aim: None,
                    bounds: None,
                    children: vec![1],
                },
                BakedBone {
                    name: "constraint".into(),
                    parent_idx: Some(0),
                    pivot: [0.0, 8.0, 0.0],
                    bind_rotation: [0.0, 0.0, 0.0],
                    faces: Vec::new(),
                    part: None,
                    part_aim: None,
                    bounds: None,
                    children: Vec::new(),
                },
            ],
            root_bones: vec![0],
            ..BakedGeoModel::default()
        };
        let mut fsm = GunAnimationStateContext::default();
        fsm.nudge(crate::client_render::anim_fsm::Nudge { by: [1.6, 0.0, 0.0], turn: [0.0; 2] });
        let c = evaluate_constraint_transform(&model, &fsm, 1.0).unwrap();
        // `to_horizon_pos([1.6, 0, 0]) = [-0.1, 0, 0]`, so correction is `+0.1` to cancel it out.
        assert!((c.translation_corr[0] - 0.1).abs() < 1e-4, "corr={:?}", c.translation_corr);
    }

    #[test]
    fn view_model_is_not_shrunk_so_the_view_bob_stays_in_proportion() {
        assert_eq!(viewmodel_depth_scale(0.0), 1.0);
        assert_eq!(viewmodel_depth_scale(1.0), 1.0);
    }

    #[test]
    fn game_lag_cancellation_aligns_pip_root_with_3d_scope() {
        // Horizon pre-rotates hand space by Rx(lag_x) * Ry(lag_y); cancelling Ry(-lag_y) * Rx(-lag_x)
        // restores IDENTITY so `root_m` (PiP projection) matches `raw_draw` (3D scope housing).
        let (lx, ly) = (3.5_f32, -6.2_f32);
        let horizon_pre = Mat::rotation([1.0, 0.0, 0.0], lx).mul(Mat::rotation([0.0, 1.0, 0.0], ly));
        let cancel = Mat::rotation([0.0, 1.0, 0.0], -ly).mul(Mat::rotation([1.0, 0.0, 0.0], -lx));
        let net = horizon_pre.mul(cancel);
        for (i, v) in net.0.iter().enumerate() {
            let expected = if i % 5 == 0 { 1.0 } else { 0.0 };
            assert!((v - expected).abs() < 1e-4, "matrix[{i}] = {v}, expected {expected}");
        }
    }

    #[test]
    fn hand_fov_scale_ignores_world_fov_and_follows_model_fov() {
        use crate::hand_fov_scale;
        // A gun authored for 60 degrees at the hand FOV (70) is scaled by tan(35)/tan(30).
        let s = hand_fov_scale(crate::model_fov(Some((60.0, 45.0)), 0.0));
        assert!((s - (35f32.to_radians().tan() / 30f32.to_radians().tan())).abs() < 1e-5);
        // Aiming lerps toward `zoom_model_fov`.
        assert!(hand_fov_scale(crate::model_fov(Some((60.0, 45.0)), 1.0)) > s);
        // No display data -> default 60.
        assert!((hand_fov_scale(crate::model_fov(None, 0.0)) - s).abs() < 1e-5);
    }
}
