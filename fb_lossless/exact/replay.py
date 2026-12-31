"""Replay both search budgets against selected counterboards."""
import argparse
import hashlib
import json
from pathlib import Path
from validate import BASE, SPECS, RESULTS, run


def boards(search_dir):
    for path in sorted(search_dir.glob('*_1000.json')):
        scene = path.name.removesuffix('_1000.json')
        for budget in (10, 1000):
            d = json.loads((search_dir / f'{scene}_{budget}.json').read_text())
            spec = json.loads((SPECS / f'{scene}.json').read_text())
            for side, layout in [('home', d['best_pos_list'][0]), ('away', d['opponents'][1])]:
                assert len(layout) == len(spec[side]) == len(set(map(tuple, layout)))
                for unit, coord in zip(spec[side], layout):
                    unit[2:4] = coord
            yield f'{scene}_{budget}', (json.dumps(spec, separators=(',', ':')) + '\n').encode()


def prepare(search_dir):
    folder = BASE / 'work/replay'
    folder.mkdir(parents=True, exist_ok=True)
    for key, data in boards(search_dir):
        (folder / f'{key}.json').write_bytes(data)


def compare(names, cpu):
    receipt = {}
    folder = BASE / 'work/replay'
    for spec in sorted(folder.glob('*.json')):
        key = spec.stem
        outputs = {}
        for name in ['orig', *names]:
            target = RESULTS / f'replay-{key}-{name}.jsonl'
            run(cpu, name, 'verify', spec, 5, target, 'reuse')
            rows = [json.loads(x) for x in target.read_text().splitlines()]
            assert len(rows) == 5
            assert rows[0]['pos'] == [u[2]*7+u[3] for u in json.loads(spec.read_text())['home']]
            outputs[name] = hashlib.sha256(target.read_bytes()).hexdigest()
        if len(set(outputs.values())) != 1:
            raise ValueError((key, outputs))
        print(key, '5 OK', flush=True)
        receipt[key] = dict(inputs=hashlib.sha256(spec.read_bytes()).hexdigest(), outputs=outputs)
    assert len(receipt) == 10
    (RESULTS/'replay.json').write_text(json.dumps(receipt, indent=2)+'\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--prepare', type=Path)
    parser.add_argument('--compare', nargs='+')
    parser.add_argument('--cpu', type=int, default=12)
    args = parser.parse_args()
    if args.prepare:
        prepare(args.prepare)
    if args.compare:
        compare(args.compare, args.cpu)
