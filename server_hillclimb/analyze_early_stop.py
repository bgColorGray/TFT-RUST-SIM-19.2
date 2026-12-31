#!/usr/bin/env python3
"""分析 trace 数据：早停/硬截断规则的触发率、误判率（假败=真实胜却被判败、平局折算损失）与加速比。

trace 每条记录字段:
  win: 1 (胜) / -1 (负) / 0 (平)
  sec: 完整战斗游戏内秒数
  trace: [[t, hp0_frac, hp1_frac, alive0, alive1], ...] 每 0.5s 采样（来自真实 EngineFight 循环内采样）

评估规则:
1. hard_cutoff(T): 在 t>=T 的第一个采样点截断，按胜负决策函数判定:
   - 若 fight 已自然结束（t_sec <= T）：结果就是真实结果（不早停）。
   - 否则按截断时刻 (f0-f1, a0-a1) 判定胜/负/平。
2. dominance 规则 (loss 早停判负, win 早停判胜):
   - 满足: t>=T_min 且 (a1-a0)>=diff 且 f0<=my_hp_max 且 f1>=enemy_hp_min -> 判我方负
   - 统计: 真实负被判负（正确淘汰）、真实胜/平被误判为负（误杀！）
"""
import json
import sys
import math

def load_trace(path):
    d = json.load(open(path))
    return d['results']

def hard_cutoff_eval(rec, T, adv_w_a=0.25):
    # 如果战斗在 T 秒前自然结束，结果已经确定
    if rec['sec'] <= T:
        return rec['win'], False, rec['sec']
    pts = rec['trace']
    pt = None
    for p in pts:
        if p[0] >= T - 1e-6:
            pt = p
            break
    if pt is None:
        return rec['win'], False, rec['sec']
    t, f0, f1, a0, a1 = pt
    adv = (f0 - f1) + adv_w_a * (a0 - a1)
    pred = 1 if adv > 0.05 else (-1 if adv < -0.05 else 0)
    return pred, True, t

def dominance_eval(rec, T_min, diff, f0_max, f1_min):
    if rec['sec'] < T_min:
        return rec['win'], False, rec['sec']
    for p in rec['trace']:
        t, f0, f1, a0, a1 = p
        if t >= rec['sec'] - 1e-6:
            break
        if t >= T_min and (a1 - a0) >= diff and f0 <= f0_max and f1 >= f1_min:
            return -1, True, t
    return rec['win'], False, rec['sec']

def summarize(name, records, pred_fn):
    n = len(records)
    stopped = 0
    wrong_all = 0       # pred != truth
    false_loss = 0      # 真实胜(w=1) 被判负(pred=-1) 或平 -> 丢失潜在胜利
    false_win = 0       # 真实负被判胜
    time_saved_ratio = 0.0
    conf = {}           # (truth, pred) -> count
    for r in records:
        pred, st, t_end = pred_fn(r)
        if st: stopped += 1
        time_saved_ratio += max(0.0, r['sec'] - t_end) / max(r['sec'], 1e-6)
        # 把 win=-1 判 0 或 1 视为方向误判；win=1 判 0 或 -1 视为丢失胜利
        if (r['win'] == 1 and pred != 1) or (r['win'] == -1 and pred != -1):
            wrong_all += 1
        if r['win'] == 1 and pred != 1:
            false_loss += 1
        if r['win'] == -1 and pred == 1:
            false_win += 1
        conf[(r['win'], pred)] = conf.get((r['win'], pred), 0) + 1
    n_wins = sum(1 for r in records if r['win'] == 1)
    n_loss = sum(1 for r in records if r['win'] == -1)
    return {
        'rule': name,
        'stop_rate_pct': round(100.0 * stopped / n, 2),
        'time_saved_pct_of_total_sim_s': round(100.0 * time_saved_ratio / n, 2),
        'loss_pred_false_loss_rate_on_true_wins_pct': round(100.0 * false_loss / max(1, n_wins), 2),
        'loss_pred_false_loss_rate_on_all_pct': round(100.0 * false_loss / n, 3),
        'win_pred_false_win_rate_on_true_losses_pct': round(100.0 * false_win / max(1, n_loss), 2),
        'overall_dir_mismatch_pct': round(100.0 * wrong_all / n, 2),
        'n_true_wins': n_wins, 'n_true_losses': n_loss, 'n': n,
    }

def main():
    for path in sys.argv[1:]:
        recs = load_trace(path)
        print(f"\n=== {path} ({len(recs)} 场) ===")
        out = []
        for T in [6, 8, 10, 12, 15, 18, 20, 22]:
            out.append(summarize(f"hard_cutoff_{T}s_adv", recs, lambda r, T=T: hard_cutoff_eval(r, T, 0.25)))
            out.append(summarize(f"hard_cutoff_{T}s_strict_hp", recs, lambda r, T=T: hard_cutoff_eval(r, T, 0.05)))
        for (tm, diff, f0m, f1m) in [
            (6, 4, 1.0, 0.0), (6, 5, 1.0, 0.0), (6, 6, 1.0, 0.0), (6, 7, 1.0, 0.0),
            (8, 3, 0.25, 0.35), (8, 3, 0.30, 0.30), (9, 3, 0.28, 0.30),
            (10, 3, 0.30, 0.30), (12, 3, 0.30, 0.25), (12, 2, 0.20, 0.35),
        ]:
            out.append(summarize(f"loss_dom_t{tm}_diff{diff}_myhp{f0m}_enhp{f1m}", recs, lambda r, a=(tm, diff, f0m, f1m): dominance_eval(r, *a)))
        for row in out:
            print(f"{row['rule']:42s} stop={row['stop_rate_pct']:5.1f}% save={row['time_saved_pct_of_total_sim_s']:5.1f}% "
                  f"误杀(真实胜判非胜)={row['loss_pred_false_loss_rate_on_true_wins_pct']:5.2f}% "
                  f"误负/全体={row['loss_pred_false_loss_rate_on_all_pct']:5.2f}% 整体方向误判={row['overall_dir_mismatch_pct']:5.2f}%")
        # 基础统计
        secs = sorted(r['sec'] for r in recs)
        setup = sum(r['setup_ms'] for r in recs) / len(recs)
        loop = sum(r['loop_ms'] for r in recs) / len(recs)
        endm = sum(r['end_ms'] for r in recs) / len(recs)
        wr = sum(1 for r in recs if r['win'] == 1) / len(recs)
        print(f"基础统计: 平均setup={setup:.1f}ms loop={loop:.1f}ms end={endm:.1f}ms (setup占比={100*setup/(setup+loop+endm):.1f}%) "
              f"游戏时长中位数={secs[len(secs)//2]:.1f}s 均值={sum(secs)/len(secs):.1f}s 平均胜率={100*wr:.1f}%")

if __name__ == '__main__':
    main()
