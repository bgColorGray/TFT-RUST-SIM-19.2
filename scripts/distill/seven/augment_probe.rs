//! Diagnostic only. Both sides use the same seven units, only the two
//! confirmed Garen items, and a synthetic 4-2 game state. Never a training label.
use serde_json::{json, Value};
use std::{rc::Rc, sync::Arc};
use tft_engine::{
    engine_match::{BoardOverride, EngineFight},
    image::Image,
};
use tft_match::{
    frame::{Match, Rules},
    shop::ShopData,
    Name,
};

fn main() {
    tft_engine::NO_RAW_POINTERS.store(true, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::args().nth(1).unwrap();
    let input: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let rules = Arc::new(Rules::load_default());
    let data = Arc::new(ShopData::load_default());
    let image = Rc::new(Image::load_default());
    let round = rules
        .rounds
        .iter()
        .find(|r| r.stage == 4 && r.number == 2 && r.matchmade)
        .unwrap();
    let units: Vec<_> = input["home"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            let items = u[4]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| Name::new(s.as_str().unwrap()))
                .collect();
            (
                u[0].as_str().unwrap().to_owned(),
                u[1].as_i64().unwrap(),
                (u[2].as_i64().unwrap() as i32, u[3].as_i64().unwrap() as i32),
                items,
            )
        })
        .collect();
    assert_eq!(units.len(), 7);
    for layout in ["start", "move_garen"] {
        let mut home = units.clone();
        if layout == "move_garen" {
            assert_eq!(home[3].0, "DA_Garen19");
            home[3].2 = (0, 6);
        }
        assert_eq!(
            home.iter()
                .map(|u| u.2)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            7
        );
        for i in 0..4 {
            let seed = 619000003u64 + i * 7919;
            for (mode, augment, hp) in [
                ("base", "", 100.),
                ("override_only", "DA_GroupHugII", 100.),
                ("home", "DA_GroupHugII", 100.),
                ("away", "DA_GroupHugII", 100.),
                ("home", "DA_Corrosion", 100.),
                ("home", "DA_ElectrochargeII", 100.),
                ("home", "DA_ComebackStory", 100.),
                ("base", "", 30.),
                ("home", "DA_ComebackStory", 30.),
                ("home", "DA_TradeSector", 100.),
                ("home", "DA_TheTower", 100.),
            ] {
                let mut m = Match::new(
                    rules.clone(),
                    data.clone(),
                    Box::new(tft_rng::PyRandom::new(seed as u128)),
                    8,
                );
                m.players[0].health = hp;
                m.players[1].health = 100.;
                let mut ef = EngineFight::new(image.clone());
                let aug: Vec<_> = (!augment.is_empty())
                    .then(|| Name::new(augment))
                    .into_iter()
                    .collect();
                for (side, board) in [home.clone(), units.clone()].into_iter().enumerate() {
                    ef.overrides.insert(
                        side,
                        BoardOverride {
                            units: board,
                            augments: if mode == "override_only" && side == 0 {
                                aug.clone()
                            } else {
                                vec![]
                            },
                            level: Some(7),
                            gold: Some(50.),
                        },
                    );
                }
                let r = ef.fight_full(
                    &mut m,
                    0,
                    Some(1),
                    round,
                    &[],
                    &[],
                    if mode == "home" { &aug } else { &[] },
                    if mode == "away" { &aug } else { &[] },
                );
                assert!(!ef.early_stopped && ef.first_update_in_start_frame);
                assert!(
                    ef.stats.no_data.is_empty()
                        && ef.stats.errors.is_empty()
                        && ef.stats.missing.is_empty(),
                    "{:?}",
                    ef.stats
                );
                let report = ef.last_report.unwrap();
                assert_eq!(report.units.len(), 14);
                let stats: Vec<_> = report
                    .units
                    .iter()
                    .map(|u| {
                        (
                            u.side,
                            u.data.as_str(),
                            u.died.map(f64::to_bits),
                            u.dealt.to_bits(),
                            u.taken.to_bits(),
                        )
                    })
                    .collect();
                println!(
                    "{}",
                    json!({"layout":layout,"seed":seed,"mode":mode,"aug":augment,"hp":hp,"win":r.home_won,"seconds":report.seconds.to_bits(),"stats":stats,"init_hp":ef.init_hp})
                );
            }
        }
    }
}
