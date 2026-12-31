# 第三方仓库与本地修改存档说明

`third_party/` 与 `fast_battle/TFT-RUST-SIM` 下是各自带 `.git` 的上游开源仓库（含编译缓存、游戏数据镜像和远端目录），外层主仓库不把它们作为 submodule 或嵌套文件直接提交，而是按以下方式完整保留我们的改动：

- `upstream/manifest.json`：每个上游仓库的 Git URL、锁定的提交 hash、补丁文件名、我们新增的源码文件列表。
- `upstream/<name>/changes.patch`：对上游已跟踪源码文件的全部本地修改（`git diff --binary` 导出）。
  - `tft-rust-sim-19.2/changes.patch`：模拟器 `EngineFight` 相关本地修改（`chrono.rs`、`engine_match.rs`、`shown.rs`、`world.rs`、`names.rs` 等）。
  - `fast-battle-sim/changes.patch`：极速推演器子会话在独立副本中对 `asc.rs`、`board.rs`、`vm.rs`、`natives_more.rs` 等做的加速/等价性修改（快照时点版本，最新开发仍在 `fast_battle/` 工作区持续进行）。
- `upstream/<name>/files/`：上游仓库里没有跟踪、但我们新写的源码文件完整快照，例如：
  - `tft-rust-sim-19.2`：`eval_cands.rs`、`fast_sim.rs`、`expert_gen.rs` 等 15 个 `crates/tft-engine/examples/*.rs`。
  - `tft-fight-model-19.2`：`src/bin/export_tensors.rs`、`export_feats.rs`、`export_batch.rs` 等张量导出工具。
- `restore_upstreams.py`：一键 clone 上游指定 commit、应用补丁、拷回新增文件的恢复脚本。

## 在新机器上恢复

```bash
python3 patches/restore_upstreams.py          # 自动拉取上游 + 打补丁 + 拷新增源码
python3 patches/restore_upstreams.py --check  # 只检查不修改（对已存在目录）
```

注意：编译后二进制内嵌 `CARGO_MANIFEST_DIR` 定位 `data/`，换路径需重编或设置环境变量 `TFT_DATA` / `TFT_ROOT`（详见主 `README.md`）。

## 为什么不提交大文件

按项目规则（>1G 产物不进 git，这里从紧只提交源码/脚本/文本结果）：
- `envs/`（570MB Python venv）、Rust `target/`（>500MB）不进库；
- `scripts/distill/` 下的 `*.pt` / `*.safetensors` 模型权重与 `*.f32` / `*.i64` 二进制特征张量（共约 600MB）不进库，可用对应 `.py` 脚本重新导出/训练；
- `evidence/video/`、`evidence/audio/*.mp3`、`evidence/frames/`（共约 255MB 原始视频/音频/抽帧）保留在本地磁盘，文字转写 `evidence/transcripts/` 已入库；
- `re_tft_gwen/` 是正在进行中的解包逆向工作区（>700MB 且文件仍在变动），暂不纳入版本控制。
