//! 应用服务状态：原 `src-tauri` 的 `AppState` 下沉，加上启动装配与退出清理。

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{Mutex, RwLock};
use watt_cert::ca::CaCertificate;
use watt_core::engine::ProxyEngine;

use crate::events::EventBus;
use crate::migrate::{run_startup_migration, MigrationReport};

/// 全局应用服务（原 Tauri `AppState`，由宿主以 `Arc<AppServices>` 持有）
pub struct AppServices {
    /// 代理引擎（start/stop 需要 &mut，命令层用 Mutex 串行化）
    pub engine: Mutex<ProxyEngine>,
    /// CA 证书（重新生成时替换）
    pub ca: RwLock<Arc<CaCertificate>>,
    /// ProxySettings.json 的读-改-写串行化：设置页整对象保存与加速页
    /// 「保存勾选」都会写同一文件，并发执行会互相覆盖（丢勾选 / 丢设置）
    pub settings_lock: Mutex<()>,
    /// 证书操作串行化（安装/卸载/重新生成）。
    ///
    /// engine_start 启动前 `try_lock` 快速失败：证书操作的提权对话框可能停留
    /// 数十秒，期间不能让引擎带着「即将被替换的 CA」启动。
    pub cert_lock: Mutex<()>,
    /// 应用数据目录（{AppData}/WattToolkit）
    pub data_dir: PathBuf,
    /// 首启迁移报告（旧版数据导入结果）
    pub migration: MigrationReport,
    /// 引擎状态 / 更新进度事件总线
    pub events: EventBus,
}

impl AppServices {
    /// 启动装配（等价原 `src-tauri/src/lib.rs` 的 setup 段）：
    /// 建目录 → 注入系统代理快照路径 → 首启迁移 → 热加载 IP 池 → 加载/生成 CA
    /// → 上次残留清理（hosts/系统代理/终端代理）。
    ///
    /// 失败仅 `CA 初始化失败` / `数据目录创建失败` 会返回 `Err`，其余清理失败只记日志。
    pub fn bootstrap(data_dir: PathBuf) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("创建数据目录失败: {e}"))?;

        // macOS 系统代理原值快照（Windows 用注册表）：启动清理/停止时按快照还原用户原有代理
        watt_core::system_proxy::set_system_proxy_snapshot_path(Some(
            data_dir.join("Settings").join("SystemProxyBackup.json"),
        ));

        // 首启迁移：旧版设置 + CA PFX 导入（PFX 成功后由 load_or_generate 加载）
        let migration = run_startup_migration(&data_dir);

        // 动态 IP 池热启动：加载上次刷新的结果（供引擎出站候选直接使用）
        watt_core::ip_pool::load_from(&data_dir.join("Settings").join("IpPool.json"));

        // CA 加载或生成
        let cert_dir = data_dir.join("Certificates");
        let ca = Arc::new(
            CaCertificate::load_or_generate(&cert_dir)
                .map_err(|e| format!("CA 证书初始化失败: {e}"))?,
        );

        // 兜底清理：上次进程被强杀 / 崩溃 / 开发期热重启时，hosts 标记块与系统代理
        // 是持久化的、而运行态记忆随进程消失，会残留「域名 → 127.0.0.1 但无人监听
        // 443」的黑洞。此处仅清理确定属于本引擎的残留（hosts 标记块 + 指向本引擎端口的
        // 系统代理 / PAC）。
        let proxy_settings =
            watt_config::settings::load_proxy_settings_in(&data_dir.join("Settings"))
                .unwrap_or_default();
        let proxy_port = if proxy_settings.system_proxy_port == 0 {
            // 端口 0 在引擎启动时会归一为默认端口；清理/残留判定必须用同一归一值，
            // 否则 is_own_proxy_addr 匹配不到真实的 127.0.0.1:26501 系统代理残留。
            watt_config::constants::DEFAULT_HTTP_PROXY_PORT
        } else {
            proxy_settings.system_proxy_port
        };
        let listen_ip = proxy_settings
            .system_proxy_ip
            .as_deref()
            .and_then(|s| s.parse().ok());
        let engine = ProxyEngine::new();
        let cleaned = engine.cleanup_orphans(None, &[proxy_port], listen_ip);
        if !cleaned.is_empty() {
            tracing::warn!("启动清理残留代理状态: {}", cleaned.join(", "));
        }

        // 终端代理环境变量残留：上次进程被强杀时可能还留着指向已停端口的
        // HTTP_PROXY（会让新开的终端全部走一个死代理）→ 按备份还原。
        let tp_backup = data_dir
            .join("Settings")
            .join("TerminalProxyEnv.backup.json");
        if watt_core::terminal_proxy::is_enabled(&tp_backup) {
            match watt_core::terminal_proxy::disable(&tp_backup) {
                Ok(()) => tracing::warn!("启动清理：已还原上次残留的终端代理环境变量"),
                Err(e) => tracing::warn!("启动清理终端代理环境变量失败: {e}"),
            }
        }

        Ok(Arc::new(Self {
            engine: Mutex::new(engine),
            ca: RwLock::new(ca),
            settings_lock: Mutex::new(()),
            cert_lock: Mutex::new(()),
            data_dir,
            migration,
            events: EventBus::new(),
        }))
    }

    /// CA 存储目录：{data_dir}/Certificates
    pub fn cert_dir(&self) -> PathBuf {
        self.data_dir.join("Certificates")
    }

    /// 设置目录：{data_dir}/Settings
    pub fn settings_dir(&self) -> PathBuf {
        self.data_dir.join("Settings")
    }

    /// 首启迁移报告（等价原 `migration_get_report` 命令）
    pub fn migration_report(&self) -> MigrationReport {
        self.migration.clone()
    }
}
