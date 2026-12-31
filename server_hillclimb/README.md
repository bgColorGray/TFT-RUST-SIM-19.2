# server_hillclimb：192 核服务器模拟器爬山与「1 秒登顶 / 双边博弈」实测

本目录保存本次「192 核 EPYC 服务器纯模拟器爬山优化」实验的可复现代码、场景配置与实测结果。

## 核心文件

| 文件 | 用途 |
| --- | --- |
| `opt_game.rs` | 主力 Rust 搜索器（`EngineFight::fight_full` + `BoardOverride` 路径）。支持单边爬山（`fixed`）、双边博弈爬山（`pos` / `hyb50` / `hyb70`，`mean` / `softmin` / `cvar25` 适应度）、预计算候选池导入导出（`INIT_POOL_JSON` / `EXPORT_TOP_JSON`）、热机后精确墙钟预算控制。 |
| `hillclimb_server.rs` | 吞吐压测、轨迹采样（早停误判分析）、坐标上升/多岛爬山等对照算法实现（`bench` / `trace` / `climb` / `evalpos` 模式）。 |
| `specs/*.json` | 6 组基于 OP.GG 热门阵容的对战配置（舞者亚索 vs 古典乐烬 / 花式射手薇恩 / 爵士乐金克丝 / 舞者佛耶戈 / 爵士乐凯尔、编舞师阿狸 vs 古典乐烬）。 |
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
