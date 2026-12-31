#!/usr/bin/env python3
"""汇总服务器压测结果 JSON，输出 Markdown 对比表与最佳配置推荐。

读取服务器拷回的结果目录（包含 suite_summary.json 与 bud_*.json / peak_*.json）。
"""
import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def load_runs(res_dir: Path):
    p = res_dir / 'suite_summary.json'
    runs = json.load(open(p))['runs'] if p.exists() else []
    # Also load any bud_*.json not in suite_summary (e.g., manually run tests)
    seen = {r.get('file') for r in runs}
    for f in sorted(res_dir.glob('bud_*.json')):
        if str(f) in seen or str(f) in {str(f.relative_to(res_dir)) for _ in []}:
            continue
        # check if already represented by filename suffix
        already = any(Path(r['file']).name == f.name for r in runs)
        if already:
            continue
        d = json.load(open(f))
        v = d['validation']
        runs.append({
            'scenario': f.stem.split('_')[1] + '_' + f.stem.split('_')[2] if False else infer_scenario(f.name),
            'budget': d['budget_sec'], 'algo': d['algo'], 'rule': d.get('rule', 'none'),
            'rep': d.get('trial', 0), 'file': str(f),
            'actual_wall_ms': d['actual_search_wall_ms'], 'fights': d['search_fights'],
            'archive': d['search_info']['archive_size'],
            'val_default': v['baseline_default']['win_rate'],
            'val_mirror': v['baseline_mirror_x']['win_rate'],
            'top_wr': [v[f'top{k}']['win_rate'] for k in range(5) if f'top{k}' in v],
        })
    return runs


def infer_scenario(name):
    for sc in ['yasuo_vs_jhin', 'yasuo_vs_vayne', 'yasuo_vs_jinx', 'yasuo_vs_viego', 'yasuo_vs_kayle', 'ahri_vs_jhin']:
        if sc in name:
            return sc
    return name


def main():
    res_dir = Path(sys.argv[1])
    runs = load_runs(res_dir)
    scen_names = {
        'yasuo_vs_jhin': '舞者亚索 vs 古典乐烬',
        'yasuo_vs_vayne': '舞者亚索 vs 花式射手薇恩',
        'yasuo_vs_jinx': '舞者亚索 vs 爵士乐金克丝',
        'yasuo_vs_viego': '舞者亚索 vs 舞者佛耶戈',
        'yasuo_vs_kayle': '舞者亚索 vs 爵士乐凯尔',
        'ahri_vs_jhin': '编舞师阿狸 vs 古典乐烬',
    }
    grouped = defaultdict(list)
    for r in runs:
        if r['budget'] > 10:
            continue
        grouped[(r['scenario'], r['budget'], r['algo'], r['rule'])].append(r)

    keys = sorted(grouped.keys(), key=lambda k: (list(scen_names).index(k[0]) if k[0] in scen_names else 99, k[1], k[2], k[3]))
    print('| 场景 | 预算 | 算法 | 早停 | 次数 | 基线胜率 | Top1 新种子胜率(均值/中位/最大) | Top1>=90% 次数 | Top1>=95% 次数 | 平均战斗场数 | 平均评估候选数 |')
    print('| --- | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |')
    for k in keys:
        sc, b, algo, rl = k
        rs = grouped[k]
        top1s = [max(r['top_wr']) if r['top_wr'] else 0.0 for r in rs]
        base = statistics.mean(r['val_default'] for r in rs)
        mean_v = statistics.mean(top1s)
        med_v = statistics.median(top1s)
        max_v = max(top1s)
        ge90 = sum(1 for x in top1s if x >= 0.90)
        ge95 = sum(1 for x in top1s if x >= 0.95)
        fights = statistics.mean(r['fights'] for r in rs)
        arch = statistics.mean(r['archive'] for r in rs)
        print(f"| {scen_names.get(sc, sc)} | {b:g}s | {algo} | {rl} | {len(rs)} | {base:.1%} | {mean_v:.1%} / {med_v:.1%} / {max_v:.1%} | {ge90}/{len(rs)} | {ge95}/{len(rs)} | {fights:.0f} | {arch:.0f} |")


if __name__ == '__main__':
    main()
