# 交接说明（2026-12-31 17:40 会话按用户指示停下）

> 用户指示：「我让更强大的模型接手了这个任务，在当前不走结束后停下来」。本文件汇总当前仍在服务器后台运行的实验、已有结果、已知坑和下一步建议。

## 一、用户已拍板的目标与约束（按最新优先级）

1. **最新有效目标**（用户直接在本会话下达）：
   - 「当前双边博弈不限制到10秒，提速任务子会话在做，子会话提速100倍，双边博弈在1000秒内胜率能计算到90以上即可」
   - 「去掉早停条件，当前会话只要效果，效率优化单独去做」
   - 「搜索方法不能绑定我方或对方的特定阵容，必须是通用的（只把当前双方棋盘作为输入求解）」（主会话转达用户要求）
2. 注意时序：早前旁支会话曾转达「10 秒双边博弈即可」，但用户后续直接改口为 **1000 秒预算、去掉早停、胜率 ≥90%**。除非用户再次口头改口，应以 **1000s + 无早停 + 通用算法** 为准。
3. **模拟器数值内核提速**由子会话 `fast-battle-100x`（`local_6e058300-8a9c-49f5-b7c4-9be60925da2b`）负责（用户指令：继续自研数值内核、修复胜负方向一致率低的问题）。

## 二、服务器上仍在后台运行的任务（48.116.29.218 -> 47.116.29.218）

目录全部在 `/root/sim_hc/`，结果目录 `/root/sim_hc/results/s1000g/`：

- **主队列脚本**：`python3 /tmp/run_s1000_generic.py`（PID 187391 左右，`setsid` 脱离会话守护，不受 SSH 断开影响）
  - 逻辑：共 5 波（每波 1000s，同时并行跑 `bilateral_coop` 与 `single_deep`，无早停纯完整 `EngineFight::fight_full`）：
    1. Wave 1 `yasuo_vs_jhin` —— **已完成**，结果文件：
       - `/root/sim_hc/results/s1000g/yasuo_vs_jhin_bilateral_coop_1000s.json`
       - `/root/sim_hc/results/s1000g/yasuo_vs_jhin_single_deep_1000s.json`
       - 搜索内部评估：两者 `inproc_fixed_b0_wrs` 前几个都是 **1.0**（100% 胜率）；`bilateral_coop` 的 `inproc_rob_wr` 约 0.556。
    2. Wave 2 `yasuo_vs_jinx` —— **正在跑**（启动约 8 分 43 秒，预计还需 6 分钟左右出盘）。
    3. Wave 3 `jhin_vs_vayne`（非亚索：烬主 C vs 薇恩）
    4. Wave 4 `kayle_vs_jhin`（非亚索：凯尔主 C vs 烬）
    5. Wave 5 `ahri_vs_vayne`（非亚索：阿狸主 C vs 薇恩）
  - 5 波全部结束后，脚本会自动执行：
    - 300 个新种子独立验证（写入 `s1000g_validation.json`）；
    - 1s/3s/5s 无早停基线（5 场景 × 5 次重复 + 200 新种子验证，写入 `b135_fullfight_generic.json`），完成后创建标志文件 `/root/sim_hc/s1000g_all_done.flag`。
- **烬解独立 300 新种子验证**：`python3 /tmp/verify_jhin_1000s.py`（PID 206484，`evalpos` 子进程 206485 正在跑）
  - 日志：`/root/sim_hc/results/s1000g/jv_early.log`（跑完会打印 300 种子固定棋盘胜率与 12 个未见过对手变体平均胜率，并写 `jhin_1000s_early_verify.json`）。正在跑，约几分钟内出结果，**接手后先读这个日志**。
- **串联的后续验证脚本**（watcher 在等 `s1000g_all_done.flag`）：`/root/sim_hc/chain_gen_val.sh`
  - 会依次运行 `/tmp/val_1000s_generalization.py`（1000s 解在 16 个未见过压秒变体上的泛化胜率，写 `s1000g_generalization.json`）和 `/tmp/val_135_extra_nonyasuo.py`（补充非亚索 `ahri_vs_vayne`、`jhin_vs_jinx` 的 1s/3s/5s）。
  - 这些脚本里的 `BIN` 已改为修复过 `evalpos` 参数索引的二进制 `/root/sim_hc/bin/summit1000_evfix`。

## 三、已修复的关键 Bug 与工具链（非常重要，别再踩）

1. **`summit1000.rs` 的 `evalpos` 参数偏移 bug（刚修好）**：`run_evalpos` 接收的是 `args[3..]`，所以 `positions.json` 是 `args[0]` 不是 `args[1]`。此前未修复时所有 `evalpos` 调用会 panic `InvalidDigit`。修复后的二进制已原子拷贝到：
   - `/root/sim_hc/bin/summit1000_evfix`
   - `/root/sim_hc/bin/summit1000_generic`
   - `/root/sim_hc/bin/summit1000_generic_v3`
   调用格式：`summit1000_evfix evalpos <spec.json> <positions.json> <away_boards.json> <seeds> <seed_base> <threads> <out.json> <cpus>`。
2. **`game10` / `hillclimb_sysalloc` 的验证函数曾经用 `Pos` 做 `done_map` 键且跨批不清表**，导致不同对手变体共用 `oi` 下标时命中旧缓存（`g10_final` 中 pool_game 与 single10 数值高度雷同就是被此污染）。`summit1000` 的 `evalpos` 已改为独立进程 + 按 job 槽位索引，彻底无缓存污染。
3. **引擎 192 核吞吐优化的两个根因**（已在引擎源码里改好，对原版 `fast_sim` 抽样 7/7 一致）：
   - 编译开 `--features tft-engine/system-alloc`（关闭自带 PoolAlloc 避免 `mprotect` 触发 `mmap_lock` 自旋），运行时 `LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2`；
   - `tft-match/src/names.rs` 加了线程本地动态 `Name`（Worker 启动时调 `Name::sync_local_and_freeze_global()` 和 `Name::enable_local_dynamic(true)`，消除每次施法生成唯一实例名的全局 `RwLock` 写锁）。整机吞吐从 **21 场/s 提升到 189 场/s**（96 物理核 165 场/s）。
   - 引擎源码副本与独立 cargo 环境：远端 `/root/sim_hc/src`，`CARGO_HOME=/root/sim_hc/.cargo`，`RUSTUP_HOME=/root/.rustup`，PATH 加 `/root/sim_hc/.cargo/bin`。本地 `server_hillclimb/patches/` 有修改过的引擎文件副本。
4. **CPU 隔离约定**：子会话 `fast-battle-100x` 只用 `CPU 0–15`（CCD 0）；我们的压测/验证都用 `CPU 16–191`（CCD 1–11）。不要让子会话在 CPU 16+ 跑大核数基准，除非先协调好窗口。

## 四、已确认的科学结论（可直接写进报告）

- **早停不可信**：3 场景共 7200 场轨迹实测，8–12 秒按血量/人数比硬截断会误杀 30%–100% 的真实胜局（翻盘集中在加时赛）。这也是用户拍板去掉早停的原因。
- **为什么随机起步要 200+ 候选**：常规摆位 0% 胜，只动主坦或亚索依然 0%（0% 山谷极宽），纯随机高胜率解密度仅 0.4%–1.25%。
- **死靶子爬山换位漏洞极大**：对常规烬 100% 胜的单边爬山解，放到 600 个对手变体上平均胜率跌到 **23%–32%**，对手 70%–79% 的变体能打穿它——双边博弈对抗对手压秒换位至关重要。
- **通用化已落实**：`summit1000.rs` 无英雄名硬编码（用 `home_meta.range`、`role` 统计、装备数量定主 C 与近战/远程先验），`specs/` 有 11 个场景（含 5 个非亚索体系）。

## 五、待完成与交付物

- 本地报告草稿：`/Volumes/Code/jcc-ai/server_hillclimb/1秒爬山登顶优化方案与实测.md`（已写好第 1–5 节，第 6/7/8 节留了 `<!-- SECTION_1000S_RESULTS -->` 等占位符，填入上述独立验证数据即可）。
- 接手后等 `run_s1000_generic.py` 与验证脚本跑完（约 60–90 分钟），汇总 `jhin_1000s_early_verify.json`、`s1000_validation.json`、`b135_fullfight_generic.json`、`s1000g_generalization.json` 填进报告，发给主会话 `local_6a2ad52f-ec17-4ca8-8d7a-ca9b0242238d`。
- 主会话已经在 `/Volumes/Code/jcc-ai` 初始化了 git（分支 `jcc-ai`），我们的改动尚未 commit，由主会话汇总或接手会话提交。

---

## 六、主会话核查补充（2026-12-31 18:27 实测，覆盖前文“后台仍在继续”的描述）

**重要更正**：经主会话 SSH 到 `47.116.29.218` 核实，`run_s1000_generic.py`（PID 187391）与 `chain_gen_val.sh`（PID 189176）**均已不在运行**——它们在 `sub-1s-climb` 会话结束收尾时随其进程组一起终止了，并非 `setsid` 完全脱离。因此 **Wave 3–5（jhin_vs_vayne / kayle_vs_jhin / ahri_vs_vayne）未执行**，后续自动验证（`s1000g_validation.json`、`b135_fullfight_generic.json`、`s1000g_generalization.json`、`s1000g_all_done.flag`）**均未生成**。主会话没有擅自重启这些作业（尊重用户“停下由更强模型接手”的指令）；接手模型如需剩余 3 个场景结果，请用 `setsid ... </dev/null` 自行启动并确保脱离会话进程组。

### 已落盘的真实结果（可信）

1. **Wave 1（`yasuo_vs_jhin`）独立新种子复核已出结果**（`/root/sim_hc/results/s1000g/jv_early.log`，300 新种子固定盘 + 12 个未见过对手压秒变体各 60 种子，无早停完整战斗）：
   - 常规摆位 baseline：固定盘 **0.00**，12 个未见变体平均 **0.00**。
   - `bilateral_coop` 解（Top 6 中）：
     - 固定盘 300 种子胜率：**全部 1.0000（100%）**；
     - 12 个未见过变体平均胜率：**41.25% – 50.00%**（最高 `bilateral_fixed_top1_u2` 50.0%，`bilateral_robust` 41–50%）。
   - `single_deep` 单边解（Top 3）：固定盘 **98%–100%**，12 个未见变体平均 **38.33% – 40.00%**。
   - 对比此前文档“对 600 个变体跌到 23–32%”，本次双边解在 12 个未见变体上约 **45–50%**（高于单边解的 **38–40%**，边际提升约 +7～10 个百分点，但离“对随机变体也 90% 胜率”还有很大距离——对手强力针对主 C 换位的变体本身就难打）。

2. **Wave 2（`yasuo_vs_jinx`）1000s 搜索结果文件已完整落盘**（脚本中断前写完了两个 JSON）：
   - `/root/sim_hc/results/s1000g/yasuo_vs_jinx_bilateral_coop_1000s.json`：archive=3122，`top_fixed_inproc` = **0.917**（未达 1.0！）。
   - `/root/sim_hc/results/s1000g/yasuo_vs_jinx_single_deep_1000s.json`：archive=3544，搜索内 `top_inproc_wr` = **1.000**。
   - **这两个文件尚未做独立新种子复核**，接手后可直接用 `summit1000_evfix evalpos` 补验。

3. **EPYC 当前 CPU 占用**：1000s 队列已停，CPU 16–191 基本空闲；只有 `fast-battle-100x` 在 `CPU 0–14` 跑漏斗测试，并已获原爬坡子会话批准可用 `CPU 32–62` 偶数核做吞吐测试（互不冲突，当前无其他压测在跑）。
