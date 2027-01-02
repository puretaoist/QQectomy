use super::{EchoEngine, EngineLock};
use crate::models::{Conversation, ConversationKind, CoreEvent, RoutePreference};
use crate::nostr::now_unix_secs;
use crate::social::{
    valid_group_state_members, verify_group_state_sig_full, verify_profile_update, AvatarMeta,
    SocialControl,
};
use crate::storage::Storage;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub(super) fn allows_receipt(store: &Storage, account: &str, peer: &str, message_id: &str) -> bool {
    if peer == account
        || !message_id
            .strip_prefix("msg:")
            .is_some_and(|id| id.len() == 24 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || store.is_blocked_sender(Some(peer), None).unwrap_or(true)
    {
        return false;
    }
    store.has_mutual_chat(peer).unwrap_or(false)
}

pub(super) fn handle_social_control(
    storage: &Arc<Mutex<Storage>>,
    events: &Arc<Mutex<VecDeque<CoreEvent>>>,
    my_pk: &str,
    sender_pk: &str,
    ctrl: SocialControl,
) {
    let st = storage.guard();
    if st.is_blocked_sender(Some(sender_pk), None).unwrap_or(false) {
        return;
    }
    let now = now_unix_secs();
    match ctrl {
        SocialControl::Voice { .. } => {}
        SocialControl::DeliveryReceipt { message_id } => {
            if !allows_receipt(&st, my_pk, sender_pk, &message_id) {
                return;
            }
            if let Ok(Some(message)) = st.confirm_direct_delivery(&message_id, my_pk, sender_pk) {
                // 对端确认送达带附件的消息后，记录该媒体 SHA-256 已被对端持有，供后续乐观引用秒传
                if let Some(ref att_path) = message.attachment_path {
                    if let Some(stem) = std::path::Path::new(att_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                    {
                        let sha = stem.strip_prefix("sticker_").unwrap_or(stem);
                        if crate::social::valid_avatar_sha256(sha) {
                            let _ = st.mark_peer_has_media(sender_pk, sha, now);
                        }
                    }
                }
                EchoEngine::push_event(events, CoreEvent::MessageUpdated { message });
            }
        }
        SocialControl::FriendInvite {
            display_name,
            email_claim,
            avatar,
            avatar_data_b64,
            ts,
        } => {
            let conv_id = format!("dm:{sender_pk}");
            let existing_contact = st.find_contact_by_pubkey(sender_pk).ok().flatten();
            let existing_conv = st.get_conversation(&conv_id).ok().flatten();
            if let Some(mut c) = existing_contact {
                if c.profile_version == 0 {
                    EchoEngine::apply_contact_avatar(
                        &st,
                        &mut c,
                        &avatar,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                }
                if c.profile_version == 0 && !display_name.trim().is_empty() {
                    c.public_name = display_name.trim().to_string();
                }
                // 对方主动经 E2EE 通道声明的邮箱可作为未验证补充（双方互相确认后才标 verified）
                if c.email.is_none() {
                    c.email = email_claim.clone();
                }
                let became_mutual = c.trust_state == "invited";
                if became_mutual {
                    c.trust_state = "mutual".to_string();
                }
                c.updated_at = ts.max(now);
                let _ = st.upsert_contact(&c);
                EchoEngine::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                if became_mutual {
                    if let Some(mut conv) = existing_conv {
                        conv.request_state = "accepted".to_string();
                        if c.local_alias.is_empty() && !c.public_name.is_empty() {
                            conv.title = c.public_name.clone();
                        }
                        conv.last_time = ts.max(conv.last_time);
                        let _ = st.upsert_conversation(&conv);
                        EchoEngine::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            } else {
                let pending_avatar = EchoEngine::resolve_contact_avatar(
                    &st,
                    None,
                    &avatar,
                    avatar_data_b64.as_deref(),
                    now,
                );
                let pending_key = format!("pending_avatar_sha:{sender_pk}");
                if let Some(ref sha) = pending_avatar {
                    let _ = st.set_meta(&pending_key, sha);
                } else {
                    let _ = st.delete_meta(&pending_key);
                }
                if let Some(mut conv) = existing_conv {
                    if conv.request_state == "pending_in" {
                        if !display_name.trim().is_empty() {
                            conv.title = display_name.trim().to_string();
                        }
                        if conv.peer_email.is_none() {
                            conv.peer_email = email_claim;
                        }
                        conv.last_message = "请求添加你为好友".to_string();
                        if conv.unread_count < 1 {
                            conv.unread_count = 1;
                        }
                        conv.last_time = ts.max(conv.last_time);
                        let _ = st.upsert_conversation(&conv);
                        EchoEngine::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                } else {
                    let title = if display_name.trim().is_empty() {
                        format!("{}…", &sender_pk[..8.min(sender_pk.len())])
                    } else {
                        display_name.trim().to_string()
                    };
                    let conv = Conversation {
                        peer_pubkey: Some(sender_pk.to_string()),
                        peer_email: email_claim,
                        last_message: "请求添加你为好友".to_string(),
                        last_time: ts.max(now),
                        unread_count: 1,
                        ..Conversation::empty(
                            conv_id.clone(),
                            ConversationKind::Direct,
                            title,
                            "pending_in".to_string(),
                        )
                    };
                    let _ = st.upsert_conversation(&conv);
                    EchoEngine::push_event(
                        events,
                        CoreEvent::ConversationUpdated { conversation: conv },
                    );
                }
            }
        }
        SocialControl::FriendAccept {
            is_bot,
            display_name,
            email_claim,
            avatar,
            avatar_data_b64,
            ts,
        } => {
            if let Some(mut c) = st.find_contact_by_pubkey(sender_pk).ok().flatten() {
                // 仅允许已发出好友邀请（或已是双向好友）的联系人确认互信，防止任意本地备注单方面升格 mutual
                if c.trust_state != "invited" && c.trust_state != "mutual" {
                    return;
                }
                if c.profile_version == 0 {
                    EchoEngine::apply_contact_avatar(
                        &st,
                        &mut c,
                        &avatar,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                }
                c.trust_state = "mutual".to_string();
                c.is_bot |= is_bot;
                if c.profile_version == 0 && !display_name.trim().is_empty() {
                    c.public_name = display_name.trim().to_string();
                }
                if let Some(ref raw_em) = email_claim {
                    let cleaned = crate::email::sanitize_email_address(raw_em, None).to_lowercase();
                    if crate::email::parse_mailbox(&cleaned, None, "好友邮箱").is_ok() {
                        if c.email
                            .as_deref()
                            .is_some_and(|existing| existing.eq_ignore_ascii_case(&cleaned))
                        {
                            c.email_verified = true;
                        } else if c.email.is_none() {
                            let taken = st
                                .find_contact_by_email(&cleaned)
                                .ok()
                                .flatten()
                                .is_some_and(|other| other.id != c.id);
                            if !taken {
                                c.email = Some(cleaned);
                                // 对方单方面声明的新邮箱未经过邮件通道确认，保持未验证状态
                                c.email_verified = false;
                            }
                        }
                    }
                }
                c.updated_at = ts.max(now);
                let _ = st.upsert_contact(&c);
                EchoEngine::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                // 仅当用户未手改本地备注时，同步刷新会话标题
                if c.local_alias.is_empty() && !c.public_name.is_empty() {
                    if let Some(mut conv) = st.get_conversation(&c.id).ok().flatten() {
                        conv.title = c.public_name.clone();
                        let _ = st.upsert_conversation(&conv);
                        EchoEngine::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
        }
        SocialControl::ProfileUpdate {
            version,
            display_name,
            avatar,
            avatar_data_b64,
            is_bot,
            ts,
            sig_hex,
        } => {
            if !verify_profile_update(
                sender_pk,
                version,
                &display_name,
                avatar.sha256.as_deref(),
                ts,
                &sig_hex,
            ) {
                return;
            }
            let existing = st.display_contact(sender_pk).ok().flatten();
            if let Some(mut c) = existing.or_else(|| {
                if is_bot && version > 0 {
                    st.group_bot_contact(sender_pk)
                } else {
                    None
                }
            }) {
                let newer_version = version > c.profile_version;
                if version == c.profile_version && version > 0 {
                    // Bot 等资料未改变时可复用版本，历史回放不能延长新鲜度。
                    let _ = st.confirm_profile(sender_pk, ts, now);
                }
                if !newer_version && !(is_bot && !c.is_bot) {
                    return; // 拒绝旧版本资料回滚（但允许补录 Bot 标识）
                }
                if is_bot {
                    c.is_bot = true;
                }
                if newer_version {
                    c.profile_version = version;
                    if !display_name.trim().is_empty() {
                        c.public_name = display_name.trim().to_string();
                    }
                    EchoEngine::apply_contact_avatar(
                        &st,
                        &mut c,
                        &avatar,
                        avatar_data_b64.as_deref(),
                        now,
                    );
                }
                c.updated_at = ts.max(now);
                if c.trust_state == "group_bot" && !c.public_name.is_empty() {
                    c.name = c.public_name.clone();
                }
                if st.save_display_contact(&c).is_err() {
                    return;
                }
                if newer_version {
                    let _ = st.confirm_profile(sender_pk, ts, now);
                }
                EchoEngine::push_event(events, CoreEvent::ContactUpdated { contact: c.clone() });
                if newer_version && c.local_alias.is_empty() && !c.public_name.is_empty() {
                    if let Some(mut conv) = st.get_conversation(&c.id).ok().flatten() {
                        conv.title = c.public_name.clone();
                        let _ = st.upsert_conversation(&conv);
                        EchoEngine::push_event(
                            events,
                            CoreEvent::ConversationUpdated { conversation: conv },
                        );
                    }
                }
            }
        }
        SocialControl::ProfileRequest { .. }
        | SocialControl::AvatarRequest { .. }
        | SocialControl::AvatarChunk { .. }
        | SocialControl::MediaFetch { .. } => {}
        SocialControl::AvatarResponse {
            sha256,
            avatar_mime,
            avatar_size,
            avatar_data_b64,
            group_id,
            ts,
        } => {
            if let Some(gid) = group_id {
                if let Some(mut conv) = st.get_conversation(&format!("grp:{gid}")).ok().flatten() {
                    if conv.kind != ConversationKind::Group
                        || conv.group_owner.as_deref() != Some(sender_pk)
                        || conv.request_state != "accepted"
                        || conv.left_or_removed
                        || conv.avatar_sha256.as_deref() != Some(sha256.as_str())
                    {
                        return;
                    }
                    let old_avatar = EchoEngine::apply_group_avatar(
                        &st,
                        &mut conv,
                        &AvatarMeta {
                            sha256: Some(sha256),
                            mime: Some(avatar_mime),
                            size: Some(avatar_size),
                        },
                        Some(avatar_data_b64.as_str()),
                        ts.max(now),
                    );
                    if conv.avatar_path.is_none() {
                        return;
                    }
                    let _ = st.upsert_conversation(&conv);
                    EchoEngine::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
                    EchoEngine::push_event(
                        events,
                        CoreEvent::ConversationUpdated { conversation: conv },
                    );
                }
                return;
            }
            if let Some(mut c) = st.display_contact(sender_pk).ok().flatten() {
                if !matches!(c.trust_state.as_str(), "mutual" | "group_bot")
                    || c.avatar_sha256.as_deref() != Some(sha256.as_str())
                {
                    return;
                }
                EchoEngine::apply_contact_avatar(
                    &st,
                    &mut c,
                    &AvatarMeta {
                        sha256: Some(sha256),
                        mime: Some(avatar_mime),
                        size: Some(avatar_size),
                    },
                    Some(avatar_data_b64.as_str()),
                    ts.max(now),
                );
                if c.avatar_path.is_none() || st.save_display_contact(&c).is_err() {
                    return;
                }
                EchoEngine::push_event(events, CoreEvent::ContactUpdated { contact: c });
            }
        }
        SocialControl::GroupInvite {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            avatar,
            avatar_data_b64,
            permissions,
            ts,
            sig_hex,
        } => {
            if !verify_group_state_sig_full(
                sender_pk,
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                false,
                avatar.sha256.as_deref(),
                permissions.as_ref(),
                false,
                ts,
                &sig_hex,
            ) {
                return;
            }
            if !valid_group_state_members(&owner_pubkey, &members, false) {
                return;
            }
            if !members.iter().any(|m| m == my_pk) {
                return;
            }
            let conv_id = format!("grp:{group_id}");
            let existing = st.get_conversation(&conv_id).ok().flatten();
            if let Some(ref ex) = existing {
                if ex
                    .group_owner
                    .as_deref()
                    .is_some_and(|owner| owner != owner_pubkey.as_str())
                {
                    return;
                }
                if version <= ex.group_version {
                    return;
                }
            }
            let (req_state, unread_count, last_message, left_or_removed) = match existing.as_ref() {
                Some(c) if c.left_or_removed || c.request_state == "rejected" => (
                    "pending_in".to_string(),
                    1,
                    "邀请你重新加入加密小群".to_string(),
                    false,
                ),
                Some(c) => (
                    c.request_state.clone(),
                    c.unread_count,
                    c.last_message.clone(),
                    c.left_or_removed,
                ),
                None => (
                    "pending_in".to_string(),
                    1,
                    "邀请你加入加密小群".to_string(),
                    false,
                ),
            };
            let mut perms = permissions.unwrap_or_default();
            perms.sanitize(&owner_pubkey, &members, now);
            let mut conv = Conversation {
                id: conv_id,
                kind: ConversationKind::Group,
                title,
                peer_pubkey: None,
                peer_email: None,
                members,
                last_message,
                last_time: ts.max(now),
                unread_count,
                preferred_route: existing
                    .as_ref()
                    .map(|c| c.preferred_route)
                    .unwrap_or(RoutePreference::Auto),
                request_state: req_state,
                group_owner: Some(owner_pubkey),
                group_version: version,
                left_or_removed,
                muted: existing.as_ref().map(|c| c.muted).unwrap_or(false),
                avatar_sha256: existing.as_ref().and_then(|c| c.avatar_sha256.clone()),
                avatar_path: existing.as_ref().and_then(|c| c.avatar_path.clone()),
                pinned: existing.as_ref().map(|c| c.pinned).unwrap_or(false),
                archived: existing.as_ref().map(|c| c.archived).unwrap_or(false),
                unread_mentions: existing.as_ref().map(|c| c.unread_mentions).unwrap_or(0),
                group_permissions: perms,
            };
            let old_avatar = EchoEngine::apply_group_avatar(
                &st,
                &mut conv,
                &avatar,
                avatar_data_b64.as_deref(),
                now,
            );
            let _ = st.upsert_conversation(&conv);
            EchoEngine::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
            EchoEngine::push_event(
                events,
                CoreEvent::ConversationUpdated { conversation: conv },
            );
        }
        SocialControl::GroupUpdate {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            disbanded,
            avatar,
            avatar_data_b64,
            permissions,
            ts,
            sig_hex,
        } => {
            if !valid_group_state_members(&owner_pubkey, &members, disbanded) {
                return;
            }
            let conv_id = format!("grp:{group_id}");
            let existing_conv = st.get_conversation(&conv_id).ok().flatten();
            let allow_transfer = !disbanded
                && existing_conv
                    .as_ref()
                    .and_then(|c| c.group_owner.as_deref())
                    .is_some_and(|cur_owner| cur_owner == sender_pk);
            if !verify_group_state_sig_full(
                sender_pk,
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                disbanded,
                avatar.sha256.as_deref(),
                permissions.as_ref(),
                allow_transfer,
                ts,
                &sig_hex,
            ) {
                return;
            }
            let Some(mut conv) = existing_conv else {
                if disbanded || !members.iter().any(|m| m == my_pk) {
                    return;
                }
                let mut perms = permissions.unwrap_or_default();
                perms.sanitize(&owner_pubkey, &members, now);
                let mut invited = Conversation {
                    members,
                    last_message: "邀请你加入加密小群".to_string(),
                    last_time: ts.max(now),
                    unread_count: 1,
                    group_owner: Some(owner_pubkey),
                    group_version: version,
                    group_permissions: perms,
                    ..Conversation::empty(
                        conv_id,
                        ConversationKind::Group,
                        title,
                        "pending_in".to_string(),
                    )
                };
                let _ = EchoEngine::apply_group_avatar(
                    &st,
                    &mut invited,
                    &avatar,
                    avatar_data_b64.as_deref(),
                    now,
                );
                let _ = st.upsert_conversation(&invited);
                EchoEngine::push_event(
                    events,
                    CoreEvent::ConversationUpdated {
                        conversation: invited,
                    },
                );
                return;
            };
            // 严格权限与版本校验：必须由当前群主签名（支持其签发转让给新群主）且版本严格递增
            if conv.group_owner.as_deref() != Some(sender_pk) {
                return;
            }
            if version <= conv.group_version {
                return;
            }
            let was_removed = conv.left_or_removed;
            let owner_changed = conv.group_owner.as_deref() != Some(owner_pubkey.as_str());
            conv.title = title;
            conv.group_version = version;
            let still_member = !disbanded && members.iter().any(|m| m == my_pk);
            conv.members = if disbanded { Vec::new() } else { members };
            if !disbanded {
                conv.group_owner = Some(owner_pubkey.clone());
                let mut perms = permissions.unwrap_or_default();
                perms.sanitize(&owner_pubkey, &conv.members, now);
                conv.group_permissions = perms;
            } else {
                conv.group_permissions = crate::models::GroupPermissions::default();
            }
            if disbanded {
                conv.left_or_removed = true;
                conv.last_message = "群主已解散该群".to_string();
            } else if !still_member {
                conv.left_or_removed = true;
                conv.last_message = "你已被群主移出该群".to_string();
            } else if was_removed {
                // 用户曾主动退群或被移出：重新拉回必须进入待确认邀请，不得静默恢复已接受状态
                conv.left_or_removed = false;
                conv.request_state = "pending_in".to_string();
                conv.unread_count = conv.unread_count.max(1);
                conv.last_message = "邀请你重新加入加密小群".to_string();
            } else {
                conv.left_or_removed = false;
                if owner_changed && owner_pubkey == my_pk {
                    conv.last_message = "你已成为新群主".to_string();
                }
            }
            conv.last_time = ts.max(conv.last_time);
            let old_avatar = EchoEngine::apply_group_avatar(
                &st,
                &mut conv,
                &avatar,
                avatar_data_b64.as_deref(),
                now,
            );
            let _ = st.upsert_conversation(&conv);
            EchoEngine::release_avatar_pin_if_unused(&st, old_avatar.as_deref(), None, now);
            if conv.left_or_removed {
                EchoEngine::release_avatar_pin_if_unused(
                    &st,
                    conv.avatar_sha256.as_deref(),
                    Some(&conv.id),
                    now,
                );
            }
            EchoEngine::push_event(
                events,
                CoreEvent::ConversationUpdated { conversation: conv },
            );
        }
        SocialControl::GroupLeave {
            group_id,
            member_pubkey,
            ts,
        } => {
            if member_pubkey != sender_pk {
                return;
            }
            let conv_id = format!("grp:{group_id}");
            if let Some(mut conv) = st.get_conversation(&conv_id).ok().flatten() {
                if conv.group_owner.as_deref() == Some(member_pubkey.as_str()) {
                    return;
                }
                if !conv.members.iter().any(|m| m == &member_pubkey) {
                    return;
                }
                conv.members.retain(|m| m != &member_pubkey);
                if let Some(ref owner) = conv.group_owner {
                    conv.group_permissions.sanitize(owner, &conv.members, now);
                }
                conv.last_time = ts.max(conv.last_time);
                let _ = st.upsert_conversation(&conv);
                EchoEngine::push_event(
                    events,
                    CoreEvent::ConversationUpdated { conversation: conv },
                );
            }
        }
        SocialControl::MessageEdit {
            group_id,
            message_id,
            new_body,
            edited_at,
            ..
        } => {
            let conv_id = match group_id.as_deref() {
                Some(gid) if !gid.is_empty() => format!("grp:{gid}"),
                _ => format!("dm:{sender_pk}"),
            };
            let allowed = st
                .get_conversation(&conv_id)
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.request_state == "accepted"
                        && !c.left_or_removed
                        && (c.kind == ConversationKind::Direct
                            || (c.members.iter().any(|m| m == sender_pk)
                                && c.can_send_group_message(sender_pk, false, now).is_ok()))
                });
            if !allowed {
                return;
            }
            if let Ok(Some(msg)) = st.message_by_id(&message_id) {
                if msg.conversation_id != conv_id {
                    return;
                }
            } else {
                return;
            }
            if let Ok(Some(message)) = st.edit_message(&message_id, sender_pk, &new_body, edited_at)
            {
                EchoEngine::push_event(events, CoreEvent::MessageUpdated { message });
                if let Ok(Some(conversation)) = st.get_conversation(&conv_id) {
                    EchoEngine::push_event(events, CoreEvent::ConversationUpdated { conversation });
                }
            }
        }
        SocialControl::MessageRecall {
            group_id,
            message_id,
            ..
        } => {
            let conv_id = match group_id.as_deref() {
                Some(gid) if !gid.is_empty() => format!("grp:{gid}"),
                _ => format!("dm:{sender_pk}"),
            };
            let allowed = st
                .get_conversation(&conv_id)
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.request_state == "accepted"
                        && !c.left_or_removed
                        && (c.kind == ConversationKind::Direct
                            || c.members.iter().any(|m| m == sender_pk))
                });
            if !allowed {
                return;
            }
            if let Ok(Some(msg)) = st.message_by_id(&message_id) {
                if msg.conversation_id != conv_id {
                    return;
                }
            } else {
                return;
            }
            if let Ok(Some(message)) = st.recall_message(&message_id, sender_pk) {
                EchoEngine::push_event(events, CoreEvent::MessageUpdated { message });
                if let Ok(Some(conversation)) = st.get_conversation(&conv_id) {
                    EchoEngine::push_event(events, CoreEvent::ConversationUpdated { conversation });
                }
            }
        }
        SocialControl::MessageReaction {
            group_id,
            message_id,
            emoji,
            remove,
            ..
        } => {
            let conv_id = match group_id.as_deref() {
                Some(gid) if !gid.is_empty() => format!("grp:{gid}"),
                _ => format!("dm:{sender_pk}"),
            };
            let allowed = st
                .get_conversation(&conv_id)
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.request_state == "accepted"
                        && !c.left_or_removed
                        && (c.kind == ConversationKind::Direct
                            || c.members.iter().any(|m| m == sender_pk))
                });
            if !allowed {
                return;
            }
            if let Ok(Some(message)) =
                st.toggle_message_reaction(&message_id, &conv_id, sender_pk, &emoji, remove)
            {
                EchoEngine::push_event(events, CoreEvent::MessageUpdated { message });
            }
        }
        SocialControl::ReadReceipt {
            up_to_ts, up_to_id, ..
        } => {
            if sender_pk == my_pk || !st.has_mutual_chat(sender_pk).unwrap_or(false) {
                return;
            }
            let conv_id = format!("dm:{sender_pk}");
            if let Ok(updated_list) = st.mark_peer_read_up_to(&conv_id, my_pk, up_to_ts, &up_to_id)
            {
                for message in updated_list {
                    EchoEngine::push_event(events, CoreEvent::MessageUpdated { message });
                }
            }
        }
        SocialControl::Typing { group_id, ts, .. } => {
            // 仅处理 ±120s 内的实时输入态，避免历史回溯触发幽灵"正在输入"
            if ts < now.saturating_sub(120) || ts > now.saturating_add(120) {
                return;
            }
            let conv_id = match group_id.as_deref() {
                Some(gid) if !gid.is_empty() => format!("grp:{gid}"),
                _ => format!("dm:{sender_pk}"),
            };
            let allowed = st
                .get_conversation(&conv_id)
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.request_state == "accepted"
                        && !c.left_or_removed
                        && (c.kind == ConversationKind::Direct
                            || (c.members.iter().any(|m| m == sender_pk)
                                && c.can_send_group_message(sender_pk, false, now).is_ok()))
                });
            if !allowed {
                return;
            }
            EchoEngine::push_event(
                events,
                CoreEvent::PeerTyping {
                    conversation_id: conv_id,
                    peer_pubkey: sender_pk.to_string(),
                    ts,
                },
            );
        }
    }
}
