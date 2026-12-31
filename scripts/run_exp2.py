import json, random, subprocess, time, sys, statistics
sys.path.insert(0, str(__import__('pathlib').Path(__file__).resolve().parent))
from paths import SIM_BIN, MODEL_BIN, runtime_env, RESULTS_DIR, TORCH_LIB
from meta_boards import build_from_comp

# 我方：舞者 亚索（OP.GG 热门阵容卡，亚索永恩双C，8人口，等级8）
# 为让它更像 AlphaJCC 的后期完全体（9人口 / 上9补蒙多），用 OP.GG 原卡 8 人 + 等级8，与 final_level 一致，避免额外争议
import os
home_lv, home_u, _, _ = build_from_comp(os.environ.get('HOME_COMP', '舞者 亚索'))
# 我方基础摆位（index 0 为常规公式摆位）
# 注意：舞者亚索 8 人列表顺序来自 build_from_comp，先打印确认
print("Home units (OP.GG 舞者 亚索):")
for i,u in enumerate(home_u): print(f"  {i}: {u[0]} {u[1]}* at ({u[2]},{u[3]}) items={u[4]}")

# 找出主C/主坦在 home_u 列表中的下标
idx_of = {u[0]: i for i,u in enumerate(home_u)}
YASUO = next((i for i,u in enumerate(home_u) if u[0]==os.environ.get('CARRY1','DA_Yasuo19')), 1)
YONE  = next((i for i,u in enumerate(home_u) if u[0]==os.environ.get('CARRY2','DA_Yone19')), 2)
TANKS = [i for i,u in enumerate(home_u) if u[0] in ('DA_KSante19',)]
RANGE = [(r,c) for r in range(4) for c in range(7)]
def ok_pos(pos):
    return len(set(pos)) == len(pos)

def opponent_json(name):
    lv, away_u, _, _ = build_from_comp(name)
    return away_u, lv

def run_matchup(opp_name, tag, N_cand=2000):
    away_u, away_lv = opponent_json(opp_name)
    random.seed(42)
    # 生成 2000 个候选摆位
    default = tuple((u[2], u[3]) for u in home_u)
    cands = [default]; seen = {default}
    all_cells = RANGE[:]
    while len(cands) < N_cand:
        if len(cands) % 2 == 0:
            # 结构化采样：主C靠近侧翼/前后排，1-2个诱饵单顶前排，坦位铺前排或分散
            pos = [None]*8
            # 坦克摆法
            tmode = random.choice(['front_pack','spread','one_front_one_back','all_back'])
            avail = set(all_cells)
            if tmode == 'front_pack':
                tcells = random.sample([(3,c) for c in range(7)] + [(2,c) for c in range(7)], k=4)
            elif tmode == 'spread':
                tcells = random.sample([(3,0),(3,3),(3,6),(2,1),(2,5)], k=4)
            elif tmode == 'one_front_one_back':
                tcells = random.sample([(3,random.randint(0,6)), (0,random.randint(0,6))] + all_cells, k=8)[:4]
            else:
                tcells = random.sample([(0,c) for c in range(7)] + [(1,c) for c in range(7)], k=4)
            noncarry = [i for i in range(8) if i not in (YASUO, YONE)]
            random.shuffle(noncarry)
            # 给 4 个前排位放前排子（盖伦/奎桑提/布蕾尔/等）
            front_units = [idx_of.get('DA_KSante19'), idx_of.get('DA_Briar19'), idx_of.get('DA_Nasus19'), idx_of.get('DA_Katarina19')]
            front_units = [u for u in front_units if u is not None][:4]
            used = set()
            for i,c in zip(front_units, tcells):
                if (pos[i] is None) and c not in used: pos[i]=c; used.add(c)
            # 其余非主C随机填
            for i in range(8):
                if pos[i] is None:
                    while True:
                        c = (random.choice([3,2,1,0]), random.randint(0,6))
                        if c not in used: pos[i]=c; used.add(c); break
            # 主C亚索永恩：尝试侧翼、前排单顶、或后排角落
            for ci in (YASUO, YONE):
                while True:
                    r = random.choices([3,2,1,0],[35,30,15,20])[0]
                    col = random.choice([0,1,5,6,2,3,4])
                    if (r,col) not in used: pos[ci]=(r,col); used.add((r,col)); break
            sig = tuple(pos)
            if ok_pos(sig) and sig not in seen:
                seen.add(sig); cands.append(sig)
        else:
            pos = tuple(random.sample(all_cells, 8))
            if pos not in seen:
                seen.add(pos); cands.append(pos)

    # 写模型输入并打分
    model_in = []
    boards = []
    for i, pos in enumerate(cands):
        h = [list(u) for u in home_u]
        for k in range(8): h[k][2], h[k][3] = pos[k]
        b = {"stage":4,"round":2,"home":h,"away":away_u,"home_level":home_lv,"away_level":away_lv}
        boards.append(b)
        model_in.append(json.dumps(b, ensure_ascii=False))
    open(RESULTS_DIR / f'exp_{tag}_model_in.jsonl','w').write("\n".join(model_in)+"\n")
    t0 = time.time()
    out = subprocess.run([MODEL_BIN, str(RESULTS_DIR / f'exp_{tag}_model_in.jsonl'), '--batch', '256'],
                         capture_output=True, text=True, env=runtime_env()).stdout
    t_model = time.time() - t0
    open(RESULTS_DIR / f'exp_{tag}_model_out.jsonl','w').write(out)
    mr = [json.loads(l) for l in out.strip().split('\n')]
    # 模型排序指标：win_draw 近似 = (1-draw)*win + 0.5*draw （注意 draw 字段是相对另一类归一化后的条件概率，直接取 win 排序差异很小）
    mwin = [m['win'] for m in mr]

    # 选择精算样本：基线 + 模型 Top-50 + 模型 Bottom-50 + 随机 50（模型外） 共 201 组，每组 30 seeds
    top50 = sorted(range(N_cand), key=lambda i: -mwin[i])[:50]
    bot50 = sorted(range(N_cand), key=lambda i: mwin[i])[:50]
    in_top = set(top50)
    rng = random.Random(123)
    rand50 = rng.sample([i for i in range(1,N_cand) if i not in in_top], 50)
    sel = [0] + top50 + bot50 + rand50
    jobs = []
    for j,i in enumerate(sel):
        b = dict(boards[i]); b['id'] = f"s{j}_c{i}"; b['seeds'] = 30
        jobs.append(json.dumps(b, ensure_ascii=False))
    open(RESULTS_DIR / f'exp_{tag}_sim_in.jsonl','w').write("\n".join(jobs)+"\n")
    t0 = time.time()
    subprocess.run([SIM_BIN, str(RESULTS_DIR / f'exp_{tag}_sim_in.jsonl'), str(RESULTS_DIR / f'exp_{tag}_sim_out.jsonl'), '8'], check=True, env=runtime_env())
    t_sim = time.time() - t0
    sim = {json.loads(l)['id']: json.loads(l) for l in open(RESULTS_DIR / f'exp_{tag}_sim_out.jsonl')}
    groups = {
        'baseline': [0],
        'model_top50': [1+k for k in range(50)],
        'model_bot50': [51+k for k in range(50)],
        'random50': [101+k for k in range(50)],
    }
    summary = {"opp": opp_name, "t_model_s": t_model, "t_sim_s": t_sim, "n_sim_fights": len(sel)*30, "groups": {}}
    for g, js in groups.items():
        wds = [sim[f"s{j}_c{sel[j]}"[-len(f's{j}_c{sel[j]}'):]] if False else sim[[k for k in sim if k.startswith(f"s{j}_")][0]]['win_draw'] for j in js]
        wins = [sim[[k for k in sim if k.startswith(f"s{j}_")][0]]['win'] for j in js]
        draws = [1 - sim[[k for k in sim if k.startswith(f"s{j}_")][0]]['win_draw'] - sim[[k for k in sim if k.startswith(f"s{j}_")][0]]['win'] for j in js]
        summary['groups'][g] = {"mean_win_draw": statistics.mean(wds), "mean_win": statistics.mean(wins), "max_win_draw": max(wds), "min_win_draw": min(wds)}
    best_j = max(range(len(sel)), key=lambda j: sim[[k for k in sim if k.startswith(f"s{j}_")][0]]['win_draw'])
    summary['best_overall'] = {'id': sel[best_j], 'group': ('baseline' if sel[best_j]==0 else 'model_top50' if sel[best_j] in top50 else 'model_bot50' if sel[best_j] in bot50 else 'random50'), 'win_draw': sim[[k for k in sim if k.startswith(f"s{best_j}_")][0]]['win_draw'], 'model_win': mwin[sel[best_j]]}
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    # save detail
    detail = []
    for j,i in enumerate(sel):
        r = sim[[k for k in sim if k.startswith(f"s{j}_")][0]]
        grp = 'baseline' if j==0 else 'model_top50' if j<=50 else 'model_bot50' if j<=100 else 'random50'
        detail.append({"cand_idx": i, "grp": grp, "model_win": mwin[i], "sim_win_draw": r['win_draw'], "sim_win": r['win'], "wins": r['wins'], "draws": r['draws'], "n": r['n'], "pos": cands[i]})
    json.dump(detail, open(RESULTS_DIR / f'exp_{tag}_detail.json','w'), ensure_ascii=False, indent=2)

if __name__ == '__main__':
    opp = sys.argv[1]
    tag = sys.argv[2]
    run_matchup(opp, tag)
