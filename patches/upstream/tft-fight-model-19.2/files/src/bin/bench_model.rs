use std::time::Instant;
use tft_fight_model::Judge;
fn main() {
    let t0 = Instant::now();
    let judge = Judge::load(&tft_fight_model::folder(), tch::Device::Cpu).unwrap();
    println!("load weights (CPU): {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    let line = std::fs::read_to_string(format!("{}/../example.jsonl", tft_fight_model::folder().display())).unwrap();
    let one: serde_json::Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
    for bs in [1usize, 16, 64, 256] {
        let batch: Vec<serde_json::Value> = (0..bs).map(|_| one.clone()).collect();
        // warmup
        for _ in 0..5 { let _ = judge.ask(&batch); }
        let iters = if bs == 1 { 100 } else { 50 };
        let t = Instant::now();
        for _ in 0..iters { let _ = judge.ask(&batch); }
        let per_batch_ms = t.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!("batch {:3}: {:.2} ms per call -> {:.3} ms per fight ({} fights/s)", bs, per_batch_ms, per_batch_ms / bs as f64, (1000.0 / per_batch_ms * bs as f64) as u64);
    }
}
