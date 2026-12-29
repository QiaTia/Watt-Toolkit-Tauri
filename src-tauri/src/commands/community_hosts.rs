//! 社区维护的 GitHub Hosts 源命令（薄委托：实现见 `watt_service::community_hosts`）。

use std::sync::Arc;

use watt_config::CommunityHostsSettings;
use watt_service::community_hosts::CommunityHostsForm;
use watt_service::AppServices;

#[tauri::command]
pub fn community_hosts_get_settings(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<CommunityHostsSettings, String> {
    state.community_hosts_get_settings()
}

/// 保存设置，返回保存后的完整设置（含后端维护字段）
#[tauri::command]
pub fn community_hosts_save_settings(
    state: tauri::State<'_, Arc<AppServices>>,
    form: CommunityHostsForm,
) -> Result<CommunityHostsSettings, String> {
    state.community_hosts_save_settings(form)
}

/// 立即拉取（手动触发；失败时把原因写进设置供 UI 展示）
#[tauri::command]
pub async fn community_hosts_refresh(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<watt_core::community_hosts::FetchOutcome, String> {
    state.community_hosts_refresh().await
}
