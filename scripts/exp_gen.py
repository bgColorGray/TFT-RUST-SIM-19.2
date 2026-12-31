import sys, pathlib
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from paths import SIM_DIR, MODEL_DIR
import json, random

random.seed(2026)
# 永恩亚索体系 (8 人口, 9 级) — 棋子均为 S19/19.2 数据内存在的单位
# 主C: 永恩(Yone)、亚索(Yasuo)；主坦: 盖伦(Garen)、蕾欧娜(Leona)；前排/副C: 蔚/芮尔? 用确定存在的名字:
# 已知存在: DA_Yone19, DA_Yasuo19, DA_Garen19, DA_Leona19, DA_Briar19, DA_Kayle19, DA_Aphelios19, DA_TwistedFate19, DA_Rakan19, DA_Jinx19, DA_Kaisa19, DA_Vi19, DA_Nasus19, DA_Ezreal19, DA_Smeech19
home_template = [
    ("DA_Yone19", 2, ["DA_Bloodthirster","DA_GuardianAngel"]),  # items 稍后映射到 vocab 存在的
]
vocab = json.load(open(MODEL_DIR / 'model/vocab.json'))
items_ok = set(vocab['items'])
def pick_items(lst):
    return [x for x in lst if x in items_ok][:3]

YONE_ITEMS = pick_items(["DA_InfinityEdge","DA_Bloodthirster","DA_HandOfJustice"])
YASUO_ITEMS = pick_items(["DA_InfinityEdge","DA_GuinsoosRageblade","DA_LastWhisper"])
GAREN_ITEMS = pick_items(["DA_WarmogsArmor","DA_GargoyleStoneplate","DA_DragonsClaw"])
LEONA_ITEMS = pick_items(["DA_BrambleVest","DA_SunfireCape","DA_IonicSpark"])
YONE_ITEMS = YONE_ITEMS or ["DA_InfinityEdge","DA_Bloodthirster"]
YASUO_ITEMS = YASUO_ITEMS or ["DA_GuinsoosRageblade","DA_LastWhisper"]
print("items:", YONE_ITEMS, YASUO_ITEMS, GAREN_ITEMS, LEONA_ITEMS)

# 我方 8 人 (名字, 星级, 装备) —— 站位在生成候选时填
HOME = [
    ("DA_Yone19", 2, YONE_ITEMS),
    ("DA_Yasuo19", 2, YASUO_ITEMS),
    ("DA_Garen19", 2, GAREN_ITEMS),
    ("DA_Leona19", 2, LEONA_ITEMS),
    ("DA_Briar19", 2, []),                  # 1? Briar 3费
    ("DA_Vi19", 1, []),                     # 5费副坦
    ("DA_TwistedFate19", 1, pick_items(["DA_SpearOfShojin","DA_JeweledGauntlet"])),  # 卡牌 5费, 远程挂重伤/副C, 也可被当诱饵单顶
    ("DA_Kayle19", 1, []),                  # 远程挂件
]

# 对手：厄斐琉斯九五/月男主C 型后排阵容 (8 人口, 9 级) —— 都是公开可见的对手棋盘
AWAY = [
    ("DA_Aphelios19", 2, pick_items(["DA_GuinsoosRageblade","DA_InfinityEdge","DA_LastWhisper"])),
    ("DA_Ashe19", 2, pick_items(["DA_GuinsoosRageblade","DA_SpearOfShojin"])),
    ("DA_Kayle19", 2, pick_items(["DA_JeweledGauntlet","DA_ArchangelsStaff"])),
    ("DA_Rakan19", 2, GAREN_ITEMS[:2]),
    ("DA_Sett19", 2, []),
    ("DA_Nasus19", 2, []),
    ("DA_Smeech19", 1, pick_items(["DA_JeweledGauntlet","DA_ArchangelsStaff"])),
    ("DA_Ezreal19", 2, []),
]
AWAY_POS = [(3,3),(3,4),(2,5),(0,5),(2,1),(0,0),(3,0),(1,6)]  # 对手固定摆位

away_units = [[n, s, r, c, it] for (n,s,it),(r,c) in zip(AWAY, AWAY_POS)]

# 我方“常规公式站位”（人类默认摆法：盖伦蕾欧娜顶前排，永恩亚索第二排侧翼，其余后排抱团）
default_pos = [(2,3),(2,2),(3,3),(3,4),(3,5),(3,2),(0,5),(0,2)]
default_home = [[n, s, default_pos[i][0], default_pos[i][1], it] for i,(n,s,it) in enumerate(HOME)]

# 生成 2000 个去重候选站位（4行×7列，不重叠）
# 混合策略：一部分随机撒 + 一部分基于“单顶诱饵/主C侧翼切入”结构化扰动
all_hexes = [(r,c) for r in range(4) for c in range(7)]
cands = []
seen = set()
def add(hpos):
    sig = tuple(hpos)
    if sig in seen: return False
    seen.add(sig); cands.append(sig); return True
add(tuple(default_pos))
# 手工特征候选：单顶卡牌/亚索/永恩/盖伦、沉底盖伦、左右镜像等
import itertools
specials = []
for lone_idx in [0,1,6]:  # 永恩/亚索/卡牌单顶第一排
    for col in [0,1,3,5,6]:
        for back_idx_row in [0,2,3]:
            pos = list(default_pos)
            pos[lone_idx] = (3, col)  # row 3 是己方最前排（模型说明 row 0 back -> 3 front）
            # 把永恩亚索其中之一藏后排/侧翼
            for carry_idx in [0,1]:
                p2 = list(pos)
                if carry_idx != lone_idx:
                    p2[carry_idx] = (0 if back_idx_row==0 else back_idx_row, random.randint(0,6))
                specials.append(tuple(p2))
for s in specials: add(s)
# 剩余随机填充（保证坦克有一定比例在前排，但故意保留 20% 完全随机布局以覆盖奇怪解）
while len(cands) < 2000:
    if random.random() < 0.75:
        # 半结构化：1-3 个单位放前排(3行)，2 个主C放侧翼或前排，其余后排
        pos = []
        used = set()
        for i in range(8):
            for _ in range(100):
                if i in (0,1):
                    r = random.choices([3,2,1,0],[45,25,20,10])[0]
                    c = random.choice([0,1,2,3,4,5,6])
                elif i in (2,3):
                    r = random.choices([3,2,1,0],[60,30,5,5])[0]
                    c = random.randint(0,6)
                else:
                    r = random.choices([3,2,1,0],[15,10,15,60])[0]
                    c = random.randint(0,6)
                if (r,c) not in used: break
            used.add((r,c)); pos.append((r,c))
        add(tuple(pos))
    else:
        pos = random.sample(all_hexes, 8)
        add(tuple(pos))

cands = cands[:2000]
out_model = []
meta = []
for i, pos in enumerate(cands):
    h = [[n, s, pos[k][0], pos[k][1], it] for k,(n,s,it) in enumerate(HOME)]
    b = {"stage":4,"round":2,"home":h,"away":away_units,"home_level":9,"away_level":9}
    out_model.append(json.dumps(b, ensure_ascii=False))
    meta.append({"id": f"c{i}", "pos": pos})

open('exp2000_model_in.jsonl','w').write("\n".join(out_model)+"\n")
json.dump(meta, open('exp2000_meta.json','w'))
json.dump({"default_pos": default_pos}, open('exp2000_default.json','w'))
# also write a baseline evaluation job format file with home_level/away_level/seeds defaults
print("generated", len(cands), "unique candidates (incl. default at index 0)")
