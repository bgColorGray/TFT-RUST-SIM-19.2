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
]


def main():
    out = Path(__file__).resolve().parent / 'specs'
    out.mkdir(parents=True, exist_ok=True)
    for tag, home_name, away_name in SCENARIOS:
        hl, hu, _, _ = build_from_comp(home_name)
        al, au, _, _ = build_from_comp(away_name)
        cidx = [i for i, u in enumerate(hu) if u[0] in ('DA_Yasuo19', 'DA_Yone19', 'DA_Ahri19', 'DA_Mel19')]
        spec = {
            'name': tag, 'home_name': home_name, 'away_name': away_name,
            'home_level': hl, 'away_level': al, 'home': hu, 'away': au,
            'carry_idx': cidx, 'stage': 4, 'round': 2,
        }
        json.dump(spec, open(out / f'{tag}.json', 'w'), ensure_ascii=False, indent=1)
        print('wrote', out / f'{tag}.json')


if __name__ == '__main__':
    main()
