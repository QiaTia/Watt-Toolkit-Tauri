//! 二次确认弹窗：`AlertDialog` 封装。
//!
//! 语义对齐 Vue 版的 `a-popconfirm` / `Modal.confirm`（项目约定：删除等破坏性操作必须二次确认）：
//! - 不可点遮罩关闭，必须显式点「确认 / 取消」；
//! - 确认按钮为危险样式可由调用方传入 `ok_variant` 定制（默认 primary）。

use gpui_kit::*;
use gpui_kit::component::WindowExt as _;

/// 二次确认弹窗内容
pub struct ConfirmOptions {
    pub title: SharedString,
    pub description: SharedString,
    pub ok_text: SharedString,
    pub cancel_text: SharedString,
}

impl ConfirmOptions {
    pub fn new(
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        ok_text: impl Into<SharedString>,
        cancel_text: impl Into<SharedString>,
    ) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            ok_text: ok_text.into(),
            cancel_text: cancel_text.into(),
        }
    }
}

/// 打开二次确认弹窗；仅点击确认按钮时执行 `on_ok`，随后关闭弹窗。
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    options: ConfirmOptions,
    on_ok: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) {
    let ConfirmOptions {
        title,
        description,
        ok_text,
        cancel_text,
    } = options;
    // 弹层 builder 是 Fn（每次重绘都会调用），捕获值需按次 clone
    let on_ok = std::rc::Rc::new(on_ok);

    window.open_alert_dialog(cx, move |alert, _, _| {
        let on_ok = on_ok.clone();
        alert
            .title(div().child(title.clone()))
            .description(div().child(description.clone()))
            .confirm()
            .ok_text(ok_text.clone())
            .cancel_text(cancel_text.clone())
            .show_cancel(true)
            .on_ok(move |event, window, cx| {
                on_ok(event, window, cx);
                true
            })
    });
}
