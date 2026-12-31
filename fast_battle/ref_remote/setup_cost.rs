//! Measure world + unit/equip/trait setup cost vs full fight duration.
use std::rc::Rc;
use std::time::Instant;
use tft_engine::image::Image;
use tft_engine::world::{World, Board};
use tft_engine::units::make_unit;
use tft_engine::traits::setup_traits;
use tft_engine::board::hexdist;

fn main() {
    let image = Rc::new(Image::load_default());
    let home = [
        ("DA_KSante19",2,(3,3)), ("DA_Yasuo19",2,(2,2)), ("DA_Yone19",2,(2,4)), ("DA_Briar19",2,(2,3)),
        ("DA_Viego19",2,(2,1)), ("DA_Nasus19",2,(2,5)), ("DA_Katarina19",2,(3,0)), ("DA_Kayn19",2,(3,6)),
    ];
    let away = [
        ("DA_Thresh19",2,(3,3)), ("DA_Jhin19",2,(0,5)), ("DA_Vladimir19",1,(0,2)), ("DA_Mel19",2,(0,4)),
        ("DA_Galio19",2,(2,2)), ("DA_KSante19",2,(2,4)), ("DA_Nasus19",2,(2,3)), ("DA_Lucian19",2,(1,2)), ("DA_Smeech19",1,(2,1)),
    ];
    // measure building world + units + board + setup_traits (approximating the pure data setup cost)
    let n = 30;
    let t = Instant::now();
    for _ in 0..n {
        let w = World::new(image.clone(), Box::new(tft_rng::PyRandom::new(1)), false);
        let mut units = Vec::new();
        let mut id = 1i64;
        for (d,s,c) in home.iter().chain(away.iter()) {
            let team = if id <= 8 { 0 } else { 1 };
            let a = make_unit(&w, d, team, *c, *s, None, None, id);
            units.push(a); id += 1;
        }
        let b = Board::new(&w, &units, false);
        setup_traits(&w, &b, None);
        std::hint::black_box(b);
    }
    println!("approx setup (World::new + 17 units + traits, no items): {:.1} ms", t.elapsed().as_secs_f64()*1000.0/n as f64);
    let _ = hexdist((0,0),(1,1));
}
