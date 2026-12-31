//! gwen_solve.rs — 站位双边博弈搜索器（纯 EngineFight 完整战斗，无早停，Windows/Linux 通用）。
//!
//! 子命令:
//!   gwen_solve.exe serve <data_dir> [threads]
//!       长驻服务：stdin 每行一个 JSON 请求，stdout 每行返回一个 JSON 响应（带 id 回显）。
//!       请求字段:
//!         cmd: "ping" | "search"(默认) | "quit"
//!         id: 任意字符串/数字（原样返回）
//!         home / away: [[单位DA名, 星级, 行(0=后排..3=前排), 列(0..6), [装备DA名...]], ...]
//!         home_level, away_level, home_hp, away_hp, home_gold, away_gold
//!         stage, round
//!         mode: "win" | "hp"(默认) | "survive" | "auto"
//!         seconds: 搜索时间预算（严格按墙钟预算返回，默认 10）
//!         stay_weight: 对手保持当前站位的概率权重（0..1，默认 0.40；1.0 = 对手完全不动）
//!         home_augments / away_augments / home_charms / away_charms: [DA名...]
//!         carry_idx / tank_idx: 可选，显式指定主C/主坦在 home 数组中的下标（不给则按射程+装备数自动推断）
//!   gwen_solve.exe once <data_dir> <req.json> <out.json> [threads]
//!
//! 血量伤害公式（原版 frame.rs）:
//!   胜方扣血 = 0；负方扣血 = base_damage[stage] + 存活棋子 TacticianDamage 之和（四舍五入）；平局双方 0。
//!   净血量收益 = 平均敌方玩家扣血 − 平均我方玩家扣血。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use tft_engine::engine_match::{BoardOverride, EngineFight};
use tft_engine::image::Image;
use tft_match::frame::{Match, Rules, Round};
use tft_match::shop::ShopData;
use tft_match::Name;

const MAXU: usize = 12;


// ---------------- 内嵌中文/英文名称映射（无需外部映射文件） ----------------
struct NameMaps {
    unit_zh: HashMap<String, String>,
    item_zh: HashMap<String, String>,
    aug_zh: HashMap<String, String>,
    da_to_zh: HashMap<String, String>,
    playable: HashSet<String>,
}

fn name_maps() -> &'static NameMaps {
    static NM: std::sync::OnceLock<NameMaps> = std::sync::OnceLock::new();
    NM.get_or_init(|| {
        let v: serde_json::Value = serde_json::from_str(include_str!("names_zh_embed.json")).unwrap();
        let parse_map = |k: &str| -> HashMap<String, String> {
            v[k].as_object().into_iter().flat_map(|m| m.iter())
                .filter_map(|(a, b)| b.as_str().map(|s| (a.clone(), s.to_string()))).collect()
        };
        let playable = v["playable_units"].as_array().into_iter().flatten()
            .filter_map(|x| x.as_str().map(|s| s.to_string())).collect();
        NameMaps { unit_zh: parse_map("unit_zh"), item_zh: parse_map("item_zh"), aug_zh: parse_map("aug_zh"), da_to_zh: parse_map("da_to_zh"), playable }
    })
}

fn norm_unit_name(raw: &str) -> String {
    let s = raw.trim();
    let nm = name_maps();
    if nm.playable.contains(s) { return s.to_string(); }
    let mut t = s.replace("_HeroAugment_Override", "").replace("_HeroAugmentOverride", "");
    for suf in ["_AP", "_AD"] { if t.ends_with(suf) { t.truncate(t.len() - suf.len()); } }
    if nm.playable.contains(&t) { return t; }
    if let Some(da) = nm.unit_zh.get(s).or_else(|| nm.unit_zh.get(&t)) { return da.clone(); }
    // fallback: substring match for DA names or suffixes
    if s.starts_with("DA_") && nm.playable.contains(s) { return s.to_string(); }
    s.to_string()
}

fn norm_item_name(raw: &str) -> String {
    let s = raw.trim();
    if let Some(da) = name_maps().item_zh.get(s) { return da.clone(); }
    s.to_string()
}

fn norm_aug_name(raw: &str) -> String {
    let s = raw.trim();
    if let Some(da) = name_maps().aug_zh.get(s) { return da.clone(); }
    s.to_string()
}

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; MAXU];

fn rc_of(c: u8) -> (i32, i32) { ((c / 7) as i32, (c % 7) as i32) }

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } }
}

#[derive(Clone)]
struct Spec {
    home_base: Vec<Unit>,
    away_base: Vec<Unit>,
    home_level: i64,
    away_level: i64,
    home_gold: f64,
    away_gold: f64,
    home_hp: f64,
    away_hp: f64,
    carry_idx: Vec<usize>,
    tank_idx: Vec<usize>,
    home_ranges: Vec<f64>,
    away_main_carry: usize,
    n_home: usize,
    stage: u32,
    round_num: u32,
    home_augments: Vec<Name>,
    away_augments: Vec<Name>,
    home_charms: Vec<Name>,
    away_charms: Vec<Name>,
    base_damage: f64,
}

fn parse_board(v: &serde_json::Value) -> Vec<Unit> {
    v.as_array().into_iter().flatten().filter_map(|u| {
        if let Some(arr) = u.as_array() {
            if arr.len() < 4 { return None; }
            let name = norm_unit_name(arr[0].as_str().unwrap_or(""));
            if name.is_empty() { return None; }
            let star = arr[1].as_i64().unwrap_or(1).max(1);
            let r = arr[2].as_i64().unwrap_or(0).clamp(0, 3) as i32;
            let c = arr[3].as_i64().unwrap_or(0).clamp(0, 6) as i32;
            let items: Vec<Name> = arr[4].as_array().into_iter().flatten()
                .filter_map(|x| x.as_str().map(|s| Name::new(&norm_item_name(s)))).collect();
            Some((name, star, (r, c), items))
        } else if u.is_object() {
            let raw_name = u["name"].as_str().or_else(|| u["名称"].as_str()).unwrap_or("");
            let name = norm_unit_name(raw_name);
            if name.is_empty() { return None; }
            let star = u["star"].as_i64().or_else(|| u["星级"].as_f64().map(|f| f.round() as i64)).unwrap_or(1).max(1);
            let r = u["row"].as_i64().or_else(|| u["行"].as_i64()).unwrap_or(0).clamp(0, 3) as i32;
            let c = u["col"].as_i64().or_else(|| u["列"].as_i64()).unwrap_or(0).clamp(0, 6) as i32;
            let mut items: Vec<Name> = Vec::new();
            for it in u["items"].as_array().into_iter().flatten().chain(u["装备"].as_array().into_iter().flatten()) {
                if let Some(s) = it.as_str() { items.push(Name::new(&norm_item_name(s))); }
            }
            Some((name, star, (r, c), items))
        } else { None }
    }).collect()
}

fn parse_names(v: &serde_json::Value) -> Vec<Name> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(|s| Name::new(&norm_aug_name(s)))).collect()
}

fn load_ranges(data_dir: &std::path::Path) -> HashMap<String, f64> {
    let p = data_dir.join("unit_ranges.json");
    let mut out = HashMap::new();
    if let Ok(s) = std::fs::read_to_string(p) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
            if let Some(m) = v.as_object() {
                for (k, val) in m { if let Some(f) = val.as_f64() { out.insert(k.clone(), f); } }
            }
        }
    }
    out
}

fn spec_from_json(v: &serde_json::Value, rules: &Arc<Rules>, ranges: &HashMap<String, f64>) -> Result<Spec, String> {
    let mut home = parse_board(&v["home"]);
    let away = parse_board(&v["away"]);
    // Deduplicate coordinates defensively (in case caller passes overlapping cells)
    let mut seen = HashSet::new();
    for u in home.iter_mut() {
        if u.2 .0 < 0 || u.2 .0 > 3 || u.2 .1 < 0 || u.2 .1 > 6 { u.2 = (0, 0); }
    }
    if home.is_empty() || away.is_empty() { return Err("home/away 不能为空".into()); }
    if home.len() > MAXU { home.truncate(MAXU); }
    let n = home.len();
    for u in home.iter() { seen.insert(u.2); }
    let hl = v["home_level"].as_i64().or_else(|| v["level"].as_i64()).unwrap_or(n as i64).max(n as i64);
    let al = v["away_level"].as_i64().unwrap_or(away.len() as i64).max(away.len() as i64);
    let home_ranges: Vec<f64> = home.iter().map(|u| ranges.get(&u.0).copied().unwrap_or(1.5)).collect();
    let away_ranges: Vec<f64> = away.iter().map(|u| ranges.get(&u.0).copied().unwrap_or(1.5)).collect();
    let stage = v["stage"].as_u64().unwrap_or(4).clamp(1, 9) as u32;
    let round_num = v["round"].as_u64().unwrap_or(2).clamp(1, 7) as u32;

    let mut carry_idx: Vec<usize> = v["carry_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).filter(|&i| i < n).collect())
        .unwrap_or_default();
    let mut tank_idx: Vec<usize> = v["tank_idx"].as_array()
        .map(|a| a.iter().filter_map(|x| x.as_u64().map(|u| u as usize)).filter(|&i| i < n).collect())
        .unwrap_or_default();

    if carry_idx.is_empty() {
        let mut carry_scores: Vec<(usize, f64)> = home.iter().enumerate().map(|(i, u)| {
            let items = u.3.len() as f64;
            let row = u.2 .0 as f64;
            let row_pen = if row >= 3.0 { 2.5 } else if row == 2.0 { 0.4 } else { 0.0 };
            let sc = items * 3.0 + if home_ranges[i] >= 3.0 { 1.6 } else { 0.0 } - row_pen;
            (i, sc)
        }).collect();
        carry_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        carry_idx = carry_scores.iter().take(2.min(n)).map(|x| x.0).collect();
    }
    if tank_idx.is_empty() {
        let mut t_order: Vec<usize> = (0..n).filter(|i| !carry_idx.contains(i)).collect();
        t_order.sort_by_key(|&i| (if home[i].2 .0 >= 2 { 0 } else { 1 }, -(home[i].3.len() as i64)));
        tank_idx = t_order.into_iter().take(2).collect();
        if tank_idx.is_empty() { tank_idx = vec![0]; }
    }

    let mut away_best_i = 0; let mut away_best_s = -1e9f64;
    for (i, u) in away.iter().enumerate() {
        let items = u.3.len() as f64;
        let row_pen = if u.2 .0 >= 3 { 3.0 } else { 0.0 };
        let sc = items * 3.0 + if away_ranges[i] >= 3.0 { 1.6 } else { 0.0 } - row_pen;
        if sc > away_best_s { away_best_s = sc; away_best_i = i; }
    }
    let base_damage = rules.base_damage.get(stage as usize).copied().unwrap_or(6.0);
    let away_main_c = away_best_i.min(away.len().saturating_sub(1));
    Ok(Spec {
        home_base: home, away_base: away, home_level: hl, away_level: al,
        home_gold: v["home_gold"].as_f64().or_else(|| v["gold"].as_f64()).unwrap_or(50.0), away_gold: v["away_gold"].as_f64().unwrap_or(50.0),
        home_hp: v["home_hp"].as_f64().or_else(|| v["hp"].as_f64()).unwrap_or(100.0), away_hp: v["away_hp"].as_f64().unwrap_or(100.0),
        carry_idx, tank_idx, home_ranges, away_main_carry: away_main_c, n_home: n,
        stage, round_num,
        home_augments: parse_names(&v["home_augments"]), away_augments: parse_names(&v["away_augments"]),
        home_charms: parse_names(&v["home_charms"]), away_charms: parse_names(&v["away_charms"]),
        base_damage,
    })
}

fn default_pos(spec: &Spec) -> Pos {
    let mut p = [0u8; MAXU];
    for i in 0..spec.n_home { p[i] = (spec.home_base[i].2 .0 * 7 + spec.home_base[i].2 .1) as u8; }
    p
}
fn mirror_x(pos: &Pos, n: usize) -> Pos {
    let mut out = *pos;
    for i in 0..n { out[i] = (pos[i] / 7) * 7 + (6 - pos[i] % 7); }
    out
}
fn unique_pos(p: &Pos, n: usize) -> Pos {
    let mut out = *p; let mut seen = [false; 28];
    for i in 0..n {
        let mut c = out[i];
        if c >= 28 || seen[c as usize] {
            for k in 0..28u8 { if !seen[k as usize] { c = k; break; } }
        }
        out[i] = c; seen[c as usize] = true;
    }
    out
}
fn pos_json(p: &Pos, n: usize) -> serde_json::Value {
    serde_json::Value::Array(p[..n].iter().map(|&c| serde_json::json!([c / 7, c % 7])).collect())
}
fn pos_from_json(v: &serde_json::Value, n: usize) -> Option<Pos> {
    let arr = v.as_array()?;
    if arr.len() != n { return None; }
    let mut p = [0u8; MAXU];
    for i in 0..n {
        let r = arr[i][0].as_i64()?; let c = arr[i][1].as_i64()?;
        if r < 0 || r > 3 || c < 0 || c > 6 { return None; }
        p[i] = (r * 7 + c) as u8;
    }
    Some(unique_pos(&p, n))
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
        let m = Match::new(rules.clone(), data.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image.clone());
        ef.early_rule = None;
        ef.max_seconds = None;
        ef.first_update_in_start_frame = true;
        Worker { _image: image, m, ef, rnd: rnd.clone() }
    }

    /// Returns (win_draw in {1.0, 0.5, 0.0}, enemy_player_hp_lost, our_player_hp_lost)
    fn fight_debug(&mut self, spec: &Spec, hp: &Pos, away_units: &[Unit], seed: u64) -> serde_json::Value {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(hp[i]); }
        let ov = HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(spec.home_gold) }),
            (1usize, BoardOverride { units: away_units.to_vec(), augments: vec![], level: Some(spec.away_level), gold: Some(spec.away_gold) }),
        ]);
        self.m.players[0].health = spec.home_hp;
        self.m.players[1].health = spec.away_hp;
        self.ef.overrides = ov;
        self.ef.early_rule = None;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &spec.home_charms, &spec.away_charms, &spec.home_augments, &spec.away_augments);
        serde_json::json!({"home_won": r.home_won, "home_left": r.home_left, "away_left": r.away_left, "no_data": self.ef.stats.no_data.iter().map(|(k, v)| (k.as_str(), *v)).collect::<std::collections::HashMap<&str, usize>>()})
    }

    fn fight_one(&mut self, spec: &Spec, hp: &Pos, away_units: &[Unit], seed: u64) -> (f64, f64, f64) {
        let mut units_h = spec.home_base.clone();
        for i in 0..spec.n_home { units_h[i].2 = rc_of(hp[i]); }
        let ov = HashMap::from([
            (0usize, BoardOverride { units: units_h, augments: vec![], level: Some(spec.home_level), gold: Some(spec.home_gold) }),
            (1usize, BoardOverride { units: away_units.to_vec(), augments: vec![], level: Some(spec.away_level), gold: Some(spec.away_gold) }),
        ]);
        self.m.players[0].health = spec.home_hp;
        self.m.players[1].health = spec.away_hp;
        self.ef.overrides = ov;
        self.ef.early_rule = None;
        self.ef.max_seconds = None;
        self.m.rand = Box::new(tft_rng::PyRandom::new(seed as u128));
        let r = self.ef.fight_full(&mut self.m, 0, Some(1), &self.rnd, &spec.home_charms, &spec.away_charms, &spec.home_augments, &spec.away_augments);
        // Exact frame.rs damage formula: non-winner takes base_damage[stage] + sum(round_half_up(TacticianDamage of surviving units)),
        // modified by player.taken_damage (IncomingDamage multipliers from augments/charms). Draw = both take damage!
        let td_sum = |v: &Vec<f64>| v.iter().map(|&x| ((x + 0.5).floor()) as f64).sum::<f64>();
        let p0 = &self.m.players[0];
        let p1 = &self.m.players[1];
        // frame.rs: player 1 (away) is hurt by result.home_left (home's survivors);
        //           player 0 (home) is hurt by result.away_left (away's survivors).
        let enemy_dmg = p1.taken_damage(spec.base_damage + td_sum(&r.home_left));
        let my_dmg = p0.taken_damage(spec.base_damage + td_sum(&r.away_left));
        match r.home_won {
            Some(true) => (1.0, enemy_dmg, 0.0),
            Some(false) => (0.0, 0.0, my_dmg),
            None => (0.5, enemy_dmg, my_dmg),
        }
    }
}

// Job: (gen, pos, away_slot, seed_id, tag) — tag 0 = explore, tag 1 = verify
type Job = (u64, Pos, u16, u32, u8);

struct Pool {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    gen: AtomicU64,
    stop_search: AtomicBool, // set true on hard deadline so workers idle immediately
    obs: Mutex<HashMap<u64, HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>>>,
    verif: Mutex<HashMap<u64, HashMap<(Pos, u16, u32), (f64, f64, f64)>>>,
    games_done: AtomicU64,
    away_boards: Arc<RwLock<Vec<Vec<Unit>>>>,
    cur_spec: Arc<RwLock<Option<Spec>>>,
    cur_rnd: Arc<RwLock<Option<Round>>>,
    seed_base: AtomicU64,
}

struct Engine {
    pool: Arc<Pool>,
    threads: usize,
}

impl Engine {
    fn new(threads: usize, rules: &Arc<Rules>, data: &Arc<ShopData>) -> Self {
        let pool = Arc::new(Pool {
            queue: Mutex::new(VecDeque::new()), cv: Condvar::new(),
            gen: AtomicU64::new(1), stop_search: AtomicBool::new(false),
            obs: Mutex::new(HashMap::new()), verif: Mutex::new(HashMap::new()),
            games_done: AtomicU64::new(0),
            away_boards: Arc::new(RwLock::new(Vec::new())),
            cur_spec: Arc::new(RwLock::new(None)), cur_rnd: Arc::new(RwLock::new(None)),
            seed_base: AtomicU64::new(100_003),
        });
        for _tid in 0..threads {
            let pool = pool.clone();
            let rules = rules.clone(); let data = data.clone();
            std::thread::spawn(move || {
                let mut w_opt: Option<Worker> = None;
                loop {
                    // Check stop flag without holding queue lock
                    if pool.stop_search.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    let job_opt = {
                        let mut q = pool.queue.lock().unwrap();
                        loop {
                            if pool.stop_search.load(Ordering::Relaxed) { break None; }
                            let g = pool.gen.load(Ordering::Relaxed);
                            let mut found: Option<Job> = None;
                            while let Some(head) = q.front().copied() {
                                if head.0 != g { q.pop_front(); continue; }
                                q.pop_front();
                                found = Some(head);
                                break;
                            }
                            if found.is_some() { break found; }
                            let (g2, _) = pool.cv.wait_timeout(q, Duration::from_millis(10)).unwrap();
                            q = g2;
                        }
                    };
                    let Some((jg, pos, oi, si, tag)) = job_opt else { continue };
                    if pool.stop_search.load(Ordering::Relaxed) || pool.gen.load(Ordering::Relaxed) != jg { continue; }

                    let spec = { pool.cur_spec.read().unwrap().clone() };
                    let rnd = { pool.cur_rnd.read().unwrap().clone() };
                    let (Some(spec), Some(rnd)) = (spec, rnd) else { continue };

                    if w_opt.is_none() {
                        let mut w = Worker::new(&rules, &data, &rnd);
                        let _ = w.fight_one(&spec, &default_pos(&spec), &spec.away_base, 4242);
                        w_opt = Some(w);
                    }
                    if pool.stop_search.load(Ordering::Relaxed) || pool.gen.load(Ordering::Relaxed) != jg { continue; }

                    let ab = {
                        let b = pool.away_boards.read().unwrap();
                        if b.is_empty() { spec.away_base.clone() } else { b[oi as usize % b.len()].clone() }
                    };
                    let seed = pool.seed_base.load(Ordering::Relaxed).wrapping_add((si as u64).wrapping_mul(7919));
                    let (wd, ed, md) = w_opt.as_mut().unwrap().fight_one(&spec, &pos, &ab, seed);
                    if tag == 1 {
                        let mut vm = pool.verif.lock().unwrap();
                        vm.retain(|&k, _| k == jg);
                        vm.entry(jg).or_default().insert((pos, oi, si), (wd, ed, md));
                    } else {
                        let mut om = pool.obs.lock().unwrap();
                        om.retain(|&k, _| k == jg);
                        om.entry(jg).or_default().entry(pos).or_default().insert((oi, si), (wd, ed, md));
                    }
                    pool.games_done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        Engine { pool, threads }
    }

    /// Push single-fight jobs up to `max_pending` total items in queue; returns number pushed.
    fn top_up(&self, mut jobs: Vec<Job>, front: bool, max_pending: usize) -> usize {
        let mut pushed = 0;
        {
            let mut q = self.pool.queue.lock().unwrap();
            let cur_gen = self.pool.gen.load(Ordering::Relaxed);
            let pending = q.iter().filter(|x| x.0 == cur_gen).count();
            if pending >= max_pending { return 0; }
            let room = max_pending - pending;
            for j in jobs.drain(..).take(room) {
                if front { q.push_front(j); } else { q.push_back(j); }
                pushed += 1;
            }
        }
        if pushed > 0 { self.pool.cv.notify_all(); }
        pushed
    }

    fn bump_gen(&self) -> u64 {
        let g = self.pool.gen.fetch_add(1, Ordering::Relaxed) + 1;
        self.pool.queue.lock().unwrap().retain(|x| x.0 == g);
        self.pool.cv.notify_all();
        g
    }
}

// ---------------- Priors (generic, no hero names) ----------------

fn mutate_home(rng: &mut Rng, pos: &Pos, n: usize, carry_idx: &[usize]) -> Pos {
    let mut p = *pos;
    let m = rng.f64();
    if m < 0.30 {
        let i = if rng.f64() < 0.55 && !carry_idx.is_empty() { carry_idx[rng.gen(carry_idx.len())] } else { rng.gen(n) };
        p[i] = rng.gen(28) as u8;
    } else if m < 0.58 { p.swap(rng.gen(n), rng.gen(n)); }
    else if m < 0.80 { p[rng.gen(n)] = rng.gen(28) as u8; p[rng.gen(n)] = rng.gen(28) as u8; }
    else if m < 0.93 {
        let i = if carry_idx.is_empty() { 0 } else { carry_idx[rng.gen(carry_idx.len())] };
        let (r, c) = rc_of(p[i]);
        p[i] = ((r + (rng.gen(3) as i32 - 1)).clamp(0, 3) as u8) * 7 + ((c + (rng.gen(5) as i32 - 2)).clamp(0, 6) as u8);
    } else { p = mirror_x(pos, n); }
    unique_pos(&p, n)
}

fn prior_pos(rng: &mut Rng, spec: &Spec) -> Pos {
    let n = spec.n_home;
    if rng.f64() < 0.22 {
        let mut cells: Vec<u8> = (0..28).collect();
        for i in 0..n { let j = i + rng.gen(28 - i); cells.swap(i, j); }
        let mut p = [0u8; MAXU]; p[..n].copy_from_slice(&cells[..n]);
        return p;
    }
    let mut used = [false; 28]; let mut pos = [0u8; MAXU];
    let flank_side: i32 = if rng.f64() < 0.5 { 0 } else { 6 };
    let melee_carry = [(2,0),(2,6),(1,0),(1,6),(3,0),(3,6),(2,1),(2,5),(3,1),(3,5),(1,1),(1,5),(0,0),(0,6)];
    let ranged_carry = [(0,0),(0,6),(0,1),(0,5),(1,0),(1,6),(1,1),(1,5),(0,2),(0,4),(1,2),(1,4)];
    let tank_cells = [(3,3),(3,2),(3,4),(2,3),(2,2),(2,4),(3,1),(3,5),(3,0),(3,6)];
    let support_cells = [(1,3),(1,2),(1,4),(2,2),(2,4),(0,2),(0,4),(1,1),(1,5),(2,3),(0,3),(2,1),(2,5)];
    for i in 0..n {
        let is_carry = spec.carry_idx.contains(&i);
        let is_tank = spec.tank_idx.contains(&i) && !is_carry;
        let is_melee = spec.home_ranges.get(i).copied().unwrap_or(1.0) < 2.5;
        let primary = i == *spec.carry_idx.first().unwrap_or(&0);
        let candidates: Vec<(i32, i32)> = if is_carry {
            let bp = if is_melee { &melee_carry[..] } else { &ranged_carry[..] };
            if primary && rng.f64() < 0.6 {
                let flt: Vec<(i32, i32)> = bp.iter().filter(|(_, c)| (*c - flank_side).abs() <= 2).copied().collect();
                if !flt.is_empty() { flt } else { bp.to_vec() }
            } else if !primary {
                bp.iter().filter(|(_, c)| (*c - flank_side).abs() >= 3).copied().chain(bp.iter().copied()).collect()
            } else { bp.to_vec() }
        } else if is_tank { tank_cells.to_vec() } else { support_cells.to_vec() };
        let mut cands = candidates;
        for k in (1..cands.len()).rev() { let j = rng.gen(k + 1); cands.swap(k, j); }
        let mut placed = false;
        for (r, c) in cands {
            let cell = (r * 7 + c) as usize;
            if cell < 28 && !used[cell] { used[cell] = true; pos[i] = cell as u8; placed = true; break; }
        }
        if !placed {
            for cell in 0..28usize { if !used[cell] { used[cell] = true; pos[i] = cell as u8; break; } }
        }
    }
    pos
}

fn mutate_opp(rng: &mut Rng, away: &[Unit], spec: &Spec, kind: u32) -> Vec<Unit> {
    // Generate plausible counter-placements for the opponent (all generic geometry/range based, no hero names).
    let mut ab = away.to_vec();
    let n = ab.len();
    if n == 0 { return ab; }

    // Identify opponent's main carry & tanks generically
    let mut best_i = 0; let mut best_s = -1e9f64;
    for (i, u) in ab.iter().enumerate() {
        let items = u.3.len() as f64;
        let row_pen = if u.2 .0 >= 3 { 3.0 } else { 0.0 };
        let sc = items * 3.0 + 0.5 - row_pen;
        if sc > best_s { best_s = sc; best_i = i; }
    }
    let opp_c = best_i;
    let (cr, cc) = ab[opp_c].2;

    // Our primary carry's cell (in simulator coordinates where away board is already in its own pre-mirror frame)
    // Note: in build_opp_variations, `away_base` is in simulator's own-half frame (row 0 back..3 front).
    let our_c = *spec.carry_idx.first().unwrap_or(&0);
    let our_rc = spec.home_base[our_c].2;
    // Opponent's units face our board mirrored: our (r, c) appears at their (7 - r)?? No: opponent's own-half frame
    // also has row 0 back..3 front. When comparing positions inside the away frame, our carry's row in away's own-half
    // is symmetric (both row 0 = back). Column of our carry as seen on away's half = 6 - our_c_col (since away faces us mirrored).
    let our_c_in_away_col = 6 - our_rc.1;

    match kind % 5 {
        0 => {
            // Mirror flank: shift opponent carry to opposite flank (mirror col around 3)
            let target_c = 6 - cc;
            // swap with unit nearest target_c on similar row
            let mut swap_j = opp_c;
            let mut best_d = 99;
            for j in 0..n {
                if j == opp_c { continue; }
                let d = (ab[j].2 .1 - target_c).abs() + (ab[j].2 .0 - cr).abs();
                if d < best_d { best_d = d; swap_j = j; }
            }
            ab.swap(opp_c, swap_j);
        }
        1 => {
            // Opp carry moves away from our carry's lane (choose opposite side columns)
            let side_left = our_c_in_away_col >= 3;
            let candidates: Vec<(i32, i32)> = if side_left {
                vec![(0, 5), (0, 6), (0, 4), (1, 5), (1, 6), (0, 3), (1, 4)]
            } else {
                vec![(0, 1), (0, 0), (0, 2), (1, 1), (1, 0), (0, 3), (1, 2)]
            };
            let mut used: HashSet<(i32, i32)> = ab.iter().enumerate().filter(|(k, _)| *k != opp_c).map(|(_, u)| u.2).collect();
            for cell in candidates {
                if !used.contains(&cell) { ab[opp_c].2 = cell; break; }
            }
        }
        2 => {
            // Opp frontline shifts to block/intercept our carry's lane (align tank column with our carry)
            for j in 0..n {
                if j == opp_c { continue; }
                if ab[j].2 .0 >= 2 { // frontline row in own-half
                    let target_c = our_c_in_away_col.clamp(0, 6);
                    // move toward target_c by 1-2 cols to a free cell in rows 2..3
                    let mut cands = Vec::new();
                    for dc in 0..=3 {
                        for &sg in &[1, -1] {
                            let c = target_c + sg * dc;
                            if (0..7).contains(&c) { cands.push((ab[j].2 .0, c)); cands.push(((ab[j].2 .0 - 1).max(1), c)); }
                        }
                    }
                    let used: HashSet<(i32, i32)> = ab.iter().enumerate().filter(|(k, _)| *k != j).map(|(_, u)| u.2).collect();
                    for cell in cands { if !used.contains(&cell) { ab[j].2 = cell; break; } }
                    break;
                }
            }
        }
        3 => {
            // Small perturbation: 1-2 swaps on adjacent-ish cells (plausible micro adjustment, not random chaos)
            let a = rng.gen(n);
            let (r1, c1) = ab[a].2;
            let mut best_j = a; let mut best_d = 99;
            for j in 0..n {
                if j == a { continue; }
                let (r2, c2) = ab[j].2;
                let d = (r1 - r2).abs() + (c1 - c2).abs();
                if d <= 3 && d < best_d { best_d = d; best_j = j; }
            }
            if best_j != a { ab.swap(a, best_j); }
            else {
                // shift carry by 1 hex
                for (dr, dc) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
                    let nc = (cc + dc).clamp(0, 6); let nr = (cr + dr).clamp(0, 3);
                    if (0..n).all(|k| k == opp_c || ab[k].2 != (nr, nc)) { ab[opp_c].2 = (nr, nc); break; }
                }
            }
        }
        _ => {
            // Combine: flank mirror + frontline adjustment
            let mut ab2 = mutate_opp(rng, ab.as_slice(), spec, 0);
            let k = (opp_c + 1) % n;
            let (rr, ccol) = ab2[k].2;
            let nc = (ccol + if rng.f64() < 0.5 { 1 } else { -1 }).clamp(0, 6);
            if (0..n).all(|m| m == k || ab2[m].2 != (rr, nc)) { ab2[k].2 = (rr, nc); }
            ab = ab2;
        }
    }
    ab
}

fn build_opp_variations(spec: &Spec, seed: u64, n_target: usize) -> Vec<Vec<Unit>> {
    let base = &spec.away_base;
    let mut out: Vec<Vec<Unit>> = vec![base.clone()];
    let mut seen: HashSet<Vec<(i32, i32)>> = HashSet::new();
    seen.insert(base.iter().map(|u| u.2).collect());
    let mirror_base: Vec<Unit> = base.iter().map(|u| (u.0.clone(), u.1, (u.2.0, 6 - u.2.1), u.3.clone())).collect();
    let mk = mirror_base.iter().map(|u| u.2).collect();
    if !seen.contains(&mk) { seen.insert(mk); out.push(mirror_base); }

    let mut rng = Rng(seed ^ 0x9e3779b97f4a7c15);
    let mut tries = 0;
    let mut kind = 0u32;
    while out.len() < n_target && tries < n_target * 50 {
        tries += 1;
        let src_idx = rng.gen(out.len().min(4));
        let ab = mutate_opp(&mut rng, &out[src_idx], spec, kind);
        kind += 1;
        let k: Vec<(i32, i32)> = ab.iter().map(|u| u.2).collect();
        if !seen.contains(&k) { seen.insert(k); out.push(ab); }
    }
    out
}

// ---------------- Metrics & modes ----------------

#[derive(Clone)]
struct ModeCfg {
    mode: String,          // "win" | "hp" | "survive"
    home_hp: f64,
    stay_w: f64,
    n_slots: usize,
}

/// Aggregate per candidate from (oi, si) -> (wd, enemy_lost, my_lost).
/// Returns (net_hp, win_rate, elim_prob, my_lost_avg, n).
fn compute_metrics(obs: &HashMap<(u16, u32), (f64, f64, f64)>, cfg: &ModeCfg) -> (f64, f64, f64, f64, usize) {
    // Sample-count weighted mean: callers assign (oi, si) keys with frequency proportional to opponent-slot probability.
    // Shrunk toward a neutral prior with 1 pseudo-game to reduce n=2 noise.
    let mut n = 0.0; let mut wd_s = 0.0; let mut net_s = 0.0; let mut elim_s = 0.0; let mut md_s = 0.0;
    for v in obs.values() { let (wd, ed, md) = *v;
        n += 1.0; wd_s += wd; net_s += ed - md; elim_s += if md >= cfg.home_hp { 1.0 } else { 0.0 }; md_s += md;
    }
    if n <= 0.0 { return (0.0, 0.0, 1.0, 0.0, 0); }
    let net = (net_s + 0.0) / (n + 0.5);
    let wr = (wd_s + 0.35) / (n + 1.0);
    let elim = elim_s / (n + 1.0);
    (net, wr, elim, md_s / n, n as usize)
}

fn score_for_mode(cfg: &ModeCfg, net_hp: f64, wr: f64, elim: f64, n: usize) -> f64 {
    let conf = (n as f64) / (n as f64 + 5.0);
    let wpct = wr * 100.0;
    match cfg.mode.as_str() {
        // 胜率优先：胜率每 1% 记 1 分，净血量每点记 0.2 分微调
        "win" => (wpct + 0.2 * net_hp) * (0.35 + 0.65 * conf),
        // 生存优先：先压低被淘汰概率（每 1% 淘汰率 = 20 分惩罚），再少掉血，再看胜率
        "survive" => (-elim * 2000.0 + net_hp * 0.5 + wpct * 0.5) * (0.35 + 0.65 * conf),
        // 血量收益优先（默认）：预期净血量收益 + 少量胜率项防止平局偏好
        _ => (net_hp + 0.05 * wpct) * (0.35 + 0.65 * conf),
    }
}

fn score_metrics_full(cfg: &ModeCfg, obs: &HashMap<(u16, u32), (f64, f64, f64)>) -> (f64, (f64, f64, f64, f64, usize)) {
    let (hp_g, wr, el, md_avg, n) = compute_metrics(obs, cfg);
    let mut sc = score_for_mode(cfg, hp_g, wr, el, n);
    let _ = md_avg;
    (sc, (hp_g, wr, el, md_avg, n))
}

fn metrics_json(m: &(f64, f64, f64, f64, usize)) -> serde_json::Value {
    serde_json::json!({
        "net_hp": (m.0 * 100.0).round() / 100.0,
        "win_draw_rate": ((m.1) * 1000.0).round() / 1000.0,
        "elim_prob": (m.2 * 1000.0).round() / 1000.0,
        "my_hp_lost_avg": (m.3 * 100.0).round() / 100.0,
        "n": m.4,
    })
}

fn resolve_mode(req: &serde_json::Value, spec: &Spec) -> String {
    let m = req["mode"].as_str().unwrap_or("hp").to_lowercase();
    match m.as_str() {
        "win" | "hp" | "survive" => m,
        "auto" => {
            if spec.home_hp <= 25.0 { "survive".into() } else { "hp".into() }
        }
        _ => "hp".into(),
    }
}

fn find_round(rules: &Rules, stage: u32, number: u32) -> Round {
    rules.rounds.iter().find(|r| r.stage == stage && r.number == number)
        .or_else(|| rules.rounds.iter().find(|r| r.stage == stage && r.matchmade))
        .unwrap_or(&rules.rounds[0]).clone()
}

fn run_search(eng: &Engine, req: &serde_json::Value, rules: &Arc<Rules>, ranges: &HashMap<String, f64>) -> serde_json::Value {
    let t0 = Instant::now();
    let spec = match spec_from_json(req, rules, ranges) {
        Ok(s) => s, Err(e) => return serde_json::json!({"ok": false, "error": e}),
    };
    let rnd = find_round(rules, spec.stage, spec.round_num);
    let mode = resolve_mode(req, &spec);
    let budget = req["budget_ms"].as_f64().map(|ms| ms / 1000.0)
        .or_else(|| req["seconds"].as_f64())
        .unwrap_or(10.0).clamp(0.5, 600.0);
    let stay_w = req["stay_weight"].as_f64().unwrap_or(0.75).clamp(0.0, 1.0);
    let seed_nonce = req["seed"].as_u64().unwrap_or(123_456_789);

    let n_slots_target = if stay_w >= 0.999 { 1 } else { 6 };
    let away_boards = if n_slots_target <= 1 { vec![spec.away_base.clone()] }
        else { build_opp_variations(&spec, 444_000, n_slots_target) };
    let n_slots = away_boards.len();
    let n_var_used = (n_slots - 1).min(5);
    let slot_for_si = |si: u32| -> u16 {
        if stay_w >= 0.999 || n_var_used == 0 { return 0u16; }
        // Deterministic slot assignment per common seed index si with exact stay_w proportion over multiples of 20
        let b = (si % 20) as f64 / 20.0;
        if b < stay_w { 0u16 } else { (1 + (si as usize * 7 % n_var_used)) as u16 }
    };

    let ver_stay_w = req["ver_stay_weight"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0);
    let cfg = ModeCfg { mode: mode.clone(), home_hp: spec.home_hp, stay_w: ver_stay_w, n_slots };
    let cfg_explore = ModeCfg { mode: mode.clone(), home_hp: spec.home_hp, stay_w, n_slots };

    eng.pool.stop_search.store(false, Ordering::Relaxed);
    *eng.pool.away_boards.write().unwrap() = away_boards.clone();
    *eng.pool.cur_spec.write().unwrap() = Some(spec.clone());
    *eng.pool.cur_rnd.write().unwrap() = Some(rnd);
    eng.pool.obs.lock().unwrap().clear();
    eng.pool.verif.lock().unwrap().clear();
    eng.pool.games_done.store(0, Ordering::Relaxed);
    // Common seed base is deterministic given req seed_nonce so CRN pairs line up across positions within one call
    eng.pool.seed_base.store(10_000_000 + (seed_nonce % 1_000_000), Ordering::Relaxed);
    let cur_gen = eng.bump_gen();

    let mut rng = Rng(77_777 ^ seed_nonce.wrapping_mul(2_654_435_761));
    let base_pos = default_pos(&spec);
    let mx_pos = mirror_x(&base_pos, spec.n_home);

    let two_phase = budget >= 5.0;
    let verif_slice = if two_phase { (budget * 0.22).clamp(0.6, 6.0).min(budget * 0.38) } else { 0.08 };
    let explore_end_s = (budget - verif_slice).max(budget * 0.5).max(0.2);

    let max_candidates: usize = if !two_phase {
        let est_games = ((if eng.threads <= 4 { 13.0 } else { 100.0 }) * budget) as usize;
        (est_games / 3).clamp(4, if eng.threads <= 4 { 10 } else { 40 })
    } else if eng.threads <= 4 {
        ((budget * 10.0) as usize).clamp(8, 48)
    } else {
        ((budget * 60.0) as usize).clamp(20, 200)
    };
    let mut cand_list: Vec<Pos> = vec![base_pos];
    let mut cand_seen: HashSet<Pos> = HashSet::new();
    cand_seen.insert(base_pos);
    let mut push_cand = |p: Pos, list: &mut Vec<Pos>, set: &mut HashSet<Pos>| -> bool {
        let pu = unique_pos(&p, spec.n_home);
        if pu != p { return false; }
        if set.contains(&pu) { return false; }
        set.insert(pu);
        list.push(pu);
        true
    };
    if mx_pos != base_pos { push_cand(mx_pos, &mut cand_list, &mut cand_seen); }
    if let Some(wa) = req["warm_start_positions"].as_array() {
        for v in wa {
            if let Some(p) = pos_from_json(v, spec.n_home) { push_cand(p, &mut cand_list, &mut cand_seen); }
        }
    }
    // Initial pool: mix of prior positions and single-carry/swap moves from base_pos
    while cand_list.len() < max_candidates {
        let m = rng.f64();
        let p = if m < 0.35 {
            // 1-step neighbor of base_pos (single unit move or swap) — high chance of small robust improvement
            mutate_home(&mut rng, &base_pos, spec.n_home, &spec.carry_idx)
        } else if m < 0.45 && cand_list.len() > 1 {
            let idx = rng.gen(cand_list.len());
            let chosen_p = cand_list[idx];
            mutate_home(&mut rng, &chosen_p, spec.n_home, &spec.carry_idx)
        } else {
            prior_pos(&mut rng, &spec)
        };
        push_cand(p, &mut cand_list, &mut cand_seen);
    }

    // Track per-candidate next common seed index to assign (ensures everyone evaluates si = 0, 1, 2, ... in order!)
    let mut next_si: HashMap<Pos, u32> = HashMap::new();
    for &p in &cand_list { next_si.insert(p, 0); }

    let mut obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();

    // Compute CRN-paired score for candidate p vs base_pos using shared si indices [0..k) where k = p's coverage
    let paired_stats = |p: &Pos, obs_map: &HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>| -> (f64, (f64, f64, f64, f64, usize)) {
        let empty_p = HashMap::new();
        let mp = obs_map.get(p).unwrap_or(&empty_p);
        let mb = obs_map.get(&base_pos).unwrap_or(&empty_p);
        // Keys shared between p and base_pos (both current-slot and variation keys)
        let mut sub_p: HashMap<(u16, u32), (f64, f64, f64)> = HashMap::new();
        for (k, &v) in mp.iter() { if mb.contains_key(k) { sub_p.insert(*k, v); } }
        let use_shared = sub_p.len() >= 2;
        let eff_p = if use_shared { &sub_p } else { mp };
        let mut rm = compute_metrics(eff_p, &cfg_explore);
        // Compute paired difference vs base on the same shared keys -> reduce base variance out of scoring!
        if use_shared {
            let mut db = 0.0; let mut nb = 0.0; let mut wd_b = 0.0; let mut el_b = 0.0;
            let mut sub_b = HashMap::new();
            for k in sub_p.keys() {
                if let Some(&vb) = mb.get(k) {
                    sub_b.insert(*k, vb);
                    let (_, e, m) = vb;
                    db += e - m; nb += 1.0; wd_b += vb.0; el_b += if m >= spec.home_hp { 1.0 } else { 0.0 };
                }
            }
            let cm_b = compute_metrics(&sub_b, &cfg_explore);
            // Center candidate relative to base_pos: score = (candidate metric - base metric) so baseline is 0 by construction
            let rel_hp = rm.0 - cm_b.0;
            let rel_wr = (rm.1 - cm_b.1) * 100.0;
            let rel_elim = rm.2 - cm_b.2;
            let conf = (nb as f64) / (nb as f64 + 4.0);
            let sc = match mode.as_str() {
                "win" => (rel_wr + 0.2 * rel_hp) * (0.4 + 0.6 * conf),
                "survive" => (-rel_elim * 2000.0 + rel_hp * 0.6 + rel_wr * 0.4) * (0.4 + 0.6 * conf),
                _ => (rel_hp + 0.05 * rel_wr) * (0.4 + 0.6 * conf),
            };
            rm.4 = nb as usize;
            return (sc, rm);
        }
        (score_for_mode(&cfg_explore, rm.0, rm.1, rm.2, rm.4), rm)
    };

    let mut last_merge = Instant::now();
    while t0.elapsed().as_secs_f64() < explore_end_s {
        if last_merge.elapsed().as_millis() >= 50 {
            last_merge = Instant::now();
            let dm = eng.pool.obs.lock().unwrap();
            if let Some(cur_m) = dm.get(&cur_gen) { for (p, m) in cur_m.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); } }
        }

        let max_pend = (eng.threads * 3).clamp(6, 60);
        let pending = eng.pool.queue.lock().unwrap().iter().filter(|j| j.0 == cur_gen).count();
        if pending < max_pend {
            // Rank candidates by CRN score; prioritize those with LOW coverage of common si
            let mut ranked: Vec<(f64, Pos)> = cand_list.iter().map(|p| {
                (paired_stats(p, &obs).0, *p)
            }).collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

            // Keep queue bounded: push 1-2 common seeds per candidate for top candidates AND low-coverage candidates
            let mut jobs = Vec::new();
            // First: make sure base_pos always leads in common-seed coverage (so paired reference exists!)
            for &target_p in &[base_pos] {
                let si = *next_si.get(&target_p).unwrap_or(&0);
                if obs.get(&target_p).map_or(0, |m| m.len()) <= (eng.threads * 2) + 12 {
                    jobs.push((cur_gen, target_p, slot_for_si(si), si, 0u8));
                    next_si.insert(target_p, si + 1);
                }
            }
            if !two_phase {
                // Short burst: wavefront CRN on same si across all candidates (fewest obs first)
                let room = max_pend.saturating_sub(pending).max(1).min(eng.threads * 2);
                let mut progress_pool: Vec<Pos> = cand_list.clone();
                progress_pool.sort_by_key(|p| obs.get(p).map_or(0, |m| m.len()));
                for p in progress_pool.into_iter().take(room.max(eng.threads)) {
                    if jobs.len() >= max_pend { break; }
                    let si = *next_si.get(&p).unwrap_or(&0);
                    jobs.push((cur_gen, p, slot_for_si(si), si, 0u8));
                    next_si.insert(p, si + 1);
                }
            } else {
            // Top 50% candidates get another common seed; bottom candidates get advanced if coverage is tiny
            let top_n = (ranked.len() * 2 / 3).max(4);
            let room = (max_pend - pending).max(1).min(eng.threads * 2);
            for idx in 0..room {
                if jobs.len() >= max_pend { break; }
                let pick_p = if idx % 2 == 0 && !ranked.is_empty() {
                    ranked[idx % top_n].1
                } else {
                    // pick the candidate with smallest common-seed coverage
                    cand_list.iter().min_by_key(|p| obs.get(*p).map_or(0, |m| m.len())).copied().unwrap_or(base_pos)
                };
                let si = *next_si.get(&pick_p).unwrap_or(&0);
                // avoid queueing exact same (pos, si) twice if already queued? pending is small so ok
                jobs.push((cur_gen, pick_p, slot_for_si(si), si, 0u8));
                next_si.insert(pick_p, si + 1);
            }
            }
            eng.top_up(jobs, false, max_pend);
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Merge remaining explore results
    {
        let dm = eng.pool.obs.lock().unwrap();
        if let Some(cur_m) = dm.get(&cur_gen) { for (p, m) in cur_m.iter() { obs.entry(*p).or_default().extend(m.iter().map(|(&k, &v)| (k, v))); } }
    }
    let games_after_explore = eng.pool.games_done.load(Ordering::Relaxed);
    let explore_el = t0.elapsed().as_secs_f64().max(0.05);
    let gps = (games_after_explore as f64) / explore_el;

    let (final_pool, ver_obs): (Vec<Pos>, HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>) = if !two_phase {
        let mut rk: Vec<(f64, Pos)> = cand_list.iter().map(|p| (paired_stats(p, &obs).0, *p)).collect();
        rk.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut pool: Vec<Pos> = rk.iter().take(10).map(|x| x.1).collect();
        if !pool.contains(&base_pos) { pool.push(base_pos); }
        (pool, obs.clone())
    } else {
        (|| {
    // Select finalists for independent fresh-seed confirmation: top K by CRN score + base_pos
    let mut ranked: Vec<(f64, Pos)> = cand_list.iter().map(|p| (paired_stats(p, &obs).0, *p)).collect();
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let rem_budget = (budget - t0.elapsed().as_secs_f64() - 0.10).max(0.2);
    let eff_games = (gps * rem_budget * 0.85) as usize;

    // Only verify 4 finalists (or fewer if throughput very low) on common fresh seeds so each gets enough samples!
    let mut k_fin = if eng.threads <= 4 { 3 } else { 6 };
    k_fin = ((eff_games / 6).max(2)).min(k_fin).max(1);
    let mut final_pool: Vec<Pos> = Vec::new();
    for &(_, p) in &ranked {
        if !final_pool.contains(&p) { final_pool.push(p); if final_pool.len() >= k_fin { break; } }
    }
    if !final_pool.contains(&base_pos) {
        if final_pool.len() >= k_fin && !final_pool.is_empty() { let last = final_pool.len() - 1; final_pool[last] = base_pos; }
        else { final_pool.push(base_pos); }
    }

    // Common fresh verification pairs (never seen in exploration!): each pair = (oi, si_v)
    let mut ver_pairs: Vec<(u16, u32)> = Vec::new();
    let ver_start_si = 100_000u32;
    let m_eff = ((eff_games / final_pool.len().max(1)).max(4)).min(48);
    for r in 0..m_eff {
        let si = ver_start_si + r as u32;
        let oi: u16 = if ver_stay_w >= 0.999 || n_var_used == 0 { 0 } else {
            let b = (si % 20) as f64 / 20.0;
            if b < ver_stay_w { 0 } else { (1 + (si as usize * 7 % n_var_used)) as u16 }
        };
        ver_pairs.push((oi, si));
    }
    // Note: ver pairs use slot_for_si(si) with si in [100000..] -> deterministic slot mix with same stay_w ratio
    // IMPORTANT: exploration seeds used seed_base + si*7919 where si ∈ [0..N); verification uses si in [100000..] -> distinct seeds!

    let ver_gen = eng.bump_gen();
    eng.pool.verif.lock().unwrap().clear();
    let ver_deadline = t0 + Duration::from_secs_f64((budget - 0.08).max(t0.elapsed().as_secs_f64() + 0.1));

    // Round-robin by pair index across all candidates so partial completion is still paired!
    let mut ver_jobs: Vec<Job> = Vec::new();
    for &(oi, si) in &ver_pairs {
        for &p in &final_pool { ver_jobs.push((ver_gen, p, oi, si, 1u8)); }
    }
    let mut jidx = 0;
    while jidx < ver_jobs.len() && Instant::now() < ver_deadline {
        let batch: Vec<Job> = ver_jobs[jidx..(jidx + eng.threads * 2).min(ver_jobs.len())].to_vec();
        let np = eng.top_up(batch, false, eng.threads * 3);
        if np > 0 { jidx += np; }
        std::thread::sleep(Duration::from_millis(6));
    }

    let mut ver_obs: HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>> = HashMap::new();
    loop {
        {
            let vm = eng.pool.verif.lock().unwrap();
            if let Some(cur_v) = vm.get(&ver_gen) { for (&(p, oi, si), &v) in cur_v.iter() { ver_obs.entry(p).or_default().insert((oi, si), v); } }
        }
        if Instant::now() >= ver_deadline { break; }
        // check if all final_pool x ver_pairs keys collected
        let done = final_pool.iter().all(|p| ver_obs.get(p).map_or(false, |m| ver_pairs.iter().all(|(oi, si)| m.contains_key(&(*oi, *si)))));
        if done { break; }
        std::thread::sleep(Duration::from_millis(6));
    }
    eng.pool.stop_search.store(false, Ordering::Relaxed);
    // Do NOT bump_gen here: leave in-flight verification gen alive; next request clears maps and bumps gen.

            (final_pool, ver_obs)
        })()
    };

    // Compare base_pos vs each other finalist on the EXACT COMMON verification keys both completed
    let mb = ver_obs.get(&base_pos).cloned().unwrap_or_default();
    let compute_paired_verif = |p: &Pos| -> (f64, (f64, f64, f64, f64, usize)) {
        let mp = ver_obs.get(p).cloned().unwrap_or_default();
        let mut sp: HashMap<(u16, u32), (f64, f64, f64)> = HashMap::new();
        let mut sb: HashMap<(u16, u32), (f64, f64, f64)> = HashMap::new();
        for (&k, &v) in mp.iter() {
            if let Some(&vb) = mb.get(&k) { sp.insert(k, v); sb.insert(k, vb); }
        }
        if sp.len() >= 2 {
            let cm_p = compute_metrics(&sp, &cfg);
            let cm_b = compute_metrics(&sb, &cfg);
            let d_hp = cm_p.0 - cm_b.0;
            let d_wr = (cm_p.1 - cm_b.1) * 100.0;
            let d_el = cm_p.2 - cm_b.2;
            let n = sp.len();
            let conf = n as f64 / (n as f64 + 6.0);
            let d_sc = match mode.as_str() {
                "win" => (d_wr + 0.2 * d_hp) * (0.4 + 0.6 * conf),
                "survive" => (-d_el * 2000.0 + d_hp * 0.6 + d_wr * 0.4) * (0.4 + 0.6 * conf),
                _ => (d_hp + 0.05 * d_wr) * (0.4 + 0.6 * conf),
            };
            return (d_sc, (d_hp, cm_p.1, cm_p.2, cm_p.3, n));
        }
        // Fallback to exploration CRN if not enough verification samples completed
        let (esc, _) = paired_stats(p, &obs);
        let cm = compute_metrics(&mp, &cfg);
        (esc * 0.5, (cm.0 - compute_metrics(&mb, &cfg).0, cm.1, cm.2, cm.3, mp.len()))
    };

    let mut fin: Vec<(f64, Pos, (f64, f64, f64, f64, usize))> = final_pool.iter().map(|p| {
        let (s, m) = compute_paired_verif(p);
        (s, *p, m)
    }).collect();
    fin.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // Thresholds in paired units (score difference vs base_pos):
    // For win: > 4.0 (e.g. +4% win rate with shrink); survive: > 6.0 (real elim reduction); hp: > 0.6 HP net gain
    let min_gain = match mode.as_str() { "win" => 4.0, "survive" => 6.0, _ => 0.8 };
    // Win-rate guard: never accept a placement whose estimated win rate drops materially vs current,
    // unless net HP improvement is overwhelming (e.g. > 4 HP per game) and win rate loss is tiny (< 2%).
    let base_wr = compute_metrics(&mb, &cfg).1;
    let choose_ok = |cand: &Pos| -> Option<(f64, (f64, f64, f64, f64, usize))> {
        let (_, rm) = compute_paired_verif(cand);
        let wr_drop = base_wr - rm.1; // positive = win rate dropped
        let n = rm.4 as f64;
        // Paired win-rate drop margin (binomial noise on common seeds): allow ~1.5 pseudo-games of noise
        if mode != "win" && (wr_drop * n > 2.2 || (wr_drop > 0.02 && rm.0 < 4.0)) {
            return None;
        }
        let sc = if mode == "hp" {
            // Combined guard score: net_hp + win_rate small tie-break, with heavy penalty for any meaningful win rate loss
            rm.0 + rm.1 * 4.0 - if wr_drop > 0.03 { wr_drop * 30.0 } else { 0.0 }
        } else { score_for_mode(&cfg, rm.0, rm.1, rm.2, rm.4) };
        Some((sc, rm))
    };
    let mut guarded: Vec<(f64, Pos, (f64, f64, f64, f64, usize))> = fin.iter().filter_map(|x| {
        choose_ok(&x.1).map(|(sc, rm)| (sc, x.1, (x.2.0, rm.1, rm.2, rm.3, rm.4)))
    }).collect();
    // re-score candidates properly for hp guard by recomputing on full paired samples of base and cand:
    let base_rm = compute_metrics(&mb, &cfg);
    let mut best_cand: Option<(f64, Pos, (f64, f64, f64, f64, usize))> = None;
    let mut best_d_hp = 0.0;
    for x in &fin {
        if x.1 == base_pos { continue; }
        // Use direct paired diff on all common keys of mb and m_cand (not shrunk pair average)
        let mp = ver_obs.get(&x.1).cloned().unwrap_or_default();
        let mut sp = HashMap::new(); let mut sb = HashMap::new();
        for (&k, &v) in mp.iter() { if let Some(&vb) = mb.get(&k) { sp.insert(k, v); sb.insert(k, vb); } }
        let n = sp.len();
        let cp = compute_metrics(&sp, &cfg);
        let cb = compute_metrics(&sb, &cfg);
        let d_hp = cp.0 - cb.0;
        let d_wr = cp.1 - cb.1;
        let d_el = cp.2 - cb.2;
        let ok = match mode.as_str() {
            "win" => d_wr > 0.03 || (d_wr > 0.015 && d_hp > 2.0),
            "survive" => (d_el < -0.015 || (d_el < 0.0 && d_hp > 2.0)) || (d_el < 0.005 && d_hp > 2.0 && d_wr > -0.03),
            _ => (d_hp > 0.8 && d_wr > -0.025) || (d_wr > 0.06),
        };
        if ok && n >= 4 {
            let sc = match mode.as_str() {
                "win" => d_wr * 100.0 + 0.15 * d_hp,
                "survive" => -d_el * 2000.0 + d_hp * 0.5 + d_wr * 50.0,
                _ => d_hp + d_wr * 30.0,
            };
            if best_cand.as_ref().map_or(true, |b| sc > b.0) { best_cand = Some((sc, x.1, (d_hp, cp.1, cp.2, cp.3, n))); }
        }
    }
    let _ = guarded;
    let best = best_cand.unwrap_or((0.0, base_pos, (0.0, base_rm.1, base_rm.2, base_rm.3, 0)));
    let recommend_change = best.1 != base_pos;
    let chosen_pos: Pos = if recommend_change { best.1 } else { base_pos };

    let best_home: Vec<serde_json::Value> = (0..spec.n_home).map(|i| {
        let u = &spec.home_base[i];
        let (r, c) = rc_of(chosen_pos[i]);
        let items: Vec<&str> = u.3.iter().map(|n| n.as_str()).collect();
        serde_json::json!([u.0, u.1, r, c, items])
    }).collect();

    let alternatives: Vec<serde_json::Value> = fin.iter().map(|x| serde_json::json!({
        "positions": pos_json(&x.1, spec.n_home),
        "paired_score_vs_base": (x.0 * 100.0).round() / 100.0,
        "paired_delta_hp": (x.2.0 * 100.0).round() / 100.0,
        "win_draw_rate": x.2.1,
        "elim_prob": (x.2.2 * 1000.0).round() / 1000.0,
        "n_shared": x.2.4,
        "is_current": x.1 == base_pos,
    })).collect();

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // Build fork-contract `placements`: preserves input order & original name string, with chosen row/col
    let raw_home_arr = req["home"].as_array();
    let placements: Vec<serde_json::Value> = (0..spec.n_home).map(|i| {
        let u = &spec.home_base[i];
        let (r, c) = rc_of(chosen_pos[i]);
        let orig_name = raw_home_arr.and_then(|a| a.get(i)).map(|x| {
            if x.is_array() { x[0].as_str().unwrap_or("").to_string() }
            else { x["name"].as_str().or_else(|| x["名称"].as_str()).unwrap_or("").to_string() }
        }).filter(|s| !s.is_empty()).unwrap_or_else(|| u.0.clone());
        serde_json::json!({
            "name": orig_name,
            "cn_name": name_maps().da_to_zh.get(&u.0).cloned().unwrap_or(u.0.clone()),
            "id": u.0,
            "star": u.1,
            "row": r,
            "col": c,
            "slot": (r * 7 + c),
            "source": "field",
        })
    }).collect();
    let reason = if recommend_change {
        format!("找到更优站位：配对估计胜率变化与净血量改善优于原站位（模式 {}，样本 {} 组公共种子）", mode, best.2.4)
    } else {
        "当前站位已接近最优或提升不显著，保持原站位以避免过拟合噪声".to_string()
    };
    serde_json::json!({
        "ok": true,
        "placements": placements,
        "win_rate": (best.2.1 * 1000.0).round() / 1000.0,
        "net_hp": (best.2.0 * 100.0).round() / 100.0,
        "reason": reason,
        "mode": mode,
        "seconds_requested": budget,
        "actual_ms": elapsed_ms.round(),
        "threads": eng.threads,
        "games_done": eng.pool.games_done.load(Ordering::Relaxed),
        "games_explore": games_after_explore,
        "games_per_sec": (gps * 10.0).round() / 10.0,
        "archive_size": obs.len(),
        "early_stop": false,
        "stay_weight": stay_w,
        "recommend_change": recommend_change,
        "paired_score_vs_base": (best.0 * 100.0).round() / 100.0,
        "positions": pos_json(&chosen_pos, spec.n_home),
        "best_candidate_pos": pos_json(&best.1, spec.n_home),
        "current_pos": pos_json(&base_pos, spec.n_home),
        "best_home": best_home,
        "predicted": {
            "paired_net_hp_gain_vs_base": (best.2.0 * 100.0).round() / 100.0,
            "win_draw_rate": (best.2.1 * 1000.0).round() / 1000.0,
            "elim_prob": (best.2.2 * 1000.0).round() / 1000.0,
            "n_common": best.2.4,
        },
        "base_damage": spec.base_damage,
        "carry_idx": spec.carry_idx,
        "tank_idx": spec.tank_idx,
        "alternatives": alternatives,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: gwen_solve serve <data_dir> [threads] | once <data_dir> <req.json> <out.json> [threads]");
        std::process::exit(2);
    }
    let mode = args[1].as_str();
    let mut data_dir = std::path::PathBuf::from(&args[2]);
    if !data_dir.join("rules_set19.json").exists() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let cand = dir.join(&data_dir);
                if cand.join("rules_set19.json").exists() { data_dir = cand; }
                else {
                    let cand2 = dir.join("data");
                    if cand2.join("rules_set19.json").exists() { data_dir = cand2; }
                }
            }
        }
    }
    let abs_data = std::fs::canonicalize(&data_dir).unwrap_or_else(|_| data_dir.clone());
    std::env::set_var("TFT_DATA", &abs_data);
    std::env::set_var("TFT_ROOT", &abs_data);

    let threads: usize = match mode {
        "serve" => args.get(3).and_then(|s| s.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)),
        "once" => args.get(5).and_then(|s| s.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)),
        _ => std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
    }.clamp(1, 128);

    let rules = Arc::new(Rules::load_default());
    let shop = Arc::new(ShopData::load_default());
    let ranges = load_ranges(&abs_data);

    // Warm up on main thread BEFORE workers enable local dynamic names (initializes global ImageData + static n! caches)
    {
        let _img = Image::load_default();
        let image = Rc::new(Image::load_default());
        let mut m = Match::new(rules.clone(), shop.clone(), Box::new(tft_rng::PyRandom::new(1)), 8);
        let mut ef = EngineFight::new(image);
        ef.early_rule = None;
        ef.max_seconds = None;
        ef.first_update_in_start_frame = true;
        // Pick two real champion ids from rules/units via ranges keys or fixed known baseline fallback
        let mut names: Vec<String> = ranges.keys().filter(|k| k.ends_with("19") && !k.contains("Skin") && !k.contains("Chibi")).cloned().collect();
        names.sort();
        if names.len() >= 2 {
            let wu: Vec<Unit> = vec![
                (names[0].clone(), 2, (2, 3), vec![]),
                (names[1].clone(), 2, (2, 3), vec![]),
            ];
            let au: Vec<Unit> = vec![
                (names[2.min(names.len()-1)].clone(), 2, (1, 3), vec![]),
                (names[0].clone(), 2, (0, 3), vec![]),
            ];
            ef.overrides = HashMap::from([
                (0usize, BoardOverride { units: wu, augments: vec![], level: Some(4), gold: Some(30.0) }),
                (1usize, BoardOverride { units: au, augments: vec![], level: Some(4), gold: Some(30.0) }),
            ]);
            let rnd = find_round(&rules, 4, 2);
            let _ = ef.fight_full(&mut m, 0, Some(1), &rnd, &[], &[], &[], &[]);
        }
    }

    if mode == "debugfight" {
        let req_txt = std::fs::read_to_string(&args[3]).unwrap();
        let req: serde_json::Value = serde_json::from_str(req_txt.trim_start_matches('\u{feff}')).unwrap();
        let spec = spec_from_json(&req, &rules, &ranges).unwrap();
        let rnd = find_round(&rules, spec.stage, spec.round_num);
        let mut w = Worker::new(&rules, &shop, &rnd);
        let positions: Vec<Pos> = req["positions_list"].as_array().into_iter().flatten().filter_map(|v| pos_from_json(v, spec.n_home)).collect();
        let mut arr = Vec::new();
        for p in &positions {
            arr.push(w.fight_debug(&spec, p, &spec.away_base, 500_000));
        }
        std::fs::write(&args[4], serde_json::to_string(&serde_json::json!(arr)).unwrap()).unwrap();
        std::process::exit(0);
    }
    let eng = Arc::new(Engine::new(threads, &rules, &shop));
    // Pre-warm worker threads with tiny synthetic specs so first user request starts hot
    {
        let wr = serde_json::json!({
            "home": [["DA_Teemo19", 2, 2, 2, []]],
            "away": [["DA_Teemo19", 2, 2, 3, []]],
            "home_level": 3, "away_level": 3, "seconds": 0.01
        });
        // Push warm dummy jobs and give workers ~4s to finish warming (outside any user budget)
        let mut wspec = spec_from_json(&wr, &rules, &ranges).unwrap();
        wspec.stage = 2; wspec.base_damage = 2.0;
        let wrnd = find_round(&rules, 2, 2);
        *eng.pool.cur_spec.write().unwrap() = Some(wspec);
        *eng.pool.cur_rnd.write().unwrap() = Some(wrnd);
        *eng.pool.away_boards.write().unwrap() = vec![vec![("DA_Teemo19".into(), 2, (2, 3), vec![])]];
        eng.pool.obs.lock().unwrap().clear();
        let mut wjobs = Vec::new();
        for t in 0..threads * 2 { wjobs.push((eng.pool.gen.load(Ordering::Relaxed), [9u8; MAXU], (t % 1) as u16, 50_000 + t as u32, 0u8)); }
        eng.top_up(wjobs, false, threads * 4);
        // Wait until all threads have completed >=1 warm fight (or timeout 12s), so first real request starts hot
        let warm_t0 = Instant::now();
        while eng.pool.games_done.load(Ordering::Relaxed) < (threads as u64) && warm_t0.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(20));
        }
        eng.bump_gen();
        // clear ALL generation maps so warm jobs from old gens don't leak into first request
        eng.pool.obs.lock().unwrap().clear();
        eng.pool.verif.lock().unwrap().clear();
        eng.pool.games_done.store(0, Ordering::Relaxed);
    }

    match mode {
        "once" => {
            let req_txt = std::fs::read_to_string(&args[3]).unwrap();
            let req: serde_json::Value = serde_json::from_str(req_txt.trim_start_matches('\u{feff}')).unwrap();
            let mut out = run_search(&eng, &req, &rules, &ranges);
            if let Some(id) = req.get("id") { out["id"] = id.clone(); }
            std::fs::write(&args[4], serde_json::to_string(&out).unwrap()).unwrap();
            std::process::exit(0);
        }
        "serve" => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim_start_matches('\u{feff}').trim();
                if trimmed.is_empty() { continue; }
                let parsed: Result<serde_json::Value, _> = serde_json::from_str(trimmed);
                let Ok(req) = parsed else {
                    let mut so = stdout.lock();
                    let _ = writeln!(so, "{}", serde_json::json!({"ok": false, "error": "invalid json"}));
                    let _ = so.flush();
                    continue;
                };
                if req["cmd"].as_str() == Some("ping") || req["cmd"].as_str() == Some("health") {
                    let mut so = stdout.lock();
                    let mut resp = serde_json::json!({"ok": true, "pong": true, "threads": threads, "service": "gwen_solve"});
                    if let Some(id) = req.get("id") { resp["id"] = id.clone(); }
                    let _ = writeln!(so, "{}", serde_json::to_string(&resp).unwrap());
                    let _ = so.flush();
                    continue;
                }
                if req["cmd"].as_str() == Some("quit") {
                    std::process::exit(0);
                }
                let mut out = run_search(&eng, &req, &rules, &ranges);
                if let Some(id) = req.get("id") { out["id"] = id.clone(); }
                let mut so = stdout.lock();
                let _ = writeln!(so, "{}", serde_json::to_string(&out).unwrap());
                let _ = so.flush();
            }
            std::process::exit(0);
        }
        "evalpos" => {
            // gwen_solve evalpos <data_dir> <req_with_positions.json> <out.json> [threads]
            let req_txt = std::fs::read_to_string(&args[3]).unwrap();
            let req: serde_json::Value = serde_json::from_str(req_txt.trim_start_matches('\u{feff}')).unwrap();
            let spec = spec_from_json(&req, &rules, &ranges).unwrap();
            let rnd = find_round(&rules, spec.stage, spec.round_num);
            let positions: Vec<Pos> = req["positions_list"].as_array().into_iter().flatten().filter_map(|v| pos_from_json(v, spec.n_home)).collect();
            let n_seeds: u64 = req["n_seeds"].as_u64().unwrap_or(16);
            let stay_w: f64 = req["stay_weight"].as_f64().unwrap_or(0.5);
            let away_boards = build_opp_variations(&spec, 999_001, 8);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let total = positions.len() * n_seeds as usize;
            let out_arr: Vec<Mutex<Vec<(usize, f64, f64, f64)>>> = (0..total).map(|_| Mutex::new(Vec::new())).collect();
            // simple indexed output via AtomicUsize + Mutex Vec of slots
            let results: Arc<Vec<Mutex<Option<(f64, f64, f64)>>>> = Arc::new((0..total).map(|_| Mutex::new(None)).collect());
            let _ = out_arr;
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    let spec = spec.clone(); let rules = rules.clone(); let shop = shop.clone(); let rnd = rnd.clone();
                    let positions = positions.clone(); let away_boards = away_boards.clone(); let results = results.clone();
                    let next_ref = &next;
                    scope.spawn(move || {
                        let mut w = Worker::new(&rules, &shop, &rnd);
                        for _ in 0..total {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= total { break; }
                            let pi = idx / n_seeds as usize; let si = (idx % n_seeds as usize) as u64;
                            let oi = if stay_w >= 0.999 || away_boards.len() <= 1 { 0 } else {
                                if ((si % 100) as f64) < stay_w * 100.0 { 0 } else { 1 + (si as usize * 31 % (away_boards.len() - 1)) }
                            };
                            let r = w.fight_one(&spec, &positions[pi], &away_boards[oi], 500_000 + si * 7919);
                            *results[idx].lock().unwrap() = Some(r);
                        }
                    });
                }
            });
            let mut arr = Vec::new();
            for pi in 0..positions.len() {
                let mut m: HashMap<(u16, u32), (f64, f64, f64)> = HashMap::new();
                for si in 0..n_seeds as usize {
                    if let Some(r) = *results[pi * n_seeds as usize + si].lock().unwrap() {
                        m.insert((pi as u16, si as u32), r);
                    }
                }
                let cfg = ModeCfg { mode: resolve_mode(&req, &spec), home_hp: spec.home_hp, stay_w: 1.0, n_slots: 1 };
                // aggregate directly over all samples
                let mut hp = 0.0f64; let mut wr = 0.0f64; let mut el = 0.0f64; let mut n = 0.0f64;
                for v in m.values() { let (wd, e, l) = *v; hp += e - l; wr += wd; el += if l >= spec.home_hp { 1.0 } else { 0.0 }; n += 1.0; }
                let _ = cfg;
                arr.push(serde_json::json!({"index": pi, "win_draw_rate": ((wr/n.max(1.0))*1000.0).round()/1000.0, "net_hp": ((hp/n.max(1.0))*100.0).round()/100.0, "elim_prob": ((el/n.max(1.0))*1000.0).round()/1000.0, "n": n}));
            }
            std::fs::write(&args[4], serde_json::to_string(&serde_json::json!({"ok": true, "results": arr})).unwrap()).unwrap();
            std::process::exit(0);
        }
        _ => { eprintln!("unknown mode {}", mode); std::process::exit(2); }
    }
}
