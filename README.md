# Watt Toolkit

Watt Toolkit 是基于 **Rust + GPUI** 的原生桌面端网络加速工具，提供系统代理、Hosts、PAC 等加速模式，以及证书管理、IP 池、连通性探测与日志诊断能力。

本仓库已完成从 Tauri 2 + Vue 3 到 GPUI 原生界面的迁移（迁移规划与执行记录见 [doc/gpui-migration-plan.md](doc/gpui-migration-plan.md)）：界面不再依赖 WebView / 前端运行时，旧 `ui/` 与 `src-tauri/` 已移除；业务能力统一由宿主无关的 `watt-service` 层提供。

## 目录结构

```text
.
├── app/                       # GPUI 应用外壳（二进制 watt-toolkit-gpui）
│   ├── src/
│   │   ├── main.rs / lib.rs   # 入口、服务初始化与退出清理
│   │   ├── shell.rs           # 侧栏 + 顶栏 + 页面缓存 + 有/无原生标题栏
│   │   ├── services.rs        # AppServices 生命周期、引擎启停与事件订阅
│   │   ├── single_instance.rs / tray.rs / platform.rs  # 单实例、托盘与外链
│   │   ├── theme.rs / i18n.rs / ui_state.rs / update.rs
│   │   ├── views/             # Home / Accelerator / IpPool / Settings / Logs / About / UpdateModal
│   │   └── widgets/           # confirm / toast 等复用组件
│   ├── locales/               # 5 语言 rust-i18n 资源（zh-Hans / zh-Hant / ja / en / fr，唯一事实来源）
│   ├── icons/                 # 应用图标（ico / icns / png）
│   └── build.rs               # Windows 图标与 VERSIONINFO 资源嵌入
├── crates/
│   ├── watt-privhelper/       # macOS 特权 helper（方案 B：代绑特权端口 + 写 /etc/hosts）
│   ├── watt-service/          # 宿主无关应用服务层（44 个命令体下沉、EventBus、自研 updater）
│   └── watt-{core,cert,hosts,elevate,script,dns,config,cloud}/  # 8 个业务 crate
├── scripts/packaging/         # NSIS / macOS .app / manifest 替换 / latest.json 签名脚本
├── doc/                       # 设计文档、排障笔记、迁移规划与执行记录
├── .github/workflows/         # CI（clippy + 测试）与 Release（打包 + 签名发布）
└── h2_probe.cjs               # 经 CONNECT 隧道、指定 ALPN 的 HTTP/2 诊断探针
```

分层依赖：`views / GPUI Entity → AppServices (watt-service) → 8 个业务 crate`。`watt-service` 不依赖任何 UI 框架，可独立测试。

## 技术栈

- **界面**：Rust 2021、`gpui-kit ~1.2`（`gpui 0.3.0`）、`rust-i18n`、`tray-icon` + `muda`
- **网络与加密**：`tokio`、`reqwest`、`rustls`、`hickory-resolver`、`rquickjs`、`minisign-verify`
- **打包**：Windows NSIS（`makensis`）、macOS `.dmg` / `.app.tar.gz`（可选签名 + 公证）、minisign 签名 `latest.json`

## 运行要求

- Rust **nightly**（CI/Release 锁定 `nightly`：`gpui 0.3.0` 使用尚未稳定的 `std::mem::DropGuard`，stable 1.96/1.97 均无法编译）
- Windows：MSVC / Visual Studio Build Tools、Windows SDK；打包还需 NSIS（`makensis`）
- macOS：Xcode Command Line Tools

> **Linux 暂不支持**：首期不做 Linux 平台适配与打包（见规划 D2）。

## 本地开发

```bash
# 构建并运行 GPUI 客户端
cargo run -p watt-toolkit-gpui
```

- **Windows 权限**：发布产物清单声明 `requireAdministrator`（Hosts 模式需写系统 hosts），因此安装后的主程序需在**管理员权限**下运行；`cargo run` 直接调试的是 `asInvoker` 开发二进制，启用 Hosts 模式时同样建议在提权终端启动。该提权提示由用户主动启动触发，静默升级过程不会额外弹 UAC。
- **Windows 后台静默**：主程序声明 GUI 子系统（`windows_subsystem = "windows"`），从快捷方式或提权启动时不会弹出 conhost / cmd 黑窗口；从已有终端启动时通过 `AttachConsole(ATTACH_PARENT_PROCESS)` 附着父控制台以保留 tracing 日志。默认窗口 1080×720（可缩放，最小 920×640），自绘顶栏；关闭主窗口默认隐藏到托盘继续后台运行，托盘「退出」才真正结束进程。
- **数据目录**：默认 `%APPDATA%\net.steampp.watttoolkit`（macOS 对应 Application Support），与历史 Tauri 版一致；可用 `WATT_DATA_DIR` 覆盖以便隔离测试或调试。
- **VS Code**：`.vscode/tasks.json` 提供 `build-gpui`，`F5` 使用 cppvsdbg 直接调试 `target/debug/watt-toolkit-gpui.exe`。

### 调试钩子（仅 debug 构建）

| 环境变量 | 用途 |
|----------|------|
| `WATT_GPUI_PAGE=home\|accelerator\|pool\|settings\|logs\|about` | 指定首屏页面，跳过默认 landing 规则 |
| `WATT_GPUI_SMOKE=start\|start-quit` | 启动 1.5s 后自动开启加速；`start-quit` 待引擎运行后自动退出 |
| `WATT_GPUI_UPDATE_DEMO=available\|modal\|downloading\|installing\|error` | 注入更新 UI 演示态（不触发真实网络检查） |

### 测试与静态检查

```bash
cargo test --workspace --lib                # 业务与 UI 单元测试
cargo test -p watt-toolkit-gpui             # 含无头页面/外壳集成用例
cargo test -p watt-core --test proxy_integration
cargo clippy --workspace --all-targets -- -D warnings
```

## 生产构建与打包

```bash
# 1) 构建 release 二进制
cargo build -p watt-toolkit-gpui --release

# 2) Windows：替换清单为 requireAdministrator 并生成 NSIS 安装器
python scripts/packaging/patch-manifest.py target/release/watt-toolkit-gpui.exe
"/c/Program Files (x86)/NSIS/makensis.exe" \
  /DVERSION=1.0.0-gpui.1 \
  /DBIN="D:\...\target\release\watt-toolkit-gpui.exe" \
  /DICON="D:\...\app\icons\icon.ico" \
  /DOUTFILE="Watt.Toolkit_1.0.0-gpui.1_x64-setup.exe" \
  scripts/packaging/windows-gpui.nsi

# 3) macOS：组装 Watt Toolkit.app，产出 .dmg + .app.tar.gz
APP_BIN=target/release/watt-toolkit-gpui VERSION=1.0.0-gpui.1 ARCH=x64 \
  OUT_DIR=dist bash scripts/packaging/macos-gpui.sh
```

> `app/build.rs` 仅嵌入图标与版本信息；gpui 0.3 默认已嵌入 `asInvoker` 清单，故 Windows 发布包在打包阶段用 `patch-manifest.py` 通过 `UpdateResourceW` 替换为「gpui DPI/SegmentHeap + `requireAdministrator`」合并清单。

## 发行与自动更新

推送 `v*` tag（如 `v1.0.0-gpui.1`）或手动触发 [release.yml](.github/workflows/release.yml) 后，流水线依次执行：

1. **version-check / ensure-release**：workspace 版本必须等于 tag（手动触发按 workspace 版本建 tag），且 tag 必须指向本次构建提交；创建 GitHub Release。
2. **build-windows**（x86_64 + arm64）：`cargo build --release` → `patch-manifest.py` 替换 `requireAdministrator` 清单并校验（缺 `requireAdministrator`/`PerMonitorV2` 直接失败）→ `makensis` 生成 `Watt.Toolkit_<ver>_{x64,arm64}-setup.exe` → 上传 Release。
3. **build-macos**（x86_64 + aarch64）：`cargo build --release` → `macos-gpui.sh` 输出 `Watt.Toolkit_<ver>_{x64,aarch64}.dmg` 与 `_app.tar.gz`，上传 Release。配置 Apple Secrets 时自动导入证书到临时 keychain → `codesign --options runtime --timestamp` → `notarytool --wait` 公证 → `stapler staple`；证书无效或未配置时降级为未签名构建（仅告警）。
4. **publish-manifest**：下载四份产物，调用 `scripts/packaging/release-manifest.mjs` 逐包签名并生成 `latest.json`，同时写出每个产物旁的 `.sig` 资产（base64 签名，等同清单里的 `signature` 字段）一并上传。
5. **finalize-release**：核对 Release 资产齐全（2 安装器 + 2 dmg + 2 更新包 + 4 `.sig` + `latest.json`），用 `scripts/packaging/release-notes.md` 生成发布说明正文（含下载表与安装/升级/回退说明）并标记为 Latest。

- **发版前改什么**：编辑 `scripts/packaging/release-notes.md`（同时用于应用内更新弹窗说明与 Release 正文），并把 `Cargo.toml` 的 workspace `version` 改成目标版本后推送 `v<version>` tag。
- **签名 Secrets**：`TAURI_SIGNING_PRIVATE_KEY`（base64 的 minisign 私钥，与存量 Tauri 0.6.0 同一密钥对）+ 可选 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。无口令时走 minisign CLI，trusted comment 带 `version:` 绑定版本；有口令时走 Tauri CLI `signer sign`（CI 自动安装），签名不带 `version:` 字段，GPUI 验签侧按兼容模式放行。Apple 侧为 `APPLE_CERTIFICATE` / `APPLE_CERTIFICATE_PASSWORD` / `APPLE_SIGNING_IDENTITY` / `KEYCHAIN_PASSWORD` / `APPLE_ID` / `APPLE_PASSWORD` / `APPLE_TEAM_ID`。
- **升级契约兼容**：`latest.json` 同时写 `{target}` 与 `{target}-{bundle}` 键；安装器支持 `/S /UPDATE /ARGS` 静默替换（兼容忽略历史 `/R`），因此存量 Tauri 0.6.0 客户端可直接静默升级到 GPUI 版，证书、设置、IP 池与加速项目勾选均保留。
- **静默升级不自动拉起**：安装器为 `RequestExecutionLevel user`，而主程序清单为 `requireAdministrator`；由安装器自动拉起会弹 UAC 打断后台静默并留下提权进程，因此升级完成后不重启，由用户从快捷方式主动启动（兼容旧版 `/R` 参数将被忽略）。
- **发布脚本回归**：`bash scripts/packaging/test-release-manifest.sh`（CI `packaging` job 运行）用一次性密钥覆盖「无口令 minisign」与「加密私钥 Tauri CLI」两条签名路径，逐项校验清单键、`.sig` 资产并用 `minisign -V` 真实验签。
- **回滚**：历史 `v0.6.0` Tauri 安装包仍可从 Releases 下载回退。

## 平台与性能

- **Windows**：全量功能与真机验收（含静默升级、关闭隐藏到托盘、单实例唤起）。
- **macOS**：支持构建、`.app` / `.dmg` 打包、Gatekeeper 脚本与更新；**Hosts 模式已实现**——由一次性管理员授权的特权 helper（`crates/watt-privhelper`，方案 B）代为绑定 443 端口（`SCM_RIGHTS` 传回 listener fd）与写入 `/etc/hosts`，首次启用 Hosts 模式弹一次密码框，之后启停不再弹窗，helper 随 App 退出自动终止；单实例 / 关闭隐藏仍待 mac 真机验收。
- **体积与静止主界面内存**（Windows x86_64，隔离数据目录，含全部子进程）：Tauri 0.6.0 主程序 25.5 MiB / 安装包 7.47 MiB、约 396 MB Working Set / 268 MB Private（7 进程，含 6 个 WebView2）；GPUI 1.0.0-gpui.1 体积优化后主程序 **17.93 MiB** / 安装包 **6.15 MiB**（代理转发热路径 `watt-core` 保持 `opt-level=3`）、约 59 MB Working Set / 61 MB Private（1 主进程，无 conhost），较 Tauri 基线主程序体积下降 **29.7%**、安装包下降 **17.7%**，常驻内存下降约 **77%–85%**。详细数据与优化明细见规划 §22.3、§24、§25。

## 文档索引

- [doc/gpui-migration-plan.md](doc/gpui-migration-plan.md)：GPUI 迁移规划、决策记录（D1–D5）与 M0–M6 执行记录
- [doc/MEMORY.md](doc/MEMORY.md)：代理链路、HTTP/2 差异与排障要点
- [doc/Watt Toolkit.md](doc/Watt%20Toolkit.md)、[doc/task.md](doc/task.md)：历史需求与问题排查记录
- [doc/auto-update-plan.md](doc/auto-update-plan.md)、[doc/迁移一致性审计.md](doc/迁移一致性审计.md)：更新契约与一致性审计

## 参考项目

[https://github.com/WattToolkit/WattToolkit](https://github.com/WattToolkit/WattToolkit)

## 许可证

本项目采用 GPL-3.0 许可证，详情见 [LICENSE](LICENSE)。
