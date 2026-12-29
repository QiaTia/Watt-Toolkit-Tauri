//! 日志命令（薄委托：实现见 `watt_service::logs`）。

use std::sync::Arc;

use watt_core::access_log::{AccessLogFilter, AccessLogPage};
use watt_service::runtime_log::{RuntimeLogFilter, RuntimeLogPage};
use watt_service::AppServices;

#[tauri::command]
pub async fn proxy_access_logs(
    state: tauri::State<'_, Arc<AppServices>>,
    filter: AccessLogFilter,
    page: usize,
    page_size: usize,
) -> Result<AccessLogPage, String> {
    state.proxy_access_logs(filter, page, page_size).await
}

#[tauri::command]
pub async fn proxy_access_logs_clear(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<(), String> {
    state.proxy_access_logs_clear().await
}

#[tauri::command]
pub fn runtime_logs(filter: RuntimeLogFilter, page: usize, page_size: usize) -> RuntimeLogPage {
    watt_service::logs::runtime_logs(filter, page, page_size)
}

#[tauri::command]
pub fn runtime_logs_clear() {
    watt_service::logs::runtime_logs_clear();
}
