//! 宿主服务装配（M2）：日志 → tokio 运行时 → `AppServices::bootstrap` → 后台任务。
//!
//! 与 Tauri 壳（`src-tauri/src/lib.rs`）行为对齐：
//! - 数据目录：`{AppData}/net.steampp.watttoolkit`（Tauri `app_data_dir` 的同一路径，
//!   保证从 Tauri 版升级后设置/证书/IP 池不丢）；可用 `WATT_DATA_DIR` 覆盖（测试用）。
//! - 日志：tracing 标准输出 + `RuntimeLogLayer` 环形缓冲（`logs.rs` 命令可读）。
//! - 后台任务：社区 hosts 定期刷新循环、引擎状态事件桥接（更新托盘文案 + 原子状态）。
//! - 退出清理：GPUI 事件循环退出后由 [`shutdown`] 执行 `shutdown_engine`
//!   （引擎 shutdown + 终端代理还原），与 Tauri `RunEvent::Exit` 一致。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use watt_service::engine::EngineStateDto;
use watt_service::AppServices;

/// Tauri 壳使用的应用标识（`tauri.conf.json` 的 identifier），用作数据目录名。
const BUNDLE_IDENTIFIER: &str = "net.steampp.watttoolkit";

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static SERVICES: OnceLock<Arc<AppServices>> = OnceLock::new();
/// 引擎是否处于 Running（由事件桥接维护，UI/托盘无锁读取）
static ENGINE_RUNNING: AtomicBool = AtomicBool::new(false);
/// 加速启停操作进行中（防重入：菜单/按钮连点不会并发启停）
static TOGGLE_BUSY: AtomicBool = AtomicBool::new(false);

/// 启动装配：日志 → runtime → bootstrap → 后台任务。失败时进程应退出。
pub fn init() -> Result<(), String> {
    init_logging();
    // reqwest 使用 rustls-no-provider，需安装全局 crypto provider（幂等）
    let _ = rustls::crypto::ring::default_provider().install_default();

    let data_dir = resolve_data_dir();
    tracing::info!(data_dir = %data_dir.display(), "GPUI 壳启动");
    // macOS 特权 helper（方案 B）：socket 固定在用户数据目录（helper 会校验目录属主
    // 且要求非组/其他用户可写，因此这里把数据目录收紧到 0700）；未用到 Hosts 模式时不会拉起 helper。
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700));
        watt_privhelper::configure(data_dir.join("helper.sock"));
    }

    // 界面状态（主题 / 语言 / 侧栏折叠）与 i18n 需在窗口创建前就绪
    let ui_state = crate::ui_state::init(&data_dir);
    crate::i18n::init(&ui_state.locale);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("watt-worker")
        .build()
        .map_err(|e| format!("创建 tokio 运行时失败: {e}"))?;

    // 建目录 / 首启迁移 / IP 池热加载 / CA / 上次残留清理（hosts + 系统代理 + 终端代理）
    let services = AppServices::bootstrap(data_dir.clone())?;

    let _ = RUNTIME.set(rt);
    let _ = SERVICES.set(services.clone());

    // 社区维护的 GitHub Hosts 源：后台定期（30min 到期判断）并入备选池
    runtime().spawn(watt_service::community_hosts::spawn_refresh_loop(data_dir));

    // 引擎状态事件桥接：更新原子状态 + 托盘文案（订阅方是 tokio watch）
    let bridge_services = services;
    let mut rx = bridge_services.events.subscribe_engine_state();
    runtime().spawn(async move {
        loop {
            sync_engine_state(&bridge_services).await;
            if rx.changed().await.is_err() {
                break;
            }
        }
    });

    Ok(())
}

/// 日志：stdout + 运行日志环形缓冲（与 Tauri 壳同一套过滤规则）
fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,watt_core=debug".into());
    // 已初始化（例如重复调用）时忽略
    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer())
        .with(watt_service::runtime_log::RuntimeLogLayer)
        .try_init();
}

/// 与 Tauri `app_data_dir` 对齐：`{data_dir}/{identifier}`；`WATT_DATA_DIR` 可覆盖
fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("WATT_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    match dirs::data_dir() {
        Some(base) => base.join(BUNDLE_IDENTIFIER),
        None => watt_config::settings::app_data_dir(),
    }
}

async fn sync_engine_state(services: &AppServices) {
    let running = matches!(
        services.engine_get_state().await,
        Ok(EngineStateDto::Running { .. })
    );
    let prev = ENGINE_RUNNING.swap(running, Ordering::SeqCst);
    if prev != running {
        tracing::info!(running, "引擎状态变更");
    }
}

/// 全局服务句柄（`init` 成功后可用）
pub fn services() -> Arc<AppServices> {
    SERVICES
        .get()
        .expect("services::init 必须在访问 services() 之前调用")
        .clone()
}

/// 可空版本：供视图在无头测试等未装配服务的环境下安全降级（不订阅事件、视为引擎未运行）
pub fn try_services() -> Option<Arc<AppServices>> {
    SERVICES.get().cloned()
}

/// 全局 tokio 运行时
pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME
        .get()
        .expect("services::init 必须在访问 runtime() 之前调用")
}

/// 可空版本：未初始化（无头测试等）返回 None，调用方可回退同步执行
pub fn try_runtime() -> Option<&'static tokio::runtime::Runtime> {
    RUNTIME.get()
}

/// 引擎当前是否运行（托盘/面板状态展示用）
pub fn is_engine_running() -> bool {
    ENGINE_RUNNING.load(Ordering::SeqCst)
}

/// 切换加速（托盘菜单 / 面板按钮）：运行中 → 停止；否则按保存的设置启动。
///
/// 在 tokio 运行时上异步执行；完成后由引擎事件桥接刷新原子状态，托盘轮询同步文案。
/// 操作在途时重复调用直接忽略（`TOGGLE_BUSY` 防止并发启停）。
pub fn toggle_accelerate() {
    // 未装配服务（如无头测试）时静默忽略，不让视图层崩溃
    let (Some(runtime), Some(services)) = (RUNTIME.get(), SERVICES.get().cloned()) else {
        tracing::debug!("服务尚未初始化，忽略加速启停请求");
        return;
    };
    if TOGGLE_BUSY.swap(true, Ordering::SeqCst) {
        tracing::debug!("忽略重复的加速启停请求（上一次仍在进行）");
        return;
    }
    runtime.spawn(async move {
        tracing::info!("开始切换加速");
        match services.toggle_accelerate().await {
            Ok(state) => tracing::info!(?state, "切换加速完成"),
            Err(e) => tracing::error!("切换加速失败: {e}"),
        }
        TOGGLE_BUSY.store(false, Ordering::SeqCst);
    });
}

/// 退出清理：停止引擎（摘 hosts + 取消系统代理 + 关监听）并还原终端代理。
///
/// 由 `main` 在 GPUI 事件循环退出后调用，保证正常退出 / 托盘退出两种路径都不留黑洞。
/// 强杀路径由下次启动的 `bootstrap`（`cleanup_orphans` + 终端代理还原）兜底。
pub fn shutdown() {
    let (Some(runtime), Some(services)) = (RUNTIME.get(), SERVICES.get()) else {
        return;
    };
    tracing::info!("退出清理：停止引擎并还原代理");
    runtime.block_on(async {
        services.shutdown_engine().await;
    });
    // macOS：引擎清理（摘 hosts）完成后通知特权 helper 退出；必须在引擎清理之后，
    // 否则摘 hosts 的请求会落空。没有 helper 时不会拉起（也不会弹密码框）。
    #[cfg(target_os = "macos")]
    watt_privhelper::shutdown_helper();
    tracing::info!("退出清理完成");
}
