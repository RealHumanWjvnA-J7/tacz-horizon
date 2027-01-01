//! Plays guns from the trigger to the server and back: the client's handling, the server's rules
//! and scripts, and the animation scripts, with the network's delay between them.

use super::*;
use crate::client_render::ClientRenderState;
use crate::gun_fsm::actions::Turn;
use crate::gun_fsm::attachment_cache::AttachmentCacheProperty;
use crate::gun_fsm::item_state::AttachmentStack;
use crate::gun_fsm::aux_actions::get_melee_cooldown_ms;
use crate::gun_fsm::reload_bolt::effective_max_ammo;
use crate::gun_fsm::script::GunScripts;
use crate::gun_fsm::service::{FsmOutput, GunFsmService};
use crate::gun_fsm::shoot::{ShootResult, get_draw_cooldown_ms, get_shoot_cooldown_ms_with_heat};
use crate::gun_fsm::shooter_state::ShooterState;

const RULES: Rules = Rules { hold_to_aim: true, auto_reload: false };

/// A player with one gun, and their server.
struct Sim<'a> {
    store: &'a GunPackStore,
    gun: &'a GunData,
    id: ResourceId,
    fsm: GunFsmService,
    scripts: Option<GunScripts>,
    now: i64,
    tick: u64,
    /// Ticks a word takes either way.
    lag: u64,
    // The server's.
    item: GunItemState,
    state: ShooterState,
    reserve: u32,
    creative: bool,
    sprinting: bool,
    // The client's.
    local: LocalGun,
    seen: (GunItemState, u32),
    anim: Option<&'a mut ClientRenderState>,
    up: VecDeque<(u64, Act)>,
    down: VecDeque<(u64, Told, GunItemState, u32)>,
    // What came of it.
    /// When each trigger pull the server took had left the gun.
    shots: Vec<i64>,
    bullets: usize,
    shown: usize,
    refused: Vec<ShootResult>,
    said: Vec<Act>,
}
impl<'a> Sim<'a> {
    fn new(store: &'a GunPackStore, id: &ResourceId, lag: u64) -> Self {
        let gun = store.get_gun_data(id).unwrap();
        let mut item = GunItemState::new_for_gun(id.clone(), gun);
        item.ammo_count = gun.ammo_amount;
        item.has_bullet_in_barrel = gun.bolt != BoltType::OpenBolt;
        if gun.reload.fed_from_inventory() {
            item.ammo_count = 0;
        }
        let mut sim = Self {
            store,
            gun,
            id: id.clone(),
            fsm: GunFsmService::new(),
            scripts: gun.script.as_ref().map(|_| GunScripts::new(&store.scripts).unwrap()),
            now: 1_000_000,
            tick: 0,
            lag,
            seen: (item.clone(), 500),
            item,
            state: ShooterState::default(),
            reserve: 500,
            creative: false,
            sprinting: false,
            local: LocalGun::default(),
            anim: None,
            up: VecDeque::new(),
            down: VecDeque::new(),
            shots: Vec::new(),
            bullets: 0,
            shown: 0,
            refused: Vec::new(),
            said: Vec::new(),
        };
        // The two clocks are far apart, as two computers' are.
        sim.state.base_timestamp = sim.now - 7;
        sim.local.base_ms = sim.now;
        sim
    }
    fn draw(&mut self) {
        let mut acts = Vec::new();
        self.local.draw(self.now, 0.0, &mut acts);
        self.perform(acts);
        let ready = (self.gun.draw_time * 20.0) as u32 + 2 * self.lag as u32 + 8;
        self.run(ready);
        assert!(!self.local.busy(), "{}: still being drawn", self.id);
    }
    fn max(&self) -> u32 {
        effective_max_ammo(self.gun, &self.item, Some(self.store))
    }
    fn cache(&self) -> AttachmentCacheProperty {
        AttachmentCacheProperty::recompute(self.gun, &self.item, self.store)
    }
    fn client<R>(&mut self, f: impl FnOnce(&mut LocalGun, &Held<'_>, &mut Vec<Act>, i64) -> R) -> R {
        let (item, reserve) = self.seen.clone();
        let h = Held {
            item: &item,
            gun: self.gun,
            store: self.store,
            rpm: self.cache().rpm.max(1),
            max_ammo: self.max(),
            reserve,
            free_reserve: self.creative,
        };
        let mut acts = Vec::new();
        let r = f(&mut self.local, &h, &mut acts, self.now);
        self.perform(acts);
        r
    }
    fn perform(&mut self, acts: Vec<Act>) {
        for act in acts {
            let anim = self.anim.as_mut().map(|a| &mut a.anim_fsm);
            match (&act, anim) {
                (Act::Shot(_), anim) => {
                    self.shown += 1;
                    if let Some(a) = anim {
                        a.trigger_shoot();
                    }
                }
                (Act::Cue(Cue::Reload { empty }), Some(a)) => a.trigger_reload(*empty),
                (Act::Cue(Cue::CancelReload), Some(a)) => a.trigger_cancel_reload(),
                (Act::Cue(Cue::Bolt), Some(a)) => a.trigger_bolt(),
                (Act::Cue(Cue::Inspect { empty }), Some(a)) => a.trigger_inspect(*empty),
                (Act::Cue(_) | Act::Sound(_) | Act::StopSounds | Act::Say(_), _) => {}
                _ => self.up.push_back((self.tick + self.lag, act.clone())),
            }
            self.said.push(act);
        }
    }
    fn hear(&mut self, act: Act) {
        let cache = self.cache();
        let (now, store) = (self.now, self.store);
        let mut turn = Turn {
            fsm: &self.fsm,
            scripts: self.scripts.as_mut(),
            store,
            gun: self.gun,
            cache: &cache,
            shooter: 1,
            now_ms: now,
            health: 20.0,            reserve: self.reserve,
            creative: self.creative,
            free: false,
        };
        let (item, state) = (&mut self.item, &mut self.state);
        let out = match act {
            Act::TellShoot { timestamp, charge } => {
                let (res, out) = turn.shoot(timestamp, charge, item, state);
                match res {
                    ShootResult::Success => self.shots.push(timestamp),
                    no => self.refused.push(no),
                }
                out
            }
            Act::TellReload => turn.reload(item, state),
            Act::TellCancelReload => turn.cancel_reload(item, state),
            Act::TellBolt => turn.bolt(item, state),
            Act::TellAim(aim) => self.fsm.try_aim(now, aim, self.gun, state).1,
            Act::TellDraw => self.fsm.try_draw(now, 0.0, self.gun, item, state),
            Act::TellMelee => self.fsm.try_melee(now, self.gun, Some(store), item, state).1,
            Act::TellFireSelect => self.fsm.try_fire_select(now, self.gun, item, state).1,
            _ => Vec::new(),
        };
        self.count(out);
    }
    fn count(&mut self, out: Vec<FsmOutput>) {
        for o in out {
            match o {
                FsmOutput::ConsumeAmmo { count, .. } if !self.creative => {
                    assert!(count <= self.reserve, "{}: took {count} of {}", self.id, self.reserve);
                    self.reserve -= count;
                }
                FsmOutput::RefundAmmo { count, .. } => self.reserve += count,
                FsmOutput::SpawnBullet(_) => self.bullets += 1,
                _ => {}
            }
        }
    }
    fn step(&mut self) {
        self.tick += 1;
        while self.down.front().is_some_and(|d| d.0 <= self.tick) {
            let (_, told, item, reserve) = self.down.pop_front().unwrap();
            self.local.told = told;
            self.seen = (item, reserve);
            if let Some(a) = self.anim.as_mut() {
                a.anim_fsm.told_reload_state = Some(told.reload as i32);
            }
        }
        let body = Body { playing: true, on_ground: true, sprinting: self.sprinting, can_crawl: true };
        self.client(|l, h, acts, now| l.tick(now, Some(h), &body, RULES, acts));
        // The server's tick falls somewhere within the client's.
        while self.up.front().is_some_and(|u| u.0 <= self.tick) {
            let (_, act) = self.up.pop_front().unwrap();
            self.hear(act);
        }
        let cache = self.cache();
        let sprinting = self.sprinting && self.local.may_sprint();
        let mut turn = Turn {
            fsm: &self.fsm,
            scripts: self.scripts.as_mut(),
            store: self.store,
            gun: self.gun,
            cache: &cache,
            shooter: 1,
            now_ms: self.now,
            health: 20.0,            reserve: self.reserve,
            creative: self.creative,
            free: false,
        };
        let out = turn.tick(sprinting, &mut self.item, &mut self.state);
        self.count(out);
        let (now, g, item, state) = (self.now, self.gun, &self.item, &self.state);
        let told = Told {
            shoot_ms: get_shoot_cooldown_ms_with_heat(now, g, cache.rpm, item, state),
            draw_ms: get_draw_cooldown_ms(now, g, state),
            melee_ms: get_melee_cooldown_ms(now, g, item, Some(self.store), state),
            bolting: state.is_bolting,
            reload: state.reload_state,
            aiming: state.is_aiming,
            sprint_s: state.sprint_time_s,
            heard: state.heard,
        };
        self.down.push_back((self.tick + self.lag + 1, told, self.item.clone(), self.reserve));
        for ms in [17, 16, 17] {
            self.now += ms;
            self.client(|l, h, acts, now| l.frame(now, Some(h), acts));
            if let Some(a) = self.anim.as_mut() {
                let max = effective_max_ammo(self.gun, &self.seen.0, Some(self.store));
                a.set_held_item_env(&self.seen.0, max);
                a.sync_held_gun_env_from_store(self.store, &self.seen.0, self.seen.1 > 0);
                a.anim_fsm.env.now_ms = self.now as f64;
                a.anim_fsm.env.last_shoot_ms = self.local.shoot_ms as f64;
                let _ = a.anim_fsm.tick(ms as f32 / 1000.0);
            }
        }
    }
    fn run(&mut self, ticks: u32) {
        (0..ticks).for_each(|_| self.step());
    }
    fn hold(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.local.trigger.read(true, 0);
            self.step();
        }
        self.local.trigger.read(false, 0);
    }
    /// Until nothing is under way any more. How many ticks that took.
    fn settle(&mut self) -> u32 {
        let mut calm = 0;
        for t in 0..900 {
            self.step();
            let still = !self.local.busy()
                && !self.state.reload_state.is_reloading()
                && !self.state.is_bolting
                && self.up.is_empty();
            calm = if still { calm + 1 } else { 0 };
            if calm > 4 + 2 * self.lag {
                return t;
            }
        }
        panic!("{}: never done: {:?} {:?}", self.id, self.local, self.state.reload_state);
    }
    fn reload(&mut self) -> u32 {
        self.local.ask_reload(self.now);
        self.settle()
    }
    fn full(&self) -> bool {
        self.item.ammo_count == self.max()
    }
}

fn pack() -> Option<&'static GunPackStore> {
    crate::gunpack::store::real_packs()
}
/// Guns with a magazine of rounds.
fn guns(store: &GunPackStore) -> Vec<ResourceId> {
    store.guns_index.keys().filter(|id| store.get_gun_data(id).is_some()).cloned().collect()
}

#[test]
fn every_gun_fires_as_fast_as_it_should_and_every_shot_shown_is_a_shot() {
    let Some(store) = pack() else { return };
    let all = guns(store);
    assert!(all.len() > 40, "{}", all.len());
    for id in &all {
        for lag in [0, 1, 4] {
            let mut sim = Sim::new(store, id, lag);
            sim.draw();
            let auto = sim.item.fire_mode == FireMode::Auto;
            sim.hold(60);
            sim.settle();
            assert_eq!(sim.refused, [], "{id} at {lag}: shown, and not fired");
            assert!(!sim.shots.is_empty(), "{id} at {lag} doesn't fire: {:?}", sim.local);
            let plain = sim.gun.script.is_none() && sim.gun.heat.is_none() && sim.gun.charging.is_none();
            if auto && plain && sim.shots.len() > 4 {
                let n = sim.shots.len() - 1;
                let every = (sim.shots[n] - sim.shots[0]) as f64 / n as f64;
                let want = 60_000.0 / f64::from(sim.cache().rpm.clamp(1, 1200));
                assert!((every / want - 1.0).abs() < 0.03, "{id} at {lag}: {every} ms for {want}");
            }
            if !auto && plain && sim.item.fire_mode == FireMode::Semi {
                assert_eq!(sim.shots.len(), 1, "{id}: one pull");
                assert_eq!(sim.shown, 1, "{id}");
            }
        }
    }
}

#[test]
fn every_gun_empties_reloads_and_fires_again() {
    let Some(store) = pack() else { return };
    for id in &guns(store) {
        for lag in [0, 2] {
            let mut sim = Sim::new(store, id, lag);
            if sim.gun.reload.fed_from_inventory() || sim.gun.reload.infinite {
                continue;
            }
            sim.draw();
            // Down to nothing, pull by pull.
            for _ in 0..400 {
                if sim.item.ammo_count == 0 && !sim.item.has_bullet_in_barrel {
                    break;
                }
                // Long enough to wind up a trigger that has to be.
                sim.hold(if sim.gun.charging.is_some() { 16 } else { 4 });
                sim.settle();
            }
            let left = (sim.item.ammo_count, sim.item.has_bullet_in_barrel);
            assert_eq!(left, (0, false), "{id} at {lag} never runs dry: {:?}", sim.local);
            assert_eq!(sim.refused, [], "{id}");
            let carried = sim.reserve;
            sim.reload();
            let has = sim.item.ammo_count + u32::from(sim.item.has_bullet_in_barrel);
            assert_eq!(carried - sim.reserve, has, "{id} at {lag}: rounds come from the bag");
            assert!(has >= sim.max(), "{id} at {lag}: {has} of {}", sim.max());
            let before = sim.shots.len();
            sim.hold(12);
            sim.settle();
            assert!(sim.shots.len() > before, "{id} at {lag} doesn't fire after its reload");
        }
    }
}

#[test]
fn a_reload_right_after_a_shot_waits_and_then_fills_the_gun() {
    let Some(store) = pack() else { return };
    for id in &guns(store) {
        let mut sim = Sim::new(store, id, 1);
        if sim.gun.reload.fed_from_inventory() || sim.gun.reload.infinite || sim.gun.ammo_amount < 2 {
            continue;
        }
        sim.draw();
        sim.hold(8);
        assert!(!sim.shots.is_empty() || sim.gun.charging.is_some(), "{id}");
        if sim.shots.is_empty() {
            sim.hold(30);
        }
        // The trigger stays down all the way: that isn't a wish to stop.
        let semi = sim.item.fire_mode == FireMode::Semi;
        sim.local.ask_reload(sim.now);
        for _ in 0..3 {
            sim.local.trigger.down = semi;
            sim.step();
        }
        sim.settle();
        if !sim.full() {
            // An automatic one had more to fire first.
            sim.reload();
        }
        assert!(sim.full(), "{id}: {} of {}", sim.item.ammo_count, sim.max());
        assert_eq!(sim.refused, [], "{id}");
    }
}

#[test]
fn a_new_pull_ends_a_shell_by_shell_reload_and_the_gun_fires() {
    let Some(store) = pack() else { return };
    let id = ResourceId::parse("tacz:m870").unwrap();
    for lag in [0, 1, 3] {
        let mut sim = Sim::new(store, &id, lag);
        sim.item.ammo_count = 1;
        sim.seen.0.ammo_count = 1;
        sim.draw();
        sim.local.ask_reload(sim.now);
        sim.run(30);
        assert!(sim.state.reload_state.is_reloading());
        sim.hold(2);
        sim.settle();
        assert!(sim.item.ammo_count < 5, "it went on to {}", sim.item.ammo_count);
        let before = sim.shots.len();
        sim.hold(3);
        sim.settle();
        assert_eq!(sim.shots.len(), before + 1, "at {lag}");
    }
}

#[test]
fn what_is_shown_ends_when_the_server_is_done() {
    let (Some(store), Some(dir)) = (pack(), std::env::var_os("TACZ_PACK_DIR")) else {
        return;
    };
    let mut render = ClientRenderState::default();
    render.assets.load_from_dir(std::path::Path::new(&dir));
    for id in &guns(store) {
        for (start, chambered) in [(0, false), (1, true)] {
            let mut sim = Sim::new(store, id, 1);
            if sim.gun.reload.fed_from_inventory() || sim.gun.reload.infinite || sim.gun.ammo_amount < 2 {
                continue;
            }
            sim.item.ammo_count = start;
            sim.item.has_bullet_in_barrel = chambered && sim.gun.bolt != BoltType::OpenBolt;
            sim.seen.0 = sim.item.clone();
            let max = sim.max();
            render.set_held_item_env(&sim.item, max);
            render.switch_held_gun(None, store, id);
            sim.anim = Some(&mut render);
            sim.draw();
            sim.run(20);
            sim.local.ask_reload(sim.now);
            let (mut done, mut still) = (None, None);
            for t in 0..500 {
                sim.step();
                let reloads = sim.anim.as_ref().unwrap().anim_fsm.is_reloading();
                if t > 6 && !sim.local.busy() {
                    done = done.or(Some(t));
                }
                if t > 6 && !reloads {
                    still = still.or(Some(t));
                }
            }
            let (done, still) = (done.unwrap(), still.unwrap_or(500));
            // A clip may go on after the gun is ready (the Type 81's by three seconds), as in TaCZ.
            assert!(done - still < 25, "{id} from {start}: ready at {done}, shown until {still}");
            assert!(still < 300, "{id} from {start} is shown reloading for ever");
        }
    }
}

#[test]
fn one_thing_at_a_time_is_done_with_a_gun() {
    let Some(store) = pack() else { return };
    let id = ResourceId::parse("tacz:ak47").unwrap();
    let mut sim = Sim::new(store, &id, 2);
    sim.item.ammo_count = 3;
    sim.seen.0.ammo_count = 3;
    sim.draw();
    sim.local.ask_reload(sim.now);
    sim.step();
    let before = sim.said.len();
    // Nothing else, from the very moment on and until the server is through.
    for _ in 0..20 {
        sim.client(|l, h, acts, now| {
            l.melee(now, h, acts);
            l.inspect(h, acts);
            l.fire_select(acts);
        });
        sim.step();
    }
    let new = &sim.said[before..];
    assert!(new.iter().all(|a| matches!(a, Act::TellAim(_))), "{new:?}");
    sim.settle();
    assert!(sim.full());
    // A blow and an inspection each when it is free.
    sim.client(|l, h, acts, now| l.melee(now, h, acts));
    assert!(sim.said.contains(&Act::TellMelee));
    let inspects = |s: &Sim<'_>| s.said.iter().filter(|a| matches!(a, Act::Cue(Cue::Inspect { .. }))).count();
    sim.client(|l, h, acts, _| l.inspect(h, acts));
    assert_eq!(inspects(&sim), 0);
    sim.settle();
    sim.client(|l, h, acts, _| l.inspect(h, acts));
    assert_eq!(inspects(&sim), 1);
}

#[test]
fn a_gun_in_the_hand_of_a_runner_fires_once_they_have_stopped() {
    let Some(store) = pack() else { return };
    let id = ResourceId::parse("tacz:ak47").unwrap();
    let mut sim = Sim::new(store, &id, 1);
    sim.draw();
    sim.sprinting = true;
    sim.run(20);
    assert!(sim.local.told.sprint_s > 0.0);
    sim.hold(20);
    assert!(!sim.local.may_sprint(), "the trigger stops them");
    assert!(sim.shots.len() > 3);
    assert_eq!(sim.refused, []);
}

#[test]
fn the_sights_come_down_for_a_reload_and_up_again_after() {
    let Some(store) = pack() else { return };
    for id in guns(store) {
        let mut sim = Sim::new(store, &id, 1);
        if !sim.gun.force_aim_exit_on_reload || sim.gun.reload.fed_from_inventory() {
            continue;
        }
        sim.item.ammo_count = 1;
        sim.seen.0.ammo_count = 1;
        sim.draw();
        sim.local.sights.read(true, 1);
        sim.run(10);
        assert!(sim.local.aiming && sim.state.is_aiming, "{id}");
        sim.local.ask_reload(sim.now);
        sim.run(6);
        assert!(!sim.local.aiming && !sim.state.is_aiming, "{id}");
        sim.settle();
        assert!(sim.local.aiming && sim.state.is_aiming, "{id}: the button is still down");
    }
}

#[test]
fn a_sprint_that_goes_on_doesnt_end_a_reload() {
    let mut local = LocalGun::default();
    (0..9).for_each(|t| local.sprint_key(t, false));
    local.sprint_key(10, true);
    assert_eq!(local.pulled_ms, 10);
    local.reload_ms = 20;
    (21..60).for_each(|t| local.sprint_key(t, true));
    assert_eq!(local.pulled_ms, 10, "one that is held");
    (60..70).for_each(|t| local.sprint_key(t, false));
    local.sprint_key(70, true);
    assert_eq!(local.pulled_ms, 70, "a new one");
}

#[test]
fn buttons_are_read_as_they_are_pressed() {
    let mut b = Button::default();
    b.read(true, 1);
    assert!(b.down && b.pressed);
    b.pressed = false;
    b.read(true, 0);
    assert!(b.down && !b.pressed, "held");
    b.read(false, 0);
    // Down and up again between two ticks.
    b.read(false, 1);
    assert!(!b.down && b.pressed);
}

/// Not a check but a tool: `TACZ_PICTURES=<folder> TACZ_GUNS=m870,db_short cargo test --lib pictures`
/// writes how a reload of each gun looks to its player, from empty and with a round left.
#[test]
fn pictures() {
    let (Some(store), Some(dir), Ok(to)) =
        (pack(), std::env::var_os("TACZ_PACK_DIR"), std::env::var("TACZ_PICTURES"))
    else {
        return;
    };
    let mut render = ClientRenderState::default();
    render.assets.load_from_dir(std::path::Path::new(&dir));
    // How far the gun is aimed, 0 to 1.
    let ads: f32 = std::env::var("TACZ_ADS").ok().and_then(|n| n.parse().ok()).unwrap_or(0.0);
    let every: u32 = std::env::var("TACZ_EVERY").ok().and_then(|n| n.parse().ok()).unwrap_or(3);
    for name in std::env::var("TACZ_GUNS").unwrap_or("m870".into()).split(',') {
        let id = ResourceId::parse(&format!("tacz:{name}")).unwrap();
        let skins = render.skins(store, &id);
        for left in [0, 1] {
            let mut sim = Sim::new(store, &id, 1);
            sim.item.ammo_count = left;
            sim.item.has_bullet_in_barrel = left > 0 && sim.gun.bolt != BoltType::OpenBolt;
            sim.seen.0 = sim.item.clone();
            render.set_held_item_env(&sim.item, sim.max());
            render.switch_held_gun(None, store, &id);
            sim.anim = Some(&mut render);
            sim.draw();
            sim.run(20);
            // What it does: a reload, or `TACZ_DO=inspect` or `shoot`.
            let what = std::env::var("TACZ_DO").unwrap_or_default();
            match what.as_str() {
                "inspect" => sim.client(|l, h, acts, _| l.inspect(h, acts)),
                "shoot" => sim.hold(2),
                _ => sim.local.ask_reload(sim.now),
            }
            let mut all = Vec::new();
            for t in 0..600u32 {
                if t % every == 0 {
                    let item = sim.seen.0.clone();
                    all.push(sim.anim.as_mut().unwrap().picture(store, &item, &skins, ads));
                }
                sim.step();
                if what.is_empty() && t > 10 && !sim.local.busy() && !sim.anim.as_ref().unwrap().anim_fsm.is_reloading() {
                    break;
                }
                if !what.is_empty() && t > if what == "shoot" { 30 } else { 165 } {
                    break;
                }
            }
            let missing: Vec<_> = all.iter().flat_map(|c| c.missing.clone()).collect();
            println!("{name} {left}: {} pictures, no texture for {missing:?}", all.len());
            let path = std::path::Path::new(&to).join(format!("{name}_{left}.png"));
            crate::client_render::picture::sheet(&path, &all, 6);
            drop(sim);
        }
    }
}

/// Every scope that magnifies shows its picture from the hip, and hands or metal hide little of it.
/// `TACZ_PICTURES=<folder>` writes what it looks like.
#[test]
fn a_scope_shows_its_picture_from_the_hip() {
    let (Some(store), Some(dir)) = (pack(), std::env::var_os("TACZ_PACK_DIR")) else { return };
    let mut render = ClientRenderState::default();
    render.assets.load_from_dir(std::path::Path::new(&dir));
    crate::client_render::pip_scope::mark_pip_hooked();
    let mut scopes: Vec<ResourceId> = store.attachments_index.keys().cloned().collect();
    scopes.sort();
    let guns = { let mut g = guns(store); g.sort(); g };
    let (mut told, mut bad, mut shots) = (String::new(), 0, Vec::new());
    for scope in &scopes {
        let fits = guns.iter().filter(|g| crate::gunpack::adapters::allows_direct(store, g, scope));
        for gun in fits.step_by(7).take(2) {
            let data = store.get_gun_data(gun).unwrap();
            let mut item = GunItemState::new_for_gun(gun.clone(), data);
            item.attachments.insert(crate::gunpack::item_data::AttachmentType::Scope, AttachmentStack::new(scope.clone()));
            render.set_held_item_env(&item, 30);
            render.switch_held_gun(None, store, gun);
            for _ in 0..60 {
                render.anim_fsm.tick(0.05);
            }
            let mut skins = render.skins(store, gun);
            render.scope_skin(store, scope, &mut skins);
            let mut c = render.picture(store, &item, &skins, 0.0);
            let Some((seen, pixels)) = c.show_lens() else { continue };
            bad += usize::from(seen < 0.6);
            told += &format!("{scope} on {gun}: {:.0}% of {pixels} pixels\n", seen * 100.0);
            shots.push(c);
            let mut aimed = render.picture(store, &item, &skins, 1.0);
            assert!(aimed.show_lens().is_some_and(|l| l.0 == 1.0), "{scope} on {gun} aimed");
        }
    }
    println!("{told}");
    if let Ok(to) = std::env::var("TACZ_PICTURES") {
        crate::client_render::picture::sheet(&std::path::Path::new(&to).join("hip.png"), &shots, 5);
    }
    assert!(shots.len() > 10 && bad == 0, "{bad} of {}\n{told}", shots.len());
}

/// Both hands are on the gun while it is held at rest.
#[test]
fn hands_are_on_the_gun() {
    let (Some(store), Some(dir)) = (pack(), std::env::var_os("TACZ_PACK_DIR")) else { return };
    let mut render = ClientRenderState::default();
    render.assets.load_from_dir(std::path::Path::new(&dir));
    let (mut told, mut all) = (Vec::new(), guns(store));
    all.sort();
    for gun in &all {
        let item = GunItemState::new_for_gun(gun.clone(), store.get_gun_data(gun).unwrap());
        render.set_held_item_env(&item, 30);
        render.switch_held_gun(None, store, gun);
        (0..60).for_each(|_| drop(render.anim_fsm.tick(0.05)));
        let skins = render.skins(store, gun);
        let c = render.picture(store, &item, &skins, 0.0);
        let d = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
        let mid = |f: &[[f32; 3]; 4]| -> [f32; 3] { std::array::from_fn(|i| f.iter().map(|c| c[i]).sum::<f32>() / 4.0) };
        let arms: Vec<&[[f32; 3]; 4]> = c.faces.iter().filter(|f| f.0 == "arm").map(|f| &f.1).collect();
        // Points all over the gun.
        let mut on = Vec::new();
        for (_, f) in c.faces.iter().filter(|f| f.0 != "arm") {
            for (u, v) in (0..=6).flat_map(|u| (0..=6).map(move |v| (u as f32 / 6.0, v as f32 / 6.0))) {
                on.push(std::array::from_fn(|i| {
                    let (top, low) = (f[0][i] + (f[3][i] - f[0][i]) * u, f[1][i] + (f[2][i] - f[1][i]) * u);
                    top + (low - top) * v
                }));
            }
        }
        // Each arm is two boxes of six faces; the two small ones are the shoulder and the fist.
        for (n, arm) in arms.chunks(12).enumerate() {
            let wide = |f: &[[f32; 3]; 4]| d(f[0], f[1]).max(d(f[1], f[2]));
            let small = arm[..6].iter().map(|f| wide(f)).fold(f32::MAX, f32::min);
            let ends = arm[..6].iter().filter(|f| wide(f) < small * 1.2).map(|f| mid(f));
            let off = ends.map(|e| on.iter().map(|p| d(e, *p)).fold(f32::MAX, f32::min)).fold(f32::MAX, f32::min);
            told.push((off / small * 4.0, format!("{gun} {n}")));
        }
    }
    told.sort_by(|a, b| b.0.total_cmp(&a.0));
    if std::env::var_os("TACZ_HANDS").is_some() {
        told.iter().for_each(|(off, who)| println!("{off:.2} {who}"));
    }
    // In texels of an arm four wide. One pistol is held by one hand.
    assert!(told.iter().filter(|t| t.0 > 3.5).count() <= 1, "{:?}", &told[..4]);
    let doubles: Vec<&(f32, String)> = told.iter().filter(|t| t.1.contains(":db_")).collect();
    assert!(doubles.len() == 4 && doubles.iter().all(|t| t.0 < 1.6), "{doubles:?}");
}

/// A combined optic through each of its sights, from the hip and aimed.
#[test]
fn both_sights_of_a_combined_optic_look_right() {
    let (Some(store), Some(dir)) = (pack(), std::env::var_os("TACZ_PACK_DIR")) else { return };
    let mut render = ClientRenderState::default();
    render.assets.load_from_dir(std::path::Path::new(&dir));
    crate::client_render::pip_scope::mark_pip_hooked();
    let guns = { let mut g = guns(store); g.sort(); g };
    let mut shots = Vec::new();
    for (name, zooms) in [("scope_mk5hd", [0u8, 2]), ("scope_hamr", [0, 1]), ("scope_vudu", [0, 1]), ("scope_amg_10", [0, 2])] {
        let scope = ResourceId::new("tacz", name).unwrap();
        let gun = guns.iter().find(|g| crate::gunpack::adapters::allows_direct(store, g, &scope)).unwrap();
        for zoom in zooms {
            let mut item = GunItemState::new_for_gun(gun.clone(), store.get_gun_data(gun).unwrap());
            let mut stack = AttachmentStack::new(scope.clone());
            stack.zoom_number = zoom;
            item.attachments.insert(crate::gunpack::item_data::AttachmentType::Scope, stack);
            render.set_held_item_env(&item, 30);
            render.switch_held_gun(None, store, gun);
            (0..60).for_each(|_| drop(render.anim_fsm.tick(0.05)));
            let mut skins = render.skins(store, gun);
            render.scope_skin(store, &scope, &mut skins);
            for ads in [0.0, 1.0] {
                let mut c = render.picture(store, &item, &skins, ads);
                // Whichever sight is used the scope has its picture, which the gun may stand before.
                let (seen, pixels) = c.show_lens().unwrap_or_else(|| panic!("{name} {zoom} {ads}: no picture"));
                assert!(seen > if zoom == 0 { 0.6 } else { 0.0 } || pixels == 0, "{name} {zoom} {ads}: {seen} of {pixels}");
                shots.push(c);
            }
        }
    }
    if let Ok(to) = std::env::var("TACZ_PICTURES") {
        crate::client_render::picture::sheet(&std::path::Path::new(&to).join("both.png"), &shots, 4);
    }
}
