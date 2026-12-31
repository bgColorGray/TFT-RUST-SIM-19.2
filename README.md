# jcc-ai：金铲铲 / TFT 站位求解与 AI 调研

围绕 2026-12-30「AlphaJCC 账号打上金铲铲 Q 区第一」事件的调研与站位算法验证项目。

当前结论一句话：**“模型粗筛 + 模拟器精算”里现成的胜率预测模型在站位问题上不可靠；直接用模拟器（`EngineFight`）做爬山搜索能找到大量把热门阵容打穿的反直觉站位（新种子复核约 99% 胜率），但离线计算成本是分钟级，实战落地需要预计算/查表或更轻的蒸馏模型。**

## 目录结构

```
.
├── README.md                              # 本文件
├── 金铲铲AI国一_调研报告.html             # 调研 + 实测报告（推荐阅读版）
├── 金铲铲AI国一_调研与实现方案复盘.md      # 报告 Markdown 源
├── scripts/                               # 我们写的实验脚本
│   ├── paths.py                           # 项目路径与运行环境辅助（SIM_BIN / MODEL_BIN / runtime_env）
│   ├── meta_boards.py                     # 从 OP.GG 阵容卡生成常规摆位棋盘
│   ├── hillclimb_exp.py                   # 纯模拟器爬山搜索（mutate / crossover / eval_batch）
│   ├── random_exp.py                      # 等预算随机搜索对照组
│   ├── run_exp.py / run_exp2.py           # “模型粗筛 2000 → 模拟器精算”实验
│   └── ...
├── third_party/                           # 第三方开源仓库（本地有修改/编译产物）
│   ├── TFT-RUST-SIM-19.2/                 # github.com/luiisfindme-art/TFT-RUST-SIM-19.2（MIT，提交 8c8c235）
│   │   └── crates/tft-engine/examples/    # 我们新增的批跑/单场示例（见下）
│   ├── TFT-FIGHT-MODEL-19.2/              # github.com/luiisfindme-art/TFT-FIGHT-MODEL-19.2（MIT，提交 afc0509）
│   ├── jcc-meta-data/                     # github.com/Wake-7/jcc（仅取 S19 OP.GG 阵容统计 data/s19 用）
│   ├── jkchess-decision-model-showcase/   # github.com/hongjunqiu/jkchess-decision-model-showcase（决策模型案例）
│   └── reference_readmes/                 # 其他开源项目的 README 存档
├── envs/torch211_env/                     # Python venv：torch==2.11.0（给 tch 0.24 提供 libtorch）
├── results/                               # 实验输入输出 JSON/JSONL 与日志（batches/ 为每次批跑临时文件）
├── evidence/                              # AlphaJCC 事件原始素材：视频、抽帧、音频、ASR 转写
└── docs/                                  # 后续文档
```

## 自建示例与编译说明

`third_party/TFT-RUST-SIM-19.2/crates/tft-engine/examples/` 下新增了本次验证用的示例：

| 示例 | 用途 |
| --- | --- |
| `eval_cands.rs` | 多线程批量评估器，真实对局路径 `EngineFight::fight_full` + `BoardOverride`；支持 `seed_base` 以区分搜索/验收种子 |
| `match_fight_standalone.rs` | 单组棋盘用 `EngineFight` 跑 N 个 seed，并打印每单位伤害报告（诊断用） |
| `fight_case.rs` / `fight_batch.rs` | `fight_play` 回放器路径（注意：现造棋盘不要用这条路径，默认 `first_update_in_start_frame=false` 会导致与真实对局不一致） |
| `match_one.rs` | 跑一整局随机 bot 比赛并输出引擎统计（缺原生函数、errors、timeouts） |
| `fight_demo.rs` | 最小单场演示 |

**重要**：二进制内嵌编译时的 `CARGO_MANIFEST_DIR` 来找 `data/`。如果在别的机器/路径拉这个仓库，需要重编（`touch crates/tft-*/src/lib.rs && cargo build --release --examples`），或者运行时设置环境变量 `TFT_DATA` / `TFT_ROOT`。`scripts/paths.py` 的 `runtime_env()` 已自动设置。

## Git 版本管理与第三方源码恢复

本项目根目录的 Git 远端指向我们从上游模拟器仓库 fork 的仓库：
- 远端：`https://github.com/bgColorGray/TFT-RUST-SIM-19.2`（fork 自 `luiisfindme-art/TFT-RUST-SIM-19.2`，公开可见）
- 分支：本项目完整代码与文档推在 **`jcc-ai`** 分支（保留上游原版 `main` 分支不被覆盖），本地 `jcc-ai` 跟踪 `origin/jcc-ai`。
- 预测模型上游 `luiisfindme-art/TFT-FIGHT-MODEL-19.2` 也已 fork 至 `bgColorGray/TFT-FIGHT-MODEL-19.2`；各子目录仓库的 `origin` 指向我们的 fork，`upstream` 指向上游原作者仓库。

`third_party/*` 和 `fast_battle/TFT-RUST-SIM` 自带 `.git`（上游开源仓库），外层仓库通过 [`patches/`](patches/README.md) 保存上游 commit 锁定、本地修改补丁（`*.patch`）和新增源码快照（`examples/`、`src/bin/`），换机器执行 `python3 patches/restore_upstreams.py` 可一键恢复上游代码+本地修改。编译产物、虚拟环境、模型权重张量、原始视频和正在进行的 `re_tft_gwen/` 逆向工作区不进 Git（见 `.gitignore`）。

## 快速复现

在 Python 环境里运行（无需激活 venv 也能跑模拟器脚本）：

```bash
# 纯模拟器爬山（默认约 574 个候选 × 12 种子，4 线程约 17 分钟）
cd /Volumes/Code/jcc-ai
python3 scripts/hillclimb_exp.py "舞者 亚索" "古典乐 烬" climb

# 等预算随机对照
python3 scripts/random_exp.py "舞者 亚索" "古典乐 烬" rnd
```

调用预测模型 `tft-fight-model` 时需设 `DYLD_LIBRARY_PATH`（`scripts/paths.py` 的 `runtime_env()` 已封装）：

```bash
LIB=/Volumes/Code/jcc-ai/envs/torch211_env/lib/python3.12/site-packages/torch/lib
DYLD_LIBRARY_PATH=$LIB ./third_party/TFT-FIGHT-MODEL-19.2/target/release/tft-fight-model results/model_variants.jsonl --batch 16
```

模型输入格式：`{"stage":4,"round":2,"home":[[棋子名,星级,行,列,[装备...]],...],"away":[...]}`（行 0 为后排、3 为前排，双方各用己方视角）。

## 当前主线（2026-12-31 更新）

用户明确拍板路线优先级：

1. **短期方案（主线推进中）**：用**纯模拟器（EngineFight）爬山**找高质量站位解，并在 192 核 EPYC 专用服务器（`root@47.116.29.218`）上把登顶时间往 **1 秒 / 3 秒 / 5 秒**压（专项子会话 `sub-1s-climb` 正在测试与交付，输出在 `server_hillclimb/`）。
   - 若能做到秒级，直接在线压秒出解或做极轻量封装即可；若仍需更长离线时间，则离线预计算热门阵容应对表（秒级查表在线用）。
   - **作者一手分享印证的方向（2026-12-31）**：AlphaJCC 作者披露登顶核心是“开战前十几秒在 16 核 CPU 上暴力推演近十万场 + 启发式搜索 + 双边博弈（把对手换位、后手上装备等应对算进去再加权）”，20M 的 Transformer 只负责宏观运营（水平一般）。
   - **用户最新指令口径（2026-12-31 下午，优先级高于早期 1s/10s 限制）**：
     - **效果优先、去掉早停**：双边博弈不限制在 10 秒内，先在 **1000 秒预算内用完整战斗（无早停）把胜率算到 ≥90%**（假定后续提速 100 倍后等价于实战约 10 秒）；1s/3s/5s 无早停仅作极限压测参考基线。效率优化单独交给提速子会话。
     - **搜索方法通用、不绑定任何阵容**：`summit1000.rs` 已清除全部英雄名硬编码，主 C / 坦克改由装备攻防加成、OP.GG `role`/`priority` 标签与 `AttackRange` 射程通用判据识别，`prior_pos` 按射程区分近战切入/远程后排；对手变体生成与反爬池搜索训练/测试种子严格隔离。验收除亚索外已新增 5 个非亚索主 C 场景（`jhin_vs_vayne`、`jhin_vs_jinx`、`kayle_vs_jhin`、`vayne_vs_viego`、`ahri_vs_vayne`）。
     - **双线隔离推进**：
       - 爬坡子会话（CPU 16–191，5 波 `bilateral_coop` vs `single_deep` 1000s 对照 + 300 个未见新种子独立验证，预计 90–110 分钟出齐数据），成果在 `server_hillclimb/`。
       - 极速推演器子会话 `fast-battle-100x`（CPU 0–15 隔离）：在自研数值内核路线上修复保真度，目前已把 688 组对局胜负方向一致率从 58–69% 提升到 **76.1%**（Pearson 0.581），正在修被动/普攻型英雄与刺客仇恨/寻敌偏差，目标吞吐提速 100 倍；工作区在 `fast_battle/`。
2. **长期方案（暂挂起作为储备）**：把爬山/搜索结果蒸馏进神经网络模型（Policy 或裁判模型），实现毫秒级一次前向出解。
   - 已完成的多轮训练实证（见 `docs/` 下三篇分析文档）：邻域数据 + ListNet 能显著提升模型 Top-K 富集，但在小规模数据下未跑赢随机抽样的最终胜率；要真正训出跨局面泛化的策略/裁判模型需要大规模算力和数据闭环，不适合作为短期突破点。
   - **路线 1（微调现成 V 粗筛 + 模拟器复核）：用户拍板不做。** 实测诊断显示原版 V 主干对不同摆位的输出特征余弦相似度高达 0.977，只训输出头仅能把首选胜率从 68.3% 提到 75.8%（山顶 94%），解冻主干则严重过拟合。
   - **路线 2（从零训练专用摆位策略网络）：已记录存档，等「1 秒内爬山登顶」子会话完成后由用户拍板是否启动。** 完整方案、数据预算与验收门槛见 [docs/route2_站位策略网络.md](docs/route2_站位策略网络.md)。

## 已验证的关键结论（摘要）

1. **事件侧**（详见报告第 1–5 节）：AlphaJCC 以 1878 胜点在 12-30 截图时位列金铲铲 Q 区标准排位榜首，12-30 因“存在作弊行为”被封 3650 天；只玩永恩亚索、出装异常、站位极强并压秒整盘换位；“是 AI”仅来自账号方与社区推测，未见官方定性或作者技术披露。
2. **引擎使用**：现造棋盘评估必须用 `EngineFight`（`eval_cands`），不要用 `fight_play`；8–9 人完整阵容正打反打结果一致。
3. **模型 vs 模拟器**：随机 40 个棋盘粗排 Spearman 0.47，但同阵容微调站位或双方实力悬殊时模型粗筛失效（详见 C.4、C.7）。
4. **纯模拟器爬山**：在「舞者 亚索 vs 古典乐 烬」上，约 232 个候选即收敛到头部 16 个摆位平均 100% 胜率（常规摆位 0%），新 200 种子复核 Top-5 平均 99.1%（详见 C.8）。

## 合规提醒

所有模拟与搜索均为**离线研究**（不连接游戏客户端、不读内存、不操作真实对局）。在在线排位中使用自动化工具违反腾讯/Riot 用户协议，AlphaJCC 已被封 10 年，请勿把本项目用于线上对局。
