//! Multi-threaded evaluator on the real match path (EngineFight + BoardOverride), image loaded once per worker.
//! Input: JSONL where each line is {"id":"...", "stage":4, "round":2, "home":[[data,star,row,col,[items]]..], "away":[...], "home_level":8, "away_level":8, "seeds":30}
//! Output: JSONL {"id", "win": fraction over seeds, "win_draw": (win+0.5*draw)/seeds, "hp_diff": mean signed surviving units+hp share, "wins", "draws", "n"}
//! Usage: eval_cands INPUT.jsonl OUTPUT.jsonl [THREADS=8]
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Rules, Match, Round};
use tft_match::shop::ShopData;

fn parse_board(v: &serde_json::Value) -> Vec<(String, i64, (i32, i32), Vec<tft_match::Name>)> {
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(tft_match::Name::new)).collect(),
    )).collect()
}

fn main() {
    let input = std::env::args().nth(1).expect("INPUT.jsonl");
    let output = std::env::args().nth(2).expect("OUTPUT.jsonl");
    let threads: usize = std::env::args().nth(3).and_then(|a| a.parse().ok()).unwrap_or(8);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let jobs: Vec<serde_json::Value> = std::io::BufReader::new(std::fs::File::open(&input).unwrap())
        .lines().map(|l| { let t = l.unwrap(); if t.trim().is_empty() { serde_json::Value::Null } else { serde_json::from_str(&t).unwrap() } }).filter(|v| v["id"].is_string()).collect();
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<String>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
    let t0 = Instant::now();
    let done = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            let rules = rules.clone(); let data = data.clone();
            let jobs = &jobs; let next = &next; let results = &results; let done = &done;
            s.spawn(move || {
                let image = Rc::new(Image::load_default());
                let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).cloned().unwrap();
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= jobs.len() { break; }
                    let j = &jobs[k];
                    let hb = parse_board(&j["home"]);
                    let ab = parse_board(&j["away"]);
                    let hl = j["home_level"].as_i64().unwrap_or(8);
                    let al = j["away_level"].as_i64().unwrap_or(8);
                    let seeds = j["seeds"].as_u64().unwrap_or(30) as usize;
                    let stage = j["stage"].as_i64().unwrap_or(4) as u32;
                    let number = j["round"].as_i64().unwrap_or(2) as u32;
                    let rnd_j = rules.rounds.iter().find(|r| r.stage == stage && r.number == number).cloned().unwrap_or_else(|| rnd.clone());
                    let mut wins = 0usize; let mut draws = 0usize;
                    let mut hp_margin_sum = 0.0;
                    for sd in 0..seeds {
                        let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
                        let seed = seed_base.wrapping_add((sd as u64).wrapping_mul(7919));
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
                        let mut ef = EngineFight::new(image.clone());
                        let mut ov = std::collections::HashMap::new();
                        ov.insert(0usize, BoardOverride { units: hb.clone(), augments: vec![], level: Some(hl), gold: Some(50.0) });
                        ov.insert(1usize, BoardOverride { units: ab.clone(), augments: vec![], level: Some(al), gold: Some(50.0) });
                        ef.overrides = ov;
                        let r = ef.fight_full(&mut m, 0, Some(1), &rnd_j, &[], &[], &[], &[]);
                        match r.home_won {
                            Some(true) => { wins += 1; }
                            Some(false) => {}
                            None => { draws += 1; }
                        }
                        // signed margin: home units surviving vs away
                        let mut hl_cnt = 0.0; let mut al_cnt = 0.0;
                        if let Some(rep) = &ef.last_report {
                            for u in &rep.units {
                                if u.died.is_none() { if u.side == 0 { hl_cnt += 1.0 } else { al_cnt += 1.0 } }
                            }
                        }
                        hp_margin_sum += (hl_cnt - al_cnt) / 10.0;
                    }
                    let win = wins as f64 / seeds as f64;
                    let win_draw = (wins as f64 + 0.5 * draws as f64) / seeds as f64;
                    let margin = hp_margin_sum / seeds as f64;
                    let id = j["id"].as_str().unwrap_or("");
                    let line = serde_json::json!({"id": id, "win": win, "win_draw": win_draw, "margin": margin, "wins": wins, "draws": draws, "n": seeds}).to_string();
                    *results[k].lock().unwrap() = Some(line);
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if d % 20 == 0 { eprintln!("done {d}/{} ({:.1}s)", jobs.len(), t0.elapsed().as_secs_f64()); }
                }
            });
        }
    });
    let mut f = std::io::BufWriter::new(std::fs::File::create(&output).unwrap());
    for r in results { if let Some(l) = r.lock().unwrap().take() { writeln!(f, "{}", l).unwrap(); } }
    eprintln!("ALL DONE in {:.1}s", t0.elapsed().as_secs_f64());
}
