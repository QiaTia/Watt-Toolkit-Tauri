//! 全局更新弹窗（对齐 Vue `components/UpdateModal.vue`）：
//! 版本对比 / 更新源 / macOS Gatekeeper 提示 / 更新说明 / 下载进度 / 错误重试 / 底部操作。
//!
//! 由 `Shell` 在根节点按 `UpdateStore::modal_open()` 条件挂载为全屏遮罩层；
//! 自身观察 `UpdateStore`，进度与状态变化即时重绘。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    actions, div, px, relative, App, ClipboardItem, Context, Div, Entity, FocusHandle, FontWeight,
    Hsla, KeyBinding, Subscription, Window,
};

use super::about::RELEASE_PAGE_URL;
use super::{format_bytes, format_datetime};
use crate::update::{DownloadProgress, UpdateStatus, UpdateStore};
use watt_service::update::UpdateInfoDto;

actions!([DismissUpdateModal]);

/// 弹窗遮罩层的键盘上下文：Esc 只在本弹窗聚焦时生效，不干扰其它对话框/输入框
const MODAL_CONTEXT: &str = "watt-update-modal";

pub struct UpdateModal {
    store: Entity<UpdateStore>,
    /// 遮罩层焦点（打开时接管；Esc 依赖焦点所在的 key context 命中 `DismissUpdateModal`）
    focus: FocusHandle,
    /// 本次打开是否已把焦点交给遮罩层
    focused_on_open: bool,
    _sub: Subscription,
}

impl UpdateModal {
    pub fn new(store: Entity<UpdateStore>, cx: &mut Context<Self>) -> Self {
        // 对齐 Vue `UpdateModal`：非忙碌态按 Esc 可关闭（忙碌态由 on_action 内拦截）
        cx.bind_keys([KeyBinding::new(
            "escape",
            DismissUpdateModal,
            Some(MODAL_CONTEXT),
        )]);
        let sub = cx.observe(&store, |this, store, cx| {
            if !store.read(cx).modal_open() {
                this.focused_on_open = false;
            }
            cx.notify();
        });
        Self {
            store,
            focus: cx.focus_handle(),
            focused_on_open: false,
            _sub: sub,
        }
    }

    fn trigger_install(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).needs_gatekeeper_bypass() {
            let script = self.store.read(cx).gatekeeper_script_text();
            cx.write_to_clipboard(ClipboardItem::new_string(script));
        }
        self.store.update(cx, |store, cx| store.install(cx));
    }

    fn open_manual_download(window: &mut Window, cx: &mut App) {
        if let Err(e) = crate::platform::open_external(RELEASE_PAGE_URL) {
            crate::widgets::toast::error(window, cx, e);
        }
    }

    fn render_gatekeeper(script: String, copied: bool, cx: &mut Context<Self>) -> Div {
        let warning = cx.theme().warning;
        let muted = cx.theme().muted_foreground;
        let title = crate::i18n::t("update.gatekeeperTitle");
        let hint = crate::i18n::t("update.gatekeeperHint");
        let steps = crate::i18n::t("update.gatekeeperSteps");
        let copy_label = crate::i18n::t(if copied {
            "update.copied"
        } else {
            "update.copyScript"
        });

        v_flex()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(warning.opacity(0.35))
            .bg(warning.opacity(0.06))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(warning)
                    .child(title),
            )
            .child(
                div()
                    .text_xs()
                    .line_height(relative(1.6))
                    .text_color(muted)
                    .child(hint),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(cx.theme().muted.opacity(0.6))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .child(script.clone()),
                    )
                    .child(
                        Button::new("update-modal-copy-script")
                            .small()
                            .label(copy_label.clone())
                            .accessibility_label(copy_label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(script.clone()));
                                this.store
                                    .update(cx, |store, cx| store.mark_script_copied(cx));
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .line_height(relative(1.6))
                    .text_color(muted)
                    .child(steps),
            )
    }

    fn render_notes(body: Option<String>, cx: &App) -> Div {
        let text = body
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| crate::i18n::t("update.noNotes"));
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::i18n::t("update.notes")),
            )
            .child(
                div()
                    .id("update-modal-notes")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .w_full()
                    .p_3()
                    .rounded_lg()
                    .bg(cx.theme().border.opacity(0.35))
                    .text_sm()
                    .line_height(relative(1.7))
                    .child(text),
            )
    }

    fn render_progress(progress: &DownloadProgress, status: UpdateStatus, cx: &App) -> Div {
        let installing = status == UpdateStatus::Installing;
        let value = progress_value(status, progress);
        let bar_color = if installing {
            cx.theme().success
        } else {
            cx.theme().primary
        };
        let bar = Progress::new("update-modal-progress")
            .value(value)
            .h(px(8.))
            .color(bar_color)
            .accessibility_label(crate::i18n::t("update.downloading"));
        let mut meta = h_flex().gap_3().flex_wrap().text_xs();
        if installing {
            meta = meta.child(div().child(crate::i18n::t("update.installing")));
        } else {
            meta = meta
                .child(div().child(crate::i18n::t("update.downloading")))
                .child(div().child(match progress.total {
                    Some(total) => format!(
                        "{} / {}",
                        format_bytes(progress.downloaded),
                        format_bytes(total)
                    ),
                    None => format_bytes(progress.downloaded),
                }));
            if progress.speed > 0.0 {
                meta = meta.child(
                    div().child(format!("{}/s", format_bytes(progress.speed.round() as u64))),
                );
            }
            if let Some(eta) = progress.eta_seconds {
                if eta > 0 {
                    let text =
                        rust_i18n::t!("update.remaining", time = format_eta(eta)).to_string();
                    meta = meta.child(div().child(text));
                }
            }
        }
        v_flex()
            .gap_2()
            .child(bar)
            .child(meta.text_color(cx.theme().muted_foreground))
            .child(
                div()
                    .text_xs()
                    .line_height(relative(1.6))
                    .text_color(cx.theme().warning)
                    .child(crate::i18n::t("update.stopHint")),
            )
    }

    fn render_error(&self, message: String, cx: &mut Context<Self>) -> Div {
        let danger = cx.theme().danger;
        let check_label = crate::i18n::t("update.checkNow");
        let manual_label = crate::i18n::t("update.manualDownload");
        v_flex()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(danger.opacity(0.35))
            .bg(danger.opacity(0.06))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(danger)
                    .child(crate::i18n::t("update.failed")),
            )
            .child(div().text_xs().line_height(relative(1.6)).child(message))
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("update-modal-recheck")
                            .xsmall()
                            .text()
                            .text_color(cx.theme().primary)
                            .label(check_label.clone())
                            .accessibility_label(check_label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| store.check(true, cx));
                            })),
                    )
                    .child(
                        Button::new("update-modal-error-manual")
                            .xsmall()
                            .text()
                            .text_color(cx.theme().primary)
                            .label(manual_label.clone())
                            .accessibility_label(manual_label)
                            .on_click(cx.listener(|_this, _, window, cx| {
                                Self::open_manual_download(window, cx);
                            })),
                    ),
            )
    }

    fn render_footer(
        &self,
        status: UpdateStatus,
        has_info: bool,
        gatekeeper: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let busy = matches!(status, UpdateStatus::Downloading | UpdateStatus::Installing);
        let later_label = crate::i18n::t("update.later");
        let skip_label = crate::i18n::t("update.skipVersion");
        let manual_label = crate::i18n::t("update.manualDownload");
        let install_label = crate::i18n::t(if gatekeeper {
            "update.autoInstall"
        } else {
            "update.installNow"
        });
        let retry_label = crate::i18n::t("update.retry");
        let busy_label = crate::i18n::t(if status == UpdateStatus::Installing {
            "update.installing"
        } else {
            "update.downloading"
        });

        let mut footer = h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap_2()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(cx.theme().border);

        if !busy {
            footer = footer.child(
                Button::new("update-modal-later")
                    .label(later_label.clone())
                    .accessibility_label(later_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |store, cx| store.dismiss(cx));
                    })),
            );
            if has_info {
                footer = footer.child(
                    Button::new("update-modal-skip")
                        .label(skip_label.clone())
                        .accessibility_label(skip_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |store, cx| store.skip_current(cx));
                        })),
                );
            }
            if gatekeeper {
                footer = footer.child(
                    Button::new("update-modal-manual")
                        .label(manual_label.clone())
                        .accessibility_label(manual_label)
                        .on_click(cx.listener(|_this, _, window, cx| {
                            Self::open_manual_download(window, cx);
                        })),
                );
            }
            if status == UpdateStatus::Error {
                footer = footer.child(
                    Button::new("update-modal-retry")
                        .primary()
                        .label(retry_label.clone())
                        .accessibility_label(retry_label)
                        .on_click(cx.listener(|this, _, _, cx| this.trigger_install(cx))),
                );
            } else {
                footer = footer.child(
                    Button::new("update-modal-install")
                        .primary()
                        .label(install_label.clone())
                        .accessibility_label(install_label)
                        .on_click(cx.listener(|this, _, _, cx| this.trigger_install(cx))),
                );
            }
        } else {
            footer = footer.child(
                Button::new("update-modal-busy")
                    .primary()
                    .loading(true)
                    .label(busy_label.clone())
                    .accessibility_label(busy_label),
            );
        }
        footer
    }
}

fn progress_value(status: UpdateStatus, progress: &DownloadProgress) -> f32 {
    if status == UpdateStatus::Installing {
        return 100.0;
    }
    match progress.total {
        Some(total) if total > 0 => {
            ((progress.downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
        }
        _ => 99.0,
    }
}

fn format_eta(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn format_published(date: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(date)
        .map(|d| format_datetime(&d.with_timezone(&chrono::Utc)))
        .unwrap_or_else(|_| date.to_string())
}

fn version_row(info: &UpdateInfoDto, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    let mut row = h_flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(Tag::secondary().child(format!("v{}", info.current_version)))
        .child(div().text_color(muted).child("→"))
        .child(Tag::primary().child(format!("v{}", info.version)));
    if let Some(date) = info.date.as_deref().filter(|s| !s.is_empty()) {
        let published =
            rust_i18n::t!("update.publishedAt", time = format_published(date)).to_string();
        row = row.child(div().ml_auto().text_xs().text_color(muted).child(published));
    }
    row
}

impl Render for UpdateModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (modal_open, info, status, busy, error, progress, gatekeeper, script, copied) = {
            let store = self.store.read(cx);
            (
                store.modal_open(),
                store.info().cloned(),
                store.status(),
                store.is_busy(),
                store.error().map(str::to_owned),
                store.progress().clone(),
                store.needs_gatekeeper_bypass(),
                store.gatekeeper_script_text(),
                store.copied_script(),
            )
        };
        if !modal_open {
            self.focused_on_open = false;
            return div().into_any_element();
        }
        // 打开后的第一帧把焦点交给遮罩层：Esc 经 `key_context` 命中 `DismissUpdateModal`
        if !self.focused_on_open {
            self.focused_on_open = true;
            let focus = self.focus.clone();
            cx.defer_in(window, move |_this, window, cx| {
                focus.focus(window, cx);
            });
        }

        let muted = cx.theme().muted_foreground;
        let title = match &info {
            Some(info) => {
                rust_i18n::t!("update.modalTitle", version = info.version.as_str()).to_string()
            }
            None => crate::i18n::t("update.title"),
        };
        let close_label = crate::i18n::t("update.close");
        let source_label = crate::i18n::t("update.source");
        let source_default = crate::i18n::t("update.sourceDefault");

        let mut body = v_flex()
            .id("update-modal-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .w_full()
            .px_6()
            .pb_4()
            .gap_3();

        if let Some(info) = info.clone() {
            body = body.child(version_row(&info, cx)).child(
                div()
                    .text_xs()
                    .line_height(relative(1.6))
                    .text_color(muted)
                    .child(format!(
                        "{}：{}",
                        source_label,
                        info.endpoint.as_deref().unwrap_or(&source_default)
                    )),
            );
            if gatekeeper {
                body = body.child(Self::render_gatekeeper(script.clone(), copied, cx));
            }
            body = body.child(Self::render_notes(info.body.clone(), cx));
        } else if gatekeeper {
            body = body.child(Self::render_gatekeeper(script.clone(), copied, cx));
        }

        if busy {
            body = body.child(Self::render_progress(&progress, status, cx));
        }
        if status == UpdateStatus::Error {
            if let Some(message) = error {
                body = body.child(self.render_error(message, cx));
            }
        }

        let footer = self.render_footer(status, info.is_some(), gatekeeper, cx);

        let panel = v_flex()
            .id("update-modal-panel")
            .occlude()
            .w(px(620.))
            .max_h(px(600.))
            .rounded(px(16.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(crate::theme::card_bg(cx))
            .shadow_xl()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_6()
                    .pt_5()
                    .pb_4()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.7))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(34.))
                                    .rounded(px(10.))
                                    .bg(crate::theme::primary_soft(cx))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        gpui_kit::component::Icon::new(
                                            gpui_kit::assets::IconName::CloudDownload,
                                        )
                                        .size(px(18.))
                                        .text_color(cx.theme().primary),
                                    ),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            ),
                    )
                    .when(!busy, |el| {
                        el.child(
                            Button::new("update-modal-close")
                                .ghost()
                                .small()
                                .icon(gpui_kit::assets::IconName::X)
                                .accessibility_label(close_label.clone())
                                .tooltip(close_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.close_modal(cx));
                                })),
                        )
                    }),
            )
            .child(body.pt_3())
            .child(footer);

        let focus = self.focus.clone();
        let store = self.store.clone();
        div()
            .id("update-modal-layer")
            .track_focus(&focus)
            .key_context(MODAL_CONTEXT)
            .on_action(move |_: &DismissUpdateModal, _window, cx| {
                store.update(cx, |store, cx| {
                    // 下载/安装中按 Esc 不关闭（与遮罩点击、X 按钮一致）
                    if !store.is_busy() {
                        store.close_modal(cx);
                    }
                });
            })
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .child(
                div()
                    .id("update-modal-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(Hsla {
                        h: 0.,
                        s: 0.,
                        l: 0.,
                        a: 0.45,
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        let busy = this.store.read(cx).is_busy();
                        if !busy {
                            this.store.update(cx, |store, cx| store.close_modal(cx));
                        }
                    })),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(panel),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_value_matches_vue_semantics() {
        let mut p = DownloadProgress {
            downloaded: 50,
            total: Some(100),
            speed: 0.0,
            eta_seconds: None,
        };
        assert_eq!(progress_value(UpdateStatus::Downloading, &p), 50.0);
        p.total = None;
        assert_eq!(progress_value(UpdateStatus::Downloading, &p), 99.0);
        p.total = Some(0);
        assert_eq!(progress_value(UpdateStatus::Downloading, &p), 99.0);
        p.total = Some(100);
        p.downloaded = 120;
        assert_eq!(progress_value(UpdateStatus::Downloading, &p), 100.0);
        assert_eq!(progress_value(UpdateStatus::Installing, &p), 100.0);
    }

    #[test]
    fn eta_and_published_formatting() {
        assert_eq!(format_eta(75), "1:15");
        assert_eq!(format_eta(5), "0:05");
        assert_eq!(format_eta(600), "10:00");
        // ISO 时间转本地时间；非法值原样回退（对齐 Vue Number.isNaN 分支）
        let formatted = format_published("2026-11-13T07:11:59.212Z");
        assert!(
            formatted.contains('/') && formatted.contains(':'),
            "{formatted}"
        );
        assert_eq!(format_published("not-a-date"), "not-a-date");
    }
}
