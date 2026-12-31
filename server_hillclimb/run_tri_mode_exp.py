#!/usr/bin/env python3
"""三种决策模式（胜率优先 win / 血量收益优先 hp / 生存优先 survive）在双边博弈场景下的实测对比。
绑定 CPU 16–63（24 个空闲物理核），不占用 CPU 0–15（数值内核子会话）和 CPU 64–191（接手模型）。
所有战斗均为完整 EngineFight 对局（无早停）。
"""
import subprocess, os, json, time, statistics, random

BIN = "/root/sim_hc/bin/tri_mode"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
OUT = "/root/sim_hc/results/tri_mode"
os.makedirs(OUT, exist_ok=True)

# CPUs 16..63: even IDs = 16,18,...,62 (24 physical cores); odd IDs for half = 24 SMT threads -> 40 threads
phys = [16 + 2*i for i in range(24)]
cpus_list = phys + [p+1 for p in phys[:16]]  # 40 threads on 24 physical cores
cpus = ",".join(map(str, cpus_list))
threads = len(cpus_list)  # 40

LOG = open(f"{OUT}/exp.log", "w")
def log(*a):
    s = " ".join(str(x) for x in a)
    print(s, flush=True); LOG.write(s + "\n"); LOG.flush()

SCENARIOS = ["yasuo_vs_jhin", "yasuo_vs_jinx", "jhin_vs_vayne", "kayle_vs_jhin"]
# home_hp: test realistic low-ish HP (22 HP -> stage 4 base 6 + 6 units left = ~16 damage, can almost kill)
CONFIGS = [
    ("win", 60.0, 0.35),       # 胜率优先（常规血量60，双边）
    ("hp", 60.0, 0.35),        # 血量收益优先（常规血量60，双边）
    ("survive", 18.0, 0.35),   # 生存优先（残血18血，双边）——对比时同时报告 survival mode 在 18 血下的表现
    ("survive", 60.0, 0.35),   # 生存优先（常规60血对照）
    ("hp_fixed", 60.0, 1.0),   # 血量收益优先但只看对手原位（stay_weight=1.0，检验「赢要大赢」纯原版效果）
]
BUDGETS = [10.0, 30.0]
TRIALS = [0, 1]

# Build 16 held-out opponent pressure-move variations per scenario (unseen by training seed 444000+trial*13)
def heldout_variations(sc):
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    rng = random.Random(555000 + sum(ord(c) for c in sc))
    away = spec["away"]
    n = len(away)
    ci = spec.get("away_main_carry", 1)
    boards = []
    mx = [[u[0], u[1], u[2], 6 - u[3], u[4]] for u in away]
    boards.append(mx)
    seen = {tuple((u[2], u[3]) for u in away), tuple((u[2], u[3]) for u in mx)}
    tries = 0
    while len(boards) < 16 and tries < 500:
        tries += 1
        ab = [[u[0], u[1], u[2], u[3], u[4]] for u in away]
        # human moves: carry shift to safe corner or 2-pair swap
        if tries % 2 == 0:
            tr, tc = rng.choice([(0,0),(0,6),(1,0),(1,6),(1,1),(1,5)])
            for u in ab:
                if u[2] == tr and u[3] == tc:
                    u[2], u[3] = ab[ci][2], ab[ci][3]
            ab[ci][2], ab[ci][3] = tr, tc
        else:
            i, j = rng.sample(range(n), 2)
            ab[i][2], ab[j][2] = ab[j][2], ab[i][2]
            ab[i][3], ab[j][3] = ab[j][3], ab[i][3]
        sig = tuple((u[2], u[3]) for u in ab)
        if sig not in seen: seen.add(sig); boards.append(ab)
    return boards

def eval_pos(sc, positions, away_boards, seeds, seed_base, tag, home_hp=60.0):
    pf = f"{OUT}/pos_{tag}.json"; abf = f"{OUT}/ab_{tag}.json"
    json.dump(positions, open(pf, "w")); json.dump(away_boards, open(abf, "w"))
    subprocess.run([BIN, "evalpos", f"/root/sim_hc/specs/{sc}.json", pf, abf, str(seeds), str(seed_base), "40", pf + ".out.json", cpus, str(home_hp)],
                   env=ENV, check=True, timeout=1800)
    d = json.load(open(pf + ".out.json"))
    for f in (pf, abf, pf + ".out.json"):
        if os.path.exists(f): os.remove(f)
    return [x["per_board"] for x in d]

log("=== Running tri_mode searches on CPU 16-63 (40 threads, full fights, no early stop) ===")
run_files = []
for b in BUDGETS:
    for trial in TRIALS:
        for (mode_name, hp_val, stay_w) in CONFIGS:
            real_mode = "hp" if mode_name == "hp_fixed" else mode_name
            for sc in SCENARIOS:
                tag = f"{sc}_{mode_name}_{int(b)}s_h{int(hp_val)}_s{stay_w}_t{trial}"
                op = f"{OUT}/{tag}.json"
                r = subprocess.run([BIN, "search", f"/root/sim_hc/specs/{sc}.json", real_mode, str(b), str(threads), str(trial), cpus, str(stay_w), str(hp_val), op],
                                   env=ENV, capture_output=True, text=True, timeout=b + 60)
                if not os.path.exists(op):
                    log(f"FAIL {tag}: {r.stderr[-300:]}")
                    continue
                d = json.load(open(op))
                inproc_best = d["inproc_est"][0] if d.get("inproc_est") else {}
                log(f"RUN {tag}: wall={d['actual_search_wall_ms']:.0f}ms games={d['games_done']} arch={d['archive_size']} inproc(best_wr={inproc_best.get('wr',0):.2f}, net_hp={inproc_best.get('net_hp',0):.1f}, elim={inproc_best.get('elim_p',0):.2f})")
                run_files.append((sc, mode_name, b, hp_val, stay_w, trial, op))

log("=== Running independent fresh-seed validation (100 seeds fixed board, 16 unseen variations x 24 seeds) ===")
summary = []
for sc in SCENARIOS:
    spec = json.load(open(f"/root/sim_hc/specs/{sc}.json"))
    base_pos = [[u[2], u[3]] for u in spec["home"]]
    hv_boards = heldout_variations(sc)
    sc_files = [x for x in run_files if x[0] == sc]
    # deduplicate positions
    u_pos = [base_pos]
    def uidx(p):
        for i, q in enumerate(u_pos):
            if q == p: return i
        u_pos.append(p); return len(u_pos) - 1
    meta_u = []
    for (_, mn, b, hv, sw, tr, op) in sc_files:
        d = json.load(open(op))
        meta_u.append((mn, b, hv, sw, tr, d, uidx(d["best_pos_list"][0])))
    wrs_fx = eval_pos(sc, u_pos, [spec["away"]], 100, 999999937, f"{sc}_fx", 60.0)
    wrs_hv = eval_pos(sc, u_pos, hv_boards, 24, 888333777, f"{sc}_hv", 60.0)
    wrs_hv_lowhp = None
    # Note: elim_prob depends on home_hp; compute elimination directly from wrs_hv? Our evalpos computed elim_prob with home_hp arg!
    # Re-run elim probability for home_hp=18 and home_hp=60 using raw per-game damage? Instead re-call with home_hp=18 for survive18 comparison (cheap: 100*18*24 small? Better compute from net_hp approx or run dedicated 12-seed pass at home_hp=18).
    wrs_fx_low = eval_pos(sc, u_pos, [spec["away"]], 100, 999999937, f"{sc}_fxl", 18.0)
    wrs_hv_low = eval_pos(sc, u_pos, hv_boards, 24, 888333777, f"{sc}_hvl", 18.0)

    for (mn, b, hv, sw, tr, d, ui) in meta_u:
        fx = wrs_fx[ui]; hv_list = wrs_hv[ui]
        fx_low = wrs_fx_low[ui]; hv_low = wrs_hv_low[ui]
        rec = {
            "sc": sc, "mode_cfg": mn, "budget": b, "home_hp_cfg": hv, "stay_w": sw, "trial": tr,
            "fx_win_draw": fx["win_draw"], "fx_net_hp": fx["net_hp"], "fx_elim60": fx["elim_prob"], "fx_elim18": fx_low["elim_prob"],
            "hv_win_draw": sum(x["win_draw"] for x in hv_list) / len(hv_list),
            "hv_net_hp": sum(x["net_hp"] for x in hv_list) / len(hv_list),
            "hv_elim60": sum(x["elim_prob"] for x in hv_list) / len(hv_list),
            "hv_elim18": sum(x["elim_prob"] for x in hv_low) / len(hv_low),
            "base_fx_net_hp": wrs_fx[0]["net_hp"], "base_fx_win": wrs_fx[0]["win_draw"],
            "base_hv_net_hp": sum(x["net_hp"] for x in wrs_hv[0]) / len(wrs_hv[0]),
            "base_hv_elim18": sum(x["elim_prob"] for x in wrs_hv_low[0]) / len(wrs_hv_low[0]),
        }
        summary.append(rec)
    json.dump(summary, open(f"{OUT}/tri_summary.json", "w"), indent=1)
    log(f"VALIDATION DONE for {sc}")

log("\n================ SUMMARY ================")
for sc in SCENARIOS:
    rs = [x for x in summary if x["sc"] == sc]
    if not rs: continue
    log(f"\n### {sc}  (常规摆位基线: 原位胜率={rs[0]['base_fx_win']:.2f} 净血量={rs[0]['base_fx_net_hp']:.1f} | 换位平均净血量={rs[0]['base_hv_net_hp']:.1f} 18血被淘汰率={rs[0]['base_hv_elim18']:.2f}) ###")
    for b in BUDGETS:
        for mn in ["win", "hp", "survive", "hp_fixed"]:
            sub = [x for x in rs if x["budget"] == b and x["mode_cfg"] == mn]
            if not sub: continue
            # report relevant elimination metric: survive with hp=18 uses hv_elim18, others too (show both)
            log(f"b={b:g}s {mn:9s}: 原位(胜率={statistics.mean(x['fx_win_draw'] for x in sub):.2f}, 净血量={statistics.mean(x['fx_net_hp'] for x in sub):+.2f}) | "
                f"16换位变体(胜率={statistics.mean(x['hv_win_draw'] for x in sub):.3f}, 净血量={statistics.mean(x['hv_net_hp'] for x in sub):+.2f}, "
                f"60血淘汰率={statistics.mean(x['hv_elim60'] for x in sub):.3f}, 18血淘汰率={statistics.mean(x['hv_elim18'] for x in sub):.3f})")
