# 完整战斗双边站位搜索

本机多对手连续搜索见 [持续站位搜索 P0.5](持续站位搜索.md)。可用 1 至 8 个战斗线程监听棋盘文件，增量补算并随时读取综合推荐。

原有双边实验入口为 [summit1000.rs](summit1000.rs)，默认常驻程序为 `duel_pace`，初版策略对照程序为 `duel_policy2`，历史常驻程序为 `duel_warm`。只做离线模拟。给定双方棋盘，推荐 `best_pos_list_robust[0]`，坐标按己方原棋子顺序返回。行 0 是后排，行 3 是前排。输出不改变装备、星级或阵容。输入可见 [specs](specs/)，各配置的角色和射程仅用于生成候选。首轮大成阵容测试为 4-2，无强化符文，双方均为 50 金币。

### 按完整战斗场数比较搜索

使用 `bin/duel_pace` 常驻程序，启动方式为 `bash run_bilateral.sh serve`。在常驻进程中发送 `{"op":"curve","strategy":"v1","games":500,"trial":0,"seconds":10,"spec":...}`。指定 `seconds` 时必须不超过 10 秒，计时从进程开始读取该条请求后算起。测试另从客户端写入到读回计时，每次只发一个请求。离线曲线可省略 `seconds`，按指定场数完整跑完。可选 `pace:true` 先根据已经完成的矩阵批次数和耗时估计下一档耗时，时间不够就返回最近一次终选。启用此选项不会提前判定任何一场战斗的胜负。

- 支持 100、250、500、1000、2000、5000、10000 场。每档都对候选、输入默认站位和上一档首选重新配对终选，当场锁定第一套。后续沿用前面的探索数据和胜者，累计成本包含之前每次终选。一次跑至 1 万场就能取得七个预算的决定，不能把七档场数再相加。两版都用这套分配规则，和历史的固定 1 万场方案分别报告。
- 先按胜平负计分，平局计半。曲线使用引擎 `fight_entries` 结算的对敌扣血减自身扣血作为微小的同分偏好。复核沿用 35% 原位、65% 未见换位的综合分，不加扣血奖励。原来的 `op=search` 保持旧评分。
- 一个我方站位 × 一个对方站位 × 一个种子计一场。`total_games` 含截止前已派给执行线程并承诺跑完的战斗，`games_done` 是发出结果前已收到的场数，`paired_games` 只计整批配齐、已经用于评分的场数。终选结果只在完整档位更新，`checkpoints[-1].total_games` 是实际交付所依据的最近一档。反制复用收益矩阵的列，因此另计为零。总场数等于探索和终选之和。启动预热和独立验收分别统计。未达首档则返回原位并标记 `verified=false`。
- 双方可各自传入 `home_augments`、`home_charms`、`home_health`、`home_health_max`、`home_gold` 和相应 `away_` 字段。显式 null、装备清单不完整会拒绝运行。旧完整样例省略上述状态时仍按无强化、无符咒、初始血量和 50 金的控制条件模拟。不要用省略字段来代表未知。传入强化 ID 仅启用原核独立战斗支持的部分，选择时生成的道具、额外棋子或跨局叠层仍需另行还原。
- [七人口观测](../scripts/distill/seven/home.json) 原样保留，未知装备、强化、对手状态和回合不作为真值。另建 [受控镜像](results_data/count_first/seven_synthetic.json) 测试站位算法。保留棋子、星级、位置和盖伦的两件已知装备。假设双方都是这七人，4-2、100 血、50 金、拥抱 II、无符咒，另给奎桑提石像鬼、永恩饮血、亚索饮血及泰坦，其余无额外装备。该局不代表用户实战。
- 复现时将 `results_data/count_first/seven_synthetic.json` 复制到实验目录的 `specs/`，保留与旧版不同的输出目录。执行 `python3 run_curve.py --bin bin/duel_pace --out results/curve_new` 后执行 `python3 run_curve.py --bin bin/duel_pace --out results/curve_new --pace-only`。计时使用 64 个物理核，离线和复核使用相同核心的 128 个线程。每场景每版各 3 次，排除所有预算和双方策略搜索过的对手布局，原位复核 96 个独立种子，换位复核 16 种布局各 12 个种子。仅计实际交付首选，重复布局只验收一次。

### 历史 V1/V2 对照的战斗输入范围

| 机制 | 这批 V1 和 V2 对照的实际行为 |
|---|---|
| 棋子、星级、站位、物品、等级和回合 | 双方都传给原版战斗核。每位棋子的装备随棋子移动，双方视角由引擎转换。 |
| 羁绊及转职 | 原核先穿戴装备，再按上场棋子和动态贡献计算当场羁绊档位。烬阵容含 `DA_Hitmaker19_Emblem`。依赖历史层数、特殊选择或额外场上对象的效果没有逐项验证。 |
| 海克斯强化、战斗符咒 | 历史搜索和验收均向 `fight_full` 传递四个空列表。新增的按场数搜索已支持传入这些字段。 |
| 玩家和跨回合状态 | 双方金币固定为 50，玩家血量沿用新建对局的初始值。没有从真实整局恢复跨回合叠层、任务、强化生成的独立单位等状态。 |

[战斗调用](summit1000.rs#L277) 和 [模拟器实现](patches/crates_tft-engine_src_engine_match.rs#L593) 决定上述口径。另一个[七人镜像诊断](../scripts/distill/seven/probe_summary.json)验证了部分强化可以通过战斗参数生效。该诊断独立于本次策略对照，不能把无强化结果直接外推至有强化对局。

### V1 和 V2 策略对照

**默认保留 V1。** [交互对照页](results_data/matrix_ab/双边策略对照.html) 可切换预算、查看默认站位基线和三次实际结果，并按不同的不动概率重算分数。[归档目录](results_data/matrix_ab/) 保存 84 份搜索输出、11 份独立复核和汇总。执行 `python3 summarize_policy.py` 会检查预算、首选、概率和换位集后重建报告。

| 预算 | 对局数 | 默认加权 | V1 加权 | V2 加权 | 默认换位 | V1 换位 | V2 换位 | V1 最低均值 | V2 最低均值 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 常驻 10 秒 | 11 | 25.03% | 51.85% | 51.05% | 27.65% | 45.55% | 45.53% | 44.25% | 40.58% |
| 固定 1 万场 | 3 | 3.72% | 54.85% | 54.56% | 5.73% | 34.84% | 35.82% | 42.93% | 49.83% |

10 秒组 V2 在 3 个对局领先、2 个持平、6 个落后。V1 和 V2 最慢分别为 9.45 秒和 9.33 秒。每个终选对手平均分到 4.36 和 1.64 个种子，三次加权分的标准差在各场景平均为 6.86 和 10.41 个百分点。V2 覆盖的布局更多，重复结果波动也更大。不能单凭这一轮把差距归因于某个改动。

固定场数组仅测亚索对烬、亚索对金克丝、凯尔对烬。两版平均每次约 163 秒。V2 三次最低分的场景平均值提高 6.90 个百分点，加权均值下降 0.29 个百分点。两档的场景集不同，不能用上表两行相减估算算力收益。仅看相同的三个场景，10 秒 V1、V2 加权分分别为 18.55%、26.67%。

本批使用提交 `e5b59b9` 编译的程序。之后将我方混合策略的累计概率改成先计整数次数再除以 192，避免浮点累加使概率略大于 1，未改变评分或排名规则。每份复核都保存了实测程序的摘要。复现实验使用新目录，避免混入旧二进制的结果。

#### 调用与判定

V1 对应提交 `07f3a00` 的常驻版。实验使用同一个二进制和战斗逻辑，服务启动时通过 `BIN=bin/duel_policy2 bash run_bilateral.sh serve` 指定程序。每次请求分别传 `"strategy":"v1"` 或 `"strategy":"v2"`。没传策略时保持 V1。切换请求不会复用上一轮的推荐结果。

```python
# 用示例观察次数估算对方的动作分布。没有观察记录时省略 history。
request = dict(id="example", strategy="v2", seconds=10, trial=0, spec=spec,
               history=dict(stay=4, carry=2, front=1, swap=1, other=0))
```

- V2 先在不动、主力换位、前排横移或换排、两人互换和其他动作之间分配概率。初始假设为不动 35%，其余四类均分 65%。已有观察次数与相当于 10 次观察的初始分布相加，再归一化。`stay_prob` 可显式覆盖不动概率。某轮只在实际抽中的动作类型之间分配换位概率，同类布局均分。没有使用真人样本拟合概率。
- 默认将换位概率的 25% 留给主动针对，其余按上述行为分布计分。这个比例由 `counter_share` 控制。每批完整战斗得到收益矩阵后，在矩阵上做 192 次虚拟对弈。双方轮流选择针对对方累计策略的最佳响应。用我方混合策略保留互补的父代，并针对该混合策略更新对手候选。最后一轮加入默认站位、近期优胜者与最新候选，在更多对手布局上配对复核。
- `game.home_mix` 给出我方支持集及概率。`opponent_prior` 和 `opponent_mix` 按 `opponents` 顺序列出行为假设与加入主动针对后的分布。`subgame_gap` 是当前有限矩阵的上下界差，仅用于检查近似求解。实际推荐仍取 `best_pos_list_robust[0]`，即针对最终对手分布评分最高的一个合法站位。独立验收不按复核结果回选，也不把混合策略的估值当成首选实测值。
- 传 `"games":10000` 时省略 `seconds`，双方至少三人。这是离线固定场数模式，耗时不受 10 秒限制。V1、V2 均以 170×4 场开局，10 轮各 104×7 场，终选 12×17×10 场，严格合计 10000 场。V1 沿用原版评分、候选生成和反制规则，原来按耗时分配的批次改为两版共用的固定批次。

在服务器实验目录执行 `OUT="results/ab_$(date +%Y%m%d_%H%M%S)" bash run_policy_ab.sh`。计时用 CPU 64–191 的 64 个物理核，固定场数与复核用同一组核的 128 个逻辑线程。每组试验的前后顺序交替，每档每场景重复三次。用独立的 96 个原位种子、16 种换位各 12 个种子复核，换位集排除同场景两版所有预算下的对手棋盘。固定按原位 35%、换位 65% 计算独立加权分。场景等权，报告默认站位基线和每个场景三次中最低分的平均值。

默认策略切换条件在复核前确定。两档加权均值、10 秒组换位均值和各场景最差一次的平均表现均需提升，且 10 秒组每次均应按时返回。样本只有三次，结果只能支持本批工程选择。

### 常驻搜索与 3–7 人口

在 Linux 实验目录执行 `bash run_bilateral.sh serve` 启动 88 个物理核的独立进程。保持标准输入打开，收到第一行 `ready=true` 后，每次写入一行 JSON，读取一行结果。进程串行接收请求，上一条返回后再发送下一条。关闭输入会等正在进行的完整战斗结束后退出。没有网络监听或开机启动。建议一整局复用一个进程，局间退出回收内存。

```python
import json
import subprocess
from pathlib import Path

with subprocess.Popen(["bash", "run_bilateral.sh", "serve"], text=True,
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE) as solver:
    assert json.loads(solver.stdout.readline())["ready"]
    for scene in ("yasuo_vs_jhin", "jhin_vs_vayne"):
        spec = json.loads(Path(f"specs/{scene}.json").read_text())
        print(json.dumps({"id": scene, "seconds": 10, "spec": spec}), file=solver.stdin, flush=True)
        answer = json.loads(solver.stdout.readline())
        if answer.get("verified"):
            print(scene, answer["best_pos_list_robust"][0], answer["final_reranked"])
        else:
            print(scene, answer.get("error", "未完成首轮配对"))
```

- `spec` 必须包含 `stage`、`round`、`home`、`away`。棋子按 `[数据名, 星级, 行, 列, 装备列表]` 排列。只接受玩家对战回合。省略等级时分别按双方上阵数推断，等级和人数不一致时传 `home_level` 和 `away_level`。小阵容可参考 [构造样例](check_resident.py)。
- 每次请求复用规则、商店数据、线程、脚本镜像与编译缓存，重新建立双方棋盘、回合和可变战斗状态。结果队列按批隔离。常驻接口的 `startup_sec` 是请求解析至搜索前的时间，首次进程预热时间单独放在 `warmup_sec`。
- 复核原位可发送 `{"op":"eval","spec":...,"seeds":64,"seed_base":999999937}`，返回胜率与存活差。该操作完整跑完指定种子数，不套用搜索时间预算。
- [常驻测试结果](results_data/resident/summary.json) 以同一进程依次测试 3–7 人口和 8 对 9。每档一个样例，3–7 人口为构造的低费棋盘。原位两种摆法用 64 个新种子在常驻和独立进程各复核一次，换位用排除搜索棋盘的 16 种布局各 30 个种子。数组顺序为默认站位、搜索首选。5 人口对换位从 87.5% 降到 62.1%，应将功能支持和决策收益分开判断。

同一版本、同一亚索对烬棋盘、88 个物理核，10 秒预算。冷启动 3 次平均 607 场配对战斗，预热一次 2.54 秒后[连续 6 次](results_data/resident/repeat.json)平均 840 场，增加 38.4%。首尾常驻内存从 8.43 GiB 升至 8.87 GiB，尚未验证全天持续运行。

| 人口 | 回合 | 请求往返 | 配对场数 | 对原位基线 | 对原位首选 | 换位基线 | 换位首选 |
|---|---|---:|---:|---:|---:|---:|---:|
| 3 | 2-1 | 8.89 秒 | 5385 | 0% | 100% | 45.8% | 66.9% |
| 4 | 2-3 | 8.95 秒 | 4230 | 0% | 100% | 31.3% | 65.4% |
| 5 | 2-5 | 8.98 秒 | 3417 | 46.9% | 98.4% | 87.5% | 62.1% |
| 6 | 3-2 | 8.93 秒 | 2094 | 100% | 100% | 91.0% | 99.0% |
| 7 | 4-1 | 8.95 秒 | 1650 | 100% | 100% | 100% | 100% |

### 首轮对照结果

[双边站位搜索对照页](results_data/duel_v2/双边站位搜索对照.html) 可离线打开。复核数据在 [results_data/duel_v2](results_data/duel_v2/)。在本目录执行 `python3 render_bilateral.py` 可从归档 JSON 和 S19 英雄表重新生成页面。

基线为我方保持输入棋盘的默认站位，不做搜索。对原位指对手保持初始布局，对换位指对手采用同一批 16 种未见布局时的平均得分。

| 双方阵容 | 基线对原位 | 基线对换位 | 10 秒对原位 | 10 秒对换位 | 1000 秒对原位 | 1000 秒对换位 | 1000 秒被针对 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 亚索对烬 | 0% | 0.4% | 39.3% | 14.2% | 100% | 25.4% | 0% |
| 亚索对金克丝 | 0% | 0% | 44.3% | 16.9% | 98.3% | 24.4% | 1.7% |
| 凯尔对烬 | 0% | 9.6% | 0.3% | 15.6% | 95.3% | 64.4% | 0% |
| 烬对薇恩 | 100% | 100% | 100% | 100% | 100% | 100% | 100% |
| 阿狸对薇恩 | 100% | 100% | 100% | 100% | 100% | 100% | 100% |
| 前三局均值 | 0% | 3.3% | 28% | 15.6% | 97.9% | 38.1% | 0.6% |
| 五局均值 | 40% | 42% | 56.8% | 49.3% | 98.7% | 62.8% | 40.3% |

最后两局默认布局也全部获胜。其余三局默认对原位全负，对未见换位的平均得分从默认的 3.3% 提高到 10 秒的 15.6%、1000 秒的 38.1%。只计首选，未按验收表现回选。每场景每档只跑了一次，均为 trial 0。原位 300 个新种子，16 种换位各 30 个新种子。每档使用的物理核数不同，不能按墙钟比推算加速倍数。

短预算使用 88 物理核，文件发布用时 8.790–9.177 秒，配对战斗 507–1269 场。长预算按场景分组，每组 16 物理核，发布用时 977.206–982.942 秒，配对战斗 20978–46647 场。运行时未导入历史优解。代码版本为 `bc8ce88`，服务器程序 SHA-256 记录在每份验证 JSON 的 engine 字段。该批结果尚不能说明搜索能稳定在 10 秒内达到 90% 双边胜率，也不证明全局最优。

### 方法

- 初始池含当前摆法、镜像、按射程和角色生成的布局、随机布局。每轮用同一批对手和相同随机种子完整打完，平局记 0.5 分。按原位 35%、换位均值 65% 选优，另加 0.015 倍的加权存活人数差（除以 10）帮助区分同分候选。该权重是实验假设，尚无真人换位频率数据。
- 最优的不同站位进入下一轮。对手按我方前五名的战果排序，保留让我方得分最低的应对，加入新换位和对反制的局部修改。终选重新配对复核。单边对照使用 `single_deep`，只评对手原位。
- 搜索计入数据加载、预热和选优，结果通过原子重命名发布。未完成的一轮种子不参与排名。已开战的工作线程会在结果发布后自然跑完，调用方可在结果文件出现时读取，不必等进程退出。`actual_search_wall_ms` 记到写文件前，`OUTPUT` 行记到文件发布后。没有完成首轮时只返回原位并设置 `verified=false`。正式复核要求完成终选。
- 搜索记录所有送入对战的对手布局。复核时取不同预算的并集过滤换位测试集，另用未见种子复测原位。独立反制测试允许重用常见换位，从 48 个动作中按 4 个种子探测最克制的动作，再用 60 个其他种子复测。它模拟对方看到我方最终布局再应对，不能当作普通换位胜率。
- 本目录旧版实验中的重格、换位无效、按序号选反制、槽位复用和只按原位选父代问题已在新入口修正。旧输出只作历史参考，不能混入新验收。

### 复现

以下命令从实验目录执行，预期 `src` 为已应用项目 [模拟器补丁](../patches/README.md) 的 Rust 工作区。使用 96 物理核 EPYC 的 CPU 16–191，另留 0–15 给其他引擎实验。每次对照请独立设置 OUT，避免混入旧运行。

```bash
mkdir -p bin src/crates/tft-engine/examples/duel
install -m644 duel/strategy.rs duel/curve.rs src/crates/tft-engine/examples/duel/
install -m644 summit1000.rs src/crates/tft-engine/examples/duel.rs
export RUSTFLAGS="-C target-cpu=native" TFT_DATA="$PWD/src/data"
cargo test --release --manifest-path src/Cargo.toml --features tft-engine/system-alloc --example duel
cargo build --release --manifest-path src/Cargo.toml --features tft-engine/system-alloc --example duel
install -m755 src/target/release/examples/duel bin/duel_pace
export BIN=bin/duel_pace
python3 check_resident.py --out "results/warm_$(date +%Y%m%d_%H%M%S)"
python3 -m unittest -v test_bilateral
export ROOT="$PWD" OUT="results/duel_$(date +%Y%m%d_%H%M%S)"
bash run_bilateral.sh short
bash run_bilateral.sh long
python3 validate_bilateral.py --bin "$BIN" --out "$OUT"
```

单场示例使用 88 个物理核，最后的可选参数是已知合法初始站位列表，基准测试未使用。

```bash
cpus=$(seq -s, 16 2 190)
LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2 taskset -c "$cpus" \
  bin/duel_policy2 search specs/yasuo_vs_jhin.json bilateral_coop 10 88 0 answer.json "$cpus"
```

## 早期对照工具



| 文件 | 用途 |
| --- | --- |
| `opt_game.rs` | 早期 Rust 搜索器（`EngineFight::fight_full` + `BoardOverride` 路径）。支持单边爬山（`fixed`）、双边博弈爬山（`pos` / `hyb50` / `hyb70`，`mean` / `softmin` / `cvar25` 适应度）、预计算候选池导入导出（`INIT_POOL_JSON` / `EXPORT_TOP_JSON`）、热机后精确墙钟预算控制。 |
| `hillclimb_server.rs` | 吞吐压测、轨迹采样（早停误判分析）、坐标上升/多岛爬山等对照算法实现（`bench` / `trace` / `climb` / `evalpos` 模式）。 |
| `specs/*.json` | 11 组基于 OP.GG 热门阵容的对战配置（舞者亚索 vs 古典乐烬 / 花式射手薇恩 / 爵士乐金克丝 / 舞者佛耶戈 / 爵士乐凯尔、编舞师阿狸 vs 古典乐烬）。 |
| `patches/` | 为消除多核并发瓶颈而修改的引擎文件副本（线程本地动态 Name、早停/阶段计时钩子；原版接口完全保持兼容）。 |
| `analyze_early_stop.py` | 早停规则触发率、节省时间占比、对真实胜局的误杀率分析脚本。 |
| `run_server_suite.py` | 服务器批量压测编排脚本（含绑核策略、jemalloc 环境变量）。 |

## 在 192 核服务器上复现

服务器目录 `/root/sim_hc/`：

```bash
# 1. 构建优化后的引擎示例（system-alloc 关闭 PoolAlloc，避免 mprotect 引起的全局 mmap_lock 自旋）
#    并将 opt_game.rs / hillclimb_server.rs 放到 /root/sim_hc/src/crates/tft-engine/examples/ 下
ssh root@47.116.29.218
cd /root/sim_hc/src
export PATH=/root/sim_hc/.cargo/bin:$PATH CARGO_HOME=/root/sim_hc/.cargo RUSTUP_HOME=/root/.rustup
RUSTFLAGS="-C target-cpu=native" cargo build --release --features tft-engine/system-alloc --example opt_game
RUSTFLAGS="-C target-cpu=native" cargo build --release --features tft-engine/system-alloc --example hillclimb_server

# 2. 运行前设置运行时环境（jemalloc 显著减少多线程分配锁争用；TFT_DATA 指向模拟器数据目录）
export TFT_DATA=/root/sim_hc/src/data
export LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2
export MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always"

# 3. 单次搜索（budget_sec 为精确墙钟预算；skip_val=1 表示先只跑搜索，验证另行批量跑新种子）
./target/release/examples/opt_game search specs/yasuo_vs_jhin.json beam 1 96 0 /tmp/out.json fixed mean 1 200 safe5
```
