//! Benchmark, profiler, and JSONL batch server for fast_battle experiments.
//! Modes:
//!   bench   <spec.json> <n_fights_per_thread> <threads> <mode:full|cut:8|rule:safe4> [cpus_csv] [seed_base]
//!   profile <spec.json> <n_fights> [cpus_csv]
//!   serve   <input.jsonl> <output.jsonl> <threads> [cpus_csv]
//!           job: {"id":..., "home":[[data,star,row,col,[items]]..], "away":[...], "home_level":, "away_level":,
//!                 "stage":, "round":, "seeds":, "seed_base":, "mode":"full"|"cut:8"|"safe4", "pos_list": optional [[cell,..],..]}
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EarlyStopRule, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use tft_match::Name;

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
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                for x in a..=b { out.push(x); }
            }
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

struct Spec {
    home: Vec<Unit>,
    away: Vec<Unit>,
    hl: i64,
    al: i64,
    stage: u32,
    round: u32,
    carry_idx: Vec<usize>,
}

fn load_spec(path: &str) -> Spec {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    Spec {
        home: parse_board(&v["home"]),
        away: parse_board(&v["away"]),
        hl: v["home_level"].as_i64().unwrap_or(8),
        al: v["away_level"].as_i64().unwrap_or(8),
        stage: v["stage"].as_u64().unwrap_or(4) as u32,
        round: v["round"].as_u64().unwrap_or(2) as u32,
        carry_idx: v["carry_idx"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![0, 1]),
    }
}

impl Clone for Spec {
    fn clone(&self) -> Self {
        Spec { home: self.home.clone(), away: self.away.clone(), hl: self.hl, al: self.al, stage: self.stage, round: self.round, carry_idx: self.carry_idx.clone() }
    }
}

fn cell_of(p: (i32, i32)) -> u8 { (p.0 * 7 + p.1) as u8 }
fn rc_of(cell: u8) -> (i32, i32) { ((cell / 7) as i32, (cell % 7) as i32) }

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
}

fn unique_pos(p: &mut [u8], n: usize) {
    let mut seen = [false; 28];
    for i in 0..n {
        if seen[p[i] as usize] || p[i] >= 28 {
            for c in 0..28u8 { if !seen[c as usize] { p[i] = c; break; } }
        }
        seen[p[i] as usize] = true;
    }
}

fn random_pos(rng: &mut Rng, n: usize) -> Vec<u8> {
    let mut cells: Vec<u8> = (0..28).collect();
    for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
    cells.truncate(n);
    cells
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Vec<u8> {
    if rng.f64() < 0.3 { return random_pos(rng, spec.home.len().min(8)); }
    let n = spec.home.len().min(8);
    let mut pos = vec![0u8; n]; let mut used = [false; 28];
    for i in 0..n {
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
        if !placed { for c in 0..28u8 { if !used[c as usize] { used[c as usize] = true; pos[i] = c; break; } } }
    }
    pos
}

fn mutate(rng: &mut Rng, base: &[u8], spec: &Spec) -> Vec<u8> {
    let n = base.len();
    let mut p = base.to_vec();
    let mode = rng.f64();
    if mode < 0.28 {
        let i = if rng.f64() < 0.5 && !spec.carry_idx.is_empty() { spec.carry_idx[rng.gen(spec.carry_idx.len())] % n } else { rng.gen(n) };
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

fn rule_from_str(s: &str) -> Option<EarlyStopRule> {
    if s == "full" { return None; }
    if let Some(t) = s.strip_prefix("cut:") {
        let sec: f64 = t.parse().unwrap();
        return Some(EarlyStopRule { min_sec: sec, loss_alive_diff: 999, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: sec });
    }
    match s {
        "safe4" => Some(EarlyStopRule { min_sec: 7.0, loss_alive_diff: 4, loss_my_hp_frac: 0.0, loss_enemy_hp_frac: 0.0, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        "med" => Some(EarlyStopRule { min_sec: 10.0, loss_alive_diff: 3, loss_my_hp_frac: 0.30, loss_enemy_hp_frac: 0.30, win_alive_diff: 0, win_my_hp_frac: 0.0, hard_cutoff_sec: 0.0 }),
        _ => None,
    }
}

fn prewarm(specs: &[Spec], rules: &Arc<Rules>, data: &Arc<ShopData>) {
    { let _img = Image::load_default(); }
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    {
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        for spec in specs {
            let rnd_s = rules.rounds.iter().find(|r| r.stage == spec.stage && r.number == spec.round).unwrap_or(&rnd).clone();
            for mirror in [false, true] {
                let p: Vec<u8> = spec.home.iter().map(|u| if mirror { u.2.0 as u8 * 7 + (6 - u.2.1) as u8 } else { cell_of(u.2) }).collect();
                ef.overrides = overrides_for(&spec.home, &spec.away, spec.hl, spec.al, &p);
                m.rand = Box::new(tft_rng::PyRandom::new(1));
                let _ = ef.fight_full(&mut m, 0, Some(1), &rnd_s, &[], &[], &[], &[]);
            }
        }
    }
    let mut extra: Vec<String> = Vec::new();
    for spec in specs {
        for prefix in ["home", "away", "minion"] {
            for nn in 1..=60u32 {
                for (u, _, _, _) in spec.home.iter().chain(spec.away.iter()) {
                    extra.push(format!("{prefix} {nn} {u}"));
                }
            }
        }
    }
    let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    Name::preload_global(&refs);
    Name::sync_local_and_freeze_global();
}

fn run_serve(args: &[String], rules: Arc<Rules>, data: Arc<ShopData>) {
    let input = &args[2];
    let output = &args[3];
    let threads: usize = args[4].parse().unwrap();
    let cpus: Vec<usize> = args.get(5).map(|s| parse_cpus(s)).unwrap_or_default();
    let jobs: Vec<serde_json::Value> = std::io::BufReader::new(std::fs::File::open(input).unwrap())
        .lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    let pre_specs: Vec<Spec> = jobs.iter().map(|j| Spec {
        home: parse_board(&j["home"]), away: parse_board(&j["away"]),
        hl: j["home_level"].as_i64().unwrap_or(8), al: j["away_level"].as_i64().unwrap_or(8),
        stage: j["stage"].as_u64().unwrap_or(4) as u32, round: j["round"].as_u64().unwrap_or(2) as u32,
        carry_idx: vec![0, 1],
    }).collect();
    prewarm(&pre_specs, &rules, &data);
    let next = AtomicUsize::new(0);
    let out_vec: Vec<Mutex<Option<String>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
    let total_cpu = Mutex::new(0.0f64);
    let total_fights = AtomicUsize::new(0);
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for t in 0..threads {
            let rules = rules.clone(); let data = data.clone(); let cpus = cpus.clone();
            let jobs = &jobs; let next = &next; let out_vec = &out_vec; let total_cpu = &total_cpu; let total_fights = &total_fights;
            s.spawn(move || {
                if t < cpus.len() { pin_current(cpus[t]); }
                Name::enable_local_dynamic(std::env::var("FB_LOCAL_NAME").is_ok());
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image);
                let mut cpu_sum = 0.0;
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= jobs.len() { break; }
                    let j = &jobs[k];
                    let stage = j["stage"].as_u64().unwrap_or(4) as u32;
                    let number = j["round"].as_u64().unwrap_or(2) as u32;
                    let rnd: Round = rules.rounds.iter().find(|r| r.stage == stage && r.number == number).cloned().unwrap_or_else(|| rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone());
                    let hb = parse_board(&j["home"]); let ab = parse_board(&j["away"]);
                    let hl = j["home_level"].as_i64().unwrap_or(8); let al = j["away_level"].as_i64().unwrap_or(8);
                    let seeds = j["seeds"].as_u64().unwrap_or(10) as usize;
                    let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                    let mode_s = j["mode"].as_str().unwrap_or("full");
                    let rule = rule_from_str(mode_s);
                    let base_pos: Vec<u8> = hb.iter().map(|u| cell_of(u.2)).collect();
                    let pos_list: Option<Vec<Vec<u8>>> = j["pos_list"].as_array().map(|a| a.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect());
                    let tj = Instant::now();
                    if std::env::var_os("FB_JOB_PROGRESS").is_some() { eprintln!("[job {}] id={} seeds={}", k, j["id"], seeds); }
                    let mut wins = 0u64; let mut draws = 0u64; let mut margin = 0.0;
                    for sd in 0..seeds {
                        let pos = pos_list.as_ref().map(|pl| pl[sd % pl.len()].clone()).unwrap_or_else(|| base_pos.clone());
                        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
                        m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                        ef.overrides = overrides_for(&hb, &ab, hl, al, &pos);
                        ef.early_rule = rule;
                        ef.max_seconds = None;
                        let c0 = thread_cpu_sec();
                        let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
                        cpu_sum += thread_cpu_sec() - c0;
                        match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
                        let mut a0 = 0.0; let mut a1 = 0.0;
                        if let Some(rep) = &ef.last_report {
                            for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } }
                        }
                        margin += (a0 - a1) / 10.0;
                        if std::env::var_os("FB_JOB_PROGRESS").is_some() { eprintln!("  seed {} -> win {:?} a0={} a1={} ms={:.0}", sd, r.home_won, a0, a1, thread_cpu_sec()*0.0); }
                    }
                    let n = seeds.max(1) as f64;
                    let res = serde_json::json!({"id": j["id"], "win": wins as f64 / n, "win_draw": (wins as f64 + 0.5*draws as f64) / n, "wins": wins, "draws": draws, "margin": margin / n, "ms": tj.elapsed().as_secs_f64()*1000.0});
                    *out_vec[k].lock().unwrap() = Some(res.to_string());
                    total_fights.fetch_add(seeds, Ordering::Relaxed);
                }
                *total_cpu.lock().unwrap() += cpu_sum;
            });
        }
    });
    let mut f = std::io::BufWriter::new(std::fs::File::create(output).unwrap());
    for r in out_vec { if let Some(l) = r.lock().unwrap().take() { writeln!(f, "{}", l).unwrap(); } }
    let wall = t0.elapsed().as_secs_f64();
    let nf = total_fights.load(Ordering::Relaxed) as f64;
    let cpu = *total_cpu.lock().unwrap();
    eprintln!("SERVE DONE jobs={} fights={:.0} wall={:.3}s fights_per_wall_s={:.2} fights_per_cpu_s={:.2}", jobs.len(), nf, wall, nf/wall, nf/cpu.max(1e-6));
}

fn sec_str(ef: &EngineFight) -> String { ef.last_report.as_ref().map(|r| format!("{}", r.seconds)).unwrap_or_default() }

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    tft_engine::NO_RAW_POINTERS.store(true, Ordering::Relaxed);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    match mode {
        "bench" | "profile" => {
            let spec = load_spec(&args[2]);
            let n_fights: usize = args[3].parse().unwrap();
            let threads: usize = if mode == "bench" { args[4].parse().unwrap() } else { 1 };
            let bmode = if mode == "bench" { args.get(5).map(|s| s.as_str()).unwrap_or("full") } else { "full" };
            let cpus: Vec<usize> = if mode == "bench" { args.get(6).map(|s| parse_cpus(s)).unwrap_or_default() } else { args.get(4).map(|s| parse_cpus(s)).unwrap_or_default() };
            let seed_base: u64 = if mode == "bench" { args.get(7).and_then(|s| s.parse().ok()).unwrap_or(1_000_003) } else { 1_000_003 };
            let rule = rule_from_str(bmode);
            prewarm(std::slice::from_ref(&spec), &rules, &data);
            let prof = mode == "profile" || std::env::var("FB_PROF").is_ok();
            let total_wall_t = Instant::now();
            let total_cpu = Mutex::new(0.0f64);
            let total_done = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone();
                    let rule = rule; let pspec = spec.clone();
                    let pcpus = cpus.clone();
                    let total_cpu = &total_cpu; let total_done = &total_done;
                    s.spawn(move || {
                        Name::enable_local_dynamic(std::env::var("FB_LOCAL_NAME").is_ok());
                        if t < pcpus.len() { pin_current(pcpus[t]); }
                        let image = Rc::new(Image::load_default());
                        let rnd: Round = rules.rounds.iter().find(|r| r.stage == pspec.stage && r.number == pspec.round).unwrap().clone();
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image);
                        if t == 0 && prof { tft_engine::prof::set_on(true); }
                        let mut cpu_acc = 0.0f64;
                        let mut wins = 0u64;
                        let mut pms = (0.0f64, 0.0f64, 0.0f64);
                        for i in 0..n_fights {
                            let idx = t * n_fights + i;
                            let mut rng = Rng(12345 + idx as u64 * 99991);
                            let n = pspec.home.len().min(8);
                            let mut p0 = vec![0u8; n];
                            for k in 0..n { p0[k] = cell_of(pspec.home[k].2); }
                            unique_pos(&mut p0, n);
                            let pos = match idx % 4 {
                                0 => p0,
                                1 => prior_pos(&mut rng, &pspec),
                                2 => mutate(&mut rng, &p0, &pspec),
                                _ => { let p = prior_pos(&mut rng, &pspec); mutate(&mut rng, &p, &pspec) },
                            };
                            let seed = seed_base.wrapping_add((idx as u64).wrapping_mul(7919));
                            m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                            ef.overrides = overrides_for(&pspec.home, &pspec.away, pspec.hl, pspec.al, &pos);
                            ef.early_rule = rule;
                            ef.max_seconds = None;
                            let c0 = thread_cpu_sec();
                            let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
                            cpu_acc += thread_cpu_sec() - c0;
                            pms.0 += ef.phase_ms.0; pms.1 += ef.phase_ms.1; pms.2 += ef.phase_ms.2;
                            if r.home_won == Some(true) { wins += 1; }
                        }
                        if t == 0 && prof {
                            tft_engine::prof::set_on(false);
                            println!("=== PROF table (self ms, count, inclusive ms) top 80 ===");
                            for (name, cnt, inc, self_ns) in tft_engine::prof::table().into_iter().take(120) {
                                println!("{:10.2}  {:8}  {:10.2}  {}", self_ns as f64 / 1e6, cnt, inc as f64 / 1e6, name.as_str());
                            }
                            println!("=== PROF op counts top 40 ===");
                            for (name, cnt) in tft_engine::prof::counts().into_iter().take(40) {
                                println!("{:12}  {}", cnt, name.as_str());
                            }
                        }
                        *total_cpu.lock().unwrap() += cpu_acc;
                        total_done.fetch_add(n_fights, Ordering::Relaxed);
                        eprintln!("thread {t} done: {} fights, thread-fight cpu {:.2}s ({:.2}/s), wins {}, mean phase_ms setup={:.2} loop={:.2} end={:.2}", n_fights, cpu_acc, n_fights as f64 / cpu_acc, wins, pms.0/n_fights as f64, pms.1/n_fights as f64, pms.2/n_fights as f64);
                    });
                }
            });
            let dt = total_wall_t.elapsed().as_secs_f64();
            let done = total_done.load(Ordering::Relaxed) as f64;
            let cpu = *total_cpu.lock().unwrap();
            println!("RESULT threads={} bmode={} done={} wall_s={:.4} fights_per_wall_s={:.2} fights_per_cpu_s={:.2}", threads, bmode, done as usize, dt, done / dt, done / cpu.max(1e-6));
        }
        "trace" => {
            let spec = load_spec(&args[2]);
            let n_fights: usize = args[3].parse().unwrap();
            let bmode = args[4].as_str();
            let threads: usize = args[5].parse().unwrap();
            let cpus: Vec<usize> = args.get(6).map(|s| parse_cpus(s)).unwrap_or_default();
            let out_path = args.get(7).cloned().unwrap_or_else(|| "/root/fast_battle/results/trace.jsonl".into());
            let rule = rule_from_str(bmode);
            prewarm(std::slice::from_ref(&spec), &rules, &data);
            let lines: Vec<Mutex<String>> = (0..n_fights).map(|_| Mutex::new(String::new())).collect();
            let next = AtomicUsize::new(0);
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone(); let spec = spec.clone();
                    let cpus = cpus.clone(); let rule = rule;
                    let lines = &lines; let next = &next;
                    s.spawn(move || {
                        Name::enable_local_dynamic(std::env::var("FB_LOCAL_NAME").is_ok());
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let image = Rc::new(Image::load_default());
                        let rnd: Round = rules.rounds.iter().find(|r| r.stage == spec.stage && r.number == spec.round).unwrap().clone();
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image);
                        loop {
                            let idx = next.fetch_add(1, Ordering::Relaxed);
                            if idx >= n_fights { break; }
                            let mut rng = Rng(12345 + idx as u64 * 99991);
                            let n = spec.home.len().min(8);
                            let mut p0 = vec![0u8; n];
                            for k in 0..n { p0[k] = cell_of(spec.home[k].2); }
                            unique_pos(&mut p0, n);
                            let pos = match idx % 4 {
                                0 => p0,
                                1 => prior_pos(&mut rng, &spec),
                                2 => mutate(&mut rng, &p0, &spec),
                                _ => { let p = prior_pos(&mut rng, &spec); mutate(&mut rng, &p, &spec) },
                            };
                            let seed = 1_000_003u64.wrapping_add((idx as u64).wrapping_mul(7919));
                            m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
                            ef.overrides = overrides_for(&spec.home, &spec.away, spec.hl, spec.al, &pos);
                            ef.early_rule = rule;
                            ef.max_seconds = None;
                            let c0 = thread_cpu_sec();
                            let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
                            let cdt = thread_cpu_sec() - c0;
                            let (hp0, hp1, a0, a1) = ef.final_state;
                            if std::env::var("FB_DEBUG").is_ok() && idx < 3 {
                                eprintln!("fight idx={} pos={:?} win={:?} final={:?} secs={} report:", idx, pos, r.home_won, ef.final_state, sec_str(&ef));
                                if let Some(rep) = &ef.last_report {
                                    for u in rep.units.iter().take(20) { eprintln!("  unit side={} died={:?} hp_frac={}", u.side, u.died, u.dealt); }
                                }
                            }
                            let sec = ef.last_report.as_ref().map(|x| x.seconds).unwrap_or(0.0);
                            let j = serde_json::json!({"i": idx, "win": r.home_won.map(|w| if w {1} else {-1}).unwrap_or(0), "a0": a0, "a1": a1, "hp0": hp0, "hp1": hp1, "sec": sec, "ms": cdt*1000.0});
                            *lines[idx].lock().unwrap() = j.to_string();
                        }
                    });
                }
            });
            let mut f = std::fs::File::create(&out_path).unwrap();
            for l in lines { writeln!(f, "{}", l.lock().unwrap()).unwrap(); }
            println!("TRACE DONE {} fights in {:.2}s ({:.2} wall/s)", n_fights, t0.elapsed().as_secs_f64(), n_fights as f64 / t0.elapsed().as_secs_f64().max(1e-6));
        }
        "serve" => run_serve(&args, rules, data),
        _ => { eprintln!("unknown mode {mode}"); std::process::exit(2); }
    }
}
