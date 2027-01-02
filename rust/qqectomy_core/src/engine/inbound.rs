mod p2p;
#[cfg(test)]
mod tests;

use super::{avatar, connections, delivery, social_inbox, EchoEngine, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{
    ContentDescriptor, Conversation, ConversationKind, CoreEvent, Message, MessageStatus,
    TransportKind,
};
use crate::nostr::{now_unix_secs, unwrap_nip17_gift_wrap, NostrEvent, NostrPool};
use crate::p2p::{
    NostrFileManifest, NostrInlineMedia, NostrInlineMediaChunk, NostrMediaRef, P2pNode,
    P2pSignalEnvelope, NOSTR_FILE_MANIFEST_PREFIX, NOSTR_MEDIA_REF_PREFIX,
    NOSTR_SMALL_MEDIA_CHUNK_PREFIX, NOSTR_SMALL_MEDIA_PREFIX, P2P_SIGNAL_PREFIX,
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
    send_control(node, pool, keys, peer, receipt);
}

fn send_control(
    node: Option<Arc<P2pNode>>,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    keys: &EchoKeyPair,
    peer: &str,
    control: SocialControl,
) {
    let Ok(json) = serde_json::to_string(&control) else {
        return;
    };
    let content = format!("{SOCIAL_CTRL_PREFIX}{json}");
    tokio::spawn(delivery::send_control_to_peer(
        node,
        pool.clone(),
        keys.clone(),
        peer.to_owned(),
        content,
    ));
}

fn accepts_incoming(existing: Option<&Conversation>, kind: ConversationKind, sender: &str) -> bool {
    match kind {
        ConversationKind::Direct => existing.is_none_or(|c| c.request_state != "rejected"),
        ConversationKind::Group => existing.is_some_and(|c| {
            c.request_state == "accepted"
                && !c.left_or_removed
                && c.members.iter().any(|member| member == sender)
        }),
    }
}

struct ReceivedMessage {
    message: Message,
    conversation: Option<Conversation>,
    updated: bool,
}

impl ReceivedMessage {
    // Nostr 清单可能先于文件到达。补齐占位只更新原消息，不再增加未读。
    fn persist(st: &Storage, msg: Message, is_manifest: bool) -> Option<Self> {
        let relay = msg.transport == TransportKind::Nostr;
        let missing = relay
            && st
                .message_by_id(&msg.id)
                .ok()
                .flatten()
                .is_some_and(|m| m.attachment_name.is_some() && m.attachment_path.is_none());
        let inserted = st.insert_message(&msg).ok()?;
        let completed = if relay || !inserted {
            st.complete_from_manifest(&msg.id).ok().flatten()
        } else {
            None
        };
        let message = match (inserted, completed) {
            (true, completed) => completed.unwrap_or(msg),
            (false, Some(updated)) if !relay || is_manifest || missing => updated,
            _ => return None,
        };
        super::stickers::auto_save_from_message(st, &message);
        Some(Self {
            conversation: st.get_conversation(&message.conversation_id).ok().flatten(),
            message,
            updated: !inserted,
        })
    }

    fn dispatch_group_bots(
        &self,
        hosted: &Mutex<super::ai::HostedBotsState>,
        storage: &Mutex<Storage>,
        media: &std::path::Path,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        owner: &str,
        live: bool,
    ) {
        let msg = &self.message;
        let Some(group) = msg.conversation_id.strip_prefix("grp:") else {
            return;
        };
        if self.updated || msg.outgoing || msg.attachment_name.is_some() || msg.recalled {
            return;
        }
        super::ai::dispatch::Trigger {
            owner,
            sender: &msg.sender_id,
            message_id: &msg.id,
            body: &msg.body,
            created_at: msg.created_at,
            group: Some(group),
            target_bot: None,
            live,
        }
        .dispatch(hosted, storage, media, events);
    }

    fn notify(self, events: &Arc<Mutex<VecDeque<CoreEvent>>>) {
        let message = self.message;
        let event = if self.updated {
            CoreEvent::MessageUpdated { message }
        } else {
            CoreEvent::NewMessage { message }
        };
        EchoEngine::push_event(events, event);
        if let Some(conversation) = self.conversation {
            EchoEngine::push_event(events, CoreEvent::ConversationUpdated { conversation });
        }
    }
}

impl EchoEngine {
    pub(super) fn spawn_nostr_consumer(
        &self,
        mut live_rx: mpsc::UnboundedReceiver<NostrEvent>,
        mut hist_rx: mpsc::UnboundedReceiver<NostrEvent>,
    ) {
        let storage = self.storage.clone();
        let keys = self.keys.clone();
        let hosted_bots = self.hosted_bots.clone();
        let voice = self.voice.clone();
        let events = self.events.clone();
        let p2p_node = self.p2p_node.clone();
        let pool = self.nostr_pool.clone();
        let email_poll_wakeup = self.email_poll_wakeup.clone();
        let root_dir = self.root_dir.clone();
        let rt_handle = self.rt.handle().clone();
        let prewarm_cooldown = self.p2p_prewarm_cooldown.clone();
        let fail_cooldown = self.p2p_fail_cooldown.clone();
        self.rt.spawn(async move {
            let mut avatars = avatar::Inbox::default();
            let mut profiles = super::profile_sync::ProfileSync::default();
            // 多中继解包前按 (当前账号公钥, wrap.id) 去重：
            // 普通事件走长窗口 LRU；小内容分片仅走短窗口（60s）去重，配合 SQLite 24h 分片持久化，
            // 既能过滤多中继并发重复推送，又不会在分片过期或重连补拉时永久丢弃重发分片。
            const SEEN_WRAPS_CAP: usize = 4096;
            let mut seen_wraps: HashSet<(String, String)> = HashSet::with_capacity(512);
            let mut seen_order: VecDeque<(String, String)> = VecDeque::with_capacity(512);
            let mut seen_chunk_wraps: HashMap<(String, String), Instant> =
                HashMap::with_capacity(128);
            let mut repair = tokio::time::interval(Duration::from_secs(2));
            let mut synced_bot_account = String::new();
            repair.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut fetch_cooldown: HashMap<(String, String, String), (Instant, u32)> =
                HashMap::new();
            loop {
                // 优先消费实时新消息（live_rx），避免 48h 历史回溯阻塞即时文字、P2P 信令与回执
                let (wrap, is_live) = tokio::select! {
                    biased;
                    next = live_rx.recv() => match next { Some(wrap) => (wrap, true), None => break },
                    next = hist_rx.recv() => match next { Some(wrap) => (wrap, false), None => break },
                    _ = repair.tick() => {
                        let kp = keys.guard().clone();
                        let account = kp.pubkey_hex();
                        let dir = crate::accounts::account_dir(&root_dir, &account).join("media");
                        let node = p2p_node.guard().clone();
                        let online = pool.guard().as_ref().is_some_and(|p| p.connected_count() > 0);
                        let now = now_unix_secs();
                        let tick = Instant::now();
                        if !online {
                            synced_bot_account.clear();
                        } else if synced_bot_account != account {
                            super::ai::social::sync_bot_profiles(
                                &hosted_bots, &storage, &pool, &account, &dir, now,
                            );
                            synced_bot_account = account.clone();
                        }
                        fetch_cooldown.retain(|_, (until, _)| tick.saturating_duration_since(*until) < Duration::from_secs(300));
                        super::profile_sync::push_pending(&storage, &kp, node.as_ref(), &pool, online, now, &dir);
                        let st = storage.guard();
                        if st.media_dir() != dir.as_path() {
                            continue;
                        }
                        for job in profiles.tick(&st, &account, node.as_deref(), online, now) {
                            let route = node.clone().filter(|_| job.direct);
                            send_control(route, &pool, &kp, &job.peer, job.request);
                        }
                        let mut count = 0;
                        let mut requested = HashSet::new();
                        for (peer, id, sha, partial) in st.pending_media_fetches(&account, now).unwrap_or_default() {
                            let key = (account.clone(), peer.clone(), id.clone());
                            if !partial {
                                let Some((cid, sender, hash, _)) = st.attachment_manifest(&id).ok().flatten() else {continue};
                                let Some(chat) = st.get_conversation(&cid).ok().flatten() else {continue};
                                if sender != peer || hash != sha || !super::media::can_fetch(&chat, &account, &peer) {
                                    continue;
                                }
                                if let Ok(Some(message)) = st.complete_from_manifest(&id) {
                                    Self::push_event(&events, CoreEvent::MessageUpdated { message });
                                    continue;
                                }
                            }
                            if fetch_cooldown.get(&key).is_some_and(|(until, _)| *until > tick)
                                || (!online && !node.as_ref().is_some_and(|p| p.has_active_session(&peer)))
                                || st.is_blocked_sender(Some(&peer), None).unwrap_or(true)
                            {
                                continue;
                            }
                            let missing_chunks = if partial {
                                let Ok(Some((_, _, missing))) = st.missing_nostr_media_chunks(&peer, &id) else { continue };
                                Some(missing)
                            } else { None };
                            if !partial && !requested.insert((peer.clone(), sha.clone())) {
                                continue;
                            }
                            let attempt = fetch_cooldown.get(&key).map_or(0, |(_, n)| *n);
                            let delay = [15, 45, 180, 900, 3600][attempt.min(4) as usize];
                            fetch_cooldown.insert(key, (tick + Duration::from_secs(delay), attempt + 1));
                            send_control(node.clone(), &pool, &kp, &peer, SocialControl::MediaFetch {
                                message_id: id, sha256: sha, missing_chunks, ts: now,
                            });
                            count += 1;
                            if count == 4 { break; }
                        }
                        continue;
                    }
                };
                let kp = keys.guard().clone();
                let my_pk = kp.pubkey_hex();
                let expected_media = crate::accounts::account_dir(&root_dir, &my_pk).join("media");
                // 先核对账号目录再写去重表，避免切号瞬间把旧账号事件写进 seen_wraps 导致切回后永久丢消息
                if storage.guard().media_dir() != expected_media.as_path() {
                    continue;
                }
                // 优先分流指向本机托管独立 Bot 的 Gift Wrap，不消耗宿主账号解包路径
                if super::ai::try_handle_bot_wrap(
                    &hosted_bots,
                    &storage,
                    &expected_media,
                    &events,
                    &pool,
                    &my_pk,
                    &wrap,
                    is_live,
                ) {
                    continue;
                }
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
                let outgoing = dec.sender_pubkey == my_pk;
                // 若是尚未就绪群聊的乱序消息（例如早于 GroupInvite 到达），暂不记入 seen_wraps 以便后续重放恢复
                let defer_seen_for_unset_group = !outgoing
                    && dec.group_id.is_some()
                    && !dec.content.starts_with(P2P_SIGNAL_PREFIX)
                    && !dec.content.starts_with(SOCIAL_CTRL_PREFIX)
                    && !dec.content.starts_with(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                    && {
                        let st = storage.guard();
                        if st.media_dir() != expected_media.as_path() {
                            continue;
                        }
                        let gid = dec.group_id.as_deref().unwrap_or("");
                        let existing = st.get_conversation(&format!("grp:{gid}")).ok().flatten();
                        !accepts_incoming(
                            existing.as_ref(),
                            ConversationKind::Group,
                            &dec.sender_pubkey,
                        )
                    };
                if defer_seen_for_unset_group {
                    continue;
                }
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

                // 1.5 无服务器社交控制协议（好友邀请/资料更新/签名群控/媒体补拉）
                if let Some(raw_ctrl) = dec.content.strip_prefix(SOCIAL_CTRL_PREFIX) {
                    if !outgoing {
                        if storage.guard().media_dir() != expected_media.as_path() {
                            continue;
                        }
                        if let Ok(ctrl) = serde_json::from_str::<SocialControl>(raw_ctrl) {
                            if let SocialControl::Voice { packet } = ctrl {
                                super::voice::receive(&voice, &storage, &events, &my_pk, &dec.sender_pubkey, packet);
                            } else if let SocialControl::MediaFetch {
                                message_id,
                                sha256,
                                missing_chunks,
                                ts,
                            } = ctrl
                            {
                                let now = now_unix_secs();
                                if crate::social::valid_avatar_sha256(&sha256)
                                    && ts >= now.saturating_sub(86_400)
                                    && ts <= now.saturating_add(300)
                                {
                                    tokio::spawn(delivery::fulfill_media_fetch(
                                        storage.clone(),
                                        expected_media.clone(),
                                        pool.clone(),
                                        p2p_node.clone(),
                                        kp.clone(),
                                        dec.sender_pubkey.clone(),
                                        message_id,
                                        sha256,
                                        missing_chunks,
                                    ));
                                }
                            } else {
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
                    }
                    continue;
                }

                // 2. 解包小内容加密内嵌（<= 128KB）、乐观哈希引用或大文件加密 manifest（畸形前缀直接丢弃，不把原始协议 JSON 落库）
                let mut parsed_body = dec.content.clone();
                let mut inline_media: Option<(ContentDescriptor, Vec<u8>)> = None;
                let mut cached_ref_media: Option<(ContentDescriptor, std::path::PathBuf)> = None;
                let mut pending_media_fetch: Option<(String, String, Option<Vec<u16>>)> = None;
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
                        if st
                            .message_by_id(&chunk.message_id)
                            .ok()
                            .flatten()
                            .is_some_and(|m| m.attachment_path.is_some())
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
                } else if let Some(raw_ref) = dec.content.strip_prefix(NOSTR_MEDIA_REF_PREFIX) {
                    let Ok(mr) = serde_json::from_str::<NostrMediaRef>(raw_ref) else {
                        continue;
                    };
                    if !crate::social::valid_avatar_sha256(&mr.descriptor.sha256)
                        || mr.descriptor.size == 0
                        || mr.descriptor.size > 48 * 1024 * 1024
                    {
                        continue;
                    }
                    unified_mid = mr.message_id.clone();
                    parsed_body = mr.body.clone();
                    let local_hit = {
                        let st = storage.guard();
                        if st.media_dir() != expected_media.as_path() {
                            continue;
                        }
                        st.find_media_by_sha256(&mr.descriptor.sha256).ok().flatten()
                    };
                    if let Some(hit_path) = local_hit {
                        cached_ref_media = Some((mr.descriptor, hit_path));
                    } else {
                        // 缓存未命中（换设备或清过缓存）：先按清单占位入库，再自动向发送方回发 MediaFetch 补收本体
                        if !outgoing {
                            pending_media_fetch =
                                Some((mr.message_id.clone(), mr.descriptor.sha256.clone(), None));
                        }
                        manifest_only = Some(NostrFileManifest {
                            v: 1,
                            message_id: mr.message_id,
                            body: mr.body,
                            descriptor: mr.descriptor,
                            delivered_via: "nostr_ref".to_owned(),
                        });
                    }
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
                    // 收到邮箱文件清单时立刻唤醒后台 IMAP 轮询，把邮箱收图延迟从 45s 降到 1~2s
                    if !outgoing && mf.delivered_via == "email" {
                        email_poll_wakeup.notify_one();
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

                let complete_payload = manifest_only.is_none()
                    && ((!dec.content.starts_with(NOSTR_SMALL_MEDIA_PREFIX)
                        && !dec.content.starts_with(NOSTR_SMALL_MEDIA_CHUNK_PREFIX)
                        && !dec.content.starts_with(NOSTR_MEDIA_REF_PREFIX))
                        || inline_media.is_some()
                        || cached_ref_media.is_some());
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

                    let existing = st.get_conversation(&conv_id).ok().flatten();
                    if !outgoing
                        && !accepts_incoming(existing.as_ref(), conv_kind, &dec.sender_pubkey)
                    {
                        continue;
                    }
                    if !outgoing && conv_kind == ConversationKind::Group {
                        let has_media = inline_media.is_some()
                            || cached_ref_media.is_some()
                            || manifest_only.is_some()
                            || parsed_body.starts_with("\x1eQQECTOMY_LOTTIE_V1:");
                        if existing.as_ref().is_some_and(|c| {
                            c.can_send_group_message(&dec.sender_pubkey, has_media, now_unix_secs())
                                .is_err()
                        }) {
                            continue;
                        }
                    }

                    let sender_name = if outgoing {
                        st.get_meta("display_name")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "我".to_string())
                    } else if let Some(mut c) =
                        st.display_contact(&dec.sender_pubkey).ok().flatten().or_else(|| {
                            if dec.is_bot && conv_kind == ConversationKind::Group {
                                st.group_bot_contact(&dec.sender_pubkey)
                            } else {
                                None
                            }
                        })
                    {
                        // 收到已邀请好友发来的 E2EE 私聊即证明双向互通，自动升格为 mutual；
                        // 若携带 ["echo-bot", "1"] 标签，同时标记为独立 Bot 账号
                        let mut changed = c.trust_state == "group_bot" && c.updated_at == 0;
                        if conv_kind == ConversationKind::Direct && c.trust_state == "invited" {
                            c.trust_state = "mutual".to_string();
                            changed = true;
                        }
                        if dec.is_bot && !c.is_bot {
                            c.is_bot = true;
                            changed = true;
                        }
                        if changed {
                            c.updated_at = now_unix_secs();
                            let _ = st.save_display_contact(&c);
                            EchoEngine::push_event(
                                &events,
                                CoreEvent::ContactUpdated { contact: c.clone() },
                            );
                        }
                        c.name
                    } else {
                        format!(
                            "{}…",
                            &dec.sender_pubkey[..8.min(dec.sender_pubkey.len())]
                        )
                    };

                    if existing.is_none() {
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
                            peer_pubkey: peer_pk,
                            members,
                            ..Conversation::empty(
                                conv_id.clone(),
                                conv_kind,
                                resolved_title,
                                req_state,
                            )
                        });
                    }

                    if !outgoing {
                        let descriptor = inline_media.as_ref().map(|(d,_)|d)
                            .or_else(||cached_ref_media.as_ref().map(|(d,_)|d));
                        if let Some(d) = descriptor {
                            if !st.record_attachment_manifest(&unified_mid,&conv_id,&dec.sender_pubkey,&d.sha256,d.size).unwrap_or(false) {
                                continue;
                            }
                        }
                    }
                    let (att_name, att_path, att_size) = if let Some((desc, bytes)) = inline_media {
                        if !outgoing {
                            let _ = st.mark_peer_has_media(
                                &dec.sender_pubkey,
                                &desc.sha256,
                                now_unix_secs(),
                            );
                        }
                        let saved = st
                            .store_media_blob(&desc.file_name, &bytes, dec.created_at)
                            .ok()
                            .map(|p| p.to_string_lossy().to_string());
                        (Some(desc.file_name), saved, desc.size as i64)
                    } else if let Some((desc, hit_path)) = cached_ref_media {
                        if !outgoing {
                            let _ = st.mark_peer_has_media(
                                &dec.sender_pubkey,
                                &desc.sha256,
                                now_unix_secs(),
                            );
                        }
                        let _ = st.touch_media_blob(&desc.sha256, now_unix_secs());
                        (
                            Some(desc.file_name),
                            Some(hit_path.to_string_lossy().into_owned()),
                            desc.size as i64,
                        )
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
                            .filter(|mf| mf.delivered_via != "nostr_ref")
                            .map(|mf| format!("大文件清单（正文经 {} 投递）", mf.delivered_via)),
                        reply_to_id: dec.reply_to_id,
                        reply_to_sender: dec.reply_to_sender,
                        reply_to_snippet: dec.reply_to_snippet,
                        ..Message::default()
                    };
                    let res = ReceivedMessage::persist(&st, msg, manifest_only.is_some());
                    if let Some(mut received) = res {
                        if !received.updated
                            && !outgoing
                            && conv_kind == ConversationKind::Group
                        {
                            if crate::engine::mentions::addressed(
                                &received.message.body, &received.message.sender_id, &my_pk,
                                received.conversation.as_ref(),
                            ) {
                                let _ = st.increment_unread_mentions(&conv_id);
                                received.conversation = st.get_conversation(&conv_id).ok().flatten();
                            }
                        }
                        Some(received)
                    } else {
                        None
                    }
                };

                if let Some(received) = inserted {
                    if !dec.is_bot {
                        received.dispatch_group_bots(&hosted_bots, &storage, &expected_media, &events, &my_pk, is_live);
                    }
                    let msg = received.message.clone();
                    let is_accepted_dm = !outgoing
                        && conv_kind == ConversationKind::Direct
                        && received
                            .conversation
                            .as_ref()
                            .is_some_and(|c| c.request_state == "accepted");
                    // 先把新消息推送到前端渲染，再异步处理回执与预热，消除额外的首帧延迟
                    received.notify(&events);
                    let now_secs = now_unix_secs();
                    if let Some((fetch_mid, fetch_sha, missing)) = pending_media_fetch {
                        if msg.attachment_path.is_none() {
                            {
                                let st = storage.guard();
                                if st.media_dir() != expected_media.as_path() {
                                    continue;
                                }
                                let _ = st.schedule_media_ref(&fetch_mid, now_secs);
                            }
                            fetch_cooldown.insert(
                                (my_pk.clone(), msg.sender_id.clone(), fetch_mid.clone()),
                                (Instant::now() + Duration::from_secs(15), 1),
                            );
                            let req = SocialControl::MediaFetch {
                                message_id: fetch_mid,
                                sha256: fetch_sha,
                                missing_chunks: missing,
                                ts: now_secs,
                            };
                            let node = p2p_node.guard().clone();
                            send_control(node, &pool, &kp, &msg.sender_id, req);
                        }
                    }
                    // 仅对实时或最近 10 分钟内的消息发送送达回执，避免重启历史补拉时爆发回执风暴触发限流；
                    // 若已有活跃 P2P 会话则优先走 P2P 毫秒级回执。
                    if complete_payload
                        && (is_live || now_secs.saturating_sub(msg.created_at) <= 600)
                    {
                        let active_node = p2p_node
                            .guard()
                            .clone()
                            .filter(|n| n.has_active_session(&msg.sender_id));
                        acknowledge_received(&storage, &kp, &pool, active_node, &msg);
                    }
                    // 仅在收到实时新私聊消息（2 分钟内）时静默预热 P2P，严禁历史回放刷爆中继
                    if is_live && is_accepted_dm && now_secs.saturating_sub(msg.created_at) <= 120 {
                        connections::try_prewarm_p2p_with(
                            &rt_handle,
                            &p2p_node,
                            &prewarm_cooldown,
                            &fail_cooldown,
                            &msg.sender_id,
                        );
                    }
                }
            }
        });
    }
}
