//! 特权 helper 服务端（以 root 运行）。
//!
//! 只做三件白名单操作，不接受路径/命令参数：
//! 1. `Listen`：绑定回环特权端口，通过 `SCM_RIGHTS` 把 listener fd 交给 App；
//! 2. `HostsWrite`：校验标记块后原子替换 `/etc/hosts`（属主 root:wheel 0644）并刷新 DNS 缓存；
//! 3. `Shutdown` / 连接 EOF：退出（App 崩溃即 EOF → 自杀，不留常驻后门）。
//!
//! 每条连接先经 `getpeereid` 核对对端 uid == 启动本 helper 的用户。

use std::ffi::CString;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::fdpass;
use crate::protocol::{
    decode_request, encode_response, parse_helper_args, validate_hosts_content,
    validate_socket_path_form, HelperArgs, Request, Response, LOG_FILE_NAME, MAX_REQUEST_BYTES,
    PROTOCOL_VERSION,
};

/// 仅允许以 root 写入的系统 hosts 路径（不接受任何路径参数）
const HOSTS_PATH: &str = "/etc/hosts";
/// `/etc` 是符号链接，临时文件必须落在真实目录 `/private/etc` 才能同卷 rename
const HOSTS_DIR: &str = "/private/etc";

/// 进入 helper 服务端（进程入口调用；返回退出码）
pub(crate) fn run_from_env_args() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    // parse_helper_args 期望完整 argv（args[0]=exe，args[1]=--watt-helper）
    let parsed = match parse_helper_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("watt-helper 参数错误: {e}");
            return 2;
        }
    };
    // 尽早收紧 umask：helper 新建的 socket / 临时文件默认不对组与其他用户开放
    // SAFETY: umask 仅设置进程文件创建掩码
    unsafe {
        libc::umask(0o077);
    }
    match run_server(&parsed) {
        Ok(code) => code,
        Err(e) => {
            log_to_dir(&parsed.socket_path, &format!("helper 启动失败: {e}"));
            eprintln!("watt-helper 启动失败: {e}");
            1
        }
    }
}

fn log_to_dir(socket_path: &Path, msg: &str) {
    if let Some(parent) = socket_path.parent() {
        append_log(&parent.join(LOG_FILE_NAME), msg);
    }
}

fn append_log(log_path: &Path, msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o644)
        .open(log_path)
    {
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

/// 准备监听 socket：校验目录属主/权限 → 清理陈旧 socket → bind → 0600 + chown 给调用用户
fn prepare_listener(socket_path: &Path, uid: u32) -> Result<UnixListener, String> {
    validate_socket_path_form(socket_path)?;
    let parent = socket_path
        .parent()
        .ok_or_else(|| "socket 路径缺少父目录".to_string())?;
    let meta = std::fs::metadata(parent).map_err(|e| format!("socket 目录不可访问: {e}"))?;
    if !meta.is_dir() {
        return Err(format!("socket 父路径不是目录: {}", parent.display()));
    }
    if meta.uid() != uid {
        return Err(format!(
            "socket 目录属主 uid={} 与调用方 uid={uid} 不一致，拒绝创建",
            meta.uid()
        ));
    }
    // 目录对其他用户/组可写时，任何人都能替换 socket 或抢占路径，拒绝
    if meta.mode() & 0o022 != 0 {
        return Err(format!(
            "socket 目录对组/其他用户可写（mode {:o}），拒绝在其中创建特权 socket",
            meta.mode() & 0o777
        ));
    }

    match std::fs::symlink_metadata(socket_path) {
        Ok(m) => {
            if m.file_type().is_socket() {
                std::fs::remove_file(socket_path)
                    .map_err(|e| format!("清理陈旧 helper socket 失败: {e}"))?;
            } else {
                return Err(format!(
                    "socket 路径已存在且不是 socket 文件，拒绝覆盖: {}",
                    socket_path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("检查 helper socket 失败: {e}")),
    }

    let listener = UnixListener::bind(socket_path).map_err(|e| format!("绑定 helper socket 失败: {e}"))?;
    // 0600 + 属主改为调用用户（客户端以该普通用户身份连接）
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("设置 helper socket 权限失败: {e}"))?;
    chown_to(socket_path, uid).map_err(|e| format!("修改 helper socket 属主失败: {e}"))?;
    Ok(listener)
}

fn chown_to(path: &Path, uid: u32) -> std::io::Result<()> {
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "路径含 NUL"))?;
    // SAFETY: c 是以 NUL 结尾的 C 字符串；gid 传 -1（u32::MAX）表示保持原组
    if unsafe { libc::chown(c.as_ptr(), uid, u32::MAX) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn chown_root(path: &Path) -> std::io::Result<()> {
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "路径含 NUL"))?;
    // SAFETY: 同上；root:wheel 在 macOS 上是 uid 0 / gid 0
    if unsafe { libc::chown(c.as_ptr(), 0, 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn run_server(args: &HelperArgs) -> Result<i32, String> {
    let listener = prepare_listener(&args.socket_path, args.uid)?;
    let log_path = args.socket_path.parent().map(|p| p.join(LOG_FILE_NAME));
    let log = |msg: &str| {
        if let Some(p) = &log_path {
            append_log(p, msg);
        }
    };
    log(&format!(
        "helper 启动 pid={} target_uid={} socket={} version={PROTOCOL_VERSION}",
        std::process::id(),
        args.uid,
        args.socket_path.display()
    ));

    let mut exit_code = 0;
    loop {
        let (stream, _) = match listener.accept() {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                log(&format!("accept 失败: {e}"));
                exit_code = 1;
                break;
            }
        };
        // 对端必须是以普通用户身份运行的本 App（uid 与启动参数一致）
        match fdpass::peer_uid(stream.as_raw_fd()) {
            Ok(uid) if uid == args.uid => {}
            Ok(uid) => {
                log(&format!("拒绝来自 uid={uid} 的连接（期望 {}）", args.uid));
                continue;
            }
            Err(e) => {
                log(&format!("getpeereid 失败: {e}"));
                continue;
            }
        }
        if handle_connection(stream, &log) == ConnOutcome::Exit {
            log("App 已断开/请求退出，helper 退出");
            break;
        }
    }
    let _ = std::fs::remove_file(&args.socket_path);
    Ok(exit_code)
}

#[derive(Debug, PartialEq, Eq)]
enum ConnOutcome {
    /// 连接关闭但从未执行过活跃请求（探活/异常连接），继续 accept
    Idle,
    /// 活跃连接结束（App 退出/崩溃 EOF）或收到 Shutdown，helper 退出
    Exit,
}

fn handle_connection(mut stream: UnixStream, log: &dyn Fn(&str)) -> ConnOutcome {
    let mut buf: Vec<u8> = Vec::new();
    // 是否执行过「活跃请求」（Listen / HostsWrite）：只有活跃连接断开才视为 App 退出；
    // 仅 Ping 或零请求的探活连接关闭不会让 helper 退出。
    let mut active = false;
    let mut tmp = [0u8; 8192];

    loop {
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let req = match decode_request(&line[..line.len() - 1]) {
                Ok(r) => r,
                Err(e) => {
                    log(&format!("请求解析失败，关闭连接: {e}"));
                    let _ = write_response(&mut stream, &Response::Error { message: e });
                    return if active { ConnOutcome::Exit } else { ConnOutcome::Idle };
                }
            };
            if req != Request::Ping {
                active = true;
            }
            if !dispatch_request(&req, &mut stream, log) {
                return ConnOutcome::Exit;
            }
        }
        if buf.len() > MAX_REQUEST_BYTES {
            log(&format!(
                "请求超过上限（{} > {MAX_REQUEST_BYTES}），关闭连接",
                buf.len()
            ));
            let _ = write_response(
                &mut stream,
                &Response::Error {
                    message: "请求超过大小上限".into(),
                },
            );
            return if active { ConnOutcome::Exit } else { ConnOutcome::Idle };
        }
        match stream.read(&mut tmp) {
            Ok(0) => return if active { ConnOutcome::Exit } else { ConnOutcome::Idle },
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                log(&format!("读取请求失败: {e}"));
                return if active { ConnOutcome::Exit } else { ConnOutcome::Idle };
            }
        }
    }
}

/// 处理单个请求；返回 `false` 表示 helper 应退出（Shutdown）
fn dispatch_request(req: &Request, stream: &mut UnixStream, log: &dyn Fn(&str)) -> bool {
    match req {
        Request::Ping => {
            write_response(
                stream,
                &Response::Pong {
                    version: PROTOCOL_VERSION,
                },
            );
            true
        }
        Request::Listen { ip, port } => match bind_loopback(ip, *port) {
            Ok(listener) => {
                let fd = listener.into_raw_fd();
                let line = match encode_response(&Response::Ok) {
                    Ok(l) => l,
                    Err(e) => {
                        // SAFETY: fd 来自 into_raw_fd，尚未交出去，需关闭
                        unsafe { libc::close(fd) };
                        let _ = write_response(
                            stream,
                            &Response::Error {
                                message: format!("响应编码失败: {e}"),
                            },
                        );
                        return true;
                    }
                };
                let result = fdpass::send_with_fd(stream.as_raw_fd(), &line, fd);
                // SCM_RIGHTS 复制完成后本进程即可关闭自己的这份 fd（成功后副本在 App 侧）
                // SAFETY: 同上
                unsafe { libc::close(fd) };
                match result {
                    Ok(_) => {
                        log(&format!("已代绑 {ip}:{port} 并传回 listener fd"));
                        true
                    }
                    Err(e) => {
                        log(&format!("传回 listener fd 失败: {e}"));
                        false
                    }
                }
            }
            Err(e) => {
                log(&format!("绑定 {ip}:{port} 失败: {e}"));
                write_response(stream, &Response::Error { message: e });
                true
            }
        },
        Request::HostsWrite { content } => {
            let result = validate_hosts_content(content).and_then(|_| write_hosts_atomic(content));
            match result {
                Ok(()) => {
                    flush_dns_best_effort(log);
                    log("已写入 /etc/hosts 并刷新 DNS 缓存");
                    write_response(stream, &Response::Ok);
                }
                Err(e) => {
                    log(&format!("写入 /etc/hosts 被拒绝/失败: {e}"));
                    write_response(stream, &Response::Error { message: e });
                }
            }
            true
        }
        Request::FlushDns => {
            flush_dns_best_effort(log);
            write_response(stream, &Response::Ok);
            true
        }
        Request::Shutdown => {
            write_response(stream, &Response::Ok);
            false
        }
    }
}

fn write_response(stream: &mut UnixStream, resp: &Response) {
    if let Ok(line) = encode_response(resp) {
        let _ = stream.write_all(&line);
    }
}

/// 绑定回环特权端口（仅 127.0.0.1 / ::1，可配端口；其他地址一律拒绝）
///
/// 用 socket2 设置 SO_REUSEADDR，与 tokio `TcpListener::bind` 的语义保持一致，
/// 避免重启加速时被 TIME_WAIT 连接卡住。
fn bind_loopback(ip: &str, port: u16) -> Result<TcpListener, String> {
    if port == 0 {
        return Err("端口不能为 0".into());
    }
    let addr: SocketAddr = match ip {
        "127.0.0.1" => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        "::1" => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        other => {
            return Err(format!(
                "helper 仅允许绑定回环地址（127.0.0.1 / ::1），拒绝: {other}"
            ))
        }
    };
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))
        .map_err(|e| format!("创建 socket 失败: {e}"))?;
    socket
        .set_reuse_address(true)
        .map_err(|e| format!("设置 SO_REUSEADDR 失败: {e}"))?;
    socket
        .bind(&SockAddr::from(addr))
        .map_err(|e| format!("绑定 {addr} 失败: {e}"))?;
    socket
        .listen(1024)
        .map_err(|e| format!("listen 失败: {e}"))?;
    Ok(TcpListener::from(socket))
}

/// 原子替换 `/etc/hosts`：/private/etc 下建独占临时文件 → 0644 root:wheel → fsync → rename
fn write_hosts_atomic(content: &str) -> Result<(), String> {
    let dir = Path::new(HOSTS_DIR);
    let pid = std::process::id();
    let mut created: Option<(PathBuf, std::fs::File)> = None;
    for attempt in 0..8u32 {
        let candidate = dir.join(format!(".watt-hosts-helper-{pid}-{attempt}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                created = Some((candidate, f));
                break;
            }
            // 已存在（含恶意预建的符号链接/文件）：换后缀重试，绝不覆盖
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建 hosts 临时文件失败: {e}")),
        }
    }
    let (tmp, mut file) =
        created.ok_or_else(|| "创建 hosts 临时文件失败（重试多次均冲突）".to_string())?;

    let write_res = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写 hosts 临时文件失败: {e}"));
    }
    let prepare = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())
        .and_then(|_| chown_root(&tmp).map_err(|e| e.to_string()));
    if let Err(e) = prepare {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("设置 hosts 临时文件权限/属主失败: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, HOSTS_PATH) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("替换 {HOSTS_PATH} 失败: {e}"));
    }
    // 双保险：确保替换后的属主/权限正确（rename 本身保留临时文件的属性）
    let _ = chown_root(Path::new(HOSTS_PATH));
    let _ = std::fs::set_permissions(Path::new(HOSTS_PATH), std::fs::Permissions::from_mode(0o644));
    Ok(())
}

/// 刷新 DNS 缓存（best-effort：失败只记日志，不影响 hosts 写入结果）
fn flush_dns_best_effort(log: &dyn Fn(&str)) {
    let cmds: [(&str, &[&str]); 2] = [
        ("/usr/bin/dscacheutil", &["-flushcache"]),
        ("/usr/bin/killall", &["-HUP", "mDNSResponder"]),
    ];
    for (prog, args) in cmds {
        match std::process::Command::new(prog)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            Ok(status) if status.success() => {}
            Ok(status) => log(&format!("{prog} {args:?} 退出码 {:?}", status.code())),
            Err(e) => log(&format!("执行 {prog} 失败: {e}")),
        }
    }
}
