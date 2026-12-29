//! Watt Toolkit GPUI 壳 M0 切片：单实例 + 托盘 + 960×640 固定窗口 + 组件冒烟页。

mod single_instance;
mod tray;
mod views;

use gpui_kit::*;

fn main() {
    // 单实例：第二个进程唤起已有主窗口后直接退出
    if !single_instance::acquire_or_focus_existing() {
        return;
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);

            let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(single_instance::MAIN_WINDOW_TITLE.into()),
                    ..Default::default()
                }),
                is_resizable: false,
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| views::RootView::new(window, cx))
            })
            .detach_and_log_err(cx);

            tray::init(cx);
        });
}
