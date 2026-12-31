#!/usr/bin/env python3
"""生成各场景的测试配置 specs/*.json（来自 OP.GG 热门阵容卡 comps.json）。

在 /Volumes/Code/jcc-ai 下运行：
  python3 server_hillclimb/build_specs.py
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'scripts'))
from meta_boards import build_from_comp  # noqa: E402

SCENARIOS = [
    ('yasuo_vs_jhin', '舞者 亚索', '古典乐 烬'),
    ('yasuo_vs_vayne', '舞者 亚索', '花式射手 薇恩'),
    ('yasuo_vs_jinx', '舞者 亚索', '爵士乐 金克丝'),
    ('yasuo_vs_viego', '舞者 亚索', '舞者 佛耶戈'),
    ('yasuo_vs_kayle', '舞者 亚索', '爵士乐 凯尔'),
    ('ahri_vs_jhin', '编舞师 阿狸', '古典乐 烬'),
    ('jhin_vs_vayne', '古典乐 烬', '花式射手 薇恩'),
    ('jhin_vs_jinx', '古典乐 烬', '爵士乐 金克丝'),
    ('kayle_vs_jhin', '爵士乐 凯尔', '古典乐 烬'),
    ('vayne_vs_viego', '花式射手 薇恩', '舞者 佛耶戈'),
    ('ahri_vs_vayne', '编舞师 阿狸', '花式射手 薇恩'),
]


def main():
    out = Path(__file__).resolve().parent / 'specs'
    out.mkdir(parents=True, exist_ok=True)
    for tag, home_name, away_name in SCENARIOS:
        hl, hu, _, _ = build_from_comp(home_name)
        al, au, _, _ = build_from_comp(away_name)
        # 通用主 C / 坦克识别（不依赖英雄名）：使用 OP.GG 阵容卡角色统计 + 装备数量 + AttackRange 射程
        role_stat_path = Path(__file__).resolve().parent / 'unit_role_stat.json'
        meta_path = Path(__file__).resolve().parent / 'unit_meta.json'
        role_stat = json.load(open(role_stat_path)) if role_stat_path.exists() else {}
        umeta_map = json.load(open(meta_path)) if meta_path.exists() else {}

        def role_scores(board):
            out = []
            for u in board:
                rs = role_stat.get(u[0], {})
                ur = umeta_map.get(u[0], {}).get('range', 1)
                off_items = len(u[4]) * (1.0 - rs.get('tank_frac', 0.0) * 0.8)
                sc = rs.get('carry_frac', 0.0) * 8.0 + off_items * 4.0 - rs.get('tank_frac', 0.0) * 8.0 + (1.0 if ur >= 3 else 0.0)
                out.append(sc)
            return out
        hs = role_scores(hu)
        as_ = role_scores(au)
        order_h = sorted(range(len(hs)), key=lambda i: -hs[i])
        order_a = sorted(range(len(as_)), key=lambda i: -as_[i])
        cidx = sorted(order_h[:2])
        tidx = sorted(order_h[-2:])
        spec = {
            'name': tag, 'home_name': home_name, 'away_name': away_name,
            'home_level': hl, 'away_level': al, 'home': hu, 'away': au,
            'carry_idx': cidx, 'tank_idx': tidx, 'away_main_carry': order_a[0],
            'home_meta': [umeta_map.get(u[0], {'range': 1, 'hp': 800, 'ad': 40, 'armor': 30, 'mr': 30}) for u in hu],
            'away_meta': [umeta_map.get(u[0], {'range': 1, 'hp': 800, 'ad': 40, 'armor': 30, 'mr': 30}) for u in au],
            'stage': 4, 'round': 2,
        }
        json.dump(spec, open(out / f'{tag}.json', 'w'), ensure_ascii=False, indent=1)
        print('wrote', out / f'{tag}.json')


if __name__ == '__main__':
    main()
