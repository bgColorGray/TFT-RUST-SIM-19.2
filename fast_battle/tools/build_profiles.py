#!/usr/bin/env python3
"""Build structured SkillProfile per champion by combining CalcComponent formulas
(exact AD/AP/HP/Armor/MR scaling & star curves, recursive GenericCalc references)
with skill text parameters (target count, radius, duration, stun, attack buffs).
Writes 'skill' field into each champ in fast_data.json.
"""
import json, re, sys, math

PATH = sys.argv[1] if len(sys.argv) > 1 else '/Volumes/Code/jcc-ai/fast_battle/data/fast_data.json'
d = json.load(open(PATH))

# Precompute calc evaluation for arbitrary stat dict at each star level.
# by_star[star-1] is (terms_dict, const) or None (non-attribute-based calc like custom class).
def build_eval(calc_list):
    # index by (attr, occ) -> formula; for duplicate attr names, keep list
    by_attr = {}
    for c in calc_list:
        by_attr.setdefault(c['attr'], []).append(c['by_star'])
    def eval_attr(name, star, stats, depth=0):
        if depth > 8: return 0.0
        entries = by_attr.get(name, [])
        total = 0.0
        s_idx = max(0, min(2, star - 1))
        for by_star in entries:
            row = by_star[s_idx] if s_idx < len(by_star) else None
            if row is None:
                continue
            terms, const = row
            v = const
            for k, w in terms.items():
                if k in stats:
                    v += w * stats[k]
                elif k.endswith('Calc1') or k.endswith('Calc2') or k.endswith('Calc3') or k.startswith('Generic'):
                    v += w * eval_attr(k, star, stats, depth+1)
            total += v
        return total
    return by_attr, eval_attr

def frac_nums(text):
    # find patterns like 120/180/300 or 1.5/2.5/20 or 30/30/60
    out = []
    for m in re.finditer(r'(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)', text):
        try:
            out.append(tuple(float(m.group(i)) for i in (1,2,3)))
        except Exception:
            pass
    return out

# Map damage/heal/shield Calc attribute names by priority for primary damage
DAMAGE_CALCS = ['PhysicalDamageCalc1', 'MagicDamageCalc1', 'PhysicalDamageCalc2', 'MagicDamageCalc2', 'TrueDamageCalc1', 'PhysicalDamageCalc3', 'MagicDamageCalc3']

for sk, c in d['champs'].items():
    ab = c.get('ability_en', '')
    ab_clean = ab.replace('%i:scaleAD%', '%AD%').replace('%i:scaleAP%', '%AP%').replace('%i:scaleHealth%', '%HP%').replace('%i:scaleAS%', '%AS%').replace('%i:scaleArmor%', '%Armor%').replace('%i:scaleMR%', '%MR%')
    main_text = ab_clean.split('?')[0]  # strip Heartsteel/EDM bonus box if separated by '?'
    fracs = frac_nums(main_text)
    by_attr, eval_attr = build_eval(c['calcs'])

    # Gather values from CalcComponent for star1,2,3 in an eval-friendly serialized format:
    # Instead of precomputing for fixed stats, export `calc_slots` evaluated at a reference unit and scale factors.
    # Better: export the raw compact formula list (attr, [(terms, const) x3]) so Rust can evaluate with runtime stats!
    compact_formulas = []
    for cc in c['calcs']:
        compact_formulas.append([cc['attr'], cc['by_star']])

    # Identify damage type from first significant damage calc or text
    dmg_type = 'magic'
    has_phys_calc = 'PhysicalDamageCalc1' in by_attr
    has_magic_calc = 'MagicDamageCalc1' in by_attr
    if has_phys_calc and not has_magic_calc: dmg_type = 'phys'
    elif has_magic_calc and not has_phys_calc: dmg_type = 'magic'
    elif has_phys_calc and has_magic_calc:
        # pick whichever text mentions first after "dealing"
        m = re.search(r'deal\w*[^.]*?(physical|magic)', main_text, re.I)
        dmg_type = 'phys' if (m and m.group(1).lower() == 'physical') else 'magic'
    elif '%AD%' in main_text and '%AP%' not in main_text:
        dmg_type = 'phys'

    # Extract shield amount from text fractions followed by Shield (most reliable for base shield since ShieldCalc often only holds AP part)
    shield_fracs = None
    m = re.search(r'(\d+(?:\.\d+)?/\d+(?:\.\d+)?/\d+(?:\.\d+)?)\s*%[^.]{0,25}?Shield', ab_clean, re.I)
    if m:
        try: shield_fracs = tuple(float(x) for x in m.group(1).split('/'))
        except Exception: pass
    if not shield_fracs and shield_fracs is None:
        # try CalcComponent ShieldCalc1 sum at star
        sh = by_attr.get('ShieldCalc1')
        if sh:
            vals = []
            for st in (1,2,3):
                stats_ref = {'AbilityPower': 1.0, 'HealthMax': 100.0}
                vals.append(round(eval_attr('ShieldCalc1', st, stats_ref), 1))
            shield_fracs = tuple(vals)

    # Extract heal from text fractions followed by Health or heal
    heal_fracs = None
    m = re.search(r'(?:Heal|heal|restoring)\s+(?:for\s+)?(\d+(?:\.\d+)?/\d+(?:\.\d+)?/\d+(?:\.\d+)?)\s*%', ab_clean, re.I)
    if m:
        try: heal_fracs = tuple(float(x) for x in m.group(1).split('/'))
        except Exception: pass
    # Check if heal fraction is % max HP or %AP: if %HP% appears right after the fraction -> percent max hp

    # Stun duration
    stun = 0.0
    m = re.search(r'Stunn?(?:ing|ed)?\s+(?:them\s+|targets?\s+)?for\s+(\d+(?:\.\d+)?)', ab_clean, re.I)
    if m: stun = float(m.group(1))
    else:
        m = re.search(r'Stun\s+for\s+(\d+(?:\.\d+)?)', ab_clean, re.I)
        if m: stun = float(m.group(1))

    # Radius / hex counts
    hex_m = re.findall(r'(\d+)\s*[Hh]ex', ab_clean)
    hex_radius = 1
    if hex_m:
        vals = [int(x) for x in hex_m if int(x) <= 6]
        if vals: hex_radius = max(vals)

    # Determine skill archetype
    a = main_text.lower()
    kind = 'target_burst'
    targets = 1
    num_hits = 1
    radius = float(hex_radius)
    aoe_around = 'target'

    if 'mana_max' in c and c['mana_max'] == 0 and 'mana' in str(c.get('role_tags','')).lower():
        pass

    # No-mana passives
    if c['mana_max'] <= 4.1 and ('passive' in a):
        kind = 'passive_only'
        # Olaf: on death revive w/ AS and drain hp; Gnar: every 3rd attack; Jhin: 4th shot; Kennen: periodic zap
        if 'every 3rd attack' in a or 'every 4th attack' in a or 'every 3 attacks' in a or 'every 4' in a:
            kind = 'passive_nth_attack'
        elif 'olaf' in sk.lower():
            kind = 'passive_revive'
        elif 'kennen' in sk.lower():
            kind = 'passive_periodic'
        elif 'jhin' in sk.lower():
            kind = 'jhin'
    elif 'passive:' in a and ('every 3rd attack' in a or 'every 3 attacks' in a or 'every 4th attack' in a):
        # Gnar / Kaisa etc: passive is main mechanic
        kind = 'passive_nth_attack'
    elif 'next ' in a and 'attacks' in a and ('enhanc' in a or 'replaced' in a or 'empower' in a):
        kind = 'buff_attacks'
        m = re.search(r'next\s+(\d+)\s+attacks', a)
        if m: num_hits = int(m.group(1))
        else:
            m = re.search(r'enhancing\s+the\s+next\s+(\d+)\s+attacks', a)
            if m: num_hits = int(m.group(1))
    elif 'missile' in a and ('split between' in a or '10 bullets' in a or 'missiles' in a):
        kind = 'missiles'
        if 'missiles split between' in a:
            m = re.search(r'fire\s+(\d+)/\d+/\d+\s+missiles\s+split\s+between\s+the\s+(\d+)', a)
            if m: num_hits = int(m.group(1)); targets = int(m.group(2))
            else: num_hits = 30; targets = 3
        elif 'bullets' in a:
            m = re.search(r'fire\s+(\d+)\s+bullets', a)
            if m: num_hits = int(m.group(1))
        elif 'fire' in a and 'missiles' in a:
            m = re.search(r'fire\s+\??\s*(\d+)', a)
            num_hits = int(m.group(1)) if m else 12
    elif 'cone' in a or 'line' in a or 'wave' in a or 'beam' in a:
        kind = 'line_aoe'
        if 'line' in a: aoe_around = 'line'
        elif 'cone' in a: aoe_around = 'cone'
    elif 'adjacent' in a or 'nearby enemies' in a or 'within 2 hex' in a or 'around them' in a or '1 hex radius' in a:
        kind = 'self_aoe'
        radius = max(1.0, float(hex_radius))
        aoe_around = 'self'
    elif shield_fracs and not ab.lower().startswith('active') or (shield_fracs and ('slam' in a or 'gain' in a[:25]) and ('damage' in a)):
        # Shield + self AOE or shield + target
        if 'adjacent' in a or 'nearby' in a or 'around' in a or 'cone' in a:
            kind = 'shield_self_aoe'
            aoe_around = 'self'
        elif shield_fracs and c['role'] == 'tank' and 'damage' not in a[:120]:
            kind = 'shield_support'
            aoe_around = 'self'
        else:
            kind = 'shield_target'
    elif '3 nearest' in a or '4 nearest' in a or '2 nearest' in a:
        kind = 'nearest_n'
        m = re.search(r'(\d+)\s+(?:nearest|closest)\s+enemies', a)
        if m: targets = int(m.group(1))

    # Jinx / special pure multi-target missile spell with range>1:
    if sk == 'DA_Jinx19': kind = 'missiles'; num_hits = 12; targets = 6
    if sk == 'DA_Mel19': kind = 'missiles'; num_hits = 30; targets = 3
    if sk == 'DA_Samira19': kind = 'missiles'; num_hits = 10; targets = 1

    # Build a robust per-star damage formula selector:
    # Pick up to two primary damage calc attributes (D1 = primary, D2 = secondary for passives/secondary AoE)
    dmg_attr1 = None
    dmg_attr2 = None
    for cand in (['PhysicalDamageCalc1','MagicDamageCalc1'] if dmg_type == 'phys' else ['MagicDamageCalc1','PhysicalDamageCalc1']):
        if cand in by_attr and (dmg_attr1 is None):
            # skip if tiny passive tick calc vs real burst? For now primary slot 1.
            dmg_attr1 = cand
    # Prefer the calc whose value is largest at star 2 (main nuke usually larger than per-tick aura)
    def approx_val(attr, st):
        stats_ref = {'AttackDamage': 1.0, 'AbilityPower': 1.0, 'HealthMax': 1800.0, 'Armor': 60.0, 'MagicResist': 60.0}
        if dmg_type == 'phys':
            stats_ref['AttackDamage'] = 100.0
        else:
            stats_ref['AbilityPower'] = 100.0
        return eval_attr(attr, st, stats_ref) if attr in by_attr else 0.0

    # Rank candidate damage calcs by star-2 magnitude
    cand_dmg = []
    for cat, want in [('PhysicalDamageCalc1','phys'),('MagicDamageCalc1','magic'),('PhysicalDamageCalc2','phys'),('MagicDamageCalc2','magic'),('PhysicalDamageCalc3','phys'),('MagicDamageCalc3','magic')]:
        if cat in by_attr:
            cand_dmg.append((approx_val(cat, 2), cat, want))
    cand_dmg.sort(reverse=True)
    # Primary damage kind = category of biggest damage calc
    if cand_dmg and cand_dmg[0][0] > 10:
        dmg_type = cand_dmg[0][2]

    c['skill'] = {
        'kind': kind,
        'dmg_type': dmg_type,
        'targets': targets,
        'num_hits': num_hits,
        'radius': radius,
        'aoe_around': aoe_around,
        'stun': stun,
        'shield_fracs': list(shield_fracs) if shield_fracs else [0.0,0.0,0.0],
        'heal_fracs': list(heal_fracs) if heal_fracs else [0.0,0.0,0.0],
        'fracs': fracs[:6],
        'formulas': compact_formulas,
    }

json.dump(d, open(PATH, 'w'), ensure_ascii=False, separators=(',', ':'))
from collections import Counter
print('skill kinds:', Counter(v['skill']['kind'] for v in d['champs'].values()))
for sk in ['DA_Yasuo19','DA_KSante19','DA_Jinx19','DA_Mel19','DA_Jhin19','DA_Vayne19','DA_Braum19','DA_Karthus19']:
    s=d['champs'][sk]['skill']
    print(sk, s['kind'], s['dmg_type'], 'targets', s['targets'], 'hits', s['num_hits'], 'rad', s['radius'], 'stun', s['stun'], 'sh', s['shield_fracs'])
