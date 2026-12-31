//! Test: on 300 diverse placements of yasuo vs jhin, compare partial health-ratio at T=4,6,8,10s
//! (run once per seed on separate instances? Simpler: run partial per seed & full per seed) against true win rate.
use std::rc::Rc;
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use std::sync::Arc;

fn parse_items(s: &str) -> Vec<tft_match::Name> {
    if s.is_empty() { return vec![]; }
    s.split(';').filter(|x| !x.is_empty()).map(tft_match::Name::new).collect()
}
fn read_board(v: &serde_json::Value) -> Vec<(String, i64, (i32, i32), Vec<tft_match::Name>)> {
    v.as_array().unwrap().iter().map(|u| (
        u[0].as_str().unwrap().to_string(), u[1].as_i64().unwrap(),
        (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32),
        parse_items(u[4].as_str().unwrap_or("")),
    )).collect()
}

fn main() {
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    // generate 120 diverse placements (same home pool, varied positions around & far from known good)
    let mut seed_x = 88172645463325252u64;
    let mut next_u = || -> f64 { seed_x ^= seed_x << 13; seed_x ^= seed_x >> 7; seed_x ^= seed_x << 17; (seed_x >> 11) as f64 / (1u64 << 53) as f64 };
    let home_tmpl: Vec<(&str, i64, &str)> = vec![
        ("DA_KSante19",2,"DA_SpiritVisage;DA_GargoyleStoneplate;DA_Evenshroud"),
        ("DA_Yasuo19",2,"DA_Bloodthirster;DA_TitansResolve;DA_GiantSlayer"),
        ("DA_Yone19",2,"DA_Bloodthirster;DA_TitansResolve;DA_SteraksGage"),
        ("DA_Briar19",2,""), ("DA_Viego19",2,""), ("DA_Nasus19",2,""), ("DA_Katarina19",2,""), ("DA_Kayn19",2,""),
    ];
    let away_tmpl: Vec<(&str, i64, &str, (i32,i32))> = vec![
        ("DA_Thresh19",2,"DA_GargoyleStoneplate;DA_SpiritVisage;DA_Crownguard",(3,3)),
        ("DA_Jhin19",2,"DA_InfinityEdge;DA_LastWhisper;DA_Deathblade",(0,5)),
        ("DA_Vladimir19",1,"DA_Morellonomicon;DA_BlueBuff;DA_AdaptiveHelm",(0,2)),
        ("DA_Mel19",2,"DA_Morellonomicon;DA_VoidStaff;DA_SpearOfShojin",(0,4)),
        ("DA_Galio19",2,"",(2,2)), ("DA_KSante19",2,"",(2,4)), ("DA_Nasus19",2,"",(2,3)),
        ("DA_Lucian19",2,"",(1,2)), ("DA_Smeech19",1,"DA_Hitmaker19_Emblem",(2,1)),
    ];
    let mut away_v = serde_json::Value::Null;
    away_v = serde_json::json!(away_tmpl.iter().map(|(d,s,it,c)| serde_json::json!([d,s,c.0,c.1,it])).collect::<Vec<_>>());
    let away_b = read_board(&away_v);

    // 120 positions: mix random prior + perturbations around a known strong anchor
    let anchor = [(2,1),(3,6),(1,0),(3,1),(1,1),(1,3),(3,0),(1,4)];
    let mut cands: Vec<[(i32,i32);8]> = Vec::new();
    cands.push(anchor);
    while cands.len() < 120 {
        let mut pos = [(0i32,0i32);8];
        let mut used = std::collections::HashSet::new();
        for i in 0..8 {
            let r = (next_u()*4.0) as i32; let c = (next_u()*7.0) as i32;
            if !used.contains(&(r,c)) { pos[i]=(r,c); used.insert((r,c)); }
        }
        // half perturbed from anchor, half fresh
        if cands.len() % 2 == 0 {
            let mut p = anchor; let mut u2: std::collections::HashSet<(i32,i32)> = p.into_iter().collect();
            let nmut = 1 + (next_u()*3.0) as usize;
            for _ in 0..nmut { let i = (next_u()*8.0) as usize; u2.remove(&p[i]); loop { let cell = ((next_u()*4.0) as i32,(next_u()*7.0) as i32); if !u2.contains(&cell) { p[i]=cell; u2.insert(cell); break; } } }
            pos = p;
        }
        cands.push(pos);
    }

    let cutoffs = [4.0, 6.0, 8.0, 10.0, 12.0];
    let n_seeds = 10;
    let cut_offsets = [0usize; 0];
    let _ = cut_offsets;
    // For each candidate, for 10 seeds: run full fight (truth), and run partial at each cutoff (using partial returned)
    // That's expensive; instead run partial fights sequentially with cutoffs 4,6,8,10,12 on fresh EngineFights each time only for 40 candidates to measure AUC/corr.
    let t = Instant::now();
    let mut truth = Vec::new(); let mut partial_scores: Vec<Vec<f64>> = vec![Vec::new(); cutoffs.len()];
    for (idx, pos) in cands.iter().enumerate() {
        let mut wins = 0.0;
        let mut pscore: Vec<f64> = vec![0.0; cutoffs.len()];
        for sd in 0..n_seeds {
            let seed = 1_000_003 + (sd as u64)*7919;
            let home_vec: Vec<(String,i64,(i32,i32),Vec<tft_match::Name>)> = home_tmpl.iter().enumerate().map(|(i,(d,s,it))| (d.to_string(), *s, pos[i], parse_items(it))).collect();
            let mut ov_full = std::collections::HashMap::new();
            ov_full.insert(0usize, BoardOverride { units: home_vec.clone(), augments: vec![], level: Some(8), gold: Some(50.0) });
            ov_full.insert(1usize, BoardOverride { units: away_b.clone(), augments: vec![], level: Some(9), gold: Some(50.0) });
            let image = Rc::new(Image::load_default());
            // run full once
            let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
            let mut ef = EngineFight::new(image.clone()); ef.overrides = ov_full.clone();
            let r = ef.fight_full(&mut m, 0, Some(1), &rnd_stage(), &[], &[], &[], &[]);
            wins += match r.home_won { Some(true) => 1.0, Some(false) => 0.0, None => 0.5 };
            // run each cutoff
            for (ci, &cut) in cutoffs.iter().enumerate() {
                let mut m2 = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
                let mut ef2 = EngineFight::new(image.clone()); ef2.overrides = ov_full.clone(); ef2.max_seconds = Some(cut);
                let _ = ef2.fight_full(&mut m2, 0, Some(1), &rnd_stage(), &[], &[], &[], &[]);
                if let Some((hp0, hp1, a0, a1)) = ef2.partial {
                    // score = normalized advantage: alive diff + hp share
                    pscore[ci] += (a0 - a1) as f64 * 10.0 + (hp0 - hp1).ln_1p().max(0.0) * (hp0 / (hp0+hp1+1.0) - 0.5) * 20.0 + (hp0 - hp1) / (hp0 + hp1).max(1.0) * 20.0;
                }
            }
        }
        let tw = wins / n_seeds as f64;
        truth.push(tw);
        for ci in 0..cutoffs.len() { partial_scores[ci].push(pscore[ci] / n_seeds as f64); }
        if idx % 40 == 0 { eprintln!("cand {idx}/120 elapsed {:.0}s", t.elapsed().as_secs_f64()); }
    }
    println!("done 120 cands x {} seeds (full + {} cutoffs) in {:.0}s", n_seeds, cutoffs.len(), t.elapsed().as_secs_f64());
    for (ci, &cut) in cutoffs.iter().enumerate() {
        let rho = spearman(&partial_scores[ci], &truth);
        // Top-1 hit by partial score vs truth
        let best_p = (0..120).max_by(|&a,&b| partial_scores[ci][a].partial_cmp(&partial_scores[ci][b]).unwrap()).unwrap();
        // rank correlation on pairs with |truth diff| > 0.2
        let mut agree=0u32; let mut tot=0u32;
        for i in 0..120 { for j in i+1..120 {
            if (truth[i]-truth[j]).abs() > 0.2 {
                tot += 1;
                if (partial_scores[ci][i] > partial_scores[ci][j]) == (truth[i] > truth[j]) { agree += 1; }
            }
        } }
        println!("cutoff {cut:.0}s: Spearman(partial_score, full_winrate) = {rho:.3}; pair agreement (gap>0.2) = {agree}/{tot} ({:.1}%); partial-best full_winrate = {:.2}", 100.0*agree as f64/tot.max(1) as f64, truth[best_p]);
    }
}

fn rnd_stage() -> Round {
    let rules = Rules::load_default();
    rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).cloned().unwrap()
}
fn ranks(xs: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..xs.len()).collect();
    idx.sort_by(|&a,&b| xs[a].partial_cmp(&xs[b]).unwrap());
    let mut r = vec![0.0; xs.len()]; let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j+1 < idx.len() && xs[idx[j+1]] == xs[idx[i]] { j += 1; }
        for k in i..=j { r[idx[k]] = (i+j) as f64/2.0 + 1.0; }
        i = j+1;
    }
    r
}
fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64; let ma = a.iter().sum::<f64>()/n; let mb = b.iter().sum::<f64>()/n;
    let num: f64 = a.iter().zip(b).map(|(x,y)| (x-ma)*(y-mb)).sum();
    let da: f64 = a.iter().map(|x| (x-ma)*(x-ma)).sum::<f64>().sqrt();
    let db: f64 = b.iter().map(|y| (y-mb)*(y-mb)).sum::<f64>().sqrt();
    if da==0.0 || db==0.0 { 0.0 } else { num/(da*db) }
}
fn spearman(a: &[f64], b: &[f64]) -> f64 { pearson(&ranks(a), &ranks(b)) }
