//! helper 协议与纯校验函数（跨平台编译/单测，不依赖 macOS API）。
//!
//! 线协议：Unix socket 上的 JSON Lines（一请求一行一响应一行）。
//! `Listen` 的响应与 SCM_RIGHTS 携带的 listener fd 在同一次 `sendmsg` 中到达。
//! 安全相关的校验（hosts 内容、socket 路径形态、helper 参数）集中在这里，
//! 客户端与服务端共用同一份实现，且都能在 Windows 上单测。

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 协议版本：App 与 helper 版本不一致（升级中途旧 helper 仍驻留）时拒绝请求，
/// 避免按旧语义误解释新请求。变更 Request 语义时必须递增。
pub const PROTOCOL_VERSION: u32 = 1;

/// 单条请求（含换行前）最大字节数：hosts 上限 50MB + JSON 转义余量
pub const MAX_REQUEST_BYTES: usize = MAX_HOSTS_BYTES + 4 * 1024 * 1024;
/// `/etc/hosts` 允许写入的最大字节数（与 `watt_hosts::MAX_FILE_LENGTH` 一致）
pub const MAX_HOSTS_BYTES: usize = 52_428_800;

/// helper 启动参数标记：`<exe> --watt-helper <uid> <socket-path>`
pub const HELPER_FLAG: &str = "--watt-helper";
/// helper 固定 socket 文件名（不接受任意文件名）
pub const SOCKET_FILE_NAME: &str = "helper.sock";
/// helper 日志文件名（与 socket 同目录，便于实机排查）
pub const LOG_FILE_NAME: &str = "helper.log";

/// hosts 标记（与 `watt_hosts` 的常量保持一致；此处独立定义避免依赖环）
pub const MARK_START: &str = "# Steam++ Start";
pub const MARK_END: &str = "# Steam++ End";
pub const BACKUP_MARK_START: &str = "# Steam++ Backup Start";
pub const BACKUP_MARK_END: &str = "# Steam++ Backup End";

/// 请求（`{"op": "...", ...}`）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// 探活（不改变任何状态，也不计入「App 活跃」判定）
    Ping,
    /// 绑定回环特权端口；响应与 SCM_RIGHTS listener fd 同批到达
    Listen { ip: String, port: u16 },
    /// 原子替换 `/etc/hosts`（仅系统路径；内容须通过 [`validate_hosts_content`]）
    HostsWrite { content: String },
    /// 仅刷新 DNS 缓存
    FlushDns,
    /// App 退出：helper 回复后退出
    Shutdown,
}

/// 响应（`{"status": "...", ...}`）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Pong { version: u32 },
    Ok,
    Error { message: String },
}

fn encode_line<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn encode_request(req: &Request) -> Result<Vec<u8>, String> {
    encode_line(req)
}

pub fn encode_response(resp: &Response) -> Result<Vec<u8>, String> {
    encode_line(resp)
}

/// 解析一行请求（不含换行符）
pub fn decode_request(line: &[u8]) -> Result<Request, String> {
    serde_json::from_slice(line).map_err(|e| format!("请求解析失败: {e}"))
}

/// 解析一行响应（不含换行符）
pub fn decode_response(line: &[u8]) -> Result<Response, String> {
    serde_json::from_slice(line).map_err(|e| format!("响应解析失败: {e}"))
}

/// helper 启动参数
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperArgs {
    /// 发起调用的普通用户 uid（socket 归该用户所有、只接受该用户连接）
    pub uid: u32,
    /// socket 绝对路径（父目录须为调用用户所有的数据目录，服务端另行校验）
    pub socket_path: PathBuf,
}

/// 当前进程是否以 helper 模式被拉起。
///
/// 只看 `argv[1]`：参数不完整也算 helper 模式，由 [`parse_helper_args`] 报错退出，
/// 绝不能掉回 GUI 分支（否则 root 下会再起一个完整的界面进程）。
pub fn is_helper_invocation(args: &[String]) -> bool {
    args.get(1).map(|a| a == HELPER_FLAG).unwrap_or(false)
}

/// 解析并校验 helper 启动参数
pub fn parse_helper_args(args: &[String]) -> Result<HelperArgs, String> {
    if !is_helper_invocation(args) {
        return Err("不是 --watt-helper 调用".into());
    }
    if args.len() != 4 {
        return Err(format!(
            "helper 参数个数错误：期望 `{HELPER_FLAG} <uid> <socket-path>`，实际 {} 个参数",
            args.len()
        ));
    }
    let uid: u32 = args[2]
        .parse()
        .map_err(|_| format!("helper uid 参数非法: {:?}", args[2]))?;
    let socket_path = PathBuf::from(&args[3]);
    validate_socket_path_form(&socket_path)?;
    Ok(HelperArgs { uid, socket_path })
}

/// 只校验 socket 路径的**形态**：绝对路径、文件名固定 `helper.sock`、不含 `..`。
///
/// 文件系统层面的校验（父目录存在、属主为 uid、其他用户不可写）在服务端做。
pub fn validate_socket_path_form(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("helper socket 必须是绝对路径: {}", path.display()));
    }
    if path.file_name().and_then(|n| n.to_str()) != Some(SOCKET_FILE_NAME) {
        return Err(format!(
            "helper socket 文件名必须为 {SOCKET_FILE_NAME}: {}",
            path.display()
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "helper socket 路径不允许包含 `..`: {}",
            path.display()
        ));
    }
    Ok(())
}

/// 校验 helper 允许写入 `/etc/hosts` 的内容。
///
/// helper 运行在 root，写入目标固定为 `/etc/hosts`（不接受路径参数）。为防被当作
/// 「任意改 hosts」的工具，只接受两种形态（与 `watt-hosts` 标记块算法输出一致）：
///
/// - **安装态**：恰好一组 `# Steam++ Start` / `# Steam++ End`，且 Start 在 End 之前；
/// - **还原态**：不含任何 `# Steam++` 标记（加速已完全摘除后的干净 hosts）。
///
/// 拒绝：超长、NUL 字节、只写一半标记、标记重复、顺序颠倒。
pub fn validate_hosts_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_HOSTS_BYTES {
        return Err(format!(
            "hosts 内容超过 {MAX_HOSTS_BYTES} 字节上限（实际 {}）",
            content.len()
        ));
    }
    if content.as_bytes().contains(&0) {
        return Err("hosts 内容包含 NUL 字节，拒绝写入".into());
    }

    let mut start_count = 0usize;
    let mut end_count = 0usize;
    let mut backup_count = 0usize;
    let mut start_idx: Option<usize> = None;
    let mut end_idx: Option<usize> = None;

    for (idx, raw) in content.lines().enumerate() {
        // 与 watt-hosts 的 GetMarkValue 识别规则一致：按空白分词后整体忽略大小写比较，
        // 只有「整行恰为标记」才算标记（用户自定义的 `# Steam++ Start xxx` 注释不算）。
        let split: Vec<&str> = raw.split_whitespace().collect();
        let joined = split.join(" ");
        if split.len() == 3 && joined.eq_ignore_ascii_case(MARK_START) {
            start_count += 1;
            if start_idx.is_none() {
                start_idx = Some(idx);
            }
        } else if split.len() == 3 && joined.eq_ignore_ascii_case(MARK_END) {
            end_count += 1;
            if end_idx.is_none() {
                end_idx = Some(idx);
            }
        } else if split.len() == 4
            && (joined.eq_ignore_ascii_case(BACKUP_MARK_START)
                || joined.eq_ignore_ascii_case(BACKUP_MARK_END))
        {
            backup_count += 1;
        }
    }

    // 还原态：四个标记全无
    if start_count == 0 && end_count == 0 && backup_count == 0 {
        return Ok(());
    }
    // 安装态：恰好一组且 Start 在 End 之前
    if start_count == 1 && end_count == 1 {
        if let (Some(s), Some(e)) = (start_idx, end_idx) {
            if s < e {
                return Ok(());
            }
        }
    }
    Err(format!(
        "hosts 标记块不合法（Start×{start_count} End×{end_count} Backup×{backup_count}），拒绝写入"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn request_roundtrip_all_variants() {
        let cases = vec![
            Request::Ping,
            Request::Listen {
                ip: "127.0.0.1".into(),
                port: 443,
            },
            Request::HostsWrite {
                content: "# a\n".into(),
            },
            Request::FlushDns,
            Request::Shutdown,
        ];
        for req in cases {
            let line = encode_request(&req).unwrap();
            assert!(line.ends_with(b"\n"));
            let decoded = decode_request(&line[..line.len() - 1]).unwrap();
            assert_eq!(decoded, req);
        }
    }

    #[test]
    fn response_roundtrip_all_variants() {
        for resp in [
            Response::Pong { version: 1 },
            Response::Ok,
            Response::Error {
                message: "拒绝".into(),
            },
        ] {
            let line = encode_response(&resp).unwrap();
            assert!(line.ends_with(b"\n"));
            assert_eq!(decode_response(&line[..line.len() - 1]).unwrap(), resp);
        }
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert!(decode_request(b"{").is_err());
        assert!(decode_request(b"{\"op\":\"unknown\"}").is_err());
        assert!(decode_response(b"not json").is_err());
    }

    #[test]
    fn helper_args_parsing() {
        // 绝对路径的形态随平台不同（Windows 需要盘符前缀），测试里按平台取一份
        let valid_socket = if cfg!(windows) {
            "C:/Users/u/Library/Application Support/net.steampp.watttoolkit/helper.sock"
        } else {
            "/Users/u/Library/Application Support/net.steampp.watttoolkit/helper.sock"
        };
        let a = args(&["app", "--watt-helper", "501", valid_socket]);
        assert!(is_helper_invocation(&a));
        let parsed = parse_helper_args(&a).unwrap();
        assert_eq!(parsed.uid, 501);
        assert!(parsed.socket_path.ends_with("helper.sock"));

        // 普通启动（无 flag / argv 不足）不是 helper 调用
        assert!(!is_helper_invocation(&args(&["app"])));
        assert!(!is_helper_invocation(&args(&["app", "--other"])));
        assert!(!is_helper_invocation(&[]));

        // 参数不完整 / uid 非法 / 路径形态非法都必须报错（不能掉回 GUI）
        assert!(parse_helper_args(&args(&["app", "--watt-helper"])).is_err());
        assert!(parse_helper_args(&args(&["app", "--watt-helper", "abc", valid_socket])).is_err());
        assert!(parse_helper_args(&args(&["app", "--watt-helper", "501", "relative/helper.sock"])).is_err());
        assert!(parse_helper_args(&args(&["app", "--watt-helper", "501", "/tmp/evil.sock"])).is_err());
        assert!(parse_helper_args(&args(&["app", "--watt-helper", "501", "/tmp/../etc/helper.sock"])).is_err());
    }

    #[test]
    fn hosts_content_validation() {
        // 还原态：干净 hosts 允许
        assert!(validate_hosts_content("127.0.0.1 localhost\n").is_ok());
        assert!(validate_hosts_content("").is_ok());
        // 安装态：恰好一组 Start/End 且顺序正确
        let install = "127.0.0.1 localhost\n# Steam++ Start\n127.0.0.1 github.com\n# Steam++ End\n";
        assert!(validate_hosts_content(install).is_ok());
        // 安装态 + 备份块
        let with_backup = format!("{install}{BACKUP_MARK_START}\n#127.0.0.1 github.com\n{BACKUP_MARK_END}\n");
        assert!(validate_hosts_content(&with_backup).is_ok());

        // 只有「整行恰为标记」才算标记：用户自定义的近似注释行不触发标记块判定
        assert!(validate_hosts_content("# Steam++ Start of my notes\n127.0.0.1 a\n").is_ok());

        // 只写一半 / 顺序颠倒 / 重复标记 → 拒绝
        assert!(validate_hosts_content("# Steam++ Start\n127.0.0.1 a.com\n").is_err());
        assert!(validate_hosts_content("# Steam++ End\n# Steam++ Start\n").is_err());
        assert!(validate_hosts_content("# Steam++ Start\n# Steam++ Start\n# Steam++ End\n").is_err());
        // 只有备份标记没有主标记 → 拒绝（半截残留）
        assert!(validate_hosts_content("# Steam++ Backup Start\n").is_err());
        // NUL 与超长拒绝
        assert!(validate_hosts_content("127.0.0.1 a\0b\n").is_err());
        let huge = "a".repeat(MAX_HOSTS_BYTES + 1);
        assert!(validate_hosts_content(&huge).is_err());
    }
}
