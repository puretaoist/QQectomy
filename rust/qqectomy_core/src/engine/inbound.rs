use super::{avatar, connections, delivery, social_inbox, EchoEngine, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    ContentDescriptor, Conversation, ConversationKind, CoreEvent, Message, MessageStatus,
    RoutePreference, TransportKind,
};
use crate::nostr::{unwrap_nip17_gift_wrap, NostrEvent, NostrPool};
use crate::p2p::{
    NostrFileManifest, NostrInlineMedia, NostrInlineMediaChunk, OutboundSignal, P2pIncomingEvent,
    P2pNode, P2pSignalEnvelope, NOSTR_FILE_MANIFEST_PREFIX, NOSTR_SMALL_MEDIA_CHUNK_BYTES,
    NOSTR_SMALL_MEDIA_CHUNK_PREFIX, NOSTR_SMALL_MEDIA_PREFIX, P2P_SIGNAL_PREFIX,
    SMALL_MEDIA_NOSTR_LIMIT_BYTES,
};
use crate::social::{SocialControl, SOCIAL_CTRL_PREFIX};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const SMALL_MEDIA_REASSEMBLY_TTL: Duration = Duration::from_secs(120);
const SMALL_MEDIA_MAX_PARTIALS: usize = 64;
const SMALL_MEDIA_MAX_CHUNKS: usize = 16;

struct PartialSmallMedia {
    started: Instant,
    body: String,
    descriptor: ContentDescriptor,
    parts: Vec<Option<Vec<u8>>>,
}

#[derive(Default)]
struct SmallMediaInbox {
    partial: HashMap<(String, String, String), PartialSmallMedia>,
}

impl SmallMediaInbox {
    fn push(
        &mut self,
        account_pk: &str,
        sender_pk: &str,
        chunk: NostrInlineMediaChunk,
    ) -> Option<(String, String, ContentDescriptor, Vec<u8>)> {
        let now = Instant::now();
        self.partial
            .retain(|_, item| now.duration_since(item.started) < SMALL_MEDIA_REASSEMBLY_TTL);

        let total = usize::from(chunk.total);
        let idx = usize::from(chunk.idx);
        if total == 0
            || total > SMALL_MEDIA_MAX_CHUNKS
            || idx >= total
            || chunk.message_id.is_empty()
            || chunk.message_id.len() > 128
            || !crate::social::valid_avatar_sha256(&chunk.descriptor.sha256)
            || chunk.descriptor.size == 0
            || chunk.descriptor.size > SMALL_MEDIA_NOSTR_LIMIT_BYTES
        {
            return None;
        }
        let raw = B64.decode(&chunk.data_b64).ok()?;
        if raw.is_empty() || raw.len() > NOSTR_SMALL_MEDIA_CHUNK_BYTES {
            return None;
        }

        let key = (
            account_pk.to_owned(),
            sender_pk.to_owned(),
            chunk.message_id.clone(),
        );
        if !self.partial.contains_key(&key) {
            if self.partial.len() >= SMALL_MEDIA_MAX_PARTIALS {
                if let Some(oldest) = self
                    .partial
                    .iter()
                    .min_by_key(|(_, v)| v.started)
                    .map(|(k, _)| k.clone())
                {
                    self.partial.remove(&oldest);
                }
            }
            self.partial.insert(
                key.clone(),
                PartialSmallMedia {
                    started: now,
                    body: String::new(),
                    descriptor: chunk.descriptor.clone(),
                    parts: vec![None; total],
                },
            );
        }

        let complete = {
            let entry = self.partial.get_mut(&key)?;
            if entry.parts.len() != total
                || entry.descriptor.sha256 != chunk.descriptor.sha256
                || entry.descriptor.size != chunk.descriptor.size
                || entry.descriptor.file_name != chunk.descriptor.file_name
            {
                return None;
            }
            if idx == 0 && !chunk.body.is_empty() {
                entry.body = chunk.body;
            }
            if entry.parts[idx].is_none() {
                entry.parts[idx] = Some(raw);
            }
            entry.parts.iter().all(Option::is_some)
        };
        if !complete {
            return None;
        }

        let entry = self.partial.remove(&key)?;
        let mut combined = Vec::with_capacity(entry.descriptor.size as usize);
        for part in entry.parts.into_iter().flatten() {
            combined.extend_from_slice(&part);
        }
        if combined.len() as u64 != entry.descriptor.size
            || sha256_hex(&combined) != entry.descriptor.sha256
        {
            return None;
        }
        Some((chunk.message_id, entry.body, entry.descriptor, combined))
    }
}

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
            let mut small_media_inbox = SmallMediaInbox::default();
            // 多中继解包前按 (当前账号公钥, wrap.id) 去重，避免同一事件被 5 个中继重复跑 ECDH/验签/解密
            const SEEN_WRAPS_CAP: usize = 4096;
            let mut seen_wraps: HashSet<(String, String)> = HashSet::with_capacity(512);
            let mut seen_order: VecDeque<(String, String)> = VecDeque::with_capacity(512);
            while let Some(wrap) = rx.recv().await {
                let kp = keys.guard().clone();
                let my_pk = kp.pubkey_hex();
                let wrap_key = (my_pk.clone(), wrap.id.clone());
                if !seen_wraps.insert(wrap_key.clone()) {
                    continue;
                }
                seen_order.push_back(wrap_key);
                if seen_order.len() > SEEN_WRAPS_CAP {
                    if let Some(evicted) = seen_order.pop_front() {
                        seen_wraps.remove(&evicted);
                    }
                }
                let Ok(dec) = unwrap_nip17_gift_wrap(&kp, &wrap) else {
                    continue;
                };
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
                    if !outgoing {
                        let blocked = {
                            let st = storage.guard();
                            st.media_dir() != expected_media.as_path()
                                || st
                                    .is_blocked_sender(Some(&dec.sender_pubkey), None)
                                    .unwrap_or(false)
                        };
                        if blocked {
                            continue;
                        }
                    }
                    let Some((mid, body, desc, bytes)) =
                        small_media_inbox.push(&my_pk, &dec.sender_pubkey, chunk)
                    else {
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
        self.rt.spawn(async move {
            let mut avatars = avatar::Inbox::default();
            while let Some(ev) = rx.recv().await {
                let ev = match ev {
                    P2pIncomingEvent::TextMessage {
                        peer_pubkey,
                        msg: pm,
                    } => {
                        if let Some(raw_ctrl) = pm.body.strip_prefix(SOCIAL_CTRL_PREFIX) {
                            if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                                let node = p2p_node.guard().clone();
                                if let Some(node) = node {
                                    let keypair = keys.guard().clone();
                                    avatars.receive(
                                        &storage,
                                        &events,
                                        &keypair,
                                        &peer_pubkey,
                                        ctrl,
                                        avatar::Channel::Direct(node),
                                    );
                                }
                            }
                            continue;
                        }
                        P2pIncomingEvent::TextMessage {
                            peer_pubkey,
                            msg: pm,
                        }
                    }
                    other => other,
                };
                let inserted = {
                    let st = storage.guard();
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
                        } => {
                            // 切号防串库：若文件落盘目录不属于当前活跃账号，直接丢弃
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

    #[test]
    fn sticker_28kb_chunks_stay_under_16kb_relay_limit_and_reassemble_out_of_order() {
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
        assert!(payloads.len() >= 9 && payloads.len() <= 12);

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

        // 逆序 + 重复分片乱序到达，仍应精准重组并通过 SHA-256 校验
        let mut inbox = SmallMediaInbox::default();
        let mut assembled = None;
        for (i, wrap) in bob_wraps.iter().rev().enumerate() {
            let dec = unwrap_nip17_gift_wrap(&bob, wrap).unwrap();
            let raw_chunk = dec
                .content
                .strip_prefix(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                .unwrap();
            let chunk: NostrInlineMediaChunk = serde_json::from_str(raw_chunk).unwrap();
            if i == 0 {
                // 模拟中继重复投递同一分片
                assert!(inbox
                    .push(&bob.pubkey_hex(), &dec.sender_pubkey, chunk.clone())
                    .is_none());
            }
            if let Some(done) = inbox.push(&bob.pubkey_hex(), &dec.sender_pubkey, chunk) {
                assembled = Some(done);
            }
        }
        let (mid, body, out_desc, out_bytes) = assembled.expect("all chunks should reassemble");
        assert_eq!(mid, "msg:sticker-28k");
        assert_eq!(body, "");
        assert_eq!(out_desc.sha256, sha);
        assert_eq!(out_bytes, raw);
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
        let mut inbox = SmallMediaInbox::default();
        let mut c0: NostrInlineMediaChunk = serde_json::from_str(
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
        // 篡改第一片最后一个字节
        let mut bytes0 = B64.decode(&c0.data_b64).unwrap();
        bytes0[0] ^= 0xFF;
        c0.data_b64 = B64.encode(&bytes0);
        assert!(inbox.push("bob", "alice", c0).is_none());
        assert!(inbox.push("bob", "alice", c1).is_none());
    }
}
