//! 集成测试共享助手。

use std::time::Duration;

/// 建立到本机测试端口的 TCP 连接，对 WinSock 10055（WSAENOBUFS：非分页缓冲
/// 瞬时耗尽——CI runner 短时间大量并发建连后的环境性抖动，已两次打红
/// Windows job）按指数退避重试。
///
/// 只对 `raw_os_error() == Some(10055)` 重试：这是纯环境性错误，重试它不会
/// 掩盖任何真实语义缺陷；其余错误（连接拒绝、超时等）立即 panic 保持原有
/// 失败语义。总退避约 2.3s，远小于用例自身的 10s `with_timeout`。
pub async fn connect_retry<A: tokio::net::ToSocketAddrs + Clone + std::fmt::Debug>(
    addr: A,
) -> tokio::net::TcpStream {
    const DELAYS_MS: [u64; 5] = [100, 200, 400, 800, 800];
    for (attempt, delay) in DELAYS_MS.iter().enumerate() {
        match tokio::net::TcpStream::connect(addr.clone()).await {
            Ok(stream) => return stream,
            Err(e) if e.raw_os_error() == Some(10055) => {
                eprintln!(
                    "[connect_retry] 第 {} 次连接 {addr:?} 遇 WSAENOBUFS(10055)，{delay}ms 后重试",
                    attempt + 1
                );
                tokio::time::sleep(Duration::from_millis(*delay)).await;
            }
            Err(e) => panic!("连接 {addr:?} 失败: {e}"),
        }
    }
    // 退避轮次耗尽后做最后一次尝试，仍失败则如实报错
    match tokio::net::TcpStream::connect(addr.clone()).await {
        Ok(stream) => stream,
        Err(e) => panic!("连接 {addr:?} 失败（已重试 {} 次）: {e}", DELAYS_MS.len()),
    }
}
