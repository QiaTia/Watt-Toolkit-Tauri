//! 特权 helper 客户端（App 侧，普通用户身份）。
//!
//! 全局持有一条到 helper 的持久连接（`Mutex` 串行化）：这条连接同时是 helper 的
//! 「存活探针」——App 退出/崩溃时连接关闭（EOF），helper 立即自杀，不会留下常驻后门。
//! 首次使用（或 helper 已死）时经 osascript 提权拉起自身 `--watt-helper`，弹出一次密码框。

use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::fdpass;
use crate::protocol::{
    decode_response, encode_request, validate_hosts_content, Request, Response, HELPER_FLAG,
};
use crate::PrivHelperError;

/// 提权弹窗提示（说明用途 + 只授权一次）
const SPAWN_PROMPT: &str =
    "Watt Toolkit 需要管理员权限以启用 Hosts 加速（由特权助手绑定 443 端口并写入 /etc/hosts）。仅在本次运行期间授权一次。";
/// 拉起 helper 后等待 socket 就绪的上限（osascript 返回后 helper 只需完成 bind，正常 <1s）
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// 单次请求读写超时（防止 helper 异常挂死拖住引擎启动/退出清理）
const IO_TIMEOUT: Duration = Duration::from_secs(30);

struct State {
    socket: Option<PathBuf>,
    stream: Option<UnixStream>,
    /// 已读入但尚未消费的响应字节（按行切分缓冲区）
    pending: Vec<u8>,
}

static STATE: Mutex<State> = Mutex::new(State {
    socket: None,
    stream: None,
    pending: Vec::new(),
});

pub(crate) fn configure(socket_path: PathBuf) {
    if let Ok(mut st) = STATE.lock() {
        if st.socket.as_ref() != Some(&socket_path) {
            st.stream = None;
            st.pending.clear();
            st.socket = Some(socket_path);
        }
    }
}

pub(crate) fn is_configured() -> bool {
    STATE.lock().map(|st| st.socket.is_some()).unwrap_or(false)
}

fn set_timeouts(stream: &UnixStream) -> Result<(), PrivHelperError> {
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .and_then(|_| stream.set_write_timeout(Some(IO_TIMEOUT)))
        .map_err(|e| PrivHelperError::Io(format!("设置 helper 连接超时失败: {e}")))
}

fn is_retryable(req: &Request) -> bool {
    // 幂等请求在连接损坏后允许重连重试一次；Listen（再绑一次可能 EADDRINUSE）与
    // Shutdown 不做自动重试。
    matches!(
        req,
        Request::HostsWrite { .. } | Request::FlushDns | Request::Ping
    )
}

/// 发送一个请求并等待响应（必要时拉起 helper）；连接异常时对幂等请求重试一次。
fn send_and_recv(req: &Request) -> Result<(Response, Option<RawFd>), PrivHelperError> {
    let mut st = STATE
        .lock()
        .map_err(|_| PrivHelperError::Io("helper 客户端状态锁被污染".into()))?;
    let path = st.socket.clone().ok_or(PrivHelperError::NotConfigured)?;

    let mut retried = false;
    loop {
        if st.stream.is_none() {
            connect_or_launch(&mut st, &path)?;
        }
        let outcome = {
            // 拆开字段借用：stream 与 pending 互不冲突
            let State {
                stream, pending, ..
            } = &mut *st;
            let stream = stream
                .as_mut()
                .expect("connect_or_launch 成功后 stream 必然存在");
            do_request(stream, pending, req)
        };
        match outcome {
            Ok(v) => return Ok(v),
            Err(e) => {
                // 连接层错误：丢弃已失效的连接（下次请求重新 connect / 必要时重新拉起 helper）
                st.stream = None;
                st.pending.clear();
                let connection_level =
                    matches!(e, PrivHelperError::Io(_) | PrivHelperError::Timeout);
                if !retried && connection_level && is_retryable(req) {
                    retried = true;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

fn connect_or_launch(st: &mut State, path: &Path) -> Result<(), PrivHelperError> {
    match UnixStream::connect(path) {
        Ok(stream) => {
            set_timeouts(&stream)?;
            st.stream = Some(stream);
            Ok(())
        }
        // 没有 helper（从未启动 / 上次已退出，socket 文件可能残留）：拉起并等待就绪
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            launch_helper(path)?;
            let stream = wait_ready(path, READY_TIMEOUT)?;
            set_timeouts(&stream)?;
            st.stream = Some(stream);
            Ok(())
        }
        Err(e) => Err(PrivHelperError::Io(format!(
            "连接特权助手 socket 失败: {e}"
        ))),
    }
}

fn launch_helper(socket_path: &Path) -> Result<(), PrivHelperError> {
    // SAFETY: getuid 仅读取当前进程 uid，无副作用
    let uid = unsafe { libc::getuid() };
    let uid_s = uid.to_string();
    let socket_s = socket_path.to_string_lossy().into_owned();

    if uid == 0 {
        // 已经以 root 运行：无需提权，直接以当前身份拉起 helper（不弹密码框）
        let exe = std::env::current_exe()
            .map_err(|e| PrivHelperError::Elevation(format!("获取当前可执行文件路径失败: {e}")))?;
        std::process::Command::new(exe)
            .arg(HELPER_FLAG)
            .arg(&uid_s)
            .arg(socket_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| PrivHelperError::Elevation(format!("拉起特权助手失败: {e}")))?;
        return Ok(());
    }

    let args = [HELPER_FLAG, uid_s.as_str(), socket_s.as_str()];
    match watt_elevate::spawn_self_as_admin(&args, Some(SPAWN_PROMPT)) {
        Ok(()) => Ok(()),
        Err(watt_elevate::ElevateError::Cancelled) => Err(PrivHelperError::Cancelled),
        Err(watt_elevate::ElevateError::Unsupported) => Err(PrivHelperError::NotSupported),
        Err(e) => Err(PrivHelperError::Elevation(e.to_string())),
    }
}

fn wait_ready(socket_path: &Path, timeout: Duration) -> Result<UnixStream, PrivHelperError> {
    let deadline = Instant::now() + timeout;
    loop {
        match UnixStream::connect(socket_path) {
            Ok(stream) => return Ok(stream),
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return Err(PrivHelperError::Timeout),
        }
    }
}

fn do_request(
    stream: &mut UnixStream,
    pending: &mut Vec<u8>,
    req: &Request,
) -> Result<(Response, Option<RawFd>), PrivHelperError> {
    let bytes = encode_request(req).map_err(PrivHelperError::Protocol)?;
    stream
        .write_all(&bytes)
        .map_err(|e| PrivHelperError::Io(format!("向特权助手发送请求失败: {e}")))?;
    let _ = stream.flush();
    if matches!(req, Request::Listen { .. }) {
        read_response_with_fd(stream, pending)
    } else {
        read_response_line(stream, pending).map(|r| (r, None))
    }
}

fn read_response_line(
    stream: &mut UnixStream,
    pending: &mut Vec<u8>,
) -> Result<Response, PrivHelperError> {
    loop {
        if let Some(pos) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            return decode_response(&line[..line.len() - 1]).map_err(PrivHelperError::Protocol);
        }
        let mut tmp = [0u8; 1024];
        match stream.read(&mut tmp) {
            Ok(0) => return Err(PrivHelperError::Io("特权助手连接已断开".into())),
            Ok(n) => pending.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(PrivHelperError::Io(format!("读取特权助手响应失败: {e}"))),
        }
    }
}

/// `Listen` 的响应：`Response` 行与 listener fd 在同一次 `sendmsg` 中到达
fn read_response_with_fd(
    stream: &mut UnixStream,
    pending: &mut Vec<u8>,
) -> Result<(Response, Option<RawFd>), PrivHelperError> {
    // 正常不会有残留整行；若真有，说明协议错位，直接解析并（因无 fd）让上层报错
    if let Some(pos) = pending.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = pending.drain(..=pos).collect();
        let resp = decode_response(&line[..line.len() - 1]).map_err(PrivHelperError::Protocol)?;
        return Ok((resp, None));
    }
    let mut tmp = [0u8; 2048];
    let (n, fd) = fdpass::recv_with_fd(stream.as_raw_fd(), &mut tmp)
        .map_err(|e| PrivHelperError::Io(format!("接收特权助手响应失败: {e}")))?;
    if n == 0 {
        return Err(PrivHelperError::Io("特权助手连接已断开".into()));
    }
    pending.extend_from_slice(&tmp[..n]);
    let pos = match pending.iter().position(|b| *b == b'\n') {
        Some(p) => p,
        None => {
            if let Some(got) = fd {
                // SAFETY: 收到的 fd 无归属，此处失败路径必须关闭
                unsafe { libc::close(got) };
            }
            return Err(PrivHelperError::Protocol(
                "特权助手响应缺少换行，协议错位".into(),
            ));
        }
    };
    let line: Vec<u8> = pending.drain(..=pos).collect();
    let resp = decode_response(&line[..line.len() - 1]).map_err(PrivHelperError::Protocol)?;
    Ok((resp, fd))
}

fn close_opt(fd: Option<RawFd>) {
    if let Some(fd) = fd {
        // SAFETY: fd 为 SCM_RIGHTS 收到且未被接管的描述符
        unsafe { libc::close(fd) };
    }
}

pub(crate) fn bind_privileged_listener(
    ip: IpAddr,
    port: u16,
) -> Result<std::net::TcpListener, PrivHelperError> {
    let req = Request::Listen {
        ip: ip.to_string(),
        port,
    };
    let (resp, fd) = send_and_recv(&req)?;
    match resp {
        Response::Ok => match fd {
            // SAFETY: fd 由 SCM_RIGHTS 复制进本进程，所有权转移给 TcpListener（drop 时关闭）
            Some(fd) => Ok(unsafe { std::net::TcpListener::from_raw_fd(fd) }),
            None => Err(PrivHelperError::Protocol(
                "特权助手未随响应传回 listener fd".into(),
            )),
        },
        Response::Error { message } => {
            close_opt(fd);
            Err(PrivHelperError::Rejected(message))
        }
        other => {
            close_opt(fd);
            Err(PrivHelperError::Protocol(format!(
                "特权助手返回意外响应: {other:?}"
            )))
        }
    }
}

pub(crate) fn hosts_write(content: &str) -> Result<(), PrivHelperError> {
    // 客户端先跑同一份校验：内容非法时立刻失败，不必拉起 helper / 弹密码框
    validate_hosts_content(content).map_err(PrivHelperError::Rejected)?;
    let req = Request::HostsWrite {
        content: content.to_string(),
    };
    match send_and_recv(&req)?.0 {
        Response::Ok => Ok(()),
        Response::Error { message } => Err(PrivHelperError::Rejected(message)),
        other => Err(PrivHelperError::Protocol(format!(
            "特权助手返回意外响应: {other:?}"
        ))),
    }
}

/// App 退出：在**已有连接**上发送 Shutdown（绝不为此拉起 helper / 弹密码框）。
///
/// 即使请求丢失，进程退出时内核关闭 socket，helper 读到 EOF 也会自杀。
pub(crate) fn shutdown_helper() {
    if let Ok(mut st) = STATE.lock() {
        if let Some(stream) = st.stream.as_mut() {
            if let Ok(bytes) = encode_request(&Request::Shutdown) {
                let _ = stream.write_all(&bytes);
                let _ = stream.flush();
            }
        }
        st.stream = None;
        st.pending.clear();
    }
}
