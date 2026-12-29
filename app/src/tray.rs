//! 系统托盘（M0 PoC）：`tray-icon` 0.25 + `muda` 菜单。
//!
//! 选型说明：`gpui-tray 0.3` 的 `gpui-kit` 后端绑定 `gpui-pre 0.3.4` 快照类型，与 gpui-kit 1.2
//! 使用的官方 `gpui 0.3.0`（crate 名与类型均不同）无法共享 `App`，因此改用与事件循环无关的
//! `tray-icon`（Tauri 自身托盘同源），事件经 crossbeam 通道在 GPUI 主线程轮询处理。
//!
//! 交互约定与 Tauri 版 `src-tauri/src/tray.rs` 对齐：
//! - 左键单击 → 显示 / 聚焦主窗口；
//! - 右键菜单 → 「网络加速 - 启动/停止」（M0 为占位文案切换）、「打开主面板」、「退出」。

use std::time::Duration;

use gpui_kit::*;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const MENU_TOGGLE: &str = "watt-toggle-accelerate";
const MENU_OPEN: &str = "watt-open-main";
const MENU_QUIT: &str = "watt-quit";

/// 复用现有应用图标（32×32 PNG）
const ICON_PNG: &[u8] = include_bytes!("../../src-tauri/icons/32x32.png");

pub fn init(cx: &mut App) {
    if let Err(e) = build(cx) {
        eprintln!("[tray] 初始化失败: {e}");
    }
}

fn build(cx: &mut App) -> Result<(), String> {
    let toggle = MenuItem::with_id(MENU_TOGGLE, "网络加速 - 启动", true, None);
    let open = MenuItem::with_id(MENU_OPEN, "打开主面板", true, None);
    let quit = MenuItem::with_id(MENU_QUIT, "退出", true, None);
    let sep1 = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    let menu = Menu::with_items(&[&toggle, &sep1, &open, &sep2, &quit]).map_err(|e| e.to_string())?;

    let rgba = image::load_from_memory(ICON_PNG)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    let icon = tray_icon::Icon::from_rgba(rgba.into_raw(), w, h).map_err(|e| e.to_string())?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(icon)
        .with_tooltip("Watt Toolkit")
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;

    eprintln!("[tray] 已创建（M0 PoC）");

    // 在 GPUI 主线程轮询托盘/菜单事件；`_tray` 移入任务保持存活
    cx.spawn(async move |cx| {
        let _tray: TrayIcon = tray;
        let toggle = toggle;
        let mut running = false;

        loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;

            while let Ok(event) = MenuEvent::receiver().try_recv() {
                match event.id().as_ref() {
                    MENU_TOGGLE => {
                        running = !running;
                        let text = if running {
                            "网络加速 - 停止"
                        } else {
                            "网络加速 - 启动"
                        };
                        let _ = toggle.set_text(text);
                        eprintln!(
                            "[tray] 切换加速 → {}（占位，M2 接入 watt-service）",
                            if running { "停止" } else { "启动" }
                        );
                    }
                    MENU_OPEN => {
                        crate::single_instance::focus_main_window();
                    }
                    MENU_QUIT => {
                        eprintln!("[tray] 退出（M2 在此执行引擎 shutdown + 终端代理还原）");
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    other => {
                        eprintln!("[tray] 未处理菜单项: {other}");
                    }
                }
            }

            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    crate::single_instance::focus_main_window();
                }
            }
        }
    })
    .detach();

    Ok(())
}
