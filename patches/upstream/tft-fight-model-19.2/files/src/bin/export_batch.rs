//! Encode a pool of fights with the real Batch encoder and dump tensors + reference outputs.
use std::io::Write;
use serde_json::json;
use tft_fight_model::Judge;
use tft_fight_model::inputs::Batch;
use tft_fight_model::fight::Fight;

fn main() {
    let folder = tft_fight_model::folder();
    let ex_s = std::fs::read_to_string("example.jsonl").unwrap();
    let ex: serde_json::Value = serde_json::from_str(&ex_s).unwrap();
    let mut fights = Vec::new();
    for k in 0..2048 {
        let mut e = ex.clone();
        e["home"][3][3] = json!(k % 7);
        e["away"][3][3] = json!((k * 3) % 7);
        e["home"][4][2] = json!((k / 7) % 4);
        e["home_level"] = json!(5 + (k % 6));
        fights.push(Fight::from_json(&e, &VocabHolder::vocab(&folder)));
    }
    let judge = Judge::load(&folder, tch::Device::Cpu).unwrap();
    // re-parse with batch up to 1024 using Judge's internal statics/vocab via ask on JSONs
    let mut raw_jsons = Vec::new();
    for k in 0..2048 {
        let mut e = ex.clone();
        e["home"][3][3] = json!(k % 7);
        e["away"][3][3] = json!((k * 3) % 7);
        e["home"][4][2] = json!((k / 7) % 4);
        e["home_level"] = json!(5 + (k % 6));
        raw_jsons.push(e);
    }
    // use real encoder via a helper that constructs Batch from JSONs (Judge::ask does this internally; here do it manually with Statics/Vocab)
    let statics = tft_fight_model::statics::Statics::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join("statics.json")).unwrap()).unwrap());
    let vocab = tft_fight_model::statics::Vocab::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join("vocab.json")).unwrap()).unwrap());
    let mut b = Batch::default();
    for e in &raw_jsons { b.push(&Fight::from_json(e, &vocab), &statics); }
    // dump each field as little-endian binary
    let outdir = std::path::PathBuf::from("../../export_gpu_bench");
    std::fs::create_dir_all(&outdir).unwrap();
    let wr_i64 = |name: &str, v: &[i64]| { let mut f = std::fs::File::create(outdir.join(format!("{name}.i64"))).unwrap(); for x in v { f.write_all(&x.to_le_bytes()).unwrap(); } };
    let wr_f32 = |name: &str, v: &[f32]| { let mut f = std::fs::File::create(outdir.join(format!("{name}.f32"))).unwrap(); for x in v { f.write_all(&x.to_le_bytes()).unwrap(); } };
    wr_i64("champ", &b.champ); wr_i64("star", &b.star); wr_i64("cost", &b.cost); wr_i64("hex", &b.hex);
    wr_i64("items", &b.items); wr_i64("unit_traits", &b.unit_traits);
    wr_i64("traits", &b.traits); wr_i64("augments", &b.augments); wr_i64("charms", &b.charms); wr_i64("encounter", &b.encounter);
    wr_f32("unit_num", &b.unit_num); wr_f32("unit_valid", &b.unit_valid); wr_f32("trait_num", &b.trait_num); wr_f32("trait_valid", &b.trait_valid); wr_f32("fight", &b.fight);
    // reference outputs on cpu
    let n = 256;
    let ref_ans = judge.ask(&raw_jsons[..n]);
    let ref_v: Vec<serde_json::Value> = ref_ans.iter().map(|a| json!([a.win, a.draw, a.damage])).collect();
    std::fs::write(outdir.join("ref_cpu_256.json"), serde_json::to_string(&ref_v).unwrap()).unwrap();
    // also copy weights & config (use cp -c clone outside or just write small copies; weights is 58MB)
    std::fs::write(outdir.join("meta.json"), serde_json::to_string(&json!({
        "n": b.n, "n_champ": 180, "d": 512
    })).unwrap()).unwrap();
    let _ = fights;
    println!("exported batch n={} to {}", b.n, outdir.display());
}

struct VocabHolder;
impl VocabHolder {
    fn vocab(folder: &std::path::Path) -> tft_fight_model::statics::Vocab {
        tft_fight_model::statics::Vocab::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join("vocab.json")).unwrap()).unwrap())
    }
}
