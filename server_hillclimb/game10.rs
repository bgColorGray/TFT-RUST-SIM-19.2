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





// ---------------- Real Iterative Best-Response Bilateral Game (10s budget) ----------------

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let (spec, rnd) = load_spec(&args[2]);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    { let _img = Image::load_default(); }
    {
        // init global n! OnceLocks on main thread before workers enable local dynamic
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        ef.overrides = HashMap::from([
            (0usize, BoardOverride { units: spec.home_base.clone(), augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
            (1usize, BoardOverride { units: spec.away_base.clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
        ]);
        let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
    }
    match mode {
        "game" => run_bilateral_game(&spec, &rules, &data, &rnd, &args[3..]),
        "evalpos" => run_evalpos(&spec, &rules, &data, &rnd, &args[3..]),
        _ => panic!("unknown mode {mode}"),
    }
}

fn pos_json(p: &Pos) -> serde_json::Value {
    serde_json::Value::Array(p.iter().map(|&c| serde_json::json!([c/7, c%7])).collect())
}
fn pos_from_json(v: &serde_json::Value) -> Pos {
    let mut p = [0u8; 8];
    if let Some(arr) = v.as_array() {
        for i in 0..arr.len().min(8) {
            p[i] = (arr[i][0].as_i64().unwrap_or(0) * 7 + arr[i][1].as_i64().unwrap_or(0)) as u8;
        }
    }
    p
}
fn hamming(a: &Pos, b: &Pos, n: usize) -> usize { (0..n).filter(|&i| a[i] != b[i]).count() }

/// Generate a large pool of plausible opponent pressure-move ("最后1-2秒极限换位") boards.
/// Includes:
///  - opponent's conventional board (index 0) and mirror_x (index 1)
///  - main carry swapped to corner/flank positions, backline repositioned
///  - frontline tanks shifted to bait or guard flanks, front-line unit swaps
///  - with_items: also a subset of item-adjusted boards (e.g., tank anti-crit Bramble, carry Quicksilver/IE swap)
fn build_opp_pressure_pool(spec: &Spec, seed: u64, n_target: usize, with_items: bool) -> Vec<Vec<Unit>> {
    let away = &spec.away_base;
    let mut out: Vec<Vec<Unit>> = Vec::new();
    out.push(away.clone());
    out.push(away.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect());

    let mut carry_i = 0usize; let mut best_sc = -1i32;
    for (i, u) in away.iter().enumerate() {
        let mut sc = u.3.len() as i32 * 10;
        for kw in ["Jhin", "Jinx", "Vayne", "Ahri", "Yasuo", "Yone", "Kayle", "Viego", "Aphelios"] {
            if u.0.contains(kw) { sc += 100; }
        }
        if sc > best_sc { best_sc = sc; carry_i = i; }
    }
    let mut rng = Rng(seed);
    let mut seen: Vec<Vec<(i32, i32)>> = out.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let mut tries = 0usize;
    while out.len() < n_target && tries < 3000 {
        tries += 1;
        let mut ab = away.clone();
        let kind = tries % 6;
        match kind {
            0 => {
                // move carry to one of strategic hexes (all back corners / flanks / center)
                let cells = [(0,0),(0,1),(0,5),(0,6),(1,0),(1,6),(1,1),(1,5),(0,3),(1,3),(0,2),(0,4)];
                let &(tr, tc) = &cells[rng.gen(cells.len())];
                let old = ab[carry_i].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (tr, tc)) { ab[oi].2 = old; }
                ab[carry_i].2 = (tr, tc);
            }
            1 => {
                // tank 0 to edge/center to intercept our carry
                let tc = [0, 1, 2, 3, 4, 5, 6][rng.gen(7)];
                let old = ab[0].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (3, tc)) { ab[oi].2 = old; }
                ab[0].2 = (3, tc);
            }
            2 => {
                // two frontline units swap (flanks vs center)
                let fl: Vec<usize> = (0..away.len()).filter(|&i| away[i].2.0 >= 2).collect();
                if fl.len() >= 2 {
                    let a = fl[rng.gen(fl.len())]; let mut b = fl[rng.gen(fl.len())];
                    if a == b { b = fl[(fl.iter().position(|&x| x == a).unwrap() + 1) % fl.len()]; }
                    let t = ab[a].2; ab[a].2 = ab[b].2; ab[b].2 = t;
                }
            }
            3 => {
                // two arbitrary units swap (single swap is a classic last-second 1s move!)
                let a = rng.gen(away.len()); let b = rng.gen(away.len());
                if a != b { let t = ab[a].2; ab[a].2 = ab[b].2; ab[b].2 = t; }
            }
            4 => {
                // carry + adjacent tank bodyguard cluster (corner protection)
                let (cr, cc) = if rng.f64() < 0.5 { (0, 0) } else { (0, 6) };
                let old_c = ab[carry_i].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (cr, cc)) { ab[oi].2 = old_c; }
                ab[carry_i].2 = (cr, cc);
                // move tank 0 right in front of carry (3, cc) or adjacent
                let guard_r = 1; let guard_c = cc;
                let old_t = ab[0].2;
                if let Some(oi) = ab.iter().position(|u| u.2 == (guard_r, guard_c)) { ab[oi].2 = old_t; }
                ab[0].2 = (guard_r, guard_c);
            }
            _ => {
                if with_items && rng.f64() < 0.5 {
                    // item adjustment on carry or tank
                    let c_items = ["DA_GiantSlayer", "DA_LastWhisper", "DA_Quicksilver", "DA_InfinityEdge", "DA_JeweledGauntlet"];
                    if !ab[carry_i].3.is_empty() { ab[carry_i].3[0] = Name::new(c_items[rng.gen(c_items.len())]); }
                    if !ab[0].3.is_empty() { ab[0].3[0] = Name::new("DA_BrambleVest"); }
                } else {
                    // 3 random swaps of non-carry units around clump
                    for _ in 0..3 { let a = rng.gen(away.len()); let b = rng.gen(away.len()); let t = ab[a].2; ab[a].2 = ab[b].2; ab[b].2 = t; }
                }
            }
        }
        let sig: Vec<(i32, i32)> = ab.iter().map(|u| u.2).collect();
        if !seen.contains(&sig) {
            seen.push(sig);
            out.push(ab);
        }
    }
    out
}

fn prior_pos_tactical(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    if rng.f64() < 0.25 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        let mut p = [0u8; 8]; p[..n].copy_from_slice(&cells[..n]);
        return p;
    }
    prior_template_pos(rng, spec)
}

fn mutate_home(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    mutate_general(rng, pos, n, carry_idx)
}

fn crossover_home(rng: &mut Rng, a: &Pos, b: &Pos, n: usize) -> Pos {
    crossover(rng, a, b, n)
}

/// Async evaluator specialized for (our_pos_index in batch, opp_board_index in away_boards, seed_id)
/// Simpler than generic pool: submit explicit batches (Vec of (h_pos, opp_idx, seed_id)) and collect results
/// with work-stealing threads (atomic index into task vector).
fn eval_batch_parallel(threads: usize, cpus: &[usize], spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round,
                       away_boards: &[Vec<Unit>], rule: Option<EarlyStopRule>, seed_base: u64, jobs: &[(Pos, usize, u32)], timeout_s: f64)
                       -> Vec<(usize, f64, f64)> {
    // returns Vec of (job_idx, wd, adv)
    let n_jobs = jobs.len();
    if n_jobs == 0 { return Vec::new(); }
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let out: Vec<Mutex<Option<(usize, f64, f64)>>> = (0..n_jobs).map(|_| Mutex::new(None)).collect();
    let stop = AtomicBool::new(false);

    std::thread::scope(|s| {
        for tid in 0..threads {
            let spec = spec.clone(); let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let cpus_v = cpus.to_vec();
            let next = &next; let done = &done; let out = &out; let stop = &stop;
            s.spawn(move || {
                set_affinity(&cpus_v, tid);
                let mut w = Worker::new(&rules, &data, &rnd);
                // per-thread warmup (1 fight on job 0's data, untimed) so timing window is clean
                let mut hp_w = default_pos(&spec);
                hp_w[1] = (tid % 7) as u8; hp_w[2] = (tid % 6 + 1) as u8 * 7 / 6;
                // build dummy away from away_boards[0] via engine_match directly
                {
                    let mut units_h = spec.home_base.clone();
                    for i in 0..spec.n_home { units_h[i].2 = rc_of(hp_w[i]); }
                    let mut units_a = away_boards[0].clone();
                    let _ = &mut units_a;
                    w.ef.overrides = HashMap::from([
                        (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
                        (1usize, BoardOverride { units: away_boards[0].clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
                    ]);
                    w.ef.early_rule = rule;
                    w.m.rand = Box::new(tft_rng::PyRandom::new((seed_base + tid as u64) as u128));
                    let _ = w.ef.fight_full(&mut w.m, 0, Some(1), &w.rnd, &[], &[], &[], &[]);
                }
                loop {
                    if stop.load(Ordering::Relaxed) { break; }
                    let j = next.fetch_add(1, Ordering::Relaxed);
                    if j >= n_jobs { break; }
                    let (hp, oi, si) = jobs[j];
                    let mut units_h = spec.home_base.clone();
                    for i in 0..spec.n_home { units_h[i].2 = rc_of(hp[i]); }
                    w.ef.overrides = HashMap::from([
                        (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
                        (1usize, BoardOverride { units: away_boards[oi].clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
                    ]);
                    w.ef.early_rule = rule;
                    w.ef.max_seconds = None;
                    let seed = seed_base.wrapping_add((si as u64).wrapping_mul(7919));
                    w.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                    let r = w.ef.fight_full(&mut w.m, 0, Some(1), &w.rnd, &[], &[], &[], &[]);
                    let wd = match r.home_won { Some(true) => 1.0, Some(false) => 0.0, None => 0.5 };
                    let (_, _, a0, a1) = w.ef.final_state;
                    *out[j].lock().unwrap() = Some((j, wd, (a0 - a1) as f64 / 10.0));
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        let t0 = Instant::now();
        while done.load(Ordering::Relaxed) < n_jobs && t0.elapsed().as_secs_f64() < timeout_s {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
    });

    let mut res = Vec::new();
    for (j, cell) in out.into_iter().enumerate() {
        if let Some((_, wd, adv)) = cell.into_inner().unwrap() { res.push((j, wd, adv)); }
    }
    res
}

/// Default away-board perturbations of an opponent board B (for last-1s "B plus follow-up move" robustness test)
fn opp_neighbors_around_b(spec: &Spec, b_board: &[Unit], n_var: usize, seed: u64) -> Vec<Vec<Unit>> {
    // build a Spec-like clone with away_base replaced by b_board, reuse build_opp_pressure_pool
    let mut s2 = spec.clone();
    s2.away_base = b_board.to_vec();
    build_opp_pressure_pool(&s2, seed, n_var, false)
}

fn run_bilateral_game(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // game <mode> <budget_sec> <threads> <trial> <out.json>
    // mode:
    //   "single10": single-sided hillclimb against opponent default board ONLY (10s)
    //   "ibr": Iterative Best-Response bilateral game (alternates home hillclimb & opponent best-response against home elites)
    //   "pool_game": static opponent ensemble (20% default + 80% 6 variations, hillclimb on weighted win rate, no adversary reopt)
    let mode = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args[3].parse().unwrap();
    let out_path = args[4].as_str();

    let cpus: Vec<usize> = {
        let mut phys = Vec::new();
        for r in 0..8 { for ccd in 1..12 { phys.push(ccd * 16 + r * 2); } } // avoid CCD 0 (reserved for sibling compile)
        let sibs: Vec<usize> = phys.iter().map(|x| x + 1).collect();
        let mut all = phys; all.extend(sibs);
        all.into_iter().take(threads).collect()
    };

    let t0 = Instant::now();
    let limit_ms = budget_sec * 1000.0;
    let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;
    let rule = Some(safe5_rule());
    let n = spec.n_home;
    let mut rng = Rng(777_777 + trial.wrapping_mul(991));

    // Build opponent candidate pool:
    //   - training pool (128 variations, seeds known to search)
    //   - held-out pressure-move pool (40 variations from a completely separate generator seed, NEVER touched by training)
    let opp_train_pool = build_opp_pressure_pool(spec, 444_000 + trial * 17, 128, false);
    let opp_holdout_pool = build_opp_pressure_pool(spec, 9_911_223, 48, false);

    // Filter heldout so it shares NO board with training pool!
    let train_sigs: HashSet<Vec<(i32, i32)>> = opp_train_pool.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let opp_holdout_clean: Vec<Vec<Unit>> = opp_holdout_pool.into_iter().filter(|b| {
        !train_sigs.contains(&b.iter().map(|u| u.2).collect::<Vec<_>>())
    }).take(32).collect();

    // Utility state for home search
    let mut home_archive: HashMap<Pos, Vec<(usize, u32, f64, f64)>> = HashMap::new(); // pos -> [(opp_idx_in_cur, seed_id, wd, adv)]
    let mut opp_mix_weights: Vec<f64> = vec![0.0; opp_train_pool.len()];
    // initial mixture: heavy on default opponent (40%), mirror (10%), others uniform small prior
    let n_ot = opp_train_pool.len();
    for i in 0..n_ot { opp_mix_weights[i] = 1.0 / (n_ot as f64); }
    opp_mix_weights[0] = 0.40;
    let rem = 0.50f64; let per_o = rem / (n_ot.max(2) - 1) as f64;
    for i in 1..n_ot { opp_mix_weights[i] = per_o; }

    let sample_opp_for_seed = |mix: &[f64], slot: u32| -> usize {
        // deterministic mapping from seed_slot -> opp_index for common random numbers pairing!
        // Each pair (home_cand A, home_cand B) evaluated on same `slot` fights the EXACT same opponent board AND same game seed!
        // That makes pairwise comparisons paired across ALL dimensions (zero opponent variance)!
        if mode == "single10" { return 0; }
        let u = ((slot.wrapping_mul(2_654_435_761) ^ 0x9e3779b9) % 10_000) as f64 / 10_000.0;
        let mut acc = 0.0;
        for (i, &w) in mix.iter().enumerate() {
            acc += w;
            if u <= acc { return i; }
        }
        mix.len().saturating_sub(1)
    };

    // Batch evaluation helper on home candidates with common seed slots:
    // For each candidate p and each requested slot s, evaluate against opp_board = opp_train_pool[sample_opp_for_seed(slot_for(p, s))]
    // CRITICAL: to make candidates directly comparable, assign slot->opp mapping INDEPENDENT of candidate (function of slot only)!
    let mut next_slot: u32 = 0;
    let eval_home_wave = |cands: &[Pos], n_slots: usize, slot_offset: u32, timeout_s: f64,
                          archive: &mut HashMap<Pos, Vec<(usize, u32, f64, f64)>>, mix: &[f64]| {
        let mut jobs: Vec<(Pos, usize, u32)> = Vec::new();
        let mut meta: Vec<(Pos, usize, u32)> = Vec::new(); // (pos, opp_idx, slot)
        for &p in cands {
            for s in 0..n_slots as u32 {
                let slot = slot_offset + s;
                let oi = sample_opp_for_seed(mix, slot);
                let seed_id = slot; // slot determines seed (seed_base + slot*7919)
                // skip if already evaluated for this (pos, opp_idx, seed_id)
                let already = archive.get(&p).map_or(false, |v| v.iter().any(|&(o2, s2, _, _)| o2 == oi && s2 == seed_id));
                if !already {
                    jobs.push((p, oi, slot));
                    meta.push((p, oi, slot));
                }
            }
        }
        if jobs.is_empty() { return; }
        let res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &opp_train_pool, rule, 100_003, &jobs, timeout_s);
        for (j, wd, adv) in res {
            let (p, oi, sl) = meta[j];
            archive.entry(p).or_default().push((oi, sl, wd, adv));
        }
    };
    let _ = next_slot;

    // Fitness for home candidate against current opponent mixture weights `mix`:
    //  Use opponent-conditional win rates where we have >= 1 sample; shrink toward pool prior.
    //  Since mix changes across rounds, evaluate on recent observations weighted by current mix.
    let home_fitness = |p: &Pos, archive: &HashMap<Pos, Vec<(usize, u32, f64, f64)>>, mix: &[f64]| -> (f64, usize) {
        let mut acc_w = 0.0; let mut acc_v = 0.0; let mut tot_n = 0usize;
        let mut obs_by_o: HashMap<usize, Vec<(f64, f64)>> = HashMap::new();
        for &(oi, _sl, wd, adv) in archive.get(p).map(|v| v.as_slice()).unwrap_or(&[]) {
            obs_by_o.entry(oi).or_default().push((wd, adv));
        }
        for (oi, obs) in &obs_by_o {
            let w_mix = mix.get(*oi).copied().unwrap_or(0.0);
            if w_mix <= 0.0 { continue; }
            let mean_w: f64 = obs.iter().map(|x| x.0).sum::<f64>() / obs.len() as f64;
            let mean_a: f64 = obs.iter().map(|x| x.1).sum::<f64>() / obs.len() as f64;
            // shrink opponent-conditional mean with 0.5 pseudo-counts to handle n=1 noise smoothly
            let m_shr = (mean_w * obs.len() as f64 + 0.10) / (obs.len() as f64 + 0.5);
            let f_o = m_shr + 0.015 * mean_a;
            acc_w += w_mix; acc_v += w_mix * f_o;
            tot_n += obs.len();
        }
        if acc_w > 0.0 { (acc_v / acc_w, tot_n) } else { (0.0, 0) }
    };

    let mut history = Vec::new();

    if mode == "single10" {
        // Pure single-sided hillclimb against opponent fixed default board (mode="single10")
        let mut mix0 = vec![0.0f64; n_ot]; mix0[0] = 1.0;
        let mut pop: Vec<Pos> = vec![default_pos(spec), mirror_x(&default_pos(spec), n)];
        while pop.len() < 140 { pop.push(prior_pos_tactical(&mut rng, spec)); }
        eval_home_wave(&pop, 2, 0, (budget_sec * 0.25).max(0.4), &mut home_archive, &mix0);

        let gen_interval = (budget_sec * 1000.0 / 20.0).clamp(220.0, 500.0);
        let mut gen = 0usize; let mut last_gen = 0.0;
        while cur_ms() < limit_ms - 600.0 {
            if cur_ms() - last_gen < gen_interval {
                // use idle time to evaluate more seeds on top candidates? Sleep short then next gen
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }
            last_gen = cur_ms(); gen += 1;
            let mut ranked: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &mix0).0, *p)).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let elites: Vec<Pos> = ranked.iter().take(12).map(|x| x.1).collect();
            let mut next_w: Vec<Pos> = Vec::new(); let mut seen = HashSet::new();
            for &e in &elites { seen.insert(e); next_w.push(e); }
            for a in elites.iter().take(5) {
                for _ in 0..12 { let m = mutate_home(&mut rng, a, n, &spec.carry_idx); if seen.insert(m) { next_w.push(m); } }
            }
            while next_w.len() < 60 {
                let p = if rng.f64() < 0.6 && !elites.is_empty() {
                    let i1 = rng.gen(elites.len()); let i2 = rng.gen(elites.len()); let a = elites[i1]; let b = elites[i2]; crossover_home(&mut rng, &a, &b, n)
                } else { prior_pos_tactical(&mut rng, spec) };
                if seen.insert(p) { next_w.push(p); }
            }
            let off = (gen as u32) * 64 + 10_000;
            let ns = if budget_sec >= 3.0 { 3 } else { 2 };
            eval_home_wave(&next_w, ns, off, (gen_interval / 1000.0) * 0.85, &mut home_archive, &mix0);
            history.push(serde_json::json!({"t_ms": cur_ms(), "gen": gen, "archive": home_archive.len()}));
        }

        // Final showdown: top 12 candidates on 24 fresh common seeds vs opponent board 0 -> pick real top
        let mut pre_top: Vec<Pos> = {
            let mut r: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &mix0).0, *p)).collect();
            r.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap()); r.into_iter().take(12).map(|x| x.1).collect()
        };
        let sd_jobs: Vec<(Pos, usize, u32)> = pre_top.iter().flat_map(|p| (0..24u32).map(move |s| (*p, 0usize, 5_000_000 + s))).collect();
        let sd_res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &opp_train_pool[..1], rule, 3_333_333, &sd_jobs, (limit_ms - cur_ms()).max(0.1) / 1000.0);
        let mut w_sum = vec![0.0f64; pre_top.len()];
        for (j, wd, _) in sd_res { w_sum[j / 24] += wd; }
        let mut fin_idx: Vec<usize> = (0..pre_top.len()).collect();
        fin_idx.sort_by(|&a, &b| w_sum[b].partial_cmp(&w_sum[a]).unwrap());
        let chosen: Vec<Pos> = fin_idx.iter().map(|&i| pre_top[i]).collect();
        write_out(out_path, mode, budget_sec, trial, cur_ms(), &chosen, &opp_holdout_clean, &opp_train_pool, history);
        return;
    }

    if mode == "pool_game" {
        // Static ensemble: 30% default, 70% spread over first 8 variation boards, fixed mix (no adversary reoptimization)
        let mix: Vec<f64> = (0..n_ot).map(|i| if i == 0 { 0.30 } else if i <= 8 { 0.70 / 8.0 } else { 0.0 }).collect();
        let mut pop: Vec<Pos> = vec![default_pos(spec), mirror_x(&default_pos(spec), n)];
        while pop.len() < 120 { pop.push(prior_pos_tactical(&mut rng, spec)); }
        eval_home_wave(&pop, 2, 0, budget_sec * 0.25, &mut home_archive, &mix);
        let mut gen = 0usize; let mut last_gen = 0.0;
        let gen_interval = (budget_sec * 1000.0 / 16.0).clamp(250.0, 550.0);
        while cur_ms() < limit_ms - 1200.0 {
            if cur_ms() - last_gen < gen_interval { std::thread::sleep(Duration::from_millis(15)); continue; }
            last_gen = cur_ms(); gen += 1;
            let mut ranked: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &mix).0, *p)).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let elites: Vec<Pos> = ranked.iter().take(12).map(|x| x.1).collect();
            let mut next_w: Vec<Pos> = elites.clone(); let mut seen: HashSet<Pos> = next_w.iter().copied().collect();
            for a in elites.iter().take(6) {
                for _ in 0..10 { let m = mutate_home(&mut rng, a, n, &spec.carry_idx); if seen.insert(m) { next_w.push(m); } }
            }
            while next_w.len() < 60 {
                let p = if !elites.is_empty() { let i1 = rng.gen(elites.len()); let i2 = rng.gen(elites.len()); let a = elites[i1]; let b = elites[i2]; crossover_home(&mut rng, &a, &b, n) } else { prior_pos_tactical(&mut rng, spec) };
                if seen.insert(p) { next_w.push(p); }
            }
            let off = (gen as u32) * 64 + 10_000;
            eval_home_wave(&next_w, 2, off, (gen_interval / 1000.0) * 0.85, &mut home_archive, &mix);
        }
        // Final showdown: evaluate top 12 across ALL 8 ensemble opponents + default with 16 fresh seeds each -> rank by weighted mean
        let mut r_pre: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &mix).0, *p)).collect();
        r_pre.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let cand_set: Vec<Pos> = r_pre.into_iter().take(12).map(|x| x.1).collect();
        let top_boards: Vec<Vec<Unit>> = (0..9).map(|i| opp_train_pool[i].clone()).collect();
        let w_boards = [0.30f64, 0.0875, 0.0875, 0.0875, 0.0875, 0.0875, 0.0875, 0.0875, 0.0875];
        let mut jobs = Vec::new();
        for (pi, p) in cand_set.iter().enumerate() {
            for (oi, _) in top_boards.iter().enumerate() {
                for s in 0..16u32 { jobs.push((*p, oi, (pi * 1000 + oi * 50 + s as usize) as u32)); }
            }
        }
        let res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &top_boards, None, 5_555_555, &jobs, (limit_ms - cur_ms()).max(0.1) / 1000.0);
        let mut cw = vec![vec![0.0f64; 16]; 12 * 9];
        let mut cn = vec![0usize; 12 * 9];
        // aggregate per pi,oi
        let mut sum_po = vec![vec![0.0f64; 9]; 12]; let mut cnt_po = vec![vec![0usize; 9]; 12];
        for (j, wd, _) in res { let pi = j / 144; let oi = (j % 144) / 16; sum_po[pi][oi] += wd; cnt_po[pi][oi] += 1; }
        let mut scored: Vec<(f64, Pos)> = (0..cand_set.len()).map(|pi| {
            let mut s = 0.0;
            for oi in 0..9 { let wr = if cnt_po[pi][oi] > 0 { sum_po[pi][oi] / cnt_po[pi][oi] as f64 } else { 0.0 }; s += w_boards[oi] * wr; }
            (s, cand_set[pi])
        }).collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let chosen: Vec<Pos> = scored.into_iter().map(|x| x.1).collect();
        write_out(out_path, mode, budget_sec, trial, cur_ms(), &chosen, &opp_holdout_clean, &opp_train_pool, history);
        return;
    }

    // ================= mode == "ibr" (Iterative Best Response Bilateral Game) =================
    // Rounds alternate:
    //   Home search (~3.0s): improve home candidates against current mix
    //   Opp best-response (~1.8s): search opponent pressure-pool to find opponent boards that BEAT our current top-5 home elites!
    //   Update mix: add newly discovered strong adversary responses into opponent mixture (increase their probability)
    // Total 10s budget -> 3-4 full cycles of (home search -> opp counter).

    let rounds_cfg = if budget_sec <= 3.5 { 2 } else if budget_sec <= 6.0 { 3 } else { 4 };
    // Build initial home population
    let mut pop: Vec<Pos> = vec![default_pos(spec), mirror_x(&default_pos(spec), n)];
    while pop.len() < 120 { pop.push(prior_pos_tactical(&mut rng, spec)); }

    // Pre-build an opponent candidate pool for best-response search (distinct diverse set of 96 pressure positions)
    let opp_cand_boards: Vec<Vec<Unit>> = opp_train_pool.clone();
    let mut opp_reactive_opp_mix: Vec<(usize, f64)> = Vec::new(); // (opp_idx, cumulative adversary wins against top home elites)

    let round_budget_ms = budget_sec * 1000.0 / (rounds_cfg as f64 + 0.35);
    for r in 0..rounds_cfg {
        // ---- Phase 1: Home search vs current opp mixture (budget ~62% of round) ----
        let home_phase_ms = round_budget_ms * 0.62;
        let h_end = (cur_ms() + home_phase_ms).min(limit_ms - 300.0);
        if r == 0 {
            eval_home_wave(&pop, 2, 0, home_phase_ms * 0.35 / 1000.0, &mut home_archive, &opp_mix_weights);
        }
        let mut gen = 0usize; let mut last_g = 0.0;
        let g_int = (home_phase_ms / 5.0).clamp(180.0, 350.0);
        while cur_ms() < h_end {
            if cur_ms() - last_g < g_int { std::thread::sleep(Duration::from_millis(10)); continue; }
            last_g = cur_ms(); gen += 1;
            let mut ranked: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &opp_mix_weights).0, *p)).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let elites: Vec<Pos> = ranked.iter().take(12).map(|x| x.1).collect();
            let mut next_w: Vec<Pos> = elites.clone(); let mut seen: HashSet<Pos> = next_w.iter().copied().collect();
            for a in elites.iter().take(5) {
                for _ in 0..12 { let m = mutate_home(&mut rng, a, n, &spec.carry_idx); if seen.insert(m) { next_w.push(m); } }
            }
            while next_w.len() < 56 {
                let p = if !elites.is_empty() && rng.f64() < 0.8 {
                    let i1 = rng.gen(elites.len().min(8)); let a = elites[i1]; mutate_home(&mut rng, &a, n, &spec.carry_idx)
                } else { prior_pos_tactical(&mut rng, spec) };
                if seen.insert(p) { next_w.push(p); }
            }
            let off = (r as u32 * 500 + gen as u32 * 40) + 20_000;
            eval_home_wave(&next_w, 2, off, (g_int / 1000.0) * 0.85, &mut home_archive, &opp_mix_weights);
        }

        // ---- Phase 2: Opponent Best Response (Opp tries to find boards that maximize win vs current Top-5 Home elites) ----
        // budget ~38% of round. We do 2 mini-generations of opponent evolution (start with 96 diverse boards + 64 mutations of best counters).
        let opp_end = (cur_ms() + round_budget_ms * 0.38).min(limit_ms - 100.0);
        let mut home_top5: Vec<Pos> = {
            let mut ranked: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &opp_mix_weights).0, *p)).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let mut v = Vec::new();
            for (_, p) in ranked {
                if v.iter().all(|q: &Pos| hamming(q, &p, n) >= 1) { v.push(p); if v.len() >= 5 { break; } }
            }
            while v.len() < 5 { v.push(default_pos(spec)); }
            v
        };
        // Candidate opponent board indices in opp_cand_boards:
        let mut opp_scores: HashMap<usize, Vec<(f64, f64)>> = HashMap::new(); // board_idx -> vec of win-rates against each home elite? Store samples (win_of_home)
        // Simpler direct evaluation using job indices (eval_batch_parallel returns (job_idx, wd, adv)):
        // Build explicit jobs list and group by (oi, h_idx)
        let mut eval_opp_groups = |cands: &[usize], n_seeds: u32, seed_base: u32, timeout_s: f64, store: &mut HashMap<usize, Vec<f64>>, h_list: &[Pos]| {
            let mut jobs = Vec::new();
            for &oi in cands {
                for h_p in h_list.iter() {
                    for s in 0..n_seeds { jobs.push((*h_p, oi, seed_base + s)); }
                }
            }
            let res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &opp_cand_boards, rule, 400_001, &jobs, timeout_s);
            // aggregate mean wd against each h_p for each oi
            let per_o_group: usize = h_list.len() * n_seeds as usize;
            let mut tmp: HashMap<usize, Vec<f64>> = HashMap::new();
            for (orig_j, wd, _) in res {
                let oi = jobs[orig_j].1;
                // group per (oi, h_index) average:
                let hi = (orig_j % per_o_group) / (n_seeds as usize);
                // push wd keyed by (oi*16 + hi)? Store all raw wds per oi then average -> simple mean across h_list!
                tmp.entry(oi).or_default().push(wd);
            }
            for (oi, vals) in tmp {
                let mean_h_win: f64 = vals.iter().sum::<f64>() / vals.len() as f64;
                // OPPONENT wants to MINIMIZE home win rate (or maximize 1 - home_wd). Store opp_strength = 1 - mean_home_wd
                store.entry(oi).or_default().push(1.0 - mean_h_win);
            }
            let _ = per_o_group;
        };

        // Gen 0 of opponent BR: evaluate all first 96 diverse opponent boards on 2 seeds against home_top5
        let cands0: Vec<usize> = (0..opp_cand_boards.len().min(96)).collect();
        let opp_slice_ms = (opp_end - cur_ms()).max(50.0);
        let mut st1: HashMap<usize, Vec<f64>> = HashMap::new();
        eval_opp_groups(&cands0, 2, 100 + (r as u32) * 50, (opp_slice_ms * 0.85) / 1000.0, &mut st1, &home_top5);
        let mut best_oi_ranked: Vec<(f64, usize)> = st1.iter().map(|(&oi, v)| (v.iter().sum::<f64>() / v.len() as f64, oi)).collect();
        best_oi_ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());

        // Top adversary boards from round r: add them to opponent mixture with high weight!
        // We maintain an explicit list of "active adversary strategies" (board indices + weights).
        // New top-4 adversary strategies get weight proportional to their strength (only if they beat us >20%).
        let top_adversaries: Vec<(usize, f64)> = best_oi_ranked.iter().take(4).map(|x| (x.1, x.0)).collect();
        // Blend weights into opp_mix_weights: exponential/replicator update (weight *= exp(eta * win_rate_of_that_opp_against_us))
        // Compute each active opponent board's win rate against us in `opp_mix_weights`:
        let mut raw_weights = vec![0.05f64; n_ot]; // baseline small prior on all boards so never fully ignored
        raw_weights[0] += 0.15; // extra prior on opponent's conventional placement
        for &(oi, strength) in &top_adversaries {
            if oi < n_ot { raw_weights[oi] += 2.5 * strength.max(0.05); }
        }
        let tot_rw: f64 = raw_weights.iter().sum();
        for i in 0..n_ot { opp_mix_weights[i] = raw_weights[i] / tot_rw; }

        history.push(serde_json::json!({
            "t_ms": cur_ms(), "round": r, "home_archive": home_archive.len(),
            "top_opp_counters": top_adversaries.iter().map(|(oi, st)| serde_json::json!({"opp_idx": oi, "opp_win_strength": st})).collect::<Vec<_>>(),
        }));

        // ---- Phase 3: Now that opponent mix has updated to counter us, run a quick home re-optimization in remaining round budget ----
        // (The next loop iteration's Phase 1 does this naturally; on the last round we do an extra home verification round below.)
    }

    // Final Home Response & Showdown: use remaining budget to find home candidate with highest expected win rate vs converged opp_mix_weights,
    // verified on ALL active opponent boards with 12 common seeds each.
    let remain_ms = (limit_ms - cur_ms()).max(150.0);
    let mut pre_r: Vec<(f64, Pos)> = home_archive.keys().map(|p| (home_fitness(p, &home_archive, &opp_mix_weights).0, *p)).collect();
    pre_r.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    // Candidates to verify: take top 10 from search archive PLUS mutations around top-4
    let mut fin_cands: Vec<Pos> = pre_r.iter().take(10).map(|x| x.1).collect();
    for i in 0..4 {
        if i < fin_cands.len() {
            let m = mutate_home(&mut rng, &fin_cands[i], n, &spec.carry_idx);
            if !fin_cands.contains(&m) { fin_cands.push(m); }
        }
    }
    let fin_cands_n = fin_cands.len().min(14);
    fin_cands.truncate(fin_cands_n);

    // Select top 10 active opponent boards by mixture weight
    let mut mix_order: Vec<usize> = (0..n_ot).collect();
    mix_order.sort_by(|&a, &b| opp_mix_weights[b].partial_cmp(&opp_mix_weights[a]).unwrap());
    let active_opp_idx: Vec<usize> = mix_order.into_iter().take(10).collect();
    let wts: Vec<f64> = active_opp_idx.iter().map(|&oi| opp_mix_weights[oi]).collect();
    let wts_sum: f64 = wts.iter().sum();

    // Build temporary away boards vector for evaluation (active opponent boards)
    let val_boards: Vec<Vec<Unit>> = active_opp_idx.iter().map(|&oi| opp_train_pool[oi].clone()).collect();
    let ns_sd = 16u32;
    let mut jobs = Vec::new();
    for p in &fin_cands {
        for oi in 0..val_boards.len() {
            for s in 0..ns_sd { jobs.push((*p, oi, s)); }
        }
    }
    let res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &val_boards, rule, 7_777_777, &jobs, remain_ms / 1000.0);
    let n_per_cand = val_boards.len() * ns_sd as usize;
    let mut w_po = vec![vec![0.0f64; val_boards.len()]; fin_cands.len()];
    let mut n_po = vec![vec![0usize; val_boards.len()]; fin_cands.len()];
    for (orig_j, wd, _) in res {
        let pi = orig_j / n_per_cand; let oi = (orig_j % n_per_cand) / (ns_sd as usize);
        w_po[pi][oi] += wd; n_po[pi][oi] += 1;
    }
    let mut fin_scored: Vec<(f64, Pos)> = (0..fin_cands.len()).map(|pi| {
        let mut s = 0.0; let mut wsum = 0.0;
        for oi in 0..val_boards.len() {
            let wr = if n_po[pi][oi] > 0 { w_po[pi][oi] / n_po[pi][oi] as f64 } else { 0.0 };
            s += (wts[oi] / wts_sum) * wr; wsum += wts[oi] / wts_sum;
        }
        (if wsum > 0.0 { s / wsum } else { 0.0 }, fin_cands[pi])
    }).collect();
    fin_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let chosen: Vec<Pos> = fin_scored.iter().map(|x| x.1).collect();
    let _ = cur_ms();

    write_out(out_path, mode, budget_sec, trial, cur_ms(), &chosen, &opp_holdout_clean, &opp_train_pool, history);
    let _ = opp_reactive_opp_mix;
}

fn opp_scores_store() -> HashMap<usize, Vec<f64>> { HashMap::new() }

fn write_out(out_path: &str, mode: &str, budget_sec: f64, trial: u64, wall_ms: f64, chosen: &[Pos], heldout: &[Vec<Unit>], train_pool: &[Vec<Unit>], history: Vec<serde_json::Value>) {
    let out = serde_json::json!({
        "mode": mode, "budget_sec": budget_sec, "trial": trial, "actual_search_wall_ms": wall_ms,
        "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
        "n_heldout_boards": heldout.len(), "n_train_pool": train_pool.len(),
        "history": history,
    });
    std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    // save heldout boards separately so a separate verifier script can evaluate chosen positions on fresh seeds
    let hv_out = format!("{}.heldout_boards.json", out_path);
    let hv_val: Vec<serde_json::Value> = heldout.iter().map(|b| {
        serde_json::Value::Array(b.iter().map(|u| serde_json::json!([u.0, u.1, u.2.0, u.2.1, u.3.iter().map(|n| n.as_str()).collect::<Vec<_>>()])).collect())
    }).collect();
    std::fs::write(&hv_out, serde_json::to_string(&hv_val).unwrap()).unwrap();
    eprintln!("GAME {} trial={} budget={}s wall={:.0}ms chosen={} saved heldout {} boards", mode, trial, budget_sec, wall_ms, chosen.len(), heldout.len());
}

fn run_evalpos(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // evalpos <positions.json> <away_boards.json> <seeds> <seed_base> <threads> <rule: none|safe5>
    let pfile = args[0].as_str();
    let abfile = args[1].as_str();
    let seeds: u32 = args[2].parse().unwrap();
    let seed_base: u64 = args[3].parse().unwrap();
    let threads: usize = args[4].parse().unwrap();
    let rule = if args.get(5).map_or(false, |s| s == "safe5") { Some(safe5_rule()) } else { None };

    let pv: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pfile).unwrap()).unwrap();
    let positions: Vec<Pos> = pv.as_array().unwrap().iter().map(pos_from_json).collect();
    let av: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(abfile).unwrap()).unwrap();
    let away_boards: Vec<Vec<Unit>> = av.as_array().unwrap().iter().map(|arr| {
        arr.as_array().map(|a| parse_board(&serde_json::Value::Array(a.clone()))).unwrap_or_default()
    }).collect();

    let cpus: Vec<usize> = {
        let mut phys = Vec::new();
        for r in 0..8 { for ccd in 1..12 { phys.push(ccd * 16 + r * 2); } }
        let sibs: Vec<usize> = phys.iter().map(|x| x + 1).collect();
        let mut all = phys; all.extend(sibs);
        all.into_iter().take(threads).collect()
    };

    let mut jobs = Vec::new();
    for (pi, p) in positions.iter().enumerate() {
        for oi in 0..away_boards.len() {
            for s in 0..seeds { jobs.push((*p, oi, (pi * 100000 + (s as usize)) as u32)); }
        }
    }
    let t0 = Instant::now();
    // run in chunks of 30s timeout? Pass generous timeout for full fights
    let res = eval_batch_parallel(threads, &cpus, spec, rules, data, rnd, &away_boards, rule, seed_base, &jobs, 900.0);
    let mut acc: HashMap<(usize, usize), (f64, usize)> = HashMap::new();
    for (j, wd, _) in res.iter() {
        let pi = jobs[*j].2 as usize / 100000; let oi = jobs[*j].1;
        let e = acc.entry((pi, oi)).or_insert((0.0, 0)); e.0 += *wd; e.1 += 1;
    }
    let out: Vec<serde_json::Value> = (0..positions.len()).map(|pi| {
        let per_b: Vec<f64> = (0..away_boards.len()).map(|oi| acc.get(&(pi, oi)).map_or(0.0, |x| x.0 / x.1.max(1) as f64)).collect();
        serde_json::json!({ "i": pi, "per_board_wr": per_b })
    }).collect();
    std::fs::write(format!("{pfile}.out.json"), serde_json::to_string(&out).unwrap()).unwrap();
    eprintln!("EVALPOS {} pos x {} boards x {} seeds in {:.1}s ({} fights)", positions.len(), away_boards.len(), seeds, t0.elapsed().as_secs_f64(), res.len());
}
