//! Nostr 小媒体动态分片编码与 `SocialControl::MediaFetch` 选择性补发逻辑。

use super::{enqueue, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{ContentDescriptor, ConversationKind};
use crate::nostr::{now_unix_secs, NostrPool};
use crate::p2p::{
    infer_mime_type, NostrInlineMedia, NostrInlineMediaChunk, P2pFileOffer, P2pNode,
    NOSTR_SMALL_MEDIA_CHUNK_BYTES, NOSTR_SMALL_MEDIA_CHUNK_PREFIX, NOSTR_SMALL_MEDIA_PREFIX,
    SMALL_MEDIA_NOSTR_LIMIT_BYTES,
};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 供首发与选择性缺片补发共用的 Rumor JSON 固定开销估算，确保两侧分片边界与总片数完全一致。
pub(super) fn calc_rumor_overhead_bytes(
    nostr_recipient_count: usize,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: &str,
) -> usize {
    let mut overhead = 280usize;
    overhead += nostr_recipient_count.saturating_mul(78);
    if let Some(gid) = group_id {
        overhead += 24 + gid.len();
    }
    if let Some(title) = group_title {
        let escaped = serde_json::to_string(title)
            .map(|s| s.len())
            .unwrap_or(title.len());
        overhead += 24 + escaped;
    }
    overhead += 24 + message_id.len();
    overhead
}

/// NIP-17 双层 NIP-44 加密后外层 Gift Wrap 控制在 16384B 以内所允许的内层 Rumor JSON 字节上限。
/// 推导：rumor_json <= 7168 -> seal_content = 9648 -> seal_json <= 10240 -> wrap.content = 13744 <= 16384。
const MAX_SMALL_MEDIA_RUMOR_JSON_BYTES: usize = 7_168;
const MAX_SMALL_MEDIA_CHUNKS: usize = 48;
#[cfg(test)]
const DEFAULT_DM_RUMOR_OVERHEAD_BYTES: usize = 380;

/// 响应对端的 `SocialControl::MediaFetch` 请求：
/// - 严格校验 `message_id` 属于己方已发消息、请求方为该会话合法成员且附件哈希匹配；
/// - `missing_chunks == Some(indices)` 时仅选择性补发缺失分片；
/// - `missing_chunks == None` 时（乐观引用未命中）优先走活跃 P2P，否则经 Nostr 补发完整小内容分片。
#[allow(clippy::too_many_arguments)]
pub(in crate::engine) async fn fulfill_media_fetch(
    storage: Arc<Mutex<Storage>>,
    expected_media: PathBuf,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_node: Arc<Mutex<Option<Arc<P2pNode>>>>,
    keys: EchoKeyPair,
    requester_pk: String,
    message_id: String,
    sha256: String,
    missing_chunks: Option<Vec<u16>>,
) {
    let resolved = {
        let st = storage.guard();
        if st.media_dir() != expected_media.as_path()
            || st
                .is_blocked_sender(Some(&requester_pk), None)
                .unwrap_or(true)
        {
            return;
        }
        let Some(msg) = st.message_by_id(&message_id).ok().flatten() else {
            return;
        };
        if !msg.outgoing || msg.recalled {
            return;
        }
        // 鉴权：仅允许原消息私聊对象或有效同群成员拉取该消息附件
        let authorized = if msg.conversation_id == format!("dm:{requester_pk}") {
            true
        } else {
            st.get_conversation(&msg.conversation_id)
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.kind == ConversationKind::Group
                        && c.request_state == "accepted"
                        && !c.left_or_removed
                        && c.members.iter().any(|m| m == &requester_pk)
                })
        };
        if !authorized {
            return;
        }
        // 校验请求的 sha256 与该消息真实附件一致，防探测本地无关文件
        let path_matches = msg.attachment_path.as_deref().is_some_and(|p| {
            Path::new(p)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| stem == sha256 || stem == format!("sticker_{sha256}"))
        });
        if !path_matches {
            return;
        }
        let Some(cas_path) = st.find_media_by_sha256(&sha256).ok().flatten() else {
            return;
        };
        if missing_chunks.is_none() {
            let _ = st.unmark_peer_has_media(&requester_pk, &sha256);
        }
        let conv = st.get_conversation(&msg.conversation_id).ok().flatten();
        let group_id = msg.conversation_id.strip_prefix("grp:").map(str::to_owned);
        let my_pk = keys.pubkey_hex();
        let (group_title, nostr_recipient_count) = match conv {
            Some(c) if c.kind == ConversationKind::Group => {
                let count = c
                    .members
                    .iter()
                    .filter(|m| !m.contains('@') && *m != &my_pk)
                    .count()
                    .max(1);
                (Some(c.title), count)
            }
            _ => (None, 1usize),
        };
        (
            msg.conversation_id,
            msg.body,
            msg.created_at,
            msg.attachment_name
                .unwrap_or_else(|| format!("{sha256}.bin")),
            group_id,
            group_title,
            nostr_recipient_count,
            cas_path,
        )
    };

    let (
        conv_id,
        body,
        created_at,
        file_name,
        group_id,
        group_title,
        nostr_recipient_count,
        cas_path,
    ) = resolved;
    let Ok(bytes) = fs::read(&cas_path) else {
        return;
    };
    if bytes.is_empty() || sha256_hex(&bytes) != sha256 {
        return;
    }
    let desc = ContentDescriptor {
        sha256: sha256.clone(),
        mime: infer_mime_type(&file_name),
        size: bytes.len() as u64,
        file_name,
    };

    // 完整媒体补发时若已有活跃 P2P 直连，直接毫秒级秒传
    if missing_chunks.is_none() {
        let node_opt = p2p_node.guard().clone();
        if let Some(node) = node_opt {
            if node.has_active_session(&requester_pk) {
                let offer = P2pFileOffer {
                    transfer_id: format!(
                        "{}:fetch:{}",
                        message_id,
                        &requester_pk[..8.min(requester_pk.len())]
                    ),
                    message_id: message_id.clone(),
                    conversation_id: conv_id,
                    group_id: group_id.clone(),
                    group_title: group_title.clone(),
                    body: body.clone(),
                    created_at,
                    descriptor: desc.clone(),
                };
                if node
                    .send_file(
                        requester_pk.clone(),
                        offer,
                        cas_path,
                        Duration::from_secs(6),
                    )
                    .await
                    .is_ok()
                {
                    let st = storage.guard();
                    if st.media_dir() == expected_media.as_path() {
                        let _ = st.mark_peer_has_media(&requester_pk, &sha256, now_unix_secs());
                    }
                    return;
                }
            }
        }
    }

    if bytes.len() as u64 > SMALL_MEDIA_NOSTR_LIMIT_BYTES {
        return;
    }
    let overhead = calc_rumor_overhead_bytes(
        nostr_recipient_count,
        group_id.as_deref(),
        group_title.as_deref(),
        &message_id,
    );
    let Ok(payloads) =
        encode_small_media_payloads_with_overhead(&message_id, &body, &desc, &bytes, overhead)
    else {
        return;
    };
    let selected: Vec<String> = match missing_chunks {
        Some(indices) if !indices.is_empty() => {
            let want: std::collections::HashSet<usize> = indices
                .into_iter()
                .take(MAX_SMALL_MEDIA_CHUNKS)
                .map(usize::from)
                .collect();
            payloads
                .into_iter()
                .enumerate()
                .filter_map(|(i, p)| want.contains(&i).then_some(p))
                .collect()
        }
        _ => payloads,
    };
    let recipients = [requester_pk];
    let mut repairs = Vec::new();
    for payload in selected {
        if let Ok((_, wraps)) = crate::nostr::build_nip17_gift_wraps_at(
            &keys,
            &recipients,
            &payload,
            group_id.as_deref(),
            group_title.as_deref(),
            Some(&message_id),
            false,
            created_at,
        ) {
            repairs.extend(wraps);
        }
        tokio::task::yield_now().await;
    }
    if !repairs.is_empty() && storage.guard().media_dir() == expected_media.as_path() {
        let _ = enqueue(&nostr_pool, &repairs, "Nostr 未就绪");
    }
}

#[cfg(test)]
pub(in crate::engine) fn encode_small_media_payloads(
    message_id: &str,
    body: &str,
    descriptor: &ContentDescriptor,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    encode_small_media_payloads_with_overhead(
        message_id,
        body,
        descriptor,
        bytes,
        DEFAULT_DM_RUMOR_OVERHEAD_BYTES,
    )
}

pub(in crate::engine) fn encode_small_media_payloads_with_overhead(
    message_id: &str,
    body: &str,
    descriptor: &ContentDescriptor,
    bytes: &[u8],
    rumor_overhead_bytes: usize,
) -> Result<Vec<String>, String> {
    if bytes.is_empty() {
        return Err("附件内容为空".to_owned());
    }
    let max_content_json_bytes = MAX_SMALL_MEDIA_RUMOR_JSON_BYTES
        .saturating_sub(rumor_overhead_bytes)
        .max(256);

    // 极小附件在满足最终 Rumor JSON 体积预算时保持单事件兼容格式
    if bytes.len() <= NOSTR_SMALL_MEDIA_CHUNK_BYTES {
        let inline = NostrInlineMedia {
            v: 1,
            message_id: message_id.to_owned(),
            body: body.to_owned(),
            descriptor: descriptor.clone(),
            data_b64: B64.encode(bytes),
        };
        let json = serde_json::to_string(&inline).map_err(|err| err.to_string())?;
        let payload = format!("{NOSTR_SMALL_MEDIA_PREFIX}{json}");
        let escaped_len = serde_json::to_string(&payload)
            .map_err(|err| err.to_string())?
            .len();
        if escaped_len <= max_content_json_bytes {
            return Ok(vec![payload]);
        }
    }

    // 动态分片：依据每片实际序列化后（含 JSON 转义、附言、群标签）的剩余预算精确计算原始切片大小
    let calc_raw_budget = |chunk_body: &str| -> Result<usize, String> {
        let probe = NostrInlineMediaChunk {
            v: 1,
            message_id: message_id.to_owned(),
            body: chunk_body.to_owned(),
            descriptor: descriptor.clone(),
            idx: 99,
            total: 99,
            data_b64: String::new(),
        };
        let probe_json = serde_json::to_string(&probe).map_err(|err| err.to_string())?;
        let probe_payload = format!("{NOSTR_SMALL_MEDIA_CHUNK_PREFIX}{probe_json}");
        let probe_escaped_len = serde_json::to_string(&probe_payload)
            .map_err(|err| err.to_string())?
            .len();
        let avail_b64 = max_content_json_bytes.saturating_sub(probe_escaped_len);
        // Base64 字符不含需 JSON 转义的符号，4 字符承载 3 原始字节
        let raw_budget = ((avail_b64 / 4) * 3).min(NOSTR_SMALL_MEDIA_CHUNK_BYTES);
        if raw_budget == 0 {
            return Err("附言或群成员标签过长，超出 Nostr 分片体积预算".to_owned());
        }
        Ok(raw_budget)
    };

    let first_limit = calc_raw_budget(body)?;
    let next_limit = calc_raw_budget("")?;

    let mut slices: Vec<&[u8]> = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let lim = if slices.is_empty() {
            first_limit
        } else {
            next_limit
        };
        let end = (pos + lim).min(bytes.len());
        slices.push(&bytes[pos..end]);
        pos = end;
    }
    if slices.len() > MAX_SMALL_MEDIA_CHUNKS {
        return Err("小内容分片数量超限".to_owned());
    }
    let total = u16::try_from(slices.len()).map_err(|_| "小内容分片数量超限".to_owned())?;
    let mut out = Vec::with_capacity(slices.len());
    for (idx, part) in slices.into_iter().enumerate() {
        let chunk = NostrInlineMediaChunk {
            v: 1,
            message_id: message_id.to_owned(),
            body: if idx == 0 {
                body.to_owned()
            } else {
                String::new()
            },
            descriptor: descriptor.clone(),
            idx: idx as u16,
            total,
            data_b64: B64.encode(part),
        };
        let json = serde_json::to_string(&chunk).map_err(|err| err.to_string())?;
        out.push(format!("{NOSTR_SMALL_MEDIA_CHUNK_PREFIX}{json}"));
    }
    Ok(out)
}
