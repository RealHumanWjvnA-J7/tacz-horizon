//! Original TaCZ `GunHudOverlay` 1-to-1 port using `DrawContext` and dynamic GUI sprites.

use mod_api::DrawContext;

use super::display_data::AmmoCountStyle;
use crate::gunpack::ResourceId;
use crate::gunpack::gun_data::FireMode;

/// Registered GUI layer ID for TaCZ's weapon HUD.
pub const GUN_HUD_LAYER_ID: &str = "tacz:gun_hud";

/// Dynamic GUI sprite IDs for TaCZ's extracted `textures/hud/` icons.
pub const FIRE_MODE_AUTO_SPRITE_ID: &str = "tacz:hud/fire_mode_auto";
pub const FIRE_MODE_BURST_SPRITE_ID: &str = "tacz:hud/fire_mode_burst";
pub const FIRE_MODE_SEMI_SPRITE_ID: &str = "tacz:hud/fire_mode_semi";
pub const HEAT_BAR_SPRITE_ID: &str = "tacz:hud/heat_bar";
pub const HEAT_BASE_SPRITE_ID: &str = "tacz:hud/heat_base";

/// Embedded bytes for the 5 TaCZ HUD icon PNGs (`assets/tacz/textures/hud/*.png`).
pub const HUD_ICON_ASSETS: [(&str, &[u8]); 5] = [
    (FIRE_MODE_AUTO_SPRITE_ID, include_bytes!("../../assets/tacz/textures/hud/fire_mode_auto.png")),
    (FIRE_MODE_BURST_SPRITE_ID, include_bytes!("../../assets/tacz/textures/hud/fire_mode_burst.png")),
    (FIRE_MODE_SEMI_SPRITE_ID, include_bytes!("../../assets/tacz/textures/hud/fire_mode_semi.png")),
    (HEAT_BAR_SPRITE_ID, include_bytes!("../../assets/tacz/textures/hud/heat_bar.png")),
    (HEAT_BASE_SPRITE_ID, include_bytes!("../../assets/tacz/textures/hud/heat_base.png")),
];

/// Returns the HUD sprite ID for a weapon's active fire mode.
pub fn fire_mode_sprite_id(mode: FireMode) -> &'static str {
    match mode {
        FireMode::Auto => FIRE_MODE_AUTO_SPRITE_ID,
        FireMode::Burst => FIRE_MODE_BURST_SPRITE_ID,
        FireMode::Semi | FireMode::Unknown => FIRE_MODE_SEMI_SPRITE_ID,
    }
}

/// Converts a gunpack HUD texture `ResourceId` (e.g. `tacz:gun/hud/ak47`) into
/// the dynamic texture `Identifier` string registered under the `tacz` mod namespace.
pub fn dynamic_hud_sprite_id(tex_id: &ResourceId) -> String {
    let clean_path = tex_id.path().trim_start_matches('/');
    format!("tacz:hud/{}/{}", tex_id.namespace(), clean_path)
}

/// Formats the current magazine ammo count in `NORMAL` (`02d`) or `PERCENT` (`%`) style.
pub fn format_ammo_count(ammo: u32, max_ammo: u32, style: AmmoCountStyle) -> String {
    match style {
        AmmoCountStyle::Normal => format!("{ammo:03}"),
        AmmoCountStyle::Percent => {
            let max = max_ammo.max(1);
            let pct = ((ammo as f32 / max as f32) * 100.0).round() as u32;
            format!("{pct:03}%")
        }
    }
}


/// Formats the reserve ammo count (`∞` when unlimited/creative, else 4-digit zero-padded).
pub fn format_reserve_ammo(reserve: u32, infinite: bool) -> String {
    if infinite {
        "∞".to_owned()
    } else {
        format!("{:04}", reserve.min(9999))
    }
}

/// Inputs required to render `GunHudOverlay`.
#[derive(Clone, Debug)]
pub struct GunHudDrawInput<'a> {
    pub ammo: u32,
    pub max_ammo: u32,
    pub reserve: u32,
    pub infinite_reserve: bool,
    /// It fires straight from the inventory.
    pub from_inventory: bool,
    /// Its ammo is counted on the gun and isn't real.
    pub dummy: bool,
    pub ammo_style: AmmoCountStyle,
    pub fire_mode: FireMode,
    pub hud_sprite: Option<(&'a str, u32, u32)>,
    pub has_hud_empty: bool,
    pub has_heat: bool,
    pub heat_ratio: f32,
    pub overheated: bool,
    pub fire_mode_sprite: Option<(&'a str, u32, u32)>,
    pub heat_base_sprite: Option<(&'a str, u32, u32)>,
    /// Client ticks, for what blinks.
    pub ticks: u64,
    /// How large the heat gauge is drawn: it grows with the heat.
    pub heat_scale: f32,
}

/// `GunHudOverlay` and `HeatBarOverlay`.
pub fn draw_gun_hud(draw: &mut dyn DrawContext, input: &GunHudDrawInput<'_>) {
    let [width, height] = draw.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let locked = input.has_heat && input.overheated;
    draw.fill([width - 75.0, height - 43.0, 1.0, 18.0], 0xFFFF_FFFF);

    let count = input.ammo.min(9999);
    let low = (count as f32) < input.max_ammo as f32 * 0.25 && count < 10;
    let colour = match (low || locked, input.from_inventory, input.dummy) {
        (true, ..) => 0xFFFF_5555,
        (_, true, true) => 0xFF55_FFFF,
        (_, true, false) => 0xFFFF_FF55,
        _ => 0xFFFF_FFFF,
    };
    let text = format_ammo_count(count, input.max_ammo, input.ammo_style);
    let wide = draw.text_width(&text) * 1.5;
    draw.text_scaled(&text, [width - 70.0, height - 43.0], colour, false, 1.5);
    if !input.from_inventory {
        let left = format_reserve_ammo(input.reserve, input.infinite_reserve);
        let colour = if input.dummy { 0xFF55_FFFF } else { 0xFFAA_AAAA };
        draw.text_scaled(&left, [width - 68.0 + wide, height - 43.0], colour, false, 0.8);
    }
    let version = concat!("26.4.1-", env!("CARGO_PKG_VERSION"));
    draw.text_scaled(version, [width - 70.0, height - 29.0], 0xFFAA_AAAA, true, 0.5);

    if let Some((id, w, h)) = input.hud_sprite {
        let red = (count == 0 || locked) && !input.has_hud_empty;
        let tint = if red { 0xFFFF_4D4D } else { 0xFFFF_FFFF };
        let at = [width - 117.0, height - 44.0, 39.0, 13.0];
        draw.sprite(id, [0.0, 0.0, w as f32, h as f32], at, Some(tint));
    }
    if let Some((id, w, h)) = input.fire_mode_sprite {
        let at = [(width - 68.5 + wide).floor(), height - 38.0, 10.0, 10.0];
        draw.sprite(id, [0.0, 0.0, w as f32, h as f32], at, None);
    }
    if input.has_heat {
        draw_heat(draw, input, locked);
    }
}

/// The gauge around the crosshair. It is drawn `heat_scale` times its size, about the middle.
fn draw_heat(draw: &mut dyn DrawContext, input: &GunHudDrawInput<'_>, locked: bool) {
    let [width, height] = draw.size();
    let s = input.heat_scale;
    let at = |x: f32, y: f32| [width / 2.0 + x * s, height / 2.0 + y * s];
    let heat = input.heat_ratio.clamp(0.0, 1.0);
    let blink = input.ticks % 20 < 10;
    let [x, y] = at(-30.0, 30.0);
    draw.fill([x, y, (heat * 60.0).floor() * s, 4.0 * s], heat_colour(heat, locked, blink));
    if let Some((id, w, h)) = input.heat_base_sprite {
        let tint = match (locked, blink) {
            (false, _) => 0xFFFF_FFFF,
            (true, true) => 0xFFFF_1A1A,
            (true, false) => 0xFFFF_FF1A,
        };
        let [x, y] = at(-64.0, -44.0);
        draw.sprite(id, [0.0, 0.0, w as f32, h as f32], [x, y, 128.0 * s, 128.0 * s], Some(tint));
    }
    let (text, colour) = if locked {
        ("!OVERHEAT!".to_owned(), if blink { 0xFFFF_0000 } else { 0xFFFF_FF00 })
    } else {
        (format!("{:.1}%", heat * 100.0), 0xFFFF_FFFF)
    };
    let half = (draw.text_width(&text) / 2.0).floor();
    draw.text_scaled(&text, at(-half, 38.0), colour, true, s);
}
/// White to yellow to red, see-through.
fn heat_colour(heat: f32, locked: bool, blink: bool) -> u32 {
    let mix = |a: u32, b: u32, t: f32| {
        let t = t.clamp(0.0, 1.0);
        let c = |s: u32| ((((a >> s) & 255) as f32 * (1.0 - t) + ((b >> s) & 255) as f32 * t) as u32) << s;
        0x9F00_0000 | c(16) | c(8) | c(0)
    };
    match heat {
        _ if locked && blink => 0x9FFF_0000,
        _ if locked => 0x9FFF_FF00,
        h if h < 0.4 => 0x9FFF_FFFF,
        h if h <= 0.65 => mix(0xFF_FFFF, 0xFF_FF00, h * 4.0 - 1.6),
        h => mix(0xFF_FF00, 0xFF_0000, (h - 0.65) / 0.35),
    }
}
/// How large the gauge is a tick later.
pub fn heat_scale(now: f32, heat: f32) -> f32 {
    let to = heat.clamp(0.0, 1.0) / 8.0 + 0.75;
    let next = match now {
        n if n < to => n + 0.05,
        n if n > to => n - 0.025,
        n => n,
    };
    if next > to - 0.03 && next < to + 0.055 { to } else { next }
}

/// Tracks the active bottom kill-streak counter (`KillAmountOverlay` from TaCZ 1.2.0).
#[derive(Clone, Copy, Debug, Default)]
pub struct KillStreakState {
    pub count: u32,
    pub last_kill_ms: i64,
}

impl KillStreakState {
    /// Records a kill at `now_ms`, extending the streak if the previous kill is within `duration_ms`.
    pub fn record_kill(&mut self, now_ms: i64, duration_ms: i64) {
        if duration_ms > 0
            && self.last_kill_ms > 0
            && now_ms.saturating_sub(self.last_kill_ms) <= duration_ms
        {
            self.count = self.count.saturating_add(1);
        } else {
            self.count = 1;
        }
        self.last_kill_ms = now_ms;
    }

    /// Formats the kill streak matching original `KillAmountOverlay` (`☠ x 01`..`☠ x 09`, `☠ x 10`+).
    pub fn format_text(&self) -> String {
        if self.count < 10 {
            format!("☠ x 0{}", self.count)
        } else {
            format!("☠ x {}", self.count)
        }
    }

    /// Fade alpha (`0..=255`) matching original `KillAmountOverlay`: solid for the first 2/3 of
    /// `duration_ms`, then linearly fading down to `15` over the final 1/3.
    pub fn alpha(&self, now_ms: i64, duration_ms: i64) -> Option<u8> {
        if self.count == 0 || self.last_kill_ms <= 0 || duration_ms <= 0 {
            return None;
        }
        let elapsed = now_ms.saturating_sub(self.last_kill_ms);
        if elapsed > duration_ms {
            return None;
        }
        let fade_start = duration_ms as f64 / 3.0 * 2.0;
        let alpha = if (elapsed as f64) <= fade_start {
            255
        } else {
            let denom = (duration_ms as f64 - fade_start).max(1.0);
            255 - (((elapsed as f64 - fade_start) / denom) * 240.0) as i32
        };
        Some(alpha.clamp(15, 255) as u8)
    }

    /// Packed `0xAARRGGBB` tint using TaCZ's `hsvToRgb((1 - min(count / 30, 1)) * 0.15, 0.75, 1.0)`.
    pub fn color_argb(&self, now_ms: i64, duration_ms: i64) -> Option<u32> {
        let a = self.alpha(now_ms, duration_ms)?;
        let hue = (1.0 - (self.count as f32 / 30.0).min(1.0)) * 0.15;
        let rgb = hsv_to_rgb(hue, 0.75, 1.0);
        Some(((a as u32) << 24) | rgb)
    }
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let i = h6.floor() as i32;
    let f = h6 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    (((r * 255.0).round() as u32).clamp(0, 255) << 16)
        | (((g * 255.0).round() as u32).clamp(0, 255) << 8)
        | ((b * 255.0).round() as u32).clamp(0, 255)
}

/// Draws the original TaCZ `KillAmountOverlay` (`☠ x 01`...) centered above the hotbar.
pub fn draw_kill_amount(
    draw: &mut dyn DrawContext,
    now_ms: i64,
    streak: &KillStreakState,
    duration_seconds: f32,
) {
    let duration_ms = (duration_seconds.max(0.0) as f64 * 1000.0).round() as i64;
    let Some(argb) = streak.color_argb(now_ms, duration_ms) else {
        return;
    };
    let [width, height] = draw.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let text = streak.format_text();
    let x = (width - draw.text_width(&text) / 2.0).floor() / 2.0;
    draw.text_scaled(&text, [x, height - 45.5], argb, true, 0.5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_normal_and_percent_ammo_counts() {
        assert_eq!(format_ammo_count(7, 30, AmmoCountStyle::Normal), "007");
        assert_eq!(format_ammo_count(30, 30, AmmoCountStyle::Normal), "030");
        assert_eq!(format_ammo_count(15, 30, AmmoCountStyle::Percent), "050%");
        assert_eq!(format_ammo_count(30, 30, AmmoCountStyle::Percent), "100%");
        assert_eq!(format_reserve_ammo(120, false), "0120");
        assert_eq!(format_reserve_ammo(0, true), "∞");
    }

    #[test]
    fn the_heat_gauge_grows_and_turns_red() {
        let mut s = 0.25;
        (0..30).for_each(|_| s = heat_scale(s, 1.0));
        assert_eq!(s, 0.875);
        assert_eq!(heat_colour(0.2, false, true), 0x9FFF_FFFF);
        assert_eq!(heat_colour(0.65, false, true), 0x9FFF_FF00);
        assert_eq!(heat_colour(1.0, false, true), 0x9FFF_0000);
        assert_ne!(heat_colour(0.5, true, true), heat_colour(0.5, true, false));
    }
    #[test]
    fn kill_streak_increments_resets_and_fades() {
        let mut ks = KillStreakState::default();
        assert_eq!(ks.alpha(1_000, 3_000), None);

        ks.record_kill(1_000, 3_000);
        assert_eq!(ks.count, 1);
        assert_eq!(ks.format_text(), "☠ x 01");
        assert_eq!(ks.alpha(2_900, 3_000), Some(255));
        let late = ks.alpha(3_500, 3_000).unwrap();
        assert!(late < 255 && late >= 15);
        assert_eq!(ks.alpha(4_001, 3_000), None);

        // Within combo window -> increments streak
        ks.record_kill(3_000, 3_000);
        assert_eq!(ks.count, 2);
        assert_eq!(ks.format_text(), "☠ x 02");

        // After window expires -> resets to 1
        ks.record_kill(7_000, 3_000);
        assert_eq!(ks.count, 1);

        // Double-digit formatting drops leading zero
        for t in 1..10 {
            ks.record_kill(7_000 + t * 100, 3_000);
        }
        assert_eq!(ks.count, 10);
        assert_eq!(ks.format_text(), "☠ x 10");
        assert!(ks.color_argb(8_000, 3_000).is_some());
    }
}
