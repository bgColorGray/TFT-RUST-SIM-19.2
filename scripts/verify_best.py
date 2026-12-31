import sys, pathlib
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from paths import SIM_BIN, runtime_env
import json, subprocess, sys

from meta_boards import build_from_comp
d=json.load(open('exp_jhin_detail.json'))
best=d[0]
# find the top sim candidate
top=max(d, key=lambda x:x['sim_win_draw'])
lv, away_u, _, _ = build_from_comp('古典乐 烬')
hl, home_u, _, _ = build_from_comp('舞者 亚索')
h=[list(u) for u in home_u]
for k in range(8): h[k][2], h[k][3] = top['pos'][k]
# also 2nd best
top2=sorted(d, key=lambda x:-x['sim_win_draw'])[1]
h2=[list(u) for u in home_u]
for k in range(8): h2[k][2], h2[k][3] = top2['pos'][k]
jobs=[
    json.dumps({"id":"best_random50", "stage":4, "round":2, "home":h, "away":away_u, "home_level":hl, "away_level":lv, "seeds":300}),
    json.dumps({"id":"best_top50", "stage":4, "round":2, "home":h2, "away":away_u, "home_level":hl, "away_level":lv, "seeds":300}),
]
open('verify_best_in.jsonl','w').write("\n".join(jobs)+"\n")
subprocess.run([SIM_BIN,'verify_best_in.jsonl','verify_best_out.jsonl','10'],check=True)
for l in open('verify_best_out.jsonl'):
    print(json.loads(l))
