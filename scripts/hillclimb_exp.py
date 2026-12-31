import json, random, subprocess, time, sys, os, statistics
sys.path.insert(0, str(__import__('pathlib').Path(__file__).resolve().parent))
from paths import SIM_BIN, runtime_env, RESULTS_DIR
from meta_boards import build_from_comp

BIN = SIM_BIN


def prior_pos(rng, home_u):
    all_cells = [(r,c) for r in range(4) for c in range(7)]
    if rng.random() < 0.25:
        return tuple(rng.sample(all_cells, 8))
    # structured: front row tanks/melee, carries on flanks or front
    pos=[]; used=set()
    for i in range(8):
        u = home_u[i][0]
        if u in ('DA_Yasuo19','DA_Yone19'):
            for _ in range(100):
                r = rng.choices([3,2,1,0],[35,30,15,20])[0]
                c = rng.choice([0,1,2,3,4,5,6])
                if (r,c) not in used: break
        elif u in ('DA_KSante19','DA_Briar19','DA_Viego19'):
            for _ in range(100):
                r = rng.choices([3,2,1,0],[60,30,5,5])[0]
                c = rng.randint(0,6)
                if (r,c) not in used: break
        else:
            for _ in range(100):
                r = rng.choices([3,2,1,0],[25,30,20,25])[0]
                c = rng.randint(0,6)
                if (r,c) not in used: break
        used.add((r,c)); pos.append((r,c))
    return tuple(pos)

def gen_random_pos(rng):
    cells = [(r,c) for r in range(4) for c in range(7)]
    return tuple(rng.sample(cells, 8))

def mutate(pos, rng, mode):
    p = list(pos)
    used = set(p)
    def free_cell(near=None):
        if near is not None and rng.random() < 0.6:
            # adjacent-ish move
            dr = rng.choice([-1,0,1]); dc = rng.choice([-2,-1,1,2])
            r,c = near[0]+dr, max(0, min(6, near[1]+dc))
            if 0<=r<4 and (r,c) not in used: return (r,c)
        return (rng.randint(0,3), rng.randint(0,6))
    if mode == 'swap':
        i, j = rng.sample(range(8), 2)
        p[i], p[j] = p[j], p[i]
    elif mode == 'move1':
        i = rng.randrange(8)
        old = p[i]; used.discard(old)
        while True:
            c = free_cell(old)
            if c not in used: p[i] = c; used.add(c); break
    elif mode == 'move2':
        for _ in range(2):
            i = rng.randrange(8)
            used.discard(p[i])
            while True:
                c = free_cell(p[i])
                if c not in used: p[i] = c; used.add(c); break
    elif mode == 'bigjump':
        # keep 2-3 units, re-place the rest
        keep = rng.sample(range(8), rng.choice([2,3,4]))
        newp = [None]*8
        u2 = set()
        for k in keep: newp[k]=p[k]; u2.add(p[k])
        for i in range(8):
            if newp[i] is None:
                while True:
                    c = (rng.randint(0,3), rng.randint(0,6))
                    if c not in u2: newp[i]=c; u2.add(c); break
        p = newp
    elif mode == 'carry_shuffle':
        # re-place 2 main carries (indices given by caller convention: pass carry indices in tuple? handled by caller)
        pass
    return tuple(p)

def mutate_with_carries(pos, rng, carry_idx):
    mode = rng.choices(['move1','swap','move2','bigjump','carry'], [30,20,20,15,15])[0]
    if mode != 'carry':
        return mutate(pos, rng, mode)
    p = list(pos)
    # swap a carry with another position OR move carry to a strategic hex
    c1 = rng.choice(carry_idx)
    strat = [(3,c) for c in range(7)] + [(2,c) for c in [0,1,5,6]] + [(0,c) for c in range(7)] + [(1,c) for c in range(7)]
    used = set(p)
    for _ in range(30):
        cell = rng.choice(strat)
        if cell not in used or cell == p[c1]:
            old = p[c1]; p[c1] = cell; break
    return tuple(p)

def crossover(a, b, rng):
    mask = [rng.random() < 0.5 for _ in range(8)]
    res = [None]*8
    used = set()
    for i in range(8):
        if mask[i] and a[i] not in used:
            res[i] = a[i]; used.add(a[i])
    for i in range(8):
        if res[i] is None and b[i] not in used:
            res[i] = b[i]; used.add(b[i])
    allc = [(r,c) for r in range(4) for c in range(7) if (r,c) not in used]
    rng.shuffle(allc)
    for i in range(8):
        if res[i] is None: res[i] = allc.pop()
    return tuple(res)

def eval_batch(base_home, away_u, hl, al, pos_list, n_seeds, seed_base, threads, workdir, tag):
    jobs = []
    for k, pos in enumerate(pos_list):
        h = [list(u) for u in base_home]
        for i in range(8): h[i][2], h[i][3] = pos[i]
        jobs.append(json.dumps({"id": f"item_{k}", "stage":4, "round":2, "home":h, "away":away_u, "home_level":hl, "away_level":al, "seeds": n_seeds, "seed_base": seed_base}))
    bdir = RESULTS_DIR / "batches"; bdir.mkdir(parents=True, exist_ok=True)
    in_p = str(bdir / f"{tag}_in.jsonl"); out_p = str(bdir / f"{tag}_out.jsonl")
    open(in_p,'w').write("\n".join(jobs)+"\n")
    subprocess.run([BIN, in_p, out_p, str(threads)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=runtime_env())
    res = {}
    for l in open(out_p):
        d = json.loads(l); res[d['id']] = d
    out = []
    for k in range(len(pos_list)):
        r = res[f"item_{k}"]; pos = pos_list[k]
        # score: win_draw in [0,1], tiebreak by surviving margin (-0.05..0.05 scaled small) so 0% lands climb by opponent's remaining units
        score = r['win_draw'] + 0.04 * r['margin']
        out.append((score, r['win_draw'], r['margin'], pos, r['wins'], r['draws']))
    return out

def run_exp(home_name, opp_name, tag, threads=4, total_gens=28, pop_per_gen=20):
    hl, home_u, _, _ = build_from_comp(home_name)
    al, away_u, _, _ = build_from_comp(opp_name)
    carry_idx = [i for i,u in enumerate(home_u) if u[0] in ('DA_Yasuo19','DA_Yone19','DA_Ahri19','DA_Mel19')]
    if not carry_idx: carry_idx = [0,1]
    workdir = '.'
    default_pos = tuple((u[2], u[3]) for u in home_u)

    # --- 1. Hill-climb (multi-island elite pool, 10 islands via diversity) ---
    t0 = time.time()
    rng = random.Random(1001)
    archive = {}  # pos -> best (score, win_draw, margin)
    gen_stats = []
    # initial 20: default + 19 random
    init_pos = [default_pos] + [prior_pos(rng, home_u) for _ in range(39)]
    res = eval_batch(home_u, away_u, hl, al, init_pos, 12, 1_000_003, threads, workdir, f"{tag}_hc")
    for sc, wd, mg, pos, w, d in res: archive[pos] = (sc, wd, mg)
    best_init = max(archive.values())
    gen_stats.append({"gen":0, "evaluated": len(archive), "best_score": best_init[0], "best_wd": best_init[1], "nonzero_count": sum(1 for v in archive.values() if v[1]>0)})
    for g in range(1, total_gens+1):
        elites = sorted(archive.items(), key=lambda kv: -kv[1][0])
        # take top-K diverse parents (top 16)
        parents = [kv[0] for kv in elites[:16]]
        if len(parents) < 2: parents = parents + [gen_random_pos(rng) for _ in range(4)]
        batch = []
        seen_b = set()
        # exploitation: mutations of parents
        for k in range(14):
            p = rng.choice(parents)
            batch.append(mutate_with_carries(p, rng, carry_idx))
        # recombination: 3 crossovers of top parents
        for k in range(3):
            a, b = rng.sample(parents, 2)
            batch.append(crossover(a, b, rng))
        # exploration: 3 fresh random / big jump from best
        for k in range(3):
            if k == 0 and parents:
                batch.append(mutate(parents[0], rng, 'bigjump'))
            else:
                batch.append(prior_pos(rng, home_u))
        # dedupe within batch and against archive where possible
        uniq = []; s = set()
        for p in batch:
            if p not in s: s.add(p); uniq.append(p)
        tries = 0
        while len(uniq) < pop_per_gen and tries < 500:
            tries += 1
            p = prior_pos(rng, home_u)
            if p not in s: s.add(p); uniq.append(p)
        while len(uniq) < pop_per_gen:
            uniq.append(gen_random_pos(rng))
        res = eval_batch(home_u, away_u, hl, al, uniq[:pop_per_gen], 12, 1_000_003, threads, workdir, f"{tag}_hc_g{g}")
        for sc, wd, mg, pos, w, d in res: archive[pos] = (sc, wd, mg)
        best = max(archive.values(), key=lambda v: v[0])
        nz = sum(1 for v in archive.values() if v[1] > 0)
        mean_top16 = statistics.mean(v[1] for v in sorted(archive.values(), key=lambda v:-v[0])[:16])
        gen_stats.append({"gen": g, "evaluated": len(archive), "best_score": best[0], "best_wd": best[1], "nonzero_count": nz, "mean_top16_wd": mean_top16})
        print(f"[HC {tag}] gen {g:2d} ({len(archive)} cands): best_wd={best[1]:.3f} mean_top16_wd={mean_top16:.3f} nonzero={nz}", flush=True)
    t_hc = time.time() - t0

    # Select top-5 distinct positions by archive score for validation
    top_hc = [kv[0] for kv in sorted(archive.items(), key=lambda kv: -kv[1][0])[:5]]
    json.dump({"gen_stats": gen_stats, "top_pos": top_hc, "time": t_hc}, open(RESULTS_DIR / f"hc_{tag}_result.json",'w'), indent=2)
    print(f"[HC {tag}] finished in {t_hc:.0f}s", flush=True)

if __name__ == '__main__':
    home = sys.argv[1]; opp = sys.argv[2]; tag = sys.argv[3]
    run_exp(home, opp, tag, threads=4)
