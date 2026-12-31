//! Generate expert positioning labels for distillation via per-scenario hill climbing on EngineFight.
//! Input: a spec JSON file {"home": [[data,star,[items]], ...] (ordered slots), "home_level": 8, "n_seeds_search": 8, "budget_cands": 120, "threads": 32,
//!        "scenarios": [{"sc_id":"...", "away": [[data,star,row,col,[items]]...], "away_level":9, "split":"train"|"val"}]}
//! Each thread processes scenarios independently (loads image once per thread).
//! Output JSONL: one line per scenario:
//! {"sc_id", "split", "away": [...], "expert_pos": [[r,c]...], "expert_win_draw": f64, "expert_win": f64, "expert_margin": f64,
//!  "baseline_pos": [[r,c]...], "baseline_win_draw": f64, "baseline_win": f64, "n_evals": int,
//!  "trajectory": [{"pos": [[r,c]..], "win_draw": f64} ...]}  (top candidates from search for pairwise training)
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::rc::Rc;
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;

type BoardRow = (String, i64, (i32, i32), Vec<tft_match::Name>);

fn parse_board(v: &serde_json::Value) -> Vec<BoardRow> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(tft_match::Name::new)).collect(),
    )).collect()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn u(&mut self, n: usize) -> usize { (self.next() % (n as u64)) as usize }
    fn f(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
}

struct Evaluator {
    rules: Arc<Rules>,
    data: Arc<ShopData>,
    image: Rc<Image>,
    m: Match,
    ef: EngineFight,
    rnd: Round,
}
impl Evaluator {
    fn new(rules: &Arc<Rules>, data: &Arc<ShopData>) -> Self {
        let image = Rc::new(Image::load_default());
        let m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let ef = EngineFight::new(image.clone());
        let rnd = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
        Evaluator { rules: rules.clone(), data: data.clone(), image, m, ef, rnd }
    }
    /// Returns (score, win_draw, win, margin)
    fn eval_pos(&mut self, home_t: &[(String, i64, Vec<tft_match::Name>)], away: &[BoardRow], hl: i64, al: i64, pos: &[(i32, i32)], seeds: usize, seed_base: u64) -> (f64, f64, f64, f64) {
        let hb: Vec<BoardRow> = home_t.iter().zip(pos.iter()).map(|((d, s, items), (r, c))| (d.clone(), *s, (*r, *c), items.iter().cloned().collect())).collect();
        let mut wins = 0usize; let mut draws = 0usize; let mut margin = 0.0;
        for sd in 0..seeds {
            let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
            self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
            self.m.players[0].shop.army.board.clear();
            self.m.players[1].shop.army.board.clear();
            self.ef.overrides = std::collections::HashMap::from([
                (0usize, BoardOverride { units: hb.clone(), augments: vec![], level: Some(hl), gold: Some(50.0) }),
                (1usize, BoardOverride { units: away.to_vec(), augments: vec![], level: Some(al), gold: Some(50.0) })]);
            self.ef.max_seconds = None;
            let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &[], &[], &[], &[]);
            match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
            let mut a0 = 0.0; let mut a1 = 0.0;
            if let Some(rep) = &self.ef.last_report {
                for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } }
            }
            margin += (a0 - a1) / 10.0;
        }
        let n = seeds.max(1) as f64;
        let win = wins as f64 / n;
        let wd = (wins as f64 + 0.5 * draws as f64) / n;
        (wd + 0.04 * (margin / n), wd, win, margin / n)
    }
}

fn all_cells() -> Vec<(i32, i32)> { (0..4).flat_map(|r| (0..7).map(move |c| (r, c))).collect() }

fn random_pos(rng: &mut Rng, home_names: &[String]) -> Vec<(i32, i32)> {
    let cells = all_cells();
    if rng.f() < 0.3 {
        let mut idx: Vec<usize> = (0..28).collect();
        for i in (1..idx.len()).rev() { let j = rng.u(i+1); idx.swap(i, j); }
        return idx[..home_names.len()].iter().map(|&k| cells[k]).collect();
    }
    // structured prior: carries (slayer / carry tag heuristic: names containing Yasuo/Yone/Aphelios/Jinx/Lux/Mel/Ahri etc or index of top items?) 
    // Keep simple & general: melee-ish slots (those with < 4 range) put more in front 3/2, others mixed
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for name in home_names {
        let mut cell = (0,0);
        for _ in 0..60 {
            let (r, c) = if name.contains("Yasuo") || name.contains("Yone") || name.contains("Briar") || name.contains("Viego") {
                let r = match rng.u(10) { 0..=3 => 3, 4..=6 => 2, 7..=8 => 1, _ => 0 };
                (r, rng.u(7) as i32)
            } else if name.contains("Kante") || name.contains("Leona") || name.contains("Garen") || name.contains("Thresh") {
                let r = if rng.f() < 0.6 { 3 } else { 2 };
                (r, rng.u(7) as i32)
            } else {
                (rng.u(4) as i32, rng.u(7) as i32)
            };
            if !used.contains(&(r, c)) { cell = (r, c); break; }
            cell = (rng.u(4) as i32, rng.u(7) as i32);
        }
        used.insert(cell);
        out.push(cell);
    }
    out
}

fn mutate_pos(pos: &[(i32, i32)], rng: &mut Rng, carry_indices: &[usize]) -> Vec<(i32, i32)> {
    let mode = rng.u(100);
    let mut p = pos.to_vec();
    if mode < 35 {
        // move one unit (bias toward carries 50% of time)
        let i = if rng.f() < 0.5 && !carry_indices.is_empty() { carry_indices[rng.u(carry_indices.len())] } else { rng.u(p.len()) };
        let mut used: HashSet<(i32,i32)> = p.iter().enumerate().filter(|(k,_)| *k != i).map(|(_,v)| *v).collect();
        for _ in 0..40 {
            let (dr, dc) = match rng.u(3) {
                0 => (rng.u(3) as i32 - 1, 0),
                1 => (0, (rng.u(7) as i32 - 3).clamp(-2, 2)),
                _ => (rng.u(4) as i32 - p[i].0, rng.u(7) as i32 - p[i].1),
            };
            let cell = ((p[i].0 + dr).clamp(0, 3), (p[i].1 + dc).clamp(0, 6));
            if !used.contains(&cell) { p[i] = cell; break; }
        }
    } else if mode < 60 {
        // swap two units' positions
        let i = rng.u(p.len()); let mut j = rng.u(p.len()); if j == i { j = (j + 1) % p.len(); }
        p.swap(i, j);
    } else if mode < 80 {
        // move 2 units
        p = mutate_pos(pos, rng, carry_indices);
        p = mutate_pos(&p, rng, carry_indices);
    } else if mode < 92 {
        // move a carry to a strategic flank spot (swapping with whoever is there)
        let ci = carry_indices[rng.u(carry_indices.len())];
        let spots = [(3,0),(3,6),(2,0),(2,6),(0,0),(0,6),(1,0),(1,6),(3,2),(3,4),(2,2),(2,4),(0,3),(1,3),(3,3)];
        let target = spots[rng.u(spots.len())];
        if let Some(oj) = p.iter().position(|&x| x == target) { p.swap(ci, oj); } else { p[ci] = target; }
    } else {
        // big perturbation of 3-4 units
        for _ in 0..3 { p = mutate_pos(&p, rng, carry_indices); }
    }
    p
}

fn solve_scenario(ev: &mut Evaluator, sc: &serde_json::Value, home_t: &[(String, i64, Vec<tft_match::Name>)], home_names: &[String], carry_indices: &[usize], budget: usize, seeds_s: usize, rng: &mut Rng) -> serde_json::Value {
    let away = parse_board(&sc["away"]);
    let hl = home_t.len().max(1) as i64 + 1; let hl = sc["home_level"].as_i64().unwrap_or(8);
    let al = sc["away_level"].as_i64().unwrap_or(9);
    let mut archive: HashMap<Vec<(i32,i32)>, (f64, f64, f64)> = HashMap::new();
    let mut n_evals = 0usize;
    let default_pos: Vec<(i32,i32)> = (0..home_t.len()).map(|i| (i as i32 % 4, (i * 3 % 7) as i32)).collect();
    // initial batch of 24 diverse candidates + default-like heuristic initial from scenarios if provided
    let mut init_batch = Vec::new();
    if let Some(bp) = sc["baseline_pos"].as_array() {
        let bp: Vec<(i32,i32)> = bp.iter().map(|p| (p[0].as_i64().unwrap() as i32, p[1].as_i64().unwrap() as i32)).collect();
        init_batch.push(bp);
    } else { init_batch.push(default_pos); }
    while init_batch.len() < 24 { init_batch.push(random_pos(rng, home_names)); }
    for p in &init_batch {
        if archive.contains_key(p) { continue; }
        let (sc_v, wd, w, mg) = ev.eval_pos(home_t, &away, hl, al, p, seeds_s, 1_000_003);
        archive.insert(p.clone(), (sc_v, wd, w));
        n_evals += 1;
    }
    // iterate until budget exhausted
    let gens = (budget.saturating_sub(n_evals)) / 16 + 1;
    let mut per_gen = Vec::new();
    for g in 0..gens {
        let mut elites: Vec<_> = archive.iter().collect();
        elites.sort_by(|a, b| b.1.0.partial_cmp(&a.1.0).unwrap_or(std::cmp::Ordering::Equal));
        let parents: Vec<Vec<(i32,i32)>> = elites.iter().take(10).map(|(p, _)| (*p).clone()).collect();
        if parents.is_empty() { break; }
        let mut batch = Vec::new();
        for k in 0..16 {
            if k < 3 {
                batch.push(random_pos(rng, home_names));
            } else {
                let p = &parents[rng.u(parents.len())];
                batch.push(mutate_pos(p, rng, carry_indices));
            }
        }
        let mut seen_b = HashSet::new();
        batch.retain(|p| seen_b.insert(p.clone()));
        // top-1 verification with more seeds at late stages handled outside loop
        let mut stat_batch = Vec::new();
        for p in batch {
            if archive.contains_key(&p) || n_evals >= budget { continue; }
            let (sc_v, wd, w, _mg) = ev.eval_pos(home_t, &away, hl, al, &p, seeds_s, 1_000_003);
            archive.insert(p.clone(), (sc_v, wd, w));
            stat_batch.push((p, wd));
            n_evals += 1;
        }
        per_gen.push(stat_batch);
        let _ = g;
        if n_evals >= budget { break; }
    }
    // take top 6 unique candidates and re-rank with 50 seeds (less noisy truth), seed_base shifted to reduce overfit slightly
    let mut top: Vec<_> = archive.iter().collect();
    top.sort_by(|a, b| b.1.0.partial_cmp(&a.1.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut best_pos = top[0].0.clone();
    let mut best_refined = -1.0f64; let mut best_wd = 0.0; let mut best_w = 0.0; let mut best_mg = 0.0;
    for (p, _) in top.iter().take(4) {
        let (sc_v, wd, w, mg) = ev.eval_pos(home_t, &away, hl, al, p, 20, 500_000_003);
        n_evals += 50;
        if sc_v > best_refined { best_refined = sc_v; best_pos = (*p).clone(); best_wd = wd; best_w = w; best_mg = mg; }
    }
    // also exact baseline on the same 50 seeds
    let base_pos: Vec<(i32,i32)> = if let Some(bp) = sc["baseline_pos"].as_array() {
        bp.iter().map(|p| (p[0].as_i64().unwrap() as i32, p[1].as_i64().unwrap() as i32)).collect()
    } else { (0..home_t.len()).map(|i| (i as i32 % 4, (i * 3 % 7) as i32)).collect() };
    let (_bsc, bwd, bw, _bmg) = ev.eval_pos(home_t, &away, hl, al, &base_pos, 20, 500_000_003);
    n_evals += 50;
    // collect all archive entries as pairwise candidates (re-eval not done, keep their search wd)
    let mut traj: Vec<(&Vec<(i32,i32)>, &(f64,f64,f64))> = archive.iter().collect();
    traj.sort_by(|a,b| b.1.0.partial_cmp(&a.1.0).unwrap_or(std::cmp::Ordering::Equal));
    let traj_json: Vec<_> = traj.iter().map(|(p, v)| serde_json::json!({"pos": p, "win_draw": v.1})).collect();
    serde_json::json!({
        "sc_id": sc["sc_id"], "split": sc["split"], "away": sc["away"], "away_level": al, "home_level": hl,
        "expert_pos": best_pos, "expert_win_draw": best_wd, "expert_win": best_w, "expert_margin": best_mg,
        "baseline_pos": base_pos, "baseline_win_draw": bwd, "baseline_win": bw,
        "n_evals": n_evals, "top_archive": traj_json,
    })
}

fn main() {
    let spec_path = std::env::args().nth(1).expect("spec.json");
    let out_path = std::env::args().nth(2).expect("out.jsonl");
    let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&spec_path).unwrap()).unwrap();
    let threads = spec["threads"].as_u64().unwrap_or(8) as usize;
    let budget = spec["budget_cands"].as_u64().unwrap_or(120) as usize;
    let seeds_s = spec["n_seeds_search"].as_u64().unwrap_or(8) as usize;
    // home template list of (data, star, items)
    let home_raw = spec["home"].as_array().unwrap();
    // NOTE: rewrite clean item parse below
    let home_t: Vec<(String, i64, Vec<tft_match::Name>)> = home_raw.iter().map(|u| (
        u[0].as_str().unwrap().to_string(), u[1].as_i64().unwrap(),
        u[2].as_array().into_iter().flatten().map(|x| tft_match::Name::new(x.as_str().unwrap())).collect()
    )).collect();
    let home_names: Vec<String> = home_t.iter().map(|x| x.0.clone()).collect();
    let carry_indices: Vec<usize> = spec["carry_indices"].as_array().map(|a| a.iter().map(|x| x.as_u64().unwrap() as usize).collect()).unwrap_or_else(|| {
        let mut v: Vec<usize> = home_names.iter().enumerate().filter(|(_, n)| n.contains("Yasuo") || n.contains("Yone")).map(|(i,_)| i).collect();
        if v.is_empty() { v = vec![0,1]; }
        v
    });
    let scenarios = Arc::new(spec["scenarios"].as_array().unwrap().clone());
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<String>>> = scenarios.iter().map(|_| Mutex::new(None)).collect();
    let t0 = Instant::now();
    let done = AtomicUsize::new(0);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    std::thread::scope(|s| {
        for tid in 0..threads {
            let (rules, data, scenarios, results, next, done) = (rules.clone(), data.clone(), &scenarios, &results, &next, &done);
            let (home_t, home_names, carry_indices) = (home_t.clone(), home_names.clone(), carry_indices.clone());
            s.spawn(move || {
                let mut ev = Evaluator::new(&rules, &data);
                let mut rng = Rng(12345 + tid as u64 * 99991);
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= scenarios.len() { break; }
                    let ts = Instant::now();
                    let out = solve_scenario(&mut ev, &scenarios[k], &home_t, &home_names, &carry_indices, budget, seeds_s, &mut rng);
                    *results[k].lock().unwrap() = Some(out.to_string());
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    eprintln!("sc {}/{} {} (scenario {:.0}s, total {:.0}s)", d, scenarios.len(), scenarios[k]["sc_id"].as_str().unwrap_or(""), ts.elapsed().as_secs_f64(), t0.elapsed().as_secs_f64());
                }
            });
        }
    });
    let mut f = std::io::BufWriter::new(std::fs::File::create(&out_path).unwrap());
    for r in results { if let Some(l) = r.lock().unwrap().take() { writeln!(f, "{}", l).unwrap(); } }
    eprintln!("ALL DONE in {:.1}s", t0.elapsed().as_secs_f64());
}
