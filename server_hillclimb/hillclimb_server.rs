//! 192-core simulator hill-climbing & benchmark binary (EngineFight::fight_full + BoardOverride).
//! One persistent Match per worker thread; BoardOverride positions swapped per fight.
//! Modes:
//!   bench <spec.json> <seconds> <threads> <bmode> [cpus]
//!     bmode: full | cutoff:<sec> | rule:<name>
//!   trace <spec.json> <n_positions> <n_seeds> [out.json] [threads]
//!   climb <spec.json> <algo> <budget_sec> <threads> [trial] [rule] [cpus] [val_seeds] [out.json]
//!     algo: coord_asc | coord_multi | multi_island | random_only | hybrid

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

fn cell_of(p: (i32, i32)) -> u8 { (p.0 * 7 + p.1) as u8 }
fn rc_of(cell: u8) -> (i32, i32) { ((cell / 7) as i32, (cell % 7) as i32) }

extern "C" {
    fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const core::ffi::c_void) -> i32;
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
    fn gettid() -> i32;
}
#[repr(C)]
struct Timespec { tv_sec: i64, tv_nsec: i64 }

fn thread_cpu_sec() -> f64 {
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { clock_gettime(1, &mut ts); } // CLOCK_THREAD_CPUTIME_ID = 1
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}
fn proc_cpu_sec() -> f64 {
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { clock_gettime(2, &mut ts); } // CLOCK_PROCESS_CPUTIME_ID = 2
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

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

fn load_spec(path: &str) -> (Spec, usize, usize) {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    let hl = v["home_level"].as_i64().unwrap_or(8);
    let al = v["away_level"].as_i64().unwrap_or(9);
    let n = home.len().min(8);
    let carry_idx: Vec<usize> = v["carry_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect())
        .unwrap_or_else(|| vec![0usize, 1]);
    (Spec { home_base: home, away_base: away, home_level: hl, away_level: al, carry_idx, n_home: n },
     v["stage"].as_u64().unwrap_or(4) as usize, v["round"].as_u64().unwrap_or(2) as usize)
}

fn default_pos(spec: &Spec) -> Pos {
    let mut p = [0u8; 8];
    for i in 0..8 { p[i] = if i < spec.n_home { cell_of(spec.home_base[i].2) } else { 0 }; }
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

struct FightOut {
    wd: f64,      // win=1, draw=0.5, loss=0
    margin: f64,  // (alive0 - alive1)/10
    adv: f64,     // continuous combat advantage in ~[-2,2]: alive diff + hp fraction diff (gives slope on 0% plateaus)
    early: bool,
}

impl Worker {
    fn new(rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round) -> Self {
        Name::sync_local_and_freeze_global();
        Name::enable_local_dynamic(true);
        let image = Rc::new(Image::load_default());
        let m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let ef = EngineFight::new(image.clone());
        Worker { _image: image, m, ef, rnd: rnd.clone() }
    }

    fn one_fight(&mut self, ov: &HashMap<usize, BoardOverride>, seed: u64, rule: Option<EarlyStopRule>) -> FightOut {
        self.ef.overrides = ov.clone();
        self.ef.early_rule = rule;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &[], &[], &[], &[]);
        let wd = match r.home_won { Some(true) => 1.0, Some(false) => 0.0, None => 0.5 };
        let (hpf0, hpf1, a0, a1) = self.ef.final_state;
        let margin = (a0 - a1) as f64 / 10.0;
        let adv = (a0 - a1) as f64 * 0.25 + (hpf0 - hpf1) * 1.0;
        let mut shaped_adv = adv;
        if let Some(rep) = &self.ef.last_report {
            // Normalize by fight seconds to get "early damage pace" (how fast we hurt them)
            let secs = rep.seconds.max(2.0);
            let mut d0 = 0.0; let mut d1 = 0.0;
            for u in &rep.units { if u.side == 0 { d0 += u.dealt; } else { d1 += u.dealt; } }
            // Damage ratio (bounded) + alive advantage (bounded): smooth even on 0% plateau
            let dmg_share = (d0 / (d0 + d1 + 1.0)) - 0.5; // in [-0.5, 0.5], 0.5 = parity
            shaped_adv = (a0 - a1) as f64 * 0.5 + (hpf0 - hpf1) * 2.0 + dmg_share * 2.0;
            let _ = secs;
        }
        FightOut { wd, margin, adv: shaped_adv, early: self.ef.early_stopped }
    }

    fn eval_ids_simple(&mut self, spec: &Spec, pos: &Pos, seed: u64) {
        let ov = self.overrides_for(spec, pos);
        let _ = self.one_fight(&ov, seed, None);
    }

    fn overrides_for(&self, spec: &Spec, pos: &Pos) -> HashMap<usize, BoardOverride> {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(pos[i]); }
        HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
            (1usize, BoardOverride { units: spec.away_base.clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
        ])
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0
    }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
}

fn random_pos(rng: &mut Rng) -> Pos {
    let mut cells: Vec<u8> = (0..28).collect();
    for i in 0..8 { let j = i + rng.gen(28 - i); cells.swap(i, j); }
    [cells[0],cells[1],cells[2],cells[3],cells[4],cells[5],cells[6],cells[7]]
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    if rng.f64() < 0.3 { return random_pos(rng); }
    let mut pos = [0u8; 8]; let mut used = [false; 28];
    for i in 0..spec.n_home {
        let is_carry = spec.carry_idx.contains(&i);
        let rows: [u8; 4] = if is_carry { [2, 1, 0, 3] } else { [3, 2, 1, 0] };
        let weights: [f64; 4] = if is_carry { [0.35, 0.25, 0.25, 0.15] } else { [0.45, 0.35, 0.12, 0.08] };
        let mut placed = false;
        for _ in 0..50 {
            let u = rng.f64(); let mut acc = 0.0; let mut rr = rows[0];
            for k in 0..4 { acc += weights[k]; if u <= acc { rr = rows[k]; break; } }
            let cc = rng.gen(7) as u8; let cell = rr*7 + cc;
            if !used[cell as usize] { used[cell as usize] = true; pos[i] = cell; placed = true; break; }
        }
        if !placed {
            for c in 0..28u8 { if !used[c as usize] { used[c as usize] = true; pos[i] = c; break; } }
        }
    }
    pos
}

fn mutate(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    let mut p = *pos;
    let mode = rng.f64();
    if mode < 0.28 {
        let i = if rng.f64() < 0.5 && !carry_idx.is_empty() { carry_idx[rng.gen(carry_idx.len())] } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if mode < 0.55 {
        let i = rng.gen(n); let j = rng.gen(n);
        p.swap(i, j);
    } else if mode < 0.78 {
        p[rng.gen(n)] = rng.gen(28) as u8;
        p[rng.gen(n)] = rng.gen(28) as u8;
    } else if mode < 0.93 {
        let i = rng.gen(n);
        let (r, c) = rc_of(p[i]);
        let nr = (r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8;
        let nc = (c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8;
        p[i] = nr*7 + nc;
    } else {
        for _ in 0..4 { p[rng.gen(n)] = rng.gen(28) as u8; }
    }
    unique_pos(&p, n)
}

fn crossover(rng: &mut Rng, a: &Pos, b: &Pos, n: usize) -> Pos {
    let mut out = [0u8; 8];
    let mut taken = HashSet::new();
    for i in 0..n {
        let cand = if rng.f64() < 0.5 { a[i] } else { b[i] };
        if !taken.contains(&cand) { out[i] = cand; taken.insert(cand); }
    }
    for i in 0..n {
        if !taken.contains(&out[i]) {
            // find unused
            loop {
                let c = rng.gen(28) as u8;
                if !taken.contains(&c) { out[i] = c; taken.insert(c); break; }
            }
        }
    }
    unique_pos(&out, n)
}


fn prewarm_names(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round) {
    // Load shared image on main thread first (global Name IDs guaranteed for image strings)
    { let _img = Image::load_default(); }
    // Run just 2 fights on main thread with local_dynamic OFF to populate all n! macro OnceLocks and static caches globally
    {
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        let base = default_pos(spec);
        let mx = mirror_x(&base, spec.n_home);
        for p in [base, mx] {
            let mut units_h = spec.home_base.clone();
            for i in 0..spec.n_home { units_h[i].2 = rc_of(p[i]); }
            ef.overrides = HashMap::from([
                (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(50.0) }),
                (1usize, BoardOverride { units: spec.away_base.clone(), augments: vec![], level: Some(spec.away_level), gold: Some(50.0) }),
            ]);
            m.rand = Box::new(tft_rng::PyRandom::new(1));
            let _ = ef.fight_full(&mut m, 0, Some(1), rnd, &[], &[], &[], &[]);
        }
    }
    // Preload all "home {nn} {unit}" / "away {nn} {unit}" strings and raw_order names so hot paths only hit thread-local caches
    let mut extra: Vec<String> = Vec::new();
    for prefix in ["home", "away", "minion"] {
        for nn in 1..=60u32 {
            for (u, _, _, _) in spec.home_base.iter().chain(spec.away_base.iter()) {
                extra.push(format!("{prefix} {nn} {u}"));
            }
        }
    }
    let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    Name::preload_global(&refs);
}

fn rule_from_name(name: &str) -> Option<EarlyStopRule> {
    match name {
        "none" | "" => None,
        "strict" => Some(EarlyStopRule { min_sec: 8.0, loss_alive_diff: 3, loss_my_hp_frac: 0.25, loss_enemy_hp_frac: 0.35, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "med" => Some(EarlyStopRule { min_sec: 10.0, loss_alive_diff: 3, loss_my_hp_frac: 0.30, loss_enemy_hp_frac: 0.30, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "diff4" => Some(EarlyStopRule { min_sec: 6.0, loss_alive_diff: 4, loss_my_hp_frac: 0.45, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "s12" => Some(EarlyStopRule { min_sec: 12.0, loss_alive_diff: 3, loss_my_hp_frac: 0.30, loss_enemy_hp_frac: 0.25, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "combo" => Some(EarlyStopRule { min_sec: 9.0, loss_alive_diff: 3, loss_my_hp_frac: 0.28, loss_enemy_hp_frac: 0.30, win_alive_diff: 5, win_my_hp_frac: 0.65, hard_cutoff_sec: 0.0 }),
        "safe5" => Some(EarlyStopRule { min_sec: 6.0, loss_alive_diff: 5, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "safe4" => Some(EarlyStopRule { min_sec: 7.0, loss_alive_diff: 4, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "safe4_6" => Some(EarlyStopRule { min_sec: 6.0, loss_alive_diff: 4, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "cut18" => Some(EarlyStopRule { min_sec: 1e9, loss_alive_diff: 99, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 18.0 }),
        _ => None,
    }
}

// ---------------- Work-stealing pool with deadline control ----------------

struct WorkItem {
    pos: Pos,
    seed: u64,
    tag: u64,       // groups fight results into a single evaluation group
    seq: u64,       // index within group (0..n_seeds-1) so caller knows which seed_ids it corresponds to
}

struct PoolShared {
    v_deadline_nanos: AtomicU64, // 0 = disabled; otherwise cumulative process CPU nanoseconds limit
    next_tag_id: AtomicU64,
    queue: Mutex<VecDeque<WorkItem>>,
    cv: Condvar,
    out: Mutex<Vec<(u64, u64, f64, f64, f64)>>, // (tag, seq, wd, margin, adv)
    out_cv: Condvar,
    done_total: AtomicU64,
    early_total: AtomicU64,
    stop: AtomicBool,
}

fn spawn_pool<'s>(
    scope: &'s std::thread::Scope<'s, '_>,
    threads: usize, cpus: &[usize],
    spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round,
    rule: Option<EarlyStopRule>,
) -> (Arc<PoolShared>, Vec<std::thread::ScopedJoinHandle<'s, ()>>) {
    let shared = Arc::new(PoolShared {
        v_deadline_nanos: AtomicU64::new(0),
        next_tag_id: AtomicU64::new(1),
        queue: Mutex::new(VecDeque::new()),
        cv: Condvar::new(),
        out: Mutex::new(Vec::new()),
        out_cv: Condvar::new(),
        done_total: AtomicU64::new(0),
        early_total: AtomicU64::new(0),
        stop: AtomicBool::new(false),
    });
    let mut handles = Vec::new();
    let cpus_v = cpus.to_vec();
    for tid in 0..threads {
        let shared = shared.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let spec = spec.clone(); let cpus_v = cpus_v.clone();
        let h = scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            loop {
                let item = {
                    let mut q = shared.queue.lock().unwrap();
                    while q.is_empty() {
                        if shared.stop.load(Ordering::Relaxed) || v_expired(&shared) { return; }
                        let (g, _) = shared.cv.wait_timeout(q, Duration::from_millis(3)).unwrap();
                        q = g;
                    }
                    if shared.stop.load(Ordering::Relaxed) || v_expired(&shared) { return; }
                    q.pop_front().unwrap()
                };
                let ov = w.overrides_for(&spec, &item.pos);
                let fo = w.one_fight(&ov, item.seed, rule);
                {
                    let mut o = shared.out.lock().unwrap();
                    o.push((item.tag, item.seq, fo.wd, fo.margin, fo.adv));
                }
                shared.done_total.fetch_add(1, Ordering::Relaxed);
                if fo.early { shared.early_total.fetch_add(1, Ordering::Relaxed); }
                shared.out_cv.notify_all();
            }
        });
        handles.push(h);
    }
    (shared, handles)
}


#[inline]
fn v_expired(shared: &Arc<PoolShared>) -> bool {
    let dl = shared.v_deadline_nanos.load(Ordering::Relaxed);
    dl != 0 && (proc_cpu_sec() * 1e9) as u64 >= dl
}

fn set_virtual_budget(shared: &Arc<PoolShared>, total_cpu_sec: f64) {
    let base_ns = (proc_cpu_sec() * 1e9) as u64;
    shared.v_deadline_nanos.store(base_ns + (total_cpu_sec * 1e9) as u64, Ordering::Relaxed);
}

fn stop_pool(shared: &Arc<PoolShared>) {
    shared.stop.store(true, Ordering::Relaxed);
    shared.cv.notify_all();
    shared.out_cv.notify_all();
}

/// Evaluate a batch of (candidate_key, pos, seed_ids) with common seeds across the batch.
/// Returns per candidate: (wins_wd_sum, margin_sum, adv_sum, n_completed, per_seed_wd Vec).
/// Deadline guarantees we stop pushing and don't wait past deadline for unfinished seeds.
fn eval_cands_wave(
    shared: &Arc<PoolShared>, cands: &[(Pos, Vec<u64>)], deadline: Instant, v_limit_nanos: u64,
) -> Vec<(f64, f64, f64, usize, Vec<(usize, f64, f64)>)> {
    let mut tag_to_idx: HashMap<u64, usize> = HashMap::new();
    let tag_prefix = shared.next_tag_id.fetch_add(1, Ordering::Relaxed) * 1_000_000;
    let mut items = Vec::new();
    let max_s = cands.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
    for si in 0..max_s {
        for (ci, (p, sids)) in cands.iter().enumerate() {
            if si < sids.len() {
                let tag = tag_prefix + ci as u64;
                tag_to_idx.insert(tag, ci);
                items.push(WorkItem { pos: *p, seed: sids[si], tag, seq: si as u64 });
            }
        }
    }
    let n_items = items.len();
    { shared.out.lock().unwrap().clear(); }
    {
        let mut q = shared.queue.lock().unwrap();
        for it in items { q.push_back(it); }
        shared.cv.notify_all();
    }
    let mut got: Vec<HashMap<usize, (f64, f64)>> = (0..cands.len()).map(|_| HashMap::new()).collect();
    let mut seen_seq: HashMap<usize, Vec<usize>> = HashMap::new();
    loop {
        {
            let mut out = shared.out.lock().unwrap();
            for (tag, seq, wd, _m, adv) in out.drain(..) {
                if let Some(&ci) = tag_to_idx.get(&tag) {
                    if !got[ci].contains_key(&(seq as usize)) {
                        got[ci].insert(seq as usize, (wd, adv));
                        seen_seq.entry(ci).or_default().push(seq as usize);
                    }
                }
            }
        }
        // Complete when all items have produced a result (count of received entries >= n_items is not exact per ci; check per ci totals)
        let total_recv: usize = got.iter().map(|g| g.len()).sum();
        let done_all = total_recv >= n_items;
        let out_of_time = Instant::now() >= deadline || (v_limit_nanos != 0 && (proc_cpu_sec()*1e9) as u64 >= v_limit_nanos);
        if done_all || out_of_time {
            break;
        }
        // sleep very briefly (100us) to minimize polling overhead and allow sub-ms granularity
        std::thread::sleep(Duration::from_micros(100));
    }
    let mut res = Vec::with_capacity(cands.len());
    for ci in 0..cands.len() {
        let g = &got[ci];
        let mut seqs: Vec<usize> = g.keys().cloned().collect();
        seqs.sort();
        let wd_sum: f64 = seqs.iter().map(|&s| g[&s].0).sum();
        let adv_sum: f64 = seqs.iter().map(|&s| g[&s].1).sum();
        res.push((wd_sum, adv_sum, 0.0, seqs.len(), seqs.iter().map(|&s| (s, g[&s].0, g[&s].1)).collect()));
    }
    res
}

fn clear_queue(shared: &Arc<PoolShared>) {
    shared.queue.lock().unwrap().clear();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let spec_path = args[2].as_str();
    let (spec, st, rn) = load_spec(spec_path);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == st as u32 && r.number == rn as u32)
        .unwrap_or_else(|| rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap()).clone();

    // Initialize ALL process-shared caches (ImageData::shared_default OnceLock, n! OnceLocks, stat_names, chrono table_rank)
    // on main thread BEFORE any thread enables local dynamic Name mode.
    { let _img = Image::load_default(); }
    prewarm_names(&spec, &rules, &data, &rnd);
    // After prewarm (which ran with local dynamic enabled inside Worker::new, but shared data already global IDs), sync main thread too
    Name::sync_local_and_freeze_global();
    match mode {
        "vbench" => {
            let cpu_seconds: f64 = args[3].parse().unwrap();
            let threads: usize = args[4].parse().unwrap();
            let bmode = args.get(5).map(|s| s.as_str()).unwrap_or("full");
            let cpus: Vec<usize> = args.get(6).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
            run_vbench(&spec, &rules, &data, &rnd, cpu_seconds, threads, bmode, &cpus);
        }
        "bench" => run_bench(&spec, &rules, &data, &rnd, &args[3..]),
        "trace" => run_trace(&spec, &rules, &data, &rnd, &args[3..]),
        "evalpos" => {
            // evalpos <spec.json> <positions_json_file> <seeds> [threads] [cpus] [seed_base] [rule]
            let pfile = &args[3];
            let n_seeds: usize = args[4].parse().unwrap();
            let threads: usize = args.get(5).and_then(|x| x.parse().ok()).unwrap_or(96);
            let cpus: Vec<usize> = args.get(6).map(|x| parse_cpus(x)).unwrap_or_else(|| (0..192).step_by(2).collect());
            let seed_base: u64 = args.get(7).and_then(|x| x.parse().ok()).unwrap_or(777_777);
            let rule_name = args.get(8).map(|x| x.as_str()).unwrap_or("none");
            let rule = rule_from_name(rule_name);
            let pv: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(pfile).unwrap()).unwrap();
            let positions: Vec<Pos> = pv.as_array().unwrap().iter().map(|arr| {
                let mut p = [0u8; 8];
                for (i, xy) in arr.as_array().unwrap().iter().enumerate() {
                    p[i] = (xy[0].as_i64().unwrap_or(0) * 7 + xy[1].as_i64().unwrap_or(0)) as u8;
                }
                p
            }).collect();
            let t0 = Instant::now();
            std::thread::scope(|s| {
                let (sh, hs) = spawn_pool(s, threads, &cpus, &spec, &rules, &data, &rnd, rule);
                let wv: Vec<(Pos, Vec<u64>)> = positions.iter().map(|p| (*p, (0..n_seeds as u32).map(|j| seed_base.wrapping_add(j as u64 * 7919)).collect())).collect();
                let res = eval_cands_wave(&sh, &wv, Instant::now() + Duration::from_secs(120), 0);
                stop_pool(&sh);
                for h in hs { let _ = h.join(); }
                let out: Vec<serde_json::Value> = positions.iter().zip(res.iter()).enumerate().map(|(i, (p, r))| {
                    let wins = r.4.iter().filter(|x| x.1 > 0.75).count();
                    let n = r.3.max(1) as f64;
                    serde_json::json!({"i": i, "win_rate": wins as f64 / n, "n": r.3, "pos": pos_json(p)})
                }).collect();
                std::fs::write("/tmp/evalpos_out.json", serde_json::to_string(&out).unwrap()).unwrap();
            });
            eprintln!("EVALPOS done {} positions x {} seeds in {:.2}s", positions.len(), n_seeds, t0.elapsed().as_secs_f64());
        }
        "climb" => run_climb(&spec, &rules, &data, &rnd, &args[3..]),
        _ => panic!("unknown mode {mode}"),
    }
}

fn run_vbench(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, cpu_seconds: f64, threads: usize, bmode: &str, cpus: &[usize]) {
    let rule = if let Some(rn) = bmode.strip_prefix("rule:") { rule_from_name(rn) } else { None };
    let cutoff_sec: Option<f64> = bmode.strip_prefix("cutoff:").and_then(|x| x.parse().ok());
    let mut prng = Rng(12345);
    let positions: Vec<Pos> = (0..256).map(|k| {
        if k == 0 { default_pos(spec) }
        else if k < 64 { mutate(&mut prng, &default_pos(spec), spec.n_home, &spec.carry_idx) }
        else if k % 2 == 0 { prior_pos(&mut prng, spec) }
        else { random_pos(&mut prng) }
    }).collect();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let total_fights = AtomicU64::new(0);
    let early_count = AtomicU64::new(0);
    let wins_total = AtomicU64::new(0);
    let setup_ms_sum = AtomicU64::new(0);
    let loop_ms_sum = AtomicU64::new(0);
    let sum_thread_cpu_start_ms = AtomicU64::new(0);
    let sum_thread_cpu_end_ms = AtomicU64::new(0);
    let start_cpu = proc_cpu_sec();
    let start_wall = Instant::now();
    let target_cpu = cpu_seconds * 192.0;
    std::thread::scope(|s| {
        for tid in 0..threads {
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let cpus = cpus.to_vec();
            let next = &next; let stop = &stop; let total_fights = &total_fights;
            let early_count = &early_count; let wins_total = &wins_total;
            let positions = &positions;
            let setup_ms_sum = &setup_ms_sum; let loop_ms_sum = &loop_ms_sum;
            let s0 = &sum_thread_cpu_start_ms; let s1 = &sum_thread_cpu_end_ms;
            s.spawn(move || {
                set_affinity(&cpus, tid);
                let t_start = thread_cpu_sec();
                let mut w = Worker::new(&rules, &data, &rnd);
                while !stop.load(Ordering::Relaxed) {
                    if (proc_cpu_sec() - start_cpu) >= target_cpu { break; }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let pos = &positions[k % positions.len()];
                    let seed = 5_000_000u64 + (k as u64) * 7919;
                    let ov = w.overrides_for(spec, pos);
                    w.ef.overrides = ov;
                    w.ef.max_seconds = cutoff_sec;
                    w.ef.early_rule = rule;
                    w.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                    let r = w.ef.fight_full(&mut w.m, 0, Some(1), &w.rnd, &[], &[], &[], &[]);
                    total_fights.fetch_add(1, Ordering::Relaxed);
                    if r.home_won == Some(true) { wins_total.fetch_add(1, Ordering::Relaxed); }
                    setup_ms_sum.fetch_add(w.ef.phase_ms.0 as u64, Ordering::Relaxed);
                    loop_ms_sum.fetch_add(w.ef.phase_ms.1 as u64, Ordering::Relaxed);
                    if w.ef.early_stopped { early_count.fetch_add(1, Ordering::Relaxed); }
                }
                s0.fetch_add((t_start*1e6) as u64, Ordering::Relaxed);
                s1.fetch_add((thread_cpu_sec()*1e6) as u64, Ordering::Relaxed);
            });
        }
    });
    let end_cpu = proc_cpu_sec();
    let wall = start_wall.elapsed().as_secs_f64();
    let nf = total_fights.load(Ordering::Relaxed) as f64;
    // Per-192-core-equivalent second: throughput * (192 / threads) normalized? Actually:
    // Each thread used ~thread_cpu_sec on a physical core (or shared SMT). CPU-time per fight = sum_thread_cpu / nf.
    // Equivalent 1s on N dedicated physical cores with no SMT contention = N / cpu_per_fight_sec fights.
    let sum_t_cpu = (sum_thread_cpu_end_ms.load(Ordering::Relaxed).saturating_sub(sum_thread_cpu_start_ms.load(Ordering::Relaxed))) as f64 / 1e6;
    let cpu_per_fight_ms = sum_t_cpu * 1000.0 / nf.max(1.0);
    println!("VBENCH mode={} threads={} target_cpu_s={:.0} actual_cpu_s={:.1} wall_s={:.2} fights={} fights_per_cpu_sec={:.3} per_thread_ms={:.1} equiv_{}phys_fights_per_s={:.1} setup_ms={:.1} loop_ms={:.1} early={} wins={}",
        bmode, threads, target_cpu, end_cpu - start_cpu, wall, nf as u64, nf / sum_t_cpu.max(1e-6), cpu_per_fight_ms,
        threads, nf / sum_t_cpu.max(1e-6) * threads as f64,
        setup_ms_sum.load(Ordering::Relaxed) as f64 / nf.max(1.0),
        loop_ms_sum.load(Ordering::Relaxed) as f64 / nf.max(1.0),
        early_count.load(Ordering::Relaxed), wins_total.load(Ordering::Relaxed));
}

fn run_bench(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let seconds: f64 = args[0].parse().unwrap();
    let threads: usize = args[1].parse().unwrap();
    let bmode = args.get(2).map(|s| s.as_str()).unwrap_or("full");
    let cpus: Vec<usize> = args.get(3).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
    let rule = if let Some(rn) = bmode.strip_prefix("rule:") { rule_from_name(rn) } else { None };
    let cutoff_sec: Option<f64> = bmode.strip_prefix("cutoff:").and_then(|x| x.parse().ok());

    let mut prng = Rng(12345);
    let positions: Vec<Pos> = (0..256).map(|k| {
        if k == 0 { default_pos(spec) }
        else if k < 64 { mutate(&mut prng, &default_pos(spec), spec.n_home, &spec.carry_idx) }
        else if k % 2 == 0 { prior_pos(&mut prng, spec) }
        else { random_pos(&mut prng) }
    }).collect();

    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let started = AtomicBool::new(false);
    let ready_cnt = AtomicUsize::new(0);
    let counted_fights = AtomicU64::new(0); // fights completed BEFORE stop flag observed
    let extra_after_stop = AtomicU64::new(0);
    let wins_total = AtomicU64::new(0);
    let setup_ms_sum = AtomicU64::new(0);
    let loop_ms_sum = AtomicU64::new(0);
    let early_count = AtomicU64::new(0);
    let game_ms_sum = AtomicU64::new(0);
    let hist_ms: Vec<AtomicU64> = (0..25).map(|_| AtomicU64::new(0)).collect();
    let hist_ms_ref = &hist_ms;
    let cpu_time_sum_ns = AtomicU64::new(0);

    let t0 = Instant::now();
    std::thread::scope(|s| {
        for tid in 0..threads {
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let cpus = cpus.to_vec();
            let positions = &positions;
            let next = &next; let stop = &stop; let started = &started; let ready_cnt = &ready_cnt;
            let counted_fights = &counted_fights; let extra_after_stop = &extra_after_stop;
            let wins_total = &wins_total; let setup_ms_sum = &setup_ms_sum; let loop_ms_sum = &loop_ms_sum;
            let early_count = &early_count; let game_ms_sum = &game_ms_sum;
            let cpu_time_sum_ns = &cpu_time_sum_ns;
            s.spawn(move || {
                set_affinity(&cpus, tid);
                let mut w = Worker::new(&rules, &data, &rnd);
                // warmup 1 fight on default pos (untimed, warms VM/allocator for this thread)
                let ov0 = w.overrides_for(spec, &positions[tid % positions.len()]);
                let _ = w.one_fight(&ov0, 42 + tid as u64, None);
                ready_cnt.fetch_add(1, Ordering::SeqCst);
                while !started.load(Ordering::SeqCst) { std::hint::spin_loop(); }
                let mut local_cpu_ns = 0u64;
                loop {
                    if stop.load(Ordering::Relaxed) { break; }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let pos = &positions[k % positions.len()];
                    let seed = 5_000_000u64 + (k as u64) * 7919;
                    let ov = w.overrides_for(spec, pos);
                    w.ef.overrides = ov;
                    w.ef.max_seconds = cutoff_sec;
                    w.ef.early_rule = rule;
                    w.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                    let tc0 = thread_cpu_sec();
                    let r = w.ef.fight_full(&mut w.m, 0, Some(1), &w.rnd, &[], &[], &[], &[]);
                    let tc1 = thread_cpu_sec();
                    local_cpu_ns += ((tc1 - tc0) * 1e9) as u64;
                    if !stop.load(Ordering::Relaxed) {
                        counted_fights.fetch_add(1, Ordering::Relaxed);
                        setup_ms_sum.fetch_add(w.ef.phase_ms.0 as u64, Ordering::Relaxed);
                        loop_ms_sum.fetch_add(w.ef.phase_ms.1 as u64, Ordering::Relaxed);
                        if w.ef.early_stopped { early_count.fetch_add(1, Ordering::Relaxed); }
                        let secs = w.ef.last_report.as_ref().map(|x| x.seconds).unwrap_or(0.0);
                        game_ms_sum.fetch_add((secs * 1000.0) as u64, Ordering::Relaxed);
                        let bin = ((w.ef.phase_ms.0 + w.ef.phase_ms.1) as usize) / 50;
                        hist_ms_ref[bin.min(24)].fetch_add(1, Ordering::Relaxed);
                    } else {
                        extra_after_stop.fetch_add(1, Ordering::Relaxed);
                    }
                    if r.home_won == Some(true) { wins_total.fetch_add(1, Ordering::Relaxed); }
                }
                cpu_time_sum_ns.fetch_add(local_cpu_ns, Ordering::Relaxed);
            });
        }
        while ready_cnt.load(Ordering::SeqCst) < threads { std::thread::sleep(Duration::from_millis(10)); }
        let t_start = Instant::now();
        started.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs_f64(seconds));
        stop.store(true, Ordering::Relaxed);
        let measured_window = t_start.elapsed().as_secs_f64();
        // print measured window and counts (join finishes in background of scope exit)
        for h in [] as [&i32; 0] { let _ = h; }
        eprintln!("WINDOW {:.3}s counted={} tail_inflight={}", measured_window, counted_fights.load(Ordering::Relaxed), extra_after_stop.load(Ordering::Relaxed));
        let dt = measured_window;
        // compute rates from counted_fights and measured_window; other metrics normalized by total completed fights approx
        std::mem::forget(());
        // Save numbers into statics via OnceLock? Simpler: drop them into statics before scope ends.
        unsafe {
            BENCH_DT = dt;
        }
    });
    let dt = unsafe { BENCH_DT };
    let nf = counted_fights.load(Ordering::Relaxed) as f64;
    let hist: Vec<u64> = hist_ms.iter().map(|a| a.load(Ordering::Relaxed)).collect();
    let cpu_s = cpu_time_sum_ns.load(Ordering::Relaxed) as f64 / 1e9;
    println!("BENCH mode={} threads={} window_s={:.3} fights_in_window={} fights_per_s={:.1} cpu_utilization={:.1}% ms_per_fight_cpu={:.1} setup_ms={:.1} loop_ms={:.1} early_stopped={} mean_game_s={:.2} win_rate={:.3} hist_50ms_bins={:?}",
        bmode, threads, dt, nf as u64, nf/dt,
        100.0 * cpu_s / dt / threads as f64,
        1000.0 * cpu_s / nf.max(1.0),
        setup_ms_sum.load(Ordering::Relaxed) as f64 / nf.max(1.0),
        loop_ms_sum.load(Ordering::Relaxed) as f64 / nf.max(1.0),
        early_count.load(Ordering::Relaxed), game_ms_sum.load(Ordering::Relaxed) as f64 / nf.max(1.0) / 1000.0,
        wins_total.load(Ordering::Relaxed) as f64 / nf.max(1.0), hist);
}

static mut BENCH_DT: f64 = 0.0;

fn run_trace(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let n_positions: usize = args[0].parse().unwrap();
    let n_seeds: usize = args[1].parse().unwrap();
    let out_path = args.get(2).cloned().unwrap_or_else(|| "/tmp/trace_out.json".into());
    let threads = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(32);
    let mut prng = Rng(777);
    let mut positions: Vec<Pos> = vec![default_pos(&spec)];
    while positions.len() < n_positions {
        positions.push(if positions.len() % 3 == 0 { random_pos(&mut prng) } else if positions.len() % 3 == 1 { prior_pos(&mut prng, spec) } else { mutate(&mut prng, &default_pos(spec), spec.n_home, &spec.carry_idx) });
    }
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<serde_json::Value>>> = (0..n_positions*n_seeds).map(|_| Mutex::new(None)).collect();
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
            let positions = &positions;
            let next = &next; let results = &results;
            s.spawn(move || {
                let mut w = Worker::new(&rules, &data, &rnd);
                w.ef.early_trace = true;
                w.ef.early_rule = None;
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= positions.len() * n_seeds { break; }
                    let pi = k / n_seeds; let si = k % n_seeds;
                    let ov = w.overrides_for(spec, &positions[pi]);
                    w.ef.overrides = ov;
                    w.m.rand = Box::new(tft_rng::PyRandom::new((10_000_019u64 + (si as u64) * 104729) as u128));
                    let r = w.ef.fight_full(&mut w.m, 0, Some(1), &w.rnd, &[], &[], &[], &[]);
                    let tr: Vec<serde_json::Value> = w.ef.trace.iter().map(|t| serde_json::json!([t.0, t.1, t.2, t.3, t.4])).collect();
                    let val = serde_json::json!({
                        "pi": pi, "si": si,
                        "win": if r.home_won == Some(true) {1} else if r.home_won.is_none() {0} else {-1},
                        "sec": w.ef.last_report.as_ref().map(|x| x.seconds).unwrap_or(0.0),
                        "setup_ms": w.ef.phase_ms.0, "loop_ms": w.ef.phase_ms.1, "end_ms": w.ef.phase_ms.2,
                        "trace": tr
                    });
                    *results[k].lock().unwrap() = Some(val);
                }
            });
        }
    });
    let all: Vec<serde_json::Value> = results.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect();
    std::fs::write(&out_path, serde_json::to_string(&serde_json::json!({"elapsed_s": t0.elapsed().as_secs_f64(), "results": all})).unwrap()).unwrap();
    eprintln!("TRACE done {} fights in {:.1}s -> {}", n_positions*n_seeds, t0.elapsed().as_secs_f64(), out_path);
}

// ---------------- Search algorithms ----------------

struct SearchState {
    // Global archive keyed by canonical position string; stores best-seen score & list of (seed_id, wd)
    // To compare candidates fairly we keep a canonical common-seed table: each candidate has per-search-seed-index results.
    cand_runs: HashMap<Pos, HashMap<u32, (f64, f64)>>, // pos -> (seed_idx -> (wd, adv))
    first_seen_ms: HashMap<Pos, f64>,
}

impl SearchState {
    fn new() -> Self { Self { cand_runs: HashMap::new(), first_seen_ms: HashMap::new() } }

    fn insert_result(&mut self, p: Pos, si: u32, wd: f64, adv: f64, t_ms: f64) {
        let e = self.cand_runs.entry(p).or_default();
        e.entry(si).or_insert((wd, adv));
        self.first_seen_ms.entry(p).or_insert(t_ms);
    }

    /// Evaluate candidate quality on a specific seed prefix [0..k) to ensure fairness.
    fn eval_on_seeds(&self, p: &Pos, k: u32) -> Option<(f64, f64, f64)> {
        let e = self.cand_runs.get(p)?;
        let mut n = 0u32; let mut wd_s = 0.0; let mut adv_s = 0.0;
        for si in 0..k {
            if let Some(&(wd, adv)) = e.get(&si) { wd_s += wd; adv_s += adv; n += 1; }
        }
        if n == 0 { return None; }
        // primary: win-draw rate; tiny tiebreak on combat adv so 0% plateau has slope
        let score = wd_s / n as f64 + 0.02 * (adv_s / n as f64);
        Some((score, wd_s / n as f64, adv_s / n as f64))
    }
}

fn run_climb(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let algo = args[0].as_str();
    if algo == "fast_climb" || algo == "fast_multi" {
        run_fast_climb(spec, rules, data, rnd, args);
        return;
    }
    if algo == "smart_climb" {
        run_smart_climb(spec, rules, data, rnd, args);
        return;
    }
    if algo == "opt_climb" || algo == "game_climb" {
        run_opt_climb(spec, rules, data, rnd, args);
        return;
    }
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let rule_name = args.get(4).map(|s| s.as_str()).unwrap_or("none");
    let cpu_list = args.get(5).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
    let val_seeds_n: usize = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(200);
    let out_path = args.get(7).cloned().unwrap_or_else(|| format!("/tmp/climb_{}_{}.json", algo, trial));
    let cpu_budget_sec: f64 = args.get(8).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let use_virtual = cpu_budget_sec > 0.0;
    let eff_budget_sec = budget_sec;
    // In virtual mode, deadline Instant is far future (controlled by v_limit_nanos instead), eff_budget_sec is virtual seconds on 192 cores
    let budget_sec = eff_budget_sec;
    let rule = rule_from_name(rule_name);
    let _ = rule;

    let seed_for = |si: u32| -> u64 { 100_003u64.wrapping_add((si as u64).wrapping_mul(7919)) };

    let val_seeds = val_seeds_n;
    std::thread::scope(|s| {

        let (shared, handles) = spawn_pool(s, threads, &cpu_list, spec, rules, data, rnd, rule);
        if use_virtual {
            shared.v_deadline_nanos.store(((proc_cpu_sec() + cpu_budget_sec * 192.0) * 1e9) as u64, Ordering::Relaxed);
        }
        let cpu_start = proc_cpu_sec();
        let v_now_nanos = || ((proc_cpu_sec() - cpu_start) * 1e9).max(0.0) as u64;
        let t0 = Instant::now();
        let deadline = if use_virtual { t0 + Duration::from_secs(86400) } else { t0 + Duration::from_secs_f64(budget_sec) };
        let mut state = SearchState::new();
        let mut hist: Vec<serde_json::Value> = Vec::new();
        let mut last_log_ms = -1000.0;
        let mut last_logged_best = -1.0;

        // record current best into history (evaluated on a common seed set size k_common)
        let log_state = |state: &SearchState, k_common: u32, t_ms: f64, fights: u64, force: bool, hist: &mut Vec<serde_json::Value>, last_logged_best: &mut f64, last_log_ms_ref: &mut f64| {
            let mut best_sc = -1.0; let mut best_wd = 0.0; let mut best_p = None;
            let mut n_pos_ge_k = 0;
            for p in state.cand_runs.keys() {
                if let Some((sc, wd, _)) = state.eval_on_seeds(p, k_common) {
                    if state.cand_runs.get(p).map_or(false, |m| (0..k_common).all(|si| m.contains_key(&si))) {
                        n_pos_ge_k += 1;
                        if sc > best_sc { best_sc = sc; best_wd = wd; best_p = Some(*p); }
                    }
                }
            }
            if let Some(p) = best_p {
                if force || best_wd > *last_logged_best + 1e-6 || t_ms - *last_log_ms_ref >= 200.0 {
                    hist.push(serde_json::json!({
                        "t_ms": t_ms, "fights": fights, "k_common": k_common,
                        "best_wd": best_wd, "best_pos": pos_json(&p), "n_pos_ge_k": n_pos_ge_k
                    }));
                    *last_logged_best = best_wd;
                }
            }
        };

        macro_rules! rem_ms { () => { if use_virtual { (((cpu_budget_sec * 192.0) - (proc_cpu_sec() - cpu_start)).max(0.0) / 192.0) * 1000.0 } else { (deadline.saturating_duration_since(Instant::now()).as_secs_f64()*1000.0).max(0.0) } } }
        macro_rules! tms { () => { if use_virtual { ((proc_cpu_sec() - cpu_start) / 192.0) * 1000.0 } else { t0.elapsed().as_secs_f64()*1000.0 } } }
        let cur_deadline_instant = |cap_ms: f64| -> Instant {
            if use_virtual {
                let total_cpu_ns = (cpu_budget_sec * 192.0 * 1e9) as u64;
                let remain_ns = total_cpu_ns.saturating_sub(v_now_nanos());
                Instant::now() + Duration::from_nanos(remain_ns)
            } else {
                Instant::now() + Duration::from_millis(f64::min(cap_ms, rem_ms!()) as u64).min(Duration::from_secs_f64(f64::max(0.001, rem_ms!()/1000.0)))
            }
        };
        let _ = v_limit_noop;

        match algo {
            "coord_asc" | "coord_multi" | "hybrid" => {
                let n_chains = if algo == "coord_asc" { 1 } else { 8 };
                let mut chain_pos: Vec<Pos> = (0..n_chains).map(|c| match c {
                    0 => default_pos(spec),
                    1 => mirror_x(&default_pos(spec), spec.n_home),
                    _ => {
                        let mut rr = Rng(991 + c as u64 * 313 + trial * 77);
                        if c % 3 == 0 { prior_pos(&mut rr, spec) } else {
                            let mut p = if c % 2 == 0 { default_pos(spec) } else { mirror_x(&default_pos(spec), spec.n_home) };
                            for _ in 0..(c % 3) { let i = rr.gen(spec.n_home); p[i] = rr.gen(28) as u8; }
                            unique_pos(&p, spec.n_home)
                        }
                    }
                }).collect();

                let unit_order: Vec<usize> = {
                    let mut v = Vec::new();
                    for &c in &spec.carry_idx { if c < spec.n_home && !v.contains(&c) { v.push(c); } }
                    for i in 0..spec.n_home { if !v.contains(&i) { v.push(i); } }
                    v
                };

                let s1 = if budget_sec <= 1.2 { 3u32 } else if budget_sec <= 3.2 { 4u32 } else { 5u32 };
                let coord_frac = if algo == "hybrid" { 0.65 } else { 1.0 };
                let coord_deadline = t0 + Duration::from_secs_f64(budget_sec * coord_frac);
                let sids_s1: Vec<u64> = (0..s1).map(seed_for).collect();

                let store_wave = |compact: &[(Pos, Vec<u64>)], res: &[(f64, f64, f64, usize, Vec<(usize, f64, f64)>)], state: &mut SearchState, t_now_ms: f64| {
                    for (i, (p, _)) in compact.iter().enumerate() {
                        if res[i].4.is_empty() { continue; }
                        let m = state.cand_runs.entry(*p).or_default();
                        for &(sidx, wd, adv) in &res[i].4 { m.entry(sidx as u32).or_insert((wd, adv)); }
                        state.first_seen_ms.entry(*p).or_insert(t_now_ms);
                    }
                };

                // Initial evaluation of chain starting positions on seeds 0..s1
                {
                    let mut wv: Vec<(Pos, Vec<u64>)> = Vec::new();
                    let mut seen = HashSet::new();
                    for p in &chain_pos { if seen.insert(*p) { wv.push((*p, sids_s1.clone())); } }
                    let t_cap = Duration::from_secs_f64(f64::min(rem_ms!(), 250.0) / 1000.0);
                    let dl = if use_virtual { Instant::now() + Duration::from_nanos(total_rem_ns(cpu_budget_sec, threads, v_now_nanos())) } else { (Instant::now() + t_cap).min(deadline) };
                    let res = eval_cands_wave(&shared, &wv, dl, v_deadline_ns_val(&shared));
                    clear_queue(&shared);
                    store_wave(&wv, &res, &mut state, tms!());
                    log_state(&state, s1, tms!(), shared.done_total.load(Ordering::Relaxed), true, &mut hist, &mut last_logged_best, &mut last_log_ms);
                }

                let mut cursor = vec![0usize; n_chains];
                let mut stall = vec![0usize; n_chains];
                let mut round_idx = 0usize;
                while (!use_virtual && Instant::now() < coord_deadline || use_virtual && (v_now_nanos() as f64 / 1e9) < budget_sec * coord_frac) && rem_ms!() > 5.0 {
                    round_idx += 1;
                    // Build wave grouped by chain, deduplicate positions, remember mapping
                    let mut wave_meta: Vec<(usize, Pos)> = Vec::new(); // (chain, pos)
                    let mut added_for_chain = vec![0usize; n_chains];
                    for c in 0..n_chains {
                        let u = unit_order[cursor[c] % unit_order.len()];
                        cursor[c] += 1;
                        let cur = chain_pos[c];
                        for cell in 0..28u8 {
                            let mut p = cur; p[u] = cell;
                            wave_meta.push((c, p));
                            added_for_chain[c] += 1;
                        }
                        if budget_sec >= 2.0 {
                            for v in 0..spec.n_home {
                                if v == u { continue; }
                                let mut p = cur; p.swap(u, v);
                                wave_meta.push((c, p));
                                added_for_chain[c] += 1;
                            }
                            let mx = mirror_x(&cur, spec.n_home);
                            wave_meta.push((c, mx));
                            added_for_chain[c] += 1;
                        }
                    }
                    // Deduplicate for simulation
                    let mut compact: Vec<(Pos, Vec<u64>)> = Vec::new();
                    let mut idx_map: HashMap<Pos, usize> = HashMap::new();
                    let mut comp_idx_of: Vec<usize> = Vec::with_capacity(wave_meta.len());
                    for (_, p) in &wave_meta {
                        let ci = if let Some(&i) = idx_map.get(p) { i } else {
                            let i = compact.len(); compact.push((*p, sids_s1.clone())); idx_map.insert(*p, i); i
                        };
                        comp_idx_of.push(ci);
                    }
                    let rem_now: f64 = rem_ms!(); let wave_cap_ms: f64 = f64::min(if budget_sec <= 1.2 { 250.0 } else if budget_sec <= 3.2 { 380.0 } else { 500.0 }, rem_now);
                    let wdead = if use_virtual { Instant::now() + Duration::from_nanos(total_rem_ns(cpu_budget_sec, threads, v_now_nanos())) } else { Instant::now() + Duration::from_millis(wave_cap_ms as u64) };
                    // Also enforce per-wave virtual CPU cap in virtual mode so waves don't overshoot
                    let v_wave_ns = if use_virtual { ((v_now_nanos() as u64 + (wave_cap_ms / 1000.0 * 192.0 * 1e9) as u64)).min(v_deadline_ns_val(&shared)) } else { 0 };
                    let res = eval_cands_wave(&shared, &compact, wdead, v_wave_ns);
                    clear_queue(&shared);
                    store_wave(&compact, &res, &mut state, tms!());
                    log_state(&state, s1, tms!(), shared.done_total.load(Ordering::Relaxed), false, &mut hist, &mut last_logged_best, &mut last_log_ms);

                    // Map chain -> slice of comp indices
                    let mut per_chain_comps: Vec<Vec<usize>> = vec![Vec::new(); n_chains];
                    for (idx, (c, _)) in wave_meta.iter().enumerate() {
                        per_chain_comps[*c].push(comp_idx_of[idx]);
                    }

                    for c in 0..n_chains {
                        let cur = chain_pos[c];
                        let mut best_p = cur;
                        let mut best_sc = state.eval_on_seeds(&cur, s1).map(|x| x.0).unwrap_or(-1.0);
                        let mut cur_full = state.cand_runs.get(&cur).map_or(false, |m| (0..s1).all(|si| m.contains_key(&si)));
                        if !cur_full { best_sc = -1.0; }
                        for &ci in &per_chain_comps[c] {
                            let cp = compact[ci].0;
                            let full = state.cand_runs.get(&cp).map_or(false, |m| (0..s1).all(|si| m.contains_key(&si)));
                            if !full { continue; }
                            if let Some((sc, _, _)) = state.eval_on_seeds(&cp, s1) {
                                if sc > best_sc + 1e-9 { best_sc = sc; best_p = cp; }
                            }
                        }
                        if best_p != cur {
                            chain_pos[c] = best_p;
                            stall[c] = 0;
                        } else {
                            stall[c] += 1;
                            if stall[c] >= 2 {
                                // Jump: restart from perturbation of best found so far (with 2-3 swaps) or prior
                                let mut best_any = default_pos(spec);
                                let mut best_any_sc = -1.0;
                                for (p, _) in state.cand_runs.iter() {
                                    if let Some((sc, _, _)) = state.eval_on_seeds(p, s1) {
                                        if sc > best_any_sc { best_any_sc = sc; best_any = *p; }
                                    }
                                }
                                let mut rr = Rng((round_idx as u64) * 10007 + (c as u64) * 331 + trial * 9973);
                                let mut p = best_any;
                                if c % 2 == 0 {
                                    // perturb 2-3 positions
                                    for _ in 0..2 + rr.gen(2) {
                                        let i = unit_order[rr.gen(unit_order.len())];
                                        p[i] = rr.gen(28) as u8;
                                    }
                                    chain_pos[c] = unique_pos(&p, spec.n_home);
                                } else {
                                    chain_pos[c] = prior_pos(&mut rr, spec);
                                }
                                // evaluate restarted chain start right away (small budget)
                                if Instant::now() < coord_deadline && rem_ms!() > 60.0 {
                                    let wv = vec![(chain_pos[c], sids_s1.clone())];
                                    let d2 = if use_virtual { Instant::now() + Duration::from_nanos(total_rem_ns(cpu_budget_sec, threads, v_now_nanos())) } else { (Instant::now() + Duration::from_millis(80)).min(deadline) };
                                    let rr2 = eval_cands_wave(&shared, &wv, d2, v_deadline_ns_val(&shared));
                                    clear_queue(&shared);
                                    store_wave(&wv, &rr2, &mut state, tms!());
                                }
                                stall[c] = 0;
                            }
                        }
                    }
                    last_log_ms = tms!();
                }
                if algo == "hybrid" {
                    hybrid_tail(&shared, spec, &unit_order, budget_sec, t0, &mut state, &mut hist, &mut last_log_ms, &mut last_logged_best, seed_for, rule, use_virtual, cpu_budget_sec, threads, cpu_start);
                }
            }
            "multi_island" | "random_only" => {
                let is_random = algo == "random_only";
                let s1 = if budget_sec <= 1.2 { 2u32 } else { 4u32 };
                let pool_size: usize = if budget_sec <= 1.2 { 64 } else { 128 };
                let mut rmain = Rng(777_777 + trial * 99991);
                let mut batch: Vec<Pos> = vec![default_pos(spec), mirror_x(&default_pos(spec), spec.n_home)];
                while batch.len() < pool_size {
                    batch.push(if is_random { random_pos(&mut rmain) } else { prior_pos(&mut rmain, spec) });
                }
                let mut gen_idx = 0usize;
                while (!use_virtual && Instant::now() < deadline) || (use_virtual && v_now_nanos() < (cpu_budget_sec * 192.0 * 1e9) as u64) {
                    gen_idx += 1;
                    let mut uniq = Vec::new(); let mut seen = HashSet::new();
                    for p in batch.drain(..) { if seen.insert(p) { uniq.push(p); } }
                    let gen_base_si = ((gen_idx - 1) * s1 as usize) as u32;
                    let sids: Vec<u64> = (0..s1).map(|j| seed_for(gen_base_si + j)).collect();
                    let chunk_sz = if budget_sec <= 1.2 { 32 } else { 64 };
                    for ch in uniq.chunks(chunk_sz) {
                        if (!use_virtual && Instant::now() >= deadline) || (use_virtual && rem_ms!() <= 2.0) { break; }
                        let wv: Vec<(Pos, Vec<u64>)> = ch.iter().map(|p| (*p, sids.clone())).collect();
                        let cap_ms = if budget_sec <= 1.2 { 140 } else { 260 };
                        let cap_d = Duration::from_millis(cap_ms).min(Duration::from_secs_f64(rem_ms!() / 1000.0).max(Duration::from_millis(1)));
                        let d3 = if use_virtual { Instant::now() + Duration::from_nanos(total_rem_ns(cpu_budget_sec, threads, v_now_nanos())) } else { (Instant::now() + cap_d).min(deadline) };
                        let vw_ns = if use_virtual { v_now_nanos() + ((cap_ms as f64 / 1000.0 * 192.0) * 1e9) as u64 } else { 0 };
                        let res = eval_cands_wave(&shared, &wv, d3, vw_ns.min(v_deadline_ns_val(&shared)));
                        clear_queue(&shared);
                        for (i, p) in ch.iter().enumerate() {
                            let m = state.cand_runs.entry(*p).or_default();
                            for &(sidx, wd, adv) in &res[i].4 {
                                m.entry(gen_base_si + sidx as u32).or_insert((wd, adv));
                            }
                            state.first_seen_ms.entry(*p).or_insert(tms!());
                        }
                        log_island_best(&state, tms!(), shared.done_total.load(Ordering::Relaxed), &mut hist, &mut last_log_ms, &mut last_logged_best, &mut rng_noop());
                    }

                    let mut scored: Vec<(f64, Pos)> = Vec::new();
                    for (p, m) in state.cand_runs.iter() {
                        if m.len() >= 2 {
                            let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                            let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                            scored.push((w + 0.01 * a, *p));
                        }
                    }
                    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                    let mut rnext = Rng(4242 + gen_idx as u64 * 7919 + trial * 131071);
                    let mut next_batch: Vec<Pos> = Vec::new();
                    if !is_random {
                        let elites: Vec<Pos> = scored.iter().take(16).map(|x| x.1).collect();
                        if !elites.is_empty() {
                            for k in 0..pool_size / 2 {
                                let a = &elites[rnext.gen(elites.len())];
                                let p = if k % 5 == 0 { let b = elites[rnext.gen(elites.len())]; crossover(&mut rnext, a, &b, spec.n_home) } else { mutate(&mut rnext, a, spec.n_home, &spec.carry_idx) };
                                next_batch.push(p);
                            }
                        }
                    }
                    while next_batch.len() < pool_size {
                        next_batch.push(if is_random { random_pos(&mut rnext) } else { prior_pos(&mut rnext, spec) });
                    }
                    batch = next_batch;
                }
            }
            _ => panic!("unknown algo {algo}"),
        }

        stop_pool(&shared);
        for h in handles { let _ = h.join(); }
        let actual_search_wall_ms = tms!();
        let total_fights = shared.done_total.load(Ordering::Relaxed);
        let early_fights = shared.early_total.load(Ordering::Relaxed);

        // Pick top-K diverse candidates to validate independently on fresh seeds.
        // Selection criterion: candidate's average wd over its evaluated runs, requiring at least 2 seeds.
        let mut cand_scored: Vec<(f64, f64, Pos)> = Vec::new();
        for (p, m) in state.cand_runs.iter() {
            if m.len() >= 2 {
                let wd = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                let adv = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                cand_scored.push((wd + 0.01 * adv, wd, *p));
            }
        }
        cand_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut chosen: Vec<Pos> = Vec::new();
        for (_, _, p) in &cand_scored {
            if chosen.iter().all(|q| hamming(q, p, spec.n_home) >= 2) {
                chosen.push(*p);
                if chosen.len() >= 5 { break; }
            }
        }
        for (_, _, p) in &cand_scored {
            if chosen.len() >= 5 { break; }
            if !chosen.contains(p) { chosen.push(*p); }
        }
        while chosen.len() < 5 { chosen.push(default_pos(spec)); }
        let mut info = serde_json::json!({
            "archive_size": state.cand_runs.len(),
            "search_mean_self_wd_top5": chosen.iter().take(5).map(|p| {
                let m = &state.cand_runs[p]; m.values().map(|x| x.0).sum::<f64>() / m.len().max(1) as f64
            }).collect::<Vec<_>>(),
            "pos_diversity_from_default": chosen.iter().map(|p| hamming(p, &default_pos(spec), spec.n_home)).collect::<Vec<_>>(),
        });
        let _ = &chosen;
        let _ = top_candidates_unused();

        // Independent validation on >=val_seeds_n NEW seeds (never used in search)
        if std::env::var("SKIP_VAL").map_or(false, |v| v == "1") {
            let out = serde_json::json!({
                "algo": algo, "budget_sec": budget_sec, "actual_search_wall_ms": actual_search_wall_ms,
                "trial": trial, "rule": rule_name, "threads": threads,
                "search_fights": total_fights, "history": hist,
                "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
                "search_info": { "archive_size": state.cand_runs.len() }, "validation": serde_json::Value::Null,
            });
            std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
            eprintln!("CLIMB_SKIPVAL {} trial={} rule={} budget={}s wall={:.0}ms fights={} archive={}", algo, trial, rule_name, budget_sec, actual_search_wall_ms, total_fights, state.cand_runs.len());
            return;
        }
        let mut all_to_val: Vec<(String, Pos)> = Vec::new();
        all_to_val.push(("baseline_default".into(), default_pos(spec)));
        all_to_val.push(("baseline_mirror_x".into(), mirror_x(&default_pos(spec), spec.n_home)));
        for (i, p) in chosen.iter().enumerate() { all_to_val.push((format!("top{}", i), *p)); }
        let validation = {
            let wv: Vec<(Pos, Vec<u64>)> = all_to_val.iter().map(|(_, p)| {
                (*p, (0..val_seeds_n as u32).map(|j| 999_999_937u64.wrapping_add((j as u64).wrapping_mul(104729))).collect())
            }).collect();
            // Spawn a fresh short-lived validation pool inside a nested scope (new seed_base, no early stop)
            let val_out = std::thread::scope(|sv| {
                let (vs, vh) = spawn_pool(sv, threads, &cpu_list, spec, rules, data, rnd, None);
                let res = eval_cands_wave(&vs, &wv, Instant::now() + Duration::from_secs(120), 0);
                stop_pool(&vs);
                for h in vh { let _ = h.join(); }
                res
            });
            let mut entries = serde_json::Map::new();
            for (i, (name, p)) in all_to_val.iter().enumerate() {
                let n = val_out[i].3.max(1) as f64;
                let wr = val_out[i].0 / n;
                let pure_wins = val_out[i].4.iter().filter(|x| x.1 > 0.75).count();
                let draws = val_out[i].4.iter().filter(|x| x.1 > 0.25 && x.1 < 0.75).count();
                entries.insert(name.clone(), serde_json::json!({
                    "win_rate": pure_wins as f64 / n, "win_draw_rate": wr, "wins": pure_wins, "draws": draws, "n": val_out[i].3, "pos": pos_json(p)
                }));
            }
            serde_json::Value::Object(entries)
        };

        let out = serde_json::json!({
            "algo": algo, "budget_sec": budget_sec, "actual_search_wall_ms": actual_search_wall_ms,
            "trial": trial, "rule": rule_name, "threads": threads,
            "search_fights": total_fights, "early_fights": early_fights,
            "search_fights_per_s": total_fights as f64 / (actual_search_wall_ms / 1000.0).max(1e-3),
            "history": hist, "search_info": info, "validation": validation,
            "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        eprintln!("CLIMB {} trial={} rule={} budget={}s wall={:.0}ms fights={} archive={} out={}",
            algo, trial, rule_name, budget_sec, actual_search_wall_ms, total_fights, out["search_info"]["archive_size"], out_path);
        let v = &out["validation"];
        eprintln!("  default_wr={:.3} mirror_wr={:.3} top0={:.3} top1={:.3} top2={:.3}",
            v["baseline_default"]["win_rate"].as_f64().unwrap_or(-1.0),
            v["baseline_mirror_x"]["win_rate"].as_f64().unwrap_or(-1.0),
            v.get("top0").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top1").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top2").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0));
    });
}

fn top_candidates_unused() {}

fn rng_noop() -> Rng { Rng(1) }

fn log_island_best(
    state: &SearchState, t_ms: f64, fights: u64, hist: &mut Vec<serde_json::Value>,
    last_log_ms: &mut f64, last_logged_best: &mut f64, _rng: &mut Rng,
) {
    let mut best_sc = -1.0; let mut best_wd = 0.0; let mut best_p = None;
    for (p, m) in state.cand_runs.iter() {
        if m.len() >= 2 {
            let wd = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
            let adv = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
            let sc = wd + 0.01 * adv;
            if sc > best_sc { best_sc = sc; best_wd = wd; best_p = Some(*p); }
        }
    }
    if let Some(p) = best_p {
        if best_wd > *last_logged_best + 1e-6 || t_ms - *last_log_ms >= 200.0 {
            hist.push(serde_json::json!({"t_ms": t_ms, "fights": fights, "best_wd": best_wd, "best_pos": pos_json(&p), "n_pos_ge_k": state.cand_runs.len()}));
            *last_logged_best = best_wd; *last_log_ms = t_ms;
        }
    }
}

fn hybrid_tail(
    shared: &Arc<PoolShared>, spec: &Spec, unit_order: &[usize], budget_sec: f64, t0: Instant,
    state: &mut SearchState, hist: &mut Vec<serde_json::Value>, last_log_ms: &mut f64, last_logged_best: &mut f64,
    seed_for: fn(u32) -> u64, _rule: Option<EarlyStopRule>, use_virtual: bool, cpu_budget_sec: f64, threads: usize, cpu_start: f64,
) {
    let deadline = if use_virtual { t0 + Duration::from_secs(86400) } else { t0 + Duration::from_secs_f64(budget_sec) };
    let cur_tms = |h0: Instant, hstart: f64| -> f64 { if use_virtual { ((proc_cpu_sec() - cpu_start - hstart) / threads as f64) * 1000.0 } else { h0.elapsed().as_secs_f64() * 1000.0 } };
    let _ = cur_tms;
    let n = spec.n_home;
    let mut r = Rng(314159 + budget_sec.to_bits());
    let base_cpu = proc_cpu_sec();
    while (!use_virtual && Instant::now() < deadline) || (use_virtual && (proc_cpu_sec() - base_cpu) < (cpu_budget_sec * 192.0 * (1.0 - 0.65))) {
        // pick top diverse elites from archive (by their average wd over evaluated seeds)
        let mut scored: Vec<(f64, Pos)> = state.cand_runs.iter().filter_map(|(p, m)| {
            if m.len() >= 2 {
                let wd = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                Some((wd, *p))
            } else { None }
        }).collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut wave: Vec<(Pos, Vec<u64>)> = Vec::new();
        // Add top-2 incumbent on fresh seeds + mutants on common seeds
        let gen_base = (shared.done_total.load(Ordering::Relaxed) as u32) % 4000;
        let sids: Vec<u64> = (0..3u32).map(|j| seed_for(5000 + gen_base + j)).collect();
        for k in 0..48 {
            if scored.is_empty() { break; }
            let parent = &scored[r.gen(scored.len().min(8))].1;
            let p = if k < 12 {
                // targeted unit-coordinate neighborhood around elite
                let u = unit_order[k % unit_order.len()];
                let mut p = *parent; p[u] = r.gen(28) as u8; unique_pos(&p, n)
            } else if k % 4 == 0 {
                mutate(&mut r, &mirror_x(parent, n), n, &spec.carry_idx)
            } else {
                mutate(&mut r, parent, n, &spec.carry_idx)
            };
            wave.push((p, sids.clone()));
        }
        if wave.is_empty() { break; }
        // evaluate on fresh window seeds and merge
        let d4 = if use_virtual { Instant::now() + Duration::from_nanos(v_deadline_ns_val(shared).saturating_sub((proc_cpu_sec()*1e9) as u64)) } else { (Instant::now() + Duration::from_millis(220)).min(deadline) };
        let vlim = if use_virtual { v_deadline_ns_val(shared) } else { 0 };
        let res = eval_cands_wave(shared, &wave, d4, vlim);
        clear_queue(shared);
        for (i, (p, _)) in wave.iter().enumerate() {
            let m = state.cand_runs.entry(*p).or_default();
            for &(sidx, wd, adv) in &res[i].4 {
                m.entry(5000 + gen_base + sidx as u32).or_insert((wd, adv));
            }
            state.first_seen_ms.entry(*p).or_insert(t0.elapsed().as_secs_f64()*1000.0);
        }
        // Log best by average over seeds evaluated on candidate (only compare candidates with >=4 seeds for cross-group fairness)
        let mut best_wd = 0.0; let mut best_p = None;
        for (p, m) in state.cand_runs.iter() {
            if m.len() >= 4 {
                let wd = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                if wd > best_wd { best_wd = wd; best_p = Some(*p); }
            }
        }
        if let Some(p) = best_p {
            let t_ms = t0.elapsed().as_secs_f64()*1000.0;
            if best_wd > *last_logged_best + 1e-6 || t_ms - *last_log_ms >= 200.0 {
                hist.push(serde_json::json!({"t_ms": t_ms, "fights": shared.done_total.load(Ordering::Relaxed), "best_wd": best_wd, "best_pos": pos_json(&p), "n_pos_ge_k": state.cand_runs.len()}));
                *last_logged_best = best_wd; *last_log_ms = t_ms;
            }
        }
    }
}

fn rng_state(seed: u64) -> Rng { Rng(987654321u64 ^ seed.wrapping_mul(6364136223846793005)) }

fn hamming(a: &Pos, b: &Pos, n: usize) -> usize {
    (0..n).filter(|&i| a[i] != b[i]).count()
}

fn pos_json(p: &Pos) -> serde_json::Value {
    serde_json::Value::Array(p.iter().map(|&c| serde_json::json!([c/7, c%7])).collect())
}

fn total_rem_ns(cpu_budget_sec: f64, _threads: usize, used_ns: u64) -> u64 {
    let total = (cpu_budget_sec * 192.0 * 1e9) as u64;
    total.saturating_sub(used_ns).max(1_000_000)
}
fn v_deadline_ns_val(shared: &Arc<PoolShared>) -> u64 {
    shared.v_deadline_nanos.load(Ordering::Relaxed)
}
fn v_limit_noop() {}


fn pack_pos(p: &Pos) -> u64 { u64::from_le_bytes(*p) }

/// Non-blocking self-contained multi-chain coordinate ascent with:
///  - exact common-seed intersection scoring (CRN, unbiased even under partial completion)
///  - in-flight dedup & stale-queue cancellation with result salvage (late results are never discarded)
///  - successive seed-budget allocation (2 seeds coarse screen -> 4-8 seeds for promising leaders)
fn run_fast_climb(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let algo = args[0].as_str();
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let rule_name = args.get(4).map(|s| s.as_str()).unwrap_or("none");
    let cpu_list = args.get(5).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
    let val_seeds_n: usize = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(200);
    let out_path = args.get(7).cloned().unwrap_or_else(|| format!("/tmp/fc_{}_{}.json", algo, trial));
    let rule = rule_from_name(rule_name);
    let seed_for = |si: u32| -> u64 { 100_003u64.wrapping_add((si as u64).wrapping_mul(7919)) };
    let is_multi = algo == "fast_multi";

    std::thread::scope(|s| {
        let (shared, handles) = spawn_pool(s, threads, &cpu_list, spec, rules, data, rnd, rule);
        let t0 = Instant::now();
        let cpu_start = proc_cpu_sec();
        let limit_ms = budget_sec * 1000.0;
        let cur_t_ms = || -> f64 { (t0.elapsed().as_secs_f64() * 1000.0).min(limit_ms) };

        let n = spec.n_home;
        let mut rng = Rng(13579 + trial.wrapping_mul(104729));

        // unit order: carries first
        let mut unit_order: Vec<usize> = Vec::new();
        for &c in &spec.carry_idx { if c < n && !unit_order.contains(&c) { unit_order.push(c); } }
        for i in 0..n { if !unit_order.contains(&i) { unit_order.push(i); } }

        let n_chains = if is_multi { 4 } else { 8 };
        let mut chain_cur: Vec<Pos> = (0..n_chains).map(|c| match c {
            0 => default_pos(spec),
            1 => mirror_x(&default_pos(spec), n),
            _ => {
                let mut rr = Rng(7777 + c as u64 * 911 + trial * 131);
                if c % 4 == 3 { prior_pos(&mut rr, spec) } else {
                    let mut p = if c % 2 == 0 { default_pos(spec) } else { mirror_x(&default_pos(spec), n) };
                    for _ in 0..(1 + c % 3) { let i = rng.gen(n); p[i] = rng.gen(28) as u8; }
                    unique_pos(&p, n)
                }
            }
        }).collect();
        let mut chain_u_idx = vec![0usize; n_chains]; // cursor into unit_order
        let mut chain_cands: Vec<Vec<Pos>> = vec![Vec::new(); n_chains];
        let mut chain_seeds: Vec<Vec<u32>> = (0..n_chains).map(|_| vec![0, 1]).collect();
        let mut chain_stall = vec![0u32; n_chains];

        // Global results: pos -> (seed_id -> (wd, adv))
        let mut res: HashMap<Pos, HashMap<u32, (f64, f64)>> = HashMap::new();
        let mut inflight: HashSet<(Pos, u32)> = HashSet::new();
        let mut next_seed = 100u32;
        let mut hist: Vec<serde_json::Value> = Vec::new();
        let mut last_hist_ms = -1000.0;
        let mut best_wd_ever = 0.0f64;

        // Neighbor generator for a chain's anchor on unit u: anchor + all 28 positions of unit u + mirror_x(anchor) + swaps
        let make_neigh = |anchor: &Pos, u: usize, full28: bool| -> Vec<Pos> {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            out.push(*anchor); seen.insert(*anchor);
            let mx = mirror_x(anchor, n);
            if seen.insert(mx) { out.push(mx); }
            let cells: Vec<u8> = if full28 { (0..28u8).collect() } else {
                // local 12 cells first (same row & adjacent rows within +-2 col) + random global fill
                let (r0, c0) = rc_of(anchor[u]);
                let mut cc = Vec::new();
                for dr in [-1i32, 0, 1] {
                    for dc in [-2i32, -1, 1, 2] {
                        let rr = (r0 + dr).clamp(0, 3) as u8;
                        let ccx = (c0 + dc).clamp(0, 6) as u8;
                        cc.push(rr * 7 + ccx);
                    }
                }
                cc.sort(); cc.dedup();
                let mut all: Vec<u8> = cc;
                for x in 0..28u8 { if !all.contains(&x) { all.push(x); } }
                all
            };
            for &c in &cells {
                let mut p = *anchor; p[u] = c;
                if seen.insert(p) { out.push(p); }
            }
            if full28 {
                for j in 0..n {
                    if j == u { continue; }
                    let mut p = *anchor; p.swap(u, j);
                    if seen.insert(p) { out.push(p); }
                }
            }
            out
        };

        for c in 0..n_chains {
            chain_cands[c] = make_neigh(&chain_cur[c], unit_order[0], is_multi);
            chain_u_idx[c] = 1;
        }

        let score_with = |m: &HashMap<u32, (f64, f64)>, common: &[u32]| -> f64 {
            let mut w = 0.0; let mut a = 0.0;
            for &si in common {
                if let Some(&(wd, adv)) = m.get(&si) { w += wd; a += adv; }
            }
            w / common.len().max(1) as f64 + 0.025 * a / common.len().max(1) as f64
        };
        // Number of target seeds a candidate needs in a chain neighborhood
        let target_s_for_chain = |chain_neigh_len: usize, t_ms: f64| -> usize {
            if is_multi { 2 }
            else if budget_sec <= 1.2 { if t_ms < 500.0 { 2 } else { 3 } }
            else if budget_sec <= 3.2 { 3 }
            else { 4 }
        };

        while cur_t_ms() < limit_ms {
            // 1. Drain completed results (late arrivals from previous waves included)
            {
                let mut o = shared.out.lock().unwrap();
                for (tag, seq, wd, _m, adv) in o.drain(..) {
                    let p: Pos = (tag as u64).to_le_bytes();
                    let si = seq as u32;
                    res.entry(p).or_default().insert(si, (wd, adv));
                    inflight.remove(&(p, si));
                }
            }

            // 2. Compute chain progress & advance chain neighborhoods whose current neighborhood is sufficiently resolved
            for c in 0..n_chains {
                let cur = chain_cur[c];
                let t_seed = target_s_for_chain(chain_cands[c].len(), cur_t_ms());
                let sids = &chain_seeds[c];
                // Count how many candidates already have >= min(k, available) seeds on sids
                let min_common_needed = 2usize.min(sids.len());
                let mut resolved = 0usize;
                for p in &chain_cands[c] {
                    let have = res.get(p).map_or(0, |m| sids.iter().filter(|si| m.contains_key(si)).count());
                    if have >= sids.len().min(t_seed) { resolved += 1; }
                }
                let total_c = chain_cands[c].len();
                // Advance chain when: >=80% resolved, OR >= t_seed resolution for >= 12 candidates and chain was waiting >= wave_timeout
                let enough = (resolved as f32) >= (total_c as f32) * 0.85 || resolved >= 24 && cur_t_ms() - last_hist_ms > 10.0;

                if enough && cur_t_ms() < limit_ms - 40.0 {
                    // Evaluate anchor & best candidate on exact common seeds
                    let am = res.get(&cur);
                    let mut best_p = cur;
                    let mut best_sc = am.map_or(-1.0, |m| {
                        let s: Vec<u32> = sids.iter().cloned().filter(|si| m.contains_key(si)).collect();
                        if s.len() >= min_common_needed { score_with(m, &s) } else { -1.0 }
                    });
                    // Also check global elite candidates as candidates for this chain (elite pool sharing)
                    let mut best_cand_n = 0usize;
                    for cand in &chain_cands[c] {
                        let cm = match res.get(cand) { Some(m) => m, None => continue };
                        let common: Vec<u32> = sids.iter().cloned().filter(|si| cm.contains_key(si)).collect();
                        if common.len() < min_common_needed { continue; }
                        best_cand_n += 1;
                        let mut sc = score_with(cm, &common);
                        // Prefer candidates proven on more seeds when close
                        let full_cnt = m_len(&res, cand);
                        if full_cnt >= 6 { sc += 0.015; }
                        if sc > best_sc + 1e-6 {
                            // verify anchor score on exact same common seeds for apples-to-apples comparison!
                            if let Some(am) = am {
                                let a_sc = score_with(am, &common);
                                if sc > a_sc + 1e-4 { best_sc = sc; best_p = *cand; }
                            } else if best_p == cur {
                                best_sc = sc; best_p = *cand;
                            }
                        }
                    }
                    let _ = best_cand_n;
                    // Occasionally consider top global elite with >=4 seeds
                    let mut globals: Vec<(f64, Pos)> = res.iter().filter_map(|(p, m)| {
                        if m.len() >= 4 {
                            let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                            Some((w, *p))
                        } else { None }
                    }).collect();
                    globals.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                    if let Some(&(gw, gp)) = globals.first() {
                        if gp != best_p && chain_stall[c] >= 2 && gw > 0.4 && rng.f64() < 0.35 {
                            best_p = gp;
                        }
                    }

                    if best_p != cur {
                        chain_cur[c] = best_p;
                        chain_stall[c] = 0;
                    } else {
                        chain_stall[c] += 1;
                    }

                    // Restart chain if stuck for several steps
                    if chain_stall[c] >= (if is_multi { 2 } else { 3 }) {
                        let base = if let Some(&(_, gp)) = globals.first() {
                            if c % 2 == 0 { mutate(&mut rng, &gp, n, &spec.carry_idx) }
                            else {
                                // perturb 2-3 units of global best to explore neighboring basin
                                let mut p = gp;
                                for _ in 0..2 { let i = unit_order[rng.gen(unit_order.len())]; p[i] = rng.gen(28) as u8; }
                                unique_pos(&p, n)
                            }
                        } else {
                            prior_pos(&mut rng, spec)
                        };
                        chain_cur[c] = base;
                        chain_stall[c] = 0;
                    }

                    let u = unit_order[chain_u_idx[c] % unit_order.len()];
                    chain_u_idx[c] += 1;
                    chain_cands[c] = make_neigh(&chain_cur[c], u, is_multi);

                    // Assign fresh common seeds for this neighborhood (2-4 seeds)
                    let ns_cnt = if budget_sec <= 1.2 { 2 } else if budget_sec <= 3.2 { 3 } else { 4 };
                    let ns: Vec<u32> = (0..ns_cnt).map(|_| { let x = next_seed; next_seed += 1; x }).collect();
                    chain_seeds[c] = ns;
                }
            }

            // 3. Build a proportional batch of missing (pos, seed_idx) tasks, balancing across chains and interleaving seeds
            let max_batch = (threads * 2).max(96); // ~2 fights per worker per wave -> tight tail, responsive
            let mut batches_per_chain: Vec<Vec<(Pos, u32)>> = vec![Vec::new(); n_chains];
            for c in 0..n_chains {
                let sids = &chain_seeds[c];
                // For each candidate in priority order (anchor first, then others), find missing seeds
                let cands = &chain_cands[c];
                let ns_want = sids.len();
                for round in 0..ns_want {
                    for p in cands {
                        let si = sids[round];
                        if res.get(p).map_or(true, |m| !m.contains_key(&si)) && !inflight.contains(&(*p, si)) {
                            batches_per_chain[c].push((*p, si));
                        }
                    }
                }
            }
            let mut batch: Vec<(Pos, u32)> = Vec::new();
            let mut idx_in_c = vec![0usize; n_chains];
            // Round-robin across chains to give equal throughput to each chain
            loop {
                let mut added = false;
                for c in 0..n_chains {
                    if idx_in_c[c] < batches_per_chain[c].len() && batch.len() < max_batch {
                        batch.push(batches_per_chain[c][idx_in_c[c]]);
                        idx_in_c[c] += 1;
                        added = true;
                    }
                }
                if !added || batch.len() >= max_batch { break; }
            }

            // Fill leftover slots with:
            // (a) extra seeds (seeds 50000.. range -> map to seed_for) on global top candidates to verify leaders (up to 25% of batch)
            // (b) fresh random/prior exploration on 1 seed (up to 15% of batch)
            let rem_slots = max_batch.saturating_sub(batch.len());
            if rem_slots > 0 {
                let mut top_global: Vec<(f64, Pos)> = res.iter().filter_map(|(p, m)| {
                    if m.len() >= 2 {
                        let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                        Some((w, *p))
                    } else { None }
                }).collect();
                top_global.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                let extra_target = rem_slots / 3;
                for k in 0..extra_target {
                    if top_global.is_empty() { break; }
                    let p = top_global[k % top_global.len().min(12)].1;
                    let si = next_seed; next_seed += 1;
                    if !inflight.contains(&(p, si)) { batch.push((p, si)); }
                }
            }
            let explore_target = rem_slots / 5;
            for _ in 0..explore_target {
                let ci = rng.gen(n_chains);
                let base_c = chain_cur[ci];
                let p = if rng.f64() < 0.4 { prior_pos(&mut rng, spec) } else if rng.f64() < 0.5 { mirror_x(&base_c, n) } else {
                    mutate(&mut rng, &base_c, n, &spec.carry_idx)
                };
                let si = next_seed; next_seed += 1;
                if !inflight.contains(&(p, si)) { batch.push((p, si)); }
            }

            // 4. Swap queue atomically: cancel unstarted items in old queue (removing from inflight), push new batch
            {
                let mut q = shared.queue.lock().unwrap();
                for old in q.drain(..) {
                    let op: Pos = (old.tag).to_le_bytes();
                    inflight.remove(&(op, old.seq as u32));
                }
                for (p, si) in batch {
                    if res.get(&p).map_or(true, |m| !m.contains_key(&si)) && !inflight.contains(&(p, si)) {
                        inflight.insert((p, si));
                        q.push_back(WorkItem { pos: p, seed: seed_for(si), tag: pack_pos(&p), seq: si as u64 });
                    }
                }
            }
            shared.cv.notify_all();

            // 5. Log best-so-far snapshot (only candidates with >=2 evaluated seeds, scored on their evaluated seeds)
            let t_now = cur_t_ms();
            if t_now - last_hist_ms >= 100.0 {
                let mut best_wd = 0.0; let mut best_p = None;
                for (p, m) in res.iter() {
                    if m.len() >= 2 {
                        let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                        let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                        if w + 0.01 * a > best_wd { best_wd = w; best_p = Some(*p); }
                    }
                }
                if let Some(p) = best_p {
                    if best_wd > best_wd_ever + 1e-6 || t_now - last_hist_ms >= 300.0 {
                        hist.push(serde_json::json!({
                            "t_ms": t_now, "fights": shared.done_total.load(Ordering::Relaxed),
                            "best_wd": best_wd, "best_pos": pos_json(&p), "n_pos_ge_k": res.len(),
                            "inflight": inflight.len(),
                        }));
                        best_wd_ever = best_wd.max(best_wd_ever);
                        last_hist_ms = t_now;
                    }
                }
            }

            std::thread::sleep(Duration::from_millis(8));
        }

        // Final drain (allow workers up to 1.2s wall to return in-flight fights — NOT counted in search time? No: must count!)
        // For strict budget honesty: search wall clock stops HERE. Do NOT wait for leftover fights before picking candidates,
        // only drain results that are ALREADY in shared.out right now.
        {
            let mut o = shared.out.lock().unwrap();
            for (tag, seq, wd, _m, adv) in o.drain(..) {
                let p: Pos = tag.to_le_bytes();
                res.entry(p).or_default().insert(seq as u32, (wd, adv));
            }
        }
        let wall_search_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let fights_at_deadline = shared.done_total.load(Ordering::Relaxed);

        stop_pool(&shared);
        for h in handles { let _ = h.join(); }

        // Select top 5 candidates by (win_draw on evaluated seeds - overfitting penalty for tiny seed count)
        let mut scored: Vec<(f64, f64, Pos)> = Vec::new();
        for (p, m) in res.iter() {
            if m.len() >= 2 {
                let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                // Penalize candidates evaluated on very few seeds (<4) so winners are reliable
                let penalty = if m.len() < 4 { 0.06 } else { 0.0 };
                scored.push((w + 0.01 * a - penalty, w, *p));
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut chosen: Vec<Pos> = Vec::new();
        for (_, _, p) in &scored {
            if chosen.iter().all(|q| hamming(q, p, n) >= 2) {
                chosen.push(*p);
                if chosen.len() >= 5 { break; }
            }
        }
        for (_, _, p) in &scored {
            if chosen.len() >= 5 { break; }
            if !chosen.contains(p) { chosen.push(*p); }
        }
        while chosen.len() < 5 { chosen.push(default_pos(spec)); }

        // Validation on >=val_seeds_n fresh unseen seeds (no early stop)
        let mut all_to_val: Vec<(String, Pos)> = Vec::new();
        all_to_val.push(("baseline_default".into(), default_pos(spec)));
        all_to_val.push(("baseline_mirror_x".into(), mirror_x(&default_pos(spec), n)));
        for (i, p) in chosen.iter().enumerate() { all_to_val.push((format!("top{}", i), *p)); }

        let validation = std::thread::scope(|sv| {
            let (vs, vh) = spawn_pool(sv, threads.min(val_seeds_n.max(threads)), &cpu_list, spec, rules, data, rnd, None);
            let wv: Vec<(Pos, Vec<u64>)> = all_to_val.iter().map(|(_, p)| {
                (*p, (0..val_seeds_n as u32).map(|j| 999_999_937u64.wrapping_add((j as u64).wrapping_mul(104729))).collect())
            }).collect();
            let res_v = eval_cands_wave(&vs, &wv, Instant::now() + Duration::from_secs(120), 0);
            stop_pool(&vs);
            for h in vh { let _ = h.join(); }
            let mut entries = serde_json::Map::new();
            for (i, (name, p)) in all_to_val.iter().enumerate() {
                let n_v = res_v[i].3.max(1) as f64;
                let pure_wins = res_v[i].4.iter().filter(|x| x.1 > 0.75).count();
                let draws = res_v[i].4.iter().filter(|x| x.1 > 0.25 && x.1 < 0.75).count();
                entries.insert(name.clone(), serde_json::json!({
                    "win_rate": pure_wins as f64 / n_v, "win_draw_rate": res_v[i].0 / n_v,
                    "wins": pure_wins, "draws": draws, "n": res_v[i].3, "pos": pos_json(p)
                }));
            }
            serde_json::Value::Object(entries)
        });

        let self_wd_top5: Vec<f64> = chosen.iter().map(|p| res.get(p).map_or(0.0, |m| m.values().map(|x| x.0).sum::<f64>() / m.len().max(1) as f64)).collect();
        let out = serde_json::json!({
            "algo": algo, "budget_sec": budget_sec, "actual_search_wall_ms": wall_search_ms,
            "trial": trial, "rule": rule_name, "threads": threads,
            "search_fights": fights_at_deadline,
            "search_fights_per_s": fights_at_deadline as f64 / (wall_search_ms / 1000.0).max(1e-3),
            "history": hist,
            "search_info": {
                "archive_size": res.len(),
                "search_mean_self_wd_top5": self_wd_top5,
                "pos_diversity_from_default": chosen.iter().map(|p| hamming(p, &default_pos(spec), n)).collect::<Vec<_>>(),
            },
            "validation": validation,
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        let v = &out["validation"];
        eprintln!("CLIMB {} trial={} rule={} budget={}s wall={:.0}ms fights={} archive={} out={}",
            algo, trial, rule_name, budget_sec, wall_search_ms, fights_at_deadline, res.len(), out_path);
        eprintln!("  default_wr={:.3} mirror_wr={:.3} top0={:.3} top1={:.3} top2={:.3} self_top0={:.3}",
            v["baseline_default"]["win_rate"].as_f64().unwrap_or(-1.0),
            v["baseline_mirror_x"]["win_rate"].as_f64().unwrap_or(-1.0),
            v.get("top0").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top1").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top2").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            self_wd_top5.get(0).copied().unwrap_or(-1.0));
    });
}

fn m_len(res: &HashMap<Pos, HashMap<u32, (f64, f64)>>, p: &Pos) -> usize {
    res.get(p).map_or(0, |m| m.len())
}

fn pack_pos_s(p: &Pos) -> u64 { u64::from_le_bytes(*p) }

/// SmartClimb: designed for 192-core budget-limited positioning summit search.
/// Phases (all time-budget driven, never hard-blocking past budget):
///   Phase A (first ~15-25% of budget): Parallel Coordinate Scan from baselines (default + mirror)
///     - Test ALL units' 28-cell single-move positions (deduped) on 1 common seed (fast, wide net to escape 0% valley).
///     - ALSO simultaneously test ~64 prior/random diversified boards on 1 common seed (catches non-local jumps like Jhin).
///     - Immediately re-score top-24 from Phase A on 4 fresh common seeds to find genuine footholds (win>0 or high adv).
///   Phase B (middle ~55% of budget): Multi-beam Coordinate Ascent + Targeted 2-swap from footholds
///     - Maintain elite pool of top diverse positions with high multi-seed win rate.
///     - Each round: for top-4 anchors, enumerate all 28 positions for one unit (round-robin unit order, carries & key opener prioritized)
///       plus 8 pairwise swaps with unit positions; evaluate on 3 common seeds per round (fresh seed window each round to prevent overfit).
///     - Verify round winners on the full validation-like common seed pool (up to 16 seeds) before accepting into elite pool.
///   Phase C (last ~25% of budget): Elite Verification & Exploitation
///     - Evaluate top-12 candidates on 16-32 fresh common seeds, pick the most reliable maximum.
fn run_smart_climb(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let rule_name = args.get(4).map(|s| s.as_str()).unwrap_or("none");
    let cpu_list = args.get(5).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
    let val_seeds_n: usize = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(200);
    let out_path = args.get(7).cloned().unwrap_or_else(|| format!("/tmp/sc_{}_{}.json", budget_sec, trial));
    let rule = rule_from_name(rule_name);

    std::thread::scope(|s| {
        let (shared, handles) = spawn_pool(s, threads, &cpu_list, spec, rules, data, rnd, rule);
        let t0 = Instant::now();
        let limit_ms = budget_sec * 1000.0;
        let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;

        let n = spec.n_home;
        let mut rng = Rng(987_654 + trial.wrapping_mul(6271));

        // Store per-candidate evaluated (seed_id -> wd, adv)
        let mut table: HashMap<Pos, HashMap<u32, (f64, f64)>> = HashMap::new();
        // In-flight map: (Pos, u32 seed_id) -> bool, with tag encoding pos & seq encoding seed_id
        let mut inflight: HashSet<(Pos, u32)> = HashSet::new();
        let mut seed_cursor: u32 = 0;
        let mut next_fresh = || { let x = seed_cursor; seed_cursor += 1; x };

        // pump defined as free function below to avoid borrow conflicts


        let mut hist: Vec<serde_json::Value> = Vec::new();
        let mut last_hist = -1000.0f64;
        let mut best_hist_wd = 0.0f64;
        let log_snap = |cur_ms: f64, table: &HashMap<Pos, HashMap<u32, (f64, f64)>>, hist: &mut Vec<serde_json::Value>, last_hist: &mut f64, best_hist_wd: &mut f64, force: bool| {
            let mut best_w = 0.0; let mut best_p = None;
            for (p, m) in table.iter() {
                if m.len() >= 3 {
                    let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                    let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                    if w + 0.01 * a > best_w { best_w = w; best_p = Some(*p); }
                }
            }
            if let Some(p) = best_p {
                if force || best_w > *best_hist_wd + 1e-4 || cur_ms - *last_hist >= 250.0 {
                    hist.push(serde_json::json!({"t_ms": cur_ms, "fights": shared.done_total.load(Ordering::Relaxed), "best_wd": best_w, "best_pos": pos_json(&p), "n_pos_ge_k": table.len()}));
                    *best_hist_wd = (*best_hist_wd).max(best_w);
                    *last_hist = cur_ms;
                }
            }
        };

        // Helper to run a finite batch synchronously until complete OR given time slice expires.
        // Non-blocking slice: returns whatever finished within `slice_ms`.
        // ---------------- Phase A: wide scan from baseline + diverse prior ----------------
        let base = default_pos(spec);
        let mx = mirror_x(&base, n);
        let mut phase_a_list: Vec<Pos> = vec![base, mx];
        {
            let mut seen: HashSet<Pos> = HashSet::new();
            seen.insert(base); seen.insert(mx);
            // All single-unit moves for ALL units (ordered: carries first, then frontline)
            let mut u_order: Vec<usize> = Vec::new();
            for &c in &spec.carry_idx { if c < n && !u_order.contains(&c) { u_order.push(c); } }
            for i in 0..n { if !u_order.contains(&i) { u_order.push(i); } }
            for u in u_order {
                for cell in 0..28u8 {
                    let mut p = base; p[u] = cell;
                    if seen.insert(p) { phase_a_list.push(p); }
                    let mut pm = mx; pm[u] = cell;
                    if seen.insert(pm) { phase_a_list.push(pm); }
                }
            }
            // Add prior positions
            let n_prior = if budget_sec <= 1.2 { 128 } else { 256 };
            while phase_a_list.len() < phase_a_list.len().min(400) + n_prior {
                let p = prior_pos(&mut rng, spec);
                if seen.insert(p) { phase_a_list.push(p); }
            }
        }
        let s_a: Vec<u32> = (0..1u32).map(|_| next_fresh()).collect();
        let phase_a_budget_ms = budget_sec * if budget_sec <= 1.2 { 300.0 } else { 480.0 };
        run_batch_inner(&shared, limit_ms, threads, phase_a_list.iter().map(|p| (*p, s_a.clone())).collect(), phase_a_budget_ms, &cur_ms, &mut table, &mut inflight);

        // Re-evaluate top footholds on 3 seeds
        let mut seed1_ranked: Vec<(f64, Pos)> = Vec::new();
        for p in &phase_a_list {
            if let Some(m) = table.get(p) {
                if m.len() >= 1 {
                    let (w, a) = m.values().next().unwrap().clone();
                    seed1_ranked.push((w + 0.03 * a, *p));
                }
            }
        }
        seed1_ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut seed_s: Vec<u32> = Vec::new();
        for _ in 0..4 { seed_s.push(next_fresh()); }
        let mut p2_cands: Vec<(Pos, Vec<u32>)> = Vec::new();
        for (_, p) in seed1_ranked.iter().take(48) { p2_cands.push((*p, seed_s.clone())); }
        p2_cands.push((base, seed_s.clone()));
        p2_cands.push((mx, seed_s.clone()));
        run_batch_inner(&shared, limit_ms, threads, p2_cands, budget_sec * if budget_sec <= 1.2 { 220.0 } else { 350.0 }, &cur_ms, &mut table, &mut inflight);
        log_snap(cur_ms(), &table, &mut hist, &mut last_hist, &mut best_hist_wd, true);

        // ---------------- Phase B: iterative beam coordinate ascent from elite pool ----------------
        let mut round_idx = 0usize;
        let phase_b_end = limit_ms * (if budget_sec <= 1.2 { 0.82 } else { 0.86 });
        let elite_val_seeds: Vec<u32> = (0..8u32).map(|_| next_fresh()).collect();

        while cur_ms() < phase_b_end - 30.0 {
            round_idx += 1;
            // Select top diverse anchors with >=3 seeds on current table (common last-8 seeds check)
            let mut scored: Vec<(f64, f64, Pos)> = Vec::new();
            for (p, m) in table.iter() {
                if m.len() >= 3 {
                    let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                    let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                    scored.push((w + 0.015 * a, w, *p));
                }
            }
            scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let mut anchors: Vec<Pos> = Vec::new();
            for (_, _, p) in &scored {
                if anchors.iter().all(|q: &Pos| hamming(q, p, n) >= 2) { anchors.push(*p); }
                if anchors.len() >= (if budget_sec <= 1.2 { 4 } else { 6 }) { break; }
            }
            for (_, _, p) in &scored {
                if anchors.len() >= 4 { break; }
                if !anchors.contains(p) { anchors.push(*p); }
            }
            if anchors.is_empty() { anchors.push(base); anchors.push(mx); }

            // For each anchor, pick ONE unit to optimize (rotate through units: prioritize carry_idx, plus swap-2 candidates)
            let u_unit = unit_order_for(spec)[(round_idx - 1) % n];
            let mut wave: Vec<Pos> = Vec::new();
            let mut seen = HashSet::new();
            for a in &anchors {
                // all 28 positions of unit u_unit
                for cell in 0..28u8 {
                    let mut p = *a; p[u_unit] = cell;
                    if seen.insert(p) { wave.push(p); }
                }
                // also targeted 1-move of main carry + mirror of anchor
                let mx_a = mirror_x(a, n);
                if seen.insert(mx_a) { wave.push(mx_a); }
                // 4 random mutations around anchor
                for _ in 0..4 {
                    let mp = mutate(&mut rng, a, n, &spec.carry_idx);
                    if seen.insert(mp) { wave.push(mp); }
                }
            }
            let mut ws_s: Vec<u32> = Vec::new();
            for _ in 0..2 { ws_s.push(next_fresh()); }
            let slice_ms = (phase_b_end - cur_ms()).min(if budget_sec <= 1.2 { 170.0 } else { 240.0 });
            run_batch_inner(&shared, limit_ms, threads, wave.iter().map(|p| (*p, ws_s.clone())).collect(), slice_ms, &cur_ms, &mut table, &mut inflight);

            // Successive halving / verification of this round's winners on elite_val_seeds (8 seeds)
            let mut winners: Vec<(f64, Pos)> = Vec::new();
            for p in &wave {
                if let Some(m) = table.get(p) {
                    // score on ws_s (2 seeds) + any previous
                    let w = ws_s.iter().filter_map(|si| m.get(si)).map(|x| x.0).sum::<f64>() / ws_s.len() as f64;
                    let a = ws_s.iter().filter_map(|si| m.get(si)).map(|x| x.1).sum::<f64>() / ws_s.len() as f64;
                    winners.push((w + 0.02 * a, *p));
                }
            }
            winners.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let mut ver_wave: Vec<(Pos, Vec<u32>)> = Vec::new();
            for (_, p) in winners.iter().take(12) { ver_wave.push((*p, elite_val_seeds.clone())); }
            // also verify incumbent top anchors on these 8 seeds so new vs old are compared fairly on same 8 seeds!
            for a in &anchors { ver_wave.push((*a, elite_val_seeds.clone())); }
            if !ver_wave.is_empty() {
                run_batch_inner(&shared, limit_ms, threads, ver_wave, (phase_b_end - cur_ms()).min(if budget_sec <= 1.2 { 120.0 } else { 160.0 }), &cur_ms, &mut table, &mut inflight);
            }
            log_snap(cur_ms(), &table, &mut hist, &mut last_hist, &mut best_hist_wd, false);
        }

        // ---------------- Phase C: final reliable elite verification on fresh seeds ----------------
        let final_seed_pool: Vec<u32> = (0..24u32).map(|_| next_fresh()).collect();
        let mut final_scored: Vec<(f64, Pos)> = Vec::new();
        for (p, m) in table.iter() {
            if m.len() >= 3 {
                let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                final_scored.push((w + 0.01 * a, *p));
            }
        }
        final_scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut final_cands: Vec<Pos> = Vec::new();
        for (_, p) in &final_scored {
            if final_cands.iter().all(|q: &Pos| hamming(q, p, n) >= 2) { final_cands.push(*p); }
            if final_cands.len() >= 12 { break; }
        }
        for (_, p) in &final_scored {
            if final_cands.len() >= 8 { break; }
            if !final_cands.contains(p) { final_cands.push(*p); }
        }
        while final_cands.len() < 5 { final_cands.push(base); }
        let fv: Vec<(Pos, Vec<u32>)> = final_cands.iter().map(|p| (*p, final_seed_pool.clone())).collect();
        run_batch_inner(&shared, limit_ms, threads, fv, limit_ms - cur_ms(), &cur_ms, &mut table, &mut inflight);

        let wall_search_ms = cur_ms();
        let fights_at_deadline = shared.done_total.load(Ordering::Relaxed);
        stop_pool(&shared);
        for h in handles { let _ = h.join(); }

        // Pick top 5 diverse by final verified win rate (combine final_seed_pool results + table)
        let mut chosen: Vec<Pos> = Vec::new();
        let mut verified_scores: Vec<(f64, Pos)> = Vec::new();
        for p in &final_cands {
            if let Some(m) = table.get(p) {
                let vals: Vec<f64> = final_seed_pool.iter().filter_map(|si| m.get(si).map(|x| x.0)).collect();
                if vals.len() >= 4 {
                    let w = vals.iter().sum::<f64>() / vals.len() as f64;
                    verified_scores.push((w, *p));
                } else if let Some((w, _, _)) = avg_on_fn(&table, p, 3) {
                    verified_scores.push((w * 0.95, *p));
                }
            }
        }
        verified_scores.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        for (_, p) in &verified_scores {
            if chosen.iter().all(|q| hamming(q, p, n) >= 2) { chosen.push(*p); if chosen.len() >= 5 { break; } }
        }
        for (_, p) in &verified_scores {
            if chosen.len() >= 5 { break; }
            if !chosen.contains(p) { chosen.push(*p); }
        }
        while chosen.len() < 5 { chosen.push(base); }

        let mut all_to_val: Vec<(String, Pos)> = Vec::new();
        all_to_val.push(("baseline_default".into(), base));
        all_to_val.push(("baseline_mirror_x".into(), mx));
        for (i, p) in chosen.iter().enumerate() { all_to_val.push((format!("top{}", i), *p)); }

        let validation = std::thread::scope(|sv| {
            let (vs, vh) = spawn_pool(sv, threads, &cpu_list, spec, rules, data, rnd, None);
            let wv: Vec<(Pos, Vec<u64>)> = all_to_val.iter().map(|(_, p)| {
                (*p, (0..val_seeds_n as u32).map(|j| 999_999_937u64.wrapping_add((j as u64).wrapping_mul(104729))).collect())
            }).collect();
            let res_v = eval_cands_wave(&vs, &wv, Instant::now() + Duration::from_secs(120), 0);
            stop_pool(&vs);
            for h in vh { let _ = h.join(); }
            let mut entries = serde_json::Map::new();
            for (i, (name, p)) in all_to_val.iter().enumerate() {
                let n_v = res_v[i].3.max(1) as f64;
                let pure_wins = res_v[i].4.iter().filter(|x| x.1 > 0.75).count();
                let draws = res_v[i].4.iter().filter(|x| x.1 > 0.25 && x.1 < 0.75).count();
                entries.insert(name.clone(), serde_json::json!({
                    "win_rate": pure_wins as f64 / n_v, "win_draw_rate": res_v[i].0 / n_v,
                    "wins": pure_wins, "draws": draws, "n": res_v[i].3, "pos": pos_json(p)
                }));
            }
            serde_json::Value::Object(entries)
        });

        let self_wd_top5: Vec<f64> = chosen.iter().map(|p| table.get(p).map_or(0.0, |m| m.values().map(|x| x.0).sum::<f64>() / m.len().max(1) as f64)).collect();
        let out = serde_json::json!({
            "algo": "smart_climb", "budget_sec": budget_sec, "actual_search_wall_ms": wall_search_ms,
            "trial": trial, "rule": rule_name, "threads": threads,
            "search_fights": fights_at_deadline,
            "search_fights_per_s": fights_at_deadline as f64 / (wall_search_ms / 1000.0).max(1e-3),
            "history": hist,
            "search_info": {
                "archive_size": table.len(),
                "search_mean_self_wd_top5": self_wd_top5,
                "pos_diversity_from_default": chosen.iter().map(|p| hamming(p, &base, n)).collect::<Vec<_>>(),
            },
            "validation": validation,
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        let v = &out["validation"];
        eprintln!("CLIMB smart_climb trial={} rule={} budget={}s wall={:.0}ms fights={} archive={} out={}",
            trial, rule_name, budget_sec, wall_search_ms, fights_at_deadline, table.len(), out_path);
        eprintln!("  default_wr={:.3} mirror_wr={:.3} top0={:.3} top1={:.3} top2={:.3} self_top0={:.3}",
            v["baseline_default"]["win_rate"].as_f64().unwrap_or(-1.0),
            v["baseline_mirror_x"]["win_rate"].as_f64().unwrap_or(-1.0),
            v.get("top0").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top1").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            v.get("top2").and_then(|x| x["win_rate"].as_f64()).unwrap_or(-1.0),
            self_wd_top5.get(0).copied().unwrap_or(-1.0));
    });
}

fn unit_order_for(spec: &Spec) -> Vec<usize> {
    let mut v = Vec::new();
    for &c in &spec.carry_idx { if c < spec.n_home && !v.contains(&c) { v.push(c); } }
    // put KSante/other front-line index 0 after carries
    for i in 0..spec.n_home { if !v.contains(&i) { v.push(i); } }
    v
}

fn pump_wave(shared: &Arc<PoolShared>, wanted: &[(Pos, u32)], cap: usize,
             table: &mut HashMap<Pos, HashMap<u32, (f64, f64)>>, inflight: &mut HashSet<(Pos, u32)>) -> usize {
    {
        let mut o = shared.out.lock().unwrap();
        for (tag, seq, wd, _m, adv) in o.drain(..) {
            let p: Pos = tag.to_le_bytes();
            table.entry(p).or_default().insert(seq as u32, (wd, adv));
            inflight.remove(&(p, seq as u32));
        }
    }
    let mut q = shared.queue.lock().unwrap();
    let qlen = q.len();
    let mut keep = VecDeque::new();
    let wset: HashSet<(Pos, u32)> = wanted.iter().copied().collect();
    for it in q.drain(..) {
        let op: Pos = it.tag.to_le_bytes();
        let oi = (op, it.seq as u32);
        if wset.contains(&oi) && keep.len() < cap / 3 {
            keep.push_back(it);
        } else {
            inflight.remove(&oi);
        }
    }
    let _ = qlen;
    *q = keep;
    let mut pushed = 0;
    for &(p, si) in wanted {
        if q.len() >= cap { break; }
        if inflight.contains(&(p, si)) { continue; }
        if table.get(&p).map_or(false, |m| m.contains_key(&si)) { continue; }
        inflight.insert((p, si));
        q.push_back(WorkItem { pos: p, seed: 100_003u64.wrapping_add((si as u64).wrapping_mul(7919)), tag: pack_pos_s(&p), seq: si as u64 });
        pushed += 1;
    }
    drop(q);
    shared.cv.notify_all();
    pushed
}

        fn run_batch_inner(shared: &Arc<PoolShared>, limit_ms: f64, threads: usize, batch: Vec<(Pos, Vec<u32>)>, slice_ms: f64, cur_ms: &dyn Fn() -> f64, table: &mut HashMap<Pos, HashMap<u32, (f64, f64)>>, inflight: &mut HashSet<(Pos, u32)>) {
            let deadline = Instant::now() + Duration::from_millis(slice_ms.max(10.0) as u64);
            let mut wanted: Vec<(Pos, u32)> = Vec::new();
            let mut all_pairs: Vec<(Pos, u32)> = Vec::new();
            for (p, sids) in &batch {
                for &si in sids { all_pairs.push((*p, si)); }
            }
            // Interleave by round so each candidate gets round 0 first, then round 1...
            let max_s = batch.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
            for r in 0..max_s {
                for (p, sids) in &batch {
                    if r < sids.len() { wanted.push((*p, sids[r])); }
                }
            }
            loop {
                let now_ms = cur_ms();
                if now_ms >= limit_ms - 5.0 { break; }
                // pump with enough queue capacity to keep threads fed (~1.2x threads, never huge backlog)
                pump_wave(shared, &wanted, (threads * 2).max(48), table, inflight);
                let mut done_cands = 0;
                for (p, sids) in &batch {
                    if table.get(p).map_or(0, |m| sids.iter().filter(|si| m.contains_key(si)).count()) >= sids.len() { done_cands += 1; }
                }
                if done_cands == batch.len() { break; }
                if Instant::now() >= deadline { break; }
                std::thread::sleep(Duration::from_micros(300));
            }
            // Final immediate drain (non-blocking)
            {
                let mut o = shared.out.lock().unwrap();
                for (tag, seq, wd, _m, adv) in o.drain(..) {
                    let p: Pos = tag.to_le_bytes();
                    table.entry(p).or_default().insert(seq as u32, (wd, adv));
                    inflight.remove(&(p, seq as u32));
                }
            }
        }

fn avg_on_fn(table: &HashMap<Pos, HashMap<u32, (f64, f64)>>, p: &Pos, min_n: usize) -> Option<(f64, f64, usize)> {
    let m = table.get(p)?;
    if m.len() < min_n { return None; }
    let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
    let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
    Some((w, a, m.len()))
}

// ---------------- Async non-blocking event-driven hillclimb (opt_climb) ----------------
// Key principles verified from measurements on this EPYC:
//  1. Warm up each worker thread (Image VM caches, allocator arenas, Name tables) BEFORE the timed window,
//     matching the real "30s planning phase -> final 5s/1s placement" workflow (engine is already resident).
//  2. Pure async work stealing: a worker that finishes a fight immediately pulls the next task from the queue.
//     Zero wave barriers, zero queue-clearing starvation.
//  3. Early stopping ("safe5" = enemy leads by >=5 alive after 6s) cuts hopeless losses at zero win-loss false-kill rate.
//  4. Successive seed-halving on SHARED seed streams: candidates enter with 1-2 seeds; survivors get more seeds.
//     Score of a candidate = mean win_draw on its evaluated seeds, with conservative shrinkage toward 0 for tiny sample counts
//     (so 1/1 lucky win doesn't beat a proven 12/16 placement, while still beating 0/2).

struct AsyncShared {
    queue: Mutex<VecDeque<WorkItem>>, // tag = pos pack, seq = seed_slot_id (index into global seed list)
    cv: Condvar,
    out: Mutex<Vec<(u64, u64, f64, f64, f64)>>, // (pos_pack, seed_id, wd, margin, adv)
    stop: AtomicBool,
    done: AtomicU64,
    seed_base: u64,
    rule: Option<EarlyStopRule>,
}

fn spawn_async_pool<'s>(
    scope: &'s std::thread::Scope<'s, '_>, threads: usize, cpus: &[usize],
    spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, rule: Option<EarlyStopRule>,
) -> Arc<AsyncShared> {
    let shared = Arc::new(AsyncShared {
        queue: Mutex::new(VecDeque::new()),
        cv: Condvar::new(),
        out: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false),
        done: AtomicU64::new(0),
        seed_base: 100_003,
        rule,
    });
    for tid in 0..threads {
        let shared = shared.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let spec = spec.clone(); let cpus_v = cpus.to_vec();
        scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            // Pre-warm this worker's VM cache + Name cache + allocator arena with 2 diverse fights BEFORE timing
            for wp in 0..2u8 {
                let mut p = default_pos(&spec);
                p[1] = (wp * 7) % 28; p[2] = (wp * 7 + 3) % 28;
                let ov = w.overrides_for(&spec, &p);
                let _ = w.one_fight(&ov, 77 + wp as u64 + tid as u64, None);
            }
            loop {
                let item = {
                    let mut q = shared.queue.lock().unwrap();
                    while q.is_empty() {
                        if shared.stop.load(Ordering::Relaxed) { return; }
                        let (g, _) = shared.cv.wait_timeout(q, Duration::from_millis(3)).unwrap();
                        q = g;
                    }
                    if shared.stop.load(Ordering::Relaxed) { return; }
                    q.pop_front().unwrap()
                };
                let ov = w.overrides_for(&spec, &item.pos);
                let fo = w.one_fight(&ov, shared.seed_base.wrapping_add((item.seed as u64).wrapping_mul(7919)), shared.rule);
                {
                    let mut o = shared.out.lock().unwrap();
                    o.push((item.tag, item.seq, fo.wd, fo.margin, fo.adv));
                }
                shared.done.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    shared
}

fn stop_async(shared: &Arc<AsyncShared>) {
    shared.stop.store(true, Ordering::Relaxed);
    shared.cv.notify_all();
}

// ---------------- Adversary scenario / opponent variation model for two-sided game ----------------

/// A single opponent variation: position changes (permutation of away units, or specific carry/tank reposition)
/// plus optional item-swap / star tweaks expressible in the engine via `away` BoardOverride.
#[derive(Clone)]
struct OppScenario {
    away: Vec<Unit>,
    weight: f64,
    label: String,
}

fn build_opponent_variations(spec: &Spec, trial_seed: u64, n_var: usize, mode: &str) -> Vec<OppScenario> {
    // mode:
    //  "train_pos": position variations only (carry mirror/flanks, front tank left/right swap, frontline shift, 2-unit swaps)
    //  "train_pos_item": position + last-second item swap (e.g. GiantSlayer/LastWhisper/Bloodthirster on carry, Morello removal etc.)
    //  "train_hard": adversarial held-out variations for testing generalization
    let mut out: Vec<OppScenario> = Vec::new();
    out.push(OppScenario { away: spec.away_base.clone(), weight: 1.0, label: "opp_default".into() });
    let away = &spec.away_base;
    // Identify away carry (most items or known carry names) and main tank (first unit with tank items)
    let mut carry_i = 1usize; let mut max_items = 0usize;
    for (i, u) in away.iter().enumerate() {
        if u.3.len() > max_items { max_items = u.3.len(); carry_i = i; }
        if u.0.contains("Jhin") || u.0.contains("Jinx") || u.0.contains("Vayne") || u.0.contains("Ahri") { carry_i = i; }
    }
    let mut rng = Rng(555_111 + trial_seed.wrapping_mul(31_337));
    let used_base: HashSet<(i32, i32)> = away.iter().map(|u| u.2).collect();

    // Generate diverse position variations using structured priors:
    //  - mirror_x of all opponent positions
    //  - carry shifted to corner columns (0, 1, 5, 6) and row 0/1, protected by adjacent tank
    //  - front tank shifted to left/right edge to bait our carry or block our assassins
    //  - random 2-unit swaps
    let mirror_away: Vec<Unit> = away.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect();
    out.push(OppScenario { away: mirror_away, weight: 1.0, label: "opp_mirror_x".into() });

    let mut idx = 0usize;
    while out.len() < n_var.max(2) {
        idx += 1;
        let mut ab = away.clone();
        let kind = idx % 5;
        if kind == 0 {
            // move carry to (0,c) safe corner or (1,c)
            let target_c = [0i32, 1, 5, 6][rng.gen(4)];
            let target_r = if rng.f64() < 0.7 { 0 } else { 1 };
            let old = ab[carry_i].2;
            // find who is at (target_r, target_c) and swap
            if let Some(other) = ab.iter().position(|u| u.2 == (target_r, target_c)) {
                ab[other].2 = old;
            }
            ab[carry_i].2 = (target_r, target_c);
        } else if kind == 1 {
            // shift tank 0 to (3,0) or (3,6) bait side
            let tc = if rng.f64() < 0.5 { 0 } else { 6 };
            let old = ab[0].2;
            if let Some(other) = ab.iter().position(|u| u.2 == (3, tc)) {
                ab[other].2 = old;
            }
            ab[0].2 = (3, tc);
        } else if kind == 2 {
            // random swap of two frontline (row>=2) units
            let front: Vec<usize> = (0..away.len()).filter(|&i| away[i].2.0 >= 2).collect();
            if front.len() >= 2 {
                let i = front[rng.gen(front.len())]; let mut j = front[rng.gen(front.len())];
                if i == j { j = front[(front.iter().position(|&x| x == i).unwrap() + 1) % front.len()]; }
                ab[i].2 = away[j].2; ab[j].2 = away[i].2;
            }
        } else if kind == 3 {
            // swap carry with another backline position (row<=1)
            let back: Vec<usize> = (0..away.len()).filter(|&i| away[i].2.0 <= 1).collect();
            if back.len() >= 2 {
                let j = back[rng.gen(back.len())];
                let old = ab[carry_i].2; ab[carry_i].2 = ab[j].2; ab[j].2 = old;
            }
        } else {
            // last-second item change on carry if mode allows items, else front-line 1-cell shift
            if mode.contains("item") {
                let pool = ["DA_GiantSlayer", "DA_LastWhisper", "DA_Bloodthirster", "DA_TitansResolve", "DA_Quicksilver", "DA_Guardbreaker", "DA_ProtectorsVow"];
                let add_it = Name::new(pool[rng.gen(pool.len())]);
                // replace 1st item on carry with a defensive/dps item
                if !ab[carry_i].3.is_empty() { ab[carry_i].3[0] = add_it; } else { ab[carry_i].3.push(add_it); }
            } else {
                let j = rng.gen(away.len());
                let r = away[j].2.0;
                let nc = (away[j].2.1 as i32 + (rng.gen(3) as i32 - 1)).clamp(0, 6);
                if !used_base.contains(&(r, nc)) || ab.iter().all(|u| u.2 != (r, nc)) {
                    if let Some(other) = ab.iter().position(|u| u.2 == (r, nc)) { ab[other].2 = ab[j].2; }
                    ab[j].2 = (r, nc);
                }
            }
        }
        out.push(OppScenario { away: ab, weight: 1.0, label: format!("opp_var_{idx}") });
    }
    out
}

struct GameWorker {
    w: Worker,
    spec: Spec,
}

/// Evaluate candidate position on (opp_var_idx, seed) task.
/// To keep it simple and fast in async pool: each task is (our_pos, opp_var_idx, seed_id).
/// We generalize AsyncShared's worker closure by encoding opp_var_idx into `seq` high bits:
///   seq field = (opp_idx as u64) * 1_000_000 + (seed_id as u64)
/// And worker looks up opponent unit list from a prebuilt Vec<Vec<Unit>> stored in AsyncShared.

struct AsyncGameShared {
    ready: std::sync::atomic::AtomicUsize,
    queue: Mutex<VecDeque<WorkItem>>, // tag=our_pos_pack, seq=opp_idx*1e6 + seed_id
    cv: Condvar,
    out: Mutex<Vec<(u64, u64, f64, f64, f64)>>, // (our_pos_pack, seq, wd, margin, adv)
    stop: AtomicBool,
    done: AtomicU64,
    seed_base: u64,
    rule: Option<EarlyStopRule>,
    opp_boards: Vec<Vec<Unit>>, // away units for each opponent scenario
    n_opp: usize,
}

fn spawn_game_pool<'s>(
    scope: &'s std::thread::Scope<'s, '_>, threads: usize, cpus: &[usize],
    spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round,
    rule: Option<EarlyStopRule>, opp_boards: Vec<Vec<Unit>>,
) -> Arc<AsyncGameShared> {
    let n_opp = opp_boards.len();
    let shared = Arc::new(AsyncGameShared {
        ready: std::sync::atomic::AtomicUsize::new(0),
        queue: Mutex::new(VecDeque::new()), cv: Condvar::new(), out: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false), done: AtomicU64::new(0), seed_base: 100_003, rule,
        opp_boards, n_opp,
    });
    for tid in 0..threads {
        let shared = shared.clone();
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let spec = spec.clone(); let cpus_v = cpus.to_vec();
        scope.spawn(move || {
            set_affinity(&cpus_v, tid);
            let mut w = Worker::new(&rules, &data, &rnd);
            {
                let mut p = default_pos(&spec); p[1] = 13; p[2] = 22;
                let ov = w.overrides_for(&spec, &p);
                let _ = w.one_fight(&ov, 77 + tid as u64, shared.rule);
            }
            shared.ready.fetch_add(1, Ordering::SeqCst);
            loop {
                let item = {
                    let mut q = shared.queue.lock().unwrap();
                    while q.is_empty() {
                        if shared.stop.load(Ordering::Relaxed) { return; }
                        let (g, _) = shared.cv.wait_timeout(q, Duration::from_millis(3)).unwrap();
                        q = g;
                    }
                    if shared.stop.load(Ordering::Relaxed) { return; }
                    q.pop_front().unwrap()
                };
                let oi = (item.seq / 1_000_000) as usize % shared.opp_boards.len();
                let si = item.seq % 1_000_000;
                let mut ov = w.overrides_for(&spec, &item.pos);
                if let Some(ao) = ov.get_mut(&1) { ao.units = shared.opp_boards[oi].clone(); }
                let fo = w.one_fight(&ov, shared.seed_base.wrapping_add((si as u64).wrapping_mul(7919)), shared.rule);
                {
                    let mut o = shared.out.lock().unwrap();
                    o.push((item.tag, item.seq, fo.wd, fo.margin, fo.adv));
                }
                shared.done.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    shared
}

fn stop_game(shared: &Arc<AsyncGameShared>) {
    shared.stop.store(true, Ordering::Relaxed);
    shared.cv.notify_all();
}

fn run_opt_climb(spec: &Spec, rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round, args: &[String]) {
    // opt_climb <budget_sec> <threads> <trial> <rule> <cpus> <val_seeds> <out.json> <opp_mode> <game_agg>
    // opp_mode: "fixed" (single fixed opponent board, single-sided) | "pos" (position variations) | "pos_item" (pos + items)
    // game_agg: weighting scheme for opponent scenarios: "mean" | "softmin" | "minmix"
    let budget_sec: f64 = args[1].parse().unwrap();
    let threads: usize = args[2].parse().unwrap();
    let trial: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let rule_name = args.get(4).map(|s| s.as_str()).unwrap_or("safe5");
    let cpu_list = args.get(5).map(|s| parse_cpus(s)).unwrap_or_else(|| (0..threads).collect());
    let val_seeds_n: usize = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(200);
    let out_path = args.get(7).cloned().unwrap_or_else(|| format!("/tmp/opt_{}_{}.json", budget_sec, trial));
    let opp_mode = args.get(8).map(|s| s.as_str()).unwrap_or("fixed");
    let game_agg = args.get(9).map(|s| s.as_str()).unwrap_or("mean");
    let rule = rule_from_name(rule_name);

    // Build opponent scenario boards for SEARCH. For opp_mode != fixed we optimize over a SMALL diverse ensemble
    // (K=4 or 6 opponent boards) so that 1s budget still sees enough battles per opponent board.
    let is_game = opp_mode != "fixed" && opp_mode != "none";
    let n_search_opp: usize = if !is_game { 1 } else { 4 };
    let mut search_opps: Vec<OppScenario> = build_opponent_variations(spec, 100 + trial, n_search_opp.max(1), opp_mode);
    // select diverse subset: default, mirror_x, carry-corner move, tank-bait move
    if is_game && search_opps.len() > n_search_opp {
        search_opps.truncate(n_search_opp);
    }
    let search_opp_boards: Vec<Vec<Unit>> = search_opps.iter().map(|o| o.away.clone()).collect();
    let n_opp_s = search_opp_boards.len();

    // Held-out opponent variations for validation (NEVER seen in search's opp set):
    // For fixed mode, also generate held-out position variations to measure overfitting of single-sided hillclimb!
    let gen_take: usize = std::env::var("GEN_N_VARS").ok().and_then(|x| x.parse().ok()).unwrap_or(12);
    let mut heldout_opps: Vec<OppScenario> = build_opponent_variations(spec, 987654321, 24, if opp_mode.contains("item") { "pos_item" } else { "pos" });
    // Filter out any held-out board identical to a training opponent board
    heldout_opps.retain(|h| !search_opp_boards.iter().any(|sb| boards_equal_pos(sb, &h.away)));

    std::thread::scope(|s| {
        let (shared, handles): (Arc<AsyncGameShared>, Vec<std::thread::ScopedJoinHandle<()>>) = {
            let sh = spawn_game_pool(s, threads, &cpu_list, spec, rules, data, rnd, rule, search_opp_boards.clone());
            // Note: spawn_game_pool spawns threads into scope s; handles are managed by scope, collect stop later.
            // For uniform handling we don't join here (scope auto-joins at end of closure).
            (sh, Vec::new())
        };
        let _ = handles;
        // Wait for all worker threads to finish their 2 warmup fights (~0.7s, before timing starts!)
        // Workers push nothing during warmup (they don't write to `out`), so we sleep until ready: poll a counter?
        while shared.ready.load(Ordering::SeqCst) < threads {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30));

        let t0 = Instant::now();
        let limit_ms = budget_sec * 1000.0;
        let cur_ms = || t0.elapsed().as_secs_f64() * 1000.0;
        let n = spec.n_home;

        let mut rng = Rng(246_810 + trial.wrapping_mul(99_931));

        // unit order: carries first, then unit 0 (tank), then rest
        let mut unit_order: Vec<usize> = Vec::new();
        for &c in &spec.carry_idx { if c < n && !unit_order.contains(&c) { unit_order.push(c); } }
        for i in 0..n { if !unit_order.contains(&i) { unit_order.push(i); } }

        // Evaluation results:
        //  single-sided mode: pos -> map(seed_id -> (wd, adv))
        //  game mode: pos -> map((opp_idx, seed_id) -> (wd, adv)) stored as key opp_idx*1e6+seed_id
        let mut table: HashMap<Pos, HashMap<u64, (f64, f64)>> = HashMap::new();
        let mut queued_keys: HashSet<(Pos, u64)> = HashSet::new(); // currently queued or running (never re-pushed until popped)
        // Actually simplest: track `pushed` keys in table? No, we push each (pos, opp, seed) ONCE per unique key using a `seen_tasks` set.
        // Since worker never drops a task once pulled from queue, and we never clear the queue destructively except stale items at budget end, a simple `dispatched: HashSet` is exact!
        let mut dispatched: HashSet<(Pos, u64)> = HashSet::new();

        let drain = |shared: &Arc<AsyncGameShared>, table: &mut HashMap<Pos, HashMap<u64, (f64, f64)>>| {
            let mut o = shared.out.lock().unwrap();
            for (tag, seq, wd, _m, adv) in o.drain(..) {
                let p: Pos = tag.to_le_bytes();
                table.entry(p).or_default().insert(seq, (wd, adv));
            }
        };

        // Compute fitness of a candidate from evaluated results:
        // Returns (fitness_score, primary_mean_wr, n_samples)
        // For single-sided: over seeds, conservative shrinkage by sqrt(n).
        // For game: group by opponent scenario; compute per-opponent win-rate on completed seeds; aggregate with mean/softmin.
        let fitness_of = |m: &HashMap<u64, (f64, f64)>, min_seeds_per_opp: usize| -> Option<(f64, f64, usize)> {
            if !is_game {
                if m.len() < min_seeds_per_opp { return None; }
                let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
                let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
                // shrinkage: tiny n penalized slightly (in 1s budget, n=2 candidates need shrinkage vs n=8)
                let shrink = (m.len() as f64 / (m.len() as f64 + 3.0)).sqrt();
                let val = w * (0.5 + 0.5 * shrink) + 0.045 * a;
                Some((val, w, m.len()))
            } else {
                let mut per_o: Vec<(f64, usize)> = Vec::new();
                for oi in 0..n_opp_s {
                    let mut w = 0.0; let mut cnt = 0usize;
                    for sid in 0..64u64 {
                        let k = (oi as u64) * 1_000_000 + sid;
                        if let Some(&(wd, _)) = m.get(&k) { w += wd; cnt += 1; }
                    }
                    if cnt >= min_seeds_per_opp { per_o.push((w / cnt as f64, cnt)); }
                }
                if per_o.is_empty() { return None; }
                let mean_v: f64 = per_o.iter().map(|x| x.0).sum::<f64>() / per_o.len() as f64;
                let min_v = per_o.iter().map(|x| x.0).fold(1.0f64, f64::min);
                // softmin approx: harmonic-like blend of mean and min so candidate must win on most variations, not just 1
                let agg = match game_agg {
                    "mean" => mean_v,
                    "minmix" => 0.6 * mean_v + 0.4 * min_v,
                    _ => 0.5 * mean_v + 0.5 * min_v, // softmin default
                };
                let total_n: usize = per_o.iter().map(|x| x.1).sum();
                Some((agg, mean_v, total_n))
            }
        };

        let mut hist: Vec<serde_json::Value> = Vec::new();
        let mut last_hist_ms = -1000.0f64;

        // Chains: 8 parallel search chains (each an independent anchor trajectory)
        let n_chains = if threads >= 32 { 8 } else { 4 };
        let mut chain_pos: Vec<Pos> = (0..n_chains).map(|c| match c {
            0 => default_pos(spec),
            1 => mirror_x(&default_pos(spec), n),
            _ => {
                let mut rr = Rng(919 + c as u64 * 131 + trial * 7777);
                if c >= n_chains - 2 { prior_pos(&mut rr, spec) } else {
                    let mut p = if c % 2 == 0 { default_pos(spec) } else { mirror_x(&default_pos(spec), n) };
                    for _ in 0..(1 + c % 3) { let i = rng.gen(n); p[i] = rng.gen(28) as u8; }
                    unique_pos(&p, n)
                }
            }
        }).collect();

        // Candidate neighborhood currently being sampled for each chain + its reference seed window
        let mut chain_neigh: Vec<Vec<Pos>> = vec![Vec::new(); n_chains];
        let mut chain_u_cursor = vec![0usize; n_chains];
        let mut chain_window_base: Vec<u64> = vec![0; n_chains];
        let mut seed_alloc: u64 = 0;
        let alloc_seed = |sa: &mut u64| -> u64 { let x = *sa; *sa += 1; x };

        let seed_list_for = |base: u64, k: usize| -> Vec<u64> { (0..k as u64).map(|j| base + j).collect() };

        // Build initial neighborhood for each chain: anchor + targeted unit positions (24 cells for carry 1, plus 16 prior random neighbors)
        let make_neigh = |anchor: &Pos, u: usize, breadth: usize| -> Vec<Pos> {
            let mut v = Vec::new();
            let mut seen = HashSet::new();
            v.push(*anchor); seen.insert(*anchor);
            let mx = mirror_x(anchor, n);
            if seen.insert(mx) { v.push(mx); }
            // all 28 cells for unit u (or subset of size breadth)
            let limit = breadth.min(28);
            for idx in 0..limit {
                let cell = (idx * 28 / limit.max(1)) as u8; // spread across board
                let cell = if limit >= 28 { idx as u8 } else { (idx % 7) as u8 + ((idx / 7) % 4) as u8 * 7 };
                let _ = cell;
                let c2 = (idx as u8) % 28;
                let mut p = *anchor; p[u] = if limit >= 28 { idx as u8 } else { c2 };
                if seen.insert(p) { v.push(p); }
            }
            // also add 2-swap perturbations (carry swap with tank/frontline) to jump basins
            for &c1 in &spec.carry_idx {
                for j in 0..n {
                    if j == c1 { continue; }
                    let mut p = *anchor; p.swap(c1, j);
                    if seen.insert(p) { v.push(p); }
                }
            }
            v
        };

        for c in 0..n_chains {
            let u = unit_order[chain_u_cursor[c] % unit_order.len()];
            chain_u_cursor[c] += 1;
            // In very short budget, smaller neighborhood (30-40 candidates per chain) gives faster complete coverage
            let b = if budget_sec <= 1.2 { 14 } else { 28 };
            chain_neigh[c] = make_neigh(&chain_pos[c], u, b);
            chain_window_base[c] = alloc_seed(&mut seed_alloc);
        }

        // Initial dispatch: each chain's neighborhood on 2 seeds (interleaved so all chains get their round-0 seeds first!)
        let s_per_cand_1 = if budget_sec <= 1.2 { 2usize } else { 3 };
        for c in 0..n_chains {
            let sids = seed_list_for(chain_window_base[c], s_per_cand_1);
            for &si in &sids {
                for &p in &chain_neigh[c] {
                    let ocount = if is_game { n_opp_s } else { 1 };
                    for oi in 0..ocount {
                        let key = (oi as u64) * 1_000_000 + si;
                        if dispatched.insert((p, key)) {
                            shared.queue.lock().unwrap().push_back(WorkItem {
                                pos: p, tag: pack_pos(&p), seed: si, seq: key
                            });
                        }
                    }
                }
            }
        }
        shared.cv.notify_all();

        let mut last_decision_ms = 0.0;
        let mut generation = 0usize;

        while cur_ms() < limit_ms {
            drain(&shared, &mut table);

            // Periodically log history
            let t_now = cur_ms();
            if t_now - last_hist_ms >= 150.0 {
                let mut best_f = -1.0; let mut best_p = None;
                let min_n = if is_game { 2 * n_opp_s } else { 3 };
                for (p, m) in table.iter() {
                    if let Some((f, _, _)) = fitness_of(m, if is_game { 1 } else { 2 }) {
                        if m.len() >= min_n.min(8) && f > best_f { best_f = f; best_p = Some(*p); }
                    }
                }
                if let Some(p) = best_p {
                    let wd_show = table.get(&p).map_or(0.0, |m| m.values().map(|x| x.0).sum::<f64>() / m.len() as f64);
                    hist.push(serde_json::json!({
                        "t_ms": t_now, "fights": shared.done.load(Ordering::Relaxed),
                        "best_wd": wd_show, "best_fitness": best_f, "best_pos": pos_json(&p),
                        "n_cands": table.len(), "gen": generation,
                    }));
                }
                last_hist_ms = t_now;
            }

            // Advance chains whose current neighborhood has mostly resolved >= target seed count
            if t_now - last_decision_ms >= 35.0 && t_now < limit_ms - 25.0 {
                last_decision_ms = t_now;
                let mut pending_per_chain: Vec<Vec<(Pos, u64)>> = vec![Vec::new(); n_chains];
                for c in 0..n_chains {
                    let wbase = chain_window_base[c];
                    let sids: Vec<u64> = (0..s_per_cand_1 as u64).map(|j| wbase + j).collect();
                    // Score each candidate in chain_neigh on the subset of sids it shares with chain_pos[c]
                    let am = table.get(&chain_pos[c]);
                    let mut best_p = chain_pos[c];
                    let mut best_f = -1e9;
                    let mut resolved_cnt = 0usize;
                    for &p in &chain_neigh[c] {
                        let pm = match table.get(&p) { Some(m) => m, None => continue };
                        // find common seed ids among sids present in both p and chain_pos[c]
                        let mut common_keys: Vec<u64> = Vec::new();
                        if is_game {
                            for oi in 0..n_opp_s {
                                for &si in &sids {
                                    let k = (oi as u64) * 1_000_000 + si;
                                    if pm.contains_key(&k) && am.map_or(false, |a| a.contains_key(&k)) { common_keys.push(k); }
                                }
                            }
                        } else {
                            for &si in &sids {
                                if pm.contains_key(&si) && am.map_or(false, |a| a.contains_key(&si)) { common_keys.push(si); }
                            }
                        }
                        let min_req = if is_game { n_opp_s } else { 2 };
                        if common_keys.len() >= min_req { resolved_cnt += 1; }
                        if let Some((pf, _, _)) = fitness_of_subset(pm, &common_keys, is_game, n_opp_s, game_agg) {
                            // compare on exact common_keys with anchor (if anchor available)
                            if let Some(am) = am {
                                if let Some((af, _, _)) = fitness_of_subset(am, &common_keys, is_game, n_opp_s, game_agg) {
                                    // Slight margin tiebreak for new candidate if strictly better
                                    if pf > af + 0.005 { best_p = p; best_f = pf; }
                                }
                            } else {
                                if pf > best_f { best_f = pf; best_p = p; }
                            }
                        }
                    }
                    // Add candidate to global elites check: compare with global top from table (with >=4 seeds)
                    let frac_done = resolved_cnt as f32 / chain_neigh[c].len().max(1) as f32;
                    let step_time_ok = t_now - chain_neigh_start_ms(c) >= (if budget_sec <= 1.2 { 220.0 } else { 320.0 });
                    if frac_done >= 0.75 || (frac_done >= 0.35 && step_time_ok) || t_now - last_decision_ms > 400.0 {
                        // Chain advances!
                        if best_p == chain_pos[c] { chain_stall_inc(c); } else { chain_stall_set(c, 0); }
                        chain_pos[c] = best_p;

                        // Mix elite guidance: 30% chance take global best anchor (with >=5 seeds) if stronger
                        if generation % 2 == 1 {
                            let mut best_glob: Option<(f64, Pos)> = None;
                            for (p, m) in table.iter() {
                                let min_req = if is_game { n_opp_s * 2 } else { 4 };
                                if m.len() < min_req { continue; }
                                if let Some((f, _, _)) = fitness_of(m, if is_game { 1 } else { 2 }) {
                                    if best_glob.map_or(true, |b| f > b.0) { best_glob = Some((f, *p)); }
                                }
                            }
                            if let Some((gf, gp)) = best_glob {
                                if gp != chain_pos[c] && rng.f64() < 0.35 {
                                    chain_pos[c] = mutate(&mut rng, &gp, n, &spec.carry_idx);
                                }
                            }
                        }
                        if chain_stall_get(c) >= 3 {
                            // restart chain: perturb top global elite or fresh prior
                            if let Some((_, gp)) = top_global_elite(&table, n_opp_s, is_game) {
                                chain_pos[c] = if rng.f64() < 0.5 { mutate(&mut rng, &gp, n, &spec.carry_idx) } else { prior_pos(&mut rng, spec) };
                            } else {
                                chain_pos[c] = prior_pos(&mut rng, spec);
                            }
                            chain_stall_set(c, 0);
                        }

                        let u = unit_order[chain_u_cursor[c] % unit_order.len()];
                        chain_u_cursor[c] += 1;
                        let b = if budget_sec <= 1.2 { 16 } else { 28 };
                        chain_neigh[c] = make_neigh(&chain_pos[c], u, b);
                        chain_window_base[c] = alloc_seed(&mut seed_alloc);
                        generation += 1;
                        set_chain_neigh_start(c, t_now);

                        // Push this chain's new neighborhood tasks at the FRONT of queue? Push to back is fine if queue is shallow.
                        let sids = seed_list_for(chain_window_base[c], s_per_cand_1);
                        let ocount = if is_game { n_opp_s } else { 1 };
                        for &p in &chain_neigh[c] {
                            for &si in &sids {
                                for oi in 0..ocount {
                                    let key = (oi as u64) * 1_000_000 + si;
                                    if dispatched.insert((p, key)) { pending_per_chain[c].push((p, key)); }
                                }
                            }
                        }
                    }
                }

                // Background refinement queue: give promising candidates MORE seeds to separate winners from lucky ones!
                // Fill up to ~threads*0.5 extra tasks from:
                //   - top candidates by current fitness (with small seed count < 8) on fresh seeds
                //   - diverse prior exploration (~10%)
                let mut extras: Vec<(Pos, u64)> = Vec::new();
                let extra_budget = (threads / 2).max(16);
                let mut elites: Vec<(f64, Pos)> = Vec::new();
                for (p, m) in table.iter() {
                    if m.len() >= 2 {
                        if let Some((f, _, _)) = fitness_of(m, 1) { elites.push((f, *p)); }
                    }
                }
                elites.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
                for i in 0..extra_budget {
                    if elites.is_empty() { break; }
                    let p = if i % 5 == 4 { prior_pos(&mut rng, spec) } else { elites[i % elites.len().min(12)].1 };
                    let si = alloc_seed(&mut seed_alloc) + 5000; // use distinct high seed ids (also valid seeds via seed_for)
                    let key = si;
                    if dispatched.insert((p, key)) { extras.push((p, key)); }
                }

                // Assemble new tasks: priority = new chain neighborhoods (interleaved across chains), then extras
                let mut new_items: Vec<WorkItem> = Vec::new();
                let max_chain_len = pending_per_chain.iter().map(|v| v.len()).max().unwrap_or(0);
                for i in 0..max_chain_len {
                    for c in 0..n_chains {
                        if i < pending_per_chain[c].len() {
                            let (p, key) = pending_per_chain[c][i];
                            new_items.push(WorkItem { pos: p, tag: pack_pos(&p), seed: key % 1_000_000, seq: key });
                        }
                    }
                }
                for (p, key) in extras {
                    new_items.push(WorkItem { pos: p, tag: pack_pos(&p), seed: key % 1_000_000, seq: key });
                }
                // Enqueue without clearing (pure FIFO work-stealing); to prevent unbounded queue growth, cap at threads*8
                {
                    let mut q = shared.queue.lock().unwrap();
                    for it in new_items {
                        if q.len() >= threads * 10 { break; }
                        q.push_back(it);
                    }
                }
                shared.cv.notify_all();
            }

            std::thread::sleep(Duration::from_millis(4));
        }

        // Budget reached! Drain only already-completed results from memory; stop workers immediately after current fight.
        drain(&shared, &mut table);
        let wall_ms = cur_ms();
        let fights_done = shared.done.load(Ordering::Relaxed);
        // Do NOT join here — leftover in-flight fights continue while we select candidates, then we stop pool
        stop_game(&shared);

        // Final candidate selection: rank all candidates by fitness with stronger minimum sample confidence
        let mut scored: Vec<(f64, f64, Pos)> = Vec::new();
        for (p, m) in table.iter() {
            let min_req = if is_game { n_opp_s * 2 } else { 3 };
            if let Some((f, mw, _)) = fitness_of(m, if is_game { 1 } else { 2 }) {
                let n_seeds_actual = if is_game { m.len() / n_opp_s } else { m.len() };
                if n_seeds_actual >= 2 || budget_sec <= 1.2 && m.len() >= 1 {
                    // small penalty for tiny n to prefer robust candidates at final selection
                    let penalty = if n_seeds_actual < min_req { 0.05 } else { 0.0 };
                    scored.push((f - penalty, mw, *p));
                }
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut chosen: Vec<Pos> = Vec::new();
        for (_, _, p) in &scored {
            if chosen.iter().all(|q: &Pos| hamming(q, p, n) >= 1) { chosen.push(*p); if chosen.len() >= 8 { break; } }
        }
        for (_, _, p) in &scored {
            if chosen.len() >= 8 { break; }
            if !chosen.contains(p) { chosen.push(*p); }
        }
        while chosen.len() < 8 { chosen.push(default_pos(spec)); }

        // Independent validation on FRESH seeds (seed base 999_999_937, never used in search):
        // (1) Fixed opponent board (the original target) with 200 fresh seeds on top-5 + baselines
        // (2) Generalization test on HELD-OUT opponent variations (never in training set) with 100 seeds per variation
        // Use plain spawn_pool (non-game) for fixed-board validation, and game_pool with None rule for generalization.
        let top5: Vec<Pos> = chosen.iter().take(5).cloned().collect();
        let mut fixed_val: Vec<(String, Pos)> = vec![("baseline_default".into(), default_pos(spec)), ("baseline_mirror_x".into(), mirror_x(&default_pos(spec), n))];
        for (i, p) in top5.iter().enumerate() { fixed_val.push((format!("top{i}"), *p)); }

        let skip_val = std::env::var("SKIP_VAL").map_or(false, |v| v == "1");
        let validation: serde_json::Value = if skip_val {
            serde_json::Value::Null
        } else {
        std::thread::scope(|sv| {
            // Fixed board validation (200 seeds each)
            let (vs, vh) = spawn_pool(sv, threads, &cpu_list, spec, rules, data, rnd, None);
            let wv: Vec<(Pos, Vec<u64>)> = fixed_val.iter().map(|(_, p)| {
                (*p, (0..val_seeds_n as u32).map(|j| 999_999_937u64.wrapping_add((j as u64).wrapping_mul(104729))).collect())
            }).collect();
            let rv = eval_cands_wave(&vs, &wv, Instant::now() + Duration::from_secs(120), 0);
            stop_pool(&vs);
            for h in vh { let _ = h.join(); }
            let mut entries = serde_json::Map::new();
            for (i, (name, p)) in fixed_val.iter().enumerate() {
                let nv = rv[i].3.max(1) as f64;
                let pw = rv[i].4.iter().filter(|x| x.1 > 0.75).count();
                let dr = rv[i].4.iter().filter(|x| x.1 > 0.25 && x.1 < 0.75).count();
                entries.insert(name.clone(), serde_json::json!({
                    "win_rate": pw as f64 / nv, "win_draw_rate": rv[i].0 / nv, "wins": pw, "draws": dr, "n": rv[i].3, "pos": pos_json(p)
                }));
            }

            // Held-out opponent generalization validation:
            // Evaluate up to 16 held-out variations (distinct from search opps) x 100 fresh seeds on:
            //   - baseline default, baseline mirror, top0, top1, top2
            // Time is plenty after search (each ~200s? 16 vars * 5 pos * 100 seeds = 8000 fights -> at 165 fights/s ~48s).
            let gen_vars: Vec<OppScenario> = heldout_opps.into_iter().take(gen_take).collect();
            let gv_boards: Vec<Vec<Unit>> = gen_vars.iter().map(|o| o.away.clone()).collect();
            let gen_positions: Vec<(String, Pos)> = vec![
                ("default".into(), default_pos(spec)),
                ("mirror".into(), mirror_x(&default_pos(spec), n)),
                ("top0".into(), top5[0]),
                ("top1".into(), top5[1]),
                ("top2".into(), top5[2]),
            ];
            let gen_seeds_per: u32 = std::env::var("GEN_SEEDS_PER").ok().and_then(|x| x.parse().ok()).unwrap_or(100);
            let gs = spawn_game_pool(sv, threads, &cpu_list, spec, rules, data, rnd, None, gv_boards.clone());
            // push all (pos_idx, opp_idx, seed) into gs
            {
                let mut q = gs.queue.lock().unwrap();
                for (pi, (_, p)) in gen_positions.iter().enumerate() {
                    for oi in 0..gv_boards.len() {
                        for sid in 0..gen_seeds_per {
                            let key = (oi as u64) * 1_000_000 + sid as u64 + (pi as u64) * 100_000_000;
                            q.push_back(WorkItem { pos: *p, tag: key, seed: sid as u64, seq: (oi as u64) * 1_000_000 + sid as u64 });
                        }
                    }
                }
                gs.cv.notify_all();
            }
            // Wait until gs.done reaches target (or timeout 120s)
            let target_n = (gen_positions.len() * gv_boards.len() * (gen_seeds_per as usize)) as u64;
            let t_gs = Instant::now();
            while gs.done.load(Ordering::Relaxed) < target_n && t_gs.elapsed().as_secs() < 180 {
                std::thread::sleep(Duration::from_millis(100));
            }
            stop_game(&gs);
            let mut agg_wr = vec![0.0f64; gen_positions.len()];
            let mut cnt_wr = vec![0usize; gen_positions.len()];
            let mut per_var_top0 = Vec::new();
            {
                let mut o = gs.out.lock().unwrap();
                // Aggregate per (pos_idx, opp_idx)
                let mut cell_w: HashMap<(usize, usize), f64> = HashMap::new();
                let mut cell_n: HashMap<(usize, usize), usize> = HashMap::new();
                for (tag, _seq, wd, _m, _a) in o.drain(..) {
                    let pi = (tag / 100_000_000) as usize;
                    let k2 = (tag % 100_000_000) / 1_000_000;
                    let oi = (k2 as usize) % gv_boards.len();
                    *cell_w.entry((pi, oi)).or_insert(0.0) += wd;
                    *cell_n.entry((pi, oi)).or_insert(0) += 1;
                }
                for pi in 0..gen_positions.len() {
                    for oi in 0..gv_boards.len() {
                        if let Some(&cn) = cell_n.get(&(pi, oi)) {
                            if cn > 0 {
                                agg_wr[pi] += cell_w[&(pi, oi)] / cn as f64;
                                cnt_wr[pi] += 1;
                                if pi == 2 { per_var_top0.push((cell_w[&(pi, oi)] / cn as f64, oi)); }
                            }
                        }
                    }
                }
            }
            let gen_mean: Vec<f64> = agg_wr.iter().zip(&cnt_wr).map(|(s, c)| if *c > 0 { s / *c as f64 } else { 0.0 }).collect();
            entries.insert("generalization".into(), serde_json::json!({
                "n_heldout_variations": cnt_wr[2],
                "seeds_per_variation": gen_seeds_per,
                "default_mean_wr": gen_mean[0],
                "mirror_mean_wr": gen_mean[1],
                "top0_mean_wr": gen_mean[2],
                "top1_mean_wr": gen_mean[3],
                "top2_mean_wr": gen_mean[4],
                "top0_min_wr": per_var_top0.iter().map(|x| x.0).fold(1.0, f64::min),
            }));
            serde_json::Value::Object(entries)
        })
        };

        let out = serde_json::json!({
            "algo": if is_game { "game_opt_climb" } else { "opt_climb" },
            "opp_mode": opp_mode, "game_agg": game_agg,
            "budget_sec": budget_sec, "actual_search_wall_ms": wall_ms,
            "trial": trial, "rule": rule_name, "threads": threads,
            "search_fights": fights_done,
            "search_fights_per_s": fights_done as f64 / (wall_ms / 1000.0).max(1e-3),
            "history": hist,
            "search_info": { "archive_size": table.len() },
            "best_pos_list": chosen.iter().map(pos_json).collect::<Vec<_>>(),
            "validation": validation,
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
        if !skip_val {
        let v = &out["validation"];
        let g = &v["generalization"];
        eprintln!("OPT {} opp={} agg={} rule={} budget={}s wall={:.0}ms fights={} ({:.0}/s) arch={}",
            out["algo"].as_str().unwrap_or(""), opp_mode, game_agg, rule_name, budget_sec, wall_ms, fights_done, out["search_fights_per_s"].as_f64().unwrap_or(0.0), table.len());
        eprintln!("  fixed target: default={:.2} top0={:.2} top1={:.2} top2={:.2} | held-out opp vars (n={}): default={:.2} top0={:.2} top1={:.2}",
            v["baseline_default"]["win_rate"].as_f64().unwrap_or(0.0),
            v["top0"]["win_rate"].as_f64().unwrap_or(0.0),
            v["top1"]["win_rate"].as_f64().unwrap_or(0.0),
            v["top2"]["win_rate"].as_f64().unwrap_or(0.0),
            g["n_heldout_variations"].as_u64().unwrap_or(0),
            g["default_mean_wr"].as_f64().unwrap_or(0.0),
            g["top0_mean_wr"].as_f64().unwrap_or(0.0),
            g["top1_mean_wr"].as_f64().unwrap_or(0.0));
        }
    });
}

fn boards_equal_pos(a: &[Unit], b: &[Unit]) -> bool {
    if a.len() != b.len() { return false; }
    a.iter().zip(b.iter()).all(|(x, y)| x.0 == y.0 && x.1 == y.1 && x.2 == y.2 && x.3 == y.3)
}

fn fitness_of_subset(m: &HashMap<u64, (f64, f64)>, common: &[u64], is_game: bool, n_opp: usize, agg: &str) -> Option<(f64, f64, usize)> {
    if common.is_empty() { return None; }
    if !is_game {
        let w = common.iter().filter_map(|k| m.get(k)).map(|x| x.0).sum::<f64>() / common.len() as f64;
        let a = common.iter().filter_map(|k| m.get(k)).map(|x| x.1).sum::<f64>() / common.len() as f64;
        Some((w + 0.03 * a, w, common.len()))
    } else {
        let mut po = vec![(0.0f64, 0usize); n_opp];
        for &k in common {
            let oi = (k / 1_000_000) as usize % n_opp;
            if let Some(&val) = m.get(&k) { po[oi].0 += val.0; po[oi].1 += 1; }
        }
        let mut vals = Vec::new();
        for (w, c) in po { if c > 0 { vals.push(w / c as f64); } }
        if vals.is_empty() { return None; }
        let mean = vals.iter().sum::<f64>() / vals.len() as f64;
        let min_v = vals.iter().cloned().fold(1.0f64, f64::min);
        let f = match agg { "mean" => mean, "minmix" => 0.6*mean + 0.4*min_v, _ => 0.5*mean + 0.5*min_v };
        Some((f, mean, vals.len()))
    }
}

fn top_global_elite(table: &HashMap<Pos, HashMap<u64, (f64, f64)>>, n_opp: usize, is_game: bool) -> Option<(f64, Pos)> {
    let mut best: Option<(f64, Pos)> = None;
    for (p, m) in table.iter() {
        let min_req = if is_game { n_opp * 2 } else { 4 };
        if m.len() < min_req { continue; }
        let w = m.values().map(|x| x.0).sum::<f64>() / m.len() as f64;
        let a = m.values().map(|x| x.1).sum::<f64>() / m.len() as f64;
        let f = w + 0.01 * a;
        if best.map_or(true, |b| f > b.0) { best = Some((f, *p)); }
    }
    best
}

thread_local! {
    static CHAIN_STALL: std::cell::RefCell<HashMap<usize, u32>> = std::cell::RefCell::new(HashMap::new());
    static CHAIN_NTIME: std::cell::RefCell<HashMap<usize, f64>> = std::cell::RefCell::new(HashMap::new());
}
fn chain_stall_inc(c: usize) { CHAIN_STALL.with(|m| { let mut m = m.borrow_mut(); *m.entry(c).or_insert(0) += 1; }); }
fn chain_stall_set(c: usize, v: u32) { CHAIN_STALL.with(|m| { m.borrow_mut().insert(c, v); }); }
fn chain_stall_get(c: usize) -> u32 { CHAIN_STALL.with(|m| m.borrow().get(&c).copied().unwrap_or(0)) }
fn chain_neigh_start_ms(c: usize) -> f64 { CHAIN_NTIME.with(|m| m.borrow().get(&c).copied().unwrap_or(0.0)) }
fn set_chain_neigh_start(c: usize, t: f64) { CHAIN_NTIME.with(|m| { m.borrow_mut().insert(c, t); }); }
