//! 首页（对齐 `ui/src/views/HomePage.vue`）：
//! 引擎状态卡（状态圆点 / 文案 / 错误信息 / 运行中显示上下行流量 1s 轮询）
//! + 证书状态卡片 + 应用信息卡片。
//!
//! 更新横幅（UpdateBanner）依赖自研 updater，随 M5 接入。

use std::time::Duration;

use gpui_kit::component::description_list::DescriptionItem;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use watt_service::app_info::AppInfo;
use watt_service::cert::CertStatusDto;
use watt_service::engine::{EngineStateDto, FlowStatsDto};

use super::{
    card, card_title, descriptions, engine_state_color, engine_state_label_key, format_bytes,
    hint, mono, service_call, status_dot,
};

pub struct HomePage {
    state: EngineStateDto,
    stats: FlowStatsDto,
    cert: Option<CertStatusDto>,
    info: Option<AppInfo>,
}

impl HomePage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let services = crate::services::try_services();
        let info = services.as_ref().map(|s| s.app_info());

        if let Some(services) = services {
            // 1) 初始状态 + 证书状态（各查一次）
            let svc = services.clone();
            cx.spawn(async move |this, cx| {
                let state = service_call({
                    let s = svc.clone();
                    async move { s.engine_get_state().await }
                })
                .await;
                let cert = service_call({
                    let s = svc.clone();
                    async move { s.cert_get_status().await }
                })
                .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(Ok(state)) = state {
                        this.state = state;
                    }
                    if let Some(Ok(cert)) = cert {
                        this.cert = Some(cert);
                    }
                    cx.notify();
                });
            })
            .detach();

            // 2) 引擎状态事件：重新拉取状态（托盘/其他页面触发的启停也会同步过来）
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
                        this.apply_state(state);
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
            .detach();

            // 3) 流量统计：运行中每 1s 轮询（对齐 proxy store 的 1s 轮询）
            let svc = services.clone();
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(running) = this.update(cx, |this, _| this.running()) else {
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
                let Some(Ok(stats)) = stats else { continue };
                let updated = this.update(cx, |this, cx| {
                    this.stats = stats;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            })
            .detach();
        }

        Self {
            state: EngineStateDto::Stopped,
            stats: FlowStatsDto {
                up_bytes: 0,
                down_bytes: 0,
            },
            cert: None,
            info,
        }
    }

    fn apply_state(&mut self, state: EngineStateDto) {
        // 离开运行态时流量统计归零（对齐 proxy store 的 refreshState / stop）
        if !matches!(state, EngineStateDto::Running { .. }) {
            self.stats = FlowStatsDto {
                up_bytes: 0,
                down_bytes: 0,
            };
        }
        self.state = state;
    }

    /// 引擎是否运行中
    pub fn running(&self) -> bool {
        matches!(self.state, EngineStateDto::Running { .. })
    }

    /// 当前引擎状态（无头测试断言用）
    pub fn state(&self) -> &EngineStateDto {
        &self.state
    }

    /// 当前证书状态（无头测试断言用）
    pub fn cert(&self) -> Option<&CertStatusDto> {
        self.cert.as_ref()
    }

    /// 注入状态（无头测试用）
    #[doc(hidden)]
    pub fn set_state_for_tests(&mut self, state: EngineStateDto, cx: &mut Context<Self>) {
        self.apply_state(state);
        cx.notify();
    }

    fn render_stats(&self, cx: &App) -> impl IntoElement {
        let block = |label_key: &'static str, value: String| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::i18n::t(label_key)),
                )
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
        };
        h_flex()
            .gap_8()
            .flex_shrink_0()
            .child(block("common.up", format_bytes(self.stats.up_bytes)))
            .child(block("common.down", format_bytes(self.stats.down_bytes)))
    }

    fn render_status_card(&self, cx: &App) -> impl IntoElement {
        let running = self.running();
        let dot = engine_state_color(&self.state, cx);
        let sub = match &self.state {
            EngineStateDto::Error { message, .. } => div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(message.clone()),
            _ => div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(crate::i18n::t(if running {
                    "home.runningHint"
                } else {
                    "home.idleHint"
                })),
        };

        card(cx).child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_6()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(status_dot(dot))
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(crate::i18n::t(engine_state_label_key(&self.state))),
                                )
                                .child(sub),
                        ),
                )
                .when(running, |el| el.child(self.render_stats(cx))),
        )
    }

    fn render_cert_card(&self, cx: &App) -> impl IntoElement {
        let title = card_title(crate::i18n::t("home.certTitle"));
        let tag = self.cert.as_ref().map(|cert| {
            if cert.expired {
                Tag::danger().child(crate::i18n::t("home.expired"))
            } else {
                Tag::success().child(crate::i18n::t("home.valid"))
            }
        });

        card(cx)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(title)
                    .when_some(tag, |el, tag| el.child(tag)),
            )
            .map(|el| match &self.cert {
                Some(cert) => el.child(
                    descriptions(cx)
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.subject"))
                                .value(cert.subject.clone()),
                        )
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.serial"))
                                .value(mono(cert.serial.clone(), cx).into_any_element()),
                        )
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.daysRemaining")).value(
                                div()
                                    .text_color(if cert.expired {
                                        cx.theme().danger
                                    } else {
                                        cx.theme().success
                                    })
                                    .child(format!(
                                        "{} {}",
                                        cert.days_remaining,
                                        crate::i18n::t("common.daysUnit")
                                    ))
                                    .into_any_element(),
                            ),
                        ),
                ),
                None => el.child(
                    v_flex()
                        .gap_2()
                        .child(Skeleton::new().h(px(18.)))
                        .child(Skeleton::new().h(px(18.)))
                        .child(Skeleton::new().h(px(18.))),
                ),
            })
    }

    fn render_app_card(&self, cx: &App) -> impl IntoElement {
        card(cx)
            .child(card_title(crate::i18n::t("home.appTitle")))
            .map(|el| match &self.info {
                Some(info) => el.child(
                    descriptions(cx)
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.version"))
                                .value(info.version.clone()),
                        )
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.platform"))
                                .value(info.platform.clone()),
                        )
                        .child(
                            DescriptionItem::new(crate::i18n::t("home.dataDir"))
                                .value(mono(info.data_dir.clone(), cx).into_any_element()),
                        ),
                ),
                None => el.child(hint("—", cx)),
            })
    }
}

impl Render for HomePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("page-home")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .child(self.render_status_card(cx))
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(div().flex_1().min_w_0().child(self.render_cert_card(cx)))
                    .child(div().flex_1().min_w_0().child(self.render_app_card(cx))),
            )
    }
}
