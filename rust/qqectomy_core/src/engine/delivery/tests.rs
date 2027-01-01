use super::*;

#[test]
fn email_fallback_uses_structured_publish_error() {
    use crate::nostr::{RelayFailure, RelayFailureKind};
    assert!(PublishError::NoConnectedRelay.can_fallback_to_email());
    assert!(PublishError::AllRelaysRejected {
        message: "rejected".into(),
        details: vec![RelayFailure {
            relay: "wss://a".into(),
            kind: RelayFailureKind::DefinitiveReject,
            message: "blocked".into(),
        }],
    }
    .can_fallback_to_email());
    let unconfirmed = PublishError::Unconfirmed {
        message: "timeout".into(),
        details: vec![],
    };
    assert!(!unconfirmed.can_fallback_to_email());
    assert!(unconfirmed.is_unconfirmed());
    assert!(!PublishError::Failed {
        message: "interrupted".into()
    }
    .can_fallback_to_email());
}

#[test]
fn same_second_messages_keep_order_and_receipt_format() {
    let now = now_unix_secs();
    let ids: Vec<_> = (0..128).map(|_| next_message_id(now)).collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(ids.iter().all(|id| id
        .strip_prefix("msg:")
        .is_some_and(|s| { s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit()) })));
}

#[test]
fn tracked_publish_reports_preflight_failures_once() {
    let pool = Mutex::new(None);
    for (wraps, expected) in [
        (Err("encode".to_owned()), failed("encode".to_owned())),
        (Ok(Vec::new()), PublishError::NoConnectedRelay),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        publish_tracked(&pool, wraps, Box::new(move |r| tx.send(r).unwrap()));
        assert_eq!(rx.try_recv().unwrap(), Err(expected));
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn retry_excludes_new_members_removed_members_and_missing_snapshots() {
    let mut peers = vec!["old".into(), "new".into()];
    let mut emails = vec!["old@example.org".into(), "new@example.org".into()];
    let pending = vec!["old".into(), "gone".into(), "old@example.org".into()];
    restrict_group_retry(&pending, &mut peers, &mut emails).unwrap();
    assert_eq!(peers, vec!["old"]);
    assert_eq!(emails, vec!["old@example.org"]);
    assert!(restrict_group_retry(&[], &mut peers, &mut emails).is_err());
    assert!(restrict_group_retry(&["gone".into()], &mut peers, &mut emails).is_err());
}

#[test]
fn mixed_delivery_waits_for_both_channels_and_retains_errors() {
    let results = Arc::new(Mutex::new(Vec::new()));
    let output = results.clone();
    let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
    email(Ok(()));
    assert!(results.guard().is_empty());
    let error = PublishError::Unconfirmed {
        message: "中继未确认".to_owned(),
        details: vec![],
    };
    nostr(Err(error.clone()));
    assert_eq!(*results.guard(), vec![Err(error)]);

    let output = results.clone();
    let (nostr, email) = split_completion(Box::new(move |result| output.guard().push(result)));
    nostr(Ok(()));
    assert_eq!(results.guard().len(), 1);
    email(Ok(()));
    assert_eq!(results.guard()[1], Ok(()));
}
