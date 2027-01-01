//! Core gameplay C2S, S2C, and bidirectional network packets using `#[derive(PayloadCodec)]`.

use mod_api::PayloadCodec;

// --- Payload IDs ---

pub const ID_C2S_SHOOT: &str = "tacz:c2s_shoot";
pub const ID_C2S_RELOAD: &str = "tacz:c2s_reload";
pub const ID_C2S_CANCEL_RELOAD: &str = "tacz:c2s_cancel_reload";
pub const ID_C2S_AIM: &str = "tacz:c2s_aim";
pub const ID_C2S_BOLT: &str = "tacz:c2s_bolt";
pub const ID_C2S_DRAW: &str = "tacz:c2s_draw";
pub const ID_C2S_FIRE_SELECT: &str = "tacz:c2s_fire_select";
pub const ID_C2S_MELEE: &str = "tacz:c2s_melee";
pub const ID_C2S_ZOOM: &str = "tacz:c2s_zoom";
pub const ID_C2S_CRAWL: &str = "tacz:c2s_crawl";
pub const ID_C2S_UNLOAD: &str = "tacz:c2s_unload";

pub const ID_S2C_GUN_STATE: &str = "tacz:s2c_gun_state";
pub const ID_S2C_GUN_HURT: &str = "tacz:s2c_gun_hurt";
pub const ID_S2C_GUN_KILL: &str = "tacz:s2c_gun_kill";
pub const ID_S2C_BULLET_HIT_BLOCK: &str = "tacz:s2c_bullet_hit_block";
pub const ID_S2C_BULLETS: &str = "tacz:s2c_bullets";
pub const ID_S2C_BULLET_END: &str = "tacz:s2c_bullet_end";
pub const ID_S2C_SOUND: &str = "tacz:s2c_sound";

pub const ID_BIDI_SYNC_BASE_TIMESTAMP: &str = "tacz:sync_base_timestamp";

// --- C2S Shooter Action Packets ---

#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ClientMessagePlayerShoot {
    pub timestamp: i64,
    pub charge_progress: f32,
    /// Where the shooter looked as they fired. The game tells the server of a turn only after this.
    pub yaw: f32,
    pub pitch: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessageReloadGun {
    pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessageCancelReload;

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerAim {
    pub is_aim: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerBolt;

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerDraw {
    pub slot: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerFireSelect;

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerMelee;

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerZoom;

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessagePlayerCrawl {
    pub is_crawl: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientMessageUnloadGun;

// --- S2C Gun Events, Hits, and Audio Packets ---

/// How the server says the player's own gun stands, whenever that changed in a tick. Times are what
/// is left of them in milliseconds.
#[derive(Clone, Debug, Default, PartialEq, PayloadCodec)]
pub struct ServerMessageGunState {
    pub shoot_ms: i32,
    pub draw_ms: i32,
    pub melee_ms: i32,
    pub bolting: bool,
    /// `ReloadState` as a number.
    pub reload_state: u8,
    pub aiming: bool,
    pub sprint_s: f32,
    /// Shots heard of, taken or not.
    pub heard: i32,
}

#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ServerMessageGunHurt {
    pub bullet_id: i32,
    pub entity_id: i32,
    pub attacker_id: i32,
    pub gun_id: String,
    pub amount: f32,
    pub is_headshot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ServerMessageGunKill {
    pub bullet_id: i32,
    pub entity_id: i32,
    pub attacker_id: i32,
    pub gun_id: String,
    pub is_headshot: bool,
}

#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ServerMessageBulletHitBlock {
    pub hit_x: f64,
    pub hit_y: f64,
    pub hit_z: f64,
    pub block_x: i32,
    pub block_y: i32,
    pub block_z: i32,
    pub direction: u8,
    pub ammo_id: String,
    pub gun_id: String,
    pub bullet_id: i32,
    pub incendiary: bool,
}

/// What one shot sent off, for every player near enough to see it.
#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ServerMessageBullets {
    /// The first bullet's id; the others follow it.
    pub first_id: i32,
    pub shooter: i32,
    pub gun_id: String,
    pub ammo_id: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Three for each bullet, in blocks a tick.
    pub velocities: Vec<f32>,
    pub tracers: Vec<bool>,
    pub gravity: f32,
    pub friction: f32,
    /// Ticks until it is gone by itself.
    pub life: i32,
}

/// A bullet ended in something other than a plain block.
#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ServerMessageBulletEnd {
    pub bullet_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Clone, Debug, PartialEq, PayloadCodec)]
pub struct ServerMessageSound {
    pub entity_id: i32,
    pub gun_id: String,
    pub sound_name: String,
    pub volume: f32,
    pub pitch: f32,
    pub distance: i32,
}

// --- Bidirectional Time Synchronization ---

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct SyncBaseTimestamp {
    pub timestamp_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{decode_payload, encode_payload};

    fn assert_roundtrip<T: mod_api::PayloadCodec + PartialEq + std::fmt::Debug>(pkt: T) {
        let bytes = encode_payload(&pkt, 4096).expect("encode_payload failed");
        let decoded: T = decode_payload(&bytes).expect("decode_payload failed");
        assert_eq!(decoded, pkt);
    }

    #[test]
    fn roundtrip_core_c2s_s2c_and_bidi_packets() {
        assert_roundtrip(ClientMessagePlayerShoot {
            timestamp: 123_456,
            charge_progress: 0.75,
            yaw: -170.5,
            pitch: 12.25,
        });
        assert_roundtrip(ClientMessageReloadGun { timestamp: 987_654 });
        assert_roundtrip(ClientMessageCancelReload);
        assert_roundtrip(ClientMessagePlayerAim { is_aim: true });
        assert_roundtrip(ClientMessagePlayerBolt);
        assert_roundtrip(ClientMessagePlayerDraw { slot: 3 });
        assert_roundtrip(ClientMessagePlayerFireSelect);
        assert_roundtrip(ClientMessagePlayerMelee);
        assert_roundtrip(ClientMessagePlayerZoom);
        assert_roundtrip(ClientMessagePlayerCrawl { is_crawl: true });
        assert_roundtrip(ClientMessageUnloadGun);

        assert_roundtrip(ServerMessageGunState {
            shoot_ms: 61,
            draw_ms: 0,
            melee_ms: 400,
            bolting: true,
            reload_state: 3,
            aiming: true,
            sprint_s: 0.15,
            heard: 7,
        });
        assert_roundtrip(ServerMessageGunHurt {
            bullet_id: 100,
            entity_id: 7,
            attacker_id: 42,
            gun_id: "tacz:ak47".into(),
            amount: 19.0,
            is_headshot: true,
        });
        assert_roundtrip(ServerMessageGunKill {
            bullet_id: 100,
            entity_id: 7,
            attacker_id: 42,
            gun_id: "tacz:ak47".into(),
            is_headshot: true,
        });
        assert_roundtrip(ServerMessageBulletHitBlock {
            hit_x: 10.5,
            hit_y: 64.25,
            hit_z: -3.75,
            block_x: 10,
            block_y: 64,
            block_z: -4,
            direction: 1,
            ammo_id: "tacz:762x39".into(),
            gun_id: "tacz:ak47".into(),
            bullet_id: 9,
            incendiary: false,
        });
        assert_roundtrip(ServerMessageBullets {
            first_id: 3,
            shooter: 42,
            gun_id: "tacz:m870".into(),
            ammo_id: "tacz:12g".into(),
            x: 0.5,
            y: 65.6,
            z: -3.0,
            velocities: vec![1.0, 0.0, 9.5, 0.9, 0.1, 9.5],
            tracers: vec![true, false],
            gravity: 0.1,
            friction: 0.01,
            life: 40,
        });
        assert_roundtrip(ServerMessageBulletEnd { bullet_id: 3, x: 1.0, y: 2.0, z: 3.0 });
        assert_roundtrip(ServerMessageSound {
            entity_id: 42,
            gun_id: "tacz:ak47".into(),
            sound_name: "shoot".into(),
            volume: 0.8,
            pitch: 1.0,
            distance: 64,
        });
        assert_roundtrip(SyncBaseTimestamp {
            timestamp_ms: 1_700_000_000_000,
        });
    }
}
