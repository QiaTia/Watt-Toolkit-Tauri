//! minisign 验签（与 Tauri updater 契约兼容）。
//!
//! Tauri CLI 生成的 `latest.json` 中 `signature` 字段是「minisign `.sig` 文件全文」的
//! base64；`tauri.conf.json` 的 `pubkey` 是「minisign 公钥文件全文」的 base64。
//! 两者都要先外层 base64 解码成文本，再交给 `minisign-verify` 解析。旧版 Tauri CLI
//! 产出的签名不带 `version:` trusted comment，这里按插件默认行为兼容（允许缺省，
//! 但出现时必须与清单版本一致，防止「新版本号 + 旧安装包」的降级错配）。

use base64::Engine as _;
use minisign_verify::{PublicKey, Signature};

/// 更新验签公钥：与历史 Tauri 0.6.0 内置 `plugins.updater.pubkey` 一致
/// （内容为 minisign 公钥文件的 base64，保证存量用户静默升级链不断）。
pub const UPDATE_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEY4QjZGRTdEN0RCMjE1QzYKUldUR0ZiSjlmZjYyK040aFJqV1JLZU5Jc1J5Ui9WbVdKdlJoNW5HVEdNNWgwb1hiK0lzUzBRNkYK";

fn decode_base64_text(encoded: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| format!("base64 解码失败: {e}"))?;
    String::from_utf8(bytes).map_err(|e| format!("base64 内容不是 UTF-8: {e}"))
}

/// 从 trusted comment 中读取 `version:<semver>` 字段（Tauri CLI 用制表符分隔多个字段）。
fn signed_version(trusted_comment: &str) -> Option<&str> {
    trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
}

fn verify_signed_version(
    trusted_comment: &str,
    announced_version: &str,
    require_signed_version: bool,
) -> Result<(), String> {
    let Some(signed) = signed_version(trusted_comment) else {
        return if require_signed_version {
            Err("更新签名未包含版本号（trusted comment 缺少 version 字段）".to_string())
        } else {
            Ok(())
        };
    };
    // 与 Tauri 一致：按 semver 比较（`1.2.3` 与 `v1.2.3` 等价），非法 semver 退回字面量比较
    let matches = match (
        semver::Version::parse(signed.trim_start_matches('v')),
        semver::Version::parse(announced_version.trim_start_matches('v')),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => signed == announced_version,
    };
    if matches {
        Ok(())
    } else {
        Err(format!(
            "更新包签名版本（{signed}）与清单版本（{announced_version}）不一致，已拒绝安装"
        ))
    }
}

/// 校验安装包字节流的 minisign 签名，并核对签名绑定的版本号。
///
/// - `signature_b64`：`latest.json` 中 `platforms.<target>.signature` 原值（base64 包裹的 `.sig` 文本）
/// - `pubkey_b64`：`UPDATE_PUBKEY` 形式（base64 包裹的 minisign 公钥文本）
/// - `require_signed_version`：为 true 时签名 trusted comment 必须带 `version:` 字段
pub fn verify_package_signature(
    data: &[u8],
    signature_b64: &str,
    pubkey_b64: &str,
    announced_version: &str,
    require_signed_version: bool,
) -> Result<(), String> {
    let pubkey_text = decode_base64_text(pubkey_b64).map_err(|e| format!("公钥{e}"))?;
    let public_key = PublicKey::decode(&pubkey_text).map_err(|e| format!("公钥解析失败: {e}"))?;

    let signature_text = decode_base64_text(signature_b64).map_err(|e| format!("签名{e}"))?;
    let signature = Signature::decode(&signature_text).map_err(|e| format!("签名解析失败: {e}"))?;

    // allow_legacy=true：兼容早期非预哈希（`Ed`）签名；Tauri 插件同样传 true
    public_key
        .verify(data, &signature, true)
        .map_err(|e| format!("minisign 验签失败: {e}"))?;

    // 只有验签通过后 trusted comment 才可信（全局签名覆盖它）
    verify_signed_version(
        signature.trusted_comment(),
        announced_version,
        require_signed_version,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    // 用一次性密钥 `tauri signer sign --app-version 2.0.0` 对 payload `test` 生成的向量
    // （取自 tauri-plugin-updater 的离线测试，验证与 Tauri 签名格式完全互通）。
    const TAURI_PUBKEY: &str = "untrusted comment: minisign public key: A49EF4746FA6E6D7\nRWTX5qZvdPSepDGWg2bz8n6ArQnBMwgQK1geVosorcbLzcunD+KJ+cYe";
    const TAURI_SIGNATURE: &str = "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==";

    // minisign-verify 公开的通用测试向量：预哈希签名，trusted comment 不含 version
    const UNVERSIONED_PUBKEY: &str = "untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const UNVERSIONED_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1633700835\tfile:test\tprehashed\nwLMDjy9FLAuxZ3q4NlEvkgtyhrr0gtTu6KC4KBJdITbbOeAi1zBIYo0v4iTgt8jJpIidRJnp94ABQkJAgAooBQ==";

    // 同一公钥的旧式（非预哈希 `Ed`）签名向量
    const LEGACY_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\ntrusted comment: timestamp:1555779966\tfile:test\nQtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";

    #[test]
    fn bundled_pubkey_is_well_formed() {
        let text = decode_base64_text(UPDATE_PUBKEY).expect("内置公钥 base64 应可解码");
        assert!(text.starts_with("untrusted comment: minisign public key: F8B6FE7D7DB215C6"));
        assert!(text.contains("\nRWT"));
        PublicKey::decode(&text).expect("内置公钥应为合法 minisign 公钥");
    }

    #[test]
    fn accepts_tauri_signed_payload_with_matching_version() {
        let sig = encode(TAURI_SIGNATURE);
        let pubkey = encode(TAURI_PUBKEY);
        verify_package_signature(b"test", &sig, &pubkey, "2.0.0", true).expect("应验签通过");
        // semver 等价写法（v 前缀）同样视为匹配
        verify_package_signature(b"test", &sig, &pubkey, "v2.0.0", true).expect("应验签通过");
    }

    #[test]
    fn rejects_tampered_payload() {
        let sig = encode(TAURI_SIGNATURE);
        let pubkey = encode(TAURI_PUBKEY);
        let err = verify_package_signature(b"tesT", &sig, &pubkey, "2.0.0", true)
            .expect_err("篡改载荷必须被拒绝");
        assert!(err.contains("minisign 验签失败"), "错误信息不符: {err}");
    }

    #[test]
    fn rejects_version_mismatch() {
        let sig = encode(TAURI_SIGNATURE);
        let pubkey = encode(TAURI_PUBKEY);
        let err = verify_package_signature(b"test", &sig, &pubkey, "2.0.1", true)
            .expect_err("版本不一致必须被拒绝");
        assert!(err.contains("不一致"), "错误信息不符: {err}");
    }

    #[test]
    fn rejects_wrong_public_key() {
        let sig = encode(UNVERSIONED_SIGNATURE);
        let pubkey = encode(TAURI_PUBKEY);
        let err = verify_package_signature(b"test", &sig, &pubkey, "2.0.0", false)
            .expect_err("公钥不匹配必须被拒绝");
        assert!(err.contains("minisign 验签失败"), "错误信息不符: {err}");
    }

    #[test]
    fn versionless_signature_is_compatible_unless_required() {
        let sig = encode(UNVERSIONED_SIGNATURE);
        let pubkey = encode(UNVERSIONED_PUBKEY);
        verify_package_signature(b"test", &sig, &pubkey, "2.0.0", false)
            .expect("缺省 version 字段的历史签名应兼容");
        let err = verify_package_signature(b"test", &sig, &pubkey, "2.0.0", true)
            .expect_err("强制要求 version 时应拒绝");
        assert!(err.contains("缺少 version"), "错误信息不符: {err}");
    }

    #[test]
    fn accepts_legacy_non_prehashed_signature() {
        let sig = encode(LEGACY_SIGNATURE);
        let pubkey = encode(UNVERSIONED_PUBKEY);
        verify_package_signature(b"test", &sig, &pubkey, "1.0.0", false)
            .expect("旧式 Ed 签名应兼容");
    }

    #[test]
    fn rejects_malformed_base64() {
        let err =
            verify_package_signature(b"x", "not-base64!!", &encode(TAURI_PUBKEY), "1.0.0", false)
                .expect_err("非法 base64 应报错");
        assert!(err.contains("base64"), "错误信息不符: {err}");
    }
}
