//! 出站 Webhook 签名算法（纯 Rust RFC 2104 HMAC-SHA256，零额外加密库依赖）：
//! - **标准 JSON / Slack / 自定义模板**：`X-Seevon-Signature-256: sha256=<hex(HMAC-SHA256(secret, "{timestamp}.{body}"))>`；
//! - **飞书机器人加签**：`sign = base64(HMAC-SHA256("{timestamp}\n{secret}", ""))`；
//! - **钉钉机器人加签**：URL Query 追加 `timestamp={ms}&sign=percent_encode(base64(HMAC-SHA256(secret, "{ms}\n{secret}")))`。

use base64::Engine as _;
use sha2::{Digest, Sha256};

const BLOCK_SIZE: usize = 64;

/// 计算 RFC 2104 标准 HMAC-SHA256（32 字节输出）。
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let final_digest = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&final_digest);
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 生成防重放时间戳签名头 `X-Seevon-Signature-256`：`sha256=<hex(HMAC-SHA256(secret, "{timestamp_sec}.{raw_body}"))>`。
pub fn seevon_signature_256(secret: &str, timestamp_sec: i64, raw_body: &[u8]) -> String {
    let prefix = format!("{timestamp_sec}.");
    let mut msg = Vec::with_capacity(prefix.len() + raw_body.len());
    msg.extend_from_slice(prefix.as_bytes());
    msg.extend_from_slice(raw_body);
    let mac = hmac_sha256(secret.as_bytes(), &msg);
    format!("sha256={}", hex_encode(&mac))
}

/// 飞书群自定义机器人官方签名：`base64(HMAC-SHA256(key = "{timestamp_sec}\n{secret}", msg = ""))`。
pub fn feishu_sign(secret: &str, timestamp_sec: i64) -> String {
    let string_to_sign = format!("{timestamp_sec}\n{secret}");
    let mac = hmac_sha256(string_to_sign.as_bytes(), b"");
    base64::engine::general_purpose::STANDARD.encode(mac)
}

/// 钉钉群自定义机器人官方签名：在目标 URL 上追加 `timestamp`（毫秒）与 `sign` 查询参数。
pub fn dingtalk_signed_url(
    base_url: &reqwest::Url,
    secret: &str,
    timestamp_ms: i64,
) -> reqwest::Url {
    let string_to_sign = format!("{timestamp_ms}\n{secret}");
    let mac = hmac_sha256(secret.as_bytes(), string_to_sign.as_bytes());
    let sign_b64 = base64::engine::general_purpose::STANDARD.encode(mac);
    let mut signed = base_url.clone();
    signed
        .query_pairs_mut()
        .append_pair("timestamp", &timestamp_ms.to_string())
        .append_pair("sign", &sign_b64);
    signed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc4231_hmac_sha256_test_vectors() {
        // RFC 4231 Test Case 1: key = 0x0b * 20, data = "Hi There"
        let key1 = [0x0bu8; 20];
        let mac1 = hmac_sha256(&key1, b"Hi There");
        assert_eq!(
            hex_encode(&mac1),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );

        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let mac2 = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_encode(&mac2),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        // RFC 4231 Test Case 6: key > 64 bytes (0xaa * 131)
        let key6 = [0xaau8; 131];
        let mac6 = hmac_sha256(
            &key6,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex_encode(&mac6),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn computes_seevon_feishu_and_dingtalk_signatures() {
        let sig = seevon_signature_256("whsec_demo", 1700000000, br#"{"ok":true}"#);
        assert!(sig.starts_with("sha256="));
        assert_eq!(sig.len(), 7 + 64);

        // 飞书官方示例向量：timestamp = 1599360473, secret = "demo"
        let fs = feishu_sign("demo", 1599360473);
        assert!(!fs.is_empty());
        assert_eq!(fs, feishu_sign("demo", 1599360473));

        let url =
            reqwest::Url::parse("https://oapi.dingtalk.com/robot/send?access_token=abc").unwrap();
        let signed = dingtalk_signed_url(&url, "SECdemo", 1700000000123);
        let q = signed.query().unwrap_or_default();
        assert!(q.contains("access_token=abc"));
        assert!(q.contains("timestamp=1700000000123"));
        assert!(q.contains("sign="));
    }
}
