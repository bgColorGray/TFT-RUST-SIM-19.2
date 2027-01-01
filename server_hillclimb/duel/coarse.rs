//! Only proposes one home layout. Nothing from this module enters the payoff store.
use super::*;
use sim_fast::data::Data;
use sim_fast::engine::{BoardSpec, FightConfig, World, MAX_UNITS};

fn board(data: &Data, units: &[Unit], level: i64) -> Option<BoardSpec> {
    let units = units
        .iter()
        .map(|u| {
            Some((
                data.champ_id(&u.0)?,
                u.1,
                u.2,
                u.3.iter()
                    .map(|it| data.item_id(it.as_str()))
                    .collect::<Option<Vec<_>>>()?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(BoardSpec { units, level })
}

pub(super) fn propose(s: &mut Search, parents: &[Pos]) -> Option<Pos> {
    // Run at a wave boundary, only after all exact jobs have finished.
    static DATA: std::sync::OnceLock<Arc<Data>> = std::sync::OnceLock::new();
    let data =
        DATA.get_or_init(|| Data::load(include_str!("../../fast_battle/data/fast_data.json")));
    let i = s
        .rivals
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.weight.total_cmp(&b.1.weight))?
        .0;
    let spec = &s.rivals[i].spec;
    if spec.n_home + spec.away_base.len() > MAX_UNITS
        || spec
            .state
            .iter()
            .any(|a| !a.augments.is_empty() || !a.charms.is_empty())
    {
        return None;
    }
    let mut home = board(data, &spec.home_base, spec.home_level)?;
    let away = board(data, &spec.away_base, spec.away_level)?;
    let mut world = World::new(data.clone(), FightConfig::default());
    let mut rng = Rng(112375 + s.wave);
    let mut best = None;
    for p in breed(spec, parents, parents.len() + 16, &mut rng) {
        if s.rows.contains(&p) {
            continue;
        }
        for (u, &cell) in home.units.iter_mut().zip(&p) {
            u.2 = rc_of(cell)
        }
        let mut score = 0;
        for seed in [81101, 89020] {
            world.reset_with_cfg(&home, &away, seed);
            let (win, _, a, b, _) = world.run_fight(seed);
            s.coarse_games += 1;
            score += if win == 0 {
                100
            } else if win < 0 {
                50
            } else {
                0
            };
            score += a - b;
        }
        if best.is_none_or(|(old, _)| score > old) {
            best = Some((score, p))
        }
    }
    best.map(|(_, p)| p)
}
