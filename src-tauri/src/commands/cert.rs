//! 证书命令（薄委托：实现见 `watt_service::cert`）。

use std::sync::Arc;

use watt_cert::ca::CertificateInfo;
use watt_service::cert::CertStatusDto;
use watt_service::AppServices;

#[tauri::command]
pub async fn cert_get_status(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<CertStatusDto, String> {
    state.cert_get_status().await
}

#[tauri::command]
pub async fn cert_diagnose(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<watt_cert::TrustDiagnostics, String> {
    state.cert_diagnose().await
}

#[tauri::command]
pub async fn cert_export_ca(state: tauri::State<'_, Arc<AppServices>>) -> Result<String, String> {
    state.cert_export_ca().await
}

#[tauri::command]
pub async fn cert_install(state: tauri::State<'_, Arc<AppServices>>) -> Result<bool, String> {
    state.cert_install().await
}

#[tauri::command]
pub async fn cert_uninstall(state: tauri::State<'_, Arc<AppServices>>) -> Result<bool, String> {
    state.cert_uninstall().await
}

#[tauri::command]
pub async fn cert_get_info(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<CertificateInfo, String> {
    state.cert_get_info().await
}

#[tauri::command]
pub async fn cert_regenerate(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<CertStatusDto, String> {
    state.cert_regenerate().await
}
