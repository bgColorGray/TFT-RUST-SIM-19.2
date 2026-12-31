#!/usr/bin/env python3
"""Coordinate-descent black-box calibration of Route C global parameters using exact engine ground truth.
Strict split by matchup: pairs with index < 80 -> calibration set; pairs >= 80 -> held-out validation set.
Each candidate config writes a JSON of overrides into FAST_CFG (passed to sim_fast) and runs fast eval on jobs split.
"""
import json, os, subprocess, sys, math, time

EXACT_PATH = '/Volumes/Code/jcc-ai/fast_battle/results_local/exact_stream.jsonl'
JOBS_PATH = '/Volumes/Code/jcc-ai/fast_battle/eval/jobs_flat.jsonl'
BIN = '/root/fast_battle/bin/sim_fast_cli'
REMOTE = True

# Parameter grid: (env key, candidate values)
PARAMS = [
    ('FB_WINDUP_FRAC', [0.12, 0.2, 0.3, 0.4]),
    ('FB_CAST_LOCK', [0.25, 0.4, 0.6]),
    ('FB_MOVE_SCALE', [0.8, 1.0, 1.3, 1.6]),
    ('FB_AA_MANA_MULT', [0.8, 1.0, 1.3, 1.6]),
    ('FB_TANK_MANA_RATE', [0.015, 0.03, 0.05, 0.08]),
    ('FB_SKILL_SCALE', [0.8, 1.0, 1.25]),
    ('FB_TRAIT_SCALE', [0.7, 1.0, 1.4]),
    ('FB_FPS', [15.0, 20.0, 30.0]),
]

def run_remote_eval(env_overrides, tag):
    # Upload env json and run sim_fast via ssh on CPU 14
    env_json = json.dumps(env_overrides)
    cmd = f"FAST_DATA=/root/fast_battle/data/fast_data.json FB_PARAMS='{env_json}' taskset -c 14 {BIN} serve /root/fast_battle/results/jobs_flat.jsonl /root/fast_battle/results/calib_fast_{tag}.jsonl 1 14"
    subprocess.run(['ssh', 'root@47.116.29.218', cmd], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run(['scp', '-q', f'root@47.116.29.218:/root/fast_battle/results/calib_fast_{tag}.jsonl', f'/tmp/calib_fast_{tag}.jsonl'], check=True)
    out = {}
    for l in open(f'/tmp/calib_fast_{tag}.jsonl'):
        d = json.loads(l)
        out[d['id']] = (d['win'], d['margin'])
    return out

def load_exact():
    ex = {}
    for l in open(EXACT_PATH):
        d = json.loads(l)
        ex[d['id']] = (d['win'], d['margin'])
    return ex

def score(ex, fa, train_ids):
    # metric: direction agreement + 0.5 * pearson(margin) on training split
    xs=[]; ys=[]; agree=0; nt=0
    for k in train_ids:
        if k not in ex or k not in fa: continue
        ew, em = ex[k]; fw, fm = fa[k]
        xs.append(em); ys.append(fm)
        if abs(ew - 0.5) > 1e-9:
            nt += 1
            if (ew > 0.5) == (fw > 0.5): agree += 1
    mx = sum(xs)/len(xs); my = sum(ys)/len(ys)
    vx = sum((x-mx)**2 for x in xs); vy = sum((y-my)**2 for y in ys)
    r = sum((x-mx)*(y-my) for x,y in zip(xs,ys)) / math.sqrt(max(vx*vy, 1e-12))
    ag = agree / max(1, nt)
    return ag + 0.6 * r, ag, r

def main():
    ex = load_exact()
    all_ids = []
    for l in open(JOBS_PATH):
        d = json.loads(l)
        pid = d['id']
        # group number from meta_NNN or spec
        if pid.startswith('meta_'):
            g = int(pid.split('_')[1].split('_')[0]) if '_' in pid else 0
            num = int(pid[5:8])
            train_ids_flag = (num % 2 == 0)  # interleaved split so both halves have all comps
        else:
            train_ids_flag = True
        if train_ids_flag: all_ids.append(pid)
    test_ids = []
    for l in open(JOBS_PATH):
        pid = json.loads(l)['id']
        if pid.startswith('meta_'):
            num = int(pid[5:8])
            if num % 2 == 1: test_ids.append(pid)

    # initialize with defaults matching engine.rs
    cur = {'FB_WINDUP_FRAC': 0.25, 'FB_CAST_LOCK': 0.35, 'FB_MOVE_SCALE': 1.0, 'FB_AA_MANA_MULT': 1.0, 'FB_TANK_MANA_RATE': 0.03, 'FB_SKILL_SCALE': 1.0, 'FB_TRAIT_SCALE': 1.0, 'FB_FPS': 20.0}
    fa = run_remote_eval(cur, 'base')
    best_s, ag, r = score(ex, fa, all_ids)
    print(f'INIT: train_obj={best_s:.4f} (agree={ag:.3f}, r={r:.3f})', flush=True)

    for rnd in range(2):
        for k, cands in PARAMS:
            best_v = cur[k]
            for v in cands:
                if v == cur[k]: continue
                trial = dict(cur); trial[k] = v
                fa = run_remote_eval(trial, f'{k}_{v}')
                s, ag, r = score(ex, fa, all_ids)
                if s > best_s + 1e-4:
                    best_s = s; best_v = v
            if best_v != cur[k]:
                cur[k] = best_v
                print(f'round {rnd} {k} -> {best_v}: train_obj={best_s:.4f}', flush=True)
        fa = run_remote_eval(cur, f'round{rnd}')
        _, ag_tr, r_tr = score(ex, fa, all_ids)
        _, ag_te, r_te = score(ex, fa, test_ids)
        print(f'END ROUND {rnd}: train agree={ag_tr:.3f} r={r_tr:.3f} | HELD-OUT test agree={ag_te:.3f} r={r_te:.3f}', flush=True)
    print('BEST PARAMS:', json.dumps(cur), flush=True)
    json.dump(cur, open('/Volumes/Code/jcc-ai/fast_battle/results_local/calib_best_params.json', 'w'), indent=2)

if __name__ == '__main__':
    main()
