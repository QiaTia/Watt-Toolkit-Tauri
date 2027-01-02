//! 系统代理设置（对齐 WindowsPlatformServiceImpl.SystemProxy）。
//!
//! Windows：HKCU 注册表写入（无需管理员权限）+ InternetSetOption 通知系统刷新。
//! - 系统代理：ProxyEnable / ProxyServer / ProxyOverride
//! - PAC：AutoConfigURL
//!
//! Linux：`gsettings`（GNOME/dconf 系）。逐键执行并校验退出码——拼接整段 shell
//! 一次执行且永远返回成功会让用户误以为设置生效。
//!
//! 其余平台（含 KDE 等非 GNOME 桌面）：返回明确的「不支持」错误，不静默成功。

/// 排除代理地址（对齐 IPlatformService.GetNoProxyHostName：内网段 + 官方 API）
pub fn no_proxy_host_names() -> Vec<String> {
    let mut names: Vec<String> = [
        "10.*",
        "172.16.*",
        "172.17.*",
        "172.18.*",
        "172.19.*",
        "172.20.*",
        "172.21.*",
        "172.22.*",
        "172.23.*",
        "172.24.*",
        "172.25.*",
        "172.26.*",
        "172.27.*",
        "172.28.*",
        "172.29.*",
        "172.30.*",
        "172.31.*",
        "192.168.*",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // 官方 API 域名（避免加速服务自身请求被代理拦截）
    names.push("api.steampp.net".into());
    names.push("shop-api.steampp.net".into());
    names
}

/// 设置/取消系统代理（Windows：注册表 + 通知）
///
/// `enable=true` 时 `ip:port` 为本地正向代理地址
pub fn set_system_proxy(enable: bool, ip: &str, port: u16) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
        };

        // 启用前先快照当前系统代理（只快照一次）；停止时按快照还原，
        // 避免覆盖用户原有的公司代理 / PAC 配置。
        if enable {
            win_backup::capture()?;
        } else if win_backup::restore()? {
            return Ok(());
        }

        const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        unsafe {
            let subkey = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            // 打开（不存在则创建），请求 RW 权限
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            );
            if status != 0 {
                return Err(format!("打开注册表失败: {status:#x}"));
            }

            macro_rules! set_dword {
                ($name:expr, $value:expr) => {{
                    let name = to_wide($name);
                    let v: u32 = $value;
                    let st = RegSetValueExW(
                        hkey,
                        name.as_ptr(),
                        0,
                        REG_DWORD,
                        &v as *const u32 as *const u8,
                        std::mem::size_of::<u32>() as u32,
                    );
                    if st != 0 {
                        RegCloseKey(hkey);
                        return Err(format!("写入 {} 失败: {st:#x}", $name));
                    }
                }};
            }

            macro_rules! set_string {
                ($name:expr, $value:expr) => {{
                    let name = to_wide($name);
                    let wide = to_wide($value);
                    let st = RegSetValueExW(
                        hkey,
                        name.as_ptr(),
                        0,
                        REG_SZ,
                        wide.as_ptr() as *const u8,
                        (wide.len() * 2) as u32,
                    );
                    if st != 0 {
                        RegCloseKey(hkey);
                        return Err(format!("写入 {} 失败: {st:#x}", $name));
                    }
                }};
            }

            if enable {
                set_dword!("ProxyEnable", 1);
                set_string!("ProxyServer", &format!("{ip}:{port}"));
                set_string!("ProxyOverride", &no_proxy_host_names().join(";"));
            } else {
                // 取消：恢复 ProxyEnable=0（保留用户原有 ProxyServer/Override 以便还原）
                set_dword!("ProxyEnable", 0);
            }

            RegCloseKey(hkey);
        }

        // 全局键只是兼容视图；WinINET 权威存储（per-connection 二进制）必须
        // 同步，否则运行中应用回写旧内存态会让「已停止」的代理在重启后复活
        sync_per_connection_from_global()?;
        notify_settings_changed();
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_system_proxy(enable, ip, port)
    }
    #[cfg(target_os = "linux")]
    {
        linux::set_system_proxy(enable, ip, port)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (enable, ip, port);
        Err("当前平台暂不支持系统代理模式设置".into())
    }
}

/// 设置/取消 PAC 系统代理（Windows：AutoConfigURL）
pub fn set_system_pac(enable: bool, pac_url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
        };

        // 与 System 模式共用同一份快照：PAC 与 Web 代理的原值一起保存/还原
        if enable {
            win_backup::capture()?;
        } else if win_backup::restore()? {
            return Ok(());
        }

        const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        unsafe {
            let subkey = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            );
            if status != 0 {
                return Err(format!("打开注册表失败: {status:#x}"));
            }

            let name = to_wide("AutoConfigURL");
            let value = if enable {
                pac_url.to_string()
            } else {
                String::new()
            };
            let wide = to_wide(&value);
            let st = RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr() as *const u8,
                (wide.len() * 2) as u32,
            );
            RegCloseKey(hkey);
            if st != 0 {
                return Err(format!("写入 AutoConfigURL 失败: {st:#x}"));
            }
        }

        // 同上：AutoConfigURL 的权威存储在 per-connection 二进制，需原子同步
        sync_per_connection_from_global()?;
        notify_settings_changed();
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_system_pac(enable, pac_url)
    }
    #[cfg(target_os = "linux")]
    {
        linux::set_system_pac(enable, pac_url)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (enable, pac_url);
        Err("当前平台暂不支持 PAC 代理模式设置".into())
    }
}

/// 读取当前系统代理状态（供 UI 诊断；Windows）
pub fn get_system_proxy_status() -> (bool, Option<String>, Option<String>) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            REG_EXPAND_SZ, REG_SZ,
        };

        const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        unsafe {
            let subkey = to_wide(SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            let status = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey);
            if status != 0 {
                return (false, None, None);
            }

            let mut proxy_enable: u32 = 0;
            let mut size = std::mem::size_of::<u32>() as u32;
            RegQueryValueExW(
                hkey,
                to_wide("ProxyEnable").as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut proxy_enable as *mut u32 as *mut u8,
                &mut size,
            );

            let read_string = |name: &str| -> Option<String> {
                let name_w = to_wide(name);
                let mut ty = 0u32;
                let mut len = 0u32;
                let st = RegQueryValueExW(
                    hkey,
                    name_w.as_ptr(),
                    std::ptr::null(),
                    &mut ty,
                    std::ptr::null_mut(),
                    &mut len,
                );
                // ProxyServer / ProxyOverride / AutoConfigURL 也可能被写成
                // REG_EXPAND_SZ（组策略 / 用户手改），状态读取同样要认。
                if st != 0
                    || (ty != REG_SZ && ty != REG_EXPAND_SZ)
                    || len == 0
                    || !len.is_multiple_of(2)
                    || len > 2048
                {
                    return None;
                }
                let mut buf = vec![0u16; (len / 2) as usize];
                if RegQueryValueExW(
                    hkey,
                    name_w.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    buf.as_mut_ptr() as *mut u8,
                    &mut len,
                ) != 0
                {
                    return None;
                }
                // 截断 NUL
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Some(String::from_utf16_lossy(&buf[..end]))
            };

            let server = read_string("ProxyServer");
            let auto_config = read_string("AutoConfigURL");
            RegCloseKey(hkey);
            (proxy_enable != 0, server, auto_config)
        }
    }
    #[cfg(target_os = "macos")]
    {
        macos::get_system_proxy_status()
    }
    #[cfg(target_os = "linux")]
    {
        linux::get_system_proxy_status()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        (false, None, None)
    }
}

/// macOS 系统代理快照的落盘位置（启动时由应用壳注入）。
///
/// Windows 把快照放在注册表；macOS 没有等价的白名单键，改为数据目录下的
/// JSON 文件。未注入路径时快照不落盘，停用时退化为「关闭代理」（旧行为）。
static SNAPSHOT_PATH: std::sync::OnceLock<std::sync::Mutex<Option<std::path::PathBuf>>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
fn configured_snapshot_path() -> Option<std::path::PathBuf> {
    SNAPSHOT_PATH
        .get()
        .and_then(|m| m.lock().ok().and_then(|g| g.clone()))
}

/// 配置 macOS 系统代理快照文件路径（应用启动时调用；其他平台忽略）。
pub fn set_system_proxy_snapshot_path(path: Option<std::path::PathBuf>) {
    let cell = SNAPSHOT_PATH.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = path;
    }
}

/// 启用系统代理失败后是否应执行回滚。
///
/// 只有快照已建立时才允许回滚，否则会把用户原有代理关掉（Windows 注册表 /
/// macOS JSON 快照同理）；Linux 无实际写入，保持原行为。
pub fn should_rollback_proxy_on_failure() -> bool {
    #[cfg(target_os = "windows")]
    {
        win_backup::has_backup()
    }
    #[cfg(target_os = "macos")]
    {
        macos::snapshot_exists()
    }
    #[cfg(target_os = "linux")]
    {
        // 未做快照：失败时只可能残留「端点已写、mode 仍是原值」的中间态，
        // 此时切 mode=none 反而会关掉用户原有的手动代理。
        false
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        true
    }
}

/// 丢弃陈旧快照：当前系统代理已不归本引擎所有时调用，避免下次 stop 用旧值
/// 覆盖用户后来手动修改的代理设置。
pub fn discard_stale_proxy_backup() {
    #[cfg(target_os = "windows")]
    {
        if win_backup::has_backup() {
            win_backup::discard_backup();
        }
    }
    #[cfg(target_os = "macos")]
    {
        macos::discard_snapshot();
    }
}

/// 通知系统代理设置变更（InternetSetOption：SETTINGS_CHANGED + REFRESH）
#[cfg(target_os = "windows")]
fn notify_settings_changed() {
    use windows_sys::Win32::Networking::WinInet::{
        InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };

    unsafe {
        let _ = InternetSetOptionW(
            std::ptr::null(),
            INTERNET_OPTION_SETTINGS_CHANGED,
            std::ptr::null(),
            0,
        );
        let _ = InternetSetOptionW(
            std::ptr::null(),
            INTERNET_OPTION_REFRESH,
            std::ptr::null(),
            0,
        );
    }
}

/// ——— WinINET per-connection 同步（修复「停止加速后死代理残留」缺陷） ———
///
/// 背景（2027-01-02 实机确认）：旧实现只写全局键（ProxyEnable / ProxyServer /
/// AutoConfigURL）再广播 SETTINGS_CHANGED，但 WinINET 的**权威存储**是
/// `HKCU\...\Connections\DefaultConnectionSettings` 二进制，而运行中的应用
/// （各进程自己的 wininet 内存态）可能把「启用期间的旧状态」回写该二进制。
/// 结果：全局键已还原、二进制却残留「代理启用 + 127.0.0.1:26501 + PAC URL」，
/// 用户重启电脑后所有走系统代理的应用（Chromium/Electron）仍连死代理
/// （ECONNREFUSED 127.0.0.1:26501）。
///
/// 正解：写完全局键后调 `INTERNET_OPTION_PER_CONNECTION_OPTION`（LAN 连接，
/// pszConnection=NULL）原子更新二进制 + 内存态，再广播刷新。
#[cfg(target_os = "windows")]
fn sync_per_connection_from_global() -> Result<(), String> {
    win_per_conn::sync_from_global()
}

#[cfg(target_os = "windows")]
mod win_per_conn {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Networking::WinInet::{
        InternetQueryOptionW, InternetSetOptionW, INTERNET_OPTION_PER_CONNECTION_OPTION,
        INTERNET_PER_CONN_AUTOCONFIG_URL, INTERNET_PER_CONN_FLAGS,
        INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW,
        INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_BYPASS,
        INTERNET_PER_CONN_PROXY_SERVER, PROXY_TYPE_AUTO_DETECT, PROXY_TYPE_AUTO_PROXY_URL,
        PROXY_TYPE_DIRECT, PROXY_TYPE_PROXY,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        REG_EXPAND_SZ, REG_SZ,
    };

    const SETTINGS_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    /// flags 计算纯函数：跟随全局键状态；保留既有「自动检测设置」位，
    /// 避免静默改变用户在 Windows 设置面板里的开关。
    fn compute_flags(proxy_enable: bool, has_pac: bool, current: u32) -> u32 {
        let mut flags = PROXY_TYPE_DIRECT;
        if proxy_enable {
            flags |= PROXY_TYPE_PROXY;
        }
        if has_pac {
            flags |= PROXY_TYPE_AUTO_PROXY_URL;
        }
        flags | (current & PROXY_TYPE_AUTO_DETECT)
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 读取全局键快照（ProxyEnable / ProxyServer / ProxyOverride / AutoConfigURL）
    fn read_global() -> (bool, Option<String>, Option<String>, Option<String>) {
        // 注册表 API 一律要求 NUL 结尾字符串（与外层 to_wide 不同）
        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }
        unsafe {
            let subkey = to_wide(SETTINGS_SUBKEY);
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return (false, None, None, None);
            }
            let read_dword = |name: &str| -> Option<u32> {
                let mut v: u32 = 0;
                let mut size = std::mem::size_of::<u32>() as u32;
                let st = RegQueryValueExW(
                    hkey,
                    to_wide(name).as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut v as *mut u32 as *mut u8,
                    &mut size,
                );
                (st == 0 && size == 4).then_some(v)
            };
            let read_string = |name: &str| -> Option<String> {
                let mut ty: u32 = 0;
                let mut len: u32 = 0;
                let st = RegQueryValueExW(
                    hkey,
                    to_wide(name).as_ptr(),
                    std::ptr::null(),
                    &mut ty,
                    std::ptr::null_mut(),
                    &mut len,
                );
                if st != 0
                    || (ty != REG_SZ && ty != REG_EXPAND_SZ)
                    || len == 0
                    || len > 8192
                    || len % 2 != 0
                {
                    return None;
                }
                let mut buf = vec![0u16; (len / 2) as usize];
                let st = RegQueryValueExW(
                    hkey,
                    to_wide(name).as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    buf.as_mut_ptr() as *mut u8,
                    &mut len,
                );
                if st != 0 {
                    return None;
                }
                buf.truncate(len as usize / 2);
                let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                let text = String::from_utf16_lossy(&buf[..end]);
                (!text.is_empty()).then_some(text)
            };
            let proxy_enable = read_dword("ProxyEnable").unwrap_or(0) == 1;
            let server = read_string("ProxyServer");
            let bypass = read_string("ProxyOverride");
            let pac = read_string("AutoConfigURL");
            RegCloseKey(hkey);
            (proxy_enable, server, bypass, pac)
        }
    }

    /// 查询当前 LAN 连接 flags（保留 AUTO_DETECT 位用）；失败返回 0
    pub fn query_current_flags() -> u32 {
        let mut option = INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: 0 },
        };
        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            pszConnection: std::ptr::null_mut(),
            dwOptionCount: 1,
            dwOptionError: 0,
            pOptions: &mut option,
        };
        let mut size = std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32;
        let ok = unsafe {
            InternetQueryOptionW(
                std::ptr::null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                &mut list as *mut _ as *mut core::ffi::c_void,
                &mut size,
            )
        };
        if ok != 0 {
            unsafe { option.Value.dwValue }
        } else {
            0
        }
    }

    /// 按全局键状态原子更新 LAN 连接（pszConnection=NULL）：
    /// 二进制 + 内存 + 生效一次完成，杜绝「全局键已清、二进制残留」的失步。
    pub fn sync_from_global() -> Result<(), String> {
        let (proxy_enable, server, bypass, pac) = read_global();
        let current = query_current_flags();
        let flags = compute_flags(proxy_enable, pac.is_some(), current);

        // keep 保活 pszValue 指向的缓冲，必须覆盖 InternetSetOptionW 调用期
        let mut keep: Vec<Vec<u16>> = Vec::new();
        let mut options: Vec<INTERNET_PER_CONN_OPTIONW> = Vec::with_capacity(4);
        options.push(INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags },
        });
        if proxy_enable {
            if let Some(addr) = &server {
                keep.push(to_wide_z(addr));
                options.push(INTERNET_PER_CONN_OPTIONW {
                    dwOption: INTERNET_PER_CONN_PROXY_SERVER,
                    Value: INTERNET_PER_CONN_OPTIONW_0 {
                        pszValue: keep.last_mut().unwrap().as_mut_ptr(),
                    },
                });
            }
            if let Some(list) = &bypass {
                keep.push(to_wide_z(list));
                options.push(INTERNET_PER_CONN_OPTIONW {
                    dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
                    Value: INTERNET_PER_CONN_OPTIONW_0 {
                        pszValue: keep.last_mut().unwrap().as_mut_ptr(),
                    },
                });
            }
        }
        if let Some(url) = &pac {
            keep.push(to_wide_z(url));
            options.push(INTERNET_PER_CONN_OPTIONW {
                dwOption: INTERNET_PER_CONN_AUTOCONFIG_URL,
                Value: INTERNET_PER_CONN_OPTIONW_0 {
                    pszValue: keep.last_mut().unwrap().as_mut_ptr(),
                },
            });
        }

        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            pszConnection: std::ptr::null_mut(),
            dwOptionCount: options.len() as u32,
            dwOptionError: 0,
            pOptions: options.as_mut_ptr(),
        };
        let ok = unsafe {
            InternetSetOptionW(
                std::ptr::null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                &mut list as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("per-connection 代理同步失败: {err:#x}"));
        }
        super::notify_settings_changed();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn compute_flags_follows_global_state() {
            // 干净停用 → 仅 DIRECT（保留 AUTO_DETECT 位）
            assert_eq!(compute_flags(false, false, 0), PROXY_TYPE_DIRECT);
            // 用户原本开了「自动检测设置」→ 保留
            assert_eq!(
                compute_flags(false, false, PROXY_TYPE_AUTO_DETECT),
                PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_DETECT
            );
            // System 模式启用
            assert_eq!(
                compute_flags(true, false, 0),
                PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY
            );
            // PAC 模式启用
            assert_eq!(
                compute_flags(false, true, 0),
                PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL
            );
            // 二者并存（System 模式启用且用户原有 PAC）
            assert_eq!(
                compute_flags(true, true, 0),
                PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY | PROXY_TYPE_AUTO_PROXY_URL
            );
        }
    }
}

/// macOS networksetup / route 输出解析（纯函数，跨平台单测覆盖）
///
/// 非 macOS 编译时唯一消费者（`macos` 模块）被 cfg 掉，此处静默 dead_code。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod netparse {
    /// 可设置代理的服务：硬件类设备（en* / bridge*），排除 VPN 隧道（utun*）
    pub fn is_proxy_capable(device: &str) -> bool {
        device.starts_with("en") || device.starts_with("bridge")
    }

    /// 解析 `networksetup -listnetworkserviceorder` 输出为 (服务名, Device) 列表。
    ///
    /// 启用中的服务形如：
    /// ```text
    /// (1) Wi-Fi
    /// (Hardware Port: Wi-Fi, Device: en0)
    /// ```
    /// 禁用段（`(*) Disabled Services: ...`）只有名字行、无 Hardware Port 伴随，自然忽略。
    pub fn parse_service_list(text: &str) -> Vec<(String, String)> {
        let mut services = Vec::new();
        let mut pending: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(inner) = line.strip_prefix("(Hardware Port:") {
                let inner = inner.trim_end_matches(')');
                let mut device = String::new();
                for part in inner.split(',') {
                    if let Some(v) = part.trim().strip_prefix("Device:") {
                        device = v.trim().to_string();
                    }
                }
                if let Some(name) = pending.take() {
                    services.push((name, device));
                }
            } else if let Some(rest) = line.strip_prefix('(') {
                if let Some(idx) = rest.find(") ") {
                    pending = Some(rest[idx + 2..].trim().to_string());
                }
            }
        }
        services
    }

    /// 解析 `route -n get default` 输出中的 `interface:` 行
    pub fn parse_route_interface(text: &str) -> Option<String> {
        text.lines()
            .map(|l| l.trim())
            .find_map(|l| l.strip_prefix("interface:").map(|v| v.trim().to_string()))
    }

    /// 从服务列表 + 默认路由设备解析目标服务集合（VPN/多活动服务兜底策略，纯函数）
    pub fn resolve_from(
        services: &[(String, String)],
        default_dev: &Option<String>,
    ) -> Vec<String> {
        if let Some(dev) = default_dev {
            if let Some((name, _)) = services
                .iter()
                .find(|(_, d)| d == dev && is_proxy_capable(d))
            {
                return vec![name.clone()];
            }
        }
        services
            .iter()
            .filter(|(_, d)| is_proxy_capable(d))
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// 解析 "Key: value" 行（如 `Enabled: Yes` / `Server: 127.0.0.1` / `Port: 26501`）
    pub fn parse_field(text: &str, key: &str) -> Option<String> {
        text.lines().find_map(|l| {
            let l = l.trim();
            l.strip_prefix(key).and_then(|rest| {
                let v = rest.trim().trim_start_matches(':').trim();
                (!v.is_empty()).then(|| v.to_string())
            })
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const LIST_OUTPUT: &str = "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n(2) Ethernet\n(Hardware Port: Ethernet, Device: en1)\n\n(3) Thunderbolt Bridge\n(Hardware Port: Thunderbolt Bridge, Device: bridge0)\n\n(4) My VPN\n(Hardware Port: L2TP, Device: )\n\n(*) Disabled Services: iPhone USB\n";

        #[test]
        fn parse_service_list_basic() {
            let services = parse_service_list(LIST_OUTPUT);
            assert_eq!(services.len(), 4);
            assert_eq!(services[0], ("Wi-Fi".to_string(), "en0".to_string()));
            assert_eq!(services[1], ("Ethernet".to_string(), "en1".to_string()));
            assert_eq!(
                services[2],
                ("Thunderbolt Bridge".to_string(), "bridge0".to_string())
            );
            assert_eq!(services[3], ("My VPN".to_string(), String::new()));
        }

        #[test]
        fn parse_service_list_localized_name() {
            let out = "(1) 无线局域网\n(Hardware Port: Wi-Fi, Device: en0)\n";
            let services = parse_service_list(out);
            assert_eq!(services[0].0, "无线局域网");
            assert_eq!(services[0].1, "en0");
        }

        #[test]
        fn parse_service_list_ignores_disabled_section() {
            let out = "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n(*) Disabled Services: Display Ethernet\n";
            assert_eq!(parse_service_list(out).len(), 1);
        }

        #[test]
        fn proxy_capable_device() {
            assert!(is_proxy_capable("en0"));
            assert!(is_proxy_capable("bridge0"));
            assert!(!is_proxy_capable("utun3"));
            assert!(!is_proxy_capable(""));
        }

        #[test]
        fn parse_route_interface_ok() {
            let out = "   route to: default\n destination: default\n       gateway: 192.168.1.1\n  interface: en0\n";
            assert_eq!(parse_route_interface(out).as_deref(), Some("en0"));
            assert_eq!(parse_route_interface("garbage"), None);
        }

        #[test]
        fn parse_field_ok() {
            let t = "Enabled: Yes\nServer: 127.0.0.1\nPort: 26501\n";
            assert_eq!(parse_field(t, "Enabled").as_deref(), Some("Yes"));
            assert_eq!(parse_field(t, "Port").as_deref(), Some("26501"));
            assert_eq!(parse_field(t, "Missing"), None);
        }

        #[test]
        fn resolve_prefers_default_route_service() {
            let services = parse_service_list(LIST_OUTPUT);
            let resolved = resolve_from(&services, &Some("en0".to_string()));
            assert_eq!(resolved, vec!["Wi-Fi".to_string()]);
        }

        #[test]
        fn resolve_falls_back_to_all_hardware_when_vpn_default() {
            let services = parse_service_list(LIST_OUTPUT);
            let resolved = resolve_from(&services, &Some("utun3".to_string()));
            assert_eq!(
                resolved,
                vec![
                    "Wi-Fi".to_string(),
                    "Ethernet".to_string(),
                    "Thunderbolt Bridge".to_string()
                ]
            );
        }

        #[test]
        fn resolve_falls_back_when_no_route() {
            let services = parse_service_list(LIST_OUTPUT);
            let resolved = resolve_from(&services, &None);
            assert_eq!(resolved.len(), 3);
        }
    }
}

/// Linux 实现：`gsettings`（GNOME/dconf）。
///
/// 与上游 3.2.0 一致的两点关键行为：
/// 1. **逐键执行并校验退出码**——旧实现把多条命令拼成一段 shell 一次执行且
///    永远返回成功，用户以为设置生效其实没有；
/// 2. **端点先写、`mode` 最后切**——避免「模式已改 manual、端点还是空」的中间态，
///    那个窗口里浏览器会连一个空代理直接断网。
///
/// 不支持 gsettings 的桌面（KDE/XFCE/无 GUI）明确报错，不静默成功。
#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;

    /// 执行 `gsettings set`，失败带 stderr 原文
    fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<(), String> {
        let output = Command::new("gsettings")
            .args(["set", schema, key, value])
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "未找到 gsettings：当前桌面环境不支持自动配置系统代理（仅 GNOME/dconf 系可用），\
                     请改用 Hosts 模式或在系统设置中手动填写代理"
                        .to_string()
                }
                _ => format!("执行 gsettings 失败: {e}"),
            })?;
        if !output.status.success() {
            return Err(format!(
                "gsettings set {schema} {key} 失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    /// 读取 gsettings 值（去掉 GVariant 的引号）；不可用时返回 None
    fn gsettings_get(schema: &str, key: &str) -> Option<String> {
        let output = Command::new("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .trim_matches('\'')
                .to_string(),
        )
    }

    pub fn set_system_proxy(enable: bool, ip: &str, port: u16) -> Result<(), String> {
        if !enable {
            return gsettings_set("org.gnome.system.proxy", "mode", "none");
        }
        if port == 0 {
            return Err("代理端口不能为 0".into());
        }
        let port = port.to_string();
        for schema in [
            "org.gnome.system.proxy.http",
            "org.gnome.system.proxy.https",
        ] {
            gsettings_set(schema, "host", ip)?;
            gsettings_set(schema, "port", &port)?;
        }
        gsettings_set(
            "org.gnome.system.proxy",
            "ignore-hosts",
            &ignore_hosts_value(),
        )?;
        gsettings_set("org.gnome.system.proxy", "mode", "manual")
    }

    pub fn set_system_pac(enable: bool, pac_url: &str) -> Result<(), String> {
        if !enable {
            return gsettings_set("org.gnome.system.proxy", "mode", "none");
        }
        gsettings_set("org.gnome.system.proxy", "autoconfig-url", pac_url)?;
        gsettings_set("org.gnome.system.proxy", "mode", "auto")
    }

    /// `ignore-hosts` 是 GVariant 字符串数组：`['10.*', '192.168.*']`
    fn ignore_hosts_value() -> String {
        let items: Vec<String> = super::no_proxy_host_names()
            .iter()
            .map(|host| format!("'{host}'"))
            .collect();
        format!("[{}]", items.join(", "))
    }

    pub fn get_system_proxy_status() -> (bool, Option<String>, Option<String>) {
        let mode = gsettings_get("org.gnome.system.proxy", "mode").unwrap_or_default();
        if mode.is_empty() || mode == "none" {
            return (false, None, None);
        }
        if mode == "auto" {
            let pac = gsettings_get("org.gnome.system.proxy", "autoconfig-url")
                .filter(|v| !v.is_empty());
            return (true, None, pac);
        }
        let host = gsettings_get("org.gnome.system.proxy.http", "host").unwrap_or_default();
        let port = gsettings_get("org.gnome.system.proxy.http", "port").unwrap_or_default();
        if host.is_empty() {
            (true, None, None)
        } else {
            (true, Some(format!("{host}:{port}")), None)
        }
    }
}

/// macOS 实现：networksetup（普通用户权限即可修改代理设置，无需 sudo）
///
/// 服务名解析策略（对齐 doc/macos-acceleration-plan.md 工作项 1）：
/// 1. `route -n get default` 取默认路由接口；
/// 2. `networksetup -listnetworkserviceorder` 解析 (服务名, Device) 对；
/// 3. 默认路由设备能匹配到可设代理的服务 → 只设该服务；
///    匹配不到（VPN 隧道 utunX 在线、无默认路由、解析失败）→
///    对全部硬件类活动服务（Device 为 en*/bridge*）统一设置；
/// 4. 识别只认 Device 字段，不认本地化服务名（中文系统为"无线局域网"）。
///
/// 解析纯函数在 [`netparse`]（跨平台单测）；本模块只做命令执行。
#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;

    use super::netparse::{parse_field, parse_route_interface, parse_service_list, resolve_from};
    use super::no_proxy_host_names;

    /// 默认路由接口
    fn default_route_interface() -> Option<String> {
        let out = Command::new("route")
            .args(["-n", "get", "default"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_route_interface(&String::from_utf8_lossy(&out.stdout))
    }

    /// 解析本次操作的目标网络服务集合（VPN/多活动服务兜底策略）
    fn resolve_target_services() -> Result<Vec<String>, String> {
        let Ok(out) = Command::new("networksetup")
            .arg("-listnetworkserviceorder")
            .output()
        else {
            return Err(
                "无法获取网络服务列表（networksetup -listnetworkserviceorder 执行失败）".into(),
            );
        };
        if !out.status.success() {
            return Err(
                "无法获取网络服务列表（networksetup -listnetworkserviceorder 退出非零）".into(),
            );
        }
        let services = parse_service_list(&String::from_utf8_lossy(&out.stdout));
        if services.is_empty() {
            return Err("无法获取网络服务列表（解析结果为空）".into());
        }

        let resolved = resolve_from(&services, &default_route_interface());
        if resolved.is_empty() {
            return Err(
                "无法确定可设置代理的网络服务（默认路由非物理网卡，且无硬件类活动服务）".into(),
            );
        }
        Ok(resolved)
    }

    /// 执行 networksetup 命令，失败时带 stderr
    fn run(args: &[&str]) -> Result<(), String> {
        let out = Command::new("networksetup")
            .args(args)
            .output()
            .map_err(|e| format!("networksetup 执行失败: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "networksetup {} 失败: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// 查询 networksetup（只读），成功返回 stdout
    fn query(args: &[&str]) -> Option<String> {
        let out = Command::new("networksetup").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).to_string())
    }

    // —— 系统代理原值快照（停止/回滚时逐服务还原）——

    #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
    struct EndpointState {
        enabled: bool,
        server: Option<String>,
        port: Option<u16>,
    }

    #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
    struct PacState {
        enabled: bool,
        url: Option<String>,
    }

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    struct ServiceState {
        service: String,
        web: EndpointState,
        secure_web: EndpointState,
        pac: PacState,
        bypass: Vec<String>,
    }

    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct Snapshot {
        version: u32,
        services: Vec<ServiceState>,
    }

    /// 读取 `-getwebproxy` / `-getsecurewebproxy` 的输出
    fn read_endpoint(svc: &str, flag: &str) -> EndpointState {
        let Some(text) = query(&[flag, svc]) else {
            return EndpointState::default();
        };
        EndpointState {
            enabled: parse_field(&text, "Enabled").as_deref() == Some("Yes"),
            server: parse_field(&text, "Server").filter(|s| !s.eq_ignore_ascii_case("(null)")),
            port: parse_field(&text, "Port").and_then(|p| p.parse().ok()),
        }
    }

    fn read_pac(svc: &str) -> PacState {
        let Some(text) = query(&["-getautoproxyurl", svc]) else {
            return PacState::default();
        };
        PacState {
            enabled: parse_field(&text, "Enabled").as_deref() == Some("Yes"),
            url: parse_field(&text, "URL")
                .filter(|u| !u.is_empty() && !u.eq_ignore_ascii_case("(null)")),
        }
    }

    fn read_bypass(svc: &str) -> Vec<String> {
        let Some(text) = query(&["-getproxybypassdomains", svc]) else {
            return Vec::new();
        };
        // 未配置时输出 "There aren't any bypass domains set on <service>."
        if text.to_ascii_lowercase().contains("aren't any") || text.trim().is_empty() {
            return Vec::new();
        }
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }

    pub(super) fn snapshot_exists() -> bool {
        super::configured_snapshot_path().is_some_and(|p| p.exists())
    }

    pub(super) fn discard_snapshot() {
        if let Some(path) = super::configured_snapshot_path() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// 启用前抓取目标服务的原值（幂等：已有快照不覆盖）。
    ///
    /// `capture` 失败必须中止启用：否则停止时会退化为「关闭代理」，把用户原有
    /// 的公司代理 / PAC 一起关掉。
    fn capture_snapshot(services: &[String]) -> Result<(), String> {
        if snapshot_exists() {
            return Ok(());
        }
        let Some(path) = super::configured_snapshot_path() else {
            // 未配置落盘路径：无从还原，回滚判定会返回 false，不会误关用户代理
            return Ok(());
        };
        let snapshot = Snapshot {
            version: 1,
            services: services
                .iter()
                .map(|svc| ServiceState {
                    service: svc.clone(),
                    web: read_endpoint(svc, "-getwebproxy"),
                    secure_web: read_endpoint(svc, "-getsecurewebproxy"),
                    pac: read_pac(svc),
                    bypass: read_bypass(svc),
                })
                .collect(),
        };
        let json = serde_json::to_vec_pretty(&snapshot)
            .map_err(|e| format!("序列化系统代理快照失败: {e}"))?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension(format!("watt-tmp-{}", std::process::id()));
        let write = std::fs::write(&tmp, &json).and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("保存系统代理原值失败，已中止: {e}"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn restore_endpoint(
        svc: &str,
        set_flag: &str,
        state_flag: &str,
        state: &EndpointState,
    ) -> Result<(), String> {
        match (state.enabled, state.server.as_deref(), state.port) {
            (true, Some(server), Some(port)) => {
                let port_s = port.to_string();
                run(&[set_flag, svc, server, &port_s]).and_then(|_| run(&[state_flag, svc, "on"]))
            }
            // 未启用：先确保关闭（安全终点：不再指向本引擎），再尽力写回原
            // server。写回失败只告警 —— 它不影响「代理已关闭」，不能让停止流程
            // 因此回滚（否则用户会看到「点了停止但仍在运行」）。
            _ => {
                run(&[state_flag, svc, "off"])?;
                if let (Some(server), Some(port)) = (state.server.as_deref(), state.port) {
                    let port_s = port.to_string();
                    if let Err(e) = run(&[set_flag, svc, server, &port_s]) {
                        tracing::warn!(
                            service = svc,
                            flag = set_flag,
                            "还原代理原值失败（状态已关闭）: {e}"
                        );
                    }
                }
                Ok(())
            }
        }
    }

    fn restore_service(s: &ServiceState) -> Result<(), String> {
        let svc = s.service.as_str();
        restore_endpoint(svc, "-setwebproxy", "-setwebproxystate", &s.web)?;
        restore_endpoint(
            svc,
            "-setsecurewebproxy",
            "-setsecurewebproxystate",
            &s.secure_web,
        )?;

        if s.pac.enabled {
            if let Some(url) = s.pac.url.as_deref() {
                run(&["-setautoproxyurl", svc, url])?;
                run(&["-setautoproxystate", svc, "on"])?;
            } else {
                run(&["-setautoproxystate", svc, "off"])?;
            }
        } else {
            // 先关状态再处理 URL：关闭是安全终点，必须成功；URL 恢复失败只告警。
            run(&["-setautoproxystate", svc, "off"])?;
            match s.pac.url.as_deref() {
                // 原 URL 有值 → 写回，供用户之后手动开启
                Some(url) => {
                    if let Err(e) = run(&["-setautoproxyurl", svc, url]) {
                        tracing::warn!(service = svc, "还原 PAC URL 失败（状态已关闭）: {e}");
                    }
                }
                // 原值为空 → 尽力清掉本引擎写入的 PAC URL。
                // 注意不能把空串当作必成功的还原步骤：networksetup 会拒绝空 URL，
                // 导致整个 stop 回滚成「仍在运行」（本 bug 的根因）。
                None => {
                    if let Err(e) = run(&["-setautoproxyurl", svc, ""]) {
                        tracing::debug!(
                            service = svc,
                            "清除 PAC URL 未成功（维持已关闭状态即可）: {e}"
                        );
                    }
                }
            }
        }

        // bypass 列表属于展示/后续使用配置，不影响「流量是否仍指向本引擎」；
        // 还原失败只告警，避免因它阻挡停止。
        let mut args: Vec<&str> = vec!["-setproxybypassdomains", svc];
        if s.bypass.is_empty() {
            args.push("Empty");
        } else {
            args.extend(s.bypass.iter().map(String::as_str));
        }
        if let Err(e) = run(&args) {
            tracing::warn!(service = svc, "还原代理 bypass 列表失败: {e}");
        }
        Ok(())
    }

    /// 按快照还原；无快照返回 false（调用方退化为「关闭代理」）。
    ///
    /// 任一服务还原失败都保留快照并返回错误，供下次停止/启动清理重试。
    fn restore_snapshot() -> Result<bool, String> {
        let Some(path) = super::configured_snapshot_path() else {
            return Ok(false);
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("读取系统代理快照失败: {e}")),
        };
        let snapshot: Snapshot =
            serde_json::from_slice(&bytes).map_err(|e| format!("系统代理快照解析失败: {e}"))?;
        let mut errors: Vec<String> = Vec::new();
        for state in &snapshot.services {
            if let Err(e) = restore_service(state) {
                errors.push(format!("[{}] {e}", state.service));
            }
        }
        if !errors.is_empty() {
            return Err(format!("还原系统代理设置失败: {}", errors.join("; ")));
        }
        let _ = std::fs::remove_file(&path);
        Ok(true)
    }

    pub fn set_system_proxy(enable: bool, ip: &str, port: u16) -> Result<(), String> {
        // 还原优先：快照自带服务列表，不必先解析当前服务；服务解析失败时
        // 也能把用户原有代理恢复回去。
        if !enable && restore_snapshot()? {
            return Ok(());
        }
        let services = resolve_target_services()?;
        if enable {
            capture_snapshot(&services)?;
        }
        let bypass = no_proxy_host_names();
        let mut errors: Vec<String> = Vec::new();

        for svc in &services {
            let result = if enable {
                let port_s = port.to_string();
                let mut bypass_args: Vec<&str> = vec!["-setproxybypassdomains", svc];
                bypass_args.extend(bypass.iter().map(String::as_str));
                run(&["-setwebproxy", svc, ip, &port_s])
                    .and_then(|_| run(&["-setsecurewebproxy", svc, ip, &port_s]))
                    .and_then(|_| run(&bypass_args))
            } else {
                run(&["-setwebproxystate", svc, "off"])
                    .and_then(|_| run(&["-setsecurewebproxystate", svc, "off"]))
            };
            if let Err(e) = result {
                errors.push(format!("[{svc}] {e}"));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    pub fn set_system_pac(enable: bool, pac_url: &str) -> Result<(), String> {
        // 还原优先：理由同 set_system_proxy
        if !enable && restore_snapshot()? {
            return Ok(());
        }
        let services = resolve_target_services()?;
        if enable {
            capture_snapshot(&services)?;
        }
        let mut errors: Vec<String> = Vec::new();

        for svc in &services {
            let result = if enable {
                run(&["-setautoproxyurl", svc, pac_url])
                    .and_then(|_| run(&["-setautoproxystate", svc, "on"]))
            } else {
                // 先关状态（必须成功），清空 URL 尽力而为：networksetup 可能拒绝空
                // URL，不能因此让整个停止流程失败回滚。关闭状态是安全终点。
                run(&["-setautoproxystate", svc, "off"]).map(|()| {
                    if let Err(e) = run(&["-setautoproxyurl", svc, ""]) {
                        tracing::debug!(service = svc, "清空 PAC URL 未成功（已关闭即可）: {e}");
                    }
                })
            };
            if let Err(e) = result {
                errors.push(format!("[{svc}] {e}"));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// 查询 PAC 状态（URL + autoproxy 是否启用）；未设置或未启用返回 None
    ///
    /// 独立于 webproxy 查询：PAC 模式下系统可能未配置 webproxy，
    /// 若把本查询嵌在 webproxy 分支内，PAC 模式的状态读取会失效
    /// （`cleanup_orphans` 的残留检测同样依赖此返回值）。
    fn query_pac_status(svc: &str) -> Option<String> {
        // `-getautoproxyurl` 的实际输出（macOS 13+ 实测）：
        //   URL: (null)
        //   Enabled: No
        // 旧实现按 "Auto Proxy URL" 取值并调用不存在的 `-getautoproxystate`
        // （networksetup 退出码 5），导致 PAC 状态永远读不到。
        let t = query(&["-getautoproxyurl", svc])?;
        if parse_field(&t, "Enabled").as_deref() != Some("Yes") {
            return None;
        }
        let url = parse_field(&t, "URL")?;
        let url = url.trim();
        (!url.is_empty() && !url.eq_ignore_ascii_case("(null)")).then(|| url.to_string())
    }

    pub fn get_system_proxy_status() -> (bool, Option<String>, Option<String>) {
        let Ok(services) = resolve_target_services() else {
            return (false, None, None);
        };

        // 先汇总全部服务的 PAC：启用判定与 webproxy 完全独立，
        // 不能因某个服务先读到 webproxy 就提前返回而漏掉 PAC。
        let pac = services.iter().find_map(|svc| query_pac_status(svc));

        let mut inactive_web: Option<String> = None;
        for svc in &services {
            let Some(text) = query(&["-getwebproxy", svc]) else {
                continue;
            };
            let Some(addr) = parse_field(&text, "Server")
                .zip(parse_field(&text, "Port"))
                .map(|(server, port)| format!("{server}:{port}"))
            else {
                continue;
            };
            if parse_field(&text, "Enabled").as_deref() == Some("Yes") {
                return (true, Some(addr), pac);
            }
            inactive_web.get_or_insert(addr);
        }

        // 未启用的 webproxy 仍返回地址（供 UI 展示「已配置但未启用」），
        // PAC 独立返回给 cleanup_orphans 等消费方判定。
        (false, inactive_web, pac)
    }
}

/// Windows 系统代理原值快照。
///
/// 启用 System/PAC 前把用户当前的 `ProxyEnable / ProxyServer / ProxyOverride /
/// AutoConfigURL` 存入 `HKCU\Software\WattToolkit\SystemProxyBackup`，停止或
/// 启动残留清理时原样写回。快照只抓取一次：运行期间重复启用不会把「本引擎写入
/// 的值」误当用户原值。崩溃后快照保留，下次启动清理到本引擎代理时自动还原。
#[cfg(target_os = "windows")]
mod win_backup {
    use super::notify_settings_changed;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD,
        REG_OPTION_NON_VOLATILE,
    };

    #[cfg(test)]
    use windows_sys::Win32::System::Registry::REG_SZ;

    /// 按原始类型/字节写入（快照还原保留 REG_SZ / REG_EXPAND_SZ 差异）
    fn write_raw(key: HKEY, name: &str, ty: u32, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let name_w = to_wide(name);
            let status = RegSetValueExW(
                key,
                name_w.as_ptr(),
                0,
                ty,
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            if status == 0 {
                Ok(())
            } else {
                Err(format!("写入 {name} 失败: {status:#x}"))
            }
        }
    }

    /// 写入可选原值：None = 删除该值（用户原本没有配置）
    fn write_optional_raw(
        key: HKEY,
        name: &str,
        value: Option<&(u32, Vec<u8>)>,
    ) -> Result<(), String> {
        match value {
            Some((ty, bytes)) => write_raw(key, name, *ty, bytes),
            None => {
                delete_value(key, name);
                Ok(())
            }
        }
    }

    const SETTINGS_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    const BACKUP_SUBKEY: &str = r"Software\WattToolkit\SystemProxyBackup";

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_key(subkey: &str, access: u32) -> Option<HKEY> {
        unsafe {
            let wide = to_wide(subkey);
            let mut key: HKEY = std::ptr::null_mut();
            (RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, access, &mut key) == 0)
                .then_some(key)
        }
    }

    fn create_key(subkey: &str, access: u32) -> Result<HKEY, String> {
        unsafe {
            let wide = to_wide(subkey);
            let mut key: HKEY = std::ptr::null_mut();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            );
            if status == 0 {
                Ok(key)
            } else {
                Err(format!("打开注册表键失败: {status:#x}"))
            }
        }
    }

    fn read_raw(key: HKEY, name: &str) -> Option<(u32, Vec<u8>)> {
        unsafe {
            let name_w = to_wide(name);
            let mut ty: u32 = 0;
            let mut len: u32 = 0;
            if RegQueryValueExW(
                key,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut len,
            ) != 0
                || len == 0
                || len > 8192
            {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            if RegQueryValueExW(
                key,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            ) != 0
            {
                return None;
            }
            buf.truncate(len as usize);
            Some((ty, buf))
        }
    }

    fn read_dword(key: HKEY, name: &str) -> Option<u32> {
        match read_raw(key, name) {
            Some((REG_DWORD, buf)) if buf.len() == 4 => {
                Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
            }
            _ => None,
        }
    }

    #[cfg(test)]
    fn read_sz(key: HKEY, name: &str) -> Option<String> {
        let (ty, buf) = read_raw(key, name)?;
        if ty != REG_SZ || buf.len() % 2 != 0 {
            return None;
        }
        let wide: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        Some(String::from_utf16_lossy(&wide))
    }

    fn write_dword(key: HKEY, name: &str, value: u32) -> Result<(), String> {
        unsafe {
            let name_w = to_wide(name);
            let status = RegSetValueExW(
                key,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                &value as *const u32 as *const u8,
                4,
            );
            if status == 0 {
                Ok(())
            } else {
                Err(format!("写入 {name} 失败: {status:#x}"))
            }
        }
    }

    #[cfg(test)]
    fn write_sz(key: HKEY, name: &str, value: &str) -> Result<(), String> {
        unsafe {
            let name_w = to_wide(name);
            let value_w = to_wide(value);
            let status = RegSetValueExW(
                key,
                name_w.as_ptr(),
                0,
                REG_SZ,
                value_w.as_ptr() as *const u8,
                (value_w.len() * 2) as u32,
            );
            if status == 0 {
                Ok(())
            } else {
                Err(format!("写入 {name} 失败: {status:#x}"))
            }
        }
    }

    fn delete_value(key: HKEY, name: &str) {
        unsafe {
            let name_w = to_wide(name);
            let _ = RegDeleteValueW(key, name_w.as_ptr());
        }
    }

    fn delete_tree(subkey: &str) {
        unsafe {
            let wide = to_wide(subkey);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr());
        }
    }

    fn has_captured(backup_subkey: &str) -> bool {
        let Some(key) = open_key(backup_subkey, KEY_READ) else {
            return false;
        };
        let captured = read_dword(key, "Complete") == Some(1);
        unsafe { RegCloseKey(key) };
        captured
    }

    fn capture_from(settings_subkey: &str, backup_subkey: &str) -> Result<(), String> {
        if has_captured(backup_subkey) {
            return Ok(());
        }
        let settings = open_key(settings_subkey, KEY_READ)
            .ok_or_else(|| "读取系统代理设置失败（Internet Settings 不可访问）".to_string())?;
        let enabled = read_dword(settings, "ProxyEnable").unwrap_or(0);
        // 保留原始 (类型, 字节)：用户/组策略可能把这些值写成 REG_EXPAND_SZ，
        // 只按 REG_SZ 还原会把 `%USERPROFILE%\...` 之类的可展开变量变成字面量。
        let server = read_raw(settings, "ProxyServer");
        let override_list = read_raw(settings, "ProxyOverride");
        let pac = read_raw(settings, "AutoConfigURL");
        unsafe { RegCloseKey(settings) };

        let backup = create_key(backup_subkey, KEY_READ | KEY_WRITE)?;
        let result = (|| -> Result<(), String> {
            // 先写值、最后写 Complete 标志：进程在中间崩溃时快照不可用，
            // 下次 capture 会重新抓取，restore 也不会拿半份数据覆盖用户配置。
            write_dword(backup, "ProxyEnable", enabled)?;
            for (name, value) in [
                ("ProxyServer", server.as_ref()),
                ("ProxyOverride", override_list.as_ref()),
                ("AutoConfigURL", pac.as_ref()),
            ] {
                write_optional_raw(backup, name, value)?;
            }
            write_dword(backup, "Complete", 1)?;
            Ok(())
        })();
        unsafe { RegCloseKey(backup) };
        if let Err(e) = result {
            // 快照不完整时不能保留：否则下次启停会用半份数据覆盖用户配置
            delete_tree(backup_subkey);
            return Err(format!("保存系统代理原值失败，已中止: {e}"));
        }
        Ok(())
    }

    fn restore_from(settings_subkey: &str, backup_subkey: &str) -> Result<bool, String> {
        let Some(backup) = open_key(backup_subkey, KEY_READ | KEY_WRITE) else {
            return Ok(false);
        };
        if read_dword(backup, "Complete") != Some(1) {
            // 不完整快照：删除并退化为原有的「仅关闭代理」行为
            unsafe { RegCloseKey(backup) };
            delete_tree(backup_subkey);
            return Ok(false);
        }
        let enabled = read_dword(backup, "ProxyEnable").unwrap_or(0);
        let server = read_raw(backup, "ProxyServer");
        let override_list = read_raw(backup, "ProxyOverride");
        let pac = read_raw(backup, "AutoConfigURL");
        unsafe { RegCloseKey(backup) };

        let settings = create_key(settings_subkey, KEY_READ | KEY_WRITE)?;
        let result = (|| -> Result<(), String> {
            write_dword(settings, "ProxyEnable", enabled)?;
            for (name, value) in [
                ("ProxyServer", server.as_ref()),
                ("ProxyOverride", override_list.as_ref()),
                ("AutoConfigURL", pac.as_ref()),
            ] {
                write_optional_raw(settings, name, value)?;
            }
            Ok(())
        })();
        unsafe { RegCloseKey(settings) };
        if let Err(e) = result {
            // 写回失败时保留快照，下次启停/清理可重试
            return Err(format!("还原系统代理设置失败: {e}"));
        }
        delete_tree(backup_subkey);
        // 快照还原只写了全局键；per-connection 二进制（权威存储）必须一并
        // 同步到还原后的状态，否则残留的「引擎代理」会存活到下次重启
        super::sync_per_connection_from_global()?;
        notify_settings_changed();
        Ok(true)
    }

    pub(super) fn capture() -> Result<(), String> {
        capture_from(SETTINGS_SUBKEY, BACKUP_SUBKEY)
    }

    pub(super) fn restore() -> Result<bool, String> {
        restore_from(SETTINGS_SUBKEY, BACKUP_SUBKEY)
    }

    /// 是否存在完整快照（供调用方判断失败回滚是否安全）
    pub(super) fn has_backup() -> bool {
        has_captured(BACKUP_SUBKEY)
    }

    /// 丢弃陈旧快照（当前代理已不归本引擎所有时调用）
    pub(super) fn discard_backup() {
        delete_tree(BACKUP_SUBKEY);
    }

    /// 单元测试：只在 HKCU 临时键上操作，不触碰真实 Internet Settings
    #[cfg(test)]
    mod tests {
        use super::*;

        fn temp_key(tag: &str) -> String {
            format!(r"Software\WattToolkit\Test-{tag}-{}", std::process::id())
        }

        #[test]
        fn capture_and_restore_roundtrip() {
            let settings_key = temp_key("Settings");
            let backup_key = temp_key("Backup");
            delete_tree(&settings_key);
            delete_tree(&backup_key);

            // 模拟用户原有的公司代理 + PAC
            let settings = create_key(&settings_key, KEY_READ | KEY_WRITE).unwrap();
            write_dword(settings, "ProxyEnable", 1).unwrap();
            write_sz(settings, "ProxyServer", "corp.proxy:8080").unwrap();
            write_sz(settings, "ProxyOverride", "*.corp.example;<local>").unwrap();
            write_sz(settings, "AutoConfigURL", "http://wpad/wpad.dat").unwrap();
            unsafe { RegCloseKey(settings) };

            // 快照 → 模拟本引擎覆盖
            capture_from(&settings_key, &backup_key).unwrap();
            let settings = create_key(&settings_key, KEY_READ | KEY_WRITE).unwrap();
            write_dword(settings, "ProxyEnable", 1).unwrap();
            write_sz(settings, "ProxyServer", "127.0.0.1:26501").unwrap();
            delete_value(settings, "AutoConfigURL");
            unsafe { RegCloseKey(settings) };

            // 还原 → 原值必须逐项恢复，快照删除
            assert!(restore_from(&settings_key, &backup_key).unwrap());
            let settings = open_key(&settings_key, KEY_READ).unwrap();
            assert_eq!(read_dword(settings, "ProxyEnable"), Some(1));
            assert_eq!(
                read_sz(settings, "ProxyServer").as_deref(),
                Some("corp.proxy:8080")
            );
            assert_eq!(
                read_sz(settings, "ProxyOverride").as_deref(),
                Some("*.corp.example;<local>")
            );
            assert_eq!(
                read_sz(settings, "AutoConfigURL").as_deref(),
                Some("http://wpad/wpad.dat")
            );
            unsafe { RegCloseKey(settings) };
            assert!(!has_captured(&backup_key));

            // 无快照时 restore 返回 false（调用方退化为「仅关闭」）
            assert!(!restore_from(&settings_key, &backup_key).unwrap());

            delete_tree(&settings_key);
            delete_tree(&backup_key);
        }

        #[test]
        fn incomplete_snapshot_is_ignored() {
            let settings_key = temp_key("IncompleteSettings");
            let backup_key = temp_key("IncompleteBackup");
            delete_tree(&settings_key);
            delete_tree(&backup_key);

            let settings = create_key(&settings_key, KEY_READ | KEY_WRITE).unwrap();
            write_dword(settings, "ProxyEnable", 0).unwrap();
            write_sz(settings, "ProxyServer", "user.proxy:8080").unwrap();
            unsafe { RegCloseKey(settings) };

            // 模拟 capture 崩溃：只写了部分值，没有 Complete 标志
            let backup = create_key(&backup_key, KEY_READ | KEY_WRITE).unwrap();
            write_dword(backup, "ProxyEnable", 1).unwrap();
            unsafe { RegCloseKey(backup) };

            assert!(!restore_from(&settings_key, &backup_key).unwrap());
            let settings = open_key(&settings_key, KEY_READ).unwrap();
            assert_eq!(read_dword(settings, "ProxyEnable"), Some(0));
            assert_eq!(
                read_sz(settings, "ProxyServer").as_deref(),
                Some("user.proxy:8080"),
                "半份快照不得覆盖用户当前代理"
            );
            unsafe { RegCloseKey(settings) };
            assert!(!has_captured(&backup_key));

            delete_tree(&settings_key);
            delete_tree(&backup_key);
        }

        #[test]
        fn capture_is_idempotent() {
            let settings_key = temp_key("IdemSettings");
            let backup_key = temp_key("IdemBackup");
            delete_tree(&settings_key);
            delete_tree(&backup_key);

            let settings = create_key(&settings_key, KEY_READ | KEY_WRITE).unwrap();
            write_dword(settings, "ProxyEnable", 1).unwrap();
            write_sz(settings, "ProxyServer", "original:1").unwrap();
            unsafe { RegCloseKey(settings) };
            capture_from(&settings_key, &backup_key).unwrap();

            // 运行期间代理被改成引擎值；再次 capture 不得覆盖原值
            let settings = create_key(&settings_key, KEY_READ | KEY_WRITE).unwrap();
            write_sz(settings, "ProxyServer", "127.0.0.1:26501").unwrap();
            unsafe { RegCloseKey(settings) };
            capture_from(&settings_key, &backup_key).unwrap();

            let backup = open_key(&backup_key, KEY_READ).unwrap();
            assert_eq!(
                read_sz(backup, "ProxyServer").as_deref(),
                Some("original:1")
            );
            unsafe { RegCloseKey(backup) };

            delete_tree(&settings_key);
            delete_tree(&backup_key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_proxy_host_names() {
        let names = no_proxy_host_names();
        assert!(names.iter().any(|s| s == "10.*"));
        assert!(names.iter().any(|s| s == "192.168.*"));
        assert!(names.iter().any(|s| s == "api.steampp.net"));
        assert!(names.iter().any(|s| s == "172.31.*"));
    }

    /// 真实链路回归（改动本机系统代理，测毕还原，故默认 ignored）：
    /// `cargo test -p watt-core --lib per_conn_roundtrip_resets_binary -- --ignored --nocapture`
    ///
    /// 验证修复「停止加速后死代理残留」：启停后**生效层**（WinINET per-connection
    /// 内存态 flags）必须立即正确。注意二进制落盘是异步的（WinINET 在各进程
    /// 退出时 flush 自己的内存态），因此**不能**同步断言注册表二进制内容——
    /// 本测试结束时进程退出，会把停用态 flush 落盘，最终以 DIRECT 收尾。
    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "改动本机系统代理，人工跑"]
    fn per_conn_roundtrip_resets_binary() {
        use windows_sys::Win32::Networking::WinInet::{
            PROXY_TYPE_AUTO_PROXY_URL, PROXY_TYPE_AUTO_DETECT, PROXY_TYPE_DIRECT,
            PROXY_TYPE_PROXY,
        };
        use win_per_conn::query_current_flags;

        // 前置：无条件恢复干净状态（清除可能的引擎残留）
        let was_enabled = {
            let f = query_current_flags();
            f & PROXY_TYPE_PROXY != 0
        };
        if was_enabled {
            set_system_pac(false, "").ok();
            set_system_proxy(false, "", 0).ok();
        }
        assert_eq!(
            query_current_flags() & PROXY_TYPE_PROXY,
            0,
            "前置清理后不应处于手动代理态"
        );

        // 1) System 启用 → 生效层 flags 立即含 PROXY
        set_system_proxy(true, "127.0.0.1", 26501).expect("启用系统代理");
        assert_ne!(
            query_current_flags() & PROXY_TYPE_PROXY,
            0,
            "启用后生效层 flags 应含 PROXY_TYPE_PROXY"
        );

        // 2) 停用 → 生效层立即回到 DIRECT（修复目标：杜绝死代理残留生效）
        set_system_proxy(false, "", 0).expect("停用系统代理");
        assert_eq!(
            query_current_flags() & PROXY_TYPE_PROXY,
            0,
            "停用后生效层不得残留 PROXY_TYPE_PROXY"
        );
        let (enabled, _, _) = get_system_proxy_status();
        assert!(!enabled, "全局键 ProxyEnable 应为 0");

        // 3) PAC 启停同样立即生效
        set_system_pac(true, "http://127.0.0.1:26501/pac").expect("启用 PAC");
        assert_ne!(query_current_flags() & PROXY_TYPE_AUTO_PROXY_URL, 0);
        set_system_pac(false, "").expect("停用 PAC");
        assert_eq!(
            query_current_flags() & (PROXY_TYPE_AUTO_PROXY_URL | PROXY_TYPE_PROXY),
            0,
            "停用 PAC 后生效层不得残留 AUTO_PROXY_URL / PROXY"
        );
        assert_ne!(query_current_flags() & PROXY_TYPE_DIRECT, 0, "应保持 DIRECT");
        let _ = (PROXY_TYPE_AUTO_DETECT,);
    }
}
