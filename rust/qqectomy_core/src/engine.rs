//! 核心编排引擎：统一管理身份、SQLite 存储、P2P 直连、Nostr 主力通道、邮箱兜底通道与内容类型感知路由。
//!
//! 路由策略（`RoutePreference::Auto`）：
//! 1. 普通文字/控制消息：已有可复用 P2P 直连 → 立即走 P2P（失败自动降级 Nostr/Email）；否则直接走 Nostr，绝不等待 P2P 握手超时；全 Relay 离线或纯邮箱联系人 → 降级 Email；
//! 2. 小内容（头像/缩略图/小附件 <= 28KB）：`P2P -> Nostr 加密内嵌 -> Email`；
//! 3. 大图片/视频/普通附件（> 28KB）：`P2P -> Email`（Nostr 仅传加密 manifest/哈希，绝不传文件本体）；
//! 4. 群聊大文件：优先向当前在线成员尝试 P2P，其余邮箱成员走 Email，不在 Nostr 产生多个大事件。

use crate::crypto::{encode_npub, parse_pubkey, sha256_hex, EchoKeyPair};
use crate::email::{
    default_domain_for_host, fetch_new_emails, parse_mailbox, sanitize_auth_code,
    sanitize_email_address, send_email, IncomingEmail, OutgoingEmail,
};
use crate::models::{
    Contact, ContentDescriptor, ContentKind, Conversation, ConversationKind, CoreEvent,
    EmailConfig, Identity, Message, MessageStatus, P2pConfig, P2pStatus, P2pTransferProgress,
    RelayStatus, RoutePreference, StorageStats, TransportKind,
};
use crate::nostr::{
    build_nip17_gift_wraps_ext, now_unix_secs, unwrap_nip17_gift_wrap, NostrEvent, NostrPool,
    DEFAULT_RELAYS,
};
use crate::p2p::{
    infer_mime_type, NostrFileManifest, NostrInlineMedia, OutboundSignal, P2pChatText,
    P2pFileOffer, P2pIncomingEvent, P2pNode, P2pSignalEnvelope, NOSTR_FILE_MANIFEST_PREFIX,
    NOSTR_SMALL_MEDIA_PREFIX, P2P_SIGNAL_PREFIX, SMALL_MEDIA_NOSTR_LIMIT_BYTES,
};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

/// 内容类型感知的路由计划（供单测与执行器共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    pub primary: TransportKind,
    pub fallback: Option<TransportKind>,
    pub fallback_reason_hint: Option<&'static str>,
    pub inline_nostr_media: bool,
    pub send_nostr_manifest_on_email: bool,
}

/// 根据附件体积判定内容分类。
pub fn classify_content_kind(attachment_size: Option<u64>) -> ContentKind {
    match attachment_size {
        None => ContentKind::Text,
        Some(sz) if sz <= SMALL_MEDIA_NOSTR_LIMIT_BYTES => ContentKind::SmallMedia,
        Some(_) => ContentKind::LargeFile,
    }
}

/// 内容类型感知路由纯函数：覆盖 P2P / Nostr / Email 全部降级链路与手动强制优先级。
#[allow(clippy::too_many_arguments)]
pub fn plan_route(
    pref: RoutePreference,
    content_kind: ContentKind,
    has_peer_pubkey: bool,
    has_peer_email: bool,
    p2p_active_session: bool,
    p2p_available: bool,
    nostr_online: bool,
    email_enabled: bool,
) -> Result<RoutePlan, String> {
    let email_ready = has_peer_email && email_enabled;
    match pref {
        RoutePreference::ForceNostr => {
            if !has_peer_pubkey {
                return Err("该会话未绑定对方 Nostr 公钥（npub）".to_string());
            }
            if content_kind == ContentKind::LargeFile {
                return Err(
                    "大附件不允许经 Nostr 传输，请切换自动（P2P -> 邮箱）或强制邮箱通道"
                        .to_string(),
                );
            }
            Ok(RoutePlan {
                primary: TransportKind::Nostr,
                fallback: None,
                fallback_reason_hint: None,
                inline_nostr_media: content_kind == ContentKind::SmallMedia,
                send_nostr_manifest_on_email: false,
            })
        }
        RoutePreference::ForceEmail => {
            if !email_enabled {
                return Err(
                    "尚未配置邮箱兜底通道（可在设置中一键配置 QQ 邮箱授权码）".to_string(),
                );
            }
            if !has_peer_email {
                return Err("该会话未绑定对方邮箱地址".to_string());
            }
            Ok(RoutePlan {
                primary: TransportKind::Email,
                fallback: None,
                fallback_reason_hint: Some("用户手动强制邮箱通道"),
                inline_nostr_media: false,
                send_nostr_manifest_on_email: false,
            })
        }
        RoutePreference::Auto => match content_kind {
            ContentKind::Text => {
                // 普通文字：已有可复用 P2P 直连时走 P2P；否则立即走 Nostr，绝不等待 P2P 握手超时
                if has_peer_pubkey && p2p_active_session {
                    let fb = if nostr_online {
                        Some(TransportKind::Nostr)
                    } else if email_ready {
                        Some(TransportKind::Email)
                    } else {
                        Some(TransportKind::Nostr)
                    };
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: fb,
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey && nostr_online {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some(if has_peer_pubkey {
                            "Nostr 中继离线，已自动降级邮箱"
                        } else {
                            "纯邮箱联系人，直走邮箱通道"
                        }),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: None,
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                Err("未找到可用发送通道：请绑定对方 npub 或配置邮箱兜底".to_string())
            }
            ContentKind::SmallMedia => {
                // 小内容（<= 28KB）：P2P -> Nostr 加密内嵌 -> Email
                if has_peer_pubkey && p2p_available {
                    let fb = if nostr_online {
                        Some(TransportKind::Nostr)
                    } else if email_ready {
                        Some(TransportKind::Email)
                    } else {
                        None
                    };
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: fb,
                        fallback_reason_hint: None,
                        inline_nostr_media: true,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey && nostr_online {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: Some("P2P 未启用或不可用，小内容已降级 Nostr 加密内嵌"),
                        inline_nostr_media: true,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some("P2P 与 Nostr 均不可用，小内容已降级邮箱"),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                Err("发送小附件需要启用 P2P、连上 Nostr 中继或配置邮箱兜底".to_string())
            }
            ContentKind::LargeFile => {
                // 大附件（> 28KB）：P2P -> Email，绝不经 Nostr 传文件本体
                if has_peer_pubkey && p2p_available {
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: nostr_online,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some("P2P 未启用或被代理策略禁止，大附件走邮箱兜底"),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: has_peer_pubkey && nostr_online,
                    });
                }
                Err("发送大附件需开启 P2P 直连（与在线 Nostr 联系人）或配置邮箱兜底通道".to_string())
            }
        },
    }
}

/// 兼容旧调用的路由包装函数。
pub fn decide_transport(
    pref: RoutePreference,
    has_peer_pubkey: bool,
    has_peer_email: bool,
    nostr_online: bool,
    email_enabled: bool,
    has_attachment: bool,
) -> Result<TransportKind, String> {
    let ck = if has_attachment {
        ContentKind::LargeFile
    } else {
        ContentKind::Text
    };
    plan_route(
        pref,
        ck,
        has_peer_pubkey,
        has_peer_email,
        false,
        false,
        nostr_online,
        email_enabled,
    )
    .map(|p| p.primary)
}

pub struct EchoEngine {
    rt: Runtime,
    storage: Arc<Mutex<Storage>>,
    keys: Arc<Mutex<EchoKeyPair>>,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_node: Arc<Mutex<Option<Arc<P2pNode>>>>,
    incoming_nostr_tx: mpsc::UnboundedSender<NostrEvent>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_p2p_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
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
        let nostr_pool = Arc::new(Mutex::new(None));
        let p2p_node = Arc::new(Mutex::new(None));
        let (incoming_nostr_tx, incoming_nostr_rx) = mpsc::unbounded_channel();
        let (outbound_signal_tx, outbound_signal_rx) = mpsc::unbounded_channel();
        let (incoming_p2p_tx, incoming_p2p_rx) = mpsc::unbounded_channel();

        let engine = Self {
            rt,
            storage,
            keys,
            events,
            nostr_pool,
            p2p_node,
            incoming_nostr_tx,
            outbound_signal_tx,
            incoming_p2p_tx,
            last_smtp_sent: Arc::new(Mutex::new(None)),
        };

        engine.spawn_nostr_consumer(incoming_nostr_rx);
        engine.spawn_p2p_signal_forwarder(outbound_signal_rx);
        engine.spawn_p2p_consumer(incoming_p2p_rx);
        engine.restart_nostr_pool();
        engine.restart_p2p_node();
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
        let p2p_node = self.p2p_node.clone();
        self.rt.spawn(async move {
            while let Some(wrap) = rx.recv().await {
                let kp = keys.lock().unwrap().clone();
                let Ok(dec) = unwrap_nip17_gift_wrap(&kp, &wrap) else {
                    continue;
                };
                let my_pk = kp.pubkey_hex();
                let outgoing = dec.sender_pubkey == my_pk;

                // 1. P2P 加密信令控制包（不落库、不进聊天流）
                if let Some(raw_sig) = dec.content.strip_prefix(P2P_SIGNAL_PREFIX) {
                    if !outgoing {
                        if let Ok(env) = serde_json::from_str::<P2pSignalEnvelope>(raw_sig) {
                            let node_opt = p2p_node.lock().unwrap().clone();
                            if let Some(node) = node_opt {
                                node.handle_signal(dec.sender_pubkey, env);
                            }
                        }
                    }
                    continue;
                }

                // 2. 解包小内容加密内嵌（<= 28KB）或大文件加密 manifest
                let mut parsed_body = dec.content.clone();
                let mut inline_media: Option<(ContentDescriptor, Vec<u8>)> = None;
                let mut manifest_only: Option<NostrFileManifest> = None;
                let mut unified_mid = dec
                    .message_id
                    .clone()
                    .unwrap_or_else(|| dec.rumor_id.clone());

                if let Some(raw_media) = dec.content.strip_prefix(NOSTR_SMALL_MEDIA_PREFIX) {
                    if let Ok(im) = serde_json::from_str::<NostrInlineMedia>(raw_media) {
                        if let Ok(bytes) = B64.decode(&im.data_b64) {
                            if sha256_hex(&bytes) == im.descriptor.sha256 {
                                unified_mid = im.message_id;
                                parsed_body = im.body;
                                inline_media = Some((im.descriptor, bytes));
                            }
                        }
                    }
                } else if let Some(raw_mf) = dec.content.strip_prefix(NOSTR_FILE_MANIFEST_PREFIX) {
                    if let Ok(mf) = serde_json::from_str::<NostrFileManifest>(raw_mf) {
                        unified_mid = mf.message_id.clone();
                        parsed_body = if mf.body.is_empty() {
                            format!(
                                "[文件清单] {}（{}B，经 {} 投递）",
                                mf.descriptor.file_name, mf.descriptor.size, mf.delivered_via
                            )
                        } else {
                            mf.body.clone()
                        };
                        manifest_only = Some(mf);
                    }
                }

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

                    let (att_name, att_path, att_size) = if let Some((desc, bytes)) = inline_media {
                        let saved = st
                            .store_media_blob(&desc.file_name, &bytes, dec.created_at)
                            .ok()
                            .map(|p| p.to_string_lossy().to_string());
                        (Some(desc.file_name), saved, desc.size as i64)
                    } else if let Some(ref mf) = manifest_only {
                        (
                            Some(mf.descriptor.file_name.clone()),
                            None,
                            mf.descriptor.size as i64,
                        )
                    } else {
                        (None, None, 0)
                    };

                    let msg = Message {
                        id: unified_mid,
                        conversation_id: conv_id.clone(),
                        sender_id: dec.sender_pubkey,
                        sender_name,
                        body: parsed_body,
                        transport: TransportKind::Nostr,
                        encrypted: true,
                        outgoing,
                        status: MessageStatus::Sent,
                        created_at: dec.created_at,
                        attachment_name: att_name,
                        attachment_path: att_path,
                        attachment_size: att_size,
                        error: None,
                        fallback_reason: manifest_only
                            .map(|mf| format!("大文件清单（正文经 {} 投递）", mf.delivered_via)),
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

    fn spawn_p2p_signal_forwarder(&self, mut rx: mpsc::UnboundedReceiver<OutboundSignal>) {
        let keys = self.keys.clone();
        let nostr_pool = self.nostr_pool.clone();
        self.rt.spawn(async move {
            while let Some(sig) = rx.recv().await {
                let Ok(json_str) = serde_json::to_string(&sig.envelope) else {
                    continue;
                };
                let content = format!("{P2P_SIGNAL_PREFIX}{json_str}");
                let kp = keys.lock().unwrap().clone();
                if let Ok((_, wraps)) = build_nip17_gift_wraps_ext(
                    &kp,
                    &[sig.peer_pubkey],
                    &content,
                    None,
                    None,
                    None,
                    false,
                ) {
                    let pool_guard = nostr_pool.lock().unwrap();
                    if let Some(pool) = pool_guard.as_ref() {
                        let _ = pool.publish_events(&wraps);
                    }
                }
            }
        });
    }

    fn spawn_p2p_consumer(&self, mut rx: mpsc::UnboundedReceiver<P2pIncomingEvent>) {
        let storage = self.storage.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            while let Some(ev) = rx.recv().await {
                let inserted = {
                    let st = storage.lock().unwrap();
                    match ev {
                        P2pIncomingEvent::TextMessage { peer_pubkey, msg: pm } => {
                            let (conv_id, conv_kind, title) = if let Some(ref gid) = pm.group_id {
                                (
                                    format!("grp:{gid}"),
                                    ConversationKind::Group,
                                    pm.group_title
                                        .clone()
                                        .unwrap_or_else(|| "加密小群".to_string()),
                                )
                            } else {
                                let name = st
                                    .find_contact_by_pubkey(&peer_pubkey)
                                    .ok()
                                    .flatten()
                                    .map(|c| c.name)
                                    .unwrap_or_else(|| {
                                        format!("{}…", &peer_pubkey[..8.min(peer_pubkey.len())])
                                    });
                                (format!("dm:{peer_pubkey}"), ConversationKind::Direct, name)
                            };
                            if st.get_conversation(&conv_id).ok().flatten().is_none() {
                                let _ = st.upsert_conversation(&Conversation {
                                    id: conv_id.clone(),
                                    kind: conv_kind,
                                    title: title.clone(),
                                    peer_pubkey: if conv_kind == ConversationKind::Direct {
                                        Some(peer_pubkey.clone())
                                    } else {
                                        None
                                    },
                                    peer_email: None,
                                    members: vec![],
                                    last_message: String::new(),
                                    last_time: 0,
                                    unread_count: 0,
                                    preferred_route: RoutePreference::Auto,
                                });
                            }
                            let sender_name = st
                                .find_contact_by_pubkey(&peer_pubkey)
                                .ok()
                                .flatten()
                                .map(|c| c.name)
                                .unwrap_or(title);
                            let m = Message {
                                id: pm.message_id,
                                conversation_id: conv_id.clone(),
                                sender_id: peer_pubkey,
                                sender_name,
                                body: pm.body,
                                transport: TransportKind::P2p,
                                encrypted: true,
                                outgoing: false,
                                status: MessageStatus::Sent,
                                created_at: pm.created_at,
                                attachment_name: None,
                                attachment_path: None,
                                attachment_size: 0,
                                error: None,
                                fallback_reason: None,
                            };
                            match st.insert_message(&m) {
                                Ok(true) => Some((m, st.get_conversation(&conv_id).ok().flatten())),
                                _ => None,
                            }
                        }
                        P2pIncomingEvent::FileReceived {
                            peer_pubkey,
                            offer,
                            final_path,
                            stored_file_name,
                        } => {
                            let _ = st.register_verified_media_file(
                                &offer.descriptor.sha256,
                                &stored_file_name,
                                offer.descriptor.size,
                                offer.created_at,
                            );
                            let (conv_id, conv_kind, title) = if let Some(ref gid) = offer.group_id {
                                (
                                    format!("grp:{gid}"),
                                    ConversationKind::Group,
                                    offer
                                        .group_title
                                        .clone()
                                        .unwrap_or_else(|| "加密小群".to_string()),
                                )
                            } else {
                                let name = st
                                    .find_contact_by_pubkey(&peer_pubkey)
                                    .ok()
                                    .flatten()
                                    .map(|c| c.name)
                                    .unwrap_or_else(|| {
                                        format!("{}…", &peer_pubkey[..8.min(peer_pubkey.len())])
                                    });
                                (format!("dm:{peer_pubkey}"), ConversationKind::Direct, name)
                            };
                            if st.get_conversation(&conv_id).ok().flatten().is_none() {
                                let _ = st.upsert_conversation(&Conversation {
                                    id: conv_id.clone(),
                                    kind: conv_kind,
                                    title: title.clone(),
                                    peer_pubkey: if conv_kind == ConversationKind::Direct {
                                        Some(peer_pubkey.clone())
                                    } else {
                                        None
                                    },
                                    peer_email: None,
                                    members: vec![],
                                    last_message: String::new(),
                                    last_time: 0,
                                    unread_count: 0,
                                    preferred_route: RoutePreference::Auto,
                                });
                            }
                            let sender_name = st
                                .find_contact_by_pubkey(&peer_pubkey)
                                .ok()
                                .flatten()
                                .map(|c| c.name)
                                .unwrap_or(title);
                            let m = Message {
                                id: offer.message_id,
                                conversation_id: conv_id.clone(),
                                sender_id: peer_pubkey,
                                sender_name,
                                body: offer.body,
                                transport: TransportKind::P2p,
                                encrypted: true,
                                outgoing: false,
                                status: MessageStatus::Sent,
                                created_at: offer.created_at,
                                attachment_name: Some(offer.descriptor.file_name),
                                attachment_path: Some(final_path.to_string_lossy().to_string()),
                                attachment_size: offer.descriptor.size as i64,
                                error: None,
                                fallback_reason: None,
                            };
                            match st.insert_message(&m) {
                                Ok(true) => Some((m, st.get_conversation(&conv_id).ok().flatten())),
                                _ => None,
                            }
                        }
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

    fn load_p2p_config(&self) -> (P2pConfig, bool, Option<String>, PathBuf) {
        let st = self.storage.lock().unwrap();
        let enabled = st
            .get_meta("p2p_enabled")
            .ok()
            .flatten()
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let proxy = st
            .get_meta("nostr_proxy")
            .ok()
            .flatten()
            .unwrap_or_default();
        let blocked_by_proxy = !proxy.trim().is_empty();
        let block_reason = if blocked_by_proxy {
            Some("已配置代理且不支持 UDP 转发，已自动禁止 P2P 直连以防 IP 泄露".to_string())
        } else {
            None
        };
        let mut cfg = P2pConfig::default();
        cfg.enabled = enabled;
        (cfg, blocked_by_proxy, block_reason, st.media_dir().to_path_buf())
    }

    fn restart_p2p_node(&self) {
        let mut guard = self.p2p_node.lock().unwrap();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (cfg, blocked_by_proxy, block_reason, media_dir) = self.load_p2p_config();
        let my_keys = self.keys.lock().unwrap().clone();
        let events_st = self.events.clone();
        let on_status: Arc<dyn Fn(P2pStatus) + Send + Sync> = Arc::new(move |status| {
            Self::push_event(&events_st, CoreEvent::P2pStatusChanged { status });
        });
        let events_pg = self.events.clone();
        let on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync> =
            Arc::new(move |progress| {
                Self::push_event(&events_pg, CoreEvent::P2pTransferProgress { progress });
            });
        let node = P2pNode::spawn(
            self.rt.handle(),
            my_keys,
            media_dir,
            cfg,
            blocked_by_proxy,
            block_reason,
            None,
            self.outbound_signal_tx.clone(),
            self.incoming_p2p_tx.clone(),
            on_status,
            on_progress,
        );
        *guard = Some(Arc::new(node));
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

        let msg_id = inc
            .echo_msg_id
            .unwrap_or_else(|| format!("mail:{}", sha256_hex(inc.message_id.as_bytes())));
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
                self.restart_p2p_node();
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
                self.restart_p2p_node();
                Ok(json!({ "proxy": clean }))
            }
            CommandRequest::GetP2pStatus => {
                let status = self
                    .p2p_node
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|n| n.status())
                    .unwrap_or_default();
                Ok(serde_json::to_value(status).unwrap())
            }
            CommandRequest::SetP2pEnabled { enabled } => {
                self.storage
                    .lock()
                    .unwrap()
                    .set_meta("p2p_enabled", if enabled { "1" } else { "0" })
                    .map_err(|e| e.to_string())?;
                self.restart_p2p_node();
                let status = self
                    .p2p_node
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|n| n.status())
                    .unwrap_or_default();
                Ok(serde_json::to_value(status).unwrap())
            }
            CommandRequest::ConnectP2pPeer { pubkey_hex } => {
                let pk = hex::encode(parse_pubkey(&pubkey_hex).map_err(|e| e.to_string())?);
                let node = self
                    .p2p_node
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| "P2P 模块未初始化".to_string())?;
                let st = node.status();
                if !st.enabled {
                    return Err("请先在设置中开启 P2P 直连".to_string());
                }
                if st.blocked_by_proxy {
                    return Err(st
                        .block_reason
                        .unwrap_or_else(|| "当前代理不支持 UDP，已禁止 P2P 直连".to_string()));
                }
                self.rt.spawn(async move {
                    let _ = node.connect_peer(pk, Duration::from_secs(4)).await;
                });
                Ok(json!({ "started": true }))
            }
            CommandRequest::CancelP2pTransfer { transfer_id } => {
                if let Some(node) = self.p2p_node.lock().unwrap().clone() {
                    node.cancel_transfer(transfer_id);
                }
                Ok(json!({ "ok": true }))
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

        let kp = self.keys.lock().unwrap().clone();
        let now = now_unix_secs();

        // 若带附件，先读取并存入本地内容寻址缓存，计算统一 ContentDescriptor
        let attachment_info: Option<(ContentDescriptor, Vec<u8>, PathBuf)> =
            if let Some(ref p) = attachment_path {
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
                    .lock()
                    .unwrap()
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

        let content_kind =
            classify_content_kind(attachment_info.as_ref().map(|(d, _, _)| d.size));

        let nostr_online = self
            .nostr_pool
            .lock()
            .unwrap()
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

        let p2p_node_opt = self.p2p_node.lock().unwrap().clone();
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
        let gid = conv.id.strip_prefix("grp:").map(|s| s.to_string());
        let gtitle = if conv.kind == ConversationKind::Group {
            Some(conv.title.clone())
        } else {
            None
        };

        let att_name = attachment_info.as_ref().map(|(d, _, _)| d.file_name.clone());
        let att_path_str = attachment_info
            .as_ref()
            .map(|(_, _, p)| p.to_string_lossy().to_string());
        let att_size = attachment_info
            .as_ref()
            .map(|(d, _, _)| d.size as i64)
            .unwrap_or(0);

        match plan.primary {
            TransportKind::P2p => {
                let p2p_node = p2p_node_opt.ok_or_else(|| "P2P 模块未就绪".to_string())?;
                let msg = Message {
                    id: unified_mid.clone(),
                    conversation_id: conv.id.clone(),
                    sender_id: kp.pubkey_hex(),
                    sender_name: display_name,
                    body: trimmed.clone(),
                    transport: TransportKind::P2p,
                    encrypted: true,
                    outgoing: true,
                    status: MessageStatus::Sending,
                    created_at: now,
                    attachment_name: att_name,
                    attachment_path: att_path_str,
                    attachment_size: att_size,
                    error: None,
                    fallback_reason: None,
                };
                self.storage
                    .lock()
                    .unwrap()
                    .insert_message(&msg)
                    .map_err(|e| e.to_string())?;

                let st = self.storage.clone();
                let evs = self.events.clone();
                let nostr_pool = self.nostr_pool.clone();
                let last_smtp = self.last_smtp_sent.clone();
                let conv_clone = conv.clone();

                self.rt.spawn(async move {
                    let mut p2p_err: Option<String> = None;
                    if let Some((desc, bytes, saved_path)) = attachment_info {
                        // 单聊直传，或群聊向在线 Nostr 成员逐一尝试 P2P（3～5s 超时）
                        let mut failed_any = false;
                        for peer_pk in &nostr_recipients {
                            let offer = P2pFileOffer {
                                transfer_id: format!("{unified_mid}:{}", &peer_pk[..8.min(peer_pk.len())]),
                                message_id: unified_mid.clone(),
                                conversation_id: conv_clone.id.clone(),
                                group_id: gid.clone(),
                                group_title: gtitle.clone(),
                                body: trimmed.clone(),
                                created_at: now,
                                descriptor: desc.clone(),
                            };
                            if let Err(e) = p2p_node
                                .send_file(
                                    peer_pk.clone(),
                                    offer,
                                    saved_path.clone(),
                                    Duration::from_secs(4),
                                )
                                .await
                            {
                                failed_any = true;
                                p2p_err = Some(e.to_string());
                            }
                        }

                        if !failed_any {
                            if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                &unified_mid,
                                MessageStatus::Sent,
                                TransportKind::P2p,
                                None,
                                None,
                            ) {
                                Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                            }
                            return;
                        }

                        // P2P 失败 → 按内容类型降级（小内容进 Nostr 内嵌，大文件进 Email，绝不让大文件进 Nostr）
                        let reason = format!(
                            "P2P 直连失败（{}），已自动降级",
                            p2p_err.as_deref().unwrap_or("超时或不可达")
                        );
                        match plan.fallback {
                            Some(TransportKind::Nostr) if plan.inline_nostr_media => {
                                let inline = NostrInlineMedia {
                                    v: 1,
                                    message_id: unified_mid.clone(),
                                    body: trimmed.clone(),
                                    descriptor: desc.clone(),
                                    data_b64: B64.encode(&bytes),
                                };
                                let payload = format!(
                                    "{NOSTR_SMALL_MEDIA_PREFIX}{}",
                                    serde_json::to_string(&inline).unwrap_or_default()
                                );
                                let pub_res = build_nip17_gift_wraps_ext(
                                    &kp,
                                    &nostr_recipients,
                                    &payload,
                                    gid.as_deref(),
                                    gtitle.as_deref(),
                                    Some(&unified_mid),
                                    true,
                                )
                                .map_err(|e| e.to_string())
                                .and_then(|(_, wraps)| {
                                    let g = nostr_pool.lock().unwrap();
                                    g.as_ref()
                                        .ok_or_else(|| "Nostr 未就绪".to_string())?
                                        .publish_events(&wraps)
                                        .map_err(|e| e.to_string())
                                });
                                let (st_s, err_s) = match pub_res {
                                    Ok(()) => (MessageStatus::Sent, None),
                                    Err(e) => (MessageStatus::Failed, Some(e)),
                                };
                                if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                    &unified_mid,
                                    st_s,
                                    TransportKind::Nostr,
                                    err_s.as_deref(),
                                    Some(&reason),
                                ) {
                                    Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                                }
                            }
                            Some(TransportKind::Email) if !email_recipients.is_empty() => {
                                Self::deliver_via_email_async(
                                    st,
                                    evs,
                                    last_smtp,
                                    nostr_pool,
                                    email_cfg,
                                    kp,
                                    conv_clone,
                                    unified_mid,
                                    trimmed,
                                    email_recipients,
                                    nostr_recipients,
                                    Some((desc, bytes)),
                                    now,
                                    Some(reason),
                                    plan.send_nostr_manifest_on_email,
                                )
                                .await;
                            }
                            _ => {
                                if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                    &unified_mid,
                                    MessageStatus::Failed,
                                    TransportKind::P2p,
                                    p2p_err.as_deref(),
                                    Some("P2P 失败且无可用降级通道"),
                                ) {
                                    Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                                }
                            }
                        }
                    } else {
                        // 文字消息：走已有 P2P 会话，失败立即无缝降级 Nostr / Email
                        let mut failed_any = false;
                        for peer_pk in &nostr_recipients {
                            let chat = P2pChatText {
                                message_id: unified_mid.clone(),
                                conversation_id: conv_clone.id.clone(),
                                group_id: gid.clone(),
                                group_title: gtitle.clone(),
                                body: trimmed.clone(),
                                created_at: now,
                            };
                            if let Err(e) = p2p_node.send_text(peer_pk.clone(), chat).await {
                                failed_any = true;
                                p2p_err = Some(e.to_string());
                            }
                        }
                        if !failed_any {
                            if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                &unified_mid,
                                MessageStatus::Sent,
                                TransportKind::P2p,
                                None,
                                None,
                            ) {
                                Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                            }
                            return;
                        }
                        let reason = format!(
                            "P2P 会话断开（{}），文字已自动降级",
                            p2p_err.as_deref().unwrap_or("超时")
                        );
                        match plan.fallback {
                            Some(TransportKind::Nostr) => {
                                let pub_res = build_nip17_gift_wraps_ext(
                                    &kp,
                                    &nostr_recipients,
                                    &trimmed,
                                    gid.as_deref(),
                                    gtitle.as_deref(),
                                    Some(&unified_mid),
                                    true,
                                )
                                .map_err(|e| e.to_string())
                                .and_then(|(_, wraps)| {
                                    let g = nostr_pool.lock().unwrap();
                                    g.as_ref()
                                        .ok_or_else(|| "Nostr 未就绪".to_string())?
                                        .publish_events(&wraps)
                                        .map_err(|e| e.to_string())
                                });
                                let (st_s, err_s) = match pub_res {
                                    Ok(()) => (MessageStatus::Sent, None),
                                    Err(e) => (MessageStatus::Failed, Some(e)),
                                };
                                if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                    &unified_mid,
                                    st_s,
                                    TransportKind::Nostr,
                                    err_s.as_deref(),
                                    Some(&reason),
                                ) {
                                    Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                                }
                            }
                            Some(TransportKind::Email) if !email_recipients.is_empty() => {
                                Self::deliver_via_email_async(
                                    st,
                                    evs,
                                    last_smtp,
                                    nostr_pool,
                                    email_cfg,
                                    kp,
                                    conv_clone,
                                    unified_mid,
                                    trimmed,
                                    email_recipients,
                                    nostr_recipients,
                                    None,
                                    now,
                                    Some(reason),
                                    false,
                                )
                                .await;
                            }
                            _ => {
                                if let Ok(Some(m)) = st.lock().unwrap().update_message_status(
                                    &unified_mid,
                                    MessageStatus::Failed,
                                    TransportKind::P2p,
                                    p2p_err.as_deref(),
                                    Some(&reason),
                                ) {
                                    Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
                                }
                            }
                        }
                    }
                });

                Ok(serde_json::to_value(msg).unwrap())
            }
            TransportKind::Nostr => {
                let wire_content = if let Some((desc, bytes, _)) = attachment_info {
                    if !plan.inline_nostr_media {
                        return Err("大附件禁止经 Nostr 传输".to_string());
                    }
                    let inline = NostrInlineMedia {
                        v: 1,
                        message_id: unified_mid.clone(),
                        body: trimmed.clone(),
                        descriptor: desc,
                        data_b64: B64.encode(&bytes),
                    };
                    format!(
                        "{NOSTR_SMALL_MEDIA_PREFIX}{}",
                        serde_json::to_string(&inline).map_err(|e| e.to_string())?
                    )
                } else {
                    trimmed.clone()
                };

                let (_, wraps) = build_nip17_gift_wraps_ext(
                    &kp,
                    &nostr_recipients,
                    &wire_content,
                    gid.as_deref(),
                    gtitle.as_deref(),
                    Some(&unified_mid),
                    true,
                )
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
                    id: unified_mid,
                    conversation_id: conv.id.clone(),
                    sender_id: kp.pubkey_hex(),
                    sender_name: display_name,
                    body: trimmed,
                    transport: TransportKind::Nostr,
                    encrypted: true,
                    outgoing: true,
                    status,
                    created_at: now,
                    attachment_name: att_name,
                    attachment_path: att_path_str,
                    attachment_size: att_size,
                    error: err,
                    fallback_reason: plan.fallback_reason_hint.map(|s| s.to_string()),
                };
                self.storage
                    .lock()
                    .unwrap()
                    .insert_message(&msg)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(msg).unwrap())
            }
            TransportKind::Email => {
                let encrypted = conv.kind == ConversationKind::Direct && conv.peer_pubkey.is_some();
                let fb_reason = plan.fallback_reason_hint.map(|s| s.to_string());
                let msg = Message {
                    id: unified_mid.clone(),
                    conversation_id: conv.id.clone(),
                    sender_id: email_cfg.email.clone(),
                    sender_name: display_name,
                    body: trimmed.clone(),
                    transport: TransportKind::Email,
                    encrypted,
                    outgoing: true,
                    status: MessageStatus::Sending,
                    created_at: now,
                    attachment_name: att_name,
                    attachment_path: att_path_str,
                    attachment_size: att_size,
                    error: None,
                    fallback_reason: fb_reason.clone(),
                };
                self.storage
                    .lock()
                    .unwrap()
                    .insert_message(&msg)
                    .map_err(|e| e.to_string())?;

                let st = self.storage.clone();
                let evs = self.events.clone();
                let last_smtp = self.last_smtp_sent.clone();
                let nostr_pool = self.nostr_pool.clone();
                let att_pair = attachment_info.map(|(d, b, _)| (d, b));
                self.rt.spawn(async move {
                    Self::deliver_via_email_async(
                        st,
                        evs,
                        last_smtp,
                        nostr_pool,
                        email_cfg,
                        kp,
                        conv,
                        unified_mid,
                        trimmed,
                        email_recipients,
                        nostr_recipients,
                        att_pair,
                        now,
                        fb_reason,
                        plan.send_nostr_manifest_on_email,
                    )
                    .await;
                });

                Ok(serde_json::to_value(msg).unwrap())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_via_email_async(
        st: Arc<Mutex<Storage>>,
        evs: Arc<Mutex<VecDeque<CoreEvent>>>,
        last_smtp: Arc<Mutex<Option<Instant>>>,
        nostr_pool: Arc<Mutex<Option<NostrPool>>>,
        email_cfg: EmailConfig,
        kp: EchoKeyPair,
        conv: Conversation,
        unified_mid: String,
        body: String,
        email_recipients: Vec<String>,
        nostr_recipients: Vec<String>,
        att: Option<(ContentDescriptor, Vec<u8>)>,
        now: i64,
        fallback_reason: Option<String>,
        send_manifest: bool,
    ) {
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
                // 大附件走邮箱成功后，可选经 Nostr 发送极小加密 manifest（不含文件本体）
                if send_manifest && !nostr_recipients.is_empty() {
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
                            let gid = conv.id.strip_prefix("grp:");
                            let gtitle = if conv.kind == ConversationKind::Group {
                                Some(conv.title.as_str())
                            } else {
                                None
                            };
                            if let Ok((_, wraps)) = build_nip17_gift_wraps_ext(
                                &kp,
                                &nostr_recipients,
                                &content,
                                gid,
                                gtitle,
                                Some(&unified_mid),
                                false,
                            ) {
                                let g = nostr_pool.lock().unwrap();
                                if let Some(pool) = g.as_ref() {
                                    let _ = pool.publish_events(&wraps);
                                }
                            }
                        }
                    }
                }
                let guard = st.lock().unwrap();
                let _ = guard.record_email_thread(&mid, &conv.id, now);
                guard.update_message_status(
                    &unified_mid,
                    MessageStatus::Sent,
                    TransportKind::Email,
                    None,
                    fallback_reason.as_deref(),
                )
            }
            Err(e) => st.lock().unwrap().update_message_status(
                &unified_mid,
                MessageStatus::Failed,
                TransportKind::Email,
                Some(&e.to_string()),
                fallback_reason.as_deref(),
            ),
        };
        if let Ok(Some(m)) = updated {
            Self::push_event(&evs, CoreEvent::MessageUpdated { message: m });
        }
    }

    pub fn shutdown(&self) {
        if let Some(node) = self.p2p_node.lock().unwrap().take() {
            node.shutdown();
        }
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
    GetP2pStatus,
    SetP2pEnabled {
        enabled: bool,
    },
    ConnectP2pPeer {
        pubkey_hex: String,
    },
    CancelP2pTransfer {
        transfer_id: String,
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
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, true, true, false).unwrap(),
            TransportKind::Nostr
        );
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, true, true, true).unwrap(),
            TransportKind::Email
        );
        assert_eq!(
            decide_transport(RoutePreference::Auto, true, true, false, true, false).unwrap(),
            TransportKind::Email
        );
        assert_eq!(
            decide_transport(RoutePreference::Auto, false, true, true, true, false).unwrap(),
            TransportKind::Email
        );
        assert_eq!(
            decide_transport(RoutePreference::ForceEmail, true, true, true, true, false).unwrap(),
            TransportKind::Email
        );
    }

    #[test]
    fn content_aware_routing_matrix_enforces_p0_rules() {
        // 1. 普通文字：无现成 P2P 会话时绝不等待 P2P 超时，直接走 Nostr
        let p_text_no_sess = plan_route(
            RoutePreference::Auto,
            ContentKind::Text,
            true,
            true,
            false,
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(p_text_no_sess.primary, TransportKind::Nostr);

        // 2. 普通文字：已有可复用 P2P 直连时先走 P2P，失败降级 Nostr
        let p_text_active = plan_route(
            RoutePreference::Auto,
            ContentKind::Text,
            true,
            true,
            true,
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(p_text_active.primary, TransportKind::P2p);
        assert_eq!(p_text_active.fallback, Some(TransportKind::Nostr));

        // 3. 小内容（<= 28KB）：P2P -> Nostr 加密内嵌 -> Email
        assert_eq!(classify_content_kind(Some(12 * 1024)), ContentKind::SmallMedia);
        let p_small = plan_route(
            RoutePreference::Auto,
            ContentKind::SmallMedia,
            true,
            true,
            false,
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(p_small.primary, TransportKind::P2p);
        assert_eq!(p_small.fallback, Some(TransportKind::Nostr));
        assert!(p_small.inline_nostr_media);

        // 4. 大附件（> 28KB）：P2P -> Email，绝不进入 Nostr
        assert_eq!(classify_content_kind(Some(2 * 1024 * 1024)), ContentKind::LargeFile);
        let p_large = plan_route(
            RoutePreference::Auto,
            ContentKind::LargeFile,
            true,
            true,
            false,
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(p_large.primary, TransportKind::P2p);
        assert_eq!(p_large.fallback, Some(TransportKind::Email));
        assert!(!p_large.inline_nostr_media);

        // 5. 手动强制 Nostr 禁止大附件进入 Nostr
        let err = plan_route(
            RoutePreference::ForceNostr,
            ContentKind::LargeFile,
            true,
            true,
            true,
            true,
            true,
            true,
        )
        .unwrap_err();
        assert!(err.contains("大附件"));

        // 6. 手动强制邮箱优先级高于自动 P2P
        let p_force_mail = plan_route(
            RoutePreference::ForceEmail,
            ContentKind::Text,
            true,
            true,
            true,
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(p_force_mail.primary, TransportKind::Email);
        assert_eq!(p_force_mail.fallback, None);
    }
}
