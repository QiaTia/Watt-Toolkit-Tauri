//! 加速项目命令（薄委托：实现见 `watt_service::accelerate`）。

use std::sync::Arc;

use watt_service::accelerate::{AccelerateCatalogDto, ConnectivityTestItem};
use watt_service::AppServices;

#[tauri::command]
pub async fn accelerate_get_projects(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<AccelerateCatalogDto, String> {
    state.accelerate_get_projects().await
}

#[tauri::command]
pub async fn accelerate_refresh(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<AccelerateCatalogDto, String> {
    state.accelerate_refresh().await
}

#[tauri::command]
pub async fn accelerate_set_enabled(
    state: tauri::State<'_, Arc<AppServices>>,
    enabled_ids: Vec<String>,
) -> Result<(), String> {
    state.accelerate_set_enabled(enabled_ids).await
}

#[tauri::command]
pub async fn accelerate_get_rules(
    state: tauri::State<'_, Arc<AppServices>>,
    enabled_ids: Vec<String>,
) -> Result<Vec<watt_config::DomainRule>, String> {
    state.accelerate_get_rules(enabled_ids).await
}

#[tauri::command]
pub async fn accelerate_connectivity_test(hosts: Vec<String>) -> Vec<ConnectivityTestItem> {
    watt_service::accelerate::accelerate_connectivity_test(hosts).await
}
