//! 平台相关小工具：用系统默认程序打开外链。
//!
//! 仅允许 http(s)（经 `watt_service::update::validate_external_url` 校验），
//! 与 Tauri 壳的 `open_external` 命令语义一致（WebView 内直接跳转会把界面导航走）。

use watt_service::update::validate_external_url;

/// 校验协议后交给系统默认浏览器打开链接
pub fn open_external(url: &str) -> Result<(), String> {
    validate_external_url(url)?;
    open_url(url)
}

#[cfg(target_os = "windows")]
fn open_url(url: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    let op = wide("open");
    let file = wide(url);
    // SAFETY: 两个字符串缓冲区在本调用期间存活且以 NUL 结尾；hwnd/参数/目录传 NULL 表示默认。
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 返回值 > 32 表示成功（<= 32 为历史错误码）
    if result as isize > 32 {
        Ok(())
    } else {
        Err(format!("无法打开链接（ShellExecuteW 返回 {}）", result as isize))
    }
}

#[cfg(target_os = "macos")]
fn open_url(url: &str) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("无法打开链接: {e}"))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn open_url(url: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("无法打开链接: {e}"))
}
