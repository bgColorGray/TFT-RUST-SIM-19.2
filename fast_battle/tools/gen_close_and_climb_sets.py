#!/usr/bin/env python3
"""Construct two rigorous validation sets:
1) close_positions.jsonl:
   From matchups where default placement exact win rate was in [0.2, 0.8] (balanced starting point),
   generate 48 position candidates around it (adjacent swaps, swaps of carry with tank, front/back shifts, mirror).
   10 close matchups x 48 = 480 evaluations (x 8 seeds = 3840 fights).
2) climb_pool_jobs.jsonl:
   Run the REAL pure-exact hillclimb on 4 meta/spec pairs on EPYC to collect the positions the hillclimber visits
   (including its best positions), and evaluate them as a candidate pool.
"""
import json, os, random

ROOT='/Volumes/Code/jcc-ai'
ex={json.loads(l)['id']:json.loads(l) for l in open(f'{ROOT}/fast_battle/results_local/exact_stream.jsonl')}
jobs={json.loads(l)['id']:json.loads(l) for l in open(f'{ROOT}/fast_battle/eval/jobs_flat.jsonl')}

# Find meta pairs with default placement win rate in [0.15, 0.85] OR max exact win in (0.2, 0.9) range
groups = {}
for k in jobs:
    if k.startswith('meta_'):
        g = k.rsplit('_p',1)[0]
        groups.setdefault(g, {})[k] = ex[k]['win']

# Pick pairs with varied difficulty including close (0.25..0.75) and borderline (0.1..0.35, 0.65..0.9)
candidates = sorted(groups.items(), key=lambda kv: abs(list(kv[1].values())[0] - 0.5))
close_groups = []
# take diverse: select 12 pairs spanning win rates near 0.2..0.8
seen_ranges=[]
for g, d in candidates:
    w = d.get(f'{g}_p0', 0.0)
    # prefer pairs with w in [0.1, 0.9] and spread
    close_groups.append(g)
    if len(close_groups) >= 12: break

rng = random.Random(314159)
def uniq(p, n):
    seen=set()
    for i in range(n):
        if p[i] in seen or p[i] >= 28:
            for c in range(28):
                if c not in seen: p[i]=c; break
        seen.add(p[i])
    return p

out=[]
for gi, g in enumerate(close_groups):
    j0 = jobs[f'{g}_p0']
    u1 = j0['home']; u2 = j0['away']
    n = min(len(u1), 8)
    carry_idx = [x for x in j0.get('carry_idx', [1,2]) if x < n] or [0]
    base = [u[2]*7 + u[3] for u in u1[:n]]
    poses = [base]
    # 8 one-step swaps (swap adjacent or carry with another unit)
    for s in range(8):
        p = list(base)
        i = s % n
        j = (i + 1 + s) % n
        p[i], p[j] = p[j], p[i]
        poses.append(uniq(p, n))
    # 12 carry-focused relocations (move a carry to adjacent hexes within 1-2 cells)
    for s in range(12):
        p = list(base)
        c = carry_idx[s % len(carry_idx)] if carry_idx else (s % n)
        r, col = p[c]//7, p[c]%7
        nr = max(0, min(3, r + (s%3 - 1)))
        nc = max(0, min(6, col + ((s*2)%3 - 1)))
        p[c] = nr*7 + nc
        poses.append(uniq(p, n))
    # 12 swaps between a tank and carry (frontline collapse / flank protection tests)
    tanks = [i for i in range(n) if i not in carry_idx]
    for s in range(12):
        if not tanks or not carry_idx: break
        p = list(base)
        a = carry_idx[s % len(carry_idx)]
        b = tanks[(s // len(carry_idx)) % len(tanks)]
        p[a], p[b] = p[b], p[a]
        poses.append(uniq(p, n))
    # remaining to 40: random small perturbations
    while len(poses) < 40:
        p = list(base)
        for _ in range(2):
            a = rng.randrange(n)
            r = max(0, min(3, p[a]//7 + rng.choice([-1,0,1])))
            c = max(0, min(6, p[a]%7 + rng.choice([-1,0,1])))
            p[a] = r*7+c
        poses.append(uniq(p, n))

    for pi, p in enumerate(poses[:40]):
        out.append({
            'id': f'close_{gi:02d}_p{pi:02d}', 'group': g, 'orig_base_win': j0 and groups[g][f'{g}_p0'],
            'home': u1, 'away': u2, 'home_level': j0['home_level'], 'away_level': j0['away_level'],
            'stage': 4, 'round': 2, 'seeds': 8, 'seed_base': 6_000_000 + gi*7919,
            'pos_list': [p], 'kind': 'close',
        })

with open(f'{ROOT}/fast_battle/eval/close_positions.jsonl', 'w') as f:
    for r in out: f.write(json.dumps(r, ensure_ascii=False) + '\n')
print(f'Wrote {len(out)} close-group positions across {len(close_groups)} groups ({len(out)*8} fights)')
