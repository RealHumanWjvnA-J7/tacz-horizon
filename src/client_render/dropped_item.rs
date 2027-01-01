//! Guns, ammunition and attachments on the floor, and what `shown_item` shows of them elsewhere. Their items have empty pictures, as TaCZ draws them
//! itself (`GunItemRendererWrapper`, `AmmoItemRenderer`, `AttachmentItemRenderer`, all for `GROUND`);
//! every other item stays the game's own to draw.

use std::f32::consts::TAU;

use mod_api::{BlockEntityDrawContext, ClientHost, ItemRenderState, ItemStack};

use super::ClientRenderState;
use super::bedrock_geo::BakedGeoModel;
use super::parts::Seen;
use super::third_person::{draw_tp_attachment, hang_by};
use crate::gun_fsm::item_state::{
    AttachmentStack, GunItemState, read_ammo_id_from_stack, read_attachment_from_stack,
};
use crate::gunpack::ResourceId;
use crate::gunpack::store::GunPackStore;
use crate::runtime::TaczRuntime;

/// What of this mod lies there.
pub enum Lying {
    Gun(Box<GunItemState>),
    Ammo(ResourceId),
    Attachment(AttachmentStack),
}
impl Lying {
    /// None for what the game draws.
    pub fn of(runtime: &TaczRuntime, store: &GunPackStore, stack: &ItemStack) -> Option<Self> {
        let is = |key: &std::sync::OnceLock<mod_api::ItemKey>| key.get() == Some(&stack.item());
        if is(&runtime.gun_key) {
            // One that was never held may only have its name.
            let fresh = || {
                let id = GunItemState::read_requested_gun_id(stack)?;
                let data = store.get_gun_data(&id)?;
                Some(GunItemState::new_for_gun(id, data))
            };
            return GunItemState::read_from_stack(stack).or_else(fresh).map(|s| Self::Gun(Box::new(s)));
        }
        if is(&runtime.ammo_key) {
            return read_ammo_id_from_stack(stack).map(Self::Ammo);
        }
        is(&runtime.attachment_key).then(|| read_attachment_from_stack(stack).map(Self::Attachment))?
    }
}

/// How many of a stack are shown, as of the game's own items (`ItemClusterRenderState`).
fn shown_of(count: u32) -> usize {
    match count {
        0..=1 => 1,
        2..=16 => 2,
        17..=32 => 3,
        33..=48 => 4,
        _ => 5,
    }
}
/// Where each of them is from the first.
const HEAP: [[f32; 3]; 5] =
    [[0.0; 3], [0.11, 0.02, 0.09], [-0.1, 0.05, 0.07], [0.06, 0.09, -0.11], [-0.08, 0.0, -0.09]];

/// Draws it at the feet of the entity `id`, bobbing and turning as the game's items do. `host` is asked
/// what the atlas holds. False when its pack isn't here.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    draw: &mut dyn BlockEntityDrawContext,
    host: Option<&dyn ClientHost>,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    what: &Lying,
    count: u32,
    (id, age, phase, far): (u32, f32, f32, f64),
) -> bool {
    draw.push();
    draw.translate([0.0, (age / 10.0 + phase).sin() * 0.1 + 0.1 + 0.25, 0.0]);
    draw.rotate_about([0.0, 1.0, 0.0], ((age / 20.0 + phase) % TAU).to_degrees(), [0.0; 3]);
    let did = match what {
        Lying::Ammo(_) => HEAP[..shown_of(count)].iter().all(|at| {
            draw.push();
            draw.translate(*at);
            let did = body(draw, host, cr, store, what, Place::Ground, (id, far));
            draw.pop();
            did
        }),
        _ => body(draw, host, cr, store, what, Place::Ground, (id, far)),
    };
    draw.pop();
    did
}

/// Where an item is shown (`ItemDisplayContext`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Ground,
    /// In a frame.
    Fixed,
    /// In somebody's hand.
    Hand,
    /// In one's own.
    First,
}
impl Place {
    /// The locator a model is held by there, and how big it is.
    fn of(self, scale: &super::display_data::TransformScaleData) -> (&'static str, [f32; 3]) {
        match self {
            Self::Ground => ("ground", scale.ground),
            Self::Fixed => ("fixed", scale.fixed),
            Self::Hand => ("thirdperson_hand", scale.thirdperson),
            Self::First => ("", [1.0; 3]),
        }
    }
}

/// Draws one of it about the point it is held by. `id` is whose its attachments are kept for, `far` how far
/// off it is. False when its pack isn't here.
pub fn body(
    draw: &mut dyn BlockEntityDrawContext,
    host: Option<&dyn ClientHost>,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    what: &Lying,
    place: Place,
    (id, far): (u32, f64),
) -> bool {
    match what {
        Lying::Gun(gun) => whole_gun(draw, host, cr, store, gun, place, (id, far)),
        Lying::Ammo(ammo) => {
            let index = store.ammo_index.get(ammo);
            let Some(d) = index.and_then(|i| cr.assets.ammo_displays.get(&i.display)).cloned() else { return false };
            let model = d.model.as_ref().and_then(|m| cr.get_or_bake_attachment(m, 1, false));
            let Some((model, texture)) = model.zip(d.texture.as_ref()) else {
                return picture(draw, cr, d.slot.as_ref());
            };
            let (locator, scale) = place.of(&d.transform.scale);
            let sprite = super::world_atlas::ammo_skin(texture);
            hang_by(draw, &model, locator, &sprite, scale, &Seen::outside(0, false, &[]));
            true
        }
        Lying::Attachment(on) => {
            let index = store.attachments_index.get(&on.attachment_id);
            let Some(d) = index.and_then(|i| cr.assets.attachment_displays.get(&i.display)).cloned() else { return false };
            let model = d.model.as_ref().and_then(|m| cr.get_or_bake_attachment(m, 1, false));
            let Some((model, texture)) = model.zip(d.texture.as_ref()) else {
                return picture(draw, cr, d.slot.as_ref());
            };
            let sprite = super::world_atlas::attachment_skin(texture);
            draw.push();
            if place == Place::Fixed {
                draw.rotate_about([0.0, 1.0, 0.0], 90.0, [0.0; 3]);
            }
            // Models are made around where they are mounted, some of them far from it.
            let mid = middle(&model);
            if place != Place::Fixed || mid.iter().any(|v| v.abs() > 0.5) {
                draw.translate(mid.map(|v| -v));
            }
            for &root in &model.root_bones {
                draw_tp_attachment(draw, &model, root, &sprite);
            }
            draw.pop();
            true
        }
    }
}

/// The middle of what is seen of an attachment.
fn middle(model: &BakedGeoModel) -> [f32; 3] {
    let seen = model.bones.iter().filter(|b| !super::reticle::is_division(&b.name));
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for c in seen.flat_map(|b| &b.faces).flat_map(|f| f.corners) {
        for i in 0..3 {
            (lo[i], hi[i]) = (lo[i].min(c[i]), hi[i].max(c[i]));
        }
    }
    if lo[0] > hi[0] { [0.0; 3] } else { std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5) }
}

fn whole_gun(
    draw: &mut dyn BlockEntityDrawContext,
    host: Option<&dyn ClientHost>,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    gun: &GunItemState,
    place: Place,
    (id, far): (u32, f64),
) -> bool {
    let found = match host {
        Some(host) => cr.gun_from_outside(host, store, &gun.gun_id, far),
        None => cr
            .resolve_remote_gun_sprite(store, &gun.gun_id)
            .and_then(|skin| Some((cr.get_or_bake_gun_model(store, &gun.gun_id)?.clone(), skin))),
    };
    let Some((model, sprite)) = found else { return false };
    let sizes = cr.assets.resolve_gun_display(store, &gun.gun_id).map(|d| d.transform.scale.clone());
    let (locator, scale) = place.of(&sizes.unwrap_or_default());
    if let Some(host) = host {
        super::mounted::upload(host, cr, store, gun);
    }
    let made = cr.uploaded_textures_gen;
    let known = cr.remote_mounted_cache.get(&id).is_some_and(|(k, _)| super::mounted_key_matches(k, gun, made));
    if !known {
        let mounted = super::mounted::mounted_on(cr, store, gun);
        if cr.remote_mounted_cache.len() > 256 {
            // Of entities long gone, mostly.
            cr.remote_mounted_cache.clear();
        }
        cr.remote_mounted_cache.insert(id, (super::make_mounted_key(gun, made), mounted));
    }
    let seen = Seen::outside(gun.ammo_count, gun.has_bullet_in_barrel, &cr.remote_mounted_cache[&id].1);
    hang_by(draw, &model, locator, &sprite, scale, &seen);
    true
}

/// What has no model lies there as its picture, seen from both sides.
fn picture(draw: &mut dyn BlockEntityDrawContext, cr: &ClientRenderState, slot: Option<&ResourceId>) -> bool {
    let Some((sprite, ..)) = slot.and_then(|s| super::slot_icon::resolve_slot_sprite(cr, s)) else { return false };
    let h = 0.25;
    let face = [[-h, h, 0.0], [-h, -h, 0.0], [h, -h, 0.0], [h, h, 0.0]];
    let back = [face[3], face[2], face[1], face[0]];
    let front = draw.quad(&sprite, face, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF);
    front && draw.quad(&sprite, back, [16.0, 0.0, 0.0, 16.0], 0xFF_FFFF)
}

/// An item on the floor is about to be drawn: true when it was this mod's, and is.
pub fn before(
    runtime: &TaczRuntime,
    host: &dyn ClientHost,
    (id, age): (u32, f32),
    item: &ItemRenderState,
    on: &mut dyn BlockEntityDrawContext,
) -> bool {
    let Some(stack) = &item.stack else { return false };
    let store = runtime.store.load_full();
    let Some(what) = Lying::of(runtime, &store, stack) else { return false };
    let far = crate::client_hooks::seen_from(host, id);
    let Ok(mut cr) = runtime.client_render.lock() else { return false };
    draw(on, Some(host), &mut cr, &store, &what, stack.count() as u32, (id, age, item.bob_offset, far))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_render::picture::{Canvas, sheet};

    /// Every gun, round and attachment of the pack shows where it lies, above the floor and about as big as
    /// the game's own items are.
    #[test]
    fn everything_dropped_is_seen() {
        let (Some(store), Some(dir)) = (crate::gunpack::store::real_packs(), std::env::var_os("TACZ_PACK_DIR")) else {
            return;
        };
        let mut cr = ClientRenderState::default();
        cr.assets.load_from_dir(std::path::Path::new(&dir));
        let mut all: Vec<(String, Lying)> = Vec::new();
        let mut ids: Vec<_> = store.attachments_index.keys().cloned().collect();
        ids.sort();
        all.extend(ids.into_iter().map(|id| (id.to_string(), Lying::Attachment(AttachmentStack::new(id)))));
        let mut ids: Vec<_> = store.ammo_index.keys().cloned().collect();
        ids.sort();
        all.extend(ids.into_iter().map(|id| (id.to_string(), Lying::Ammo(id))));
        let mut ids: Vec<_> = store.guns_index.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(data) = store.get_gun_data(&id) else { continue };
            all.push((id.to_string(), Lying::Gun(Box::new(GunItemState::new_for_gun(id, data)))));
        }
        let (mut shots, mut bad) = (Vec::new(), Vec::new());
        for (n, (name, what)) in all.iter().enumerate() {
            let mut c = Canvas::new([128, 96], 40.0);
            let skins: Vec<(String, &ResourceId)> = match what {
                Lying::Gun(g) => {
                    let d = cr.assets.resolve_gun_display(store, &g.gun_id);
                    d.and_then(|d| d.texture.as_ref()).map(|t| (super::super::world_atlas::gun_skin(t), t)).into_iter().collect()
                }
                Lying::Ammo(id) => {
                    let d = cr.assets.ammo_displays.get(&store.ammo_index[id].display);
                    d.and_then(|d| d.texture.as_ref()).map(|t| (super::super::world_atlas::ammo_skin(t), t)).into_iter().collect()
                }
                Lying::Attachment(a) => {
                    let d = cr.assets.attachment_displays.get(&store.attachments_index[&a.attachment_id].display);
                    d.and_then(|d| d.texture.as_ref()).map(|t| (super::super::world_atlas::attachment_skin(t), t)).into_iter().collect()
                }
            };
            let skins: Vec<_> = skins.into_iter().map(|(s, t)| (s, t.clone())).collect();
            for (sprite, texture) in skins {
                if let Some(t) = cr.assets.get_texture(&texture).cloned() {
                    c.textures.insert(sprite, t);
                }
            }
            // The picture of what has no model.
            if let Lying::Ammo(id) = what
                && let Some(slot) = cr.assets.ammo_displays.get(&store.ammo_index[id].display).and_then(|d| d.slot.clone())
                && let Some(t) = cr.assets.get_texture(&slot).cloned()
            {
                let sprite = super::super::slot_icon::dynamic_slot_sprite_id(&slot);
                cr.hud_texture_dims.insert(sprite.clone(), (t.width, t.height));
                c.textures.insert(sprite, t);
            }
            // As one sees what lies two blocks ahead.
            let blank = c.rgb.clone();
            c.rotate_about([1.0, 0.0, 0.0], 35.0, [0.0; 3]);
            c.translate([0.0, -1.6, -2.1]);
            let did = draw(&mut c, None, &mut cr, store, what, 20, (n as u32 + 1, 0.0, 0.7, 2.0));
            let seen = c.rgb.iter().zip(&blank).filter(|(a, b)| a != b).count();
            if matches!(what, Lying::Attachment(_)) && !did {
                // Those with neither a model nor, in this test, an atlas for their picture.
                let d = &cr.assets.attachment_displays[&store.attachments_index[&ResourceId::parse(name).unwrap()].display];
                assert!(d.model.is_none() && d.slot.is_some(), "{name}");
                continue;
            }
            if !did || seen < 12 || seen > 128 * 96 / 3 {
                bad.push(format!("{name}: {did} {seen}"));
            }
            shots.push(c);
        }
        if let Ok(to) = std::env::var("TACZ_PICTURES") {
            sheet(&std::path::Path::new(&to).join("floor.png"), &shots, 14);
        }
        assert!(shots.len() > 120 && bad.is_empty(), "{} {bad:?}", shots.len());
    }
}
