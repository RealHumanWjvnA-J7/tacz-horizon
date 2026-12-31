//! Ephemeral per-shooter runtime state (`ShooterState` and `ReloadState`) shared between
//! server authority and client-side prediction.

/// Reload phase state machine matching TaCZ `ReloadState.StateType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReloadState {
    #[default]
    NotReloading,
    EmptyReloadFeeding,
    EmptyReloadFinishing,
    TacticalReloadFeeding,
    TacticalReloadFinishing,
}

impl ReloadState {
    /// From its number, as packets carry it.
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::EmptyReloadFeeding,
            2 => Self::EmptyReloadFinishing,
            3 => Self::TacticalReloadFeeding,
            4 => Self::TacticalReloadFinishing,
            _ => Self::NotReloading,
        }
    }

    #[inline]
    pub fn is_reloading(self) -> bool {
        !matches!(self, Self::NotReloading)
    }

    #[inline]
    pub fn is_feeding(self) -> bool {
        matches!(
            self,
            Self::EmptyReloadFeeding | Self::TacticalReloadFeeding
        )
    }

    #[inline]
    pub fn is_finishing(self) -> bool {
        matches!(
            self,
            Self::EmptyReloadFinishing | Self::TacticalReloadFinishing
        )
    }

    #[inline]
    pub fn is_empty_reload(self) -> bool {
        matches!(self, Self::EmptyReloadFeeding | Self::EmptyReloadFinishing)
    }
}

/// Runtime state of a shooting entity (equivalent to TaCZ `ShooterDataHolder`).
#[derive(Clone, Debug, PartialEq)]
pub struct ShooterState {
    /// Synchronized base timestamp (ms) used to validate client shoot timestamps (`alpha` window).
    pub base_timestamp: i64,
    /// When the client was last asked to take the time anew, -1 before.
    pub base_asked_ms: i64,
    pub shoot_timestamp: i64,
    /// The shot before the last one, which scripts tell sustained fire by.
    pub last_shoot_timestamp: i64,
    pub draw_timestamp: i64,
    pub reload_timestamp: i64,
    pub bolt_timestamp: i64,
    pub aiming_timestamp: i64,
    pub sprint_timestamp: i64,
    pub melee_timestamp: i64,
    pub heat_timestamp: i64,

    pub reload_state: ReloadState,
    pub is_bolting: bool,
    pub is_aiming: bool,
    pub aiming_progress: f32,
    pub sprint_time_s: f32,
    pub current_put_away_time_s: f32,
    pub melee_prep_ticks: i32,
    pub charge_progress: f32,
    pub is_crawling: bool,
    pub is_sneaking: bool,
    pub is_moving: bool,
    pub is_on_ground: bool,

    /// Pulls of the trigger the client has told of, taken or not: by these it knows which of its
    /// shots the ammo it is shown doesn't count yet.
    pub heard: u32,
    /// Remaining shots queued in an active burst cycle and next scheduled burst shot timestamp (ms).
    pub burst_remaining: u32,
    pub burst_next_shot_ms: i64,
    /// Between the shots of the burst under way.
    pub burst_interval_ms: i64,
    /// Monotonic shot counter matching `ShooterDataHolder.shootCount` (`LivingEntityMixin.java:230-233`).
    pub shoot_count: u64,
    /// The gun's script failed: its built-in rules stand in until the next draw.
    pub script_failed: bool,
    /// Drawn anew: what the last gun's script kept is to be forgotten.
    pub script_fresh: bool,
}

impl Default for ShooterState {
    fn default() -> Self {
        Self {
            base_timestamp: 0,
            base_asked_ms: -1,
            shoot_timestamp: -1,
            last_shoot_timestamp: -1,
            draw_timestamp: -1,
            reload_timestamp: -1,
            bolt_timestamp: -1,
            aiming_timestamp: -1,
            sprint_timestamp: -1,
            melee_timestamp: -1,
            heat_timestamp: -1,
            reload_state: ReloadState::NotReloading,
            is_bolting: false,
            is_aiming: false,
            aiming_progress: 0.0,
            sprint_time_s: 0.0,
            current_put_away_time_s: 0.0,
            melee_prep_ticks: -1,
            charge_progress: 0.0,
            is_crawling: false,
            is_sneaking: false,
            is_moving: false,
            is_on_ground: true,
            heard: 0,
            burst_remaining: 0,
            burst_next_shot_ms: -1,
            burst_interval_ms: 300,
            shoot_count: 0,
            script_failed: false,
            script_fresh: true,
        }
    }
}

impl ShooterState {
    /// Resets transient gun actions when switching/drawing a firearm (`ShooterDataHolder.initialData`).
    pub fn reset_for_draw(&mut self, now_ms: i64, put_away_time_s: f32) {
        self.draw_timestamp = now_ms;
        self.heat_timestamp = now_ms;
        self.current_put_away_time_s = put_away_time_s.max(0.0);
        self.shoot_timestamp = -1;
        self.last_shoot_timestamp = -1;
        self.reload_timestamp = -1;
        self.bolt_timestamp = -1;
        self.script_failed = false;
        self.script_fresh = true;
        self.reload_state = ReloadState::NotReloading;
        self.is_bolting = false;
        self.is_aiming = false;
        self.aiming_progress = 0.0;
        self.melee_prep_ticks = -1;
        self.charge_progress = 0.0;
        self.burst_remaining = 0;
        self.burst_next_shot_ms = -1;
    }
}
