//! 动态 IP 池命令（薄委托：实现见 `watt_service::ip_pool`）。

use std::sync::Arc;

use watt_service::ip_pool::{BuiltinPoolDto, DomainPoolDto, PoolDomainDto};
use watt_service::AppServices;

#[tauri::command]
pub async fn ip_pool_refresh(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<Vec<watt_core::ip_pool::RefreshHostResult>, String> {
    state.ip_pool_refresh().await
}

#[tauri::command]
pub async fn ip_pool_domain_overview(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<Vec<DomainPoolDto>, String> {
    state.ip_pool_domain_overview().await
}

#[tauri::command]
pub fn ip_pool_builtin_list() -> Vec<BuiltinPoolDto> {
    watt_service::ip_pool::ip_pool_builtin_list()
}

#[tauri::command]
pub fn ip_pool_list() -> Result<Vec<PoolDomainDto>, String> {
    watt_service::ip_pool::ip_pool_list()
}

#[tauri::command]
pub async fn ip_pool_save_domain(
    state: tauri::State<'_, Arc<AppServices>>,
    host: String,
    ips: Vec<String>,
) -> Result<PoolDomainDto, String> {
    state.ip_pool_save_domain(host, ips).await
}

#[tauri::command]
pub async fn ip_pool_remove_domain(
    state: tauri::State<'_, Arc<AppServices>>,
    host: String,
) -> Result<(), String> {
    state.ip_pool_remove_domain(host).await
}

#[tauri::command]
pub async fn ip_pool_clear(state: tauri::State<'_, Arc<AppServices>>) -> Result<(), String> {
    state.ip_pool_clear().await
}

#[tauri::command]
pub async fn ip_pool_refresh_host(
    state: tauri::State<'_, Arc<AppServices>>,
    host: String,
) -> Result<watt_core::ip_pool::RefreshHostResult, String> {
    state.ip_pool_refresh_host(host).await
}

#[tauri::command]
pub async fn ip_pool_probe_domain(
    host: String,
) -> Result<Vec<watt_core::ip_pool::IpProbeResult>, String> {
    watt_service::ip_pool::ip_pool_probe_domain(host).await
}
