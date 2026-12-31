# TFT 站位双边博弈搜索（Windows 版）使用说明

## 一、已实现的能力

1. **原生 Windows 站位双边博弈搜索引擎 `gwen_solve.exe`**（Rust 编写，交叉编译为 `x86_64-pc-windows-gnu` 原生程序，独立运行，不依赖 Python，也不注入游戏进程）。
   - 战斗完全走原版 `EngineFight::fight_full` **完整打完，无任何早停**（`early_rule=None`、`max_seconds=None`）。
   - 玩家扣血公式完全对齐原版 `frame.rs`：`负方扣血 = base_damage[stage] + 存活棋子 TacticianDamage 四舍五入之和`，平局双方互扣，乘上 `IncomingDamage` 修正（含海克斯/符咒带来的增减伤）。
   - 长驻服务模式 `gwen_solve.exe serve`：启动一次后工作线程与模拟器实例常驻复用，stdin/stdout 行 JSON 通信；每次请求严格按 `seconds` 预算返回。

2. **只输入影响当前战斗的信息**（输入协议）：
   - 必传：棋子（引擎 DA 名、星级、行、列）、装备（引擎 DA 名列表）、对手等级/金币、自己等级/金币、玩家血量、当前阶段 `stage`、当前回合 `round`。
   - 海克斯：从共享内存 `haikesi` 块自动读取本地已拥有的海克斯；**战斗类海克斯全部传入，纯经济类海克斯自动过滤忽略**（内置 72 个纯经济海克斯 ID 名单 + 描述关键词判定）；对手海克斯可通过 `away_augments` 参数传入。
   - 符咒：`home_charms` / `away_charms` 参数传入（自动映射到引擎 `TFTCharmData` ID）。
   - 羁绊、转职：由模拟器根据棋子与纹章装备自动计算，不重复输入；商店、经验进度、备战席、历史记录不输入。

3. **赢要大赢、输要少输的目标函数与三种决策模式**：
   - `hp`（默认，血量收益优先）：最大化预期净血量收益（造成的敌方玩家伤害 − 我方承受的玩家伤害），并带**胜率护栏**——不会为了多扣对手 1 滴血而牺牲掉原本的正常胜率。
   - `win`（胜率优先）：优先提升胜率/平局率，同胜率再比净血量收益。
   - `survive`（生存优先）：最小化本轮被淘汰概率（根据 `home_hp` 计算被一击致命的概率），其次少掉血、保血量。`mode='auto'` 时玩家血量 ≤ 25 自动切 `survive`，否则用 `hp`。

4. **接入 TFT_Gwen 程序读取棋盘与对手棋盘**（桥接层 `gwen_bilateral.py`，纯 Python 无第三方依赖）：
   - 读取 `kuaizhao`（201392 字节）和 `wanjiadata`（32 字节）共享内存：拿到全部 8 名玩家的血量、等级、金币、淘汰状态，以及每颗棋子的引擎 `DA_xxx19` 名称、星级、行、列、装备、对象地址 `Actor`、`场上Grid` 指针。
   - 坐标已三重核对原程序反汇编（`ea主ui界面` 的 `divmod(board_position, 7)`、`自动站位` 的 `yy=[3,2,1,0]`、`左右换位` 的 `行*7+镜像[列]`）与模拟器 `board_set19.json`（8×7 棋盘，主场半场 row 0=后排、row 3=前排）：**快照的 `行`、`列` 与模拟器完全一致，无需翻转**。
   - 棋子过滤：只把 101 个真实可玩英雄（`yxiong.json` 与引擎 `TFTChampionData` 取交集）纳入优化，自动过滤巴龙乐器、假人、召唤物等；棋子强化形态名（`..._HeroAugment_Override`、`_AP`、`_AD` 后缀）自动归一到本体。
   - 换位执行：直接按**棋子对象地址 `Actor`** 调用 `Server_MoveActor`（不用中文名匹配，同名两星棋子绝不混淆），自动处理交换循环与挡路棋子腾位。
   - 对手选择：可通过 `opponent_id` 显式指定某个对手玩家标识；默认优先用 `duizhanjilu`（最近交手记录最后一个非零 `对手ID`）或选择当前血量最高的存活对手。

5. **每个回合最后一秒自动站位为最佳**（`start_auto` / 双击 `start_auto_last_second.bat`）：
   - 备战阶段全程后台滚动预搜索，上一轮最优阵型作为 `warm_start_positions` 接力下一轮，不重复从零搜索。
   - 剩余时间读取有双保险：
     - 首选：通过 DLL 自带的 `diaocall2` 通道（`TFT` 前缀类白名单内）调用 `TFTRoundSubsystem::GetRemainingTime()` 读取游戏**精确剩余秒数**（精确到毫秒级，还同时读取 `GetCurrentStageNumber` / `GetCurrentRoundNumber` 获取精确阶段和回合）。
     - 兜底：若 `diaocall2` 不可用，自动根据前几回合观测到的实际备战时长自学习预测剩余时间。
   - 触发时机：在估算/实测剩余时间 = `精算预算(约 2 秒) + 落子提前量 lead_seconds(默认 1.0 秒)` 时，**重新读取对手此刻最新棋盘**，以 `ver_stay_weight=1.0` 针对其当前阵型做最后精算，并在**距离开战约 1 秒**前完成 `Server_MoveActor` 下发——对手此时已没有时间再换位反制。

## 二、文件清单与安装位置

压缩包：`gwen_win/站位双边博弈Windows包.zip`

解压到任意目录（例如 `C:\gwen_bridge` 或 `C:\TFT_Gwen\gwen_solver`），保持结构不变：

```text
gwen_solver/
├── gwen_solve.exe           # 原生 Windows 站位双边博弈求解器（Rust，零依赖）
├── gwen_bilateral.py        # Python 桥接层（读取共享内存、海克斯/对手、换位执行、最后一秒守护）
├── mock_selftest.py         # 离线自测脚本（6 项端到端测试，含 diaocall2 协议与最后一秒触发）
├── name_map.json            # 棋子/装备/海克斯中英文与 DA ID 映射 + 纯经济海克斯过滤表 + 可玩棋子池
├── start_auto_last_second.bat  # 双击启动后台自动站位（hp 模式，默认提前 1 秒完成）
├── solve_once_now.bat    # 双击立即搜索一次并执行换位
└── data/                    # 模拟器数据（rules_set19.json、image/*.gz、unit_ranges.json 等）
```

## 三、运行方式

### 方式 1：双击 bat（最简单）
把 `gwen_solver` 文件夹放到 Windows 机器，确保 TFT_Gwen 的组件 `ccc` 已注入并进入对局（共享内存存在），双击：
- `start_auto_last_second.bat`：后台常驻，每回合最后一秒自动站最佳位置。
- `solve_once_now.bat`：立刻按当前棋盘算一次并移动棋子。

默认自动寻找 `python`，若找不到会尝试 `C:\jccA\py\python.exe`。桥接层兼容 Python 3.8+（已在 Windows 自带 3.12 与 tft_position 内嵌 Python 3.12 上实测通过）。

### 方式 2：命令行参数
```bash
# 每回合最后一秒自动落最佳位置（lead 1.0 秒，hp 模式）
python gwen_bilateral.py --auto --mode hp --apply --lead 1.0

# 残血自动生存优先（auto 模式）
python gwen_bilateral.py --auto --mode auto --apply --lead 1.0

# 指定某一局内对手玩家标识（例如 5），胜率优先，8 秒预算搜索一次并执行
python gwen_bilateral.py --once --opponent-id 5 --mode win --seconds 8 --apply

# 只计算不实际移动棋子（预演/测试）
python gwen_bilateral.py --once --mode hp --seconds 8

# 离线自测（不需要游戏运行）
python mock_selftest.py
```

### 方式 3：嵌入 TFT_Gwen 主程序（给 fork 会话直接调用）
```python
from gwen_bilateral import GwenBilateral

g = GwenBilateral(home_dir=r'C:\gwen_solver', threads=4)
# 如果主程序已有 DiaocallClient，传进来复用：GwenBilateral(client=已有client, home_dir=..., threads=4)
g.wait_ready(timeout=60)

# 单次
res = g.solve_once(mode='hp', seconds=6.0, apply=True)
print(res['positions'], res['predicted'], res['move_count'])

# 每回合最后一秒自动
g.start_auto(mode='auto', apply=True, lead_seconds=1.0)
# 停止：
# g.stop_auto()
```

## 四、实测数据

- **Windows 预算严格遵守**：在 Win11 VM（4 vCPU）上，`serve` 模式连续请求 5.0s 预算实测 4924–4967ms 返回，10.0s 预算实测 9960ms 返回，从不拖延下一轮操作。
- **Windows 吞吐量**：4 线程完整无早停战斗约 **11–13 场/秒**（一场完整战斗约 0.3–0.4s/核）；因此最后一秒冲刺采用「直接公共随机数配对 CRN 搜索」（候选在同一批种子上两两配对，抵消随机种子噪声），短预算内选出相对原站位稳健更优的站位；若提升不够显著则保留原站位（不瞎折腾）。
- **搜索效果（EPYC 32 线程 5 秒预算，独立 200 个新种子盲测）**：
  - `烬 vs 亚索`（原站位胜率仅 18.3%）：`win` 模式拉到 **100% 胜率**（净血量 +8.02）。
  - 残血 12 点生存场景（原站位被淘汰率 79.7%）：`survive` 模式把淘汰率降到 **49.7%**，同时胜率从 19.7% 提到 30.7%。
  - 基线已强势的 `亚索 vs 烬`（原站位 70–80% 胜率）：搜索不轻易乱动，避免越调越差。


---

## 附：直连 `gwen_solve.exe serve` 协议要点（B2 直连协议）

- 启动：`gwen_solve.exe serve <data_dir> [threads]`（`data_dir` 用绝对路径）。
- **启动后先发 `{"cmd":"ping","id":"p"}` 并等返回 `{"pong":true,...}` 再发正式搜索**（预热约 5~7 秒仅一次，预热完每次请求严格按 `budget_ms` / `seconds` 返回）。
- 请求：`home`/`away` 可用中文或 `DA_` 名称、数组或 dict；支持 `level`/`gold`/`hp`/`budget_ms` 简写及 `mode`（`hp`/`win`/`survive`/`auto`）、`stay_weight`、`ver_stay_weight`、`warm_start_positions`。
- 响应：`placements`（含 `name`/`cn_name`/`id`/`row`/`col`/`slot`）、`positions`、`current_pos`、`recommend_change`、`predicted`、`win_rate`、`reason`、`best_home`。
