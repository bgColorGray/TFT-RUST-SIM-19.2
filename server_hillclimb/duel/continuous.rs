//! A single coordinator owns the current board and cache. Workers only see immutable jobs.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};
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

struct Cache(Connection);
impl Cache {
    fn open(path: &Path) -> ResultOf<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
       CREATE TABLE IF NOT EXISTS fights(key BLOB PRIMARY KEY, win REAL NOT NULL, margin REAL NOT NULL) WITHOUT ROWID;")?;
        Ok(Self(db))
    }
    fn read(&self, k: &Key) -> rusqlite::Result<Option<Outcome>> {
        self.0
            .prepare_cached("SELECT win,margin FROM fights WHERE key=?")?
            .query_row([k], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    }
    fn put(&self, k: &Key, v: Outcome) -> rusqlite::Result<()> {
        self.0
            .prepare_cached("INSERT OR IGNORE INTO fights VALUES (?,?,?)")?
            .execute(params![k, v.0, v.1])?;
        Ok(())
    }
}

struct Rival {
    id: String,
    weight: f64,
    spec: Arc<Spec>,
    context: Key,
    away: Pos,
}
impl Rival {
    fn key(&self, p: &Pos, a: &Pos, seed: u64) -> Key {
        Sha256::new()
            .chain_update(self.context)
            .chain_update(p)
            .chain_update(a)
            .chain_update(seed.to_le_bytes())
            .finalize()
            .into()
    }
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
        obj.keys()
            .any(|k| !matches!(k.as_str(), "op" | "spec" | "opponents" | "id"))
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

struct Panel {
    rows: Vec<Pos>, // current board always first
    // per opponent, then paired (enemy position, seed)
    cols: Vec<Vec<(Pos, u64)>>,
}
struct Scores {
    rows: Vec<Pos>,
    by_rival: Vec<Vec<Outcome>>,
    cols: Vec<Vec<(Pos, u64)>>,
}
fn winner(values: &[Outcome]) -> usize {
    (1..values.len()).fold(0, |i, j| if values[j] > values[i] { j } else { i })
}
impl Scores {
    fn combined(&self, rs: &[Rival]) -> Vec<Outcome> {
        (0..self.rows.len())
            .map(|i| {
                rs.iter()
                    .zip(&self.by_rival)
                    .fold((0., 0.), |(w, m), (r, v)| {
                        (w + r.weight * v[i].0, m + r.weight * v[i].1)
                    })
            })
            .collect()
    }
    fn elite(&self, rs: &[Rival]) -> Vec<Pos> {
        let mut out = vec![self.rows[winner(&self.combined(rs))]];
        for x in &self.by_rival {
            let p = self.rows[winner(x)];
            if !out.contains(&p) {
                out.push(p)
            }
        }
        out
    }
}

struct Search {
    rivals: Vec<Rival>,
    base: Pos,
    wave: u64,
    rng: Rng,
    published: Option<Scores>,
    panel: Panel,
    pending: VecDeque<(Key, usize, Pos, Pos, u64)>,
    values: HashMap<Key, Outcome>,
    hits: usize,
    refreshing: bool,
    fallback: HashMap<String, Value>,
}
impl Search {
    fn new(rs: Vec<Rival>, prev: Option<&Self>) -> Self {
        let s = &rs[0].spec;
        let base = layout(&s.home_base);
        let mut rows = vec![base, mirror_x(&base, s.n_home)];
        if let Some(old) = prev {
            // Preserve warm layouts only when slots still identify the same pieces.
            let parts = |s: &Spec| s.home_base.iter().map(|u| u.0.clone()).collect::<Vec<_>>();
            if parts(s) == parts(&old.rivals[0].spec) {
                if let Some(sc) = &old.published {
                    rows.extend(sc.elite(&old.rivals));
                }
                rows.extend(&old.panel.rows);
            }
        }
        let mut seen = HashSet::new();
        rows.retain(|p| seen.insert(*p));
        rows.truncate(8);
        let mut rng = Rng(424242);
        if rows.len() < 4 {
            rows = breed(s, &rows, 4, &mut rng);
        }
        let cols = rs
            .iter()
            .map(|r| vec![(r.away, 1_000_003), (r.away, 1_007_922)])
            .collect();
        Self {
            rivals: rs,
            base,
            wave: 0,
            rng,
            published: None,
            panel: Panel { rows, cols },
            pending: VecDeque::new(),
            values: HashMap::new(),
            hits: 0,
            refreshing: false,
            fallback: HashMap::new(),
        }
    }
    // Recheck the last fully published comparison, retaining its common seeds.
    // A scout update for one rival must not force fresh cells for other rivals.
    fn refresh(&mut self, old: &Self) {
        let s = &self.rivals[0].spec;
        if s.home_base
            .iter()
            .map(|u| &u.0)
            .ne(old.rivals[0].spec.home_base.iter().map(|u| &u.0))
        {
            return;
        }
        // Keep recommendations only for opponents whose complete input is unchanged.
        if old.base == self.base {
            let previous = old.snapshot();
            for (i, o) in old.rivals.iter().enumerate() {
                if previous["opponents"][i]["verified"] == true
                    && self
                        .rivals
                        .iter()
                        .any(|r| r.id == o.id && r.context == o.context && r.away == o.away)
                {
                    self.fallback
                        .insert(o.id.clone(), previous["opponents"][i].clone());
                }
            }
        }
        // A second update may arrive before the first refresh completes.
        // Keep the same seed grid so its completed and in-flight cells remain useful.
        let (old_rows, old_cols) = match &old.published {
            Some(sc) => (&sc.rows, &sc.cols),
            None if old.refreshing => (&old.panel.rows, &old.panel.cols),
            None => return,
        };
        let mut rows = vec![self.base];
        for &p in old_rows {
            if !rows.contains(&p) && rows.len() < 16 {
                rows.push(p)
            }
        }
        self.wave = old.wave;
        self.rng = Rng(old.rng.0);
        let cols = self
            .rivals
            .iter()
            .map(|r| {
                if let Some(i) = old.rivals.iter().position(|o| {
                    o.id == r.id
                        && o.away == r.away
                        && o.spec.away_base.len() == r.spec.away_base.len()
                }) {
                    return old_cols[i].clone();
                }
                let variants = opponents(&r.spec, &[], 3, &mut self.rng);
                old_cols[0]
                    .iter()
                    .enumerate()
                    .map(|(j, &(_, seed))| {
                        let a = if old_cols[0].len() <= 2 || j % 2 == 0 {
                            r.away
                        } else {
                            variants[1 + (j / 2) % (variants.len() - 1)]
                        };
                        (a, seed)
                    })
                    .collect()
            })
            .collect();
        self.panel = Panel { rows, cols };
        self.refreshing = true;
    }
    fn prepare(&mut self, db: &Cache) -> ResultOf<()> {
        self.values.clear();
        self.pending.clear();
        let mut seen = HashSet::new();
        for j in 0..self.panel.cols[0].len() {
            for &p in &self.panel.rows {
                for (i, r) in self.rivals.iter().enumerate() {
                    let (a, seed) = self.panel.cols[i][j];
                    let k = r.key(&p, &a, seed);
                    if !seen.insert(k) {
                        continue;
                    }
                    if let Some(v) = db.read(&k)? {
                        self.values.insert(k, v);
                        self.hits += 1;
                    } else {
                        self.pending.push_back((k, i, p, a, seed));
                    }
                }
            }
        }
        Ok(())
    }
    fn score(&self) -> Scores {
        let samples = self.panel.cols[0].len();
        let by_rival = self
            .rivals
            .iter()
            .enumerate()
            .map(|(i, r)| {
                self.panel
                    .rows
                    .iter()
                    .map(|p| {
                        let mut out = (0., 0.);
                        for &(a, seed) in &self.panel.cols[i] {
                            let v = self.values[&r.key(p, &a, seed)];
                            out.0 += v.0;
                            out.1 += v.1;
                        }
                        (out.0 / samples as f64, out.1 / samples as f64)
                    })
                    .collect()
            })
            .collect();
        Scores {
            rows: self.panel.rows.clone(),
            by_rival,
            cols: self.panel.cols.clone(),
        }
    }
    fn advance(&mut self) {
        let scores = self.score();
        let mut parents = vec![self.base];
        parents.extend(scores.elite(&self.rivals));
        if let Some(last) = &self.published {
            parents.extend(last.elite(&self.rivals))
        }
        let mut seen = HashSet::new();
        parents.retain(|p| seen.insert(*p));
        if self.refreshing {
            // Publish only after every changed column is complete. Resume exploration next.
            self.wave += self.wave % 2;
            self.refreshing = false;
        } else {
            self.wave += 1
        }
        // Odd waves confirm the challengers on fresh common seeds before publication.
        let confirm = self.wave % 2 == 1;
        if !confirm || self.published.is_none() {
            self.fallback.clear();
            self.published = Some(scores)
        }
        let s = &self.rivals[0].spec;
        let rows = if confirm && parents.len() >= 2 {
            parents
        } else {
            breed(
                s,
                &parents,
                if confirm { 2 } else { parents.len().max(3) + 3 },
                &mut self.rng,
            )
        };
        let count = if confirm {
            (4 + self.wave / 4).min(12)
        } else {
            2
        };
        let cols = self
            .rivals
            .iter()
            .map(|r| {
                let variants = opponents(&r.spec, &[], 3, &mut self.rng);
                (0..count)
                    .map(|j| {
                        let a = if j % 2 == 0 || variants.len() == 1 {
                            r.away
                        } else {
                            variants[1 + (j as usize / 2) % (variants.len() - 1)]
                        };
                        (a, 1_000_003 + (self.wave * 16 + j) * 7919)
                    })
                    .collect()
            })
            .collect();
        self.panel = Panel { rows, cols };
    }
    fn snapshot(&self) -> Value {
        let n = self.rivals[0].spec.n_home;
        let mut out = json!({
            "verified":false,"positions":pos_json(&self.base,n),"wave":self.wave,
            "cache_hits":self.hits,"panel_samples":self.values.len(),
            "panel_remaining":self.pending.len(),
            "opponents":self.rivals.iter().map(|r|json!({"id":r.id,"weight":r.weight})).collect::<Vec<_>>()
        });
        for (i, r) in self.rivals.iter().enumerate() {
            let row = &mut out["opponents"][i];
            if let Some(prev) = self.fallback.get(&r.id) {
                *row = prev.clone();
                row["weight"] = json!(r.weight);
                row.as_object_mut().unwrap().remove("combined_pick_score");
            } else {
                row["verified"] = json!(false);
            }
        }
        if let Some(sc) = &self.published {
            let combined = sc.combined(&self.rivals);
            let i = winner(&combined);
            out["positions"] = pos_json(&sc.rows[i], n);
            out["verified"] = json!(true);
            out["paired_per_opponent"] = json!(sc.cols[0].len());
            out["candidates"] = json!(sc.rows.len());
            out["score"] = json!(combined[i].0);
            out["baseline"] = json!(combined[0].0);
            for (k, v) in sc.by_rival.iter().enumerate() {
                let j = winner(v);
                let row = &mut out["opponents"][k];
                row["verified"] = json!(true);
                row["positions"] = pos_json(&sc.rows[j], n);
                row["score"] = json!(v[j].0);
                row["combined_pick_score"] = json!(v[i].0);
                row["baseline"] = json!(v[0].0);
            }
        }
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
    active: HashMap<usize, Key>,
    serial: usize,
}
impl Coordinator {
    fn request(&mut self, v: &Value) -> Result<(), String> {
        match v["op"].as_str() {
            Some("update") => {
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
                } else {
                    let mut s = Search::new(rs, self.search.as_ref());
                    if let Some(old) = &self.search {
                        s.refresh(old)
                    }
                    s.prepare(&self.db).map_err(|e| e.to_string())?;
                    self.search = Some(s);
                    self.revision += 1;
                }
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
            self.db.put(&key, v)?;
            self.completed += 1;
            if let Some(s) = self.search.as_mut() {
                if let Some(index) = s.pending.iter().position(|t| t.0 == key) {
                    s.pending.remove(index);
                    s.values.insert(key, v);
                }
            }
        }
        if self.pool.workers.iter().any(|w| w.is_finished()) {
            return Err("battle worker exited".into());
        }
        let Some(s) = self.search.as_mut() else {
            return Ok(());
        };
        if s.pending.is_empty() {
            s.advance();
            s.prepare(&self.db)?;
        }
        if self.paused {
            return Ok(());
        }
        for &(key, i, home, away, seed) in &s.pending {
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
                home,
                away,
                seed,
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
    fn request() -> Value {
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
            r.key(&layout(&r.spec.home_base), &r.away, seed)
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
        let mut s = Search::new(parse_update(&v, &rules, [0; 32]).unwrap(), None);
        s.prepare(&Cache::open(Path::new(":memory:")).unwrap())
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
}
