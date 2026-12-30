use super::{avatar, connections, delivery, social_inbox, EchoEngine, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    ContentDescriptor, Conversation, ConversationKind, CoreEvent, Message, MessageStatus,
    RoutePreference, TransportKind,
};
use crate::nostr::{now_unix_secs, unwrap_nip17_gift_wrap, NostrEvent, NostrPool};
use crate::p2p::{
    NostrFileManifest, NostrInlineMedia, NostrInlineMediaChunk, OutboundSignal, P2pIncomingEvent,
    P2pNode, P2pSignalEnvelope, NOSTR_FILE_MANIFEST_PREFIX, NOSTR_SMALL_MEDIA_CHUNK_PREFIX,
    NOSTR_SMALL_MEDIA_PREFIX, P2P_SIGNAL_PREFIX,
};
use crate::social::{SocialControl, SOCIAL_CTRL_PREFIX};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const CHUNK_WRAP_DEDUP_TTL: Duration = Duration::from_secs(60);
const CHUNK_WRAP_DEDUP_CAP: usize = 512;

pub(super) fn acknowledge_received(
    storage: &Mutex<Storage>,
    keys: &EchoKeyPair,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    node: Option<Arc<P2pNode>>,
    message: &Message,
) {
    let peer = &message.sender_id;
    if message.outgoing
        || message.conversation_id != format!("dm:{peer}")
        || (message.attachment_name.is_some() && message.attachment_path.is_none())
        || !social_inbox::allows_receipt(&storage.guard(), &keys.pubkey_hex(), peer, &message.id)
    {
        return;
    }
    let receipt = SocialControl::DeliveryReceipt {
        message_id: message.id.clone(),
    };
    let Ok(json) = serde_json::to_string(&receipt) else {
        return;
    };
    let content = format!("{SOCIAL_CTRL_PREFIX}{json}");
    tokio::spawn(delivery::send_control_to_peer(
        node,
        pool.clone(),
        keys.clone(),
        peer.clone(),
        content,
    ));
}

impl EchoEngine {
    pub(super) fn spawn_nostr_consumer(&self, mut rx: mpsc::UnboundedReceiver<NostrEvent>) {
        let storage = self.storage.clone();
        let keys = self.keys.clone();
        let events = self.events.clone();
        let p2p_node = self.p2p_node.clone();
        let pool = self.nostr_pool.clone();
        let root_dir = self.root_dir.clone();
        let rt_handle = self.rt.handle().clone();
        let prewarm_cooldown = self.p2p_prewarm_cooldown.clone();
        self.rt.spawn(async move {
            let mut avatars = avatar::Inbox::default();
            // 多中继解包前按 (当前账号公钥, wrap.id) 去重：
            // 普通事件走长窗口 LRU；小内容分片仅走短窗口（60s）去重，配合 SQLite 24h 分片持久化，
            // 既能过滤 5 个中继并发重复推送，又不会在分片过期或重连补拉时永久丢弃重发分片。
            const SEEN_WRAPS_CAP: usize = 4096;
            let mut seen_wraps: HashSet<(String, String)> = HashSet::with_capacity(512);
            let mut seen_order: VecDeque<(String, String)> = VecDeque::with_capacity(512);
            let mut seen_chunk_wraps: HashMap<(String, String), Instant> =
                HashMap::with_capacity(128);
            while let Some(wrap) = rx.recv().await {
                let kp = keys.guard().clone();
                let my_pk = kp.pubkey_hex();
                let wrap_key = (my_pk.clone(), wrap.id.clone());
                let now_inst = Instant::now();
                if seen_wraps.contains(&wrap_key)
                    || seen_chunk_wraps
                        .get(&wrap_key)
                        .is_some_and(|seen_at| now_inst.duration_since(*seen_at) < CHUNK_WRAP_DEDUP_TTL)
                {
                    continue;
                }
                let Ok(dec) = unwrap_nip17_gift_wrap(&kp, &wrap) else {
                    continue;
                };
                if dec.content.starts_with(NOSTR_SMALL_MEDIA_CHUNK_PREFIX) {
                    if seen_chunk_wraps.len() >= CHUNK_WRAP_DEDUP_CAP {
                        seen_chunk_wraps
                            .retain(|_, t| now_inst.duration_since(*t) < CHUNK_WRAP_DEDUP_TTL);
                    }
                    seen_chunk_wraps.insert(wrap_key, now_inst);
                } else if seen_wraps.insert(wrap_key.clone()) {
                    seen_order.push_back(wrap_key);
                    if seen_order.len() > SEEN_WRAPS_CAP {
                        if let Some(evicted) = seen_order.pop_front() {
                            seen_wraps.remove(&evicted);
                        }
                    }
                }
                let expected_media = crate::accounts::account_dir(&root_dir, &my_pk).join("media");
                let outgoing = dec.sender_pubkey == my_pk;

                // 1. P2P 加密信令控制包（仅放行未拉黑的联系人或同群成员，防陌生人/黑名单探测 IP）
                if let Some(raw_sig) = dec.content.strip_prefix(P2P_SIGNAL_PREFIX) {
                    if !outgoing {
                        if let Ok(env) = serde_json::from_str::<P2pSignalEnvelope>(raw_sig) {
                            let allowed = {
                                let st = storage.guard();
                                if st.media_dir() != expected_media.as_path() {
                                    false
                                } else if st
                                    .is_blocked_sender(Some(&dec.sender_pubkey), None)
                                    .unwrap_or(false)
                                {
                                    false
                                } else {
                                    let is_contact = st
                                        .find_contact_by_pubkey(&dec.sender_pubkey)
                                        .ok()
                                        .flatten()
                                        .is_some();
                                    let in_shared_group = is_contact
                                        || st
                                            .list_conversations()
                                            .unwrap_or_default()
                                            .iter()
                                            .any(|g| {
                                                g.kind == ConversationKind::Group
                                                    && g.request_state == "accepted"
                                                    && !g.left_or_removed
                                                    && g.members
                                                        .iter()
                                                        .any(|m| m == &dec.sender_pubkey)
                                            });
                                    is_contact || in_shared_group
                                }
                            };
                            if allowed {
                                let node_opt = p2p_node.guard().clone();
                                if let Some(node) = node_opt {
                                    node.handle_signal(dec.sender_pubkey, env);
                                }
                            }
                        }
                    }
                    continue;
                }

                // 1.5 无服务器社交控制协议（好友邀请/资料更新/签名群控）
                if let Some(raw_ctrl) = dec.content.strip_prefix(SOCIAL_CTRL_PREFIX) {
                    if !outgoing {
                        if storage.guard().media_dir() != expected_media.as_path() {
                            continue;
                        }
                        if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                            avatars.receive(
                                &storage,
                                &events,
                                &kp,
                                &dec.sender_pubkey,
                                ctrl,
                                avatar::Channel::Relay(pool.clone()),
                            );
                        }
                    }
                    continue;
                }

                // 2. 解包小内容加密内嵌（<= 28KB）或大文件加密 manifest（畸形前缀直接丢弃，不把原始协议 JSON 落库）
                let mut parsed_body = dec.content.clone();
                let mut inline_media: Option<(ContentDescriptor, Vec<u8>)> = None;
                let mut manifest_only: Option<NostrFileManifest> = None;
                let mut unified_mid = dec
                    .message_id
                    .clone()
                    .unwrap_or_else(|| dec.rumor_id.clone());

                if let Some(raw_media) = dec.content.strip_prefix(NOSTR_SMALL_MEDIA_PREFIX) {
                    let Ok(im) = serde_json::from_str::<NostrInlineMedia>(raw_media) else {
                        continue;
                    };
                    let Ok(bytes) = B64.decode(&im.data_b64) else {
                        continue;
                    };
                    if !crate::social::valid_avatar_sha256(&im.descriptor.sha256)
                        || sha256_hex(&bytes) != im.descriptor.sha256
                        || bytes.len() as u64 != im.descriptor.size
                    {
                        continue;
                    }
                    unified_mid = im.message_id;
                    parsed_body = im.body;
                    inline_media = Some((im.descriptor, bytes));
                } else if let Some(raw_chunk) =
                    dec.content.strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                {
                    let Ok(chunk) = serde_json::from_str::<NostrInlineMediaChunk>(raw_chunk) else {
                        continue;
                    };
                    let Ok(raw_bytes) = B64.decode(&chunk.data_b64) else {
                        continue;
                    };
                    let assembled = {
                        let st = storage.guard();
                        if st.media_dir() != expected_media.as_path() {
                            continue;
                        }
                        if !outgoing
                            && st
                                .is_blocked_sender(Some(&dec.sender_pubkey), None)
                                .unwrap_or(false)
                        {
                            continue;
                        }
                        st.store_nostr_media_chunk(
                            &dec.sender_pubkey,
                            &chunk,
                            &raw_bytes,
                            now_unix_secs(),
                        )
                        .ok()
                        .flatten()
                    };
                    let Some((mid, body, desc, bytes)) = assembled else {
                        continue;
                    };
                    unified_mid = mid;
                    parsed_body = body;
                    inline_media = Some((desc, bytes));
                } else if let Some(raw_mf) = dec.content.strip_prefix(NOSTR_FILE_MANIFEST_PREFIX) {
                    let Ok(mf) = serde_json::from_str::<NostrFileManifest>(raw_mf) else {
                        continue;
                    };
                    if !crate::social::valid_avatar_sha256(&mf.descriptor.sha256)
                        || mf.descriptor.size == 0
                        || mf.descriptor.size > 256 * 1024 * 1024
                    {
                        continue;
                    }
                    unified_mid = mf.message_id.clone();
                    parsed_body = if mf.body.is_empty() {
                        format!(
                            "[文件清单] {}（{}B，经 {} 投递）",
                            mf.descriptor.file_name, mf.descriptor.size, mf.delivered_via
                        )
                    } else {
                        mf.body.clone()
                    };
                    manifest_only = Some(mf);
                }

                let complete_payload = !dec.content.starts_with(NOSTR_FILE_MANIFEST_PREFIX)
                    && ((!dec.content.starts_with(NOSTR_SMALL_MEDIA_PREFIX)
                        && !dec.content.starts_with(NOSTR_SMALL_MEDIA_CHUNK_PREFIX))
                        || inline_media.is_some());
                let (conv_id, conv_kind, peer_pk, title) = if let Some(ref gid) = dec.group_id {
                    (
                        format!("grp:{gid}"),
                        ConversationKind::Group,
                        None,
                        dec.group_title
                            .clone()
                            .unwrap_or_else(|| "加密小群".to_string()),
                    )
                } else {
                    let other_pk = if outgoing {
                        dec.recipient_pubkeys
                            .iter()
                            .find(|p| *p != &my_pk)
                            .cloned()
                            .unwrap_or_else(|| my_pk.clone())
                    } else {
                        dec.sender_pubkey.clone()
                    };
                    let short = format!("{}…", &other_pk[..8.min(other_pk.len())]);
                    (
                        format!("dm:{other_pk}"),
                        ConversationKind::Direct,
                        Some(other_pk),
                        short,
                    )
                };

                let mut members = dec.recipient_pubkeys.clone();
                if !members.contains(&dec.sender_pubkey) {
                    members.push(dec.sender_pubkey.clone());
                }

                let inserted = {
                    let st = storage.guard();
                    if st.media_dir() != expected_media.as_path() {
                        continue;
                    }
                    if !outgoing
                        && st
                            .is_blocked_sender(Some(&dec.sender_pubkey), None)
                            .unwrap_or(false)
                    {
                        continue;
                    }

                    // 群消息严格成员鉴权：不得凭任意 echo-group 标签自动加入未知群，非有效成员消息直接丢弃
                    if conv_kind == ConversationKind::Group && !outgoing {
                        match st.get_conversation(&conv_id).ok().flatten() {
                            Some(ref g)
                                if g.request_state == "accepted"
                                    && !g.left_or_removed
                                    && g.members.iter().any(|m| m == &dec.sender_pubkey) => {}
                            _ => continue,
                        }
                    }
                    if conv_kind == ConversationKind::Direct && !outgoing {
                        if let Some(ref ex) = st.get_conversation(&conv_id).ok().flatten() {
                            if ex.request_state == "rejected" {
                                continue;
                            }
                        }
                    }

                    let sender_name = if outgoing {
                        st.get_meta("display_name")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "我".to_string())
                    } else {
                        st.find_contact_by_pubkey(&dec.sender_pubkey)
                            .ok()
                            .flatten()
                            .map(|c| c.name)
                            .unwrap_or_else(|| {
                                format!("{}…", &dec.sender_pubkey[..8.min(dec.sender_pubkey.len())])
                            })
                    };

                    if st.get_conversation(&conv_id).ok().flatten().is_none() {
                        let known = peer_pk
                            .as_deref()
                            .and_then(|ppk| st.find_contact_by_pubkey(ppk).ok().flatten());
                        let resolved_title =
                            known.as_ref().map(|c| c.name.clone()).unwrap_or(title);
                        // 陌生人首次私聊进入「消息请求」，不直接混入主会话
                        let req_state = if outgoing || known.is_some() {
                            "accepted".to_string()
                        } else {
                            "pending_in".to_string()
                        };
                        let _ = st.upsert_conversation(&Conversation {
                            id: conv_id.clone(),
                            kind: conv_kind,
                            title: resolved_title,
                            peer_pubkey: peer_pk,
                            peer_email: None,
                            members,
                            last_message: String::new(),
                            last_time: 0,
                            unread_count: 0,
                            preferred_route: RoutePreference::Auto,
                            request_state: req_state,
                            group_owner: None,
                            group_version: 1,
                            left_or_removed: false,
                            muted: false,
                            avatar_sha256: None,
                            avatar_path: None,
                        });
                    }

                    let (att_name, att_path, att_size) = if let Some((desc, bytes)) = inline_media {
                        let saved = st
                            .store_media_blob(&desc.file_name, &bytes, dec.created_at)
                            .ok()
                            .map(|p| p.to_string_lossy().to_string());
                        (Some(desc.file_name), saved, desc.size as i64)
                    } else if let Some(ref mf) = manifest_only {
                        if mf.descriptor.sha256.len() == 64
                            && mf.descriptor.size > 0
                            && mf.descriptor.size <= 256 * 1024 * 1024
                        {
                            let accepted = st
                                .record_attachment_manifest(
                                    &mf.message_id,
                                    &conv_id,
                                    &dec.sender_pubkey,
                                    &mf.descriptor.sha256,
                                    mf.descriptor.size,
                                )
                                .unwrap_or(false);
                            if !accepted {
                                continue;
                            }
                        }
                        (
                            Some(mf.descriptor.file_name.clone()),
                            None,
                            mf.descriptor.size as i64,
                        )
                    } else {
                        (None, None, 0)
                    };

                    let msg = Message {
                        id: unified_mid,
                        conversation_id: conv_id.clone(),
                        sender_id: dec.sender_pubkey,
                        sender_name,
                        body: parsed_body,
                        transport: TransportKind::Nostr,
                        encrypted: true,
                        outgoing,
                        status: MessageStatus::Sent,
                        created_at: dec.created_at,
                        attachment_name: att_name,
                        attachment_path: att_path,
                        attachment_size: att_size,
                        error: None,
                        fallback_reason: manifest_only
                            .as_ref()
                            .map(|mf| format!("大文件清单（正文经 {} 投递）", mf.delivered_via)),
                    };
                    let inserted_id = msg.id.clone();
                    let is_manifest = manifest_only.is_some();
                    let had_missing_file = st
                        .message_by_id(&inserted_id)
                        .ok()
                        .flatten()
                        .is_some_and(|m| {
                            m.attachment_name.is_some() && m.attachment_path.is_none()
                        });
                    let newly_inserted = match st.insert_message(&msg) {
                        Ok(inserted) => inserted,
                        Err(_) => continue,
                    };
                    let completed_now = st.complete_from_manifest(&inserted_id).ok().flatten();
                    match (newly_inserted, completed_now) {
                        (true, Some(updated)) => {
                            super::stickers::auto_save_from_message(&st, &updated);
                            Some((false, updated, st.get_conversation(&conv_id).ok().flatten()))
                        }
                        (true, None) => {
                            super::stickers::auto_save_from_message(&st, &msg);
                            Some((false, msg, st.get_conversation(&conv_id).ok().flatten()))
                        }
                        (false, Some(updated)) if is_manifest || had_missing_file => {
                            super::stickers::auto_save_from_message(&st, &updated);
                            Some((true, updated, st.get_conversation(&conv_id).ok().flatten()))
                        }
                        (false, _) => continue,
                    }
                };

                if let Some((was_completed, msg, conv_opt)) = inserted {
                    if complete_payload {
                        acknowledge_received(&storage, &kp, &pool, None, &msg);
                    }
                    // 收到已接受私聊好友的新消息后，静默在后台预热 P2P 隧道，供后续图片/文字秒传
                    if !outgoing
                        && conv_kind == ConversationKind::Direct
                        && conv_opt
                            .as_ref()
                            .is_some_and(|c| c.request_state == "accepted")
                    {
                        connections::try_prewarm_p2p_with(
                            &rt_handle,
                            &p2p_node,
                            &prewarm_cooldown,
                            &msg.sender_id,
                        );
                    }
                    if was_completed {
                        Self::push_event(&events, CoreEvent::MessageUpdated { message: msg });
                    } else {
                        Self::push_event(&events, CoreEvent::NewMessage { message: msg });
                    }
                    if let Some(conv) = conv_opt {
                        Self::push_event(
                            &events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
        });
    }

    pub(super) fn spawn_p2p_signal_forwarder(
        &self,
        mut rx: mpsc::UnboundedReceiver<OutboundSignal>,
    ) {
        let keys = self.keys.clone();
        let nostr_pool = self.nostr_pool.clone();
        self.rt.spawn(async move {
            while let Some(sig) = rx.recv().await {
                let Ok(json_str) = serde_json::to_string(&sig.envelope) else {
                    continue;
                };
                let content = format!("{P2P_SIGNAL_PREFIX}{json_str}");
                let kp = keys.guard().clone();
                delivery::publish_control(&nostr_pool, &kp, &[sig.peer_pubkey], &content);
            }
        });
    }

    pub(super) fn spawn_p2p_consumer(&self, mut rx: mpsc::UnboundedReceiver<P2pIncomingEvent>) {
        let storage = self.storage.clone();
        let pool = self.nostr_pool.clone();
        let events = self.events.clone();
        let keys = self.keys.clone();
        let p2p_node = self.p2p_node.clone();
        let root_dir = self.root_dir.clone();
        self.rt.spawn(async move {
            let mut avatars = avatar::Inbox::default();
            while let Some(ev) = rx.recv().await {
                let event_account = match &ev {
                    P2pIncomingEvent::TextMessage { account_pubkey, .. }
                    | P2pIncomingEvent::FileReceived { account_pubkey, .. } => {
                        account_pubkey.clone()
                    }
                };
                // 统一账号归属校验：旧账号排队残留的任何 P2P 事件（文字/控制帧/文件）在切号后一律丢弃
                let active_kp = keys.guard().clone();
                if active_kp.pubkey_hex() != event_account {
                    continue;
                }
                let expected_media =
                    crate::accounts::account_dir(&root_dir, &event_account).join("media");

                let ev = match ev {
                    P2pIncomingEvent::TextMessage {
                        account_pubkey,
                        peer_pubkey,
                        msg: pm,
                    } => {
                        if let Some(raw_ctrl) = pm.body.strip_prefix(SOCIAL_CTRL_PREFIX) {
                            if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                                if storage.guard().media_dir() == expected_media.as_path() {
                                    let node = p2p_node.guard().clone();
                                    if let Some(node) = node {
                                        avatars.receive(
                                            &storage,
                                            &events,
                                            &active_kp,
                                            &peer_pubkey,
                                            ctrl,
                                            avatar::Channel::Direct(node),
                                        );
                                    }
                                }
                            }
                            continue;
                        }
                        P2pIncomingEvent::TextMessage {
                            account_pubkey,
                            peer_pubkey,
                            msg: pm,
                        }
                    }
                    other => other,
                };
                let inserted = {
                    let st = storage.guard();
                    if st.media_dir() != expected_media.as_path() {
                        continue;
                    }
                    let (
                        peer_pubkey,
                        msg_id,
                        group_id,
                        group_title,
                        body,
                        created_at,
                        attachment,
                    ) = match ev {
                        P2pIncomingEvent::TextMessage {
                            peer_pubkey,
                            msg: pm,
                            ..
                        } => (
                            peer_pubkey,
                            pm.message_id,
                            pm.group_id,
                            pm.group_title,
                            pm.body,
                            pm.created_at,
                            None,
                        ),
                        P2pIncomingEvent::FileReceived {
                            peer_pubkey,
                            offer,
                            final_path,
                            stored_file_name,
                            ..
                        } => {
                            if final_path.parent() != Some(st.media_dir()) {
                                continue;
                            }
                            (
                                peer_pubkey,
                                offer.message_id,
                                offer.group_id,
                                offer.group_title,
                                offer.body,
                                offer.created_at,
                                Some((offer.descriptor, final_path, stored_file_name)),
                            )
                        }
                    };
                    if st
                        .is_blocked_sender(Some(&peer_pubkey), None)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let contact_name = st
                        .find_contact_by_pubkey(&peer_pubkey)
                        .ok()
                        .flatten()
                        .map(|c| c.name);
                    let (conv_id, conv_kind, title) = if let Some(ref gid) = group_id {
                        (
                            format!("grp:{gid}"),
                            ConversationKind::Group,
                            group_title.unwrap_or_else(|| "加密小群".to_string()),
                        )
                    } else {
                        let fallback = format!("{}…", &peer_pubkey[..8.min(peer_pubkey.len())]);
                        (
                            format!("dm:{peer_pubkey}"),
                            ConversationKind::Direct,
                            contact_name.clone().unwrap_or(fallback),
                        )
                    };
                    let existing_conv = st.get_conversation(&conv_id).ok().flatten();
                    if conv_kind == ConversationKind::Group {
                        match existing_conv {
                            Some(ref g)
                                if g.request_state == "accepted"
                                    && !g.left_or_removed
                                    && g.members.iter().any(|m| m == &peer_pubkey) => {}
                            _ => continue,
                        }
                    } else if existing_conv
                        .as_ref()
                        .is_some_and(|ex| ex.request_state == "rejected")
                    {
                        continue;
                    }

                    let (att_name, att_path, att_size) =
                        if let Some((desc, final_path, stored_file_name)) = attachment {
                            let _ = st.register_verified_media_file(
                                &desc.sha256,
                                &stored_file_name,
                                desc.size,
                                created_at,
                            );
                            let path = st
                                .find_media_by_sha256(&desc.sha256)
                                .ok()
                                .flatten()
                                .unwrap_or(final_path);
                            (
                                Some(desc.file_name),
                                Some(path.to_string_lossy().into_owned()),
                                desc.size as i64,
                            )
                        } else {
                            (None, None, 0)
                        };

                    if existing_conv.is_none() {
                        let _ = st.upsert_conversation(&Conversation {
                            id: conv_id.clone(),
                            kind: conv_kind,
                            title: title.clone(),
                            peer_pubkey: (conv_kind == ConversationKind::Direct)
                                .then(|| peer_pubkey.clone()),
                            peer_email: None,
                            members: vec![],
                            last_message: String::new(),
                            last_time: 0,
                            unread_count: 0,
                            preferred_route: RoutePreference::Auto,
                            request_state: if contact_name.is_some() {
                                "accepted".to_string()
                            } else {
                                "pending_in".to_string()
                            },
                            group_owner: None,
                            group_version: 1,
                            left_or_removed: false,
                            muted: false,
                            avatar_sha256: None,
                            avatar_path: None,
                        });
                    }
                    let m = Message {
                        id: msg_id,
                        conversation_id: conv_id.clone(),
                        sender_id: peer_pubkey,
                        sender_name: contact_name.unwrap_or(title),
                        body,
                        transport: TransportKind::P2p,
                        encrypted: true,
                        outgoing: false,
                        status: MessageStatus::Sent,
                        created_at,
                        attachment_name: att_name,
                        attachment_path: att_path,
                        attachment_size: att_size,
                        error: None,
                        fallback_reason: None,
                    };
                    match st.insert_message(&m) {
                        Ok(true) => {
                            if m.attachment_path.is_some() {
                                super::stickers::auto_save_from_message(&st, &m);
                            }
                            Some((m, st.get_conversation(&conv_id).ok().flatten()))
                        }
                        _ => None,
                    }
                };
                if let Some((msg, conv_opt)) = inserted {
                    let keypair = keys.guard().clone();
                    let node = p2p_node.guard().clone();
                    acknowledge_received(&storage, &keypair, &pool, node, &msg);
                    Self::push_event(&events, CoreEvent::NewMessage { message: msg });
                    if let Some(conv) = conv_opt {
                        Self::push_event(
                            &events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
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
    fn sticker_28kb_chunks_persist_across_restart_and_reassemble_out_of_order() {
        let alice = EchoKeyPair::generate();
        let bob = EchoKeyPair::generate();
        let raw: Vec<u8> = (0..(28 * 1024)).map(|i| ((i * 29 + 7) % 251) as u8).collect();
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
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn group_with_long_caption_dynamically_chunks_under_16kb() {
        let alice = EchoKeyPair::generate();
        let members: Vec<EchoKeyPair> = (0..10).map(|_| EchoKeyPair::generate()).collect();
        let member_pks: Vec<String> = members.iter().map(EchoKeyPair::pubkey_hex).collect();
        let raw: Vec<u8> = (0..(12 * 1024)).map(|i| ((i * 17 + 3) % 251) as u8).collect();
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
        let payloads =
            delivery::encode_small_media_payloads("msg:tiny", "hi", &desc, &raw).unwrap();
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
