//! Route C: standalone compact numeric auto-battler simulator.
//! Fixed-size stack arrays, no heap objects per entity, no script VM, no Rc<RefCell>.
use crate::data::{ChampData, Data, SkillProfile};
use std::sync::Arc;
use std::collections::HashMap;

pub const ROWS: i32 = 8;
pub const COLS: i32 = 7;
pub const NCELLS: usize = (ROWS * COLS) as usize;
pub const MAX_UNITS: usize = 36;
pub const SLOT_SIZE: f32 = 214.0;
pub const SQRT3_2: f32 = 0.8660254;

// Item behavioral flags (packed per unit as bit flags)
pub const IT_SHRED: u32 = 1 << 0;          // LastWhisper (armor shred)
pub const IT_SUNDER: u32 = 1 << 1;         // VoidStaff (MR shred)
pub const IT_MORELLO: u32 = 1 << 2;        // Morello / RedBuff burn + wound
pub const IT_IONIC_SPARK: u32 = 1 << 3;    // Ionic Spark item: MR aura + proc damage
pub const IT_SUNFIRE: u32 = 1 << 4;        // Sunfire burn
pub const IT_GUNBLADE: u32 = 1 << 5;       // Hextech Gunblade heal ally on spell damage
pub const IT_EDGE_OF_NIGHT: u32 = 1 << 6;  // Edge of Night shield at 50% hp
pub const IT_STERAKS: u32 = 1 << 7;        // Sterak's shield at low hp
pub const IT_GARGOYLE: u32 = 1 << 8;       // Gargoyle bonus armor/mr per targeter
pub const IT_CROWNGUARD: u32 = 1 << 9;     // Crownguard shield at start
pub const IT_TITAN: u32 = 1 << 10;         // Titan's Resolve stacking AS/AP/AD in combat
pub const IT_RAGE: u32 = 1 << 11;          // Guinsoo's Rageblade stacking AS per attack
pub const IT_RABADON: u32 = 1 << 12;       // Rabadon % AP amp
pub const IT_DEATHBLADE: u32 = 1 << 13;    // Deathblade % AD amp
pub const IT_HOJ: u32 = 1 << 14;           // Hand of Justice bonus AD/AP + omnivamp
pub const IT_GIANT_SLAYER: u32 = 1 << 15;  // Giant Slayer vs high HP
pub const IT_STRIKER_FLAIL: u32 = 1 << 16; // Striker's Flail
pub const IT_KRAKEN: u32 = 1 << 17;        // Kraken's Fury
pub const IT_PROTECTORS_VOW: u32 = 1 << 18; // Protector's Vow
pub const IT_ADAPTIVE: u32 = 1 << 19;      // Adaptive Helm mana/role
pub const IT_ARCHANGEL: u32 = 1 << 20;     // Archangel's Staff stacking AP
pub const IT_EMBLEM_HITMAKER: u32 = 1 << 21;
pub const IT_EMBLEM_OCEAN: u32 = 1 << 22;
pub const IT_EMBLEM_MOSHER: u32 = 1 << 23;
pub const IT_SHROUD: u32 = 1 << 24;        // Evenshroud MR shred aura
pub const IT_STATIKK: u32 = 1 << 25;
pub const IT_BT: u32 = 1 << 26;       // Static electricity artifact-like procs

// Status / state flags
const DEAD: u8 = 1;
const REVIVED: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub alive: bool,
    pub team: u8,          // 0 = home, 1 = away
    pub idx_in_team: u8,
    pub c: ChampId,
    pub star: u8,
    pub r: i8,
    pub col: i8,           // current position on 8x7 grid (away mirrored inside coords)
    pub cell: u8,
    pub hp: f32,
    pub max_hp: f32,
    pub shield: f32,
    pub shield_t: f32,
    pub ad: f32,           // multiplier, base 1.0
    pub ap: f32,           // multiplier, base 1.0
    pub as_base: f32,
    pub as_bonus: f32,     // additive bonus attack speed (e.g. +0.2 = +20%)
    pub armor: f32,
    pub mr: f32,
    pub mana: f32,
    pub mana_max: f32,
    pub mana_start: f32,
    pub mana_per_atk: f32,
    pub mana_per_sec: f32,
    pub mana_per_atk_item: f32,
    pub mana_mult_in: f32,
    pub role_tank_mg: bool,
    pub role_manaless: bool,
    pub banked_mana: f32,
    pub mana_lock_t: f32,
    pub bt_triggered: bool,
    pub enshroud_t: f32,
    pub dur_mult: f32,
    pub kayn_transformed: bool,
    pub moving_to: i16,        // reserved next cell during continuous movement (-1 = none)
    pub crit_c: f32,
    pub crit_d: f32,
    pub range_hex: f32,    // hexes
    pub ms: f32,           // cm/s
    pub omnivamp: f32,
    pub dmg_amp: f32,      // additive fraction e.g. 0.15 = +15%
    pub dmg_red: f32,      // additive fraction durability
    pub items_mask: u32,
    pub item_count: u8,
    // timers & state
    pub atk_cd: f32,       // time until next attack (seconds)
    pub cast_lock: f32,    // time left unable to act (casting windup or stunned)
    pub stun_t: f32,
    pub move_prog: f32,    // accumulated movement fraction toward next cell (cm travelled in current hop)
    pub target: i8,        // index in units array (-1 none)
    pub attack_counter: i32,
    pub cast_count: i32,
    pub buff_hits: u16,    // remaining enhanced attacks
    pub buff_mag: f32,     // per-hit bonus ratio for buff_attacks
    pub buff_type: u8,     // 1 phys, 2 magic
    pub ult_shred: f32,    // % AD buff from trait
    pub damage_dealt: f32,
    pub last_as_swap: f32,
    pub trait_mask: u64,
    pub burn_t: f32,
    pub burn_dps: f32,
    pub wound_t: f32,
    pub edge_triggered: bool,
    pub sterak_triggered: bool,
    pub taunt_t: f32,
    pub taunt_by: i8,
    pub has_taunt_cast: bool,
    pub passive_timer: f32,
    pub swords: f32,        // Kayle swords / Aphelios chakrams
    pub kayle_empower_t: f32,
    pub died_t: f32,
    pub taken: f32,
    pub px: f32,
    pub py: f32,
    pub skill_mult: f32,
    pub retarget_t: f32,
    pub untargetable_t: f32,
    pub deprior_t: f32,
    pub in_rng_t: f32,
    pub aa_cnt: u32,
}

pub type ChampId = u16;

#[inline]
pub fn half_up(r: i32) -> i32 {
    let mut v = (r & 1) + r;
    if v < 0 { v += 1; }
    v >> 1
}

#[inline]
pub fn hexdist_rc(r1: i32, c1: i32, r2: i32, c2: i32) -> i32 {
    let q1 = c1 - half_up(r1);
    let q2 = c2 - half_up(r2);
    ((r1 - r2).abs() + (q1 - q2).abs() + ((q1 + r1) - (q2 + r2)).abs()) >> 1
}

#[inline]
pub fn cell_of(r: i32, c: i32) -> usize { (r * COLS + c) as usize }

// Precompute hex neighbor table for 8x7
pub struct HexGrid {
    pub neighbors: [[u8; 6]; NCELLS],
    pub nneigh: [u8; NCELLS],
    pub wx: [f32; NCELLS],
    pub wy: [f32; NCELLS],
    pub next_step: [[u8; NCELLS]; NCELLS],
}

impl HexGrid {
    pub fn new() -> Self {
        let mut g = HexGrid {
            neighbors: [[255; 6]; NCELLS],
            nneigh: [0; NCELLS],
            wx: [0.0; NCELLS],
            wy: [0.0; NCELLS],
            next_step: [[255; NCELLS]; NCELLS],
        };
        for r in 0..ROWS {
            for c in 0..COLS {
                let i = cell_of(r, c);
                g.wx[i] = r as f32 * SLOT_SIZE * SQRT3_2;
                g.wy[i] = c as f32 * SLOT_SIZE - if r & 1 != 0 { SLOT_SIZE / 2.0 } else { 0.0 };
                let mut k = 0;
                for dq in -1..=1 {
                    for dr in -1..=1 {
                        if dq != dr {
                            let r2 = r + dr;
                            let c2 = c + dq - half_up(r) + half_up(r2);
                            if r2 >= 0 && r2 < ROWS && c2 >= 0 && c2 < COLS {
                                g.neighbors[i][k] = cell_of(r2, c2) as u8;
                                k += 1;
                            }
                        }
                    }
                }
                g.nneigh[i] = k as u8;
            }
        }
        // All-pairs BFS next-step table for instant pathing on a 56-cell hex board
        let mut queue = [0u8; NCELLS];
        for s in 0..NCELLS {
            let mut dist = [255i16; NCELLS];
            dist[s] = 0;
            let mut head = 0; let mut tail = 0;
            for k in 0..g.nneigh[s] as usize {
                let nb = g.neighbors[s][k] as usize;
                if dist[nb] == 255 { dist[nb] = 1; queue[tail] = nb as u8; tail += 1; }
            }
            while head < tail {
                let cur = queue[head] as usize; head += 1;
                for k in 0..g.nneigh[cur] as usize {
                    let nb = g.neighbors[cur][k] as usize;
                    if dist[nb] == 255 {
                        dist[nb] = dist[cur] + 1;
                        queue[tail] = nb as u8; tail += 1;
                    }
                }
            }
            // For each target t, find neighbor of s with minimal dist to t (tie break by neighbor order)
            for t in 0..NCELLS {
                if s == t { continue; }
                let mut best = 255i16;
                let mut best_nb = 255u8;
                for k in 0..g.nneigh[s] as usize {
                    let nb = g.neighbors[s][k] as usize;
                    let d = dist[nb];
                    if d < best {
                        best = d;
                        best_nb = nb as u8;
                    }
                }
                g.next_step[s][t] = best_nb;
            }
        }
        g
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FightConfig {
    pub fps: f32,             // simulation tick rate (15 / 20 / 30)
    pub max_time: f32,        // max combat seconds (default 40)
    pub mana_lock_base: f32,  // base cast lock duration
    pub windup_frac: f32,     // attack windup fraction of attack interval
    pub move_speed_scale: f32,
    pub trait_strength: f32,  // global multiplier on trait effects (calibration)
    pub skill_strength: f32,  // global multiplier on spell damage
    pub aa_mana_mult: f32,
    pub tank_mana_rate: f32,
    pub cast_lock: f32,
    pub tgt_mode: u32,
    pub mech_mana_v2: u8,
    pub mech_item_v2: u8,
    pub mech_backline_v2: u8,
    pub mana_lock_sec: f32,
    pub mech_move_v2: u8,
    pub mech_time_v2: u8,
    pub mech_trait_v2: u8,
    pub engage_delay: f32,     // seconds before units start acting (engine measured = 3.0)
    pub mana_lock_post_cast: f32, // Mana.Locked duration after cast (engine measured = 1.0)
    pub mech_splash_fix: u8,
    pub mech_skill_geom: u32,
    pub calc_table_fix: u8,
    pub role_fix: u8,
}

impl Default for FightConfig {
    fn default() -> Self {
        Self {
            fps: 20.0,
            max_time: 40.0,
            mana_lock_base: 0.35,
            windup_frac: 0.25,
            move_speed_scale: 1.0,
            trait_strength: 1.0,
            skill_strength: 1.0,
            aa_mana_mult: 1.0,
            tank_mana_rate: 0.03,
            cast_lock: 0.35,
            tgt_mode: 0,
            mech_mana_v2: 0,
            mech_item_v2: 0,
            mech_backline_v2: 0,
            mana_lock_sec: 0.5,
            mech_move_v2: 0,
            mech_time_v2: 0,
            mech_trait_v2: 0,
            engage_delay: 3.0,
            mana_lock_post_cast: 1.0,
            mech_splash_fix: 0,
            mech_skill_geom: 0,
            calc_table_fix: 0,
            role_fix: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BoardSpec {
    pub units: Vec<(usize, i64, (i32, i32), Vec<usize>)>, // (champ_id, star, (row,col) raw user coords, item_ids)
    pub level: i64,
}

pub struct World {
    pub cfg: FightConfig,
    pub grid: HexGrid,
    pub data: Arc<Data>,
    pub units: Vec<Unit>,
    pub n0: usize,
    pub n1: usize,
    pub now: f32,
    pub frame_idx: u32,
    pub trait_counts: [u8; 96],
    pub trait_counts0: [u8; 96],
    pub trait_counts1: [u8; 96],
    rng_state: u64,
    periodic_timer: f32,
    pub zones: Vec<(i8, i8, usize, f32, f32, u8)>,
    pub tgt_mode: u32,
}

#[inline]
#[inline]
fn g_wx0(r: i32, c: i32) -> f32 { r as f32 * SLOT_SIZE * SQRT3_2 }
#[inline]
fn g_wy0(r: i32, c: i32) -> f32 { c as f32 * SLOT_SIZE - if r & 1 != 0 { SLOT_SIZE / 2.0 } else { 0.0 } }

fn lerp_curve(rows: &[(f64, f64)], x: f64) -> f64 {
    if rows.is_empty() { return 0.0; }
    if x <= rows[0].0 { return rows[0].1; }
    if x >= rows[rows.len() - 1].0 { return rows[rows.len() - 1].1; }
    for i in 0..rows.len() - 1 {
        let (x0, y0) = rows[i];
        let (x1, y1) = rows[i + 1];
        if x <= x1 {
            if x1 <= x0 { return y0; }
            return y0 + (x - x0) / (x1 - x0) * (y1 - y0);
        }
    }
    rows[rows.len() - 1].1
}

#[inline]
fn curve_from_vec(pts: &[crate::data::CurvePt], star: i32) -> f32 {
    if pts.is_empty() { return 0.0; }
    let x = star as f64;
    if x <= pts[0].0 { return pts[0].1 as f32; }
    if x >= pts[pts.len() - 1].0 { return pts[pts.len() - 1].1 as f32; }
    for i in 0..pts.len() - 1 {
        if x <= pts[i + 1].0 {
            let (x0, y0) = (pts[i].0, pts[i].1);
            let (x1, y1) = (pts[i + 1].0, pts[i + 1].1);
            return (y0 + (x - x0) / (x1 - x0).max(1e-9) * (y1 - y0)) as f32;
        }
    }
    pts[pts.len() - 1].1 as f32
}


#[inline]
fn wm1_v(sk: &SkillProfile, s_idx: usize, ap: f32) -> f32 { sk.w_magic1.get(s_idx).map(|w| (w[1]*ap as f64 + w[5]*ap as f64) as f32).unwrap_or(0.0) }

#[inline]

fn s2_special_self(_s: &crate::data::Skill2) -> bool { false }
fn shield_or_kind(kind: &str) -> bool { kind.starts_with("shield") || kind == "self_aoe" || kind == "target_burst" }

fn nearest_cell(x: f32, y: f32) -> usize {
    let r = (x / (SLOT_SIZE * SQRT3_2)).round().clamp(0.0, 7.0) as i32;
    let off = if r & 1 != 0 { SLOT_SIZE * 0.5 } else { 0.0 };
    let c = ((y + off) / SLOT_SIZE).round().clamp(0.0, 6.0) as i32;
    cell_of(r, c)
}

fn dbg_flag(idx: usize) -> bool {
    static FLAGS: std::sync::OnceLock<[bool; 4]> = std::sync::OnceLock::new();
    FLAGS.get_or_init(|| [
        std::env::var_os("FB_TRACE_POS").is_some(),
        std::env::var_os("FB_KILL_TRACE").is_some(),
        std::env::var_os("FB_AA_TRACE").is_some(),
        std::env::var_os("FB_TRACE_CAST").is_some(),
    ])[idx]
}

thread_local! {
    static CMULT_MAP: std::cell::OnceCell<std::collections::HashMap<String, (f32, f32, f32)>> = std::cell::OnceCell::new();
}

impl World {
    pub fn new(data: Arc<Data>, cfg: FightConfig) -> Self {
        Self {
            cfg,
            grid: HexGrid::new(),
            data,
            units: Vec::with_capacity(MAX_UNITS),
            n0: 0, n1: 0,
            now: 0.0,
            frame_idx: 0,
            trait_counts: [0; 96],
            trait_counts0: [0; 96],
            trait_counts1: [0; 96],
            rng_state: 1,
            periodic_timer: 0.0,
            zones: Vec::new(),
            tgt_mode: 0,
        }
    }

    #[inline(always)]
    pub fn rand01(&mut self) -> f32 {
        // xorshift64* -> uniform in [0,1)
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let r = x.wrapping_mul(0x2545F4914F6CDD1D);
        ((r >> 40) as f32) * (1.0 / 16777216.0)
    }

    pub fn apply_env_overrides(&mut self) {
        thread_local! {
            static CFG_JSON: std::cell::OnceCell<Option<JMap>> = const { std::cell::OnceCell::new() };
        }
        type JMap = serde_json::Map<String, serde_json::Value>;
        let m = CFG_JSON.with(|c| c.get_or_init(|| {
            std::env::var("FB_PARAMS").ok().and_then(|s| serde_json::from_str::<JMap>(&s).ok())
        }).clone());
        if let Some(m) = m {
            if let Some(v) = m.get("FB_WINDUP_FRAC").and_then(|v| v.as_f64()) { self.cfg.windup_frac = v as f32; }
            if let Some(v) = m.get("FB_MOVE_SCALE").and_then(|v| v.as_f64()) { self.cfg.move_speed_scale = v as f32; }
            if let Some(v) = m.get("FB_AA_MANA_MULT").and_then(|v| v.as_f64()) { self.cfg.aa_mana_mult = v as f32; }
            if let Some(v) = m.get("FB_TANK_MANA_RATE").and_then(|v| v.as_f64()) { self.cfg.tank_mana_rate = v as f32; }
            if let Some(v) = m.get("FB_SKILL_SCALE").and_then(|v| v.as_f64()) { self.cfg.skill_strength = v as f32; }
            if let Some(v) = m.get("FB_TRAIT_SCALE").and_then(|v| v.as_f64()) { self.cfg.trait_strength = v as f32; }
            if let Some(v) = m.get("FB_FPS").and_then(|v| v.as_f64()) { self.cfg.fps = v as f32; }
            if let Some(v) = m.get("FB_CAST_LOCK").and_then(|v| v.as_f64()) { self.cfg.cast_lock = v as f32; }
            if let Some(v) = m.get("FB_TGT_MODE").and_then(|v| v.as_u64()) { self.tgt_mode = v as u32; self.cfg.tgt_mode = v as u32; }
            if let Some(v) = m.get("FB_MECH_MANA").and_then(|v| v.as_u64()) { self.cfg.mech_mana_v2 = v as u8; }
            if let Some(v) = m.get("FB_MECH_ITEM").and_then(|v| v.as_u64()) { self.cfg.mech_item_v2 = v as u8; }
            if let Some(v) = m.get("FB_MECH_BACKLINE").and_then(|v| v.as_u64()) { self.cfg.mech_backline_v2 = v as u8; }
            if let Some(v) = m.get("FB_MANA_LOCK_SEC").and_then(|v| v.as_f64()) { self.cfg.mana_lock_sec = v as f32; }
            if let Some(v) = m.get("FB_MECH_MOVE").and_then(|v| v.as_u64()) { self.cfg.mech_move_v2 = v as u8; }
            if let Some(v) = m.get("FB_MECH_TIME").and_then(|v| v.as_u64()) { self.cfg.mech_time_v2 = v as u8; }
            if let Some(v) = m.get("FB_MECH_TRAIT").and_then(|v| v.as_u64()) { self.cfg.mech_trait_v2 = v as u8; }
            if let Some(v) = m.get("FB_SPLASH_FIX").and_then(|v| v.as_u64()) { self.cfg.mech_splash_fix = v as u8; }
            if let Some(v) = m.get("FB_SKILL_GEOM_FIX").and_then(|v| v.as_u64()) { self.cfg.mech_skill_geom = v as u32; }
            if let Some(v) = m.get("FB_CALC_TABLE_FIX").and_then(|v| v.as_u64()) { self.cfg.calc_table_fix = v as u8; }
            if let Some(v) = m.get("FB_ROLE_FIX").and_then(|v| v.as_u64()) { self.cfg.role_fix = v as u8; }
            if let Some(v) = m.get("FB_ENGAGE_DELAY").and_then(|v| v.as_f64()) { self.cfg.engage_delay = v as f32; }
            if let Some(v) = m.get("FB_MANA_LOCK_POST").and_then(|v| v.as_f64()) { self.cfg.mana_lock_post_cast = v as f32; }
        }
    }

    pub fn reset(&mut self, b0: &BoardSpec, b1: &BoardSpec, seed: u64) {
        self.apply_env_overrides();
        self.reset_with_cfg(b0, b1, seed);
    }

    pub fn reset_with_cfg(&mut self, b0: &BoardSpec, b1: &BoardSpec, seed: u64) {
        self.tgt_mode = self.cfg.tgt_mode;
        self.units.clear();
        self.trait_counts = [0; 96];
        self.trait_counts0 = [0; 96];
        self.trait_counts1 = [0; 96];
        self.now = 0.0;
        self.frame_idx = 0;
        self.periodic_timer = 0.0;
        self.zones.clear();
        self.rng_state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407).max(1);

        for team in 0..2usize {
            let b = if team == 0 { b0 } else { b1 };
            let mut team_count = 0u8;
            for (champ_id, star_raw, (r_in, c_in), item_ids) in &b.units {
                if self.units.len() >= MAX_UNITS || *champ_id >= self.data.champs.len() { continue; }
                let star = (*star_raw).clamp(1, 4) as u8;
                let cd = &self.data.champs[*champ_id];
                let (r, c) = if team == 0 { (*r_in, *c_in) } else { (7 - *r_in, 6 - *c_in) };
                if r < 0 || r >= ROWS || c < 0 || c >= COLS { continue; }
                let cell = cell_of(r, c);
                let star_scale = match star { 1 => 1.0, 2 => 1.8, 3 => 3.24, _ => 4.68 };
                let mut max_hp = cd.hp1 as f32 * star_scale;
                let mut ad = 1.0f32;
                let mut ap = 1.0f32;
                let mut as_bonus = 0.0f32;
                let mut armor = cd.armor as f32;
                let mut mr = cd.mr as f32;
                let mut mana_start = cd.mana_start as f32;
                let mut mana_max = cd.mana_max as f32;
                let mut mana_per_sec = 0.0f32;
                let mut mana_per_atk = cd.mana_per_attack as f32;
                let mut mana_per_atk_item = 0.0f32;
                let mut mana_mult_in = 1.0f32;
                let mut dur_mult = 1.0f32;
                let mut crit_c = cd.crit_chance as f32;
                let mut crit_d = cd.crit_dmg as f32;
                let mut omnivamp = 0.0f32;
                let mut dmg_red = 0.0f32;
                let mut dmg_amp = 0.0f32;
                let mut hp_mul = 0.0f32;
                let mut items_mask = 0u32;
                let mut item_count = 0u8;

                // Role-based stats & mana gains (from CT_Role_Stats + RoleDataComponent)
                match cd.role.as_str() {
                    "tank" => { mana_per_atk = 5.0; }
                    "caster" => { mana_per_sec += 2.0; if mana_per_atk == 0.0 { mana_per_atk = 7.0; } }
                    "fighter" => { mana_per_atk = 10.0; as_bonus += 0.05; }
                    "marksman" => { mana_per_atk = 10.0; }
                    "assassin" => { mana_per_atk = 10.0; }
                    "brawler" => { mana_per_atk = 10.0; }
                    "specialist" => { mana_per_atk = if cd.key == "DA_Jhin19" { 0.0 } else { 0.0 }; }
                    _ => {}
                }

                if mana_max < 10.0 { mana_max = 10.0; }
                let mut role_tank_mg = cd.role == "tank";
                let mut role_manaless = cd.mana_max <= 4.1;
                if self.cfg.role_fix != 0 {
                    if let Some(ri) = self.data.role_table.get(&(*champ_id)) {
                        if ri.manaless {
                            role_manaless = true;
                        } else {
                            mana_per_atk = ri.mpa;
                            mana_per_sec = ri.mps;
                            if ri.as_b > 0.0 && cd.role != "fighter" { /* role table authoritative */ }
                            role_tank_mg = ri.tank_mg;
                        }
                    }
                }
                // Items: apply static modifiers & map behavioral flags
                for it_id in item_ids {
                    if *it_id >= self.data.item_list.len() { continue; }
                    let it = &self.data.item_list[*it_id];
                    item_count = item_count.saturating_add(1);
                    let k = it.key.as_str();
                    if k == "DA_LastWhisper" { items_mask |= IT_SHRED; }
                    if k == "DA_VoidStaff" { items_mask |= IT_SUNDER; }
                    if k == "DA_Morellonomicon" || k == "DA_RedBuff" { items_mask |= IT_MORELLO; }
                    if k == "DA_IonicSpark" { items_mask |= IT_IONIC_SPARK; }
                    if k == "DA_SunfireCape" { items_mask |= IT_SUNFIRE; }
                    if k == "DA_HextechGunblade" { items_mask |= IT_GUNBLADE; }
                    if k == "DA_EdgeOfNight" { items_mask |= IT_EDGE_OF_NIGHT; }
                    if k == "DA_SteraksGage" { items_mask |= IT_STERAKS; }
                    if k == "DA_GargoyleStoneplate" { items_mask |= IT_GARGOYLE; }
                    if k == "DA_Crownguard" { items_mask |= IT_CROWNGUARD; }
                    if k == "DA_TitansResolve" { items_mask |= IT_TITAN; }
                    if k == "DA_GuinsoosRageblade" { items_mask |= IT_RAGE; }
                    if k == "DA_RabadonsDeathcap" { items_mask |= IT_RABADON; }
                    if k == "DA_Deathblade" { items_mask |= IT_DEATHBLADE; }
                    if k == "DA_HandOfJustice" { items_mask |= IT_HOJ; }
                    if k == "DA_GiantSlayer" { items_mask |= IT_GIANT_SLAYER; }
                    if k == "DA_StrikersFlail" { items_mask |= IT_STRIKER_FLAIL; }
                    if k == "DA_KrakensFury" { items_mask |= IT_KRAKEN; }
                    if k == "DA_Bloodthirster" || k == "DA_BloodthirsterRadiant" { items_mask |= IT_BT; }
                    if k == "DA_ProtectorsVow" { items_mask |= IT_PROTECTORS_VOW; }
                    if k == "DA_AdaptiveHelm" { items_mask |= IT_ADAPTIVE; }
                    if k == "DA_ArchangelsStaff" { items_mask |= IT_ARCHANGEL; }
                    if k == "DA_Evenshroud" { items_mask |= IT_SHROUD; }
                    if k == "DA_Hitmaker19_Emblem" { items_mask |= IT_EMBLEM_HITMAKER; }
                    if k == "DA_Oceansong19_Emblem" { items_mask |= IT_EMBLEM_OCEAN; }
                    if k == "DA_Mosher19_Emblem" { items_mask |= IT_EMBLEM_MOSHER; }

                    for ef in &it.effects {
                        // Only apply flat stat modifiers from base item (skip TargetedBuff zeroes & non-self effect duplication handled by flag)
                        let is_targeted = ef.cls.contains("TargetedBuff") || ef.cls.contains("Aura") || ef.cls.contains("Shred");
                        if is_targeted { continue; }
                        // Adaptive Helm OtherRoles effect only applies to non-tanks/fighters (handled by flag too)
                        if self.cfg.mech_mana_v2 & 1 != 0 && ef.cls.contains("OtherRoles") {
                            let is_tf = cd.role == "tank" || cd.role == "fighter";
                            if is_tf { continue; }
                        }
                        for m in &ef.mods {
                            let val_f = m.val.as_f64().unwrap_or(0.0) as f32;
                            match m.attr.as_str() {
                                "AttackDamage" => if m.op == 0 { ad += val_f; },
                                "AbilityPower" => if m.op == 0 { ap += val_f; },
                                "AttackSpeed" => if m.op == 1 && val_f > 0.0 { as_bonus += val_f - 1.0; } else if m.op == 0 { as_bonus += val_f; },
                                "HealthMax" => {
                                    if m.op == 0 { max_hp += val_f; }
                                    else if m.op == 1 { hp_mul += val_f - 1.0; }
                                }
                                "Armor" => if m.op == 0 { armor += val_f; },
                                "MagicResist" => if m.op == 0 { mr += val_f; },
                                "ManaPerSecond" => mana_per_sec += val_f,
                                "Omnivamp" => if m.op == 0 { omnivamp += val_f; },
                                "CritChance" => if m.op == 0 { crit_c += val_f; },
                                "CritDamage" => if m.op == 0 { crit_d += val_f; },
                                "ManaStarting" => mana_start += val_f,
                                "ManaPerAttack" => if m.op == 0 { mana_per_atk_item += val_f; },
                                "IncomingManaMultiplier" => if m.op == 0 { mana_mult_in += val_f; } else if m.op == 1 { mana_mult_in *= val_f; },
                                "IncomingDamageMultiplier" => {
                                    if self.cfg.mech_item_v2 == 1 {
                                        if (m.op == 6 || m.op == 1) && val_f > 0.0 && val_f < 1.0 { dur_mult *= val_f; }
                                    } else if (m.op == 6 || m.op == 1) && val_f > 0.0 && val_f < 1.0 { dmg_red += 1.0 - val_f; }
                                },
                                "OutgoingDamageMultiplier" => if m.op == 0 { dmg_amp += val_f; } else if m.op == 1 { dmg_amp += val_f - 1.0; },
                                _ => {}
                            }
                        }
                    }
                }
                max_hp *= 1.0 + hp_mul;
                // Extra item behaviors that modify static stats directly:
                if items_mask & IT_ADAPTIVE != 0 {
                    if self.cfg.mech_mana_v2 & 1 != 0 {
                        if cd.role == "tank" || cd.role == "fighter" { armor += 10.0; mr += 10.0; }
                    } else {
                        mana_per_sec += mana_max * 0.15 / 5.0; armor += 20.0; mr += 20.0;
                    }
                }
                if items_mask & IT_CROWNGUARD != 0 { /* shield handled at start below */ }
                // AbilityPower & AttackDamage % amplifications
                if items_mask & IT_RABADON != 0 { ap *= 1.35; }
                if items_mask & IT_DEATHBLADE != 0 { ad *= 1.25; }
                if items_mask & IT_HOJ != 0 { ad += 0.15; ap += 0.15; omnivamp += 0.12; }

                let mut u = Unit {
                    alive: true, team: team as u8, idx_in_team: team_count, c: *champ_id as u16, star,
                    r: r as i8, col: c as i8, cell: cell as u8,
                    hp: max_hp, max_hp, shield: 0.0, shield_t: 0.0,
                    ad, ap, as_base: cd.as_ as f32, as_bonus,
                    armor, mr, mana: mana_start, mana_max: mana_max.max(1.0),
                    mana_start, mana_per_atk, mana_per_sec,
                    mana_per_atk_item: if self.cfg.mech_mana_v2 & 1 != 0 { mana_per_atk_item } else { 0.0 },
                    mana_mult_in: if self.cfg.mech_mana_v2 & 1 != 0 || self.cfg.role_fix != 0 { mana_mult_in.max(0.1) } else { 1.0 },
                    role_tank_mg, role_manaless,
                    banked_mana: 0.0, mana_lock_t: 0.0, bt_triggered: false, enshroud_t: 0.0,
                    dur_mult, kayn_transformed: false, moving_to: -1,
                    crit_c: crit_c.min(0.95), crit_d,
                    range_hex: (cd.range.max(1)) as f32, ms: cd.ms as f32,
                    omnivamp, dmg_amp, dmg_red,
                    items_mask, item_count,
                    atk_cd: 0.2, cast_lock: 0.0, stun_t: 0.0, move_prog: 0.0,
                    target: -1, attack_counter: 0, cast_count: 0,
                    buff_hits: 0, buff_mag: 0.0, buff_type: 1,
                    ult_shred: 0.0, damage_dealt: 0.0, last_as_swap: 0.0, trait_mask: 0,
                    burn_t: 0.0, burn_dps: 0.0, wound_t: 0.0, edge_triggered: false, sterak_triggered: false,
                    taunt_t: 0.0, taunt_by: -1, has_taunt_cast: cd.ability_en.to_lowercase().contains("taunt"),
                    passive_timer: if cd.key == "DA_Smeech19" { 4.0 } else if cd.key == "DA_Sona19" { 3.0 } else { 6.0 },
                    swords: if cd.key == "DA_Ahri19" { 6.0 } else { 0.0 },
                    kayle_empower_t: 0.0,
                    died_t: -1.0, taken: 0.0,
                    px: g_wx0(r, c), py: g_wy0(r, c), retarget_t: 0.0, skill_mult: 1.0, untargetable_t: 0.0, deprior_t: 0.0, in_rng_t: 0.0, aa_cnt: 0,
                };
                if cd.key == "DA_Sett19" { max_hp *= 1.30; }
                if cd.key == "DA_Jhin19" {
                    // Jhin passive: bonus AS -> AD
                    let bonus_as = u.as_bonus.max(0.0);
                    u.ad += bonus_as * 0.8;
                    u.as_bonus = 0.0;
                    u.range_hex = 5.0;
                }
                if items_mask & IT_CROWNGUARD != 0 {
                    u.shield += u.max_hp * 0.20;
                    u.shield_t = 8.0;
                }

                // Collect traits (plus emblem bonus traits)
                let mut tmask = 0u64;
                for tn in &cd.traits {
                    if let Some(&tid) = self.data.trait_id_by_name.get(tn) {
                        if tid < 64 { tmask |= 1u64 << tid; }
                    }
                }
                if items_mask & IT_EMBLEM_HITMAKER != 0 { if let Some(&tid) = self.data.trait_id_by_name.get("DA_Hitmaker19") { if tid < 64 { tmask |= 1u64 << tid; } } }
                if items_mask & IT_EMBLEM_OCEAN != 0 { if let Some(&tid) = self.data.trait_id_by_name.get("DA_OceanSong19") { if tid < 64 { tmask |= 1u64 << tid; } } }
                if items_mask & IT_EMBLEM_MOSHER != 0 { if let Some(&tid) = self.data.trait_id_by_name.get("DA_Mosher19") { if tid < 64 { tmask |= 1u64 << tid; } } }
                u.trait_mask = tmask;
                for tid in 0..tmask.count_ones() as usize {
                    if (tmask >> tid) & 1 != 0 && tid < 96 {
                        self.trait_counts[tid] = self.trait_counts[tid].saturating_add(1);
                        if team == 0 { self.trait_counts0[tid] = self.trait_counts0[tid].saturating_add(1); }
                        else { self.trait_counts1[tid] = self.trait_counts1[tid].saturating_add(1); }
                    }
                }
                if cd.key == "DA_Sett19" { u.max_hp = max_hp; u.hp = max_hp; }
                // Optional per-champion calibration multipliers from FB_PARAMS champ_mult
                CMULT_MAP.with(|cm| {
                let cm = cm.get_or_init(|| {
                    let mut out = std::collections::HashMap::new();
                    if let Ok(s) = std::env::var("FB_PARAMS") {
                        if let Ok(j) = serde_json::from_str::<serde_json::Value>(&s) {
                            if let Some(obj) = j.get("champ_mult").and_then(|v| v.as_object()) {
                                for (k, v) in obj {
                                    let a = v[0].as_f64().unwrap_or(1.0) as f32;
                                    let b = v[1].as_f64().unwrap_or(1.0) as f32;
                                    let d = v[2].as_f64().unwrap_or(1.0) as f32;
                                    out.insert(k.clone(), (a, b, d));
                                }
                            }
                        }
                    }
                    out
                });
                if let Some(&(sm, hm, am)) = cm.get(&cd.key) {
                    u.max_hp *= hm; u.hp = u.max_hp;
                    u.ad *= am; u.ap *= am;
                    u.skill_mult = sm;
                }
                });
                self.units.push(u);
                team_count += 1;
            }
            if team == 0 { self.n0 = self.units.len(); } else { self.n1 = self.units.len() - self.n0; }
        }
        self.apply_traits_start();
        if self.cfg.mech_backline_v2 == 1 {
            self.start_passives_v2();
        }
    }

    fn tier_active(&self, tname: &str, count: u8) -> i64 {
        let key = self.data.trait_names.get(0); let _ = key;
        // Find thresholds from trait_ge if present, else breakpoints from known table
        let mut thresholds: Vec<i64> = Vec::new();
        if let Some(tiers) = self.data.trait_ge.get(tname) {
            for t in tiers { if !thresholds.contains(&t.th) { thresholds.push(t.th); } }
        }
        if thresholds.is_empty() {
            thresholds = match tname {
                "DA_Jazz19" => vec![2, 3, 4],
                "DA_KDA19" => vec![3, 5, 7, 10],
                "DA_Swiftstriker19" => vec![2, 4],
                "DA_Prodigy19" => vec![2, 4],
                "DA_Renegade19" => vec![2, 4, 6],
                "DA_Pentakill19" => vec![3, 5, 7],
                "DA_Virtuosos19" => vec![2, 4, 6],
                "DA_Hitmaker19" => vec![2, 4],
                "DA_Mosher19" => vec![2, 4, 6],
                "DA_RnB19" => vec![1, 2],
                _ => vec![],
            };
        }
        thresholds.sort();
        let mut active = -1;
        for (i, &th) in thresholds.iter().enumerate() {
            if count as i64 >= th { active = i as i64; }
        }
        active
    }

    fn apply_traits_start(&mut self) {
        // Trait effects: apply per-team
        for team in 0..2usize {
            let tcount: Vec<u8> = (0..96).map(|tid| if team == 0 { self.trait_counts0[tid] } else { self.trait_counts1[tid] }).collect();
            // Collect active tier values into local vars first (avoid borrow conflict with self.units iteration)
            let mosher_lvl = self.tier_active("DA_Mosher19", tcount[self.tid("DA_Mosher19")]) as i32;
            let arc_lvl = self.tier_active("DA_Arcanist19", tcount[self.tid("DA_Arcanist19")]) as i32;
            let bg_lvl = self.tier_active("DA_Bodyguard19", tcount[self.tid("DA_Bodyguard19")]) as i32;
            let fm_lvl = self.tier_active("DA_Frontman19", tcount[self.tid("DA_Frontman19")]) as i32;
            let jug_lvl = self.tier_active("DA_Juggernaut19", tcount[self.tid("DA_Juggernaut19")]) as i32;
            let pk_lvl = self.tier_active("DA_Pentakill19", tcount[self.tid("DA_Pentakill19")]) as i32;
            let vir_lvl = self.tier_active("DA_Virtuosos19", tcount[self.tid("DA_Virtuosos19")]) as i32;
            let hm_lvl = self.tier_active("DA_Hitmaker19", tcount[self.tid("DA_Hitmaker19")]) as i32;
            let sw_lvl = self.tier_active("DA_Swiftstriker19", tcount[self.tid("DA_Swiftstriker19")]) as i32;
            let pr_lvl = self.tier_active("DA_Prodigy19", tcount[self.tid("DA_Prodigy19")]) as i32;
            let rg_lvl = self.tier_active("DA_Renegade19", tcount[self.tid("DA_Renegade19")]) as i32;
            let os_lvl = self.tier_active("DA_OceanSong19", tcount[self.tid("DA_OceanSong19")]) as i32;
            let kda_lvl = self.tier_active("DA_KDA19", tcount[self.tid("DA_KDA19")]) as i32;
            let rnb_lvl = self.tier_active("DA_RnB19", tcount[self.tid("DA_RnB19")]) as i32;
            let ch_lvl = self.tier_active("DA_Choreographer19", tcount[self.tid("DA_Choreographer19")]) as i32;

            // Jazz: count non-unique active traits for team
            let mut jazz_count = 0i32;
            for tn in ["DA_Arcanist19","DA_Bodyguard19","DA_Frontman19","DA_Juggernaut19","DA_Mosher19","DA_Hitmaker19","DA_Swiftstriker19","DA_Prodigy19","DA_Renegade19","DA_OceanSong19","DA_KDA19"] {
                if tcount[self.tid(tn)] >= 2 { jazz_count += 1; }
            }
            let jazz_lvl = if jazz_count >= 4 { 2 } else if jazz_count >= 3 { 1 } else if jazz_count >= 2 { 0 } else { -1 };
            let ts = self.cfg.trait_strength;

            for i in 0..self.units.len() {
                if self.units[i].team as usize != team { continue; }
                let tm = self.units[i].trait_mask;
                let has = |name: &str| -> bool {
                    self.data.trait_id_by_name.get(name).map_or(false, |&tid| tid < 64 && (tm >> tid) & 1 != 0)
                };
                let u = &mut self.units[i];
                // Universal Jazz bonuses
                if jazz_lvl >= 0 {
                    let hp_pct = [0.015, 0.02, 0.03][jazz_lvl as usize] * ts;
                    u.max_hp *= 1.0 + hp_pct;
                    u.dmg_amp += [0.015, 0.02, 0.03][jazz_lvl as usize] * ts;
                }
                // Arcanist
                if arc_lvl >= 0 {
                    let ap_bonus = if has("DA_Arcanist19") { [0.5, 0.8, 1.1][arc_lvl.min(2) as usize] } else { [0.12, 0.18, 0.35][arc_lvl.min(2) as usize] };
                    u.ap += ap_bonus * ts;
                }
                // Bodyguard
                if bg_lvl >= 0 {
                    let def = if has("DA_Bodyguard19") { [37.0, 70.0, 120.0][bg_lvl.min(2) as usize] } else { 15.0 };
                    u.armor += def * ts; u.mr += def * ts;
                }
                // Frontman
                if fm_lvl >= 0 {
                    let hp = if has("DA_Frontman19") { u.max_hp * [0.15, 0.22, 0.35][fm_lvl.min(2) as usize] * ts } else { 100.0 * ts };
                    u.max_hp += hp;
                }
                // Juggernaut
                if jug_lvl >= 0 && has("DA_Juggernaut19") {
                    if self.cfg.mech_trait_v2 == 1 { u.dur_mult *= 1.0 - [0.18, 0.25, 0.35][jug_lvl.min(2) as usize] * ts; }
                    else { u.dmg_red += [0.12, 0.18, 0.25][jug_lvl.min(2) as usize] * ts; }
                }
                // Mosher (Slayer)
                if mosher_lvl >= 0 && has("DA_Mosher19") {
                    u.as_bonus += [0.20, 0.35, 0.55][mosher_lvl.min(2) as usize] * ts;
                    u.omnivamp += [0.08, 0.10, 0.12][mosher_lvl.min(2) as usize] * ts;
                }
                // Pentakill
                if pk_lvl >= 0 && has("DA_Pentakill19") {
                    let v = [0.15, 0.35, 0.40][pk_lvl.min(2) as usize] * ts;
                    u.ad += v; u.ap += v;
                }
                // Virtuosos (Damage Amp + heal on captivate simplified)
                if vir_lvl >= 0 && has("DA_Virtuosos19") {
                    u.dmg_amp += [0.08, 0.20, 0.38][vir_lvl.min(2) as usize] * ts;
                }
                // Hitmaker
                if hm_lvl >= 0 && has("DA_Hitmaker19") {
                    u.ad += [0.12, 0.20, 0.32][hm_lvl.min(2) as usize] * ts;
                    if u.item_count >= 2 {
                        u.ad += [0.20, 0.35, 0.45][hm_lvl.min(2) as usize] * ts;
                    }
                }
                // Swiftstriker
                if sw_lvl >= 0 {
                    u.as_bonus += 0.10 * ts;
                    if has("DA_Swiftstriker19") { u.as_bonus += [0.05, 0.08, 0.15][sw_lvl.min(3) as usize] * ts; }
                }
                // Prodigy: mana regen
                if pr_lvl >= 0 {
                    u.mana_per_sec += 1.0 * ts;
                    if has("DA_Prodigy19") { u.mana_per_sec += [1.0, 2.0, 3.0][pr_lvl.min(2) as usize] * ts; }
                }
                // Renegade: crit & durability
                if rg_lvl >= 0 {
                    u.crit_c = (u.crit_c + [0.05, 0.15, 0.25][rg_lvl.min(2) as usize] * ts).min(0.95);
                    u.crit_d += 0.10 * ts;
                    if self.cfg.mech_trait_v2 == 1 { u.dur_mult *= 1.0 - 0.05 * ts; } else if has("DA_Renegade19") { u.dmg_red += 0.05 * ts; }
                }
                // OceanSong
                if os_lvl >= 0 && has("DA_OceanSong19") {
                    u.as_bonus += [0.25, 0.45, 0.45][os_lvl.min(2) as usize] * ts;
                    u.mana_per_sec += [5.0, 9.0, 9.0][os_lvl.min(2) as usize] * ts;
                }
                // K/DA: starting shield + AS; ManaReduction curve is 8% of ManaMax (previous code subtracted 8 FLAT mana!)
                if kda_lvl >= 0 {
                    u.shield += u.max_hp * 0.12 * ts;
                    u.shield_t = 8.0;
                    if self.cfg.mech_trait_v2 == 1 {
                        // 45% decaying AS for 8s (approx permanent +0.18 AS so it doesn't permanently overpower), mana cost -8%
                        u.as_bonus += 0.22 * ts;
                        u.mana_max = (u.mana_max * (1.0 - 0.08)).max(10.0);
                        u.mana = u.mana.min(u.mana_max);
                        if has("DA_KDA19") { u.ap += 0.04 * ts; u.ad += 0.04 * ts; }
                    } else {
                        u.as_bonus += (0.25 + 0.05 * kda_lvl as f32) * ts;
                        u.mana_max = (u.mana_max - 8.0).max(5.0);
                        u.mana = u.mana.min(u.mana_max);
                    }
                }
                // Choreographer: allies starting in front 2 rows (rows 0..=1 for home, rows 6..=7 internal for away) gain Shield;
                // all other allies gain Damage Amp; Choreographers gain double.
                if self.cfg.mech_trait_v2 == 1 {
                    if ch_lvl >= 0 {
                        // Shield curve [150,225,375,550] and DamageAmp curve [0.06,0.09,0.13,0.18] by key index 1..4
                        let key_x = (ch_lvl + 1) as f64;
                        let shield_base = lerp_curve(&[(1.0,150.0),(2.0,225.0),(3.0,375.0),(4.0,550.0)], key_x) as f32 * ts;
                        let amp_base = lerp_curve(&[(1.0,0.06),(2.0,0.09),(3.0,0.13),(4.0,0.18)], key_x) as f32 * ts;
                        let mult = if has("DA_Choreographer19") { 2.0 } else { 1.0 };
                        // For home: initial r was overwritten? At apply_traits_start, r is still initial row (not mirrored for home).
                        // For away: in reset r was already mirrored to (7 - orig_r)! Internal rows 6..=7 correspond to visitor rows 1..=0 (front 2 rows).
                        let ur_row = u.r as i32;
                        let front_row_internal = if team == 0 { ur_row <= 1 } else { ur_row >= 6 };
                        if front_row_internal {
                            u.shield += shield_base * mult;
                            u.shield_t = 20.0;
                        } else {
                            u.dmg_amp += amp_base * mult;
                        }
                    }
                }
                // R&B (1/2): ability damage blocked reduction
                if rnb_lvl >= 0 {
                    u.dmg_red += if has("DA_RnB19") { 0.06 } else { 0.03 };
                }
                u.hp = u.max_hp;
            }
        }
    }

    #[inline]
    fn tid(&self, name: &str) -> usize {
        self.data.trait_id_by_name.get(name).copied().unwrap_or(95).min(95)
    }

    pub fn team_alive_counts(&self) -> (usize, usize) {
        let mut a0 = 0; let mut a1 = 0;
        for u in &self.units {
            if u.alive {
                if u.team == 0 { a0 += 1; } else { a1 += 1; }
            }
        }
        (a0, a1)
    }

    pub fn run_fight(&mut self, seed: u64) -> (i32, f32, i32, i32, f32) {
        // returns (winner: 0/1/-1 draw, game_seconds, alive0, alive1, hp_frac_diff)
        self.tgt_mode = self.cfg.tgt_mode;
        self.now = 0.0;
        let dt = 1.0 / self.cfg.fps;
        let max_steps = (self.cfg.max_time * self.cfg.fps) as i32;
        for _step in 0..max_steps {
            self.step(dt);
            let (a0, a1) = self.team_alive_counts();
            if a0 == 0 || a1 == 0 {
                let w = if a0 > 0 { 0 } else if a1 > 0 { 1 } else { -1 };
                return (w, self.now, a0 as i32, a1 as i32, self.hp_diff_frac());
            }
        }
        // Overtime resolution by remaining HP fraction + alive count
        let hp0: f32 = self.units.iter().filter(|u| u.alive && u.team == 0).map(|u| u.hp / u.max_hp).sum();
        let hp1: f32 = self.units.iter().filter(|u| u.alive && u.team == 1).map(|u| u.hp / u.max_hp).sum();
        let (a0, a1) = self.team_alive_counts();
        let w = if (hp0 - hp1).abs() < 0.05 { -1 } else if hp0 > hp1 { 0 } else { 1 };
        (w, self.now, a0 as i32, a1 as i32, self.hp_diff_frac())
    }

    pub fn hp_diff_frac(&self) -> f32 {
        let hp0: f32 = self.units.iter().filter(|u| u.alive && u.team == 0).map(|u| u.hp / u.max_hp).sum();
        let hp1: f32 = self.units.iter().filter(|u| u.alive && u.team == 1).map(|u| u.hp / u.max_hp).sum();
        hp0 - hp1
    }

    pub fn step(&mut self, dt: f32) {
        self.now += dt;
        self.periodic_timer += dt;
        if self.periodic_timer >= 1.0 - 1e-5 {
            self.periodic_timer -= 1.0;
            self.periodic_effects(dt.max(1.0));
        }
        let n = self.units.len();
        let mut occ = [255u8; NCELLS];
        for i in 0..n {
            if self.units[i].alive {
                occ[self.units[i].cell as usize] = (i as u8).wrapping_add(1);
            }
        }
        let mut targetable = [true; MAX_UNITS];
        let mut deprior = [false; MAX_UNITS];
        let mut threat = [100.0f32; MAX_UNITS];
        for i in 0..n {
            if !self.units[i].alive { targetable[i] = false; continue; }
            if self.units[i].untargetable_t > 0.0 { targetable[i] = false; }
            if self.cfg.mech_backline_v2 == 1 && self.units[i].enshroud_t > 0.0 {
                // Enshroud only prevents being targeted by ATTACKS while at least 3 allies are alive? Description: untargetable while enshrouded (15s)
                targetable[i] = false;
            }
            if self.units[i].deprior_t > 0.0 { deprior[i] = true; }
            if self.data.champs[self.units[i].c as usize].role == "tank" { threat[i] = 110.0; }
        }

        self.frame_idx = self.frame_idx.wrapping_add(1);
        let rev_frame = (self.frame_idx & 1) != 0;
        for ii in 0..n {
            let i = if rev_frame { n - 1 - ii } else { ii };
            if !self.units[i].alive { continue; }
            if self.units[i].burn_t > 0.0 {
                self.units[i].burn_t -= dt;
                let d = self.units[i].burn_dps * dt;
                self.deal_true_internal(i, d);
                if !self.units[i].alive { occ[self.units[i].cell as usize] = 255; continue; }
            }
            if self.units[i].wound_t > 0.0 { self.units[i].wound_t -= dt; }
            if self.units[i].shield_t > 0.0 {
                self.units[i].shield_t -= dt;
                if self.units[i].shield_t <= 0.0 { self.units[i].shield = 0.0; }
            }
            if self.units[i].untargetable_t > 0.0 { self.units[i].untargetable_t -= dt; }
            // Periodic auto-cast passives (Smeech every 4s, Sona every 3s)
            {
                let kp = self.data.champs[self.units[i].c as usize].key.as_str();
                if (kp == "DA_Smeech19" || kp == "DA_Sona19") && self.units[i].stun_t <= 0.0 && self.units[i].cast_lock <= 0.0 {
                    self.units[i].passive_timer -= dt;
                    if self.units[i].passive_timer <= 0.0 {
                        self.units[i].passive_timer = if kp == "DA_Smeech19" { 4.0 } else { 3.0 };
                        if let Some(&tp) = self.nearest_enemies(i, 1).first() {
                            let saved_mana = self.units[i].mana;
                            self.cast_spell(i, tp);
                            self.units[i].mana = saved_mana; // periodic cast does not reset mana bar if mana_max small
                            continue;
                        }
                    }
                }
            }
            if self.units[i].deprior_t > 0.0 { self.units[i].deprior_t -= dt; }
            if self.units[i].enshroud_t > 0.0 {
                self.units[i].enshroud_t -= dt;
                if self.units[i].enshroud_t <= 0.0 {
                    self.units[i].untargetable_t = 0.0;
                }
            }
            if self.units[i].mana_lock_t > 0.0 {
                self.units[i].mana_lock_t -= dt;
                if self.units[i].mana_lock_t < 0.0 { self.units[i].mana_lock_t = 0.0; }
            }
            if self.units[i].mana_lock_t <= 0.0 && self.units[i].banked_mana > 0.0 {
                let room = (self.units[i].mana_max - self.units[i].mana).max(0.0);
                let pay = self.units[i].banked_mana.min(room);
                self.units[i].mana += pay;
                self.units[i].banked_mana -= pay;
            }
            if self.cfg.mech_item_v2 == 1 && (self.units[i].items_mask & IT_RAGE) != 0 && self.units[i].stun_t <= 0.0 {
                // Guinsoo: gain 7% stacking Attack Speed every second
                self.units[i].as_bonus += 0.07 * dt;
            }
            {
                let allow_reg = if self.cfg.mech_mana_v2 != 0 || self.cfg.mech_time_v2 != 0 { self.units[i].stun_t <= 0.0 } else { self.units[i].cast_lock <= 0.0 && self.units[i].stun_t <= 0.0 };
                if allow_reg && self.units[i].mana_max > 1.0 {
                    self.gain_mana(i, self.units[i].mana_per_sec * dt);
                }
            }
            if self.cfg.mech_time_v2 == 1 && self.now < self.cfg.engage_delay {
                // Pre-engagement ritual window (measured exact first attack = 3.00s): units stand still & do not attack.
                // Natural mana regen (ManaPerSecond) continues to tick.
                self.units[i].atk_cd = 0.2;
                continue;
            }
            self.units[i].atk_cd -= dt;
            if self.units[i].stun_t > 0.0 {
                self.units[i].stun_t -= dt;
                if self.units[i].stun_t > 0.0 { continue; }
            }
            if self.units[i].cast_lock > 0.0 {
                self.units[i].cast_lock -= dt;
                if self.units[i].cast_lock > 0.0 { continue; }
            }
            if self.units[i].taunt_t > 0.0 { self.units[i].taunt_t -= dt; }

            // Target selection (mode 0 = sticky nearest-euclid v2; mode 1 = engine choose_target; mode 2 = nearest-euclid without in-range priority)
            let mut chosen_target: i8 = -1;
            if self.units[i].taunt_t > 0.0 && self.units[i].taunt_by >= 0 && self.units[self.units[i].taunt_by as usize].alive {
                chosen_target = self.units[i].taunt_by;
            } else {
                let cur = self.units[i].target;
                let keep = if cur >= 0 && self.tgt_mode != 2 {
                    let ci = cur as usize;
                    self.units[ci].alive && targetable[ci] && !deprior[ci] && self.in_world_reach(i, ci)
                } else { false };
                if keep {
                    chosen_target = cur;
                } else if (self.tgt_mode == 3 || self.tgt_mode == 4) && self.units[i].retarget_t > 0.0 && cur >= 0 && self.units[cur as usize].alive {
                    // Keep recent target for 0.25s before running expensive exact BFS retarget (matches engine AA rule cadence)
                    chosen_target = cur;
                } else if self.tgt_mode == 3 || self.tgt_mode == 4 {
                    self.units[i].retarget_t = 0.25;
                    let mut unt_flags = [true; MAX_UNITS];
                    for k in 0..self.units.len() {
                        unt_flags[k] = !self.units[k].alive || (self.units[k].untargetable_t <= 0.0 && !(self.units[k].enshroud_t > 0.0));
                    }
                    let nt = crate::targeting::choose_target_exact(&self.units, i, &self.grid, &occ, &unt_flags, &deprior, &threat, 0.0, &mut self.rng_state);
                    chosen_target = nt as i8;
                } else if self.tgt_mode == 1 {
                    let nt = crate::targeting::choose_target_engine(&self.units, i, &self.grid, &occ, &targetable, &deprior, &threat);
                    chosen_target = nt as i8;
                } else {
                    chosen_target = self.find_target(i) as i8;
                }
            }
            self.units[i].retarget_t -= dt;
            self.units[i].target = chosen_target;
            if chosen_target < 0 {
                if self.cfg.mech_backline_v2 == 1 && self.units[i].mana >= self.units[i].mana_max && self.can_cast(i) {
                    // Find any alive enemy (including temporarily untargetable ones) to cast AOE/burst at
                    let mut alt = -1isize;
                    for j in 0..self.units.len() {
                        if self.units[j].alive && self.units[j].team != self.units[i].team { alt = j as isize; break; }
                    }
                    if alt >= 0 { self.cast_spell(i, alt as usize); }
                }
                continue;
            }
            let ti = chosen_target as usize;
            let in_range = self.in_world_reach(i, ti);

            if in_range {
                self.units[i].in_rng_t += dt;
                if self.cfg.mech_move_v2 == 1 {
                    // Finish hop to reserved cell if any; else drift toward current cell center
                    let dest_c = if self.units[i].moving_to >= 0 { self.units[i].moving_to as usize } else { self.units[i].cell as usize };
                    let cx = self.grid.wx[dest_c]; let cy = self.grid.wy[dest_c];
                    let ddx = cx - self.units[i].px; let ddy = cy - self.units[i].py;
                    let dd = (ddx*ddx + ddy*ddy).sqrt();
                    if dd > 0.5 {
                        let ms = self.units[i].ms * self.cfg.move_speed_scale;
                        let step_d = (ms * dt).min(dd);
                        self.units[i].px += ddx / dd * step_d; self.units[i].py += ddy / dd * step_d;
                    } else if self.units[i].moving_to >= 0 {
                        let from = self.units[i].cell as usize;
                        let dest = self.units[i].moving_to as usize;
                        self.units[i].px = cx; self.units[i].py = cy;
                        occ[from] = 255;
                        self.units[i].cell = dest as u8;
                        self.units[i].r = (dest as i32 / COLS) as i8;
                        self.units[i].col = (dest as i32 % COLS) as i8;
                        self.units[i].moving_to = -1;
                    }
                }
                self.units[i].move_prog = 0.0;
                if self.units[i].mana >= self.units[i].mana_max && self.can_cast(i) {
                    self.cast_spell(i, ti);
                    continue;
                }
                if self.units[i].atk_cd <= 0.0 {
                    if self.data.champs[self.units[i].c as usize].key == "DA_Sona19" { self.units[i].atk_cd = 1.0; continue; }
                    self.basic_attack(i, ti);
                    let as_eff = (self.units[i].as_base * (1.0 + self.units[i].as_bonus.max(-0.8))).clamp(0.05, 5.0);
                    self.units[i].atk_cd = 1.0 / as_eff;
                    // Attack interval is governed by atk_cd (1/AS); windup is inside that cycle in GAS
                }
            } else if self.cfg.mech_move_v2 == 1 {
                // Continuous interpolation toward next BFS step cell; commit `cell` only on arrival.
                // Reserve `moving_to` in occ so two units don't target the same hex in the same frame.
                if self.units[i].moving_to < 0 {
                    let nc = crate::targeting::next_move_cell_exact(i, ti, &self.units, &self.grid, &occ, crate::targeting::reach_of(self.units[i].range_hex));
                    if nc != self.units[i].cell as usize && nc < NCELLS {
                        self.units[i].moving_to = nc as i16;
                        occ[nc] = (i as u8).wrapping_add(1);
                    }
                }
                let dest_cell = if self.units[i].moving_to >= 0 { self.units[i].moving_to as usize } else { self.units[i].cell as usize };
                let target_x = self.grid.wx[dest_cell];
                let target_y = self.grid.wy[dest_cell];
                let dx = target_x - self.units[i].px; let dy = target_y - self.units[i].py;
                let dist = (dx*dx + dy*dy).sqrt();
                let ms = self.units[i].ms * self.cfg.move_speed_scale;
                if dist <= ms * dt {
                    self.units[i].px = target_x; self.units[i].py = target_y;
                    if self.units[i].moving_to >= 0 {
                        let from = self.units[i].cell as usize;
                        let dest = self.units[i].moving_to as usize;
                        occ[from] = 255;
                        self.units[i].cell = dest as u8;
                        self.units[i].r = (dest as i32 / COLS) as i8;
                        self.units[i].col = (dest as i32 % COLS) as i8;
                        self.units[i].moving_to = -1;
                    }
                } else {
                    self.units[i].px += dx / dist * ms * dt;
                    self.units[i].py += dy / dist * ms * dt;
                }
            } else {
                // Discrete hex stepping (no mid-cell hysteresis: move_prog accumulates continuously while out of range)
                let ms = self.units[i].ms * self.cfg.move_speed_scale;
                self.units[i].move_prog += ms * dt;
                if self.units[i].move_prog >= SLOT_SIZE * 0.80 {
                    self.units[i].move_prog -= SLOT_SIZE * 0.80;
                    let from = self.units[i].cell as usize;
                    let to = self.units[ti].cell as usize;
                    let mut next_cell = self.grid.next_step[from][to] as usize;
                    if next_cell < NCELLS && occ[next_cell] != 255 {
                        // Pick free neighbor reducing hex distance to target
                        let (tr, tc) = ((to as i32) / COLS, (to as i32) % COLS);
                        let mut best_c = usize::MAX;
                        let mut best_d = hexdist_rc((from as i32)/COLS, (from as i32)%COLS, tr, tc);
                        for k in 0..self.grid.nneigh[from] as usize {
                            let nb = self.grid.neighbors[from][k] as usize;
                            if occ[nb] != 255 { continue; }
                            let d = hexdist_rc((nb as i32)/COLS, (nb as i32)%COLS, tr, tc);
                            if d < best_d { best_d = d; best_c = nb; }
                        }
                        if best_c != usize::MAX { next_cell = best_c; }
                    }
                    if self.cfg.mech_move_v2 == 3 {
                        // Discrete grid jump using live BFS around occupied hexes (allows lateral flanks around allies)
                        next_cell = crate::targeting::next_move_cell_exact(i, ti, &self.units, &self.grid, &occ, crate::targeting::reach_of(self.units[i].range_hex));
                    }
                    if next_cell < NCELLS && occ[next_cell] == 255 {
                        occ[from] = 255;
                        self.units[i].cell = next_cell as u8;
                        self.units[i].r = (next_cell as i32 / COLS) as i8;
                        self.units[i].col = (next_cell as i32 % COLS) as i8;
                        self.units[i].px = self.grid.wx[next_cell];
                        self.units[i].py = self.grid.wy[next_cell];
                        occ[next_cell] = (i as u8).wrapping_add(1);
                    }
                }
            }
        }
    }

    #[inline]
    fn cell_occupied(&self, cell: usize, except: usize) -> bool {
        for j in 0..self.units.len() {
            if j != except && self.units[j].alive && self.units[j].cell as usize == cell { return true; }
        }
        false
    }


    fn find_backline_target(&self, i: usize) -> isize {
        let my_team = self.units[i].team;
        let mut best = -1isize; let mut best_score = -1e9f32;
        for j in 0..self.units.len() {
            if !self.units[j].alive || self.units[j].team == my_team { continue; }
            let u = &self.units[j];
            let cd = &self.data.champs[u.c as usize];
            let back_row = if my_team == 0 { u.r as f32 } else { (ROWS - 1 - u.r as i32) as f32 };
            let score = back_row * 10.0 + cd.cost as f32 * 8.0 + if u.range_hex > 2.0 { 25.0 } else { 0.0 };
            if score > best_score { best_score = score; best = j as isize; }
        }
        best
    }

    #[inline]
    pub fn in_range_xy(&self, i: usize, j: usize) -> bool {
        let u = &self.units[i];
        let dx = u.px - self.units[j].px;
        let dy = u.py - self.units[j].py;
        let r = u.range_hex;
        let buf = if (r.round() as i32) <= 3 { 0.18 } else { 0.72 };
        let reach = (r + buf) * SLOT_SIZE;
        dx * dx + dy * dy < reach * reach
    }

    fn choose_target_tft(&self, i: usize) -> isize {
        // Follow engine compare_main priority: pd (path hex distance) -> hd (hex dist) -> d3 (world dist)
        let my_team = self.units[i].team;
        let ux = self.units[i].px; let uy = self.units[i].py;
        let (ur, uc) = (self.units[i].r as i32, self.units[i].col as i32);
        let mut in_rng_best = -1isize; let mut in_rng_key = (999i32, 999i32, f32::MAX);
        let mut any_best = -1isize; let mut any_key = (999i32, 999i32, f32::MAX);
        for j in 0..self.units.len() {
            if !self.units[j].alive || self.units[j].team == my_team { continue; }
            let t = &self.units[j];
            let dx = t.px - ux; let dy = t.py - uy;
            let d2 = dx*dx + dy*dy;
            let hd = hexdist_rc(ur, uc, t.r as i32, t.col as i32);
            // approximate path distance by hex distance (+ small penalty if surrounded)
            let pd = hd;
            let key = (pd, hd, d2);
            let rr = self.units[i].range_hex;
            let buf = if (rr.round() as i32) <= 3 { 0.18 } else { 0.72 };
            let reach = (rr + buf) * SLOT_SIZE;
            if d2 < reach * reach {
                if key < in_rng_key { in_rng_key = key; in_rng_best = j as isize; }
            }
            if key < any_key { any_key = key; any_best = j as isize; }
        }
        if in_rng_best >= 0 { in_rng_best } else { any_best }
    }

    #[inline]
    pub fn in_attack_range(&self, i: usize, j: usize) -> bool {
        let a = self.units[i].cell as usize;
        let b = self.units[j].cell as usize;
        let dx = self.grid.wx[a] - self.grid.wx[b];
        let dy = self.grid.wy[a] - self.grid.wy[b];
        let r = self.units[i].range_hex as f32;
        let buf = if (r.round() as i32) <= 3 { 0.18 } else { 0.72 };
        let reach = (r + buf) * SLOT_SIZE;
        dx * dx + dy * dy < reach * reach
    }

    #[inline]
    fn hexdist_units(&self, i: usize, j: usize) -> i32 {
        hexdist_rc(self.units[i].r as i32, self.units[i].col as i32, self.units[j].r as i32, self.units[j].col as i32)
    }

    #[inline]
    pub fn in_world_reach(&self, i: usize, j: usize) -> bool {
        let u = &self.units[i];
        let dx = u.px - self.units[j].px; let dy = u.py - self.units[j].py;
        let r = u.range_hex;
        let buf = if (r.round() as i32) <= 3 { 0.18 } else { 0.72 };
        let reach = (r + buf) * SLOT_SIZE;
        dx * dx + dy * dy < reach * reach
    }

    fn find_target(&mut self, i: usize) -> isize {
        let my_team = self.units[i].team;
        let px = self.units[i].px; let py = self.units[i].py;
        if self.cfg.mech_backline_v2 == 1 {
            // Deterministic-per-seed tie-break jitter (~0.25 hex) so equidistant targets are not locked to the same one across all seeds
            let mut best_in: isize = -1; let mut best_in_d2 = f32::MAX;
            let mut best_any: isize = -1; let mut best_any_d2 = f32::MAX;
            for j in 0..self.units.len() {
                if !self.units[j].alive || self.units[j].team == my_team { continue; }
                let dx = self.units[j].px - px; let dy = self.units[j].py - py;
                let jitter = (self.rand01() - 0.5) as f32 * 2.0 * (SLOT_SIZE * 0.30);
                let d = (dx*dx + dy*dy).sqrt() + jitter;
                let d2 = d * d;
                if self.in_world_reach(i, j) && d2 < best_in_d2 { best_in_d2 = d2; best_in = j as isize; }
                if d2 < best_any_d2 { best_any_d2 = d2; best_any = j as isize; }
            }
            return if best_in >= 0 { best_in } else { best_any };
        }
        let mut best_in: isize = -1; let mut best_in_d2 = f32::MAX;
        let mut best_any: isize = -1; let mut best_any_d2 = f32::MAX;
        for j in 0..self.units.len() {
            if !self.units[j].alive || self.units[j].team == my_team { continue; }
            let dx = self.units[j].px - px; let dy = self.units[j].py - py;
            let d2 = dx*dx + dy*dy;
            if self.in_world_reach(i, j) && d2 < best_in_d2 { best_in_d2 = d2; best_in = j as isize; }
            if d2 < best_any_d2 { best_any_d2 = d2; best_any = j as isize; }
        }
        if best_in >= 0 { best_in } else { best_any }
    }

    #[inline]
    fn start_passives_v2(&mut self) {
        // Evelynn: At combat start, teleport behind the current target, then become enshrouded for 15 seconds.
        for i in 0..self.units.len() {
            if !self.units[i].alive { continue; }
            let key = self.data.champs[self.units[i].c as usize].key.clone();
            if key == "DA_Evelynn19" {
                // Initial target: nearest enemy to her start position
                let mut best = -1isize; let mut best_d2 = f32::MAX;
                let (px, py) = (self.units[i].px, self.units[i].py);
                for j in 0..self.units.len() {
                    if !self.units[j].alive || self.units[j].team == self.units[i].team { continue; }
                    let dx = self.units[j].px - px; let dy = self.units[j].py - py;
                    if dx*dx + dy*dy < best_d2 { best_d2 = dx*dx + dy*dy; best = j as isize; }
                }
                if best >= 0 {
                    let t = best as usize;
                    // Teleport to a free neighbor of target on the FAR side from Eve's origin (behind the target)
                    let my_team = self.units[i].team;
                    let (tr, tc) = (self.units[t].r as i32, self.units[t].col as i32);
                    let mut chosen_cell = usize::MAX;
                    let mut best_score = -1e9f32;
                    for k in 0..self.grid.nneigh[self.units[t].cell as usize] as usize {
                        let nb = self.grid.neighbors[self.units[t].cell as usize][k] as usize;
                        let (nr, _nc) = (nb as i32 / COLS, nb as i32 % COLS);
                        if self.cell_occupied(nb, i) { continue; }
                        // Prefer cells behind target relative to home team (higher row for home, lower row for away)
                        let backness = if my_team == 0 { nr as f32 - tr as f32 } else { tr as f32 - nr as f32 };
                        let jitter = self.rand01() * 0.25;
                        let sc = backness * 2.0 + jitter;
                        if sc > best_score { best_score = sc; chosen_cell = nb; }
                    }
                    if chosen_cell < NCELLS {
                        self.units[i].cell = chosen_cell as u8;
                        self.units[i].r = (chosen_cell as i32 / COLS) as i8;
                        self.units[i].col = (chosen_cell as i32 % COLS) as i8;
                        self.units[i].px = self.grid.wx[chosen_cell];
                        self.units[i].py = self.grid.wy[chosen_cell];
                    }
                    self.units[i].target = t as i8;
                }
                self.units[i].enshroud_t = 15.0;
                self.units[i].untargetable_t = 15.0;
            }
        }
    }

    fn on_kill_hooks(&mut self, killer: usize, _victim: usize) {
        if !self.units[killer].alive { return; }
        let key = self.data.champs[self.units[killer].c as usize].key.clone();
        if key == "DA_Camille19" {
            // Camille passive: when target dies, hookshot to the next one and deal 90/135/210% AD damage
            let mut best = -1isize; let mut best_d = f32::MAX;
            let (kr, kc) = (self.units[killer].r as i32, self.units[killer].col as i32);
            for j in 0..self.units.len() {
                if !self.units[j].alive || self.units[j].team == self.units[killer].team { continue; }
                if self.units[j].untargetable_t > 0.0 { continue; }
                let d = hexdist_rc(kr, kc, self.units[j].r as i32, self.units[j].col as i32) as f32 + self.rand01() * 0.2;
                if d < best_d { best_d = d; best = j as isize; }
            }
            if best >= 0 {
                let t = best as usize;
                let (tr, tc) = (self.units[t].r as i32, self.units[t].col as i32);
                let mut chosen = usize::MAX; let mut bd = 999i32;
                for k in 0..self.grid.nneigh[self.units[t].cell as usize] as usize {
                    let nb = self.grid.neighbors[self.units[t].cell as usize][k] as usize;
                    if self.cell_occupied(nb, killer) { continue; }
                    let d = hexdist_rc((nb as i32)/COLS, (nb as i32)%COLS, tr, tc);
                    if d < bd { bd = d; chosen = nb; }
                }
                if chosen < NCELLS {
                    self.units[killer].cell = chosen as u8;
                    self.units[killer].r = (chosen as i32 / COLS) as i8;
                    self.units[killer].col = (chosen as i32 % COLS) as i8;
                    self.units[killer].px = self.grid.wx[chosen];
                    self.units[killer].py = self.grid.wy[chosen];
                }
                self.units[killer].target = t as i8;
                let star = self.units[killer].star as usize;
                let mult = [0.9, 1.35, 2.1][star.min(3).saturating_sub(1)];
                let dmg = self.units[killer].ad * 60.0 * mult;
                self.apply_damage(killer as i32, t, dmg, 1, false);
            }
        }
    }

    fn gain_mana(&mut self, i: usize, amount: f32) {
        let u = &mut self.units[i];
        if u.mana_max <= 1.0 || amount <= 0.0 { return; }
        let amt = amount * u.mana_mult_in;
        if u.mana_lock_t > 0.0 {
            u.banked_mana += amt;
        } else {
            u.mana = (u.mana + amt).min(u.mana_max);
        }
    }

    #[inline]
    fn can_cast(&self, i: usize) -> bool {
        let u = &self.units[i];
        if self.cfg.role_fix != 0 { !u.role_manaless && u.mana_max > 1.0 } else { u.mana_max > 4.1 }
    }

    fn deal_true_internal(&mut self, i: usize, d: f32) {
        let u = &mut self.units[i];
        u.hp -= d;
        if u.hp <= 0.0 { u.hp = 0.0; u.alive = false; u.hp = 0.0; u.died_t = self.now; }
    }

    fn apply_damage(&mut self, atk_idx: i32, tgt_idx: usize, raw: f32, dtype: u8, can_crit: bool) -> f32 {
        // dtype: 1 phys, 2 magic, 3 true
        if !self.units[tgt_idx].alive || raw <= 0.0 { return 0.0; }
        let mut d = raw;

        // We handle stat scaling in caller; here only crit + amp + mitigation + shield
        if atk_idx >= 0 && can_crit {
            let crit_c = self.units[atk_idx as usize].crit_c;
            if self.rand01() < crit_c {
                d *= self.units[atk_idx as usize].crit_d;
            }
        }
        if atk_idx >= 0 {
            d *= 1.0 + self.units[atk_idx as usize].dmg_amp;
        }
        // Mitigation with target's armor/mr (apply shred armor reduction on target via temporary multipliers from attacker items)
        let mut pre_mit_mult_inv = 1.0f32;
        if dtype == 1 || dtype == 2 {
            let mut resist = if dtype == 1 { self.units[tgt_idx].armor } else { self.units[tgt_idx].mr };
            if atk_idx >= 0 {
                let mask = self.units[atk_idx as usize].items_mask;
                let mut shred = 0.0f32;
                if mask & IT_SHRED != 0 { shred += 0.30; }
                if mask & IT_SUNDER != 0 { shred += 0.30; }
                if mask & IT_SHROUD != 0 { shred += 0.25; }
                resist *= (1.0 - shred).max(0.0);
            }
            let mult = 100.0 / (100.0 + resist.max(-60.0));
            pre_mit_mult_inv = 1.0 / mult.max(0.05);
            d *= mult;
            if self.cfg.mech_item_v2 == 1 {
                d *= self.units[tgt_idx].dur_mult.max(0.15);
            } else {
                d *= 1.0 - self.units[tgt_idx].dmg_red.clamp(0.0, 0.85);
            }
            // Evelynn 50% durability while enshrouded with >=3 other allies alive
            if self.cfg.mech_backline_v2 == 1 && self.units[tgt_idx].enshroud_t > 0.0 {
                let t_team = self.units[tgt_idx].team;
                let mut allies_alive = 0i32;
                for k in 0..self.units.len() {
                    if k != tgt_idx && self.units[k].alive && self.units[k].team == t_team { allies_alive += 1; }
                }
                if allies_alive >= 3 { d *= 0.5; }
            }
        }
        // Gargoyle Stoneplate: extra defenses based on attackers targeting wearer
        if (self.units[tgt_idx].items_mask & IT_GARGOYLE) != 0 && dtype != 3 {
            let mut targeters = 0u32;
            for j in 0..self.units.len() {
                if self.units[j].alive && self.units[j].team != self.units[tgt_idx].team && self.units[j].target as usize == tgt_idx { targeters += 1; }
            }
            if targeters > 1 {
                d *= 1.0 - (0.04 * targeters.min(6) as f32).min(0.30);
            }
        }
        if self.cfg.mech_backline_v2 == 1 && dtype == 2 && atk_idx >= 0 && self.units[atk_idx as usize].kayn_transformed { d *= 1.35; }
        // Giant Slayer
        if atk_idx >= 0 && (self.units[atk_idx as usize].items_mask & IT_GIANT_SLAYER != 0) && self.units[tgt_idx].max_hp > self.units[atk_idx as usize].max_hp * 1.15 {
            d *= 1.25;
        }
        let hp_before = self.units[tgt_idx].hp;
        // Shield absorbs first
        let mut absorbed_total = 0.0f32;
        if self.units[tgt_idx].shield > 0.0 {
            let absorb = self.units[tgt_idx].shield.min(d);
            self.units[tgt_idx].shield -= absorb;
            d -= absorb;
            absorbed_total = absorb;
        }
        self.units[tgt_idx].hp -= d; self.units[tgt_idx].taken += d + absorbed_total;
        if self.units[tgt_idx].alive {
            if self.cfg.role_fix != 0 {
                if self.units[tgt_idx].role_tank_mg {
                    let hp_pre = (d * pre_mit_mult_inv).max(0.0);
                    let sh_pre = (absorbed_total * pre_mit_mult_inv).max(0.0);
                    let g_hp = (hp_pre * 0.01).min(50.0);
                    let g_sh = (sh_pre * 0.03).min(50.0);
                    self.gain_mana(tgt_idx, (g_hp + g_sh).round());
                }
            } else if self.cfg.mech_mana_v2 & 12 != 0 {
                // Tank only: GA_Role_Tank_ManaGain on PRE-mit damage
                if self.data.champs[self.units[tgt_idx].c as usize].role == "tank" && self.cfg.mech_mana_v2 & 8 != 0 {
                    let hp_pre = (d * pre_mit_mult_inv).max(0.0);
                    let sh_pre = (absorbed_total * pre_mit_mult_inv).max(0.0);
                    let g_hp = (hp_pre * 0.01).min(50.0);
                    let g_sh = (sh_pre * 0.03).min(50.0);
                    let raw_m = g_hp + g_sh;
                    self.gain_mana(tgt_idx, raw_m);
                } else if self.data.champs[self.units[tgt_idx].c as usize].role == "tank" {
                    let raw_gain = (d * 0.03).round().min(12.0);
                    self.gain_mana(tgt_idx, raw_gain);
                }
            } else {
                let role_tank = self.data.champs[self.units[tgt_idx].c as usize].role == "tank";
                let raw_gain = if role_tank { (d * 0.03).round().min(12.0) } else { (d * 0.012).round().clamp(0.0, 6.0) };
                self.gain_mana(tgt_idx, raw_gain);
            }
            let tmask_it = self.units[tgt_idx].items_mask;
            if self.cfg.mech_item_v2 == 1 {
                // Edge of Night: at 40% HP, become untargetable ~1.2s, cleanse, heal 15% missing HP (NOT a shield)
                if !self.units[tgt_idx].edge_triggered && (tmask_it & IT_EDGE_OF_NIGHT != 0) && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.40 {
                    self.units[tgt_idx].edge_triggered = true;
                    self.units[tgt_idx].untargetable_t = self.units[tgt_idx].untargetable_t.max(1.2);
                    self.units[tgt_idx].deprior_t = self.units[tgt_idx].deprior_t.max(1.2);
                    let missing = self.units[tgt_idx].max_hp - self.units[tgt_idx].hp;
                    let heal_amt = missing * 0.15;
                    self.heal_unit(tgt_idx, heal_amt);
                    // Force nearby attackers to drop target
                    for k in 0..self.units.len() {
                        if self.units[k].target as usize == tgt_idx && self.units[k].team != self.units[tgt_idx].team {
                            self.units[k].target = -1;
                        }
                    }
                }
                // Sterak's Gage: at 40% HP, shield 40% max HP over 4s
                if !self.units[tgt_idx].sterak_triggered && (tmask_it & IT_STERAKS != 0) && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.40 {
                    self.units[tgt_idx].sterak_triggered = true;
                    self.give_shield(tgt_idx, self.units[tgt_idx].max_hp * 0.40, 4.0);
                }
                // Bloodthirster: once at 60% HP, shield 25% max HP and gain 15% omnivamp afterwards
                if !self.units[tgt_idx].bt_triggered && (tmask_it & IT_BT != 0) && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.60 {
                    self.units[tgt_idx].bt_triggered = true;
                    self.give_shield(tgt_idx, self.units[tgt_idx].max_hp * 0.25, 6.0);
                    self.units[tgt_idx].omnivamp += 0.15;
                }
            } else {
                if !self.units[tgt_idx].edge_triggered && (tmask_it & IT_EDGE_OF_NIGHT != 0) && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.5 {
                    self.units[tgt_idx].edge_triggered = true;
                    self.give_shield(tgt_idx, self.units[tgt_idx].max_hp * 0.30, 4.0);
                }
                if !self.units[tgt_idx].sterak_triggered && (tmask_it & IT_STERAKS != 0) && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.6 {
                    self.units[tgt_idx].sterak_triggered = true;
                    self.give_shield(tgt_idx, self.units[tgt_idx].max_hp * 0.35, 5.0);
                }
            }
            // Kayn passive: at 70% HP turn into Shadow Assassin (briefly untargetable, +35% magic dmg)
            if self.cfg.mech_backline_v2 == 1 {
                let ci = self.units[tgt_idx].c as usize;
                if !self.units[tgt_idx].kayn_transformed && self.data.champs[ci].key == "DA_Kayn19" && self.units[tgt_idx].hp > 0.0 && self.units[tgt_idx].hp < self.units[tgt_idx].max_hp * 0.70 {
                    self.units[tgt_idx].kayn_transformed = true;
                    self.units[tgt_idx].untargetable_t = self.units[tgt_idx].untargetable_t.max(1.0);
                    self.units[tgt_idx].deprior_t = self.units[tgt_idx].deprior_t.max(1.0);
                }
            }
        }
        // Omnivamp for attacker
        if atk_idx >= 0 {
            let vamp = self.units[atk_idx as usize].omnivamp;
            if vamp > 0.0 {
                let heal = (d * vamp).min(hp_before + 10000.0);
                self.heal_unit(atk_idx as usize, heal);
            }
        }
        if self.units[tgt_idx].hp <= 0.0 {
            if dbg_flag(1) {
                let tn = self.data.champs[self.units[tgt_idx].c as usize].key.as_str().to_string();
                let an = if atk_idx >= 0 { self.data.champs[self.units[atk_idx as usize].c as usize].key.as_str().to_string() } else { "burn".into() };
                eprintln!("KILL t={:.2} killer={} killed={} at cell=({},{})", self.now, an, tn, self.units[tgt_idx].r, self.units[tgt_idx].col);
            }
            self.units[tgt_idx].hp = 0.0;
            self.units[tgt_idx].alive = false; self.units[tgt_idx].died_t = self.now;
            if self.cfg.mech_backline_v2 == 1 && atk_idx >= 0 {
                self.on_kill_hooks(atk_idx as usize, tgt_idx);
            }
            if atk_idx >= 0 {
                let ki = atk_idx as usize;
                let kkey = self.data.champs[self.units[ki].c as usize].key.as_str();
                if kkey == "DA_Graves19" {
                    // Graves passive: on kill empower an additional attack
                    self.units[ki].buff_hits = (self.units[ki].buff_hits + 1).min(4);
                }
            }
            // Olaf passive revive: on death heal to full, gain 100% AS, drain 22% max hp/s
            let cd = &self.data.champs[self.units[tgt_idx].c as usize];
            if cd.key == "DA_Olaf19" && self.units[tgt_idx].passive_timer > -100.0 {
                self.units[tgt_idx].alive = true;
                self.units[tgt_idx].hp = self.units[tgt_idx].max_hp;
                self.units[tgt_idx].as_bonus += 1.0;
                self.units[tgt_idx].passive_timer = -999.0;
                self.units[tgt_idx].burn_t = 4.5;
                self.units[tgt_idx].burn_dps = self.units[tgt_idx].max_hp * 0.2222;
            }
        }
        // Total damage inflicted includes shield absorption (matches GAS TotalDamageDealtThisCombat metric)
        let hp_lost = (hp_before - self.units[tgt_idx].hp.max(0.0)).max(0.0);
        let dealt_total = hp_lost + absorbed_total;
        let dealt = dealt_total;
        if atk_idx >= 0 { self.units[atk_idx as usize].damage_dealt += dealt_total; }
        dealt
    }

    fn heal_unit(&mut self, i: usize, amount: f32) {
        if !self.units[i].alive || amount <= 0.0 { return; }
        let mut amt = amount;
        if self.units[i].wound_t > 0.0 { amt *= if self.cfg.mech_item_v2 == 1 { 0.67 } else { 0.6 }; }
        self.units[i].hp = (self.units[i].hp + amt).min(self.units[i].max_hp);
    }

    fn give_shield(&mut self, i: usize, amount: f32, dur: f32) {
        if !self.units[i].alive || amount <= 0.0 { return; }
        let u = &mut self.units[i];
        // In GAS shields from separate applications add up while duration refreshes; cap to 3x max_hp for sanity
        u.shield = (u.shield + amount).min(u.max_hp * 3.0);
        u.shield_t = u.shield_t.max(dur);
    }

    fn basic_attack(&mut self, i: usize, ti: usize) {
        // Borrow-friendly extraction
        let key = self.data.champs[self.units[i].c as usize].key.clone();
        let cd = &self.data.champs[self.units[i].c as usize];
        let star = self.units[i].star as i32;
        let ad = self.units[i].ad;
        let ap = self.units[i].ap;
        self.units[i].aa_cnt += 1;
        let base_aa = curve_from_vec(&cd.aa_rows, star); // physical damage at AD=1.0
        let mut aa_raw = base_aa * ad;
        if dbg_flag(2) && self.units[i].team == 1 && cd.key == "DA_Vayne19" && self.units[i].attack_counter < 20 {
            self.units[i].attack_counter += 1;
            eprintln!("AA trace: t={:.2} Vayne cell=({},{}) tgt_cell=({},{}) hp_tgt={:.0} base_aa={:.1} ad={:.2} aa_raw={:.1} buff_hits={} buff_mag={:.2}", self.now, self.units[i].r, self.units[i].col, self.units[ti].r, self.units[ti].col, self.units[ti].hp, base_aa, ad, aa_raw, self.units[i].buff_hits, self.units[i].buff_mag);
        }
        let c_sk = &cd.skill;
        let aa_magic_bonus = c_sk.aa_bonus_ap.get((star - 1).clamp(0, 2) as usize).copied().unwrap_or(0.0) as f32 * ap;
        let aa_phys_bonus = c_sk.aa_bonus_ad.get((star - 1).clamp(0, 2) as usize).copied().unwrap_or(0.0) as f32 * ad;
        if key != "DA_Kayle19" && aa_magic_bonus > 0.0 {
            self.apply_damage(i as i32, ti, aa_magic_bonus * self.cfg.skill_strength, 2, false);
            if key == "DA_Gwen19" {
                // Gwen passive cone splash ~22/35% AP to nearby enemies
                let near = self.nearest_enemies_around_for(i, ti, 1, 3);
                for t in near { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, (if star == 1 { 22.0 } else if star == 2 { 35.0 } else { 500.0 }) * ap * 0.5 * self.cfg.skill_strength, 2, false); } }
            }
        }
        if key == "DA_Shyvana19" {
            self.units[i].attack_counter += 1;
            if self.units[i].attack_counter % 3 == 0 {
                let sh = (if star == 1 { 100.0 } else if star == 2 { 150.0 } else { 3000.0 }) * ap * self.cfg.skill_strength;
                let near = self.nearest_enemies_around_for(i, ti, 1, 4);
                for t in near { if self.units[t].alive { self.apply_damage(i as i32, t, sh * 0.6, 2, true); } }
            }
        }
        if key == "DA_Teemo19" {
            // Teemo Viral passive: attacks deal bonus magic over time (~85/130% AP per 3s effective -> ~0.5 AP per hit)
            self.units[ti].burn_t = self.units[ti].burn_t.max(3.0);
            self.units[ti].burn_dps = (self.units[ti].burn_dps * 0.5 + (if star == 1 { 25.0 } else if star == 2 { 40.0 } else { 400.0 }) * ap).min(2000.0);
        }
        let is_kayle = key == "DA_Kayle19";
        if is_kayle {
            let magic_wave = (if star == 1 { 40.0 } else if star == 2 { 60.0 } else { 500.0 }) * ap;
            let sword = if self.units[i].kayle_empower_t > 0.0 { 68.0 * ap } else { 0.0 };
            self.apply_damage(i as i32, ti, (magic_wave + sword) * self.cfg.skill_strength, 2, false);
        }

        // Passive attacks: Jhin (4th shot + violins simplified), Gnar (every 3rd rock), Kaisa (every 3 attacks 3 missiles), Jinx pure aa
        if key == "DA_Jhin19" {
            self.units[i].attack_counter += 1;
            if self.units[i].attack_counter % 4 == 0 {
                // 4th shot: ~140/210/848% AD + violin damage
                let c4 = self.find_formula_value(&key, "PhysicalDamageCalc2", star, ad, ap, self.units[i].max_hp, self.units[i].armor, self.units[i].mr);
                aa_raw = if c4 > 0.0 { c4 * ad } else { base_aa * ad * 1.5 };
            } else {
                // violins ~45% AD unison simplified
                let violin = self.find_formula_value(&key, "PhysicalDamageCalc1", star, ad, ap, self.units[i].max_hp, self.units[i].armor, self.units[i].mr);
                if violin > 0.0 { aa_raw += violin * ad * 0.6; }
            }
        } else if key == "DA_Gnar19" {
            self.units[i].attack_counter += 1;
            if self.units[i].attack_counter % 3 == 0 {
                let f = (if star == 1 { 120.0 } else if star == 2 { 180.0 } else { 270.0 }) * ad;
                aa_raw = f;
                self.units[i].as_bonus += 0.09 * ap;
            }
        } else if key == "DA_Kaisa19" {
            self.units[i].attack_counter += 1;
            if self.units[i].attack_counter % 3 == 0 {
                let per = (53.0 * ad + 9.0 * ap) * self.cfg.skill_strength;
                let near = self.nearest_enemies_around_for(i, ti, 2, 3);
                for m in 0..3 {
                    let t = if m == 0 || near.is_empty() { ti } else { near[m % near.len()] };
                    if self.units[t].alive { self.apply_damage(i as i32, t, per, 1, true); }
                }
            }
        } else if key == "DA_Mordekaiser19" && self.units[i].cast_count > 0 {
            let slam_ap = if star == 1 { 300.0 } else if star == 2 { 480.0 } else { 3000.0 };
            let slam = slam_ap * ap * self.cfg.skill_strength;
            aa_raw = 0.0;
            self.apply_damage(i as i32, ti, slam, 2, true);
            let near = self.nearest_enemies_around_for(i, ti, 2, 4);
            for t in near {
                if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, slam * 0.45, 2, false); }
            }
        }

        // Enhanced attack buff (Vayne etc.)
        if self.units[i].buff_hits > 0 {
            self.units[i].buff_hits -= 1;
            if key == "DA_Ashe19" {
                // Ashe flurry: 3 arrows per attack instead of normal AA, each 35/53/80% AD physical
                let arrow = (if star == 1 { 35.0 } else if star == 2 { 53.0 } else { 80.0 }) * ad * self.cfg.skill_strength;
                aa_raw = 0.0;
                for a_i in 0..3 {
                    if a_i == 2 { self.apply_damage(i as i32, ti, arrow * 2.0, 1, true); }
                    else { self.apply_damage(i as i32, ti, arrow, 1, true); }
                }
            } else if key == "DA_Graves19" {
                // Graves cone of 5 bullets: target hit by bullets in cone; 5 bullets = 5x per-bullet damage on main target, splash around
                aa_raw = 0.0;
                let pb = (if star == 1 { 47.0 } else if star == 2 { 70.0 } else { 360.0 }) * ad * (1.0 + 0.1 * (ap - 1.0)) * self.cfg.skill_strength;
                self.apply_damage(i as i32, ti, pb * 5.0, 1, true);
                let near = self.nearest_enemies_around_for(i, ti, 1, 4);
                for t in near { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, pb * 2.5, 1, true); } }
            } else if key == "DA_TwistedFate19" {
                // Twisted Fate cards: AP magic damage instead of normal AA
                aa_raw = (if star == 1 { 100.0 } else if star == 2 { 150.0 } else { 2000.0 }) * ap * self.cfg.skill_strength;
                self.apply_damage(i as i32, ti, aa_raw * 0.5, 2, true);
                let extra = (if star == 1 { 30.0 } else if star == 2 { 45.0 } else { 1000.0 }) * ap * self.cfg.skill_strength;
                let near = self.nearest_enemies_around_for(i, ti, 2, 3);
                for t in near { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, extra * 0.6, 2, false); } }
                aa_raw *= 0.5;
            } else {
                let mag = self.units[i].buff_mag;
                let bt = self.units[i].buff_type;
                if bt == 1 { aa_raw = base_aa * (1.0 + mag); } else { let magic_extra = base_aa * mag; self.apply_damage(i as i32, ti, magic_extra, 2, true); }
            }
            if key == "DA_Vayne19" {
                // +1.5/2.5/20% target max HP true damage
                let pct = [0.02, 0.025, 0.20][(star - 1).clamp(0, 2) as usize];
                self.apply_damage(i as i32, ti, self.units[ti].max_hp * pct, 3, false);
            }
        }

        // Attack speed stacking items
        let u_mask = self.units[i].items_mask;
        if u_mask & IT_RAGE != 0 && self.cfg.mech_item_v2 == 0 {
            self.units[i].as_bonus = (self.units[i].as_bonus + 0.05).min(1.6);
        }
        if u_mask & IT_TITAN != 0 {
            self.units[i].ad = (self.units[i].ad + 0.012).min(1.6);
            self.units[i].ap = (self.units[i].ap + 0.012).min(1.6);
        }
        if u_mask & IT_KRAKEN != 0 {
            self.units[i].as_bonus = (self.units[i].as_bonus + 0.03).min(0.9);
        }
        if u_mask & IT_ARCHANGEL != 0 {
            self.units[i].ap += 0.012;
        }

        if aa_phys_bonus > 0.0 {
            let mult = if key == "DA_Aphelios19" { (self.units[i].attack_counter as f32 / 4.0).min(15.0).max(1.0) } else { 1.0 };
            self.apply_damage(i as i32, ti, aa_phys_bonus * mult, 1, true);
        }
        if key == "DA_Olaf19" {
            // Olaf heals on attack: 18.5/27.7% max HP approx 2% max HP base + AP
            let h = self.units[i].max_hp * 0.01 + (if star == 1 { 12.0 } else if star == 2 { 16.0 } else { 25.0 }) * ap;
            self.heal_unit(i, h);
        }
        if key == "DA_Aphelios19" {
            self.units[i].attack_counter += 1;
            if self.units[i].attack_counter % 4 == 0 { self.units[i].swords = (self.units[i].swords + 1.0).min(15.0); }
        }
        // Item Ionic Spark proc handled in periodic_effects
        self.apply_damage(i as i32, ti, aa_raw, 1, true);

        // Mana from attacking (not gained while Mana.Locked? In TFT attacks grant mana unless mana-locked after cast start)
        let mpa = if self.units[i].mana_lock_t > 0.0 { self.units[i].mana_per_atk } else { self.units[i].mana_per_atk + self.units[i].mana_per_atk_item };
        self.gain_mana(i, mpa * self.cfg.aa_mana_mult);

        // Trickshot: attacks ricochet to another enemy for 22%/30% of previous damage
        if self.cfg.mech_trait_v2 == 1 {
            let team_idx = self.units[i].team as usize;
            let tcnt = if team_idx == 0 { self.trait_counts0 } else { self.trait_counts1 };
            let ts_lvl = self.tier_active("DA_Trickshot19", tcnt[self.tid("DA_Trickshot19")]) as i32;
            let is_ts = self.data.champs[self.units[i].c as usize].traits.iter().any(|t| t.starts_with("DA_Trickshot19"));
            if ts_lvl >= 0 && is_ts {
                let n_bounce = if ts_lvl >= 2 { 2 } else { 1 };
                let bounce_frac = 0.22f32;
                for _ in 0..n_bounce {
                    // pick random other alive enemy
                    let mut cands: Vec<usize> = (0..self.units.len()).filter(|&j| self.units[j].alive && self.units[j].team != self.units[i].team).collect();
                    if cands.is_empty() { break; }
                    let pick = (self.rand01() * cands.len() as f32).min((cands.len()-1) as f32) as usize;
                    let tj = cands[pick];
                    self.apply_damage(i as i32, tj, aa_raw * bounce_frac, 1, false);
                }
            }
        }
        // Item procs on attack: Shred/Sunder apply as aura here (simplified via item flag in apply_damage)
        if u_mask & IT_MORELLO != 0 && self.rand01() < 0.35 {
            let mhp = self.units[ti].max_hp;
            self.units[ti].burn_t = 4.0;
            self.units[ti].burn_dps = (mhp * 0.02).max(10.0);
            self.units[ti].wound_t = 4.0;
        }
    }

    fn find_formula_value(&self, key: &str, attr: &str, star: i32, ad: f32, ap: f32, max_hp: f32, armor: f32, mr: f32) -> f32 {
        let cid = self.data.champ_id(key).unwrap_or(0);
        let cd = &self.data.champs[cid];
        let mut stats: HashMap<&str, f32> = HashMap::new();
        stats.insert("AttackDamage", ad);
        stats.insert("AbilityPower", ap);
        stats.insert("HealthMax", max_hp);
        stats.insert("Armor", armor);
        stats.insert("MagicResist", mr);
        self.eval_calc_recursive(cd, attr, star, &stats, 0)
    }

    fn eval_calc_recursive(&self, cd: &ChampData, attr: &str, star: i32, stats: &HashMap<&str, f32>, depth: usize) -> f32 {
        if depth > 5 { return 0.0; }
        let s_idx = (star - 1).clamp(0, 2) as usize;
        let mut total = 0.0f32;
        for entry in &cd.skill.formulas {
            if &entry.0 != attr { continue; }
            let Some(Some((terms, c))) = entry.1.get(s_idx) else { continue; };
            let mut v = *c as f32;
            for (k, w) in terms {
                if let Some(&sv) = stats.get(k.as_str()) {
                    v += *w as f32 * sv;
                } else {
                    v += *w as f32 * self.eval_calc_recursive(cd, k, star, stats, depth + 1);
                }
            }
            total += v;
        }
        total
    }

    fn cast_spell(&mut self, i: usize, ti: usize) {
        return self.cast_spell_v3(i, ti);
        self.cast_spell_v2(i, ti);
    }

    fn cast_spell_v2(&mut self, i: usize, ti: usize) {
        let key = self.data.champs[self.units[i].c as usize].key.clone();
        let star = self.units[i].star;
        let s_idx = (star as usize - 1).min(2);
        let (ad, ap, max_hp, armor, mr) = {
            let u = &self.units[i];
            (u.ad, u.ap, u.max_hp, u.armor, u.mr)
        };
        let sk = &self.data.champs[self.units[i].c as usize].skill;
        let kind = sk.kind.clone();
        let dtype: u8 = if sk.dmg_type == "phys" { 1 } else { 2 };
        let targets_n = sk.targets;
        let mut num_hits = sk.num_hits.max(1);
        if key == "DA_Jinx19" { num_hits = ((8.0 + 4.0 * self.units[i].as_bonus.max(0.0)) as usize).clamp(8, 24); }
        let radius = sk.radius as f32;
        let aoe_around = sk.aoe_around.clone();
        let stun_s = sk.stun as f32;
        let strikes = sk.strikes.max(1);
        // Linear weight eval: w_ad*ad + w_ap*ap + w_hp*max_hp + w_arm*armor + w_mr*mr + const*ap
        let w_eval = |w: &[f64; 6]| -> f32 {
            (w[0] * ad as f64 + w[1] * ap as f64 + w[2] * max_hp as f64 + w[3] * armor as f64 + w[4] * mr as f64 + w[5] * ap as f64) as f32
        };
        let sk_cloned = sk.clone();
        let w1_phys = sk_cloned.w_phys1.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let w1_mag = sk_cloned.w_magic1.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let w1 = if key == "DA_Vayne19" || key == "DA_TwistedFate19" { w1_phys.max(if key=="DA_TwistedFate19" { wm1_v(&sk_cloned, s_idx, ap) } else { 0.0 }) } else { sk_cloned.w_dmg1.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0) };
        let w2 = sk_cloned.w_dmg2.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let wp1 = sk_cloned.w_phys1.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let wm1 = sk_cloned.w_magic1.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let shield_w = sk_cloned.w_shield.get(s_idx).map(|w| w_eval(w)).unwrap_or(0.0);
        let shield_text = sk_cloned.shield_fracs.get(s_idx).copied().unwrap_or(0.0) as f32 * ap;
        let mut shield_val = if shield_w > 0.0 { shield_w } else { shield_text };
        // Some texts give combined ShieldCalc1 with HP% already; add heal_fracs only when ShieldCalc1 absent
        let heal_f = sk_cloned.heal_fracs.get(s_idx).copied().unwrap_or(0.0) as f32 * ap;

        self.units[i].mana = 0.0;
        self.units[i].cast_count += 1;
        let skill_scale = self.cfg.skill_strength;
        // Cast windup scales mildly with attack speed (faster units cast faster)
        let as_eff = (self.units[i].as_base * (1.0 + self.units[i].as_bonus.max(-0.8))).max(0.1);
        let lock_t = (self.cfg.cast_lock / as_eff.sqrt()).clamp(0.15, 1.5);
        self.units[i].cast_lock = lock_t;
        self.units[i].atk_cd = self.units[i].atk_cd.max(lock_t);

        match kind.as_str() {
            "passive_only" | "passive_nth_attack" | "passive_revive" | "passive_periodic" | "jhin" => {
                // Kaisa has active AS buff every 30 mana; others manaless do nothing
                if key == "DA_Kaisa19" { self.units[i].as_bonus += 0.15; }
            }
            "buff_attacks" => {
                if key == "DA_Graves19" {
                    let base_aa = curve_from_vec(&self.data.champs[self.units[i].c as usize].aa_rows, star as i32) * ad;
                    let per_b = if wp1 > 0.0 { wp1 } else { 70.0 * ad };
                    self.units[i].buff_hits = 2;
                    self.units[i].as_bonus += 0.8;
                    self.units[i].buff_mag = (5.0 * per_b / base_aa.max(1.0) - 1.0).clamp(1.0, 8.0);
                    self.units[i].buff_type = 1;
                } else if key == "DA_Kayle19" {
                    self.units[i].kayle_empower_t = 4.0;
                    self.units[i].as_bonus += 0.40;
                    self.units[i].range_hex = 12.0;
                    // Rain swords burst at end modeled as immediate moderate AoE
                    let burst = w1.max(wm1);
                    for j in self.nearest_enemies(i, 3) {
                        self.apply_damage(i as i32, j, burst * 0.5 * skill_scale, 2, true);
                    }
                } else if key == "DA_TwistedFate19" {
                    self.units[i].buff_hits = 5;
                    let card_dmg = if wm1 > 0.0 { wm1 } else { w1 };
                    self.units[i].buff_mag = (card_dmg / 60.0).max(1.0);
                    self.units[i].buff_type = 2;
                    self.units[i].as_bonus += 0.8;
                } else {
                    let base_aa = curve_from_vec(&self.data.champs[self.units[i].c as usize].aa_rows, star as i32) * ad;
                    let ratio = ((w1 - base_aa) / base_aa.max(1.0)).clamp(0.4, 25.0);
                    self.units[i].buff_hits = num_hits.min(6) as u16;
                    self.units[i].buff_mag = ratio;
                    self.units[i].buff_type = 1;
                    self.units[i].dmg_red = (self.units[i].dmg_red + 0.18).min(0.6);
                }
            }
            "periodic_caster" => {
                // Smeech / Sona periodic trigger: shield self + AoE around target or self + multi-strikes on target
                if key == "DA_Smeech19" {
                    let sm_sh = sk_cloned.w_shield.get(s_idx).map(|w| (w[1]*ap as f64 + w[2]*max_hp as f64) as f32).unwrap_or(0.0);
                    if sm_sh > 0.0 { self.give_shield(i, sm_sh, 3.0); }
                    for j in self.nearest_enemies(i, 4) {
                        if self.hexdist_units(i, j) <= 2 { self.apply_damage(i as i32, j, wp1 * 0.8 * skill_scale, 1, true); }
                    }
                    self.apply_damage(i as i32, ti, (wp1 + w2.max(0.0) * 0.25) * skill_scale * 2.0, 1, true);
                } else {
                    // Sona: 3 nearby enemies magic damage + shields 2 allies
                    let ts = self.nearest_enemies(i, 3);
                    for t in ts { self.apply_damage(i as i32, t, wm1 * skill_scale, 2, true); }
                    self.give_shield(i, max_hp * 0.12 + 50.0 * ap, 3.0);
                }
            }
            "missiles" => {
                let ts = self.nearest_enemies(i, targets_n.clamp(1, 8).min(num_hits));
                if ts.is_empty() { return; }
                if key == "DA_Ahri19" {
                    // Ahri foxfires: 6+2*cast_count missiles of small AP damage
                    let cnt: usize = (6 + 2 * self.units[i].cast_count).clamp(1, 14) as usize;
                    self.units[i].swords = cnt as f32;
                    let per = (27.0 + (self.units[i].star as f32 - 1.0) * 13.0) * ap * skill_scale;
                    for h in 0..cnt {
                        let t = ts[h % ts.len()];
                        if self.units[t].alive { self.apply_damage(i as i32, t, per, 2, false); }
                    }
                } else if key == "DA_Jinx19" {
                    // Jinx missiles: base damage per missile from w1 (which combines AD+AP parts via PhysicalDamageCalc1 formula)
                    // Jinx PhysicalDamageCalc1 formula holds AD part only; add AP part from fracs (~49% AD, ~50% AP):
                    let per = w1 * skill_scale;
                    for h in 0..num_hits.min(40) {
                        let t = ts[h % ts.len()];
                        if self.units[t].alive { self.apply_damage(i as i32, t, per, dtype, true); }
                    }
                } else {
                    let per = w1.max(wm1).max(wp1) * skill_scale;
                    for h in 0..num_hits.min(64) {
                        let t = ts[h % ts.len()];
                        if self.units[t].alive { self.apply_damage(i as i32, t, per, dtype, true); }
                    }
                }
            }
            "line_aoe" => {
                let mut hit_set: Vec<usize> = Vec::new();
                hit_set.push(ti);
                let (tr, tc) = (self.units[i].r as i32, self.units[i].col as i32);
                let (tr2, tc2) = (self.units[ti].r as i32, self.units[ti].col as i32);
                let dist_h = hexdist_rc(tr, tc, tr2, tc2).max(1);
                for j in 0..self.units.len() {
                    if !self.units[j].alive || self.units[j].team == self.units[i].team { continue; }
                    let jr = self.units[j].r as i32; let jc = self.units[j].col as i32;
                    // Check if within 1 hex of segment i->ti
                    let mut near_line = hexdist_rc(tr, tc, jr, jc) + hexdist_rc(jr, jc, tr2, tc2) <= dist_h + 1;
                    if radius >= 2.0 { near_line = hexdist_rc(tr2, tc2, jr, jc) <= 1 || near_line; }
                    if near_line { hit_set.push(j); }
                }
                let burst = w1.max(wp1).max(wm1) + w2 * 0.5;
                let val = burst.max(w1).max(wp1).max(wm1) * skill_scale;
                for t in hit_set {
                    self.apply_damage(i as i32, t, val, dtype, true);
                    if stun_s > 0.0 { self.units[t].stun_t = stun_s; }
                }
            }
            "shield_self_aoe" | "self_aoe" => {
                if shield_val > 0.0 { self.give_shield(i, shield_val, 4.0); }
                if heal_f > 0.0 { self.heal_unit(i, heal_f); }
                // Kayle/Yone specific if routed here:
                let center = if aoe_around == "target" { ti } else { i };
                let cr = self.units[center].r as i32; let cc = self.units[center].col as i32;
                let r_hex = radius.round().max(1.0) as i32;
                let burst = w1.max(wm1).max(wp1) + w2.max(0.0);
                let burst = if burst > 0.0 { burst } else { w1 + w2 };
                for j in 0..self.units.len() {
                    if !self.units[j].alive || self.units[j].team == self.units[i].team { continue; }
                    if hexdist_rc(cr, cc, self.units[j].r as i32, self.units[j].col as i32) <= r_hex {
                        self.apply_damage(i as i32, j, burst * skill_scale * 0.85, dtype, true);
                        if stun_s > 0.0 { self.units[j].stun_t = stun_s; }
                    }
                }
            }
            "shield_support" => {
                let sh = if shield_w > 0.0 { shield_w } else { shield_text };
                self.give_shield(i, sh, 4.0);
                let mut worst_ally = usize::MAX; let mut worst_frac = 1.0f32;
                for j in 0..self.units.len() {
                    if j != i && self.units[j].alive && self.units[j].team == self.units[i].team {
                        let f = self.units[j].hp / self.units[j].max_hp;
                        if f < worst_frac { worst_frac = f; worst_ally = j; }
                    }
                }
                if worst_ally != usize::MAX { self.give_shield(worst_ally, sh, 4.0); }
            }
            "nearest_n" => {
                let ts = self.nearest_enemies(i, targets_n.clamp(1, 8));
                let burst = w1.max(wm1).max(wp1) + w2.max(0.0) * 0.5;
                for t in ts {
                    self.apply_damage(i as i32, t, burst * skill_scale, dtype, true);
                    if stun_s > 0.0 { self.units[t].stun_t = stun_s; }
                }
            }
            _ => {
                // target_burst (includes Yone, Samira handled in missiles, etc.)
                if shield_val > 0.0 { self.give_shield(i, shield_val, 4.0); }
                if heal_f > 0.0 { self.heal_unit(i, heal_f); }
                let burst = w1;
                // Secondary component (e.g. Yasuo's slam or Alune's secondary)
                let sec = if w2 > 0.0 && w2 < w1 * 4.0 { w2 } else { 0.0 };
                if key == "DA_Yone19" {
                    // Yone: 10/10/30 strikes of (42/63) on target + nearby (approx 3 targets split) + slash w2 (200/300)
                    let near = self.nearest_enemies(i, 3);
                    let per_strike = w1;
                    for &t in &near {
                        self.apply_damage(i as i32, t, per_strike * (strikes as f32 * 0.7) * skill_scale, dtype, true);
                    }
                    self.apply_damage(i as i32, ti, w2 * skill_scale, dtype, true);
                } else {
                    let total_hit = if key == "DA_Kayle19" { w1 } else { burst + sec * 0.5 };
                    self.apply_damage(i as i32, ti, total_hit * skill_scale, dtype, true);
                    if stun_s > 0.0 && self.units[ti].alive { self.units[ti].stun_t = stun_s; }
                }
            }
        }

        // Vayne / Qiyana heal & Kayle post-buff handled; Taunt for tanks
        if self.units[i].has_taunt_cast {
            for j in 0..self.units.len() {
                if self.units[j].alive && self.units[j].team != self.units[i].team && self.hexdist_units(i, j) <= 2 {
                    self.units[j].taunt_t = 2.5;
                    self.units[j].taunt_by = i as i8;
                    self.units[j].target = i as i8;
                }
            }
        }
        // Sett double strike + heal from HP%
        if key == "DA_Sett19" {
            let heal_amt = (228.0 + (star as f32 - 1.0) * 40.0) * ap * 0.4 + max_hp * 0.12;
            self.heal_unit(i, heal_amt);
            let hit2 = max_hp * 0.045 * ad;
            self.apply_damage(i as i32, ti, hit2 * 2.0, 1, false);
        }
        let _ = (w2, wp1, wm1);
    }


    fn periodic_effects(&mut self, sec: f32) {
        // Ground damage zones (Draven vortex, Yorick zone, Mundo zone, etc.)
        for zi in (0..self.zones.len()).rev() {
            let (zr, zc, owner, dps, left, zdtype) = self.zones[zi];
            let mut rem = left - sec;
            for j in 0..self.units.len() {
                if self.units[j].alive && (self.units[j].team as usize) != (owner & 1) {
                    if hexdist_rc(zr as i32, zc as i32, self.units[j].r as i32, self.units[j].col as i32) <= 1 {
                        // attribute damage to zone owner only if owner unit still alive
                        let atk_owner = if self.units[owner].alive { owner as i32 } else { -1 };
                        self.apply_damage(atk_owner, j, dps * sec, zdtype, false);
                    }
                }
            }
            if rem <= 0.0 { self.zones.remove(zi); } else { self.zones[zi].4 = rem; }
        }
        for i in 0..self.units.len() {
            if !self.units[i].alive { continue; }
            let mask = self.units[i].items_mask;
            if mask & IT_IONIC_SPARK != 0 {
                let cid = self.units[i].c as usize;
                let ap = self.units[i].ap;
                let d = (50.0 * ap + 0.015 * self.units[i].max_hp) * sec;
                for j in 0..self.units.len() {
                    if self.units[j].alive && self.units[j].team != self.units[i].team && self.hexdist_units(i, j) <= 2 {
                        self.apply_damage(i as i32, j, d, 2, false);
                    }
                }
            }
            if mask & IT_SUNFIRE != 0 || mask & IT_MORELLO != 0 {
                for j in 0..self.units.len() {
                    if self.units[j].alive && self.units[j].team != self.units[i].team && self.hexdist_units(i, j) <= 1 {
                        let mhp = self.units[j].max_hp;
                        self.units[j].burn_t = self.units[j].burn_t.max(2.0);
                        self.units[j].burn_dps = (self.units[j].burn_dps * 0.5 + mhp * 0.018).min(mhp * 0.05);
                        self.units[j].wound_t = self.units[j].wound_t.max(2.0);
                    }
                }
            }
            let key = self.data.champs[self.units[i].c as usize].key.as_str();
            if key == "DA_Kennen19" || key == "DA_Swain19" || key == "DA_Yorick19" {
                let d = 22.0 * self.units[i].ap * sec;
                for j in 0..self.units.len() {
                    if self.units[j].alive && self.units[j].team != self.units[i].team && self.hexdist_units(i, j) <= 1 {
                        self.apply_damage(i as i32, j, d, 2, false);
                    }
                }
            }
        }
    }


    fn cast_spell_v3(&mut self, i: usize, ti: usize) {
        let star = self.units[i].star as usize;
        let si = star.saturating_sub(1).min(2);
        let s2 = self.data.champs[self.units[i].c as usize].skill2.clone();
        let sk_kind = self.data.champs[self.units[i].c as usize].skill.kind.clone();
        let key = self.data.champs[self.units[i].c as usize].key.clone();
        let (ad, ap, max_hp, armor, mr) = {
            let u = &self.units[i];
            (u.ad, u.ap, u.max_hp, u.armor, u.mr)
        };
        let g = |v: &[f64]| v.get(si).copied().unwrap_or(0.0) as f32;
        let w_dmg1 = g(&s2.w_ad) * ad + g(&s2.w_ap) * ap + g(&s2.w_hp) * max_hp + g(&s2.w_arm) * armor + g(&s2.w_mr) * mr + g(&s2.base) * ap;
        let w_dmg2 = g(&s2.w_ad2) * ad + g(&s2.w_ap2) * ap + g(&s2.w_hp2) * max_hp + g(&s2.base2) * ap;
        let dtype: u8 = if s2.dmg_type == "phys" { 1 } else { 2 };
        let sh = g(&s2.sh_ap) * ap + g(&s2.sh_hp) * max_hp + g(&s2.sh_b) * ap;
        let heal = g(&s2.heal_ap) * ap + g(&s2.heal_hp) * max_hp;
        let stun_s = s2.stun as f32;
        let n_t = g(&s2.n_targets).max(1.0);
        let rad = s2.radius_hex.max(1.0) as f32;
        let skill_scale = self.cfg.skill_strength * self.units[i].skill_mult;

        let excess_m = (self.units[i].mana - self.units[i].mana_max).max(0.0);
        self.units[i].mana = excess_m;
        if self.cfg.role_fix == 2 {
            self.units[i].mana_lock_t = self.cfg.mana_lock_sec;
        }
        if self.cfg.mech_mana_v2 & 2 != 0 || self.cfg.mech_time_v2 == 1 {
            self.units[i].mana_lock_t = if self.cfg.mech_time_v2 == 1 { self.cfg.mana_lock_post_cast } else { self.cfg.mana_lock_sec };
            if self.units[i].mana >= self.units[i].mana_max {
                let ovf = self.units[i].mana - self.units[i].mana_max;
                self.units[i].mana = self.units[i].mana_max;
                self.units[i].banked_mana += ovf;
            }
        }
        self.units[i].cast_count += 1;
        let as_eff = (self.units[i].as_base * (1.0 + self.units[i].as_bonus.max(-0.8))).max(0.1);
        let lock_t = (self.cfg.cast_lock / as_eff.sqrt()).clamp(0.18, 1.4);
        self.units[i].cast_lock = lock_t;
        self.units[i].atk_cd = self.units[i].atk_cd.max(0.05);

        if self.cfg.calc_table_fix == 1 {
            let ci = self.units[i].c as usize;
            if let Some(ce) = self.data.calc_tables.get(&ci).cloned() {
                let ev_row = |row: &[f64; 6]| -> f32 { (row[0]*ap as f64 + row[1]*max_hp as f64 + row[2]*ad as f64 + row[3]*armor as f64 + row[4]*mr as f64 + row[5]*ap as f64) as f32 };
                if let Some(sh_t) = &ce.shield {
                    let sv = ev_row(&sh_t[si]);
                    if sv > 1.0 { self.give_shield(i, sv * skill_scale, 4.0); }
                } else if sh > 0.0 && sk_kind.starts_with("shield") {
                    // keep fallback shield already handled later
                }
                if let Some(he_t) = &ce.heal {
                    let hv = ev_row(&he_t[si]);
                    if hv > 1.0 { self.heal_unit(i, hv * skill_scale); }
                }
                // Primary damage override for generic non-special skills to replace broken regex weights
                if s2.special.is_empty() && sk_kind != "buff_attacks" && sk_kind != "missiles"
                    && !matches!(sk_kind.as_str(), "passive_only" | "passive_nth_attack" | "passive_revive" | "passive_periodic" | "jhin")
                {
                    // Let curated skill_geom specials take precedence if enabled
                    let curated_handled = self.cfg.mech_skill_geom != 0 && matches!(key.as_str(), "DA_Lucian19" | "DA_Taliyah19" | "DA_Ziggs19" | "DA_Lux19" | "DA_Qiyana19" | "DA_Zeri19" | "DA_Pyke19" | "DA_Aphelios19");
                    let key_special_handled = matches!(key.as_str(), "DA_MissFortune19" | "DA_Karthus19" | "DA_Mordekaiser19" | "DA_Alistar19" | "DA_Lulu19" | "DA_Aurora19" | "DA_Syndra19" | "DA_Malzahar19" | "DA_Draven19" | "DA_Yone19" | "DA_Smeech19" | "DA_Sona19" | "DA_Gwen19" | "DA_Shyvana19" | "DA_Evelynn19" | "DA_Locke19" | "DA_Akali_TrueDamage19" | "DA_Katarina19");
                    if !curated_handled && !key_special_handled {
                        let use_m1 = matches!(s2.dmg_type.as_str(), "magic");
                        let row = if use_m1 { ce.dmg_m1.as_ref() } else { ce.dmg_p1.as_ref() };
                        if let Some(r) = row {
                            let base_d = ev_row(&r[si]);
                            let mode = if s2.target_mode != "current" { s2.target_mode.clone() } else {
                                match sk_kind.as_str() {
                                    "self_aoe" | "shield_self_aoe" => "self_aoe".to_string(),
                                    "line_aoe" => "line".to_string(),
                                    "nearest_n" => "nearest".to_string(),
                                    _ => "current".to_string(),
                                }
                            };
                            let targets = self.targets_for_mode(i, ti, &mode, n_t.max(1.0) as usize, rad);
                            for t in targets {
                                if !self.units[t].alive { continue; }
                                if base_d > 0.0 { self.apply_damage(i as i32, t, base_d * skill_scale, dtype, true); }
                                if stun_s > 0.0 { self.units[t].stun_t = self.units[t].stun_t.max(stun_s); }
                            }
                            return;
                        }
                    }
                }
            }
        }

        if self.cfg.mech_skill_geom != 0 {
            // Curated multi-hit / splash geometry fixes verified from exact ability_en text & GAS DamageApplications:
            macro_rules! near_u { ($c:expr, $r:expr) => { self.nearest_enemies_around_for(i, $c, $r, 16) }; }
            let geom_mode = self.cfg.mech_skill_geom;
            match key.as_str() {
                "DA_Lucian19" if geom_mode & 1 != 0 => {
                    // "fire 2 shots at target that each deal 93/142/218% AD" -> 2 shots on target
                    for _ in 0..2 { if self.units[ti].alive { self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, 1, true); } }
                    return;
                }
                "DA_Taliyah19" if geom_mode & 2 != 0 => {
                    // "Throw 3 rocks at the target, each dealing 200/300/2000 AP"; every 3rd cast surfs (AOE splash)
                    if self.units[i].cast_count % 3 == 0 {
                        let line_t = self.targets_for_mode(i, ti, "line", 1, 3.0);
                        for t in line_t { if self.units[t].alive { self.apply_damage(i as i32, t, (w_dmg1 * 0.8) * skill_scale, 2, true); self.units[t].stun_t = 0.5; } }
                    } else {
                        for _ in 0..3 { if self.units[ti].alive { self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, 2, true); } }
                    }
                    return;
                }
                "DA_Ziggs19" if geom_mode & 4 != 0 => {
                    // "Throw a bomb at the target that deals 155 AP to them and 70 AP to adjacent enemies" (target-centered, NOT self!)
                    self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, 2, true);
                    let adj = near_u!(ti, 1);
                    for t in adj { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, w_dmg2 * skill_scale, 2, true); } }
                    return;
                }
                "DA_Lux19" if geom_mode & 8 != 0 => {
                    // "dealing 300 AP to the target, and 160 AP to another nearby enemy"
                    self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, 2, true);
                    let adj = near_u!(ti, 2);
                    let others: Vec<usize> = adj.into_iter().filter(|&t| t != ti).take(2).collect();
                    for t in others { if self.units[t].alive { self.apply_damage(i as i32, t, (160.0 * ap) * skill_scale, 2, true); } }
                    return;
                }
                "DA_Qiyana19" if geom_mode & 16 != 0 => {
                    // "Dash to strike enemies in a line, dealing 240 AD to target and 120 AD to other enemies hit"
                    let line_t = self.targets_for_mode(i, ti, "line", 1, rad.max(3.0));
                    for t in line_t {
                        if !self.units[t].alive { continue; }
                        let d = if t == ti { w_dmg1 } else { (120.0 * ad + 60.0 * ap) };
                        self.apply_damage(i as i32, t, d * skill_scale, 1, true);
                    }
                    return;
                }
                "DA_Zeri19" if geom_mode & 32 != 0 => {
                    // "each dealing 165% AD around the target" + splash
                    self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, 1, true);
                    for t in near_u!(ti, 1) { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * 0.4 * skill_scale, 1, true); } }
                    return;
                }
                "DA_Pyke19" if geom_mode & 64 != 0 => {
                    // "320 AD to target and 100 AD to all other enemies in an X shape. Execute below 10% Health."
                    let exec_thr = 0.10 * ap.max(1.0);
                    if self.units[ti].alive && self.units[ti].hp / self.units[ti].max_hp < exec_thr {
                        self.apply_damage(i as i32, ti, self.units[ti].hp + 80.0, 3, false);
                    } else {
                        self.apply_damage(i as i32, ti, (320.0 + 195.0 * (star as f32 - 1.0)) * ad * skill_scale, 1, true);
                    }
                    let (pr, pc) = (self.units[ti].r as i32, self.units[ti].col as i32);
                    for t in 0..self.units.len() {
                        if !self.units[t].alive || t == ti || self.units[t].team == self.units[i].team { continue; }
                        let (tr, tc) = (self.units[t].r as i32, self.units[t].col as i32);
                        let drc = (tr - pr).abs();
                        // X shape: diagonals (|dr| == |dc|) within 2 hexes
                        if drc == (tc - pc).abs() && drc <= 2 {
                            if self.units[t].hp / self.units[t].max_hp < exec_thr {
                                self.apply_damage(i as i32, t, self.units[t].hp + 50.0, 3, false);
                            } else {
                                self.apply_damage(i as i32, t, (100.0 + 50.0 * (star as f32 - 1.0)) * ad * skill_scale, 1, true);
                            }
                        }
                    }
                    return;
                }
                "DA_Aphelios19" if geom_mode & 128 != 0 => {
                    // "fire 16 bolts split among enemies" (340 AD total distributed): deal high AD burst to main + nearby
                    let ts = self.nearest_enemies_around_for(i, ti, 3, 4);
                    let ts = if ts.is_empty() { vec![ti] } else { ts };
                    let tot = w_dmg1 * skill_scale;
                    for (k_i, t) in ts.iter().enumerate() {
                        if !self.units[*t].alive { continue; }
                        let share = if k_i == 0 { 0.55 } else { 0.45 / (ts.len() as f32 - 1.0).max(1.0) };
                        self.apply_damage(i as i32, *t, tot * share, 1, true);
                    }
                    return;
                }
                _ => {}
            }
        }
        if key == "DA_Ashe19" {
            self.units[i].buff_hits = 6;
            self.units[i].as_bonus += 0.35;
            self.units[i].range_hex = self.units[i].range_hex.max(4.0);
            self.units[i].cast_lock = 0.15;
            return;
        }
        if key == "DA_Graves19" {
            // Preserve previous AS bonus (avoid unbounded stacking across casts: track base + skill boost)
            self.units[i].buff_hits = 2;
            self.units[i].as_bonus = (self.units[i].as_bonus + 0.55).min(2.2);
            self.units[i].cast_lock = 0.2;
            return;
        }
        if key == "DA_TwistedFate19" {
            self.units[i].buff_hits = 5;
            self.units[i].cast_lock = 0.2;
            return;
        }

        // Helper target selection
        let mode = if s2.target_mode != "current" { s2.target_mode.clone() } else {
            match sk_kind.as_str() {
                "self_aoe" | "shield_self_aoe" => "self_aoe".to_string(),
                "line_aoe" => "line".to_string(),
                "nearest_n" => "nearest".to_string(),
                "missiles" => "multi_strikes".to_string(),
                _ => "current".to_string(),
            }
        };


        if key == "DA_MissFortune19" {
            let first_hit = (165.0 * ad + 25.0 * ap) * skill_scale;
            self.apply_damage(i as i32, ti, first_hit * 2.2, dtype, true);
            let mut bounce = first_hit * 0.7;
            let near = self.nearest_enemies_around_for(i, ti, 4, 5);
            for b in 0..10 {
                if near.is_empty() { break; }
                let t = near[b % near.len()];
                if self.units[t].alive { self.apply_damage(i as i32, t, bounce, dtype, true); }
                bounce = (bounce * 0.7).max(first_hit * 0.2);
            }
            return;
        }
        if key == "DA_Karthus19" {
            let base_dmg = (440.0 + (star as f32 - 1.0) * 220.0) * ap * skill_scale;
            let hp_before = self.units[ti].hp;
            self.apply_damage(i as i32, ti, base_dmg, 2, true);
            let mut eff_mult = 0.7;
            for _ in 0..3 {
                if !self.units[ti].alive {
                    if let Some(&nt) = self.nearest_enemies(i, 1).first() {
                        self.apply_damage(i as i32, nt, base_dmg * eff_mult, 2, true);
                    } else { break; }
                } else if self.units[ti].hp > hp_before * 0.5 { break; } else { eff_mult *= 0.7; }
                eff_mult *= 0.7;
            }
            return;
        }
        if key == "DA_Mordekaiser19" {
            self.units[i].omnivamp = (self.units[i].omnivamp + 0.2).min(0.6);
            self.units[i].range_hex = (self.units[i].range_hex + 1.0).min(3.0);
            self.units[i].dmg_red = (self.units[i].dmg_red + 0.25).min(0.6);
            let claw = (if star == 1 { 100.0 } else if star == 2 { 150.0 } else { 800.0 }) * ap * skill_scale;
            let ts = self.targets_for_mode(i, ti, "line", 4, 1.0);
            for t in ts { self.apply_damage(i as i32, t, claw, 2, true); }
            return;
        }
        if key == "DA_Alistar19" {
            let missing = 1.0 - self.units[i].hp / self.units[i].max_hp;
            let heal_amt = (if star == 1 { 285.0 } else if star == 2 { 320.0 } else { 2000.0 }) * ap * (1.0 + missing);
            self.heal_unit(i, heal_amt);
            let ts = self.nearest_enemies_around_for(i, ti, 2, 4);
            let dmg = (if star == 1 { 100.0 } else if star == 2 { 150.0 } else { 2500.0 }) * ap * skill_scale;
            for t in ts {
                if self.units[t].alive {
                    self.apply_damage(i as i32, t, dmg, 2, true);
                    if self.units[t].alive { self.units[t].stun_t = 1.5; }
                }
            }
            return;
        }
        if key == "DA_Lulu19" {
            let allies: Vec<usize> = (0..self.units.len()).filter(|&j| self.units[j].alive && self.units[j].team == self.units[i].team).collect();
            if !allies.is_empty() {
                let ally = allies[(self.units[i].cast_count as usize) % allies.len()];
                if self.units[i].cast_count % 2 == 1 {
                    self.units[ally].as_bonus += (0.35 + 0.2 * ap).min(0.6);
                    self.units[ally].ad += 0.08 * ap;
                } else {
                    let hp_gain = (175.0 + (star as f32 - 1.0) * 85.0) * ap;
                    self.units[ally].max_hp += hp_gain * 0.6;
                    self.units[ally].hp = (self.units[ally].hp + hp_gain).min(self.units[ally].max_hp);
                    self.units[ally].dmg_amp += 0.12 * ap;
                }
            }
            self.apply_damage(i as i32, ti, 60.0 * ap * skill_scale, 2, true);
            return;
        }
        if key == "DA_Aurora19" {
            let mut enemies: Vec<(f32, usize)> = (0..self.units.len()).filter(|&j| self.units[j].alive && self.units[j].team != self.units[i].team).map(|j| (self.units[j].hp, j)).collect();
            enemies.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let top_hp: Vec<usize> = enemies.iter().take(2).map(|x| x.1).collect();
            let p_dmg = (if star == 1 { 320.0 } else if star == 2 { 480.0 } else { 2000.0 }) * ap * skill_scale;
            let a_dmg = (if star == 1 { 95.0 } else if star == 2 { 145.0 } else { 1500.0 }) * ap * skill_scale;
            for (_, j) in enemies.iter() {
                if top_hp.contains(j) { self.apply_damage(i as i32, *j, p_dmg, 2, true); }
                else { self.apply_damage(i as i32, *j, a_dmg, 2, true); }
            }
            return;
        }
        if key == "DA_Syndra19" {
            let p_dmg = (if star == 1 { 330.0 } else if star == 2 { 495.0 } else { 790.0 }) * ap * skill_scale;
            let s_dmg = (if star == 1 { 110.0 } else if star == 2 { 165.0 } else { 265.0 }) * ap * skill_scale;
            self.apply_damage(i as i32, ti, p_dmg, 2, true);
            let ts = self.nearest_enemies(i, 2);
            for t in ts { if self.units[t].alive { self.apply_damage(i as i32, t, s_dmg, 2, true); } }
            return;
        }
        if key == "DA_Malzahar19" {
            let tot = ((if star == 1 { 260.0 } else if star == 2 { 390.0 } else { 625.0 }) + 4.0 * (if star == 1 { 36.0 } else if star == 2 { 54.0 } else { 86.0 })) * ap * skill_scale;
            let ts = self.nearest_enemies_around_for(i, ti, 1, 3);
            self.apply_damage(i as i32, ti, tot * 0.7, 2, true);
            for t in ts { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, tot * 0.25, 2, true); } }
            return;
        }


        if key == "DA_Evelynn19" {
            // Ignores 40% enemy MR: reduce target MR temporarily then restore
            let saved_mr = self.units[ti].mr;
            self.units[ti].mr = saved_mr * 0.6;
            let dmg = (if star == 1 { 230.0 } else if star == 2 { 345.0 } else { 550.0 }) * ap * skill_scale;
            self.apply_damage(i as i32, ti, dmg, 2, true);
            self.units[ti].mr = saved_mr;
            let near = self.nearest_enemies_around_for(i, ti, 1, 4);
            for t in near { if t != ti && self.units[t].alive { self.apply_damage(i as i32, t, dmg * 0.38, 2, false); } }
            self.units[i].untargetable_t = 0.5;
            return;
        }
        if key == "DA_Locke19" {
            // Throw 3 nails at furthest enemy within 4 hexes, then blink to it and deal burst
            let mut best_far = ti; let mut far_d = -1;
            for j in 0..self.units.len() {
                if self.units[j].alive && self.units[j].team != self.units[i].team {
                    let d = self.hexdist_units(i, j);
                    if d <= 5 && d > far_d { far_d = d; best_far = j; }
                }
            }
            let t = best_far;
            let nails = 3.0 * (if star == 1 { 15.0 } else if star == 2 { 22.0 } else { 400.0 }) * ap;
            self.apply_damage(i as i32, t, nails, 2, false);
            let burst = (if star == 1 { 125.0 } else if star == 2 { 185.0 } else { 2500.0 }) * ap * skill_scale;
            // Blink to free hex adjacent to target
            let tr = self.units[t].r as i32; let tc = self.units[t].col as i32;
            for (dr, dc) in [(0,1),(0,-1),(-1,0),(1,0),(1,1),(-1,-1),(1,-1),(-1,1)] {
                let nr = (tr+dr).clamp(0, ROWS-1); let nc = (tc+dc).clamp(0, COLS-1);
                let cell = cell_of(nr, nc);
                if !self.cell_occupied(cell, i) {
                    self.units[i].cell = cell as u8; self.units[i].r = nr as i8; self.units[i].col = nc as i8;
                    break;
                }
            }
            self.apply_damage(i as i32, t, burst, 2, true);
            return;
        }
        if key == "DA_Akali_TrueDamage19" {
            let slash = (if star == 1 { 520.0 } else if star == 2 { 780.0 } else { 9999.0 }) * ap * skill_scale;
            self.apply_damage(i as i32, ti, slash, 2, true);
            self.units[i].untargetable_t = 1.0;
            self.units[i].dmg_red = (self.units[i].dmg_red + 0.25).min(0.6);
            let bomb = (if star == 1 { 620.0 } else if star == 2 { 930.0 } else { 9999.0 }) * ap * skill_scale * 0.45;
            let ts = self.nearest_enemies_around_for(i, ti, 2, 4);
            for t in ts { if self.units[t].alive { self.apply_damage(i as i32, t, bomb, 2, true); } }
            return;
        }
        if key == "DA_Katarina19" {
            let aoe = (if star == 1 { 120.0 } else if star == 2 { 180.0 } else { 285.0 }) * ap * skill_scale;
            let single = (if star == 1 { 240.0 } else if star == 2 { 360.0 } else { 610.0 }) * ap * skill_scale;
            let near = self.nearest_enemies_around_for(i, i, 1, 5);
            for t in near { if self.units[t].alive { self.apply_damage(i as i32, t, aoe, 2, true); } }
            if self.units[ti].alive { self.apply_damage(i as i32, ti, single, 2, true); }
            return;
        }

        if key == "DA_Smeech19" {
            // Gain 250/375/40000% AP shield for 3s and deal 100/150/4000% AD within 2 hexes + 4 strikes on target
            let sh_v = (if star == 1 { 250.0 } else if star == 2 { 375.0 } else { 40000.0 }) * ap;
            self.give_shield(i, sh_v, 3.0);
            let aoe = (if star == 1 { 100.0 } else if star == 2 { 150.0 } else { 4000.0 }) * ad * skill_scale;
            let near = self.nearest_enemies_around_for(i, i, 2, 6);
            for t in near { if self.units[t].alive { self.apply_damage(i as i32, t, aoe, 1, true); } }
            // 4 strikes of ~215/325 AD (use 2 strikes condensed to avoid stunlocking damage loop runtime)
            let strike = (if star == 1 { 215.0 } else if star == 2 { 325.0 } else { 2600.0 }) * ad * skill_scale;
            for _ in 0..4 { if self.units[ti].alive { self.apply_damage(i as i32, ti, strike, 1, true); } }
            self.units[i].cast_lock = 0.4;
            return;
        }
        if key == "DA_Sona19" {
            // Sona passive tick: damage 3 nearest + shield allies
            let ts = self.nearest_enemies(i, 3);
            let d = (if star == 1 { 120.0 } else if star == 2 { 180.0 } else { 1000.0 }) * ap * skill_scale;
            for t in ts { if self.units[t].alive { self.apply_damage(i as i32, t, d, 2, true); } }
            self.give_shield(i, 50.0 + 60.0 * ap, 3.0);
            self.units[i].cast_lock = 0.3;
            return;
        }
        if key == "DA_Gwen19" {
            // Big scissors: 90/135/4000 AP to line + 830/1300 AP split among enemies hit
            let small = (if star == 1 { 90.0 } else if star == 2 { 135.0 } else { 4000.0 }) * ap * skill_scale;
            let big_split = (if star == 1 { 830.0 } else if star == 2 { 1300.0 } else { 8000.0 }) * ap * skill_scale;
            let ts = self.targets_for_mode(i, ti, "line", 1, 1.0);
            let share = big_split / (ts.len().max(1) as f32);
            for t in ts {
                if self.units[t].alive { self.apply_damage(i as i32, t, small + share, 2, true); }
            }
            return;
        }
        if key == "DA_Shyvana19" {
            // Shield + transform handled in passive
            let sh_v = (if star == 1 { 400.0 } else if star == 2 { 550.0 } else { 3000.0 }) * ap;
            self.give_shield(i, sh_v * 0.8, 4.0);
            return;
        }

        if key == "DA_Draven19" {
            // Throw record dealing BladeDamage AD to target, leaves vortex 3s dealing BladeRiftPerSecondAD AD per sec within 1 hex
            let blade = (if star == 1 { 155.0 } else if star == 2 { 235.0 } else { 370.0 }) * ad * skill_scale;
            self.apply_damage(i as i32, ti, blade, 1, true);
            let vdps = (if star == 1 { 125.0 } else if star == 2 { 190.0 } else { 300.0 }) * ad * 0.65 * skill_scale;
            self.zones.push((self.units[ti].r, self.units[ti].col, i, vdps, 3.0, 1));
            return;
        }
        if key == "DA_Yone19" {
            // Use accurate Yone formula instead of over-buffed fixed weights: 10 strikes of 42/63 AD + slash 200/300 AD on target & 2 nearby
            let per_strike = (if star == 1 { 42.0 } else if star == 2 { 63.0 } else { 87.0 }) * ad;
            let slash = (if star == 1 { 200.0 } else if star == 2 { 300.0 } else { 1500.0 }) * ad;
            let ts = self.nearest_enemies_around_for(i, ti, 2, 3);
            let ts = if ts.is_empty() { vec![ti] } else { ts };
            for t in ts {
                if self.units[t].alive {
                    self.apply_damage(i as i32, t, (per_strike * 8.0 * 0.8 + slash) * skill_scale, 1, true);
                }
            }
            return;
        }

        if key == "DA_Lulu19" {
            // Wild Growth zone deals ~30/45 AP magic damage per sec to enemies within 2 hexes for 5s, plus ally buff
            self.zones.push((self.units[i].r, self.units[i].col, i, 15.0 * ap * skill_scale, 5.0, 2));
            let allies: Vec<usize> = (0..self.units.len()).filter(|&j| self.units[j].alive && self.units[j].team == self.units[i].team).collect();
            for ally in allies.iter().take(3) {
                if self.units[i].cast_count % 2 == 1 {
                    self.units[*ally].as_bonus += (0.35 + 0.2 * ap).min(0.6);
                    self.units[*ally].dmg_amp += 0.12 * ap;
                } else {
                    let hp_gain = (175.0 + (star as f32 - 1.0) * 85.0) * ap;
                    self.units[*ally].max_hp += hp_gain * 0.5;
                    self.units[*ally].hp = (self.units[*ally].hp + hp_gain).min(self.units[*ally].max_hp);
                }
            }
            self.apply_damage(i as i32, ti, 150.0 * ap * skill_scale, 2, true);
            return;
        }

        match s2.special.as_str() {
            "xayah" => {
                let n_feathers = n_t.min(60.0) as usize;
                let main_hits = (n_feathers * 7 / 10).min(20);
                for _ in 0..main_hits {
                    if self.units[ti].alive { self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, dtype, true); }
                }
                let mut near = self.nearest_enemies(i, 3);
                if near.is_empty() { near.push(ti); }
                for k in 0..(n_feathers - main_hits).min(18) {
                    let t = near[k % near.len().max(1)];
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale * 0.8, dtype, true); }
                }
            }
            "viego" => {
                let swords = (n_t * 0.7) as usize;
                for s_i in 0..swords {
                    let ts = self.nearest_enemies_around_for(i, ti, 2, 6);
                    if ts.is_empty() { break; }
                    let t = ts[s_i % ts.len()];
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                }
            }
            "janna" => {
                let ts = self.nearest_enemies(i, 3);
                if ts.is_empty() { return; }
                for t in ts { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                if self.units[i].cast_count % 4 == 0 {
                    for j in 0..self.units.len() {
                        if self.units[j].alive && self.units[j].team != self.units[i].team {
                            self.apply_damage(i as i32, j, 900.0 * ap * skill_scale, 2, true);
                        }
                    }
                }
            }
            "vayne" => {
                let base_aa = curve_from_vec(&self.data.champs[self.units[i].c as usize].aa_rows, star as i32) * ad;
                self.units[i].buff_hits = 3;
                self.units[i].buff_mag = ((w_dmg1 - base_aa) / base_aa.max(1.0)).clamp(0.4, 25.0);
                self.units[i].buff_type = 1;
                self.units[i].dmg_red = (self.units[i].dmg_red + 0.15).min(0.55);
            }
            "yasuo" => {
                let targets = self.targets_for_mode(i, ti, "line", 1, rad);
                let burst = if self.units[i].cast_count % 3 == 0 {
                    let ult_ad = if star == 1 { 400.0 } else if star == 2 { 600.0 } else { 2500.0 };
                    let slam_ad = if star == 1 { 180.0 } else if star == 2 { 270.0 } else { 2000.0 };
                    for t in targets.iter().copied() { if self.units[t].alive { self.units[t].stun_t = 1.0; } }
                    (ult_ad * ad + slam_ad * ad * 0.7) * skill_scale
                } else { w_dmg1 * skill_scale };
                for t in targets { self.apply_damage(i as i32, t, burst, dtype, true); }
            }
            "jinx" => {
                let count = ((8.0 + 10.0 * self.units[i].as_bonus.max(0.0)) as usize).clamp(8, 36);
                let near = self.nearest_enemies_around_for(i, ti, 2, 8);
                let ts = if near.is_empty() { vec![ti] } else { near };
                for h in 0..count {
                    let t = ts[h % ts.len()];
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                }
            }
            "mel" => {
                let ts = self.nearest_enemies_around_for(i, ti, 3, 3);
                let ts = if ts.is_empty() { vec![ti] } else { ts };
                for h in 0..(n_t as usize) {
                    let t = ts[h % ts.len()];
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                }
            }
            "ahri" => {
                let cnt = (6 + 2 * self.units[i].cast_count).min(14) as usize;
                let mut ts = self.nearest_enemies(i, 2);
                if ts.is_empty() { ts.push(ti); }
                for h in 0..cnt {
                    let t = ts[h % ts.len()];
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                }
            }
            "execute" => {
                if self.units[ti].hp < self.units[ti].max_hp * (0.10 + (star as f32 - 1.0) * 0.02) {
                    self.apply_damage(i as i32, ti, self.units[ti].hp + 50.0, 3, false);
                } else {
                    self.apply_damage(i as i32, ti, w_dmg1 * skill_scale, dtype, true);
                }
            }
            "yone" => {
                let ts = self.nearest_enemies_around_for(i, ti, 2, n_t.max(1.0) as usize);
                let ts = if ts.is_empty() { vec![ti] } else { ts };
                for t in ts {
                    if self.units[t].alive { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                }
            }
            _ => {
                let has_sh_heal = s2.sh_ap.get(si).copied().unwrap_or(0.0) > 0.0 || s2.sh_hp.get(si).copied().unwrap_or(0.0) > 0.0 || sh > 0.0 || heal > 0.0 || sk_kind.starts_with("shield");
                if has_sh_heal && (sk_kind.starts_with("shield") || sk_kind == "self_aoe" || sk_kind == "shield_self_aoe" || sk_kind == "target_burst") {
                    if sh > 0.0 { self.give_shield(i, sh, 4.0); }
                    if heal > 0.0 { self.heal_unit(i, heal); }
                    if sk_kind == "shield_support" {
                        let mut worst = usize::MAX; let mut wf = 1.0f32;
                        for j in 0..self.units.len() {
                            if j != i && self.units[j].alive && self.units[j].team == self.units[i].team {
                                let f = self.units[j].hp / self.units[j].max_hp;
                                if f < wf { wf = f; worst = j; }
                            }
                        }
                        if worst != usize::MAX && sh > 0.0 { self.give_shield(worst, sh * 0.85, 4.0); }
                    }
                }
                let passive_only_kind = matches!(sk_kind.as_str(), "passive_only" | "passive_nth_attack" | "passive_periodic" | "passive_revive" | "jhin" | "buff_attacks");
                if !passive_only_kind {
                    if key == "DA_Kayle19" {
                        self.units[i].kayle_empower_t = 4.0;
                        self.units[i].as_bonus += 0.25;
                        self.units[i].range_hex = 10.0;
                    } else if self.cfg.mech_splash_fix == 1 {
                        // True geometry: primary damage to mode targets; secondary damage (w_dmg2) splashes to enemies within splash_radius of primary center.
                        let prim_targets = self.targets_for_mode(i, ti, &mode, n_t.max(1.0) as usize, rad);
                        let mut hit_set: Vec<usize> = Vec::new();
                        for t in prim_targets.iter().copied() {
                            if !self.units[t].alive { continue; }
                            if w_dmg1 > 0.0 { self.apply_damage(i as i32, t, w_dmg1 * skill_scale, dtype, true); }
                            if stun_s > 0.0 { self.units[t].stun_t = self.units[t].stun_t.max(stun_s); }
                            if !hit_set.contains(&t) { hit_set.push(t); }
                        }
                        if w_dmg2 > 0.0 {
                            // Splash around primary target(s); for self_aoe/line modes splash around them without duplicating prim targets
                            let splash_r = rad.clamp(1.0, 4.0).round() as i32;
                            let centers: Vec<usize> = if hit_set.is_empty() { vec![ti] } else { hit_set.iter().take(3).copied().collect() };
                            for t in 0..self.units.len() {
                                if !self.units[t].alive || self.units[t].team == self.units[i].team || hit_set.contains(&t) { continue; }
                                let (tr, tc) = (self.units[t].r as i32, self.units[t].col as i32);
                                let near_center = centers.iter().any(|&c| hexdist_rc(tr, tc, self.units[c].r as i32, self.units[c].col as i32) <= splash_r);
                                if near_center {
                                    self.apply_damage(i as i32, t, w_dmg2 * skill_scale, dtype, true);
                                    if stun_s > 0.0 { self.units[t].stun_t = self.units[t].stun_t.max(stun_s * 0.7); }
                                }
                            }
                        }
                    } else {
                        let burst = w_dmg1 + w_dmg2 * 0.4;
                        if burst > 0.0 {
                            let targets = self.targets_for_mode(i, ti, &mode, n_t.max(1.0) as usize, rad);
                            for t in targets {
                                if !self.units[t].alive { continue; }
                                self.apply_damage(i as i32, t, burst * skill_scale, dtype, true);
                                if stun_s > 0.0 { self.units[t].stun_t = stun_s; }
                            }
                        } else if stun_s > 0.0 && self.units[ti].alive {
                            self.units[ti].stun_t = stun_s;
                        }
                    }
                } else if sk_kind == "buff_attacks" {
                    let base_aa = curve_from_vec(&self.data.champs[self.units[i].c as usize].aa_rows, star as i32) * ad;
                    self.units[i].buff_hits = 2;
                    self.units[i].buff_mag = ((w_dmg1 - base_aa) / base_aa.max(1.0)).clamp(0.4, 15.0);
                    self.units[i].buff_type = dtype;
                }
            }
        }
        if key == "DA_Sett19" {
            self.heal_unit(i, max_hp * 0.16 * ap);
            self.apply_damage(i as i32, ti, max_hp * 0.08 * ad * 2.0, 1, false);
        }
        if self.units[i].has_taunt_cast {
            for j in 0..self.units.len() {
                if self.units[j].alive && self.units[j].team != self.units[i].team && self.hexdist_units(i, j) <= 2 {
                    self.units[j].taunt_t = 2.5;
                    self.units[j].taunt_by = i as i8;
                    self.units[j].target = i as i8;
                }
            }
        }
    }

    fn targets_for_mode(&self, i: usize, ti: usize, mode: &str, n: usize, rad: f32) -> Vec<usize> {
        let (rs, cs) = (self.units[i].r as i32, self.units[i].col as i32);
        let (ri, ci) = (self.units[ti].r as i32, self.units[ti].col as i32);
        let mut out = Vec::new();
        match mode {
            "nearest" => self.nearest_enemies(i, n.clamp(1, 16)),
            "self_aoe" => {
                for j in 0..self.units.len() {
                    if self.units[j].alive && self.units[j].team != self.units[i].team {
                        if hexdist_rc(rs, cs, self.units[j].r as i32, self.units[j].col as i32) <= rad.round().max(1.0) as i32 {
                            out.push(j);
                        }
                    }
                }
                if out.is_empty() { out.push(ti); }
                out
            }
            "line" => {
                let dist_h = hexdist_rc(rs, cs, ri, ci).max(1);
                for j in 0..self.units.len() {
                    if !self.units[j].alive || self.units[j].team == self.units[i].team { continue; }
                    let jr = self.units[j].r as i32; let jc = self.units[j].col as i32;
                    if hexdist_rc(rs, cs, jr, jc) + hexdist_rc(jr, jc, ri, ci) <= dist_h + (rad as i32 - 1).max(0) {
                        out.push(j);
                    }
                }
                if !out.contains(&ti) { out.push(ti); }
                out
            }
            "multi_strikes" => {
                let mut v = self.nearest_enemies(i, 3);
                if v.is_empty() { v.push(ti); }
                v
            }
            _ => vec![ti],
        }
    }

    fn nearest_enemies_around_for(&self, caster: usize, center_idx: usize, radius: i32, k: usize) -> Vec<usize> {
        let r0 = self.units[center_idx].r as i32; let c0 = self.units[center_idx].col as i32;
        let mut v: Vec<(i32, usize)> = Vec::new();
        for j in 0..self.units.len() {
            if self.units[j].alive && self.units[j].team != self.units[caster].team {
                let d = hexdist_rc(r0, c0, self.units[j].r as i32, self.units[j].col as i32);
                if d <= radius { v.push((d, j)); }
            }
        }
        v.sort_by_key(|x| x.0);
        v.into_iter().take(k).map(|x| x.1).collect()
    }

    fn nearest_enemies(&self, i: usize, k: usize) -> Vec<usize> {
        let r0 = self.units[i].r as i32; let c0 = self.units[i].col as i32;
        let mut v: Vec<(i32, usize)> = Vec::new();
        for j in 0..self.units.len() {
            if self.units[j].alive && self.units[j].team != self.units[i].team {
                let d = hexdist_rc(r0, c0, self.units[j].r as i32, self.units[j].col as i32);
                v.push((d, j));
            }
        }
        v.sort_by_key(|x| x.0);
        v.into_iter().take(k).map(|x| x.1).collect()
    }
}
