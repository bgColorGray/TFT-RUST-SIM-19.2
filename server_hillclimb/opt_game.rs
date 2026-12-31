//! opt_game.rs — 效果优先 + 双边博弈的站位搜索器（使用 EngineFight::fight_full + BoardOverride）。
//! 独立于 hillclimb_server.rs 的精简实现：
//!   - 持久热机 worker 池（启动时在计时前完成每个线程的脚本/分配器/Name 预热），纯异步 work-stealing；
//!   - 模板先验（主 C 侧翼/边角、前排主坦、阵型模板）+ 精英坐标邻域 + 交叉/变异；
//!   - 支持单边训练（fixed opponent）与双边博弈训练（对手变体集合 + mean / softmin / cvar25 适应度）；
//!   - 自适应验证：固定棋盘独立新种子 + 未见过对手变体的泛化胜率 + 对手反爬（best-response exploitability）测试。

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EarlyStopRule, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use tft_match::Name;

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; 8]; // cell 0..27

fn rc_of(c: u8) -> (i32, i32) { ((c / 7) as i32, (c % 7) as i32) }
fn pack_pos(p: &Pos) -> u64 { u64::from_le_bytes(*p) }
fn unpack_pos(v: u64) -> Pos { v.to_le_bytes() }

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
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                for x in a..=b { out.push(x); }
            }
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
    n_home: usize,
}

fn parse_board(v: &serde_json::Value) -> Vec<Unit> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect(),
    )).collect()
}

fn load_spec(path: &str) -> (Spec, Round) {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    let hl = v["home_level"].as_i64().unwrap_or(8);
    let al = v["away_level"].as_i64().unwrap_or(9);
    let n = home.len().min(8);
    let carry_idx: Vec<usize> = v["carry_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect())
        .unwrap_or_else(|| vec![0usize, 1]);
    let rules = Rules::load_default();
    let rnd = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    (Spec { home_base: home, away_base: away, home_level: hl, away_level: al, carry_idx, n_home: n }, rnd)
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
    let mut out = *p;
    let mut seen = HashSet::new();
    for i in 0..n {
        if seen.contains(&out[i]) || out[i] >= 28 {
            for c in 0..28u8 { if !seen.contains(&c) { out[i] = c; break; } }
        }
        seen.insert(out[i]);
    }
    out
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
        let ef = EngineFight::new(image.clone());
        Worker { _image: image, m, ef, rnd: rnd.clone() }
    }

    fn eval_matchup(&mut self, spec: &Spec, home_pos: &Pos, away_units: &[Unit], seed: u64, rule: Option<EarlyStopRule>) -> (f64, f64, f64) {
        // returns (wd, adv, margin)
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(home_pos[i]); }
        let ov = HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
            (1usize, BoardOverride { units: away_units.to_vec(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
        ]);
        self.ef.overrides = ov;
        self.ef.early_rule = rule;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &[], &[], &[], &[]);
        let wd = match r.home_won { Some(true) => 1.0, Some(false) => 0.0, None => 0.5 };
        let (hpf0, hpf1, a0, a1) = self.ef.final_state;
        let margin = (a0 - a1) as f64 / 10.0;
        let adv = (a0 - a1) as f64 * 0.5 + (hpf0 - hpf1) * 2.0;
        (wd, adv, margin)
    }
}

// ---------------- Async Pool keyed by (our_pos, opp_idx, seed_idx) ----------------

struct Task {
    home_pos: Pos,
    opp_idx: u16,
    seed_idx: u32, // index into seed table, or hashed directly
    key_id: u64,   // unique task id to correlate
}

struct PoolRes {
    key_id: u64,
    home_pos: Pos,
    opp_idx: u16,
    seed_idx: u32,
    wd: f64,
    adv: f64,
}

struct Pool {
    queue: Mutex<VecDeque<Task>>,
    cv: Condvar,
    out: Mutex<Vec<PoolRes>>,
    ready: AtomicUsize,
    stop: AtomicBool,
    done: AtomicU64,
    away_boards: Vec<Vec<Unit>>,
    seed_base: u64,
    rule: Option<EarlyStopRule>,
}

fn spawn_pool<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>, threads: usize, cpus: &[usize],
    spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round,
    away_boards: Vec<Vec<Unit>>, rule: Option<EarlyStopRule>, seed_base: u64,
) -> Arc<Pool> {
    let pool = Arc::new(Pool {
        queue: Mutex::new(VecDeque::new()), cv: Condvar::new(), out: Mutex::new(Vec::new()),
        ready: AtomicUsize::new(0), stop: AtomicBool::new(false), done: AtomicU64::new(0),
        away_boards, seed_base, rule,
    });
    for tid in 0..threads {
        let pool = pool.clone(); let spec = spec.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let cpus_v = cpus.to_vec();
        scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            // warm up VM caches for this thread (untimed)
            for wu in 0..2 {
                let mut hp = default_pos(&spec);
                hp[1] = (wu * 9) % 28; hp[2] = (wu * 9 + 4) % 28;
                let _ = w.eval_matchup(&spec, &hp, &pool.away_boards[0], 999 + tid as u64 * 7 + wu as u64, pool.rule);
            }
            pool.ready.fetch_add(1, Ordering::SeqCst);
            loop {
                let t = {
                    let mut q = pool.queue.lock().unwrap();
                    while q.is_empty() {
                        if pool.stop.load(Ordering::Relaxed) { return; }
                        let (g, _) = pool.cv.wait_timeout(q, Duration::from_millis(3)).unwrap();
                        q = g;
                    }
                    if pool.stop.load(Ordering::Relaxed) { return; }
                    q.pop_front().unwrap()
                };
                let ab = &pool.away_boards[(t.opp_idx as usize) % pool.away_boards.len()];
                let seed = pool.seed_base.wrapping_add((t.seed_idx as u64).wrapping_mul(7919));
                let (wd, adv, _m) = w.eval_matchup(&spec, &t.home_pos, ab, seed, pool.rule);
                pool.out.lock().unwrap().push(PoolRes { key_id: t.key_id, home_pos: t.home_pos, opp_idx: t.opp_idx, seed_idx: t.seed_idx, wd, adv });
                pool.done.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    pool
}

fn stop_pool(p: &Arc<Pool>) {
    p.stop.store(true, Ordering::Relaxed);
    p.cv.notify_all();
}

fn safe5_rule() -> EarlyStopRule {
    EarlyStopRule { min_sec: 6.0, loss_alive_diff: 5, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }
}

// ---------------- Priors & Mutations (effect-focused, opponent-agnostic domain priors) ----------------

fn mutate_general(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    let mut p = *pos;
    let mode = rng.f64();
    if mode < 0.25 {
        let i = if rng.f64() < 0.55 { carry_idx[rng.gen(carry_idx.len())] } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if mode < 0.52 {
        let i = rng.gen(n); let j = rng.gen(n); p.swap(i, j);
    } else if mode < 0.78 {
        for _ in 0..2 { let i = rng.gen(n); p[i] = rng.gen(28) as u8; }
    } else if mode < 0.92 {
        // adjacent move of a carry
        let i = *carry_idx.get(rng.gen(carry_idx.len())).unwrap_or(&0);
        let (r, c) = rc_of(p[i]);
        let nr = (r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8;
        let nc = (c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8;
        p[i] = nr * 7 + nc;
    } else {
        p = mirror_x(pos, n);
        for _ in 0..2 { let i = rng.gen(n); p[i] = rng.gen(28) as u8; }
    }
    unique_pos(&p, n)
}

fn crossover(rng: &mut Rng, a: &Pos, b: &Pos, n: usize) -> Pos {
    let mut out = [0u8; 8];
    let mut used = HashSet::new();
    for i in 0..n {
        let cand = if rng.f64() < 0.5 { a[i] } else { b[i] };
        if !used.contains(&cand) { out[i] = cand; used.insert(cand); }
    }
    for i in 0..n {
        if !used.contains(&out[i]) {
            loop { let c = rng.gen(28) as u8; if !used.contains(&c) { out[i] = c; used.insert(c); break; } }
        }
    }
    unique_pos(&out, n)
}

/// Structured "tactical prior" templates:
/// - melee carries (carry_idx) placed on flank hexes (edges c in {0,1,5,6} or front-flank (3,c)) where they dodge clumped fire / flank backline
/// - tank (index 0 usually) on front row (row 3) center or opposite flank
/// - remaining units spread in rows 1/2 (sub-carry on opposite flank to main carry to split enemy fire)
fn prior_template_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    let mut used = [false; 28];
    let mut pos = [0u8; 8];
    let flank_side: i32 = if rng.f64() < 0.5 { 0 } else { 6 };
    let main_carry_cells = [(3,0),(3,6),(0,0),(0,6),(1,0),(1,6),(2,0),(2,6),(1,1),(1,5),(2,1),(2,5),(0,1),(0,5)];
    let other_carry_cells = [(1,6),(1,0),(0,5),(0,1),(2,5),(2,1),(1,4),(1,2),(3,5),(3,1)];
    let tank_cells = [(3,3),(3,2),(3,4),(2,3),(2,2),(2,4),(3,1),(3,5)];
    let support_cells = [(1,3),(1,2),(1,4),(2,2),(2,4),(0,2),(0,4),(1,1),(1,5),(2,3),(0,3),(3,2),(3,4)];

    for i in 0..n {
        let is_carry = spec.carry_idx.contains(&i);
        let primary = i == *spec.carry_idx.first().unwrap_or(&0);
        let pool: &[(&i32, &i32); 0] = &[];
        let _ = pool;
        let candidates: Vec<(i32, i32)> = if is_carry {
            if primary {
                // prefer main carry on flank_side side, with some variety
                main_carry_cells.iter().filter(|(_, c)| (*c - flank_side).abs() <= 2).copied().collect()
            } else {
                other_carry_cells.iter().filter(|(_, c)| (*c - flank_side).abs() > 1).copied().chain(other_carry_cells.iter().copied()).collect()
            }
        } else if i == 0 || rng.f64() < 0.4 {
            tank_cells.to_vec()
        } else {
            support_cells.to_vec()
        };
        // shuffle candidates & take first unused (fallback any unused)
        let mut cands = candidates.clone();
        for k in (1..cands.len()).rev() { let j = rng.gen(k + 1); cands.swap(k, j); }
        let mut placed = false;
        for (r, c) in cands {
            let cell = (r * 7 + c) as usize;
            if cell < 28 && !used[cell] { used[cell] = true; pos[i] = cell as u8; placed = true; break; }
        }
        if !placed {
            for cell in 0..28usize {
                if !used[cell] { used[cell] = true; pos[i] = cell as u8; break; }
            }
        }
    }
    pos
}

// ---------------- Opponent Variation Ensemble (for bilateral game) ----------------

fn build_opp_ensemble(spec: &Spec, seed: u64, count: usize, with_items: bool) -> Vec<Vec<Unit>> {
    let away = &spec.away_base;
    let mut out: Vec<Vec<Unit>> = Vec::new();
    out.push(away.clone()); // baseline opponent board (index 0)
    // mirror_x
    out.push(away.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect());

    let mut carry_i = 0usize; let mut best_sc = -1;
    for (i, u) in away.iter().enumerate() {
        let mut sc = u.3.len() as i32 * 10;
        for kw in ["Jhin", "Jinx", "Vayne", "Ahri", "Yasuo", "Yone", "Kayle", "Viego", "Aphelios"] {
            if u.0.contains(kw) { sc += 100; }
        }
        if sc > best_sc { best_sc = sc; carry_i = i; }
    }

    let mut rng = Rng(seed);
    let mut seen: Vec<Vec<(i32, i32)>> = out.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let mut tries = 0;
    while out.len() < count && tries < 400 {
        tries += 1;
        let mut ab = away.clone();
        match tries % 5 {
            1 => {
                // move carry to far/near corner (0,0) / (0,6) / (1,1) / (1,5)
                let targets = [(0, 0), (0, 6), (1, 1), (1, 5), (0, 2), (0, 4)];
                let &(tr, tc) = &targets[rng.gen(targets.len())];
                let old = ab[carry_i].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (tr, tc)) { ab[oi].2 = old; }
                ab[carry_i].2 = (tr, tc);
            }
            2 => {
                // tank 0 shifts to opposite edge or center (bait / bodyblock)
                let tc = [0, 1, 3, 5, 6][rng.gen(5)];
                let old = ab[0].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (3, tc)) { ab[oi].2 = old; }
                ab[0].2 = (3, tc);
            }
            3 => {
                // front-line swaps (two units in rows 2-3 swap)
                let fl: Vec<usize> = (0..away.len()).filter(|&i| away[i].2.0 >= 2).collect();
                if fl.len() >= 2 {
                    let a = fl[rng.gen(fl.len())]; let mut b = fl[rng.gen(fl.len())];
                    if a == b { b = fl[(fl.iter().position(|&x| x == a).unwrap() + 1) % fl.len()]; }
                    let t = ab[a].2; ab[a].2 = ab[b].2; ab[b].2 = t;
                }
            }
            4 => {
                // carry moves laterally by 1-2 columns (backline protection shift)
                let nr = ab[carry_i].2.0.clamp(0, 1);
                let nc = (ab[carry_i].2.1 as i32 + [2, -2, 1, -1][rng.gen(4)]).clamp(0, 6);
                let old = ab[carry_i].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (nr, nc)) { ab[oi].2 = old; }
                ab[carry_i].2 = (nr, nc);
            }
            _ => {
                if with_items {
                    // last-second item change on carry: Last Whisper / Giant Slayer / Bramble on tank
                    let items_c = ["DA_GiantSlayer", "DA_LastWhisper", "DA_InfinityEdge", "DA_JeweledGauntlet", "DA_HandOfJustice"];
                    let it = Name::new(items_c[rng.gen(items_c.len())]);
                    if !ab[carry_i].3.is_empty() { ab[carry_i].3[0] = it; }
                    let tank_it = Name::new("DA_BrambleVest");
                    if !ab[0].3.is_empty() { ab[0].3[1] = tank_it; }
                } else {
                    // global 2-swap anywhere
                    let a = rng.gen(away.len()); let b = rng.gen(away.len());
                    let t = ab[a].2; ab[a].2 = ab[b].2; ab[b].2 = t;
                }
            }
        }
        let sig: Vec<(i32, i32)> = ab.iter().map(|u| u.2).collect();
        let sig2: Vec<(String, Vec<Name>)> = ab.iter().map(|u| (u.0.clone(), u.3.clone())).collect();
        let dup_pos = seen.contains(&sig);
        if !dup_pos || with_items {
            seen.push(sig);
            let _ = sig2;
            out.push(ab);
        }
    }
    out
}

// ---------------- Adaptive Candidate-Seed Evaluation Engine ----------------

#[derive(Default, Clone)]
struct CandRecord {
    // map (opp_idx, seed_idx) -> wd
    results: HashMap<(u16, u32), (f64, f64)>,
}

struct FitnessConfig {
    mode: String, // "mean", "softmin", "cvar25", "fixed"
    min_obs: usize,
}

fn cand_fitness(rec: &CandRecord, n_opp: usize, fcfg: &FitnessConfig, global_seed_ids: &[u32]) -> (f64, f64, usize) {
    // Evaluate candidate restricted to seeds that it has (optionally restricted to global_seed_ids if non-empty)
    if n_opp <= 1 {
        let mut w = 0.0; let mut a = 0.0; let mut n = 0;
        for (&(_, si), &(wd, adv)) in rec.results.iter() {
            if global_seed_ids.is_empty() || global_seed_ids.contains(&si) {
                w += wd; a += adv; n += 1;
            }
        }
        if n == 0 { return (0.0, 0.0, 0); }
        let wr = w / n as f64;
        // Shrinkage: adjust by sample confidence so 2/2 doesn't blindly beat 8/10
        let conf = (n as f64 / (n as f64 + 4.0)).sqrt();
        let fit = wr * (0.55 + 0.45 * conf) + 0.012 * (a / n as f64);
        (fit, wr, n)
    } else {
        let mut per_o: Vec<(f64, usize, f64)> = Vec::new();
        for oi in 0..n_opp as u16 {
            let mut w = 0.0; let mut a = 0.0; let mut n = 0;
            for (&(po, si), &(wd, adv)) in rec.results.iter() {
                if po == oi && (global_seed_ids.is_empty() || global_seed_ids.contains(&si)) {
                    w += wd; a += adv; n += 1;
                }
            }
            if n > 0 { per_o.push((w / n as f64, n, a / n as f64)); }
        }
        if per_o.is_empty() { return (0.0, 0.0, 0); }
        let mut wrs: Vec<f64> = per_o.iter().map(|x| x.0).collect();
        let mean_wr: f64 = wrs.iter().sum::<f64>() / wrs.len() as f64;
        let min_wr = wrs.iter().cloned().fold(1.0f64, f64::min);
        let fit = match fcfg.mode.as_str() {
            "mean" => mean_wr,
            "minmix" => 0.5 * mean_wr + 0.5 * min_wr,
            "cvar25" => {
                wrs.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let k = (wrs.len() / 4).max(1);
                let cvar: f64 = wrs[..k].iter().sum::<f64>() / k as f64;
                0.6 * mean_wr + 0.4 * cvar
            }
            _ => 0.6 * mean_wr + 0.4 * min_wr, // softmin-like blend
        };
        // tiny tiebreak on damage margin
        let adv_mean: f64 = per_o.iter().map(|x| x.2).sum::<f64>() / per_o.len() as f64;
        (fit + 0.004 * adv_mean, mean_wr, per_o.len())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let spec_path = args[2].as_str();
    let (spec, rnd) = load_spec(spec_path);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());

    // Preload shared globals BEFORE workers enable local dynamic names
    { let _img = Image::load_default(); }
    {
        // run 1 fight on main thread without local dynamic to init n! OnceLocks
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = (spec.home_base[i].2); }
        ef.overrides = HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
            (1usize, BoardOverride { units: spec.away_base.clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
        ]);
        let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
    }

    match mode {
        "export_cands" => {
            // export_cands <spec> <positions.json out> — pass-through wrapper? Better: run search with an env var EXPORT_TOP_JSON set
            let out_cands = args[3].clone();
            let mut sargs: Vec<String> = args[4..].to_vec();
            // ensure skip_val=1
            if sargs.len() < 7 { panic!("need full search args"); }
            sargs[7] = "1".into();
            std::env::set_var("EXPORT_TOP_JSON", &out_cands);
            run_search_cli(&spec, &rules, &data, &rnd, &sargs);
        }
        "search" => run_search_cli(&spec, &rules, &data, &rnd, &args[3..]),
        "evalpos" => run_evalpos_cli(&spec, &rules, &data, &rnd, &args[3..]),
        _ => panic!("unknown mode {mode}"),
    }
}

fn run_search_cli(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // search <algo> <budget_sec> <threads> <trial> <out.json> <opp_train_mode> <agg_mode> [skip_val] [val_seeds] [rule]
    // algo: "beam" (our strong algorithm), "random" (random baseline with same budget)
    // opp_train_mode: "fixed" (opponent fixed at spec.away_base) | "pos" (ensemble of 6 opponent position variants) | "pos_item" (8 variants pos+items)
    // agg_mode: "mean" | "softmin" | "cvar25" (for ensemble training)
    let algo = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args[3].parse().unwrap();
    let out_path = args[4].as_str();
    let opp_train_mode = args[5].as_str();
    let agg_mode = args[6].as_str();
    let skip_val = args.get(7).map_or(false, |s| s == "1");
    let val_seeds: usize = args.get(8).and_then(|s| s.parse().ok()).unwrap_or(200);
    let use_rule = args.get(9).map(|s| s.as_str()).unwrap_or("safe5");

    let cpus: Vec<usize> = {
        if let Ok(spec_c) = std::env::var("HC_CPUS") {
            parse_cpus(&spec_c)
        } else {
            // round-robin over 12 CCDs
            let mut phys = Vec::new();
            for r in 0..8 { for ccd in 0..12 { phys.push(ccd * 16 + r * 2); } }
            let sibs: Vec<usize> = phys.iter().map(|x| x + 1).collect();
            let mut all = phys.clone(); all.extend(sibs);
            all.into_iter().take(threads).collect()
        }
    };

    let is_game = opp_train_mode != "fixed" && opp_train_mode != "none";
    let is_hyb = opp_train_mode.starts_with("hyb");
    let w_orig: f64 = if opp_train_mode == "hyb70" { 0.7 } else if opp_train_mode == "hyb50" { 0.5 } else if is_hyb { 0.6 } else { 0.0 };
    let n_opp_search = if is_game { if opp_train_mode == "pos_item" { 8 } else { 6 } } else { 1 };
    let mut train_opps = build_opp_ensemble(spec, 4444 + trial * 101, n_opp_search.max(2), opp_train_mode == "pos_item");
    train_opps.truncate(n_opp_search.max(1));
    if !is_game { train_opps = vec![spec.away_base.clone()]; }

    let rule = if use_rule == "none" { None } else { Some(safe5_rule()) };
    let fcfg = FitnessConfig { mode: agg_mode.to_string(), min_obs: 1 };

    // Top candidates returned for external validation & exploitability tests
    let mut best_pos_list: Vec<Pos> = Vec::new();
    let mut search_wall_ms: f64 = 0.0;
    let mut search_fights: u64 = 0;
    let mut archive_size: usize = 0;
    let mut history: Vec<serde_json::Value> = Vec::new();
    let mut inproc_val: serde_json::Value = serde_json::Value::Null;

    std::thread::scope(|s| {
        let pool = spawn_pool(s, threads, &cpus, spec, rules, data, rnd, train_opps.clone(), rule, 100_003);
        while pool.ready.load(Ordering::SeqCst) < threads { std::thread::sleep(Duration::from_millis(3)); }
        std::thread::sleep(Duration::from_millis(20));

        let t0 = Instant::now();
        let limit_ms = budget_sec * 1000.0;
        let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;

        let mut archive: HashMap<Pos, CandRecord> = HashMap::new();
        let mut key_to_pos: HashMap<u64, (Pos, u16, u32)> = HashMap::new();
        let mut dispatched: HashSet<(Pos, u16, u32)> = HashSet::new();
        let mut next_key_id: u64 = 1;
        let mut next_seed_idx: u32 = 0;
        let mut alloc_seed = || { let s = next_seed_idx; next_seed_idx += 1; s };

        // Drain results from pool.out into archive
        let mut drain = |archive: &mut HashMap<Pos, CandRecord>| {
            let mut o = pool.out.lock().unwrap();
            for r in o.drain(..) {
                archive.entry(r.home_pos).or_default().results.insert((r.opp_idx, r.seed_idx), (r.wd, r.adv));
                key_to_pos.remove(&r.key_id);
            }
        };

        // Seed pool: shared seed sets so comparisons are paired!
        // Common coarse pool C0 (indices 0..64 reserved for stage-1 screening) and verification pool C1 (64..256)
        // Use actual fresh seeds for each candidate? NO: shared seeds are critical for paired comparisons and cutting variance.
        // To avoid overfitting to C0, re-verify winners on rotating fresh common pools.

        let push_pairs = |shared: &Arc<Pool>, pos: &Pos, pairs: &[(u16, u32)],
                          archive: &mut HashMap<Pos, CandRecord>, dispatched: &mut HashSet<(Pos, u16, u32)>,
                          next_key_id: &mut u64, to_front: bool, max_keep_q: usize| -> usize {
            let mut pushed_items = Vec::new();
            for &(oi, si) in pairs {
                let has = archive.get(pos).map_or(false, |r| r.results.contains_key(&(oi, si)));
                if has || dispatched.contains(&(*pos, oi, si)) { continue; }
                let kid = *next_key_id; *next_key_id += 1;
                dispatched.insert((*pos, oi, si));
                pushed_items.push(Task { home_pos: *pos, opp_idx: oi, seed_idx: si, key_id: kid });
            }
            if pushed_items.is_empty() { return 0; }
            let cnt = pushed_items.len();
            let mut q = shared.queue.lock().unwrap();
            // Avoid unbounded queue: if queue already > max_keep_q, still accept small top-priority batches
            if to_front {
                for it in pushed_items.into_iter().rev() { q.push_front(it); }
            } else {
                for it in pushed_items { if q.len() < max_keep_q { q.push_back(it); } }
            }
            drop(q);
            shared.cv.notify_all();
            cnt
        };
        let fitness_sel = |rec: &CandRecord| -> (f64, f64, usize) {
            if is_hyb { cand_fitness_hyb(rec, w_orig, agg_mode) } else { cand_fitness_game(rec, agg_mode, is_game) }
        };
        let mut rng = Rng(20261231 + trial.wrapping_mul(7919));
        let n = spec.n_home;
        let base_pos = default_pos(spec);
        let mx_pos = mirror_x(&base_pos, n);

        let all_opp_indices: Vec<u16> = (0..train_opps.len() as u16).collect();
        let common_seed_pool: Vec<u32> = (0..32u32).collect(); // shared common seeds 0..31 for fair pairwise comparison

        // Stage A: initial population of diverse candidates on common_seed_pool[..n_init_seeds]
        let n_init_seeds = if budget_sec <= 1.2 { 2 } else if budget_sec <= 3.2 { 3 } else { 4 };
        let pop_size = if budget_sec <= 1.2 { 96 } else if budget_sec <= 3.2 { 160 } else { 224 };
        let mut pop: Vec<Pos> = vec![base_pos, mx_pos];
        // Add 12 structured prior positions + mutations of them + random prior positions
        while pop.len() < pop_size {
            let p = if pop.len() % 3 == 0 { prior_template_pos(&mut rng, spec) }
                    else if pop.len() % 3 == 1 { { let tp = prior_template_pos(&mut rng, spec); mutate_general(&mut rng, &tp, n, &spec.carry_idx) } }
                    else { prior_pos_generic(&mut rng, spec) };
            pop.push(p);
        }
        // Deduplicate initial pop while keeping >=64 distinct positions
        // Merge initial pool from precompute phase if provided
        if let Ok(ipf) = std::env::var("INIT_POOL_JSON") {
            if let Ok(txt) = std::fs::read_to_string(ipf) {
                if let Ok(pv) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if let Some(arr) = pv.as_array() {
                        let mut preloaded: Vec<Pos> = Vec::new();
                        for item in arr {
                            if let Some(coords) = item.as_array() {
                                if coords.len() >= n {
                                    let mut p = [0u8; 8];
                                    for i in 0..n {
                                        p[i] = (coords[i][0].as_i64().unwrap_or(0) * 7 + coords[i][1].as_i64().unwrap_or(0)) as u8;
                                    }
                                    preloaded.push(p);
                                }
                            }
                        }
                        // Put preloaded pool first (before generic pop) so they get priority initial evaluation
                        preloaded.extend(pop);
                        pop = preloaded;
                    }
                }
            }
        }
        let mut seen_init = HashSet::new();
        pop.retain(|p| seen_init.insert(*p));

        if algo == "random" {
            // Pure random search baseline: keep pushing random candidates on n_init_seeds (or 2 seeds) continuously.
            while cur_ms() < limit_ms {
                drain(&mut archive);
                let mut new_p = Vec::new();
                for _ in 0..48 {
                    let p = prior_pos_generic(&mut rng, spec);
                    if seen_init.insert(p) { new_p.push(p); }
                }
                for p in &new_p {
                    let sids: Vec<u32> = (0..2u32).collect();
                    let pairs: Vec<(u16, u32)> = sids.iter().map(|&si| (0u16, si)).collect();
                    push_pairs(&pool, p, &pairs, &mut archive, &mut dispatched, &mut next_key_id, false, threads * 8);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            drain(&mut archive);
        } else {
            // BEAM + COORDINATE ASCENT + ITERATIVE RACING algorithm ("beam")
            // Opponent sampling distribution for training:
            // In fixed mode: only opp_idx=0.
            // In game mode: pool of n_train_opp_boards opponent boards (indices 0..K-1).
            // Each candidate is evaluated on random (opponent, seed) pairs.
            // For paired fair comparison on common seed indices: candidate pairs share seed_idx s in 0..256,
            // and opp for pair s is DETERMINISTIC given s: opp_idx = (s * 7 + salt) % K!
            // This gives COMMON-RANDOM-NUMBERS pairing on BOTH opponent board AND random seed simultaneously!
            // So two candidates with same s get EXACT same opponent variation and EXACT same seed -> zero variance from opponent mismatch!
            let opp_for_seed = |si: u32| -> u16 {
                if !is_game || train_opps.len() <= 1 { return 0u16; }
                if is_hyb {
                    // Exact stratification over 10 slots: first (10*w_orig) slots -> original board
                    let k10 = (si % 10) as f64;
                    if k10 < (w_orig * 10.0) { 0u16 }
                    else {
                        let spread = ((si / 10 + si * 3) as usize) % (train_opps.len() - 1);
                        (1 + spread) as u16
                    }
                } else {
                    if si % 5 < 2 || train_opps.len() == 1 { 0u16 }
                    else { (1 + ((si.wrapping_mul(2654435761) >> 8) as usize % (train_opps.len() - 1))) as u16 }
                }
            };

            // Seed windows: candidates share common seed pool S_common = 0..512 for apples-to-apples comparison on overlapping seed indices
            // Initial wave: initial candidates get first 2 (or 3) common seed indices
            let n_init_seeds = if budget_sec <= 1.2 { 2 } else if budget_sec <= 3.2 { 3 } else { 4 };
            for p in &pop {
                let sids: Vec<u32> = (0..n_init_seeds as u32).collect();
                let pairs: Vec<(u16, u32)> = sids.iter().map(|&si| (opp_for_seed(si), si)).collect();
                push_pairs(&pool, p, &pairs, &mut archive, &mut dispatched, &mut next_key_id, false, threads * 8);
            }

            let mut gen = 0usize;
            let mut last_gen_ms = 0.0f64;
            let mut last_hist_ms = -1000.0f64;
            let mut hist_v: Vec<serde_json::Value> = Vec::new();

            while cur_ms() < limit_ms {
                drain(&mut archive);
                let t_now = cur_ms();
                if t_now - last_hist_ms >= 180.0 {
                    let mut scored: Vec<(f64, Pos)> = archive.iter().filter_map(|(p, r)| {
                        if r.results.len() >= 2 { Some((fitness_sel(r).0, *p)) } else { None }
                    }).collect();
                    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                    if let Some(&(bf, bp)) = scored.first() {
                        let (_, wr, _) = fitness_sel(&archive[&bp]);
                        hist_v.push(serde_json::json!({"t_ms": t_now, "fights": pool.done.load(Ordering::Relaxed), "best_fit": bf, "best_wd": wr, "best_pos": pos_json(&bp), "archive": archive.len(), "gen": gen}));
                    }
                    last_hist_ms = t_now;
                }

                let gen_interval = if budget_sec <= 1.2 { 170.0 } else if budget_sec <= 3.2 { 240.0 } else { 320.0 };
                if t_now - last_gen_ms >= gen_interval {
                    last_gen_ms = t_now;
                    gen += 1;
                    // Rank archive by shrinkage-adjusted fitness on ALREADY OBSERVED pairs (common seed filter handled below too)
                    let mut ranked: Vec<(f64, Pos)> = Vec::new();
                    for (p, r) in archive.iter() {
                        if r.results.len() >= (if is_game { 2 } else { 1 }) {
                            let (fit, _, _) = fitness_sel(r);
                            ranked.push((fit, *p));
                        }
                    }
                    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                    let elites: Vec<Pos> = ranked.iter().take(14).map(|x| x.1).collect();

                    let mut wave: Vec<(Pos, u32, bool)> = Vec::new(); // (pos, n_seeds_to_eval, is_priority)
                    let mut seen_w: HashSet<Pos> = HashSet::new();
                    // Top elites: keep verifying on MORE common seeds (use fresh common seed windows so no overfit to initial seeds)
                    // Each elite gets up to 8 cumulative seeds on rolling windows
                    for (ei, &e) in elites.iter().enumerate() {
                        let n_cur = archive.get(&e).map_or(0, |r| r.results.len());
                        let want_add = if ei < 6 { 4 } else { 2 };
                        let s_base = 100 + ((gen as u32) * 17 + ei as u32) % 200;
                        let sids: Vec<u32> = (0..want_add as u32).map(|j| s_base + j).collect();
                        if n_cur < 12 || budget_sec >= 3.0 {
                            wave.push((e, 0, true)); // marker for priority custom sids
                        }
                    }
                    // Build candidate wave cleanly:
                    let mut task_plan: Vec<(Pos, Vec<u32>, bool)> = Vec::new();
                    let mut planned = HashSet::new();
                    for (ei, &e) in elites.iter().take(10).enumerate() {
                        let s_base = 200 + ((gen as u32 * 19 + ei as u32 * 7) % 250);
                        let cnt = if ei < 5 { 4 } else { 3 };
                        let sids: Vec<u32> = (0..cnt as u32).map(|j| s_base + j).collect();
                        if planned.insert(e) { task_plan.push((e, sids, true)); }
                    }
                    // New neighbors from elites (coordinate ascent style):
                    let n_new = if budget_sec <= 1.2 { 56 } else { 110 };
                    let mut new_cands = Vec::new();
                    for (ei, a) in elites.iter().take(5).enumerate() {
                        // enumerate one coordinate unit u across a subset of promising cells
                        let u = unit_cycle(n, &spec.carry_idx, gen + ei);
                        for cell in (0..28u8) {
                            let mut p = *a; p[u] = cell;
                            if new_cands.len() < n_new / 2 && planned.insert(p) { new_cands.push(p); }
                        }
                        // pairwise swaps carry<->tank
                        for &c1 in &spec.carry_idx {
                            let mut ps = *a; ps.swap(c1, 0);
                            if new_cands.len() < n_new / 2 && planned.insert(ps) { new_cands.push(ps); }
                        }
                    }
                    while new_cands.len() < n_new {
                        let p = if rng.f64() < 0.6 && !elites.is_empty() {
                            let a = elites[rng.gen(elites.len().min(10))];
                            mutate_general(&mut rng, &a, n, &spec.carry_idx)
                        } else if rng.f64() < 0.5 {
                            prior_template_pos(&mut rng, spec)
                        } else {
                            prior_pos_generic(&mut rng, spec)
                        };
                        if planned.insert(p) { new_cands.push(p); }
                    }
                    for p in new_cands { task_plan.push((p, vec![0, 1, 2, 3], false)); }

                    // For new candidates, use FRESH common seed indices per generation window so all new candidates in this gen
                    // share the SAME common seed set (fair comparison) and don't overfit old seeds!
                    let fresh_base = 1000 + (gen as u32) * 20;
                    for (pos, _sids, is_prio) in &task_plan {
                        let eff_sids: Vec<u32> = if *is_prio {
                            // elite verification: use dedicated common elite-verification pool 400..412 (shared across all elites!)
                            vec![400, 401, 402, 403, 404, 405]
                        } else {
                            (0..if budget_sec <= 1.2 { 2u32 } else { 3u32 }).map(|j| fresh_base + j).collect()
                        };
                        let pairs: Vec<(u16, u32)> = eff_sids.iter().map(|&si| (opp_for_seed(si), si)).collect();
                        push_pairs(&pool, pos, &pairs, &mut archive, &mut dispatched, &mut next_key_id, *is_prio, threads * 10);
                    }
                    let _ = &wave;
                    let _ = fresh_base;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            // Final adversarial showdown: take top 10 candidates and verify on ALL training opponent boards
            // using shared fresh seed window (indices 900..906) in the remaining tail of budget.
            let showdown_end_ms = limit_ms - (limit_ms * 0.22).min(650.0).max(150.0);
            while cur_ms() < showdown_end_ms {
                std::thread::sleep(Duration::from_millis(20));
                drain(&mut archive);
            }
            if cur_ms() < limit_ms - 50.0 {
                drain(&mut archive);
                let mut ranked_sd: Vec<(f64, Pos)> = archive.iter().filter_map(|(p, r)| {
                    if r.results.len() >= 2 { Some((fitness_sel(r).0, *p)) } else { None }
                }).collect();
                ranked_sd.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                let mut top_sd: Vec<Pos> = Vec::new();
                for (_, p) in &ranked_sd {
                    if top_sd.iter().all(|q: &Pos| hamming(q, p, n) >= 1) { top_sd.push(*p); if top_sd.len() >= 8 { break; } }
                }
                let s_base = 900u32 + (trial as u32) * 50;
                let sids: Vec<u32> = (0..6u32).map(|j| s_base + j).collect();
                // For each candidate, evaluate on board 0 AND all variation boards (paired with same seeds)
                for p in &top_sd {
                    for oi in &all_opp_indices {
                        let pairs: Vec<(u16, u32)> = sids.iter().map(|&si| (*oi, si)).collect();
                        push_pairs(&pool, p, &pairs, &mut archive, &mut dispatched, &mut next_key_id, true, threads * 16);
                    }
                }
                let sd_limit = limit_ms - 15.0;
                while cur_ms() < sd_limit {
                    drain(&mut archive);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            drain(&mut archive);
            history = hist_v;
        }
        if algo == "random" {
            history = {
                // build synthetic history from archive snapshots unavailable; leave empty
                Vec::new()
            };
        }

        search_wall_ms = cur_ms();
        search_fights = pool.done.load(Ordering::Relaxed);
        archive_size = archive.len();
        stop_pool(&pool);

        // Final selection: prefer comparing candidates on the EXACT showdown common seed set & all opponent boards.
        let s_base_fin = 900u32 + (trial as u32) * 50;
        let sd_sids: Vec<u32> = (0..6u32).map(|j| s_base_fin + j).collect();
        let mut final_ranked: Vec<(f64, Pos)> = Vec::new();
        for (p, r) in archive.iter() {
            let n_sd: usize = r.results.keys().filter(|(_, si)| sd_sids.contains(si)).count();
            let (fit, _wr, n_obs) = if n_sd >= if is_game { 2 * train_opps.len() } else { 3 } {
                // compute fitness restricted to showdown seeds!
                let sub = CandRecord { results: r.results.iter().filter(|(&(_, si), _)| sd_sids.contains(&si)).map(|(k, &v)| (*k, v)).collect() };
                if is_hyb { cand_fitness_hyb(&sub, w_orig, agg_mode) } else { cand_fitness_game(&sub, agg_mode, is_game) }
            } else {
                let (f, w, n) = fitness_sel(r);
                (f - 0.08, w, n) // penalize candidates not verified in showdown
            };
            let _ = n_sd;
            final_ranked.push((fit, *p));
        }
        final_ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut chosen: Vec<Pos> = Vec::new();
        for (_, p) in &final_ranked {
            if chosen.iter().all(|q: &Pos| hamming(q, p, n) >= 1) { chosen.push(*p); if chosen.len() >= 6 { break; } }
        }
        for (_, p) in &final_ranked {
            if chosen.len() >= 6 { break; }
            if !chosen.contains(p) { chosen.push(*p); }
        }
        while chosen.len() < 6 { chosen.push(base_pos); }
        best_pos_list = chosen.clone();

        if skip_val {
            inproc_val = serde_json::Value::Null;
            let out = serde_json::json!({
                "algo": algo, "budget_sec": budget_sec, "actual_search_wall_ms": search_wall_ms,
                "trial": trial, "opp_train_mode": opp_train_mode, "agg_mode": agg_mode, "use_rule": use_rule,
                "threads": threads, "search_fights": search_fights, "archive_size": archive_size,
                "n_train_opp_boards": train_opps.len(),
                "best_pos_list": best_pos_list.iter().map(pos_json).collect::<Vec<_>>(),
                "history": history,
            });
            std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
            return;
        }

        // Full in-process validation using FRESH threads & NEW seed_base (999_999_937)
        inproc_val = run_validation(spec, rules, data, rnd, threads, &cpus, &best_pos_list, opp_train_mode, val_seeds, &train_opps);
        let out = serde_json::json!({
            "algo": algo, "budget_sec": budget_sec, "actual_search_wall_ms": search_wall_ms,
            "trial": trial, "opp_train_mode": opp_train_mode, "agg_mode": agg_mode, "use_rule": use_rule,
            "threads": threads, "search_fights": search_fights, "archive_size": archive_size,
            "n_train_opp_boards": train_opps.len(),
            "best_pos_list": best_pos_list.iter().map(pos_json).collect::<Vec<_>>(),
            "history": history,
            "validation": inproc_val,
        });
        std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        let vf = &out["validation"]["fixed"];
        let hg = &out["validation"]["heldout_game"];
        eprintln!("SEARCH {} train_opp={} agg={} b={}s t={} fights={} arch={} | fixed default={:.2} top0={:.2} | heldout default={:.2} top0={:.2} worstQ={:.2}",
            algo, opp_train_mode, agg_mode, budget_sec, trial, search_fights, archive_size,
            vf["default_wr"].as_f64().unwrap_or(0.0), vf["top_wrs"][0].as_f64().unwrap_or(0.0),
            hg["default_mean_wr"].as_f64().unwrap_or(0.0), hg["top0_mean_wr"].as_f64().unwrap_or(0.0),
            hg["top0_worst_q_wr"].as_f64().unwrap_or(0.0));
    });
}

fn unit_cycle(n: usize, carry_idx: &[usize], k: usize) -> usize {
    // cycle: carry0, carry1, tank0, carry0, mid1, carry1, front1...
    let seq = [carry_idx.first().copied().unwrap_or(1), *carry_idx.get(1).unwrap_or(&0), 0, carry_idx.first().copied().unwrap_or(2), 3, 4, 5];
    seq[k % seq.len()].min(n.saturating_sub(1))
}

/// Fitness on observed (opp_idx, seed_idx) samples.
/// When is_game: group observations by opponent board; compute per-board mean win rate over observed seeds,
/// then aggregate with agg_mode ("mean", "softmin", "minmix", "cvar25") + sample count shrinkage.
/// Important: for fair cross-candidate comparison under varying sample counts, shrink toward a prior 0.15 win rate for small n.
fn cand_fitness_hyb(rec: &CandRecord, w_orig: f64, agg_mode: &str) -> (f64, f64, usize) {
    let mut wo = 0.0f64; let mut no = 0usize;
    let mut wv = 0.0f64; let mut nv = 0usize;
    for (&(oi, _), &(wd, adv)) in rec.results.iter() {
        if oi == 0 { wo += wd; no += 1; let _ = adv; }
        else { wv += wd; nv += 1; }
    }
    let orig_wr = if no > 0 { wo / no as f64 } else { 0.0 };
    let var_wr = if nv > 0 { wv / nv as f64 } else { orig_wr };
    let orig_eff = if no > 0 { (wo + 0.15) / (no as f64 + 1.0) } else { 0.10 };
    let var_eff = if nv > 0 { (wv + 0.15) / (nv as f64 + 1.0) } else { 0.10 };
    let fit = if no > 0 && nv > 0 {
        w_orig * orig_eff + (1.0 - w_orig) * var_eff
    } else {
        // if only one side observed, blend with conservative prior for missing side so partial sampling doesn't bias
        0.35 * orig_eff + 0.35 * var_eff + 0.3 * 0.12
    };
    let n = no + nv;
    (fit, (orig_wr + var_wr) / 2.0, n)
}

fn cand_fitness_game(rec: &CandRecord, agg_mode: &str, is_game: bool) -> (f64, f64, usize) {
    let n = rec.results.len();
    if n == 0 { return (0.0, 0.0, 0); }
    let shrink = n as f64 / (n as f64 + 4.0);
    if !is_game {
        let w: f64 = rec.results.values().map(|x| x.0).sum();
        let a: f64 = rec.results.values().map(|x| x.1).sum();
        let wr = w / n as f64;
        let prior = 0.15; // small prior pseudo-count prevents 1/1 luck beating proven winners in final selection
        let ps = 1.0; // 1 pseudo-sample at prior
        let adj_wr = (w + ps * prior) / (n as f64 + ps);
        (adj_wr + 0.004 * (a / n as f64), wr, n)
    } else {
        let mut by_o: HashMap<u16, (f64, f64, usize)> = HashMap::new();
        for (&(oi, _si), &(wd, adv)) in rec.results.iter() {
            let e = by_o.entry(oi).or_insert((0.0, 0.0, 0));
            e.0 += wd; e.1 += adv; e.2 += 1;
        }
        let mut wrs: Vec<f64> = by_o.values().map(|v| v.0 / v.2 as f64).collect();
        let mean_wr = wrs.iter().sum::<f64>() / wrs.len() as f64;
        wrs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let min_wr = wrs[0];
        let k25 = (wrs.len() / 4).max(1);
        let cvar = wrs[..k25].iter().sum::<f64>() / k25 as f64;
        let raw = match agg_mode {
            "mean" => mean_wr,
            "cvar25" => 0.6 * mean_wr + 0.4 * cvar,
            "minmix" => 0.5 * mean_wr + 0.5 * min_wr,
            _ => 0.6 * mean_wr + 0.4 * min_wr, // softmin
        };
        // pseudo-count shrinkage for stability (1 pseudo-observation at 0.15)
        let shrunk = (raw * n as f64 + 0.15) / (n as f64 + 1.0);
        (shrunk, mean_wr, n)
    }
}

fn prior_pos_generic(rng: &mut Rng, spec: &Spec) -> Pos {
    if rng.f64() < 0.3 { // pure random distinct cells
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..spec.n_home { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        let mut p = [0u8; 8]; p[..spec.n_home].copy_from_slice(&cells[..spec.n_home]);
        return p;
    }
    prior_template_pos(rng, spec)
}

fn hamming(a: &Pos, b: &Pos, n: usize) -> usize { (0..n).filter(|&i| a[i] != b[i]).count() }
fn pos_json(p: &Pos) -> serde_json::Value {
    serde_json::Value::Array(p.iter().map(|&c| serde_json::json!([c/7, c%7])).collect())
}

fn run_validation(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, threads: usize, cpus: &[usize],
                  best_pos_list: &[Pos], opp_train_mode: &str, val_seeds: usize, train_opps: &[Vec<Unit>]) -> serde_json::Value {
    // Validation runs in a separate thread scope after search pool threads have stopped? Search pool was spawned in outer scope
    // and stop_pool signals them to exit after current fight, so they will exit shortly while this new pool runs.
    // To avoid oversubscription, give this pool half threads if search threads still draining, else full threads.
    let n = spec.n_home;
    let base_pos = default_pos(spec);
    let mx_pos = mirror_x(&base_pos, n);
    let mut entries: Vec<(String, Pos)> = vec![("default".into(), base_pos), ("mirror".into(), mx_pos)];
    for (i, p) in best_pos_list.iter().take(5).enumerate() { entries.push((format!("top{i}"), *p)); }

    // Fresh seeds: use seed_base 999_999_937 and stride via seed_idx*13 (since pool stride is 7919, seed_idx 0..val_seeds gives distinct seeds never in 0..4096*7919+100003)
    std::thread::scope(|sv| {
        // 1. Fixed original opponent board
        let p1 = spawn_pool(sv, threads, cpus, spec, rules, data, rnd, vec![spec.away_base.clone()], None, 999_999_937);
        let mut all_tasks = Vec::new();
        let mut kid_counter = 1u64;
        for (pi, (_, p)) in entries.iter().enumerate() {
            for si in 0..val_seeds {
                let kid = kid_counter; kid_counter += 1;
                // encode pi in high bits of task key? Instead we track via (home_pos, seed_idx) result map
                let _ = pi;
                all_tasks.push(Task { home_pos: *p, opp_idx: 0, seed_idx: si as u32, key_id: kid });
            }
        }
        { p1.queue.lock().unwrap().extend(all_tasks); p1.cv.notify_all(); }
        let target = (entries.len() * val_seeds) as u64;
        let t0 = Instant::now();
        while p1.done.load(Ordering::Relaxed) < target && t0.elapsed().as_secs() < 120 { std::thread::sleep(Duration::from_millis(50)); }
        stop_pool(&p1);
        let fixed = {
            let mut m: HashMap<Pos, (f64, usize)> = HashMap::new();
            let mut o = p1.out.lock().unwrap();
            for r in o.drain(..) { let e = m.entry(r.home_pos).or_insert((0.0, 0)); e.0 += r.wd; e.1 += 1; }
            let mut res = serde_json::Map::new();
            res.insert("default_wr".into(), serde_json::json!(m.get(&base_pos).map_or(0.0, |x| x.0 / x.1.max(1) as f64)));
            res.insert("mirror_wr".into(), serde_json::json!(m.get(&mx_pos).map_or(0.0, |x| x.0 / x.1.max(1) as f64)));
            let tops: Vec<f64> = entries[2..].iter().map(|(_, p)| m.get(p).map_or(0.0, |x| x.0 / x.1.max(1) as f64)).collect();
            res.insert("top_wrs".into(), serde_json::json!(tops));
            serde_json::Value::Object(res)
        };

        // 2. Held-out opponent generalization (unseen position variations, different seed from training ensemble!)
        let heldout = build_opp_ensemble(spec, 777_777_777, 22, opp_train_mode.contains("item"));
        // filter out any board matching training opponents
        let heldout_clean: Vec<Vec<Unit>> = heldout.into_iter().filter(|h| {
            !train_opps.iter().any(|t| t.iter().zip(h.iter()).all(|(a, b)| a.0 == b.0 && a.2 == b.2 && a.3 == b.3))
        }).take(20).collect();

        let gen_json = if heldout_clean.is_empty() { serde_json::Value::Null } else {
            let g_seeds: usize = (val_seeds / 2).max(50);
            let nh = heldout_clean.len();
            let p2 = spawn_pool(sv, threads, cpus, spec, rules, data, rnd, heldout_clean, None, 888_888_773);
            // evaluate default + top0, top1, top2 on all heldout variations (use pos0..3 only to bound time)
            let pos_sel = [base_pos, mx_pos, entries[2].1, entries[3].1, entries[4].1];
            let mut q = p2.queue.lock().unwrap();
            for (pi, p) in pos_sel.iter().enumerate() {
                for oi in 0..nh {
                    for si in 0..g_seeds {
                        q.push_back(Task { home_pos: *p, opp_idx: oi as u16, seed_idx: (pi * 10000 + si) as u32, key_id: 1 });
                    }
                }
            }
            drop(q); p2.cv.notify_all();
            let target_n = (5 * nh * g_seeds) as u64;
            let t1 = Instant::now();
            while p2.done.load(Ordering::Relaxed) < target_n && t1.elapsed().as_secs() < 120 { std::thread::sleep(Duration::from_millis(50)); }
            stop_pool(&p2);
            let mut acc: Vec<Vec<f64>> = vec![Vec::new(); 5];
            {
                let mut o = p2.out.lock().unwrap();
                let mut cells: HashMap<(usize, u16), (f64, usize)> = HashMap::new();
                for r in o.drain(..) {
                    let si_in = r.seed_idx;
                    let pi = (si_in / 10000) as usize;
                    if pi >= 5 || r.seed_idx as usize % 10000 >= g_seeds { continue; }
                    let e = cells.entry((pi, r.opp_idx)).or_insert((0.0, 0));
                    e.0 += r.wd; e.1 += 1;
                }
                for pi in 0..5 {
                    for oi in 0..nh as u16 {
                        if let Some(&(w, c)) = cells.get(&(pi, oi)) { if c > 0 { acc[pi].push(w / c as f64); } }
                    }
                }
            }
            let mean_of = |v: &[f64]| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
            let mut s_top0 = acc[2].clone(); s_top0.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let worst_q = if s_top0.is_empty() { 0.0 } else {
                let k = (s_top0.len() / 4).max(1); s_top0[..k].iter().sum::<f64>() / k as f64
            };
            serde_json::json!({
                "n_heldout_boards": nh,
                "seeds_per_board": g_seeds,
                "default_mean_wr": mean_of(&acc[0]),
                "mirror_mean_wr": mean_of(&acc[1]),
                "top0_mean_wr": mean_of(&acc[2]),
                "top1_mean_wr": mean_of(&acc[3]),
                "top2_mean_wr": mean_of(&acc[4]),
                "top0_worst_q_wr": worst_q,
            })
        };
        serde_json::json!({ "fixed": fixed, "heldout_game": gen_json })
    })
}

/// evalpos <positions.json> <seeds> <threads> <seed_base> [away_boards_file] [rule]
/// If away_boards_file given (JSON list of away boards [[unit...],...]), each position is evaluated against all away boards on `seeds` seeds!
/// Output written to <positions.json>.out.json with per-position mean win rates per board and overall.
fn run_evalpos_cli(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let pfile = args[0].as_str();
    let seeds: usize = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let seed_base: u64 = args[3].parse().unwrap();
    let ab_file = args.get(4).cloned();
    let use_rule = args.get(5).map(|s| s.as_str()).unwrap_or("none");

    let cpus: Vec<usize> = {
        let mut phys = Vec::new(); for r in 0..8 { for ccd in 0..12 { phys.push(ccd*16 + r*2); } }
        let mut all = phys.clone(); for x in &phys { all.push(x+1); }
        all.into_iter().take(threads).collect()
    };
    let rule = if use_rule == "none" { None } else { Some(safe5_rule()) };

    let pv: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pfile).unwrap()).unwrap();
    let positions: Vec<Pos> = pv.as_array().unwrap().iter().map(|arr| {
        let mut p = [0u8; 8];
        for (i, xy) in arr.as_array().unwrap().iter().enumerate().take(8) {
            p[i] = (xy[0].as_i64().unwrap_or(0) * 7 + xy[1].as_i64().unwrap_or(0)) as u8;
        }
        p
    }).collect();

    let away_boards: Vec<Vec<Unit>> = if let Some(f) = ab_file {
        if f != "none" {
            let av: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
            av.as_array().unwrap().iter().map(parse_board).collect()
        } else { vec![spec.away_base.clone()] }
    } else { vec![spec.away_base.clone()] };

    let t0 = Instant::now();
    std::thread::scope(|s| {
        let p = spawn_pool(s, threads, &cpus, spec, rules, data, rnd, away_boards.clone(), rule, seed_base);
        {
            let mut q = p.queue.lock().unwrap();
            for (pi, pos) in positions.iter().enumerate() {
                for oi in 0..away_boards.len() {
                    for si in 0..seeds {
                        // encode pi and oi in key_id: pi*1e9 + oi*1e6 + si
                        let kid = (pi as u64) * 1_000_000_000 + (oi as u64) * 1_000_000 + si as u64;
                        q.push_back(Task { home_pos: *pos, opp_idx: oi as u16, seed_idx: (pi * 100000) as u32 + si as u32, key_id: kid });
                    }
                }
            }
            p.cv.notify_all();
        }
        let target = (positions.len() * away_boards.len() * seeds) as u64;
        while p.done.load(Ordering::Relaxed) < target && t0.elapsed().as_secs() < 600 { std::thread::sleep(Duration::from_millis(30)); }
        stop_pool(&p);
        let mut acc: HashMap<(usize, usize), (f64, usize)> = HashMap::new();
        {
            let o = p.out.lock().unwrap();
            for r in o.iter() {
                let pi = (r.seed_idx as usize) / 100000;
                let si = r.seed_idx as usize % 100000;
                if pi < positions.len() && si < seeds {
                    let e = acc.entry((pi, r.opp_idx as usize)).or_insert((0.0, 0));
                    e.0 += r.wd; e.1 += 1;
                }
            }
        }
        let out: Vec<serde_json::Value> = positions.iter().enumerate().map(|(pi, _)| {
            let per_b: Vec<f64> = (0..away_boards.len()).map(|oi| acc.get(&(pi, oi)).map_or(0.0, |x| x.0 / x.1.max(1) as f64)).collect();
            serde_json::json!({ "i": pi, "per_board_wr": per_b })
        }).collect();
        std::fs::write(format!("{pfile}.out.json"), serde_json::to_string(&out).unwrap()).unwrap();
        eprintln!("EVALPOS {} pos x {} opp_boards x {} seeds in {:.2}s ({} fights)", positions.len(), away_boards.len(), seeds, t0.elapsed().as_secs_f64(), p.done.load(Ordering::Relaxed));
    });
}
