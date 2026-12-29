//! 应用信息命令（薄委托：实现见 `watt_service::app_info`）

use std::sync::Arc;

use watt_service::app_info::AppInfo;
use watt_service::AppServices;

#[tauri::command]
pub fn get_app_info(state: tauri::State<'_, Arc<AppServices>>) -> AppInfo {
    state.app_info()
}
