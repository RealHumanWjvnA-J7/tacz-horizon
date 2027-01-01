//! TaCZ options (`tacz-client.toml` / `tacz-common.toml` of the original), shown on the mod's page
//! in Options > Mods. The integrated server runs in the same process, so it reads the same values;
//! a dedicated server reads `config/tacz-common.toml`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::{ClientHost, Registrar, SettingSpec};

pub struct Flag {
    pub key: &'static str,
    value: AtomicBool,
    default: bool,
    category: &'static str,
}

impl Flag {
    const fn new(key: &'static str, default: bool, category: &'static str) -> Self {
        Self { key, value: AtomicBool::new(default), default, category }
    }
    pub fn get(&self) -> bool {
        self.value.load(Ordering::Relaxed)
    }
}

/// A slider; the value is kept as `f32` bits.
pub struct Number {
    pub key: &'static str,
    bits: AtomicU32,
    default: f32,
    min: f32,
    max: f32,
    step: f32,
    category: &'static str,
}

impl Number {
    const fn new(key: &'static str, default: f32, min: f32, max: f32, step: f32, category: &'static str) -> Self {
        Self { key, bits: AtomicU32::new(default.to_bits()), default, min, max, step, category }
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.bits.load(Ordering::Relaxed))
    }
    pub fn int(&self) -> i32 {
        self.get().round() as i32
    }
    fn set(&self, v: f32) {
        self.bits.store(v.clamp(self.min, self.max).to_bits(), Ordering::Relaxed);
    }
}

const KEYS: &str = "tacz.config.category.key";
const RENDER: &str = "tacz.config.category.render";
const GUN: &str = "tacz.config.category.gun";
const AMMO: &str = "tacz.config.category.ammo";

pub static HOLD_TO_AIM: Flag = Flag::new("hold_to_aim", true, KEYS);
pub static AUTO_RELOAD: Flag = Flag::new("auto_reload", false, KEYS);
pub static GUN_HUD: Flag = Flag::new("gun_hud_enable", true, RENDER);
/// Shown unless the original's `DisableInteractHudText` is on.
pub static INTERACT_HINT: Flag = Flag::new("interact_hint", true, RENDER);
pub static KILL_AMOUNT_ENABLE: Flag = Flag::new("kill_amount_enable", true, RENDER);
pub static MUZZLE_SMOKE: Flag = Flag::new("render_muzzle_smoke", true, RENDER);
pub static BULLET_TRACER: Flag = Flag::new("first_person_bullet_tracer_enable", true, RENDER);
pub static HIT_PARTICLES: Flag = Flag::new("hit_particle_enable", true, RENDER);
pub static HIT_EXTRA_PARTICLES: Flag = Flag::new("hit_extra_particle_enable", true, RENDER);
/// Original TaCZ `GunConfig.CreativePlayerConsumeAmmo` defaults to `true`: magazine depletes on
/// shot while Creative reserve remains infinite on reload.
pub static CREATIVE_CONSUMES_AMMO: Flag = Flag::new("creative_player_consume_ammo", true, GUN);
pub static AUTO_DOWNLOAD_DEFAULT_PACK: Flag = Flag::new("auto_download_default_pack", true, GUN);
pub static ENABLE_CRAWL: Flag = Flag::new("enable_crawl", true, GUN);
pub static DESTROY_GLASS: Flag = Flag::new("destroy_glass", true, AMMO);
pub static DESTROY_BLOCKS: Flag = Flag::new("explosive_ammo_destroys_blocks", true, AMMO);
pub static EXPLOSIVE_AMMO_FIRE: Flag = Flag::new("explosive_ammo_fire", false, AMMO);
pub static EXPLOSION_KNOCKBACK: Flag = Flag::new("explosive_ammo_knock_back", true, AMMO);
pub static IGNITE_ENTITY: Flag = Flag::new("ignite_entity", true, AMMO);
pub static IGNITE_BLOCK: Flag = Flag::new("ignite_block", true, AMMO);
pub static ENABLE_GUN_SOUND_ANGER: Flag = Flag::new("enable_gun_sound_anger", true, GUN);
pub static ENABLE_BULLET_DAMAGE_IGNORE_LIST: Flag =
    Flag::new("enable_bullet_damage_ignore_list", false, AMMO);
pub static IGNORE_TEAM_FRIENDLY_FIRE: Flag =
    Flag::new("ignore_team_friendly_fire", false, AMMO);
pub static DEBUG_MODE: Flag = Flag::new("debug_mode", false, GUN);
pub static OVERWRITE_PACK: Flag = Flag::new("overwrite_pack", false, GUN);
/// Verified `GunConfig.java` / `AmmoConfig.java` / `SyncConfig.java` default constants from TaCZ 1.2.0.
pub const DEFAULT_BULLET_DAMAGE_IGNORE_LIST: &[&str] = &[
    "minecraft:painting",
    "minecraft:item_frame",
    "minecraft:glow_item_frame",
];
pub const DEFAULT_DESTROY_BLOCKS: &[&str] = &["#c:glass_blocks", "#c:glass_panes"];

pub static HOLD_TO_CRAWL: Flag = Flag::new("hold_to_crawl", false, KEYS);
pub static HIDE_BODY_GUNS: Flag = Flag::new("disable_hotbar_gun_render", false, RENDER);
pub static SCOPE_LENS: Flag = Flag::new("enable_scope_lens", true, RENDER);
pub static SCOPE_HIP: Flag = Flag::new("scope_lens_from_hip", true, RENDER);
pub static MOVEMENT_FOV_OFF: Flag = Flag::new("disable_movement_attribute_fov", true, RENDER);
pub static AIRBORNE_HIP_SPREAD: Flag = Flag::new("use_hip_fire_inaccuracy_while_airborne", false, GUN);
pub static BULLET_HOLE_LIFE: Number =
    Number::new("bullet_hole_particle_life", 400.0, 0.0, 6000.0, 20.0, RENDER);
pub static BULLET_HOLE_FADE: Number =
    Number::new("bullet_hole_particle_fade_threshold", 0.98, 0.0, 1.0, 0.02, RENDER);
pub static GUN_HURT_BOB: Number =
    Number::new("gun_hurt_bob_multiplier", 0.1, 0.0, 1.0, 0.05, RENDER);
pub static SCREEN_DISTANCE: Number =
    Number::new("screen_distance_coefficient", 1.33, 0.0, 3.0, 0.01, KEYS);
pub static ZOOM_SENSITIVITY: Number =
    Number::new("zoom_sensitivity_base_multiplier", 1.0, 0.0, 2.0, 0.05, KEYS);
pub static HIT_SOUNDS: Number =
    Number::new("hit_sound_concurrency_limit", 1.0, 0.0, 16.0, 1.0, RENDER);
pub static DEFAULT_SOUNDS: Number =
    Number::new("default_sound_concurrency_limit", 2.0, 0.0, 16.0, 1.0, RENDER);
pub static SHOT_SOUNDS: Number =
    Number::new("high_frequency_sound_concurrency_limit", 4.0, 0.0, 32.0, 1.0, RENDER);
pub static FIRE_SOUND_DISTANCE: Number =
    Number::new("default_gun_fire_sound_distance", 64.0, 0.0, 256.0, 4.0, GUN);
pub static SILENCE_SOUND_DISTANCE: Number =
    Number::new("default_gun_silence_sound_distance", 16.0, 0.0, 256.0, 4.0, GUN);
pub static OTHER_SOUND_DISTANCE: Number =
    Number::new("default_gun_other_sound_distance", 16.0, 0.0, 128.0, 2.0, GUN);
pub static NEUTRAL_ANGER_DISTANCE: Number =
    Number::new("default_gun_sound_neutral_mob_anger_distance", 24.0, 0.0, 64.0, 4.0, GUN);
pub static HOSTILE_ANGER_DISTANCE: Number =
    Number::new("default_gun_sound_hostile_mob_anger_distance", 32.0, 0.0, 64.0, 4.0, GUN);
pub static WEIGHT_SPEED: Number =
    Number::new("weight_speed_multiplier", 0.015, 0.0, 0.1, 0.005, GUN);
pub static CRAWL_MAX_UP: Number =
    Number::new("crawl_max_up_angle", 45.0, 0.0, 90.0, 5.0, GUN);
pub static CRAWL_MAX_DOWN: Number =
    Number::new("crawl_max_down_angle", 30.0, 0.0, 90.0, 5.0, GUN);
pub static EXPLOSION_SEEN: Number =
    Number::new("explosive_ammo_visible_distance", 192.0, 0.0, 512.0, 16.0, AMMO);
pub static HIT_EFFECT_DISTANCE: Number =
    Number::new("bullet_hit_block_effect_send_distance", 128.0, 0.0, 512.0, 16.0, AMMO);
pub static CRAWL_WITHOUT_GUN: Flag = Flag::new("enable_crawl_without_gun", true, GUN);
pub static RESPAWN_RELOAD: Flag = Flag::new("auto_reload_when_respawn", false, GUN);
pub static LASER_FADE: Flag = Flag::new("enable_laser_fade_out", true, RENDER);
pub static TACZ_IDS: Flag = Flag::new("enable_tacz_id_in_tooltip", true, RENDER);
pub static HEAD_BOXES: Flag = Flag::new("head_shot_debug_hitbox", false, RENDER);
pub static HITBOX_LATENCY_FIX: Flag = Flag::new("server_hitbox_latency_fix", true, AMMO);
pub static GUN_DETAIL_DISTANCE: Number =
    Number::new("gun_lod_render_distance", 16.0, 0.0, 256.0, 4.0, RENDER);
pub static TARGET_SEEN: Number =
    Number::new("target_render_distance", 128.0, 16.0, 512.0, 16.0, RENDER);
pub static DAMAGE_COUNTER_RESET: Number =
    Number::new("damage_counter_reset_time", 2000.0, 10.0, 20000.0, 10.0, GUN);
pub static HITBOX_OFFSET: Number =
    Number::new("server_hitbox_offset", 3.0, -10.0, 10.0, 0.5, AMMO);
pub static HITBOX_SAVE: Number =
    Number::new("server_hitbox_latency_max_save_ms", 1000.0, 250.0, 5000.0, 50.0, AMMO);
pub static AMMO_BOX_STACKS: Number =
    Number::new("ammo_box_stack_size", 3.0, 1.0, 64.0, 1.0, GUN);
pub static BREAKABLE_HARDNESS: Number =
    Number::new("destroy_block_hardness_threshold", 1.0, 0.0, 50.0, 0.1, AMMO);
pub static TARGET_SOUND_DISTANCE: Number =
    Number::new("target_sound_distance", 128.0, 0.0, 512.0, 16.0, GUN);
pub static TABLE_FILTER_BY_HAND: Flag = Flag::new("auto_select_gun_smith_table_filter", true, RENDER);

pub static DEFAULT_TABLE_LIMIT: Flag = Flag::new("defaultTableLimit", true, GUN);
pub static SERVER_SHOOT_NETWORK_CHECK: Flag = Flag::new("serverShootNetworkCheck", true, GUN);
pub static SERVER_SHOOT_COOLDOWN_CHECK: Flag = Flag::new("serverShootCooldownCheck", true, GUN);

pub static HIT_MARKER_START: Number = Number::new("hit_market_start_position", 4.0, 1.0, 16.0, 1.0, RENDER);
/// Index into `CrosshairType::ALL` (0 = `empty`, 1 = `dot_1`, ..., 21 = `trident_2`).
/// Original TaCZ 1.2.0 `RenderConfig.CROSSHAIR_TYPE` defaults to `DOT_1` (1).
pub static CROSSHAIR_TYPE: Number = Number::new("crosshair_type", 1.0, 0.0, 21.0, 1.0, RENDER);
/// How far off bullets' crumbs show.
pub static HIT_PARTICLE_DISTANCE: Number =
    Number::new("hit_particle_max_distance", 64.0, 0.0, 256.0, 8.0, RENDER);
pub static KILL_AMOUNT_DURATION_SECOND: Number =
    Number::new("kill_amount_duration_second", 3.0, 0.5, 15.0, 0.5, RENDER);
pub static DAMAGE_MULTIPLIER: Number = Number::new("damage_base_multiplier", 1.0, 0.0, 5.0, 0.1, GUN);
pub static HEADSHOT_MULTIPLIER: Number = Number::new("head_shot_base_multiplier", 1.0, 0.0, 5.0, 0.1, GUN);
pub static ARMOR_IGNORE_MULTIPLIER: Number =
    Number::new("armor_ignore_base_multiplier", 1.0, 0.0, 5.0, 0.1, GUN);
pub static BULLET_SPEED: Number = Number::new("global_speed_modifier", 2.0, 0.1, 20.0, 0.1, AMMO);

/// How far shots from the hip stray: 1 is the packs' own spread, 0 none. Aimed shots don't change.
pub static HIP_SPREAD: Number = Number::new("hip_fire_spread", 1.0, 0.0, 2.0, 0.1, GUN);

const FLAGS: [&Flag; 39] = [
    &CRAWL_WITHOUT_GUN, &RESPAWN_RELOAD, &LASER_FADE, &TACZ_IDS, &HEAD_BOXES, &HITBOX_LATENCY_FIX,
    &TABLE_FILTER_BY_HAND,
    &HOLD_TO_CRAWL, &HIDE_BODY_GUNS, &SCOPE_LENS, &SCOPE_HIP, &MOVEMENT_FOV_OFF, &AIRBORNE_HIP_SPREAD,
    &INTERACT_HINT, &HIT_EXTRA_PARTICLES,
    &HOLD_TO_AIM, &AUTO_RELOAD, &GUN_HUD, &KILL_AMOUNT_ENABLE, &MUZZLE_SMOKE, &BULLET_TRACER,
    &HIT_PARTICLES, &CREATIVE_CONSUMES_AMMO, &AUTO_DOWNLOAD_DEFAULT_PACK, &ENABLE_CRAWL,
    &DESTROY_GLASS, &DESTROY_BLOCKS, &EXPLOSIVE_AMMO_FIRE, &EXPLOSION_KNOCKBACK,
    &IGNITE_ENTITY, &IGNITE_BLOCK, &ENABLE_GUN_SOUND_ANGER, &ENABLE_BULLET_DAMAGE_IGNORE_LIST,
    &IGNORE_TEAM_FRIENDLY_FIRE, &DEBUG_MODE, &OVERWRITE_PACK, &DEFAULT_TABLE_LIMIT,
    &SERVER_SHOOT_NETWORK_CHECK, &SERVER_SHOOT_COOLDOWN_CHECK,
];
const NUMBERS: [&Number; 35] = [
    &BULLET_HOLE_LIFE, &BULLET_HOLE_FADE, &GUN_HURT_BOB, &SCREEN_DISTANCE, &ZOOM_SENSITIVITY, &HIT_SOUNDS, &DEFAULT_SOUNDS, &SHOT_SOUNDS, &FIRE_SOUND_DISTANCE, &SILENCE_SOUND_DISTANCE, &OTHER_SOUND_DISTANCE, &NEUTRAL_ANGER_DISTANCE, &HOSTILE_ANGER_DISTANCE, &WEIGHT_SPEED, &CRAWL_MAX_UP, &CRAWL_MAX_DOWN, &EXPLOSION_SEEN, &HIT_EFFECT_DISTANCE, &TARGET_SOUND_DISTANCE, &GUN_DETAIL_DISTANCE, &TARGET_SEEN, &DAMAGE_COUNTER_RESET, &HITBOX_OFFSET, &HITBOX_SAVE, &AMMO_BOX_STACKS, &BREAKABLE_HARDNESS,
    &HIT_PARTICLE_DISTANCE,
    &HIT_MARKER_START, &CROSSHAIR_TYPE, &KILL_AMOUNT_DURATION_SECOND, &DAMAGE_MULTIPLIER,
    &HEADSHOT_MULTIPLIER, &ARMOR_IGNORE_MULTIPLIER, &BULLET_SPEED, &HIP_SPREAD,
];

/// Names and explanations by key.
const WORDS: &[(&str, &str, &str)] = &[
    ("enable_crawl_without_gun", "Crawl without a gun", "The crawl key works with anything in hand"),
    ("auto_reload_when_respawn", "Reload on respawn", "Guns you still have are loaded when you come back to life, from the ammo you carry"),
    ("enable_laser_fade_out", "Lasers fade out", "A laser's beam gets fainter towards its end"),
    ("enable_tacz_id_in_tooltip", "Ids in tooltips", "Shows the ids of guns, ammo and attachments with advanced tooltips (F3+H)"),
    ("head_shot_debug_hitbox", "Show head boxes", "Draws a yellow box where a hit counts as a headshot"),
    ("server_hitbox_latency_fix", "Make up for lag", "Players are hit where they were on the shooter's screen"),
    ("gun_lod_render_distance", "Detailed guns up to", "Guns further off than this, in blocks, use the pack's simpler models. 0 uses them for all guns but the one you hold"),
    ("target_render_distance", "Display distance", "How far off targets, statues, pegboards and display cases are drawn, in blocks"),
    ("damage_counter_reset_time", "Damage counter time", "Milliseconds without a hit until a target minecart counts damage anew"),
    ("server_hitbox_offset", "Lead of moving players", "How far ahead of a moving player their hitbox is, in ticks of their speed"),
    ("server_hitbox_latency_max_save_ms", "Longest lag made up for", "Milliseconds of lag that are made up for at most"),
    ("ammo_box_stack_size", "Ammo box size", "Stacks an iron ammo box holds. Gold holds twice and diamond three times as many"),
    ("destroy_block_hardness_threshold", "Hardest block bullets break", "Of the blocks bullets may break, those harder than this stay whole. Glass is 0.3"),
    ("target_sound_distance", "Target sound distance", "How far off, in blocks, a hit on a target or target minecart is heard"),
    ("auto_select_gun_smith_table_filter", "Filter workbenches by hand", "A workbench opened with a gun, an attachment or ammo in hand shows only what goes with it"),
    ("hip_fire_spread", "Hip-fire spread", "How far shots stray when you aren't aiming: 1 is TaCZ's own, 0 is none"),
    ("interact_hint", "Show the interact key", "With a gun in hand, names the key that opens what you look at: doors, chests, levers"),
    ("hit_extra_particle_enable", "Extra hit particles", "The sparks and dust some ammo adds where it hits"),
    ("hit_particle_max_distance", "Hit particle distance", "How far away, in blocks, hit particles still show"),
    ("hold_to_crawl", "Hold To Crawl", "Lie down only while the key is held, instead of until it is pressed again"),
    ("disable_hotbar_gun_render", "Hide guns on the body", "Don't show the guns players carry on their backs and hips"),
    ("enable_scope_lens", "Magnifying scopes", "Draws what a scope magnifies inside its lens. Off, the whole view is magnified"),
    ("scope_lens_from_hip", "Scope picture without aiming", "A scope's lens shows its picture all the time, not only while you aim through it"),
    ("disable_movement_attribute_fov", "Steady view with guns", "The weight of a gun doesn't change the field of view"),
    ("use_hip_fire_inaccuracy_while_airborne", "Hip spread in the air", "Shots in a jump stray as from the hip, aimed or not"),
    ("bullet_hole_particle_life", "Bullet hole life", "Ticks that a bullet hole stays. Up to half as long again at random"),
    ("bullet_hole_particle_fade_threshold", "Bullet hole fading", "The share of its life after which a bullet hole begins to fade"),
    ("gun_hurt_bob_multiplier", "Shake when hurt", "How much of the game's own shake is left when you are hurt with a gun in hand"),
    ("screen_distance_coefficient", "Screen distance coefficient", "How the mouse slows down with a scope's zoom: the place on the screen it is matched for"),
    ("zoom_sensitivity_base_multiplier", "Zoomed sensitivity", "Multiplies the mouse sensitivity while aiming"),
    ("hit_sound_concurrency_limit", "Hit sounds at once", "How many of the same hit sound play at a time. 0 is without a limit"),
    ("default_sound_concurrency_limit", "Gun sounds at once", "How many of the same sound play at a time. 0 is without a limit"),
    ("high_frequency_sound_concurrency_limit", "Shots at once", "How many of the same shot or animation sound play at a time. 0 is without a limit"),
    ("default_gun_fire_sound_distance", "Shot sound distance", "How far a shot is heard, in blocks"),
    ("default_gun_silence_sound_distance", "Silenced shot distance", "How far a silenced shot is heard, in blocks"),
    ("default_gun_other_sound_distance", "Other sound distance", "How far reloading and the like is heard, in blocks"),
    ("default_gun_sound_neutral_mob_anger_distance", "Shots anger neutral mobs", "From how far off a shot brings neutral mobs, in blocks"),
    ("default_gun_sound_hostile_mob_anger_distance", "Shots draw monsters", "From how far off a shot brings monsters, in blocks"),
    ("weight_speed_multiplier", "Gun weight slows", "How much each kilogram of a gun slows its bearer"),
    ("crawl_max_up_angle", "Crawling: look up", "How far up a player who lies down can look, in degrees"),
    ("crawl_max_down_angle", "Crawling: look down", "How far down a player who lies down can look, in degrees"),
    ("explosive_ammo_visible_distance", "Explosions seen from", "How far off an explosion is seen, in blocks"),
    ("bullet_hit_block_effect_send_distance", "Hits seen from", "How far off players are told where a bullet hit, in blocks"),
    ("kill_amount_enable", "Kill counter", "Counts kills that follow each other, by the ammo"),
    ("auto_download_default_pack", "Download the default pack", "Fetches TaCZ's default gun pack when there is none"),
    ("destroy_glass", "Bullets break glass", "Glass, pots and ice break when a bullet hits them"),
    ("explosive_ammo_fire", "Explosions start fires", "Explosive rounds leave fire"),
    ("ignite_block", "Incendiary rounds light blocks", "Incendiary rounds start fires where they hit"),
    ("enable_gun_sound_anger", "Shots draw mobs", "Mobs near a shot go for the shooter"),
    ("enable_bullet_damage_ignore_list", "Spare pictures and frames", "Bullets go through paintings and item frames"),
    ("ignore_team_friendly_fire", "Bullets pass team mates", "Bullets go through players of a team that can't hurt each other"),
    ("debug_mode", "Debug mode", "Keeps the default pack from being written again"),
    ("overwrite_pack", "Overwrite the default pack", "Writes the default pack anew at every start"),
    ("defaultTableLimit", "Workbench filter", "Each workbench makes only what belongs on it"),
    ("serverShootNetworkCheck", "Check the time of shots", "The server refuses shots from another time"),
    ("serverShootCooldownCheck", "Check the rate of fire", "The server refuses shots that come too soon"),
    ("crosshair_type", "Crosshair", "Which of TaCZ's crosshairs is shown, by number. 0 is none"),
    ("kill_amount_duration_second", "Kill counter time", "Seconds until the kill counter goes"),
];

pub fn register(r: &mut dyn Registrar) {
    // The language files came with the port and stay as they are. An option that isn't in them has its
    // words here: a key without a translation is shown as it stands.
    let words = |key: &str| WORDS.iter().find(|w| w.0 == key);
    let label = |key: &str| words(key).map_or_else(|| format!("tacz.config.{key}"), |w| w.1.to_owned());
    let mut add = |spec: SettingSpec, key: &str, category: &str| {
        let tooltip = words(key).map_or_else(|| format!("tacz.config.{key}.desc"), |w| w.2.to_owned());
        match r.register_setting(spec.tooltip(tooltip)) {
            Ok(()) => {
                let _ = r.categorize_setting(key, category);
            }
            Err(e) => log::warn!("[tacz] setting '{key}': {e}"),
        }
    };
    for f in FLAGS {
        add(SettingSpec::toggle(f.key, label(f.key), f.default), f.key, f.category);
    }
    for n in NUMBERS {
        let spec = SettingSpec::range(
            n.key,
            label(n.key),
            n.min as f64,
            n.max as f64,
            n.step as f64,
            n.default as f64,
        );
        add(spec, n.key, n.category);
    }
}

/// Lists a server's owner writes into `config/tacz-common.toml`, by TaCZ's own rules.
pub static LISTS: std::sync::Mutex<Lists> = std::sync::Mutex::new(Lists { head_boxes: Vec::new() });
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lists {
    /// `"some_mod:creature [-0.5, 1.0, -0.5, 0.5, 1.5, 0.5]"`: where a creature's head is, about its feet.
    pub head_boxes: Vec<String>,
}

/// Copies the player's choices; called every client tick so edits apply at once.
pub fn refresh(host: &dyn ClientHost) {
    for f in FLAGS {
        if let Some(v) = host.setting_bool(f.key) {
            f.value.store(v, Ordering::Relaxed);
        }
    }
    for n in NUMBERS {
        if let Some(v) = host.setting_f64(n.key) {
            n.set(v as f32);
        }
    }
}

/// Reads `key = value` lines of `config/tacz-common.toml`, writing the defaults when it is missing.
pub fn load_server_file(instance_dir: &Path) {
    let path = instance_dir.join("config").join("tacz-common.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        let mut out = String::from("# TaCZ (Horizon port) server options\n");
        for f in FLAGS {
            out.push_str(&format!("{} = {}\n", f.key, f.default));
        }
        for n in NUMBERS {
            out.push_str(&format!("{} = {:?}\n", n.key, n.default));
        }
        out.push_str("# Where the heads of other mods' creatures are, such as\n");
        out.push_str("# [\"some_mod:creature [-0.5, 1.0, -0.5, 0.5, 1.5, 0.5]\"]\n");
        out.push_str("head_shot_aabb = []\n");
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(instance_dir));
        let _ = std::fs::write(&path, out);
        return;
    };
    apply_text(&text);
}

fn apply_text(text: &str) {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        if key == "head_shot_aabb" {
            // Every second piece between quotes is a rule.
            let rules = value.split('"').skip(1).step_by(2).map(str::to_owned).collect();
            if let Ok(mut lists) = LISTS.lock() {
                lists.head_boxes = rules;
            }
            continue;
        }
        if let Some(f) = FLAGS.iter().find(|f| f.key == key) {
            if let Ok(v) = value.parse() {
                f.value.store(v, Ordering::Relaxed);
            }
        } else if let Some(n) = NUMBERS.iter().find(|n| n.key == key)
            && let Ok(v) = value.parse()
        {
            n.set(v);
        }
    }
}

/// Looks up a boolean config flag by exact or case-insensitive key.
pub fn find_flag(key: &str) -> Option<&'static Flag> {
    FLAGS
        .iter()
        .copied()
        .find(|f| f.key == key || f.key.eq_ignore_ascii_case(key))
}

/// Sets a boolean config flag at runtime, returning the canonical key if found.
pub fn set_flag_by_key(key: &str, value: bool) -> Option<&'static str> {
    let flag = find_flag(key)?;
    flag.value.store(value, Ordering::Relaxed);
    Some(flag.key)
}

/// Returns all boolean config flags and their current values.
pub fn list_flags() -> Vec<(&'static str, bool)> {
    FLAGS.iter().map(|f| (f.key, f.get())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_list_of_heads_is_read() {
        apply_text("# x\nhead_shot_aabb = [\"a:b [-0.5, 1, -0.5, 0.5, 1.5, 0.5]\", \"c:d [0, 1, 0, 1, 2, 1]\"] # y");
        let read = std::mem::take(&mut *LISTS.lock().unwrap());
        assert_eq!(read.head_boxes.len(), 2);
        let mut heads = crate::ballistics::headshot::HeadShotAabbRegistry::new();
        read.head_boxes.iter().for_each(|r| heads.parse_and_register(r).unwrap());
        assert!(heads.get("c:d").is_some());
    }

    /// Each option has its words, here or in the language file, and no key is there twice.
    #[test]
    fn every_option_has_a_name_and_an_explanation() {
        let lang: std::collections::HashMap<String, String> =
            serde_json::from_str(include_str!("../assets/tacz/lang/en_us.json")).unwrap();
        let mut seen = std::collections::HashSet::new();
        for key in FLAGS.iter().map(|f| f.key).chain(NUMBERS.iter().map(|n| n.key)) {
            assert!(seen.insert(key), "{key} twice");
            let here = WORDS.iter().any(|w| w.0 == key && !w.1.is_empty() && !w.2.is_empty());
            let there = ["", ".desc"].iter().all(|e| lang.contains_key(&format!("tacz.config.{key}{e}")));
            assert!(here || there, "{key}");
        }
        for n in NUMBERS {
            assert!(n.min <= n.default && n.default <= n.max && n.step > 0.0, "{}", n.key);
        }
    }
}
