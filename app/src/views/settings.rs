//! 设置页（对齐 `ui/src/views/SettingsPage.vue`）：
//! - 通用：主题三态分段（即时生效，通知外壳同步顶栏）、语言下拉（即时生效）
//! - 代理设置：代理模式、正向代理端口、HTTP→HTTPS、SOCKS5、终端代理（运行中锁定）
//! - 二级代理：启用开关 + 协议/地址/端口/用户名/密码（运行中不锁定，与 Vue 一致）
//! - DNS 设置：有序解析服务器列表（增删、上移/下移、填充默认、DoH 连通性测试）
//! - CA 证书：信任状态/剩余有效期 + 证书信息表 + 安装/移除/导出/诊断/重新生成
//! - 软件更新：自动检查、间隔、更新源、已跳过版本（清除）、保存更新设置 / 检查更新 / 手动下载
//!
//! 代理设置与更新设置均为「草稿」：代理设置由顶栏「保存设置」统一落盘（对齐 Vue AppHeader），
//! 更新设置由卡片内「保存更新设置」落盘；主题与语言即时生效并写入 `Settings/UiState.json`。

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, IndexPath, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, App, Context, Div, Entity, EventEmitter, Pixels, SharedString, Subscription,
    Window,
};

use watt_config::settings::UpdateSettings;
use watt_config::{DnsSettings, ProxyMode, ProxySettings};
use watt_service::cert::{CertStatusDto, CertificateInfo, TrustDiagnostics};
use watt_service::engine::EngineStateDto;

use super::about::RELEASE_PAGE_URL;
use crate::update::UpdateStatus;
use super::{
    card, format_datetime, hint, icon_card_title, kv_list, kv_row, mono, service_call,
};
use crate::theme::ThemePref;
use crate::update::UpdateStore;
use crate::widgets::confirm::{confirm, ConfirmOptions};

/// 默认 DoH 端点（与 Rust `DEFAULT_DOH_ADDRESS` 一致）
const DEFAULT_DOH: &str = "https://doh.pub/dns-query";
/// 内置服务器预设（顺序即优先级，对齐 Rust `DEFAULT_DOH_SERVERS` / `DEFAULT_DNS_SERVERS`）
const PRESET_DNS_SERVERS: [&str; 6] = [
    "https://doh.pub/dns-query",
    "https://dns.alidns.com/dns-query",
    "https://dns.google/dns-query",
    "223.5.5.5",
    "119.29.29.29",
    "114.114.114.114",
];
/// 代理模式顺序（与 Vue `modeOptions` 一致）
const MODES: [ProxyMode; 4] = [
    ProxyMode::Hosts,
    ProxyMode::System,
    ProxyMode::Pac,
    ProxyMode::ProxyOnly,
];
/// 二级代理协议下拉项（顺序与 Vue `proxyTypeOptions` 一致）
const PROXY_TYPES: [&str; 3] = ["HTTP", "SOCKS4", "SOCKS5"];

/// antd md=12（50% 列宽）在 1080 窗口、内容区 776px 下的等效宽度（920 最小窗口下 616px）
const COL2: Pixels = px(310.);
/// antd md=8（33% 列宽）的等效宽度
const COL3: Pixels = px(200.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Success,
    Warning,
    Error,
}

/// 设置页向 Shell 广播的全局变化（主题/语言由设置页控件修改时同步顶栏）
#[derive(Clone, Debug)]
pub enum SettingsEvent {
    ThemePrefChanged(ThemePref),
    LocaleChanged(&'static str),
}

struct DnsRow {
    id: u64,
    input: Entity<InputState>,
    _sub: Subscription,
}

/* ===================== 纯函数 ===================== */

fn is_doh_server(server: &str) -> bool {
    server.trim().to_ascii_lowercase().starts_with("https://")
}

fn dns_placeholder(index: usize) -> &'static str {
    if index == 0 {
        DEFAULT_DOH
    } else {
        "223.5.5.5"
    }
}

/// 展示用 DNS 列表：`resolver_servers` 非空直接使用；否则按旧字段合成（不落盘）
fn effective_dns_servers(dns: &DnsSettings) -> Vec<String> {
    if !dns.resolver_servers.is_empty() {
        return dns.resolver_servers.clone();
    }
    let mut legacy = Vec::new();
    if dns.use_doh {
        legacy.push(
            dns.custom_doh_address
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_DOH)
                .to_string(),
        );
    }
    if let Some(master) = dns.master_dns.as_deref().filter(|s| !s.is_empty()) {
        legacy.push(master.to_string());
    }
    legacy
}

/// 指纹按每两字符分组（对齐 Vue `groupFingerprint`）
fn group_fingerprint(hex: &str) -> String {
    let chars: Vec<char> = hex.chars().collect();
    let mut out = String::with_capacity(hex.len() + hex.len() / 2);
    for (i, ch) in chars.iter().enumerate() {
        if i > 0 && i % 2 == 0 {
            out.push(' ');
        }
        out.push(*ch);
    }
    out
}

/// 提权/授权取消判定（对齐 Vue `withCertError` 里的 cancelled 规则）
fn is_cancel_error(msg: &str) -> bool {
    msg.contains("取消") || msg.to_lowercase().contains("cancel") || msg.contains("-128")
}

fn cert_error_text(raw: String) -> String {
    if is_cancel_error(&raw) {
        crate::i18n::t("settings.elevateCancelled")
    } else {
        raw
    }
}

fn mode_label(mode: ProxyMode) -> String {
    let key = match mode {
        ProxyMode::Hosts => "accel.modes.hosts.label",
        ProxyMode::System => "accel.modes.system.label",
        ProxyMode::Pac => "accel.modes.pac.label",
        ProxyMode::ProxyOnly => "accel.modes.proxyOnly.label",
    };
    crate::i18n::t(key)
}

fn mode_labels() -> Vec<String> {
    MODES.into_iter().map(mode_label).collect()
}

fn mode_index(mode: ProxyMode) -> usize {
    MODES.iter().position(|m| *m == mode).unwrap_or(0)
}

fn mode_from_label(label: &str) -> Option<ProxyMode> {
    MODES.into_iter().find(|m| mode_label(*m) == label)
}

fn proxy_type_labels() -> Vec<String> {
    PROXY_TYPES.iter().map(|s| s.to_string()).collect()
}

fn proxy_type_index(proxy_type: Option<&str>) -> Option<usize> {
    let raw = proxy_type?.trim().to_ascii_uppercase();
    match raw.as_str() {
        "HTTP" | "HTTPCONNECT" => Some(0),
        "SOCKS4" => Some(1),
        "SOCKS5" => Some(2),
        _ => None,
    }
}

/// 端口输入解析：空 / 非法按 0（0 = 使用默认端口），超过 65535 夹紧
fn parse_port(value: &str) -> u16 {
    value
        .trim()
        .parse::<u32>()
        .map(|n| n.min(u16::MAX as u32) as u16)
        .unwrap_or(0)
}

/// 更新检查间隔：0..=720，空 / 非法回退 24（对齐 Vue computed setter）
fn parse_interval(value: &str) -> u64 {
    value
        .trim()
        .parse::<u64>()
        .map(|n| n.min(720))
        .unwrap_or(24)
}

/// 可空字符串：空串写回 `null`
fn same_update_settings(a: &UpdateSettings, b: &UpdateSettings) -> bool {
    a.auto_check == b.auto_check
        && a.check_interval_hours == b.check_interval_hours
        && a.endpoint == b.endpoint
        && a.skipped_version == b.skipped_version
}

fn nullable_from_input(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// macOS 上 Hosts 模式不可用（443 特权端口）：就地降级为 PAC（只改内存不改磁盘）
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

/// 将 PEM 写入指定目录下的 `watt-toolkit-ca.pem`（替代 Vue 的浏览器 Blob 下载）
fn save_pem_to_dir(dir: &Path, pem: &str) -> Result<String, String> {
    let path = dir.join("watt-toolkit-ca.pem");
    std::fs::write(&path, pem).map_err(|e| format!("写入证书文件失败: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

fn export_ca_to_downloads(pem: &str) -> Result<String, String> {
    let dir = dirs::download_dir()
        .or_else(dirs::home_dir)
        .ok_or_else(|| "无法定位下载目录".to_string())?;
    save_pem_to_dir(&dir, pem)
}

fn show_toast(kind: ToastKind, message: String, window: &mut Window, cx: &mut App) {
    match kind {
        ToastKind::Success => crate::widgets::toast::success(window, cx, message),
        ToastKind::Warning => crate::widgets::toast::warning(window, cx, message),
        ToastKind::Error => crate::widgets::toast::error(window, cx, message),
    }
}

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
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(label.into()),
        )
        .child(control)
        .when_some(hint_text, |el, h| el.child(hint(h, cx)))
}

fn col(width: Pixels, child: impl IntoElement) -> Div {
    let min_w = if width < px(280.) { width } else { px(280.) };
    div().flex_1().min_w(min_w).child(child)
}

/// macOS 系统设置风格的开关行：左侧标题（可带副说明），右侧开关，浅底色圆角卡片。
/// 注意无障碍名称只挂在 `Switch` 上，外层纯文本不再重复 aria_label。
fn switch_tile(
    label: impl Into<SharedString>,
    switch: Switch,
    hint_text: Option<String>,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .min_h(px(58.))
        .px_4()
        .py_3()
        .gap_4()
        .items_center()
        .justify_between()
        .rounded(px(10.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(crate::theme::soft_surface(cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .line_height(relative(1.4))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(label.into()),
                )
                .when_some(hint_text, |el, h| el.child(hint(h, cx))),
        )
        .child(switch)
}

/* ===================== 页面 ===================== */

pub struct SettingsPage {
    // 代理设置（草稿，顶栏保存）
    settings: ProxySettings,
    settings_loaded: bool,
    /// 最近一次与磁盘同步的代理设置快照：用于判断草稿是否有未保存修改
    disk_snapshot: ProxySettings,
    saving: bool,
    engine_running: bool,

    // 通用
    theme_pref: ThemePref,
    language_select: Entity<SelectState<Vec<String>>>,

    // 代理设置控件
    proxy_mode_select: Entity<SelectState<Vec<String>>>,
    sys_port: Entity<InputState>,
    socks5_port: Entity<InputState>,

    // 二级代理控件
    two_level_type_select: Entity<SelectState<Vec<String>>>,
    two_level_ip: Entity<InputState>,
    two_level_port: Entity<InputState>,
    two_level_username: Entity<InputState>,
    two_level_password: Entity<InputState>,

    // DNS（有序列表：每行独立输入状态）
    dns_rows: Vec<DnsRow>,
    dns_next_id: u64,
    probing_dns: Option<u64>,

    // 证书
    cert_status: Option<CertStatusDto>,
    cert_info: Option<CertificateInfo>,
    cert_error: Option<String>,
    cert_busy: bool,
    diagnosing: bool,
    diagnostics: Option<TrustDiagnostics>,

    // 更新
    update_store: Entity<UpdateStore>,
    update_settings: UpdateSettings,
    last_synced_update: UpdateSettings,
    update_saving: bool,
    update_interval: Entity<InputState>,
    update_endpoint: Entity<InputState>,
    app_version: Option<String>,

    // 其它
    locale: &'static str,
    pending_toasts: Vec<(ToastKind, String)>,
    /// 异步加载完成后，下一帧把数据回填到各输入框 / 下拉框（需要 Window）
    sync_controls: bool,
    /// 更新设置被外部（UpdateStore 初始加载 / 弹窗跳过版本）变更后，下一帧刷新更新表单输入框
    sync_update_inputs: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        update_store: Entity<UpdateStore>,
    ) -> Self {
        let state = crate::ui_state::current();
        let theme_pref = ThemePref::parse(&state.theme_mode);
        let locale = crate::i18n::current();
        let default_settings = ProxySettings::default();
        let default_update = update_store.read(cx).settings().clone();

        let language_select = cx.new(|cx| {
            SelectState::new(
                crate::i18n::LOCALES
                    .iter()
                    .map(|l| l.label.to_string())
                    .collect(),
                Some(IndexPath::new(crate::i18n::index_of(locale))),
                window,
                cx,
            )
        });
        let proxy_mode_select = cx.new(|cx| {
            SelectState::new(
                mode_labels(),
                Some(IndexPath::new(mode_index(default_settings.proxy_mode))),
                window,
                cx,
            )
        });
        let two_level_type_select = cx.new(|cx| {
            SelectState::new(proxy_type_labels(), None, window, cx)
        });

        let sys_port = cx.new(|cx| {
            InputState::new(window, cx).default_value(default_settings.system_proxy_port.to_string())
        });
        let socks5_port = cx.new(|cx| {
            InputState::new(window, cx).default_value(default_settings.socks5_proxy_port.to_string())
        });
        let optional_placeholder = crate::i18n::t("settings.optional");
        let two_level_ip = cx.new(|cx| {
            InputState::new(window, cx).placeholder("127.0.0.1")
        });
        let two_level_port = cx.new(|cx| InputState::new(window, cx));
        let two_level_username = cx.new(|cx| {
            InputState::new(window, cx).placeholder(optional_placeholder.clone())
        });
        let two_level_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(optional_placeholder.clone())
                .masked(true)
        });
        let update_interval = cx.new(|cx| {
            InputState::new(window, cx).default_value(default_update.check_interval_hours.to_string())
        });
        let update_endpoint = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::t("update.endpointPlaceholder"))
        });

        let mut this = Self {
            settings: default_settings.clone(),
            settings_loaded: false,
            disk_snapshot: default_settings,
            saving: false,
            engine_running: false,
            theme_pref,
            language_select,
            proxy_mode_select,
            sys_port,
            socks5_port,
            two_level_type_select,
            two_level_ip,
            two_level_port,
            two_level_username,
            two_level_password,
            dns_rows: Vec::new(),
            dns_next_id: 1,
            probing_dns: None,
            cert_status: None,
            cert_info: None,
            cert_error: None,
            cert_busy: false,
            diagnosing: false,
            diagnostics: None,
            update_store,
            update_settings: default_update.clone(),
            last_synced_update: default_update,
            update_saving: false,
            update_interval,
            update_endpoint,
            app_version: crate::services::try_services().map(|s| s.app_info().version),
            locale,
            pending_toasts: Vec::new(),
            sync_controls: false,
            sync_update_inputs: false,
            _subscriptions: Vec::new(),
        };

        // ---- 语言选择 ----
        let sub = cx.subscribe_in(
            &this.language_select,
            window,
            |this, _state, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(label)) = event {
                    if let Some(option) = crate::i18n::LOCALES.iter().find(|l| l.label == label) {
                        this.set_locale(option.code, window, cx);
                    }
                }
            },
        );
        this._subscriptions.push(sub);

        // ---- 代理模式选择 ----
        let sub = cx.subscribe(
            &this.proxy_mode_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                if let SelectEvent::Confirm(Some(label)) = event {
                    if let Some(mode) = mode_from_label(label) {
                        this.select_mode(mode, cx);
                    }
                }
            },
        );
        this._subscriptions.push(sub);

        // ---- 二级代理协议选择 ----
        let sub = cx.subscribe(
            &this.two_level_type_select,
            |this, _state, event: &SelectEvent<Vec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                this.settings.two_level_agent.proxy_type = value.clone();
                cx.notify();
            },
        );
        this._subscriptions.push(sub);

        // ---- 端口输入（运行中锁定） ----
        let sub = cx.subscribe_in(
            &this.sys_port,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && !this.engine_running {
                    let value = input.read(cx).value().to_string();
                    this.settings.system_proxy_port = parse_port(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &this.socks5_port,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && !this.engine_running {
                    let value = input.read(cx).value().to_string();
                    this.settings.socks5_proxy_port = parse_port(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);

        // ---- 二级代理输入 ----
        let sub = cx.subscribe_in(
            &this.two_level_ip,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.settings.two_level_agent.ip = nullable_from_input(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &this.two_level_port,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.settings.two_level_agent.port = parse_port(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &this.two_level_username,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.settings.two_level_agent.username = nullable_from_input(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &this.two_level_password,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.settings.two_level_agent.password = nullable_from_input(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);

        // ---- 更新设置输入 ----
        let sub = cx.subscribe_in(
            &this.update_interval,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.update_settings.check_interval_hours = parse_interval(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &this.update_endpoint,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.update_settings.endpoint = nullable_from_input(&value);
                    cx.notify();
                }
            },
        );
        this._subscriptions.push(sub);

        // 更新 store 的设置为单一真源：初始加载 / 弹窗跳过版本后回灌本页草稿与输入框
        let store_handle = this.update_store.clone();
        let set_update_store_sub = cx.observe(&store_handle, |this, store, cx| {
            let latest = store.read(cx).settings().clone();
            if !same_update_settings(&latest, &this.last_synced_update) {
                this.last_synced_update = latest.clone();
                this.update_settings = latest;
                this.sync_update_inputs = true;
                cx.notify();
            }
        });
        this._subscriptions.push(set_update_store_sub);

        this.spawn_host_tasks(cx);
        this
    }

    /* ---------- 初始加载 / 引擎状态订阅 ---------- */

    fn spawn_host_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };

        // 引擎状态订阅：运行中锁定代理设置相关字段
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
                let updated = this.update(cx, |this, cx| {
                    let running = matches!(state, EngineStateDto::Running { .. });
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

        // 初始加载：代理设置 + 引擎状态 + 证书状态/信息
        // （更新设置由 UpdateStore 统一加载，再经上面的 observe 回灌本页草稿与输入框）
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    let settings = s.settings_get_proxy().await;
                    let state = s.engine_get_state().await;
                    let cert_status = s.cert_get_status().await;
                    let cert_info = match &cert_status {
                        Ok(st) if st.installed => s.cert_get_info().await.ok(),
                        _ => None,
                    };
                    (settings, state, cert_status, cert_info)
                }
            })
            .await;
            let Some((settings, state, cert_status, cert_info)) = res else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match settings {
                    Ok(s) => {
                        let s = normalize_loaded_settings(s);
                        this.disk_snapshot = s.clone();
                        this.settings = s;
                        this.settings_loaded = true;
                    }
                    Err(e) => tracing::warn!("读取代理设置失败: {e}"),
                }
                if let Ok(state) = state {
                    this.engine_running = matches!(state, EngineStateDto::Running { .. });
                }
                match cert_status {
                    Ok(st) => {
                        this.cert_status = Some(st);
                        this.cert_info = cert_info;
                    }
                    Err(e) => tracing::warn!("读取证书状态失败: {e}"),
                }
                this.sync_controls = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// 把当前模型值回填到各输入框 / 下拉框（异步加载完成后的下一帧调用）
    fn apply_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.settings.clone();
        let ports = (
            s.system_proxy_port.to_string(),
            s.socks5_proxy_port.to_string(),
            s.two_level_agent.ip.clone().unwrap_or_default(),
            s.two_level_agent.port.to_string(),
            s.two_level_agent.username.clone().unwrap_or_default(),
            s.two_level_agent.password.clone().unwrap_or_default(),
        );
        self.sys_port
            .update(cx, |st, cx| st.set_value(ports.0, window, cx));
        self.socks5_port
            .update(cx, |st, cx| st.set_value(ports.1, window, cx));
        self.two_level_ip
            .update(cx, |st, cx| st.set_value(ports.2, window, cx));
        self.two_level_port
            .update(cx, |st, cx| st.set_value(ports.3, window, cx));
        self.two_level_username
            .update(cx, |st, cx| st.set_value(ports.4, window, cx));
        self.two_level_password
            .update(cx, |st, cx| st.set_value(ports.5, window, cx));

        let mode_idx = mode_index(s.proxy_mode);
        self.proxy_mode_select.update(cx, |st, cx| {
            st.set_items(mode_labels(), window, cx);
            st.set_selected_index(Some(IndexPath::new(mode_idx)), window, cx);
        });
        let type_idx = proxy_type_index(s.two_level_agent.proxy_type.as_deref());
        self.two_level_type_select
            .update(cx, |st, cx| {
                st.set_selected_index(type_idx.map(IndexPath::new), window, cx);
            });

        // DNS：不写回 resolver_servers（旧字段合成仅展示，用户编辑后才落内存）
        let dns_values = effective_dns_servers(&s.dns);
        self.rebuild_dns_rows(&dns_values, window, cx);

        let u = self.update_settings.clone();
        let interval = u.check_interval_hours.to_string();
        let endpoint = u.endpoint.clone().unwrap_or_default();
        self.update_interval
            .update(cx, |st, cx| st.set_value(interval, window, cx));
        self.update_endpoint
            .update(cx, |st, cx| st.set_value(endpoint, window, cx));

        let locale_idx = crate::i18n::index_of(crate::i18n::current());
        self.language_select.update(cx, |st, cx| {
            st.set_selected_index(Some(IndexPath::new(locale_idx)), window, cx);
        });
        cx.notify();
    }

    /// 回填更新设置输入框（UpdateStore 初始加载 / 弹窗跳过版本后）
    fn apply_update_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let u = self.update_settings.clone();
        let interval = u.check_interval_hours.to_string();
        let endpoint = u.endpoint.unwrap_or_default();
        self.update_interval
            .update(cx, |st, cx| st.set_value(interval, window, cx));
        self.update_endpoint
            .update(cx, |st, cx| st.set_value(endpoint, window, cx));
        cx.notify();
    }

    /// 语言变化后刷新依赖界面语言的控件（占位符 / 代理模式下拉项）
    fn refresh_locale_dependent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let optional = crate::i18n::t("settings.optional");
        self.two_level_username.update(cx, |st, cx| {
            st.set_placeholder(optional.clone(), window, cx);
        });
        self.two_level_password.update(cx, |st, cx| {
            st.set_placeholder(optional, window, cx);
        });
        self.update_endpoint.update(cx, |st, cx| {
            st.set_placeholder(crate::i18n::t("update.endpointPlaceholder"), window, cx);
        });
        let mode_idx = mode_index(self.settings.proxy_mode);
        self.proxy_mode_select.update(cx, |st, cx| {
            st.set_items(mode_labels(), window, cx);
            st.set_selected_index(Some(IndexPath::new(mode_idx)), window, cx);
        });
    }

    /* ---------- 主题 / 语言（即时生效） ---------- */

    pub fn set_theme_pref(
        &mut self,
        pref: ThemePref,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        crate::ui_state::update(|s| s.theme_mode = pref.as_str().to_string());
        crate::theme::apply(cx, pref, window);
        cx.emit(SettingsEvent::ThemePrefChanged(pref));
        cx.notify();
    }

    pub fn set_locale(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        let code = crate::i18n::normalize(code);
        crate::i18n::set_locale(code);
        self.locale = code;
        self.refresh_locale_dependent(window, cx);
        cx.emit(SettingsEvent::LocaleChanged(code));
        cx.notify();
    }

    /// 顶栏切换主题/语言后由 Shell 调用：同步本页控件显示
    pub fn sync_from_ui_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = crate::ui_state::current();
        self.theme_pref = ThemePref::parse(&state.theme_mode);
        self.locale = crate::i18n::current();
        let locale_idx = crate::i18n::index_of(self.locale);
        self.language_select.update(cx, |st, cx| {
            st.set_selected_index(Some(IndexPath::new(locale_idx)), window, cx);
        });
        self.refresh_locale_dependent(window, cx);
        cx.notify();
    }

    /* ---------- 代理设置 ---------- */

    pub fn select_mode(&mut self, mode: ProxyMode, cx: &mut Context<Self>) {
        if self.engine_running {
            return;
        }
        if mode == ProxyMode::Hosts && cfg!(target_os = "macos") {
            return;
        }
        if self.settings.proxy_mode != mode {
            self.settings.proxy_mode = mode;
            cx.notify();
        }
    }

    /// 保存代理设置（顶栏「保存设置」入口）
    pub fn save_proxy(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if !self.settings_loaded {
            self.push_toast(
                ToastKind::Error,
                crate::i18n::t("common.saveFailed"),
                cx,
            );
            return;
        }
        let Some(services) = crate::services::try_services() else {
            self.push_toast(
                ToastKind::Error,
                crate::i18n::t("common.saveFailed"),
                cx,
            );
            return;
        };
        self.saving = true;
        cx.notify();
        let settings = self.settings.clone();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.settings_save_proxy(settings).await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match res {
                    Some(Ok(merged)) => {
                        // 落盘结果是合并了勾选集合后的最终值，回填内存并刷新快照
                        let merged = normalize_loaded_settings(merged);
                        this.settings = merged.clone();
                        this.disk_snapshot = merged;
                        this.push_toast(
                            ToastKind::Success,
                            crate::i18n::t("common.saved"),
                            cx,
                        );
                    }
                    Some(Err(e)) => {
                        tracing::warn!("保存代理设置失败: {e}");
                        this.push_toast(
                            ToastKind::Error,
                            crate::i18n::t("common.saveFailed"),
                            cx,
                        );
                    }
                    None => this.push_toast(
                        ToastKind::Error,
                        crate::i18n::t("common.saveFailed"),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 切换到本页时从磁盘重新读取设置。
    ///
    /// 仅当草稿没有未保存修改时才覆盖，避免丢掉用户正在编辑的内容；
    /// 刷新草稿可拿到其它页面（加速页勾选 / 模式补丁）刚写入磁盘的最新值。
    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        if self.saving || !self.settings_loaded || self.settings != self.disk_snapshot {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call(async move { services.settings_get_proxy().await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Ok(s)) = res {
                    // 读盘期间用户可能已开始编辑或正在保存：此时保留草稿
                    if this.saving || this.settings != this.disk_snapshot {
                        return;
                    }
                    let s = normalize_loaded_settings(s);
                    this.settings = s.clone();
                    this.disk_snapshot = s;
                    this.sync_controls = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /* ---------- DNS 列表 ---------- */

    fn push_dns_row(
        &mut self,
        index: usize,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.dns_next_id;
        self.dns_next_id += 1;
        let placeholder = dns_placeholder(index);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_dns_edited(id, cx);
                }
            },
        );
        self.dns_rows.push(DnsRow {
            id,
            input,
            _sub: sub,
        });
    }

    fn rebuild_dns_rows(
        &mut self,
        values: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dns_rows.clear();
        for (i, value) in values.iter().enumerate() {
            self.push_dns_row(i, value, window, cx);
        }
    }

    fn refresh_dns_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (i, row) in self.dns_rows.iter().enumerate() {
            let placeholder = dns_placeholder(i);
            row.input.update(cx, |st, cx| {
                st.set_placeholder(placeholder, window, cx);
            });
        }
    }

    fn commit_dns(&mut self, cx: &mut Context<Self>) {
        let values: Vec<String> = self
            .dns_rows
            .iter()
            .map(|r| r.input.read(cx).value().to_string())
            .collect();
        self.settings.dns.resolver_servers = values;
    }

    fn on_dns_edited(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.dns_rows.iter().any(|r| r.id == id) {
            return;
        }
        self.commit_dns(cx);
        cx.notify();
    }

    pub fn add_dns_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.dns_rows.len();
        self.push_dns_row(index, "", window, cx);
        self.commit_dns(cx);
        cx.notify();
    }

    pub fn remove_dns_server(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.dns_rows.len() {
            return;
        }
        self.dns_rows.remove(index);
        self.refresh_dns_placeholders(window, cx);
        self.commit_dns(cx);
        cx.notify();
    }

    pub fn move_dns_server(
        &mut self,
        index: usize,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if index >= self.dns_rows.len() || target >= self.dns_rows.len() {
            return;
        }
        self.dns_rows.swap(index, target);
        self.refresh_dns_placeholders(window, cx);
        self.commit_dns(cx);
        cx.notify();
    }

    pub fn fill_default_dns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values: Vec<String> = PRESET_DNS_SERVERS.iter().map(|s| s.to_string()).collect();
        self.rebuild_dns_rows(&values, window, cx);
        self.commit_dns(cx);
        cx.notify();
    }

    fn probe_doh(&mut self, row_id: u64, cx: &mut Context<Self>) {
        if self.probing_dns.is_some() {
            return;
        }
        let Some(row) = self.dns_rows.iter().find(|r| r.id == row_id) else {
            return;
        };
        let endpoint = row.input.read(cx).value().trim().to_string();
        if !is_doh_server(&endpoint) {
            return;
        }
        if crate::services::try_services().is_none() {
            let msg = rust_i18n::t!(
                "settings.dohTestFail",
                error = "服务未初始化".to_string()
            )
            .to_string();
            self.push_toast(ToastKind::Error, msg, cx);
            return;
        }
        self.probing_dns = Some(row_id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call(async move {
                watt_service::settings::dns_probe_doh(Some(endpoint)).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.probing_dns = None;
                match res {
                    Some(Ok(dto)) => {
                        let msg = rust_i18n::t!(
                            "settings.dohTestOk",
                            host = dto.host,
                            ips = dto.ips.join(", "),
                            ms = dto.elapsed_ms
                        )
                        .to_string();
                        this.push_toast(ToastKind::Success, msg, cx);
                    }
                    Some(Err(e)) => {
                        let msg =
                            rust_i18n::t!("settings.dohTestFail", error = e).to_string();
                        this.push_toast(ToastKind::Error, msg, cx);
                    }
                    None => {
                        let msg = rust_i18n::t!(
                            "settings.dohTestFail",
                            error = "服务未初始化".to_string()
                        )
                        .to_string();
                        this.push_toast(ToastKind::Error, msg, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- CA 证书 ---------- */

    fn confirm_uninstall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        confirm(
            window,
            cx,
            ConfirmOptions::new(
                crate::i18n::t("settings.uninstallConfirm"),
                "",
                crate::i18n::t("settings.okRemove"),
                crate::i18n::t("settings.cancel"),
            ),
            move |_, _window, cx| {
                entity.update(cx, |this, cx| this.uninstall_cert(cx));
            },
        );
    }

    fn confirm_regenerate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        confirm(
            window,
            cx,
            ConfirmOptions::new(
                crate::i18n::t("settings.regenerateConfirm"),
                "",
                crate::i18n::t("settings.okRegenerate"),
                crate::i18n::t("settings.cancel"),
            ),
            move |_, _window, cx| {
                entity.update(cx, |this, cx| this.regenerate_cert(cx));
            },
        );
    }

    fn install_cert(&mut self, cx: &mut Context<Self>) {
        if self.cert_busy {
            return;
        }
        self.cert_error = None;
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.cert_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    let install = s.cert_install().await;
                    let status = s.cert_get_status().await;
                    let info = match &status {
                        Ok(st) if st.installed => s.cert_get_info().await.ok(),
                        _ => None,
                    };
                    (install, status, info)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.cert_busy = false;
                if let Some((install, status, info)) = res {
                    if let Ok(st) = status {
                        this.cert_status = Some(st);
                        this.cert_info = info;
                    }
                    match install {
                        Ok(_) => {
                            let installed = this
                                .cert_status
                                .as_ref()
                                .map(|s| s.installed)
                                .unwrap_or(false);
                            if installed {
                                this.push_toast(
                                    ToastKind::Success,
                                    crate::i18n::t("settings.certInstalled"),
                                    cx,
                                );
                            } else {
                                this.push_toast(
                                    ToastKind::Warning,
                                    crate::i18n::t("settings.certInstallVerifyFailed"),
                                    cx,
                                );
                            }
                        }
                        Err(e) => this.cert_error = Some(cert_error_text(e)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn uninstall_cert(&mut self, cx: &mut Context<Self>) {
        if self.cert_busy {
            return;
        }
        self.cert_error = None;
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.cert_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    let uninstall = s.cert_uninstall().await;
                    let status = s.cert_get_status().await;
                    let info = match &status {
                        Ok(st) if st.installed => s.cert_get_info().await.ok(),
                        _ => None,
                    };
                    (uninstall, status, info)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.cert_busy = false;
                if let Some((uninstall, status, info)) = res {
                    if let Ok(st) = status {
                        this.cert_status = Some(st);
                        this.cert_info = info;
                    }
                    match uninstall {
                        Ok(_) => this.push_toast(
                            ToastKind::Success,
                            crate::i18n::t("settings.certUninstalled"),
                            cx,
                        ),
                        Err(e) => this.cert_error = Some(cert_error_text(e)),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn regenerate_cert(&mut self, cx: &mut Context<Self>) {
        if self.cert_busy {
            return;
        }
        self.cert_error = None;
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.cert_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.cert_regenerate().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.cert_busy = false;
                match res {
                    Some(Ok(status)) => {
                        let warning = status.warning.clone();
                        this.cert_status = Some(status);
                        this.cert_info = None;
                        this.push_toast(
                            ToastKind::Warning,
                            crate::i18n::t("settings.certRegenerated"),
                            cx,
                        );
                        if let Some(warning) = warning {
                            this.push_toast(ToastKind::Warning, warning, cx);
                        }
                    }
                    Some(Err(e)) => this.cert_error = Some(cert_error_text(e)),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_cert(&mut self, cx: &mut Context<Self>) {
        self.cert_error = None;
        let Some(services) = crate::services::try_services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move {
                    let pem = s.cert_export_ca().await?;
                    export_ca_to_downloads(&pem)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Some(Ok(path)) => {
                        let msg = rust_i18n::t!("settings.certExported", path = path).to_string();
                        this.push_toast(ToastKind::Success, msg, cx);
                    }
                    Some(Err(e)) => this.cert_error = Some(cert_error_text(e)),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn diagnose_cert(&mut self, cx: &mut Context<Self>) {
        if self.diagnosing {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.diagnosing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = service_call({
                let s = services.clone();
                async move { s.cert_diagnose().await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.diagnosing = false;
                match res {
                    Some(Ok(diag)) => this.diagnostics = Some(diag),
                    Some(Err(e)) => this.push_toast(ToastKind::Error, e, cx),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 软件更新设置 ---------- */

    fn save_update_settings(&mut self, show_success: bool, cx: &mut Context<Self>) {
        if self.update_saving {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            if show_success {
                self.push_toast(
                    ToastKind::Error,
                    crate::i18n::t("common.saveFailed"),
                    cx,
                );
            }
            return;
        };
        self.update_saving = true;
        cx.notify();
        let settings = self.update_settings.clone();
        let settings_to_save = settings.clone();
        cx.spawn(async move |this, cx| {
            let res =
                service_call(async move { services.update_save_settings(settings_to_save) }).await;
            let _ = this.update(cx, |this, cx| {
                this.update_saving = false;
                match res {
                    Some(Ok(())) => {
                        this.last_synced_update = settings.clone();
                        this.update_store.update(cx, |store, cx| {
                            store.adopt_settings(settings.clone(), cx);
                        });
                        if show_success {
                            this.push_toast(
                                ToastKind::Success,
                                crate::i18n::t("common.saved"),
                                cx,
                            );
                        }
                    }
                    Some(Err(e)) => this.push_toast(ToastKind::Error, e, cx),
                    None => {
                        if show_success {
                            this.push_toast(
                                ToastKind::Error,
                                crate::i18n::t("common.saveFailed"),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_skipped_version(&mut self, cx: &mut Context<Self>) {
        self.update_settings.skipped_version = None;
        self.last_synced_update = self.update_settings.clone();
        let settings = self.update_settings.clone();
        self.update_store.update(cx, |store, cx| {
            store.adopt_settings(settings, cx);
        });
        self.save_update_settings(false, cx);
        cx.notify();
    }

    fn check_update_now(&mut self, cx: &mut Context<Self>) {
        self.update_store
            .update(cx, |store, cx| store.check_and_open(cx));
    }

    fn push_toast(&mut self, kind: ToastKind, message: String, cx: &mut Context<Self>) {
        self.pending_toasts.push((kind, message));
        cx.notify();
    }

    /* ---------- 无头测试辅助 ---------- */

    #[doc(hidden)]
    pub fn set_data_for_tests(&mut self, settings: ProxySettings, cx: &mut Context<Self>) {
        self.settings = settings;
        self.settings_loaded = true;
        self.sync_controls = true;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_state_for_tests(&mut self, state: EngineStateDto, cx: &mut Context<Self>) {
        self.engine_running = matches!(state, EngineStateDto::Running { .. });
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_cert_for_tests(
        &mut self,
        status: Option<CertStatusDto>,
        info: Option<CertificateInfo>,
        cx: &mut Context<Self>,
    ) {
        self.cert_status = status;
        self.cert_info = info;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_update_for_tests(&mut self, settings: UpdateSettings, cx: &mut Context<Self>) {
        self.update_settings = settings.clone();
        self.last_synced_update = settings;
        self.sync_controls = true;
        self.sync_update_inputs = true;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_diagnostics_for_tests(
        &mut self,
        diagnostics: Option<TrustDiagnostics>,
        cx: &mut Context<Self>,
    ) {
        self.diagnostics = diagnostics;
        cx.notify();
    }

    pub fn settings_loaded(&self) -> bool {
        self.settings_loaded
    }

    pub fn loaded_settings(&self) -> &ProxySettings {
        &self.settings
    }

    pub fn loaded_update_settings(&self) -> &UpdateSettings {
        &self.update_settings
    }

    pub fn engine_running(&self) -> bool {
        self.engine_running
    }

    pub fn theme_pref(&self) -> ThemePref {
        self.theme_pref
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn dns_count(&self) -> usize {
        self.dns_rows.len()
    }

    /// 当前 DNS 行文本（测试断言用）
    pub fn dns_values(&self, cx: &App) -> Vec<String> {
        self.dns_rows
            .iter()
            .map(|r| r.input.read(cx).value().to_string())
            .collect()
    }

    /// 端口输入框当前文本（测试断言用：验证异步加载回填）
    #[doc(hidden)]
    pub fn port_inputs_for_tests(&self, cx: &App) -> (String, String) {
        (
            self.sys_port.read(cx).value().to_string(),
            self.socks5_port.read(cx).value().to_string(),
        )
    }

    /// 更新设置输入框当前文本（测试断言用：验证异步加载回填）
    #[doc(hidden)]
    pub fn update_inputs_for_tests(&self, cx: &App) -> (String, String) {
        (
            self.update_interval.read(cx).value().to_string(),
            self.update_endpoint.read(cx).value().to_string(),
        )
    }

    /* ---------- 渲染：卡片 ---------- */

    fn render_theme_segmented(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.theme_pref;
        h_flex()
            .w_full()
            .gap_1()
            .p_1()
            .rounded(px(12.))
            .bg(cx.theme().muted)
            .children(ThemePref::ALL.into_iter().map(|pref| {
                let label = crate::i18n::t(pref.label_key());
                let icon = match pref {
                    ThemePref::Light => IconName::Sun,
                    ThemePref::Dark => IconName::Moon,
                    ThemePref::Auto => IconName::Monitor,
                };
                Button::new(format!("settings-theme-{}", pref.as_str()))
                    .flex_1()
                    .icon(icon)
                    .label(label.clone())
                    .accessibility_label(label)
                    .when(selected == pref, |b| b.primary())
                    .when(selected != pref, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_theme_pref(pref, Some(window), cx);
                    }))
            }))
    }

    fn render_general_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_label = crate::i18n::t("settings.appearance");
        let language_label = crate::i18n::t("settings.language");
        card(cx)
            .child(icon_card_title(
                IconName::Palette,
                crate::i18n::t("settings.generalTitle"),
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .flex_wrap()
                    .child(col(
                        COL2,
                        form_field(
                            theme_label,
                            self.render_theme_segmented(cx),
                            Some(crate::i18n::t("settings.themeHint")),
                            cx,
                        ),
                    ))
                    .child(col(
                        COL2,
                        form_field(
                            language_label.clone(),
                            div().w_full().child(
                                Select::new(&self.language_select)
                                    .accessibility_label(language_label),
                            ),
                            Some(crate::i18n::t("settings.languageHint")),
                            cx,
                        ),
                    )),
            )
    }

    fn render_proxy_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.engine_running;
        let warning = cx.theme().warning;

        let mode_label = crate::i18n::t("settings.proxyMode");
        let mode_field = form_field(
            mode_label.clone(),
            Select::new(&self.proxy_mode_select)
                .disabled(running)
                .placeholder(crate::i18n::t("settings.proxyModePlaceholder"))
                .accessibility_label(mode_label),
            None,
            cx,
        );
        let port_label = crate::i18n::t("settings.forwardPort");
        let port_field = form_field(
            port_label.clone(),
            Input::new(&self.sys_port)
                .disabled(running)
                .aria_label(port_label),
            None,
            cx,
        );

        let http_redirect_label = crate::i18n::t("settings.httpRedirect");
        let http_redirect_switch = Switch::new("settings-http-redirect")
            .checked(self.settings.enable_http_proxy_to_https)
            .disabled(running)
            .accessibility_label(http_redirect_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                if this.engine_running {
                    return;
                }
                this.settings.enable_http_proxy_to_https = *checked;
                cx.notify();
            }));

        let socks5_label = crate::i18n::t("settings.socks5Enable");
        let socks5_switch = Switch::new("settings-socks5-enable")
            .checked(self.settings.socks5_proxy_enable)
            .disabled(running)
            .accessibility_label(socks5_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                if this.engine_running {
                    return;
                }
                this.settings.socks5_proxy_enable = *checked;
                cx.notify();
            }));

        let socks5_port_label = crate::i18n::t("settings.socks5Port");
        let socks5_port_field = form_field(
            socks5_port_label.clone(),
            Input::new(&self.socks5_port)
                .disabled(running)
                .aria_label(socks5_port_label),
            None,
            cx,
        );

        let terminal_label = crate::i18n::t("settings.terminalProxy");
        let terminal_switch = Switch::new("settings-terminal-proxy")
            .checked(self.settings.terminal_proxy_enable)
            .disabled(running)
            .accessibility_label(terminal_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                if this.engine_running {
                    return;
                }
                this.settings.terminal_proxy_enable = *checked;
                cx.notify();
            }));

        card(cx)
            .child(icon_card_title(
                IconName::Globe,
                crate::i18n::t("settings.proxyTitle"),
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .flex_wrap()
                    .child(col(COL2, mode_field))
                    .child(col(COL2, port_field)),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(280.))
                            .child(switch_tile(http_redirect_label, http_redirect_switch, None, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(280.))
                            .child(switch_tile(socks5_label, socks5_switch, None, cx)),
                    ),
            )
            .when(self.settings.socks5_proxy_enable, |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .flex_wrap()
                        .child(col(COL2, socks5_port_field))
                        .child(div().flex_1().min_w(px(280.))),
                )
            })
            .child(switch_tile(
                terminal_label,
                terminal_switch,
                Some(crate::i18n::t("settings.terminalProxyHint")),
                cx,
            ))
            .when(running, |el| {
                el.child(
                    div()
                        .text_xs()
                        .line_height(relative(1.6))
                        .text_color(warning)
                        .child(crate::i18n::t("settings.runningLockedHint")),
                )
            })
    }

    fn render_two_level_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enable_label = crate::i18n::t("settings.twoLevelEnable");
        let enable_switch = Switch::new("settings-two-level-enable")
            .checked(self.settings.two_level_agent.enable)
            .accessibility_label(enable_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.settings.two_level_agent.enable = *checked;
                cx.notify();
            }));
        let mut card_el = card(cx)
            .child(icon_card_title(
                IconName::Network,
                crate::i18n::t("settings.twoLevelTitle"),
                cx,
            ))
            .child(switch_tile(enable_label, enable_switch, None, cx));

        if self.settings.two_level_agent.enable {
            let protocol_label = crate::i18n::t("settings.protocol");
            let address_label = crate::i18n::t("settings.serverAddr");
            let port_label = crate::i18n::t("settings.port");
            let username_label = crate::i18n::t("settings.username");
            let password_label = crate::i18n::t("settings.password");

            card_el = card_el
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .flex_wrap()
                        .child(col(
                            COL2,
                            form_field(
                                protocol_label.clone(),
                                Select::new(&self.two_level_type_select)
                                    .cleanable(true)
                                    .placeholder(crate::i18n::t("settings.protocolPlaceholder"))
                                    .accessibility_label(protocol_label),
                                None,
                                cx,
                            ),
                        ))
                        .child(col(
                            COL2,
                            form_field(
                                address_label.clone(),
                                Input::new(&self.two_level_ip).aria_label(address_label),
                                None,
                                cx,
                            ),
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .flex_wrap()
                        .child(col(
                            COL2,
                            form_field(
                                port_label.clone(),
                                Input::new(&self.two_level_port).aria_label(port_label),
                                None,
                                cx,
                            ),
                        ))
                        .child(col(
                            COL2,
                            form_field(
                                username_label.clone(),
                                Input::new(&self.two_level_username).aria_label(username_label),
                                None,
                                cx,
                            ),
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .flex_wrap()
                        .child(col(
                            COL2,
                            form_field(
                                password_label.clone(),
                                Input::new(&self.two_level_password)
                                    .mask_toggle()
                                    .aria_label(password_label),
                                None,
                                cx,
                            ),
                        ))
                        .child(div().flex_1().min_w(px(280.))),
                );
        }
        card_el
    }

    fn render_dns_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let label = crate::i18n::t("settings.dnsServers");
        let test_label = crate::i18n::t("settings.dohTest");
        let move_up = crate::i18n::t("settings.dnsMoveUp");
        let move_down = crate::i18n::t("settings.dnsMoveDown");
        let remove_label = crate::i18n::t("settings.dnsRemove");
        let count = self.dns_rows.len();

        let mut rows = v_flex().w_full().gap_2();
        for (i, row) in self.dns_rows.iter().enumerate() {
            let value = row.input.read(cx).value().to_string();
            let is_doh = is_doh_server(&value);
            let probing = self.probing_dns == Some(row.id);
            let test_disabled = self.probing_dns.is_some() && !probing;
            let last = i + 1 == count;
            let row_id = row.id;
            let mut row_el = h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(18.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{}", i + 1)),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&row.input)
                            .small()
                            .cleanable(true)
                            .aria_label(format!("{label} {}", i + 1)),
                    ),
                );
            if is_doh {
                row_el = row_el.child(
                    Button::new(format!("dns-test-{row_id}"))
                        .small()
                        .loading(probing)
                        .disabled(test_disabled)
                        .label(test_label.clone())
                        .accessibility_label(test_label.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.probe_doh(row_id, cx);
                        })),
                );
            }
            row_el = row_el
                .child(
                    Button::new(format!("dns-up-{row_id}"))
                        .ghost()
                        .small()
                        .icon(IconName::ArrowUp)
                        .tooltip(move_up.clone())
                        .disabled(i == 0)
                        .accessibility_label(move_up.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.move_dns_server(i, -1, window, cx);
                        })),
                )
                .child(
                    Button::new(format!("dns-down-{row_id}"))
                        .ghost()
                        .small()
                        .icon(IconName::ArrowDown)
                        .tooltip(move_down.clone())
                        .disabled(last)
                        .accessibility_label(move_down.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.move_dns_server(i, 1, window, cx);
                        })),
                )
                .child(
                    Button::new(format!("dns-remove-{row_id}"))
                        .ghost()
                        .small()
                        .icon(IconName::X)
                        .text_color(cx.theme().danger)
                        .tooltip(remove_label.clone())
                        .accessibility_label(remove_label.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_dns_server(i, window, cx);
                        })),
                );
            rows = rows.child(row_el);
        }

        let list_control = v_flex()
            .w_full()
            .gap_2()
            .child(rows)
            .when(count == 0, |el| {
                el.child(
                    h_flex().w_full().py_4().justify_center().child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(crate::i18n::t("settings.dnsEmpty")),
                    ),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("dns-add")
                            .small()
                            .label(crate::i18n::t("settings.dnsAdd"))
                            .accessibility_label(crate::i18n::t("settings.dnsAdd"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_dns_server(window, cx);
                            })),
                    )
                    .child(
                        Button::new("dns-preset")
                            .small()
                            .label(crate::i18n::t("settings.dnsPreset"))
                            .accessibility_label(crate::i18n::t("settings.dnsPreset"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.fill_default_dns(window, cx);
                            })),
                    ),
            );

        let before_label = crate::i18n::t("settings.beforeDnsCheck");
        let before_check = Checkbox::new("settings-before-dns-check")
            .checked(self.settings.dns.before_dns_check)
            .label(before_label.clone())
            .accessibility_label(before_label)
            .on_click(cx.listener(|this, checked, _, cx| {
                this.settings.dns.before_dns_check = *checked;
                cx.notify();
            }));

        card(cx)
            .child(icon_card_title(
                IconName::Globe,
                crate::i18n::t("settings.dnsTitle"),
                cx,
            ))
            .child(form_field(
                label,
                list_control,
                Some(crate::i18n::t("settings.dnsServersHint")),
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .flex_wrap()
                    .child(col(COL2, div().w_full().child(before_check))),
            )
    }

    fn render_cert_card(&self, cx: &mut Context<Self>) -> Div {
        let status = self
            .cert_status
            .as_ref()
            .expect("render_cert_card 仅在 cert_status 存在时调用");
        let success = cx.theme().success;
        let danger = cx.theme().danger;

        let trust_color = if status.installed { success } else { cx.theme().warning };
        let days_color = if status.expired { danger } else { success };
        let status_row = h_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(crate::theme::soft_surface(cx))
                    .child(hint(crate::i18n::t("settings.trustStatus"), cx))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(trust_color),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(trust_color)
                                    .child(if status.installed {
                                        crate::i18n::t("settings.trusted")
                                    } else {
                                        crate::i18n::t("settings.untrusted")
                                    }),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(crate::theme::soft_surface(cx))
                    .child(hint(crate::i18n::t("settings.daysRemaining"), cx))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(days_color)
                            .child(format!(
                                "{} {}",
                                status.days_remaining,
                                crate::i18n::t("common.daysUnit")
                            )),
                    ),
            );

        let mut card_el = card(cx)
            .child(icon_card_title(
                IconName::ShieldCheck,
                crate::i18n::t("settings.certTitle"),
                cx,
            ))
            .child(status_row);

        if let Some(info) = &self.cert_info {
            card_el = card_el.child(
                kv_list()
                    .child(kv_row(
                        crate::i18n::t("settings.subject"),
                        div().child(info.subject.clone()),
                        cx,
                    ))
                    .child(kv_row(
                        crate::i18n::t("settings.serial"),
                        mono(info.serial.clone(), cx).text_xs(),
                        cx,
                    ))
                    .child(kv_row(
                        crate::i18n::t("settings.notBefore"),
                        div().child(format_datetime(&info.not_before)),
                        cx,
                    ))
                    .child(kv_row(
                        crate::i18n::t("settings.notAfter"),
                        div().child(format_datetime(&info.not_after)),
                        cx,
                    ))
                    .child(kv_row(
                        "SHA-1",
                        mono(group_fingerprint(&info.sha1), cx).text_xs(),
                        cx,
                    ))
                    .child(kv_row(
                        "SHA-256",
                        mono(group_fingerprint(&info.sha256), cx).text_xs(),
                        cx,
                    )),
            );
        }

        if let Some(err) = &self.cert_error {
            card_el = card_el.child(Alert::error("settings-cert-error", err.clone()));
        }

        if cfg!(target_os = "macos") {
            card_el = card_el.child(hint(crate::i18n::t("settings.elevateMacHint"), cx));
        }

        let install_label = crate::i18n::t("settings.install");
        let uninstall_label = crate::i18n::t("settings.uninstall");
        let export_label = crate::i18n::t("settings.exportCert");
        let diagnose_label = crate::i18n::t("settings.certDiagnose");
        let regenerate_label = crate::i18n::t("settings.regenerate");

        card_el = card_el.child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .when(!status.installed, |el| {
                    el.child(
                        Button::new("cert-install")
                            .primary()
                            .loading(self.cert_busy)
                            .label(install_label.clone())
                            .accessibility_label(install_label)
                            .on_click(cx.listener(|this, _, _, cx| this.install_cert(cx))),
                    )
                })
                .when(status.installed, |el| {
                    el.child(
                        Button::new("cert-uninstall")
                            .danger()
                            .loading(self.cert_busy)
                            .label(uninstall_label.clone())
                            .accessibility_label(uninstall_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_uninstall(window, cx);
                            })),
                    )
                })
                .child(
                    Button::new("cert-export")
                        .label(export_label.clone())
                        .accessibility_label(export_label)
                        .on_click(cx.listener(|this, _, _, cx| this.export_cert(cx))),
                )
                .child(
                    Button::new("cert-diagnose")
                        .loading(self.diagnosing)
                        .label(diagnose_label.clone())
                        .accessibility_label(diagnose_label)
                        .on_click(cx.listener(|this, _, _, cx| this.diagnose_cert(cx))),
                )
                .child(
                    Button::new("cert-regenerate")
                        .danger()
                        .loading(self.cert_busy)
                        .label(regenerate_label.clone())
                        .accessibility_label(regenerate_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_regenerate(window, cx);
                        })),
                ),
        );

        if let Some(diag) = &self.diagnostics {
            let advice = diag
                .advice
                .iter()
                .map(|line| format!("• {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let title = crate::i18n::t("settings.certDiagnoseTitle");
            let alert = if diag.installed {
                Alert::success("settings-cert-diagnostics", advice)
            } else {
                Alert::warning("settings-cert-diagnostics", advice)
            };
            card_el = card_el.child(
                alert.title(title).on_close(cx.listener(|this, _, _, cx| {
                    this.diagnostics = None;
                    cx.notify();
                })),
            );
        }

        card_el.child(hint(crate::i18n::t("settings.certHint"), cx))
    }

    fn render_update_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let auto_label = crate::i18n::t("update.autoCheck");
        let interval_label = crate::i18n::t("update.interval");
        let endpoint_label = crate::i18n::t("update.endpoint");
        let save_label = crate::i18n::t("update.saveSettings");
        let check_label = crate::i18n::t("update.checkNow");
        let manual_label = crate::i18n::t("update.manualDownload");
        let detail_label = crate::i18n::t("update.viewDetail");
        let (checking, has_update, store_error) = {
            let store = self.update_store.read(cx);
            let error = if store.status() == UpdateStatus::Error {
                store.error().map(str::to_owned)
            } else {
                None
            };
            (store.is_checking(), store.has_update(), error)
        };

        let auto_switch = Switch::new("update-auto-check")
            .checked(self.update_settings.auto_check)
            .accessibility_label(auto_label.clone())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.update_settings.auto_check = *checked;
                cx.notify();
            }));

        let mut card_el = card(cx)
            .child(icon_card_title(
                IconName::CloudDownload,
                crate::i18n::t("update.settingsTitle"),
                cx,
            ))
            .child(switch_tile(
                auto_label,
                auto_switch,
                Some(crate::i18n::t("update.autoCheckHint")),
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_4()
                    .flex_wrap()
                    .child(col(
                        COL3,
                        form_field(
                            interval_label.clone(),
                            Input::new(&self.update_interval).aria_label(interval_label),
                            Some(crate::i18n::t("update.intervalHint")),
                            cx,
                        ),
                    ))
                    .child(div().flex_1()),
            )
            .child(form_field(
                endpoint_label.clone(),
                Input::new(&self.update_endpoint)
                    .cleanable(true)
                    .aria_label(endpoint_label),
                Some(crate::i18n::t("update.endpointHint")),
                cx,
            ));

        if let Some(skipped) = self.update_settings.skipped_version.clone() {
            let clear_label = crate::i18n::t("update.clearSkip");
            card_el = card_el.child(form_field(
                crate::i18n::t("update.skippedVersion"),
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Tag::secondary().child(skipped))
                    .child(
                        Button::new("update-clear-skip")
                            .small()
                            .label(clear_label.clone())
                            .accessibility_label(clear_label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_skipped_version(cx);
                            })),
                    ),
                None,
                cx,
            ));
        }

        card_el = card_el.child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    Button::new("update-save")
                        .primary()
                        .loading(self.update_saving)
                        .label(save_label.clone())
                        .accessibility_label(save_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_update_settings(true, cx);
                        })),
                )
                .child(
                    Button::new("update-check-now")
                        .loading(checking)
                        .label(check_label.clone())
                        .accessibility_label(check_label)
                        .on_click(cx.listener(|this, _, _, cx| this.check_update_now(cx))),
                )
                .when(has_update, |el| {
                    el.child(
                        Button::new("update-view-detail")
                            .link()
                            .label(detail_label.clone())
                            .accessibility_label(detail_label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_store
                                    .update(cx, |store, cx| store.open_modal(cx));
                            })),
                    )
                })
                .child(
                    Button::new("update-manual-download")
                        .link()
                        .label(manual_label.clone())
                        .accessibility_label(manual_label)
                        .on_click(cx.listener(|_this, _, window, cx| {
                            if let Err(e) = crate::platform::open_external(RELEASE_PAGE_URL) {
                                crate::widgets::toast::error(window, cx, e);
                            }
                        })),
                ),
        );

        if let Some(err) = store_error {
            card_el = card_el.child(
                Alert::error("update-settings-error", err)
                    .title(crate::i18n::t("update.failed")),
            );
        } else {
            let version = self.app_version.as_deref().unwrap_or("—");
            card_el = card_el.child(
                div()
                    .text_xs()
                    .line_height(relative(1.7))
                    .text_color(muted)
                    .child(
                        rust_i18n::t!("update.currentVersion", version = version).to_string(),
                    ),
            );
        }
        card_el
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 异步加载完成后回填输入框/下拉框（需要窗口上下文，不能在 async update 里直接做）
        if self.sync_controls {
            self.sync_controls = false;
            cx.defer_in(window, |this, window, cx| {
                this.apply_controls(window, cx);
            });
        }
        if self.sync_update_inputs {
            self.sync_update_inputs = false;
            cx.defer_in(window, |this, window, cx| {
                this.apply_update_inputs(window, cx);
            });
        }
        // 外部（顶栏 / 其它入口）切换语言但未走 sync 时兜底刷新
        if self.locale != crate::i18n::current() {
            self.locale = crate::i18n::current();
            cx.defer_in(window, |this, window, cx| {
                this.refresh_locale_dependent(window, cx);
            });
        }
        // 异步操作产生的轻提示：渲染后统一弹出（可多条）
        let toasts = std::mem::take(&mut self.pending_toasts);
        for (kind, message) in toasts {
            cx.defer_in(window, move |_this, window, cx| {
                show_toast(kind, message, window, cx);
            });
        }

        v_flex()
            .id("page-settings")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .child(self.render_general_card(cx))
            .child(self.render_proxy_card(cx))
            .child(self.render_two_level_card(cx))
            .child(self.render_dns_card(cx))
            .when(self.cert_status.is_some(), |el| {
                el.child(self.render_cert_card(cx))
            })
            .child(self.render_update_card(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use watt_config::TwoLevelAgentSettings;

    fn dns(resolver: Vec<&str>, use_doh: bool, custom_doh: Option<&str>, master: Option<&str>) -> DnsSettings {
        DnsSettings {
            before_dns_check: false,
            resolver_servers: resolver.into_iter().map(str::to_string).collect(),
            resolver_servers_migrated: false,
            master_dns: master.map(str::to_string),
            use_doh,
            custom_doh_address: custom_doh.map(str::to_string),
        }
    }

    #[test]
    fn effective_dns_prefers_resolver_servers() {
        let d = dns(vec!["1.1.1.1"], true, Some("https://x/dns-query"), Some("8.8.8.8"));
        assert_eq!(effective_dns_servers(&d), vec!["1.1.1.1"]);
    }

    #[test]
    fn effective_dns_synthesizes_from_legacy_fields() {
        let d = dns(vec![], true, None, Some("8.8.8.8"));
        assert_eq!(effective_dns_servers(&d), vec![DEFAULT_DOH, "8.8.8.8"]);

        let d = dns(vec![], true, Some("https://dns.google/dns-query"), Some(""));
        assert_eq!(effective_dns_servers(&d), vec!["https://dns.google/dns-query"]);

        let d = dns(vec![], false, Some("https://ignored/dns-query"), None);
        assert!(effective_dns_servers(&d).is_empty());
    }

    #[test]
    fn doh_and_optional_helpers() {
        assert!(is_doh_server("https://doh.pub/dns-query"));
        assert!(is_doh_server("  HTTPS://DOH.PUB/dns-query "));
        assert!(!is_doh_server("223.5.5.5"));
        assert!(!is_doh_server("http://doh.pub/dns-query"));
        assert_eq!(nullable_from_input(""), None);
        assert_eq!(nullable_from_input("127.0.0.1"), Some("127.0.0.1".into()));
    }

    #[test]
    fn port_and_interval_parsing_clamps() {
        assert_eq!(parse_port(""), 0);
        assert_eq!(parse_port("abc"), 0);
        assert_eq!(parse_port("8868"), 8868);
        assert_eq!(parse_port("99999"), 65535);
        assert_eq!(parse_interval(""), 24);
        assert_eq!(parse_interval("0"), 0);
        assert_eq!(parse_interval("720"), 720);
        assert_eq!(parse_interval("999"), 720);
    }

    #[test]
    fn fingerprint_groups_pairs() {
        assert_eq!(group_fingerprint("AABBCC"), "AA BB CC");
        assert_eq!(group_fingerprint("ABCDE"), "AB CD E");
        assert_eq!(group_fingerprint(""), "");
    }

    #[test]
    fn cancel_error_detection() {
        assert!(is_cancel_error("用户已取消操作"));
        assert!(is_cancel_error("User cancelled the operation"));
        assert!(is_cancel_error("osascript failed: -128"));
        assert!(!is_cancel_error("证书文件缺失"));
    }

    #[test]
    fn mode_and_proxy_type_mapping() {
        assert_eq!(mode_index(ProxyMode::Hosts), 0);
        assert_eq!(mode_index(ProxyMode::System), 1);
        assert_eq!(mode_index(ProxyMode::Pac), 2);
        assert_eq!(mode_index(ProxyMode::ProxyOnly), 3);
        assert_eq!(MODES, [ProxyMode::Hosts, ProxyMode::System, ProxyMode::Pac, ProxyMode::ProxyOnly]);
        assert_eq!(proxy_type_index(None), None);
        assert_eq!(proxy_type_index(Some("HTTP")), Some(0));
        assert_eq!(proxy_type_index(Some("socks4")), Some(1));
        assert_eq!(proxy_type_index(Some("SOCKS5")), Some(2));
        assert_eq!(proxy_type_index(Some("ftp")), None);
    }

    #[test]
    fn preset_dns_matches_expected_order() {
        assert_eq!(PRESET_DNS_SERVERS.len(), 6);
        assert_eq!(PRESET_DNS_SERVERS[0], DEFAULT_DOH);
        assert_eq!(PRESET_DNS_SERVERS[3], "223.5.5.5");
    }

    #[test]
    fn save_pem_writes_file_and_returns_path() {
        let dir = std::env::temp_dir().join(format!(
            "watt-settings-test-{}-{}",
            std::process::id(),
            now_unix_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pem = "-----BEGIN CERTIFICATE-----\nFAKE\n-----END CERTIFICATE-----\n";
        let saved = save_pem_to_dir(&dir, pem).unwrap();
        assert!(saved.ends_with("watt-toolkit-ca.pem"));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), pem);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn now_unix_nanos() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    #[test]
    fn form_values_roundtrip_through_settings_default() {
        // 默认值：未加载时控件初始值应来自 ProxySettings::default（26501 / 8868）
        let default = ProxySettings::default();
        assert_eq!(default.system_proxy_port, 26501);
        assert_eq!(default.socks5_proxy_port, 8868);
        let two = TwoLevelAgentSettings {
            enable: true,
            proxy_type: Some("SOCKS5".into()),
            ip: Some("127.0.0.1".into()),
            port: 1080,
            username: None,
            password: None,
        };
        let mut s = default;
        s.two_level_agent = two;
        let mut saved = serde_json::to_value(&s).unwrap();
        saved["system_proxy_port"] = serde_json::json!(parse_port("12345"));
        assert_eq!(saved["system_proxy_port"], 12345);
    }
}
