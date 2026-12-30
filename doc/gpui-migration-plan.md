# Tauri + Vue → GPUI Kit 迁移实施方案

> 目标：将桌面壳与 UI 从 Tauri 2（WebView2 + Vue3 + ant-design-vue）迁移到 GPUI Kit 1.x（Rust 原生），
> 8 个业务 crate（25,704 行）零改动复用。撰写日期：2026-12-29。
> 估算基线：**28–46 人日（中位 ~36 人日）**，单人全时约 7–9 周。
> 本文档只做规划，不含实现。

---

## 一、目标与不变量

### 1.1 目标

| # | 目标 | 衡量方式 |
|---|------|----------|
| 1 | 删除运行时 WebView2 依赖，单二进制交付 | 进程树无 WebView2；安装包体积与内存对比基线下降 |
| 2 | 6 个页面 + 5 语言 + 明暗主题功能对等 | 见第六节验收矩阵逐项通过 |
| 3 | 核心引擎零改动 | `crates/` 除新增 `watt-service` 外不修改；现有测试全绿 |
| 4 | 托盘/单实例/更新/退出清理契约不变 | 强杀进程后无 hosts/系统代理/终端代理黑洞 |

### 1.2 不变量（任何改动不得破坏）

| 项 | 值 / 约束 | 原因 |
|----|-----------|------|
| 应用标识 | `net.steampp.watttoolkit` | 数据目录/证书目录分裂会导致用户配置丢失 |
| hosts 标记 | `# Steam++ Start` / `# Steam++ End` | 与 C# 版/旧版共用，清理逻辑依赖 |
| 端口 | 443 / 26501 / 8868 | 接入面与运行态一一对应 |
| 黑洞铁律 | hosts 处于劫持态 ⇒ 443 必须监听；反之不可留 hosts 块 | 启动 `cleanup_orphans` + 退出清理两侧兜底 |
| IPC 语义 | 44 个命令的参数与 DTO 字段 | 服务层解耦后 Tauri 版与 GPUI 版共用同一套 |
| 更新契约 | `latest.json` + minisign 签名 + `installMode=quiet` | 老版本用户升级链路不断 |
| 窗口 | 默认 1080×720、可缩放（最小 920×640）、自绘顶栏（见 §23 契约更新） | 原 960×640 固定设计，M6 后调整为可缩放以适配高分辨率屏 |
| 语言 | zh-Hans / zh-Hant / en / ja / fr | 5 份 locale 约 1,878 行 |

### 1.3 非目标（本期不做）

- 不改 `watt-core`/`watt-cert`/`watt-hosts`/`watt-dns`/`watt-script`/`watt-config`/`watt-cloud`/`watt-elevate` 的业务逻辑。
- 不新增功能（加速项目、IP 池、日志行为与当前 Tauri 版保持一致）。
- 不保留常驻 WebView 做过渡（否则内存收益归零）。
- **不纳入 Linux 平台支持**（已定 D2）：仅 Windows 全量验收 + macOS 构建/手工验收；Linux 特权与非特权均留待二期。

### 1.4 已确认决策（2026-12-29）

| # | 决策点 | 结论 | 影响 |
|---|--------|------|------|
| D1 | 托盘实现 | **社区 crate 优先**，M0 验证不可用再兜底自研 Win32/AppKit | 风险 R1 的缓解路径固定为「先 A 后 B」 |
| D2 | Linux | **不做**（首期及本期均不纳入） | 省 2–4 人日；打包仅 Windows + macOS |
| D3 | 更新通道 | **自研 minisign 校验，保持与现有 `latest.json` 契约兼容** | 旧版本用户升级链不断（M5 必测） |
| D4 | i18n | **现成 crate**（如 `rust-i18n`） | 不写自研 resolver，只写 TS locale → 资源转换脚本 |
| D5 | 旧 `ui/` | **切换发布后删除** | M6 删除 `ui/`，不长期保留 |

---

## 二、目标架构

```
D:/Project/Watt-Toolkit-Tauri/
├── crates/
│   ├── watt-service/          # 新增：host-independent 应用服务层（原 commands/* 的业务逻辑）
│   │   └── src/{lib.rs, state.rs, engine.rs, cert.rs, settings.rs,
│   │            accelerate.rs, ip_pool.rs, logs.rs, update.rs, app_info.rs}
│   ├── watt-*（8 个现有 crate） # 零改动
│   └── ...
├── src-tauri/                 # 过渡期保留：薄适配层，命令体只做 DTO 转换 + 调 watt-service
├── app/                       # 新增：GPUI 应用二进制（watt-toolkit-gpui）
│   ├── src/main.rs            # gpui_kit::application().run(...)
│   ├── src/state.rs           # Arc<AppServices> + Entity 状态
│   ├── src/theme.rs           # 三态主题（light/dark/auto → Theme）
│   ├── src/i18n.rs            # 5 语言资源加载与切换
│   ├── src/router.rs          # 6 路由（Sidebar 选中态 + landing 规则）
│   ├── src/platform/{tray.rs, single_instance.rs, updater.rs, opener.rs}
│   ├── src/views/{home.rs, accelerator.rs, ip_pool.rs, settings.rs, logs.rs, about.rs}
│   ├── src/widgets/{table.rs, form.rs, confirm.rs, log_view.rs, ...}
│   └── assets/（图标、locale 资源，由构建期 include_str!）
└── ui/                        # 迁移完成后删除（保留至切换发布）
```

### 2.1 分层与依赖方向

```
views (GPUI Entity) ──► AppState(Arc<AppServices> + Entity 字段)
                            │
                            ▼
                     watt-service（纯 Rust，异步，术语：service 方法）
                            │
                            ▼
            watt-core / watt-cert / watt-hosts / watt-dns / watt-script /
            watt-config / watt-cloud / watt-elevate（现有 8 crate）
```

- `watt-service` **不得依赖 `tauri` 或 `gpui`**，可独立用 `cargo test` 验证。
- Tauri 过渡期：`src-tauri/src/commands/*.rs` 变为 1 行委托；GPUI 版直接从 `watt-service` 取数。
- 原 `AppState`（`engine` Mutex、`ca` RwLock、`settings_lock`、`cert_lock`、`data_dir`、`migration`）整体下沉为 `watt_service::AppServices`。
- 事件通道：`watt://engine-state-changed` / `watt://update-progress` → 改为 `tokio::sync::watch` / `broadcast`；GPUI 侧 `cx.spawn` 订阅后 `cx.notify()`；Tauri 过渡期由适配层转发为 `app.emit`。

### 2.2 命令 → 服务模块映射（44 个）

| service 模块 | 原命令 |
|--------------|--------|
| `app_info` | `get_app_info` |
| `engine` | `engine_start` `engine_stop` `engine_get_state` `engine_get_stats` `engine_probe_summary` |
| `cert` | `cert_get_status` `cert_get_info` `cert_install` `cert_uninstall` `cert_export_ca` `cert_diagnose` `cert_regenerate` |
| `settings` | `settings_get_proxy` `settings_save_proxy` `dns_probe_doh` `community_hosts_get_settings` `community_hosts_save_settings` `community_hosts_refresh` |
| `accelerate` | `accelerate_get_projects` `accelerate_refresh` `accelerate_set_enabled` `accelerate_get_rules` `accelerate_connectivity_test` |
| `ip_pool` | `ip_pool_refresh` `ip_pool_builtin_list` `ip_pool_domain_overview` `ip_pool_list` `ip_pool_save_domain` `ip_pool_remove_domain` `ip_pool_clear` `ip_pool_refresh_host` `ip_pool_probe_domain` |
| `logs` | `proxy_access_logs` `proxy_access_logs_clear` `runtime_logs` `runtime_logs_clear` |
| `update` | `update_check` `update_install` `update_get_settings` `update_save_settings` `update_gatekeeper_script` |
| `migrate` | `migration_get_report` |
| 保留在宿主 | `open_external`（`open` crate） |

### 2.3 状态管理映射（Pinia → GPUI Entity）

| 现 Pinia store | 行数 | GPUI 侧承载 |
|----------------|-----:|-------------|
| `proxy.ts` | 196 | `AppState.proxy: Entity<ProxyState>`（1s stats 轮询、15s probe 轮询、engine-state 订阅） |
| `settings.ts` | 101 | `Entity<SettingsForm>`（ensureLoaded 去重、loadError） |
| `cert.ts` | 91 | `Entity<CertState>` |
| `accelerate.ts` | 333 | `Entity<AccelerateState>`（catalog、勾选集、分组测试、折叠态） |
| `ipPool.ts` | 197 | `Entity<IpPoolState>` |
| `logs.ts`（在 LogsPage） | — | `Entity<LogsState>`（双 tab、分页、定时刷新） |
| `update.ts` | 356 | `Entity<UpdateState>` + `UpdateService` 进度订阅 |
| `theme.ts` / `app.ts` | 91 | `theme.rs`（三态 + 系统明暗监听）+ `app_info` |

---

## 三、阶段规划（里程碑）

> 依赖关系：M0 → M1 → M2 → M3 → M4 → M5 → M6；M1 可与 M0 并行，M5 可与 M4 后半段并行。
> 每个里程碑均要求可编译、可演示、可回滚（独立分支或 feature 开关）。

### M0 预研与技术切片（3 人日）— 先暴露阻塞点

| 任务 | 交付物 | 验收 |
|------|--------|------|
| 锁 `gpui-kit = "~1.1"`，确认 Rust 1.100.1 编译通过，`cargo tree -d` 无重复 gpui | `Cargo.toml` 依赖接通、空窗口可跑 | `cargo run -p watt-toolkit-gpui` 打开窗口 |
| 托盘方案验证：评估 `gpui-tray`/`tray-icon` 可用性，兜底 Win32 `Shell_NotifyIcon` + 事件桥接 | 托盘 PoC（左键唤起、菜单三项） | 关闭窗口隐藏、托盘退出清理生效 |
| 中文 IME / 字体 / DPI 验证（Windows 优先） | 记录截图与已知问题 | 中文输入框可正常组字 |
| 单实例 PoC（Win32 命名互斥 + 唤起） | `platform/single_instance.rs` | 二次启动不产生第二进程 |
| 组件冒烟：`Root` + `Sidebar` + `DataTable` + `AlertDialog` + `Select` 各 1 例 | 组件 Demo 页 | 无编译错误、交互正常 |

**门禁（Go/No-Go）**：托盘 + 中文 IME + 单实例三项任一未通过，暂停后续阶段，先解决或调整方案。

### M1 服务层解耦（6 人日）— 独立可交付、零回归

| 任务 | 说明 |
|------|------|
| 新建 `crates/watt-service` | 迁入 `AppState`、`migrate.rs`；定义 `AppServices::new(data_dir)` |
| 迁 44 个命令体 | 参数/DTO 原样保留；去掉 `#[tauri::command]` 与 `AppHandle` 参数 |
| 事件通道 | `engine-state`、`update-progress` 改为 watch/broadcast；Tauri 壳转发 |
| `src-tauri/commands/*` 改薄委托 | 每个命令函数变成 1–3 行 |
| 回归测试 | 新增 service 层单测（覆盖参数校验、锁顺序、错误映射） |

**验收**：`cargo test --workspace` 全绿；`cargo clippy --workspace --all-targets` 无新增告警；Tauri 版手工冒烟无回归；`src-tauri` 命令注册表不变（仍是 44 条）。

### M2 宿主与保活（6 人日）

| 任务 | 说明 |
|------|------|
| `app/src/main.rs` 启动序列 | 日志（`runtime_log` 环形缓冲保留）→ 首启迁移 → CA `load_or_generate` → 装配 `AppServices` → 启动清理 `cleanup_orphans` → 终端代理残留清理 → 托盘 |
| 窗口生命周期 | 默认 1080×720、可缩放（最小 920×640）、自绘顶栏；关闭请求拦截隐藏；托盘左键唤起；退出菜单走完整清理（引擎 shutdown + 终端代理还原） |
| 托盘三行为 | 网络加速启停（复用 `tray.rs::toggle_accelerate` 逻辑，下沉到 `watt-service::engine::toggle_from_settings`）、打开主面板、退出 |
| 单实例 | 命名互斥 + 唤醒已有实例窗口 |
| 后台任务 | community hosts 30min 检查循环（`tokio` 定时 → GPUI 后台 task）；`runtime_log` 采集层 |

**验收**：与 `doc/MEMORY.md` 铁律一致——强杀进程/正常退出/托盘退出三种路径后，hosts 无残留标记块、系统代理不指向死端口、终端代理环境变量已还原（按 §6.1 检查表逐项核对）。

### M3 UI 基座（4 人日）

| 任务 | 说明 |
|------|------|
| 主题 | 三态 light/dark/auto → `gpui_kit` Theme；语义 token 对齐现有 `base.css` 的 `--bg/--border/--primary`；原生标题栏深浅同步（Win DWM / macOS AppKit） |
| i18n | 现有 5 份 TS locale → 资源文件（一次性转换脚本，转换结果入库）；Rust 侧用现成 crate（`rust-i18n`，已定 D4）`t!("nav.home")` + 参数插值；`zh-Hans`/`zh-Hant`/`en`/`ja`/`fr` 切换即时刷新 |
| 外壳 | `Sidebar`（6 项 + 折叠 + 底部引擎状态徽标）+ 顶栏标题 + 内容滚动区；landing 规则（引擎未运行默认进加速页） |
| 通用封装 | `widgets/table.rs`（DataTable 分页/列宽/排序封装）、`widgets/form.rs`（label + 校验）、`widgets/confirm.rs`（AlertDialog 二次确认）、`toast`（Notification） |
| 存储 | localStorage → 配置文件（`Settings/UiState.json`：主题、折叠态、语言等） |

**验收**：外壳可切换 6 页（占位）、切 5 语言、切明暗，960×640 无溢出；`gpui_kit::test` 至少 1 个 headless 用例通过。

### M4 页面迁移（11 人日）— 按复杂度从低到高

| 顺序 | 页面 | 行数 | 主要组件 | 估时 | 风险 |
|-----:|------|-----:|----------|-----:|------|
| 1 | AboutPage | 158 | Card/Typography/Button | 0.5 | 低 |
| 2 | HomePage | 155 | Card/Statistic/Tag | 0.5 | 低 |
| 3 | LogsPage | 411 | Tabs + 双表格 + 分页 + 筛选 + 定时刷新 | 1.5 | 中（表格刷新性能） |
| 4 | AcceleratorPage | 640 | Segmented + Collapse + 分组表 + 连通性测试 + 折叠态持久化 | 2.5 | 中 |
| 5 | SettingsPage | 792 | 5 卡片表单 + DNS 有序列表编辑 + 证书区 + 主题 Segmented | 3.0 | 中高（表单状态多） |
| 6 | IpPoolPage | 861 | 多表格 + Segmented + Modal 编辑 + Popconfirm + 社区 hosts 表单 | 3.0 | 高（交互最多） |
| — | UpdateModal / UpdateBanner / AppHeader | ~510 | Dialog/Progress/Banner | 1.0 | 中（进度事件） |

**每页完成定义（DoD）**：

1. 数据与行为与 Tauri 版逐项对照一致（含边界：空态、加载、错误、二次确认、禁用态）。
2. 全部文案走 i18n，5 语言无截断/无换行溢出（960×640 下检查）。
3. 明暗两套主题下显示正常。
4. 至少 1 个 headless UI 交互测试（关键操作路径）。
5. 与后端 service 调用无阻塞 UI（长任务用 `cx.spawn` + 加载态）。

**验收**：与 Tauri 版并排跑同一套手工用例，差异为 0（截图/行为记录进 `doc/`）。

### M5 自动更新与分发（6 人日）

| 任务 | 说明 |
|------|------|
| 自研 updater | 复用现有 `update.rs` 的候选 endpoint 逻辑（GitHub 源 + 自定义源 + 引擎代理直连）；`latest.json` 解析、版本比较、下载（`reqwest` 流式进度）、**minisign 验签**、`expectedVersion` 校验、安装前强制停引擎 |
| 平台安装 | Windows：NSIS `/S` 静默安装（安装器接管后进程退出）；macOS：zip/dmg 解压覆盖 + Gatekeeper 脚本；~~Linux~~（D2：不做） |
| 打包 | Windows：NSIS/Inno Setup 脚本（沿用 `net.steampp.watttoolkit`、图标、requireAdministrator 清单）；macOS：`.app` + codesign + notarytool；~~Linux AppImage~~（D2：不做） |
| 发布产物 | `latest.json` 生成脚本（签名由 minisign 密钥产出），与现有 GitHub Release 通道兼容 |
| 升级链路实测 | 用当前 Tauri 0.6.0 安装版 → 检测到 GPUI 版 → 静默安装成功且数据目录复用 |

**验收**：Tauri 0.6.0 → GPUI 版真实升级一次（Windows 真机），升级后证书、设置、IP 池缓存、加速项目勾选全部保留；macOS 侧至少完成本地构建 + 手工安装验证。

### M6 稳定化与切换（4 人日）

| 任务 | 说明 |
|------|------|
| 全量回归 | 第六节验收矩阵逐项勾选；`cargo test --workspace`、`clippy`；headless UI 用例全绿 |
| 性能对比 | 冷启动时间、常驻内存（GPUI vs Tauri+WebView2）、二进制/安装包体积，记录到 `doc/` |
| 灰度与回滚 | GPUI 版先发预发布 tag；保留 Tauri 版安装包可回退；确认无阻断再切默认发布 |
| 清理 | 删除 `ui/`、`src-tauri/` 中 UI 相关配置（`tauri.conf.json`、capabilities、`build.rs` 保留项视 R2 决定）；更新 README/脚本 |

---

## 四、平台能力对照与选型

| 能力 | Tauri 现方案 | GPUI 方案 | 备注 / 风险 |
|------|--------------|-----------|-------------|
| 系统托盘 | `tauri::tray`（`tray.rs` 255 行） | **社区 crate 优先**（`gpui-tray` 等，D1）；不可用再兜底 Win32 `Shell_NotifyIcon` + AppKit `NSStatusItem`，事件经通道投递到 GPUI 主线程 | **最高风险**，M0 门禁项；菜单项文案需随引擎状态更新 |
| 单实例 | `tauri-plugin-single-instance` | Win32 命名互斥 / Unix 锁文件 + 唤起已有窗口 | M0 PoC；需处理「二次启动不要误清理运行中实例的 hosts/系统代理」 |
| 窗口生命周期 | `RunEvent::Exit` + `CloseRequested` | GPUI 自带事件循环；关闭拦截 + 退出清理手动编排 | 退出清理顺序：停引擎 → 终端代理还原 → 退出 |
| 自动更新 | `tauri-plugin-updater` + minisign | **自研**（`minisign-verify` + 现有下载逻辑，D3） | 契约必须兼容（`latest.json`、签名、静默安装） |
| 打开外链 | `tauri-plugin-opener` | `open` crate | 无风险 |
| 打包 | Tauri bundler（NSIS / dmg / AppImage） | Windows 安装器脚本 + macOS 打包脚本（Linux 不做，D2） | 发布流水线需重建 |
| 主题/标题栏 | antd algorithm + `setTheme` | `gpui_kit` Theme + Win DWM `DWMWA_USE_IMMERSIVE_DARK_MODE` / macOS appearance | M3 |
| i18n | vue-i18n（5 语言） | Rust 侧资源 + 切换通知（Kit 内置 locale 仅覆盖组件内置文案） | 业务文案需全量迁移 |
| 本地存储 | localStorage + 后端 JSON | 全部走 `Settings/*.json` | 迁移后 `localStorage` 项丢失一次（可接受，需在发布说明注明） |
| 通知/提示 | antd `message` / `notification` | `window.push_notification` / Notification | — |
| 表格 | `a-table`（分页在前端/后端） | `DataTable`/`Table`（虚拟滚动、固定列、排序、多选）+ 自封装分页条 | LogsPage 分页由后端 DTO 返回，需对接 |
| 二次确认 | `a-popconfirm` | `AlertDialog`（不可点遮罩关闭） | 符合「删除二次确认」约定 |
| 图标 | `@ant-design/icons-vue` | Kit 内置 Lucide（`gpui-kit-assets`） | 个别图标需替换选型 |

---

## 五、工作分解与排期

| 里程碑 | 内容 | 人日 | 依赖 | 并行建议 |
|--------|------|-----:|------|----------|
| M0 | 预研切片 | 3 | — | — |
| M1 | 服务层解耦 | 6 | — | 可与 M0 并行（2 人） |
| M2 | 宿主保活 | 6 | M0、M1 | — |
| M3 | UI 基座 | 4 | M0 | 可与 M1 并行（前端位） |
| M4 | 6 页面 + 3 组件 | 11 | M2、M3 | 2 人可对半并行（页间无强依赖） |
| M5 | 更新与打包 | 6 | M1 | 可与 M4 后半段并行 |
| M6 | 稳定与切换 | 4 | M4、M5 | — |
| **合计** | | **40** | | 单人约 8 周；2 人约 5 周 |

> 相较上轮区间 28–46 人日：本表取中位规划值，各阶段实际预留 ±30% 缓冲（见第七节风险）。

---

## 六、验收矩阵

### 6.1 代理状态清理（每轮迭代必测）

| # | 场景 | 预期 |
|---|------|------|
| 1 | 托盘/面板启动 Hosts 模式 → 关闭窗口（隐藏） | 443 仍监听，加速不断 |
| 2 | 托盘「退出」 | hosts 无 `Steam++` 块；443 释放；终端代理环境变量还原 |
| 3 | 任务管理器强杀进程 → 重新启动 | 启动清理：hosts 残留块摘除；系统代理若指向死端口被撤销 |
| 4 | 引擎运行中 → 托盘「退出」→ 立刻再次启动 | 无端口占用、无重复 hosts 块 |
| 5 | 卸载/重启后 | 系统代理不指向本机死端口 |

### 6.2 页面功能

| 页面 | 核查点 |
|------|--------|
| Home | 引擎状态标签、流量统计 1s 刷新、证书/应用信息卡、更新横幅 |
| Accelerator | 模式切换、项目勾选保存、分组折叠态持久化、连通性测试逐项 RTT、启动/停止 |
| IpPool | 域名概览、内置池、社区 hosts 设置/立即拉取、IP 增删改、单域名探测/刷新、清空二次确认、编辑弹层校验 |
| Settings | 5 组设置加载/保存、DNS 服务器有序编辑（增删/上移下移/默认/DoH 探测）、证书安装/卸载/重新生成/导出/诊断、更新设置 |
| Logs | 双 tab、过滤、分页、自动刷新、清空确认、状态码/级别着色 |
| About | 版本信息、检查更新、手动下载、开源地址 |

### 6.3 跨切面

- 5 语言切换（含日期/字节/时间格式）；明暗主题；默认 1080×720 与最小 920×640 下无截断与换行溢出；中文 IME；100%/125%/150% 缩放；关闭→托盘→恢复。
- 单实例：运行中再次双击图标 → 唤起原窗口。

### 6.4 自动化

- `cargo test --workspace`（现有 crates + `watt-service` 新增单测）
- `cargo clippy --workspace --all-targets -- -D warnings`（或项目既有标准）
- `gpui_kit::test` headless 用例：外壳路由、至少每页 1 条关键路径
- 升级链路：Tauri 0.6.0 → GPUI 版（Windows 真机）

---

## 七、风险登记与缓解

| # | 风险 | 概率 | 影响 | 缓解 |
|---|------|-----|------|------|
| R1 | 托盘在 GPUI 下不稳定/需自研平台代码 | 高 | 高 | M0 门禁；预留 Win32/AppKit 原生实现 + 2 人日缓冲 |
| R2 | 中文 IME/字体/缩放问题 | 中 | 高 | M0 真机验证；必要时锁 `gpui-kit` 版本并上报上游 |
| R3 | 自研 updater 与旧通道不兼容 | 中 | 高 | 先写校验/安装的纯函数单测；用真实 Release 做升级演练 |
| R4 | 表单/表格交互与 antd 行为差异（校验时机、分页、空态） | 中 | 中 | 逐页 DoD 对照；`AlertDialog`/`Input` 行为差异记录到迁移说明 |
| R5 | Linux 需 Vulkan、无 WebView2 兜底，验证成本高 | — | 低 | **已定不做（D2）**；若二期接入另估 +2–4 人日 |
| R6 | GPUI 上游 0.x 变更拖累 | 低 | 中 | 锁 `gpui-kit = "~1.1"`；升级单独提交；`cargo tree -d` 检查 |
| R7 | 迁移期 Tauri 版仍需修 bug，双线分叉 | 中 | 中 | 服务层/M1 完成后两版共用 `watt-service`，UI 修复只在 Tauri 版做、GPUI 版按页补齐 |
| R8 | 工作区 8 个未提交改动丢失或混入 | — | 低 | 已处理：2026-12-29 已作为独立 commit 提交（`cargo check` + `vue-tsc` 通过） |

---

## 八、分支、提交与发布策略

1. **开工前**：原工作区 8 个未提交改动（`update.rs`、`IpPoolPage.vue`、5 个 locale、`components.d.ts`）已于 2026-12-29 提交到 `main`。
2. **M1 独立 PR**：`feat/service-layer` 合入 `main`，对 Tauri 版零行为变化，可立即发布 0.6.x。
3. **M0/M2–M5**：在 `feat/gpui` 分支（或独立 worktree）推进，按里程碑打 tag，不阻塞 `main` 的 Tauri 修复。
4. **M6 切换**：`feat/gpui` 合入并发布 `1.0.0-gpui.1` 预发布；观察一版后切换默认发布渠道；确认后**删除 `ui/` 与 `src-tauri/` 残留 UI 配置**（D5）。
5. **依赖变更纪律**：任何 `gpui-kit`/GPUI 升级单独提交并附 `cargo tree -d` 输出与变更说明。

---

## 九、决策记录

D1–D5 已于 2026-12-29 确认，结论见 **§1.4**，摘要：

- D1 托盘：社区 crate 优先（M0 门禁验证，失败再自研）
- D2 Linux：不做（本期仅 Windows 验收 + macOS 构建验收）
- D3 更新：自研 minisign 并保持 `latest.json` 契约兼容
- D4 i18n：采用现成 crate（如 `rust-i18n`）
- D5 旧 `ui/`：切换发布确认后删除（不长期保留）

---

## 十、M0 执行记录（2026-12-29，`feat/gpui`）

### 10.1 依赖与构建

| 项 | 结果 |
|----|------|
| `gpui-kit` | 锁定 `~1.2`（实测 1.2.0），`default-features = false, features = ["gpui-pre", "component", "assets"]`；解析到官方 `gpui 0.3.0` |
| `cargo tree -p watt-toolkit-gpui -d` | **无重复 gpui/gpui-kit**（仅 windows-sys 多版本，为项目原有） |
| `cargo check -p watt-toolkit-gpui` | 通过；首次解析索引约 20 分钟（crates.io 稀疏索引慢），二次构建 67s，增量 `cargo check` <1s |
| `cargo check --workspace` | 通过（仅仓库原有 warning，如未使用的 workspace 依赖 `async-trait`、`watt-script` 未用 `thiserror`） |
| 本机工具链 | rustc/cargo 1.100.1，Windows x64 MSVC |

### 10.2 托盘选型结论（D1 验证）

- `gpui-tray 0.3.0` **不可用**：其 `gpui-kit` feature 依赖 `gpui-pre 0.3.4`（gpui 快照 crate），`gpui` feature 依赖 `gpui 0.2.2`；与 gpui-kit 1.2 使用的官方 `gpui 0.3.0` 为不同 crate，`App`/`MenuItem` 类型不互通。
- 落地替代：**`tray-icon 0.25` + `muda`（Tauri 托盘同源社区库）**，菜单/事件经 crossbeam 通道在 GPUI 主线程 80ms 轮询处理；图标复用 `src-tauri/icons/32x32.png`。
- 已实测：启动日志 `[tray] 已创建（M0 PoC）`，进程稳定；左键唤起/右键菜单文案切换需**人工点击托盘图标**确认（M0 遗留人工项）。

### 10.3 运行时验证（Windows 真机，debug 构建）

| 验证项 | 结果 |
|--------|------|
| 窗口 | 客户区 **960×640**（外框 976×679），`WS_THICKFRAME=false`（不可缩放），居中打开 |
| 关闭到托盘 | 发送 `WM_CLOSE` → 窗口不可见（`IsWindowVisible=false`）、进程存活；实现为 Win32 `ShowWindow(SW_HIDE)`，找不到 HWND 时回退 `window.minimize_window()` |
| 单实例 | 命名互斥 `Local\net.steampp.watttoolkit.gpui`；二次启动 0.03s 退出（退出码 0）、进程数保持 1，并把已隐藏的主窗口重新显示（`IsWindowVisible=true`） |
| 内存 | debug 构建工作集约 106 MB（release 基线待测） |
| 组件冒烟页 | Sidebar（6 导航项 + 激活态）/ Input / Select（主题切换）/ Switch / AlertDialog 二次确认 / DataTable（4 列 3 行）全部编译通过并完成首帧渲染（窗口可见） |

### 10.4 待人工验证 / 遗留

1. **中文 IME 组字、托盘交互（左键唤起、右键菜单项、菜单「退出」）**：需人工在桌面操作确认（代码路径已就绪）。
2. **GPUI 0.3 无公开 `Window::hide()`**：当前用 Win32 `SW_HIDE` 兜底（按标题查 HWND）；M2 改自建隐藏消息窗口 / 命名管道，解除与窗口标题耦合，并补 macOS 单实例与隐藏。
3. 托盘「网络加速 - 启动/停止」目前是占位文案切换；M2 接入 `watt-service` 的真实引擎启停与退出清理。
4. macOS 侧单实例/隐藏尚未实现（`single_instance.rs` 非 Windows 分支为占位 `true`）。
5. 新增 `app/` crate：`watt-toolkit-gpui`，已加入 workspace members；尚未接入打包/发布流水线（M5）。

---

## 十一、M1 执行记录（2026-12-29，`feat/gpui` 分支）

### 11.1 产出

| 项 | 结果 |
|----|------|
| 新增 `crates/watt-service` | **2,727 行**（含迁移的 `runtime_log.rs` 305 行、`migrate.rs` 130 行、原命令层测试与新增事件/更新校验测试） |
| `src-tauri/src` 壳层 | 3,206 → **950 行**（-70%）；`commands/*` 变为 1–3 行/命令的薄委托 |
| 命令注册表 | `generate_handler!` 仍为 **44 条**，命令名 / 参数名 / 返回 DTO / serde 字段名全部不变 |
| 测试 | `watt-service` 23 passed / 3 ignored（网络类）；`cargo test --workspace` 全绿 |
| 检查 | `cargo clippy -p watt-service -p watt-toolkit-app --all-targets` 0 新告警；`cargo build -p watt-toolkit-app` 链接成功；`cargo check -p watt-toolkit-gpui` 通过 |

### 11.2 结构

- `AppServices`（`state.rs`）：原 `AppState` 全部字段 + `EventBus`；新增 `AppServices::bootstrap(data_dir)`（建目录 → 注入系统代理快照路径 → 首启迁移 → IP 池热加载 → CA 加载/生成 → 上次残留清理 → 终端代理残留清理）与 `shutdown_engine()`（引擎 `shutdown` + 终端代理还原 + 事件广播）。
- 41 条命令逻辑下沉为 `AppServices` 方法或 `watt_service::*` 模块函数（`engine`/`cert`/`settings`/`community_hosts`/`accelerate`/`ip_pool`/`logs`/`update`）。
- 托盘逻辑下沉：`AppServices::toggle_accelerate()` / `start_engine_from_settings()`（原 `src-tauri/src/tray.rs` 中约 120 行配置装配）。
- 事件：`EventBus` 用 `tokio::sync::watch` 广播引擎状态（修订号计数）与更新进度；Tauri 壳 `spawn_event_bridges` 转发为 `watt://engine-state-changed` / `watt://update-progress`，引擎状态变更时统一查询最新状态刷新托盘文案（`sync_tray_label`）。
- 更新安装进度（下载中 100ms 节流 / 进入安装）改为 `events.notify_update_progress(UpdateProgress { .. })`，事件载荷 JSON 与原 `UpdateProgressDto` 一致。

### 11.3 仍在 Tauri 壳的 3 条命令（有意保留，非遗漏）

| 命令 | 原因 | 计划 |
|------|------|------|
| `update_check` / `update_install` | 依赖 `tauri-plugin-updater`（minisign 校验、多源回退、平台安装） | **M5(一) 已完成**：整体下沉 `watt-service::update` 并移除 `tauri-plugin-updater` 依赖（见 §18）；`open_external` 仍在宿主 |
| `open_external` | 依赖 `tauri-plugin-opener` | URL 白名单校验已下沉 `watt_service::update::validate_external_url`；GPUI 侧用 `open` crate |

### 11.4 待人工验证 / 遗留

1. **Tauri 版手工冒烟**：`watt-toolkit-app` 二进制内嵌 `requireAdministrator` 清单，本次只验证了编译/链接与全量单测，未启动真实窗口；建议发布前用管理员终端跑一轮「启停引擎 / 托盘启停 / 设置保存 / 证书状态 / 更新检查」确认无回归。
2. M1 改动与 M0 的 `app/` 无耦合：如需按计划独立合入 `main`，可将 M1 提交 cherry-pick 到 `main`（仅 `Cargo.toml` members 列表有 `"app"` 一行差异）。
3. GPUI 壳接入 `watt-service` 属于 M2：需为 GPUI 侧提供 tokio 运行时桥接（`AppServices` 全异步），并在事件桥接里同步托盘文案与 `cx.notify()`。

---

## 十二、M2 执行记录（2026-12-29，`feat/gpui` 分支）

### 12.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/services.rs`（新增） | 宿主装配：日志（tracing + `RuntimeLogLayer` 环形缓冲）、rustls provider、`WATT_DATA_DIR` 覆写、tokio 多线程运行时、`AppServices::bootstrap`、社区 hosts 刷新循环、引擎状态事件桥接（`ENGINE_RUNNING` 原子量）、`toggle_accelerate()`（防重入 `TOGGLE_BUSY`）、`shutdown()`（`block_on(shutdown_engine)`） |
| `app/src/main.rs` | 启动序列：单实例 → `services::init` → GPUI 窗口（记录 HWND）→ 托盘 → 退出后 `services::shutdown()`；debug 构建含 `WATT_GPUI_SMOKE=start/start-quit` 冒烟钩子 |
| `app/src/single_instance.rs` | 隐藏 IPC 窗口（类名 `WattToolkit.GpuiHost`，`WS_EX_TOOLWINDOW`，不进任务栏/Alt-Tab）；第二实例 `PostMessage(WM_APP+1)` 唤起主窗口；主窗口 HWND 经 `raw_window_handle::HasWindowHandle` 记录，隐藏/还原/置顶直接操作 HWND，不再按标题查窗 |
| `app/src/tray.rs` | 菜单项接入真实 `toggle_accelerate()`；主线程 80ms 轮询同步「网络加速 - 启动/停止」文案；「退出」→ `cx.quit()` → `main` 退出清理；退出时 `_tray` 析构移除托盘图标 |
| `app/src/views.rs` | 侧栏底部显示真实引擎状态（`引擎：运行中 / 未启动`）；新增「启动/停止加速」按钮；订阅 `services.events.subscribe_engine_state()` 刷新 |

### 12.2 数据目录约定

- 解析顺序：`WATT_DATA_DIR` 环境变量（测试/诊断用）→ `dirs::data_dir()/net.steampp.watttoolkit`（与 Tauri v2 `app_data_dir` 同路径）→ `watt_config::settings::app_data_dir()` 兜底。已确认本机 Tauri 版数据位于 `%APPDATA%\net.steampp.watttoolkit`，升级迁移不丢设置/证书/IP 池。

### 12.3 运行时验证（Windows 真机，debug 构建，隔离数据目录 `WATT_DATA_DIR=%TEMP%\watt-gpui-m2-data` 拷贝自真实数据）

| # | 场景 | 结果 |
|---|------|------|
| A | 启动 → 自动切换加速（System 模式，26501）→ 1.5s 后 `cx.quit()` 正常退出 | 引擎进入 `Running`；注册表 `ProxyEnable=1 / ProxyServer=127.0.0.1:26501`；终端代理注入 9 个变量；退出后 `ProxyEnable=0 / ProxyServer=127.0.0.1:9000`（基线）还原、终端代理环境变量还原、无残留备份文件、26501 端口关闭、退出码 0 |
| B | 运行中 `taskkill /F` → 残留代理（ProxyEnable=1、HTTP_PROXY 等仍在、备份文件存在）→ 重新启动 | 启动日志：`启动清理残留代理状态: system_proxy(127.0.0.1:26501)`、`已还原上次残留的终端代理环境变量`；注册表恢复基线、环境变量清空、备份文件删除、进程正常存活 |
| C | 关闭主窗口（`WM_CLOSE`）→ 再启动第二个实例（连续两次） | 隐藏 IPC 窗口存在且 `IsWindowVisible=false`、`WS_EX_TOOLWINDOW=true`；`WM_CLOSE` 后主窗口不可见且进程存活；第二实例 **0.01s 退出**、进程数保持 1，主窗口恢复可见（重复两次均通过） |

验证后本机基线已确认还原：无 `watt-toolkit-gpui` 残留进程、hosts 无 `Steam++` 标记、`ProxyEnable=0 / ProxyServer=127.0.0.1:9000`。

### 12.4 待人工验证 / 遗留

1. **托盘真实点击**：右键菜单「网络加速 - 启动/停止」、左键唤起、菜单「退出」（自动化已验证同一 `toggle_accelerate` / `focus_main_window` / `cx.quit()` 代码路径，托盘鼠标交互仍需人工点一次）。
2. **中文 IME 组字**（M0 遗留项）仍需人工在输入框确认。
3. 退出清理 `shutdown_engine` 在 System 模式下约耗时 5s（引擎优雅关停）；与 Tauri 版 `RunEvent::Exit` 同路径。当前托盘图标随 `cx.quit()` 立即移除，进程在后台完成清理后退出。
4. macOS 单实例/隐藏仍为占位（当前规划 Windows 全量验收）；`smoke` 钩子仅 debug 构建包含（`#[cfg(debug_assertions)]` + 环境变量门控）。
5. M2 未改动 `src-tauri` 与 `watt-service`（仅 app crate 与文档）；`cargo test -p watt-service` 仍为 23 passed / 3 ignored，clippy 对 app 无新告警。

---

## 十三、M3 执行记录（2026-12-29，`feat/gpui` 分支）

### 13.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/lib.rs`（新增） | 库入口：`rust_i18n::i18n!("locales", fallback = "zh-Hans")`（宏生成的 `t!` 目标须在 crate 根）+ 模块导出，供 `main.rs` 与 `tests/` 共用 |
| `app/src/ui_state.rs`（新增） | `Settings/UiState.json`（`themeMode` / `locale` / `sidebarCollapsed`，serde camelCase + 默认值容错，临时文件 + rename 原子写入）；`init/current/update/load_from/save_to` |
| `app/src/i18n.rs` + `app/locales/*.json`（新增） | 5 语言（zh-Hans/zh-Hant/ja/en/fr）共 **294 键/语言**（292 业务键 + 2 个 `shell.*` 键）；`normalize/init/set_locale/current/t/label_of/index_of` |
| `scripts/convert-locales.mjs`（新增） | 一次性转换：`ui/src/locales/*.ts` → `app/locales/*.json`（去 TS 语法求值、`{name}`→`%{name}`、合并 `shell.*`、键集合一致性 + 残留占位符校验，失败退出码 1） |
| `app/src/theme.rs`（新增） | 三态 `ThemePref`（Light/Dark/Auto）+ 品牌 token 对齐 `base.css`（见 13.2）+ 原生标题栏 DWM 同步（`DWMWA_USE_IMMERSIVE_DARK_MODE=20`，回退 19） |
| `app/src/shell.rs`（新增，取代 M0 冒烟页 `views.rs`） | 应用外壳：Sidebar（6 项导航 + 图标 + 折叠 + 底部引擎状态徽标/启停按钮）+ 顶栏（`SidebarToggleButton`、页面标题、语言与主题 `Select`）+ 占位内容区；landing 规则（引擎未运行 → 网络加速页）；订阅引擎事件与系统外观变化 |
| `app/src/assets.rs`（新增） | `AppAssets` = 组件默认 `Assets` + `icon_assets![House, Rocket, Network, Settings, FileText, Info]`（默认集不含侧栏图标，整套 `AllAssets` 过重） |
| `app/src/widgets/{mod,confirm,toast}.rs`（新增） | `confirm`：`AlertDialog` 封装（不可点遮罩关闭、必须显式选择，对齐项目「破坏性操作二次确认」约定）；`toast`：`Notification` 四类薄封装 |
| `app/src/services.rs` | 启动时加载 `UiState` 并 `i18n::init`；新增 `try_services()`；`toggle_accelerate` 在未装配服务（无头测试）时静默忽略 |
| `app/tests/shell.rs`（新增） | `#[gpui_kit::test]` 无头集成测试：landing / 侧栏 6 项无障碍标签 / 点击切页 / 折叠与 `UiState` / 5 语言即时切换 / 主题三态与品牌色断言 |

### 13.2 主题 token 映射（对齐 `ui/src/assets/base.css`）

| token | 浅色 | 深色 | 写入字段 |
|-------|------|------|----------|
| `--bg` | `#f5f5f5` | `#000000` | `colors.background` |
| `--bg-card` | `#ffffff` | `#141414` | `colors.sidebar` / `colors.popover` |
| `--text` | `rgba(0,0,0,.88)` | `rgba(255,255,255,.85)` | `colors.foreground` / `sidebar_foreground` / `popover_foreground` |
| `--text-secondary` | `rgba(0,0,0,.45)` | `rgba(255,255,255,.45)` | `colors.muted_foreground` |
| `--border` | `#f0f0f0` | `#303030` | `colors.border` / `sidebar_border` |
| `--primary` | `#247bc7` | `#5a9cd5` | `colors.primary` / `ring`；选中态 `sidebar_accent` = primary 12% / 18% 透明，`sidebar_accent_foreground` = primary |
| `--success` / `--danger` / `--warning` | `#22c55e` / `#ef4444` / `#f59e0b` | 同左 | `colors.success` / `danger` / `warning` |

每次切换主题 `Theme::change` + `Theme::update` 重新套用（防止重载注册表主题时丢失品牌色）；`Auto` 由 `WindowAppearance::Dark/VibrantDark` 解析，`window.observe_window_appearance` 在系统外观变化时仅 `Auto` 模式重算。

### 13.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui --lib` | **10 passed**（i18n 5 语言与缺键回退、theme 解析与明暗矩阵、ui_state 缺文件/损坏/缺字段/往返） |
| `cargo test -p watt-toolkit-gpui --test shell` | **1 passed**：landing=Accelerator；zh-Hans 6 项侧栏文案可达；点击「设置」「关于」切页；折叠按钮切换并写 `UiState`；zh-Hant/ja/en/fr 切换后 `Home/首頁/ホーム/Accueil` 出现且「首页」消失；Dark/Light/Auto 切换后 `Theme::global().is_dark()`、`primary`（`#5a9cd5`/`#247bc7`）、`background`（`#000000`/`#f5f5f5`）断言通过 |
| 真机运行（隔离数据目录 + `UiState.json` 预置） | 浅色中文（`light`/`zh-Hans`）、暗色英文（`dark`/`en`）、暗色折叠（`sidebarCollapsed=true`）三种状态经 PrintWindow 截图核对：Sidebar 208px（折叠后图标栏）、6 项图标与选中态、顶栏标题/下拉、底部引擎徽标与「一键加速」按钮、无溢出/截断 |
| 原生标题栏 | 暗色主题下 `DwmGetWindowAttribute(hwnd, 20) == 1`（PrintWindow 截图里标题栏显示为白色是截取方式限制，实际 DWM 已生效） |
| 引擎链路回归 | `WATT_GPUI_SMOKE=start-quit`：System 模式启动后 `ProxyEnable=1/127.0.0.1:26501`，退出还原 `ProxyEnable=0/127.0.0.1:9000`、26501 关闭、退出码 0、日志无 ERROR |
| 静态检查 | `cargo clippy -p watt-toolkit-gpui --all-targets` 0 告警；`cargo check --workspace` 通过（仅仓库原有 unused dependency 提示）；`cargo test -p watt-service` 23 passed / 3 ignored |

### 13.4 遗留 / 说明

1. **`widgets/table.rs`、`widgets/form.rs` 暂缓**：M3 只落地 `confirm` 与 `toast`；表格分页/筛选与表单校验封装等 M4 首个真实页面（IpPool / Settings）落地时按实际需要沉淀，避免凭空设计 API。
2. **语言切换后主题下拉显示名**：`SelectState` 的选项更新需要窗口上下文（`set_items(..., window, cx)`），在 `SelectEvent` 回调中经 `refresh_theme_select` 标记 + `render` 内 `cx.defer_in` 刷新；语言下拉选项为语言自称，无需刷新。
3. **品牌区图标**：当前为 `primary` 圆角方块 + "W" 占位，M4 迁移 About/顶栏时换成真实 `app-icon` 资源。
4. **无头测试环境未注入资产源**：图标在测试中不加载（不影响标签/交互断言）；生产由 `AppAssets` 提供图标。
5. **Vue 侧 `ui/` 仍保留**：`app/locales/*.json` 是转换产物，M6 删除 `ui/` 后成为唯一事实来源（脚本可留作历史参考或一并删除）。

---

## 十四、M4 执行记录（一）：About / Home / Logs（2026-12-29，`feat/gpui` 分支）

> M4 按复杂度从低到高推进；本批先迁 3 个页面与公共视图基建，Accelerator / Settings / IpPool 与 Update 组件（Dialog/Progress/Banner）留待下一批。

### 14.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/views/mod.rs` | 页面公共件：`service_call`（tokio 运行时执行服务调用、无服务返回 `None`）、`card` / `card_title` / `hint` / `mono` / `descriptions`（对齐 antd Card/Descriptions）、`pager`（自绘分页：组件库 `Pagination` 内置文案仅英文）、`format_bytes` / `format_time_ms` / `format_datetime`、引擎状态文案 key 与状态圆点配色 |
| `app/src/views/about.rs` | 关于页：内嵌 app-icon + 名称 + 版本标签 + 简介 + 更新入口（「检查更新」M5 前置灰、「手动下载」打开 Release 页）+ 平台/数据目录描述表 + GPL-3.0 与原项目链接 |
| `app/src/views/home.rs` | 首页：引擎状态卡（状态圆点/文案/错误信息，运行中显示上下行流量并按 1s 轮询 `engine_get_stats`）+ 证书状态卡（有效/过期标签、主题/序列号/剩余天数，未加载时 Skeleton）+ 应用信息卡；订阅引擎事件实时刷新；离开运行态流量归零 |
| `app/src/views/logs.rs` | 日志页：访问日志 / 运行日志双 Tab（`TabBar`）；访问日志过滤（关键字 Enter/清空触发、方法、状态码段、处置分类，下拉 `cleanable` 清空）、运行日志过滤（关键字、最低级别）；自动刷新开关（2s 轮询当前激活 Tab）；刷新 / 清空；`DataTable` 表格（状态码/级别配色 Tag、等宽时间、路径与内容列 fill + 截断）；分页（20/50/100/200 每页 + 页数 + 上/下一页）；语言切换时刷新处置下拉项与输入框占位符 |
| `app/src/platform.rs`（新增） | 系统浏览器打开外链：`validate_external_url` 校验协议后 Windows `ShellExecuteW` / macOS `open` / Linux `xdg-open` |
| `app/src/assets.rs` | `AppAssets` 新增内嵌应用图标 `images/app-icon.png`（`src-tauri/icons/128x128.png`，72px 关于页/24px 侧栏共用）；图标集补充 `ChevronLeft` / `ChevronRight`（分页按钮） |
| `app/src/shell.rs` | 页面视图按需创建并缓存（切页不丢状态）；内容区不再显示占位标题与占位说明（顶栏已有页面标题）；侧栏品牌区换成真实应用图标；新增 `about_page()` / `home_page()` / `logs_page()` 访问器；调试构建 `WATT_GPUI_PAGE=about|home|logs|logs-runtime|pool|settings|accelerator` 可覆盖首屏页面（真机截图/排查用，release 不读取） |
| `app/src/theme.rs` | 新增 `card_bg(cx)`：`--bg-card` 色（浅色 `#ffffff` / 深色 `#141414`），供卡片容器统一取色 |
| `crates/watt-service/src/logs.rs` | 转出 `AccessLogEntry` / `AccessLogFilter` / `AccessLogPage` / `Disposition`，宿主无需直接依赖 `watt-core` |
| `app/locales/*.json` | 5 语言新增 `about.updateWip`、`logs.prevPage`、`logs.nextPage` |
| `app/tests/pages.rs`（新增） | 无头集成测试：关于页按钮、首页状态注入、日志页双 Tab / 运行日志数据 / 级别过滤 / 清空 / 英文文案切换 |

### 14.2 行为对齐与已知偏差

- **标题栏内页面标题由顶栏承担**：Vue 版内容区不重复渲染页面标题（M3 外壳的占位标题已移除）。
- **关于页**：版本标签显示 `v0.6.0`（不附带 ` · Tauri`）；「检查更新」置灰并提示 `about.updateWip`——自研 updater 属 M5；「手动下载」可打开 `RELEASE_PAGE_URL`。
- **首页**：`UpdateBanner` 随更新模块（M5）接入；证书/应用信息卡与 Vue 版一致，加载中显示 Skeleton。
- **日志页**：分页用自绘 `pager`（`< 1 / 2 >`）而非组件库 `Pagination`，避免中文界面出现内置英文 `Previous / Next`；运行日志 `message` 单行截断（表格行高固定，完整内容可选中复制/由 `cell_label` 提供）；清空日志沿用 Vue 版行为不弹二次确认。
- **卡片样式**：antd `a-card :bordered="false"` 为无边框 + 轻阴影；GPUI 版用 `--bg-card` 底色 + 1px `--border` 细边框（阴影在无 GPU 截图中不明显，改为边框更稳定）。

### 14.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **12 passed**（新增 `format_bytes` / `format_time_ms` 单测）；`tests/shell.rs` **1 passed**；`tests/pages.rs` **1 passed** |
| 真机运行（隔离数据目录 `%TEMP%\watt-gpui-m4-data`，`WATT_GPUI_PAGE` 指定首屏） | 截屏核对：关于页（浅色中文）、首页（浅色中文、暗色英文）、日志-运行日志（浅色中文，8 条启动日志 + 级别标签 + 分页 `1 / 1`）、日志-访问日志（暗色英文，空态 `No logs yet`）；960×640 无布局溢出，5 语言/明暗切换正常 |
| `cargo clippy -p watt-toolkit-gpui --all-targets` | 0 告警 |
| `cargo check --workspace` | 通过（仅仓库原有 unused dependency 提示） |
| 宿主机基线 | 截屏期间未启动引擎：无残留进程、`ProxyEnable=0`（截图后已清理临时数据目录与脚本） |

### 14.4 下一批（M4 剩余）

1. **SettingsPage**：通用/代理/二级代理/DNS（有序列表增删改 + 上下移 + 默认DoH测试）/证书（安装/卸载/生成/导出/诊断）/更新设置；表单控件封装（字段行 + 说明）可按实际需要沉淀到 `widgets/form.rs`。
2. **IpPoolPage**：概览/内置池/社区 hosts/域名池表格 + 编辑弹层 + 删除二次确认（`widgets::confirm`）+ 清空确认。
3. **Update 组件**（M5 前置或同步）：UpdateModal / Banner 待 updater 完成后接入。

---

## 十五、M4 执行记录（二）：AcceleratorPage（2026-12-29，`feat/gpui` 分支）

### 15.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/views/accelerator.rs`（新增） | 加速页完整实现：模式分段开关（Hosts / 系统代理 / PAC / 仅代理端口；运行中禁用、切换持久化）＋启停卡（状态圆点/文案/错误、启停按钮、探测摘要、上行/下行流量）＋加速项目卡（来源 Tag、搜索、全选/清空、刷新、分组树/子项勾选、连通性测试、延迟配色）＋说明卡；初始载入（设置→目录→状态）、引擎事件订阅、1s 流量轮询、15s 探测摘要窗口、覆盖 IP 自动健康检查（≤12 项 strict）、Toast 队列在渲染后 `defer_in` 弹出 |
| `app/src/shell.rs` | 注册 `AcceleratorPage`（landing 页按需创建并缓存）；新增 `accelerator_page()` 访问器与渲染分支 |
| `app/src/views/mod.rs` | 导出 `accelerator` 模块与 `AcceleratorPage` |
| `app/src/ui_state.rs` | `UiState` 新增 `accelActiveGroups: Option<Vec<String>>`（替代 Vue `localStorage['accel.active_groups']`）；补 `save/load` 断言 |
| `app/src/theme.rs` | **品牌主色修正**：`button_primary(_hover/_active)` 等语义 token 对齐 Vue `a-config-provider` 的 `colorPrimary`（#247bc7 / #5a9cd5）；实心按钮/标签前景统一白字（修复深色主题下 `Tag::success` 文字近黑、对比度极低） |
| `app/src/assets.rs` | 图标集新增 `ChevronDown`（分组折叠箭头） |
| `crates/watt-service/src/{accelerate,engine}.rs` | 转出 `AccelerateCatalog` / `AccelerateProject` / `AccelerateProjectGroup` 与 `ProbeSummary`，宿主无需直接依赖 `watt-cloud` / `watt-core` |
| `app/src/views/accelerator.rs::tests` | 6 项单测：分组 Id/三态、搜索过滤保留命中子树、已勾选置顶（GitHub 固定第一）、探测主机解析（协议/通配符/端口/路径/回退）、探测结果格式化与健康判定、延迟配色阈值 |
| `app/tests/pages.rs` | 新增 `accelerator_page_renders_and_interacts`：默认勾选回退、勾选联动（子项/父项整树）、全选/清空按钮点击、分组勾选、折叠持久化、检索自动展开与恢复、运行态注入（模式禁用、探测摘要进度/完成文案）、英文切换 |

### 15.2 行为对齐与已知偏差

- **模式分段**：用等宽 `Button` 组（选中 `.primary()` / 未选 `.ghost()`）实现 `a-segmented block`，未用 `TabBar::segmented`（其宽度随文案、非等分 block）。
- **分组折叠**：自绘头部（复选框 / 折叠区 / 连通性测试按钮为同级子元素）而非 `Accordion`——组件库 `Checkbox` 的点击不 `stop_propagation`，放进 Accordion 标题会连带折叠/展开；自绘后点击互不干扰。
- **勾选初始化**：与 Vue 一致——`enabled_accelerate_ids_initialized=true` 用持久化集合（含空集），首次运行回退云端 `defaultChecked`；每次勾选变更同步写 `ProxySettings.enabled_accelerate_ids` **并把初始化标记置 true**（避免后续保存设置把已初始化的标记写回 false，导致下次启动被默认值覆盖）。
- **展开态持久化**：`UiState.json` 的 `accelActiveGroups`；检索时自动展开所有分组（可手动折叠），退出检索恢复检索前状态；检索中的折叠不落盘；默认展开条件 `show || 组内有勾选`。
- **引擎启动**：`engine_start` 参数装配与 Vue `toggleEngine` 一致（HTTP 重定向端口 80、SOCKS5 可选、二级代理/DNS 原样、终端代理开关）；规则由 `accelerate_get_rules(勾选 Id)` 生成；启动失败落入 `Error` 状态并显示在状态行。
- **探测摘要 / 健康检查**：运行态进入后开启 15s 轮询窗口（1s/次），拿到摘要即停；带覆盖 IP 的项目（≤12，strict）自动探测一次；分组「连通性测试」仅探测已勾选项、结果同 host 去重、全失败弹错误提示、无可测项弹警告并展开分组。
- **提示**：`message.warning/error` 映射为 gpui-kit `Notification`，由页面状态队列在渲染后用 `defer_in` 弹出（异步回调无窗口上下文）；`a-alert` 映射为 `Alert::error`。
- **设置保存保护**：设置读取失败时不写盘（`settings_loaded=false` 拒绝 `save_settings`），对齐 Vue `settings.save()` 的防覆盖保护；macOS 读取到 Hosts 时就地降级为 PAC。
- 已知交互差异：`Checkbox` 带动项目名作为整体点击区（`label`），行其余空白区域不可点；Vue 整行 `<label>` 可点。项目行悬浮高亮已保留。

### 15.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **18 passed**（新增 6 项加速页单测）；`tests/pages.rs` **2 passed**（新增加速页集成用例）；`tests/shell.rs` **1 passed** |
| 真机运行（隔离数据目录 `%TEMP%\watt-gpui-m4b-data`，拷贝自真实数据，`WATT_GPUI_PAGE=accelerator`） | 真实云端目录加载成功：**78 项 / 已勾选 29 项**、GitHub 分组「14/14」置顶展示；截图核对：浅色中文、暗色英文（Cloud Tag 白字绿底对比正常）、滚动后 Steam 分组子项与后续分组；960×640 无溢出；主按钮/分段选中为品牌蓝 `#247bc7` |
| `cargo clippy -p watt-toolkit-gpui --all-targets` | 0 告警 |
| `cargo check --workspace` | 通过（仅仓库原有 unused dependency 提示） |
| `cargo test -p watt-service` | 23 passed / 3 ignored（未受影响） |
| 宿主机基线 | 截屏期间未启停引擎：无残留进程、`ProxyEnable=0`、hosts 无 `Steam++` 标记；临时数据/截图/脚本已清理 |

### 15.4 M4 剩余

1. **SettingsPage**：通用/代理/二级代理/DNS/证书/更新设置 6 组表单（含 DNS 有序列表与 DoH 探测、证书安装/卸载/生成/导出/诊断）；表单行封装可在该页沉淀到 `widgets/form.rs`。
2. **IpPoolPage**：概览/内置池/社区 hosts/域名池表格 + 编辑弹层 + 删除/清空二次确认（`widgets::confirm`）。
3. **Update 组件**（M5 前置或同步）：UpdateModal / Banner 待自研 updater 完成后接入。

---

## 十六、M4 执行记录（三）：SettingsPage（2026-12-29，`feat/gpui` 分支）

### 16.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/views/settings.rs`（新增，约 2290 行） | 设置页 6 张卡片：通用（主题三态分段 + 语言下拉）/ 代理设置 / 二级代理 / DNS（有序列表 + DoH 连通性测试）/ CA 证书（状态表 + 证书信息 + 安装/移除/导出/诊断/重新生成）/ 软件更新；含 `SettingsEvent`（主题/语言变更通知外壳）、`apply_controls` 异步回填、Toast 队列、证书确认弹窗与单测 |
| `app/src/views/mod.rs` | 注册 `settings` 模块并导出 `SettingsPage` / `SettingsEvent`；移除 `format_datetime` 的 `dead_code` 标注 |
| `app/src/shell.rs` | 接入 `SettingsPage` 与 `SettingsEvent`：顶栏「保存设置」仅在设置页显示（调用 `save_proxy`）、顶栏主题/语言与设置页双向同步（`sync_from_ui_state` + `defer_in` 刷新下拉）、按需创建并缓存页面 |
| `app/src/widgets/confirm.rs` | `AlertDialog` 描述为空时不渲染空白描述行（适配 popconfirm 仅标题的确认文案） |
| `app/src/theme.rs` | 移除 `button_danger/success/warning/info_foreground` 的白色覆盖（保留填充式 Tag 白色前景），修复危险按钮在浅/深主题下对比度过低 |
| `crates/watt-service/src/cert.rs` | 转出 `CertificateInfo` / `TrustDiagnostics`，宿主不直接依赖 `watt-cert` |
| `app/locales/*.json` | 5 语言新增 `settings.certExported`（证书导出路径提示） |
| `app/tests/pages.rs` | 新增 `settings_page_renders_and_interacts`（约 320 行）：顶栏保存入口、表单回填、主题/语言联动、开关点击、运行中锁定、DNS 顺序操作、证书状态切换、更新设置回填与清除跳过、页面切换 |

### 16.2 行为对齐与已知偏差

- **保存入口**：与 Vue `AppHeader.showSave` 一致，顶栏右上角「保存设置」仅设置页显示；代理设置为草稿，点击保存才写 `ProxySettings.json`（未加载成功时拒绝保存并提示失败）。主题/语言即时生效并写 `UiState.json`，设置页控件与顶栏下拉双向同步。更新设置由卡片内「保存更新设置」独立保存（单独文件，避免两处整对象覆盖）。
- **证书导出**：Vue 通过浏览器 Blob 下载；GPUI 写入 `Downloads/watt-toolkit-ca.pem`（`dirs::download_dir()` 回退 home），成功后 Toast 显示完整路径（新增 5 语言文字）。
- **证书操作**：安装后按状态校验给成功/「安装命令执行但校验未通过」警告；移除/重新生成复用 `widgets::confirm` 二次确认（不可点遮罩关闭）；提权取消失败映射为 `settings.elevateCancelled`；诊断结果用可关闭 `Alert` 展示建议列表；重新生成的旧信任清理告警逐条 Toast。
- **运行中锁定**：代理模式、正向端口、HTTP→HTTPS、SOCKS5 开关/端口、终端代理禁用并展示警示文案（与 Vue 一致）；二级代理与 DNS 不锁定。
- **DNS 列表**：`resolver_servers` 为空时仅按旧字段（`use_doh`/`custom_doh_address`/`master_dns`）合成展示，首次编辑才写回 `resolver_servers`；增删/上移下移/填充默认均同步回内存设置；DoH 仅对 `https://` 端点显示「测试」，严格单端点探测，结果 Toast（成功含 `host / ips / ms`，失败含错误原因）。
- **更新卡片**：M4 尚未接入自研 updater（M5），「检查更新」点击提示 `about.updateWip`（与关于页占位一致），「查看详情」仅在存在新版本时显示（M4 无更新状态故不渲染）；「手动下载」沿用关于页 `RELEASE_PAGE_URL`；保存更新设置显示后端校验错误原文（如非 HTTPS 更新源）。
- **证书状态表**：英文 `Days Remaining` 标签需 132px 才不换行，状态描述表 `label_width(132)`，证书信息表沿用 104px。
- **主题修正**：此前 M4（二）把 `button_danger/success/warning/info_foreground` 统一设为白色，但组件库这些按钮是「浅色底 + 同色文字」，导致危险按钮白字浅粉底几乎不可读；现仅保留 `button_primary_foreground` 白字与填充式 Tag 白色前景，危险按钮恢复红字，深/浅主题均清晰。
- **外部样式**：antd 960px 宽度下 `md` 断点生效（`:md="12" :lg="8"` 实为 50% 列宽），表单行按 2 列 310px / 3 列 200px 折行；控件尺寸沿用组件库默认（工具栏类小按钮除外）。

### 16.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **28 passed**（新增设置页 10 项单测：DNS 合成/端口与间隔夹紧/指纹分组/取消判定/模式映射/预设/导出落盘）；`tests/pages.rs` **3 passed**（新增设置页集成用例）；`tests/shell.rs` **1 passed** |
| 真机运行截屏（gpui-kit driver `render_to_image`：临时启用 `driver` 特性构建后已还原 `Cargo.toml`/`Cargo.lock`） | 隔离数据目录加载真实配置：浅色中文（顶部 / DNS 列表 / CA 证书 / 软件更新）与暗色英文（顶部 / 证书 / 更新）共 7 张截图；960×640 无横向溢出；证书状态表与 SHA-256 换行正常；主按钮与选中态品牌蓝；危险按钮红字可读 |
| 真实服务初始化 | 截屏时加载真实 `ProxySettings.json` / `UiState.json` / CA 证书（本机已安装信任，显示「已安装并信任 · 3545 天」）；未启停引擎，退出后无残留进程、`ProxyEnable=0`、hosts 无 `Steam++` 标记 |
| `cargo clippy -p watt-toolkit-gpui --all-targets` | **0 告警** |
| `cargo check --workspace` | 通过（仅仓库原有 unused dependency 提示） |
| `cargo test -p watt-service` | 23 passed / 3 ignored（未受影响） |

### 16.4 验证方法备注（后续里程碑复用）

- gpui-kit 提供 `driver` 特性（见 `gpui-kit/src/driver.rs`）：debug 构建 + `GPUI_KIT_DRIVER=stdin`，通过 stdin 逐行发送 `wait 2200` / `scroll x y 0 -520 pixel` / `screenshot <png>` / `quit`，截图走 GPUI `render_to_image`（Windows D3D11），不依赖前台窗口/桌面截屏；验证后已把临时加入的 `driver` 特性还原，未进入仓库依赖。
- 桌面 `PrintWindow`/`CopyFromScreen` 在当前锁屏/远程会话下会得到黑屏或纯色，截图验证优先使用 driver。

### 16.5 M4 剩余

1. **IpPoolPage**：概览/内置池/社区 hosts/域名池表格 + 编辑弹层 + 删除/清空二次确认（`widgets::confirm`）。
2. **Update 组件**（随 M5）：UpdateModal / Banner / 首页顶栏更新红点接入自研 updater。

---

## 十七、M4 执行记录（四）：IpPoolPage（2026-12-29，`feat/gpui` 分支）

### 17.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/views/ip_pool.rs`（新增，约 2470 行） | IP 池管理页完整实现：域名池卡片（汇总/最近刷新摘要/新增域名/清空全部/错误条/可展开表格逐 IP 探测状态与移除、不可用 IP 一键清理/编辑与「更多」菜单）＋加速域名 IP 总览（搜索/5 项来源筛选/15 条每页分页/来源标签/展开各来源 IP）＋内置备用池只读表（7 组可展开）＋社区 GitHub Hosts 源卡片（启用开关/URL/间隔表单、保存、立即拉取、上次更新、失败告警）＋编辑域名 Dialog（域名禁用态/IP 多行 Textarea/空域名校验/保存中防重入）＋删除域名/移除 IP/清空全部二次确认＋Toast 队列与 7 项单测 |
| `app/src/shell.rs` | 注册并缓存 `IpPoolPage`；新增 `pool_page()` 访问器；顶栏「刷新 IP 池」仅在 IP 池页显示（loading 读 `is_refreshing`，点击调 `refresh_all`） |
| `app/src/views/mod.rs` | 注册 `ip_pool` 模块并导出 `IpPoolPage` |
| `app/tests/pages.rs` | 测试辅助改为 `find_all_by_label` 取首项（允许页面内多个同名按钮如顶栏+空态的「新增域名」）；新增 `scroll_window` 滚轮辅助；新增进程内 `PAGE_TEST_LOCK` 串行化共享 `rust_i18n`/`ui_state` 全局态的页面用例（修复并行用例下语言切换导致坐标漂移的偶发失败）；新增 `ip_pool_page_renders_and_interacts`（内置池展开、社区开关/回填、域名池空态/注入/探测状态/展开/清理按钮、编辑弹层校验与取消、总览搜索/筛选/分页/展开、切页隐藏顶栏按钮） |

### 17.2 行为对齐与已知偏差

- **顶栏刷新入口**：对齐 Vue `AppHeader.showPoolRefresh`——顶栏主按钮「刷新 IP 池」仅在 IP 池页显示；`refresh_all` 成功/空结果/失败分别 Toast（成功含 hosts/ok/candidates，空结果 info，失败 error 并写页面错误条），随后重载列表与总览；页面列表操作完成后统一重载总览（对齐 Vue `watch(pool.domains)`）。
- **行操作与二次确认**：域名行提供「编辑」与「更多」下拉菜单（探测 / 从 DNS 刷新 / 删除），删除域名、移除单 IP、清空全部均走 `widgets::confirm` 二次确认（不可点遮罩关闭）；探测后展开行显示各 IP 状态（`未探测` muted / `不可用` danger / `N ms` success）并在存在不可用 IP 时显示「移除 N 个不可用 IP」。
- **自绘表格**：沿用 GPUI 列表自绘行（与加速项目树/日志表风格一致），横向定宽列 + 域名/模式单行截断；总览分页复用 `pager`（避免组件库英文内置文案），筛选无结果保留表头与分页。
- **按钮样式**：操作类链接按钮（编辑 / 更多 / 移除 IP）使用 `.text().text_color(primary|danger)` 而非 `.link()`（组件库 `.link()` 恒带下划线且默认深色，与 antd link 按钮差异较大）；行操作按钮间距 `gap_2`，截图验证后已去掉「更多」的额外下拉图标（避免「编辑⌄更多」拥挤）。
- **编辑弹层**：`window.open_dialog` + 持久化 `InputState`/`TextareaState`（避免对话框重建丢编辑态）；编辑已有域名时域名输入禁用；保存失败就地 Toast 并保留弹层（对齐 Vue 弹层内 `message.error`）；保存成功异步关窗（`defer_in` 调 `close_dialog`）。
- **社区源**：表单仅草稿态，点「保存」才写回；间隔输入上限 720（非法/空按 0）；`lastFetchMs`/`lastError` 由后端维护；拉取成功后重载社区设置、域名池与总览，失败 Toast 并重载设置以展示后端写入的 `lastError`。
- **总览列宽修正（截图发现）**：来源列宽度由 260 调至 300、IP 数列 64，使 4 个来源标签（覆盖 IP/动态池/内置备用池/DNS 解析）单行展示（260 时第 4 个标签换行导致行高翻倍）；主表格操作列 150、IP 数 70、最近刷新 146。
- **无服务降级**：内置备用池为编译期常量直接加载；其余列表/社区在无 `AppServices` 时为空、写操作提示 `服务未初始化`，无头测试不触发网络/磁盘。

### 17.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **35 passed**（新增 IP 池 7 项单测：关键词过滤、来源筛选、IP 计数、来源映射、间隔解析夹紧、时间格式、筛选顺序）；`tests/pages.rs` **4 passed**（新增 `ip_pool_page_renders_and_interacts`）；`tests/shell.rs` **1 passed** |
| 真机截屏（临时启用 gpui-kit `driver` 构建，截图后已还原 `app/Cargo.toml`/`Cargo.lock`） | 隔离数据目录复制真实数据（77 个域名 / 277 个 IP、64 域名总览）：浅色中文覆盖顶部/行展开+编辑弹层/「更多」菜单/总览/内置池/社区源；暗色英文覆盖顶部/总览/社区源；960×640 无横向溢出，暗色标签与主按钮对比度正常；截图发现并修复来源列换行与操作按钮拥挤/下划线问题 |
| `cargo clippy -p watt-toolkit-gpui --all-targets` | **0 告警** |
| `cargo check --workspace` | 通过（仅仓库原有 unused dependency 提示） |
| `cargo test -p watt-service` | 未修改服务层（沿用 23 passed / 3 ignored） |
| 宿主机基线 | 未启停引擎：无残留进程、`ProxyEnable=0`、hosts 无 `Steam++` 标记；临时数据/截图/脚本已清理 |

### 17.4 后续（M5）

1. **更新与分发**：自研 minisign updater、`update_check/update_install/open_external` 迁入 GPUI、UpdateModal / Banner、三端安装器、Tauri 0.6.0 → GPUI 静默升级演练。
2. **稳定与切换**：全量回归、性能实测、删除 `ui/`（M6）。

---

## 十八、M5 执行记录（一）：自研 minisign updater（2026-12-29，`feat/gpui` 分支）

### 18.1 产出

| 文件 | 职责 |
|------|------|
| `crates/watt-service/src/update/{mod,manifest,verify,install}.rs`（原 `update.rs` 拆为模块目录） | 自研 updater 完整实现：候选源回退、`latest.json` 解析、semver 比较、流式下载（100ms 进度广播）、minisign 验签、Windows/macOS 平台安装；保留原更新设置读写、源校验、外链校验、Gatekeeper 脚本。新增 `UpdateAction`、`OFFICIAL_UPDATE_ENDPOINT`、`UPDATE_PUBKEY`、`verify_package_signature` |
| `crates/watt-service/src/update/manifest.rs` | 兼容 Tauri 清单两种形态：静态 `platforms` 按 `{os}-{arch}-{bundle}` → `{os}-{arch}` 取平台（Windows 优先 `-nsis`、macOS 优先 `-app`），动态顶层 `url`+`signature`；版本号支持 `v` 前缀；6 项单测 |
| `crates/watt-service/src/update/verify.rs` | 与 `tauri-plugin-updater` 相同的外层 base64 解码 + `minisign-verify`（`allow_legacy=true`）；trusted comment 中出现 `version:` 时必须等于清单版本（防新版本号配旧包），缺省行为与插件默认一致（可兼容）；9 项单测覆盖 Tauri 真实 version 签名向量、预哈希/旧式 `Ed` 签名、篡改/错版本/错公钥/缺 version/非法 base64 |
| `crates/watt-service/src/update/install.rs` | Windows：按文件头识别 NSIS `.exe` / MSI，临时落盘后 `ShellExecuteW("open")` 启动（带 `requireAdministrator` 清单可正常触发 UAC）；NSIS 参数与 Tauri `installMode=quiet` 契约一致：`/S /UPDATE /R /ARGS <转义后的当前参数>`，MSI：`/i "<path>" /quiet /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS="..."`；macOS：`/usr/bin/tar` 解压 `.app.tar.gz` 替换当前 `.app`（`/Applications` 无写权限时经 `osascript` 管理员授权原子替换并失败回滚）；其他平台返回不支持（D2）；3 项 Windows 单测覆盖格式识别/参数转义 |
| `src-tauri/src/commands/update.rs` | 319 → 70 行：`update_check` / `update_install` 委托 `AppServices`，把 `UpdateAction` 映射为宿主动作（Windows `std::process::exit(0)` 交给安装器；macOS `app.restart()`）；其余命令保留 |
| `src-tauri/Cargo.toml` / `src-tauri/src/lib.rs` | 移除 `tauri-plugin-updater` 依赖与插件注册（`Cargo.lock` 移出 10 个 crate：tauri-plugin-updater / zip / tar / osakit / xattr / nix 等）；`gen/schemas` 由 tauri-build 重新生成（updater 权限项移除） |

> `src-tauri/tauri.conf.json` 暂未改：`plugins.updater` 的 pubkey/endpoints 仍留给现有 Tauri 发布流水线使用；运行时真源已切到 `watt_service::update::{UPDATE_PUBKEY, OFFICIAL_UPDATE_ENDPOINT}`（M5 打包步骤迁移发布脚本后一并清理）。

### 18.2 行为对齐与安全设计

- **候选源与回退**：自定义源（6s）→ 自定义源+引擎代理（8s）→ 官方源（8s）→ 官方源+引擎代理（8s）；仅引擎运行且非 Hosts 模式时追加代理候选；自定义源非法时告警并忽略。204 或清单版本不高于当前 → 立即返回「无更新」不再请求后续源；请求失败/非 2xx/清单解析失败/目标平台缺失 → 记录并回退下一源（与原 Tauri 壳逐条一致）。
- **DTO 兼容**：官方源命中时 `endpoint = null`（前端显示「官方 GitHub」），自定义源回传 URL；`version` 为 semver 规范化结果；`pub_date` 透传 ISO 文本。
- **传输安全**：清单源与安装包下载地址均强制 HTTPS（仅 `localhost`/`127.0.0.1`/`::1` 允许 http 用于本机测试与镜像）；下载跟随重定向后再次校验最终 URL 协议；体积上限 512MB。
- **验签强制**：下载完成后先 `verify_package_signature` 通过才停引擎/安装；签名或版本不匹配直接报错并保留当前引擎运行态。`REQUIRE_SIGNED_VERSION` 先取 `false` 兼容历史缺 `version:` 签名（当前线上 0.6.0 清单已带 `version:0.6.0`，一旦携带即严格比对）。
- **停引擎时机**：下载与验签完成、启动安装器之前 `shutdown_engine()`，确保安装器接管退出前 hosts / 系统代理 / 终端代理全部还原（黑洞铁律）；进度经 `EventBus` 推送 `downloading`（100ms 节流）→ `installing`。
- **安装契约**：Windows NSIS 参数与 Tauri 安装器模板约定保持一致（`/S` 静默、`/UPDATE`、`/R` 重启、`/ARGS` 透传启动参数），后续 GPUI 安装器脚本需支持同一组开关；macOS 未签名包替换后仍配合既有 Gatekeeper 脚本。

### 18.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-service --lib` | **49 passed / 3 ignored**（原 23 + 新增 update 模块 26 项：验签 9、清单 6、安装 3、候选/模板/本地 HTTP 检查下载等 8）；本机回环用例覆盖 204/旧版本/无效清单回退/合法旧清单终止/版本漂移拒绝/下载进度事件/篡改载荷拒绝/非 HTTPS 拒绝 |
| 真实线上产物验签（临时用例，已删除） | 从 GitHub 拉取线上 `latest.json` 与 0.6.0 Windows x64 NSIS 安装包（7,836,214 字节），用 `UPDATE_PUBKEY` + 清单签名调用 `verify_package_signature(..., "0.6.0", true)` **通过**；改 `0.6.1` 因版本不一致拒绝；翻转载荷 1 字节验签拒绝；临时目录/用例已清理 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（仅仓库原有 manifest unused dependency 提示） |
| `cargo test --workspace --lib` | 全部通过（watt-service 49、watt-core 137、watt-toolkit-gpui 35、watt-toolkit-app 0 等） |
| `cargo check -p watt-toolkit-app` / `-p watt-toolkit-gpui` | 通过（Tauri 壳不再依赖 tauri-plugin-updater） |
| 宿主机基线 | 未启动引擎/安装器；无残留进程、`ProxyEnable=0`、hosts 无 `Steam++`；临时文件已清理 |

### 18.4 M5 后续（待做）

1. **GPUI 更新 UI**（已完成，见 §19）：启用关于页/设置页「检查更新」，实现 UpdateModal（版本对比/更新说明/进度/失败重试/稍后/跳过此版本/手动下载/Gatekeeper 提示）与首页 UpdateBanner/顶栏红点；接入自动检查间隔（`lastCheckAt` 落盘口径对齐 Vue）与 `UpdateProgress` 事件订阅。
2. **打包与发布产物**：GPUI 二进制 Windows NSIS 安装器（支持 `/S /UPDATE /R /ARGS` 重启语义）、macOS `.app` + `.tar.gz` 更新包；发布脚本生成 `latest.json` 并调用 minisign 签名（建议确认全量签名携带 `version:`，届时可将 `REQUIRE_SIGNED_VERSION` 收紧为 true）；清理 `tauri.conf.json` 中旧 updater 配置。
3. **升级链路实测**：Tauri 0.6.0 安装版 → GPUI 版真实静默升级，验证证书/设置/IP 池缓存/勾选加速项保留；完成后进入 M6。

---

## 十九、M5 执行记录（二）：GPUI 更新 UI（2026-12-29，`feat/gpui` 分支）

### 19.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/update.rs`（新增，约 650 行） | 全局 `UpdateStore` 状态机（对齐 Vue `stores/update.ts`）：`idle/checking/upToDate/available/downloading/installing/error`；更新设置加载与 `adopt_settings` 回灌；启动后 5s 延迟自动检查（按 `autoCheck` 与间隔判断，`lastCheckAt` 落盘 `Settings/UiState.json` 的 `updateLastCheckMs`）；手动 `check`（内联提示）与 `checkAndOpen`（可用时直接开弹窗，否则检查后弹窗/弹 toast）；`install` 调用 `watt-service::update_install`（Windows `ExitForInstaller` 直接退出进程，macOS `Relaunch` 拉起新进程后 `quit`）；进度事件订阅（500ms 采样速度/剩余时间）；`skipCurrent`/`dismiss`/`closeModal`/`openModal`、Gatekeeper 脚本获取与复制标记、待弹 toast 队列；测试钩子与调试演示态 `WATT_GPUI_UPDATE_DEMO`（仅 debug 构建，release 不编译） |
| `app/src/views/update_modal.rs`（新增，约 560 行） | 全局更新弹窗（960×640 下 620px 宽、最大高 600px、全屏遮罩）：版本对比行（当前版本 → 新版本 Tag + 发布时间）、更新源（官方源显示「官方 GitHub」）、macOS Gatekeeper 提示与脚本复制、更新说明可滚动框、下载进度条（主色，安装阶段成功色）+ 已下载/总量/速度/剩余时间 + 停引擎提示、错误块（失败标题/详情/检查更新/手动下载链接）、底部操作（稍后/跳过此版本/手动下载(macOS)/立即更新或自动更新/重试；忙碌态仅显示 loading 按钮且隐藏关闭与遮罩关闭）；2 项纯函数单测 |
| `app/src/shell.rs` | 创建并持有 `UpdateStore` / `UpdateModal`；顶栏新增云下载图标按钮（`Badge::dot` 红点 = `shouldNotify`，`loading = isChecking`，点击 `checkAndOpen`）；根节点按 `modalOpen` 挂载弹窗遮罩层；统一冲刷更新模块的待弹 toast；创建关于/首页/设置页时注入 store；语言切换时通知 store 触发各更新 UI 重绘；新增 `update_store()` / `update_modal()` 访问器 |
| `app/src/views/about.rs` | 「检查更新」启用（loading=isChecking，点击 `store.check(true)`）；按状态显示内联提示（检查中/已是最新/发现新版本/错误）；有可用更新时显示主按钮「查看详情」并隐藏「手动下载」，否则显示「手动下载」；移除 `about.updateWip` 占位 |
| `app/src/views/home.rs` | 接入 `UpdateBanner`：`shouldNotify` 时顶部显示圆点 + 发现新版本文案 + 「查看详情」（开弹窗）+「稍后」（dismiss）；订阅 store 变化 |
| `app/src/views/settings.rs` | 更新设置以 store 为单一数据源：移除自身初始加载，改为 `observe(store)` 外部变更（初始加载/弹窗跳过版本）回灌草稿与输入框；保存成功/清除跳过同步 `adopt_settings`；「检查更新」改为 `checkAndOpen` 并显示 loading；有更新时增加「查看详情」链接；错误态显示 `Alert::error`（标题「更新失败」+ 后端错误详情），非错误态显示当前版本 |
| `app/src/ui_state.rs` | `UiState` 新增 `updateLastCheckMs`（serde 默认 0，替代 Vue `localStorage` 的 `update.lastCheckAt`）；单测更新 |
| `app/src/assets.rs` | `AppIcons` 补充 `CloudDownload` / `X`（图标资源未内嵌时顶栏更新入口与弹窗关闭按钮会空白，截图验证发现后修复） |
| `app/locales/*.json` | 5 语言新增 `update.close`（关闭/關閉/閉じる/Close/Fermer）；移除 5 语言 `about.updateWip` |
| `app/tests/pages.rs` | 新增 `update_ui_banner_modal_about_and_settings_flow`（12 步）：顶栏入口、注入可用更新、首页横幅、关于页按钮切换、弹窗打开、下载中忙碌态、失败态重试/链接、跳过此版本写入设置、清跳过后 X/稍后 关闭行为、关于页已是最新态、设置页「查看详情」滚动后点击、顶栏入口点击（无服务环境落入错误态） |

### 19.2 行为对齐与已知偏差

- **入口行为对齐 Vue**：顶栏图标（红点提示）与设置页「检查更新」走 `checkAndOpen`（已有更新直接开弹窗；无更新/失败弹 toast 由 Shell 统一显示）；关于页「检查更新」走 `check(true)` 仅在页内显示状态提示（不弹 toast）；首页横幅与弹窗「稍后」设置会话级 `dismissed`（下次启动重新检查），「跳过此版本」持久化 `UpdateSettings.skippedVersion` 并关闭弹窗、清除提示。
- **状态与进度**：下载阶段按钮 loading 且无关闭 X/遮罩不可关闭/无稍后/跳过/安装按钮；进度百分比：安装 100、总量未知 99（对齐 Vue），已下载/总量/速度/剩余时间按 500ms 采样；下载完成后服务层停引擎再安装，`installing` 阶段进度条成功色。
- **安装收尾**：Windows `UpdateAction::ExitForInstaller` → 宿主直接 `std::process::exit(0)`（服务层已停引擎并还原 hosts/代理）；macOS `Relaunch` → 拉起新进程后 `quit`（旧进程退出走完整清理链路）。
- **偏差**：
  1. 弹窗为自绘全屏遮罩 + 620px 面板（而非 gpui-kit `Dialog`），因为 busy 态需动态隐藏关闭按钮/禁止遮罩关闭且底部按钮随状态切换；非忙碌态 Esc 关闭已在 §20 补齐。
  2. `lastCheckAt` 持久化到 `UiState.json`（`updateLastCheckMs`）而非浏览器 localStorage，保证 GPUI 与 Tauri 版 WebView 口径一致（升级后首次启动会重新检查一次）。
  3. 设置页「更新源」等草稿仍以本页内存为编辑态，仅在 store 外部变更（初始加载/跳过/清除）时回灌，避免打断用户输入。

### 19.3 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **38 passed**（新增 `update_modal` 进度/时间格式 2 项与 `update` 基础 1 项）；`tests/pages.rs` **5 passed**（新增更新 UI 全流程用例）；`tests/shell.rs` **1 passed** |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（仅仓库原有 manifest unused dependency 提示） |
| `cargo test --workspace --lib` | 全部通过（watt-service 49、watt-core 137、watt-toolkit-gpui 38 等） |
| 真机截屏（gpui-kit driver，临时启用后已还原 `app/Cargo.toml`/`Cargo.lock`） | 隔离数据目录（浅色 zh-Hans / 暗色 en）：首页更新横幅 + 顶栏红点、更新弹窗（浅色/暗色）、下载进度（进度条主色修正）、错误重试态、关于页可用更新态、设置页顶部与底部更新卡片共 9 张；960×640 无横向溢出/截断；发现并修复顶栏图标与弹窗关闭图标缺失（AppIcons 补图标）及进度条默认深色填充（改为主色/成功色） |
| 宿主机基线 | 未启停引擎/安装器；无残留进程、`ProxyEnable=0`、hosts 无 `Steam++`；临时数据/截图/脚本已清理 |

### 19.4 M5 后续（待做）

1. **打包与发布产物**：GPUI 二进制 Windows NSIS 安装器（支持 `/S /UPDATE /R /ARGS` 重启语义）、macOS `.app` + `.tar.gz` 更新包；发布脚本生成 `latest.json` 并调用 minisign 签名（建议确认全量签名携带 `version:`，届时可将 `REQUIRE_SIGNED_VERSION` 收紧为 true）；清理 `tauri.conf.json` 中旧 updater 配置。
2. **升级链路实测**：Tauri 0.6.0 安装版 → GPUI 版真实静默升级，验证证书/设置/IP 池缓存/勾选加速项保留；完成后进入 M6。
3. 可选项（人工验收）：macOS Gatekeeper 提示区与脚本复制、真实下载/安装重启链路需在 mac 真机与真实发布产物上验证；中文 IME 组字、托盘点击仍属既有待人工确认项。

---

## 二十、功能补全：关闭到托盘与更新弹窗 Esc（2026-12-30，`feat/gpui` 分支）

> 打包/发布前先补齐两处功能缺口：M3 外壳重写时遗漏的「关闭隐藏到托盘」（Tauri 版 `CloseRequested` 行为）与更新弹窗的 Esc 关闭偏差（§19.2）。

### 20.1 产出

| 文件 | 职责 |
|------|------|
| `app/src/shell.rs` | `Shell::new` 恢复 `window.on_window_should_close(cx, ...)` → `single_instance::intercept_close_request()`：关闭按钮隐藏到托盘，引擎继续后台运行；真正退出只走托盘「退出」（`cx.quit` → main 退出清理） |
| `app/src/single_instance.rs` | Windows 新增 `intercept_close_request()`：仅对 `record_main_window` 记录的 HWND 执行 `SW_HIDE`（`hide_main_window` 同样不再按标题 `FindWindowW` 兜底，避免无头测试/其它实例误隐藏同名窗口）；无原生句柄（无头测试）只拦截不调平台 API。非 Windows 返回 `false`（隐藏/单实例仍占位，按 GPUI 默认关闭） |
| `app/src/views/update_modal.rs` | 新增 `DismissUpdateModal` action、`MODAL_CONTEXT` key context 与 `FocusHandle`：弹窗打开首帧 `defer_in` 聚焦遮罩层，`Esc` 经 key binding 命中 action；仅非忙碌态关闭（下载/安装中与遮罩点击、X 一致不可关闭）；关闭后经 store 观察重置聚焦标记，下次打开重新聚焦 |
| `app/tests/shell.rs` | 新增 `closing_main_window_is_intercepted_to_hide_in_tray`：`simulate_close()` 返回 `false`、拦截后外壳仍可绘制 |
| `app/tests/pages.rs` | 更新 UI 用例新增步骤 8b：非忙碌态 `simulate_keystrokes("escape")` 关闭弹窗；下载中 Esc 不关闭，恢复后继续后续步骤 |

### 20.2 验证

| 检查 | 结果 |
|------|------|
| `cargo test -p watt-toolkit-gpui` | lib **38 passed**；`tests/pages.rs` **5 passed**（含新增 Esc 步骤）；`tests/shell.rs` **2 passed**（新增关闭拦截用例） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（仅仓库原有 manifest unused dependency 提示） |
| `cargo test --workspace --lib` | 全部通过（watt-service 49、watt-core 137、watt-toolkit-gpui 38 等） |
| 真机验证（隔离数据目录 `%TEMP%\watt-gpui-close-test`，`WATT_GPUI_PAGE=about`，Python ctypes 发 `WM_CLOSE`） | 启动后窗口可见 → `WM_CLOSE` 后进程存活且 `IsWindowVisible=false` → 二次启动 9ms 退出（code 0）且主窗口恢复可见 → 再次 `WM_CLOSE` 后强杀清理；全程未启引擎，`ProxyEnable=0`、hosts 无 `Steam++`、无残留进程，临时目录已清理 |
| 宿主机基线 | 无残留进程、`ProxyEnable=0`（基线 `127.0.0.1:9000` 不变）、hosts 无 `Steam++` |

### 20.3 后续（M5 剩余，待做）

1. **打包与发布产物**：GPUI 二进制 Windows NSIS 安装器（支持 `/S /UPDATE /R /ARGS` 重启语义）、macOS `.app` + `.tar.gz` 更新包；发布脚本生成 `latest.json` 并调用 minisign 签名；清理 `tauri.conf.json` 中旧 updater 配置。
2. **升级链路实测**：Tauri 0.6.0 安装版 → GPUI 版真实静默升级，验证证书/设置/IP 池缓存/勾选加速项保留；完成后进入 M6。
3. 可选项（人工验收）：macOS Gatekeeper 提示区与脚本复制、真实下载/安装重启链路需在 mac 真机与真实发布产物上验证；中文 IME 组字、托盘点击仍属既有待人工确认项；macOS 单实例/关闭隐藏仍为占位（D2：Windows 全量验收）。

---

## 二十一、M5 执行记录（三）：打包发布与 Tauri 0.6.0 → GPUI 升级（2026-12-30，`feat/gpui` 分支）

> 完成 M5 最后两项：GPUI 原生打包/发布流水线（Windows NSIS + macOS `.app.tar.gz` + `latest.json` minisign 签名）与 Windows 真机 Tauri 0.6.0 → GPUI 静默升级演练。版本由 `0.6.0` 升至 `1.0.0-gpui.1`（语义化大于存量 0.6.0，触发 Tauri 0.6.0 检查更新）。

### 21.1 产出

| 文件 | 职责 |
|------|------|
| `app/build.rs`、`app/Cargo.toml` | 新增 `embed-resource = "3"` 构建依赖，嵌入 `src-tauri/icons/icon.ico` 与 `VERSIONINFO`（ProductName/FileVersion/OriginalFilename=`Watt Toolkit.exe`）。**不嵌入 manifest**：gpui 0.3 默认 `windows-manifest` feature 已嵌入 RT_MANIFEST(ID 1, asInvoker)，重复会触发 MSVC `CVT1100` |
| `scripts/packaging/app.manifest`、`scripts/packaging/patch-manifest.py` | 打包阶段用 Win32 `UpdateResourceW` 替换 RT_MANIFEST：合并 gpui 的 DPI awareness / SegmentHeap / Common-Controls 与 `requireAdministrator`（Hosts 模式写系统 hosts 必需）。注意 `.nsi` 需 UTF-8 BOM 才能被 `makensis` 以 Unicode 读取 |
| `scripts/packaging/windows-gpui.nsi` | GPUI Windows NSIS 安装器，**逐项对齐 Tauri 0.6.0 实际安装契约**：`$LOCALAPPDATA\Watt Toolkit`、`watt-toolkit-app.exe`、`uninstall.exe`、`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Watt Toolkit`（Publisher=`steampp`、MainBinaryName、InstallLocation 带引号、DisplayIcon 等）；支持 `/S /UPDATE /R /ARGS` 静默更新，先 `Rename` 正在运行的旧 exe 再落新 exe 并删除 `.old`；`/R` 用 `ExecShell` 重启以触发清单提权；保留 `%APPDATA%\net.steampp.watttoolkit` |
| `scripts/packaging/macos-gpui.sh` | 组装 `Watt Toolkit.app`（Info.plist `net.steampp.watttoolkit`、icns、PkgInfo），可选 `codesign --options runtime`，输出顶层为 `.app` 的 `Watt.Toolkit_<ver>_<arch>_app.tar.gz`，与 `macos_impl::find_app_bundle` 及 Tauri 0.6.0 updater 契约一致 |
| `scripts/packaging/release-manifest.mjs` | 读取 `TAURI_SIGNING_PRIVATE_KEY`（与 `UPDATE_PUBKEY` 同一密钥对），逐产物调用 `minisign -Sm` 生成 `trusted comment: timestamp:...\tfile:...\tversion:...`，输出 `latest.json`；每个平台同时写 `{target}` 与 `{target}-{bundle}` 双键，兼容 Tauri 0.6.0 与 GPUI 优先匹配 |
| `.github/workflows/release.yml` | 重写为 GPUI 发布流水线：版本一致性门禁 → Windows x86_64/arm64（cargo build → patch-manifest → makensis → gh release upload）→ macOS x86_64/arm64（cargo build → macos-gpui.sh → upload）→ `publish-manifest`（apt minisign → 下载四产物 → 签名生成 `latest.json` → upload）。D2：不做 Linux；回退仍可下载历史 v0.6.0 Tauri 包 |
| `Cargo.toml`、`ui/package.json`、`src-tauri/tauri.conf.json` | 版本统一 `1.0.0-gpui.1`；移除 `plugins.updater` 与 `createUpdaterArtifacts`（旧 Tauri 壳已不依赖 `tauri-plugin-updater`，发布签名改由 GPUI 流水线统一产出） |

### 21.2 验证

| 检查 | 结果 |
|------|------|
| `cargo build -p watt-toolkit-gpui --release` | 通过；内嵌 RT_MANIFEST 校验含 `requireAdministrator` 与 `PerMonitorV2`；NSIS 安装器 11,557,928 字节 |
| `release-manifest.mjs` 端到端 | 用一次性测试密钥对签名，产出 `latest.json` 双平台键 + 带 `version:` 的 trusted comment；`watt_service::update::verify_package_signature` 验签通过（篡改/版本错配拒绝已有单测覆盖） |
| **真机演练 A：Tauri 0.6.0 → GPUI 静默安装替换** | 安装官方 `v0.6.0` NSIS（`$LOCALAPPDATA\Watt Toolkit\watt-toolkit-app.exe` 26,755,584 B，DisplayVersion=0.6.0）→ 以 `install::windows_impl::nsis_parameters` 完全相同的 `/S /UPDATE /R /ARGS` 执行 GPUI 安装器 → 主 exe 替换为 44,941,312 B（FileVersion `1.0.0-gpui.1`）、DisplayVersion 更新且**无重复卸载键**、桌面快捷方式指向新 exe、GPUI 进程成功启动 |
| **真机演练 B：GPUI 自研 updater 端到端** | 本地临时 HTTP 源提供 `latest.json`（`1.0.0-gpui.2`，测试私钥签名）+ 11,557,928 B 安装包；临时以测试公钥运行 `AppServices::update_check/update_install` → 发现新版本 → 流式下载 → minisign 验签通过 → 停引擎 → 拉起安装器并返回 `ExitForInstaller` → 安装器 `/S /UPDATE /R /ARGS` 替换成功；演练后已还原 `UPDATE_PUBKEY` 为官方公钥 |
| 数据保留核对 | 升级前备份 6 个核心文件；两轮升级后 `Settings/ProxySettings.json`、`Accelerate/accelerate_projects.json`（83,745 B）、`Certificates/ca.cert.pem`、`Certificates/ca.key.pem` 哈希完全一致；`Settings/CommunityHosts.json` 仅 `lastFetchMs` 刷新；`Settings/IpPool.json` 77 个域名条目零增删（仅缓存刷新时间戳/IP 与 JSON 键序变化）；`ProxyEnable=0`、hosts 无 `Steam++`、无残留进程 |
| 全量门禁 | `cargo test --workspace --lib`、`cargo clippy --workspace --all-targets -- -D warnings` 通过（仅仓库原有 unused dependency 提示） |

### 21.3 偏差与后续

1. **manifest 处理**：gpui 0.3 默认启用 `windows-manifest`，Cargo 无法关闭传递依赖的 default feature，故改为打包阶段 `UpdateResourceW` 替换；`cargo run` 直接调试的 exe 仍为 `asInvoker`（需在提权终端启动，与既有 M2–M4 真机验证方式一致），发布产物均已提升为 `requireAdministrator`。
2. **公钥与演练**：仓库不含官方 minisign 私钥，真机演练使用一次性测试密钥对（仅编译临时测试程序，演练后 `verify.rs` 已还原官方公钥）；正式发布时 CI 使用 `TAURI_SIGNING_PRIVATE_KEY` 签名，与存量 Tauri 0.6.0 内置公钥一致。
3. **M6 待做**：`feat/gpui` 合入并发布后删除 `ui/` 与 `src-tauri/` 残留 UI 配置（D5），同步调整 `version-check` 门禁；macOS 侧实际构建/签名/Gatekeeper/单实例/关闭隐藏仍需 mac 真机验收（D2：Windows 全量验收）；中文 IME 组字与托盘点击属人工验收项。

---

## 二十二、M6 执行记录：旧壳清理、全量回归与性能对比（2026-12-30，`feat/gpui` 分支）

> 完成 D5 清理与 M6 回归/性能项：删除 `ui/` 与 `src-tauri/` Tauri 壳，图标资源迁至 `app/icons/`，CI/Release/IDE 配置与 README 全面对齐 GPUI 架构。

### 22.1 产出

| 文件 | 改动 |
|------|------|
| `app/icons/`（52 文件） | 由 `src-tauri/icons/` 整体 `git mv`，保留全部品牌资源；`app/build.rs`、`app/src/assets.rs`、`app/src/tray.rs`、`scripts/packaging/{windows-gpui.nsi,macos-gpui.sh}`、`.github/workflows/release.yml` 路径同步更新 |
| `ui/`、`src-tauri/` | 完整删除（Vue 前端 43 文件 + Tauri 壳 26 文件 + 图标已迁移）；`Cargo.lock` 移除 114 个依赖包（含 11 个 `tauri*`），新增 6 个；`Cargo.toml` 移除 `"src-tauri"` 成员与不再使用的 `async-trait` workspace 依赖 |
| `scripts/convert-locales.mjs`、`scripts/dev-up.ps1` | 删除一次性迁移脚本与 vite 调试前置脚本；`app/locales/*.json` 成为 5 语言唯一事实来源 |
| `.github/workflows/ci.yml` | 删除 `frontend` job；`rust` job 新增 `cargo test -p watt-toolkit-gpui`（含 5 个无头页面用例 + 2 个外壳用例） |
| `.github/workflows/release.yml` | `version-check` 门禁由「workspace / tauri.conf.json / ui/package.json / tag 四处一致」简化为「workspace 版本与 tag 一致」；安装器图标路径改 `app\icons\icon.ico` |
| `.gitignore`、`.vscode/{launch,tasks}.json` | 清理 `ui/`、`src-tauri/` 忽略项；F5 调试改为 `cargo build -p watt-toolkit-gpui` → `target/debug/watt-toolkit-gpui.exe` |
| `README.md` | 按 GPUI 架构重写：目录结构、技术栈、运行要求、本地调试、打包与发布、数据目录与升级契约、平台支持与文档索引 |

### 22.2 全量回归

| 检查 | 结果 |
|------|------|
| `cargo check --workspace` | 通过 |
| `cargo test --workspace --lib` | 全部通过（watt-core 137、watt-service 49、watt-toolkit-gpui 38、watt-cert 24、watt-cloud 24、watt-config 16、watt-hosts 16、watt-elevate 12、watt-dns 11、watt-script 17） |
| `cargo test -p watt-toolkit-gpui` | lib 38 + `tests/pages.rs` 5 + `tests/shell.rs` 2 通过 |
| `cargo test -p watt-core --test cookie_forwarding` / `--test proxy_integration` | 1 / 19 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（仅仓库原有 5 处 unused dependency 提示） |
| NSIS 编译（新图标路径） | `makensis` 通过，安装包 11,557,928 B |

### 22.3 性能对比（Windows x86_64，隔离数据目录，静止主界面，5s 稳定后采样）

> 为公平对比，将 Tauri 0.6.0 与 GPUI 1.0.0-gpui.1 两份 release 二进制的 RT_MANIFEST 均改为 `asInvoker`（两版发布产物均为 `requireAdministrator`，权限级别不影响 UI 进程内存/启动）；各测 2 次取近似值。窗口可见时间不含 WebView2 首屏渲染完成，仅作冷启动窗口创建对比。

| 指标 | Tauri 0.6.0（WebView2） | GPUI 1.0.0-gpui.1 | 变化 |
|------|------------------------:|-------------------:|------|
| 主窗口可见耗时 | 37 / 99 ms | 62 / 56 ms | 基本持平 |
| 常驻 Working Set（含子进程） | **395.8 / 395.6 MB** | **80.8 / 81.2 MB** | **约 -79.5%（4.9×）** |
| 常驻 Private Memory（含子进程） | **252.8 / 267.8 MB** | **67.7 / 68.1 MB** | **约 -74.2%（3.8×）** |
| 进程数 | 7（主进程 + 6 × `msedgewebview2`） | 1（另含终端附带的 `conhost`） | 无 WebView2 常驻 |
| 主程序体积 | 26,755,584 B（25.5 MiB） | 44,941,312 B（42.9 MiB） | +68%（原生 GPUI 依赖静态链接） |
| NSIS 安装包体积 | 7,836,214 B（7.47 MiB） | 11,557,928 B（11.02 MiB） | +47% |
| `Cargo.lock` 依赖包 | 含 11 个 `tauri*` | 移除 114 个包 | 依赖链显著收敛 |

### 22.4 剩余事项

1. **灰度与回滚**：`feat/gpui` 尚未 push / 打 tag / 发布；发布 `v1.0.0-gpui.1` 预发布后观察一版，历史 `v0.6.0` Tauri 安装包仍可直接下载回退；正式发布需 CI 提供官方 `TAURI_SIGNING_PRIVATE_KEY`。
2. **人工验收**：macOS 真机构建/签名/Gatekeeper/单实例/关闭隐藏（D2：Windows 全量验收）；中文 IME 组字与托盘点击。

## §23 审阅修复与窗口契约同步（56b5957 后）

### 23.1 背景

对 `56b5957`（自绘顶栏 / 可缩放窗口）、`118c507`（Windows GUI 子系统）、`d048dc6`（M6 旧壳清理）做代码审阅，确认三项需处理的问题：

1. 窗口默认尺寸与缩放策略已变更为 1080×720 / 可缩放（最小 920×640、48px 自绘顶栏），但规划文档 §1.2、§3、§6.3 与 `settings.rs` 列宽注释仍写 960×640 固定；
2. 静默升级时 user 级 NSIS 安装器通过 `/R` 自动拉起 `requireAdministrator` 主程序，必然弹 UAC，与「后台静默」冲突且演练中曾留下提权进程；
3. `mono_path` 在 `\` 后插 `\u{200b}` 强制断行，污染路径展示/辅助功能树与复制内容（GPUI 的 ICU UAX #14 分段器实测不会在 `\` 后断行）。

### 23.2 处理明细

| 项 | 文件 | 改动 |
|----|------|------|
| 静默升级不弹 UAC | `scripts/packaging/windows-gpui.nsi` | 移除 `/R` 重启与 `ExecShell`；兼容忽略历史 `/R`；升级后由用户从快捷方式主动启动并按需提权 |
| 静默升级不弹 UAC | `crates/watt-service/src/update/install.rs`、`app/src/update.rs`、`crates/watt-service/src/update/mod.rs` | NSIS 参数改为 `/S /UPDATE /ARGS`，同步注释与单测断言 |
| 路径零宽字符 | `app/src/views/mod.rs` | 新增 `path_segments` 按 `\` 拆分成 flex-wrap 片段（拼接等于原始路径），`mono_path` 彻底移除 `\u{200b}`；新增 `write_path_to_clipboard` / `copy_path_button` 复制原始路径 |
| 路径复制入口 | `app/src/views/{about,home}.rs`、`app/locales/*.json` | 数据目录行新增「复制」按钮，5 语言 `common.copy` 对齐 |
| 文档同步 | `doc/gpui-migration-plan.md` §1.2 / §3 / §6.3、`README.md`、`app/src/views/settings.rs` | 窗口契约改为 1080×720 可缩放（最小 920×640）、自绘顶栏；README 补充静默升级不自动拉起与无黑窗说明；注释放宽列宽基准 |

### 23.3 验证

| 验证项 | 结果 |
|--------|------|
| `cargo test --workspace --lib` / `cargo test -p watt-toolkit-gpui` / `cargo clippy --workspace --all-targets -- -D warnings` | 全过（gpui lib 40 单测，含路径分段与剪贴板原始路径 2 项新增；仅仓库原有 5 处 unused dependency 提示） |
| 5 语言 key 一致性 | `common.copy` 对齐，无缺失/多余 |
| 真机静默升级（`/S /UPDATE /R /ARGS`） | 安装成功、exe 更新至 44,632,576 B、DisplayVersion 1.0.0-gpui.1；**无自动拉起进程**、conhost 数不变（17→17）、无 `.old` 残留、无 UAC 提示 |
| 真机主动启动 | 标题 `Watt Toolkit`、内存约 65 MB、conhost 零新增；`ProxyEnable=0`、hosts 无 `Steam++` |
| 数据保留 | 7 个核心文件（证书、设置、IP 池、加速项目）SHA-256 与升级前完全一致 |

## §24 打包体积优化（5ed2c46 后）

### 24.1 根因

GPUI 0.3 / gpui-kit 1.2 为单文件静态分发，M6 实测主程序 42.9 MiB、安装包 11.02 MiB，明显大于 Tauri 0.6.0（25.5 MiB / 7.47 MiB）。用 `cargo bloat --release --bin watt-toolkit-gpui --crates` 定位 `.text` 32.59 MiB、`.rdata` 8.54 MiB、`.pdata` 1.12 MiB：

- `[profile.release]` 仅有 `lto = true / codegen-units = 1 / strip = true`，未做体积优先；`.pdata`（unwind 表）达 1.12 MiB；
- workspace `tokio` 开 `full`，引入 `signal` / `process` / `fs` 等未用模块；
- NSIS 使用默认 LZMA 字典，对 40 MiB 级单文件压缩率未达最优；
- `gpui` / `gpui_component` / `gpui_base` 合计约 10.7 MiB、图片/SVG 解码链约 3.1 MiB 属框架传递依赖，不改上游不宜裁剪。

### 24.2 处理明细

| 项 | 文件 | 改动 |
|----|------|------|
| 体积优先 profile | `Cargo.toml` `[profile.release]` | `opt-level = "z"`、`panic = "abort"`（代码无 `catch_unwind` / `set_hook`）、`strip = "symbols"`、`incremental = false`，保留 `lto = true` / `codegen-units = 1` |
| 收窄 tokio feature | `Cargo.toml` `[workspace.dependencies]` | `full` → `rt-multi-thread, macros, net, io-util, time, sync`（覆盖源码实际使用的全部模块） |
| 提高安装器压缩率 | `scripts/packaging/windows-gpui.nsi` | 增加 `SetCompressorDictSize 64`（64 MiB 字典），保持 `/S /UPDATE /ARGS` 静默契约不变 |
| 顺带修复既有 clippy 报错 | `app/src/views/ip_pool.rs` | 合并 `if d.ips.is_empty()` 两个相同分支，使 `cargo clippy --workspace --all-targets -- -D warnings` 恢复通过 |

### 24.3 验证

| 验证项 | 结果 |
|--------|------|
| `cargo test --workspace --lib` / `cargo test -p watt-toolkit-gpui` / `cargo clippy --workspace --all-targets -- -D warnings` | 全过（lib 40 单测 + pages 5 + shell 2；仅原有 5 处 unused dependency 提示） |
| PE 校验 | `subsystem=2`（GUI）、`requireAdministrator` 清单保留、`.text` 12.29 MiB / `.rdata` 3.96 MiB / `.pdata` 0.34 MiB |
| 真机静默更新（`/S /UPDATE /ARGS --test`） | 安装 exit 0，真实安装目录 `watt-toolkit-app.exe` 替换为 17,731,072 B 且 SHA-256 与源 exe 一致；无 `.old` 残留；卸载键还原正常 |
| 真机启动与内存（asInvoker 同权限，各 2 次采样） | 优化后窗口可见 164–195 ms、Working Set 59.2–59.4 MB、Private 60.5–60.7 MB；无 conhost 新增（优化前 93–149 ms、79.5–80.6 MB / 67.7–67.8 MB，另含 1 个 conhost） |

### 24.4 收益对比（提交 1579906，纯体积优先）

| 指标 | 优化前（M6） | 优化后（§24） | 变化 |
|------|--------------|---------------|------|
| 主程序体积 | 44,660,224 B（42.58 MiB） | 17,731,072 B（16.91 MiB） | **-60.3%**（较 Tauri 25.5 MiB 亦 -33.7%） |
| NSIS 安装包体积 | 11,455,847 B（10.92 MiB） | 6,068,810 B（5.79 MiB） | **-47.0%**（较 Tauri 7.47 MiB 亦 -22.5%） |
| `.text` / `.rdata` / `.pdata` | 32.59 / 8.54 / 1.12 MiB | 12.29 / 3.96 / 0.34 MiB | -62.3% / -53.6% / -69.6% |
| 常驻 Working Set | 约 80 MB | 约 59 MB | 约 -26% |
| 冷启动窗口可见 | 93–149 ms | 164–195 ms | +约 70 ms（仍 < 200 ms，且无 conhost 黑窗） |

### 24.5 引用更新清单

| 文件 | 更新内容 |
|------|----------|
| `Cargo.toml` | release profile 体积优先 + tokio feature 收窄 |
| `scripts/packaging/windows-gpui.nsi` | `SetCompressorDictSize 64` |
| `app/src/views/ip_pool.rs` | 合并重复分支，修复 clippy `if_same_then_else` |
| `README.md` | 平台与性能段更新为 16.91 MiB / 5.79 MiB 与 59 MB / 61 MB，并指向 §24（最终值见 §25） |

## §25 审阅修复与最终体积口径（1579906 后）

### 25.1 根因

对 `1579906` 做代码审阅，确认 1 处文档口径不一致（README 把主程序 -33.7% 泛化为整体体积 -30%–34%，未反映安装包 -22.5%）、1 处脚本注释过时（仍写「主程序约 40 MiB」）、1 处性能权衡未覆盖代理转发热路径（`opt-level="z"` 作用于全 workspace）、5 处既有 unused dependency 警告，以及 `panic="abort"` 的异常退出语义需明确兜底与回归。

### 25.2 处理明细

| # | 级别 | 文件 | 改动 |
|---|------|------|------|
| 1 | P2 | `README.md` | 体积口径改为分列主程序/安装包降幅，并同步为 §25 最终值 |
| 2 | P3 | `scripts/packaging/windows-gpui.nsi` | 注释改为「主程序约 17 MiB（优化前约 40 MiB）」 |
| 3 | P3 | `Cargo.toml` | 新增 `[profile.release.package.watt-core] opt-level = 3`，代理转发热路径保持速度优先 |
| 4 | P3 | `Cargo.toml`、`crates/{watt-core,watt-dns,watt-elevate,watt-hosts,watt-script}/Cargo.toml` | 清理 `anyhow`、`dashmap`、`tracing`、`serde`、`thiserror` 5 处未使用依赖；`watt-elevate` 的 `tracing` 移至 macOS target（osascript 日志仍需）；删除 workspace 层 `anyhow` |
| 5 | 观察 | `Cargo.toml` | 注释补充 `panic="abort"` 不执行 `services::shutdown()`，由下次启动 bootstrap 的 `cleanup_orphans` + 终端代理还原兜底 |

### 25.3 验证

| 验证项 | 结果 |
|--------|------|
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0，零 error、零 manifest warning |
| `cargo test --workspace --lib` / `cargo test -p watt-toolkit-gpui` | 全过；含 `test_cleanup_orphans_removes_tagged_hosts` / `test_cleanup_orphans_noop_when_clean` 覆盖强杀后 hosts 标记清理 |
| release 重建 + NSIS 打包 | 成功，PE 仍为 GUI 子系统 + `requireAdministrator` |
| 强杀→重启真机演练 | 未完成：本机已有提权 `watt-toolkit-app` 实例常驻（单实例 IPC 窗口拦截第二个实例），非管理员会话无法结束该进程；兜底链路由 `state.rs:62-90` 代码审阅与上述单测确认，待关闭现有实例后补测 |

### 25.4 最终收益对比

| 指标 | Tauri 0.6.0 | M6（优化前） | 1579906（纯体积优先） | 最终（§25，热路径 speed 优先） |
|------|-------------|--------------|----------------------|-------------------------------|
| 主程序体积 | 26,755,584 B（25.5 MiB） | 44,660,224 B（42.58 MiB） | 17,731,072 B（16.91 MiB） | **18,798,592 B（17.93 MiB）** |
| NSIS 安装包 | 7,836,214 B（7.47 MiB） | 11,455,847 B（10.92 MiB） | 6,068,810 B（5.79 MiB） | **6,446,157 B（6.15 MiB）** |
| 对 Tauri 基线 | — | +68% / +47% | -33.7% / -22.5% | **-29.7% / -17.7%** |
| 对 M6 | — | — | -60.3% / -47.0% | **-57.9% / -43.7%** |
| 对 1579906 | — | — | — | +6.0% / +6.2%（换取 `watt-core` 热路径满速） |

