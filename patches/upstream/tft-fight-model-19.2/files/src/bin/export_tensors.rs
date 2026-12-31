//! Encode model-input JSONL (format of model example.jsonl) into binary float/int tensors via the
//! ORIGINAL inputs::Batch encoder, so PyTorch fine-tuning sees 100% identical features.
//! Output format: 12 little-endian arrays with shapes from config, row-major over N records, or
//! simpler: write a JSONL of raw float/int arrays? Too slow. Write a single binary file with fixed stride.
//! Usage: export_tensors IN.jsonl OUT_PREFIX
//! Writes OUT_PREFIX.bin (interleaved per record) and OUT_PREFIX.meta.json with offsets.
use std::io::{BufRead, Write};
use tft_fight_model::{inputs, statics};

fn main() {
    let input = std::env::args().nth(1).unwrap();
    let prefix = std::env::args().nth(2).unwrap();
    let st = statics::Statics::from_json(&serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/model/statics.json")).unwrap()).unwrap());
    let vocab = statics::Vocab::from_json(&serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/model/vocab.json")).unwrap()).unwrap());
    let f = std::io::BufReader::new(std::fs::File::open(&input).unwrap());
    let lines: Vec<serde_json::Value> = f.lines().filter_map(|l| l.ok()).filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(&l).unwrap()).collect();
    let mut i64_out = std::io::BufWriter::new(std::fs::File::create(format!("{prefix}.i64")).unwrap());
    let mut f32_out = std::io::BufWriter::new(std::fs::File::create(format!("{prefix}.f32")).unwrap());
    // write fixed-stride per record
    let n_units = inputs::UNITS; let n_traits = inputs::TRAITS; let n_aug = inputs::AUGMENTS; let n_charms = inputs::CHARMS;
    let meta = serde_json::json!({
        "n": lines.len(), "UNITS": n_units, "TRAITS": n_traits, "AUGMENTS": n_aug, "CHARMS": n_charms,
        "unit_num": inputs::UNIT_F, "trait_num": inputs::TRAIT_F, "fight": inputs::FIGHT_F,
    });
    for line in &lines {
        let mut b = inputs::Batch::default();
        b.push(&tft_fight_model::fight::Fight::from_json(line, &vocab), &st);
        for &v in &b.champ { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.star { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.cost { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.hex { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.items { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.unit_traits { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.traits { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.augments { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.charms { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.encounter { i64_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.unit_num { f32_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.unit_valid { f32_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.trait_num { f32_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.trait_valid { f32_out.write_all(&v.to_le_bytes()).unwrap(); }
        for &v in &b.fight { f32_out.write_all(&v.to_le_bytes()).unwrap(); }
    }
    std::fs::write(format!("{prefix}.meta.json"), serde_json::to_string_pretty(&meta).unwrap()).unwrap();
    eprintln!("exported {} records to {prefix}.{{i64,f32}}", lines.len());
}
