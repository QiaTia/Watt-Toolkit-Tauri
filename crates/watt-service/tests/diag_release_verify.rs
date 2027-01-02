//! diag：对线上 Release 产物做 minisign 真实验签（对齐 `diag_*` 惯例，`#[ignore]`）。
//!
//! 验收真实发布链路：下载 Release 的安装包与 `.sig` 资产后，
//! 用本 crate 的 `verify_package_signature` + 内置公钥走与更新器完全相同的校验路径。
//!
//! 用法（路径/信息经环境变量注入，缺省即跳过）：
//! ```bash
//! WATT_VERIFY_FILE=/tmp/watt-x64.exe \
//! WATT_VERIFY_SIG=/tmp/watt-x64.exe.sig \
//! WATT_VERIFY_VERSION=1.0.0-gpui.1 \
//! cargo test -p watt-service --test diag_release_verify -- --ignored --nocapture
//! ```
//!
//! - `WATT_VERIFY_FILE`：已下载的安装包路径（任意平台产物）
//! - `WATT_VERIFY_SIG`：对应 `.sig` 资产内容（Release 资产为 base64 包裹形态，
//!   与 latest.json `signature` 字段同源；亦兼容 minisign 签名原文）
//! - `WATT_VERIFY_VERSION`：期望版本（可选；`.sig` 的 trusted comment 仅含 file 字段时不校验版本）

use base64::Engine as _;
use watt_service::update::{verify_package_signature, UPDATE_PUBKEY};

#[test]
#[ignore = "需要真实 Release 产物路径（见模块文档）"]
fn diag_verify_release_asset_signature() {
    let Ok(file_path) = std::env::var("WATT_VERIFY_FILE") else {
        eprintln!("未设置 WATT_VERIFY_FILE，跳过（常规 CI 不跑）");
        return;
    };
    let sig_path = std::env::var("WATT_VERIFY_SIG").expect("需要 WATT_VERIFY_SIG");
    let version = std::env::var("WATT_VERIFY_VERSION").unwrap_or_default();

    let data = std::fs::read(&file_path).expect("安装包可读");
    println!("安装包: {file_path}（{} bytes）", data.len());

    // Release 的 `.sig` 资产与 latest.json signature 字段同源：base64 包裹的 minisign 签名文本。
    // 兼容两种形态：base64 解码成功且还原出签名头即用解码结果，否则按原文处理。
    let sig_raw = std::fs::read_to_string(&sig_path).expect("签名文件可读");
    let sig_text = base64::engine::general_purpose::STANDARD
        .decode(sig_raw.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .filter(|t| t.starts_with("untrusted comment"))
        .unwrap_or_else(|| sig_raw.trim().to_string());
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(&sig_text);
    println!("签名 trusted comment:");
    for line in sig_text.lines().skip(2) {
        if line.starts_with("trusted comment:") {
            println!("  {line}");
        }
    }

    verify_package_signature(&data, &sig_b64, UPDATE_PUBKEY, &version, false)
        .expect("Release 产物 minisign 验签应通过");
    println!("验签通过（内置公钥 F8B6FE7D7DB215C6，与更新器同路径）");
}
