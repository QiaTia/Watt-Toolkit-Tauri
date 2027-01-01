//! macOS 特权 helper（方案 B）：一次性管理员授权的特权进程 + Unix socket 协议。
//!
//! 背景（见 `doc/macos-privilege-plan.md`）：macOS 上监听 443 属于特权端口绑定，
//! 非 root 进程必然 `EACCES`；`osascript ... with administrator privileges` 只能以
//! root 执行一条命令，无法让已运行的普通进程获得绑定权。因此 Hosts 模式需要：
//!
//! - App 仍以**普通权限**运行全部业务逻辑（TLS/MITM/规则/转发）；
//! - helper 由 App 经 osascript 提权启动（每次 App 生命周期最多一次密码框），
//!   只提供白名单操作：① 绑定回环特权端口并通过 `SCM_RIGHTS` 把 listener fd 交回；
//!   ② 校验标记块后原子替换 `/etc/hosts` 并刷新 DNS 缓存；③ 退出；
//! - 安全边界：socket 在用户数据目录（目录属主/权限校验）、socket 0600 归调用用户、
//!   每条连接 `getpeereid` 核对对端 uid、/etc/hosts 路径写死、不接受任意命令；
//!   App 退出（EOF/Shutdown）helper 立即退出，不留常驻后门。
//!
//! 非 macOS 平台编译为空壳（各接口返回未支持），保证 workspace 全平台可编可测。

pub mod protocol;

#[cfg(target_os = "macos")]
mod client;
#[cfg(target_os = "macos")]
mod fdpass;
#[cfg(target_os = "macos")]
mod server;

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;

pub use protocol::{
    is_helper_invocation, parse_helper_args, validate_hosts_content, validate_socket_path_form,
    HelperArgs, Request, Response, HELPER_FLAG, MAX_HOSTS_BYTES, PROTOCOL_VERSION,
    SOCKET_FILE_NAME,
};

/// helper 相关错误（App 侧）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivHelperError {
    /// 当前平台不支持
    NotSupported,
    /// 尚未 configure（非 App 宿主环境，例如未装配服务的单测）
    NotConfigured,
    /// 用户在提权弹窗中取消
    Cancelled,
    /// helper 启动后等待 socket 就绪超时
    Timeout,
    /// helper 校验拒绝 / 操作失败（服务端 Error 响应）
    Rejected(String),
    /// 提权命令本身失败（osascript 报错等）
    Elevation(String),
    /// socket / 系统调用失败或连接断开
    Io(String),
    /// 协议解析失败
    Protocol(String),
}

impl fmt::Display for PrivHelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSupported => f.write_str("当前平台不支持特权助手"),
            Self::NotConfigured => f.write_str("特权助手尚未初始化（缺少数据目录配置）"),
            Self::Cancelled => f.write_str("已取消管理员授权，未启用特权操作"),
            Self::Timeout => f.write_str("特权助手启动超时（等待就绪超过 15 秒），请重试"),
            Self::Rejected(msg) => write!(f, "特权助手拒绝请求: {msg}"),
            Self::Elevation(msg) => write!(f, "请求管理员权限失败: {msg}"),
            Self::Io(msg) => write!(f, "特权助手通信失败: {msg}"),
            Self::Protocol(msg) => write!(f, "特权助手协议错误: {msg}"),
        }
    }
}

impl std::error::Error for PrivHelperError {}

/// 配置 helper socket 路径（App 启动时调用一次；必须位于当前用户数据目录下的 `helper.sock`）
pub fn configure(socket_path: PathBuf) {
    #[cfg(target_os = "macos")]
    client::configure(socket_path);
    #[cfg(not(target_os = "macos"))]
    let _ = socket_path;
}

/// 是否已配置 socket 路径（App 宿主环境为 true；hosts/engine 据此决定是否走 helper）
pub fn is_configured() -> bool {
    #[cfg(target_os = "macos")]
    {
        client::is_configured()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// 当前进程是否以 `--watt-helper` 方式被拉起（必须在 GUI 初始化之前判断）
pub fn helper_mode_requested() -> bool {
    let args: Vec<String> = std::env::args().collect();
    is_helper_invocation(&args)
}

/// 进入 helper 服务端模式（阻塞直到退出）；返回进程退出码
pub fn run_helper_from_args() -> i32 {
    #[cfg(target_os = "macos")]
    {
        server::run_from_env_args()
    }
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("watt-privhelper 仅支持 macOS");
        2
    }
}

/// 向 helper 申请绑定回环特权端口，返回已绑定的 listener（fd 经 `SCM_RIGHTS` 传回）
pub fn bind_privileged_listener(
    ip: IpAddr,
    port: u16,
) -> Result<std::net::TcpListener, PrivHelperError> {
    #[cfg(target_os = "macos")]
    {
        client::bind_privileged_listener(ip, port)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ip, port);
        Err(PrivHelperError::NotSupported)
    }
}

/// 经 helper 以 root 原子替换 `/etc/hosts` 并刷新 DNS 缓存（内容须通过标记块校验）
pub fn hosts_write(content: &str) -> Result<(), PrivHelperError> {
    #[cfg(target_os = "macos")]
    {
        client::hosts_write(content)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = content;
        Err(PrivHelperError::NotSupported)
    }
}

/// App 退出时通知 helper 退出（best-effort；不会为此拉起 helper 或弹密码框）
pub fn shutdown_helper() {
    #[cfg(target_os = "macos")]
    {
        client::shutdown_helper();
    }
}
