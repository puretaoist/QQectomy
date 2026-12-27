//! 核心编排引擎：统一管理身份、SQLite 存储、P2P 直连、Nostr 主力通道、邮箱兜底通道与内容类型感知路由。
//!
//! 路由策略（`RoutePreference::Auto`）：
//! 1. 普通文字/控制消息：已有可复用 P2P 直连 → 立即走 P2P（失败自动降级 Nostr/Email）；否则直接走 Nostr，绝不等待 P2P 握手超时；全 Relay 离线或纯邮箱联系人 → 降级 Email；
//! 2. 小内容（头像/缩略图/小附件 <= 28KB）：`P2P -> Nostr 加密内嵌 -> Email`；
//! 3. 大图片/视频/普通附件（> 28KB）：`P2P -> Email`（Nostr 仅传加密 manifest/哈希，绝不传文件本体）；
//! 4. 群聊大文件：优先向当前在线成员尝试 P2P，其余邮箱成员走 Email，不在 Nostr 产生多个大事件。

use crate::accounts::{
    account_dir, load_registry, migrate_legacy_if_needed, save_registry, AccountsRegistry,
};
use crate::backup::{export_account_backup, import_account_backup, preview_account_backup};
use crate::crypto::{encode_npub, parse_pubkey, sha256_hex, EchoKeyPair};
use crate::email::{
    default_domain_for_host, fetch_new_emails, parse_mailbox, sanitize_auth_code,
    sanitize_email_address, send_email, IncomingEmail, OutgoingEmail,
};
use crate::models::{
    AccountSummary, Contact, ContentDescriptor, ContentKind, Conversation, ConversationKind,
    CoreEvent, EmailConfig, Identity, Message, MessageStatus, P2pConfig, P2pStatus,
    P2pTransferProgress, RelayStatus, RoutePreference, StorageStats, TransportKind,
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
use crate::vault::{AccountSecrets, SecretVault};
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
    root_dir: PathBuf,
    vault: SecretVault,
    registry: Arc<Mutex<AccountsRegistry>>,
    active_account_dir: Arc<Mutex<PathBuf>>,
    storage: Arc<Mutex<Storage>>,
    keys: Arc<Mutex<EchoKeyPair>>,
    secrets: Arc<Mutex<AccountSecrets>>,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_node: Arc<Mutex<Option<Arc<P2pNode>>>>,
    incoming_nostr_tx: mpsc::UnboundedSender<NostrEvent>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_p2p_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
    last_smtp_sent: Arc<Mutex<Option<Instant>>>,
}

impl EchoEngine {
    /// 打开或初始化单个账号隔离目录，返回 `(Storage, EchoKeyPair, AccountSecrets)`。
    fn open_account_store(
        vault: &SecretVault,
        acc_dir: &Path,
        fallback_kp: Option<EchoKeyPair>,
        default_display_name: &str,
    ) -> Result<(Storage, EchoKeyPair, AccountSecrets), String> {
        fs::create_dir_all(acc_dir).map_err(|e| e.to_string())?;
        let storage = Storage::open(acc_dir).map_err(|e| e.to_string())?;

        // 优先从加密保险箱读取敏感凭据；兼容极端情况下的旧 SQLite secret_hex 自动迁入保险箱并清理明文
        let mut sec = match vault
            .load_account_secrets(acc_dir)
            .map_err(|e| e.to_string())?
        {
            Some(s) if !s.secret_hex.is_empty() => s,
            _ => {
                let kp = match fallback_kp {
                    Some(k) => k,
                    None => match storage.get_meta("secret_hex").map_err(|e| e.to_string())? {
                        Some(h) => EchoKeyPair::from_secret_str(&h).map_err(|e| e.to_string())?,
                        None => EchoKeyPair::generate(),
                    },
                };
                let legacy_email = storage.load_email_config().unwrap_or_default();
                let fresh_sec = AccountSecrets {
                    secret_hex: kp.secret_hex(),
                    email_auth_code: legacy_email.auth_code.clone(),
                    ..AccountSecrets::default()
                };
                vault
                    .save_account_secrets(acc_dir, &fresh_sec)
                    .map_err(|e| e.to_string())?;
                // 清理明文敏感字段
                let _ = storage.delete_meta("secret_hex");
                if !legacy_email.auth_code.is_empty() {
                    let scrubbed = EmailConfig {
                        auth_code: String::new(),
                        ..legacy_email
                    };
                    let _ = storage.save_email_config(&scrubbed);
                }
                fresh_sec
            }
        };

        let kp = EchoKeyPair::from_secret_str(&sec.secret_hex).map_err(|e| e.to_string())?;
        if storage
            .get_meta("display_name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .is_none()
        {
            let _ = storage.set_meta("display_name", default_display_name);
        }

        // 若该账号尚无任何 Relay，自动写入默认国内直连中继
        if storage
            .list_relays()
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            for r in DEFAULT_RELAYS {
                let _ = storage.upsert_relay(r, true);
            }
        }

        // 防御性清理：若意外存在明文 secret_hex 或 email auth_code，一并迁入保险箱并清除
        if storage.get_meta("secret_hex").ok().flatten().is_some() {
            let _ = storage.delete_meta("secret_hex");
        }
        if let Ok(em) = storage.load_email_config() {
            if !em.auth_code.is_empty() {
                if sec.email_auth_code.is_empty() {
                    sec.email_auth_code = em.auth_code.clone();
                    let _ = vault.save_account_secrets(acc_dir, &sec);
                }
                let scrubbed = EmailConfig {
                    auth_code: String::new(),
                    ..em
                };
                let _ = storage.save_email_config(&scrubbed);
            }
        }

        Ok((storage, kp, sec))
    }

    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        let vault = SecretVault::open(data_dir).map_err(|e| e.to_string())?;

        // 1. 若存在老版单账号根目录数据，先备份并安全迁移到 accounts/<pubkey>/
        let mut reg = match migrate_legacy_if_needed(data_dir, &vault)? {
            Some(r) => r,
            None => load_registry(data_dir)?.unwrap_or_default(),
        };

        // 2. 全新安装或注册表为空：自动创建首个隔离账号
        let (active_dir, storage, keys, secrets) = if reg.accounts.is_empty() {
            let fresh = EchoKeyPair::generate();
            let pk = fresh.pubkey_hex();
            let acc_dir = account_dir(data_dir, &pk);
            let (st, kp, sec) = Self::open_account_store(&vault, &acc_dir, Some(fresh), "我")?;
            let now = now_unix_secs();
            reg.active_pubkey_hex = pk.clone();
            reg.upsert(AccountSummary {
                pubkey_hex: pk,
                npub: kp.npub(),
                display_name: "我".to_string(),
                local_note: String::new(),
                created_at: now,
                last_used_at: now,
            });
            save_registry(data_dir, &reg)?;
            (acc_dir, st, kp, sec)
        } else {
            let active_pk = if reg.find(&reg.active_pubkey_hex).is_some() {
                reg.active_pubkey_hex.clone()
            } else {
                let first = reg.accounts[0].pubkey_hex.clone();
                reg.active_pubkey_hex = first.clone();
                let _ = save_registry(data_dir, &reg);
                first
            };
            let dn = reg
                .find(&active_pk)
                .map(|a| a.display_name.clone())
                .unwrap_or_else(|| "我".to_string());
            let acc_dir = account_dir(data_dir, &active_pk);
            let (st, kp, sec) = Self::open_account_store(&vault, &acc_dir, None, &dn)?;
            (acc_dir, st, kp, sec)
        };

        // 限制后台工作线程为 2，严格控制移动端内存占用
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("echo-core")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;

        let storage = Arc::new(Mutex::new(storage));
        let keys = Arc::new(Mutex::new(keys));
        let secrets = Arc::new(Mutex::new(secrets));
        let registry = Arc::new(Mutex::new(reg));
        let active_account_dir = Arc::new(Mutex::new(active_dir));
        let events = Arc::new(Mutex::new(VecDeque::with_capacity(256)));
        let nostr_pool = Arc::new(Mutex::new(None));
        let p2p_node = Arc::new(Mutex::new(None));
        let (incoming_nostr_tx, incoming_nostr_rx) = mpsc::unbounded_channel();
        let (outbound_signal_tx, outbound_signal_rx) = mpsc::unbounded_channel();
        let (incoming_p2p_tx, incoming_p2p_rx) = mpsc::unbounded_channel();

        let engine = Self {
            rt,
            root_dir: data_dir.to_path_buf(),
            vault,
            registry,
            active_account_dir,
            storage,
            keys,
            secrets,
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

    fn load_hydrated_email_config(&self) -> Result<EmailConfig, String> {
        let mut cfg = self
            .storage
            .lock()
            .unwrap()
            .load_email_config()
            .map_err(|e| e.to_string())?;
        let auth = self.secrets.lock().unwrap().email_auth_code.clone();
        if !auth.is_empty() {
            cfg.auth_code = auth;
        }
        Ok(cfg)
    }

    /// 切换到另一个独立账号目录（完整停止旧连接池、换入新库与保险箱、重启 Nostr/P2P）。
    fn switch_active_account(&self, target_pubkey_hex: &str) -> Result<Identity, String> {
        let target_summary = {
            let reg = self.registry.lock().unwrap();
            reg.find(target_pubkey_hex)
                .cloned()
                .ok_or_else(|| "目标账号不存在".to_string())?
        };
        let target_dir = account_dir(&self.root_dir, target_pubkey_hex);
        let (new_st, new_kp, new_sec) =
            Self::open_account_store(&self.vault, &target_dir, None, &target_summary.display_name)?;

        // 先停止旧账号的网络连接，避免旧账号回调混入新账号存储
        if let Some(old_p2p) = self.p2p_node.lock().unwrap().take() {
            old_p2p.shutdown();
        }
        if let Some(old_pool) = self.nostr_pool.lock().unwrap().take() {
            old_pool.shutdown();
        }

        {
            *self.storage.lock().unwrap() = new_st;
            *self.keys.lock().unwrap() = new_kp.clone();
            *self.secrets.lock().unwrap() = new_sec;
            *self.active_account_dir.lock().unwrap() = target_dir.clone();
        }

        {
            let mut reg = self.registry.lock().unwrap();
            reg.active_pubkey_hex = target_pubkey_hex.to_string();
            if let Some(a) = reg
                .accounts
                .iter_mut()
                .find(|a| a.pubkey_hex == target_pubkey_hex)
            {
                a.last_used_at = now_unix_secs();
            }
            save_registry(&self.root_dir, &reg)?;
        }

        self.restart_nostr_pool();
        self.restart_p2p_node();
        Self::push_event(
            &self.events,
            CoreEvent::AccountSwitched {
                pubkey_hex: target_pubkey_hex.to_string(),
                account_dir: target_dir.to_string_lossy().to_string(),
            },
        );
        Ok(self.current_public_identity())
    }

    fn current_public_identity(&self) -> Identity {
        let kp = self.keys.lock().unwrap().clone();
        let pk = kp.pubkey_hex();
        let display_name = self
            .storage
            .lock()
            .unwrap()
            .get_meta("display_name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "我".to_string());
        let local_note = self
            .registry
            .lock()
            .unwrap()
            .find(&pk)
            .map(|a| a.local_note.clone())
            .unwrap_or_default();
        let acc_dir = self
            .active_account_dir
            .lock()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let prot = self.vault.protection_info();
        Identity {
            pubkey_hex: pk,
            npub: kp.npub(),
            display_name,
            local_note,
            account_dir: acc_dir,
            vault_mode: prot.mode,
            vault_notice: prot.notice,
            app_lock_enabled: self.vault.is_app_lock_enabled(),
        }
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
        let secrets = self.secrets.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(45));
            loop {
                iv.tick().await;
                let mut cfg = match storage.lock().unwrap().load_email_config() {
                    Ok(c) if c.enabled && !c.email.is_empty() => c,
                    _ => continue,
                };
                let auth = secrets.lock().unwrap().email_auth_code.clone();
                if auth.is_empty() {
                    continue;
                }
                cfg.auth_code = auth;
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
                    // 绝不把授权码回写明文到 SQLite
                    updated.auth_code = String::new();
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
                Ok(serde_json::to_value(self.current_public_identity()).unwrap())
            }
            CommandRequest::ExportNsec { confirm, pin } => {
                if !confirm {
                    return Err("导出私钥必须经过用户二次确认".to_string());
                }
                if self.vault.is_app_lock_enabled() {
                    let p = pin.as_deref().unwrap_or("");
                    if !self
                        .vault
                        .verify_app_lock_pin(p)
                        .map_err(|e| e.to_string())?
                    {
                        return Err("应用锁 PIN 校验失败，拒绝导出私钥".to_string());
                    }
                }
                let kp = self.keys.lock().unwrap().clone();
                Ok(json!({ "nsec": kp.nsec(), "npub": kp.npub() }))
            }
            CommandRequest::ListAccounts => {
                let reg = self.registry.lock().unwrap().clone();
                let prot = self.vault.protection_info();
                Ok(json!({
                    "active_pubkey_hex": reg.active_pubkey_hex,
                    "accounts": reg.accounts,
                    "vault_mode": prot.mode,
                    "vault_hardware_backed": prot.hardware_backed,
                    "vault_notice": prot.notice,
                    "app_lock_enabled": self.vault.is_app_lock_enabled(),
                }))
            }
            CommandRequest::CreateAccount {
                display_name,
                local_note,
            } => {
                let fresh = EchoKeyPair::generate();
                let pk = fresh.pubkey_hex();
                let dn = display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("新账号")
                    .to_string();
                let note = local_note.unwrap_or_default().trim().to_string();
                let acc_dir = account_dir(&self.root_dir, &pk);
                let _ = Self::open_account_store(&self.vault, &acc_dir, Some(fresh.clone()), &dn)?;
                let now = now_unix_secs();
                {
                    let mut reg = self.registry.lock().unwrap();
                    reg.upsert(AccountSummary {
                        pubkey_hex: pk.clone(),
                        npub: fresh.npub(),
                        display_name: dn,
                        local_note: note,
                        created_at: now,
                        last_used_at: now,
                    });
                    save_registry(&self.root_dir, &reg)?;
                }
                let id = self.switch_active_account(&pk)?;
                Ok(serde_json::to_value(id).unwrap())
            }
            CommandRequest::ImportAccount {
                nsec,
                display_name,
                local_note,
                switch_immediately,
            } => {
                // 导入已有 nsec 一律写入独立 accounts/<pubkey>/ 命名空间，绝不覆盖当前账号数据库
                let new_kp = EchoKeyPair::from_secret_str(&nsec).map_err(|e| e.to_string())?;
                let pk = new_kp.pubkey_hex();
                let dn = display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("导入账号")
                    .to_string();
                let note = local_note.unwrap_or_default().trim().to_string();
                let acc_dir = account_dir(&self.root_dir, &pk);
                let _ = Self::open_account_store(&self.vault, &acc_dir, Some(new_kp.clone()), &dn)?;
                let now = now_unix_secs();
                {
                    let mut reg = self.registry.lock().unwrap();
                    let existing_note = reg.find(&pk).map(|a| a.local_note.clone());
                    reg.upsert(AccountSummary {
                        pubkey_hex: pk.clone(),
                        npub: new_kp.npub(),
                        display_name: dn,
                        local_note: if note.is_empty() {
                            existing_note.unwrap_or_default()
                        } else {
                            note
                        },
                        created_at: now,
                        last_used_at: now,
                    });
                    save_registry(&self.root_dir, &reg)?;
                }
                if switch_immediately.unwrap_or(true) {
                    let id = self.switch_active_account(&pk)?;
                    Ok(serde_json::to_value(id).unwrap())
                } else {
                    Ok(json!({ "npub": new_kp.npub(), "pubkey_hex": pk }))
                }
            }
            CommandRequest::SwitchAccount { pubkey_hex } => {
                let id = self.switch_active_account(pubkey_hex.trim())?;
                Ok(serde_json::to_value(id).unwrap())
            }
            CommandRequest::UpdateAccountNote {
                pubkey_hex,
                local_note,
            } => {
                let mut reg = self.registry.lock().unwrap();
                let acc = reg
                    .accounts
                    .iter_mut()
                    .find(|a| a.pubkey_hex == pubkey_hex.trim())
                    .ok_or_else(|| "目标账号不存在".to_string())?;
                acc.local_note = local_note.trim().to_string();
                let updated = acc.clone();
                save_registry(&self.root_dir, &reg)?;
                Ok(serde_json::to_value(updated).unwrap())
            }
            CommandRequest::DeleteAccount {
                pubkey_hex,
                confirm_npub_prefix,
            } => {
                let pk = pubkey_hex.trim().to_string();
                let target = {
                    let reg = self.registry.lock().unwrap();
                    reg.find(&pk)
                        .cloned()
                        .ok_or_else(|| "目标账号不存在".to_string())?
                };
                let confirm = confirm_npub_prefix.trim();
                let required_prefix: String = target.npub.chars().take(12).collect();
                if confirm.len() < 12 || !target.npub.starts_with(confirm) {
                    return Err(format!(
                        "确认标识不匹配：请输入该账号 npub 前缀（至少 12 位，如 {required_prefix}）"
                    ));
                }

                let deleting_active = {
                    let reg = self.registry.lock().unwrap();
                    reg.active_pubkey_hex == pk
                };

                // 若删除当前活跃账号，先切换到其余账号或新建一个空白账号，释放 SQLite 文件句柄后再删目录
                if deleting_active {
                    let next_pk = {
                        let reg = self.registry.lock().unwrap();
                        reg.accounts
                            .iter()
                            .find(|a| a.pubkey_hex != pk)
                            .map(|a| a.pubkey_hex.clone())
                    };
                    if let Some(other) = next_pk {
                        self.switch_active_account(&other)?;
                    } else {
                        let fresh = EchoKeyPair::generate();
                        let fpk = fresh.pubkey_hex();
                        let fdir = account_dir(&self.root_dir, &fpk);
                        let _ = Self::open_account_store(&self.vault, &fdir, Some(fresh.clone()), "我")?;
                        let now = now_unix_secs();
                        {
                            let mut reg = self.registry.lock().unwrap();
                            reg.upsert(AccountSummary {
                                pubkey_hex: fpk.clone(),
                                npub: fresh.npub(),
                                display_name: "我".to_string(),
                                local_note: String::new(),
                                created_at: now,
                                last_used_at: now,
                            });
                            save_registry(&self.root_dir, &reg)?;
                        }
                        self.switch_active_account(&fpk)?;
                    }
                }

                {
                    let mut reg = self.registry.lock().unwrap();
                    reg.remove(&pk);
                    save_registry(&self.root_dir, &reg)?;
                }
                let del_dir = account_dir(&self.root_dir, &pk);
                let _ = fs::remove_dir_all(&del_dir);
                Ok(json!({ "deleted": pk, "active_identity": self.current_public_identity() }))
            }
            CommandRequest::SetAppLockPin { pin } => {
                self.vault.set_app_lock_pin(&pin).map_err(|e| e.to_string())?;
                Ok(json!({ "app_lock_enabled": true }))
            }
            CommandRequest::ClearAppLockPin { current_pin } => {
                self.vault
                    .clear_app_lock_pin(&current_pin)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "app_lock_enabled": false }))
            }
            CommandRequest::VerifyAppLockPin { pin } => {
                let ok = self
                    .vault
                    .verify_app_lock_pin(&pin)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "verified": ok }))
            }
            CommandRequest::ExportAccountBackup {
                passphrase,
                include_media,
                out_path,
            } => {
                let kp = self.keys.lock().unwrap().clone();
                let sec = self.secrets.lock().unwrap().clone();
                let acc_dir = self.active_account_dir.lock().unwrap().clone();
                let id = self.current_public_identity();
                let target_path = match out_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(p) => PathBuf::from(p),
                    None => {
                        let short: String = id.npub.chars().take(12).collect();
                        self.root_dir
                            .join("backups")
                            .join(format!("qqectomy_{short}_{}.qqebackup", now_unix_secs()))
                    }
                };
                let st = self.storage.lock().unwrap();
                let preview = export_account_backup(
                    &acc_dir,
                    &st,
                    &sec,
                    &kp,
                    &id.display_name,
                    &id.local_note,
                    include_media.unwrap_or(true),
                    &passphrase,
                    &target_path,
                )
                .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(preview).unwrap())
            }
            CommandRequest::PreviewAccountBackup { file_path } => {
                let reg = self.registry.lock().unwrap();
                let preview = preview_account_backup(Path::new(file_path.trim()), &reg)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(preview).unwrap())
            }
            CommandRequest::ImportAccountBackup {
                file_path,
                passphrase,
                overwrite_existing,
                switch_immediately,
            } => {
                let summary = {
                    let mut reg = self.registry.lock().unwrap();
                    import_account_backup(
                        &self.root_dir,
                        &self.vault,
                        &mut reg,
                        Path::new(file_path.trim()),
                        &passphrase,
                        overwrite_existing.unwrap_or(false),
                    )
                    .map_err(|e| e.to_string())?
                };
                if switch_immediately.unwrap_or(true) {
                    let id = self.switch_active_account(&summary.pubkey_hex)?;
                    Ok(serde_json::to_value(id).unwrap())
                } else {
                    Ok(serde_json::to_value(summary).unwrap())
                }
            }
            CommandRequest::ImportNsec { nsec } => {
                // 兼容旧调用：重定向为独立账号导入并切换，绝不覆盖当前数据库
                self.dispatch(CommandRequest::ImportAccount {
                    nsec,
                    display_name: None,
                    local_note: None,
                    switch_immediately: Some(true),
                })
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
                let pk = self.keys.lock().unwrap().pubkey_hex();
                {
                    let mut reg = self.registry.lock().unwrap();
                    if let Some(a) = reg.accounts.iter_mut().find(|a| a.pubkey_hex == pk) {
                        a.display_name = n.to_string();
                    }
                    let _ = save_registry(&self.root_dir, &reg);
                }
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
                let cfg = self.load_hydrated_email_config()?;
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
                // 授权码只写入加密保险箱，SQLite 中存空字符串防止明文落盘
                {
                    let mut sec = self.secrets.lock().unwrap();
                    sec.email_auth_code = config.auth_code.clone();
                    let acc_dir = self.active_account_dir.lock().unwrap().clone();
                    self.vault
                        .save_account_secrets(&acc_dir, &sec)
                        .map_err(|e| e.to_string())?;
                }
                let scrubbed = EmailConfig {
                    auth_code: String::new(),
                    ..config.clone()
                };
                self.storage
                    .lock()
                    .unwrap()
                    .save_email_config(&scrubbed)
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(config).unwrap())
            }
            CommandRequest::SyncEmailNow => {
                let cfg = self.load_hydrated_email_config()?;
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
            let mut cfg = st.load_email_config().map_err(|e| e.to_string())?;
            let auth = self.secrets.lock().unwrap().email_auth_code.clone();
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
    ExportNsec {
        confirm: bool,
        pin: Option<String>,
    },
    ListAccounts,
    CreateAccount {
        display_name: Option<String>,
        local_note: Option<String>,
    },
    ImportAccount {
        nsec: String,
        display_name: Option<String>,
        local_note: Option<String>,
        switch_immediately: Option<bool>,
    },
    SwitchAccount {
        pubkey_hex: String,
    },
    UpdateAccountNote {
        pubkey_hex: String,
        local_note: String,
    },
    DeleteAccount {
        pubkey_hex: String,
        confirm_npub_prefix: String,
    },
    SetAppLockPin {
        pin: String,
    },
    ClearAppLockPin {
        current_pin: String,
    },
    VerifyAppLockPin {
        pin: String,
    },
    ExportAccountBackup {
        passphrase: String,
        include_media: Option<bool>,
        out_path: Option<String>,
    },
    PreviewAccountBackup {
        file_path: String,
    },
    ImportAccountBackup {
        file_path: String,
        passphrase: String,
        overwrite_existing: Option<bool>,
        switch_immediately: Option<bool>,
    },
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

    #[test]
    fn multi_account_isolation_and_no_nsec_in_get_identity() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("qqectomy_eng_multi_{nanos}"));
        let eng = EchoEngine::open(&root).unwrap();

        // 1. get_identity 不得返回 nsec
        let id_resp = eng.handle_command(r#"{"cmd":"get_identity"}"#);
        assert_eq!(id_resp["ok"], true);
        assert!(id_resp["data"].get("nsec").is_none());
        let pk_a = id_resp["data"]["pubkey_hex"].as_str().unwrap().to_string();

        // 2. 显式导出必须 confirm=true
        assert_eq!(
            eng.handle_command(r#"{"cmd":"export_nsec","confirm":false}"#)["ok"],
            false
        );
        let exp = eng.handle_command(r#"{"cmd":"export_nsec","confirm":true}"#);
        assert_eq!(exp["ok"], true);
        assert!(exp["data"]["nsec"].as_str().unwrap().starts_with("nsec1"));

        // 3. 在账号 A 中创建联系人与设置昵称
        let _ = eng.handle_command(r#"{"cmd":"set_display_name","name":"账号A"}"#);
        let _ = eng.handle_command(&format!(
            r#"{{"cmd":"upsert_direct_chat","name":"好友A","npub_or_hex":"{}"}}"#,
            "aa".repeat(32)
        ));
        assert_eq!(
            eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 4. 新建账号 B 并自动切换：账号 A 的联系人、昵称完全隔离
        let create_b = eng.handle_command(
            r#"{"cmd":"create_account","display_name":"账号B","local_note":"备用号"}"#,
        );
        assert_eq!(create_b["ok"], true);
        let pk_b = create_b["data"]["pubkey_hex"].as_str().unwrap().to_string();
        assert_ne!(pk_a, pk_b);
        assert_eq!(create_b["data"]["display_name"], "账号B");
        assert_eq!(
            eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // 5. 切回账号 A：原联系人与昵称完整恢复
        let sw = eng.handle_command(&format!(
            r#"{{"cmd":"switch_account","pubkey_hex":"{pk_a}"}}"#
        ));
        assert_eq!(sw["ok"], true);
        assert_eq!(sw["data"]["display_name"], "账号A");
        assert_eq!(
            eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        eng.shutdown();
        let _ = fs::remove_dir_all(&root);
    }
}
