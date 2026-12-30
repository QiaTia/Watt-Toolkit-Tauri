//! M4 页面视图：`about` / `home` / `logs` / `accelerator` / `settings` / `ip_pool`；
//! M5 新增全局更新弹窗 `update_modal`。
//!
//! 约定：
//! - 每个页面是一个独立的 GPUI `Entity`（由 `Shell` 按需创建并缓存，切页不丢状态）；
//! - 页面自行负责数据加载：通过 [`service_call`] 把 `watt-service` 的异步调用跑在
//!   tokio 运行时上，再 `this.update` 回写视图；未装配服务（无头测试）时静默降级；
//! - 全部文案走 `crate::i18n`，颜色走 `cx.theme()`（明暗两套自动适配）。

pub mod about;
pub mod accelerator;
pub mod home;
pub mod ip_pool;
pub mod logs;
pub mod settings;
pub mod update_modal;

use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, relative, App, ClickEvent, ClipboardItem, Div, FontWeight, Hsla, SharedString, Window,
};
use watt_service::engine::EngineStateDto;

pub use about::AboutPage;
pub use accelerator::AcceleratorPage;
pub use home::HomePage;
pub use ip_pool::IpPoolPage;
pub use logs::LogsPage;
pub use settings::{SettingsEvent, SettingsPage};
pub use update_modal::UpdateModal;

/// 在服务 tokio 运行时上执行异步任务并等待结果。
///
/// 未装配服务（无头测试 / `services::init` 之前的视图构造）直接返回 `None`，
/// 调用方按「无数据」渲染即可，不 panic。
pub(crate) async fn service_call<F, T>(fut: F) -> Option<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    crate::services::try_services()?;
    crate::services::runtime().spawn(fut).await.ok()
}

/// 页面卡片容器：14px 圆角 + 细边框 + 浅色模式柔和投影，内边距 20。
pub(crate) fn card(cx: &App) -> Div {
    v_flex()
        .p_5()
        .gap_4()
        .rounded(px(14.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(crate::theme::card_bg(cx))
        .when(!cx.theme().is_dark(), |el| el.shadow_sm())
}

/// 卡片标题（16px 半粗）
pub(crate) fn card_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// 带品牌色小图标徽标的卡片标题（统一各页面卡片头部视觉）
pub(crate) fn icon_card_title(
    icon: IconName,
    text: impl Into<SharedString>,
    cx: &App,
) -> Div {
    h_flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size(px(26.))
                .rounded(px(8.))
                .bg(crate::theme::primary_soft(cx))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(Icon::new(icon).size(px(15.)).text_color(cx.theme().primary)),
        )
        .child(card_title(text))
}

/// 次级说明文字（`type="secondary"`，13px）
pub(crate) fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .line_height(relative(1.7))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// 等宽文本（路径 / 序列号 / 时间等）
pub(crate) fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .child(text.into())
}

/// 按 `\` 把路径拆成可换行片段（每个片段以 `\` 结尾，拼接后等于原始路径）。
pub(crate) fn path_segments(path: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    for (idx, ch) in path.char_indices() {
        if ch == '\\' {
            segments.push(&path[start..idx + 1]);
            start = idx + 1;
        }
    }
    if start < path.len() {
        segments.push(&path[start..]);
    }
    segments
}

/// 等宽路径文本：按 `\` 拆成可换行片段，让折行只发生在分隔符之后。
///
/// GPUI 的 ICU UAX #14 分段器不会在 `\` 后断行，早期用 `\u{200b}` 强制断行会污染
/// 复制/辅助功能文本；拆成 flex-wrap 片段后渲染文本与辅助树均为原始路径字符。
pub(crate) fn mono_path(path: &str, cx: &App) -> Div {
    let mut el = div()
        .flex_wrap()
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs();
    for segment in path_segments(path) {
        el = el.child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .child(segment.to_string()),
        );
    }
    el
}

/// 把原始路径写入剪贴板（不含任何展示层断行辅助字符）。
pub(crate) fn write_path_to_clipboard(path: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
}

/// 复制路径按钮：写入剪贴板的是原始路径（不含任何展示层断行辅助字符）。
pub(crate) fn copy_path_button(id: &str, path: &str) -> Button {
    let path = path.to_string();
    let label = crate::i18n::t("common.copy").to_string();
    Button::new(id.to_string())
        .small()
        .icon(IconName::Copy)
        .label(label.clone())
        .accessibility_label(label)
        .on_click(move |_event, _window, cx| write_path_to_clipboard(&path, cx))
}

/// 键值信息列表容器（替代组件库 DescriptionList，避免值列在 flex 中折行错位）
pub(crate) fn kv_list() -> Div {
    v_flex().w_full().gap_2().py_1()
}

/// 键值信息行：左侧固定宽度次级标签，右侧自适应剩余宽度并正常换行。
pub(crate) fn kv_row(
    label: impl Into<SharedString>,
    value: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap_4()
        .child(
            div()
                .w(px(104.))
                .flex_shrink_0()
                .text_sm()
                .line_height(relative(1.5))
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .line_height(relative(1.5))
                .child(value),
        )
}

/// 轻量分页条（上一页 / 当前页 / 下一页）。
///
/// 组件库自带的 `Pagination` 内置文案仅英文（`Previous` / `Next`），中文界面下不统一；
/// 这里用两个图标按钮 + 页码文本实现同样行为，无障碍标签走 i18n。
pub(crate) fn pager(
    id: &'static str,
    page: usize,
    total_pages: usize,
    on_prev: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_next: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_1()
        .child(
            Button::new(format!("{id}-prev"))
                .ghost()
                .xsmall()
                .icon(IconName::ChevronLeft)
                .accessibility_label(crate::i18n::t("logs.prevPage"))
                .disabled(page <= 1)
                .on_click(on_prev),
        )
        .child(
            div()
                .px_1()
                .text_xs()
                .child(format!("{page} / {total_pages}")),
        )
        .child(
            Button::new(format!("{id}-next"))
                .ghost()
                .xsmall()
                .icon(IconName::ChevronRight)
                .accessibility_label(crate::i18n::t("logs.nextPage"))
                .disabled(page >= total_pages)
                .on_click(on_next),
        )
}

/// 字节数人类可读格式（对齐 `ui/src/utils/format.ts::formatBytes`）
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let n = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if n < MB {
        format!("{:.1} KB", n / KB)
    } else if n < GB {
        format!("{:.1} MB", n / MB)
    } else {
        format!("{:.2} GB", n / GB)
    }
}

/// Unix 毫秒时间戳 → 本地时间 `MM-DD HH:mm:ss.SSS`（对齐 dayjs 格式）
pub(crate) fn format_time_ms(ts_ms: u64) -> String {
    match chrono::DateTime::from_timestamp_millis(ts_ms as i64) {
        Some(utc) => utc
            .with_timezone(&chrono::Local)
            .format("%m-%d %H:%M:%S%.3f")
            .to_string(),
        None => "-".to_string(),
    }
}

/// 本地时间 `YYYY/MM/DD HH:mm:ss`（对齐 `new Date(iso).toLocaleString()`）
pub(crate) fn format_datetime(dt: &chrono::DateTime<chrono::Utc>) -> String {
    dt.with_timezone(&chrono::Local)
        .format("%Y/%m/%d %H:%M:%S")
        .to_string()
}

/// 当前 Unix 毫秒时间戳
#[allow(dead_code)]
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 引擎状态 → 文案 key（`state.*`）
pub(crate) fn engine_state_label_key(state: &EngineStateDto) -> &'static str {
    match state {
        EngineStateDto::Stopped => "state.stopped",
        EngineStateDto::Starting => "state.starting",
        EngineStateDto::Running { .. } => "state.running",
        EngineStateDto::Stopping => "state.stopping",
        EngineStateDto::Error { .. } => "state.error",
    }
}

/// 引擎状态 → 状态圆点颜色（对齐 antd Badge status：success / error / processing / default）
pub(crate) fn engine_state_color(state: &EngineStateDto, cx: &App) -> Hsla {
    match state {
        EngineStateDto::Running { .. } => cx.theme().success,
        EngineStateDto::Error { .. } => cx.theme().danger,
        EngineStateDto::Starting | EngineStateDto::Stopping => cx.theme().primary,
        EngineStateDto::Stopped => cx.theme().muted_foreground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_matches_vue_impl() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.00 GB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 * 2), "2.00 GB");
    }

    #[test]
    fn format_time_is_stable_for_known_timestamp() {
        // 仅断言格式结构（本地时区随运行环境影响小时值）
        let s = format_time_ms(1_700_000_000_000);
        assert_eq!(s.len(), 18, "MM-DD HH:mm:ss.SSS 长度应为 18，实际 {s:?}");
        assert_eq!(s.as_bytes()[2], b'-');
        assert_eq!(s.as_bytes()[8], b':');
        assert_eq!(s.as_bytes()[17], s.as_bytes()[17]);
        assert_eq!(format_time_ms(0).len(), 18);
    }

    #[test]
    fn path_segments_reconstruct_original_without_zero_width() {
        let path = r"C:\Users\Administrator\AppData\Roaming\net.steampp.watttoolkit";
        let segments = path_segments(path);
        assert_eq!(segments.concat(), path);
        assert!(segments.iter().all(|s| !s.contains('\u{200b}')));
        assert!(segments.iter().take(segments.len() - 1).all(|s| {
            s.ends_with('\\') && !s[..s.len() - 1].contains('\\')
        }));
        assert!(!segments.last().unwrap().contains('\\'));
        assert_eq!(path_segments("/usr/local/bin"), vec!["/usr/local/bin"]);
    }

    #[gpui_kit::test]
    fn copy_path_writes_original_path(cx: &mut gpui_kit::TestAppContext) {
        let path = r"C:\Users\Administrator\AppData\Roaming\net.steampp.watttoolkit";
        cx.update(|cx| write_path_to_clipboard(path, cx));
        let item = cx.read_from_clipboard().expect("剪贴板应写入路径");
        match item.entries.first() {
            Some(gpui_kit::ClipboardEntry::String(s)) => assert_eq!(s.text, path),
            other => panic!("剪贴板内容不是纯文本: {other:?}"),
        }
    }
}
