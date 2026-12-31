//! Use the match's real fight path (EngineFight::fight_full) with two custom boards (BoardOverride) on player 0 vs player 1.
//! Input JSON: {"stage":4,"round":2,"home":[[data,star,row,col,[items]]...], "away":[...], "home_level":7, "away_level":7}
use std::rc::Rc;
use std::sync::Arc;
use tft_engine::image::Image;
use tft_engine::engine_match::BoardOverride;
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
    let path = std::env::args().nth(1).expect("case.json");
    let n: usize = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(30);
    let c: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let image = Rc::new(Image::load_default());
    let hb = parse_board(&c["home"]);
    let ab = parse_board(&c["away"]);
    let hl = c["home_level"].as_i64().unwrap_or(7);
    let al = c["away_level"].as_i64().unwrap_or(7);
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == c["stage"].as_i64().unwrap_or(4) as u32 && r.number == c["round"].as_i64().unwrap_or(2) as u32).cloned().unwrap_or_else(|| rules.rounds.iter().find(|r| r.kind == "Combat" && r.planning).cloned().unwrap());
    let mut w = [0usize; 3];
    let t = std::time::Instant::now();
    for k in 0..n {
        let seed = 1_000_003u64.wrapping_add(k as u64);
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
        let mut ef = tft_engine::engine_match::EngineFight::new(image.clone());
        let mut ov = std::collections::HashMap::new();
        ov.insert(0usize, BoardOverride { units: hb.clone(), augments: vec![], level: Some(hl), gold: Some(50.0) });
        ov.insert(1usize, BoardOverride { units: ab.clone(), augments: vec![], level: Some(al), gold: Some(50.0) });
        ef.overrides = ov;
        let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
        if k < 2 {
            if let Some(rep) = &ef.last_report {
                eprintln!("seed {}: seconds {:.2}, units {:?}", k, rep.seconds, rep.units.iter().map(|u| (u.side, u.data.as_str(), u.dealt, u.taken, u.died)).collect::<Vec<_>>());
            }
            eprintln!("result: home_left {:?} away_left {:?}", r.home_left, r.home_left);
        }
        match r.home_won { Some(true) => w[0] += 1, Some(false) => w[1] += 1, _ => w[2] += 1 }
    }
    let dt = t.elapsed().as_secs_f64();
    println!("match-path N={n}: home {} away {} draw {} (wall {:.2}s, {:.1} fights/s)", w[0], w[1], w[2], dt, n as f64 / dt.max(1e-9));
}
