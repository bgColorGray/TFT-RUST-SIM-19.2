import subprocess, os, json, time, statistics, glob

BIN = "/root/sim_hc/bin/summit1000"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
OUT = "/root/sim_hc/results/s1000"
phys = [ccd*16 + r*2 for r in range(8) for ccd in range(1, 12)]
sibs = [p + 1 for p in phys]
cpu_list = phys + sibs[:40]
cpus = ",".join(map(str, cpu_list))
threads = len(cpu_list)  # 128

LOG = open(f"{OUT}/continue.log", "w")
def log(*a):
    s = " ".join(str(x) for x in a)
    print(s, flush=True); LOG.write(s + "\n"); LOG.flush()

# 1. Wait for the currently running first 1000s job (bilateral_deep on yasuo_vs_jhin t=0) to finish
op1 = f"{OUT}/yasuo_vs_jhin_bilateral_deep_1000s_t0.json"
while not os.path.exists(op1):
    time.sleep(10)
log("First job (jhin bilateral_deep 1000s) finished.")

# 2. Remaining 1000s jobs: jhin single_deep (pure fixed-target upper bound), jinx bilateral_deep, vayne bilateral_deep
jobs1000 = [
    ("yasuo_vs_jhin", "single_deep", 1000.0, 0),
    ("yasuo_vs_jinx", "bilateral_deep", 1000.0, 0),
    ("yasuo_vs_vayne", "bilateral_deep", 1000.0, 0),
]
for sc, algo, b, t in jobs1000:
    op = f"{OUT}/{sc}_{algo}_{int(b)}s_t{t}.json"
    if os.path.exists(op): continue
    r = subprocess.run([BIN, "search", f"/root/sim_hc/specs/{sc}.json", algo, str(b), str(threads), str(t), op, cpus],
                       env=ENV, capture_output=True, text=True, timeout=b + 500)
    if os.path.exists(op):
        d = json.load(open(op))
        log(f"1000s RESULT {sc} {algo}: inproc_fixed={d.get('inproc_fixed_b0_wrs', d.get('inproc_final_64seed_wrs'))[:3]}")
    else:
        log(f"1000s FAIL {sc} {algo}: {r.stderr[-300:]}")

# 3. Independent validation of all 1000s results on >=300 FRESH seeds (seed_base=999999937, full fights no early stop)
val_summary = []
for op in sorted(glob.glob(f"{OUT}/*_1000s_t*.json")):
    d = json.load(open(op))
    sc = "yasuo_vs_jhin" if "jhin" in op else ("yasuo_vs_jinx" if "jinx" in op else "yasuo_vs_vayne")
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    base_pos = [[u[2], u[3]] for u in spec["home"]]
    pos_list = [base_pos]
    fixed_top = d.get("best_pos_list") or d.get("best_pos_list_fixed") or []
    rob_top = d.get("best_pos_list_robust") or []
    for p in fixed_top[:5] + rob_top[:5]:
        pos_list.append(p)
    # run evalpos on default opponent board with 300 seeds
    pf = op + ".valpos.json"
    abf = op + ".valab.json"
    json.dump(pos_list, open(pf, "w")); json.dump([spec["away"]], open(abf, "w"))
    subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf, abf, "300", "999999937", "128", op + ".valout.json", cpus],
                   env=ENV, check=True, timeout=900)
    w = [x["per_board_wr"][0] for x in json.load(open(op + ".valout.json"))]
    fixed_vals = w[1:6]
    rob_vals = w[6:11]
    # Also evaluate top robust candidates on their active counter boards (from .boards.json) with 60 seeds each
    cb_w = None
    cb_file = op + ".boards.json"
    if os.path.exists(cb_file):
        cb_boards = json.load(open(cb_file))[1:11]  # active counter boards (exclude index 0 = default)
        if cb_boards and rob_top:
            p_r = [rob_top[0], fixed_top[0] if fixed_top else base_pos, base_pos]
            pf2 = op + ".vpos2.json"; abf2 = op + ".vab2.json"
            json.dump(p_r, open(pf2, "w")); json.dump(cb_boards, open(abf2, "w"))
            subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf2, abf2, "40", "888888777", "128", op + ".vout2.json", cpus],
                           env=ENV, check=True, timeout=900)
            rr = json.load(open(op + ".vout2.json"))
            cb_w = {"robust_top0_on_counters": sum(x["per_board_wr"] for x in rr[0]) / len(cb_boards),
                    "fixed_top0_on_counters": sum(x["per_board_wr"] for x in rr[1]) / len(cb_boards),
                    "default_on_counters": sum(x["per_board_wr"] for x in rr[2]) / len(cb_boards)}
            for f in (pf2, abf2, op + ".vout2.json"): os.remove(f)
    for f in (pf, abf, op + ".valout.json"): os.remove(f)
    rec = {"file": os.path.basename(op), "default_wr": w[0], "fixed_top_wr_fresh300": fixed_vals, "fixed_top0_best": max(fixed_vals) if fixed_vals else 0,
           "robust_top_wr_fresh300": rob_vals, "counter_test": cb_w}
    val_summary.append(rec)
    json.dump(val_summary, open(f"{OUT}/s1000_validation_summary.json", "w"), indent=1)
    log(f"FRESH-300 VALIDATION {rec}")

# 4. Pure full-fight 1s / 3s / 5s baseline (no early stop at all, 5 reps) + 200 fresh seeds validation
b_summary = []
for b in [1.0, 3.0, 5.0]:
    for sc in ["yasuo_vs_jhin", "yasuo_vs_vayne", "yasuo_vs_jinx"]:
        for rep in range(5):
            op = f"{OUT}/b_{sc}_{b:g}s_t{rep}.json"
            subprocess.run([BIN, "search", f"/root/sim_hc/specs/{sc}.json", "single_deep", str(b), str(threads), str(rep), op, cpus],
                           env=ENV, check=True, timeout=60)
        # Validate all 5 reps' top0 and top1 on 200 fresh seeds
        files = [f"{OUT}/b_{sc}_{b:g}s_t{r}.json" for r in range(5)]
        base_pos = [[u[2], u[3]] for u in json.load(open(f"/root/sim_hc/specs/{sc}.json"))["home"]]
        pos_list = [base_pos]
        for f in files:
            dd = json.load(open(f))
            pos_list.extend([dd["best_pos_list"][0], dd["best_pos_list"][1]])
        pf = f"{OUT}/bv_pos_{sc}_{int(b)}.json"; abf = f"{OUT}/bv_ab_{sc}_{int(b)}.json"
        json.dump(pos_list, open(pf, "w"))
        spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
        json.dump([spec["away"]], open(abf, "w"))
        subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf, abf, "200", "999999937", "128", pf + ".out.json", cpus],
                       env=ENV, check=True, timeout=600)
        wrs = [x["per_board_wr"][0] for x in json.load(open(pf + ".out.json"))]
        for f in (pf, abf, pf + ".out.json"): os.remove(f)
        for r in range(5):
            t0w = wrs[1 + 2*r]; t1w = wrs[2 + 2*r]
            b_summary.append({"sc": sc, "b": b, "rep": r, "default_wr": wrs[0], "top0_wr": t0w, "top1_wr": t1w, "best_top2": max(t0w, t1w)})
        json.dump(b_summary, open(f"{OUT}/b135_fullfight_summary.json", "w"), indent=1)
log("ALL_1000S_AND_135_VALIDATION_DONE")
