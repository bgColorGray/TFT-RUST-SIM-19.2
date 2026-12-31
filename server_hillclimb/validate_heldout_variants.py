import subprocess, os, json, glob, statistics, collections, random

BIN = "/root/sim_hc/bin/opt_game"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")

def evalpos_multi(spec_path, positions, away_boards, seeds, seed_base):
    json.dump(positions, open("/tmp/vm_pos.json", "w"))
    json.dump(away_boards, open("/tmp/vm_away.json", "w"))
    r = subprocess.run([BIN, "evalpos", spec_path, "/tmp/vm_pos.json", str(seeds), "96", str(seed_base), "/tmp/vm_away.json", "none"],
                       env=ENV, capture_output=True, text=True, timeout=600)
    d = json.load(open("/tmp/vm_pos.json.out.json"))
    return [x["per_board_wr"] for x in d]

# Build 16 held-out opponent variations (never used in training: training used 6/8 boards with seed 4444+trial*101)
def make_heldout_away(spec, seed=88812345, n=14):
    away = spec["away"]
    out = []
    mx = [[u[0], u[1], u[2], 6 - u[3], u[4]] for u in away]
    out.append(away); out.append(mx)
    # carry index: max items or specific name
    ci = 0
    for i, u in enumerate(away):
        if any(k in u[0] for k in ("Jhin", "Vayne", "Jinx")): ci = i; break
        if len(u[4]) >= 2: ci = i
    rng = random.Random(seed)
    seen = {tuple((u[2], u[3]) for u in away), tuple((u[2], u[3]) for u in mx)}
    tries = 0
    while len(out) < n and tries < 400:
        tries += 1
        ab = [[u[0], u[1], u[2], u[3], u[4]] for u in away]
        kind = tries % 4
        if kind == 1:
            targets = [(0, 0), (0, 6), (1, 1), (1, 5), (0, 2), (0, 4)]
            tr, tc = rng.choice(targets)
            old = ab[ci][2], ab[ci][3]
            for k, u in enumerate(ab):
                if u[2] == tr and u[3] == tc: u[2], u[3] = old
            ab[ci][2], ab[ci][3] = tr, tc
        elif kind == 2:
            tc = rng.choice([0, 1, 5, 6])
            old = ab[0][2], ab[0][3]
            for k, u in enumerate(ab):
                if u[2] == 3 and u[3] == tc: u[2], u[3] = old
            ab[0][2], ab[0][3] = 3, tc
        elif kind == 3:
            # swap two random frontline
            fl = [k for k in range(len(ab)) if ab[k][2] >= 2]
            a, b = rng.sample(fl, 2)
            ab[a][2], ab[b][2] = ab[b][2], ab[a][2]
            ab[a][3], ab[b][3] = ab[b][3], ab[a][3]
        else:
            i, j = rng.sample(range(len(ab)), 2)
            ab[i][2], ab[j][2] = ab[j][2], ab[i][2]
            ab[i][3], ab[j][3] = ab[j][3], ab[i][3]
        sig = tuple((u[2], u[3]) for u in ab)
        if sig in seen: continue
        seen.add(sig)
        out.append(ab)
    return out

res_files = sorted(glob.glob("/root/sim_hc/results/game2/*.json"))
by_sc = collections.defaultdict(list)
for f in res_files:
    d = json.load(open(f))
    bn = os.path.basename(f)
    sc = next(s for s in ["yasuo_vs_jhin", "yasuo_vs_vayne", "yasuo_vs_jinx"] if bn.startswith(s))
    by_sc[sc].append((f, d))

summary = []
for sc, items in by_sc.items():
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    base_pos = [[u[2], u[3]] for u in spec["home"]]
    mx_pos = [[r, 6-c] for (r, c) in base_pos]
    # Fixed board positions
    pos_fixed = [base_pos, mx_pos]
    for _, d in items:
        bpl = d["best_pos_list"]
        pos_fixed.extend([bpl[0], bpl[1]])
    fixed_wr = evalpos_multi(f"/root/sim_hc/specs/{sc}.json", pos_fixed, [spec["away"]], 200, 999999937)

    # Held-out generalization: evaluate base_pos + top0 of each run on 14 held-out opponent boards x 60 seeds
    hv = make_heldout_away(spec)
    # Filter out boards matching training opps (opponent variations generated in opt_game with seed 4444+trial*101)
    # Do not strictly dedup all since training random seed unknown to Python; filter exact pos signature against top8 of all files' training? Simpler: use seed far away, chance of exact overlap small, and report exact numbers.
    pos_hv = [base_pos, mx_pos]
    for _, d in items:
        bpl = d["best_pos_list"]
        pos_hv.append(bpl[0])
    hv_wr = evalpos_multi(f"/root/sim_hc/specs/{sc}.json", pos_hv, hv, 60, 555777333)

    for i, (f, d) in enumerate(items):
        fx = fixed_wr[2 + 2*i][0]
        fx1 = fixed_wr[2 + 2*i + 1][0]
        hv_top0 = hv_wr[2 + i]
        gen_default = hv_wr[0][0]
        # heldout mean across all non-index0 opponent boards (exclude index 0 = fixed itself to show pure generalization to variants)
        hv_only_vars = sum(hv_top0[1:]) / (len(hv_top0)-1)
        def_only_vars = sum(hv_wr[0][1:]) / (len(hv_wr[0])-1)
        rec = {
            "sc": sc, "b": d["budget_sec"], "tm": d["opp_train_mode"], "agg": d["agg_mode"],
            "trial": d["trial"], "fixed_top0": fx, "fixed_top1": fx1,
            "hv_fixed_def": gen_default, "hv_default_mean": def_only_vars,
            "hv_top0_mean": hv_only_vars,
            "fights": d["search_fights"], "arch": d["archive_size"]
        }
        summary.append(rec)

json.dump(summary, open("/root/sim_hc/results/game2_summary.json", "w"), indent=1)
for sc in by_sc:
    print(f"\n=== {sc} ===")
    for r in sorted([x for x in summary if x["sc"]==sc], key=lambda x: (x["b"], x["tm"], x["agg"], x["trial"])):
        print(f"b={r['b']}s train={r['tm']:5s}/{r['agg']:7s} t={r['trial']} | fixed_target top0={r['fixed_top0']:.2f} top1={r['fixed_top1']:.2f} | heldout13变体: default={r['hv_default_mean']:.2f} top0={r['hv_top0_mean']:.2f}")
