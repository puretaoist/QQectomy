//! Nostr 协议主力引擎：NIP-01 事件签名/校验 + NIP-17/NIP-59（Gift Wrap 端到端加密私聊与小群）
//! + 基于 `rust-nostr` (`nostr-sdk`, MIT) 的多中继连接池、NIP-42 自动鉴权、
//! NIP-17 (`kind: 10050`) 收件箱路由与 NIP-77 Negentropy 离线增量同步。

mod batches;
pub use self::batches::{PublishError, RelayFailure, RelayFailureKind};
use self::batches::{aggregate_failures, classify_sdk_send_error, clean_relay_reason, Completion};
use crate::crypto::{
    nip44_conversation_key, nip44_decrypt, nip44_encrypt, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use crate::models::RelayStatus;
use async_wsocket::Message as SdkWsMessage;
use futures_util::stream::{FuturesUnordered, SplitSink};
use futures_util::{Sink, SinkExt, StreamExt};
use nostr_sdk::authenticator::SignerAuthenticator;
use nostr_sdk::client::{Client, ClientNotification};
use nostr_sdk::error::Error as SdkError;
use nostr_sdk::monitor::{Monitor, MonitorNotification};
use nostr_sdk::prelude::{
    Event as SdkEvent, EventId, Filter, FinalizeEvent, InboxRelayList, Keys as SdkKeys, Kind,
    PublicKey as SdkPublicKey, RelayMessage, RelayUrl, SecretKey as SdkSecretKey, SubscriptionId,
    Timestamp, Url,
};
use nostr_sdk::proxy::Proxy as SdkProxy;
use nostr_sdk::relay::{
    Relay, RelayCapabilities, RelayStatus as SdkRelayStatus, SleepWhenIdle, SyncDirection,
    SyncOptions,
};
use nostr_sdk::transport::websocket::{WebSocketSink, WebSocketStream, WebSocketTransport};
use rand::Rng;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{
    client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream as TungsteniteStream,
};

/// 经国内零代理直连真刀真枪端到端实测（`kind: 1059` 发送 OK + 对端实时实收 + 8×5KiB 突发零拒收 + `kind: 10050` 可写）的低延迟默认公共中继。
pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://relay.minibits.cash",
    "wss://nostr.azzamo.net",
    "wss://relay.angor.io",
    "wss://relay.nostr.wirednet.jp",
    "wss://nostr.data.haus",
];

/// 旧版默认中继中经实测对国内 IP 或非白名单账号直接拒收的地址（用于老账号一次性无损迁移）。
pub(crate) const LEGACY_REJECTING_DEFAULT_RELAYS: &[&str] = &[
    "wss://nostr.lopp.social",
    "wss://relay.noderunners.network",
    "wss://yabu.me",
];

/// NIP-59 外层随机回拨最多 48h，额外加 1h 容忍跨设备时钟偏差，防止慢时钟发送的消息被 `since` 漏滤。
const NOSTR_LIVE_OVERLAP_SECS: i64 = 176_400;
const NOSTR_LIVE_LIMIT: usize = 500;
const NOSTR_HIST_DEFAULT_LOOKBACK_SECS: i64 = 7 * 86_400;
const NOSTR_HIST_MAX_LOOKBACK_SECS: i64 = 30 * 86_400;
const NOSTR_HIST_FALLBACK_LIMIT: usize = 500;
const NOSTR_LIVE_SUB_ID: &str = "echo_live";

/// 对端 `kind: 10050` 收件箱中继缓存配置。
const INBOX_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const INBOX_CACHE_MISS_TTL: Duration = Duration::from_secs(3 * 60);
const INBOX_CACHE_MAX_ENTRIES: usize = 256;
const MAX_PEER_INBOX_RELAYS: usize = 2;

#[derive(Debug, Error)]
pub enum NostrError {
    #[error("加密错误: {0}")]
    Crypto(String),
    #[error("序列化错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("没有可用的 Nostr Relay 连接")]
    NoConnectedRelay,
}

/// NIP-01 标准事件结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrEvent {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: String,
}

/// NIP-59 无签名 Rumor（内层真实消息）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrRumor {
    pub id: String,
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u16,
    pub tags: Vec<Vec<String>>,
    pub content: String,
}

/// 解包后的私聊/加密小群消息。
#[derive(Debug, Clone)]
pub struct DecryptedNostrMessage {
    pub rumor_id: String,
    pub message_id: Option<String>,
    pub sender_pubkey: String,
    pub recipient_pubkeys: Vec<String>,
    pub group_id: Option<String>,
    pub group_title: Option<String>,
    pub content: String,
    pub created_at: i64,
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 计算 NIP-01 事件 ID（32 字节 SHA-256）。
pub fn compute_event_id(
    pubkey: &str,
    created_at: i64,
    kind: u16,
    tags: &[Vec<String>],
    content: &str,
) -> Result<[u8; 32], NostrError> {
    let serialized = serde_json::to_string(&json!([0, pubkey, created_at, kind, tags, content]))?;
    let mut h = Sha256::new();
    h.update(serialized.as_bytes());
    Ok(h.finalize().into())
}

pub fn sign_event(
    kp: &EchoKeyPair,
    kind: u16,
    tags: Vec<Vec<String>>,
    content: String,
    created_at: i64,
) -> Result<NostrEvent, NostrError> {
    let pubkey = kp.pubkey_hex();
    let id_bytes = compute_event_id(&pubkey, created_at, kind, &tags, &content)?;
    let sig = kp
        .sign_schnorr(&id_bytes)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    Ok(NostrEvent {
        id: hex::encode(id_bytes),
        pubkey,
        created_at,
        kind,
        tags,
        content,
        sig,
    })
}

pub fn verify_event(ev: &NostrEvent) -> bool {
    let Ok(id_bytes) = compute_event_id(&ev.pubkey, ev.created_at, ev.kind, &ev.tags, &ev.content)
    else {
        return false;
    };
    if hex::encode(id_bytes) != ev.id {
        return false;
    }
    verify_schnorr(&ev.pubkey, &id_bytes, &ev.sig)
}

/// 构造 NIP-17 + NIP-59 加密消息（Rumor kind 14 -> Seal kind 13 -> Gift Wrap kind 1059）。
///
/// 返回 `(rumor_id, Vec<NostrEvent>)`：为每个接收方（含自己一份用于多端同步）各生成一个 Gift Wrap。
pub fn build_nip17_gift_wraps(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_ext(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        None,
        true,
    )
}

/// 扩展版 NIP-17 加密构造：支持注入跨通道统一 `echo-mid` 消息 ID 与控制是否给自己生成同步副本（P2P 信令不发给自己）。
pub fn build_nip17_gift_wraps_ext(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    build_nip17_gift_wraps_at(
        sender,
        recipients_hex,
        content,
        group_id,
        group_title,
        message_id,
        include_self,
        now_unix_secs(),
    )
}

// 分片、降级与重试沿用原消息时间，外层事件仍使用本次投递时间。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_nip17_gift_wraps_at(
    sender: &EchoKeyPair,
    recipients_hex: &[String],
    content: &str,
    group_id: Option<&str>,
    group_title: Option<&str>,
    message_id: Option<&str>,
    include_self: bool,
    created_at: i64,
) -> Result<(String, Vec<NostrEvent>), NostrError> {
    let now = now_unix_secs();
    let mut tags: Vec<Vec<String>> = recipients_hex
        .iter()
        .map(|pk| vec!["p".to_string(), pk.clone()])
        .collect();
    if let Some(gid) = group_id {
        tags.push(vec!["echo-group".to_string(), gid.to_string()]);
    }
    if let Some(title) = group_title {
        tags.push(vec!["subject".to_string(), title.to_string()]);
    }
    if let Some(mid) = message_id {
        tags.push(vec!["echo-mid".to_string(), mid.to_string()]);
    }
    let sender_pk = sender.pubkey_hex();
    let rumor_id_bytes = compute_event_id(&sender_pk, created_at, 14, &tags, content)?;
    let rumor_id = hex::encode(rumor_id_bytes);
    let rumor = NostrRumor {
        id: rumor_id.clone(),
        pubkey: sender_pk.clone(),
        created_at,
        kind: 14,
        tags,
        content: content.to_string(),
    };
    let rumor_json = serde_json::to_string(&rumor)?;

    let mut targets: Vec<String> = recipients_hex.to_vec();
    if include_self && !targets.iter().any(|p| p == &sender_pk) {
        targets.push(sender_pk);
    }

    let mut wraps = Vec::with_capacity(targets.len());
    let mut rng = rand::thread_rng();
    for target_hex in targets {
        let target_pk =
            parse_pubkey(&target_hex).map_err(|e| NostrError::Crypto(e.to_string()))?;

        // 1. Seal (kind 13)：真实发送者私钥与接收方公钥 NIP-44 加密 Rumor
        let seal_key = nip44_conversation_key(&sender.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_content = nip44_encrypt(&seal_key, &rumor_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let seal_ts = now - rng.gen_range(0..=172_800);
        let seal = sign_event(sender, 13, vec![], seal_content, seal_ts)?;
        let seal_json = serde_json::to_string(&seal)?;

        // 2. Gift Wrap (kind 1059)：一次性随机密钥加密 Seal，隐藏元数据关系图
        let ephemeral = EchoKeyPair::generate();
        let wrap_key = nip44_conversation_key(&ephemeral.secret_bytes(), &target_pk)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_content = nip44_encrypt(&wrap_key, &seal_json)
            .map_err(|e| NostrError::Crypto(e.to_string()))?;
        let wrap_ts = now - rng.gen_range(0..=172_800);
        let wrap = sign_event(
            &ephemeral,
            1059,
            vec![vec!["p".to_string(), target_hex]],
            wrap_content,
            wrap_ts,
        )?;
        wraps.push(wrap);
    }

    Ok((rumor_id, wraps))
}

/// 解包收到的 kind 1059 Gift Wrap，严格校验 Seal 签名与 Rumor 发送者一致性（防伪造）。
pub fn unwrap_nip17_gift_wrap(
    my_keys: &EchoKeyPair,
    wrap: &NostrEvent,
) -> Result<DecryptedNostrMessage, NostrError> {
    if wrap.kind != 1059 || !verify_event(wrap) {
        return Err(NostrError::Crypto("Gift Wrap 签名或 kind 无效".to_string()));
    }
    let eph_pk = parse_pubkey(&wrap.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let wrap_key = nip44_conversation_key(&my_keys.secret_bytes(), &eph_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_json = nip44_decrypt(&wrap_key, &wrap.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal: NostrEvent = serde_json::from_str(&seal_json)?;
    if seal.kind != 13 || !verify_event(&seal) {
        return Err(NostrError::Crypto("Seal 签名或 kind 无效".to_string()));
    }

    let sender_pk = parse_pubkey(&seal.pubkey).map_err(|e| NostrError::Crypto(e.to_string()))?;
    let seal_key = nip44_conversation_key(&my_keys.secret_bytes(), &sender_pk)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor_json = nip44_decrypt(&seal_key, &seal.content)
        .map_err(|e| NostrError::Crypto(e.to_string()))?;
    let rumor: NostrRumor = serde_json::from_str(&rumor_json)?;

    // 关键安全校验：Rumor 类型必须为 14、发送者等于已验签 Seal 发送者，且 id 与规范哈希一致
    if rumor.kind != 14 || rumor.pubkey != seal.pubkey {
        return Err(NostrError::Crypto(
            "Rumor 类型或发送者与 Seal 不匹配".to_string(),
        ));
    }
    let expected_rumor_id = hex::encode(compute_event_id(
        &rumor.pubkey,
        rumor.created_at,
        rumor.kind,
        &rumor.tags,
        &rumor.content,
    )?);
    if rumor.id != expected_rumor_id {
        return Err(NostrError::Crypto("Rumor ID 哈希校验失败".to_string()));
    }

    let mut recipients = Vec::new();
    let mut group_id = None;
    let mut group_title = None;
    let mut message_id = None;
    for tag in &rumor.tags {
        if tag.len() >= 2 {
            match tag[0].as_str() {
                "p" => recipients.push(tag[1].clone()),
                "echo-group" => group_id = Some(tag[1].clone()),
                "subject" => group_title = Some(tag[1].clone()),
                "echo-mid" => message_id = Some(tag[1].clone()),
                _ => {}
            }
        }
    }

    Ok(DecryptedNostrMessage {
        rumor_id: rumor.id,
        message_id,
        sender_pubkey: rumor.pubkey,
        recipient_pubkeys: recipients,
        group_id,
        group_title,
        content: rumor.content,
        created_at: rumor.created_at,
    })
}

fn to_sdk_keys(kp: &EchoKeyPair) -> Result<SdkKeys, NostrError> {
    let sk = SdkSecretKey::from_slice(&kp.secret_bytes())
        .map_err(|e| NostrError::Crypto(format!("转换 Nostr 私钥失败: {e}")))?;
    Ok(SdkKeys::new(sk))
}

fn to_sdk_event(ev: &NostrEvent) -> Result<SdkEvent, NostrError> {
    let json = serde_json::to_string(ev)?;
    SdkEvent::from_json(json).map_err(|e| NostrError::Crypto(format!("转换 Nostr 事件失败: {e}")))
}

fn from_sdk_event(ev: &SdkEvent) -> NostrEvent {
    NostrEvent {
        id: ev.id.to_hex(),
        pubkey: ev.pubkey.to_hex(),
        created_at: ev.created_at.as_secs() as i64,
        kind: ev.kind.as_u16(),
        tags: ev.tags.iter().map(|t| t.as_slice().to_vec()).collect(),
        content: ev.content.clone(),
        sig: ev.sig.to_string(),
    }
}

fn first_recipient_pubkey(ev: &NostrEvent) -> Option<&str> {
    ev.tags.iter().find_map(|tag| {
        if tag.first().map(String::as_str) == Some("p") {
            tag.get(1).map(String::as_str)
        } else {
            None
        }
    })
}

/// 从 NIP-17 `kind: 10050` 事件中提取合法且去重的 `wss://` 收件箱中继列表。
fn extract_inbox_relays(ev: &SdkEvent) -> Vec<RelayUrl> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tag in ev.tags.iter() {
        let slice = tag.as_slice();
        if slice.first().map(String::as_str) == Some("relay") {
            if let Some(raw) = slice.get(1) {
                if let Ok(url) = RelayUrl::parse(raw.trim()) {
                    if url.scheme().is_secure() && !url.is_local_addr() && seen.insert(url.clone())
                    {
                        out.push(url);
                        if out.len() >= MAX_PEER_INBOX_RELAYS {
                            break;
                        }
                    }
                }
            }
        }
    }
    out
}

// 同一接收者有多个外层事件时是分片批次，单条群消息仍可走快速并发路径。
fn is_bulk(events: &[NostrEvent]) -> bool {
    let mut recipients = HashSet::new();
    for event in events {
        for tag in &event.tags {
            if let [key, peer, ..] = tag.as_slice() {
                if key == "p" && !recipients.insert(peer) {
                    return true;
                }
            }
        }
    }
    false
}

/// 为大流量分片（bulk）按健康度与实测 RTT 选择最快的 2~3 个中继，减少上行放大与限流。
fn select_bulk_relays(connected: &[RelayStatus]) -> Vec<String> {
    let mut ranked: Vec<&RelayStatus> = connected.iter().collect();
    ranked.sort_by(|a, b| {
        a.last_error
            .is_some()
            .cmp(&b.last_error.is_some())
            .then_with(|| a.rtt_ms.unwrap_or(5_000).cmp(&b.rtt_ms.unwrap_or(5_000)))
            .then_with(|| a.url.cmp(&b.url))
    });
    let limit = if ranked.len() >= 4 {
        3
    } else {
        ranked.len().min(2)
    };
    ranked
        .into_iter()
        .take(limit)
        .map(|r| r.url.clone())
        .collect()
}

fn calc_hist_since(now: i64, cursor: Option<i64>) -> i64 {
    let min_since = now.saturating_sub(NOSTR_HIST_MAX_LOOKBACK_SECS);
    let raw = match cursor.filter(|&ts| ts > 0) {
        Some(ts) => ts.saturating_sub(NOSTR_LIVE_OVERLAP_SECS),
        None => now.saturating_sub(NOSTR_HIST_DEFAULT_LOOKBACK_SECS),
    };
    raw.max(min_since).max(0)
}

#[derive(Debug, Clone)]
struct InboxCacheEntry {
    relays: Vec<RelayUrl>,
    expires_at: Instant,
}

#[derive(Default)]
struct PeerInboxCache {
    entries: HashMap<String, InboxCacheEntry>,
    in_flight: HashSet<String>,
}

impl PeerInboxCache {
    fn get_cached(&self, peer_hex: &str, now: Instant) -> Option<Vec<RelayUrl>> {
        self.entries
            .get(peer_hex)
            .filter(|e| now < e.expires_at)
            .map(|e| e.relays.clone())
    }

    fn begin_lookup(&mut self, peer_hex: &str, now: Instant) -> bool {
        if self.entries.get(peer_hex).is_some_and(|e| now < e.expires_at) {
            return false;
        }
        self.in_flight.insert(peer_hex.to_owned())
    }

    fn finish_lookup(&mut self, peer_hex: &str, relays: Vec<RelayUrl>, now: Instant) {
        self.in_flight.remove(peer_hex);
        if self.entries.len() >= INBOX_CACHE_MAX_ENTRIES {
            self.entries.retain(|_, e| now < e.expires_at);
        }
        let ttl = if relays.is_empty() {
            INBOX_CACHE_MISS_TTL
        } else {
            INBOX_CACHE_TTL
        };
        self.entries.insert(
            peer_hex.to_owned(),
            InboxCacheEntry {
                relays,
                expires_at: now + ttl,
            },
        );
    }
}

/// 多 Relay 异步连接池句柄（基于 `rust-nostr` `Client`）。
pub struct NostrPool {
    client: Client,
    statuses: Arc<Mutex<HashMap<String, RelayStatus>>>,
    display_to_url: Arc<HashMap<String, RelayUrl>>,
    peer_inboxes: Arc<Mutex<PeerInboxCache>>,
    stop_tx: broadcast::Sender<()>,
    runtime: tokio::runtime::Handle,
    my_pubkey: String,
}

impl NostrPool {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        my_keys: EchoKeyPair,
        relays: Vec<RelayStatus>,
        proxy_url: Option<String>,
        relay_cursors: HashMap<String, i64>,
        fallback_sync_cursor: Option<i64>,
        incoming_live_tx: mpsc::UnboundedSender<NostrEvent>,
        incoming_hist_tx: mpsc::UnboundedSender<NostrEvent>,
        on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
        on_sync_cursor: Arc<dyn Fn(&str, i64) + Send + Sync>,
    ) -> Self {
        let sdk_keys = to_sdk_keys(&my_keys).unwrap_or_else(|_| SdkKeys::generate());
        let my_sdk_pk = sdk_keys.public_key();
        let my_pubkey = my_keys.pubkey_hex();

        let monitor = Monitor::new(128);
        let mut monitor_rx = monitor.subscribe();

        let mut builder = Client::builder()
            .authenticator(SignerAuthenticator::new(sdk_keys.clone()))
            .monitor(monitor)
            .connect_timeout(Duration::from_secs(12));

        if let Some(target) = resolve_effective_proxy(proxy_url.as_deref()) {
            match target {
                ProxyTarget::Socks5(ref host, port) => {
                    if let Ok(ip) = host.parse::<IpAddr>() {
                        builder = builder.proxy(SdkProxy::all(SocketAddr::new(ip, port)));
                    } else {
                        builder = builder.websocket_transport(ProxyWsTransport::new(target));
                    }
                }
                ProxyTarget::HttpConnect(_, _) => {
                    builder = builder.websocket_transport(ProxyWsTransport::new(target));
                }
            }
        }

        let client = builder.build();
        let mut notifications = client.notifications();

        let (stop_tx, _) = broadcast::channel::<()>(8);
        let statuses = Arc::new(Mutex::new(HashMap::new()));
        let mut display_to_url_map: HashMap<String, RelayUrl> = HashMap::new();
        let mut url_to_display_map: HashMap<RelayUrl, String> = HashMap::new();
        let mut enabled_urls: Vec<RelayUrl> = Vec::new();

        for mut r in relays {
            r.connected = false;
            r.rtt_ms = None;
            if r.enabled {
                match RelayUrl::parse(r.url.trim()) {
                    Ok(parsed) => {
                        r.last_error = None;
                        display_to_url_map.insert(r.url.clone(), parsed.clone());
                        url_to_display_map.insert(parsed.clone(), r.url.clone());
                        enabled_urls.push(parsed);
                    }
                    Err(e) => {
                        r.last_error = Some(format!("中继地址无效: {e}"));
                    }
                }
            }
            statuses.lock().unwrap().insert(r.url.clone(), r);
        }

        let display_to_url = Arc::new(display_to_url_map);
        let url_to_display = Arc::new(url_to_display_map);
        let peer_inboxes = Arc::new(Mutex::new(PeerInboxCache::default()));
        let live_eose_relays: Arc<Mutex<HashSet<RelayUrl>>> =
            Arc::new(Mutex::new(HashSet::new()));
        let seen_wrap_items: Arc<Mutex<HashMap<EventId, Timestamp>>> =
            Arc::new(Mutex::new(HashMap::with_capacity(256)));

        // 若所有配置中继均被禁用或地址无效，Monitor 不会触发变更，主动推一次初始快照给 UI
        if enabled_urls.is_empty() {
            let mut snapshot: Vec<RelayStatus> =
                statuses.lock().unwrap().values().cloned().collect();
            snapshot.sort_by(|a, b| a.url.cmp(&b.url));
            on_status(snapshot);
        }

        // 1. 后台初始化：注册所有启用中继并开始并发连接（Happy Eyeballs + 自动重连）
        {
            let client_init = client.clone();
            let urls_init = enabled_urls.clone();
            rt.spawn(async move {
                for url in urls_init {
                    let _ = client_init
                        .add_relay(url)
                        .capabilities(RelayCapabilities::READ | RelayCapabilities::WRITE)
                        .retry_interval(Duration::from_secs(4))
                        .adjust_retry_interval(true)
                        .await;
                }
                client_init.connect().await;
            });
        }

        // 2. 通知流消费任务：将 `nostr-sdk` 已验签且跨中继去重的 Gift Wrap 路由到 live/hist 通道
        {
            let live_tx = incoming_live_tx;
            let hist_tx = incoming_hist_tx;
            let statuses_msg = statuses.clone();
            let url_map_msg = url_to_display.clone();
            let on_status_msg = on_status.clone();
            let eose_msg = live_eose_relays.clone();
            let seen_msg = seen_wrap_items.clone();
            let mut stop_notif = stop_tx.subscribe();
            let live_sub = SubscriptionId::new(NOSTR_LIVE_SUB_ID);
            rt.spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop_notif.recv() => break,
                        next = notifications.next() => {
                            let Some(notif) = next else { break };
                            match notif {
                                ClientNotification::Event {
                                    relay_url,
                                    subscription_id,
                                    event,
                                } => {
                                    if event.kind == Kind::GiftWrap {
                                        {
                                            let mut seen = seen_msg.lock().unwrap();
                                            if seen.len() >= 4096 {
                                                seen.clear();
                                            }
                                            seen.insert(event.id, event.created_at);
                                        }
                                        let converted = from_sdk_event(&event);
                                        // 仅当该中继的 echo_live 已完成 EOSE 之后到达的事件才视为实时消息，
                                        // 防止刚连上时的 49h 存量事件触发旧消息回执风暴
                                        let is_live = subscription_id == live_sub
                                            && eose_msg.lock().unwrap().contains(&relay_url);
                                        if is_live {
                                            let _ = live_tx.send(converted);
                                        } else {
                                            let _ = hist_tx.send(converted);
                                        }
                                    }
                                }
                                ClientNotification::Message { relay_url, message } => {
                                    match *message {
                                        RelayMessage::EndOfStoredEvents(sub_id)
                                            if sub_id.as_ref() == &live_sub =>
                                        {
                                            eose_msg.lock().unwrap().insert(relay_url);
                                        }
                                        RelayMessage::Notice(notice) => {
                                            if let Some(display) = url_map_msg.get(&relay_url) {
                                                let detail = format!(
                                                    "中继通知 — {}",
                                                    clean_relay_reason(notice.as_ref())
                                                );
                                                set_relay_notice(
                                                    &statuses_msg,
                                                    display,
                                                    detail,
                                                    &on_status_msg,
                                                );
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                ClientNotification::Shutdown => break,
                            }
                        }
                    }
                }
            });
        }

        // 3. Monitor 状态同步 + 自动 live 订阅 + NIP-77 Negentropy 离线补拉 + kind: 10050 发布 + RTT 刷新
        {
            let client_mon = client.clone();
            let statuses_mon = statuses.clone();
            let url_map_mon = url_to_display.clone();
            let on_status_mon = on_status.clone();
            let on_cursor_mon = on_sync_cursor.clone();
            let eose_mon = live_eose_relays;
            let seen_mon = seen_wrap_items;
            let mut stop_mon = stop_tx.subscribe();
            let rt_mon = rt.clone();
            let live_sub = SubscriptionId::new(NOSTR_LIVE_SUB_ID);
            // 仅对外宣告合法的公开 wss:// 收件箱中继（过滤本地/非加密地址）
            let my_inbox_event: Option<Arc<SdkEvent>> = {
                let public_urls: Vec<RelayUrl> = enabled_urls
                    .into_iter()
                    .filter(|u| u.scheme().is_secure() && !u.is_local_addr())
                    .collect();
                if public_urls.is_empty() {
                    None
                } else {
                    InboxRelayList::new(public_urls)
                        .finalize(&sdk_keys)
                        .ok()
                        .map(Arc::new)
                }
            };
            let syncing_relays: Arc<Mutex<HashSet<RelayUrl>>> =
                Arc::new(Mutex::new(HashSet::new()));
            let inbox_sent_relays: Arc<Mutex<HashSet<RelayUrl>>> =
                Arc::new(Mutex::new(HashSet::new()));
            let relay_cursors = Arc::new(Mutex::new(relay_cursors));
            rt.spawn(async move {
                let mut rtt_tick = tokio::time::interval(Duration::from_secs(15));
                rtt_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = stop_mon.recv() => break,
                        _ = rtt_tick.tick() => {
                            let relays_map = client_mon.relays().await;
                            for (url, relay) in relays_map {
                                if let Some(display) = url_map_mon.get(&url) {
                                    if let Some(lat) = relay.stats().latency() {
                                        let ms = lat.as_millis().min(u64::MAX as u128) as u64;
                                        update_relay_rtt(&statuses_mon, display, ms, &on_status_mon);
                                    }
                                }
                            }
                        }
                        recv = monitor_rx.recv() => {
                            let Ok(MonitorNotification::StatusChanged { relay_url, status }) = recv else {
                                if matches!(recv, Err(broadcast::error::RecvError::Closed)) {
                                    break;
                                }
                                continue;
                            };
                            let Some(display) = url_map_mon.get(&relay_url).cloned() else {
                                continue;
                            };
                            let (connected, err_text, clear_rtt) = match status {
                                SdkRelayStatus::Connected => (true, None, false),
                                SdkRelayStatus::Connecting | SdkRelayStatus::Pending => {
                                    (false, Some("正在连接中继…".to_owned()), false)
                                }
                                SdkRelayStatus::Disconnected => {
                                    (false, Some("连接已断开，等待自动重连".to_owned()), true)
                                }
                                SdkRelayStatus::Banned => {
                                    (false, Some("中继被暂时禁用".to_owned()), true)
                                }
                                SdkRelayStatus::Terminated | SdkRelayStatus::Shutdown => {
                                    (false, Some("连接已关闭".to_owned()), true)
                                }
                                SdkRelayStatus::Initialized | SdkRelayStatus::Sleeping => {
                                    (false, None, false)
                                }
                            };
                            if !connected {
                                eose_mon.lock().unwrap().remove(&relay_url);
                            }
                            update_relay_status(
                                &statuses_mon,
                                &display,
                                connected,
                                err_text,
                                clear_rtt.then_some(None),
                                &on_status_mon,
                            );

                            if connected {
                                let c_sync = client_mon.clone();
                                let url_sync = relay_url.clone();
                                let display_sync = display.clone();
                                let sub_id_sync = live_sub.clone();
                                let cursors_sync = relay_cursors.clone();
                                let on_cur = on_cursor_mon.clone();
                                let syncing_guard = syncing_relays.clone();
                                let seen_sync = seen_mon.clone();
                                let inbox_ev = my_inbox_event.clone();
                                let inbox_sent = inbox_sent_relays.clone();
                                rt_mon.spawn(async move {
                                    let Ok(Some(relay)) = c_sync.relay(&url_sync).await else {
                                        return;
                                    };
                                    // 每个配置中继首次连通时各自上报一次 NIP-17 kind: 10050 收件箱列表
                                    if let Some(ev) = inbox_ev {
                                        if inbox_sent.lock().unwrap().insert(url_sync.clone()) {
                                            let r_pub = relay.clone();
                                            tokio::spawn(async move {
                                                let _ = r_pub
                                                    .send_event(&ev)
                                                    .ok_timeout(Duration::from_secs(6))
                                                    .await;
                                            });
                                        }
                                    }

                                    // 仅在该中继尚未持有 echo_live 订阅时注册一次（重连时 SDK 会自动 resubscribe）
                                    if relay.subscription(&sub_id_sync).await.is_none() {
                                        let now = now_unix_secs();
                                        let live_since =
                                            now.saturating_sub(NOSTR_LIVE_OVERLAP_SECS).max(0) as u64;
                                        let live_filter = Filter::new()
                                            .kind(Kind::GiftWrap)
                                            .pubkey(my_sdk_pk)
                                            .since(Timestamp::from_secs(live_since))
                                            .limit(NOSTR_LIVE_LIMIT);
                                        let _ = relay
                                            .subscribe(vec![live_filter])
                                            .with_id(sub_id_sync)
                                            .await;
                                    }

                                    // RAII 保护：防止同一中继并发重入历史同步，且任务提前取消时必释放
                                    let Some(_guard) =
                                        SyncSlotGuard::try_acquire(&syncing_guard, url_sync.clone())
                                    else {
                                        return;
                                    };
                                    // 错峰 600ms，优先让实时消息与正在发出的 EVENT/OK 跑通
                                    tokio::time::sleep(Duration::from_millis(600)).await;
                                    if relay.status().is_connected() {
                                        let cursor_val = cursors_sync
                                            .lock()
                                            .unwrap()
                                            .get(&display_sync)
                                            .copied()
                                            .or(fallback_sync_cursor);
                                        let known_items: Vec<(EventId, Timestamp)> = seen_sync
                                            .lock()
                                            .unwrap()
                                            .iter()
                                            .map(|(id, ts)| (*id, *ts))
                                            .collect();
                                        if let Some(new_cursor) = run_relay_history_sync(
                                            &relay,
                                            my_sdk_pk,
                                            cursor_val,
                                            known_items,
                                        )
                                        .await
                                        {
                                            cursors_sync
                                                .lock()
                                                .unwrap()
                                                .insert(display_sync.clone(), new_cursor);
                                            on_cur(&display_sync, new_cursor);
                                        }
                                    }
                                });
                            }
                        }
                    }
                }
            });
        }

        Self {
            client,
            statuses,
            display_to_url,
            peer_inboxes,
            stop_tx,
            runtime: rt.clone(),
            my_pubkey,
        }
    }

    pub fn connected_count(&self) -> usize {
        self.statuses
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.enabled && s.connected)
            .count()
    }

    pub fn statuses(&self) -> Vec<RelayStatus> {
        let mut list: Vec<RelayStatus> = self.statuses.lock().unwrap().values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    }

    fn connected_relay_urls(&self, bulk: bool) -> Vec<(String, RelayUrl)> {
        let connected: Vec<RelayStatus> = self
            .statuses()
            .into_iter()
            .filter(|r| r.enabled && r.connected)
            .collect();
        let chosen: Vec<String> = if bulk {
            select_bulk_relays(&connected)
        } else {
            connected.into_iter().map(|r| r.url).collect()
        };
        chosen
            .into_iter()
            .filter_map(|display| {
                self.display_to_url
                    .get(&display)
                    .cloned()
                    .map(|url| (display, url))
            })
            .collect()
    }

    /// 后台预热接收方的 NIP-17 `kind: 10050` 收件箱中继列表（绝不阻塞当前发送）。
    fn warm_peer_inboxes(&self, events: &[NostrEvent]) {
        let now = Instant::now();
        let mut to_lookup = Vec::new();
        {
            let mut cache = self.peer_inboxes.lock().unwrap();
            for ev in events {
                if let Some(peer) = first_recipient_pubkey(ev) {
                    if peer != self.my_pubkey && cache.begin_lookup(peer, now) {
                        to_lookup.push(peer.to_owned());
                    }
                }
            }
        }
        for peer_hex in to_lookup {
            let client = self.client.clone();
            let cache = self.peer_inboxes.clone();
            self.runtime.spawn(async move {
                let relays = fetch_peer_inbox_relays(&client, &peer_hex).await;
                cache
                    .lock()
                    .unwrap()
                    .finish_lookup(&peer_hex, relays, Instant::now());
            });
        }
    }

    pub fn publish_events(&self, events: &[NostrEvent]) -> Result<(), NostrError> {
        let bulk = is_bulk(events);
        let base_targets = self.connected_relay_urls(bulk);
        if base_targets.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }
        let mut sdk_items = Vec::with_capacity(events.len());
        for ev in events {
            let peer_pk = first_recipient_pubkey(ev).map(str::to_owned);
            sdk_items.push((to_sdk_event(ev)?, peer_pk));
        }
        self.warm_peer_inboxes(events);

        let client = self.client.clone();
        let peer_inboxes = self.peer_inboxes.clone();
        let my_pubkey = self.my_pubkey.clone();
        let concurrency = if bulk { 4 } else { 8 };
        self.runtime.spawn(async move {
            let sem = Arc::new(Semaphore::new(concurrency));
            let mut futs = FuturesUnordered::new();
            for (sdk_ev, peer_pk) in sdk_items {
                let sem = sem.clone();
                let client = client.clone();
                let base = base_targets.clone();
                let peer_inboxes = peer_inboxes.clone();
                let my_pk = my_pubkey.clone();
                futs.push(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return;
                    };
                    let targets = resolve_targets_with_peer_inbox(
                        &client,
                        base,
                        peer_pk.as_deref(),
                        &my_pk,
                        &peer_inboxes,
                    )
                    .await;
                    let _ = send_event_first_ok(&client, &targets, &sdk_ev, Duration::from_secs(8))
                        .await;
                });
            }
            while futs.next().await.is_some() {}
        });
        Ok(())
    }

    pub fn publish_message_events(
        &self,
        events: &[NostrEvent],
        completion: Completion,
    ) -> Result<(), NostrError> {
        let bulk = is_bulk(events);
        let base_targets = self.connected_relay_urls(bulk);
        if base_targets.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }

        let mut tracked_ids: HashSet<&str> = events
            .iter()
            .filter(|ev| first_recipient_pubkey(ev) != Some(self.my_pubkey.as_str()))
            .map(|ev| ev.id.as_str())
            .collect();
        if tracked_ids.is_empty() {
            tracked_ids = events.iter().map(|ev| ev.id.as_str()).collect();
        }
        if tracked_ids.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }

        // 先排接收方事件、再排 self 多端同步副本，确保接收方确认绝不被自同步副本排队拖慢
        let mut tracked_events = Vec::with_capacity(tracked_ids.len());
        let mut self_events = Vec::new();
        for ev in events {
            let peer_pk = first_recipient_pubkey(ev).map(str::to_owned);
            let sdk_ev = to_sdk_event(ev)?;
            if tracked_ids.contains(ev.id.as_str()) {
                tracked_events.push((sdk_ev, peer_pk));
            } else {
                self_events.push((sdk_ev, peer_pk));
            }
        }
        self.warm_peer_inboxes(events);

        let client = self.client.clone();
        let peer_inboxes = self.peer_inboxes.clone();
        let my_pubkey = self.my_pubkey.clone();
        let mut stop_rx = self.stop_tx.subscribe();
        let per_relay_timeout = if bulk {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(10)
        };
        let batch_timeout = Duration::from_secs(30 + ((tracked_events.len() as u64) / 4).min(60));
        let concurrency = if bulk { 4 } else { 8 };

        self.runtime.spawn(async move {
            let send_tracked = async {
                let sem = Arc::new(Semaphore::new(concurrency));
                let mut futs = FuturesUnordered::new();
                for (sdk_ev, peer_pk) in tracked_events {
                    let sem = sem.clone();
                    let client = client.clone();
                    let base = base_targets.clone();
                    let peer_inboxes = peer_inboxes.clone();
                    let my_pk = my_pubkey.clone();
                    futs.push(async move {
                        let Ok(_permit) = sem.acquire_owned().await else {
                            return Err(vec![RelayFailure {
                                relay: "pool".to_owned(),
                                kind: RelayFailureKind::Ambiguous,
                                message: "发送队列已关闭".to_owned(),
                            }]);
                        };
                        let targets = resolve_targets_with_peer_inbox(
                            &client,
                            base,
                            peer_pk.as_deref(),
                            &my_pk,
                            &peer_inboxes,
                        )
                        .await;
                        send_event_first_ok(&client, &targets, &sdk_ev, per_relay_timeout).await
                    });
                }
                while let Some(res) = futs.next().await {
                    if let Err(failures) = res {
                        return Err(aggregate_failures(failures));
                    }
                }
                Ok(())
            };

            let (stopped, outcome) = tokio::select! {
                res = send_tracked => (false, res),
                _ = stop_rx.recv() => (true, Err(PublishError::Unconfirmed {
                    message: "连接池已停止，消息投递未确认".to_owned(),
                    details: Vec::new(),
                })),
                _ = tokio::time::sleep(batch_timeout) => (false, Err(PublishError::Unconfirmed {
                    message: "中继确认超时，消息可能已送达".to_owned(),
                    details: Vec::new(),
                })),
            };
            completion(outcome);
            if stopped {
                return;
            }

            // 主投递完成后，后台异步投递多端自同步副本（不影响主结果与延迟）
            for (sdk_ev, _) in self_events {
                let _ = send_event_first_ok(&client, &base_targets, &sdk_ev, Duration::from_secs(8))
                    .await;
            }
        });
        Ok(())
    }

    pub fn shutdown(&self) {
        let _ = self.stop_tx.send(());
        let client = self.client.clone();
        self.runtime.spawn(async move {
            client.shutdown().await;
        });
    }
}

struct SyncSlotGuard {
    set: Arc<Mutex<HashSet<RelayUrl>>>,
    url: RelayUrl,
}

impl SyncSlotGuard {
    fn try_acquire(set: &Arc<Mutex<HashSet<RelayUrl>>>, url: RelayUrl) -> Option<Self> {
        if set.lock().unwrap().insert(url.clone()) {
            Some(Self {
                set: set.clone(),
                url,
            })
        } else {
            None
        }
    }
}

impl Drop for SyncSlotGuard {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.url);
    }
}

/// NIP-77 Negentropy 离线增量同步（携带本地已见事件差集）；若中继不支持 NIP-77 或失败，
/// 自动降级为有界 `REQ` 拉取。两者拉回的新事件均通过 `ClientNotification::Event` 自动送入 `hist_tx`。
async fn run_relay_history_sync(
    relay: &Relay,
    my_pk: SdkPublicKey,
    cursor: Option<i64>,
    known_items: Vec<(EventId, Timestamp)>,
) -> Option<i64> {
    let sync_started_at = now_unix_secs();
    let hist_since = calc_hist_since(sync_started_at, cursor);
    let hist_filter = Filter::new()
        .kind(Kind::GiftWrap)
        .pubkey(my_pk)
        .since(Timestamp::from_secs(hist_since as u64));

    let neg_opts = SyncOptions::new()
        .direction(SyncDirection::Down)
        .initial_timeout(Duration::from_secs(4))
        .idle_timeout(Duration::from_secs(8));

    if relay
        .sync(hist_filter.clone())
        .items(known_items)
        .opts(neg_opts)
        .await
        .is_ok()
    {
        return Some(sync_started_at);
    }

    let fallback_filter = hist_filter.limit(NOSTR_HIST_FALLBACK_LIMIT);
    if relay
        .fetch_events(vec![fallback_filter])
        .timeout(Duration::from_secs(12))
        .await
        .is_ok()
    {
        return Some(sync_started_at);
    }
    None
}

async fn fetch_peer_inbox_relays(client: &Client, peer_hex: &str) -> Vec<RelayUrl> {
    let Ok(pk) = SdkPublicKey::from_hex(peer_hex) else {
        return Vec::new();
    };
    let filter = Filter::new()
        .author(pk)
        .kind(Kind::InboxRelays)
        .limit(1);
    let Ok(events) = client
        .fetch_events(filter)
        .timeout(Duration::from_secs(5))
        .await
    else {
        return Vec::new();
    };
    // BTreeSet<Event> 已按 created_at 降序排列，首条即为最新 kind: 10050
    events
        .into_iter()
        .next()
        .map(|ev| extract_inbox_relays(&ev))
        .unwrap_or_default()
}

/// 合并我方在线中继与对端缓存的 NIP-17 `kind: 10050` 收件箱中继（按需以 WRITE 能力动态加入）。
async fn resolve_targets_with_peer_inbox(
    client: &Client,
    mut targets: Vec<(String, RelayUrl)>,
    peer_pk: Option<&str>,
    my_pubkey: &str,
    peer_inboxes: &Arc<Mutex<PeerInboxCache>>,
) -> Vec<(String, RelayUrl)> {
    let Some(peer) = peer_pk.filter(|p| *p != my_pubkey) else {
        return targets;
    };
    let cached = peer_inboxes
        .lock()
        .unwrap()
        .get_cached(peer, Instant::now());
    let Some(extra_urls) = cached else {
        return targets;
    };
    let mut existing: HashSet<RelayUrl> = targets.iter().map(|(_, u)| u.clone()).collect();
    for url in extra_urls {
        if existing.insert(url.clone()) {
            // 对端临时收件箱中继设为按需唤醒、空闲 60s 休眠且不后台死循环重连，避免连接池泄漏
            let _ = client
                .add_relay(url.clone())
                .capabilities(RelayCapabilities::WRITE)
                .connect_timeout(Duration::from_secs(6))
                .reconnect(false)
                .sleep_when_idle(SleepWhenIdle::Enabled {
                    timeout: Duration::from_secs(60),
                })
                .and_connect()
                .await;
            targets.push((url.as_str().to_owned(), url));
        }
    }
    targets
}

/// 并发向全部目标中继发送单个事件：**任意 1 个中继确认 `OK true`（或 `duplicate:`）立即成功返回**，
/// 不被慢/失联中继卡满超时；仅当全部中继均失败时才返回聚合失败列表。
async fn send_event_first_ok(
    client: &Client,
    targets: &[(String, RelayUrl)],
    event: &SdkEvent,
    per_relay_timeout: Duration,
) -> Result<(), Vec<RelayFailure>> {
    if targets.is_empty() {
        return Err(vec![RelayFailure {
            relay: "pool".to_owned(),
            kind: RelayFailureKind::Ambiguous,
            message: "无可用已连接中继".to_owned(),
        }]);
    }

    let mut futs = FuturesUnordered::new();
    let mut missing_failures = Vec::new();
    for (display, url) in targets {
        let Ok(Some(relay)) = client.relay(url).await else {
            missing_failures.push(RelayFailure {
                relay: display.clone(),
                kind: RelayFailureKind::Ambiguous,
                message: "中继尚未就绪".to_owned(),
            });
            continue;
        };
        let display = display.clone();
        let ev = event.clone();
        futs.push(async move {
            let res = relay
                .send_event(&ev)
                .ok_timeout(per_relay_timeout)
                .authentication_timeout(Duration::from_secs(6))
                .await;
            (display, res)
        });
    }

    let mut failures = missing_failures;
    while let Some((display, res)) = futs.next().await {
        match res {
            Ok(_) => return Ok(()),
            Err(err) => match classify_sdk_send_error(&display, &err) {
                Ok(()) => return Ok(()),
                Err(failure) => failures.push(failure),
            },
        }
    }
    Err(failures)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProxyTarget {
    HttpConnect(String, u16),
    Socks5(String, u16),
}

fn parse_proxy_url(raw: &str) -> Result<ProxyTarget, String> {
    let s = raw.trim();
    let (is_socks, rest) = if let Some(r) = s
        .strip_prefix("socks5h://")
        .or_else(|| s.strip_prefix("socks5://"))
    {
        (true, r)
    } else if let Some(r) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        (false, r)
    } else {
        (false, s)
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, a)| a).unwrap_or(authority);
    let (raw_host, port_str) = authority
        .rsplit_once(':')
        .ok_or_else(|| format!("代理缺少端口（示例 http://127.0.0.1:7890）: {raw}"))?;
    let host = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    let port = port_str
        .parse::<u16>()
        .map_err(|_| format!("代理端口无效: {port_str}"))?;
    if host.is_empty() {
        return Err(format!("代理主机为空: {raw}"));
    }
    if is_socks {
        Ok(ProxyTarget::Socks5(host.to_string(), port))
    } else {
        Ok(ProxyTarget::HttpConnect(host.to_string(), port))
    }
}

fn resolve_effective_proxy(proxy_url: Option<&str>) -> Option<ProxyTarget> {
    let env_proxy = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY"))
        .or_else(|_| std::env::var("http_proxy"))
        .or_else(|_| std::env::var("ALL_PROXY"))
        .ok();
    let effective = proxy_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_proxy.as_deref().map(str::trim).filter(|s| !s.is_empty()))?;
    parse_proxy_url(effective).ok()
}

/// 自定义 WebSocket 传输层：为国内常见的 HTTP CONNECT 代理（`http://127.0.0.1:7890`）
/// 以及域名形式的 SOCKS5 代理无缝桥接 `nostr-sdk`。
#[derive(Debug, Clone)]
struct ProxyWsTransport {
    target: ProxyTarget,
}

impl ProxyWsTransport {
    fn new(target: ProxyTarget) -> Self {
        Self { target }
    }
}

impl WebSocketTransport for ProxyWsTransport {
    fn support_ping(&self) -> bool {
        true
    }

    fn connect<'a>(
        &'a self,
        url: &'a Url,
        _proxy: Option<SocketAddr>,
    ) -> Pin<Box<dyn Future<Output = Result<(WebSocketSink, WebSocketStream), SdkError>> + Send + 'a>>
    {
        Box::pin(async move {
            let host = url
                .host_str()
                .ok_or_else(|| SdkError::transport("中继地址缺少主机名"))?;
            let port = url
                .port_or_known_default()
                .ok_or_else(|| SdkError::transport("中继地址缺少端口"))?;
            let tls = url.scheme() == "wss";

            let tcp = dial_via_proxy(&self.target, host, port)
                .await
                .map_err(SdkError::transport)?;
            let _ = tcp.set_nodelay(true);

            let connector = if tls {
                static TLS_CLIENT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
                let tls_cfg = TLS_CLIENT_CONFIG
                    .get_or_init(|| {
                        let mut roots = RootCertStore::empty();
                        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                        Arc::new(
                            ClientConfig::builder()
                                .with_root_certificates(roots)
                                .with_no_client_auth(),
                        )
                    })
                    .clone();
                Some(Connector::Rustls(tls_cfg))
            } else {
                Some(Connector::Plain)
            };

            let request = url
                .as_str()
                .into_client_request()
                .map_err(SdkError::transport)?;
            let (ws_stream, _) =
                Box::pin(client_async_tls_with_config(request, tcp, None, connector))
                    .await
                    .map_err(SdkError::transport)?;

            let (tx, rx) = ws_stream.split();
            let sink: WebSocketSink = Box::pin(ProxyWsSink(tx));
            let stream: WebSocketStream = Box::pin(rx.filter_map(|res| {
                let mapped = match res {
                    Ok(msg) => tungstenite_to_sdk_message(msg).map(Ok),
                    Err(e) => Some(Err(SdkError::transport(e))),
                };
                std::future::ready(mapped)
            }));
            Ok((sink, stream))
        })
    }
}

fn tungstenite_to_sdk_message(msg: WsMessage) -> Option<SdkWsMessage> {
    match msg {
        WsMessage::Text(text) => Some(SdkWsMessage::Text(text.to_string())),
        WsMessage::Binary(data) => Some(SdkWsMessage::Binary(data.to_vec())),
        WsMessage::Ping(data) => Some(SdkWsMessage::Ping(data.to_vec())),
        WsMessage::Pong(data) => Some(SdkWsMessage::Pong(data.to_vec())),
        WsMessage::Close(frame) => Some(SdkWsMessage::Close(frame.map(Into::into))),
        WsMessage::Frame(_) => None,
    }
}

struct ProxyWsSink(SplitSink<TungsteniteStream<MaybeTlsStream<TcpStream>>, WsMessage>);

impl Sink<SdkWsMessage> for ProxyWsSink {
    type Error = SdkError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_ready_unpin(cx)
            .map_err(SdkError::transport)
    }

    fn start_send(mut self: Pin<&mut Self>, item: SdkWsMessage) -> Result<(), Self::Error> {
        Pin::new(&mut self.0)
            .start_send_unpin(item.into())
            .map_err(SdkError::transport)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_flush_unpin(cx)
            .map_err(SdkError::transport)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.0)
            .poll_close_unpin(cx)
            .map_err(SdkError::transport)
    }
}

async fn dial_via_proxy(
    target: &ProxyTarget,
    dst_host: &str,
    dst_port: u16,
) -> Result<TcpStream, String> {
    match target {
        ProxyTarget::HttpConnect(ph, pp) => {
            let mut s = TcpStream::connect((ph.as_str(), *pp))
                .await
                .map_err(|e| format!("连接代理 {ph}:{pp} 失败: {e}"))?;
            let req = format!(
                "CONNECT {dst_host}:{dst_port} HTTP/1.1\r\nHost: {dst_host}:{dst_port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
            );
            s.write_all(req.as_bytes())
                .await
                .map_err(|e| format!("发送代理 CONNECT 失败: {e}"))?;
            let mut resp = Vec::with_capacity(256);
            let mut byte = [0u8; 1];
            while resp.len() < 4096 {
                let n = s
                    .read(&mut byte)
                    .await
                    .map_err(|e| format!("读取代理响应失败: {e}"))?;
                if n == 0 {
                    return Err("代理提前关闭连接".to_string());
                }
                resp.push(byte[0]);
                if resp.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&resp);
            let first_line = head.lines().next().unwrap_or("");
            if !first_line.contains(" 200") {
                return Err(format!("代理拒绝 CONNECT: {first_line}"));
            }
            Ok(s)
        }
        ProxyTarget::Socks5(ph, pp) => {
            let mut s = TcpStream::connect((ph.as_str(), *pp))
                .await
                .map_err(|e| format!("连接 SOCKS5 {ph}:{pp} 失败: {e}"))?;
            s.write_all(&[0x05, 0x01, 0x00])
                .await
                .map_err(|e| format!("SOCKS5 握手失败: {e}"))?;
            let mut greet = [0u8; 2];
            s.read_exact(&mut greet)
                .await
                .map_err(|e| format!("SOCKS5 握手响应失败: {e}"))?;
            if greet != [0x05, 0x00] {
                return Err(format!("SOCKS5 认证方式不受支持: {greet:?}"));
            }
            let host_bytes = dst_host.as_bytes();
            if host_bytes.len() > 255 {
                return Err("域名过长".to_string());
            }
            let mut req = Vec::with_capacity(7 + host_bytes.len());
            req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
            req.extend_from_slice(host_bytes);
            req.extend_from_slice(&dst_port.to_be_bytes());
            s.write_all(&req)
                .await
                .map_err(|e| format!("SOCKS5 连接请求失败: {e}"))?;
            let mut rep = [0u8; 4];
            s.read_exact(&mut rep)
                .await
                .map_err(|e| format!("SOCKS5 响应失败: {e}"))?;
            if rep[1] != 0x00 {
                return Err(format!("SOCKS5 连接失败码: 0x{:02x}", rep[1]));
            }
            let skip = match rep[3] {
                0x01 => 4 + 2,
                0x04 => 16 + 2,
                0x03 => {
                    let mut len_b = [0u8; 1];
                    s.read_exact(&mut len_b)
                        .await
                        .map_err(|e| format!("SOCKS5 读域名长失败: {e}"))?;
                    len_b[0] as usize + 2
                }
                _ => return Err("SOCKS5 地址类型无效".to_string()),
            };
            let mut sink = vec![0u8; skip];
            s.read_exact(&mut sink)
                .await
                .map_err(|e| format!("SOCKS5 尾部读取失败: {e}"))?;
            Ok(s)
        }
    }
}

fn update_relay_status(
    statuses: &Arc<Mutex<HashMap<String, RelayStatus>>>,
    url: &str,
    connected: bool,
    err: Option<String>,
    rtt_ms: Option<Option<u64>>,
    on_status: &Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
) {
    let snapshot = {
        let mut map = statuses.lock().unwrap();
        if let Some(entry) = map.get_mut(url) {
            entry.connected = connected;
            entry.last_error = err;
            if let Some(rtt) = rtt_ms {
                entry.rtt_ms = rtt;
            }
        }
        let mut list: Vec<RelayStatus> = map.values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    };
    on_status(snapshot);
}

fn set_relay_notice(
    statuses: &Arc<Mutex<HashMap<String, RelayStatus>>>,
    url: &str,
    notice: String,
    on_status: &Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
) {
    let snapshot = {
        let mut map = statuses.lock().unwrap();
        let Some(entry) = map.get_mut(url) else {
            return;
        };
        entry.last_error = Some(notice);
        let mut list: Vec<RelayStatus> = map.values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    };
    on_status(snapshot);
}

fn update_relay_rtt(
    statuses: &Arc<Mutex<HashMap<String, RelayStatus>>>,
    url: &str,
    rtt_ms: u64,
    on_status: &Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
) {
    let snapshot = {
        let mut map = statuses.lock().unwrap();
        let Some(entry) = map.get_mut(url) else {
            return;
        };
        let changed = entry
            .rtt_ms
            .is_none_or(|old| old.abs_diff(rtt_ms) >= 15);
        entry.rtt_ms = Some(rtt_ms);
        if !changed {
            return;
        }
        let mut list: Vec<RelayStatus> = map.values().cloned().collect();
        list.sort_by(|a, b| a.url.cmp(&b.url));
        list
    };
    on_status(snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nip17_gift_wrap_and_unwrap_roundtrip() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();

        let (rumor_id, wraps) = build_nip17_gift_wraps(
            &alice,
            &[bob.pubkey_hex()],
            "你好 Bob，这是 NIP-17 加密私聊",
            None,
            None,
        )
        .unwrap();
        assert_eq!(wraps.len(), 2);
        assert!(!is_bulk(&wraps));
        assert!(is_bulk(&[wraps[0].clone(), wraps[0].clone()]));
        let sent = now_unix_secs() - 120;
        let (_, retried) = build_nip17_gift_wraps_at(
            &alice,
            &[bob.pubkey_hex()],
            "retry",
            None,
            None,
            Some("msg:retry"),
            false,
            sent,
        )
        .unwrap();
        assert_eq!(
            unwrap_nip17_gift_wrap(&bob, &retried[0])
                .unwrap()
                .created_at,
            sent
        );

        let bob_wrap = wraps
            .iter()
            .find(|w| w.tags.iter().any(|t| t.len() >= 2 && t[1] == bob.pubkey_hex()))
            .unwrap();
        assert_ne!(bob_wrap.pubkey, alice.pubkey_hex());

        let dec = unwrap_nip17_gift_wrap(&bob, bob_wrap).unwrap();
        assert_eq!(dec.rumor_id, rumor_id);
        assert_eq!(dec.sender_pubkey, alice.pubkey_hex());
        assert_eq!(dec.content, "你好 Bob，这是 NIP-17 加密私聊");
    }

    #[test]
    fn sdk_event_roundtrip_preserves_signature_and_tags() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();
        let (_, wraps) = build_nip17_gift_wraps(
            &alice,
            &[bob.pubkey_hex()],
            "sdk roundtrip",
            Some("grp1"),
            Some("测试群"),
        )
        .unwrap();
        let sdk_ev = to_sdk_event(&wraps[0]).unwrap();
        assert!(sdk_ev.verify().is_ok());
        let back = from_sdk_event(&sdk_ev);
        assert_eq!(back.id, wraps[0].id);
        assert_eq!(back.pubkey, wraps[0].pubkey);
        assert_eq!(back.kind, wraps[0].kind);
        assert_eq!(back.tags, wraps[0].tags);
        assert_eq!(back.sig, wraps[0].sig);
    }

    #[test]
    fn kind_10050_inbox_relays_extract_filters_insecure_and_local() {
        let kp = EchoKeyPair::generate();
        let sdk_keys = to_sdk_keys(&kp).unwrap();
        let urls = vec![
            RelayUrl::parse("ws://127.0.0.1:7777").unwrap(),
            RelayUrl::parse("wss://relay.minibits.cash").unwrap(),
            RelayUrl::parse("wss://relay.minibits.cash/").unwrap(),
            RelayUrl::parse("wss://nostr.azzamo.net").unwrap(),
            RelayUrl::parse("wss://relay.angor.io").unwrap(),
        ];
        let ev = InboxRelayList::new(urls).finalize(&sdk_keys).unwrap();
        assert_eq!(ev.kind, Kind::InboxRelays);
        let extracted = extract_inbox_relays(&ev);
        assert_eq!(
            extracted,
            vec![
                RelayUrl::parse("wss://relay.minibits.cash").unwrap(),
                RelayUrl::parse("wss://nostr.azzamo.net").unwrap(),
            ]
        );
    }

    #[test]
    fn proxy_url_parsing() {
        assert_eq!(
            parse_proxy_url("http://127.0.0.1:7890").unwrap(),
            ProxyTarget::HttpConnect("127.0.0.1".to_string(), 7890)
        );
        assert_eq!(
            parse_proxy_url("socks5://127.0.0.1:7891").unwrap(),
            ProxyTarget::Socks5("127.0.0.1".to_string(), 7891)
        );
        assert_eq!(
            parse_proxy_url("127.0.0.1:7890").unwrap(),
            ProxyTarget::HttpConnect("127.0.0.1".to_string(), 7890)
        );
    }

    #[test]
    fn calc_hist_since_respects_overlap_and_max_lookback() {
        let now = 1_750_000_000i64;
        assert_eq!(
            calc_hist_since(now, None),
            now - NOSTR_HIST_DEFAULT_LOOKBACK_SECS
        );
        let recent = now - 3600;
        assert_eq!(
            calc_hist_since(now, Some(recent)),
            recent - NOSTR_LIVE_OVERLAP_SECS
        );
        let ancient = now - 90 * 86_400;
        assert_eq!(
            calc_hist_since(now, Some(ancient)),
            now - NOSTR_HIST_MAX_LOOKBACK_SECS
        );
    }

    #[test]
    fn select_bulk_relays_picks_fastest_healthy_relays() {
        let mk = |url: &str, rtt: Option<u64>, err: Option<&str>| RelayStatus {
            url: url.to_string(),
            enabled: true,
            connected: true,
            last_error: err.map(str::to_string),
            rtt_ms: rtt,
        };
        let list = vec![
            mk("wss://slow.example", Some(900), None),
            mk("wss://err.example", Some(80), Some("rate-limited")),
            mk("wss://fast1.example", Some(120), None),
            mk("wss://fast2.example", Some(220), None),
            mk("wss://fast3.example", Some(320), None),
        ];
        let picked = select_bulk_relays(&list);
        assert_eq!(
            picked,
            vec![
                "wss://fast1.example".to_string(),
                "wss://fast2.example".to_string(),
                "wss://fast3.example".to_string(),
            ]
        );
    }
}
