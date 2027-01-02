//! 单实例与主窗口显隐（M2）：命名互斥 + 隐藏 IPC 窗口，不再依赖窗口标题查找。
//!
//! Windows 实现：
//! - 互斥体 `Local\net.steampp.watttoolkit.gpui` 判断是否已有实例；
//! - 首个实例创建一个隐藏的顶层窗口（类名 `WattToolkit.GpuiHost`，`WS_EX_TOOLWINDOW`
//!   不进任务栏/Alt-Tab），用于接收第二个实例发来的 `WM_APP+1`（唤起主窗口）；
//! - 主窗口 HWND 由 `RootView` 创建时经 `raw_window_handle` 记录（[`record_main_window`]），
//!   隐藏（关闭按钮 → 驻留托盘）/ 还原（托盘左键、单实例唤起）均直接对该 HWND 操作，
//!   彻底规避按标题 `FindWindowW` 的耦合。
//!
//! macOS 实现：GPUI 跨平台 API（`App::hide/activate` + `AnyWindowHandle`）做显隐；
//! 单实例用 flock 锁文件 + 跨进程请求文件（`gpui-show.request`，托盘循环轮询消费）。

/// 主窗口标题（与 `main.rs` 的 `TitlebarOptions.title` 保持一致）
pub const MAIN_WINDOW_TITLE: &str = "Watt Toolkit";

#[cfg(windows)]
mod imp {
    use super::MAIN_WINDOW_TITLE;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::OnceLock;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowW,
        GetWindowThreadProcessId, PostMessageW, RegisterClassW, SetForegroundWindow, ShowWindow,
        SW_HIDE, SW_RESTORE, SW_SHOW, WM_APP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    /// 隐藏 IPC 窗口类名（跨进程约定，第二实例按类名查找）
    const IPC_CLASS: &str = "WattToolkit.GpuiHost";
    /// 第二实例 → 第一实例：显示/还原主窗口
    const WM_SHOW_MAIN: u32 = WM_APP + 1;

    /// 主窗口 HWND（0 = 尚未创建/记录）
    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    /// 进程生命周期内持有互斥体句柄（不 CloseHandle，进程退出自动释放）
    static MUTEX: OnceLock<usize> = OnceLock::new();
    /// 隐藏 IPC 窗口 HWND（保持存活即可，消息由窗口过程处理）
    static IPC_HWND: AtomicIsize = AtomicIsize::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn ipc_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SHOW_MAIN {
            focus_main_window();
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// 创建隐藏 IPC 窗口（仅首个实例调用；失败不阻塞启动）
    fn create_ipc_window() {
        let class = wide(IPC_CLASS);
        let title = wide(MAIN_WINDOW_TITLE);
        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(ipc_wndproc),
                hInstance: hinstance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            // 注册失败（例如类已存在）仍继续尝试创建
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                eprintln!("[single-instance] 创建隐藏 IPC 窗口失败");
            } else {
                IPC_HWND.store(hwnd as isize, Ordering::SeqCst);
            }
        }
    }

    /// 向已运行的第一个实例发送「显示主窗口」消息。
    fn notify_existing_instance() -> bool {
        let class = wide(IPC_CLASS);
        unsafe {
            let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
            if hwnd.is_null() {
                return false;
            }
            // 前台权限授予已运行实例的进程：SetForegroundWindow 的目标窗口属于另一进程，
            // 不授权会被 Windows 前台锁拦截（只闪烁任务栏不置前）。
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                let _ = AllowSetForegroundWindow(pid);
            }
            PostMessageW(hwnd, WM_SHOW_MAIN, 0, 0) != 0
        }
    }

    /// 首次实例返回 `true`；若已有实例则唤起其主窗口并返回 `false`。
    pub fn acquire_or_focus_existing() -> bool {
        let name = wide("Local\\net.steampp.watttoolkit.gpui");
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if handle.is_null() {
                // 无法创建/打开互斥体（典型：已运行实例权限更高导致 ERROR_ACCESS_DENIED）。
                // 此时无法可靠判断是否已有实例，绝不能继续走 bootstrap：其 cleanup_orphans
                // 会拆掉运行中实例的 hosts 标记块与系统代理，造成全网黑洞。
                // 统一按「已有实例」处理：尝试唤起后退出。
                let err = GetLastError();
                eprintln!(
                    "[single-instance] 创建互斥体失败（GetLastError={err}），按已有实例处理并退出"
                );
                if !notify_existing_instance() {
                    focus_main_window();
                }
                return false;
            }
            let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let _ = MUTEX.set(handle as usize);
            if already_exists {
                // 优先经隐藏 IPC 窗口唤起；IPC 窗口尚未就绪时退回按标题查找
                if !notify_existing_instance() {
                    focus_main_window();
                }
                return false;
            }
        }
        create_ipc_window();
        true
    }

    fn find_main_hwnd() -> Option<HWND> {
        let recorded = MAIN_HWND.load(Ordering::SeqCst);
        if recorded != 0 {
            return Some(recorded as HWND);
        }
        // 兜底：主窗口尚未记录（极早唤起）时按标题查找
        let title = wide(MAIN_WINDOW_TITLE);
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if hwnd.is_null() { None } else { Some(hwnd) }
    }

    /// 记录 GPUI 主窗口原生句柄（`RootView::new` 中调用一次）
    pub fn record_main_window(window: &gpui_kit::Window) {
        // `Window::window_handle()` 是 GPUI 自身的 AnyWindowHandle，原生句柄走 trait 方法
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(h) = handle.as_raw() {
                MAIN_HWND.store(h.hwnd.get(), Ordering::SeqCst);
            }
        }
    }

    /// 显示 / 还原 / 置顶主窗口
    pub fn focus_main_window() -> bool {
        match find_main_hwnd() {
            Some(hwnd) => {
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                true
            }
            None => false,
        }
    }

    /// 显示 / 置前主窗口（GPUI App 上下文版本；Windows 平台直接走 HWND API）
    pub fn activate_main_window(_cx: &mut gpui_kit::App) -> bool {
        focus_main_window()
    }

    /// 取走一次唤起请求（macOS 消费标志位与请求文件；Windows 无此类请求恒 false）
    pub fn take_focus_request() -> bool {
        false
    }

    /// 隐藏主窗口（关闭按钮 → 驻留托盘）。只操作已记录的主窗口 HWND，不做按标题查找
    /// （避免无头测试或其它实例误隐藏同名窗口）。返回是否找到并隐藏了窗口。
    pub fn hide_main_window() -> bool {
        let hwnd = MAIN_HWND.load(Ordering::SeqCst);
        if hwnd == 0 {
            return false;
        }
        unsafe {
            ShowWindow(hwnd as HWND, SW_HIDE);
        }
        true
    }

    /// 关闭按钮 → 隐藏到托盘（拦截关闭请求，对齐 Tauri `CloseRequested` 的
    /// `prevent_close + hide`）。返回 `true` 表示已拦截（窗口仅隐藏、进程与引擎继续运行）；
    /// `false` 表示按默认行为关闭窗口。
    ///
    /// 真实运行中 `record_main_window` 在 `Shell` 构造前已写入 HWND；无头测试没有原生
    /// 窗口，此时只拦截不调用任何平台 API（测试平台的 `minimize` 未实现）。
    pub fn intercept_close_request(_window: &mut gpui_kit::Window, _cx: &mut gpui_kit::App) -> bool {
        let _ = hide_main_window();
        true
    }

    /// 同步原生标题栏明暗（Windows 10 2004+ `DWMWA_USE_IMMERSIVE_DARK_MODE=20`，
    /// 旧版本回退属性 19）。等价 Vue 版 `getCurrentWindow().setTheme(...)`。
    pub fn set_title_bar_dark(dark: bool) {
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

        let hwnd = MAIN_HWND.load(Ordering::SeqCst);
        if hwnd == 0 {
            return;
        }
        let value: i32 = i32::from(dark);
        let size = std::mem::size_of::<i32>() as u32;
        unsafe {
            let hwnd = hwnd as HWND;
            let hr = DwmSetWindowAttribute(
                hwnd,
                20, // DWMWA_USE_IMMERSIVE_DARK_MODE
                &value as *const i32 as *const core::ffi::c_void,
                size,
            );
            if hr != 0 {
                // Windows 10 1903/1909 使用属性 19
                DwmSetWindowAttribute(
                    hwnd,
                    19,
                    &value as *const i32 as *const core::ffi::c_void,
                    size,
                );
            }
            // 自绘顶栏后请求系统圆角（Windows 11 DWMWA_WINDOW_CORNER_PREFERENCE=33,
            // DWMWCP_ROUND=2；Windows 10 不支持该属性，忽略失败即可）。
            let corner: i32 = 2;
            let _ = DwmSetWindowAttribute(
                hwnd,
                33,
                &corner as *const i32 as *const core::ffi::c_void,
                size,
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs::File;
    use std::io::Write;
    use std::os::unix::io::AsRawFd;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    use gpui_kit::{AnyWindowHandle, App, Window};

    use super::MAIN_WINDOW_TITLE;

    /// 主窗口句柄（`RootView` 创建时记录；托盘 / 单实例唤起都经它操作）
    static MAIN_WINDOW: OnceLock<AnyWindowHandle> = OnceLock::new();
    /// 无 App 上下文入口（兜底接口）登记的唤起请求，托盘主线程轮询消费
    static FOCUS_REQUESTED: AtomicBool = AtomicBool::new(false);
    /// 进程生命周期内持有的 flock 文件（进程退出 / 崩溃自动释放锁，无陈锁问题）
    static LOCK_FILE: OnceLock<File> = OnceLock::new();

    const LOCK_FILE_NAME: &str = "gpui.lock";
    /// 第二实例 → 首实例：显示主窗口的跨进程请求文件（内容无关，存在即请求）
    const REQUEST_FILE_NAME: &str = "gpui-show.request";

    /// 数据目录（与 Windows `%APPDATA%\net.steampp.watttoolkit` 同名约定；
    /// macOS 为 `~/Library/Application Support/net.steampp.watttoolkit`）
    fn data_dir() -> Option<PathBuf> {
        dirs::data_dir().map(|d| d.join("net.steampp.watttoolkit"))
    }

    /// 记录 GPUI 主窗口句柄（`RootView::new` 中调用一次）
    pub fn record_main_window(window: &Window) {
        let _ = MAIN_WINDOW.set(window.window_handle());
    }

    /// 显示 / 置前主窗口（需 GPUI App 上下文；托盘循环经 `cx.update` 调用）。
    /// `activate(true)` 对已隐藏应用等价 unhide + 置前，再 makeKey 主窗口。
    pub fn activate_main_window(cx: &mut App) -> bool {
        let Some(handle) = MAIN_WINDOW.get().copied() else {
            return false;
        };
        cx.activate(true);
        let _ = handle.update(cx, |_view, window, _cx| window.activate_window());
        true
    }

    /// 无 App 上下文的唤起入口（兜底）：登记请求，由托盘主线程轮询真正激活
    pub fn focus_main_window() -> bool {
        FOCUS_REQUESTED.store(true, Ordering::SeqCst);
        MAIN_WINDOW.get().is_some()
    }

    /// 取走一次唤起请求：GPUI 主线程标志位 或 第二实例写下的跨进程请求文件
    pub fn take_focus_request() -> bool {
        let mut requested = FOCUS_REQUESTED.swap(false, Ordering::SeqCst);
        if let Some(dir) = data_dir() {
            let request = dir.join(REQUEST_FILE_NAME);
            if request.exists() {
                // 残留请求最多多激活一次窗口，无害；存在即消费
                let _ = std::fs::remove_file(&request);
                requested = true;
            }
        }
        requested
    }

    /// 关闭按钮 → 隐藏整个应用（等价 Cmd+H）：拦截真实关闭，进程与引擎继续运行。
    /// 托盘左键 / Dock 图标 / 再次启动均可还原；状态栏图标在应用隐藏期间仍可见。
    pub fn intercept_close_request(_window: &mut Window, cx: &mut App) -> bool {
        cx.hide();
        true
    }

    /// 窗口级隐藏在 macOS 无独立实现（`intercept_close_request` 走应用级隐藏）；
    /// 保留接口与 Windows 对齐。
    pub fn hide_main_window() -> bool {
        false
    }

    /// 单实例：flock 锁文件（非阻塞）。已有实例时写跨进程请求文件后返回 `false`
    /// （第二进程退出，绝不进入 bootstrap——防止拆掉运行中实例的接入面）。
    pub fn acquire_or_focus_existing() -> bool {
        let Some(dir) = data_dir() else {
            eprintln!("[single-instance] 无法定位数据目录，跳过单实例互斥");
            return true;
        };
        let _ = std::fs::create_dir_all(&dir);
        let file = match File::create(dir.join(LOCK_FILE_NAME)) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[single-instance] 创建锁文件失败（{e}），按单实例继续");
                return true;
            }
        };
        let fd = file.as_raw_fd();
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            // 已有实例：写请求文件（覆盖写）请求唤起其主窗口，本进程直接退出
            drop(file);
            if let Ok(mut req) = File::create(dir.join(REQUEST_FILE_NAME)) {
                let _ = req.write_all(MAIN_WINDOW_TITLE.as_bytes());
            }
            return false;
        }
        let _ = LOCK_FILE.set(file);
        true
    }

    /// macOS 标题栏由系统外观决定（暗色随主题算法自动适配）
    pub fn set_title_bar_dark(_dark: bool) {}
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    /// Linux / 其他平台：占位（不跨进程互斥）
    pub fn acquire_or_focus_existing() -> bool {
        true
    }

    pub fn record_main_window(_window: &gpui_kit::Window) {}

    pub fn focus_main_window() -> bool {
        false
    }

    pub fn activate_main_window(_cx: &mut gpui_kit::App) -> bool {
        false
    }

    pub fn take_focus_request() -> bool {
        false
    }

    pub fn hide_main_window() -> bool {
        false
    }

    /// 非 Windows/macOS 平台：不拦截关闭请求（按 GPUI 默认关闭窗口）
    pub fn intercept_close_request(_window: &mut gpui_kit::Window, _cx: &mut gpui_kit::App) -> bool {
        false
    }

    /// 非 Windows/macOS 平台标题栏由系统外观决定
    pub fn set_title_bar_dark(_dark: bool) {}
}

pub use imp::{
    acquire_or_focus_existing, activate_main_window, focus_main_window, hide_main_window,
    intercept_close_request, record_main_window, set_title_bar_dark, take_focus_request,
};
