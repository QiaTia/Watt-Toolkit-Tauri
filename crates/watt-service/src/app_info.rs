//! 应用信息

use serde::Serialize;

use crate::state::AppServices;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// 平台（windows / macos / linux）
    pub platform: String,
    /// 数据目录
    pub data_dir: String,
}

impl AppServices {
    pub fn app_info(&self) -> AppInfo {
        AppInfo {
            name: "Watt Toolkit".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            platform: std::env::consts::OS.into(),
            data_dir: self.data_dir.to_string_lossy().into_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_serializes_camel_case() {
        let info = AppInfo {
            name: "Watt Toolkit".into(),
            version: "0.0.0".into(),
            platform: "test".into(),
            data_dir: "/tmp".into(),
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("\"dataDir\""), "实际 JSON: {json}");
    }
}
