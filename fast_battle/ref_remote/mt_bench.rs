//! Multi-thread scaling + per-seed determinism check on one fight case.
//! Usage: mt_bench CASE.json [THREADS=8] [CANDS=16] [SEEDS_PER_CAND=20]
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tft_engine::image::Image;

fn main() {
    let path = std::env::args().nth(1).expect("case.json");
    let threads: usize = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(8);
    let cands: usize = std::env::args().nth(3).and_then(|a| a.parse().ok()).unwrap_or(16);
    let spc: usize = std::env::args().nth(4).and_then(|a| a.parse().ok()).unwrap_or(20);
    let c: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let to_sc = |home: &serde_json::Value| {
        let mut units = Vec::new();
        for (i, u) in home.as_array().unwrap().iter().enumerate() {
            units.push(serde_json::json!({"key": format!("h{i}"), "data": u[0], "team": 0, "hex": [u[2], u[3]], "star": u[1], "items": u[4]}));
        }
        for (i, u) in c["away"].as_array().unwrap().iter().enumerate() {
            let r = u[2].as_i64().unwrap(); let col = u[3].as_i64().unwrap();
            units.push(serde_json::json!({"key": format!("a{i}"), "data": u[0], "team": 1, "hex": [7 - r, 6 - col], "star": u[1], "items": u[4]}));
        }
        serde_json::json!({"id": "TFTPlayerState_1@bench", "stage": c["stage"], "round": c["round"], "units": units})
    };
    // 1) determinism: same seed run in separate threads vs sequential
    let base = to_sc(&c["home"]);
    let seq: Vec<String> = (0..12u64).map(|k| {
        let im = Rc::new(Image::load_default());
        tft_engine::fight_play::play(&im, &base, 1_000_003 + k).to_string()
    }).collect();
    let par: Vec<String> = std::thread::scope(|s| {
        (0..12u64).map(|k| {
            let b = &base;
            s.spawn(move || { let im = Rc::new(Image::load_default()); tft_engine::fight_play::play(&im, b, 1_000_003 + k).to_string() })
        }).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mismatches = seq.iter().zip(par.iter()).filter(|(a, b)| a != b).count();
    println!("determinism (12 seeds, separate threads vs sequential): mismatches = {mismatches}/12");

    // 2) candidates
    let mut jobs = Vec::new();
    for i in 0..cands {
        let mut h = c["home"].clone();
        h[3][3] = serde_json::json!((i * 3 + 1) % 7);
        h[4][2] = serde_json::json!(i % 2);
        h[4][3] = serde_json::json!((i * 5) % 7);
        jobs.push(to_sc(&h));
    }
    let next = AtomicUsize::new(0);
    let t = Instant::now();
    let res: Vec<Vec<serde_json::Value>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for _ in 0..threads {
            let jobs = &jobs; let next = &next;
            handles.push(s.spawn(move || {
                let image = Rc::new(Image::load_default());
                let mut local: Vec<(usize, Vec<serde_json::Value>)> = Vec::new();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= jobs.len() { break; }
                    let outs = (0..spc as u64).map(|k| tft_engine::fight_play::play(&image, &jobs[i], 1_000_003 + k)).collect();
                    local.push((i, outs));
                }
                local
            }));
        }
        let mut out: Vec<Option<Vec<serde_json::Value>>> = vec![None; jobs.len()];
        for h in handles {
            for (i, o) in h.join().unwrap() { out[i] = Some(o); }
        }
        out.into_iter().map(|x| x.unwrap()).collect()
    });
    let wall = t.elapsed().as_secs_f64();
    let total = cands * spc;
    let mut best_i = 0; let mut best_w = 0;
    let mut win_summary = String::new();
    for (i, outs) in res.iter().enumerate() {
        let w = outs.iter().filter(|o| o[0].as_i64() == Some(0)).count();
        win_summary.push_str(&format!("{w} "));
        if w > best_w { best_w = w; best_i = i; }
    }
    let ms_per_fight = wall * 1000.0 / total as f64;
    println!("{cands} cands x {spc} seeds = {total} fights on {threads} threads: wall {wall:.2}s, {ms_per_fight:.1} ms/fight wall, {:.1} fights/s aggregate", total as f64 / wall);
    println!("  single candidate ({spc} seeds) on ALL {threads} cores ≈ {:.0} ms (parallel across seeds); best cand #{best_i} won {best_w}/{spc}; wins: [{win_summary}]", spc as f64 * ms_per_fight);
}
