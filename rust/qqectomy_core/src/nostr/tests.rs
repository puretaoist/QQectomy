use super::proxy_ws::{parse_proxy_url, ProxyTarget};
use super::*;

#[test]
fn group_progress_requires_all_chunks_per_recipient() {
    let mut progress = RecipientProgress::default();
    for peer in ["alice", "bob", "alice", "bob"] {
        progress.add(peer);
    }
    assert!(!progress.complete("alice"));
    assert!(!progress.complete("bob"));
    assert!(progress.complete("bob"));
    assert!(!progress.complete("bob"));
    assert!(!progress.complete("unknown"));
    assert!(progress.complete("alice"));
}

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
        .find(|w| {
            w.tags
                .iter()
                .any(|t| t.len() >= 2 && t[1] == bob.pubkey_hex())
        })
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
