use super::{EchoEngine, EngineLock};
use crate::models::{CoreEvent, P2pConfig, P2pStatus, P2pTransferProgress, RelayStatus};
use crate::nostr::{now_unix_secs, NostrPool};
use crate::p2p::P2pNode;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const P2P_PREWARM_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(super) struct P2pFailureRecord {
    pub failures: u32,
    pub cooldown_until: Instant,
}

pub(super) fn p2p_cooldown_secs(failures: u32) -> u64 {
    match failures {
        0 => 0,
        1 => 30,
        2 => 60,
        _ => 120,
    }
}

pub(super) fn is_p2p_in_cooldown(
    map: &Mutex<HashMap<String, P2pFailureRecord>>,
    peer_pubkey: &str,
) -> bool {
    let now = Instant::now();
    map.guard()
        .get(peer_pubkey)
        .is_some_and(|rec| now < rec.cooldown_until)
}

pub(super) fn record_p2p_failure(
    map: &Mutex<HashMap<String, P2pFailureRecord>>,
    peer_pubkey: &str,
) {
    let now = Instant::now();
    let mut guard = map.guard();
    if guard.len() > 256 {
        guard.retain(|_, rec| now < rec.cooldown_until);
    }
    let next_failures = guard
        .get(peer_pubkey)
        .map(|r| r.failures.saturating_add(1).min(3))
        .unwrap_or(1);
    let secs = p2p_cooldown_secs(next_failures);
    guard.insert(
        peer_pubkey.to_owned(),
        P2pFailureRecord {
            failures: next_failures,
            cooldown_until: now + Duration::from_secs(secs),
        },
    );
}

pub(super) fn clear_p2p_failure(
    map: &Mutex<HashMap<String, P2pFailureRecord>>,
    peer_pubkey: &str,
) {
    map.guard().remove(peer_pubkey);
}

pub(super) fn clear_all_p2p_failures(map: &Mutex<HashMap<String, P2pFailureRecord>>) {
    map.guard().clear();
}

/// 供 `EchoEngine` 与后台异步消费任务共用的静默 P2P 预热函数（带 60s 单联系人冷却 + 尊重失败退避冷却）。
pub(super) fn try_prewarm_p2p_with(
    rt: &tokio::runtime::Handle,
    p2p_node: &Arc<Mutex<Option<Arc<P2pNode>>>>,
    cooldown: &Arc<Mutex<HashMap<String, Instant>>>,
    fail_cooldown: &Arc<Mutex<HashMap<String, P2pFailureRecord>>>,
    peer_pubkey: &str,
) {
    let pk = peer_pubkey.trim();
    if pk.len() != 64 {
        return;
    }
    if is_p2p_in_cooldown(fail_cooldown, pk) {
        return;
    }
    let Some(node) = p2p_node.guard().clone() else {
        return;
    };
    let st = node.status();
    if !st.enabled || st.blocked_by_proxy || node.has_active_session(pk) {
        return;
    }
    let now = Instant::now();
    {
        let mut map = cooldown.guard();
        if map
            .get(pk)
            .is_some_and(|last| now.saturating_duration_since(*last) < P2P_PREWARM_COOLDOWN)
        {
            return;
        }
        if map.len() > 256 {
            map.retain(|_, t| now.saturating_duration_since(*t) < P2P_PREWARM_COOLDOWN);
        }
        map.insert(pk.to_string(), now);
    }
    let peer = pk.to_string();
    rt.spawn(async move {
        let _ = node.connect_peer(peer, Duration::from_secs(8)).await;
    });
}

impl EchoEngine {
    pub(super) fn is_p2p_strict_proxy_privacy(&self) -> bool {
        self.storage
            .guard()
            .get_meta("p2p_strict_proxy_privacy")
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    }

    fn load_p2p_config(&self) -> (P2pConfig, bool, bool, Option<String>, PathBuf) {
        let st = self.storage.guard();
        let proxy = st
            .get_meta("nostr_proxy")
            .ok()
            .flatten()
            .unwrap_or_default();
        let strict_privacy = st
            .get_meta("p2p_strict_proxy_privacy")
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        // 默认不因配置 HTTP/SOCKS5 Nostr 代理而封杀 UDP P2P，仅在用户开启严格防泄漏模式时禁用
        let blocked_by_proxy = !proxy.trim().is_empty() && strict_privacy;
        let block_reason = if blocked_by_proxy {
            Some("已开启代理严格隐私模式，已禁止 UDP P2P 直连以隐藏真实 IP".to_string())
        } else {
            None
        };
        let cfg = P2pConfig::default();
        (
            cfg,
            strict_privacy,
            blocked_by_proxy,
            block_reason,
            st.media_dir().to_path_buf(),
        )
    }

    pub(super) fn p2p_node_handle(&self) -> Option<Arc<P2pNode>> {
        self.p2p_node.guard().clone()
    }

    pub(super) fn p2p_status(&self) -> P2pStatus {
        let mut st = self
            .p2p_node_handle()
            .map(|node| node.status())
            .unwrap_or_default();
        st.strict_proxy_privacy = self.is_p2p_strict_proxy_privacy();
        st
    }

    pub(super) fn try_prewarm_p2p(&self, peer_pubkey: &str) {
        try_prewarm_p2p_with(
            self.rt.handle(),
            &self.p2p_node,
            &self.p2p_prewarm_cooldown,
            &self.p2p_fail_cooldown,
            peer_pubkey,
        );
    }

    pub(super) fn restart_p2p_node(&self) {
        let mut guard = self.p2p_node.guard();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (cfg, strict_privacy, blocked_by_proxy, block_reason, media_dir) =
            self.load_p2p_config();
        let my_keys = self.keys.guard().clone();
        let expected_pk = my_keys.pubkey_hex();
        let events_st = self.events.clone();
        let keys_st = self.keys.clone();
        let pk_st = expected_pk.clone();
        let fail_cd_st = self.p2p_fail_cooldown.clone();
        clear_all_p2p_failures(&self.p2p_fail_cooldown);
        let on_status: Arc<dyn Fn(P2pStatus) + Send + Sync> = Arc::new(move |mut status| {
            if keys_st.guard().pubkey_hex() != pk_st {
                return;
            }
            for peer in &status.active_peers {
                if peer.connected {
                    clear_p2p_failure(&fail_cd_st, &peer.peer_pubkey);
                }
            }
            status.strict_proxy_privacy = strict_privacy;
            Self::push_event(&events_st, CoreEvent::P2pStatusChanged { status });
        });
        let events_pg = self.events.clone();
        let keys_pg = self.keys.clone();
        let on_progress: Arc<dyn Fn(P2pTransferProgress) + Send + Sync> =
            Arc::new(move |progress| {
                if keys_pg.guard().pubkey_hex() != expected_pk {
                    return;
                }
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

    pub(super) fn restart_nostr_pool(&self) {
        let mut guard = self.nostr_pool.guard();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (relays, proxy_url, relay_cursors, fallback_sync_cursor, expected_media) = {
            let st = self.storage.guard();
            let list = st.list_relays().unwrap_or_default();
            let mut cursors = HashMap::with_capacity(list.len());
            for r in &list {
                if let Some(ts) = st
                    .get_meta(&format!("nostr_sync_ts:{}", r.url))
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<i64>().ok())
                {
                    cursors.insert(r.url.clone(), ts);
                }
            }
            (
                list,
                st.get_meta("nostr_proxy").ok().flatten(),
                cursors,
                st.get_meta("nostr_last_sync_ts")
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<i64>().ok()),
                st.media_dir().to_path_buf(),
            )
        };
        let my_keys = self.keys.guard().clone();
        let expected_pk = my_keys.pubkey_hex();
        let events = self.events.clone();
        let storage = self.storage.clone();
        let keys_st = self.keys.clone();
        let pk_st = expected_pk.clone();
        let media_st = expected_media.clone();
        let wakeup = self.outbox_wakeup.clone();
        let p2p_st = self.p2p_node.clone();
        let prev_connected = Arc::new(Mutex::new(HashSet::<String>::new()));
        let on_status: Arc<dyn Fn(Vec<RelayStatus>) + Send + Sync> = Arc::new(move |list| {
            if keys_st.guard().pubkey_hex() != pk_st {
                return;
            }
            let mut newly_connected = false;
            let mut recovered_from_offline = false;
            {
                let mut prev = prev_connected.guard();
                let was_offline = prev.is_empty();
                let current: HashSet<String> = list
                    .iter()
                    .filter(|r| r.enabled && r.connected)
                    .map(|r| r.url.clone())
                    .collect();
                if current.iter().any(|u| !prev.contains(u)) {
                    newly_connected = true;
                }
                if was_offline && !current.is_empty() {
                    recovered_from_offline = true;
                }
                *prev = current;
            }
            if newly_connected {
                let st = storage.guard();
                if st.media_dir() == media_st.as_path() {
                    let _ = st.expedite_outbox(now_unix_secs());
                }
                wakeup.notify_one();
            }
            if recovered_from_offline {
                if let Some(node) = p2p_st.guard().clone() {
                    node.refresh_stun();
                }
            }
            Self::push_event(&events, CoreEvent::RelayStatusChanged { relays: list });
        });
        let storage_cur = self.storage.clone();
        let keys_cur = self.keys.clone();
        // 按单个中继独立记录同步游标，避免快/空中继污染慢中继的历史补拉进度
        let on_sync_cursor: Arc<dyn Fn(&str, i64) + Send + Sync> = Arc::new(move |relay_url, ts| {
            if ts <= 0 || keys_cur.guard().pubkey_hex() != expected_pk {
                return;
            }
            let st = storage_cur.guard();
            if st.media_dir() != expected_media.as_path() {
                return;
            }
            let key = format!("nostr_sync_ts:{relay_url}");
            let prev = st
                .get_meta(&key)
                .ok()
                .flatten()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            if ts > prev {
                let _ = st.set_meta(&key, &ts.to_string());
            }
        });
        let pool = NostrPool::spawn(
            self.rt.handle(),
            my_keys,
            relays,
            proxy_url,
            relay_cursors,
            fallback_sync_cursor,
            self.incoming_nostr_live_tx.clone(),
            self.incoming_nostr_hist_tx.clone(),
            on_status,
            on_sync_cursor,
        );
        let bot_keys = self.enabled_bot_keypairs();
        if !bot_keys.is_empty() {
            pool.set_bot_keys(&bot_keys);
        }
        *guard = Some(pool);
    }
}
