"""Compare full-fight results and benchmark on the assigned Linux CPU pool."""
import argparse
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess

BASE = Path(__file__).resolve().parent
SPECS = BASE / 'specs'
if not SPECS.exists():
    SPECS = BASE.parents[1] / 'server_hillclimb' / 'specs'
RESULTS = BASE / 'results'
SAMPLE = ['yasuo_vs_jinx', 'yasuo_vs_jhin', 'ahri_vs_jhin']
N = 12
ENV = dict(os.environ, TFT_DATA=os.environ.get('TFT_DATA', '/opt/jcc-sim/data'),
           LD_PRELOAD='/usr/lib/x86_64-linux-gnu/libjemalloc.so.2', SEED_BASE='99000271')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(cpu, name, *args):
    assert cpu in range(0, 16, 2)
    cmd = ['taskset', '-c', str(cpu), str(BASE / 'bin' / name), *map(str, args)]
    p = subprocess.run(cmd, env=ENV, capture_output=True, text=True, timeout=300)
    if p.returncode:
        raise RuntimeError((cmd, p.stderr[-1500:]))
    return p.stdout


def verify(name, cpus):
    def execute(cpu, tasks):
        for scene, mode in tasks:
            key = f'{scene}_{mode}'
            out = RESULTS / f'{name}_{key}.jsonl'
            run(cpu, name, 'verify', SPECS / f'{scene}.json', N, out, mode)
            lines = [json.loads(row) for row in out.read_text().splitlines()]
            assert len(lines) == N
            spec = json.loads((SPECS / f'{scene}.json').read_text())
            for i, row in enumerate(lines):
                assert row['i'] == i and row['seed'] == 99000271 + 7919*i
                assert len(row['pos']) == len(set(row['pos'])) == len(spec['home'])
                assert all(0 <= x < 28 for x in row['pos'])
                assert json.loads(row['fp'])[4]
            if name != 'orig' or mode == 'fresh':
                gold = RESULTS / f'orig_{scene}_reuse.jsonl'
                if gold.read_bytes() != out.read_bytes():
                    pairs = zip(gold.read_text().splitlines(), out.read_text().splitlines())
                    mismatch = next((i for i, (a, b) in enumerate(pairs) if a != b), 'length')
                    raise ValueError(f'first mismatch {key} fight {mismatch}')
            print(name, key, N, 'OK', flush=True)
    # Fresh is a second check on the same cases, not additional independent seeds.
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(cpus)) as pool:
        for mode, scenes in [('reuse', sorted(p.stem for p in SPECS.glob('*.json'))), ('fresh', SAMPLE)]:
            tasks = [(s, mode) for s in scenes]
            futures = [pool.submit(execute, cpu, tasks[i::len(cpus)]) for i, cpu in enumerate(cpus)]
            for f in futures:
                f.result()
    detail = {p.name: digest(p) for p in sorted(RESULTS.glob(name + '_*_vs_*_*.jsonl'))}
    assert len(detail) == len(scenes_all()) + len(SAMPLE)
    return dict(binary=digest(BASE/'bin'/name), cases=N*len(scenes_all()), fresh=N*len(SAMPLE),
                seed_base=int(ENV['SEED_BASE']), fingerprints=detail,
                inputs={p.name: digest(p) for p in sorted(SPECS.glob('*.json'))})


def scenes_all():
    return list(SPECS.glob('*.json'))


def bench(names, cpu):
    variants = ['orig', *names]
    values = []
    for rep in range(2):
        for sc in SAMPLE:
            for variant in (variants if rep == 0 else variants[::-1]):
                stdout = run(cpu, variant, 'phases', SPECS / f'{sc}.json', 16, 1, cpu, 'reuse')
                print(sc, variant, stdout.strip(), flush=True)
                result, phases = stdout.strip().splitlines()
                def fields(line):
                    return {k: float(v.removesuffix('ms').removesuffix('s')) for k, v in
                            (x.split('=', 1) for x in line.split() if '=' in x and 'fresh=' not in x)}
                sample = dict(scene=sc, binary=variant, pair=rep, **fields(result), **fields(phases))
                assert sample['done'] == 16 and sample['threads'] == 1
                values.append(sample)

    def mean(sc, variant, key):
        return statistics.mean(x[key] for x in values if x['scene'] == sc and x['binary'] == variant)

    def summary(metric):
        stats = {sc: {v: mean(sc, v, metric) for v in variants} for sc in SAMPLE}
        ratios = {v: statistics.geometric_mean(s[v]/s['orig'] for s in stats.values()) for v in names}
        return dict(by_scene=stats, geometric_speedup=ratios)

    for sc in SAMPLE:
        assert len(set(x['game_sec'] for x in values if x['scene'] == sc)) == 1
    return dict(cpu=cpu, runs=values, cpu_rate=summary('fights_per_cpu_s'),
                wall_rate=summary('fights_per_wall_s'))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('action', choices=['verify', 'bench'])
    parser.add_argument('name', help='build name, or a comma-separated list of candidates for bench')
    parser.add_argument('--cpus', default='14')
    args = parser.parse_args()
    cpus = [int(x) for x in args.cpus.split(',')]
    assert set(cpus) <= set(range(0,16,2)) and len(cpus)==len(set(cpus))
    RESULTS.mkdir(exist_ok=True)
    if args.action == 'verify':
        data = verify(args.name, cpus)
    else:
        assert len(cpus) == 1
        names = args.name.split(',')
        for name in ['orig', *names]:
            receipt = json.loads((RESULTS/f'verify_{name}.json').read_text())
            assert digest(BASE/'bin'/name) == receipt['binary']
            assert receipt['inputs'] == {p.name: digest(p) for p in scenes_all()}
        data = bench(names, cpus[0])
        print(data['cpu_rate'], data['wall_rate'])
    out = RESULTS / f"{args.action}_{args.name.replace(',', '_')}.json"
    out.write_text(json.dumps(data, indent=2)+'\n')
