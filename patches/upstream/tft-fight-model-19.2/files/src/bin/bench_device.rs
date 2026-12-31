//! Benchmark Judge on CPU vs MPS (Apple GPU) and check agreement of scores.
use std::time::Instant;
use tft_fight_model::Judge;

fn main() {
    let folder = tft_fight_model::folder();
    let cpu = Judge::load(&folder, tch::Device::Cpu).expect("cpu model");
    let ex_s = std::fs::read_to_string("example.jsonl").unwrap(); let ex: serde_json::Value = serde_json::from_str(&ex_s).unwrap();
    // build a varied batch pool: vary hex of a couple units
    let mut pool: Vec<serde_json::Value> = Vec::new();
    for k in 0..4096 {
        let mut e = ex.clone();
        e["home"][3][3] = serde_json::json!(k % 7);
        e["away"][3][3] = serde_json::json!((k * 3) % 7);
        e["home"][4][2] = serde_json::json!((k / 7) % 4);
        pool.push(e);
    }
    let _ = &cpu;
    let a = cpu.ask(&pool[..64]);
    for bsize in [1usize, 64, 256, 1024, 4096] {
        // warmup
        let _ = cpu.ask(&pool[..bsize]);
        let t = Instant::now();
        let r = cpu.ask(&pool[..bsize]);
        let dt = t.elapsed().as_secs_f64();
        println!("CPU batch {bsize}: {dt:.4}s = {:.0} fights/s ({:.3} ms/fight), first win {:.4}", bsize as f64 / dt, dt * 1000.0 / bsize as f64, r[0].win);
    }
    match Judge::load(&folder, tch::Device::Mps) {
        Err(e) => println!("MPS load failed: {e}"),
        Ok(mps) => {
            let b = mps.ask(&pool[..64]);
            let maxdiff = a.iter().zip(b.iter()).map(|(x, y)| (x.win - y.win).abs()).fold(0f64, f64::max);
            println!("MPS vs CPU max |win diff| on 64 items: {maxdiff:.6}");
            for bsize in [1usize, 64, 256, 1024, 4096] {
                let _ = mps.ask(&pool[..bsize]);
                let t = Instant::now();
                let r = mps.ask(&pool[..bsize]);
                let dt = t.elapsed().as_secs_f64();
                println!("MPS batch {bsize}: {dt:.4}s = {:.0} fights/s ({:.3} ms/fight), first win {:.4}", bsize as f64 / dt, dt * 1000.0 / bsize as f64, r[0].win);
            }
        }
    }
}
