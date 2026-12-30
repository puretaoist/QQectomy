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
        let wakeup = self.email_poll_wakeup.clone();
        self.rt.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(45));
            loop {
                tokio::select! {
                    _ = iv.tick() => {}
                    _ = wakeup.notified() => {
                        // 收到 Nostr 邮件文件清单后短暂等待 1.2s 让 SMTP→IMAP 落地，再立刻增量拉取
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                    }
                }
                let (mut cfg, kp, account_media) = {
                    let st = storage.guard();
                    let cfg = match st.load_email_config() {
                        Ok(c) if c.enabled && !c.email.is_empty() => c,
                        _ => continue,
                    };
                    let media = st.media_dir().to_owned();
                    let kp = keys.guard().clone();
                    (cfg, kp, media)
                };
                let auth = secrets.guard().email_auth_code.clone();
                if auth.is_empty() {
                    continue;
                }
                if storage.guard().media_dir() != account_media.as_path() {
                    continue;
                }
                cfg.auth_code = auth;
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
                    if !Self::ingest_email(storage, events, cfg, inc.clone(), &account_media) {
                        return;
                    }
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
        account_media: &std::path::Path,
    ) -> bool {
        let st = storage.guard();
        if st.media_dir() != account_media {
            return false;
        }
        let my_email = sanitize_email_address(&cfg.email, default_domain_for_host(&cfg.imap_host))
            .to_lowercase();
        let outgoing = inc.from_email == my_email;
        // 仅当邮件通过端到端加密验解时才信任 X-Echo-Pubkey，防止明文邮件伪造公钥注入或劫持 peer_email
        let verified_pk: Option<String> = if inc.encrypted {
            inc.sender_pubkey_hex
                .as_deref()
                .filter(|pk| crate::social::valid_avatar_sha256(pk))
                .map(str::to_owned)
        } else {
            None
        };

        if !outgoing
            && st
                .is_blocked_sender(verified_pk.as_deref(), Some(&inc.from_email))
                .unwrap_or(false)
        {
            return true;
        }
        let known_contact = st.find_contact_by_email(&inc.from_email).ok().flatten();
        // 普通邮箱客户端回信不带 X-Echo-* 头，且发件地址可能是别名（foxmail / 英文别名），
        // 优先按 In-Reply-To / References 归位到本端发出邮件所在的会话。
        let threaded_conv = st
            .find_conversation_by_message_ids(&inc.reply_refs)
            .ok()
            .flatten()
            .and_then(|cid| st.get_conversation(&cid).ok().flatten());
        // 防止已拉黑联系人换别名邮箱通过 In-Reply-To 绕过黑名单
        if !outgoing {
            if let Some(ref tc) = threaded_conv {
                if st
                    .is_blocked_sender(tc.peer_pubkey.as_deref(), tc.peer_email.as_deref())
                    .unwrap_or(false)
                {
                    return true;
                }
            }
        }
        let subject_marked = inc.subject.contains("[QQectomy");
        // 过滤无关邮件：只收 App 标记邮件、已知联系人、回复本端邮件的线程、或主题带 [QQectomy] 的回信
        if !inc.is_echo_chat
            && known_contact.is_none()
            && threaded_conv.is_none()
            && !subject_marked
        {
            return true;
        }

        // 仅在邮件端到端加密且联系人已存在但缺失公钥时补充（绝不凭未加密来信头绑定公钥）
        if let (Some(ref pk_hex), Some(ref kc)) = (&verified_pk, &known_contact) {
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
        } else if let Some(ref pk_hex) = verified_pk {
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
                            || verified_pk
                                .as_deref()
                                .is_some_and(|pk| g.members.iter().any(|m| m == pk)))
                }
                None => true,
            };
            if !sender_allowed {
                return true;
            }
        }
        if conv_kind == ConversationKind::Direct && !outgoing {
            if existing
                .as_ref()
                .is_some_and(|ex| ex.request_state == "rejected")
            {
                return true;
            }
        }
        match existing {
            Some(ref ex) => {
                if ex.peer_email.is_none()
                    && peer_email.is_some()
                    && (verified_pk.is_some() || known_contact.is_some())
                {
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
        let manifest_known = st.attachment_manifest(&msg_id).ok().flatten().is_some();
        if manifest_known && inc.attachment.is_some() {
            if Self::try_complete_manifest_attachment(&st, events, &msg_id, &conv_id, &inc) {
                return true;
            }
            // 命中已知清单但邮件内容与哈希/大小/身份不符：拒绝把错误文件写成正文或占位附件。
            if let Ok(Some(existing)) = st.message_by_id(&msg_id) {
                if existing.conversation_id == conv_id {
                    return true;
                }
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
            sender_id: inc.from_email.clone(),
            sender_name: inc.from_name.clone(),
            body: inc.body.clone(),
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
        let inserted = st.insert_message(&msg).unwrap_or(false);
        if inserted {
            if !outgoing {
                super::stickers::auto_save_from_message(&st, &msg);
            }
            Self::push_event(events, CoreEvent::NewMessage { message: msg });
            if let Ok(Some(conv)) = st.get_conversation(&conv_id) {
                Self::push_event(
                    events,
                    CoreEvent::ConversationUpdated { conversation: conv },
                );
            }
        } else if !manifest_known {
            // 邮件先到、清单尚未到达：只在原记录缺少附件且同会话/同方向/同发件人时补全，
            // 不覆盖已有正文、已读状态或投递状态。
            Self::try_complete_existing_email_attachment(&st, events, &msg, &inc);
        }
        true
    }

    fn try_complete_existing_email_attachment(
        st: &Storage,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        candidate: &Message,
        inc: &IncomingEmail,
    ) {
        let Some(path) = candidate.attachment_path.as_deref() else {
            return;
        };
        let Ok(Some(existing)) = st.message_by_id(&candidate.id) else {
            return;
        };
        if existing.outgoing != candidate.outgoing
            || existing.conversation_id != candidate.conversation_id
            || existing.attachment_path.is_some()
            || existing.attachment_name.is_none()
        {
            return;
        }
        let sender_is_pk = existing.sender_id.len() == 64;
        let verified_sender = st
            .find_contact_by_email(&inc.from_email)
            .ok()
            .flatten()
            .and_then(|c| {
                c.pubkey_hex
                    .map(|pk| (pk, c.email_verified || c.trust_state == "mutual"))
            })
            .is_some_and(|(pk, trusted)| trusted && pk == existing.sender_id);
        let sender_matches = if candidate.encrypted {
            if sender_is_pk {
                inc.sender_pubkey_hex.as_deref() == Some(existing.sender_id.as_str())
                    || verified_sender
            } else {
                existing.sender_id.eq_ignore_ascii_case(&candidate.sender_id)
            }
        } else if sender_is_pk {
            verified_sender
        } else {
            existing.sender_id.eq_ignore_ascii_case(&candidate.sender_id)
        };
        if !sender_matches {
            return;
        }
        if let Ok(Some(updated)) = st.complete_message_attachment(
            &candidate.id,
            &candidate.conversation_id,
            path,
            candidate.attachment_size,
        ) {
            super::stickers::auto_save_from_message(st, &updated);
            Self::push_event(events, CoreEvent::MessageUpdated { message: updated });
            if let Ok(Some(conv)) = st.get_conversation(&candidate.conversation_id) {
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
    ) -> bool {
        let (Some(file_name), Some(bytes)) = inc
            .attachment
            .as_ref()
            .map(|(name, raw)| (name.as_str(), raw.as_slice()))
            .unzip()
        else {
            // 无附件的后续邮件（例如纯文本重发）：不补全附件，返回 false 让调用方继续处理正文/新增逻辑。
            return false;
        };
        let Some((expected_conv, sender_pk, expected_sha, expected_size)) =
            st.attachment_manifest(msg_id).ok().flatten()
        else {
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
            super::stickers::auto_save_from_message(st, &updated);
            Self::push_event(events, CoreEvent::MessageUpdated { message: updated });
            if let Ok(Some(conv)) = st.get_conversation(conv_id) {
                Self::push_event(
                    events,
                    CoreEvent::ConversationUpdated { conversation: conv },
                );
            }
            return true;
        }
        // 消息行尚未写入时，返回 false 让调用方继续走正常 insert_message 路径。
        false
    }
}
