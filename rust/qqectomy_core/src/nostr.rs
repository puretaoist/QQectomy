//! Nostr 协议主力引擎：NIP-01 事件签名/校验 + NIP-17/NIP-59（Gift Wrap 端到端加密私聊与小群）
//! + 基于 `rust-nostr` (`nostr-sdk`, MIT) 的多中继连接池、NIP-42 自动鉴权、
//! NIP-17 (`kind: 10050`) 收件箱路由与 NIP-77 Negentropy 离线增量同步。

mod batches;
mod codec;
mod proxy_ws;
#[cfg(test)]
mod tests;

use self::batches::{aggregate_failures, classify_sdk_send_error, clean_relay_reason, Completion};
pub use self::batches::{PublishError, RelayFailure, RelayFailureKind};
pub use self::codec::{
    build_nip17_gift_wraps, build_nip17_gift_wraps_ext, compute_event_id, now_unix_secs,
    sign_event, unwrap_nip17_gift_wrap, verify_event, DecryptedNostrMessage, NostrError,
    NostrEvent, NostrRumor,
};
pub(crate) use self::codec::{
    build_nip17_gift_wraps_at, build_nip17_gift_wraps_full, build_nip17_gift_wraps_with_bot_tag,
    ReplyTags,
};
use self::proxy_ws::{resolve_effective_proxy, ProxyTarget, ProxyWsTransport};
use crate::crypto::EchoKeyPair;
use crate::models::RelayStatus;
use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt;
use nostr_sdk::authenticator::SignerAuthenticator;
use nostr_sdk::client::{Client, ClientNotification};
use nostr_sdk::monitor::{Monitor, MonitorNotification};
use nostr_sdk::prelude::{
    Event as SdkEvent, EventId, Filter, FinalizeEvent, InboxRelayList, Keys as SdkKeys, Kind,
    PublicKey as SdkPublicKey, RelayMessage, RelayUrl, SecretKey as SdkSecretKey, SubscriptionId,
    Timestamp,
};
use nostr_sdk::proxy::Proxy as SdkProxy;
use nostr_sdk::relay::{
    Relay, RelayCapabilities, RelayStatus as SdkRelayStatus, SleepWhenIdle, SyncDirection,
    SyncOptions,
};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Semaphore};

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
const NOSTR_BOTS_SUB_ID: &str = "echo_bots";
const NOSTR_BOTS_LIMIT_PER_KEY: usize = 100;

/// 为托管的独立 Bot 公钥列表构建 NIP-17 Gift Wrap 订阅过滤器（必须沿用 49h 外层随机时间窗口，避免中继滤掉实时消息）。
fn build_bot_filters(bot_pks: &[SdkPublicKey]) -> Vec<Filter> {
    let since = now_unix_secs()
        .saturating_sub(NOSTR_LIVE_OVERLAP_SECS)
        .max(0) as u64;
    bot_pks
        .iter()
        .map(|pk| {
            Filter::new()
                .kind(Kind::GiftWrap)
                .pubkey(*pk)
                .since(Timestamp::from_secs(since))
                .limit(NOSTR_BOTS_LIMIT_PER_KEY)
        })
        .collect()
}

/// 对端 `kind: 10050` 收件箱中继缓存配置。
const INBOX_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const INBOX_CACHE_MISS_TTL: Duration = Duration::from_secs(3 * 60);
const INBOX_CACHE_MAX_ENTRIES: usize = 256;
const MAX_PEER_INBOX_RELAYS: usize = 2;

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
        if self
            .entries
            .get(peer_hex)
            .is_some_and(|e| now < e.expires_at)
        {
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
    configured_urls: Arc<HashSet<RelayUrl>>,
    public_relay_urls: Arc<Vec<RelayUrl>>,
    peer_inboxes: Arc<Mutex<PeerInboxCache>>,
    bot_pubkeys: Arc<Mutex<Vec<SdkPublicKey>>>,
    bot_inbox_events: Arc<Mutex<Vec<(SdkPublicKey, Arc<SdkEvent>)>>>,
    bot_inbox_sent: Arc<Mutex<HashSet<(RelayUrl, SdkPublicKey)>>>,
    bot_eose_relays: Arc<Mutex<HashSet<RelayUrl>>>,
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
        let configured_urls: Arc<HashSet<RelayUrl>> =
            Arc::new(enabled_urls.iter().cloned().collect());
        let public_relay_urls: Arc<Vec<RelayUrl>> = Arc::new(
            enabled_urls
                .iter()
                .filter(|u| u.scheme().is_secure() && !u.is_local_addr())
                .cloned()
                .collect(),
        );
        let peer_inboxes = Arc::new(Mutex::new(PeerInboxCache::default()));
        let bot_pubkeys: Arc<Mutex<Vec<SdkPublicKey>>> = Arc::new(Mutex::new(Vec::new()));
        let bot_inbox_events: Arc<Mutex<Vec<(SdkPublicKey, Arc<SdkEvent>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let bot_inbox_sent: Arc<Mutex<HashSet<(RelayUrl, SdkPublicKey)>>> =
            Arc::new(Mutex::new(HashSet::new()));
        let live_eose_relays: Arc<Mutex<HashSet<RelayUrl>>> = Arc::new(Mutex::new(HashSet::new()));
        let bot_eose_relays: Arc<Mutex<HashSet<RelayUrl>>> = Arc::new(Mutex::new(HashSet::new()));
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
            let bot_eose_msg = bot_eose_relays.clone();
            let seen_msg = seen_wrap_items.clone();
            let mut stop_notif = stop_tx.subscribe();
            let live_sub = SubscriptionId::new(NOSTR_LIVE_SUB_ID);
            let bots_sub = SubscriptionId::new(NOSTR_BOTS_SUB_ID);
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
                                        // 仅当该中继对应订阅已完成 EOSE 之后到达的事件才视为实时消息，
                                        // 防止刚连上时的 49h 存量事件触发旧消息回执风暴或旧 Bot 点名重放
                                        let is_live = (subscription_id == live_sub
                                            && eose_msg.lock().unwrap().contains(&relay_url))
                                            || (subscription_id == bots_sub
                                                && bot_eose_msg.lock().unwrap().contains(&relay_url));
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
                                        RelayMessage::EndOfStoredEvents(sub_id)
                                            if sub_id.as_ref() == &bots_sub =>
                                        {
                                            bot_eose_msg.lock().unwrap().insert(relay_url);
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
            let bot_eose_mon = bot_eose_relays.clone();
            let bot_pks_mon = bot_pubkeys.clone();
            let bot_inboxes_mon = bot_inbox_events.clone();
            let bot_inbox_sent_mon = bot_inbox_sent.clone();
            let seen_mon = seen_wrap_items;
            let mut stop_mon = stop_tx.subscribe();
            let rt_mon = rt.clone();
            let live_sub = SubscriptionId::new(NOSTR_LIVE_SUB_ID);
            let bots_sub = SubscriptionId::new(NOSTR_BOTS_SUB_ID);
            // 仅对外宣告合法的公开 wss:// 收件箱中继（过滤本地/非加密地址）
            let my_inbox_event: Option<Arc<SdkEvent>> = if public_relay_urls.is_empty() {
                None
            } else {
                InboxRelayList::new((*public_relay_urls).clone())
                    .finalize(&sdk_keys)
                    .ok()
                    .map(Arc::new)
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
                                bot_eose_mon.lock().unwrap().remove(&relay_url);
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
                                let bots_sub_sync = bots_sub.clone();
                                let bot_pks_sync = bot_pks_mon.clone();
                                let bot_inboxes_sync = bot_inboxes_mon.clone();
                                let bot_sent_sync = bot_inbox_sent_mon.clone();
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

                                    // 同步上报本地托管独立 Bot 的 kind: 10050 收件箱列表与 echo_bots 订阅（复用现有连接，零额外 WebSocket）
                                    let current_bot_inboxes =
                                        bot_inboxes_sync.lock().unwrap().clone();
                                    for (bot_pk, ev) in current_bot_inboxes {
                                        if bot_sent_sync
                                            .lock()
                                            .unwrap()
                                            .insert((url_sync.clone(), bot_pk))
                                        {
                                            let r_pub = relay.clone();
                                            tokio::spawn(async move {
                                                let _ = r_pub
                                                    .send_event(&ev)
                                                    .ok_timeout(Duration::from_secs(6))
                                                    .await;
                                            });
                                        }
                                    }
                                    let current_bot_pks = bot_pks_sync.lock().unwrap().clone();
                                    if !current_bot_pks.is_empty() {
                                        let _ = relay
                                            .subscribe(build_bot_filters(&current_bot_pks))
                                            .with_id(bots_sub_sync)
                                            .await;
                                    } else if relay.subscription(&bots_sub_sync).await.is_some() {
                                        let _ = relay.unsubscribe(&bots_sub_sync).await;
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
            configured_urls,
            public_relay_urls,
            peer_inboxes,
            bot_pubkeys,
            bot_inbox_events,
            bot_inbox_sent,
            bot_eose_relays,
            stop_tx,
            runtime: rt.clone(),
            my_pubkey,
        }
    }

    /// 动态更新本地托管的独立 Bot 公钥集合，热更新所有已连通中继的 `echo_bots` 订阅与 `kind: 10050` 收件箱宣告（零断线重连）。
    pub fn set_bot_keys(&self, keys: &[EchoKeyPair]) {
        let mut pks = Vec::with_capacity(keys.len());
        let mut inboxes = Vec::with_capacity(keys.len());
        for kp in keys {
            let Ok(sdk_keys) = to_sdk_keys(kp) else {
                continue;
            };
            let pk = sdk_keys.public_key();
            pks.push(pk);
            if !self.public_relay_urls.is_empty() {
                if let Ok(ev) =
                    InboxRelayList::new((*self.public_relay_urls).clone()).finalize(&sdk_keys)
                {
                    inboxes.push((pk, Arc::new(ev)));
                }
            }
        }
        *self.bot_pubkeys.lock().unwrap() = pks.clone();
        *self.bot_inbox_events.lock().unwrap() = inboxes.clone();
        self.bot_eose_relays.lock().unwrap().clear();

        let client = self.client.clone();
        let configured = self.configured_urls.clone();
        let sent_cache = self.bot_inbox_sent.clone();
        self.runtime.spawn(async move {
            let relays_map = client.relays().await;
            let sub_id = SubscriptionId::new(NOSTR_BOTS_SUB_ID);
            if pks.is_empty() {
                for (url, relay) in relays_map {
                    if configured.contains(&url) && relay.status().is_connected() {
                        let _ = relay.unsubscribe(&sub_id).await;
                    }
                }
                return;
            }
            let filters = build_bot_filters(&pks);
            for (url, relay) in relays_map {
                if !configured.contains(&url) || !relay.status().is_connected() {
                    continue;
                }
                let _ = relay
                    .subscribe(filters.clone())
                    .with_id(sub_id.clone())
                    .await;
                for (bot_pk, ev) in &inboxes {
                    if sent_cache.lock().unwrap().insert((url.clone(), *bot_pk)) {
                        let r_pub = relay.clone();
                        let ev_pub = ev.clone();
                        tokio::spawn(async move {
                            let _ = r_pub
                                .send_event(&ev_pub)
                                .ok_timeout(Duration::from_secs(6))
                                .await;
                        });
                    }
                }
            }
        });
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
        self.publish_with_progress(events, None, completion)
    }

    pub(crate) fn publish_with_progress(
        &self,
        events: &[NostrEvent],
        accepted: Option<RecipientAccepted>,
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
                let mut progress = RecipientProgress::default();
                for (sdk_ev, peer_pk) in tracked_events {
                    if let (Some(_), Some(peer)) = (&accepted, &peer_pk) {
                        progress.add(peer);
                    }
                    let sem = sem.clone();
                    let client = client.clone();
                    let base = base_targets.clone();
                    let peer_inboxes = peer_inboxes.clone();
                    let my_pk = my_pubkey.clone();
                    futs.push(async move {
                        let Ok(_permit) = sem.acquire_owned().await else {
                            return (
                                peer_pk,
                                Err(vec![RelayFailure {
                                    relay: "pool".to_owned(),
                                    kind: RelayFailureKind::Ambiguous,
                                    message: "发送队列已关闭".to_owned(),
                                }]),
                            );
                        };
                        let targets = resolve_targets_with_peer_inbox(
                            &client,
                            base,
                            peer_pk.as_deref(),
                            &my_pk,
                            &peer_inboxes,
                        )
                        .await;
                        let result =
                            send_event_first_ok(&client, &targets, &sdk_ev, per_relay_timeout)
                                .await;
                        (peer_pk, result)
                    });
                }
                let mut failed: Option<Vec<RelayFailure>> = None;
                let mut write_error = None;
                while let Some((peer, result)) = futs.next().await {
                    if let Err(errors) = result {
                        if accepted.is_none() {
                            return Err(aggregate_failures(errors));
                        }
                        failed.get_or_insert_with(Vec::new).extend(errors);
                    } else if let (Some(peer), Some(record)) = (peer, accepted.as_ref()) {
                        if progress.complete(&peer) {
                            if let Err(err) = record(&peer) {
                                write_error = Some(err);
                            }
                        }
                    }
                }
                if let Some(message) = write_error {
                    return Err(PublishError::Unconfirmed {
                        message,
                        details: failed.unwrap_or_default(),
                    });
                }
                if let Some(failed) = failed {
                    return Err(aggregate_failures(failed));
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
                let _ =
                    send_event_first_ok(&client, &base_targets, &sdk_ev, Duration::from_secs(8))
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

pub(crate) type RecipientAccepted = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

// 每个收件人的全部分片都获中继确认后才记为成功。单片失败不影响其他成员。
#[derive(Default)]
struct RecipientProgress(HashMap<String, usize>);

impl RecipientProgress {
    fn add(&mut self, peer: &str) {
        *self.0.entry(peer.to_owned()).or_default() += 1;
    }

    fn complete(&mut self, peer: &str) -> bool {
        let Some(remaining) = self.0.get_mut(peer) else {
            return false;
        };
        *remaining -= 1;
        if *remaining != 0 {
            return false;
        }
        self.0.remove(peer);
        true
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
    let filter = Filter::new().author(pk).kind(Kind::InboxRelays).limit(1);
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
        let changed = entry.rtt_ms.is_none_or(|old| old.abs_diff(rtt_ms) >= 15);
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
