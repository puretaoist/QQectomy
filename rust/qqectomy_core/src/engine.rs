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
use crate::social::{
    normalize_group_members, random_group_id, sign_group_invite, sign_group_update,
    sign_group_update_with_avatar,
    sign_profile_update, sign_profile_update_with_avatar, valid_avatar_sha256,
    valid_group_state_members, validate_avatar_png, verify_group_state_sig_with_avatar,
    verify_profile_update, SocialControl, AVATAR_MAX_BYTES, AVATAR_MIME_PNG,
    SOCIAL_CTRL_PREFIX,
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
        let (display_name, avatar_sha256, avatar_path) = {
            let st = self.storage.lock().unwrap();
            let display_name = st
                .get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_string());
            let avatar_sha256 = st
                .get_meta("avatar_sha256")
                .ok()
                .flatten()
                .filter(|s| valid_avatar_sha256(s));
            let avatar_path = avatar_sha256
                .as_deref()
                .and_then(|sha| st.find_media_by_sha256(sha).ok().flatten())
                .map(|p| p.to_string_lossy().to_string());
            (display_name, avatar_sha256, avatar_path)
        };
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
            avatar_sha256,
            avatar_path,
        }
    }

    /// 读取本账号当前头像元数据与压缩字节，供新联系人引导和头像更新使用。
    fn own_avatar_payload(&self) -> (Option<String>, Option<String>, Option<u64>, Option<String>) {
        let st = self.storage.lock().unwrap();
        Self::own_avatar_payload_from_storage(&st)
    }

    fn own_avatar_payload_from_storage(
        storage: &Storage,
    ) -> (Option<String>, Option<String>, Option<u64>, Option<String>) {
        let Some(sha) = storage
            .get_meta("avatar_sha256")
            .ok()
            .flatten()
            .filter(|s| valid_avatar_sha256(s))
        else {
            return (None, None, None, None);
        };
        let bytes = storage
            .find_media_by_sha256(&sha)
            .ok()
            .flatten()
            .and_then(|p| fs::read(p).ok())
            .filter(|bytes| {
                sha256_hex(bytes).as_str() == sha.as_str()
                    && validate_avatar_png(bytes).is_ok()
            });
        let size = bytes
            .as_ref()
            .map(|b| b.len() as u64)
            .or_else(|| {
                storage
                    .get_meta("avatar_size")
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<u64>().ok())
            });
        (
            Some(sha),
            Some(AVATAR_MIME_PNG.to_string()),
            size,
            bytes.map(|b| B64.encode(b)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn broadcast_profile_update(
        &self,
        kp: &EchoKeyPair,
        version: i64,
        display_name: String,
        avatar_sha256: Option<String>,
        avatar_mime: Option<String>,
        avatar_size: Option<u64>,
        avatar_data_b64: Option<String>,
    ) {
        let targets: Vec<String> = self
            .storage
            .lock()
            .unwrap()
            .list_contacts()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.trust_state != "blocked")
            .filter_map(|c| c.pubkey_hex)
            .collect();
        if let Ok(ctrl) = sign_profile_update_with_avatar(
            kp,
            version,
            display_name,
            avatar_sha256,
            avatar_mime,
            avatar_size,
            avatar_data_b64,
            now_unix_secs(),
        ) {
            self.send_social_control(&targets, &ctrl);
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

                // 1.5 无服务器社交控制协议（好友邀请/资料更新/签名群控）
                if let Some(raw_ctrl) = dec.content.strip_prefix(SOCIAL_CTRL_PREFIX) {
                    if !outgoing {
                        if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                            Self::handle_social_control(
                                &storage,
                                &events,
                                &my_pk,
                                &dec.sender_pubkey,
                                ctrl,
                            );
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
                    if !outgoing
                        && st
                            .is_blocked_sender(Some(&dec.sender_pubkey), None)
                            .unwrap_or(false)
                    {
                        continue;
                    }

                    // 群消息严格成员鉴权：不得凭任意 echo-group 标签自动加入未知群，非有效成员消息直接丢弃
                    if conv_kind == ConversationKind::Group && !outgoing {
                        match st.get_conversation(&conv_id).ok().flatten() {
                            Some(ref g)
                                if g.request_state == "accepted"
                                    && !g.left_or_removed
                                    && g.members.iter().any(|m| m == &dec.sender_pubkey) => {}
                            _ => continue,
                        }
                    }
                    if conv_kind == ConversationKind::Direct && !outgoing {
                        if let Some(ref ex) = st.get_conversation(&conv_id).ok().flatten() {
                            if ex.request_state == "rejected" {
                                continue;
                            }
                        }
                    }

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
                        let known = peer_pk
                            .as_deref()
                            .and_then(|ppk| st.find_contact_by_pubkey(ppk).ok().flatten());
                        let resolved_title = known
                            .as_ref()
                            .map(|c| c.name.clone())
                            .unwrap_or(title);
                        // 陌生人首次私聊进入「消息请求」，不直接混入主会话
                        let req_state = if outgoing || known.is_some() {
                            "accepted".to_string()
                        } else {
                            "pending_in".to_string()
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
                            request_state: req_state,
                            group_owner: None,
                            group_version: 1,
                            left_or_removed: false,
                            muted: false,
                            avatar_sha256: None,
                            avatar_path: None,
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

    fn send_social_control(&self, recipients: &[String], ctrl: &SocialControl) {
        if recipients.is_empty() {
            return;
        }
        let Ok(js) = serde_json::to_string(ctrl) else {
            return;
        };
        let content = Arc::new(format!("{SOCIAL_CTRL_PREFIX}{js}"));
        let recipients = recipients.to_vec();
        let kp = self.keys.lock().unwrap().clone();
        let nostr_pool = self.nostr_pool.clone();
        let p2p_node = self.p2p_node.lock().unwrap().clone();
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
            if let Ok((_, wraps)) = build_nip17_gift_wraps_ext(
                &kp,
                &nostr_targets,
                content.as_str(),
                None,
                None,
                None,
                false,
            ) {
                if let Some(pool) = nostr_pool.lock().unwrap().as_ref() {
                    let _ = pool.publish_events(&wraps);
                }
            }
        });
    }

    fn p2p_social_chat(peer_pk: &str, content: &str) -> P2pChatText {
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

    /// 头像按需拉取只使用已有 P2P 直连，不向 Relay 或邮箱扩散。
    fn send_p2p_social_control(&self, peer_pk: &str, ctrl: &SocialControl) -> bool {
        let Ok(js) = serde_json::to_string(ctrl) else {
            return false;
        };
        let Some(node) = self.p2p_node.lock().unwrap().clone() else {
            return false;
        };
        if !node.has_active_session(peer_pk) {
            return false;
        }
        let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
        let peer = peer_pk.to_string();
        let chat = Self::p2p_social_chat(&peer, &content);
        self.rt.spawn(async move {
            let _ = node.send_text(peer, chat).await;
        });
        true
    }

    /// 校验并落盘对方头像；校验失败保留旧头像或首字占位，不阻断资料文本更新。
    #[allow(clippy::too_many_arguments)]
    fn resolve_contact_avatar(
        storage: &Storage,
        current: Option<&str>,
        avatar_sha256: Option<&str>,
        avatar_mime: Option<&str>,
        avatar_size: Option<u64>,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let Some(raw_sha) = avatar_sha256 else {
            return current.map(str::to_string);
        };
        let sha = raw_sha.trim();
        if sha.is_empty() {
            return None;
        }
        if !valid_avatar_sha256(sha) {
            return current.map(str::to_string);
        }
        if avatar_mime.is_some_and(|mime| mime != AVATAR_MIME_PNG) {
            return current.map(str::to_string);
        }
        if avatar_size.is_some_and(|size| size == 0 || size > AVATAR_MAX_BYTES as u64) {
            return current.map(str::to_string);
        }
        let max_b64_len = AVATAR_MAX_BYTES.div_ceil(3) * 4;
        if avatar_data_b64.is_some_and(|raw| raw.len() > max_b64_len) {
            return current.map(str::to_string);
        }
        let mut usable = storage
            .find_media_by_sha256(sha)
            .ok()
            .flatten()
            .and_then(|path| fs::read(path).ok())
            .is_some_and(|bytes| {
                sha256_hex(&bytes).as_str() == sha && validate_avatar_png(&bytes).is_ok()
            });
        if let Some(raw_data) = avatar_data_b64 {
            if let Ok(bytes) = B64.decode(raw_data) {
                let size_ok = avatar_size
                    .map(|size| size as usize == bytes.len())
                    .unwrap_or(true);
                if size_ok
                    && sha256_hex(&bytes).as_str() == sha
                    && validate_avatar_png(&bytes).is_ok()
                    && storage
                        .store_media_blob("avatar.png", &bytes, now)
                        .is_ok()
                {
                    usable = true;
                }
            }
        }
        if usable {
            let _ = storage.touch_media_blob(sha, now);
            Some(sha.to_string())
        } else if avatar_data_b64.is_none() {
            // 签名资料已声明新哈希但未携带字节时保留目标哈希，供 UI 通过 P2P 按需拉取。
            Some(sha.to_string())
        } else {
            current.map(str::to_string)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_contact_avatar(
        storage: &Storage,
        contact: &mut Contact,
        avatar_sha256: Option<&str>,
        avatar_mime: Option<&str>,
        avatar_size: Option<u64>,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) {
        contact.avatar_sha256 = Self::resolve_contact_avatar(
            storage,
            contact.avatar_sha256.as_deref(),
            avatar_sha256,
            avatar_mime,
            avatar_size,
            avatar_data_b64,
            now,
        );
        contact.avatar_path = contact
            .avatar_sha256
            .as_deref()
            .and_then(|sha| storage.find_media_by_sha256(sha).ok().flatten())
            .map(|p| p.to_string_lossy().to_string());
    }

    fn apply_group_avatar(
        storage: &Storage,
        conv: &mut Conversation,
        avatar_sha256: Option<&str>,
        avatar_mime: Option<&str>,
        avatar_size: Option<u64>,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let old_sha = conv.avatar_sha256.clone();
        conv.avatar_sha256 = Self::resolve_contact_avatar(
            storage,
            conv.avatar_sha256.as_deref(),
            avatar_sha256,
            avatar_mime,
            avatar_size,
            avatar_data_b64,
            now,
        );
        conv.avatar_path = conv
            .avatar_sha256
            .as_deref()
            .and_then(|sha| storage.find_media_by_sha256(sha).ok().flatten())
            .map(|p| p.to_string_lossy().to_string());
        // 仅已接受且仍有效的群固定头像；陌生群邀请的头像不固定，避免被恶意邀请占满缓存
        if conv.request_state == "accepted" && !conv.left_or_removed {
            if let Some(ref sha) = conv.avatar_sha256 {
                if conv.avatar_path.is_some() {
                    let _ = storage.set_media_pinned(sha, true, now);
                }
            }
        }
        old_sha
    }

    fn release_avatar_pin_if_unused(
        storage: &Storage,
        sha256: Option<&str>,
        exclude_conversation_id: Option<&str>,
        now: i64,
    ) {
        let Some(sha) = sha256.filter(|sha| valid_avatar_sha256(sha)) else {
            return;
        };
        let own_refs = storage
            .get_meta("avatar_sha256")
            .ok()
            .flatten()
            .is_some_and(|own| own == sha);
        let group_refs = storage
            .list_conversations()
            .ok()
            .is_some_and(|list| {
                list.iter().any(|c| {
                    exclude_conversation_id != Some(c.id.as_str())
                        && c.avatar_sha256.as_deref() == Some(sha)
                })
            });
        if !own_refs && !group_refs {
            let _ = storage.set_media_pinned(sha, false, now);
            let _ = storage.prune_media_to_quota();
        }
    }

    /// 仅向双向联系人或同群成员返回请求方已知哈希对应的当前头像，避免枚举和放大滥用。
    fn avatar_response_for_request(
        storage: &Storage,
        my_pk: &str,
        requester_pk: &str,
        requested_sha256: &str,
        group_id: Option<&str>,
    ) -> Option<SocialControl> {
        if !valid_avatar_sha256(requested_sha256)
            || storage
                .is_blocked_sender(Some(requester_pk), None)
                .unwrap_or(false)
        {
            return None;
        }
        let is_mutual_contact = storage
            .find_contact_by_pubkey(requester_pk)
            .ok()
            .flatten()
            .is_some_and(|c| c.trust_state == "mutual");
        let shares_group = storage
            .list_conversations()
            .ok()
            .is_some_and(|list| {
                list.into_iter().any(|conv| {
                    conv.kind == ConversationKind::Group
                        && conv.request_state == "accepted"
                        && !conv.left_or_removed
                        && conv.members.iter().any(|m| m == my_pk)
                        && conv.members.iter().any(|m| m == requester_pk)
                })
            });
        if !is_mutual_contact && !shares_group {
            return None;
        }
        if let Some(gid) = group_id {
            let conv = storage
                .get_conversation(&format!("grp:{gid}"))
                .ok()
                .flatten()?;
            if conv.kind != ConversationKind::Group
                || conv.group_owner.as_deref() != Some(my_pk)
                || conv.request_state != "accepted"
                || conv.left_or_removed
                || conv.avatar_sha256.as_deref() != Some(requested_sha256)
                || !conv.members.iter().any(|m| m == requester_pk)
            {
                return None;
            }
            let path = storage
                .find_media_by_sha256(requested_sha256)
                .ok()
                .flatten()?;
            let bytes = fs::read(path).ok()?;
            if sha256_hex(&bytes).as_str() != requested_sha256
                || validate_avatar_png(&bytes).is_err()
            {
                return None;
            }
            return Some(SocialControl::AvatarResponse {
                sha256: requested_sha256.to_string(),
                avatar_mime: AVATAR_MIME_PNG.to_string(),
                avatar_size: bytes.len() as u64,
                avatar_data_b64: B64.encode(&bytes),
                group_id: Some(gid.to_string()),
                ts: now_unix_secs(),
            });
        }
        let (own_sha256, avatar_mime, avatar_size, avatar_data_b64) =
            Self::own_avatar_payload_from_storage(storage);
        if own_sha256.as_deref() != Some(requested_sha256) {
            return None;
        }
        Some(SocialControl::AvatarResponse {
            sha256: requested_sha256.to_string(),
            avatar_mime: avatar_mime?,
            avatar_size: avatar_size?,
            avatar_data_b64: avatar_data_b64?,
            group_id: None,
            ts: now_unix_secs(),
        })
    }

    fn handle_social_control(
        storage: &Arc<Mutex<Storage>>,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        my_pk: &str,
        sender_pk: &str,
        ctrl: SocialControl,
    ) {
        let st = storage.lock().unwrap();
        if st.is_blocked_sender(Some(sender_pk), None).unwrap_or(false) {
            return;
        }
        let now = now_unix_secs();
        match ctrl {
            SocialControl::FriendInvite {
                display_name,
                email_claim,
                avatar_sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                ts,
            } => {
                let conv_id = format!("dm:{sender_pk}");
                let existing_contact = st.find_contact_by_pubkey(sender_pk).ok().flatten();
                let existing_conv = st.get_conversation(&conv_id).ok().flatten();
                if let Some(mut c) = existing_contact {
                    Self::apply_contact_avatar(
                        &st,
                        &mut c,
                        avatar_sha256.as_deref(),
                        avatar_mime.as_deref(),
                        avatar_size,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                    if c.profile_version == 0 && !display_name.trim().is_empty() {
                        c.public_name = display_name.trim().to_string();
                    }
                    // 对方主动经 E2EE 通道声明的邮箱可作为未验证补充（双方互相确认后才标 verified）
                    if c.email.is_none() {
                        c.email = email_claim.clone();
                    }
                    let became_mutual = c.trust_state == "invited";
                    if became_mutual {
                        c.trust_state = "mutual".to_string();
                    }
                    c.updated_at = ts.max(now);
                    let _ = st.upsert_contact(&c);
                    Self::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                    if became_mutual {
                        if let Some(mut conv) = existing_conv {
                            conv.request_state = "accepted".to_string();
                            if c.local_alias.is_empty() && !c.public_name.is_empty() {
                                conv.title = c.public_name.clone();
                            }
                            conv.last_time = ts.max(conv.last_time);
                            let _ = st.upsert_conversation(&conv);
                            Self::push_event(
                                events,
                                CoreEvent::ConversationUpdated { conversation: conv },
                            );
                        }
                    }
                } else {
                    let pending_avatar = Self::resolve_contact_avatar(
                        &st,
                        None,
                        avatar_sha256.as_deref(),
                        avatar_mime.as_deref(),
                        avatar_size,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                    let pending_key = format!("pending_avatar_sha:{sender_pk}");
                    if let Some(ref sha) = pending_avatar {
                        let _ = st.set_meta(&pending_key, sha);
                    } else {
                        let _ = st.delete_meta(&pending_key);
                    }
                    if let Some(mut conv) = existing_conv {
                        if conv.request_state == "pending_in" {
                            if !display_name.trim().is_empty() {
                                conv.title = display_name.trim().to_string();
                            }
                            if conv.peer_email.is_none() {
                                conv.peer_email = email_claim;
                            }
                            conv.last_message = "请求添加你为好友".to_string();
                            if conv.unread_count < 1 {
                                conv.unread_count = 1;
                            }
                            conv.last_time = ts.max(conv.last_time);
                            let _ = st.upsert_conversation(&conv);
                            Self::push_event(
                                events,
                                CoreEvent::ConversationUpdated { conversation: conv },
                            );
                        }
                    } else {
                        let title = if display_name.trim().is_empty() {
                            format!("{}…", &sender_pk[..8.min(sender_pk.len())])
                        } else {
                            display_name.trim().to_string()
                        };
                        let conv = Conversation {
                            id: conv_id.clone(),
                            kind: ConversationKind::Direct,
                            title,
                            peer_pubkey: Some(sender_pk.to_string()),
                            peer_email: email_claim,
                            members: vec![],
                            last_message: "请求添加你为好友".to_string(),
                            last_time: ts.max(now),
                            unread_count: 1,
                            preferred_route: RoutePreference::Auto,
                            request_state: "pending_in".to_string(),
                            group_owner: None,
                            group_version: 1,
                            left_or_removed: false,
                            muted: false,
                            avatar_sha256: None,
                            avatar_path: None,
                        };
                        let _ = st.upsert_conversation(&conv);
                        Self::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
            SocialControl::FriendAccept {
                display_name,
                email_claim,
                avatar_sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                ts,
            } => {
                if let Some(mut c) = st.find_contact_by_pubkey(sender_pk).ok().flatten() {
                    Self::apply_contact_avatar(
                        &st,
                        &mut c,
                        avatar_sha256.as_deref(),
                        avatar_mime.as_deref(),
                        avatar_size,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                    c.trust_state = "mutual".to_string();
                    if c.profile_version == 0 && !display_name.trim().is_empty() {
                        c.public_name = display_name.trim().to_string();
                    }
                    if let Some(ref em) = email_claim {
                        if c.email.as_deref() == Some(em.as_str()) {
                            c.email_verified = true;
                        } else if c.email.is_none() {
                            c.email = Some(em.clone());
                            c.email_verified = true;
                        }
                    }
                    c.updated_at = ts.max(now);
                    let _ = st.upsert_contact(&c);
                    Self::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                    // 仅当用户未手改本地备注时，同步刷新会话标题
                    if c.local_alias.is_empty() && !c.public_name.is_empty() {
                        if let Some(mut conv) = st.get_conversation(&c.id).ok().flatten() {
                            conv.title = c.public_name.clone();
                            let _ = st.upsert_conversation(&conv);
                            Self::push_event(
                                events,
                                CoreEvent::ConversationUpdated { conversation: conv },
                            );
                        }
                    }
                }
            }
            SocialControl::ProfileUpdate {
                version,
                display_name,
                avatar_sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                ts,
                sig_hex,
            } => {
                if !verify_profile_update(
                    sender_pk,
                    version,
                    &display_name,
                    avatar_sha256.as_deref(),
                    ts,
                    &sig_hex,
                ) {
                    return;
                }
                if let Some(mut c) = st.find_contact_by_pubkey(sender_pk).ok().flatten() {
                    if version <= c.profile_version {
                        return; // 拒绝旧版本资料回滚
                    }
                    c.profile_version = version;
                    if !display_name.trim().is_empty() {
                        c.public_name = display_name.trim().to_string();
                    }
                    Self::apply_contact_avatar(
                        &st,
                        &mut c,
                        avatar_sha256.as_deref(),
                        avatar_mime.as_deref(),
                        avatar_size,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                    c.updated_at = ts.max(now);
                    // upsert_contact 保证永不覆盖用户手改的 local_alias
                    let _ = st.upsert_contact(&c);
                    Self::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                    if c.local_alias.is_empty() && !c.public_name.is_empty() {
                        if let Some(mut conv) = st.get_conversation(&c.id).ok().flatten() {
                            conv.title = c.public_name.clone();
                            let _ = st.upsert_conversation(&conv);
                            Self::push_event(
                                events,
                                CoreEvent::ConversationUpdated { conversation: conv },
                            );
                        }
                    }
                }
            }
            SocialControl::AvatarRequest { .. } => {
                // 请求只能经本端 P2P 消费者按访问控制规则应答，Nostr/邮箱路径直接忽略。
            }
            SocialControl::AvatarResponse {
                sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                group_id,
                ts,
            } => {
                if let Some(gid) = group_id {
                    if let Some(mut conv) = st
                        .get_conversation(&format!("grp:{gid}"))
                        .ok()
                        .flatten()
                    {
                        if conv.kind != ConversationKind::Group
                            || conv.group_owner.as_deref() != Some(sender_pk)
                            || conv.request_state != "accepted"
                            || conv.left_or_removed
                            || conv.avatar_sha256.as_deref() != Some(sha256.as_str())
                        {
                            return;
                        }
                        let old_avatar = Self::apply_group_avatar(
                            &st,
                            &mut conv,
                            Some(sha256.as_str()),
                            Some(avatar_mime.as_str()),
                            Some(avatar_size),
                            Some(avatar_data_b64.as_str()),
                            ts.max(now),
                        );
                        if conv.avatar_path.is_none() {
                            return;
                        }
                        let _ = st.upsert_conversation(&conv);
                        Self::release_avatar_pin_if_unused(
                            &st,
                            old_avatar.as_deref(),
                            None,
                            now,
                        );
                        Self::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                    return;
                }
                if let Some(mut c) = st.find_contact_by_pubkey(sender_pk).ok().flatten() {
                    if c.avatar_sha256.as_deref() != Some(sha256.as_str()) {
                        return;
                    }
                    Self::apply_contact_avatar(
                        &st,
                        &mut c,
                        Some(sha256.as_str()),
                        Some(avatar_mime.as_str()),
                        Some(avatar_size),
                        Some(avatar_data_b64.as_str()),
                        ts.max(now),
                    );
                    let _ = st.upsert_contact(&c);
                    Self::push_event(events, CoreEvent::ContactUpdated { contact: c });
                }
            }
            SocialControl::GroupInvite {
                group_id,
                title,
                owner_pubkey,
                members,
                version,
                avatar_sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                ts,
                sig_hex,
            } => {
                if !verify_group_state_sig_with_avatar(
                    sender_pk,
                    &group_id,
                    &title,
                    &owner_pubkey,
                    &members,
                    version,
                    false,
                    avatar_sha256.as_deref(),
                    ts,
                    &sig_hex,
                ) {
                    return;
                }
                if !valid_group_state_members(&owner_pubkey, &members, false) {
                    return;
                }
                if !members.iter().any(|m| m == my_pk) {
                    return;
                }
                let conv_id = format!("grp:{group_id}");
                let existing = st.get_conversation(&conv_id).ok().flatten();
                if let Some(ref ex) = existing {
                    if ex
                        .group_owner
                        .as_deref()
                        .is_some_and(|owner| owner != owner_pubkey.as_str())
                    {
                        return;
                    }
                    if version <= ex.group_version {
                        return;
                    }
                }
                let (req_state, unread_count, last_message, left_or_removed) =
                    match existing.as_ref() {
                        Some(c)
                            if c.left_or_removed
                                || c.request_state == "rejected" =>
                        {
                            (
                                "pending_in".to_string(),
                                1,
                                "邀请你重新加入加密小群".to_string(),
                                false,
                            )
                        }
                        Some(c) => (
                            c.request_state.clone(),
                            c.unread_count,
                            c.last_message.clone(),
                            c.left_or_removed,
                        ),
                        None => (
                            "pending_in".to_string(),
                            1,
                            "邀请你加入加密小群".to_string(),
                            false,
                        ),
                    };
                let mut conv = Conversation {
                    id: conv_id,
                    kind: ConversationKind::Group,
                    title,
                    peer_pubkey: None,
                    peer_email: None,
                    members,
                    last_message,
                    last_time: ts.max(now),
                    unread_count,
                    preferred_route: existing
                        .as_ref()
                        .map(|c| c.preferred_route)
                        .unwrap_or(RoutePreference::Auto),
                    request_state: req_state,
                    group_owner: Some(owner_pubkey),
                    group_version: version,
                    left_or_removed,
                    muted: existing.as_ref().map(|c| c.muted).unwrap_or(false),
                    avatar_sha256: existing
                        .as_ref()
                        .and_then(|c| c.avatar_sha256.clone()),
                    avatar_path: existing.as_ref().and_then(|c| c.avatar_path.clone()),
                };
                let old_avatar = Self::apply_group_avatar(
                    &st,
                    &mut conv,
                    avatar_sha256.as_deref(),
                    avatar_mime.as_deref(),
                    avatar_size,
                    avatar_data_b64.as_deref(),
                    now,
                );
                let _ = st.upsert_conversation(&conv);
                Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
                Self::push_event(events, CoreEvent::ConversationUpdated { conversation: conv });
            }
            SocialControl::GroupUpdate {
                group_id,
                title,
                owner_pubkey,
                members,
                version,
                disbanded,
                avatar_sha256,
                avatar_mime,
                avatar_size,
                avatar_data_b64,
                ts,
                sig_hex,
            } => {
                if !verify_group_state_sig_with_avatar(
                    sender_pk,
                    &group_id,
                    &title,
                    &owner_pubkey,
                    &members,
                    version,
                    disbanded,
                    avatar_sha256.as_deref(),
                    ts,
                    &sig_hex,
                ) {
                    return;
                }
                if !valid_group_state_members(&owner_pubkey, &members, disbanded) {
                    return;
                }
                let conv_id = format!("grp:{group_id}");
                let Some(mut conv) = st.get_conversation(&conv_id).ok().flatten() else {
                    if disbanded || !members.iter().any(|m| m == my_pk) {
                        return;
                    }
                    let mut invited = Conversation {
                        id: conv_id,
                        kind: ConversationKind::Group,
                        title,
                        peer_pubkey: None,
                        peer_email: None,
                        members,
                        last_message: "邀请你加入加密小群".to_string(),
                        last_time: ts.max(now),
                        unread_count: 1,
                        preferred_route: RoutePreference::Auto,
                        request_state: "pending_in".to_string(),
                        group_owner: Some(owner_pubkey),
                        group_version: version,
                        left_or_removed: false,
                        muted: false,
                        avatar_sha256: None,
                        avatar_path: None,
                    };
                    let _ = Self::apply_group_avatar(
                        &st,
                        &mut invited,
                        avatar_sha256.as_deref(),
                        avatar_mime.as_deref(),
                        avatar_size,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                    let _ = st.upsert_conversation(&invited);
                    Self::push_event(
                        events,
                        CoreEvent::ConversationUpdated {
                            conversation: invited,
                        },
                    );
                    return;
                };
                // 严格权限与版本校验：必须是当前群主签名且版本严格递增
                if conv.group_owner.as_deref() != Some(owner_pubkey.as_str()) {
                    return;
                }
                if version <= conv.group_version {
                    return;
                }
                let was_removed = conv.left_or_removed;
                conv.title = title;
                conv.group_version = version;
                let still_member = !disbanded && members.iter().any(|m| m == my_pk);
                conv.members = if disbanded { Vec::new() } else { members };
                conv.left_or_removed = !still_member;
                if disbanded {
                    conv.last_message = "群主已解散该群".to_string();
                } else if !still_member {
                    conv.last_message = "你已被群主移出该群".to_string();
                } else if was_removed {
                    conv.last_message = "你已被重新加入群聊".to_string();
                }
                conv.last_time = ts.max(conv.last_time);
                let old_avatar = Self::apply_group_avatar(
                    &st,
                    &mut conv,
                    avatar_sha256.as_deref(),
                    avatar_mime.as_deref(),
                    avatar_size,
                    avatar_data_b64.as_deref(),
                    now,
                );
                let _ = st.upsert_conversation(&conv);
                Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
                if conv.left_or_removed {
                    Self::release_avatar_pin_if_unused(
                        &st,
                        conv.avatar_sha256.as_deref(),
                        Some(&conv.id),
                        now,
                    );
                }
                Self::push_event(events, CoreEvent::ConversationUpdated { conversation: conv });
            }
            SocialControl::GroupLeave {
                group_id,
                member_pubkey,
                ts,
            } => {
                if member_pubkey != sender_pk {
                    return;
                }
                let conv_id = format!("grp:{group_id}");
                if let Some(mut conv) = st.get_conversation(&conv_id).ok().flatten() {
                    if conv.group_owner.as_deref() == Some(member_pubkey.as_str()) {
                        return;
                    }
                    if !conv.members.iter().any(|m| m == &member_pubkey) {
                        return;
                    }
                    conv.members.retain(|m| m != &member_pubkey);
                    conv.last_time = ts.max(conv.last_time);
                    let _ = st.upsert_conversation(&conv);
                    Self::push_event(events, CoreEvent::ConversationUpdated { conversation: conv });
                }
            }
        }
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
        let keys = self.keys.clone();
        let p2p_node = self.p2p_node.clone();
        self.rt.spawn(async move {
            let mut last_avatar_request =
                std::collections::HashMap::<String, Instant>::new();
            while let Some(ev) = rx.recv().await {
                let ev = match ev {
                    P2pIncomingEvent::TextMessage {
                        peer_pubkey,
                        msg: pm,
                    } => {
                        if let Some(raw_ctrl) = pm.body.strip_prefix(SOCIAL_CTRL_PREFIX) {
                            if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                                let my_pk = keys.lock().unwrap().pubkey_hex();
                                match ctrl {
                                    SocialControl::AvatarRequest {
                                        sha256, group_id, ..
                                    } => {
                                        let now = Instant::now();
                                        let too_soon = last_avatar_request
                                            .get(&peer_pubkey)
                                            .is_some_and(|last| {
                                                now.duration_since(*last)
                                                    < Duration::from_secs(5)
                                            });
                                        if !too_soon {
                                            let response = {
                                                let st = storage.lock().unwrap();
                                                Self::avatar_response_for_request(
                                                    &st,
                                                    &my_pk,
                                                    &peer_pubkey,
                                                    &sha256,
                                                    group_id.as_deref(),
                                                )
                                            };
                                            if let Some(response) = response {
                                                last_avatar_request
                                                    .insert(peer_pubkey.clone(), now);
                                                if last_avatar_request.len() > 256 {
                                                    last_avatar_request.retain(|_, last| {
                                                        now.duration_since(*last)
                                                            < Duration::from_secs(3600)
                                                    });
                                                }
                                                if let Ok(js) =
                                                    serde_json::to_string(&response)
                                                {
                                                    if let Some(node) = p2p_node
                                                        .lock()
                                                        .unwrap()
                                                        .clone()
                                                    {
                                                        let content = format!(
                                                            "{SOCIAL_CTRL_PREFIX}{js}"
                                                        );
                                                        let peer = peer_pubkey.clone();
                                                        let chat = Self::p2p_social_chat(
                                                            &peer,
                                                            &content,
                                                        );
                                                        tokio::spawn(async move {
                                                            let _ = node
                                                                .send_text(peer, chat)
                                                                .await;
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    other => Self::handle_social_control(
                                        &storage,
                                        &events,
                                        &my_pk,
                                        &peer_pubkey,
                                        other,
                                    ),
                                }
                            }
                            continue;
                        }
                        P2pIncomingEvent::TextMessage {
                            peer_pubkey,
                            msg: pm,
                        }
                    }
                    other => other,
                };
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
                            if st.is_blocked_sender(Some(&peer_pubkey), None).unwrap_or(false) {
                                continue;
                            }
                            if conv_kind == ConversationKind::Group {
                                match st.get_conversation(&conv_id).ok().flatten() {
                                    Some(ref g)
                                        if g.request_state == "accepted"
                                            && !g.left_or_removed
                                            && g.members.iter().any(|m| m == &peer_pubkey) => {}
                                    _ => continue,
                                }
                            }
                            if st.get_conversation(&conv_id).ok().flatten().is_none() {
                                let known = st.find_contact_by_pubkey(&peer_pubkey).ok().flatten();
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
                                    request_state: if known.is_some() {
                                        "accepted".to_string()
                                    } else {
                                        "pending_in".to_string()
                                    },
                                    group_owner: None,
                                    group_version: 1,
                                    left_or_removed: false,
                                    muted: false,
                                    avatar_sha256: None,
                                    avatar_path: None,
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
                            if st.is_blocked_sender(Some(&peer_pubkey), None).unwrap_or(false) {
                                continue;
                            }
                            if conv_kind == ConversationKind::Group {
                                match st.get_conversation(&conv_id).ok().flatten() {
                                    Some(ref g)
                                        if g.request_state == "accepted"
                                            && !g.left_or_removed
                                            && g.members.iter().any(|m| m == &peer_pubkey) => {}
                                    _ => continue,
                                }
                            }
                            if st.get_conversation(&conv_id).ok().flatten().is_none() {
                                let known = st.find_contact_by_pubkey(&peer_pubkey).ok().flatten();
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
                                    request_state: if known.is_some() {
                                        "accepted".to_string()
                                    } else {
                                        "pending_in".to_string()
                                    },
                                    group_owner: None,
                                    group_version: 1,
                                    left_or_removed: false,
                                    muted: false,
                                    avatar_sha256: None,
                                    avatar_path: None,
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
        if !inc.is_echo_chat && known_contact.is_none() && threaded_conv.is_none() && !subject_marked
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
                            || inc.sender_pubkey_hex.as_deref().is_some_and(|pk| {
                                g.members.iter().any(|m| m == pk)
                            }))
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
                let next_ver = {
                    let st = self.storage.lock().unwrap();
                    st.set_meta("display_name", n).map_err(|e| e.to_string())?;
                    let cur: i64 = st
                        .get_meta("profile_version")
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let nv = cur + 1;
                    let _ = st.set_meta("profile_version", &nv.to_string());
                    nv
                };
                let kp = self.keys.lock().unwrap().clone();
                let pk = kp.pubkey_hex();
                {
                    let mut reg = self.registry.lock().unwrap();
                    if let Some(a) = reg.accounts.iter_mut().find(|a| a.pubkey_hex == pk) {
                        a.display_name = n.to_string();
                    }
                    let _ = save_registry(&self.root_dir, &reg);
                }
                // 向已绑定公钥的联系人广播带签名和版本号的公开资料更新（不覆盖对方本地备注）
                let (avatar_sha, avatar_mime, avatar_size, avatar_data_b64) =
                    self.own_avatar_payload();
                self.broadcast_profile_update(
                    &kp,
                    next_ver,
                    n.to_string(),
                    avatar_sha,
                    avatar_mime,
                    avatar_size,
                    avatar_data_b64,
                );
                Ok(json!({ "display_name": n, "profile_version": next_ver }))
            }
            CommandRequest::SetAvatar { data_b64 } => {
                let bytes = B64
                    .decode(data_b64.trim())
                    .map_err(|_| "头像数据不是有效 Base64".to_string())?;
                let (width, height) = validate_avatar_png(&bytes)?;
                let sha = sha256_hex(&bytes);
                let kp = self.keys.lock().unwrap().clone();
                let now = now_unix_secs();
                let next_ver = {
                    let st = self.storage.lock().unwrap();
                    let old_sha = st.get_meta("avatar_sha256").ok().flatten();
                    st.store_media_blob("avatar.png", &bytes, now)
                        .map_err(|e| e.to_string())?;
                    st.set_media_pinned(&sha, true, now)
                        .map_err(|e| e.to_string())?;
                    st.set_meta("avatar_sha256", &sha)
                        .map_err(|e| e.to_string())?;
                    if let Some(old) = old_sha.as_deref().filter(|old| *old != sha) {
                        Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
                    }
                    st.set_meta("avatar_mime", AVATAR_MIME_PNG)
                        .map_err(|e| e.to_string())?;
                    st.set_meta("avatar_size", &bytes.len().to_string())
                        .map_err(|e| e.to_string())?;
                    let cur: i64 = st
                        .get_meta("profile_version")
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let nv = cur + 1;
                    let _ = st.set_meta("profile_version", &nv.to_string());
                    let _ = st.prune_media_to_quota();
                    nv
                };
                let display_name = self.current_public_identity().display_name;
                self.broadcast_profile_update(
                    &kp,
                    next_ver,
                    display_name,
                    Some(sha.clone()),
                    Some(AVATAR_MIME_PNG.to_string()),
                    Some(bytes.len() as u64),
                    Some(B64.encode(&bytes)),
                );
                let id = self.current_public_identity();
                Ok(json!({
                    "avatar_sha256": sha,
                    "avatar_path": id.avatar_path,
                    "width": width,
                    "height": height,
                    "profile_version": next_ver,
                }))
            }
            CommandRequest::ClearAvatar => {
                let kp = self.keys.lock().unwrap().clone();
                let now = now_unix_secs();
                let next_ver = {
                    let st = self.storage.lock().unwrap();
                    let old_sha = st.get_meta("avatar_sha256").ok().flatten();
                    let _ = st.delete_meta("avatar_sha256");
                    let _ = st.delete_meta("avatar_mime");
                    let _ = st.delete_meta("avatar_size");
                    if let Some(old) = old_sha.as_deref() {
                        Self::release_avatar_pin_if_unused(&st, Some(old), None, now);
                    }
                    let cur: i64 = st
                        .get_meta("profile_version")
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let nv = cur + 1;
                    let _ = st.set_meta("profile_version", &nv.to_string());
                    nv
                };
                let display_name = self.current_public_identity().display_name;
                self.broadcast_profile_update(
                    &kp,
                    next_ver,
                    display_name,
                    Some(String::new()),
                    None,
                    None,
                    None,
                );
                Ok(serde_json::to_value(self.current_public_identity()).unwrap())
            }
            CommandRequest::SetGroupAvatar {
                conversation_id,
                data_b64,
            } => {
                let bytes = B64
                    .decode(data_b64.trim())
                    .map_err(|_| "群头像数据不是有效 Base64".to_string())?;
                let (width, height) = validate_avatar_png(&bytes)?;
                let sha = sha256_hex(&bytes);
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let now = now_unix_secs();
                let (conv, gid) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅群聊支持设置群头像".to_string());
                    }
                    if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                        return Err("仅群主可修改群头像".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("群已解散，无法修改群头像".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    let old_avatar = conv.avatar_sha256.clone();
                    let path = st
                        .store_media_blob("avatar.png", &bytes, now)
                        .map_err(|e| e.to_string())?;
                    st.set_media_pinned(&sha, true, now)
                        .map_err(|e| e.to_string())?;
                    conv.avatar_sha256 = Some(sha.clone());
                    conv.avatar_path = Some(path.to_string_lossy().to_string());
                    conv.group_version += 1;
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
                    (conv, gid)
                };
                let targets: Vec<String> = conv
                    .members
                    .iter()
                    .filter(|m| !m.contains('@') && *m != &my_pk)
                    .cloned()
                    .collect();
                if let Ok(ctrl) = sign_group_update_with_avatar(
                    &kp,
                    gid,
                    conv.title.clone(),
                    conv.members.clone(),
                    conv.group_version,
                    false,
                    Some(sha.clone()),
                    Some(AVATAR_MIME_PNG.to_string()),
                    Some(bytes.len() as u64),
                    Some(B64.encode(&bytes)),
                    now,
                ) {
                    self.send_social_control(&targets, &ctrl);
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                let mut value = serde_json::to_value(conv).unwrap();
                value["width"] = json!(width);
                value["height"] = json!(height);
                Ok(value)
            }
            CommandRequest::ClearGroupAvatar { conversation_id } => {
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let now = now_unix_secs();
                let (conv, gid) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅群聊支持清除群头像".to_string());
                    }
                    if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                        return Err("仅群主可修改群头像".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("群已解散，无法修改群头像".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    let old_avatar = conv.avatar_sha256.clone();
                    conv.avatar_sha256 = None;
                    conv.avatar_path = None;
                    conv.group_version += 1;
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
                    (conv, gid)
                };
                let targets: Vec<String> = conv
                    .members
                    .iter()
                    .filter(|m| !m.contains('@') && *m != &my_pk)
                    .cloned()
                    .collect();
                if let Ok(ctrl) = sign_group_update_with_avatar(
                    &kp,
                    gid,
                    conv.title.clone(),
                    conv.members.clone(),
                    conv.group_version,
                    false,
                    Some(String::new()),
                    None,
                    None,
                    None,
                    now,
                ) {
                    self.send_social_control(&targets, &ctrl);
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::RequestAvatar {
                peer_pubkey,
                group_id,
            } => {
                let peer_pk = hex::encode(
                    parse_pubkey(peer_pubkey.trim()).map_err(|e| e.to_string())?,
                );
                let normalized_group_id = group_id
                    .map(|gid| gid.trim().to_string())
                    .filter(|gid| !gid.is_empty());
                let avatar_sha256 = {
                    let st = self.storage.lock().unwrap();
                    if let Some(ref gid) = normalized_group_id {
                        st.get_conversation(&format!("grp:{gid}"))
                            .ok()
                            .flatten()
                            .filter(|conv| {
                                conv.kind == ConversationKind::Group
                                    && conv.request_state == "accepted"
                                    && !conv.left_or_removed
                                    && conv.group_owner.as_deref() == Some(peer_pk.as_str())
                            })
                            .and_then(|conv| conv.avatar_sha256)
                            .filter(|sha| valid_avatar_sha256(sha))
                    } else {
                        st.find_contact_by_pubkey(&peer_pk)
                            .map_err(|e| e.to_string())?
                            .and_then(|c| c.avatar_sha256)
                            .filter(|sha| valid_avatar_sha256(sha))
                    }
                };
                let Some(avatar_sha256) = avatar_sha256 else {
                    return Ok(json!({ "requested": false, "peer_pubkey": peer_pk }));
                };
                let requested = self.send_p2p_social_control(
                    &peer_pk,
                    &SocialControl::AvatarRequest {
                        sha256: avatar_sha256,
                        group_id: normalized_group_id,
                        ts: now_unix_secs(),
                    },
                );
                Ok(json!({ "requested": requested, "peer_pubkey": peer_pk }))
            }
            CommandRequest::ListContacts => {
                let list = self
                    .storage
                    .lock()
                    .unwrap()
                    .list_contacts()
                    .map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(list).unwrap())
            }
            CommandRequest::UpdateContact {
                id,
                local_alias,
                favorite,
                muted,
                trust_state,
            } => {
                if let Some(ref ts) = trust_state {
                    if !matches!(ts.as_str(), "local" | "invited" | "mutual" | "request" | "blocked")
                    {
                        return Err("无效的联系人信任状态".to_string());
                    }
                }
                let updated = self
                    .storage
                    .lock()
                    .unwrap()
                    .update_contact_fields(
                        id.trim(),
                        local_alias.as_deref(),
                        favorite,
                        muted,
                        trust_state.as_deref(),
                    )
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "联系人不存在".to_string())?;
                if let Ok(Some(conv)) = self.storage.lock().unwrap().get_conversation(&updated.id) {
                    Self::push_event(
                        &self.events,
                        CoreEvent::ConversationUpdated { conversation: conv },
                    );
                }
                Ok(serde_json::to_value(updated).unwrap())
            }
            CommandRequest::DeleteContact {
                id,
                delete_messages,
            } => {
                self.storage
                    .lock()
                    .unwrap()
                    .delete_contact(id.trim(), delete_messages.unwrap_or(false))
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "deleted": id }))
            }
            CommandRequest::OpenSavedMessages => {
                let my_pk = self.keys.lock().unwrap().pubkey_hex();
                let conv_id = format!("self:{my_pk}");
                let now = now_unix_secs();
                let st = self.storage.lock().unwrap();
                if let Some(ex) = st.get_conversation(&conv_id).map_err(|e| e.to_string())? {
                    return Ok(serde_json::to_value(ex).unwrap());
                }
                let conv = Conversation {
                    id: conv_id,
                    kind: ConversationKind::Direct,
                    title: "我的设备 / 文件传输助手".to_string(),
                    peer_pubkey: None,
                    peer_email: None,
                    members: vec![my_pk],
                    last_message: "本地私密备忘与文件传输助手".to_string(),
                    last_time: now,
                    unread_count: 0,
                    preferred_route: RoutePreference::Auto,
                    request_state: "accepted".to_string(),
                    group_owner: None,
                    group_version: 1,
                    left_or_removed: false,
                    muted: false,
                    avatar_sha256: None,
                    avatar_path: None,
                };
                st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::RespondMessageRequest {
                conversation_id,
                action,
            } => {
                let cid = conversation_id.trim().to_string();
                let now = now_unix_secs();
                let mut accept_peer_pk: Option<String> = None;
                let updated_conv = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(&cid)
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "会话或请求不存在".to_string())?;
                    match action.as_str() {
                        "accept" => {
                            conv.request_state = "accepted".to_string();
                            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                            if conv.kind == ConversationKind::Group && !conv.left_or_removed {
                                if let Some(ref sha) = conv.avatar_sha256 {
                                    if conv.avatar_path.is_some() {
                                        let _ = st.set_media_pinned(sha, true, now);
                                    }
                                }
                            }
                            if conv.kind == ConversationKind::Direct {
                                if let Some(ref pk) = conv.peer_pubkey {
                                    accept_peer_pk = Some(pk.clone());
                                    if let Ok(pk_bytes) = parse_pubkey(pk) {
                                        let existing_avatar = st
                                            .find_contact_by_pubkey(pk)
                                            .ok()
                                            .flatten()
                                            .and_then(|c| c.avatar_sha256);
                                        let pending_avatar = st
                                            .get_meta(&format!("pending_avatar_sha:{pk}"))
                                            .ok()
                                            .flatten();
                                        let _ = st.upsert_contact(&Contact {
                                            id: conv.id.clone(),
                                            name: conv.title.clone(),
                                            local_alias: String::new(),
                                            public_name: conv.title.clone(),
                                            pubkey_hex: Some(pk.clone()),
                                            npub: Some(encode_npub(&pk_bytes)),
                                            email: conv.peer_email.clone(),
                                            email_verified: false,
                                            trust_state: "mutual".to_string(),
                                            favorite: false,
                                            muted: false,
                                            profile_version: 0,
                                            avatar_sha256: existing_avatar.or(pending_avatar),
                                            avatar_path: None,
                                            updated_at: now,
                                        });
                                        if let Ok(Some(saved_contact)) =
                                            st.get_contact(&conv.id)
                                        {
                                            Self::push_event(
                                                &self.events,
                                                CoreEvent::ContactUpdated {
                                                    contact: saved_contact,
                                                },
                                            );
                                        }
                                        let _ = st.delete_meta(&format!(
                                            "pending_avatar_sha:{pk}"
                                        ));
                                    }
                                }
                            }
                        }
                        "reject" => {
                            conv.request_state = "rejected".to_string();
                            let rejected_avatar = if conv.kind == ConversationKind::Group {
                                conv.avatar_path = None;
                                conv.avatar_sha256.take()
                            } else {
                                None
                            };
                            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                            Self::release_avatar_pin_if_unused(
                                &st,
                                rejected_avatar.as_deref(),
                                None,
                                now,
                            );
                            if let Some(ref pk) = conv.peer_pubkey {
                                let _ = st.delete_meta(&format!("pending_avatar_sha:{pk}"));
                            }
                        }
                        "block" => {
                            conv.request_state = "rejected".to_string();
                            let blocked_avatar = if conv.kind == ConversationKind::Group {
                                conv.avatar_path = None;
                                conv.avatar_sha256.take()
                            } else {
                                None
                            };
                            st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                            Self::release_avatar_pin_if_unused(
                                &st,
                                blocked_avatar.as_deref(),
                                None,
                                now,
                            );
                            let existing_avatar = conv
                                .peer_pubkey
                                .as_deref()
                                .and_then(|pk| st.find_contact_by_pubkey(pk).ok().flatten())
                                .and_then(|c| c.avatar_sha256);
                            let npub = conv
                                .peer_pubkey
                                .as_deref()
                                .and_then(|pk| parse_pubkey(pk).ok())
                                .map(|b| encode_npub(&b));
                            let _ = st.upsert_contact(&Contact {
                                id: conv.id.clone(),
                                name: conv.title.clone(),
                                local_alias: String::new(),
                                public_name: conv.title.clone(),
                                pubkey_hex: conv.peer_pubkey.clone(),
                                npub,
                                email: conv.peer_email.clone(),
                                email_verified: false,
                                trust_state: "blocked".to_string(),
                                favorite: false,
                                muted: true,
                                profile_version: 0,
                                avatar_sha256: existing_avatar,
                                avatar_path: None,
                                updated_at: now,
                            });
                            if let Ok(Some(saved_contact)) = st.get_contact(&conv.id) {
                                Self::push_event(
                                    &self.events,
                                    CoreEvent::ContactUpdated {
                                        contact: saved_contact,
                                    },
                                );
                            }
                            if let Some(ref pk) = conv.peer_pubkey {
                                let _ = st.delete_meta(&format!("pending_avatar_sha:{pk}"));
                            }
                        }
                        _ => return Err("无效请求操作，仅支持 accept / reject / block".to_string()),
                    }
                    conv
                };
                if let Some(peer_pk) = accept_peer_pk {
                    let my_identity = self.current_public_identity();
                    let my_name = my_identity.display_name;
                    let my_email = self
                        .load_hydrated_email_config()
                        .ok()
                        .filter(|e| e.enabled && !e.email.is_empty())
                        .map(|e| e.email);
                    let (avatar_sha256, avatar_mime, avatar_size, avatar_data_b64) =
                        self.own_avatar_payload();
                    self.send_social_control(
                        &[peer_pk],
                        &SocialControl::FriendAccept {
                            display_name: my_name,
                            email_claim: my_email,
                            avatar_sha256,
                            avatar_mime,
                            avatar_size,
                            avatar_data_b64,
                            ts: now,
                        },
                    );
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: updated_conv.clone(),
                    },
                );
                Ok(serde_json::to_value(updated_conv).unwrap())
            }
            CommandRequest::RenameGroup {
                conversation_id,
                title,
            } => {
                let new_title = title.trim();
                if new_title.is_empty() {
                    return Err("群名称不能为空".to_string());
                }
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let now = now_unix_secs();
                let (conv, gid) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅支持修改群聊名称".to_string());
                    }
                    if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                        return Err("仅群主可修改群名称".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("群已解散，无法修改群名称".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    conv.title = new_title.to_string();
                    conv.group_version += 1;
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    (conv, gid)
                };
                let targets: Vec<String> = conv
                    .members
                    .iter()
                    .filter(|m| !m.contains('@') && *m != &my_pk)
                    .cloned()
                    .collect();
                if let Ok(ctrl) = sign_group_update_with_avatar(
                    &kp,
                    gid,
                    conv.title.clone(),
                    conv.members.clone(),
                    conv.group_version,
                    false,
                    conv.avatar_sha256.clone(),
                    None,
                    None,
                    None,
                    now,
                ) {
                    self.send_social_control(&targets, &ctrl);
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::UpdateGroupMembers {
                conversation_id,
                members,
            } => {
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let my_email = self
                    .load_hydrated_email_config()
                    .ok()
                    .filter(|c| !c.email.is_empty())
                    .map(|c| c.email);
                let normalized =
                    normalize_group_members(&my_pk, my_email.as_deref(), &members)?;
                let now = now_unix_secs();
                let (conv, gid, notify_targets) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅群聊支持管理成员".to_string());
                    }
                    if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                        return Err("仅群主可增删群成员".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("群已解散，无法修改群成员".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    // 既通知剩余成员，也通知被移除成员使其本地锁定为已移出状态
                    let mut targets: Vec<String> = conv
                        .members
                        .iter()
                        .chain(normalized.iter())
                        .filter(|m| !m.contains('@') && *m != &my_pk)
                        .cloned()
                        .collect();
                    targets.sort();
                    targets.dedup();
                    conv.members = normalized;
                    conv.group_version += 1;
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    (conv, gid, targets)
                };
                if let Ok(ctrl) = sign_group_update_with_avatar(
                    &kp,
                    gid,
                    conv.title.clone(),
                    conv.members.clone(),
                    conv.group_version,
                    false,
                    conv.avatar_sha256.clone(),
                    None,
                    None,
                    None,
                    now,
                ) {
                    self.send_social_control(&notify_targets, &ctrl);
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::LeaveGroup { conversation_id } => {
                let my_pk = self.keys.lock().unwrap().pubkey_hex();
                let now = now_unix_secs();
                let (conv, gid, targets) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅群聊支持退出".to_string());
                    }
                    if conv.group_owner.as_deref() == Some(my_pk.as_str()) {
                        return Err("群主不能直接退出，请使用解散群聊".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("你已退出或被移出该群".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    let targets: Vec<String> = conv
                        .members
                        .iter()
                        .filter(|m| !m.contains('@') && *m != &my_pk)
                        .cloned()
                        .collect();
                    conv.members.retain(|m| m != &my_pk);
                    conv.left_or_removed = true;
                    conv.last_message = "你已退出该群".to_string();
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(
                        &st,
                        conv.avatar_sha256.as_deref(),
                        Some(&conv.id),
                        now,
                    );
                    (conv, gid, targets)
                };
                self.send_social_control(
                    &targets,
                    &SocialControl::GroupLeave {
                        group_id: gid,
                        member_pubkey: my_pk,
                        ts: now,
                    },
                );
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                Ok(serde_json::to_value(conv).unwrap())
            }
            CommandRequest::DisbandGroup { conversation_id } => {
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let now = now_unix_secs();
                let (conv, gid, targets) = {
                    let st = self.storage.lock().unwrap();
                    let mut conv = st
                        .get_conversation(conversation_id.trim())
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "群会话不存在".to_string())?;
                    if conv.kind != ConversationKind::Group {
                        return Err("仅群聊支持解散".to_string());
                    }
                    if conv.group_owner.as_deref() != Some(my_pk.as_str()) {
                        return Err("仅群主可解散群聊".to_string());
                    }
                    if conv.left_or_removed {
                        return Err("该群已解散".to_string());
                    }
                    let gid = conv
                        .id
                        .strip_prefix("grp:")
                        .ok_or_else(|| "无效群 ID".to_string())?
                        .to_string();
                    let targets: Vec<String> = conv
                        .members
                        .iter()
                        .filter(|m| !m.contains('@') && *m != &my_pk)
                        .cloned()
                        .collect();
                    conv.group_version += 1;
                    conv.left_or_removed = true;
                    conv.members.clear();
                    conv.last_message = "该群已解散".to_string();
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;
                    Self::release_avatar_pin_if_unused(
                        &st,
                        conv.avatar_sha256.as_deref(),
                        Some(&conv.id),
                        now,
                    );
                    (conv, gid, targets)
                };
                if let Ok(ctrl) = sign_group_update_with_avatar(
                    &kp,
                    gid,
                    conv.title.clone(),
                    vec![],
                    conv.group_version,
                    true,
                    conv.avatar_sha256.clone(),
                    None,
                    None,
                    None,
                    now,
                ) {
                    self.send_social_control(&targets, &ctrl);
                }
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated {
                        conversation: conv.clone(),
                    },
                );
                Ok(serde_json::to_value(conv).unwrap())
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
                let my_pk = self.keys.lock().unwrap().pubkey_hex();
                let my_email = self
                    .load_hydrated_email_config()
                    .ok()
                    .filter(|c| !c.email.is_empty())
                    .map(|c| c.email.to_lowercase());

                let parsed_pk = match npub_or_hex.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    Some(raw) => {
                        let bytes = parse_pubkey(raw).map_err(|e| e.to_string())?;
                        let hex_pk = hex::encode(bytes);
                        if hex_pk == my_pk {
                            return Err(
                                "不能将自己添加为普通联系人，请使用「我的设备 / 文件传输助手」"
                                    .to_string(),
                            );
                        }
                        Some((hex_pk, encode_npub(&bytes)))
                    }
                    None => None,
                };
                let clean_email = email
                    .as_deref()
                    .map(|s| sanitize_email_address(s, None).to_lowercase())
                    .filter(|s| !s.is_empty());
                if let Some(ref em) = clean_email {
                    parse_mailbox(em, None, "联系人邮箱").map_err(|e| e.to_string())?;
                    if my_email.as_deref() == Some(em.as_str()) {
                        return Err(
                            "不能将自己的邮箱添加为普通联系人，请使用「我的设备 / 文件传输助手」"
                                .to_string(),
                        );
                    }
                }

                if parsed_pk.is_none() && clean_email.is_none() {
                    return Err("请至少填写对方的 Nostr npub 或邮箱地址".to_string());
                }

                let now = now_unix_secs();
                let input_alias = name.trim().to_string();

                let (saved_conv, invite_pk) = {
                    let st = self.storage.lock().unwrap();
                    let by_pk = parsed_pk
                        .as_ref()
                        .and_then(|(h, _)| st.find_contact_by_pubkey(h).ok().flatten());
                    let by_mail = clean_email
                        .as_deref()
                        .and_then(|em| st.find_contact_by_email(em).ok().flatten());

                    // 优先以 pubkey 规范化为 dm:<pk>；若此前存在纯邮箱联系人 mail:<email>，在同一事务中合并迁移历史消息与线程
                    let conv_id = if let Some((ref pk_hex, _)) = parsed_pk {
                        format!("dm:{pk_hex}")
                    } else if let Some(ref existing) = by_mail {
                        existing.id.clone()
                    } else {
                        format!("mail:{}", clean_email.as_ref().unwrap())
                    };

                    let existing_contact = by_pk.or_else(|| by_mail.clone());
                    let existing_conv = st.get_conversation(&conv_id).ok().flatten();
                    let legacy_conv = by_mail
                        .as_ref()
                        .filter(|c| c.id != conv_id)
                        .and_then(|c| st.get_conversation(&c.id).ok().flatten());
                    let base_conv = existing_conv.as_ref().or(legacy_conv.as_ref());

                    let merged_alias = match existing_contact.as_ref() {
                        Some(c) if !c.local_alias.is_empty() => c.local_alias.clone(),
                        _ => input_alias.clone(),
                    };
                    let public_name = existing_contact
                        .as_ref()
                        .map(|c| c.public_name.clone())
                        .unwrap_or_default();
                    let fallback_title = if !merged_alias.is_empty() {
                        merged_alias.clone()
                    } else if !public_name.is_empty() {
                        public_name.clone()
                    } else {
                        clean_email
                            .clone()
                            .or_else(|| {
                                parsed_pk
                                    .as_ref()
                                    .map(|(_, npub)| format!("{}…", &npub[..12]))
                            })
                            .unwrap_or_else(|| "联系人".to_string())
                    };

                    let trust_state = existing_contact
                        .as_ref()
                        .map(|c| c.trust_state.clone())
                        .unwrap_or_else(|| {
                            if parsed_pk.is_some() {
                                "invited".to_string()
                            } else {
                                "local".to_string()
                            }
                        });

                    let merged_pk = parsed_pk
                        .as_ref()
                        .map(|(h, _)| h.clone())
                        .or_else(|| existing_contact.as_ref().and_then(|c| c.pubkey_hex.clone()));
                    let merged_npub = parsed_pk
                        .as_ref()
                        .map(|(_, n)| n.clone())
                        .or_else(|| existing_contact.as_ref().and_then(|c| c.npub.clone()));
                    let merged_email = clean_email
                        .clone()
                        .or_else(|| existing_contact.as_ref().and_then(|c| c.email.clone()));

                    st.upsert_contact(&Contact {
                        id: conv_id.clone(),
                        name: fallback_title.clone(),
                        local_alias: merged_alias,
                        public_name,
                        pubkey_hex: merged_pk.clone(),
                        npub: merged_npub,
                        email: merged_email.clone(),
                        email_verified: existing_contact
                            .as_ref()
                            .map(|c| c.email_verified)
                            .unwrap_or(false),
                        trust_state,
                        favorite: existing_contact
                            .as_ref()
                            .map(|c| c.favorite)
                            .unwrap_or(false),
                        muted: existing_contact.as_ref().map(|c| c.muted).unwrap_or(false),
                        profile_version: existing_contact
                            .as_ref()
                            .map(|c| c.profile_version)
                            .unwrap_or(0),
                        avatar_sha256: existing_contact
                            .as_ref()
                            .and_then(|c| c.avatar_sha256.clone()),
                        avatar_path: None,
                        updated_at: now,
                    })
                    .map_err(|e| e.to_string())?;

                    let conv = Conversation {
                        id: conv_id.clone(),
                        kind: ConversationKind::Direct,
                        title: fallback_title,
                        peer_pubkey: merged_pk.clone(),
                        peer_email: merged_email,
                        members: vec![],
                        last_message: base_conv
                            .map(|c| c.last_message.clone())
                            .unwrap_or_default(),
                        last_time: base_conv
                            .map(|c| c.last_time)
                            .unwrap_or(now),
                        unread_count: existing_conv
                            .as_ref()
                            .map(|c| c.unread_count)
                            .unwrap_or(0),
                        preferred_route: base_conv
                            .map(|c| c.preferred_route)
                            .unwrap_or(RoutePreference::Auto),
                        request_state: "accepted".to_string(),
                        group_owner: None,
                        group_version: 1,
                        left_or_removed: false,
                        muted: base_conv
                            .map(|c| c.muted)
                            .or_else(|| existing_contact.as_ref().map(|c| c.muted))
                            .unwrap_or(false),
                        avatar_sha256: None,
                        avatar_path: None,
                    };
                    st.upsert_conversation(&conv).map_err(|e| e.to_string())?;

                    // 检测到重复纯邮箱会话（mail:<email>）且已升级为 dm:<pk> → 事务合并，保留历史消息与线程
                    if let Some(ref em) = clean_email {
                        let legacy_mail_id = format!("mail:{em}");
                        if legacy_mail_id != conv_id {
                            st.merge_conversations_tx(&legacy_mail_id, &conv_id)
                                .map_err(|e| e.to_string())?;
                        }
                    }

                    let saved = st
                        .get_conversation(&conv_id)
                        .map_err(|e| e.to_string())?
                        .unwrap_or(conv);
                    (saved, parsed_pk.map(|(h, _)| h))
                };

                // 有 Nostr 公钥时发出加密好友邀请（无服务器双向确认）
                if let Some(peer_pk) = invite_pk {
                    let blocked = self
                        .storage
                        .lock()
                        .unwrap()
                        .get_contact(&saved_conv.id)
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.trust_state == "blocked");
                    if !blocked {
                        let my_identity = self.current_public_identity();
                        let my_name = my_identity.display_name;
                        let (avatar_sha256, avatar_mime, avatar_size, avatar_data_b64) =
                            self.own_avatar_payload();
                        self.send_social_control(
                            &[peer_pk],
                            &SocialControl::FriendInvite {
                                display_name: my_name,
                                email_claim: my_email,
                                avatar_sha256,
                                avatar_mime,
                                avatar_size,
                                avatar_data_b64,
                                ts: now,
                            },
                        );
                    }
                }

                Ok(serde_json::to_value(saved_conv).unwrap())
            }
            CommandRequest::CreateGroupChat { title, members } => {
                let clean_title = title.trim();
                if clean_title.is_empty() {
                    return Err("群名称不能为空".to_string());
                }
                let kp = self.keys.lock().unwrap().clone();
                let my_pk = kp.pubkey_hex();
                let my_email = self
                    .load_hydrated_email_config()
                    .ok()
                    .filter(|c| !c.email.is_empty())
                    .map(|c| c.email);
                let normalized =
                    normalize_group_members(&my_pk, my_email.as_deref(), &members)?;
                let now = now_unix_secs();
                // 不可预测的随机 128 位群 ID，不再由群名/时间/成员哈希推导
                let gid = random_group_id();
                let conv = Conversation {
                    id: format!("grp:{gid}"),
                    kind: ConversationKind::Group,
                    title: clean_title.to_string(),
                    peer_pubkey: None,
                    peer_email: None,
                    members: normalized.clone(),
                    last_message: String::new(),
                    last_time: now,
                    unread_count: 0,
                    preferred_route: RoutePreference::Auto,
                    request_state: "accepted".to_string(),
                    group_owner: Some(my_pk.clone()),
                    group_version: 1,
                    left_or_removed: false,
                    muted: false,
                    avatar_sha256: None,
                    avatar_path: None,
                };
                self.storage
                    .lock()
                    .unwrap()
                    .upsert_conversation(&conv)
                    .map_err(|e| e.to_string())?;

                // 建群后主动向所有 Nostr 成员发送带群主签名的加密群邀请，不再等第一条聊天消息才发现群
                let nostr_targets: Vec<String> = normalized
                    .iter()
                    .filter(|m| !m.contains('@') && *m != &my_pk)
                    .cloned()
                    .collect();
                if let Ok(inv) = sign_group_invite(
                    &kp,
                    gid,
                    clean_title.to_string(),
                    normalized,
                    1,
                    now,
                ) {
                    self.send_social_control(&nostr_targets, &inv);
                }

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
                    .lock()
                    .unwrap()
                    .store_media_blob(&name, &bytes, now)
                    .map_err(|e| e.to_string())?;
                Some((name, saved.to_string_lossy().to_string(), bytes.len() as i64))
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
                .lock()
                .unwrap()
                .insert_message(&msg)
                .map_err(|e| e.to_string())?;
            return Ok(serde_json::to_value(msg).unwrap());
        }

        if conv.request_state != "accepted" {
            return Err("请先接受该消息请求或群邀请".to_string());
        }
        if conv.kind == ConversationKind::Direct {
            let st = self.storage.lock().unwrap();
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
                    id: unified_mid.clone(),
                    conversation_id: conv.id.clone(),
                    sender_id: kp.pubkey_hex(),
                    sender_name: display_name,
                    body: trimmed.clone(),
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

                // 混合群聊双路送达：Nostr 成员走 Nostr，仅邮箱成员同步经邮箱送达（共享同一 unified_mid 去重）
                if conv.kind == ConversationKind::Group && !email_recipients.is_empty() && email_enabled {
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
                            vec![],
                            att_pair,
                            now,
                            Some("混合群聊：Nostr 成员与邮箱成员双通道送达".to_string()),
                            false,
                        )
                        .await;
                    });
                }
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
    SetAvatar {
        data_b64: String,
    },
    ClearAvatar,
    SetGroupAvatar {
        conversation_id: String,
        data_b64: String,
    },
    ClearGroupAvatar {
        conversation_id: String,
    },
    RequestAvatar {
        peer_pubkey: String,
        group_id: Option<String>,
    },
    ListConversations,
    ListContacts,
    UpdateContact {
        id: String,
        local_alias: Option<String>,
        favorite: Option<bool>,
        muted: Option<bool>,
        trust_state: Option<String>,
    },
    DeleteContact {
        id: String,
        delete_messages: Option<bool>,
    },
    OpenSavedMessages,
    RespondMessageRequest {
        conversation_id: String,
        action: String,
    },
    UpsertDirectChat {
        name: String,
        npub_or_hex: Option<String>,
        email: Option<String>,
    },
    CreateGroupChat {
        title: String,
        members: Vec<String>,
    },
    RenameGroup {
        conversation_id: String,
        title: String,
    },
    UpdateGroupMembers {
        conversation_id: String,
        members: Vec<String>,
    },
    LeaveGroup {
        conversation_id: String,
    },
    DisbandGroup {
        conversation_id: String,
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

    fn test_avatar_png(width: u32) -> Vec<u8> {
        crate::social::test_avatar_png(width, width)
    }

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

    #[test]
    fn contacts_self_block_merge_tx_and_group_security_controls() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("qqectomy_eng_social_{nanos}"));
        let eng = EchoEngine::open(&root).unwrap();

        let my_id = eng.handle_command(r#"{"cmd":"get_identity"}"#);
        let my_npub = my_id["data"]["npub"].as_str().unwrap().to_string();

        // 1. 不允许添加自己为普通联系人；文件传输助手有独立入口
        let self_err = eng.handle_command(&format!(
            r#"{{"cmd":"upsert_direct_chat","name":"自己","npub_or_hex":"{my_npub}"}}"#
        ));
        assert_eq!(self_err["ok"], false);
        let saved = eng.handle_command(r#"{"cmd":"open_saved_messages"}"#);
        assert_eq!(saved["ok"], true);
        assert!(saved["data"]["id"].as_str().unwrap().starts_with("self:"));

        // 2. 先建纯邮箱联系人并插入历史消息，再绑定 Nostr npub → 事务合并，不产生两个会话且保留历史消息
        let peer_kp = EchoKeyPair::generate();
        let mail_chat = eng.handle_command(
            r#"{"cmd":"upsert_direct_chat","name":"小李备注","email":"li@qq.com"}"#,
        );
        assert_eq!(mail_chat["ok"], true);
        let mail_cid = mail_chat["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(mail_cid, "mail:li@qq.com");
        {
            let st = eng.storage.lock().unwrap();
            st.insert_message(&Message {
                id: "msg:before-merge".to_string(),
                conversation_id: mail_cid.clone(),
                sender_id: "li@qq.com".to_string(),
                sender_name: "小李".to_string(),
                body: "合并前的邮件历史".to_string(),
                transport: TransportKind::Email,
                encrypted: false,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: 1700000100,
                attachment_name: None,
                attachment_path: None,
                attachment_size: 0,
                error: None,
                fallback_reason: None,
            })
            .unwrap();
        }
        let merged = eng.handle_command(&format!(
            r#"{{"cmd":"upsert_direct_chat","name":"","npub_or_hex":"{}","email":"li@qq.com"}}"#,
            peer_kp.npub()
        ));
        assert_eq!(merged["ok"], true);
        let dm_cid = merged["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(dm_cid, format!("dm:{}", peer_kp.pubkey_hex()));
        // 保留本地备注且历史消息迁移成功，旧 mail: 会话消失
        assert_eq!(merged["data"]["title"], "小李备注");
        let msgs = eng.handle_command(&format!(
            r#"{{"cmd":"list_messages","conversation_id":"{dm_cid}"}}"#
        ));
        assert_eq!(msgs["data"].as_array().unwrap().len(), 1);
        assert_eq!(msgs["data"][0]["body"], "合并前的邮件历史");

        // 3. 远端签名 ProfileUpdate 不得覆盖本地备注名
        let upd = sign_profile_update(&peer_kp, 1, "小李的新网名".to_string(), None, 1700000200)
            .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &eng.keys.lock().unwrap().pubkey_hex(),
            &peer_kp.pubkey_hex(),
            upd,
        );
        let contact = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert_eq!(contact.local_alias, "小李备注");
        assert_eq!(contact.public_name, "小李的新网名");
        assert_eq!(contact.name, "小李备注");
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &eng.keys.lock().unwrap().pubkey_hex(),
            &peer_kp.pubkey_hex(),
            SocialControl::FriendAccept {
                display_name: "小李".to_string(),
                email_claim: None,
                avatar_sha256: None,
                avatar_mime: None,
                avatar_size: None,
                avatar_data_b64: None,
                ts: 1700000205,
            },
        );

        // 本端头像设置后固定到缓存，清空时取消固定；远端头像必须哈希、尺寸和签名匹配才落盘
        let own_png = test_avatar_png(64);
        let own_sha = sha256_hex(&own_png);
        let set_avatar = eng.handle_command(&format!(
            r#"{{"cmd":"set_avatar","data_b64":"{}"}}"#,
            B64.encode(&own_png)
        ));
        assert_eq!(set_avatar["ok"], true);
        let own_identity = eng.handle_command(r#"{"cmd":"get_identity"}"#);
        assert_eq!(
            own_identity["data"]["avatar_sha256"].as_str(),
            Some(own_sha.as_str())
        );
        assert!(Path::new(
            own_identity["data"]["avatar_path"]
                .as_str()
                .expect("avatar path")
        )
        .exists());
        let my_pk_hex = eng.keys.lock().unwrap().pubkey_hex();
        let avatar_response = {
            let st = eng.storage.lock().unwrap();
            EchoEngine::avatar_response_for_request(
                &st,
                &my_pk_hex,
                &peer_kp.pubkey_hex(),
                &own_sha,
                None,
            )
        };
        assert!(matches!(
            avatar_response,
            Some(SocialControl::AvatarResponse { .. })
        ));
        assert!(EchoEngine::avatar_response_for_request(
            &eng.storage.lock().unwrap(),
            &my_pk_hex,
            &peer_kp.pubkey_hex(),
            &"0".repeat(64),
            None,
        )
        .is_none());
        let cleared = eng.handle_command(r#"{"cmd":"clear_avatar"}"#);
        assert_eq!(cleared["ok"], true);
        assert!(cleared["data"]["avatar_sha256"].is_null());

        let remote_png = test_avatar_png(65);
        let remote_sha = sha256_hex(&remote_png);
        let avatar_upd = sign_profile_update_with_avatar(
            &peer_kp,
            2,
            "小李的新网名".to_string(),
            Some(remote_sha.clone()),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(remote_png.len() as u64),
            Some(B64.encode(&remote_png)),
            1700000210,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &eng.keys.lock().unwrap().pubkey_hex(),
            &peer_kp.pubkey_hex(),
            avatar_upd,
        );
        let peer_pk_hex = peer_kp.pubkey_hex();
        let avatar_contact = eng
            .storage
            .lock()
            .unwrap()
            .list_contacts()
            .unwrap()
            .into_iter()
            .find(|c| c.pubkey_hex.as_deref() == Some(peer_pk_hex.as_str()))
            .unwrap();
        assert_eq!(avatar_contact.avatar_sha256.as_deref(), Some(remote_sha.as_str()));
        assert!(avatar_contact.avatar_path.is_some());
        assert_eq!(avatar_contact.name, "小李备注");

        let invalid_png = b"not-a-png";
        let invalid_sha = sha256_hex(invalid_png);
        let invalid_avatar_upd = sign_profile_update_with_avatar(
            &peer_kp,
            3,
            "昵称仍应更新".to_string(),
            Some(invalid_sha),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(invalid_png.len() as u64),
            Some(B64.encode(invalid_png)),
            1700000220,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &eng.keys.lock().unwrap().pubkey_hex(),
            &peer_kp.pubkey_hex(),
            invalid_avatar_upd,
        );
        let after_invalid = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert_eq!(after_invalid.avatar_sha256.as_deref(), Some(remote_sha.as_str()));
        assert_eq!(after_invalid.public_name, "昵称仍应更新");

        eng.storage.lock().unwrap().clear_media_cache().unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk_hex,
            &peer_kp.pubkey_hex(),
            SocialControl::AvatarResponse {
                sha256: remote_sha.clone(),
                avatar_mime: AVATAR_MIME_PNG.to_string(),
                avatar_size: remote_png.len() as u64,
                avatar_data_b64: B64.encode(&remote_png),
                group_id: None,
                ts: 1700000225,
            },
        );
        let after_fetch = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert!(after_fetch.avatar_path.is_some());

        let metadata_only_png = test_avatar_png(66);
        let metadata_only_sha = sha256_hex(&metadata_only_png);
        let metadata_only_upd = sign_profile_update_with_avatar(
            &peer_kp,
            4,
            "仅同步头像哈希".to_string(),
            Some(metadata_only_sha.clone()),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(metadata_only_png.len() as u64),
            None,
            1700000228,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk_hex,
            &peer_kp.pubkey_hex(),
            metadata_only_upd,
        );
        let after_metadata_only = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert_eq!(
            after_metadata_only.avatar_sha256.as_deref(),
            Some(metadata_only_sha.as_str())
        );
        assert!(after_metadata_only.avatar_path.is_none());

        let cleared_remote = sign_profile_update(
            &peer_kp,
            5,
            "清除头像".to_string(),
            Some(String::new()),
            1700000230,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &eng.keys.lock().unwrap().pubkey_hex(),
            &peer_kp.pubkey_hex(),
            cleared_remote,
        );
        let after_clear = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert!(after_clear.avatar_sha256.is_none());
        assert_eq!(after_clear.name, "小李备注");

        // 重复添加已有联系人只补缺失字段，不覆盖本地备注
        let repeated = eng.handle_command(&format!(
            r#"{{"cmd":"upsert_direct_chat","name":"试图覆盖备注","npub_or_hex":"{}","email":"li@qq.com"}}"#,
            peer_kp.npub()
        ));
        assert_eq!(repeated["ok"], true);
        assert_eq!(repeated["data"]["title"], "小李备注");
        let contact_again = eng
            .storage
            .lock()
            .unwrap()
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert_eq!(contact_again.local_alias, "小李备注");

        // 4. 建群：随机群 ID + 包含自己在内统一计数 + 群主移除成员后目标端锁定
        let grp = eng.handle_command(&format!(
            r#"{{"cmd":"create_group_chat","title":"核心群","members":["{}","friend@qq.com"]}}"#,
            peer_kp.npub()
        ));
        assert_eq!(grp["ok"], true);
        let grp_id = grp["data"]["id"].as_str().unwrap().to_string();
        assert_eq!(grp["data"]["members"].as_array().unwrap().len(), 3); // 自己 + peer + email
        let group_avatar_png = test_avatar_png(67);
        let group_avatar_sha = sha256_hex(&group_avatar_png);
        let set_group_avatar = eng.handle_command(&format!(
            r#"{{"cmd":"set_group_avatar","conversation_id":"{grp_id}","data_b64":"{}"}}"#,
            B64.encode(&group_avatar_png)
        ));
        assert_eq!(set_group_avatar["ok"], true);
        assert_eq!(
            set_group_avatar["data"]["avatar_sha256"].as_str(),
            Some(group_avatar_sha.as_str())
        );
        assert!(Path::new(
            set_group_avatar["data"]["avatar_path"]
                .as_str()
                .expect("group avatar path")
        )
        .exists());
        let raw_group_id = grp_id.strip_prefix("grp:").unwrap();
        let group_owner_pk = eng.keys.lock().unwrap().pubkey_hex();
        let group_avatar_response = {
            let st = eng.storage.lock().unwrap();
            EchoEngine::avatar_response_for_request(
                &st,
                &group_owner_pk,
                &peer_kp.pubkey_hex(),
                &group_avatar_sha,
                Some(raw_group_id),
            )
        };
        assert!(matches!(
            group_avatar_response,
            Some(SocialControl::AvatarResponse {
                group_id: Some(_),
                ..
            })
        ));
        let cleared_group_avatar = eng.handle_command(&format!(
            r#"{{"cmd":"clear_group_avatar","conversation_id":"{grp_id}"}}"#
        ));
        assert_eq!(cleared_group_avatar["ok"], true);
        assert!(cleared_group_avatar["data"]["avatar_sha256"].is_null());

        // 群主不能直接退群，解散后成员会话锁定且禁止继续发送
        let owner_leave = eng.handle_command(&format!(
            r#"{{"cmd":"leave_group","conversation_id":"{grp_id}"}}"#
        ));
        assert_eq!(owner_leave["ok"], false);
        let disbanded = eng.handle_command(&format!(
            r#"{{"cmd":"disband_group","conversation_id":"{grp_id}"}}"#
        ));
        assert_eq!(disbanded["ok"], true);
        let send_after_leave = eng.handle_command(&format!(
            r#"{{"cmd":"send_message","conversation_id":"{grp_id}","body":"退群后再发"}}"#
        ));
        assert_eq!(send_after_leave["ok"], false);

        // 5. 收到新成员 GroupUpdate 时创建待接受邀请，拒绝旧版本 GroupInvite 回滚和冒充群主更新
        let owner2 = EchoKeyPair::generate();
        let my_pk = eng.keys.lock().unwrap().pubkey_hex();
        let remote_gid = random_group_id();
        let invite_v1 = sign_group_invite(
            &owner2,
            remote_gid.clone(),
            "远端群".to_string(),
            vec![owner2.pubkey_hex(), my_pk.clone()],
            1,
            1700000300,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk,
            &owner2.pubkey_hex(),
            invite_v1.clone(),
        );
        let update_v2 = sign_group_update(
            &owner2,
            remote_gid.clone(),
            "远端群 v2".to_string(),
            vec![
                owner2.pubkey_hex(),
                my_pk.clone(),
                peer_kp.pubkey_hex(),
            ],
            2,
            false,
            1700000310,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk,
            &owner2.pubkey_hex(),
            update_v2,
        );
        // 重放旧邀请不得把 v2 状态回滚到 v1
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk,
            &owner2.pubkey_hex(),
            invite_v1,
        );
        let remote_conv = eng
            .storage
            .lock()
            .unwrap()
            .get_conversation(&format!("grp:{remote_gid}"))
            .unwrap()
            .unwrap();
        assert_eq!(remote_conv.group_version, 2);
        assert_eq!(remote_conv.title, "远端群 v2");
        assert_eq!(remote_conv.members.len(), 3);
        assert_eq!(remote_conv.request_state, "pending_in");
        let remote_group_png = test_avatar_png(68);
        let remote_group_sha = sha256_hex(&remote_group_png);
        let update_v3 = sign_group_update_with_avatar(
            &owner2,
            remote_gid.clone(),
            "远端群 v3".to_string(),
            vec![
                owner2.pubkey_hex(),
                my_pk.clone(),
                peer_kp.pubkey_hex(),
            ],
            3,
            false,
            Some(remote_group_sha.clone()),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(remote_group_png.len() as u64),
            Some(B64.encode(&remote_group_png)),
            1700000310,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk,
            &owner2.pubkey_hex(),
            update_v3,
        );
        let remote_conv_with_avatar = eng
            .storage
            .lock()
            .unwrap()
            .get_conversation(&format!("grp:{remote_gid}"))
            .unwrap()
            .unwrap();
        assert_eq!(remote_conv_with_avatar.group_version, 3);
        assert_eq!(
            remote_conv_with_avatar.avatar_sha256.as_deref(),
            Some(remote_group_sha.as_str())
        );
        assert!(remote_conv_with_avatar.avatar_path.is_some());
        // 待接受的群邀请头像不固定；接受后才固定，清理普通媒体缓存不会删除当前群头像
        let accepted_remote = eng.handle_command(&format!(
            r#"{{"cmd":"respond_message_request","conversation_id":"grp:{remote_gid}","action":"accept"}}"#
        ));
        assert_eq!(accepted_remote["ok"], true);
        eng.storage.lock().unwrap().clear_media_cache().unwrap();
        let after_accept = eng
            .storage
            .lock()
            .unwrap()
            .get_conversation(&format!("grp:{remote_gid}"))
            .unwrap()
            .unwrap();
        assert_eq!(after_accept.request_state, "accepted");
        assert!(after_accept.avatar_path.is_some());
        // 非群主签名更新被拒绝
        let forged = sign_group_update(
            &peer_kp,
            remote_gid.clone(),
            "被篡改".to_string(),
            vec![owner2.pubkey_hex(), my_pk.clone()],
            3,
            false,
            1700000320,
        )
        .unwrap();
        EchoEngine::handle_social_control(
            &eng.storage,
            &eng.events,
            &my_pk,
            &peer_kp.pubkey_hex(),
            forged,
        );
        let after_forged = eng
            .storage
            .lock()
            .unwrap()
            .get_conversation(&format!("grp:{remote_gid}"))
            .unwrap()
            .unwrap();
        assert_eq!(after_forged.group_version, 3);
        assert_eq!(after_forged.title, "远端群 v3");

        eng.shutdown();
        let _ = fs::remove_dir_all(&root);
    }
}
