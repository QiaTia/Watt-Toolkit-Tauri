//! 更新包平台安装。
//!
//! - Windows：NSIS `.exe`（静默 `/S /UPDATE /ARGS ...`）或 MSI（`msiexec /quiet`）；
//!   安装器启动后由宿主立即退出（`UpdateAction::ExitForInstaller`），由安装器接管替换。
//!   静默升级完成后不自动拉起主程序：主程序清单为 `requireAdministrator`，由 user 级
//!   安装器拉起会弹 UAC 并留下提权进程；用户从快捷方式主动启动时再按需提权。
//! - macOS：`.app.tar.gz` 解压后替换当前 `.app`（无权限时走 AppleScript 管理员授权），
//!   返回 `UpdateAction::Relaunch` 由宿主重启。
//! - 其他平台（D2 不做 Linux）：返回不支持错误。

use super::UpdateAction;

#[cfg(windows)]
pub(super) fn install_package(bytes: &[u8], version: &str) -> Result<UpdateAction, String> {
    windows_impl::install(bytes, version)
}

#[cfg(target_os = "macos")]
pub(super) fn install_package(bytes: &[u8], version: &str) -> Result<UpdateAction, String> {
    macos_impl::install(bytes, version)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn install_package(_bytes: &[u8], _version: &str) -> Result<UpdateAction, String> {
    Err("当前平台暂不支持自动更新安装（D2：Linux 不做）".to_string())
}

#[cfg(windows)]
mod windows_impl {
    use super::UpdateAction;
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum InstallerKind {
        Nsis,
        Msi,
    }

    const MSI_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

    /// 按文件头识别安装器类型（Tauri CI 产出的 NSIS `.exe` / MSI）
    fn classify(bytes: &[u8]) -> Result<InstallerKind, String> {
        if bytes.starts_with(b"MZ") {
            Ok(InstallerKind::Nsis)
        } else if bytes.starts_with(&MSI_MAGIC) {
            Ok(InstallerKind::Msi)
        } else {
            Err("不支持的更新包格式（需要 NSIS .exe 或 .msi）".to_string())
        }
    }

    pub(super) fn install(bytes: &[u8], version: &str) -> Result<UpdateAction, String> {
        let kind = classify(bytes)?;
        let path = write_temp_installer(bytes, version, kind)?;
        let current_args: Vec<OsString> = std::env::args_os().skip(1).collect();
        let (file, params) = match kind {
            InstallerKind::Nsis => (path, nsis_parameters(&current_args)),
            InstallerKind::Msi => (msiexec_path(), msi_parameters(&path, &current_args)),
        };
        shell_execute(&file, &params)?;
        Ok(UpdateAction::ExitForInstaller)
    }

    fn write_temp_installer(
        bytes: &[u8],
        version: &str,
        kind: InstallerKind,
    ) -> Result<PathBuf, String> {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!(
            "WattToolkit-{}-updater-{}",
            version,
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新临时目录失败: {e}"))?;
        let name = match kind {
            InstallerKind::Nsis => format!("WattToolkit_{version}_setup.exe"),
            InstallerKind::Msi => format!("WattToolkit_{version}.msi"),
        };
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path).map_err(|e| format!("写入更新包失败: {e}"))?;
        file.write_all(bytes)
            .map_err(|e| format!("写入更新包失败: {e}"))?;
        file.flush().map_err(|e| format!("写入更新包失败: {e}"))?;
        Ok(path)
    }

    fn msiexec_path() -> PathBuf {
        match std::env::var_os("SystemRoot") {
            Some(root) => PathBuf::from(root).join("System32").join("msiexec.exe"),
            None => PathBuf::from("msiexec.exe"),
        }
    }

    /// 与 Tauri updater（`installMode: quiet`）兼容的 NSIS 参数：
    /// `/S` 静默、`/UPDATE` 更新安装、`/ARGS <当前参数>` 透传启动参数。
    /// 不再传 `/R`：避免 user 级安装器启动 `requireAdministrator` 主程序弹 UAC。
    fn nsis_parameters(current_args: &[OsString]) -> String {
        let mut parts: Vec<String> = vec![
            "/S".to_string(),
            "/UPDATE".to_string(),
            "/ARGS".to_string(),
        ];
        parts.extend(current_args.iter().map(|a| escape_nsis_arg(a)));
        parts.join(" ")
    }

    /// 转义传给 NSIS 安装器的参数（移植自 Tauri，额外转义 `/` 避免被当作 NSIS 开关）。
    fn escape_nsis_arg(arg: &OsStr) -> String {
        use std::os::windows::ffi::OsStrExt;

        let quote = arg
            .as_encoded_bytes()
            .iter()
            .any(|c| *c == b' ' || *c == b'\t' || *c == b'/')
            || arg.is_empty();
        let mut cmd: Vec<u16> = Vec::new();
        if quote {
            cmd.push('"' as u16);
        }
        let mut backslashes = 0usize;
        for x in arg.encode_wide() {
            if x == '\\' as u16 {
                backslashes += 1;
            } else {
                if x == '"' as u16 {
                    // 内部引号前补齐 2n+1 个反斜杠
                    cmd.extend((0..=backslashes).map(|_| '\\' as u16));
                }
                backslashes = 0;
            }
            cmd.push(x);
        }
        if quote {
            // 结尾引号前补齐 2n 个反斜杠
            cmd.extend((0..backslashes).map(|_| '\\' as u16));
            cmd.push('"' as u16);
        }
        String::from_utf16_lossy(&cmd)
    }

    fn msi_parameters(path: &Path, current_args: &[OsString]) -> String {
        let escaped_args = current_args
            .iter()
            .map(|arg| escape_msi_property_arg(arg.as_os_str()))
            .collect::<Vec<_>>()
            .join(" ");
        let path = path.to_string_lossy();
        format!(
            "/i \"{path}\" /quiet /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS=\"{escaped_args}\""
        )
    }

    /// MSI 属性里嵌套引号的转义（移植自 Tauri）。
    fn escape_msi_property_arg(arg: &OsStr) -> String {
        let mut arg = arg.to_string_lossy().to_string();
        if arg.is_empty() {
            return "\"\"\"\"".to_string();
        } else if !arg.contains(' ') && !arg.contains('"') {
            return arg;
        }
        if arg.contains('"') {
            arg = arg.replace('"', "\"\"\"\"\"\"");
        }
        if arg.starts_with('-') {
            if let Some((a1, a2)) = arg.split_once('=') {
                format!("{a1}=\"\"{a2}\"\"")
            } else {
                format!("\"\"{arg}\"\"")
            }
        } else {
            format!("\"\"{arg}\"\"")
        }
    }

    /// ShellExecuteW("open") 启动安装器：安装器带 requireAdministrator 清单时会自动触发 UAC，
    /// 普通 CreateProcess 会因 ERROR_ELEVATION_REQUIRED 失败。
    fn shell_execute(file: &Path, params: &str) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;

        let wide = |s: &OsStr| -> Vec<u16> { s.encode_wide().chain(std::iter::once(0)).collect() };
        let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let file_w = wide(file.as_os_str());
        let params_w: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: 所有字符串均为以 NUL 结尾的 UTF-16 缓冲，生命周期覆盖调用。
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file_w.as_ptr(),
                params_w.as_ptr(),
                std::ptr::null(),
                SW_SHOW,
            )
        } as isize;
        if result <= 32 {
            return Err(format!(
                "启动更新安装器失败（ShellExecuteW 返回 {result}，可能取消了管理员授权）"
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn classifies_installer_headers() {
            assert_eq!(classify(b"MZ\x90\x00").unwrap(), InstallerKind::Nsis);
            assert_eq!(classify(&MSI_MAGIC).unwrap(), InstallerKind::Msi);
            assert!(classify(b"PK\x03\x04").is_err());
            assert!(classify(b"not an installer").is_err());
        }

        #[test]
        fn nsis_args_follow_tauri_quiet_contract() {
            let params = nsis_parameters(&[
                OsString::from("--flag"),
                OsString::from("/slash"),
                OsString::from("C:\\Program Files\\x"),
            ]);
            assert!(params.starts_with("/S /UPDATE /ARGS "), "参数: {params}");
            assert!(
                !params.split_whitespace().any(|p| p == "/R"),
                "不应由安装器自动重启: {params}"
            );
            assert!(params.contains(" --flag "), "普通参数不加引号: {params}");
            assert!(
                params.contains("\"/slash\""),
                "含 / 的参数应加引号: {params}"
            );
            assert!(
                params.contains("\"C:\\Program Files\\x\""),
                "含空格的参数应加引号: {params}"
            );
            assert_eq!(nsis_parameters(&[]), "/S /UPDATE /ARGS");
        }

        #[test]
        fn msi_args_quote_path_and_preserve_launch_args() {
            let params = msi_parameters(
                Path::new("C:\\Temp\\w t.msi"),
                &[OsString::from("--flag"), OsString::from("a b")],
            );
            assert_eq!(
                params,
                "/i \"C:\\Temp\\w t.msi\" /quiet /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS=\"--flag \"\"a b\"\"\""
            );
            assert_eq!(escape_msi_property_arg(OsStr::new("")), "\"\"\"\"");
            assert_eq!(escape_msi_property_arg(OsStr::new("plain")), "plain");
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use super::UpdateAction;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub(super) fn install(bytes: &[u8], version: &str) -> Result<UpdateAction, String> {
        let tmp_root = std::env::temp_dir();
        let archive = tmp_root.join(format!(
            "WattToolkit-{version}-update-{}.tar.gz",
            std::process::id()
        ));
        let extract_dir = tmp_root.join(format!(
            "WattToolkit-{version}-extract-{}",
            std::process::id()
        ));
        std::fs::write(&archive, bytes).map_err(|e| format!("写入更新包失败: {e}"))?;
        let _ = std::fs::remove_dir_all(&extract_dir);
        std::fs::create_dir_all(&extract_dir).map_err(|e| format!("创建更新临时目录失败: {e}"))?;

        let status = Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map_err(|e| format!("解压更新包失败: {e}"))?;
        if !status.success() {
            let _ = std::fs::remove_dir_all(&extract_dir);
            return Err(format!("解压更新包失败（tar 退出码 {:?}）", status.code()));
        }

        let new_app = match find_app_bundle(&extract_dir) {
            Ok(path) => path,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&extract_dir);
                return Err(e);
            }
        };
        let current_app = current_app_bundle()?;
        let result = replace_bundle(&new_app, &current_app);
        let _ = std::fs::remove_dir_all(&extract_dir);
        let _ = std::fs::remove_file(&archive);
        result.map(|()| UpdateAction::Relaunch)
    }

    fn find_app_bundle(dir: &Path) -> Result<PathBuf, String> {
        let entries = std::fs::read_dir(dir).map_err(|e| format!("读取解压目录失败: {e}"))?;
        for entry in entries {
            let path = entry.map_err(|e| format!("读取解压目录失败: {e}"))?.path();
            if path.is_dir() && path.extension().and_then(|e| e.to_str()) == Some("app") {
                return Ok(path);
            }
        }
        Err("更新包中未找到 .app 应用包".to_string())
    }

    fn current_app_bundle() -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位应用路径: {e}"))?;
        let mut cur = exe.as_path();
        loop {
            if cur.extension().and_then(|e| e.to_str()) == Some("app") {
                return Ok(cur.to_path_buf());
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        Err("当前不是 .app 应用包，无法自动更新".to_string())
    }

    fn replace_bundle(new_app: &Path, current: &Path) -> Result<(), String> {
        let parent = current
            .parent()
            .ok_or_else(|| "无法定位应用安装目录".to_string())?;
        let file_name = current
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Watt Toolkit.app");
        let backup = parent.join(format!(".{file_name}.backup-{}", std::process::id()));

        let _ = std::fs::remove_dir_all(&backup);
        match std::fs::rename(current, &backup) {
            Ok(()) => {
                if let Err(e) = std::fs::rename(new_app, current) {
                    let _ = std::fs::rename(&backup, current);
                    if e.kind() == std::io::ErrorKind::PermissionDenied {
                        return replace_with_admin(new_app, current);
                    }
                    return Err(format!("替换应用失败: {e}"));
                }
                let _ = std::fs::remove_dir_all(&backup);
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                replace_with_admin(new_app, current)
            }
            Err(e) => Err(format!("替换应用失败: {e}")),
        }
    }

    /// /Applications 归 root 所有：用 AppleScript 弹管理员授权框，再以管理员权限原子替换
    /// （先备份当前包，新的移入失败则还原，避免留下半截安装）。
    fn replace_with_admin(new_app: &Path, current: &Path) -> Result<(), String> {
        let parent = current
            .parent()
            .ok_or_else(|| "无法定位应用安装目录".to_string())?;
        let file_name = current
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Watt Toolkit.app");
        let backup = parent.join(format!(".{file_name}.backup-{}", std::process::id()));
        let q_cur = crate::update::posix_quote(&current.to_string_lossy());
        let q_new = crate::update::posix_quote(&new_app.to_string_lossy());
        let q_bak = crate::update::posix_quote(&backup.to_string_lossy());
        let shell = format!(
            "mv {q_cur} {q_bak} && (mv {q_new} {q_cur} || (mv {q_bak} {q_cur}; exit 1)) && rm -rf {q_bak}"
        );
        let script = format!(
            "do shell script \"{}\" with administrator privileges",
            shell.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let status = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(&script)
            .status()
            .map_err(|e| format!("启动管理员授权失败: {e}"))?;
        if !status.success() {
            return Err("未获得管理员授权或替换应用失败".to_string());
        }
        Ok(())
    }
}
