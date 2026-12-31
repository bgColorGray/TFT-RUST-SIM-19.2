//! One whole match on the engine's fights, then the fight statistics (missing natives, errors, timeouts).
use std::rc::Rc;
use std::sync::Arc;
use tft_engine::image::Image;
use tft_match::frame::Rules;
use tft_match::shop::ShopData;

fn main() {
    let seed: u64 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(1);
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let t = std::time::Instant::now();
    let image = Rc::new(Image::load_default());
    println!("image load {:.2}s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let (mut m, mut d, shared): (tft_match::frame::Match, _, _) = tft_engine::driver::new_match(&image, &rules, &data, seed, 8);
    let mut rounds = 0;
    while !m.over { m.play_round(&mut d); rounds += 1; }
    let s = &d.fights.stats;
    println!("1 match: {rounds} rounds, {} fights, {} frames, {:.2}s wall ({} charms)", s.fights, s.frames, t.elapsed().as_secs_f64(), shared.stats.borrow().get("charms bought").copied().unwrap_or(0.0));
    println!("timeouts {}, game_seconds {:.1}, missing {:?}, errors {:?}, no_data {:?}", s.timeouts, s.game_seconds, s.missing, s.errors, s.no_data);
    // final standings
    let mut ps: Vec<(usize, f64, i64)> = m.players.iter().enumerate().map(|(i,p)| (i, p.health, p.place.unwrap_or(0) as i64)).collect();
    ps.sort_by(|a,b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    println!("players: {:?}", ps.iter().map(|x| (x.1, x.2)).collect::<Vec<_>>());
}
