use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules};
use tft_match::shop::ShopData;
use tft_match::Name;

fn main() {
    let rules = std::sync::Arc::new(Rules::load_default());
    let data = std::sync::Arc::new(ShopData::load_default());
    let image = std::rc::Rc::new(Image::load_default());
    let rnd = rules.rounds.iter().find(|r| r.stage == 4 && r.number == 2).unwrap().clone();
    for name in ["DA_Evelynn19", "DA_Locke19", "DA_Briar19", "DA_Kayn19", "DA_Katarina19"] {
        for t in [0.5, 1.0, 2.0] {
            let mut m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
            let mut ef = EngineFight::new(image.clone());
            ef.max_seconds = Some(t);
            ef.trace.clear();
            ef.early_trace = true;
            ef.overrides = std::collections::HashMap::from([
                (0usize, BoardOverride { units: vec![(name.to_string(), 2, (2, 0), vec![])], augments: vec![], level: Some(8), gold: Some(50.0) }),
                (1usize, BoardOverride { units: vec![
                    ("DA_KSante19".into(), 2, (3, 3), vec![]),
                    ("DA_Jinx19".into(), 2, (0, 5), vec![]),
                    ("DA_Jinx19".into(), 2, (0, 1), vec![]),
                ], augments: vec![], level: Some(8), gold: Some(50.0) }),
            ]);
            let r = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
            // Check world log if keep_log: enable keep_log and read positions
            let _ = r;
            ef.keep_log = true;
            m.rand = Box::new(tft_rng::PyRandom::new(1));
            let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
            // Find assassin first target in logs
            let logs = ef.logs.last().cloned().unwrap_or_default();
            let targets: Vec<String> = logs.iter().map(|e| e.to_string()).filter(|s| s.contains("\"e\":\"target\"")).take(6).collect();
            let first_target = targets.join(" || ");
            println!("{} cutoff={} home_won={:?} first_target_log={}", name, t, r.home_won, first_target);
        }
    }
}
