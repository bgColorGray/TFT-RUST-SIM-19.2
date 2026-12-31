# TFT_Gwen 免卡版与诊断工具 —— 源码与重打包说明

本目录存放 TFT_Gwen 免卡改造的**全部源码与打包脚本**。解包二进制、组件 zip 和编译好的成品 `.exe` **不进 Git**，成品请到本仓库的 **GitHub Releases** 下载。

## 文件说明（均在 `src/` 下）

| 文件 | 作用 |
| --- | --- |
| `hook_src.py` | 免卡核心补丁：注入 `aaa.exe` / `JCC.exe` 的 PyInstaller runtime hook，monkey-patch `Acode.b登录接口.MyWidget`：去掉卡号校验、公告改离线文本；**登录后照原版命令行拉起 `bbb.exe`（`<卡密> GF ccc.exe`）完成注入**，并保留后台循环调用 `inject_helper.exe` 兜底（2026-12-31 实测 SGuard 会拦 `inject_helper` 的远程 `LoadLibraryW`（err=5），而原版 `bbb.exe` 的注入被放行）。 |
| `offline_launcher_src.py` | **离线全量版**主启动器源码（把组件 zip 附加在 exe 尾部，首次运行零下载原地释放到 `C:\TFT_Gwen`，释放免卡 `aaa.exe`/`JCC.exe` 并启动 `ddd.exe`）。 |
| `launcher_src.py` | 早期联网自动下载版的启动器源码（已被 `offline_launcher_src.py` 取代，仅作参考）。 |
| `patch_exe.py` | PyInstaller CArchive 重打包器（解析/重写 TOC 与 zlib 压缩块）。**注意：必须用 Python 3.14 运行！** |
| `build_offline_all.py` | 一键重打免卡版：`build_offline_all.py` 先用 `hook_src.py` 生成补丁版 `aaa.exe`/`JCC.exe`，再编译 `offline_launcher_src.py` 并把 `bundle_zips/` 里的 9 个组件 zip 附加到 exe 尾部。 |
| `build_all.py` | 早期联网下载版打包脚本（参考用）。 |
| `inject_helper.cs` | 自研注入器 `inject_helper.exe` 源码（远程 `LoadLibraryW` 注入 + 去重）。 |
| `DiagTool.cs` | 诊断工具 `TFT_Gwen_诊断.exe` 源码（检查 ccc 文件/进程注入/共享内存 `wanjiadata`、`kuaizhao`/`shop`/日志）。 |
| `PatchTool.cs` | 早期测试用的内存 patch 工具（已被弃用，Themida 会校验代码段 CRC）。 |

## 重打包前置准备（第一次在新机器上打包时）

`build_offline_all.py` 里默认路径为 `/Volumes/Code/jcc-ai/re_tft_gwen`，在 Windows 或新路径下需要修改两个路径变量（`base` 和 `src`）：
1. 下载原版的 `TFT_Gwen.exe`、`aaa.exe`（组件 `aaa`）、`JCC.exe`（组件 `aaa` 的 zip 里带）到本地，修改 `build_offline_all.py` 和 `patch_exe.py` 中的源 exe 路径。
2. 准备 `bundle_zips/` 目录，放入 9 个组件 zip（`aaa.zip`、`aaa_1.zip`、`bbb.zip`、`ccc.zip`、`ddd.zip`、`_internal.zip`、`zr.zip`、`resource.zip`、`me.zip`）。组件 zip 可以从官方 OSS 清单 `https://tft14.oss-cn-beijing.aliyuncs.com/TFT/manifest.json` 的 `组件[].下载链接` 下载（注意 `zr` 的 OSS 旧哈希链接可能 404，用 `http://61.164.243.106:18158/f/zr`）。
3. 在 **Windows x64**（不要用 ARM64 Windows 上的 .NET Framework csc，否则会编译成 ARM64 调不了 x64 kernel32 函数）上用 `csc.exe` 编译：
   ```powershell
   $fw='C:\Windows\Microsoft.NET\Framework64\v4.0.30319'
   & "$fw\csc.exe" /nologo /optimize+ /platform:anycpu /out:inject_helper.exe src\inject_helper.cs
   & "$fw\csc.exe" /nologo /optimize+ /out:Diag.exe src\DiagTool.cs
   ```
4. 用 **Python 3.14** 运行 `python build_offline_all.py` 生成 `TFT_Gwen_离线免卡版.exe`（约 181 MB）。

## 当前已知调试结论

- 免卡登录、进入主界面、不连 `106.15.103.46:9009` 认证服务器均已验证通过。
- **若在真机上界面打开但记牌器全 `0` / 商店空白**：先查 `C:\TFT_Gwen\ccc.exe` 是否被 Windows Defender 隔离删除（必须加排除项 `C:\TFT_Gwen`）；再以管理员身份运行软件（游戏是管理员权限时，非管理员无法 `OpenProcess` 注入）。
- 原版 Python 侧有 1.5 秒一次的“窗口存在闸门”（`检测TFT窗口存在`，找标题为 `'TFT  '` 的窗口）与 `wanjiadata` 共享内存可读性检查，任一不过都会调 `清空共享数据缓存()` 把记牌器刷成 `0`。
- `DiagTool.cs`（编译为 `TFT_Gwen_诊断.exe`）就是用来一键诊断上述 4 个环节的，运行后在同目录生成 `diagnose_result.txt`。

## 双边博弈站位搜索集成（已内置到离线免卡版）

离线免卡版已内置 `gwen_solve.exe` 双边博弈搜索器与 `gwen_bilateral.py` 桥接层，登录进入主界面后自动开启热键监听（无需额外装 Python）：

| 热键 | 功能 |
| --- | --- |
| **Insert（Ins）** | 立即搜索一次当前最佳站位并摆位（hp 模式，8 秒预算） |
| **End** | 开启 / 关闭「每回合最后一秒自动站最佳位置」（滚动预搜索 + 最后一秒精算 + 自动落子） |

- 日志：`C:\TFT_Gwen\log\gwen_bilateral.log`
- 搜索器文件位置：`C:\TFT_Gwen\gwen_solver\`（由启动器自动从内置包释放）
- 前提：游戏内 `ccc.exe` 注入成功、`kuaizhao` / `diaocall` 共享内存可读（被杀毒删 `ccc.exe` 或未用管理员运行会导致通道未就绪，搜索器会正常空转等待，不报错）。
- 重打包时需要 `gwen_solver_payload.zip`（放在 `re_tft_gwen_src/` 根目录或 `re_tft_gwen_src/` 上级），它可从 Release 下载解压后获得（解压 `站位双边博弈Windows包.zip` 把 `gwen_solver` 目录打包成 `gwen_solver_payload.zip` 并加入 `shm_channel.py`），本仓库 Release 也直接附带了打好的 `gwen_solver_payload.zip`。

`gwen_solver_payload.zip`：打包进离线免卡版的站位双边博弈求解器（`gwen_solve.exe` + `data/` + `gwen_bilateral.py` + `shm_channel.py`）。`solver_pkg/` 存放对应源码（`gwen_solve.rs` + 内嵌中英文映射 `names_zh_embed.json`、`gwen_bilateral.py`、`shm_channel.py`）。重编 exe 时 `names_zh_embed.json` 必须与 `gwen_solve.rs` 放在同一目录（源码用 `include_str!("names_zh_embed.json")` 内嵌映射）。
