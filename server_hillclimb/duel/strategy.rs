//! Finite zero-sum game with a probability of unchanged formation, a behavioral
//! prior over plausible moves, and an adversary choosing the remaining mass.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Policy {
    pub stay: f64,
    moves: [f64; 4],
    pub counter: f64,
}

impl Policy {
    pub fn parse(req: &Value) -> Result<Self, String> {
        let probability = |key: &str, default: f64| {
            req.get(key)
                .map_or(Some(default), Value::as_f64)
                .filter(|p| (0.0..=1.0).contains(p))
                .ok_or_else(|| format!("{key} must be a probability"))
        };
        // Ten virtual observations regularize sparse scouting histories.
        let mut counts = [3.5, 1.625, 1.625, 1.625, 1.625];
        if let Some(history) = req.get("history") {
            for (key, v) in history.as_object().ok_or("history must be an object")? {
                let i = ["stay", "carry", "front", "swap", "other"]
                    .iter()
                    .position(|&k| k == key)
                    .ok_or_else(|| format!("unknown action: {key}"))?;
                counts[i] += v.as_u64().ok_or("expected non-negative action counts")? as f64;
            }
        }
        Ok(Self {
            stay: probability("stay_prob", counts[0] / counts.iter().sum::<f64>())?,
            moves: counts[1..].try_into().unwrap(),
            counter: probability("counter_share", 0.25)?,
        })
    }

    // Allocate probability to actions first, then to sampled boards within an action.
    pub fn prior(&self, spec: &Spec, away: &[Pos]) -> Vec<f64> {
        let base = &away[0];
        let n = spec.away_base.len();
        let mut freq = [0; 4];
        let labels: Vec<usize> = away[1..]
            .iter()
            .map(|p| {
                let diff: Vec<_> = (0..n).filter(|&i| p[i] != base[i]).collect();
                let label = if diff.contains(&spec.away_main_carry) && diff.len() <= 2 {
                    0
                } else if diff.len() == 1 && base[diff[0]] >= 14 {
                    1
                } else if diff.len() == 2
                    && p[diff[0]] == base[diff[1]]
                    && p[diff[1]] == base[diff[0]]
                {
                    2
                } else {
                    3
                };
                freq[label] += 1;
                label
            })
            .collect();
        let z: f64 = (0..4).filter(|&i| freq[i] > 0).map(|i| self.moves[i]).sum();
        let mut out = vec![self.stay];
        out.extend(
            labels
                .iter()
                .map(|&i| (1. - self.stay) * self.moves[i] / (z * freq[i] as f64)),
        );
        out
    }
}

pub(super) struct Solution {
    pub ranking: Vec<usize>,
    pub counters: Vec<usize>,
    pub home: Vec<f64>,
    pub away: Vec<f64>,
    pub prior: Vec<f64>,
    pub gap: f64,
}
fn dot(row: &[Outcome], dist: &[f64]) -> f64 {
    row.iter().zip(dist).map(|(&(w, _), p)| w * p).sum()
}
fn payoff(v: Outcome) -> f64 {
    v.0 + 0.015 * v.1
}
fn best(v: &[f64]) -> usize {
    (1..v.len()).fold(0, |a, b| if v[b] > v[a] { b } else { a })
}

// Fictitious play on the already evaluated subgame. Each side plays a best
// response to the other side's empirical distribution. No extra fights.
pub(super) fn solve(m: &Matrix, prior: Vec<f64>, counter: f64) -> Solution {
    let n = m.values.len() / m.cols;
    assert!(n > 0 && m.cols > 1 && prior.len() == m.cols);
    let risk = (1. - prior[0]) * counter;
    let mut fixed = prior.clone();
    for p in &mut fixed[1..] {
        *p *= 1. - counter
    }
    let constant: Vec<_> = (0..n)
        .map(|i| {
            m.row(i)
                .iter()
                .zip(&fixed)
                .map(|(&v, p)| payoff(v) * p)
                .sum::<f64>()
        })
        .collect();
    let mut totals: Vec<_> = (0..n)
        .map(|i| {
            m.row(i)
                .iter()
                .zip(&prior)
                .map(|(&v, p)| payoff(v) * p)
                .sum::<f64>()
        })
        .collect();
    let mut visits = vec![0usize; n];
    let mut loss = vec![0.; m.cols - 1];
    let mut away = fixed;
    const STEPS: usize = 192;
    let step = 1. / STEPS as f64;
    for _ in 0..STEPS {
        let i = best(&totals);
        visits[i] += 1;
        for (j, v) in loss.iter_mut().enumerate() {
            *v -= payoff(m.row(i)[j + 1]) * step
        }
        let j = best(&loss) + 1;
        away[j] += risk * step;
        for (k, v) in totals.iter_mut().enumerate() {
            *v += constant[k] + risk * payoff(m.row(k)[j])
        }
    }
    // Convert integer counts once so a pure strategy has exactly unit mass.
    let home: Vec<f64> = visits
        .into_iter()
        .map(|k| k as f64 / STEPS as f64)
        .collect();
    let value: Vec<_> = (0..n)
        .map(|i| {
            m.row(i)
                .iter()
                .zip(&away)
                .map(|(&v, p)| payoff(v) * p)
                .sum::<f64>()
        })
        .collect();
    let lower =
        constant.iter().zip(&home).map(|(a, b)| a * b).sum::<f64>() - risk * loss[best(&loss)];
    let gap = (value[best(&value)] - lower).max(0.);
    let mut ranking: Vec<_> = (0..n).collect();
    ranking.sort_by(|&i, &j| value[j].total_cmp(&value[i]));
    let mut counters: Vec<_> = (1..m.cols).collect();
    counters.sort_by(|&i, &j| loss[j - 1].total_cmp(&loss[i - 1]));
    Solution {
        ranking,
        counters,
        home,
        away,
        prior,
        gap,
    }
}
impl Solution {
    pub fn output(&self, m: &Matrix, home: &[Pos], n: usize) -> Value {
        let support: Vec<_> = self
            .home
            .iter()
            .enumerate()
            .filter(|(_, p)| **p > 0.)
            .map(|(i, p)| json!({"pos":pos_json(&home[i],n),"prob":p}))
            .collect();
        json!({"home_mix":support,"opponent_prior":self.prior,"opponent_mix":self.away,
            "subgame_gap":self.gap,"expected":dot(m.row(self.ranking[0]),&self.prior),
            "response_adjusted":dot(m.row(self.ranking[0]),&self.away)})
    }
    pub fn parents(&self, home: &[Pos]) -> Vec<Pos> {
        let mut ids: Vec<_> = (0..home.len()).filter(|&i| self.home[i] > 0.).collect();
        ids.sort_by(|&a, &b| self.home[b].total_cmp(&self.home[a]));
        let mut order = vec![self.ranking[0]];
        order.extend(ids.into_iter().take(5));
        order.extend(self.ranking.iter().copied());
        best_set(home, &order, 12)
    }
    pub fn scores(&self, row: &[Outcome]) -> (f64, f64) {
        (dot(row, &self.prior), dot(row, &self.away))
    }
}

// Keep pressure on the previous response, but include other move families
// even when the short search can only afford two non-default boards.
pub(super) fn sample(
    spec: &Spec,
    hard: &[Pos],
    cols: usize,
    round: usize,
    rng: &mut Rng,
) -> Vec<Pos> {
    let n = spec.away_base.len();
    let base = layout(&spec.away_base);
    let front: Vec<_> = (0..n).filter(|&i| base[i] >= 14).collect();
    let mut out = vec![base];
    for &p in hard.iter().take((cols / 4).max(1)) {
        if p != base && !out.contains(&p) {
            out.push(p)
        }
    }
    for k in 0..cols * 50 {
        if out.len() >= cols {
            break;
        }
        let p = match (round + k) % 5 {
            0 => relocate(base, n, spec.away_main_carry, rng.gen(14) as u8),
            1 if !front.is_empty() => {
                relocate(base, n, front[rng.gen(front.len())], 14 + rng.gen(14) as u8)
            }
            2 => relocate(base, n, rng.gen(n), base[rng.gen(n)]),
            3 if !hard.is_empty() => {
                mutate(hard[rng.gen(hard.len())], n, spec.away_main_carry, rng)
            }
            _ => mutate(base, n, spec.away_main_carry, rng),
        };
        if !out.contains(&p) {
            out.push(p)
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn matrix() -> Matrix {
        Matrix {
            cols: 3,
            values: vec![(1., 0.), (1., 0.), (0., 0.), (0., 0.), (0., 0.), (1., 0.)],
            seeds: 1,
            done: 6,
            charged: 6,
        }
    }
    #[test]
    fn symmetric_matching_game() {
        let s = solve(&matrix(), vec![0., 0.5, 0.5], 1.);
        assert!((s.home[0] - 0.5).abs() < 0.04);
        assert!((s.away[1] - 0.5).abs() < 0.04);
        assert!(s.gap < 0.08);
        assert!((s.home.iter().sum::<f64>() - 1.).abs() < 1e-10);
        assert!((s.away.iter().sum::<f64>() - 1.).abs() < 1e-10);
    }
    #[test]
    fn response_follows_probabilities() {
        let always_stay = solve(&matrix(), vec![1., 0., 0.], 1.);
        assert_eq!(always_stay.ranking[0], 0);
        assert_eq!(always_stay.home, vec![1., 0.]);
        assert_eq!(solve(&matrix(), vec![0., 0.1, 0.9], 0.).ranking[0], 1);
        let p = Policy::parse(&json!({"history":{"stay":10}})).unwrap();
        assert!((p.stay - 0.675).abs() < 1e-8);
        for v in [
            json!({"stay_prob":-1}),
            json!({"counter_share":2}),
            json!({"history":{"swap":-10}}),
        ] {
            assert!(Policy::parse(&v).is_err())
        }
    }
}
