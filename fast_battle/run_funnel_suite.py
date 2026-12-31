#!/usr/bin/env python3
"""End-to-end Route D benchmark: Funnel Climb (Route C coarse screen + exact EngineFight Top-K verification)
vs Pure Exact Climb (all budget spent on exact EngineFight), at equal wall-clock budgets and CPU pinning.

Run on EPYC (Linux) under taskset for CPU isolation, e.g.:
  python3 run_funnel_suite.py --specs-dir /root/sim_hc/specs --cpus 0,2,4,6,8,10,12,14 --threads 8 --budgets 1,3,5 --repeats 3
"""
import argparse, json, os, statistics, subprocess, time
from collections import defaultdict

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--bin', default='/root/fast_battle/bin/route_d')
    ap.add_argument('--specs', default='yasuo_vs_viego,yasuo_vs_vayne,ahri_vs_jhin,yasuo_vs_jinx,yasuo_vs_kayle,yasuo_vs_jhin')
    ap.add_argument('--specs-dir', default='/root/sim_hc/specs')
    ap.add_argument('--budgets', default='1,3,5')
    ap.add_argument('--threads', type=int, default=8)
    ap.add_argument('--cpus', default='0,2,4,6,8,10,12,14')
    ap.add_argument('--topk', type=int, default=8)
    ap.add_argument('--val-seeds', type=int, default=32)
    ap.add_argument('--repeats', type=int, default=3)
    ap.add_argument('--out', default='/root/fast_battle/results/funnel_suite_out.jsonl')
    ap.add_argument('--extra-env', default='{}')
    args = ap.parse_args()

    env = dict(os.environ)
    env.setdefault('LD_PRELOAD', '/usr/lib/x86_64-linux-gnu/libjemalloc.so.2')
    env.setdefault('TFT_DATA', '/opt/jcc-sim/data')
    env.setdefault('FAST_DATA', '/root/fast_battle/data/fast_data.json')
    if args.extra_env and args.extra_env != '{}':
        env['FB_PARAMS'] = args.extra_env

    if os.path.exists(args.out):
        os.remove(args.out)

    specs = [s.strip() for s in args.specs.split(',') if s.strip()]
    budgets = [float(b) for b in args.budgets.split(',')]
    t_start = time.time()
    for spec in specs:
        spf = os.path.join(args.specs_dir, f'{spec}.json')
        if not os.path.exists(spf):
            spf = f'/root/fast_battle/results/{spec}.json'
        if not os.path.exists(spf):
            spf = f'/root/sim_hc/specs/{spec}.json'
        if not os.path.exists(spf):
            print(f'skip missing spec {spf}')
            continue
        for b in budgets:
            for algo in ['exact', 'funnel']:
                for r in range(1, args.repeats + 1):
                    cmd = ['taskset', '-c', args.cpus, args.bin, 'funnel_bench',
                           spf, str(b), str(args.threads), algo, str(args.topk),
                           args.cpus, str(args.val_seeds), args.out, str(r)]
                    subprocess.run(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True)

    rows = [json.loads(l) for l in open(args.out) if l.strip()]
    agg = defaultdict(list)
    for r in rows:
        key = (os.path.basename(r['spec']), r['budget_sec'], r['algo'])
        agg[key].append(r)

    summary = []
    print('\n=== Funnel (C+D) vs Pure Exact Climb Summary ===')
    print(f"{'scenario':18s} {'budget':>6s} {'exact pick1':>12s} {'funnel pick1':>13s} {'exact margin':>13s} {'funnel margin':>14s} {'exact_fights':>13s} {'coarse_fights':>14s}")
    for spec in specs:
        for b in budgets:
            e_rs = agg.get((f'{spec}.json', b, 'exact'), [])
            f_rs = agg.get((f'{spec}.json', b, 'funnel'), [])
            if not e_rs or not f_rs: continue
            ew = statistics.mean(x['pick1_win'] for x in e_rs)
            fw = statistics.mean(x['pick1_win'] for x in f_rs)
            em = statistics.mean(x['pick1_margin'] for x in e_rs)
            fm = statistics.mean(x['pick1_margin'] for x in f_rs)
            ef = statistics.mean(x['exact_fights'] for x in e_rs)
            ff = statistics.mean(x['exact_fights'] for x in f_rs)
            cf = statistics.mean(x['coarse_fights'] for x in f_rs)
            print(f"{spec:18s} {b:5.0f}s {ew:12.3f} {fw:13.3f} {em:13.3f} {fm:14.3f} {ef:13.0f} {cf:14.0f}")
            summary.append({'scenario': spec, 'budget': b, 'exact_win': ew, 'funnel_win': fw, 'exact_margin': em, 'funnel_margin': fm, 'exact_fights': ef, 'funnel_exact_fights': ff, 'coarse_fights': cf})

    json.dump(summary, open(args.out + '.summary.json', 'w'), indent=2)
    print(f'Total elapsed: {time.time() - t_start:.1f}s; summary written to {args.out}.summary.json')

if __name__ == '__main__':
    main()
