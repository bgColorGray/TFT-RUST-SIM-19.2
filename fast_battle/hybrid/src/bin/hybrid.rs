//! Route D: Hybrid Funnel Simulator & Hillclimber (standalone binary linking pristine EngineFight + sim_fast).
//! Modes:
//!   eval_exact   <input.jsonl> <out.jsonl> <threads> [cpus_csv]
//!     - Same schema as fast_sim serve: job {id, home, away, home_level, away_level, stage, round, seeds, seed_base, pos_list?}
//!     - Streams results incrementally to <out.jsonl> (via a writer thread) so partial progress is never lost.
//!   eval_hybrid  <input.jsonl> <out.jsonl> <threads> <topk_frac|topk_abs> [cpus_csv] [fps]
//!     - Runs Route C fast coarse screening over pos_list x seeds, picks top K candidates, then verifies with exact EngineFight
//!       using the exact same seeds and full fight_full path, reporting both coarse & exact results and timing breakdown.
//!   funnel_bench <spec.json> <budget_sec> <threads> <algo:exact|funnel> <topk> [cpus_csv] [val_seeds]
//!     - Fixed wall-clock budget climb: generates a shared pool of candidate placements (prior/random/mutated around incumbent),
//!       spends budget on exact-only hill climbing vs Route C coarse screening + exact Top-K funnel climbing.
//!     - At the end, evaluates the best found placements (incumbent + all exact-verified candidates & coarse top picks) with
//!       an independent held-out seed set using exact full EngineFight, reporting win rate and net survival.
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Round, Rules};
use tft_match::shop::ShopData;
use tft_match::Name;

use sim_fast::data::Data as FastData;
use sim_fast::engine::{BoardSpec, FightConfig, World as FastWorld};

type Unit = (String, i64, (i32, i32), Vec<Name>);

extern "C" {
    fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const core::ffi::c_void) -> i32;
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
}
#[repr(C)]
struct Timespec { tv_sec: i64, tv_nsec: i64 }

fn thread_cpu_sec() -> f64 {
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { clock_gettime(1, &mut ts); }
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

fn pin_current(cpu: usize) {
    unsafe {
        let mut one = [0u64; 16];
        one[cpu / 64] |= 1u64 << (cpu % 64);
        sched_setaffinity(0, 128, one.as_ptr() as *const core::ffi::c_void);
    }
}

fn parse_cpus(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in s.split(',') {
        if part.is_empty() { continue; }
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) { for x in a..=b { out.push(x); } }
        } else if let Ok(x) = part.parse::<usize>() { out.push(x); }
    }
    out
}

fn parse_board(v: &serde_json::Value) -> Vec<Unit> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect(),
    )).collect()
}

fn cell_of(p: (i32, i32)) -> u8 { (p.0 * 7 + p.1) as u8 }
fn rc_of(cell: u8) -> (i32, i32) { ((cell / 7) as i32, (cell % 7) as i32) }

fn unique_pos(p: &mut Vec<u8>, n: usize) {
    let mut seen = [false; 28];
    for i in 0..n.min(p.len()) {
        if seen[p[i] as usize] || p[i] >= 28 {
            for c in 0..28u8 { if !seen[c as usize] { p[i] = c; break; } }
        }
        seen[p[i] as usize] = true;
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
}

fn prior_pos(rng: &mut Rng, n: usize, carry_idx: &[usize]) -> Vec<u8> {
    if rng.f64() < 0.3 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        cells.truncate(n);
        return cells;
    }
    let mut pos = vec![0u8; n]; let mut used = [false; 28];
    for i in 0..n {
        let is_carry = carry_idx.contains(&i);
        let rows: [u8; 4] = if is_carry { [2, 1, 0, 3] } else { [3, 2, 1, 0] };
        let weights: [f64; 4] = if is_carry { [0.35, 0.25, 0.25, 0.15] } else { [0.45, 0.35, 0.12, 0.08] };
        let mut placed = false;
        for _ in 0..50 {
            let u = rng.f64(); let mut acc = 0.0; let mut rr = rows[0];
            for k in 0..4 { acc += weights[k]; if u <= acc { rr = rows[k]; break; } }
            let cc = rng.gen(7) as u8; let cell = rr*7 + cc;
            if !used[cell as usize] { used[cell as usize] = true; pos[i] = cell; placed = true; break; }
        }
        if !placed { for c in 0..28u8 { if !used[c as usize] { used[c as usize] = true; pos[i] = c; break; } } }
    }
    pos
}

fn mutate(rng: &mut Rng, base: &[u8], carry_idx: &[usize]) -> Vec<u8> {
    let n = base.len();
    let mut p = base.to_vec();
    let mode = rng.f64();
    if mode < 0.28 {
        let i = if rng.f64() < 0.5 && !carry_idx.is_empty() { carry_idx[rng.gen(carry_idx.len())] % n } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if mode < 0.55 {
        let i = rng.gen(n); let j = rng.gen(n); p.swap(i, j);
    } else if mode < 0.78 {
        p[rng.gen(n)] = rng.gen(28) as u8; p[rng.gen(n)] = rng.gen(28) as u8;
    } else if mode < 0.93 {
        let i = rng.gen(n);
        let (r, c) = rc_of(p[i]);
        let nr = (r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8;
        let nc = (c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8;
        p[i] = nr*7 + nc;
    } else {
        for _ in 0..4 { p[rng.gen(n)] = rng.gen(28) as u8; }
    }
    unique_pos(&mut p, n);
    p
}

fn overrides_for(home: &[Unit], away: &[Unit], hl: i64, al: i64, pos: &[u8]) -> HashMap<usize, BoardOverride> {
    let mut units_h = home.to_vec();
    for (i, &c) in pos.iter().enumerate().take(home.len()) { units_h[i].2 = rc_of(c); }
    HashMap::from([
        (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(hl), gold: Some(50.0) }),
        (1usize, BoardOverride { units: away.to_vec(), augments: vec![], level: Some(al), gold: Some(50.0) }),
    ])
}

fn prewarm_exact(specs_home: &[Vec<Unit>], specs_away: &[Vec<Unit>], hls: &[i64], als: &[i64], rules: &Arc<Rules>, data: &Arc<ShopData>) {
    { let _img = Image::load_default(); }
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    let image = Rc::new(Image::load_default());
    let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
    let mut ef = EngineFight::new(image);
    ef.max_seconds = Some(2.5); // short prewarm: just warms global Name table & static caches
    for i in 0..specs_home.len().min(2) {
        ef.overrides = overrides_for(&specs_home[i], &specs_away[i], hls[i], als[i], &[]);
        m.rand = Box::new(tft_rng::PyRandom::new(1));
        let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
    }
    ef.max_seconds = None;
    let mut extra: Vec<String> = Vec::new();
    for home in specs_home.iter().chain(specs_away.iter()) {
        for prefix in ["home", "away", "minion"] {
            for nn in 1..=60u32 {
                for (u, _, _, _) in home.iter() { extra.push(format!("{prefix} {nn} {u}")); }
            }
        }
    }
    let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    Name::preload_global(&refs);
    Name::sync_local_and_freeze_global();
}

struct ExactEval {
    win: f64, // win_draw fraction = (wins + 0.5*draws)/n
    win_only: f64,
    margin: f64,
}

fn eval_pos_exact_budget_full(m: &mut Match, ef: &mut EngineFight, rnd: &Round, hb: &[Unit], ab: &[Unit], hl: i64, al: i64, pos: &[u8], seeds: usize, seed_base: u64, deadline: Option<std::time::Instant>) -> Option<ExactEval> {
    ef.max_seconds = std::env::var("FB_EXACT_MAX_SEC").ok().and_then(|s| s.parse().ok());
    ef.overrides = overrides_for(hb, ab, hl, al, pos);
    let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0; let mut ran = 0usize;
    for sd in 0..seeds {
        if let Some(dl) = deadline { if std::time::Instant::now() >= dl { return None; } }
        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
        m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        m.players[0].shop.army.board.clear();
        m.players[1].shop.army.board.clear();
        let r = ef.fight_full(m, 0, Some(1), rnd, &[], &[], &[], &[]);
        match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
        let mut a0 = 0.0; let mut a1 = 0.0;
        if let Some(rep) = &ef.last_report { for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } } }
        margin += (a0 - a1) / 10.0;
        ran += 1;
    }
    if ran < seeds { return None; }
    let n = ran.max(1) as f64;
    Some(ExactEval { win: (wins as f64 + 0.5 * draws as f64) / n, win_only: wins as f64 / n, margin: margin / n })
}

fn eval_pos_exact_budget(m: &mut Match, ef: &mut EngineFight, rnd: &Round, hb: &[Unit], ab: &[Unit], hl: i64, al: i64, pos: &[u8], seeds: usize, seed_base: u64, deadline: Option<std::time::Instant>) -> ExactEval {
    static CAP: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    ef.max_seconds = *CAP.get_or_init(|| std::env::var("FB_EXACT_MAX_SEC").ok().and_then(|s| s.parse().ok()));
    ef.overrides = overrides_for(hb, ab, hl, al, pos);
    let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0; let mut ran = 0usize;
    for sd in 0..seeds {
        if let Some(dl) = deadline { if std::time::Instant::now() >= dl { break; } }
        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
        m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        m.players[0].shop.army.board.clear();
        m.players[1].shop.army.board.clear();
        let r = ef.fight_full(m, 0, Some(1), rnd, &[], &[], &[], &[]);
        match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
        let mut a0 = 0.0; let mut a1 = 0.0;
        if let Some(rep) = &ef.last_report { for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } } }
        margin += (a0 - a1) / 10.0;
        ran += 1;
    }
    if ran == 0 { return ExactEval { win: 0.0, win_only: 0.0, margin: -1.0 }; }
    let n = ran as f64;
    ExactEval { win: (wins as f64 + 0.5 * draws as f64) / n, win_only: wins as f64 / n, margin: margin / n }
}

fn eval_pos_exact(m: &mut Match, ef: &mut EngineFight, rnd: &Round, hb: &[Unit], ab: &[Unit], hl: i64, al: i64, pos: &[u8], seeds: usize, seed_base: u64) -> ExactEval {
    static CAP: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    ef.max_seconds = *CAP.get_or_init(|| std::env::var("FB_EXACT_MAX_SEC").ok().and_then(|s| s.parse().ok()));
    let ov = overrides_for(hb, ab, hl, al, pos);
    ef.overrides = ov;
    let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0;
    for sd in 0..seeds {
        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
        m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        m.players[0].shop.army.board.clear();
        m.players[1].shop.army.board.clear();
        let r = ef.fight_full(m, 0, Some(1), rnd, &[], &[], &[], &[]);
        match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
        let mut a0 = 0.0; let mut a1 = 0.0;
        if let Some(rep) = &ef.last_report {
            for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } }
        }
        margin += (a0 - a1) / 10.0;
    }
    let n = seeds.max(1) as f64;
    ExactEval { win: (wins as f64 + 0.5 * draws as f64) / n, win_only: wins as f64 / n, margin: margin / n }
}

struct FDataBridge {
    fd: Arc<FastData>,
    item_map: Vec<Option<usize>>,
    champ_map: HashMap<String, usize>,
}

impl FDataBridge {
    fn new(fd: Arc<FastData>, hb: &[Unit], ab: &[Unit]) -> Self {
        let mut item_map = Vec::new();
        let mut item_keys: HashSet<Name> = HashSet::new();
        for u in hb.iter().chain(ab.iter()) { for it in &u.3 { item_keys.insert(*it); } }
        let mut max_k = 0usize;
        for k in &item_keys { max_k = max_k.max(k.0 as usize); }
        item_map.resize(max_k + 2, None);
        for k in item_keys {
            item_map[k.0 as usize] = fd.item_id(k.as_str());
        }
        let mut champ_map = HashMap::new();
        for (s, _, _, _) in hb.iter().chain(ab.iter()) {
            if let Some(id) = fd.champ_id(s) { champ_map.insert(s.clone(), id); }
        }
        Self { fd, item_map, champ_map }
    }
    fn board(&self, u_list: &[Unit], pos: &[u8]) -> BoardSpec {
        let mut units = Vec::new();
        for (i, (s, star, (r, c), items)) in u_list.iter().enumerate() {
            if let Some(&cid) = self.champ_map.get(s) {
                let (rr, cc) = if let Some(p) = pos.get(i) { (*p as i32 / 7, *p as i32 % 7) } else { (*r, *c) };
                let its: Vec<usize> = items.iter().filter_map(|k| self.item_map.get(k.0 as usize).copied().flatten()).collect();
                units.push((cid, *star, (rr, cc), its));
            }
        }
        BoardSpec { units, level: 8 }
    }
}

fn run_funnel_bench(spec_path: &str, budget_sec: f64, threads: usize, algo: &str, topk: usize, cpus: Vec<usize>, val_seeds: usize, out_path: &str, round_idx: usize) {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(spec_path).unwrap()).unwrap();
    let hb = parse_board(&v["home"]); let ab = parse_board(&v["away"]);
    let hl = v["home_level"].as_i64().unwrap_or(8); let al = v["away_level"].as_i64().unwrap_or(8);
    let st = v["stage"].as_u64().unwrap_or(4) as u32; let rn = v["round"].as_u64().unwrap_or(2) as u32;
    let n = hb.len().min(8);
    let carry_idx: Vec<usize> = v["carry_idx"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![0, 1]);
    let fd = FastData::load(&std::fs::read_to_string(std::env::var("FAST_DATA").unwrap_or_else(|_| "/root/fast_battle/data/fast_data.json".into())).unwrap());
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    prewarm_exact(&[hb.clone()], &[ab.clone()], &[hl], &[al], &rules, &data);
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == st && r.number == rn).unwrap().clone();

    // Barrier-synchronized start so budget wall clock is shared across all threads
    // Pre-budget initial reference evaluation (same for exact & funnel, outside timed budget)
    let init_elites: Vec<(Vec<u8>, f64)> = {
        let image = Rc::new(Image::load_default());
        let mut m0 = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef0 = EngineFight::new(image);
        let base: Vec<u8> = { let mut p: Vec<u8> = hb.iter().take(n).map(|u| cell_of(u.2)).collect(); unique_pos(&mut p, n); p };
        let mut mp = base.clone();
        for x in mp.iter_mut() { *x = (*x / 7) * 7 + (6 - *x % 7); }
        let r1 = eval_pos_exact(&mut m0, &mut ef0, &rnd, &hb, &ab, hl, al, &base, 4, 5_000_000);
        let r2 = eval_pos_exact(&mut m0, &mut ef0, &rnd, &hb, &ab, hl, al, &mp, 4, 5_000_000);
        vec![(base, r1.win + r1.margin * 0.35), (mp, r2.win + r2.margin * 0.35)]
    };
    let init_positions: Vec<Vec<u8>> = init_elites.iter().map(|x| x.0.clone()).collect();
    let shared_incumbent: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(init_positions));
    let exact_evals = AtomicUsize::new(0);
    let coarse_evals = AtomicUsize::new(0);
    let tops_shared: Arc<Mutex<Vec<(i32, String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
    let t0 = Instant::now();
    // Symmetric per-candidate seed budget: each candidate must finish ALL k_seeds to enter the elite pool.
    // Sized so a single candidate's exact verification (~0.3-0.5s per fight_full on 1 thread) fits well inside budget_sec.
    let k_seeds_exact: usize = if budget_sec < 2.0 { 1 } else if budget_sec < 4.5 { 2 } else { 4 };
    let k_seeds_funnel: usize = if budget_sec < 2.0 { 1 } else if budget_sec < 4.5 { 2 } else { 4 };

    std::thread::scope(|s| {
        for t in 0..threads {
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let hb = hb.clone(); let ab = ab.clone(); let carry_idx = carry_idx.clone();
            let cpus = cpus.clone(); let algo = algo.to_string(); let fd = fd.clone();
            let shared_incumbent = shared_incumbent.clone(); let tops_shared = tops_shared.clone();
            let exact_evals = &exact_evals; let coarse_evals = &coarse_evals; let init_elites = init_elites.clone();
            let k_seeds_exact = k_seeds_exact; let k_seeds_funnel = k_seeds_funnel;
            s.spawn(move || {
                if t < cpus.len() { pin_current(cpus[t]); }
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image);
                let env_cfg = FightConfig {
                        fps: 20.0, max_time: 24.0,
                        tgt_mode: std::env::var("FB_FUNNEL_TGT").ok().and_then(|s| s.parse().ok()).unwrap_or(0),
                        mech_item_v2: std::env::var("FB_FUNNEL_ITEM").ok().and_then(|s| s.parse().ok()).unwrap_or(0),
                        mech_mana_v2: std::env::var("FB_FUNNEL_MANA").ok().and_then(|s| s.parse().ok()).unwrap_or(0),
                        ..FightConfig::default()
                    };
                    let mut fw = FastWorld::new(fd.clone(), env_cfg);
                let bridge = FDataBridge::new(fd.clone(), &hb, &ab);
                let b1_fast = bridge.board(&ab, &[]);
                let mut rng = Rng(98765 + (t as u64) * 1234567 + (round_idx as u64) * 3331);
                let mut done_budget = false;
                let deadline = t0 + std::time::Duration::from_secs_f64(budget_sec);

                // Local elite pool of (pos, exact_score), shared initial incumbent
                let mut elites: Vec<(Vec<u8>, f64)> = init_elites.clone();
                if algo == "exact" {
                    // Pure exact hill climbing: each candidate evaluated with 4 fixed training seeds (paired)
                    while !done_budget && t0.elapsed().as_secs_f64() < budget_sec {
                        let mut batch: Vec<Vec<u8>> = Vec::new();
                        for _ in 0..3 {
                            let parent = {
                                let inc = shared_incumbent.lock().unwrap();
                                if elites.is_empty() || rng.f64() < 0.5 {
                                    inc[rng.gen(inc.len())].clone()
                                } else {
                                    elites[rng.gen(elites.len())].0.clone()
                                }
                            };
                            let r = rng.f64();
                            let child = if r < 0.12 { prior_pos(&mut rng, n, &carry_idx) } else if r < 0.6 {
                                let mut lp = parent.clone();
                                let idx_u = rng.gen(n);
                                let nr = (lp[idx_u] as i32 / 7 + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8;
                                let nc = (lp[idx_u] as i32 % 7 + (rng.gen(3) as i32 - 1)).clamp(0, 6) as u8;
                                lp[idx_u] = nr * 7 + nc;
                                unique_pos(&mut lp, n);
                                lp
                            } else { mutate(&mut rng, &parent, &carry_idx) };
                            batch.push(child);
                        }
                        for p in batch {
                            if Instant::now() >= deadline { done_budget = true; break; }
                            // Paired training seeds (always same 4 seeds for every candidate); discard partial runs at deadline
                            let Some(r) = eval_pos_exact_budget_full(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &p, k_seeds_exact, 5_000_000, Some(t0 + std::time::Duration::from_secs_f64(budget_sec))) else {
                                done_budget = true; break;
                            };
                            exact_evals.fetch_add(k_seeds_exact, Ordering::Relaxed);
                            let sc = r.win + r.margin * 0.35;
                            {
                                let mut tops = tops_shared.lock().unwrap();
                                if tops.len() < 4096 { tops.push((0, format!("{:.4}", sc), p.clone())); }
                            }
                            if elites.len() < 16 || sc > elites.last().map(|x| x.1).unwrap_or(-99.0) {
                                elites.push((p.clone(), sc));
                                elites.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                                elites.truncate(16);
                                let mut inc = shared_incumbent.lock().unwrap();
                                // Put into shared pool & sort by score (approximate: keep top list)
                                if !inc.contains(&p) {
                                    if inc.len() < 16 { inc.push(p); }
                                    else {
                                        // replace a random non-top slot
                                        let idx = 1 + rng.gen(inc.len() - 1);
                                        inc[idx] = p;
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Funnel: reserve budget slices for coarse screening vs exact EngineFight verification.
                    // Coarse slice capped at 25% of total budget per iteration; remaining time is dedicated to exact verification.
                    loop {
                        if Instant::now() >= deadline { done_budget = true; break; }
                        let coarse_deadline = Instant::now() + std::time::Duration::from_secs_f64(budget_sec * 0.25).min(deadline.saturating_duration_since(Instant::now()));
                        let batch_n = 640usize;
                        let mut cand: Vec<Vec<u8>> = Vec::with_capacity(batch_n);
                        let mut seen = HashSet::new();
                        for i in 0..batch_n {
                            if i % 64 == 0 && Instant::now() >= coarse_deadline { break; }
                            let parent = {
                                let inc = shared_incumbent.lock().unwrap();
                                if elites.is_empty() || i % 3 == 0 {
                                    inc[i % inc.len()].clone()
                                } else {
                                    elites[rng.gen(elites.len())].0.clone()
                                }
                            };
                            let r = rng.f64();
                            let p = if r < 0.12 { prior_pos(&mut rng, n, &carry_idx) }
                                    else if r < 0.35 { // mirror
                                        let mut mp = parent.clone();
                                        for x in mp.iter_mut() { *x = (*x / 7) * 7 + (6 - *x % 7); }
                                        mp
                                    }
                                    else if r < 0.65 { // small local step (1 unit moves 1 hex or swap neighbours)
                                        let mut lp = parent.clone();
                                        let idx_u = rng.gen(n);
                                        let nr = (lp[idx_u] as i32 / 7 + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8;
                                        let nc = (lp[idx_u] as i32 % 7 + (rng.gen(3) as i32 - 1)).clamp(0, 6) as u8;
                                        lp[idx_u] = nr * 7 + nc;
                                        unique_pos(&mut lp, n);
                                        lp
                                    }
                                    else { mutate(&mut rng, &parent, &carry_idx) };
                            if seen.insert(p.clone()) { cand.push(p); }
                        }
                        let mut scored: Vec<(usize, f64)> = Vec::with_capacity(cand.len());
                        for (ci, p) in cand.iter().enumerate() {
                            if ci % 16 == 0 && (Instant::now() >= deadline || Instant::now() >= coarse_deadline) {
                                break;
                            }
                            let b0f = bridge.board(&hb, p);
                            let mut sc = 0.0;
                            for sd in 0..4u64 {
                                let seed = 7_000_000 + sd * 131071;
                                fw.reset(&b0f, &b1_fast, seed);
                                let (win, _sec, a0, a1, _hpd) = fw.run_fight(seed);
                                let wpart = if win == 0 { 0.75 } else if win < 0 { 0.25 } else { 0.0 }; sc += wpart + (a0 - a1) as f64 * 0.04 + _hpd as f64 * 0.25;
                            }
                            coarse_evals.fetch_add(4, Ordering::Relaxed);
                            scored.push((ci, sc / 4.0));
                        }
                        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                        // Pick top K candidates (also mix 1 random high-diversity candidate occasionally)
                        let k_exact = topk.max(1).min(scored.len());
                        let mut verified = Vec::new();
                        for &(ci, _) in scored.iter().take(k_exact) {
                            if Instant::now() >= deadline { done_budget = true; break; }
                            let Some(r) = eval_pos_exact_budget_full(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &cand[ci], k_seeds_funnel, 5_000_000, Some(t0 + std::time::Duration::from_secs_f64(budget_sec))) else {
                                done_budget = true; break;
                            };
                            exact_evals.fetch_add(k_seeds_funnel, Ordering::Relaxed);
                            let sc = r.win + r.margin * 0.35;
                            verified.push((cand[ci].clone(), sc));
                        }
                        for (p, sc) in verified {
                            elites.push((p.clone(), sc));
                            {
                                let mut inc = shared_incumbent.lock().unwrap();
                                if !inc.contains(&p) { inc.push(p); }
                            }
                        }
                        // Track best verified candidates globally for final validation
                        if done_budget { break; }
                        let mut tops = tops_shared.lock().unwrap();
                        for (p, sc) in &elites {
                            tops.push((0, format!("{:.3}", sc), p.clone()));
                        }
                        // Keep a clean global elite pool of top verified solutions
                        let mut uniq = HashMap::new();
                        for (p, sc) in elites.iter().map(|(p, sc)| (p.clone(), *sc)) {
                            uniq.entry(p).and_modify(|v| { if sc > *v { *v = sc; } }).or_insert(sc);
                        }
                        let mut all_v: Vec<(Vec<u8>, f64)> = uniq.into_iter().collect();
                        all_v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                        all_v.truncate(12);
                        elites = all_v;
                        tops.clear();
                        for (p, sc) in &elites { tops.push((0, format!("{:.3}", sc), p.clone())); }
                    }
                }
                // Store top elites for final validation (include initial incumbents too since they were exact-verified)
                {
                    for (p, sc) in &init_elites {
                        elites.push((p.clone(), *sc));
                    }
                    let mut tops = tops_shared.lock().unwrap();
                    for (p, sc) in &elites { tops.push((0, format!("{:.4}", sc), p.clone())); }
                }
            });
        }
    });
    let wall = t0.elapsed().as_secs_f64();
    // Pick best final candidate from all verified elites: use held-out seeds? NO - must not use held-out to pick!
    // Instead use training scores stored in tops. For exact algo we need scores: tops entries carry score string in second field.
    let mut unique_tops: HashMap<Vec<u8>, f64> = HashMap::new();
    {
        let ts = tops_shared.lock().unwrap();
        for (_, sc_s, p) in ts.iter() {
            let sc: f64 = sc_s.parse().unwrap_or(0.0);
            unique_tops.entry(p.clone()).and_modify(|v| { if sc > *v { *v = sc; } }).or_insert(sc);
        }
    }
    let mut top_list: Vec<(Vec<u8>, f64)> = unique_tops.into_iter().collect();
    top_list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    // Candidate set for held-out validation: top-3 training elites + default base placement (for fair reference)
    let mut to_validate: Vec<(Vec<u8>, bool)> = top_list.iter().take(3).map(|(p, _)| (p.clone(), false)).collect();
    let base: Vec<u8> = hb.iter().take(n).map(|u| cell_of(u.2)).collect();
    to_validate.push((base, true));
    if to_validate.is_empty() { return; }

    // Parallel validation across (candidate, seed_chunk) tasks for fast and uniform held-out evaluation
    let chunk_s = (val_seeds / (threads * 2).max(1)).max(1).min(val_seeds.max(1));
    let mut tasks: Vec<(usize, usize, usize)> = Vec::new(); // (cand_idx, seed_start, count)
    for ci in 0..to_validate.len() {
        let mut off = 0usize;
        while off < val_seeds.max(1) {
            let len = (val_seeds.max(1) - off).min(chunk_s);
            tasks.push((ci, off, len));
            off += len;
        }
    }
    let acc: Vec<Mutex<(usize, f64, f64, f64)>> = (0..to_validate.len()).map(|_| Mutex::new((0usize, 0.0, 0.0, 0.0))).collect();
    let vnext = AtomicUsize::new(0);
    let tval = Instant::now();
    std::thread::scope(|s| {
        for t in 0..threads.max(1) {
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let hb = hb.clone(); let ab = ab.clone(); let to_validate = to_validate.clone();
            let tasks = &tasks; let acc = &acc; let vnext = &vnext; let cpus = cpus.clone();
            s.spawn(move || {
                if t < cpus.len() { pin_current(cpus[t]); }
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image);
                loop {
                    let k = vnext.fetch_add(1, Ordering::Relaxed);
                    if k >= tasks.len() { break; }
                    let (ci, off, len) = tasks[k];
                    // Held-out seeds (99_000_000+), completely disjoint from training seeds (5_000_000 / 7_000_000)
                    let seed_base = (99_000_000u64 + (round_idx as u64) * 9973).wrapping_add((off as u64).wrapping_mul(7919));
                    let r = eval_pos_exact(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &to_validate[ci].0, len, seed_base);
                    let mut a = acc[ci].lock().unwrap();
                    a.0 += len; a.1 += r.win * (len as f64); a.2 += r.win_only * (len as f64); a.3 += r.margin * (len as f64);
                }
            });
        }
    });
    let results: Vec<ExactEval> = acc.iter().map(|m| {
        let a = m.lock().unwrap();
        let n = (a.0.max(1)) as f64;
        ExactEval { win: a.1 / n, win_only: a.2 / n, margin: a.3 / n }
    }).collect();
    let tval_s = tval.elapsed().as_secs_f64();
    // Evaluate both: (a) algorithm's #1 choice by training score (true honest metric), (b) best among top-3 verified (oracle top3)
    let mut r0_wd = 0.0; let mut r0_m = 0.0; let mut best_wd = -1.0; let mut best_m = -99.0;
    let mut base_wd = 0.0; let mut base_m = 0.0;
    for (k, e) in results.into_iter().enumerate() {
        {
            let is_base = to_validate.get(k).map(|x| x.1).unwrap_or(true);
            if is_base { base_wd = e.win; base_m = e.margin; continue; }
            if k == 0 { r0_wd = e.win; r0_m = e.margin; }
            if e.win > best_wd || (e.win == best_wd && e.margin > best_m) { best_wd = e.win; best_m = e.margin; }
        }
    }
    if best_wd < 0.0 { best_wd = base_wd; best_m = base_m; if r0_wd == 0.0 && top_list.is_empty() { r0_wd = base_wd; r0_m = base_m; } }
    let rec = serde_json::json!({
        "spec": spec_path, "algo": algo, "round_idx": round_idx, "topk": topk, "budget_sec": budget_sec, "threads": threads,
        "wall_s": wall, "val_wall_s": tval_s, "exact_fights": exact_evals.load(Ordering::Relaxed), "coarse_fights": coarse_evals.load(Ordering::Relaxed),
        "val_seeds": val_seeds, "k_seeds_exact": k_seeds_exact, "k_seeds_funnel": k_seeds_funnel,
        "pick1_win": r0_wd, "pick1_margin": r0_m,
        "top3best_win": best_wd, "top3best_margin": best_m,
        "base_win": base_wd, "base_margin": base_m,
        "n_verified_elites": top_list.len()
    });
    if !out_path.is_empty() {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(out_path).unwrap();
        writeln!(f, "{}", rec).unwrap();
    }
    println!("{}", rec);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    tft_engine::NO_RAW_POINTERS.store(true, std::sync::atomic::Ordering::Relaxed);
    match mode {
        "serve" => {
            // Interactive persistent JSONL stdin/stdout server for hillclimbers.
            // Request: {"id": ..., "home": [...], "away": [...], "home_level":8, "away_level":8, "stage":4, "round":2,
            //           "candidates": [[[cell0,cell1,..], ..], ...],   // candidate position lists (or "pos_list")
            //           "coarse_seeds": 8, "exact_seeds": 8, "seed_base": 1000003,
            //           "exact_topk": 8,        // how many top coarse candidates get exact EngineFight verification (0 = all coarse)
            //           "fps": 20, "mode": "funnel"}  // mode: "funnel" (default), "coarse" (all coarse), "exact" (all exact)
            // Response: {"id": ..., "ms": ..., "results": [{"pos": [...], "win": ..., "win_draw": ..., "margin": ..., "verified": true/false, "score": ...}]}
            let threads: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
            let cpus: Vec<usize> = args.get(3).map(|s| parse_cpus(s)).unwrap_or_default();
            let fd_path = std::env::var("FAST_DATA").unwrap_or_else(|_| "/root/fast_battle/data/fast_data.json".into());
            let fd = FastData::load(&std::fs::read_to_string(&fd_path).unwrap());
            let rules = Arc::new(Rules::load_default());
            let data = Arc::new(ShopData::load_default());
            // Prewarm with first request's board or generic default
            let mut warmup_done = false;

            // Worker job queue
            enum WorkItem { Job(usize, serde_json::Value), Stop }
            let queue = Arc::new(Mutex::new(std::collections::VecDeque::<WorkItem>::new()));
            let cv = Arc::new(std::sync::Condvar::new());

            let stdin = std::io::stdin();
            let mut reader = std::io::BufReader::new(stdin.lock());
            let mut writer = std::io::BufWriter::new(std::io::stdout());
            let mut line = String::new();

            // Spawn persistent threads once we know threads count
            let next_job_id = AtomicUsize::new(0);
            let results_map: Arc<Mutex<HashMap<usize, String>>> = Arc::new(Mutex::new(HashMap::new()));
            let completed = Arc::new((Mutex::new(0usize), std::sync::Condvar::new()));

            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone(); let fd = fd.clone();
                    let queue = queue.clone(); let cv = cv.clone();
                    let results_map = results_map.clone(); let completed = completed.clone();
                    let cpus = cpus.clone();
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        Name::enable_local_dynamic(false);
                        let image = Rc::new(Image::load_default());
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image);
                        let mut fw = FastWorld::new(fd.clone(), FightConfig::default());
                        loop {
                            let item = {
                                let mut q = queue.lock().unwrap();
                                while q.is_empty() {
                                    q = cv.wait(q).unwrap();
                                }
                                q.pop_front().unwrap()
                            };
                            match item {
                                WorkItem::Stop => { break; }
                                WorkItem::Job(slot_id, req) => {
                                    let rline = process_interactive_job(&req, &fd, &rules, &data, &mut m, &mut ef, &mut fw);
                                    results_map.lock().unwrap().insert(slot_id, rline);
                                    let (lk, cvd) = &*completed;
                                    let mut c = lk.lock().unwrap();
                                    *c += 1;
                                    cvd.notify_all();
                                }
                            }
                        }
                    });
                }
                loop {
                    line.clear();
                    if stdin_lock_read(&mut reader, &mut line) == 0 { break; }
                    let trimmed = line.trim();
                    if trimmed.is_empty() { continue; }
                    let req: serde_json::Value = match serde_json::from_str(trimmed) {
                        Ok(v) => v, Err(e) => {
                            let _ = writeln!(writer, "{}", serde_json::json!({"error": e.to_string()}));
                            let _ = writer.flush();
                            continue;
                        }
                    };
                    // Pre-warm global names on first job with main-thread EngineFight (do local dynamic off)
                    if !warmup_done {
                        warmup_done = true;
                        let hb = parse_board(&req["home"]); let ab = parse_board(&req["away"]);
                        prewarm_exact(&[hb], &[ab], &[req["home_level"].as_i64().unwrap_or(8)], &[req["away_level"].as_i64().unwrap_or(8)], &rules, &data);
                    }
                    // Process a batch: split into `threads` chunks by candidate indices to run parallel exact verifications
                    let cands: Vec<Vec<u8>> = match req["candidates"].as_array().or_else(|| req["pos_list"].as_array()) {
                        Some(arr) => arr.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect(),
                        None => {
                            let hb = parse_board(&req["home"]);
                            vec![hb.iter().map(|u| cell_of(u.2)).collect()]
                        }
                    };
                    let tj = Instant::now();
                    let mode_s = req["mode"].as_str().unwrap_or("funnel");
                    let exact_topk = req["exact_topk"].as_u64().unwrap_or(8) as usize;
                    let exact_seeds = req["exact_seeds"].as_u64().unwrap_or(8) as usize;
                    let coarse_seeds = req["coarse_seeds"].as_u64().unwrap_or(8) as usize;
                    let seed_base = req["seed_base"].as_u64().unwrap_or(1_000_003);

                    // Step 1: coarse screen all candidates in parallel via internal queue
                    let n_c = cands.len().max(1);
                    let n_jobs = threads.min(n_c).max(1);
                    let chunk_size = (n_c + n_jobs - 1) / n_jobs;
                    let base_done_count = {
                        let lk = &completed.0;
                        let c = lk.lock().unwrap();
                        *c
                    };
                    let mut expected = 0usize;
                    let mut sub_ids: Vec<usize> = Vec::new();
                    let mut exact_merge_plan: Vec<(usize, Vec<usize>, Vec<usize>)> = Vec::new(); // (first_all_items_idx, sids, weights)
                    if mode_s == "exact" {
                        // Split (candidate x seed-chunk) into many small tasks for dynamic load balance
                        let total_seeds_work: usize = n_c * exact_seeds.max(1);
                        let target_tasks = threads * 3;
                        let chunk_seeds = (total_seeds_work / target_tasks.max(1)).max(1).min(exact_seeds.max(1));
                        // Approximate all_items ordering: candidate-major, chunks within candidate
                        for (ci, c) in cands.iter().enumerate() {
                            let mut sids = Vec::new(); let mut weights = Vec::new();
                            let mut off = 0usize;
                            while off < exact_seeds.max(1) {
                                let len = (exact_seeds.max(1) - off).min(chunk_seeds);
                                let sid = next_job_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let mut sub_req = req.clone();
                                sub_req["candidates"] = serde_json::json!([serde_json::json!(c)]);
                                sub_req["mode"] = serde_json::json!("exact");
                                sub_req["exact_seeds"] = serde_json::json!(len);
                                sub_req["seed_start"] = serde_json::json!(off as u64);
                                sub_req["seed_base"] = serde_json::json!(seed_base);
                                queue.lock().unwrap().push_back(WorkItem::Job(sid, sub_req));
                                sub_ids.push(sid);
                                sids.push(sid); weights.push(len);
                                off += len; expected += 1;
                            }
                            exact_merge_plan.push((ci, sids, weights));
                        }
                    } else if mode_s == "coarse" {
                        // Process entire batch split across worker pool
                        for chunk_i in 0..n_jobs {
                            let start = chunk_i * chunk_size;
                            let end = ((chunk_i + 1) * chunk_size).min(n_c);
                            if start >= end { continue; }
                            let sid = next_job_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            sub_ids.push(sid);
                            let mut sub_req = req.clone();
                            let sub_c: Vec<serde_json::Value> = cands[start..end].iter().map(|c| serde_json::json!(c)).collect();
                            sub_req["candidates"] = serde_json::Value::Array(sub_c);
                            sub_req["mode"] = serde_json::json!(mode_s);
                            queue.lock().unwrap().push_back(WorkItem::Job(sid, sub_req));
                            expected += 1;
                        }
                    } else {
                        // funnel: 1) run all coarse in parallel chunks, gather all coarse results first
                        for chunk_i in 0..n_jobs {
                            let start = chunk_i * chunk_size;
                            let end = ((chunk_i + 1) * chunk_size).min(n_c);
                            if start >= end { continue; }
                            let sid = next_job_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            sub_ids.push(sid);
                            let mut sub_req = req.clone();
                            let sub_c: Vec<serde_json::Value> = cands[start..end].iter().map(|c| serde_json::json!(c)).collect();
                            sub_req["candidates"] = serde_json::Value::Array(sub_c);
                            sub_req["mode"] = serde_json::json!("coarse");
                            queue.lock().unwrap().push_back(WorkItem::Job(sid, sub_req));
                            expected += 1;
                        }
                    }
                    cv.notify_all();
                    {
                        let (lk, cvd) = &*completed;
                        let mut cnt = lk.lock().unwrap();
                        while *cnt < base_done_count + expected {
                            cnt = cvd.wait(cnt).unwrap();
                        }
                    }

                    let mut collected: Vec<(usize, serde_json::Value)> = Vec::new();
                    {
                        let mut rm = results_map.lock().unwrap();
                        for (k, sid) in sub_ids.iter().enumerate() {
                            if let Some(js) = rm.remove(sid) {
                                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&js) {
                                    collected.push((k, v));
                                }
                            }
                        }
                    }
                    let mut all_items: Vec<serde_json::Value> = Vec::new();
                    if mode_s == "exact" {
                        // collected entries follow sub_ids order, which was candidate-major chunk order
                        let mut cursor = 0usize;
                        for (ci, _sids, weights) in &exact_merge_plan {
                            let _ = ci;
                            let mut wsum = 0.0f64; let mut msum = 0.0f64; let mut wd_sum = 0.0f64; let mut sc_sum = 0.0f64; let mut tot_w = 0.0f64;
                            let mut pos_out = serde_json::json!([]);
                            for &w in weights {
                                if let Some((_, v)) = collected.get(cursor) {
                                    if let Some(r0) = v["results"].as_array().and_then(|a| a.first()) {
                                        pos_out = r0["pos"].clone();
                                        let wt = w as f64;
                                        wsum += r0["win"].as_f64().unwrap_or(0.0) * wt;
                                        wd_sum += r0["win_draw"].as_f64().unwrap_or(0.0) * wt;
                                        msum += r0["margin"].as_f64().unwrap_or(0.0) * wt;
                                        sc_sum += r0["score"].as_f64().unwrap_or(0.0) * wt;
                                        tot_w += wt;
                                    }
                                }
                                cursor += 1;
                            }
                            let d = tot_w.max(1.0);
                            all_items.push(serde_json::json!({
                                "pos": pos_out, "win": wsum / d, "win_draw": wd_sum / d,
                                "margin": msum / d, "score": sc_sum / d, "verified": true,
                            }));
                        }
                    } else {
                        for (_, v) in &collected {
                            if let Some(r_arr) = v["results"].as_array() {
                                all_items.extend(r_arr.iter().cloned());
                            }
                        }
                    }

                    if mode_s == "funnel" && exact_topk > 0 && !all_items.is_empty() {
                        let mut indexed: Vec<(usize, f64)> = all_items.iter().enumerate().map(|(i, v)| {
                            let w = v["win"].as_f64().unwrap_or(0.0);
                            let m = v["margin"].as_f64().unwrap_or(0.0);
                            (i, w + m * 0.35)
                        }).collect();
                        indexed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                        let k_pick: Vec<usize> = indexed.iter().take(exact_topk).map(|x| x.0).collect();
                        let base_done2 = { let lk = &completed.0; let c = lk.lock().unwrap(); *c };
                        let mut exp2 = 0usize;
                        // chunk seeds so that total exact tasks >= 2*threads for better parallel balance
                        let chunk_seeds = ((exact_seeds * k_pick.len().max(1)) / (threads * 3).max(1)).max(1).min(exact_seeds.max(1));
                        let mut verify_groups: Vec<(usize, Vec<usize>, Vec<usize>)> = Vec::new();
                        let mut all_sids2: Vec<usize> = Vec::new();
                        for &ci in &k_pick {
                            let pos_arr = &all_items[ci]["pos"];
                            let mut sids = Vec::new(); let mut weights = Vec::new();
                            let mut off = 0usize;
                            while off < exact_seeds.max(1) {
                                let len = (exact_seeds.max(1) - off).min(chunk_seeds);
                                let mut sub_req = req.clone();
                                sub_req["mode"] = serde_json::json!("exact");
                                sub_req["candidates"] = serde_json::json!([pos_arr.clone()]);
                                sub_req["exact_seeds"] = serde_json::json!(len);
                                sub_req["seeds"] = serde_json::json!(len);
                                sub_req["seed_start"] = serde_json::json!(off as u64);
                                sub_req["seed_base"] = serde_json::json!(seed_base);
                                let sid = next_job_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                sids.push(sid); weights.push(len); all_sids2.push(sid);
                                queue.lock().unwrap().push_back(WorkItem::Job(sid, sub_req));
                                off += len; exp2 += 1;
                            }
                            verify_groups.push((ci, sids, weights));
                        }
                        {
                            cv.notify_all();
                            let (lk, cvd) = &*completed;
                            let mut cnt = lk.lock().unwrap();
                            while *cnt < base_done2 + exp2 {
                                cnt = cvd.wait(cnt).unwrap();
                            }
                        }
                        let mut rm = results_map.lock().unwrap();
                        for (ci, sids, weights) in &verify_groups {
                            let mut wsum = 0.0f64; let mut msum = 0.0f64; let mut wd_sum = 0.0f64; let mut sc_sum = 0.0f64; let mut tot_w = 0.0f64;
                            for (sid, &w) in sids.iter().zip(weights.iter()) {
                                if let Some(js) = rm.remove(sid) {
                                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&js) {
                                        if let Some(r0) = v["results"].as_array().and_then(|a| a.first()) {
                                            let wt = w as f64;
                                            wsum += r0["win"].as_f64().unwrap_or(0.0) * wt;
                                            wd_sum += r0["win_draw"].as_f64().unwrap_or(0.0) * wt;
                                            msum += r0["margin"].as_f64().unwrap_or(0.0) * wt;
                                            sc_sum += r0["score"].as_f64().unwrap_or(0.0) * wt;
                                            tot_w += wt;
                                        }
                                    }
                                }
                            }
                            if tot_w > 0.0 {
                                let d = tot_w;
                                all_items[*ci]["win"] = serde_json::json!(wsum / d);
                                all_items[*ci]["win_draw"] = serde_json::json!(wd_sum / d);
                                all_items[*ci]["margin"] = serde_json::json!(msum / d);
                                all_items[*ci]["score"] = serde_json::json!(sc_sum / d);
                                all_items[*ci]["verified"] = serde_json::json!(true);
                            }
                        }
                        let _ = all_sids2;
                    }

                    let resp = serde_json::json!({
                        "id": req["id"],
                        "ms": tj.elapsed().as_secs_f64() * 1000.0,
                        "n_candidates": all_items.len(),
                        "results": all_items,
                    });
                    let _ = writeln!(writer, "{}", resp);
                    let _ = writer.flush();
                }
                // Shutdown workers
                {
                    for _ in 0..threads { queue.lock().unwrap().push_back(WorkItem::Stop); }
                    cv.notify_all();
                }
            });
        }
        "eval_exact" => {
            let input = &args[2]; let output = &args[3];
            let threads: usize = args[4].parse().unwrap();
            let cpus: Vec<usize> = args.get(5).map(|s| parse_cpus(s)).unwrap_or_default();
            let rules = Arc::new(Rules::load_default());
            let data = Arc::new(ShopData::load_default());
            let jobs: Vec<serde_json::Value> = std::io::BufReader::new(std::fs::File::open(input).unwrap())
                .lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
            let hs: Vec<Vec<Unit>> = jobs.iter().map(|j| parse_board(&j["home"])).collect();
            let as_: Vec<Vec<Unit>> = jobs.iter().map(|j| parse_board(&j["away"])).collect();
            let hls: Vec<i64> = jobs.iter().map(|j| j["home_level"].as_i64().unwrap_or(8)).collect();
            let als: Vec<i64> = jobs.iter().map(|j| j["away_level"].as_i64().unwrap_or(8)).collect();
            prewarm_exact(&hs, &as_, &hls, &als, &rules, &data);
            let out_file = std::fs::File::create(output).unwrap();
            let out_file = Arc::new(Mutex::new(std::io::BufWriter::new(out_file)));
            let next = AtomicUsize::new(0);
            let total_fights = AtomicUsize::new(0);
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone(); let jobs = &jobs;
                    let hs = &hs; let as_ = &as_; let hls = &hls; let als = &als;
                    let out_file = out_file.clone(); let next = &next; let total_fights = &total_fights;
                    let cpus = cpus.clone();
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        Name::enable_local_dynamic(true);
                        let image = Rc::new(Image::load_default());
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image);
                        loop {
                            let k = next.fetch_add(1, Ordering::Relaxed);
                            if k >= jobs.len() { break; }
                            let j = &jobs[k];
                            let stage = j["stage"].as_u64().unwrap_or(4) as u32;
                            let number = j["round"].as_u64().unwrap_or(2) as u32;
                            let rnd: Round = rules.rounds.iter().find(|r| r.stage == stage && r.number == number).cloned().unwrap_or_else(|| rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone());
                            let seeds = j["seeds"].as_u64().unwrap_or(8) as usize;
                            let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                            let pos_list: Vec<Vec<u8>> = match j["pos_list"].as_array() {
                                Some(arr) => arr.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect(),
                                None => vec![hs[k].iter().map(|u| cell_of(u.2)).collect()],
                            };
                            let c0 = thread_cpu_sec();
                            let mut all_res = Vec::new();
                            for pos in &pos_list {
                                let r = eval_pos_exact(&mut m, &mut ef, &rnd, &hs[k], &as_[k], hls[k], als[k], pos, seeds, seed_base);
                                all_res.push(serde_json::json!({"win": r.win_only, "win_draw": r.win, "margin": r.margin}));
                            }
                            let ms = (thread_cpu_sec() - c0) * 1000.0;
                            let line = if all_res.len() == 1 {
                                let mut o = all_res[0].clone();
                                o["id"] = j["id"].clone();
                                o["wins"] = serde_json::json!((all_res[0]["win"].as_f64().unwrap() * seeds as f64).round() as u64);
                                o["ms"] = serde_json::json!(ms);
                                o.to_string()
                            } else {
                                serde_json::json!({"id": j["id"], "results": all_res, "ms": ms}).to_string()
                            };
                            let mut w = out_file.lock().unwrap();
                            writeln!(w, "{}", line).unwrap();
                            w.flush().unwrap();
                            let tot_done = total_fights.fetch_add(seeds * pos_list.len(), Ordering::Relaxed) + seeds * pos_list.len();
                            if tot_done % 400 == 0 { eprintln!("exact progress: {} fights (last job {} took {:.0}ms, wall {:.1}s)", tot_done, j["id"], ms, t0.elapsed().as_secs_f64()); }
                        }
                    });
                }
            });
            eprintln!("EVAL EXACT DONE {} jobs ({} fights) in {:.2}s", jobs.len(), total_fights.load(Ordering::Relaxed), t0.elapsed().as_secs_f64());
        }
        "eval_coarse" => {
            // eval_coarse <input.jsonl> <out.jsonl> <threads> [cpus_csv] [fps]
            // For each job with optional pos_list: evaluates EVERY pos in pos_list with `seeds` seeds via Route C.
            let input = &args[2]; let output = &args[3];
            let threads: usize = args[4].parse().unwrap();
            let cpus: Vec<usize> = args.get(5).map(|s| parse_cpus(s)).unwrap_or_default();
            let fps: f32 = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(20.0);
            let fd_path = std::env::var("FAST_DATA").unwrap_or_else(|_| "/root/fast_battle/data/fast_data.json".into());
            let fd = FastData::load(&std::fs::read_to_string(&fd_path).unwrap());
            let jobs: Vec<serde_json::Value> = std::io::BufReader::new(std::fs::File::open(input).unwrap())
                .lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
            let out_file = std::fs::File::create(output).unwrap();
            let out_file = Arc::new(Mutex::new(std::io::BufWriter::new(out_file)));
            let next = AtomicUsize::new(0);
            let t0 = Instant::now();
            let total_fights = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for t in 0..threads {
                    let jobs = &jobs; let fd = fd.clone(); let out_file = out_file.clone(); let next = &next;
                    let cpus = cpus.clone(); let total_fights = &total_fights;
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let mut fw = FastWorld::new(fd.clone(), FightConfig { fps, ..FightConfig::default() });
                        loop {
                            let k = next.fetch_add(1, Ordering::Relaxed);
                            if k >= jobs.len() { break; }
                            let j = &jobs[k];
                            let hb = parse_board(&j["home"]); let ab = parse_board(&j["away"]);
                            let hl = j["home_level"].as_i64().unwrap_or(8); let al = j["away_level"].as_i64().unwrap_or(8);
                            let bridge = FDataBridge::new(fd.clone(), &hb, &ab);
                            let b1f = bridge.board(&ab, &[]);
                            let seeds = j["seeds"].as_u64().unwrap_or(8) as usize;
                            let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                            let pos_list: Vec<Vec<u8>> = match j["pos_list"].as_array() {
                                Some(arr) => arr.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect(),
                                None => vec![hb.iter().map(|u| cell_of(u.2)).collect()],
                            };
                            let c0 = thread_cpu_sec();
                            let mut results = Vec::new();
                            let use_heur = std::env::var("FB_COARSE_MODE").map_or(false, |v| v == "heuristic");
                            let hmodel = if use_heur { Some(sim_fast::heuristic::HeuristicModel::new(&fd)) } else { None };
                            for pos in &pos_list {
                                if let Some(hm) = &hmodel {
                                    let b0f = bridge.board(&hb, pos);
                                    // Build b1 with mirrored positions already? score_placement mirrors b1 internally so pass raw user coords:
                                    let b1_raw = bridge.board(&ab, &ab.iter().map(|u| cell_of(u.2)).collect::<Vec<u8>>());
                                    // heuristic score_placement expects raw away coords and mirrors them internally: bridge.board(ab,&[]) uses raw ab coords
                                    let b1_raw2 = bridge.board(&ab, &[]);
                                    let sc = hm.score_placement(&fd, &b0f, &b1_raw2, pos, &[]);
                                    let w = 1.0 / (1.0 + (-sc).exp());
                                    let _ = b1_raw;
                                    results.push(serde_json::json!({"win": w, "win_draw": w, "margin": sc}));
                                    continue;
                                }
                                let b0f = bridge.board(&hb, pos);
                                let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0;
                                for sd in 0..seeds {
                                    let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
                                    fw.reset(&b0f, &b1f, seed);
                                    let (win, _sec, a0, a1, _hpd) = fw.run_fight(seed);
                                    if win == 0 { wins += 1; } else if win < 0 { draws += 1; }
                                    margin += (a0 - a1) as f64 / 10.0;
                                }
                                let n = seeds.max(1) as f64;
                                results.push(serde_json::json!({"win": wins as f64/n, "win_draw": (wins as f64 + 0.5*draws as f64)/n, "margin": margin/n}));
                            }
                            let ms = (thread_cpu_sec() - c0) * 1000.0;
                            let line = if results.len() == 1 {
                                let mut o = results[0].clone(); o["id"] = j["id"].clone(); o["ms"] = serde_json::json!(ms);
                                o.to_string()
                            } else {
                                serde_json::json!({"id": j["id"], "results": results, "ms": ms}).to_string()
                            };
                            let mut w = out_file.lock().unwrap();
                            writeln!(w, "{}", line).unwrap(); w.flush().unwrap();
                            total_fights.fetch_add(seeds * pos_list.len(), Ordering::Relaxed);
                        }
                    });
                }
            });
            eprintln!("EVAL COARSE DONE {} fights in {:.3}s", total_fights.load(Ordering::Relaxed), t0.elapsed().as_secs_f64());
        }
        "climb_dump" => {
            // climb_dump <spec.json> <budget_sec> <threads> <out_jobs_jsonl> <cpus_csv> <seed>
            let spec_path = &args[2];
            let budget_sec: f64 = args[3].parse().unwrap();
            let threads: usize = args[4].parse().unwrap();
            let out_jobs = &args[5];
            let cpus = args.get(6).map(|s| parse_cpus(s)).unwrap_or_default();
            let base_seed: u64 = args.get(7).and_then(|s| s.parse().ok()).unwrap_or(777);
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(spec_path).unwrap()).unwrap();
            let hb = parse_board(&v["home"]); let ab = parse_board(&v["away"]);
            let hl = v["home_level"].as_i64().unwrap_or(8); let al = v["away_level"].as_i64().unwrap_or(8);
            let st = v["stage"].as_u64().unwrap_or(4) as u32; let rn = v["round"].as_u64().unwrap_or(2) as u32;
            let n = hb.len().min(8);
            let carry_idx: Vec<usize> = v["carry_idx"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![0, 1]);
            let rules = Arc::new(Rules::load_default());
            let data = Arc::new(ShopData::load_default());
            prewarm_exact(&[hb.clone()], &[ab.clone()], &[hl], &[al], &rules, &data);
            let rnd: Round = rules.rounds.iter().find(|r| r.stage == st && r.number == rn).unwrap().clone();

            let visited: Arc<Mutex<HashMap<Vec<u8>, (f64, f64)>>> = Arc::new(Mutex::new(HashMap::new()));
            let t0 = Instant::now();
            let next = AtomicUsize::new(0);
            let candidates: Vec<Vec<u8>> = {
                let mut rng = Rng(base_seed);
                let mut v = Vec::new();
                let base: Vec<u8> = hb.iter().take(n).map(|u| cell_of(u.2)).collect();
                v.push(base.clone());
                let mut mp = base.clone();
                for x in mp.iter_mut() { *x = (*x / 7) * 7 + (6 - *x % 7); }
                v.push(mp);
                for _ in 0..4000 {
                    let parent = v[rng.gen(v.len())].clone();
                    let r = rng.f64();
                    let c = if r < 0.25 { prior_pos(&mut rng, n, &carry_idx) } else { mutate(&mut rng, &parent, &carry_idx) };
                    v.push(c);
                }
                v
            };
            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
                    let hb = hb.clone(); let ab = ab.clone(); let candidates = &candidates;
                    let visited = visited.clone(); let next = &next; let cpus = cpus.clone();
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let image = Rc::new(Image::load_default());
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image);
                        loop {
                            if t0.elapsed().as_secs_f64() >= budget_sec { break; }
                            let k = next.fetch_add(1, Ordering::Relaxed);
                            if k >= candidates.len() { break; }
                            // Use 4 paired seeds for climbing score (as real climber does)
                            let r = eval_pos_exact(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &candidates[k], 4, 55_000_000);
                            visited.lock().unwrap().insert(candidates[k].clone(), (r.win, r.margin));
                        }
                    });
                }
            });
            // Write unique candidates as jobs for independent validation with disjoint seeds
            let mut uniq: Vec<(Vec<u8>, f64, f64)> = visited.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.0, v.1)).collect();
            uniq.sort_by(|a, b| (b.1 + b.2 * 0.2).partial_cmp(&(a.1 + a.2 * 0.2)).unwrap_or(std::cmp::Ordering::Equal));
            uniq.truncate(160);
            let mut f = std::fs::File::create(out_jobs).unwrap();
            for (i, (pos, tr_win, tr_m)) in uniq.iter().enumerate() {
                let job = serde_json::json!({
                    "id": format!("climb_{}_p{:03}", std::path::Path::new(spec_path).file_stem().unwrap().to_str().unwrap(), i),
                    "group": format!("climb_pool_{}", std::path::Path::new(spec_path).file_stem().unwrap().to_str().unwrap()),
                    "train_win": tr_win, "train_margin": tr_m,
                    "home": v["home"], "away": v["away"], "home_level": hl, "away_level": al,
                    "stage": st, "round": rn, "seeds": 12, "seed_base": 88_000_000 + i as u64 * 101,
                    "pos_list": [pos], "kind": "climb_pool"
                });
                // Note: using same validation seed across all positions within group for paired comparison:
                let seed_common = 88_000_000u64;
                let job2 = serde_json::from_value::<serde_json::Value>(serde_json::to_value(&job).unwrap()).unwrap();
                let mut job3 = job2.clone();
                job3["seed_base"] = serde_json::json!(seed_common);
                writeln!(f, "{}", job3).unwrap();
            }
            println!("CLIMB DUMP wrote {} unique candidates visited in {:.2}s", uniq.len(), t0.elapsed().as_secs_f64());
        }
        "funnel_bench" => {
            let spec_path = &args[2];
            let budget_sec: f64 = args[3].parse().unwrap();
            let threads: usize = args[4].parse().unwrap();
            let algo = &args[5];
            let topk: usize = args[6].parse().unwrap_or(12);
            let cpus = args.get(7).map(|s| parse_cpus(s)).unwrap_or_default();
            let val_seeds: usize = args.get(8).and_then(|s| s.parse().ok()).unwrap_or(40);
            let out_path = args.get(9).cloned().unwrap_or_default();
            let round_idx: usize = args.get(10).and_then(|s| s.parse().ok()).unwrap_or(0);
            run_funnel_bench(spec_path, budget_sec, threads, algo, topk, cpus, val_seeds, &out_path, round_idx);
        }
        _ => { eprintln!("unknown mode {mode}"); std::process::exit(2); }
    }
}

fn stdin_lock_read(reader: &mut std::io::BufReader<std::io::StdinLock<'_>>, line: &mut String) -> usize {
    use std::io::BufRead;
    match reader.read_line(line) { Ok(n) => n, Err(_) => 0 }
}

fn process_interactive_job(req: &serde_json::Value, fd: &Arc<FastData>, rules: &Arc<Rules>, data: &Arc<ShopData>, m: &mut Match, ef: &mut EngineFight, fw: &mut FastWorld) -> String {
    let hb = parse_board(&req["home"]); let ab = parse_board(&req["away"]);
    let hl = req["home_level"].as_i64().unwrap_or(8); let al = req["away_level"].as_i64().unwrap_or(8);
    let st = req["stage"].as_u64().unwrap_or(4) as u32; let rn = req["round"].as_u64().unwrap_or(2) as u32;
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == st && r.number == rn).cloned().unwrap_or_else(|| rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone());
    let mode_s = req["mode"].as_str().unwrap_or("coarse");
    let cands: Vec<Vec<u8>> = req["candidates"].as_array().map(|a| a.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect()).unwrap_or_default();
    let bridge = FDataBridge::new(fd.clone(), &hb, &ab);
    let b1f = bridge.board(&ab, &[]);
    let mut results = Vec::new();
    let is_exact = mode_s == "exact";
    let n_seeds = if is_exact { req["exact_seeds"].as_u64().or_else(|| req["seeds"].as_u64()).unwrap_or(8) as usize } else { req["coarse_seeds"].as_u64().or_else(|| req["seeds"].as_u64()).unwrap_or(8) as usize };
    let seed_base = req["seed_base"].as_u64().unwrap_or(1_000_003);
    let seed_start = req["seed_start"].as_u64().unwrap_or(0);
    let fps = req["fps"].as_f64().unwrap_or(20.0) as f32;
    fw.cfg.fps = fps;
    for pos in &cands {
        if is_exact {
            let r = eval_pos_exact(m, ef, &rnd, &hb, &ab, hl, al, pos, n_seeds, seed_base.wrapping_add(seed_start.wrapping_mul(7919)));
            results.push(serde_json::json!({"pos": pos, "win": r.win_only, "win_draw": r.win, "margin": r.margin, "score": r.win + r.margin * 0.35, "verified": true}));
        } else {
            let b0f = bridge.board(&hb, pos);
            let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0;
            for sd in 0..n_seeds {
                let seed = seed_base.wrapping_add((seed_start + sd as u64).wrapping_mul(7919));
                fw.reset(&b0f, &b1f, seed);
                let (win, _sec, a0, a1, hpd) = fw.run_fight(seed);
                if win == 0 { wins += 1; } else if win < 0 { draws += 1; }
                margin += (a0 - a1) as f64 / 10.0;
            }
            let n = n_seeds.max(1) as f64;
            let wfrac = (wins as f64 + 0.5 * draws as f64) / n;
            let wonly = wins as f64 / n;
            let mval = margin / n;
            results.push(serde_json::json!({"pos": pos, "win": wonly, "win_draw": wfrac, "margin": mval, "score": wfrac + mval * 0.35, "verified": false}));
        }
    }
    serde_json::json!({"results": results}).to_string()
}
