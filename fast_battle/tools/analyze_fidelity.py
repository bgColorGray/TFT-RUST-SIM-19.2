#!/usr/bin/env python3
"""Fidelity analysis: coarse (Route C) vs exact (EngineFight) results.
Reads matching JSONL files (rows with `id`, `win`, `margin` or `results` list).
Computes:
  - single-result W/D/L agreement (win if win_draw > 0.5? Standard: win=1 if win > 0.5 else 0; we report both threshold 0.5 on win and win>loss)
  - mean win rate difference, net-survival (margin) Pearson & Spearman, mean bias
  - within-group candidate placement ranking Spearman and Top-1 / Top-K hit rate
"""
import json, sys, math
from collections import defaultdict

def pearson(xs, ys):
    n = len(xs)
    if n < 2: return 0.0
    mx, my = sum(xs)/n, sum(ys)/n
    cov = sum((x-mx)*(y-my) for x, y in zip(xs, ys))
    vx = sum((x-mx)**2 for x in xs)
    vy = sum((y-my)**2 for y in ys)
    if vx <= 1e-12 or vy <= 1e-12: return 0.0
    return cov / math.sqrt(vx * vy)

def rankdata(vals):
    # average ranks for ties
    order = sorted(range(len(vals)), key=lambda i: vals[i])
    ranks = [0.0]*len(vals)
    i = 0
    while i < len(vals):
        j = i
        while j+1 < len(vals) and vals[order[j+1]] == vals[order[i]]:
            j += 1
        r = (i + j) / 2.0 + 1.0
        for k in range(i, j+1): ranks[order[k]] = r
        i = j + 1
    return ranks

def spearman(xs, ys):
    return pearson(rankdata(xs), rankdata(ys))

def load_rows(path):
    rows = {}
    for l in open(path):
        l = l.strip()
        if not l: continue
        d = json.loads(l)
        if 'id' in d and 'win' in d:
            rows[d['id']] = d
        elif 'id' in d and 'results' in d:
            for k, sub in enumerate(d['results']):
                rows[f"{d['id']}_pos{k}"] = sub
    return rows

def main():
    exact_path, fast_path = sys.argv[1], sys.argv[2]
    ex = load_rows(exact_path)
    fa = load_rows(fast_path)
    common = sorted(set(ex.keys()) & set(fa.keys()))
    print(f"matched {len(common)} items (exact={len(ex)}, fast={len(fa)})")

    ex_win = [ex[k]['win'] for k in common]
    fa_win = [fa[k]['win'] for k in common]
    ex_wd = [ex[k].get('win_draw', ex[k]['win']) for k in common]
    fa_wd = [fa[k].get('win_draw', fa[k]['win']) for k in common]
    ex_m = [ex[k]['margin'] for k in common]
    fa_m = [fa[k]['margin'] for k in common]

    # Win/loss/draw classification at win rate 0.5
    def cls(w): return 1 if w > 0.5 + 1e-9 else (-1 if w < 0.5 - 1e-9 else 0)
    agree_cls = sum(1 for a, b in zip(ex_win, fa_win) if cls(a) == cls(b)) / len(common)
    # Directional agreement for non-tied exact (win>0.5 vs win<0.5):
    non_tied = [(a,b) for a,b in zip(ex_win, fa_win) if abs(a-0.5) > 1e-9]
    agree_nt = sum(1 for a,b in non_tied if (a > 0.5) == (b > 0.5)) / max(1,len(non_tied))
    # Majority win probability classification (>=50% win rate as win)
    ex_binary = [1 if w >= 0.5 else 0 for w in ex_win]
    fa_binary = [1 if w >= 0.5 else 0 for w in fa_win]
    agree_bin = sum(1 for a,b in zip(ex_binary, fa_binary) if a==b) / len(common)

    mean_diff_win = sum(a-b for a,b in zip(fa_win, ex_win))/len(common)
    mean_abs_diff_win = sum(abs(a-b) for a,b in zip(fa_win, ex_win))/len(common)
    mean_diff_margin = sum(a-b for a,b in zip(fa_m, ex_m))/len(common)

    print(f"W/D/L 一致率 (0.5阈值, 平局归0.5类): {agree_cls*100:.2f}%")
    print(f"胜负方向一致率 (排除精确引擎平局样本 n={len(non_tied)}): {agree_nt*100:.2f}%")
    print(f"多数种子胜负二分类一致率 (win>=0.5): {agree_bin*100:.2f}%")
    print(f"平均胜率差 (fast - exact): {mean_diff_win:+.4f}, 平均绝对胜率差 MAE: {mean_abs_diff_win:.4f}")
    print(f"净存活差相关 Pearson(margin): {pearson(ex_m, fa_m):.4f}, Spearman(margin): {spearman(ex_m, fa_m):.4f}, 平均偏差 (fast-exact): {mean_diff_margin:+.4f}")

    # Group by meta pair (strip trailing _pK)
    groups = defaultdict(list)
    for k in common:
        base = k.rsplit('_p', 1)[0]
        groups[base].append(k)

    sp_list = []
    top1_hit = 0; n_top1 = 0
    top2_hit = 0
    for g, keys in groups.items():
        if len(keys) < 2: continue
        ex_s = [ex[k]['win']*0.75 + (ex[k]['margin']*10+10)*0.01 for k in keys]
        fa_s = [fa[k]['win']*0.75 + (fa[k]['margin']*10+10)*0.01 for k in keys]
        ex_marr = [ex[k]['margin'] for k in keys]
        fa_marr = [fa[k]['margin'] for k in keys]
        sp_list.append(spearman(ex_marr, fa_marr))
        # Top-1 by margin and by composite
        ex_best = max(range(len(keys)), key=lambda i: ex[k] if False else ex_marr[i])
        ex_best_c = max(range(len(keys)), key=lambda i: ex_s[i])
        fa_best = max(range(len(keys)), key=lambda i: fa_marr[i])
        fa_best_c = max(range(len(keys)), key=lambda i: fa_s[i])
        if fa_best == ex_best or ex_marr[fa_best] == ex_marr[ex_best]: top1_hit += 1
        if fa_best_c == ex_best_c or ex_s[fa_best_c] >= ex_s[ex_best_c] - 1e-9: top2_hit += 1
        n_top1 += 1

    valid_sp = [x for x in sp_list if x is not None]
    print(f"\n组内摆位排序 (共 {len(groups)} 组, 每组 {len(next(iter(groups.values())))} 个候选摆位):")
    print(f"组内净存活 margin Spearman 平均值: {sum(valid_sp)/max(1,len(valid_sp)):.4f} (n_groups={len(valid_sp)})")
    print(f"Top-1 命中率 (margin 最优摆位): {100.0*top1_hit/max(1,n_top1):.2f}%")
    print(f"Top-1 命中率 (综合胜率+margin 最优摆位): {100.0*top2_hit/max(1,n_top1):.2f}%")

    # Pool-level ranking Spearman across all flat items
    print(f"全局 margin Spearman (全部 {len(common)} 个候选摆位混合): {spearman(ex_m, fa_m):.4f}")

if __name__ == '__main__':
    main()
