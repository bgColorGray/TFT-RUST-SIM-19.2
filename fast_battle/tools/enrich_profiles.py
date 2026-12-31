#!/usr/bin/env python3
"""Enrich SkillProfile with precise per-star formula-derived damage components:
  aa_bonus: bonus magic/phys damage on basic attacks (per star)
  aa_bonus_type: 'magic' or 'phys'
  burst_total: total burst damage from active spell (sum of multi-strike components, star 1..3, at AD=1/AP=1/HP ratio)
  burst_ad_w, burst_ap_w, burst_hp_w: weights per unit stat multiplier (ad/ap multipliers, hp in units of max_hp/2000)
  shield_ap_w, shield_hp_w: shield weights per AP multiplier and per 1000 max HP
  heal_ap_w, heal_hp_w: heal weights
  num_hits: multi-strike count where skill fires several projectiles/strikes at target
"""
import json, re, sys

PATH = sys.argv[1] if len(sys.argv) > 1 else '/Volumes/Code/jcc-ai/fast_battle/data/fast_data.json'
d = json.load(open(PATH))

def eval_formulas(formulas, attr, star, stats, depth=0):
    if depth > 5: return 0.0
    s_idx = max(0, min(2, star-1))
    tot = 0.0
    for name, by_star in formulas:
        if name != attr: continue
        row = by_star[s_idx] if s_idx < len(by_star) else None
        if row is None: continue
        terms, const = row
        v = const
        for k, w in terms.items():
            if k in stats: v += w * stats[k]
            else: v += w * eval_formulas(formulas, k, star, stats, depth+1)
        tot += v
    return tot

for sk, c in d['champs'].items():
    s = c['skill']
    ab = c['ability_en'].replace('%i:scaleAD%', '%AD%').replace('%i:scaleAP%', '%AP%').replace('%i:scaleHealth%', '%HP%').replace('%i:scaleArmor%', '%Armor%').replace('%i:scaleMR%', '%MR%')
    main = ab.split('?')[0]
    # Passive bonus on attacks: parse "Passive: Attacks deal X/Y/Z % scaleAP%/AD% bonus magic/physical damage"
    aa_bonus = [0.0, 0.0, 0.0]
    aa_bonus_type = 'magic'
    m = re.search(r'Attacks deal\s+([\d.]+/[\d.]+/[\d.]+)\s*%[^.]{0,20}?(magic|physical)', ab, re.I)
    if m:
        aa_bonus = [float(x) for x in m.group(1).split('/')]
        aa_bonus_type = 'phys' if m.group(2).lower() == 'physical' else 'magic'
        # value is % of AP or AD
        scale_ap = '%AP%' in m.group(0)
        s['aa_bonus_ap'] = aa_bonus if (scale_ap and aa_bonus_type == 'magic') else [0.0,0.0,0.0]
        s['aa_bonus_ad'] = aa_bonus if (not scale_ap or aa_bonus_type == 'phys') else [0.0,0.0,0.0]
        if 'bonus' not in m.group(0).lower():
            # replaces part of AA or adds? e.g. Jhin, Gnar handled separately
            pass
    else:
        s['aa_bonus_ap'] = [0.0, 0.0, 0.0]
        s['aa_bonus_ad'] = [0.0, 0.0, 0.0]

    # Compute burst components per star directly from CalcComponent formulas (using runtime stat weights):
    # Evaluate with unit basis vectors to separate AD weight, AP weight, HP weight, Armor/MR weight
    # i.e., coefficient relative to AttackDamage=1, AbilityPower=1, HealthMax=2000 (we'll use HP weight per unit HP), Armor=100, MR=100.
    dmg_attr_primary = []
    for attr in ('PhysicalDamageCalc1', 'MagicDamageCalc1', 'PhysicalDamageCalc2', 'MagicDamageCalc2'):
        if any(f[0] == attr for f in s['formulas']):
            dmg_attr_primary.append(attr)

    # Compute raw formula linear weights (w_ad, w_ap, w_hp_per_1000, w_armor_per_100, w_mr_per_100, const) for each candidate attr:
    def formula_weights(attr, st):
        # evaluate formula F(x) linearly: evaluate at basis values
        v0 = eval_formulas(s['formulas'], attr, st, {'AttackDamage':0,'AbilityPower':0,'HealthMax':0,'Armor':0,'MagicResist':0})
        w_ad = eval_formulas(s['formulas'], attr, st, {'AttackDamage':1,'AbilityPower':0,'HealthMax':0,'Armor':0,'MagicResist':0}) - v0
        w_ap = eval_formulas(s['formulas'], attr, st, {'AttackDamage':0,'AbilityPower':1,'HealthMax':0,'Armor':0,'MagicResist':0}) - v0
        w_hp = eval_formulas(s['formulas'], attr, st, {'AttackDamage':0,'AbilityPower':0,'HealthMax':1,'Armor':0,'MagicResist':0}) - v0
        w_arm = eval_formulas(s['formulas'], attr, st, {'AttackDamage':0,'AbilityPower':0,'HealthMax':0,'Armor':1,'MagicResist':0}) - v0
        w_mr = eval_formulas(s['formulas'], attr, st, {'AttackDamage':0,'AbilityPower':0,'HealthMax':0,'Armor':0,'MagicResist':1}) - v0
        return [round(w_ad, 5), round(w_ap, 5), round(w_hp, 6), round(w_arm, 5), round(w_mr, 5), round(v0, 3)]

    s['w_dmg1'] = [formula_weights('PhysicalDamageCalc1' if s['dmg_type']=='phys' else 'MagicDamageCalc1', st) for st in (1,2,3)]
    # Alternative type weights so AD/AP hybrid champs don't lose the second scaling type
    s['w_phys1'] = [formula_weights('PhysicalDamageCalc1', st) for st in (1,2,3)]
    s['w_magic1'] = [formula_weights('MagicDamageCalc1', st) for st in (1,2,3)]
    s['w_dmg2'] = [formula_weights('PhysicalDamageCalc2' if s['dmg_type']=='phys' else 'MagicDamageCalc2', st) for st in (1,2,3)]

    # Shield weights from ShieldCalc1 (linear in AP and HP):
    s['w_shield'] = [formula_weights('ShieldCalc1', st) for st in (1,2,3)]

    # Multi-strike and AoE tuning for specific well-known archetypes:
    # Yone: 10 strikes of (42/63) AD + big slash 200/300 -> count 10, per-strike weight from d2
    s['strikes'] = 1
    if 'rapidly strike' in main.lower() and 'times' in main.lower():
        m = re.search(r'times?[, ]', main.lower())
        mm = re.search(r'(\d+)/\d+/\d+\s+times', main)
        s['strikes'] = int(mm.group(1)) if mm else 10

    # Kayle special: active buffs attacks with swords for 4s and then burst
    if sk == 'DA_Kayle19':
        s['kind'] = 'buff_attacks'
        s['num_hits'] = 8
    if sk == 'DA_Ahri19':
        s['kind'] = 'missiles'
        s['num_hits'] = 8
        s['targets'] = 1
        # fox-fires each hit 27/40; use weights with w_dmg1? Compute explicit per-missile weights from CT table via fracs
    if sk == 'DA_Jinx19':
        # Jinx fires ~12 missiles split among enemies near target, each dealing 49/74% AD + 49% AP
        s['kind'] = 'missiles'
        s['num_hits'] = 12
        s['targets'] = 6
    if sk == 'DA_Yone19':
        s['kind'] = 'target_burst'
        s['targets'] = 3
        s['strikes'] = 10
    if sk == 'DA_Smeech19':
        # Smeech every 4 seconds casts big AoE + 4 strikes; treat as non-mana periodic caster
        s['kind'] = 'periodic_caster'
        s['targets'] = 3
    if sk == 'DA_Sona19':
        s['kind'] = 'periodic_caster'
        s['targets'] = 3
    if sk == 'DA_TwistedFate19':
        s['kind'] = 'buff_attacks'
        s['num_hits'] = 5

d_saved = d
json.dump(d, open(PATH, 'w'), ensure_ascii=False, separators=(',', ':'))
print('Enriched SkillProfiles with linear weights. Sample Kayle:', d['champs']['DA_Kayle19']['skill']['aa_bonus_ap'], d['champs']['DA_Kayle19']['skill']['w_dmg1'])
print('Yone weights:', d['champs']['DA_Yone19']['skill']['w_dmg1'], d['champs']['DA_Yone19']['skill']['w_dmg2'])
print('KSante shield weights:', d['champs']['DA_KSante19']['skill']['w_shield'])

# Re-select main damage weights w_dmg1 & secondary w_dmg2 based on star-2 magnitude at reference stats
def score_w(w):
    return abs(w[0])*1.1 + abs(w[1])*1.1 + abs(w[2])*2000.0 + abs(w[3])*50.0 + abs(w[4])*50.0 + abs(w[5])*1.1

for sk, c in d["champs"].items():
    s = c['skill']
    if s['kind'] in ('buff_attacks', 'passive_nth_attack', 'passive_only', 'jhin'):
        # For attack buffs / passives, pick primary *buffed* hit weight carefully:
        # Kayle's Calc1 is sword/burst; we handled Kayle manually. For Vayne, DamageAD is PhysicalDamageCalc1.
        pass
    cands = []
    for typ, arr in [('phys', s.get('w_phys1')), ('magic', s.get('w_magic1'))]:
        for st_i in [0]:
            pass
    # Gather all candidates per star with type label:
    # Instead of just 2 arrays, store w_cand = list of (dtype, weights_per_star)
    phys1 = s['w_phys1']; mag1 = s['w_magic1']
    # find PhysicalDamageCalc2 & MagicDamageCalc2 arrays from formulas directly
    def fw(attr, st):
        # linear weights from formula
        def ev(at, st_, stats, depth=0):
            if depth > 5: return 0.0
            tot = 0.0
            for nm, by_st in s['formulas']:
                if nm != at: continue
                row = by_st[st_-1]
                if row is None: continue
                terms, const = row
                v = const
                for k, wt in terms.items():
                    v += wt * (stats.get(k, 0.0) if k in stats else ev(k, st_, stats, depth+1))
                tot += v
            return tot
        v0 = ev(attr, st, {})
        return [
            round(ev(attr, st, {'AttackDamage':1}) - v0, 5),
            round(ev(attr, st, {'AbilityPower':1}) - v0, 5),
            round(ev(attr, st, {'HealthMax':1}) - v0, 6),
            round(ev(attr, st, {'Armor':1}) - v0, 5),
            round(ev(attr, st, {'MagicResist':1}) - v0, 5),
            round(v0, 3),
        ]
    pools = []
    for nm, typ in [('PhysicalDamageCalc1','phys'),('MagicDamageCalc1','magic'),('PhysicalDamageCalc2','phys'),('MagicDamageCalc2','magic'),('TrueDamageCalc1','true')]:
        ws = [fw(nm, st) for st in (1,2,3)]
        sc = score_w(ws[1])
        if sc > 5.0:
            pools.append((sc, typ, ws))
    # For spells (not passives or buffs), sort by star-2 burst magnitude
    if s['kind'] not in ('passive_nth_attack', 'passive_only', 'passive_revive', 'passive_periodic', 'jhin', 'buff_attacks', 'passive_revive'):
        if pools and s['kind'] not in ('shield_support',):
            # Heuristic: prefer non-huge outliers (like 3-star exaggerated constants don't matter since ratio similar)
            pools.sort(key=lambda x: -x[0])
            # Check if first pool is only ~30% of text's main damage fraction: compare with text main frac
            typ0 = pools[0][1]
            if typ0 == 'phys' and s['dmg_type'] == 'magic' and typ0:
                # keep phys if much stronger
                pass
            s['dmg_type'] = typ0 if typ0 != 'true' else 'magic'
            s['w_dmg1'] = pools[0][2]
            if len(pools) > 1:
                s['w_dmg2'] = pools[1][2]
            else:
                s['w_dmg2'] = [[0.0]*6 for _ in range(3)]

json.dump(d, open(PATH, 'w'), ensure_ascii=False, separators=(',', ':'))
print('Re-selected main damage weights. Sample Aurora w_dmg1:', d['champs']['DA_Aurora19']['skill']['w_dmg1'][0], 'Yasuo:', d['champs']['DA_Yasuo19']['skill']['w_dmg1'][0])
