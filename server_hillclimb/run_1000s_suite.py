import subprocess, os, json, time, statistics

BIN = "/root/sim_hc/bin/summit1000"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
OUT = "/root/sim_hc/results/s1000"
os.makedirs(OUT, exist_ok=True)
os.makedirs(f"{OUT}/checkpoints", exist_ok=True)

# CPU pool: CCD 1..11 physical cores (88 physical cores) + 40 SMT siblings = 128 threads (CCD 0 untouched for fast-battle-100x)
phys = [ccd*16 + r*2 for r in range(8) for ccd in range(1, 12)]
sibs = [p + 1 for p in phys]
cpu_list = phys + sibs[:40]
cpus = ",".join(map(str, cpu_list))
threads = len(cpu_list)  # 128

LOG = open(f"{OUT}/run.log", "w")
def log(*a):
    s = " ".join(str(x) for x in a)
    print(s, flush=True); LOG.write(s + "\n"); LOG.flush()

log(f"Starting 1000s full-fight suite (threads={threads}, cpus {cpu_list[0]}..{cpu_list[-1]}, NO early stopping)")

# Order:
# 1) yasuo_vs_jhin bilateral_deep 1000s (t=0)
# 2) yasuo_vs_jhin single_deep 1000s (t=0) — fixed target upper bound on pure win rate
# 3) yasuo_vs_jinx bilateral_deep 1000s (t=0)
# 4) yasuo_vs_jinx single_deep 1000s (t=0)
# 5) yasuo_vs_vayne bilateral_deep 1000s (t=0)
# Each writes its own result file as soon as done.
jobs = [
    ("yasuo_vs_jhin", "bilateral_deep", 1000.0, 0),
    ("yasuo_vs_jhin", "single_deep", 1000.0, 0),
    ("yasuo_vs_jinx", "bilateral_deep", 1000.0, 0),
    ("yasuo_vs_jinx", "single_deep", 1000.0, 0),
    ("yasuo_vs_vayne", "bilateral_deep", 1000.0, 0),
    ("yasuo_vs_vayne", "single_deep", 1000.0, 0),
]

for sc, algo, b, t in jobs:
    op = f"{OUT}/{sc}_{algo}_{int(b)}s_t{t}.json"
    t0 = time.time()
    cmd = [BIN, "search", f"/root/sim_hc/specs/{sc}.json", algo, str(b), str(threads), str(t), op, cpus]
    r = subprocess.run(cmd, env=ENV, capture_output=True, text=True, timeout=b + 400)
    with open(f"{OUT}/last_stderr.txt", "w") as ef: ef.write(r.stderr)
    if os.path.exists(op):
        d = json.load(open(op))
        log(f"RESULT {sc} {algo} t={t}: wall={d.get('actual_search_wall_ms',0)/1000:.1f}s inproc_fixed_est={d.get('inproc_final_64seed_wrs', d.get('inproc_fixed_b0_wrs'))[:3] if (d.get('inproc_final_64seed_wrs') or d.get('inproc_fixed_b0_wrs')) else None}")
    else:
        log(f"FAILED {sc} {algo} rc={r.returncode} stderr={r.stderr[-400:]}")
log("ALL 1000s RUNS FINISHED")
