//! Route C standalone fast numeric simulator CLI (no EngineFight dependency).
//! Usage:
//!   sim_fast_cli serve <input.jsonl> <output.jsonl> [threads] [cpus_csv]
//!     job: {"id", "home", "away", "home_level", "away_level", "seeds", "seed_base", "fps": 20, "pos_list": optional}
//!   sim_fast_cli bench <spec.json> <n_fights> <threads> <fps> [cpus_csv]
use serde_json::{json, Value};
use sim_fast::data::Data;
use sim_fast::engine::{BoardSpec, FightConfig, World};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[cfg(target_os = "linux")]
extern "C" {
    fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const core::ffi::c_void) -> i32;
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
}
#[repr(C)]
struct Timespec { tv_sec: i64, tv_nsec: i64 }

fn thread_cpu_sec() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { clock_gettime(1, &mut ts); }
        ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
    }
    #[cfg(not(target_os = "linux"))]
    { 0.0 }
}

fn pin_current(cpu: usize) {
    #[cfg(target_os = "linux")]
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

pub fn build_board(data: &Data, v: &Value, level: i64, pos_override: Option<&[u8]>) -> BoardSpec {
    let mut units = Vec::new();
    if let Some(arr) = v.as_array() {
        for (i, u) in arr.iter().enumerate() {
            let name = u[0].as_str().unwrap_or("");
            let star = u[1].as_i64().unwrap_or(2);
            let mut r = u[2].as_i64().unwrap_or(0) as i32;
            let mut c = u[3].as_i64().unwrap_or(0) as i32;
            if let Some(pos) = pos_override {
                if i < pos.len() {
                    r = (pos[i] / 7) as i32;
                    c = (pos[i] % 7) as i32;
                }
            }
            let mut items = Vec::new();
            if let Some(ia) = u[4].as_array() {
                for it in ia {
                    if let Some(ks) = it.as_str() {
                        if let Some(id) = data.item_id(ks) { items.push(id); }
                    }
                }
            }
            if let Some(cid) = data.champ_id(name) {
                units.push((cid, star, (r, c), items));
            }
        }
    }
    BoardSpec { units, level }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let data_path = std::env::var("FAST_DATA").unwrap_or_else(|_| "/Volumes/Code/jcc-ai/fast_battle/data/fast_data.json".into());
    let data = Data::load(&std::fs::read_to_string(&data_path).expect("fast_data.json"));
    match mode {
        "bench" => {
            let spec: Value = serde_json::from_str(&std::fs::read_to_string(&args[2]).unwrap()).unwrap();
            let n: usize = args[3].parse().unwrap();
            let threads: usize = args[4].parse().unwrap();
            let fps: f32 = args[5].parse().unwrap();
            let cpus = args.get(6).map(|s| parse_cpus(s)).unwrap_or_default();
            let hl = spec["home_level"].as_i64().unwrap_or(8);
            let al = spec["away_level"].as_i64().unwrap_or(8);
            let b0 = build_board(&data, &spec["home"], hl, None);
            let b1 = build_board(&data, &spec["away"], al, None);
            let total = AtomicUsize::new(0);
            let cpu_total = Mutex::new(0.0f64);
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for t in 0..threads {
                    let data = data.clone(); let b0 = b0.clone(); let b1 = b1.clone();
                    let cpus = cpus.clone(); let total = &total; let cpu_total = &cpu_total;
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let mut cfg = FightConfig::default();
                        cfg.fps = fps;
                        let mut w = World::new(data, cfg);
                        let mut cpu_acc = 0.0;
                        let mut done = 0;
                        let mut sec_sum = 0.0f64;
                        let mut wins = 0u64;
                        for i in 0..n {
                            let seed = 1000003 + (i as u64) * 7919;
                            w.reset(&b0, &b1, seed);
                            let c0 = thread_cpu_sec();
                            let r = w.run_fight(seed); sec_sum += r.1 as f64; if r.0 == 0 { wins += 1; }
                            cpu_acc += thread_cpu_sec() - c0;
                            done += 1;
                        }
                        *cpu_total.lock().unwrap() += cpu_acc;
                        eprintln!("avg game_sec={:.2}s, win_rate={:.2}", sec_sum/done as f64, wins as f64/done as f64);
                        total.fetch_add(done, Ordering::Relaxed);
                    });
                }
            });
            let wall = t0.elapsed().as_secs_f64();
            let tot = total.load(Ordering::Relaxed) as f64;
            let cpu = *cpu_total.lock().unwrap();
            println!("RESULT fps={} threads={} fights={} wall_s={:.4} wall_per_s={:.1} cpu_per_s={:.1} us_per_fight_cpu={:.2}", fps, threads, tot as u64, wall, tot/wall, tot/cpu, cpu*1e6/tot);
        }
        "serve" => {
            let input = &args[2];
            let output = &args[3];
            if input == "-" || output == "-" {
                run_stream_serve(&data, &args);
                return;
            }
            let threads: usize = args[4].parse().unwrap();
            let cpus = args.get(5).map(|s| parse_cpus(s)).unwrap_or_default();
            let jobs: Vec<Value> = std::io::BufReader::new(std::fs::File::open(input).unwrap())
                .lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
            let next = AtomicUsize::new(0);
            let out_vec: Vec<Mutex<Option<String>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for t in 0..threads {
                    let data = data.clone(); let jobs = &jobs; let next = &next; let out_vec = &out_vec; let cpus = cpus.clone();
                    s.spawn(move || {
                        if t < cpus.len() { pin_current(cpus[t]); }
                        let mut w = World::new(data, FightConfig::default());
                        loop {
                            let k = next.fetch_add(1, Ordering::Relaxed);
                            if k >= jobs.len() { break; }
                            let j = &jobs[k];
                            let hl = j["home_level"].as_i64().unwrap_or(8);
                            let al = j["away_level"].as_i64().unwrap_or(8);
                            let b0 = build_board(&w.data, &j["home"], hl, None);
                            let b1 = build_board(&w.data, &j["away"], al, None);
                            let seeds = j["seeds"].as_u64().unwrap_or(16) as usize;
                            let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                            let fps = j["fps"].as_f64().unwrap_or(20.0) as f32;
                            w.cfg.fps = fps;
                            if let Some(mf) = j["max_time"].as_f64() { w.cfg.max_time = mf as f32; }
                            let pos_list: Option<Vec<Vec<u8>>> = j["pos_list"].as_array().map(|a| {
                                a.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect()
                            });
                            let mut wins = 0usize; let mut draws = 0usize; let mut margin_sum = 0.0;
                            let c0 = thread_cpu_sec();
                            for sd in 0..seeds {
                                let pos = pos_list.as_ref().map(|pl| pl[sd % pl.len()].clone());
                                let b0p = build_board(&w.data, &j["home"], hl, pos.as_deref());
                                w.reset(&b0p, &b1, seed_base.wrapping_add(sd as u64 * 7919));
                                let (win, _t, a0, a1, _hpd) = w.run_fight(seed_base.wrapping_add(sd as u64 * 7919));
                                if win == 0 { wins += 1; } else if win < 0 { draws += 1; }
                                margin_sum += (a0 - a1) as f64 / 10.0;
                            }
                            let ms = (thread_cpu_sec() - c0) * 1000.0;
                            let n = seeds.max(1) as f64;
                            let out = json!({"id": j["id"], "win": wins as f64 / n, "win_draw": (wins as f64 + 0.5 * draws as f64) / n, "wins": wins, "draws": draws, "margin": margin_sum / n, "ms": ms});
                            *out_vec[k].lock().unwrap() = Some(out.to_string());
                        }
                    });
                }
            });
            let mut f = std::io::BufWriter::new(std::fs::File::create(output).unwrap());
            for r in out_vec { if let Some(l) = r.lock().unwrap().take() { writeln!(f, "{}", l).unwrap(); } }
            eprintln!("FAST SERVE DONE {} jobs in {:.3}s", jobs.len(), t0.elapsed().as_secs_f64());
        }
        _ => { eprintln!("unknown mode {mode}"); std::process::exit(2); }
    }
}

fn run_stream_serve(data: &Arc<Data>, args: &[String]) {
    // True interactive streaming server:
    // - dedicated reader thread pushes parsed jobs into the worker pool queue as soon as a line arrives
    // - main thread writes results to stdout in input order and flushes EVERY line immediately
    // - supports batch file piping AND interactive request-response over open pipes
    let threads: usize = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(8).max(1);
    let cpus: Vec<usize> = args.get(5).map(|s| parse_cpus(s)).unwrap_or_default();
    use std::io::{BufRead, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    let next_id = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<String>>> = (0..65536).map(|_| Mutex::new(None)).collect();
    let completed = (Mutex::new(0usize), std::sync::Condvar::new());
    let queue = (Mutex::new(std::collections::VecDeque::<(usize, Value)>::new()), std::sync::Condvar::new());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let done_reading = std::sync::atomic::AtomicBool::new(false);

    std::thread::scope(|s| {
        // Reader thread
        s.spawn(|| {
            let stdin = std::io::stdin();
            let mut reader = std::io::BufReader::new(stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let t = line.trim();
                        if t.is_empty() { continue; }
                        if let Ok(v) = serde_json::from_str::<Value>(t) {
                            let id = next_id.fetch_add(1, Ordering::Relaxed);
                            let mut q = queue.0.lock().unwrap();
                            q.push_back((id, v));
                            drop(q);
                            queue.1.notify_one();
                        }
                    }
                    Err(_) => break,
                }
            }
            done_reading.store(true, Ordering::SeqCst);
            queue.1.notify_all();
        });

        // Worker threads
        for t in 0..threads {
            let data = data.clone();
            let cpus = cpus.clone();
            let queue = &queue;
            let completed = &completed;
            let results = &results;
            let stop = &stop;
            s.spawn(move || {
                if t < cpus.len() { pin_current(cpus[t]); }
                let mut w = World::new(data, FightConfig::default());
                loop {
                    let item = {
                        let mut q = queue.0.lock().unwrap();
                        loop {
                            if let Some(it) = q.pop_front() { break Some(it); }
                            if stop.load(Ordering::SeqCst) { break None; }
                            q = queue.1.wait(q).unwrap();
                        }
                    };
                    let Some((id, j)) = item else { break; };
                    let hl = j["home_level"].as_i64().unwrap_or(8);
                    let al = j["away_level"].as_i64().unwrap_or(8);
                    let b0_raw = &j["home"];
                    let b1 = build_board(&w.data, &j["away"], al, None);
                    let seeds = j["seeds"].as_u64().unwrap_or(16) as usize;
                    let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                    let fps = j["fps"].as_f64().unwrap_or(20.0) as f32;
                    w.cfg.fps = fps;
                    if let Some(mt) = j["max_time"].as_f64() { w.cfg.max_time = mt as f32; }
                    let pos_list: Vec<Vec<u8>> = j["pos_list"].as_array().map(|a| {
                        a.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect()
                    }).unwrap_or_default();
                    let pos_all = j["pos_mode"].as_str().map_or(false, |v| v == "all") && !pos_list.is_empty();
                    let out_str = if pos_all {
                        let mut res = Vec::new();
                        for pi in 0..pos_list.len() {
                            let mut wins = 0usize; let mut draws = 0usize; let mut margins = 0.0f64;
                            for sd in 0..seeds {
                                let b0p = build_board(&w.data, b0_raw, hl, Some(&pos_list[pi]));
                                let seed = seed_base.wrapping_add(sd as u64 * 7919);
                                w.reset(&b0p, &b1, seed);
                                let (win, _t, a0, a1, _hpd) = w.run_fight(seed);
                                if win == 0 { wins += 1; } else if win < 0 { draws += 1; }
                                margins += (a0 - a1) as f64 / 10.0;
                            }
                            let n = seeds.max(1) as f64;
                            res.push(json!({"pos": pos_list[pi], "win": wins as f64 / n, "win_draw": (wins as f64 + 0.5 * draws as f64) / n, "margin": margins / n}));
                        }
                        json!({"id": j["id"], "results": res}).to_string()
                    } else {
                        let mut wins = 0usize; let mut draws = 0usize; let mut margin_sum = 0.0;
                        for sd in 0..seeds {
                            let pos = if pos_list.is_empty() { None } else { Some(pos_list[sd % pos_list.len()].clone()) };
                            let b0p = build_board(&w.data, b0_raw, hl, pos.as_deref());
                            let seed = seed_base.wrapping_add(sd as u64 * 7919);
                            w.reset(&b0p, &b1, seed);
                            let (win, _t, a0, a1, _hpd) = w.run_fight(seed);
                            if win == 0 { wins += 1; } else if win < 0 { draws += 1; }
                            margin_sum += (a0 - a1) as f64 / 10.0;
                        }
                        let n = seeds.max(1) as f64;
                        json!({"id": j["id"], "win": wins as f64 / n, "win_draw": (wins as f64 + 0.5 * draws as f64) / n, "wins": wins, "draws": draws, "margin": margin_sum / n}).to_string()
                    };
                    *results[id & 65535].lock().unwrap() = Some(out_str);
                    let mut c = completed.0.lock().unwrap();
                    *c += 1;
                    completed.1.notify_all();
                }
            });
        }

        // Main writer loop: emit contiguous completed ids 0,1,2,... as soon as available, flushing each line.
        let mut next_emit = 0usize;
        let mut written = 0usize;
        loop {
            let mut slot = results[next_emit & 65535].lock().unwrap();
            if let Some(line) = slot.take() {
                drop(slot);
                let mut out = std::io::stdout().lock();
                let _ = writeln!(out, "{}", line);
                let _ = out.flush();
                written += 1;
                next_emit += 1;
                continue;
            }
            drop(slot);
            let c = completed.0.lock().unwrap();
            if written >= next_id.load(Ordering::SeqCst) && done_reading.load(Ordering::SeqCst) && {
                let q = queue.0.lock().unwrap();
                q.is_empty()
            } {
                break;
            }
            drop(c);
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        stop.store(true, Ordering::SeqCst);
        queue.1.notify_all();
    });
}

