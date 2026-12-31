"""Measure label cost-quality tradeoff: how many simulator games to reach a good positioning solution?"""
import json, subprocess, time, random, os, math, sys
sys.path.insert(0, '/Volumes/Code/jcc-ai/scripts')
from meta_boards import build_from_comp
from paths import SIM_DIR, runtime_env

os.environ['TFT_DATA'] = str(SIM_DIR / 'data')
SIM_BIN = str(SIM_DIR / 'target/release/examples/fast_sim')

hl, home_u, _, _ = build_from_comp('舞者 亚索')
# 4 opponent configs: 古典乐 烬, 爵士乐 金克丝, 编舞师 阿狸, 花式射手 薇恩, each with 3 different opponent placements
away_comps = ['古典乐 烬', '爵士乐 金克丝', '编舞师 阿狸', '花式射手 薇恩']
scenarios = []
rng = random.Random(77)
for comp in away_comps:
    al, away_u, _, _ = build_from_comp(comp)
    for v in range(3):
        # opponent placement variant: mirror left-right, or shift carry
        away_v = [list(u) for u in away_u]
        if v == 1:
            # mirror columns around center 3: c -> 6-c for all away units
            for u in away_v: u[3] = 6 - u[3]
        elif v == 2:
            # shift away main carry to other corner
            away_v[1][3] = 1 if away_v[1][3] >= 3 else 5
        # baseline home pos in standard formula layout (home_u positions are row*7+col? check)
        bpos = [(u[2], u[3]) for u in home_u]
        scenarios.append({
            "sc_id": f"{comp}_v{v}",
            "comp": comp, "variant": v, "split": "val" if v == 2 else "train",
            "away": away_v, "away_level": al,
            "baseline_pos": bpos,
        })

# run expert_gen at two budgets to see label quality vs cost
for budget in [60, 150]:
    spec = {
        "threads": 8, "budget_cands": budget, "n_seeds_search": 3,
        "home": [[u[0], u[1], u[4]] for u in home_u],
        "carry_indices": [1, 2],
        "scenarios": scenarios,
    }
    sp = f'/Volumes/Code/jcc-ai/scripts/distill/spec_b{budget}.json'
    op = f'/Volumes/Code/jcc-ai/scripts/distill/out_b{budget}.jsonl'
    json.dump(spec, open(sp,'w'), ensure_ascii=False)
    t0 = time.time()
    subprocess.run([str(SIM_DIR / 'target/release/examples/expert_gen'), sp, op], check=True, env=runtime_env(), stderr=subprocess.DEVNULL)
    dt = time.time() - t0
    rows = [json.loads(l) for l in open(op)]
    print(f"\n=== budget={budget} candidates (seeds_s=3) | wall {dt:.1f}s ===")
    for r in rows:
        print(f"{r['sc_id']:20s}: expert_win={r['expert_win']:.2f} (wd {r['expert_win_draw']:.2f}, mg {r['expert_margin']:+.2f}) vs baseline_win={r['baseline_win']:.2f} | evals={r['n_evals']}")
