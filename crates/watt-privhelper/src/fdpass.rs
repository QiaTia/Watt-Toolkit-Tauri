//! Unix socket 的 fd 传递（`SCM_RIGHTS`）与对端身份校验（`getpeereid`）。
//!
//! 只用 libc 原始调用，不引入 nix 等重依赖。控制缓冲区按 8 字节对齐分配，
//! 避免 `cmsghdr` 对齐要求未满足（UB）。

use std::io;
use std::os::fd::RawFd;

/// 控制缓冲区大小：`CMSG_SPACE(sizeof(RawFd))` 向上取整为 `u64` 个数
fn cmsg_buf_u64_len() -> usize {
    // SAFETY: CMSG_SPACE 是纯计算函数
    let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    space.div_ceil(8)
}

/// 通过 `SCM_RIGHTS` 把 `fd` 随一段数据一起发送（`sendmsg`）。
///
/// 返回实际发送的数据字节数。控制消息不保证被全部发送（Linux/macOS 上通常整条发出）；
/// 调用方应保证 `data` 足够小（我们的响应行只有几十到几百字节），并自行关闭 `fd`。
pub fn send_with_fd(sock: RawFd, data: &[u8], fd: RawFd) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };
    // SAFETY: 缓冲区长度按 CMSG_SPACE 计算，且按 u64 对齐
    let mut cmsg_buf = vec![0u64; cmsg_buf_u64_len()];
    // SAFETY: msghdr 是全零初始化的 POD 结构；随后逐字段赋值
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = (cmsg_buf.len() * 8) as _;

    // SAFETY: 控制缓冲区足够容纳一个 fd 的 cmsg；CMSG_* 按 libc 约定使用
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(io::Error::other("SCM_RIGHTS 控制缓冲区不足"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
        std::ptr::copy_nonoverlapping(
            &fd as *const RawFd as *const u8,
            libc::CMSG_DATA(cmsg),
            size_of::<RawFd>(),
        );
        let n = libc::sendmsg(sock, &msg, 0);
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

/// 接收数据并取回 `SCM_RIGHTS` 携带的 fd（没有附带时返回 `None`）。
///
/// `buf` 填不满没问题：调用方按换行符在已有缓冲里切分。若控制消息被截断
///（`MSG_CTRUNC`）直接报错——为避免把「半个 fd」当正常响应处理。
pub fn recv_with_fd(sock: RawFd, buf: &mut [u8]) -> io::Result<(usize, Option<RawFd>)> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    let mut cmsg_buf = vec![0u64; cmsg_buf_u64_len()];
    // SAFETY: msghdr 全零初始化后逐字段赋值
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = (cmsg_buf.len() * 8) as _;

    // SAFETY: iov 与控制缓冲区在调用期间有效
    let n = unsafe { libc::recvmsg(sock, &mut msg, 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("SCM_RIGHTS 控制消息被截断"));
    }
    if n == 0 {
        return Ok((0, None));
    }

    let mut received: Option<RawFd> = None;
    // SAFETY: 依次遍历 msg 中的 cmsg 链
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let mut got: RawFd = -1;
                std::ptr::copy_nonoverlapping(
                    libc::CMSG_DATA(cmsg),
                    &mut got as *mut RawFd as *mut u8,
                    size_of::<RawFd>(),
                );
                if got >= 0 {
                    if let Some(prev) = received.replace(got) {
                        // 多个 fd 时只取第一个，其余关闭避免泄漏
                        libc::close(prev);
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok((n as usize, received))
}

/// 对端有效 uid（`getpeereid`）。服务端用它确认连接来自启动 helper 的那个用户。
pub fn peer_uid(sock: RawFd) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: uid/gid 为栈上可写变量
    let rc = unsafe { libc::getpeereid(sock, &mut uid, &mut gid) };
    if rc != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixStream;

    #[test]
    fn passes_fd_over_socketpair() {
        let (a, b) = UnixStream::pair().expect("socketpair");
        let file = std::fs::File::open("/etc/hosts").expect("打开 /etc/hosts");
        let ino = file.metadata().expect("metadata").ino();

        let sent = send_with_fd(a.as_raw_fd(), b"hello\n", file.as_raw_fd()).expect("sendmsg");
        assert_eq!(sent, 6);

        let mut buf = [0u8; 64];
        let (n, fd) = recv_with_fd(b.as_raw_fd(), &mut buf).expect("recvmsg");
        assert_eq!(&buf[..n], b"hello\n");
        let fd = fd.expect("应随数据收到 fd");
        // SAFETY: fd 为刚接收的有效描述符，交由 File 托管关闭
        let received = unsafe { std::fs::File::from_raw_fd(fd) };
        assert_eq!(received.metadata().expect("metadata").ino(), ino);
    }

    #[test]
    fn recv_without_fd_returns_none() {
        let (mut a, b) = UnixStream::pair().expect("socketpair");
        a.write_all(b"plain\n").expect("write");
        let mut buf = [0u8; 64];
        let (n, fd) = recv_with_fd(b.as_raw_fd(), &mut buf).expect("recvmsg");
        assert_eq!(&buf[..n], b"plain\n");
        assert!(fd.is_none());
    }

    #[test]
    fn peer_uid_matches_current_user() {
        let (a, b) = UnixStream::pair().expect("socketpair");
        // SAFETY: getuid 无副作用
        let expected = unsafe { libc::getuid() };
        assert_eq!(peer_uid(a.as_raw_fd()).expect("getpeereid"), expected);
        assert_eq!(peer_uid(b.as_raw_fd()).expect("getpeereid"), expected);
    }
}
