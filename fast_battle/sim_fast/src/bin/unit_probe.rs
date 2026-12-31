use sim_fast::data::Data;
use sim_fast::engine::{BoardSpec, FightConfig, World};
use std::io::{BufRead, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = Data::load(&std::fs::read_to_string(std::env::var("FAST_DATA").unwrap()).unwrap());
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2]).unwrap());
    for l in std::io::BufReader::new(std::fs::File::open(&args[1]).unwrap()).lines() {
        let j: serde_json::Value = serde_json::from_str(&l.unwrap()).unwrap();
        let hl = j["home_level"].as_i64().unwrap_or(8); let al = j["away_level"].as_i64().unwrap_or(8);
        let seeds = j["seeds"].as_u64().unwrap_or(4) as usize;
        let seed_base = j["seed_base"].as_u64().unwrap_or(1_000_003);
        let mut cfg = FightConfig::default();
        if let Ok(s) = std::env::var("FB_PARAMS") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                if let Some(fps) = v["FB_FPS"].as_f64() { cfg.fps = fps as f32; }
            }
        }
        let mut w = World::new(data.clone(), cfg);
        let make_b = |key: &str, pos_key: Option<&[i32]>| -> BoardSpec {
            let mut units = Vec::new();
            for (i, u) in j[key].as_array().unwrap().iter().enumerate() {
                let cid = data.champ_id(u[0].as_str().unwrap()).unwrap();
                let (r, c) = if let Some(p) = pos_key.filter(|p| i < p.len()) { ((p[i]/7) as i32, (p[i]%7) as i32) } else { (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32) };
                let items = u[4].as_array().unwrap().iter().filter_map(|it| data.item_id(it.as_str().unwrap())).collect();
                units.push((cid, u[1].as_i64().unwrap(), (r, c), items));
            }
            BoardSpec { units, level: if key=="home" { hl } else { al } }
        };
        let pos: Vec<i32> = j["pos_list"][0].as_array().unwrap().iter().map(|x| x.as_i64().unwrap() as i32).collect();
        let b0 = make_b("home", Some(&pos));
        let b1 = make_b("away", None);
        let mut agg: std::collections::HashMap<(u8, String), (f32, f32, f64, usize, f32)> = std::collections::HashMap::new();
        let mut sec_sum = 0.0; let mut wins = 0;
        for sd in 0..seeds {
            w.reset(&b0, &b1, seed_base + sd as u64 * 7919);
            let (win, sec, _a0, _a1, _) = w.run_fight(seed_base + sd as u64 * 7919);
            if win == 0 { wins += 1; }
            sec_sum += sec as f64;
            for u in &w.units {
                let key = (u.team, data.champs[u.c as usize].key.clone());
                let e = agg.entry(key).or_insert((0.0, 0.0, 0.0, 0, 0.0));
                e.0 += u.damage_dealt; e.1 += u.taken;
                e.2 += if u.died_t > 0.0 { u.died_t as f64 } else { sec as f64 };
                e.3 += 1; e.4 += u.cast_count as f32;
            }
        }
        let runs: Vec<serde_json::Value> = (0..seeds).map(|_| {
            let us: Vec<serde_json::Value> = agg.iter().map(|((s, k), (d, t, _, cnt, casts))| {
                serde_json::json!({"side": s, "data": k, "dealt": d / (*cnt as f32), "taken": t / (*cnt as f32), "casts": casts / (*cnt as f32)})
            }).collect();
            serde_json::json!({"win": if wins as f64 / seeds as f64 > 0.5 { Some(true) } else { Some(false) }, "sec": sec_sum / seeds as f64, "units": us})
        }).collect();
        writeln!(out, "{}", serde_json::json!({"id": j["id"], "win": wins as f64 / seeds as f64, "sec": sec_sum / seeds as f64, "runs": runs})).unwrap();
    }
}
