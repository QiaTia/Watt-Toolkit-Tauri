//! Watt Toolkit Tauri 应用壳：启动装配 + 事件桥接 + 命令注册。
//!
//! 业务逻辑全部下沉到 `watt-service`（host-independent，供 Tauri 壳与 GPUI 壳共用）。
//! 壳层只保留：单实例/托盘/窗口生命周期/自动更新插件适配，以及
//! 「服务层 watch 事件 → Tauri emit / 托盘文案」的桥接。

pub mod commands;
pub mod tray;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{Emitter, Manager};
use watt_service::{AppServices, UpdateProgress};

/// 解析应用数据目录（优先 Tauri app_data_dir，回退 watt-config 通用目录）
fn resolve_data_dir(app: &tauri::AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| watt_config::settings::app_data_dir())
}

/// 事件桥接：
/// - 引擎状态变更 → 同步托盘菜单文案 + `watt://engine-state-changed`
/// - 更新进度 → `watt://update-progress`
fn spawn_event_bridges(app: tauri::AppHandle, services: Arc<AppServices>) {
    // 引擎状态
    let engine_app = app.clone();
    let engine_services = services.clone();
    let mut engine_rx = services.events.subscribe_engine_state();
    tauri::async_runtime::spawn(async move {
        while engine_rx.changed().await.is_ok() {
            let running = matches!(
                engine_services.engine_get_state().await,
                Ok(watt_service::engine::EngineStateDto::Running { .. })
            );
            tray::sync_tray_label(&engine_app, running);
            let _ = engine_app.emit(tray::ENGINE_STATE_EVENT, ());
        }
    });

    // 更新进度
    let progress_app = app;
    let mut progress_rx = services.events.subscribe_update_progress();
    tauri::async_runtime::spawn(async move {
        while progress_rx.changed().await.is_ok() {
            let progress: Option<UpdateProgress> = progress_rx.borrow_and_update().clone();
            if let Some(p) = progress {
                let _ = progress_app.emit(commands::update::UPDATE_PROGRESS_EVENT, p);
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 安装 rustls crypto provider（reqwest 使用 rustls-no-provider，不会自动安装；
    // 进程级全局、幂等，覆盖 watt-cloud / watt-core 所有 TLS 客户端）
    let _ = rustls::crypto::ring::default_provider().install_default();

    // 日志：stdout 格式化输出 + 运行日志采集层（写入环形缓冲供 UI 查询）
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,watt_core=debug".into());
    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer())
        .with(watt_service::runtime_log::RuntimeLogLayer)
        .init();

    let app = tauri::Builder::default()
        // 单实例：第二个进程直接激活已有窗口退出，避免启动清理误删运行中实例的
        // hosts/系统代理/终端代理备份（必须最先注册）
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        // 自动更新：必须有插件状态，UpdaterExt::updater_builder() 才能读到
        // pubkey / endpoints 配置（不注册会在 check 时 panic 取不到 UpdaterState）
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = resolve_data_dir(app.handle());

            // 服务层装配：建目录 / 迁移 / CA / IP 池热加载 / 上次残留清理
            let services = AppServices::bootstrap(data_dir.clone())?;

            // 社区维护的 GitHub Hosts 源：后台定期并入备选池。
            // 每 30 分钟判断一次是否到期（不常驻 sleep 到点），失败退避 1 小时；
            // 拉取失败不阻断启动，池里原有的候选照常可用。
            tauri::async_runtime::spawn(watt_service::community_hosts::spawn_refresh_loop(
                data_dir,
            ));

            // watch 事件 → Tauri 事件 / 托盘文案
            spawn_event_bridges(app.handle().clone(), services.clone());

            app.manage(services);

            // 系统托盘（Windows / macOS）：左键唤起窗口，右键菜单启停/打开/退出
            tray::create_tray(app.handle())?;
            Ok(())
        })
        // 关闭按钮仅隐藏窗口、保留后台服务；仅托盘「退出」才真正结束进程。
        // macOS 下关闭窗口本就不退出应用，此处理对三端行为一致。
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info::get_app_info,
            commands::engine::engine_start,
            commands::engine::engine_stop,
            commands::engine::engine_get_state,
            commands::engine::engine_get_stats,
            commands::engine::engine_probe_summary,
            commands::cert::cert_get_status,
            commands::cert::cert_get_info,
            commands::cert::cert_install,
            commands::cert::cert_uninstall,
            commands::cert::cert_export_ca,
            commands::cert::cert_diagnose,
            commands::community_hosts::community_hosts_get_settings,
            commands::community_hosts::community_hosts_save_settings,
            commands::community_hosts::community_hosts_refresh,
            commands::cert::cert_regenerate,
            commands::dns::dns_probe_doh,
            commands::settings::settings_get_proxy,
            commands::settings::settings_save_proxy,
            commands::accelerate::accelerate_get_projects,
            commands::accelerate::accelerate_refresh,
            commands::accelerate::accelerate_set_enabled,
            commands::accelerate::accelerate_get_rules,
            commands::accelerate::accelerate_connectivity_test,
            commands::ip_pool::ip_pool_refresh,
            commands::ip_pool::ip_pool_builtin_list,
            commands::ip_pool::ip_pool_domain_overview,
            commands::ip_pool::ip_pool_list,
            commands::ip_pool::ip_pool_save_domain,
            commands::ip_pool::ip_pool_remove_domain,
            commands::ip_pool::ip_pool_clear,
            commands::ip_pool::ip_pool_refresh_host,
            commands::ip_pool::ip_pool_probe_domain,
            commands::logs::proxy_access_logs,
            commands::logs::proxy_access_logs_clear,
            commands::logs::runtime_logs,
            commands::logs::runtime_logs_clear,
            commands::migrate::migration_get_report,
            commands::update::update_check,
            commands::update::update_install,
            commands::update::update_get_settings,
            commands::update::update_save_settings,
            commands::update::update_gatekeeper_script,
            commands::update::open_external,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // 退出清理：正常退出前停止引擎（摘 hosts + 取消系统代理 + 关监听）并还原终端代理，
    // 保证本机不留黑洞；若引擎已非运行态（例如运行中已被停过），shutdown_engine 仍会兜底还原。
    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            let services: Arc<AppServices> = {
                let state = handle.state::<Arc<AppServices>>();
                state.inner().clone()
            };
            tauri::async_runtime::block_on(async {
                services.shutdown_engine().await;
            });
        }
    });
}
