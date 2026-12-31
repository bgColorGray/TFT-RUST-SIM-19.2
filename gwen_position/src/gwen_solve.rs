//! gwen_solve.rs — Windows / Linux 站位双边博弈搜索器（纯 EngineFight 完整战斗，无早停）。
//!
//! 用法:
//!   gwen_solve.exe serve <data_dir> [threads]
//!   gwen_solve.exe once  <data_dir> <req.json> <out.json>
//!   gwen_solve.exe eval  <data_dir> <req.json> <out.json> <seeds> <seed_base>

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

type Unit = (String, i64, (i32, i32), Vec<Name>);
type Pos = [u8; 9];
type ObsMap = HashMap<Pos, HashMap<(u16, u32), (f64, f64, f64)>>;

fn rc_of(c: u8) -> (i32, i32) { ((c / 7) as i32, (c % 7) as i32) }

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f64(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn gen(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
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
    v.as_array().into_iter().flatten().map(|u| (
        u[0].as_str().unwrap_or("").to_string(),
        u[1].as_i64().unwrap_or(1),
        (u[2].as_i64().unwrap_or(0) as i32, u[3].as_i64().unwrap_or(0) as i32),
        u[4].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect(),
    )).collect()
}

fn parse_names(v: &serde_json::Value) -> Vec<Name> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(Name::new)).collect()
}

fn unit_range_from_image(image: &Image, name: &str) -> f64 {
    let suffix = format!(".{}", name);
    let mut found: Option<Name> = None;
    for p in image.raw.iter() {
        if p.0.as_str().ends_with(&suffix) { found = Some(*p.0); break; }
    }
    // fallback using function access on image.raw_order if iter keys differ
    let _ = found;
    1.0
}
