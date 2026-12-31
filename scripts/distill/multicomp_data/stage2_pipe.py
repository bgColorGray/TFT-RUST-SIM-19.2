"""Run stage-2 local-neighbor label generation on EPYC for multi-comp scenarios, writing in small batches (100 jobs each) to avoid long-tail data loss."""
import json, subprocess, random, time, os

BASE = '/opt/jcc-sim/mc'
os.makedirs(BASE, exist_ok=True)
ENV = dict(os.environ, TFT_DATA='/opt/jcc-sim/data')
BIN = '/opt/jcc-sim/fast_sim'

scenarios = json.load(open(f'{BASE}/scenarios.json'))
hl = 8
# load home template from stage1 epyc input
home_tmpl = json.loads(open(f'{BASE}/s1_epyc.jsonl').readline())['home']

# load stage 1 results (epyc first batch)
s1 = {}
for fn in [f'{BASE}/s1_epyc_out.jsonl', f'{BASE}/s1_rem_out.jsonl']:
    if os.path.exists(fn):
        for l in open(fn):
            if l.strip():
                d = json.loads(l); s1[d['id']] = d
print('stage1 loaded:', len(s1), flush=True)

jobs = []
meta = []
rng = random.Random(777)
for sc in scenarios:
    sid = sc['sc_id']
    # collect stage1 positives (win_draw >= 0.25)
    pos_list = []
    for k in range(24):
        jid = f"{sid}_s1_{k:02d}"
        if jid in s1 and s1[jid]['win_draw'] >= 0.25:
            pos_list.append(s1[jid]['win_draw'])
    # build positions from stage1 job files (need positions): rebuild from scenario json saved separately
    # simpler: load stage1 job files for position lookup
    pass

# Build lookup of stage1 positions from all s1 input files
pos_lookup = {}
for fn in [f'{BASE}/s1_epyc.jsonl', f'{BASE}/s1_l1148.jsonl', f'{BASE}/s1_l1144.jsonl', f'{BASE}/s1_rem.jsonl']:
    if os.path.exists(fn):
        for l in open(fn):
            if not l.strip(): continue
            j = json.loads(l)
            pos_lookup[j['id']] = tuple((u[2], u[3]) for u in j['home'])

train_ok = 0
val_ok = 0
for sc in scenarios:
    sid = sc['sc_id']
    split = sc['split']
    pos_list = []
    for k in range(24):
        jid = f"{sid}_s1_{k:02d}"
        if jid in s1 and jid in pos_lookup and s1[jid]['win_draw'] >= 0.2:
            pos_list.append(pos_lookup[jid])
    pos_list = list(dict.fromkeys(pos_list))[:6]
    if split == 'mc_train' and len(pos_list) < 1:
        continue  # skip scenarios with no discovered positive for neighbor training (we measure coverage)
    if split == 'mc_val_comp' and len(pos_list) < 1:
        continue
    # ensure baseline (conventional) pos included if known: first job from home_u? use a standard pos
    cands = list(pos_list)
    # add conventional default pos derived from home_u positions in s1? add anchor from generic backline layout
    while len(cands) < 24:
        seedp = list(cands[rng.randrange(len(cands))])
        # 1 or 2 local moves, sometimes swap two units
        if rng.random() < 0.35:
            i, j = rng.sample(range(8), 2); seedp[i], seedp[j] = seedp[j], seedp[i]
        else:
            for _ in range(rng.choice([1, 1, 2])):
                i = rng.randrange(8)
                used = set(seedp); used.discard(seedp[i])
                for _t in range(20):
                    c = (rng.randint(0, 3), rng.randint(0, 6))
                    if c not in used: seedp[i] = c; break
        t = tuple(seedp)
        if len(set(t)) == 8 and t not in cands: cands.append(t)
    seeds = 12 if split == 'mc_train' else 30
    sb = 6100001 if split == 'mc_train' else 66000001
    for k, p in enumerate(cands):
        h = [list(u) for u in home_tmpl]
        for i in range(8): h[i][2], h[i][3] = p[i][0], p[i][1]
        jid = f"s2_{sid}_{k}"
        jobs.append({"id": jid, "stage": 4, "round": 2, "home": h, "away": sc["away"], "home_level": hl, "away_level": sc["away_level"], "seeds": seeds, "seed_base": sb})
        meta.append({"jid": jid, "sc_id": sid, "comp": sc["comp"], "split": split})

print(f'stage2 jobs: {len(jobs)} (train sc={sum(1 for s in scenarios if s["split"]=="mc_train")}, val_sc={sum(1 for s in scenarios if s["split"]=="mc_val_comp")})', flush=True)

# Run in batches of 120 jobs with timeout per batch so no hang blocks everything
res = {}
t0 = time.time()
B = 120
for bi in range(0, len(jobs), B):
    chunk = jobs[bi:bi+B]
    inp = f'{BASE}/batch_in.jsonl'; outp = f'{BASE}/batch_out_{bi}.jsonl'
    open(inp, 'w').write('\n'.join(json.dumps(j) for j in chunk) + '\n')
    if os.path.exists(outp): os.remove(outp)
    try:
        subprocess.run([BIN, 'serve', inp, outp, '64'], check=True, env=ENV, timeout=240, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        print(f'batch {bi} timed out', flush=True)
    if os.path.exists(outp):
        for l in open(outp):
            if l.strip():
                d = json.loads(l); res[d['id']] = d
    print(f'batch {bi}-{min(len(jobs),bi+B)} done, total resolved={len(res)}/{len(jobs)}, elapsed {time.time()-t0:.0f}s', flush=True)

out_lines = []; out_labels = []
for m in meta:
    if m['jid'] not in res: continue
    # find job
    pass
job_by_id = {j['id']: j for j in jobs}
for m in meta:
    jid = m['jid']
    if jid not in res: continue
    j = job_by_id[jid]; r = res[jid]
    out_lines.append(json.dumps({'stage': j['stage'], 'round': j['round'], 'home': j['home'], 'away': j['away'], 'home_level': j['home_level'], 'away_level': j['away_level']}))
    out_labels.append({'sc_id': m['sc_id'], 'comp': m['comp'], 'split': m['split'], 'y': r['win_draw']})
open(f'{BASE}/s2_samples.jsonl', 'w').write('\n'.join(out_lines) + '\n')
json.dump(out_labels, open(f'{BASE}/s2_labels.json', 'w'))
print('saved s2 samples/labels:', len(out_labels), flush=True)
