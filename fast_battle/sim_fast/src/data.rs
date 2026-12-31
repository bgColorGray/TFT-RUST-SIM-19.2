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

pub struct Data {
    pub champs: Vec<ChampData>,
    pub champ_id_by_key: HashMap<String, usize>,
    pub items: HashMap<String, ItemData>,
    pub item_id_by_key: HashMap<String, usize>,
    pub item_list: Vec<ItemData>,
    pub trait_ge: HashMap<String, Vec<TraitTier>>,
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
        // Map trait path name (DA_Xxx19) to a trait index
        let mut tset: Vec<String> = Vec::new();
        for c in &champs {
            for t in &c.traits {
                if !tset.contains(t) { tset.push(t.clone()); }
            }
        }
        // Also include emblem item traits (Hitmaker19, Oceansong19, Mosher19)
        for extra in ["DA_Hitmaker19", "DA_OceanSong19", "DA_Mosher19"] {
            if !tset.contains(&extra.to_string()) { tset.push(extra.to_string()); }
        }
        tset.sort();
        let mut trait_id_by_name = HashMap::new();
        for (i, t) in tset.iter().enumerate() { trait_id_by_name.insert(t.clone(), i); }
        Arc::new(Data { champs, champ_id_by_key, items, item_id_by_key, item_list, trait_ge, trait_names: tset, trait_id_by_name })
    }

    pub fn champ_id(&self, key: &str) -> Option<usize> {
        self.champ_id_by_key.get(key).copied().or_else(|| self.champ_id_by_key.get(&alias_champ_key(key)).copied())
    }

    pub fn item_id(&self, key: &str) -> Option<usize> {
        self.item_id_by_key.get(key).or_else(|| self.item_id_by_key.get(&key.to_lowercase())).copied()
    }
}
