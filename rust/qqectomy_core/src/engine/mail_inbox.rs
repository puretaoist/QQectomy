use super::{EchoEngine, EngineLock};
use crate::crypto::{encode_npub, parse_pubkey, sha256_hex, EchoKeyPair};
use crate::email::{
    default_domain_for_host, fetch_new_emails, sanitize_email_address, IncomingEmail,
};
use crate::models::{
    Conversation, ConversationKind, CoreEvent, EmailConfig, Message, MessageStatus,
    RoutePreference, TransportKind,
};
use crate::storage::Storage;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

impl EchoEngine {
    /// 邮箱低频后台同步循环（默认每 45 秒增量查一次 UID，仅在启用邮箱时运行，低功耗低流量）。
    pub(super) fn spawn_email_poller(&self) {
        let storage = self.storage.clone();
        let keys = self.keys.clone();
        let secrets = self.secrets.clone();
        let events = self.events.clone();
        let sync_lock = self.email_sync_lock.clone();
        self.rt.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(45));
            loop {
                iv.tick().await;
                let mut cfg = match storage.guard().load_email_config() {
                    Ok(c) if c.enabled && !c.email.is_empty() => c,
                    _ => continue,
                };
                let auth = secrets.guard().email_auth_code.clone();
                if auth.is_empty() {
                    continue;
                }
                cfg.auth_code = auth;
                let kp = keys.guard().clone();
                Self::run_email_sync_once(&storage, &events, &cfg, &kp, &sync_lock).await;
            }
        });
    }

    pub(super) async fn run_email_sync_once(
        storage: &Arc<Mutex<Storage>>,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        cfg: &EmailConfig,
        kp: &EchoKeyPair,
        lock: &Arc<tokio::sync::Mutex<()>>,
    ) {
        let Ok(_guard) = lock.try_lock() else {
            return;
        };
        let account_media = storage.guard().media_dir().to_owned();
        match fetch_new_emails(cfg, kp).await {
            Ok((new_uid, emails)) => {
                for inc in &emails {
                    if storage.guard().media_dir() != account_media.as_path() {
                        return;
                    }
                    Self::ingest_email(storage, events, cfg, inc.clone());
                }
                if new_uid > cfg.last_uid {
                    let mut updated = cfg.clone();
                    updated.last_uid = new_uid;
                    // 绝不把授权码回写明文到 SQLite
                    updated.auth_code = String::new();
                    let store = storage.guard();
                    if store.media_dir() == account_media.as_path() {
                        let _ = store.save_email_config(&updated);
                    }
                }
                Self::push_event(
                    events,
                    CoreEvent::EmailStatusChanged {
                        connected: true,
                        note: format!("{} 已同步 (UID={new_uid})", cfg.email),
                    },
                );
            }
            Err(e) => {
                Self::push_event(
                    events,
                    CoreEvent::EmailStatusChanged {
                        connected: false,
                        note: e.to_string(),
                    },
                );
            }
        }
    }

    fn ingest_email(
        storage: &Arc<Mutex<Storage>>,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        cfg: &EmailConfig,
        inc: IncomingEmail,
    ) {
        let my_email = sanitize_email_address(&cfg.email, default_domain_for_host(&cfg.imap_host))
            .to_lowercase();
        let outgoing = inc.from_email == my_email;

        let st = storage.guard();
        if !outgoing
            && st
                .is_blocked_sender(inc.sender_pubkey_hex.as_deref(), Some(&inc.from_email))
                .unwrap_or(false)
        {
            return;
        }
        let known_contact = st.find_contact_by_email(&inc.from_email).ok().flatten();
        // 普通邮箱客户端回信不带 X-Echo-* 头，且发件地址可能是别名（foxmail / 英文别名），
        // 优先按 In-Reply-To / References 归位到本端发出邮件所在的会话。
        let threaded_conv = st
            .find_conversation_by_message_ids(&inc.reply_refs)
            .ok()
            .flatten()
            .and_then(|cid| st.get_conversation(&cid).ok().flatten());
        let subject_marked = inc.subject.contains("[QQectomy");
        // 过滤无关邮件：只收 App 标记邮件、已知联系人、回复本端邮件的线程、或主题带 [QQectomy] 的回信
        if !inc.is_echo_chat
            && known_contact.is_none()
            && threaded_conv.is_none()
            && !subject_marked
        {
            return;
        }

        // 仅在联系人已存在且缺失公钥时补充（不凭来信头自动设为 email_verified，不覆盖用户本地备注）
        if let (Some(ref pk_hex), Some(ref kc)) = (&inc.sender_pubkey_hex, &known_contact) {
            if kc.pubkey_hex.is_none() {
                if let Ok(pk_bytes) = parse_pubkey(pk_hex) {
                    let mut updated = kc.clone();
                    updated.pubkey_hex = Some(pk_hex.clone());
                    updated.npub = Some(encode_npub(&pk_bytes));
                    updated.updated_at = inc.timestamp;
                    let _ = st.upsert_contact(&updated);
                }
            }
        }

        let (conv_id, conv_kind, title, peer_pk, peer_email) = if let Some(ref tc) = threaded_conv {
            // 线程命中：直接落回原会话，不改对方已绑定的邮箱（兼容别名回信）
            (
                tc.id.clone(),
                tc.kind,
                tc.title.clone(),
                tc.peer_pubkey.clone(),
                tc.peer_email.clone(),
            )
        } else if let Some(ref gid) = inc.group_id {
            (
                format!("grp:{gid}"),
                ConversationKind::Group,
                inc.group_title
                    .clone()
                    .unwrap_or_else(|| "邮件小群".to_string()),
                None,
                None,
            )
        } else if let Some(ref pk_hex) = inc.sender_pubkey_hex {
            // 与 Nostr 单聊合并到同一个会话 `dm:<pubkey>`，实现真正的双通道融合！
            (
                format!("dm:{pk_hex}"),
                ConversationKind::Direct,
                known_contact
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| inc.from_name.clone()),
                Some(pk_hex.clone()),
                Some(inc.from_email.clone()),
            )
        } else if let Some(ref kc) = known_contact {
            if let Some(ref pk_hex) = kc.pubkey_hex {
                (
                    format!("dm:{pk_hex}"),
                    ConversationKind::Direct,
                    kc.name.clone(),
                    Some(pk_hex.clone()),
                    Some(inc.from_email.clone()),
                )
            } else {
                (
                    format!("mail:{}", inc.from_email),
                    ConversationKind::Direct,
                    kc.name.clone(),
                    None,
                    Some(inc.from_email.clone()),
                )
            }
        } else {
            (
                format!("mail:{}", inc.from_email),
                ConversationKind::Direct,
                inc.from_name.clone(),
                None,
                Some(inc.from_email.clone()),
            )
        };

        // 已存在的会话保持用户设定（通道偏好/成员/绑定邮箱）不被来信覆盖，只新建缺失会话
        let existing = st.get_conversation(&conv_id).ok().flatten();
        if conv_kind == ConversationKind::Group && !outgoing {
            let sender_allowed = match existing.as_ref() {
                Some(g) => {
                    g.request_state == "accepted"
                        && !g.left_or_removed
                        && (g
                            .members
                            .iter()
                            .any(|m| m.eq_ignore_ascii_case(&inc.from_email))
                            || inc
                                .sender_pubkey_hex
                                .as_deref()
                                .is_some_and(|pk| g.members.iter().any(|m| m == pk)))
                }
                None => true,
            };
            if !sender_allowed {
                return;
            }
        }
        if conv_kind == ConversationKind::Direct && !outgoing {
            if existing
                .as_ref()
                .is_some_and(|ex| ex.request_state == "rejected")
            {
                return;
            }
        }
        match existing {
            Some(ref ex) => {
                if ex.peer_email.is_none() && peer_email.is_some() {
                    let mut patched = ex.clone();
                    patched.peer_email = peer_email.clone();
                    let _ = st.upsert_conversation(&patched);
                }
            }
            None => {
                let members = if conv_kind == ConversationKind::Group {
                    let mut m: Vec<String> = inc
                        .to_emails
                        .iter()
                        .chain(std::iter::once(&inc.from_email))
                        .filter(|e| **e != my_email)
                        .cloned()
                        .collect();
                    m.push(my_email.clone());
                    m.sort();
                    m.dedup();
                    m
                } else {
                    Vec::new()
                };
                let req_state = if outgoing {
                    "accepted".to_string()
                } else if conv_kind == ConversationKind::Group {
                    "pending_in".to_string()
                } else if known_contact.is_some() || threaded_conv.is_some() {
                    "accepted".to_string()
                } else {
                    "pending_in".to_string()
                };
                let _ = st.upsert_conversation(&Conversation {
                    id: conv_id.clone(),
                    kind: conv_kind,
                    title,
                    peer_pubkey: peer_pk,
                    peer_email,
                    members,
                    last_message: String::new(),
                    last_time: 0,
                    unread_count: 0,
                    preferred_route: RoutePreference::Auto,
                    request_state: req_state,
                    group_owner: None,
                    group_version: 1,
                    left_or_removed: false,
                    muted: false,
                    avatar_sha256: None,
                    avatar_path: None,
                });
            }
        }

        let msg_id = inc
            .echo_msg_id
            .clone()
            .unwrap_or_else(|| format!("mail:{}", sha256_hex(inc.message_id.as_bytes())));
        if let Some((ref name, ref bytes)) = inc.attachment {
            if st.attachment_manifest(&msg_id).ok().flatten().is_some() {
                Self::try_complete_manifest_attachment(
                    &st,
                    events,
                    &msg_id,
                    &conv_id,
                    &inc,
                    Some(name.as_str()),
                    Some(bytes.as_slice()),
                );
                return;
            }
        }
        let (att_name, att_path, att_size) = if let Some((name, bytes)) = &inc.attachment {
            let sz = bytes.len() as i64;
            let saved = st
                .store_media_blob(name, bytes, inc.timestamp)
                .ok()
                .map(|p| p.to_string_lossy().to_string());
            (Some(name.clone()), saved, sz)
        } else {
            (None, None, 0)
        };

        let msg = Message {
            id: msg_id,
            conversation_id: conv_id.clone(),
            sender_id: inc.from_email,
            sender_name: inc.from_name,
            body: inc.body,
            transport: TransportKind::Email,
            encrypted: inc.encrypted,
            outgoing,
            status: MessageStatus::Sent,
            created_at: inc.timestamp,
            attachment_name: att_name,
            attachment_path: att_path,
            attachment_size: att_size,
            error: None,
            fallback_reason: None,
        };
        if matches!(st.insert_message(&msg), Ok(true)) {
            Self::push_event(events, CoreEvent::NewMessage { message: msg });
            if let Ok(Some(conv)) = st.get_conversation(&conv_id) {
                Self::push_event(
                    events,
                    CoreEvent::ConversationUpdated { conversation: conv },
                );
            }
        }
    }

    pub(super) fn try_complete_manifest_attachment(
        st: &Storage,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        msg_id: &str,
        conv_id: &str,
        inc: &IncomingEmail,
        file_name: Option<&str>,
        raw: Option<&[u8]>,
    ) -> bool {
        let Some((expected_conv, sender_pk, expected_sha, expected_size)) =
            st.attachment_manifest(msg_id).ok().flatten()
        else {
            return false;
        };
        let (Some(file_name), Some(bytes)) = (file_name, raw) else {
            return false;
        };
        if expected_conv != conv_id || conv_id.starts_with("mail:") {
            return false;
        }
        if inc
            .sender_pubkey_hex
            .as_deref()
            .is_some_and(|pk| pk != sender_pk)
        {
            return false;
        }
        let sender_bound = (inc.encrypted
            && inc.sender_pubkey_hex.as_deref() == Some(sender_pk.as_str()))
            || st
                .find_contact_by_email(&inc.from_email)
                .ok()
                .flatten()
                .is_some_and(|contact| {
                    contact.pubkey_hex.as_deref() == Some(sender_pk.as_str())
                        && (contact.email_verified || contact.trust_state == "mutual")
                });
        if !sender_bound {
            return false;
        }
        if bytes.len() as u64 != expected_size || sha256_hex(bytes) != expected_sha {
            return false;
        }
        let Ok(saved) = st.store_media_blob(file_name, bytes, inc.timestamp) else {
            return false;
        };
        let path = saved.to_string_lossy().to_string();
        if let Ok(Some(updated)) =
            st.complete_message_attachment(msg_id, conv_id, &path, bytes.len() as i64)
        {
            Self::push_event(events, CoreEvent::MessageUpdated { message: updated });
            return true;
        }
        true
    }
}
