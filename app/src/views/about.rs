//! 关于页（对齐 `ui/src/views/AboutPage.vue`）：
//! 应用图标 / 名称 / 版本标签 / 简介 / 更新入口（检查更新 / 查看详情 / 手动下载 + 状态提示）/
//! 平台与数据目录 / 开源许可与项目链接。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::link::Link;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use watt_service::app_info::AppInfo;

use super::{card, copy_path_button, kv_list, kv_row, mono_path};
use crate::update::{UpdateStatus, UpdateStore};

/// 手动下载兜底地址（更新检查全部失败时的出口，与 Vue `RELEASE_PAGE_URL` 一致）
pub const RELEASE_PAGE_URL: &str = "https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/latest";
/// 开源仓库地址
pub const SOURCE_REPO_URL: &str = "https://github.com/WattToolkit/WattToolkit";

pub struct AboutPage {
    info: Option<AppInfo>,
    update_store: Option<Entity<UpdateStore>>,
    _update_sub: Option<Subscription>,
}

impl Default for AboutPage {
    fn default() -> Self {
        Self {
            info: crate::services::try_services().map(|s| s.app_info()),
            update_store: None,
            _update_sub: None,
        }
    }
}

impl AboutPage {
    pub fn new(
        update_store: Option<Entity<UpdateStore>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _update_sub = update_store
            .as_ref()
            .map(|store| cx.observe(store, |_, _, cx| cx.notify()));
        Self {
            info: crate::services::try_services().map(|s| s.app_info()),
            update_store,
            _update_sub,
        }
    }

    /// 版本号（无服务/无头测试时为 `None`）
    pub fn version(&self) -> Option<&str> {
        self.info.as_ref().map(|i| i.version.as_str())
    }

    /// 更新状态（无头测试断言用）
    pub fn update_store(&self) -> Option<&Entity<UpdateStore>> {
        self.update_store.as_ref()
    }

    fn open_link(url: &'static str, window: &mut Window, cx: &mut App) {
        if let Err(e) = crate::platform::open_external(url) {
            crate::widgets::toast::error(window, cx, e);
        }
    }
}

impl Render for AboutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let info = self.info.as_ref();

        // 更新状态（对齐 Vue AboutPage 的 hint 计算：自动检查静默，内联提示不弹 toast）
        let (status, available_version, error) = match &self.update_store {
            Some(store) => {
                let store = store.read(cx);
                (
                    store.status(),
                    store.info().map(|i| i.version.clone()),
                    store.error().map(str::to_owned),
                )
            }
            None => (UpdateStatus::Idle, None, None),
        };
        let checking = status == UpdateStatus::Checking;
        let has_update = status == UpdateStatus::Available && available_version.is_some();
        let hint_entry: Option<(String, bool)> = match status {
            UpdateStatus::Checking => Some((crate::i18n::t("update.checking"), false)),
            UpdateStatus::UpToDate => Some((crate::i18n::t("update.upToDate"), false)),
            UpdateStatus::Available => available_version.as_ref().map(|v| {
                (
                    rust_i18n::t!("update.availableHint", version = v.as_str()).to_string(),
                    false,
                )
            }),
            UpdateStatus::Error => Some((
                error.unwrap_or_else(|| crate::i18n::t("update.failed")),
                true,
            )),
            _ => None,
        };

        let check_label = crate::i18n::t("update.checkNow");
        let detail_label = crate::i18n::t("update.viewDetail");
        let manual_label = crate::i18n::t("update.manualDownload");
        let can_check = self.update_store.is_some();

        v_flex()
            .id("page-about")
            .size_full()
            .overflow_y_scroll()
            .child(
                card(cx)
                    .items_center()
                    .pt_10()
                    .pb_8()
                    .px_8()
                    .gap_0()
                    .child(
                        div()
                            .p_2()
                            .rounded(px(22.))
                            .bg(crate::theme::soft_surface(cx))
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(
                                img(crate::assets::APP_ICON)
                                    .size(px(76.))
                                    .rounded(px(16.)),
                            ),
                    )
                    .child(
                        div()
                            .mt_4()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Watt Toolkit"),
                    )
                    .child(
                        div().mt_2().child(
                            Tag::primary().child(match info {
                                Some(info) => format!("v{}", info.version),
                                None => "v-".to_string(),
                            }),
                        ),
                    )
                    .child(
                        div()
                            .mt_4()
                            .max_w(px(440.))
                            .text_sm()
                            .text_center()
                            .line_height(relative(1.8))
                            .text_color(muted)
                            .child(crate::i18n::t("about.desc")),
                    )
                    // 更新入口：手动检查（内联状态提示）；有更新时改为「查看详情」，否则「手动下载」
                    .child(
                        h_flex()
                            .mt_6()
                            .items_center()
                            .justify_center()
                            .gap_3()
                            .child(
                                Button::new("about-check-update")
                                    .when(!has_update, |b| b.primary())
                                    .icon(gpui_kit::assets::IconName::CloudDownload)
                                    .loading(checking)
                                    .label(check_label.clone())
                                    .accessibility_label(check_label)
                                    .when(!can_check, |b| b.disabled(true))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(store) = this.update_store.clone() {
                                            store.update(cx, |store, cx| store.check(true, cx));
                                        }
                                    })),
                            )
                            .when(has_update, |el| {
                                el.child(
                                    Button::new("about-view-detail")
                                        .primary()
                                        .label(detail_label.clone())
                                        .accessibility_label(detail_label)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(store) = this.update_store.clone() {
                                                store.update(cx, |store, cx| store.open_modal(cx));
                                            }
                                        })),
                                )
                            })
                            .when(!has_update, |el| {
                                el.child(
                                    Button::new("about-manual-download")
                                        .ghost()
                                        .label(manual_label.clone())
                                        .accessibility_label(manual_label)
                                        .on_click(cx.listener(|_this, _, window, cx| {
                                            Self::open_link(RELEASE_PAGE_URL, window, cx);
                                        })),
                                )
                            }),
                    )
                    .when_some(hint_entry, |el, (text, is_error)| {
                        el.child(
                            div()
                                .mt_3()
                                .max_w(px(480.))
                                .text_xs()
                                .text_center()
                                .line_height(relative(1.6))
                                .text_color(if is_error { danger } else { muted })
                                .child(text),
                        )
                    })
                    .when_some(info, |el, info| {
                        el.child(
                            div()
                                .mt_8()
                                .w_full()
                                .max_w(px(540.))
                                .p_4()
                                .rounded(px(12.))
                                .bg(crate::theme::soft_surface(cx))
                                .border_1()
                                .border_color(cx.theme().border)
                                .child(
                                    kv_list()
                                        .child(kv_row(
                                            crate::i18n::t("about.platform"),
                                            div().child(info.platform.clone()),
                                            cx,
                                        ))
                                        .child(kv_row(
                                            crate::i18n::t("about.dataDir"),
                                            v_flex()
                                                .gap_1()
                                                .child(mono_path(&info.data_dir, cx))
                                                .child(copy_path_button(
                                                    "about-copy-data-dir",
                                                    &info.data_dir,
                                                )),
                                            cx,
                                        )),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .mt_6()
                            .flex_wrap()
                            .justify_center()
                            .items_center()
                            .gap_1()
                            .text_sm()
                            .text_color(muted)
                            .child(crate::i18n::t("about.license"))
                            .child(crate::i18n::t("about.sourceLabel"))
                            .child(
                                Link::new("about-source-link")
                                    .on_click(|_, window, cx| {
                                        Self::open_link(SOURCE_REPO_URL, window, cx);
                                    })
                                    .child("WattToolkit/WattToolkit"),
                            ),
                    ),
            )
    }
}
