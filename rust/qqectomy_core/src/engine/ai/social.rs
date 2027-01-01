//! 托管 Bot 的公开资料、头像分片与签名群成员同步。
use super::*;

fn send_bot_profile(
    pool: &Mutex<Option<NostrPool>>,
    kp: &EchoKeyPair,
    bot: &HostedBotRecord,
    peers: &[String],
    now: i64,
) -> bool {
    if peers.is_empty() {
        return true;
    }
    let Ok(profile) = sign_bot_profile_update_with_avatar(
        kp,
        bot.profile_version.max(1),
        bot.name.clone(),
        bot.avatar_meta(),
        None,
        now,
    ) else {
        return false;
    };
    let Ok(js) = serde_json::to_string(&profile) else {
        return false;
    };
    let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
    // NIP-17 内层会列出全部收件人，逐人封装以免暴露其他好友和群的成员。
    let mut queued = true;
    for peer in peers {
        queued &= delivery::publish_control(pool, kp, std::slice::from_ref(peer), &content);
    }
    queued
}

fn bot_peers(st: &Storage, bot: &str) -> Vec<String> {
    st.get_meta(&format!("bot_peers:{bot}"))
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_bot_social_control(
    hosted_bots: &Arc<Mutex<HostedBotsState>>,
    storage: &Arc<Mutex<Storage>>,
    expected_media: &Path,
    pool: &Arc<Mutex<Option<NostrPool>>>,
    bot: &HostedBotRecord,
    bot_kp: &EchoKeyPair,
    owner_pk: &str,
    sender_pk: &str,
    ctrl: SocialControl,
    now: i64,
) {
    let blocked = {
        let st = storage.guard();
        st.media_dir() != expected_media
            || st.is_blocked_sender(Some(sender_pk), None).unwrap_or(true)
    };
    if blocked {
        return;
    }

    let allow = |kind, ts| {
        (now.saturating_sub(86_400)..=now.saturating_add(300)).contains(&ts)
            && hosted_bots
                .guard()
                .allow_social_reply(&bot.pubkey_hex, sender_pk, kind, now)
    };
    match ctrl {
        SocialControl::FriendInvite { ts, .. } => {
            if !allow("invite", ts) {
                return;
            }
            {
                let st = storage.guard();
                if st.media_dir() != expected_media {
                    return;
                }
                let mut peers = bot_peers(&st, &bot.pubkey_hex);
                peers.retain(|pk| pk != sender_pk);
                peers.insert(0, sender_pk.to_owned());
                peers.truncate(256);
                if let Ok(raw) = serde_json::to_string(&peers) {
                    let _ = st.set_meta(&format!("bot_peers:{}", bot.pubkey_hex), &raw);
                }
            }
            let accept = SocialControl::FriendAccept {
                is_bot: true,
                display_name: bot.name.clone(),
                email_claim: None,
                avatar: bot.avatar_meta(),
                avatar_data_b64: None,
                ts: now,
            };
            if let Ok(js) = serde_json::to_string(&accept) {
                let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                let _ = delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
            }
            send_bot_profile(pool, bot_kp, bot, &[sender_pk.to_owned()], now);
        }
        SocialControl::ProfileRequest { ts } => {
            if allow("profile", ts) {
                send_bot_profile(pool, bot_kp, bot, &[sender_pk.to_owned()], now);
            }
        }
        SocialControl::AvatarRequest {
            sha256,
            group_id: None,
            ts,
        } => {
            if !valid_avatar_sha256(&sha256) || !allow("avatar", ts) {
                return;
            }
            if bot.avatar_sha256.as_deref() != Some(sha256.as_str()) {
                send_bot_profile(pool, bot_kp, bot, &[sender_pk.to_owned()], now);
                return;
            }
            let avatar_path = {
                let st = storage.guard();
                if st.media_dir() != expected_media {
                    return;
                }
                st.find_media_by_sha256(&sha256).ok().flatten()
            };
            let Some(path) = avatar_path else {
                return;
            };
            let Ok(meta) = std::fs::metadata(&path) else {
                return;
            };
            if meta.len() > AVATAR_MAX_BYTES as u64 {
                return;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                return;
            };
            if validate_avatar_png(&bytes).is_err() || sha256_hex(&bytes) != sha256 {
                return;
            }
            // 按 3072B 分片回传 Bot 头像，复用对端现有 avatar::Inbox 重组与验签链路
            for (index, part) in bytes.chunks(3072).enumerate() {
                let chunk = SocialControl::AvatarChunk {
                    sha256: sha256.clone(),
                    group_id: None,
                    size: bytes.len(),
                    index,
                    data: B64.encode(part),
                };
                if let Ok(js) = serde_json::to_string(&chunk) {
                    let content = format!("{SOCIAL_CTRL_PREFIX}{js}");
                    let _ =
                        delivery::publish_control(pool, bot_kp, &[sender_pk.to_owned()], &content);
                }
            }
        }
        packet @ (SocialControl::GroupInvite { .. } | SocialControl::GroupUpdate { .. }) => {
            let disbanded = matches!(
                &packet,
                SocialControl::GroupUpdate {
                    disbanded: true,
                    ..
                }
            );
            let (SocialControl::GroupInvite {
                group_id,
                title,
                owner_pubkey,
                members,
                version,
                avatar,
                ts,
                sig_hex,
                ..
            }
            | SocialControl::GroupUpdate {
                group_id,
                title,
                owner_pubkey,
                members,
                version,
                avatar,
                ts,
                sig_hex,
                ..
            }) = packet
            else {
                return;
            };
            if bot.access_mode == "owner_only" && sender_pk != owner_pk {
                return;
            }
            if !verify_group_state_sig_with_avatar(
                sender_pk,
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                disbanded,
                avatar.sha256.as_deref(),
                ts,
                &sig_hex,
            ) || !valid_group_state_members(&owner_pubkey, &members, disbanded)
            {
                return;
            }
            {
                let st = storage.guard();
                if st.media_dir() != expected_media
                    || st
                        .get_conversation(&format!("grp:{group_id}"))
                        .ok()
                        .flatten()
                        .and_then(|c| c.group_owner)
                        .is_some_and(|owner| owner != owner_pubkey)
                {
                    return;
                }
            }
            let peers = {
                let mut state = hosted_bots.guard();
                let key = (bot.pubkey_hex.clone(), group_id);
                if state.owner_pk != owner_pk
                    || state
                        .groups
                        .get(&key)
                        .is_some_and(|old| old.owner != owner_pubkey || old.version >= version)
                    || (!state.groups.contains_key(&key) && state.groups.len() >= BOT_GROUPS_CAP)
                {
                    return;
                }
                let removed = disbanded || !members.contains(&bot.pubkey_hex);
                let peers: Vec<_> = members
                    .iter()
                    .filter(|pk| **pk != bot.pubkey_hex && valid_avatar_sha256(pk))
                    .cloned()
                    .collect();
                state.groups.insert(
                    key,
                    BotGroupState {
                        owner: owner_pubkey,
                        title,
                        members,
                        version,
                        disbanded: removed,
                    },
                );
                if removed
                    || !fresh_trigger(ts, now)
                    || !state.allow_social_reply(&bot.pubkey_hex, sender_pk, "group", now)
                {
                    return;
                }
                peers
            };
            let peers = {
                let st = storage.guard();
                if st.media_dir() != expected_media {
                    return;
                }
                peers
                    .into_iter()
                    .filter(|pk| !st.is_blocked_sender(Some(pk), None).unwrap_or(true))
                    .collect::<Vec<_>>()
            };
            send_bot_profile(pool, bot_kp, bot, &peers, now);
        }
        SocialControl::GroupLeave {
            group_id,
            member_pubkey,
            ..
        } => {
            if member_pubkey != sender_pk {
                return;
            }
            let mut state = hosted_bots.guard();
            if state.owner_pk != owner_pk {
                return;
            }
            if let Some(group) = state.groups.get_mut(&(bot.pubkey_hex.clone(), group_id)) {
                group.members.retain(|m| m != &member_pubkey);
            }
        }
        _ => {}
    }
}

// 旧群没有 Bot 资料，或上次改资料时中继离线。每个版本只在首次连通时补发一次。
pub(in crate::engine) fn sync_bot_profiles(
    hosted: &Mutex<HostedBotsState>,
    storage: &Mutex<Storage>,
    pool: &Mutex<Option<NostrPool>>,
    owner: &str,
    media: &Path,
    now: i64,
) {
    let bots: Vec<_> = {
        let state = hosted.guard();
        if state.owner_pk != owner {
            return;
        }
        state.bots.iter().filter(|b| b.enabled).cloned().collect()
    };
    for bot in bots {
        publish_to_peers(hosted, storage, pool, &bot, media, now, false);
    }
}

fn publish_to_peers(
    hosted: &Mutex<HostedBotsState>,
    storage: &Mutex<Storage>,
    pool: &Mutex<Option<NostrPool>>,
    bot: &HostedBotRecord,
    media: &Path,
    now: i64,
    force: bool,
) {
    let marker = format!("bot_profile_queued:{}", bot.pubkey_hex);
    let version = bot.profile_version.to_string();
    let mut peers: HashSet<String> = {
        let state = hosted.guard();
        if !state
            .find_bot(&bot.pubkey_hex)
            .is_some_and(|b| b.enabled && b.profile_version == bot.profile_version)
        {
            return;
        }
        state
            .groups
            .iter()
            .filter(|((pk, _), group)| pk == &bot.pubkey_hex && !group.disbanded)
            .flat_map(|(_, group)| group.members.iter().cloned())
            .collect()
    };
    {
        let st = storage.guard();
        if st.media_dir() != media
            || (!force && st.get_meta(&marker).ok().flatten().as_ref() == Some(&version))
        {
            return;
        }
        peers.extend(bot_peers(&st, &bot.pubkey_hex));
        for group in st.list_conversations().unwrap_or_default() {
            if group.kind == ConversationKind::Group
                && group.request_state == "accepted"
                && !group.left_or_removed
                && group.members.contains(&bot.pubkey_hex)
            {
                peers.extend(group.members);
            }
        }
        peers.retain(|pk| {
            pk != &bot.pubkey_hex
                && valid_avatar_sha256(pk)
                && !st.is_blocked_sender(Some(pk), None).unwrap_or(true)
        });
    }
    let Ok(kp) = bot.keypair() else { return };
    let targets: Vec<_> = peers.into_iter().collect();
    if send_bot_profile(pool, &kp, bot, &targets, now) {
        let st = storage.guard();
        if st.media_dir() == media {
            let _ = st.set_meta(&marker, &version);
        }
    }
}

impl EchoEngine {
    pub(super) fn broadcast_bot_profile_update(&self, bot: &HostedBotRecord, now: i64) {
        if !bot.enabled
            || !self
                .nostr_pool
                .guard()
                .as_ref()
                .is_some_and(|p| p.connected_count() > 0)
        {
            return;
        }
        let media = self.storage.guard().media_dir().to_path_buf();
        publish_to_peers(
            &self.hosted_bots,
            &self.storage,
            &self.nostr_pool,
            bot,
            &media,
            now,
            true,
        );
    }
}
