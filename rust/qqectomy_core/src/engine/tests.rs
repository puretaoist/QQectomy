use super::{
    avatar, classify_content_kind, decide_transport, plan_route, social_inbox, EchoEngine,
};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    ContentKind, CoreEvent, Message, MessageStatus, RoutePreference, TransportKind,
};
use crate::nostr::{build_nip17_gift_wraps_ext, unwrap_nip17_gift_wrap};
use crate::social::{
    random_group_id, sign_group_invite, sign_group_update_with_avatar,
    sign_profile_update_with_avatar, AvatarMeta, SocialControl, AVATAR_MIME_PNG,
    SOCIAL_CTRL_PREFIX,
};
use crate::social::{sign_group_update, sign_profile_update};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn receive_control(
    storage: &Arc<Mutex<Storage>>,
    events: &Arc<Mutex<VecDeque<CoreEvent>>>,
    account: &str,
    peer: &str,
    control: SocialControl,
) {
    let wire = serde_json::to_vec(&control).unwrap();
    let decoded = serde_json::from_slice(&wire).unwrap();
    social_inbox::handle_social_control(storage, events, account, peer, decoded);
}

fn test_avatar_png(width: u32) -> Vec<u8> {
    crate::social::test_avatar_png(width, width)
}

#[test]
fn group_bot_profile_and_avatar_do_not_create_a_friend() {
    let dir = std::env::temp_dir().join(format!("qqectomy_bot_profile_{}", rand::random::<u64>()));
    let engine = EchoEngine::open(&dir).unwrap();
    engine.shutdown();
    let keys = engine.keys.lock().unwrap().clone();
    let me = keys.pubkey_hex();
    let bot = EchoKeyPair::generate();
    let pk = bot.pubkey_hex();
    let mut group = crate::models::Conversation::empty(
        format!("grp:{}", random_group_id()),
        crate::models::ConversationKind::Group,
        "test".into(),
        "accepted".into(),
    );
    group.members = vec![me.clone(), pk.clone()];
    group.group_owner = Some(me.clone());
    let png = test_avatar_png(64);
    let hash = sha256_hex(&png);
    let profile = || {
        crate::social::sign_bot_profile_update_with_avatar(
            &bot,
            2,
            "Helper".into(),
            AvatarMeta {
                sha256: Some(hash.clone()),
                mime: Some(AVATAR_MIME_PNG.into()),
                size: Some(png.len() as u64),
            },
            None,
            crate::nostr::now_unix_secs(),
        )
        .unwrap()
    };
    receive_control(&engine.storage, &engine.events, &me, &pk, profile());
    {
        let st = engine.storage.lock().unwrap();
        assert!(st.display_contact(&pk).unwrap().is_none());
        st.upsert_conversation(&group).unwrap();
    }
    receive_control(&engine.storage, &engine.events, &me, &pk, profile());
    let mut inbox = avatar::Inbox::default();
    for (index, part) in png.chunks(3072).enumerate() {
        inbox.receive(
            &engine.storage,
            &engine.events,
            &keys,
            &pk,
            SocialControl::AvatarChunk {
                sha256: hash.clone(),
                group_id: None,
                size: png.len(),
                index,
                data: B64.encode(part),
            },
            avatar::Channel::Relay(engine.nostr_pool.clone()),
        );
    }
    {
        let st = engine.storage.lock().unwrap();
        st.clear_media_cache().unwrap();
        let c = st.display_contact(&pk).unwrap().unwrap();
        assert!(c.is_bot);
        assert_eq!(c.name, "Helper");
        assert_eq!(fs::read(c.avatar_path.unwrap()).unwrap(), png);
        assert!(st.find_contact_by_pubkey(&pk).unwrap().is_none());
        group.left_or_removed = true;
        st.upsert_conversation(&group).unwrap();
        assert!(st.display_contact(&pk).unwrap().is_none());
        st.clear_media_cache().unwrap();
        assert!(st.avatar_path(Some(&hash)).is_none());
    }
    drop(engine);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn hybrid_routing_prefers_nostr_and_falls_back_to_email() {
    assert_eq!(
        decide_transport(RoutePreference::Auto, true, true, true, true, false).unwrap(),
        TransportKind::Nostr
    );
    assert_eq!(
        decide_transport(RoutePreference::Auto, true, true, true, true, true).unwrap(),
        TransportKind::Email
    );
    assert_eq!(
        decide_transport(RoutePreference::Auto, true, true, false, true, false).unwrap(),
        TransportKind::Email
    );
    assert_eq!(
        decide_transport(RoutePreference::Auto, false, true, true, true, false).unwrap(),
        TransportKind::Email
    );
    assert_eq!(
        decide_transport(RoutePreference::ForceEmail, true, true, true, true, false).unwrap(),
        TransportKind::Email
    );
}

#[test]
fn content_aware_routing_matrix_enforces_p0_rules() {
    // 1. 普通文字：无现成 P2P 会话时绝不等待 P2P 超时，直接走 Nostr
    let p_text_no_sess = plan_route(
        RoutePreference::Auto,
        ContentKind::Text,
        true,
        true,
        false,
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(p_text_no_sess.primary, TransportKind::Nostr);

    // 2. 普通文字：已有可复用 P2P 直连时先走 P2P，失败降级 Nostr
    let p_text_active = plan_route(
        RoutePreference::Auto,
        ContentKind::Text,
        true,
        true,
        true,
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(p_text_active.primary, TransportKind::P2p);
    assert_eq!(p_text_active.fallback, Some(TransportKind::Nostr));

    // 3. 小内容（<= 28KB）：P2P -> Nostr 加密内嵌 -> Email
    assert_eq!(
        classify_content_kind(Some(12 * 1024)),
        ContentKind::SmallMedia
    );
    let p_small = plan_route(
        RoutePreference::Auto,
        ContentKind::SmallMedia,
        true,
        true,
        false,
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(p_small.primary, TransportKind::P2p);
    assert_eq!(p_small.fallback, Some(TransportKind::Nostr));
    assert!(p_small.inline_nostr_media);

    // 4. 大附件（> 28KB）：P2P -> Email，绝不进入 Nostr
    assert_eq!(
        classify_content_kind(Some(2 * 1024 * 1024)),
        ContentKind::LargeFile
    );
    let p_large = plan_route(
        RoutePreference::Auto,
        ContentKind::LargeFile,
        true,
        true,
        false,
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(p_large.primary, TransportKind::P2p);
    assert_eq!(p_large.fallback, Some(TransportKind::Email));
    assert!(!p_large.inline_nostr_media);

    // 5. 手动强制 Nostr 禁止大附件进入 Nostr
    let err = plan_route(
        RoutePreference::ForceNostr,
        ContentKind::LargeFile,
        true,
        true,
        true,
        true,
        true,
        true,
    )
    .unwrap_err();
    assert!(err.contains("大附件"));

    // 6. 手动强制邮箱优先级高于自动 P2P
    let p_force_mail = plan_route(
        RoutePreference::ForceEmail,
        ContentKind::Text,
        true,
        true,
        true,
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(p_force_mail.primary, TransportKind::Email);
    assert_eq!(p_force_mail.fallback, None);
}

#[test]
fn multi_account_isolation_and_no_nsec_in_get_identity() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("qqectomy_eng_multi_{nanos}"));
    let eng = EchoEngine::open(&root).unwrap();

    // 1. get_identity 不得返回 nsec
    let id_resp = eng.handle_command(r#"{"cmd":"get_identity"}"#);
    assert_eq!(id_resp["ok"], true);
    assert!(id_resp["data"].get("nsec").is_none());
    let pk_a = id_resp["data"]["pubkey_hex"].as_str().unwrap().to_string();

    // 2. 显式导出必须 confirm=true
    assert_eq!(
        eng.handle_command(r#"{"cmd":"export_nsec","confirm":false}"#)["ok"],
        false
    );
    let exp = eng.handle_command(r#"{"cmd":"export_nsec","confirm":true}"#);
    assert_eq!(exp["ok"], true);
    assert!(exp["data"]["nsec"].as_str().unwrap().starts_with("nsec1"));

    // 3. 在账号 A 中创建联系人与设置昵称
    let _ = eng.handle_command(r#"{"cmd":"set_display_name","name":"账号A"}"#);
    let _ = eng.handle_command(&format!(
        r#"{{"cmd":"upsert_direct_chat","name":"好友A","npub_or_hex":"{}"}}"#,
        "aa".repeat(32)
    ));
    assert_eq!(
        eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 4. 新建账号 B 并自动切换：账号 A 的联系人、昵称完全隔离
    let create_b = eng
        .handle_command(r#"{"cmd":"create_account","display_name":"账号B","local_note":"备用号"}"#);
    assert_eq!(create_b["ok"], true);
    let pk_b = create_b["data"]["pubkey_hex"].as_str().unwrap().to_string();
    assert_ne!(pk_a, pk_b);
    let draft_id = "dm:shared".to_owned();
    eng.cmd_set_draft(draft_id.clone(), "B".into(), Some(pk_b.clone()))
        .unwrap();
    assert!(eng
        .cmd_set_draft(draft_id.clone(), "A".into(), Some(pk_a.clone()))
        .is_err());
    assert_eq!(
        eng.cmd_get_draft(draft_id, Some(pk_b.clone())).unwrap()["text"],
        "B"
    );
    assert_eq!(create_b["data"]["display_name"], "账号B");
    assert_eq!(
        eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 5. 切回账号 A：原联系人与昵称完整恢复
    let sw = eng.handle_command(&format!(
        r#"{{"cmd":"switch_account","pubkey_hex":"{pk_a}"}}"#
    ));
    assert_eq!(sw["ok"], true);
    assert_eq!(sw["data"]["display_name"], "账号A");
    assert_eq!(
        eng.handle_command(r#"{"cmd":"list_conversations"}"#)["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    eng.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn contacts_self_block_merge_tx_and_group_security_controls() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("qqectomy_eng_social_{nanos}"));
    let eng = EchoEngine::open(&root).unwrap();

    let my_id = eng.handle_command(r#"{"cmd":"get_identity"}"#);
    let my_npub = my_id["data"]["npub"].as_str().unwrap().to_string();

    // 1. 不允许添加自己为普通联系人；文件传输助手有独立入口
    let self_err = eng.handle_command(&format!(
        r#"{{"cmd":"upsert_direct_chat","name":"自己","npub_or_hex":"{my_npub}"}}"#
    ));
    assert_eq!(self_err["ok"], false);
    let saved = eng.handle_command(r#"{"cmd":"open_saved_messages"}"#);
    assert_eq!(saved["ok"], true);
    assert!(saved["data"]["id"].as_str().unwrap().starts_with("self:"));

    // 2. 先建纯邮箱联系人并插入历史消息，再绑定 Nostr npub → 事务合并，不产生两个会话且保留历史消息
    let peer_kp = EchoKeyPair::generate();
    let mail_chat =
        eng.handle_command(r#"{"cmd":"upsert_direct_chat","name":"小李备注","email":"li@qq.com"}"#);
    assert_eq!(mail_chat["ok"], true);
    let mail_cid = mail_chat["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(mail_cid, "mail:li@qq.com");
    {
        let st = eng.storage.lock().unwrap();
        let original = Message {
            id: "msg:before-merge".to_string(),
            conversation_id: mail_cid.clone(),
            sender_id: "li@qq.com".to_string(),
            sender_name: "小李".to_string(),
            body: "合并前的邮件历史".to_string(),
            transport: TransportKind::Email,
            encrypted: false,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: 1700000100,
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: None,
            ..Message::default()
        };
        assert!(st.insert_message(&original).unwrap());
        assert!(!st.insert_message(&original).unwrap());
    }
    let merged = eng.handle_command(&format!(
        r#"{{"cmd":"upsert_direct_chat","name":"","npub_or_hex":"{}","email":"li@qq.com"}}"#,
        peer_kp.npub()
    ));
    assert_eq!(merged["ok"], true);
    let dm_cid = merged["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(dm_cid, format!("dm:{}", peer_kp.pubkey_hex()));
    // 保留本地备注且历史消息迁移成功，旧 mail: 会话消失
    assert_eq!(merged["data"]["title"], "小李备注");
    let msgs = eng.handle_command(&format!(
        r#"{{"cmd":"list_messages","conversation_id":"{dm_cid}"}}"#
    ));
    assert_eq!(msgs["data"].as_array().unwrap().len(), 1);
    assert_eq!(msgs["data"][0]["body"], "合并前的邮件历史");

    // 3. 远端签名 ProfileUpdate 不得覆盖本地备注名
    let upd =
        sign_profile_update(&peer_kp, 1, "小李的新网名".to_string(), None, 1700000200).unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &eng.keys.lock().unwrap().pubkey_hex(),
        &peer_kp.pubkey_hex(),
        upd,
    );
    let contact = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert_eq!(contact.local_alias, "小李备注");
    assert_eq!(contact.public_name, "小李的新网名");
    assert_eq!(contact.name, "小李备注");
    receive_control(
        &eng.storage,
        &eng.events,
        &eng.keys.lock().unwrap().pubkey_hex(),
        &peer_kp.pubkey_hex(),
        SocialControl::FriendAccept {
            is_bot: false,
            display_name: "小李".to_string(),
            email_claim: None,
            avatar: AvatarMeta::default(),
            avatar_data_b64: None,
            ts: 1700000205,
        },
    );

    // 本端头像设置后固定到缓存，清空时取消固定；远端头像必须哈希、尺寸和签名匹配才落盘
    let own_png = test_avatar_png(64);
    let own_sha = sha256_hex(&own_png);
    let set_avatar = eng.handle_command(&format!(
        r#"{{"cmd":"set_avatar","data_b64":"{}"}}"#,
        B64.encode(&own_png)
    ));
    assert_eq!(set_avatar["ok"], true);
    let own_identity = eng.handle_command(r#"{"cmd":"get_identity"}"#);
    assert_eq!(
        own_identity["data"]["avatar_sha256"].as_str(),
        Some(own_sha.as_str())
    );
    assert!(Path::new(
        own_identity["data"]["avatar_path"]
            .as_str()
            .expect("avatar path")
    )
    .exists());
    let my_pk_hex = eng.keys.lock().unwrap().pubkey_hex();
    let avatar_response = {
        let st = eng.storage.lock().unwrap();
        EchoEngine::avatar_response_for_request(
            &st,
            &my_pk_hex,
            &peer_kp.pubkey_hex(),
            &own_sha,
            None,
        )
    };
    assert!(matches!(
        avatar_response,
        Some(SocialControl::AvatarResponse { .. })
    ));
    assert!(EchoEngine::avatar_response_for_request(
        &eng.storage.lock().unwrap(),
        &my_pk_hex,
        &peer_kp.pubkey_hex(),
        &"0".repeat(64),
        None,
    )
    .is_none());
    let check_stale_request = |hash: &str| {
        let version = || {
            eng.storage
                .lock()
                .unwrap()
                .get_meta("profile_version")
                .unwrap()
                .unwrap()
                .parse::<i64>()
                .unwrap()
        };
        let before = version();
        let keys = eng.keys.lock().unwrap().clone();
        avatar::Inbox::default().receive(
            &eng.storage,
            &eng.events,
            &keys,
            &peer_kp.pubkey_hex(),
            SocialControl::AvatarRequest {
                sha256: hash.to_owned(),
                group_id: None,
                ts: crate::nostr::now_unix_secs() - 3600,
            },
            avatar::Channel::Relay(Arc::new(Mutex::new(None))),
        );
        assert!(version() > before);
        assert!(eng
            .storage
            .lock()
            .unwrap()
            .get_meta(&format!("profile_answered:{}", peer_kp.pubkey_hex()))
            .unwrap()
            .is_none());
    };
    check_stale_request(&"0".repeat(64));
    let cleared = eng.handle_command(r#"{"cmd":"clear_avatar"}"#);
    assert_eq!(cleared["ok"], true);
    assert!(cleared["data"]["avatar_sha256"].is_null());
    check_stale_request(&own_sha);

    let remote_png = test_avatar_png(65);
    let remote_sha = sha256_hex(&remote_png);
    let avatar_upd = sign_profile_update_with_avatar(
        &peer_kp,
        2,
        "小李的新网名".to_string(),
        Some(remote_sha.clone()),
        Some(AVATAR_MIME_PNG.to_string()),
        Some(remote_png.len() as u64),
        Some(B64.encode(&remote_png)),
        1700000210,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &eng.keys.lock().unwrap().pubkey_hex(),
        &peer_kp.pubkey_hex(),
        avatar_upd,
    );
    let peer_pk_hex = peer_kp.pubkey_hex();
    let avatar_contact = eng
        .storage
        .lock()
        .unwrap()
        .list_contacts()
        .unwrap()
        .into_iter()
        .find(|c| c.pubkey_hex.as_deref() == Some(peer_pk_hex.as_str()))
        .unwrap();
    assert_eq!(
        avatar_contact.avatar_sha256.as_deref(),
        Some(remote_sha.as_str())
    );
    assert!(avatar_contact.avatar_path.is_some());
    assert_eq!(avatar_contact.name, "小李备注");

    let invalid_png = b"not-a-png";
    let invalid_sha = sha256_hex(invalid_png);
    let invalid_avatar_upd = sign_profile_update_with_avatar(
        &peer_kp,
        3,
        "昵称仍应更新".to_string(),
        Some(invalid_sha),
        Some(AVATAR_MIME_PNG.to_string()),
        Some(invalid_png.len() as u64),
        Some(B64.encode(invalid_png)),
        1700000220,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &eng.keys.lock().unwrap().pubkey_hex(),
        &peer_kp.pubkey_hex(),
        invalid_avatar_upd,
    );
    let after_invalid = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert_eq!(
        after_invalid.avatar_sha256.as_deref(),
        Some(remote_sha.as_str())
    );
    assert_eq!(after_invalid.public_name, "昵称仍应更新");

    eng.storage.lock().unwrap().clear_media_cache().unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk_hex,
        &peer_kp.pubkey_hex(),
        SocialControl::AvatarResponse {
            sha256: remote_sha.clone(),
            avatar_mime: AVATAR_MIME_PNG.to_string(),
            avatar_size: remote_png.len() as u64,
            avatar_data_b64: B64.encode(&remote_png),
            group_id: None,
            ts: 1700000225,
        },
    );
    let after_fetch = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert!(after_fetch.avatar_path.is_some());

    let metadata_only_png = test_avatar_png(66);
    let metadata_only_sha = sha256_hex(&metadata_only_png);
    let metadata_only_upd = sign_profile_update_with_avatar(
        &peer_kp,
        4,
        "仅同步头像哈希".to_string(),
        Some(metadata_only_sha.clone()),
        Some(AVATAR_MIME_PNG.to_string()),
        Some(metadata_only_png.len() as u64),
        None,
        1700000228,
    )
    .unwrap();
    let receiver = eng.keys.lock().unwrap().clone();
    let mut inbox = avatar::Inbox::default();
    let mut deliver = |control: SocialControl| {
        let json = serde_json::to_string(&control).unwrap();
        assert!(json.len() < 2048);
        assert!(!json.contains("avatar_data_b64"));
        let (_, wraps) = build_nip17_gift_wraps_ext(
            &peer_kp,
            std::slice::from_ref(&my_pk_hex),
            &format!("{SOCIAL_CTRL_PREFIX}{json}"),
            None,
            None,
            None,
            false,
        )
        .unwrap();
        let envelope = serde_json::to_vec(&wraps[0]).unwrap();
        let decoded =
            unwrap_nip17_gift_wrap(&receiver, &serde_json::from_slice(&envelope).unwrap()).unwrap();
        inbox.receive(
            &eng.storage,
            &eng.events,
            &receiver,
            &decoded.sender_pubkey,
            serde_json::from_str(decoded.content.strip_prefix(SOCIAL_CTRL_PREFIX).unwrap())
                .unwrap(),
            avatar::Channel::Relay(eng.nostr_pool.clone()),
        );
    };
    let delivery_id = format!("msg:{}", "ab".repeat(12));
    let outgoing = Message {
        id: delivery_id.clone(),
        conversation_id: dm_cid.clone(),
        sender_id: my_pk_hex.clone(),
        sender_name: "Self".into(),
        body: "delivery test".into(),
        transport: TransportKind::Nostr,
        encrypted: true,
        outgoing: true,
        status: MessageStatus::Sending,
        created_at: 1700000300,
        attachment_name: None,
        attachment_path: None,
        attachment_size: 0,
        error: None,
        fallback_reason: None,
        ..Message::default()
    };
    let receipt = || SocialControl::DeliveryReceipt {
        message_id: delivery_id.clone(),
    };
    {
        let storage = eng.storage.lock().unwrap();
        assert!(storage.insert_message(&outgoing).unwrap());
        let direct_id = format!("msg:{}", "cd".repeat(12));
        let direct = Message {
            id: direct_id.clone(),
            transport: TransportKind::P2p,
            ..outgoing.clone()
        };
        assert!(storage.insert_message(&direct).unwrap());
        assert!(storage.awaiting_fallback(&direct_id, TransportKind::P2p).unwrap());
        assert!(!storage.awaiting_fallback(&delivery_id, TransportKind::P2p).unwrap());
        assert!(!storage.awaiting_fallback(&direct_id, TransportKind::Email).unwrap());
        storage
            .confirm_direct_delivery(&direct_id, &my_pk_hex, &peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert!(!storage.awaiting_fallback(&direct_id, TransportKind::P2p).unwrap());
        storage.recover_interrupted_messages().unwrap();
        assert!(storage
            .confirm_direct_delivery(
                &delivery_id,
                &my_pk_hex,
                &EchoKeyPair::generate().pubkey_hex()
            )
            .unwrap()
            .is_none());
        assert!(storage
            .confirm_direct_delivery(&delivery_id, "other-account", &peer_kp.pubkey_hex())
            .unwrap()
            .is_none());
    }
    let status = || {
        eng.storage
            .lock()
            .unwrap()
            .list_messages(&dm_cid, None, 50)
            .unwrap()
            .into_iter()
            .find(|msg| msg.id == delivery_id)
            .unwrap()
            .status
    };
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk_hex,
        &EchoKeyPair::generate().pubkey_hex(),
        receipt(),
    );
    assert_eq!(status(), MessageStatus::Unconfirmed);
    deliver(receipt());
    deliver(receipt());
    assert_eq!(status(), MessageStatus::Delivered);
    assert!(eng
        .storage
        .lock()
        .unwrap()
        .update_message_status(
            &delivery_id,
            MessageStatus::Failed,
            TransportKind::Nostr,
            Some("late timeout"),
            None,
        )
        .unwrap()
        .is_none());
    assert_eq!(status(), MessageStatus::Delivered);
    let updates = eng.events.lock().unwrap().iter().filter(|event| {
        matches!(event, CoreEvent::MessageUpdated { message } if message.id == delivery_id)
    }).count();
    assert_eq!(updates, 1);
    deliver(metadata_only_upd);
    let after_metadata_only = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert_eq!(
        after_metadata_only.avatar_sha256.as_deref(),
        Some(metadata_only_sha.as_str())
    );
    assert!(after_metadata_only.avatar_path.is_none());
    {
        let st = eng.storage.lock().unwrap();
        st.clear_media_cache().unwrap();
        let visible = st
            .list_display_contacts()
            .unwrap()
            .into_iter()
            .find(|c| c.id == after_metadata_only.id)
            .unwrap();
        assert_eq!(fs::read(visible.avatar_path.unwrap()).unwrap(), remote_png);
        assert!(st
            .profile_targets()
            .unwrap()
            .iter()
            .any(|t| t.peer == peer_kp.pubkey_hex()
                && t.missing.as_ref() == Some(&metadata_only_sha)));
    }
    deliver(SocialControl::AvatarChunk {
        sha256: metadata_only_sha.clone(),
        group_id: None,
        size: metadata_only_png.len(),
        index: 0,
        data: B64.encode(&metadata_only_png),
    });
    {
        let storage = eng.storage.lock().unwrap();
        storage.clear_media_cache().unwrap();
        let contact = storage
            .find_contact_by_pubkey(&peer_kp.pubkey_hex())
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(contact.avatar_path.unwrap()).unwrap(),
            metadata_only_png
        );
    }

    let cleared_remote = sign_profile_update(
        &peer_kp,
        5,
        "清除头像".to_string(),
        Some(String::new()),
        1700000230,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &eng.keys.lock().unwrap().pubkey_hex(),
        &peer_kp.pubkey_hex(),
        cleared_remote,
    );
    let after_clear = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert!(after_clear.avatar_sha256.is_none());
    assert!(eng
        .storage
        .lock()
        .unwrap()
        .list_display_contacts()
        .unwrap()
        .iter()
        .any(|c| c.id == after_clear.id && c.avatar_path.is_none()));
    assert_eq!(after_clear.name, "小李备注");

    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk_hex,
        &peer_kp.pubkey_hex(),
        SocialControl::FriendInvite {
            display_name: "旧资料".to_owned(),
            email_claim: None,
            avatar: AvatarMeta {
                sha256: Some(metadata_only_sha.clone()),
                ..AvatarMeta::default()
            },
            avatar_data_b64: None,
            ts: 1700000200,
        },
    );
    let saved = eng.handle_command(r#"{"cmd":"list_contacts"}"#);
    let contact = saved["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|contact| contact["id"] == dm_cid.as_str())
        .unwrap();
    assert!(contact["avatar_sha256"].is_null());
    assert!(contact["avatar_path"].is_null());

    // 重复添加已有联系人只补缺失字段，不覆盖本地备注
    let repeated = eng.handle_command(&format!(
        r#"{{"cmd":"upsert_direct_chat","name":"试图覆盖备注","npub_or_hex":"{}","email":"li@qq.com"}}"#,
        peer_kp.npub()
    ));
    assert_eq!(repeated["ok"], true);
    assert_eq!(repeated["data"]["title"], "小李备注");
    let contact_again = eng
        .storage
        .lock()
        .unwrap()
        .find_contact_by_pubkey(&peer_kp.pubkey_hex())
        .unwrap()
        .unwrap();
    assert_eq!(contact_again.local_alias, "小李备注");

    // 4. 建群：随机群 ID + 包含自己在内统一计数 + 群主移除成员后目标端锁定
    let grp = eng.handle_command(&format!(
        r#"{{"cmd":"create_group_chat","title":"核心群","members":["{}","friend@qq.com"]}}"#,
        peer_kp.npub()
    ));
    assert_eq!(grp["ok"], true);
    let grp_id = grp["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(grp["data"]["members"].as_array().unwrap().len(), 3); // 自己 + peer + email
    let group_avatar_png = test_avatar_png(67);
    let group_avatar_sha = sha256_hex(&group_avatar_png);
    let set_group_avatar = eng.handle_command(&format!(
        r#"{{"cmd":"set_group_avatar","conversation_id":"{grp_id}","data_b64":"{}"}}"#,
        B64.encode(&group_avatar_png)
    ));
    assert_eq!(set_group_avatar["ok"], true);
    assert_eq!(
        set_group_avatar["data"]["avatar_sha256"].as_str(),
        Some(group_avatar_sha.as_str())
    );
    assert!(Path::new(
        set_group_avatar["data"]["avatar_path"]
            .as_str()
            .expect("group avatar path")
    )
    .exists());
    let raw_group_id = grp_id.strip_prefix("grp:").unwrap();
    let group_owner_pk = eng.keys.lock().unwrap().pubkey_hex();
    let group_avatar_response = {
        let st = eng.storage.lock().unwrap();
        EchoEngine::avatar_response_for_request(
            &st,
            &group_owner_pk,
            &peer_kp.pubkey_hex(),
            &group_avatar_sha,
            Some(raw_group_id),
        )
    };
    assert!(matches!(
        group_avatar_response,
        Some(SocialControl::AvatarResponse {
            group_id: Some(_),
            ..
        })
    ));
    let cleared_group_avatar = eng.handle_command(&format!(
        r#"{{"cmd":"clear_group_avatar","conversation_id":"{grp_id}"}}"#
    ));
    assert_eq!(cleared_group_avatar["ok"], true);
    assert!(cleared_group_avatar["data"]["avatar_sha256"].is_null());

    // 群主不能直接退群，解散后成员会话锁定且禁止继续发送
    let owner_leave = eng.handle_command(&format!(
        r#"{{"cmd":"leave_group","conversation_id":"{grp_id}"}}"#
    ));
    assert_eq!(owner_leave["ok"], false);
    let disbanded = eng.handle_command(&format!(
        r#"{{"cmd":"disband_group","conversation_id":"{grp_id}"}}"#
    ));
    assert_eq!(disbanded["ok"], true);
    let send_after_leave = eng.handle_command(&format!(
        r#"{{"cmd":"send_message","conversation_id":"{grp_id}","body":"退群后再发"}}"#
    ));
    assert_eq!(send_after_leave["ok"], false);

    // 5. 收到新成员 GroupUpdate 时创建待接受邀请，拒绝旧版本 GroupInvite 回滚和冒充群主更新
    let owner2 = EchoKeyPair::generate();
    let my_pk = eng.keys.lock().unwrap().pubkey_hex();
    let remote_gid = random_group_id();
    let invite_v1 = sign_group_invite(
        &owner2,
        remote_gid.clone(),
        "远端群".to_string(),
        vec![owner2.pubkey_hex(), my_pk.clone()],
        1,
        1700000300,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk,
        &owner2.pubkey_hex(),
        invite_v1.clone(),
    );
    let update_v2 = sign_group_update(
        &owner2,
        remote_gid.clone(),
        "远端群 v2".to_string(),
        vec![owner2.pubkey_hex(), my_pk.clone(), peer_kp.pubkey_hex()],
        2,
        false,
        1700000310,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk,
        &owner2.pubkey_hex(),
        update_v2,
    );
    // 重放旧邀请不得把 v2 状态回滚到 v1
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk,
        &owner2.pubkey_hex(),
        invite_v1,
    );
    let remote_conv = eng
        .storage
        .lock()
        .unwrap()
        .get_conversation(&format!("grp:{remote_gid}"))
        .unwrap()
        .unwrap();
    assert_eq!(remote_conv.group_version, 2);
    assert_eq!(remote_conv.title, "远端群 v2");
    assert_eq!(remote_conv.members.len(), 3);
    assert_eq!(remote_conv.request_state, "pending_in");
    let remote_group_png = test_avatar_png(68);
    let remote_group_sha = sha256_hex(&remote_group_png);
    let update_v3 = sign_group_update_with_avatar(
        &owner2,
        remote_gid.clone(),
        "远端群 v3".to_string(),
        vec![owner2.pubkey_hex(), my_pk.clone(), peer_kp.pubkey_hex()],
        3,
        false,
        Some(remote_group_sha.clone()),
        Some(AVATAR_MIME_PNG.to_string()),
        Some(remote_group_png.len() as u64),
        Some(B64.encode(&remote_group_png)),
        1700000310,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk,
        &owner2.pubkey_hex(),
        update_v3,
    );
    let remote_conv_with_avatar = eng
        .storage
        .lock()
        .unwrap()
        .get_conversation(&format!("grp:{remote_gid}"))
        .unwrap()
        .unwrap();
    assert_eq!(remote_conv_with_avatar.group_version, 3);
    assert_eq!(
        remote_conv_with_avatar.avatar_sha256.as_deref(),
        Some(remote_group_sha.as_str())
    );
    assert!(remote_conv_with_avatar.avatar_path.is_some());
    // 待接受的群邀请头像不固定；接受后才固定，清理普通媒体缓存不会删除当前群头像
    let accepted_remote = eng.handle_command(&format!(
        r#"{{"cmd":"respond_message_request","conversation_id":"grp:{remote_gid}","action":"accept"}}"#
    ));
    assert_eq!(accepted_remote["ok"], true);
    eng.storage.lock().unwrap().clear_media_cache().unwrap();
    let after_accept = eng
        .storage
        .lock()
        .unwrap()
        .get_conversation(&format!("grp:{remote_gid}"))
        .unwrap()
        .unwrap();
    assert_eq!(after_accept.request_state, "accepted");
    assert!(after_accept.avatar_path.is_some());
    // 非群主签名更新被拒绝
    let forged = sign_group_update(
        &peer_kp,
        remote_gid.clone(),
        "被篡改".to_string(),
        vec![owner2.pubkey_hex(), my_pk.clone()],
        3,
        false,
        1700000320,
    )
    .unwrap();
    receive_control(
        &eng.storage,
        &eng.events,
        &my_pk,
        &peer_kp.pubkey_hex(),
        forged,
    );
    let after_forged = eng
        .storage
        .lock()
        .unwrap()
        .get_conversation(&format!("grp:{remote_gid}"))
        .unwrap()
        .unwrap();
    assert_eq!(after_forged.group_version, 3);
    assert_eq!(after_forged.title, "远端群 v3");

    eng.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stale_p2p_text_event_from_previous_account_is_dropped_after_switch() {
    use crate::p2p::{P2pChatText, P2pIncomingEvent};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("qqectomy_p2p_acct_iso_{nanos}"));
    let eng = EchoEngine::open(&root).unwrap();
    let pk_a = eng.handle_command(r#"{"cmd":"get_identity"}"#)["data"]["pubkey_hex"]
        .as_str()
        .unwrap()
        .to_string();

    // 创建并切换到账号 B
    let created = eng.handle_command(r#"{"cmd":"create_account","display_name":"账号B"}"#);
    assert_eq!(created["ok"], true);
    let pk_b = created["data"]["pubkey_hex"].as_str().unwrap().to_string();
    assert_ne!(pk_a, pk_b);

    let peer_pk = EchoKeyPair::generate().pubkey_hex();
    // 1. 注入一条归属旧账号 A 的排队 P2P 文本事件 → 必须被账号 B 丢弃，不得串库
    let _ = eng.incoming_p2p_tx.send(P2pIncomingEvent::TextMessage {
        account_pubkey: pk_a.clone(),
        peer_pubkey: peer_pk.clone(),
        msg: P2pChatText {
            message_id: "msg:stale-from-a".to_string(),
            conversation_id: format!("dm:{pk_a}"),
            group_id: None,
            group_title: None,
            body: "不应落入账号B".to_string(),
            created_at: 1_700_000_500,
            reply_to_id: None,
            reply_to_sender: None,
            reply_to_snippet: None,
        },
    });
    std::thread::sleep(std::time::Duration::from_millis(120));
    let convs_after_stale = eng.handle_command(r#"{"cmd":"list_conversations"}"#);
    assert_eq!(convs_after_stale["data"].as_array().unwrap().len(), 0);

    // 2. 注入一条归属当前账号 B 的合法 P2P 文本事件 → 正常入库
    let _ = eng.incoming_p2p_tx.send(P2pIncomingEvent::TextMessage {
        account_pubkey: pk_b.clone(),
        peer_pubkey: peer_pk.clone(),
        msg: P2pChatText {
            message_id: "msg:valid-for-b".to_string(),
            conversation_id: format!("dm:{pk_b}"),
            group_id: None,
            group_title: None,
            body: "属于账号B".to_string(),
            created_at: 1_700_000_501,
            reply_to_id: None,
            reply_to_sender: None,
            reply_to_snippet: None,
        },
    });
    std::thread::sleep(std::time::Duration::from_millis(120));
    let convs_after_valid = eng.handle_command(r#"{"cmd":"list_conversations"}"#);
    assert_eq!(convs_after_valid["data"].as_array().unwrap().len(), 1);
    let msgs = eng.handle_command(&format!(
        r#"{{"cmd":"list_messages","conversation_id":"dm:{peer_pk}","limit":10}}"#
    ));
    let arr = msgs["data"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["body"], "属于账号B");

    eng.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn group_permissions_sign_enforce_and_transfer_owner() {
    use crate::models::GroupPermissions;
    use crate::social::{sign_group_update_full, verify_group_state_sig_full};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("qqectomy_grp_perms_{nanos}"));
    let eng = EchoEngine::open(&root).unwrap();
    let owner_pk = eng.keys.lock().unwrap().pubkey_hex();
    let member_kp = EchoKeyPair::generate();
    let member_pk = member_kp.pubkey_hex();
    let admin_kp = EchoKeyPair::generate();
    let admin_pk = admin_kp.pubkey_hex();

    let created = eng
        .cmd_create_group_chat("测试权限群".into(), vec![member_pk.clone(), admin_pk.clone()])
        .unwrap();
    let cid = created["id"].as_str().unwrap().to_string();
    let gid = cid.strip_prefix("grp:").unwrap().to_string();

    let mut perms = GroupPermissions {
        send_messages: false,
        send_media: false,
        mention_all: false,
        start_voice: false,
        slow_mode_secs: 30,
        admins: vec![admin_pk.clone()],
        muted_members: std::collections::BTreeMap::from([(member_pk.clone(), 0)]),
    };
    let updated = eng
        .cmd_update_group_permissions(cid.clone(), perms.clone())
        .unwrap();
    assert_eq!(updated["group_version"], 2);
    assert_eq!(updated["group_permissions"]["send_messages"], false);
    assert_eq!(updated["group_permissions"]["slow_mode_secs"], 30);

    let stored = eng
        .storage
        .lock()
        .unwrap()
        .get_conversation(&cid)
        .unwrap()
        .unwrap();
    assert!(stored.is_group_privileged(&owner_pk));
    assert!(stored.is_group_privileged(&admin_pk));
    assert!(!stored.is_group_privileged(&member_pk));
    assert!(stored.can_send_group_message(&admin_pk, true, 1_700_000_000).is_ok());
    assert!(stored.can_send_group_message(&member_pk, false, 1_700_000_000).is_err());
    assert!(stored.can_start_group_voice(&member_pk, 1_700_000_000).is_err());
    assert!(stored.can_mention_all(&admin_pk));
    assert!(!stored.can_mention_all(&member_pk));

    // 签名完整性校验：篡改 permissions 必须验签失败
    perms.sanitize(&owner_pk, &stored.members, 1_700_000_000);
    let owner_kp = eng.keys.lock().unwrap().clone();
    let ctrl = sign_group_update_full(
        &owner_kp,
        owner_pk.clone(),
        gid.clone(),
        "测试权限群".into(),
        stored.members.clone(),
        3,
        false,
        None,
        Some(perms.clone()),
        1_700_000_010,
    )
    .unwrap();
    if let SocialControl::GroupUpdate {
        sig_hex,
        permissions,
        ts,
        ..
    } = ctrl
    {
        assert!(verify_group_state_sig_full(
            &owner_pk,
            &gid,
            "测试权限群",
            &owner_pk,
            &stored.members,
            3,
            false,
            None,
            permissions.as_ref(),
            false,
            ts,
            &sig_hex,
        ));
        let mut tampered = permissions.unwrap();
        tampered.send_messages = true;
        assert!(!verify_group_state_sig_full(
            &owner_pk,
            &gid,
            "测试权限群",
            &owner_pk,
            &stored.members,
            3,
            false,
            None,
            Some(&tampered),
            false,
            ts,
            &sig_hex,
        ));
    } else {
        panic!("expected GroupUpdate");
    }

    // 转让群主给 admin_pk：成功后原群主失去群主权限，新群主从 admins 中移除
    let transferred = eng
        .cmd_transfer_group_owner(cid.clone(), admin_pk.clone())
        .unwrap();
    assert_eq!(transferred["group_owner"], admin_pk);
    assert_eq!(transferred["group_version"], 3);
    assert!(eng
        .cmd_update_group_permissions(cid, GroupPermissions::default())
        .is_err());

    eng.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_turn_config_uses_encrypted_vault_and_validates_url() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("qqectomy_voice_turn_{nanos}"));
    let eng = EchoEngine::open(&root).unwrap();

    // 拒绝非法协议前缀
    let invalid = eng.handle_command(
        r#"{"cmd":"set_voice_turn_config","url":"http://bad.example.com","username":"u","credential":"s"}"#,
    );
    assert_eq!(invalid["ok"], false);

    // 合法 TURN 地址：URL/用户名存 SQLite，凭据写入加密保险箱（绝不明文入库）
    let saved = eng.handle_command(
        r#"{"cmd":"set_voice_turn_config","url":"turn:relay.example.com:3478","username":"alice","credential":"top-secret-pass"}"#,
    );
    assert_eq!(saved["ok"], true);
    assert_eq!(saved["data"]["url"], "turn:relay.example.com:3478");
    assert_eq!(saved["data"]["username"], "alice");
    assert_eq!(saved["data"]["credential"], "top-secret-pass");

    {
        let st = eng.storage.lock().unwrap();
        assert_eq!(
            st.get_meta("voice_turn_url").unwrap().as_deref(),
            Some("turn:relay.example.com:3478")
        );
        assert!(st.get_meta("voice_turn_credential").unwrap().is_none());
    }
    assert_eq!(
        eng.secrets.lock().unwrap().turn_credential,
        "top-secret-pass"
    );

    let loaded = eng.handle_command(r#"{"cmd":"get_voice_turn_config"}"#);
    assert_eq!(loaded["ok"], true);
    assert_eq!(loaded["data"]["credential"], "top-secret-pass");
    assert_eq!(
        eng.load_voice_turn_config_for_ice()["url"],
        "turn:relay.example.com:3478"
    );

    // 清空 URL 同时清空加密保险箱中的 TURN 凭据
    let cleared = eng.handle_command(
        r#"{"cmd":"set_voice_turn_config","url":"","username":"leftover","credential":"leftover"}"#,
    );
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared["data"]["url"], "");
    assert_eq!(cleared["data"]["username"], "");
    assert_eq!(cleared["data"]["credential"], "");
    assert!(eng.load_voice_turn_config_for_ice().is_null());
    assert!(eng.secrets.lock().unwrap().turn_credential.is_empty());

    eng.shutdown();
    let _ = fs::remove_dir_all(&root);
}
