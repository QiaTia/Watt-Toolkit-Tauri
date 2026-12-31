//! 加速页（对齐 `ui/src/views/AcceleratorPage.vue` + `stores/accelerate.ts`）：
//! - 加速模式卡（Hosts / 系统代理 / PAC / 仅代理端口，运行中禁用）
//! - 启停卡（状态圆点 / 文案 / 错误信息、启停按钮、探测摘要、上下行流量）
//! - 加速项目卡（来源标签、搜索、全选/清空、刷新、按分组折叠的勾选树、连通性测试）
//! - 说明卡
//!
//! 勾选状态持久化到 `ProxySettings.enabled_accelerate_ids`（首次运行回退云端默认值）；
//! 分组展开态持久化到 `Settings/UiState.json` 的 `accelActiveGroups`（替代 Vue 版
//! WebView `localStorage`）；检索时自动展开全部命中分组，退出检索恢复原状态。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, rgb, AnyElement, Entity, FontWeight, Hsla, Subscription, Window,
};
use watt_config::ProxySettings;
use watt_config::ProxyMode;
use watt_service::accelerate::{
    AccelerateCatalog, AccelerateCatalogDto, AccelerateProject, AccelerateProjectGroup,
    ConnectivityTestItem,
};
use watt_service::engine::{EngineStartParams, EngineStateDto, FlowStatsDto, ProbeSummary};

use super::{
    card, engine_state_label_key, format_bytes, icon_card_title, service_call,
};

/// 模式按钮顺序（与 Vue `modeOptions` 一致）
const MODES: [ProxyMode; 4] = [
    ProxyMode::Hosts,
    ProxyMode::System,
    ProxyMode::Pac,
    ProxyMode::ProxyOnly,
];

/// 启动预探测摘要轮询窗口（对齐 proxy store `PROBE_POLL_TIMEOUT_MS = 15_000`）
const PROBE_POLL_TIMEOUT: Duration = Duration::from_secs(15);
/// 带覆盖 IP 项目的自动健康检查上限（对齐 `ipOverrideTargets().slice(0, 12)`）
const OVERRIDE_HEALTH_LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupState {
    None,
    Some,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupHealth {
    Unknown,
    Ok,
    Bad,
}

#[derive(Clone, Debug)]
struct ProbeTarget {
    id: String,
    host: String,
    strict: bool,
}

/* ===================== 纯函数（目录过滤 / 探测格式化） ===================== */

/// 递归收集项目及其全部子孙 Id
fn collect_project_ids(project: &AccelerateProject, out: &mut Vec<String>) {
    out.push(project.id.clone());
    for child in &project.items {
        collect_project_ids(child, out);
    }
}

/// 分组内全部项目 Id（含子项目）
fn collect_group_ids(group: &AccelerateProjectGroup) -> Vec<String> {
    let mut out = Vec::new();
    for p in &group.items {
        collect_project_ids(p, &mut out);
    }
    out
}

/// 云端默认勾选 Id（`default_checked` 的项目自身；与 Vue `defaultCheckedIds` 一致）
fn collect_default_checked(project: &AccelerateProject, out: &mut HashSet<String>) {
    if project.default_checked {
        out.insert(project.id.clone());
    }
    for child in &project.items {
        collect_default_checked(child, out);
    }
}

fn find_project<'a>(project: &'a AccelerateProject, id: &str) -> Option<&'a AccelerateProject> {
    if project.id == id {
        return Some(project);
    }
    project.items.iter().find_map(|c| find_project(c, id))
}

fn group_state(group: &AccelerateProjectGroup, checked: &HashSet<String>) -> GroupState {
    let ids = collect_group_ids(group);
    if ids.is_empty() {
        return GroupState::None;
    }
    let hit = ids.iter().filter(|id| checked.contains(*id)).count();
    if hit == 0 {
        GroupState::None
    } else if hit == ids.len() {
        GroupState::All
    } else {
        GroupState::Some
    }
}

fn group_count(group: &AccelerateProjectGroup, checked: &HashSet<String>) -> (usize, usize) {
    let ids = collect_group_ids(group);
    let hit = ids.iter().filter(|id| checked.contains(*id)).count();
    (hit, ids.len())
}

/// 项目名命中 → 保留整棵子树；仅子项命中 → 保留过滤后的子树；否则丢弃
fn match_project(project: &AccelerateProject, kw: &str) -> Option<AccelerateProject> {
    let kids: Vec<AccelerateProject> = project
        .items
        .iter()
        .filter_map(|c| match_project(c, kw))
        .collect();
    if project.name.to_lowercase().contains(kw) {
        Some(project.clone())
    } else if !kids.is_empty() {
        let mut filtered = project.clone();
        filtered.items = kids;
        Some(filtered)
    } else {
        None
    }
}

/// 已勾选分组置顶（GitHub 固定第一），未勾选分组保持原序在后
fn order_selected_first(
    mut groups: Vec<AccelerateProjectGroup>,
    checked: &HashSet<String>,
) -> Vec<AccelerateProjectGroup> {
    let (mut selected, rest): (Vec<_>, Vec<_>) = groups
        .drain(..)
        .partition(|g| group_state(g, checked) != GroupState::None);
    if let Some(pos) = selected.iter().position(|g| g.name.to_lowercase().contains("github")) {
        if pos > 0 {
            let github = selected.remove(pos);
            selected.insert(0, github);
        }
    }
    selected.extend(rest);
    selected
}

/// 关键词过滤 + 勾选置顶后的可见分组（对齐 Vue `visibleGroups`）
fn filter_visible_groups(
    groups: &[AccelerateProjectGroup],
    kw: &str,
    checked: &HashSet<String>,
) -> Vec<AccelerateProjectGroup> {
    if kw.is_empty() {
        return order_selected_first(groups.to_vec(), checked);
    }
    let mut out = Vec::new();
    for g in groups {
        if g.name.to_lowercase().contains(kw) {
            out.push(g.clone());
            continue;
        }
        let items: Vec<AccelerateProject> = g
            .items
            .iter()
            .filter_map(|p| match_project(p, kw))
            .collect();
        if !items.is_empty() {
            let mut filtered = g.clone();
            filtered.items = items;
            out.push(filtered);
        }
    }
    order_selected_first(out, checked)
}

/// 项目探测主机：第一个监听域名，回退匹配域名（剥 URL 前缀 / 通配符 / 端口 / 路径）
fn project_host(project: &AccelerateProject) -> String {
    let raw = project
        .rule
        .listening_domain_names
        .first()
        .or_else(|| project.rule.match_domain_names.first())
        .map(String::as_str)
        .unwrap_or("");
    let lower = raw.to_ascii_lowercase();
    let no_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    let host_port = no_scheme.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    host.strip_prefix("*.").unwrap_or(host).to_string()
}

/// 探测结果展示文本（'123 ms' | 'HTTP 404' | 'Timeout' | 'error'）
fn format_probe_result(r: &ConnectivityTestItem, strict: bool) -> String {
    if !r.ok {
        return if r.error.as_deref().is_some_and(|e| e.contains("超时")) {
            "Timeout".into()
        } else {
            "error".into()
        };
    }
    let status = r.status;
    if strict && status.is_some_and(|s| s >= 400) {
        return format!("HTTP {}", status.unwrap_or(0));
    }
    if !r.healthy {
        return status
            .map(|s| format!("HTTP {s}"))
            .unwrap_or_else(|| "error".into());
    }
    if r.latency_ms > 20_000 {
        return "Timeout".into();
    }
    format!("{} ms", r.latency_ms)
}

/// 仅「非 5xx（固定 IP 项目额外要求非 4xx）且在超时阈值内」算健康
fn is_probe_healthy(r: &ConnectivityTestItem, strict: bool) -> bool {
    if !r.ok || !r.healthy || r.latency_ms > 20_000 {
        return false;
    }
    if strict && r.status.is_some_and(|s| s >= 400) {
        return false;
    }
    true
}

/// 延迟文本配色（≤1000ms 绿 / >1000ms 橙 / Timeout·error·HTTP 4xx/5xx 红）
fn delay_color(text: &str) -> Hsla {
    if text.is_empty() {
        return rgb(0x52c41a).into();
    }
    if text == "Timeout" || text == "error" || text.starts_with("HTTP ") {
        return rgb(0xff4d4f).into();
    }
    let ms = text
        .trim_end_matches(" ms")
        .parse::<u32>()
        .ok();
    match ms {
        Some(ms) if ms > 1000 => rgb(0xfaad14).into(),
        _ => rgb(0x52c41a).into(),
    }
}

fn mode_label(mode: ProxyMode) -> String {
    crate::i18n::t(match mode {
        ProxyMode::Hosts => "accel.modes.hosts.label",
        ProxyMode::System => "accel.modes.system.label",
        ProxyMode::Pac => "accel.modes.pac.label",
        ProxyMode::ProxyOnly => "accel.modes.proxyOnly.label",
    })
}

fn source_tag(source: &str) -> Tag {
    if source == "cloud" {
        Tag::success().child(crate::i18n::t("accel.sourceCloud"))
    } else {
        Tag::warning().child(crate::i18n::t("accel.sourceCache"))
    }
}

/// macOS 上 Hosts 模式不可用（443 特权端口）：就地降级为 PAC（对齐 Vue settings store）
fn normalize_loaded_settings(settings: ProxySettings) -> ProxySettings {
    #[cfg(target_os = "macos")]
    {
        let mut settings = settings;
        if settings.proxy_mode == ProxyMode::Hosts {
            settings.proxy_mode = ProxyMode::Pac;
        }
        settings
    }
    #[cfg(not(target_os = "macos"))]
    {
        settings
    }
}

/* ===================== 页面 ===================== */

pub struct AcceleratorPage {
    // 引擎
    state: EngineStateDto,
    stats: FlowStatsDto,
    probe_summary: Option<ProbeSummary>,
    /// 探测摘要轮询截止时刻（启动后 15s 内等待预探测结果）
    probe_deadline: Option<Instant>,
    /// 启停命令在途（与 Starting/Stopping 一起构成 busy）
    operating: bool,

    // 设置
    settings: ProxySettings,
    settings_loaded: bool,
    /// 勾选集合持久化的待写值（单任务按最新值串行落盘，避免并发乱序覆盖）
    enabled_persist_pending: Option<Vec<String>>,
    /// 勾选集合持久化 drain 任务是否在途
    enabled_persist_running: bool,

    // 目录与勾选
    catalog: Option<AccelerateCatalog>,
    source: Option<String>,
    loading: bool,
    refreshing: bool,
    error: Option<String>,
    checked: HashSet<String>,
    probe_results: HashMap<String, String>,
    testing_groups: HashSet<String>,
    active_groups: HashSet<String>,
    /// 进入检索前的展开态快照（退出检索恢复）
    pre_search_groups: Option<HashSet<String>>,

    // UI
    keyword: Entity<InputState>,
    keyword_value: String,
    locale: &'static str,
    pending_toast: Option<(ToastKind, String)>,

    _subscriptions: Vec<Subscription>,
}

impl AcceleratorPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = crate::i18n::current();
        let keyword = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::t("accel.searchPlaceholder"))
        });
        let mut this = Self {
            state: EngineStateDto::Stopped,
            stats: FlowStatsDto {
                up_bytes: 0,
                down_bytes: 0,
            },
            probe_summary: None,
            probe_deadline: None,
            operating: false,
            settings: ProxySettings::default(),
            settings_loaded: false,
            enabled_persist_pending: None,
            enabled_persist_running: false,
            catalog: None,
            source: None,
            loading: false,
            refreshing: false,
            error: None,
            checked: HashSet::new(),
            probe_results: HashMap::new(),
            testing_groups: HashSet::new(),
            active_groups: HashSet::new(),
            pre_search_groups: None,
            keyword,
            keyword_value: String::new(),
            locale,
            pending_toast: None,
            _subscriptions: Vec::new(),
        };
        let sub = cx.subscribe_in(
            &this.keyword,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::Change = event {
                    let kw = input.read(cx).value().to_string();
                    if kw != this.keyword_value {
                        this.set_keyword_value(kw, cx);
                    }
                }
            },
        );
        this._subscriptions.push(sub);
        this.spawn_host_tasks(cx);
        this
    }

    /* ---------- 初始加载 / 事件订阅 / 轮询 ---------- */

    fn spawn_host_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };

        // 1) 初始载入：设置 → 目录 → 引擎状态（先有目录，运行态触发的覆盖 IP 健康检查才拿得到目标）
        self.loading = true;
        let svc = services.clone();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let svc = svc.clone();
                async move {
                    let state = svc.engine_get_state().await;
                    let stats = svc.engine_get_stats().await;
                    let settings = svc.settings_get_proxy().await;
                    let catalog = svc.accelerate_get_projects().await;
                    (state, stats, settings, catalog)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if let Some((state, stats, settings, catalog)) = res {
                    match settings {
                        Ok(s) => {
                            let s = normalize_loaded_settings(s);
                            this.settings = s;
                            this.settings_loaded = true;
                        }
                        Err(e) => tracing::warn!("读取代理设置失败: {e}"),
                    }
                    match catalog {
                        Ok(dto) => this.apply_catalog(dto),
                        Err(e) => this.error = Some(e),
                    }
                    if let Ok(state) = state {
                        this.apply_state(state, cx);
                    }
                    if let Ok(stats) = stats {
                        if this.running() {
                            this.stats = stats;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();

        // 2) 引擎状态事件：托盘 / 侧栏 / 其它入口触发的启停也同步过来
        let svc = services.clone();
        let mut rx = services.events.subscribe_engine_state();
        cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let state = service_call({
                    let s = svc.clone();
                    async move { s.engine_get_state().await }
                })
                .await;
                let Some(Ok(state)) = state else { continue };
                let updated = this.update(cx, |this, cx| this.apply_state(state, cx));
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        // 3) 运行中每秒刷新统计 + 启动探测摘要（15s 窗口）
        let svc = services.clone();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(1))
                .await;
            let Ok((running, need_probe)) = this.update(cx, |this, _| {
                (
                    this.running(),
                    this.probe_summary.is_none()
                        && this
                            .probe_deadline
                            .is_some_and(|deadline| Instant::now() < deadline),
                )
            }) else {
                break;
            };
            if !running {
                continue;
            }
            let stats = service_call({
                let s = svc.clone();
                async move { s.engine_get_stats().await }
            })
            .await;
            if let Some(Ok(stats)) = stats {
                let updated = this.update(cx, |this, cx| {
                    if this.running() {
                        this.stats = stats;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
            if need_probe {
                let summary = service_call({
                    let s = svc.clone();
                    async move { s.engine_probe_summary().await }
                })
                .await;
                if let Some(Ok(Some(summary))) = summary {
                    let updated = this.update(cx, |this, cx| {
                        this.probe_summary = Some(summary);
                        this.probe_deadline = None;
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn apply_state(&mut self, state: EngineStateDto, cx: &mut Context<Self>) {
        let was_running = self.running();
        let now_running = matches!(state, EngineStateDto::Running { .. });
        if !now_running {
            self.stats = FlowStatsDto {
                up_bytes: 0,
                down_bytes: 0,
            };
            self.probe_summary = None;
            self.probe_deadline = None;
        }
        self.state = state;
        if now_running && !was_running {
            self.probe_summary = None;
            self.probe_deadline = Some(Instant::now() + PROBE_POLL_TIMEOUT);
            self.scan_override_health(cx);
        }
        cx.notify();
    }

    fn apply_catalog(&mut self, dto: AccelerateCatalogDto) {
        let catalog = dto.catalog;
        let valid: HashSet<String> = catalog
            .groups
            .iter()
            .flat_map(collect_group_ids)
            .collect();
        let mut checked = HashSet::new();
        if self.settings.enabled_accelerate_ids_initialized {
            for id in &self.settings.enabled_accelerate_ids {
                if valid.contains(id) {
                    checked.insert(id.clone());
                }
            }
        } else {
            for g in &catalog.groups {
                for p in &g.items {
                    collect_default_checked(p, &mut checked);
                }
            }
        }
        self.checked = checked;
        self.error = None;
        self.source = Some(dto.source);

        let state = crate::ui_state::current();
        let mut active: HashSet<String> = match state.accel_active_groups {
            Some(saved) => saved
                .into_iter()
                .filter(|id| catalog.groups.iter().any(|g| &g.id == id))
                .collect(),
            None => catalog
                .groups
                .iter()
                .filter(|g| g.show || group_state(g, &self.checked) != GroupState::None)
                .map(|g| g.id.clone())
                .collect(),
        };
        if !self.normalized_keyword().is_empty() {
            self.pre_search_groups = Some(active.clone());
            active = catalog.groups.iter().map(|g| g.id.clone()).collect();
        } else {
            self.pre_search_groups = None;
        }
        self.active_groups = active;
        self.catalog = Some(catalog);
    }

    /* ---------- 设置 / 模式 ---------- */

    fn forward_port(&self) -> u16 {
        if self.settings.system_proxy_port == 0 {
            watt_config::constants::DEFAULT_HTTP_PROXY_PORT
        } else {
            self.settings.system_proxy_port
        }
    }

    /// 当前模式说明（不含运行中提示）
    pub fn current_mode_description(&self) -> String {
        let mode = self.settings.proxy_mode;
        let port = self.forward_port();
        let desc = match mode {
            ProxyMode::Hosts => crate::i18n::t("accel.modes.hosts.desc"),
            ProxyMode::System => {
                rust_i18n::t!("accel.modes.system.desc", port = port).to_string()
            }
            ProxyMode::Pac => rust_i18n::t!("accel.modes.pac.desc", port = port).to_string(),
            ProxyMode::ProxyOnly => {
                rust_i18n::t!("accel.modes.proxyOnly.desc", port = port).to_string()
            }
        };
        if mode == ProxyMode::Hosts {
            if cfg!(target_os = "macos") {
                return format!("{desc} {}", crate::i18n::t("accel.modes.hosts.descMac"));
            }
            if cfg!(target_os = "windows") {
                return format!("{desc} {}", crate::i18n::t("accel.modes.hosts.descWin"));
            }
        }
        desc
    }

    /// 切换加速模式（运行中 / macOS Hosts 忽略），并持久化到磁盘
    pub fn select_mode(&mut self, mode: ProxyMode, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        if mode == ProxyMode::Hosts && cfg!(target_os = "macos") {
            return;
        }
        if self.settings.proxy_mode == mode {
            return;
        }
        self.settings.proxy_mode = mode;
        cx.notify();
        // 只补丁 proxy_mode 字段：加速页持有的其余字段可能是旧快照，
        // 整对象写回会把设置页刚保存的端口 / DNS / 二级代理等修改静默回退。
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call(async move { services.settings_set_proxy_mode(mode).await }).await;
            match res {
                Some(Ok(latest)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.settings = normalize_loaded_settings(latest);
                        cx.notify();
                    });
                }
                Some(Err(e)) => {
                    tracing::warn!("保存代理模式失败: {e}");
                    let _ = this.update(cx, |this, cx| {
                        this.queue_toast(
                            ToastKind::Error,
                            crate::i18n::t("common.saveFailed"),
                            cx,
                        );
                    });
                }
                None => {}
            }
        })
        .detach();
    }

    /// 重新从磁盘读取代理设置（切换到本页时由外壳调用，避免用旧快照启动引擎）
    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call(async move { services.settings_get_proxy().await }).await;
            if let Some(Ok(s)) = res {
                let _ = this.update(cx, |this, cx| {
                    this.settings = normalize_loaded_settings(s);
                    this.settings_loaded = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /* ---------- 引擎启停 ---------- */

    pub fn running(&self) -> bool {
        matches!(self.state, EngineStateDto::Running { .. })
    }

    fn busy(&self) -> bool {
        self.operating
            || matches!(
                self.state,
                EngineStateDto::Starting | EngineStateDto::Stopping
            )
    }

    fn toggle_engine(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if crate::services::try_services().is_none() {
            return;
        }
        if self.running() {
            self.stop_engine(cx);
            return;
        }
        if self.catalog.is_none() {
            self.load_catalog(false, true, cx);
            return;
        }
        self.start_engine(cx);
    }

    fn start_engine(&mut self, cx: &mut Context<Self>) {
        if self.busy() || self.running() {
            return;
        }
        if let Some(err) = self.error.clone() {
            self.queue_toast(ToastKind::Error, err, cx);
            return;
        }
        if self.checked.is_empty() {
            self.queue_toast(
                ToastKind::Warning,
                crate::i18n::t("accel.noCheckedHint"),
                cx,
            );
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        let mut ids: Vec<String> = self.checked.iter().cloned().collect();
        ids.sort();
        // 页面缓存仅作磁盘读取失败时的兜底；正常情况下以磁盘最新设置为准，
        // 避免设置页保存后本页仍用启动时的旧端口 / DNS / 模式启动引擎。
        let fallback = self.settings.clone();

        self.operating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                let latest = match services.settings_get_proxy().await {
                    Ok(s) => normalize_loaded_settings(s),
                    Err(e) => {
                        tracing::warn!("读取代理设置失败，回退页面缓存: {e}");
                        fallback.clone()
                    }
                };
                let mut params = EngineStartParams {
                    mode: latest.proxy_mode,
                    listen_ip: None,
                    https_port: None,
                    http_port: latest.enable_http_proxy_to_https.then_some(80u16),
                    forward_proxy_port: Some(latest.system_proxy_port),
                    socks5_port: latest.socks5_proxy_enable.then_some(latest.socks5_proxy_port),
                    enable_http_to_https: latest.enable_http_proxy_to_https,
                    two_level_agent: latest.two_level_agent.clone(),
                    dns: latest.dns.clone(),
                    server_side_proxy_token: None,
                    rules: Vec::new(),
                    probe_cache_persist: false,
                    probe_top_k: None,
                    terminal_proxy_enable: latest.terminal_proxy_enable,
                };
                if !ids.is_empty() {
                    params.rules = services.accelerate_get_rules(ids).await?;
                }
                let state = services.engine_start(params).await?;
                Ok::<(ProxySettings, EngineStateDto), String>((latest, state))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.operating = false;
                match res {
                    Some(Ok((latest, state))) => {
                        this.settings = latest;
                        this.apply_state(state, cx);
                    }
                    Some(Err(e)) => this.apply_state(
                        EngineStateDto::Error {
                            message: e,
                            code: None,
                        },
                        cx,
                    ),
                    None => this.apply_state(
                        EngineStateDto::Error {
                            message: "服务未初始化".into(),
                            code: None,
                        },
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_engine(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.operating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.engine_stop().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.operating = false;
                match res {
                    Some(Ok(state)) => this.apply_state(state, cx),
                    Some(Err(e)) => {
                        tracing::warn!("停止引擎失败: {e}");
                        this.queue_toast(ToastKind::Error, e, cx);
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 探测摘要 / 连通性测试 ---------- */

    /// 探测摘要素描文案（对齐 Vue `probeStatusText` + `probe.partial` 分支）
    pub fn probe_text(&self) -> String {
        match &self.probe_summary {
            None => crate::i18n::t("accel.probe.running"),
            Some(s) if !s.finished => crate::i18n::t("accel.probe.partial"),
            Some(s) if s.ok == 0 => crate::i18n::t("accel.probe.failed"),
            Some(s) => rust_i18n::t!(
                "accel.probe.done",
                ok = s.ok,
                total = s.candidates,
                ms = s.fastest_ms.unwrap_or(0)
            )
            .to_string(),
        }
    }

    fn group_health(&self, group: &AccelerateProjectGroup) -> GroupHealth {
        fn walk(
            p: &AccelerateProject,
            results: &HashMap<String, String>,
            seen: &mut usize,
            good: &mut usize,
        ) {
            if let Some(text) = results.get(&p.id) {
                *seen += 1;
                if text != "Timeout" && text != "error" && !text.starts_with("HTTP ") {
                    *good += 1;
                }
            }
            for child in &p.items {
                walk(child, results, seen, good);
            }
        }
        let mut seen = 0;
        let mut good = 0;
        for p in &group.items {
            walk(p, &self.probe_results, &mut seen, &mut good);
        }
        if seen == 0 {
            GroupHealth::Unknown
        } else if good > 0 {
            GroupHealth::Ok
        } else {
            GroupHealth::Bad
        }
    }

    /// 带覆盖 IP 的项目（最多 12 个，固定 IP 判定收紧）
    fn ip_override_targets(&self) -> Vec<ProbeTarget> {
        fn walk(
            p: &AccelerateProject,
            out: &mut Vec<ProbeTarget>,
            seen: &mut HashSet<String>,
        ) {
            if p.rule.fields.ip_address.is_some() && !seen.contains(&p.id) {
                let host = project_host(p);
                if !host.is_empty() {
                    seen.insert(p.id.clone());
                    out.push(ProbeTarget {
                        id: p.id.clone(),
                        host,
                        strict: true,
                    });
                }
            }
            for child in &p.items {
                walk(child, out, seen);
            }
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(catalog) = &self.catalog {
            for g in &catalog.groups {
                for p in &g.items {
                    walk(p, &mut out, &mut seen);
                }
            }
        }
        out.truncate(OVERRIDE_HEALTH_LIMIT);
        out
    }

    /// 带覆盖 IP 项目的自动健康检查（引擎运行后触发；失败静默）
    fn scan_override_health(&mut self, cx: &mut Context<Self>) {
        let targets = self.ip_override_targets();
        if targets.is_empty() {
            return;
        }
        self.spawn_probe(targets, None, false, cx);
    }

    fn spawn_probe(
        &mut self,
        targets: Vec<ProbeTarget>,
        clear_group: Option<String>,
        fail_all_toast: bool,
        cx: &mut Context<Self>,
    ) {
        let mut hosts: Vec<String> = Vec::new();
        for t in &targets {
            if !hosts.iter().any(|h| h == &t.host) {
                hosts.push(t.host.clone());
            }
        }
        if hosts.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                watt_service::accelerate::accelerate_connectivity_test(hosts).await
            })
            .await;
            let Some(results) = res else {
                if clear_group.is_some() {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(gid) = &clear_group {
                            this.testing_groups.remove(gid);
                        }
                        cx.notify();
                    });
                }
                return;
            };
            let by_host: HashMap<String, ConnectivityTestItem> = results
                .into_iter()
                .map(|r| (r.host.clone(), r))
                .collect();
            let fail_all = !targets.is_empty()
                && targets.iter().all(|t| {
                    by_host
                        .get(&t.host)
                        .is_none_or(|r| !is_probe_healthy(r, t.strict))
                });
            let updates: Vec<(String, String)> = targets
                .iter()
                .filter_map(|t| {
                    by_host
                        .get(&t.host)
                        .map(|r| (t.id.clone(), format_probe_result(r, t.strict)))
                })
                .collect();
            let _ = this.update(cx, |this, cx| {
                for (id, text) in updates {
                    this.probe_results.insert(id, text);
                }
                if let Some(gid) = &clear_group {
                    this.testing_groups.remove(gid);
                }
                if fail_all_toast && fail_all {
                    this.queue_toast(
                        ToastKind::Error,
                        crate::i18n::t("accel.testAllFailed"),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 分组连通性测试：仅测当前勾选项，同 host 去重（对齐 Vue `testGroup`）
    pub fn run_group_test(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if self.testing_groups.contains(group_id) {
            return;
        }
        let Some(group) = self.catalog.as_ref().and_then(|c| {
            c.groups.iter().find(|g| g.id == group_id).cloned()
        }) else {
            return;
        };
        // 展开该分组，便于看到逐项结果
        if !self.active_groups.contains(group_id) {
            self.active_groups.insert(group_id.to_string());
            if self.normalized_keyword().is_empty() {
                self.persist_active_groups();
            }
        }
        fn walk(
            p: &AccelerateProject,
            checked: &HashSet<String>,
            out: &mut Vec<ProbeTarget>,
        ) {
            if checked.contains(&p.id) {
                let host = project_host(p);
                if !host.is_empty() {
                    out.push(ProbeTarget {
                        id: p.id.clone(),
                        host,
                        strict: p.rule.fields.ip_address.is_some(),
                    });
                }
            }
            for child in &p.items {
                walk(child, checked, out);
            }
        }
        let mut targets = Vec::new();
        for p in &group.items {
            walk(p, &self.checked, &mut targets);
        }
        if targets.is_empty() {
            self.queue_toast(
                ToastKind::Warning,
                crate::i18n::t("accel.testEmpty"),
                cx,
            );
            cx.notify();
            return;
        }
        self.testing_groups.insert(group_id.to_string());
        cx.notify();
        self.spawn_probe(targets, Some(group_id.to_string()), true, cx);
    }

    /* ---------- 目录加载 / 勾选 ---------- */

    pub fn total_count(&self) -> usize {
        self.catalog
            .as_ref()
            .map(|c| c.groups.iter().map(|g| collect_group_ids(g).len()).sum())
            .unwrap_or(0)
    }

    pub fn checked_count(&self) -> usize {
        self.checked.len()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub fn mode(&self) -> ProxyMode {
        self.settings.proxy_mode
    }

    pub fn loaded_settings(&self) -> &ProxySettings {
        &self.settings
    }

    pub fn is_group_open(&self, group_id: &str) -> bool {
        self.active_groups.contains(group_id)
    }

    pub fn probe_result(&self, id: &str) -> Option<&str> {
        self.probe_results.get(id).map(String::as_str)
    }

    fn normalized_keyword(&self) -> String {
        self.keyword_value.trim().to_lowercase()
    }

    fn visible_groups(&self) -> Vec<AccelerateProjectGroup> {
        let Some(catalog) = &self.catalog else {
            return Vec::new();
        };
        filter_visible_groups(&catalog.groups, &self.normalized_keyword(), &self.checked)
    }

    pub fn visible_group_names(&self) -> Vec<String> {
        self.visible_groups().iter().map(|g| g.name.clone()).collect()
    }

    fn persist_active_groups(&self) {
        let mut ids: Vec<String> = self.active_groups.iter().cloned().collect();
        ids.sort();
        crate::ui_state::update(|s| s.accel_active_groups = Some(ids));
    }

    /// 展开/折叠分组并持久化（检索态下改动不落盘，退出检索后恢复检索前状态）
    pub fn toggle_group_open(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if self.active_groups.contains(group_id) {
            self.active_groups.remove(group_id);
        } else {
            self.active_groups.insert(group_id.to_string());
        }
        if self.normalized_keyword().is_empty() {
            self.persist_active_groups();
        }
        cx.notify();
    }

    fn set_keyword_value(&mut self, kw: String, cx: &mut Context<Self>) {
        let was_searching = !self.normalized_keyword().is_empty();
        self.keyword_value = kw;
        let now_searching = !self.normalized_keyword().is_empty();
        if !was_searching && now_searching {
            // 进入检索：记住原展开态，自动展开所有分组（含命中组）
            self.pre_search_groups = Some(self.active_groups.clone());
            if let Some(catalog) = &self.catalog {
                self.active_groups = catalog.groups.iter().map(|g| g.id.clone()).collect();
            }
        } else if was_searching && !now_searching {
            // 退出检索：恢复进入检索前的展开态
            if let Some(prev) = self.pre_search_groups.take() {
                self.active_groups = prev;
            }
        }
        cx.notify();
    }

    fn load_catalog(&mut self, force: bool, start_after: bool, cx: &mut Context<Self>) {
        if !force && self.catalog.is_some() {
            if start_after {
                self.start_engine(cx);
            }
            return;
        }
        if self.loading || self.refreshing {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            if start_after {
                self.start_engine(cx);
            }
            return;
        };
        if force {
            // 刷新列表：旧探测结果已过期
            self.probe_results.clear();
            self.refreshing = true;
        }
        self.loading = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    if force {
                        s.accelerate_refresh().await
                    } else {
                        s.accelerate_get_projects().await
                    }
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.refreshing = false;
                let mut failed: Option<String> = None;
                match res {
                    Some(Ok(dto)) => this.apply_catalog(dto),
                    Some(Err(e)) => {
                        this.error = Some(e.clone());
                        failed = Some(e);
                    }
                    None => {
                        let e = "服务未初始化".to_string();
                        this.error = Some(e.clone());
                        failed = Some(e);
                    }
                }
                if start_after {
                    if let Some(err) = failed {
                        this.queue_toast(ToastKind::Error, err, cx);
                    } else {
                        this.start_engine(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn persist_enabled(&mut self, cx: &mut Context<Self>) {
        let mut ids: Vec<String> = self.checked.iter().cloned().collect();
        ids.sort();
        self.settings.enabled_accelerate_ids = ids.clone();
        self.settings.enabled_accelerate_ids_initialized = true;
        let Some(services) = crate::services::try_services() else {
            return;
        };
        // 单任务按「最新值」串行落盘：连续快速勾选只保留最后一次待写值，
        // 避免多个异步任务乱序抢锁导致旧集合最后落盘（界面与磁盘不一致）。
        self.enabled_persist_pending = Some(ids);
        if self.enabled_persist_running {
            return;
        }
        self.enabled_persist_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                // 取最新待写值；无待写值时在同一闭包里清除 running 标记，避免丢唤醒
                let next = this.update(cx, |this, _| {
                    match this.enabled_persist_pending.take() {
                        Some(ids) => Some(ids),
                        None => {
                            this.enabled_persist_running = false;
                            None
                        }
                    }
                });
                let Ok(Some(ids)) = next else {
                    break;
                };
                let res = service_call({
                    let s = services.clone();
                    async move { s.accelerate_set_enabled(ids).await }
                })
                .await;
                match res {
                    Some(Ok(())) => {}
                    Some(Err(e)) => tracing::warn!("勾选状态保存失败: {e}"),
                    // 服务不可用时继续下一轮，下一轮无待写值会清除 running 标记
                    None => tracing::warn!("勾选状态保存失败: 服务未初始化"),
                }
            }
        })
        .detach();
    }

    /// 切换单个项目勾选（含子项目联动：勾选父项启用整树，取消父项整树取消）
    pub fn toggle_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        let ids = {
            let Some(catalog) = &self.catalog else {
                return;
            };
            let Some(project) = catalog
                .groups
                .iter()
                .flat_map(|g| g.items.iter())
                .find_map(|p| find_project(p, project_id))
            else {
                return;
            };
            let mut ids = Vec::new();
            collect_project_ids(project, &mut ids);
            ids
        };
        let removing = self.checked.contains(project_id);
        for id in ids {
            if removing {
                self.checked.remove(&id);
            } else {
                self.checked.insert(id);
            }
        }
        self.persist_enabled(cx);
        cx.notify();
    }

    /// 切换分组勾选：全选 ↔ 全不选（部分勾选时点击 → 全选）
    pub fn toggle_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        let ids = {
            let Some(catalog) = &self.catalog else {
                return;
            };
            let Some(group) = catalog.groups.iter().find(|g| g.id == group_id) else {
                return;
            };
            collect_group_ids(group)
        };
        if ids.is_empty() {
            return;
        }
        let hit = ids.iter().filter(|id| self.checked.contains(*id)).count();
        let remove_all = hit == ids.len();
        for id in ids {
            if remove_all {
                self.checked.remove(&id);
            } else {
                self.checked.insert(id);
            }
        }
        self.persist_enabled(cx);
        cx.notify();
    }

    /// 全选 / 清空整个目录
    pub fn set_all(&mut self, checked: bool, cx: &mut Context<Self>) {
        if checked {
            self.checked = self
                .catalog
                .as_ref()
                .map(|c| c.groups.iter().flat_map(collect_group_ids).collect())
                .unwrap_or_default();
        } else {
            self.checked.clear();
        }
        self.persist_enabled(cx);
        cx.notify();
    }

    fn queue_toast(&mut self, kind: ToastKind, message: String, cx: &mut Context<Self>) {
        self.pending_toast = Some((kind, message));
        cx.notify();
    }

    /// 语言切换后刷新搜索框占位符（其它文案在 render 中即时读取 i18n）
    fn refresh_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.locale = crate::i18n::current();
        let placeholder = crate::i18n::t("accel.searchPlaceholder");
        cx.defer_in(window, move |this, window, cx| {
            this.keyword.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
            });
            cx.notify();
        });
    }

    /* ---------- 无头测试辅助 ---------- */

    /// 无头测试：直接注入设置与目录（不触发网络 / 磁盘 / 服务调用）
    #[doc(hidden)]
    pub fn set_data_for_tests(
        &mut self,
        settings: ProxySettings,
        catalog: AccelerateCatalog,
        source: &str,
        cx: &mut Context<Self>,
    ) {
        self.settings = settings;
        self.settings_loaded = true;
        self.apply_catalog(AccelerateCatalogDto {
            catalog,
            source: source.to_string(),
        });
        cx.notify();
    }

    /// 无头测试：直接设置检索关键词（等价输入框 Change）
    #[doc(hidden)]
    pub fn set_keyword_for_tests(&mut self, kw: &str, cx: &mut Context<Self>) {
        self.set_keyword_value(kw.to_string(), cx);
    }

    /// 无头测试：注入引擎状态
    #[doc(hidden)]
    pub fn set_state_for_tests(&mut self, state: EngineStateDto, cx: &mut Context<Self>) {
        self.apply_state(state, cx);
    }

    /// 无头测试：注入探测摘要
    #[doc(hidden)]
    pub fn set_probe_summary_for_tests(
        &mut self,
        summary: Option<ProbeSummary>,
        cx: &mut Context<Self>,
    ) {
        self.probe_summary = summary;
        cx.notify();
    }

    /* ---------- 渲染 ---------- */

    fn render_mode_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let selected = self.settings.proxy_mode;
        let track = cx.theme().muted;
        let (desc_color, desc) = if running {
            (
                cx.theme().warning,
                crate::i18n::t("accel.runningSwitchHint"),
            )
        } else {
            (cx.theme().muted_foreground, self.current_mode_description())
        };

        let callout_bg = if running {
            cx.theme().warning.opacity(0.1)
        } else {
            crate::theme::soft_surface(cx)
        };

        card(cx)
            .child(icon_card_title(
                IconName::Gauge,
                crate::i18n::t("accel.modeTitle"),
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .p_1()
                    .rounded(px(12.))
                    .bg(track)
                    .children(MODES.into_iter().map(|mode| {
                        let label = mode_label(mode);
                        let disabled = running
                            || (mode == ProxyMode::Hosts && cfg!(target_os = "macos"));
                        Button::new(format!("accel-mode-{}", mode.as_str()))
                            .flex_1()
                            .label(label.clone())
                            .accessibility_label(label)
                            .when(selected == mode, |b| b.primary())
                            .when(selected != mode, |b| b.ghost())
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_mode(mode, cx)
                            }))
                    })),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .bg(callout_bg)
                    .child(
                        Icon::new(IconName::Info)
                            .size(px(15.))
                            .text_color(desc_color)
                            .mt(px(2.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .line_height(relative(1.6))
                            .text_color(if running {
                                desc_color
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(desc),
                    ),
            )
    }

    fn render_operate_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let busy = self.busy();
        let muted = cx.theme().muted_foreground;
        let state = self.state.clone();
        let accent = if running {
            cx.theme().success
        } else if matches!(state, EngineStateDto::Error { .. }) {
            cx.theme().danger
        } else {
            muted
        };
        let label = crate::i18n::t(engine_state_label_key(&state));
        let error_message = match &state {
            EngineStateDto::Error { message, .. } => Some(message.clone()),
            _ => None,
        };
        let toggle_label = crate::i18n::t(if running {
            "accel.stop"
        } else {
            "accel.start"
        });
        let probe_text = self.probe_text();
        let stats = self.stats.clone();
        let stat_block = |key: &'static str, icon: IconName, value: String, icon_color: Hsla| {
            h_flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2p5()
                .rounded(px(12.))
                .bg(crate::theme::soft_surface(cx))
                .child(
                    div()
                        .size(px(30.))
                        .rounded(px(9.))
                        .bg(icon_color.opacity(0.14))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(icon).size(px(16.)).text_color(icon_color)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child(crate::i18n::t(key)))
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(value),
                        ),
                )
        };

        card(cx)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(46.))
                                    .rounded(px(13.))
                                    .bg(accent.opacity(0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(
                                        Icon::new(IconName::Rocket)
                                            .size(px(22.))
                                            .text_color(accent),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_lg()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(label),
                                            )
                                            .child(
                                                div()
                                                    .size(px(8.))
                                                    .rounded_full()
                                                    .bg(accent),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(if running {
                                                probe_text.clone()
                                            } else {
                                                crate::i18n::t("home.idleHint")
                                            }),
                                    ),
                            )
                            .when_some(error_message, |el, msg| {
                                el.child(div().text_sm().text_color(cx.theme().danger).child(msg))
                            }),
                    )
                    .child(
                        Button::new("accel-toggle")
                            .icon(IconName::Power)
                            .loading(busy)
                            .label(toggle_label.clone())
                            .accessibility_label(toggle_label)
                            .when(running, |b| b.danger())
                            .when(!running, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_engine(cx))),
                    ),
            )
            .when(running, |el| {
                el.child(
                    h_flex()
                        .gap_3()
                        .w_full()
                        .child(stat_block(
                            "common.up",
                            IconName::ArrowUp,
                            format_bytes(stats.up_bytes),
                            cx.theme().primary,
                        ))
                        .child(stat_block(
                            "common.down",
                            IconName::ArrowDown,
                            format_bytes(stats.down_bytes),
                            cx.theme().success,
                        )),
                )
            })
    }

    fn render_project(
        &self,
        project: &AccelerateProject,
        depth: usize,
        entity: &Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let checked = self.checked.contains(&project.id);
        let row = h_flex()
            .id(format!("accel-proj-row-{}", project.id))
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .rounded_md()
            .hover(|s| s.bg(crate::theme::neutral_hover(cx)))
            .when(depth > 0, |el| el.pl(px(32. * depth as f32)))
            .child(
                div().flex_1().min_w_0().child(
                    Checkbox::new(format!("accel-proj-{}", project.id))
                        .checked(checked)
                        .label(project.name.clone())
                        .on_click({
                            let entity = entity.clone();
                            let pid = project.id.clone();
                            move |_, _window, cx| {
                                entity.update(cx, |this, cx| {
                                    this.toggle_project(&pid, cx);
                                });
                            }
                        }),
                ),
            )
            .when(project.server_side, |el| {
                el.child(
                    Tag::info().child(crate::i18n::t("accel.serverSide")),
                )
            })
            .when_some(self.probe_results.get(&project.id), |el, text| {
                el.child(
                    div()
                        .text_xs()
                        .whitespace_nowrap()
                        .text_color(delay_color(text))
                        .child(text.clone()),
                )
            });
        let mut wrap = v_flex().w_full().child(row);
        if !project.items.is_empty() {
            let mut sub = v_flex().w_full().gap_1();
            for child in &project.items {
                sub = sub.child(self.render_project(child, depth + 1, entity, cx));
            }
            wrap = wrap.child(sub);
        }
        wrap.into_any_element()
    }

    fn render_group(
        &self,
        group: &AccelerateProjectGroup,
        entity: &Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.active_groups.contains(&group.id);
        let state = group_state(group, &self.checked);
        let (hit, total) = group_count(group, &self.checked);
        let health = self.group_health(group);
        let testing = self.testing_groups.contains(&group.id);
        let muted = cx.theme().muted_foreground;
        let test_label = crate::i18n::t("accel.connectivityTest");
        let group_name = group.name.clone();

        let header = h_flex()
            .id(format!("accel-group-header-{}", group.id))
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_t(px(11.))
            .hover(|s| s.bg(cx.theme().list_hover))
            .child(
                Checkbox::new(format!("accel-group-check-{}", group.id))
                    .checked(state == GroupState::All)
                    .indeterminate(state == GroupState::Some)
                    .accessibility_label(group_name.clone())
                    .on_click({
                        let entity = entity.clone();
                        let gid = group.id.clone();
                        move |_, _window, cx| {
                            entity.update(cx, |this, cx| {
                                this.toggle_group(&gid, cx);
                            });
                        }
                    }),
            )
            .child(
                h_flex()
                    .id(format!("accel-group-open-{}", group.id))
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let gid = group.id.clone();
                        move |this, _, _, cx| this.toggle_group_open(&gid, cx)
                    }))
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .small()
                        .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(group_name.clone()),
                    )
                    .child(Tag::secondary().child(format!("{hit}/{total}")))
                    .when(health == GroupHealth::Bad, |el| {
                        el.child(
                            Tag::danger().child(crate::i18n::t("accel.groupUnavailable")),
                        )
                    }),
            )
            .child(
                Button::new(format!("accel-group-test-{}", group.id))
                    .small()
                    .loading(testing)
                    .label(test_label.clone())
                    .accessibility_label(test_label)
                    .on_click(cx.listener({
                        let gid = group.id.clone();
                        move |this, _, _, cx| this.run_group_test(&gid, cx)
                    })),
            );

        let mut wrap = v_flex()
            .id(format!("accel-group-{}", group.id))
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(cx.theme().border.opacity(0.85))
            .bg(cx.theme().background)
            .child(header);
        if open {
            let mut rows = v_flex().w_full().px_1().pb_2().gap_0p5();
            for p in &group.items {
                rows = rows.child(self.render_project(p, 0, entity, cx));
            }
            wrap = wrap.child(rows);
        }
        wrap.into_any_element()
    }

    fn render_projects_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let loading = self.loading;
        let refreshing = self.refreshing;
        let error = self.error.clone();
        let source = self.source.clone();
        let has_catalog = self.catalog.is_some();
        let total = self.total_count();
        let checked = self.checked_count();
        let all_selected = total > 0 && checked == total;
        let visible = self.visible_groups();
        let select_label = crate::i18n::t(if all_selected {
            "accel.clearAll"
        } else {
            "accel.selectAll"
        });
        let refresh_label = crate::i18n::t("accel.refresh");
        let search_label = crate::i18n::t("accel.searchPlaceholder");

        let mut card_el = card(cx).child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(icon_card_title(
                            IconName::Rocket,
                            crate::i18n::t("accel.projectsTitle"),
                            cx,
                        ))
                        .when_some(source, |el, src| el.child(source_tag(&src))),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(200.)).child(
                            Input::new(&self.keyword)
                                .small()
                                .cleanable(true)
                                .aria_label(search_label),
                        ))
                        .child(
                            Button::new("accel-select-all")
                                .small()
                                .label(select_label.clone())
                                .accessibility_label(select_label)
                                .disabled(loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_all(!all_selected, cx)
                                })),
                        )
                        .child(
                            Button::new("accel-refresh")
                                .small()
                                .loading(refreshing || loading)
                                .label(refresh_label.clone())
                                .accessibility_label(refresh_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_catalog(true, false, cx)
                                })),
                        ),
                ),
        );

        if let Some(err) = error {
            card_el = card_el.child(Alert::error(
                "accel-load-error",
                rust_i18n::t!("accel.loadFailed", error = err).to_string(),
            ));
        }

        if loading && !has_catalog {
            card_el = card_el.child(
                v_flex()
                    .gap_2()
                    .py_2()
                    .child(Skeleton::new().h(px(18.)))
                    .child(Skeleton::new().h(px(18.)))
                    .child(Skeleton::new().h(px(18.)))
                    .child(Skeleton::new().h(px(18.)))
                    .child(Skeleton::new().h(px(18.))),
            );
        } else {
            let ratio = if total > 0 {
                checked as f32 / total as f32
            } else {
                0.0
            };
            card_el = card_el.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .flex_shrink_0()
                            .child(
                                rust_i18n::t!(
                                    "accel.checkedSummary",
                                    checked = checked,
                                    total = total
                                )
                                .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(80.))
                            .child(
                                Progress::new("accel-checked-progress")
                                    .xsmall()
                                    .color(cx.theme().primary)
                                    .value(ratio * 100.),
                            ),
                    ),
            );
            if visible.is_empty() {
                card_el = card_el.child(
                    h_flex()
                        .w_full()
                        .py_8()
                        .justify_center()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(crate::i18n::t("accel.noMatch")),
                        ),
                );
            } else {
                let entity = cx.entity();
                let mut list = v_flex().w_full().gap_2();
                for group in &visible {
                    list = list.child(self.render_group(group, &entity, cx));
                }
                card_el = card_el.child(list);
            }
        }
        card_el.into_any_element()
    }

    fn render_hint_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let port = self.forward_port();
        card(cx)
            .child(icon_card_title(
                IconName::Info,
                crate::i18n::t("accel.hintTitle"),
                cx,
            ))
            .child(
                div()
                    .text_sm()
                    .line_height(relative(1.8))
                    .text_color(cx.theme().muted_foreground)
                    .child(rust_i18n::t!("accel.hint", port = port).to_string()),
            )
    }
}

impl Render for AcceleratorPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.locale != crate::i18n::current() {
            self.refresh_locale(window, cx);
        }
        if let Some((kind, message)) = self.pending_toast.take() {
            cx.defer_in(window, move |_this, window, cx| match kind {
                ToastKind::Warning => crate::widgets::toast::warning(window, cx, message),
                ToastKind::Error => crate::widgets::toast::error(window, cx, message),
            });
        }

        v_flex()
            .id("page-accelerator")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .child(self.render_mode_card(cx))
            .child(self.render_operate_card(cx))
            .child(self.render_projects_card(cx))
            .child(self.render_hint_card(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use watt_config::{DomainRule, DomainRuleFields};

    fn project(id: &str, name: &str, default_checked: bool, host: &str) -> AccelerateProject {
        AccelerateProject {
            id: id.into(),
            name: name.into(),
            order: 0,
            port: 443,
            default_checked,
            server_side: false,
            rule: DomainRule {
                match_domain_names: vec![host.into()],
                listening_domain_names: vec![host.into()],
                order: 0,
                fields: DomainRuleFields::default(),
            },
            items: Vec::new(),
        }
    }

    fn group(id: &str, name: &str, show: bool, items: Vec<AccelerateProject>) -> AccelerateProjectGroup {
        AccelerateProjectGroup {
            id: id.into(),
            name: name.into(),
            order: 0,
            show,
            items,
        }
    }

    fn probe(ok: bool, healthy: bool, status: Option<u16>, latency_ms: u64, error: Option<&str>) -> ConnectivityTestItem {
        ConnectivityTestItem {
            host: "example.com".into(),
            ok,
            healthy,
            status,
            latency_ms,
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn group_ids_and_state() {
        let mut p = project("p1", "P1", false, "a.com");
        p.items.push(project("p1a", "P1a", false, "b.com"));
        let g = group("g1", "G1", true, vec![p]);
        assert_eq!(collect_group_ids(&g), vec!["p1", "p1a"]);

        let mut checked = HashSet::new();
        assert_eq!(group_state(&g, &checked), GroupState::None);
        checked.insert("p1".to_string());
        assert_eq!(group_state(&g, &checked), GroupState::Some);
        checked.insert("p1a".to_string());
        assert_eq!(group_state(&g, &checked), GroupState::All);
        assert_eq!(group_count(&g, &checked), (2, 2));
    }

    #[test]
    fn search_filters_and_keeps_matched_subtree() {
        let mut parent = project("p1", "GitHub Web", false, "github.com");
        parent.items.push(project("p1a", "GitHub Gist", false, "gist.github.com"));
        parent.items.push(project("p1b", "Something Else", false, "other.com"));
        let steam = project("p2", "Steam Store", false, "store.steampowered.com");
        let groups = vec![
            group("g-steam", "Steam", true, vec![steam]),
            group("g-gh", "GitHub", true, vec![parent]),
        ];
        let checked = HashSet::new();

        // 命中父项 → 保留整棵子树
        let v = filter_visible_groups(&groups, "github web", &checked);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].id, "g-gh");
        assert_eq!(v[0].items[0].items.len(), 2);

        // 仅命中子项 → 只保留命中的子项
        let v = filter_visible_groups(&groups, "gist", &checked);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].items.len(), 1);
        assert_eq!(v[0].items[0].id, "p1");
        assert_eq!(v[0].items[0].items.len(), 1);
        assert_eq!(v[0].items[0].items[0].id, "p1a");

        // 命中分组名 → 整组保留
        let v = filter_visible_groups(&groups, "steam", &checked);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].id, "g-steam");

        // 无命中
        assert!(filter_visible_groups(&groups, "nope", &checked).is_empty());
    }

    #[test]
    fn selected_groups_first_with_github_pinned() {
        let groups = vec![
            group(
                "steam",
                "Steam",
                true,
                vec![project("p-s", "S", false, "steam.com")],
            ),
            group(
                "google",
                "Google 翻译",
                true,
                vec![project("p-g", "G", true, "translate.googleapis.com")],
            ),
            group(
                "gh",
                "GitHub",
                true,
                vec![project("p-gh", "GH", true, "github.com")],
            ),
        ];
        let mut checked = HashSet::new();
        checked.insert("p-g".to_string());
        checked.insert("p-gh".to_string());
        // 已勾选分组置顶，其中 GitHub 固定第一
        let ordered = order_selected_first(groups.clone(), &checked);
        let names: Vec<&str> = ordered.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["GitHub", "Google 翻译", "Steam"]);

        // 未勾选任何项时保持原序
        let ordered = filter_visible_groups(&groups, "", &HashSet::new());
        assert_eq!(
            ordered.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            vec!["Steam", "Google 翻译", "GitHub"]
        );
    }

    #[test]
    fn project_host_strips_scheme_wildcard_port_path() {
        let mut p = project("a", "A", false, "x");
        let cases = [
            ("*.steamcommunity.com", "steamcommunity.com"),
            ("https://api.github.com/repos", "api.github.com"),
            ("HTTP://Example.COM:8080/path", "example.com"),
            ("store.steampowered.com", "store.steampowered.com"),
        ];
        for (raw, expected) in cases {
            p.rule.listening_domain_names = vec![raw.into()];
            assert_eq!(project_host(&p), expected, "raw={raw}");
        }
        // 监听域名为空 → 回退匹配域名
        p.rule.listening_domain_names = vec![];
        p.rule.match_domain_names = vec!["*.figma.com".into()];
        assert_eq!(project_host(&p), "figma.com");
    }

    #[test]
    fn probe_result_formatting_and_health() {
        assert_eq!(format_probe_result(&probe(false, false, None, 0, Some("连接超时")), false), "Timeout");
        assert_eq!(format_probe_result(&probe(false, false, None, 0, Some("dns error")), false), "error");
        assert_eq!(format_probe_result(&probe(true, true, Some(404), 80, None), true), "HTTP 404");
        assert_eq!(format_probe_result(&probe(true, true, Some(404), 80, None), false), "80 ms");
        assert_eq!(format_probe_result(&probe(true, false, Some(502), 80, None), false), "HTTP 502");
        assert_eq!(format_probe_result(&probe(true, true, Some(200), 25_000, None), false), "Timeout");
        assert_eq!(format_probe_result(&probe(true, true, Some(200), 123, None), false), "123 ms");

        assert!(is_probe_healthy(&probe(true, true, Some(404), 80, None), false));
        assert!(!is_probe_healthy(&probe(true, true, Some(404), 80, None), true));
        assert!(!is_probe_healthy(&probe(true, false, Some(503), 80, None), false));
        assert!(!is_probe_healthy(&probe(false, false, None, 0, Some("x")), false));
    }

    #[test]
    fn delay_colors_match_original_thresholds() {
        let ok: Hsla = rgb(0x52c41a).into();
        let mid: Hsla = rgb(0xfaad14).into();
        let bad: Hsla = rgb(0xff4d4f).into();
        assert_eq!(delay_color("123 ms"), ok);
        assert_eq!(delay_color("1000 ms"), ok);
        assert_eq!(delay_color("1001 ms"), mid);
        assert_eq!(delay_color("Timeout"), bad);
        assert_eq!(delay_color("error"), bad);
        assert_eq!(delay_color("HTTP 404"), bad);
    }
}
