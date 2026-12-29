//! 日志：代理访问日志 + 应用运行日志的查询/清空。
//!
//! 访问日志来自引擎（`engine.access_logs()`，随引擎常驻）；运行日志来自全局
//! tracing 采集缓冲（[`crate::runtime_log()`]）。两者均为环形缓冲，查询支持过滤 + 分页。

use crate::runtime_log::{runtime_log, RuntimeLogFilter, RuntimeLogPage};
use crate::state::AppServices;

// 访问日志的记录/过滤类型由 `watt_core::access_log` 定义；在此转出，
// 宿主（GPUI 壳 / 测试）无需直接依赖 `watt-core` 即可构造过滤条件与读取条目。
pub use watt_core::access_log::{AccessLogEntry, AccessLogFilter, AccessLogPage, Disposition};

impl AppServices {
    /// 查询代理访问日志（倒序：最新在前）
    pub async fn proxy_access_logs(
        &self,
        filter: AccessLogFilter,
        page: usize,
        page_size: usize,
    ) -> Result<AccessLogPage, String> {
        let engine = self.engine.lock().await;
        Ok(engine.access_logs().query(&filter, page, page_size))
    }

    /// 清空代理访问日志
    pub async fn proxy_access_logs_clear(&self) -> Result<(), String> {
        let engine = self.engine.lock().await;
        engine.access_logs().clear();
        Ok(())
    }
}

/// 查询应用运行日志（tracing 采集，倒序：最新在前）
pub fn runtime_logs(filter: RuntimeLogFilter, page: usize, page_size: usize) -> RuntimeLogPage {
    runtime_log().query(&filter, page, page_size)
}

/// 清空应用运行日志
pub fn runtime_logs_clear() {
    runtime_log().clear();
}
