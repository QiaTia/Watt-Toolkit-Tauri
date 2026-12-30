//! 主题：三态（light / dark / auto）+ 品牌语义 token 对齐 `ui/src/assets/base.css`。
//!
//! - `auto` 跟随系统外观（`WindowAppearance`），窗口外观变化由 `Shell` 订阅
//!   `window.observe_window_appearance` 触发重算。
//! - 品牌色覆盖在 gpui-kit 默认主题之上（每次切换主题后重新套用，避免 `Theme::change`
//!   重载注册表主题时丢掉自定义色）：
//!   | token | 浅色 | 深色 |
//!   |---|---|---|
//!   | `--bg` / background | `#f5f5f5` | `#000000` |
//!   | `--bg-card` / card、popover | `#ffffff` | `#16171c` |
//!   | sidebar / 顶栏底色 | `#f7f8fa` | `#0f1014` |
//!   | `--text` / foreground | `rgba(0,0,0,.88)` | `rgba(255,255,255,.88)` |
//!   | `--text-secondary` / muted_foreground | `rgba(0,0,0,.5)` | `rgba(255,255,255,.52)` |
//!   | `--border` / border、sidebar_border | `#e7e9ef` | `#262830` |
//!   | `--primary` / primary、ring | `#247bc7` | `#5a9cd5` |
//!   | `--success` / `--danger` / `--warning` | `#22c55e` / `#ef4444` / `#f59e0b` | 同左 |
//! - 原生标题栏（Windows `DWMWA_USE_IMMERSIVE_DARK_MODE`）同步为当前明暗，避免深色界面
//!   顶一条白色标题栏（等价 Vue 版 `getCurrentWindow().setTheme(...)`）。

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{rgb, App, Hsla, Window, WindowAppearance};

/// 主题偏好（用户可选的三态；`Auto` 展开为实际浅/深）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePref {
    Light,
    Dark,
    Auto,
}

impl ThemePref {
    pub const ALL: [ThemePref; 3] = [ThemePref::Light, ThemePref::Dark, ThemePref::Auto];

    /// 持久化字符串（`UiState.theme_mode`）
    pub fn as_str(self) -> &'static str {
        match self {
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
            ThemePref::Auto => "auto",
        }
    }

    /// 解析持久化字符串，未知值回退 `Auto`（与 Vue 版默认一致）
    pub fn parse(s: &str) -> Self {
        match s {
            "light" => ThemePref::Light,
            "dark" => ThemePref::Dark,
            _ => ThemePref::Auto,
        }
    }

    /// 语言包中的显示名 key
    pub fn label_key(self) -> &'static str {
        match self {
            ThemePref::Light => "settings.themeLight",
            ThemePref::Dark => "settings.themeDark",
            ThemePref::Auto => "settings.themeAuto",
        }
    }

    /// 在下拉列表中的下标（与 [`ThemePref::ALL`] 顺序一致）
    pub fn index(self) -> usize {
        match self {
            ThemePref::Light => 0,
            ThemePref::Dark => 1,
            ThemePref::Auto => 2,
        }
    }

    /// 由当前界面语言下的显示名反查（Select 回传的是显示文本）
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|pref| crate::i18n::t(pref.label_key()) == label)
    }
}

/// 系统外观是否为深色
pub fn appearance_is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// 偏好 + 系统外观 → 实际是否深色
pub fn resolve_dark(pref: ThemePref, appearance: WindowAppearance) -> bool {
    match pref {
        ThemePref::Light => false,
        ThemePref::Dark => true,
        ThemePref::Auto => appearance_is_dark(appearance),
    }
}

/// 应用主题：设置 gpui-kit 主题模式、套用品牌色、同步原生标题栏。
pub fn apply(cx: &mut App, pref: ThemePref, window: Option<&mut Window>) {
    let appearance = match window.as_ref() {
        Some(window) => window.appearance(),
        None => cx.window_appearance(),
    };
    let dark = resolve_dark(pref, appearance);
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };

    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| apply_brand_tokens(theme, dark));
    crate::single_instance::set_title_bar_dark(dark);
}

fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 卡片背景（浅色纯白 / 深色柔和炭灰 `#16171c`，比纯黑背景略亮一档以拉开层次）。
pub fn card_bg(cx: &gpui_kit::App) -> Hsla {
    if cx.theme().is_dark() {
        hsla(0x16171c)
    } else {
        hsla(0xffffff)
    }
}

/// 侧栏 / 一体化顶栏底色（Mac 风格：比内容区略柔的冷灰 / 深炭色）。
pub fn sidebar_bg(cx: &gpui_kit::App) -> Hsla {
    if cx.theme().is_dark() {
        hsla(0x0f1014)
    } else {
        hsla(0xf7f8fa)
    }
}

/// 卡片内部的次级面板底色（统计块、分组容器、信息提示框等）。
pub fn soft_surface(cx: &gpui_kit::App) -> Hsla {
    if cx.theme().is_dark() {
        hsla(0x1d1f27)
    } else {
        hsla(0xf4f5f8)
    }
}

/// 品牌色浅底色（导航选中态、图标徽标底、轻量强调块）。
pub fn primary_soft(cx: &gpui_kit::App) -> Hsla {
    cx.theme().primary.opacity(if cx.theme().is_dark() { 0.2 } else { 0.11 })
}

/// 中性悬停底色（列表行、幽灵按钮、导航项 hover）。
pub fn neutral_hover(cx: &gpui_kit::App) -> Hsla {
    if cx.theme().is_dark() {
        hsla(0xffffff).opacity(0.06)
    } else {
        hsla(0x0f172a).opacity(0.045)
    }
}

/// 把品牌色与现代化视觉令牌写入 gpui-kit 主题（`theme.colors` 与 `theme.tokens` 由
/// [`Theme::update`] 统一协调，避免两处颜色漂移）。
fn apply_brand_tokens(theme: &mut Theme, dark: bool) {
    let background = if dark { hsla(0x000000) } else { hsla(0xf5f5f5) };
    let card = if dark { hsla(0x16171c) } else { hsla(0xffffff) };
    let sidebar = if dark { hsla(0x0f1014) } else { hsla(0xf7f8fa) };
    let border = if dark { hsla(0x262830) } else { hsla(0xe7e9ef) };
    let foreground = if dark {
        hsla(0xffffff).opacity(0.88)
    } else {
        hsla(0x000000).opacity(0.88)
    };
    let muted_foreground = if dark {
        hsla(0xffffff).opacity(0.52)
    } else {
        hsla(0x000000).opacity(0.5)
    };
    let primary = if dark {
        hsla(0x5a9cd5)
    } else {
        hsla(0x247bc7)
    };
    // 主按钮配色（对齐 Vue `a-config-provider` 的 colorPrimary：hover/active 取同色系浅深阶）
    let (primary_hover, primary_active) = if dark {
        (hsla(0x72aee0), hsla(0x4a8ac4))
    } else {
        (hsla(0x3b8dd3), hsla(0x1b64a5))
    };
    let primary_tint = primary.opacity(if dark { 0.18 } else { 0.12 });

    theme.colors.background = background;
    theme.colors.foreground = foreground;
    theme.colors.muted = if dark { hsla(0x1e2028) } else { hsla(0xeceef3) };
    theme.colors.muted_foreground = muted_foreground;
    theme.colors.border = border;
    theme.colors.sidebar = sidebar;
    theme.colors.sidebar_foreground = foreground;
    theme.colors.sidebar_border = border;
    theme.colors.sidebar_accent = primary_tint;
    theme.colors.sidebar_accent_foreground = primary;
    theme.colors.title_bar = sidebar;
    theme.colors.title_bar_border = border;
    theme.colors.popover = if dark { hsla(0x1b1d23) } else { card };
    theme.colors.popover_foreground = foreground;
    theme.colors.primary = primary;
    // 品牌色系的实心按钮/标签统一白字（尤其深色主题下 gpui-kit 默认前景会落到深色，
    // 导致绿底/红底标签文字对比度极低）
    let on_brand = hsla(0xffffff);
    theme.colors.primary_foreground = on_brand;
    // gpui-kit 的 Button* 语义 token 与 colors.primary 相互独立：不覆盖的话
    // `.primary()` 按钮仍是默认深灰蓝（#1E293B），与 Vue 版主色不一致。
    theme.colors.button_primary = primary;
    theme.colors.button_primary_hover = primary_hover;
    theme.colors.button_primary_active = primary_active;
    theme.colors.button_primary_foreground = on_brand;
    theme.colors.success_foreground = on_brand;
    theme.colors.danger_foreground = on_brand;
    theme.colors.warning_foreground = on_brand;
    theme.colors.info_foreground = on_brand;
    // button_danger / warning / success / info 在组件库里是「浅色底 + 同色系文字」，
    // 前景色沿用默认的 danger/success/warning/info 语义色（不能设成白字，否则对比度极低）
    theme.colors.ring = primary;
    theme.colors.accent = primary_tint;
    theme.colors.success = hsla(0x22c55e);
    theme.colors.danger = hsla(0xef4444);
    theme.colors.warning = hsla(0xf59e0b);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_label_roundtrip() {
        for pref in ThemePref::ALL {
            assert_eq!(ThemePref::parse(pref.as_str()), pref);
        }
        assert_eq!(ThemePref::parse("unknown"), ThemePref::Auto);
        assert_eq!(ThemePref::parse(""), ThemePref::Auto);
    }

    #[test]
    fn resolve_dark_matrix() {
        use WindowAppearance::{Dark, Light, VibrantDark, VibrantLight};
        assert!(!resolve_dark(ThemePref::Light, Dark));
        assert!(resolve_dark(ThemePref::Dark, Light));
        assert!(resolve_dark(ThemePref::Auto, Dark));
        assert!(resolve_dark(ThemePref::Auto, VibrantDark));
        assert!(!resolve_dark(ThemePref::Auto, Light));
        assert!(!resolve_dark(ThemePref::Auto, VibrantLight));
    }
}
