//! IP 池管理页（对齐 `ui/src/views/IpPoolPage.vue` + `stores/ipPool.ts`）：
//! - 域名 IP 池：动态池/手工池列表（可展开查看逐 IP 探测状态、移除 IP、一键清理不可用 IP）、
//!   新增/编辑域名弹层、删除域名与清空全部二次确认；顶栏「刷新 IP 池」由 Shell 触发 `refresh_all`
//! - 加速域名 IP 总览：搜索、来源筛选（全部/覆盖 IP/动态池/内置备用池/仅 DNS）、分页（15/页）、
//!   可展开查看各来源 IP 列表
//! - 内置备用池：只读分组列表（可展开查看 IP）
//! - 社区 GitHub Hosts 源：启用开关 / 源地址 / 间隔（小时）表单、保存、立即拉取、上次更新与错误提示
//!
//! 数据来源：`watt_service::ip_pool`（列表/保存/删除/清空/刷新/探测）、
//! `AppServices::ip_pool_refresh` / `ip_pool_domain_overview`、社区源设置与拉取。
//! 所有写操作成功后与 Vue `ipPool` store 一致：重载列表并重算总览。

use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{
    Input, InputEvent, InputState, Textarea, TextareaState,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, Context, Div, Entity, FontWeight, Hsla,
    SharedString, Subscription, WeakEntity, Window,
};
use watt_config::CommunityHostsSettings;
use watt_service::community_hosts::CommunityHostsForm;
use watt_service::ip_pool::{BuiltinPoolDto, DomainPoolDto, PoolDomainDto};

use super::{card, hint, icon_card_title, mono, pager, service_call};
use crate::widgets::confirm::{confirm, ConfirmOptions};

/// 总览每页条数（对齐 Vue `pagination.pageSize = 15`）
const PAGE_SIZE: usize = 15;
/// 社区源间隔上限（对齐 Vue `a-input-number :max="720"`）
const MAX_COMMUNITY_INTERVAL_HOURS: u64 = 720;
/// 社区源地址占位（对齐 Vue 模板字面量）
const COMMUNITY_URL_PLACEHOLDER: &str = "https://hosts.gitcdn.top/hosts.json";
/// 无服务环境（无头测试 / 启动失败降级）的兜底错误文案
const SERVICE_UNAVAILABLE: &str = "服务未初始化";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

fn show_toast(kind: ToastKind, message: String, window: &mut Window, cx: &mut App) {
    match kind {
        ToastKind::Info => crate::widgets::toast::info(window, cx, message),
        ToastKind::Success => crate::widgets::toast::success(window, cx, message),
        ToastKind::Warning => crate::widgets::toast::warning(window, cx, message),
        ToastKind::Error => crate::widgets::toast::error(window, cx, message),
    }
}

/// 最近一次全量刷新摘要（对齐 store `lastRefresh`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RefreshSummary {
    hosts: usize,
    ok: usize,
    candidates: usize,
}

/// 单个 IP 的本次探测结果（未探测时不存在于 `probes`）
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProbeItem {
    ip: String,
    rtt_ms: Option<u64>,
}

/// 社区源拉取结果（仅保留页面展示所需字段）
#[derive(Clone, Debug, PartialEq, Eq)]
struct CommunityOutcome {
    entries: usize,
    hosts_touched: usize,
    ips_merged: usize,
}

/// 总览来源筛选（`"all" | "override" | "dynamic" | "builtin" | "dns"`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceFilter {
    All,
    Override,
    Dynamic,
    Builtin,
    DnsOnly,
}

impl SourceFilter {
    const ALL: [SourceFilter; 5] = [
        SourceFilter::All,
        SourceFilter::Override,
        SourceFilter::Dynamic,
        SourceFilter::Builtin,
        SourceFilter::DnsOnly,
    ];

    fn label_key(self) -> &'static str {
        match self {
            SourceFilter::All => "pool.srcAll",
            SourceFilter::Override => "pool.srcOverride",
            SourceFilter::Dynamic => "pool.srcDynamic",
            SourceFilter::Builtin => "pool.srcBuiltin",
            SourceFilter::DnsOnly => "pool.srcDnsOnly",
        }
    }

    /// 来源匹配：dns 筛选项表示「仅 DNS」（没有任何静态/池 IP）
    fn matches(self, d: &DomainPoolDto) -> bool {
        match self {
            SourceFilter::All => true,
            SourceFilter::DnsOnly => d.sources.len() == 1,
            SourceFilter::Override => d.sources.iter().any(|s| s == "override"),
            SourceFilter::Dynamic => d.sources.iter().any(|s| s == "dynamic"),
            SourceFilter::Builtin => d.sources.iter().any(|s| s == "builtin"),
        }
    }
}

/* ===================== 纯函数 ===================== */

/// 关键词过滤 + 来源筛选（关键词不区分大小写，匹配原始 `pattern`）
fn filter_overview<'a>(
    items: &'a [DomainPoolDto],
    keyword: &str,
    source: SourceFilter,
) -> Vec<&'a DomainPoolDto> {
    let kw = keyword.trim().to_lowercase();
    items
        .iter()
        .filter(|d| {
            if !kw.is_empty() && !d.pattern.to_lowercase().contains(&kw) {
                return false;
            }
            source.matches(d)
        })
        .collect()
}

/// 来源字符串 → i18n key（覆盖 IP / 动态池 / 内置备用池 / DNS 解析）
fn source_label_key(src: &str) -> &'static str {
    match src {
        "override" => "pool.srcOverride",
        "dynamic" => "pool.srcDynamic",
        "builtin" => "pool.srcBuiltin",
        _ => "pool.srcDns",
    }
}

/// 来源标签配色（对齐 antd：override=purple / dynamic=blue / builtin=orange / dns=default）
fn source_tag(src: &str) -> Tag {
    match src {
        "override" => Tag::primary(),
        "dynamic" => Tag::info(),
        "builtin" => Tag::warning(),
        _ => Tag::secondary(),
    }
}

/// 域名可用的静态/池 IP 总数（不含 DNS 解析结果）
fn ip_count(d: &DomainPoolDto) -> usize {
    d.override_ips.len() + d.dynamic_ips.len() + d.builtin_ips.len()
}

/// unix 毫秒 → 本地时间 `YYYY-MM-DD HH:mm:ss`（0 → `—`）
fn format_datetime_ms(ms: u64) -> String {
    if ms == 0 {
        return "—".to_string();
    }
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_string())
}

/// unix 毫秒 → 本地时间 `YYYY-MM-DD HH:mm`（社区源上次更新）
fn format_minute_ms(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|utc| {
            utc.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_string())
}

/// 社区源更新间隔解析：非法/空输入按 0，超过上限夹到 720
fn parse_interval_hours(raw: &str) -> u64 {
    raw.trim()
        .parse::<u64>()
        .unwrap_or(0)
        .min(MAX_COMMUNITY_INTERVAL_HOURS)
}

/// 表单字段（标签 + 控件 + 可选说明）
fn form_field(
    label: impl Into<SharedString>,
    control: impl IntoElement,
    hint_text: Option<String>,
    cx: &App,
) -> Div {
    v_flex()
        .w_full()
        .gap_1p5()
        .child(
            div()
                .text_sm()
                .line_height(relative(1.4))
                .font_weight(FontWeight::MEDIUM)
                .child(label.into()),
        )
        .child(control)
        .when_some(hint_text, |el, h| el.child(hint(h, cx)))
}

/// 卡片标题行：图标标题 + 次级摘要（可换行）+ 右侧操作区
fn card_header(
    icon: IconName,
    title: impl Into<SharedString>,
    sub: Option<String>,
    right: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .flex_wrap()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_wrap()
                .child(icon_card_title(icon, title, cx))
                .when_some(sub, |el, s| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(s),
                    )
                }),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(right),
        )
}

/// 表格外框
fn table_frame(cx: &App) -> Div {
    v_flex()
        .w_full()
        .mt_2()
        .rounded(px(12.))
        .border_1()
        .border_color(cx.theme().border)
}

/// 表格头部行
fn table_head(cx: &App) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .px_3()
        .py_2p5()
        .rounded_t(px(11.))
        .bg(crate::theme::soft_surface(cx))
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(cx.theme().muted_foreground)
}

/* ===================== 页面 ===================== */

pub struct IpPoolPage {
    // 动态 / 手工池
    domains: Vec<PoolDomainDto>,
    loading: bool,
    refreshing: bool,
    busy_hosts: HashSet<String>,
    error: Option<String>,
    last_refresh: Option<RefreshSummary>,
    probes: HashMap<String, Vec<ProbeItem>>,
    expanded_hosts: HashSet<String>,

    // 加速域名 IP 总览
    overview: Vec<DomainPoolDto>,
    overview_keyword: Entity<InputState>,
    overview_keyword_value: String,
    overview_source: SourceFilter,
    overview_page: usize,
    expanded_overview: HashSet<String>,

    // 内置备用池（编译期常量）
    builtin: Vec<BuiltinPoolDto>,
    expanded_builtin: HashSet<String>,

    // 社区 GitHub Hosts 源
    community: Option<CommunityHostsSettings>,
    community_enabled: bool,
    community_url: Entity<InputState>,
    community_interval: Entity<InputState>,
    community_saving: bool,
    community_refreshing: bool,
    sync_community_controls: bool,

    // 编辑弹层
    editor_open: bool,
    editing_host: Option<String>,
    editor_host: Entity<InputState>,
    editor_ips: Entity<TextareaState>,
    saving: bool,
    close_editor_pending: bool,

    // 其它
    locale: &'static str,
    pending_toasts: Vec<(ToastKind, String)>,
    _subscriptions: Vec<Subscription>,
}

impl IpPoolPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = crate::i18n::current();
        let defaults = CommunityHostsSettings::default();

        let overview_keyword = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::t("pool.searchPlaceholder"))
        });
        let community_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(COMMUNITY_URL_PLACEHOLDER)
                .default_value(defaults.url.clone())
        });
        let community_interval = cx.new(|cx| {
            InputState::new(window, cx).default_value(defaults.interval_hours.to_string())
        });
        let editor_host = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::t("pool.hostPlaceholder"))
        });
        let editor_ips = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(crate::i18n::t("pool.ipsPlaceholder"))
        });

        let mut this = Self {
            domains: Vec::new(),
            loading: false,
            refreshing: false,
            busy_hosts: HashSet::new(),
            error: None,
            last_refresh: None,
            probes: HashMap::new(),
            expanded_hosts: HashSet::new(),
            overview: Vec::new(),
            overview_keyword,
            overview_keyword_value: String::new(),
            overview_source: SourceFilter::All,
            overview_page: 1,
            expanded_overview: HashSet::new(),
            builtin: watt_service::ip_pool::ip_pool_builtin_list(),
            expanded_builtin: HashSet::new(),
            community: None,
            community_enabled: defaults.enabled,
            community_url,
            community_interval,
            community_saving: false,
            community_refreshing: false,
            sync_community_controls: false,
            editor_open: false,
            editing_host: None,
            editor_host,
            editor_ips,
            saving: false,
            close_editor_pending: false,
            locale,
            pending_toasts: Vec::new(),
            _subscriptions: Vec::new(),
        };

        let sub = cx.subscribe_in(
            &this.overview_keyword,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let kw = input.read(cx).value().to_string();
                    if kw != this.overview_keyword_value {
                        this.overview_keyword_value = kw;
                        this.overview_page = 1;
                        cx.notify();
                    }
                }
            },
        );
        this._subscriptions.push(sub);

        this.load_domains(cx);
        this.load_overview(cx);
        this.load_community(cx);
        this
    }

    /* ---------- 通用 ---------- */

    fn push_toast(&mut self, kind: ToastKind, message: String, cx: &mut Context<Self>) {
        self.pending_toasts.push((kind, message));
        cx.notify();
    }

    /// 顶栏「刷新 IP 池」按钮 loading 状态（Shell 读取）
    pub fn is_refreshing(&self) -> bool {
        self.refreshing
    }

    /// 按域名升序写入/覆盖一条池条目
    fn upsert_domain(&mut self, dto: PoolDomainDto) {
        self.domains.retain(|d| d.host != dto.host);
        self.domains.push(dto);
        self.domains.sort_by(|a, b| a.host.cmp(&b.host));
    }

    /* ---------- 加载 ---------- */

    fn load_domains(&mut self, cx: &mut Context<Self>) {
        if crate::services::try_services().is_none() {
            return;
        }
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async { watt_service::ip_pool::ip_pool_list() }).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match res {
                    Some(Ok(list)) => {
                        this.domains = list;
                        let hosts: HashSet<String> =
                            this.domains.iter().map(|d| d.host.clone()).collect();
                        this.probes.retain(|h, _| hosts.contains(h));
                        this.expanded_hosts.retain(|h| hosts.contains(h));
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_overview(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.ip_pool_domain_overview().await }
            })
            .await;
            let list = match res {
                Some(Ok(list)) => list,
                _ => Vec::new(),
            };
            let _ = this.update(cx, |this, cx| {
                this.overview = list;
                let pages = this.overview_total_pages();
                if this.overview_page > pages {
                    this.overview_page = pages;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_community(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.community_hosts_get_settings() }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Some(Ok(cfg)) => {
                        this.community_enabled = cfg.enabled;
                        this.community = Some(cfg);
                        this.sync_community_controls = true;
                        cx.notify();
                    }
                    Some(Err(e)) => this.push_toast(ToastKind::Error, e, cx),
                    None => {}
                }
            });
        })
        .detach();
    }

    fn apply_community_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cfg) = self.community.clone() else {
            return;
        };
        let url = cfg.url.clone();
        let interval = cfg.interval_hours.to_string();
        self.community_url
            .update(cx, |st, cx| st.set_value(url, window, cx));
        self.community_interval
            .update(cx, |st, cx| st.set_value(interval, window, cx));
    }

    fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = crate::i18n::t("pool.searchPlaceholder");
        self.overview_keyword
            .update(cx, |st, cx| st.set_placeholder(search, window, cx));
        let host = crate::i18n::t("pool.hostPlaceholder");
        self.editor_host
            .update(cx, |st, cx| st.set_placeholder(host, window, cx));
        let ips = crate::i18n::t("pool.ipsPlaceholder");
        self.editor_ips
            .update(cx, |st, cx| st.set_placeholder(ips, window, cx));
    }

    /* ---------- 全量刷新（顶栏入口） ---------- */

    /// 全量刷新 IP 池：解析当前已勾选加速项目的域名并本地探测，结果写入动态池。
    ///
    /// 由 Shell 顶栏「刷新 IP 池」调用；结果 Toast 与页面列表/总览由本方法自行处理。
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            self.push_toast(ToastKind::Error, crate::i18n::t("pool.refreshFailed"), cx);
            return;
        };
        self.refreshing = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    s.ip_pool_refresh().await.map(|results| {
                        let hosts = results.len();
                        let ok: usize = results.iter().map(|r| r.ok).sum();
                        let candidates: usize = results.iter().map(|r| r.candidates).sum();
                        (hosts, ok, candidates)
                    })
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                match res {
                    Some(Ok((hosts, ok, candidates))) => {
                        this.last_refresh = Some(RefreshSummary {
                            hosts,
                            ok,
                            candidates,
                        });
                        if hosts == 0 {
                            this.push_toast(
                                ToastKind::Info,
                                crate::i18n::t("pool.refreshEmpty"),
                                cx,
                            );
                        } else {
                            this.push_toast(
                                ToastKind::Success,
                                rust_i18n::t!(
                                    "pool.refreshDone",
                                    hosts = hosts,
                                    ok = ok,
                                    candidates = candidates
                                )
                                .to_string(),
                                cx,
                            );
                        }
                        this.load_domains(cx);
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => {
                        this.error = Some(e.clone());
                        this.push_toast(ToastKind::Error, e, cx);
                    }
                    None => {
                        this.push_toast(
                            ToastKind::Error,
                            crate::i18n::t("pool.refreshFailed"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 展开态 ---------- */

    fn toggle_host_expanded(&mut self, host: String, cx: &mut Context<Self>) {
        if !self.expanded_hosts.remove(&host) {
            self.expanded_hosts.insert(host);
        }
        cx.notify();
    }

    fn toggle_overview_expanded(&mut self, host: String, cx: &mut Context<Self>) {
        if !self.expanded_overview.remove(&host) {
            self.expanded_overview.insert(host);
        }
        cx.notify();
    }

    fn toggle_builtin_expanded(&mut self, pattern: String, cx: &mut Context<Self>) {
        if !self.expanded_builtin.remove(&pattern) {
            self.expanded_builtin.insert(pattern);
        }
        cx.notify();
    }

    /* ---------- 域名池行操作 ---------- */

    fn probe_host(&mut self, host: String, cx: &mut Context<Self>) {
        if self.busy_hosts.contains(&host) {
            return;
        }
        if crate::services::try_services().is_none() {
            return;
        }
        self.busy_hosts.insert(host.clone());
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let h = host.clone();
            let res = service_call(async move {
                watt_service::ip_pool::ip_pool_probe_domain(h)
                    .await
                    .map(|items| {
                        items
                            .into_iter()
                            .map(|p| ProbeItem {
                                ip: p.ip.to_string(),
                                rtt_ms: p.rtt_ms,
                            })
                            .collect::<Vec<_>>()
                    })
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_hosts.remove(&host);
                match res {
                    Some(Ok(items)) => {
                        let total = items.len();
                        let ok = items.iter().filter(|i| i.rtt_ms.is_some()).count();
                        this.probes.insert(host.clone(), items);
                        if ok == 0 {
                            this.push_toast(
                                ToastKind::Warning,
                                rust_i18n::t!("pool.probeAllFailed", total = total).to_string(),
                                cx,
                            );
                        } else {
                            this.push_toast(
                                ToastKind::Success,
                                rust_i18n::t!("pool.probeOk", ok = ok, total = total).to_string(),
                                cx,
                            );
                        }
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_host(&mut self, host: String, cx: &mut Context<Self>) {
        if self.busy_hosts.contains(&host) {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.busy_hosts.insert(host.clone());
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let h = host.clone();
            let res = service_call({
                let s = services.clone();
                async move {
                    s.ip_pool_refresh_host(h)
                        .await
                        .map(|r| (r.ok, r.candidates))
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_hosts.remove(&host);
                match res {
                    Some(Ok((ok, candidates))) => {
                        this.probes.remove(&host);
                        if ok == 0 {
                            this.push_toast(
                                ToastKind::Warning,
                                rust_i18n::t!("pool.refreshHostEmpty", host = host.as_str())
                                    .to_string(),
                                cx,
                            );
                        } else {
                            this.push_toast(
                                ToastKind::Success,
                                rust_i18n::t!(
                                    "pool.refreshedHost",
                                    host = host.as_str(),
                                    ok = ok,
                                    total = candidates
                                )
                                .to_string(),
                                cx,
                            );
                        }
                        this.load_domains(cx);
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 保存某域名的 IP 列表（成功时可选轻提示；失败写入页面顶部错误条）
    fn save_ips(
        &mut self,
        host: String,
        ips: Vec<String>,
        success_toast: Option<String>,
        delete_probe: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let h = host.clone();
            let res = service_call({
                let s = services.clone();
                async move { s.ip_pool_save_domain(h, ips).await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Some(Ok(dto)) => {
                        this.upsert_domain(dto);
                        if delete_probe {
                            this.probes.remove(&host);
                        }
                        if let Some(msg) = success_toast {
                            this.push_toast(ToastKind::Success, msg, cx);
                        }
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => this.error = Some(SERVICE_UNAVAILABLE.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_ip(&mut self, host: String, ip: String, cx: &mut Context<Self>) {
        let Some(entry) = self.domains.iter().find(|d| d.host == host).cloned() else {
            return;
        };
        let rest: Vec<String> = entry.ips.into_iter().filter(|x| x != &ip).collect();
        if rest.is_empty() {
            self.remove_host_with_toast(
                host,
                Some(crate::i18n::t("pool.removed")),
                cx,
            );
            return;
        }
        self.save_ips(
            host,
            rest,
            Some(crate::i18n::t("pool.removed")),
            false,
            cx,
        );
    }

    fn unreachable_count(&self, host: &str) -> usize {
        self.probes
            .get(host)
            .map(|items| items.iter().filter(|p| p.rtt_ms.is_none()).count())
            .unwrap_or(0)
    }

    fn prune_host(&mut self, host: String, cx: &mut Context<Self>) {
        let Some(items) = self.probes.get(&host).cloned() else {
            return;
        };
        let alive: Vec<String> = items
            .iter()
            .filter(|p| p.rtt_ms.is_some())
            .map(|p| p.ip.clone())
            .collect();
        let before = self
            .domains
            .iter()
            .find(|d| d.host == host)
            .map(|d| d.ips.len())
            .unwrap_or(0);
        if alive.len() == before {
            return;
        }
        if alive.is_empty() {
            let msg = rust_i18n::t!("pool.pruneDone", n = before).to_string();
            self.remove_host_with_toast(host, Some(msg), cx);
            return;
        }
        let removed = before - alive.len();
        let msg = rust_i18n::t!("pool.pruneDone", n = removed).to_string();
        self.save_ips(host, alive, Some(msg), true, cx);
    }

    fn remove_host_with_toast(
        &mut self,
        host: String,
        success_toast: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy_hosts.contains(&host) {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.busy_hosts.insert(host.clone());
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let h = host.clone();
            let res = service_call({
                let s = services.clone();
                async move { s.ip_pool_remove_domain(h).await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_hosts.remove(&host);
                match res {
                    Some(Ok(())) => {
                        this.domains.retain(|d| d.host != host);
                        this.probes.remove(&host);
                        this.expanded_hosts.remove(&host);
                        if let Some(msg) = success_toast {
                            this.push_toast(ToastKind::Success, msg, cx);
                        }
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_all_now(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move { services.ip_pool_clear().await }).await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Some(Ok(())) => {
                        this.domains.clear();
                        this.probes.clear();
                        this.expanded_hosts.clear();
                        this.push_toast(
                            ToastKind::Success,
                            crate::i18n::t("pool.cleared"),
                            cx,
                        );
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => this.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_remove_ip(
        &mut self,
        host: String,
        ip: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_remove_ip_confirm(cx.entity().downgrade(), host, ip, window, cx);
    }

    fn confirm_clear_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        confirm(
            window,
            cx,
            ConfirmOptions::new(
                crate::i18n::t("pool.clearConfirm"),
                "",
                crate::i18n::t("pool.clearAll"),
                crate::i18n::t("pool.cancel"),
            ),
            move |_, _, cx| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |this, cx| this.clear_all_now(cx));
                }
            },
        );
    }

    /* ---------- 编辑弹层 ---------- */

    fn open_editor(
        &mut self,
        editing_host: Option<String>,
        ips: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_host = editing_host.clone();
        let host_value = editing_host.unwrap_or_default();
        let ips_value = if ips.is_empty() {
            String::new()
        } else {
            ips.join("\n")
        };
        self.editor_host
            .update(cx, |st, cx| st.set_value(host_value, window, cx));
        self.editor_ips
            .update(cx, |st, cx| st.set_value(ips_value, window, cx));
        self.editor_open = true;
        self.open_editor_dialog(window, cx);
        cx.notify();
    }

    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(None, Vec::new(), window, cx);
    }

    fn open_edit(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.domains.iter().find(|d| d.host == host) else {
            return;
        };
        self.open_editor(Some(entry.host.clone()), entry.ips.clone(), window, cx);
    }

    fn open_editor_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_edit = self.editing_host.is_some();
        let title = match &self.editing_host {
            Some(host) => {
                rust_i18n::t!("pool.editTitleEdit", host = host.as_str()).to_string()
            }
            None => crate::i18n::t("pool.editTitleNew"),
        };
        let host_label = crate::i18n::t("pool.hostLabel");
        let ips_label = crate::i18n::t("pool.ipsLabel");
        let ips_hint = crate::i18n::t("pool.ipsHint");
        let save_label = crate::i18n::t("pool.save");
        let cancel_label = crate::i18n::t("pool.cancel");
        let weak = cx.entity().downgrade();
        let host_input = self.editor_host.clone();
        let ips_input = self.editor_ips.clone();

        window.open_dialog(cx, move |dialog, _window, cx| {
            let weak_save = weak.clone();
            let weak_cancel = weak.clone();
            let weak_close = weak.clone();
            let host_label = host_label.clone();
            let ips_label = ips_label.clone();
            let ips_hint = ips_hint.clone();
            let save_label = save_label.clone();
            let cancel_label = cancel_label.clone();
            let host_input = host_input.clone();
            let ips_input = ips_input.clone();

            let host_control = div().w_full().child(
                Input::new(&host_input)
                    .disabled(is_edit)
                    .cleanable(!is_edit)
                    .font_family(cx.theme().mono_font_family.clone())
                    .aria_label(host_label.clone()),
            );
            let ips_control = div().w_full().child(
                Textarea::new(&ips_input)
                    .h(px(186.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .aria_label(ips_label.clone()),
            );

            dialog
                .w(px(520.))
                .title(title.clone())
                .on_close(move |_, _, cx| {
                    if let Some(entity) = weak_close.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.editor_open = false;
                            cx.notify();
                        });
                    }
                })
                .child(
                    v_flex()
                        .w_full()
                        .gap_4()
                        .pb_2()
                        .child(form_field(host_label.clone(), host_control, None, cx))
                        .child(form_field(ips_label.clone(), ips_control, None, cx))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(ips_hint.clone()),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("pool-editor-cancel")
                                .label(cancel_label.clone())
                                .accessibility_label(cancel_label.clone())
                                .on_click(move |_, window, cx| {
                                    if let Some(entity) = weak_cancel.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            this.editor_open = false;
                                            cx.notify();
                                        });
                                    }
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("pool-editor-save")
                                .primary()
                                .label(save_label.clone())
                                .accessibility_label(save_label.clone())
                                .on_click(move |_, _window, cx| {
                                    if let Some(entity) = weak_save.upgrade() {
                                        entity.update(cx, |this, cx| this.submit_editor(cx));
                                    }
                                }),
                        ),
                )
        });
    }

    /// 提交编辑弹层：校验域名非空后调用保存命令，失败就地提示并保留弹层
    pub fn submit_editor(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let host = self.editor_host.read(cx).value().to_string();
        if host.trim().is_empty() {
            self.push_toast(ToastKind::Error, crate::i18n::t("pool.hostRequired"), cx);
            return;
        }
        let ips = self.editor_ips.read(cx).value().to_string();
        let Some(services) = crate::services::try_services() else {
            self.push_toast(
                ToastKind::Error,
                SERVICE_UNAVAILABLE.to_string(),
                cx,
            );
            return;
        };
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                services.ip_pool_save_domain(host, vec![ips]).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match res {
                    Some(Ok(dto)) => {
                        this.upsert_domain(dto);
                        this.editor_open = false;
                        this.close_editor_pending = true;
                        this.push_toast(
                            ToastKind::Success,
                            crate::i18n::t("pool.saved"),
                            cx,
                        );
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => {
                        this.error = Some(e.clone());
                        this.push_toast(ToastKind::Error, e, cx);
                    }
                    None => {
                        this.push_toast(
                            ToastKind::Error,
                            SERVICE_UNAVAILABLE.to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 总览筛选 / 分页 ---------- */

    fn filtered_overview(&self) -> Vec<&DomainPoolDto> {
        filter_overview(
            &self.overview,
            &self.overview_keyword_value,
            self.overview_source,
        )
    }

    fn overview_total_pages(&self) -> usize {
        let total = self.filtered_overview().len();
        total.div_ceil(PAGE_SIZE).max(1)
    }

    fn set_overview_source(&mut self, source: SourceFilter, cx: &mut Context<Self>) {
        self.overview_source = source;
        self.overview_page = 1;
        cx.notify();
    }

    /* ---------- 社区源 ---------- */

    fn save_community(&mut self, cx: &mut Context<Self>) {
        if self.community_saving {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        let url = self.community_url.read(cx).value().to_string();
        let interval_hours = parse_interval_hours(&self.community_interval.read(cx).value());
        let enabled = self.community_enabled;
        let form = CommunityHostsForm {
            enabled,
            url,
            interval_hours,
        };
        self.community_saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                services.community_hosts_save_settings(form)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.community_saving = false;
                match res {
                    Some(Ok(cfg)) => {
                        this.community_enabled = cfg.enabled;
                        this.community = Some(cfg);
                        this.sync_community_controls = true;
                        this.push_toast(
                            ToastKind::Success,
                            crate::i18n::t("pool.communitySaved"),
                            cx,
                        );
                    }
                    Some(Err(e)) => this.push_toast(ToastKind::Error, e, cx),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_community(&mut self, cx: &mut Context<Self>) {
        if self.community_refreshing {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.community_refreshing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                services.community_hosts_refresh().await.map(|o| CommunityOutcome {
                    entries: o.entries,
                    hosts_touched: o.hosts_touched,
                    ips_merged: o.ips_merged,
                })
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.community_refreshing = false;
                match res {
                    Some(Ok(o)) => {
                        this.push_toast(
                            ToastKind::Success,
                            rust_i18n::t!(
                                "pool.communityDone",
                                ips = o.ips_merged,
                                hosts = o.hosts_touched,
                                total = o.entries
                            )
                            .to_string(),
                            cx,
                        );
                        this.load_community(cx);
                        this.load_domains(cx);
                        this.load_overview(cx);
                    }
                    Some(Err(e)) => {
                        this.push_toast(
                            ToastKind::Error,
                            rust_i18n::t!("pool.communityFailed", error = e).to_string(),
                            cx,
                        );
                        this.load_community(cx);
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 探测状态展示 ---------- */

    fn probe_text(&self, host: &str, ip: &str, cx: &App) -> (String, Hsla) {
        match self
            .probes
            .get(host)
            .and_then(|items| items.iter().find(|p| p.ip == ip))
        {
            None => (
                crate::i18n::t("pool.notProbed"),
                cx.theme().muted_foreground,
            ),
            Some(p) => match p.rtt_ms {
                None => (crate::i18n::t("pool.unreachable"), cx.theme().danger),
                Some(ms) => (
                    rust_i18n::t!("pool.rtt", ms = ms).to_string(),
                    cx.theme().success,
                ),
            },
        }
    }

    /* ---------- 渲染：域名池卡 ---------- */

    fn render_domains_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let total_ips: usize = self.domains.iter().map(|d| d.ips.len()).sum();
        let summary = rust_i18n::t!(
            "pool.summary",
            hosts = self.domains.len(),
            ips = total_ips
        )
        .to_string();
        let sub = self.last_refresh.map(|r| {
            rust_i18n::t!(
                "pool.lastRefreshSummary",
                hosts = r.hosts,
                ok = r.ok,
                candidates = r.candidates
            )
            .to_string()
        });
        let add_label = crate::i18n::t("pool.addDomain");
        let clear_label = crate::i18n::t("pool.clearAll");

        let mut right = h_flex().items_center().gap_2();
        right = right.child(
            Button::new("pool-add-domain")
                .small()
                .icon(IconName::Plus)
                .label(add_label.clone())
                .accessibility_label(add_label)
                .on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
        );
        if !self.domains.is_empty() {
            right = right.child(
                Button::new("pool-clear-all")
                    .small()
                    .text()
                    .text_color(cx.theme().danger)
                    .label(clear_label.clone())
                    .accessibility_label(clear_label)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_clear_all(window, cx))),
            );
        }

        let mut el = card(cx)
            .child(card_header(IconName::Globe, summary, sub, right, cx))
            .child(hint(crate::i18n::t("pool.hint"), cx));

        if let Some(err) = &self.error {
            el = el.child(Alert::error("pool-error", err.clone()));
        }

        if !self.domains.is_empty() {
            let border = cx.theme().border;
            let mut table = table_frame(cx).child(
                table_head(cx)
                    .child(div().w(px(24.)))
                    .child(div().flex_1().min_w_0().child(crate::i18n::t("pool.colHost")))
                    .child(div().w(px(70.)).child(crate::i18n::t("pool.colIps")))
                    .child(div().w(px(146.)).child(crate::i18n::t("pool.colRefreshed")))
                    .child(
                        h_flex()
                            .w(px(150.))
                            .justify_end()
                            .child(crate::i18n::t("pool.colActions")),
                    ),
            );

            let count = self.domains.len();
            for (idx, d) in self.domains.iter().enumerate() {
                let host = d.host.clone();
                let expanded = self.expanded_hosts.contains(&host);
                let busy = self.busy_hosts.contains(&host);
                let edit_label = crate::i18n::t("pool.edit");
                let more_label = crate::i18n::t("pool.more");

                let expand_button = Button::new(format!("pool-expand-{host}"))
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .accessibility_label(host.clone())
                    .aria_expanded(expanded)
                    .on_click(cx.listener({
                        let host = host.clone();
                        move |this, _, _, cx| this.toggle_host_expanded(host.clone(), cx)
                    }));

                let count_tag = if d.ips.is_empty() {
                    Tag::secondary().child(d.ips.len().to_string())
                } else {
                    Tag::secondary().child(d.ips.len().to_string())
                };

                let edit_button = Button::new(format!("pool-edit-{host}"))
                    .text()
                    .xsmall()
                    .text_color(cx.theme().primary)
                    .label(edit_label.clone())
                    .accessibility_label(format!("{edit_label} {host}"))
                    .on_click(cx.listener({
                        let host = host.clone();
                        move |this, _, window, cx| this.open_edit(host.clone(), window, cx)
                    }));

                let probe_label = crate::i18n::t("pool.probe");
                let refresh_host_label = crate::i18n::t("pool.refreshHost");
                let remove_label = crate::i18n::t("pool.remove");
                let weak_more = cx.entity().downgrade();
                let more_button = Button::new(format!("pool-more-{host}"))
                    .text()
                    .xsmall()
                    .text_color(cx.theme().primary)
                    .loading(busy)
                    .label(more_label.clone())
                    .accessibility_label(format!("{more_label} {host}"))
                    .dropdown_menu_with_anchor(Anchor::BottomRight, {
                        let host = host.clone();
                        move |menu: PopupMenu, _window, _cx| {
                            let weak_probe = weak_more.clone();
                            let host_probe = host.clone();
                            let probe = PopupMenuItem::new(probe_label.clone()).on_click(
                                move |_, _window, cx| {
                                    let h = host_probe.clone();
                                    if let Some(entity) = weak_probe.upgrade() {
                                        entity.update(cx, |this, cx| this.probe_host(h, cx));
                                    }
                                },
                            );
                            let weak_refresh = weak_more.clone();
                            let host_refresh = host.clone();
                            let refresh = PopupMenuItem::new(refresh_host_label.clone()).on_click(
                                move |_, _window, cx| {
                                    let h = host_refresh.clone();
                                    if let Some(entity) = weak_refresh.upgrade() {
                                        entity.update(cx, |this, cx| this.refresh_host(h, cx));
                                    }
                                },
                            );
                            let weak_remove = weak_more.clone();
                            let host_remove = host.clone();
                            let remove = PopupMenuItem::new(remove_label.clone())
                                .danger()
                                .on_click(move |_, window, cx| {
                                    open_remove_host_confirm(
                                        weak_remove.clone(),
                                        host_remove.clone(),
                                        window,
                                        cx,
                                    );
                                });
                            menu.item(probe).item(refresh).item(remove)
                        }
                    });

                let row = h_flex()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1p5()
                    .child(div().w(px(24.)).flex_shrink_0().child(expand_button))
                    .child(
                        mono(host.clone(), cx)
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    )
                    .child(div().w(px(70.)).flex_shrink_0().child(count_tag))
                    .child(
                        div()
                            .w(px(146.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format_datetime_ms(d.refreshed_at_ms)),
                    )
                    .child(
                        h_flex()
                            .w(px(150.))
                            .flex_shrink_0()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(edit_button)
                            .child(more_button),
                    );

                let mut row_wrap = v_flex().w_full().child(row);
                if expanded {
                    row_wrap = row_wrap.child(self.render_domain_ips(d, cx));
                }
                if idx + 1 < count {
                    row_wrap = row_wrap.border_b_1().border_color(border);
                }
                table = table.child(row_wrap);
            }
            el = el.child(table);
        } else if !self.loading {
            let add_label = crate::i18n::t("pool.addDomain");
            el = el.child(
                v_flex()
                    .w_full()
                    .py_8()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(crate::i18n::t("pool.empty")),
                    )
                    .child(
                        Button::new("pool-empty-add")
                            .primary()
                            .label(add_label.clone())
                            .accessibility_label(add_label)
                            .on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
                    ),
            );
        }

        el.into_any_element()
    }

    fn render_domain_ips(&self, d: &PoolDomainDto, cx: &mut Context<Self>) -> AnyElement {
        let host = d.host.clone();
        let danger = cx.theme().danger;
        let remove_ip_label = crate::i18n::t("pool.removeIp");
        let mut list = v_flex()
            .w_full()
            .pl(px(34.))
            .pr(px(12.))
            .pb_2()
            .gap_1();

        for ip in &d.ips {
            let (status, color) = self.probe_text(&host, ip, cx);
            let ip_label = format!("{remove_ip_label} {ip}");
            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .py_0p5()
                    .child(
                        mono(ip.clone(), cx)
                            .w(px(220.))
                            .flex_shrink_0()
                            .text_xs()
                            .child(ip.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(color)
                            .child(status),
                    )
                    .child(
                        Button::new(format!("pool-remove-ip-{host}-{ip}"))
                            .text()
                            .xsmall()
                            .text_color(danger)
                            .label(remove_ip_label.clone())
                            .accessibility_label(ip_label)
                            .on_click(cx.listener({
                                let host = host.clone();
                                let ip = ip.clone();
                                move |this, _, window, cx| {
                                    this.confirm_remove_ip(host.clone(), ip.clone(), window, cx)
                                }
                            })),
                    ),
            );
        }

        if self.probes.contains_key(&host) {
            let unreachable = self.unreachable_count(&host);
            if unreachable > 0 {
                let prune_label =
                    rust_i18n::t!("pool.prune", n = unreachable).to_string();
                list = list.child(
                    h_flex().w_full().pt_1().child(
                        Button::new(format!("pool-prune-{host}"))
                            .small()
                            .label(prune_label.clone())
                            .accessibility_label(format!("{prune_label} {host}"))
                            .on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.prune_host(host.clone(), cx)
                            })),
                    ),
                );
            }
        }

        list.into_any_element()
    }

    /* ---------- 渲染：总览卡 ---------- */

    fn render_overview_ips(&self, d: &DomainPoolDto, cx: &App) -> AnyElement {
        let mut groups = v_flex()
            .w_full()
            .pl(px(34.))
            .pr(px(12.))
            .pb_2()
            .gap_1();
        if !d.override_ips.is_empty() {
            groups = groups.child(overview_ip_row(
                "override",
                "pool.srcOverride",
                &d.override_ips,
                cx,
            ));
        }
        if !d.dynamic_ips.is_empty() {
            groups = groups.child(overview_ip_row(
                "dynamic",
                "pool.srcDynamic",
                &d.dynamic_ips,
                cx,
            ));
        }
        if !d.builtin_ips.is_empty() {
            groups = groups.child(overview_ip_row(
                "builtin",
                "pool.srcBuiltin",
                &d.builtin_ips,
                cx,
            ));
        }
        groups = groups.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .py_0p5()
                .child(Tag::secondary().child(crate::i18n::t("pool.srcDns")))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::i18n::t("pool.dnsAlwaysHint")),
                ),
        );
        groups.into_any_element()
    }

    fn render_overview_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let with_ip = self.overview.iter().filter(|d| d.sources.len() > 1).count();
        let dns_only = self.overview.iter().filter(|d| d.sources.len() == 1).count();
        let summary = rust_i18n::t!(
            "pool.overviewSummary",
            hosts = self.overview.len(),
            withIp = with_ip,
            dnsOnly = dns_only
        )
        .to_string();
        let search_label = crate::i18n::t("pool.searchPlaceholder");
        let search_input = div().w(px(220.)).child(
            Input::new(&self.overview_keyword)
                .small()
                .cleanable(true)
                .aria_label(search_label),
        );

        let mut segmented = h_flex().items_center().gap_1().p_0p5().rounded_lg().bg(cx.theme().muted);
        for source in SourceFilter::ALL {
            let label = crate::i18n::t(source.label_key());
            segmented = segmented.child(
                Button::new(format!("pool-src-{}", source.label_key()))
                    .small()
                    .label(label.clone())
                    .accessibility_label(label)
                    .when(self.overview_source == source, |b| b.primary())
                    .when(self.overview_source != source, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_overview_source(source, cx);
                    })),
            );
        }

        let filtered = self.filtered_overview();
        let total = filtered.len();
        let total_pages = total.div_ceil(PAGE_SIZE).max(1);
        let page = self.overview_page.clamp(1, total_pages);
        let start = (page - 1) * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(total);
        let rows = &filtered[start..end];

        let border = cx.theme().border;
        let mut table = table_frame(cx).child(
            table_head(cx)
                .child(div().w(px(24.)))
                .child(div().flex_1().min_w_0().child(crate::i18n::t("pool.colHost")))
                .child(div().w(px(300.)).child(crate::i18n::t("pool.colSource")))
                .child(
                    h_flex()
                        .w(px(64.))
                        .justify_end()
                        .child(crate::i18n::t("pool.colIps")),
                ),
        );

        let row_count = rows.len();
        for (idx, d) in rows.iter().enumerate() {
            let pattern = d.pattern.clone();
            let host_key = d.host.clone();
            let expanded = self.expanded_overview.contains(&host_key);
            let count = ip_count(d);

            let expand_button = Button::new(format!("pool-ov-expand-{host_key}"))
                .ghost()
                .xsmall()
                .compact()
                .icon(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .accessibility_label(pattern.clone())
                .aria_expanded(expanded)
                .on_click(cx.listener({
                    let host_key = host_key.clone();
                    move |this, _, _, cx| this.toggle_overview_expanded(host_key.clone(), cx)
                }));

            let sources = h_flex()
                .w(px(300.))
                .flex_shrink_0()
                .flex_wrap()
                .gap_1()
                .children(d.sources.iter().map(|s| {
                    source_tag(s).child(crate::i18n::t(source_label_key(s)))
                }));

            let count_cell = if count > 0 {
                h_flex()
                    .w(px(64.))
                    .flex_shrink_0()
                    .justify_end()
                    .child(Tag::secondary().child(count.to_string()))
            } else {
                h_flex()
                    .w(px(64.))
                    .flex_shrink_0()
                    .justify_end()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(crate::i18n::t("pool.ipCountDns")),
                    )
            };

            let row = h_flex()
                .w_full()
                .items_center()
                .gap_1()
                .px_3()
                .py_1p5()
                .child(div().w(px(24.)).flex_shrink_0().child(expand_button))
                .child(
                    mono(pattern, cx)
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate(),
                )
                .child(sources)
                .child(count_cell);

            let mut row_wrap = v_flex().w_full().child(row);
            if expanded {
                row_wrap = row_wrap.child(self.render_overview_ips(d, cx));
            }
            if idx + 1 < row_count {
                row_wrap = row_wrap.border_b_1().border_color(border);
            }
            table = table.child(row_wrap);
        }

        let weak_prev = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let pager_el = pager(
            "pool-overview-pager",
            page,
            total_pages,
            move |_, _, cx| {
                let _ = weak_prev.update(cx, |this, cx| {
                    if this.overview_page > 1 {
                        this.overview_page -= 1;
                        cx.notify();
                    }
                });
            },
            move |_, _, cx| {
                let _ = weak_next.update(cx, |this, cx| {
                    let pages = this.overview_total_pages();
                    let current = this.overview_page.clamp(1, pages);
                    if current < pages {
                        this.overview_page = current + 1;
                        cx.notify();
                    }
                });
            },
        );

        card(cx)
            .child(card_header(
                IconName::Network,
                crate::i18n::t("pool.overviewTitle"),
                Some(summary),
                search_input,
                cx,
            ))
            .child(hint(crate::i18n::t("pool.overviewHint"), cx))
            .child(h_flex().w_full().child(segmented))
            .child(table)
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .pt_2()
                    .child(pager_el),
            )
            .into_any_element()
    }

    /* ---------- 渲染：内置备用池卡 ---------- */

    fn render_builtin_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let ip_total: usize = self.builtin.iter().map(|g| g.ips.len()).sum();
        let summary = rust_i18n::t!(
            "pool.builtinSummary",
            groups = self.builtin.len(),
            ips = ip_total
        )
        .to_string();
        let border = cx.theme().border;
        let mut table = table_frame(cx).child(
            table_head(cx)
                .child(div().w(px(24.)))
                .child(div().w(px(190.)).flex_shrink_0().child(crate::i18n::t("pool.colPattern")))
                .child(div().w(px(64.)).flex_shrink_0().child(crate::i18n::t("pool.colIps")))
                .child(div().flex_1().min_w_0().child(crate::i18n::t("pool.colNote"))),
        );

        let count = self.builtin.len();
        for (idx, g) in self.builtin.iter().enumerate() {
            let pattern = g.pattern.clone();
            let expanded = self.expanded_builtin.contains(&pattern);
            let expand_button = Button::new(format!("pool-builtin-expand-{pattern}"))
                .ghost()
                .xsmall()
                .compact()
                .icon(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .accessibility_label(pattern.clone())
                .aria_expanded(expanded)
                .on_click(cx.listener({
                    let pattern = pattern.clone();
                    move |this, _, _, cx| this.toggle_builtin_expanded(pattern.clone(), cx)
                }));

            let row = h_flex()
                .w_full()
                .items_center()
                .gap_1()
                .px_3()
                .py_1p5()
                .child(div().w(px(24.)).flex_shrink_0().child(expand_button))
                .child(
                    mono(pattern, cx)
                        .w(px(190.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate(),
                )
                .child(
                    div()
                        .w(px(64.))
                        .flex_shrink_0()
                        .child(Tag::secondary().child(g.ips.len().to_string())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(g.note.clone()),
                );

            let mut row_wrap = v_flex().w_full().child(row);
            if expanded {
                let mut ips = v_flex()
                    .w_full()
                    .pl(px(34.))
                    .pr(px(12.))
                    .pb_2()
                    .gap_1();
                for ip in &g.ips {
                    ips = ips.child(
                        mono(ip.clone(), cx)
                            .text_xs()
                            .child(ip.clone()),
                    );
                }
                row_wrap = row_wrap.child(ips);
            }
            if idx + 1 < count {
                row_wrap = row_wrap.border_b_1().border_color(border);
            }
            table = table.child(row_wrap);
        }

        card(cx)
            .child(card_header(
                IconName::Info,
                crate::i18n::t("pool.builtinTitle"),
                Some(summary),
                Tag::secondary().child(crate::i18n::t("pool.readonly")),
                cx,
            ))
            .child(hint(crate::i18n::t("pool.builtinHint"), cx))
            .child(table)
            .into_any_element()
    }

    /* ---------- 渲染：社区 GitHub Hosts 源卡 ---------- */

    fn render_community_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.community_enabled;
        let status_tag = if enabled {
            Tag::success().child(crate::i18n::t("pool.communityEnabled"))
        } else {
            Tag::secondary().child(crate::i18n::t("pool.communityDisabled"))
        };

        let enable_label = crate::i18n::t("pool.communityEnable");
        let url_label = crate::i18n::t("pool.communityUrl");
        let interval_label = crate::i18n::t("pool.communityInterval");
        let save_label = crate::i18n::t("pool.communitySave");
        let refresh_label = crate::i18n::t("pool.communityRefresh");

        let enable_switch = Switch::new("pool-community-enabled")
            .checked(enabled)
            .accessibility_label(enable_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.community_enabled = *checked;
                cx.notify();
            }));

        let url_input = Input::new(&self.community_url)
            .cleanable(true)
            .aria_label(url_label.clone());
        let interval_input = Input::new(&self.community_interval)
            .aria_label(interval_label.clone());

        let last_text = match &self.community {
            Some(cfg) if cfg.last_fetch_ms > 0 => {
                rust_i18n::t!(
                    "pool.communityLast",
                    time = format_minute_ms(cfg.last_fetch_ms)
                )
                .to_string()
            }
            _ => crate::i18n::t("pool.communityNever"),
        };

        let mut el = card(cx)
            .child(card_header(
                IconName::CloudDownload,
                crate::i18n::t("pool.communityTitle"),
                Some(crate::i18n::t("pool.communitySub")),
                status_tag,
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_4()
                    .flex_wrap()
                    .child(
                        div()
                            .w(px(140.))
                            .child(form_field(enable_label, enable_switch, None, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.))
                            .child(form_field(url_label, url_input, None, cx)),
                    )
                    .child(
                        div()
                            .w(px(180.))
                            .child(form_field(interval_label, interval_input, None, cx)),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        Button::new("pool-community-save")
                            .primary()
                            .small()
                            .loading(self.community_saving)
                            .label(save_label.clone())
                            .accessibility_label(save_label)
                            .on_click(cx.listener(|this, _, _, cx| this.save_community(cx))),
                    )
                    .child(
                        Button::new("pool-community-refresh")
                            .small()
                            .loading(self.community_refreshing)
                            .label(refresh_label.clone())
                            .accessibility_label(refresh_label)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_community(cx))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(last_text),
                    ),
            );

        if let Some(err) = self
            .community
            .as_ref()
            .and_then(|c| c.last_error.as_ref())
            .filter(|e| !e.is_empty())
        {
            el = el.child(
                Alert::warning(
                    "pool-community-error",
                    rust_i18n::t!("pool.communityLastError", error = err.as_str()).to_string(),
                ),
            );
        }

        el.child(hint(crate::i18n::t("pool.communityHint"), cx))
            .into_any_element()
    }

    /* ---------- 无头测试辅助 ---------- */

    #[doc(hidden)]
    pub fn set_domains_for_tests(
        &mut self,
        domains: Vec<PoolDomainDto>,
        cx: &mut Context<Self>,
    ) {
        self.domains = domains;
        self.domains.sort_by(|a, b| a.host.cmp(&b.host));
        self.loading = false;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_probes_for_tests(
        &mut self,
        host: &str,
        items: Vec<(String, Option<u64>)>,
        cx: &mut Context<Self>,
    ) {
        self.probes.insert(
            host.to_string(),
            items
                .into_iter()
                .map(|(ip, rtt_ms)| ProbeItem { ip, rtt_ms })
                .collect(),
        );
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_overview_for_tests(
        &mut self,
        overview: Vec<DomainPoolDto>,
        cx: &mut Context<Self>,
    ) {
        self.overview = overview;
        self.overview_page = 1;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_last_refresh_for_tests(
        &mut self,
        hosts: usize,
        ok: usize,
        candidates: usize,
        cx: &mut Context<Self>,
    ) {
        self.last_refresh = Some(RefreshSummary {
            hosts,
            ok,
            candidates,
        });
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_overview_keyword_for_tests(
        &mut self,
        keyword: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overview_keyword
            .update(cx, |st, cx| st.set_value(keyword.to_string(), window, cx));
        self.overview_keyword_value = keyword.to_string();
        self.overview_page = 1;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_overview_source_index_for_tests(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = SourceFilter::ALL.get(index).copied() {
            self.set_overview_source(source, cx);
        }
    }

    #[doc(hidden)]
    pub fn set_community_for_tests(
        &mut self,
        settings: CommunityHostsSettings,
        cx: &mut Context<Self>,
    ) {
        self.community_enabled = settings.enabled;
        self.community = Some(settings);
        self.sync_community_controls = true;
        cx.notify();
    }

    pub fn community_form_for_tests(&self, cx: &App) -> (String, String) {
        (
            self.community_url.read(cx).value().to_string(),
            self.community_interval.read(cx).value().to_string(),
        )
    }

    pub fn domain_count(&self) -> usize {
        self.domains.len()
    }

    pub fn overview_count(&self) -> usize {
        self.overview.len()
    }

    pub fn filtered_overview_count(&self) -> usize {
        self.filtered_overview().len()
    }

    pub fn overview_page_no(&self) -> usize {
        self.overview_page
    }

    pub fn overview_pages(&self) -> usize {
        self.overview_total_pages()
    }

    pub fn overview_source_index(&self) -> usize {
        SourceFilter::ALL
            .iter()
            .position(|s| *s == self.overview_source)
            .unwrap_or(0)
    }

    pub fn is_host_expanded(&self, host: &str) -> bool {
        self.expanded_hosts.contains(host)
    }

    pub fn is_overview_expanded(&self, host: &str) -> bool {
        self.expanded_overview.contains(host)
    }

    pub fn is_builtin_expanded(&self, pattern: &str) -> bool {
        self.expanded_builtin.contains(pattern)
    }

    pub fn builtin_count(&self) -> usize {
        self.builtin.len()
    }

    pub fn builtin_patterns(&self) -> Vec<String> {
        self.builtin.iter().map(|g| g.pattern.clone()).collect()
    }

    pub fn community_enabled_state(&self) -> bool {
        self.community_enabled
    }

    pub fn editor_open(&self) -> bool {
        self.editor_open
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn has_probe(&self, host: &str) -> bool {
        self.probes.contains_key(host)
    }

    pub fn probe_status_text(&self, host: &str, ip: &str, cx: &App) -> String {
        self.probe_text(host, ip, cx).0
    }
}

impl Render for IpPoolPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.sync_community_controls {
            self.sync_community_controls = false;
            cx.defer_in(window, |this, window, cx| {
                this.apply_community_controls(window, cx);
            });
        }
        if self.close_editor_pending {
            self.close_editor_pending = false;
            cx.defer_in(window, |_this, window, cx| {
                window.close_dialog(cx);
            });
        }
        if self.locale != crate::i18n::current() {
            self.locale = crate::i18n::current();
            cx.defer_in(window, |this, window, cx| {
                this.refresh_placeholders(window, cx);
            });
        }
        let toasts = std::mem::take(&mut self.pending_toasts);
        for (kind, message) in toasts {
            cx.defer_in(window, move |_this, window, cx| {
                show_toast(kind, message, window, cx);
            });
        }

        v_flex()
            .id("page-pool")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .child(self.render_domains_card(cx))
            .when(!self.overview.is_empty(), |el| {
                el.child(self.render_overview_card(cx))
            })
            .when(!self.builtin.is_empty(), |el| {
                el.child(self.render_builtin_card(cx))
            })
            .child(self.render_community_card(cx))
    }
}

/* ===================== 渲染辅助 ===================== */

fn overview_ip_row(src: &str, label_key: &str, ips: &[String], cx: &App) -> AnyElement {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .py_0p5()
        .child(source_tag(src).child(crate::i18n::t(label_key)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .child(ips.join("   ")),
        )
        .into_any_element()
}

/* ===================== 确认弹窗辅助 ===================== */

fn open_remove_host_confirm(
    weak: WeakEntity<IpPoolPage>,
    host: String,
    window: &mut Window,
    cx: &mut App,
) {
    let title = rust_i18n::t!("pool.removeConfirm", host = host.as_str()).to_string();
    confirm(
        window,
        cx,
        ConfirmOptions::new(
            title,
            "",
            crate::i18n::t("pool.remove"),
            crate::i18n::t("pool.cancel"),
        ),
        move |_, _, cx| {
            let host = host.clone();
            let removed = crate::i18n::t("pool.removed");
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    this.remove_host_with_toast(host.clone(), Some(removed), cx);
                });
            }
        },
    );
}

fn open_remove_ip_confirm(
    weak: WeakEntity<IpPoolPage>,
    host: String,
    ip: String,
    window: &mut Window,
    cx: &mut App,
) {
    let title = rust_i18n::t!("pool.removeIpConfirm", ip = ip.as_str()).to_string();
    confirm(
        window,
        cx,
        ConfirmOptions::new(
            title,
            "",
            crate::i18n::t("pool.remove"),
            crate::i18n::t("pool.cancel"),
        ),
        move |_, _, cx| {
            let host = host.clone();
            let ip = ip.clone();
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| this.remove_ip(host.clone(), ip.clone(), cx));
            }
        },
    );
}

/* ===================== 单测 ===================== */

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(pattern: &str, host: &str, sources: &[&str]) -> DomainPoolDto {
        DomainPoolDto {
            pattern: pattern.to_string(),
            host: host.to_string(),
            override_ips: if sources.contains(&"override") {
                vec!["1.1.1.1".into()]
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

    #[test]
    fn overview_filter_matches_keyword_case_insensitively() {
        let items = vec![
            dto("*.Figma.com", "figma.com", &["override", "builtin", "dns"]),
            dto("office.com", "office.com", &["dns"]),
            dto("outlook.com", "outlook.com", &["dynamic", "dns"]),
        ];
        let all = filter_overview(&items, "", SourceFilter::All);
        assert_eq!(all.len(), 3);
        let hit = filter_overview(&items, "  OFFICE ", SourceFilter::All);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].host, "office.com");
        let none = filter_overview(&items, "nope", SourceFilter::All);
        assert!(none.is_empty());
    }

    #[test]
    fn overview_filter_by_source_kind() {
        let items = vec![
            dto("figma.com", "figma.com", &["override", "builtin", "dns"]),
            dto("office.com", "office.com", &["dns"]),
            dto("outlook.com", "outlook.com", &["dynamic", "dns"]),
        ];
        let dns_only = filter_overview(&items, "", SourceFilter::DnsOnly);
        assert_eq!(dns_only.len(), 1);
        assert_eq!(dns_only[0].host, "office.com");

        let dynamic = filter_overview(&items, "", SourceFilter::Dynamic);
        assert_eq!(dynamic.len(), 1);
        assert_eq!(dynamic[0].host, "outlook.com");

        let builtin = filter_overview(&items, "", SourceFilter::Builtin);
        assert_eq!(builtin.len(), 1);
        assert_eq!(builtin[0].host, "figma.com");

        let over = filter_overview(&items, "", SourceFilter::Override);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].host, "figma.com");

        // 关键词与来源同时生效
        let combined = filter_overview(&items, "figma", SourceFilter::Dynamic);
        assert!(combined.is_empty());
    }

    #[test]
    fn ip_count_excludes_dns_sources() {
        let a = dto("figma.com", "figma.com", &["override", "builtin", "dns"]);
        assert_eq!(ip_count(&a), 2);
        let b = dto("office.com", "office.com", &["dns"]);
        assert_eq!(ip_count(&b), 0);
        let c = dto("x.com", "x.com", &["dynamic", "dns"]);
        assert_eq!(ip_count(&c), 2);
    }

    #[test]
    fn source_mapping_labels_and_tags() {
        assert_eq!(source_label_key("override"), "pool.srcOverride");
        assert_eq!(source_label_key("dynamic"), "pool.srcDynamic");
        assert_eq!(source_label_key("builtin"), "pool.srcBuiltin");
        assert_eq!(source_label_key("dns"), "pool.srcDns");
        assert_eq!(source_label_key("other"), "pool.srcDns");
    }

    #[test]
    fn community_interval_parse_clamps() {
        assert_eq!(parse_interval_hours(" 24 "), 24);
        assert_eq!(parse_interval_hours(""), 0);
        assert_eq!(parse_interval_hours("abc"), 0);
        assert_eq!(parse_interval_hours("9999"), 720);
        assert_eq!(parse_interval_hours("720"), 720);
    }

    #[test]
    fn datetime_formatting_handles_zero_and_known_ts() {
        assert_eq!(format_datetime_ms(0), "—");
        let s = format_datetime_ms(1_700_000_000_000);
        assert_eq!(s.len(), 19, "YYYY-MM-DD HH:mm:ss 长度应为 19，实际 {s:?}");
        assert_eq!(s.as_bytes()[4], b'-');
        assert_eq!(s.as_bytes()[10], b' ');
        let m = format_minute_ms(1_700_000_000_000);
        assert_eq!(m.len(), 16);
    }

    #[test]
    fn source_filter_order_matches_vue() {
        assert_eq!(SourceFilter::ALL[0], SourceFilter::All);
        assert_eq!(SourceFilter::ALL[1], SourceFilter::Override);
        assert_eq!(SourceFilter::ALL[2], SourceFilter::Dynamic);
        assert_eq!(SourceFilter::ALL[3], SourceFilter::Builtin);
        assert_eq!(SourceFilter::ALL[4], SourceFilter::DnsOnly);
        assert_eq!(SourceFilter::All.label_key(), "pool.srcAll");
        assert_eq!(SourceFilter::DnsOnly.label_key(), "pool.srcDnsOnly");
    }
}
