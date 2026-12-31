#!/usr/bin/env python3
"""Generate a multi-candidate placement ranking benchmark:
24 distinct matchups (from meta comps + hillclimb specs), each with 32 distinct candidate home placements
(default, mirror, prior-placed, mutated around default, pair-swaps) evaluated with the SAME 6 random seeds.
Total = 24*32 = 768 candidate evaluations = 4608 exact fights (~5 min on 8 cores).
"""
import json, random, os

ROOT='/Volumes/Code/jcc-ai'
u19=json.load(open(f'{ROOT}/third_party/TFT-RUST-SIM-19.2/data/units_set19.json'))['units']
real_lc={k.lower():k for k,v in u19.items() if v.get('class')=='TFTChampionData' and not k.endswith('Override') and k!='DA_Nidalee19_Cougar'}
fix={'DA_19_Ahri':'DA_Ahri19','DA_Seraphine19_Indie':'DA_SeraphineIndie19'}
fd=json.load(open(f'{ROOT}/fast_battle/data/fast_data.json'))
items_ok=set(fd['items'].keys())
items_lc={k.lower():k for k in items_ok}
def canon_unit(k):
    k=fix.get(k,k)
    return k if k in u19 else real_lc.get(k.lower())
def canon_item(it):
    return it if it in items_ok else items_lc.get(it.lower())
comps=json.load(open(f'{ROOT}/third_party/jcc-meta-data/data/s19/stats/comps.json'))

PREF_TANK=[(3,3),(3,2),(3,4),(3,1),(3,5),(3,0),(3,6),(2,3),(2,2),(2,4)]
PREF_CR=[(0,5),(0,1),(0,4),(0,2),(0,0),(0,6),(1,5),(1,1)]
PREF_CM=[(2,2),(2,4),(3,2),(3,4),(1,2),(1,4),(0,2),(0,4)]
PREF_M=[(2,2),(2,4),(2,3),(2,1),(2,5),(3,0),(3,6),(1,3),(1,2)]
PREF_R=[(0,2),(0,4),(1,2),(1,4),(1,3),(0,3),(0,1),(0,5)]
FALL=[(r,c) for r in [3,2,1,0] for c in range(7)]
def build(c):
    level=c.get('final_level') or 8
    order=sorted(c['units'],key=lambda u:({'tank':0,'carry':1}.get(u.get('role'),2),u.get('priority') or 99))
    used=set(); out=[]; carries=[]
    for u in order:
        sn=canon_unit(u['key'])
        if not sn or sn not in fd['champs']: continue
        items=[ci for it in (u.get('items') or [])[:3] if (ci:=canon_item(it))]
        ir=bool(u19[sn].get('projectile'))
        prefs=PREF_TANK if u.get('role')=='tank' else (PREF_CR if ir else PREF_CM) if u.get('role')=='carry' else (PREF_R if ir else PREF_M)
        prefs=prefs+FALL
        cell=next(p for p in prefs if p not in used); used.add(cell)
        if u.get('role')=='carry': carries.append(len(out))
        out.append([sn,u.get('star',2),cell[0],cell[1],items])
    return level,out,carries[:3]

def uniq(p,n):
    seen=set()
    for i in range(n):
        if p[i] in seen or p[i]>=28:
            for c in range(28):
                if c not in seen: p[i]=c; break
        seen.add(p[i])
    return p

rng=random.Random(98765)
# Pick 20 diverse comp pairs + 6 spec pairs = 26 groups x 32 positions = 832 evaluations = 4992 fights
groups=[]
for gi in range(20):
    ci=comps[rng.randrange(len(comps))]
    cj=comps[rng.randrange(len(comps))]
    lv1,u1,c_idx=build(ci); lv2,u2,_=build(cj)
    groups.append((f'pool_meta_{gi:02d}', lv1, u1, lv2, u2, c_idx, ci['name'], cj['name']))
import glob
spec_files=sorted(glob.glob(f'{ROOT}/server_hillclimb/specs/*.json'))[:6]
for sf in spec_files:
    sp=json.load(open(sf))
    n=min(len(sp['home']),8)
    c_idx=sp.get('carry_idx',[1,2])
    groups.append((f'pool_{os.path.basename(sf)[:-5]}', sp['home_level'], sp['home'], sp['away_level'], sp['away'], c_idx, sf, ''))

jobs=[]
for gi,(gid,lv1,u1,lv2,u2,c_idx,cn1,cn2) in enumerate(groups):
    n=min(len(u1),8)
    base=[u[2]*7+u[3] for u in u1[:n]]
    poses=[]
    poses.append(base)
    poses.append(uniq([(p//7)*7+(6-p%7) for p in base],n))
    # prior placements
    for _ in range(10):
        p=[0]*n; used=set()
        for k in range(n):
            rows=[2,1,0,3] if k in c_idx else [3,2,1,0]
            for _ in range(50):
                rr=rng.choice(rows); cc=rng.randint(0,6); cell=rr*7+cc
                if cell not in used: p[k]=cell; used.add(cell); break
            else:
                for c in range(28):
                    if c not in used: p[k]=c; used.add(c); break
        poses.append(p)
    # local mutations around base (1-3 swaps/moves) and around prior best
    for _ in range(20):
        p=list(base if rng.random()<0.7 else poses[rng.randint(2,len(poses)-1)])
        for _ in range(rng.randint(1,3)):
            if rng.random()<0.5:
                a,b=rng.randrange(n),rng.randrange(n); p[a],p[b]=p[b],p[a]
            else:
                p[rng.randrange(n)]=rng.randrange(28)
        poses.append(uniq(p,n))
    for pi,p in enumerate(poses[:32]):
        jobs.append({
            'id': f'{gid}_p{pi:02d}', 'group': gid, 'kind': 'pool',
            'home': u1, 'away': u2, 'home_level': lv1, 'away_level': lv2,
            'stage': 4, 'round': 2, 'seeds': 6, 'seed_base': 3_000_000 + gi*10007,
            'pos_list': [p], 'carry_idx': c_idx,
        })

out_path=f'{ROOT}/fast_battle/eval/pool_ranking_jobs.jsonl'
with open(out_path,'w') as f:
    for j in jobs: f.write(json.dumps(j)+'\n')
print(f'Wrote {len(jobs)} jobs across {len(groups)} groups ({len(jobs)*6} fights) to {out_path}')
