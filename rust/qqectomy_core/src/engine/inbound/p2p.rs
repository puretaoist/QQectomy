//! P2P 信令转发器与 P2P 入站消息/文件消费者（从 `engine/inbound.rs` 解耦）。

use super::{
    accepts_incoming, acknowledge_received, avatar, delivery, EchoEngine, EngineLock,
    ReceivedMessage,
};
use crate::models::{Conversation, ConversationKind, Message, MessageStatus, TransportKind};
use crate::nostr::now_unix_secs;
use crate::p2p::{OutboundSignal, P2pIncomingEvent, P2P_SIGNAL_PREFIX};
use crate::social::{SocialControl, SOCIAL_CTRL_PREFIX};
use tokio::sync::mpsc;

impl EchoEngine {
    pub(in crate::engine) fn spawn_p2p_signal_forwarder(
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

    pub(in crate::engine) fn spawn_p2p_consumer(
        &self,
        mut rx: mpsc::UnboundedReceiver<P2pIncomingEvent>,
    ) {
        let storage = self.storage.clone();
        let hosted_bots = self.hosted_bots.clone();
        let voice = self.voice.clone();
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
                                    if let SocialControl::Voice { packet } = ctrl {
                                        crate::engine::voice::receive(
                                            &voice,
                                            &storage,
                                            &events,
                                            &event_account,
                                            &peer_pubkey,
                                            packet,
                                        );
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
                                                active_kp.clone(),
                                                peer_pubkey.clone(),
                                                message_id,
                                                sha256,
                                                missing_chunks,
                                            ));
                                        }
                                    } else {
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
                        reply_to_id,
                        reply_to_sender,
                        reply_to_snippet,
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
                            pm.reply_to_id
                                .filter(|s| !s.is_empty())
                                .map(|s| s.chars().take(128).collect()),
                            pm.reply_to_sender
                                .filter(|s| !s.is_empty())
                                .map(|s| s.chars().take(64).collect()),
                            pm.reply_to_snippet
                                .filter(|s| !s.is_empty())
                                .map(|s| s.chars().take(120).collect()),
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
                                None,
                                None,
                                None,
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
                    if !accepts_incoming(existing_conv.as_ref(), conv_kind, &peer_pubkey) {
                        continue;
                    }
                    if conv_kind == ConversationKind::Group {
                        let has_media = attachment.is_some()
                            || body.starts_with("\x1eQQECTOMY_LOTTIE_V1:");
                        if existing_conv.as_ref().is_some_and(|c| {
                            c.can_send_group_message(&peer_pubkey, has_media, now_unix_secs())
                                .is_err()
                        }) {
                            continue;
                        }
                    }

                    let (att_name, att_path, att_size) =
                        if let Some((desc, _final_path, stored_file_name)) = attachment {
                            if !st
                                .record_attachment_manifest(
                                    &msg_id,
                                    &conv_id,
                                    &peer_pubkey,
                                    &desc.sha256,
                                    desc.size,
                                )
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            let _ =
                                st.mark_peer_has_media(&peer_pubkey, &desc.sha256, now_unix_secs());
                            let _ = st.register_verified_media_file(
                                &desc.sha256,
                                &stored_file_name,
                                desc.size,
                                created_at,
                            );
                            let Some(path) = st.find_media_by_sha256(&desc.sha256).ok().flatten()
                            else {
                                continue;
                            };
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
                            peer_pubkey: (conv_kind == ConversationKind::Direct)
                                .then(|| peer_pubkey.clone()),
                            ..Conversation::empty(
                                conv_id.clone(),
                                conv_kind,
                                title.clone(),
                                if contact_name.is_some() {
                                    "accepted"
                                } else {
                                    "pending_in"
                                }
                                .to_string(),
                            )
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
                        reply_to_id,
                        reply_to_sender,
                        reply_to_snippet,
                        ..Message::default()
                    };
                    let res = ReceivedMessage::persist(&st, m, false);
                    if let Some(mut received) = res {
                        if !received.updated && conv_kind == ConversationKind::Group {
                            if crate::engine::mentions::addressed(
                                &received.message.body,
                                &received.message.sender_id,
                                &event_account,
                                received.conversation.as_ref(),
                            ) {
                                let _ = st.increment_unread_mentions(&conv_id);
                                received.conversation =
                                    st.get_conversation(&conv_id).ok().flatten();
                            }
                        }
                        Some(received)
                    } else {
                        None
                    }
                };
                if let Some(received) = inserted {
                    received.dispatch_group_bots(
                        &hosted_bots,
                        &storage,
                        &expected_media,
                        &events,
                        &event_account,
                        true,
                    );
                    let msg = received.message.clone();
                    received.notify(&events);
                    let keypair = keys.guard().clone();
                    let node = p2p_node.guard().clone();
                    acknowledge_received(&storage, &keypair, &pool, node, &msg);
                }
            }
        });
    }
}
