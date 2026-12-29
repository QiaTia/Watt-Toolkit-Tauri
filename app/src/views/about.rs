//! 关于页（对齐 `ui/src/views/AboutPage.vue`）：
//! 应用图标 / 名称 / 版本标签 / 简介 / 更新入口（M5 自研 updater 接入前「检查更新」置灰）/
//! 平台与数据目录 / 开源许可与项目链接。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::description_list::DescriptionItem;
use gpui_kit::component::link::Link;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use watt_service::app_info::AppInfo;

use super::{card, descriptions, hint, mono};

/// 手动下载兜底地址（更新检查全部失败时的出口，与 Vue `RELEASE_PAGE_URL` 一致）
pub const RELEASE_PAGE_URL: &str = "https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/latest";
/// 开源仓库地址
pub const SOURCE_REPO_URL: &str = "https://github.com/WattToolkit/WattToolkit";

pub struct AboutPage {
    info: Option<AppInfo>,
}

impl Default for AboutPage {
    fn default() -> Self {
        Self::new()
    }
}

impl AboutPage {
    pub fn new() -> Self {
        Self {
            info: crate::services::try_services().map(|s| s.app_info()),
        }
    }

    /// 版本号（无服务/无头测试时为 `None`）
    pub fn version(&self) -> Option<&str> {
        self.info.as_ref().map(|i| i.version.as_str())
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
        let info = self.info.as_ref();

        v_flex()
            .id("page-about")
            .size_full()
            .overflow_y_scroll()
            .child(
                card(cx)
                    .items_center()
                    .pt_8()
                    .pb_6()
                    .child(
                        img(crate::assets::APP_ICON)
                            .size(px(72.))
                            .rounded(px(16.)),
                    )
                    .child(
                        div()
                            .mt_4()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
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
                            .max_w(px(420.))
                            .text_sm()
                            .text_center()
                            .line_height(relative(1.8))
                            .text_color(muted)
                            .child(crate::i18n::t("about.desc")),
                    )
                    // 更新入口：自研 updater 属 M5，检查更新暂时置灰；手动下载可用
                    .child(
                        h_flex()
                            .mt_6()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .child(
                                Button::new("about-check-update")
                                    .label(crate::i18n::t("update.checkNow"))
                                    .accessibility_label(crate::i18n::t("update.checkNow"))
                                    .disabled(true),
                            )
                            .child(
                                Button::new("about-manual-download")
                                    .ghost()
                                    .label(crate::i18n::t("update.manualDownload"))
                                    .accessibility_label(crate::i18n::t("update.manualDownload"))
                                    .on_click(cx.listener(|_this, _, window, cx| {
                                        Self::open_link(RELEASE_PAGE_URL, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .mt_2()
                            .max_w(px(480.))
                            .text_center()
                            .child(hint(crate::i18n::t("about.updateWip"), cx)),
                    )
                    .when_some(info, |el, info| {
                        el.child(
                            div().mt_6().w(px(480.)).child(
                                descriptions(cx)
                                    .child(
                                        DescriptionItem::new(crate::i18n::t("about.platform"))
                                            .value(info.platform.clone()),
                                    )
                                    .child(
                                        DescriptionItem::new(crate::i18n::t("about.dataDir"))
                                            .value(mono(info.data_dir.clone(), cx).into_any_element()),
                                    ),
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
