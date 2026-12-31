use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;

fn board(items: &[(&str, i64, (i32,i32), &[&str])]) -> Vec<(String, i64, (i32,i32), Vec<tft_match::Name>)> {
    items.iter().map(|(d,s,c,it)| (d.to_string(), *s, *c, it.iter().map(|x| tft_match::Name::new(*x)).collect())).collect()
}

fn main() {
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let image = Rc::new(Image::load_default());
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).cloned().unwrap();

    // Case A: jhin meta comp vs baseline yasuo comp (8v9)
    let home_a = board(&[
        ("DA_KSante19",2,(3,3),&["DA_SpiritVisage","DA_GargoyleStoneplate","DA_Evenshroud"]),
        ("DA_Yasuo19",2,(2,2),&["DA_Bloodthirster","DA_TitansResolve","DA_GiantSlayer"]),
        ("DA_Yone19",2,(2,4),&["DA_Bloodthirster","DA_TitansResolve","DA_SteraksGage"]),
        ("DA_Briar19",2,(2,3),&[]),
        ("DA_Viego19",2,(2,1),&[]),
        ("DA_Nasus19",2,(2,5),&[]),
        ("DA_Katarina19",2,(3,0),&[]),
        ("DA_Kayn19",2,(3,6),&[]),
    ]);
    let home_best = board(&[
        ("DA_KSante19",2,(2,4),&["DA_SpiritVisage","DA_GargoyleStoneplate","DA_Evenshroud"]),
        ("DA_Yasuo19",2,(3,6),&["DA_Bloodthirster","DA_TitansResolve","DA_GiantSlayer"]),
        ("DA_Yone19",2,(1,0),&["DA_Bloodthirster","DA_TitansResolve","DA_SteraksGage"]),
        ("DA_Briar19",2,(3,1),&[]),
        ("DA_Viego19",2,(1,1),&[]),
        ("DA_Nasus19",2,(1,3),&[]),
        ("DA_Katarina19",2,(3,0),&[]),
        ("DA_Kayn19",2,(1,4),&[]),
    ]);
    let away_a = board(&[
        ("DA_Thresh19",2,(3,3),&["DA_GargoyleStoneplate","DA_SpiritVisage","DA_Crownguard"]),
        ("DA_Jhin19",2,(0,5),&["DA_InfinityEdge","DA_LastWhisper","DA_Deathblade"]),
        ("DA_Vladimir19",1,(0,2),&["DA_Morellonomicon","DA_BlueBuff","DA_AdaptiveHelm"]),
        ("DA_Mel19",2,(0,4),&["DA_Morellonomicon","DA_VoidStaff","DA_SpearOfShojin"]),
        ("DA_Galio19",2,(2,2),&[]),
        ("DA_KSante19",2,(2,4),&[]),
        ("DA_Nasus19",2,(2,3),&[]),
        ("DA_Lucian19",2,(1,2),&[]),
        ("DA_Smeech19",1,(2,1),&["DA_Hitmaker19_Emblem"]),
    ]);

    // 1) Match::new cost alone
    let t=Instant::now();
    for k in 0..200 { let m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(k as u128)), 8); std::hint::black_box(m); }
    println!("Match::new (8 players, shop/pool): {:.2} ms", t.elapsed().as_secs_f64()*1000.0/200.0);

    // 2) Full fight, fresh Match + fresh EngineFight per seed
    for (label, hb) in [("bad baseline (0% win, fast wipe)", &home_a), ("good hc best (100% win)", &home_best)] {
        let mut secs = Vec::new(); let mut wins = 0;
        let t = Instant::now();
        let n = 100;
        for sd in 0..n {
            let seed = 1_000_003 + (sd as u64)*7919;
            let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
            let mut ef = EngineFight::new(image.clone());
            let mut ov = std::collections::HashMap::new();
            ov.insert(0usize, BoardOverride{units: hb.clone(), augments: vec![], level: Some(8), gold: Some(50.0)});
            ov.insert(1usize, BoardOverride{units: away_a.clone(), augments: vec![], level: Some(9), gold: Some(50.0)});
            ef.overrides = ov;
            let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
            if r.home_won == Some(true) { wins += 1; }
            if let Some(rep) = &ef.last_report { secs.push(rep.seconds); }
        }
        let ms = t.elapsed().as_secs_f64()*1000.0/n as f64;
        secs.sort_by(|a,b| a.partial_cmp(b).unwrap());
        println!("{label}: {ms:.2} ms/fight (fresh Match+fresh EngineFight); game-time median {:.1}s, p90 {:.1}s; wins {wins}/{n}", secs[50], secs[90]);
    }

    // 3) Reusing ONE EngineFight struct per thread (avoiding Match::new allocation? still need m for state)
    {
        let t = Instant::now();
        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image.clone());
        let mut ov = std::collections::HashMap::new();
        ov.insert(0usize, BoardOverride{units: home_best.clone(), augments: vec![], level: Some(8), gold: Some(50.0)});
        ov.insert(1usize, BoardOverride{units: away_a.clone(), augments: vec![], level: Some(9), gold: Some(50.0)});
        ef.overrides = ov;
        let n=100;
        for sd in 0..n { m.rand = Box::new(tft_rng::PyRandom::new(sd as u128*7919)); let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]); }
        println!("reuse EngineFight (new World per fight anyway): {:.2} ms/fight", t.elapsed().as_secs_f64()*1000.0/n as f64);
    }

    // 4) Thread scaling 1,2,4,8,10 (contended test: good placement where fights are long)
    static DONE: AtomicU64 = AtomicU64::new(0);
    for nt in [1usize, 2, 4, 8, 12] {
        DONE.store(0, Ordering::Relaxed);
        let t = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..nt {
                let rules = rules.clone(); let data = data.clone();
                let rnd = rnd.clone(); let hb = home_best.clone(); let ab = away_a.clone();
                s.spawn(move || {
                    let image = Rc::new(Image::load_default());
                    let mut local_done = 0u64;
                    let mut ef = EngineFight::new(image);
                    for sd in 0..20usize {
                        let seed = 1_000_003 + (sd as u64)*7919;
                        let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(seed as u128)), 8);
                        let mut ov = std::collections::HashMap::new();
                        ov.insert(0usize, BoardOverride{units: hb.clone(), augments: vec![], level: Some(8), gold: Some(50.0)});
                        ov.insert(1usize, BoardOverride{units: ab.clone(), augments: vec![], level: Some(9), gold: Some(50.0)});
                        ef.overrides = ov;
                        let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
                        local_done += 1;
                    }
                    DONE.fetch_add(local_done, Ordering::Relaxed);
                });
            }
        });
        let dt = t.elapsed().as_secs_f64();
        let cnt = DONE.load(Ordering::Relaxed) as f64;
        println!("threads {nt:2}: {} fights in {:.2}s -> {:.2} ms/fight wall ({:.1} fights/s)", cnt as u64, dt, dt*1000.0/cnt, cnt/dt);
    }
}
