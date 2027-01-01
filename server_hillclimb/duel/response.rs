//! Each rival plays a measured best response to the last home incumbent.
use super::*;

pub(super) fn phase(deadline: Option<Instant>) -> u8 {
    match deadline.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f64()) {
        Some(t) if t <= 3. => 2,
        Some(t) if t <= 10. => 1,
        _ => 0,
    }
}
pub(super) struct Response {
    pub away: Pos,
    pub column: Column,
    pub probes: usize,
    pub target: Pos,
}
impl Response {
    pub fn load(db: &Cache, r: &Rival, home: &Pos) -> ResultOf<Option<Self>> {
        let mut q = db.0.prepare_cached(
            "SELECT away FROM payoff
      WHERE context=? AND home=? AND away<>? AND n>=2
      ORDER BY win/n,margin/n,away LIMIT 1",
        )?;
        let Some(a) = q
            .query_row(params![r.context, home, r.away], |row| row.get::<_, Pos>(0))
            .optional()?
        else {
            return Ok(None);
        };
        let column = db.column(&r.context, &a)?;
        Ok(Some(Self {
            away: a,
            probes: column[home].n as usize,
            target: *home,
            column,
        }))
    }
}

impl Search {
    pub(super) fn update_time(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
        let phase = phase(deadline);
        if self.phase != phase {
            self.phase = phase;
            self.rank();
            self.prioritize();
        }
    }
    pub(super) fn stay(&self, i: usize) -> f64 {
        let stable = [0.65, 0.8, 0.92][self.phase as usize];
        stable - 0.03 * self.changes[i].min(3) as f64
    }
    pub(super) fn prioritize(&mut self) {
        let phase = self.phase;
        let rs = &self.rivals;
        let cols = &self.columns;
        let mut counts = vec![0usize; rs.len()];
        let mut tasks = Vec::new();
        for (f, i) in self.pending.drain(..) {
            let r = &rs[i];
            let cell = cols[i].get(&f.home).copied().unwrap_or_default();
            let uncertainty = if cell.n == 0 {
                1.
            } else {
                1. - (2. * cell.mean().0 - 1.).abs()
            };
            let focus = (r.weight + 0.05) * (1. + uncertainty) / (1. + cell.n as f64).sqrt();
            let urgent = f.away == r.away && (f.home == self.base || Some(f.home) == self.combined);
            let cost = if f.away != r.away {
                [1.1, 1.6, 2.8][phase as usize]
            } else if urgent {
                0.4
            } else {
                1.
            };
            counts[i] += 1;
            tasks.push((counts[i] as f64 * cost / focus, (f, i)));
        }
        tasks.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.pending.extend(tasks.into_iter().map(|t| t.1));
    }
    pub(super) fn plan(&mut self, db: &Cache) -> ResultOf<()> {
        let mut seen = HashSet::new();
        let mut tasks = Vec::new();
        for (i, r) in self.rivals.iter().enumerate() {
            let incumbent = self.combined.or(self.best[i]).unwrap_or(self.base);
            let mut response = Response::load(db, r, &incumbent)?;
            // The incumbent can change before the probe completes. Retain the
            // last measured reply until we have one against the new incumbent.
            if response.is_none() {
                if let Some(target) = self.probed[i] {
                    response = Response::load(db, r, &target)?;
                }
            }
            self.probed[i] = Some(incumbent);
            let hard = response.as_ref().map(|x| x.away);
            self.responses[i] = response;
            let variants = opponents(
                &r.spec,
                &hard.into_iter().collect::<Vec<_>>(),
                4,
                &mut self.rng,
            );
            let new = variants
                .iter()
                .copied()
                .skip(1)
                .find(|p| Some(*p) != hard)
                .unwrap_or_else(|| {
                    relocate(r.away, r.spec.away_base.len(), 0, (r.away[0] + 1) % 28)
                });
            // Guarantee fresh exact samples on both sides. A probe needs two
            // independent seeds before it can become an active response.
            let extra =
                usize::from(self.phase) + usize::from(r.weight * self.rivals.len() as f64 > 1.1);
            for &p in &self.rows {
                for j in [0, 1, self.wave * 16 + 2] {
                    tasks.push((i, p, r.away, j))
                }
                if p == incumbent || p == self.base || Some(p) == self.best[i] {
                    for j in 0..extra {
                        tasks.push((i, p, r.away, self.wave * 16 + 3 + j as u64))
                    }
                }
                if let Some(a) = hard {
                    if self.phase == 0
                        || p == incumbent
                        || p == self.base
                        || Some(p) == self.best[i]
                    {
                        tasks.push((i, p, a, self.wave * 16 + 7))
                    }
                }
            }
            for j in 8..10 {
                tasks.push((i, incumbent, new, self.wave * 16 + j))
            }
        }
        self.rank();
        for (i, home, away, index) in tasks {
            let f = Fight {
                context: self.rivals[i].context,
                home,
                away,
                seed: SEED + index * 7919,
            };
            if !seen.insert(f) {
                continue;
            }
            if db.has(f)? {
                self.hits += 1
            } else {
                self.pending.push_back((f, i))
            }
        }
        self.prioritize();
        Ok(())
    }
}
