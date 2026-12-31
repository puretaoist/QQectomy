use super::{classify_content_kind, connections, plan_route, EchoEngine, EngineLock, RoutePlan};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::email::{send_email, OutgoingEmail};
use crate::models::{
    ContentDescriptor, ContentKind, Conversation, ConversationKind, CoreEvent, EmailConfig,
    Message, MessageStatus, RoutePreference, TransportKind,
};
use crate::nostr::{
    build_nip17_gift_wraps_ext, now_unix_secs, NostrError, NostrEvent, NostrPool, PublishError,
};
use crate::p2p::{
    infer_mime_type, NostrFileManifest, NostrInlineMedia, NostrInlineMediaChunk, NostrMediaRef,
    P2pChatText, P2pError, P2pFileOffer, P2pNode, NOSTR_FILE_MANIFEST_PREFIX,
    NOSTR_MEDIA_REF_PREFIX, NOSTR_SMALL_MEDIA_CHUNK_BYTES, NOSTR_SMALL_MEDIA_CHUNK_PREFIX,
    NOSTR_SMALL_MEDIA_PREFIX, SMALL_MEDIA_NOSTR_LIMIT_BYTES,
};
use crate::social::{SocialControl, SOCIAL_CTRL_PREFIX};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Attachment = (ContentDescriptor, Vec<u8>, PathBuf);
type Completion = Box<dyn FnOnce(Result<(), PublishError>) + Send>;

fn failed(message: String) -> PublishError {
    PublishError::Failed { message }
}

// 保持 msg: + 24 位十六进制格式，同一秒按本进程的发送顺序排序。
fn next_message_id(now: i64) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let base = (now as u64) << 16;
    let previous = LAST
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
            Some(base.max(last + 1))
        })
        .unwrap();
    let sequence = base.max(previous + 1) as u16;
    let mut random = [0u8; 10];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut random);
    format!("msg:{sequence:04x}{}", hex::encode(random))
}

fn restrict_group_retry(
    pending: &[String],
    peers: &mut Vec<String>,
    emails: &mut Vec<String>,
) -> Result<(), String> {
    if pending.is_empty() {
        return Err("缺少待投递的原始群成员记录，已停止重试".into());
    }
    peers.retain(|pk| pending.contains(pk));
    emails.retain(|email| pending.contains(email));
    if peers.is_empty() && emails.is_empty() {
        return Err("原收件人已不在群内，已停止重试".into());
    }
    Ok(())
}

fn split_completion(completion: Completion) -> (Completion, Completion) {
    let remaining = Arc::new(Mutex::new((
        2u8,
        Vec::<PublishError>::new(),
        Some(completion),
    )));
    let callback = || {
        let remaining = remaining.clone();
        Box::new(move |result: Result<(), PublishError>| {
            let completed = {
                let mut state = remaining.guard();
                if let Err(error) = result {
                    state.1.push(error);
                }
                state.0 -= 1;
                if state.0 == 0 {
                    let result = if state.1.is_empty() {
                        Ok(())
                    } else {
                        let message = state
                            .1
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("；");
                        Err(if state.1.iter().any(PublishError::is_unconfirmed) {
                            PublishError::Unconfirmed {
                                message,
                                details: vec![],
                            }
                        } else {
                            failed(message)
                        })
                    };
                    state.2.take().map(|callback| (callback, result))
                } else {
                    None
                }
            };
            if let Some((callback, result)) = completed {
                callback(result);
            }
        }) as Completion
    };
    (callback(), callback())
}

struct Delivery {
    storage: Arc<Mutex<Storage>>,
    account_media: PathBuf,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    last_smtp: Arc<Mutex<Option<Instant>>>,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_fail_cooldown: Arc<Mutex<std::collections::HashMap<String, connections::P2pFailureRecord>>>,
    email_cfg: EmailConfig,
    keys: EchoKeyPair,
    conversation: Conversation,
    message_id: String,
    body: String,
    email_recipients: Vec<String>,
    nostr_recipients: Vec<String>,
    attachment: Option<Attachment>,
    now: i64,
    plan: RoutePlan,
}

fn enqueue(
    pool: &Mutex<Option<NostrPool>>,
    wraps: &[NostrEvent],
    unavailable: &str,
) -> Result<(), String> {
    pool.guard()
        .as_ref()
        .ok_or_else(|| unavailable.to_owned())?
        .publish_events(wraps)
        .map_err(|err| err.to_string())
}

pub(super) fn publish_control(
    pool: &Mutex<Option<NostrPool>>,
    keys: &EchoKeyPair,
    recipients: &[String],
    content: &str,
) -> bool {
    let Ok((_, wraps)) =
        build_nip17_gift_wraps_ext(keys, recipients, content, None, None, None, false)
    else {
        return false;
    };
    enqueue(pool, &wraps, "Nostr 未就绪").is_ok()
}

pub(super) fn publish_control_tracked(
    pool: &Mutex<Option<NostrPool>>,
    keys: &EchoKeyPair,
    recipients: &[String],
    content: &str,
    on_result: impl FnOnce(Result<(), String>) + Send + 'static,
) {
    let wraps = build_nip17_gift_wraps_ext(keys, recipients, content, None, None, None, false)
        .map(|(_, wraps)| wraps)
        .map_err(|err| err.to_string());
    publish_tracked(
        pool,
        wraps,
        Box::new(move |result| on_result(result.map_err(|e| e.to_string()))),
    );
}

// 发布既可能同步失败，也可能通过回执回调结束。两条路径只能完成同一次投递一次。
fn publish_tracked(
    pool: &Mutex<Option<NostrPool>>,
    wraps: Result<Vec<NostrEvent>, String>,
    on_result: Completion,
) {
    let callback = Arc::new(Mutex::new(Some(on_result)));
    let pending = callback.clone();
    let result = wraps.map_err(failed).and_then(|wraps| {
        pool.guard()
            .as_ref()
            .ok_or(PublishError::NoConnectedRelay)?
            .publish_message_events(
                &wraps,
                Box::new(move |result| {
                    let done = pending.guard().take();
                    if let Some(done) = done {
                        done(result);
                    }
                }),
            )
            .map_err(|err| match err {
                NostrError::NoConnectedRelay => PublishError::NoConnectedRelay,
                other => failed(other.to_string()),
            })
    });
    if let Err(error) = result {
        let done = callback.guard().take();
        if let Some(done) = done {
            done(Err(error));
        }
    }
}

pub(super) async fn send_control_to_peer(
    node: Option<Arc<P2pNode>>,
    pool: Arc<Mutex<Option<NostrPool>>>,
    keys: EchoKeyPair,
    peer: String,
    content: String,
) {
    if let Some(node) = node {
        let chat = EchoEngine::p2p_social_chat(&peer, &content);
        if node.send_text(peer.clone(), chat).await.is_ok() {
            return;
        }
    }
    publish_control(&pool, &keys, &[peer], &content);
}

impl EchoEngine {
    pub(super) fn send_social_control(&self, recipients: &[String], ctrl: &SocialControl) {
        if recipients.is_empty() {
            return;
        }
        let Ok(js) = serde_json::to_string(ctrl) else {
            return;
        };
        let content = Arc::new(format!("{SOCIAL_CTRL_PREFIX}{js}"));
        let recipients = recipients.to_vec();
        let kp = self.keys.guard().clone();
        let nostr_pool = self.nostr_pool.clone();
        let p2p_node = self.p2p_node_handle();
        self.rt.spawn(async move {
            let mut nostr_targets = Vec::new();
            if let Some(node) = p2p_node {
                for peer_pk in recipients {
                    if !node.has_active_session(&peer_pk) {
                        nostr_targets.push(peer_pk);
                        continue;
                    }
                    let chat = Self::p2p_social_chat(&peer_pk, content.as_str());
                    if node.send_text(peer_pk.clone(), chat).await.is_err() {
                        nostr_targets.push(peer_pk);
                    }
                }
            } else {
                nostr_targets = recipients;
            }
            if nostr_targets.is_empty() {
                return;
            }
            publish_control(&nostr_pool, &kp, &nostr_targets, &content);
        });
    }

    pub(super) fn p2p_social_chat(peer_pk: &str, content: &str) -> P2pChatText {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        P2pChatText {
            message_id: format!("social:{nanos}:{}", &peer_pk[..8.min(peer_pk.len())]),
            conversation_id: format!("dm:{peer_pk}"),
            group_id: None,
            group_title: None,
            body: content.to_string(),
            created_at: now_unix_secs(),
        }
    }

    pub(super) fn send_p2p_social_control(&self, peer_pk: &str, ctrl: &SocialControl) -> bool {
        let Ok(js) = serde_json::to_string(ctrl) else {
            return false;
        };
        let Some(node) = self.p2p_node_handle() else {
            return false;
        };
        if !node.has_active_session(peer_pk) {
            return false;
        }
        let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
        let peer = peer_pk.to_string();
        let keys = self.keys.guard().clone();
        let pool = self.nostr_pool.clone();
        self.rt
            .spawn(send_control_to_peer(Some(node), pool, keys, peer, content));
        true
    }

    pub(super) fn send_message(
        &self,
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        send_original: bool,
    ) -> Result<Value, String> {
        self.send_message_with_id(
            conversation_id,
            body,
            attachment_path,
            attachment_name,
            route_override,
            None,
            send_original,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_message_with_id(
        &self,
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        existing_id: Option<String>,
        send_original: bool,
    ) -> Result<Value, String> {
        self.send_context().send_with_id(
            conversation_id,
            body,
            attachment_path,
            attachment_name,
            route_override,
            existing_id,
            None,
            send_original,
        )
    }

    pub(super) fn send_context(&self) -> SendContext {
        SendContext {
            runtime: self.rt.handle().clone(),
            storage: self.storage.clone(),
            events: self.events.clone(),
            last_smtp: self.last_smtp_sent.clone(),
            nostr_pool: self.nostr_pool.clone(),
            p2p_node: self.p2p_node.clone(),
            p2p_prewarm_cooldown: self.p2p_prewarm_cooldown.clone(),
            p2p_fail_cooldown: self.p2p_fail_cooldown.clone(),
            secrets: self.secrets.clone(),
            keys: self.keys.clone(),
        }
    }
}

pub(super) struct SendContext {
    pub runtime: tokio::runtime::Handle,
    pub storage: Arc<Mutex<Storage>>,
    pub events: Arc<Mutex<VecDeque<CoreEvent>>>,
    pub last_smtp: Arc<Mutex<Option<Instant>>>,
    pub nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    pub p2p_node: Arc<Mutex<Option<Arc<P2pNode>>>>,
    pub p2p_prewarm_cooldown: Arc<Mutex<std::collections::HashMap<String, Instant>>>,
    pub p2p_fail_cooldown:
        Arc<Mutex<std::collections::HashMap<String, connections::P2pFailureRecord>>>,
    pub secrets: Arc<Mutex<crate::vault::AccountSecrets>>,
    pub keys: Arc<Mutex<EchoKeyPair>>,
}

impl SendContext {
    #[allow(clippy::too_many_arguments)]
    pub fn send_with_id(
        &self,
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        existing_id: Option<String>,
        expected_media: Option<&Path>,
        send_original: bool,
    ) -> Result<Value, String> {
        let p2p_node_handle = self.p2p_node.guard().clone();
        let trimmed = body.trim().to_string();
        if trimmed.is_empty() && attachment_path.is_none() {
            return Err("消息内容与附件不能同时为空".to_string());
        }

        let (conv, email_cfg, display_name, account_media, kp, pending, original_time) = {
            let st = self.storage.guard();
            if expected_media.is_some_and(|expected| st.media_dir() != expected) {
                return Err("账号已切换，停止重试".into());
            }
            let conv = st
                .get_conversation(&conversation_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "会话不存在".to_string())?;
            let mut cfg = st.load_email_config().map_err(|e| e.to_string())?;
            let auth = self.secrets.guard().email_auth_code.clone();
            if !auth.is_empty() {
                cfg.auth_code = auth;
            }
            let dn = st
                .get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_string());
            let pending = match (&existing_id, conv.kind) {
                (Some(id), ConversationKind::Group) => {
                    Some(st.pending_recipients(id).map_err(|e| e.to_string())?)
                }
                _ => None,
            };
            let original_time = match existing_id.as_deref() {
                Some(id) => st
                    .message_by_id(id)
                    .map_err(|e| e.to_string())?
                    .map(|m| m.created_at),
                None => None,
            };
            let keys = self.keys.guard().clone();
            (
                conv,
                cfg,
                dn,
                st.media_dir().to_owned(),
                keys,
                pending,
                original_time,
            )
        };

        let now = now_unix_secs();

        if conv.left_or_removed {
            return Err("你已退出或被移出该群，无法继续发送消息".to_string());
        }

        // 独立「我的设备 / 文件传输助手」本地直写，不伪装成普通好友
        if conv.id.starts_with("self:") {
            let att = if let Some(ref p) = attachment_path {
                let bytes = fs::read(p).map_err(|e| format!("读取附件失败: {e}"))?;
                let name = attachment_name.clone().unwrap_or_else(|| {
                    Path::new(p)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file.bin".to_string())
                });
                let saved = self
                    .storage
                    .guard()
                    .store_media_blob(&name, &bytes, now)
                    .map_err(|e| e.to_string())?;
                Some((
                    name,
                    saved.to_string_lossy().to_string(),
                    bytes.len() as i64,
                ))
            } else {
                None
            };
            let mut nonce = [0u8; 8];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
            let msg = Message {
                id: format!("self:{now}:{}", hex::encode(nonce)),
                conversation_id: conv.id.clone(),
                sender_id: kp.pubkey_hex(),
                sender_name: display_name,
                body: trimmed,
                transport: TransportKind::P2p,
                encrypted: true,
                outgoing: true,
                status: MessageStatus::Sent,
                created_at: now,
                attachment_name: att.as_ref().map(|(n, _, _)| n.clone()),
                attachment_path: att.as_ref().map(|(_, p, _)| p.clone()),
                attachment_size: att.as_ref().map(|(_, _, s)| *s).unwrap_or(0),
                error: None,
                fallback_reason: Some("本地设备传输助手".to_string()),
            };
            self.storage
                .guard()
                .insert_message(&msg)
                .map_err(|e| e.to_string())?;
            return Ok(serde_json::to_value(msg).unwrap());
        }

        if conv.request_state != "accepted" {
            return Err("请先接受该消息请求或群邀请".to_string());
        }
        if conv.kind == ConversationKind::Direct {
            let st = self.storage.guard();
            let blocked_by_pk = conv
                .peer_pubkey
                .as_deref()
                .and_then(|pk| st.find_contact_by_pubkey(pk).ok().flatten())
                .is_some_and(|c| c.trust_state == "blocked");
            let blocked_by_email = conv
                .peer_email
                .as_deref()
                .and_then(|em| st.find_contact_by_email(em).ok().flatten())
                .is_some_and(|c| c.trust_state == "blocked");
            if blocked_by_pk || blocked_by_email {
                return Err("已拉黑该联系人，请先取消拉黑".to_string());
            }
        }

        // 若带附件，先读取并存入本地内容寻址缓存，计算统一 ContentDescriptor
        let attachment_info: Option<Attachment> = if let Some(ref p) = attachment_path {
            let mut bytes = fs::read(p).map_err(|e| format!("读取附件失败: {e}"))?;
            if bytes.len() > 48 * 1024 * 1024 {
                return Err("附件超过 48MB（超出邮箱普通附件上限）".to_string());
            }
            let mut name = attachment_name.clone().unwrap_or_else(|| {
                Path::new(p)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file.bin".to_string())
            });
            // 普通聊天图片（非贴纸、非重试、未勾选原图）自动压成清晰聊天图（1280px JPEG Q82），提速 20~50 倍
            if !send_original
                && existing_id.is_none()
                && !crate::models::is_sticker_attachment_name(&name)
            {
                if let Some((compressed_name, compressed_bytes)) =
                    crate::media_codec::compress_chat_image_if_beneficial(&name, &bytes)
                {
                    name = compressed_name;
                    bytes = compressed_bytes;
                }
            }
            let sha = sha256_hex(&bytes);
            if existing_id.is_some() {
                let stem = Path::new(p)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let sticker_stem = format!("sticker_{sha}");
                if stem != sha && stem != sticker_stem {
                    return Err("原附件内容校验失败，请重新选择文件".into());
                }
            }
            let is_new_sticker =
                crate::models::is_sticker_attachment_name(&name) && existing_id.is_none();
            if is_new_sticker && name.get(8..72) != Some(sha.as_str()) {
                return Err("贴纸文件名与内容哈希不一致".into());
            }
            let mime = infer_mime_type(&name);
            let saved = {
                let store = self.storage.guard();
                if store.media_dir() != account_media.as_path() {
                    return Err("账号已切换，停止发送".into());
                }
                if is_new_sticker {
                    let _ = store.touch_sticker_use(&sha, now);
                }
                store
                    .store_media_blob(&name, &bytes, now)
                    .map_err(|e| e.to_string())?
            };
            let desc = ContentDescriptor {
                sha256: sha,
                mime,
                size: bytes.len() as u64,
                file_name: name,
            };
            Some((desc, bytes, saved))
        } else {
            None
        };

        let content_kind = classify_content_kind(attachment_info.as_ref().map(|(d, _, _)| d.size));

        let nostr_online = self
            .nostr_pool
            .guard()
            .as_ref()
            .map(|p| p.connected_count() > 0)
            .unwrap_or(false);

        let mut nostr_recipients: Vec<String> = match conv.kind {
            ConversationKind::Direct => conv.peer_pubkey.iter().cloned().collect(),
            ConversationKind::Group => conv
                .members
                .iter()
                .filter(|m| !m.contains('@') && *m != &kp.pubkey_hex())
                .cloned()
                .collect(),
        };
        let mut email_recipients: Vec<String> = match conv.kind {
            ConversationKind::Direct => conv.peer_email.iter().cloned().collect(),
            ConversationKind::Group => conv
                .members
                .iter()
                .filter(|m| m.contains('@'))
                .cloned()
                .collect(),
        };
        if let Some(allowed) = pending {
            restrict_group_retry(&allowed, &mut nostr_recipients, &mut email_recipients)?;
        }
        let preference = route_override.unwrap_or(conv.preferred_route);
        if conv.kind == ConversationKind::Group {
            match preference {
                RoutePreference::ForceNostr => email_recipients.clear(),
                RoutePreference::ForceEmail => nostr_recipients.clear(),
                RoutePreference::Auto => {}
            }
        }
        let has_peer_pubkey = !nostr_recipients.is_empty();
        let has_peer_email = !email_recipients.is_empty();
        let email_enabled =
            email_cfg.enabled && !email_cfg.email.is_empty() && !email_cfg.auth_code.is_empty();

        let p2p_node_opt = p2p_node_handle;
        let p2p_status = p2p_node_opt
            .as_ref()
            .map(|n| n.status())
            .unwrap_or_default();
        let mut p2p_available = p2p_status.enabled && !p2p_status.blocked_by_proxy;
        let mut p2p_active_session = p2p_available
            && p2p_node_opt.as_ref().is_some_and(|n| {
                if conv.kind == ConversationKind::Direct {
                    nostr_recipients
                        .first()
                        .is_some_and(|pk| n.has_active_session(pk))
                } else {
                    !nostr_recipients.is_empty()
                        && nostr_recipients.iter().all(|pk| n.has_active_session(pk))
                }
            });
        // 连续 P2P 建连失败处于阶梯冷却期（30/60/120s）且存在可用降级通道时，直接走降级通道避免反复白等
        if p2p_available
            && conv.kind == ConversationKind::Direct
            && nostr_recipients
                .first()
                .is_some_and(|pk| connections::is_p2p_in_cooldown(&self.p2p_fail_cooldown, pk))
        {
            let has_fast_fallback = match content_kind {
                ContentKind::SmallMedia => nostr_online || (email_enabled && has_peer_email),
                ContentKind::LargeFile => email_enabled && has_peer_email,
                ContentKind::Text => nostr_online || (email_enabled && has_peer_email),
            };
            if has_fast_fallback {
                p2p_available = false;
                p2p_active_session = false;
            }
        }

        let mixed = conv.kind == ConversationKind::Group && has_peer_pubkey && has_peer_email;
        if mixed && !email_enabled {
            return Err("群内有纯邮箱成员，请先配置邮箱或明确选择仅发 Nostr".into());
        }
        // 混合群的邮箱地址属于另一批成员，不能当成公钥成员的备用地址。
        let plan = plan_route(
            preference,
            content_kind,
            has_peer_pubkey,
            has_peer_email && !mixed,
            p2p_active_session,
            p2p_available,
            nostr_online,
            email_enabled,
        )?;

        // 所有降级尝试共享唯一消息 ID，确保接收端跨 P2P / Nostr / Email 严格去重
        let retry = existing_id.is_some();
        let unified_mid = existing_id.unwrap_or_else(|| next_message_id(now));
        let delivery = Delivery {
            account_media,
            storage: self.storage.clone(),
            events: self.events.clone(),
            last_smtp: self.last_smtp.clone(),
            nostr_pool: self.nostr_pool.clone(),
            p2p_fail_cooldown: self.p2p_fail_cooldown.clone(),
            email_cfg,
            keys: kp,
            conversation: conv,
            message_id: unified_mid,
            body: trimmed,
            email_recipients,
            nostr_recipients,
            attachment: attachment_info,
            now: original_time.unwrap_or(now),
            plan,
        };
        // 若经 Nostr 发出私聊文字消息且当前尚无热 P2P 隧道，立即在后台静默预热 P2P，为后续发图做好准备
        if delivery.plan.primary == TransportKind::Nostr
            && delivery.conversation.kind == ConversationKind::Direct
            && delivery.attachment.is_none()
        {
            if let Some(peer_pk) = delivery.nostr_recipients.first() {
                connections::try_prewarm_p2p_with(
                    &self.runtime,
                    &self.p2p_node,
                    &self.p2p_prewarm_cooldown,
                    &self.p2p_fail_cooldown,
                    peer_pk,
                );
            }
        }
        delivery.start(
            &self.runtime,
            display_name,
            p2p_node_opt,
            email_enabled,
            mixed,
            retry,
        )
    }
}

#[test]
fn email_fallback_uses_structured_publish_error() {
    use crate::nostr::{RelayFailure, RelayFailureKind};
    assert!(PublishError::NoConnectedRelay.can_fallback_to_email());
    assert!(PublishError::AllRelaysRejected {
        message: "rejected".into(),
        details: vec![RelayFailure {
            relay: "wss://a".into(),
            kind: RelayFailureKind::DefinitiveReject,
            message: "blocked".into(),
        }],
    }
    .can_fallback_to_email());
    let unconfirmed = PublishError::Unconfirmed {
        message: "timeout".into(),
        details: vec![],
    };
    assert!(!unconfirmed.can_fallback_to_email());
    assert!(unconfirmed.is_unconfirmed());
    assert!(!PublishError::Failed {
        message: "interrupted".into()
    }
    .can_fallback_to_email());
}

impl Delivery {
    fn start(
        self,
        runtime: &tokio::runtime::Handle,
        display_name: String,
        node: Option<Arc<P2pNode>>,
        email_enabled: bool,
        mixed: bool,
        retry: bool,
    ) -> Result<Value, String> {
        let transport = self.plan.primary;
        let email = transport == TransportKind::Email;
        let mut message = Message {
            id: self.message_id.clone(),
            conversation_id: self.conversation.id.clone(),
            sender_id: if email {
                self.email_cfg.email.clone()
            } else {
                self.keys.pubkey_hex()
            },
            sender_name: display_name,
            body: self.body.clone(),
            transport,
            encrypted: !email
                || (self.conversation.kind == ConversationKind::Direct
                    && self.conversation.peer_pubkey.is_some()),
            outgoing: true,
            status: MessageStatus::Sending,
            created_at: self.now,
            attachment_name: self
                .attachment
                .as_ref()
                .map(|(desc, _, _)| desc.file_name.clone()),
            attachment_path: self
                .attachment
                .as_ref()
                .map(|(_, _, path)| path.to_string_lossy().into_owned()),
            attachment_size: self
                .attachment
                .as_ref()
                .map_or(0, |(desc, _, _)| desc.size as i64),
            error: None,
            fallback_reason: self.plan.fallback_reason_hint.map(str::to_owned),
        };
        if mixed {
            message.encrypted = false;
            message.fallback_reason = Some("混合群聊：分别投递公钥成员和邮箱成员".into());
            self.insert(&message, retry)?;
            runtime.spawn(self.send_mixed(node, message.fallback_reason.clone()));
            return Ok(serde_json::to_value(message).unwrap());
        }
        match transport {
            TransportKind::P2p => {
                let node = node.ok_or_else(|| "P2P 模块未就绪".to_string())?;
                message.fallback_reason = None;
                self.insert(&message, retry)?;
                runtime.spawn(self.send_direct(node, email_enabled));
            }
            TransportKind::Nostr => {
                self.insert(&message, retry)?;
                let allow_email = self.plan.fallback == Some(TransportKind::Email) && email_enabled;
                runtime.spawn(self.send_nostr(message.fallback_reason.clone(), allow_email));
            }
            TransportKind::Email => {
                self.insert(&message, retry)?;
                let manifest = self.plan.send_nostr_manifest_on_email;
                runtime.spawn(self.send_email_fallback(
                    message.fallback_reason.clone(),
                    manifest,
                    None,
                ));
            }
        }
        Ok(serde_json::to_value(message).unwrap())
    }

    // 账号切换或消息已送达时，停止后续降级，避免跨账号写入和重复发送。
    fn update_status(
        &self,
        status: MessageStatus,
        transport: TransportKind,
        error: Option<&str>,
        reason: Option<&str>,
    ) -> bool {
        let store = self.storage.guard();
        if store.media_dir() != self.account_media.as_path() {
            return false;
        }
        let Ok(Some(message)) =
            store.update_message_status(&self.message_id, status, transport, error, reason)
        else {
            return false;
        };
        EchoEngine::push_event(&self.events, CoreEvent::MessageUpdated { message });
        true
    }

    async fn send_nostr(self, reason: Option<String>, allow_email: bool) {
        if !allow_email
            || self.conversation.kind != ConversationKind::Direct
            || self.email_recipients.is_empty()
        {
            self.queue_nostr(self.completion(TransportKind::Nostr, reason.as_deref()))
                .await;
            return;
        }
        match self.publish_nostr_once().await {
            Ok(()) => self.finish(TransportKind::Nostr, Ok(()), reason.as_deref()),
            Err(error) => {
                // 连接池停止、超时、断线或限流都属于“可能已送达”，禁止自动补邮箱造成重复。
                // 仅发布前无可用中继或全部中继明确永久拒收时才允许自动降级邮箱。
                if !error.can_fallback_to_email() {
                    let status = if error.is_unconfirmed() {
                        MessageStatus::Unconfirmed
                    } else {
                        MessageStatus::Failed
                    };
                    self.update_status(
                        status,
                        TransportKind::Nostr,
                        Some(&error.to_string()),
                        reason.as_deref(),
                    );
                    return;
                }
                let reason = "Nostr 明确未投递，已自动降级邮箱";
                if self.update_status(
                    MessageStatus::Sending,
                    TransportKind::Email,
                    None,
                    Some(reason),
                ) {
                    let manifest = self.plan.send_nostr_manifest_on_email;
                    self.send_email_fallback(Some(reason.to_owned()), manifest, None)
                        .await;
                }
            }
        }
    }

    async fn publish_nostr_once(&self) -> Result<(), PublishError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.queue_nostr(Box::new(move |result| {
            let _ = tx.send(result);
        }))
        .await;
        tokio::time::timeout(Duration::from_secs(95), rx)
            .await
            .map_err(|_| PublishError::Unconfirmed {
                message: "中继确认超时，消息可能已送达".to_owned(),
                details: Vec::new(),
            })?
            .map_err(|_| PublishError::Unconfirmed {
                message: "Nostr 发布任务中断".to_owned(),
                details: vec![],
            })?
    }

    fn insert(&self, message: &Message, retry: bool) -> Result<(), String> {
        let store = self.storage.guard();
        if store.media_dir() != self.account_media.as_path() {
            return Err("账号已切换，停止发送".into());
        }
        let ready = if retry {
            store
                .prepare_message_retry(&message.id, message.transport)
                .map_err(|e| e.to_string())?
                .is_some()
        } else if self.conversation.kind == ConversationKind::Group {
            store
                .insert_group_message(message, &self.nostr_recipients, &self.email_recipients)
                .map_err(|e| e.to_string())?
        } else {
            store.insert_message(message).map_err(|e| e.to_string())?
        };
        if !ready {
            return Err("原消息不存在或已在投递，停止重复发送".into());
        }
        Ok(())
    }

    fn group_id(&self) -> Option<&str> {
        self.conversation.id.strip_prefix("grp:")
    }

    fn group_title(&self) -> Option<&str> {
        (self.conversation.kind == ConversationKind::Group)
            .then_some(self.conversation.title.as_str())
    }

    fn wraps(&self, content: &str, include_self: bool) -> Result<Vec<NostrEvent>, String> {
        crate::nostr::build_nip17_gift_wraps_at(
            &self.keys,
            &self.nostr_recipients,
            content,
            self.group_id(),
            self.group_title(),
            Some(&self.message_id),
            include_self,
            self.now,
        )
        .map(|(_, wraps)| wraps)
        .map_err(|err| err.to_string())
    }

    fn rumor_overhead_bytes(&self) -> usize {
        calc_rumor_overhead_bytes(
            self.nostr_recipients.len(),
            self.group_id(),
            self.group_title(),
            &self.message_id,
        )
    }

    async fn message_wraps(&self) -> Result<Vec<NostrEvent>, String> {
        let Some((descriptor, bytes, _)) = &self.attachment else {
            return self.wraps(&self.body, true);
        };
        if !self.plan.inline_nostr_media {
            return Err("大附件禁止经 Nostr 传输".to_string());
        }
        // 统一媒体 SHA-256 乐观引用：私聊对端已知持有同哈希资源时，只发 1 条轻量引用消息（对端若清缓存/换机未命中将自动回发 MediaFetch 补发）
        if self.conversation.kind == ConversationKind::Direct && self.nostr_recipients.len() == 1 {
            let peer = &self.nostr_recipients[0];
            let peer_known = {
                let st = self.storage.guard();
                st.media_dir() == self.account_media.as_path()
                    && st.peer_has_media(peer, &descriptor.sha256)
            };
            if peer_known {
                let media_ref = NostrMediaRef {
                    v: 1,
                    message_id: self.message_id.clone(),
                    body: self.body.clone(),
                    descriptor: descriptor.clone(),
                };
                if let Ok(json) = serde_json::to_string(&media_ref) {
                    let payload = format!("{NOSTR_MEDIA_REF_PREFIX}{json}");
                    return self.wraps(&payload, true);
                }
            }
        }
        let payloads = encode_small_media_payloads_with_overhead(
            &self.message_id,
            &self.body,
            descriptor,
            bytes,
            self.rumor_overhead_bytes(),
        )?;
        // 多片小媒体不再给自己重复发 48 份本体副本（事件数、加密耗时与中继流量直接减半），
        // 且把密集 NIP-17 加密移入 spawn_blocking，避免阻塞 2 线程 Tokio 异步网络调度。
        let include_self = payloads.len() == 1;
        let keys = self.keys.clone();
        let recipients = self.nostr_recipients.clone();
        let group_id = self.group_id().map(str::to_owned);
        let group_title = self.group_title().map(str::to_owned);
        let message_id = self.message_id.clone();
        let created_at = self.now;
        tokio::task::spawn_blocking(move || {
            let mut all_wraps = Vec::with_capacity(payloads.len() * (recipients.len() + usize::from(include_self)));
            for payload in payloads {
                let (_, wraps) = crate::nostr::build_nip17_gift_wraps_at(
                    &keys,
                    &recipients,
                    &payload,
                    group_id.as_deref(),
                    group_title.as_deref(),
                    Some(&message_id),
                    include_self,
                    created_at,
                )
                .map_err(|err| err.to_string())?;
                all_wraps.extend(wraps);
            }
            Ok(all_wraps)
        })
        .await
        .map_err(|err| format!("加密任务中断: {err}"))?
    }

    fn completion(&self, transport: TransportKind, reason: Option<&str>) -> Completion {
        let storage = self.storage.clone();
        let events = self.events.clone();
        let message_id = self.message_id.clone();
        let account_media = self.account_media.clone();
        let reason = reason.map(str::to_owned);
        Box::new(move |result| {
            let status = match (&result, transport) {
                (Ok(()), TransportKind::Nostr) => MessageStatus::RelayAccepted,
                (Ok(()), _) => MessageStatus::Sent,
                (Err(error), _) if error.is_unconfirmed() => MessageStatus::Unconfirmed,
                (Err(_), _) => MessageStatus::Failed,
            };
            let store = storage.guard();
            if store.media_dir() != account_media.as_path() {
                return;
            }
            let updated = store.update_message_status(
                &message_id,
                status,
                transport,
                result.err().map(|e| e.to_string()).as_deref(),
                reason.as_deref(),
            );
            if let Ok(Some(message)) = updated {
                EchoEngine::push_event(&events, CoreEvent::MessageUpdated { message });
            }
        })
    }

    async fn queue_nostr(&self, completion: Completion) {
        let wraps = self.message_wraps().await;
        if self.storage.guard().media_dir() != self.account_media.as_path() {
            return;
        }
        publish_tracked(&self.nostr_pool, wraps, completion);
    }

    fn finish(&self, transport: TransportKind, result: Result<(), String>, reason: Option<&str>) {
        self.completion(transport, reason)(result.map_err(failed));
    }

    fn track_channel(&self, email: bool, done: Completion) -> Completion {
        let storage = self.storage.clone();
        let media = self.account_media.clone();
        let id = self.message_id.clone();
        Box::new(move |result| {
            let result = result.and_then(|_| {
                let store = storage.guard();
                if store.media_dir() != media.as_path() {
                    return Err(failed("账号已切换".into()));
                }
                store
                    .accept_recipient_channel(&id, email)
                    .map_err(|e| failed(e.to_string()))
            });
            done(result);
        })
    }

    async fn send_mixed(mut self, node: Option<Arc<P2pNode>>, reason: Option<String>) {
        let (peers, mail) = split_completion(self.completion(self.plan.primary, reason.as_deref()));
        let peers = self.track_channel(false, peers);
        let mail = self.track_channel(true, mail);
        if self.plan.primary == TransportKind::P2p {
            let result = match node {
                Some(node) => self.send_to_peers(&node).await,
                None => Err(P2pError::Disabled),
            };
            if matches!(result, Err(P2pError::Cancelled)) {
                drop(peers);
                drop(mail);
                self.finish(
                    TransportKind::P2p,
                    Err(P2pError::Cancelled.to_string()),
                    Some("传输已取消"),
                );
                return;
            }
            if result.is_err() && self.plan.fallback == Some(TransportKind::Nostr) {
                self.queue_nostr(peers).await;
            } else {
                peers(result.map_err(|err| failed(err.to_string())));
            }
        } else {
            self.queue_nostr(peers).await;
        }
        self.send_email_fallback(reason, false, Some(mail)).await;
    }

    async fn send_to_peers(&mut self, node: &P2pNode) -> Result<(), P2pError> {
        // 群成员较多时使用最多 3 路有界并发，避免单个离线成员串行拖慢整个群发送
        let sem = Arc::new(tokio::sync::Semaphore::new(3));
        let this = &*self;
        let mut futs = Vec::with_capacity(this.nostr_recipients.len());
        for peer in &this.nostr_recipients {
            let sem = sem.clone();
            let peer = peer.clone();
            let had_session = node.has_active_session(&peer);
            futs.push(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (peer, Err(P2pError::Cancelled));
                };
                let res = if let Some((descriptor, _, path)) = &this.attachment {
                    let offer = P2pFileOffer {
                        transfer_id: format!(
                            "{}:{}",
                            this.message_id,
                            &peer[..8.min(peer.len())]
                        ),
                        message_id: this.message_id.clone(),
                        conversation_id: this.conversation.id.clone(),
                        group_id: this.group_id().map(str::to_owned),
                        group_title: this.group_title().map(str::to_owned),
                        body: this.body.clone(),
                        created_at: this.now,
                        descriptor: descriptor.clone(),
                    };
                    // 仅限制握手和 FileAccept，已开始的数据传输仍按有效进度判断。
                    let p2p_timeout = if had_session && this.plan.fallback.is_some() {
                        Duration::from_millis(if this.plan.inline_nostr_media {
                            1500
                        } else {
                            3000
                        })
                    } else if had_session {
                        Duration::from_secs(10)
                    } else if this.plan.inline_nostr_media {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_secs(8)
                    };
                    node.send_file(peer.clone(), offer, path.clone(), p2p_timeout)
                        .await
                } else {
                    let chat = P2pChatText {
                        message_id: this.message_id.clone(),
                        conversation_id: this.conversation.id.clone(),
                        group_id: this.group_id().map(str::to_owned),
                        group_title: this.group_title().map(str::to_owned),
                        body: this.body.clone(),
                        created_at: this.now,
                    };
                    node.send_text(peer.clone(), chat).await
                };
                match &res {
                    Ok(()) => {
                        connections::clear_p2p_failure(&this.p2p_fail_cooldown, &peer);
                        if let Some((desc, _, _)) = &this.attachment {
                            let st = this.storage.guard();
                            if st.media_dir() == this.account_media.as_path() {
                                let _ = st.mark_peer_has_media(&peer, &desc.sha256, now_unix_secs());
                            }
                        }
                    }
                    Err(P2pError::Timeout(_) | P2pError::NotConnected | P2pError::Io(_)) => {
                        connections::record_p2p_failure(&this.p2p_fail_cooldown, &peer);
                    }
                    Err(_) => {}
                }
                (peer, res)
            });
        }
        let results = futures_util::future::join_all(futs).await;
        let mut first_err: Option<P2pError> = None;
        let mut failed_peers = Vec::new();
        for (peer, res) in results {
            if let Err(err) = res {
                // 任意一路收到用户主动取消时优先保留 Cancelled，绝不触发自动降级
                if matches!(err, P2pError::Cancelled) {
                    return Err(P2pError::Cancelled);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                failed_peers.push(peer);
            }
        }
        if let Some(err) = first_err {
            // 群聊仅对 P2P 失败的成员降级 Nostr，不再对已直连送达的成员重复发中继
            if self.conversation.kind == ConversationKind::Group && !failed_peers.is_empty() {
                self.nostr_recipients = failed_peers;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn send_direct(mut self, node: Arc<P2pNode>, email_enabled: bool) {
        let Err(p2p_err) = self.send_to_peers(&node).await else {
            self.finish(TransportKind::P2p, Ok(()), None);
            return;
        };
        if matches!(p2p_err, P2pError::Cancelled) {
            self.finish(
                TransportKind::P2p,
                Err(p2p_err.to_string()),
                Some("传输已取消"),
            );
            return;
        }
        // 仅当对端不在失败冷却期时才后台继续尝试建连，避免小图刚超时又发一轮重复 Offer 轰炸中继
        if self.attachment.is_some()
            && self.plan.inline_nostr_media
            && self.conversation.kind == ConversationKind::Direct
        {
            if let Some(peer) = self.nostr_recipients.first().cloned() {
                if !node.has_active_session(&peer)
                    && !connections::is_p2p_in_cooldown(&self.p2p_fail_cooldown, &peer)
                {
                    let bg_node = node.clone();
                    tokio::spawn(async move {
                        let _ = bg_node.connect_peer(peer, Duration::from_secs(8)).await;
                    });
                }
            }
        }
        let error = p2p_err.to_string();
        let has_file = self.attachment.is_some();
        let reason = if has_file {
            format!("P2P 直连失败（{error}），已自动降级")
        } else {
            format!("P2P 会话断开（{error}），文字已自动降级")
        };
        match self.plan.fallback {
            Some(TransportKind::Nostr) | None if !has_file || self.plan.inline_nostr_media => {
                if self.update_status(
                    MessageStatus::Sending,
                    TransportKind::Nostr,
                    None,
                    Some(&reason),
                ) {
                    self.send_nostr(Some(reason), email_enabled).await;
                }
            }
            Some(TransportKind::Email) if !self.email_recipients.is_empty() => {
                let manifest = has_file && self.plan.send_nostr_manifest_on_email;
                self.send_email_fallback(Some(reason), manifest, None).await;
            }
            _ => self.finish(
                TransportKind::P2p,
                Err(error),
                Some(if has_file {
                    "P2P 失败且无可用降级通道"
                } else {
                    &reason
                }),
            ),
        }
    }

    async fn send_email_fallback(
        mut self,
        reason: Option<String>,
        send_manifest: bool,
        completion: Option<Completion>,
    ) {
        let conv = &self.conversation;
        let body = &self.body;
        let last_smtp = &self.last_smtp;
        let unified_mid = &self.message_id;
        let email_recipients = std::mem::take(&mut self.email_recipients);
        let att = self
            .attachment
            .take()
            .map(|(descriptor, bytes, _)| (descriptor, bytes));
        let subject = if conv.kind == ConversationKind::Group {
            format!("[QQectomy 群] {}", conv.title)
        } else {
            format!("[QQectomy] {}", conv.title)
        };
        let manifest_desc = att.as_ref().map(|(d, _)| d.clone());
        let req = OutgoingEmail {
            recipients: email_recipients,
            subject,
            body: body.clone(),
            recipient_pubkey_hex: conv.peer_pubkey.clone(),
            group_id: conv.id.strip_prefix("grp:").map(|s| s.to_string()),
            group_title: if conv.kind == ConversationKind::Group {
                Some(conv.title.clone())
            } else {
                None
            },
            attachment: att.map(|(d, b)| (d.file_name, b)),
            echo_msg_id: Some(unified_mid.clone()),
        };

        // QQ 邮箱 SMTP 防反垃圾频控：两次发信至少间隔 1.5s
        let wait = {
            let guard = last_smtp.guard();
            guard.and_then(|t| {
                let elapsed = t.elapsed();
                if elapsed < Duration::from_millis(1500) {
                    Some(Duration::from_millis(1500) - elapsed)
                } else {
                    None
                }
            })
        };
        if let Some(d) = wait {
            tokio::time::sleep(d).await;
        }
        {
            let store = self.storage.guard();
            if store.media_dir() != self.account_media.as_path() {
                return;
            }
            if completion.is_none() && self.plan.primary != TransportKind::Email {
                // 经 Nostr 降级时消息已切到邮箱，直接从 P2P 降级时仍为 P2P。
                let expected = if self.plan.fallback == Some(TransportKind::Nostr)
                    || self.plan.primary == TransportKind::Nostr
                {
                    TransportKind::Email
                } else {
                    TransportKind::P2p
                };
                match store.awaiting_fallback(unified_mid, expected) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => {
                        drop(store);
                        self.finish(
                            expected,
                            Err(error.to_string()),
                            reason.as_deref(),
                        );
                        return;
                    }
                }
            }
        }
        let res = send_email(&self.email_cfg, &self.keys, req).await;
        *last_smtp.guard() = Some(Instant::now());
        let result = match res {
            Ok(mid) => {
                if send_manifest && !self.nostr_recipients.is_empty() {
                    if let Some(desc) = manifest_desc {
                        let mf = NostrFileManifest {
                            v: 1,
                            message_id: unified_mid.clone(),
                            body: body.clone(),
                            descriptor: desc,
                            delivered_via: "email".to_string(),
                        };
                        if let Ok(js) = serde_json::to_string(&mf) {
                            let content = format!("{NOSTR_FILE_MANIFEST_PREFIX}{js}");
                            if let Ok(wraps) = self.wraps(&content, false) {
                                let _ = enqueue(&self.nostr_pool, &wraps, "Nostr 未就绪");
                            }
                        }
                    }
                }
                let store = self.storage.guard();
                if store.media_dir() == self.account_media.as_path() {
                    let _ = store.record_email_thread(&mid, &conv.id, self.now);
                }
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        };
        if let Some(completion) = completion {
            completion(result.map_err(failed));
        } else {
            self.finish(TransportKind::Email, result, reason.as_deref());
        }
    }
}

/// 供首发与选择性缺片补发共用的 Rumor JSON 固定开销估算，确保两侧分片边界与总片数完全一致。
fn calc_rumor_overhead_bytes(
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
pub(super) async fn fulfill_media_fetch(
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
        if !msg.outgoing {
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
                    .send_file(requester_pk.clone(), offer, cas_path, Duration::from_secs(6))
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
            let want: std::collections::HashSet<usize> =
                indices.into_iter().take(MAX_SMALL_MEDIA_CHUNKS).map(usize::from).collect();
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
pub(super) fn encode_small_media_payloads(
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

pub(super) fn encode_small_media_payloads_with_overhead(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_second_messages_keep_order_and_receipt_format() {
        let now = now_unix_secs();
        let ids: Vec<_> = (0..128).map(|_| next_message_id(now)).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(ids.iter().all(|id| id
            .strip_prefix("msg:")
            .is_some_and(|s| { s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit()) })));
    }

    #[test]
    fn tracked_publish_reports_preflight_failures_once() {
        let pool = Mutex::new(None);
        for (wraps, expected) in [
            (Err("encode".to_owned()), failed("encode".to_owned())),
            (Ok(Vec::new()), PublishError::NoConnectedRelay),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            publish_tracked(&pool, wraps, Box::new(move |r| tx.send(r).unwrap()));
            assert_eq!(rx.try_recv().unwrap(), Err(expected));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn retry_excludes_new_members_removed_members_and_missing_snapshots() {
        let mut peers = vec!["old".into(), "new".into()];
        let mut emails = vec!["old@example.org".into(), "new@example.org".into()];
        let pending = vec!["old".into(), "gone".into(), "old@example.org".into()];
        restrict_group_retry(&pending, &mut peers, &mut emails).unwrap();
        assert_eq!(peers, vec!["old"]);
        assert_eq!(emails, vec!["old@example.org"]);
        assert!(restrict_group_retry(&[], &mut peers, &mut emails).is_err());
        assert!(restrict_group_retry(&["gone".into()], &mut peers, &mut emails).is_err());
    }

    #[test]
    fn mixed_delivery_waits_for_both_channels_and_retains_errors() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let output = results.clone();
        let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
        email(Ok(()));
        assert!(results.guard().is_empty());
        let error = PublishError::Unconfirmed {
            message: "中继未确认".to_owned(),
            details: vec![],
        };
        nostr(Err(error.clone()));
        assert_eq!(*results.guard(), vec![Err(error)]);

        let output = results.clone();
        let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
        nostr(Ok(()));
        assert_eq!(results.guard().len(), 1);
        email(Ok(()));
        assert_eq!(results.guard()[1], Ok(()));
    }
}
