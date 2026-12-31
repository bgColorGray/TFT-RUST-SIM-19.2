use sim_fast::data::Data;
use sim_fast::engine::{BoardSpec, FightConfig, World};
fn main() {
    let data_path = std::env::var("FAST_DATA").unwrap();
    let data = Data::load(&std::fs::read_to_string(&data_path).unwrap());
    let args: Vec<String> = std::env::args().collect();
    let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let pos: Vec<i32> = j["pos_list"][0].as_array().unwrap().iter().map(|x| x.as_i64().unwrap() as i32).collect();
    let mut units = Vec::new();
    for (i, u) in j["home"].as_array().unwrap().iter().enumerate() {
        let cid = data.champ_id(u[0].as_str().unwrap()).unwrap();
        let items = u[4].as_array().unwrap().iter().filter_map(|it| data.item_id(it.as_str().unwrap())).collect();
        units.push((cid, u[1].as_i64().unwrap(), if i < pos.len() { ((pos[i]/7) as i32, (pos[i]%7) as i32) } else { (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32) }, items));
    }
    for u in j["away"].as_array().unwrap() {
        let cid = data.champ_id(u[0].as_str().unwrap()).unwrap();
        let items = u[4].as_array().unwrap().iter().filter_map(|it| data.item_id(it.as_str().unwrap())).collect();
        units.push((cid, u[1].as_i64().unwrap(), (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32), items));
    }
    let b0 = BoardSpec { units: units.iter().filter(|u| {
        // team is decided by index; simpler build directly below
        let _ = u; true
    }).cloned().collect::<Vec<_>>(), level: 8 };
    let _ = b0;
    let b_home = BoardSpec { units: units[..j["home"].as_array().unwrap().len()].to_vec(), level: 8 };
    let b_away = BoardSpec { units: units[j["home"].as_array().unwrap().len()..].to_vec(), level: 9 };
    let mut w = World::new(data.clone(), FightConfig { fps: 20.0, ..FightConfig::default() });
    let mut tot_sec = 0.0; let mut agg = vec![(0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32); w.units.len()];
    // init units once to know names
    w.reset(&b_home, &b_away, 5000000);
    let n = w.units.len();
    let mut acc_dealt = vec![0.0f32; n]; let mut acc_taken = vec![0.0f32; n]; let mut acc_died = vec![0.0f32; n];
    let seeds = 8u64;
    for sd in 0..seeds {
        w.reset(&b_home, &b_away, 5000000 + sd*7919);
        let (win, sec, a0, a1, _) = w.run_fight(5000000 + sd*7919);
        tot_sec += sec;
        for i in 0..w.units.len() { acc_dealt[i] += w.units[i].damage_dealt; acc_taken[i] += w.units[i].taken; if w.units[i].died_t > 0.0 { acc_died[i] += w.units[i].died_t; } else { acc_died[i] += sec; } }
        if sd == 0 {
                for u in &w.units {
                    if u.team == 0 && (data.champs[u.c as usize].key == "DA_Yasuo19" || data.champs[u.c as usize].key == "DA_Yone19") {
                        println!("seed0 {}: casts={} end_cell=({},{}) hp={:.0}/{:.0} mana={:.0} as_bonus={:.2} dmg_amp={:.2} omni={:.2}", data.champs[u.c as usize].key, u.cast_count, u.r, u.col, u.hp, u.max_hp, u.mana, u.as_bonus, u.dmg_amp, u.omnivamp);
                    }
                }
            }
            println!("seed {}: win={} sec={:.1} a0={} a1={}", sd, win, sec, a0, a1);
    }
    for i in 0..n {
        let cd = &data.champs[w.units[i].c as usize];
        println!("team={} {:14} dealt={:6.0} taken={:6.0} casts={} AA={} in_rng_t={:.1}s", w.units[i].team, cd.name_en, acc_dealt[i]/seeds as f32, acc_taken[i]/seeds as f32, w.units[i].cast_count, w.units[i].aa_cnt, w.units[i].in_rng_t);
    }
    let _ = (tot_sec, agg);
}
