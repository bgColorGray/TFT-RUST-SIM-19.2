import json, subprocess, os, random, collections

BIN = "/root/sim_hc/bin/hillclimb_sysalloc"
env = dict(os.environ, TFT_DATA="/root/sim_hc/src/data", LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2", MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
cpus96 = ",".join(str(i) for i in range(0, 192, 2))

for sc in ["yasuo_vs_jhin", "yasuo_vs_vayne", "yasuo_vs_jinx"]:
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    hb = spec["home"]
    n = len(hb)
    def pos_of(units): return [[u[2], u[3]] for u in units]
    base = pos_of(hb)
    mx = [[r, 6-c] for (r, c) in base]
    groups = {"baseline": [base], "mirror_x": [mx]}
    # single unit moves (all 28 cells per unit)
    rng = random.Random(42)
    for i in range(n):
        ps = []
        used = set(tuple(x) for x in base)
        for r in range(4):
            for c in range(7):
                p = [list(x) for x in base]
                p[i] = [r, c]
                # allow swap-free: if target occupied skip
                dup = len(set((x[0], x[1]) for x in p)) < n
                if not dup: ps.append(p)
        groups[f"move_unit_{i}_{hb[i][0].replace('DA_','')}"] = ps
    # pure random 300
    cells = [(r, c) for r in range(4) for c in range(7)]
    groups["random_300"] = [ [list(x) for x in rng.sample(cells, n)] for _ in range(300) ]
    # semi-structured prior 300
    prior_ps = []
    for _ in range(300):
        pos = []
        u = set()
        for i in range(n):
            is_c = i in spec.get("carry_idx", [1,2])
            rows = [2,1,0,3] if is_c else [3,2,1,0]
            weights = [0.35,0.25,0.25,0.15] if is_c else [0.45,0.35,0.12,0.08]
            r = rng.choices(rows, weights)[0]
            c = rng.randint(0, 6)
            if (r,c) in u:
                opts = [(rr, cc) for rr in range(4) for cc in range(7) if (rr,cc) not in u]
                r, c = rng.choice(opts)
            u.add((r,c)); pos.append([r,c])
        prior_ps.append(pos)
    groups["prior_300"] = prior_ps

    all_p = []
    labels = []
    for g, ps in groups.items():
        for p in ps:
            all_p.append(p); labels.append(g)
    json.dump(all_p, open("/tmp/land_p.json", "w"))
    subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", "/tmp/land_p.json", "12", "96", cpus96, "777777", "none"],
                   env=env, check=True, capture_output=True)
    res = json.load(open("/tmp/evalpos_out.json"))
    by_g = collections.defaultdict(list)
    for r in res: by_g[labels[r["i"]]].append(r["win_rate"])
    print(f"\n===== {sc} ({spec['home_name']} vs {spec['away_name']}) =====")
    for g, vals in by_g.items():
        nz = sum(1 for v in vals if v > 0)
        ge50 = sum(1 for v in vals if v >= 0.5)
        ge95 = sum(1 for v in vals if v >= 0.95)
        mx_v = max(vals) if vals else 0
        print(f"  {g:28s}: n={len(vals):4d} 非零胜率={nz:3d} ({100*nz/max(1,len(vals)):5.1f}%) >=50%={ge50:3d} >=95%={ge95:3d} max={mx_v:.3f} mean={sum(vals)/max(1,len(vals)):.3f}")
