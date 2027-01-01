use super::*;
use crate::nostr::build_nip17_gift_wraps_ext;
use std::path::PathBuf;

fn tmp_chunk_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("qqectomy_chunk_{tag}_{nanos}"))
}

#[test]
fn direct_and_group_membership_gates_are_distinct() {
    use ConversationKind::{Direct, Group};
    assert!(accepts_incoming(None, Direct, "bob"));
    assert!(!accepts_incoming(None, Group, "bob"));
    let mut conv = Conversation::empty("grp:1".into(), Group, "test".into(), "accepted".into());
    assert!(!accepts_incoming(Some(&conv), Group, "bob"));
    conv.members.push("bob".into());
    assert!(accepts_incoming(Some(&conv), Group, "bob"));
    conv.left_or_removed = true;
    assert!(!accepts_incoming(Some(&conv), Group, "bob"));
    conv.kind = Direct;
    conv.request_state = "rejected".into();
    assert!(!accepts_incoming(Some(&conv), Direct, "bob"));
}

#[test]
fn p2p_completes_relay_placeholder_without_a_second_unread() {
    let dir = tmp_chunk_dir("p2p_completion");
    let st = Storage::open(&dir).unwrap();
    let sender = "ab".repeat(32);
    let cid = format!("dm:{sender}");
    let mut conv = Conversation::empty(
        cid.clone(),
        ConversationKind::Direct,
        "Bob".into(),
        "accepted".into(),
    );
    conv.peer_pubkey = Some(sender.clone());
    st.upsert_conversation(&conv).unwrap();

    let bytes = b"confirmed payload";
    let size = bytes.len() as u64;
    let id = "msg:partial";
    st.record_attachment_manifest(id, &cid, &sender, &sha256_hex(bytes), size)
        .unwrap();
    let mut msg = Message {
        id: id.into(),
        conversation_id: cid.clone(),
        sender_id: sender,
        sender_name: "Bob".into(),
        body: String::new(),
        transport: TransportKind::Nostr,
        encrypted: true,
        outgoing: false,
        status: MessageStatus::Sent,
        created_at: 10,
        attachment_name: Some("a.bin".into()),
        attachment_path: None,
        attachment_size: size as i64,
        error: None,
        fallback_reason: None,
        ..Message::default()
    };
    let pending = ReceivedMessage::persist(&st, msg.clone(), true).unwrap();
    assert!(!pending.updated);
    assert!(pending.message.attachment_path.is_none());
    st.schedule_media_ref(id, 10).unwrap();
    assert_eq!(st.pending_media_fetches("me", 11).unwrap().len(), 1);
    let path = st.store_media_blob("a.bin", bytes, 11).unwrap();
    msg.transport = TransportKind::P2p;
    msg.attachment_path = Some(path.to_string_lossy().into_owned());
    let completed = ReceivedMessage::persist(&st, msg.clone(), false).unwrap();
    assert!(completed.updated);
    assert!(st.pending_media_fetches("me", 12).unwrap().is_empty());
    assert_eq!(completed.message.attachment_path, msg.attachment_path);
    assert!(ReceivedMessage::persist(&st, msg, false).is_none());
    assert_eq!(st.get_conversation(&cid).unwrap().unwrap().unread_count, 1);
    drop(st);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sticker_28kb_chunks_persist_across_restart_and_reassemble_out_of_order() {
    let alice = EchoKeyPair::generate();
    let bob = EchoKeyPair::generate();
    let raw: Vec<u8> = (0..(28 * 1024))
        .map(|i| ((i * 29 + 7) % 251) as u8)
        .collect();
    let sha = sha256_hex(&raw);
    let desc = ContentDescriptor {
        sha256: sha.clone(),
        mime: "image/png".to_owned(),
        size: raw.len() as u64,
        file_name: format!("sticker_{sha}.png"),
    };

    let payloads =
        delivery::encode_small_media_payloads("msg:sticker-28k", "", &desc, &raw).unwrap();
    assert!(payloads.len() >= 9 && payloads.len() <= 14);

    let mut bob_wraps = Vec::new();
    for payload in &payloads {
        assert!(payload.starts_with(NOSTR_SMALL_MEDIA_CHUNK_PREFIX));
        let (_, wraps) = build_nip17_gift_wraps_ext(
            &alice,
            &[bob.pubkey_hex()],
            payload,
            None,
            None,
            Some("msg:sticker-28k"),
            false,
        )
        .unwrap();
        assert_eq!(wraps.len(), 1);
        // 每片双层 NIP-44 Gift Wrap 必须严格小于 16384B（兼容最严中继 max_content_length）
        assert!(
            wraps[0].content.len() <= 16_384,
            "wrap.content.len() = {} exceeded 16384",
            wraps[0].content.len()
        );
        bob_wraps.push(wraps.into_iter().next().unwrap());
    }

    let dir = tmp_chunk_dir("persist");
    let split_at = bob_wraps.len() - 1;
    // 第一阶段：先逆序收到除最后一片外的全部分片（含重复分片），然后关闭数据库模拟断网/重启 1 小时
    {
        let st = Storage::open(&dir).unwrap();
        for (i, wrap) in bob_wraps.iter().rev().take(split_at).enumerate() {
            let dec = unwrap_nip17_gift_wrap(&bob, wrap).unwrap();
            let raw_chunk = dec
                .content
                .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                .unwrap();
            let chunk: NostrInlineMediaChunk = serde_json::from_str(raw_chunk).unwrap();
            let raw_bytes = B64.decode(&chunk.data_b64).unwrap();
            if i == 0 {
                assert!(st
                    .store_nostr_media_chunk(&dec.sender_pubkey, &chunk, &raw_bytes, 1_000)
                    .unwrap()
                    .is_none());
            }
            assert!(st
                .store_nostr_media_chunk(&dec.sender_pubkey, &chunk, &raw_bytes, 1_000)
                .unwrap()
                .is_none());
        }
    }

    // 第二阶段：1 小时后重新打开数据库并补齐最后一片，仍应精准重组并通过 SHA-256 校验
    let st2 = Storage::open(&dir).unwrap();
    let last_wrap = &bob_wraps[0];
    let dec = unwrap_nip17_gift_wrap(&bob, last_wrap).unwrap();
    let raw_chunk = dec
        .content
        .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
        .unwrap();
    let chunk: NostrInlineMediaChunk = serde_json::from_str(raw_chunk).unwrap();
    let raw_bytes = B64.decode(&chunk.data_b64).unwrap();
    let (mid, body, out_desc, out_bytes) = st2
        .store_nostr_media_chunk(&dec.sender_pubkey, &chunk, &raw_bytes, 4_600)
        .unwrap()
        .expect("all chunks should reassemble after restart");
    assert_eq!(mid, "msg:sticker-28k");
    assert_eq!(body, "");
    assert_eq!(out_desc.sha256, sha);
    assert_eq!(out_bytes, raw);
    drop(st2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn group_with_long_caption_dynamically_chunks_under_16kb() {
    let alice = EchoKeyPair::generate();
    let members: Vec<EchoKeyPair> = (0..10).map(|_| EchoKeyPair::generate()).collect();
    let member_pks: Vec<String> = members.iter().map(EchoKeyPair::pubkey_hex).collect();
    let raw: Vec<u8> = (0..(12 * 1024))
        .map(|i| ((i * 17 + 3) % 251) as u8)
        .collect();
    let sha = sha256_hex(&raw);
    let desc = ContentDescriptor {
        sha256: sha.clone(),
        mime: "image/png".to_owned(),
        size: raw.len() as u64,
        file_name: format!("sticker_{sha}.png"),
    };
    let long_body = "群聊长附言测试内容".repeat(80);
    // 10 个群成员标签 + 群标题估算开销
    let overhead = 280 + member_pks.len() * 78 + 80;
    let payloads = delivery::encode_small_media_payloads_with_overhead(
        "msg:grp-long",
        &long_body,
        &desc,
        &raw,
        overhead,
    )
    .unwrap();
    assert!(payloads.len() >= 5);
    for payload in &payloads {
        let (_, wraps) = build_nip17_gift_wraps_ext(
            &alice,
            &member_pks,
            payload,
            Some("group-123456"),
            Some("测试十人加密小群"),
            Some("msg:grp-long"),
            false,
        )
        .unwrap();
        for wrap in wraps {
            assert!(
                wrap.content.len() <= 16_384,
                "group wrap.content.len() = {} exceeded 16384",
                wrap.content.len()
            );
        }
    }
}

#[test]
fn tiny_small_media_keeps_single_event_backward_compat_under_16kb() {
    let alice = EchoKeyPair::generate();
    let bob = EchoKeyPair::generate();
    let raw = vec![0x42u8; 2048];
    let sha = sha256_hex(&raw);
    let desc = ContentDescriptor {
        sha256: sha.clone(),
        mime: "image/png".to_owned(),
        size: raw.len() as u64,
        file_name: format!("sticker_{sha}.png"),
    };
    let payloads = delivery::encode_small_media_payloads("msg:tiny", "hi", &desc, &raw).unwrap();
    assert_eq!(payloads.len(), 1);
    assert!(payloads[0].starts_with(NOSTR_SMALL_MEDIA_PREFIX));
    let (_, wraps) = build_nip17_gift_wraps_ext(
        &alice,
        &[bob.pubkey_hex()],
        &payloads[0],
        None,
        None,
        Some("msg:tiny"),
        false,
    )
    .unwrap();
    assert!(wraps[0].content.len() <= 16_384);
}

#[test]
fn tampered_small_media_chunk_is_rejected() {
    let dir = tmp_chunk_dir("tampered");
    let st = Storage::open(&dir).unwrap();
    let raw = vec![0x11u8; 4096];
    let sha = sha256_hex(&raw);
    let desc = ContentDescriptor {
        sha256: sha,
        mime: "image/png".to_owned(),
        size: raw.len() as u64,
        file_name: "bad.png".to_owned(),
    };
    let payloads = delivery::encode_small_media_payloads("msg:bad", "", &desc, &raw).unwrap();
    assert_eq!(payloads.len(), 2);
    let c0: NostrInlineMediaChunk = serde_json::from_str(
        payloads[0]
            .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
            .unwrap(),
    )
    .unwrap();
    let c1: NostrInlineMediaChunk = serde_json::from_str(
        payloads[1]
            .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
            .unwrap(),
    )
    .unwrap();
    let mut bytes0 = B64.decode(&c0.data_b64).unwrap();
    bytes0[0] ^= 0xFF;
    let bytes1 = B64.decode(&c1.data_b64).unwrap();
    assert!(st
        .store_nostr_media_chunk("alice", &c0, &bytes0, 1_000)
        .unwrap()
        .is_none());
    assert!(st
        .store_nostr_media_chunk("alice", &c1, &bytes1, 1_001)
        .unwrap()
        .is_none());
    drop(st);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sticker_128kb_chunks_missing_bitmap_and_peer_known_media_work() {
    let dir = tmp_chunk_dir("bitmap_128k");
    let st = Storage::open(&dir).unwrap();
    let raw: Vec<u8> = (0..(128 * 1024))
        .map(|i| ((i * 19 + 11) % 251) as u8)
        .collect();
    let sha = sha256_hex(&raw);
    let desc = ContentDescriptor {
        sha256: sha.clone(),
        mime: "image/jpeg".to_owned(),
        size: raw.len() as u64,
        file_name: format!("sticker_{sha}.jpg"),
    };
    let payloads =
        delivery::encode_small_media_payloads("msg:big-128k", "", &desc, &raw).unwrap();
    assert!(payloads.len() >= 42 && payloads.len() <= 48);

    // 模拟丢失中间片和末片，重启后必须能主动发现缺口。
    let last = payloads.len() - 1;
    let mut skipped = Vec::new();
    for (idx, payload) in payloads.iter().enumerate() {
        let chunk: NostrInlineMediaChunk = serde_json::from_str(
            payload
                .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                .unwrap(),
        )
        .unwrap();
        let bytes = B64.decode(&chunk.data_b64).unwrap();
        if idx == 2 || idx == last {
            skipped.push((chunk, bytes));
            continue;
        }
        assert!(st
            .store_nostr_media_chunk("alice", &chunk, &bytes, 2_000)
            .unwrap()
            .is_none());
    }
    assert!(st.pending_media_fetches("me", 2_001).unwrap().is_empty());
    drop(st);
    let st = Storage::open(&dir).unwrap();
    let due = st.pending_media_fetches("me", 2_004).unwrap();
    assert_eq!(
        due,
        vec![(
            "alice".to_string(),
            "msg:big-128k".to_string(),
            sha.clone(),
            true
        )]
    );
    assert!(st.pending_media_fetches("alice", 2_004).unwrap().is_empty());
    let (miss_sha, miss_total, missing) = st
        .missing_nostr_media_chunks("alice", "msg:big-128k")
        .unwrap()
        .expect("should report missing chunks");
    assert_eq!(miss_sha, sha);
    assert_eq!(usize::from(miss_total), payloads.len());
    assert_eq!(missing, vec![2, last as u16]);

    // 选择性补发两片后精准重组
    assert!(st
        .store_nostr_media_chunk("alice", &skipped[0].0, &skipped[0].1, 2_005)
        .unwrap()
        .is_none());
    let (mid, _, _, assembled) = st
        .store_nostr_media_chunk("alice", &skipped[1].0, &skipped[1].1, 2_006)
        .unwrap()
        .expect("selective repair should complete reassembly");
    assert_eq!(mid, "msg:big-128k");
    assert_eq!(assembled, raw);
    assert!(st.pending_media_fetches("me", 2_010).unwrap().is_empty());

    // 验证统一媒体 SHA-256 已知持有记录
    assert!(!st.peer_has_media("alice", &sha));
    st.mark_peer_has_media("alice", &sha, 2_010).unwrap();
    assert!(st.peer_has_media("alice", &sha));
    st.unmark_peer_has_media("alice", &sha).unwrap();
    assert!(!st.peer_has_media("alice", &sha));

    drop(st);
    let _ = std::fs::remove_dir_all(dir);
}
