//! M4 页面无头集成测试（`gpui_kit::test`）：
//! 覆盖关于页渲染与按钮存在性、首页状态切换、日志页双 Tab / 运行日志数据 / 级别过滤 /
//! 清空 / 语言切换。
//!
//! 不初始化 `watt-service`（不碰磁盘 / CA / hosts / 引擎）：访问日志为空态；
//! 运行日志来自进程级环形缓冲，测试前后自行清空。

use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{px, size, AppContext as _, Entity, MouseButton, TestAppContext, VisualTestContext};

use watt_service::engine::EngineStateDto;
use watt_service::runtime_log::{runtime_log, RuntimeLogEntry};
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
fn about_home_logs_pages_render_and_interact(cx: &mut TestAppContext) {
    // 运行日志为进程级单例：用例前后清空，避免污染其它测试
    watt_service::logs::runtime_logs_clear();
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

    /* 1. 关于页：从 landing（网络加速占位）切到「关于」→ 页面创建 + 按钮存在 */
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Accelerator);
    click_label(&mut cx, "关于");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::About);
    assert!(shell.read_with(&cx, |s, _| s.about_page().is_some()));
    assert_label(&mut cx, "检查更新", true);
    assert_label(&mut cx, "手动下载", true);

    /* 2. 首页：点击「首页」→ HomePage 创建（无服务：Stopped）；注入运行态后统计区出现 */
    click_label(&mut cx, "首页");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Home);
    assert!(!shell.read_with(&cx, |s, cx| s
        .home_page()
        .unwrap()
        .read(cx)
        .running()));
    cx.update(|_window, cx| {
        shell.update(cx, |s, cx| {
            let page = s.home_page().unwrap().clone();
            page.update(cx, |page, cx| {
                page.set_state_for_tests(
                    EngineStateDto::Running {
                        started_at: chrono::Utc::now(),
                        mode: "Hosts".into(),
                    },
                    cx,
                );
            });
        });
    });
    draw(&mut cx);
    assert!(shell.read_with(&cx, |s, cx| s
        .home_page()
        .unwrap()
        .read(cx)
        .running()));

    /* 3. 日志页：预置 3 条运行日志（INFO / WARN / ERROR），进入日志页 */
    for (level, message) in [
        ("INFO", "m4-info"),
        ("WARN", "m4-warn"),
        ("ERROR", "m4-error"),
    ] {
        runtime_log().push(RuntimeLogEntry {
            ts_ms: 1_700_000_000_000,
            level: level.into(),
            target: "m4-test".into(),
            message: message.into(),
        });
    }

    click_label(&mut cx, "日志");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Logs);
    assert!(shell.read_with(&cx, |s, cx| {
        let page = s.logs_page().unwrap().read(cx);
        // 默认访问日志 Tab：无服务 → 空
        !page.on_runtime_tab() && page.access_row_count() == 0
    }));
    // 运行日志已在构造时加载
    assert_eq!(
        shell.read_with(&cx, |s, cx| s.logs_page().unwrap().read(cx).runtime_total()),
        3
    );

    /* 4. 切到「运行日志」Tab：3 行显示 */
    click_label(&mut cx, "运行日志");
    draw(&mut cx);
    assert!(shell.read_with(&cx, |s, cx| s
        .logs_page()
        .unwrap()
        .read(cx)
        .on_runtime_tab()));
    assert_eq!(
        shell.read_with(&cx, |s, cx| s
            .logs_page()
            .unwrap()
            .read(cx)
            .runtime_row_count()),
        3
    );

    /* 5. 级别过滤：最低 WARN → WARN + ERROR 共 2 条 */
    cx.update(|_window, cx| {
        shell.update(cx, |s, cx| {
            let page = s.logs_page().unwrap().clone();
            page.update(cx, |page, cx| {
                page.set_runtime_level_filter_for_tests(Some("WARN"), cx);
            });
        });
    });
    draw(&mut cx);
    assert_eq!(
        shell.read_with(&cx, |s, cx| s
            .logs_page()
            .unwrap()
            .read(cx)
            .runtime_row_count()),
        2
    );

    /* 6. 清空按钮：运行日志清空 */
    click_label(&mut cx, "清空");
    draw(&mut cx);
    assert_eq!(
        shell.read_with(&cx, |s, cx| s.logs_page().unwrap().read(cx).runtime_total()),
        0
    );

    /* 7. 切回访问日志 Tab */
    click_label(&mut cx, "访问日志");
    draw(&mut cx);
    assert!(!shell.read_with(&cx, |s, cx| s
        .logs_page()
        .unwrap()
        .read(cx)
        .on_runtime_tab()));

    /* 8. 语言切换：日志页文案即时刷新（英文） */
    i18n::set_locale("en");
    draw(&mut cx);
    draw(&mut cx); // defer_in 的占位符更新在下一帧生效
    assert_eq!(i18n::current(), "en");
    assert_label(&mut cx, &i18n::t("logs.refresh"), true);
    assert_label(&mut cx, &i18n::t("logs.clear"), true);
    assert_label(&mut cx, &i18n::t("logs.runtimeTab"), true);

    // 还原全局状态
    i18n::set_locale("zh-Hans");
    watt_service::logs::runtime_logs_clear();
}
