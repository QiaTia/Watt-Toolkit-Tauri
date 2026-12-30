//! M3 外壳无头集成测试（`gpui_kit::test`）：
//! 覆盖 landing 规则、侧栏 6 项导航与切页、侧栏折叠持久化、5 语言切换、三态主题与品牌色。
//!
//! 说明：不初始化 `watt-service`（不碰磁盘/CA/hosts），`Shell` 在无服务环境下降级为
//! 「引擎未运行」，所有断言均为纯 UI 状态与主题/语言系统。

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{rgb, size, AppContext as _, Entity, MouseButton, TestAppContext, VisualTestContext, px};

use watt_toolkit_gpui::i18n;
use watt_toolkit_gpui::shell::{Page, Shell};
use watt_toolkit_gpui::theme::{self, ThemePref};
use watt_toolkit_gpui::ui_state::{self, UiState};

fn reset_ui_state() {
    ui_state::reset_for_tests(UiState::default());
    i18n::init("zh-Hans");
}

fn assert_label(cx: &mut VisualTestContext, label: &str, expect: bool) {
    let present = cx.update(|window, _| window.try_find_by_label(label).is_some());
    assert_eq!(present, expect, "accessible label {label:?} 存在性不符预期");
}

fn click_label(cx: &mut VisualTestContext, label: &str) {
    let pos = cx.update(|window, _| {
        window
            .try_find_by_label(label)
            .unwrap_or_else(|| panic!("找不到可点击元素 {label:?}"))
            .bounds()
            .center()
    });
    cx.update(|window, cx| {
        window.pointer_down(pos, MouseButton::Left, cx);
        window.pointer_up(pos, MouseButton::Left, cx);
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
fn shell_landing_navigation_collapse_language_and_theme(cx: &mut TestAppContext) {
    reset_ui_state();
    cx.update(|cx| {
        gpui_kit::init(cx);
        // 初始化全局 Theme（生产由 Shell::new 首帧应用）
        theme::apply(cx, ThemePref::Auto, None);
    });

    let mut shell_slot: Option<Entity<Shell>> = None;
    let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Shell::new(window, cx));
        shell_slot = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let shell = shell_slot.expect("窗口构建回调应被执行");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    draw(&mut cx);

    /* 1. landing 规则 + 侧栏 6 项 + 引擎状态徽标（zh-Hans） */
    assert_eq!(
        shell.read_with(&cx, |s, _| s.active_page()),
        Page::Accelerator,
        "引擎未运行时首次落地应进入网络加速页"
    );
    for label in ["首页", "网络加速", "IP 池管理", "设置", "日志", "关于"] {
        assert_label(&mut cx, label, true);
    }
    // 引擎状态徽标（普通文本节点不注册无障碍标签，断言 Shell 状态即可）
    assert!(!shell.read_with(&cx, |s, _| s.engine_running()));
    assert_eq!(shell.read_with(&cx, |s, _| s.theme_pref()), ThemePref::Auto);

    /* 2. 侧栏点击切页 */
    click_label(&mut cx, "设置");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Settings);

    click_label(&mut cx, "关于");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::About);

    /* 3. 侧栏折叠：点击折叠按钮 → 折叠并写入 UiState；再次点击恢复 */
    click_label(&mut cx, "sidebar-toggle");
    draw(&mut cx);
    assert!(shell.read_with(&cx, |s, _| s.is_sidebar_collapsed()));
    assert!(ui_state::current().sidebar_collapsed);
    click_label(&mut cx, "sidebar-toggle");
    draw(&mut cx);
    assert!(!shell.read_with(&cx, |s, _| s.is_sidebar_collapsed()));
    assert!(!ui_state::current().sidebar_collapsed);

    /* 4. 5 语言切换：侧栏文案随 i18n 即时刷新 */
    for (code, home_label) in [
        ("zh-Hant", "首頁"),
        ("ja", "ホーム"),
        ("en", "Home"),
        ("fr", "Accueil"),
    ] {
        i18n::set_locale(code);
        draw(&mut cx);
        assert_eq!(i18n::current(), code);
        assert_label(&mut cx, home_label, true);
        assert_label(&mut cx, "首页", false);
        assert_eq!(ui_state::current().locale, code, "语言切换应写入 UiState");
    }
    // 回到简体中文（后续断言用）
    i18n::set_locale("zh-Hans");
    draw(&mut cx);
    assert_label(&mut cx, "首页", true);

    /* 5. 主题三态：品牌色对齐 base.css（深色 #5a9cd5/#000000，浅色 #247bc7/#f5f5f5） */
    let dark_primary: gpui_kit::Hsla = rgb(0x5a9cd5).into();
    let dark_bg: gpui_kit::Hsla = rgb(0x000000).into();
    let light_primary: gpui_kit::Hsla = rgb(0x247bc7).into();
    let light_bg: gpui_kit::Hsla = rgb(0xf5f5f5).into();

    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_theme_pref(ThemePref::Dark, cx));
    });
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.theme_pref()), ThemePref::Dark);
    assert_eq!(ui_state::current().theme_mode, "dark");
    cx.update(|_window, cx| {
        assert!(Theme::global(cx).is_dark());
        assert_eq!(cx.theme().primary, dark_primary, "深色主色应为 #5a9cd5");
        assert_eq!(cx.theme().background, dark_bg, "深色背景应为 #000000");
    });

    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_theme_pref(ThemePref::Light, cx));
    });
    draw(&mut cx);
    assert_eq!(ui_state::current().theme_mode, "light");
    cx.update(|_window, cx| {
        assert!(!Theme::global(cx).is_dark());
        assert_eq!(cx.theme().primary, light_primary, "浅色主色应为 #247bc7");
        assert_eq!(cx.theme().background, light_bg, "浅色背景应为 #f5f5f5");
    });

    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_theme_pref(ThemePref::Auto, cx));
    });
    draw(&mut cx);
    assert_eq!(ui_state::current().theme_mode, "auto");
    // 测试平台默认系统外观为浅色 → auto 展开为浅色
    cx.update(|_window, cx| {
        assert!(!Theme::global(cx).is_dark());
    });
}

#[gpui_kit::test]
fn closing_main_window_is_intercepted_to_hide_in_tray(cx: &mut TestAppContext) {
    reset_ui_state();
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(cx, ThemePref::Auto, None);
    });

    let mut shell_slot: Option<Entity<Shell>> = None;
    let window = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Shell::new(window, cx));
        shell_slot = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let shell = shell_slot.expect("窗口构建回调应被执行");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    draw(&mut cx);

    // 关闭按钮（WM_CLOSE）→ 拦截并隐藏到托盘（对齐 Tauri `CloseRequested`），
    // 窗口保持可绘制、进程/引擎继续存活；真正退出走托盘菜单「退出」。
    assert!(
        !cx.simulate_close(),
        "关闭主窗口应被拦截（隐藏到托盘），不应真正关闭"
    );
    draw(&mut cx);
    assert_eq!(
        shell.read_with(&cx, |s, _| s.active_page()),
        Page::Accelerator,
        "拦截关闭后外壳仍存活"
    );

    ui_state::reset_for_tests(UiState::default());
}
