//! 系统托盘（Windows / macOS）：图标 + 右键菜单 + 左键唤起主窗口。
//!
//! # 交互约定
//! - **左键单击**托盘图标 → 显示并聚焦主窗口；
//! - **右键单击**（macOS 亦支持左键长按/双指）→ 弹出菜单：
//!   `网络加速 - 启动/停止`、`打开主面板`、`退出`；
//! - 主窗口关闭按钮仅隐藏窗口（见 `lib.rs` 的 `CloseRequested` 处理），
//!   引擎服务继续在后台运行；仅菜单「退出」才真正结束进程并清理。
//!
//! 加速启停（`toggle_accelerate` / 按设置启动）已下沉到 `watt_service::AppServices`，
//! 托盘菜单文案由 `lib.rs` 的事件桥接按引擎状态统一刷新。

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use watt_service::AppServices;

/// 菜单项 Id：启停切换
const MENU_TOGGLE: &str = "tray-toggle-accelerate";
/// 菜单项 Id：打开主面板
const MENU_OPEN: &str = "tray-open-main";
/// 菜单项 Id：退出
const MENU_QUIT: &str = "tray-quit";

/// 引擎状态变更事件（后端 → 前端），前端据此刷新面板状态
pub const ENGINE_STATE_EVENT: &str = "watt://engine-state-changed";

/// 托盘句柄（由 Tauri 托管）：持有「启停」菜单项以便按引擎状态更新文案
pub struct TrayState {
    toggle: MenuItem<tauri::Wry>,
}

/// 创建托盘图标与菜单（在 `setup` 中调用）。
pub fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, MENU_TOGGLE, "网络加速 - 启动", true, None::<&str>)?;
    let open = MenuItem::with_id(app, MENU_OPEN, "打开主面板", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;

    let menu = Menu::with_items(app, &[&toggle, &sep1, &open, &sep2, &quit])?;

    let mut builder = TrayIconBuilder::with_id("watt-main-tray")
        .tooltip("Watt Toolkit")
        .menu(&menu)
        // 左键不弹菜单（改为唤起窗口），右键始终弹菜单
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_TOGGLE => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    toggle_accelerate(handle).await;
                });
            }
            MENU_OPEN => show_main_window(app),
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键抬起 → 唤起主窗口
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;

    app.manage(TrayState { toggle });
    Ok(())
}

/// 显示并聚焦主窗口（不存在则忽略）。
pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 按引擎运行态刷新托盘「启停」菜单项文案。
pub fn sync_tray_label(app: &AppHandle, running: bool) {
    if let Some(tray) = app.try_state::<TrayState>() {
        let text = if running {
            "网络加速 - 停止"
        } else {
            "网络加速 - 启动"
        };
        let _ = tray.toggle.set_text(text);
    }
}

/// 切换加速（托盘菜单）：运行中 → 停止；否则按保存的设置启动。
///
/// 启停与事件广播由服务层完成；托盘文案由 `lib.rs` 的引擎状态桥接刷新。
pub async fn toggle_accelerate(app: AppHandle) {
    let services: Arc<AppServices> = {
        let state = app.state::<Arc<AppServices>>();
        state.inner().clone()
    };
    if let Err(e) = services.toggle_accelerate().await {
        tracing::error!("托盘切换加速失败: {e}");
    }
}
