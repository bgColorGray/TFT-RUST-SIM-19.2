#!/usr/bin/env python3
"""Extract structured combat data for the standalone fast numeric simulator (Route C).
Sources (read-only):
  - TFT-RUST-SIM-19.2/data/image/objects.json.gz, curves.json.gz
  - TFT-RUST-SIM-19.2/data/units_set19.json
  - jcc-meta-data/data/s19/champions.json, items.json, traits.json
Output: fast_battle/data/fast_data.json
"""
import json, gzip, os, re, sys

ROOT = '/Volumes/Code/jcc-ai'
SIM_DATA = f'{ROOT}/third_party/TFT-RUST-SIM-19.2/data'
META_DIR = f'{ROOT}/third_party/jcc-meta-data/data/s19'
OUT = sys.argv[1] if len(sys.argv) > 1 else f'{ROOT}/fast_battle/data/fast_data.json'

objs = json.load(gzip.open(f'{SIM_DATA}/image/objects.json.gz'))['objects']
tables = json.load(gzip.open(f'{SIM_DATA}/image/curves.json.gz'))['tables']
u19 = json.load(open(f'{SIM_DATA}/units_set19.json'))['units']
ch_json = json.load(open(f'{META_DIR}/champions.json'))
items_json = json.load(open(f'{META_DIR}/items.json'))
traits_json = json.load(open(f'{META_DIR}/traits.json'))

# Map CT_* asset path -> rows of [key, val]
curve_short = {}
for path, rows in tables.items():
    short = path.split('/')[-1].split('.')[0]
    curve_short[short] = {rk: rv.get('keys', []) for rk, rv in rows.items() if isinstance(rv, dict) and 'keys' in rv}

# Map lowercase champion name_en to data key (e.g. 'ksante' -> DA_KSante19)
name_to_key = {}
key_to_chjson = {}
for c in ch_json:
    # ch_json key is e.g. DA_19_Ahri or DA_Yasuo19; find matching in u19
    ck = c['key']
    sk = ck if ck in u19 else None
    if not sk:
        cand = ck.replace('DA_19_', 'DA_') + ('19' if not ck.endswith('19') else '')
        if cand in u19: sk = cand
    if not sk:
        for k in u19:
            if k.lower() == ck.lower(): sk = k; break
    if not sk:
        continue
    uinfo = u19[sk]
    if uinfo.get('class') != 'TFTChampionData': continue
    if sk.endswith('_Cougar'): continue
    en = c['name_en']
    key_to_chjson[sk] = c
    name_to_key[en.lower().replace("'", '').replace('·','')] = sk

# Object path prefix for DA_xxx
da_prefix = {}
for k, v in objs.items():
    if '.' in k and v.get('class') == 'TFTChampionData' and k.count('.') == 1 and '@' not in k:
        da = k.split('.')[1]
        da_prefix[da] = k

def get_obj(path):
    return objs.get(path, {}).get('props', {})

def curve_rows_from_ref(cref):
    if not isinstance(cref, dict): return []
    ct = cref.get('CurveTable')
    rn = cref.get('RowName') or 'None'
    if not ct or not rn or rn == 'None': return []
    cpath = ct.get('@o') or ''
    short = cpath.split('/')[-1].split('.')[0]
    return curve_short.get(short, {}).get(rn, [])

def mag_at(mag, level):
    # Evaluate magnitude given fixed attribute multipliers (star), return (coef_per_attr, const_val, attr_name)
    kind = mag.get('MagnitudeCalculationType', 0)
    if kind == 0:
        sf = mag.get('ScalableFloatMagnitude', {})
        v = sf.get('Value', 0.0) or 0.0
        rows = curve_rows_from_ref(sf.get('Curve'))
        # pick level (star) 1..3
        if rows:
            x = min(max(float(level), rows[0][0]), rows[-1][0])
            v *= interp(rows, x)
        return v
    return None

def interp(rows, x):
    if not rows: return 0.0
    if x <= rows[0][0]: return rows[0][1]
    if x >= rows[-1][0]: return rows[-1][1]
    for i in range(len(rows)-1):
        x0, y0 = rows[i]; x1, y1 = rows[i+1]
        if x <= x1:
            return y0 if x1 <= x0 else y0 + (x - x0)/(x1 - x0)*(y1 - y0)
    return rows[-1][1]

def ab_formula(mm, level):
    """Extract AttributeBasedMagnitude as sum of (attr_name, weight) where weight = curve(level)*coef (for calcType 0).
    For non-zero calcType returns None (caller falls back to text parsing)."""
    kind = mm.get('MagnitudeCalculationType', 0)
    terms = {}
    const = 0.0
    if kind == 0:
        v = mag_at(mm, level)
        return {}, v
    if kind == 1:
        ab = mm['AttributeBasedMagnitude']
        calc = ab.get('AttributeCalculationType', 0)
        back = ab['BackingAttribute']['AttributeToCapture'].get('AttributeName', '')
        if not back: return None
        coef = ab['Coefficient']['Value']
        crows = curve_rows_from_ref(ab['Coefficient']['Curve'])
        cval = coef * (interp(crows, float(level)) if crows else 1.0)
        pre = mag_at(ab['PreMultiplyAdditiveValue'], level)
        post = mag_at(ab['PostMultiplyAdditiveValue'], level)
        # scale attribute curve when aCurve present:
        ac = ab.get('AttributeCurve', {})
        arows = curve_rows_from_ref(ac)
        # typical: x = attr (possibly /100? check calc type), cval applied to attr or scaled by curve
        terms[back] = cval
        const += pre + post
        if arows:
            # aCurve transforms x -> curve(x); approximate slope around 50 or base value stored separately
            pass
        return terms, const
    return None

ROLES = {}

champs_out = {}
for sk, cj in key_to_chjson.items():
    dp = da_prefix.get(sk)
    if not dp: continue
    ab_props = get_obj(f'{dp}.AbilityComponent')
    attrs = {}
    for kv in (ab_props.get('AttributeMap', {}).get('Attributes', {}) or {}).get('@map', []):
        attrs[kv[0]['AttributeName']] = kv[1]
    # meta attributes: BasicAttackDamage curve
    aa_rows = []
    for kv in (ab_props.get('AttributeMap', {}).get('MetaAttributes', {}) or {}).get('@map', []):
        an = kv[0]['AttributeName']
        mm = kv[1]
        if an == 'BasicAttackDamage':
            ab = mm.get('AttributeBasedMagnitude', {})
            aa_rows = curve_rows_from_ref(ab.get('Coefficient', {}).get('Curve')) or []
            if not aa_rows and mm.get('MagnitudeCalculationType') == 0:
                aa_rows = [['1', 1]] # fallback
            # if AA damage has additive base value or non-1 backing, capture it
    role_path = get_obj(f'{dp}.RoleDataComponent').get('RoleData', {}).get('@soft', '')
    role_tags = [t.get('TagName','') for t in get_obj(f'{dp}.RoleDataComponent').get('RoleTags', {}).get('GameplayTags', [])]
    role = 'caster'
    if 'Role.Tank' in role_tags: role = 'tank'
    elif 'Role.Specialist' in role_tags or 'Role.Manaless' in role_tags: role = 'specialist'
    elif 'Role.Assassin' in role_tags: role = 'assassin'
    elif 'Role.Brawler' in role_tags: role = 'brawler'
    elif 'Role.Marksman' in role_tags: role = 'marksman'
    elif 'Role.Fighter' in role_tags: role = 'fighter'

    # CalcComponent formulas by star level 1,2,3 (keep first distinct useful formulas per category)
    calcs = []
    for c in get_obj(f'{dp}.CalcComponent').get('Calculations', []):
        an = c['Attribute']['AttributeName']
        mm = c['ModifierMagnitude']
        by_star = []
        for st in (1, 2, 3):
            r = ab_formula(mm, st)
            if r is None:
                by_star.append(None)
            else:
                by_star.append([r[0], r[1]])
        calcs.append({'attr': an, 'op': c.get('ModifierOp', 3), 'by_star': by_star, 'mm_kind': mm.get('MagnitudeCalculationType', 0)})

    # Traits
    t_entries = get_obj(f'{dp}.TraitDataComponent').get('ContributionEntries', [])
    traits = []
    for e in t_entries:
        tpath = (e.get('TraitData') or {}).get('@o', '')
        tname = tpath.split('/')[-1]
        if tname:
            traits.append(tname)

    champs_out[sk] = {
        'key': sk,
        'name_en': cj['name_en'],
        'name_zh': cj['name_zh'],
        'cost': cj['cost'],
        'hp1': attrs.get('HealthMax', cj['stats']['hp']),
        'armor': attrs.get('Armor', cj['stats']['armor']),
        'mr': attrs.get('MagicResist', cj['stats']['magicResist']),
        'as': attrs.get('AttackSpeed', cj['stats']['attackSpeed']),
        'range': int(attrs.get('AttackRange', cj['stats'].get('range') or 1)),
        'ms': attrs.get('MovementSpeed', 500.0),
        'mana_max': attrs.get('ManaMax', cj['stats'].get('mana') or 0),
        'mana_start': attrs.get('ManaStarting', cj['stats'].get('initialMana') or 0),
        'mana_per_attack': attrs.get('ManaPerAttack', 0.0),
        'crit_chance': attrs.get('CritChance', 0.25),
        'crit_dmg': attrs.get('CritDamage', 1.4),
        'role': role,
        'role_tags': role_tags,
        'aa_rows': aa_rows,
        'traits': traits,
        'calcs': calcs,
        'ability_en': cj.get('ability_en', ''),
        'abilities_list': u19.get(sk, {}).get('abilities', []),
    }

# Items: extract ItemEffectsComponent Effect classes and their static modifiers + GEComponents info
# Index GE class name -> CDO props
ge_by_cls = {}
for k, v in objs.items():
    if k.startswith('Default__') or '/Default__' in k or '.Default__' in k:
        cname = k.split('Default__')[-1]
        if cname.endswith('_C'):
            ge_by_cls[cname] = v.get('props', {})

item_effects = {}
for ik, iv in objs.items():
    if iv.get('class') == 'TFTItemData' or ik.split('.')[-1].startswith('DA_'):
        pass
for k, v in objs.items():
    if k.endswith('.ItemEffectsComponent') and '/Item_Shared/Item/' in k:
        da_name = k.split('.')[-2]  # DA_xxx
        short = da_name
        # also store canonical alias
        effs = []
        for e in v.get('props', {}).get('ItemEffects', []):
            ec = (e.get('Effect') or {}).get('@c')
            if not ec: continue
            gep = ge_by_cls.get(ec, {})
            mods = []
            for m in gep.get('Modifiers', []) or []:
                an = m.get('Attribute', {}).get('AttributeName', '')
                op = m.get('ModifierOp', 0)
                mm = m.get('ModifierMagnitude', {})
                val = mm.get('ScalableFloatMagnitude', {}).get('Value', 0.0)
                crows = curve_rows_from_ref(mm.get('ScalableFloatMagnitude', {}).get('Curve'))
                if crows and val == 1.0 and crows[0][1] != 1.0:
                    val = crows[0][1]
                elif crows:
                    val = val * crows[0][1]
                # attribute based magnitude?
                if mm.get('MagnitudeCalculationType') == 1:
                    ab = mm['AttributeBasedMagnitude']
                    back = ab['BackingAttribute']['AttributeToCapture'].get('AttributeName','')
                    val = ('ab', back, ab['Coefficient']['Value'], curve_rows_from_ref(ab['Coefficient']['Curve']))
                mods.append({'attr': an, 'op': op, 'val': val})
            comps = []
            for cp in gep.get('GEComponents', []) or []:
                ccls = cp.get('@c') or (cp.get('@o','').split('.')[-1])
                props = {}
                if cp.get('@o'):
                    props = objs.get(cp['@o'], {}).get('props', {})
                comps.append({'cls': ccls, 'props_keys': list(props.keys())[:10]})
            effs.append({'cls': ec, 'mods': mods, 'comps': comps})
        if effs:
            item_effects[short] = effs

items_out = {}
for ij in items_json:
    ik = ij['key']
    # canonical sim key: item name might differ slightly in DA_
    effects = item_effects.get(ik)
    if effects is None:
        for k in item_effects:
            if k.lower() == ik.lower(): effects = item_effects[k]; ik = k; break
    items_out[ij['key']] = {
        'key': ik,
        'name_en': ij['name_en'],
        'name_zh': ij['name_zh'],
        'category': ij.get('category'),
        'desc_en': ij.get('description_en') or ij.get('desc_en') or '',
        'effects': effects or [],
    }

traits_out = {}
for tj in traits_json:
    traits_out[tj['key']] = {
        'key': tj['key'],
        'name_en': tj['name_en'],
        'name_zh': tj['name_zh'],
        'breakpoints': tj.get('breakpoints', []),
        'desc_en': tj.get('description_en', ''),
        'desc_zh': tj.get('description_zh', ''),
        'traits_keys': tj.get('traits', []),
    }

# Save also raw curve tables for traits so sim can look up trait scaling by name
out = {
    'champs': champs_out,
    'items': items_out,
    'traits': traits_out,
    'trait_curves': {k.split('/')[-1].split('.')[0]: v for k, v in curve_short.items() if k.startswith('CT_')},
}
os.makedirs(os.path.dirname(OUT), exist_ok=True)
json.dump(out, open(OUT, 'w'), ensure_ascii=False, separators=(',', ':'))
print(f'Wrote {OUT}: {len(champs_out)} champs, {len(items_out)} items, {len(traits_out)} traits, size={os.path.getsize(OUT)}')
missing_aa = [k for k, v in champs_out.items() if not v['aa_rows']]
print('champs missing AA rows:', missing_aa[:20], len(missing_aa))

# Extract trait tiers thresholds and static GE modifiers per tier
trait_ge_static = {}
for k, v in objs.items():
    if '/Trait/' in k and k.endswith('.TiersComponent'):
        tname = k.split('.')[0].split('/')[-1]
        tiers = []
        for tier in v.get('props', {}).get('Tiers', []):
            th = tier.get('Threshold', 0)
            effs = []
            for te in tier.get('TargetEffectsForTier', []) or []:
                ec = (te.get('Effect') or {}).get('@c')
                gep = ge_by_cls.get(ec or '', {})
                mods = []
                for m in gep.get('Modifiers', []) or []:
                    an = m.get('Attribute', {}).get('AttributeName', '')
                    op = m.get('ModifierOp', 0)
                    mm = m.get('ModifierMagnitude', {})
                    sf = mm.get('ScalableFloatMagnitude', {})
                    val = sf.get('Value', 0.0)
                    crows = curve_rows_from_ref(sf.get('Curve'))
                    if crows:
                        # trait level might be tier count or trait count; store curve rows compactly
                        mods.append({'attr': an, 'op': op, 'val': val, 'curve': [[x, y] for x, y in crows[:12]]})
                    else:
                        mods.append({'attr': an, 'op': op, 'val': val})
                if mods:
                    effs.append(mods)
            tiers.append({'th': th, 'mods': effs})
        trait_ge_static[tname] = tiers

# Also map trait path name (from champ 'traits' field) to traits_out and breakpoints
out['trait_ge_static'] = trait_ge_static
# Add unique trait flag & breakpoints into out['traits'] indexed by DA_xxx short too
short_traits = {}
for tk, tv in out['traits'].items():
    short_traits[tk] = tv
    # try matching curve short name
    base = tk[3:] if tk.startswith('DA_') else tk
    for cand in [tk, f'CT_{base}']:
        if cand in out['trait_curves']:
            tv['curve_table'] = cand
out['traits_by_da'] = short_traits
json.dump(out, open(OUT, 'w'), ensure_ascii=False, separators=(',', ':'))
print(f'Updated {OUT}: trait_ge_static={len(trait_ge_static)} size={os.path.getsize(OUT)}')
