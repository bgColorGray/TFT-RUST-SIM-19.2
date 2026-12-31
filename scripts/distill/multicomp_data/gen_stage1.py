"""Two-stage neighbor data production on multi-composition scenarios.
Stage 1: 20 diverse candidate seeds per opponent scenario -> find which have positives.
Stage 2: sample local neighborhoods around the found positives.
"""
import json, random, sys
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp

train_comps = ['古典乐 烬', '爵士乐 金克丝', '编舞师 阿狸', '花式射手 薇恩']
val_unseen_comps = ['高能流行 吉格斯', '舞者 佛耶戈']

scenarios=[]
for comp in train_comps:
    al, au, _, _ = build_from_comp(comp)
    for j in range(18):  # 18 per comp * 4 = 72 train scenarios
        r = random.Random(1000 + len(scenarios)*17)
        away=[list(u) for u in au]
        if r.random()<0.5:
            for u in away: u[3]=6-u[3]
        used={(u[2],u[3]) for u in away}
        for _ in range(r.randint(3,7)):
            idx=r.randrange(len(away)); old=(away[idx][2],away[idx][3])
            for _t in range(30):
                nr=max(0,min(3,old[0]+r.choice([-1,0,1]))); nc=max(0,min(6,old[1]+r.choice([-2,-1,1,2])))
                if (nr,nc) not in used: used.discard(old); used.add((nr,nc)); away[idx][2],away[idx][3]=nr,nc; break
        # For first 4 seed candidates, also include prior hill-climb archive positions if we have them from earlier rank_scenarios!
        scenarios.append({"sc_id":f"mc_tr_{len(scenarios)}", "comp":comp, "split":"mc_train", "away":away, "away_level":al})

for comp in val_unseen_comps:
    al, au, _, _ = build_from_comp(comp)
    for j in range(8):  # 16 val scenarios from 2 UNSEEN comps
        r = random.Random(9000 + len(scenarios)*17)
        away=[list(u) for u in au]
        if r.random()<0.5:
            for u in away: u[3]=6-u[3]
        used={(u[2],u[3]) for u in away}
        for _ in range(r.randint(3,7)):
            idx=r.randrange(len(away)); old=(away[idx][2],away[idx][3])
            for _t in range(30):
                nr=max(0,min(3,old[0]+r.choice([-1,0,1]))); nc=max(0,min(6,old[1]+r.choice([-2,-1,1,2])))
                if (nr,nc) not in used: used.discard(old); used.add((nr,nc)); away[idx][2],away[idx][3]=nr,nc; break
        scenarios.append({"sc_id":f"mc_vc_{len(scenarios)}", "comp":comp, "split":"mc_val_comp", "away":away, "away_level":al})

# Load old yasuo-vs-jhin archive positive positions to seed more positives on stage 1 for training scenarios (speed!)
old_pos_seeds = []
old_sc = [json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/rank_scenarios.jsonl')]
for sc in old_sc:
    for it in sc['top_archive'][:3]:
        old_pos_seeds.append(tuple(tuple(x) for x in it['pos']))
old_pos_seeds = list(dict.fromkeys(old_pos_seeds))

base = '/Volumes/Code/jcc-ai/scripts/distill/multicomp_data'
json.dump(scenarios, open(f'{base}/scenarios.json','w'), ensure_ascii=False)

jobs=[]; meta=[]
# rebuild cleanly with home template from build_from_comp
hl, home_u, _, _ = build_from_comp('舞者 亚索')
for sc in scenarios:
    r = random.Random(hash(sc['sc_id']) % 1000003)
    cands = old_pos_seeds[:8]
    while len(cands) < 24:
        p=[]; u=set()
        for k in range(8):
            for _try in range(50):
                rr = r.choices([3,2,1,0],[30,30,20,20])[0] if k in (0,1,2,3) else r.choices([3,2,1,0],[15,15,20,50])[0]
                cc = r.randint(0,6)
                if (rr,cc) not in u: break
            u.add((rr,cc)); p.append((rr,cc))
        t=tuple(p)
        if len(set(t))==8 and t not in cands: cands.append(t)
    cands = list(dict.fromkeys(cands))[:24]
    for k,pos in enumerate(cands):
        h=[list(u) for u in home_u]
        for i in range(8): h[i][2],h[i][3]=pos[i]
        jid=f"{sc['sc_id']}_s1_{k:02d}"
        jobs.append({"id":jid,"stage":4,"round":2,"home":h,"away":sc["away"],"home_level":hl,"away_level":sc["away_level"],"seeds":8,"seed_base":5100001})
        meta.append({"jid":jid,"sc_id":sc["sc_id"],"comp":sc["comp"],"split":sc["split"],"kind":"stage1"})

# split into 3 files: EPYC 60 threads (60%), L1148 (12 threads, 25%), L1144 (32 threads, 15%)? Better: EPYC (50%), L1148 (25%), L1144 (25%) so they finish at similar time
n=len(jobs)
for name, sl in [('epyc', jobs[:int(n*0.5)]), ('l1148', jobs[int(n*0.5):int(n*0.75)]), ('l1144', jobs[int(n*0.75):])]:
    open(f'{base}/s1_{name}.jsonl','w').write("\n".join(json.dumps(j, ensure_ascii=False) for j in sl)+"\n")
    print(name, len(sl))
json.dump(meta, open(f'{base}/s1_meta.json','w'))
