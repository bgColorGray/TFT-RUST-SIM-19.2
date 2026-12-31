#!/usr/bin/env python3
"""Controlled A/B evaluation of sim_fast against exact EngineFight ground truth on EPYC (CPU 0-15).
Usage: python3 run_ab.py <tag> [extra_env_json]
"""
import json, subprocess, sys, math
from collections import defaultdict

EX688 = '/Volumes/Code/jcc-ai/fast_battle/results_local/exact_stream.jsonl'
EX832 = '/Volumes/Code/jcc-ai/fast_battle/results_local/pool_ranking_exact.jsonl'

def pearson(xs, ys):
    n = len(xs)
    if n < 2: return 0.0
    mx, my = sum(xs)/n, sum(ys)/n
    vx = sum((x-mx)**2 for x in xs); vy = sum((y-my)**2 for y in ys)
    if vx <= 1e-12 or vy <= 1e-12: return 0.0
    return sum((x-mx)*(y-my) for x,y in zip(xs,ys)) / math.sqrt(vx*vy)

def rankdata(vals):
    order = sorted(range(len(vals)), key=lambda i: vals[i])
    ranks = [0.0]*len(vals)
    i = 0
    while i < len(vals):
        j = i
        while j+1 < len(vals) and vals[order[j+1]] == vals[order[i]]: j += 1
        r = (i + j) / 2.0 + 1.0
        for k in range(i, j+1): ranks[order[k]] = r
        i = j + 1
    return ranks

def spearman(xs, ys):
    return pearson(rankdata(xs), rankdata(ys))

def load_map(p):
    out = {}
    for l in open(p):
        if l.strip():
            d = json.loads(l)
            out[d['id']] = d
    return out

EX_MAP_688 = load_map(EX688)
EX_MAP_832 = load_map(EX832)

def main():
    tag = sys.argv[1] if len(sys.argv) > 1 else 'run'
    env_json = sys.argv[2] if len(sys.argv) > 2 else ''
    env_export = f"export FB_PARAMS='{env_json}';" if env_json else ""
    remote_cmd = f"""set -e
export CARGO_HOME=/root/fast_battle/.cargo RUSTUP_HOME=/root/.rustup PATH=/root/.cargo/bin:$PATH CARGO_BUILD_JOBS=8 FAST_DATA=/root/fast_battle/data/fast_data.json
cd /root/fast_battle/sim_fast && taskset -c 0-15 env RUSTFLAGS="-C target-cpu=native" cargo build --release --bin sim_fast_cli > /root/fast_battle/ab_build.log 2>&1 || (grep -E '^error' -A 10 /root/fast_battle/ab_build.log && exit 1)
cp target/release/sim_fast_cli /root/fast_battle/bin/sim_fast_ab
{env_export}
cd /root/fast_battle
taskset -c 0-15 ./bin/sim_fast_ab serve results/jobs_flat.jsonl results/ab_{tag}_688.jsonl 2 0,2
taskset -c 0-15 ./bin/sim_fast_ab serve results/pool_ranking_jobs.jsonl results/ab_{tag}_832.jsonl 2 0,2
"""
    r = subprocess.run(['ssh', 'root@47.116.29.218', remote_cmd], capture_output=True, text=True)
    if r.returncode != 0:
        print(r.stdout[-3000:], r.stderr[-3000:])
        sys.exit(1)
    local_dir = '/Volumes/Code/jcc-ai/fast_battle/results_local'
    subprocess.run(['scp', '-q', f'root@47.116.29.218:/root/fast_battle/results/ab_{tag}_688.jsonl', f'root@47.116.29.218:/root/fast_battle/results/ab_{tag}_832.jsonl', local_dir], check=True)

    # Metrics on 688
    fa = load_map(f'{local_dir}/ab_{tag}_688.jsonl')
    ex = EX_MAP_688
    common = sorted(set(ex.keys()) & set(fa.keys()))
    ew = [ex[k]['win'] for k in common]; fw = [fa[k]['win'] for k in common]
    em = [ex[k]['margin'] for k in common]; fm = [fa[k]['margin'] for k in common]
    nt = [(a,b) for a,b in zip(ew,fw) if abs(a-0.5) > 1e-9]
    ag_nt = sum(1 for a,b in nt if (a > 0.5) == (b > 0.5)) / len(nt)
    ag_50 = sum(1 for a,b in zip(ew,fw) if (a >= 0.5) == (b >= 0.5)) / len(ew)
    mae = sum(abs(a-b) for a,b in zip(ew,fw)) / len(ew)
    mdiff = sum(b-a for a,b in zip(ew,fw)) / len(ew)
    # Also evaluate win_draw consistency (win_draw > 0.5 means not-losing)
    groups = defaultdict(list)
    for k in common: groups[k.rsplit('_p', 1)[0]].append(k)
    sps_m = []; sps_w = []; top1_win_or_eq = 0; ng = 0
    for g, ks in groups.items():
        emg = [ex[k]['margin'] for k in ks]; fmg = [fa[k]['margin'] for k in ks]
        ewg = [ex[k]['win'] for k in ks]; fwg = [fa[k]['win'] for k in ks]
        sps_m.append(spearman(emg, fmg)); sps_w.append(spearman(ewg, fwg))
        ex_best_w = max(ewg); fa_pick = max(range(len(ks)), key=lambda i: fw[i])
        if ewg[fa_pick] >= ex_best_w - 1e-6: top1_win_or_eq += 1
        ng += 1

    # Metrics on 832 pool ranking (26 groups x 32 positions)
    fa2 = load_map(f'{local_dir}/ab_{tag}_832.jsonl')
    ex2 = EX_MAP_832
    common2 = sorted(set(ex2.keys()) & set(fa2.keys()))
    ewm = [ex2[k]['win'] for k in common2]; fwm = [fa2[k]['win'] for k in common2]
    emm = [ex2[k]['margin'] for k in common2]; fmm = [fa2[k]['margin'] for k in common2]
    g2 = defaultdict(list)
    for k in common2: g2[k.rsplit('_p', 1)[0]].append(k)
    sp2_w = []; sp2_m = []; top3_hit = []; ndcg5 = []
    for g, ks in g2.items():
        if len(ks) < 10: continue
        ew_ = [ex2[k]['win'] for k in ks]; fw_ = [fa2[k]['win'] for k in ks]
        em_ = [ex2[k]['margin'] for k in ks]; fm_ = [fa2[k]['margin'] for k in ks]
        sp2_w.append(spearman(ew_, fw_)); sp2_m.append(spearman(em_, fm_))
        ex_r = sorted(range(len(ks)), key=lambda i: -(ew_[i]*10 + em_[i]))
        fa_r = sorted(range(len(ks)), key=lambda i: -(fw_[i]*10 + fm_[i]))
        top_ex = set(ex_r[:max(2, len(ks)//10)])
        top_fa = set(fa_r[:max(2, len(ks)//10)])
        top3_hit.append(1 if top_ex & top_fa else 0)
        # Top1 exact win achieved by fast's top pick:
        ndcg5.append(ew_[fa_r[0]] / max(max(ew_), 1e-6))

    print(f"[{tag}] 688组: 方向一致(非平局)={ag_nt:.3f} 二分类一致(win>=0.5)={ag_50:.3f} MAE={mae:.3f} 平均胜率差={mdiff:+.3f} Pearson(m)={pearson(em,fm):.3f} Spearman(m)={spearman(em,fm):.3f} | 组内SP(m)={sum(sps_m)/len(sps_m):.3f} 组内SP(w)={sum(sps_w)/len(sps_w):.3f}")
    print(f"[{tag}] 832摆位池: 全局Pearson(m)={pearson(emm,fmm):.3f} | 26组内平均SP(w)={sum(sp2_w)/len(sp2_w):.3f} SP(m)={sum(sp2_m)/len(sp2_m):.3f} Top10%命中交集={sum(top3_hit)/len(top3_hit):.3f} 粗筛首选精确胜率/最优胜率={sum(ndcg5)/len(ndcg5):.3f}")

if __name__ == '__main__':
    main()
