//! 界面状态持久化：`Settings/UiState.json`（替代旧版 WebView 的 localStorage）。
//!
//! 字段与 Vue 版 localStorage 的语义对齐：
//! - `themeMode`: `auto`（默认，跟随系统）/ `light` / `dark`（旧键 `app.theme_mode`）
//! - `locale`: `zh-Hans`（默认）/ `zh-Hant` / `ja` / `en` / `fr`（旧键 `app.locale`）
//! - `sidebarCollapsed`: 侧栏折叠态（GPUI 新增）
//!
//! 写入采用「临时文件 + rename」，避免进程在写一半时被杀导致 JSON 损坏。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

/// 界面状态（全部带默认值：旧文件缺字段时按默认处理，不报错）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UiState {
    /// 主题模式：auto / light / dark
    pub theme_mode: String,
    /// 语言代码：zh-Hans / zh-Hant / ja / en / fr
    pub locale: String,
    /// 侧栏是否折叠（仅图标）
    pub sidebar_collapsed: bool,
    /// 加速页分组展开态（None = 尚未保存，按云端 `show`/已勾选计算默认值）
    pub accel_active_groups: Option<Vec<String>>,
    /// 上次检查更新的 Unix 毫秒时间戳（对齐 Vue `localStorage['update.lastCheckAt']`）
    pub update_last_check_ms: u64,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            theme_mode: "auto".into(),
            locale: "zh-Hans".into(),
            sidebar_collapsed: false,
            accel_active_groups: None,
            update_last_check_ms: 0,
        }
    }
}

static STATE: OnceLock<Mutex<UiState>> = OnceLock::new();
/// 持久化目录（`services::init` 时设置；测试不设置 → 只改内存不落盘）
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

fn state_cell() -> &'static Mutex<UiState> {
    STATE.get_or_init(|| Mutex::new(UiState::default()))
}

fn lock() -> std::sync::MutexGuard<'static, UiState> {
    state_cell().lock().unwrap_or_else(|e| e.into_inner())
}

/// `Settings/UiState.json` 路径
pub fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("Settings").join("UiState.json")
}

/// 从数据目录加载并设为全局状态（文件缺失 / 损坏时回退默认值）。
pub fn init(data_dir: &Path) -> UiState {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    let loaded = load_from(data_dir);
    *lock() = loaded.clone();
    loaded
}

/// 读取 `UiState.json`：不存在或解析失败都返回默认值（损坏时记一条 warn，不阻断启动）
pub fn load_from(data_dir: &Path) -> UiState {
    let path = file_path(data_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<UiState>(&text) {
            Ok(state) => state,
            Err(e) => {
                tracing::warn!(path = %path.display(), "UiState.json 解析失败，使用默认界面状态: {e}");
                UiState::default()
            }
        },
        Err(_) => UiState::default(),
    }
}

/// 写入 `UiState.json`（临时文件 + rename 原子替换）
pub fn save_to(data_dir: &Path, state: &UiState) -> Result<(), String> {
    let path = file_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建设置目录失败: {e}"))?;
    }
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("写入临时文件失败: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换 UiState.json 失败: {e}"))
}

/// 当前界面状态快照
pub fn current() -> UiState {
    lock().clone()
}

/// 修改并持久化（`services::init` 之后才会写盘）
pub fn update(f: impl FnOnce(&mut UiState)) {
    let updated = {
        let mut guard = lock();
        f(&mut guard);
        guard.clone()
    };
    if let Some(dir) = DATA_DIR.get() {
        if let Err(e) = save_to(dir, &updated) {
            tracing::warn!("写入 UiState.json 失败: {e}");
        }
    }
}

/// 测试用：重置内存状态（不影响已设置的持久化目录）
#[doc(hidden)]
pub fn reset_for_tests(state: UiState) {
    *lock() = state;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "watt-ui-state-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn missing_file_uses_defaults() {
        let dir = temp_dir("missing");
        let state = load_from(&dir);
        assert_eq!(state, UiState::default());
        assert_eq!(state.theme_mode, "auto");
        assert_eq!(state.locale, "zh-Hans");
        assert!(!state.sidebar_collapsed);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = temp_dir("roundtrip");
        let state = UiState {
            theme_mode: "dark".into(),
            locale: "en".into(),
            sidebar_collapsed: true,
            accel_active_groups: Some(vec!["github".into(), "steam".into()]),
            update_last_check_ms: 1_700_000_000_000,
        };
        save_to(&dir, &state).expect("save");
        assert_eq!(load_from(&dir), state);

        // 落盘 JSON 使用 camelCase，便于人工查看
        let text = std::fs::read_to_string(file_path(&dir)).unwrap();
        assert!(text.contains("\"themeMode\""), "实际内容: {text}");
        assert!(text.contains("\"sidebarCollapsed\""));
        assert!(text.contains("\"accelActiveGroups\""));
        assert!(text.contains("\"updateLastCheckMs\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let dir = temp_dir("corrupt");
        let path = file_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(load_from(&dir), UiState::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_file_fills_missing_fields_with_defaults() {
        let dir = temp_dir("partial");
        let path = file_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"locale":"ja"}"#).unwrap();
        let state = load_from(&dir);
        assert_eq!(state.locale, "ja");
        assert_eq!(state.theme_mode, "auto");
        assert!(!state.sidebar_collapsed);
        assert!(state.accel_active_groups.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
