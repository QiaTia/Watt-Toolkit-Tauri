//! 更新相关的宿主无关实现：更新设置读写、更新源校验、检查更新、下载验签与平台安装。
//!
//! 自研 updater（M5，D3）与既有 Tauri `latest.json` + minisign 契约兼容：
//! - **多源顺序回退**（对齐原 Tauri 壳逻辑）：自定义源 → 自定义源+引擎代理 → 官方源 →
//!   官方源+引擎代理；仅在引擎运行且非 Hosts 模式时追加代理候选（Hosts 模式不监听正向代理端口）。
//! - **清单 URL 强制 HTTPS**（仅本机回环允许 http 便于测试）；安装包下载地址同样要求 HTTPS。
//! - **minisign 验签**：与 `tauri-plugin-updater` 相同的外层 base64 解码 + trusted comment
//!   版本绑定校验；验签失败绝不安装。
//! - **下载期间不停引擎**（System/PAC 模式可走加速链路）；下载并验签完成后、安装前才
//!   `shutdown_engine()` 还原 hosts / 系统代理 / 终端代理，避免退出后留下全网黑洞。

use std::time::{Duration, Instant};

use futures::StreamExt as _;
use serde::Serialize;
use url::Url;

use crate::events::{EventBus, UpdateProgress};
use crate::state::AppServices;

mod install;
mod manifest;
mod verify;

pub use verify::{verify_package_signature, UPDATE_PUBKEY};

/// 平台安装完成后宿主需要执行的动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    /// Windows：安装器已拉起，宿主应立即退出，由安装器接管替换并重启。
    ExitForInstaller,
    /// macOS：`.app` 已替换完成，宿主应重启自身以运行新版本。
    Relaunch,
}

/// 官方更新源（与 `src-tauri/tauri.conf.json` 的 `plugins.updater.endpoints` 一致）。
pub const OFFICIAL_UPDATE_ENDPOINT: &str =
    "https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/latest/download/latest.json";

/// 单次探测超时：GitHub 直连较慢，镜像通常更快
const DEFAULT_TIMEOUT_SECS: u64 = 8;
const CUSTOM_TIMEOUT_SECS: u64 = 6;
/// 更新包体积上限，防止异常清单/服务端返回超大文件打爆内存
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;
/// 是否强制签名 trusted comment 携带 `version:`。
/// 与 Tauri 插件默认一致为 false（兼容历史未带版本签名）；一旦携带则必须与清单版本一致。
const REQUIRE_SIGNED_VERSION: bool = false;

/// 检查结果：只回传元信息，不持有 Update（安装时会重新取一次，状态无残留）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfoDto {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub body: Option<String>,
    /// 实际命中的更新源（安装时优先复用，避免重新猜一遍）；官方源为 None
    pub endpoint: Option<String>,
}

fn is_secure_url(url: &Url) -> bool {
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    match url.scheme() {
        "https" => true,
        "http" if loopback => true,
        _ => false,
    }
}

/// 解析并校验更新源地址（远程强制 HTTPS，仅本机回环允许 http 便于测试）
pub fn parse_endpoint(raw: &str) -> Result<Url, String> {
    let url: Url = raw
        .trim()
        .parse()
        .map_err(|e| format!("更新源地址非法: {e}"))?;
    // 远程源强制 HTTPS：latest.json 若走 http 可被中间人篡改（降级 / 喂旧版本）。
    // 安装包本身有 minisign 校验，但清单完整性仍需 TLS 保障。仅本机回环允许 http 便于测试。
    if is_secure_url(&url) {
        Ok(url)
    } else {
        Err("更新源必须是 HTTPS 链接（仅本机回环地址允许 http 用于测试）".to_string())
    }
}

/// 校验外链：只允许 http(s)（供宿主的「用系统浏览器打开」命令调用）
pub fn validate_external_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|e| format!("链接非法: {e}"))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err("只允许打开 http(s) 链接".to_string());
    }
    Ok(parsed)
}

/// 更新源候选（`reported` 为 None 表示官方源，返回前端时显示「官方 GitHub」）
#[derive(Clone, Debug)]
struct Candidate {
    endpoint: Url,
    reported: Option<String>,
    use_proxy: bool,
    timeout: Duration,
}

impl Candidate {
    fn expanded_url(&self, current_version: &str) -> Result<Url, String> {
        let target = manifest::TargetSpec::current();
        let installer = target.bundle.unwrap_or("unknown");
        let encoded_version = current_version.replace('+', "%2B");
        // 与 Tauri 一致：同时替换 URL 编码后的 {{...}} 与字面量 {{...}}
        let raw = self
            .endpoint
            .as_str()
            .replace("%7B%7Bcurrent_version%7D%7D", &encoded_version)
            .replace("%7B%7Btarget%7D%7D", target.os)
            .replace("%7B%7Barch%7D%7D", target.arch)
            .replace("%7B%7Bbundle_type%7D%7D", installer)
            .replace("{{current_version}}", &encoded_version)
            .replace("{{target}}", target.os)
            .replace("{{arch}}", target.arch)
            .replace("{{bundle_type}}", installer);
        let url = Url::parse(&raw).map_err(|e| format!("更新源地址非法（{raw}）: {e}"))?;
        if !is_secure_url(&url) {
            return Err("更新源必须是 HTTPS 链接（仅本机回环地址允许 http 用于测试）".to_string());
        }
        Ok(url)
    }
}

fn current_version() -> semver::Version {
    manifest::parse_version(env!("CARGO_PKG_VERSION")).expect("crate 版本号应为合法 semver")
}

fn current_version_string() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn engine_proxy_url(services: &AppServices) -> Option<Url> {
    let settings = watt_config::settings::load_proxy_settings_in(&services.settings_dir()).ok()?;
    let port = if settings.system_proxy_port == 0 {
        watt_config::constants::DEFAULT_HTTP_PROXY_PORT
    } else {
        settings.system_proxy_port
    };
    format!("http://127.0.0.1:{port}").parse().ok()
}

/// 组装候选源：自定义源 → 自定义源+代理 → 官方源 → 官方源+代理。
fn candidates(custom: Option<&str>, use_proxy: bool) -> Vec<Candidate> {
    let mut list = Vec::new();
    let custom_url = custom.and_then(|s| {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        match parse_endpoint(s) {
            Ok(url) => Some(url),
            Err(e) => {
                tracing::warn!("自定义更新源无效，忽略并回退官方源: {e}");
                None
            }
        }
    });
    if let Some(url) = custom_url.clone() {
        list.push(Candidate {
            reported: Some(url.to_string()),
            endpoint: url,
            use_proxy: false,
            timeout: Duration::from_secs(CUSTOM_TIMEOUT_SECS),
        });
    }
    if use_proxy {
        if let Some(url) = custom_url {
            list.push(Candidate {
                reported: Some(url.to_string()),
                endpoint: url,
                use_proxy: true,
                timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            });
        }
    }
    let official = Url::parse(OFFICIAL_UPDATE_ENDPOINT).expect("官方更新源 URL 常量非法");
    list.push(Candidate {
        endpoint: official.clone(),
        reported: None,
        use_proxy: false,
        timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
    });
    if use_proxy {
        list.push(Candidate {
            endpoint: official,
            reported: None,
            use_proxy: true,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        });
    }
    list
}

/// 引擎是否可作为更新请求的出口代理：运行中且模式不是 Hosts
async fn can_use_engine_proxy(services: &AppServices) -> bool {
    let engine = services.engine.lock().await;
    match engine.state() {
        watt_core::engine::EngineState::Running { mode, .. } => {
            !matches!(mode, watt_config::ProxyMode::Hosts)
        }
        _ => false,
    }
}

fn build_client(timeout: Option<Duration>, proxy: Option<&Url>) -> Result<reqwest::Client, String> {
    // rustls-no-provider 不会自动安装 crypto provider（进程级全局、幂等）
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder =
        reqwest::Client::builder().user_agent(concat!("WattToolkit/", env!("CARGO_PKG_VERSION")));
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    match proxy {
        Some(url) => {
            let proxy =
                reqwest::Proxy::all(url.as_str()).map_err(|e| format!("代理配置无效: {e}"))?;
            builder = builder.proxy(proxy);
        }
        None => {
            // 显式 no_proxy：避免继承系统代理（系统代理可能正指向本引擎的转发端口，
            // 引擎没跑时请求会直接失败）
            builder = builder.no_proxy();
        }
    }
    builder
        .build()
        .map_err(|e| format!("更新器客户端初始化失败: {e}"))
}

/// 从已命中的清单中取出的可安装更新
#[derive(Debug, Clone)]
struct ResolvedUpdate {
    version: String,
    date: Option<String>,
    body: Option<String>,
    download_url: Url,
    signature: String,
    reported_endpoint: Option<String>,
    /// None = 直连（no_proxy）；Some = 经引擎代理
    proxy: Option<Url>,
}

/// 请求单个候选源：204 / 版本不高于当前 → Ok(None)（停止尝试后续源）；
/// 请求/解析/目标平台缺失 → Err（继续尝试下一个候选源）；发现新版本 → Ok(Some)。
async fn fetch_release(
    candidate: &Candidate,
    proxy: Option<&Url>,
    current: &semver::Version,
) -> Result<Option<ResolvedUpdate>, String> {
    let url = candidate.expanded_url(&current.to_string())?;
    let candidate_proxy = if candidate.use_proxy { proxy } else { None };
    let client = build_client(Some(candidate.timeout), candidate_proxy)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("请求更新源失败: {e}"))?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!("更新源返回 HTTP {}", response.status()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("读取更新清单失败: {e}"))?;
    let update = manifest::UpdateManifest::parse(&bytes)?;
    if !update.is_newer_than(current) {
        return Ok(None);
    }
    let target = manifest::TargetSpec::current();
    let (download_url, signature) = update.select_platform(&target)?;
    if !is_secure_url(&download_url) {
        return Err(
            "更新包下载地址必须是 HTTPS 链接（仅本机回环地址允许 http 用于测试）".to_string(),
        );
    }
    Ok(Some(ResolvedUpdate {
        version: update.version().to_string(),
        date: update.date().map(str::to_owned),
        body: update.notes().map(str::to_owned),
        download_url,
        signature,
        reported_endpoint: candidate.reported.clone(),
        proxy: candidate_proxy.cloned(),
    }))
}

/// 按候选顺序逐个尝试，首个有效清单决定结果（与 Tauri 多源回退语义一致）。
async fn find_update_in_candidates(
    candidates: &[Candidate],
    proxy: Option<&Url>,
    current: &semver::Version,
) -> Result<Option<ResolvedUpdate>, String> {
    let mut last_err: Option<String> = None;
    for candidate in candidates {
        let label = candidate
            .reported
            .as_deref()
            .unwrap_or(OFFICIAL_UPDATE_ENDPOINT);
        match fetch_release(candidate, proxy, current).await {
            Ok(Some(release)) => {
                tracing::info!(
                    version = %release.version,
                    endpoint = label,
                    via_proxy = candidate.use_proxy,
                    "发现新版本"
                );
                return Ok(Some(release));
            }
            Ok(None) => return Ok(None),
            Err(e) => {
                tracing::warn!(
                    endpoint = label,
                    via_proxy = candidate.use_proxy,
                    error = %e,
                    "更新源不可用"
                );
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| "没有可用的更新源".to_string()))
}

fn resolve_custom_endpoint(services: &AppServices, endpoint: Option<&str>) -> Option<String> {
    match endpoint {
        Some(v) => Some(v.to_string()),
        None => services.update_get_settings().ok().and_then(|s| s.endpoint),
    }
}

async fn resolve_update(
    services: &AppServices,
    custom: Option<&str>,
) -> Result<Option<ResolvedUpdate>, String> {
    let use_proxy = can_use_engine_proxy(services).await;
    let proxy = if use_proxy {
        engine_proxy_url(services)
    } else {
        None
    };
    let list = candidates(custom, proxy.is_some());
    let current = current_version();
    find_update_in_candidates(&list, proxy.as_ref(), &current).await
}

/// 流式下载更新包并做 minisign 验签；进度经事件总线广播（100ms 节流）。
#[allow(clippy::too_many_arguments)]
async fn download_and_verify_with(
    events: &EventBus,
    url: &Url,
    signature_b64: &str,
    announced_version: &str,
    proxy: Option<&Url>,
    pubkey_b64: &str,
    require_signed_version: bool,
) -> Result<Vec<u8>, String> {
    if !is_secure_url(url) {
        return Err(
            "更新包下载地址必须是 HTTPS 链接（仅本机回环地址允许 http 用于测试）".to_string(),
        );
    }
    // 下载不设总超时（大文件可能较慢）；清单探测才用短超时
    let client = build_client(None, proxy)?;
    let response = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|e| format!("下载更新包失败: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("下载更新包失败: HTTP {status}"));
    }
    if !is_secure_url(response.url()) {
        return Err("更新包下载被重定向到非 HTTPS 地址，已中止".to_string());
    }

    let total = response.content_length();
    if let Some(len) = total {
        if len > MAX_UPDATE_BYTES {
            return Err(format!(
                "更新包过大（{len} 字节，上限 {MAX_UPDATE_BYTES} 字节）"
            ));
        }
    }
    let mut buffer: Vec<u8> = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut downloaded: u64 = 0;
    let start = Instant::now();
    let mut last_emit_ms: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("下载更新包失败: {e}"))?;
        downloaded += chunk.len() as u64;
        if downloaded > MAX_UPDATE_BYTES {
            return Err(format!("更新包超过 {MAX_UPDATE_BYTES} 字节上限，已中止"));
        }
        buffer.extend_from_slice(&chunk);
        let now = start.elapsed().as_millis() as u64;
        // 分片回调非常密集，按 100ms 节流，避免事件洪水拖慢下载
        if now.saturating_sub(last_emit_ms) >= 100 || total == Some(downloaded) {
            last_emit_ms = now;
            events.notify_update_progress(UpdateProgress {
                stage: "downloading",
                downloaded,
                total,
            });
        }
    }

    verify_package_signature(
        &buffer,
        signature_b64,
        pubkey_b64,
        announced_version,
        require_signed_version,
    )
    .map_err(|e| format!("更新包签名校验失败: {e}"))?;
    Ok(buffer)
}

async fn download_and_verify(
    services: &AppServices,
    update: &ResolvedUpdate,
) -> Result<Vec<u8>, String> {
    download_and_verify_with(
        &services.events,
        &update.download_url,
        &update.signature,
        &update.version,
        update.proxy.as_ref(),
        UPDATE_PUBKEY,
        REQUIRE_SIGNED_VERSION,
    )
    .await
}

impl AppServices {
    /// 读取更新设置
    pub fn update_get_settings(&self) -> Result<watt_config::settings::UpdateSettings, String> {
        watt_config::settings::load_update_settings_in(&self.settings_dir())
            .map_err(|e| e.to_string())
    }

    /// 保存更新设置（校验自定义源格式，避免写入一个永远失败的地址）
    pub fn update_save_settings(
        &self,
        settings: watt_config::settings::UpdateSettings,
    ) -> Result<(), String> {
        if let Some(endpoint) = settings.endpoint.as_deref() {
            let endpoint = endpoint.trim();
            if !endpoint.is_empty() {
                parse_endpoint(endpoint)?;
            }
        }
        watt_config::settings::save_update_settings_in(&self.settings_dir(), &settings)
            .map_err(|e| e.to_string())
    }

    /// 检查更新。`endpoint` 为空 = 使用设置里的自定义源 / 官方源。
    pub async fn update_check(
        &self,
        endpoint: Option<&str>,
    ) -> Result<Option<UpdateInfoDto>, String> {
        let custom = resolve_custom_endpoint(self, endpoint);
        match resolve_update(self, custom.as_deref()).await? {
            None => Ok(None),
            Some(update) => Ok(Some(UpdateInfoDto {
                version: update.version,
                current_version: current_version_string(),
                date: update.date,
                body: update.body,
                endpoint: update.reported_endpoint,
            })),
        }
    }

    /// 下载并安装更新。
    ///
    /// 流程：重检更新源 → 校验 `expected_version` 防止版本漂移 → 下载并验签
    /// → **停引擎还原 hosts/代理** → 启动平台安装器（Windows 返回 `ExitForInstaller`，
    /// macOS 替换 bundle 后返回 `Relaunch`，由宿主决定退出/重启）。
    pub async fn update_install(
        &self,
        endpoint: Option<&str>,
        expected_version: Option<&str>,
    ) -> Result<UpdateAction, String> {
        let custom = resolve_custom_endpoint(self, endpoint);
        let Some(update) = resolve_update(self, custom.as_deref()).await? else {
            return Err("没有可用的新版本".to_string());
        };
        // 版本一致性：检查与安装之间若发布了更高版本，避免静默装到与弹窗展示不同的版本
        if let Some(expected) = expected_version {
            if update.version != expected {
                return Err(format!(
                    "更新版本已变化（{expected} → {}），请重新检查更新",
                    update.version
                ));
            }
        }

        // 1) 先下载更新包：此时引擎仍在运行，System/PAC 模式下下载走加速链路。
        //    不能在下载前停引擎——需要代理才能访问 GitHub 的网络会直接下载失败。
        let bytes = download_and_verify(self, &update).await?;

        // 2) 下载完成且验签通过后、安装前才停引擎：hosts / 系统代理 / 终端代理必须全部还原，
        //    否则安装器接管退出后重启会留下「域名指向 127.0.0.1 但无人监听 443」的黑洞。
        self.shutdown_engine().await;

        self.events.notify_update_progress(UpdateProgress {
            stage: "installing",
            downloaded: bytes.len() as u64,
            total: None,
        });

        // 3) 平台安装
        install::install_package(&bytes, &update.version)
    }
}

/// 把任意路径安全嵌进「用户粘贴到终端」的 POSIX 命令。
///
/// 不能用双引号：`"` 内的 `$`、反引号、`\` 仍会被展开，而应用安装路径由用户
/// 决定（可含空格、引号、`$(...)`）。单引号内一切都是字面量，只需闭合转义。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn posix_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// macOS Gatekeeper 绕过脚本：清除 .app 的隔离扩展属性（quarantine）。
///
/// 未签名 / 未公证的应用经自动更新替换后，首次打开可能被 Gatekeeper 拦截
/// （「已损坏」/「无法验证开发者」）。把此脚本复制到「终端」运行即可放行。
/// 路径取自当前可执行文件向上回溯到的 .app bundle，安装到非默认位置也准确。
/// 非 macOS 返回空串（前端按平台决定是否展示）。
pub fn update_gatekeeper_script() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位应用路径: {e}"))?;
        // current_exe 形如 /Applications/Watt Toolkit.app/Contents/MacOS/Watt Toolkit，
        // 向上回溯到 .app bundle 根目录
        let mut cur = exe.as_path();
        let bundle = loop {
            if cur.extension().and_then(|e| e.to_str()) == Some("app") {
                break cur;
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break cur,
            }
        };
        let path = bundle.to_string_lossy();
        // 该命令由用户手动粘贴执行（带 sudo），路径必须按 shell 字面量处理：
        // 安装位置在用户手里，含 `"` 或 `$()` 时双引号包裹会变成命令执行。
        Ok(format!("sudo xattr -cr {}", posix_quote(&path)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    use base64::Engine as _;
    use watt_cert::ca::CaCertificate;
    use watt_core::engine::ProxyEngine;

    use crate::events::EventBus;
    use crate::migrate::MigrationReport;

    #[test]
    fn endpoint_must_be_https_except_loopback() {
        assert!(parse_endpoint("https://ghproxy.example.com/latest.json").is_ok());
        assert!(parse_endpoint("http://127.0.0.1:8080/latest.json").is_ok());
        assert!(parse_endpoint("http://example.com/latest.json").is_err());
        assert!(parse_endpoint("").is_err());
    }

    #[test]
    fn external_url_only_http_or_https() {
        assert!(validate_external_url("https://github.com/x/y").is_ok());
        assert!(validate_external_url("http://example.com").is_ok());
        assert!(validate_external_url("file:///C:/Windows").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
    }

    /* ===================== 候选源与配置 ===================== */

    #[test]
    fn candidates_order_custom_then_official_with_optional_proxy() {
        let custom = "https://mirror.example/latest.json";
        let direct = candidates(Some(custom), false);
        assert_eq!(direct.len(), 2);
        assert_eq!(direct[0].endpoint.as_str(), custom);
        assert_eq!(direct[0].reported.as_deref(), Some(custom));
        assert!(!direct[0].use_proxy);
        assert_eq!(direct[0].timeout, Duration::from_secs(CUSTOM_TIMEOUT_SECS));
        assert_eq!(direct[1].endpoint.as_str(), OFFICIAL_UPDATE_ENDPOINT);
        assert!(direct[1].reported.is_none());
        assert!(!direct[1].use_proxy);

        let via = candidates(Some(custom), true);
        assert_eq!(via.len(), 4);
        assert_eq!(via[0].endpoint.as_str(), custom);
        assert!(!via[0].use_proxy);
        assert_eq!(via[1].endpoint.as_str(), custom);
        assert!(via[1].use_proxy);
        assert_eq!(via[1].timeout, Duration::from_secs(DEFAULT_TIMEOUT_SECS));
        assert_eq!(via[2].endpoint.as_str(), OFFICIAL_UPDATE_ENDPOINT);
        assert!(!via[2].use_proxy);
        assert_eq!(via[3].endpoint.as_str(), OFFICIAL_UPDATE_ENDPOINT);
        assert!(via[3].use_proxy);
    }

    #[test]
    fn invalid_custom_endpoint_falls_back_to_official_only() {
        let list = candidates(Some("http://example.com/latest.json"), false);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].endpoint.as_str(), OFFICIAL_UPDATE_ENDPOINT);
        assert!(list[0].reported.is_none());
        assert_eq!(candidates(Some("   "), false).len(), 1);
        assert_eq!(candidates(None, false).len(), 1);
    }

    #[test]
    fn candidate_expands_url_templates() {
        let candidate = Candidate {
            endpoint: Url::parse(
                "https://example.com/{{target}}/{{arch}}/{{current_version}}/{{bundle_type}}/latest.json",
            )
            .unwrap(),
            reported: None,
            use_proxy: false,
            timeout: Duration::from_secs(1),
        };
        let target = manifest::TargetSpec::current();
        let expected = format!(
            "https://example.com/{}/{}/{}/{}/latest.json",
            target.os,
            target.arch,
            current_version_string(),
            target.bundle.unwrap_or("unknown")
        );
        assert_eq!(
            candidate
                .expanded_url(&current_version_string())
                .unwrap()
                .as_str(),
            expected.as_str()
        );
    }

    /* ===================== 本地 HTTP 测试服务 ===================== */

    struct TestServer {
        base: String,
        hits: Arc<AtomicUsize>,
    }

    async fn spawn_server(routes: Vec<(&'static str, u16, Vec<u8>)>) -> TestServer {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定本地测试端口失败");
        let addr = listener.local_addr().expect("读取本地测试地址失败");
        let hits = Arc::new(AtomicUsize::new(0));
        let routes: Arc<Vec<(String, u16, Vec<u8>)>> = Arc::new(
            routes
                .into_iter()
                .map(|(path, status, body)| (path.to_string(), status, body))
                .collect(),
        );
        let hits_bg = Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let hits = Arc::clone(&hits_bg);
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let path = path.split('?').next().unwrap_or(path);
                    hits.fetch_add(1, Ordering::SeqCst);
                    let found = routes.iter().find(|(p, _, _)| p == path);
                    let (status, body): (u16, &[u8]) = match found {
                        Some((_, status, body)) => (*status, body.as_slice()),
                        None => (404, b"not found".as_slice()),
                    };
                    let reason = match status {
                        200 => "OK",
                        204 => "No Content",
                        404 => "Not Found",
                        500 => "Internal Server Error",
                        _ => "OK",
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    if status != 204 {
                        let _ = socket.write_all(body).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        TestServer {
            base: format!("http://{addr}"),
            hits,
        }
    }

    fn test_services() -> (Arc<AppServices>, PathBuf) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "watt-update-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(dir.join("Settings")).expect("创建测试数据目录失败");
        let ca = CaCertificate::generate().expect("生成测试 CA 失败");
        let services = Arc::new(AppServices {
            engine: tokio::sync::Mutex::new(ProxyEngine::new()),
            ca: tokio::sync::RwLock::new(Arc::new(ca)),
            settings_lock: tokio::sync::Mutex::new(()),
            cert_lock: tokio::sync::Mutex::new(()),
            data_dir: dir.clone(),
            migration: MigrationReport::default(),
            events: EventBus::new(),
        });
        (services, dir)
    }

    fn manifest_json(version: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "notes": "release notes",
            "pub_date": "2026-12-29T00:00:00Z",
            "platforms": {
                "windows-x86_64": {"url": "https://example.invalid/pkg.exe", "signature": "sig"},
                "windows-x86_64-nsis": {"url": "https://example.invalid/pkg.exe", "signature": "sig"},
                "darwin-x86_64": {"url": "https://example.invalid/pkg.tar.gz", "signature": "sig"},
                "darwin-aarch64": {"url": "https://example.invalid/pkg.tar.gz", "signature": "sig"},
                "linux-x86_64": {"url": "https://example.invalid/pkg.AppImage", "signature": "sig"}
            }
        })
        .to_string()
        .into_bytes()
    }

    fn test_candidate(base: &str) -> Candidate {
        let url = format!("{base}/latest.json");
        Candidate {
            endpoint: Url::parse(&url).unwrap(),
            reported: Some(url),
            use_proxy: false,
            timeout: Duration::from_secs(3),
        }
    }

    /* ===================== 检查更新（本地回环） ===================== */

    #[tokio::test]
    async fn update_check_fetches_manifest_from_local_mirror() {
        let server = spawn_server(vec![("/latest.json", 200, manifest_json("99.0.0"))]).await;
        let (services, dir) = test_services();
        let url = format!("{}/latest.json", server.base);
        let info = services
            .update_check(Some(&url))
            .await
            .expect("检查更新不应失败")
            .expect("应发现新版本");
        assert_eq!(info.version, "99.0.0");
        assert_eq!(info.current_version, current_version_string());
        assert_eq!(info.date.as_deref(), Some("2026-12-29T00:00:00Z"));
        assert_eq!(info.body.as_deref(), Some("release notes"));
        assert_eq!(info.endpoint.as_deref(), Some(url.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_check_returns_none_for_no_content_and_old_version() {
        let empty = spawn_server(vec![("/latest.json", 204, Vec::new())]).await;
        let (services, dir) = test_services();
        let url = format!("{}/latest.json", empty.base);
        assert!(services
            .update_check(Some(&url))
            .await
            .expect("204 不应报错")
            .is_none());

        let old = spawn_server(vec![("/latest.json", 200, manifest_json("0.5.0"))]).await;
        let old_url = format!("{}/latest.json", old.base);
        assert!(services
            .update_check(Some(&old_url))
            .await
            .expect("旧版本清单不应报错")
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn check_falls_back_on_invalid_manifest_but_stops_on_valid_old_manifest() {
        let bad = spawn_server(vec![("/latest.json", 200, b"not json".to_vec())]).await;
        let good = spawn_server(vec![("/latest.json", 200, manifest_json("99.0.0"))]).await;
        let list = vec![test_candidate(&bad.base), test_candidate(&good.base)];
        let update = find_update_in_candidates(&list, None, &current_version())
            .await
            .expect("应回退到下一个源")
            .expect("应发现更新");
        assert_eq!(update.version, "99.0.0");
        let expected_endpoint = format!("{}/latest.json", good.base);
        assert_eq!(
            update.reported_endpoint.as_deref(),
            Some(expected_endpoint.as_str())
        );
        assert_eq!(bad.hits.load(Ordering::SeqCst), 1);
        assert_eq!(good.hits.load(Ordering::SeqCst), 1);

        // 首个源返回合法且不高于当前的清单 → 直接判定无更新，不再请求后续源
        let old = spawn_server(vec![("/latest.json", 200, manifest_json("0.5.0"))]).await;
        let later = spawn_server(vec![("/latest.json", 200, manifest_json("99.0.0"))]).await;
        let list = vec![test_candidate(&old.base), test_candidate(&later.base)];
        let result = find_update_in_candidates(&list, None, &current_version())
            .await
            .expect("合法旧清单不应报错");
        assert!(result.is_none());
        assert_eq!(old.hits.load(Ordering::SeqCst), 1);
        assert_eq!(later.hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn update_install_rejects_version_drift_before_download() {
        let server = spawn_server(vec![("/latest.json", 200, manifest_json("99.0.0"))]).await;
        let (services, dir) = test_services();
        let url = format!("{}/latest.json", server.base);
        let err = services
            .update_install(Some(&url), Some("98.0.0"))
            .await
            .expect_err("版本漂移必须拒绝");
        assert!(err.contains("更新版本已变化"), "错误信息不符: {err}");
        // 只请求了清单，未发起安装包下载
        assert_eq!(server.hits.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /* ===================== 下载与验签（本地回环） ===================== */

    const TEST_PUBKEY: &str = "untrusted comment: minisign public key: A49EF4746FA6E6D7\nRWTX5qZvdPSepDGWg2bz8n6ArQnBMwgQK1geVosorcbLzcunD+KJ+cYe";
    const TEST_SIGNATURE: &str = "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==";

    fn encode_b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    #[tokio::test]
    async fn download_verifies_signature_and_emits_progress() {
        let server = spawn_server(vec![("/payload", 200, b"test".to_vec())]).await;
        let events = EventBus::new();
        let mut rx = events.subscribe_update_progress();
        let url = Url::parse(&format!("{}/payload", server.base)).unwrap();
        let bytes = download_and_verify_with(
            &events,
            &url,
            &encode_b64(TEST_SIGNATURE),
            "2.0.0",
            None,
            &encode_b64(TEST_PUBKEY),
            true,
        )
        .await
        .expect("下载验签应成功");
        assert_eq!(bytes, b"test");
        let progress = rx.borrow_and_update().clone().expect("应收到下载进度事件");
        assert_eq!(progress.stage, "downloading");
        assert_eq!(progress.downloaded, 4);
        assert_eq!(progress.total, Some(4));

        // 篡改载荷（与签名不匹配）必须拒绝
        let tampered = spawn_server(vec![("/payload", 200, b"tesT".to_vec())]).await;
        let bad_url = Url::parse(&format!("{}/payload", tampered.base)).unwrap();
        let err = download_and_verify_with(
            &events,
            &bad_url,
            &encode_b64(TEST_SIGNATURE),
            "2.0.0",
            None,
            &encode_b64(TEST_PUBKEY),
            true,
        )
        .await
        .expect_err("篡改载荷必须被拒绝");
        assert!(err.contains("签名校验失败"), "错误信息不符: {err}");
    }

    #[tokio::test]
    async fn download_rejects_insecure_url_before_network() {
        let events = EventBus::new();
        let url = Url::parse("http://example.com/payload").unwrap();
        let err = download_and_verify_with(&events, &url, "sig", "1.0.0", None, "pub", false)
            .await
            .expect_err("非 HTTPS 地址应直接拒绝");
        assert!(err.contains("HTTPS"), "错误信息不符: {err}");
    }
}
