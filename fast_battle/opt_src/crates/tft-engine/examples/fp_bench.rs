//! Exact-lossless fingerprint & throughput tool for pristine vs optimized EngineFight.
//! All fights run `fight_full` with `first_update_in_start_frame = true`, NO cutoff (`max_seconds = None`, `early_rule = None`).
//! Modes:
//!   verify <spec.json> <n_cases> <out_json> [fresh]
//!     Generates deterministic board positions (default/mirror/prior/mutated/random) & seeds, runs fights, writes full fingerprint per fight.
//!   bench <spec.json> <n_fights> <threads> <cpus_csv> <mode:reuse|fresh>
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Round, Rules};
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
    for i in 0..n {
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

fn case_pos(seed_case: usize, hb: &[Unit], carry_idx: &[usize]) -> Vec<u8> {
    let n = hb.len().min(8);
    let base: Vec<u8> = hb.iter().take(n).map(|u| cell_of(u.2)).collect();
    let mut rng = Rng(12345 + (seed_case as u64) * 99991);
    let prior = |rng: &mut Rng| -> Vec<u8> {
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
    };
    let mut p = base.clone();
    match seed_case % 5 {
        0 => p = base,
        1 => { for x in p.iter_mut() { *x = (*x / 7) * 7 + (6 - *x % 7); } }
        2 => p = prior(&mut rng),
        3 => { for _ in 0..3 { let i = rng.gen(n); let j = rng.gen(n); p.swap(i, j); } }
        _ => { for _ in 0..2 { let i = rng.gen(n); p[i] = rng.gen(28) as u8; } }
    }
    unique_pos(&mut p, n);
    p
}

fn fingerprint(ef: &EngineFight, r: &tft_match::frame::FightResult) -> String {
    let mut s = format!("w={:?};", r.home_won);
    if let Some(rep) = &ef.last_report {
        s.push_str(&format!("sec={:.6};", rep.seconds));
        for u in &rep.units {
            match u.died {
                Some(d) => s.push_str(&format!("{:?}:{:.4}:{:.3}:{:.3};", u.side, d, u.dealt, u.taken)),
                None => s.push_str(&format!("{:?}:alive:{:.3}:{:.3};", u.side, u.dealt, u.taken)),
            }
        }
    }
    s
}

fn run_one(m: &mut Match, ef: &mut EngineFight, rnd: &Round, hb: &[Unit], ab: &[Unit], hl: i64, al: i64, pos: &[u8], seed: u64) -> (tft_match::frame::FightResult, String) {
    let mut units_h = hb.to_vec();
    for (i, &c) in pos.iter().enumerate().take(hb.len()) { units_h[i].2 = rc_of(c); }
    ef.overrides = HashMap::from([
        (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(hl), gold: Some(50.0) }),
        (1usize, BoardOverride { units: ab.to_vec(), augments: vec![], level: Some(al), gold: Some(50.0) }),
    ]);
    ef.max_seconds = None;
    ef.early_rule = None;
    ef.first_update_in_start_frame = true;
    m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
    m.players[0].shop.army.board.clear();
    m.players[1].shop.army.board.clear();
    let r = ef.fight_full(m, 0, Some(1), rnd, &[], &[], &[], &[]);
    let fp = fingerprint(ef, &r);
    (r, fp)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    tft_engine::NO_RAW_POINTERS.store(true, Ordering::Relaxed);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&args[2]).unwrap()).unwrap();
    let hb = parse_board(&spec["home"]); let ab = parse_board(&spec["away"]);
    let hl = spec["home_level"].as_i64().unwrap_or(8); let al = spec["away_level"].as_i64().unwrap_or(8);
    let st = spec["stage"].as_u64().unwrap_or(4) as u32; let rn = spec["round"].as_u64().unwrap_or(2) as u32;
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == st && r.number == rn).unwrap().clone();
    let carry_idx: Vec<usize> = spec["carry_idx"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).collect()).unwrap_or_else(|| vec![0,1]);

    match mode {
        "verify" => {
            let n: usize = args[3].parse().unwrap();
            let out_path = &args[4];
            let fresh = args.get(5).map(|s| s.as_str() == "fresh").unwrap_or(true);
            let image = Rc::new(Image::load_default());
            let mut f = std::io::BufWriter::new(std::fs::File::create(out_path).unwrap());
            let t0 = Instant::now();
            let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
            let mut ef = EngineFight::new(image.clone());
            for i in 0..n {
                let pos = case_pos(i, &hb, &carry_idx);
                let seed = 1_000_003 + (i as u64) * 7919;
                if fresh {
                    let mut mf = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
                    let mut eff = EngineFight::new(image.clone());
                    let (_r_out, fp) = run_one(&mut mf, &mut eff, &rnd, &hb, &ab, hl, al, &pos, seed);
                    writeln!(f, "{}", serde_json::json!({"i": i, "seed": seed, "fp": fp})).unwrap();
                } else {
                    let (_r_out, fp) = run_one(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &pos, seed);
                    writeln!(f, "{}", serde_json::json!({"i": i, "seed": seed, "fp": fp})).unwrap();
                }
            }
            eprintln!("VERIFY {} fights in {:.2}s", n, t0.elapsed().as_secs_f64());
        }
        "bench" => {
            let n: usize = args[3].parse().unwrap();
            if std::env::var_os("FB_ALLOC_PROF").is_some() { tft_engine::prof::AP_ON.store(true, Ordering::Relaxed); }
            let threads: usize = args[4].parse().unwrap();
            let cpus = parse_cpus(&args[5]);
            let fresh = args.get(6).map(|s| s.as_str() == "fresh").unwrap_or(false);
            // warm main thread global Name table once (both baseline & opt run identical fights in verify)
            {
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image);
                let _ = run_one(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &case_pos(0, &hb, &carry_idx), 999);
            }
            let total_cpu = Mutex::new(0.0f64);
            let total_done = AtomicUsize::new(0);
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for t in 0..threads {
                    let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
                    let hb = hb.clone(); let ab = ab.clone(); let carry_idx = carry_idx.clone(); let cpus = cpus.clone();
                    let total_cpu = &total_cpu; let total_done = &total_done;
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let image = Rc::new(Image::load_default());
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                        let mut ef = EngineFight::new(image.clone());
                        let mut cpu_acc = 0.0;
                        for i in 0..n {
                            let idx = t * n + i;
                            let pos = case_pos(idx, &hb, &carry_idx);
                            let seed = 1_000_003 + (idx as u64) * 7919;
                            let c0 = thread_cpu_sec();
                            if fresh {
                                let mut mf = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
                                let mut eff = EngineFight::new(image.clone());
                                let _ = run_one(&mut mf, &mut eff, &rnd, &hb, &ab, hl, al, &pos, seed);
                            } else {
                                let _ = run_one(&mut m, &mut ef, &rnd, &hb, &ab, hl, al, &pos, seed);
                            }
                            cpu_acc += thread_cpu_sec() - c0;
                        }
                        *total_cpu.lock().unwrap() += cpu_acc;
                        total_done.fetch_add(n, Ordering::Relaxed);
                    });
                }
            });
            let wall = t0.elapsed().as_secs_f64();
            let done = total_done.load(Ordering::Relaxed) as f64;
            let cpu = *total_cpu.lock().unwrap();
            println!("BENCH threads={} done={} wall_s={:.4} wall_per_s={:.3} cpu_per_s={:.3}", threads, done as usize, wall, done/wall, done/cpu);
            if std::env::var_os("FB_ALLOC_PROF").is_some() {
                for (k, a, f, c) in tft_engine::prof::ap_report(50) {
                    println!("ALLOC {:10.1}MB freed {:10.1}MB calls {:9}  {} MB/call={:.2}", a as f64/1e6, f as f64/1e6, c, k.as_str(), a as f64/(c.max(1) as f64));
                }
            }
        }
        _ => std::process::exit(2),
    }
}

struct CountAlloc;
unsafe impl std::alloc::GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = std::alloc::System.alloc(l);
        if !p.is_null() { tft_engine::prof::ap_note(l.size(), true); }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        std::alloc::System.dealloc(p, l);
        tft_engine::prof::ap_note(l.size(), false);
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, ns: usize) -> *mut u8 {
        let np = std::alloc::System.realloc(p, l, ns);
        if !np.is_null() { tft_engine::prof::ap_note(ns.max(l.size()), true); }
        np
    }
}
#[global_allocator]
static CA: CountAlloc = CountAlloc;
