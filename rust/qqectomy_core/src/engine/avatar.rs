use super::{delivery, social_inbox, EchoEngine, EngineLock};
use crate::crypto::{sha256_hex, EchoKeyPair};
use crate::models::{Contact, Conversation, ConversationKind, CoreEvent};
use crate::nostr::{now_unix_secs, NostrPool};
use crate::p2p::P2pNode;
use crate::social::{
    sign_profile_update_with_avatar, valid_avatar_sha256, validate_avatar_png, AvatarMeta,
    SocialControl, AVATAR_MAX_BYTES, AVATAR_MIME_PNG, SOCIAL_CTRL_PREFIX,
};
use crate::storage::Storage;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) enum Channel {
    Direct(Arc<P2pNode>),
    Relay(Arc<Mutex<Option<NostrPool>>>),
}

impl Channel {
    fn accepts_request(&self, timestamp: i64) -> bool {
        let now = now_unix_secs();
        let max_age = match self {
            Self::Direct(_) => 300,
            Self::Relay(_) => 86_400,
        };
        timestamp >= now.saturating_sub(max_age) && timestamp <= now.saturating_add(300)
    }

    fn chunk_size(&self) -> usize {
        match self {
            Self::Direct(_) => 384,
            Self::Relay(_) => 3072,
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Target {
    account: String,
    peer: String,
    group: Option<String>,
    hash: String,
}

struct PartialAvatar {
    started: Instant,
    size: usize,
    parts: Vec<Option<Vec<u8>>>,
}

#[derive(Default)]
pub(super) struct Inbox {
    partial: HashMap<(Target, usize), PartialAvatar>,
    recent: HashMap<Target, (Instant, u8)>,
}

impl Inbox {
    pub(super) fn receive(
        &mut self,
        storage: &Arc<Mutex<Storage>>,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
        keys: &EchoKeyPair,
        peer: &str,
        control: SocialControl,
        channel: Channel,
    ) {
        let account = keys.pubkey_hex();
        let now = Instant::now();
        self.partial
            .retain(|_, item| now.duration_since(item.started) < Duration::from_secs(90));
        let control = match control {
            SocialControl::AvatarRequest {
                sha256,
                group_id: None,
                ts,
            } if channel.accepts_request(ts)
                && valid_avatar_sha256(&sha256)
                && current_hash(&storage.guard()).is_some_and(|current| current != sha256) =>
            {
                SocialControl::ProfileRequest { ts }
            }
            other => other,
        };
        let control = match control {
            SocialControl::ProfileRequest { ts } => {
                if !channel.accepts_request(ts) {
                    return;
                }
                let target = Target {
                    account,
                    peer: peer.to_owned(),
                    group: None,
                    hash: String::new(),
                };
                self.recent
                    .retain(|_, (last, _)| now.duration_since(*last) < Duration::from_secs(60));
                if self.recent.contains_key(&target) || self.recent.len() >= 256 {
                    return;
                }
                let replay_key = format!("profile_answered:{peer}");
                let Some(profile) = current_profile(&storage.guard(), keys, peer, &replay_key, ts)
                else {
                    return;
                };
                self.recent.insert(target, (now, 1));
                let Ok(json) = serde_json::to_string(&profile) else {
                    return;
                };
                let content = format!("{SOCIAL_CTRL_PREFIX}{json}");
                match channel {
                    Channel::Direct(node) => {
                        let chat = EchoEngine::p2p_social_chat(peer, &content);
                        let recipient = peer.to_owned();
                        tokio::spawn(async move {
                            let _ = node.send_text(recipient, chat).await;
                        });
                    }
                    Channel::Relay(pool) => {
                        let storage = storage.clone();
                        let media_dir = storage.guard().media_dir().to_owned();
                        delivery::publish_control_tracked(
                            &pool,
                            keys,
                            std::slice::from_ref(&peer.to_owned()),
                            &content,
                            move |result| {
                                if result.is_ok() {
                                    let store = storage.guard();
                                    if store.media_dir() == media_dir.as_path()
                                        && !answered(&store, &replay_key, ts)
                                    {
                                        let _ = store.set_meta(&replay_key, &ts.to_string());
                                    }
                                }
                            },
                        );
                    }
                }
                return;
            }
            SocialControl::AvatarRequest {
                sha256,
                group_id,
                ts,
            } => {
                if !channel.accepts_request(ts)
                    || !valid_avatar_sha256(&sha256)
                    || group_id.as_ref().is_some_and(|id| id.len() > 128)
                {
                    return;
                }
                let target = Target {
                    account: account.clone(),
                    peer: peer.to_owned(),
                    group: group_id,
                    hash: sha256,
                };
                self.recent
                    .retain(|_, (last, _)| now.duration_since(*last) < Duration::from_secs(60));
                if self.recent.len() >= 256
                    || self
                        .recent
                        .get(&target)
                        .is_some_and(|(last, _)| now.duration_since(*last) < Duration::from_secs(1))
                    || self
                        .recent
                        .iter()
                        .filter(|(key, _)| key.peer == peer)
                        .map(|(_, (_, count))| usize::from(*count))
                        .sum::<usize>()
                        >= 20
                {
                    return;
                }
                let replay_key = format!(
                    "avatar_answered:{peer}:{}",
                    target.group.as_deref().unwrap_or_default()
                );
                if matches!(&channel, Channel::Relay(_))
                    && answered(&storage.guard(), &replay_key, ts)
                {
                    return;
                }
                let store = storage.guard();
                let directory = store.media_dir().to_owned();
                let answer = EchoEngine::avatar_response_for_request(
                    &store,
                    &account,
                    peer,
                    &target.hash,
                    target.group.as_deref(),
                );
                drop(store);
                if let Some(SocialControl::AvatarResponse {
                    avatar_data_b64, ..
                }) = answer
                {
                    let Ok(bytes) = B64.decode(avatar_data_b64) else {
                        return;
                    };
                    let group = target.group.clone();
                    let count = self.recent.get(&target).map_or(1, |(_, count)| count + 1);
                    self.recent.insert(target, (now, count));
                    let storage = storage.clone();
                    send_chunks(
                        channel,
                        keys.clone(),
                        peer.to_owned(),
                        bytes,
                        group,
                        move || {
                            let store = storage.guard();
                            if store.media_dir() == directory.as_path()
                                && !answered(&store, &replay_key, ts)
                            {
                                let _ = store.set_meta(&replay_key, &ts.to_string());
                            }
                        },
                    );
                }
                return;
            }
            SocialControl::AvatarChunk {
                sha256,
                group_id,
                size,
                index,
                data,
            } => {
                let target = Target {
                    account: account.clone(),
                    peer: peer.to_owned(),
                    group: group_id,
                    hash: sha256,
                };
                if !valid_avatar_sha256(&target.hash)
                    || target.group.as_ref().is_some_and(|id| id.len() > 128)
                    || !expected(&storage.guard(), &target)
                {
                    return;
                }
                let Some(complete) = self.collect(target, size, index, &data, channel.chunk_size())
                else {
                    return;
                };
                complete
            }
            other => other,
        };
        social_inbox::handle_social_control(storage, events, &account, peer, control);
    }

    fn collect(
        &mut self,
        target: Target,
        size: usize,
        index: usize,
        data: &str,
        width: usize,
    ) -> Option<SocialControl> {
        if size == 0
            || size > AVATAR_MAX_BYTES
            || index >= size.div_ceil(width)
            || data.len() > width.div_ceil(3) * 4
        {
            return None;
        }
        let bytes = B64.decode(data).ok()?;
        if bytes.len() != width.min(size - index * width) {
            return None;
        }
        let key = (target.clone(), size);
        if !self.partial.contains_key(&key) {
            if self.partial.len() >= 32 {
                return None;
            }
            self.partial.insert(
                key.clone(),
                PartialAvatar {
                    started: Instant::now(),
                    size,
                    parts: vec![None; size.div_ceil(width)],
                },
            );
        }
        let item = self.partial.get_mut(&key)?;
        if item.size != size || item.parts.len() != size.div_ceil(width) {
            return None;
        }
        item.parts[index] = Some(bytes);
        if item.parts.iter().any(Option::is_none) {
            return None;
        }
        let complete = self.partial.remove(&key)?;
        self.partial.retain(|(t, _), _| t != &target);
        let bytes: Vec<u8> = complete.parts.into_iter().flatten().flatten().collect();
        if sha256_hex(&bytes) != target.hash || validate_avatar_png(&bytes).is_err() {
            return None;
        }
        Some(SocialControl::AvatarResponse {
            sha256: target.hash,
            avatar_mime: AVATAR_MIME_PNG.to_owned(),
            avatar_size: size as u64,
            avatar_data_b64: B64.encode(bytes),
            group_id: target.group,
            ts: now_unix_secs(),
        })
    }
}

pub(super) fn next_profile_version(storage: &Storage) -> Result<i64, String> {
    let previous = storage
        .get_meta("profile_version")
        .map_err(|err| err.to_string())?
        .and_then(|raw| raw.parse::<i64>().ok())
        .unwrap_or_default();
    let next = previous.saturating_add(1).max(now_unix_secs());
    storage
        .set_meta("profile_version", &next.to_string())
        .map_err(|err| err.to_string())?;
    Ok(next)
}

fn answered(storage: &Storage, key: &str, ts: i64) -> bool {
    storage
        .get_meta(key)
        .ok()
        .flatten()
        .and_then(|value| value.parse::<i64>().ok())
        .is_some_and(|last| last >= ts)
}

fn current_hash(storage: &Storage) -> Option<String> {
    match storage.get_meta("avatar_sha256").ok()? {
        Some(hash) if valid_avatar_sha256(&hash) => Some(hash),
        None if storage.get_meta("avatar_cleared").ok()?.as_deref() == Some("1") => {
            Some(String::new())
        }
        _ => None,
    }
}

fn current_profile(
    storage: &Storage,
    keys: &EchoKeyPair,
    peer: &str,
    replay_key: &str,
    ts: i64,
) -> Option<SocialControl> {
    if answered(storage, replay_key, ts) {
        return None;
    }
    let contact = storage.find_contact_by_pubkey(peer).ok()??;
    if contact.trust_state != "mutual" || storage.is_blocked_sender(Some(peer), None).ok()? {
        return None;
    }
    let hash = current_hash(storage);
    let has_avatar = hash.as_deref().is_some_and(|h| !h.is_empty());
    let mime = has_avatar.then(|| AVATAR_MIME_PNG.to_owned());
    let avatar_size = if has_avatar {
        storage
            .get_meta("avatar_size")
            .ok()
            .flatten()
            .and_then(|raw| raw.parse().ok())
    } else {
        None
    };
    sign_profile_update_with_avatar(
        keys,
        next_profile_version(storage).ok()?,
        storage.get_meta("display_name").ok()?.unwrap_or_default(),
        hash,
        mime,
        avatar_size,
        None,
        now_unix_secs(),
    )
    .ok()
}

fn expected(storage: &Storage, target: &Target) -> bool {
    if storage
        .is_blocked_sender(Some(&target.peer), None)
        .unwrap_or(true)
    {
        return false;
    }
    match &target.group {
        Some(group) => storage
            .get_conversation(&format!("grp:{group}"))
            .ok()
            .flatten()
            .is_some_and(|conv| {
                conv.request_state == "accepted"
                    && !conv.left_or_removed
                    && conv.group_owner.as_deref() == Some(target.peer.as_str())
                    && conv.avatar_sha256.as_ref() == Some(&target.hash)
                    && conv.avatar_path.is_none()
            }),
        None => storage
            .display_contact(&target.peer)
            .ok()
            .flatten()
            .is_some_and(|contact| {
                matches!(contact.trust_state.as_str(), "mutual" | "group_bot")
                    && contact.avatar_sha256.as_ref() == Some(&target.hash)
                    && contact.avatar_path.is_none()
            }),
    }
}

fn send_chunks(
    channel: Channel,
    keys: EchoKeyPair,
    peer: String,
    bytes: Vec<u8>,
    group: Option<String>,
    on_relay_queued: impl FnOnce() + Send + 'static,
) {
    tokio::spawn(async move {
        let hash = sha256_hex(&bytes);
        for (index, part) in bytes.chunks(channel.chunk_size()).enumerate() {
            let chunk = SocialControl::AvatarChunk {
                sha256: hash.clone(),
                group_id: group.clone(),
                size: bytes.len(),
                index,
                data: B64.encode(part),
            };
            let Ok(json) = serde_json::to_string(&chunk) else {
                return;
            };
            let content = format!("{SOCIAL_CTRL_PREFIX}{json}");
            match &channel {
                Channel::Direct(node) => {
                    let chat = EchoEngine::p2p_social_chat(&peer, &content);
                    if node.send_text(peer.clone(), chat.clone()).await.is_err()
                        && node.send_text(peer.clone(), chat).await.is_err()
                    {
                        return;
                    }
                }
                Channel::Relay(pool) => {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    delivery::publish_control_tracked(
                        pool,
                        &keys,
                        std::slice::from_ref(&peer),
                        &content,
                        move |result| {
                            let _ = tx.send(result.is_ok());
                        },
                    );
                    if !matches!(
                        tokio::time::timeout(Duration::from_secs(35), rx).await,
                        Ok(Ok(true))
                    ) {
                        return;
                    }
                }
            }
        }
        if matches!(channel, Channel::Relay(_)) {
            on_relay_queued();
        }
    });
}

impl EchoEngine {
    pub(super) fn own_avatar_metadata(&self) -> AvatarMeta {
        let storage = self.storage.guard();
        let hash = storage
            .get_meta("avatar_sha256")
            .ok()
            .flatten()
            .filter(|hash| valid_avatar_sha256(hash));
        let mime = hash.as_ref().map(|_| AVATAR_MIME_PNG.to_owned());
        let size = hash
            .as_ref()
            .and_then(|_| storage.get_meta("avatar_size").ok().flatten())
            .and_then(|raw| raw.parse().ok());
        AvatarMeta {
            sha256: hash,
            mime,
            size,
        }
    }

    pub(super) fn broadcast_profile_update(
        &self,
        kp: &EchoKeyPair,
        version: i64,
        display_name: String,
        avatar: AvatarMeta,
    ) {
        let targets: Vec<String> = self
            .storage
            .guard()
            .list_contacts()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.trust_state != "blocked")
            .filter_map(|c| c.pubkey_hex)
            .collect();
        if let Ok(ctrl) = sign_profile_update_with_avatar(
            kp,
            version,
            display_name,
            avatar.sha256,
            avatar.mime,
            avatar.size,
            None,
            now_unix_secs(),
        ) {
            self.send_social_control(&targets, &ctrl);
        }
    }

    /// 校验并落盘对方头像；校验失败保留旧头像或首字占位，不阻断资料文本更新。
    pub(super) fn resolve_contact_avatar(
        storage: &Storage,
        current: Option<&str>,
        avatar: &AvatarMeta,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let avatar_size = avatar.size;
        let avatar_mime = avatar.mime.as_deref();
        let Some(raw_sha) = avatar.sha256.as_deref() else {
            return current.map(str::to_string);
        };
        let sha = raw_sha.trim();
        if sha.is_empty() {
            return None;
        }
        if !valid_avatar_sha256(sha) {
            return current.map(str::to_string);
        }
        if avatar_mime.is_some_and(|mime| mime != AVATAR_MIME_PNG) {
            return current.map(str::to_string);
        }
        if avatar_size.is_some_and(|size| size == 0 || size > AVATAR_MAX_BYTES as u64) {
            return current.map(str::to_string);
        }
        let max_b64_len = AVATAR_MAX_BYTES.div_ceil(3) * 4;
        if avatar_data_b64.is_some_and(|raw| raw.len() > max_b64_len) {
            return current.map(str::to_string);
        }
        let mut usable = storage
            .find_media_by_sha256(sha)
            .ok()
            .flatten()
            .and_then(|path| fs::read(path).ok())
            .is_some_and(|bytes| {
                sha256_hex(&bytes).as_str() == sha && validate_avatar_png(&bytes).is_ok()
            });
        if let Some(raw_data) = avatar_data_b64 {
            if let Ok(bytes) = B64.decode(raw_data) {
                let size_ok = avatar_size
                    .map(|size| size as usize == bytes.len())
                    .unwrap_or(true);
                if size_ok
                    && sha256_hex(&bytes).as_str() == sha
                    && validate_avatar_png(&bytes).is_ok()
                    && storage.store_media_blob("avatar.png", &bytes, now).is_ok()
                {
                    usable = true;
                }
            }
        }
        if usable {
            let _ = storage.touch_media_blob(sha, now);
            Some(sha.to_string())
        } else if avatar_data_b64.is_none() {
            // 签名资料已声明新哈希但未携带字节时保留目标哈希，供 UI 通过 P2P 按需拉取。
            Some(sha.to_string())
        } else {
            current.map(str::to_string)
        }
    }

    pub(super) fn apply_contact_avatar(
        storage: &Storage,
        contact: &mut Contact,
        avatar: &AvatarMeta,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) {
        contact.avatar_sha256 = Self::resolve_contact_avatar(
            storage,
            contact.avatar_sha256.as_deref(),
            avatar,
            avatar_data_b64,
            now,
        );
        contact.avatar_path = storage.avatar_path(contact.avatar_sha256.as_deref());
    }

    pub(super) fn apply_group_avatar(
        storage: &Storage,
        conv: &mut Conversation,
        avatar: &AvatarMeta,
        avatar_data_b64: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let old_sha = conv.avatar_sha256.clone();
        conv.avatar_sha256 = Self::resolve_contact_avatar(
            storage,
            conv.avatar_sha256.as_deref(),
            avatar,
            avatar_data_b64,
            now,
        );
        conv.avatar_path = storage.avatar_path(conv.avatar_sha256.as_deref());
        // 仅已接受且仍有效的群固定头像；陌生群邀请的头像不固定，避免被恶意邀请占满缓存
        if conv.request_state == "accepted" && !conv.left_or_removed {
            if let Some(ref sha) = conv.avatar_sha256 {
                if conv.avatar_path.is_some() {
                    let _ = storage.set_media_pinned(sha, true, now);
                }
            }
        }
        old_sha
    }

    pub(super) fn release_avatar_pin_if_unused(
        storage: &Storage,
        sha256: Option<&str>,
        exclude_conversation_id: Option<&str>,
        now: i64,
    ) {
        let Some(sha) = sha256.filter(|sha| valid_avatar_sha256(sha)) else {
            return;
        };
        let own_refs = storage
            .get_meta("avatar_sha256")
            .ok()
            .flatten()
            .is_some_and(|own| own == sha);
        let contact_refs = storage
            .list_contacts()
            .unwrap_or_default()
            .into_iter()
            .any(|c| c.trust_state == "mutual" && c.avatar_sha256.as_deref() == Some(sha));
        let group_refs = storage
            .has_active_group_avatar(sha, exclude_conversation_id)
            .unwrap_or(true);
        let sticker_refs = storage.sticker_exists(sha);
        if !own_refs && !contact_refs && !group_refs && !sticker_refs {
            let _ = storage.set_media_pinned(sha, false, now);
            let _ = storage.prune_media_to_quota();
        }
    }

    /// 仅向双向联系人或同群成员返回请求方已知哈希对应的当前头像，避免枚举和放大滥用。
    pub(super) fn avatar_response_for_request(
        storage: &Storage,
        my_pk: &str,
        requester_pk: &str,
        requested_sha256: &str,
        group_id: Option<&str>,
    ) -> Option<SocialControl> {
        if !valid_avatar_sha256(requested_sha256)
            || storage
                .is_blocked_sender(Some(requester_pk), None)
                .unwrap_or(true)
        {
            return None;
        }
        let is_mutual_contact = storage
            .find_contact_by_pubkey(requester_pk)
            .ok()
            .flatten()
            .is_some_and(|c| c.trust_state == "mutual");
        let shares_group = storage.list_conversations().ok().is_some_and(|list| {
            list.into_iter().any(|conv| {
                conv.kind == ConversationKind::Group
                    && conv.request_state == "accepted"
                    && !conv.left_or_removed
                    && conv.members.iter().any(|m| m == my_pk)
                    && conv.members.iter().any(|m| m == requester_pk)
            })
        });
        if !is_mutual_contact && !shares_group {
            return None;
        }
        if let Some(gid) = group_id {
            let conv = storage
                .get_conversation(&format!("grp:{gid}"))
                .ok()
                .flatten()?;
            if conv.kind != ConversationKind::Group
                || conv.group_owner.as_deref() != Some(my_pk)
                || conv.request_state != "accepted"
                || conv.left_or_removed
                || conv.avatar_sha256.as_deref() != Some(requested_sha256)
                || !conv.members.iter().any(|m| m == requester_pk)
            {
                return None;
            }
        } else if storage.get_meta("avatar_sha256").ok().flatten().as_deref()
            != Some(requested_sha256)
        {
            return None;
        }
        let path = storage
            .find_media_by_sha256(requested_sha256)
            .ok()
            .flatten()?;
        if fs::metadata(&path).ok()?.len() > AVATAR_MAX_BYTES as u64 {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        if sha256_hex(&bytes) != requested_sha256 || validate_avatar_png(&bytes).is_err() {
            return None;
        }
        Some(SocialControl::AvatarResponse {
            sha256: requested_sha256.to_owned(),
            avatar_mime: AVATAR_MIME_PNG.to_owned(),
            avatar_size: bytes.len() as u64,
            avatar_data_b64: B64.encode(bytes),
            group_id: group_id.map(str::to_owned),
            ts: now_unix_secs(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_accepts_delayed_requests_but_expires_old_and_future_requests() {
        let relay = Channel::Relay(Arc::new(Mutex::new(None)));
        let now = now_unix_secs();
        assert!(relay.accepts_request(now - 3600));
        assert!(!relay.accepts_request(now - 86_401));
        assert!(!relay.accepts_request(now + 600));
    }

    #[test]
    fn chunks_require_complete_ordered_content_and_correct_hash() {
        let bytes = crate::social::test_avatar_png(48, 48);
        let target = Target {
            account: "local".into(),
            peer: "sender".into(),
            group: None,
            hash: sha256_hex(&bytes),
        };
        let mut inbox = Inbox::default();
        let size = bytes.len();
        let width = size.div_ceil(2);
        let first = B64.encode(&bytes[..width]);
        let last = B64.encode(&bytes[width..]);
        assert!(inbox
            .collect(target.clone(), AVATAR_MAX_BYTES + 1, 0, &first, width)
            .is_none());
        assert!(inbox
            .collect(target.clone(), size, usize::MAX, &last, width)
            .is_none());
        assert!(inbox
            .collect(target.clone(), size, 1, &last, width)
            .is_none());
        assert!(inbox
            .collect(target.clone(), size, 1, &last, width)
            .is_none());
        assert!(inbox
            .collect(
                target.clone(),
                size,
                0,
                &B64.encode(vec![0u8; width]),
                width
            )
            .is_none());
        assert!(inbox
            .collect(target.clone(), size, 1, &last, width)
            .is_none());
        let complete = inbox.collect(target, size, 0, &first, width).unwrap();
        let SocialControl::AvatarResponse {
            avatar_data_b64, ..
        } = complete
        else {
            panic!()
        };
        assert_eq!(B64.decode(avatar_data_b64).unwrap(), bytes);
        assert!(inbox.partial.is_empty());
    }
}
