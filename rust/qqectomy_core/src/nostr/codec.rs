//! NIP-01 事件签名/校验与 NIP-17 / NIP-59 Gift Wrap 端到端加解密编解码。

use crate::crypto::{
    nip44_conversation_key, nip44_decrypt, nip44_encrypt, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NostrError {
    #[error("加密错误: {0}")]
    Crypto(String),
    #[error("序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("没有可用的 Nostr Relay 连接")]
    NoConnectedRelay,
}

/// NIP-01 标准事件结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrEvent {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: String,
}

/// NIP-59 无签名 Rumor（内层真实消息）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrRumor {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
}

/// 解包后的私聊/加密小群消息。
#[derive(Debug, Clone)]
pub struct DecryptedNostrMessage {
    pub rumor_id: String,
    pub message_id: Option<String>,
    pub sender_pubkey: String,
    pub recipient_pubkeys: Vec<String>,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub content: String,
    pub created_at: i64,
    /// 发送方是否通过 `["echo-bot", "1"]` 标记为独立 Bot 消息（硬防环核心依据）。
    pub is_bot: bool,
    pub reply_to_id: Option<String>,
    pub reply_to_sender: Option<String>,
    pub reply_to_snippet: Option<String>,
}

/// 可选回复引用元数据（经 NIP-17 Rumor 标签向后兼容传输）。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReplyTags<'a> {
    pub id: Option<&'a str>,
    pub sender: Option<&'a str>,
    pub snippet: Option<&'a str>,
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 计算 NIP-01 事件 ID（32 字节 SHA-256）。
pub fn compute_event_id(
    pubkey: &str,
    created_at: i64,
    kind: u16,
    tags: &[Vec<String>],
    content: &str,
) -> Result<[u8; 32], NostrError> {
    let serialized = serde_json::to_string(&json!([0, pubkey, created_at, kind, tags, content]))?;
    let mut h = Sha256::new();
    h.update(serialized.as_bytes());
    Ok(h.finalize().into())
}

pub fn sign_event(
    kp: &EchoKeyPair,
    kind: u16,
    tags: Vec<Vec<String>>,
    content: String,
    created_at: i64,
) -> Result<NostrEvent, NostrError> {
    let pubkey = kp.pubkey_hex();
    let id_bytes = compute_event_id(&pubkey, created_at, kind, &tags, &content)?;
    let sig = kp
        .sign_schnorr(&id_bytes)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    Ok(NostrEvent {
        id: hex::encode(id_bytes),
        pubkey,
        created_at,
        kind,
        tags,
        content,
        sig,
    })
}

pub fn verify_event(ev: &NostrEvent) -> bool {
    let Ok(id_bytes) = compute_event_id(&ev.pubkey, ev.created_at, ev.kind, &ev.tags, &ev.content)
    else {
        return false;
    };
    if hex::encode(id_bytes) != ev.id {
        return false;
    }
    verify_schnorr(&ev.pubkey, &id_bytes, &ev.sig)
}

/// 构造 NIP-17 + NIP-59 加密消息（Rumor kind 14 -> Seal kind 13 -> Gift Wrap kind 1059）。
///
/// 返回 `(rumor_id, Vec<NostrEvent>)`：为每个接收方（含自己一份用于多端同步）各生成一个 Gift Wrap。
pub fn build_nip17_gift_wraps(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_ext(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        None,
        true,
    )
}

/// 扩展版 NIP-17 加密构造：支持注入跨通道统一 `echo-mid` 消息 ID 与控制是否给自己生成同步副本（P2P 信令不发给自己）。
pub fn build_nip17_gift_wraps_ext(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_at(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        message_id,
        include_self,
        now_unix_secs(),
    )
}

// 分片、降级与重试沿用原消息时间，外层事件仍使用本次投递时间。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_nip17_gift_wraps_at(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
    created_at: i64,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_with_bot_tag(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        message_id,
        include_self,
        created_at,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_nip17_gift_wraps_with_bot_tag(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
    created_at: i64,
    is_bot: bool,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_full(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        message_id,
        include_self,
        created_at,
        is_bot,
        ReplyTags::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_nip17_gift_wraps_full(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
    created_at: i64,
    is_bot: bool,
    reply: ReplyTags<'_>,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    let now = now_unix_secs();
    let mut tags: Vec<Vec<String>> = recipients_hex
        .iter()
        .map(|pk| vec!["p".to_string(), pk.clone()])
        .collect();
    if let Some(gid) = group_id {
        tags.push(vec!["echo-group".to_string(), gid.to_string()]);
    }
    if let Some(title) = group_title {
        tags.push(vec!["subject".to_string(), title.to_string()]);
    }
    if let Some(mid) = message_id {
        tags.push(vec!["echo-mid".to_string(), mid.to_string()]);
    }
    if is_bot {
        tags.push(vec!["echo-bot".to_string(), "1".to_string()]);
    }
    if let Some(rid) = reply.id.filter(|s| !s.is_empty()) {
        tags.push(vec!["echo-reply".to_string(), rid.to_string()]);
        if let Some(rs) = reply.sender.filter(|s| !s.is_empty()) {
            tags.push(vec!["echo-reply-sender".to_string(), rs.to_string()]);
        }
        if let Some(rt) = reply.snippet.filter(|s| !s.is_empty()) {
            tags.push(vec!["echo-reply-text".to_string(), rt.to_string()]);
        }
    }
    let sender_pk = sender.pubkey_hex();
    let rumor_id_bytes = compute_event_id(&sender_pk, created_at, 14, &tags, content)?;
    let rumor_id = hex::encode(rumor_id_bytes);
    let rumor = NostrRumor {
        id: rumor_id.clone(),
        pubkey: sender_pk.clone(),
        created_at,
        kind: 14,
        tags,
        content: content.to_string(),
    };
    let rumor_json = serde_json::to_string(&rumor)?;

    let mut targets: Vec<String> = recipients_hex.to_vec();
    if include_self && !targets.iter().any(|p| p == &sender_pk) {
        targets.push(sender_pk);
    }

    let mut wraps = Vec::with_capacity(targets.len());
    let mut rng = rand::thread_rng();
    for target_hex in targets {
        let target_pk =
            parse_pubkey(&target_hex).map_err(|e| NostrError::Crypto(e.to_string()))?;

        // 1. Seal (kind 13)：真实发送者私钥与接收方公钥 NIP-44 加密 Rumor
        let seal_key = nip44_conversation_key(&sender.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_content = nip44_encrypt(&seal_key, &rumor_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_ts = now - rng.gen_range(0..=172_800);
        let seal = sign_event(sender, 13, vec![], seal_content, seal_ts)?;
        let seal_json = serde_json::to_string(&seal)?;

        // 2. Gift Wrap (kind 1059)：一次性随机密钥加密 Seal，隐藏元数据关系图
        let ephemeral = EchoKeyPair::generate();
        let wrap_key = nip44_conversation_key(&ephemeral.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_content = nip44_encrypt(&wrap_key, &seal_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_ts = now - rng.gen_range(0..=172_800);
        let wrap = sign_event(
            &ephemeral,
            1059,
            vec![vec!["p".to_string(), target_hex]],
            wrap_content,
            wrap_ts,
        )?;
        wraps.push(wrap);
    }

    Ok((rumor_id, wraps))
}

/// 解包收到的 kind 1059 Gift Wrap，严格校验 Seal 签名与 Rumor 发送者一致性（防伪造）。
pub fn unwrap_nip17_gift_wrap(
    my_keys: &EchoKeyPair,
    wrap: &NostrEvent,
) -> Result<DecryptedNostrMessage, NostrError> {
    if wrap.kind != 1059 || !verify_event(wrap) {
        return Err(NostrError::Crypto("Gift Wrap 签名或 kind 无效".to_string()));
    }
    let eph_pk = parse_pubkey(&wrap.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let wrap_key = nip44_conversation_key(&my_keys.secret_bytes(), &eph_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_json = nip44_decrypt(&wrap_key, &wrap.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal: NostrEvent = serde_json::from_str(&seal_json)?;
    if seal.kind != 13 || !verify_event(&seal) {
        return Err(NostrError::Crypto("Seal 签名或 kind 无效".to_string()));
    }

    let sender_pk = parse_pubkey(&seal.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_key = nip44_conversation_key(&my_keys.secret_bytes(), &sender_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor_json = nip44_decrypt(&seal_key, &seal.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor: NostrRumor = serde_json::from_str(&rumor_json)?;

    // 关键安全校验：Rumor 类型必须为 14、发送者等于已验签 Seal 发送者，且 id 与规范哈希一致
    if rumor.kind != 14 || rumor.pubkey != seal.pubkey {
        return Err(NostrError::Crypto(
            "Rumor 类型或发送者与 Seal 不匹配".to_string(),
        ));
    }
    let expected_rumor_id = hex::encode(compute_event_id(
        &rumor.pubkey,
        rumor.created_at,
        rumor.kind,
        &rumor.tags,
        &rumor.content,
    )?);
    if rumor.id != expected_rumor_id {
        return Err(NostrError::Crypto("Rumor ID 哈希校验失败".to_string()));
    }

    let mut recipients = Vec::new();
    let mut group_id = None;
    let mut group_title = None;
    let mut message_id = None;
    let mut is_bot = false;
    let mut reply_to_id = None;
    let mut reply_to_sender = None;
    let mut reply_to_snippet = None;
    for tag in &rumor.tags {
        if tag.len() >= 2 {
            match tag[0].as_str() {
                "p" => recipients.push(tag[1].clone()),
                "echo-group" => group_id = Some(tag[1].clone()),
                "subject" => group_title = Some(tag[1].clone()),
                "echo-mid" => message_id = Some(tag[1].clone()),
                "echo-bot" => {
                    if tag[1] == "1" {
                        is_bot = true;
                    }
                }
                "echo-reply" if !tag[1].is_empty() => {
                    reply_to_id = Some(tag[1].chars().take(128).collect());
                }
                "echo-reply-sender" if !tag[1].is_empty() => {
                    reply_to_sender = Some(tag[1].chars().take(64).collect());
                }
                "echo-reply-text" if !tag[1].is_empty() => {
                    reply_to_snippet = Some(tag[1].chars().take(120).collect());
                }
                _ => {}
            }
        }
    }

    Ok(DecryptedNostrMessage {
        rumor_id: rumor.id,
        message_id,
        sender_pubkey: rumor.pubkey,
        recipient_pubkeys: recipients,
        group_id,
        group_title,
        content: rumor.content,
        created_at: rumor.created_at,
        is_bot,
        reply_to_id,
        reply_to_sender,
        reply_to_snippet,
    })
}
