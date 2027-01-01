//! 同一条群消息可经创建者的 P2P、Nostr 或 Bot 独立订阅到达，只派发一次。
use super::*;
use crate::engine::mentions;

pub(in crate::engine) struct Trigger<'a> {
    pub owner: &'a str,
    pub sender: &'a str,
    pub message_id: &'a str,
    pub body: &'a str,
    pub created_at: i64,
    pub group: Option<&'a str>,
    pub target_bot: Option<&'a str>,
    pub live: bool,
}

impl Trigger<'_> {
    pub(in crate::engine) fn dispatch(
        self,
        hosted: &Mutex<HostedBotsState>,
        storage: &Mutex<Storage>,
        media: &Path,
        events: &Arc<Mutex<VecDeque<CoreEvent>>>,
    ) {
        let now = now_unix_secs();
        if !fresh_trigger(self.created_at, now)
            || self.message_id.is_empty()
            || (self.group.is_some() && !self.body.contains('@'))
        {
            return;
        }
        let mut state = hosted.guard();
        if state.owner_pk != self.owner
            || state.bots.is_empty()
            || state.is_hosted_bot(self.sender)
            || (!self.live && self.created_at < state.started_at)
        {
            return;
        }
        let bound = self.group.is_some() && self.body.contains("@{");
        let candidates: Vec<_> = state
            .bots
            .iter()
            .filter(|bot| bot.enabled)
            .filter_map(|bot| {
                let prompt = if bound {
                    let items = mentions::entities(self.body).ok()?;
                    let item = items.iter().find(|m| m.key == bot.pubkey_hex)?;
                    let text = item.tail.trim_start_matches(|c: char| {
                        c.is_whitespace() || ",，:：、。！？!?；;".contains(c)
                    });
                    if text.is_empty() {
                        return None;
                    }
                    mentions::plain(text)
                } else {
                    if self.group.is_none()
                        && self.target_bot.is_some_and(|pk| pk != bot.pubkey_hex)
                    {
                        return None;
                    }
                    bot.prompt(self.body, self.group.is_some())?
                };
                Some((bot.clone(), prompt))
            })
            .collect();
        if candidates.is_empty() || (self.group.is_some() && !bound && candidates.len() != 1) {
            return;
        }
        let st = storage.guard();
        if st.media_dir() != media {
            return;
        }
        let contact = st.display_contact(self.sender).ok().flatten();
        if contact.as_ref().is_some_and(|c| c.is_bot) {
            return;
        }
        let sender_name = if self.sender == self.owner {
            st.get_meta("display_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| "我".to_owned())
        } else {
            contact
                .map(|c| c.name)
                .unwrap_or_else(|| format!("{}…", self.sender.chars().take(8).collect::<String>()))
        };
        let local = if self.target_bot.is_none() {
            let Some(gid) = self.group else { return };
            let Ok(Some(c)) = st.get_conversation(&format!("grp:{gid}")) else {
                return;
            };
            if c.kind != ConversationKind::Group
                || c.request_state != "accepted"
                || c.left_or_removed
                || !c.members.iter().any(|m| m == self.owner)
                || !c.members.iter().any(|m| m == self.sender)
            {
                return;
            }
            Some(c)
        } else {
            None
        };
        for (bot, prompt) in candidates {
            if self.target_bot.is_some_and(|pk| pk != bot.pubkey_hex) {
                continue;
            }
            let (conversation_id, group_title, recipients, snapshot) = if let Some(gid) = self.group
            {
                if local
                    .as_ref()
                    .is_some_and(|group| !group.members.contains(&bot.pubkey_hex))
                {
                    continue;
                }
                let Some(group) = resolve_group_state(&state, &st, &bot.pubkey_hex, gid) else {
                    continue;
                };
                if !group.members.iter().any(|m| m == self.sender)
                    || mentions::validate(
                        self.body,
                        self.sender,
                        &group.members,
                        Some(&group.owner),
                    )
                    .is_err()
                {
                    continue;
                }
                let peers: Vec<_> = group
                    .members
                    .into_iter()
                    .filter(|pk| valid_avatar_sha256(pk) && pk != &bot.pubkey_hex)
                    .collect();
                (
                    format!("grp:{gid}"),
                    Some(group.title),
                    peers,
                    Some((group.owner, group.version)),
                )
            } else {
                (
                    format!("dm:{}", self.sender),
                    None,
                    vec![self.sender.to_owned()],
                    None,
                )
            };
            let key = (bot.pubkey_hex.clone(), self.message_id.to_owned());
            if recipients.is_empty()
                || state.replied_ids.contains(&key)
                || !bot_allowed_for_sender(
                    &bot,
                    self.owner,
                    self.sender,
                    &conversation_id,
                    &st,
                    self.group.map(|_| recipients.as_slice()),
                )
                || state.check_quota(&bot, self.sender, now).is_err()
                || !state.remember_request(
                    key,
                    self.sender,
                    &conversation_id,
                    &recipients,
                    snapshot,
                    &prompt,
                    now,
                )
            {
                continue;
            }
            state.record_minute_hit(&bot.pubkey_hex, self.sender, now);
            EchoEngine::push_event(
                events,
                CoreEvent::BotRequest {
                    bot_pubkey: bot.pubkey_hex,
                    conversation_id,
                    group_id: self.group.map(str::to_owned),
                    group_title,
                    sender_pubkey: self.sender.to_owned(),
                    sender_name: sender_name.clone(),
                    message_id: self.message_id.to_owned(),
                    prompt,
                    recipients,
                    created_at: self.created_at,
                },
            );
        }
    }
}

impl EchoEngine {
    /// 创建者在群聊发消息后，若群内包含本机托管的已启用 Bot 且命中 `@BotName`，立即本地触发（离线/低延迟，并与中继回环去重）。
    pub(in crate::engine) fn maybe_dispatch_local_group_bot_triggers(
        &self,
        conversation_id: &str,
        sent_msg: &Value,
    ) {
        let Some(gid) = conversation_id.strip_prefix("grp:") else {
            return;
        };
        let Some(msg_id) = sent_msg.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(body) = sent_msg.get("body").and_then(Value::as_str) else {
            return;
        };
        let created_at = sent_msg
            .get("created_at")
            .and_then(Value::as_i64)
            .unwrap_or_else(now_unix_secs);
        let owner = self.keys.guard().pubkey_hex();
        let media = self.storage.guard().media_dir().to_path_buf();
        Trigger {
            owner: &owner,
            sender: &owner,
            message_id: msg_id,
            body,
            created_at,
            group: Some(gid),
            target_bot: None,
            live: true,
        }
        .dispatch(&self.hosted_bots, &self.storage, &media, &self.events);
    }
}
