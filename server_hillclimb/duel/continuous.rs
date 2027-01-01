//! A single coordinator owns the current board and cache. Workers only see immutable jobs.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};
#[path = "response.rs"]
mod response;
use response::Response;
#[path = "coarse.rs"]
mod coarse;
#[path = "pairing.rs"]
mod pairing;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

type Key = [u8; 32];
type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;
const WARMUP: &str = include_str!("../specs/yasuo_vs_jhin.json");

fn fingerprint() -> io::Result<Key> {
    let mut hash = Sha256::new();
    let root = tft_match::data_dir();
    let mut files = vec![std::env::current_exe()?];
    for dir in [root.clone(), root.join("image")] {
        let mut paths = vec![];
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("json" | "gz")
            ) {
                paths.push(path);
            }
        }
        paths.sort();
        files.extend(paths);
    }
    for path in files {
        hash.update(path.file_name().unwrap().as_encoded_bytes());
        hash.update(Sha256::digest(std::fs::read(path)?));
    }
    Ok(hash.finalize().into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Fight {
    context: Key,
    home: Pos,
    away: Pos,
    seed: u64,
}
impl Fight {
    fn key(&self) -> Key {
        Sha256::new()
            .chain_update(self.context)
            .chain_update(self.home)
            .chain_update(self.away)
            .chain_update(self.seed.to_le_bytes())
            .finalize()
            .into()
    }
}
#[derive(Default, Clone, Copy, Debug)]
struct Cell {
    n: u64,
    win: f64,
    margin: f64,
}
impl Cell {
    fn add(&mut self, v: Outcome) {
        self.n += 1;
        self.win += v.0;
        self.margin += v.1
    }
    fn mean(self) -> Outcome {
        (self.win / self.n as f64, self.margin / self.n as f64)
    }
}
type Column = std::collections::BTreeMap<Pos, Cell>;
struct Cache(Connection);
impl Cache {
    fn open(path: &Path) -> ResultOf<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
     CREATE TABLE IF NOT EXISTS fights(key BLOB PRIMARY KEY,win REAL NOT NULL,margin REAL NOT NULL) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS payoff(context BLOB, away BLOB, home BLOB,
       n INTEGER NOT NULL, win REAL NOT NULL, margin REAL NOT NULL,
       PRIMARY KEY(context,away,home)) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS samples(context BLOB, away BLOB, home BLOB, seed INTEGER,
       PRIMARY KEY(context,away,home,seed)) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS response_rows ON payoff(context,home);
     CREATE INDEX IF NOT EXISTS wave_cursor ON samples(context,seed);")?;
        Ok(Self(db))
    }
    fn column(&self, ctx: &Key, a: &Pos) -> rusqlite::Result<Column> {
        let mut st = self
            .0
            .prepare_cached("SELECT home,n,win,margin FROM payoff WHERE context=? AND away=?")?;
        let rows = st.query_map(params![ctx, a], |r| {
            Ok((
                r.get(0)?,
                Cell {
                    n: r.get(1)?,
                    win: r.get(2)?,
                    margin: r.get(3)?,
                },
            ))
        })?;
        rows.collect()
    }
    fn has(&self, f: Fight) -> rusqlite::Result<bool> {
        self.0
            .prepare_cached(
                "SELECT 1 FROM samples WHERE context=? AND away=? AND home=? AND seed=?",
            )?
            .exists(params![f.context, f.away, f.home, f.seed])
    }
    fn put(&self, f: Fight, v: Outcome) -> rusqlite::Result<bool> {
        let tx = self.0.unchecked_transaction()?;
        let fresh = tx
            .prepare_cached("INSERT OR IGNORE INTO samples VALUES(?,?,?,?)")?
            .execute(params![f.context, f.away, f.home, f.seed])?
            == 1;
        if fresh {
            tx.prepare_cached("INSERT INTO fights VALUES(?,?,?)")?
                .execute(params![f.key(), v.0, v.1])?;
            tx.prepare_cached(
                "INSERT INTO payoff VALUES(?,?,?,1,?,?) ON CONFLICT(context,away,home)
          DO UPDATE SET n=n+1,win=win+excluded.win,margin=margin+excluded.margin",
            )?
            .execute(params![f.context, f.away, f.home, v.0, v.1])?;
        }
        tx.commit()?;
        Ok(fresh)
    }
    fn next_wave(&self, rs: &[Rival]) -> rusqlite::Result<u64> {
        let mut max = 0u64;
        for r in rs {
            let last: u64 = self.0.query_row(
                "SELECT coalesce(max(seed),0) FROM samples WHERE context=?",
                [r.context],
                |r| r.get(0),
            )?;
            max = max.max(last.saturating_sub(SEED) / 7919 / 16);
        }
        Ok(max)
    }
}
const SEED: u64 = 1_000_003;

struct Rival {
    id: String,
    weight: f64,
    spec: Arc<Spec>,
    context: Key,
    away: Pos,
}
// Positions are supplied separately. Player labels, search hints and weights are not fight inputs.
fn context(engine: Key, s: &Spec) -> Key {
    let side = |units: &[Unit], level: i64, state: &BattleState| {
        let names = |v: &[Name]| v.iter().map(|x| x.as_str().to_owned()).collect::<Vec<_>>();
        let pieces = units
            .iter()
            .map(|u| (&u.0, u.1, names(&u.3)))
            .collect::<Vec<_>>();
        json!([
            pieces,
            level,
            state.health,
            state.max_health,
            state.gold,
            names(&state.augments),
            names(&state.charms)
        ])
    };
    let v = json!([
        s.round.stage,
        s.round.number,
        side(&s.home_base, s.home_level, &s.state[0]),
        side(&s.away_base, s.away_level, &s.state[1])
    ]);
    Sha256::new()
        .chain_update(engine)
        .chain_update(v.to_string())
        .finalize()
        .into()
}

fn parse_update(v: &Value, rules: &Rules, engine: Key) -> Result<Vec<Rival>, String> {
    static IDS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let ids = IDS.get_or_init(|| {
        serde_json::from_str(include_str!("../../gwen_win/engine_ids.json")).unwrap()
    });
    let known = |kind: &str, name: &str| ids[kind].as_array().unwrap().iter().any(|x| x == name);
    if v.as_object().is_none_or(|obj| {
        obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "op" | "spec" | "opponents" | "id" | "remaining_ms" | "coarse" | "last_met"
            )
        })
    }) {
        return Err("expected op, spec, opponents and optional id".into());
    }
    let entries = v["opponents"]
        .as_array()
        .filter(|a| (1..=7).contains(&a.len()))
        .ok_or("expected 1-7 opponents")?;
    let mut rivals = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .filter(|x| !x.is_empty())
            .ok_or("expected string opponent id")?;
        if id == "@home" || id == "@ghost" {
            return Err("reserved opponent id".into());
        }
        if !seen.insert(id) {
            return Err("duplicate opponent id".into());
        }
        let weight = entry
            .get("weight")
            .map_or(Some(1.), Value::as_f64)
            .filter(|w| *w >= 0.)
            .ok_or("invalid weight")?;
        let mut input = v["spec"].clone();
        let obj = input.as_object_mut().ok_or("expected spec object")?;
        if obj.keys().any(|k| k == "away" || k.starts_with("away_")) {
            return Err("put all away fields under opponents".into());
        }
        for (k, val) in entry.as_object().unwrap() {
            if k == "away" || k.starts_with("away_") {
                obj.insert(k.clone(), val.clone());
            } else if k != "id" && k != "weight" {
                return Err(format!("unknown opponent field {k}"));
            }
        }
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "stage"
                    | "round"
                    | "home"
                    | "away"
                    | "name"
                    | "scenario_only"
                    | "carry_idx"
                    | "tank_idx"
            ) && !key.starts_with("home_")
                && !key.starts_with("away_")
            {
                return Err(format!("unsupported spec field {key}"));
            }
            if let Some(field) = key
                .strip_prefix("home_")
                .or_else(|| key.strip_prefix("away_"))
            {
                if !matches!(
                    field,
                    "name"
                        | "level"
                        | "gold"
                        | "health"
                        | "health_max"
                        | "augments"
                        | "charms"
                        | "items_complete"
                        | "meta"
                        | "main_carry"
                ) {
                    return Err(format!("unsupported board field {key}"));
                }
            }
        }
        let s = parse_spec(&input, rules)?;
        for u in s.home_base.iter().chain(&s.away_base) {
            if !known("units", &u.0) || u.1 > 4 {
                return Err(format!("invalid unit/star {}", u.0));
            }
            for item in &u.3 {
                if !known("items", item.as_str()) {
                    return Err(format!("unknown item {}", item.as_str()));
                }
            }
        }
        for st in &s.state {
            for (kind, list) in [("augments", &st.augments), ("charms", &st.charms)] {
                for x in list {
                    if !known(kind, x.as_str()) {
                        return Err(format!("unknown {kind} {}", x.as_str()));
                    }
                }
            }
        }
        rivals.push(Rival {
            id: id.into(),
            weight,
            context: context(engine, &s),
            away: layout(&s.away_base),
            spec: Arc::new(s),
        });
    }
    if let Some(history) = v.get("last_met") {
        if entries.iter().any(|e| e.get("weight").is_some()) {
            return Err("supply last_met or explicit weights, not both".into());
        }
        pairing::predict(history, &mut rivals, rules)?;
    }
    let total = rivals.iter().map(|r| r.weight).sum::<f64>();
    if !total.is_finite() || total <= 0. {
        return Err("expected positive weight sum".into());
    }
    for r in &mut rivals {
        r.weight /= total
    }
    rivals.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rivals)
}

struct Search {
    rivals: Vec<Rival>,
    base: Pos,
    wave: u64,
    rng: Rng,
    columns: Vec<Column>,
    pending: VecDeque<(Fight, usize)>,
    hits: usize,
    recovered: u64,
    rows: Vec<Pos>,
    initial_missing: usize,
    refill: bool,
    changes: Vec<u64>,
    best: Vec<Option<Pos>>,
    combined: Option<Pos>,
    responses: Vec<Option<Response>>,
    probed: Vec<Option<Pos>>,
    phase: u8,
    deadline: Option<Instant>,
    predicted: bool,
    transferred: usize,
    coarse: bool,
    coarse_games: u64,
    proposals: u64,
}
impl Search {
    fn new(rs: Vec<Rival>, prev: Option<&Self>, db: &Cache) -> ResultOf<Self> {
        let s = &rs[0].spec;
        let base = layout(&s.home_base);
        let columns: Vec<_> = rs
            .iter()
            .map(|r| db.column(&r.context, &r.away))
            .collect::<Result<_, _>>()?;
        let recovered = columns.iter().flat_map(|c| c.values()).map(|c| c.n).sum();
        let mut rows = vec![base];
        let mut changes = vec![0; rs.len()];
        let mut transferred = 0;
        if let Some(old) = prev {
            if old.rivals[0].spec.round.stage == s.round.stage
                && old.rivals[0].spec.round.number == s.round.number
            {
                for (i, r) in rs.iter().enumerate() {
                    if let Some(j) = old.rivals.iter().position(|o| o.id == r.id) {
                        changes[i] = old.changes[j] + u64::from(old.rivals[j].away != r.away);
                    }
                }
            }
            if old.rivals[0]
                .spec
                .home_base
                .iter()
                .map(|u| &u.0)
                .eq(s.home_base.iter().map(|u| &u.0))
            {
                rows.extend(old.combined);
                rows.extend(old.best.iter().flatten().copied());
                rows.extend(&old.rows);
            } else {
                let old_spec = &old.rivals[0].spec;
                let mut seeds = HashSet::new();
                for p in old
                    .combined
                    .iter()
                    .chain(old.best.iter().flatten())
                    .chain(std::iter::once(&old.base))
                {
                    let q = pairing::transfer(old_spec, s, p);
                    if seeds.insert(q) {
                        rows.push(q);
                    }
                }
                transferred = seeds.len();
                let mut rng = Rng(9898087 + old.wave);
                let mut joint = rows[1];
                for i in 0..s.n_home.min(4) {
                    joint = relocate(joint, s.n_home, i, rng.gen(28) as u8);
                }
                rows.insert(1, prior_pos(&mut rng, s));
                rows.insert(1, joint);
            }
        }
        let wave = db.next_wave(&rs)?;
        let mut x = Self {
            probed: vec![None; rs.len()],
            responses: rs.iter().map(|_| None).collect(),
            phase: 0,
            deadline: None,
            predicted: false,
            transferred,
            coarse: false,
            coarse_games: prev.map_or(0, |s| s.coarse_games),
            proposals: prev.map_or(0, |s| s.proposals),
            rivals: rs,
            base,
            wave,
            rng: Rng(424242 + wave),
            columns,
            pending: VecDeque::new(),
            hits: 0,
            recovered,
            rows: vec![],
            initial_missing: 0,
            refill: true,
            changes,
            best: vec![],
            combined: None,
        };
        x.rank();
        for (i, r) in x.rivals.iter().enumerate() {
            x.responses[i] = Response::load(db, r, &x.combined.unwrap_or(base))?;
        }
        x.rank();
        let mut priority = vec![base];
        priority.extend(x.combined);
        priority.extend(x.best.iter().flatten().copied());
        priority.extend(rows);
        priority.push(mirror_x(&base, x.rivals[0].spec.n_home));
        let mut seen = HashSet::new();
        priority.retain(|p| seen.insert(*p));
        priority.truncate(12);
        x.rows = breed(
            &x.rivals[0].spec,
            &priority,
            priority.len().max(4),
            &mut x.rng,
        );
        x.fill(db)?;
        x.initial_missing = x.pending.len();
        Ok(x)
    }
    fn score(&self, i: usize, p: &Pos) -> Option<Outcome> {
        let cell = self.columns[i].get(p)?;
        if cell.n < 2 {
            return None;
        }
        let current = cell.mean();
        let Some(counter) = &self.responses[i] else {
            return Some(current);
        };
        // Unknown responses get a conservative lower bound until measured.
        let other = counter.column.get(p).map(|c| c.mean()).unwrap_or((0., -1.));
        let w = self.stay(i);
        Some((
            w * current.0 + (1. - w) * other.0,
            w * current.1 + (1. - w) * other.1,
        ))
    }
    fn weighted(&self, p: &Pos) -> Option<Outcome> {
        let mut sum = (0., 0.);
        for (i, r) in self.rivals.iter().enumerate() {
            if r.weight == 0. {
                continue;
            }
            let v = self.score(i, p)?;
            sum.0 += v.0 * r.weight;
            sum.1 += v.1 * r.weight;
        }
        Some(sum)
    }
    fn rank(&mut self) {
        self.rerank(None);
    }
    fn rerank(&mut self, changed: Option<Pos>) {
        let pick = |col: &Column, i: Option<usize>| {
            let score = |p: &Pos| match i {
                Some(j) => self.score(j, p),
                None => self.weighted(p),
            };
            let incumbent = match i {
                Some(j) => self.best.get(j).copied().flatten(),
                None => self.combined,
            };
            // A changed challenger can only overtake the incumbent. If the incumbent
            // itself changed, any historical runner-up can now win.
            if let (Some(p), Some(old)) = (changed, incumbent) {
                if p != old {
                    let before = score(&old)?;
                    return Some(
                        if score(&p).is_some_and(|v| {
                            v > before
                                || (v == before
                                    && (p == self.base || (old != self.base && p < old)))
                        }) {
                            p
                        } else {
                            old
                        },
                    );
                }
            }
            let mut best = self.base;
            let mut top = score(&best)?;
            for p in col.keys() {
                if let Some(v) = score(p) {
                    if v > top {
                        best = *p;
                        top = v
                    }
                }
            }
            Some(best)
        };
        let best = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| pick(c, Some(i)))
            .collect();
        let first = self.rivals.iter().position(|r| r.weight > 0.).unwrap();
        self.combined = pick(&self.columns[first], None);
        self.best = best;
    }
    fn record(&mut self, f: Fight, v: Outcome) {
        if let Some(idx) = self.pending.iter().position(|t| t.0 == f) {
            self.pending.remove(idx);
        }
        let mut dirty = false;
        for (i, r) in self.rivals.iter().enumerate() {
            if r.context == f.context && r.away == f.away {
                self.columns[i].entry(f.home).or_default().add(v);
                dirty = true;
            }
            if r.context == f.context {
                if let Some(c) = &mut self.responses[i] {
                    if c.away == f.away {
                        c.column.entry(f.home).or_default().add(v);
                        dirty = true;
                    }
                }
            }
        }
        if dirty {
            self.rerank(Some(f.home))
        }
    }
    fn fill(&mut self, db: &Cache) -> ResultOf<()> {
        let mut seen = HashSet::new();
        for j in 0..2 {
            for &home in &self.rows {
                for (i, r) in self.rivals.iter().enumerate() {
                    let away = r.away;
                    let index = j;
                    let f = Fight {
                        context: r.context,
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
            }
        }
        Ok(())
    }
    fn advance(&mut self, db: &Cache) -> ResultOf<()> {
        self.wave += 1;
        self.refill = false;
        let mut parents = vec![self.base];
        parents.extend(self.combined);
        parents.extend(self.best.iter().flatten().copied());
        let mut seen = HashSet::new();
        parents.retain(|p| seen.insert(*p));
        self.rows = breed(
            &self.rivals[0].spec,
            &parents,
            parents.len() + 3,
            &mut self.rng,
        );
        if self.transferred > 0 && self.rows.len() >= parents.len() + 3 {
            let mut multi = self.combined.unwrap_or(self.base);
            let n = self.rivals[0].spec.n_home;
            for _ in 0..3 {
                multi = mutate(multi, n, self.rng.gen(n), &mut self.rng);
            }
            for (i, q) in [multi, prior_pos(&mut self.rng, &self.rivals[0].spec)]
                .into_iter()
                .enumerate()
            {
                if !self.rows.contains(&q) {
                    self.rows[parents.len() + i] = q
                }
            }
        }
        if self.coarse && self.phase < 2 {
            if let Some(p) = coarse::propose(self, &parents) {
                if self.rows.len() > parents.len() {
                    *self.rows.last_mut().unwrap() = p;
                    self.proposals += 1;
                }
            }
        }
        self.plan(db)
    }
    fn snapshot(&self) -> Value {
        let n = self.rivals[0].spec.n_home;
        let mut out = json!({"verified":self.combined.is_some(),"positions":pos_json(&self.combined.unwrap_or(self.base),n),
       "wave":self.wave,"cache_hits":self.hits,"history_samples":self.recovered,
       "initial_missing":self.initial_missing,"refreshing":self.refill,
       "panel_remaining":self.pending.len(),"candidates":self.rows.len()});
        if let Some(p) = self.combined {
            out["score"] = json!(self.weighted(&p).unwrap().0);
            out["baseline"] = json!(self.weighted(&self.base).unwrap().0);
        }
        out["weight_source"] = json!(if self.predicted {
            "matchmaking"
        } else {
            "input"
        });
        out["transferred_layouts"] = json!(self.transferred);
        out["coarse_games"] = json!(self.coarse_games);
        out["coarse_proposals"] = json!(self.proposals);
        let mut list = vec![];
        for (i, r) in self.rivals.iter().enumerate() {
            let mut v = json!({"id":r.id,"weight":r.weight,"verified":self.best[i].is_some(),
        "observed":pos_json(&r.away,r.spec.away_base.len()),"changes":self.changes[i],
        "layouts":self.columns[i].len(),"samples":self.columns[i].values().map(|v|v.n).sum::<u64>()});
            v["stay_weight"] = json!(self.stay(i));
            if let Some(c) = &self.responses[i] {
                v["counter"] = pos_json(&c.away, r.spec.away_base.len());
                v["counter_target"] = pos_json(&c.target, n);
                v["counter_probe_seeds"] = json!(c.probes);
            }
            if let Some(p) = self.best[i] {
                v["positions"] = pos_json(&p, n);
                v["score"] = json!(self.score(i, &p).unwrap().0);
                v["baseline"] = json!(self.score(i, &self.base).unwrap().0);
                v["pick_samples"] = json!(self.columns[i][&p].n);
            }
            if let Some(p) = self.combined {
                if let Some(score) = self.score(i, &p) {
                    v["combined_pick_score"] = json!(score.0);
                }
            }
            list.push(v)
        }
        out["opponents"] = json!(list);
        out
    }
}

struct Coordinator {
    pool: Pool,
    db: Cache,
    engine: Key,
    rules: Arc<Rules>,
    search: Option<Search>,
    revision: u64,
    paused: bool,
    completed: u64,
    tx: mpsc::Sender<(usize, Outcome)>,
    rx: mpsc::Receiver<(usize, Outcome)>,
    active: HashMap<usize, Fight>,
    serial: usize,
}
impl Coordinator {
    fn request(&mut self, v: &Value) -> Result<(), String> {
        match v["op"].as_str() {
            Some("update") => {
                let coarse = v
                    .get("coarse")
                    .map_or(Some(false), Value::as_bool)
                    .ok_or("expected boolean coarse")?;
                let deadline = match v.get("remaining_ms") {
                    Some(x) => Some(
                        Instant::now()
                            + Duration::from_millis(
                                x.as_u64()
                                    .filter(|x| *x <= 3600000)
                                    .ok_or("invalid remaining_ms")?,
                            ),
                    ),
                    None => None,
                };
                let rs = parse_update(v, &self.rules, self.engine)?;
                let unchanged = self.search.as_ref().is_some_and(|s| {
                    s.base == layout(&rs[0].spec.home_base)
                        && s.rivals.len() == rs.len()
                        && s.rivals.iter().zip(&rs).all(|(a, b)| {
                            a.id == b.id && a.context == b.context && a.away == b.away
                        })
                });
                if unchanged {
                    let s = self.search.as_mut().unwrap();
                    if s.rivals.iter().zip(&rs).any(|(a, b)| a.weight != b.weight) {
                        self.revision += 1;
                    }
                    // Reuse the same Arc on identical updates so workers keep their warm match.
                    for (old, new) in s.rivals.iter_mut().zip(rs) {
                        old.weight = new.weight;
                        if old.spec.carry_idx != new.spec.carry_idx
                            || old.spec.tank_idx != new.spec.tank_idx
                            || old.spec.home_ranges != new.spec.home_ranges
                            || old.spec.away_main_carry != new.spec.away_main_carry
                        {
                            old.spec = new.spec;
                        }
                    }
                    s.rank();
                } else {
                    let s = Search::new(rs, self.search.as_ref(), &self.db)
                        .map_err(|e| e.to_string())?;
                    self.search = Some(s);
                    self.revision += 1;
                }
                let s = self.search.as_mut().unwrap();
                s.predicted = v.get("last_met").is_some();
                s.coarse = coarse;
                s.update_time(deadline);
                s.prioritize();
                self.paused = false;
            }
            Some("pause") => self.paused = true,
            Some("resume") => self.paused = false,
            Some("snapshot") => (),
            Some("reset") => {
                self.search = None;
                self.revision += 1;
            }
            _ => return Err("expected update, snapshot, pause, resume, reset or quit".into()),
        }
        Ok(())
    }
    fn tick(&mut self) -> ResultOf<()> {
        while let Ok((slot, v)) = self.rx.try_recv() {
            let key = self.active.remove(&slot).unwrap();
            self.completed += 1;
            if self.db.put(key, v)? {
                if let Some(s) = self.search.as_mut() {
                    s.record(key, v)
                }
            }
        }
        if self.pool.workers.iter().any(|w| w.is_finished()) {
            return Err("battle worker exited".into());
        }
        let Some(s) = self.search.as_mut() else {
            return Ok(());
        };
        s.update_time(s.deadline);
        if s.pending.is_empty() && self.active.is_empty() && !self.paused {
            s.advance(&self.db)?;
        }
        if self.paused {
            return Ok(());
        }
        for &(key, i) in &s.pending {
            if self.active.len() == self.pool.width {
                break;
            }
            if self.active.values().any(|k| *k == key) {
                continue;
            }
            self.serial += 1;
            self.active.insert(self.serial, key);
            self.pool.send.send(Job {
                spec: s.rivals[i].spec.clone(),
                home: key.home,
                away: key.away,
                seed: key.seed,
                slot: self.serial,
                reply: self.tx.clone(),
                until: None,
                admission: Arc::new(Mutex::new((0, false))),
            })?;
        }
        Ok(())
    }
    fn snapshot(&self) -> Value {
        let mut v = self
            .search
            .as_ref()
            .map_or(json!({"verified":false}), Search::snapshot);
        v["revision"] = json!(self.revision);
        v["completed"] = json!(self.completed);
        v["in_flight"] = json!(self.active.len());
        v["threads"] = json!(self.pool.width);
        v["running"] = json!(self.search.is_some() && !self.paused);
        v
    }
}

pub(super) fn run(rules: Arc<Rules>, args: &[String]) -> ResultOf<()> {
    let width = args.first().map_or(Ok(8), |s| s.parse::<usize>())?;
    if !(1..=8).contains(&width) || args.len() > 2 {
        return Err("usage: duel continuous [1..8] [cache.sqlite]".into());
    }
    let path = Path::new(args.get(1).map_or("duel-cache.sqlite", String::as_str));
    let db = Cache::open(path)?;
    let engine = fingerprint()?;
    let spec = parse_spec(&serde_json::from_str(WARMUP)?, &rules)?;
    let pool = Pool::start(Arc::new(spec), rules.clone(), width, &[]);
    let (tx, rx) = mpsc::channel();
    let mut c = Coordinator {
        pool,
        db,
        engine,
        rules,
        search: None,
        revision: 0,
        paused: false,
        completed: 0,
        tx,
        rx,
        active: HashMap::new(),
        serial: 0,
    };
    let (input, lines) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if input.send(line).is_err() {
                break;
            }
        }
    });
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{}",
        json!({"ready":true,"threads":width,"warmup_games":width+1})
    )?;
    out.flush()?;
    loop {
        c.tick()?;
        let idle = c.active.is_empty() && (c.paused || c.search.is_none());
        let line = match lines.recv_timeout(Duration::from_millis(if idle { 1000 } else { 4 })) {
            Ok(l) => l,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let parsed = serde_json::from_str::<Value>(&line);
        let result = match parsed {
            Ok(v) => {
                if v["op"] == "quit" {
                    break;
                }
                match c.request(&v) {
                    Ok(()) => {
                        c.tick()?;
                        let mut snap = c.snapshot();
                        snap["id"] = v["id"].clone();
                        snap
                    }
                    Err(e) => json!({"id":v["id"],"error":e,"revision":c.revision}),
                }
            }
            Err(e) => json!({"error":e.to_string()}),
        };
        writeln!(out, "{result}")?;
        out.flush()?;
    }
    c.paused = true;
    while !c.active.is_empty() {
        c.tick()?;
        std::thread::sleep(Duration::from_millis(4));
    }
    c.pool.drain();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn request() -> Value {
        let mut s: Value = serde_json::from_str(WARMUP).unwrap();
        let mut o = json!({"id":"a"});
        for (k, v) in s.as_object().unwrap().clone() {
            if k.starts_with("away") {
                o[&k] = v;
                s.as_object_mut().unwrap().remove(&k);
            }
        }
        json!({"op":"update","spec":s,"opponents":[o]})
    }
    #[test]
    fn keys_cover_all_battle_inputs() {
        let rules = Rules::load_default();
        let v = request();
        let key = |x: &Value, engine: u8, seed: u64| {
            let r = parse_update(x, &rules, [engine; 32]).unwrap().remove(0);
            Fight {
                context: r.context,
                home: layout(&r.spec.home_base),
                away: r.away,
                seed,
            }
            .key()
        };
        let base = key(&v, 0, 42);
        assert_ne!(base, key(&v, 1, 42));
        assert_ne!(base, key(&v, 0, 43));
        for (ptr, val) in [
            ("/spec/home/0/1", json!(3)),
            ("/spec/home/0/2", json!(0)),
            ("/opponents/0/away/0/2", json!(1)),
            ("/spec/home/0/4", json!([])),
            ("/opponents/0/away_level", json!(8)),
            ("/spec/round", json!(1)),
        ] {
            let mut x = v.clone();
            *x.pointer_mut(ptr).unwrap() = val;
            assert_ne!(base, key(&x, 0, 42), "{ptr}");
        }
        for (k, val) in [
            ("gold", json!(9)),
            ("health", json!(10)),
            ("health_max", json!(120)),
            ("augments", json!(["DA_GroupHugII"])),
            ("charms", json!(["DA_BaronNashor19_GrantTrumpet"])),
        ] {
            for side in ["home", "away"] {
                let mut x = v.clone();
                let obj = if side == "home" {
                    &mut x["spec"]
                } else {
                    &mut x["opponents"][0]
                };
                obj[format!("{side}_{k}")] = val.clone();
                assert_ne!(base, key(&x, 0, 42), "{side}_{k}");
            }
        }
        let mut x = v.clone();
        x["opponents"][0]["weight"] = json!(2);
        x["opponents"][0]["id"] = json!("other");
        assert_eq!(base, key(&x, 0, 42));
    }
    #[test]
    fn duplicate_boards_share_jobs_and_invalid_input_is_rejected() {
        let rules = Rules::load_default();
        let mut v = request();
        let mut other = v["opponents"][0].clone();
        other["id"] = json!("b");
        v["opponents"].as_array_mut().unwrap().push(other);
        let s = Search::new(
            parse_update(&v, &rules, [0; 32]).unwrap(),
            None,
            &Cache::open(Path::new(":memory:")).unwrap(),
        )
        .unwrap();
        assert_eq!(s.pending.len(), 8);
        for (ptr, val) in [
            ("/opponents/1/id", json!("a")),
            ("/spec/home/0/4", json!(["unknown"])),
            ("/spec/home/0/0", json!("unknown")),
            ("/opponents/0/away", Value::Null),
        ] {
            let mut x = v.clone();
            *x.pointer_mut(ptr).unwrap() = val;
            assert!(parse_update(&x, &rules, [0; 32]).is_err());
        }
    }

    #[test]
    fn coarse_proposals_do_not_count_as_exact_samples() {
        let rules = Rules::load_default();
        let db = Cache::open(Path::new(":memory:")).unwrap();
        let mut s = Search::new(
            parse_update(&request(), &rules, [0; 32]).unwrap(),
            None,
            &db,
        )
        .unwrap();
        s.coarse = true;
        s.pending.clear();
        s.advance(&db).unwrap();
        assert!(s.coarse_games > 0 && s.proposals == 1);
        assert!(s.combined.is_none());
        let p = s.rows.last().unwrap();
        assert!(s.pending.iter().any(|(f, _)| &f.home == p));
        assert_eq!(
            db.column(&s.rivals[0].context, &s.rivals[0].away)
                .unwrap()
                .len(),
            0
        );
    }
    #[test]
    fn distinct_seeds_move_the_incumbent_and_restore_a_non_panel_layout() {
        let db = Cache::open(Path::new(":memory:")).unwrap();
        let rules = Rules::load_default();
        let rivals = || parse_update(&request(), &rules, [7; 32]).unwrap();
        let mut s = Search::new(rivals(), None, &db).unwrap();
        let alt = relocate(s.base, 8, 0, 5);
        assert!(!s.rows.contains(&alt));
        for (p, values) in [(s.base, vec![1., 0.]), (alt, vec![1., 1., 0., 0., 0.])] {
            for (i, w) in values.into_iter().enumerate() {
                let f = Fight {
                    context: s.rivals[0].context,
                    home: p,
                    away: s.rivals[0].away,
                    seed: SEED + i as u64 * 7919,
                };
                assert!(db.put(f, (w, 0.)).unwrap());
                assert!(!db.put(f, (1. - w, 1.)).unwrap());
                s.record(f, (w, 0.));
                if p == alt && i == 1 {
                    assert_eq!(s.combined, Some(alt));
                }
                let before = s.combined;
                s.rank();
                assert_eq!(before, s.combined);
            }
        }
        let restored = Search::new(rivals(), None, &db).unwrap();
        assert_eq!(restored.combined, Some(s.base));
        assert_eq!(restored.score(0, &alt), Some((0.4, 0.)));
        assert_eq!(restored.recovered, 7);
    }
}
