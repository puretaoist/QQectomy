use super::{EchoEngine, EngineLock};
use crate::models::{CoreEvent, P2pConfig, P2pStatus, P2pTransferProgress, RelayStatus};
use crate::nostr::NostrPool;
use crate::p2p::P2pNode;
use std::path::PathBuf;
use std::sync::Arc;

impl EchoEngine {
    fn load_p2p_config(&self) -> (P2pConfig, bool, Option<String>, PathBuf) {
        let st = self.storage.guard();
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
        let cfg = P2pConfig::default();
        (
            cfg,
            blocked_by_proxy,
            block_reason,
            st.media_dir().to_path_buf(),
        )
    }

    pub(super) fn p2p_node_handle(&self) -> Option<Arc<P2pNode>> {
        self.p2p_node.guard().clone()
    }

    pub(super) fn p2p_status(&self) -> P2pStatus {
        self.p2p_node_handle()
            .map(|node| node.status())
            .unwrap_or_default()
    }

    pub(super) fn restart_p2p_node(&self) {
        let mut guard = self.p2p_node.guard();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (cfg, blocked_by_proxy, block_reason, media_dir) = self.load_p2p_config();
        let my_keys = self.keys.guard().clone();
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

    pub(super) fn restart_nostr_pool(&self) {
        let mut guard = self.nostr_pool.guard();
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        let (relays, proxy_url) = {
            let st = self.storage.guard();
            (
                st.list_relays().unwrap_or_default(),
                st.get_meta("nostr_proxy").ok().flatten(),
            )
        };
        let my_keys = self.keys.guard().clone();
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
}
