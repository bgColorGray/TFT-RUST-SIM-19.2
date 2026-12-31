#!/usr/bin/env python3
"""Generate evaluation test sets (>=600 diverse jobs) using OP.GG meta comps, specs, and realistic placements.
Run on Mac (no simulation). Output: /Volumes/Code/jcc-ai/fast_battle/eval/jobs_*.jsonl
"""
import json, random, sys, os

ROOT = '/Volumes/Code/jcc-ai'
META = f'{ROOT}/third_party/jcc-meta-data/data/s19'
SIM_DATA = f'{ROOT}/third_party/TFT-RUST-SIM-19.2/data'

u19 = json.load(open(f'{SIM_DATA}/units_set19.json'))['units']
real_lc = {k.lower(): k for k, v in u19.items() if v.get('class') == 'TFTChampionData' and not k.endswith('Override') and k != 'DA_Nidalee19_Cougar'}
fix = {'DA_19_Ahri': 'DA_Ahri19', 'DA_Seraphine19_Indie': 'DA_SeraphineIndie19'}
fd = json.load(open(f'{ROOT}/fast_battle/data/fast_data.json'))
items_ok = set(fd['items'].keys())
items_lc = {k.lower(): k for k in items_ok}

def canon_unit(key):
    key = fix.get(key, key)
    sim = key if key in u19 else real_lc.get(key.lower())
    return sim

def canon_item(it):
    if it in items_ok: return it
    return items_lc.get(it.lower())

comps = json.load(open(f'{META}/comps.json' if os.path.exists(f'{META}/comps.json') else f'{META}/stats/comps.json'))

PREF_TANK = [(3,3),(3,2),(3,4),(3,1),(3,5),(3,0),(3,6),(2,3),(2,2),(2,4)]
PREF_CARRY_R = [(0,5),(0,1),(0,4),(0,2),(0,0),(0,6),(1,5),(1,1)]
PREF_CARRY_M = [(2,2),(2,4),(3,2),(3,4),(1,2),(1,4),(0,2),(0,4)]
PREF_MELEE = [(2,2),(2,4),(2,3),(2,1),(2,5),(3,0),(3,6),(1,3),(1,2)]
PREF_RANGE = [(0,2),(0,4),(1,2),(1,4),(1,3),(0,3),(0,1),(0,5)]
FALLBACK = [(r,c) for r in [3,2,1,0] for c in range(7)]

def build_comp(c, rng):
    level = c.get('final_level') or 8
    units_list = c['units']
    order = sorted(units_list, key=lambda u: ({'tank':0,'carry':1}.get(u.get('role'),2), u.get('priority') or 99))
    used = set()
    out = []
    for u in order:
        sn = canon_unit(u['key'])
        if not sn or sn not in fd['champs']:
            continue
        items = []
        for it in (u.get('items') or [])[:3]:
            ci = canon_item(it)
            if ci: items.append(ci)
        is_ranged = bool(u19[sn].get('projectile'))
        role = u.get('role')
        if role == 'tank': prefs = PREF_TANK
        elif role == 'carry': prefs = PREF_CARRY_R if is_ranged else PREF_CARRY_M
        else: prefs = PREF_RANGE if is_ranged else PREF_MELEE
        prefs = prefs + FALLBACK
        cell = next(p for p in prefs if p not in used)
        used.add(cell)
        star = u.get('star', 2)
        out.append([sn, star, cell[0], cell[1], items])
    rng.shuffle(out)  # shuffle unit order so carry_idx is not position-dependent (we track carries separately below)
    return level, out

comps_sorted = sorted(comps, key=lambda c: -len(c.get('units', [])))
rng = random.Random(20261231)

jobs_pairs = []
# 1) 600 meta comp vs comp matchups (150 pairs x 4 placements/seeds groups -> each job is one pair with seeds & pos_list)
pairs = []
for i in range(len(comps)):
    for j in range(i+1, len(comps)):
        pairs.append((i, j))
rng.shuffle(pairs)
pair_subset = pairs[:160]

for pi, (i, j) in enumerate(pair_subset):
    ci, cj = comps[i], comps[j]
    lv1, u1_base = build_comp(ci, rng)
    lv2, u2_base = build_comp(cj, rng)
    # Determine carry indices in u1_base by original comp item/role
    # Use units with >=2 items or role carry from comp
    carry_names = [canon_unit(u['key']) for u in ci['units'] if u.get('role') == 'carry']
    carry_idx = [k for k, u in enumerate(u1_base) if u[0] in carry_names][:3]
    if not carry_idx: carry_idx = list(range(min(2, len(u1_base))))

    # Build 4 candidate placements for home: base, mirror, random-prior, mutated
    base_pos = [u[2]*7 + u[3] for u in u1_base]
    def unique_pos(p):
        seen = set(); out = list(p)
        for k in range(len(out)):
            if out[k] in seen or out[k] >= 28 or out[k] < 0:
                for c in range(28):
                    if c not in seen: out[k] = c; break
            seen.add(out[k])
        return out
    p_base = unique_pos(base_pos)
    p_mirror = unique_pos([(u[2]*7 + (6-u[3])) for u in u1_base])
    # random prior placement
    p_prior = [0]*len(u1_base)
    used = set()
    for k, u in enumerate(u1_base):
        rows = [2,1,0,3] if k in carry_idx else [3,2,1,0]
        for _ in range(50):
            rr = rng.choice(rows); cc = rng.randint(0,6); cell = rr*7+cc
            if cell not in used: p_prior[k] = cell; used.add(cell); break
        else:
            for c in range(28):
                if c not in used: p_prior[k] = c; used.add(c); break
    p_mut = list(p_base)
    for _ in range(rng.randint(2, 5)):
        if rng.random() < 0.4:
            a, b = rng.randrange(len(p_mut)), rng.randrange(len(p_mut))
            p_mut[a], p_mut[b] = p_mut[b], p_mut[a]
        else:
            idx = rng.randrange(len(p_mut))
            p_mut[idx] = rng.randrange(28)
    p_mut = unique_pos(p_mut)

    pos_list = [p_base, p_mirror, p_prior, p_mut]
    job = {
        'id': f'meta_{pi:03d}',
        'comp_home': ci['name'],
        'comp_away': cj['name'],
        'kind': 'meta_pair',
        'home': u1_base,
        'away': u2_base,
        'home_level': lv1,
        'away_level': lv2,
        'stage': 4,
        'round': 2,
        'seeds': 8,
        'seed_base': 1_000_003 + pi * 100003,
        'pos_list': pos_list,
        'carry_idx': carry_idx,
    }
    jobs_pairs.append(job)

# Add the 6 server_hillclimb specs as jobs too (with 8 positions each)
spec_dir = f'{ROOT}/server_hillclimb/specs'
for fn in sorted(os.listdir(spec_dir)):
    if not fn.endswith('.json'): continue
    sp = json.load(open(os.path.join(spec_dir, fn)))
    carry_idx = sp.get('carry_idx', [1,2])
    u1 = sp['home']
    base_pos = [u[2]*7 + u[3] for u in u1]
    pos_list = [base_pos]
    for _ in range(7):
        p = list(base_pos)
        for _ in range(3):
            a = rng.randrange(len(p)); b = rng.randrange(len(p))
            p[a], p[b] = p[b], p[a]
        seen = set()
        for k in range(len(p)):
            if p[k] in seen or p[k] >= 28:
                for c in range(28):
                    if c not in seen: p[k] = c; break
            seen.add(p[k])
        pos_list.append(p)
    jobs_pairs.append({
        'id': 'spec_' + fn[:-5], 'kind': 'spec', 'home': u1, 'away': sp['away'],
        'home_level': sp['home_level'], 'away_level': sp['away_level'],
        'stage': sp.get('stage',4), 'round': sp.get('round',2),
        'seeds': 8, 'seed_base': 1_000_003, 'pos_list': pos_list, 'carry_idx': carry_idx,
    })

os.makedirs(f'{ROOT}/fast_battle/eval', exist_ok=True)
# Write one line per (job, pos_idx) so every position gets exact same 8 seeds -> 166*4 ≈ 690 evaluations of 8 fights = 5520 fights
flat = []
for j in jobs_pairs:
    for k, pos in enumerate(j['pos_list']):
        row = dict(j)
        row['id'] = f"{j['id']}_p{k}"
        row['pos_idx'] = k
        # put pos_list with 1 element so seed->pos is fixed for this candidate placement
        row['pos_list'] = [pos]
        flat.append(row)

with open(f'{ROOT}/fast_battle/eval/jobs_flat.jsonl', 'w') as f:
    for r in flat:
        f.write(json.dumps(r, ensure_ascii=False) + '\n')
# Also write grouped jobs (one per pair, seeds aggregated across pos_list for convenience)
with open(f'{ROOT}/fast_battle/eval/jobs_grouped.jsonl', 'w') as f:
    for j in jobs_pairs:
        f.write(json.dumps(j, ensure_ascii=False) + '\n')
print(f'Generated {len(flat)} flat (board, position) test cases ({len(jobs_pairs)} groups x {len(flat)//len(jobs_pairs)} placements), each with {jobs_pairs[0]["seeds"]} seeds = {len(flat)*8} total fights')
