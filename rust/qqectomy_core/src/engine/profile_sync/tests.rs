use super::*;
use crate::models::Contact;
use crate::storage::ProfileTarget;
use std::collections::HashMap;

fn friend(peer: &str) -> Contact {
    serde_json::from_value(serde_json::json!({
        "id": format!("dm:{peer}"), "name": "Alice", "pubkey_hex": peer,
        "trust_state": "mutual", "updated_at": 1
    }))
    .unwrap()
}

#[test]
fn login_reconnect_and_unanswered_probe_do_not_require_opening_chat() {
    let store = Storage::open_in_memory().unwrap();
    let mut sync = ProfileSync::default();
    let peer = "ab".repeat(32);
    let mut c = friend(&peer);
    let now = 1_000_000;
    store.upsert_contact(&c).unwrap();
    assert!(sync.tick(&store, "me", None, false, now).is_empty());
    let jobs = sync.tick(&store, "me", None, true, now + 1);
    assert_eq!(jobs.len(), 1);
    assert!(matches!(
        jobs[0].request,
        SocialControl::ProfileRequest { .. }
    ));
    assert!(!jobs[0].direct);
    assert!(sync.tick(&store, "me", None, false, now + 2).is_empty());
    assert!(sync.tick(&store, "me", None, true, now + 3).is_empty());
    let later = now + 1 + PROFILE_RETRY;
    assert_eq!(sync.tick(&store, "me", None, true, later).len(), 1);
    store.confirm_profile(&peer, later, later).unwrap();
    store.confirm_profile(&peer, now, later).unwrap();
    c.avatar_sha256 = Some("cd".repeat(32));
    store.upsert_contact(&c).unwrap();
    let jobs = sync.tick(&store, "me", None, true, later + 1);
    assert_eq!(jobs.len(), 1);
    assert!(
        matches!(&jobs[0].request, SocialControl::AvatarRequest {sha256, ..} if Some(sha256) == c.avatar_sha256.as_ref())
    );
    c.avatar_sha256 = None;
    store.upsert_contact(&c).unwrap();
    assert!(sync.tick(&store, "me", None, true, later + 2).is_empty());
    assert_eq!(store.profile_targets().unwrap()[0].confirmed, later);
    store
        .update_contact_fields(&c.id, None, None, None, Some("blocked"))
        .unwrap();
    assert!(store.profile_targets().unwrap().is_empty());
    assert!(sync
        .tick(&store, "me", None, true, later + 86_401)
        .is_empty());
}

#[test]
fn pending_updates_survive_offline_replace_older_versions_and_stop_on_block() {
    let store = Storage::open_in_memory().unwrap();
    let peer = "ab".repeat(32);
    let c = friend(&peer);
    store.upsert_contact(&c).unwrap();
    store.queue_profile(7).unwrap();
    assert_eq!(store.pending_profiles(10).unwrap(), [(peer.clone(), 7)]);
    store.mark_profile_push(&peer, 7, Some(100)).unwrap();
    assert!(store.pending_profiles(11).unwrap().is_empty());
    assert_eq!(store.pending_profiles(100).unwrap().len(), 1);
    store.queue_profile(8).unwrap();
    store.mark_profile_push(&peer, 7, None).unwrap();
    assert!(store.profile_push_current(&peer, 8).unwrap());
    store
        .update_contact_fields(&c.id, None, None, None, Some("blocked"))
        .unwrap();
    assert!(!store.profile_push_current(&peer, 8).unwrap());
    assert!(store.pending_profiles(101).unwrap().is_empty());
    store
        .update_contact_fields(&c.id, None, None, None, Some("mutual"))
        .unwrap();
    assert!(store.pending_profiles(102).unwrap().is_empty());
}

#[test]
fn new_direct_session_refreshes_cached_profile_once_and_limits_bursts() {
    let mut scheduler = Scheduler::default();
    let peers: Vec<_> = (1..=5).map(|n| format!("{n:064x}")).collect();
    let targets = || {
        peers
            .iter()
            .map(|peer| ProfileTarget {
                peer: peer.clone(),
                group: None,
                missing: None,
                confirmed: 90_000,
                attempted: 0,
            })
            .collect()
    };
    let sessions = || {
        peers
            .iter()
            .map(|p| (p.clone(), "session".to_string()))
            .collect()
    };
    assert!(scheduler
        .plan(targets(), "me", HashMap::new(), true, 100_000)
        .is_empty());
    let first = scheduler.plan(targets(), "me", sessions(), true, 100_001);
    assert_eq!(first.len(), 3);
    assert!(first.iter().all(|job| job.direct));
    let rest = scheduler.plan(targets(), "me", sessions(), true, 100_003);
    assert_eq!(rest.len(), 2);
    assert!(scheduler
        .plan(targets(), "me", sessions(), true, 100_005)
        .is_empty());
    let retry = scheduler.plan(targets(), "me", sessions(), true, 100_091);
    assert_eq!(retry.len(), 3);
    assert!(retry.iter().all(|job| !job.direct));
}

#[test]
fn same_blob_is_requested_once_and_a_new_account_has_no_old_backoff() {
    let mut sync = ProfileSync::default();
    let stores = [
        Storage::open_in_memory().unwrap(),
        Storage::open_in_memory().unwrap(),
    ];
    for (account, store) in ["a", "b"].into_iter().zip(&stores) {
        for peer in ["ab".repeat(32), "cd".repeat(32)] {
            let mut c = friend(&peer);
            c.avatar_sha256 = Some("ef".repeat(32));
            store.upsert_contact(&c).unwrap();
        }
        assert_eq!(sync.tick(store, account, None, true, 100_000).len(), 1);
        store.profiles_dirty.set(true);
        assert!(sync.tick(store, account, None, true, 100_002).is_empty());
    }
}
