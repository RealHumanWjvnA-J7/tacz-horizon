//! The attachment tooltip, as TaCZ's `ClientAttachmentItemTooltip` (GPL-3.0): what the thing does,
//! and with Shift held the guns that take it.

use std::sync::Arc;

use mod_api::{
    ClientHost, ItemKey, ItemPart, ItemStack, Text, TooltipComponentDrawEvent,
    TooltipComponentEvent, TooltipEvent,
    text::{TextContent, TextStyle},
};

use crate::client_render::slot_icon::{SlotKind, dynamic_slot_sprite_id, slot_texture_for};
use crate::gun_fsm::item_state::{
    GunItemState, read_attachment_from_stack, read_attachment_id_from_stack, write_gun_request,
};
use crate::gunpack::ResourceId;
use crate::gunpack::item_data::AttachmentType;
use crate::runtime::TaczRuntime;
use crate::workshop::fits;

/// Dark-gray advanced tooltip ID line matching `TooltipEvent.java:35-37` (`F3+H`).
pub const ADVANCED_ID_TOOLTIP_COLOR: u32 = 0xFF55_5555;

/// Formats `GunId: "tacz:ak47"` / `AmmoId: "..."` / `AttachmentId: "..."` / `BlockId: "..."`.
#[inline]
pub fn format_advanced_id_tooltip(key: &str, id: &ResourceId) -> String {
    format!("{key}: \"{id}\"")
}

/// The id of what is in a stack, for those who have the game's advanced tooltips on.
fn id_line(host: &dyn ClientHost, key: &str, id: &ResourceId) -> Option<(String, u32)> {
    (crate::config::TACZ_IDS.get() && host.gui_options().advanced_item_tooltips)
        .then(|| (format_advanced_id_tooltip(key, id), ADVANCED_ID_TOOLTIP_COLOR))
}

/// An ammo stack's own line.
#[derive(Clone)]
pub struct AmmoTip;
#[mod_api::horizon_part]
impl ItemPart for AmmoTip {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        if let Some((line, colour)) = crate::gun_fsm::item_state::read_ammo_id_from_stack(event.stack)
            .and_then(|id| id_line(host, "AmmoId", &id))
        {
            event.lines.push((Text::literal(line), colour));
        }
    }
}

const PER_ROW: usize = 16;

/// The game's name for the key that opens the refit screen.
const REFIT_ACTION: &str = "key.tacz.refit";

#[derive(Clone)]
pub struct AttachmentTip {
    pub runtime: Arc<TaczRuntime>,
    pub gun_key: ItemKey,
}

struct Tip {
    lines: Vec<(String, u32)>,
    guns: Vec<ResourceId>,
}

fn tr(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).or_else(|| crate::gunpack::lang::translate(key)).unwrap_or_else(|| key.to_owned())
}

fn shift(host: &dyn ClientHost) -> bool {
    host.is_key_down("key.keyboard.left.shift") || host.is_key_down("key.keyboard.right.shift")
}

impl AttachmentTip {
    fn tip(&self, host: &dyn ClientHost, stack: &ItemStack) -> Option<Tip> {
        let id = read_attachment_id_from_stack(stack)?;
        let store = self.runtime.store.load_full();
        let index = store.attachments_index.get(&id)?;
        let kind = index.attachment_type;
        let mut lines = Vec::new();
        const GREY: u32 = 0xFFAA_AAAA;
        if index.builtin {
            // The translation colours itself with a code the text drawing here doesn't know.
            let text = tr(host, "tooltip.tacz.attachment.builtin");
            lines.push((text.trim_start_matches("§9").to_owned(), 0xFF55_55FF));
        }
        if let Some(key) = &index.tooltip {
            lines.extend(tr(host, key).split('\n').map(|l| (l.to_owned(), GREY)));
        }
        let data = store.attachments_data.get(&index.data);
        if data.is_some_and(|d| d.recoil_push.is_some()) {
            lines.push((tr(host, "tooltip.tacz.attachment.recoil_push"), 0xFF55_FFFF));
        }
        for (v, name) in [
            (data.and_then(|d| d.flash_hider), "flash_hider"),
            (data.and_then(|d| d.smoke_hider), "smoke_hider"),
        ] {
            let Some(v) = v.map(|v| v.0).filter(|v| *v != 1.0) else { continue };
            let (way, colour) = if v < 1.0 { ("decrease", 0xFF55_FF55) } else { ("increase", 0xFFFF_5555) };
            lines.push((tr(host, &format!("tooltip.tacz.attachment.{name}.{way}")), colour));
        }
        if let Ok(cr) = self.runtime.client_render.lock()
            && let Some(display) = cr.assets.attachment_displays.get(&index.display)
        {
            let own = display.laser.as_ref().map(|l| {
                let hex = l.default_color.trim_start_matches('#').trim_start_matches("0x");
                u32::from_str_radix(hex, 16).unwrap_or(0xFF_0000)
            });
            let laser = read_attachment_from_stack(stack).and_then(|a| a.laser_color).or(own);
            if let Some(rgb) = laser {
                let text = tr(host, "tooltip.tacz.attachment.laser.color");
                lines.push((text.replace("%s", &format!("#{rgb:06X}")), 0xFF00_0000 | rgb));
            }
            if kind == AttachmentType::Scope && !display.zoom.is_empty() {
                let zoom: Vec<String> = display.zoom.iter().map(|z| format!("x{z:?}")).collect();
                lines.push((tr(host, "tooltip.tacz.attachment.zoom").replace("%s", &zoom.join(", ")), 0xFFFF_AA00));
            }
        }
        if let (AttachmentType::ExtendedMag, Some(level @ 1..=3)) = (kind, data.map(|d| d.extended_mag_level)) {
            let colour = [GREY, 0xFF55_55FF, 0xFFFF_55FF][level as usize - 1];
            lines.push((tr(host, &format!("tooltip.tacz.attachment.extended_mag_level_{level}")), colour));
        }
        if let Some(data) = data {
            lines.extend(crate::client_render::stats::effects(data).into_iter().map(|(k, c)| (tr(host, &k), c)));
        }
        lines.extend(id_line(host, "AttachmentId", &id));
        let mut guns: Vec<(i32, ResourceId)> = store
            .guns_index
            .iter()
            .filter(|(gun, _)| fits(&store, gun, &id, kind))
            .map(|(gun, i)| (i.sort as i32, gun.clone()))
            .collect();
        guns.sort();
        Some(Tip { lines, guns: guns.into_iter().map(|(_, g)| g).collect() })
    }
}

/// A gun's tooltip, as TaCZ's `ClientGunTooltip`: its rounds, damage and what else it does.
#[derive(Clone)]
pub struct GunTip {
    pub runtime: Arc<TaczRuntime>,
}

#[mod_api::horizon_part]
impl ItemPart for GunTip {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        let store = self.runtime.store.load_full();
        // One not yet held is told as the gun it will be.
        let item = GunItemState::read_from_stack(event.stack).or_else(|| {
            let id = store.normalize_gun_id(&GunItemState::read_requested_gun_id(event.stack)?)?;
            let gun = store.get_gun_data(&id)?;
            Some(GunItemState::new_for_gun(id, gun))
        });
        let Some(item) = item else { return };
        let (Some(gun), Some(index)) = (store.get_gun_data(&item.gun_id), store.guns_index.get(&item.gun_id)) else {
            return;
        };
        let display = self.runtime.client_render.lock().ok().and_then(|cr| {
            cr.assets.gun_displays.get(&index.display).cloned()
        });
        let key = Text::new(TextContent::Keybind(REFIT_ACTION.to_owned()));
        let key = host.text_string(&key).map_or_else(|_| "Z".to_owned(), |k| k.to_uppercase());
        let lines = crate::client_render::stats::gun_tooltip(
            gun, index, &item, &store, display.as_deref(), &key, &|k| tr(host, k),
        );
        for parts in lines {
            let first = parts.first().map_or(0xFFFF_FFFF, |p| p.1);
            let line = parts.into_iter().fold(Text::literal(""), |line, (text, colour)| {
                let mut style = TextStyle::default();
                style.color = Some(format!("#{:06X}", colour & 0xFF_FFFF));
                line.append(Text::literal(text).with_style(style))
            });
            event.lines.push((line, first));
        }
        if let Some((line, colour)) = id_line(host, "GunId", &item.gun_id) {
            event.lines.push((Text::literal(line), colour));
        }
    }
}

#[mod_api::horizon_part]
impl ItemPart for AttachmentTip {
    fn tooltip_component(&self, host: &dyn ClientHost, event: &mut TooltipComponentEvent<'_>) -> Option<[f32; 2]> {
        let tip = self.tip(host, event.stack)?;
        // The API cannot measure text here; six pixels a letter covers the game's font.
        let width = |s: &str| s.chars().count() as f32 * 6.0;
        let mut w = tip.lines.iter().map(|l| width(&l.0)).fold(0.0, f32::max);
        let mut h = tip.lines.len() as f32 * 10.0;
        if shift(host) {
            w = w.max(width(&tr(host, "tooltip.tacz.attachment.yaw.support")) + 4.0);
            w = w.max(tip.guns.len().min(PER_ROW) as f32 * 16.0 + 4.0);
            h += 15.0 + tip.guns.len().div_ceil(PER_ROW).max(1) as f32 * 18.0;
        } else {
            w = w.max(width(&tr(host, "tooltip.tacz.attachment.yaw.shift")));
            h += 10.0;
        }
        Some([w, h])
    }

    fn tooltip_component_draw(&self, host: &dyn ClientHost, event: &mut TooltipComponentDrawEvent<'_>) {
        let Some(tip) = self.tip(host, event.stack) else { return };
        let [x, mut y] = event.origin;
        for (line, colour) in &tip.lines {
            event.draw.text(line, [x, y], *colour, true);
            y += 10.0;
        }
        if !shift(host) {
            event.draw.text(&tr(host, "tooltip.tacz.attachment.yaw.shift"), [x, y + 2.0], 0xFF9E_9E9E, true);
            return;
        }
        event.draw.fill([x, y + 1.0, event.size[0], 11.0], 0x8F00_B0FF);
        event.draw.text(&tr(host, "tooltip.tacz.attachment.yaw.support"), [x + 2.0, y + 3.0], 0xFFE3_F2FD, true);
        let store = self.runtime.store.load_full();
        let Ok(cr) = self.runtime.client_render.lock() else { return };
        for (i, gun) in tip.guns.iter().enumerate() {
            let Some(mut stack) = ItemStack::new(self.gun_key, 1) else { continue };
            write_gun_request(Some(host), &mut stack, gun);
            let at = [x + (i % PER_ROW) as f32 * 16.0 + 2.0, y + 15.0 + (i / PER_ROW) as f32 * 18.0];
            if let Some(sprite) = slot_texture_for(SlotKind::Gun, &stack, &store, &cr).map(|t| dynamic_slot_sprite_id(&t))
                && let Some(&(w, h)) = cr.hud_texture_dims.get(&sprite)
            {
                event.draw.sprite(&sprite, [0.0, 0.0, w as f32, h as f32], [at[0], at[1], 16.0, 16.0], None);
            }
        }
    }
}
