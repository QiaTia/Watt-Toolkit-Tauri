//! M3 应用外壳：Sidebar（6 项导航 + 折叠 + 引擎状态徽标/启停）+ 顶栏（折叠按钮、页面标题、
//! 语言与主题选择）+ 内容占位区。
//!
//! 对齐旧版 `ui/src/App.vue` + `AppHeader.vue` 的布局与行为：
//! - 首次落地页：引擎未运行时进入「网络加速」，运行中进入「首页」（Vue router 的 landing 规则）；
//! - 主题三态（浅色/深色/跟随系统）与 5 语言切换即时生效并持久化到 `Settings/UiState.json`；
//! - 侧栏折叠态持久化；
//! - 页面内容在 M4 逐页迁移，M3 仅以占位内容验证外壳与导航。

use gpui_kit::assets::IconName;
use gpui_kit::component::badge::Badge;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Icon, IndexPath, InteractiveElementExt as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use watt_service::engine::EngineStateDto;

use crate::theme::ThemePref;
use crate::ui_state;
use crate::update::{UpdateStore, UpdateToastKind};
use crate::views::{
    AboutPage, AcceleratorPage, HomePage, IpPoolPage, LogsPage, SettingsEvent, SettingsPage,
    UpdateModal,
};

/// 侧栏展开宽度
const SIDEBAR_WIDTH: Pixels = px(212.);
/// 侧栏折叠宽度（Mac 图标栏）
const COLLAPSED_SIDEBAR_WIDTH: Pixels = px(68.);
/// 顶栏高度（与 `main.rs` 的 macOS `traffic_light_position` 配套）
const TOP_BAR_HEIGHT: Pixels = px(48.);

/// 主导航页面（顺序与旧版侧栏一致）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Accelerator,
    Pool,
    Settings,
    Logs,
    About,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Home,
        Page::Accelerator,
        Page::Pool,
        Page::Settings,
        Page::Logs,
        Page::About,
    ];

    /// 标题的 i18n key（`nav.*`）
    pub fn label_key(self) -> &'static str {
        match self {
            Page::Home => "nav.home",
            Page::Accelerator => "nav.accelerator",
            Page::Pool => "nav.pool",
            Page::Settings => "nav.settings",
            Page::Logs => "nav.logs",
            Page::About => "nav.about",
        }
    }

    /// 侧栏图标（Lucide，旧版 antd 图标的等价映射）
    pub fn icon(self) -> IconName {
        match self {
            Page::Home => IconName::House,
            Page::Accelerator => IconName::Rocket,
            Page::Pool => IconName::Network,
            Page::Settings => IconName::Settings,
            Page::Logs => IconName::FileText,
            Page::About => IconName::Info,
        }
    }

    /// 侧栏菜单项稳定 id（测试与无障碍定位用）
    pub fn element_id(self) -> &'static str {
        match self {
            Page::Home => "nav-home",
            Page::Accelerator => "nav-accelerator",
            Page::Pool => "nav-pool",
            Page::Settings => "nav-settings",
            Page::Logs => "nav-logs",
            Page::About => "nav-about",
        }
    }
}

/// 调试构建：解析 `WATT_GPUI_PAGE` 指定的首屏页面（release 不编译此函数）
#[cfg(debug_assertions)]
fn debug_start_page() -> Option<Page> {
    let raw = std::env::var("WATT_GPUI_PAGE").ok()?;
    match raw.as_str() {
        "home" => Some(Page::Home),
        "accelerator" => Some(Page::Accelerator),
        "pool" => Some(Page::Pool),
        "settings" => Some(Page::Settings),
        "logs" | "logs-runtime" => Some(Page::Logs),
        "about" => Some(Page::About),
        _ => None,
    }
}

/// 应用外壳视图
pub struct Shell {
    active: Page,
    collapsed: bool,
    engine_running: bool,
    theme_pref: ThemePref,
    theme_select: Entity<SelectState<Vec<String>>>,
    locale_select: Entity<SelectState<Vec<String>>>,
    /// 语言切换后需要重建主题下拉的显示名（在 render 后用 `defer_in` 执行）
    refresh_theme_select: bool,
    /// 语言切换后同步顶栏语言下拉的选中项（设置页内切语言时）
    refresh_locale_select: bool,
    /// 顶栏改动主题/语言后同步设置页控件（在 render 后用 `defer_in` 执行）
    sync_settings_page: bool,
    /// macOS 自绘顶栏手动拖动标记（`app_owns_titlebar_drag: true` 时配合 `start_window_move`）
    titlebar_should_move: bool,
    // 页面视图：按需创建（首次进入该页时初始化），切页保留各自状态
    about_page: Option<Entity<AboutPage>>,
    home_page: Option<Entity<HomePage>>,
    logs_page: Option<Entity<LogsPage>>,
    accelerator_page: Option<Entity<AcceleratorPage>>,
    settings_page: Option<Entity<SettingsPage>>,
    pool_page: Option<Entity<IpPoolPage>>,
    /// 全局更新状态机（顶栏红点 / 首页横幅 / 关于页 / 设置页 / 更新弹窗共用）
    update_store: Entity<UpdateStore>,
    /// 全局更新弹窗（按需遮罩渲染在根节点最上层）
    update_modal: Entity<UpdateModal>,
    _subscriptions: Vec<Subscription>,
    _appearance_sub: Subscription,
}

fn theme_options() -> Vec<String> {
    ThemePref::ALL
        .iter()
        .map(|pref| crate::i18n::t(pref.label_key()))
        .collect()
}

fn locale_options() -> Vec<String> {
    crate::i18n::LOCALES
        .iter()
        .map(|l| l.label.to_string())
        .collect()
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 关闭按钮 → 隐藏到托盘（对齐 Tauri `CloseRequested`: prevent_close + hide）：
        // 引擎继续在后台运行，真正退出只走托盘菜单「退出」（cx.quit）→ main 收尾清理。
        window.on_window_should_close(cx, |window, cx| {
            !crate::single_instance::intercept_close_request(window, cx)
        });

        let state = ui_state::current();
        let theme_pref = ThemePref::parse(&state.theme_mode);
        // 先应用主题（含品牌色 + 原生标题栏明暗），Shell 首帧即为正确配色
        crate::theme::apply(cx, theme_pref, Some(window));

        let services = crate::services::try_services();
        let engine_running = crate::services::is_engine_running();
        // landing 规则：引擎未运行默认进加速页，运行中进首页
        #[allow(unused_mut)]
        let mut active = if engine_running {
            Page::Home
        } else {
            Page::Accelerator
        };
        // 调试构建：`WATT_GPUI_PAGE=about|home|logs|logs-runtime|pool|settings|accelerator`
        // 覆盖首屏页面（真机截图 / 排查用；release 构建不读取该变量）
        #[cfg(debug_assertions)]
        if let Some(page) = debug_start_page() {
            active = page;
        }

        let theme_select = cx.new(|cx| {
            SelectState::new(
                theme_options(),
                Some(IndexPath::new(theme_pref.index())),
                window,
                cx,
            )
        });
        let locale_select = cx.new(|cx| {
            SelectState::new(
                locale_options(),
                Some(IndexPath::new(crate::i18n::index_of(&state.locale))),
                window,
                cx,
            )
        });
        // 全局更新 store（内部负责加载更新设置与 5s 后静默自动检查）与更新弹窗视图
        let update_store = cx.new(UpdateStore::new);
        let update_modal = cx.new(|cx| UpdateModal::new(update_store.clone(), cx));

        let mut subscriptions = Vec::new();
        // store 变化（红点 / 弹窗开合 / 检查状态）驱动外壳重绘
        subscriptions.push(cx.observe(&update_store, |_this, _store, cx| cx.notify()));
        // 主题：立即生效 + 持久化
        subscriptions.push(cx.subscribe(
            &theme_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(label)) = event {
                    if let Some(pref) = ThemePref::from_label(label) {
                        this.set_theme_pref(pref, cx);
                    }
                }
            },
        ));
        // 语言：立即生效 + 持久化；主题下拉的中文/英文显示名需随之刷新（延迟到 render 之后）
        subscriptions.push(cx.subscribe(
            &locale_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(label)) = event {
                    if let Some(option) = crate::i18n::LOCALES.iter().find(|l| l.label == label) {
                        crate::i18n::set_locale(option.code);
                        this.refresh_theme_select = true;
                        this.sync_settings_page = true;
                        this.update_store.update(cx, |_, cx| cx.notify());
                        cx.notify();
                    }
                }
            },
        ));

        // 引擎状态：与托盘/引擎共用 `watt-service` 事件总线（无服务时降级为静态未运行）
        if let Some(services) = services {
            let mut rx = services.events.subscribe_engine_state();
            cx.spawn(async move |this, cx| {
                while rx.changed().await.is_ok() {
                    let running = matches!(
                        services.engine_get_state().await,
                        Ok(EngineStateDto::Running { .. })
                    );
                    let updated = this.update(cx, |this, cx| {
                        if this.engine_running != running {
                            this.engine_running = running;
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        // 系统外观变化：仅「跟随系统」时重算主题
        let weak = cx.entity().downgrade();
        let appearance_sub = window.observe_window_appearance(move |window, cx| {
            let pref = ThemePref::parse(&ui_state::current().theme_mode);
            if pref == ThemePref::Auto {
                crate::theme::apply(cx, pref, Some(window));
                let _ = weak.update(cx, |_this, cx| cx.notify());
            }
        });

        let mut this = Self {
            active,
            collapsed: state.sidebar_collapsed,
            engine_running,
            theme_pref,
            theme_select,
            locale_select,
            refresh_theme_select: false,
            refresh_locale_select: false,
            sync_settings_page: false,
            titlebar_should_move: false,
            about_page: None,
            home_page: None,
            logs_page: None,
            accelerator_page: None,
            settings_page: None,
            pool_page: None,
            update_store,
            update_modal,
            _subscriptions: subscriptions,
            _appearance_sub: appearance_sub,
        };
        // 首屏落地页按需创建
        this.ensure_page(active, window, cx);
        this
    }

    /// 按需创建目标页面的视图实体（M4 已迁移：关于 / 首页 / 日志；其余为占位）
    fn ensure_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Page::About => {
                if self.about_page.is_none() {
                    let store = self.update_store.clone();
                    self.about_page = Some(cx.new(|cx| AboutPage::new(Some(store), cx)));
                }
            }
            Page::Home => {
                if self.home_page.is_none() {
                    let store = self.update_store.clone();
                    self.home_page = Some(cx.new(|cx| HomePage::new(store, cx)));
                }
            }
            Page::Logs => {
                if self.logs_page.is_none() {
                    let page = cx.new(|cx| LogsPage::new(window, cx));
                    // 调试构建：`WATT_GPUI_PAGE=logs-runtime` 首屏直接落在运行日志 Tab
                    #[cfg(debug_assertions)]
                    if std::env::var("WATT_GPUI_PAGE").as_deref() == Ok("logs-runtime") {
                        page.update(cx, |page, cx| page.set_tab_for_tests(true, cx));
                    }
                    self.logs_page = Some(page);
                }
            }
            Page::Accelerator => {
                if self.accelerator_page.is_none() {
                    self.accelerator_page =
                        Some(cx.new(|cx| AcceleratorPage::new(window, cx)));
                }
            }
            Page::Settings => {
                if self.settings_page.is_none() {
                    let store = self.update_store.clone();
                    let page = cx.new(|cx| SettingsPage::new(window, cx, store));
                    // 设置页内切主题/语言：同步顶栏状态与下拉（页面本身已应用变更）
                    let sub = cx.subscribe(
                        &page,
                        |this, _page, event: &SettingsEvent, cx| {
                            match event {
                                SettingsEvent::ThemePrefChanged(pref) => {
                                    this.theme_pref = *pref;
                                    this.refresh_theme_select = true;
                                }
                                SettingsEvent::LocaleChanged(_) => {
                                    this.refresh_theme_select = true;
                                    this.refresh_locale_select = true;
                                    this.update_store.update(cx, |_, cx| cx.notify());
                                }
                            }
                            cx.notify();
                        },
                    );
                    self._subscriptions.push(sub);
                    self.settings_page = Some(page);
                }
            }
            Page::Pool => {
                if self.pool_page.is_none() {
                    self.pool_page = Some(cx.new(|cx| IpPoolPage::new(window, cx)));
                }
            }
        }
    }

    /// 当前页面（无头测试断言用）
    pub fn active_page(&self) -> Page {
        self.active
    }

    /// 侧栏是否折叠（无头测试断言用）
    pub fn is_sidebar_collapsed(&self) -> bool {
        self.collapsed
    }

    /// 当前主题偏好（无头测试断言用）
    pub fn theme_pref(&self) -> ThemePref {
        self.theme_pref
    }

    /// 引擎运行态（无头测试断言用）
    pub fn engine_running(&self) -> bool {
        self.engine_running
    }

    /// 关于页视图（未进入过该页为 `None`；无头测试断言用）
    pub fn about_page(&self) -> Option<&Entity<AboutPage>> {
        self.about_page.as_ref()
    }

    /// 首页视图（未进入过该页为 `None`；无头测试断言用）
    pub fn home_page(&self) -> Option<&Entity<HomePage>> {
        self.home_page.as_ref()
    }

    /// 日志页视图（未进入过该页为 `None`；无头测试断言用）
    pub fn logs_page(&self) -> Option<&Entity<LogsPage>> {
        self.logs_page.as_ref()
    }

    /// 加速页视图（lang 规则的默认落地页；无头测试断言用）
    pub fn accelerator_page(&self) -> Option<&Entity<AcceleratorPage>> {
        self.accelerator_page.as_ref()
    }

    /// 设置页视图（无头测试断言用）
    pub fn settings_page(&self) -> Option<&Entity<SettingsPage>> {
        self.settings_page.as_ref()
    }

    /// IP 池管理页视图（无头测试断言用）
    pub fn pool_page(&self) -> Option<&Entity<IpPoolPage>> {
        self.pool_page.as_ref()
    }

    /// 全局更新状态机（无头测试断言用）
    pub fn update_store(&self) -> &Entity<UpdateStore> {
        &self.update_store
    }

    /// 全局更新弹窗视图（无头测试断言用）
    pub fn update_modal(&self) -> &Entity<UpdateModal> {
        &self.update_modal
    }

    /// 切页（侧栏点击）
    pub fn set_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != page {
            self.active = page;
            // 页面实体按需创建并缓存：已存在的设置相关页面在切回时重新读盘同步，
            // 避免沿用启动时旧快照启动引擎或覆盖另一页面刚保存的配置
            let existing = match page {
                Page::Accelerator => self.accelerator_page.is_some(),
                Page::Settings => self.settings_page.is_some(),
                _ => false,
            };
            self.ensure_page(page, window, cx);
            if existing {
                match page {
                    Page::Accelerator => {
                        if let Some(p) = &self.accelerator_page {
                            p.update(cx, |p, cx| p.reload_settings(cx));
                        }
                    }
                    Page::Settings => {
                        if let Some(p) = &self.settings_page {
                            p.update(cx, |p, cx| p.reload_settings(cx));
                        }
                    }
                    _ => {}
                }
            }
            cx.notify();
        }
    }

    /// 切换主题偏好：立即应用 + 持久化
    pub fn set_theme_pref(&mut self, pref: ThemePref, cx: &mut Context<Self>) {
        self.theme_pref = pref;
        ui_state::update(|s| s.theme_mode = pref.as_str().to_string());
        crate::theme::apply(cx, pref, None);
        // 顶栏改了主题：若设置页已创建，下一帧同步其分段选中态
        self.sync_settings_page = true;
        cx.notify();
    }

    /// 折叠 / 展开侧栏：持久化
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.collapsed = !self.collapsed;
        let collapsed = self.collapsed;
        ui_state::update(|s| s.sidebar_collapsed = collapsed);
        cx.notify();
    }

    fn render_top_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let fg = cx.theme().foreground;
        let muted_fg = cx.theme().muted_foreground;
        let neutral_hover = crate::theme::neutral_hover(cx);
        let active_bg = cx.theme().foreground.opacity(0.11);
        let title = crate::i18n::t(self.active.label_key());
        let show_save = self.active == Page::Settings;
        let show_pool_refresh = self.active == Page::Pool;
        let save_loading = self
            .settings_page
            .as_ref()
            .map(|p| p.read(cx).is_saving())
            .unwrap_or(false);
        let save_label = crate::i18n::t("common.save");
        let (update_notify, update_checking) = {
            let store = self.update_store.read(cx);
            (store.should_notify(), store.is_checking())
        };
        let update_title = crate::i18n::t("update.title");
        let update_button = Button::new("topbar-update-check")
            .ghost()
            .small()
            .icon(IconName::CloudDownload)
            .loading(update_checking)
            .tooltip(update_title.clone())
            .accessibility_label(update_title)
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_store
                    .update(cx, |store, cx| store.check_and_open(cx));
            }));
        let update_entry: AnyElement = if update_notify {
            Badge::new().dot().child(update_button).into_any_element()
        } else {
            update_button.into_any_element()
        };
        let pool_refreshing = self
            .pool_page
            .as_ref()
            .map(|p| p.read(cx).is_refreshing())
            .unwrap_or(false);
        let pool_refresh_label = crate::i18n::t("pool.refreshAll");
        let toggle_tip = crate::i18n::t("common.toggleSidebar");

        h_flex()
            .w_full()
            .h(TOP_BAR_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(border)
            .bg(crate::theme::sidebar_bg(cx))
            // macOS：左侧留出原生红绿灯区域（不挂 Drag 命中，原生按钮与系统悬停提示完整保留）；
            // 侧栏切换按钮紧跟在红绿灯后面（对应参考图箭头位置）。
            .when(cfg!(target_os = "macos"), |el| {
                el.child(div().w(px(74.)).h_full().flex_shrink_0())
            })
            .when(!cfg!(target_os = "macos"), |el| {
                el.child(div().w(px(10.)).h_full().flex_shrink_0())
            })
            .child(
                div()
                    .id("sidebar-toggle")
                    .accessibility_id("sidebar-toggle")
                    .role(Role::Button)
                    .aria_label("sidebar-toggle")
                    .w(px(32.))
                    .h(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(neutral_hover).text_color(fg))
                    .active(move |s| s.bg(active_bg).text_color(fg))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
                    .tooltip(move |window, cx| Tooltip::new(toggle_tip.clone()).build(window, cx))
                    .child(Icon::new(IconName::PanelLeft).size(px(18.)))
                    .test_support(),
            )
            .child(
                div()
                    .pl_3()
                    .pr_2()
                    .flex_shrink_0()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                // 空白拖拽带（内部无交互控件，避免 HTCAPTION 抢占子控件点击）
                div()
                    .id("shell-drag-strip")
                    .flex_1()
                    .min_w(px(16.))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .when(cfg!(target_os = "macos"), |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| this.titlebar_should_move = true),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| this.titlebar_should_move = false),
                        )
                        .on_mouse_down_out(cx.listener(|this, _, _, _| {
                            this.titlebar_should_move = false;
                        }))
                        .on_mouse_move(cx.listener(
                            |this, event: &MouseMoveEvent, window, _| {
                                if event.pressed_button != Some(MouseButton::Left) {
                                    this.titlebar_should_move = false;
                                } else if this.titlebar_should_move {
                                    this.titlebar_should_move = false;
                                    window.start_window_move();
                                }
                            },
                        ))
                        .on_double_click(|_, window, _| window.titlebar_double_click())
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .pr_3()
                    .flex_shrink_0()
                    .child(update_entry)
                    .when(show_save, |el| {
                        el.child(
                            Button::new("settings-save")
                                .primary()
                                .small()
                                .loading(save_loading)
                                .label(save_label.clone())
                                .accessibility_label(save_label)
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    if let Some(page) = this.settings_page.clone() {
                                        page.update(cx, |page, cx| page.save_proxy(cx));
                                    }
                                })),
                        )
                    })
                    .when(show_pool_refresh, |el| {
                        el.child(
                            Button::new("pool-refresh-all")
                                .primary()
                                .small()
                                .icon(IconName::RotateCw)
                                .loading(pool_refreshing)
                                .label(pool_refresh_label.clone())
                                .accessibility_label(pool_refresh_label)
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    if let Some(page) = this.pool_page.clone() {
                                        page.update(cx, |page, cx| page.refresh_all(cx));
                                    }
                                })),
                        )
                    })
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(18.))
                            .mx_1()
                            .bg(border)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .flex_shrink_0()
                            .child(Select::new(&self.locale_select).small()),
                    )
                    .child(
                        div()
                            .w(px(128.))
                            .flex_shrink_0()
                            .child(Select::new(&self.theme_select).small()),
                    ),
            )
            // Windows 自绘右上最小化 / 最大化(还原) / 关闭三个按钮（macOS 用原生红绿灯）
            .when(!cfg!(target_os = "macos"), |el| {
                el.child(self.render_window_controls(window, cx))
            })
    }

    /// 非 macOS 平台的自绘窗口控制按钮（Windows 走 `WindowControlArea` 原生 NC 命中，
    /// 自带原生点击语义、Snap Layouts 与关闭拦截；Linux 退回普通点击回调）。
    fn render_window_controls(&self, window: &mut Window, cx: &App) -> Div {
        let fg = cx.theme().foreground;
        let hover_bg = crate::theme::neutral_hover(cx);
        let press_bg = cx.theme().foreground.opacity(0.12);
        let close_bg = rgb(0xe81123).into();
        let close_press = rgb(0xc42b1c).into();
        let white: Hsla = rgb(0xffffff).into();
        let maximized = window.is_maximized();

        let make_btn = |id: &'static str,
                        area: WindowControlArea,
                        icon: IconName,
                        label: String,
                        close: bool| {
            let base_bg = hover_bg;
            let press = press_bg;
            let icon_hover_color = if close { white } else { fg };
            let hover_background = if close { close_bg } else { base_bg };
            let active_background = if close { close_press } else { press };
            let base = div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .w(px(46.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_default()
                .text_color(fg)
                .hover(move |s| s.bg(hover_background).text_color(icon_hover_color))
                .active(move |s| s.bg(active_background).text_color(icon_hover_color))
                .child(Icon::new(icon).size(px(15.)))
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx));

            #[cfg(windows)]
            let base = base
                .window_control_area(area)
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    window.prevent_default();
                });
            #[cfg(not(windows))]
            let base = base.on_click(move |_, window, _| match area {
                WindowControlArea::Min => window.minimize_window(),
                WindowControlArea::Max => window.zoom_window(),
                WindowControlArea::Close => window.remove_window(),
                WindowControlArea::Drag => {}
            });
            base
        };

        h_flex()
            .h_full()
            .flex_shrink_0()
            .items_center()
            .child(make_btn(
                "window-minimize",
                WindowControlArea::Min,
                IconName::WindowMinimize,
                crate::i18n::t("common.minimize"),
                false,
            ))
            .child(make_btn(
                "window-maximize",
                WindowControlArea::Max,
                if maximized {
                    IconName::WindowRestore
                } else {
                    IconName::WindowMaximize
                },
                crate::i18n::t(if maximized {
                    "common.restore"
                } else {
                    "common.maximize"
                }),
                false,
            ))
            .child(make_btn(
                "window-close",
                WindowControlArea::Close,
                IconName::WindowClose,
                crate::i18n::t("common.closeToTray"),
                true,
            ))
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let width = if self.collapsed {
            COLLAPSED_SIDEBAR_WIDTH
        } else {
            SIDEBAR_WIDTH
        };
        let border = cx.theme().border;
        let muted_fg = cx.theme().muted_foreground;
        let collapsed = self.collapsed;

        v_flex()
            .w(width)
            .flex_shrink_0()
            .h_full()
            .bg(crate::theme::sidebar_bg(cx))
            .border_r_1()
            .border_color(border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .pt_4()
                    .pb_3()
                    .when(collapsed, |el| el.justify_center().px_0().gap_0())
                    .child(
                        img(crate::assets::APP_ICON)
                            .size(px(32.))
                            .rounded(px(8.))
                            .flex_shrink_0(),
                    )
                    .when(!collapsed, |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Watt Toolkit"),
                        )
                    }),
            )
            .when(!collapsed, |el| {
                el.child(
                    div()
                        .px_4()
                        .pt_2()
                        .pb_2()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg)
                        .child(crate::i18n::t("shell.nav")),
                )
            })
            .child(
                v_flex()
                    .w_full()
                    .px_2()
                    .gap_1()
                    .flex_1()
                    .min_h_0()
                    .children(Page::ALL.into_iter().map(|page| self.render_nav_item(page, cx))),
            )
            .child(self.render_sidebar_footer(cx))
    }

    fn render_nav_item(&self, page: Page, cx: &mut Context<Self>) -> AnyElement {
        let active = self.active == page;
        let collapsed = self.collapsed;
        let label = crate::i18n::t(page.label_key());
        let tip = label.clone();
        let primary = cx.theme().primary;
        let text_color = if active { primary } else { cx.theme().foreground };
        let icon_color = if active { primary } else { cx.theme().muted_foreground };
        let base_bg = if active {
            crate::theme::primary_soft(cx)
        } else {
            cx.theme().transparent
        };
        let hover_bg = if active {
            primary.opacity(if cx.theme().is_dark() { 0.26 } else { 0.16 })
        } else {
            crate::theme::neutral_hover(cx)
        };

        let mut item = h_flex()
            .id(page.element_id())
            .role(Role::Button)
            .aria_label(label.clone())
            .w_full()
            .h(px(38.))
            .flex_shrink_0()
            .items_center()
            .gap_3()
            .px_3()
            .rounded(px(10.))
            .cursor_pointer()
            .bg(base_bg)
            .hover(move |s| s.bg(hover_bg))
            .when(collapsed, |el| el.justify_center().px_0().gap_0())
            .child(Icon::new(page.icon()).size(px(18.)).text_color(icon_color))
            .when(!collapsed, |el| {
                el.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(text_color)
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(label),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_page(page, window, cx);
            }));
        if collapsed {
            // 折叠态保留图标悬停提示引导（与 macOS 工具栏图标提示一致）
            item = item.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        }
        item.test_support().into_any_element()
    }

    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let collapsed = self.collapsed;
        let running = self.engine_running;
        let muted = cx.theme().muted_foreground;
        let status_color = if running {
            cx.theme().success
        } else {
            muted
        };
        let status_text = crate::i18n::t(if running {
            "state.running"
        } else {
            "state.stopped"
        });
        let toggle_label = crate::i18n::t(if running {
            "accel.stop"
        } else {
            "accel.start"
        });

        if collapsed {
            let tip = format!("{status_text} · {toggle_label}");
            return v_flex()
                .w_full()
                .px_2()
                .py_3()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("engine-toggle")
                        .role(Role::Button)
                        .aria_label(toggle_label.clone())
                        .size(px(38.))
                        .rounded(px(10.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(crate::theme::soft_surface(cx))
                        .hover(move |s| s.bg(crate::theme::neutral_hover(cx)))
                        .on_click(|_, _, _| crate::services::toggle_accelerate())
                        .tooltip(move |window, cx| {
                            Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .child(
                            Icon::new(IconName::Power)
                                .size(px(17.))
                                .text_color(status_color),
                        ),
                );
        }

        v_flex().w_full().px_3().py_3().child(
            v_flex()
                .w_full()
                .p_3()
                .gap_3()
                .rounded(px(12.))
                .bg(crate::theme::soft_surface(cx))
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(div().size(px(8.)).rounded_full().bg(status_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(cx.theme().foreground)
                                .child(status_text),
                        ),
                )
                .child(
                    Button::new("engine-toggle")
                        .small()
                        .w_full()
                        .icon(IconName::Power)
                        .label(toggle_label)
                        .when(!running, |b| b.primary())
                        .on_click(cx.listener(|_this, _, _, _cx| {
                            crate::services::toggle_accelerate();
                        })),
                ),
        )
    }
    /// 当前页内容：已迁移页面渲染对应视图实体，未迁移页面显示占位说明
    fn render_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view = match self.active {
            Page::About => self.about_page.clone().map(|p| p.into_any_element()),
            Page::Home => self.home_page.clone().map(|p| p.into_any_element()),
            Page::Logs => self.logs_page.clone().map(|p| p.into_any_element()),
            Page::Accelerator => self.accelerator_page.clone().map(|p| p.into_any_element()),
            Page::Settings => self.settings_page.clone().map(|p| p.into_any_element()),
            Page::Pool => self.pool_page.clone().map(|p| p.into_any_element()),
        };
        match view {
            Some(view) => view,
            None => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::i18n::t("shell.placeholder")),
                )
                .into_any_element(),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 更新模块异步结果提示（手动检查已是最新 / 失败）：统一由外壳弹出，各入口不重复布线
        let update_toast = self
            .update_store
            .update(cx, |store, _| store.take_pending_toast());
        if let Some((kind, message)) = update_toast {
            cx.defer_in(window, move |_this, window, cx| match kind {
                UpdateToastKind::Info => crate::widgets::toast::info(window, cx, message),
                UpdateToastKind::Error => crate::widgets::toast::error(window, cx, message),
            });
        }
        let modal_open = self.update_store.read(cx).modal_open();
        let update_modal = self.update_modal.clone();
        // 语言/主题同步：刷新顶栏下拉显示与选中项，并把变更回灌设置页控件
        if self.refresh_theme_select || self.refresh_locale_select || self.sync_settings_page {
            let refresh_theme = self.refresh_theme_select;
            let refresh_locale = self.refresh_locale_select;
            let sync_settings = self.sync_settings_page;
            self.refresh_theme_select = false;
            self.refresh_locale_select = false;
            self.sync_settings_page = false;
            cx.defer_in(window, move |this, window, cx| {
                if refresh_theme {
                    let options = theme_options();
                    let index = Some(IndexPath::new(this.theme_pref.index()));
                    let select = this.theme_select.clone();
                    select.update(cx, |state, cx| {
                        state.set_items(options, window, cx);
                        state.set_selected_index(index, window, cx);
                    });
                }
                if refresh_locale {
                    let options = locale_options();
                    let index = Some(IndexPath::new(crate::i18n::index_of(crate::i18n::current())));
                    let select = this.locale_select.clone();
                    select.update(cx, |state, cx| {
                        state.set_items(options, window, cx);
                        state.set_selected_index(index, window, cx);
                    });
                }
                if sync_settings {
                    if let Some(page) = this.settings_page.clone() {
                        page.update(cx, |page, cx| page.sync_from_ui_state(window, cx));
                    }
                }
            });
        }

        let background = cx.theme().background;
        let foreground = cx.theme().foreground;

        v_flex()
            .relative()
            .size_full()
            .bg(background)
            .text_color(foreground)
            .child(self.render_top_bar(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(background)
                            .child(
                                v_flex()
                                    .id("shell-content")
                                    .flex_1()
                                    .min_h_0()
                                    .p_5()
                                    .child(self.render_page(cx)),
                            ),
                    ),
            )
            .when(modal_open, |el| el.child(update_modal))
    }
}
