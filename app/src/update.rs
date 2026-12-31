//! 更新状态机（对齐 Vue `stores/update.ts`，作为 GPUI 全局单例由 `Shell` 持有）。
//!
//! 状态流转：`idle → checking →（upToDate | available | error）`；
//! `available → downloading → installing`（Windows 静默安装后进程退出，macOS 替换 `.app` 后重启）。
//! 网络动作全部在 `watt-service::update`（多源回退 / minisign 验签 / 停引擎后安装），
//! 这里只维护 UI 状态、进度事件订阅与自动检查策略。
//!
//! 与 Vue 版的差异：Vue 的 `localStorage['update.lastCheckAt']` 在 GPUI 统一落到
//! `Settings/UiState.json` 的 `updateLastCheckMs`（自动检查间隔判断用）。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{Context, Subscription, Task};
use watt_config::settings::UpdateSettings;
use watt_service::update::{UpdateAction, UpdateInfoDto};
use watt_service::UpdateProgress;

/// 未签名 / 未公证的 macOS 应用自动更新后需清除 quarantine 属性（与 Vue 一致）
pub const FALLBACK_GATEKEEPER_SCRIPT: &str = r#"sudo xattr -cr "/Applications/Watt Toolkit.app""#;

/// 更新状态机状态
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Error,
}

/// 下载进度（速度 / 剩余时间按 500ms 采样估算，与 Vue store 一致）
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    /// 字节/秒
    pub speed: f64,
    pub eta_seconds: Option<u64>,
}

/// 需要外壳弹出的轻提示（异步检查结果：仅手动触发时）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateToastKind {
    Info,
    Error,
}

pub struct UpdateStore {
    status: UpdateStatus,
    info: Option<UpdateInfoDto>,
    error: Option<String>,
    settings: UpdateSettings,
    settings_loaded: bool,
    settings_loading: bool,
    auto_check_pending: bool,
    saving_settings: bool,
    progress: DownloadProgress,
    modal_open: bool,
    dismissed: bool,
    gatekeeper_script: String,
    gatekeeper_loading: bool,
    copied_script: bool,
    pending_toast: Option<(UpdateToastKind, String)>,
    check_seq: u64,
    check_inflight: bool,
    last_sample_at_ms: u64,
    last_sample_bytes: u64,
    /// 自动检查定时任务（仅保留句柄，防止 drop 取消；生命周期同 store）
    _auto_check_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl UpdateStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            status: UpdateStatus::Idle,
            info: None,
            error: None,
            settings: UpdateSettings::default(),
            settings_loaded: false,
            settings_loading: false,
            auto_check_pending: false,
            saving_settings: false,
            progress: DownloadProgress::default(),
            modal_open: false,
            dismissed: false,
            gatekeeper_script: String::new(),
            gatekeeper_loading: false,
            copied_script: false,
            pending_toast: None,
            check_seq: 0,
            check_inflight: false,
            last_sample_at_ms: 0,
            last_sample_bytes: 0,
            _auto_check_task: None,
            _subscriptions: Vec::new(),
        };
        this.subscribe_progress(cx);
        this.load_settings(cx);
        // 与 Vue App.vue 一致：延迟 5 秒避开启动期（CA 加载 / 迁移 / 引擎状态查询），
        // 不阻塞首屏；是否真的发请求由设置里的开关与间隔决定。
        this._auto_check_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| this.maybe_auto_check(cx));
        }));
        #[cfg(debug_assertions)]
        this.apply_debug_demo(cx);
        this
    }

    /// 调试构建演示态：`WATT_GPUI_UPDATE_DEMO=available|modal|downloading|installing|error`
    /// 用于真机截图 / 人工验收（release 不编译；不触发自动检查网络请求）。
    #[cfg(debug_assertions)]
    fn apply_debug_demo(&mut self, cx: &mut Context<Self>) {
        let Ok(mode) = std::env::var("WATT_GPUI_UPDATE_DEMO") else {
            return;
        };
        // 演示态取消 5s 自动检查任务，避免真实网络请求覆盖注入状态
        self._auto_check_task = None;
        self.settings.auto_check = false;
        self.settings_loaded = true;
        let info = UpdateInfoDto {
            version: "0.7.0".to_string(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            date: Some("2026-12-29T07:11:59.000Z".to_string()),
            body: Some(
                "## Watt Toolkit v0.7.0\n\n- 新增 GPUI 原生界面，启动更快、内存占用更低\n- 自动更新支持 minisign 签名校验\n- 修复 IP 池探测与清理的偶发失败\n- 优化深色主题对比度与高 DPI 显示"
                    .to_string(),
            ),
            endpoint: None,
        };
        self.info = Some(info);
        self.status = UpdateStatus::Available;
        self.dismissed = false;
        match mode.as_str() {
            "modal" => self.modal_open = true,
            "downloading" => {
                self.status = UpdateStatus::Downloading;
                self.progress = DownloadProgress {
                    downloaded: 5 * 1024 * 1024,
                    total: Some(10 * 1024 * 1024),
                    speed: 1.25 * 1024.0 * 1024.0,
                    eta_seconds: Some(4),
                };
                self.modal_open = true;
            }
            "installing" => {
                self.status = UpdateStatus::Installing;
                self.progress = DownloadProgress {
                    downloaded: 10 * 1024 * 1024,
                    total: Some(10 * 1024 * 1024),
                    speed: 0.0,
                    eta_seconds: None,
                };
                self.modal_open = true;
            }
            "error" => {
                self.status = UpdateStatus::Error;
                self.error = Some(
                    "下载更新包失败: 连接超时（https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/download/v0.7.0/Watt.Toolkit_0.7.0_x64-setup.exe）"
                        .to_string(),
                );
                self.modal_open = true;
            }
            _ => {}
        }
        cx.notify();
    }

    /* ---------- 只读状态 ---------- */

    pub fn status(&self) -> UpdateStatus {
        self.status
    }

    pub fn info(&self) -> Option<&UpdateInfoDto> {
        self.info.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn settings(&self) -> &UpdateSettings {
        &self.settings
    }

    pub fn settings_loaded(&self) -> bool {
        self.settings_loaded
    }

    pub fn saving_settings(&self) -> bool {
        self.saving_settings
    }

    pub fn progress(&self) -> &DownloadProgress {
        &self.progress
    }

    pub fn is_checking(&self) -> bool {
        self.status == UpdateStatus::Checking
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Downloading | UpdateStatus::Installing
        )
    }

    pub fn has_update(&self) -> bool {
        self.status == UpdateStatus::Available && self.info.is_some()
    }

    /// 是否需要提示入口（顶栏红点 / 首页横幅）：已发现更新、未点稍后、且不在跳过版本中
    pub fn should_notify(&self) -> bool {
        self.has_update()
            && !self.dismissed
            && self.info.as_ref().is_some_and(|info| {
                Some(info.version.as_str()) != self.settings.skipped_version.as_deref()
            })
    }

    pub fn modal_open(&self) -> bool {
        self.modal_open
    }

    pub fn copied_script(&self) -> bool {
        self.copied_script
    }

    /// 平台未签名提示（仅 macOS 展示 Gatekeeper 绕过说明）
    pub fn needs_gatekeeper_bypass(&self) -> bool {
        cfg!(target_os = "macos")
    }

    /// 展示 / 复制用的 Gatekeeper 脚本；服务端未取到结果时用默认安装路径兜底
    pub fn gatekeeper_script_text(&self) -> String {
        if self.gatekeeper_script.is_empty() {
            FALLBACK_GATEKEEPER_SCRIPT.to_string()
        } else {
            self.gatekeeper_script.clone()
        }
    }

    /* ---------- 设置加载与保存 ---------- */

    pub fn load_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_loading {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            return;
        };
        self.settings_loading = true;
        cx.spawn(async move |this, cx| {
            let res =
                crate::views::service_call(async move { services.update_get_settings() }).await;
            let _ = this.update(cx, |this, cx| {
                this.settings_loading = false;
                if let Some(Ok(settings)) = res {
                    this.settings = settings;
                    this.settings_loaded = true;
                }
                let auto = std::mem::take(&mut this.auto_check_pending);
                if auto && this.settings_loaded {
                    this.maybe_auto_check_loaded(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 设置页保存成功 / 跳过版本 / 清除跳过后同步模型
    pub fn adopt_settings(&mut self, settings: UpdateSettings, cx: &mut Context<Self>) {
        self.settings = settings;
        self.settings_loaded = true;
        cx.notify();
    }

    fn persist_settings(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        let settings = self.settings.clone();
        self.saving_settings = true;
        cx.spawn(async move |this, cx| {
            let res =
                crate::views::service_call(async move { services.update_save_settings(settings) })
                    .await;
            let _ = this.update(cx, |this, cx| {
                this.saving_settings = false;
                if let Some(Err(e)) = res {
                    tracing::warn!("保存更新设置失败: {e}");
                }
                cx.notify();
            });
        })
        .detach();
    }

    /* ---------- 进度事件 ---------- */

    fn subscribe_progress(&mut self, cx: &mut Context<Self>) {
        let Some(services) = crate::services::try_services() else {
            return;
        };
        let mut rx = services.events.subscribe_update_progress();
        cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let progress = rx.borrow_and_update().clone();
                let Some(progress) = progress else { continue };
                let updated = this.update(cx, |this, cx| this.apply_progress(progress, cx));
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn apply_progress(&mut self, p: UpdateProgress, cx: &mut Context<Self>) {
        if p.stage == "installing" {
            self.status = UpdateStatus::Installing;
            cx.notify();
            return;
        }
        if self.status != UpdateStatus::Downloading && self.status != UpdateStatus::Installing {
            self.status = UpdateStatus::Downloading;
        }
        self.progress.downloaded = p.downloaded;
        self.progress.total = p.total;
        let now = now_ms();
        if self.last_sample_at_ms > 0 && now.saturating_sub(self.last_sample_at_ms) >= 500 {
            let dt = (now - self.last_sample_at_ms) as f64 / 1000.0;
            let delta = p.downloaded.saturating_sub(self.last_sample_bytes) as f64;
            self.progress.speed = if dt > 0.0 { (delta / dt).max(0.0) } else { 0.0 };
            self.progress.eta_seconds = match (p.total, self.progress.speed) {
                (Some(total), speed) if speed > 1.0 => {
                    let remain = total.saturating_sub(p.downloaded) as f64;
                    Some((remain / speed).round() as u64)
                }
                _ => None,
            };
            self.last_sample_at_ms = now;
            self.last_sample_bytes = p.downloaded;
        } else if self.last_sample_at_ms == 0 {
            self.last_sample_at_ms = now;
            self.last_sample_bytes = p.downloaded;
        }
        cx.notify();
    }

    /* ---------- 检查更新 ---------- */

    /// 延迟 5 秒后调用：按设置与间隔决定要不要真的发请求（失败静默）
    pub fn maybe_auto_check(&mut self, cx: &mut Context<Self>) {
        if !self.settings_loaded {
            self.auto_check_pending = true;
            self.load_settings(cx);
            return;
        }
        self.maybe_auto_check_loaded(cx);
    }

    fn maybe_auto_check_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.settings.auto_check {
            return;
        }
        let interval_ms = self.settings.check_interval_hours.saturating_mul(3_600_000);
        // 0 小时 = 每次启动都检查
        let last = crate::ui_state::current().update_last_check_ms;
        if interval_ms > 0 && now_ms().saturating_sub(last) < interval_ms {
            return;
        }
        self.start_check(false, false, false, cx);
    }

    /// 手动检查（不自动打开弹窗；关于页用内联提示，不弹 toast）
    pub fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        self.start_check(manual, false, false, cx);
    }

    /// 手动检查并把结果呈现在弹窗/提示中（顶栏入口 / 设置页「检查更新」）。
    /// 已有可用更新时直接重新打开弹窗；下载中则重新打开弹窗显示进度。
    pub fn check_and_open(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            self.open_modal(cx);
            return;
        }
        if self.info.is_some() && self.status == UpdateStatus::Available {
            self.open_modal(cx);
            return;
        }
        self.start_check(true, true, true, cx);
    }

    fn start_check(
        &mut self,
        manual: bool,
        open_on_available: bool,
        toast_result: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        // 自动检查在途去重；手动检查不复用（并发时按世代号只保留最新结果）
        if !manual && (self.check_inflight || self.status == UpdateStatus::Checking) {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            let msg = "更新服务未初始化".to_string();
            self.error = Some(msg.clone());
            self.status = UpdateStatus::Error;
            if toast_result {
                self.push_toast(UpdateToastKind::Error, msg);
            }
            cx.notify();
            return;
        };

        self.check_seq = self.check_seq.wrapping_add(1);
        let seq = self.check_seq;
        self.check_inflight = true;
        self.status = UpdateStatus::Checking;
        self.error = None;
        cx.notify();

        let endpoint = self.settings.endpoint.clone();
        let skipped = self.settings.skipped_version.clone();
        cx.spawn(async move |this, cx| {
            let res = crate::views::service_call({
                let s = services.clone();
                async move { s.update_check(endpoint.as_deref()).await }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                // 仅最新一次请求可写状态，避免过期结果覆盖手动结果
                if this.check_seq != seq {
                    return;
                }
                this.check_inflight = false;
                match res {
                    Some(Ok(None)) => {
                        this.info = None;
                        this.status = UpdateStatus::UpToDate;
                        this.write_last_check();
                        if toast_result {
                            this.push_toast(
                                UpdateToastKind::Info,
                                crate::i18n::t("update.upToDate"),
                            );
                        }
                    }
                    Some(Ok(Some(info))) => {
                        this.write_last_check();
                        if !manual && skipped.as_deref() == Some(info.version.as_str()) {
                            this.info = None;
                            this.status = UpdateStatus::Idle;
                        } else {
                            this.info = Some(info);
                            this.status = UpdateStatus::Available;
                            this.dismissed = false;
                            this.ensure_gatekeeper_script(cx);
                            if open_on_available {
                                this.modal_open = true;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        this.error = Some(e.clone());
                        this.status = UpdateStatus::Error;
                        if toast_result {
                            this.push_toast(UpdateToastKind::Error, e);
                        }
                    }
                    None => {
                        let msg = "更新服务未初始化".to_string();
                        this.error = Some(msg.clone());
                        this.status = UpdateStatus::Error;
                        if toast_result {
                            this.push_toast(UpdateToastKind::Error, msg);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn write_last_check(&self) {
        let now = now_ms();
        // 落盘（读-改-写 UiState.json + rename）放到阻塞线程池，避免在 UI 帧回调里同步写盘
        match crate::services::try_runtime() {
            Some(rt) => {
                rt.spawn_blocking(move || {
                    crate::ui_state::update(|s| s.update_last_check_ms = now);
                });
            }
            None => crate::ui_state::update(|s| s.update_last_check_ms = now),
        }
    }

    fn push_toast(&mut self, kind: UpdateToastKind, message: String) {
        self.pending_toast = Some((kind, message));
    }

    /// 外壳渲染后取出待弹轻提示（`take` 避免重复弹出）
    pub fn take_pending_toast(&mut self) -> Option<(UpdateToastKind, String)> {
        self.pending_toast.take()
    }

    /* ---------- 弹窗与操作 ---------- */

    pub fn open_modal(&mut self, cx: &mut Context<Self>) {
        self.modal_open = true;
        self.ensure_gatekeeper_script(cx);
        cx.notify();
    }

    /// 关闭弹窗（X / 点遮罩）：不设置「已忽略」，横幅/红点仍保留
    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        self.modal_open = false;
        cx.notify();
    }

    /// 「稍后」：关闭弹窗且本次会话不再横幅提示（下次启动重新检查）
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.modal_open = false;
        self.dismissed = true;
        cx.notify();
    }

    /// 跳过此版本：持久化 `skippedVersion` 并关闭弹窗
    pub fn skip_current(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.info.clone() else {
            return;
        };
        self.settings.skipped_version = Some(info.version);
        self.modal_open = false;
        self.dismissed = true;
        self.status = UpdateStatus::Idle;
        self.info = None;
        cx.notify();
        self.persist_settings(cx);
    }

    pub fn mark_script_copied(&mut self, cx: &mut Context<Self>) {
        self.copied_script = true;
        cx.notify();
    }

    fn ensure_gatekeeper_script(&mut self, cx: &mut Context<Self>) {
        if !self.needs_gatekeeper_bypass()
            || !self.gatekeeper_script.is_empty()
            || self.gatekeeper_loading
        {
            return;
        }
        let Some(_services) = crate::services::try_services() else {
            return;
        };
        self.gatekeeper_loading = true;
        cx.spawn(async move |this, cx| {
            let res = crate::views::service_call(async move {
                watt_service::update::update_gatekeeper_script()
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.gatekeeper_loading = false;
                if let Some(Ok(script)) = res {
                    if !script.is_empty() {
                        this.gatekeeper_script = script;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 下载并安装：下载期间引擎保持运行，服务层在验签通过后、安装前停引擎
    pub fn install(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.info.clone() else {
            return;
        };
        if self.is_busy() {
            return;
        }
        let Some(services) = crate::services::try_services() else {
            self.error = Some("更新服务未初始化".to_string());
            self.status = UpdateStatus::Error;
            cx.notify();
            return;
        };

        self.status = UpdateStatus::Downloading;
        self.error = None;
        self.progress = DownloadProgress::default();
        self.last_sample_at_ms = 0;
        self.last_sample_bytes = 0;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = crate::views::service_call(async move {
                services
                    .update_install(target.endpoint.as_deref(), Some(target.version.as_str()))
                    .await
            })
            .await;
            match res {
                // Windows：安装器已拉起，立即退出让安装器替换文件（引擎已在服务层停掉；
                // 升级后不自动拉起主程序，避免 user 级安装器触发 requireAdministrator 弹 UAC）
                Some(Ok(UpdateAction::ExitForInstaller)) => {
                    tracing::info!("更新安装器已启动，退出当前进程");
                    std::process::exit(0);
                }
                // macOS：bundle 已替换，拉起新进程并退出当前进程
                Some(Ok(UpdateAction::Relaunch)) => {
                    tracing::info!("应用包已替换，重启进程");
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe).spawn();
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.status = UpdateStatus::Installing;
                        cx.notify();
                        cx.quit();
                    });
                }
                Some(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(e);
                        this.status = UpdateStatus::Error;
                        cx.notify();
                    });
                }
                None => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some("更新服务未初始化".to_string());
                        this.status = UpdateStatus::Error;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /* ---------- 无头测试辅助 ---------- */

    #[doc(hidden)]
    pub fn set_available_for_tests(&mut self, info: UpdateInfoDto, cx: &mut Context<Self>) {
        self.info = Some(info);
        self.status = UpdateStatus::Available;
        self.dismissed = false;
        self.error = None;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_status_for_tests(
        &mut self,
        status: UpdateStatus,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.status = status;
        self.error = error;
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_progress_for_tests(
        &mut self,
        downloaded: u64,
        total: Option<u64>,
        speed: f64,
        eta_seconds: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.status = UpdateStatus::Downloading;
        self.progress = DownloadProgress {
            downloaded,
            total,
            speed,
            eta_seconds,
        };
        cx.notify();
    }

    #[doc(hidden)]
    pub fn set_settings_for_tests(&mut self, settings: UpdateSettings, cx: &mut Context<Self>) {
        self.adopt_settings(settings, cx);
    }

    #[doc(hidden)]
    pub fn set_copied_for_tests(&mut self, copied: bool, cx: &mut Context<Self>) {
        self.copied_script = copied;
        cx.notify();
    }

    /// 模拟进度事件（单测 / 真机截图驱动用）
    #[doc(hidden)]
    pub fn push_progress_for_tests(
        &mut self,
        stage: &'static str,
        downloaded: u64,
        total: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.apply_progress(
            UpdateProgress {
                stage,
                downloaded,
                total,
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(version: &str) -> UpdateInfoDto {
        UpdateInfoDto {
            version: version.to_string(),
            current_version: "0.6.0".to_string(),
            date: None,
            body: None,
            endpoint: None,
        }
    }

    #[test]
    fn progress_helpers_are_sane() {
        assert!(now_ms() > 0);
        let p = DownloadProgress::default();
        assert_eq!(p.downloaded, 0);
        assert_eq!(p.total, None);
        assert_eq!(info("0.7.0").version, "0.7.0");
    }
}
