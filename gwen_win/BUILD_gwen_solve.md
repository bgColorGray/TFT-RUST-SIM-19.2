# gwen_solve.exe 构建说明

`gwen_solve.exe`（双边博弈站位搜索器）的源码是 `gwen_win/src/gwen_solve.rs`（`re_tft_gwen_src/solver_pkg/gwen_solve.rs` 是同内容副本），
依赖模拟器 crates `tft-engine` / `tft-match` / `tft-rng`，来自 `third_party/TFT-RUST-SIM-19.2`（不进 Git，需恢复）。

## 1. 恢复依赖源码 third_party/TFT-RUST-SIM-19.2

方式 A（推荐）：仓库自带脚本会克隆全部上游并打补丁：

```bash
python patches/restore_upstreams.py
```

方式 B（只恢复 tft-rust-sim-19.2，手动）：

```bash
git clone https://github.com/bgColorGray/TFT-RUST-SIM-19.2.git third_party/TFT-RUST-SIM-19.2   # 我们 fork 的仓库（main 即上游 8c8c235）
cd third_party/TFT-RUST-SIM-19.2
git checkout 8c8c235d99066e78bea146b00432c311a9c6922b      # 若 main 已改历史，可 git fetch origin 8c8c235…
git apply ../../patches/upstream/tft-rust-sim-19.2/changes.patch
cp -r ../../patches/upstream/tft-rust-sim-19.2/files/* .
```

> 注意：Windows 上本仓库路径较深时 git 报 `Filename too long`，给 git 加 `-c core.longpaths=true` 或先克隆到短路径再拷回。

## 2. Rust 工具链

需要 Rust（stable）。Windows 上没有 MSVC / MinGW gcc 也能编：用 rustup 的 **x86_64-pc-windows-gnu** 工具链 + 其自带的 `rust-lld` 当链接器。

```powershell
# 安装（默认 host 选 gnu；minimal 即可）
rustup-init.exe -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal
```

> 提示：rustup / cargo 装到短路径（如 `C:\rust`，设置 `RUSTUP_HOME` / `CARGO_HOME`），并把 `CARGO_TARGET_DIR` 指到短路径，避免 Windows 260 字符路径限制导致链接器找不到文件。

## 3. 编译

`gwen_win/Cargo.toml` 已配好（`[[bin]] gwen_solve = src/gwen_solve.rs`，依赖 `../third_party/TFT-RUST-SIM-19.2/crates/*`，开 `tft-engine/system-alloc` 特性）。

```powershell
cd gwen_win
# 用 rustup 自带 rust-lld 链接（无需 MinGW gcc）
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = 'C:\rust\rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe'
cargo build --release
# 产物: target\release\gwen_solve.exe
```

如果 `Cargo.toml` 之外的依赖需要联网，cargo 首次会拉 crates.io（`HTTPS_PROXY` 走代理）。

## 4. 验证

```powershell
gwen_solve.exe once <gwen_solver\data 目录> <req.json> <out.json> [threads]
```

`req.json` 可用 `gwen_bilateral.demo_request()` 生成（`seconds` 改小如 2.0 做快速冒烟），输出 `out.json` 中 `ok=true`、`positions` 等字段正常即成功。

## 5. 替换到免卡启动器

把新 `gwen_solve.exe` 放回 `gwen_solver/gwen_solve.exe` → 重新打 `gwen_solver_payload.zip` → 重新打免卡启动器（见 `re_tft_gwen_src/README.md`、`src/build_offline_all.py`）。

> 本机实测（2027-01-01，Win11 + Rust 1.101.0 `x86_64-pc-windows-gnu` + rust-lld）：构建成功，demo 请求 2 秒 66 局输出正常。
