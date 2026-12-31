import json, subprocess, time, random, sys
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp
from paths import SIM_DIR, runtime_env

hl, home_u, _, _ = build_from_comp('舞者 亚索')
al, away_base, _, _ = build_from_comp('古典乐 烬')

rng = random.Random(123)
scenarios = []
N_SC = 20
for i in range(N_SC):
    away_v = [list(u) for u in away_base]
    # mirror columns variation + random permutation of away positions among fixed candidate pools
    if i % 2 == 1:
        for u in away_v: u[3] = 6 - u[3]
    # jitter 2-4 opponent units to adjacent hexes so unseen test positions are genuinely new
    nmut = 2 + (i % 4)
    used = {tuple((u[2], u[3])) for u in away_v}
    for _ in range(nmut):
        idx = rng.randrange(len(away_v))
        old = (away_v[idx][2], away_v[idx][3])
        for _try in range(30):
            r = max(0, min(3, old[0] + rng.choice([-1, 0, 1])))
            c = max(0, min(6, old[1] + rng.choice([-2, -1, 1, 2])))
            if (r, c) not in used:
                used.discard(old); used.add((r, c))
                away_v[idx][2], away_v[idx][3] = r, c
                break
    bpos = [[u[2], u[3]] for u in home_u]
    scenarios.append({
        "sc_id": f"jhin_sc{i:02d}",
        "split": "train" if i < 15 else "val",
        "away": away_v, "away_level": al,
        "baseline_pos": bpos,
    })

spec = {
    "threads": 8, "budget_cands": 160, "n_seeds_search": 3,
    "home": [[u[0], u[1], u[4]] for u in home_u],
    "carry_indices": [1, 2],
    "scenarios": scenarios,
}
sp = '/Volumes/Code/jcc-ai/scripts/distill/rank_spec.json'
op = '/Volumes/Code/jcc-ai/scripts/distill/rank_scenarios.jsonl'
json.dump(spec, open(sp,'w'), ensure_ascii=False)
t0 = time.time()
subprocess.run([str(SIM_DIR / 'target/release/examples/expert_gen'), sp, op], check=True, env=runtime_env())
print(f"done in {time.time()-t0:.0f}s")

# flatten into pairwise ranking samples (model JSONL format) + labels
model_lines = []
labels = []  # (sc_id, split, win_draw_label)
for line in open(op):
    d = json.loads(line)
    sc_id, split, away = d['sc_id'], d['split'], d['away']
    for item in d['top_archive']:
        pos = item['pos']
        h = [list(u) for u in home_u]
        for k in range(8): h[k][2], h[k][3] = pos[k][0], pos[k][1]
        model_lines.append(json.dumps({"stage":4, "round":2, "home":h, "away":away, "home_level":hl, "away_level":d['away_level']}))
        labels.append({"sc_id": sc_id, "split": split, "y": item['win_draw']})

open('/Volumes/Code/jcc-ai/scripts/distill/rank_samples.jsonl', 'w').write("\n".join(model_lines) + "\n")
json.dump(labels, open('/Volumes/Code/jcc-ai/scripts/distill/rank_labels.json','w'))
from collections import Counter
print("samples:", Counter((l['split']) for l in labels), "nonzero labels:", sum(1 for l in labels if l['y']>0))
