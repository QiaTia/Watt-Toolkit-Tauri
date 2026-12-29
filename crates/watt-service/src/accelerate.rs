//! 加速项目：云端目录获取 / 勾选持久化 / 连通性测试。

use serde::Serialize;
pub use watt_cloud::model::{AccelerateCatalog, AccelerateProject, AccelerateProjectGroup};

use crate::state::AppServices;

/// 加速项目目录响应（含来源标记，前端据此决定是否提示刷新）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccelerateCatalogDto {
    pub catalog: AccelerateCatalog,
    /// 数据来源：`cloud`（本次在线拉取）或 `cache`（离线降级）
    pub source: String,
}

/// 连通性测试单项结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectivityTestItem {
    pub host: String,
    pub ok: bool,
    /// 服务端返回了正常语义的响应（非 5xx）：3xx/4xx 属于跳转与鉴权语义，仍算可达
    pub healthy: bool,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub error: Option<String>,
}

impl AppServices {
    /// 获取加速项目目录：优先云端，失败降级缓存，双失败返回错误。
    /// 返回前注入内置分组（Google 翻译等，按 Id 去重），并随缓存落盘。
    pub async fn accelerate_get_projects(&self) -> Result<AccelerateCatalogDto, String> {
        let client = watt_cloud::AccelerateClient::new();
        match client.fetch_catalog().await {
            Ok(catalog) => {
                let catalog = catalog.with_builtins();
                // 在线成功 → 更新本地缓存（异步落盘不阻塞响应）
                watt_cloud::save_cached(&catalog, Some(&self.data_dir.join("Accelerate")));
                Ok(AccelerateCatalogDto {
                    catalog,
                    source: "cloud".into(),
                })
            }
            Err(e) => {
                tracing::warn!(error = %e, "云端加速项目拉取失败，尝试本地缓存");
                let cache_dir = self.data_dir.join("Accelerate");
                watt_cloud::load_cached(Some(&cache_dir))
                    .map(|catalog| {
                        let catalog = catalog.with_builtins();
                        AccelerateCatalogDto {
                            catalog,
                            source: "cache".into(),
                        }
                    })
                    .ok_or_else(|| format!("云端拉取失败且无本地缓存: {e}"))
            }
        }
    }

    /// 强制刷新：仅云端，成功后更新缓存。
    pub async fn accelerate_refresh(&self) -> Result<AccelerateCatalogDto, String> {
        let catalog = watt_cloud::AccelerateClient::new()
            .fetch_catalog()
            .await
            .map_err(|e| e.to_string())?
            .with_builtins();
        watt_cloud::save_cached(&catalog, Some(&self.data_dir.join("Accelerate")));
        Ok(AccelerateCatalogDto {
            catalog,
            source: "cloud".into(),
        })
    }

    /// 保存用户勾选的加速项目 Id 集合（持久化到 ProxySettings）
    pub async fn accelerate_set_enabled(&self, enabled_ids: Vec<String>) -> Result<(), String> {
        // 与 settings_save_proxy 共用锁：避免「设置页整对象保存」覆盖刚写入的勾选集合
        let _guard = self.settings_lock.lock().await;
        let dir = self.settings_dir();
        let mut settings =
            watt_config::settings::load_proxy_settings_in(&dir).map_err(|e| e.to_string())?;
        settings.enabled_accelerate_ids = enabled_ids;
        // 记录「已初始化」：用户把勾选清空后重启时不再回退云端默认值
        settings.enabled_accelerate_ids_initialized = true;
        watt_config::settings::save_proxy_settings_in(&dir, &settings).map_err(|e| e.to_string())
    }

    /// 由勾选 Id 集合构建引擎规则（目录取自本地缓存，需先调用 accelerate_get_projects）。
    /// 缓存读取后同样注入内置分组（避免「仅走 get_rules 时内置分组规则缺失」）。
    pub async fn accelerate_get_rules(
        &self,
        enabled_ids: Vec<String>,
    ) -> Result<Vec<watt_config::DomainRule>, String> {
        let cache_dir = self.data_dir.join("Accelerate");
        let catalog = watt_cloud::load_cached(Some(&cache_dir))
            .ok_or_else(|| "本地无加速项目缓存，请先获取加速项目列表".to_string())?
            .with_builtins();
        Ok(catalog.to_domain_rules(Some(&enabled_ids)))
    }
}

/// 分组连通性测试：并发对每个域名发起完整 HTTPS GET 并计时。
/// `ok` 表示收到 HTTP 响应；`healthy` 表示响应非 5xx（3xx/4xx 视为链路可达）。
pub async fn accelerate_connectivity_test(hosts: Vec<String>) -> Vec<ConnectivityTestItem> {
    let results =
        watt_core::connect_test::probe_https_all(&hosts, std::time::Duration::from_secs(25)).await;
    results
        .into_iter()
        .map(|r| ConnectivityTestItem {
            host: r.host,
            ok: r.ok,
            healthy: r.healthy,
            status: r.status,
            latency_ms: r.latency_ms,
            error: r.error,
        })
        .collect()
}
