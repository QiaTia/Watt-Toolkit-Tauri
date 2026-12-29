//! 更新相关的宿主无关部分：更新设置读写、更新源校验、外链校验、Gatekeeper 脚本、DTO。
//!
//! 注意：`update_check` / `update_install` 目前仍由 Tauri 壳实现（依赖 `tauri-plugin-updater`），
//! M5 自研 updater 时会把下载/验签/安装一并下沉到这里。

use serde::Serialize;
use url::Url;

use crate::state::AppServices;

/// 检查结果：只回传元信息，不持有 Update（安装时会重新取一次，状态无残留）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfoDto {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub body: Option<String>,
    /// 实际命中的更新源（安装时优先复用，避免重新猜一遍）
    pub endpoint: Option<String>,
}

/// 解析并校验更新源地址（远程强制 HTTPS，仅本机回环允许 http 便于测试）
pub fn parse_endpoint(raw: &str) -> Result<Url, String> {
    let url: Url = raw
        .trim()
        .parse()
        .map_err(|e| format!("更新源地址非法: {e}"))?;
    // 远程源强制 HTTPS：latest.json 若走 http 可被中间人篡改（降级 / 喂旧版本）。
    // 安装包本身有 minisign 校验，但清单完整性仍需 TLS 保障。仅本机回环允许 http 便于测试。
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        _ => Err("更新源必须是 HTTPS 链接（仅本机回环地址允许 http 用于测试）".to_string()),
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
}
