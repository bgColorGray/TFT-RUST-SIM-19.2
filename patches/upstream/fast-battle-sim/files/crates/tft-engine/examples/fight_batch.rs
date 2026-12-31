//! Run many fight cases: JSONL, one case per line, N seeds each (default 30); prints id, wins, ms/fight.
//! Usage: fight_batch CASES.jsonl [N=30]
use std::io::{BufRead, Write};
use std::rc::Rc;
use tft_engine::image::Image;

fn main() {
    let path = std::env::args().nth(1).expect("CASES.jsonl");
    let n: usize = std::env::args().nth(2).and_then(|a| a.parse().ok()).unwrap_or(30);
    let image = Rc::new(Image::load_default());
    let f = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let mut total = 0usize;
    for (li, line) in f.lines().enumerate() {
        let line = line.unwrap();
        if line.trim().is_empty() { continue; }
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        let id = v["id"].as_str().unwrap_or("").to_string();
        let sc = v["case"].clone();
        let seeds = v["seeds"].as_u64().map(|s| s as usize).unwrap_or(n);
        let mut w = [0usize; 3];
        let t = std::time::Instant::now();
        for k in 0..seeds {
            let o = tft_engine::fight_play::play(&image, &sc, 1u64.wrapping_mul(1_000_003).wrapping_add(k as u64));
            match o[0].as_i64() { Some(0) => w[0] += 1, Some(1) => w[1] += 1, _ => w[2] += 1 }
        }
        let dt = t.elapsed().as_secs_f64();
        total += seeds;
        writeln!(out, "{}\t{}\t{}\t{}\t{:.1}", li, id, w[0], w[1], w[2]).unwrap();
    }
    eprintln!("done {total} fights");
}
