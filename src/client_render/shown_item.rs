//! Guns, ammunition and attachments in frames, and the latter two in hands. Their items have empty pictures, as
//! TaCZ draws them itself. Here the game is told what they are made of (`SpecialModelRenderer`) and places them
//! as it does its own items: in a frame as that is turned, in either hand, in the hands of others.
//!
//! The item definitions that ask for it are in a pack of this mod's own, `assets/tacz/shown_items`, laid over
//! the ones that came with the port.

use std::sync::Arc;

use mod_api::{
    BlockEntityDrawContext, ClientHost, ItemModelTransform, ItemStack, ModelPart, SpecialModelPart,
    SpecialModelQuad, SpecialModelRenderer, Tag,
};

use super::ClientRenderState;
use super::dropped_item::{Lying, Place, body};
use crate::gunpack::store::GunPackStore;
use crate::runtime::TaczRuntime;

/// The type of the special models, and where the pack is.
pub const KIND: &str = "tacz:shown";
pub const PACK: &str = "tacz:assets/tacz/shown_items";

/// Takes down what is drawn on it, about the middle of an item's cube.
struct Recorder {
    /// Rows of the pose.
    at: Vec<[[f32; 4]; 3]>,
    quads: Vec<SpecialModelQuad>,
}
impl Recorder {
    fn new() -> Self {
        Self {
            at: vec![[[1.0, 0.0, 0.0, 0.5], [0.0, 1.0, 0.0, 0.5], [0.0, 0.0, 1.0, 0.5]]],
            quads: Vec::new(),
        }
    }
    fn now(&self) -> [[f32; 4]; 3] {
        *self.at.last().expect("as many pushes as pops")
    }
    fn apply(&self, v: [f32; 3]) -> [f32; 3] {
        self.now().map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2] + r[3])
    }
    fn then(&mut self, o: [[f32; 4]; 3]) {
        let m = self.now();
        let next = m.map(|r| {
            std::array::from_fn(|c| {
                let moved = if c == 3 { r[3] } else { 0.0 };
                r[0] * o[0][c] + r[1] * o[1][c] + r[2] * o[2][c] + moved
            })
        });
        *self.at.last_mut().expect("as many pushes as pops") = next;
    }
    fn face(&mut self, positions: [[f32; 3]; 4], uv: [[f32; 2]; 4], sprite: &str) {
        self.quads.push(SpecialModelQuad::new(positions.map(|p| self.apply(p)), uv, sprite));
    }
}
impl BlockEntityDrawContext for Recorder {
    fn push(&mut self) {
        self.at.push(self.now());
    }
    fn pop(&mut self) {
        self.at.pop();
    }
    fn translate(&mut self, [x, y, z]: [f32; 3]) {
        self.then([[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]]);
    }
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        let long = axis.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        let [x, y, z] = axis.map(|v| v / long);
        let (s, c) = degrees.to_radians().sin_cos();
        let t = 1.0 - c;
        let turn = [
            [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
            [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
            [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
        ];
        self.then(std::array::from_fn(|r| {
            let [a, b, d] = turn[r];
            [a, b, d, pivot[r] - a * pivot[0] - b * pivot[1] - d * pivot[2]]
        }));
    }
    fn scale(&mut self, [x, y, z]: [f32; 3]) {
        self.then([[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, z, 0.0]]);
    }
    fn light(&self) -> u32 {
        0
    }
    fn set_light(&mut self, _: u32) {}
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], _: u32) -> bool {
        let [u0, v0, u1, v1] = uv.map(|v| v / 16.0);
        self.face(corners, [[u0, v0], [u0, v1], [u1, v1], [u1, v0]], sprite);
        true
    }
    fn model_part(&mut self, part: &ModelPart, sprite: &str, _: u32) -> bool {
        for p in &part.polygons {
            let v = &p.vertices;
            let at: [[f32; 3]; 4] = std::array::from_fn(|i| v[i].pos.map(|c| c / 16.0));
            let uv: [[f32; 2]; 4] = std::array::from_fn(|i| [v[i].u, v[i].v]);
            // An item's faces are only seen from where their corners go round against the clock.
            let side = |i: usize, k: usize| -> [f32; 3] { std::array::from_fn(|a| at[i][a] - at[k][a]) };
            let (a, b) = (side(2, 0), side(3, 1));
            let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            if n.iter().zip(p.normal).map(|(n, m)| n * m).sum::<f32>() < 0.0 {
                self.face([at[3], at[2], at[1], at[0]], [uv[3], uv[2], uv[1], uv[0]], sprite);
            } else {
                self.face(at, uv, sprite);
            }
        }
        true
    }
}

/// How the game is to hold it there, by TaCZ's `models/item`, in place of what it does with flat items.
fn held(what: &Lying, place: Place) -> ItemModelTransform {
    let texels = |v: [f32; 3]| v.map(|t| t / 16.0);
    match (what, place) {
        (Lying::Ammo(_), Place::First) => ItemModelTransform::new([0.0; 3], [0.0; 3], [0.5; 3]),
        (Lying::Attachment(_), Place::First) => {
            ItemModelTransform::new([0.0, -90.0, 25.0], texels([1.13, 3.2, 1.13]), [0.68; 3])
        }
        (Lying::Attachment(_), Place::Hand) => ItemModelTransform::new([0.0; 3], texels([0.0, 1.0, 1.0]), [0.55; 3]),
        (Lying::Attachment(_), Place::Fixed) => ItemModelTransform::new([0.0, 180.0, 0.0], [0.0; 3], [1.0; 3]),
        _ => ItemModelTransform::IDENTITY,
    }
}

/// What it is made of there. Nothing when its pack isn't here.
fn parts(
    host: Option<&dyn ClientHost>,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    what: &Lying,
    place: Place,
) -> Vec<SpecialModelPart> {
    let mut on = Recorder::new();
    // Its attachments are kept under a number no entity has.
    if !body(&mut on, host, cr, store, what, place, (u32::MAX, 0.0)) || on.quads.is_empty() {
        return Vec::new();
    }
    vec![SpecialModelPart::from_quads(on.quads).with_item_transform(held(what, place))]
}

/// The place a model of the pack is for.
fn place_of(config: &Tag) -> Option<Place> {
    let Tag::Compound(config) = config else { return None };
    let Tag::String(place) = config.get(&"place".into())? else { return None };
    match &*place.to_string_lossy() {
        "fixed" => Some(Place::Fixed),
        "hand" => Some(Place::Hand),
        "first" => Some(Place::First),
        _ => None,
    }
}

pub struct ShownItem {
    pub runtime: Arc<TaczRuntime>,
}
impl SpecialModelRenderer for ShownItem {
    fn extract(&self, host: &dyn ClientHost, stack: &ItemStack, config: &Tag) -> Result<Vec<SpecialModelPart>, String> {
        let Some(place) = place_of(config) else { return Ok(Vec::new()) };
        let store = self.runtime.store.load_full();
        let Some(what) = Lying::of(&self.runtime, &store, stack) else { return Ok(Vec::new()) };
        let Ok(mut cr) = self.runtime.client_render.lock() else { return Ok(Vec::new()) };
        if !cr.assets.loaded {
            cr.ensure_assets_loaded(&host.instance_dir().join("tacz"));
        }
        Ok(parts(Some(host), &mut cr, &store, &what, place))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_render::picture::{Canvas, sheet};
    use crate::gun_fsm::item_state::{AttachmentStack, GunItemState};
    use crate::gunpack::ResourceId;

    /// The pack asks for each kind of item where, and only where, this draws it, and is found where it is said
    /// to be.
    #[test]
    fn the_pack_asks_for_what_is_drawn() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(PACK.split_once(':').unwrap().1);
        assert!(root.join("pack.mcmeta").is_file());
        for (item, places) in [("modern_kinetic_gun", 1), ("ammo", 3), ("attachment", 3)] {
            let text = std::fs::read_to_string(root.join(format!("assets/tacz/items/{item}.json"))).unwrap();
            let all: serde_json::Value = serde_json::from_str(&text).unwrap();
            let cases = all["model"]["cases"].as_array().unwrap();
            assert_eq!(cases.len(), places, "{item}");
            for case in cases {
                assert_eq!(case["model"]["model"]["type"], KIND);
                let place = case["model"]["model"]["place"].as_str().unwrap();
                let mut config = mod_api::Compound::new();
                config.insert("place".into(), Tag::String(place.into()));
                assert!(place_of(&Tag::Compound(config)).is_some(), "{place}");
            }
            // A screen has its picture from elsewhere.
            assert_eq!(all["model"]["fallback"]["model"], format!("tacz:item/{item}"));
        }
    }

    /// Everything of the pack shows in a frame, in one's hand and in somebody's, where such things are.
    #[test]
    fn everything_shows_in_frames_and_hands() {
        let (Some(store), Some(dir)) = (crate::gunpack::store::real_packs(), std::env::var_os("TACZ_PACK_DIR")) else {
            return;
        };
        let mut cr = ClientRenderState::default();
        cr.assets.load_from_dir(std::path::Path::new(&dir));
        let sorted = |mut ids: Vec<ResourceId>| {
            ids.sort();
            ids
        };
        let attachments = sorted(store.attachments_index.keys().cloned().collect());
        let guns = sorted(store.guns_index.keys().cloned().collect());
        let mut all: Vec<(String, Lying)> = attachments
            .into_iter()
            .map(|id| (id.to_string(), Lying::Attachment(AttachmentStack::new(id))))
            .chain(sorted(store.ammo_index.keys().cloned().collect()).into_iter().map(|id| (id.to_string(), Lying::Ammo(id))))
            .collect();
        for id in guns {
            let Some(data) = store.get_gun_data(&id) else { continue };
            all.push((id.to_string(), Lying::Gun(Box::new(GunItemState::new_for_gun(id, data)))));
        }
        let (mut shots, mut bad, mut most) = (Vec::new(), Vec::new(), 0);
        for (name, what) in &all {
            // What the game would have of its textures.
            let index = |id: &ResourceId| &store.attachments_index[id].display;
            let (texture, slot) = match what {
                Lying::Gun(g) => (cr.assets.resolve_gun_display(store, &g.gun_id).and_then(|d| d.texture.clone()), None),
                Lying::Ammo(id) => {
                    let d = &cr.assets.ammo_displays[&store.ammo_index[id].display];
                    (d.texture.clone(), d.slot.clone())
                }
                Lying::Attachment(a) => {
                    let d = &cr.assets.attachment_displays[index(&a.attachment_id)];
                    (d.texture.clone(), d.slot.clone())
                }
            };
            let mut skins = std::collections::HashMap::new();
            use super::super::world_atlas::{ammo_skin, attachment_skin, gun_skin};
            if let Some(t) = &texture
                && let Some(picture) = cr.assets.get_texture(t).cloned()
            {
                for sprite in [ammo_skin(t), attachment_skin(t), gun_skin(t)] {
                    skins.insert(sprite, picture.clone());
                }
            }
            if let Some(t) = &slot
                && let Some(picture) = cr.assets.get_texture(t).cloned()
            {
                let sprite = super::super::slot_icon::dynamic_slot_sprite_id(t);
                cr.hud_texture_dims.insert(sprite.clone(), (picture.width, picture.height));
                skins.insert(sprite, picture);
            }
            for place in [Place::Fixed, Place::First, Place::Hand] {
                if matches!(what, Lying::Gun(_)) && place != Place::Fixed {
                    continue;
                }
                let made = parts(None, &mut cr, store, what, place);
                let [part] = &made[..] else {
                    bad.push(format!("{name} {place:?}: nothing"));
                    continue;
                };
                let (quads, t) = (part.quads.as_ref().unwrap(), part.item_transform.unwrap());
                most = most.max(quads.len());
                // As the game places an item: its display transform about the middle of its cube.
                let mut c = Canvas::new([171, 96], 70.0);
                c.textures = skins.clone();
                let blank = c.rgb.clone();
                match place {
                    Place::First => c.translate([0.56, -0.52, -0.72]),
                    // Before a frame, half a block of which an item fills.
                    _ => {
                        c.translate([0.0, 0.0, -1.0]);
                        c.scale([0.5; 3]);
                    }
                }
                c.translate(t.translation);
                for (axis, turn) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].into_iter().zip(t.rotation) {
                    c.rotate_about(axis, turn, [0.0; 3]);
                }
                c.scale(t.scale);
                c.translate([-0.5; 3]);
                for q in quads {
                    c.textured(q.positions, q.uv, &q.sprite);
                }
                let seen = c.rgb.iter().zip(&blank).filter(|(a, b)| a != b).count();
                // A muzzle device is a few pixels of so small a picture.
                if seen == 0 || !c.missing.is_empty() {
                    bad.push(format!("{name} {place:?}: {seen} {:?}", c.missing.first()));
                }
                if place != Place::Hand {
                    shots.push(c);
                }
            }
        }
        if let Ok(to) = std::env::var("TACZ_PICTURES") {
            sheet(&std::path::Path::new(&to).join("shown.png"), &shots, 12);
        }
        assert!(shots.len() > 250 && bad.is_empty() && most < 16_384, "{} {most} {bad:?}", shots.len());
    }
}
