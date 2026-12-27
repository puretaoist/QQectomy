//! 核心编排引擎：统一管理身份、SQLite 存储、Nostr 主力通道、邮箱兜底通道与智能路由。
//!
//! 路由策略（`RoutePreference::Auto`）：
//! 1. 带附件（> 48KB 或任意文件附件）→ 走邮箱兜底（QQ 邮箱支持 50MB 附件）；
//! 2. 联系人仅有邮箱无 Nostr 公钥 → 走邮箱兜底（兼容未装 App 的普通邮箱联系人）；
//! 3. Nostr 至少 1 个 Relay 在线且目标有 Nostr 公钥 → 走 Nostr 主力（NIP-17 毫秒送达）；
//! 4. 全部 Nostr Relay 离线且已配置邮箱 + 目标有邮箱 → 自动切换邮箱兜底。

use crate::crypto::{encode_npub, parse_pubkey, sha256_hex, EchoKeyPair};
use crate::email::{
    default_domain_for_host, fetch_new_emails, parse_mailbox, sanitize_auth_code,
    sanitize_email_address, send_email, IncomingEmail, OutgoingEmail,
};
use crate::models::{
    Contact, Conversation, ConversationKind, CoreEvent, EmailConfig, Identity, Message,
    MessageStatus, RelayStatus, RoutePreference, StorageStats, TransportKind,
};
use crate::nostr::{
    build_nip17_gift_wraps, now_unix_secs, unwrap_nip17_gift_wrap, NostrEvent, NostrPool,
    DEFAULT_RELAYS,
};
use crate::storage::Storage;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

/// 智能路由纯函数，方便单元测试直接验证全部降级分支。
pub fn decide_transport(
    pref: RoutePreference,
    has_peer_pubkey: bool,
    has_peer_email: bool,
    nostr_online: bool,
    email_enabled: bool,
    has_attachment: bool,
) -> Result<TransportKind, String> {
    match pref {
        RoutePreference::ForceNostr => {
            if !has_peer_pubkey {
                return Err("该会话未绑定对方 Nostr 公钥（npub）".to_string());
            }
            if has_attachment {
                return Err("Nostr 通道不支持直接发送文件附件，请切换自动或邮箱兜底".to_string());
            }
            Ok(TransportKind::Nostr)
        }
        RoutePreference::ForceEmail => {
            if !email_enabled {
                return Err("尚未配置邮箱兜底通道（可在设置中一键配置 QQ 邮箱授权码）".to_string());
            }
            if !has_peer_email {
                return Err("该会话未绑定对方邮箱地址".to_string());
            }
            Ok(TransportKind::Email)
        }
        RoutePreference::Auto => {
            // 规则 1：文件附件走邮箱兜底（QQ 邮箱天然支持 50MB 附件）
            if has_attachment {
                if email_enabled && has_peer_email {
                    return Ok(TransportKind::Email);
                }
                return Err("发送文件附件需要配置邮箱兜底通道并填写对方邮箱".to_string());
            }
            // 规则 2：Nostr 在线且对方有公钥 → 优先 Nostr 主力
            if has_peer_pubkey && nostr_online {
                return Ok(TransportKind::Nostr);
            }
            // 规则 3：纯邮箱联系人或 Nostr 全断线 → 邮箱兜底
            if has_peer_email && email_enabled {
                return Ok(TransportKind::Email);
            }
            // 规则 4：仍有公钥但暂未连上 Relay → 尝试走 Nostr（让上层提示连不上 Relay）
            if has_peer_pubkey {
                return Ok(TransportKind::Nostr);
            }
            Err("未找到可用发送通道：请绑定对方 npub 或配置邮箱兜底".to_string())
        }
    }
}

pub struct EchoEngine {
    rt: Runtime,
    storage: Arc<Mutex<Storage>>,
    keys: Arc<Mutex<EchoKeyPair>>,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    nostr_pool: Mutex<Option<NostrPool>>,
    incoming_nostr_tx: mpsc::UnboundedSender<NostrEvent>,
    last_smtp_sent: Arc<Mutex<Option<Instant>>>,
}

impl EchoEngine {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        // 显式安装 rustls ring 加密提供者，避免 Android 多 crate 场景下默认提供者未初始化。
        let _ = rustls::crypto::ring::default_provider().install_default();
        let storage = Storage::open(data_dir).map_err(|e| e.to_string())?;

        // 加载或生成根身份密钥
        let keys = match storage.get_meta("secret_hex").map_err(|e| e.to_string())? {
            Some(hex_sk) => EchoKeyPair::from_secret_str(&hex_sk).map_err(|e| e.to_string())?,
            None => {
                let fresh = EchoKeyPair::generate();
                storage
                    .set_meta("secret_hex", &fresh.secret_hex())
                    .map_err(|e| e.to_string())?;
                storage
                    .set_meta("display_name", "我")
                    .map_err(|e| e.to_string())?;
                fresh
            }
        };

        // 首次启动写入默认公共 Relay
        if storage
            .list_relays()
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            for r in DEFAULT_RELAYS {
                let _ = storage.upsert_relay(r, true);
            }
        }

        // 限制后台工作线程为 2，严格控制移动端内存占用
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("echo-core")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;

        let storage = Arc::new(Mutex::new(storage));
        let keys = Arc::new(Mutex::new(keys));
        let events = Arc::new(Mutex::new(VecDeque::with_capacity(256)));
        let (incoming_nostr_tx, incoming_nostr_rx) = mpsc::unbounded_channel();

        let engine = Self {
            rt,
            storage,
            keys,
            events,
            nostr_pool: Mutex::new(None),
            incoming_nostr_tx,
            last_smtp_sent: Arc::new(Mutex::new(None)),
        };

        engine.spawn_nostr_consumer(incoming_nostr_rx);
        engine.restart_nostr_pool();
        engine.spawn_email_poller();
        Ok(engine)
    }

    fn push_event(events: &Arc<Mutex<VecDeque<CoreEvent>>>, ev: CoreEvent) {
        let mut q = events.lock().unwrap();
        if q.len() >= 512 {
            q.pop_front();
        }
        q.push_back(ev);
    }

    pub fn poll_events(&self) -> Vec<CoreEvent> {
        let mut q = self.events.lock().unwrap();
        q.drain(..).collect()
    }

    fn spawn_nostr_consumer(&self, mut rx: mpsc::UnboundedReceiver<NostrEvent>) {
        let storage = self.storage.clone();
        let keys = self.keys.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            while let Some(wrap) = rx.recv().await {
                let kp = keys.lock().unwrap().clone();
                let Ok(dec) = unwrap_nip17_gift_wrap(&kp, &wrap) else {
                    continue;
                };
                let my_pk = kp.pubkey_hex();
                let outgoing = dec.sender_pubkey == my_pk;

                let (conv_id, conv_kind, peer_pk, title) = if let Some(ref gid) = dec.group_id {
                    (
                        format!("grp:{gid}"),
                        ConversationKind::Group,
                        None,
                        dec.group_title
                            .clone()
                            .unwrap_or_else(|| "加密小群".to_string()),
                    )
                } else {
                    let other_pk = if outgoing {
                        dec.recipient_pubkeys
                            .iter()
                            .find(|p| *p != &my_pk)
                            .cloned()
                            .unwrap_or_else(|| my_pk.clone())
                    } else {
                        dec.sender_pubkey.clone()
                    };
                    let short = format!("{}…", &other_pk[..8.min(other_pk.len())]);
                    (
                        format!("dm:{other_pk}"),
                        ConversationKind::Direct,
                        Some(other_pk),
                        short,
                    )
                };

                let mut members = dec.recipient_pubkeys.clone();
                if !members.contains(&dec.sender_pubkey) {
                    members.push(dec.sender_pubkey.clone());
                }

                let inserted = {
                    let st = storage.lock().unwrap();
                    let sender_name = if outgoing {
                        st.get_meta("display_name")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "我".to_string())
                    } else {
                        st.find_contact_by_pubkey(&dec.sender_pubkey)
                            .ok()
                            .flatten()
                            .map(|c| c.name)
                            .unwrap_or_else(|| {
                                format!("{}…", &dec.sender_pubkey[..8.min(dec.sender_pubkey.len())])
                            })
                    };

                    if st.get_conversation(&conv_id).ok().flatten().is_none() {
                        let resolved_title = if let Some(ref ppk) = peer_pk {
                            st.find_contact_by_pubkey(ppk)
                                .ok()
                                .flatten()
                                .map(|c| c.name)
                                .unwrap_or(title)
                        } else {
                            title
                        };
                        let _ = st.upsert_conversation(&Conversation {
                            id: conv_id.clone(),
                            kind: conv_kind,
                            title: resolved_title,
                            peer_pubkey: peer_pk,
                            peer_email: None,
                            members,
                            last_message: String::new(),
                            last_time: 0,
                            unread_count: 0,
                            preferred_route: RoutePreference::Auto,
                        });
                    }

                    let msg = Message {
                        id: dec.rumor_id,
                        conversation_id: conv_id.clone(),
                        sender_id: dec.sender_pubkey,
                        sender_name,
                        body: dec.content,
                        transport: TransportKind::Nostr,
                        encrypted: true,
                        outgoing,
                        status: MessageStatus::Sent,
                        created_at: dec.created_at,
                        attachment_name: None,
                        attachment_path: None,
                        attachment_size: 0,
                        error: None,
                    };
                    match st.insert_message(&msg) {
                        Ok(true) => Some((msg, st.get_conversation(&conv_id).ok().flatten())),
                        _ => None,
                    }
                };

                if let Some((msg, conv_opt)) = inserted {
                    Self::push_event(&events, CoreEvent::NewMessage { message: msg });
                    if let Some(conv) = conv_opt {
                        Self::push_event(
                            &events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
        });
    }

    fn restart_nostr_pool(&self) {
        let mut guard = self.nostr_pool.lock().unwrap();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (relays, proxy_url) = {
            let st = self.storage.lock().unwrap();
            (
                st.list_relays().unwrap_or_default(),
                st.get_meta("nostr_proxy").ok().flatten(),
            )
        };
        let my_keys = self.keys.lock().unwrap().clone();
        let events = self.events.clone();
        let on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync> = Arc::new(move |list| {
            Self::push_event(&events, CoreEvent::RelayStatusChanged { relays: list });
        });
        let pool = NostrPool::spawn(
            self.rt.handle(),
            my_keys,
            relays,
            proxy_url,
            self.incoming_nostr_tx.clone(),
            on_status,
        );
        *guard = Some(pool);
    }

    /// 邮箱低频后台同步循环（默认每 45 秒增量查一次 UID，仅在启用邮箱时运行，低功耗低流量）。
    fn spawn_email_poller(&self) {
        let storage = self.storage.clone();
        let keys = self.keys.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(45));
            loop {
                iv.tick().await;
                let cfg = match storage.lock().unwrap().load_email_config() {
                    Ok(c) if c.enabled && !c.email.is_empty() && !c.auth_code.is_empty() => c,
                    _ => continue,
                };
                let kp = keys.lock().unwrap().clone();
                Self::run_email_sync_once(&storage, &events, &cfg, &kp).await;
            }
        });
    }

    async fn run_email_sync_once(
        storage: &Arc<Mutex<Storage>>,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        cfg: &EmailConfig,
        kp: &EchoKeyPair,
    ) {
        match fetch_new_emails(cfg, kp).await {
            Ok((new_uid, emails)) => {
                if new_uid > cfg.last_uid {
                    let mut updated = cfg.clone();
                    updated.last_uid = new_uid;
                    let _ = storage.lock().unwrap().save_email_config(&updated);
                }
                for inc in emails {
                    Self::ingest_email(storage, events, cfg, inc);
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

        let st = storage.lock().unwrap();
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
        if !inc.is_echo_chat && known_contact.is_none() && threaded_conv.is_none() && !subject_marked
        {
            return;
        }

        // 如果邮件带了发送者公钥，自动补齐联系人绑定以便下次升级为加密或 Nostr
        if let Some(ref pk_hex) = inc.sender_pubkey_hex {
            if let Ok(pk_bytes) = parse_pubkey(pk_hex) {
                let npub = encode_npub(&pk_bytes);
                let cid = known_contact
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(|| format!("c:{}", sha256_hex(inc.from_email.as_bytes())[..12].to_string()));
                let _ = st.upsert_contact(&Contact {
                    id: cid,
                    name: known_contact
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| inc.from_name.clone()),
                    pubkey_hex: Some(pk_hex.clone()),
                    npub: Some(npub),
                    email: Some(inc.from_email.clone()),
                    updated_at: inc.timestamp,
                });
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
                    m.sort();
                    m.dedup();
                    m
                } else {
                    Vec::new()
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
                });
            }
        }

        let (att_name, att_path, att_size) = if let Some((name, bytes)) = inc.attachment {
            let sz = bytes.len() as i64;
            let saved = st
                .store_media_blob(&name, &bytes, inc.timestamp)
                .ok()
                .map(|p| p.to_string_lossy().to_string());
            (Some(name), saved, sz)
        } else {
            (None, None, 0)
        };

        let msg = Message {
            id: format!("mail:{}", sha256_hex(inc.message_id.as_bytes())),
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

    /// 统一 JSON 命令分发入口（被 C ABI `echo_command` 调用）。
    pub fn handle_command(&self, raw_json: &str) -> Value {
        let req: CommandRequest = match serde_json::from_str(raw_json) {
            Ok(v) => v,
            Err(e) => return json!({ "ok": false, "error": format!("命令 JSON 无效: {e}") }),
        };
        match self.dispatch(req) {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err(err) => json!({ "ok": false, "error": err }),
        }
    }

    fn dispatch(&self, req: CommandRequest) -> Result<Value, String> {
        match req {
            CommandRequest::GetIdentity => {
                let kp = self.keys.lock().unwrap().clone();
                let name = self
                    .storage
                    .lock()
                    .unwrap()
                    .get_meta("display_name")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "我".to_string());
                Ok(serde_json::to_value(Identity {
                    pubkey_hex: kp.pubkey_hex(),
                    npub: kp.npub(),
                    nsec: kp.nsec(),
                    display_name: name,
                })
                .unwrap())
            }
            CommandRequest::ImportNsec { nsec } => {
                let new_kp = EchoKeyPair::from_secret_str(&nsec).map_err(|e| e.to_string())?;
                self.storage
                    .lock()
                    .unwrap()
                    .set_meta("secret_hex", &new_kp.secret_hex())
                    .map_err(|e| e.to_string())?;
                *self.keys.lock().unwrap() = new_kp.clone();
                self.restart_nostr_pool();
                Ok(json!({ "npub": new_kp.npub(), "pubkey_hex": new_kp.pubkey_hex() }))
            }
            CommandRequest::SetDisplayName { name } => {
                let n = name.trim();
                if n.is_empty() {
                    return Err("昵称不能为空".to_string());
                }
                self.storage
                    .lock()
                    .unwrap()
                    .set_meta("display_name", n)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "display_name": n }))
            }
            CommandRequest::ListConversations => {
                let list = self
                    .storage
                    .lock()
                    .unwrap()
                    .list_conversations()
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(list).unwrap())
            }
            CommandRequest::UpsertDirectChat {
                name,
                npub_or_hex,
                email,
            } => {
                let parsed_pk = match npub_or_hex.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    Some(raw) => {
                        let bytes = parse_pubkey(raw).map_err(|e| e.to_string())?;
                        Some((hex::encode(bytes), encode_npub(&bytes)))
                    }
                    None => None,
                };
                let clean_email = email
                    .as_deref()
                    .map(|s| sanitize_email_address(s, None).to_lowercase())
                    .filter(|s| !s.is_empty());
                if let Some(ref em) = clean_email {
                    parse_mailbox(em, None, "联系人邮箱").map_err(|e| e.to_string())?;
                }

                if parsed_pk.is_none() && clean_email.is_none() {
                    return Err("请至少填写对方的 Nostr npub 或邮箱地址".to_string());
                }

                let conv_id = if let Some((ref pk_hex, _)) = parsed_pk {
                    format!("dm:{pk_hex}")
                } else {
                    format!("mail:{}", clean_email.as_ref().unwrap())
                };
                let title = if name.trim().is_empty() {
                    clean_email
                        .clone()
                        .or_else(|| parsed_pk.as_ref().map(|(_, npub)| format!("{}…", &npub[..12])))
                        .unwrap_or_else(|| "联系人".to_string())
                } else {
                    name.trim().to_string()
                };

                let now = now_unix_secs();
                let st = self.storage.lock().unwrap();
                st.upsert_contact(&Contact {
                    id: conv_id.clone(),
                    name: title.clone(),
                    pubkey_hex: parsed_pk.as_ref().map(|(h, _)| h.clone()),
                    npub: parsed_pk.as_ref().map(|(_, n)| n.clone()),
                    email: clean_email.clone(),
                    updated_at: now,
                })
                .map_err(|e| e.to_string())?;

                let conv = Conversation {
                    id: conv_id.clone(),
                    kind: ConversationKind::Direct,
                    title,
                    peer_pubkey: parsed_pk.map(|(h, _)| h),
                    peer_email: clean_email,
                    members: vec![],
                    last_message: String::new(),
                    last_time: now,
                    unread_count: 0,
                    preferred_route: RoutePreference::Auto,
                };
                st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                let saved = st
                    .get_conversation(&conv_id)
                    .map_err(|e| e.to_string())?
                    .unwrap_or(conv);
                Ok(serde_json::to_value(saved).unwrap())
            }
            CommandRequest::CreateGroupChat { title, members } => {
                let clean_title = title.trim();
                if clean_title.is_empty() {
                    return Err("群名称不能为空".to_string());
                }
                if members.is_empty() || members.len() > 30 {
                    return Err("去中心化加密小群人数需在 1–30 人之间".to_string());
                }
                let mut normalized = Vec::new();
                for m in members {
                    let t = m.trim();
                    if t.is_empty() {
                        continue;
                    }
                    if t.contains('@') || t.contains('＠') {
                        let cleaned = sanitize_email_address(t, None).to_lowercase();
                        parse_mailbox(&cleaned, None, &format!("群成员 {t}"))
                            .map_err(|e| e.to_string())?;
                        normalized.push(cleaned);
                    } else {
                        let pk = parse_pubkey(t).map_err(|e| format!("成员 {t} 无效: {e}"))?;
                        normalized.push(hex::encode(pk));
                    }
                }
                if normalized.is_empty() {
                    return Err("没有有效的群成员".to_string());
                }
                let now = now_unix_secs();
                let gid = sha256_hex(format!("{clean_title}:{now}:{}", normalized.join(",")).as_bytes())
                    [..16]
                    .to_string();
                let conv = Conversation {
                    id: format!("grp:{gid}"),
                    kind: ConversationKind::Group,
                    title: clean_title.to_string(),
                    peer_pubkey: None,
                    peer_email: None,
                    members: normalized,
                    last_message: String::new(),
                    last_time: now,
                    unread_count: 0,
                    preferred_route: RoutePreference::Auto,
                };
                self.storage
                    .lock()
                    .unwrap()
                    .upsert_conversation(&conv)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::SetRoutePreference {
                conversation_id,
                route,
            } => {
                self.storage
                    .lock()
                    .unwrap()
                    .set_conversation_route(&conversation_id, route)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "conversation_id": conversation_id, "route": route }))
            }
            CommandRequest::ListMessages {
                conversation_id,
                before_ts,
                limit,
            } => {
                let list = self
                    .storage
                    .lock()
                    .unwrap()
                    .list_messages(&conversation_id, before_ts, limit.unwrap_or(50))
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(list).unwrap())
            }
            CommandRequest::SearchMessages { query, limit } => {
                let list = self
                    .storage
                    .lock()
                    .unwrap()
                    .search_messages(&query, limit.unwrap_or(40))
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(list).unwrap())
            }
            CommandRequest::MarkRead { conversation_id } => {
                self.storage
                    .lock()
                    .unwrap()
                    .mark_conversation_read(&conversation_id)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "ok": true }))
            }
            CommandRequest::SendMessage {
                conversation_id,
                body,
                attachment_path,
                attachment_name,
                route_override,
            } => self.send_message(
                conversation_id,
                body,
                attachment_path,
                attachment_name,
                route_override,
            ),
            CommandRequest::ListRelays => {
                let list = self
                    .nostr_pool
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|p| p.statuses())
                    .unwrap_or_else(|| {
                        self.storage
                            .lock()
                            .unwrap()
                            .list_relays()
                            .unwrap_or_default()
                    });
                Ok(serde_json::to_value(list).unwrap())
            }
            CommandRequest::AddRelay { url } => {
                let u = url.trim();
                if !u.starts_with("wss://") && !u.starts_with("ws://") {
                    return Err("Relay 地址必须以 wss:// 或 ws:// 开头".to_string());
                }
                self.storage
                    .lock()
                    .unwrap()
                    .upsert_relay(u, true)
                    .map_err(|e| e.to_string())?;
                self.restart_nostr_pool();
                Ok(json!({ "url": u }))
            }
            CommandRequest::RemoveRelay { url } => {
                self.storage
                    .lock()
                    .unwrap()
                    .remove_relay(&url)
                    .map_err(|e| e.to_string())?;
                self.restart_nostr_pool();
                Ok(json!({ "url": url }))
            }
            CommandRequest::ToggleRelay { url, enabled } => {
                self.storage
                    .lock()
                    .unwrap()
                    .upsert_relay(&url, enabled)
                    .map_err(|e| e.to_string())?;
                self.restart_nostr_pool();
                Ok(json!({ "url": url, "enabled": enabled }))
            }
            CommandRequest::GetNostrProxy => {
                let proxy = self
                    .storage
                    .lock()
                    .unwrap()
                    .get_meta("nostr_proxy")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Ok(json!({ "proxy": proxy }))
            }
            CommandRequest::SetNostrProxy { proxy } => {
                let clean = proxy.trim();
                self.storage
                    .lock()
                    .unwrap()
                    .set_meta("nostr_proxy", clean)
                    .map_err(|e| e.to_string())?;
                self.restart_nostr_pool();
                Ok(json!({ "proxy": clean }))
            }
            CommandRequest::ReconnectRelays => {
                self.restart_nostr_pool();
                Ok(json!({ "restarted": true }))
            }
            CommandRequest::ResetDefaultRelays => {
                {
                    let st = self.storage.lock().unwrap();
                    let existing = st.list_relays().map_err(|e| e.to_string())?;
                    for r in existing {
                        let _ = st.remove_relay(&r.url);
                    }
                    for r in DEFAULT_RELAYS {
                        st.upsert_relay(r, true).map_err(|e| e.to_string())?;
                    }
                }
                self.restart_nostr_pool();
                Ok(json!({ "relays": DEFAULT_RELAYS }))
            }
            CommandRequest::GetEmailConfig => {
                let cfg = self
                    .storage
                    .lock()
                    .unwrap()
                    .load_email_config()
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(cfg).unwrap())
            }
            CommandRequest::SaveEmailConfig { mut config } => {
                config.imap_host = config.imap_host.trim().to_string();
                config.smtp_host = config.smtp_host.trim().to_string();
                config.chat_folder = config.chat_folder.trim().to_string();
                config.auth_code = sanitize_auth_code(&config.auth_code);
                let dom = default_domain_for_host(&config.smtp_host)
                    .or_else(|| default_domain_for_host(&config.imap_host));
                config.email = sanitize_email_address(&config.email, dom);
                if config.enabled {
                    parse_mailbox(&config.email, dom, "发件人邮箱")
                        .map_err(|e| e.to_string())?;
                }
                self.storage
                    .lock()
                    .unwrap()
                    .save_email_config(&config)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(config).unwrap())
            }
            CommandRequest::SyncEmailNow => {
                let cfg = self
                    .storage
                    .lock()
                    .unwrap()
                    .load_email_config()
                    .map_err(|e| e.to_string())?;
                if !cfg.enabled {
                    return Err("邮箱兜底通道尚未启用".to_string());
                }
                let kp = self.keys.lock().unwrap().clone();
                let st = self.storage.clone();
                let evs = self.events.clone();
                self.rt.spawn(async move {
                    Self::run_email_sync_once(&st, &evs, &cfg, &kp).await;
                });
                Ok(json!({ "started": true }))
            }
            CommandRequest::GetStorageStats => {
                let stats: StorageStats = self
                    .storage
                    .lock()
                    .unwrap()
                    .stats()
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(stats).unwrap())
            }
            CommandRequest::SetMediaQuotaMb { quota_mb } => {
                let bytes = quota_mb.max(16) * 1024 * 1024;
                self.storage
                    .lock()
                    .unwrap()
                    .set_media_quota_bytes(bytes)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "quota_mb": quota_mb.max(16) }))
            }
            CommandRequest::ClearMediaCache => {
                self.storage
                    .lock()
                    .unwrap()
                    .clear_media_cache()
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "cleared": true }))
            }
        }
    }

    fn send_message(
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
            let st = self.storage.lock().unwrap();
            let conv = st
                .get_conversation(&conversation_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "会话不存在".to_string())?;
            let cfg = st.load_email_config().map_err(|e| e.to_string())?;
            let dn = st
                .get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_string());
            (conv, cfg, dn)
        };

        let nostr_online = self
            .nostr_pool
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| p.connected_count() > 0)
            .unwrap_or(false);

        let has_peer_pubkey = match conv.kind {
            ConversationKind::Direct => conv.peer_pubkey.is_some(),
            ConversationKind::Group => conv.members.iter().any(|m| !m.contains('@')),
        };
        let has_peer_email = match conv.kind {
            ConversationKind::Direct => conv.peer_email.is_some(),
            ConversationKind::Group => conv.members.iter().any(|m| m.contains('@')),
        };
        let email_enabled =
            email_cfg.enabled && !email_cfg.email.is_empty() && !email_cfg.auth_code.is_empty();

        let route = decide_transport(
            route_override.unwrap_or(conv.preferred_route),
            has_peer_pubkey,
            has_peer_email,
            nostr_online,
            email_enabled,
            attachment_path.is_some(),
        )?;

        let kp = self.keys.lock().unwrap().clone();
        let now = now_unix_secs();

        match route {
            TransportKind::Nostr => {
                let recipients: Vec<String> = match conv.kind {
                    ConversationKind::Direct => vec![conv
                        .peer_pubkey
                        .clone()
                        .ok_or_else(|| "缺少对方 Nostr 公钥".to_string())?],
                    ConversationKind::Group => conv
                        .members
                        .iter()
                        .filter(|m| !m.contains('@'))
                        .cloned()
                        .collect(),
                };
                let gid = conv.id.strip_prefix("grp:");
                let gtitle = if conv.kind == ConversationKind::Group {
                    Some(conv.title.as_str())
                } else {
                    None
                };
                let (rumor_id, wraps) =
                    build_nip17_gift_wraps(&kp, &recipients, &trimmed, gid, gtitle)
                        .map_err(|e| e.to_string())?;

                let pub_res = self
                    .nostr_pool
                    .lock()
                    .unwrap()
                    .as_ref()
                    .ok_or_else(|| "Nostr 连接池未就绪".to_string())?
                    .publish_events(&wraps);

                let (status, err) = match pub_res {
                    Ok(()) => (MessageStatus::Sent, None),
                    Err(e) => (MessageStatus::Failed, Some(e.to_string())),
                };

                let msg = Message {
                    id: rumor_id,
                    conversation_id: conv.id.clone(),
                    sender_id: kp.pubkey_hex(),
                    sender_name: display_name,
                    body: trimmed,
                    transport: TransportKind::Nostr,
                    encrypted: true,
                    outgoing: true,
                    status,
                    created_at: now,
                    attachment_name: None,
                    attachment_path: None,
                    attachment_size: 0,
                    error: err,
                };
                self.storage
                    .lock()
                    .unwrap()
                    .insert_message(&msg)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(msg).unwrap())
            }
            TransportKind::Email => {
                let recipients: Vec<String> = match conv.kind {
                    ConversationKind::Direct => vec![conv
                        .peer_email
                        .clone()
                        .ok_or_else(|| "缺少对方邮箱地址".to_string())?],
                    ConversationKind::Group => conv
                        .members
                        .iter()
                        .filter(|m| m.contains('@'))
                        .cloned()
                        .collect(),
                };

                let (att_tuple, att_saved_path, att_size) = if let Some(ref p) = attachment_path {
                    let bytes = fs::read(p).map_err(|e| format!("读取附件失败: {e}"))?;
                    if bytes.len() > 48 * 1024 * 1024 {
                        return Err("附件超过 48MB（超出 QQ 邮箱普通附件上限）".to_string());
                    }
                    let name = attachment_name.clone().unwrap_or_else(|| {
                        Path::new(p)
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "file.bin".to_string())
                    });
                    let sz = bytes.len() as i64;
                    let saved = self
                        .storage
                        .lock()
                        .unwrap()
                        .store_media_blob(&name, &bytes, now)
                        .ok()
                        .map(|pb| pb.to_string_lossy().to_string());
                    (Some((name, bytes)), saved, sz)
                } else {
                    (None, None, 0)
                };

                let encrypted = conv.kind == ConversationKind::Direct && conv.peer_pubkey.is_some();
                let local_id = format!(
                    "mail:local:{}",
                    sha256_hex(format!("{}:{now}:{}", conv.id, trimmed).as_bytes())[..20].to_string()
                );

                let msg = Message {
                    id: local_id.clone(),
                    conversation_id: conv.id.clone(),
                    sender_id: email_cfg.email.clone(),
                    sender_name: display_name,
                    body: trimmed.clone(),
                    transport: TransportKind::Email,
                    encrypted,
                    outgoing: true,
                    status: MessageStatus::Sending,
                    created_at: now,
                    attachment_name: att_tuple.as_ref().map(|(n, _)| n.clone()),
                    attachment_path: att_saved_path,
                    attachment_size: att_size,
                    error: None,
                };
                self.storage
                    .lock()
                    .unwrap()
                    .insert_message(&msg)
                    .map_err(|e| e.to_string())?;

                let subject = if conv.kind == ConversationKind::Group {
                    format!("[QQectomy 群] {}", conv.title)
                } else {
                    format!("[QQectomy] {}", conv.title)
                };
                let req = OutgoingEmail {
                    recipients,
                    subject,
                    body: trimmed,
                    recipient_pubkey_hex: conv.peer_pubkey.clone(),
                    group_id: conv.id.strip_prefix("grp:").map(|s| s.to_string()),
                    group_title: if conv.kind == ConversationKind::Group {
                        Some(conv.title.clone())
                    } else {
                        None
                    },
                    attachment: att_tuple,
                };

                let st = self.storage.clone();
                let evs = self.events.clone();
                let last_smtp = self.last_smtp_sent.clone();
                let thread_conv_id = conv.id.clone();
                self.rt.spawn(async move {
                    // QQ 邮箱 SMTP 防反垃圾频控：两次发信至少间隔 1.5s
                    let wait = {
                        let guard = last_smtp.lock().unwrap();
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
                    let res = send_email(&email_cfg, &kp, req).await;
                    *last_smtp.lock().unwrap() = Some(Instant::now());

                    let updated = match res {
                        Ok(mid) => {
                            let guard = st.lock().unwrap();
                            // 记录 Message-ID → 会话，对方用普通邮箱回信时靠引用头归位
                            let _ = guard.record_email_thread(&mid, &thread_conv_id, now);
                            guard.update_message_status(
                                &local_id,
                                MessageStatus::Sent,
                                TransportKind::Email,
                                None,
                            )
                        }
                        Err(e) => st.lock().unwrap().update_message_status(
                            &local_id,
                            MessageStatus::Failed,
                            TransportKind::Email,
                            Some(&e.to_string()),
                        ),
                    };
                    if let Ok(Some(m)) = updated {
                        Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                    }
                });

                Ok(serde_json::to_value(msg).unwrap())
            }
        }
    }

    pub fn shutdown(&self) {
        if let Some(pool) = self.nostr_pool.lock().unwrap().take() {
            pool.shutdown();
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum CommandRequest {
    GetIdentity,
    ImportNsec {
        nsec: String,
    },
    SetDisplayName {
        name: String,
    },
    ListConversations,
    UpsertDirectChat {
        name: String,
        npub_or_hex: Option<String>,
        email: Option<String>,
    },
    CreateGroupChat {
        title: String,
        members: Vec<String>,
    },
    SetRoutePreference {
        conversation_id: String,
        route: RoutePreference,
    },
    ListMessages {
        conversation_id: String,
        before_ts: Option<i64>,
        limit: Option<usize>,
    },
    SearchMessages {
        query: String,
        limit: Option<usize>,
    },
    MarkRead {
        conversation_id: String,
    },
    SendMessage {
        conversation_id: String,
        body: String,
        attachment_path: Option<String>,
        attachment_name: Option<String>,
        route_override: Option<RoutePreference>,
    },
    ListRelays,
    AddRelay {
        url: String,
    },
    RemoveRelay {
        url: String,
    },
    ToggleRelay {
        url: String,
        enabled: bool,
    },
    GetNostrProxy,
    SetNostrProxy {
        proxy: String,
    },
    ReconnectRelays,
    ResetDefaultRelays,
    GetEmailConfig,
    SaveEmailConfig {
        config: EmailConfig,
    },
    SyncEmailNow,
    GetStorageStats,
    SetMediaQuotaMb {
        quota_mb: u64,
    },
    ClearMediaCache,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_routing_prefers_nostr_and_falls_back_to_email() {
        // 1. 正常文本 + Nostr 在线 → Nostr 主力
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, true, true, false).unwrap(),
            TransportKind::Nostr
        );
        // 2. 带附件 → 自动切邮箱兜底（QQ 邮箱 50MB 附件）
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, true, true, true).unwrap(),
            TransportKind::Email
        );
        // 3. 全部 Nostr Relay 离线 → 自动切邮箱兜底
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, false, true, false).unwrap(),
            TransportKind::Email
        );
        // 4. 对方仅留邮箱（未装 App / 无 npub） → 走邮箱兼容互通
        assert_eq!(
            decide_transport(RoutePreference::Auto, false, true, true, true, false).unwrap(),
            TransportKind::Email
        );
        // 5. 手动强制邮箱
        assert_eq!(
            decide_transport(RoutePreference::ForceEmail, true, true, true, true, false).unwrap(),
            TransportKind::Email
        );
    }
}
