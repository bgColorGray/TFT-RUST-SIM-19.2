"""Summarize the fixed seven-unit diagnostic, matching by board, seed and HP."""
import json
import sys

rows = [json.loads(line) for line in sys.stdin]
cases = {}
for r in rows:
    key = (r['layout'], r['seed'], r['hp'], r['mode'], r['aug'])
    assert key not in cases and len(r['stats']) == 14
    cases[key] = r
assert len(cases) == 88
reference = {(p, 619000003 + i * 7919) for p in ('start', 'move_garen') for i in range(4)}
summary = []
for hp, mode, aug in sorted({k[2:] for k in cases}):
    assert {k[:2] for k in cases if k[2:] == (hp, mode, aug)} == reference
    pairs = [(cases[p, seed, hp, mode, aug], cases[p, seed, hp, 'base', ''])
             for p, seed in sorted(reference)]
    changed = sum(any(a[f] != b[f] for f in ('stats', 'win', 'seconds', 'init_hp'))
                  for a, b in pairs)
    summary.append(dict(hp=hp, mode=mode, augment=aug, pairs=len(pairs),
                        changed=changed, winner_changed=sum(a['win'] != b['win'] for a, b in pairs),
                        home_initial_hp=sorted({a['init_hp'][0] for a, _ in pairs})))
print(json.dumps(summary, indent=2))
