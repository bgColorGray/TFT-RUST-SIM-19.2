//! tri_mode.rs — 三种决策模式 + 双边博弈站位搜索（纯 EngineFight 完整战斗，无早停）。
//! 三种模式:
//!   win     : 胜率优先（胜率最高；同胜率最大化净血量收益）
//!   hp      : 净血量收益优先（平均敌方扣血 - 平均我方扣血，净血量收益最大；同分时胜率更高）
//!   survive : 生存优先（最小化本轮被淘汰概率，即考虑玩家当前血量 home_hp 时被一击致命的概率；同分时净血量收益最高）
//!
//! 原版扣血规则（frame.rs `fight_entries` + `parts`）：
//!   胜方扣血 = 0；负方扣血 = base_damage[stage] + 胜方存活棋子的 TacticianDamage 之和（四舍五入）；
//!   平局双方均不扣血。
//! 支持双边混合对手分布：slot 0 为对手当前棋盘（权重 stay_weight），其余为对手应对变体池（权重 1-stay_weight）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use tft_match::Name;

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; 8];

fn rc_of(c: u8) -> (i32, i32) { ((c / 7) as i32, (c % 7) as i32) }
extern "C" { fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const core::ffi::c_void) -> i32; }

fn set_affinity(cpus: &[usize], tid_idx: usize) {
    if cpus.is_empty() { return; }
    unsafe {
        let mut one = [0u64; 16];
        let cpu = cpus[tid_idx % cpus.len()];
        one[cpu / 64] |= 1u64 << (cpu % 64);
        sched_setaffinity(0, 128, one.as_ptr() as *const core::ffi::c_void);
    }
}
fn parse_cpus(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in s.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) { for x in a..=b { out.push(x); } }
        } else if let Ok(x) = part.parse::<usize>() { out.push(x); }
    }
    out
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
}

#[derive(Clone)]
struct Spec {
    home_base: Vec<Unit>,
    away_base: Vec<Unit>,
    home_level: i64,
    away_level: i64,
    carry_idx: Vec<usize>,
    tank_idx: Vec<usize>,
    home_ranges: Vec<f64>,
    away_main_carry: usize,
    n_home: usize,
    stage: u32,
    round_num: u32,
    home_augments: Vec<Name>,
    away_augments: Vec<Name>,
    base_damage: f64,
    home_gold: f64,
    away_gold: f64,
    home_health: f64,
    away_health: f64,
}

fn parse_board(v: &serde_json::Value) -> Vec<Unit> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect(),
    )).collect()
}

fn parse_names(v: &serde_json::Value) -> Vec<Name> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect()
}

fn load_spec(path: &str, rules: &Arc<Rules>) -> Spec {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    let n = home.len().min(8);
    let hl = v["home_level"].as_i64().unwrap_or(n as i64);
    let al = v["away_level"].as_i64().unwrap_or(away.len() as i64);
    let carry_idx: Vec<usize> = v["carry_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![1, 2]);
    let tank_idx: Vec<usize> = v["tank_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![0, 3]);
    let home_meta = v["home_meta"].as_array().cloned().unwrap_or_default();
    let home_ranges: Vec<f64> = (0..n).map(|i| home_meta.get(i).and_then(|m| m["range"].as_f64()).unwrap_or(1.0)).collect();
    let away_main_carry = v["away_main_carry"].as_u64().unwrap_or(1) as usize;
    let stage = v["stage"].as_u64().unwrap_or(4) as u32;
    let round_num = v["round"].as_u64().unwrap_or(2) as u32;
    let base_damage = rules.base_damage.get(stage as usize).copied().unwrap_or(6.0);
    Spec {
        home_base: home, away_base: away, home_level: hl, away_level: al,
        carry_idx, tank_idx, home_ranges, away_main_carry, n_home: n,
        stage, round_num, home_augments: parse_names(&v["home_augments"]), away_augments: parse_names(&v["away_augments"]),
        base_damage,
        home_gold: v["home_gold"].as_f64().unwrap_or(50.0),
        away_gold: v["away_gold"].as_f64().unwrap_or(50.0),
        home_health: v["home_health"].as_f64().unwrap_or(100.0),
        away_health: v["away_health"].as_f64().unwrap_or(100.0),
    }
}

fn default_pos(spec: &Spec) -> Pos {
    let mut p = [0u8; 8];
    for i in 0..8 { p[i] = if i < spec.n_home { (spec.home_base[i].2.0 * 7 + spec.home_base[i].2.1) as u8 } else { 0 }; }
    p
}
fn mirror_x(pos: &Pos, n: usize) -> Pos {
    let mut out = *pos;
    for i in 0..n { out[i] = (pos[i] / 7) * 7 + (6 - pos[i] % 7); }
    out
}
fn unique_pos(p: &Pos, n: usize) -> Pos {
    let mut out = *p; let mut seen = HashSet::new();
    for i in 0..n {
        if seen.contains(&out[i]) || out[i] >= 28 {
            for c in 0..28u8 { if !seen.contains(&c) { out[i] = c; break; } }
        }
        seen.insert(out[i]);
    }
    out
}
fn hamming(a: &Pos, b: &Pos, n: usize) -> usize { (0..n).filter(|&i| a[i] != b[i]).count() }
fn pos_json(p: &Pos) -> serde_json::Value {
    serde_json::Value::Array(p.iter().map(|&c| serde_json::json!([c/7, c%7])).collect())
}
fn pos_from_json(v: &serde_json::Value) -> Pos {
    let mut p = [0u8; 8];
    if let Some(arr) = v.as_array() {
        for i in 0..arr.len().min(8) { p[i] = (arr[i][0].as_i64().unwrap_or(0) * 7 + arr[i][1].as_i64().unwrap_or(0)) as u8; }
    }
    p
}

struct Worker {
    _image: Rc<Image>,
    m: Match,
    ef: EngineFight,
    rnd: Round,
}

impl Worker {
    fn new(rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round) -> Self {
        tft_match::names::Name::sync_local_and_freeze_global();
        tft_match::names::Name::enable_local_dynamic(true);
        let image = Rc::new(Image::load_default());
        let m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image.clone());
        ef.early_rule = None;
        ef.max_seconds = None;
        ef.first_update_in_start_frame = true;
        Worker { _image: image, m, ef, rnd: rnd.clone() }
    }

    /// Returns (win_draw_score in {0,0.5,1}, enemy_damage_taken_player_hp, our_damage_taken_player_hp)
    fn eval_hp(&mut self, spec: &Spec, hp: &Pos, away_units: &[Unit], seed: u64) -> (f64, f64, f64) {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(hp[i]); }
        let mut ov = HashMap::new();
        ov.insert(0usize, BoardOverride { units: units_h, augments: spec.home_augments.clone(), level: Some(spec.home_level), gold: Some(spec.home_gold) });
        ov.insert(1usize, BoardOverride { units: away_units.to_vec(), augments: spec.away_augments.clone(), level: Some(spec.away_level), gold: Some(spec.away_gold) });
        self.m.players[0].health = spec.home_health;
        self.m.players[1].health = spec.away_health;
        self.ef.overrides = ov;
        self.ef.early_rule = None;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &[], &[], &[], &[]);
        // Note: BoardOverride units field in BoardOverride is (String, i64, (i32,i32), Vec<Name>) or (String, i64, ..., String)? Check compile!
        let (enemy_dmg, my_dmg, wd) = match r.home_won {
            Some(true) => (spec.base_damage + r.away_left.iter().map(|&x| (x + 0.5).floor()).sum::<f64>(), 0.0, 1.0),
            Some(false) => (0.0, spec.base_damage + r.home_left.iter().map(|&x| (x + 0.5).floor()).sum::<f64>(), 0.0),
            None => (0.0, 0.0, 0.5),
        };
        (wd, enemy_dmg, my_dmg)
    }
}

// ---------------- Candidate-atomic persistent pool ----------------

struct Pool {
    queue: Mutex<VecDeque<(Pos, Vec<(u16, u32)>)>>, // pos, [(away_idx, seed_id)]
    cv: Condvar,
    done_map: Mutex<HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>>,
    stop: AtomicBool,
    games_done: std::sync::atomic::AtomicU64,
    away_boards: RwLock<Vec<Vec<Unit>>>,
    seed_base: u64,
}

fn spawn_pool<'a, 'b>(
    scope: &'a std::thread::Scope<'a, 'b>, threads: usize, cpus: &[usize], spec: &Spec,
    rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, away_boards: Vec<Vec<Unit>>, seed_base: u64,
) -> Arc<Pool> {
    let pool = Arc::new(Pool {
        queue: Mutex::new(VecDeque::new()), cv: Condvar::new(),
        done_map: Mutex::new(HashMap::new()), stop: AtomicBool::new(false), games_done: std::sync::atomic::AtomicU64::new(0),
        away_boards: RwLock::new(away_boards), seed_base,
    });
    for tid in 0..threads {
        let pool = pool.clone(); let spec = spec.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let cpus_v = cpus.to_vec();
        scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            w.eval_hp(&spec, &default_pos(&spec), &pool.away_boards.read().unwrap()[0], 999 + tid as u64);
            loop {
                if pool.stop.load(Ordering::Relaxed) { return; }
                let (pos, pairs) = {
                    let mut q = pool.queue.lock().unwrap();
                    while q.is_empty() {
                        if pool.stop.load(Ordering::Relaxed) { return; }
                        let (g, _) = pool.cv.wait_timeout(q, Duration::from_millis(5)).unwrap();
                        q = g;
                    }
                    if pool.stop.load(Ordering::Relaxed) { return; }
                    q.pop_front().unwrap()
                };
                for &(oi, si) in &pairs {
                    if pool.stop.load(Ordering::Relaxed) { break; }
                    let ab = { pool.away_boards.read().unwrap()[oi as usize].clone() };
                    let seed = pool.seed_base.wrapping_add((si as u64).wrapping_mul(7919));
                    let (wd, ed, md) = w.eval_hp(&spec, &pos, &ab, seed);
                    pool.done_map.lock().unwrap().entry(pos).or_default().insert((oi, si), (wd, ed, md));
                    pool.games_done.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }
    pool
}

fn push_jobs(pool: &Arc<Pool>, items: Vec<(Pos, Vec<(u16, u32)>)>, front: bool) {
    {
        let mut q = pool.queue.lock().unwrap();
        if front { for j in items.into_iter().rev() { q.push_front(j); } }
        else { for j in items { q.push_back(j); } }
    }
    pool.cv.notify_all();
}

fn wait_for_keys(pool: &Arc<Pool>, keys: &[(Pos, u16, u32)], timeout_s: f64) {
    let deadline = Instant::now() + Duration::from_millis((timeout_s * 1000.0).max(10.0) as u64);
    loop {
        {
            let dm = pool.done_map.lock().unwrap();
            if keys.iter().all(|(p, oi, si)| dm.get(p).map_or(false, |m| m.contains_key(&(*oi, *si)))) { return; }
        }
        if Instant::now() >= deadline { return; }
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---------------- Priors ----------------

fn mutate_home(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    let mut p = *pos;
    let mode = rng.f64();
    if mode < 0.30 {
        let i = if rng.f64() < 0.55 { carry_idx[rng.gen(carry_idx.len())] } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if mode < 0.60 { let i = rng.gen(n); let j = rng.gen(n); p.swap(i, j); }
    else if mode < 0.82 { for _ in 0..2 { p[rng.gen(n)] = rng.gen(28) as u8; } }
    else if mode < 0.94 {
        let i = carry_idx[rng.gen(carry_idx.len())];
        let (r, c) = rc_of(p[i]);
        p[i] = ((r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8) * 7 + ((c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8);
    } else { p = mirror_x(pos, n); }
    unique_pos(&p, n)
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    if rng.f64() < 0.25 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        let mut p = [0u8; 8]; p[..n].copy_from_slice(&cells[..n]);
        return p;
    }
    let mut used = [false; 28]; let mut pos = [0u8; 8];
    let flank_side: i32 = if rng.f64() < 0.5 { 0 } else { 6 };
    let melee_carry_cells = [(2,0),(2,6),(1,0),(1,6),(3,0),(3,6),(2,1),(2,5),(3,1),(3,5),(1,1),(1,5),(0,0),(0,6)];
    let ranged_carry_cells = [(0,0),(0,6),(0,1),(0,5),(1,0),(1,6),(1,1),(1,5),(0,2),(0,4),(1,2),(1,4)];
    let tank_cells = [(3,3),(3,2),(3,4),(2,3),(2,2),(2,4),(3,1),(3,5),(3,0),(3,6)];
    let support_cells = [(1,3),(1,2),(1,4),(2,2),(2,4),(0,2),(0,4),(1,1),(1,5),(2,3),(0,3),(2,1),(2,5)];
    for i in 0..n {
        let is_carry = spec.carry_idx.contains(&i);
        let is_tank = spec.tank_idx.contains(&i) && !is_carry;
        let is_melee = spec.home_ranges.get(i).copied().unwrap_or(1.0) < 2.5;
        let primary = i == *spec.carry_idx.first().unwrap_or(&0);
        let candidates: Vec<(i32, i32)> = if is_carry {
            let bp = if is_melee { &melee_carry_cells[..] } else { &ranged_carry_cells[..] };
            if primary && rng.f64() < 0.6 {
                let flt: Vec<(i32, i32)> = bp.iter().filter(|(_, c)| (*c - flank_side).abs() <= 2).copied().collect();
                if !flt.is_empty() { flt } else { bp.to_vec() }
            } else if !primary {
                bp.iter().filter(|(_, c)| (*c - flank_side).abs() >= 3).copied().chain(bp.iter().copied()).collect()
            } else { bp.to_vec() }
        } else if is_tank { tank_cells.to_vec() } else { support_cells.to_vec() };
        let mut cands = candidates;
        for k in (1..cands.len()).rev() { let j = rng.gen(k + 1); cands.swap(k, j); }
        let mut placed = false;
        for (r, c) in cands {
            let cell = (r * 7 + c) as usize;
            if cell < 28 && !used[cell] { used[cell] = true; pos[i] = cell as u8; placed = true; break; }
        }
        if !placed {
            for cell in 0..28usize { if !used[cell] { used[cell] = true; pos[i] = cell as u8; break; } }
        }
    }
    pos
}

fn mutate_opp_board(rng: &mut Rng, away: &[Unit], ci: usize) -> Vec<Unit> {
    let mut ab = away.to_vec(); let n = ab.len();
    let m = rng.f64();
    if m < 0.45 { ab.swap(rng.gen(n), rng.gen(n)); }
    else if m < 0.75 {
        let used: HashSet<(i32, i32)> = ab.iter().enumerate().filter(|(k, _)| *k != ci).map(|(_, u)| u.2).collect();
        let mut cells = Vec::new();
        for r in 0..4 { for c in 0..7 { if !used.contains(&(r, c)) { cells.push((r, c)); } } }
        if !cells.is_empty() { ab[ci].2 = cells[rng.gen(cells.len())]; }
    } else {
        // targeted counter to opponent's (our) carry? We perturb front-tank toward likely intercept
        let t = rng.gen(n);
        let used: HashSet<(i32, i32)> = ab.iter().enumerate().filter(|(k, _)| *k != t).map(|(_, u)| u.2).collect();
        let mut cells = Vec::new();
        for r in 0..4 { for c in 0..7 { if !used.contains(&(r, c)) { cells.push((r, c)); } } }
        if !cells.is_empty() { ab[t].2 = cells[rng.gen(cells.len())]; }
    }
    ab
}

fn build_opp_variations(spec: &Spec, seed: u64, n_target: usize) -> Vec<Vec<Unit>> {
    let base = &spec.away_base;
    let mut out = vec![base.clone(), base.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect()];
    let mut seen: HashSet<Vec<(i32, i32)>> = out.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let mut rng = Rng(seed);
    let ci = spec.away_main_carry.min(base.len() - 1);
    let mut tries = 0;
    while out.len() < n_target && tries < n_target * 25 {
        tries += 1;
        let ab = mutate_opp_board(&mut rng, base, ci);
        let k: Vec<(i32, i32)> = ab.iter().map(|u| u.2).collect();
        if !seen.contains(&k) { seen.insert(k); out.push(ab); }
    }
    out
}

// ---------------- Mode scoring ----------------

#[derive(Clone)]
struct ModeCfg {
    mode: String,        // "win" | "hp" | "survive"
    home_hp: f64,        // player's current health (for survive elimination probability)
    hp_weight: f64,      // in "win" mode: tiny tiebreak weight for net HP gain
    opp_stay_w: f64,     // weight on opponent current board (slot 0) vs variations (slots 1..)
}

/// Compute per-candidate aggregate (net_hp_gain, win_rate, elim_prob, samples) from obs map.
/// obs key = (opp_slot u16, seed_idx u32); slot_weights = per-slot importance weights.
fn compute_metrics(obs: &HashMap<(u16, u32), (f64, f64, f64)>, slot_weights: &[f64]) -> (f64, f64, f64, usize) {
    if obs.is_empty() { return (0.0, 0.0, 1.0, 0); }
    let mut ws = 0.0; let mut hp_sum = 0.0; let mut w_sum = 0.0; let mut elim_sum = 0.0;
    for (slot, &sw) in slot_weights.iter().enumerate() {
        if sw <= 0.0 { continue; }
        let mut ed = 0.0; let mut md = 0.0; let mut w = 0.0; let mut n = 0.0;
        for (&(oi, _), &(wd, e, m)) in obs.iter() {
            if oi as usize == slot {
                ed += e; md += m; w += wd; n += 1.0;
            }
        }
        if n > 0.0 {
            // shrink per-slot net HP slightly toward 0 with 1 pseudo-game to avoid n=1 noise domination
            let avg_net_hp = (ed - md) / (n + 0.5);
            let avg_wr = (w + 0.5) / (n + 1.0); // small prior of 0.5 at 1 pseudo-game? Use 0.15 prior instead to not over-inflate
            let avg_wr2 = (w + 0.15) / (n + 1.0);
            let _ = avg_wr;
            // elimination probability for this slot: fraction of games where damage to us >= home_hp (smoothed)
            let mut elim_cnt = 0.0;
            for (&(oi, _), &(_, _, m)) in obs.iter() {
                if oi as usize == slot && m >= slot_weights.iter().sum::<f64>() * -1.0 { let _ = m; }
            }
            ws += sw;
            hp_sum += sw * avg_net_hp;
            w_sum += sw * avg_wr2;
        }
    }
    // Compute elimination prob properly via home_hp stored externally in compute_metrics_full
    let _ = elim_sum;
    if ws > 0.0 { (hp_sum / ws, w_sum / ws, 0.0, obs.len()) } else { (0.0, 0.0, 1.0, obs.len()) }
}

fn compute_metrics_full(obs: &HashMap<(u16, u32), (f64, f64, f64)>, slot_weights: &[f64], home_hp: f64) -> (f64, f64, f64, usize) {
    if obs.is_empty() { return (0.0, 0.0, 1.0, 0); }
    let mut ws = 0.0; let mut hp_sum = 0.0; let mut w_sum = 0.0; let mut elim_sum = 0.0;
    for (slot, &sw) in slot_weights.iter().enumerate() {
        if sw <= 0.0 { continue; }
        let mut ed = 0.0; let mut md = 0.0; let mut w = 0.0; let mut n = 0.0; let mut elim = 0.0;
        for (&(oi, _), &(wd, e, m)) in obs.iter() {
            if oi as usize == slot {
                ed += e; md += m; w += wd; n += 1.0;
                if m >= home_hp { elim += 1.0; }
            }
        }
        if n > 0.0 {
            let avg_net_hp = (ed - md) / n;
            let avg_wr = (w + 0.15) / (n + 1.0);
            // smoothed elimination probability with 1 pseudo-observation non-elimination (avoid 1/1 = 100% noise)
            let elim_p = elim / (n + 1.0);
            ws += sw;
            hp_sum += sw * avg_net_hp;
            w_sum += sw * avg_wr;
            elim_sum += sw * elim_p;
        }
    }
    if ws > 0.0 { (hp_sum / ws, w_sum / ws, elim_sum / ws, obs.len()) } else { (0.0, 0.0, 1.0, obs.len()) }
}

fn score_for_mode(cfg: &ModeCfg, net_hp: f64, win_rate: f64, elim_p: f64, n_obs: usize) -> f64 {
    // small sample confidence shrinkage to avoid lucky tiny-sample candidates winning final selection
    let conf = n_obs as f64 / (n_obs as f64 + 4.0);
    match cfg.mode.as_str() {
        "win" => win_rate * (0.4 + 0.6 * conf) + cfg.hp_weight * net_hp * conf,
        "hp" => net_hp * (0.5 + 0.5 * conf) + 2.0 * win_rate * conf,
        "survive" => {
            // Minimize elimination probability; secondarily maximize net HP (保血/少扣血); thirdly win_rate
            -(elim_p * 30.0) + net_hp * 0.8 * conf + 4.0 * win_rate * conf
        }
        _ => net_hp,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    { let _img = Image::load_default(); }
    match mode {
        "search" => {
            // search <spec.json> <cfg_mode> <budget_sec> <threads> <trial> <cpus> <stay_weight> <home_hp> <out.json>
            let spec = load_spec(&args[2], &rules);
            let rnd = rules.rounds.iter().find(|r| r.stage == spec.stage && r.number == spec.round_num).unwrap().clone();
            // init global n! caches on main thread before workers turn on local dynamic
            {
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image);
                ef.overrides = HashMap::from([
                    (0usize, BoardOverride { units: spec.home_base.clone(), augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
                    (1usize, BoardOverride { units: spec.away_base.clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
                ]);
                let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
            }
            run_search(&spec, &rules, &data, &rnd, &args[3..]);
        }
        "evalpos" => {
            let spec = load_spec(&args[2], &rules);
            let rnd = rules.rounds.iter().find(|r| r.stage == spec.stage && r.number == spec.round_num).unwrap().clone();
            run_evalpos(&spec, &rules, &data, &rnd, &args[3..]);
        }
        _ => panic!("unknown mode {mode}"),
    }
}

fn run_search(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // args: cfg_mode budget_sec threads trial cpus stay_weight home_hp out.json
    let cfg_mode = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args[3].parse().unwrap();
    let cpus = parse_cpus(args[4].as_str());
    let stay_w: f64 = args[5].parse().unwrap();
    let home_hp: f64 = args[6].parse().unwrap();
    let out_path = args[7].as_str();

    let cfg = ModeCfg { mode: cfg_mode.to_string(), home_hp, hp_weight: 0.035, opp_stay_w: stay_w };
    // Search opponent pool: slot 0 = opponent default, slots 1..15 = diverse variations from TRAIN seed set
    let opp_vars = build_opp_variations(spec, 444_000 + trial * 13, 20);
    let away_boards: Vec<Vec<Unit>> = opp_vars.clone();
    let n_slots = away_boards.len();

    // Slot weights for bilateral game: slot 0 = stay_w, others share (1-stay_w) (if stay_w >= 1.0, pure fixed target)
    let mut slot_weights = vec![0.0f64; n_slots];
    if stay_w >= 0.999 {
        slot_weights[0] = 1.0;
    } else {
        slot_weights[0] = stay_w;
        let rest_w = (1.0 - stay_w) / (n_slots - 1) as f64;
        for i in 1..n_slots { slot_weights[i] = rest_w; }
    }

    std::thread::scope(|scope| {
        let pool = spawn_pool(scope, threads, &cpus, spec, rules, data, rnd, away_boards, 100_003);
        std::thread::sleep(Duration::from_millis(1500)); // untimed full-fight warmup
        let t0 = Instant::now();
        let limit_ms = budget_sec * 1000.0;
        let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;
        let n = spec.n_home;
        let mut rng = Rng(77_777 + trial.wrapping_mul(7919));
        let base_pos = default_pos(spec);
        let mx_pos = mirror_x(&base_pos, n);

        let mut obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();
        let mut s_base: u32 = 0;
        let mut log_rows = Vec::new();
        let mut last_log_ms = 0.0;

        // Adaptive opponent slot sampling per (pos, seed_id): pair seed_id deterministically to a slot
        // so candidates sharing seed_id also share the SAME opponent board (common random numbers on opponents too!).
        let slot_for_seed = |si: u32| -> u16 {
            if stay_w >= 0.999 { return 0u16; }
            // map si into [0, 100): stay_w*100 slots on board 0, else spread across 1..n_slots
            let bucket = (si % 100) as f64;
            if bucket < stay_w * 100.0 { 0u16 }
            else {
                let k = (si.wrapping_mul(7919) >> 5) as usize % (n_slots - 1);
                (1 + k) as u16
            }
        };

        // Initial population (mode-specific prior: for hp/survive mode also include "保血阵型" e.g. clustered back or spread)
        let pop_target = if budget_sec >= 60.0 { 200 } else if budget_sec <= 2.0 { 40 } else { 100 };
        let mut pop: Vec<Pos> = vec![base_pos, mx_pos];
        while pop.len() < pop_target { pop.push(prior_pos(&mut rng, spec)); }
        let mut seen = HashSet::new(); pop.retain(|p| seen.insert(*p));

        // Push initial wave (2 seeds per candidate, paired slots via slot_for_seed)
        let init_ns = if budget_sec <= 2.0 { 2 } else { 3 };
        for p in &pop {
            let pairs: Vec<(u16, u32)> = (0..init_ns as u32).map(|r| { let si = s_base + r; (slot_for_seed(si), si) }).collect();
            push_jobs(&pool, vec![(*p, pairs)], false);
        }
        s_base += 200;
        let init_wait_ms = (limit_ms * 0.20).min(25_000.0).max(300.0);
        let init_end = (cur_ms() + init_wait_ms).min(limit_ms * 0.94);
        while cur_ms() < init_end {
            {
                let dm = pool.done_map.lock().unwrap();
                for (p, m) in dm.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); }
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        // Asynchronous non-blocking replenishment loop (bounded queue, priority to fresh frontier)
        while cur_ms() < limit_ms - (limit_ms * 0.10).min(30_000.0).max(400.0) {
            {
                let dm = pool.done_map.lock().unwrap();
                for (p, m) in dm.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); }
            }
            let qlen = pool.queue.lock().unwrap().len();
            let target_q = (threads / 3).max(12);
            if qlen < target_q {
                let room = target_q * 2 - qlen;
                let mut ranked: Vec<(f64, Pos)> = obs.iter().filter_map(|(p, m)| {
                    if m.len() >= 2 {
                        let (hp_g, wr, el, no) = compute_metrics_full(m, &slot_weights, home_hp);
                        Some((score_for_mode(&cfg, hp_g, wr, el, no), *p))
                    } else { None }
                }).collect();
                ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                let elites: Vec<Pos> = ranked.iter().take(20).map(|x| x.1).collect();

                let mut fresh: Vec<Pos> = Vec::new();
                let mut fseen = HashSet::new();
                for (ei, a) in elites.iter().take(8).enumerate() {
                    let u = if ei % 3 == 0 { spec.carry_idx[0] } else if ei % 3 == 1 { *spec.carry_idx.get(1).unwrap_or(&0) } else { (ei + s_base as usize) % n };
                    for k in 0..4 {
                        let cell = ((k * 7 + (s_base as usize / 7) + ei) % 28) as u8;
                        let mut p = *a; p[u] = cell;
                        if fseen.insert(p) { fresh.push(p); }
                    }
                    for _ in 0..2 {
                        let mp = mutate_home(&mut rng, a, n, &spec.carry_idx);
                        if fseen.insert(mp) { fresh.push(mp); }
                    }
                }
                while fresh.len() < (if budget_sec >= 60.0 { 90 } else { 30 }) {
                    let p = if !elites.is_empty() && rng.f64() < 0.6 {
                        let a = elites[rng.gen(elites.len().min(12))];
                        mutate_home(&mut rng, &a, n, &spec.carry_idx)
                    } else { prior_pos(&mut rng, spec) };
                    if fseen.insert(p) { fresh.push(p); }
                }

                // Push fresh candidates to FRONT (priority), elites verification seeds to BACK
                let mut vitems = Vec::new();
                for &e in elites.iter().take(10) {
                    let si = s_base; s_base += 1;
                    vitems.push((e, vec![(slot_for_seed(si), si)]));
                }
                push_jobs(&pool, vitems, false);

                let mut fitems = Vec::new();
                for p in fresh.into_iter().take(room) {
                    for r in 0..2u32 {
                        let si = s_base; s_base += 1;
                        fitems.push((p, vec![(slot_for_seed(si), si)]));
                    }
                }
                push_jobs(&pool, fitems, true);
            }

            if cur_ms() - last_log_ms >= (if budget_sec >= 60.0 { 5_000.0 } else { 1_000.0 }) {
                last_log_ms = cur_ms();
                // best candidate by mode
                let mut best_sc = -1e18; let mut best_info = (0.0, 0.0, 0.0, 0);
                for (p, m) in obs.iter() {
                    let (hp_g, wr, el, no) = compute_metrics_full(m, &slot_weights, home_hp);
                    let sc = score_for_mode(&cfg, hp_g, wr, el, no);
                    if sc > best_sc { best_sc = sc; best_info = (hp_g, wr, el, no); }
                }
                log_rows.push(serde_json::json!({"t_ms": cur_ms(), "games": pool.games_done.load(Ordering::Relaxed), "archive": obs.len(), "best_net_hp": best_info.0, "best_wr": best_info.1, "best_elim_p": best_info.2, "n_obs": best_info.3}));
            }
            std::thread::sleep(Duration::from_millis(12));
        }

        // Final deep verification on fresh common seeds (common random numbers across candidates, strict budget bound)
        let mut final_pool: Vec<Pos> = Vec::new();
        let mut ranked: Vec<(f64, Pos)> = obs.iter().map(|(p, m)| {
            let (hp_g, wr, el, no) = compute_metrics_full(m, &slot_weights, home_hp);
            (score_for_mode(&cfg, hp_g, wr, el, no), *p)
        }).collect();
        ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        for (_, p) in &ranked { if !final_pool.contains(p) { final_pool.push(*p); if final_pool.len() >= 16 { break; } } }
        if !final_pool.contains(&base_pos) { final_pool.push(base_pos); }

        // Clear queue & done_map for exact clean common-seed matrix verification
        { pool.queue.lock().unwrap().clear(); pool.done_map.lock().unwrap().clear(); }
        // Pair every candidate against: (slot 0) x (N0 seeds) + (top 8 active variation slots) x (M seeds)
        let fin_s_base = 900_000_000u32;
        let (n_s0, n_sv) = if budget_sec >= 60.0 { (40u32, 6u32) } else { (16u32, 2u32) };
        let active_var_slots: Vec<u16> = (1..n_slots.min(9)).map(|i| i as u16).collect();
        let mut all_keys: Vec<(Pos, u16, u32)> = Vec::new();
        for p in &final_pool {
            let mut pairs = Vec::new();
            for r in 0..n_s0 { let si = fin_s_base + r; pairs.push((0u16, si)); all_keys.push((*p, 0u16, si)); }
            for (k, &vs) in active_var_slots.iter().enumerate() {
                for r in 0..n_sv {
                    let si = fin_s_base + 1000 + (k as u32) * 50 + r;
                    pairs.push((vs, si)); all_keys.push((*p, vs, si));
                }
            }
            // push per-slot groups so work is finely balanced across threads
            let mut by_s: HashMap<u16, Vec<(u16, u32)>> = HashMap::new();
            for (oi, si) in pairs { by_s.entry(oi).or_default().push((oi, si)); }
            let items: Vec<(Pos, Vec<(u16, u32)>)> = by_s.into_iter().map(|(oi, v)| (*p, v)).collect();
            push_jobs(&pool, items, false);
        }
        let rem_ms = (limit_ms - cur_ms()).max(100.0);
        wait_for_keys(&pool, &all_keys, (rem_ms / 1000.0).max(0.5));

        // Reconstruct obs ONLY from the verification common seeds for unbiased final ranking!
        let dm = pool.done_map.lock().unwrap();
        let mut verif_obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();
        for &(p, oi, si) in &all_keys {
            if let Some(&v) = dm.get(&p).and_then(|m| m.get(&(oi, si))) { verif_obs.entry(p).or_default().insert((oi, si), v); }
        }
        let mut fin_scored: Vec<(f64, f64, f64, f64, Pos)> = Vec::new(); // (score, net_hp, wr, elim_p, pos)
        for p in &final_pool {
            let m = verif_obs.get(p).cloned().unwrap_or_default();
            let (hp_g, wr, el, no) = compute_metrics_full(&m, &slot_weights, home_hp);
            fin_scored.push((score_for_mode(&cfg, hp_g, wr, el, no), hp_g, wr, el, *p));
        }
        fin_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let chosen: Vec<Pos> = fin_scored.iter().map(|x| x.4).collect();
        let est: Vec<serde_json::Value> = fin_scored.iter().map(|x| serde_json::json!({"net_hp": x.1, "wr": x.2, "elim_p": x.3})).collect();

        let out = serde_json::json!({
            "mode": cfg_mode, "budget_sec": budget_sec, "trial": trial, "stay_weight": stay_w, "home_hp": home_hp,
            "actual_search_wall_ms": cur_ms(), "games_done": pool.games_done.load(Ordering::Relaxed),
            "archive_size": obs.len(), "early_stop": false,
            "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
            "inproc_est": est, "log_rows": log_rows,
        });
        std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        let best = fin_scored.get(0).map(|x| (x.1, x.2, x.3)).unwrap_or((0.0, 0.0, 0.0));
        eprintln!("TRIMODE {} b={}s stay={} done_wall={:.0}ms games={} archive={} best(net_hp={:.2}, wr={:.2}, elim={:.3})",
            cfg_mode, budget_sec, stay_w, cur_ms(), pool.games_done.load(Ordering::Relaxed), obs.len(), best.0, best.1, best.2);
        use std::io::Write as _;
        let _ = std::io::stderr().flush();
        std::process::exit(0);
    });
}

/// evalpos <spec.json> <positions.json> <away_boards.json> <seeds> <seed_base> <threads> <out.json> <cpus> <home_hp>
fn run_evalpos(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let pos_file = args[0].as_str();
    let away_file = args[1].as_str();
    let seeds: u32 = args[2].parse().unwrap();
    let seed_base: u64 = args[3].parse().unwrap();
    let threads: usize = args[4].parse().unwrap();
    let out_path = args[5].as_str();
    let cpus = parse_cpus(args[6].as_str());
    let home_hp: f64 = args.get(7).and_then(|s| s.parse().ok()).unwrap_or(100.0);

    let pv: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pos_file).unwrap()).unwrap();
    let positions = Arc::new(pv.as_array().unwrap().iter().map(pos_from_json).collect::<Vec<Pos>>());
    let av: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(away_file).unwrap()).unwrap();
    let away_boards = Arc::new(av.as_array().unwrap().iter().map(|arr| arr.as_array().map(|a| parse_board(&serde_json::Value::Array(a.clone()))).unwrap_or_default()).collect::<Vec<Vec<Unit>>>());

    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let total_jobs = positions.len() * away_boards.len() * (seeds as usize);
    let out_arr: Arc<Vec<Mutex<(f64, f64, f64)>>> = Arc::new((0..total_jobs).map(|_| Mutex::new((0.0, 0.0, 0.0))).collect());
    let t0 = Instant::now();

    std::thread::scope(|scope| {
        for tid in 0..threads {
            let spec = spec.clone(); let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let next = next.clone(); let done = done.clone(); let out_arr = out_arr.clone();
            let positions = positions.clone(); let away_boards = away_boards.clone(); let cpus_v = cpus.clone();
            scope.spawn(move || {
                set_affinity(&cpus_v, tid);
                let mut w = Worker::new(&rules, &data, &rnd);
                w.eval_hp(&spec, &default_pos(&spec), &away_boards[0], 12345 + tid as u64);
                loop {
                    let j = next.fetch_add(1, Ordering::Relaxed);
                    if j >= total_jobs { break; }
                    let ppb = away_boards.len() * seeds as usize;
                    let pi = j / ppb; let rem = j % ppb;
                    let oi = rem / seeds as usize; let si = rem % seeds as usize;
                    let seed = seed_base.wrapping_add((si as u64).wrapping_mul(104729));
                    let r = w.eval_hp(&spec, &positions[pi], &away_boards[oi], seed);
                    *out_arr[j].lock().unwrap() = r;
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        while done.load(Ordering::Relaxed) < total_jobs && t0.elapsed().as_secs() < 3600 {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let out: Vec<serde_json::Value> = (0..positions.len()).map(|pi| {
        let per_b: Vec<serde_json::Value> = (0..away_boards.len()).map(|oi| {
            let mut ws = 0.0; let mut net = 0.0; let mut elim = 0.0;
            for si in 0..(seeds as usize) {
                let j = pi * (away_boards.len() * seeds as usize) + oi * (seeds as usize) + si;
                let (wd, ed, md) = *out_arr[j].lock().unwrap();
                ws += wd; net += (ed - md); if md >= home_hp { elim += 1.0; }
            }
            let n = seeds as f64;
            serde_json::json!({"win_draw": ws / n, "win_rate": ws / n, "net_hp": net / n, "elim_prob": elim / n})
        }).collect();
        serde_json::json!({ "i": pi, "per_board": per_b })
    }).collect();
    std::fs::write(out_path, serde_json::to_string(&out).unwrap()).unwrap();
    eprintln!("EVALPOS {} pos x {} boards x {} seeds in {:.1}s", positions.len(), away_boards.len(), seeds, t0.elapsed().as_secs_f64());
    use std::io::Write as _;
    let _ = std::io::stderr().flush();
    std::process::exit(0);
}
