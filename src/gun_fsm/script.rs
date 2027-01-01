//! Runs the gunpacks' own gun logic (`data/<ns>/scripts/*.lua`): how a gun reloads, works its bolt
//! and fires when its data names a `script` (`ModernKineticGunItem.java`,
//! `ModernKineticGunScriptAPI.java`).
//!
//! A script gets an `api` object. Here that object works on a copy of the gun and its shooter,
//! handed over before the call and read back after it, so a script never holds on to the game: what
//! it changed is put into the item and the shooter's state by this module, and the ammunition it
//! took or gave back and the shots it fired are told to the caller.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use piccolo::{Closure, Executor, Table, Value};

use crate::gun_fsm::attachment_cache::AttachmentCacheProperty;
use crate::gun_fsm::item_state::GunItemState;
use crate::gun_fsm::aux_actions::{apply_shot_heat, heat_lerp_inaccuracy};
use crate::gun_fsm::service::{FsmOutput, GunFsmService, build_shot_outputs, push_of};
use crate::gun_fsm::shoot::{
    ShootResult, burst_bpm_interval_ms, burst_min_interval_ms, consume_round,
    rpm_to_interval_ms_with_heat,
};
use crate::gun_fsm::shooter_state::{ReloadState, ShooterState};
use crate::gunpack::gun_data::{BoltType, FireMode, GunData, ReloadType};
use crate::gunpack::lua_sandbox::{LuaSandbox, run_checked};
use crate::gunpack::{GunPackError, ResourceId};

/// One call's budget: a tick of the longest of the default pack's scripts takes a small part of it.
const FUEL: i32 = 200_000;

const API: &str = r####"
NOT_RELOADING = 0
EMPTY_RELOAD_FEEDING = 1
EMPTY_RELOAD_FINISHING = 2
TACTICAL_RELOAD_FEEDING = 3
TACTICAL_RELOAD_FINISHING = 4
AUTO = 0
SEMI = 1
BURST = 2
UNKNOWN = 3

local Api = {}
Api.__index = Api
-- One api object and one cache for each shooter: a delayed task keeps using its own.
local apis = {}
local caches = {}
local tasks = {}
local params = {}

local function whole(n) return math.floor(n + 0) end
local function between(v, low, high) return math.max(low, math.min(v, high)) end

function Api:shootOnce(consume)
    local c = self.c
    c.shot_count = c.shot_count + 1
    c.shots[c.shot_count] = { consume = consume and true or false,
        damage = c.damage_multiplier, speed = c.speed_multiplier }
end
function Api:handleShootHeat() end
function Api:getReloadTime()
    if self.c.reload_ts < 0 then return 0 end
    return self.c.now - self.c.reload_ts
end
function Api:getBoltTime()
    if not self.c.bolting then return 0 end
    return self.c.now - self.c.bolt_ts
end
function Api:getShootInterval() return self.c.shoot_interval end
function Api:getLastShootTimestamp() return self.c.last_shoot_ts end
function Api:adjustShootInterval(by) self.c.shoot_adjust = self.c.shoot_adjust + by end
function Api:adjustReloadTime(by) self.c.reload_ts = self.c.reload_ts - by end
function Api:adjustBoltTime(by) self.c.bolt_ts = self.c.bolt_ts - by end
function Api:getAimingProgress() return self.c.aiming end
function Api:getChargeProgress() return self.c.charge end
function Api:hasChargeData() return self.c.has_charge end
function Api:getMaxCharge() return self.c.max_charge end
function Api:getFireThreshold() return self.c.fire_threshold end
function Api:getChargeRatio()
    if self.c.max_charge <= 0 then return 0 end
    return between(self.c.charge / self.c.max_charge, 0, 1)
end
function Api:setShotDamageMultiplier(m) self.c.damage_multiplier = between(m, 0, 256) end
function Api:getShotDamageMultiplier() return self.c.damage_multiplier end
function Api:setProjectileSpeedMultiplier(m) self.c.speed_multiplier = between(m, 0, 256) end
function Api:getProjectileSpeedMultiplier() return self.c.speed_multiplier end
function Api:getReloadStateType() return self.c.reload_state end
function Api:getFireMode() return self.c.fire_mode end
function Api:isShootingNeedConsumeAmmo() return self.c.shooting_consumes end
function Api:isReloadingNeedConsumeAmmo() return self.c.reloading_consumes end
function Api:getNeededAmmoAmount() return self.c.max_ammo - self.c.ammo end
function Api:getAmmoAmount() return self.c.ammo end
function Api:getAmmoCountInMagazine() return self.c.ammo end
function Api:getMaxAmmoCount() return self.c.max_ammo end
function Api:getMagExtentLevel() return self.c.mag_level end
function Api:useInventoryAmmo() return self.c.from_inventory end
function Api:consumeAmmoFromPlayer(n)
    local c = self.c
    if c.from_inventory and not c.reloading_consumes then return n end
    local got = whole(between(n, 0, c.reserve))
    c.reserve = c.reserve - got
    c.consumed = c.consumed + got
    return got
end
function Api:hasAmmoToConsume()
    return not self.c.reloading_consumes or self.c.reserve > 0
end
function Api:putAmmoInMagazine(n)
    if n < 0 then return 0 end
    local c = self.c
    local all = c.ammo + whole(n)
    c.ammo = math.min(all, c.max_ammo)
    return all - c.ammo
end
function Api:removeAmmoFromMagazine(n)
    if n < 0 then return 0 end
    local c = self.c
    local got = math.min(c.ammo, whole(n))
    c.ammo = c.ammo - got
    return got
end
function Api:reduceAmmoOnce()
    local c = self.c
    if c.bolt == 1 then
        if not self:hasAmmoInBarrel() then return false end
        c.barrel = false
        return true
    end
    if c.from_inventory then
        if self:consumeAmmoFromPlayer(1) == 1 then return true end
    elseif c.ammo > 0 then
        c.ammo = c.ammo - 1
        return true
    end
    if c.bolt == 2 and c.barrel then
        c.barrel = false
        return true
    end
    return false
end
function Api:unloadAmmo(barrel, amount)
    local c = self.c
    if (barrel ~= 0 and barrel ~= 1) or amount < -1 or c.from_inventory then return 0 end
    local got = c.ammo
    if amount ~= -1 then got = math.min(got, whole(amount)) end
    c.ammo = c.ammo - got
    if barrel == 1 and self:hasAmmoInBarrel() then
        c.barrel = false
        got = got + 1
    end
    if c.refunds then
        c.refund = c.refund + got
        c.reserve = c.reserve + got
    end
    return got
end
function Api:hasAmmoInBarrel() return c_bolt_holds(self.c) and self.c.barrel end
function Api:setAmmoInBarrel(on) self.c.barrel = on and true or false end
function Api:cacheScriptData(data) caches[self.key] = data end
function Api:getCachedScriptData()
    local data = caches[self.key]
    if data == false then return nil end
    return data
end
function Api:getScriptParams() return params[self.c.gun] or {} end
function Api:safeAsyncTask(task, delay, period, cycles)
    local own = tasks[self.key]
    self.c.asked_later = true
    own[#own + 1] = { run = task, at = self.c.now + delay, period = period, left = cycles }
end
function Api:getCurrentTimestamp() return self.c.now end
function Api:getRealSystemTimestamp() return self.c.now end
function Api:getAttachment(slot) return self.c.attachments[slot] or "tacz:empty" end
function Api:getCachedProperty(id)
    local v = self.c.properties[id]
    if v == nil then error("unknown gun property: " .. tostring(id)) end
    return v
end
function Api:setHeatAmount(v) self.c.heat = math.max(0, v) end
function Api:getHeatAmount() return self.c.heat end
function Api:hasHeatData() return self.c.has_heat end
function Api:getHeatMinRpm() return self.c.heat_min_rpm end
function Api:getHeatMaxRpm() return self.c.heat_max_rpm end
function Api:getHeatMinInaccuracy() return self.c.heat_min_inaccuracy end
function Api:getHeatMaxInaccuracy() return self.c.heat_max_inaccuracy end
function Api:getHeatMax() return self.c.heat_max end
function Api:getHeatPerShot() return self.c.heat_per_shot end
function Api:isOverheatLocked() return self.c.overheated end
function Api:setOverheatLocked(on) self.c.overheated = on and true or false end
function Api:getOverheatTime() return self.c.overheat_time end
function Api:getCoolingDelay() return self.c.cooling_delay end
function Api:calcHeatReduction(since)
    return (self.c.now - since) / 10000 * self.c.cooling_multiplier
end
function Api:getBoltByInt() return self.c.bolt end
function Api:getBolt() return self.c.bolt end

function c_bolt_holds(c) return c.bolt ~= 3 end

-- What a script keeps on the gun itself (`LuaNbtAccessor`). `own` is saved with it; what the port
-- keeps of a gun in other ways can be read by the names TaCZ has for it.
local Nbt = {}
Nbt.__index = Nbt
local function nbt_of(own, known) return setmetatable({ own = own, known = known }, Nbt) end
local function kept(n, key)
    local v = n.own[key]
    if v == nil and n.known then v = n.known[key] end
    return v
end
local function number_kept(n, key)
    local v = kept(n, key)
    if v == true then return 1 end
    if type(v) == "number" then return v end
    return 0
end
function Nbt:contains(key) return kept(self, key) ~= nil end
function Nbt:newCompoundTag() return nbt_of({}) end
function Nbt:getInt(key) return whole(number_kept(self, key)) end
function Nbt:getLong(key) return whole(number_kept(self, key)) end
function Nbt:getDouble(key) return number_kept(self, key) end
function Nbt:getFloat(key) return number_kept(self, key) end
function Nbt:getString(key)
    local v = kept(self, key)
    if type(v) == "string" then return v end
    return ""
end
function Nbt:getBoolean(a, b)
    if b ~= nil then return a:getBoolean(b) end
    local v = kept(self, a)
    return v == true or (type(v) == "number" and v ~= 0)
end
function Nbt:getCompound(key)
    local v = self.own[key]
    if type(v) ~= "table" then return nil end
    return nbt_of(v)
end
function Nbt:putInt(key, v) self.own[key] = whole(v) end
function Nbt:putLong(key, v) self.own[key] = whole(v) end
function Nbt:putDouble(key, v) self.own[key] = v + 0 end
function Nbt:putFloat(key, v) self.own[key] = v + 0 end
function Nbt:putString(key, v) self.own[key] = tostring(v) end
function Nbt:putBoolean(key, v) self.own[key] = v and true or false end
function Nbt:putCompound(key, v) if v ~= nil then self.own[key] = v.own end end
function Api:getNbt()
    self.c.nbt_asked = true
    return nbt_of(self.c.nbt, self.c.nbt_known)
end

-- The shooter (`LuaEntityAccessor`).
local Body = {}
Body.__index = Body
function Api:getEntityUtil() return setmetatable({ c = self.c }, Body) end
local function say(c, bar, what)
    if type(what) == "string" then what = { text = what } end
    c.said_count = c.said_count + 1
    c.said[c.said_count] = { bar = bar, what = what }
end
function Body:sendSystemMessage(what) say(self.c, false, what) end
function Body:sendActionBar(what) say(self.c, true, what) end
function Body:getHealth() return self.c.health end
function Body:hurt(by)
    if by <= 0 or self.c.health <= 0 then return false end
    self.c.hurts = self.c.hurts + by
    return true
end
function Body:literal(text) return { text = tostring(text) } end
function Body:translatable(key, ...) return { translate = tostring(key), with = { ... } } end

function __gun_has(module, name)
    return type(module) == "table" and type(module[name]) == "function"
end
local function api_of(key, c)
    local api = apis[key]
    if api == nil then
        api = setmetatable({ key = key }, Api)
        apis[key] = api
    end
    if tasks[key] == nil then tasks[key] = {} end
    if caches[key] == nil then caches[key] = false end
    api.c = c
    return api
end
function __gun_params(gun, table) params[gun] = table end
-- A gun is drawn or put away: nothing of the last one's stays.
function __gun_forget(key)
    caches[key] = false
    tasks[key] = {}
end
function __gun_call(module, name, key, c, arg)
    local a, b = module[name](api_of(key, c), arg)
    if type(a) == "boolean" then a = a and 1 or 0 end
    c.result = a or -1
    c.result2 = b or -1
    c.answered = a ~= nil
end
function __gun_property(module, method, key, c, id, value)
    __answer = module[method](api_of(key, c), id, value)
end
function __gun_spread(module, key, c, n, spread)
    local at = module.calcSpread(api_of(key, c), n, spread)
    __answer, __answer2 = nil, nil
    if type(at) == "table" then __answer, __answer2 = at[1], at[2] end
end
function __gun_tasks(key, c)
    local api = api_of(key, c)
    local kept = {}
    for _, t in ipairs(tasks[key]) do
        local again = true
        local rounds = 0
        while again and t.left ~= 0 and t.at <= c.now and rounds < 20 do
            again = t.run() and true or false
            t.left = t.left - 1
            t.at = t.at + math.max(t.period, 1)
            rounds = rounds + 1
        end
        if again and t.left ~= 0 then kept[#kept + 1] = t end
    end
    tasks[key] = kept
end
"####;

/// Who shoots what, as a script sees it.
#[derive(Clone, Copy, Debug)]
pub struct ScriptInput<'a> {
    /// The shooter, by whom caches and delayed tasks are kept.
    pub shooter: u64,
    pub now_ms: i64,
    /// Rounds the shooter has for this gun, of every kind it can be fed with.
    pub reserve: u32,
    /// The shooter's health.
    pub health: f32,
    /// Reloading takes them (false in creative).
    pub reloading_consumes: bool,
    /// Firing empties the magazine.
    pub shooting_consumes: bool,
    pub max_ammo: u32,
    pub mag_level: u32,
    pub gun: &'a GunData,
    pub cache: &'a AttachmentCacheProperty,
}

/// One `shootOnce` of a script.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScriptShot {
    pub consume: bool,
    pub damage: f32,
    pub speed: f32,
}
/// What a call did besides changing the gun and the shooter's state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScriptOutcome {
    /// Rounds taken from the shooter.
    pub consumed: u32,
    /// Rounds given back to them.
    pub refund: u32,
    pub shots: Vec<ScriptShot>,
    /// Added to the time of the last shot, in milliseconds.
    pub shoot_adjust_ms: i64,
    /// Its first and second result. A boolean counts as 1 or 0.
    pub result: i64,
    pub result2: i64,
    /// It left a task for later.
    pub asked_later: bool,
    /// What it tells the shooter: above the hotbar or in the chat, as the game's own text in JSON.
    pub said: Vec<(bool, serde_json::Value)>,
    /// Damage it does to them.
    pub hurts: f32,
}

/// The scripts of one loaded set of gunpacks, on one virtual machine.
pub struct GunScripts {
    vm: LuaSandbox,
    /// By script and function, whether it is there.
    known: HashMap<(ResourceId, &'static str), bool>,
    /// Guns whose parameters the machine has.
    params: HashMap<ResourceId, ()>,
    /// Shooters whose script asked for a delayed task.
    busy: HashSet<u64>,
}

// SAFETY: as for `AnimSm`: the machine owns everything it points to, and is reached only through
// the runtime's `Mutex`, so by one thread at a time.
unsafe impl Send for GunScripts {}

fn number_in<'gc>(ctx: piccolo::Context<'gc>, t: Table<'gc>, k: &'static str) -> f64 {
    let v = t.get(ctx, k).to_number().unwrap_or(0.0);
    if v.is_finite() { v } else { 0.0 }
}
fn flag_in<'gc>(ctx: piccolo::Context<'gc>, t: Table<'gc>, k: &'static str) -> bool {
    matches!(t.get(ctx, k), Value::Boolean(true))
}
fn text_key(id: &ResourceId) -> String {
    id.to_string()
}

impl GunScripts {
    pub fn new(scripts: &BTreeMap<ResourceId, String>) -> Result<Self, GunPackError> {
        // `require("tacz_name")` and `require("tacz:name")` both name `tacz:name`.
        let mut all = crate::client_render::anim_sm::script_map(scripts);
        all.extend(scripts.iter().map(|(id, s)| (id.clone(), s.clone())));
        let mut me = Self {
            vm: LuaSandbox::new_shared(Arc::new(all))?,
            known: HashMap::new(),
            params: HashMap::new(),
            busy: HashSet::new(),
        };
        me.chunk("@gun_api", API)?;
        Ok(me)
    }

    fn chunk(&mut self, name: &str, code: &str) -> Result<(), GunPackError> {
        let lua = self.vm.lua_mut();
        let exec = lua
            .try_enter(|ctx| {
                let closure = Closure::load(ctx, Some(name), code.as_bytes())?;
                Ok(ctx.stash(Executor::start(ctx, closure.into(), ())))
            })
            .map_err(|e| GunPackError::LuaError(format!("{name}: {e}")))?;
        run_checked(lua, &exec, FUEL)
    }

    /// Whether the gun's script handles `name` itself. A script that doesn't load handles nothing.
    pub fn has(&mut self, gun: &GunData, name: &'static str) -> bool {
        let Some(script) = &gun.script else {
            return false;
        };
        let key = (script.clone(), name);
        if let Some(&known) = self.known.get(&key) {
            return known;
        }
        let ask = format!("__answer = __gun_has(require(\"{}\"), \"{name}\")", text_key(script));
        let there = match self.chunk("@gun_script_load", &ask) {
            Ok(()) => self.vm.lua_mut().enter(|ctx| {
                matches!(ctx.get_global("__answer"), Value::Boolean(true))
            }),
            Err(e) => {
                log::warn!("[tacz] gun script '{script}' can't be used: {e}");
                false
            }
        };
        self.known.insert(key, there);
        there
    }

    /// Lets go of what the shooter's last gun kept.
    pub fn forget(&mut self, shooter: u64) {
        let _ = self.chunk("@gun_forget", &format!("__gun_forget(\"{shooter:x}\")"));
    }

    /// Calls `name` of the gun's script and takes its changes over into `item` and `state`.
    pub fn call(
        &mut self,
        name: &'static str,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
        arg: Option<f64>,
    ) -> Result<ScriptOutcome, GunPackError> {
        let Some(script) = input.gun.script.clone() else {
            return Err(GunPackError::LuaError("the gun has no script".into()));
        };
        self.give_params(input.gun, &item.gun_id)?;
        if std::mem::take(&mut state.script_fresh) {
            self.forget(input.shooter);
        }
        self.hand_over(input, item, state)?;
        let arg = arg.map_or_else(|| "nil".to_owned(), |a| format!("{a}"));
        let run = format!(
            "__gun_call(require(\"{}\"), \"{name}\", \"{:x}\", __gun_c, {arg})",
            text_key(&script),
            input.shooter
        );
        self.chunk("@gun_call", &run)?;
        let out = self.take_back(item, state)?;
        if out.asked_later {
            self.busy.insert(input.shooter);
        }
        Ok(out)
    }

    /// What the gun's `modify_property` makes of a number it is about to use. One that fails, or
    /// answers with no number, leaves it as it was (`ModernKineticGunItem.modifyProperty`).
    fn property(&mut self, input: &ScriptInput<'_>, id: &str, value: Value<'static>) -> Option<Value<'static>> {
        let script = text_key(input.gun.script.as_ref()?);
        let value = match value {
            Value::Boolean(b) => b.to_string(),
            Value::Integer(n) => n.to_string(),
            Value::Number(n) if n.is_finite() => format!("{n:?}"),
            _ => return None,
        };
        let key = input.shooter;
        let run = format!(
            "__gun_property(require(\"{script}\"), \"modify_property\", \"{key:x}\", __gun_c, \"{id}\", {value})"
        );
        if let Err(e) = self.chunk("@gun_property", &run) {
            log::warn!("[tacz] gun script '{script}' failed to change {id}: {e}");
            return None;
        }
        self.vm.lua_mut().enter(|ctx| match ctx.get_global("__answer") {
            Value::Boolean(b) => Some(Value::Boolean(b)),
            Value::Integer(n) => Some(Value::Integer(n)),
            Value::Number(n) if n.is_finite() => Some(Value::Number(n)),
            _ => None,
        })
    }
    fn number(&mut self, input: &ScriptInput<'_>, id: &str, v: &mut f32) {
        match self.property(input, id, Value::Number(f64::from(*v))) {
            Some(Value::Integer(n)) => *v = n as f32,
            Some(Value::Number(n)) => *v = n as f32,
            _ => {}
        }
    }
    fn whole(&mut self, input: &ScriptInput<'_>, id: &str, v: i64) -> i64 {
        match self.property(input, id, Value::Integer(v)) {
            Some(Value::Integer(n)) => n,
            Some(Value::Number(n)) => n as i64,
            _ => v,
        }
    }
    fn flag(&mut self, input: &ScriptInput<'_>, id: &str, v: &mut bool) {
        if let Some(Value::Boolean(b)) = self.property(input, id, Value::Boolean(*v)) {
            *v = b;
        }
    }

    /// Lets the gun's script change the numbers of the shots in `out` and where their bullets go;
    /// `first` when they are the ones a burst starts with.
    ///
    /// TaCZ asks for the damage as each bullet lands. Here it is asked for every distance as the
    /// shot goes, which comes to the same as long as the script goes by the damage alone.
    pub fn touch_up(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
        out: &mut [FsmOutput],
        first: bool,
    ) {
        let gun = input.gun;
        let (changes, aims) = (self.has(gun, "modify_property"), self.has(gun, "calcSpread"));
        let shots = out.iter().any(|o| matches!(o, FsmOutput::SpawnBullet(_)));
        if !shots || !(changes || aims) {
            return;
        }
        let ready = self
            .give_params(gun, &item.gun_id)
            .and_then(|()| self.hand_over(input, item, state));
        if let Err(e) = ready {
            log::warn!("[tacz] {e}");
            return;
        }
        for o in out.iter_mut() {
            match o {
                FsmOutput::SpawnBullet(spec) => {
                    if changes {
                        self.change_shot(input, item, state, spec);
                    }
                    if aims {
                        spec.pattern = self.pattern(input, spec.bullet_amount, spec.spread);
                    }
                }
                FsmOutput::PlaySound { sound_name, distance, .. }
                    if changes && matches!(&**sound_name, "shoot" | "silence") =>
                {
                    let d = self.whole(input, "sound_distance", i64::from(*distance));
                    *distance = d.clamp(0, 1 << 20) as i32;
                }
                _ => {}
            }
        }
        if changes && first {
            let burst = item.fire_mode == FireMode::Burst;
            let count = if burst { i64::from(gun.burst_data.unwrap_or_default().count) } else { 1 };
            let wait = if burst { burst_bpm_interval_ms(gun, input.cache.rpm) } else { 1 };
            let count = self.whole(input, "burst_count", count).clamp(1, 1000);
            let wait = self.whole(input, "burst_shoot_interval", wait).max(1);
            state.burst_remaining = (count - 1) as u32;
            state.burst_interval_ms = wait;
            state.burst_next_shot_ms = if count > 1 { input.now_ms + wait } else { -1 };
        }
    }

    fn change_shot(
        &mut self,
        input: &ScriptInput<'_>,
        item: &GunItemState,
        state: &ShooterState,
        spec: &mut crate::gun_fsm::service::BulletSpawnSpec,
    ) {
        if let Some(heat) = input.gun.heat {
            let mut most = heat.max;
            self.number(input, "max_heat", &mut most);
            if most != heat.max && most > 0.0 {
                let mut hot = input.gun.clone();
                let was = heat_lerp_inaccuracy(&hot, item);
                hot.heat = Some(crate::gunpack::gun_data::GunHeatData { max: most, ..heat });
                if was > 0.0 {
                    spec.spread *= heat_lerp_inaccuracy(&hot, item) / was;
                }
            }
        }
        self.number(input, "inaccuracy", &mut spec.spread);
        spec.spread = spec.spread.max(0.0);
        // The script that fired the shot may have set a factor of its own on it.
        let factor = if input.cache.ammo_speed > 0.0 { spec.speed / input.cache.ammo_speed } else { 1.0 };
        let mut speed = input.cache.ammo_speed;
        self.number(input, "ammo_speed", &mut speed);
        spec.speed = (speed * factor).max(0.0);
        let bullets = self.whole(input, "bullet_amount", i64::from(spec.bullet_amount));
        spec.bullet_amount = bullets.clamp(1, 1000) as u32;
        spec.recoil_push = push_of(input.cache, state, spec.bullet_amount);
        self.number(input, "armor_ignore", &mut spec.armor_ignore);
        self.number(input, "head_shot", &mut spec.head_shot_multiplier);
        self.number(input, "knockback", &mut spec.knockback);
        self.number(input, "effective_range", &mut spec.effective_range);
        spec.pierce = self.whole(input, "pierce", i64::from(spec.pierce)).clamp(1, 1 << 20) as u32;

        let b = &mut spec.bullet;
        self.number(input, "bullet_life", &mut b.life);
        self.number(input, "bullet_gravity", &mut b.gravity);
        self.number(input, "bullet_friction", &mut b.friction);
        let mut ignite = b.ignite.unwrap_or_default();
        self.flag(input, "ignite_entity", &mut ignite.ignite_entity);
        self.flag(input, "ignite_block", &mut ignite.ignite_block);
        b.ignite = Some(ignite);
        let burn = self.whole(input, "ignite_entity_time", i64::from(b.ignite_entity_time));
        b.ignite_entity_time = burn.clamp(0, 1 << 20) as u32;
        let mut blast = b.explosion.unwrap_or_default();
        self.flag(input, "explode_enabled", &mut blast.explode);
        if blast.explode {
            self.number(input, "explosion_damage", &mut blast.damage);
            self.number(input, "explosion_radius", &mut blast.radius);
            self.flag(input, "explosion_knockback", &mut blast.knockback);
            self.number(input, "explosion_delay", &mut blast.delay);
            self.flag(input, "explosion_destroys_block", &mut blast.destroy_block);
        }
        b.explosion = Some(blast);

        // A bullet of a shotgun has its share of the damage.
        let of = spec.bullet_amount as f32;
        for step in &mut spec.damage_adjust {
            let mut each = (step.damage / of).max(0.0);
            self.number(input, "damage", &mut each);
            step.damage = each * of;
        }
        spec.damage = spec.damage_adjust.first().map_or(spec.damage, |s| s.damage);
    }

    /// Where the script's `calcSpread` sends each bullet. Empty when it leaves that to chance.
    fn pattern(&mut self, input: &ScriptInput<'_>, bullets: u32, spread: f32) -> Vec<[f64; 2]> {
        let Some(script) = input.gun.script.as_ref().map(text_key) else {
            return Vec::new();
        };
        let mut all = Vec::new();
        for n in 0..bullets {
            let key = input.shooter;
            let run = format!("__gun_spread(require(\"{script}\"), \"{key:x}\", __gun_c, {n}, {spread:?})");
            if let Err(e) = self.chunk("@gun_spread", &run) {
                log::warn!("[tacz] gun script '{script}' failed in calcSpread: {e}");
                return Vec::new();
            }
            let at = self.vm.lua_mut().enter(|ctx| {
                let of = |k| ctx.get_global(k).to_number().filter(|v: &f64| v.is_finite());
                Some([of("__answer")?, of("__answer2")?])
            });
            let Some(at) = at else { return Vec::new() };
            all.push(at);
        }
        all
    }

    /// Runs the shooter's delayed tasks that are due.
    pub fn tasks(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Option<ScriptOutcome> {
        if !self.busy.contains(&input.shooter) || state.script_failed {
            return None;
        }
        if state.script_fresh {
            // They were the last gun's.
            self.busy.remove(&input.shooter);
            return None;
        }
        let run = format!("__gun_tasks(\"{:x}\", __gun_c)", input.shooter);
        let done = self
            .hand_over(input, item, state)
            .and_then(|()| self.chunk("@gun_tasks", &run))
            .and_then(|()| self.take_back(item, state));
        match done {
            Ok(o) => Some(o),
            Err(e) => {
                Self::failed("a delayed task", input, state, &e);
                None
            }
        }
    }

    fn give_params(&mut self, gun: &GunData, id: &ResourceId) -> Result<(), GunPackError> {
        if self.params.contains_key(id) {
            return Ok(());
        }
        let params = serde_json::Value::Object(gun.script_param.clone().into_iter().collect());
        self.vm
            .lua_mut()
            .try_enter(|ctx| {
                let table = crate::client_render::anim_sm::json_to_lua(ctx, &params);
                ctx.set_global("__gun_p", table)?;
                Ok(())
            })
            .map_err(|e| GunPackError::LuaError(format!("script params: {e}")))?;
        self.chunk("@gun_params", &format!("__gun_params(\"{id}\", __gun_p)"))?;
        self.params.insert(id.clone(), ());
        Ok(())
    }

    fn hand_over(
        &mut self,
        input: &ScriptInput<'_>,
        item: &GunItemState,
        state: &ShooterState,
    ) -> Result<(), GunPackError> {
        let gun = input.gun;
        let infinite = gun.reload.infinite;
        let heat = gun.heat;
        let charge = gun.charging_for(item.fire_mode).copied();
        let interval = match item.fire_mode {
            FireMode::Burst => burst_min_interval_ms(gun, input.cache.rpm),
            _ => rpm_to_interval_ms_with_heat(input.cache.rpm.max(1), gun, item),
        };
        let refunds = input.reloading_consumes
            && !infinite
            && gun.reload.reload_type != ReloadType::Fuel;
        let numbers: &[(&'static str, f64)] = &[
            ("now", input.now_ms as f64),
            ("ammo", f64::from(item.ammo_count)),
            ("max_ammo", f64::from(input.max_ammo)),
            ("reserve", f64::from(input.reserve)),
            ("mag_level", f64::from(input.mag_level)),
            ("reload_ts", state.reload_timestamp as f64),
            ("bolt_ts", state.bolt_timestamp as f64),
            ("last_shoot_ts", state.last_shoot_timestamp as f64),
            ("shoot_interval", (interval - 5).max(0) as f64),
            ("shoot_adjust", 0.0),
            ("shot_count", 0.0),
            ("damage_multiplier", 1.0),
            ("speed_multiplier", 1.0),
            ("consumed", 0.0),
            ("refund", 0.0),
            ("said_count", 0.0),
            ("hurts", 0.0),
            ("health", f64::from(input.health)),
            ("aiming", f64::from(state.aiming_progress)),
            ("charge", f64::from(state.charge_progress)),
            ("max_charge", charge.map_or(0.0, |c| f64::from(c.max_charge))),
            ("fire_threshold", charge.map_or(0.0, |c| f64::from(c.fire_threshold))),
            ("heat", f64::from(item.heat_amount)),
            ("heat_max", heat.map_or(0.0, |h| f64::from(h.max))),
            ("heat_per_shot", heat.map_or(0.0, |h| f64::from(h.per_shot))),
            ("heat_min_rpm", heat.map_or(0.0, |h| f64::from(h.min_rpm_mod))),
            ("heat_max_rpm", heat.map_or(0.0, |h| f64::from(h.max_rpm_mod))),
            ("heat_min_inaccuracy", heat.map_or(0.0, |h| f64::from(h.min_inaccuracy))),
            ("heat_max_inaccuracy", heat.map_or(0.0, |h| f64::from(h.max_inaccuracy))),
            ("overheat_time", heat.map_or(0.0, |h| h.over_heat_time as f64)),
            ("cooling_delay", heat.map_or(0.0, |h| h.cooling_delay as f64)),
            ("cooling_multiplier", heat.map_or(0.0, |h| f64::from(h.cooling_multiplier))),
            ("result", -1.0),
            ("result2", -1.0),
        ];
        let whole: &[(&'static str, i64)] = &[
            ("reload_state", state.reload_state as i64),
            ("fire_mode", match item.fire_mode {
                FireMode::Auto => 0,
                FireMode::Semi => 1,
                FireMode::Burst => 2,
                FireMode::Unknown => 3,
            }),
            ("bolt", match gun.bolt {
                BoltType::ManualAction => 1,
                BoltType::ClosedBolt => 2,
                BoltType::OpenBolt => 3,
            }),
        ];
        let flags: &[(&'static str, bool)] = &[
            ("barrel", item.has_bullet_in_barrel),
            ("bolting", state.is_bolting),
            ("overheated", item.overheated),
            ("from_inventory", gun.reload.fed_from_inventory()),
            ("reloading_consumes", input.reloading_consumes && !infinite),
            ("shooting_consumes", input.shooting_consumes),
            ("refunds", refunds),
            ("has_heat", heat.is_some()),
            ("has_charge", charge.is_some()),
            ("answered", false),
            ("asked_later", false),
            ("nbt_asked", false),
        ];
        let properties: &[(&'static str, f64)] = &[
            ("ads", f64::from(input.cache.ads_time)),
            ("ammo_speed", f64::from(input.cache.ammo_speed)),
            ("armor_ignore", f64::from(input.cache.armor_ignore)),
            ("effective_range", f64::from(input.cache.effective_range)),
            ("head_shot", f64::from(input.cache.head_shot_multiplier)),
            ("knockback", f64::from(input.cache.knockback)),
            ("pierce", f64::from(input.cache.pierce)),
            ("rpm", f64::from(input.cache.rpm)),
            ("weight_modifier", f64::from(input.cache.weight)),
        ];
        self.vm
            .lua_mut()
            .try_enter(|ctx| {
                let c = Table::new(&ctx);
                for (k, v) in numbers {
                    c.set(ctx, *k, *v)?;
                }
                for (k, v) in whole {
                    c.set(ctx, *k, *v)?;
                }
                for (k, v) in flags {
                    c.set(ctx, *k, *v)?;
                }
                c.set(ctx, "gun", ctx.intern(item.gun_id.to_string().as_bytes()))?;
                c.set(ctx, "shots", Table::new(&ctx))?;
                c.set(ctx, "said", Table::new(&ctx))?;
                let own = serde_json::Value::Object(item.script_data.clone());
                c.set(ctx, "nbt", crate::client_render::anim_sm::json_to_lua(ctx, &own))?;
                let mode = match item.fire_mode {
                    FireMode::Auto => "AUTO",
                    FireMode::Semi => "SEMI",
                    FireMode::Burst => "BURST",
                    FireMode::Unknown => "UNKNOWN",
                };
                let known = serde_json::json!({
                    "GunId": item.gun_id.to_string(),
                    "GunFireMode": mode,
                    "GunCurrentAmmoCount": item.ammo_count,
                    "HasBulletInBarrel": item.has_bullet_in_barrel,
                    "HeatAmount": item.heat_amount,
                    "OverHeated": item.overheated,
                    "DummyAmmo": item.dummy_ammo,
                });
                c.set(ctx, "nbt_known", crate::client_render::anim_sm::json_to_lua(ctx, &known))?;
                let attached = Table::new(&ctx);
                for (slot, a) in &item.attachments {
                    let name = slot.script_name();
                    attached.set(ctx, name, ctx.intern(a.attachment_id.to_string().as_bytes()))?;
                }
                c.set(ctx, "attachments", attached)?;
                let cached = Table::new(&ctx);
                for (k, v) in properties {
                    cached.set(ctx, *k, *v)?;
                }
                c.set(ctx, "properties", cached)?;
                ctx.set_global("__gun_c", c)?;
                Ok(())
            })
            .map_err(|e| GunPackError::LuaError(format!("script input: {e}")))
    }

    fn take_back(
        &mut self,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Result<ScriptOutcome, GunPackError> {
        let mut out = ScriptOutcome::default();
        self.vm.lua_mut().enter(|ctx| {
            let Value::Table(c) = ctx.get_global("__gun_c") else {
                return;
            };
            let num = |t, k| number_in(ctx, t, k);
            let flag = |t, k| flag_in(ctx, t, k);
            let count = |k: &'static str| num(c, k).round().clamp(0.0, 1e9) as u32;
            item.ammo_count = count("ammo");
            item.has_bullet_in_barrel = flag(c, "barrel");
            item.heat_amount = num(c, "heat") as f32;
            item.overheated = flag(c, "overheated");
            state.reload_timestamp = num(c, "reload_ts") as i64;
            state.bolt_timestamp = num(c, "bolt_ts") as i64;
            out.asked_later = flag(c, "asked_later");
            out.consumed = count("consumed");
            out.refund = count("refund");
            out.shoot_adjust_ms = num(c, "shoot_adjust") as i64;
            out.result = num(c, "result") as i64;
            out.result2 = num(c, "result2") as i64;
            out.hurts = num(c, "hurts") as f32;
            if flag(c, "nbt_asked")
                && let Some(serde_json::Value::Object(own)) = lua_to_json(c.get(ctx, "nbt"), 0)
            {
                // It travels with the gun, so there is an end to it.
                if serde_json::to_string(&own).is_ok_and(|s| s.len() <= MOST_DATA) {
                    item.script_data = own;
                } else {
                    log::warn!("[tacz] the script of {} wants to keep too much on the gun", item.gun_id);
                }
            }
            if let Value::Table(said) = c.get(ctx, "said") {
                for i in 1..=i64::from(count("said_count").min(8)) {
                    if let Value::Table(s) = said.get(ctx, i)
                        && let Some(what) = lua_to_json(s.get(ctx, "what"), 0)
                    {
                        out.said.push((flag(s, "bar"), what));
                    }
                }
            }
            if let Value::Table(shots) = c.get(ctx, "shots") {
                for i in 1..=i64::from(count("shot_count").min(64)) {
                    if let Value::Table(s) = shots.get(ctx, i) {
                        out.shots.push(ScriptShot {
                            consume: flag(s, "consume"),
                            damage: num(s, "damage") as f32,
                            speed: num(s, "speed") as f32,
                        });
                    }
                }
            }
        });
        Ok(out)
    }
}

/// The most a script may keep on a gun, in bytes.
const MOST_DATA: usize = 8 * 1024;

/// A table of a script as plain data. A list stays one; functions and the like are left out.
fn lua_to_json(v: Value<'_>, deep: u32) -> Option<serde_json::Value> {
    Some(match v {
        Value::Boolean(b) => b.into(),
        Value::Integer(n) => n.into(),
        Value::Number(n) => serde_json::Number::from_f64(n)?.into(),
        Value::String(s) => String::from_utf8_lossy(s.as_bytes()).into_owned().into(),
        Value::Table(t) if deep < 16 => {
            let (mut map, mut list) = (serde_json::Map::new(), Vec::new());
            for (key, value) in t.iter() {
                let Some(value) = lua_to_json(value, deep + 1) else { continue };
                match key {
                    Value::String(k) => _ = map.insert(String::from_utf8_lossy(k.as_bytes()).into_owned(), value),
                    Value::Integer(_) => list.push(value),
                    _ => {}
                }
            }
            if map.is_empty() && !list.is_empty() { list.into() } else { map.into() }
        }
        _ => return None,
    })
}

/// A script's reload state number (`ReloadState.StateType` in its order).
pub fn reload_state_of(n: i64) -> ReloadState {
    match n {
        1 => ReloadState::EmptyReloadFeeding,
        2 => ReloadState::EmptyReloadFinishing,
        3 => ReloadState::TacticalReloadFeeding,
        4 => ReloadState::TacticalReloadFinishing,
        _ => ReloadState::NotReloading,
    }
}

/// A script's answers, put into the shooter's state and told as the service tells its own.
impl GunScripts {
    /// Pauses the gun's script until it is drawn again (`GunScriptGuard.java`).
    fn failed(name: &str, input: &ScriptInput<'_>, state: &mut ShooterState, e: &GunPackError) {
        let script = input.gun.script.as_ref().map_or("", |s| s.path());
        log::warn!("[tacz] gun script '{script}' failed in {name}, paused until the next draw: {e}");
        state.script_failed = true;
        state.reload_state = ReloadState::NotReloading;
        state.reload_timestamp = -1;
        state.is_bolting = false;
        state.bolt_timestamp = -1;
    }
    fn handles(&mut self, input: &ScriptInput<'_>, state: &ShooterState, name: &'static str) -> bool {
        !state.script_failed && self.has(input.gun, name)
    }
    fn told(outcome: &ScriptOutcome, gun: &GunData, out: &mut Vec<FsmOutput>) {
        if outcome.consumed > 0 {
            out.push(FsmOutput::ConsumeAmmo {
                ammo_id: gun.ammo.clone(),
                count: outcome.consumed,
            });
        }
        if outcome.refund > 0 {
            out.push(FsmOutput::RefundAmmo {
                ammo_id: gun.ammo.clone(),
                count: outcome.refund,
            });
        }
        out.extend(outcome.said.iter().map(|(bar, text)| FsmOutput::Say { bar: *bar, text: text.clone() }));
        if outcome.hurts > 0.0 {
            out.push(FsmOutput::HurtShooter(outcome.hurts));
        }
    }

    /// After a reload began: the script may still refuse it. False when it did.
    pub fn start_reload(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
        out: &mut Vec<FsmOutput>,
    ) -> bool {
        if !self.handles(input, state, "start_reload") {
            return true;
        }
        match self.call("start_reload", input, item, state, None) {
            Ok(o) => {
                Self::told(&o, input.gun, out);
                if o.result == 1 {
                    return true;
                }
                state.reload_state = ReloadState::NotReloading;
                state.reload_timestamp = -1;
            }
            Err(e) => Self::failed("start_reload", input, state, &e),
        }
        false
    }

    /// Asks the script to end the reload early: a gun loaded round by round stops after the one in
    /// hand. Nothing else can be interrupted (`ModernKineticGunItem.interruptReload`).
    pub fn interrupt_reload(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Vec<FsmOutput> {
        let mut out = Vec::new();
        if state.reload_state.is_reloading() && self.handles(input, state, "interrupt_reload") {
            match self.call("interrupt_reload", input, item, state, None) {
                Ok(o) => Self::told(&o, input.gun, &mut out),
                Err(e) => Self::failed("interrupt_reload", input, state, &e),
            }
            out.push(FsmOutput::SyncState);
        }
        out
    }

    /// One tick of a reload the script runs. None when it runs none.
    pub fn tick_reload(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Option<Vec<FsmOutput>> {
        if !self.handles(input, state, "tick_reload") {
            return None;
        }
        let mut out = Vec::new();
        if !state.reload_state.is_reloading() {
            return Some(out);
        }
        let before = (state.reload_state, item.ammo_count, item.has_bullet_in_barrel);
        match self.call("tick_reload", input, item, state, None) {
            Ok(o) => {
                Self::told(&o, input.gun, &mut out);
                state.reload_state = reload_state_of(o.result);
            }
            Err(e) => Self::failed("tick_reload", input, state, &e),
        }
        if !state.reload_state.is_reloading() {
            state.reload_timestamp = -1;
            let is_empty = before.0.is_empty_reload();
            out.push(FsmOutput::ReloadFinished { is_empty });
        }
        if before != (state.reload_state, item.ammo_count, item.has_bullet_in_barrel) {
            out.push(FsmOutput::SyncState);
        }
        Some(out)
    }

    /// After the bolt began to move: the script may refuse it. False when it did.
    pub fn start_bolt(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> bool {
        if !self.handles(input, state, "start_bolt") {
            return true;
        }
        let started = match self.call("start_bolt", input, item, state, None) {
            Ok(o) => o.result == 1,
            Err(e) => {
                Self::failed("start_bolt", input, state, &e);
                false
            }
        };
        if !started {
            state.is_bolting = false;
            state.bolt_timestamp = -1;
        }
        started
    }

    /// Empties the gun as its script does.
    pub fn unload(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Vec<FsmOutput> {
        let mut out = Vec::new();
        if !self.handles(input, state, "unload_ammo") {
            return out;
        }
        match self.call("unload_ammo", input, item, state, None) {
            Ok(o) => Self::told(&o, input.gun, &mut out),
            Err(e) => Self::failed("unload_ammo", input, state, &e),
        }
        out.push(FsmOutput::SyncState);
        out
    }

    /// One tick of a bolt the script works. None when it works none.
    pub fn tick_bolt(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Option<Vec<FsmOutput>> {
        if !self.handles(input, state, "tick_bolt") {
            return None;
        }
        let mut out = Vec::new();
        if !state.is_bolting {
            return Some(out);
        }
        let before = (item.ammo_count, item.has_bullet_in_barrel);
        match self.call("tick_bolt", input, item, state, None) {
            Ok(o) => {
                Self::told(&o, input.gun, &mut out);
                state.is_bolting = o.result == 1;
            }
            Err(e) => Self::failed("tick_bolt", input, state, &e),
        }
        if !state.is_bolting {
            state.bolt_timestamp = -1;
            out.push(FsmOutput::BoltFinished);
        }
        if !state.is_bolting || before != (item.ammo_count, item.has_bullet_in_barrel) {
            out.push(FsmOutput::SyncState);
        }
        Some(out)
    }

    /// What the script makes of one pull of the trigger. None when it leaves that to the gun. The
    /// gun and shooter it sees are those of the moment the round goes.
    pub fn shoot(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
        out: &mut Vec<FsmOutput>,
    ) -> Option<ScriptOutcome> {
        if !self.handles(input, state, "shoot") {
            return None;
        }
        match self.call("shoot", input, item, state, None) {
            Ok(o) => {
                Self::told(&o, input.gun, out);
                Some(o)
            }
            Err(e) => {
                Self::failed("shoot", input, state, &e);
                Some(ScriptOutcome::default())
            }
        }
    }

    /// Fires as the script says. None when it leaves shots to the gun.
    pub fn fire(
        &mut self,
        fsm: &GunFsmService,
        client_ts: i64,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> Option<(ShootResult, Vec<FsmOutput>)> {
        if !self.handles(input, state, "shoot") {
            return None;
        }
        let (gun, cache, now) = (input.gun, input.cache, input.now_ms);
        // Whether it may fire at all is the gun's to say, before the script is asked.
        let (mut dry_item, mut dry_state) = (item.clone(), state.clone());
        let (may, _) = fsm.try_shoot(now, client_ts, gun, cache, &mut dry_item, &mut dry_state);
        if may != ShootResult::Success {
            return Some((may, Vec::new()));
        }
        let shot_ms = state.base_timestamp + client_ts;
        let before = (state.last_shoot_timestamp, state.shoot_timestamp);
        (state.last_shoot_timestamp, state.shoot_timestamp) = (state.shoot_timestamp, shot_ms);
        let mut out = Vec::new();
        let told = self.shoot(input, item, state, &mut out)?;
        (state.last_shoot_timestamp, state.shoot_timestamp) = before;
        for (n, shot) in told.shots.iter().enumerate() {
            let full = item.clone();
            let mut fired = if n == 0 {
                let (res, fired) = fsm.try_shoot(now, client_ts, gun, cache, item, state);
                if res != ShootResult::Success {
                    return Some((res, out));
                }
                fired
            } else {
                // A second barrel goes with the first, as long as it is loaded.
                if consume_round(gun, item) != ShootResult::Success {
                    break;
                }
                apply_shot_heat(now, gun, item, state);
                build_shot_outputs(gun, cache, item, state)
            };
            if !shot.consume {
                (item.ammo_count, item.has_bullet_in_barrel) =
                    (full.ammo_count, full.has_bullet_in_barrel);
            }
            for o in &mut fired {
                if let FsmOutput::SpawnBullet(b) = o {
                    b.damage_multiplier *= shot.damage;
                    b.speed *= shot.speed;
                }
            }
            out.extend(fired);
        }
        if told.shots.is_empty() {
            (state.last_shoot_timestamp, state.shoot_timestamp) = (before.1, shot_ms);
        }
        state.shoot_timestamp += told.shoot_adjust_ms;
        Some((ShootResult::Success, out))
    }

    /// The script's own cooling. False when the gun's own is to be used.
    pub fn tick_heat(
        &mut self,
        input: &ScriptInput<'_>,
        item: &mut GunItemState,
        state: &mut ShooterState,
    ) -> bool {
        if input.gun.heat.is_none() || !self.handles(input, state, "tick_heat") {
            return false;
        }
        let since = state.heat_timestamp as f64;
        if let Err(e) = self.call("tick_heat", input, item, state, Some(since)) {
            Self::failed("tick_heat", input, state, &e);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gun_fsm::reload_bolt::{
        ReloadStartResult, effective_max_ammo, mag_extend_level, resolved_bolt_times,
    };
    use crate::gun_fsm::service::ShooterTickInput;
    use crate::gunpack::store::GunPackStore;

    /// Loads one round after the other, as the packs' shotguns do, with words of its own.
    const ONE_BY_ONE: &str = r#"
        local M = {}
        function M.shoot(api)
            api:shootOnce(api:isShootingNeedConsumeAmmo())
            if api:getFireMode() == BURST then
                api:setShotDamageMultiplier(0.5)
                api:shootOnce(true)
            end
            api:adjustShootInterval(-100)
        end
        function M.start_reload(api)
            api:cacheScriptData({ loaded = 0, stop = -1 })
            return api:getAttachment("STOCK") == "tacz:empty"
        end
        function M.tick_reload(api)
            local c, p = api:getCachedScriptData(), api:getScriptParams()
            local t = api:getReloadTime()
            if c.stop >= 0 then
                if t - c.stop >= p.ending * 1000 then return NOT_RELOADING, -1 end
                return TACTICAL_RELOAD_FINISHING, 1
            end
            while t >= (c.loaded + 1) * p.loop * 1000 and api:getNeededAmmoAmount() > 0
                    and api:hasAmmoToConsume() do
                api:putAmmoInMagazine(api:consumeAmmoFromPlayer(1))
                c.loaded = c.loaded + 1
            end
            if api:getNeededAmmoAmount() == 0 or not api:hasAmmoToConsume() then c.stop = t end
            return TACTICAL_RELOAD_FEEDING, 1
        end
        function M.interrupt_reload(api)
            api:getCachedScriptData().stop = api:getReloadTime()
        end
        return M
    "#;

    fn gun(json: serde_json::Value) -> GunData {
        serde_json::from_value(json).expect("gun data")
    }
    fn one_by_one() -> (GunScripts, GunData, GunItemState, AttachmentCacheProperty) {
        let id = ResourceId::parse("tacz:one_by_one").unwrap();
        let scripts = GunScripts::new(&[(id, ONE_BY_ONE.to_owned())].into()).unwrap();
        let g = gun(serde_json::json!({
            "ammo": "tacz:12g", "ammo_amount": 5, "bolt": "open_bolt", "rpm": 60,
            "bullet": { "damage": 20.0, "speed": 200 }, "fire_mode": ["semi", "burst"],
            "script": "tacz:one_by_one", "script_param": { "loop": 0.5, "ending": 0.3 }
        }));
        let id = ResourceId::parse("tacz:test_gun").unwrap();
        let mut item = GunItemState::new_for_gun(id, &g);
        (item.ammo_count, item.has_bullet_in_barrel) = (0, false);
        let cache = AttachmentCacheProperty::recompute(&g, &item, &GunPackStore::default());
        (scripts, g, item, cache)
    }
    fn input<'a>(
        now_ms: i64,
        reserve: u32,
        gun: &'a GunData,
        cache: &'a AttachmentCacheProperty,
    ) -> ScriptInput<'a> {
        ScriptInput {
            shooter: 7,
            now_ms,
            reserve,
            health: 20.0,
            reloading_consumes: true,
            shooting_consumes: true,
            max_ammo: gun.ammo_amount,
            mag_level: 0,
            gun,
            cache,
        }
    }
    fn taken(out: &[FsmOutput]) -> u32 {
        out.iter()
            .map(|o| match o {
                FsmOutput::ConsumeAmmo { count, .. } => *count,
                _ => 0,
            })
            .sum()
    }

    #[test]
    fn a_script_keeps_data_on_the_gun_and_speaks_to_its_shooter() {
        let g = gun(serde_json::json!({
            "ammo": "tacz:9mm", "ammo_amount": 10, "rpm": 600, "bolt": "closed_bolt",
            "fire_mode": ["semi"], "script": "tacz:talks",
            "reload": { "type": "magazine", "feed": { "empty": 1.0, "tactical": 1.0 }, "cooldown": { "empty": 1.0, "tactical": 1.0 } },
            "bullet": { "life": 1, "bullet_amount": 1, "damage": 5, "speed": 100 }
        }));
        let code = r#"
            local M = {}
            function M.shoot(api)
                local nbt = api:getNbt()
                nbt:putInt("Shots", nbt:getInt("Shots") + 1)
                local more = nbt:getCompound("More") or nbt:newCompoundTag()
                more:putString("gun", nbt:getString("GunId"))
                more:putBoolean("loud", true)
                nbt:putCompound("More", more)
                local who = api:getEntityUtil()
                who:sendActionBar(who:translatable("some.key", who:literal(nbt:getInt("Shots"))))
                who:sendSystemMessage(who:literal("health " .. who:getHealth()))
                who:hurt(2)
                api:shootOnce(true)
            end
            return M
        "#;
        let scripts = BTreeMap::from([(ResourceId::parse("tacz:talks").unwrap(), code.to_owned())]);
        let mut s = GunScripts::new(&scripts).unwrap();
        let mut item = GunItemState::new_for_gun(ResourceId::parse("tacz:test_gun").unwrap(), &g);
        let cache = AttachmentCacheProperty::recompute(&g, &item, &GunPackStore::default());
        let mut state = ShooterState::default();
        for n in 1..=2 {
            let o = s.call("shoot", &input(1000 * n, 9, &g, &cache), &mut item, &mut state, None).unwrap();
            assert_eq!(o.hurts, 2.0);
            assert_eq!(o.said[0], (true, serde_json::json!({ "translate": "some.key", "with": [{ "text": n.to_string() }] })));
            assert!(!o.said[1].0 && o.said[1].1["text"].as_str().unwrap().starts_with("health 20"));
        }
        assert_eq!(item.script_data["Shots"], 2);
        assert_eq!(item.script_data["More"], serde_json::json!({ "gun": "tacz:test_gun", "loud": true }));
        // It comes back with the gun.
        let json = serde_json::to_string(&item).unwrap();
        assert_eq!(serde_json::from_str::<GunItemState>(&json).unwrap(), item);
    }

    #[test]
    fn rounds_go_in_one_by_one_and_an_interrupt_stops_after_the_one_in_hand() {
        let (mut s, g, mut item, cache) = one_by_one();
        let mut state = ShooterState::default();
        let mut out = Vec::new();
        state.reload_state = ReloadState::TacticalReloadFeeding;
        state.reload_timestamp = 1000;
        assert!(s.start_reload(&input(1000, 9, &g, &cache), &mut item, &mut state, &mut out));
        let mut reserve = 9;
        for now in (1050..=2100).step_by(50) {
            let o = s.tick_reload(&input(now, reserve, &g, &cache), &mut item, &mut state);
            reserve -= taken(&o.unwrap());
        }
        assert_eq!((item.ammo_count, reserve), (2, 7));
        s.interrupt_reload(&input(2100, reserve, &g, &cache), &mut item, &mut state);
        let mut finished = 0;
        for now in (2150..=2600).step_by(50) {
            let o = s.tick_reload(&input(now, reserve, &g, &cache), &mut item, &mut state);
            let o = o.unwrap();
            finished += o.iter().filter(|o| matches!(o, FsmOutput::ReloadFinished { .. })).count();
        }
        assert_eq!((item.ammo_count, finished), (2, 1));
        assert!(!state.reload_state.is_reloading() && state.reload_timestamp == -1);
    }
    #[test]
    fn a_script_fires_as_often_and_as_soon_as_it_says() {
        let (mut s, g, mut item, cache) = one_by_one();
        let mut state = ShooterState::default();
        let fsm = GunFsmService::new();
        item.ammo_count = 5;
        item.fire_mode = FireMode::Semi;
        let shots = |out: &[FsmOutput]| -> Vec<f32> {
            out.iter()
                .filter_map(|o| match o {
                    FsmOutput::SpawnBullet(b) => Some(b.damage_multiplier),
                    _ => None,
                })
                .collect()
        };
        let one = |now, item: &mut _, state: &mut _, s: &mut GunScripts| {
            s.fire(&fsm, now, &input(now, 9, &g, &cache), item, state).unwrap()
        };
        let (res, out) = one(10_000, &mut item, &mut state, &mut s);
        assert_eq!((res, shots(&out), item.ammo_count), (ShootResult::Success, vec![1.0], 4));
        // A second apart by its rate of fire, less the tenth the script takes off.
        assert_eq!(one(10_800, &mut item, &mut state, &mut s).0, ShootResult::Cooldown);
        assert_eq!(one(10_900, &mut item, &mut state, &mut s).0, ShootResult::Success);
        item.fire_mode = FireMode::Burst;
        let (_, out) = one(20_000, &mut item, &mut state, &mut s);
        assert_eq!((shots(&out), item.ammo_count), (vec![1.0, 0.5], 1));
        let (_, out) = one(30_000, &mut item, &mut state, &mut s);
        assert_eq!((shots(&out).len(), item.ammo_count), (1, 0));
        assert_eq!(one(40_000, &mut item, &mut state, &mut s).0, ShootResult::NoAmmo);
    }
    #[test]
    fn a_failing_script_pauses_until_the_next_draw() {
        let (mut s, g, mut item, cache) = one_by_one();
        let mut state = ShooterState::default();
        state.reload_state = ReloadState::TacticalReloadFeeding;
        state.reload_timestamp = 0;
        // Nothing was cached: the script indexes nothing.
        let i = input(50, 9, &g, &cache);
        assert!(s.tick_reload(&i, &mut item, &mut state).is_some());
        assert!(state.script_failed && !state.reload_state.is_reloading());
        assert!(s.tick_reload(&i, &mut item, &mut state).is_none());
        state.reset_for_draw(100, 0.0);
        assert!(s.tick_reload(&i, &mut item, &mut state).is_some());
    }

    use crate::gunpack::store::real_packs;

    #[test]
    fn every_gun_of_the_real_packs_reloads_and_fires_dry() {
        let Some(store) = real_packs() else {
            eprintln!("TACZ_PACK_DIR isn't set: the real guns aren't tried");
            return;
        };
        let mut scripts = GunScripts::new(&store.scripts).unwrap();
        let fsm = GunFsmService::new();
        let mut scripted = 0;
        for (n, id) in store.guns_index.keys().enumerate() {
            let g = store.get_gun_data(id).unwrap();
            if g.reload.fed_from_inventory() {
                continue;
            }
            scripted += usize::from(g.script.is_some());
            for (start, chambered) in [(0, false), (g.ammo_amount / 2, true)] {
                let mut item = GunItemState::new_for_gun(id.clone(), g);
                let cache = AttachmentCacheProperty::recompute(g, &item, store);
                let open = g.bolt == BoltType::OpenBolt;
                (item.ammo_count, item.has_bullet_in_barrel) = (start, chambered && !open);
                let had = start + u32::from(item.has_bullet_in_barrel);
                let max = effective_max_ammo(g, &item, Some(store));
                let mut state = ShooterState::default();
                state.reset_for_draw(0, 0.0);
                let mut reserve = 500_u32;
                let input = |now_ms, reserve| ScriptInput {
                    health: 20.0,
                    shooter: n as u64,
                    now_ms,
                    reserve,
                    reloading_consumes: true,
                    shooting_consumes: true,
                    max_ammo: max,
                    mag_level: mag_extend_level(g, &item, Some(store)),
                    gun: g,
                    cache: &cache,
                };
                let mut item = item.clone();
                let mut now = 20_000;
                let (r, _) =
                    fsm.try_reload(now, reserve, cache.rpm, g, Some(store), &item, false, &mut state);
                assert!(
                    matches!(
                        r,
                        ReloadStartResult::StartedEmpty | ReloadStartResult::StartedTactical
                    ),
                    "{id}: {r:?}"
                );
                let mut out = Vec::new();
                assert!(
                    scripts.start_reload(&input(now, reserve), &mut item, &mut state, &mut out),
                    "{id} refused to reload"
                );
                let began = now;
                let mut refund = 0;
                while state.reload_state.is_reloading() {
                    now += 50;
                    assert!(now - began < 40_000, "{id} reloads for ever, at {}", item.ammo_count);
                    let i = input(now, reserve);
                    let done = scripts.tick_reload(&i, &mut item, &mut state);
                    let (feed, action) = resolved_bolt_times(g);
                    let reload_done = done.is_some();
                    let mut out = done.unwrap_or_default();
                    let tick = ShooterTickInput {
                        now_ms: now,
                        available_reserve_ammo: reserve,
                        bolt_feed_time_s: feed,
                        bolt_action_time_s: action,
                        reload_done,
                        ..ShooterTickInput::default()
                    };
                    out.extend(fsm.tick_shooter(
                        tick, g, &cache, Some(store), &mut item, &mut state,
                    ));
                    reserve -= taken(&out);
                    for o in &out {
                        if let FsmOutput::RefundAmmo { count, .. } = o {
                            refund += count;
                        }
                    }
                    reserve += std::mem::take(&mut refund);
                    assert!(!state.script_failed, "{id}: its script failed");
                }
                let has = item.ammo_count + u32::from(item.has_bullet_in_barrel);
                assert!(
                    item.ammo_count >= max.saturating_sub(1) && has <= max + 1,
                    "{id}: {start}+{chambered} became {}+{} of {max}",
                    item.ammo_count,
                    item.has_bullet_in_barrel
                );
                if g.reload.reload_type == ReloadType::Magazine && !g.reload.infinite {
                    assert_eq!(500 - reserve, has - had, "{id}: rounds came from nowhere");
                }
                println!("{id} {start}: {} ms, {has} of {max}", now - began);
                // Then until it is empty.
                item.fire_mode = g.fire_mode.first().copied().unwrap_or(FireMode::Semi);
                let mut fired = 0;
                for _ in 0..4000 {
                    now += 2000;
                    let i = input(now, reserve);
                    let shot = scripts
                        .fire(&fsm, now, &i, &mut item, &mut state)
                        .unwrap_or_else(|| fsm.try_shoot(now, now, g, &cache, &mut item, &mut state));
                    match shot.0 {
                        ShootResult::Success => fired += 1,
                        ShootResult::NoAmmo => break,
                        ShootResult::NeedBolt => {
                            let (b, _) = fsm.try_bolt(now, cache.rpm, 0, g, &item, &mut state);
                            assert_eq!(b, crate::gun_fsm::reload_bolt::BoltStartResult::Started);
                            assert!(scripts.start_bolt(&i, &mut item, &mut state), "{id} bolt");
                            let mut ticks = 0;
                            while state.is_bolting {
                                now += 50;
                                ticks += 1;
                                assert!(ticks < 100, "{id}: its bolt never closes");
                                let i = input(now, reserve);
                                let bolt_done =
                                    scripts.tick_bolt(&i, &mut item, &mut state).is_some();
                                let (feed, action) = resolved_bolt_times(g);
                                let tick = ShooterTickInput {
                                    now_ms: now,
                                    bolt_feed_time_s: feed,
                                    bolt_action_time_s: action,
                                    bolt_done,
                                    ..ShooterTickInput::default()
                                };
                                fsm.tick_shooter(
                                    tick, g, &cache, Some(store), &mut item, &mut state,
                                );
                            }
                        }
                        ShootResult::Overheated => {
                            (item.heat_amount, item.overheated) = (0.0, false);
                        }
                        // The rest of a burst is still to come.
                        other => panic!("{id} can't fire: {other:?}"),
                    }
                    let tick = ShooterTickInput {
                        now_ms: now + 1000,
                        reload_done: true,
                        bolt_done: true,
                        ..ShooterTickInput::default()
                    };
                    fsm.tick_shooter(tick, g, &cache, Some(store), &mut item, &mut state);
                }
                assert!(fired > 0 && item.ammo_count == 0, "{id}: {fired} fired");
            }
        }
        assert!(scripted >= 30, "{scripted} scripted guns");
    }

    /// A gun loaded shell by shell, as its server script loads it and as its player sees it.
    #[test]
    fn the_m870_is_loaded_as_it_is_shown() {
        let (Some(store), Some(dir)) = (real_packs(), std::env::var_os("TACZ_PACK_DIR")) else {
            return;
        };
        let id = ResourceId::parse("tacz:m870").unwrap();
        let Some(g) = store.get_gun_data(&id) else { return };
        let fsm = GunFsmService::new();
        let mut assets = crate::client_render::ClientRenderState::default();
        assets.assets.load_from_dir(std::path::Path::new(&dir));
        for (start, chambered, shells) in [(0, false, 5), (2, true, 3), (4, true, 1)] {
            let mut scripts = GunScripts::new(&store.scripts).unwrap();
            let cr = &mut assets;
            let mut item = GunItemState::new_for_gun(id.clone(), g);
            (item.ammo_count, item.has_bullet_in_barrel) = (start, chambered);
            let cache = AttachmentCacheProperty::recompute(g, &item, store);
            let max = effective_max_ammo(g, &item, Some(store));
            let mut state = ShooterState::default();
            state.reset_for_draw(0, 0.0);
            let (mut now, mut reserve) = (20_000_i64, 50_u32);
            let show = |cr: &mut crate::client_render::ClientRenderState, item: &GunItemState| {
                cr.set_held_item_env(item, max);
                cr.sync_held_gun_env_from_store(store, item, true);
            };
            show(cr, &item);
            cr.switch_held_gun(None, store, &id);
            (0..80).for_each(|_| {
                cr.anim_fsm.env.now_ms += 16.0;
                cr.anim_fsm.tick(0.016);
            });
            let at = |now, reserve| ScriptInput { max_ammo: max, ..input(now, reserve, g, &cache) };
            let (_, out) = fsm.try_reload(now, reserve, cache.rpm, g, Some(store), &item, false, &mut state);
            let empty = out.contains(&FsmOutput::ReloadStarted { is_empty: true });
            assert_eq!(empty, !chambered);
            let mut more = Vec::new();
            assert!(scripts.start_reload(&at(now, reserve), &mut item, &mut state, &mut more));
            cr.anim_fsm.trigger_reload(empty);
            let (mut loaded, mut shown, mut heard) = (None, None, 0);
            for tick in 1..200 {
                now += 50;
                reserve -= taken(&scripts.tick_reload(&at(now, reserve), &mut item, &mut state).unwrap());
                if !state.reload_state.is_reloading() {
                    loaded = loaded.or(Some(tick));
                }
                show(cr, &item);
                for _ in 0..3 {
                    cr.anim_fsm.env.now_ms += 50.0 / 3.0;
                    let sounds = cr.anim_fsm.tick(0.05 / 3.0);
                    heard += sounds.iter().filter(|s| s.contains("shellin")).count();
                }
                if !cr.anim_fsm.is_reloading() {
                    shown = shown.or(Some(tick));
                }
            }
            assert_eq!((item.ammo_count, item.has_bullet_in_barrel), (5, true), "from {start}");
            assert_eq!(heard, shells, "a shell is seen going in for each that does, from {start}");
            let (loaded, shown) = (loaded.unwrap(), shown.unwrap());
            assert!((0..20).contains(&(shown - loaded)), "from {start}: {loaded} and {shown}");
        }
        // Fired and not pumped yet: pumped first, then loaded.
        let mut item = GunItemState::new_for_gun(id, g);
        (item.ammo_count, item.has_bullet_in_barrel) = (3, false);
        let cache = AttachmentCacheProperty::recompute(g, &item, store);
        let mut state = ShooterState::default();
        state.reset_for_draw(0, 0.0);
        let (r, _) = fsm.try_reload(20_000, 50, cache.rpm, g, Some(store), &item, false, &mut state);
        assert_eq!(r, ReloadStartResult::Blocked);
        fsm.try_bolt(20_000, cache.rpm, 50, g, &item, &mut state);
        assert!(state.is_bolting);
    }

    #[test]
    fn a_script_changes_the_numbers_of_a_shot() {
        const CHANGES: &str = r#"
            local M = {}
            local new = { ammo_speed = 400, bullet_amount = 4, damage = 3, head_shot = 9, pierce = 2.0,
                bullet_life = 1, explode_enabled = true, explosion_radius = 7, ignite_block = true,
                sound_distance = 5, burst_count = 3, burst_shoot_interval = 70, knockback = "no" }
            function M.modify_property(api, id, was)
                if id == "inaccuracy" then return was * api:getCachedProperty("rpm") / 60 end
                if id == "armor_ignore" then error("not this one") end
                return new[id]
            end
            function M.calcSpread(api, n, spread) return { n, spread } end
            return M"#;
        let id = ResourceId::parse("tacz:changes").unwrap();
        let mut scripts = GunScripts::new(&[(id, CHANGES.to_owned())].into()).unwrap();
        let g = gun(serde_json::json!({
            "ammo": "tacz:12g", "bolt": "open_bolt", "rpm": 120, "fire_mode": ["semi"],
            "script": "tacz:changes", "inaccuracy": { "stand": 2 },
            "bullet": { "damage": 20.0, "speed": 200, "knockback": 0.5, "bullet_amount": 8,
                "extra_damage": { "armor_ignore": 0.3 } }
        }));
        let (store, fsm) = (GunPackStore::default(), GunFsmService::new());
        let mut item = GunItemState::new_for_gun(ResourceId::parse("tacz:g").unwrap(), &g);
        let cache = AttachmentCacheProperty::recompute(&g, &item, &store);
        let mut state = ShooterState::default();
        let mut turn = crate::gun_fsm::actions::Turn {
            health: 20.0, fsm: &fsm, scripts: Some(&mut scripts), store: &store, gun: &g, cache: &cache, shooter: 1,
            now_ms: 10_000, reserve: 0, creative: false, free: false,
        };
        let (res, out) = turn.shoot(10_000, 0.0, &mut item, &mut state);
        assert_eq!(res, ShootResult::Success);
        let Some(FsmOutput::SpawnBullet(b)) = out.first() else { panic!("{out:?}") };
        assert_eq!((b.speed, b.bullet_amount, b.pierce, b.head_shot_multiplier), (400.0, 4, 2, 9.0));
        // 3 for each of the 4 bullets.
        assert_eq!((b.damage, b.damage_adjust[0].damage), (12.0, 12.0));
        assert_eq!((b.armor_ignore, b.knockback, b.spread), (0.3, 0.5, 4.0));
        let blast = b.bullet.explosion.unwrap();
        assert_eq!((blast.explode, blast.radius, blast.damage), (true, 7.0, 2.0));
        assert!(b.bullet.ignite.unwrap().ignite_block && !b.bullet.ignite.unwrap().ignite_entity);
        assert_eq!(b.bullet.life, 1.0);
        assert_eq!(b.pattern, [[0.0, 4.0], [1.0, 4.0], [2.0, 4.0], [3.0, 4.0]]);
        assert!(out.iter().any(|o| matches!(o, FsmOutput::PlaySound { distance: 5, .. })));
        assert_eq!((state.burst_remaining, state.burst_next_shot_ms), (2, 10_070));
        // The shots that follow are changed as well, and keep the script's pace.
        for (now, left) in [(10_070, 1), (10_140, 0)] {
            let mut turn = crate::gun_fsm::actions::Turn {
                health: 20.0, fsm: &fsm, scripts: Some(&mut scripts), store: &store, gun: &g, cache: &cache, shooter: 1,
                now_ms: now, reserve: 0, creative: false, free: false,
            };
            let out = turn.tick(false, &mut item, &mut state);
            assert!(out.iter().any(|o| matches!(o, FsmOutput::SpawnBullet(b) if b.damage == 12.0)));
            assert_eq!(state.burst_remaining, left);
        }
    }
}
