//! Fast analytical/positional placement scorer (Route C alternative coarse scorer).
//! Estimates a board's effective combat power under a specific placement by computing:
//!  - static team power (EHP, sustained DPS, burst on first 8s, trait & item synergies)
//!  - frontline interception (how well tanks protect backline carries, cover angles from threats)
//!  - threat-to-carry distance & exposure (enemies' closest threat vs friendly peel)
//!  - synergy adjacency (shield/heal supports near carries, aura coverage)
//! Runtime per placement evaluation: ~3-8 microseconds (far cheaper than full tick simulation).

use crate::data::Data;
use crate::engine::{hexdist_rc, BoardSpec, ROWS, COLS};

#[derive(Clone, Copy, Debug)]
pub struct UnitProfile {
    pub hp_eff: f32,     // effective hp vs physical/magic mix
    pub dps_8s: f32,     // expected sustained damage in first 8s (1 star baseline scaled by star)
    pub burst_8s: f32,   // spell damage expected in first 8s
    pub shield_hps: f32, // self-heal/shield sustain per second
    pub range: f32,
    pub is_carry: bool,  // high output carry archetype
    pub is_tank: bool,
    pub is_support: bool,
    pub is_assassin: bool,
}

pub struct HeuristicModel {
    pub profiles: Vec<UnitProfile>,
    pub power_scale: f32,
}

fn curve_val(rows: &[crate::data::CurvePt], x: f64) -> f32 {
    if rows.is_empty() { return 0.0; }
    if x <= rows[0].0 { return rows[0].1 as f32; }
    if x >= rows[rows.len() - 1].0 { return rows[rows.len() - 1].1 as f32; }
    for i in 0..rows.len()-1 {
        if x <= rows[i+1].0 {
            let (x0,y0)=(rows[i].0,rows[i].1); let (x1,y1)=(rows[i+1].0,rows[i+1].1);
            return (y0 + (x-x0)/(x1-x0).max(1e-9)*(y1-y0)) as f32;
        }
    }
    rows[rows.len()-1].1 as f32
}

fn eval_w(w: &[f64; 6], ad: f32, ap: f32, hp: f32, arm: f32, mr: f32) -> f32 {
    (w[0]*ad as f64 + w[1]*ap as f64 + w[2]*hp as f64 + w[3]*arm as f64 + w[4]*mr as f64 + w[5]*ap as f64) as f32
}

impl HeuristicModel {
    pub fn new(data: &Data) -> Self {
        let mut profiles = Vec::new();
        for c in &data.champs {
            let star = 2i32;
            let s_idx = 1usize;
            let hp = c.hp1 as f32 * 1.8;
            let ad = 1.05; let ap = 1.05;
            let aa_dmg = curve_val(&c.aa_rows, star as f64) * ad;
            let base_as = c.as_ as f32;
            // Estimate cast cycle time: mana_max / (mana_per_attack * as + mana_per_sec + dmg_taken_mana)
            let mpa = if c.mana_per_attack > 0.0 { c.mana_per_attack as f32 } else {
                match c.role.as_str() { "tank" => 5.0, "caster" => 7.0, "specialist" => 0.0, _ => 10.0 }
            };
            let mps = if c.role == "caster" { 2.0 } else { 0.0 };
            let mp_max = c.mana_max as f32;
            let dmg_taken_mana = if c.role == "tank" { 5.0 } else { 1.5 };
            let mana_rate = (mpa * base_as + mps + dmg_taken_mana).max(1.0);
            let cycle_t = if mp_max > 4.0 { (mp_max / mana_rate).max(1.5) + 0.45 } else { 4.0 };

            let w1 = c.skill.w_dmg1.get(s_idx).map(|w| eval_w(w, ad, ap, hp, 50.0, 50.0)).unwrap_or(0.0).max(0.0);
            let w2 = c.skill.w_dmg2.get(s_idx).map(|w| eval_w(w, ad, ap, hp, 50.0, 50.0)).unwrap_or(0.0).max(0.0);
            let wp1 = c.skill.w_phys1.get(s_idx).map(|w| eval_w(w, ad, ap, hp, 50.0, 50.0)).unwrap_or(0.0).max(0.0);
            let wm1 = c.skill.w_magic1.get(s_idx).map(|w| eval_w(w, ad, ap, hp, 50.0, 50.0)).unwrap_or(0.0).max(0.0);

            let mut n_targets = 1.0f32;
            if matches!(c.skill.kind.as_str(), "self_aoe" | "line_aoe" | "shield_self_aoe") { n_targets = 2.4; }
            if c.skill.kind == "nearest_n" { n_targets = c.skill.targets as f32; }
            if c.skill.kind == "missiles" { n_targets = (c.skill.targets as f32).min(4.0) + 0.6; }

            // Spell damage per cast
            let mut spell_dmg = if c.skill.kind == "buff_attacks" {
                (w1 - aa_dmg).max(0.0) * 3.0 * n_targets * 0.7
            } else if c.skill.kind == "missiles" {
                w1 * (if c.key == "DA_Mel19" { 22.0 } else if c.key == "DA_Jinx19" { 14.0 } else { 8.0 }) * n_targets.min(3.0)
            } else {
                w1.max(wp1).max(wm1) * 0.8 + w2.max(0.0) * 0.4
            };
            // Passive nth attack extra DPS
            let mut passive_dps = 0.0f32;
            if c.key == "DA_Jhin19" {
                passive_dps = aa_dmg * base_as * 0.95;
            } else if c.key == "DA_Gnar19" {
                passive_dps = (w1 + 0.0) * base_as * 0.3;
            } else if c.key == "DA_Ahri19" {
                spell_dmg = 10.0 * 27.0 * ap;
            }
            let aa_dps = if c.key == "DA_Sona19" { 0.0 } else { aa_dmg * base_as + passive_dps };
            let casts_8s = if cycle_t > 0.0 { 8.0 / cycle_t } else { 0.0 };
            let spell_dps = (spell_dmg * casts_8s * n_targets) / 8.0;
            let dps_8s = aa_dps + spell_dps;

            let sh_w = c.skill.w_shield.get(s_idx).map(|w| eval_w(w, ad, ap, hp, 50.0, 50.0)).unwrap_or(0.0);
            let sh_txt = c.skill.shield_fracs.get(s_idx).copied().unwrap_or(0.0) as f32 * ap;
            let shield_per_cast = sh_w.max(sh_txt);
            let heal_per_cast = c.skill.heal_fracs.get(s_idx).copied().unwrap_or(0.0) as f32 * ap + c.skill.w_dmg1.get(s_idx).map(|w| if c.ability_en.to_lowercase().contains("heal") { (w[2]*hp as f64) as f32 } else { 0.0 }).unwrap_or(0.0);
            let shield_hps = (shield_per_cast + heal_per_cast) * casts_8s / 8.0;
            // Olaf/Omnivamp sustain
            let sustain_hps = shield_hps + if c.key == "DA_Olaf19" { hp * 0.018 * base_as } else { 0.0 };

            let mit_avg = 100.0 / (100.0 + (c.armor as f32 + c.mr as f32) * 0.5);
            let hp_eff = (hp + sustain_hps * 8.0) / mit_avg.max(0.2);
            let role = c.role.as_str();
            let is_assassin = role == "assassin";
            let is_tank = role == "tank" || (c.skill.shield_fracs.get(1).copied().unwrap_or(0.0) > 200.0 && c.range == 1);
            let is_carry = (dps_8s > 220.0 && role != "tank") || c.cost >= 4 && c.range >= 3;
            let is_support = c.ability_en.to_lowercase().contains("grant") && c.ability_en.to_lowercase().contains("shield")
                || c.key == "DA_Yuumi19" || c.key == "DA_Lulu19" || c.key == "DA_Nasus19";

            profiles.push(UnitProfile {
                hp_eff, dps_8s: dps_8s.max(40.0), burst_8s: spell_dmg * casts_8s,
                shield_hps: sustain_hps, range: c.range as f32, is_carry, is_tank, is_support, is_assassin,
            });
        }
        Self { profiles, power_scale: 1.0 }
    }

    /// Score board0 (home, placing `pos`) against board1 (away at default positions).
    /// Returns a positive score ~ expected margin/log-odds scale for ranking placements.
    pub fn score_placement(&self, data: &Data, b0: &BoardSpec, b1: &BoardSpec, pos: &[u8], item_ids_h: &[Vec<usize>]) -> f32 {
        // Cross-team positional combat score: models interception, carry exposure, focus fire and backline pressure.
        let mut us: Vec<(i32, i32, f32, f32, UnitProfile)> = Vec::new();
        for (i, (cid, star, (r_in, c_in), _)) in b0.units.iter().enumerate() {
            let (r, c) = if i < pos.len() { ((pos[i] / 7) as i32, (pos[i] % 7) as i32) } else { (*r_in, *c_in) };
            if r < 0 || r >= ROWS || c < 0 || c >= COLS { continue; }
            let sm = match *star { 1 => 0.58, 2 => 1.0, 3 => 1.78, _ => 2.6 };
            let pr = self.profiles[*cid];
            us.push((r, c, pr.dps_8s * sm, pr.hp_eff * sm, pr));
        }
        let mut them: Vec<(i32, i32, f32, f32, UnitProfile)> = Vec::new();
        for (cid, star, (r_in, c_in), _) in b1.units.iter() {
            let r = 7 - *r_in; let c = 6 - *c_in;
            if r < 0 || r >= ROWS || c < 0 || c >= COLS { continue; }
            let sm = match *star { 1 => 0.58, 2 => 1.0, 3 => 1.78, _ => 2.6 };
            let pr = self.profiles[*cid];
            them.push((r, c, pr.dps_8s * sm, pr.hp_eff * sm, pr));
        }
        let t1_off: f32 = them.iter().map(|x| x.2).sum();
        let t1_hp: f32 = them.iter().map(|x| x.3).sum();
        let t0_off: f32 = us.iter().map(|x| x.2).sum();
        let t0_hp: f32 = us.iter().map(|x| x.3).sum();
        if us.is_empty() || them.is_empty() { return 0.0; }

        // Simulate a simple "time-to-reach + damage race" abstract battle over 12 seconds:
        // Step units move toward nearest enemy (intercepting along hex distance) every 1.0s virtual time step (~15 steps per sec is overkill; 24 steps of 0.5s -> 12s).
        // Cost: 24 steps * 18 units * 18 = ~7,776 ops -> ~3-5 us in release Rust.
        let mut ux: Vec<f32> = us.iter().map(|x| (x.0 * 100) as f32).collect();
        let mut uy: Vec<f32> = us.iter().map(|x| (x.1 * 100) as f32).collect();
        let mut uhp: Vec<f32> = us.iter().map(|x| x.3 * 0.85).collect(); // weighted HP proxy
        let mut tx: Vec<f32> = them.iter().map(|x| (x.0 * 100) as f32).collect();
        let mut ty: Vec<f32> = them.iter().map(|x| (x.1 * 100) as f32).collect();
        let mut thp: Vec<f32> = them.iter().map(|x| x.3 * 0.85).collect();
        let n_u = us.len(); let n_t = them.len();

        // Each virtual 0.5s step:
        // - Units acquire nearest reachable target (prefer already-attacking target with stickiness via previous target? Simple nearest in hex dist, with ranged units preferring exposed backline only if closer than frontline by >=1 hex)
        // - Move melee (range < 2) 1 hex toward target if out of range; ranged in range stand still
        // - In-range units deal damage (converted from DPS to 0.5s chunk, with carry targeting scaling)
        let mut u_targets: Vec<usize> = vec![usize::MAX; n_u];
        let mut t_targets: Vec<usize> = vec![usize::MAX; n_t];
        let dt = 0.5f32;
        for _step in 0..26 {
            // Acquire for us
            for i in 0..n_u {
                if uhp[i] <= 0.0 { continue; }
                let cur_t = u_targets[i];
                let mut keep = cur_t < n_t && thp[cur_t] > 0.0 && {
                    let dx = tx[cur_t]-ux[i]; let dy = ty[cur_t]-uy[i];
                    (dx*dx+dy*dy).sqrt() <= (us[i].4.range * 115.0 + 50.0).max(130.0)
                };
                if !keep {
                    let mut best = usize::MAX; let mut best_d = 1e9f32;
                    for j in 0..n_t {
                        if thp[j] <= 0.0 { continue; }
                        let dx = tx[j]-ux[i]; let dy = ty[j]-uy[i];
                        let d = (dx*dx+dy*dy).sqrt();
                        let pen = if us[i].4.is_assassin && _step < 4 { -120.0 * (them[j].4.range) } else { 0.0 };
                        if d + pen < best_d { best_d = d + pen; best = j; }
                    }
                    u_targets[i] = best;
                    if best != usize::MAX {
                        // Move if melee or out of range
                        let reach = (us[i].4.range * 115.0 + 50.0).max(130.0);
                        if best_d > reach {
                            let dx = tx[best]-ux[i]; let dy = ty[best]-uy[i];
                            let dd = (dx*dx+dy*dy).sqrt().max(1.0);
                            let step_sz = 115.0;
                            let mv = (dd - reach).min(step_sz).max(0.0);
                            ux[i] += dx/dd*mv; uy[i] += dy/dd*mv;
                        }
                    }
                }
            }
            for j in 0..n_t {
                if thp[j] <= 0.0 { continue; }
                let cur_t = t_targets[j];
                let mut keep = cur_t < n_u && uhp[cur_t] > 0.0 && {
                    let dx = ux[cur_t]-tx[j]; let dy = uy[cur_t]-ty[j];
                    (dx*dx+dy*dy).sqrt() <= (them[j].4.range * 115.0 + 50.0).max(130.0)
                };
                if !keep {
                    let mut best = usize::MAX; let mut best_d = 1e9f32;
                    for i in 0..n_u {
                        if uhp[i] <= 0.0 { continue; }
                        let dx = ux[i]-tx[j]; let dy = uy[i]-ty[j];
                        let d = (dx*dx+dy*dy).sqrt();
                        let pen = if them[j].4.is_assassin && _step < 4 { -120.0 * us[i].4.range } else { 0.0 };
                        if d + pen < best_d { best_d = d + pen; best = i; }
                    }
                    t_targets[j] = best;
                    if best != usize::MAX {
                        let reach = (them[j].4.range * 115.0 + 50.0).max(130.0);
                        if best_d > reach {
                            let dx = ux[best]-tx[j]; let dy = uy[best]-ty[j];
                            let dd = (dx*dx+dy*dy).sqrt().max(1.0);
                            let step_sz = 115.0;
                            let mv = (dd - reach).min(step_sz).max(0.0);
                            tx[j] += dx/dd*mv; ty[j] += dy/dd*mv;
                        }
                    }
                }
            }
            // Deal damage after all moves this step
            for i in 0..n_u {
                if uhp[i] <= 0.0 { continue; }
                let j = u_targets[i];
                if j < n_t && thp[j] > 0.0 {
                    let dx = tx[j]-ux[i]; let dy = ty[j]-uy[i];
                    if (dx*dx+dy*dy).sqrt() <= (us[i].4.range * 115.0 + 50.0).max(130.0) {
                        thp[j] -= us[i].2 * dt;
                    }
                }
            }
            for j in 0..n_t {
                if thp[j] <= 0.0 { continue; }
                let i = t_targets[j];
                if i < n_u && uhp[i] > 0.0 {
                    let dx = ux[i]-tx[j]; let dy = uy[i]-ty[j];
                    if (dx*dx+dy*dy).sqrt() <= (them[j].4.range * 115.0 + 50.0).max(130.0) {
                        uhp[i] -= them[j].2 * dt;
                    }
                }
            }
        }
        let alive_u: f32 = uhp.iter().filter(|&&h| h > 0.0).count() as f32;
        let alive_t: f32 = thp.iter().filter(|&&h| h > 0.0).count() as f32;
        let hp_u: f32 = uhp.iter().map(|&h| h.max(0.0)).sum::<f32>() / (t0_hp*0.85).max(1.0);
        let hp_t: f32 = thp.iter().map(|&h| h.max(0.0)).sum::<f32>() / (t1_hp*0.85).max(1.0);
        // Position score in margin units
        (alive_u - alive_t) * 0.10 + (hp_u - hp_t) * 3.0 + ((t0_off - t1_off) * 0.0002)
    }

    fn team_power(&self, data: &Data, b: &BoardSpec, pos: &[u8], item_ids: &[Vec<usize>], use_pos: bool) -> TeamPower {
        let n = b.units.len();
        let mut up: Vec<(usize, f32, f32, UnitProfile, u32)> = Vec::with_capacity(n); // (cell, dps, hp_eff, profile, item_mask)
        let mut item_flags = Vec::with_capacity(n);
        for (i, (cid, star, (r_in, c_in), its)) in b.units.iter().enumerate() {
            if *cid >= self.profiles.len() { continue; }
            let mut r = *r_in as i32; let mut c = *c_in as i32;
            if use_pos && i < pos.len() {
                r = (pos[i] / 7) as i32; c = (pos[i] % 7) as i32;
            } else if !use_pos {
                // Caller passes b1 already mirrored or not: engine mirrors away to (7-r, 6-c)
                r = 7 - r; c = 6 - c;
            }
            if r < 0 || r >= ROWS || c < 0 || c >= COLS { continue; }
            let star_mult = match *star { 1 => 0.58, 2 => 1.0, 3 => 1.78, _ => 2.6 };
            let p = self.profiles[*cid];
            let mut dps = p.dps_8s * star_mult;
            let mut hpe = p.hp_eff * match *star { 1 => 0.55, 2 => 1.0, 3 => 1.8, _ => 3.2 };
            let mut imask = 0u32;
            for &it in its {
                if let Some(idata) = data.item_list.get(it) {
                    let k = idata.key.as_str();
                    for ef in &idata.effects {
                        if ef.cls.contains("TargetedBuff") || ef.cls.contains("Aura") { continue; }
                        for m in &ef.mods {
                            let v = m.val.as_f64().unwrap_or(0.0) as f32;
                            match m.attr.as_str() {
                                "AttackDamage" => { imask |= 1; hpe += 0.0; }
                                "AbilityPower" => imask |= 2,
                                "AttackSpeed" => imask |= 4,
                                "HealthMax" => hpe += v * match *star { 1 => 0.55, 2 => 1.0, _ => 1.8 },
                                "Armor" | "MagicResist" => hpe += v * 14.0,
                                _ => {}
                            }
                        }
                    }
                    if k == "DA_GuinsoosRageblade" { dps *= 1.35; }
                    if k == "DA_SpearOfShojin" || k == "DA_BlueBuff" { dps *= 1.22; }
                    if k == "DA_InfinityEdge" || k == "DA_JeweledGauntlet" { dps *= 1.25; }
                    if k == "DA_LastWhisper" || k == "DA_VoidStaff" { dps *= 1.22; }
                    if k == "DA_GiantSlayer" || k == "DA_Deathblade" || k == "DA_RabadonsDeathcap" { dps *= 1.18; }
                    if k == "DA_StrikersFlail" || k == "DA_KrakensFury" { dps *= 1.15; }
                }
            }
            // Apply star scaling to spell DPS too (star_mult applied above)
            let _ = &item_ids;
            up.push(((r * COLS + c) as usize, dps, hpe, p, imask));
            item_flags.push(imask);
        }
        let m = up.len();
        if m == 0 { return TeamPower { offense: 0.0, effective_hp: 0.0 }; }

        // Trait synergies (rough count from champ traits)
        let mut t_cnt = std::collections::HashMap::new();
        for (i, u) in b.units.iter().enumerate().take(m) {
            for tn in &data.champs[u.0].traits {
                let tshort = tn.as_str();
                *t_cnt.entry(tshort).or_insert(0) += 1;
            }
        }
        let mut trait_hp_pct = 0.0f32; let mut trait_ad_ap = 0.0f32; let mut trait_as = 0.0f32;
        let cnt_of = |k: &str| -> i32 { *t_cnt.get(k).unwrap_or(&0) as i32 };
        if cnt_of("DA_Mosher19") >= 4 { trait_as += 0.30; } else if cnt_of("DA_Mosher19") >= 2 { trait_as += 0.15; }
        if cnt_of("DA_Arcanist19") >= 4 { trait_ad_ap += 0.55; } else if cnt_of("DA_Arcanist19") >= 2 { trait_ad_ap += 0.20; }
        if cnt_of("DA_Bodyguard19") >= 4 { trait_hp_pct += 0.18; } else if cnt_of("DA_Bodyguard19") >= 2 { trait_hp_pct += 0.08; }
        if cnt_of("DA_Juggernaut19") >= 4 { trait_hp_pct += 0.20; } else if cnt_of("DA_Juggernaut19") >= 2 { trait_hp_pct += 0.10; }
        if cnt_of("DA_Frontman19") >= 2 { trait_hp_pct += 0.10; }
        if cnt_of("DA_KDA19") >= 5 { trait_ad_ap += 0.18; } else if cnt_of("DA_KDA19") >= 3 { trait_ad_ap += 0.10; }
        if cnt_of("DA_Pentakill19") >= 5 { trait_ad_ap += 0.35; } else if cnt_of("DA_Pentakill19") >= 3 { trait_ad_ap += 0.15; }

        let mut offense = 0.0f32;
        let mut effective_hp = 0.0f32;
        // Positional geometry analysis:
        // 1) Threat distance to each carry from nearest enemy frontline/melee; 2) Frontline coverage of lanes to carries;
        // 3) Protective shield/heal adjacency from supports to carries; 4) Clumping penalty vs enemy AoE mages.
        // For away board (b1), caller passes raw user coords which we mirrored in cell; use same world logic.
        for i in 0..m {
            let (ci, mut dps, mut hp, pr, _) = up[i];
            dps *= 1.0 + trait_as * 0.5 + trait_ad_ap * 0.65;
            hp *= 1.0 + trait_hp_pct;
            let (ri, ci_col) = ((ci as i32) / COLS, (ci as i32) % COLS);

            if use_pos {
                // Enemy threats: positions from the opposing side not in up? We only have self in team_power; compute cross-team terms in outer function!
            }
            let mut pos_bonus = 0.0f32;
            // Depth row comfort: ranged carries prefer back rows, tanks prefer front rows
            if pr.range >= 3.0 && !pr.is_assassin {
                let back_comfort = if ri <= 1 { 1.12 } else if ri == 2 { 1.02 } else { 0.88 };
                pos_bonus += (back_comfort - 1.0) * dps * 2.2;
                // Penalty if isolated with no ally within 2 hexes
                let mut near_allies = 0u32;
                for j in 0..m { if j != i && hexdist_rc(ri, ci_col, (up[j].0 as i32)/COLS, (up[j].0 as i32)%COLS) <= 2 { near_allies += 1; } }
                if near_allies == 0 { pos_bonus -= dps * 0.22; }
            } else if pr.is_tank || pr.range <= 1.5 {
                // Tanks: center-front placement (row 2-3) intercepts more
                let cover = if ri == 3 || ri == 2 { 1.0 } else { 0.80 };
                hp *= cover;
                // Front-row density synergy (avoid 1 tank alone)
                let mut tank_neigh = 0u32;
                for j in 0..m { if j != i && hexdist_rc(ri, ci_col, (up[j].0 as i32)/COLS, (up[j].0 as i32)%COLS) <= 1 { tank_neigh += 1; } }
                hp *= 1.0 + (tank_neigh.min(3) as f32) * 0.03;
            }
            // Support adjacency: if support, buff nearby allies
            if pr.is_support {
                let mut near_c = 0u32;
                for j in 0..m { if j != i && hexdist_rc(ri, ci_col, (up[j].0 as i32)/COLS, (up[j].0 as i32)%COLS) <= 2 { near_c += 1; } }
                pos_bonus += (near_c.min(4) as f32) * 45.0;
            }
            offense += (dps + pos_bonus).max(10.0);
            effective_hp += hp;
        }
        TeamPower { offense, effective_hp }
    }
}

pub struct TeamPower { pub offense: f32, pub effective_hp: f32 }
