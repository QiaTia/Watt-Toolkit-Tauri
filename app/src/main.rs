//! Watt Toolkit GPUI 原生壳入口（M3 UI 基座）：
//! 单实例（隐藏 IPC 窗口）→ 服务装配（日志 / tokio / bootstrap / 后台任务 / 界面状态与 i18n）
//! → 1080×720 自绘顶栏可缩放窗口 + 应用外壳（Sidebar + 顶栏 + 内容区）→ 托盘
//! → 退出清理（引擎 shutdown + 终端代理还原）。

// Windows 下声明 GUI 子系统，避免启动时由 Windows 额外创建 conhost / cmd 黑窗口。
// 仅在非 test 构建生效，防止 cargo test 的测试二进制丢失控制台输出。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use gpui_kit::*;
use watt_toolkit_gpui::{services, shell, single_instance, tray};

fn main() {
    // macOS 特权 helper 模式（方案 B）：由 osascript 以管理员身份拉起自身（`--watt-helper`），
    // 只提供白名单操作（代绑特权端口 / 写 /etc/hosts），必须在单实例、服务装配与 GUI 之前分流。
    #[cfg(target_os = "macos")]
    if watt_privhelper::helper_mode_requested() {
        std::process::exit(watt_privhelper::run_helper_from_args());
    }

    // 从已存在的终端启动时附着父控制台（不新建窗口），保留 tracing/eprintln! 输出；
    // 双击快捷方式 / 提权启动时无父控制台，全程静默无黑窗。
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    // 单实例：第二个进程经隐藏 IPC 窗口唤起已有主窗口后直接退出
    if !single_instance::acquire_or_focus_existing() {
        return;
    }

    // 服务装配：日志（runtime_log 环形缓冲）→ 界面状态 + i18n → tokio 运行时
    // → AppServices::bootstrap（首启迁移 / IP 池 / CA / 上次残留清理）→ 后台任务
    if let Err(e) = services::init() {
        tracing::error!("启动失败: {e}");
        eprintln!("Watt Toolkit 启动失败: {e}");
        return;
    }

    gpui_kit::application()
        .with_assets(watt_toolkit_gpui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);

            let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(920.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(single_instance::MAIN_WINDOW_TITLE.into()),
                    // 自绘顶栏：macOS 叠加原生红绿灯（位置对应顶栏高度 48px 居中），
                    // Windows 隐藏原生标题栏并在右上角自绘最小化/最大化/关闭按钮。
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(16.))),
                }),
                is_resizable: true,
                app_owns_titlebar_drag: true,
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                // 记录主窗口原生 HWND：关闭隐藏 / 托盘唤起 / 单实例唤起都直接操作它
                single_instance::record_main_window(window);
                cx.new(|cx| shell::Shell::new(window, cx))
            })
            .detach_and_log_err(cx);

            tray::init(cx);

            #[cfg(debug_assertions)]
            smoke::arm(cx);
        });

    // GPUI 事件循环退出（托盘「退出」/ cx.quit）：执行引擎 shutdown + 终端代理还原。
    // 强杀路径由下次启动的 bootstrap（cleanup_orphans + 终端代理还原）兜底。
    services::shutdown();
}

/// 调试构建的冒烟钩子（`WATT_GPUI_SMOKE=start` / `start-quit`），用于 M2/M3 真机验证：
/// 启动 1.5s 后触发一次加速启停；`start-quit` 在引擎进入运行态 1.5s 后正常退出
/// （走 `cx.quit()` → `services::shutdown()` 完整清理链路）。release 构建不包含此代码。
#[cfg(debug_assertions)]
mod smoke {
    use std::time::Duration;

    use gpui_kit::*;

    pub fn arm(cx: &mut App) {
        let mode = match std::env::var("WATT_GPUI_SMOKE") {
            Ok(m) if m == "start" || m == "start-quit" => m,
            _ => return,
        };
        tracing::warn!(mode, "调试冒烟钩子已启用");

        cx.spawn(async move |cx| {
            let bg = cx.background_executor().clone();
            bg.timer(Duration::from_millis(1500)).await;
            watt_toolkit_gpui::services::toggle_accelerate();
            if mode == "start" {
                return;
            }
            // 等待引擎进入运行态（最长 30s；含证书/探测等耗时）
            for _ in 0..300 {
                bg.timer(Duration::from_millis(100)).await;
                if watt_toolkit_gpui::services::is_engine_running() {
                    break;
                }
            }
            bg.timer(Duration::from_millis(1500)).await;
            tracing::info!("冒烟：请求正常退出");
            cx.update(|cx| cx.quit());
        })
        .detach();
    }
}
