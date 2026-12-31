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
type Pos = [u8; 8];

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

fn safe5_rule() -> EarlyStopRule {
    EarlyStopRule { min_sec: 6.0, loss_alive_diff: 5, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }
}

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

// ============================================================================
// Candidate-atomic persistent worker pool:
// Each queued item = ONE candidate's mini-job (evaluate on a list of (opp_idx, seed_id) pairs).
// A worker takes ONE candidate job and runs it to completion (0.3s–1.5s) — never splits a candidate's
// partial seed set into incomparable noise, and never waits on wave barriers.
// Workers write finished candidate scores into `done_map: HashMap<Pos, CandStats>` directly.
// ============================================================================

#[derive(Default, Clone)]
struct CandStats {
    // (opp_idx, seed_id) -> (wd, adv)
    obs: HashMap<(u16, u32), (f64, f64)>,
}

struct CandPool {
    queue: Mutex<VecDeque<(Pos, Vec<(u16, u32)>)>>,
    cv: Condvar,
    done_map: Mutex<HashMap<Pos, CandStats>>,
    stop: AtomicBool,
    away_boards: Vec<Vec<Unit>>, // for fixed-mode away_boards[0]; for game mode away_boards[oi]
    seed_base: u64,
    rule: Option<EarlyStopRule>,
    games_done: AtomicU64,
    cands_done: AtomicU64,
}

fn spawn_cand_pool<'a, 'b>(
    scope: &'a std::thread::Scope<'a, 'b>, threads: usize, cpus: &[usize], spec: &Spec,
    rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, away_boards: Vec<Vec<Unit>>,
    rule: Option<EarlyStopRule>, seed_base: u64,
) -> Arc<CandPool> {
    let pool = Arc::new(CandPool {
        queue: Mutex::new(VecDeque::new()), cv: Condvar::new(),
        done_map: Mutex::new(HashMap::new()), stop: AtomicBool::new(false),
        away_boards, seed_base, rule, games_done: AtomicU64::new(0), cands_done: AtomicU64::new(0),
    });
    for tid in 0..threads {
        let pool = pool.clone(); let spec = spec.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let cpus_v = cpus.to_vec();
        scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            // 1 untimed warmup fight per thread to warm Image VM caches, allocator arenas, Name tables
            w.eval_matchup(&spec, &default_pos(&spec), &pool.away_boards[0], 1234 + tid as u64, pool.rule);
            loop {
                if pool.stop.load(Ordering::Relaxed) { return; }
                let item = {
                    let mut q = pool.queue.lock().unwrap();
                    while q.is_empty() {
                        if pool.stop.load(Ordering::Relaxed) { return; }
                        let (g, _) = pool.cv.wait_timeout(q, Duration::from_millis(5)).unwrap();
                        q = g;
                    }
                    if pool.stop.load(Ordering::Relaxed) { return; }
                    q.pop_front().unwrap()
                };
                let (pos, pairs) = item;
                for &(oi, si) in &pairs {
                    if pool.stop.load(Ordering::Relaxed) { break; }
                    let ab = &pool.away_boards[oi as usize];
                    let seed = pool.seed_base.wrapping_add((si as u64).wrapping_mul(7919));
                    let (wd, adv, _) = w.eval_matchup(&spec, &pos, ab, seed, pool.rule);
                    pool.done_map.lock().unwrap().entry(pos).or_default().obs.insert((oi, si), (wd, adv));
                    pool.games_done.fetch_add(1, Ordering::Relaxed);
                }
                pool.cands_done.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    pool
}

/// Blocking-until-timeout batch evaluation for offline validation (no early exit, polls done_map for all submitted keys).
/// Here items are individual (pos, oi, si) jobs for maximum parallel efficiency; waits until all keys appear or global deadline.
fn run_eval_batch_blocking(pool: &Arc<CandPool>, jobs: &[(Pos, u16, u32)], timeout_s: f64) {
    {
        let mut q = pool.queue.lock().unwrap();
        for &(hp, oi, si) in jobs { q.push_back((hp, vec![(oi, si)])); }
    }
    pool.cv.notify_all();
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_s);
    let mut checked = 0usize;
    loop {
        {
            let dm = pool.done_map.lock().unwrap();
            let mut n_have = 0;
            for &(hp, oi, si) in jobs {
                if dm.get(&hp).map_or(false, |cs| cs.obs.contains_key(&(oi, si))) { n_have += 1; }
            }
            checked = n_have;
        }
        if checked >= jobs.len() || Instant::now() >= deadline { break; }
        std::thread::sleep(Duration::from_millis(20));
    }
}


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
fn hamming(a: &Pos, b: &Pos, n: usize) -> usize { (0..n).filter(|&i| a[i] != b[i]).count() }

fn write_out(out_path: &str, mode: &str, budget_sec: f64, trial: u64, wall_ms: f64, chosen: &[Pos], heldout: &[Vec<Unit>]) {
    let out = serde_json::json!({
        "mode": mode, "budget_sec": budget_sec, "trial": trial, "actual_search_wall_ms": wall_ms,
        "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
        "n_heldout_boards": heldout.len(),
    });
    std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    let hv_out = format!("{}.heldout_boards.json", out_path);
    let hv_val: Vec<serde_json::Value> = heldout.iter().map(|b| {
        serde_json::Value::Array(b.iter().map(|u| serde_json::json!([u.0, u.1, u.2.0, u.2.1, u.3.iter().map(|n| n.as_str()).collect::<Vec<_>>()])).collect())
    }).collect();
    std::fs::write(&hv_out, serde_json::to_string(&hv_val).unwrap()).unwrap();
    eprintln!("GAME {} trial={} budget={}s wall={:.0}ms chosen={} heldout={}", mode, trial, budget_sec, wall_ms, chosen.len(), heldout.len());
    use std::io::Write as _;
    let _ = std::io::stderr().flush();
    std::process::exit(0);
}

fn cpu_list_88(threads: usize) -> Vec<usize> {
    let mut phys = Vec::new();
    for r in 0..8 { for ccd in 1..12 { phys.push(ccd * 16 + r * 2); } }
    let sibs: Vec<usize> = phys.iter().map(|x| x + 1).collect();
    let mut all = phys; all.extend(sibs);
    all.into_iter().take(threads).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let (spec, rnd) = load_spec(&args[2]);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    { let _img = Image::load_default(); }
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
    match mode {
        "game" => run_bilateral_game(&spec, &rules, &data, &rnd, &args[3..]),
        "matrix_game" => run_matrix_game(&spec, &rules, &data, &rnd, &args[3..]),
        "evalpos" => run_evalpos(&spec, &rules, &data, &rnd, &args[3..]),
        _ => panic!("unknown mode {mode}"),
    }
}

fn run_bilateral_game(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // args: mode budget_sec threads trial out.json [init_pool_file]
    let mode = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args[3].parse().unwrap();
    let out_path = args[4].as_str();
    let init_pool_file = args.get(5).cloned();
    let cpus = cpu_list_88(threads);
    let rule = Some(safe5_rule());

    // Pre-create away_boards superset: [0..128] = train_pool, [128..176] = heldout boards (for dedicated BR pool or validation pool)
    let train_pool = build_opp_pressure_pool(spec, 444_000 + trial * 17, 128, false);
    let heldout_pool_all = build_opp_pressure_pool(spec, 9_911_223, 96, false);
    let train_sigs: HashSet<Vec<(i32, i32)>> = train_pool.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
    let heldout_clean: Vec<Vec<Unit>> = heldout_pool_all.into_iter().filter(|b| {
        !train_sigs.contains(&b.iter().map(|u| u.2).collect::<Vec<_>>())
    }).take(24).collect();

    // Persistent pool 1 (home search): away_boards = train_pool, seeded with rule (safe5).
    // Persistent pool 2 (opponent best-response): away_boards = train_pool too, and we encode (opp_idx, h_elite_idx, seed) using
    // a dedicated set of synthetic Pos keys? NO — cleaner: run OPPONENT BR on pool 2 where `home_pos` passed to eval_matchup is our elite position,
    // and we keep track via a SECOND pool instance per BR phase with away_boards = candidate opponent boards!
    // Since BR only happens a few times and needs strict wall-clock timing (cannot block on scope join), give pool 2 a fixed away_boards list = candidate opp boards (96 boards):
    // Then to test opponent board `oi` against home elite `h`, we pass home_pos = `h_pos`, away_board = train_pool[oi] (same pool 1 away_boards!),
    // and we distinguish BR results from Home results by `done_map` key collision — avoid collision by giving pool 2 its OWN separate done_map!
    // YES: spawn pool 2 with away_boards = train_pool too (identical boards!), and pool 2 has its own independent queue & done_map!
    std::thread::scope(|scope| {
        let hp_pool = spawn_cand_pool(scope, threads, &cpus, spec, rules, data, rnd, train_pool.clone(), rule, 100_003);
        // Pool 2 for opponent BR gets half the threads? Both pools spawn `threads` threads — oversubscription during home phase if both active.
        // Instead: use ONE pool, and distinguish BR jobs by wrapping home_pos's high bit? Pos is [u8;8] all used for 8 home units; can shift a dummy rotation?
        // SIMPLEST CLEAN SOLUTION: run opponent BR on a second pool with `threads` threads, but BEFORE starting home search STOP pool 2, and only wake pool 2 during BR phases by pausing pool 1!
        // Add `pause` AtomicBool to CandPool? Simpler: pool 1 and pool 2 BOTH share a single `queue`? No.
        // Cleanest with zero extra code: one single CandPool whose `away_boards` is train_pool, and for BR we encode (oi, h_idx) into a virtual `home_pos` key in done_map ONLY AFTER RESULTS return?
        // Use a tiny 2nd pool with 0 dedicated threads by adding tasks tagged? Keep it dead simple: spawn ONE pool of `threads` workers; BR jobs are added as (dummy_pos_key, vec![(oi_for_away_board, si)]) where `away_boards` of the single pool includes BOTH home evaluation boards AND opponent candidate boards — and a job for BR needs to place OUR home elite at home, so home_pos is the real home elite, which would collide with home evaluation on same (oi, si).
        // Collision avoided if BR uses seed indices `si` in range 80_000_000+ AND (oi, si) only read from done_map of dummy entries! Even simpler: read BR results from a dedicated `br_results` map? Let's just add `results_by_uid` to CandPool for BR!
        run_bilateral_game_impl(scope, spec, rules, data, rnd, mode, budget_sec, threads, trial, out_path, init_pool_file, &cpus, rule, &train_pool, &heldout_clean, &hp_pool);
    });
}

fn run_bilateral_game_impl(
    _scope: &std::thread::Scope<'_, '_>, spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round,
    mode: &str, budget_sec: f64, threads: usize, trial: u64, out_path: &str, init_pool_file: Option<String>,
    cpus: &[usize], rule: Option<EarlyStopRule>, train_pool: &[Vec<Unit>], heldout_clean: &[Vec<Unit>], hp_pool: &Arc<CandPool>,
) {
    // Warm up threads before starting budget clock: hp_pool workers each run 1 warmup fight at startup (~0.6s)
    std::thread::sleep(Duration::from_millis(1200));

    let t0 = Instant::now();
    let limit_ms = budget_sec * 1000.0;
    let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;
    let n = spec.n_home;
    let mut rng = Rng(777_777 + trial.wrapping_mul(991));
    let base_pos = default_pos(spec);
    let mx_pos = mirror_x(&base_pos, n);

    let push_cand = |pool: &Arc<CandPool>, pos: &Pos, pairs: &[(u16, u32)], to_front: bool| {
        let mut q = pool.queue.lock().unwrap();
        if to_front { q.push_front((*pos, pairs.to_vec())); } else { q.push_back((*pos, pairs.to_vec())); }
        drop(q);
        pool.cv.notify_all();
    };

    // Opponent mixture weights over train_pool for IBR; for single10 board 0 only; for pool_game static mix.
    let mut ibr_mix: Vec<f64> = vec![0.5 / (train_pool.len().max(2) - 1) as f64; train_pool.len()];
    ibr_mix[0] = 0.4;

    let opp_for_seed = |cur_mix: &[f64], si: u32| -> u16 {
        if mode == "single10" { return 0; }
        if mode == "pool_game" {
            // 30% board 0, 70% spread on boards 1..8
            if si % 10 < 3 { return 0; }
            return (1 + ((si * 7) % 8) as usize) as u16;
        }
        let u = ((si.wrapping_mul(2_654_435_761) ^ (trial as u32).wrapping_mul(99991)) % 10_000) as f64 / 10_000.0;
        let mut acc = 0.0;
        for (i, &w) in cur_mix.iter().enumerate() { acc += w; if u <= acc { return i as u16; } }
        0
    };

    let score_cand = |cs: &CandStats, min_req: usize| -> (f64, f64, usize) {
        if cs.obs.len() < min_req { return (-1.0, 0.0, cs.obs.len()); }
        let n = cs.obs.len();
        let w: f64 = cs.obs.values().map(|x| x.0).sum();
        let a: f64 = cs.obs.values().map(|x| x.1).sum();
        let prior_n = 0.8; let prior_w = if mode == "single10" { 0.10 } else { 0.12 };
        let shr = (w + prior_w) / (n as f64 + prior_n);
        (shr + 0.01 * (a / n as f64), w / n as f64, n)
    };

    // Build initial population (optionally seeded by precomputed pool)
    let mut initial: Vec<Pos> = Vec::new();
    if let Some(f) = &init_pool_file {
        if let Ok(txt) = std::fs::read_to_string(f) {
            if let Ok(pv) = serde_json::from_str::<serde_json::Value>(&txt) {
                if let Some(arr) = pv.as_array() {
                    for item in arr.iter().take(64) { initial.push(pos_from_json(item)); }
                }
            }
        }
    }
    initial.push(base_pos); initial.push(mx_pos);
    while initial.len() < (if budget_sec <= 2.0 { 64 } else { 100 }) { initial.push(prior_pos_tactical(&mut rng, spec)); }
    let mut s_seen = HashSet::new();
    initial.retain(|p| s_seen.insert(*p));

    for p in &initial {
        let sids = [0u32, 1];
        let pairs: Vec<(u16, u32)> = sids.iter().map(|&s| (opp_for_seed(&ibr_mix, s), s)).collect();
        push_cand(hp_pool, p, &pairs, false);
    }

    let gen_interval_ms = if budget_sec <= 1.5 { 200.0 } else if budget_sec <= 4.0 { 380.0 } else { 600.0 };
    let mut gen = 0usize;
    let mut last_gen_ms = 0.0f64;

    // IBR best-response schedule: rounds = 4 (for 10s) -> BR phase at 1.8s, 4.0s, 6.2s, 8.0s (each BR takes ~700ms to evaluate 32 opp candidates x 4 home elites x 2 seeds = 256 fights).
    // Run BR using a SECOND small pool spawned ONCE with its own threads (cpus 1..1? No, share CPU cores -> instead run BR on hp_pool using direct per-job blocking helper? hp_pool stores by pos).
    // Cleanest BR on hp_pool: for BR, we evaluate home elites against 32 candidate opponent boards by temporarily pushing (home_pos, (oi, si_in_br_range)) — this DOES write into home archive for that home_pos with opponent oi and seed si_in_br_range!
    // If si is drawn from `br_seed_pool` (si in 70_000_000..80_000_000), score_cand later would include these opponent-biased samples and bias home archive!
    // Solution: filter score_cand to ONLY use seeds < 80_000_000! BR jobs use si >= 80_000_000, and we read BR results from done_map directly filtering si >= 80_000_000!
    let is_br_si = |si: u32| -> bool { si >= 80_000_000 };
    // Redefine score_cand filtering out BR seed ids:
    let score_cand_clean = |cs: &CandStats, min_req: usize| -> (f64, f64, usize) {
        let vals: Vec<(f64, f64)> = cs.obs.iter().filter(|(k, _)| !is_br_si(k.1)).map(|(_, &v)| v).collect();
        if vals.len() < min_req { return (-1.0, 0.0, vals.len()); }
        let n = vals.len();
        let w: f64 = vals.iter().map(|x| x.0).sum(); let a: f64 = vals.iter().map(|x| x.1).sum();
        let prior_n = 0.8; let prior_w = if mode == "single10" { 0.10 } else { 0.12 };
        let shr = (w + prior_w) / (n as f64 + prior_n);
        (shr + 0.01 * (a / n as f64), w / n as f64, n)
    };

    let mut br_done_rounds = 0usize;
    let br_round_count = if budget_sec < 4.5 { 2 } else { 4 };
    let first_br_ms = if budget_sec >= 8.0 { 1800.0 } else { 1100.0 };
    let br_spacing_ms = (limit_ms - first_br_ms - 1500.0).max(1000.0) / (br_round_count as f64);

    while cur_ms() < limit_ms - (budget_sec * 0.10 * 1000.0).min(850.0).max(150.0) {
        // Trigger an opponent Best-Response phase when schedule reached
        if mode == "ibr" && br_done_rounds < br_round_count && cur_ms() >= first_br_ms + (br_done_rounds as f64) * br_spacing_ms {
            let round_start = cur_ms();
            let br_time_budget_ms = if budget_sec >= 8.0 { 1300.0 } else { 800.0 };
            // Pick current top 4 home elites (scored on clean home seeds)
            let h_top = {
                let dm = hp_pool.done_map.lock().unwrap();
                let mut r: Vec<(f64, Pos)> = dm.iter().filter_map(|(p, cs)| { let (f, _, n) = score_cand_clean(cs, 2); if n >= 2 { Some((f, *p)) } else { None } }).collect();
                r.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                let mut v = Vec::new();
                for (_, p) in r { if v.iter().all(|q: &Pos| hamming(q, &p, n) >= 2) { v.push(p); if v.len() >= 4 { break; } } }
                if v.is_empty() { v.push(base_pos); }
                v
            };
            // Candidate opponent boards: pick 24 diverse opponent boards from train_pool (indices 1..96) + board 0 & mirror
            let opp_cand_ois: Vec<u16> = {
                let mut v = vec![0u16, 1u16];
                for k in 0..22 { v.push((2 + ((br_done_rounds * 23 + k * 7) % 90)) as u16); }
                v
            };
            // Submit each (home_elite, opp_board, 2 BR seeds) to hp_pool; reads from done_map after br_wait_ms (capped!)
            let br_s_base = 80_000_000u32 + (br_done_rounds as u32) * 10_000;
            for &h in &h_top {
                for &oi in &opp_cand_ois {
                    let pairs = [(oi, br_s_base), (oi, br_s_base + 1)];
                    push_cand(hp_pool, &h, &pairs, false);
                }
            }
            let wait_deadline_ms = (round_start + br_time_budget_ms).min(limit_ms - 900.0);
            while cur_ms() < wait_deadline_ms { std::thread::sleep(Duration::from_millis(10)); }

            // Read BR results: for each opponent board oi, mean home-win rate across h_top (and BR seeds completed) -> opponent strength = 1 - home_wr
            let dm = hp_pool.done_map.lock().unwrap();
            let mut oi_strength: Vec<(u16, f64)> = Vec::new();
            for &oi in &opp_cand_ois {
                let mut vals = Vec::new();
                for &h in &h_top {
                    if let Some(cs) = dm.get(&h) {
                        for s in [br_s_base, br_s_base + 1] {
                            if let Some(&v) = cs.obs.get(&(oi, s)) { vals.push(v.0); }
                        }
                    }
                }
                if !vals.is_empty() {
                    let home_wr = vals.iter().sum::<f64>() / vals.len() as f64;
                    oi_strength.push((oi, 1.0 - home_wr)); // higher = opponent beats us harder
                }
            }
            drop(dm);
            oi_strength.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
            // Replicator update of opponent mixture: boost top-5 adversarial boards that exploit our current elites!
            // Decay all weights by 0.6 and redistribute 0.4 mass: 60% of that to current top counters (concentration ~0.06 each), 40% uniform
            let mut new_mix = vec![0.0f64; train_pool.len()];
            for i in 0..train_pool.len() { new_mix[i] = ibr_mix[i] * 0.55; }
            new_mix[0] += 0.10; // retain anchor on opponent default board (10%)
            let top_c: usize = oi_strength.len().min(5);
            let mut cnt_pos = 0;
            for &(oi, st) in oi_strength.iter().take(5) {
                if st > 0.35 {
                    new_mix[oi as usize] += (0.30 / top_c.max(1) as f64) * (st / 0.7).min(1.5);
                    cnt_pos += 1;
                }
            }
            if cnt_pos == 0 {
                // even if no single board crushes us, reinforce top 2 relative counters mildly
                for &(oi, _) in oi_strength.iter().take(2) { new_mix[oi as usize] += 0.06; }
            }
            // normalize
            let ssum: f64 = new_mix.iter().sum();
            for x in new_mix.iter_mut() { *x /= ssum; }
            ibr_mix = new_mix;
            br_done_rounds += 1;
            // Clear stale home queue items that don't match new mix? Keep queue bounded: trim queue to <= threads*4
            {
                let mut q = hp_pool.queue.lock().unwrap();
                while q.len() > threads * 3 { q.pop_back(); }
            }
            hp_pool.cv.notify_all();
            continue;
        }

        // Home improvement step
        if cur_ms() - last_gen_ms >= gen_interval_ms {
            last_gen_ms = cur_ms(); gen += 1;
            let dm = hp_pool.done_map.lock().unwrap();
            let mut ranked: Vec<(f64, Pos)> = dm.iter().filter_map(|(p, cs)| {
                let (f, _, n) = score_cand_clean(cs, 2);
                if n >= 2 { Some((f, *p)) } else { None }
            }).collect();
            drop(dm);
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let elites: Vec<Pos> = ranked.iter().take(12).map(|x| x.1).collect();

            // Verify top elites on fresh common seeds (so seed selection doesn't overfit)
            for &e in elites.iter().take(8) {
                let s_base = 1000 + (gen as u32) * 32;
                let pairs: Vec<(u16, u32)> = (0..4u32).map(|j| { let s = s_base + j; (opp_for_seed(&ibr_mix, s), s) }).collect();
                push_cand(hp_pool, &e, &pairs, true);
            }

            let mut next_w: Vec<Pos> = Vec::new();
            let mut seen: HashSet<Pos> = elites.iter().copied().collect();
            for (ei, a) in elites.iter().take(5).enumerate() {
                let u = if ei % 2 == 0 { spec.carry_idx[0] } else { spec.carry_idx.get(1).copied().unwrap_or(0) };
                for k in 0..10 {
                    let cell = ((k * 3 + gen + ei) % 28) as u8;
                    let mut p = *a; p[u] = cell;
                    if seen.insert(p) { next_w.push(p); }
                }
                for _ in 0..4 {
                    let mp = mutate_home(&mut rng, a, n, &spec.carry_idx);
                    if seen.insert(mp) { next_w.push(mp); }
                }
            }
            while next_w.len() < (if budget_sec <= 1.5 { 40 } else { 60 }) {
                let p = if !elites.is_empty() && rng.f64() < 0.7 {
                    let i1 = rng.gen(elites.len().min(8)); let i2 = rng.gen(elites.len().min(8));
                    let a = elites[i1]; let b = elites[i2];
                    crossover_home(&mut rng, &a, &b, n)
                } else { prior_pos_tactical(&mut rng, spec) };
                if seen.insert(p) { next_w.push(p); }
            }
            let s_base2 = 50_000 + (gen as u32) * 64;
            let n_s_new = if budget_sec <= 1.5 { 2 } else { 3 };
            for p in &next_w {
                let pairs: Vec<(u16, u32)> = (0..n_s_new as u32).map(|j| { let s = s_base2 + j; (opp_for_seed(&ibr_mix, s), s) }).collect();
                push_cand(hp_pool, p, &pairs, false);
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }

    // Final Showdown: top 8 candidates verified on exact same fresh seeds vs active opponent boards (paired!)
    let remaining_ms = (limit_ms - cur_ms()).max(80.0);
    let pre: Vec<Pos> = {
        let dm = hp_pool.done_map.lock().unwrap();
        let mut r: Vec<(f64, Pos)> = dm.iter().map(|(p, cs)| (score_cand_clean(cs, 1).0, *p)).collect();
        r.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        r.into_iter().map(|x| x.1).collect()
    };
    let mut top8: Vec<Pos> = Vec::new();
    for p in pre {
        if !top8.contains(&p) { top8.push(p); if top8.len() >= 8 { break; } }
    }
    while top8.len() < 8 { top8.push(base_pos); }

    let sd_pairs: Vec<(u16, u32)> = if mode == "single10" {
        (0..8u32).map(|j| (0u16, 900_000 + j)).collect()
    } else {
        // 8 active opponent boards sampled deterministically from top-weight boards of current mix
        let mut m_idx: Vec<usize> = (0..train_pool.len()).collect();
        m_idx.sort_by(|&a, &b| ibr_mix[b].partial_cmp(&ibr_mix[a]).unwrap());
        (0..8usize).map(|k| { let oi = m_idx[k % m_idx.len()] as u16; (oi, 900_000 + k as u32) }).collect()
    };
    let mut sd_jobs = Vec::new();
    for &p in &top8 { for &(oi, si) in &sd_pairs { sd_jobs.push((p, oi, si)); } }
    run_eval_batch_blocking(hp_pool, &sd_jobs, remaining_ms / 1000.0);
    let dm = hp_pool.done_map.lock().unwrap();
    let mut fin_scored: Vec<(f64, Pos)> = top8.iter().map(|p| {
        let cs = dm.get(p).cloned().unwrap_or_default();
        let vals: Vec<f64> = sd_pairs.iter().filter_map(|k| cs.obs.get(k).map(|x| x.0)).collect();
        let (hist_f, _, _) = score_cand_clean(&cs, 1);
        let sd_mean = if vals.is_empty() { hist_f } else { vals.iter().sum::<f64>() / vals.len() as f64 };
        (0.55 * sd_mean + 0.45 * hist_f, *p)
    }).collect();
    fin_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let chosen: Vec<Pos> = fin_scored.into_iter().map(|x| x.1).collect();
    write_out(out_path, mode, budget_sec, trial, cur_ms(), &chosen, heldout_clean);
    let _ = (rules, data, rnd, cpus, rule, threads, _scope);
}

fn run_evalpos(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let pfile = args[0].as_str();
    let abfile = args[1].as_str();
    let seeds: u32 = args[2].parse().unwrap();
    let seed_base: u64 = args[3].parse().unwrap();
    let threads: usize = args[4].parse().unwrap();
    let rule = if args.get(5).map_or(false, |s| s == "safe5") { Some(safe5_rule()) } else { None };

    let pv: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pfile).unwrap()).unwrap();
    let positions = Arc::new(pv.as_array().unwrap().iter().map(pos_from_json).collect::<Vec<Pos>>());
    let av: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(abfile).unwrap()).unwrap();
    let away_boards = Arc::new(av.as_array().unwrap().iter().map(|arr| {
        arr.as_array().map(|a| parse_board(&serde_json::Value::Array(a.clone()))).unwrap_or_default()
    }).collect::<Vec<Vec<Unit>>>());
    let cpus = cpu_list_88(threads);
    let t0 = Instant::now();

    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let total_jobs = positions.len() * away_boards.len() * (seeds as usize);
    let out_map: Arc<Vec<Mutex<f64>>> = Arc::new((0..total_jobs).map(|_| Mutex::new(0.0f64)).collect());
    let n_done_flags: Arc<Vec<AtomicBool>> = Arc::new((0..total_jobs).map(|_| AtomicBool::new(false)).collect());

    std::thread::scope(|scope| {
        for tid in 0..threads {
            let spec = spec.clone();
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let next = next.clone(); let done = done.clone();
            let out_map = out_map.clone(); let done_flags = n_done_flags.clone();
            let positions = positions.clone(); let away_boards = away_boards.clone();
            let cpus_v = cpus.clone();
            scope.spawn(move || {
                set_affinity(&cpus_v, tid);
                let mut w = Worker::new(&rules, &data, &rnd);
                w.eval_matchup(&spec, &default_pos(&spec), &away_boards[0], 555 + tid as u64, rule);
                loop {
                    let j = next.fetch_add(1, Ordering::Relaxed);
                    if j >= total_jobs { break; }
                    let pi = j / (away_boards.len() * seeds as usize);
                    let rem = j % (away_boards.len() * seeds as usize);
                    let oi = rem / (seeds as usize);
                    let si = rem % (seeds as usize);
                    let hp = positions[pi];
                    let seed = seed_base.wrapping_add((si as u64).wrapping_mul(7919));
                    let (wd, _, _) = w.eval_matchup(&spec, &hp, &away_boards[oi], seed, rule);
                    *out_map[j].lock().unwrap() = wd;
                    done_flags[j].store(true, Ordering::Relaxed);
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        let t_start = Instant::now();
        while done.load(Ordering::Relaxed) < total_jobs && t_start.elapsed().as_secs() < 1800 {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let out: Vec<serde_json::Value> = (0..positions.len()).map(|pi| {
        let per_b: Vec<f64> = (0..away_boards.len()).map(|oi| {
            let mut s = 0.0; let mut n = 0usize;
            for si in 0..(seeds as usize) {
                let j = pi * (away_boards.len() * seeds as usize) + oi * (seeds as usize) + si;
                if n_done_flags[j].load(Ordering::Relaxed) { s += *out_map[j].lock().unwrap(); n += 1; }
            }
            if n == 0 { 0.0 } else { s / n as f64 }
        }).collect();
        serde_json::json!({ "i": pi, "per_board_wr": per_b })
    }).collect();
    std::fs::write(format!("{pfile}.out.json"), serde_json::to_string(&out).unwrap()).unwrap();
    eprintln!("EVALPOS {} pos x {} boards x {} seeds in {:.1}s", positions.len(), away_boards.len(), seeds, t0.elapsed().as_secs_f64());
    use std::io::Write as _;
    let _ = std::io::stderr().flush();
    std::process::exit(0);
}

/// 12 human-plausible opponent pressure-move archetypes (human prior weighted):
/// 0: original default placement (weight highest)
/// 1: mirror_x
/// 2-5: main carry swapped with left/right backline flanks (last-second corner shift)
/// 6-8: front tank shifted to left/right/center edge to intercept our carry
/// 9-11: swap two frontline units (classic last-second bodyguard swap)
fn human_opp_archetypes(spec: &Spec) -> Vec<(Vec<Unit>, f64, String)> {
    let away = &spec.away_base;
    let mut out: Vec<(Vec<Unit>, f64, String)> = Vec::new();
    out.push((away.clone(), 3.0, "opp_default".into())); // weight 3 -> 3/(3+1+...) highest prior
    out.push((away.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect(), 1.5, "opp_mirror".into()));

    // find main carry index
    let mut carry_i = 0usize; let mut best_sc = -1i32;
    for (i, u) in away.iter().enumerate() {
        let mut sc = u.3.len() as i32 * 10;
        for kw in ["Jhin", "Jinx", "Vayne", "Ahri", "Yasuo", "Yone", "Kayle", "Viego"] {
            if u.0.contains(kw) { sc += 100; }
        }
        if sc > best_sc { best_sc = sc; carry_i = i; }
    }

    let do_swap = |base: &[Unit], i: usize, j: usize| -> Vec<Unit> {
        let mut b = base.to_vec(); b[i].2 = base[j].2; b[j].2 = base[i].2; b
    };

    // carry lateral / corner moves via swapping with another backline unit or free cell occupant
    let mut carry_targets = Vec::new();
    for &c in &[0i32, 6, 1, 5, 2, 4] {
        for &r in &[0i32, 1] {
            if let Some(j) = away.iter().position(|u| u.2 == (r, c)) {
                if j != carry_i { carry_targets.push(j); }
            }
        }
    }
    carry_targets.sort(); carry_targets.dedup();
    for &j in carry_targets.iter().take(4) {
        out.push((do_swap(away, carry_i, j), 1.0, format!("opp_carry_swap_{}", j)));
    }

    // tank 0 swaps with other frontline units (cols 0, 6, center)
    let mut front_js: Vec<usize> = (0..away.len()).filter(|&i| i != 0 && away[i].2.0 >= 2).collect();
    front_js.sort_by_key(|&j| (away[j].2.1 - 3).abs());
    // pick leftmost, rightmost, mid
    if front_js.len() >= 2 {
        out.push((do_swap(away, 0, front_js[0]), 1.0, "opp_tank_swap_a".into()));
        out.push((do_swap(away, 0, *front_js.last().unwrap()), 1.0, "opp_tank_swap_b".into()));
    }

    // swap carry with a mid-row unit (row 1/2)
    if let Some(jm) = away.iter().position(|u| u.2.0 == 1 || u.2.0 == 2) {
        if jm != carry_i { out.push((do_swap(away, carry_i, jm), 0.8, "opp_carry_inner".into())); }
    }
    // one more swap: frontline swap not involving tank 0
    let fl: Vec<usize> = (0..away.len()).filter(|&i| away[i].2.0 >= 2).collect();
    if fl.len() >= 3 {
        out.push((do_swap(away, fl[1], fl[2]), 0.7, "opp_front_swap2".into()));
    }
    out
}

fn run_matrix_game(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // args: <sub_mode: single|matrix> <budget_sec> <threads> <trial> <out.json>
    // "single": pure single-sided hillclimb on opponent default board for whole budget
    // "matrix": first 45% budget hillclimbs on a blend (60% default + 40% top archetypes), last 55% budget runs exact matrix
    //           evaluation of top 16 candidates across all 12 human archetypes (4 common seeds each -> 16*12*4 = 768 fights)
    let sub_mode = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args[3].parse().unwrap();
    let out_path = args[4].as_str();
    let cpus = cpu_list_88(threads);
    let rule = Some(safe5_rule());

    let arch = human_opp_archetypes(spec);
    let n_arch = arch.len();
    let arch_weights: Vec<f64> = arch.iter().map(|x| x.1).collect();
    let wsum: f64 = arch_weights.iter().sum();
    let norm_w: Vec<f64> = arch_weights.iter().map(|w| w / wsum).collect();

    // Away board table for pool: [0..n_arch-1] = archetype boards
    let away_boards: Vec<Vec<Unit>> = arch.iter().map(|x| x.0.clone()).collect();
    let mut sargs: Vec<String> = args.to_vec();
    // Reuse CandPool engine directly:
    std::thread::scope(|scope| {
        let p = spawn_cand_pool(scope, threads, &cpus, spec, rules, data, rnd, away_boards.clone(), rule, 100_003);
        // Warm-up 1 fight per worker (~0.5s, outside budget)
        std::thread::sleep(Duration::from_millis(900));

        let t0 = Instant::now();
        let limit_ms = budget_sec * 1000.0;
        let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;
        let n = spec.n_home;
        let mut rng = Rng(31337 + trial * 7919);
        let base_pos = default_pos(spec);
        let mx_pos = mirror_x(&base_pos, n);

        // Phase 1: exploration + hillclimb to build candidate pool (first 45% for matrix, 100% for single)
        let explore_end_ms = if sub_mode == "matrix" { limit_ms * 0.45 } else { limit_ms * 0.92 };
        let mut pop: Vec<Pos> = vec![base_pos, mx_pos];
        while pop.len() < 96 { pop.push(prior_pos_tactical(&mut rng, spec)); }

        // Push initial population on 2 seeds vs board 0 (or archetype mix for matrix)
        for pos in &pop {
            let pairs: Vec<(u16, u32)> = if sub_mode == "single" || pos == &base_pos {
                vec![(0, 0), (0, 1)]
            } else {
                // half on board 0, half on archetype board 1..n_arch-1
                vec![(0, 2), ((1 + (rng.gen(n_arch - 1))) as u16, 3)]
            };
            push_pair_to_pool(&p, *pos, pairs);
        }

        eprintln!("DBG phase1 start limit_ms={} explore_end_ms={}", limit_ms, explore_end_ms);
        let mut gen = 0usize; let mut last_g = 0.0;
        while cur_ms() < explore_end_ms {
            if cur_ms() - last_g < 320.0 { std::thread::sleep(Duration::from_millis(10)); continue; }
            last_g = cur_ms(); gen += 1;
            let dm = p.done_map.lock().unwrap();
            let mut ranked: Vec<(f64, Pos)> = dm.iter().filter_map(|(pos, cs)| {
                if cs.obs.len() >= 2 {
                    let w: f64 = cs.obs.values().map(|x| x.0).sum();
                    let a: f64 = cs.obs.values().map(|x| x.1).sum();
                    Some(((w + 0.1) / (cs.obs.len() as f64 + 0.5) + 0.01 * a / cs.obs.len() as f64, *pos))
                } else { None }
            }).collect();
            drop(dm);
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let elites: Vec<Pos> = ranked.iter().take(12).map(|x| x.1).collect();
            let mut next_w = Vec::new(); let mut seen: HashSet<Pos> = HashSet::new();
            for &e in &elites { seen.insert(e); next_w.push(e); }
            for (ei, a) in elites.iter().take(5).enumerate() {
                let u = spec.carry_idx[ei % spec.carry_idx.len()].min(n - 1);
                for k in 0..12 {
                    let mut q = *a; q[u] = ((k * 2 + gen + ei) % 28) as u8;
                    if seen.insert(q) { next_w.push(q); }
                }
            }
            while next_w.len() < 56 {
                let q = if !elites.is_empty() { let ep = elites[rng.gen(elites.len().min(8))]; mutate_home(&mut rng, &ep, n, &spec.carry_idx) } else { prior_pos_tactical(&mut rng, spec) };
                if seen.insert(q) { next_w.push(q); }
            }
            for pos in &next_w {
                let pairs = if sub_mode == "single" { vec![(0, (10000 + gen * 8) as u32), (0, (10001 + gen * 8) as u32)] }
                            else { vec![(0, (10000 + gen * 8) as u32), ((1 + (gen + rng.gen(n_arch - 1)) % (n_arch - 1)) as u16, (10001 + gen * 8) as u32)] };
                push_pair_to_pool(&p, *pos, pairs);
            }
        }

        eprintln!("DBG phase1 end cur_ms={}", cur_ms());
        // Phase 2: MATRIX SHOWDOWN — pick top 14 diverse candidates (plus base & mirror) and evaluate EVERY candidate against
        // EVERY archetype board on the EXACT SAME 4 common seed IDs (per archetype) for exact apples-to-apples matrix!
        let pre_rank = {
            let dm = p.done_map.lock().unwrap();
            let mut r: Vec<(f64, Pos)> = dm.iter().map(|(pos, cs)| {
                let w: f64 = cs.obs.values().map(|x| x.0).sum();
                (w / cs.obs.len().max(1) as f64, *pos)
            }).collect();
            r.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            r
        };
        let mut fin_cands: Vec<Pos> = vec![base_pos, mx_pos];
        for (_, pos) in pre_rank {
            if !fin_cands.contains(&pos) { fin_cands.push(pos); if fin_cands.len() >= 14 { break; } }
        }
        while fin_cands.len() < 14 { fin_cands.push(base_pos); }

        eprintln!("DBG before matrix submit cur_ms={} n_cands={}", cur_ms(), fin_cands.len());
        // Submit matrix jobs (14 cands x n_arch x 4 seeds) using pair evaluator with bounded time
        let remain_ms = (limit_ms - cur_ms()).max(100.0);
        let mut all_m_jobs: Vec<(Pos, u16, u32)> = Vec::new();
        let base_si = 700_000u32;
        for pos in &fin_cands {
            for oi in 0..n_arch {
                for s in 0..4u32 { all_m_jobs.push((*pos, oi as u16, base_si + (oi as u32) * 100 + s)); }
            }
        }
        // Run matrix jobs via temporary fresh pool for exact clean matrix? Use p.done_map after clearing it so only matrix results exist!
        {
            { let mut dm = p.done_map.lock().unwrap(); dm.clear(); }
            { let mut q = p.queue.lock().unwrap(); q.clear(); }
            // push each job as individual task via push_pair_to_pool? cand=pos, pairs per archetype
            for pos in &fin_cands {
                let mut pairs = Vec::new();
                for oi in 0..n_arch {
                    for s in 0..4u32 { pairs.push((oi as u16, base_si + (oi as u32) * 100 + s)); }
                }
                // push as one candidate task (n_arch*4 = 48 fights per task ~ too coarse: 14 tasks across 88 threads leaves 74 idle!).
                // Instead push PER (pos, oi) pairs of 4 seeds -> 14*12 = 168 tasks across 88 threads (2 tasks/thread, balanced!)
                push_per_opp_group(&p, *pos, &pairs);
            }
        }
        // Poll until matrix done or deadline
        let mut last_dm = std::collections::HashMap::new();
        while cur_ms() < limit_ms - 5.0 {
            {
                let dm = p.done_map.lock().unwrap();
                if dm.len() >= fin_cands.len() {
                    let mut tot_obs = 0;
                    for cs in dm.values() { tot_obs += cs.obs.len(); }
                    last_dm = dm.clone();
                    if tot_obs >= fin_cands.len() * n_arch * 4 { break; }
                } else { last_dm = dm.clone(); }
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        eprintln!("DBG after matrix poll cur_ms={} last_dm_len={}", cur_ms(), last_dm.len());
        // Score matrix using EXACT per-oi common seeds (only count seeds where BOTH candidate p and reference completed? All candidates got pushed together;
        // to be 100% fair use per-oi intersection of seeds that ALL fin_cands completed!)
        let mut fin_scores: Vec<(f64, f64, f64, Pos)> = Vec::new(); // (fitness, fixed_wr, arch_mean_wr, pos)
        for pos in &fin_cands {
            let cs = last_dm.get(pos).cloned().unwrap_or_default();
            let mut fit_sum = 0.0; let mut arch_wrs = Vec::new(); let mut fixed_wr = 0.0;
            for oi in 0..n_arch {
                let vals: Vec<f64> = (0..4u32).filter_map(|s| cs.obs.get(&(oi as u16, base_si + (oi as u32) * 100 + s)).map(|x| x.0)).collect();
                let wr = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f64>() / vals.len() as f64 };
                if oi == 0 { fixed_wr = wr; }
                arch_wrs.push(wr);
                fit_sum += norm_w[oi] * wr;
            }
            let arch_mean = arch_wrs.iter().sum::<f64>() / arch_wrs.len() as f64;
            if sub_mode == "single" {
                // single mode selection criterion: pure win rate on board 0 (using matrix's board-0 seeds + previous obs? Use matrix fixed_wr for consistency)
                fin_scores.push((fixed_wr, fixed_wr, arch_mean, *pos));
            } else {
                // matrix mode fitness: weighted mean across human opponent prior distribution (norm_w)
                fin_scores.push((fit_sum, fixed_wr, arch_mean, *pos));
            }
        }
        fin_scores.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let chosen: Vec<Pos> = fin_scores.iter().map(|x| x.3).collect();

        let mut hv_spec_seed = 991_223u64;
        let heldout = build_opp_pressure_pool(spec, hv_spec_seed, 128, false);
        let train_sigs: HashSet<Vec<(i32, i32)>> = away_boards.iter().map(|b| b.iter().map(|u| u.2).collect()).collect();
        let mut hv_clean: Vec<Vec<Unit>> = Vec::new();
        let mut seen_h: HashSet<Vec<(i32, i32)>> = HashSet::new();
        for b in heldout {
            let sig: Vec<(i32, i32)> = b.iter().map(|u| u.2).collect();
            if train_sigs.contains(&sig) || seen_h.contains(&sig) { continue; }
            seen_h.insert(sig); hv_clean.push(b);
            if hv_clean.len() >= 24 { break; }
        }
        // Also include opponent default at index 0 of heldout? Keep separate in validation (we always validate fixed separately).
        write_out(out_path, sub_mode, budget_sec, trial, cur_ms(), &chosen, &hv_clean);
    });
}

fn push_pair_to_pool(pool: &Arc<CandPool>, pos: Pos, pairs: Vec<(u16, u32)>) {
    pool.queue.lock().unwrap().push_back((pos, pairs));
    pool.cv.notify_all();
}
fn push_per_opp_group(pool: &Arc<CandPool>, pos: Pos, all_pairs: &[(u16, u32)]) {
    // group pairs by oi so each queue task = (pos, 4 seeds on one specific opp board) -> ~14*12 = 168 balanced tasks
    let mut by_o: HashMap<u16, Vec<(u16, u32)>> = HashMap::new();
    for &(oi, si) in all_pairs { by_o.entry(oi).or_default().push((oi, si)); }
    let mut q = pool.queue.lock().unwrap();
    for (_, v) in by_o { q.push_back((pos, v)); }
    drop(q);
    pool.cv.notify_all();
}
