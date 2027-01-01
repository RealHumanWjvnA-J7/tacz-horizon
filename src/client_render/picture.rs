//! Pictures of what the first-person code draws, without the game: a small renderer behind the
//! same drawing interface. For tests, and for looking at a gun when no game is at hand.

use std::collections::HashMap;
use std::path::Path;

use mod_api::{BlockEntityDrawContext, ModelPart};

use super::display_data::DecodedTexture;

type M = [f32; 16];
const ONE: M = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
fn mul(a: &M, b: &M) -> M {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}
fn at(m: &M, p: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i])
}

pub struct Canvas {
    pub size: [usize; 2],
    pub rgb: Vec<[u8; 3]>,
    depth: Vec<f32>,
    /// Half the view's height over its distance.
    tan: f32,
    m: M,
    stack: Vec<M>,
    light: u32,
    pub textures: HashMap<String, DecodedTexture>,
    /// Sprites asked for that there are no textures of.
    pub missing: Vec<String>,
    /// Every face drawn: of what, and its corners as the eye sees them.
    pub faces: Vec<(String, [[f32; 3]; 4])>,
    /// The lens of the scope on the gun, where a picture shows in it.
    pub lens: Option<super::pip_scope::PipLensCapture>,
}
impl Canvas {
    pub fn new(size: [usize; 2], fov_deg: f32) -> Self {
        let n = size[0] * size[1];
        Self {
            size,
            rgb: vec![[120, 150, 180]; n],
            depth: vec![f32::MAX; n],
            tan: (fov_deg * 0.5).to_radians().tan(),
            m: ONE,
            stack: Vec::new(),
            light: 0xF0F0,
            textures: HashMap::new(),
            missing: Vec::new(),
            faces: Vec::new(),
            lens: None,
        }
    }
    fn triangle(&mut self, v: [([f32; 3], [f32; 2]); 3], sprite: &str, tint: u32, shade: f32) {
        // Cut at the near plane, as a fan.
        const NEAR: f32 = -0.05;
        let mut poly: Vec<([f32; 3], [f32; 2])> = Vec::new();
        for i in 0..3 {
            let (a, b) = (v[i], v[(i + 1) % 3]);
            if a.0[2] < NEAR {
                poly.push(a);
            }
            if (a.0[2] < NEAR) != (b.0[2] < NEAR) {
                let t = (NEAR - a.0[2]) / (b.0[2] - a.0[2]);
                let mix = |a: f32, b: f32| a + (b - a) * t;
                poly.push((
                    std::array::from_fn(|i| mix(a.0[i], b.0[i])),
                    std::array::from_fn(|i| mix(a.1[i], b.1[i])),
                ));
            }
        }
        let Some(tex) = self.textures.get(sprite) else {
            if !self.missing.iter().any(|m| m == sprite) {
                self.missing.push(sprite.to_owned());
            }
            return;
        };
        let (w, h) = (self.size[0] as f32, self.size[1] as f32);
        for k in 1..poly.len().saturating_sub(1) {
            let t = [poly[0], poly[k], poly[k + 1]];
            let s = t.map(|(p, _)| {
                let d = -p[2];
                [w / 2.0 + p[0] / d / self.tan * h / 2.0, h / 2.0 - p[1] / d / self.tan * h / 2.0, 1.0 / d]
            });
            let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1]) - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
            if area.abs() < 1e-6 {
                continue;
            }
            let bound = |i: usize, top: f32| {
                let lo = s.iter().map(|p| p[i]).fold(f32::MAX, f32::min).clamp(0.0, top);
                let hi = s.iter().map(|p| p[i]).fold(f32::MIN, f32::max).clamp(0.0, top);
                (lo as usize, (hi.ceil() as usize).min(top as usize))
            };
            let ((x0, x1), (y0, y1)) = (bound(0, w), bound(1, h));
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let edge = |a: [f32; 3], b: [f32; 3]| (b[0] - a[0]) * (py - a[1]) - (px - a[0]) * (b[1] - a[1]);
                    let c = [edge(s[1], s[2]) / area, edge(s[2], s[0]) / area, edge(s[0], s[1]) / area];
                    if c.iter().any(|c| *c < 0.0) {
                        continue;
                    }
                    let near: f32 = (0..3).map(|i| c[i] * s[i][2]).sum();
                    let d = 1.0 / near;
                    let n = y * self.size[0] + x;
                    if d >= self.depth[n] {
                        continue;
                    }
                    let uv: [f32; 2] = std::array::from_fn(|j| {
                        (0..3).map(|i| c[i] * s[i][2] * t[i].1[j]).sum::<f32>() * d
                    });
                    let pick = |v: f32, n: u32| ((v * n as f32).floor() as i64).rem_euclid(i64::from(n)) as u32;
                    let o = ((pick(uv[1], tex.height) * tex.width + pick(uv[0], tex.width)) * 4) as usize;
                    let p = &tex.rgba[o..o + 4];
                    if p[3] < 26 {
                        continue;
                    }
                    self.depth[n] = d;
                    self.rgb[n] = std::array::from_fn(|i| {
                        let t = (tint >> (16 - 8 * i)) & 0xFF;
                        (f32::from(p[i]) * t as f32 / 255.0 * shade) as u8
                    });
                }
            }
        }
    }
    /// `TACZ_ASIDE=<yaw>,<pitch>,<distance>,<ahead>` looks at the gun from outside, and not from its player's eye.
    fn look_from_aside(&mut self) {
        let Ok(way) = std::env::var("TACZ_ASIDE") else { return };
        let v: Vec<f32> = way.split(',').filter_map(|v| v.parse().ok()).collect();
        let [yaw, pitch, far, ahead] = v[..] else { return };
        self.translate([0.0, 0.0, -far]);
        self.rotate_about([1.0, 0.0, 0.0], pitch, [0.0; 3]);
        self.rotate_about([0.0, 1.0, 0.0], yaw, [0.0; 3]);
        self.translate([0.0, 0.0, ahead]);
    }
    /// Draws a stand-in for the scope's picture where the game would show it, and gives how much of the
    /// lens that is, of 1, and how many pixels the lens has.
    pub fn show_lens(&mut self) -> Option<(f32, usize)> {
        let lens = self.lens.clone()?;
        let c = lens.corners;
        let d = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| a[i] - b[i]) };
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let (x, y) = (d(c[3], c[0]), d(c[1], c[0]));
        let n = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
        let (w, h) = (self.size[0] as f32, self.size[1] as f32);
        let (mut all, mut seen) = (0, 0);
        for j in 0..self.size[1] {
            for i in 0..self.size[0] {
                let ray = [(i as f32 + 0.5 - w / 2.0) / h * 2.0 * self.tan, (h / 2.0 - j as f32 - 0.5) / h * 2.0 * self.tan, -1.0];
                let far = dot(c[0], n) / dot(ray, n);
                if !(far > 0.0) {
                    continue;
                }
                let at = d(ray.map(|v| v * far), c[0]);
                let (u, v) = (dot(at, x) / dot(x, x) * 2.0 - 1.0, dot(at, y) / dot(y, y) * 2.0 - 1.0);
                if u * u + v * v > 0.95 {
                    continue;
                }
                all += 1;
                let n = j * self.size[0] + i;
                if lens.aimed || far / (1.0 + super::pip_scope::NEARER) <= self.depth[n] {
                    seen += 1;
                    self.rgb[n] = if (u * v) > 0.0 { [80, 230, 255] } else { [255, 240, 90] };
                }
            }
        }
        Some((seen as f32 / all.max(1) as f32, all))
    }
    /// A face seen from one side only, as an item's are.
    pub fn textured(&mut self, corners: [[f32; 3]; 4], uv: [[f32; 2]; 4], sprite: &str) {
        let p = corners.map(|c| at(&self.m, c));
        let (a, b): ([f32; 3], [f32; 3]) =
            (std::array::from_fn(|i| p[2][i] - p[0][i]), std::array::from_fn(|i| p[3][i] - p[1][i]));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        if n.iter().zip(p[0]).map(|(n, v)| n * v).sum::<f32>() < 0.0 {
            self.face(corners, uv, sprite, 0xFF_FFFF);
        }
    }
    fn face(&mut self, corners: [[f32; 3]; 4], uv: [[f32; 2]; 4], sprite: &str, tint: u32) {
        let p = corners.map(|c| at(&self.m, c));
        self.faces.push((sprite.to_owned(), p));
        let (a, b): ([f32; 3], [f32; 3]) =
            (std::array::from_fn(|i| p[1][i] - p[0][i]), std::array::from_fn(|i| p[2][i] - p[0][i]));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let len = n.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
        let shade = 0.55 + 0.45 * ((n[1] * 0.8 + n[0] * 0.3 + n[2] * 0.5) / len).abs();
        for t in [[0, 1, 2], [0, 2, 3]] {
            self.triangle(t.map(|i| (p[i], uv[i])), sprite, tint, shade);
        }
    }
}
impl BlockEntityDrawContext for Canvas {
    fn push(&mut self) {
        self.stack.push(self.m);
    }
    fn pop(&mut self) {
        self.m = self.stack.pop().expect("as many pushes");
    }
    fn translate(&mut self, by: [f32; 3]) {
        let mut t = ONE;
        t[12..15].copy_from_slice(&by);
        self.m = mul(&self.m, &t);
    }
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        self.translate(pivot);
        let len = axis.iter().map(|v| v * v).sum::<f32>().sqrt();
        let [x, y, z] = axis.map(|v| v / len);
        let (s, c) = degrees.to_radians().sin_cos();
        let t = 1.0 - c;
        let r = [
            t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0.,
            t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0.,
            t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0.,
            0., 0., 0., 1.,
        ];
        self.m = mul(&self.m, &r);
        self.translate(pivot.map(|v| -v));
    }
    fn scale(&mut self, by: [f32; 3]) {
        let mut s = ONE;
        (s[0], s[5], s[10]) = (by[0], by[1], by[2]);
        self.m = mul(&self.m, &s);
    }
    fn light(&self) -> u32 {
        self.light
    }
    fn set_light(&mut self, light: u32) {
        self.light = light;
    }
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
        let [u0, v0, u1, v1] = uv.map(|v| v / 16.0);
        self.face(corners, [[u0, v0], [u0, v1], [u1, v1], [u1, v0]], sprite, tint);
        true
    }
    fn model_part(&mut self, part: &ModelPart, sprite: &str, tint: u32) -> bool {
        for p in &part.polygons {
            let v = &p.vertices;
            let corners = std::array::from_fn(|i| v[i].pos.map(|c| c / 16.0));
            self.face(corners, std::array::from_fn(|i| [v[i].u, v[i].v]), sprite, tint);
        }
        true
    }
}

/// Pictures of one size side by side, `across` to a row, as a PNG.
pub fn sheet(path: &Path, pictures: &[Canvas], across: usize) {
    let [w, h] = pictures[0].size;
    let rows = pictures.len().div_ceil(across);
    let mut all = vec![0u8; w * across * h * rows * 3];
    for (n, p) in pictures.iter().enumerate() {
        for y in 0..h {
            for x in 0..w {
                let o = ((n / across * h + y) * w * across + n % across * w + x) * 3;
                all[o..o + 3].copy_from_slice(&p.rgb[y * w + x]);
            }
        }
    }
    let file = std::fs::File::create(path).expect("the picture's file");
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), (w * across) as u32, (h * rows) as u32);
    png.set_color(png::ColorType::Rgb);
    png.write_header().and_then(|mut w| w.write_image_data(&all)).expect("a picture");
}

impl super::ClientRenderState {
    /// The textures of a gun, an arm and the guns' shells, by the names they are drawn under.
    pub fn skins(
        &mut self,
        store: &crate::gunpack::store::GunPackStore,
        gun: &crate::gunpack::ResourceId,
    ) -> HashMap<String, DecodedTexture> {
        let mut out = HashMap::new();
        let display = self.assets.resolve_gun_display(store, gun).cloned();
        if let Some(t) = display.and_then(|d| d.texture.clone())
            && let Some(tex) = self.assets.get_texture(&t).cloned()
        {
            out.insert("gun".to_owned(), tex);
        }
        let skin = [200, 150, 120, 255].repeat(64 * 64);
        out.insert("arm".to_owned(), DecodedTexture { width: 64, height: 64, rgba: skin });
        out
    }

    /// The texture of an attachment, which then counts as loaded.
    pub fn scope_skin(&mut self, store: &crate::gunpack::store::GunPackStore, id: &crate::gunpack::ResourceId, out: &mut HashMap<String, DecodedTexture>) {
        let index = store.attachments_index.get(id);
        let display = index.and_then(|i| self.assets.attachment_displays.get(&i.display)).cloned();
        for t in display.iter().flat_map(|d| d.texture.iter()) {
            if let Some(tex) = self.assets.get_texture(t).cloned() {
                let sprite = super::world_atlas::attachment_skin(t);
                self.uploaded_hud_textures.insert(sprite.clone());
                out.insert(sprite, tex);
            }
        }
    }

    /// The held gun as its player sees it now.
    pub fn picture(
        &mut self,
        store: &crate::gunpack::store::GunPackStore,
        item: &crate::gun_fsm::item_state::GunItemState,
        skins: &HashMap<String, DecodedTexture>,
        ads: f32,
    ) -> Canvas {
        let mut canvas = Canvas::new([320, 200], crate::HORIZON_HAND_FOV_DEG);
        canvas.textures = skins.clone();
        canvas.look_from_aside();
        let display = self.assets.resolve_gun_display(store, &item.gun_id).cloned();
        let style = self.assets.ads_style(display.as_deref());
        let baked = self.get_or_bake_gun_model(store, &item.gun_id).cloned().expect("a model");
        self.anim_fsm.bind_model(&baked);
        let mounted = super::mounted::mounted_on(self, store, item);
        let fov = crate::hand_fov_scale(crate::model_fov(display.as_ref().map(|d| (d.model_fov, d.zoom_model_fov)), ads));
        let marks = super::first_person::render_first_person_gun(
            &mut canvas,
            &baked,
            &self.anim_fsm,
            Some("gun"),
            ads,
            1.2,
            [0.0; 2],
            false,
            0.0,
            (item.ammo_count, item.has_bullet_in_barrel),
            Some(("arm", false)),
            None,
            fov,
            &style,
            &mounted,
            None,
            None,
            &mut Default::default(),
        );
        canvas.lens = marks.pip_lens;
        canvas
    }
}
