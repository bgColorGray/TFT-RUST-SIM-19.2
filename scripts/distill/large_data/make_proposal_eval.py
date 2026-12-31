import json, sys, random
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp

hl, home_u, _, _ = build_from_comp('舞者 亚索')
train_comps = ['古典乐 烬', '爵士乐 金克丝', '编舞师 阿狸', '花式射手 薇恩']
unseen_comps = ['高能流行 吉格斯', '舞者 佛耶戈']

scenarios = []
# 12 unseen placements of known comps (3 each)
for comp in train_comps:
    al, au, _, _ = build_from_comp(comp)
    for j in range(3):
        r = random.Random(555000 + len(scenarios)*31)
        away = [list(u) for u in au]
        if r.random() < 0.5:
            for u in away: u[3] = 6 - u[3]
        used = {(u[2],u[3]) for u in away}
        for _ in range(r.randint(3,8)):
            idx = r.randrange(len(away)); old=(away[idx][2], away[idx][3])
            for _t in range(40):
                nr=max(0,min(3,old[0]+r.choice([-1,0,1]))); nc=max(0,min(6,old[1]+r.choice([-2,-1,1,2])))
                if (nr,nc) not in used: used.discard(old); used.add((nr,nc)); away[idx][2],away[idx][3]=nr,nc; break
        scenarios.append({"sc_id": f"ev_tr_{len(scenarios)}", "comp": comp, "split": "unseen_pos", "away": away, "away_level": al})

# 12 unseen compositions (6 each)
for comp in unseen_comps:
    al, au, _, _ = build_from_comp(comp)
    for j in range(6):
        r = random.Random(555000 + len(scenarios)*31)
        away = [list(u) for u in au]
        if r.random() < 0.5:
            for u in away: u[3] = 6 - u[3]
        used = {(u[2],u[3]) for u in away}
        for _ in range(r.randint(3,8)):
            idx = r.randrange(len(away)); old=(away[idx][2], away[idx][3])
            for _t in range(40):
                nr=max(0,min(3,old[0]+r.choice([-1,0,1]))); nc=max(0,min(6,old[1]+r.choice([-2,-1,1,2])))
                if (nr,nc) not in used: used.discard(old); used.add((nr,nc)); away[idx][2],away[idx][3]=nr,nc; break
        scenarios.append({"sc_id": f"ev_vc_{len(scenarios)}", "comp": comp, "split": "unseen_comp", "away": away, "away_level": al})

# Candidate pool per scenario: 400 candidates (semi-structured prior + local perturbations of formula positions, NOT purely random)
base_pos = [(u[2],u[3]) for u in home_u]
def pool_cands(r, n=400):
    cands = [tuple(base_pos)]; seen={tuple(base_pos)}
    while len(cands) < n:
        p = list(base_pos)
        if r.random() < 0.5:
            # perturb base formula positions by 1-4 moves (simulates players tweaking formula)
            for _ in range(r.choice([1,2,3,4])):
                i = r.randrange(8); used=set(p); used.discard(p[i])
                for _t in range(20):
                    c = (r.randint(0,3), r.randint(0,6))
                    if c not in used: p[i]=c; break
        else:
            # half-structured random
            p=[]; u=set()
            for k in range(8):
                for _try in range(40):
                    rr = r.choices([3,2,1,0],[40,25,20,15])[0] if k in (0,1,2,3) else r.choices([3,2,1,0],[15,20,20,45])[0]
                    cc = r.randint(0,6)
                    if (rr,cc) not in u: break
                u.add((rr,cc)); p.append((rr,cc))
        t=tuple(p)
        if len(set(t))==8 and t not in seen: seen.add(t); cands.append(t)
    return cands

out_pools = {}
lines = []
meta = []
for sc in scenarios:
    r = random.Random(hash(sc['sc_id']) % 999999)
    pool = pool_cands(r, 400)
    out_pools[sc['sc_id']] = pool
    for k, pos in enumerate(pool):
        h=[list(u) for u in home_u]
        for i in range(8): h[i][2], h[i][3] = pos[i]
        lines.append(json.dumps({"stage":4,"round":2,"home":h,"away":sc["away"],"home_level":hl,"away_level":sc["away_level"]}))
        meta.append({"sc_id":sc['sc_id'], "split":sc['split'], "comp":sc['comp'], "k":k})

base = '/Volumes/Code/jcc-ai/scripts/distill/large_data'
json.dump(out_pools, open(f'{base}/eval_pools.json','w'))
json.dump(scenarios, open(f'{base}/eval_scenarios.json','w'), ensure_ascii=False)
open(f'{base}/eval_model_in.jsonl','w').write("\n".join(lines)+"\n")
json.dump(meta, open(f'{base}/eval_meta.json','w'))
print("scenarios:", len(scenarios), "pool candidates:", len(lines))
