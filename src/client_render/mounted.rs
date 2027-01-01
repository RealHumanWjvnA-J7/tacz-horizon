//! Attachments mounted on a gun: their models hang on the gun's `*_pos` bones.

use std::sync::Arc;

use mod_api::ClientHost;

use super::ClientRenderState;
use super::bedrock_geo::{BakedGeoModel, to_horizon_pos};
use super::display_data::AttachmentDisplay;
use crate::gun_fsm::item_state::{AttachmentStack, GunItemState};
use crate::gunpack::ResourceId;
use crate::gunpack::item_data::AttachmentType;
use crate::gunpack::store::GunPackStore;

/// What an attachment stands on in its slot (`AttachmentRender.getSlotAdapter`).
fn riser<'a>(
    cr: &'a ClientRenderState,
    store: &GunPackStore,
    item: &GunItemState,
    kind: AttachmentType,
    attachment: &ResourceId,
) -> Option<&'a AttachmentDisplay> {
    let (gun, chosen) = (&item.gun_id, &item.slot_adapters);
    let (_, index) = crate::gunpack::adapters::chosen_adapter(store, gun, chosen, kind)?;
    index.allows(store, attachment).then(|| cr.assets.slot_adapter_displays.get(&index.display))?
}
/// The look that was chosen for an attachment.
fn variant<'a>(cr: &'a ClientRenderState, store: &GunPackStore, stack: &AttachmentStack) -> Option<&'a AttachmentDisplay> {
    let index = store.attachment_variants_index.get(stack.display_id.as_ref()?)?;
    let fits = index.applies_to(store, &stack.attachment_id);
    fits.then(|| cr.assets.variant_displays.get(&index.display))?
}
impl AttachmentDisplay {
    fn overlays(&self) -> bool {
        self.mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("overlay"))
    }
}
/// A model under an attachment or over it, and where it is from the slot.
pub type Extra = (Arc<BakedGeoModel>, String, [f32; 3]);

impl Mounted {
    /// One that is nothing but there.
    pub fn bare(kind: AttachmentType) -> Self {
        Self {
            kind,
            level: 0,
            beam: None,
            aim_fov: None,
            hip_drop: 0.0,
            flash_out: 0.0,
            shows_muzzle: false,
            show_mount: true,
            thermal: false,
            lens_shade: None,
            lens_zoom: None,
            clear: false,
            lens_params: Default::default(),
            reticle_data: None,
            model: None,
            scope_view_index: 1,
            adapter: None,
            offset: [0.0; 3],
            extras: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct Mounted {
    pub kind: AttachmentType,
    /// Extended magazine level, 0 for everything else.
    pub level: u8,
    /// Laser beam colour and length in blocks.
    pub beam: Option<(u32, f32)>,
    /// A sight's item FOV while aiming: TaCZ uses it in place of the gun's `zoom_model_fov`.
    pub aim_fov: Option<f32>,
    /// How far the gun is lowered at the hip, in blocks.
    pub hip_drop: f32,
    /// How much further out this muzzle device has the flash, in blocks, and whether the gun's own
    /// muzzle shows with it.
    pub flash_out: f32,
    pub shows_muzzle: bool,
    /// Whether a sight needs the gun's rail for sights.
    pub show_mount: bool,
    /// Whether aiming looks through a thermal screen.
    pub thermal: bool,
    /// Active magnifying lens (`(local_center, local_half_size)`) if this attachment's current
    /// `scope_view` looks straight through a `LENS_SHADE` (false for reflex sights / top red dots).
    /// Of a combined optic looked through at its other sight it is the scope's all the same.
    pub lens_shade: Option<([f32; 3], f32)>,
    /// How much that lens magnifies while another sight of the same optic is the one in use.
    pub lens_zoom: Option<f32>,
    /// A sight's window is clear glass; a scope's is dark until its picture shows.
    pub clear: bool,
    /// Optical post-processing parameters parsed from `AttachmentDisplay::scope_lens`.
    pub lens_params: super::pip_scope::ScopeLensParams,
    /// Pre-extracted `division` reticle mesh + RGBA texture for GPU PiP overlay in `hand_drawn`.
    pub reticle_data: Option<Arc<super::pip_scope::ReticleData>>,
    /// Missing for attachments without a model or texture (and for magazines, which the gun draws).
    pub model: Option<(Arc<BakedGeoModel>, String)>,
    /// Active `views` index from attachment display (1 -> `scope_view`, 2 -> `scope_view_2`, ...).
    pub scope_view_index: u8,
    /// Optional gun adapter bone name required by this attachment (TaCZ `adapterToRender`).
    pub adapter: Option<String>,
    /// How far from the slot what stands in it puts it, in blocks.
    pub offset: [f32; 3],
    /// That riser, and what a variant adds.
    pub extras: Vec<Extra>,
}

/// Aim position and rotation through a mounted scope: its active `scope_view[_N]` seen from the gun's `scope_pos`.
pub fn scope_view(gun: &BakedGeoModel, mounted: &[Mounted]) -> Option<([f32; 3], [f32; 3])> {
    let scope_m = mounted.iter().find(|m| m.kind == AttachmentType::Scope)?;
    let (scope, _) = scope_m.model.as_ref()?;
    let scope_bone = gun
        .bones
        .iter()
        .find(|b| b.name.eq_ignore_ascii_case("scope_pos"))?;
    let at = to_horizon_pos(scope_bone.pivot);
    let wanted = if scope_m.scope_view_index <= 1 {
        "scope_view".to_owned()
    } else {
        format!("scope_view_{}", scope_m.scope_view_index)
    };
    let (view_pos, view_rot) = scope
        .scope_views
        .iter()
        .find(|(n, _)| n == &wanted)
        .or_else(|| scope.scope_views.iter().find(|(n, _)| n == "scope_view"))
        .or_else(|| scope.scope_views.first())
        .map(|(_, v)| *v)?;
    // Apply `scope_pos` bind rotation (intrinsic Z->Y->X matching BedrockPart) to the scope's
    // local `scope_view` offset & rotation (`FirstPersonRenderGunEvent.getPositioningNodeInverse`).
    let mut local: [f32; 3] = std::array::from_fn(|i| view_pos[i] + scope_m.offset[i]);
    let [bx, by, bz] = scope_bone.bind_rotation;
    let rot_z = |v: [f32; 3], deg: f32| {
        let (s, c) = deg.to_radians().sin_cos();
        [v[0] * c - v[1] * s, v[0] * s + v[1] * c, v[2]]
    };
    let rot_y = |v: [f32; 3], deg: f32| {
        let (s, c) = deg.to_radians().sin_cos();
        [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
    };
    let rot_x = |v: [f32; 3], deg: f32| {
        let (s, c) = deg.to_radians().sin_cos();
        [v[0], v[1] * c - v[2] * s, v[1] * s + v[2] * c]
    };
    if bx.abs() > 1e-4 {
        local = rot_x(local, -bx);
    }
    if by.abs() > 1e-4 {
        local = rot_y(local, -by);
    }
    if bz.abs() > 1e-4 {
        local = rot_z(local, bz);
    }
    Some((
        [at[0] + local[0], at[1] + local[1], at[2] + local[2]],
        [view_rot[0] + bx, view_rot[1] + by, view_rot[2] + bz],
    ))
}

fn display_of<'a>(
    cr: &'a ClientRenderState,
    store: &GunPackStore,
    id: &crate::gunpack::ResourceId,
) -> Option<&'a super::display_data::AttachmentDisplay> {
    let index = store.attachments_index.get(id)?;
    cr.assets.attachment_displays.get(&index.display)
}

fn sprite_id(texture: &crate::gunpack::ResourceId) -> String {
    super::world_atlas::attachment_skin(texture)
}

/// What to draw on `item`. Models are baked once and cached; textures come from [`upload`].
pub fn mounted_on(cr: &mut ClientRenderState, store: &GunPackStore, item: &GunItemState) -> Vec<Mounted> {
    let mut out = Vec::new();
    let gun = store.get_gun_data(&item.gun_id);
    for (kind, stack) in item.seen_attachments(gun) {
        let stack = &stack;
        let level = if kind == AttachmentType::ExtendedMag {
            gun.map_or(0, |g| crate::gun_fsm::reload_bolt::mag_extend_level(g, item, Some(store)) as u8)
        } else {
            0
        };
        let look = variant(cr, store, stack).cloned();
        // A variant that takes the attachment's place has its views too.
        let instead = look.as_ref().filter(|v| !v.overlays() && v.model.is_some() && v.texture.is_some());
        let parts = display_of(cr, store, &stack.attachment_id)
            .map(|d| instead.unwrap_or(d))
            .and_then(|d| {
                let model = d.model.clone()?;
                // Use the display's `scope` flag directly (no filename heuristic); reflex sights
                // without a `LENS_SHADE` quad still resolve `lens_shade = None` cleanly.
                let glass = d.scope;
                let view = d.views.get(stack.zoom_number as usize % d.views.len().max(1));
                Some((model, d.texture.clone()?, view.copied(), glass))
            });
        let aim_fov = display_of(cr, store, &stack.attachment_id)
            .filter(|_| kind == AttachmentType::Scope)
            .map(|d| {
                let d = instead.unwrap_or(d);
                let at = stack.zoom_number as usize % d.views_fov.len().max(1);
                d.views_fov.get(at).copied().or(d.fov).unwrap_or(70.0)
            });
        let model = parts.as_ref().and_then(|(model, texture, view, scope)| {
            let sprite = sprite_id(texture);
            if !cr.uploaded_hud_textures.contains(&sprite) {
                return None;
            }
            cr.get_or_bake_attachment(model, view.unwrap_or(1), *scope).map(|m| (m, sprite))
        });
        let lens_params = display_of(cr, store, &stack.attachment_id)
            .and_then(|d| d.scope_lens.as_ref())
            .map(super::pip_scope::ScopeLensParams::from_config)
            .unwrap_or_default();
        let scope_view_index = parts
            .as_ref()
            .and_then(|(_, _, view, _)| *view)
            .unwrap_or(1)
            .max(1);
        let lens_shade = if kind == AttachmentType::Scope {
            model
                .as_ref()
                .and_then(|(m, _)| super::pip_scope::find_active_lens_shade_for_view(m, scope_view_index))
        } else {
            None
        };
        // A combined optic's scope keeps its picture while the small sight on it is used.
        let other = (kind == AttachmentType::Scope && lens_shade.is_none())
            .then(|| {
                let d = display_of(cr, store, &stack.attachment_id)?;
                let d = instead.unwrap_or(d);
                let lens = d.views.iter().zip(&d.zoom).find(|(v, _)| (**v).max(1) != scope_view_index);
                let ((view, zoom), model) = (lens.filter(|_| d.scope)?, d.model.clone()?);
                let (view, zoom) = ((*view).max(1), *zoom);
                let whole = cr.get_or_bake_attachment(&model, view, true)?;
                let shade = super::pip_scope::find_active_lens_shade_for_view(&whole, view)?;
                Some((whole, shade, zoom))
            })
            .flatten();
        let lens_zoom = other.as_ref().map(|o| o.2);
        let lens_shade = lens_shade.or(other.as_ref().map(|o| o.1));
        let looked_through = other.map(|o| o.0).or_else(|| model.as_ref().map(|m| m.0.clone()));
        let reticle_data = if let (Some(m), Some((mid, half)), Some((_, tex_id, _, _))) =
            (&looked_through, lens_shade, &parts)
        {
            let quads = super::pip_scope::extract_lens_reticle(m, mid, half);
            if quads.is_empty() {
                None
            } else {
                let entry = if let Some(cached) = cr.reticle_textures.get(tex_id) {
                    Some(cached.clone())
                } else if let Some(tex) = cr.assets.get_texture(tex_id).cloned() {
                    let id = cr.next_reticle_tex_id;
                    cr.next_reticle_tex_id += 1;
                    let tup = (id, tex.width, tex.height, Arc::new(tex.rgba));
                    cr.reticle_textures.insert(tex_id.clone(), tup.clone());
                    Some(tup)
                } else {
                    None
                };
                entry.map(|(rid, w, h, rgba)| {
                    Arc::new(super::pip_scope::ReticleData {
                        tex_id: rid,
                        tex_w: w,
                        tex_h: h,
                        tex_rgba: rgba,
                        quads,
                    })
                })
            }
        } else {
            None
        };
        let beam = display_of(cr, store, &stack.attachment_id).and_then(|d| d.laser.as_ref()).map(|l| {
            // Support both `"#RRGGBB"` (`LaserConfig.java:31`) and `"0xRRGGBB"`, keeping length in blocks.
            let hex = l
                .default_color
                .trim()
                .trim_start_matches('#')
                .trim_start_matches("0x")
                .trim_start_matches("0X");
            let own = u32::from_str_radix(hex, 16).unwrap_or(0xFF0000);
            let len = if l.length > 0.0 { l.length } else { 25.0 };
            (stack.laser_color.map_or(own, |c| c & 0xFF_FFFF), len)
        });
        let hip_drop = display_of(cr, store, &stack.attachment_id)
            .filter(|_| kind == AttachmentType::Scope)
            .map_or(0.0, |d| d.idle_scope_height_adjust / 16.0);
        let (flash_out, shows_muzzle) = display_of(cr, store, &stack.attachment_id)
            .filter(|_| kind == AttachmentType::Muzzle)
            .map_or((0.0, false), |d| (d.muzzle_flash_offset / 16.0, d.show_muzzle));
        let thermal = lens_params.is_thermal();
        let adapter = display_of(cr, store, &stack.attachment_id).and_then(|d| d.adapter.clone());
        let mut offset = [0.0; 3];
        let mut extras = Vec::new();
        let under = riser(cr, store, item, kind, &stack.attachment_id).cloned();
        for more in under.iter().chain(look.as_ref().filter(|v| v.overlays())) {
            let sprite = more.texture.as_ref().map(sprite_id);
            if let (Some(model), Some(sprite)) = (&more.model, sprite)
                && cr.uploaded_hud_textures.contains(&sprite)
                && let Some(model) = cr.get_or_bake_attachment(model, 1, false)
            {
                extras.push((model, sprite, offset));
            }
            let by = to_horizon_pos(more.mount_offset);
            offset = std::array::from_fn(|i| offset[i] + by[i]);
        }
        out.push(Mounted {
            kind,
            level,
            beam,
            aim_fov,
            hip_drop,
            flash_out,
            shows_muzzle,
            show_mount: display_of(cr, store, &stack.attachment_id).is_none_or(|d| d.show_mount),
            thermal,
            lens_shade,
            lens_zoom,
            clear: parts.as_ref().is_some_and(|p| !p.3),
            lens_params,
            reticle_data,
            model,
            scope_view_index,
            adapter,
            offset,
            extras,
        });
    }
    out
}

/// Notes which of the held gun's attachment skins the atlas holds (client tick).
pub fn upload(host: &dyn ClientHost, cr: &mut ClientRenderState, store: &GunPackStore, item: &GunItemState) {
    for (kind, stack) in &item.seen_attachments(store.get_gun_data(&item.gun_id)) {
        let all = [
            display_of(cr, store, &stack.attachment_id),
            variant(cr, store, stack),
            riser(cr, store, item, *kind, &stack.attachment_id),
        ];
        let sprites: Vec<_> = all.iter().flatten().filter_map(|d| d.texture.as_ref().map(sprite_id)).collect();
        for sprite in sprites {
            if !cr.uploaded_hud_textures.contains(&sprite) && super::world_atlas::stitched(host, &sprite) {
                cr.uploaded_hud_textures.insert(sprite);
                cr.uploaded_textures_gen = cr.uploaded_textures_gen.wrapping_add(1);
                cr.cached_mounted_key = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sight on a riser: the riser is drawn in the slot, and the sight as far above as it says.
    #[test]
    fn a_riser_is_drawn_and_lifts_its_sight() {
        let (Some(store), Some(dir)) =
            (crate::gunpack::store::real_packs(), std::env::var_os("TACZ_PACK_DIR"))
        else {
            return;
        };
        let mut cr = ClientRenderState::default();
        cr.assets.load_from_dir(std::path::Path::new(&dir));
        for d in cr.assets.attachment_displays.values().chain(cr.assets.slot_adapter_displays.values()) {
            cr.uploaded_hud_textures.extend(d.texture.as_ref().map(sprite_id));
        }
        let mut seen = 0;
        for gun in store.guns_index.keys() {
            let risers = crate::gunpack::adapters::adapters_for(store, gun, AttachmentType::Scope);
            for (riser, index) in risers {
                let Some(sight) = store.attachments_index.keys().find(|a| {
                    store.attachments_index[*a].attachment_type == AttachmentType::Scope && index.allows(store, a)
                }) else {
                    continue;
                };
                let mut item = GunItemState::new_for_gun(gun.clone(), store.get_gun_data(gun).unwrap());
                item.slot_adapters.insert(AttachmentType::Scope, riser.clone());
                item.attachments.insert(AttachmentType::Scope, AttachmentStack::new(sight.clone()));
                let mounted = mounted_on(&mut cr, store, &item);
                let scope = mounted.iter().find(|m| m.kind == AttachmentType::Scope).unwrap();
                assert_eq!(scope.extras.len(), 1, "{gun} {riser}");
                assert!(scope.model.is_some() && scope.offset[1] > 0.0, "{gun} {riser}");
                seen += 1;
            }
        }
        assert!(seen > 10, "{seen}");
    }
    #[test]
    fn scope_view_applies_scope_pos_bind_rotation() {
        let gun = BakedGeoModel {
            identifier: "test:gun".to_owned(),
            bones: vec![super::super::bedrock_geo::BakedBone {
                name: "scope_pos".to_owned(),
                parent_idx: None,
                children: vec![],
                pivot: [0.0, 16.0, 0.0],
                bind_rotation: [0.0, 0.0, 90.0],
                faces: vec![],
                part: None,
                part_aim: None,
                bounds: Some(([0.0; 3], [0.0; 3])),
            }],
            root_bones: vec![0],
            idle_view: None,
            iron_view: None,
            refit_views: vec![],
            scope_views: vec![],
            thirdperson_hand: None,
            ground: None,
            magazine_bone_idx: None,
            center: Some([0.0; 3]),
        };
        let scope = Arc::new(BakedGeoModel {
            identifier: "test:scope".to_owned(),
            bones: vec![],
            root_bones: vec![],
            idle_view: None,
            iron_view: None,
            refit_views: vec![],
            scope_views: vec![("scope_view".to_owned(), ([0.0, 1.0, 0.0], [1.0, 2.0, 3.0]))],
            thirdperson_hand: None,
            ground: None,
            magazine_bone_idx: None,
            center: Some([0.0; 3]),
        });
        let mounted = vec![Mounted {
            model: Some((scope, "tacz:test".to_owned())),
            ..Mounted::bare(AttachmentType::Scope)
        }];
        let (pos, rot) = scope_view(&gun, &mounted).expect("scope_view");
        // Rotating [0, 1, 0] around +Z by 90 deg produces [-1, 0, 0].
        assert!((pos[0] - (-1.0)).abs() < 1e-4, "pos={pos:?}");
        assert!((pos[1] - 1.0).abs() < 1e-4, "pos={pos:?}");
        assert!((rot[2] - 93.0).abs() < 1e-4, "rot={rot:?}");
    }
}
