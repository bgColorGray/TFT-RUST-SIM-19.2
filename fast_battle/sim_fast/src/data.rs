use serde::Deserialize;
use serde_json::Value as J;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Deserialize, Clone, Debug)]
pub struct CurvePt(pub f64, pub f64);

#[derive(Deserialize, Clone, Debug)]
pub struct CalcEntry(pub String, pub Vec<Option<(HashMap<String, f64>, f64)>>);

#[derive(Deserialize, Clone, Debug)]
pub struct SkillProfile {
    pub kind: String,
    pub dmg_type: String,
    pub targets: usize,
    pub num_hits: usize,
    pub radius: f64,
    pub aoe_around: String,
    pub stun: f64,
    pub shield_fracs: Vec<f64>,
    pub heal_fracs: Vec<f64>,
    pub fracs: Vec<(f64, f64, f64)>,
    pub formulas: Vec<CalcEntry>,
    #[serde(default)] pub aa_bonus_ap: Vec<f64>,
    #[serde(default)] pub aa_bonus_ad: Vec<f64>,
    #[serde(default)] pub w_dmg1: Vec<[f64; 6]>,
    #[serde(default)] pub w_phys1: Vec<[f64; 6]>,
    #[serde(default)] pub w_magic1: Vec<[f64; 6]>,
    #[serde(default)] pub w_dmg2: Vec<[f64; 6]>,
    #[serde(default)] pub w_shield: Vec<[f64; 6]>,
    #[serde(default)] pub strikes: usize,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ChampData {
    pub key: String,
    pub name_en: String,
    pub cost: i64,
    pub hp1: f64,
    pub armor: f64,
    pub mr: f64,
    #[serde(rename = "as")]
    pub as_: f64,
    pub range: i64,
    pub ms: f64,
    pub mana_max: f64,
    pub mana_start: f64,
    pub mana_per_attack: f64,
    pub crit_chance: f64,
    pub crit_dmg: f64,
    pub role: String,
    pub aa_rows: Vec<CurvePt>,
    pub traits: Vec<String>,
    pub ability_en: String,
    pub skill: SkillProfile,
    pub skill2: Skill2,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Skill2 {
    pub kind: String,
    pub dmg_type: String,
    pub target_mode: String,
    pub n_targets: Vec<f64>,
    pub radius_hex: f64,
    pub stun: f64,
    pub w_ad: Vec<f64>, pub w_ap: Vec<f64>, pub w_hp: Vec<f64>, pub w_arm: Vec<f64>, pub w_mr: Vec<f64>, pub base: Vec<f64>,
    pub w_ad2: Vec<f64>, pub w_ap2: Vec<f64>, pub w_hp2: Vec<f64>, pub base2: Vec<f64>, pub dmg_type2: String,
    pub sh_ap: Vec<f64>, pub sh_hp: Vec<f64>, pub sh_b: Vec<f64>,
    pub heal_ap: Vec<f64>, pub heal_hp: Vec<f64>,
    pub special: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ModEntry {
    pub attr: String,
    pub op: i64,
    pub val: J,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ItemEffect {
    pub cls: String,
    pub mods: Vec<ModEntry>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ItemData {
    pub key: String,
    pub name_en: String,
    pub category: Option<String>,
    pub desc_en: String,
    pub effects: Vec<ItemEffect>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TraitTierMod {
    pub attr: String,
    pub op: i64,
    pub val: f64,
    pub curve: Option<Vec<(f64, f64)>>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TraitTier {
    pub th: i64,
    pub mods: Vec<Vec<TraitTierMod>>,
}

#[derive(Default, Clone, Debug)]
pub struct ChampCalcCoeffs {
    // Each slot is [6 weights: ap, hp, ad, arm, mr, const] x 3 star levels; all-zero means absent
    pub shield: Option<[[f64; 6]; 3]>,
    pub heal: Option<[[f64; 6]; 3]>,
    pub dmg_m1: Option<[[f64; 6]; 3]>,
    pub dmg_p1: Option<[[f64; 6]; 3]>,
}

#[derive(Default, Clone, Debug)]
pub struct RoleInfo {
    pub mpa: f32,
    pub mps: f32,
    pub as_b: f32,
    pub tank_mg: bool,
    pub manaless: bool,
}

pub struct Data {
    pub champs: Vec<ChampData>,
    pub champ_id_by_key: HashMap<String, usize>,
    pub items: HashMap<String, ItemData>,
    pub item_id_by_key: HashMap<String, usize>,
    pub item_list: Vec<ItemData>,
    pub trait_ge: HashMap<String, Vec<TraitTier>>,
    pub calc_tables: HashMap<usize, ChampCalcCoeffs>,
    pub role_table: HashMap<usize, RoleInfo>,
    pub trait_names: Vec<String>,
    pub trait_id_by_name: HashMap<String, usize>,
}

fn alias_champ_key(k: &str) -> String {
    // Map common meta-data keys (DA_19_Ahri, etc.) to sim data keys
    if k.starts_with("DA_19_") {
        let rest = &k[6..];
        return format!("DA_{}19", rest);
    }
    k.to_string()
}

impl Data {
    pub fn load(json_str: &str) -> Arc<Data> {
        let root: J = serde_json::from_str(json_str).unwrap_or_else(|e| panic!("fast_data json (len={}, head={:?}): {}", json_str.len(), &json_str.chars().take(60).collect::<String>(), e));
        let champs_map = root["champs"].as_object().unwrap();
        let mut champs = Vec::new();
        for (_, v) in champs_map {
            let mut c: ChampData = serde_json::from_value(v.clone()).unwrap();
            // normalize traits to DA_xxx19 (strip .DA_xxx19 suffix)
            for t in c.traits.iter_mut() {
                if let Some(pos) = t.find('.') { t.truncate(pos); }
            }
            champs.push(c);
        }
        champs.sort_by(|a, b| a.key.cmp(&b.key));
        let mut champ_id_by_key = HashMap::new();
        for (i, c) in champs.iter().enumerate() {
            champ_id_by_key.insert(c.key.clone(), i);
            champ_id_by_key.insert(alias_champ_key(&c.key), i);
        }
        // Common aliases from jcc-meta-data
        let aliases = [("DA_19_Ahri", "DA_Ahri19"), ("DA_Seraphine19_Indie", "DA_SeraphineIndie19"), ("DA_Akali19", "DA_AkaliKDA19")];
        for (a, b) in aliases {
            if let Some(&id) = champ_id_by_key.get(b) { champ_id_by_key.insert(a.to_string(), id); }
        }

        let mut item_list: Vec<ItemData> = Vec::new();
        for (_, v) in root["items"].as_object().unwrap() {
            item_list.push(serde_json::from_value(v.clone()).unwrap());
        }
        item_list.sort_by(|a, b| a.key.cmp(&b.key));
        let mut items = HashMap::new();
        let mut item_id_by_key = HashMap::new();
        for (i, it) in item_list.iter().enumerate() {
            items.insert(it.key.clone(), it.clone());
            item_id_by_key.insert(it.key.clone(), i);
            item_id_by_key.insert(it.key.to_lowercase(), i);
        }

        let mut trait_ge: HashMap<String, Vec<TraitTier>> = HashMap::new();
        if let Some(tg) = root["trait_ge_static"].as_object() {
            for (k, v) in tg {
                trait_ge.insert(k.clone(), serde_json::from_value(v.clone()).unwrap());
            }
        }
        // Canonical short trait names (DA_Xxx19); also map full "DA_Xxx19.DA_Xxx19" paths to the SAME index.
        let mut tset: Vec<String> = Vec::new();
        let mut full_paths: Vec<(String, String)> = Vec::new();
        for c in &champs {
            for t in &c.traits {
                let short = t.split('.').next().unwrap_or(t).to_string();
                if !tset.contains(&short) { tset.push(short.clone()); }
                if t.contains('.') { full_paths.push((t.clone(), short)); }
            }
        }
        for extra in ["DA_Hitmaker19", "DA_OceanSong19", "DA_Mosher19"] {
            if !tset.contains(&extra.to_string()) { tset.push(extra.to_string()); }
        }
        tset.sort();
        let mut trait_id_by_name = HashMap::new();
        for (i, t) in tset.iter().enumerate() { trait_id_by_name.insert(t.clone(), i); }
        for (full, short) in full_paths {
            if let Some(&idx) = trait_id_by_name.get(&short) {
                trait_id_by_name.insert(full, idx);
            }
        }
        // Load exact CalcComponent linear weights (6 weights per star level: ap, hp, ad, arm, mr, const)
        let mut calc_tables: HashMap<usize, ChampCalcCoeffs> = HashMap::new();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(include_str!("calc_coeffs_embedded.json")) {
            if let Some(obj) = v.as_object() {
                for (k, ent) in obj.iter() {
                    if let Some(&cid) = champ_id_by_key.get(k.as_str()) {
                        let mut ce = ChampCalcCoeffs::default();
                        let parse3 = |key: &str| -> Option<[[f64;6];3]> {
                            let arr = ent.get(key)?.as_array()?;
                            if arr.len() < 3 { return None; }
                            let mut out = [[0.0f64; 6]; 3];
                            let mut any = false;
                            for r in 0..3 {
                                if let Some(row) = arr[r].as_array() {
                                    for c in 0..6 {
                                        out[r][c] = row.get(c).and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        if out[r][c].abs() > 1e-9 { any = true; }
                                    }
                                }
                            }
                            if any { Some(out) } else { None }
                        };
                        ce.shield = parse3("ShieldCalc1");
                        ce.heal = parse3("HealthCalc1");
                        ce.dmg_m1 = parse3("MagicDamageCalc1");
                        ce.dmg_p1 = parse3("PhysicalDamageCalc1");
                        calc_tables.insert(cid, ce);
                    }
                }
            }
        }
        let mut role_table: HashMap<usize, RoleInfo> = HashMap::new();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(include_str!("role_table_embedded.json")) {
            if let Some(obj) = v.as_object() {
                for (k, r) in obj.iter() {
                    if let Some(&cid) = champ_id_by_key.get(k.as_str()) {
                        role_table.insert(cid, RoleInfo {
                            mpa: r.get("mpa").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                            mps: r.get("mps").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                            as_b: r.get("as_b").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                            tank_mg: r.get("tank_mg").and_then(|x| x.as_bool()).unwrap_or(false),
                            manaless: r.get("manaless").and_then(|x| x.as_bool()).unwrap_or(false),
                        });
                    }
                }
            }
        }
        Arc::new(Data { champs, champ_id_by_key, items, item_id_by_key, item_list, trait_ge, calc_tables, role_table, trait_names: tset, trait_id_by_name })
    }

    pub fn champ_id(&self, key: &str) -> Option<usize> {
        self.champ_id_by_key.get(key).copied().or_else(|| self.champ_id_by_key.get(&alias_champ_key(key)).copied())
    }

    pub fn item_id(&self, key: &str) -> Option<usize> {
        self.item_id_by_key.get(key).or_else(|| self.item_id_by_key.get(&key.to_lowercase())).copied()
    }
}
