#!/usr/bin/env python3
"""Run on EPYC (taskset -c 0-15): optimize <=8 global parameters on smooth continuous
net-survival / margin residual with L2 regularization toward defaults.
Train: exact_stream (688) + close_exact (480). Validate: 3 real-climb candidate pools (independent seeds & positions).
"""
import json, math, os, subprocess, time

os.environ['FAST_DATA'] = '/root/fast_battle/data/fast_data.json'
os.environ['LD_PRELOAD'] = '/usr/lib/x86_64-linux-gnu/libjemalloc.so.2'
BIN = '/root/fast_battle/bin/sim_fast_cal2'

def load_ex(p):
    out = {}
    for l in open(p):
        if l.strip():
            d = json.loads(l)
            out[d['id']] = (d['win'], d['margin'])
    return out

ex_main = load_ex('/root/fast_battle/results/exact_stream.jsonl')
ex_close = load_ex('/root/fast_battle/results/close_exact.jsonl')
climb_files = ['climb_ahri_vs_jhin_exact.jsonl', 'climb_yasuo_vs_jinx_exact.jsonl', 'climb_yasuo_vs_viego_exact.jsonl']
ex_climb = {}
for cf in climb_files:
    for k, v in load_ex('/root/fast_battle/results/' + cf).items():
        ex_climb[k] = v

JOBS_A = '/root/fast_battle/results/jobs_flat.jsonl'
JOBS_B = '/root/fast_battle/results/close_positions.jsonl'
JOBS_C = [
    '/root/fast_battle/results/climb_ahri_vs_jhin_jobs.jsonl',
    '/root/fast_battle/results/climb_yasuo_vs_jinx_jobs.jsonl',
    '/root/fast_battle/results/climb_yasuo_vs_viego_jobs.jsonl',
]

def run(fjob, outp, params, threads='4'):
    env = dict(os.environ)
    env['FB_PARAMS'] = json.dumps(params)
    subprocess.run([BIN, 'serve', fjob, outp, threads, '0,2,4,6'], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    out = {}
    for l in open(outp):
        d = json.loads(l)
        out[d['id']] = (d['win'], d['margin'])
    return out

DEFAULTS = {
    'FB_FPS': 20.0,
    'FB_MOVE_SCALE': 1.0,
    'FB_CAST_LOCK': 0.35,
    'FB_WINDUP_FRAC': 0.25,  # not used now since windup decoupled
    'FB_AA_MANA_MULT': 1.0,
    'FB_SKILL_SCALE': 1.0,
    'FB_TRAIT_SCALE': 1.0,
    'FB_TANK_MANA_RATE': 0.03,
}
# Active 8 params (windup unused, replace with TGT_MODE kept discrete=0)
KEYS = ['FB_FPS', 'FB_MOVE_SCALE', 'FB_CAST_LOCK', 'FB_AA_MANA_MULT', 'FB_SKILL_SCALE', 'FB_TRAIT_SCALE', 'FB_TANK_MANA_RATE']

def cont_loss(fa, ex, weight=1.0):
    # Smooth continuous loss: Huber-like L1 on margin + L2 on win_draw difference (smooth w.r.t. parameters)
    l1 = 0.0; lw = 0.0; n = 0
    for k, (ew, em) in ex.items():
        if k not in fa: continue
        fw, fm = fa[k]
        d1 = fm - em
        l1 += math.sqrt(d1*d1 + 0.04)  # smooth L1 (pseudo-Huber)
        lw += (fw - ew)**2
        n += 1
    return (l1 / max(1, n) + 0.25 * (lw / max(1, n))) * weight, l1/max(1,n), math.sqrt(lw/max(1,n))

def reg_loss(params):
    # Penalty to keep params close to physical defaults (prevent degenerate speed/fps exploits)
    pen = 0.0
    for k, v in params.items():
        d = DEFAULTS[k]
        rel = (v - d) / max(d, 1e-6)
        pen += 0.08 * rel * rel
    return pen

def eval_all(p):
    fa_a = run(JOBS_A, '/root/fast_battle/results/_c8_a.jsonl', p)
    fa_b = run(JOBS_B, '/root/fast_battle/results/_c8_b.jsonl', p)
    fa_c = {}
    for cf, jf in zip(climb_files, JOBS_C):
        sub = run(jf, '/root/fast_battle/results/_c8_c.jsonl', p)
        for k, v in sub.items(): fa_c[k] = v
    return fa_a, fa_b, fa_c

def report(tag, p):
    fa_a, fa_b, fa_c = eval_all(p)
    _, m_a, r_a = cont_loss(fa_a, ex_main)
    _, m_b, r_b = cont_loss(fa_b, ex_close)
    _, m_c, r_c = cont_loss(fa_c, ex_climb)
    # Also compute climb-group ranking Spearman & Top-3 precision on 3 pools
    sp_list=[]; t3_list=[]
    for cf in climb_files:
        # map job order
        ex_sub = load_ex('/root/fast_battle/results/' + cf)
        ks = sorted(set(ex_sub.keys()) & set(fa_c.keys()))
        if len(ks) >= 5:
            em=[ex_sub[k][1] for k in ks]; fm=[fa_c[k][1] for k in ks]
            # spearman inline
            def sr(x, y):
                def rk(v):
                    o=sorted(range(len(v)), key=lambda i:v[i]); r=[0.0]*len(v); i=0
                    while i<len(v):
                        j=i
                        while j+1<len(v) and v[o[j+1]]==v[o[i]]: j+=1
                        for t in range(i,j+1): r[o[t]]=(i+j)/2+1
                        i=j+1
                    return r
                rx, ry = rk(x), rk(y)
                mx=sum(rx)/len(rx); my=sum(ry)/len(ry)
                num=sum((a-mx)*(b-my) for a,b in zip(rx,ry))
                den=math.sqrt(sum((a-mx)**2 for a in rx)*sum((b-my)**2 for b in ry))
                return num/den if den>1e-9 else 0.0
            sp_list.append(sr(em, fm))
            er=sorted(range(len(ks)), key=lambda i: -ex_sub[ks[i]][1])
            fr=sorted(range(len(ks)), key=lambda i: -fa_c[ks[i]][1])
            t3_list.append(1 if set(er[:3]) & set(fr[:3]) else 0)
    print(f"{tag:26s} | Train mMAE(a/b)={m_a:.3f}/{m_b:.3f} winRMSE={r_a:.3f}/{r_b:.3f} | CLIMB-VAL mMAE={m_c:.3f} winRMSE={r_c:.3f} SP(m)={sum(sp_list)/len(sp_list):.3f} Top3Hit={sum(t3_list)/len(t3_list):.2f}", flush=True)

if __name__ == '__main__':
    params = dict(DEFAULTS)
    report('INIT (defaults)', params)
    best_obj = -1e9
    # compute initial train objective
    def tr_obj(p):
        fa_a = run(JOBS_A, '/root/fast_battle/results/_t_a.jsonl', p, '6')
        fa_b = run(JOBS_B, '/root/fast_battle/results/_t_b.jsonl', p, '6')
        l_a, _, _ = cont_loss(fa_a, ex_main)
        l_b, _, _ = cont_loss(fa_b, ex_close)
        # weight close group higher because positioning value lives there
        return -(0.6 * l_a + 0.9 * l_b) - reg_loss(p)
    best_obj = tr_obj(params)
    grid = {
        'FB_SKILL_SCALE': [0.7, 0.85, 1.0, 1.15, 1.3],
        'FB_TRAIT_SCALE': [0.6, 0.8, 1.0, 1.2, 1.4],
        'FB_MOVE_SCALE': [0.7, 0.9, 1.1, 1.35],
        'FB_AA_MANA_MULT': [0.6, 0.8, 1.0, 1.2, 1.4],
        'FB_TANK_MANA_RATE': [0.01, 0.02, 0.035, 0.05],
        'FB_CAST_LOCK': [0.25, 0.4, 0.6, 0.85],
        'FB_FPS': [15.0, 20.0],
    }
    t0 = time.time()
    for rnd in range(2):
        for k, vals in grid.items():
            best_v = params[k]
            for v in vals:
                if v == params[k]: continue
                trial = dict(params); trial[k] = v
                obj = tr_obj(trial)
                if obj > best_obj + 1e-4:
                    best_obj = obj; best_v = v
            params[k] = best_v
        report(f'After round {rnd}', params)
    json.dump(params, open('/root/fast_battle/results/global8_params.json', 'w'), indent=2)
    print('Final params:', json.dumps(params), f'({time.time()-t0:.0f}s)', flush=True)
