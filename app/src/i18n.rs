//! i18n：5 语言（zh-Hans / zh-Hant / ja / en / fr）。
//!
//! 语言包：`app/locales/*.json`（由 `scripts/convert-locales.mjs` 从 `ui/src/locales/*.ts`
//! 一次性转换；占位符 `{name}` → `%{name}`），`rust-i18n` 在 lib.rs 根初始化。
//!
//! 约定：
//! - 静态键用 `rust_i18n::t!("nav.home")`；动态键（如 `Page::label_key()`）用 [`t`]。
//! - 切换语言经 [`set_locale`] 持久化到 `Settings/UiState.json`，界面在下一帧读取新语言。

pub const DEFAULT_LOCALE: &str = "zh-Hans";

/// 可选语言（`label` 为语言自称，不随界面语言变化）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocaleOption {
    pub code: &'static str,
    pub label: &'static str,
}

pub const LOCALES: [LocaleOption; 5] = [
    LocaleOption {
        code: "zh-Hans",
        label: "简体中文",
    },
    LocaleOption {
        code: "zh-Hant",
        label: "繁體中文",
    },
    LocaleOption {
        code: "ja",
        label: "日本語",
    },
    LocaleOption {
        code: "en",
        label: "English",
    },
    LocaleOption {
        code: "fr",
        label: "Français",
    },
];

/// 规范化语言代码：未知名回退到 [`DEFAULT_LOCALE`]
pub fn normalize(code: &str) -> &'static str {
    LOCALES
        .iter()
        .find(|l| l.code == code)
        .map(|l| l.code)
        .unwrap_or(DEFAULT_LOCALE)
}

/// 设置当前语言（不持久化；启动时由 `services::init` 用 `UiState.locale` 调用）
pub fn init(locale: &str) {
    rust_i18n::set_locale(normalize(locale));
}

/// 切换语言并持久化到 `Settings/UiState.json`
pub fn set_locale(code: &str) {
    let code = normalize(code);
    rust_i18n::set_locale(code);
    crate::ui_state::update(|s| s.locale = code.to_string());
}

/// 当前语言代码
pub fn current() -> &'static str {
    normalize(&rust_i18n::locale())
}

/// 动态键翻译（静态键优先用 `rust_i18n::t!`）
pub fn t(key: &str) -> String {
    rust_i18n::t!(key).to_string()
}

/// 按语言代码取自称标签
pub fn label_of(code: &str) -> &'static str {
    let code = normalize(code);
    LOCALES
        .iter()
        .find(|l| l.code == code)
        .map(|l| l.label)
        .unwrap_or(DEFAULT_LOCALE)
}

/// 语言在列表中的下标（`SelectState` 初始选中项）
pub fn index_of(code: &str) -> usize {
    let code = normalize(code);
    LOCALES.iter().position(|l| l.code == code).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_falls_back_to_default() {
        assert_eq!(normalize("en"), "en");
        assert_eq!(normalize("zh-Hant"), "zh-Hant");
        assert_eq!(normalize("unknown"), DEFAULT_LOCALE);
        assert_eq!(normalize(""), DEFAULT_LOCALE);
    }

    #[test]
    fn all_locales_have_own_label_and_order() {
        for (i, l) in LOCALES.iter().enumerate() {
            assert_eq!(index_of(l.code), i);
            assert_eq!(label_of(l.code), l.label);
            assert!(!l.label.is_empty());
        }
    }

    #[test]
    fn translations_switch_with_locale() {
        // 单测共享全局 locale：按顺序切换断言，避免并发测试互相影响
        init("zh-Hans");
        assert_eq!(current(), "zh-Hans");
        assert_eq!(t("nav.home"), "首页");
        assert_eq!(t("shell.nav"), "导航");

        init("zh-Hant");
        assert_eq!(t("nav.home"), "首頁");

        init("ja");
        assert_eq!(t("nav.home"), "ホーム");

        init("en");
        assert_eq!(t("nav.home"), "Home");
        assert_eq!(t("shell.nav"), "Navigation");

        init("fr");
        assert_eq!(t("nav.home"), "Accueil");

        // 未知语言回退 zh-Hans（fallback）
        init("de");
        assert_eq!(t("nav.home"), "首页");
    }

    #[test]
    fn missing_key_returns_key_itself() {
        // rust-i18n 缺键时返回 key（不 panic），保证界面不会崩
        assert_eq!(t("shell.not-exist-key"), "shell.not-exist-key");
    }
}
