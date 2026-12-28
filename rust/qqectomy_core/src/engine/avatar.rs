use super::*;
use std::collections::HashMap;

pub(super) enum Channel {
    Direct(Arc<P2pNode>),
    Relay(Arc<Mutex<Option<NostrPool>>>),
}

impl Channel {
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
    partial: HashMap<Target, PartialAvatar>,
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
            SocialControl::ProfileRequest { ts } => {
                if now_unix_secs().abs_diff(ts) > 300 {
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
                let Some(profile) = current_profile(&storage.lock().unwrap(), keys, peer) else {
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
                        publish(&pool, keys, peer, &content);
                    }
                }
                return;
            }
            SocialControl::AvatarRequest {
                sha256,
                group_id,
                ts,
            } => {
                if now_unix_secs().abs_diff(ts) > 300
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
                let answer = EchoEngine::avatar_response_for_request(
                    &storage.lock().unwrap(),
                    &account,
                    peer,
                    &target.hash,
                    target.group.as_deref(),
                );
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
                    send_chunks(channel, keys.clone(), peer.to_owned(), bytes, group);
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
                    || !expected(&storage.lock().unwrap(), &target)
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
        EchoEngine::handle_social_control(storage, events, &account, peer, control);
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
        if !self.partial.contains_key(&target) {
            if self.partial.len() >= 32 {
                return None;
            }
            self.partial.insert(
                target.clone(),
                PartialAvatar {
                    started: Instant::now(),
                    size,
                    parts: vec![None; size.div_ceil(width)],
                },
            );
        }
        let item = self.partial.get_mut(&target)?;
        if item.size != size || item.parts.len() != size.div_ceil(width) {
            return None;
        }
        item.parts[index] = Some(bytes);
        if item.parts.iter().any(Option::is_none) {
            return None;
        }
        let complete = self.partial.remove(&target)?;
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

fn current_profile(storage: &Storage, keys: &EchoKeyPair, peer: &str) -> Option<SocialControl> {
    let contact = storage.find_contact_by_pubkey(peer).ok()??;
    if contact.trust_state != "mutual" || storage.is_blocked_sender(Some(peer), None).ok()? {
        return None;
    }
    let hash = storage.get_meta("avatar_sha256").ok()??;
    if !valid_avatar_sha256(&hash) {
        return None;
    }
    sign_profile_update_with_avatar(
        keys,
        next_profile_version(storage).ok()?,
        storage.get_meta("display_name").ok()?.unwrap_or_default(),
        Some(hash),
        Some(AVATAR_MIME_PNG.to_owned()),
        storage
            .get_meta("avatar_size")
            .ok()
            .flatten()
            .and_then(|raw| raw.parse().ok()),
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
            .find_contact_by_pubkey(&target.peer)
            .ok()
            .flatten()
            .is_some_and(|contact| {
                contact.trust_state == "mutual"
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
                    if !publish(pool, &keys, &peer, &content) {
                        return;
                    }
                }
            }
        }
    });
}

pub(super) fn publish(
    pool: &Arc<Mutex<Option<NostrPool>>>,
    keys: &EchoKeyPair,
    peer: &str,
    content: &str,
) -> bool {
    let Ok((_, wraps)) =
        build_nip17_gift_wraps_ext(keys, &[peer.to_owned()], content, None, None, None, false)
    else {
        return false;
    };
    pool.lock()
        .unwrap()
        .as_ref()
        .is_some_and(|relay| relay.publish_events(&wraps).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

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
