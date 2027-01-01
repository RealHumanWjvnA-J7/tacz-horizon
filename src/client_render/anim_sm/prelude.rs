//! Lua source of the animation state machine runtime (a `.rs` file so native builds ship it).

pub const PRELUDE: &str = r####"-- Runtime for TaCZ's Lua animation state machines (LuaAnimationStateMachine / AnimationStateContext /
-- AnimationController), written in Lua so the gunpack scripts run unchanged.
-- Rust provides: __env (per-frame inputs), __track(what, ...) for the tracks, __emit_event(kind, a).

PLAY_ONCE_HOLD = 0
PLAY_ONCE_STOP = 1
LOOP = 2

-- Fire modes, matching TaCZ `FireMode.java` ordinals (`AUTO=0, SEMI=1, BURST=2, UNKNOWN=3`).
AUTO = 0
SEMI = 1
BURST = 2

INPUT_DRAW = "draw"
INPUT_PUT_AWAY = "put_away"
INPUT_SHOOT = "shoot"
INPUT_RELOAD = "reload"
INPUT_INSPECT = "inspect"
INPUT_BOLT = "bolt"
INPUT_FIRE_SELECT = "fire_select"
INPUT_IDLE = "idle"
INPUT_WALK = "walk"
INPUT_RUN = "run"
INPUT_CANCEL_RELOAD = "cancel_reload"
INPUT_BAYONET_MUZZLE = "bayonet_muzzle"
INPUT_BAYONET_STOCK = "bayonet_stock"
INPUT_BAYONET_PUSH = "bayonet_push"

NOT_RELOADING = 0
TACTICAL_RELOAD_FEEDING = 1
TACTICAL_RELOAD_FINISHING = 2
EMPTY_RELOAD_FEEDING = 3
EMPTY_RELOAD_FINISHING = 4

__env = {}

local sm = { M = nil, states = {}, pending = {}, busy = false, hide_cross = false }
local Ctx = {}
Ctx.__index = Ctx
local ctx = setmetatable({}, Ctx)

function Ctx:addTrackLine()
    local line = __track("lines")
    __track("ensure_lines", line + 1)
    return line
end
function Ctx:ensureTrackLineSize(n) __track("ensure_lines", n) end
function Ctx:getTrackLineSize() return __track("lines") end
function Ctx:ensureTracksAmount(line, n) __track("ensure_tracks", line, n) end
function Ctx:assignNewTrack(line) return __track("new", line) end
function Ctx:findIdleTrack(line, interrupt_holding) return __track("idle", line, interrupt_holding) end
-- A track's number, or -1.
function Ctx:getTrack(line, idx) return __track("track", line, idx) end
function Ctx:getAsSingletonTrack(line)
    local t = __track("track", line, 0)
    if t < 0 then return __track("new", line) end
    return t
end
function Ctx:hasAnimationPrototype(name) return __track("has", name) end
function Ctx:runAnimation(name, track, blending, play_type, transition)
    __track("run", name, track, blending, play_type, transition or 0)
end
function Ctx:stopAnimation(track) __track("stop", track) end
function Ctx:holdAnimation(track) __track("hold", track) end
function Ctx:pauseAnimation(track) __track("pause", track) end
function Ctx:resumeAnimation(track) __track("resume", track) end
function Ctx:setAnimationProgress(track, progress, normalized)
    __track("progress", track, progress, normalized, false)
end
function Ctx:adjustAnimationProgress(track, progress, normalized)
    __track("progress", track, progress, normalized, true)
end
function Ctx:isHolding(track) return __track("is_held", track) end
function Ctx:isStopped(track) return __track("is_stopped", track) end
function Ctx:isPause(track) return __track("is_pause", track) end

-- state machine driver -------------------------------------------------------------------------
local function process_pending()
    sm.busy = true
    local i = 1
    while i <= #sm.pending and i < 64 do
        local input = sm.pending[i]
        i = i + 1
        for si = 1, #sm.states do
            local s = sm.states[si]
            if s.transition ~= nil then
                local ns = s.transition(sm.M, ctx, input)
                if ns ~= nil then
                    if s.exit ~= nil then s.exit(sm.M, ctx) end
                    sm.states[si] = ns
                    if ns.entry ~= nil then ns.entry(sm.M, ctx) end
                end
            end
        end
    end
    sm.pending = {}
    sm.busy = false
end

function Ctx:trigger(input)
    sm.pending[#sm.pending + 1] = input
    if not sm.busy then process_pending() end
end

-- queries (values are pushed by Rust every frame into __env) -------------------------------------
function Ctx:getFireMode() return __env.fire_mode or 0 end
function Ctx:getAmmoCount() return __env.ammo or 0 end
function Ctx:getMaxAmmoCount() return __env.max_ammo or 0 end
function Ctx:hasBulletInBarrel() return __env.bullet_in_barrel and true or false end
function Ctx:hasAmmoToConsume() return __env.has_ammo_to_consume and true or false end
function Ctx:getMagExtentLevel() return __env.mag_ext or 0 end
function Ctx:isCrawl() return __env.crawl and true or false end
function Ctx:isAiming() return __env.aiming and true or false end
function Ctx:getAimingProgress() return __env.aim_progress or 0 end
function Ctx:getPutAwayTime()
    local t = __env.put_away_time
    if t ~= nil and t > 0 then return t end
    return 0.5
end
function Ctx:getCurrentTimestamp() return __env.now_ms or 0 end
function Ctx:getRealSystemTimestamp() return __env.real_now_ms or __env.now_ms or 0 end
function Ctx:getLastShootTimestamp() return __env.last_shoot_ms or 0 end
function Ctx:getShootInterval() return __env.shoot_interval_ms or 0 end
function Ctx:getShootCoolDown() return __env.shoot_cooldown_ms or 0 end
function Ctx:adjustClientShootInterval(v)
    if v ~= nil and v ~= 0 then __emit_event("adjust_shoot_interval", v) end
end
function Ctx:isOnGround() return __env.on_ground ~= false end
function Ctx:isCrouching() return __env.crouching and true or false end
function Ctx:isInputUp() return __env.input_up and true or false end
function Ctx:isInputDown() return __env.input_down and true or false end
function Ctx:isInputLeft() return __env.input_left and true or false end
function Ctx:isInputRight() return __env.input_right and true or false end
function Ctx:isInputJumping() return __env.input_jumping and true or false end
function Ctx:getWalkDist() return (__env.walk_dist or 0) - (sm.walk_anchor or 0) end
function Ctx:anchorWalkDist() sm.walk_anchor = __env.walk_dist or 0 end
function Ctx:shouldSlide() return __env.slide and true or false end
function Ctx:isCharging() return __env.charging and true or false end
function Ctx:getChargeProgress() return __env.charge_progress or 0 end
function Ctx:getMaxCharge() return __env.max_charge or 0 end
function Ctx:getChargeThreshold() return __env.charge_threshold or 0 end
function Ctx:isOverHeat() return __env.over_heat and true or false end
function Ctx:getHeatProgress() return __env.heat_progress or 0 end
local function make_nbt_stub()
    local stub = {}
    local mt = {
        __index = function()
            return function() return nil end
        end
    }
    return setmetatable(stub, mt)
end
function Ctx:getNbtAccessor()
    return make_nbt_stub()
end
function Ctx:getReloadStateType() return __env.reload_state or NOT_RELOADING end
function Ctx:getStateMachineParams() return __env.params or {} end
function Ctx:getAttachment(kind)
    local a = __env.attachments
    if a ~= nil and a[kind] ~= nil then return a[kind] end
    return "tacz:empty"
end
function Ctx:popShellFrom(i) __emit_event("shell", i or 0) end
function Ctx:setShouldHideCrossHair(v) sm.hide_cross = v and true or false end
function Ctx:shouldHideCrossHair() return sm.hide_cross end

-- public entry points used by Rust ----------------------------------------------------------------
function __sm_load(M)
    sm.M = M
    sm.states = {}
    sm.pending = {}
    sm.walk_anchor = 0
    sm.busy = true
    if M.initialize ~= nil then M:initialize(ctx) end
    local list = M:states()
    for i = 1, #list do sm.states[i] = list[i] end
    for i = 1, #sm.states do
        local s = sm.states[i]
        if s.entry ~= nil then s.entry(sm.M, ctx) end
    end
    sm.busy = false
    process_pending()
end

function __sm_trigger(input)
    ctx:trigger(input)
end

function __sm_update()
    sm.busy = true
    for i = 1, #sm.states do
        local s = sm.states[i]
        if s.update ~= nil then s.update(sm.M, ctx) end
    end
    sm.busy = false
    process_pending()
    __emit_event("hide_crosshair", sm.hide_cross and 1 or 0)
end
"####;
