//! 消息交互与会话管理命令处理：
//! - 编辑 / 撤回 / 表情回应（经 E2EE SocialControl 同步对端或群成员）
//! - 本地删除 / 清空聊天记录 / 批量转发
//! - 会话置顶 / 归档 / 正在输入提示 / 可选已读回执开关 / 共享媒体查询

use super::{EchoEngine, EngineLock};
use crate::models::{Conversation, ConversationKind, CoreEvent};
use crate::nostr::now_unix_secs;
use crate::social::SocialControl;
use crate::storage::Storage;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const TYPING_SEND_COOLDOWN: Duration = Duration::from_secs(3);

/// 返回会话内可接收 E2EE `SocialControl` 的对端公钥列表（不含自己、不含邮箱成员）。
pub(super) fn conversation_control_recipients(conv: &Conversation, my_pk: &str) -> Vec<String> {
    if conv.id.starts_with("self:") || conv.left_or_removed || conv.request_state != "accepted" {
        return Vec::new();
    }
    match conv.kind {
        ConversationKind::Direct => conv
            .peer_pubkey
            .iter()
            .filter(|pk| pk.as_str() != my_pk)
            .cloned()
            .collect(),
        ConversationKind::Group => conv
            .members
            .iter()
            .filter(|m| !m.contains('@') && m.as_str() != my_pk)
            .cloned()
            .collect(),
    }
}

/// 读取当前账号是否开启对外发送已读回执（默认开启，用户可在设置中关闭）。
pub(super) fn read_receipts_enabled(store: &Storage) -> bool {
    store
        .get_meta("read_receipts_enabled")
        .ok()
        .flatten()
        .as_deref()
        != Some("0")
}

#[cfg(test)]
fn body_mentions_me(body: &str, my_display_name: &str) -> bool {
    super::mentions::mentions_user(body, my_display_name, "")
}

impl EchoEngine {
    pub(super) fn cmd_edit_message(
        &self,
        message_id: String,
        new_body: String,
    ) -> Result<Value, String> {
        let mid = message_id.trim();
        let trimmed = new_body.trim();
        if trimmed.is_empty() {
            return Err("消息内容不能为空".to_string());
        }
        let my_pk = self.keys.guard().pubkey_hex();
        let now = now_unix_secs();
        let (updated, conv, recipients) = {
            let st = self.storage.guard();
            let existing = st
                .message_by_id(mid)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "消息不存在".to_string())?;
            if !existing.outgoing || existing.recalled {
                return Err("只能编辑自己发出且未撤回的消息".to_string());
            }
            if existing.attachment_name.is_some()
                || existing.body.starts_with("\x1eQQECTOMY_LOTTIE_V1:")
            {
                return Err("附件或动态表情暂不支持编辑正文".to_string());
            }
            if existing.conversation_id.starts_with("grp:") {
                let group = st
                    .get_conversation(&existing.conversation_id)
                    .map_err(|e| e.to_string())?
                    .ok_or("群聊不存在")?;
                group.can_send_group_message(&my_pk, false, now)?;
                super::mentions::validate_with_permissions(
                    trimmed,
                    &my_pk,
                    &group.members,
                    group.can_mention_all(&my_pk),
                )?;
            }
            let updated = st
                .edit_message(mid, &existing.sender_id, trimmed, now)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "编辑消息失败".to_string())?;
            let conv = st
                .get_conversation(&updated.conversation_id)
                .map_err(|e| e.to_string())?;
            let recipients = conv
                .as_ref()
                .map(|c| conversation_control_recipients(c, &my_pk))
                .unwrap_or_default();
            (updated, conv, recipients)
        };
        Self::push_event(
            &self.events,
            CoreEvent::MessageUpdated {
                message: updated.clone(),
            },
        );
        if let Some(ref c) = conv {
            Self::push_event(
                &self.events,
                CoreEvent::ConversationUpdated {
                    conversation: c.clone(),
                },
            );
            if !recipients.is_empty() {
                let ctrl = SocialControl::MessageEdit {
                    conversation_id: c.id.clone(),
                    group_id: c.id.strip_prefix("grp:").map(str::to_owned),
                    message_id: updated.id.clone(),
                    new_body: updated.body.clone(),
                    edited_at: now,
                };
                self.send_social_control(&recipients, &ctrl);
            }
        }
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_recall_message(&self, message_id: String) -> Result<Value, String> {
        let mid = message_id.trim();
        let my_pk = self.keys.guard().pubkey_hex();
        let now = now_unix_secs();
        let (updated, conv, recipients) = {
            let st = self.storage.guard();
            let existing = st
                .message_by_id(mid)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "消息不存在".to_string())?;
            if !existing.outgoing {
                return Err("只能撤回自己发送的消息".to_string());
            }
            if existing.recalled {
                return Ok(serde_json::to_value(existing).unwrap());
            }
            let updated = st
                .recall_message(mid, &existing.sender_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "撤回消息失败".to_string())?;
            let conv = st
                .get_conversation(&updated.conversation_id)
                .map_err(|e| e.to_string())?;
            let recipients = conv
                .as_ref()
                .map(|c| conversation_control_recipients(c, &my_pk))
                .unwrap_or_default();
            (updated, conv, recipients)
        };
        Self::push_event(
            &self.events,
            CoreEvent::MessageUpdated {
                message: updated.clone(),
            },
        );
        if let Some(ref c) = conv {
            Self::push_event(
                &self.events,
                CoreEvent::ConversationUpdated {
                    conversation: c.clone(),
                },
            );
            if !recipients.is_empty() {
                let ctrl = SocialControl::MessageRecall {
                    conversation_id: c.id.clone(),
                    group_id: c.id.strip_prefix("grp:").map(str::to_owned),
                    message_id: updated.id.clone(),
                    recalled_at: now,
                };
                self.send_social_control(&recipients, &ctrl);
            }
        }
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_react_message(
        &self,
        message_id: String,
        emoji: String,
        remove: bool,
    ) -> Result<Value, String> {
        let mid = message_id.trim();
        let clean_emoji = emoji.trim().to_string();
        if clean_emoji.is_empty() {
            return Err("表情不能为空".to_string());
        }
        let my_pk = self.keys.guard().pubkey_hex();
        let now = now_unix_secs();
        let (updated, conv, recipients) = {
            let st = self.storage.guard();
            let existing = st
                .message_by_id(mid)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "消息不存在".to_string())?;
            let updated = st
                .toggle_message_reaction(
                    mid,
                    &existing.conversation_id,
                    &my_pk,
                    &clean_emoji,
                    remove,
                )
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "无法对该消息添加表情回应".to_string())?;
            let conv = st
                .get_conversation(&updated.conversation_id)
                .map_err(|e| e.to_string())?;
            let recipients = conv
                .as_ref()
                .map(|c| conversation_control_recipients(c, &my_pk))
                .unwrap_or_default();
            (updated, conv, recipients)
        };
        Self::push_event(
            &self.events,
            CoreEvent::MessageUpdated {
                message: updated.clone(),
            },
        );
        if let Some(ref c) = conv {
            if !recipients.is_empty() {
                let ctrl = SocialControl::MessageReaction {
                    conversation_id: c.id.clone(),
                    group_id: c.id.strip_prefix("grp:").map(str::to_owned),
                    message_id: updated.id.clone(),
                    emoji: clean_emoji,
                    remove,
                    ts: now,
                };
                self.send_social_control(&recipients, &ctrl);
            }
        }
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_delete_messages(
        &self,
        conversation_id: String,
        message_ids: Vec<String>,
    ) -> Result<Value, String> {
        let cid = conversation_id.trim();
        let (deleted, conv) = {
            let st = self.storage.guard();
            let deleted = st
                .delete_local_messages(cid, &message_ids)
                .map_err(|e| e.to_string())?;
            let conv = st.get_conversation(cid).map_err(|e| e.to_string())?;
            (deleted, conv)
        };
        if !deleted.is_empty() {
            Self::push_event(
                &self.events,
                CoreEvent::MessagesDeleted {
                    conversation_id: cid.to_string(),
                    message_ids: deleted.clone(),
                },
            );
            if let Some(conversation) = conv {
                Self::push_event(
                    &self.events,
                    CoreEvent::ConversationUpdated { conversation },
                );
            }
        }
        Ok(json!({ "deleted": deleted }))
    }

    pub(super) fn cmd_clear_conversation(&self, conversation_id: String) -> Result<Value, String> {
        let cid = conversation_id.trim();
        let (count, conv) = {
            let st = self.storage.guard();
            let count = st
                .clear_conversation_messages(cid)
                .map_err(|e| e.to_string())?;
            let conv = st.get_conversation(cid).map_err(|e| e.to_string())?;
            (count, conv)
        };
        if let Some(conversation) = conv {
            Self::push_event(
                &self.events,
                CoreEvent::ConversationUpdated { conversation },
            );
        }
        Ok(json!({ "cleared": count }))
    }

    pub(super) fn cmd_forward_messages(
        &self,
        message_ids: Vec<String>,
        target_conversation_id: String,
    ) -> Result<Value, String> {
        let target = target_conversation_id.trim().to_string();
        if target.is_empty() {
            return Err("请选择转发目标会话".to_string());
        }
        if message_ids.is_empty() {
            return Err("请选择要转发的消息".to_string());
        }
        let sources = {
            let st = self.storage.guard();
            let mut list = Vec::new();
            for mid in message_ids.iter().take(20) {
                if let Some(m) = st.message_by_id(mid.trim()).map_err(|e| e.to_string())? {
                    if !m.recalled {
                        list.push(m);
                    }
                }
            }
            list
        };
        if sources.is_empty() {
            return Err("没有可转发的有效消息".to_string());
        }
        let mut forwarded = Vec::with_capacity(sources.len());
        for src in sources {
            let has_local_file = src
                .attachment_path
                .as_deref()
                .is_some_and(|p| std::path::Path::new(p).exists());
            let att_path = if has_local_file {
                src.attachment_path.clone()
            } else {
                None
            };
            let att_name = if has_local_file {
                src.attachment_name.clone()
            } else {
                None
            };
            if src.body.trim().is_empty() && att_path.is_none() {
                continue;
            }
            let sent = self.send_message(
                target.clone(),
                src.body,
                att_path,
                att_name,
                None,
                true,
                None,
            )?;
            forwarded.push(sent);
        }
        Ok(json!({ "forwarded": forwarded }))
    }

    pub(super) fn cmd_set_conversation_flags(
        &self,
        conversation_id: String,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<Value, String> {
        let cid = conversation_id.trim();
        let updated = self
            .storage
            .guard()
            .set_conversation_flags(cid, pinned, archived)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "会话不存在".to_string())?;
        Self::push_event(
            &self.events,
            CoreEvent::ConversationUpdated {
                conversation: updated.clone(),
            },
        );
        Ok(serde_json::to_value(updated).unwrap())
    }

    pub(super) fn cmd_send_typing(&self, conversation_id: String) -> Result<Value, String> {
        let cid = conversation_id.trim();
        if cid.is_empty() || cid.starts_with("self:") || cid.starts_with("mail:") {
            return Ok(json!({ "sent": false }));
        }
        let now_inst = Instant::now();
        {
            let mut cd = self.typing_cooldown.guard();
            if cd
                .get(cid)
                .is_some_and(|last| now_inst.duration_since(*last) < TYPING_SEND_COOLDOWN)
            {
                return Ok(json!({ "sent": false }));
            }
            if cd.len() > 64 {
                cd.retain(|_, last| now_inst.duration_since(*last) < TYPING_SEND_COOLDOWN);
            }
            cd.insert(cid.to_string(), now_inst);
        }
        let my_pk = self.keys.guard().pubkey_hex();
        let (conv_opt, recipients) = {
            let st = self.storage.guard();
            let conv = st.get_conversation(cid).map_err(|e| e.to_string())?;
            let recipients = conv
                .as_ref()
                .map(|c| conversation_control_recipients(c, &my_pk))
                .unwrap_or_default();
            (conv, recipients)
        };
        if let Some(conv) = conv_opt {
            if !recipients.is_empty() {
                let ctrl = SocialControl::Typing {
                    conversation_id: conv.id.clone(),
                    group_id: conv.id.strip_prefix("grp:").map(str::to_owned),
                    ts: now_unix_secs(),
                };
                self.send_social_control(&recipients, &ctrl);
                return Ok(json!({ "sent": true }));
            }
        }
        Ok(json!({ "sent": false }))
    }

    pub(super) fn cmd_get_read_receipts_enabled(&self) -> Result<Value, String> {
        let enabled = read_receipts_enabled(&self.storage.guard());
        Ok(json!({ "enabled": enabled }))
    }

    pub(super) fn cmd_set_read_receipts_enabled(&self, enabled: bool) -> Result<Value, String> {
        self.storage
            .guard()
            .set_meta("read_receipts_enabled", if enabled { "1" } else { "0" })
            .map_err(|e| e.to_string())?;
        Ok(json!({ "enabled": enabled }))
    }

    pub(super) fn cmd_list_conversation_media(
        &self,
        conversation_id: String,
        category: String,
        limit: Option<usize>,
    ) -> Result<Value, String> {
        let list = self
            .storage
            .guard()
            .list_conversation_media(
                conversation_id.trim(),
                category.trim(),
                limit.unwrap_or(100),
            )
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_value(list).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Message, MessageStatus, TransportKind};
    use crate::storage::Storage;

    #[test]
    fn mention_detection_matches_display_name_and_all() {
        assert!(body_mentions_me("你好 @Alice 看看这个", "Alice"));
        assert!(body_mentions_me("@alice", "Alice"));
        assert!(body_mentions_me("@所有人 开会了", "Bob"));
        assert!(!body_mentions_me("hello world", "Alice"));
        assert!(!body_mentions_me("@我", "我"));
    }

    #[test]
    fn storage_interactions_edit_recall_react_pin_archive_and_media() {
        let store = Storage::open_in_memory().unwrap();
        let conv = Conversation::empty(
            "dm:peer1".into(),
            ConversationKind::Direct,
            "Peer".into(),
            "accepted".into(),
        );
        store.upsert_conversation(&conv).unwrap();
        let m1 = Message {
            id: "msg:01".into(),
            conversation_id: "dm:peer1".into(),
            sender_id: "me".into(),
            sender_name: "Me".into(),
            body: "hello https://example.com".into(),
            transport: TransportKind::Nostr,
            encrypted: true,
            outgoing: true,
            status: MessageStatus::Delivered,
            created_at: 100,
            ..Message::default()
        };
        store.insert_message(&m1).unwrap();

        // 编辑 + 表情回应 + 已读回执升级 + 链接媒体查询
        let edited = store
            .edit_message("msg:01", "me", "updated https://example.com", 105)
            .unwrap()
            .unwrap();
        assert_eq!(edited.body, "updated https://example.com");
        assert_eq!(edited.edited_at, Some(105));
        assert!(store
            .edit_message("msg:01", "intruder", "hack", 106)
            .unwrap()
            .is_none());

        let reacted = store
            .toggle_message_reaction("msg:01", "dm:peer1", "peer1", "👍", false)
            .unwrap()
            .unwrap();
        assert_eq!(
            reacted.reactions.get("👍"),
            Some(&vec!["peer1".to_string()])
        );
        let unreacted = store
            .toggle_message_reaction("msg:01", "dm:peer1", "peer1", "👍", true)
            .unwrap()
            .unwrap();
        assert!(unreacted.reactions.is_empty());

        let read_list = store
            .mark_peer_read_up_to("dm:peer1", "me", 100, "msg:01")
            .unwrap();
        assert_eq!(read_list.len(), 1);
        assert_eq!(read_list[0].status, MessageStatus::Read);

        let links = store
            .list_conversation_media("dm:peer1", "links", 10)
            .unwrap();
        assert_eq!(links.len(), 1);

        // 撤回后正文清空、不再出现在链接查询中
        let recalled = store.recall_message("msg:01", "me").unwrap().unwrap();
        assert!(recalled.recalled);
        assert!(recalled.body.is_empty());
        assert!(store
            .list_conversation_media("dm:peer1", "links", 10)
            .unwrap()
            .is_empty());

        // 置顶 / 归档（归档自动取消置顶）
        let pinned = store
            .set_conversation_flags("dm:peer1", Some(true), None)
            .unwrap()
            .unwrap();
        assert!(pinned.pinned && !pinned.archived);
        let archived = store
            .set_conversation_flags("dm:peer1", None, Some(true))
            .unwrap()
            .unwrap();
        assert!(!archived.pinned && archived.archived);

        // 本地删除与清空
        let deleted = store
            .delete_local_messages("dm:peer1", &["msg:01".into()])
            .unwrap();
        assert_eq!(deleted, vec!["msg:01".to_string()]);
        assert_eq!(store.clear_conversation_messages("dm:peer1").unwrap(), 0);
    }
}
