//! 迁移命令（薄委托：实现见 `watt_service::migrate`）。

use std::sync::Arc;

use watt_service::{AppServices, MigrationReport};

/// 首启迁移报告（旧版设置/CA 导入结果与提示）
#[tauri::command]
pub async fn migration_get_report(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<MigrationReport, String> {
    Ok(state.migration_report())
}
