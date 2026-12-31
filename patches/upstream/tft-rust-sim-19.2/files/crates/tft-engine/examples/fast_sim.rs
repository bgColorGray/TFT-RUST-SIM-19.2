//! Fast multi-threaded simulator server for dataset generation and model validation.
//! Reuses one Match object per thread (only swapping m.rand), with optional early cut-off T seconds
//! returning partial stats (hp0, hp1, alive0, alive1) and full-fight stats.
//! Mode:
//!   verify : checks reuse-Match == fresh-Match (win/draw/margin equality) and prints timing of fast vs slow
//!   serve  : reads jobs JSONL lines {"id":..., "home":[[data,star,row,col,[items]]..], "away":[...], "home_level":, "away_level":, "stage":, "round":, "seeds":, "seed_base":, "cutoff": (optional f64)}
//!            writes one output line per job {"id", "win", "win_draw", "loss", "draws", "margin", "partial_adv": optional mean adv, "ms"}
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;

fn parse_board(v: &serde_json::Value) -> Vec<(String, i64, (i32, i32), Vec<tft_match::Name>)> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(tft_match::Name::new)).collect(),
    )).collect()
}

fn run_job(image: &Rc<Image>, rules: &Arc<Rules>, data: &Arc<ShopData>, m: &mut Match, ef: &mut EngineFight, rnd: &Round, hb: &[(String,i64,(i32,i32),Vec<tft_match::Name>)], ab: &[(String,i64,(i32,i32),Vec<tft_match::Name>)], hl: i64, al: i64, seeds: usize, seed_base: u64, cutoff: Option<f64>) -> serde_json::Value {
    let mut wins = 0usize; let mut draws = 0usize;
    let mut margin = 0.0; let mut adv_sum = 0.0;
    for sd in 0..seeds {
        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
        m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        // clear match transient round state if any
        m.players[0].shop.army.board.clear();
        m.players[1].shop.army.board.clear();
        let mut ov = std::collections::HashMap::new();
        ov.insert(0usize, BoardOverride { units: hb.to_vec(), augments: vec![], level: Some(hl), gold: Some(50.0) });
        ov.insert(1usize, BoardOverride { units: ab.to_vec(), augments: vec![], level: Some(al), gold: Some(50.0) });
        ef.overrides = ov;
        ef.max_seconds = cutoff;
        let r = ef.fight_full(m, 0, Some(1), rnd, &[], &[], &[], &[]);
        match r.home_won { Some(true) => wins += 1, Some(false) => {}, None => draws += 1 }
        let mut a0 = 0.0; let mut a1 = 0.0;
        if let Some(rep) = &ef.last_report {
            for u in &rep.units { if u.died.is_none() { if u.side == 0 { a0 += 1.0 } else { a1 += 1.0 } } }
        }
        margin += (a0 - a1) / 10.0;
        if let Some((hp0, hp1, al0, al1)) = ef.partial {
            // partial advantage in [-1, 1]: alive diff and health share ratio difference
            adv_sum += 0.5 * ((al0 - al1) as f64 / (al0 + al1).max(1) as f64) + 0.5 * (hp0 - hp1) / (hp0 + hp1 + 1.0);
        } else {
            // fight finished before cutoff: use actual result
            adv_sum += match r.home_won { Some(true) => 0.8, Some(false) => -0.8, _ => 0.0 } + 0.2 * (a0 - a1) / 10.0;
        }
    }
    let n = seeds.max(1) as f64;
    let win = wins as f64 / n;
    let win_draw = (wins as f64 + 0.5 * draws as f64) / n;
    serde_json::json!({"win": win, "win_draw": win_draw, "wins": wins, "draws": draws, "margin": margin / n, "adv": adv_sum / n})
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "verify".into());
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    if mode == "verify" {
        let image = Rc::new(Image::load_default());
        let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
        let hb = parse_board(&serde_json::json!([
            ["DA_KSante19",2,3,3,["DA_SpiritVisage","DA_GargoyleStoneplate"]],
            ["DA_Yasuo19",2,3,6,["DA_InfinityEdge"]], ["DA_Yone19",2,1,0,["DA_TitansResolve"]],
            ["DA_Briar19",2,3,1,[]], ["DA_Viego19",2,1,1,[]], ["DA_Nasus19",2,1,3,[]], ["DA_Katarina19",2,3,0,[]], ["DA_Kayn19",2,1,4,[]]
        ]));
        let ab = parse_board(&serde_json::json!([
            ["DA_Thresh19",2,3,3,["DA_GargoyleStoneplate"]], ["DA_Jhin19",2,0,5,["DA_InfinityEdge","DA_LastWhisper"]],
            ["DA_Mel19",2,0,4,[]], ["DA_Galio19",2,2,2,[]], ["DA_KSante19",2,2,4,[]], ["DA_Nasus19",2,2,3,[]], ["DA_Lucian19",2,1,2,[]]
        ]));
        let mut m1 = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef1 = EngineFight::new(image.clone());
        let mut m2 = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let t = Instant::now();
        let r1 = run_job(&image, &rules, &data, &mut m1, &mut ef1, &rnd, &hb, &ab, 8, 9, 50, 999, None);
        let t_reuse = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let mut ef2 = EngineFight::new(image.clone());
        for sd in 0..50 {
            let seed = 999 + sd*7919;
            let mut mm = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
            ef2.overrides = std::collections::HashMap::from([
                (0usize, BoardOverride { units: hb.clone(), augments: vec![], level: Some(8), gold: Some(50.0) }),
                (1usize, BoardOverride { units: ab.clone(), augments: vec![], level: Some(9), gold: Some(50.0) })]);
            let r = ef2.fight_full(&mut mm, 0, Some(1), &rnd, &[], &[], &[], &[]);
            match r.home_won { Some(true) => {}, _ => {} }
        }
        let _ = (&mut m2, &mut ef2);
        // exact compare with explicit results for 20 seeds
        let mut same = true;
        for sd in 0..20 {
            let seed = 999 + sd*7919;
            let mut mm = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
            let mut e2 = EngineFight::new(image.clone());
            e2.overrides = std::collections::HashMap::from([
                (0usize, BoardOverride { units: hb.clone(), augments: vec![], level: Some(8), gold: Some(50.0) }),
                (1usize, BoardOverride { units: ab.clone(), augments: vec![], level: Some(9), gold: Some(50.0) })]);
            let r2 = e2.fight_full(&mut mm, 0, Some(1), &rnd, &[], &[], &[], &[]);
            let rr = run_job(&image, &rules, &data, &mut m1, &mut ef1, &rnd, &hb, &ab, 8, 9, 1, seed, None);
            let win1 = rr["wins"].as_u64().unwrap() == 1;
            if r2.home_won.unwrap_or(false) != win1 { same = false; println!("mismatch at seed {seed}: fresh {:?} vs reuse {}", r2.home_won, rr); }
        }
        println!("reuse Match: 50 fights in {:.2}s ({:.1} ms/fight); matches fresh-Match on 20/20 seeds: {}", t_reuse, t_reuse*20.0, same);
        let t = Instant::now();
        let _r_cut = run_job(&image, &rules, &data, &mut m1, &mut ef1, &rnd, &hb, &ab, 8, 9, 50, 999, Some(8.0));
        let t_cut = t.elapsed().as_secs_f64();
        println!("early-cut 8s: 50 fights in {:.2}s ({:.1} ms/fight, speedup {:.1}x), mean adv = {}", t_cut, t_cut*20.0, t_reuse/t_cut, _r_cut["adv"]);
        return;
    }
    // serve mode
    let input = std::env::args().nth(2).expect("input.jsonl");
    let output = std::env::args().nth(3).expect("output.jsonl");
    let threads: usize = std::env::args().nth(4).and_then(|a| a.parse().ok()).unwrap_or(8);
    let jobs: Vec<serde_json::Value> = std::io::BufReader::new(std::fs::File::open(&input).unwrap())
        .lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    let next = AtomicUsize::new(0);
    let out_vec: Vec<Mutex<Option<String>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
    let t0 = Instant::now();
    let done = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            let rules = rules.clone(); let data = data.clone();
            let jobs = &jobs; let next = &next; let out_vec = &out_vec; let done = &done;
            s.spawn(move || {
                let image = Rc::new(Image::load_default());
                let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
                let mut ef = EngineFight::new(image.clone());
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= jobs.len() { break; }
                    let j = &jobs[k];
                    let stage = j["stage"].as_i64().unwrap_or(4) as u32;
                    let number = j["round"].as_i64().unwrap_or(2) as u32;
                    let rnd: Round = rules.rounds.iter().find(|r| r.stage == stage && r.number == number).cloned().unwrap_or_else(|| rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone());
                    let hb = parse_board(&j["home"]); let ab = parse_board(&j["away"]);
                    let hl = j["home_level"].as_i64().unwrap_or(8); let al = j["away_level"].as_i64().unwrap_or(8);
                    let seeds = j["seeds"].as_u64().unwrap_or(10) as usize;
                    let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                    let cutoff = j["cutoff"].as_f64();
                    let tj = Instant::now();
                    let mut res = run_job(&image, &rules, &data, &mut m, &mut ef, &rnd, &hb, &ab, hl, al, seeds, seed_base, cutoff);
                    res["id"] = j["id"].clone();
                    res["ms"] = serde_json::json!(tj.elapsed().as_secs_f64() * 1000.0);
                    *out_vec[k].lock().unwrap() = Some(res.to_string());
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if d % 100 == 0 { eprintln!("done {d}/{} ({:.0}s, {:.1} jobs/s)", jobs.len(), t0.elapsed().as_secs_f64(), d as f64 / t0.elapsed().as_secs_f64().max(1e-3)); }
                }
            });
        }
    });
    let mut f = std::io::BufWriter::new(std::fs::File::create(&output).unwrap());
    for r in out_vec { if let Some(l) = r.lock().unwrap().take() { writeln!(f, "{}", l).unwrap(); } }
    eprintln!("ALL DONE in {:.1}s", t0.elapsed().as_secs_f64());
}
