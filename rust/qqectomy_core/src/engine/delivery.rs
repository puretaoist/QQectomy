mod pipeline;
mod small_media;
#[cfg(test)]
mod tests;

use self::small_media::calc_rumor_overhead_bytes;
#[cfg(test)]
pub(super) use self::small_media::encode_small_media_payloads;
pub(super) use self::small_media::{
    encode_small_media_payloads_with_overhead, fulfill_media_fetch,
};
use super::{classify_content_kind, connections, plan_route, EchoEngine, EngineLock, RoutePlan};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    ContentDescriptor, ContentKind, Conversation, ConversationKind, CoreEvent, DeliveryOptions,
    EmailConfig, Message, MessageStatus, RoutePreference, TransportKind,
};
use crate::nostr::{
    build_nip17_gift_wraps_ext, now_unix_secs, NostrError, NostrEvent, NostrPool, PublishError,
};
use crate::p2p::{infer_mime_type, P2pChatText, P2pNode};
use crate::social::{SocialControl, SOCIAL_CTRL_PREFIX};
use crate::storage::Storage;
use serde_json::Value;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

type Attachment = (ContentDescriptor, Vec<u8>, PathBuf);
type Completion = Box<dyn FnOnce(Result<(), PublishError>) + Send>;

fn failed(message: String) -> PublishError {
    PublishError::Failed { message }
}

// 保持 msg: + 24 位十六进制格式，同一秒按本进程的发送顺序排序。
pub(super) fn next_message_id(now: i64) -> String {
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

pub(super) enum SendIntent {
    New(DeliveryOptions),
    Retry(String),
}

struct Delivery {
    options: DeliveryOptions,
    storage: Arc<Mutex<Storage>>,
    account_media: PathBuf,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    last_smtp: Arc<Mutex<Option<Instant>>>,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_fail_cooldown: Arc<Mutex<std::collections::HashMap<String, connections::P2pFailureRecord>>>,
    email_cfg: Option<EmailConfig>,
    keys: EchoKeyPair,
    conversation: Conversation,
    message_id: String,
    body: String,
    reply_to_id: Option<String>,
    reply_to_sender: Option<String>,
    reply_to_snippet: Option<String>,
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
    publish_with_progress(pool, wraps, None, on_result);
}

pub(super) fn publish_with_progress(
    pool: &Mutex<Option<NostrPool>>,
    wraps: Result<Vec<NostrEvent>, String>,
    accepted: Option<crate::nostr::RecipientAccepted>,
    on_result: Completion,
) {
    let callback = Arc::new(Mutex::new(Some(on_result)));
    let pending = callback.clone();
    let result = wraps.map_err(failed).and_then(|wraps| {
        pool.guard()
            .as_ref()
            .ok_or(PublishError::NoConnectedRelay)?
            .publish_with_progress(
                &wraps,
                accepted,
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
            reply_to_id: None,
            reply_to_sender: None,
            reply_to_snippet: None,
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_message(
        &self,
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        send_original: bool,
        reply_to_id: Option<String>,
    ) -> Result<Value, String> {
        if attachment_path.is_none() {
            if let Some(res) =
                self.try_send_local_bot_dm(&conversation_id, &body, reply_to_id.as_deref())
            {
                return res;
            }
        }
        let conv_for_bot = conversation_id.clone();
        let has_attachment = attachment_path.is_some();
        let res = self.send_context().send_with_intent(
            conversation_id,
            body,
            attachment_path,
            attachment_name,
            route_override,
            SendIntent::New(DeliveryOptions::default()),
            None,
            send_original,
            reply_to_id,
        );
        if !has_attachment {
            if let Ok(ref sent_val) = res {
                self.maybe_dispatch_local_group_bot_triggers(&conv_for_bot, sent_val);
            }
        }
        res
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
    pub(super) fn send_with_intent(
        &self,
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
        intent: SendIntent,
        expected_media: Option<&Path>,
        send_original: bool,
        reply_to_id: Option<String>,
    ) -> Result<Value, String> {
        let p2p_node_handle = self.p2p_node.guard().clone();
        let trimmed = body.trim().to_string();
        if trimmed.is_empty() && attachment_path.is_none() {
            return Err("消息内容与附件不能同时为空".to_string());
        }

        let (
            conv,
            email_cfg,
            display_name,
            account_media,
            kp,
            pending,
            original_time,
            existing_id,
            options,
            resolved_reply,
        ) = {
            let st = self.storage.guard();
            if expected_media.is_some_and(|expected| st.media_dir() != expected) {
                return Err("账号已切换，停止重试".into());
            }
            let conv = st
                .get_conversation(&conversation_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "会话不存在".to_string())?;
            let (existing_id, options) = match intent {
                SendIntent::New(options) => (None, options),
                SendIntent::Retry(id) => {
                    let saved = st.delivery_options(&id).map_err(|e| e.to_string())?;
                    (Some(id), saved)
                }
            };
            // 无邮件权限时不加载 SMTP 凭据，所有降级路径复用同一份通道能力。
            let cfg = if options.policy.allows_email() {
                let mut cfg = st.load_email_config().map_err(|e| e.to_string())?;
                let auth = self.secrets.guard().email_auth_code.clone();
                if !auth.is_empty() {
                    cfg.auth_code = auth;
                }
                (cfg.enabled && !cfg.email.is_empty() && !cfg.auth_code.is_empty()).then_some(cfg)
            } else {
                None
            };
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
            let original_msg = match existing_id.as_deref() {
                Some(id) => st.message_by_id(id).map_err(|e| e.to_string())?,
                None => None,
            };
            let original_time = original_msg.as_ref().map(|m| m.created_at);
            let resolved_reply = if let Some(ref orig) = original_msg {
                (
                    orig.reply_to_id.clone(),
                    orig.reply_to_sender.clone(),
                    orig.reply_to_snippet.clone(),
                )
            } else if let Some(rid) = reply_to_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(target) = st.message_by_id(rid).map_err(|e| e.to_string())? {
                    if target.conversation_id == conv.id && !target.recalled {
                        let snippet = if target.body.starts_with("\x1eQQECTOMY_LOTTIE_V1:") {
                            "[动态表情]".to_string()
                        } else if !target.body.trim().is_empty() {
                            super::mentions::plain(target.body.trim())
                                .chars()
                                .take(100)
                                .collect::<String>()
                        } else if let Some(ref att) = target.attachment_name {
                            if crate::models::is_sticker_attachment_name(att) {
                                "[表情]".to_string()
                            } else {
                                format!("[附件] {att}")
                            }
                        } else {
                            String::new()
                        };
                        (
                            Some(target.id),
                            Some(target.sender_name.chars().take(64).collect()),
                            Some(snippet),
                        )
                    } else {
                        (None, None, None)
                    }
                } else {
                    (None, None, None)
                }
            } else {
                (None, None, None)
            };
            let keys = self.keys.guard().clone();
            if conv.kind == ConversationKind::Group {
                let my_pk = keys.pubkey_hex();
                let check_now = now_unix_secs();
                let has_media =
                    attachment_path.is_some() || trimmed.starts_with("\x1eQQECTOMY_LOTTIE_V1:");
                conv.can_send_group_message(&my_pk, has_media, check_now)?;
                if existing_id.is_none() {
                    let slow = conv.slow_mode_secs_for(&my_pk);
                    if slow > 0 {
                        if let Ok(Some(last_ts)) = st.last_outgoing_message_time(&conv.id) {
                            let elapsed = check_now.saturating_sub(last_ts);
                            if (0..i64::from(slow)).contains(&elapsed) {
                                let wait = i64::from(slow) - elapsed;
                                return Err(format!("慢速模式冷却中，请 {wait} 秒后再发言"));
                            }
                        }
                    }
                }
                super::mentions::validate_with_permissions(
                    &trimmed,
                    &my_pk,
                    &conv.members,
                    conv.can_mention_all(&my_pk),
                )?;
            }
            (
                conv,
                cfg,
                dn,
                st.media_dir().to_owned(),
                keys,
                pending,
                original_time,
                existing_id,
                options,
                resolved_reply,
            )
        };
        let (reply_to_id, reply_to_sender, reply_to_snippet) = resolved_reply;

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
                reply_to_id,
                reply_to_sender,
                reply_to_snippet,
                ..Message::default()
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
        super::routing::apply_recipient_policy(
            options.policy,
            preference,
            conv.kind,
            &mut nostr_recipients,
            &mut email_recipients,
        )?;
        let has_peer_pubkey = !nostr_recipients.is_empty();
        let has_peer_email = !email_recipients.is_empty();
        let email_enabled = email_cfg.is_some();

        let p2p_node_opt = p2p_node_handle;
        let p2p_status = p2p_node_opt
            .as_ref()
            .map(|n| n.status())
            .unwrap_or_default();
        let mut p2p_available = p2p_status.enabled && !p2p_status.blocked_by_proxy;
        let p2p_active_session = p2p_available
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
        // 连续 P2P 建连失败处于阶梯冷却期（30/60/120s）且当前并无已连通热会话时，跳过冷打洞直接走降级通道，绝不误杀已直连的热会话
        if p2p_available
            && !p2p_active_session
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
            options,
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
            reply_to_id,
            reply_to_sender,
            reply_to_snippet,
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
        delivery.start(&self.runtime, display_name, p2p_node_opt, mixed, retry)
    }
}
