//! Greedy local-search positioning solver benchmark (common random numbers across candidates per pass).
//! Usage: solver_bench CASE.json [THREADS=1] [SEEDS_PER_EVAL=4] [MAX_PASSES=8] [MODE=greedy|first]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tft_engine::image::Image;
use std::rc::Rc;

type Board = Vec<(i32, i32)>; // positions of home units in world coords

fn score(image: &Rc<Image>, home: &[&serde_json::Value], pos: &Board, away: &serde_json::Value, seeds: &[u64]) -> f64 {
    let mut sc_units = Vec::new();
    for (i, u) in home.iter().enumerate() {
        sc_units.push(serde_json::json!({"key": format!("h{i}"), "data": u[0], "team": 0, "hex": pos[i], "star": u[1], "items": u[4]}));
    }
    for (i, u) in away.as_array().unwrap().iter().enumerate() {
        let r = u[2].as_i64().unwrap(); let c = u[3].as_i64().unwrap();
        sc_units.push(serde_json::json!({"key": format!("a{i}"), "data": u[0], "team": 1, "hex": [7 - r, 6 - c], "star": u[1], "items": u[4]}));
    }
    let sc = serde_json::json!({"id": "TFTPlayerState_1@solve", "stage": 4, "round": 2, "units": sc_units});
    let mut pts = 0.0;
    for &s in seeds {
        let o = tft_engine::fight_play::play(image, &sc, s);
        pts += match o[0].as_i64() { Some(0) => 1.0, None => 0.5, _ => 0.0 };
    }
    pts / seeds.len() as f64
}

fn neighbors(pos: &Board) -> Vec<Board> {
    let mut out = Vec::new();
    let n = pos.len();
    // all pairwise swaps
    for i in 0..n {
        for j in (i + 1)..n {
            let mut p = pos.clone(); p.swap(i, j); out.push(p);
        }
    }
    // small shifts of each unit to free hexes within Manhattan dist 1 (4 hex neighbours on square approx) within home half rows 0..3, cols 0..6
    let occ: std::collections::HashSet<(i32,i32)> = pos.iter().copied().collect();
    for i in 0..n {
        let (r, c) = pos[i];
        for (dr, dc) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let (nr, nc) = (r + dr, c + dc);
            if (0..=3).contains(&nr) && (0..=6).contains(&nc) && !occ.contains(&(nr, nc)) {
                let mut p = pos.clone(); p[i] = (nr, nc); out.push(p);
            }
        }
    }
    out
}

fn eval_batch(image: &Rc<Image>, home: &[&serde_json::Value], cands: &[Board], away: &serde_json::Value, seeds: &[u64], threads: usize) -> Vec<f64> {
    // flatten (cand, seed) tasks and parallelize over all fights
    let tasks: Vec<usize> = (0..cands.len() * seeds.len()).collect();
    let ntasks = tasks.len();
    let next = AtomicUsize::new(0);
    let res: Vec<f64> = std::thread::scope(|s| {
        let mut hs = Vec::new();
        for _ in 0..threads {
            let home = &home; let cands = &cands; let seeds = &seeds; let next = &next; let away = &away;
            hs.push(s.spawn(move || {
                let im = Rc::new(Image::load_default());
                let mut local: Vec<(usize, f64)> = Vec::new();
                loop {
                    let t = next.fetch_add(1, Ordering::Relaxed);
                    if t >= ntasks { break; }
                    let ci = t / seeds.len(); let si = t % seeds.len();
                    let sc_units: Vec<_> = home.iter().enumerate().map(|(i, u)| serde_json::json!({"key": format!("h{i}"), "data": u[0], "team": 0, "hex": cands[ci][i], "star": u[1], "items": u[4]})).collect();
                    let mut units = sc_units;
                    for (i, u) in away.as_array().unwrap().iter().enumerate() {
                        let r = u[2].as_i64().unwrap(); let c = u[3].as_i64().unwrap();
                        units.push(serde_json::json!({"key": format!("a{i}"), "data": u[0], "team": 1, "hex": [7 - r, 6 - c], "star": u[1], "items": u[4]}));
                    }
                    let sc = serde_json::json!({"id": "TFTPlayerState_1@solve", "stage": 4, "round": 2, "units": units});
                    let o = tft_engine::fight_play::play(&im, &sc, seeds[si]);
                    let p = match o[0].as_i64() { Some(0) => 1.0, None => 0.5, _ => 0.0 };
                    local.push((t, p));
                }
                local
            }));
        }
        let mut all = Vec::new();
        for h in hs { all.extend(h.join().unwrap()); }
        all.sort_by_key(|x| x.0);
        all.into_iter().map(|x| x.1).collect()
    });
    (0..cands.len()).map(|ci| res[ci * seeds.len()..(ci + 1) * seeds.len()].iter().sum::<f64>() / seeds.len() as f64).collect()
}

fn true_win(image: &Rc<Image>, home: &[&serde_json::Value], pos: &Board, away: &serde_json::Value) -> f64 {
    (0..200u64).map(|k| score(image, home, pos, away, &[(500_000 + k)])).sum::<f64>() / 200.0
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let threads: usize = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(1);
    let spc: usize = std::env::args().nth(3).and_then(|a| a.parse().ok()).unwrap_or(4);
    let max_passes: usize = std::env::args().nth(4).and_then(|a| a.parse().ok()).unwrap_or(8);
    let mode = std::env::args().nth(5).unwrap_or_else(|| "greedy".into());
    let c: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let home: Vec<&serde_json::Value> = c["home"].as_array().unwrap().iter().collect();
    let away = &c["away"];
    // deliberate BAD start: carries (lux index 3, jinx index 4) put on front row (3,0),(3,6), tanks at back (0,0),(0,3),(0,6)
    let bad: Board = vec![(0,0),(0,3),(0,6),(3,0),(3,6),(1,3),(1,5)];
    let t = Instant::now();
    let im = Rc::new(Image::load_default());
    println!("image load {:.2}s", t.elapsed().as_secs_f64());
    let mut cur = bad.clone();
    let opt_seeds: Vec<u64> = (0..spc as u64).map(|k| 1_000_003 + k * 7_777).collect();
    let init_w = true_win(&im, &home, &cur, away);
    let t0 = Instant::now();
    let mut total_fights = 0usize;
    let mut pass = 0;
    while pass < max_passes {
        pass += 1;
        let mut nbrs = neighbors(&cur);
        let cur_sc = score(&im, &home, &cur, away, &opt_seeds);
        total_fights += spc;
        if mode == "first" {
            // evaluate in random order, accept first neighbor that beats current
            let scores = eval_batch(&im, &home, &nbrs, away, &opt_seeds, threads);
            total_fights += nbrs.len() * spc;
            let mut best_idx = None;
            let mut best_s = cur_sc;
            for (i, s) in scores.into_iter().enumerate() { if s > best_s + 1e-9 { best_s = s; best_idx = Some(i); } }
            match best_idx {
                Some(i) => { cur = nbrs[i].clone(); println!("pass {pass}: score {cur_sc:.2} -> {best_s:.2} (elapsed {:.1}s, fights {total_fights})", t0.elapsed().as_secs_f64()); }
                None => { println!("pass {pass}: local optimum (score {cur_sc:.2})"); break; }
            }
            nbrs.clear();
        } else {
            let scores = eval_batch(&im, &home, &nbrs, away, &opt_seeds, threads);
            total_fights += nbrs.len() * spc;
            let (bi, bs) = scores.into_iter().enumerate().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap();
            if bs > cur_sc + 1e-9 { cur = nbrs[bi].clone(); println!("pass {pass}: score {cur_sc:.2} -> {bs:.2} (elapsed {:.1}s, fights {total_fights})", t0.elapsed().as_secs_f64()); }
            else { println!("pass {pass}: local optimum (score {cur_sc:.2}, best neighbor {bs:.2})"); break; }
        }
    }
    let dt = t0.elapsed().as_secs_f64();
    let fin_w = true_win(&im, &home, &cur, away);
    println!("SUMMARY threads={threads} seeds/eval={spc}: {pass} passes, {total_fights} fights, wall {dt:.1}s; true win(200 held-out seeds): start {init_w:.3} -> final {fin_w:.3}; final pos {:?}", cur);
}
