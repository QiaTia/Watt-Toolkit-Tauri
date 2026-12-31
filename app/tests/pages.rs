//! M4 页面无头集成测试（`gpui_kit::test`）：
//! 覆盖关于页渲染与按钮存在性、首页状态切换、日志页双 Tab / 运行日志数据 / 级别过滤 /
//! 清空 / 语言切换。
//!
//! 不初始化 `watt-service`（不碰磁盘 / CA / hosts / 引擎）：访问日志为空态；
//! 运行日志来自进程级环形缓冲，测试前后自行清空。

use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{InputEvent as _, px, size, AppContext as _, Entity, MouseButton, TestAppContext, VisualTestContext};

use watt_service::engine::EngineStateDto;
use watt_service::runtime_log::{runtime_log, RuntimeLogEntry};
use watt_toolkit_gpui::i18n;
use watt_toolkit_gpui::shell::{Page, Shell};
use watt_toolkit_gpui::theme::{self, ThemePref};
use watt_toolkit_gpui::ui_state::{self, UiState};

/// 用例共享全局 `rust_i18n` 语言与 `ui_state`，并行执行时语言/主题切换会改变
/// 另一用例的布局与可点击坐标；这里用进程内互斥串行化页面用例。
static PAGE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_page_tests() -> std::sync::MutexGuard<'static, ()> {
    PAGE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn reset_ui_state() {
    ui_state::reset_for_tests(UiState::default());
    i18n::init("zh-Hans");
}

fn assert_label(cx: &mut VisualTestContext, label: &str, expect: bool) {
    let present = cx.update(|window, _| !window.find_all_by_label(label).is_empty());
    assert_eq!(present, expect, "accessible label {label:?} 存在性不符预期");
}

fn click_label(cx: &mut VisualTestContext, label: &str) {
    let pos = cx.update(|window, _| {
        window
            .find_all_by_label(label)
            .into_iter()
            .next()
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

/// 在内容区（窗口中部）派发一次鼠标滚轮滚动（负值向下），并完成一帧布局
fn scroll_window(cx: &mut VisualTestContext, dy: f32) {
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui_kit::ScrollEvent {
                position: gpui_kit::point(px(600.), px(400.)),
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    });
    draw(cx);
}

#[gpui_kit::test]
fn about_home_logs_pages_render_and_interact(cx: &mut TestAppContext) {
    let _guard = lock_page_tests();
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

/* ===================== 加速页（M4 二） ===================== */

use watt_config::{DomainRule, DomainRuleFields, ProxyMode, ProxySettings};
use watt_service::accelerate::{AccelerateCatalog, AccelerateProject, AccelerateProjectGroup};
use watt_service::engine::ProbeSummary;
use watt_toolkit_gpui::views::AcceleratorPage;

fn accel_project(
    id: &str,
    name: &str,
    default_checked: bool,
    server_side: bool,
    host: &str,
) -> AccelerateProject {
    AccelerateProject {
        id: id.into(),
        name: name.into(),
        order: 0,
        port: 443,
        default_checked,
        server_side,
        rule: DomainRule {
            match_domain_names: vec![host.into()],
            listening_domain_names: vec![host.into()],
            order: 0,
            fields: DomainRuleFields::default(),
        },
        items: Vec::new(),
    }
}

/// 目录顺序刻意打乱：[Steam(未选), Google(已选), GitHub(已选，含子项)]
fn accel_catalog() -> AccelerateCatalog {
    let mut gh = accel_project("gh-web", "GitHub Web", true, false, "github.com");
    gh.items
        .push(accel_project("gh-gist", "GitHub Gist", false, false, "gist.github.com"));
    AccelerateCatalog {
        groups: vec![
            AccelerateProjectGroup {
                id: "steam".into(),
                name: "Steam".into(),
                order: 0,
                show: false,
                items: vec![accel_project(
                    "steam-store",
                    "Steam Store",
                    false,
                    true,
                    "store.steampowered.com",
                )],
            },
            AccelerateProjectGroup {
                id: "google".into(),
                name: "Google 翻译".into(),
                order: 0,
                show: true,
                items: vec![accel_project(
                    "google-translate",
                    "Google Translate",
                    true,
                    false,
                    "translate.googleapis.com",
                )],
            },
            AccelerateProjectGroup {
                id: "github".into(),
                name: "GitHub".into(),
                order: 0,
                show: true,
                items: vec![gh],
            },
        ],
    }
}

fn accel_page(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<AcceleratorPage> {
    shell.read_with(cx, |s, _| {
        s.accelerator_page().expect("加速页应已创建").clone()
    })
}

#[gpui_kit::test]
fn accelerator_page_renders_and_interacts(cx: &mut TestAppContext) {
    let _guard = lock_page_tests();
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

    /* 1. 落地页即加速页（无服务：目录未加载） */
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Accelerator);
    let page = accel_page(&shell, &cx);
    assert!(shell.read_with(&cx, |s, _| s.accelerator_page().is_some()));
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 0);

    /* 2. 注入设置与目录：默认勾选回退云端默认值（Google + GitHub Web），来源 cloud */
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| {
            page.set_data_for_tests(ProxySettings::default(), accel_catalog(), "cloud", cx);
        });
    });
    draw(&mut cx);
    assert_eq!(accel_read(&page, &cx, |p| p.mode()), ProxyMode::Hosts);
    assert_eq!(accel_read(&page, &cx, |p| p.source().map(str::to_string)), Some("cloud".into()));
    assert_eq!(accel_read(&page, &cx, |p| p.total_count()), 4);
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 2);
    assert_eq!(
        accel_read(&page, &cx, |p| p.visible_group_names()),
        vec!["GitHub".to_string(), "Google 翻译".to_string(), "Steam".to_string()]
    );
    // 默认展开：show=true 或含勾选项；Steam 未勾选且 show=false → 折叠
    assert!(accel_read(&page, &cx, |p| p.is_group_open("github")));
    assert!(accel_read(&page, &cx, |p| p.is_group_open("google")));
    assert!(!accel_read(&page, &cx, |p| p.is_group_open("steam")));
    // 模式按钮、启动按钮、服务端加速标签
    assert_label(&mut cx, "Hosts 模式", true);
    assert_label(&mut cx, "系统代理", true);
    assert_label(&mut cx, "PAC 模式", true);
    assert_label(&mut cx, "仅代理端口", true);

    /* 3. 模式切换（未运行）：更新内存设置 → 说明含端口 */
    assert!(accel_read(&page, &cx, |p| p.current_mode_description()).contains("修改 hosts"));
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.select_mode(ProxyMode::Pac, cx));
    });
    draw(&mut cx);
    assert_eq!(accel_read(&page, &cx, |p| p.mode()), ProxyMode::Pac);
    assert!(accel_read(&page, &cx, |p| p.current_mode_description()).contains("26501"));

    /* 4. 折叠/展开分组并持久化到 UiState */
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_group_open("steam", cx));
    });
    draw(&mut cx);
    assert!(accel_read(&page, &cx, |p| p.is_group_open("steam")));
    assert!(ui_state::current()
        .accel_active_groups
        .unwrap_or_default()
        .iter()
        .any(|id| id == "steam"));

    /* 5. 检索过滤：命中分组自动展开；清空检索恢复检索前展开态 */
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.set_keyword_for_tests("github", cx));
    });
    draw(&mut cx);
    assert_eq!(
        accel_read(&page, &cx, |p| p.visible_group_names()),
        vec!["GitHub".to_string()]
    );
    assert!(accel_read(&page, &cx, |p| p.is_group_open("steam")));
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.set_keyword_for_tests("", cx));
    });
    draw(&mut cx);
    assert_eq!(accel_read(&page, &cx, |p| p.visible_group_names()).len(), 3);
    // 退出检索恢复：Steam 仍为展开（第 4 步已手动展开）
    assert!(accel_read(&page, &cx, |p| p.is_group_open("steam")));

    /* 6. 勾选联动：子项独立勾选；父项取消整树取消；父项勾选整树启用 */
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_project("gh-gist", cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 3);
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_project("gh-web", cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 1);
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_project("gh-web", cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 3);
    // 内存设置同步 + 初始化标记置位（避免后续保存设置覆盖勾选）
    assert!(accel_read(&page, &cx, |p| p
        .loaded_settings()
        .enabled_accelerate_ids_initialized));
    assert_eq!(
        accel_read(&page, &cx, |p| p
            .loaded_settings()
            .enabled_accelerate_ids
            .len()),
        3
    );

    /* 7. 全选 / 清空按钮（点击真实按钮） */
    click_label(&mut cx, "全选");
    draw(&mut cx);
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 4);
    assert_label(&mut cx, "清空", true);
    click_label(&mut cx, "清空");
    draw(&mut cx);
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 0);
    assert_label(&mut cx, "全选", true);

    /* 8. 分组勾选：未选分组点击 → 全选；再点 → 全不选 */
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_group("steam", cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 1);
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.toggle_group("steam", cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.checked_count()), 0);

    /* 9. 运行态：按钮切换为「停止加速」、模式不可切换、探测摘要文案 */
    cx.update(|_window, cx| {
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
    draw(&mut cx);
    assert!(accel_read(&page, &cx, |p| p.running()));
    assert_eq!(
        accel_read(&page, &cx, |p| p.probe_text()),
        "正在探测网络节点，按连接时长择优排序…"
    );
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| {
            page.set_probe_summary_for_tests(
                Some(ProbeSummary {
                    hosts: 1,
                    candidates: 3,
                    ok: 2,
                    fastest_ms: Some(45),
                    finished: true,
                }),
                cx,
            );
        });
    });
    draw(&mut cx);
    assert_eq!(
        accel_read(&page, &cx, |p| p.probe_text()),
        "已择优 2/3 个节点，最快 45ms"
    );
    // 运行中切换模式被忽略
    cx.update(|_window, cx| {
        page.update(cx, |page, cx| page.select_mode(ProxyMode::System, cx));
    });
    assert_eq!(accel_read(&page, &cx, |p| p.mode()), ProxyMode::Pac);

    /* 10. 语言切换：按钮文案即时刷新为英文，占位符刷新不 panic */
    i18n::set_locale("en");
    draw(&mut cx);
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("accel.modes.hosts.label"), true);
    assert_label(&mut cx, &i18n::t("accel.selectAll"), true);

    i18n::set_locale("zh-Hans");
    ui_state::reset_for_tests(UiState::default());
    draw(&mut cx);
}

fn accel_read<R>(
    page: &Entity<AcceleratorPage>,
    cx: &VisualTestContext,
    f: impl FnOnce(&AcceleratorPage) -> R,
) -> R {
    page.read_with(cx, |page, _| f(page))
}

/* ===================== 设置页（M4 三） ===================== */

use watt_config::settings::UpdateSettings;
use watt_service::cert::{CertStatusDto, CertificateInfo, TrustDiagnostics};
use watt_toolkit_gpui::views::SettingsPage;

fn settings_page(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<SettingsPage> {
    shell.read_with(cx, |s, _| {
        s.settings_page().expect("设置页应已创建").clone()
    })
}

#[gpui_kit::test]
fn settings_page_renders_and_interacts(cx: &mut TestAppContext) {
    let _guard = lock_page_tests();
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

    /* 1. 顶栏「保存设置」仅设置页显示；点击侧栏「设置」创建页面 */
    assert_label(&mut cx, &i18n::t("common.save"), false);
    click_label(&mut cx, "设置");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Settings);
    assert!(shell.read_with(&cx, |s, _| s.settings_page().is_some()));
    assert_label(&mut cx, &i18n::t("common.save"), true);
    let page = settings_page(&shell, &cx);
    assert!(!page.read_with(&cx, |p, _| p.settings_loaded()));

    /* 2. 注入代理设置（含 legacy DNS 合成）：两帧后回填控件 */
    let settings = ProxySettings {
        proxy_mode: ProxyMode::System,
        system_proxy_port: 12345,
        socks5_proxy_enable: true,
        socks5_proxy_port: 9999,
        enable_http_proxy_to_https: true,
        terminal_proxy_enable: false,
        two_level_agent: watt_config::TwoLevelAgentSettings {
            enable: true,
            proxy_type: Some("HTTP".into()),
            ip: Some("10.0.0.1".into()),
            port: 8080,
            username: Some("u".into()),
            password: Some("p".into()),
        },
        dns: watt_config::DnsSettings {
            use_doh: true,
            custom_doh_address: Some("https://dns.example/dns-query".into()),
            master_dns: Some("8.8.8.8".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.set_data_for_tests(settings.clone(), cx));
    });
    draw(&mut cx);
    draw(&mut cx);

    assert!(page.read_with(&cx, |p, _| p.settings_loaded()));
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().proxy_mode),
        ProxyMode::System
    );
    assert!(page.read_with(&cx, |p, _| p.loaded_settings().socks5_proxy_enable));
    let (sys_port, socks_port) = page.read_with(&cx, |p, app| p.port_inputs_for_tests(app));
    assert_eq!(sys_port, "12345");
    assert_eq!(socks_port, "9999");
    assert_eq!(page.read_with(&cx, |p, _| p.dns_count()), 2);
    assert_eq!(
        page.read_with(&cx, |p, app| p.dns_values(app)),
        vec![
            "https://dns.example/dns-query".to_string(),
            "8.8.8.8".to_string()
        ]
    );
    assert_label(&mut cx, &i18n::t("settings.socks5Enable"), true);
    assert_label(&mut cx, &i18n::t("settings.terminalProxy"), true);
    assert_label(&mut cx, &i18n::t("settings.twoLevelEnable"), true);
    assert_label(&mut cx, &i18n::t("settings.httpRedirect"), true);

    /* 3. 通用卡：主题三态切换即时生效并同步外壳顶栏 */
    click_label(&mut cx, &i18n::t("settings.themeDark"));
    draw(&mut cx);
    assert_eq!(
        page.read_with(&cx, |p, _| p.theme_pref()),
        ThemePref::Dark
    );
    assert_eq!(shell.read_with(&cx, |s, _| s.theme_pref()), ThemePref::Dark);
    assert_eq!(ui_state::current().theme_mode, "dark");
    click_label(&mut cx, &i18n::t("settings.themeAuto"));
    draw(&mut cx);
    assert_eq!(
        page.read_with(&cx, |p, _| p.theme_pref()),
        ThemePref::Auto
    );
    assert_eq!(ui_state::current().theme_mode, "auto");

    /* 4. 通用卡：语言切换即时生效并回灌顶栏（英文） */
    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.set_locale("en", window, cx));
    });
    draw(&mut cx);
    draw(&mut cx);
    assert_eq!(i18n::current(), "en");
    assert_eq!(ui_state::current().locale, "en");
    assert_label(&mut cx, &i18n::t("settings.dnsAdd"), true);
    assert_label(&mut cx, &i18n::t("common.save"), true);
    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.set_locale("zh-Hans", window, cx));
    });
    draw(&mut cx);
    draw(&mut cx);
    assert_eq!(i18n::current(), "zh-Hans");
    assert_label(&mut cx, &i18n::t("settings.dnsAdd"), true);

    /* 5. 代理卡开关：真实点击切换草稿 */
    let terminal_label = i18n::t("settings.terminalProxy");
    assert!(!page.read_with(&cx, |p, _| p.loaded_settings().terminal_proxy_enable));
    click_label(&mut cx, &terminal_label);
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.loaded_settings().terminal_proxy_enable));
    click_label(&mut cx, &terminal_label);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.loaded_settings().terminal_proxy_enable));

    let http_label = i18n::t("settings.httpRedirect");
    assert!(page.read_with(&cx, |p, _| p
        .loaded_settings()
        .enable_http_proxy_to_https));
    click_label(&mut cx, &http_label);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p
        .loaded_settings()
        .enable_http_proxy_to_https));

    let socks_label = i18n::t("settings.socks5Enable");
    assert!(page.read_with(&cx, |p, _| p.loaded_settings().socks5_proxy_enable));
    click_label(&mut cx, &socks_label);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.loaded_settings().socks5_proxy_enable));

    /* 6. 引擎运行中：开关禁用、模式切换忽略；停止后恢复 */
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_state_for_tests(
                EngineStateDto::Running {
                    started_at: chrono::Utc::now(),
                    mode: "System".into(),
                },
                cx,
            );
        });
    });
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.engine_running()));
    click_label(&mut cx, &socks_label);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.loaded_settings().socks5_proxy_enable));
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.select_mode(ProxyMode::Pac, cx));
    });
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().proxy_mode),
        ProxyMode::System
    );
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_state_for_tests(EngineStateDto::Stopped, cx);
            p.select_mode(ProxyMode::Pac, cx);
        });
    });
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.engine_running()));
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().proxy_mode),
        ProxyMode::Pac
    );

    /* 7. DNS 列表：上移/下移、添加、填充默认、删除（顺序同步回设置） */
    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.move_dns_server(0, 1, window, cx));
    });
    draw(&mut cx);
    let moved = page.read_with(&cx, |p, app| p.dns_values(app));
    assert_eq!(
        moved,
        vec![
            "8.8.8.8".to_string(),
            "https://dns.example/dns-query".to_string()
        ]
    );
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().dns.resolver_servers.clone()),
        moved
    );

    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.add_dns_server(window, cx));
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.dns_count()), 3);
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().dns.resolver_servers.clone()),
        vec![
            "8.8.8.8".to_string(),
            "https://dns.example/dns-query".to_string(),
            String::new()
        ]
    );

    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.fill_default_dns(window, cx));
    });
    draw(&mut cx);
    let preset = page.read_with(&cx, |p, app| p.dns_values(app));
    assert_eq!(preset.len(), 6);
    assert_eq!(preset[0], "https://doh.pub/dns-query");
    assert_eq!(preset[5], "114.114.114.114");
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_settings().dns.resolver_servers.clone()),
        preset
    );

    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.remove_dns_server(0, window, cx));
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.dns_count()), 5);
    assert_eq!(
        page.read_with(&cx, |p, app| p.dns_values(app))[0],
        "https://dns.alidns.com/dns-query"
    );

    /* 8. CA 证书卡：未安装 → 安装/导出/诊断/重新生成；已安装 → 移除信任 + 证书信息表 */
    let not_after = chrono::Utc::now() + chrono::Duration::days(365);
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_cert_for_tests(
                Some(CertStatusDto {
                    subject: "Watt Toolkit CA".into(),
                    serial: "AB12".into(),
                    not_after,
                    days_remaining: 365,
                    expired: false,
                    installed: false,
                    warning: None,
                }),
                None,
                cx,
            );
        });
    });
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("settings.install"), true);
    assert_label(&mut cx, &i18n::t("settings.uninstall"), false);
    assert_label(&mut cx, &i18n::t("settings.exportCert"), true);
    assert_label(&mut cx, &i18n::t("settings.certDiagnose"), true);
    assert_label(&mut cx, &i18n::t("settings.regenerate"), true);

    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_cert_for_tests(
                Some(CertStatusDto {
                    subject: "Watt Toolkit CA".into(),
                    serial: "AB12".into(),
                    not_after,
                    days_remaining: 365,
                    expired: false,
                    installed: true,
                    warning: None,
                }),
                Some(CertificateInfo {
                    subject: "CN=Watt Toolkit CA".into(),
                    serial: "AB12".into(),
                    not_before: chrono::Utc::now() - chrono::Duration::days(1),
                    not_after,
                    sha1: "AABBCCDD".into(),
                    sha256: "00112233445566778899AABBCCDDEEFF".into(),
                }),
                cx,
            );
        });
    });
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("settings.install"), false);
    assert_label(&mut cx, &i18n::t("settings.uninstall"), true);

    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_diagnostics_for_tests(
                Some(TrustDiagnostics {
                    cert_file_exists: true,
                    installed: true,
                    same_cn_certs: Some(1),
                    elevated: Some(false),
                    advice: vec!["测试诊断建议".into()],
                }),
                cx,
            );
        });
    });
    draw(&mut cx);

    /* 9. 软件更新卡：保存/检查/手动下载按钮、跳过版本清除、输入回填 */
    let update_settings = UpdateSettings {
        auto_check: false,
        check_interval_hours: 12,
        endpoint: Some("https://mirror.example/latest.json".into()),
        skipped_version: Some("0.5.3".into()),
    };
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.set_update_for_tests(update_settings, cx));
    });
    draw(&mut cx);
    draw(&mut cx);
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_update_settings().check_interval_hours),
        12
    );
    assert!(!page.read_with(&cx, |p, _| p.loaded_update_settings().auto_check));
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_update_settings().endpoint.clone()),
        Some("https://mirror.example/latest.json".to_string())
    );
    let (interval, endpoint) = page.read_with(&cx, |p, app| p.update_inputs_for_tests(app));
    assert_eq!(interval, "12");
    assert_eq!(endpoint, "https://mirror.example/latest.json");
    assert_label(&mut cx, &i18n::t("update.saveSettings"), true);
    assert_label(&mut cx, &i18n::t("update.checkNow"), true);
    assert_label(&mut cx, &i18n::t("update.manualDownload"), true);
    assert_label(&mut cx, &i18n::t("update.autoCheck"), true);
    assert_label(&mut cx, &i18n::t("update.clearSkip"), true);

    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.clear_skipped_version(cx));
    });
    draw(&mut cx);
    assert_eq!(
        page.read_with(&cx, |p, _| p.loaded_update_settings().skipped_version.clone()),
        None
    );
    assert_label(&mut cx, &i18n::t("update.clearSkip"), false);

    click_label(&mut cx, &i18n::t("common.save"));
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.is_saving()));

    /* 10. 离开设置页：顶栏保存按钮隐藏 */
    click_label(&mut cx, "关于");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::About);
    assert_label(&mut cx, &i18n::t("common.save"), false);

    i18n::set_locale("zh-Hans");
    ui_state::reset_for_tests(UiState::default());
    draw(&mut cx);
}

/* ===================== IP 池管理页（M4 四） ===================== */

use watt_config::CommunityHostsSettings;
use watt_service::ip_pool::{DomainPoolDto, PoolDomainDto};
use watt_toolkit_gpui::views::IpPoolPage;

fn pool_page(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<IpPoolPage> {
    shell.read_with(cx, |s, _| {
        s.pool_page().expect("IP 池页应已创建").clone()
    })
}

fn overview_item(pattern: &str, host: &str, sources: &[&str]) -> DomainPoolDto {
    DomainPoolDto {
        pattern: pattern.to_string(),
        host: host.to_string(),
        override_ips: if sources.contains(&"override") {
            vec!["18.65.14.5".into()]
        } else {
            Vec::new()
        },
        dynamic_ips: if sources.contains(&"dynamic") {
            vec!["2.2.2.2".into(), "3.3.3.3".into()]
        } else {
            Vec::new()
        },
        builtin_ips: if sources.contains(&"builtin") {
            vec!["4.4.4.4".into()]
        } else {
            Vec::new()
        },
        sources: sources.iter().map(|s| (*s).to_string()).collect(),
    }
}

#[gpui_kit::test]
fn ip_pool_page_renders_and_interacts(cx: &mut TestAppContext) {
    let _guard = lock_page_tests();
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

    /* 1. 进入 IP 池页：顶栏显示「刷新 IP 池」、隐藏「保存设置」 */
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Accelerator);
    assert_label(&mut cx, &i18n::t("pool.refreshAll"), false);
    click_label(&mut cx, "IP 池管理");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::Pool);
    assert!(shell.read_with(&cx, |s, _| s.pool_page().is_some()));
    assert_label(&mut cx, &i18n::t("pool.refreshAll"), true);
    assert_label(&mut cx, &i18n::t("common.save"), false);

    let page = pool_page(&shell, &cx);
    /* 2. 内置备用池（编译期常量，无服务也加载）：7 组，点分组名展开/收起 */
    assert_eq!(page.read_with(&cx, |p, _| p.builtin_count()), 7);
    let patterns = page.read_with(&cx, |p, _| p.builtin_patterns());
    let first_pattern = patterns[0].clone();
    assert_label(&mut cx, &first_pattern, true);
    click_label(&mut cx, &first_pattern);
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.is_builtin_expanded(&first_pattern)));
    click_label(&mut cx, &first_pattern);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.is_builtin_expanded(&first_pattern)));

    /* 3. 社区源卡：默认启用、表单默认值、开关可点击 */
    assert_label(&mut cx, &i18n::t("pool.communityEnable"), true);
    assert_label(&mut cx, &i18n::t("pool.communitySave"), true);
    assert_label(&mut cx, &i18n::t("pool.communityRefresh"), true);
    assert!(page.read_with(&cx, |p, _| p.community_enabled_state()));
    let (url, interval) = page.read_with(&cx, |p, app| p.community_form_for_tests(app));
    assert_eq!(url, CommunityHostsSettings::default().url);
    assert_eq!(interval, "24");
    // 社区卡位于内置备用池之下，先滚动到可见区域再点击开关
    scroll_window(&mut cx, -360.);
    click_label(&mut cx, &i18n::t("pool.communityEnable"));
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.community_enabled_state()));
    click_label(&mut cx, &i18n::t("pool.communityEnable"));
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.community_enabled_state()));
    scroll_window(&mut cx, 360.);

    // 注入已保存配置：下一帧回填输入框
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_community_for_tests(
                CommunityHostsSettings {
                    enabled: false,
                    url: "https://mirror.example/hosts.json".into(),
                    interval_hours: 12,
                    last_fetch_ms: 1_700_000_000_000,
                    last_error: Some("测试错误".into()),
                },
                cx,
            );
        });
    });
    draw(&mut cx);
    draw(&mut cx);
    let (url, interval) = page.read_with(&cx, |p, app| p.community_form_for_tests(app));
    assert_eq!(url, "https://mirror.example/hosts.json");
    assert_eq!(interval, "12");
    assert!(!page.read_with(&cx, |p, _| p.community_enabled_state()));

    /* 4. 动态池为空：显示空态与「新增域名」，无「清空全部」 */
    assert_eq!(page.read_with(&cx, |p, _| p.domain_count()), 0);
    assert_label(&mut cx, &i18n::t("pool.addDomain"), true);
    assert_label(&mut cx, &i18n::t("pool.clearAll"), false);

    /* 5. 注入域名池与探测结果：行操作、展开逐 IP 状态、不可用清理按钮 */
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| {
            p.set_domains_for_tests(
                vec![
                    PoolDomainDto {
                        host: "figma.com".into(),
                        ips: vec!["1.1.1.1".into(), "2.2.2.2".into()],
                        refreshed_at_ms: 1_700_000_000_000,
                    },
                    PoolDomainDto {
                        host: "office.com".into(),
                        ips: vec!["3.3.3.3".into()],
                        refreshed_at_ms: 0,
                    },
                ],
                cx,
            );
            p.set_probes_for_tests(
                "figma.com",
                vec![
                    ("1.1.1.1".to_string(), Some(35)),
                    ("2.2.2.2".to_string(), None),
                ],
                cx,
            );
            p.set_last_refresh_for_tests(2, 3, 5, cx);
        });
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.domain_count()), 2);
    assert_label(&mut cx, &i18n::t("pool.clearAll"), true);
    assert_label(&mut cx, &format!("{} figma.com", i18n::t("pool.edit")), true);
    assert_label(&mut cx, &format!("{} figma.com", i18n::t("pool.more")), true);
    assert_label(&mut cx, &format!("{} office.com", i18n::t("pool.edit")), true);
    assert_label(&mut cx, "figma.com", true);
    assert_eq!(
        page.read_with(&cx, |p, app| p.probe_status_text("figma.com", "1.1.1.1", app)),
        "35 ms"
    );
    assert_eq!(
        page.read_with(&cx, |p, app| p.probe_status_text("figma.com", "2.2.2.2", app)),
        i18n::t("pool.unreachable")
    );
    assert_eq!(
        page.read_with(&cx, |p, app| p.probe_status_text("figma.com", "9.9.9.9", app)),
        i18n::t("pool.notProbed")
    );
    assert!(page.read_with(&cx, |p, _| p.has_probe("figma.com")));
    assert!(!page.read_with(&cx, |p, _| p.has_probe("office.com")));

    // 展开域名行：逐 IP 移除按钮 + 「移除 1 个不可用 IP」按钮
    click_label(&mut cx, "figma.com");
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.is_host_expanded("figma.com")));
    assert_label(
        &mut cx,
        &format!("{} 1.1.1.1", i18n::t("pool.removeIp")),
        true,
    );
    assert_label(
        &mut cx,
        &format!("{} 2.2.2.2", i18n::t("pool.removeIp")),
        true,
    );
    let prune_label = "移除 1 个不可用 IP figma.com".to_string();
    assert_label(&mut cx, &prune_label, true);
    click_label(&mut cx, "figma.com");
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.is_host_expanded("figma.com")));

    /* 6. 编辑弹层：新增打开 / 空域名校验阻止关闭 / 取消关闭 */
    click_label(&mut cx, &i18n::t("pool.addDomain"));
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.editor_open()));
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.submit_editor(cx));
    });
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.editor_open()));
    assert!(!page.read_with(&cx, |p, _| p.is_saving()));
    click_label(&mut cx, &i18n::t("pool.cancel"));
    draw(&mut cx);
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.editor_open()));

    /* 7. 注入总览：搜索 / 来源筛选 / 分页 / 展开来源分组 */
    let mut overview = vec![
        overview_item(
            "*.figma-demo.example",
            "figma-demo.example",
            &["override", "builtin", "dns"],
        ),
        overview_item(
            "api.figma-demo.example",
            "api.figma-demo.example",
            &["dynamic", "dns"],
        ),
    ];
    for i in 0..18 {
        overview.push(overview_item(
            &format!("h{i}.example"),
            &format!("h{i}.example"),
            &["dns"],
        ));
    }
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.set_overview_for_tests(overview, cx));
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_count()), 20);
    assert_eq!(page.read_with(&cx, |p, _| p.filtered_overview_count()), 20);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_pages()), 2);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_page_no()), 1);
    assert_label(&mut cx, &i18n::t("logs.nextPage"), true);
    assert_label(&mut cx, "*.figma-demo.example", true);

    // 搜索（大小写不敏感）
    cx.update(|window, cx| {
        page.update(cx, |p, cx| {
            p.set_overview_keyword_for_tests("FIGMA-DEMO", window, cx);
        });
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.filtered_overview_count()), 2);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_pages()), 1);

    // 仅 DNS 筛选 + 关键词 → 无结果
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.set_overview_source_index_for_tests(4, cx));
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_source_index()), 4);
    assert_eq!(page.read_with(&cx, |p, _| p.filtered_overview_count()), 0);

    // 清空关键词：18 条仅 DNS，回到 2 页
    cx.update(|window, cx| {
        page.update(cx, |p, cx| {
            p.set_overview_keyword_for_tests("", window, cx);
        });
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.filtered_overview_count()), 18);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_pages()), 2);

    // 切回全部：20 条；翻到第 2 页再翻回
    cx.update(|_window, cx| {
        page.update(cx, |p, cx| p.set_overview_source_index_for_tests(0, cx));
    });
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.filtered_overview_count()), 20);
    // 分页条位于总览表格底部：向下滚动后再点击上一页/下一页
    scroll_window(&mut cx, -620.);
    click_label(&mut cx, &i18n::t("logs.nextPage"));
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_page_no()), 2);
    click_label(&mut cx, &i18n::t("logs.prevPage"));
    draw(&mut cx);
    assert_eq!(page.read_with(&cx, |p, _| p.overview_page_no()), 1);

    // 展开总览来源分组（先滚回总览表格顶部）
    scroll_window(&mut cx, 620.);
    scroll_window(&mut cx, -180.);
    click_label(&mut cx, "*.figma-demo.example");
    draw(&mut cx);
    assert!(page.read_with(&cx, |p, _| p.is_overview_expanded("figma-demo.example")));
    click_label(&mut cx, "*.figma-demo.example");
    draw(&mut cx);
    assert!(!page.read_with(&cx, |p, _| p.is_overview_expanded("figma-demo.example")));

    /* 8. 离开 IP 池页：顶栏「刷新 IP 池」隐藏，页面实例缓存保留 */
    click_label(&mut cx, "关于");
    draw(&mut cx);
    assert_eq!(shell.read_with(&cx, |s, _| s.active_page()), Page::About);
    assert_label(&mut cx, &i18n::t("pool.refreshAll"), false);
    assert!(shell.read_with(&cx, |s, _| s.pool_page().is_some()));

    i18n::set_locale("zh-Hans");
    ui_state::reset_for_tests(UiState::default());
    draw(&mut cx);
}

/* ===================== M5 更新 UI（横幅 / 顶栏红点 / 弹窗 / 关于与设置入口） ===================== */

use watt_service::update::UpdateInfoDto;
use watt_toolkit_gpui::update::UpdateStatus;

fn update_info(version: &str) -> UpdateInfoDto {
    UpdateInfoDto {
        version: version.to_string(),
        current_version: "0.6.0".to_string(),
        date: Some("2026-12-29T00:00:00Z".to_string()),
        body: Some("## 更新说明\n\n- 测试条目一\n- 测试条目二".to_string()),
        endpoint: None,
    }
}

#[gpui_kit::test]
fn update_ui_banner_modal_about_and_settings_flow(cx: &mut TestAppContext) {
    let _guard = lock_page_tests();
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

    let store = shell.read_with(&cx, |s, _| s.update_store().clone());

    /* 1. 初始 idle：顶栏更新入口存在；无更新提示、无横幅 */
    assert_label(&mut cx, &i18n::t("update.title"), true);
    assert!(!store.read_with(&cx, |s, _| s.should_notify()));
    assert!(!store.read_with(&cx, |s, _| s.is_checking()));
    assert_eq!(store.read_with(&cx, |s, _| s.status()), UpdateStatus::Idle);

    /* 2. 注入可用更新：首页显示 UpdateBanner（文案/查看详情/稍后） */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_available_for_tests(update_info("9.9.9"), cx);
        });
    });
    draw(&mut cx);
    assert!(store.read_with(&cx, |s, _| s.should_notify()));
    click_label(&mut cx, "首页");
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("update.viewDetail"), true);
    assert_label(&mut cx, &i18n::t("update.later"), true);

    /* 3. 关于页：可用更新时显示「检查更新」+「查看详情」，隐藏「手动下载」 */
    click_label(&mut cx, "关于");
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("update.checkNow"), true);
    assert_label(&mut cx, &i18n::t("update.viewDetail"), true);
    assert_label(&mut cx, &i18n::t("update.manualDownload"), false);

    /* 4. 点击「查看详情」打开全局更新弹窗：标题/版本/更新源/说明/按钮 */
    click_label(&mut cx, &i18n::t("update.viewDetail"));
    draw(&mut cx);
    assert!(store.read_with(&cx, |s, _| s.modal_open()));
    assert_label(&mut cx, &i18n::t("update.close"), true);
    assert_label(&mut cx, &i18n::t("update.installNow"), true);
    assert_label(&mut cx, &i18n::t("update.skipVersion"), true);
    assert_label(&mut cx, &i18n::t("update.later"), true);
    assert_label(&mut cx, &i18n::t("update.manualDownload"), false);

    /* 5. 下载中：显示进度与忙碌态，隐藏稍后/跳过/安装/关闭（不可关闭） */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_progress_for_tests(
                5 * 1024 * 1024,
                Some(10 * 1024 * 1024),
                1024.0 * 1024.0,
                Some(5),
                cx,
            );
        });
    });
    draw(&mut cx);
    assert!(store.read_with(&cx, |s, _| s.is_busy()));
    assert_label(&mut cx, &i18n::t("update.installNow"), false);
    assert_label(&mut cx, &i18n::t("update.skipVersion"), false);
    assert_label(&mut cx, &i18n::t("update.close"), false);
    assert_label(&mut cx, &i18n::t("update.later"), false);
    assert_label(&mut cx, &i18n::t("update.downloading"), true);

    /* 6. 失败态：显示重试 + 检查更新/手动下载链接；隐藏立即更新 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_status_for_tests(UpdateStatus::Error, Some("测试错误".into()), cx);
        });
    });
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("update.retry"), true);
    assert_label(&mut cx, &i18n::t("update.installNow"), false);
    assert_label(&mut cx, &i18n::t("update.checkNow"), true);
    assert_label(&mut cx, &i18n::t("update.manualDownload"), true);
    assert_label(&mut cx, &i18n::t("update.skipVersion"), true);

    /* 7. 跳过此版本：关闭弹窗、写入 skippedVersion、横幅与红点消失 */
    click_label(&mut cx, &i18n::t("update.skipVersion"));
    draw(&mut cx);
    assert!(!store.read_with(&cx, |s, _| s.modal_open()));
    assert_eq!(
        store.read_with(&cx, |s, _| s.settings().skipped_version.clone()),
        Some("9.9.9".to_string())
    );
    assert!(!store.read_with(&cx, |s, _| s.should_notify()));
    assert_eq!(store.read_with(&cx, |s, _| s.status()), UpdateStatus::Idle);
    assert_label(&mut cx, &i18n::t("update.installNow"), false);

    /* 8. 清除跳过后重新可用：弹窗 X 关闭不设置 dismissed（横幅仍提示） */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            let mut settings = s.settings().clone();
            settings.skipped_version = None;
            s.adopt_settings(settings, cx);
            s.set_available_for_tests(update_info("9.9.9"), cx);
        });
        store.update(cx, |s, cx| s.open_modal(cx));
    });
    draw(&mut cx);
    assert!(store.read_with(&cx, |s, _| s.modal_open()));
    click_label(&mut cx, &i18n::t("update.close"));
    draw(&mut cx);
    assert!(!store.read_with(&cx, |s, _| s.modal_open()));
    assert!(store.read_with(&cx, |s, _| s.should_notify()));

    /* 8b. Esc 关闭：非忙碌态 Esc 关闭弹窗；下载中 Esc 无效 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| s.open_modal(cx));
    });
    draw(&mut cx);
    draw(&mut cx); // defer_in 把焦点交给弹窗遮罩层
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert!(
        !store.read_with(&cx, |s, _| s.modal_open()),
        "非忙碌态 Esc 应关闭更新弹窗"
    );

    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.open_modal(cx);
            s.set_progress_for_tests(1, Some(10), 1.0, Some(9), cx);
        });
    });
    draw(&mut cx);
    draw(&mut cx);
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert!(
        store.read_with(&cx, |s, _| s.modal_open()),
        "下载中 Esc 不应关闭更新弹窗"
    );
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_available_for_tests(update_info("9.9.9"), cx);
            s.close_modal(cx);
        });
    });
    draw(&mut cx);

    /* 9. 「稍后」：关闭弹窗且本次会话不再提示 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| s.open_modal(cx));
    });
    draw(&mut cx);
    click_label(&mut cx, &i18n::t("update.later"));
    draw(&mut cx);
    assert!(!store.read_with(&cx, |s, _| s.modal_open()));
    assert!(!store.read_with(&cx, |s, _| s.should_notify()));

    /* 10. 关于页无更新/已是新版本：显示「手动下载」、隐藏「查看详情」 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_available_for_tests(update_info("9.9.9"), cx);
            s.set_status_for_tests(UpdateStatus::UpToDate, None, cx);
        });
    });
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("update.viewDetail"), false);
    assert_label(&mut cx, &i18n::t("update.manualDownload"), true);

    /* 11. 设置页更新卡：有可用更新时出现「查看详情」，点击可打开弹窗 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_available_for_tests(update_info("9.9.9"), cx);
        });
    });
    click_label(&mut cx, "设置");
    draw(&mut cx);
    scroll_window(&mut cx, -1600.0);
    draw(&mut cx);
    assert_label(&mut cx, &i18n::t("update.viewDetail"), true);
    click_label(&mut cx, &i18n::t("update.viewDetail"));
    draw(&mut cx);
    assert!(store.read_with(&cx, |s, _| s.modal_open()));
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| s.close_modal(cx));
    });
    draw(&mut cx);
    assert!(!store.read_with(&cx, |s, _| s.modal_open()));

    /* 12. 顶栏入口点击（无服务环境）：非可用态触发检查并落入错误态 */
    cx.update(|_window, cx| {
        store.update(cx, |s, cx| {
            s.set_status_for_tests(UpdateStatus::UpToDate, None, cx);
        });
    });
    draw(&mut cx);
    click_label(&mut cx, &i18n::t("update.title"));
    draw(&mut cx);
    assert_eq!(store.read_with(&cx, |s, _| s.status()), UpdateStatus::Error);
    assert!(store
        .read_with(&cx, |s, _| s.error().unwrap_or("").contains("更新服务")));

    i18n::set_locale("zh-Hans");
    ui_state::reset_for_tests(UiState::default());
    draw(&mut cx);
}
