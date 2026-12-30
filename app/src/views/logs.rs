//! 日志页（对齐 `ui/src/views/LogsPage.vue`）：
//! 「访问日志 / 运行日志」双 Tab，各自带过滤工具栏（关键字 / 方法 / 状态码 / 处置 / 级别）、
//! 自动刷新开关（2s 轮询当前激活 Tab）、刷新 / 清空、分页表格（20/50/100/200 每页）。
//!
//! 访问日志来自引擎的环形缓冲（`proxy_access_logs`，无引擎时为空），
//! 运行日志来自 tracing 采集缓冲（`runtime_logs`，进程级常驻）。

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, IndexPath, Sizable as _,
};
use gpui_kit::*;
use watt_service::logs::{AccessLogEntry, AccessLogFilter, Disposition};
use watt_service::runtime_log::{RuntimeLogEntry, RuntimeLogFilter};

use super::{card, format_bytes, format_time_ms, pager, service_call};

const METHOD_OPTIONS: [&str; 6] = ["GET", "POST", "PUT", "DELETE", "HEAD", "OPTIONS"];
const STATUS_CLASSES: [(&str, u16, u16); 4] = [
    ("2xx", 200, 299),
    ("3xx", 300, 399),
    ("4xx", 400, 499),
    ("5xx", 500, 599),
];
const LEVEL_OPTIONS: [&str; 5] = ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
const PAGE_SIZES: [usize; 4] = [20, 50, 100, 200];

/// 处置分类的 i18n key（顺序与 [`DISPOSITIONS`] 对应）
const DISPOSITION_KEYS: [&str; 4] = [
    "logs.dispMatched",
    "logs.dispDefault",
    "logs.dispUnmatched",
    "logs.dispLocal",
];
const DISPOSITIONS: [Disposition; 4] = [
    Disposition::Matched,
    Disposition::Default,
    Disposition::Unmatched,
    Disposition::Local,
];

fn disposition_index(d: Disposition) -> usize {
    DISPOSITIONS.iter().position(|x| *x == d).unwrap_or(1)
}

fn disposition_by_label(label: &str) -> Option<Disposition> {
    DISPOSITION_KEYS
        .iter()
        .position(|key| crate::i18n::t(key) == label)
        .map(|i| DISPOSITIONS[i])
}

fn disposition_label(d: Disposition) -> String {
    crate::i18n::t(DISPOSITION_KEYS[disposition_index(d)])
}

fn disposition_items() -> Vec<String> {
    DISPOSITION_KEYS.iter().map(|k| crate::i18n::t(k)).collect()
}

fn status_filter_by_label(label: &str) -> Option<(u16, u16)> {
    STATUS_CLASSES
        .iter()
        .find(|(name, _, _)| *name == label)
        .map(|(_, min, max)| (*min, *max))
}

fn size_items() -> Vec<String> {
    PAGE_SIZES.iter().map(|n| n.to_string()).collect()
}

fn size_index(size: usize) -> usize {
    PAGE_SIZES.iter().position(|n| *n == size).unwrap_or(1)
}

/// 状态码标签配色（对齐 antd tag color：2xx success / 3xx processing / 4xx warning / 5xx error）
fn status_tag(status: u16) -> Tag {
    let tag = match status {
        500.. => Tag::danger(),
        400..=499 => Tag::warning(),
        300..=399 => Tag::info(),
        200..=299 => Tag::success(),
        _ => Tag::secondary(),
    };
    tag.child(status.to_string())
}

/// 日志级别标签配色
fn level_tag(level: &str) -> Tag {
    let tag = match level {
        "ERROR" => Tag::danger(),
        "WARN" => Tag::warning(),
        "INFO" => Tag::success(),
        "DEBUG" => Tag::info(),
        _ => Tag::secondary(),
    };
    tag.child(level.to_string())
}

fn empty_state(cx: &App) -> AnyElement {
    h_flex()
        .w_full()
        .py_8()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(crate::i18n::t("logs.empty"))
        .into_any_element()
}

/* ===================== 访问日志表格 ===================== */

struct AccessTable {
    rows: Vec<AccessLogEntry>,
}

impl TableDelegate for AccessTable {
    fn columns_count(&self, _: &App) -> usize {
        8
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            0 => Column::new("time", crate::i18n::t("logs.colTime")).width(px(148.)),
            1 => Column::new("method", crate::i18n::t("logs.colMethod")).width(px(62.)),
            2 => Column::new("host", crate::i18n::t("logs.colHost")).width(px(168.)),
            3 => Column::new("path", crate::i18n::t("logs.colPath")).min_width(px(150.)),
            4 => Column::new("status", crate::i18n::t("logs.colStatus")).width(px(62.)),
            5 => Column::new("down", crate::i18n::t("logs.colDown")).width(px(80.)),
            6 => Column::new("latency", crate::i18n::t("logs.colLatency")).width(px(74.)),
            _ => Column::new("disposition", crate::i18n::t("logs.colDisposition")).width(px(92.)),
        }
    }

    /// path 列吃掉剩余宽度
    fn fill_column(&self, col_ix: usize, _: &App) -> bool {
        col_ix == 3
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        let entry = self.rows.get(row)?;
        Some(
            match col {
                0 => format_time_ms(entry.ts_ms),
                1 => entry.method.clone(),
                2 => entry.host.clone(),
                3 => entry.path.clone(),
                4 => entry.status.to_string(),
                5 => format_bytes(entry.down_bytes),
                6 => format!("{} ms", entry.latency_ms),
                _ => disposition_label(entry.disposition),
            }
            .into(),
        )
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(entry) = self.rows.get(row) else {
            return div().into_any_element();
        };
        match col {
            0 => div()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .child(format_time_ms(entry.ts_ms))
                .into_any_element(),
            1 => div()
                .text_xs()
                .child(entry.method.clone())
                .into_any_element(),
            2 => div()
                .text_xs()
                .truncate()
                .child(entry.host.clone())
                .into_any_element(),
            3 => div()
                .text_xs()
                .truncate()
                .child(entry.path.clone())
                .into_any_element(),
            4 => status_tag(entry.status).into_any_element(),
            5 => div()
                .text_xs()
                .child(format_bytes(entry.down_bytes))
                .into_any_element(),
            6 => div()
                .text_xs()
                .child(format!("{} ms", entry.latency_ms))
                .into_any_element(),
            _ => Tag::secondary()
                .child(disposition_label(entry.disposition))
                .into_any_element(),
        }
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        empty_state(cx)
    }
}

/* ===================== 运行日志表格 ===================== */

struct RuntimeTable {
    rows: Vec<RuntimeLogEntry>,
}

impl TableDelegate for RuntimeTable {
    fn columns_count(&self, _: &App) -> usize {
        4
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            0 => Column::new("time", crate::i18n::t("logs.colTime")).width(px(148.)),
            1 => Column::new("level", crate::i18n::t("logs.colLevel")).width(px(70.)),
            2 => Column::new("target", crate::i18n::t("logs.colTarget")).width(px(190.)),
            _ => Column::new("message", crate::i18n::t("logs.colMessage")).min_width(px(220.)),
        }
    }

    /// message 列吃掉剩余宽度
    fn fill_column(&self, col_ix: usize, _: &App) -> bool {
        col_ix == 3
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        let entry = self.rows.get(row)?;
        Some(
            match col {
                0 => format_time_ms(entry.ts_ms),
                1 => entry.level.clone(),
                2 => entry.target.clone(),
                _ => entry.message.clone(),
            }
            .into(),
        )
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(entry) = self.rows.get(row) else {
            return div().into_any_element();
        };
        match col {
            0 => div()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .child(format_time_ms(entry.ts_ms))
                .into_any_element(),
            1 => level_tag(&entry.level).into_any_element(),
            2 => div()
                .text_xs()
                .truncate()
                .child(entry.target.clone())
                .into_any_element(),
            _ => div()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .child(entry.message.clone())
                .into_any_element(),
        }
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        empty_state(cx)
    }
}

/* ===================== 页面 ===================== */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogsTab {
    Access,
    Runtime,
}

impl LogsTab {
    fn index(self) -> usize {
        match self {
            LogsTab::Access => 0,
            LogsTab::Runtime => 1,
        }
    }

    fn from_index(ix: usize) -> Self {
        if ix == 0 {
            LogsTab::Access
        } else {
            LogsTab::Runtime
        }
    }
}

pub struct LogsPage {
    tab: LogsTab,
    /// 上次渲染时的界面语言（用于刷新本地化的下拉项与占位符）
    locale: &'static str,

    /* 访问日志 */
    access_keyword: Entity<InputState>,
    access_method_select: Entity<SelectState<Vec<String>>>,
    access_status_select: Entity<SelectState<Vec<String>>>,
    access_disposition_select: Entity<SelectState<Vec<String>>>,
    access_size_select: Entity<SelectState<Vec<String>>>,
    access_method_filter: Option<String>,
    access_status_filter: Option<(u16, u16)>,
    access_disposition_filter: Option<Disposition>,
    access_auto: bool,
    access_page: usize,
    access_size: usize,
    access_total: usize,
    access_loading: bool,
    access_rows: Vec<AccessLogEntry>,
    access_table: Entity<TableState<AccessTable>>,

    /* 运行日志 */
    runtime_keyword: Entity<InputState>,
    runtime_level_select: Entity<SelectState<Vec<String>>>,
    runtime_size_select: Entity<SelectState<Vec<String>>>,
    runtime_level_filter: Option<String>,
    runtime_auto: bool,
    runtime_page: usize,
    runtime_size: usize,
    runtime_total: usize,
    runtime_rows: Vec<RuntimeLogEntry>,
    runtime_table: Entity<TableState<RuntimeTable>>,

    _subscriptions: Vec<Subscription>,
}

impl LogsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = crate::i18n::current();

        let access_keyword = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::t("logs.keywordPlaceholder"))
        });
        let runtime_keyword = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::t("logs.runtimeKeywordPlaceholder"))
        });
        let access_method_select = cx.new(|cx| {
            SelectState::new(
                METHOD_OPTIONS.iter().map(|s| s.to_string()).collect(),
                None,
                window,
                cx,
            )
        });
        let access_status_select = cx.new(|cx| {
            SelectState::new(
                STATUS_CLASSES.iter().map(|(k, _, _)| k.to_string()).collect(),
                None,
                window,
                cx,
            )
        });
        let access_disposition_select =
            cx.new(|cx| SelectState::new(disposition_items(), None, window, cx));
        let runtime_level_select = cx.new(|cx| {
            SelectState::new(
                LEVEL_OPTIONS.iter().map(|s| s.to_string()).collect(),
                None,
                window,
                cx,
            )
        });
        let access_size_select = cx.new(|cx| {
            SelectState::new(size_items(), Some(IndexPath::new(size_index(50))), window, cx)
        });
        let runtime_size_select = cx.new(|cx| {
            SelectState::new(size_items(), Some(IndexPath::new(size_index(50))), window, cx)
        });
        let access_table =
            cx.new(|cx| TableState::new(AccessTable { rows: Vec::new() }, window, cx));
        let runtime_table =
            cx.new(|cx| TableState::new(RuntimeTable { rows: Vec::new() }, window, cx));

        let mut this = Self {
            tab: LogsTab::Access,
            locale,
            access_keyword,
            access_method_select,
            access_status_select,
            access_disposition_select,
            access_size_select,
            access_method_filter: None,
            access_status_filter: None,
            access_disposition_filter: None,
            access_auto: true,
            access_page: 1,
            access_size: 50,
            access_total: 0,
            access_loading: false,
            access_rows: Vec::new(),
            access_table,
            runtime_keyword,
            runtime_level_select,
            runtime_size_select,
            runtime_level_filter: None,
            runtime_auto: true,
            runtime_page: 1,
            runtime_size: 50,
            runtime_total: 0,
            runtime_rows: Vec::new(),
            runtime_table,
            _subscriptions: Vec::new(),
        };

        // ---- 访问日志过滤订阅 ----
        let sub = cx.subscribe_in(
            &this.access_keyword,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::PressEnter { .. } => this.apply_access_filter(cx),
                // 清空输入框（cleanable）时同样立即应用过滤
                InputEvent::Change if input.read(cx).value().is_empty() => {
                    this.apply_access_filter(cx);
                }
                _ => {}
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.access_method_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                this.access_method_filter = value.clone();
                this.apply_access_filter(cx);
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.access_status_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                this.access_status_filter = value.as_deref().and_then(status_filter_by_label);
                this.apply_access_filter(cx);
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.access_disposition_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                this.access_disposition_filter = value.as_deref().and_then(disposition_by_label);
                this.apply_access_filter(cx);
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.access_size_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    if let Ok(size) = value.parse::<usize>() {
                        this.access_size = size;
                        this.apply_access_filter(cx);
                    }
                }
            },
        );
        this._subscriptions.push(sub);

        // ---- 运行日志过滤订阅 ----
        let sub = cx.subscribe_in(
            &this.runtime_keyword,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::PressEnter { .. } => this.apply_runtime_filter(cx),
                InputEvent::Change if input.read(cx).value().is_empty() => {
                    this.apply_runtime_filter(cx);
                }
                _ => {}
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.runtime_level_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                this.runtime_level_filter = value.clone();
                this.apply_runtime_filter(cx);
            },
        );
        this._subscriptions.push(sub);

        let sub = cx.subscribe(
            &this.runtime_size_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    if let Ok(size) = value.parse::<usize>() {
                        this.runtime_size = size;
                        this.apply_runtime_filter(cx);
                    }
                }
            },
        );
        this._subscriptions.push(sub);

        // 首次加载：访问日志（无服务时为空）+ 运行日志；生产环境开启 2s 自动刷新
        this.reload_access(cx);
        this.reload_runtime(cx);
        if crate::services::try_services().is_some() {
            this.spawn_auto_refresh(cx);
        }

        this
    }

    /* ---------- 访问日志加载 ---------- */

    fn apply_access_filter(&mut self, cx: &mut Context<Self>) {
        self.access_page = 1;
        self.reload_access(cx);
    }

    fn reload_access(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        let keyword = self.access_keyword.read(cx).value().trim().to_string();
        let filter = AccessLogFilter {
            keyword: (!keyword.is_empty()).then_some(keyword),
            method: self.access_method_filter.clone(),
            status_min: self.access_status_filter.map(|(min, _)| min),
            status_max: self.access_status_filter.map(|(_, max)| max),
            disposition: self.access_disposition_filter,
        };
        let (page, size) = (self.access_page, self.access_size);
        self.access_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.proxy_access_logs(filter, page, size).await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.access_loading = false;
                match res {
                    Some(Ok(page)) => {
                        this.access_total = page.total;
                        this.access_rows = page.items;
                        let rows = this.access_rows.clone();
                        this.access_table.update(cx, |state, cx| {
                            state.delegate_mut().rows = rows;
                            state.refresh(cx);
                        });
                    }
                    Some(Err(e)) => tracing::warn!("加载访问日志失败: {e}"),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_access(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.proxy_access_logs_clear().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Some(Ok(())) => {
                        this.access_page = 1;
                        this.reload_access(cx);
                    }
                    Some(Err(e)) => tracing::warn!("清空访问日志失败: {e}"),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 运行日志加载 ---------- */

    fn apply_runtime_filter(&mut self, cx: &mut Context<Self>) {
        self.runtime_page = 1;
        self.reload_runtime(cx);
    }

    fn reload_runtime(&mut self, cx: &mut Context<Self>) {
        let keyword = self.runtime_keyword.read(cx).value().trim().to_string();
        let filter = RuntimeLogFilter {
            keyword: (!keyword.is_empty()).then_some(keyword),
            min_level: self.runtime_level_filter.clone(),
        };
        let page =
            watt_service::logs::runtime_logs(filter, self.runtime_page, self.runtime_size);
        self.runtime_total = page.total;
        self.runtime_rows = page.items;
        let rows = self.runtime_rows.clone();
        self.runtime_table.update(cx, |state, cx| {
            state.delegate_mut().rows = rows;
            state.refresh(cx);
        });
        cx.notify();
    }

    fn clear_runtime(&mut self, cx: &mut Context<Self>) {
        watt_service::logs::runtime_logs_clear();
        self.runtime_page = 1;
        self.reload_runtime(cx);
    }

    /* ---------- 自动刷新（2s 轮询当前激活 Tab） ---------- */

    fn spawn_auto_refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let updated = this.update(cx, |this, cx| match this.tab {
                LogsTab::Access => {
                    if this.access_auto && !this.access_loading {
                        this.reload_access(cx);
                    }
                }
                LogsTab::Runtime => {
                    if this.runtime_auto {
                        this.reload_runtime(cx);
                    }
                }
            });
            if updated.is_err() {
                break;
            }
        })
        .detach();
    }

    /* ---------- 渲染辅助 ---------- */

    fn toolbar_button(
        id: &'static str,
        icon: gpui_kit::assets::IconName,
        label: String,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .small()
            .icon(icon)
            .label(label.clone())
            .accessibility_label(label)
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }

    fn render_access_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let loading = self.access_loading;
        let auto = self.access_auto;
        let total = self.access_total;
        let page = self.access_page;
        let total_pages = total.div_ceil(self.access_size.max(1)).max(1);

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div().w(px(184.)).flex_shrink_0().child(
                            Input::new(&self.access_keyword)
                                .small()
                                .cleanable(true)
                                .aria_label(crate::i18n::t("logs.keywordPlaceholder")),
                        ),
                    )
                    .child(
                        div().w(px(88.)).flex_shrink_0().child(
                            Select::new(&self.access_method_select)
                                .small()
                                .cleanable(true)
                                .placeholder(crate::i18n::t("logs.method")),
                        ),
                    )
                    .child(
                        div().w(px(96.)).flex_shrink_0().child(
                            Select::new(&self.access_status_select)
                                .small()
                                .cleanable(true)
                                .placeholder(crate::i18n::t("logs.status")),
                        ),
                    )
                    .child(
                        div().w(px(112.)).flex_shrink_0().child(
                            Select::new(&self.access_disposition_select)
                                .small()
                                .cleanable(true)
                                .placeholder(crate::i18n::t("logs.disposition")),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(crate::i18n::t("logs.autoRefresh")),
                            )
                            .child(
                                Switch::new("access-auto-refresh")
                                    .checked(auto)
                                    .small()
                                    .accessibility_label(crate::i18n::t("logs.autoRefresh"))
                                    .on_click(cx.listener(|this, checked, _, cx| {
                                        this.access_auto = *checked;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        Self::toolbar_button(
                            "access-refresh",
                            gpui_kit::assets::IconName::RotateCw,
                            crate::i18n::t("logs.refresh"),
                            cx,
                            |this, cx| this.reload_access(cx),
                        )
                        .disabled(loading),
                    )
                    .child(
                        Self::toolbar_button(
                            "access-clear",
                            gpui_kit::assets::IconName::Trash,
                            crate::i18n::t("logs.clear"),
                            cx,
                            |this, cx| this.clear_access(cx),
                        )
                        .danger(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(DataTable::new(&self.access_table).stripe(true)),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(rust_i18n::t!("logs.total", total = total).to_string()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().w(px(76.)).child(
                                    Select::new(&self.access_size_select)
                                        .small()
                                        .accessibility_label("page-size"),
                                ),
                            )
                            .child(pager(
                                "access-pager",
                                page,
                                total_pages,
                                cx.listener(|this, _, _, cx| {
                                    if this.access_page > 1 {
                                        this.access_page -= 1;
                                        this.reload_access(cx);
                                    }
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.access_page += 1;
                                    this.reload_access(cx);
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_runtime_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let auto = self.runtime_auto;
        let total = self.runtime_total;
        let page = self.runtime_page;
        let total_pages = total.div_ceil(self.runtime_size.max(1)).max(1);

        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div().w(px(184.)).flex_shrink_0().child(
                            Input::new(&self.runtime_keyword)
                                .small()
                                .cleanable(true)
                                .aria_label(crate::i18n::t("logs.runtimeKeywordPlaceholder")),
                        ),
                    )
                    .child(
                        div().w(px(96.)).flex_shrink_0().child(
                            Select::new(&self.runtime_level_select)
                                .small()
                                .cleanable(true)
                                .placeholder(crate::i18n::t("logs.level")),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(crate::i18n::t("logs.autoRefresh")),
                            )
                            .child(
                                Switch::new("runtime-auto-refresh")
                                    .checked(auto)
                                    .small()
                                    .accessibility_label(crate::i18n::t("logs.autoRefresh"))
                                    .on_click(cx.listener(|this, checked, _, cx| {
                                        this.runtime_auto = *checked;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Self::toolbar_button(
                        "runtime-refresh",
                        gpui_kit::assets::IconName::RotateCw,
                        crate::i18n::t("logs.refresh"),
                        cx,
                        |this, cx| this.reload_runtime(cx),
                    ))
                    .child(
                        Self::toolbar_button(
                            "runtime-clear",
                            gpui_kit::assets::IconName::Trash,
                            crate::i18n::t("logs.clear"),
                            cx,
                            |this, cx| this.clear_runtime(cx),
                        )
                        .danger(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(DataTable::new(&self.runtime_table).stripe(true)),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(rust_i18n::t!("logs.total", total = total).to_string()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().w(px(76.)).child(
                                    Select::new(&self.runtime_size_select)
                                        .small()
                                        .accessibility_label("page-size"),
                                ),
                            )
                            .child(pager(
                                "runtime-pager",
                                page,
                                total_pages,
                                cx.listener(|this, _, _, cx| {
                                    if this.runtime_page > 1 {
                                        this.runtime_page -= 1;
                                        this.reload_runtime(cx);
                                    }
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.runtime_page += 1;
                                    this.reload_runtime(cx);
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    /// 语言切换：刷新本地化下拉项（处置分类）与输入框占位符
    fn refresh_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.locale = crate::i18n::current();
        let disp_items = disposition_items();
        let disp_selected = self
            .access_disposition_filter
            .map(|d| IndexPath::new(disposition_index(d)));
        let kw_placeholder = crate::i18n::t("logs.keywordPlaceholder");
        let runtime_kw_placeholder = crate::i18n::t("logs.runtimeKeywordPlaceholder");
        cx.defer_in(window, move |this, window, cx| {
            this.access_disposition_select.update(cx, |state, cx| {
                state.set_items(disp_items, window, cx);
                state.set_selected_index(disp_selected, window, cx);
            });
            this.access_keyword
                .update(cx, |state, cx| state.set_placeholder(kw_placeholder, window, cx));
            this.runtime_keyword.update(cx, |state, cx| {
                state.set_placeholder(runtime_kw_placeholder, window, cx)
            });
            cx.notify();
        });
    }

    /* ---------- 无头测试断言用 ---------- */

    /// 当前激活的 Tab 是否为运行日志
    pub fn on_runtime_tab(&self) -> bool {
        self.tab == LogsTab::Runtime
    }

    /// 当前页访问日志条数
    pub fn access_row_count(&self) -> usize {
        self.access_rows.len()
    }

    /// 当前页运行日志条数
    pub fn runtime_row_count(&self) -> usize {
        self.runtime_rows.len()
    }

    /// 运行日志总条数
    pub fn runtime_total(&self) -> usize {
        self.runtime_total
    }

    /// 访问日志当前页
    pub fn access_page(&self) -> usize {
        self.access_page
    }

    /// 无头测试：直接设置运行日志最低级别过滤并重载
    #[doc(hidden)]
    pub fn set_runtime_level_filter_for_tests(
        &mut self,
        level: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.runtime_level_filter = level.map(str::to_string);
        self.apply_runtime_filter(cx);
    }

    /// 无头测试：切换到指定 Tab
    #[doc(hidden)]
    pub fn set_tab_for_tests(&mut self, runtime: bool, cx: &mut Context<Self>) {
        self.tab = if runtime {
            LogsTab::Runtime
        } else {
            LogsTab::Access
        };
        cx.notify();
    }
}

impl Render for LogsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.locale != crate::i18n::current() {
            self.refresh_locale(window, cx);
        }

        let tab = self.tab;
        let content = match tab {
            LogsTab::Access => self.render_access_tab(cx),
            LogsTab::Runtime => self.render_runtime_tab(cx),
        };

        v_flex().id("page-logs").size_full().child(
            card(cx)
                .flex_1()
                .min_h_0()
                .p_4()
                .gap_3()
                .child(
                    TabBar::new("logs-tabs")
                        .underline()
                        .selected_index(tab.index())
                        .on_click(cx.listener(|this, ix: &usize, _, cx| {
                            this.tab = LogsTab::from_index(*ix);
                            cx.notify();
                        }))
                        .children([
                            Tab::new().label(crate::i18n::t("logs.accessTab")),
                            Tab::new().label(crate::i18n::t("logs.runtimeTab")),
                        ]),
                )
                .child(content),
        )
    }
}
