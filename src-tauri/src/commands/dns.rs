//! DNS 诊断命令（薄委托：实现见 `watt_service::settings::dns_probe_doh`）。

use watt_service::settings::DohProbeDto;

#[tauri::command]
pub async fn dns_probe_doh(endpoint: Option<String>) -> Result<DohProbeDto, String> {
    watt_service::settings::dns_probe_doh(endpoint).await
}
