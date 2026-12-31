# 完整战斗双边站位搜索

当前入口为 [summit1000.rs](summit1000.rs)，服务器上的独立二进制名为 `duel_v2`。只做离线模拟。给定双方棋盘，推荐 `best_pos_list_robust[0]`，坐标按己方原棋子顺序返回。行 0 是后排，行 3 是前排。输出不改变装备、星级或阵容。输入可见 [specs](specs/)，各配置的角色和射程仅用于生成候选。当前测试为 4-2，无强化符文，双方均为 50 金币。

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
mkdir -p bin
install -m644 summit1000.rs src/crates/tft-engine/examples/duel.rs
export RUSTFLAGS="-C target-cpu=native" TFT_DATA="$PWD/src/data"
cargo test --release --manifest-path src/Cargo.toml --features tft-engine/system-alloc --example duel
cargo build --release --manifest-path src/Cargo.toml --features tft-engine/system-alloc --example duel
install -m755 src/target/release/examples/duel bin/duel_v2
python3 -m unittest -v test_bilateral
export ROOT="$PWD" OUT="results/duel_$(date +%Y%m%d_%H%M%S)"
bash run_bilateral.sh short
bash run_bilateral.sh long
python3 validate_bilateral.py --out "$OUT"
```

单场示例使用 88 个物理核，最后的可选参数是已知合法初始站位列表，基准测试未使用。

```bash
cpus=$(seq -s, 16 2 190)
LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2 taskset -c "$cpus" \
  bin/duel_v2 search specs/yasuo_vs_jhin.json bilateral_coop 10 88 0 answer.json "$cpus"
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
