//! Bedrock Geometry (`.geo.json`) parser supporting both `1.10.0` (legacy) and `1.12.0+`
//! formats, plus UV-mapped quad baking for Horizon's `BlockEntityDrawContext`.

use std::collections::HashMap;

use serde_json::Value;

use crate::gunpack::jsonc::from_jsonc_str;

/// A parsed Bedrock geometry model.
#[derive(Clone, Debug, PartialEq)]
pub struct BedrockGeoModel {
    pub identifier: String,
    pub texture_width: f32,
    pub texture_height: f32,
    pub bones: Vec<BedrockBone>,
}

/// One bone in a Bedrock model hierarchy.
#[derive(Clone, Debug, PartialEq)]
pub struct BedrockBone {
    pub name: String,
    pub parent: Option<String>,
    pub pivot: [f32; 3],
    pub rotation: [f32; 3],
    pub cubes: Vec<BedrockCube>,
}

/// UV specification for a single face in per-face UV mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceUv {
    pub uv: [f32; 2],
    pub uv_size: [f32; 2],
}

/// Per-face UV map (`north`, `south`, `east`, `west`, `up`, `down`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BedrockPerFaceUv {
    pub north: Option<FaceUv>,
    pub south: Option<FaceUv>,
    pub east: Option<FaceUv>,
    pub west: Option<FaceUv>,
    pub up: Option<FaceUv>,
    pub down: Option<FaceUv>,
}

/// Cube UV mapping: either box-projection `[u, v]` or per-face UV rectangles.
#[derive(Clone, Debug, PartialEq)]
pub enum BedrockUv {
    Box([f32; 2]),
    PerFace(BedrockPerFaceUv),
}

/// One cube inside a [`BedrockBone`].
#[derive(Clone, Debug, PartialEq)]
pub struct BedrockCube {
    pub origin: [f32; 3],
    pub size: [f32; 3],
    pub pivot: Option<[f32; 3]>,
    pub rotation: Option<[f32; 3]>,
    pub inflate: f32,
    pub mirror: bool,
    pub uv: BedrockUv,
}

/// A baked 3D quad in Horizon right-handed block coordinates with sprite-texel UVs.
#[derive(Clone, Debug, PartialEq)]
pub struct BakedFace {
    /// 4 corners in Horizon right-handed block coordinates (top_left, bottom_left, bottom_right, top_right).
    pub corners: [[f32; 3]; 4],
    /// `[u0, v0, u1, v1]` in Horizon's `0.0..=16.0` sprite-texel units for `BlockEntityDrawContext::quad`.
    pub uv: [f32; 4],
    /// Cube face this quad belongs to (`north`/`south`/`east`/`west`/`up`/`down`).
    pub dir: &'static str,
}

/// A baked bone ready for recursive traversal in [`super::first_person`].
#[derive(Clone, Debug, PartialEq)]
pub struct BakedBone {
    pub name: String,
    pub parent_idx: Option<usize>,
    pub pivot: [f32; 3],
    pub bind_rotation: [f32; 3],
    pub faces: Vec<BakedFace>,
    /// Prebaked `ModelPart` (texel positions, 0..1 UVs, outward normals) excluding `lens_shade`,
    /// ready for a single `BlockEntityDrawContext::model_part` call per bone.
    pub part: Option<mod_api::ModelPart>,
    /// Prebaked `ModelPart` excluding both `lens_shade` and `behind_lens` (only populated for
    /// scope bones that actually contain `behind_lens` faces).
    pub part_aim: Option<mod_api::ModelPart>,
    /// Local-space bounding box (`[min, max]` in Horizon blocks) for fast lens-hole culling.
    pub bounds: Option<([f32; 3], [f32; 3])>,
    pub children: Vec<usize>,
}

fn face_normal(corners: [[f32; 3]; 4]) -> [f32; 3] {
    let e1 = [
        corners[1][0] - corners[0][0],
        corners[1][1] - corners[0][1],
        corners[1][2] - corners[0][2],
    ];
    let e2 = [
        corners[2][0] - corners[0][0],
        corners[2][1] - corners[0][1],
        corners[2][2] - corners[0][2],
    ];
    let n = [
        e1[1] * e2[2] - e1[2] * e2[1],
        e1[2] * e2[0] - e1[0] * e2[2],
        e1[0] * e2[1] - e1[1] * e2[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 1e-9 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn build_model_part(faces: &[BakedFace], skip_behind_lens: bool) -> Option<mod_api::ModelPart> {
    let mut polygons = Vec::with_capacity(faces.len());
    for face in faces {
        if face.dir == super::reticle::LENS_SHADE
            || (skip_behind_lens && face.dir == super::reticle::BEHIND_LENS)
        {
            continue;
        }
        let [u0, v0, u1, v1] = [
            face.uv[0] / 16.0,
            face.uv[1] / 16.0,
            face.uv[2] / 16.0,
            face.uv[3] / 16.0,
        ];
        let to_texel = |c: [f32; 3]| [c[0] * 16.0, c[1] * 16.0, c[2] * 16.0];
        let verts = [
            mod_api::ModelVertex::new(to_texel(face.corners[0]), u0, v0),
            mod_api::ModelVertex::new(to_texel(face.corners[1]), u0, v1),
            mod_api::ModelVertex::new(to_texel(face.corners[2]), u1, v1),
            mod_api::ModelVertex::new(to_texel(face.corners[3]), u1, v0),
        ];
        polygons.push(mod_api::ModelPolygon::new(verts, face_normal(face.corners)));
    }
    if polygons.is_empty() {
        None
    } else {
        Some(mod_api::ModelPart::new(
            polygons,
            Vec::new(),
            mod_api::PartPose::ZERO,
        ))
    }
}

fn compute_faces_bounds(faces: &[BakedFace]) -> Option<([f32; 3], [f32; 3])> {
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for face in faces {
        if face.dir == super::reticle::LENS_SHADE {
            continue;
        }
        for &c in &face.corners {
            for i in 0..3 {
                min_p[i] = min_p[i].min(c[i]);
                max_p[i] = max_p[i].max(c[i]);
            }
            any = true;
        }
    }
    any.then_some((min_p, max_p))
}

/// Baked Bedrock model with UV-mapped faces and optional view transforms.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakedGeoModel {
    pub identifier: String,
    pub bones: Vec<BakedBone>,
    pub root_bones: Vec<usize>,
    /// `(horizon_pivot_blocks, bedrock_rotation_deg)` for `idle_view`.
    pub idle_view: Option<([f32; 3], [f32; 3])>,
    /// `(horizon_pivot_blocks, bedrock_rotation_deg)` for `iron_view`.
    pub iron_view: Option<([f32; 3], [f32; 3])>,
    /// The refit screen's cameras by lower-case locator name (`refit_view`, `refit_scope_view`).
    pub refit_views: Vec<(String, ([f32; 3], [f32; 3]))>,
    /// Attachment `scope_view`, `scope_view_2`, ... locators resolved with ancestor rotations.
    pub scope_views: Vec<(String, ([f32; 3], [f32; 3]))>,
    /// Horizon-space pivot (blocks) of the `thirdperson_hand` locator: the point of the model that
    /// sits in the player's hand when it is drawn from the outside.
    pub thirdperson_hand: Option<[f32; 3]>,
    /// Horizon-space pivot (blocks) of the `ground` locator: the anchor when dropped on the ground
    /// (`GunItemTransforms.apply` for `ItemDisplayContext.GROUND`).
    pub ground: Option<[f32; 3]>,
    /// Index of the `magazine` bone, cloned inside `additional_magazine` during reload/inspect
    /// (matching TaCZ `BedrockGunModel.renderAdditionalMagazine`).
    pub magazine_bone_idx: Option<usize>,
    /// Precomputed bounding-box center (Horizon blocks, with bind rotations applied) for shell models.
    pub center: Option<[f32; 3]>,
}

impl BakedGeoModel {
    /// Rebuilds per-bone prebaked `ModelPart` meshes and local AABBs from `faces`.
    /// Called by [`bake_model`] and after post-bake face mutation (e.g. `reticle::clip_to_lenses`).
    pub fn rebuild_parts(&mut self) {
        for bone in &mut self.bones {
            bone.part = build_model_part(&bone.faces, false);
            let has_behind_lens = bone
                .faces
                .iter()
                .any(|f| f.dir == super::reticle::BEHIND_LENS);
            bone.part_aim = if has_behind_lens {
                build_model_part(&bone.faces, true)
            } else {
                None
            };
            bone.bounds = compute_faces_bounds(&bone.faces);
        }
    }
}

fn collect_baked_bounds(
    bones: &[BakedBone],
    bone_idx: usize,
    ancestors: &mut Vec<([f32; 3], [f32; 3])>,
    min_p: &mut [f32; 3],
    max_p: &mut [f32; 3],
    any: &mut bool,
) {
    let bone = &bones[bone_idx];
    let has_rot = bone.bind_rotation[0].abs() > 1e-4
        || bone.bind_rotation[1].abs() > 1e-4
        || bone.bind_rotation[2].abs() > 1e-4;
    if has_rot {
        ancestors.push((to_horizon_pos(bone.pivot), bone.bind_rotation));
    }
    for face in &bone.faces {
        for &corner in &face.corners {
            let mut p = corner;
            for &(piv, rot) in ancestors.iter().rev() {
                p = rotate_bedrock_zyx_horizon(p, piv, rot);
            }
            for i in 0..3 {
                min_p[i] = min_p[i].min(p[i]);
                max_p[i] = max_p[i].max(p[i]);
            }
            *any = true;
        }
    }
    for &child in &bone.children {
        collect_baked_bounds(bones, child, ancestors, min_p, max_p, any);
    }
    if has_rot {
        ancestors.pop();
    }
}

fn compute_baked_center(bones: &[BakedBone], root_bones: &[usize]) -> Option<[f32; 3]> {
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    let mut any = false;
    let mut ancestors = Vec::new();
    for &root in root_bones {
        collect_baked_bounds(bones, root, &mut ancestors, &mut min_p, &mut max_p, &mut any);
    }
    any.then(|| {
        [
            (min_p[0] + max_p[0]) * 0.5,
            (min_p[1] + max_p[1]) * 0.5,
            (min_p[2] + max_p[2]) * 0.5,
        ]
    })
}

/// Converts Bedrock texel coordinates (`+X` left, `+Y` up, `+Z` back, 16 texels = 1 block)
/// into Horizon right-handed block coordinates (`+X` right, `+Y` up, `+Z` back).
pub fn to_horizon_pos(bedrock_texels: [f32; 3]) -> [f32; 3] {
    [
        -bedrock_texels[0] / 16.0,
        bedrock_texels[1] / 16.0,
        bedrock_texels[2] / 16.0,
    ]
}

/// Applies intrinsic Bedrock Z-Y-X rotation (`deg`) about `pivot` in Horizon's right-handed space:
/// `M = Rz(+rz) * Ry(-ry) * Rx(-rx)`.
pub fn rotate_bedrock_zyx_horizon(p: [f32; 3], pivot: [f32; 3], deg: [f32; 3]) -> [f32; 3] {
    let mut x = p[0] - pivot[0];
    let mut y = p[1] - pivot[1];
    let mut z = p[2] - pivot[2];

    let rx = (-deg[0]).to_radians();
    let ry = (-deg[1]).to_radians();
    let rz = deg[2].to_radians();

    if rx != 0.0 {
        let (s, c) = rx.sin_cos();
        let ny = y * c - z * s;
        let nz = y * s + z * c;
        y = ny;
        z = nz;
    }
    if ry != 0.0 {
        let (s, c) = ry.sin_cos();
        let nx = x * c + z * s;
        let nz = -x * s + z * c;
        x = nx;
        z = nz;
    }
    if rz != 0.0 {
        let (s, c) = rz.sin_cos();
        let nx = x * c - y * s;
        let ny = x * s + y * c;
        x = nx;
        y = ny;
    }

    [x + pivot[0], y + pivot[1], z + pivot[2]]
}

fn as_vec3(v: Option<&Value>, default: [f32; 3]) -> [f32; 3] {
    let Some(arr) = v.and_then(|x| x.as_array()) else {
        return default;
    };
    if arr.len() < 3 {
        return default;
    }
    [
        arr[0].as_f64().unwrap_or(default[0] as f64) as f32,
        arr[1].as_f64().unwrap_or(default[1] as f64) as f32,
        arr[2].as_f64().unwrap_or(default[2] as f64) as f32,
    ]
}

fn as_vec2(v: Option<&Value>, default: [f32; 2]) -> [f32; 2] {
    let Some(arr) = v.and_then(|x| x.as_array()) else {
        return default;
    };
    if arr.len() < 2 {
        return default;
    }
    [
        arr[0].as_f64().unwrap_or(default[0] as f64) as f32,
        arr[1].as_f64().unwrap_or(default[1] as f64) as f32,
    ]
}

fn parse_face_uv(v: Option<&Value>) -> Option<FaceUv> {
    let obj = v?.as_object()?;
    let uv = as_vec2(obj.get("uv"), [0.0, 0.0]);
    let uv_size = as_vec2(obj.get("uv_size"), [0.0, 0.0]);
    Some(FaceUv { uv, uv_size })
}

fn parse_cube(v: &Value) -> BedrockCube {
    let origin = as_vec3(v.get("origin"), [0.0; 3]);
    let size = as_vec3(v.get("size"), [0.0; 3]);
    let pivot = v.get("pivot").map(|p| as_vec3(Some(p), [0.0; 3]));
    let rotation = v.get("rotation").map(|r| as_vec3(Some(r), [0.0; 3]));
    let inflate = v.get("inflate").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
    let mirror = v
        .get("mirror")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);

    let uv = match v.get("uv") {
        Some(uv_val) if uv_val.is_array() => BedrockUv::Box(as_vec2(Some(uv_val), [0.0, 0.0])),
        Some(uv_val) if uv_val.is_object() => BedrockUv::PerFace(BedrockPerFaceUv {
            north: parse_face_uv(uv_val.get("north")),
            south: parse_face_uv(uv_val.get("south")),
            east: parse_face_uv(uv_val.get("east")),
            west: parse_face_uv(uv_val.get("west")),
            up: parse_face_uv(uv_val.get("up")),
            down: parse_face_uv(uv_val.get("down")),
        }),
        _ => BedrockUv::Box([0.0, 0.0]),
    };

    BedrockCube {
        origin,
        size,
        pivot,
        rotation,
        inflate,
        mirror,
        uv,
    }
}

fn parse_bones(bones_val: Option<&Value>) -> Vec<BedrockBone> {
    let Some(arr) = bones_val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|b| {
            let name = b.get("name")?.as_str()?.to_owned();
            let parent = b.get("parent").and_then(|p| p.as_str()).map(str::to_owned);
            let pivot = as_vec3(b.get("pivot"), [0.0; 3]);
            let rotation = as_vec3(b.get("rotation"), [0.0; 3]);
            let cubes = b
                .get("cubes")
                .and_then(|c| c.as_array())
                .map(|list| list.iter().map(|c| parse_cube(c)).collect())
                .unwrap_or_default();
            Some(BedrockBone {
                name,
                parent,
                pivot,
                rotation,
                cubes,
            })
        })
        .collect()
}

/// Parses a Bedrock `.geo.json` file (both `1.10.0` legacy and `1.12.0+` `minecraft:geometry`).
pub fn parse_bedrock_geo(json_text: &str) -> Result<BedrockGeoModel, String> {
    let root: Value = from_jsonc_str(json_text).map_err(|e| format!("geo json: {e}"))?;

    // 1.12.0+ format
    if let Some(geom_arr) = root.get("minecraft:geometry").and_then(|v| v.as_array())
        && let Some(first) = geom_arr.first()
    {
        let desc = first.get("description");
        let identifier = desc
            .and_then(|d| d.get("identifier"))
            .and_then(|s| s.as_str())
            .unwrap_or("geometry.unknown")
            .to_owned();
        let texture_width = desc
            .and_then(|d| d.get("texture_width"))
            .and_then(|n| n.as_f64())
            .unwrap_or(64.0) as f32;
        let texture_height = desc
            .and_then(|d| d.get("texture_height"))
            .and_then(|n| n.as_f64())
            .unwrap_or(64.0) as f32;
        let bones = parse_bones(first.get("bones"));
        return Ok(BedrockGeoModel {
            identifier,
            texture_width: texture_width.max(1.0),
            texture_height: texture_height.max(1.0),
            bones,
        });
    }

    // 1.10.0 legacy format: top-level key starting with "geometry."
    if let Some(obj) = root.as_object()
        && let Some((key, geom)) = obj.iter().find(|(k, _)| k.starts_with("geometry."))
    {
        let texture_width = geom
            .get("texturewidth")
            .and_then(|n| n.as_f64())
            .unwrap_or(64.0) as f32;
        let texture_height = geom
            .get("textureheight")
            .and_then(|n| n.as_f64())
            .unwrap_or(64.0) as f32;
        let bones = parse_bones(geom.get("bones"));
        return Ok(BedrockGeoModel {
            identifier: key.clone(),
            texture_width: texture_width.max(1.0),
            texture_height: texture_height.max(1.0),
            bones,
        });
    }

    Err("unrecognized Bedrock geometry format".to_owned())
}

/// A cube's face as TaCZ builds it (`BedrockCubeBox`, `BedrockCubePerFace`): which of the cube's
/// corners it has, from the top left of its picture counterclockwise, and that picture's
/// `[left, top, right, bottom]` in the texture's own units.
///
/// Corners are numbered around the lower z face and then the higher: `(x0, y0)`, `(x1, y0)`,
/// `(x1, y1)`, `(x0, y1)`.
pub(crate) fn cube_faces(uv: &BedrockUv, size: [f32; 3], mirror: bool) -> Vec<(&'static str, [usize; 4], [f32; 4])> {
    // Of each name: the side of the cube it is, seen with x to the left as the format has it.
    const SIDES: [(&str, [usize; 4]); 6] = [
        ("north", [3, 0, 1, 2]),
        ("south", [6, 5, 4, 7]),
        ("east", [2, 1, 5, 6]),
        ("west", [7, 4, 0, 3]),
        ("up", [7, 3, 2, 6]),
        ("down", [0, 4, 5, 1]),
    ];
    match uv {
        BedrockUv::PerFace(f) => SIDES
            .into_iter()
            .filter_map(|(side, corners)| {
                // The format names east and west from inside the model.
                let face = match side {
                    "north" => f.north,
                    "south" => f.south,
                    "east" => f.west,
                    "west" => f.east,
                    "up" => f.up,
                    _ => f.down,
                }?;
                let ([u, v], [w, h]) = (face.uv, face.uv_size);
                Some((side, corners, [u, v, u + w, v + h]))
            })
            .collect(),
        &BedrockUv::Box([u, v]) => {
            // A box's texture is laid out in whole texels.
            let [w, h, d] = size.map(f32::trunc);
            SIDES
                .into_iter()
                .map(|(side, corners)| {
                    let [u0, v0, u1, v1] = match side {
                        "up" => [d, 0.0, d + w, d],
                        "down" => [d + w, d, d + w + w, 0.0],
                        "west" => [0.0, d, d, d + h],
                        "north" => [d, d, d + w, d + h],
                        "east" => [d + w, d, d + w + d, d + h],
                        _ => [d + w + d, d, d + w + d + w, d + h],
                    };
                    let at = [u + u0, v + v0, u + u1, v + v1];
                    if !mirror {
                        return (side, corners, at);
                    }
                    // The same with x turned about, and then told from the other end to stay
                    // counterclockwise.
                    let other = corners.map(|c| [1, 0, 3, 2, 5, 4, 7, 6][c]);
                    let side = match side {
                        "east" => "west",
                        "west" => "east",
                        same => same,
                    };
                    (side, [other[3], other[2], other[1], other[0]], [at[2], at[1], at[0], at[3]])
                })
                .collect()
        }
    }
}

/// The player's arm where a hand bone puts it, about the bone's pivot in blocks: the skin and the
/// sleeve (`PlayerRenderer.renderHand`). Its texture is a 64 by 64 skin.
pub fn player_arm(left: bool, slim: bool) -> [Vec<BakedFace>; 2] {
    // The arm's own frame, which the gun's draws the same way round: y runs down to the hand.
    let (x, width) = match (left, slim) {
        (true, false) => (-1.0, 4.0),
        (true, true) => (-1.0, 3.0),
        (false, false) => (-3.0, 4.0),
        (false, true) => (-2.0, 3.0),
    };
    let (side, lean) = if left { (1.0, -0.1f32) } else { (-1.0, 0.1f32) };
    let shoulder = [5.0 * side, if slim { 2.5 } else { 2.0 }, 0.0];
    let skins = if left { [[32.0, 48.0], [48.0, 48.0]] } else { [[40.0, 16.0], [40.0, 32.0]] };
    [(skins[0], 0.0), (skins[1], 0.25)].map(|(uv, more)| {
        let (lo, hi) = ([x - more, -2.0 - more, -2.0 - more], [x + width + more, 10.0 + more, 2.0 + more]);
        let corner = |c: usize| {
            let (right, high) = ([1, 2, 5, 6].contains(&c), [2, 3, 6, 7].contains(&c));
            // `cube_faces` counts y upwards, this frame down.
            let p = [if right { hi[0] } else { lo[0] }, if high { lo[1] } else { hi[1] }, if c > 3 { hi[2] } else { lo[2] }];
            let (s, c) = lean.sin_cos();
            let turned = [p[0] * c - p[1] * s, p[0] * s + p[1] * c, p[2]];
            std::array::from_fn(|i| (turned[i] + shoulder[i]) / 16.0)
        };
        cube_faces(&BedrockUv::Box(uv), [width, 12.0, 4.0], false)
            .into_iter()
            .map(|(dir, corners, at)| BakedFace { corners: corners.map(corner), uv: at.map(|v| v / 4.0), dir })
            .collect()
    })
}

/// Bakes a [`BedrockGeoModel`] into bone-local UV-mapped quads in Horizon block coordinates.
pub fn bake_model(model: &BedrockGeoModel) -> BakedGeoModel {
    let mut name_to_idx = HashMap::new();
    for (i, b) in model.bones.iter().enumerate() {
        name_to_idx.insert(b.name.clone(), i);
    }

    let mut idle_view = None;
    let mut iron_view = None;
    let mut refit_views = Vec::new();
    let mut scope_views = Vec::new();
    let mut thirdperson_hand = None;
    let mut ground = None;
    let mut magazine_bone_idx = None;
    let mut bones = Vec::with_capacity(model.bones.len());

    // Helper: accumulate ancestor bind rotations onto a view locator's pivot & Euler rotation
    // (matching TaCZ `getPositioningNodeInverse`).
    let resolve_view = |start_idx: usize| -> ([f32; 3], [f32; 3]) {
        let b = &model.bones[start_idx];
        let mut pos = to_horizon_pos(b.pivot);
        let mut rot = b.rotation;
        let mut cur_parent = b.parent.as_deref();
        let mut depth = 0;
        while let Some(pname) = cur_parent
            && depth < 16
        {
            depth += 1;
            let Some(&pidx) = name_to_idx.get(pname) else {
                break;
            };
            let pb = &model.bones[pidx];
            if pb.rotation != [0.0, 0.0, 0.0] {
                pos = rotate_bedrock_zyx_horizon(pos, to_horizon_pos(pb.pivot), pb.rotation);
                rot = [
                    rot[0] + pb.rotation[0],
                    rot[1] + pb.rotation[1],
                    rot[2] + pb.rotation[2],
                ];
            }
            cur_parent = pb.parent.as_deref();
        }
        (pos, rot)
    };

    for (bone_idx, bone) in model.bones.iter().enumerate() {
        if bone.name.eq_ignore_ascii_case("thirdperson_hand") {
            thirdperson_hand = Some(to_horizon_pos(bone.pivot));
        }
        if bone.name.eq_ignore_ascii_case("ground") {
            ground = Some(to_horizon_pos(bone.pivot));
        }
        if bone.name.eq_ignore_ascii_case("magazine") {
            magazine_bone_idx = Some(bone_idx);
        }
        if bone.name.eq_ignore_ascii_case("idle_view") {
            idle_view = Some(resolve_view(bone_idx));
        } else if bone.name.eq_ignore_ascii_case("iron_view") {
            iron_view = Some(resolve_view(bone_idx));
        }
        let lower = bone.name.to_ascii_lowercase();
        if lower.starts_with("refit_") && lower.ends_with("view") {
            refit_views.push((lower, resolve_view(bone_idx)));
        } else if lower == "scope_view" || lower.starts_with("scope_view_") {
            scope_views.push((lower, resolve_view(bone_idx)));
        }

        let mut faces = Vec::new();
        struct PriorFace {
            unit_normal: [f32; 3],
            plane_d: f32,
            aabb_min: [f32; 3],
            aabb_max: [f32; 3],
            cube_idx: usize,
        }
        let mut prev_faces: Vec<PriorFace> = Vec::new();
        for (cube_idx, cube) in bone.cubes.iter().enumerate() {
            let [ox, oy, oz] = cube.origin;
            let [w, h, d] = cube.size;
            let inf = cube.inflate;
            let (x0, y0, z0) = (ox - inf, oy - inf, oz - inf);
            let (x1, y1, z1) = (ox + w + inf, oy + h + inf, oz + d + inf);
            let flipped = (w < 0.0) ^ (h < 0.0) ^ (d < 0.0);

            let mut corners = [
                to_horizon_pos([x0, y0, z0]), // 0: min
                to_horizon_pos([x1, y0, z0]), // 1
                to_horizon_pos([x1, y1, z0]), // 2
                to_horizon_pos([x0, y1, z0]), // 3
                to_horizon_pos([x0, y0, z1]), // 4
                to_horizon_pos([x1, y0, z1]), // 5
                to_horizon_pos([x1, y1, z1]), // 6: max
                to_horizon_pos([x0, y1, z1]), // 7
            ];
            if let (Some(cpiv), Some(crot)) = (cube.pivot, cube.rotation) {
                let piv_h = to_horizon_pos(cpiv);
                for p in &mut corners {
                    *p = rotate_bedrock_zyx_horizon(*p, piv_h, crot);
                }
            }

            let (tw, th) = (model.texture_width, model.texture_height);
            for (face_name, mut idxs, at) in cube_faces(&cube.uv, cube.size, cube.mirror) {
                let mut uv = [at[0] / tw, at[1] / th, at[2] / tw, at[3] / th].map(|v| v * 16.0);
                // A side below 0 turns the cube inside out: its faces are told from the other end.
                if flipped {
                    idxs = [idxs[3], idxs[2], idxs[1], idxs[0]];
                    uv.swap(0, 2);
                }
                let mut quad = [
                    corners[idxs[0]],
                    corners[idxs[1]],
                    corners[idxs[2]],
                    corners[idxs[3]],
                ];
                // Targeted, thickness-clamped coplanar tie-breaker: only sink faces of later cubes
                // that are actually coplanar and overlapping with an earlier cube's face in the
                // same bone (so flush dark inserts stay behind receiver faces without inverting
                // thin cubes or breaking symmetric left/right geometry).
                let e1 = [
                    quad[1][0] - quad[0][0],
                    quad[1][1] - quad[0][1],
                    quad[1][2] - quad[0][2],
                ];
                let e2 = [
                    quad[2][0] - quad[0][0],
                    quad[2][1] - quad[0][1],
                    quad[2][2] - quad[0][2],
                ];
                let raw_n = [
                    e1[1] * e2[2] - e1[2] * e2[1],
                    e1[2] * e2[0] - e1[0] * e2[2],
                    e1[0] * e2[1] - e1[1] * e2[0],
                ];
                let len = (raw_n[0] * raw_n[0] + raw_n[1] * raw_n[1] + raw_n[2] * raw_n[2]).sqrt();
                if len > 1e-9 {
                    let n = [raw_n[0] / len, raw_n[1] / len, raw_n[2] / len];
                    let plane_d = n[0] * quad[0][0] + n[1] * quad[0][1] + n[2] * quad[0][2];
                    let mut fmin = [f32::INFINITY; 3];
                    let mut fmax = [f32::NEG_INFINITY; 3];
                    for c in &quad {
                        for i in 0..3 {
                            fmin[i] = fmin[i].min(c[i]);
                            fmax[i] = fmax[i].max(c[i]);
                        }
                    }
                    if cube_idx > 0 {
                        let overlap_count = prev_faces
                            .iter()
                            .filter(|prev| {
                                prev.cube_idx < cube_idx
                                    && (n[0] * prev.unit_normal[0]
                                        + n[1] * prev.unit_normal[1]
                                        + n[2] * prev.unit_normal[2])
                                        > 0.999
                                    && (plane_d - prev.plane_d).abs() < 1e-4
                                    && fmin[0] <= prev.aabb_max[0] + 1e-4
                                    && prev.aabb_min[0] <= fmax[0] + 1e-4
                                    && fmin[1] <= prev.aabb_max[1] + 1e-4
                                    && prev.aabb_min[1] <= fmax[1] + 1e-4
                                    && fmin[2] <= prev.aabb_max[2] + 1e-4
                                    && prev.aabb_min[2] <= fmax[2] + 1e-4
                            })
                            .count();
                        if overlap_count > 0 {
                            let axis_thickness = match face_name {
                                "north" | "south" => (z1 - z0).abs() / 16.0,
                                "east" | "west" => (x1 - x0).abs() / 16.0,
                                "up" | "down" => (y1 - y0).abs() / 16.0,
                                _ => 0.0,
                            };
                            let raw_sink = (overlap_count.min(8) as f32) * 0.00002;
                            let max_safe = (axis_thickness * 0.15).max(0.0);
                            let sink = raw_sink.min(max_safe);
                            if sink > 0.0 {
                                for c in &mut quad {
                                    c[0] -= n[0] * sink;
                                    c[1] -= n[1] * sink;
                                    c[2] -= n[2] * sink;
                                }
                            }
                        }
                    }
                    prev_faces.push(PriorFace {
                        unit_normal: n,
                        plane_d,
                        aabb_min: fmin,
                        aabb_max: fmax,
                        cube_idx,
                    });
                }
                faces.push(BakedFace {
                    corners: quad,
                    uv,
                    dir: face_name,
                });
            }
        }

        let parent_idx = bone
            .parent
            .as_ref()
            .and_then(|p| name_to_idx.get(p).copied());
        bones.push(BakedBone {
            name: bone.name.clone(),
            parent_idx,
            pivot: bone.pivot,
            bind_rotation: bone.rotation,
            faces,
            part: None,
            part_aim: None,
            bounds: None,
            children: Vec::new(),
        });
    }

    let mut root_bones = Vec::new();
    for idx in 0..bones.len() {
        if let Some(p) = bones[idx].parent_idx {
            bones[p].children.push(idx);
        } else {
            root_bones.push(idx);
        }
    }

    let center = compute_baked_center(&bones, &root_bones);
    let mut baked = BakedGeoModel {
        identifier: model.identifier.clone(),
        bones,
        root_bones,
        idle_view,
        iron_view,
        refit_views,
        scope_views,
        thirdperson_hand,
        ground,
        magazine_bone_idx,
        center,
    };
    baked.rebuild_parts();
    baked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
    }

    #[test]
    fn parses_bedrock_1_12_and_1_10_models_and_bakes_uv_faces() {
        let v112 = r#"{
            "format_version": "1.12.0",
            "minecraft:geometry": [{
                "description": {
                    "identifier": "geometry.ak47",
                    "texture_width": 128,
                    "texture_height": 128
                },
                "bones": [
                    { "name": "root", "pivot": [0, 8, 6] },
                    { "name": "idle_view", "pivot": [2, 12, 14] },
                    { "name": "iron_view", "pivot": [0, 10, 12] },
                    {
                        "name": "receiver",
                        "parent": "root",
                        "pivot": [0, 8, 0],
                        "cubes": [
                            { "origin": [-1, 6, -4], "size": [2, 3, 8], "uv": [0, 0] }
                        ]
                    }
                ]
            }]
        }"#;
        let geo12 = parse_bedrock_geo(v112).expect("1.12.0 parse");
        assert_eq!(geo12.identifier, "geometry.ak47");
        assert_eq!(geo12.bones.len(), 4);
        let baked = bake_model(&geo12);
        assert_eq!(baked.root_bones, vec![0, 1, 2]);
        assert!(baked.idle_view.is_some());
        assert!(baked.iron_view.is_some());
        assert_eq!(baked.bones[3].faces.len(), 6);

        let v110 = r#"{
            "format_version": "1.10.0",
            "geometry.legacy_gun": {
                "texturewidth": 64,
                "textureheight": 64,
                "bones": [
                    {
                        "name": "body",
                        "pivot": [0, 0, 0],
                        "cubes": [{ "origin": [-1, 0, -1], "size": [2, 2, 2], "uv": [0, 0] }]
                    }
                ]
            }
        }"#;
        let geo10 = parse_bedrock_geo(v110).expect("1.10.0 parse");
        assert_eq!(geo10.identifier, "geometry.legacy_gun");
        assert_eq!(geo10.bones.len(), 1);
    }

    #[test]
    fn outward_normals_match_horizon_right_handed_winding() {
        let v = r#"{
            "format_version": "1.12.0",
            "minecraft:geometry": [{
                "description": { "identifier": "geometry.cube", "texture_width": 64, "texture_height": 64 },
                "bones": [{
                    "name": "body",
                    "pivot": [0, 0, 0],
                    "cubes": [{ "origin": [-1, -1, -1], "size": [2, 2, 2], "uv": [0, 0] }]
                }]
            }]
        }"#;
        let baked = bake_model(&parse_bedrock_geo(v).unwrap());
        let expected_normals = [
            [0.0, 0.0, -1.0], // north (-Z)
            [0.0, 0.0, 1.0],  // south (+Z)
            [-1.0, 0.0, 0.0], // east (Bedrock +X -> Horizon -X)
            [1.0, 0.0, 0.0],  // west (Bedrock -X -> Horizon +X)
            [0.0, 1.0, 0.0],  // up (+Y)
            [0.0, -1.0, 0.0], // down (-Y)
        ];
        for (face, exp) in baked.bones[0].faces.iter().zip(expected_normals.iter()) {
            let n = cross(
                sub(face.corners[1], face.corners[0]),
                sub(face.corners[2], face.corners[0]),
            );
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!(len > 1e-6);
            let n = [n[0] / len, n[1] / len, n[2] / len];
            assert!(
                (n[0] - exp[0]).abs() < 1e-4
                    && (n[1] - exp[1]).abs() < 1e-4
                    && (n[2] - exp[2]).abs() < 1e-4,
                "expected normal {exp:?}, got {n:?}"
            );
        }
    }

    #[test]
    fn computes_per_face_and_mirrored_box_uvs_and_cube_rotation() {
        let v = r#"{
            "format_version": "1.12.0",
            "minecraft:geometry": [{
                "description": { "identifier": "geometry.uv", "texture_width": 128, "texture_height": 128 },
                "bones": [{
                    "name": "b",
                    "pivot": [0, 0, 0],
                    "cubes": [
                        {
                            "origin": [0, 0, 0],
                            "size": [4, 2, 4],
                            "mirror": true,
                            "uv": [16, 16]
                        },
                        {
                            "origin": [0, 0, 0],
                            "size": [1, 1, 1],
                            "uv": {
                                "north": { "uv": [64, 32], "uv_size": [16, 16] }
                            }
                        }
                    ]
                }]
            }]
        }"#;
        let baked = bake_model(&parse_bedrock_geo(v).unwrap());
        // First cube has 6 faces (mirrored box UV: u0 > u1)
        let first_face_uv = baked.bones[0].faces[0].uv;
        assert!(first_face_uv[0] > first_face_uv[2]);
        // Second cube has only north face: u=[64..80]/128*16 = [8..10], v=[32..48]/128*16 = [4..6]
        assert_eq!(baked.bones[0].faces.len(), 7);
        let pf_uv = baked.bones[0].faces[6].uv;
        assert!((pf_uv[0] - 8.0).abs() < 1e-4);
        assert!((pf_uv[1] - 4.0).abs() < 1e-4);
        assert!((pf_uv[2] - 10.0).abs() < 1e-4);
        assert!((pf_uv[3] - 6.0).abs() < 1e-4);

        // Bedrock rotation [-90, 0, 0] pitches +Z toward -Y
        let rotated = rotate_bedrock_zyx_horizon([0.0, 0.0, 1.0], [0.0, 0.0, 0.0], [-90.0, 0.0, 0.0]);
        assert!(rotated[1] < -0.99 && rotated[2].abs() < 1e-4);
    }

    #[test]
    fn eighty_thin_cubes_never_invert_inside_out() {
        let cubes: Vec<BedrockCube> = (0..80)
            .map(|_| BedrockCube {
                origin: [0.0, 0.0, 0.0],
                size: [0.25, 0.25, 0.08],
                pivot: None,
                rotation: None,
                inflate: 0.0,
                mirror: false,
                uv: BedrockUv::Box([0.0, 0.0]),
            })
            .collect();
        let geo = BedrockGeoModel {
            identifier: "geometry.thin_stack".to_owned(),
            texture_width: 64.0,
            texture_height: 64.0,
            bones: vec![BedrockBone {
                name: "receiver".to_owned(),
                parent: None,
                pivot: [0.0; 3],
                rotation: [0.0; 3],
                cubes,
            }],
        };
        let baked = bake_model(&geo);
        let faces = &baked.bones[0].faces;
        assert_eq!(faces.len(), 80 * 6);
        for i in 0..80 {
            let north = &faces[i * 6];
            let south = &faces[i * 6 + 1];
            assert_eq!(north.dir, "north");
            assert_eq!(south.dir, "south");
            assert!(
                south.corners[0][2] > north.corners[0][2],
                "cube {i} inverted: south.z={} <= north.z={}",
                south.corners[0][2],
                north.corners[0][2]
            );
        }
        // Coplanar tie-breaker still nudges cube 1's south face behind cube 0's south face.
        assert!(faces[6 + 1].corners[0][2] < faces[1].corners[0][2]);
    }

    #[test]
    fn negative_size_cube_produces_strictly_outward_normals() {
        let geo = BedrockGeoModel {
            identifier: "geometry.neg_cube".to_owned(),
            texture_width: 64.0,
            texture_height: 64.0,
            bones: vec![BedrockBone {
                name: "body".to_owned(),
                parent: None,
                pivot: [0.0; 3],
                rotation: [0.0; 3],
                cubes: vec![BedrockCube {
                    origin: [0.0, 0.0, 0.0],
                    size: [-1.0, 2.0, 2.0],
                    pivot: None,
                    rotation: None,
                    inflate: 0.0,
                    mirror: false,
                    uv: BedrockUv::Box([0.0, 0.0]),
                }],
            }],
        };
        let baked = bake_model(&geo);
        assert_eq!(baked.bones[0].faces.len(), 6);
        let faces = &baked.bones[0].faces;
        let mut middle = [0.0; 3];
        for c in faces.iter().flat_map(|f| f.corners) {
            middle = [0, 1, 2].map(|i| middle[i] + c[i] / 24.0);
        }
        for face in faces {
            let n = cross(
                sub(face.corners[1], face.corners[0]),
                sub(face.corners[2], face.corners[0]),
            );
            let out = sub(face.corners[0], middle);
            assert!((0..3).map(|i| n[i] * out[i]).sum::<f32>() > 1e-6, "face {} looks inwards", face.dir);
        }
    }

    /// `(x, y, z) -> (u, v)` of every corner TaCZ gives a cube from 0 to (1, 2, 3), worked out by hand
    /// from `BedrockCubeBox` and `BedrockCubePerFace`, y counted upwards.
    #[test]
    fn faces_carry_their_pictures_the_way_round_tacz_has_them() {
        let of = |uv: &str, more: &str| -> Vec<BakedFace> {
            let text = format!(
                r#"{{"minecraft:geometry":[{{"description":{{"identifier":"g","texture_width":16,"texture_height":16}},
                   "bones":[{{"name":"b","pivot":[0,0,0],"cubes":[{{"origin":[0,0,0],"size":[1,2,3],"uv":{uv}{more}}}]}}]}}]}}"#
            );
            bake_model(&parse_bedrock_geo(&text).unwrap()).bones[0].faces.clone()
        };
        let uv_at = |faces: &[BakedFace], dir: &str, at: [f32; 3]| {
            let f = faces.iter().find(|f| f.dir == dir).unwrap();
            let want = to_horizon_pos(at);
            let n = f.corners.iter().position(|c| (0..3).all(|i| (c[i] - want[i]).abs() < 1e-4)).unwrap();
            let [l, t, r, b] = f.uv;
            [[l, t], [l, b], [r, b], [r, t]][n]
        };
        let face = r#"{"uv":[4,5],"uv_size":[2,3]}"#;
        let all = format!(r#"{{"north":{face},"south":{face},"east":{face},"west":{face},"up":{face},"down":{face}}}"#);
        let faces = of(&all, "");
        // The corner with the picture's top left, and the one below it.
        for (dir, first, below) in [
            ("up", [0., 2., 3.], [0., 2., 0.]),
            ("down", [0., 0., 0.], [0., 0., 3.]),
            ("north", [0., 2., 0.], [0., 0., 0.]),
            ("south", [1., 2., 3.], [1., 0., 3.]),
            ("west", [0., 2., 3.], [0., 0., 3.]),
            ("east", [1., 2., 0.], [1., 0., 0.]),
        ] {
            assert_eq!(uv_at(&faces, dir, first), [4.0, 5.0], "{dir}");
            assert_eq!(uv_at(&faces, dir, below), [4.0, 8.0], "{dir}");
        }
        let boxed = of("[2, 1]", "");
        assert_eq!(uv_at(&boxed, "west", [0., 2., 3.]), [2.0, 4.0]);
        assert_eq!(uv_at(&boxed, "east", [1., 2., 0.]), [6.0, 4.0]);
        assert_eq!(uv_at(&boxed, "up", [0., 2., 3.]), [5.0, 1.0]);
        assert_eq!(uv_at(&boxed, "down", [0., 0., 0.]), [6.0, 4.0]);
        assert_eq!(uv_at(&boxed, "down", [0., 0., 3.]), [6.0, 1.0]);
        // Mirrored, x0 and x1 change places.
        let mirrored = of("[2, 1]", r#","mirror":true"#);
        assert_eq!(uv_at(&mirrored, "east", [1., 2., 3.]), [2.0, 4.0]);
        assert_eq!(uv_at(&mirrored, "north", [1., 2., 0.]), [5.0, 4.0]);
        assert_eq!(uv_at(&mirrored, "north", [0., 0., 0.]), [6.0, 6.0]);
        // Only the faces the file names are there; an area of nothing is still a face.
        assert_eq!(of(r#"{"north":{"uv":[1,1],"uv_size":[0,0]}}"#, "").len(), 1);
    }

    #[test]
    fn the_players_arm_reaches_up_from_its_bone() {
        for (left, slim) in [(true, false), (false, false), (true, true), (false, true)] {
            let [skin, sleeve] = player_arm(left, slim);
            assert_eq!((skin.len(), sleeve.len()), (6, 6));
            let all: Vec<[f32; 3]> = skin.iter().flat_map(|f| f.corners).collect();
            let side = |p: &[f32; 3]| if left { p[0] > 0.0 } else { p[0] < 0.0 };
            assert!(all.iter().all(side), "{all:?}");
            let middle = all.iter().map(|p| p[1]).sum::<f32>() / all.len() as f32;
            assert!((middle * 16.0 - 6.0).abs() < 0.7, "{middle}");
            for f in skin.iter().chain(&sleeve) {
                let n = face_normal(f.corners);
                let c: [f32; 3] = std::array::from_fn(|i| f.corners.iter().map(|c| c[i]).sum::<f32>() / 4.0);
                let m: [f32; 3] = std::array::from_fn(|i| all.iter().map(|c| c[i]).sum::<f32>() / all.len() as f32);
                assert!((0..3).map(|i| n[i] * (c[i] - m[i])).sum::<f32>() > 0.0, "{} looks inwards", f.dir);
            }
            // The hand, the picture's lower end, is at the far end.
            let hand = skin.iter().find(|f| f.dir == "north").unwrap();
            assert!(hand.corners[1][1] > hand.corners[0][1]);
        }
    }
}
