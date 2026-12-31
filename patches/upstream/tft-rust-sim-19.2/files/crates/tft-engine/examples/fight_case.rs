//! Play a fight case given as a JSON file N times (seeds 1..N) and report win rates, time and sample outcomes.
use std::rc::Rc;
use tft_engine::image::Image;

fn main() {
    let path = std::env::args().nth(1).expect("CASE.json");
    let n: usize = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(50);
    let sc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let image = Rc::new(Image::load_default());
    let mut win = [0usize; 3];
    let mut secs = 0.0;
    let t = std::time::Instant::now();
    for k in 0..n {
        let out = tft_engine::fight_play::play(&image, &sc, 1u64.wrapping_mul(1_000_003).wrapping_add(k as u64));
        if k < 3 { println!("  sample {k}: {out}"); }
        if let Some(s) = out[5].as_f64() { secs += s; }
        match out[0].as_i64() { Some(0) => win[0] += 1, Some(1) => win[1] += 1, _ => win[2] += 1 }
    }
    let dt = t.elapsed().as_secs_f64();
    println!("{path}: N={n} home {} away {} draw/timeout {} avg_len {:.1}s | {:.1} ms/fight ({:.1}/s)", win[0], win[1], win[2], secs / n as f64, dt * 1000.0 / n as f64, n as f64 / dt.max(1e-9));
}
