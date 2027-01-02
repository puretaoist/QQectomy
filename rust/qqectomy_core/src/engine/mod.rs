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
use crate::crypto::EchoKeyPair;
use crate::models::{AccountSummary, CoreEvent, EmailConfig, Identity};
use crate::nostr::{
    now_unix_secs, NostrEvent, NostrPool, DEFAULT_RELAYS, LEGACY_REJECTING_DEFAULT_RELAYS,
};
use crate::p2p::{OutboundSignal, P2pIncomingEvent, P2pNode};
use crate::social::valid_avatar_sha256;
use crate::storage::Storage;
use crate::vault::{AccountSecrets, SecretVault};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, Notify};

mod accounts;
mod ai;
mod avatar;
mod commands;
mod connections;
mod contacts;
mod delivery;
mod groups;
mod inbound;
mod interactions;
mod mail_inbox;
mod media;
pub(crate) mod mentions;
mod messages;
mod network;
mod outbox;
mod profile_sync;
mod profiles;
mod routing;
mod social_inbox;
mod stickers;
#[cfg(test)]
mod tests;
mod voice;

pub use routing::{classify_content_kind, decide_transport, plan_route, RoutePlan};

trait EngineLock<T> {
    fn guard(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T> EngineLock<T> for Mutex<T> {
    fn guard(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().expect("engine mutex poisoned")
    }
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
    hosted_bots: Arc<Mutex<ai::HostedBotsState>>,
    voice: Arc<Mutex<voice::Calls>>,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
    nostr_pool: Arc<Mutex<Option<NostrPool>>>,
    p2p_node: Arc<Mutex<Option<Arc<P2pNode>>>>,
    incoming_nostr_live_tx: mpsc::UnboundedSender<NostrEvent>,
    incoming_nostr_hist_tx: mpsc::UnboundedSender<NostrEvent>,
    outbound_signal_tx: mpsc::UnboundedSender<OutboundSignal>,
    incoming_p2p_tx: mpsc::UnboundedSender<P2pIncomingEvent>,
    last_smtp_sent: Arc<Mutex<Option<Instant>>>,
    email_sync_lock: Arc<tokio::sync::Mutex<()>>,
    email_poll_wakeup: Arc<Notify>,
    outbox_wakeup: Arc<Notify>,
    p2p_prewarm_cooldown: Arc<Mutex<HashMap<String, Instant>>>,
    p2p_fail_cooldown: Arc<Mutex<HashMap<String, connections::P2pFailureRecord>>>,
    typing_cooldown: Arc<Mutex<HashMap<String, Instant>>>,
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

        // 若该账号尚无任何 Relay，自动写入默认国内直连可发可收中继；
        // 老账号升级时执行一次性无损迁移：移除旧默认中实测拒收 CN/非白名单的地址并补齐可用默认中继（保留用户自定义中继）。
        let existing_relays = storage.list_relays().map_err(|e| e.to_string())?;
        if existing_relays.is_empty() {
            for r in DEFAULT_RELAYS {
                let _ = storage.upsert_relay(r, true);
            }
            let _ = storage.set_meta("default_relays_migrated_v2", "1");
        } else if storage
            .get_meta("default_relays_migrated_v2")
            .ok()
            .flatten()
            .as_deref()
            != Some("1")
        {
            for bad in LEGACY_REJECTING_DEFAULT_RELAYS {
                let _ = storage.remove_relay(bad);
            }
            for r in DEFAULT_RELAYS {
                let _ = storage.upsert_relay(r, true);
            }
            let _ = storage.set_meta("default_relays_migrated_v2", "1");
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

        storage
            .recover_interrupted_messages()
            .map_err(|err| err.to_string())?;
        let storage = Arc::new(Mutex::new(storage));
        let keys = Arc::new(Mutex::new(keys));
        let secrets = Arc::new(Mutex::new(secrets));
        let registry = Arc::new(Mutex::new(reg));
        let active_account_dir = Arc::new(Mutex::new(active_dir));
        let events = Arc::new(Mutex::new(VecDeque::with_capacity(256)));
        let nostr_pool = Arc::new(Mutex::new(None));
        let p2p_node = Arc::new(Mutex::new(None));
        let (incoming_nostr_live_tx, incoming_nostr_live_rx) = mpsc::unbounded_channel();
        let (incoming_nostr_hist_tx, incoming_nostr_hist_rx) = mpsc::unbounded_channel();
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
            hosted_bots: Arc::new(Mutex::new(ai::HostedBotsState::default())),
            voice: Arc::default(),
            events,
            nostr_pool,
            p2p_node,
            incoming_nostr_live_tx,
            incoming_nostr_hist_tx,
            outbound_signal_tx,
            incoming_p2p_tx,
            last_smtp_sent: Arc::new(Mutex::new(None)),
            email_sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            email_poll_wakeup: Arc::new(Notify::new()),
            outbox_wakeup: Arc::new(Notify::new()),
            p2p_prewarm_cooldown: Arc::new(Mutex::new(HashMap::new())),
            p2p_fail_cooldown: Arc::new(Mutex::new(HashMap::new())),
            typing_cooldown: Arc::new(Mutex::new(HashMap::new())),
        };

        engine.reload_hosted_bots();
        engine.spawn_nostr_consumer(incoming_nostr_live_rx, incoming_nostr_hist_rx);
        engine.spawn_p2p_signal_forwarder(outbound_signal_rx);
        engine.spawn_p2p_consumer(incoming_p2p_rx);
        engine.restart_nostr_pool();
        engine.restart_p2p_node();
        engine.spawn_email_poller();
        engine.spawn_outbox_worker();
        Ok(engine)
    }

    fn load_hydrated_email_config(&self) -> Result<EmailConfig, String> {
        let mut cfg = self
            .storage
            .guard()
            .load_email_config()
            .map_err(|e| e.to_string())?;
        let auth = self.secrets.guard().email_auth_code.clone();
        if !auth.is_empty() {
            cfg.auth_code = auth;
        }
        Ok(cfg)
    }

    /// 切换到另一个独立账号目录（完整停止旧连接池、换入新库与保险箱、重启 Nostr/P2P）。
    fn switch_active_account(&self, target_pubkey_hex: &str) -> Result<Identity, String> {
        let target_summary = {
            let reg = self.registry.guard();
            reg.find(target_pubkey_hex)
                .cloned()
                .ok_or_else(|| "目标账号不存在".to_string())?
        };
        let target_dir = account_dir(&self.root_dir, target_pubkey_hex);
        let (new_st, new_kp, new_sec) =
            Self::open_account_store(&self.vault, &target_dir, None, &target_summary.display_name)?;
        new_st
            .recover_interrupted_messages()
            .map_err(|err| err.to_string())?;

        // 先停止旧账号的网络连接，避免旧账号回调混入新账号存储
        if let Some(old_p2p) = self.p2p_node.guard().take() {
            old_p2p.shutdown();
        }
        if let Some(old_pool) = self.nostr_pool.guard().take() {
            old_pool.shutdown();
        }

        {
            *self.storage.guard() = new_st;
            *self.keys.guard() = new_kp.clone();
            *self.secrets.guard() = new_sec;
            *self.active_account_dir.guard() = target_dir.clone();
            *self.voice.guard() = voice::Calls::default();
        }

        {
            let mut reg = self.registry.guard();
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

        self.p2p_fail_cooldown.guard().clear();
        self.typing_cooldown.guard().clear();
        self.reload_hosted_bots();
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
        let kp = self.keys.guard().clone();
        let pk = kp.pubkey_hex();
        let (display_name, avatar_sha256, avatar_path) = {
            let st = self.storage.guard();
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
            let avatar_path = st.avatar_path(avatar_sha256.as_deref());
            (display_name, avatar_sha256, avatar_path)
        };
        let local_note = self
            .registry
            .guard()
            .find(&pk)
            .map(|a| a.local_note.clone())
            .unwrap_or_default();
        let acc_dir = self
            .active_account_dir
            .guard()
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

    fn push_event(events: &Arc<Mutex<VecDeque<CoreEvent>>>, ev: CoreEvent) {
        let mut q = events.guard();
        if q.len() >= 512 {
            let has_overflow = q.iter().any(|e| matches!(e, CoreEvent::QueueOverflow));
            let target_len = if has_overflow { 511 } else { 510 };
            while q.len() > target_len {
                // 尽量保留 AccountSwitched 等状态切换锚点
                if let Some(pos) = q.iter().position(|e| {
                    !matches!(
                        e,
                        CoreEvent::AccountSwitched { .. } | CoreEvent::QueueOverflow
                    )
                }) {
                    q.remove(pos);
                } else {
                    q.pop_front();
                }
            }
            if !has_overflow {
                q.push_back(CoreEvent::QueueOverflow);
            }
        }
        q.push_back(ev);
    }

    pub fn poll_events(&self) -> Vec<CoreEvent> {
        let mut q = self.events.guard();
        q.drain(..).collect()
    }

    pub fn shutdown(&self) {
        if let Some(node) = self.p2p_node.guard().take() {
            node.shutdown();
        }
        if let Some(pool) = self.nostr_pool.guard().take() {
            pool.shutdown();
        }
    }
}
