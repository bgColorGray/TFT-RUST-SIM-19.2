import json, random, sys, os
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp

rng = random.Random(12345)
# Home = 舞者 亚索 (yasuo+yone core, 8 units, level 8)
hl, home_u, _, _ = build_from_comp('舞者 亚索')
# Fixed baseline pos = OP.GG conventional layout (index 0 in every scenario's candidates for reference)
base_pos = [(u[2], u[3]) for u in home_u]

# Opponents:
# Training: 4 meta comps (existing); Validation unseen comps: 2 NEW comps never used in training!
train_comps = ['古典乐 烬', '爵士乐 金克丝', '编舞师 阿狸', '花式射手 薇恩']
val_unseen_comps = ['高能流行 吉格斯', '舞者 佛耶戈']  # unseen full comps for OOD test

def jitter_away(away_base, r, strength=3):
    away_v = [list(u) for u in away_base]
    if r.random() < 0.5:
        for u in away_v: u[3] = 6 - u[3]
    used = {(u[2], u[3]) for u in away_v}
    nmut = r.randint(2, strength+3)
    for _ in range(nmut):
        idx = r.randrange(len(away_v))
        old = (away_v[idx][2], away_v[idx][3])
        for _try in range(50):
            nr = max(0, min(3, old[0] + r.choice([-1,0,1])))
            nc = max(0, min(6, old[1] + r.choice([-2,-1,0,1,2])))
            if (nr, nc) not in used:
                used.discard(old); used.add((nr,nc))
                away_v[idx][2], away_v[idx][3] = nr, nc; break
    return away_v

# Candidate generator (40 per scenario): 50% structured prior (carries on flanks/front, tanks front or scattered), 50% perturbed
all_cells = [(r,c) for r in range(4) for c in range(7)]
def gen_cands(r, n_cand=40):
    cands = [tuple(base_pos)]
    seen = {tuple(base_pos)}
    while len(cands) < n_cand:
        p = list(base_pos)
        if r.random() < 0.45:
            # fresh structured random
            p = []
            u = set()
            for k in range(8):
                cell = None
                for _try in range(50):
                    rr = r.choices([3,2,1,0],[35,30,20,15])[0] if k in (0,1,2,3) else r.choices([3,2,1,0],[15,20,20,45])[0]
                    cc = r.randint(0,6)
                    if (rr,cc) not in u: cell=(rr,cc); break
                if cell is None: cell = r.choice(all_cells)
                u.add(cell); p.append(cell)
        else:
            # perturb from a previous candidate
            seed = list(cands[r.randrange(len(cands))])
            for _ in range(r.choice([1,2,3])):
                i = r.choice([0,1,2,3]) if r.random()<0.6 else r.randrange(8)
                used = set(seed); used.discard(seed[i])
                for _t in range(30):
                    c = (r.randint(0,3), r.randint(0,6))
                    if c not in used: seed[i]=c; break
            p = seed
        t = tuple(p)
        if len(set(t)) == 8 and t not in seen:
            seen.add(t); cands.append(t)
    return cands

scenarios = []
sc_meta = []
# 120 train scenarios: 30 per train comp
for comp in train_comps:
    al, away_base, _, _ = build_from_comp(comp)
    for j in range(30):
        sid = f"tr_{comp[:2]}_{j:02d}"
        away_v = jitter_away(away_base, rng)
        scenarios.append({"sc_id": sid, "split": "train", "comp": comp, "away": away_v, "away_level": al, "base_pos": base_pos})
        sc_meta.append(sid)

# 10 val-unseen-position (from training comps) + 10 val-unseen-comp (2 new comps x 5)
for comp in train_comps:
    al, away_base, _, _ = build_from_comp(comp)
    for j in range(2):  # 2 per comp = 8 val_unseen_pos... let's do 12 (3 each)
        pass
for comp in train_comps:
    al, away_base, _, _ = build_from_comp(comp)
    for j in range(3):
        sid = f"vp_{comp[:2]}_{j:02d}"
        away_v = jitter_away(away_base, rng)
        scenarios.append({"sc_id": sid, "split": "val_pos", "comp": comp, "away": away_v, "away_level": al, "base_pos": base_pos})

for comp in val_unseen_comps:
    al, away_base, _, _ = build_from_comp(comp)
    for j in range(5):
        sid = f"vc_{comp[:2]}_{j:02d}"
        away_v = jitter_away(away_base, rng)
        scenarios.append({"sc_id": sid, "split": "val_comp", "comp": comp, "away": away_v, "away_level": al, "base_pos": base_pos})

# Save scenarios summary
json.dump(scenarios, open('/Volumes/Code/jcc-ai/scripts/distill/large_data/scenarios.json','w'), ensure_ascii=False)

# Build jobs: train seeds=8 seed_base=3000001; val seeds=30 seed_base=77700001
jobs = []
mrows = []
N_CAND = 40
for sc in scenarios:
    r = random.Random(hash(sc['sc_id']) % (2**32))
    cands = gen_cands(r, N_CAND)
    seeds = 8 if sc['split']=='train' else 30
    sb = 3000001 if sc['split']=='train' else 77700001
    for k, pos in enumerate(cands):
        h = [list(u) for u in home_u]
        for i in range(8): h[i][2], h[i][3] = pos[i]
        jid = f"{sc['sc_id']}_{k:02d}"
        jobs.append({"id": jid, "stage":4, "round":2, "home":h, "away":sc['away'], "home_level":hl, "away_level":sc['away_level'], "seeds":seeds, "seed_base":sb})
        mrows.append({"jid": jid, "sc_id": sc['sc_id'], "split": sc['split'], "comp": sc['comp'], "k": k, "pos": pos})

json.dump(mrows, open('/Volumes/Code/jcc-ai/scripts/distill/large_data/job_meta.json','w'))
# Split jobs into 4 balanced chunks: 2 pool containers (L1144, L1145) + 2 chunks on local 8 threads sequential
# Better: 3 chunks: pool A (35%), pool B (35%), local (30%) — since pool nodes are slower per core (~0.4x) but 32 cores (equivalent ~13 local cores each), give pool A 36%, B 36%, local 28%
n = len(jobs)
chunks = [jobs[:int(n*0.36)], jobs[int(n*0.36):int(n*0.72)], jobs[int(n*0.72):]]
for idx, ch in enumerate(chunks):
    with open(f'/Volumes/Code/jcc-ai/scripts/distill/large_data/chunk_{idx}.jsonl','w') as f:
        for j in ch: f.write(json.dumps(j, ensure_ascii=False)+"\n")
    print(f"chunk {idx}: {len(ch)} jobs, est games ~ {len(ch)*12:.0f}")
print("total scenarios:", len(scenarios), "total jobs:", n)
