#!/usr/bin/env python3
"""专项验证「赢要大赢，输要少输」：悬殊局下 hp / survive / win 三种模式的净血量收益与淘汰概率对比。

构造 3 组悬殊场景：
  1. stomp_win：我方强势（我方用热门大成阵容常规摆位 vs 对手去掉 2 个前排或降 1 人口，制造我方易胜但有大胜/险胜之分）
  2. heavy_loss：我方劣势（我方常规热门 vs 对手加强版 9 级神装大成或升 1 级，制造我方易惨败但可少输）
  3. low_hp_survival：直接用热门对局（yasuo_vs_jhin, kayle_vs_jhin）在玩家 16 血残血下测生存优先对淘汰概率的降低。

所有实验绑定 CPU 16–63，完整战斗无早停；验收用独立 100–200 个新种子。
"""
import subprocess, os, json, time, statistics

BIN = "/root/sim_hc/bin/tri_mode"
ENV = dict(os.environ, TFT_DATA="/root/sim_hc/src/data",
           LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
           MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
OUT = "/root/sim_hc/results/tri_stomp"
os.makedirs(OUT, exist_ok=True)

phys = [16 + 2*i for i in range(24)]
cpus_list = phys + [p+1 for p in phys[:16]]
cpus = ",".join(map(str, cpus_list))

LOG = open(f"{OUT}/log.txt", "w")
def log(*a):
    s = " ".join(str(x) for x in a)
    print(s, flush=True); LOG.write(s + "\n"); LOG.flush()

# Build 4 custom specs (generic unit data, no hero name hardcode in search!)
base_jhin = json.load(open("/root/sim_hc/specs/jhin_vs_vayne.json"))  # home = 古典乐 烬 (strong), away = 薇恩
base_yasuo = json.load(open("/root/sim_hc/specs/yasuo_vs_jhin.json")) # home = 舞者 亚索, away = 烬 (strong)

def make_spec(base, tag, mod_away_fn=None, mod_home_fn=None, stage=4, round_n=2):
    sp = dict(base)
    sp["name"] = tag
    if mod_home_fn: sp["home"] = mod_home_fn(sp["home"])
    if mod_away_fn: sp["away"] = mod_away_fn(sp["away"])
    sp["stage"] = stage; sp["round"] = round_n
    # adjust home_level/away_level to actual unit counts unless overridden
    sp["home_level"] = max(sp.get("home_level", 8), len(sp["home"]))
    sp["away_level"] = max(sp.get("away_level", 8), len(sp["away"]))
    p = f"{OUT}/{tag}.json"
    json.dump(sp, open(p, "w"), ensure_ascii=False)
    return p

# 1) stomp_win: home = 古典乐烬大成 (jhin + items), away = 去掉主坦和2个前排的弱化对手（7级或5人）
stomp_spec = make_spec(base_jhin, "stomp_win",
                       mod_away_fn=lambda a: a[2:],  # drop first 2 frontline units -> 7 units vs 9, plus set away level 6
                       mod_home_fn=None)
stomp_spec_obj = json.load(open(stomp_spec))
stomp_spec_obj["away_level"] = 6
json.dump(stomp_spec_obj, open(stomp_spec, "w"), ensure_ascii=False)

# 2) heavy_loss: home = 舞者亚索常规 (weak vs 烬), away = 强化烬（level 10, 给替补棋子也补装备）
def buff_away(away):
    import copy
    b = copy.deepcopy(away)
    extra_items = ["DA_InfinityEdge", "DA_LastWhisper", "DA_GiantSlayer", "DA_Guardbreaker"]
    for u in b:
        if len(u[4]) < 2 and u[4] == []:
            u[4] = [extra_items[0], extra_items[3]][:1]
    return b
loss_spec = make_spec(base_yasuo, "heavy_loss", mod_away_fn=buff_away)
loss_obj = json.load(open(loss_spec))
loss_obj["away_level"] = 10
# stage 6 for higher base damage (base=10) to stress survival elimination!
loss_obj["stage"] = 6
loss_obj["round"] = 2
json.dump(loss_obj, open(loss_spec, "w"), ensure_ascii=False)

stages_check = json.load(open("/root/sim_hc/src/data/rules_set19.json"))["rounds"]["expanded"]["rounds"]
# find a valid stage 6 pvp round or keep stage from base if stage 6 round 2 not valid? Check:
has_s6 = any(r["stage"] == 6 and r["round"] == 2 for r in stages_check)
if not has_s6:
    r62 = next(r for r in stages_check if r["stage"] == 6)
    loss_obj["stage"] = r62["stage"]; loss_obj["round"] = r62["round"]
    json.dump(loss_obj, open(loss_spec, "w"), ensure_ascii=False)

# 3) low_hp_survival: kayle_vs_jhin at stage 5 (base damage 7) with home_hp=14
surv_spec_p = "/root/sim_hc/specs/kayle_vs_jhin.json"
surv_sobj = json.load(open(surv_spec_p))
surv_sobj["stage"] = 5
surv_sobj["round"] = 2
surv_spec_path = f"{OUT}/surv_stage5.json"
json.dump(surv_sobj, open(surv_spec_path, "w"), ensure_ascii=False)

# Cases: (spec_path, label, mode, home_hp_for_elim, stay_w, budget)
# Also include win_fixed (stay=1.0) for pure "win-only" vs "hp-only" stomp comparison!
cases = [
    (stomp_spec, "stomp_win", "win", 60.0, 1.0, 30.0),
    (stomp_spec, "stomp_win", "hp", 60.0, 1.0, 30.0),
    (stomp_spec, "stomp_win", "hp", 60.0, 0.35, 30.0),
    (loss_spec, "heavy_loss_s6", "win", 25.0, 1.0, 30.0),
    (loss_spec, "heavy_loss_s6", "hp", 25.0, 1.0, 30.0),
    (loss_spec, "heavy_loss_s6", "survive", 25.0, 1.0, 30.0),
    (loss_spec, "heavy_loss_s6", "survive", 25.0, 0.35, 30.0),
    (surv_spec_path, "low_hp_14_s5", "win", 14.0, 0.35, 30.0),
    (surv_spec_path, "low_hp_14_s5", "hp", 14.0, 0.35, 30.0),
    (surv_spec_path, "low_hp_14_s5", "survive", 14.0, 0.35, 30.0),
]

run_records = []
for (sp, label, mode, hhp, sw, b) in cases:
    for tr in [0, 1]:
        op = f"{OUT}/r_{label}_{mode}_{tr}.json"
        r = subprocess.run([BIN, "search", sp, mode, str(b), "40", str(tr), cpus, str(sw), str(hhp), op],
                           env=ENV, capture_output=True, text=True, timeout=90)
        if not os.path.exists(op):
            log(f"FAIL {label} {mode} t{tr}: {r.stderr[-300:]}")
            continue
        d = json.load(open(op))
        run_records.append((sp, label, mode, hhp, sw, tr, d))
        ie = d["inproc_est"][0] if d.get("inproc_est") else {}
        log(f"RUN {label:14s} {mode:8s} sw={sw} tr={tr}: games={d['games_done']} inproc net_hp={ie.get('net_hp',0):+.2f} wr={ie.get('wr',0):.2f} elim={ie.get('elim_p',0):.3f}")

# Independent validation on fresh seeds!
def eval_pos(sp_path, positions, away_boards, seeds, seed_base, tag, home_hp):
    pf = f"{OUT}/vpos_{tag}.json"; abf = f"{OUT}/vab_{tag}.json"
    json.dump(positions, open(pf, "w")); json.dump(away_boards, open(abf, "w"))
    subprocess.run([BIN, "evalpos", sp_path, pf, abf, str(seeds), str(seed_base), "40", pf + ".out.json", cpus, str(home_hp)],
                   env=ENV, check=True, timeout=1800)
    d = json.load(open(pf + ".out.json"))
    for f in (pf, abf, pf + ".out.json"): os.remove(f)
    return [x["per_board"] for x in d]

val_rows = []
for label in sorted(set(r[1] for r in run_records)):
    recs = [r for r in run_records if r[1] == label]
    sp_path = recs[0][0]
    spec = json.load(open(sp_path))
    hhp = recs[0][3]
    base_pos = [[u[2], u[3]] for u in spec["home"]]
    u_pos = [base_pos]
    def uidx(p):
        for i, q in enumerate(u_pos):
            if q == p: return i
        u_pos.append(p); return len(u_pos) - 1
    u_idx_list = []
    for (_, _, mode, _, _, tr, d) in recs:
        u_idx_list.append(uidx(d["best_pos_list"][0]))
    # fixed target validation with 150 fresh seeds, home_hp=hhp for elimination prob!
    fx_res = eval_pos(sp_path, u_pos, [spec["away"]], 150, 777999111, f"{label}_fx", hhp)
    for i, (_, _, mode, _, sw, tr, d) in enumerate(recs):
        r = fx_res[u_idx_list[i]]
        row = {
            "label": label, "mode": mode, "stay_w": sw, "trial": tr, "home_hp": hhp,
            "fx_win_draw": r["win_draw"], "fx_net_hp": r["net_hp"], "fx_elim_prob": r["elim_prob"],
            "base_win_draw": fx_res[0]["win_draw"], "base_net_hp": fx_res[0]["net_hp"], "base_elim_prob": fx_res[0]["elim_prob"],
        }
        val_rows.append(row)
        log(f"VAL {label:14s} {mode:8s} sw={sw} t={tr}: 原位 胜率={row['fx_win_draw']:.3f} 净血量={row['fx_net_hp']:+.2f} 淘汰率={row['fx_elim_prob']:.3f} (基线: 胜率={row['base_win_draw']:.3f} 净血量={row['base_net_hp']:+.2f} 淘汰率={row['base_elim_prob']:.3f})")
json.dump(val_rows, open(f"{OUT}/stomp_summary.json", "w"), indent=1)
log("STOMP SUITE DONE")
