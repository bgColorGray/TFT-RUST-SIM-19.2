//! Measure memory churn per fight and thread scaling at fixed fight length (avoid stragglers).
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_engine::pool_alloc::{CHUNKS, RETURNED};
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;

fn main() {
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let image = Rc::new(Image::load_default());
    let rnd: Round = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    let hb: Vec<(String,i64,(i32,i32),Vec<tft_match::Name>)> = vec![
        ("DA_KSante19".into(),2,(3,3),vec![]),("DA_Yasuo19".into(),2,(3,6),vec![]),("DA_Yone19".into(),2,(1,0),vec![]),
        ("DA_Briar19".into(),2,(3,1),vec![]),("DA_Viego19".into(),2,(1,1),vec![]),("DA_Nasus19".into(),2,(1,3),vec![]),
        ("DA_Katarina19".into(),2,(3,0),vec![]),("DA_Kayn19".into(),2,(1,4),vec![])];
    let ab: Vec<(String,i64,(i32,i32),Vec<tft_match::Name>)> = vec![
        ("DA_Thresh19".into(),2,(3,3),vec![]),("DA_Jhin19".into(),2,(0,5),vec![]),("DA_Mel19".into(),2,(0,4),vec![]),
        ("DA_Galio19".into(),2,(2,2),vec![]),("DA_KSante19".into(),2,(2,4),vec![]),("DA_Nasus19".into(),2,(2,3),vec![]),
        ("DA_Lucian19".into(),2,(1,2),vec![])];
    // chunks of 1MB carved from system (small classes) — measure delta CHUNKS over 30 fights
    let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
    let mut ef = EngineFight::new(image.clone());
    let ov = std::collections::HashMap::from([
        (0usize, BoardOverride{units:hb.clone(), augments:vec![], level:Some(8), gold:Some(50.0)}),
        (1usize, BoardOverride{units:ab.clone(), augments:vec![], level:Some(9), gold:Some(50.0)})]);
    ef.overrides = ov;
    for _ in 0..5 { m.rand = Box::new(tft_rng::PyRandom::new(1)); let _ = ef.fight_full(&mut m,0,Some(1),&rnd,&[],&[],&[],&[]); }
    let c0 = CHUNKS.load(Ordering::Relaxed);
    let t = Instant::now();
    for _ in 0..30 { m.rand = Box::new(tft_rng::PyRandom::new(2)); let _ = ef.fight_full(&mut m,0,Some(1),&rnd,&[],&[],&[],&[]); }
    let dt = t.elapsed().as_secs_f64();
    let dc = CHUNKS.load(Ordering::Relaxed) - c0;
    println!("fixed-board reuse: {:.1} ms/fight; {dc} x 1MiB new chunks over 30 fights (~{} MB/fight new chunk carve)", dt*1000.0/30.0, dc/30);

    // thread scaling on this fixed (medium-length) board, reusing ef struct & m per thread
    for nt in [1usize, 2, 4, 6, 8, 12] {
        let rules = rules.clone(); let data = data.clone(); let rnd = rnd.clone();
        let hb = hb.clone(); let ab = ab.clone();
        let t = Instant::now();
        let total = 8u64 * 12; // each thread runs 8*12/nt fights => scaled total so each thread does fixed 60 fights? Better: fixed work per thread
        let _ = total;
        let done = AtomicU64::new(0);
        std::thread::scope(|s| {
            for tid in 0..nt {
                let (rules, data, rnd, hb, ab) = (rules.clone(), data.clone(), rnd.clone(), hb.clone(), ab.clone());
                let done = &done;
                s.spawn(move || {
                    let image = Rc::new(Image::load_default());
                    let mut m = Match::new(rules, data, Box::new(tft_rng::PyRandom::new(1)), 8);
                    let mut ef = EngineFight::new(image);
                    ef.overrides = std::collections::HashMap::from([
                        (0usize, BoardOverride{units:hb, augments:vec![], level:Some(8), gold:Some(50.0)}),
                        (1usize, BoardOverride{units:ab, augments:vec![], level:Some(9), gold:Some(50.0)})]);
                    for i in 0..30 {
                        m.rand = Box::new(tft_rng::PyRandom::new((1000 + (i as u64)*17 + tid as u64*3) as u128));
                        let _ = ef.fight_full(&mut m,0,Some(1),&rnd,&[],&[],&[],&[]);
                    }
                    done.fetch_add(30, Ordering::Relaxed);
                });
            }
        });
        let dt = t.elapsed().as_secs_f64();
        let n = done.load(Ordering::Relaxed) as f64;
        println!("threads {nt:2} ({:.0} fights): wall {:.2}s -> {:.1} fights/s (per-fight effective {:.1} ms)", n, dt, n/dt, dt*1000.0/n);
    }
}
