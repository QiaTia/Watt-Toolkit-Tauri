//! 单实例与主窗口显隐（M0 PoC）。
//!
//! Windows：命名互斥体 `Local\net.steampp.watttoolkit.gpui` + `FindWindowW` 按标题定位主窗口。
//! 第二个实例启动时唤起已运行实例的主窗口并返回 `false`，调用方直接退出。
//!
//! 注意：按标题查找是 M0 的权宜方案（要求主窗口标题固定为 [`MAIN_WINDOW_TITLE`]）；
//! M2 换成自建隐藏消息窗口 / 命名管道，彻底与窗口标题解耦。

/// 主窗口标题（与 `main.rs` 的 `TitlebarOptions.title` 保持一致）
pub const MAIN_WINDOW_TITLE: &str = "Watt Toolkit";

#[cfg(windows)]
mod imp {
    use super::MAIN_WINDOW_TITLE;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    /// 进程生命周期内持有互斥体句柄（不 CloseHandle，进程退出自动释放）
    static MUTEX: OnceLock<usize> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 首次实例返回 `true`；若已有实例则唤起其主窗口并返回 `false`。
    pub fn acquire_or_focus_existing() -> bool {
        let name = wide("Local\\net.steampp.watttoolkit.gpui");
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if handle.is_null() {
                // 创建失败不阻塞启动
                return true;
            }
            let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let _ = MUTEX.set(handle as usize);
            if already_exists {
                focus_main_window();
                return false;
            }
            true
        }
    }

    fn find_main_hwnd() -> Option<isize> {
        let title = wide(MAIN_WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd.is_null() {
                None
            } else {
                Some(hwnd as isize)
            }
        }
    }

    /// 显示 / 还原 / 置顶主窗口
    pub fn focus_main_window() -> bool {
        match find_main_hwnd() {
            Some(hwnd) => {
                unsafe {
                    ShowWindow(hwnd as _, SW_SHOW);
                    ShowWindow(hwnd as _, SW_RESTORE);
                    SetForegroundWindow(hwnd as _);
                }
                true
            }
            None => false,
        }
    }

    /// 隐藏主窗口（关闭按钮 → 驻留托盘）。返回是否成功找到并隐藏了窗口。
    pub fn hide_main_window() -> bool {
        match find_main_hwnd() {
            Some(hwnd) => {
                unsafe {
                    ShowWindow(hwnd as _, SW_HIDE);
                }
                true
            }
            None => false,
        }
    }
}

// macOS / Linux：M0 切片仅验证 Windows，先占位（不跨进程互斥）。
// M2 补 macOS：flock 锁文件 + `open -a` / NSRunningApplication 唤起。
#[cfg(not(windows))]
mod imp {
    pub fn acquire_or_focus_existing() -> bool {
        true
    }

    pub fn focus_main_window() -> bool {
        false
    }

    pub fn hide_main_window() -> bool {
        false
    }
}

pub use imp::{acquire_or_focus_existing, focus_main_window, hide_main_window};
