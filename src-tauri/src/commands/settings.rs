//! 设置命令（薄委托：实现见 `watt_service::settings`）。

use std::sync::Arc;

use watt_config::ProxySettings;
use watt_service::AppServices;

#[tauri::command]
pub async fn settings_get_proxy(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<ProxySettings, String> {
    state.settings_get_proxy().await
}

#[tauri::command]
pub async fn settings_save_proxy(
    state: tauri::State<'_, Arc<AppServices>>,
    settings: ProxySettings,
) -> Result<(), String> {
    state.settings_save_proxy(settings).await
}
