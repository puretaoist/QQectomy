//! 密码原语：BIP-340 Schnorr（Nostr NIP-01）、NIP-19（npub/nsec）、
//! NIP-44 v2（secp256k1 ECDH + HKDF-SHA256 + ChaCha20 + HMAC-SHA256）
//! 与邮件端到端加密封装。全程纯 Rust 实现，零 OpenSSL 依赖。

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use bech32::{Bech32, Hrp};
use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use k256::elliptic_curve::sec1::FromEncodedPoint;
use k256::schnorr::{Signature, SigningKey, VerifyingKey};
use k256::{AffinePoint, EncodedPoint, ProjectivePoint, Scalar, SecretKey};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

const NIP44_VERSION: u8 = 2;
const NIP44_MIN_PLAINTEXT: usize = 1;
const NIP44_MAX_PLAINTEXT: usize = 65_535;

pub const EMAIL_E2EE_BEGIN: &str = "-----BEGIN QQECTOMY-E2EE-----";
pub const EMAIL_E2EE_END: &str = "-----END QQECTOMY-E2EE-----";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("无效密钥: {0}")]
    InvalidKey(String),
    #[error("无效 Bech32 编码: {0}")]
    InvalidBech32(String),
    #[error("加密失败: {0}")]
    Encrypt(String),
    #[error("解密失败: {0}")]
    Decrypt(String),
}

/// Nostr / EchoIM 身份密钥对（secp256k1）。
#[derive(Clone)]
pub struct EchoKeyPair {
    secret: [u8; 32],
    pubkey: [u8; 32],
}

impl EchoKeyPair {
    /// 生成全新随机密钥对。
    pub fn generate() -> Self {
        let sk = SigningKey::random(&mut OsRng);
        let secret: [u8; 32] = sk.to_bytes().into();
        let pubkey: [u8; 32] = sk.verifying_key().to_bytes().into();
        Self { secret, pubkey }
    }

    /// 从 64 位 hex 或 `nsec1...` 导入私钥。
    pub fn from_secret_str(input: &str) -> Result<Self, CryptoError> {
        let trimmed = input.trim();
        let bytes = if trimmed.starts_with("nsec1") {
            let (hrp, data) = bech32::decode(trimmed)
                .map_err(|e| CryptoError::InvalidBech32(e.to_string()))?;
            if hrp.as_str() != "nsec" {
                return Err(CryptoError::InvalidBech32(format!(
                    "期望 nsec 前缀，收到 {}",
                    hrp.as_str()
                )));
            }
            data
        } else {
            hex::decode(trimmed).map_err(|e| CryptoError::InvalidKey(e.to_string()))?
        };
        if bytes.len() != 32 {
            return Err(CryptoError::InvalidKey("私钥必须为 32 字节".to_string()));
        }
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&bytes);
        let sk = SigningKey::from_bytes(&secret)
            .map_err(|e| CryptoError::InvalidKey(e.to_string()))?;
        let pubkey: [u8; 32] = sk.verifying_key().to_bytes().into();
        Ok(Self { secret, pubkey })
    }

    pub fn secret_bytes(&self) -> [u8; 32] {
        self.secret
    }

    pub fn pubkey_bytes(&self) -> [u8; 32] {
        self.pubkey
    }

    pub fn pubkey_hex(&self) -> String {
        hex::encode(self.pubkey)
    }

    pub fn secret_hex(&self) -> String {
        hex::encode(self.secret)
    }

    pub fn npub(&self) -> String {
        encode_npub(&self.pubkey)
    }

    pub fn nsec(&self) -> String {
        let hrp = Hrp::parse("nsec").expect("valid hrp");
        bech32::encode::<Bech32>(hrp, &self.secret).expect("valid bech32")
    }

    /// 对 32 字节哈希执行 BIP-340 Schnorr 签名（用于 Nostr 事件 ID 签名）。
    pub fn sign_schnorr(&self, msg_hash: &[u8; 32]) -> Result<String, CryptoError> {
        let sk = SigningKey::from_bytes(&self.secret)
            .map_err(|e| CryptoError::InvalidKey(e.to_string()))?;
        let mut aux = [0u8; 32];
        OsRng.fill_bytes(&mut aux);
        let sig = sk
            .sign_raw(msg_hash, &aux)
            .map_err(|e| CryptoError::Encrypt(e.to_string()))?;
        Ok(hex::encode(sig.to_bytes()))
    }
}

/// 将 32B x-only 公钥编为 NIP-19 `npub1...`。
pub fn encode_npub(pubkey: &[u8; 32]) -> String {
    let hrp = Hrp::parse("npub").expect("valid hrp");
    bech32::encode::<Bech32>(hrp, pubkey).expect("valid bech32")
}

/// 解析 `npub1...` 或 64 位 hex 为 32B x-only 公钥。
pub fn parse_pubkey(input: &str) -> Result<[u8; 32], CryptoError> {
    let trimmed = input.trim();
    let bytes = if trimmed.starts_with("npub1") {
        let (hrp, data) =
            bech32::decode(trimmed).map_err(|e| CryptoError::InvalidBech32(e.to_string()))?;
        if hrp.as_str() != "npub" {
            return Err(CryptoError::InvalidBech32(format!(
                "期望 npub 前缀，收到 {}",
                hrp.as_str()
            )));
        }
        data
    } else {
        hex::decode(trimmed).map_err(|e| CryptoError::InvalidKey(e.to_string()))?
    };
    if bytes.len() != 32 {
        return Err(CryptoError::InvalidKey("公钥必须为 32 字节".to_string()));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    // 校验是否为合法曲线上的 x-only 公钥
    let _ = VerifyingKey::from_bytes(&out).map_err(|e| CryptoError::InvalidKey(e.to_string()))?;
    Ok(out)
}

/// 验证 BIP-340 Schnorr 签名。
pub fn verify_schnorr(pubkey_hex: &str, msg_hash: &[u8; 32], sig_hex: &str) -> bool {
    let Ok(pk_bytes) = parse_pubkey(pubkey_hex) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk_bytes) else {
        return false;
    };
    let Ok(sig_bytes) = hex::decode(sig_hex) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    vk.verify_raw(msg_hash, &sig).is_ok()
}

/// 计算 NIP-44 v2 对话共享密钥（对称：`conv(a, B) == conv(b, A)`）。
pub fn nip44_conversation_key(
    secret: &[u8; 32],
    peer_xonly_pubkey: &[u8; 32],
) -> Result<[u8; 32], CryptoError> {
    let sk =
        SecretKey::from_slice(secret).map_err(|e| CryptoError::InvalidKey(e.to_string()))?;
    // 按 NIP-44 规范给 32B x-only 公钥补 0x02 偶数前缀还原曲线点
    let mut compressed = [0u8; 33];
    compressed[0] = 0x02;
    compressed[1..].copy_from_slice(peer_xonly_pubkey);
    let ep = EncodedPoint::from_bytes(compressed)
        .map_err(|e| CryptoError::InvalidKey(e.to_string()))?;
    let affine_opt: Option<AffinePoint> = AffinePoint::from_encoded_point(&ep).into();
    let affine = affine_opt.ok_or_else(|| CryptoError::InvalidKey("曲线点无效".to_string()))?;

    let scalar: Scalar = *sk.to_nonzero_scalar().as_ref();
    let shared_point = (ProjectivePoint::from(affine) * scalar).to_affine();
    let shared_encoded = EncodedPoint::from(shared_point);
    let shared_x = shared_encoded
        .x()
        .ok_or_else(|| CryptoError::Encrypt("ECDH 共享点无穷远".to_string()))?;

    let (prk, _) = Hkdf::<Sha256>::extract(Some(b"nip44-v2"), shared_x.as_slice());
    let mut out = [0u8; 32];
    out.copy_from_slice(&prk);
    Ok(out)
}

/// NIP-44 v2 规范填充长度计算。
fn nip44_padded_len(unpadded_len: usize) -> usize {
    if unpadded_len <= 32 {
        return 32;
    }
    let next_power = 1usize << ((unpadded_len - 1).ilog2() + 1);
    let chunk = if next_power <= 256 {
        32
    } else {
        next_power / 8
    };
    chunk * (((unpadded_len - 1) / chunk) + 1)
}

fn nip44_message_keys(
    conversation_key: &[u8; 32],
    nonce: &[u8; 32],
) -> Result<([u8; 32], [u8; 12], [u8; 32]), CryptoError> {
    let hk = Hkdf::<Sha256>::from_prk(conversation_key)
        .map_err(|e| CryptoError::Encrypt(e.to_string()))?;
    let mut okm = [0u8; 76];
    hk.expand(nonce, &mut okm)
        .map_err(|e| CryptoError::Encrypt(e.to_string()))?;
    let mut chacha_key = [0u8; 32];
    let mut chacha_nonce = [0u8; 12];
    let mut hmac_key = [0u8; 32];
    chacha_key.copy_from_slice(&okm[0..32]);
    chacha_nonce.copy_from_slice(&okm[32..44]);
    hmac_key.copy_from_slice(&okm[44..76]);
    Ok((chacha_key, chacha_nonce, hmac_key))
}

/// NIP-44 v2 加密（输出 Base64 字符串，兼容所有主流 Nostr 客户端）。
pub fn nip44_encrypt(conversation_key: &[u8; 32], plaintext: &str) -> Result<String, CryptoError> {
    let pt = plaintext.as_bytes();
    if pt.len() < NIP44_MIN_PLAINTEXT || pt.len() > NIP44_MAX_PLAINTEXT {
        return Err(CryptoError::Encrypt(format!(
            "明文长度越界: {} 字节（允许 1..65535）",
            pt.len()
        )));
    }
    let mut nonce = [0u8; 32];
    OsRng.fill_bytes(&mut nonce);

    let (chacha_key, chacha_nonce, hmac_key) = nip44_message_keys(conversation_key, &nonce)?;
    let padded_len = nip44_padded_len(pt.len());
    let mut buf = Vec::with_capacity(2 + padded_len);
    buf.extend_from_slice(&(pt.len() as u16).to_be_bytes());
    buf.extend_from_slice(pt);
    buf.resize(2 + padded_len, 0u8);

    let mut cipher = ChaCha20::new(&chacha_key.into(), &chacha_nonce.into());
    cipher.apply_keystream(&mut buf);

    let mut mac = <HmacSha256 as Mac>::new_from_slice(&hmac_key)
        .map_err(|e| CryptoError::Encrypt(e.to_string()))?;
    mac.update(&nonce);
    mac.update(&buf);
    let tag = mac.finalize().into_bytes();

    let mut payload = Vec::with_capacity(1 + 32 + buf.len() + 32);
    payload.push(NIP44_VERSION);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&buf);
    payload.extend_from_slice(&tag);
    Ok(B64.encode(payload))
}

/// NIP-44 v2 解密。
pub fn nip44_decrypt(
    conversation_key: &[u8; 32],
    payload_b64: &str,
) -> Result<String, CryptoError> {
    if payload_b64.is_empty() || payload_b64.starts_with('#') {
        return Err(CryptoError::Decrypt("不支持的 NIP-44 版本".to_string()));
    }
    let raw = B64
        .decode(payload_b64.trim())
        .map_err(|e| CryptoError::Decrypt(e.to_string()))?;
    if raw.len() < 99 || raw.len() > 65_603 {
        return Err(CryptoError::Decrypt("密文长度不合法".to_string()));
    }
    if raw[0] != NIP44_VERSION {
        return Err(CryptoError::Decrypt(format!("不支持版本 {}", raw[0])));
    }
    let mut nonce = [0u8; 32];
    nonce.copy_from_slice(&raw[1..33]);
    let ciphertext = &raw[33..raw.len() - 32];
    let mac_tag = &raw[raw.len() - 32..];

    let (chacha_key, chacha_nonce, hmac_key) = nip44_message_keys(conversation_key, &nonce)?;
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&hmac_key)
        .map_err(|e| CryptoError::Decrypt(e.to_string()))?;
    mac.update(&nonce);
    mac.update(ciphertext);
    mac.verify_slice(mac_tag)
        .map_err(|_| CryptoError::Decrypt("MAC 校验失败".to_string()))?;

    let mut plain = ciphertext.to_vec();
    let mut cipher = ChaCha20::new(&chacha_key.into(), &chacha_nonce.into());
    cipher.apply_keystream(&mut plain);

    if plain.len() < 2 {
        return Err(CryptoError::Decrypt("填充头损坏".to_string()));
    }
    let unpadded_len = u16::from_be_bytes([plain[0], plain[1]]) as usize;
    if unpadded_len < NIP44_MIN_PLAINTEXT
        || unpadded_len > NIP44_MAX_PLAINTEXT
        || plain.len() != 2 + nip44_padded_len(unpadded_len)
    {
        return Err(CryptoError::Decrypt("填充长度校验失败".to_string()));
    }
    String::from_utf8(plain[2..2 + unpadded_len].to_vec())
        .map_err(|e| CryptoError::Decrypt(e.to_string()))
}

/// 将任意字节用 XChaCha20-Poly1305 加密（用于邮件端到端加密大附件，零长度上限）。
pub fn xchacha_encrypt(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; 24];
    OsRng.fill_bytes(&mut nonce_bytes);
    let ct = cipher
        .encrypt(XNonce::from_slice(&nonce_bytes), data)
        .map_err(|e| CryptoError::Encrypt(e.to_string()))?;
    let mut out = Vec::with_capacity(24 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn xchacha_decrypt(key: &[u8; 32], blob: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if blob.len() < 24 + 16 {
        return Err(CryptoError::Decrypt("加密块过短".to_string()));
    }
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(XNonce::from_slice(&blob[..24]), &blob[24..])
        .map_err(|_| CryptoError::Decrypt("AEAD 认证解密失败".to_string()))
}

/// 邮箱兜底正文 E2EE 封装（防邮件服务器折行破坏，同时保留明文提示）。
pub fn armor_email_e2ee(
    sender_secret: &[u8; 32],
    recipient_pubkey: &[u8; 32],
    plaintext: &str,
) -> Result<String, CryptoError> {
    let conv_key = nip44_conversation_key(sender_secret, recipient_pubkey)?;
    let b64 = nip44_encrypt(&conv_key, plaintext)?;
    Ok(format!(
        "此消息由 QQectomy 端到端加密，请在 QQectomy 客户端查看。\n\n{EMAIL_E2EE_BEGIN}\n{b64}\n{EMAIL_E2EE_END}\n"
    ))
}

/// 尝试从邮件正文中提取并解密 EchoIM E2EE 块；若非加密邮件返回 Ok(None)。
pub fn try_unarmor_email_e2ee(
    my_secret: &[u8; 32],
    sender_pubkey: &[u8; 32],
    body: &str,
) -> Result<Option<String>, CryptoError> {
    let Some(start) = body.find(EMAIL_E2EE_BEGIN) else {
        return Ok(None);
    };
    let rest = &body[start + EMAIL_E2EE_BEGIN.len()..];
    let Some(end) = rest.find(EMAIL_E2EE_END) else {
        return Err(CryptoError::Decrypt("缺少 E2EE 结束标记".to_string()));
    };
    let compact: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
    let conv_key = nip44_conversation_key(my_secret, sender_pubkey)?;
    let plain = nip44_decrypt(&conv_key, &compact)?;
    Ok(Some(plain))
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

pub(crate) fn compute_file_sha256(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypair_bech32_and_schnorr_roundtrip() {
        let kp = EchoKeyPair::generate();
        let kp2 = EchoKeyPair::from_secret_str(&kp.nsec()).unwrap();
        assert_eq!(kp.pubkey_hex(), kp2.pubkey_hex());
        assert_eq!(parse_pubkey(&kp.npub()).unwrap(), kp.pubkey_bytes());

        let hash: [u8; 32] = Sha256::digest(b"hello nostr").into();
        let sig = kp.sign_schnorr(&hash).unwrap();
        assert!(verify_schnorr(&kp.pubkey_hex(), &hash, &sig));
        assert!(!verify_schnorr(&kp.pubkey_hex(), &[0u8; 32], &sig));
    }

    #[test]
    fn nip44_symmetric_roundtrip() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();
        let k_ab = nip44_conversation_key(&alice.secret_bytes(), &bob.pubkey_bytes()).unwrap();
        let k_ba = nip44_conversation_key(&bob.secret_bytes(), &alice.pubkey_bytes()).unwrap();
        assert_eq!(k_ab, k_ba);

        let ct = nip44_encrypt(&k_ab, "你好，EchoIM 无服务器通信！🚀").unwrap();
        let pt = nip44_decrypt(&k_ba, &ct).unwrap();
        assert_eq!(pt, "你好，EchoIM 无服务器通信！🚀");
    }

    #[test]
    fn email_e2ee_armor_roundtrip() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();
        let armored = armor_email_e2ee(&alice.secret_bytes(), &bob.pubkey_bytes(), "附件已通过 QQ 邮箱兜底发送").unwrap();
        let dec = try_unarmor_email_e2ee(&bob.secret_bytes(), &alice.pubkey_bytes(), &armored)
            .unwrap()
            .unwrap();
        assert_eq!(dec, "附件已通过 QQ 邮箱兜底发送");
        assert!(try_unarmor_email_e2ee(&bob.secret_bytes(), &alice.pubkey_bytes(), "普通明文邮件")
            .unwrap()
            .is_none());
    }
}
