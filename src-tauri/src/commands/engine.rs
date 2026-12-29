//! 引擎命令（薄委托：实现见 `watt_service::engine`）。
//!
//! 引擎状态事件与托盘文案由 `lib.rs::spawn_event_bridges` 统一转发。

use std::sync::Arc;

use watt_service::engine::{EngineStartParams, EngineStateDto, FlowStatsDto};
use watt_service::AppServices;

#[tauri::command]
pub async fn engine_start(
    state: tauri::State<'_, Arc<AppServices>>,
    params: EngineStartParams,
) -> Result<EngineStateDto, String> {
    state.engine_start(params).await
}

#[tauri::command]
pub async fn engine_stop(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<EngineStateDto, String> {
    state.engine_stop().await
}

#[tauri::command]
pub async fn engine_probe_summary(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<Option<watt_core::probe_cache::ProbeSummary>, String> {
    state.engine_probe_summary().await
}

#[tauri::command]
pub async fn engine_get_state(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<EngineStateDto, String> {
    state.engine_get_state().await
}

#[tauri::command]
pub async fn engine_get_stats(
    state: tauri::State<'_, Arc<AppServices>>,
) -> Result<FlowStatsDto, String> {
    state.engine_get_stats().await
}
