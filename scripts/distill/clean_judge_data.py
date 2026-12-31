"""Generate CLEAN-labeled dataset for training a positioning judge (value/ranking model).
Unlike prior attempt: re-labels selected candidates with 16-20 seeds (and validation with 30 fresh seeds).
"""
import json, subprocess, time, random, sys
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp
from paths import SIM_DIR, runtime_env

hl, home_u, _, _ = build_from_comp('舞者 亚索')
al, away_base, _, _ = build_from_comp('古典乐 烬')

rng = random.Random(2026)

def make_away(seed):
    r = random.Random(seed)
    away_v = [list(u) for u in away_base]
    if seed % 2 == 0:
        for u in away_v: u[3] = 6 - u[3]
    nmut = r.randint(2, 6)
    used = {(u[2], u[3]) for u in away_v}
    for _ in range(nmut):
        idx = r.randrange(len(away_v)); old = (away_v[idx][2], away_v[idx][3])
        for _try in range(40):
            nr = max(0, min(3, old[0] + r.choice([-1,0,1])))
            nc = max(0, min(6, old[1] + r.choice([-2,-1,0,1,2])))
            if (nr,nc) not in used:
                used.discard(old); used.add((nr,nc))
                away_v[idx][2], away_v[idx][3] = nr, nc; break
    return away_v

# Reuse already collected archive candidate pools from previous run (rank_scenarios.jsonl, 20 scenarios, ~24 top archive each)
# But those 20 archive items are biased toward high-3seed-win! Need diverse candidates including low/mid: generate fresh random local candidates per scenario too.
old_sc = [json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/rank_scenarios.jsonl')]
# keep only top 5 from old archive, add 35 fresh random perturbations around top + random -> 40 candidates per scenario
train_sc = [s for s in old_sc if s['split'] == 'train'][:12]
val_sc = [s for s in old_sc if s['split'] == 'val']  # 5 unseen scenarios

jobs = []; meta = []
for split_tag, scs in [('train', train_sc), ('val', val_sc)]:
    for sc in scs:
        sc_id = sc['sc_id']
        top_archive = sc['top_archive']
        seed_positions = [it['pos'] for it in top_archive[:5]]
        cands = []
        seen = set()
        for p in seed_positions:
            t = tuple(tuple(x) for x in p)
            if t not in seen: seen.add(t); cands.append(t)
        # add perturbations of the best archive candidates (1-2 unit moves) to get gradient of fine differences
        while len(cands) < 40:
            base = [tuple(x) for x in seed_positions[rng.randrange(len(seed_positions))]]
            for _ in range(rng.choice([1,1,2])):
                i = rng.randrange(8); base[i] = (rng.randint(0,3), rng.randint(0,6))
            if len(set(base)) < 8: continue
            t = tuple(tuple(x) for x in base)
            if t not in seen: seen.add(t); cands.append(t)
        seeds = 16 if split_tag == 'train' else 30
        sb = 1000003 if split_tag == 'train' else 88888881
        for j, pos in enumerate(cands):
            h = [list(u) for u in home_u]
            for k in range(8): h[k][2], h[k][3] = pos[k][0], pos[k][1]
            jid = f"{split_tag}_{sc_id}_{j}"
            jobs.append({"id": jid, "stage":4, "round":2, "home":h, "away":sc['away'], "home_level":hl, "away_level":sc['away_level'], "seeds":seeds, "seed_base":sb})
            meta.append({"jid": jid, "split": split_tag, "sc_id": sc_id, "pos": pos})

open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_in.jsonl', 'w').write("\n".join(json.dumps(j) for j in jobs)+"\n")
json.dump(meta, open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_meta.json', 'w'))
print("jobs:", len(jobs), flush=True)
t0 = time.time()
subprocess.run([str(SIM_DIR / 'target/release/examples/fast_sim'), 'serve', '/Volumes/Code/jcc-ai/scripts/distill/clean_judge_in.jsonl', '/Volumes/Code/jcc-ai/scripts/distill/clean_judge_out.jsonl', '8'], check=True, env=runtime_env())
print(f"sim done in {time.time()-t0:.0f}s", flush=True)

# Build model-input JSONL + label file
res = {json.loads(l)['id']: json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_out.jsonl')}
out_lines = []; labels = []
for m in meta:
    # re-read job
    pass
job_by_id = {json.loads(l)['id']: json.loads(l) for l in open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_in.jsonl')}
for m in meta:
    j = job_by_id[m['jid']]
    b = {"stage":4, "round":2, "home":j["home"], "away":j["away"], "home_level":j["home_level"], "away_level":j["away_level"]}
    out_lines.append(json.dumps(b))
    r = res[m['jid']]
    labels.append({"sc_id": m['sc_id'], "split": m['split'], "y": r['win_draw'], "margin": r['margin']})
open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_samples.jsonl', 'w').write("\n".join(out_lines)+"\n")
json.dump(labels, open('/Volumes/Code/jcc-ai/scripts/distill/clean_judge_labels.json', 'w'))
ys=[l['y'] for l in labels if l['split']=='train']
yval=[l['y'] for l in labels if l['split']=='val']
print(f"train labels mean={sum(ys)/len(ys):.3f}, nonzero={sum(1 for x in ys if x>0)}/{len(ys)}, >0.5: {sum(1 for x in ys if x>0.5)}")
print(f"val   labels mean={sum(yval)/len(yval):.3f}, nonzero={sum(1 for x in yval if x>0)}/{len(yval)}, >0.5: {sum(1 for x in yval if x>0.5)}")
