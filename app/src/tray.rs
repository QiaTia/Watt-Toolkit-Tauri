//! 系统托盘（M2）：`tray-icon` 0.25 + `muda` 菜单。
//!
//! 选型说明：`gpui-tray 0.3` 的 `gpui-kit` 后端绑定 `gpui-pre 0.3.4` 快照类型，与 gpui-kit 1.2
//! 使用的官方 `gpui 0.3.0`（crate 名与类型均不同）无法共享 `App`，因此改用与事件循环无关的
//! `tray-icon`（Tauri 自身托盘同源），事件经 crossbeam 通道在 GPUI 主线程轮询处理。
//!
//! 交互约定与 Tauri 版 `src-tauri/src/tray.rs` 对齐：
//! - 左键单击 → 显示 / 聚焦主窗口；
//! - 右键菜单 → 「网络加速 - 启动/停止」（真实启停，经 `services::toggle_accelerate`）、
//!   「打开主面板」、「退出」（退出后由 `main` 执行引擎 shutdown + 终端代理还原）。
//!
//! 菜单文案由本模块在主线程轮询 `services::is_engine_running()` 同步（`muda::MenuItem` 为
//! `Rc` 内部可变，不可跨线程），引擎状态变更由 `services` 的 tokio 桥接写入原子量；
//! 语言切换同样在轮询中检测（`i18n::current()` 变化时重建三项文案），即时生效无需重启。

use std::time::Duration;

use gpui_kit::*;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const MENU_TOGGLE: &str = "watt-toggle-accelerate";
const MENU_OPEN: &str = "watt-open-main";
const MENU_QUIT: &str = "watt-quit";

/// 复用现有应用图标（32×32 PNG）
const ICON_PNG: &[u8] = include_bytes!("../icons/32x32.png");

fn toggle_label(running: bool) -> String {
    crate::i18n::t(if running {
        "tray.toggleStop"
    } else {
        "tray.toggleStart"
    })
}

pub fn init(cx: &mut App) {
    if let Err(e) = build(cx) {
        tracing::error!("托盘初始化失败: {e}");
    }
}

fn build(cx: &mut App) -> Result<(), String> {
    let running = crate::services::is_engine_running();
    let toggle = MenuItem::with_id(MENU_TOGGLE, toggle_label(running), true, None);
    let open = MenuItem::with_id(MENU_OPEN, crate::i18n::t("tray.open"), true, None);
    let quit = MenuItem::with_id(MENU_QUIT, crate::i18n::t("tray.quit"), true, None);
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

    tracing::info!("托盘已创建");

    // 在 GPUI 主线程轮询托盘/菜单事件；`_tray` 移入任务保持存活（任务结束即移除托盘图标）
    cx.spawn(async move |cx| {
        let _tray: TrayIcon = tray;
        let toggle = toggle;
        let open = open;
        let quit = quit;
        let mut shown_running = running;
        let mut shown_locale = crate::i18n::current();

        loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;

            // 引擎状态文案同步（services 事件桥接更新原子量，此处只做 UI 反映）
            let running = crate::services::is_engine_running();
            if running != shown_running {
                toggle.set_text(toggle_label(running));
                shown_running = running;
            }

            // 唤起请求排空（macOS：单实例请求文件 / 兜底标志位；Windows 恒无）
            if crate::single_instance::take_focus_request() {
                let _ = cx.update(crate::single_instance::activate_main_window);
            }

            // 语言切换同步（设置页切换后 rust_i18n 全局 locale 即变，轮询捕获后重建文案）
            let locale = crate::i18n::current();
            if locale != shown_locale {
                open.set_text(crate::i18n::t("tray.open"));
                quit.set_text(crate::i18n::t("tray.quit"));
                toggle.set_text(toggle_label(running));
                shown_locale = locale;
            }

            while let Ok(event) = MenuEvent::receiver().try_recv() {
                match event.id().as_ref() {
                    MENU_TOGGLE => {
                        tracing::info!("托盘：切换加速");
                        crate::services::toggle_accelerate();
                    }
                    MENU_OPEN => {
                        let _ = cx.update(crate::single_instance::activate_main_window);
                    }
                    MENU_QUIT => {
                        tracing::info!("托盘：退出（随后执行引擎 shutdown + 终端代理还原）");
                        // 先请求退出事件循环，返回后 `_tray` 析构移除托盘图标；
                        // `main` 在事件循环退出后调用 services::shutdown()。
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    other => {
                        tracing::warn!("未处理托盘菜单项: {other}");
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
                    let _ = cx.update(crate::single_instance::activate_main_window);
                }
            }
        }
    })
    .detach();

    Ok(())
}
