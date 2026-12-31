import json, random, time, sys
sys.path.insert(0, str(__import__('pathlib').Path(__file__).resolve().parent))
from paths import RESULTS_DIR
from meta_boards import build_from_comp
from hillclimb_exp import eval_batch, gen_random_pos, prior_pos

def run_random(home_name, opp_name, tag, threads=3, total_gens=28, pop_per_gen=20):
    hl, home_u, _, _ = build_from_comp(home_name)
    al, away_u, _, _ = build_from_comp(opp_name)
    default_pos = tuple((u[2], u[3]) for u in home_u)
    t0 = time.time()
    rng = random.Random(2002)
    archive = {}
    seen = {default_pos}
    init_pos = [default_pos] + [prior_pos(rng, home_u) for _ in range(39)]
    res = eval_batch(home_u, away_u, hl, al, init_pos, 12, 1_000_003, threads, '.', f"{tag}_rnd")
    for sc, wd, mg, pos, w, d in res: archive[pos] = (sc, wd, mg)
    seen.update(archive.keys())
    gen_stats = []
    b = max(archive.values(), key=lambda v: v[0])
    gen_stats.append({"gen":0, "evaluated": len(archive), "best_wd": b[1], "nonzero_count": sum(1 for v in archive.values() if v[1]>0)})
    print(f"[RND {tag}] gen 0: best_wd={b[1]:.3f} nonzero={gen_stats[0]['nonzero_count']}", flush=True)
    for g in range(1, total_gens+1):
        uniq=[]; s=set()
        tries = 0
        while len(uniq) < pop_per_gen and tries < 500:
            tries += 1
            p = prior_pos(rng, home_u)
            if p not in seen and p not in s: s.add(p); uniq.append(p)
        while len(uniq) < pop_per_gen:
            p = gen_random_pos(rng)
            if p not in seen and p not in s: seen.add(p); s.add(p); uniq.append(p)
        seen.update(s)
        res = eval_batch(home_u, away_u, hl, al, uniq, 12, 1_000_003, threads, '.', f"{tag}_rnd_g{g}")
        for sc, wd, mg, pos, w, d in res: archive[pos] = (sc, wd, mg)
        b = max(archive.values(), key=lambda v: v[0])
        nz = sum(1 for v in archive.values() if v[1] > 0)
        mean_top16 = statistics.mean(v[1] for v in sorted(archive.values(), key=lambda v:-v[0])[:16]) if nz else 0.0
        gen_stats.append({"gen": g, "evaluated": len(archive), "best_wd": b[1], "nonzero_count": nz, "mean_top16_wd": mean_top16})
        print(f"[RND {tag}] gen {g:2d} ({len(archive)} cands): best_wd={b[1]:.3f} mean_top16_wd={mean_top16:.3f} nonzero={nz}", flush=True)
    t_rnd = time.time() - t0
    top_rnd = [kv[0] for kv in sorted(archive.items(), key=lambda kv: -kv[1][0])[:5]]
    json.dump({"gen_stats": gen_stats, "top_pos": top_rnd, "time": t_rnd}, open(RESULTS_DIR / f"rnd_{tag}_result.json",'w'), indent=2)
    print(f"[RND {tag}] finished in {t_rnd:.0f}s", flush=True)

import statistics
if __name__ == '__main__':
    run_random(sys.argv[1], sys.argv[2], sys.argv[3], threads=4)
