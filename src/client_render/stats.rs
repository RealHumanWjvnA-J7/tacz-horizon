//! The refit screen's bars: what the gun is by itself and what its attachments make of it
//! (`GunPropertyDiagrams` and each modifier's `getPropertyDiagramsData`).

use crate::gun_fsm::attachment_cache::{AttachmentCacheProperty, MAX_EFFECTIVE_RANGE_DISPLAY};
use crate::gun_fsm::item_state::GunItemState;
use crate::gun_fsm::reload_bolt::effective_max_ammo;
use crate::gunpack::gun_data::{BoltType, FireMode, GunData};
use crate::gunpack::store::GunPackStore;

/// Rows under the fire mode.
pub const ROWS: usize = 18;

/// One bar.
#[derive(Clone, Debug, PartialEq)]
pub struct StatRow {
    /// After `gui.tacz.gun_refit.property_diagrams.`.
    pub key: &'static str,
    pub text: String,
    /// How much of the bar the gun fills by itself, and how much its attachments add or take.
    pub own: f64,
    pub change: f64,
    /// Whether the change is for the better. None when there is none.
    pub better: Option<bool>,
}

/// How a number is written: its digits after the point, what goes before and after it, and a
/// factor for it.
#[derive(Clone, Copy)]
struct Form(usize, &'static str, &'static str, f64);

fn row(key: &'static str, own: f64, now: f64, full: f64, more_is_better: bool, form: Form) -> StatRow {
    let Form(digits, before, after, times) = form;
    let change = now - own;
    let write = |v: f64, sign: bool| {
        let v = v * times;
        if sign { format!("{v:+.digits$}") } else { format!("{v:.digits$}") }
    };
    let mut text = format!("{before}{}{after}", write(now, false));
    if change != 0.0 {
        let unit = if after == "%" { "%" } else { "" };
        text += &format!(" ({}{unit})", write(change, true));
    }
    StatRow {
        key,
        text,
        own: (own / full).clamp(0.0, 1.0),
        change: (change / full).min(1.0),
        better: (change != 0.0).then_some((change > 0.0) == more_is_better),
    }
}

pub fn rows(gun: &GunData, item: &GunItemState, store: &GunPackStore) -> Vec<StatRow> {
    let mut bare = item.clone();
    bare.attachments.clear();
    let now = AttachmentCacheProperty::recompute(gun, item, store);
    let own = AttachmentCacheProperty::recompute(gun, &bare, store);
    let chambered = u32::from(item.has_bullet_in_barrel && gun.bolt != BoltType::OpenBolt);
    let holds = |i: &GunItemState| f64::from(effective_max_ammo(gun, i, Some(store)) + chambered);
    let mut capacity = row(
        "ammo_capacity",
        holds(&bare),
        holds(item).max(holds(&bare)),
        100.0,
        true,
        Form(0, "", "", 1.0),
    );
    if gun.reload.fed_from_inventory() {
        capacity = StatRow { text: "INV".into(), own: 1.0, change: 0.0, better: None, ..capacity };
    }
    let two = Form(2, "", "", 1.0);
    let secs = Form(2, "", "s", 1.0);
    let percent = Form(1, "", "%", 100.0);
    let n = |v: f32| f64::from(v);
    let more = crate::config::BULLET_SPEED.get();
    let reach = |c: &AttachmentCacheProperty, none: f32| {
        let steps = gun.bullet.extra_damage.as_ref().map_or(0, |e| e.damage_adjust.len());
        n(if steps == 0 { none } else { c.effective_range }.min(MAX_EFFECTIVE_RANGE_DISPLAY))
    };
    let burst = gun.burst_data.unwrap_or_default().bpm.max(1);
    let rpm = |c: &AttachmentCacheProperty| {
        f64::from(if item.fire_mode == FireMode::Burst { burst } else { c.rpm })
    };
    let spread = |key, stance| row(key, n(own.spread(stance)), n(now.spread(stance)), 10.0, false, two);
    let aim = |c: &AttachmentCacheProperty| n((1.0 - c.spread("aim")).clamp(0.0, 1.0));
    let recoil = |key, now: &crate::gun_fsm::attachment_cache::RecoilCache| {
        row(key, n(now.base), now.eval(n(now.base)), 5.0, false, two)
    };
    vec![
        capacity,
        row("sprint_time", n(gun.sprint_time), n(gun.sprint_time), 0.5, false, secs),
        row("ads", n(own.ads_time), n(now.ads_time), 0.5, false, secs),
        row(
            "ammo_speed",
            n(own.ammo_speed * more),
            n(now.ammo_speed * more),
            n(600.0 * more),
            true,
            Form(0, "", "m/s", 1.0),
        ),
        row("armor_ignore", n(own.armor_ignore), n(now.armor_ignore), 1.0, true, percent),
        row("damage", n(own.damage), n(now.damage), 50.0, true, two),
        row(
            "effective_range",
            reach(&own, 0.0),
            reach(&now, now.effective_range),
            100.0,
            true,
            Form(1, "", "m", 1.0),
        ),
        row(
            "head_shot",
            n(own.head_shot_multiplier),
            n(now.head_shot_multiplier),
            5.0,
            true,
            Form(2, "x", "", 1.0),
        ),
        spread("hipfire_inaccuracy", "stand"),
        spread("sneak_inaccuracy", "sneak"),
        spread("lie_inaccuracy", "lie"),
        row("aim_inaccuracy", aim(&own), aim(&now), 1.0, true, percent),
        row("knockback", n(own.knockback), n(now.knockback), 1.0, true, two),
        row("pierce", f64::from(own.pierce), f64::from(now.pierce), 5.0, true, Form(0, "", "", 1.0)),
        recoil("pitch", &now.recoil_pitch),
        recoil("yaw", &now.recoil_yaw),
        row("rpm", rpm(&own), rpm(&now), 1200.0, true, Form(0, "", "rpm", 1.0)),
        row("weight", n(own.weight), n(now.weight), 20.0, false, Form(2, "", "kg", 1.0)),
    ]
}

/// `%s` in a translation.
fn fill(text: &str, with: &str) -> String {
    text.replacen("%s", with, 1)
}
/// At most `digits` digits after the point, without zeros at the end (Java's `#.##`).
fn short(v: f64, digits: usize) -> String {
    let text = format!("{v:.digits$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".to_owned() } else { text.to_owned() }
}

/// The lines of a gun's tooltip, each in parts with their colours (`ClientGunTooltip`). `tr`
/// translates a key. The parts the item hides are left out (`GunTooltipPart`).
pub fn gun_tooltip(
    gun: &GunData,
    index: &crate::gunpack::gun_data::GunIndex,
    item: &GunItemState,
    store: &GunPackStore,
    display: Option<&crate::client_render::display_data::GunDisplay>,
    refit_key: &str,
    tr: &dyn Fn(&str) -> String,
) -> Vec<Vec<(String, u32)>> {
    use crate::client_render::display_data::{AmmoCountStyle, DamageStyle};
    const GREY: u32 = 0xFFAA_AAAA;
    const DARK: u32 = 0xFF77_7777;
    const GOLD: u32 = 0xFFFF_AA00;
    const AQUA: u32 = 0xFF55_FFFF;
    const YELLOW: u32 = 0xFFFF_FF55;
    let shows = |part: u32| item.hide_tooltip_part & (1 << part) == 0;
    let mut out: Vec<Vec<(String, u32)>> = Vec::new();
    if let Some(key) = index.tooltip.as_ref().filter(|_| shows(0)) {
        // TaCZ breaks it at 300 pixels; the letters of the game's font are about 6 wide.
        let mut lines = vec![String::new()];
        for word in tr(key).split_whitespace() {
            let line = lines.last_mut().expect("there is one");
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > 50 {
                lines.push(word.to_owned());
            } else {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
        }
        out.extend(lines.into_iter().take(3).map(|l| vec![(l, GREY)]));
    }
    if shows(1) {
        out.push(vec![(crate::gunpack::lang::ammo_name(gun.ammo.namespace(), gun.ammo.path()), GOLD)]);
        let chambered = u32::from(item.has_bullet_in_barrel && gun.bolt != BoltType::OpenBolt);
        let (now, most) = (item.ammo_count + chambered, effective_max_ammo(gun, item, Some(store)) + chambered);
        let mut count = match display.map(|d| d.ammo_count_style) {
            Some(AmmoCountStyle::Percent) => {
                format!("{:.0}%", 100.0 * f64::from(now) / f64::from(most.max(1)))
            }
            _ => format!("{now}/{most}"),
        };
        if item.uses_dummy_ammo() {
            count += &format!(" ({})", item.dummy_ammo);
        }
        out.push(vec![if gun.reload.fed_from_inventory() {
            (tr("tooltip.tacz.gun.inventory_mode"), YELLOW)
        } else {
            (count, DARK)
        }]);
    }
    let c = AttachmentCacheProperty::recompute(gun, item, store);
    if shows(2) {
        // TaCZ has the levels of guns written down but gives none.
        out.push(vec![(tr("tooltip.tacz.gun.level"), DARK), ("0 (MAX)".to_owned(), 0xFFAA_00AA)]);
        let kind = tr(&format!("tacz.type.{}.name", index.gun_type));
        out.push(vec![(tr("tooltip.tacz.gun.type"), DARK), (kind, AQUA)]);
        let damage = f64::from(c.damage);
        let mut value = short(damage, 2);
        if c.bullet_amount > 1 && display.is_some_and(|d| d.damage_style == DamageStyle::PerProjectile) {
            value += &format!(" ({}x{})", short(damage / f64::from(c.bullet_amount), 2), c.bullet_amount);
        }
        if c.explosion.explode {
            let blast = f64::from(c.explosion.damage * crate::config::DAMAGE_MULTIPLIER.get());
            value += &format!(" + {}{}", short(blast, 2), tr("tooltip.tacz.gun.explosion"));
        }
        out.push(vec![(tr("tooltip.tacz.gun.damage"), DARK), (value, AQUA)]);
    }
    if shows(3) {
        let percent = |v: f64, digits| format!("{}%", short(v * 100.0, digits));
        let (armor, head) = match gun.bullet.extra_damage {
            Some(_) => (f64::from(c.armor_ignore).clamp(0.0, 1.0), f64::from(c.head_shot_multiplier)),
            None => (0.0, 1.0),
        };
        let line = |key: &str, v: String| fill(&tr(&format!("tooltip.tacz.gun.{key}")), &v);
        out.push(vec![(line("armor_ignore", percent(armor, 2)), GOLD)]);
        out.push(vec![(line("head_shot_multiplier", percent(head, 2)), GOLD)]);
        let slower = -f64::from(crate::config::DEFAULT_WEIGHT_SPEED_MULTIPLIER) * f64::from(c.weight);
        out.push(vec![(line("movement_speed", percent(slower, 1)), 0xFFFF_5555)]);
    }
    if shows(4) {
        out.push(vec![(fill(&tr("tooltip.tacz.gun.tips"), refit_key), YELLOW)]);
    }
    out
}

/// What an attachment's tooltip says it does, as a translation key and a colour
/// (`JsonProperty.initComponents`). Each is tried on a number of an ordinary gun.
pub fn effects(data: &crate::gunpack::item_data::AttachmentData) -> Vec<(String, u32)> {
    use crate::gun_fsm::attachment_cache::aggregate_numeric;
    use crate::gunpack::item_data::ModifierValue;
    const GOOD: u32 = 0xFF55_FF55;
    const BAD: u32 = 0xFFFF_5555;
    let mut out: Vec<(String, u32)> = Vec::new();
    let mut say = |name: &str, change: f64, more_is_better: bool| {
        if change != 0.0 {
            let way = if change > 0.0 { "increase" } else { "decrease" };
            let colour = if (change > 0.0) == more_is_better { GOOD } else { BAD };
            out.push((format!("tooltip.tacz.attachment.{name}.{way}"), colour));
        }
    };
    let on = |m: &ModifierValue, usual: f64| aggregate_numeric(usual, &[m]) - usual;
    let plus = |v: Option<f32>| v.map(|v| ModifierValue::plus(f64::from(v)));

    if let Some(m) = data.ads.clone().or(plus(data.ads_addend)) {
        say("ads", on(&m, 0.2), false);
    }
    for (m, name, usual) in [
        (&data.ammo_speed, "ammo_speed", 300.0),
        (&data.armor_ignore, "armor_ignore", 0.5),
        (&data.damage, "damage", 9.0),
        (&data.effective_range, "effective_range", 25.0),
        (&data.head_shot, "head_shot", 2.0),
    ] {
        if let Some(m) = m {
            say(name, on(m, usual), true);
        }
    }
    if let Some(m) = &data.knockback {
        say("knockback", on(m, 0.2), true);
    }
    if let Some(m) = &data.pierce {
        say("pierce", on(m, 5.0).round(), true);
    }
    // TaCZ's two keys for a spread are crossed: the one named `increase` says the aim got better.
    for (m, name) in [
        (data.inaccuracy.clone().or(plus(data.inaccuracy_addend)), "inaccuracy"),
        (data.aim_inaccuracy.clone(), "aim_inaccuracy"),
        (data.sneak_inaccuracy.clone(), "sneak_inaccuracy"),
        (data.lie_inaccuracy.clone(), "lie_inaccuracy"),
    ] {
        if let Some(m) = m {
            say(name, -on(&m, 5.0), true);
        }
    }
    let [pitch, yaw] = match (&data.recoil, data.recoil_modifier) {
        (Some(r), _) => [r.pitch.clone(), r.yaw.clone()],
        (None, Some(old)) => [old.pitch, old.yaw].map(|share| {
            Some(ModifierValue { percent: f64::from(share), ..ModifierValue::default() })
        }),
        (None, None) => [None, None],
    };
    for (m, name) in [(pitch, "pitch"), (yaw, "yaw")] {
        if let Some(m) = m {
            say(name, on(&m, 1.0), false);
        }
    }
    if let Some(m) = &data.rpm {
        say("rpm", on(m, 300.0).round(), true);
    }
    if let Some(s) = &data.silence {
        let m = s.distance.clone().unwrap_or(ModifierValue::plus(f64::from(s.distance_addend)));
        say("sound_distance", on(&m, f64::from(crate::config::DEFAULT_GUN_FIRE_SOUND_DISTANCE)).round(), false);
    }
    if let Some(m) = data.weight_modifier.clone().or(plus(Some(data.weight))) {
        say("weight", on(&m, 0.2), false);
    }
    if let Some(m) = data.movement_speed {
        say("movement_speed", f64::from(m.base), true);
        say("aim_speed", f64::from(m.aim), true);
        say("reload_speed", f64::from(m.reload), true);
    }
    let mut flat = |is: bool, name: &str, colour: u32| {
        if is {
            out.push((format!("tooltip.tacz.attachment.{name}"), colour));
        }
    };
    flat(data.silence.as_ref().is_some_and(|s| s.use_silence_sound), "silence", GOOD);
    flat(data.ignite.is_some_and(|i| i.ignite_entity), "ignite.entity", GOOD);
    flat(data.ignite.is_some_and(|i| i.ignite_block), "ignite.block", GOOD);
    flat(data.explosion.as_ref().is_some_and(|e| e.explode), "explosion", 0xFFFF_AA00);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gun_fsm::item_state::AttachmentStack;
    use crate::gunpack::ResourceId;
    use crate::gunpack::item_data::{AttachmentData, AttachmentType};
    use serde_json::json;

    #[test]
    fn a_row_tells_the_gun_from_its_attachments() {
        let gun: GunData = serde_json::from_value(json!({
            "ammo": "tacz:9mm", "ammo_amount": 20, "extended_mag_ammo_amount": [30, 40, 50],
            "fire_mode": ["semi"], "bolt": "closed_bolt", "weight": 2, "inaccuracy": { "aim": 0.4 },
            "recoil": { "pitch": [{ "time": 0, "value": [-2, 1] }] },
            "bullet": { "damage": 10, "speed": 100 }
        }))
        .unwrap();
        let data: AttachmentData = serde_json::from_value(json!({
            "extended_mag_level": 2, "weight": 1, "damage": { "multiplier": 0.5 },
            "aim_inaccuracy": { "multiplier": 0.5 }, "recoil": { "pitch": { "percent": -0.5 } }
        }))
        .unwrap();
        let mut store = GunPackStore::default();
        let id = ResourceId::parse("tacz:mag").unwrap();
        store.attachments_data.insert(id.clone(), data.clone());
        let mut item = GunItemState::new_for_gun(ResourceId::parse("tacz:g").unwrap(), &gun);
        item.install_attachment(AttachmentType::ExtendedMag, AttachmentStack::new(id));
        let all = rows(&gun, &item, &store);
        assert_eq!(all.len(), ROWS);
        let of = |key: &str| {
            let r = all.iter().find(|r| r.key == key).unwrap();
            (&*r.text, r.better)
        };
        assert_eq!(of("ammo_capacity"), ("41 (+20)", Some(true)));
        assert_eq!(of("damage"), ("5.00 (-5.00)", Some(false)));
        assert_eq!(of("weight"), ("3.00kg (+1.00)", Some(false)));
        assert_eq!(of("aim_inaccuracy"), ("80.0% (+20.0%)", Some(true)));
        assert_eq!(of("pitch"), ("1.00 (-1.00)", Some(true)));
        let speed = format!("{:.0}m/s", 100.0 * crate::config::BULLET_SPEED.get());
        assert_eq!(of("ammo_speed"), (&*speed, None));
        assert_eq!(of("effective_range").0, "1024.0m (+1024.0)");

        let index = serde_json::from_value(json!({
            "name": "n", "display": "tacz:d", "data": "tacz:d", "type": "pistol", "tooltip": "words"
        }))
        .unwrap();
        let long = "word ".repeat(60);
        let tr = |k: &str| match k {
            "words" => long.clone(),
            "tooltip.tacz.gun.tips" | "tooltip.tacz.gun.armor_ignore" | "tooltip.tacz.gun.movement_speed" => "%s!".into(),
            other => other.rsplit('.').next().unwrap().to_owned(),
        };
        let text = |item: &GunItemState| -> Vec<String> {
            gun_tooltip(&gun, &index, item, &store, None, "Z", &tr)
                .into_iter()
                .map(|l| l.into_iter().map(|p| p.0).collect())
                .collect()
        };
        let lines = text(&item);
        assert_eq!(lines.len(), 12);
        assert!(lines[..3].iter().all(|l| l.starts_with("word word") && l.len() <= 50));
        assert_eq!(lines[4..8], ["21/41", "level0 (MAX)", "typename", "damage5"]);
        assert_eq!((&*lines[8], &*lines[10], &*lines[11]), ("0%!", "-4.5%!", "Z!"));
        item.hide_tooltip_part = 0b11011;
        assert_eq!(text(&item), lines[5..8]);

        let said: Vec<String> = effects(&data).into_iter().map(|(k, _)| k).collect();
        let want = ["damage.decrease", "aim_inaccuracy.increase", "pitch.decrease", "weight.increase"];
        assert_eq!(said, want.map(|k| format!("tooltip.tacz.attachment.{k}")));
    }
}
