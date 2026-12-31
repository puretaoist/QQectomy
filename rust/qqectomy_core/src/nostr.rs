//! Nostr 协议主力引擎：NIP-01 事件签名/校验 + NIP-17/NIP-59（Gift Wrap 端到端加密私聊与小群）
//! + 多 Relay 自动退避连接池。

mod batches;
mod receipts;
pub use self::batches::{PublishError, RelayFailure, RelayFailureKind};
use self::batches::{Batch, Completion};
use self::receipts::{Publication, Receipts};
use crate::crypto::{
    nip44_conversation_key, nip44_decrypt, nip44_encrypt, parse_pubkey, verify_schnorr, EchoKeyPair,
};
use crate::models::RelayStatus;
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::{client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream};

/// 经国内零代理直连实测可达且支持 NIP-17/NIP-59 的低延迟默认公共中继（按实测可用性与延迟排序）。
pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://nostr.lopp.social",
    "wss://relay.noderunners.network",
    "wss://yabu.me",
    "wss://relay.nostr.wirednet.jp",
];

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
    build_nip17_gift_wraps_ext(sender, recipients_hex, content, group_id, group_title, None, true)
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
        return Err(NostrError::Crypto("Rumor 类型或发送者与 Seal 不匹配".to_string()));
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

// 同一接收者有多个外层事件时是分片批次，单条群消息仍可走快速队列。
fn is_bulk(events: &[NostrEvent]) -> bool {
    let mut recipients = std::collections::HashSet::new();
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

/// 跨中继短期去重缓存：过滤多中继并发推送的同一外层 `wrap.id`，避免 4~5 倍冗余入队与解密。
struct SeenEventCache {
    entries: HashMap<String, tokio::time::Instant>,
}

impl SeenEventCache {
    fn new() -> Self {
        Self {
            entries: HashMap::with_capacity(512),
        }
    }

    fn mark_if_new(&mut self, id: &str, now: tokio::time::Instant) -> bool {
        const TTL: Duration = Duration::from_secs(45);
        if self
            .entries
            .get(id)
            .is_some_and(|t| now.saturating_duration_since(*t) < TTL)
        {
            return false;
        }
        if self.entries.len() >= 4096 {
            self.entries
                .retain(|_, t| now.saturating_duration_since(*t) < TTL);
        }
        self.entries.insert(id.to_owned(), now);
        true
    }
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

/// 多 Relay 异步连接池句柄。
pub struct NostrPool {
    publish_tx: broadcast::Sender<Publication>,
    bulk_tx: broadcast::Sender<Publication>,
    statuses: Arc<Mutex<HashMap<String, RelayStatus>>>,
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
        let (publish_tx, _) = broadcast::channel::<Publication>(1024);
        let (bulk_tx, _) = broadcast::channel::<Publication>(2048);
        let (stop_tx, _) = broadcast::channel::<()>(8);
        let statuses = Arc::new(Mutex::new(HashMap::new()));
        let seen_incoming = Arc::new(Mutex::new(SeenEventCache::new()));

        for r in relays {
            statuses.lock().unwrap().insert(r.url.clone(), r.clone());
            if r.enabled {
                let initial_cursor = relay_cursors
                    .get(&r.url)
                    .copied()
                    .or(fallback_sync_cursor);
                spawn_relay_worker(
                    rt,
                    r.url,
                    my_keys.clone(),
                    proxy_url.clone(),
                    initial_cursor,
                    publish_tx.subscribe(),
                    bulk_tx.subscribe(),
                    stop_tx.subscribe(),
                    incoming_live_tx.clone(),
                    incoming_hist_tx.clone(),
                    seen_incoming.clone(),
                    statuses.clone(),
                    on_status.clone(),
                    on_sync_cursor.clone(),
                );
            }
        }

        Self {
            publish_tx,
            bulk_tx,
            statuses,
            stop_tx,
            runtime: rt.clone(),
            my_pubkey: my_keys.pubkey_hex(),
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

    pub fn publish_events(&self, events: &[NostrEvent]) -> Result<(), NostrError> {
        let connected: Vec<RelayStatus> = self
            .statuses()
            .into_iter()
            .filter(|relay| relay.enabled && relay.connected)
            .collect();
        if connected.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }
        let bulk = is_bulk(events);
        let target_relays = if bulk {
            Some(Arc::new(
                select_bulk_relays(&connected).into_iter().collect::<HashSet<_>>(),
            ))
        } else {
            None
        };
        let queue = if bulk { &self.bulk_tx } else { &self.publish_tx };
        for ev in events {
            let wire = serde_json::to_string(&json!(["EVENT", ev]))?;
            queue
                .send(Publication {
                    id: ev.id.clone(),
                    wire: wire.into(),
                    batch: None,
                    target_relays: target_relays.clone(),
                })
                .map_err(|_| NostrError::NoConnectedRelay)?;
        }
        Ok(())
    }

    pub fn publish_message_events(
        &self,
        events: &[NostrEvent],
        completion: Completion,
    ) -> Result<(), NostrError> {
        let connected: Vec<RelayStatus> = self
            .statuses()
            .into_iter()
            .filter(|relay| relay.enabled && relay.connected)
            .collect();
        if connected.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }
        let bulk = is_bulk(events);
        let (relays, target_relays): (Vec<String>, Option<Arc<HashSet<String>>>) = if bulk {
            let chosen = select_bulk_relays(&connected);
            let set = Arc::new(chosen.iter().cloned().collect::<HashSet<_>>());
            (chosen, Some(set))
        } else {
            (connected.into_iter().map(|r| r.url).collect(), None)
        };
        let mut ids: Vec<String> = events
            .iter()
            .filter(|event| {
                !event.tags.iter().any(|tag| {
                    tag.first().map(String::as_str) == Some("p")
                        && tag.get(1) == Some(&self.my_pubkey)
                })
            })
            .map(|event| event.id.clone())
            .collect();
        if ids.is_empty() {
            ids = events.iter().map(|event| event.id.clone()).collect();
        }
        if ids.is_empty() {
            return Err(NostrError::NoConnectedRelay);
        }
        let tracked_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        // 先排接收方事件、再排 self 同步副本，确保接收方投递永不被自同步副本排队拖慢
        let mut tracked_pubs = Vec::with_capacity(events.len());
        let mut self_pubs = Vec::new();
        for event in events {
            let wire = serde_json::to_string(&json!(["EVENT", event]))?;
            if tracked_set.contains(event.id.as_str()) {
                tracked_pubs.push((event.id.clone(), wire, true));
            } else {
                self_pubs.push((event.id.clone(), wire, false));
            }
        }
        tracked_pubs.extend(self_pubs);

        let mut stop = self.stop_tx.subscribe();
        let batch = Arc::new(Batch::new(ids.clone(), &relays, completion));
        let pending = batch.clone();
        // 大分片媒体按事件数动态放宽确认超时（30s ~ 90s），避免仍在节流发送中就被误判未确认
        let batch_timeout = Duration::from_secs(30 + ((ids.len() as u64) / 4).min(60));
        self.runtime.spawn(async move {
            tokio::select! {
                _ = pending.finished() => {},
                _ = stop.recv() => pending.cancel("连接池已停止，消息投递未确认"),
                _ = tokio::time::sleep(batch_timeout) => pending.cancel("中继确认超时，消息可能已送达"),
            }
        });
        let queue = if bulk { &self.bulk_tx } else { &self.publish_tx };
        for (id, wire, tracked) in tracked_pubs {
            if queue
                .send(Publication {
                    id,
                    wire: wire.into(),
                    batch: tracked.then(|| batch.clone()),
                    target_relays: target_relays.clone(),
                })
                .is_err()
            {
                batch.cancel("Nostr 发布队列已关闭");
                return Err(NostrError::NoConnectedRelay);
            }
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let _ = self.stop_tx.send(());
    }
}

/// NIP-59 外层随机回拨最多 48h，额外加 1h 容忍跨设备时钟偏差，防止慢时钟发送的消息被 `since` 漏滤。
const NOSTR_LIVE_OVERLAP_SECS: i64 = 176_400;
const NOSTR_LIVE_LIMIT: usize = 500;
const NOSTR_HIST_DEFAULT_LOOKBACK_SECS: i64 = 7 * 86_400;
const NOSTR_HIST_MAX_LOOKBACK_SECS: i64 = 30 * 86_400;
const NOSTR_HIST_PAGE_LIMIT: usize = 500;
const NOSTR_HIST_PAGINATE_MIN_EVENTS: usize = 40;
const NOSTR_HIST_MAX_PAGES: usize = 12;

/// 离线同步窗口与 EOSE 分页器：
/// - 实时订阅 `echo_live` 覆盖最近 49h（兼容 NIP-59 随机时间戳偏移与时钟偏差），上限 500 条；
/// - 历史补拉 `echo_hist` 延后到 `echo_live` EOSE 后启动，避免连接初期历史洪峰淹没实时消息与 OK 回执；
/// - 单页达到翻页阈值时按最老事件时间戳向前自动翻页（最多 12 页），失败或截断时绝不虚假推进游标。
#[derive(Debug, Clone)]
struct SyncPaginator {
    live_since: i64,
    live_eose_seen: bool,
    live_init_events: usize,
    live_oldest_ts: Option<i64>,
    hist_pending: bool,
    hist_active: bool,
    hist_failed: bool,
    hist_since: i64,
    hist_until: i64,
    hist_pages_fetched: usize,
    hist_page_events: usize,
    hist_oldest_ts: Option<i64>,
    pending_live_gap_until: Option<i64>,
}

impl SyncPaginator {
    fn new(now: i64, cursor: Option<i64>, need_initial_hist: bool) -> Self {
        let live_since = now.saturating_sub(NOSTR_LIVE_OVERLAP_SECS);
        let raw_hist_since = match cursor.filter(|&ts| ts > 0) {
            Some(ts) => ts
                .saturating_sub(NOSTR_LIVE_OVERLAP_SECS)
                .max(now.saturating_sub(NOSTR_HIST_MAX_LOOKBACK_SECS)),
            None => now.saturating_sub(NOSTR_HIST_DEFAULT_LOOKBACK_SECS),
        };
        let hist_since = raw_hist_since.min(live_since);
        let hist_until = live_since.saturating_add(3600).min(now);
        let hist_pending = need_initial_hist && hist_since < live_since;
        Self {
            // 短断线重连也要覆盖游标之前 49 小时，避免遗漏时间戳被随机回拨的消息。
            live_since: if need_initial_hist {
                live_since
            } else {
                hist_since
            },
            live_eose_seen: false,
            live_init_events: 0,
            live_oldest_ts: None,
            hist_pending,
            hist_active: false,
            hist_failed: false,
            hist_since,
            hist_until,
            hist_pages_fetched: 0,
            hist_page_events: 0,
            hist_oldest_ts: None,
            pending_live_gap_until: None,
        }
    }

    fn is_fully_synced(&self) -> bool {
        self.live_eose_seen
            && !self.hist_active
            && !self.hist_pending
            && self.pending_live_gap_until.is_none()
            && !self.hist_failed
    }

    fn on_hist_closed(&mut self) {
        self.hist_pending = false;
        self.hist_active = false;
        self.pending_live_gap_until = None;
        self.hist_failed = true;
    }

    fn live_req(&self, my_pubkey: &str) -> String {
        json!([
            "REQ",
            "echo_live",
            {
                "kinds": [1059],
                "#p": [my_pubkey],
                "since": self.live_since,
                "limit": NOSTR_LIVE_LIMIT
            }
        ])
        .to_string()
    }

    fn hist_req(&self, my_pubkey: &str) -> String {
        json!([
            "REQ",
            "echo_hist",
            {
                "kinds": [1059],
                "#p": [my_pubkey],
                "since": self.hist_since,
                "until": self.hist_until,
                "limit": NOSTR_HIST_PAGE_LIMIT
            }
        ])
        .to_string()
    }

    fn on_event(&mut self, sub_id: &str, created_at: i64) {
        if sub_id == "echo_live" && !self.live_eose_seen {
            self.live_init_events = self.live_init_events.saturating_add(1);
            self.live_oldest_ts = Some(
                self.live_oldest_ts
                    .map_or(created_at, |old| old.min(created_at)),
            );
        } else if sub_id == "echo_hist" && self.hist_active {
            self.hist_page_events = self.hist_page_events.saturating_add(1);
            self.hist_oldest_ts = Some(
                self.hist_oldest_ts
                    .map_or(created_at, |old| old.min(created_at)),
            );
        }
    }

    fn on_live_eose(&mut self, my_pubkey: &str) -> Option<String> {
        if self.live_eose_seen {
            return None;
        }
        self.live_eose_seen = true;
        let live_gap_oldest = if self.live_init_events >= NOSTR_HIST_PAGINATE_MIN_EVENTS
            && self.hist_pages_fetched < NOSTR_HIST_MAX_PAGES
        {
            self.live_oldest_ts.filter(|&oldest| oldest > self.live_since)
        } else {
            None
        };
        if self.hist_pending {
            self.hist_pending = false;
            self.hist_active = true;
            if let Some(oldest) = live_gap_oldest {
                self.pending_live_gap_until = Some(oldest);
            }
            return Some(self.hist_req(my_pubkey));
        }
        if let Some(oldest) = live_gap_oldest {
            if self.hist_active {
                self.pending_live_gap_until = Some(oldest);
            } else {
                self.hist_active = true;
                self.hist_since = self.hist_since.min(self.live_since);
                self.hist_until = oldest;
                self.hist_page_events = 0;
                self.hist_oldest_ts = None;
                return Some(self.hist_req(my_pubkey));
            }
        }
        None
    }

    fn on_hist_eose(&mut self, my_pubkey: &str) -> (Option<String>, bool) {
        if !self.hist_active {
            return (Some(json!(["CLOSE", "echo_hist"]).to_string()), true);
        }
        self.hist_pages_fetched = self.hist_pages_fetched.saturating_add(1);
        if self.hist_page_events >= NOSTR_HIST_PAGINATE_MIN_EVENTS {
            if self.hist_pages_fetched < NOSTR_HIST_MAX_PAGES {
                if let Some(oldest) = self.hist_oldest_ts {
                    let next_until = if oldest >= self.hist_until {
                        self.hist_until.saturating_sub(1)
                    } else {
                        oldest
                    };
                    if next_until > self.hist_since {
                        self.hist_until = next_until;
                        self.hist_page_events = 0;
                        self.hist_oldest_ts = None;
                        return (Some(self.hist_req(my_pubkey)), false);
                    }
                }
            } else {
                // 触发翻页上限仍满页：标记未完全同步，防止游标跳过更早历史
                self.hist_failed = true;
            }
        }
        if let Some(gap_until) = self.pending_live_gap_until.take() {
            if gap_until > self.live_since && self.hist_pages_fetched < NOSTR_HIST_MAX_PAGES {
                self.hist_since = self.live_since;
                self.hist_until = gap_until;
                self.hist_page_events = 0;
                self.hist_oldest_ts = None;
                return (Some(self.hist_req(my_pubkey)), false);
            } else if gap_until > self.live_since {
                self.hist_failed = true;
            }
        }
        self.hist_active = false;
        (Some(json!(["CLOSE", "echo_hist"]).to_string()), true)
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_relay_worker(
    rt: &tokio::runtime::Handle,
    url: String,
    my_keys: EchoKeyPair,
    proxy_url: Option<String>,
    initial_sync_cursor: Option<i64>,
    mut publish_rx: broadcast::Receiver<Publication>,
    mut bulk_rx: broadcast::Receiver<Publication>,
    mut stop_rx: broadcast::Receiver<()>,
    incoming_live_tx: mpsc::UnboundedSender<NostrEvent>,
    incoming_hist_tx: mpsc::UnboundedSender<NostrEvent>,
    seen_incoming: Arc<Mutex<SeenEventCache>>,
    statuses: Arc<Mutex<HashMap<String, RelayStatus>>>,
    on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync>,
    on_sync_cursor: Arc<dyn Fn(&str, i64) + Send + Sync>,
) {
    let my_pubkey = my_keys.pubkey_hex();
    rt.spawn(async move {
        let mut backoff = RelayBackoff::new();
        let mut receipts = Receipts::default();
        let mut did_initial_sync = false;
        let mut sync_cursor = initial_sync_cursor;
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            let dial_started = tokio::time::Instant::now();
            let conn = tokio::select! {
                _ = stop_rx.recv() => break,
                res = tokio::time::timeout(
                    RELAY_CONNECT_TIMEOUT,
                    connect_ws_with_optional_proxy(&url, proxy_url.as_deref()),
                ) => res,
            };

            match conn {
                Ok(Ok(ws_stream)) => {
                    let handshake_rtt = dial_started.elapsed().as_millis().max(1) as u64;
                    let (mut write, mut read) = ws_stream.split();
                    let connected_at = tokio::time::Instant::now();
                    let mut last_rx = connected_at;
                    let mut ping_sent_at: Option<tokio::time::Instant> = None;

                    // 丢弃断线期间在广播队列中积压的已过期/已完结旧消息，同时保留第一条仍在途的新事件不丢包
                    let mut pending_prio: Option<Publication> = None;
                    loop {
                        match publish_rx.try_recv() {
                            Ok(ev) if ev.batch.as_ref().is_some_and(|b| b.is_finished()) => continue,
                            Ok(ev) => {
                                pending_prio = Some(ev);
                                break;
                            }
                            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                            Err(_) => break,
                        }
                    }
                    let mut pending_bulk: Option<Publication> = None;
                    loop {
                        match bulk_rx.try_recv() {
                            Ok(ev) if ev.batch.as_ref().is_some_and(|b| b.is_finished()) => continue,
                            Ok(ev) => {
                                pending_bulk = Some(ev);
                                break;
                            }
                            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                            Err(_) => break,
                        }
                    }

                    let mut pending_auth_id: Option<String> = None;
                    let mut auth_challenge_seen = false;
                    let mut auth_completed = false;
                    let mut auth_req_pending = false;
                    let mut auth_deadline: Option<tokio::time::Instant> = None;

                    // 短暂等待 200ms 检测中继是否立即推送 NIP-42 AUTH challenge，避免未认证先发 REQ 收到空 EOSE
                    let early_auth = tokio::select! {
                        _ = stop_rx.recv() => {
                            let _ = write.close().await;
                            update_relay_status(&statuses, &url, false, None, Some(None), &on_status);
                            return;
                        }
                        res = tokio::time::timeout(Duration::from_millis(200), read.next()) => res,
                    };
                    let mut sub_ok = true;
                    if let Ok(Some(Ok(WsMsg::Text(early_text)))) = early_auth {
                        last_rx = tokio::time::Instant::now();
                        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&early_text) {
                            if arr.len() >= 2 && arr[0] == "AUTH" {
                                if let Some(challenge) = arr[1].as_str() {
                                    auth_challenge_seen = true;
                                    let tags = vec![
                                        vec!["relay".to_string(), url.clone()],
                                        vec!["challenge".to_string(), challenge.to_string()],
                                    ];
                                    if let Ok(auth_ev) = sign_event(&my_keys, 22242, tags, String::new(), now_unix_secs()) {
                                        let auth_id = auth_ev.id.clone();
                                        let auth_wire = json!(["AUTH", auth_ev]).to_string();
                                        if send_ws_msg(&mut write, WsMsg::Text(auth_wire.into())).await {
                                            pending_auth_id = Some(auth_id);
                                            auth_deadline = Some(tokio::time::Instant::now() + RELAY_AUTH_TIMEOUT);
                                        } else {
                                            sub_ok = false;
                                        }
                                    }
                                }
                            }
                        }
                    } else if matches!(early_auth, Ok(Some(Err(_))) | Ok(None)) {
                        sub_ok = false;
                    }

                    let now_ts = now_unix_secs();
                    let need_hist = !did_initial_sync
                        || sync_cursor
                            .is_none_or(|c| now_ts.saturating_sub(c) > NOSTR_LIVE_OVERLAP_SECS);
                    let mut paginator = SyncPaginator::new(now_ts, sync_cursor, need_hist);
                    // 仅在尚未触发首包 AUTH 时立即发送 REQ echo_live；若正在认证，等 AUTH OK 后再发 REQ
                    if sub_ok && pending_auth_id.is_none() {
                        sub_ok = send_ws_msg(&mut write, WsMsg::Text(paginator.live_req(&my_pubkey).into())).await;
                    }
                    if !sub_ok {
                        update_relay_status(
                            &statuses,
                            &url,
                            false,
                            Some("订阅发送失败".to_string()),
                            Some(None),
                            &on_status,
                        );
                    } else {
                        update_relay_status(&statuses, &url, true, None, Some(Some(handshake_rtt)), &on_status);
                        let mut disconnect = "连接断开".to_owned();
                        let mut last_notice = None;
                        // 仅对大流量分片（bulk_rx）做平滑节流，高优文字/控制帧（publish_rx）永不被分片限速卡住
                        let mut bulk_send_after = tokio::time::Instant::now();
                        let mut bulk_burst = 0usize;
                        let mut pace_extra_ms: u64 = 0;
                        let mut retry_iv = tokio::time::interval_at(
                            tokio::time::Instant::now() + Duration::from_secs(1),
                            Duration::from_secs(1),
                        );
                        retry_iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        let mut ping_iv = tokio::time::interval_at(
                            tokio::time::Instant::now() + RELAY_PING_INTERVAL,
                            RELAY_PING_INTERVAL,
                        );
                        ping_iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        let mut health_iv = tokio::time::interval_at(
                            tokio::time::Instant::now() + RELAY_HEALTH_INTERVAL,
                            RELAY_HEALTH_INTERVAL,
                        );
                        health_iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        loop {
                            let auth_ready = pending_auth_id.is_none();
                            tokio::select! {
                                _ = stop_rx.recv() => {
                                    let _ = tokio::time::timeout(Duration::from_secs(2), write.close()).await;
                                    update_relay_status(&statuses, &url, false, None, Some(None), &on_status);
                                    return;
                                }
                                _ = health_iv.tick() => {
                                    let now = tokio::time::Instant::now();
                                    // 防止 NIP-42 AUTH 无响应或 CLOSED(auth-required) 后停留在永久“假在线哑巴连接”
                                    if auth_deadline.is_some_and(|dl| now >= dl) {
                                        disconnect = "中继认证超时".to_owned();
                                        break;
                                    }
                                    // 半开僵尸连接检测：无任何帧超 35s，或主动 Ping 超过 12s 无 Pong 即立刻断开重连
                                    if ping_sent_at.is_some_and(|t| t.elapsed() > RELAY_PONG_TIMEOUT) {
                                        disconnect = "中继心跳无响应".to_owned();
                                        break;
                                    }
                                    if last_rx.elapsed() > RELAY_STALE_TIMEOUT {
                                        disconnect = "中继响应超时".to_owned();
                                        break;
                                    }
                                }
                                _ = ping_iv.tick() => {
                                    if !send_ws_msg(&mut write, WsMsg::Ping(Vec::new().into())).await {
                                        disconnect = "心跳写入超时".to_owned();
                                        break;
                                    }
                                    if ping_sent_at.is_none() {
                                        ping_sent_at = Some(tokio::time::Instant::now());
                                    }
                                }
                                _ = retry_iv.tick() => {
                                    let now = tokio::time::Instant::now();
                                    // 若有事件发出超过 5s 仍无 OK，立刻发一次主动 Ping 检测是否已是僵尸连接
                                    if ping_sent_at.is_none() && receipts.has_overdue_unacked(now, Duration::from_secs(5)) {
                                        if !send_ws_msg(&mut write, WsMsg::Ping(Vec::new().into())).await {
                                            disconnect = "探活写入失败".to_owned();
                                            break;
                                        }
                                        ping_sent_at = Some(now);
                                    }
                                    let (retries, expired) = receipts.poll(now, &url);
                                    if expired > 0 {
                                        update_relay_status(&statuses, &url, true, Some(format!("{expired} 条事件重试后仍未收到回执")), None, &on_status);
                                    }
                                    if !retries.is_empty() && auth_ready {
                                        let retry_wires: Vec<String> =
                                            retries.iter().map(|e| e.wire.to_string()).collect();
                                        if !feed_flush_texts(&mut write, retry_wires).await {
                                            disconnect = "重试写入失败".to_owned();
                                            break;
                                        }
                                        let retried_at = tokio::time::Instant::now();
                                        for event in retries {
                                            receipts.mark_retried(&event.id, retried_at);
                                        }
                                    }
                                }
                                prio_res = async {
                                    if let Some(ev) = pending_prio.take() {
                                        Ok(ev)
                                    } else {
                                        publish_rx.recv().await
                                    }
                                }, if auth_ready => {
                                    match prio_res {
                                        Ok(first) => {
                                            let mut batch = vec![first];
                                            while batch.len() < 8 {
                                                match publish_rx.try_recv() {
                                                    Ok(next) => batch.push(next),
                                                    Err(broadcast::error::TryRecvError::Lagged(count)) => {
                                                        update_relay_status(&statuses, &url, true, Some(format!("发布队列积压，跳过 {count} 条事件")), None, &on_status);
                                                    }
                                                    Err(_) => break,
                                                }
                                            }
                                            let now = tokio::time::Instant::now();
                                            let mut wires = Vec::with_capacity(batch.len());
                                            for event in batch {
                                                if event.batch.as_ref().is_some_and(|b| b.is_finished()) {
                                                    continue;
                                                }
                                                if event.target_relays.as_ref().is_some_and(|set| !set.contains(&url)) {
                                                    continue;
                                                }
                                                let wire = event.wire.to_string();
                                                if !receipts.track(event, now, &url) {
                                                    update_relay_status(&statuses, &url, true, Some("回执队列已满，部分事件无法跟踪".to_owned()), None, &on_status);
                                                    continue;
                                                }
                                                wires.push(wire);
                                            }
                                            if !wires.is_empty() && !feed_flush_texts(&mut write, wires).await {
                                                disconnect = "发布写入失败".to_owned();
                                                break;
                                            }
                                        }
                                        Err(broadcast::error::RecvError::Lagged(count)) => {
                                            update_relay_status(&statuses, &url, true, Some(format!("发布队列积压，跳过 {count} 条事件")), None, &on_status);
                                        }
                                        Err(broadcast::error::RecvError::Closed) => break,
                                    }
                                }
                                bulk_res = async {
                                    if bulk_send_after > tokio::time::Instant::now() {
                                        tokio::time::sleep_until(bulk_send_after).await;
                                    }
                                    if let Some(ev) = pending_bulk.take() {
                                        Ok(ev)
                                    } else {
                                        bulk_rx.recv().await
                                    }
                                }, if auth_ready => {
                                    match bulk_res {
                                        Ok(first) => {
                                            let mut batch = vec![first];
                                            while batch.len() < 8 {
                                                match bulk_rx.try_recv() {
                                                    Ok(next) => batch.push(next),
                                                    Err(broadcast::error::TryRecvError::Lagged(count)) => {
                                                        update_relay_status(&statuses, &url, true, Some(format!("分片队列积压，跳过 {count} 条事件")), None, &on_status);
                                                    }
                                                    Err(_) => break,
                                                }
                                            }
                                            let now = tokio::time::Instant::now();
                                            let mut wires = Vec::with_capacity(batch.len());
                                            for event in batch {
                                                if event.batch.as_ref().is_some_and(|b| b.is_finished()) {
                                                    continue;
                                                }
                                                if event.target_relays.as_ref().is_some_and(|set| !set.contains(&url)) {
                                                    continue;
                                                }
                                                let wire = event.wire.to_string();
                                                if !receipts.track(event, now, &url) {
                                                    update_relay_status(&statuses, &url, true, Some("回执队列已满，部分事件无法跟踪".to_owned()), None, &on_status);
                                                    continue;
                                                }
                                                wires.push(wire);
                                            }
                                            if !wires.is_empty() {
                                                if now.saturating_duration_since(bulk_send_after) >= Duration::from_millis(250) {
                                                    bulk_burst = 0;
                                                }
                                                bulk_burst += wires.len();
                                                bulk_send_after = now;
                                                if bulk_burst >= 8 {
                                                    bulk_send_after += Duration::from_millis(100 + pace_extra_ms);
                                                    bulk_burst = 0;
                                                }
                                                if !feed_flush_texts(&mut write, wires).await {
                                                    disconnect = "分片写入失败".to_owned();
                                                    break;
                                                }
                                            }
                                        }
                                        Err(broadcast::error::RecvError::Lagged(count)) => {
                                            update_relay_status(&statuses, &url, true, Some(format!("分片队列积压，跳过 {count} 条事件")), None, &on_status);
                                        }
                                        Err(broadcast::error::RecvError::Closed) => break,
                                    }
                                }
                                msg_opt = read.next() => {
                                    match msg_opt {
                                        Some(Ok(msg)) => {
                                            last_rx = tokio::time::Instant::now();
                                            match msg {
                                                WsMsg::Text(text) => {
                                                    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text) {
                                                        // NIP-42 AUTH OK 回执：认证通过后立刻重发订阅并刷新所有 auth-required 挂起事件
                                                        if arr.len() >= 3
                                                            && arr[0] == "OK"
                                                            && pending_auth_id
                                                                .as_deref()
                                                                .is_some_and(|aid| arr[1].as_str() == Some(aid))
                                                        {
                                                            pending_auth_id = None;
                                                            auth_deadline = None;
                                                            if arr[2].as_bool() == Some(true) {
                                                                auth_completed = true;
                                                                auth_req_pending = false;
                                                                let now_ts = now_unix_secs();
                                                                let need_hist = !did_initial_sync
                                                                    || sync_cursor.is_none_or(|c| {
                                                                        now_ts.saturating_sub(c)
                                                                            > NOSTR_LIVE_OVERLAP_SECS
                                                                    });
                                                                paginator = SyncPaginator::new(
                                                                    now_ts,
                                                                    sync_cursor,
                                                                    need_hist,
                                                                );
                                                                let mut frames = vec![paginator.live_req(&my_pubkey)];
                                                                frames.extend(receipts.take_auth_retries(last_rx).into_iter().map(|ev| ev.wire.to_string()));
                                                                if !feed_flush_texts(&mut write, frames).await {
                                                                    disconnect = "认证后重发失败".to_owned();
                                                                    break;
                                                                }
                                                            } else {
                                                                let reason = arr.get(3).and_then(Value::as_str).unwrap_or("");
                                                                disconnect = relay_detail("中继认证失败", reason);
                                                                break;
                                                            }
                                                        } else if arr.len() >= 2 && arr[0] == "EOSE" {
                                                            // 若认证正在进行或已收到 challenge 但尚未通过，绝不用空 EOSE 推进游标
                                                            let auth_settled = !auth_challenge_seen || auth_completed;
                                                            match arr[1].as_str() {
                                                                Some("echo_live") => {
                                                                    if let Some(backfill_req) = paginator.on_live_eose(&my_pubkey) {
                                                                        if !send_ws_msg(&mut write, WsMsg::Text(backfill_req.into())).await {
                                                                            disconnect = "历史订阅写入失败".to_owned();
                                                                            break;
                                                                        }
                                                                    }
                                                                    if auth_settled && paginator.is_fully_synced() {
                                                                        did_initial_sync = true;
                                                                        let now_ts = now_unix_secs();
                                                                        sync_cursor = Some(now_ts);
                                                                        on_sync_cursor(&url, now_ts);
                                                                    }
                                                                }
                                                                Some("echo_hist") => {
                                                                    let (next_frame, finished) = paginator.on_hist_eose(&my_pubkey);
                                                                    if finished && auth_settled && !paginator.hist_failed {
                                                                        did_initial_sync = true;
                                                                    }
                                                                    if let Some(frame) = next_frame {
                                                                        if !send_ws_msg(&mut write, WsMsg::Text(frame.into())).await {
                                                                            disconnect = "历史翻页写入失败".to_owned();
                                                                            break;
                                                                        }
                                                                    }
                                                                    if auth_settled && paginator.is_fully_synced() {
                                                                        let now_ts = now_unix_secs();
                                                                        sync_cursor = Some(now_ts);
                                                                        on_sync_cursor(&url, now_ts);
                                                                    }
                                                                }
                                                                _ => {}
                                                            }
                                                        } else if let Some(issue) = receipts.accept_frame(&arr, last_rx, &url) {
                                                            if issue.to_ascii_lowercase().contains("rate-limit") {
                                                                pace_extra_ms = (pace_extra_ms + 120).min(600);
                                                            }
                                                            if last_notice.as_ref() != Some(&issue) {
                                                                last_notice = Some(issue.clone());
                                                                update_relay_status(&statuses, &url, true, Some(issue), None, &on_status);
                                                            }
                                                        } else if arr.len() >= 3 && arr[0] == "OK" && arr[2].as_bool() == Some(true) {
                                                            pace_extra_ms = pace_extra_ms.saturating_sub(30);
                                                            if last_notice.take().is_some() {
                                                                update_relay_status(&statuses, &url, true, None, None, &on_status);
                                                            }
                                                        } else if arr.len() >= 3 && arr[0] == "EVENT" {
                                                            if let Ok(ev) = serde_json::from_value::<NostrEvent>(arr[2].clone()) {
                                                                let sub_id = arr[1].as_str();
                                                                let is_live = sub_id == Some("echo_live") && paginator.live_eose_seen;
                                                                if let Some(sid) = sub_id {
                                                                    paginator.on_event(sid, ev.created_at);
                                                                }
                                                                let is_new = seen_incoming
                                                                    .lock()
                                                                    .unwrap()
                                                                    .mark_if_new(&ev.id, last_rx);
                                                                if is_new {
                                                                    if is_live {
                                                                        let _ = incoming_live_tx.send(ev);
                                                                    } else {
                                                                        let _ = incoming_hist_tx.send(ev);
                                                                    }
                                                                }
                                                            }
                                                        } else if arr.len() >= 2 && arr[0] == "AUTH" {
                                                            // NIP-42 自动认证（等待 OK 确认后再重发 REQ）
                                                            if let Some(challenge) = arr[1].as_str() {
                                                                auth_challenge_seen = true;
                                                                let tags = vec![
                                                                    vec!["relay".to_string(), url.clone()],
                                                                    vec!["challenge".to_string(), challenge.to_string()],
                                                                ];
                                                                if let Ok(auth_ev) = sign_event(&my_keys, 22242, tags, String::new(), now_unix_secs()) {
                                                                    let auth_id = auth_ev.id.clone();
                                                                    let auth_wire = json!(["AUTH", auth_ev]).to_string();
                                                                    if send_ws_msg(&mut write, WsMsg::Text(auth_wire.into())).await {
                                                                        pending_auth_id = Some(auth_id);
                                                                        auth_deadline = Some(last_rx + RELAY_AUTH_TIMEOUT);
                                                                    } else {
                                                                        disconnect = "认证帧写入失败".to_owned();
                                                                        break;
                                                                    }
                                                                }
                                                            }
                                                        } else if arr.len() >= 2 && arr[0] == "CLOSED" {
                                                            let sub = arr[1].as_str().unwrap_or("");
                                                            let reason = arr.get(2).and_then(|v| v.as_str()).unwrap_or("");
                                                            let reason_lower = reason.to_ascii_lowercase();
                                                            if sub == "echo_live" {
                                                                if reason_lower.contains("auth") || reason_lower.contains("restricted") {
                                                                    // 若此时无认证在途且已等待过一次，立刻重连触发新 challenge
                                                                    if pending_auth_id.is_none() && auth_req_pending {
                                                                        disconnect = relay_detail("订阅需要认证", reason);
                                                                        break;
                                                                    }
                                                                    auth_req_pending = true;
                                                                    auth_deadline.get_or_insert(last_rx + RELAY_AUTH_TIMEOUT);
                                                                } else {
                                                                    disconnect = relay_detail("订阅关闭", reason);
                                                                    break;
                                                                }
                                                            } else if sub == "echo_hist" {
                                                                paginator.on_hist_closed();
                                                            }
                                                        }
                                                    }
                                                }
                                                WsMsg::Ping(p) => {
                                                    if !send_ws_msg(&mut write, WsMsg::Pong(p)).await {
                                                        break;
                                                    }
                                                }
                                                WsMsg::Pong(_) => {
                                                    if let Some(sent) = ping_sent_at.take() {
                                                        let rtt = sent.elapsed().as_millis().max(1) as u64;
                                                        update_relay_rtt(&statuses, &url, rtt, &on_status);
                                                    }
                                                }
                                                WsMsg::Close(frame) => {
                                                    disconnect = frame.map_or_else(
                                                        || "中继关闭连接".to_owned(),
                                                        |frame| relay_detail("中继关闭连接", &frame.reason),
                                                    );
                                                    break;
                                                }
                                                _ => {}
                                            }
                                        }
                                        Some(Err(_)) | None => break,
                                    }
                                }
                            }
                        }
                        receipts.fail_all(&url, &disconnect);
                        update_relay_status(
                            &statuses,
                            &url,
                            false,
                            Some(format!("{disconnect}，准备重连")),
                            Some(None),
                            &on_status,
                        );
                        if connected_at.elapsed() >= RELAY_STABLE_RESET {
                            backoff.reset();
                        }
                    }
                }
                Ok(Err(e)) => {
                    update_relay_status(&statuses, &url, false, Some(e.to_string()), Some(None), &on_status);
                }
                Err(_) => {
                    let hint = if proxy_url.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        "连接超时（国内网络建议在设置中填写本地代理如 http://127.0.0.1:7890）"
                            .to_string()
                    } else {
                        "经代理连接超时（请确认代理端口已开启）".to_string()
                    };
                    update_relay_status(&statuses, &url, false, Some(hint), Some(None), &on_status);
                }
            }

            tokio::select! {
                _ = stop_rx.recv() => break,
                _ = tokio::time::sleep(backoff.next_delay()) => {}
            }
        }
    });
}

const RELAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const RELAY_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const RELAY_AUTH_TIMEOUT: Duration = Duration::from_secs(8);
const RELAY_PING_INTERVAL: Duration = Duration::from_secs(15);
const RELAY_PONG_TIMEOUT: Duration = Duration::from_secs(12);
const RELAY_HEALTH_INTERVAL: Duration = Duration::from_secs(5);
const RELAY_STALE_TIMEOUT: Duration = Duration::from_secs(35);
const RELAY_STABLE_RESET: Duration = Duration::from_secs(20);

/// Relay 重连退避策略：指数退避 + 封顶 + 少量抖动，稳定连接后重置。
#[derive(Debug, Clone)]
struct RelayBackoff {
    current_secs: u64,
}

impl RelayBackoff {
    const INITIAL_SECS: u64 = 2;
    const MAX_SECS: u64 = 60;

    fn new() -> Self {
        Self {
            current_secs: Self::INITIAL_SECS,
        }
    }

    #[cfg(test)]
    fn current_secs(&self) -> u64 {
        self.current_secs
    }

    fn reset(&mut self) {
        self.current_secs = Self::INITIAL_SECS;
    }

    fn advance(&mut self) {
        self.current_secs = self
            .current_secs
            .saturating_mul(2)
            .min(Self::MAX_SECS);
    }

    fn next_delay(&mut self) -> Duration {
        let base = self.current_secs;
        let max_jitter = (base / 5).max(1);
        let jitter = rand::random::<u64>() % (max_jitter + 1);
        self.advance();
        Duration::from_secs(base.saturating_add(jitter))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WsEndpoint {
    tls: bool,
    host: String,
    port: u16,
}

fn parse_ws_endpoint(url: &str) -> Result<WsEndpoint, String> {
    let trimmed = url.trim();
    let (tls, rest) = if let Some(r) = trimmed.strip_prefix("wss://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("ws://") {
        (false, r)
    } else {
        return Err(format!("无效 WebSocket 地址: {url}"));
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(format!("缺少主机名: {url}"));
    }
    let default_port = if tls { 443 } else { 80 };
    if let Some((h, p)) = authority.rsplit_once(':') {
        if !h.is_empty() && !h.contains(']') {
            let port = p.parse::<u16>().map_err(|_| format!("无效端口: {p}"))?;
            return Ok(WsEndpoint {
                tls,
                host: h.to_string(),
                port,
            });
        }
    }
    Ok(WsEndpoint {
        tls,
        host: authority.to_string(),
        port: default_port,
    })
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
    let (host, port_str) = authority
        .rsplit_once(':')
        .ok_or_else(|| format!("代理缺少端口（示例 http://127.0.0.1:7890）: {raw}"))?;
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

/// 支持直连 / HTTP CONNECT / SOCKS5 代理的纯 Rust WebSocket 连接（显式使用 rustls + webpki-roots）。
async fn connect_ws_with_optional_proxy(
    url: &str,
    proxy_url: Option<&str>,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let ep = parse_ws_endpoint(url)?;
    let env_proxy = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .or_else(|_| std::env::var("HTTP_PROXY"))
        .or_else(|_| std::env::var("http_proxy"))
        .or_else(|_| std::env::var("ALL_PROXY"))
        .ok();
    let effective_proxy = proxy_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_proxy.as_deref().map(str::trim).filter(|s| !s.is_empty()));

    let tcp = match effective_proxy {
        None => TcpStream::connect((ep.host.as_str(), ep.port))
            .await
            .map_err(|e| format!("TCP 连接失败: {e}"))?,
        Some(p_raw) => match parse_proxy_url(p_raw)? {
            ProxyTarget::HttpConnect(ph, pp) => {
                let mut s = TcpStream::connect((ph.as_str(), pp))
                    .await
                    .map_err(|e| format!("连接代理 {ph}:{pp} 失败: {e}"))?;
                let req = format!(
                    "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nProxy-Connection: Keep-Alive\r\n\r\n",
                    ep.host, ep.port, ep.host, ep.port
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
                s
            }
            ProxyTarget::Socks5(ph, pp) => {
                let mut s = TcpStream::connect((ph.as_str(), pp))
                    .await
                    .map_err(|e| format!("连接 SOCKS5 {ph}:{pp} 失败: {e}"))?;
                // 无认证握手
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
                let host_bytes = ep.host.as_bytes();
                if host_bytes.len() > 255 {
                    return Err("域名过长".to_string());
                }
                let mut req = Vec::with_capacity(7 + host_bytes.len());
                req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
                req.extend_from_slice(host_bytes);
                req.extend_from_slice(&ep.port.to_be_bytes());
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
                // 消费 BND.ADDR + BND.PORT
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
                s
            }
        },
    };

    let _ = tcp.set_nodelay(true);

    let connector = if ep.tls {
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
        .into_client_request()
        .map_err(|e| format!("构造 WS 请求失败: {e}"))?;
    let (ws_stream, _) = client_async_tls_with_config(request, tcp, None, connector)
        .await
        .map_err(|e| format!("TLS/WS 握手失败: {e}"))?;
    Ok(ws_stream)
}

async fn send_ws_msg<S, E>(write: &mut S, msg: WsMsg) -> bool
where
    S: futures_util::Sink<WsMsg, Error = E> + Unpin,
{
    matches!(
        tokio::time::timeout(RELAY_WRITE_TIMEOUT, write.send(msg)).await,
        Ok(Ok(()))
    )
}

async fn feed_flush_texts<S, E>(write: &mut S, texts: Vec<String>) -> bool
where
    S: futures_util::Sink<WsMsg, Error = E> + Unpin,
{
    let send_all = async {
        for text in texts {
            if write.feed(WsMsg::Text(text.into())).await.is_err() {
                return false;
            }
        }
        write.flush().await.is_ok()
    };
    matches!(
        tokio::time::timeout(RELAY_WRITE_TIMEOUT, send_all).await,
        Ok(true)
    )
}

fn relay_detail(label: &str, reason: &str) -> String {
    let detail: String = reason
        .chars()
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect();
    if detail.trim().is_empty() {
        label.to_owned()
    } else {
        format!("{label} — {}", detail.trim())
    }
}

fn relay_issue(frame: &[Value]) -> Option<String> {
    match frame.first()?.as_str()? {
        "OK" if !frame.get(2)?.as_bool()? => {
            let id = frame.get(1)?.as_str()?;
            if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            Some(relay_detail(
                "中继拒收",
                frame.get(3).and_then(Value::as_str).unwrap_or(""),
            ))
        }
        "NOTICE" => Some(relay_detail("中继通知", frame.get(1)?.as_str()?)),
        _ => None,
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
        assert_eq!(wraps.len(), 2); // 给 Bob 一份 + 给 Alice 自己多端同步一份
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
        // 外层发布者是随机一次性密钥，不是 Alice
        assert_ne!(bob_wrap.pubkey, alice.pubkey_hex());

        let dec = unwrap_nip17_gift_wrap(&bob, bob_wrap).unwrap();
        assert_eq!(dec.rumor_id, rumor_id);
        assert_eq!(dec.sender_pubkey, alice.pubkey_hex());
        assert_eq!(dec.content, "你好 Bob，这是 NIP-17 加密私聊");
    }

    #[test]
    fn ws_and_proxy_url_parsing() {
        let ep = parse_ws_endpoint("wss://relay.damus.io").unwrap();
        assert!(ep.tls);
        assert_eq!(ep.host, "relay.damus.io");
        assert_eq!(ep.port, 443);

        let ep2 = parse_ws_endpoint("ws://127.0.0.1:8080/nostr").unwrap();
        assert!(!ep2.tls);
        assert_eq!(ep2.port, 8080);

        assert_eq!(
            parse_proxy_url("http://127.0.0.1:7890").unwrap(),
            ProxyTarget::HttpConnect("127.0.0.1".to_string(), 7890)
        );
        assert_eq!(
            parse_proxy_url("socks5://127.0.0.1:7891").unwrap(),
            ProxyTarget::Socks5("127.0.0.1".to_string(), 7891)
        );
    }

    #[test]
    fn relay_diagnostics_distinguish_rejections_and_notices() {
        let issue = |frame: Value| relay_issue(frame.as_array().unwrap());
        let id = "a".repeat(64);
        assert_eq!(issue(json!(["OK", id, true, ""])), None);
        assert_eq!(issue(json!(["OK", id, "false", "bad"])), None);
        assert_eq!(issue(json!(["OK", "bad", false, ""])), None);
        assert_eq!(
            issue(json!(["OK", id, false, "blocked"])).as_deref(),
            Some("中继拒收 — blocked")
        );
        assert_eq!(
            issue(json!(["NOTICE", "hello\nworld"])).as_deref(),
            Some("中继通知 — helloworld")
        );
        assert_eq!(
            issue(json!(["NOTICE", "字".repeat(500)]))
                .unwrap()
                .chars()
                .count(),
            127
        );
    }

    #[test]
    fn relay_backoff_doubles_caps_and_resets() {
        let mut backoff = RelayBackoff::new();
        assert_eq!(backoff.current_secs(), 2);
        let expected = [4u64, 8, 16, 32, 60, 60];
        for next in expected {
            backoff.advance();
            assert_eq!(backoff.current_secs(), next);
        }
        backoff.reset();
        assert_eq!(backoff.current_secs(), 2);
    }

    #[test]
    fn relay_backoff_delay_stays_within_jitter_bounds() {
        let mut backoff = RelayBackoff::new();
        for _ in 0..6 {
            let base = backoff.current_secs();
            let delay = backoff.next_delay();
            let max_jitter = (base / 5).max(1);
            assert!(delay >= Duration::from_secs(base));
            assert!(delay <= Duration::from_secs(base + max_jitter));
        }
        assert_eq!(backoff.current_secs(), RelayBackoff::MAX_SECS);
    }

    #[test]
    fn sync_paginator_cursor_overlap_and_eose_pagination() {
        let now = 2_000_000i64;
        // 离线 5 天：cursor 为 now - 5d，hist_since 应回退至 cursor - 49h（含 NIP-59 重叠与时钟偏差窗口）
        let cursor = now - 5 * 86_400;
        let mut pag = SyncPaginator::new(now, Some(cursor), true);
        assert!(pag.hist_pending);
        assert!(!pag.hist_active);
        assert!(!pag.is_fully_synced());
        assert_eq!(pag.live_since, now - NOSTR_LIVE_OVERLAP_SECS);
        assert_eq!(pag.hist_since, cursor - NOSTR_LIVE_OVERLAP_SECS);

        // live 先 EOSE 后才激活历史补拉，避免连接初期历史洪峰淹没实时消息与 OK 回执
        let hist_start = pag
            .on_live_eose("pk")
            .expect("live EOSE should activate deferred echo_hist");
        assert!(hist_start.contains("\"echo_hist\""));
        assert!(pag.hist_active);
        assert!(!pag.is_fully_synced());

        // 第一页达到翻页阈值，最老时间为 cursor - 1000 → 触发翻页，且未结束初始同步
        for i in 0..NOSTR_HIST_PAGINATE_MIN_EVENTS {
            pag.on_event("echo_hist", cursor - (i as i64) * 10);
        }
        let (next_req, finished) = pag.on_hist_eose("pk");
        assert!(!finished);
        assert!(!pag.is_fully_synced());
        let req_str = next_req.expect("should request next history page");
        assert!(req_str.contains("\"REQ\""));
        assert!(req_str.contains("\"echo_hist\""));
        assert_eq!(pag.hist_until, cursor - ((NOSTR_HIST_PAGINATE_MIN_EVENTS as i64 - 1) * 10));

        // 第二页不足阈值 → 关闭 echo_hist 并标记完成，此时才允许推进同步游标
        pag.on_event("echo_hist", cursor - 2000);
        let (close_req, finished2) = pag.on_hist_eose("pk");
        assert!(finished2);
        assert!(close_req.unwrap().contains("\"CLOSE\""));
        assert!(!pag.hist_active);
        assert!(pag.is_fully_synced());

        // echo_hist 被中继 CLOSED 时绝不能标记为 fully_synced 污染游标
        let mut pag_closed = SyncPaginator::new(now, Some(cursor), true);
        let _ = pag_closed.on_live_eose("pk");
        pag_closed.on_hist_closed();
        assert!(!pag_closed.is_fully_synced());

        // echo_live 突发达到阈值时，live EOSE 应自动触发 echo_hist 补拉缺口
        let mut pag2 = SyncPaginator::new(now, Some(now - 60), false);
        assert!(!pag2.hist_active);
        assert_eq!(pag2.live_since, now - 60 - NOSTR_LIVE_OVERLAP_SECS);
        for i in 0..NOSTR_HIST_PAGINATE_MIN_EVENTS {
            pag2.on_event("echo_live", now - (i as i64) * 5);
        }
        let backfill = pag2
            .on_live_eose("pk")
            .expect("bursty echo_live should trigger backfill");
        assert!(backfill.contains("\"echo_hist\""));
        assert!(pag2.hist_active);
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
