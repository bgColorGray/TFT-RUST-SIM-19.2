#!/usr/bin/env python3
"""Run on EPYC (under taskset -c 0-15): optimize global params and per-champion multipliers
on EVEN meta groups (+ spec groups), validate on ODD meta groups.
"""
import json, math, os, random, subprocess, time

FAST_DATA = '/root/fast_battle/data/fast_data.json'
BIN = '/root/fast_battle/bin/sim_fast_cal'
JOBS_IN = '/root/fast_battle/results/jobs_flat.jsonl'
EX_PATH = '/root/fast_battle/results/exact_stream.jsonl'

os.environ['FAST_DATA'] = FAST_DATA
os.environ['LD_PRELOAD'] = '/usr/lib/x86_64-linux-gnu/libjemalloc.so.2'

ex = {}
for l in open(EX_PATH):
    d = json.loads(l)
    ex[d['id']] = (d['win'], d['margin'])

jobs = [json.loads(l) for l in open(JOBS_IN)]
train_ids = []
test_ids = []
champ_counts = {}
for j in jobs:
    jid = j['id']
    if jid.startswith('meta_'):
        num = int(jid[5:8])
        (train_ids if num % 2 == 0 else test_ids).append(jid)
    else:
        train_ids.append(jid)
for j in jobs:
    for u in j['home']:
        champ_counts[u[0]] = champ_counts.get(u[0], 0) + 1

# Prebuild index arrays for fast scoring in Python
import array

def run_eval(params):
    env = dict(os.environ)
    env['FB_PARAMS'] = json.dumps(params)
    out_path = '/root/fast_battle/results/_cal_out.jsonl'
    subprocess.run([BIN, 'serve', JOBS_IN, out_path, '4', '0,2,4,6'], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    fa = {}
    for l in open(out_path):
        d = json.loads(l)
        fa[d['id']] = (d['win'], d['margin'])
    return fa

def metrics(fa, ids):
    xs=[]; ys=[]; ew=[]; fw=[]
    for k in ids:
        if k not in fa: continue
        e = ex[k]; f = fa[k]
        ew.append(e[0]); fw.append(f[0]); xs.append(e[1]); ys.append(f[1])
    mx = sum(xs)/len(xs); my = sum(ys)/len(ys)
    vx = sum((x-mx)**2 for x in xs); vy = sum((y-my)**2 for y in ys)
    r = sum((x-mx)*(y-my) for x,y in zip(xs,ys)) / math.sqrt(max(vx*vy, 1e-12))
    nt = [(a,b) for a,b in zip(ew,fw) if abs(a-0.5) > 1e-9]
    ag = sum(1 for a,b in nt if (a>0.5)==(b>0.5)) / max(1,len(nt))
    ag50 = sum(1 for a,b in zip(ew,fw) if (a>=0.5)==(b>=0.5)) / len(ew)
    mae = sum(abs(a-b) for a,b in zip(ew,fw)) / len(ew)
    mdiff = sum(b-a for a,b in zip(ew,fw)) / len(ew)
    # Composite objective: direction agreement is what user cares about most, plus r to retain ranking granularity
    obj = ag * 1.5 + ag50 * 0.5 + r * 0.8 - mae * 0.5
    return obj, ag, ag50, r, mae, mdiff

def show(label, fa):
    _, ag_tr, ag50_tr, r_tr, mae_tr, md_tr = metrics(fa, train_ids)
    _, ag_te, ag50_te, r_te, mae_te, md_te = metrics(fa, test_ids)
    print(f"{label:28s} TRAIN: dir={ag_tr:.3f} 50cls={ag50_tr:.3f} r={r_tr:.3f} MAE={mae_tr:.3f} bias={md_tr:+.3f} | HELD-OUT: dir={ag_te:.3f} 50cls={ag50_te:.3f} r={r_te:.3f} MAE={mae_te:.3f} bias={md_te:+.3f}", flush=True)

params = {'FB_WINDUP_FRAC': 0.25, 'FB_MOVE_SCALE': 1.0, 'FB_AA_MANA_MULT': 1.0, 'FB_SKILL_SCALE': 1.0, 'FB_TRAIT_SCALE': 1.0, 'FB_FPS': 20.0, 'FB_CAST_LOCK': 0.35, 'FB_TANK_MANA_RATE': 0.03}
fa = run_eval(params)
show('INIT (skill2+passives)', fa)
best_tr_obj = metrics(fa, train_ids)[0]

# Stage 1: global parameters
grid = {
    'FB_WINDUP_FRAC': [0.1, 0.25, 0.4, 0.6],
    'FB_MOVE_SCALE': [0.8, 1.0, 1.25, 1.5],
    'FB_AA_MANA_MULT': [0.8, 1.0, 1.3, 1.6],
    'FB_SKILL_SCALE': [0.8, 0.95, 1.1, 1.3],
    'FB_TRAIT_SCALE': [0.7, 0.9, 1.1, 1.3],
    'FB_CAST_LOCK': [0.25, 0.35, 0.5, 0.7],
    'FB_TANK_MANA_RATE': [0.015, 0.03, 0.05],
    'FB_FPS': [15.0, 20.0, 30.0],
}
t_start = time.time()
for rnd in range(2):
    for k, vals in grid.items():
        for v in vals:
            if v == params.get(k): continue
            trial = dict(params); trial[k] = v
            fa = run_eval(trial)
            obj = metrics(fa, train_ids)[0]
            if obj > best_tr_obj + 1e-4:
                best_tr_obj = obj
                params = trial
        fa = run_eval(params)
        show(f'After {k} (round {rnd})', fa)

# Stage 2: per-champion multipliers for champs with >=10 appearances in jobs
champ_mult = {}
frequent = sorted([c for c, n in champ_counts.items() if n >= 12])
# Coordinate descent on each champ's skill_mult first (values 0.5, 0.7, 0.85, 1.15, 1.35, 1.6), pick best training objective (not just global improvement: use local sub-set improvement to move faster & reduce cross-champ interference)
train_jobs_by_champ = {}
for c in frequent:
    train_jobs_by_champ[c] = [j['id'] for j in jobs if j['id'] in set(train_ids) and (any(u[0]==c for u in j['home']) or any(u[0]==c for u in j['away']))]

for pass_idx in range(2):
    improved = 0
    for c in frequent:
        cur_m = champ_mult.get(c, 1.0)
        best_local = None
        best_local_obj = -1e9
        # baseline at current params
        for cand in [0.5, 0.65, 0.8, 0.9, 1.0, 1.15, 1.3, 1.5]:
            trial = json.loads(json.dumps(params))
            if trial.get('champ_mult') is None: trial['champ_mult'] = {}
            if cur_m == 1.0 and cand == 1.0:
                trial['champ_mult'].pop(c, None)
            else:
                trial['champ_mult'][c] = [cand, 1.0, 1.0]
            fa = run_eval(trial)
            sub = train_jobs_by_champ[c]
            _, ag, ag50, r, mae, bias = metrics(fa, sub)
            lobj = ag * 1.5 + ag50 * 0.5 + r * 0.8 - mae * 0.5
            if lobj > best_local_obj + 1e-4:
                best_local_obj = lobj; best_local = cand
        if best_local is not None and abs(best_local - cur_m) > 1e-3:
            if best_local == 1.0: champ_mult.pop(c, None)
            else: champ_mult[c] = best_local
            params.setdefault('champ_mult', {})[c] = [best_local, 1.0, 1.0]
            improved += 1
    fa = run_eval(params)
    show(f'After CMULT pass {pass_idx} ({improved} champs tuned)', fa)
    if improved == 0: break

# Also try HP multipliers for tanks (pass 1)
hp_trial_params = json.loads(json.dumps(params))
hp_trial_params.setdefault('champ_mult', {})
hp_tuned = 0
for c in frequent:
    # skip already-tuned skill? tune HP independently with coarse steps
    best_hp = 1.0; best_lobj = -1e9
    for hp in [0.7, 0.85, 1.0, 1.15, 1.3, 1.5]:
        trial = json.loads(json.dumps(hp_trial_params))
        sm = trial['champ_mult'].get(c, [1.0,1.0,1.0])[0]
        trial['champ_mult'][c] = [sm, hp, 1.0]
        fa = run_eval(trial)
        _, ag, ag50, r, mae, _ = metrics(fa, train_jobs_by_champ[c])
        lobj = ag * 1.5 + ag50 * 0.5 + r * 0.8 - mae * 0.5
        if lobj > best_lobj + 1e-4:
            best_lobj = lobj; best_hp = hp
    if abs(best_hp - 1.0) > 1e-3:
        hp_tuned += 1
        sm = hp_trial_params['champ_mult'].get(c, [1.0,1.0,1.0])[0]
        hp_trial_params['champ_mult'][c] = [sm, best_hp, 1.0]
fa_hp = run_eval(hp_trial_params)
show(f'After HP tune ({hp_tuned} champs)', fa_hp)
# Compare global training objective between params and hp_trial_params; keep whichever wins on training
if metrics(fa_hp, train_ids)[0] > metrics(fa, train_ids)[0]:
    params = hp_trial_params
    fa = fa_hp
    print('Kept HP-tuned params', flush=True)
else:
    print('Reverted HP tune (did not improve global train)', flush=True)

show('FINAL', fa)
json.dump(params, open('/root/fast_battle/results/calib_params.json', 'w'), indent=2)
print('Elapsed:', time.time() - t_start, flush=True)
