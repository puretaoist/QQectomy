use super::{delivery::SendIntent, EchoEngine, EngineLock};
use crate::models::{
    ConversationKind, DeliveryOptions, DeliveryPolicy, RoutePreference, TransportKind,
};
use serde_json::Value;
use std::path::PathBuf;

fn fresh_trigger(created: i64, now: i64) -> bool {
    (now.saturating_sub(120)..=now.saturating_add(30)).contains(&created)
}

fn valid_reply(body: &str, name: &str) -> bool {
    let Some((label, text)) = body.split_once("】\n") else {
        return false;
    };
    let prefix = format!("【AI 生成 · @{name} · ");
    body.len() <= 8192
        && !text.trim().is_empty()
        && !label.contains(['\r', '\n', '】'])
        && label
            .strip_prefix(prefix.as_str())
            .and_then(|rest| rest.split_once(" · "))
            .is_some_and(|(provider, model)| {
                !provider.trim().is_empty() && !model.trim().is_empty()
            })
}

impl EchoEngine {
    // 单独存放，不进入账号备份、IM 历史或多设备同步。认证数据绑定账号。
    fn ai_record(&self, account: &str) -> Result<(PathBuf, String), String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        Ok((
            self.active_account_dir.guard().join("assistant.vault"),
            format!("qqectomy:assistant:v1:{account}"),
        ))
    }

    pub(super) fn cmd_load_ai_state(&self, account: String) -> Result<Value, String> {
        let (file, scope) = self.ai_record(&account)?;
        self.vault
            .load_record(&file, scope.as_bytes())
            .map(|state| state.unwrap_or(Value::Null))
            .map_err(|_| "无法读取 AI 助手保险箱".into())
    }

    pub(super) fn cmd_save_ai_state(&self, account: String, data: Value) -> Result<Value, String> {
        let (file, scope) = self.ai_record(&account)?;
        if !data.is_object() || data.to_string().len() > 128 * 1024 {
            return Err("AI 数据无效或过大".into());
        }
        if data.as_object().is_some_and(|obj| obj.is_empty()) {
            match std::fs::remove_file(&file) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err("无法清除 AI 助手保险箱".into()),
            }
            return Ok(Value::Null);
        }
        self.vault
            .save_record(&file, scope.as_bytes(), &data)
            .map_err(|_| "无法保存 AI 助手保险箱".to_string())?;
        Ok(Value::Null)
    }

    // 请求模型前与回发前分别检查数据库现状，不能只信任旧的 Flutter 会话快照。
    pub(super) fn cmd_bot_message(
        &self,
        account: String,
        conversation_id: String,
        message_id: String,
        reply: Option<String>,
    ) -> Result<Value, String> {
        let config = self.cmd_load_ai_state(account.clone())?;
        let denied = "Bot 未获授权或会话已变更";
        let name = config["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(denied)?;
        if config["enabled"] != true
            || !config["chats"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str() == Some(conversation_id.as_str()))
            })
        {
            return Err(denied.into());
        }
        {
            let st = self.storage.guard();
            let msg = st
                .message_by_id(&message_id)
                .map_err(|_| denied)?
                .ok_or(denied)?;
            let chat = st
                .get_conversation(&conversation_id)
                .map_err(|_| denied)?
                .ok_or(denied)?;
            let peer = &msg.sender_id;
            if !fresh_trigger(msg.created_at, crate::nostr::now_unix_secs())
                || st.has_unique_reply(&message_id).map_err(|_| denied)?
            {
                return Err("点名消息已过期或已有回复".into());
            }
            let tail = msg
                .body
                .trim()
                .strip_prefix('@')
                .and_then(|s| s.strip_prefix(name))
                .ok_or(denied)?;
            if !tail.starts_with(char::is_whitespace) || tail.trim().is_empty() {
                return Err(denied.into());
            }
            if msg.conversation_id != conversation_id
                || msg.outgoing
                || !msg.encrypted
                || msg.transport == TransportKind::Email
                || msg.attachment_name.is_some()
                || peer == &account
                || chat.left_or_removed
                || chat.request_state != "accepted"
                || chat.preferred_route == RoutePreference::ForceEmail
                || st
                    .is_blocked_sender(Some(peer), chat.peer_email.as_deref())
                    .unwrap_or(true)
            {
                return Err(denied.into());
            }
            let allowed = match chat.kind {
                ConversationKind::Direct => {
                    chat.peer_pubkey.as_ref() == Some(peer)
                        && st
                            .find_contact_by_pubkey(peer)
                            .map_err(|_| denied)?
                            .is_some_and(|c| c.trust_state == "mutual")
                }
                ConversationKind::Group => {
                    chat.members.contains(&account)
                        && chat.members.contains(peer)
                        && chat.members.iter().all(|id| !id.contains('@'))
                }
            };
            if !allowed {
                return Err(denied.into());
            }
        }
        match reply {
            None => Ok(Value::Bool(true)),
            Some(body) if valid_reply(&body, name) => {
                let options = DeliveryOptions {
                    policy: DeliveryPolicy::NoEmail,
                    unique_reply_to: Some(message_id),
                };
                self.send_context().send_with_intent(
                    conversation_id,
                    body,
                    None,
                    None,
                    None,
                    SendIntent::New(options),
                    None,
                    false,
                )
            }
            _ => Err("Bot 回复格式无效".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Conversation, Message, MessageStatus};
    use serde_json::json;

    const REPLY: &str = "【AI 生成 · @helper · local · test】\nhello";

    #[test]
    fn bot_checks_age_name_and_nonempty_reply() {
        assert!(fresh_trigger(880, 1000));
        assert!(fresh_trigger(1030, 1000));
        assert!(!fresh_trigger(879, 1000));
        assert!(!fresh_trigger(1031, 1000));
        assert!(valid_reply(REPLY, "helper"));
        assert!(!valid_reply(REPLY, "help"));
        assert!(!valid_reply(&REPLY.replace("hello", "   "), "helper"));
        assert!(!valid_reply("【AI 生成 · @helper】\nhello", "helper"));
    }

    #[test]
    fn dual_bound_bot_never_uses_smtp_and_rejects_replays() {
        use crate::models::{Contact, EmailConfig};
        let dir = std::env::temp_dir().join(format!("qqectomy_bot_dm_{}", rand::random::<u64>()));
        let engine = EchoEngine::open(&dir).unwrap();
        engine.shutdown();
        let account = engine.keys.guard().pubkey_hex();
        let peer = "ab".repeat(32);
        let cid = format!("dm:{peer}");
        let mut chat = Conversation::empty(
            cid.clone(),
            ConversationKind::Direct,
            "test".into(),
            "accepted".into(),
        );
        chat.peer_pubkey = Some(peer.clone());
        chat.peer_email = Some("peer@example.invalid".into());
        let contact: Contact = serde_json::from_value(json!({
            "id":"peer","name":"peer","pubkey_hex":peer,"trust_state":"mutual","updated_at":1
        }))
        .unwrap();
        let source = Message {
            id: "msg:trigger".into(),
            conversation_id: cid.clone(),
            sender_id: peer,
            sender_name: "peer".into(),
            body: "@helper hello".into(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: crate::nostr::now_unix_secs(),
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: None,
        };
        {
            let st = engine.storage.guard();
            st.upsert_conversation(&chat).unwrap();
            st.upsert_contact(&contact).unwrap();
            st.insert_message(&source).unwrap();
            st.save_email_config(&EmailConfig {
                enabled: true,
                email: "user@example.invalid".into(),
                auth_code: "fixture".into(),
                smtp_host: "127.0.0.1".into(),
                smtp_port: 1,
                imap_host: "127.0.0.1".into(),
                imap_port: 1,
                ..Default::default()
            })
            .unwrap();
        }
        engine
            .cmd_save_ai_state(
                account.clone(),
                json!({"enabled":true, "name":"helper", "chats":[cid]}),
            )
            .unwrap();
        let check =
            |reply| engine.cmd_bot_message(account.clone(), cid.clone(), source.id.clone(), reply);
        assert_eq!(check(None).unwrap(), Value::Bool(true));
        let sent = check(Some(REPLY.into())).unwrap();
        assert_eq!(sent["transport"], "nostr");
        assert!(check(None).is_err());
        assert!(check(Some(REPLY.into())).is_err());
        let retry = Message {
            id: "msg:retry".into(),
            outgoing: true,
            status: MessageStatus::Failed,
            sender_id: account.clone(),
            body: REPLY.into(),
            ..source.clone()
        };
        {
            let st = engine.storage.guard();
            let mut options = st.delivery_options(sent["id"].as_str().unwrap()).unwrap();
            assert_eq!(options.policy, DeliveryPolicy::NoEmail);
            assert_eq!(options.unique_reply_to.as_ref(), Some(&source.id));
            assert!(st
                .insert_with_recipients(&retry, &[], &[], &options)
                .is_err());
            assert!(st.message_by_id(&retry.id).unwrap().is_none());
            options.unique_reply_to = Some("msg:other".into());
            st.insert_with_recipients(&retry, &[], &[], &options)
                .unwrap();
        }
        let resent = engine.cmd_retry_message(retry.id).unwrap();
        assert_eq!(resent["transport"], "nostr");
        let file = engine.ai_record(&account).unwrap().0;
        std::fs::write(&file, b"broken").unwrap();
        assert!(engine.cmd_load_ai_state(account.clone()).is_err());
        engine
            .cmd_save_ai_state(account.clone(), json!({}))
            .unwrap();
        assert!(!file.exists());
        assert!(engine.cmd_load_ai_state(account).unwrap().is_null());
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn group_bot_rechecks_account_and_membership_before_reply() {
        let dir = std::env::temp_dir().join(format!("qqectomy_ai_{}", rand::random::<u64>()));
        let engine = EchoEngine::open(&dir).unwrap();
        let account = engine.keys.guard().pubkey_hex();
        let peer = "ab".repeat(32);
        let mut group = Conversation::empty(
            "grp:test".into(),
            ConversationKind::Group,
            "test".into(),
            "accepted".into(),
        );
        group.members = vec![account.clone(), peer.clone()];
        let message = Message {
            id: "msg:bot".into(),
            conversation_id: group.id.clone(),
            sender_id: peer,
            sender_name: "Alice".into(),
            body: "@helper hello".into(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: false,
            status: MessageStatus::Sent,
            created_at: crate::nostr::now_unix_secs(),
            attachment_name: None,
            attachment_path: None,
            attachment_size: 0,
            error: None,
            fallback_reason: None,
        };
        let check = |owner: &str, reply| {
            engine.cmd_bot_message(owner.to_owned(), "grp:test".into(), "msg:bot".into(), reply)
        };
        engine.storage.guard().upsert_conversation(&group).unwrap();
        engine.storage.guard().insert_message(&message).unwrap();
        assert!(check(&account, None).is_err());
        let data = json!({"enabled":true, "name":"helper", "chats":["grp:test"]});
        engine.cmd_save_ai_state(account.clone(), data).unwrap();
        assert!(check("another", None).is_err());
        assert_eq!(check(&account, None).unwrap(), Value::Bool(true));
        group.members.pop();
        engine.storage.guard().upsert_conversation(&group).unwrap();
        assert!(check(&account, Some(REPLY.into())).is_err());
        engine.shutdown();
        drop(engine);
        let _ = std::fs::remove_dir_all(dir);
    }
}
