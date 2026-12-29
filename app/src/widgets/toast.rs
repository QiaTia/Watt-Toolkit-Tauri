//! 轻提示：`gpui-component` Notification 薄封装（对齐 antd `message.info/success/warning/error`）。

use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, SharedString, Window};

/// 顶部居中、自动消失的信息提示
pub fn info(window: &mut Window, cx: &mut App, message: impl Into<SharedString>) {
    window.push_notification(Notification::info(message), cx);
}

/// 成功提示
pub fn success(window: &mut Window, cx: &mut App, message: impl Into<SharedString>) {
    window.push_notification(Notification::success(message), cx);
}

/// 警告提示
pub fn warning(window: &mut Window, cx: &mut App, message: impl Into<SharedString>) {
    window.push_notification(Notification::warning(message), cx);
}

/// 错误提示
pub fn error(window: &mut Window, cx: &mut App, message: impl Into<SharedString>) {
    window.push_notification(Notification::error(message), cx);
}
