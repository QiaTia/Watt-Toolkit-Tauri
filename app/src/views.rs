//! M0 组件冒烟页：Sidebar + Input（中文 IME）+ Select + Switch + AlertDialog + DataTable。
//!
//! 这是技术切片，不承载业务：6 个导航项仅切换标题，内容区固定为冒烟面板。
//! 正式页面迁移见 doc/gpui-migration-plan.md 的 M4。

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    button::Button,
    h_flex, v_flex, ActiveTheme as _, IndexPath, Sizable as _, Theme, ThemeMode, WindowExt as _,
};
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    Home,
    Accelerate,
    Pool,
    Settings,
    Logs,
    About,
}

const ALL_NAV: [Nav; 6] = [
    Nav::Home,
    Nav::Accelerate,
    Nav::Pool,
    Nav::Settings,
    Nav::Logs,
    Nav::About,
];

impl Nav {
    fn label(self) -> &'static str {
        match self {
            Nav::Home => "首页",
            Nav::Accelerate => "网络加速",
            Nav::Pool => "IP 池管理",
            Nav::Settings => "设置",
            Nav::Logs => "日志",
            Nav::About => "关于",
        }
    }
}

/* ===================== 表格数据（模拟 IpPoolPage 主表） ===================== */

struct PoolRow {
    host: &'static str,
    source: &'static str,
    ips: usize,
}

impl PoolRow {
    fn text(&self, col: usize) -> SharedString {
        match col {
            0 => self.host.into(),
            1 => self.source.into(),
            2 => self.ips.to_string().into(),
            _ => "编辑 / 更多".into(),
        }
    }
}

struct PoolTable {
    rows: Vec<PoolRow>,
}

impl PoolTable {
    fn new() -> Self {
        Self {
            rows: vec![
                PoolRow {
                    host: "github.com",
                    source: "DNS + 探测",
                    ips: 12,
                },
                PoolRow {
                    host: "api.github.com",
                    source: "内置备用池",
                    ips: 6,
                },
                PoolRow {
                    host: "raw.githubusercontent.com",
                    source: "手动覆盖",
                    ips: 3,
                },
            ],
        }
    }
}

impl TableDelegate for PoolTable {
    fn columns_count(&self, _: &App) -> usize {
        4
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            0 => Column::new("host", "域名").width(px(320.)),
            1 => Column::new("source", "来源").width(px(120.)),
            2 => Column::new("ips", "IP 数").width(px(90.)),
            _ => Column::new("actions", "操作").width(px(110.)),
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self
            .rows
            .get(row_ix)
            .map(|r| r.text(col_ix))
            .unwrap_or_default();
        div().child(text)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        self.rows.get(row_ix).map(|r| r.text(col_ix))
    }
}

/* ===================== 根视图 ===================== */

pub struct RootView {
    active: Nav,
    collapsed: bool,
    input: Entity<InputState>,
    theme_select: Entity<SelectState<Vec<String>>>,
    table: Entity<TableState<PoolTable>>,
    auto_start: bool,
    _theme_sub: Subscription,
}

impl RootView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 关闭按钮 → 隐藏到托盘（M0：Win32 SW_HIDE；失败回退最小化）。真正退出走托盘菜单 / cx.quit()
        window.on_window_should_close(cx, |window, _cx| {
            if !crate::single_instance::hide_main_window() {
                window.minimize_window();
            }
            false
        });

        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("中文输入法测试：在此输入中文，并检查光标/组字")
        });

        let theme_options = vec!["浅色".to_string(), "深色".to_string()];
        let theme_select = cx.new(|cx| {
            SelectState::new(theme_options, Some(IndexPath::default()), window, cx)
        });

        let table = cx.new(|cx| {
            TableState::new(PoolTable::new(), window, cx).cell_selectable(true)
        });

        let _theme_sub = cx.subscribe(
            &theme_select,
            |_this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let mode = if value == "深色" {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    };
                    Theme::change(mode, None, cx);
                    cx.notify();
                }
            },
        );

        Self {
            active: Nav::Pool,
            collapsed: false,
            input,
            theme_select,
            table,
            auto_start: false,
            _theme_sub,
        }
    }
}

impl Render for RootView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Sidebar::new("watt-nav")
                    .collapsible(SidebarCollapsible::Icon)
                    .collapsed(self.collapsed)
                    .header(div().px_4().py_3().child("Watt Toolkit"))
                    .footer(
                        div()
                            .p_3()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("引擎：未启动（M0 占位）"),
                    )
                    .child(
                        SidebarGroup::new("导航").child(SidebarMenu::new().children(
                            ALL_NAV.into_iter().map(|nav| {
                                SidebarMenuItem::new(nav.label())
                                    .active(self.active == nav)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.active = nav;
                                        cx.notify();
                                    }))
                            }),
                        )),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .p_6()
                    .gap_4()
                    .child(div().text_xl().child(self.active.label()))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().w(px(240.)).child(Input::new(&self.input)))
                            .child(
                                div()
                                    .w(px(140.))
                                    .child(Select::new(&self.theme_select).small()),
                            )
                            .child(
                                Switch::new("auto-start")
                                    .label("自动启动（占位）")
                                    .checked(self.auto_start)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.auto_start = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("confirm-dialog")
                                    .label("二次确认（AlertDialog）")
                                    .on_click(cx.listener(|_this, _, window, cx| {
                                        window.open_alert_dialog(cx, |alert, _, _| {
                                            alert
                                                .title("从 IP 池移除域名")
                                                .description("确定移除 github.com 吗？该操作不可撤销。")
                                                .confirm()
                                                .ok_text("移除")
                                                .cancel_text("取消")
                                                .show_cancel(true)
                                        });
                                    })),
                            )
                            .child(
                                Button::new("theme-toggle")
                                    .label("切换明暗")
                                    .on_click(cx.listener(|_this, _, _, cx| {
                                        let next = match cx.theme().mode {
                                            ThemeMode::Dark => ThemeMode::Light,
                                            ThemeMode::Light => ThemeMode::Dark,
                                        };
                                        Theme::change(next, None, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(DataTable::new(&self.table).stripe(true)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("M0 冒烟：Sidebar / Input(IME) / Select / Switch / AlertDialog / DataTable"),
                    ),
            )
    }
}
