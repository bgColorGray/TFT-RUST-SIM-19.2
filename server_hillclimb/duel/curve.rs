//! Count-first bilateral search. Each checkpoint is an actual, standalone
//! decision from the prefix of the same trajectory. No future data is used.
use super::*;
const CAPS: [usize; 7] = [100, 250, 500, 1000, 2000, 5000, 10000];
struct Stage {
    explore: (usize, usize, usize), // number of waves, rows, columns
    select: (usize, usize, usize),  // rows, columns, seeds
}
const STAGES: [Stage; 7] = [
    Stage {
        explore: (1, 20, 3),
        select: (4, 5, 2),
    },
    Stage {
        explore: (1, 30, 3),
        select: (5, 6, 2),
    },
    Stage {
        explore: (1, 50, 3),
        select: (5, 10, 2),
    },
    Stage {
        explore: (1, 80, 4),
        select: (6, 10, 3),
    },
    Stage {
        explore: (2, 70, 5),
        select: (6, 10, 5),
    },
    Stage {
        explore: (4, 100, 6),
        select: (8, 15, 5),
    },
    Stage {
        explore: (5, 100, 8),
        select: (10, 20, 5),
    },
];

impl Stage {
    // Number of sequential batches implied by worker count and the matrix barriers.
    fn batches(&self, threads: usize) -> usize {
        let (w, a, b) = self.explore;
        let (h, o, k) = self.select;
        w * (a * b).div_ceil(threads) + (h * o * k).div_ceil(threads)
    }
}
fn finalists(base: Pos, incumbent: Pos, ranked: &[Pos], width: usize) -> Vec<Pos> {
    let mut out = vec![base];
    for p in std::iter::once(&incumbent).chain(ranked) {
        if !out.contains(p) {
            out.push(*p)
        }
        if out.len() == width {
            break;
        }
    }
    out
}

pub(super) fn run(pool: &Pool, req: &Value, start: Instant) -> Result<Value, String> {
    let spec = &pool.spec;
    let n = spec.n_home;
    let na = spec.away_base.len();
    if n < 3 || na < 3 {
        return Err("curve requires at least three units per side".into());
    }
    let cap = req["games"]
        .as_u64()
        .map(|n| n as usize)
        .filter(|x| CAPS.contains(x))
        .ok_or("games must be 100, 250, 500, 1000, 2000, 5000 or 10000")?;
    let end = match req.get("seconds") {
        None => None,
        Some(s) => Some(
            start
                + Duration::from_secs_f64(
                    (s.as_f64()
                        .filter(|x| *x > 0. && *x <= 10.)
                        .ok_or("seconds must be in (0,10]")?
                        - 0.075)
                        .max(0.),
                ),
        ),
    };
    let trial = req
        .get("trial")
        .map_or(Some(0), Value::as_u64)
        .filter(|&v| v <= 1000000)
        .ok_or("invalid trial")?;
    let method = req
        .get("strategy")
        .map_or(Some("v1"), Value::as_str)
        .ok_or("invalid strategy")?;
    let policy = match method {
        "v1" if !["history", "stay_prob", "counter_share"]
            .iter()
            .any(|k| req.get(k).is_some()) =>
        {
            None
        }
        "v2" => Some(Policy::parse(req)?),
        _ => return Err("use v1 or v2, behavior settings require v2".into()),
    };
    let base = layout(&spec.home_base);
    let mut rng = Rng(909909 + trial * 7919);
    let mut adv = Rng(888000 + trial * 31);
    let mut parents = vec![base, mirror_x(&base, n)];
    let mut recent = Vec::new();
    let mut hard = Vec::new();
    let mut seen = HashSet::new();
    let mut tested = HashSet::new();
    let mut checkpoints = Vec::new();
    let mut trace = Vec::new();
    let mut incumbent = base;
    let paced = req
        .get("pace")
        .map_or(Some(false), Value::as_bool)
        .ok_or("pace must be boolean")?;
    let mut batches = 0;
    let mut skipped = None;
    let (mut total, mut received, mut paired, mut explored, mut selected) = (0, 0, 0, 0, 0);
    'ladder: for (stage, &target) in STAGES.iter().zip(&CAPS) {
        // Project the next *complete* checkpoint before starting it. Never interrupt a fight.
        let cost = stage.batches(pool.width);
        if let Some(deadline) = end.filter(|_| paced && batches > 0) {
            let elapsed = start.elapsed().as_secs_f64();
            let predicted = elapsed * cost as f64 / batches as f64;
            if predicted
                > deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64()
            {
                skipped = Some(target);
                break;
            }
        }
        batches += cost;
        let (waves, eh, ea) = stage.explore;
        for k in 0..=waves {
            if end.is_some_and(|d| Instant::now() >= d) {
                break 'ladder;
            }
            let final_wave = k == waves;
            let (width, cols, seeds) = if final_wave {
                stage.select
            } else {
                (eh, ea, 1)
            };
            let mut home = if final_wave {
                finalists(base, incumbent, &recent, width)
            } else if trace.is_empty() {
                let mut initial = parents.clone();
                initial.dedup();
                initial
            } else {
                breed(spec, &parents, width, &mut rng)
            };
            if !final_wave {
                for _ in 0..width * 30 {
                    if home.len() >= width {
                        break;
                    }
                    let p = prior_pos(&mut rng, spec);
                    if !home.contains(&p) {
                        home.push(p)
                    }
                }
            }
            let away = if policy.is_some() {
                strategy::sample(spec, &hard, cols, trace.len(), &mut adv)
            } else {
                opponents(spec, &hard, cols, &mut adv)
            };
            if home.len() != width || away.len() != cols {
                return Err("cannot fill pairing matrix".into());
            }
            // No extra calls for the adversary. It ranks the columns of this same matrix.
            tested.extend(away.iter().copied());
            let seed =
                2 * (1_000_000_000u64 + trial * 10_000_000_000 + trace.len() as u64 * 50_000_000);
            let m = pool.play(&home, &away, seeds, seed, end);
            total += m.charged;
            received += m.done;
            if final_wave {
                selected += m.charged
            } else {
                explored += m.charged
            }
            // A partially completed batch never changes the recommendation.
            let complete = m.seeds == seeds;
            let spent = if complete { width * cols * seeds } else { 0 };
            paired += spent;
            trace.push(
                json!({"phase":if final_wave{"select"}else{"explore"},"rows":width,"cols":cols,
                               "seeds":seeds,"charged":m.charged,"received":m.done,"paired":spent}),
            );
            if !complete {
                break 'ladder;
            }
            seen.extend(home.iter().copied());
            let (ranking, counters, leaders) = if let Some(pol) = policy {
                let solved = strategy::solve(&m, pol.prior(spec, &away), pol.counter);
                let leaders = solved.parents(&home);
                (solved.ranking, solved.counters, leaders)
            } else {
                let ids = m.rank(home.len());
                let counters = m.counters(&ids[..ids.len().min(5)]);
                let leaders = best_set(&home, &ids, 12);
                (ids, counters, leaders)
            };
            hard = counters.into_iter().take(8).map(|i| away[i]).collect();
            if final_wave {
                assert_eq!((total, paired), (target, target));
                incumbent = home[ranking[0]];
                // Keep several complementary exploratory parents in addition to finalists.
                let mut next = leaders;
                for &p in &parents {
                    if !next.contains(&p) {
                        next.push(p)
                    }
                }
                next.truncate(12);
                parents = next;
                checkpoints.push(
                    json!({"total_games":total,"paired_games":paired,"explore_games":explored,
                    "select_games":selected,"waves":trace.len(),"positions":seen.len(),
                    "best":pos_json(&incumbent,n),"ms":start.elapsed().as_secs_f64()*1000.}),
                );
            } else {
                recent = ranking.iter().map(|&i| home[i]).collect();
                parents = leaders;
            }
        }
        if target == cap {
            break;
        }
    }
    let mut checked: Vec<_> = tested.into_iter().collect();
    checked.sort();
    Ok(
        json!({"strategy":method,"trial":trial,"budget_games":cap,"total_games":total,
        "games_done":received,"paired_games":paired,"explore_games":explored,"select_games":selected,
        "extra_response_games":0,"pace":paced,"skipped_next":skipped,"early_stopped_fights":0,"waves":trace.len(),
        "verified":!checkpoints.is_empty(),"completed_budget":paired==cap,
        "best_pos_list":[pos_json(&incumbent,n)],"checkpoints":checkpoints,"trace":trace,
        "tested_opponents":checked.iter().map(|p|pos_json(p,na)).collect::<Vec<_>>(),
        "wall_ms":start.elapsed().as_secs_f64()*1000.}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefixes_have_exact_costs() {
        let mut count = 0;
        for (s, &cap) in STAGES.iter().zip(&CAPS) {
            let (w, a, b) = s.explore;
            let (x, y, z) = s.select;
            count += w * a * b + x * y * z;
            assert_eq!(count, cap);
            assert!(x <= a);
        }
    }
    #[test]
    fn counts_parallel_batches() {
        assert_eq!(STAGES[0].batches(64), 2);
        assert_eq!(STAGES[1].batches(64), 3);
        assert_eq!(STAGES[2].batches(64), 5);
        assert_eq!(STAGES[3].batches(64), 8);
    }
    #[test]
    fn preserves_incumbent_and_default() {
        let p = [0; 28];
        let q = [1; 28];
        let r = [2; 28];
        assert_eq!(finalists(p, q, &[r, p, q], 3), vec![p, q, r]);
    }
}
