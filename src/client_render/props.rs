//! How the target, the statue, the target minecart, the pegboards and the display cases look, in the
//! world, in the hand and in the inventory (`TargetRenderer`, `StatueRenderer`, `GunPegboardRenderer`,
//! `GunDisplayCaseRenderer`, `TargetMinecartRenderer`, `GunPegboardHighlightEvent`).

use std::sync::Arc;

use mod_api::{
    BlockEntityClientTickEvent, BlockEntityClientTicksEvent, BlockEntityDrawContext, BlockEntityPart,
    BlockEntityRenderBoundingBoxEvent, BlockEntitySubmitEvent, BlockEntityUpdateTagEvent,
    BlockEntityViewDistanceEvent, BlockPart, ClientHost, Compound, CrosshairTarget, EntityRenderState, EntityRenderer,
    Identifier, ItemDecorationsEvent, ItemDisplayContext, ItemPart, ItemStack, PackType, ParticleOptions, WorldDepth,
    WorldDrawContext, WorldLine,
};

use super::ClientRenderState;
use super::bedrock_geo::{BakedBone, BakedGeoModel, bake_model, parse_bedrock_geo, to_horizon_pos};
use super::bench::{Bench, ICON, Quad, element_quads, icon, quads, upload};
use super::display_data::DecodedTexture;
use super::third_person::{draw_tp_attachment, hang};
use crate::display::{CASE, GLOW_PEGBOARD, PEGBOARD, Shown, Wall, dyed, facing_of, property, step};
use crate::gun_fsm::item_state::{GunItemState, read_ammo_id_from_stack, read_attachment_from_stack};
use crate::gunpack::store::GunPackStore;
use crate::props::{BLOCK_STATUE, BLOCK_TARGET};
use crate::runtime::TaczRuntime;

/// How far a model that faces north is turned for each of `FACINGS`.
const TURNS: [f32; 4] = [180.0, 90.0, 0.0, -90.0];
const FULL_LIGHT: u32 = 0x00F0_00F0;
/// The models, loaded once.
#[derive(Clone)]
pub struct PropsCache {
    target: Option<Arc<Bench>>,
    /// The part of the target that falls over, and what about.
    target_disc: Option<(Arc<Bench>, [f32; 3])>,
    /// The head of whoever it is named after, and the two of the minecart's.
    target_head: Option<Arc<Bench>>,
    cart_heads: Option<Arc<Bench>>,
    statue: Option<Arc<Bench>>,
    /// Plain and glowing, each straight and round a corner.
    boards: [[Option<Arc<Bench>>; 2]; 2],
    /// The case's back, its frame by piece, and its glass by what it joins.
    case_back: Option<Arc<Bench>>,
    case_frame: Vec<(&'static str, Arc<Bench>)>,
    case_item: Option<Arc<Bench>>,
    cart: Option<Arc<Bench>>,
}

fn read_resource(host: &dyn ClientHost, id: &str) -> Option<Vec<u8>> {
    let ident = Identifier::parse(id).ok()?;
    host.resource(PackType::ClientResources, &ident)
}

fn read_json_res(host: &dyn ClientHost, id: &str) -> Option<serde_json::Value> {
    let bytes = read_resource(host, id)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn read_png_res(host: &dyn ClientHost, id: &str) -> Option<DecodedTexture> {
    let bytes = read_resource(host, id)?;
    DecodedTexture::decode_png(&bytes).ok()
}

/// The bones of a model with something in them: those under `only`, if it is given, but none under
/// one of `skip`.
fn parts_of<'a>(model: &'a BakedGeoModel, skip: &[&str], only: Option<&str>) -> Vec<&'a BakedBone> {
    let under = |bone: &BakedBone, is: &dyn Fn(&str) -> bool| {
        let mut at = Some(bone);
        while let Some(b) = at {
            if is(&b.name) {
                return true;
            }
            at = b.parent_idx.map(|i| &model.bones[i]);
        }
        false
    };
    let wanted = |b: &&BakedBone| {
        !under(b, &|n| skip.contains(&n)) && only.is_none_or(|o| under(b, &|n| n.starts_with(o)))
    };
    model.bones.iter().filter(wanted).collect()
}

fn load_bedrock_prop(
    host: &mut dyn ClientHost,
    geo_res: &str,
    tex_res: &str,
    sprite_id: &str,
    icon_id: Option<&str>,
    yaw: f32,
    skip_bones: &[&str],
    only: Option<&str>,
) -> Option<(Arc<Bench>, [f32; 3])> {
    let bytes = read_resource(host, geo_res)?;
    let geo_text = std::str::from_utf8(&bytes).ok()?;
    let mut model = bake_model(&parse_bedrock_geo(geo_text).ok()?);
    super::reticle::flatten(&mut model);
    let q: Vec<Quad> = parts_of(&model, skip_bones, only)
        .into_iter()
        .flat_map(|b| {
            let glows = b.name.ends_with("_illuminated");
            b.faces
                .iter()
                .map(move |f| (f.corners, f.uv, glows, 0usize, 0xFFFFFF))
        })
        .collect();
    let tex = read_png_res(host, tex_res)?;
    if let Some(icon_sprite) = icon_id {
        let textures = [(tex.rgba.clone(), tex.width as usize, tex.height as usize)];
        let img = icon(&q, &textures, yaw);
        if !upload(host, icon_sprite, ICON as u32, ICON as u32, &img) {
            return None;
        }
    }
    Some((
        Arc::new(Bench {
            sprites: vec![super::world_atlas::sprite(sprite_id)],
            quads: q,
        }),
        model.bones.iter().find(|b| Some(b.name.as_str()) == only).map_or([0.0; 3], |b| to_horizon_pos(b.pivot)),
    ))
}

fn load_element_prop(
    host: &mut dyn ClientHost,
    model_res: &[&str],
    tex_res: &str,
    sprite_id: &str,
    icon_id: Option<&str>,
    yaw: f32,
) -> Option<Arc<Bench>> {
    let mut all_quads = Vec::new();
    let mut names = Vec::new();
    for res in model_res {
        let Some(model) = read_json_res(host, res) else {
            continue;
        };
        all_quads.extend(element_quads(&model, &mut names));
    }
    if all_quads.is_empty() {
        return None;
    }
    let tex = read_png_res(host, tex_res)?;
    if let Some(icon_sprite) = icon_id {
        let textures = [(tex.rgba.clone(), tex.width as usize, tex.height as usize)];
        let img = icon(&all_quads, &textures, yaw);
        if !upload(host, icon_sprite, ICON as u32, ICON as u32, &img) {
            return None;
        }
    }
    let sprites = vec![super::world_atlas::sprite(sprite_id); names.len().max(1)];
    Some(Arc::new(Bench {
        sprites,
        quads: all_quads,
    }))
}

fn sample_avg_rgb(tex: &DecodedTexture, uv: [f32; 4]) -> Option<u32> {
    let (tw, th) = (tex.width as f32, tex.height as f32);
    let x0 = ((uv[0].min(uv[2]) / 16.0 * tw).floor().max(0.0) as u32).min(tex.width.saturating_sub(1));
    let x1 = ((uv[0].max(uv[2]) / 16.0 * tw).ceil().max(0.0) as u32).clamp(x0 + 1, tex.width);
    let y0 = ((uv[1].min(uv[3]) / 16.0 * th).floor().max(0.0) as u32).min(tex.height.saturating_sub(1));
    let y1 = ((uv[1].max(uv[3]) / 16.0 * th).ceil().max(0.0) as u32).clamp(y0 + 1, tex.height);
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * tex.width + x) * 4) as usize;
            let a = *tex.rgba.get(idx + 3)?;
            if a < 64 {
                continue;
            }
            r += u64::from(*tex.rgba.get(idx)?);
            g += u64::from(*tex.rgba.get(idx + 1)?);
            b += u64::from(*tex.rgba.get(idx + 2)?);
            n += 1;
        }
    }
    if n == 0 {
        return None;
    }
    Some(0xFF00_0000 | (((r / n) as u32) << 16) | (((g / n) as u32) << 8) | ((b / n) as u32))
}

/// A face's own colour, as the light of the day falls on its side.
pub(crate) fn shaded_rgb(tex: &DecodedTexture, face: &super::bedrock_geo::BakedFace) -> Option<u32> {
    let rgb = sample_avg_rgb(tex, face.uv)?;
    let c = face.corners;
    let (a, b) = ([0, 1, 2].map(|i| c[1][i] - c[0][i]), [0, 1, 2].map(|i| c[2][i] - c[0][i]));
    let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let len = n.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
    let light = 0.75 + 0.25 * (n[1] / len);
    let dim = |shift: u32| ((((rgb >> shift) & 0xFF) as f32 * light) as u32) << shift;
    Some(dim(16) | dim(8) | dim(0))
}

/// The pieces of a case's frame where it isn't joined to another: its bars, or the corners they make.
fn frame(joined: [bool; 4]) -> Vec<&'static str> {
    let [left, right, up, down] = joined;
    let across: Vec<&str> = [(!up, "up"), (!down, "down")].iter().filter(|s| s.0).map(|s| s.1).collect();
    let upright: Vec<&str> = [(!left, "right"), (!right, "left")].iter().filter(|s| s.0).map(|s| s.1).collect();
    let name = |s: &str| FRAME.iter().copied().find(|f| *f == s);
    if upright.is_empty() || across.is_empty() {
        return across.iter().chain(&upright).filter_map(|s| name(&format!("edge_{s}"))).collect();
    }
    upright.iter().flat_map(|u| across.iter().map(move |a| format!("corner_{u}_{a}"))).filter_map(|s| name(&s)).collect()
}
const FRAME: [&str; 8] = [
    "edge_up",
    "edge_down",
    "edge_left",
    "edge_right",
    "corner_left_up",
    "corner_left_down",
    "corner_right_up",
    "corner_right_down",
];
/// The glass of a shut case: it reaches to where the case is joined. Left, right, up and down count
/// as 8, 4, 2 and 1; the numbers are where on the texture it is.
const GLASS: [[f32; 4]; 16] = [
    [7.125, 0.125, 8.875, 1.875],
    [0.5, 6.875, 2.25, 8.75],
    [2.25, 6.875, 4.0, 8.75],
    [0.0, 11.625, 1.75, 13.625],
    [0.0, 1.75, 1.875, 3.5],
    [9.5, 9.625, 11.5, 11.625],
    [13.375, 9.625, 15.375, 11.625],
    [1.625, 9.625, 3.625, 11.625],
    [0.0, 0.0, 1.875, 1.75],
    [7.5, 9.625, 9.5, 11.625],
    [11.375, 9.625, 13.375, 11.625],
    [0.0, 9.625, 2.0, 11.625],
    [2.0, 11.75, 4.0, 13.5],
    [3.5, 9.625, 5.5, 11.625],
    [5.5, 9.75, 7.5, 11.75],
    [2.125, 0.0, 4.125, 2.0],
];
fn glass(joined: [bool; 4]) -> ([[f32; 3]; 4], [f32; 4]) {
    let at = joined.iter().fold(0, |n, j| n * 2 + usize::from(*j));
    let [left, right, up, down] = joined;
    let side = |open: bool, near: f32, far: f32| if open { far } else { near } / 16.0;
    let (x0, x1) = (side(left, 1.0, 0.0) - 0.5, side(right, 15.0, 16.0) - 0.5);
    let (y0, y1) = (side(down, 1.0, 0.0), side(up, 15.0, 16.0));
    let z = 5.0 / 16.0 - 0.5;
    // As the north side of a block model's element.
    ([[x1, y1, z], [x1, y0, z], [x0, y0, z], [x0, y1, z]], GLASS[at])
}

/// Loads every model and draws the inventory's pictures, once.
pub fn prepare(host: &mut dyn ClientHost, cr: &mut ClientRenderState) {
    if cr.props.is_some() {
        return;
    }
    let target = ("tacz:models/bedrock/target.json", "tacz:textures/block/target.png", "tacz:prop/target");
    let _ = load_bedrock_prop(host, target.0, target.1, target.2, Some("tacz:prop/target_icon"), 195.0, &["head"], None);
    let skip = ["head", "target_upper"];
    let post = load_bedrock_prop(host, target.0, target.1, target.2, None, 0.0, &skip, None);
    let disc = load_bedrock_prop(host, target.0, target.1, target.2, None, 0.0, &["head"], Some("target_upper"));
    let head = load_bedrock_prop(host, target.0, target.1, target.2, None, 0.0, &[], Some("head"));
    let statue = load_bedrock_prop(
        host,
        "tacz:models/bedrock/statue.json",
        "tacz:textures/block/statue.png",
        "tacz:prop/statue",
        None,
        25.0,
        &[],
        None,
    );
    for name in ["statue", "target_minecart"] {
        if let Some(img) = read_png_res(host, &format!("tacz:textures/item/{name}.png")) {
            let _ = upload(host, &format!("tacz:prop/{name}_icon"), img.width, img.height, &img.rgba);
        }
    }
    let mut board = |model: &str, texture: &str, sprite: &str, picture: Option<&str>| {
        let model = format!("tacz:models/block/{model}.json");
        let texture = format!("tacz:textures/block/{texture}.png");
        load_element_prop(host, &[&model], &texture, &format!("tacz:prop/{sprite}"), picture, 215.0)
    };
    let boards = [
        [
            board("gun_pegboard", "pegboard", "pegboard", Some("tacz:prop/gun_pegboard_icon")),
            board("gun_pegboard_corner", "peg_board_cornor", "pegboard_corner", None),
        ],
        [
            board("glow_gun_pegboard", "glow_pegboard", "glow_pegboard", Some("tacz:prop/glow_gun_pegboard_icon")),
            board("glow_gun_pegboard_corner", "glow_pegboard_cornor", "glow_pegboard_corner", None),
        ],
    ];
    // To be dyed.
    board("gun_pegboard", "pegboard_grayscale", "pegboard", Some("tacz:prop/gun_pegboard_icon_gray"));
    board("glow_gun_pegboard", "glow_pegboard_grayscale", "glow_pegboard", Some("tacz:prop/glow_gun_pegboard_icon_gray"));
    let mut case = |model: &str, picture: Option<&str>| {
        let model = format!("tacz:models/block/display_case_{model}.json");
        load_element_prop(
            host,
            &[&model],
            "tacz:textures/block/display_case_all.png",
            "tacz:prop/display_case",
            picture,
            215.0,
        )
    };
    let case_back = case("back_panel", None);
    let case_item = case("item", Some("tacz:prop/gun_display_case_icon"));
    let case_frame = FRAME.iter().filter_map(|name| Some((*name, case(name, None)?))).collect();
    let cart = load_bedrock_prop(
        host,
        "tacz:models/bedrock/target_minecart.json",
        "tacz:textures/entity/target_minecart.png",
        "tacz:prop/target_minecart",
        None,
        0.0,
        &["head", "head2"],
        None,
    );
    let cart_heads = load_bedrock_prop(
        host,
        "tacz:models/bedrock/target_minecart.json",
        "tacz:textures/entity/target_minecart.png",
        "tacz:prop/target_minecart",
        None,
        0.0,
        &[],
        Some("head"),
    );
    cr.props = Some(PropsCache {
        target_head: head.map(|h| h.0),
        cart_heads: cart_heads.map(|h| h.0),
        target: post.map(|p| p.0),
        target_disc: disc,
        statue: statue.map(|s| s.0),
        boards,
        case_back,
        case_frame,
        case_item,
        cart: cart.map(|c| c.0),
    });
}

/// A model in another skin and colour.
fn tinted(draw: &mut dyn BlockEntityDrawContext, model: &Bench, sprite: &str, tint: u32) {
    for (corners, uv, ..) in &model.quads {
        let _ = draw.quad(sprite, *corners, *uv, tint);
    }
}

// ---- things on display

/// Draws a stack as it hangs in a frame, about its middle. False when it isn't all there yet.
fn hung(
    draw: &mut dyn BlockEntityDrawContext,
    host: &dyn ClientHost,
    runtime: &TaczRuntime,
    cr: &mut ClientRenderState,
    store: &GunPackStore,
    stack: &ItemStack,
) -> bool {
    let is = |key: &std::sync::OnceLock<mod_api::ItemKey>| key.get() == Some(&stack.item());
    if is(&runtime.gun_key) {
        let Some(item) = GunItemState::read_from_stack(stack) else { return true };
        // What hangs here is drawn once for near and far.
        let Some((model, sprite)) = cr.gun_from_outside(host, store, &item.gun_id, 1.0) else { return false };
        let scale = cr.assets.resolve_gun_display(store, &item.gun_id).map_or([1.2; 3], |d| d.transform.scale.fixed);
        super::mounted::upload(host, cr, store, &item);
        let mounted = super::mounted::mounted_on(cr, store, &item);
        let seen = super::parts::Seen::outside(item.ammo_count, item.has_bullet_in_barrel, &mounted);
        hang(draw, &model, &sprite, scale, &seen);
        return super::world_atlas::stitched(host, &sprite);
    }
    if is(&runtime.attachment_key) {
        let Some(what) = read_attachment_from_stack(stack) else { return true };
        let index = store.attachments_index.get(&what.attachment_id);
        let Some(display) = index.and_then(|i| cr.assets.attachment_displays.get(&i.display)).cloned() else {
            return true;
        };
        if let (Some(model), Some(texture)) = (&display.model, &display.texture)
            && let Some(model) = cr.get_or_bake_attachment(model, 1, false)
        {
            let sprite = super::world_atlas::attachment_skin(texture);
            draw.push();
            draw.rotate_about([0.0, 1.0, 0.0], 270.0, [0.0; 3]);
            for &root in &model.root_bones {
                draw_tp_attachment(draw, &model, root, &sprite);
            }
            draw.pop();
            return super::world_atlas::stitched(host, &sprite);
        }
        return flat(draw, cr, display.slot.as_ref());
    }
    if is(&runtime.ammo_key) {
        let index = read_ammo_id_from_stack(stack).and_then(|id| store.ammo_index.get(&id));
        let Some(display) = index.and_then(|i| cr.assets.ammo_displays.get(&i.display)).cloned() else { return true };
        if let (Some(model), Some(texture)) = (&display.model, &display.texture)
            && let Some(model) = cr.get_or_bake_attachment(model, 1, false)
        {
            let sprite = super::world_atlas::ammo_skin(texture);
            let seen = super::parts::Seen::outside(0, false, &[]);
            hang(draw, &model, &sprite, display.transform.scale.fixed, &seen);
            return super::world_atlas::stitched(host, &sprite);
        }
        return flat(draw, cr, display.slot.as_ref());
    }
    if is(&runtime.ammo_box_key) {
        let at = crate::ammo_box::BoxData::read(stack).picture();
        let Some(model) = cr.ammo_boxes.get(at).cloned().flatten() else { return false };
        // The models' own place in a frame.
        draw.push();
        draw.translate([0.0, 10.0 / 16.0, -4.0 / 16.0]);
        draw.rotate_about([0.0, 1.0, 0.0], 180.0, [0.0; 3]);
        draw.scale([2.0; 3]);
        draw.translate([0.0, -0.5, 0.0]);
        quads(draw, &model);
        draw.pop();
        return true;
    }
    draw.item(stack, ItemDisplayContext::Fixed, None, 0)
}
/// What has no model hangs there as its picture.
fn flat(draw: &mut dyn BlockEntityDrawContext, cr: &ClientRenderState, slot: Option<&crate::gunpack::ResourceId>) -> bool {
    let Some((sprite, ..)) = slot.and_then(|s| super::slot_icon::resolve_slot_sprite(cr, s)) else { return false };
    let h = 0.5;
    draw.quad(&sprite, [[h, h, 0.0], [h, -h, 0.0], [-h, -h, 0.0], [-h, h, 0.0]], [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF)
}

/// The skin of a player this client knows of, by name. Anyone else gets the plain one.
fn skin_of(host: &dyn ClientHost, name: &str) -> String {
    let session = host.client_session();
    let who = session
        .client_player_infos()
        .and_then(|all| all.into_iter().find(|p| p.player.name.eq_ignore_ascii_case(name)).map(|p| p.player.uuid));
    who.and_then(|who| session.client_player_skins()?.entries.into_iter().find(|s| s.uuid == who).map(|s| s.skin))
        .unwrap_or_else(|| PLAIN_SKIN.to_owned())
}
const PLAIN_SKIN: &str = "entity/player/wide/steve";
/// Draws heads in a skin. One the game can't draw here is the plain one.
fn heads(draw: &mut dyn BlockEntityDrawContext, model: &Bench, skin: &str) {
    for (corners, uv, ..) in &model.quads {
        if !draw.quad(skin, *corners, *uv, 0xFF_FFFF) {
            let _ = draw.quad(PLAIN_SKIN, *corners, *uv, 0xFF_FFFF);
        }
    }
}
/// Once a second: whose heads the target minecarts near carry.
pub fn look_at_carts(host: &dyn ClientHost, cr: &mut ClientRenderState) {
    cr.cart_skins.clear();
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let (Some(level), Some(at)) = (player.level(host), player.position(host)) else { return };
    let r = 64.0;
    for e in level.entities_in(host, at.map(|v| v - r), at.map(|v| v + r)).unwrap_or_default() {
        if e.kind(host).is_some_and(|k| k.id(host) == crate::props::ENTITY_TARGET_MINECART_ID)
            && let Ok(Some(name)) = e.custom_name(host)
            && let Ok(name) = host.text_string(&name)
        {
            cr.cart_skins.insert(e.id(), skin_of(host, &name));
        }
    }
}

/// The pegboards and the display case, with what is on them.
#[derive(Clone)]
pub struct WallRender {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl BlockPart for WallRender {}
#[mod_api::horizon_part]
impl BlockEntityPart for WallRender {
    fn block_entity_submit(&self, host: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        let Some(name) = host.block_state_string(event.state) else { return };
        let Some(wall) = Wall::parse(&name) else { return };
        let store = self.runtime.store.load_full();
        let Ok(mut cr) = self.runtime.client_render.lock() else { return };
        let Some(props) = cr.props.clone() else { return };
        let shown = Shown::read(&event.entity.nbt);
        let draw = &mut *event.draw;
        draw.push();
        draw.translate([0.5, 0.0, 0.5]);
        draw.rotate_about([0.0, 1.0, 0.0], TURNS[wall.facing], [0.0; 3]);
        let mut whole = true;
        if wall.case {
            whole &= draw_case(draw, &props, &name, wall.locked);
        } else if let Some(model) = &props.boards[usize::from(wall.glows)][usize::from(wall.corner.is_some())] {
            if wall.corner == Some((wall.facing + 1) % 4) {
                draw.rotate_about([0.0, 1.0, 0.0], -90.0, [0.0; 3]);
            }
            let dye = shown.colour.filter(|_| property(&name, "dyed") == Some("true"));
            let sprite = [
                if wall.glows { "tacz:prop/glow_pegboard" } else { "tacz:prop/pegboard" },
                if wall.corner.is_some() { "_corner" } else { "" },
                if dye.is_some() { "_gray" } else { "" },
            ];
            tinted(draw, model, &super::world_atlas::sprite(&sprite.concat()), dye.unwrap_or(0xFF_FFFF));
        } else {
            whole = false;
        }
        draw.pop();
        let light = draw.light();
        if wall.glows {
            draw.set_light(FULL_LIGHT);
        }
        for (slot, item) in shown.items.iter().filter(|i| wall.active(i.0)) {
            let Some(stack) = ItemStack::from_saved_nbt(host, item) else { continue };
            let [x, y] = Wall::middle(*slot);
            draw.push();
            draw.translate([0.5; 3]);
            draw.rotate_about([0.0, 1.0, 0.0], TURNS[wall.slot_facing(*slot)], [0.0; 3]);
            draw.translate([x, y, 0.25]);
            draw.rotate_about([0.0, 0.0, 1.0], f32::from(shown.turns[*slot]) * 45.0, [0.0; 3]);
            draw.scale([0.5; 3]);
            whole &= hung(draw, host, &self.runtime, &mut cr, &store, &stack);
            draw.pop();
        }
        draw.set_light(light);
        if whole {
            draw.keep();
        }
    }

    fn block_entity_update_tag(&self, event: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        Some(event.entity.nbt.clone())
    }
    fn block_entity_render_bounding_box(&self, _: &dyn ClientHost, event: &mut BlockEntityRenderBoundingBoxEvent<'_>) {
        // A rifle reaches well past its place.
        for i in 0..3 {
            event.bounds[i] -= 2.0;
            event.bounds[i + 3] += 2.0;
        }
    }
    fn block_entity_view_distance(&self, _: &dyn ClientHost, event: &mut BlockEntityViewDistanceEvent<'_>) {
        event.distance = f64::from(crate::config::TARGET_SEEN.get());
    }
}

fn draw_case(draw: &mut dyn BlockEntityDrawContext, props: &PropsCache, name: &str, locked: bool) -> bool {
    let joined = ["left", "right", "up", "down"].map(|s| property(name, s) == Some("true"));
    let Some(back) = &props.case_back else { return false };
    quads(draw, back);
    for piece in frame(joined) {
        if let Some((_, model)) = props.case_frame.iter().find(|f| f.0 == piece) {
            quads(draw, model);
        }
    }
    if locked {
        let (corners, uv) = glass(joined);
        let _ = draw.quad(&super::world_atlas::sprite("tacz:prop/display_case"), corners, uv, 0xFF_FFFF);
    }
    true
}

/// Lines round the place looked at, yellow when it is free and red when not, or round all that are
/// taken while sneaking.
pub fn outline(host: &dyn ClientHost, draw: &mut dyn WorldDrawContext) {
    let Some(CrosshairTarget::Block { pos, state, hit }) = host.crosshair_target() else { return };
    let Some(wall) = host.block_state_string(state).and_then(|n| Wall::parse(&n)).filter(|w| !w.locked) else { return };
    let pos = [pos.x, pos.y, pos.z];
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let shown = player
        .level(host)
        .and_then(|l| host.block_entity(l, pos)?.data(host))
        .map(|d| Shown::read(&d))
        .unwrap_or_default();
    let mut lines = Vec::new();
    let mut round = |slot: usize, colour: u32| {
        let [lo, hi] = wall.slot_box(pos, slot);
        box_lines(lo, hi, colour, WorldDepth::ThroughWalls, &mut lines);
    };
    if player.is_crouching(host) == Some(true) {
        shown.items.iter().filter(|i| wall.active(i.0)).for_each(|i| round(i.0, 0xFFFF_0000));
    } else if let Some(slot) = wall.slot_at(pos, hit.point) {
        round(slot, if shown.at(slot).is_some() { 0xFFFF_0000 } else { 0xFFFF_FF00 });
    }
    if !lines.is_empty() {
        let _ = draw.lines(&lines);
    }
}

/// Where a hit counts as one to the head, on whoever is near (`RenderHeadShotAABB`).
pub fn head_boxes(host: &dyn ClientHost, runtime: &TaczRuntime, draw: &mut dyn WorldDrawContext) {
    if !crate::config::HEAD_BOXES.get() {
        return;
    }
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let (Some(level), Some(at)) = (player.level(host), player.position(host)) else { return };
    let mut lines = Vec::new();
    for e in level.entities_in(host, at.map(|v| v - 32.0), at.map(|v| v + 32.0)).unwrap_or_default() {
        // A client's `living` knows its own player only: what is a creature goes by the kind.
        let creature = e.kind(host).is_some_and(|k| {
            let id = k.id(host);
            k.category(host).is_some_and(|c| c != mod_api::MobCategory::Misc)
                || matches!(id.as_str(), "minecraft:player" | "minecraft:villager" | "minecraft:iron_golem" | "minecraft:snow_golem" | "minecraft:copper_golem")
        });
        if e == player || !creature {
            continue;
        }
        let (Some(feet), Some([lo, hi])) = (e.position(host), e.bounding_box(host)) else { continue };
        let own = e.kind(host).and_then(|k| {
            runtime.ballistics.try_lock().ok()?.headshot_registry.get(&k.id(host)).map(|b| [b.min, b.max])
        });
        let Some([a, b]) = own.or_else(|| {
            let (eye, half) = (e.eye_height(host)?, (hi[0] - lo[0]) / 2.0);
            Some([[-half, eye - 0.25, -half], [half, eye + 0.25, half]])
        }) else {
            continue;
        };
        box_lines(
            [0, 1, 2].map(|i| feet[i] + a[i] - 0.01),
            [0, 1, 2].map(|i| feet[i] + b[i] + 0.01),
            0xFFFF_FF00,
            WorldDepth::Tested,
            &mut lines,
        );
    }
    if !lines.is_empty() {
        let _ = draw.lines(&lines);
    }
}
fn box_lines(lo: [f64; 3], hi: [f64; 3], colour: u32, depth: WorldDepth, out: &mut Vec<WorldLine>) {
    let corner = |n: usize| std::array::from_fn(|i| if n >> i & 1 == 0 { lo[i] } else { hi[i] });
    for a in 0..8 {
        for axis in (0..3).filter(|i| a >> i & 1 == 0) {
            let (from, to): ([f64; 3], [f64; 3]) = (corner(a), corner(a | 1 << axis));
            out.push(WorldLine::new(from, to, colour, 2.0, depth));
        }
    }
}

// ---- the target

#[derive(Clone)]
pub struct TargetRender {
    pub runtime: Arc<TaczRuntime>,
}

/// How far a target has fallen a tick later, in degrees: down at once, up again slowly.
fn fall(now: f32, stands: bool) -> f32 {
    if stands { (now - 18.0).max(0.0) } else { (now + 45.0).min(90.0) }
}

#[mod_api::horizon_part]
impl BlockPart for TargetRender {}
#[mod_api::horizon_part]
impl BlockEntityPart for TargetRender {
    fn block_entity_client_ticks(&self, _: &dyn ClientHost, event: &mut BlockEntityClientTicksEvent<'_>) {
        event.ticks = true;
    }
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, event: &mut BlockEntityClientTickEvent<'_>) {
        let Some(name) = host.block_state_string(event.state) else { return };
        let Ok(mut cr) = self.runtime.client_render.lock() else { return };
        let stands = property(&name, "stand") != Some("false");
        let before = cr.fallen.get(&event.pos).map_or(0.0, |f| f.1);
        let now = fall(before, stands);
        if before == 0.0 && now == 0.0 {
            cr.fallen.remove(&event.pos);
        } else {
            cr.fallen.insert(event.pos, (before, now));
        }
    }

    fn block_entity_submit(&self, host: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        let Some(name) = host.block_state_string(event.state) else { return };
        if property(&name, "half") == Some("upper") {
            return;
        }
        let Ok(cr) = self.runtime.client_render.lock() else { return };
        let Some(props) = cr.props.clone() else { return };
        let fallen = cr.fallen.get(&event.pos).copied();
        let named = crate::props::target_name(&event.entity.nbt);
        drop(cr);
        let draw = &mut *event.draw;
        draw.push();
        draw.translate([0.5, 0.0, 0.5]);
        // Its back is to whoever set it up, and it falls the way they shoot.
        draw.rotate_about([0.0, 1.0, 0.0], -90.0 * facing_of(&name) as f32, [0.0; 3]);
        draw.translate([0.0, 0.0, 0.0125]);
        if let Some(post) = &props.target {
            quads(draw, post);
        }
        if let Some((disc, about)) = &props.target_disc {
            if let Some((was, is)) = fallen {
                let turn = was + (is - was) * draw.partial();
                draw.rotate_about([1.0, 0.0, 0.0], turn, *about);
            }
            quads(draw, disc);
            if let (Some(model), Some(name)) = (&props.target_head, &named) {
                heads(draw, model, &skin_of(host, name));
            }
        }
        draw.pop();
        // A falling one is drawn anew each frame, and so is one that lies: its state brings it back.
        // A named one waits for its player's skin.
        if named.is_none() && fallen.is_none() && property(&name, "stand") != Some("false") && props.target_disc.is_some() {
            draw.keep();
        }
    }

    fn block_entity_update_tag(&self, event: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        Some(event.entity.nbt.clone())
    }
    fn block_entity_render_bounding_box(&self, _: &dyn ClientHost, event: &mut BlockEntityRenderBoundingBoxEvent<'_>) {
        for i in [0, 2] {
            event.bounds[i] -= 1.5;
            event.bounds[i + 3] += 1.5;
        }
        event.bounds[4] += 1.0;
    }
    fn block_entity_view_distance(&self, _: &dyn ClientHost, event: &mut BlockEntityViewDistanceEvent<'_>) {
        event.distance = f64::from(crate::config::TARGET_SEEN.get());
    }
}

// ---- the statue

#[derive(Clone)]
pub struct StatueRender {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl BlockPart for StatueRender {}
#[mod_api::horizon_part]
impl BlockEntityPart for StatueRender {
    fn block_entity_client_ticks(&self, _: &dyn ClientHost, event: &mut BlockEntityClientTicksEvent<'_>) {
        event.ticks = true;
    }
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, event: &mut BlockEntityClientTickEvent<'_>) {
        if crate::props::statue_gun(&event.entity.nbt).is_none() {
            return;
        }
        let Some(level) = host.local_player().and_then(|p| p.entity().level(host)) else { return };
        if level.game_time(host).is_none_or(|t| t % 100 != 0) {
            return;
        }
        let Some(name) = host.block_state_string(event.state) else { return };
        let to = step(facing_of(&name));
        let at = |i: usize| f64::from(event.pos[i]) + f64::from(to[i]) * 0.75 + 0.5;
        let drift = || self.runtime.next_rand() * 0.04 - 0.02;
        let by = [drift(), drift(), drift()];
        if let Some(&sparkle) = crate::runtime::SPARKLE_PARTICLE.get() {
            let _ = host.add_particle(&ParticleOptions::simple(sparkle), [at(0), f64::from(event.pos[1]) + 2.25, at(2)], by);
        }
    }

    fn block_entity_submit(&self, host: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        let Some(name) = host.block_state_string(event.state) else { return };
        if property(&name, "part") == Some("other") {
            return;
        }
        let store = self.runtime.store.load_full();
        let Ok(mut cr) = self.runtime.client_render.lock() else { return };
        let Some(model) = cr.props.as_ref().and_then(|p| p.statue.clone()) else { return };
        let draw = &mut *event.draw;
        draw.push();
        draw.translate([0.5, 0.0, 0.5]);
        draw.rotate_about([0.0, 1.0, 0.0], TURNS[facing_of(&name)], [0.0; 3]);
        quads(draw, &model);
        let gun = crate::props::statue_gun(&event.entity.nbt).and_then(|g| ItemStack::from_saved_nbt(host, g));
        if let Some(gun) = gun {
            let bob = (super::now_millis() as f64 / 500.0).sin() as f32 * 0.05;
            draw.translate([0.0, 1.9375 + bob, -0.6]);
            draw.scale([0.5; 3]);
            let light = draw.light();
            draw.set_light(FULL_LIGHT);
            hung(draw, host, &self.runtime, &mut cr, &store, &gun);
            draw.set_light(light);
        } else {
            draw.keep();
        }
        draw.pop();
    }

    fn block_entity_update_tag(&self, event: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        Some(event.entity.nbt.clone())
    }
    fn block_entity_render_bounding_box(&self, _: &dyn ClientHost, event: &mut BlockEntityRenderBoundingBoxEvent<'_>) {
        for i in [0, 2] {
            event.bounds[i] -= 1.5;
            event.bounds[i + 3] += 1.5;
        }
        event.bounds[4] += 2.0;
    }
    fn block_entity_view_distance(&self, _: &dyn ClientHost, event: &mut BlockEntityViewDistanceEvent<'_>) {
        event.distance = f64::from(crate::config::TARGET_SEEN.get());
    }
}

// ---- the minecart

pub struct CartRender {
    pub runtime: Arc<TaczRuntime>,
}
impl EntityRenderer for CartRender {
    fn submit(&self, entity: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let Ok(cr) = self.runtime.client_render.lock() else { return Ok(()) };
        let Some(props) = cr.props.clone() else { return Ok(()) };
        let skin = cr.cart_skins.get(&entity.id).cloned();
        drop(cr);
        if let Some(model) = props.cart {
            draw.push();
            // The model lies along its tracks as the game's minecarts do, a quarter turn from ahead.
            draw.rotate_about([0.0, 1.0, 0.0], -(entity.yaw + 90.0), [0.0; 3]);
            draw.scale([1.125; 3]);
            quads(draw, &model);
            if let (Some(model), Some(skin)) = (props.cart_heads, skin) {
                heads(draw, &model, &skin);
            }
            draw.pop();
        }
        Ok(())
    }
}

// ---- in the inventory and in the hand

/// A picture drawn for an item. A dyed board has its colour.
#[derive(Clone)]
pub struct PropIcon {
    pub sprite: &'static str,
    pub size: f32,
}

#[mod_api::horizon_part]
impl ItemPart for PropIcon {
    fn item_decorations(&self, _host: &dyn ClientHost, event: &mut ItemDecorationsEvent<'_>) {
        let colour = dyed(event.stack).filter(|_| self.sprite.ends_with("pegboard_icon"));
        let sprite = if colour.is_some() { format!("{}_gray", self.sprite) } else { self.sprite.to_owned() };
        let from = [0.0, 0.0, self.size, self.size];
        event.draw.sprite(&sprite, from, [event.x, event.y, 16.0, 16.0], colour.map(|c| 0xFF00_0000 | c));
        let count = event.stack.count();
        if count > 1 {
            let label = count.to_string();
            let width = event.draw.text_width(&label);
            event.draw.text(&label, [event.x + 17.0 - width, event.y + 9.0], 0xFFFF_FFFF, true);
        }
    }
}

/// Renders a held TaCZ prop block (`statue`, `gun_pegboard`, `glow_gun_pegboard`,
/// `gun_display_case`, `target`) using its real 3D [`PropsCache`] model.
pub fn render_held_prop(
    runtime: &TaczRuntime,
    item_id: &str,
    left: bool,
    equip: f32,
    swing: f32,
    draw: &mut dyn BlockEntityDrawContext,
) -> bool {
    let (model, scale, y_off) = {
        let Ok(cr) = runtime.client_render.lock() else {
            return false;
        };
        let Some(p) = cr.props.as_ref() else {
            return false;
        };
        match item_id {
            "tacz:target" => (p.target_disc.as_ref().map(|d| d.0.clone()), 0.35, -0.35),
            "tacz:statue" => (p.statue.clone(), 0.28, -0.5),
            "tacz:gun_pegboard" => (p.boards[0][0].clone(), 0.45, -0.35),
            "tacz:glow_gun_pegboard" => (p.boards[1][0].clone(), 0.45, -0.35),
            "tacz:gun_display_case" => (p.case_item.clone(), 0.42, -0.35),
            _ => return false,
        }
    };
    let Some(model) = model else {
        return false;
    };
    super::bench::held(&model, left, equip, swing, draw, |draw| {
        draw.rotate_about([0.0, 1.0, 0.0], if left { 225.0 } else { 45.0 }, [0.0, 0.0, 0.0]);
        draw.scale([scale; 3]);
        draw.translate([0.0, y_off, 0.0]);
    });
    true
}

/// Checks if a block id matches one of the prop blocks (`gun_pegboard`, `glow_gun_pegboard`,
/// `gun_display_case`, `statue`, `target`).
pub fn is_interactive_prop(block_id: &str) -> bool {
    matches!(
        block_id,
        PEGBOARD | GLOW_PEGBOARD | CASE | BLOCK_STATUE | BLOCK_TARGET
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_has_bars_only_where_it_ends() {
        assert_eq!(frame([false; 4]).len(), 4);
        assert!(frame([true; 4]).is_empty());
        assert_eq!(frame([true, false, false, false]), ["corner_left_up", "corner_left_down"]);
        assert_eq!(frame([true, true, false, false]), ["edge_up", "edge_down"]);
        assert_eq!(frame([false, true, true, true]), ["edge_right"]);
        let (corners, uv) = glass([true, false, false, true]);
        assert_eq!((corners[2], corners[0]), ([-0.5, 0.0, -0.1875], [0.4375, 0.9375, -0.1875]));
        assert_eq!(uv, [7.5, 9.625, 9.5, 11.625]);
    }

    #[test]
    fn a_target_falls_fast_and_rises_slowly() {
        let down: Vec<f32> = (0..3).scan(0.0, |r, _| { *r = fall(*r, false); Some(*r) }).collect();
        assert_eq!(down, [45.0, 90.0, 90.0]);
        assert_eq!((0..5).fold(90.0, |r, _| fall(r, true)), 0.0);
    }

    /// What falls of a target is apart from what stands, and heads are apart from both.
    #[test]
    fn a_target_comes_apart_into_post_disc_and_head() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/tacz/models/bedrock");
        let faces = |model: &str, skip: &[&str], only: Option<&str>| {
            let text = std::fs::read_to_string(assets.join(model)).unwrap();
            let m = bake_model(&parse_bedrock_geo(&text).unwrap());
            parts_of(&m, skip, only).iter().map(|b| b.faces.len()).sum::<usize>()
        };
        let all = faces("target.json", &[], None);
        let post = faces("target.json", &["target_upper"], None);
        let disc = faces("target.json", &["head"], Some("target_upper"));
        let head = faces("target.json", &[], Some("head"));
        assert!(post > 0 && disc > 0 && head > 0, "{post} {disc} {head}");
        assert_eq!(post + disc + head, all);
        assert!(faces("target_minecart.json", &[], Some("head")) >= 2 * head);
    }

    /// Draws the props to a file with the inventory's little painter, to be looked at.
    #[test]
    fn pictures() {
        let Some(dir) = std::env::var_os("TACZ_PROP_PICTURES") else { return };
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/tacz");
        let png = |p: &str| DecodedTexture::decode_png(&std::fs::read(assets.join(p)).unwrap()).unwrap();
        let bones = |model: &str, skip: &[&str]| -> Vec<Quad> {
            let text = std::fs::read_to_string(assets.join(model)).unwrap();
            let mut m = bake_model(&parse_bedrock_geo(&text).unwrap());
            super::super::reticle::flatten(&mut m);
            m.bones
                .iter()
                .filter(|b| !skip.contains(&b.name.as_str()))
                .flat_map(|b| b.faces.iter().map(|f| (f.corners, f.uv, false, 0, 0xFF_FFFF)))
                .collect()
        };
        let element = |model: &str| {
            let text = std::fs::read_to_string(assets.join(model)).unwrap();
            element_quads(&serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap(), &mut Vec::new())
        };
        let mut out = Vec::new();
        for (quads, tex) in [
            (bones("models/bedrock/target.json", &["head"]), "textures/block/target.png"),
            (bones("models/bedrock/statue.json", &[]), "textures/block/statue.png"),
            (bones("models/bedrock/target_minecart.json", &["head", "head2"]), "textures/entity/target_minecart.png"),
            (element("models/block/gun_pegboard_corner.json"), "textures/block/peg_board_cornor.png"),
            (element("models/block/display_case_item.json"), "textures/block/display_case_all.png"),
        ] {
            let t = png(tex);
            let textures = [(t.rgba.clone(), t.width as usize, t.height as usize)];
            // From the front, which is north, and from behind.
            for yaw in [205.0, 25.0] {
                out.extend(icon(&quads, &textures, yaw));
            }
        }
        std::fs::write(dir, out).unwrap();
    }
}
