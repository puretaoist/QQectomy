//! Bot 触发、模型调用和回复投递共用 Rust 保存的原始请求。Flutter 不决定接收方。
use super::*;
use crate::nostr::PublishError;
use std::time::Duration;

type Key = (String, String);

#[derive(Clone, Debug)]
pub(super) struct Pending {
    sender: String,
    conversation: String,
    recipients: Vec<String>,
    group: Option<(String, i64)>,
    expires: i64,
    request_id: Option<String>,
    sending: bool,
    pub(super) question: Option<context::Question>,
}

struct Route {
    bot: HostedBotRecord,
    title: Option<String>,
    peers: Vec<String>,
    context_allowed: bool,
}

impl HostedBotsState {
    pub(super) fn remember_request(
        &mut self,
        key: Key,
        sender: &str,
        conversation: &str,
        recipients: &[String],
        group: Option<(String, i64)>,
        prompt: &str,
        now: i64,
    ) -> bool {
        self.pending.retain(|_, p| p.expires >= now);
        if key.1.is_empty()
            || key.1.len() > 256
            || self.pending.len() >= BOT_DEDUP_CAP
            || self.pending.contains_key(&key)
            || !self.mark_triggered(key.clone())
        {
            return false;
        }
        let question = self
            .find_bot(&key.0)
            .filter(|bot| bot.context_enabled())
            .and_then(|_| context::Question::new(sender, group.as_ref(), recipients, prompt));
        self.pending.insert(
            key,
            Pending {
                question,
                sender: sender.to_owned(),
                conversation: conversation.to_owned(),
                recipients: recipients.to_vec(),
                group,
                expires: now + 120,
                request_id: None,
                sending: false,
            },
        );
        true
    }

    fn authorize(
        &self,
        st: &Storage,
        account: &str,
        key: &Key,
        cid: &str,
    ) -> Result<Route, String> {
        let request = self.pending.get(key).ok_or("原始 Bot 请求不存在或已处理")?;
        if self.owner_pk != account
            || request.conversation != cid
            || request.expires < now_unix_secs()
        {
            return Err("Bot 请求已过期或会话已切换".into());
        }
        let bot = self
            .find_bot(&key.0)
            .filter(|b| b.enabled)
            .ok_or("Bot 已停用或删除")?;
        let sender = &request.sender;
        if self.is_hosted_bot(sender)
            || st
                .display_contact(sender)
                .map_err(|e| e.to_string())?
                .is_some_and(|c| c.is_bot || c.trust_state == "blocked")
        {
            return Err("提问者不再有权调用 Bot".into());
        }
        if st
            .message_by_id(&key.1)
            .map_err(|e| e.to_string())?
            .is_some_and(|msg| msg.conversation_id == cid && msg.recalled)
        {
            return Err("原消息已撤回".into());
        }
        let mut peers = request.recipients.clone();
        let mut context_allowed = bot.context_enabled();
        let title = if let Some((owner, version)) = &request.group {
            let gid = cid.strip_prefix("grp:").ok_or("群会话无效")?;
            let group =
                resolve_group_state(self, st, &key.0, gid).ok_or("Bot 已离群或群状态不可用")?;
            if group.owner != *owner || group.version < *version || !group.members.contains(sender)
            {
                return Err("群身份或提问者资格已变化".into());
            }
            context_allowed &= group.version == *version
                && group
                    .members
                    .iter()
                    .all(|pk| pk == &key.0 || peers.contains(pk));
            peers.retain(|pk| group.members.contains(pk));
            Some(group.title)
        } else {
            if sender == account {
                let dm = st
                    .get_conversation(cid)
                    .map_err(|e| e.to_string())?
                    .ok_or("Bot 会话已删除")?;
                if dm.request_state != "accepted" || dm.peer_pubkey.as_ref() != Some(&key.0) {
                    return Err("Bot 会话已失效".into());
                }
            } else if cid != format!("dm:{sender}") {
                return Err("私聊身份不匹配".into());
            }
            None
        };
        peers.retain(|pk| !st.is_blocked_sender(Some(pk), None).unwrap_or(true));
        if peers.is_empty()
            || peers.len() > GROUP_MAX_MEMBERS
            || !peers.contains(sender)
            || !bot_allowed_for_sender(
                bot,
                account,
                sender,
                cid,
                st,
                title.as_ref().map(|_| peers.as_slice()),
            )
        {
            return Err("Bot 会话权限已变化".into());
        }
        Ok(Route {
            context_allowed: context_allowed && peers.len() == request.recipients.len(),
            bot: bot.clone(),
            title,
            peers,
        })
    }
}

impl EchoEngine {
    pub(in crate::engine) fn cmd_begin_bot_request(
        &self,
        account: String,
        bot_pubkey: String,
        conversation_id: String,
        message_id: String,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        let key = (bot_pubkey, message_id);
        let mut state = self.hosted_bots.guard();
        let st = self.storage.guard();
        let route = state.authorize(&st, &account, &key, &conversation_id)?;
        let request = state.pending.get_mut(&key).ok_or("请求不存在")?;
        if request.request_id.is_some() {
            return Err("请求已开始处理".into());
        }
        let now = now_unix_secs();
        let source = serde_json::to_vec(&(&account, &key, &request.sender, &conversation_id))
            .map_err(|e| e.to_string())?;
        let count = st
            .claim_bot_invocation(&key.0, &sha256_hex(&source), route.bot.daily_limit, now)
            .map_err(|e| e.to_string())?;
        let id = delivery::next_message_id(now);
        request.request_id = Some(id.clone());
        // 最长模型请求 300 秒，另留中继确认与一次补投时间。
        request.expires = now + 390;
        if !route.context_allowed {
            request.question = None;
        }
        let question = request.question.clone();
        let context = question
            .as_ref()
            .map(|q| state.context.history(&key.0, &conversation_id, q, now));
        state
            .daily_counts
            .retain(|(_, day), _| *day == utc_day(now));
        state.daily_counts.insert((key.0, utc_day(now)), count);
        Ok(match context {
            Some(history) => json!({"request_id": id, "context": history}),
            None => Value::String(id),
        })
    }

    pub(in crate::engine) fn cmd_bot_reply(
        &self,
        account: String,
        bot_pubkey: String,
        conversation_id: String,
        message_id: String,
        request_id: String,
        reply: String,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        if !valid_bot_reply(&reply) {
            return Err("Bot 回复内容为空、过长或包含非法控制字符".into());
        }
        let key = (bot_pubkey, message_id);
        let (media, remote) = {
            let mut state = self.hosted_bots.guard();
            let st = self.storage.guard();
            let route = state.authorize(&st, &account, &key, &conversation_id)?;
            let request = state.pending.get_mut(&key).ok_or("请求不存在")?;
            if request.sending || request.request_id.as_deref() != Some(request_id.as_str()) {
                return Err("回复已投递或请求标识不匹配".into());
            }
            request.sending = true;
            (
                st.media_dir().to_owned(),
                route.peers.iter().any(|pk| pk != &account),
            )
        };
        let job = ReplyDelivery {
            account,
            key,
            conversation_id,
            request_id: request_id.clone(),
            media,
            body: reply.trim().to_owned(),
            created: now_unix_secs(),
            hosted: self.hosted_bots.clone(),
            storage: self.storage.clone(),
            pool: self.nostr_pool.clone(),
            events: self.events.clone(),
        };
        if remote {
            self.rt.spawn(job.send());
        } else {
            job.commit()?;
        }
        Ok(json!({"message_id": request_id, "transport": "nostr", "pending": remote}))
    }
}

struct ReplyDelivery {
    account: String,
    key: Key,
    conversation_id: String,
    request_id: String,
    media: PathBuf,
    body: String,
    created: i64,
    hosted: Arc<Mutex<HostedBotsState>>,
    storage: Arc<Mutex<Storage>>,
    pool: Arc<Mutex<Option<NostrPool>>>,
    events: Arc<Mutex<VecDeque<CoreEvent>>>,
}

impl ReplyDelivery {
    fn checked_route(&self, state: &HostedBotsState, st: &Storage) -> Result<Route, String> {
        if st.media_dir() != self.media
            || !state
                .pending
                .get(&self.key)
                .is_some_and(|r| r.sending && r.request_id.as_ref() == Some(&self.request_id))
        {
            return Err("账号已切换或请求已取消".into());
        }
        state.authorize(st, &self.account, &self.key, &self.conversation_id)
    }

    fn commit(&self) -> Result<(), String> {
        let mut state = self.hosted.guard();
        let st = self.storage.guard();
        let route = self.checked_route(&state, &st)?;
        if route.peers.contains(&self.account) {
            let msg = Message {
                id: self.request_id.clone(),
                conversation_id: self.conversation_id.clone(),
                sender_id: self.key.0.clone(),
                sender_name: route.bot.name,
                body: self.body.clone(),
                transport: TransportKind::Nostr,
                encrypted: true,
                outgoing: false,
                status: MessageStatus::Sent,
                created_at: self.created,
                ..Message::default()
            };
            if st.insert_message(&msg).map_err(|e| e.to_string())? {
                EchoEngine::push_event(&self.events, CoreEvent::NewMessage { message: msg });
                if let Ok(Some(conversation)) = st.get_conversation(&self.conversation_id) {
                    EchoEngine::push_event(
                        &self.events,
                        CoreEvent::ConversationUpdated { conversation },
                    );
                }
            }
        }
        if let Some(q) = state
            .pending
            .remove(&self.key)
            .filter(|_| route.context_allowed)
            .and_then(|request| request.question)
        {
            state.context.record(
                &self.key.0,
                &self.conversation_id,
                &q,
                &self.body,
                now_unix_secs(),
            );
        }
        state.mark_replied(self.key.clone());
        Ok(())
    }

    async fn send(self) {
        let outcome = self.deliver().await;
        if outcome.is_err() {
            let mut state = self.hosted.guard();
            if state
                .pending
                .get(&self.key)
                .is_some_and(|p| p.request_id.as_ref() == Some(&self.request_id))
            {
                state.pending.remove(&self.key);
            }
        }
        EchoEngine::push_event(
            &self.events,
            CoreEvent::BotReplyResult {
                account: self.account,
                bot_pubkey: self.key.0,
                request_id: self.request_id,
                error: outcome.err(),
            },
        );
    }

    async fn deliver(&self) -> Result<(), String> {
        let accepted = Arc::new(Mutex::new(HashSet::<String>::new()));
        // 只对未确认者补投一次。原始消息 ID、时间与正文固定，不重跑模型或走邮箱。
        for attempt in 0..2 {
            let mut route = {
                let state = self.hosted.guard();
                self.checked_route(&state, &self.storage.guard())?
            };
            {
                let confirmed = accepted.guard();
                route
                    .peers
                    .retain(|pk| pk != &self.account && !confirmed.contains(pk));
            }
            if route.peers.is_empty() {
                return self.commit();
            }
            let (_, wraps) = build_nip17_gift_wraps_with_bot_tag(
                &route.bot.keypair()?,
                &route.peers,
                &self.body,
                self.conversation_id.strip_prefix("grp:"),
                route.title.as_deref(),
                Some(&self.request_id),
                false,
                self.created,
                true,
            )
            .map_err(|e| format!("封装 Bot 回复失败: {e}"))?;
            let confirmed = accepted.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            delivery::publish_with_progress(
                &self.pool,
                Ok(wraps),
                Some(Box::new(move |pk| {
                    confirmed.guard().insert(pk.to_owned());
                    Ok(())
                })),
                Box::new(move |result| {
                    let _ = tx.send(result);
                }),
            );
            match rx.await.map_err(|_| "中继确认任务中断")? {
                Ok(()) => return self.commit(),
                Err(PublishError::Unconfirmed { .. } | PublishError::NoConnectedRelay)
                    if attempt == 0 =>
                {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(err) => return Err(err.to_string()),
            }
        }
        Err("Bot 回复未获确认".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revalidate_original_group_members_and_revoke_during_generation() {
        let dir = std::env::temp_dir().join(format!("qqectomy_reply_{}", rand::random::<u64>()));
        let engine = EchoEngine::open(&dir).unwrap();
        engine.shutdown();
        let owner = engine.keys.guard().pubkey_hex();
        let created = engine
            .cmd_create_bot(owner.clone(), "Helper".into(), None, None, None)
            .unwrap();
        let pk = created["pubkey_hex"].as_str().unwrap().to_owned();
        engine
            .cmd_save_bot(
                owner.clone(),
                pk.clone(),
                json!({"enabled":true,"access_mode":"contacts"}),
            )
            .unwrap();
        let sender = EchoKeyPair::generate().pubkey_hex();
        let old = EchoKeyPair::generate().pubkey_hex();
        let new = EchoKeyPair::generate().pubkey_hex();
        let gid = crate::social::random_group_id();
        let cid = format!("grp:{gid}");
        let mut group = Conversation::empty(
            cid.clone(),
            ConversationKind::Group,
            "dev".into(),
            "accepted".into(),
        );
        group.group_owner = Some(owner.clone());
        group.group_version = 1;
        group.members = vec![owner.clone(), pk.clone(), sender.clone(), old.clone()];
        let key = (pk.clone(), "msg:group".to_string());
        engine.storage.guard().upsert_conversation(&group).unwrap();
        assert!(engine.hosted_bots.guard().remember_request(
            key.clone(),
            &sender,
            &cid,
            &[owner.clone(), sender.clone(), old.clone()],
            Some((owner.clone(), 1)),
            "hello",
            now_unix_secs(),
        ));
        let id = engine
            .cmd_begin_bot_request(owner.clone(), pk.clone(), cid.clone(), key.1.clone())
            .unwrap();
        let id = id.as_str().unwrap().to_owned();
        group.members.retain(|m| m != &old);
        group.members.push(new.clone());
        group.group_version += 1;
        engine.storage.guard().upsert_conversation(&group).unwrap();
        {
            let state = engine.hosted_bots.guard();
            let st = engine.storage.guard();
            let route = state.authorize(&st, &owner, &key, &cid).unwrap();
            assert_eq!(route.peers, vec![owner.clone(), sender.clone()]);
            assert!(state.authorize(&st, "other", &key, &cid).is_err());
        }
        let reply = |token: &str| {
            engine.cmd_bot_reply(
                owner.clone(),
                pk.clone(),
                cid.clone(),
                key.1.clone(),
                token.into(),
                "answer".into(),
            )
        };
        assert!(reply("wrong").is_err());
        group.members.retain(|m| m != &sender);
        group.group_version += 1;
        engine.storage.guard().upsert_conversation(&group).unwrap();
        assert!(reply(&id).is_err());
        assert!(!engine.hosted_bots.guard().replied_ids.contains(&key));
        assert!(engine.storage.guard().message_by_id(&id).unwrap().is_none());
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }
}
