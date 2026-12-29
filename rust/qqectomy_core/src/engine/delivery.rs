use super::{classify_content_kind, plan_route, EchoEngine, EngineLock, RoutePlan};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::email::{send_email, OutgoingEmail};
use crate::models::{
    ContentDescriptor, Conversation, ConversationKind, CoreEvent, EmailConfig, Message,
    MessageStatus, RoutePreference, TransportKind,
};
use crate::nostr::{build_nip17_gift_wraps_ext, now_unix_secs, NostrEvent, NostrPool};
use crate::p2p::{
    infer_mime_type, NostrFileManifest, NostrInlineMedia, P2pChatText, P2pFileOffer, P2pNode,
    NOSTR_FILE_MANIFEST_PREFIX, NOSTR_SMALL_MEDIA_PREFIX,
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
use tokio::runtime::Runtime;

type Attachment = (ContentDescriptor, Vec<u8>, PathBuf);
type Completion = Box<dyn FnOnce(Result<(), String>) + Send>;

fn split_completion(completion: Completion) -> (Completion, Completion) {
    let remaining = Arc::new(Mutex::new((2u8, Vec::<String>::new(), Some(completion))));
    let callback = || {
        let remaining = remaining.clone();
        Box::new(move |result: Result<(), String>| {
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
                        Err(state.1.join("；"))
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
    ) -> Result<Value, String> {
        let trimmed = body.trim().to_string();
        if trimmed.is_empty() && attachment_path.is_none() {
            return Err("消息内容与附件不能同时为空".to_string());
        }

        let (conv, email_cfg, display_name) = {
            let st = self.storage.guard();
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
            (conv, cfg, dn)
        };

        let kp = self.keys.guard().clone();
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
            let msg = Message {
                id: format!("self:{now}:{}", &sha256_hex(trimmed.as_bytes())[..12]),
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
            let bytes = fs::read(p).map_err(|e| format!("读取附件失败: {e}"))?;
            if bytes.len() > 48 * 1024 * 1024 {
                return Err("附件超过 48MB（超出邮箱普通附件上限）".to_string());
            }
            let name = attachment_name.clone().unwrap_or_else(|| {
                Path::new(p)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file.bin".to_string())
            });
            let sha = sha256_hex(&bytes);
            let mime = infer_mime_type(&name);
            let saved = self
                .storage
                .guard()
                .store_media_blob(&name, &bytes, now)
                .map_err(|e| e.to_string())?;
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

        let nostr_recipients: Vec<String> = match conv.kind {
            ConversationKind::Direct => conv.peer_pubkey.iter().cloned().collect(),
            ConversationKind::Group => conv
                .members
                .iter()
                .filter(|m| !m.contains('@') && *m != &kp.pubkey_hex())
                .cloned()
                .collect(),
        };
        let email_recipients: Vec<String> = match conv.kind {
            ConversationKind::Direct => conv.peer_email.iter().cloned().collect(),
            ConversationKind::Group => conv
                .members
                .iter()
                .filter(|m| m.contains('@'))
                .cloned()
                .collect(),
        };
        let has_peer_pubkey = !nostr_recipients.is_empty();
        let has_peer_email = !email_recipients.is_empty();
        let email_enabled =
            email_cfg.enabled && !email_cfg.email.is_empty() && !email_cfg.auth_code.is_empty();

        let p2p_node_opt = self.p2p_node_handle();
        let p2p_status = p2p_node_opt
            .as_ref()
            .map(|n| n.status())
            .unwrap_or_default();
        let p2p_available = p2p_status.enabled && !p2p_status.blocked_by_proxy;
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

        let plan = plan_route(
            route_override.unwrap_or(conv.preferred_route),
            content_kind,
            has_peer_pubkey,
            has_peer_email,
            p2p_active_session,
            p2p_available,
            nostr_online,
            email_enabled,
        )?;

        // 所有降级尝试共享唯一消息 ID，确保接收端跨 P2P / Nostr / Email 严格去重
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let unified_mid = format!(
            "msg:{}",
            &sha256_hex(format!("{}:{nanos}:{}:{}", conv.id, kp.pubkey_hex(), trimmed).as_bytes())
                [..24]
        );
        let delivery = Delivery {
            account_media: self.storage.guard().media_dir().to_owned(),
            storage: self.storage.clone(),
            events: self.events.clone(),
            last_smtp: self.last_smtp_sent.clone(),
            nostr_pool: self.nostr_pool.clone(),
            email_cfg,
            keys: kp,
            conversation: conv,
            message_id: unified_mid,
            body: trimmed,
            email_recipients,
            nostr_recipients,
            attachment: attachment_info,
            now,
            plan,
        };
        delivery.start(&self.rt, display_name, p2p_node_opt, email_enabled)
    }
}

impl Delivery {
    fn start(
        self,
        runtime: &Runtime,
        display_name: String,
        node: Option<Arc<P2pNode>>,
        email_enabled: bool,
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
        match transport {
            TransportKind::P2p => {
                let node = node.ok_or_else(|| "P2P 模块未就绪".to_string())?;
                message.fallback_reason = None;
                self.insert(&message)?;
                runtime.spawn(self.send_direct(node));
            }
            TransportKind::Nostr => {
                let mixed = self.conversation.kind == ConversationKind::Group
                    && !self.email_recipients.is_empty()
                    && email_enabled;
                if mixed {
                    message.fallback_reason =
                        Some("混合群聊：投递状态汇总 Nostr 和邮箱两条通道".to_owned());
                }
                self.insert(&message)?;
                let completion =
                    self.completion(TransportKind::Nostr, message.fallback_reason.as_deref());
                let (relay_completion, email_completion) = if mixed {
                    let (relay, email) = split_completion(completion);
                    (relay, Some(email))
                } else {
                    (completion, None)
                };
                self.queue_nostr(relay_completion);
                if let Some(completion) = email_completion {
                    runtime.spawn(self.send_email_fallback(
                        message.fallback_reason.clone(),
                        false,
                        Some(completion),
                    ));
                }
            }
            TransportKind::Email => {
                self.insert(&message)?;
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

    fn insert(&self, message: &Message) -> Result<(), String> {
        self.storage
            .guard()
            .insert_message(message)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    fn group_id(&self) -> Option<&str> {
        self.conversation.id.strip_prefix("grp:")
    }

    fn group_title(&self) -> Option<&str> {
        (self.conversation.kind == ConversationKind::Group)
            .then_some(self.conversation.title.as_str())
    }

    fn wraps(&self, content: &str, include_self: bool) -> Result<Vec<NostrEvent>, String> {
        build_nip17_gift_wraps_ext(
            &self.keys,
            &self.nostr_recipients,
            content,
            self.group_id(),
            self.group_title(),
            Some(&self.message_id),
            include_self,
        )
        .map(|(_, wraps)| wraps)
        .map_err(|err| err.to_string())
    }

    fn message_wraps(&self) -> Result<Vec<NostrEvent>, String> {
        let Some((descriptor, bytes, _)) = &self.attachment else {
            return self.wraps(&self.body, true);
        };
        if !self.plan.inline_nostr_media {
            return Err("大附件禁止经 Nostr 传输".to_string());
        }
        let inline = NostrInlineMedia {
            v: 1,
            message_id: self.message_id.clone(),
            body: self.body.clone(),
            descriptor: descriptor.clone(),
            data_b64: B64.encode(bytes),
        };
        let json = serde_json::to_string(&inline).map_err(|err| err.to_string())?;
        self.wraps(&format!("{NOSTR_SMALL_MEDIA_PREFIX}{json}"), true)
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
                result.err().as_deref(),
                reason.as_deref(),
            );
            if let Ok(Some(message)) = updated {
                EchoEngine::push_event(&events, CoreEvent::MessageUpdated { message });
            }
        })
    }

    fn queue_nostr(&self, completion: Completion) {
        let completion = Arc::new(Mutex::new(Some(completion)));
        let pending = completion.clone();
        let result = self.message_wraps().and_then(|wraps| {
            self.nostr_pool
                .guard()
                .as_ref()
                .ok_or_else(|| "Nostr 未就绪".to_owned())?
                .publish_message_events(
                    &wraps,
                    Box::new(move |result| {
                        let callback = pending.guard().take();
                        if let Some(callback) = callback {
                            callback(result);
                        }
                    }),
                )
                .map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            let callback = completion.guard().take();
            if let Some(callback) = callback {
                callback(Err(error));
            }
        }
    }

    fn finish(&self, transport: TransportKind, result: Result<(), String>, reason: Option<&str>) {
        self.completion(transport, reason)(result);
    }

    async fn send_direct(self, node: Arc<P2pNode>) {
        let mut failure = None;
        for peer in &self.nostr_recipients {
            let result = if let Some((descriptor, _, path)) = &self.attachment {
                let offer = P2pFileOffer {
                    transfer_id: format!("{}:{}", self.message_id, &peer[..8.min(peer.len())]),
                    message_id: self.message_id.clone(),
                    conversation_id: self.conversation.id.clone(),
                    group_id: self.group_id().map(str::to_owned),
                    group_title: self.group_title().map(str::to_owned),
                    body: self.body.clone(),
                    created_at: self.now,
                    descriptor: descriptor.clone(),
                };
                node.send_file(peer.clone(), offer, path.clone(), Duration::from_secs(4))
                    .await
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            } else {
                let chat = P2pChatText {
                    message_id: self.message_id.clone(),
                    conversation_id: self.conversation.id.clone(),
                    group_id: self.group_id().map(str::to_owned),
                    group_title: self.group_title().map(str::to_owned),
                    body: self.body.clone(),
                    created_at: self.now,
                };
                node.send_text(peer.clone(), chat)
                    .await
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            };
            if let Err(err) = result {
                failure = Some(err);
            }
        }
        let Some(error) = failure else {
            self.finish(TransportKind::P2p, Ok(()), None);
            return;
        };
        let has_file = self.attachment.is_some();
        let reason = if has_file {
            format!("P2P 直连失败（{error}），已自动降级")
        } else {
            format!("P2P 会话断开（{error}），文字已自动降级")
        };
        match self.plan.fallback {
            Some(TransportKind::Nostr) if !has_file || self.plan.inline_nostr_media => {
                {
                    let store = self.storage.guard();
                    if store.media_dir() != self.account_media.as_path() {
                        return;
                    }
                    let Ok(Some(message)) = store.update_message_status(
                        &self.message_id,
                        MessageStatus::Sending,
                        TransportKind::Nostr,
                        None,
                        Some(&reason),
                    ) else {
                        return;
                    };
                    EchoEngine::push_event(&self.events, CoreEvent::MessageUpdated { message });
                }
                self.queue_nostr(self.completion(TransportKind::Nostr, Some(&reason)));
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
            if self.plan.primary == TransportKind::P2p {
                match store.awaiting_p2p_fallback(unified_mid) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(error) => {
                        drop(store);
                        self.finish(
                            TransportKind::P2p,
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
            completion(result);
        } else {
            self.finish(TransportKind::Email, result, reason.as_deref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_delivery_waits_for_both_channels_and_retains_errors() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let output = results.clone();
        let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
        email(Ok(()));
        assert!(results.guard().is_empty());
        nostr(Err("中继未确认".to_owned()));
        assert_eq!(*results.guard(), vec![Err("中继未确认".to_owned())]);

        let output = results.clone();
        let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
        nostr(Ok(()));
        assert_eq!(results.guard().len(), 1);
        email(Ok(()));
        assert_eq!(results.guard()[1], Ok(()));
    }
}
