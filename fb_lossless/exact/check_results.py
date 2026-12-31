"""Audit the retained receipts locally without running a simulation."""
import hashlib
import json
import math
from pathlib import Path

from validate import BASE, RESULTS, SAMPLE, N, SPECS
from replay import boards


def read(name):
    return json.loads((RESULTS / (name + '.json')).read_text())


def audit():
    baseline = read('verify_orig')
    assert baseline['inputs'] == {
        p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in SPECS.glob('*.json')
    }
    assert baseline['cases'] == N * len(baseline['inputs']) == 132
    assert baseline['fresh'] == len(SAMPLE) * N
    for name in ('orig', 'exact', 'extra'):
        receipt = read('verify_' + name)
        assert receipt['inputs'] == baseline['inputs']
        assert receipt['seed_base'] == baseline['seed_base']
        expected = {
            name + '_' + key.removeprefix('orig_'): value
            for key, value in baseline['fingerprints'].items()
        }
        assert receipt['fingerprints'] == expected
        for sc in SAMPLE:
            assert expected[name + '_' + sc + '_fresh.jsonl'] == expected[name + '_' + sc + '_reuse.jsonl']
    replay = read('replay')
    assert len(replay) == 10
    search = BASE.parents[1] / 'server_hillclimb/results_data/duel_v2'
    assert {key: hashlib.sha256(data).hexdigest() for key, data in boards(search)} == {
        key: row['inputs'] for key, row in replay.items()
    }
    for row in replay.values():
        assert set(row['outputs']) == {'orig', 'exact', 'extra'}
        assert len(set(row['outputs'].values())) == 1
    bench = read('bench_exact_extra')
    assert len(bench['runs']) == 18
    for metric in ['cpu', 'wall']:
        summary = bench[metric + '_rate']
        for name in ('exact','extra'):
            ratios = []
            for sc in SAMPLE:
                means = {}
                for variant in ['orig',name]:
                    rows = [x for x in bench['runs'] if x['scene']==sc and x['binary']==variant]
                    assert sorted(x['pair'] for x in rows)==[0,1]
                    assert all(x['done']==16 and x['threads']==1 for x in rows)
                    means[variant] = sum(x['fights_per_' + metric + '_s'] for x in rows)/len(rows)
                    assert means[variant] == summary['by_scene'][sc][variant]
                ratios.append(means[name]/means['orig'])
            assert math.isclose(math.prod(ratios)**(1/3),summary['geometric_speedup'][name])
        print(metric,summary)
    for sc in SAMPLE:
        rows = [r for r in bench['runs'] if r['scene'] == sc and r['binary'] == 'exact']
        budget = 10 / bench['wall_rate']['by_scene'][sc]['orig']
        setup = sum(r['setup'] for r in rows) / len(rows)
        loop = sum(r['loop'] for r in rows) / len(rows)
        print(f'{sc}: 100x wall budget {budget:.3f} ms, setup {setup:.3f} ms, '
              f'loop {loop:.3f} ms ({loop/budget:.2f}x budget)')


if __name__ == '__main__':
    audit()
