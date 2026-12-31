//! gwen_solve.rs — 站位双边博弈搜索器（纯 EngineFight 完整战斗，无早停，Windows/Linux 通用）。
//!
//! 子命令:
//!   gwen_solve.exe serve <data_dir> [threads]
//!       长驻服务：stdin 每行一个 JSON 请求，stdout 每行返回一个 JSON 响应（带 id 回显）。
//!       请求字段:
//!         cmd: "ping" | "search"(默认) | "quit"
//!         id: 任意字符串/数字（原样返回）
//!         home / away: [[单位DA名, 星级, 行(0=后排..3=前排), 列(0..6), [装备DA名...]], ...]
//!         home_level, away_level, home_hp, away_hp, home_gold, away_gold
//!         stage, round
//!         mode: "win" | "hp"(默认) | "survive" | "auto"
//!         seconds: 搜索时间预算（严格按墙钟预算返回，默认 10）
//!         stay_weight: 对手保持当前站位的概率权重（0..1，默认 0.40；1.0 = 对手完全不动）
//!         home_augments / away_augments / home_charms / away_charms: [DA名...]
//!         carry_idx / tank_idx: 可选，显式指定主C/主坦在 home 数组中的下标（不给则按射程+装备数自动推断）
//!   gwen_solve.exe once <data_dir> <req.json> <out.json> [threads]
//!
//! 血量伤害公式（原版 frame.rs）:
//!   胜方扣血 = 0；负方扣血 = base_damage[stage] + 存活棋子 TacticianDamage 之和（四舍五入）；平局双方 0。
//!   净血量收益 = 平均敌方玩家扣血 − 平均我方玩家扣血。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use tft_match::Name;

const MAXU: usize = 12;

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; MAXU];

fn rc_of(c: u8) -> (i32, i32) { ((c / 7) as i32, (c % 7) as i32) }

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } }
}

#[derive(Clone)]
struct Spec {
    home_base: Vec<Unit>,
    away_base: Vec<Unit>,
    home_level: i64,
    away_level: i64,
    home_gold: f64,
    away_gold: f64,
    home_hp: f64,
    away_hp: f64,
    carry_idx: Vec<usize>,
    tank_idx: Vec<usize>,
    home_ranges: Vec<f64>,
    away_main_carry: usize,
    n_home: usize,
    stage: u32,
    round_num: u32,
    home_augments: Vec<Name>,
    away_augments: Vec<Name>,
    home_charms: Vec<Name>,
    away_charms: Vec<Name>,
    base_damage: f64,
}

fn parse_board(v: &serde_json::Value) -> Vec<Unit> {
    v.as_array().into_iter().flatten().filter(|u| u.as_array().map_or(false, |a| a.len() >= 4)).map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1).max(1),
        (u[2].as_i64().unwrap_or(0).clamp(0, 3) as i32, u[3].as_i64().unwrap_or(0).clamp(0, 6) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect(),
    )).collect()
}

fn parse_names(v: &serde_json::Value) -> Vec<Name> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect()
}

fn load_ranges(data_dir: &std::path::Path) -> HashMap<String, f64> {
    let p = data_dir.join("unit_ranges.json");
    let mut out = HashMap::new();
    if let Ok(s) = std::fs::read_to_string(p) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
            if let Some(m) = v.as_object() {
                for (k, val) in m { if let Some(f) = val.as_f64() { out.insert(k.clone(), f); } }
            }
        }
    }
    out
}

fn spec_from_json(v: &serde_json::Value, rules: &Arc<Rules>, ranges: &HashMap<String, f64>) -> Result<Spec, String> {
    let mut home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    // Deduplicate coordinates defensively (in case caller passes overlapping cells)
    let mut seen = HashSet::new();
    for u in home.iter_mut() {
        if u.2 .0 < 0 || u.2 .0 > 3 || u.2 .1 < 0 || u.2 .1 > 6 { u.2 = (0, 0); }
    }
    if home.is_empty() || away.is_empty() { return Err("home/away 不能为空".into()); }
    if home.len() > MAXU { home.truncate(MAXU); }
    let n = home.len();
    for u in home.iter() { seen.insert(u.2); }
    let hl = v["home_level"].as_i64().unwrap_or(n as i64).max(n as i64);
    let al = v["away_level"].as_i64().unwrap_or(away.len() as i64).max(away.len() as i64);
    let home_ranges: Vec<f64> = home.iter().map(|u| ranges.get(&u.0).copied().unwrap_or(1.5)).collect();
    let away_ranges: Vec<f64> = away.iter().map(|u| ranges.get(&u.0).copied().unwrap_or(1.5)).collect();
    let stage = v["stage"].as_u64().unwrap_or(4).clamp(1, 9) as u32;
    let round_num = v["round"].as_u64().unwrap_or(2).clamp(1, 7) as u32;

    let mut carry_idx: Vec<usize> = v["carry_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).filter(|&i| i < n).collect())
        .unwrap_or_default();
    let mut tank_idx: Vec<usize> = v["tank_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).filter(|&i| i < n).collect())
        .unwrap_or_default();

    if carry_idx.is_empty() {
        let mut carry_scores: Vec<(usize, f64)> = home.iter().enumerate().map(|(i, u)| {
            let items = u.3.len() as f64;
            let row = u.2 .0 as f64;
            let row_pen = if row >= 3.0 { 2.5 } else if row == 2.0 { 0.4 } else { 0.0 };
            let sc = items * 3.0 + if home_ranges[i] >= 3.0 { 1.6 } else { 0.0 } - row_pen;
            (i, sc)
        }).collect();
        carry_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        carry_idx = carry_scores.iter().take(2.min(n)).map(|x| x.0).collect();
    }
    if tank_idx.is_empty() {
        let mut t_order: Vec<usize> = (0..n).filter(|i| !carry_idx.contains(i)).collect();
        t_order.sort_by_key(|&i| (if home[i].2 .0 >= 2 { 0 } else { 1 }, -(home[i].3.len() as i64)));
        tank_idx = t_order.into_iter().take(2).collect();
        if tank_idx.is_empty() { tank_idx = vec![0]; }
    }

    let mut away_best_i = 0; let mut away_best_s = -1e9f64;
    for (i, u) in away.iter().enumerate() {
        let items = u.3.len() as f64;
        let row_pen = if u.2 .0 >= 3 { 3.0 } else { 0.0 };
        let sc = items * 3.0 + if away_ranges[i] >= 3.0 { 1.6 } else { 0.0 } - row_pen;
        if sc > away_best_s { away_best_s = sc; away_best_i = i; }
    }
    let base_damage = rules.base_damage.get(stage as usize).copied().unwrap_or(6.0);
    let away_main_c = away_best_i.min(away.len().saturating_sub(1));
    Ok(Spec {
        home_base: home, away_base: away, home_level: hl, away_level: al,
        home_gold: v["home_gold"].as_f64().unwrap_or(50.0), away_gold: v["away_gold"].as_f64().unwrap_or(50.0),
        home_hp: v["home_hp"].as_f64().unwrap_or(100.0), away_hp: v["away_hp"].as_f64().unwrap_or(100.0),
        carry_idx, tank_idx, home_ranges, away_main_carry: away_main_c, n_home: n,
        stage, round_num,
        home_augments: parse_names(&v["home_augments"]), away_augments: parse_names(&v["away_augments"]),
        home_charms: parse_names(&v["home_charms"]), away_charms: parse_names(&v["away_charms"]),
        base_damage,
    })
}

fn default_pos(spec: &Spec) -> Pos {
    let mut p = [0u8; MAXU];
    for i in 0..spec.n_home { p[i] = (spec.home_base[i].2 .0 * 7 + spec.home_base[i].2 .1) as u8; }
    p
}
fn mirror_x(pos: &Pos, n: usize) -> Pos {
    let mut out = *pos;
    for i in 0..n { out[i] = (pos[i] / 7) * 7 + (6 - pos[i] % 7); }
    out
}
fn unique_pos(p: &Pos, n: usize) -> Pos {
    let mut out = *p; let mut seen = [false; 28];
    for i in 0..n {
        let mut c = out[i];
        if c >= 28 || seen[c as usize] {
            for k in 0..28u8 { if !seen[k as usize] { c = k; break; } }
        }
        out[i] = c; seen[c as usize] = true;
    }
    out
}
fn pos_json(p: &Pos, n: usize) -> serde_json::Value {
    serde_json::Value::Array(p[..n].iter().map(|&c| serde_json::json!([c / 7, c % 7])).collect())
}
fn pos_from_json(v: &serde_json::Value, n: usize) -> Option<Pos> {
    let arr = v.as_array()?;
    if arr.len() != n { return None; }
    let mut p = [0u8; MAXU];
    for i in 0..n {
        let r = arr[i][0].as_i64()?; let c = arr[i][1].as_i64()?;
        if r < 0 || r > 3 || c < 0 || c > 6 { return None; }
        p[i] = (r * 7 + c) as u8;
    }
    Some(unique_pos(&p, n))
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

    /// Returns (win_draw in {1.0, 0.5, 0.0}, enemy_player_hp_lost, our_player_hp_lost)
    fn fight_one(&mut self, spec: &Spec, hp: &Pos, away_units: &[Unit], seed: u64) -> (f64, f64, f64) {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(hp[i]); }
        let ov = HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(spec.home_gold) }),
            (1usize, BoardOverride { units: away_units.to_vec(), augments: vec![], level: Some(spec.away_level), gold: Some(spec.away_gold) }),
        ]);
        self.m.players[0].health = spec.home_hp;
        self.m.players[1].health = spec.away_hp;
        self.ef.overrides = ov;
        self.ef.early_rule = None;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &spec.home_charms, &spec.away_charms, &spec.home_augments, &spec.away_augments);
        let td = |v: &Vec<f64>| v.iter().map(|&x| (x + 0.5).floor()).sum::<f64>();
        match r.home_won {
            Some(true) => (1.0, spec.base_damage + td(&r.away_left), 0.0),
            Some(false) => (0.0, 0.0, spec.base_damage + td(&r.home_left)),
            None => (0.5, 0.0, 0.0),
        }
    }
}

// Job: (gen, pos, away_slot, seed_id, tag) — tag 0 = explore, tag 1 = verify
type Job = (u64, Pos, u16, u32, u8);

struct Pool {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    gen: AtomicU64,
    stop_search: AtomicBool, // set true on hard deadline so workers idle immediately
    obs: Mutex<HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>>,
    verif: Mutex<HashMap<(Pos, u16, u32), (f64, f64, f64)>>,
    games_done: AtomicU64,
    away_boards: Arc<RwLock<Vec<Vec<Unit>>>>,
    cur_spec: Arc<RwLock<Option<Spec>>>,
    cur_rnd: Arc<RwLock<Option<Round>>>,
    seed_base: AtomicU64,
}

struct Engine {
    pool: Arc<Pool>,
    threads: usize,
}

impl Engine {
    fn new(threads: usize, rules: &Arc<Rules>, data: &Arc<ShopData>) -> Self {
        let pool = Arc::new(Pool {
            queue: Mutex::new(VecDeque::new()), cv: Condvar::new(),
            gen: AtomicU64::new(1), stop_search: AtomicBool::new(false),
            obs: Mutex::new(HashMap::new()), verif: Mutex::new(HashMap::new()),
            games_done: AtomicU64::new(0),
            away_boards: Arc::new(RwLock::new(Vec::new())),
            cur_spec: Arc::new(RwLock::new(None)), cur_rnd: Arc::new(RwLock::new(None)),
            seed_base: AtomicU64::new(100_003),
        });
        for _tid in 0..threads {
            let pool = pool.clone();
            let rules = rules.clone(); let data = data.clone();
            std::thread::spawn(move || {
                let mut w_opt: Option<Worker> = None;
                loop {
                    // Check stop flag without holding queue lock
                    if pool.stop_search.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    let job_opt = {
                        let mut q = pool.queue.lock().unwrap();
                        loop {
                            if pool.stop_search.load(Ordering::Relaxed) { break None; }
                            let g = pool.gen.load(Ordering::Relaxed);
                            let mut found: Option<Job> = None;
                            while let Some(head) = q.front().copied() {
                                if head.0 != g { q.pop_front(); continue; }
                                q.pop_front();
                                found = Some(head);
                                break;
                            }
                            if found.is_some() { break found; }
                            let (g2, _) = pool.cv.wait_timeout(q, Duration::from_millis(10)).unwrap();
                            q = g2;
                        }
                    };
                    let Some((jg, pos, oi, si, tag)) = job_opt else { continue };
                    if pool.stop_search.load(Ordering::Relaxed) || pool.gen.load(Ordering::Relaxed) != jg { continue; }

                    let spec = { pool.cur_spec.read().unwrap().clone() };
                    let rnd = { pool.cur_rnd.read().unwrap().clone() };
                    let (Some(spec), Some(rnd)) = (spec, rnd) else { continue };

                    if w_opt.is_none() {
                        let mut w = Worker::new(&rules, &data, &rnd);
                        let _ = w.fight_one(&spec, &default_pos(&spec), &spec.away_base, 4242);
                        w_opt = Some(w);
                    }
                    if pool.stop_search.load(Ordering::Relaxed) || pool.gen.load(Ordering::Relaxed) != jg { continue; }

                    let ab = {
                        let b = pool.away_boards.read().unwrap();
                        if b.is_empty() { spec.away_base.clone() } else { b[oi as usize % b.len()].clone() }
                    };
                    let seed = pool.seed_base.load(Ordering::Relaxed).wrapping_add((si as u64).wrapping_mul(7919));
                    let (wd, ed, md) = w_opt.as_mut().unwrap().fight_one(&spec, &pos, &ab, seed);
                    if pool.gen.load(Ordering::Relaxed) == jg {
                        if tag == 1 {
                            pool.verif.lock().unwrap().insert((pos, oi, si), (wd, ed, md));
                        } else {
                            pool.obs.lock().unwrap().entry(pos).or_default().insert((oi, si), (wd, ed, md));
                        }
                        pool.games_done.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        Engine { pool, threads }
    }

    /// Push single-fight jobs up to `max_pending` total items in queue; returns number pushed.
    fn top_up(&self, mut jobs: Vec<Job>, front: bool, max_pending: usize) -> usize {
        let mut pushed = 0;
        {
            let mut q = self.pool.queue.lock().unwrap();
            let cur_gen = self.pool.gen.load(Ordering::Relaxed);
            let pending = q.iter().filter(|x| x.0 == cur_gen).count();
            if pending >= max_pending { return 0; }
            let room = max_pending - pending;
            for j in jobs.drain(..).take(room) {
                if front { q.push_front(j); } else { q.push_back(j); }
                pushed += 1;
            }
        }
        if pushed > 0 { self.pool.cv.notify_all(); }
        pushed
    }

    fn bump_gen(&self) -> u64 {
        let g = self.pool.gen.fetch_add(1, Ordering::Relaxed) + 1;
        self.pool.queue.lock().unwrap().retain(|x| x.0 == g);
        self.pool.cv.notify_all();
        g
    }
}

// ---------------- Priors (generic, no hero names) ----------------

fn mutate_home(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    let mut p = *pos;
    let m = rng.f64();
    if m < 0.30 {
        let i = if rng.f64() < 0.55 && !carry_idx.is_empty() { carry_idx[rng.gen(carry_idx.len())] } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if m < 0.58 { p.swap(rng.gen(n), rng.gen(n)); }
    else if m < 0.80 { p[rng.gen(n)] = rng.gen(28) as u8; p[rng.gen(n)] = rng.gen(28) as u8; }
    else if m < 0.93 {
        let i = if carry_idx.is_empty() { 0 } else { carry_idx[rng.gen(carry_idx.len())] };
        let (r, c) = rc_of(p[i]);
        p[i] = ((r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8) * 7 + ((c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8);
    } else { p = mirror_x(pos, n); }
    unique_pos(&p, n)
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    if rng.f64() < 0.22 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        let mut p = [0u8; MAXU]; p[..n].copy_from_slice(&cells[..n]);
        return p;
    }
    let mut used = [false; 28]; let mut pos = [0u8; MAXU];
    let flank_side: i32 = if rng.f64() < 0.5 { 0 } else { 6 };
    let melee_carry = [(2,0),(2,6),(1,0),(1,6),(3,0),(3,6),(2,1),(2,5),(3,1),(3,5),(1,1),(1,5),(0,0),(0,6)];
    let ranged_carry = [(0,0),(0,6),(0,1),(0,5),(1,0),(1,6),(1,1),(1,5),(0,2),(0,4),(1,2),(1,4)];
    let tank_cells = [(3,3),(3,2),(3,4),(2,3),(2,2),(2,4),(3,1),(3,5),(3,0),(3,6)];
    let support_cells = [(1,3),(1,2),(1,4),(2,2),(2,4),(0,2),(0,4),(1,1),(1,5),(2,3),(0,3),(2,1),(2,5)];
    for i in 0..n {
        let is_carry = spec.carry_idx.contains(&i);
        let is_tank = spec.tank_idx.contains(&i) && !is_carry;
        let is_melee = spec.home_ranges.get(i).copied().unwrap_or(1.0) < 2.5;
        let primary = i == *spec.carry_idx.first().unwrap_or(&0);
        let candidates: Vec<(i32, i32)> = if is_carry {
            let bp = if is_melee { &melee_carry[..] } else { &ranged_carry[..] };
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

fn mutate_opp(rng: &mut Rng, away: &[Unit], ci: usize) -> Vec<Unit> {
    let mut ab = away.to_vec(); let n = ab.len();
    if n == 0 { return ab; }
    let ci = ci.min(n - 1);
    let m = rng.f64();
    if m < 0.42 { ab.swap(rng.gen(n), rng.gen(n)); }
    else {
        let t = if m < 0.72 { ci } else { rng.gen(n) };
        let used: HashSet<(i32, i32)> = ab.iter().enumerate().filter(|(k, _)| *k != t).map(|(_, u)| u.2).collect();
        let mut cells = Vec::new();
        for r in 0..4 { for c in 0..7 { if !used.contains(&(r, c)) { cells.push((r, c)); } } }
        if !cells.is_empty() { ab[t].2 = cells[rng.gen(cells.len())]; }
    }
    ab
}

fn build_opp_variations(spec: &Spec, seed: u64, n_target: usize) -> Vec<Vec<Unit>> {
    let base = &spec.away_base;
    let mut out: Vec<Vec<Unit>> = vec![
        base.clone(),
        base.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect(),
    ];
    let mut seen: HashSet<Vec<(i32, i32)>> = out.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let mut rng = Rng(seed);
    let ci = spec.away_main_carry.min(base.len().saturating_sub(1));
    let mut tries = 0;
    while out.len() < n_target && tries < n_target * 40 {
        tries += 1;
        let ab = mutate_opp(&mut rng, base, (ci + tries) % base.len().max(1));
        let k: Vec<(i32, i32)> = ab.iter().map(|u| u.2).collect();
        if !seen.contains(&k) { seen.insert(k); out.push(ab); }
    }
    out
}

// ---------------- Metrics & modes ----------------

#[derive(Clone)]
struct ModeCfg {
    mode: String,          // "win" | "hp" | "survive"
    home_hp: f64,
    stay_w: f64,
    n_slots: usize,
}

/// Aggregate per candidate from (oi, si) -> (wd, enemy_lost, my_lost).
/// Returns (net_hp, win_rate, elim_prob, my_lost_avg, n).
fn compute_metrics(obs: &HashMap<(u16, u32), (f64, f64, f64)>, cfg: &ModeCfg) -> (f64, f64, f64, f64, usize) {
    if obs.is_empty() { return (0.0, 0.0, 1.0, 0.0, 0); }
    // Accumulate per-slot stats and combine with slot weights
    let mut slot_stat: HashMap<u16, (f64, f64, f64, f64, f64)> = HashMap::new(); // (w, wd, ed, md, elim)
    for (&(oi, _), &(wd, e, m)) in obs.iter() {
        let e0 = slot_stat.entry(oi).or_insert((0.0, 0.0, 0.0, 0.0, 0.0));
        e0.0 += 1.0; e0.1 += wd; e0.2 += e; e0.3 += m; e0.4 += if m >= cfg.home_hp { 1.0 } else { 0.0 };
    }
    // Slot weight: stay_w on slot 0, (1-stay_w) spread over non-zero slots that actually got samples
    let var_slots_present = slot_stat.keys().filter(|&&k| k != 0).count().max(1) as f64;
    let mut w_sum_w = 0.0;
    let (mut net_hp, mut wr, mut elim, mut md_avg) = (0.0, 0.0, 0.0, 0.0);
    for (slot, &(n, wd, ed, md, el)) in slot_stat.iter() {
        let sw = if cfg.stay_w >= 0.999 { if *slot == 0 { 1.0 } else { 0.0 } }
            else if *slot == 0 { cfg.stay_w }
            else { (1.0 - cfg.stay_w) / var_slots_present };
        if sw <= 0.0 { continue; }
        // shrink each slot toward neutral with 0.5 pseudo-game so tiny per-slot samples don't explode
        net_hp += sw * ((ed - md) / (n + 0.5));
        wr += sw * ((wd + 0.2) / (n + 1.0));
        elim += sw * (el / (n + 1.0));
        md_avg += sw * (md / n);
        w_sum_w += sw;
    }
    let n_tot = obs.len();
    if w_sum_w > 0.0 { (net_hp / w_sum_w, wr / w_sum_w, elim / w_sum_w, md_avg / w_sum_w, n_tot) }
    else { (0.0, 0.0, 1.0, 0.0, n_tot) }
}

fn score_for_mode(cfg: &ModeCfg, net_hp: f64, wr: f64, elim: f64, n: usize) -> f64 {
    let conf = n as f64 / (n as f64 + 4.0);
    let wpct = wr * 100.0;
    match cfg.mode.as_str() {
        // 胜率优先，同胜率比净血量（1 点净血量 ≈ 0.05% 胜率权重）
        "win" => wpct * (0.35 + 0.65 * conf) + 0.05 * net_hp * conf,
        // 生存优先：先最小化被淘汰概率，再少掉血（保血），再看净血量与胜率
        "survive" => -elim * 1000.0 + net_hp * 0.6 * conf - 0.0 * (1.0 - wr) + wpct * 0.6 * conf,
        // 血量收益优先（默认）：净血量收益 + 少量胜率加权防止净血量相同时选平局
        _ => net_hp * (0.45 + 0.55 * conf) + 0.08 * wpct * conf,
    }
}

fn score_metrics_full(cfg: &ModeCfg, obs: &HashMap<(u16, u32), (f64, f64, f64)>) -> (f64, (f64, f64, f64, f64, usize)) {
    let (hp_g, wr, el, md_avg, n) = compute_metrics(obs, cfg);
    let mut sc = score_for_mode(cfg, hp_g, wr, el, n);
    if cfg.mode == "survive" {
        // additional tiebreak toward taking less damage when elimination risk is equal
        sc -= md_avg * 1.5 * (n as f64 / (n as f64 + 3.0));
    }
    (sc, (hp_g, wr, el, md_avg, n))
}

fn metrics_json(m: &(f64, f64, f64, f64, usize)) -> serde_json::Value {
    serde_json::json!({
        "net_hp": (m.0 * 100.0).round() / 100.0,
        "win_draw_rate": ((m.1) * 1000.0).round() / 1000.0,
        "elim_prob": (m.2 * 1000.0).round() / 1000.0,
        "my_hp_lost_avg": (m.3 * 100.0).round() / 100.0,
        "n": m.4,
    })
}

fn resolve_mode(req: &serde_json::Value, spec: &Spec) -> String {
    let m = req["mode"].as_str().unwrap_or("hp").to_lowercase();
    match m.as_str() {
        "win" | "hp" | "survive" => m,
        "auto" => {
            if spec.home_hp <= 25.0 { "survive".into() } else { "hp".into() }
        }
        _ => "hp".into(),
    }
}

fn find_round(rules: &Rules, stage: u32, number: u32) -> Round {
    rules.rounds.iter().find(|r| r.stage == stage && r.number == number)
        .or_else(|| rules.rounds.iter().find(|r| r.stage == stage && r.matchmade))
        .unwrap_or(&rules.rounds[0]).clone()
}

fn run_search(eng: &Engine, req: &serde_json::Value, rules: &Arc<Rules>, ranges: &HashMap<String, f64>) -> serde_json::Value {
    let t0 = Instant::now();
    let spec = match spec_from_json(req, rules, ranges) {
        Ok(s) => s, Err(e) => return serde_json::json!({"ok": false, "error": e}),
    };
    let rnd = find_round(rules, spec.stage, spec.round_num);
    let mode = resolve_mode(req, &spec);
    let budget = req["seconds"].as_f64().unwrap_or(10.0).clamp(0.5, 600.0);
    let stay_w = req["stay_weight"].as_f64().unwrap_or(0.40).clamp(0.0, 1.0);
    let seed_nonce = req["seed"].as_u64().unwrap_or_else(|| (t0.elapsed().as_nanos() as u64) ^ (spec.home_hp.to_bits()));

    let n_slots = if budget < 4.0 { 8 } else { 14 }.min(if stay_w >= 0.999 { 1 } else { 14 });
    let away_boards = if stay_w >= 0.999 { vec![spec.away_base.clone()] }
        else { build_opp_variations(&spec, 444_000 + (seed_nonce % 100_000), n_slots) };
    let n_slots = away_boards.len();

    let cfg = ModeCfg { mode: mode.clone(), home_hp: spec.home_hp, stay_w, n_slots };

    // Reset pool state & start a fresh generation
    eng.pool.stop_search.store(false, Ordering::Relaxed);
    *eng.pool.away_boards.write().unwrap() = away_boards;
    *eng.pool.cur_spec.write().unwrap() = Some(spec.clone());
    *eng.pool.cur_rnd.write().unwrap() = Some(rnd);
    eng.pool.obs.lock().unwrap().clear();
    eng.pool.verif.lock().unwrap().clear();
    eng.pool.games_done.store(0, Ordering::Relaxed);
    eng.pool.seed_base.store(100_003 + (seed_nonce % 10_000_000), Ordering::Relaxed);
    let cur_gen = eng.bump_gen();

    let slot_for_seed = |si: u32| -> u16 {
        if stay_w >= 0.999 || n_slots <= 1 { return 0u16; }
        let bucket = (si % 100) as f64;
        if bucket < stay_w * 100.0 { 0u16 }
        else { (1 + (si.wrapping_mul(7919) >> 5) as usize % (n_slots - 1)) as u16 }
    };

    let mut rng = Rng(77_777 ^ seed_nonce.wrapping_mul(2654435761));
    let base_pos = default_pos(&spec);
    let mx_pos = mirror_x(&base_pos, spec.n_home);
    let mut obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();

    // Reserve final verification slice: 22% of budget, clamped to [0.8s, 6.0s], never leaving less than 0.3s for explore
    let verif_slice = (budget * 0.24).clamp(0.8, 6.0).min(budget * 0.40);
    let explore_end_s = (budget - verif_slice).max(budget * 0.45).max(0.2);

    let pop_target = ((eng.threads as f64 * budget * 1.2) as usize).clamp(16, 110);
    let mut initial_pop: Vec<Pos> = vec![base_pos, mx_pos];
    if let Some(wa) = req["warm_start_positions"].as_array() {
        for v in wa {
            if let Some(p) = pos_from_json(v, spec.n_home) {
                initial_pop.push(p);
            }
        }
    }
    let mut pseen: HashSet<Pos> = initial_pop.iter().copied().collect();
    {
        let mut uniq: Vec<Pos> = Vec::new();
        for p in initial_pop { if !uniq.contains(&p) { uniq.push(p); } }
        initial_pop = uniq;
    }
    while initial_pop.len() < pop_target {
        let p = prior_pos(&mut rng, &spec);
        if pseen.insert(p) { initial_pop.push(p); }
    }
    let mut s_base: u32 = 1;
    let mut init_jobs = Vec::new();
    let init_ns = if eng.threads <= 4 { 2u32 } else { 3u32 };
    for p in &initial_pop {
        for _ in 0..init_ns {
            let si = s_base; s_base += 1;
            init_jobs.push((cur_gen, *p, slot_for_seed(si), si, 0u8));
        }
    }
    eng.top_up(init_jobs, false, eng.threads * 8);

    let mut last_merge = Instant::now();
    // Exploration loop (non-blocking, bounded queue)
    loop {
        let el_s = t0.elapsed().as_secs_f64();
        if el_s >= explore_end_s { break; }
        if eng.pool.stop_search.load(Ordering::Relaxed) { break; }
        if last_merge.elapsed().as_millis() >= 60 {
            last_merge = Instant::now();
            let dm = eng.pool.obs.lock().unwrap();
            for (p, m) in dm.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); }
        }
        let max_pend = (eng.threads * 3).clamp(8, 48);
        let pending = eng.pool.queue.lock().unwrap().len();
        if pending < max_pend {
            let mut ranked: Vec<(f64, Pos)> = obs.iter().filter_map(|(p, m)| {
                if m.len() >= 2 { Some((score_metrics_full(&cfg, m).0, *p)) } else { None }
            }).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let elites: Vec<Pos> = ranked.iter().take(16).map(|x| x.1).collect();

            let mut fresh: Vec<Job> = Vec::new();
            let mut fseen = HashSet::new();
            // 1) Mutations of top elites (front priority)
            let n_mut = (max_pend / 2).max(4);
            for k in 0..n_mut {
                if elites.is_empty() { break; }
                let a = elites[k % elites.len().min(8)];
                let mp = mutate_home(&mut rng, &a, spec.n_home, &spec.carry_idx);
                if fseen.insert(mp) {
                    let si = s_base; s_base += 1;
                    fresh.push((cur_gen, mp, slot_for_seed(si), si, 0u8));
                }
            }
            // 2) Extra verification seeds on top elites (common random numbers across elites via shared si window)
            if !elites.is_empty() {
                let mut extra = Vec::new();
                for r in 0..2u32 {
                    let si = s_base; s_base += 1;
                    for &e in elites.iter().take(6) {
                        extra.push((cur_gen, e, slot_for_seed(si), si, 0u8));
                    }
                    let _ = r;
                }
                eng.top_up(extra, false, max_pend + eng.threads * 2);
            }
            // 3) Prior samples to back of queue (exploration diversity)
            let mut pri_jobs = Vec::new();
            for _ in 0..(max_pend / 3).max(4) {
                let p = prior_pos(&mut rng, &spec);
                let si = s_base; s_base += 1;
                pri_jobs.push((cur_gen, p, slot_for_seed(si), si, 0u8));
            }
            eng.top_up(fresh, true, max_pend);
            eng.top_up(pri_jobs, false, max_pend + 4);
        }
        std::thread::sleep(Duration::from_millis(12));
    }

    // Drain final exploration results produced before now
    {
        let dm = eng.pool.obs.lock().unwrap();
        for (p, m) in dm.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); }
    }
    let games_after_explore = eng.pool.games_done.load(Ordering::Relaxed);
    let explore_el = t0.elapsed().as_secs_f64().max(0.05);
    let gps = (games_after_explore as f64) / explore_el; // measured games/sec on this machine

    // Candidate pool for final verification: top-K by mode score + current placement + mirrored current
    let mut ranked: Vec<(f64, Pos)> = obs.iter().map(|(p, m)| (score_metrics_full(&cfg, m).0, *p)).collect();
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // Choose verification matrix size so it fits in verif_slice at measured throughput (assume 10% conservative)
    let rem_budget = (budget - t0.elapsed().as_secs_f64() - 0.12).max(0.25);
    let eff_games = (gps * rem_budget * 0.85) as usize;
    // Per candidate we want: n_s0 seeds vs opponent's current board + n_var seeds vs a spread of variation boards
    // Build candidate list from top 12 first, adapt size to budget
    let mut final_pool: Vec<Pos> = Vec::new();
    for (_, p) in &ranked {
        if !final_pool.contains(p) { final_pool.push(*p); }
        if final_pool.len() >= 10 { break; }
    }
    if !final_pool.contains(&base_pos) { final_pool.push(base_pos); }
    if n_slots > 1 && !final_pool.contains(&mx_pos) && final_pool.len() < 12 { final_pool.push(mx_pos); }

    // Available opponent slots for verification: slot 0 (stay) + a subset of variation slots
    let var_slots: Vec<u16> = if stay_w >= 0.999 || n_slots <= 1 { vec![] } else { (1..n_slots).map(|i| i as u16).collect() };
    let n_s0_desired: usize = if stay_w >= 0.999 { 10 } else { 6 };
    let n_sv_desired: usize = if var_slots.is_empty() { 0 } else { 2 }; // per variation slot, first 4 var slots

    // Adaptive scale-down loop so total games <= eff_games
    let mut use_var_n = if var_slots.is_empty() { 0 } else { var_slots.len().min(4) };
    let mut use_s0 = n_s0_desired;
    let mut use_sv = n_sv_desired;
    let mut k_cands = final_pool.len();
    let mut per_cand = |s0: usize, sv: usize, vn: usize| -> usize { s0 + sv * vn };
    loop {
        let tot = per_cand(use_s0, use_sv, use_var_n) * k_cands;
        if tot <= eff_games || (use_s0 == 1 && use_sv == 0) { break; }
        if use_sv > 0 && use_var_n > 1 { use_var_n -= 1; }
        else if use_s0 > 3 { use_s0 -= 1; }
        else if use_sv > 0 { use_sv -= 1; }
        else if k_cands > 2 { k_cands -= 1; final_pool.truncate(k_cands); }
        else { break; }
    }

    // Start verification generation (flushes explore queue immediately without waiting for queued items)
    let ver_gen = eng.bump_gen();
    eng.pool.verif.lock().unwrap().clear();
    let ver_start = Instant::now();
    let ver_deadline = Duration::from_secs_f64(rem_budget.max(0.2));

    // Build common-seed verification pairs (same (oi, si) set for every candidate!)
    let mut ver_pairs: Vec<(u16, u32)> = Vec::new();
    for r in 0..use_s0 { ver_pairs.push((0u16, 10_000_000 + r as u32)); }
    for (k, &vs) in var_slots.iter().take(use_var_n).enumerate() {
        for r in 0..use_sv {
            ver_pairs.push((vs, 10_100_000 + (k as u32) * 100 + r as u32));
        }
    }
    let mut ver_jobs: Vec<Job> = Vec::new();
    // Interleave candidates outer? Put all candidates x pair0 first (round-robin across pairs) so if time runs out every candidate has samples for same pairs!
    let mut ver_keys: HashSet<(Pos, u16, u32)> = HashSet::new();
    for &(oi, si) in &ver_pairs {
        for &p in final_pool.iter().take(k_cands) {
            ver_jobs.push((ver_gen, p, oi, si, 1u8));
            ver_keys.insert((p, oi, si));
        }
    }
    // Push in batches so queue doesn't explode; top_up keeps pending <= threads*3
    let mut jidx = 0;
    while jidx < ver_jobs.len() && ver_start.elapsed() < ver_deadline {
        if eng.pool.stop_search.load(Ordering::Relaxed) { break; }
        let batch: Vec<Job> = ver_jobs[jidx..(jidx + eng.threads * 2).min(ver_jobs.len())].to_vec();
        let np = eng.top_up(batch, false, eng.threads * 3);
        if np > 0 { jidx += np; }
        // Check completion of all keys
        let all_done = {
            let vm = eng.pool.verif.lock().unwrap();
            ver_keys.iter().all(|k| vm.contains_key(k))
        };
        if all_done { break; }
        std::thread::sleep(Duration::from_millis(8));
    }

    // Hard deadline: flip stop_search for 20ms so workers finish in-flight instantly? No — don't interrupt in-flight fights;
    // instead bump gen so in-flight results from this gen still get harvested ONLY up to t_deadline, then stop harvesting.
    let hard_deadline = t0 + Duration::from_secs_f64(budget - 0.05).max(t0.elapsed() + Duration::from_millis(10));
    let mut ver_obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();
    loop {
        {
            let vm = eng.pool.verif.lock().unwrap();
            for (&(p, oi, si), &v) in vm.iter() { ver_obs.entry(p).or_default().insert((oi, si), v); }
        }
        let all_got = final_pool.iter().take(k_cands).all(|p| ver_obs.get(p).map_or(false, |m| ver_pairs.iter().all(|(oi, si)| m.contains_key(&(*oi, *si)))));
        if all_got || Instant::now() >= hard_deadline { break; }
        std::thread::sleep(Duration::from_millis(8));
    }

    // Merge verification + exploration obs for robust scoring (verification seeds weighted naturally by count),
    // but compute reported predicted metrics on the common verification seeds only when available (>= 4 samples), else combined.
    let mut fin_scored: Vec<(f64, Pos, (f64, f64, f64, f64, usize), (f64, f64, f64, f64, usize))> = Vec::new();
    for p in final_pool.iter().take(k_cands) {
        let mut combined = obs.get(p).cloned().unwrap_or_default();
        if let Some(vm) = ver_obs.get(p) { combined.extend(vm.iter().map(|(&k, &v)| (k, v))); }
        let (sc, cm) = score_metrics_full(&cfg, &combined);
        let rm = {
            let vm = ver_obs.get(p).cloned().unwrap_or_default();
            if vm.len() >= 4 { compute_metrics(&vm, &cfg) } else { cm }
        };
        fin_scored.push((sc, *p, rm, cm));
    }
    // Also evaluate base_pos on combined even if it wasn't in verif subset
    let base_entry = fin_scored.iter().find(|x| x.1 == base_pos).map(|x| x.clone()).unwrap_or_else(|| {
        let mut combined = obs.get(&base_pos).cloned().unwrap_or_default();
        if let Some(vm) = ver_obs.get(&base_pos) { combined.extend(vm.iter().map(|(&k, &v)| (k, v))); }
        let (sc, cm) = score_metrics_full(&cfg, &combined);
        (sc, base_pos, cm, cm)
    });

    fin_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let best = &fin_scored[0];
    let improve = best.0 - base_entry.0;
    // Recommend moving only when best differs and improvement clears a small noise floor (except win mode where 0% plateau HP diff matters)
    let min_gain = if mode == "win" { 0.02 } else { 0.15 };
    let recommend_change = best.1 != base_pos && improve > min_gain && best.2.4 >= 1;

    let chosen_pos: Pos = if recommend_change { best.1 } else { base_pos };
    let chosen_metrics = if recommend_change { best.2 } else { base_entry.2 };

    let best_home: Vec<serde_json::Value> = (0..spec.n_home).map(|i| {
        let u = &spec.home_base[i];
        let (r, c) = rc_of(chosen_pos[i]);
        let items: Vec<&str> = u.3.iter().map(|n| n.as_str()).collect();
        serde_json::json!([u.0, u.1, r, c, items])
    }).collect();

    let alternatives: Vec<serde_json::Value> = fin_scored.iter().take(5).map(|x| serde_json::json!({
        "positions": pos_json(&x.1, spec.n_home),
        "score": (x.0 * 1000.0).round() / 1000.0,
        "predicted": metrics_json(&x.2),
        "is_current": x.1 == base_pos,
    })).collect();

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    eng.pool.stop_search.store(false, Ordering::Relaxed);
    let _ = eng.bump_gen(); // flush any remaining verification queue immediately

    serde_json::json!({
        "ok": true,
        "mode": mode,
        "seconds_requested": budget,
        "actual_ms": elapsed_ms.round(),
        "threads": eng.threads,
        "games_done": eng.pool.games_done.load(Ordering::Relaxed),
        "games_explore": games_after_explore,
        "games_per_sec": (gps * 10.0).round() / 10.0,
        "archive_size": obs.len(),
        "early_stop": false,
        "stay_weight": stay_w,
        "recommend_change": recommend_change,
        "improve_score": (improve * 100.0).round() / 100.0,
        "positions": pos_json(&chosen_pos, spec.n_home),
        "current_pos": pos_json(&base_pos, spec.n_home),
        "best_home": best_home,
        "predicted": metrics_json(&chosen_metrics),
        "best_candidate_predicted": metrics_json(&best.2),
        "current_baseline": metrics_json(&base_entry.2),
        "alternatives": alternatives,
        "base_damage": spec.base_damage,
        "carry_idx": spec.carry_idx,
        "tank_idx": spec.tank_idx,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: gwen_solve serve <data_dir> [threads] | once <data_dir> <req.json> <out.json> [threads]");
        std::process::exit(2);
    }
    let mode = args[1].as_str();
    let mut data_dir = std::path::PathBuf::from(&args[2]);
    if !data_dir.join("rules_set19.json").exists() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let cand = dir.join(&data_dir);
                if cand.join("rules_set19.json").exists() { data_dir = cand; }
                else {
                    let cand2 = dir.join("data");
                    if cand2.join("rules_set19.json").exists() { data_dir = cand2; }
                }
            }
        }
    }
    let abs_data = std::fs::canonicalize(&data_dir).unwrap_or_else(|_| data_dir.clone());
    std::env::set_var("TFT_DATA", &abs_data);
    std::env::set_var("TFT_ROOT", &abs_data);

    let threads: usize = match mode {
        "serve" => args.get(3).and_then(|s| s.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)),
        "once" => args.get(5).and_then(|s| s.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)),
        _ => std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
    }.clamp(1, 128);

    let rules = Arc::new(Rules::load_default());
    let shop = Arc::new(ShopData::load_default());
    let ranges = load_ranges(&abs_data);

    // Warm up on main thread BEFORE workers enable local dynamic names (initializes global ImageData + static n! caches)
    {
        let _img = Image::load_default();
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), shop.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        ef.early_rule = None;
        ef.max_seconds = None;
        ef.first_update_in_start_frame = true;
        // Pick two real champion ids from rules/units via ranges keys or fixed known baseline fallback
        let mut names: Vec<String> = ranges.keys().filter(|k| k.ends_with("19") && !k.contains("Skin") && !k.contains("Chibi")).cloned().collect();
        names.sort();
        if names.len() >= 2 {
            let wu: Vec<Unit> = vec![
                (names[0].clone(), 2, (2, 3), vec![]),
                (names[1].clone(), 2, (2, 3), vec![]),
            ];
            let au: Vec<Unit> = vec![
                (names[2.min(names.len()-1)].clone(), 2, (1, 3), vec![]),
                (names[0].clone(), 2, (0, 3), vec![]),
            ];
            ef.overrides = HashMap::from([
                (0usize, BoardOverride { units: wu, augments: vec![], level: Some(4), gold: Some(30.0) }),
                (1usize, BoardOverride { units: au, augments: vec![], level: Some(4), gold: Some(30.0) }),
            ]);
            let rnd = find_round(&rules, 4, 2);
            let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
        }
    }

    let eng = Arc::new(Engine::new(threads, &rules, &shop));
    // Pre-warm worker threads with tiny synthetic specs so first user request starts hot
    {
        let wr = serde_json::json!({
            "home": [["DA_Teemo19", 2, 2, 2, []]],
            "away": [["DA_Teemo19", 2, 2, 3, []]],
            "home_level": 3, "away_level": 3, "seconds": 0.01
        });
        // Push warm dummy jobs and give workers ~4s to finish warming (outside any user budget)
        let mut wspec = spec_from_json(&wr, &rules, &ranges).unwrap();
        wspec.stage = 2; wspec.base_damage = 2.0;
        let wrnd = find_round(&rules, 2, 2);
        *eng.pool.cur_spec.write().unwrap() = Some(wspec);
        *eng.pool.cur_rnd.write().unwrap() = Some(wrnd);
        *eng.pool.away_boards.write().unwrap() = vec![vec![("DA_Teemo19".into(), 2, (2, 3), vec![])]];
        eng.pool.obs.lock().unwrap().clear();
        let mut wjobs = Vec::new();
        for t in 0..threads * 2 { wjobs.push((eng.pool.gen.load(Ordering::Relaxed), [9u8; MAXU], (t % 1) as u16, 50_000 + t as u32, 0u8)); }
        eng.top_up(wjobs, false, threads * 4);
        std::thread::sleep(Duration::from_millis(2500));
        eng.bump_gen();
        eng.pool.obs.lock().unwrap().clear();
        eng.pool.games_done.store(0, Ordering::Relaxed);
    }

    match mode {
        "once" => {
            let req_txt = std::fs::read_to_string(&args[3]).unwrap();
            let req: serde_json::Value = serde_json::from_str(req_txt.trim_start_matches('\u{feff}')).unwrap();
            let mut out = run_search(&eng, &req, &rules, &ranges);
            if let Some(id) = req.get("id") { out["id"] = id.clone(); }
            std::fs::write(&args[4], serde_json::to_string(&out).unwrap()).unwrap();
            std::process::exit(0);
        }
        "serve" => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim_start_matches('\u{feff}').trim();
                if trimmed.is_empty() { continue; }
                let parsed: Result<serde_json::Value, _> = serde_json::from_str(trimmed);
                let Ok(req) = parsed else {
                    let mut so = stdout.lock();
                    let _ = writeln!(so, "{}", serde_json::json!({"ok": false, "error": "invalid json"}));
                    let _ = so.flush();
                    continue;
                };
                if req["cmd"].as_str() == Some("ping") || req["cmd"].as_str() == Some("health") {
                    let mut so = stdout.lock();
                    let mut resp = serde_json::json!({"ok": true, "pong": true, "threads": threads, "service": "gwen_solve"});
                    if let Some(id) = req.get("id") { resp["id"] = id.clone(); }
                    let _ = writeln!(so, "{}", serde_json::to_string(&resp).unwrap());
                    let _ = so.flush();
                    continue;
                }
                if req["cmd"].as_str() == Some("quit") {
                    std::process::exit(0);
                }
                let mut out = run_search(&eng, &req, &rules, &ranges);
                if let Some(id) = req.get("id") { out["id"] = id.clone(); }
                let mut so = stdout.lock();
                let _ = writeln!(so, "{}", serde_json::to_string(&out).unwrap());
                let _ = so.flush();
            }
            std::process::exit(0);
        }
        "evalpos" => {
            // gwen_solve evalpos <data_dir> <req_with_positions.json> <out.json> [threads]
            let req_txt = std::fs::read_to_string(&args[3]).unwrap();
            let req: serde_json::Value = serde_json::from_str(req_txt.trim_start_matches('\u{feff}')).unwrap();
            let spec = spec_from_json(&req, &rules, &ranges).unwrap();
            let rnd = find_round(&rules, spec.stage, spec.round_num);
            let positions: Vec<Pos> = req["positions_list"].as_array().into_iter().flatten().filter_map(|v| pos_from_json(v, spec.n_home)).collect();
            let n_seeds: u64 = req["n_seeds"].as_u64().unwrap_or(16);
            let stay_w: f64 = req["stay_weight"].as_f64().unwrap_or(0.5);
            let away_boards = build_opp_variations(&spec, 999_001, 8);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let total = positions.len() * n_seeds as usize;
            let out_arr: Vec<Mutex<Vec<(usize, f64, f64, f64)>>> = (0..total).map(|_| Mutex::new(Vec::new())).collect();
            // simple indexed output via AtomicUsize + Mutex Vec of slots
            let results: Arc<Vec<Mutex<Option<(f64, f64, f64)>>>> = Arc::new((0..total).map(|_| Mutex::new(None)).collect());
            let _ = out_arr;
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    let spec = spec.clone(); let rules = rules.clone(); let shop = shop.clone(); let rnd = rnd.clone();
                    let positions = positions.clone(); let away_boards = away_boards.clone(); let results = results.clone();
                    let next_ref = &next;
                    scope.spawn(move || {
                        let mut w = Worker::new(&rules, &shop, &rnd);
                        for _ in 0..total {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= total { break; }
                            let pi = idx / n_seeds as usize; let si = (idx % n_seeds as usize) as u64;
                            let oi = if stay_w >= 0.999 || away_boards.len() <= 1 { 0 } else {
                                if ((si % 100) as f64) < stay_w * 100.0 { 0 } else { 1 + (si as usize * 31 % (away_boards.len() - 1)) }
                            };
                            let r = w.fight_one(&spec, &positions[pi], &away_boards[oi], 500_000 + si * 7919);
                            *results[idx].lock().unwrap() = Some(r);
                        }
                    });
                }
            });
            let mut arr = Vec::new();
            for pi in 0..positions.len() {
                let mut m: HashMap<(u16, u32), (f64, f64, f64)> = HashMap::new();
                for si in 0..n_seeds as usize {
                    if let Some(r) = *results[pi * n_seeds as usize + si].lock().unwrap() {
                        m.insert((pi as u16, si as u32), r);
                    }
                }
                let cfg = ModeCfg { mode: resolve_mode(&req, &spec), home_hp: spec.home_hp, stay_w: 1.0, n_slots: 1 };
                // aggregate directly over all samples
                let mut hp = 0.0f64; let mut wr = 0.0f64; let mut el = 0.0f64; let mut n = 0.0f64;
                for v in m.values() { let (wd, e, l) = *v; hp += e - l; wr += wd; el += if l >= spec.home_hp { 1.0 } else { 0.0 }; n += 1.0; }
                let _ = cfg;
                arr.push(serde_json::json!({"index": pi, "win_draw_rate": ((wr/n.max(1.0))*1000.0).round()/1000.0, "net_hp": ((hp/n.max(1.0))*100.0).round()/100.0, "elim_prob": ((el/n.max(1.0))*1000.0).round()/1000.0, "n": n}));
            }
            std::fs::write(&args[4], serde_json::to_string(&serde_json::json!({"ok": true, "results": arr})).unwrap()).unwrap();
            std::process::exit(0);
        }
        _ => { eprintln!("unknown mode {}", mode); std::process::exit(2); }
    }
}
