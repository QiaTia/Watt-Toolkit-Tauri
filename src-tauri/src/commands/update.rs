//! 自动更新命令（Tauri 壳薄适配层）：检查 / 安装 / 更新设置 / 外链 / Gatekeeper 脚本。
//!
//! M5 起检查、下载、minisign 验签与平台安装全部下沉 `watt_service::update`（与 GPUI 壳共用），
//! 壳层只负责：
//! - 把 `UpdateAction` 映射为宿主动作（Windows 启动安装器后退出进程；macOS 替换 bundle 后重启）
//! - 外链接口通过 `tauri-plugin-opener` 打开系统浏览器
//! - 进度事件由 `src-tauri/src/lib.rs` 的桥接转发为 `watt://update-progress`

use std::sync::Arc;

use tauri::AppHandle;
use watt_service::update::{UpdateAction, UpdateInfoDto};
use watt_service::AppServices;

/// 下载/安装进度事件（前端订阅；载荷见 `watt_service::UpdateProgress`）
pub const UPDATE_PROGRESS_EVENT: &str = "watt://update-progress";

/// 检查更新。`endpoint` 为空 = 使用设置里的自定义源 / 官方源。
#[tauri::command]
pub async fn update_check(
    state: tauri::State<'_, Arc<AppServices>>,
    endpoint: Option<String>,
) -> Result<Option<UpdateInfoDto>, String> {
    state.update_check(endpoint.as_deref()).await
}

/// 下载并安装。成功返回时进程通常已被安装器接管（Windows 静默安装后自动重启；
/// macOS 由本命令显式 `app.restart()` 拉起新版本）。
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppServices>>,
    endpoint: Option<String>,
    expected_version: Option<String>,
) -> Result<(), String> {
    match state
        .update_install(endpoint.as_deref(), expected_version.as_deref())
        .await?
    {
        // 安装器已拉起：立即退出，让安装器替换文件并重启应用
        UpdateAction::ExitForInstaller => std::process::exit(0),
        // macOS 已原地替换 .app：显式重启运行新版本
        UpdateAction::Relaunch => app.restart(),
    }
}

/// 读取更新设置
#[tauri::command]
pub fn update_get_settings(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<watt_config::settings::UpdateSettings, String> {
    state.update_get_settings()
}

/// 保存更新设置（校验自定义源格式，避免写入一个永远失败的地址）
#[tauri::command]
pub fn update_save_settings(
    state: tauri::State<'_, Arc<AppServices>>,
    settings: watt_config::settings::UpdateSettings,
) -> Result<(), String> {
    state.update_save_settings(settings)
}

/// 用系统浏览器打开外部链接（WebView 内直接跳转会把整个界面导航走）
#[tauri::command]
pub fn open_external(url: String) -> Result<(), String> {
    watt_service::update::validate_external_url(&url)?;
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// macOS Gatekeeper 绕过脚本（清除 .app 隔离属性）；非 macOS 返回空串
#[tauri::command]
pub fn update_gatekeeper_script() -> Result<String, String> {
    watt_service::update::update_gatekeeper_script()
}
