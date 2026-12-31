//! 引擎：启停 / 状态 / 流量统计 / 托盘切换 / 退出清理。
//!
//! 原 `commands/engine.rs` + `tray.rs::toggle_accelerate` / `start_engine_from_settings`
//! + `lib.rs` 退出清理合并下沉；不依赖宿主 UI 框架。

use std::net::IpAddr;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
pub use watt_core::probe_cache::ProbeSummary;
use watt_cert::ca::CaCertificate;
use watt_config::{DnsSettings, DomainRule, ProxyMode, TwoLevelAgentSettings};
use watt_core::engine::{EngineConfig, EngineState};
use watt_dns::DnsConfig;

use crate::state::AppServices;

/// 引擎启动参数（前端 → Rust）
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStartParams {
    /// 代理模式
    pub mode: ProxyMode,
    /// 监听 IP（默认 127.0.0.1）
    pub listen_ip: Option<String>,
    /// HTTPS MITM 端口（默认 443）
    pub https_port: Option<u16>,
    /// HTTP→HTTPS 重定向端口
    pub http_port: Option<u16>,
    /// 正向代理端口（System/PAC/ProxyOnly 模式，默认 26501）
    pub forward_proxy_port: Option<u16>,
    /// SOCKS5 端口
    pub socks5_port: Option<u16>,
    #[serde(default)]
    pub enable_http_to_https: bool,
    #[serde(default)]
    pub two_level_agent: TwoLevelAgentSettings,
    #[serde(default)]
    pub dns: DnsSettings,
    #[serde(default)]
    pub server_side_proxy_token: Option<String>,
    #[serde(default)]
    pub rules: Vec<DomainRule>,
    /// 探测缓存落盘（P2，默认关）
    #[serde(default)]
    pub probe_cache_persist: bool,
    /// top-K 裁剪（P2，默认关= None）
    #[serde(default)]
    pub probe_top_k: Option<usize>,
    /// 终端（CLI）代理环境变量 + 证书注入（默认开：让 git/curl/npm/pip 也能走加速）
    #[serde(default = "default_true")]
    pub terminal_proxy_enable: bool,
}

fn default_true() -> bool {
    true
}

/// 引擎状态（Rust → 前端）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum EngineStateDto {
    Stopped,
    Starting,
    Running {
        started_at: chrono::DateTime<chrono::Utc>,
        mode: String,
    },
    Stopping,
    Error {
        message: String,
        /// 结构化错误分类（bindPort / accessSurface / hostsWrite / dnsInit / …）
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

/// 构建 DTO：错误分类来自 engine（`EngineState` 本身只带消息文本）
fn state_dto(engine: &watt_core::ProxyEngine) -> EngineStateDto {
    let mut dto: EngineStateDto = engine.state().into();
    if let EngineStateDto::Error { code, .. } = &mut dto {
        *code = engine.error_code().map(|c| c.as_str().to_string());
    }
    dto
}

impl From<EngineState> for EngineStateDto {
    fn from(value: EngineState) -> Self {
        match value {
            EngineState::Stopped => EngineStateDto::Stopped,
            EngineState::Starting => EngineStateDto::Starting,
            EngineState::Running { started_at, mode } => EngineStateDto::Running {
                started_at,
                mode: mode.as_str().to_string(),
            },
            EngineState::Stopping => EngineStateDto::Stopping,
            EngineState::Error(message) => EngineStateDto::Error {
                message,
                code: None,
            },
        }
    }
}

/// 流量统计（Rust → 前端）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowStatsDto {
    pub up_bytes: u64,
    pub down_bytes: u64,
}

impl AppServices {
    /// 启动引擎（等价原 `engine_start` 命令）
    pub async fn engine_start(&self, params: EngineStartParams) -> Result<EngineStateDto, String> {
        // 解析监听 IP
        let listen_ip: IpAddr = match params.listen_ip.as_deref() {
            Some("") | None => "127.0.0.1".parse().unwrap(),
            Some(ip) => ip.parse().map_err(|_| format!("无效监听 IP: {ip}"))?,
        };

        // DNS 设置转换：有序列表优先，空列表时由旧三字段合成（兼容 v0.5.x 配置）。
        // `prefer_public_dns` 由 watt-core 按代理模式决定（Hosts 模式替换系统 DNS）。
        let dns = DnsConfig {
            resolver_servers: watt_dns::parse_server_list(&params.dns.resolver_servers),
            master_dns: params.dns.master_dns,
            use_doh: params.dns.use_doh,
            custom_doh_address: params.dns.custom_doh_address,
            before_dns_check: params.dns.before_dns_check,
            prefer_public_dns: false,
            strict: false,
        };

        // 端口 0 在 bind 语义里是「由系统分配随机端口」，而设置页清空端口输入框会写入 0。
        // 若不归一化：正向代理会监听随机端口，系统代理却写成 `127.0.0.1:0`（必断网）；
        // HTTPS/HTTP 端口同理。统一回退到各端口默认值。
        let https_port = params
            .https_port
            .filter(|p| *p > 0)
            .unwrap_or(watt_config::constants::HTTPS_PORT);
        let forward_proxy_port = params
            .forward_proxy_port
            .filter(|p| *p > 0)
            .unwrap_or(watt_config::constants::DEFAULT_HTTP_PROXY_PORT);
        let http_port = params.http_port.filter(|p| *p > 0);
        // 端口 0 在 bind 语义里是「由系统分配随机端口」，前端填写 0 时用户看到的是
        // 「已启用 SOCKS5」却永远连不上。统一回退默认端口。
        let socks5_port = params.socks5_port.map(|p| {
            if p == 0 {
                watt_config::constants::DEFAULT_SOCKS5_PROXY_PORT
            } else {
                p
            }
        });

        // 终端（CLI）接入面：仅当存在正向代理监听时注入代理变量；
        // 证书变量在所有模式下都注入（Hosts 模式终端仍需信任 MITM 根证书）。
        let terminal_proxy = params.terminal_proxy_enable.then(|| {
            let ca_pem = CaCertificate::cert_path(&self.cert_dir());
            watt_core::terminal_proxy::TerminalProxyPlan {
                backup_path: self
                    .data_dir
                    .join("Settings")
                    .join("TerminalProxyEnv.backup.json"),
                proxy_url: (!matches!(params.mode, ProxyMode::Hosts))
                    .then(|| watt_core::terminal_proxy::proxy_url(listen_ip, forward_proxy_port)),
                no_proxy: watt_core::terminal_proxy::default_no_proxy(),
                ca_pem: ca_pem.exists().then_some(ca_pem),
            }
        });

        // 证书操作（安装/卸载/重新生成）期间禁止启动引擎：提权对话框可能停留数十秒，
        // 不能让引擎带着「即将被替换的 CA」启动。try_lock 快速失败，避免 UI 长时间转圈。
        // 锁顺序固定为 cert_lock → engine：证书命令同样先拿 cert_lock 再检查引擎状态。
        let _cert_guard = self
            .cert_lock
            .try_lock()
            .map_err(|_| "证书操作进行中，请稍后重试".to_string())?;

        // 先拿 engine 锁再读 CA：与证书操作互斥，
        // 避免「读到旧 CA → 等锁 → 新 CA 已落盘」导致引擎用旧 CA 服务新证书文件。
        let mut engine = self.engine.lock().await;
        let ca: Arc<CaCertificate> = self.ca.read().await.clone();

        let config = EngineConfig {
            mode: params.mode,
            listen_ip,
            https_port,
            http_port,
            forward_proxy_port,
            socks5_port,
            enable_http_to_https: params.enable_http_to_https,
            // 脚本子系统已移除：以下字段保持引擎默认（仅代理域名，无脚本注入）
            only_enable_proxy_script: false,
            is_only_work_steam_browser: false,
            two_level_agent: params.two_level_agent,
            dns,
            server_side_proxy_token: params.server_side_proxy_token,
            rules: params.rules,
            scripts: Vec::new(),
            ca,
            hosts_path: None,
            // P2：探测缓存落盘（默认关；开启时路径为 {settings_dir}/probe-cache.json）
            probe_cache_path: params
                .probe_cache_persist
                .then(|| self.settings_dir().join("probe-cache.json")),
            probe_cache_persist: params.probe_cache_persist,
            probe_top_k: params.probe_top_k.filter(|k| *k > 0),
            terminal_proxy,
        };

        engine.start(config).await.map_err(|e| e.to_string())?;
        let dto = state_dto(&engine);
        drop(engine);
        // 广播状态变更（宿主转给面板与托盘）
        self.events.notify_engine_state();
        Ok(dto)
    }

    /// 停止引擎（等价原 `engine_stop` 命令）
    pub async fn engine_stop(&self) -> Result<EngineStateDto, String> {
        let mut engine = self.engine.lock().await;
        engine.stop().await.map_err(|e| e.to_string())?;
        let dto = state_dto(&engine);
        drop(engine);
        self.events.notify_engine_state();
        Ok(dto)
    }

    /// 最近一次候选探测摘要（UI「已择优」展示；None = 尚未探测或无规则）
    pub async fn engine_probe_summary(
        &self,
    ) -> Result<Option<watt_core::probe_cache::ProbeSummary>, String> {
        let engine = self.engine.lock().await;
        Ok(engine.probe_summary())
    }

    /// 查询引擎状态
    pub async fn engine_get_state(&self) -> Result<EngineStateDto, String> {
        let engine = self.engine.lock().await;
        Ok(state_dto(&engine))
    }

    /// 查询流量统计
    pub async fn engine_get_stats(&self) -> Result<FlowStatsDto, String> {
        let engine = self.engine.lock().await;
        let stats = engine.stats();
        Ok(FlowStatsDto {
            up_bytes: stats.up_bytes(),
            down_bytes: stats.down_bytes(),
        })
    }

    /// 按持久化设置启动引擎（试用于托盘「启动加速」，与面板启动完全一致）。
    ///
    /// 原 `src-tauri/src/tray.rs::start_engine_from_settings` 下沉。
    pub async fn start_engine_from_settings(&self) -> Result<EngineStateDto, String> {
        let settings = watt_config::settings::load_proxy_settings_in(&self.settings_dir())
            .map_err(|e| e.to_string())?;

        // 勾选项目 → 引擎规则（取本地缓存目录；缺失时以空规则启动）
        let cache_dir = self.data_dir.join("Accelerate");
        let rules = watt_cloud::load_cached(Some(&cache_dir))
            .map(|catalog| {
                catalog
                    .with_builtins()
                    .to_domain_rules(Some(&settings.enabled_accelerate_ids))
            })
            .unwrap_or_default();

        let listen_ip: IpAddr = settings
            .system_proxy_ip
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| "127.0.0.1".parse().unwrap());

        let forward_proxy_port = if settings.system_proxy_port == 0 {
            watt_config::constants::DEFAULT_HTTP_PROXY_PORT
        } else {
            settings.system_proxy_port
        };

        let https_port = watt_config::constants::HTTPS_PORT;
        let http_port = settings.enable_http_proxy_to_https.then_some(80);
        // 托盘菜单没有「模式选择」入口：磁盘里若残留 Hosts（旧配置 / 从其他平台
        // 迁移），当前权限又绑不了特权端口时降级为 PAC，而不是让用户只看到绑定失败。
        let mut mode = settings.proxy_mode;
        if mode == ProxyMode::Hosts
            && watt_core::privileged::hosts_mode_block_reason(https_port, http_port).is_some()
        {
            tracing::warn!("托盘启动：当前权限无法使用 Hosts 模式，回退为 PAC 模式");
            mode = ProxyMode::Pac;
        }

        // 终端（CLI）接入面：托盘恢复加速时同样按设置注入（与 engine_start 一致）
        let terminal_proxy = settings.terminal_proxy_enable.then(|| {
            let ca_pem = CaCertificate::cert_path(&self.cert_dir());
            watt_core::terminal_proxy::TerminalProxyPlan {
                backup_path: self
                    .data_dir
                    .join("Settings")
                    .join("TerminalProxyEnv.backup.json"),
                proxy_url: (!matches!(mode, ProxyMode::Hosts))
                    .then(|| watt_core::terminal_proxy::proxy_url(listen_ip, forward_proxy_port)),
                no_proxy: watt_core::terminal_proxy::default_no_proxy(),
                ca_pem: ca_pem.exists().then_some(ca_pem),
            }
        });

        // 证书操作（UAC/钥匙串对话框）期间不启动引擎；锁顺序与命令层一致：cert → engine
        let _cert_guard = self
            .cert_lock
            .try_lock()
            .map_err(|_| "证书操作进行中，请稍后重试".to_string())?;
        let mut engine = self.engine.lock().await;
        let ca: Arc<CaCertificate> = self.ca.read().await.clone();

        let config = EngineConfig {
            mode,
            listen_ip,
            https_port,
            http_port,
            forward_proxy_port,
            socks5_port: if settings.socks5_proxy_enable {
                Some(if settings.socks5_proxy_port == 0 {
                    watt_config::constants::DEFAULT_SOCKS5_PROXY_PORT
                } else {
                    settings.socks5_proxy_port
                })
            } else {
                None
            },
            enable_http_to_https: settings.enable_http_proxy_to_https,
            only_enable_proxy_script: false,
            is_only_work_steam_browser: false,
            two_level_agent: settings.two_level_agent,
            dns: DnsConfig {
                resolver_servers: watt_dns::parse_server_list(&settings.dns.resolver_servers),
                master_dns: settings.dns.master_dns,
                use_doh: settings.dns.use_doh,
                custom_doh_address: settings.dns.custom_doh_address,
                before_dns_check: settings.dns.before_dns_check,
                prefer_public_dns: false,
                strict: false,
            },
            server_side_proxy_token: None,
            rules,
            scripts: Vec::new(),
            ca,
            hosts_path: None,
            // 托盘启动沿用 P2 默认关（不落盘、不裁剪）；如需开启经 engine_start 参数
            probe_cache_path: None,
            probe_cache_persist: false,
            probe_top_k: None,
            terminal_proxy,
        };

        engine.start(config).await.map_err(|e| e.to_string())?;
        Ok(state_dto(&engine))
    }

    /// 切换加速（托盘菜单）：运行中 → 停止；否则按保存的设置启动。
    ///
    /// 无论成功失败都会广播引擎状态（失败时引擎可能已进入 Error 态，面板/托盘需同步）。
    pub async fn toggle_accelerate(&self) -> Result<EngineStateDto, String> {
        let is_running = {
            let engine = self.engine.lock().await;
            matches!(engine.state(), EngineState::Running { .. })
        };

        let outcome = if is_running {
            let mut engine = self.engine.lock().await;
            match engine.stop().await {
                Ok(_) => Ok(state_dto(&engine)),
                Err(e) => Err(e.to_string()),
            }
        } else {
            self.start_engine_from_settings().await
        };

        self.events.notify_engine_state();
        outcome
    }

    /// 停止引擎并兜底还原终端代理（进程退出 / 更新安装前共用）。
    ///
    /// 要求：hosts 标记块、系统代理/PAC、终端代理环境变量三者全部还原，
    /// 否则安装器接管退出后重启会留下「域名指向 127.0.0.1 但无人监听 443」的黑洞。
    pub async fn shutdown_engine(&self) {
        let settings = watt_config::settings::load_proxy_settings_in(&self.settings_dir())
            .unwrap_or_default();
        // 与引擎启动时的端口归一保持一致（0 → 默认端口），否则兜底清理匹配不到真实代理地址
        let port = if settings.system_proxy_port == 0 {
            watt_config::constants::DEFAULT_HTTP_PROXY_PORT
        } else {
            settings.system_proxy_port
        };
        let listen_ip = settings
            .system_proxy_ip
            .as_deref()
            .and_then(|s| s.parse().ok());

        {
            let mut engine = self.engine.lock().await;
            engine.shutdown(None, &[port], listen_ip).await;
        }
        // shutdown 在引擎非运行态时不会走 stop()，终端代理环境变量需单独还原
        let tp_backup = self
            .data_dir
            .join("Settings")
            .join("TerminalProxyEnv.backup.json");
        if watt_core::terminal_proxy::is_enabled(&tp_backup) {
            if let Err(e) = watt_core::terminal_proxy::disable(&tp_backup) {
                tracing::warn!("还原终端代理环境变量失败: {e}");
            }
        }
        self.events.notify_engine_state();
    }
}
