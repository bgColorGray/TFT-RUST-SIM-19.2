#!/usr/bin/env python3
"""Build accurate, deterministic skill spec `skill2` for every champion directly from CT_* curve tables + text.
Stores per-star (1,2,3) values for:
  burst_type ('phys'/'magic'/'true'), burst_base: [v1,v2,v3] (flat raw damage at AD=1/AP=1 before stat weights),
  w_ad, w_ap, w_hp, w_arm, w_mr: [v1,v2,v3] linear weights multiplying runtime stat ratios.
  target_mode: 'current' | 'nearest' | 'self_aoe' | 'line' | 'all_in_range' | 'backline' | 'tank' | 'spread'
  n_targets: [n1,n2,n3] number of targets for multi-target bursts
  radius_hex: float, stun_sec: float, stun_targets: float
  shield_w_ap: [..], shield_w_hp: [..], shield_flat: [..] (base shield * AP, HP part flat ratio of max_hp? use direct weights)
  heal_w_ap: [..], heal_w_hp: [..] (heal = w_ap*ap + w_hp*max_hp)
  special: short tag for special mechanics ('xayah_feathers', 'viego_swords', 'janna', 'leesin', 'kayle', 'vayne', 'jinx', 'mel', 'ahri', 'gnar', 'jhin', 'pyke', etc.)
"""
import json, gzip, re, sys

ROOT='/Volumes/Code/jcc-ai'
PATH = sys.argv[1] if len(sys.argv)>1 else f'{ROOT}/fast_battle/data/fast_data.json'
d = json.load(open(PATH))
tables = json.load(gzip.open(f'{ROOT}/third_party/TFT-RUST-SIM-19.2/data/image/curves.json.gz'))['tables']
short_ct = {}
for k, v in tables.items():
    short_ct[k.split('/')[-1].split('.')[0]] = {rk: rv['keys'] for rk, rv in v.items() if isinstance(rv, dict) and 'keys' in rv}

# Build CT table lookup per champion from AbilityComponent MetaAttributes or ChampCurveTable
import gzip as _gz
objs = json.load(_gz.open(f'{ROOT}/third_party/TFT-RUST-SIM-19.2/data/image/objects.json.gz'))['objects']
champ_ct = {}
for sk, c in d['champs'].items():
    # find ChampionSpellDataComponent AbilityCurveTable or CalcComponent curve refs
    for k, o in objs.items():
        if k.endswith(f'{sk}.ChampionSpellDataComponent'):
            ct = o.get('props',{}).get('AbilityCurveTable',{}).get('@soft') or o.get('props',{}).get('AbilityCurveTable',{}).get('@o') or ''
            if ct:
                champ_ct[sk] = ct.split('/')[-1].split('.')[0]
            break
    if sk not in champ_ct:
        # fallback from calcs' curve names in skill.formulas
        for nm, by_st in c['skill']['formulas']:
            pass
        # guess CT_{name}19 or CT_19_{name}
        cand = [kk for kk in short_ct if kk.lower() in (f'CT_{sk[3:].lower()}', f'CT_{sk[3:-2].lower()}19') or sk[3:].lower() in kk.lower() and kk.startswith('CT_') and 'Unlock' not in kk and 'Trait' not in kk]
        if cand: champ_ct[sk] = sorted(cand, key=len)[0]

def ct_rows(sk, row_name):
    ct = champ_ct.get(sk)
    if ct and row_name in short_ct.get(ct, {}):
        return short_ct[ct][row_name]
    # Search any CT whose key matches row_name for this hero
    base = sk[3:]
    base_no19 = base[:-2] if base.endswith('19') else base
    for cand_ct in [f'CT_{base}', f'CT_{base_no19}19', f'CT_19_{base_no19}', f'CT_{base_no19}']:
        if cand_ct in short_ct and row_name in short_ct[cand_ct]:
            return short_ct[cand_ct][row_name]
    # global fuzzy search by exact row name in tables starting with CT_{base_no19}
    for k, v in short_ct.items():
        if base_no19.lower() in k.lower() and k.startswith('CT_') and row_name in v:
            return v[row_name]
    return []

def eval_ct(sk, row_name, star):
    r = ct_rows(sk, row_name)
    if not r: return None
    x = float(star)
    if x <= r[0][0]: return float(r[0][1])
    if x >= r[-1][0]: return float(r[-1][1])
    for i in range(len(r)-1):
        if x <= r[i+1][0]:
            x0,y0=r[i]; x1,y1=r[i+1]
            return float(y0 + (x-x0)/(x1-x0)*(y1-y0))
    return float(r[-1][1])

def frac3(s):
    return [float(x) for x in s.split('/')]

# Parse text for main damage ratios: e.g. "180/270/1400 %i:scaleAD%" -> (ad% * AD, ap% * AP)
def parse_dmg_from_text(c):
    ab = c['ability_en']
    main = ab.split('?')[0]
    # Find all "X/Y/Z %i:scaleAD% %i:scaleAP% [physical/magic] damage" phrases
    pat = re.compile(r'(\d+(?:\.\d+)?/\d+(?:\.\d+)?/\d+(?:\.\d+)?)\s*%i:scale(AD|AP)%(?:\s*%i:scale(AD|AP)%)?(?:[^.]{0,25}?)(physical|magic|true)?\s*damage', re.I)
    hits = []
    for m in pat.finditer(main):
        vals = frac3(m.group(1))
        t1 = m.group(2).upper() # AD or AP (first scale token)
        t2 = m.group(3).upper() if m.group(3) else ''
        dtype_m = m.group(4).lower() if m.group(4) else ''
        # Note: '%i:scaleAD%' means ratio is of AD (or of AP when both AD & AP written? In TFT text X% scaleAD% Y% scaleAP% or X% scaleAD% scaleAP% means X% AD + X% AP when one number!).
        hits.append((vals, t1, t2, dtype_m, m.start()))
    return main, hits

for sk, c in d['champs'].items():
    s_old = c['skill']
    main, hits = parse_dmg_from_text(c)
    ab_l = main.lower()

    # Defaults from CalcComponent fallback
    w1_old = s_old['w_dmg1'][1]
    dmg_type = s_old['dmg_type']
    w_ad = [0.0,0.0,0.0]; w_ap = [0.0,0.0,0.0]; w_hp = [0.0,0.0,0.0]; w_arm = [0.0,0.0,0.0]; w_mr = [0.0,0.0,0.0]; base = [0.0,0.0,0.0]
    w_ad2 = [0.0,0.0,0.0]; w_ap2 = [0.0,0.0,0.0]; w_hp2 = [0.0,0.0,0.0]; base2 = [0.0,0.0,0.0]; dmg_type2 = dmg_type

    target_mode = 'current'
    n_targets = [1.0, 1.0, 1.0]
    radius_hex = 1.0
    stun = s_old['stun']
    special = ''

    # Use text ratios when clean single-hit numbers exist and match expected scale (usually more reliable for total burst than raw Calc slot):
    # Take largest ratio pair found in Active part (or main text if no Passive header)
    active_part = main
    if '\n\nActive:' in main or 'Active:' in main:
        idx_a = main.find('Active:')
        active_part = main[idx_a:]
        main_hits = parse_dmg_from_text({'ability_en': active_part})[1]
        if main_hits: hits = main_hits

    if hits:
        # choose max magnitude star2 hit as primary burst
        best = max(hits, key=lambda h: h[0][1])
        vals, t1, t2, dt, _ = best
        dtype_map = {'phys':'phys','magic':'magic','true':'true'}
        dmg_type = dtype_map.get(dt, 'phys' if t1=='AD' else 'magic')
        # When text writes "X% scaleAD% Y% scaleAP%", first number X is AD%, second Y is AP%!
        if t1 == 'AD' and t2 == 'AP':
            w_ad = vals[:]
            w_ap = [v for v in vals]  # same number scales AP too? Actually TFT format "X% scaleAD% Y% scaleAP%" where two numbers in vals is single group!
            # If vals are "180/270/1400" with both AD and AP tags, it usually means vals apply to BOTH AD% and AP% (hybrid scaling X% AD + X% AP)!
            # In TFT S19 text "145/225/360 %i:scaleAD% %i:scaleAP%" means 145% AD + 145% AP (adds both).
            w_ap = vals[:]
        elif t1 == 'AD':
            w_ad = vals[:]
        else:
            w_ap = vals[:]
        # If second separate hit exists (e.g. Katarina AOE 120 + single 240), handle via w_ap2
        if len(hits) >= 2:
            sec = [h for h in hits if h is not best][-1]
            vals2, tt1, tt2, dt2, _ = sec
            if vals2 != vals:
                if tt1 == 'AD': w_ad2 = vals2[:]
                else: w_ap2 = vals2[:]
                dmg_type2 = 'phys' if (dt2 == 'physical' or (not dt2 and tt1=='AD')) else 'magic'

    # Augment with Calc weights when text missing or tiny:
    if not hits and any(abs(x) > 0.01 for x in w1_old[:4]):
        ww = s_old['w_dmg1'][0] # shape [6] at st1 -> build per star below
        w_ad = [s_old['w_dmg1'][i][0] for i in range(3)]
        w_ap = [s_old['w_dmg1'][i][1] for i in range(3)]
        w_hp = [s_old['w_dmg1'][i][2] for i in range(3)]
        w_arm = [s_old['w_dmg1'][i][3] for i in range(3)]
        w_mr = [s_old['w_dmg1'][i][4] for i in range(3)]
        base = [s_old['w_dmg1'][i][5] for i in range(3)]

    # Shield / heal weights from CalcComponent w_shield (has HP & AP linear weights, exact!)
    sh_ap = [s_old['w_shield'][i][1] for i in range(3)] if s_old.get('w_shield') else [0,0,0]
    sh_hp = [s_old['w_shield'][i][2] for i in range(3)] if s_old.get('w_shield') else [0,0,0]
    sh_b = [s_old['w_shield'][i][5] for i in range(3)] if s_old.get('w_shield') else [0,0,0]
    # Add flat base shield from shield_fracs when CalcComponent lacked flat part:
    shf = s_old.get('shield_fracs', [0,0,0])
    for i in range(3):
        if sh_ap[i] == 0 and sh_hp[i] == 0 and shf[i] > 0:
            sh_ap[i] = shf[i]

    # Heal weights: parse "Heal X/Y/Z % scaleAP% % scaleHealth%" or "healing X/Y/Z"
    heal_ap = [0.0,0.0,0.0]; heal_hp = [0.0,0.0,0.0]
    mh = re.search(r'(?:Heal|heal|restoring)\s+(?:for\s+)?(\d+(?:\.\d+)?/\d+(?:\.\d+)?/\d+(?:\.\d+)?)\s*%i:scale(\w+)%\s*(?:%i:scale(\w+)%)?', main, re.I)
    if mh:
        vals_h = frac3(mh.group(1))
        # check if %HP% present right after
        seg = main[mh.end(1):mh.end(1)+45]
        if 'scaleHealth' in seg:
            heal_hp = [v/100.0 for v in vals_h]
            if mh.group(2).upper() == 'AP' and mh.group(3):
                heal_ap = [v for v in vals_h]
        elif mh.group(2).upper() == 'HP' or 'Health' in mh.group(2):
            heal_hp = [v/100.0 for v in vals_h]
        else:
            heal_ap = vals_h[:]
    else:
        # fallback from HealthCalc1 if shield_fracs was 0 (pure heal champs like Lillia/Illaoi)
        if c['role'] != 'tank' or 'heal' in ab_l:
            pass

    # Target modes & specials
    tm = target_mode
    # Determine n_targets & radius & special per champion archetype
    if '3 nearest' in ab_l or '3 closest' in ab_l: tm = 'nearest'; n_targets = [3.0]*3
    elif '4 nearest' in ab_l: tm = 'nearest'; n_targets = [4.0]*3
    elif '2 nearest' in ab_l: tm = 'nearest'; n_targets = [2.0]*3
    elif 'up to 3 nearby' in ab_l: tm = 'nearest'; n_targets = [3.0]*3
    elif 'up to 3 enemies' in ab_l or 'up to 2 nearby' in ab_l: tm = 'nearest'; n_targets = [3.0]*3
    elif 'adjacent enemies' in ab_l or 'around them' in ab_l or 'within 1 hex' in ab_l or 'nearby enemies' in ab_l:
        tm = 'self_aoe'; radius_hex = 1.0 if 'within 1 hex' in ab_l or 'adjacent' in ab_l else 2.0
        if 'adjacent' in ab_l: radius_hex = 1.0
    if '2 hex' in ab_l and ('enemies' in ab_l or 'aoe' in ab_l or 'circle' in ab_l):
        radius_hex = 2.0
        if 'around' in ab_l or 'nearby' in ab_l or 'adjacent' in ab_l: tm = 'self_aoe'
    if 'line' in ab_l or 'cone' in ab_l:
        if 'line' in ab_l: tm = 'line'; radius_hex = 1.0
        elif 'cone' in ab_l: tm = 'self_aoe'; radius_hex = 2.0
    if stun == 0.0:
        ms = re.search(r'(?:Stunn\w*|Stun)\s+(?:them\s+|for\s+|enemies\s+for\s+)?(\d+(?:\.\d+)?)', main, re.I)
        if ms: stun = float(ms.group(1))

    # Per-champion special mechanics & multipliers from CT rows:
    if sk == 'DA_Xayah19':
        special = 'xayah'
        n_feathers = [eval_ct(sk, 'NumFeathers', s) or 30 for s in (1,2,3)]
        n_targets = n_feathers
        target_mode = 'current'  # feathers all hit current target (in game hit target + retraction; main target takes most)
        # Each feather deals FeatherDamage AD (23/35) + 3/5% AP
        w_ad = [eval_ct(sk, 'FeatherDamage', s) or v for s, v in zip((1,2,3), w_ad)]
        w_ap = [eval_ct(sk, 'FeatherDamageAP', s) or 0 for s in (1,2,3)]
        w_hp = [0.0]*3; w_arm = [0.0]*3; w_mr = [0.0]*3; base = [0.0]*3
        # Retraction after feathers: approx 1.5x extra damage per feather? Model target_mode current with num_hits=min(feathers,12) + backburst
        target_mode = 'multi_strikes'

    elif sk == 'DA_Viego19':
        special = 'viego'
        ns = [eval_ct(sk, 'NumBaseSwords', s) or 10 for s in (1,2,3)]
        n_targets = ns
        target_mode = 'self_aoe'
        radius_hex = 2.0
        w_ad = [eval_ct(sk, 'DamagePerSwordAD', s) or 40 for s in (1,2,3)]
        w_ap = [eval_ct(sk, 'DamagePerSwordAP', s) or 5 for s in (1,2,3)]
        w_hp = [0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3
        # 10 swords over small area -> effective hit rate on 2-hex circle ~ 45% of raw sword sum on enemies present
        # handle in multi_strikes/spread: distribute ns swords among enemies within radius, each dealing w_ad*ad + w_ap*ap
        target_mode = 'sword_rain'

    elif sk == 'DA_Janna19':
        special = 'janna'
        target_mode = 'nearest'
        n_targets = [3.0]*3
        w_ap = [eval_ct(sk, 'MissileDamageAP', s) or 250 for s in (1,2,3)]
        w_ad = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Wukong19':
        # 6 clones each dealing 30/45/2500% AD = 180/270 AD total, plus resist steal & heal
        target_mode = 'self_aoe'; radius_hex = 2.0
        nc = [eval_ct(sk, 'NumClones', s) or 6 for s in (1,2,3)]
        w_ad = [nc[i] * (eval_ct(sk, 'DamageAD', i+1) or 45) * 0.55 for i in range(3)]  # ~55% hit efficiency in 2-hex circle
        w_ap = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3
        heal_ap = [500.0, 644.0, 1200.0]  # from text/curve HealAP ~644.4 at st2
        heal_hp = [0.30*0.6]*3  # partial initial HP heal approx

    elif sk == 'DA_LeeSin19':
        # 2-part combo per cast (+1 per subsequent cast): first Slam deals 190/300% AD, spin 1.35x etc.
        target_mode = 'current'
        w_ad = [320.0 * 2.2, 500.0 * 2.2, 900.0 * 4.0]  # use exact SlamDamageAD:
        w_ad = [(eval_ct(sk, 'SlamDamageAD', s) or 320) * 2.4 for s in (1,2,3)]
        w_ap = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3
        stun = 1.0

    elif sk == 'DA_Pyke19':
        # Execute below 10/10/93% max HP; active deals 320/515 AD to target, 30% to others
        special = 'execute'
        target_mode = 'current'
        # Use text 320/515/4000 AD
        w_ad = [320.0, 515.0, 4000.0]; w_ap = [0.0]*3
        w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Ahri19':
        special = 'ahri'
        target_mode = 'multi_strikes'
        n_targets = [8.0, 10.0, 14.0]  # fox-fires growing
        w_ad = [0.0]*3
        w_ap = [eval_ct(sk, 'APDamage', s) or 40 for s in (1,2,3)]
        w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Jinx19':
        special = 'jinx'
        target_mode = 'multi_strikes'
        n_targets = [14.0, 16.0, 24.0]  # missile count scales with AS
        # CT_Jinx19 DamagePerMissileAD / AP:
        w_ad = [eval_ct(sk, 'DamagePerMissileAD', s) or 68 for s in (1,2,3)]
        w_ap = [eval_ct(sk, 'DamagePerMissileAP', s) or 15 for s in (1,2,3)]
        w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Mel19':
        special = 'mel'
        target_mode = 'multi_strikes'
        n_targets = [30.0, 30.0, 60.0]
        w_ap = [eval_ct(sk, 'APDamage', s) or 29 for s in (1,2,3)]
        w_ad = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Yone19':
        special = 'yone'
        # Passive: attacks deal +82% AD bonus physical (they REPLACE attacks? Text: "Passive: ... Attacks deal 55/82/123% AD physical damage" -> replaces AA? In game his auto-attacks are spell strikes of 55/82/123% AD, slightly weaker than normal AA 87% AD)
        # Active: 10 strikes of PhysicalDamageCalc1 (63/42) per target on target + up to 2 nearby + slash w2
        target_mode = 'current'
        w_ad = [63.0*10.0 + 200.0, 63.0*10.0 + 300.0, 87.0*10.0 + 1500.0]
        w_ad = [820.0, 930.0, 2370.0]
        w_ap = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3
        n_targets = [2.0]*3

    elif sk == 'DA_Yasuo19':
        special = 'yasuo'
        target_mode = 'line'; radius_hex = 1.0
        # Normal cast SlashDamageAD = 180/270/1400 AD; every 3rd cast big ult (400/600/2500 AD + 180/270/2000 AOED)
        w_ad = [180.0, 270.0, 1400.0]
        w_ap = [0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Katarina19':
        target_mode = 'self_aoe'; radius_hex = 1.5
        # AOE 120/180 AP + target 240/360 AP -> on average ~1.6x AOE
        w_ap = [360.0, 540.0, 855.0]
        w_ad=[0.0]*3; w_hp=[0.0]*3; w_arm=[0.0]*3; w_mr=[0.0]*3; base=[0.0]*3

    elif sk == 'DA_Vayne19':
        special = 'vayne'
        # Keep buff_attacks logic, fixed in Rust

    # Adjust pure-hybrid weights: when text had "180/270/1400 %AD% %AP%" with single triple, in TFT that actually means 180% AD **only if scaleAP wasn't there** — we handled t1/t2 above; clean up mixed weights when dmg_type is pure:
    if not (special in ('jinx', 'viego', 'yone', 'kayn')) and dmg_type == 'magic' and max(w_ap) > 0:
        # for pure magic spells w_ad should stay 0
        w_ad = [0.0]*3
    if not (special in ('jinx', 'viego', 'yone')) and dmg_type == 'phys' and max(w_ad) > 0:
        w_ap = [0.0]*3

    # Clean shield & stun fields
    c['skill2'] = {
        'kind': s_old['kind'] if s_old['kind'] != 'self_aoe' or tm == 'self_aoe' else s_old['kind'],
        'dmg_type': dmg_type,
        'target_mode': tm if 'target_mode' not in locals() else target_mode,
        'n_targets': n_targets,
        'radius_hex': radius_hex,
        'stun': stun,
        'w_ad': w_ad, 'w_ap': w_ap, 'w_hp': w_hp, 'w_arm': w_arm, 'w_mr': w_mr, 'base': base,
        'w_ad2': w_ad2, 'w_ap2': w_ap2, 'w_hp2': w_hp2, 'base2': base2, 'dmg_type2': dmg_type2,
        'sh_ap': sh_ap, 'sh_hp': sh_hp, 'sh_b': sh_b,
        'heal_ap': heal_ap, 'heal_hp': heal_hp,
        'special': special,
    }
    del target_mode

json.dump(d, open(PATH, 'w'), ensure_ascii=False, separators=(',', ':'))
print('Built skill2 for', len(d['champs']), 'champs')
for k in ['DA_Xayah19','DA_Viego19','DA_Janna19','DA_Katarina19','DA_Yasuo19','DA_Jinx19','DA_Mel19','DA_Braum19','DA_KSante19']:
    s=d['champs'][k]['skill2']
    print(k, s['target_mode'], s['dmg_type'], 'n=',s['n_targets'][:2], 'w_ad=',[round(x,1) for x in s['w_ad']], 'w_ap=',[round(x,1) for x in s['w_ap']], 'sh_ap=',[round(x,1) for x in s['sh_ap']], 'sp=',s['special'])
