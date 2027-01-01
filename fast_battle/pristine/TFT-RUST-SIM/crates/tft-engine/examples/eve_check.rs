use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules};
use tft_match::shop::ShopData;

fn main() {
    let rules = std::sync::Arc::new(Rules::load_default());
    let data = std::sync::Arc::new(ShopData::load_default());
    let image = std::rc::Rc::new(Image::load_default());
    let rnd = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
    let mut ef = EngineFight::new(image);
    ef.keep_log = true;
    ef.overrides = std::collections::HashMap::from([
        (0usize, BoardOverride { units: vec![("DA_Evelynn19".into(), 2, (2, 0), vec![])], augments: vec![], level: Some(8), gold: Some(50.0) }),
        (1usize, BoardOverride { units: vec![
            ("DA_KSante19".into(), 2, (3, 3), vec![]),
            ("DA_Jinx19".into(), 2, (0, 5), vec![]),
            ("DA_Jinx19".into(), 2, (0, 1), vec![]),
        ], augments: vec![], level: Some(8), gold: Some(50.0) }),
    ]);
    let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
    println!("win={:?} sec={}", r.home_won, ef.last_report.as_ref().map(|x| x.seconds).unwrap_or(0.0));
    let logs = ef.logs.last().cloned().unwrap_or_default();
    let mut count = 0;
    for e in logs {
        let s = e.to_string();
        if s.contains("target") || s.contains("position") || s.contains("coord") || s.contains("move") {
            if count < 20 { println!("{}", s.chars().take(200).collect::<String>()); count += 1; }
        }
    }
}
