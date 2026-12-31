use std::io::BufRead;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use sim_fast::data::Data;
use sim_fast::engine::BoardSpec;
use sim_fast::engine::{World, FightConfig};

fn load_gt(path: &str) -> std::collections::HashMap<String, (f32, f32)> {
    let mut m = std::collections::HashMap::new();
    for l in std::io::BufReader::new(std::fs::File::open(path).unwrap()).lines() {
        let v: serde_json::Value = serde_json::from_str(&l.unwrap()).unwrap();
        m.insert(v["id"].as_str().unwrap().to_string(), (v["win"].as_f64().unwrap() as f32, v["margin"].as_f64().unwrap() as f32));
    }
    m
}

struct JobData { id: String, b0: BoardSpec, b1: BoardSpec, hl: i64, al: i64, pos_list: Vec<Vec<u8>>, seeds: usize, seed_base: u64, ew: f32, em: f32, group: String }

fn build_jobs(data: &sim_fast::data::Data, jobs_p: &str, gt: &std::collections::HashMap<String, (f32, f32)>) -> Vec<JobData> {
    let mut out = Vec::new();
    for l in std::io::BufReader::new(std::fs::File::open(jobs_p).unwrap()).lines() {
        let v: serde_json::Value = serde_json::from_str(&l.unwrap()).unwrap();
        let id = v["id"].as_str().unwrap_or("").to_string();
        let Some(&(ew, em)) = gt.get(&id) else { continue; };
        let hl = v["home_level"].as_i64().unwrap_or(8); let al = v["away_level"].as_i64().unwrap_or(8);
        let pos_list: Vec<Vec<u8>> = v["pos_list"].as_array().map(|a| a.iter().map(|p| p.as_array().into_iter().flatten().filter_map(|x| x.as_u64().map(|u| u as u8)).collect()).collect()).unwrap_or_default();
        let mk = |key: &str, pos_opt: Option<&Vec<u8>>| -> BoardSpec {
            let mut units = Vec::new();
            for (i, u) in v[key].as_array().unwrap().iter().enumerate() {
                let cid = data.champ_id(u[0].as_str().unwrap()).unwrap();
                let (mut r, mut c) = (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32);
                if key == "home" { if let Some(pos) = pos_opt { if let Some(&p) = pos.get(i) { r = (p / 7) as i32; c = (p % 7) as i32; } } }
                let items: Vec<usize> = u[4].as_array().unwrap().iter().filter_map(|it| data.item_id(it.as_str().unwrap_or(""))).collect();
                units.push((cid, u[1].as_i64().unwrap(), (r, c), items));
            }
            BoardSpec { units, level: if key == "home" { hl } else { al } }
        };
        let b1 = mk("away", None);
        let b0 = mk("home", pos_list.first());
        let group = id.rsplit_once("_p").map(|x| x.0).unwrap_or(&id).to_string();
        out.push(JobData { id, b0, b1, hl, al, pos_list, seeds: v["seeds"].as_u64().unwrap_or(8) as usize, seed_base: v["seed_base"].as_u64().unwrap_or(1_000_003), ew, em, group });
    }
    out
}

fn spearman(xs: &[f32], ys: &[f32]) -> f32 {
    fn ranks(v: &[f32]) -> Vec<f32> {
        let mut idx: Vec<usize> = (0..v.len()).collect();
        idx.sort_by(|&a, &b| v[a].partial_cmp(&v[b]).unwrap_or(std::cmp::Ordering::Equal));
        let mut r = vec![0.0f32; v.len()];
        let mut i = 0;
        while i < v.len() {
            let mut j = i;
            while j + 1 < v.len() && (v[idx[j+1]] - v[idx[i]]).abs() < 1e-7 { j += 1; }
            let m = (i + j) as f32 / 2.0 + 1.0;
            for k in i..=j { r[idx[k]] = m; }
            i = j + 1;
        }
        r
    }
    let rx = ranks(xs); let ry = ranks(ys);
    let n = xs.len() as f32; let mx = rx.iter().sum::<f32>() / n; let my = ry.iter().sum::<f32>() / n;
    let mut cov = 0.0; let mut vx = 0.0; let mut vy = 0.0;
    for k in 0..xs.len() { cov += (rx[k]-mx)*(ry[k]-my); vx += (rx[k]-mx)*(rx[k]-mx); vy += (ry[k]-my)*(ry[k]-my); }
    if vx <= 1e-9 || vy <= 1e-9 { 0.0 } else { cov / (vx * vy).sqrt() }
}

fn run_one_param(data: &std::sync::Arc<Data>, datasets: &[(Vec<JobData>, String)], pv: &serde_json::Value, threads: usize) -> serde_json::Value {
    let f32p = |k: &str, d: f32| -> f32 { pv.get(k).and_then(|v| v.as_f64()).map(|x| x as f32).unwrap_or(d) };
    let u8p = |k: &str, d: u8| -> u8 { pv.get(k).and_then(|v| v.as_u64()).map(|x| x as u8).unwrap_or(d) };
    let base_cfg = FightConfig {
        fps: f32p("fps", 20.0),
        skill_strength: f32p("skill_scale", 1.0),
        trait_strength: f32p("trait_scale", 1.0),
        move_speed_scale: f32p("move_scale", 1.0),
        aa_mana_mult: f32p("aa_mana_mult", 1.0),
        tank_mana_rate: f32p("tank_mana_rate", 0.03),
        cast_lock: f32p("cast_lock", 0.35),
        mech_item_v2: u8p("item_v2", 0),
        mech_mana_v2: u8p("mana_v2", 0),
        mech_backline_v2: u8p("backline_v2", 0),
        mech_trait_v2: u8p("trait_v2", 0),
        ..FightConfig::default()
    };
    let mut out_sets = Vec::new();
    for (jobs, _) in datasets {
        let next = AtomicUsize::new(0);
        let out: Vec<Mutex<Option<(f32, f32)>>> = (0..jobs.len()).map(|_| Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _t in 0..threads {
                let data = data.clone(); let jobs = jobs; let out = &out; let next = &next; let cfg = base_cfg.clone();
                s.spawn(move || {
                    let mut w = World::new(data, cfg.clone());
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        if k >= jobs.len() { break; }
                        let jd = &jobs[k];
                        let mut wsum = 0.0f32; let mut wdraw = 0.0f32; let mut msum = 0.0f32;
                        let n = jd.seeds.max(1) as f32;
                        for sd in 0..jd.seeds.max(1) {
                            let pos = if jd.pos_list.is_empty() { None } else { Some(&jd.pos_list[sd % jd.pos_list.len()]) };
                            let mut b0 = jd.b0.clone();
                            if let Some(p) = pos {
                                for (i, u) in b0.units.iter_mut().enumerate() {
                                    if let Some(&cell) = p.get(i) { u.2 = ((cell / 7) as i32, (cell % 7) as i32); }
                                }
                            }
                            let seed = jd.seed_base.wrapping_add(sd as u64 * 7919);
                            w.cfg = cfg.clone();
                            w.reset_with_cfg(&b0, &jd.b1, seed);
                            let (win, _sec, a0, a1, _hpd) = w.run_fight(seed);
                            if win == 0 { wsum += 1.0; wdraw += 1.0; } else if win < 0 { wdraw += 0.5; }
                            msum += (a0 - a1) as f32 / 10.0;
                        }
                        *out[k].lock().unwrap() = Some((wsum / n, msum / n));
                    }
                });
            }
        });
        let mut pairs = Vec::new(); let mut groups: std::collections::HashMap<String, Vec<(f32, f32, f32)>> = std::collections::HashMap::new();
        for (k, jd) in jobs.iter().enumerate() {
            let (fw, fm) = out[k].lock().unwrap().unwrap();
            pairs.push((jd.ew, fw, jd.em, fm));
            groups.entry(jd.group.clone()).or_default().push((fw, fm, jd.em));
        }
        let mut spm = 0.0; let mut ng = 0;
        for (_, v) in &groups {
            if v.len() < 8 { continue; }
            let ys: Vec<f32> = v.iter().map(|x| x.1).collect();
            let xs: Vec<f32> = v.iter().map(|x| x.2).collect();
            spm += spearman(&xs, &ys); ng += 1;
        }
        out_sets.push(serde_json::json!({"pairs": pairs.iter().map(|p| serde_json::json!([p.0, p.1, p.2, p.3])).collect::<Vec<_>>(), "spm_ge8": if ng > 0 { spm / ng as f32 } else { 0.0 }, "n_groups": ng}));
    }
    serde_json::json!({"params": pv, "sets": out_sets})
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = Data::load(&std::fs::read_to_string(std::env::var("FAST_DATA").unwrap()).unwrap());
    let sep = args.iter().position(|a| a == "--").unwrap();
    let params_file = args[sep + 1].clone();
    let threads: usize = args.get(sep + 2).and_then(|s| s.parse().ok()).unwrap_or(8);
    let mut datasets: Vec<(Vec<JobData>, String)> = Vec::new();
    let mut i = 1;
    while i + 1 < sep {
        let gt = load_gt(&args[i + 1]);
        datasets.push((build_jobs(&data, &args[i], &gt), format!("set{}", datasets.len())));
        i += 2;
    }
    let params_list: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(&params_file).unwrap()).unwrap();
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<serde_json::Value>>> = (0..params_list.len()).map(|_| Mutex::new(None)).collect();
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let data = &data; let datasets = &datasets; let params_list = &params_list; let results = &results; let next = &next;
            s.spawn(move || {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= params_list.len() { break; }
                    *results[k].lock().unwrap() = Some(run_one_param(data, datasets, &params_list[k], 1));
                }
            });
        }
    });
    eprintln!("CALIB SIM {} configs in {:.2}s", params_list.len(), t0.elapsed().as_secs_f64());
    let arr: Vec<serde_json::Value> = results.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect();
    println!("{}", serde_json::to_string(&arr).unwrap());
}
