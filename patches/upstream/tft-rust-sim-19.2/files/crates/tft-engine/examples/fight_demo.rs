//! Demo: play made-up fights from a JSON case and time them.
//! Usage: fight_demo [N=20] [SEED=1]

use std::rc::Rc;
use tft_engine::image::Image;
use serde_json::json;

fn unit(data: &str, team: i64, own_row: i64, own_col: i64, star: i64, items: &[&str]) -> serde_json::Value {
    // cases take world hex: the visitor is mirrored onto the far half (7 - row, 6 - col)
    let (r, c) = if team == 0 { (own_row, own_col) } else { (7 - own_row, 6 - own_col) };
    json!({"key": format!("{data}#{}", team), "data": data, "team": team, "hex": [r, c], "star": star, "items": items})
}

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(20);
    let seed: u64 = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(1);
    let t = std::time::Instant::now();
    let image = Rc::new(Image::load_default());
    println!("image load {:.2} s", t.elapsed().as_secs_f64());
    let sc = json!({
        "stage": 4, "round": 2,
        "units": [
            unit("DA_Yasuo19",   0, 3, 3, 2, &["DA_InfinityEdge", "DA_Bloodthirster"]),
            unit("DA_Yone19",    0, 3, 2, 2, &["DA_GuardianAngel"]),
            unit("DA_Garen19",   0, 2, 3, 2, &["DA_WarmogsArmor", "DA_GargoyleStoneplate"]),
            unit("DA_Leona19",   0, 2, 4, 2, &["DA_WarmogsArmor"]),
            unit("DA_TwistedFate19", 0, 0, 3, 2, &[]),
            unit("DA_Ashe19",    1, 3, 3, 2, &["DA_GuinsoosRageblade"]),
            unit("DA_Ksante19",  1, 3, 2, 2, &["DA_WarmogsArmor"]),
            unit("DA_Rakan19",   1, 3, 4, 1, &[]),
            unit("DA_Leona19",   1, 2, 3, 2, &["DA_GargoyleStoneplate"]),
            unit("DA_Kayle19",   1, 0, 5, 1, &[]),
            unit("DA_TwistedFate19", 1, 0, 1, 1, &[])
        ]
    });
    let mut wins = [0usize; 3];
    let t = std::time::Instant::now();
    for k in 0..n {
        let out = tft_engine::fight_play::play(&image, &sc, seed.wrapping_mul(1_000_003).wrapping_add(k as u64));
        let w = out[0].as_i64();
        wins[match w { Some(0) => 0, Some(1) => 1, _ => 2 }] += 1;
        if k < 5 || k == n - 1 { println!("fight {k}: {out}"); }
    }
    let dt = t.elapsed().as_secs_f64();
    println!("{n} fights in {dt:.2} s = {:.1} fights/s ({:.1} ms each); home wins {} away wins {} draws/timeouts {}", n as f64 / dt.max(1e-9), dt * 1000.0 / n as f64, wins[0], wins[1], wins[2]);
}
