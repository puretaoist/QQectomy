use super::super::{avatar, delivery, EchoEngine, EngineLock};
use crate::crypto::EchoKeyPair;
use crate::nostr::NostrPool;
use crate::p2p::P2pNode;
use crate::social::{valid_avatar_sha256, SOCIAL_CTRL_PREFIX};
use crate::storage::Storage;
use std::sync::{Arc, Mutex};

pub(in crate::engine) fn push_pending(
    storage: &Arc<Mutex<Storage>>,
    keys: &EchoKeyPair,
    node: Option<&Arc<P2pNode>>,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    relay: bool,
    now: i64,
    directory: &std::path::Path,
) {
    if !relay && node.is_none_or(|n| !n.status().active_peers.iter().any(|p| p.connected)) {
        return;
    }
    let st = storage.guard();
    if st.media_dir() != directory {
        return;
    }
    let Ok(pending) = st.pending_profiles(now) else {
        return;
    };
    let mut sent = 0;
    for (peer, version) in pending {
        let direct = node.filter(|n| n.has_active_session(&peer)).cloned();
        if (!relay && direct.is_none())
            || !valid_avatar_sha256(&peer)
            || peer == keys.pubkey_hex()
            || st.is_blocked_sender(Some(&peer), None).unwrap_or(true)
        {
            continue;
        }
        let Some(profile) = avatar::signed_profile(&st, keys, version) else {
            continue;
        };
        let Ok(json) = serde_json::to_string(&profile) else {
            continue;
        };
        if st
            .mark_profile_push(&peer, version, Some(now + super::PROFILE_RETRY))
            .is_err()
        {
            continue;
        }
        let content = format!("{SOCIAL_CTRL_PREFIX}{json}");
        let storage = storage.clone();
        let directory = directory.to_owned();
        let pool = pool.clone();
        let keys = keys.clone();
        tokio::spawn(async move {
            let current = || {
                let st = storage.guard();
                st.media_dir() == directory.as_path()
                    && st.profile_push_current(&peer, version).unwrap_or(false)
            };
            if !current() {
                return;
            }
            let delivered = if let Some(node) = direct {
                let chat = EchoEngine::p2p_social_chat(&peer, &content);
                node.send_text(peer.clone(), chat).await.is_ok()
            } else {
                false
            };
            if !delivered && !current() {
                return;
            }
            let recipient = peer.clone();
            let done = move |result: Result<(), String>| {
                if result.is_ok() {
                    let st = storage.guard();
                    if st.media_dir() == directory.as_path() {
                        let _ = st.mark_profile_push(&recipient, version, None);
                    }
                }
            };
            if delivered {
                done(Ok(()));
            } else {
                delivery::publish_control_tracked(&pool, &keys, &[peer], &content, done);
            }
        });
        sent += 1;
        if sent == 3 {
            break;
        }
    }
}
