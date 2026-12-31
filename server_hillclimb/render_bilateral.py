"""Render a self-contained Chinese report from the independent evaluation files."""
import html
import json
from pathlib import Path

from validate_bilateral import SCENES, signature

ROOT = Path(__file__).resolve().parent
OUT = ROOT / 'results_data/duel_v2'
NAMES = {u["key"].lower(): u["name_zh"] for u in
         json.loads((ROOT.parent / "third_party/jcc-meta-data/data/s19/champions.json").read_text())}
NAMES["da_ahri19"] = NAMES["da_19_ahri"]
TAGS = {"default": "默认", "10": "10 秒", "1000": "1000 秒"}


def board(units, pos, carries, opponent=False):
    occupied = {cell: i for i, cell in enumerate(signature(pos, len(units)))}
    tiles = []
    for r in range(3, -1, -1):
        for c in range(7):
            i = occupied.get((r, c))
            if i is None:
                tiles.append("<span></span>")
            else:
                name = html.escape(NAMES[units[i][0].lower()])
                style = "main" if i in carries else "piece"
                tiles.append(f'<span class="{style}" title="行 {r} 列 {c}">{name}</span>')
    side = 'away' if opponent else 'home'
    return f'<div class="grid {side}">' + ''.join(tiles) + '</div>'


def render(scene):
    spec = json.loads((ROOT / f"specs/{scene}.json").read_text())
    report = json.loads((OUT / f"{scene}_validation.json").read_text())
    label = html.escape(spec["home_name"] + "  对  " + spec["away_name"])
    rows = []
    layouts = []
    for tag, name in TAGS.items():
        scores = report["scores"][tag]
        stats = report["stats"].get(tag)
        games = f'{stats["paired_games"]:,}' if stats else "—"
        elapsed = f'{stats["actual_search_wall_ms"]/1000:.2f}' if stats else "—"
        values = [scores[k] for k in ("fixed", "moved", "worst_quarter", "weighted")]
        values.append(report["counter"][tag]["win"])
        cols = "".join(f'<td>{v:.1%}</td>' for v in values)
        rows.append(f'<tr><th>{name}</th>{cols}<td>{games}</td><td>{elapsed}</td></tr>')
        h = board(spec["home"], report["positions"][tag], spec["carry_idx"])
        a = board(spec["away"], report["counter"][tag]["away"], [spec["away_main_carry"]], True)
        layouts.append(f'<div><h3>{name} · 我方</h3>{h}<div class="counter">对手针对这套站位的应对</div>{a}</div>')
    return f'''<section id="{scene}"><h2>{label}</h2>
<div class="scroll"><table><thead><tr><th>方案</th><th>对原位</th><th>对换位</th><th>最差 ¼</th><th>加权</th>
<th>被针对</th><th>配对场数</th><th>耗时 / 秒</th></tr></thead><tbody>{"".join(rows)}</tbody></table></div>
<div class="layouts">{"".join(layouts)}</div></section>'''


def main():
    nav = []
    for sc in SCENES:
        spec = json.loads((ROOT / f"specs/{sc}.json").read_text())
        nav.append(f'<a href="#{sc}">{spec["home_name"].split()[-1]} × {spec["away_name"].split()[-1]}</a>')
    doc = '''<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>双边站位搜索对照</title>
<style>
*{box-sizing:border-box}body{margin:0 auto;padding:36px 3vw 70px;max-width:1520px;background:#f4f6f4;color:#182e32;
font:16px/1.65 system-ui,"PingFang SC",sans-serif;font-variant-numeric:tabular-nums}
header{max-width:1030px}h1{font-size:clamp(27px,3vw,40px);line-height:1.25;margin:10px 0}
h2,h3{margin:0 0 10px}h2{font-size:22px}h3{font-size:16px}
small{letter-spacing:.1em;color:#14685d;font-weight:700}
nav{display:flex;flex-wrap:wrap;gap:8px}a{border-radius:7px;background:#14554d;color:white;text-decoration:none;padding:6px 14px}
section{background:white;padding:clamp(14px,2.4vw,32px);border:1px solid #dfe6e3;border-radius:14px;margin:24px 0;break-inside:avoid}
.scroll{overflow:auto}table{width:100%;min-width:690px;border-collapse:collapse;text-align:right}
th,td{border-bottom:1px solid #e3ebe9;padding:8px}th:first-child{text-align:left}
thead{font-size:14px;color:#506565}tbody td:nth-child(5){font-weight:700;color:#087064}tbody tr:nth-child(2){background:#ebf7f4}
.layouts{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:22px;margin-top:24px}
.grid{display:grid;grid-template-columns:repeat(7,1fr);gap:3px;padding-right:6.7%;container-type:inline-size}
.grid span{aspect-ratio:1.28;background:#f1f5f5;border-radius:6px;display:flex;justify-content:center;align-items:center;font-size:clamp(10px,3.15cqw,15px);letter-spacing:-.04em;line-height:1.1;text-align:center;overflow-wrap:anywhere}
.grid span:nth-child(n+8):nth-child(-n+14),.grid span:nth-child(n+22){transform:translateX(50%)}
.grid .piece{background:#cfe9e3}.grid .main{background:#08695b;color:white;font-weight:700}
.away .piece{background:#f6e2d3}.away .main{background:#994e2a}
.counter{font-size:14px;color:#885033;margin:20px 0 8px}
@media(max-width:1030px){.layouts{grid-template-columns:1fr}.layouts>div{max-width:560px;width:100%;margin:auto}.grid span{font-size:clamp(10px,3.2cqw,16px)}}
</style><header><small>S19　/　离线完整战斗　/　4-2</small><h1>双边站位搜索对照</h1>
<p>每行只复核搜索器最先推荐的站位。对原位测 300 个新种子，对换位测 16 种未参与搜索的站位，每种 30 个新种子。最差 ¼ 是其中最难打的 4 种的均值。加权按原位 35%、换位 65% 估算，平局计半分。</p>
<p>被针对一栏模拟对方看完我方站位再调整。从 48 种应对中挑选一种，再用 60 个独立种子复测我方胜率。双方棋盘均从各自视角看，上方为前排，深色为主力输出。</p>
<p>10 秒组使用 88 个物理核，1000 秒组每场景使用 16 个物理核的 32 个线程。每档每局只搜一次，耗时含启动，记到写文件前。结果只适用于模拟器。</p>
<nav>''' + "".join(nav) + '</nav></header>' + "".join(map(render, SCENES)) + '</html>'
    (OUT / '双边站位搜索对照.html').write_text(doc)


if __name__ == "__main__":
    main()
