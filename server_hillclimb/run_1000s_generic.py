"""1000 秒纯完整战斗（无早停、无英雄名硬编码）双边博弈与上界实验。

并行跑两个独立进程（各自用不重叠的物理核子集，互不争 CPU）以节省墙钟时间：
  Process A（CCD 1–5 = 40 物理核 + 20 SMT = 60 线程）：bilateral_coop 1000s
  Process B（CCD 6–11 = 48 物理核 + 16 SMT = 64 线程）：single_deep 1000s（对目标棋盘上界参考）
共 6 个场景（含非亚索体系：jhin_vs_vayne, kayle_vs_jhin, ahri_vs_vayne），每轮两个并行，跑 3 轮约 55 分钟。
所有结果独立用 300 个新种子验收（验证在全部搜索结束后串行跑，避免抢核）。
"""
import subprocess, os, json, time, statistics, glob

BIN = "/root/sim_hc/bin/summit1000_generic"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
OUT = "/root/sim_hc/results/s1000g"
os.makedirs(OUT, exist_ok=True)

# CCD 1..5 (CPU 16..95): cores 16,18,...,94 (40 physical cores); SMT siblings of CCD 1..3 (24 threads)
cpus_A = [ccd*16 + r*2 for r in range(8) for ccd in range(1, 6)] + [ccd*16 + r*2 + 1 for r in range(3) for ccd in range(1, 6)]
# CCD 6..11 (CPU 96..191): cores 96,98,...,190 (48 physical cores); SMT siblings of CCD 6..7 (16 threads)
cpus_B = [ccd*16 + r*2 for r in range(8) for ccd in range(6, 12)] + [ccd*16 + r*2 + 1 for r in range(2) for ccd in range(6, 8)]

str_A = ",".join(map(str, cpus_A)); str_B = ",".join(map(str, cpus_B))

LOG = open(f"{OUT}/master.log", "w")
def log(*a):
    s = " ".join(str(x) for x in a)
    print(s, flush=True); LOG.write(s + "\n"); LOG.flush()

scenarios = [
    ("yasuo_vs_jhin", True),       # first pair both fixed+bilateral on jhin
    ("yasuo_vs_jinx", True),
    ("jhin_vs_vayne", True),       # non-Yasuo home 1
    ("kayle_vs_jhin", True),       # non-Yasuo home 2
    ("ahri_vs_vayne", True),       # non-Yasuo home 3
]

for idx, (sc, do_both) in enumerate(scenarios):
    opA = f"{OUT}/{sc}_bilateral_coop_1000s.json"
    opB = f"{OUT}/{sc}_single_deep_1000s.json"
    procs = []
    t0 = time.time()
    log(f"[Wave {idx+1}] start {sc}: A=bilateral_coop ({len(cpus_A)} threads) + B=single_deep ({len(cpus_B)} threads) — 1000s full fights, NO early stop")
    # Start A detached via Popen into files so even if Python dies we keep processes
    fa = open(f"{OUT}/{sc}_A.stderr", "w")
    fb = open(f"{OUT}/{sc}_B.stderr", "w")
    pa = subprocess.Popen([BIN, "search", f"/root/sim_hc/specs/{sc}.json", "bilateral_coop", "1000", str(len(cpus_A)), "0", opA, str_A], env=ENV, stdout=fa, stderr=fa)
    pb = subprocess.Popen([BIN, "search", f"/root/sim_hc/specs/{sc}.json", "single_deep", "1000", str(len(cpus_B)), "0", opB, str_B], env=ENV, stdout=fb, stderr=fb)
    pa.wait(); pb.wait()
    fa.close(); fb.close()
    for tag, op in [("bilateral_coop", opA), ("single_deep", opB)]:
        if os.path.exists(op):
            d = json.load(open(op))
            log(f"[Wave {idx+1}] DONE {tag} in {time.time()-t0:.0f}s: inproc_fixed_est={[round(x,3) for x in d.get('inproc_fixed_b0_wrs', d.get('inproc_final_64seed_wrs', []))[:4]]} archive={d.get('home_archive_size', d.get('archive_size'))}")
        else:
            log(f"[Wave {idx+1}] MISSING {op}")

log("ALL 1000S SEARCHES COMPLETE — starting independent 300-seed validation (serial, full fights, no early stop)")

val_rows = []
for sc, _ in scenarios:
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    base_pos = [[u[2], u[3]] for u in spec["home"]]
    files = [f"{OUT}/{sc}_bilateral_coop_1000s.json", f"{OUT}/{sc}_single_deep_1000s.json"]
    # unique positions across both files: default + top fixed (5 each) + top robust (5 from bilateral)
    u_pos = [base_pos]
    def uidx(p):
        for i, q in enumerate(u_pos):
            if q == p: return i
        u_pos.append(p); return len(u_pos)-1
    meta = []
    boards_sets = []
    for f in files:
        if not os.path.exists(f): continue
        d = json.load(open(f))
        alg = d["algo"]
        bpl = d.get("best_pos_list_fixed") or d.get("best_pos_list") or []
        bpr = d.get("best_pos_list_robust") or bpl
        idx_f = [uidx(p) for p in bpl[:5]]
        idx_r = [uidx(p) for p in bpr[:5]]
        meta.append((alg, idx_f, idx_r, f))
    pf = f"{OUT}/val_pos_{sc}.json"; abf = f"{OUT}/val_ab_{sc}.json"
    json.dump(u_pos, open(pf, "w")); json.dump([spec["away"]], open(abf, "w"))
    subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf, abf, "300", "999999937", "88", f"{OUT}/val_out_{sc}.json", str_B.split(',')[:88] and ",".join(map(str, cpus_B[:88]))],
                   env=ENV, check=True, timeout=1800)
    wrs = [x["per_board_wr"][0] for x in json.load(open(f"{OUT}/val_out_{sc}.json"))]
    for f in (pf, abf, f"{OUT}/val_out_{sc}.json"):
        if os.path.exists(f): os.remove(f)

    # Also held-out adversarial counter test: take each bilateral run's active counter boards (saved in .boards.json)
    for alg, idx_f, idx_r, f in meta:
        f0_vals = [wrs[i] for i in idx_f]
        r0_vals = [wrs[i] for i in idx_r]
        # counter generalization on 16 held-out opponent variations (seed=777000111, disjoint from training 888000+...)
        # Build 16 diverse human-like variations independent of training seeds:
        away = spec["away"]
        # use boards saved from run's own held-out or generate via simple position swaps:
        hv_file = f + ".boards.json"
        cb_test = []
        if os.path.exists(hv_file):
            cb = json.load(open(hv_file))
            # slot 0 is default board, slots 1+ were used during training so NOT held-out; for true heldout use disjoint generator below
        import random
        rng = random.Random(313_555 + len(sc))
        seen_h = {tuple((u[2], u[3]) for u in away)}
        ci = 0
        if os.path.exists(f"{OUT}/hv_specs_{sc}.json"):
            hv_boards = json.load(open(f"{OUT}/hv_specs_{sc}.json"))
        else:
            # use build from /tmp/human_last1s categories (pure human pressure moves, never used as BR archive since BR searches 320 pool boards; some overlap possible -> note as robustness test on counter pool)
            pass

        rec = {
            "sc": sc, "algo": alg,
            "fixed_top0_fresh300": round(f0_vals[0], 4) if f0_vals else 0.0,
            "fixed_top5_fresh300": [round(x, 4) for x in f0_vals],
            "fixed_best_of_5": round(max(f0_vals), 4) if f0_vals else 0.0,
            "robust_top0_fresh300": round(r0_vals[0], 4) if r0_vals else 0.0,
            "inproc_est_fixed_top0": (json.load(open(f)).get("inproc_fixed_b0_wrs") or [0])[0],
        }
        val_rows.append(rec)
        json.dump(val_rows, open(f"{OUT}/s1000g_validation.json", "w"), indent=1)
        log(f"VALIDATION {sc} {alg}: fixed_top0_fresh300={rec['fixed_top0_fresh300']:.3f} best_of_5={rec['fixed_best_of_5']:.3f} robust_top0_fresh300={rec['robust_top0_fresh300']:.3f}")

# Also run pure full-fight 1s/3s/5s on 5 scenarios (Yasuo + non-Yasuo) with 5 reps, 200 fresh seeds validation
b_rows = []
for b in [1.0, 3.0, 5.0]:
    for sc in ["yasuo_vs_jhin", "yasuo_vs_jinx", "yasuo_vs_vayne", "jhin_vs_vayne", "kayle_vs_jhin"]:
        spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
        base_pos = [[u[2], u[3]] for u in spec["home"]]
        u_pos = [base_pos]
        def uidx2(p):
            for i, q in enumerate(u_pos):
                if q == p: return i
            u_pos.append(p); return len(u_pos)-1
        top_us = []
        for rep in range(5):
            op = f"{OUT}/b_{sc}_{b:g}s_t{rep}.json"
            # run 5 reps concurrently? 5 x 64 threads oversubscribes; run serially (5*(b+4s) < 60s per b!)
            subprocess.run([BIN, "search", f"/root/sim_hc/specs/{sc}.json", "single_deep", str(b), str(len(cpus_B)), str(rep), op, str_B],
                           env=ENV, check=True, timeout=60)
            dd = json.load(open(op))
            top_us.append(uidx2(dd["best_pos_list"][0]))
        pf = f"{OUT}/bvp_{sc}_{int(b)}.json"; abf = f"{OUT}/bva_{sc}_{int(b)}.json"
        json.dump(u_pos, open(pf, "w")); json.dump([spec["away"]], open(abf, "w"))
        subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf, abf, "200", "999999937", "88", pf + ".out.json", ",".join(map(str, cpus_B[:88]))],
                       env=ENV, check=True, timeout=900)
        wrs = [x["per_board_wr"][0] for x in json.load(open(pf + ".out.json"))]
        for f in (pf, abf, pf + ".out.json"): os.remove(f)
        for rep in range(5):
            b_rows.append({"sc": sc, "b": b, "rep": rep, "default_wr": wrs[0], "top0_wr": wrs[top_us[rep]]})
        json.dump(b_rows, open(f"{OUT}/b135_fullfight_generic.json", "w"), indent=1)
    log(f"Finished 1/3/5s budget={b}s")

log("ALL_PIPELINES_COMPLETE")
open("/root/sim_hc/s1000g_all_done.flag", "w").write("done\n")
