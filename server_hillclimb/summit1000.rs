//! Full-fight search. Only positions of units on the two supplied boards may change.
//! search SPEC bilateral_coop|single_deep SECONDS THREADS TRIAL OUTPUT CPUS [INITIAL]
//! evalpos SPEC POSITIONS AWAY_BOARDS SEEDS SEED_BASE THREADS OUTPUT CPUS
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Round, Rules};
use tft_match::shop::ShopData;
use tft_match::Name;

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; 28]; // unused tail is always zero

fn rc_of(c: u8) -> (i32, i32) {
    ((c / 7) as i32, (c % 7) as i32)
}

#[cfg(target_os = "linux")]
extern "C" {
    fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const core::ffi::c_void) -> i32;
}

#[cfg(not(target_os = "linux"))]
fn set_affinity(_: &[usize], _: usize) {}
#[cfg(target_os = "linux")]
fn set_affinity(cpus: &[usize], tid_idx: usize) {
    if cpus.is_empty() {
        return;
    }
    unsafe {
        let mut one = [0u64; 16];
        let cpu = cpus[tid_idx % cpus.len()];
        one[cpu / 64] |= 1u64 << (cpu % 64);
        assert_eq!(
            sched_setaffinity(0, 128, one.as_ptr() as *const core::ffi::c_void),
            0
        );
    }
}

fn parse_cpus(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in s.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                for x in a..=b {
                    out.push(x);
                }
            }
        } else if let Ok(x) = part.parse::<usize>() {
            out.push(x);
        }
    }
    out
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gen(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[derive(Clone)]
struct Spec {
    home_base: Vec<Unit>,
    away_base: Vec<Unit>,
    home_level: i64,
    away_level: i64,
    carry_idx: Vec<usize>,
    n_home: usize,
    home_ranges: Vec<f64>,
    tank_idx: Vec<usize>,
    away_main_carry: usize,
}

fn board_pos(cells: impl Iterator<Item = (i32, i32)>, n: usize) -> Pos {
    assert!((1..=28).contains(&n));
    let mut p = [0; 28];
    let mut used = 0u32;
    for (i, (r, c)) in cells.enumerate() {
        assert!((0..4).contains(&r) && (0..7).contains(&c), "off board");
        let cell = (r * 7 + c) as u8;
        assert_eq!(used & (1 << cell), 0, "stacked units");
        used |= 1 << cell;
        p[i] = cell;
    }
    assert_eq!(used.count_ones() as usize, n);
    p
}
fn layout(b: &[Unit]) -> Pos {
    board_pos(b.iter().map(|x| x.2), b.len())
}
fn pos_json(p: &Pos, n: usize) -> Value {
    json!(p[..n].iter().map(|&c| rc_of(c)).collect::<Vec<_>>())
}
fn parse_pos(v: &Value, n: usize) -> Pos {
    let cells: Vec<(i32, i32)> = serde_json::from_value(v.clone()).unwrap();
    board_pos(cells.into_iter(), n)
}
fn parse_board(v: &Value) -> Vec<Unit> {
    type Input = (String, i64, i32, i32, Vec<String>);
    serde_json::from_value::<Vec<Input>>(v.clone())
        .unwrap()
        .into_iter()
        .map(|(name, lv, r, c, items)| {
            assert!(!name.is_empty() && lv > 0);
            (
                name,
                lv,
                (r, c),
                items.iter().map(|s| Name::new(s)).collect(),
            )
        })
        .collect()
}
fn load_spec(path: &str) -> (Spec, Round) {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    let hl = v["home_level"].as_i64().unwrap_or(8);
    let al = v["away_level"].as_i64().unwrap_or(9);
    let n = home.len();
    layout(&home);
    layout(&away);
    let mut carry_idx: Vec<usize> = v["carry_idx"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64().map(|u| u as usize))
                .collect()
        })
        .unwrap_or_else(|| vec![0usize, 1]);
    carry_idx.retain(|&i| i < n);
    if carry_idx.is_empty() {
        carry_idx.push(0);
    }
    let rules = Rules::load_default();
    let stage = v["stage"].as_u64().unwrap_or(4) as u32;
    let round = v["round"].as_u64().unwrap_or(2) as u32;
    let rnd = rules
        .rounds
        .iter()
        .find(|r| r.stage == stage && r.number == round)
        .unwrap()
        .clone();
    let home_meta = v["home_meta"].as_array().cloned().unwrap_or_default();
    let home_ranges: Vec<f64> = (0..n)
        .map(|i| {
            home_meta
                .get(i)
                .and_then(|m| m["range"].as_f64())
                .unwrap_or(1.0)
        })
        .collect();
    let tank_idx: Vec<usize> = v["tank_idx"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64().map(|u| u as usize))
                .collect()
        })
        .unwrap_or_else(|| {
            let t: Vec<usize> = (0..n).filter(|i| !carry_idx.contains(i)).collect();
            vec![
                t.first().copied().unwrap_or(0),
                t.last().copied().unwrap_or(0),
            ]
        });
    let away_main_carry: usize = v["away_main_carry"]
        .as_u64()
        .map(|x| x as usize)
        .unwrap_or_else(|| {
            let away_meta = v["away_meta"].as_array().cloned().unwrap_or_default();
            let mut best_i = 0;
            let mut best_s = -1e9f64;
            for i in 0..away.len() {
                let items = away[i].3.len() as f64;
                let rng = away_meta
                    .get(i)
                    .and_then(|m| m["range"].as_f64())
                    .unwrap_or(1.0);
                let row_pen = if away[i].2 .0 >= 3 { 3.0 } else { 0.0 };
                let sc = items * 2.0 + (if rng >= 3.0 { 2.0 } else { 0.0 }) - row_pen;
                if sc > best_s {
                    best_s = sc;
                    best_i = i;
                }
            }
            best_i
        });
    assert!(away_main_carry < away.len());
    (
        Spec {
            home_base: home,
            away_base: away,
            home_level: hl,
            away_level: al,
            carry_idx,
            n_home: n,
            home_ranges,
            tank_idx,
            away_main_carry,
        },
        rnd,
    )
}

fn mirror_x(pos: &Pos, n: usize) -> Pos {
    let mut out = *pos;
    for i in 0..n {
        out[i] = (pos[i] / 7) * 7 + (6 - pos[i] % 7);
    }
    out
}

struct Worker {
    _image: Rc<Image>,
    m: Match,
    ef: EngineFight,
    rnd: Round,
}

impl Worker {
    fn new(rules: &Arc<Rules>, data: &Arc<ShopData>, rnd: &Round) -> Self {
        tft_match::names::Name::sync_local_and_freeze_global();
        tft_match::names::Name::enable_local_dynamic(true);
        let image = Rc::new(Image::load_default());
        let m = Match::new(
            rules.clone(),
            data.clone(),
            Box::new(tft_rng::PyRandom::new(1)),
            8,
        );
        let mut ef = EngineFight::new(image.clone());
        ef.early_rule = None;
        ef.max_seconds = None;
        ef.first_update_in_start_frame = true;
        Worker {
            _image: image,
            m,
            ef,
            rnd: rnd.clone(),
        }
    }

    /// Pure full fight — NO early stopping whatsoever.
    fn eval_full(&mut self, spec: &Spec, hp: &Pos, away_units: &[Unit], seed: u64) -> (f64, f64) {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home {
            units_h[i].2 = rc_of(hp[i]);
        }
        let ov = HashMap::from([
            (
                0usize,
                BoardOverride {
                    units: units_h,
                    augments: vec![],
                    level: Some(spec.home_level),
                    gold: Some(50.0),
                },
            ),
            (
                1usize,
                BoardOverride {
                    units: away_units.to_vec(),
                    augments: vec![],
                    level: Some(spec.away_level),
                    gold: Some(50.0),
                },
            ),
        ]);
        self.ef.overrides = ov;
        self.ef.early_rule = None;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self
            .ef
            .fight_full(&mut self.m, 0, Some(1), &self.rnd, &[], &[], &[], &[]);
        let wd = match r.home_won {
            Some(true) => 1.0,
            Some(false) => 0.0,
            None => 0.5,
        };
        let mut a0 = 0.0;
        let mut a1 = 0.0;
        if let Some(rep) = &self.ef.last_report {
            for u in &rep.units {
                if u.died.is_none() {
                    if u.side == 0 {
                        a0 += 1.0;
                    } else {
                        a1 += 1.0;
                    }
                }
            }
        }
        (wd, (a0 - a1) / 10.0)
    }
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    if rng.f64() < 0.25 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n {
            let j = i + rng.gen(28 - i);
            cells.swap(i, j);
        }
        let mut p = [0u8; 28];
        p[..n].copy_from_slice(&cells[..n]);
        return p;
    }
    let mut used = [false; 28];
    let mut pos = [0u8; 28];
    let flank_side: i32 = if rng.f64() < 0.5 { 0 } else { 6 };
    let melee_carry_cells = [
        (2, 0),
        (2, 6),
        (1, 0),
        (1, 6),
        (3, 0),
        (3, 6),
        (2, 1),
        (2, 5),
        (3, 1),
        (3, 5),
        (1, 1),
        (1, 5),
        (0, 0),
        (0, 6),
    ];
    let ranged_carry_cells = [
        (0, 0),
        (0, 6),
        (0, 1),
        (0, 5),
        (1, 0),
        (1, 6),
        (1, 1),
        (1, 5),
        (0, 2),
        (0, 4),
        (1, 2),
        (1, 4),
    ];
    let tank_cells = [
        (3, 3),
        (3, 2),
        (3, 4),
        (2, 3),
        (2, 2),
        (2, 4),
        (3, 1),
        (3, 5),
        (3, 0),
        (3, 6),
    ];
    let support_cells = [
        (1, 3),
        (1, 2),
        (1, 4),
        (2, 2),
        (2, 4),
        (0, 2),
        (0, 4),
        (1, 1),
        (1, 5),
        (2, 3),
        (0, 3),
        (2, 1),
        (2, 5),
    ];

    for i in 0..n {
        let is_carry = spec.carry_idx.contains(&i);
        let is_tank = spec.tank_idx.contains(&i) && !is_carry;
        let is_melee = spec.home_ranges.get(i).copied().unwrap_or(1.0) < 2.5;
        let primary = i == *spec.carry_idx.first().unwrap_or(&0);
        let candidates: Vec<(i32, i32)> = if is_carry {
            let base_pool = if is_melee {
                &melee_carry_cells[..]
            } else {
                &ranged_carry_cells[..]
            };
            if primary && rng.f64() < 0.6 {
                let flt: Vec<(i32, i32)> = base_pool
                    .iter()
                    .filter(|(_, c)| (*c - flank_side).abs() <= 2)
                    .copied()
                    .collect();
                if !flt.is_empty() {
                    flt
                } else {
                    base_pool.to_vec()
                }
            } else if !primary {
                base_pool
                    .iter()
                    .filter(|(_, c)| (*c - flank_side).abs() >= 3)
                    .copied()
                    .chain(base_pool.iter().copied())
                    .collect()
            } else {
                base_pool.to_vec()
            }
        } else if is_tank {
            tank_cells.to_vec()
        } else {
            support_cells.to_vec()
        };
        let mut cands = candidates;
        for k in (1..cands.len()).rev() {
            let j = rng.gen(k + 1);
            cands.swap(k, j);
        }
        let mut placed = false;
        for (r, c) in cands {
            let cell = (r * 7 + c) as usize;
            if cell < 28 && !used[cell] {
                used[cell] = true;
                pos[i] = cell as u8;
                placed = true;
                break;
            }
        }
        if !placed {
            for cell in 0..28usize {
                if !used[cell] {
                    used[cell] = true;
                    pos[i] = cell as u8;
                    break;
                }
            }
        }
    }
    pos
}

// Only coordinates move. Occupied destination always means a swap.
fn relocate(mut p: Pos, n: usize, i: usize, cell: u8) -> Pos {
    if let Some(j) = p[..n].iter().position(|&x| x == cell) {
        p.swap(i, j)
    } else {
        p[i] = cell
    }
    p
}
fn mutate(mut p: Pos, n: usize, carry: usize, rng: &mut Rng) -> Pos {
    if rng.gen(10) == 0 {
        p = mirror_x(&p, n)
    }
    for _ in 0..=usize::from(rng.gen(4) == 0) {
        let i = if rng.gen(3) == 0 { carry } else { rng.gen(n) };
        let dest = match rng.gen(4) {
            0 => p[rng.gen(n)],
            1 => {
                let (r, c) = rc_of(p[i]);
                (7 * r + (c + rng.gen(5) as i32 - 2).clamp(0, 6)) as u8
            }
            _ => rng.gen(28) as u8,
        };
        p = relocate(p, n, i, dest);
    }
    p
}

type Outcome = (f64, f64);
struct Job {
    home: Pos,
    away: Pos,
    seed: u64,
    slot: usize,
    reply: mpsc::Sender<(usize, Outcome)>,
    until: Option<Instant>,
}
struct Pool {
    workers: Vec<std::thread::JoinHandle<()>>,
    send: mpsc::Sender<Job>,
    width: usize,
}

impl Pool {
    fn start(spec: &Spec, round: &Round, width: usize, cpus: &[usize]) -> Self {
        assert!(width > 0 && width <= cpus.len());
        let rules = Arc::new(Rules::load_default());
        let data = Arc::new(ShopData::load_default());
        // Image metadata and the static names it references must be global BEFORE
        // any worker switches to thread-local dynamic names.
        let image = Rc::new(Image::load_default());
        let mut prime = Worker {
            _image: image.clone(),
            m: Match::new(
                rules.clone(),
                data.clone(),
                Box::new(tft_rng::PyRandom::new(1)),
                8,
            ),
            ef: EngineFight::new(image),
            rnd: round.clone(),
        };
        prime.ef.first_update_in_start_frame = true;
        prime.eval_full(spec, &layout(&spec.home_base), &spec.away_base, 998);
        drop(prime);
        let mut workers = Vec::new();
        let (send, recv) = mpsc::channel::<Job>();
        let queue = Arc::new(std::sync::Mutex::new(recv));
        let (ready, acks) = mpsc::channel();
        for (tid, &cpu) in cpus.iter().take(width).enumerate() {
            let (rules, data, round, spec, queue, ready) = (
                rules.clone(),
                data.clone(),
                round.clone(),
                spec.clone(),
                queue.clone(),
                ready.clone(),
            );
            workers.push(std::thread::spawn(move || {
                set_affinity(&[cpu], 0);
                let mut worker = Worker::new(&rules, &data, &round);
                worker.eval_full(
                    &spec,
                    &layout(&spec.home_base),
                    &spec.away_base,
                    999 + tid as u64,
                );
                ready.send(()).unwrap();
                drop(ready);
                loop {
                    let incoming = { queue.lock().unwrap().recv() };
                    let Ok(job) = incoming else { break };
                    if job.until.is_some_and(|end| Instant::now() >= end) {
                        continue;
                    }
                    let mut away = spec.away_base.clone();
                    for (u, &c) in away.iter_mut().zip(&job.away) {
                        u.2 = rc_of(c)
                    }
                    let outcome = worker.eval_full(&spec, &job.home, &away, job.seed);
                    let _ = job.reply.send((job.slot, outcome));
                }
            }));
        }
        drop(ready);
        for _ in 0..width {
            acks.recv().unwrap()
        }
        Self {
            send,
            width,
            workers,
        }
    }
    fn drain(self) {
        drop(self.send);
        for worker in self.workers {
            worker.join().expect("worker failed")
        }
    }
    // Each batch has a separate return channel. In-flight work cannot write into the next matrix.
    fn play(
        &self,
        home: &[Pos],
        away: &[Pos],
        seeds: usize,
        base: u64,
        end: Option<Instant>,
    ) -> Matrix {
        let (tx, rx) = mpsc::channel();
        let cols = away.len();
        let cells = home.len() * cols;
        assert!(cells > 0 && seeds > 0);
        let mut matrix = Matrix {
            cols,
            values: vec![(0., 0.); cells],
            seeds: 0,
            done: 0,
        };
        for s in 0..seeds {
            let seed = base + s as u64 * 209458;
            for (i, &h) in home.iter().enumerate() {
                for (j, &a) in away.iter().enumerate() {
                    self.send
                        .send(Job {
                            home: h,
                            away: a,
                            seed,
                            slot: s * cells + i * cols + j,
                            reply: tx.clone(),
                            until: end,
                        })
                        .unwrap();
                }
            }
        }
        drop(tx);
        let mut results = vec![None; cells * seeds];
        for _ in 0..results.len() {
            let (slot, v) = if let Some(t) = end {
                let Ok(msg) = rx.recv_timeout(t.saturating_duration_since(Instant::now())) else {
                    break;
                };
                msg
            } else {
                rx.recv().expect("incomplete validation")
            };
            results[slot] = Some(v);
            matrix.done += 1;
        }
        // Never favor fast wins or losses at the deadline. Only complete paired rounds count.
        for round in results.chunks_exact(cells) {
            if round.iter().any(Option::is_none) {
                break;
            }
            matrix.seeds += 1;
            for (dst, v) in matrix.values.iter_mut().zip(round) {
                let (w, a) = v.unwrap();
                dst.0 += w;
                dst.1 += a;
            }
        }
        for v in &mut matrix.values {
            v.0 /= matrix.seeds.max(1) as f64;
            v.1 /= matrix.seeds.max(1) as f64;
        }
        matrix
    }
}
struct Matrix {
    cols: usize,
    values: Vec<Outcome>,
    seeds: usize,
    done: usize,
}
impl Matrix {
    fn row(&self, i: usize) -> &[Outcome] {
        &self.values[i * self.cols..(i + 1) * self.cols]
    }
    fn counters(&self, elite: &[usize]) -> Vec<usize> {
        let mut ids: Vec<_> = (1..self.cols).collect();
        let score = |j: usize| {
            elite
                .iter()
                .map(|&i| {
                    let (w, a) = self.row(i)[j];
                    w + 0.01 * a
                })
                .sum::<f64>()
        };
        ids.sort_by(|&a, &b| score(a).total_cmp(&score(b)));
        ids
    }
    fn rank(&self, n: usize) -> Vec<usize> {
        let mut ids: Vec<_> = (0..n).collect();
        ids.sort_by(|&a, &b| fitness(self.row(b)).total_cmp(&fitness(self.row(a))));
        ids
    }
}
// Keep the previous 35/65 convention, with a small combat margin to break ties on flat landscapes.
fn objective(row: &[Outcome], field: fn(Outcome) -> f64) -> f64 {
    let anchor = field(row[0]);
    if row.len() == 1 {
        return anchor;
    }
    0.35 * anchor + 0.65 * row[1..].iter().map(|&v| field(v)).sum::<f64>() / (row.len() - 1) as f64
}
fn fitness(row: &[Outcome]) -> f64 {
    objective(row, |x| x.0) + 0.015 * objective(row, |x| x.1)
}
fn breed(spec: &Spec, elite: &[Pos], count: usize, rng: &mut Rng) -> Vec<Pos> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let n = spec.n_home;
    for &p in elite.iter().take(count.min(12)) {
        if seen.insert(p) {
            out.push(p)
        }
    }
    for _ in 0..count * 30 {
        if out.len() >= count {
            break;
        }
        let p = if elite.is_empty() || rng.gen(5) == 0 {
            prior_pos(rng, spec)
        } else {
            let parent = elite[rng.gen(elite.len())];
            let carry = spec.carry_idx[rng.gen(spec.carry_idx.len())];
            mutate(parent, n, carry, rng)
        };
        if seen.insert(p) {
            out.push(p)
        }
    }
    out
}
fn opponents(spec: &Spec, hard: &[Pos], count: usize, rng: &mut Rng) -> Vec<Pos> {
    let n = spec.away_base.len();
    let base = layout(&spec.away_base);
    let mut out = vec![base];
    if count == 1 {
        return out;
    }
    let mut seen = HashSet::from([base]);
    let ci = spec.away_main_carry;
    let mut add = |p| {
        if seen.insert(p) {
            out.push(p)
        }
    };
    if hard.is_empty() {
        add(mirror_x(&base, n))
    } else {
        for &p in hard.iter().take((count - 1).div_ceil(2)) {
            add(p)
        }
    }
    drop(add);
    for k in 0..count * 40 {
        if out.len() >= count {
            break;
        }
        let p = match k % 5 {
            0 => relocate(base, n, ci, rng.gen(14) as u8),
            1 if !hard.is_empty() => mutate(hard[rng.gen(hard.len())], n, ci, rng),
            2 => relocate(base, n, rng.gen(n), base[rng.gen(n)]),
            _ => mutate(base, n, ci, rng),
        };
        if seen.insert(p) {
            out.push(p)
        }
    }
    out
}
fn best_set(h: &[Pos], ids: &[usize], cap: usize) -> Vec<Pos> {
    let mut out = vec![];
    for &i in ids {
        if out
            .iter()
            .all(|a: &Pos| a.iter().zip(h[i]).filter(|(x, y)| **x != *y).count() >= 2)
        {
            out.push(h[i]);
            if out.len() == cap {
                return out;
            }
        }
    }
    for &i in ids {
        if !out.contains(&h[i]) {
            out.push(h[i]);
            if out.len() == cap {
                break;
            }
        }
    }
    out
}
fn atomic_json(path: &str, data: &Value) {
    let temp = format!("{path}.partial.{}", std::process::id());
    std::fs::write(&temp, serde_json::to_vec(data).unwrap()).unwrap();
    std::fs::rename(temp, path).unwrap();
}
fn read_json(path: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn search(spec: &Spec, pool: &Pool, args: &[String], start: Instant) {
    let mode = &args[0];
    let single = mode == "single_deep";
    assert!(single || mode == "bilateral_coop");
    let budget: f64 = args[1].parse().unwrap();
    assert!(budget.is_finite() && budget > 0.);
    let trial: u64 = args[3].parse().unwrap();
    let path = &args[4];
    let deadline = start + Duration::from_secs_f64((budget - 0.075).max(0.));
    let startup = start.elapsed().as_secs_f64();
    let mut rng = Rng(909909 + trial * 7919);
    let mut adversary = Rng(888000 + trial * 31);
    let n = spec.n_home;
    let base = layout(&spec.home_base);
    let mut elite = vec![base, mirror_x(&base, n)];
    if let Some(file) = args.get(6) {
        for v in read_json(file).as_array().unwrap() {
            elite.push(parse_pos(v, n))
        }
    }
    let mut hard = Vec::new();
    let mut seen = HashSet::new();
    let mut tested = HashSet::new();
    let mut rounds = 0usize;
    let mut done = 0;
    let mut used = 0;
    let mut frontier = vec![base];
    let mut fixed = vec![base];
    let mut rows = Vec::new();
    let mut recent = vec![];
    let mut trace = vec![];
    let mut final_seeds = 0;
    let mut speed = pool.width as f64 * 1.3;
    let mut final_round = false;
    let mut last_batch = 0.;
    while Instant::now() < deadline {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        let short = budget <= 20.;
        let reserve = if short {
            (budget * 0.34).min(4.)
        } else {
            (budget * 0.16).clamp(6., 70.)
        };
        let final_now = rounds > 0 && remaining <= reserve + last_batch * 0.72;
        let (home, cols, seeds) = if final_now {
            let h: Vec<_> = frontier
                .iter()
                .copied()
                .take(if short { 5 } else { 12 })
                .collect();
            let cols = if single {
                1
            } else if short {
                6
            } else {
                17
            };
            let seeds = ((remaining * speed * 0.79) / (h.len() * cols) as f64)
                .floor()
                .clamp(1., 256.) as usize;
            (h, cols, seeds)
        } else {
            let cols = if single {
                1
            } else if short {
                3
            } else if rounds == 0 {
                4
            } else {
                7
            };
            let seeds = if !short && rounds > 0 && rounds % 5 == 0 {
                3
            } else {
                1
            };
            let slice = if short {
                1.55
            } else {
                ((remaining - reserve) * 0.33).clamp(1.6, 9.)
            };
            let width = ((slice * speed / (cols * seeds) as f64) as usize).clamp(12, 224);
            let h = if rounds == 0 {
                let mut init = elite.clone();
                for _ in 0..width.saturating_sub(init.len()) {
                    init.push(prior_pos(&mut rng, spec))
                }
                let mut seen = HashSet::new();
                init.retain(|p| seen.insert(*p));
                init.truncate(width);
                init
            } else {
                breed(spec, &elite, width, &mut rng)
            };
            (h, cols, seeds)
        };
        let away = opponents(spec, &hard, cols, &mut adversary);
        tested.extend(away.iter().copied());
        // Search seeds are even, held-out seeds odd. Each rank compares identical scenarios.
        let seed = 2 * (1_000_000_000u64 + trial * 10_000_000_000 + rounds as u64 * 50_000_000);
        let tick = Instant::now();
        let m = pool.play(&home, &away, seeds, seed, Some(deadline));
        done += m.done;
        if m.seeds == 0 {
            break;
        }
        last_batch = tick.elapsed().as_secs_f64();
        speed = (speed * 0.3 + 0.7 * m.done as f64 / last_batch).max(1.);
        used += home.len() * away.len() * m.seeds;
        seen.extend(home.iter().copied());
        let ranking = m.rank(home.len());
        let counters = m.counters(&ranking[..ranking.len().min(5)]);
        hard = counters.iter().take(8).map(|&i| away[i]).collect();
        elite = best_set(&home, &ranking, 12);
        frontier = ranking.iter().take(12).map(|&i| home[i]).collect();
        let mut by_fixed = ranking.clone();
        by_fixed.sort_by(|&i, &j| m.row(j)[0].0.total_cmp(&m.row(i)[0].0));
        fixed = by_fixed.iter().take(12).map(|&i| home[i]).collect();
        rows = ranking
            .iter()
            .take(12)
            .map(|&i| {
                json!({
                    "fixed":m.row(i)[0].0,"weighted":objective(m.row(i),|x|x.0),
                    "per_board":m.row(i).iter().map(|x|x.0).collect::<Vec<_>>()
                })
            })
            .collect();
        recent = away;
        rounds += 1;
        final_round = final_now;
        final_seeds = m.seeds;
        trace.push(
            json!({"t":start.elapsed().as_secs_f64(),"candidates":home.len(),
            "boards":recent.len(),"seeds":m.seeds,"best":rows[0]["weighted"],"used":used}),
        );
        if rounds % 5 == 0 {
            eprintln!(
                "round {rounds}, {used} paired fights, remaining {:.1}s",
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64()
            )
        }
        if final_now {
            break;
        }
    }
    let encode = |positions: &[Pos]| positions.iter().map(|p| pos_json(p, n)).collect::<Vec<_>>();
    let mut tested: Vec<_> = tested.into_iter().collect();
    tested.sort();
    let enc_away = |p: &Pos| pos_json(p, spec.away_base.len());
    let mut result = json!({"algo":mode,"budget_sec":budget,"trial":trial,"startup_sec":startup,
        "threads":pool.width,"generations":rounds,"home_archive_size":seen.len(),
        "games_done":done,"paired_games":used,"early_stopped_fights":0,
        "final_reranked":final_round,"seeds_per_board":final_seeds,"verified":rounds>0,
        "best_pos_list_robust":encode(&frontier),"best_pos_list_fixed":encode(&fixed),
        "best_pos_list":encode(&frontier),"scores":rows,"trace":trace,
        "opponents":recent.iter().map(enc_away).collect::<Vec<_>>(),
        "tested_opponents":tested.iter().map(enc_away).collect::<Vec<_>>()});
    result["actual_search_wall_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
    atomic_json(path, &result);
    println!(
        "OUTPUT {} {:.3}s paired={} rounds={}",
        path,
        start.elapsed().as_secs_f64(),
        used,
        rounds
    );
}
fn main() {
    let start = Instant::now();
    let args: Vec<_> = std::env::args().collect();
    let (spec, round) = load_spec(&args[2]);
    let a = &args[3..];
    let eval = args[1] == "evalpos";
    assert!(eval || args[1] == "search");
    let threads = a[if eval { 4 } else { 2 }].parse().unwrap();
    let cpus = parse_cpus(&a[if eval { 6 } else { 5 }]);
    let pool = Pool::start(&spec, &round, threads, &cpus);
    if !eval {
        search(&spec, &pool, a, start)
    } else {
        let home: Vec<_> = read_json(&a[0])
            .as_array()
            .unwrap()
            .iter()
            .map(|v| parse_pos(v, spec.n_home))
            .collect();
        let away: Vec<_> = read_json(&a[1])
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                let b = parse_board(v);
                assert!(
                    b.len() == spec.away_base.len()
                        && b.iter()
                            .zip(&spec.away_base)
                            .all(|(x, y)| x.0 == y.0 && x.1 == y.1 && x.3 == y.3)
                );
                layout(&b)
            })
            .collect();
        let m = pool.play(
            &home,
            &away,
            a[2].parse().unwrap(),
            a[3].parse().unwrap(),
            None,
        );
        atomic_json(&a[5],&json!((0..home.len()).map(|i|json!({"i":i,"per_board_wr":m.row(i).iter().map(|x|x.0).collect::<Vec<_>>()})).collect::<Vec<_>>()));
    }
    pool.drain();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn swaps_only_coordinates_and_preserves_ninth() {
        let p = board_pos((0..9).map(|i| (i / 7, i % 7)), 9);
        let q = relocate(p, 9, 8, 0);
        assert_eq!((q[0], q[8]), (8, 0));
        assert_eq!(q, parse_pos(&pos_json(&q, 9), 9));
        assert_eq!(mirror_x(&mirror_x(&q, 9), 9), q);
    }
    #[test]
    #[should_panic(expected = "stacked units")]
    fn refuses_duplicate_cells() {
        parse_pos(&json!([[0, 1], [0, 1]]), 2);
    }
    #[test]
    #[should_panic]
    fn never_truncates() {
        parse_pos(&json!([[0, 1], [0, 2]]), 1);
    }
    #[test]
    fn response_and_home_rank_by_payoff() {
        let m = Matrix {
            cols: 3,
            values: vec![
                (1., 0.),
                (0., 0.),
                (0., 0.),
                (0.5, 0.),
                (1., 0.),
                (0.25, 0.),
            ],
            seeds: 4,
            done: 24,
        };
        assert_eq!(m.rank(2), vec![1, 0]);
        assert_eq!(m.counters(&[0, 1]), vec![2, 1]);
        assert!((fitness(m.row(1)) - 0.58125).abs() < 1e-8);
    }
    #[test]
    fn valid_boards_throughout_mutations() {
        let mut r = Rng(999);
        for n in [1, 7, 8, 9, 10, 28] {
            let mut p = board_pos((0..n as i32).map(|i| (i / 7, i % 7)), n);
            for _ in 0..2000 {
                p = mutate(p, n, n - 1, &mut r);
                assert_eq!(parse_pos(&pos_json(&p, n), n), p)
            }
        }
    }
    #[test]
    fn stage_is_paired_and_late_jobs_do_not_mix() {
        let (send, rx) = mpsc::channel::<Job>();
        let worker = std::thread::spawn(move || {
            let first = rx.recv().unwrap();
            let second = rx.recv().unwrap();
            assert_eq!(first.seed, second.seed);
            assert_eq!(first.home, second.home);
            assert_ne!(first.away, second.away);
            second.reply.send((second.slot, (0., 0.))).unwrap();
            first.reply.send((first.slot, (1., 0.))).unwrap();
            let third = rx.recv().unwrap();
            let fourth = rx.recv().unwrap();
            third.reply.send((third.slot, (0., 0.))).unwrap();
            let next = rx.recv().unwrap();
            let _ = fourth.reply.send((fourth.slot, (1., 0.)));
            next.reply.send((next.slot, (0.5, 0.))).unwrap();
        });
        let pool = Pool {
            send,
            width: 1,
            workers: vec![],
        };
        let p = [0; 28];
        let q = relocate(p, 1, 0, 1);
        let m = pool.play(
            &[p],
            &[p, q],
            2,
            100,
            Some(Instant::now() + Duration::from_millis(200)),
        );
        assert_eq!(m.seeds, 1);
        assert_eq!(m.done, 3);
        assert_eq!(m.row(0), &[(1., 0.), (0., 0.)]);
        let m = pool.play(&[q], &[p], 1, 101, None);
        assert_eq!(m.row(0), &[(0.5, 0.)]);
        worker.join().unwrap();
    }
}
