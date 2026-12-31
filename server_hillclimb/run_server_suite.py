#!/usr/bin/env python3
"""在 192 核 EPYC 服务器上执行完整压测套件（在服务器本地运行）。

环境默认使用优化后的 hillclimb_sysalloc（禁用 PoolAlloc + 线程本地动态 Name 消除全局写锁）+ jemalloc。
"""
import argparse
import json
import os
import signal
import subprocess
import time
from pathlib import Path

BIN = os.environ.get('HC_BIN', '/root/sim_hc/bin/hillclimb_sysalloc')
SPEC_DIR = Path('/root/sim_hc/specs')
OUT_DIR = Path('/root/sim_hc/results')

JE_ENV = {
    'LD_PRELOAD': '/usr/lib/x86_64-linux-gnu/libjemalloc.so.2',
    'MALLOC_CONF': 'dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always',
}


def rr_cpus(nt):
    """Round-robin over the 12 CCDs (each CCD = 16 logical CPUs: 16*k .. 16*k+15), physical cores first, then SMT siblings."""
    phys = []
    for r in range(8):
        for ccd in range(12):
            phys.append(ccd * 16 + r * 2)
    sibs = [x + 1 for x in phys]
    ordered = phys + sibs
    if nt <= 96:
        return ordered[:nt]
    return ordered[:nt]


def run_proc(args, env, timeout, tag=''):
    t0 = time.time()
    proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        # kill entire process group so no orphans survive
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        out, err = proc.communicate()
        return time.time() - t0, -9, out or '', (err or '') + '\n[TIMEOUT-KILLED]'
    return time.time() - t0, proc.returncode, out or '', err or ''


def machine_busy():
    ps = subprocess.run(['ps', '-eo', 'args'], capture_output=True, text=True).stdout
    foreign = [l for l in ps.splitlines()
               if ('eval_cands' in l or '/fast_sim serve' in l) and 'python' not in l and 'hillclimb' not in l]
    load = float(open('/proc/loadavg').read().split()[0])
    return len(foreign), load


def wait_clean(max_wait=600):
    t0 = time.time()
    while time.time() - t0 < max_wait:
        nf, ld = machine_busy()
        if nf == 0:
            return True
        print(f'  waiting clean window: foreign={nf} load={ld:.1f}', flush=True)
        time.sleep(10)
    return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--phase', default='all')  # all, peak, budget, refine
    ap.add_argument('--threads', type=int, default=96)
    ap.add_argument('--repeats', type=int, default=5)
    ap.add_argument('--scenarios', default='yasuo_vs_jhin,yasuo_vs_vayne,yasuo_vs_jinx')
    ap.add_argument('--algos', default='fast_climb,coord_multi,hybrid,multi_island,random_only')
    ap.add_argument('--rules', default='none,safe5')
    ap.add_argument('--budgets', default='1,3,5')
    ap.add_argument('--peak-sec', type=float, default=40.0)
    ap.add_argument('--val-seeds', type=int, default=200)
    args = ap.parse_args()

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, TFT_DATA='/root/sim_hc/src/data', **JE_ENV)
    cpus = ','.join(map(str, rr_cpus(args.threads)))

    def run_climb(sc, algo, budget, rep, rule, val_seeds, tag_prefix='bud'):
        op = OUT_DIR / f'{tag_prefix}_{sc}_{algo}_{rule}_{budget:g}s_r{rep}.json'
        dt, rc, out, err = run_proc(
            [BIN, 'climb', str(SPEC_DIR / f'{sc}.json'), algo, str(budget), str(args.threads),
             str(rep), rule, cpus, str(val_seeds), str(op)],
            env, timeout=budget + 240, tag=f'{sc}_{algo}_{budget}'
        )
        lines = [l for l in err.splitlines() if l.strip()][-2:]
        print(f'  {sc:18s} b={budget:4g}s {algo:13s} rule={rule:6s} r={rep}: rc={rc} ' + ' | '.join(lines), flush=True)
        if op.exists():
            d = json.load(open(op))
            v = d['validation']
            return {
                'scenario': sc, 'budget': budget, 'algo': algo, 'rule': rule, 'rep': rep, 'file': str(op),
                'actual_wall_ms': d['actual_search_wall_ms'], 'fights': d['search_fights'],
                'archive': d['search_info']['archive_size'],
                'val_default': v['baseline_default']['win_rate'],
                'val_mirror': v['baseline_mirror_x']['win_rate'],
                'top_wr': [v[f'top{k}']['win_rate'] for k in range(5) if f'top{k}' in v],
                'top_pos': [v[f'top{k}']['pos'] for k in range(5) if f'top{k}' in v],
            }
        return None

    manifest_path = OUT_DIR / 'suite_summary.json'
    manifest = json.load(open(manifest_path)) if manifest_path.exists() else {'runs': []}

    scenarios = args.scenarios.split(',')
    algos = args.algos.split(',')
    rules = args.rules.split(',')
    budgets = [float(x) for x in args.budgets.split(',')]

    if args.phase in ('all', 'peak'):
        wait_clean()
        print('=== PEAK REFERENCE (long-budget summit search) ===', flush=True)
        for sc in scenarios:
            for algo in ['fast_climb', 'hybrid']:
                r = run_climb(sc, algo, args.peak_sec, 0, 'safe5', max(args.val_seeds, 300), tag_prefix='peak')
                if r:
                    manifest['runs'].append(r)
                    json.dump(manifest, open(manifest_path, 'w'), indent=1)

    if args.phase in ('all', 'budget'):
        print('=== BUDGET SWEEP (1s / 3s / 5s, fresh-seed validation) ===', flush=True)
        wait_clean()
        jobs = []
        for b in budgets:
            for rep in range(args.repeats):
                for rl in rules:
                    for algo in algos:
                        for sc in scenarios:
                            jobs.append((sc, algo, b, rep, rl))
        for i, (sc, algo, b, rep, rl) in enumerate(jobs):
            nf, ld = machine_busy()
            if nf > 0 and i % 10 == 0:
                print(f'  [warn] foreign jobs running: {nf} (load={ld:.0f})', flush=True)
            r = run_climb(sc, algo, b, rep, rl, args.val_seeds, tag_prefix='bud')
            if r:
                manifest['runs'].append(r)
            if (i + 1) % 15 == 0:
                json.dump(manifest, open(manifest_path, 'w'), indent=1)
            time.sleep(0.5)
        json.dump(manifest, open(manifest_path, 'w'), indent=1)
        print('=== ALL DONE ===', flush=True)


if __name__ == '__main__':
    main()
