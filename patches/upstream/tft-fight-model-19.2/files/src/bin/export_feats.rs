//! Export exact inputs::Batch features (same tensors Judge::ask feeds into FightModel) to flat binary + meta JSON.
//! Usage: export_feats INPUT.jsonl OUTDIR/PREFIX
use std::io::{BufRead, Write};
use tft_fight_model::{fight, inputs, statics};

fn main() {
    let inp = std::env::args().nth(1).expect("input.jsonl");
    let prefix = std::env::args().nth(2).expect("out prefix");
    let folder = tft_fight_model::folder();
    let vocab: statics::Vocab = statics::Vocab::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join("vocab.json")).unwrap()).unwrap());
    let statics: statics::Statics = statics::Statics::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join("statics.json")).unwrap()).unwrap());
    let mut b = inputs::Batch::default();
    let mut ids = Vec::new();
    for l in std::io::BufReader::new(std::fs::File::open(&inp).unwrap()).lines() {
        let t = l.unwrap();
        if t.trim().is_empty() { continue; }
        let v: serde_json::Value = serde_json::from_str(&t).unwrap();
        ids.push(v["id"].as_str().unwrap_or("").to_string());
        b.push(&fight::Fight::from_json(&v, &vocab), &statics);
    }
    let write_i64 = |name: &str, vals: &[i64]| {
        let mut f = std::fs::File::create(format!("{prefix}_{name}.i64")).unwrap();
        for &x in vals { f.write_all(&x.to_le_bytes()).unwrap(); }
    };
    let write_f32 = |name: &str, vals: &[f32]| {
        let mut f = std::fs::File::create(format!("{prefix}_{name}.f32")).unwrap();
        for &x in vals { f.write_all(&x.to_le_bytes()).unwrap(); }
    };
    write_i64("champ", &b.champ); write_i64("star", &b.star); write_i64("cost", &b.cost);
    write_i64("hex", &b.hex); write_i64("items", &b.items); write_i64("unit_traits", &b.unit_traits);
    write_i64("traits", &b.traits); write_i64("augments", &b.augments); write_i64("charms", &b.charms);
    write_i64("encounter", &b.encounter);
    write_f32("unit_num", &b.unit_num); write_f32("unit_valid", &b.unit_valid);
    write_f32("trait_num", &b.trait_num); write_f32("trait_valid", &b.trait_valid);
    write_f32("fight", &b.fight);
    let meta = serde_json::json!({"n": b.n, "ids": ids});
    std::fs::write(format!("{prefix}_meta.json"), serde_json::to_string(&meta).unwrap()).unwrap();
    eprintln!("exported {} rows to {}", b.n, prefix);
}
