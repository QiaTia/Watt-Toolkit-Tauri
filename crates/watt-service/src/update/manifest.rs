//! `latest.json` 更新清单解析与目标平台选择（与 Tauri updater 清单格式兼容）。
//!
//! 支持两种形态：
//! - 静态清单：`platforms` 映射按 `{os}-{arch}-{bundle}` / `{os}-{arch}` 取当前平台
//! - 动态清单（服务端自行解析平台）：顶层直接给 `url` + `signature`

use std::collections::HashMap;

use semver::Version;
use serde::Deserialize;
use url::Url;

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ManifestPlatform {
    pub url: String,
    pub signature: String,
}

#[derive(Debug, Clone, Deserialize)]
struct RawManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: Option<HashMap<String, ManifestPlatform>>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
}

/// 当前运行平台在清单中查找用的目标信息
#[derive(Debug, Clone, Copy)]
pub(super) struct TargetSpec<'a> {
    pub os: &'a str,
    pub arch: &'a str,
    /// 安装包形态（Windows=`nsis`、macOS=`app`）；无对应形态时为空
    pub bundle: Option<&'a str>,
}

impl TargetSpec<'static> {
    /// 当前编译目标（与 Tauri updater 的 `{os}-{arch}` 命名保持一致）
    pub(super) fn current() -> Self {
        let os = if cfg!(target_os = "windows") {
            "windows"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else {
            std::env::consts::OS
        };
        let bundle = if cfg!(target_os = "windows") {
            Some("nsis")
        } else if cfg!(target_os = "macos") {
            Some("app")
        } else {
            None
        };
        Self {
            os,
            arch: std::env::consts::ARCH,
            bundle,
        }
    }
}

impl TargetSpec<'_> {
    /// 按优先级列出候选键：`{os}-{arch}-{bundle}` → `{os}-{arch}`
    fn keys(&self) -> Vec<String> {
        let mut keys = Vec::with_capacity(2);
        if let Some(bundle) = self.bundle {
            keys.push(format!("{}-{}-{}", self.os, self.arch, bundle));
        }
        keys.push(format!("{}-{}", self.os, self.arch));
        keys
    }
}

/// 解析后的更新清单
#[derive(Debug, Clone)]
pub(super) struct UpdateManifest {
    version: Version,
    notes: Option<String>,
    date: Option<String>,
    platforms: Option<HashMap<String, ManifestPlatform>>,
    dynamic: Option<ManifestPlatform>,
}

impl UpdateManifest {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, String> {
        let raw: RawManifest =
            serde_json::from_slice(bytes).map_err(|e| format!("更新清单解析失败: {e}"))?;
        let version = parse_version(&raw.version)?;
        let dynamic = match (raw.url, raw.signature) {
            (Some(url), Some(signature)) if !url.trim().is_empty() => {
                Some(ManifestPlatform { url, signature })
            }
            _ => None,
        };
        if raw.platforms.is_none() && dynamic.is_none() {
            return Err("更新清单缺少 platforms 或 url/signature".to_string());
        }
        Ok(Self {
            version,
            notes: raw.notes,
            date: raw.pub_date,
            platforms: raw.platforms,
            dynamic,
        })
    }

    pub(super) fn version(&self) -> &Version {
        &self.version
    }

    pub(super) fn notes(&self) -> Option<&str> {
        self.notes.as_deref()
    }

    pub(super) fn date(&self) -> Option<&str> {
        self.date.as_deref()
    }

    pub(super) fn is_newer_than(&self, current: &Version) -> bool {
        self.version > *current
    }

    /// 选出当前平台对应的下载项，并校验下载地址是合法 URL
    pub(super) fn select_platform(&self, target: &TargetSpec<'_>) -> Result<(Url, String), String> {
        let platform = if let Some(platforms) = &self.platforms {
            target
                .keys()
                .into_iter()
                .find_map(|key| platforms.get(&key).cloned())
                // 静态表缺当前平台键时回退顶层动态 url/signature（自建清单可能混用两者）
                .or_else(|| self.dynamic.clone())
                .ok_or_else(|| {
                    format!(
                        "更新清单未包含当前平台（{}）的安装包",
                        target.keys().join(" / ")
                    )
                })?
        } else if let Some(dynamic) = &self.dynamic {
            dynamic.clone()
        } else {
            return Err("更新清单缺少下载地址".to_string());
        };
        let url = Url::parse(platform.url.trim())
            .map_err(|e| format!("更新包下载地址非法（{}）: {e}", platform.url))?;
        if platform.signature.trim().is_empty() {
            return Err("更新清单缺少安装包签名".to_string());
        }
        Ok((url, platform.signature))
    }
}

pub(super) fn parse_version(raw: &str) -> Result<Version, String> {
    let trimmed = raw.trim();
    Version::parse(trimmed)
        .or_else(|_| Version::parse(trimmed.trim_start_matches('v')))
        .map_err(|e| format!("更新清单版本号非法（{raw}）: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn static_manifest(version: &str) -> Vec<u8> {
        let json = format!(
            r#"{{
                "version": "{version}",
                "notes": "fixes",
                "pub_date": "2026-12-29T00:00:00Z",
                "platforms": {{
                    "windows-x86_64": {{"url": "https://example.invalid/win-generic.exe", "signature": "sig-generic"}},
                    "windows-x86_64-nsis": {{"url": "https://example.invalid/win-nsis.exe", "signature": "sig-nsis"}},
                    "darwin-aarch64": {{"url": "https://example.invalid/mac.tar.gz", "signature": "sig-mac"}},
                    "linux-x86_64": {{"url": "https://example.invalid/linux.AppImage", "signature": "sig-linux"}}
                }}
            }}"#
        );
        json.into_bytes()
    }

    #[test]
    fn selects_platform_with_bundle_priority() {
        let manifest = UpdateManifest::parse(&static_manifest("0.7.0")).unwrap();
        let win = TargetSpec {
            os: "windows",
            arch: "x86_64",
            bundle: Some("nsis"),
        };
        let (url, sig) = manifest.select_platform(&win).unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/win-nsis.exe");
        assert_eq!(sig, "sig-nsis");

        // 清单没有带 bundle 后缀的键时回退 `{os}-{arch}`
        let json = br#"{"version":"0.7.0","platforms":{"windows-x86_64":{"url":"https://example.invalid/win.exe","signature":"sig"}}}"#;
        let manifest = UpdateManifest::parse(json).unwrap();
        let (url, sig) = manifest.select_platform(&win).unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/win.exe");
        assert_eq!(sig, "sig");
    }

    #[test]
    fn selects_macos_and_linux_targets() {
        let manifest = UpdateManifest::parse(&static_manifest("0.7.0")).unwrap();
        let mac = TargetSpec {
            os: "darwin",
            arch: "aarch64",
            bundle: Some("app"),
        };
        assert_eq!(
            manifest.select_platform(&mac).unwrap().0.as_str(),
            "https://example.invalid/mac.tar.gz"
        );
        let linux = TargetSpec {
            os: "linux",
            arch: "x86_64",
            bundle: None,
        };
        assert_eq!(
            manifest.select_platform(&linux).unwrap().0.as_str(),
            "https://example.invalid/linux.AppImage"
        );
    }

    #[test]
    fn missing_target_platform_is_error() {
        let manifest = UpdateManifest::parse(&static_manifest("0.7.0")).unwrap();
        let other = TargetSpec {
            os: "windows",
            arch: "aarch64",
            bundle: Some("nsis"),
        };
        let err = manifest.select_platform(&other).unwrap_err();
        assert!(err.contains("未包含当前平台"), "错误信息不符: {err}");
    }

    #[test]
    fn dynamic_manifest_uses_top_level_url_and_signature() {
        let json = br#"{"version":"0.8.0","notes":"n","pub_date":"2026-01-01T00:00:00Z","url":"https://example.invalid/dynamic.exe","signature":"sig-dyn"}"#;
        let manifest = UpdateManifest::parse(json).unwrap();
        let target = TargetSpec {
            os: "windows",
            arch: "x86_64",
            bundle: Some("nsis"),
        };
        let (url, sig) = manifest.select_platform(&target).unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/dynamic.exe");
        assert_eq!(sig, "sig-dyn");
        assert_eq!(manifest.notes(), Some("n"));
        assert_eq!(manifest.date(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn falls_back_to_dynamic_when_platform_key_missing() {
        let json = br#"{
            "version":"0.8.0",
            "url":"https://example.invalid/dynamic.exe",
            "signature":"sig-dyn",
            "platforms":{
                "linux-x86_64":{"url":"https://example.invalid/linux","signature":"sig-linux"}
            }
        }"#;
        let manifest = UpdateManifest::parse(json).unwrap();
        let win = TargetSpec {
            os: "windows",
            arch: "x86_64",
            bundle: Some("nsis"),
        };
        let (url, sig) = manifest.select_platform(&win).unwrap();
        assert_eq!(url.as_str(), "https://example.invalid/dynamic.exe");
        assert_eq!(sig, "sig-dyn");
    }

    #[test]
    fn version_comparison_is_semver_based() {
        let current = parse_version("0.6.0").unwrap();
        let newer = UpdateManifest::parse(&static_manifest("0.7.0")).unwrap();
        assert!(newer.is_newer_than(&current));
        let same = UpdateManifest::parse(&static_manifest("0.6.0")).unwrap();
        assert!(!same.is_newer_than(&current));
        let older = UpdateManifest::parse(&static_manifest("v0.5.9")).unwrap();
        assert!(!older.is_newer_than(&current));
        assert_eq!(older.version().to_string(), "0.5.9");
    }

    #[test]
    fn rejects_invalid_manifest_shapes() {
        assert!(UpdateManifest::parse(b"not json").is_err());
        assert!(UpdateManifest::parse(br#"{"version":"not-semver","platforms":{}}"#).is_err());
        assert!(UpdateManifest::parse(br#"{"version":"0.7.0"}"#).is_err());
        let no_url = br#"{"version":"0.7.0","platforms":{"windows-x86_64":{"url":"::not-a-url::","signature":"s"}}}"#;
        let manifest = UpdateManifest::parse(no_url).unwrap();
        let target = TargetSpec {
            os: "windows",
            arch: "x86_64",
            bundle: None,
        };
        assert!(manifest.select_platform(&target).is_err());
    }
}
