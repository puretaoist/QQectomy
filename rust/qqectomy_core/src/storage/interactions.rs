//! 消息交互、会话管理与共享媒体存储层：
//! - 编辑 / 撤回 / 表情回应（Emoji Reactions）
//! - 本地删除单条/多条消息、清空会话记录
//! - 会话置顶 / 归档 / 群聊未读 @ 计数
//! - 对端已读回执（ReadReceipt）状态升级
//! - 共享媒体页分类查询（图片 / 视频 / 语音 / 文件 / 链接）

use super::messages::{message_preview, row_to_message, MSG_COLS};
use super::*;
use std::collections::BTreeMap;

const MAX_REACTION_EMOJIS: usize = 12;
const MAX_REACTORS_PER_EMOJI: usize = 64;

impl Storage {
    /// 刷新指定会话的 `last_message` / `last_time` / `unread_count` 摘要（删消息/编辑/撤回后保持一致）。
    fn refresh_conversation_summary(&self, conversation_id: &str) -> Result<(), StorageError> {
        let latest: Option<Message> = self
            .conn
            .query_row(
                &format!(
                    "SELECT {MSG_COLS} FROM messages
                     WHERE conversation_id = ?1
                     ORDER BY created_at DESC, id DESC
                     LIMIT 1"
                ),
                params![conversation_id],
                row_to_message,
            )
            .optional()?;
        match latest {
            Some(msg) => {
                let preview = message_preview(&msg);
                self.conn.execute(
                    "UPDATE conversations
                     SET last_message = ?2, last_time = ?3
                     WHERE id = ?1",
                    params![conversation_id, preview, msg.created_at],
                )?;
            }
            None => {
                self.conn.execute(
                    "UPDATE conversations
                     SET last_message = '', unread_count = 0, unread_mentions = 0
                     WHERE id = ?1",
                    params![conversation_id],
                )?;
            }
        }
        self.recount_unread(conversation_id)?;
        Ok(())
    }

    /// 编辑指定消息正文（严格校验发送者身份、非撤回且无附件），同步 FTS5 与会话最新预览。
    pub fn edit_message(
        &self,
        message_id: &str,
        expected_sender: &str,
        new_body: &str,
        edited_at: i64,
    ) -> Result<Option<Message>, StorageError> {
        let trimmed = new_body.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('\x1e')
            || trimmed.chars().count() > 16_000
        {
            return Err(StorageError::Invalid("消息内容无效或长度超限".to_string()));
        }
        let Some(existing) = self.message_by_id(message_id)? else {
            return Ok(None);
        };
        if existing.recalled
            || existing.sender_id != expected_sender
            || existing.attachment_name.is_some()
            || existing.body.starts_with("\x1eQQECTOMY_LOTTIE_V1:")
        {
            return Ok(None);
        }
        if existing.edited_at.is_some_and(|prev| edited_at < prev) {
            return Ok(None);
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE messages SET body = ?2, edited_at = ?3 WHERE id = ?1",
            params![message_id, trimmed, edited_at],
        )?;
        let _ = tx.execute(
            "DELETE FROM messages_fts WHERE msg_id = ?1",
            params![message_id],
        );
        let _ = tx.execute(
            "INSERT INTO messages_fts(msg_id, conversation_id, body) VALUES(?1, ?2, ?3)",
            params![message_id, existing.conversation_id, trimmed],
        );
        tx.commit()?;
        self.refresh_conversation_summary(&existing.conversation_id)?;
        self.message_by_id(message_id)
    }

    /// 撤回指定消息（严格校验发送者身份），清空正文/附件/回应与 FTS5 索引并刷新会话预览。
    pub fn recall_message(
        &self,
        message_id: &str,
        expected_sender: &str,
    ) -> Result<Option<Message>, StorageError> {
        let Some(existing) = self.message_by_id(message_id)? else {
            return Ok(None);
        };
        if existing.recalled || existing.sender_id != expected_sender {
            return Ok(None);
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE messages
             SET recalled = 1,
                 body = '',
                 attachment_name = NULL,
                 attachment_path = NULL,
                 attachment_size = 0,
                 reactions_json = '{}'
             WHERE id = ?1",
            params![message_id],
        )?;
        let _ = tx.execute(
            "DELETE FROM messages_fts WHERE msg_id = ?1",
            params![message_id],
        );
        let _ = tx.execute(
            "DELETE FROM outbox_tasks WHERE message_id = ?1",
            params![message_id],
        );
        tx.commit()?;
        self.refresh_conversation_summary(&existing.conversation_id)?;
        self.message_by_id(message_id)
    }

    /// 添加或取消某条消息上的表情回应（受限于单消息最多 12 种表情、每种最多 64 人）。
    pub fn toggle_message_reaction(
        &self,
        message_id: &str,
        conversation_id: &str,
        actor_pk: &str,
        emoji: &str,
        remove: bool,
    ) -> Result<Option<Message>, StorageError> {
        let emoji = emoji.trim();
        if emoji.is_empty() || emoji.len() > 32 || emoji.chars().any(char::is_control) {
            return Err(StorageError::Invalid("无效的表情回应".to_string()));
        }
        let Some(existing) = self.message_by_id(message_id)? else {
            return Ok(None);
        };
        if existing.recalled || existing.conversation_id != conversation_id {
            return Ok(None);
        }
        let mut reactions: BTreeMap<String, Vec<String>> = existing.reactions;
        if remove {
            if let Some(users) = reactions.get_mut(emoji) {
                users.retain(|u| u != actor_pk);
                if users.is_empty() {
                    reactions.remove(emoji);
                }
            }
        } else {
            if !reactions.contains_key(emoji) && reactions.len() >= MAX_REACTION_EMOJIS {
                return Ok(None);
            }
            let users = reactions.entry(emoji.to_string()).or_default();
            if !users.iter().any(|u| u == actor_pk) {
                if users.len() >= MAX_REACTORS_PER_EMOJI {
                    return Ok(None);
                }
                users.push(actor_pk.to_string());
                users.sort();
            }
        }
        let json = serde_json::to_string(&reactions)?;
        self.conn.execute(
            "UPDATE messages SET reactions_json = ?2 WHERE id = ?1",
            params![message_id, json],
        )?;
        self.message_by_id(message_id)
    }

    /// 本地删除指定会话内的一条或多条消息（不同步到对端），返回实际删除的消息 ID。
    pub fn delete_local_messages(
        &self,
        conversation_id: &str,
        message_ids: &[String],
    ) -> Result<Vec<String>, StorageError> {
        if message_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut deleted = Vec::with_capacity(message_ids.len());
        let tx = self.conn.unchecked_transaction()?;
        for mid in message_ids.iter().take(200) {
            let changed = tx.execute(
                "DELETE FROM messages WHERE id = ?1 AND conversation_id = ?2",
                params![mid, conversation_id],
            )?;
            if changed > 0 {
                let _ = tx.execute("DELETE FROM messages_fts WHERE msg_id = ?1", params![mid]);
                let _ = tx.execute("DELETE FROM outbox_tasks WHERE message_id = ?1", params![mid]);
                let _ = tx.execute(
                    "DELETE FROM message_recipients WHERE message_id = ?1",
                    params![mid],
                );
                let _ = tx.execute(
                    "DELETE FROM attachment_manifests WHERE message_id = ?1",
                    params![mid],
                );
                deleted.push(mid.clone());
            }
        }
        tx.commit()?;
        if !deleted.is_empty() {
            self.refresh_conversation_summary(conversation_id)?;
        }
        Ok(deleted)
    }

    /// 清空整个会话的本地消息历史，保留会话本身及联系人关系。
    pub fn clear_conversation_messages(&self, conversation_id: &str) -> Result<usize, StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        let _ = tx.execute(
            "DELETE FROM message_recipients
             WHERE message_id IN (SELECT id FROM messages WHERE conversation_id = ?1)",
            params![conversation_id],
        );
        let count = tx.execute(
            "DELETE FROM messages WHERE conversation_id = ?1",
            params![conversation_id],
        )?;
        let _ = tx.execute(
            "DELETE FROM messages_fts WHERE conversation_id = ?1",
            params![conversation_id],
        );
        let _ = tx.execute(
            "DELETE FROM outbox_tasks WHERE conversation_id = ?1",
            params![conversation_id],
        );
        let _ = tx.execute(
            "DELETE FROM attachment_manifests WHERE conversation_id = ?1",
            params![conversation_id],
        );
        let _ = tx.execute(
            "UPDATE conversations
             SET last_message = '', unread_count = 0, unread_mentions = 0, read_seq = 0
             WHERE id = ?1",
            params![conversation_id],
        );
        tx.commit()?;
        Ok(count)
    }

    /// 设置会话置顶 / 归档标志（归档时遵循 Telegram 约定自动取消置顶）。
    pub fn set_conversation_flags(
        &self,
        conversation_id: &str,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<Option<Conversation>, StorageError> {
        let Some(existing) = self.get_conversation(conversation_id)? else {
            return Ok(None);
        };
        let next_archived = archived.unwrap_or(existing.archived);
        let next_pinned = if archived == Some(true) {
            false
        } else {
            pinned.unwrap_or(existing.pinned)
        };
        self.conn.execute(
            "UPDATE conversations SET pinned = ?2, archived = ?3 WHERE id = ?1",
            params![
                conversation_id,
                if next_pinned { 1 } else { 0 },
                if next_archived { 1 } else { 0 },
            ],
        )?;
        self.get_conversation(conversation_id)
    }

    /// 群聊收到 @ 提及本端用户的入站消息时递增未读 @ 计数。
    pub fn increment_unread_mentions(&self, conversation_id: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE conversations
             SET unread_mentions = unread_mentions + 1
             WHERE id = ?1",
            params![conversation_id],
        )?;
        Ok(())
    }

    /// 对端发来 ReadReceipt 后，将本端发出的私聊消息单调升级为 `MessageStatus::Read`。
    pub fn mark_peer_read_up_to(
        &self,
        conversation_id: &str,
        account_pk: &str,
        up_to_ts: i64,
        up_to_id: &str,
    ) -> Result<Vec<Message>, StorageError> {
        let ids: Vec<String> = self.query_all(
            "SELECT id FROM messages
             WHERE conversation_id = ?1
               AND sender_id = ?2
               AND outgoing = 1
               AND status IN ('relay_accepted', 'delivered', 'sent')
               AND (created_at < ?3 OR (created_at = ?3 AND (?4 = '' OR id <= ?4)))
             ORDER BY created_at DESC, id DESC
             LIMIT 50",
            params![conversation_id, account_pk, up_to_ts, up_to_id],
            |r| r.get(0),
        )?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.conn.execute(
            "UPDATE messages
             SET status = 'read', error = NULL
             WHERE conversation_id = ?1
               AND sender_id = ?2
               AND outgoing = 1
               AND status IN ('relay_accepted', 'delivered', 'sent')
               AND (created_at < ?3 OR (created_at = ?3 AND (?4 = '' OR id <= ?4)))",
            params![conversation_id, account_pk, up_to_ts, up_to_id],
        )?;
        let mut updated = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(m) = self.message_by_id(&id)? {
                updated.push(m);
            }
        }
        Ok(updated)
    }

    /// 共享媒体页分类查询：`images` / `videos` / `audio` / `files` / `links`。
    pub fn list_conversation_media(
        &self,
        conversation_id: &str,
        category: &str,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        let lim = limit.clamp(1, 200) as i64;
        let filter = match category {
            "images" => {
                "attachment_name IS NOT NULL \
                 AND LOWER(attachment_name) NOT LIKE 'sticker\\_%' ESCAPE '\\' \
                 AND (LOWER(attachment_name) LIKE '%.png' \
                      OR LOWER(attachment_name) LIKE '%.jpg' \
                      OR LOWER(attachment_name) LIKE '%.jpeg' \
                      OR LOWER(attachment_name) LIKE '%.webp' \
                      OR LOWER(attachment_name) LIKE '%.gif')"
            }
            "videos" => {
                "attachment_name IS NOT NULL \
                 AND (LOWER(attachment_name) LIKE '%.mp4' \
                      OR LOWER(attachment_name) LIKE '%.mov' \
                      OR LOWER(attachment_name) LIKE '%.m4v' \
                      OR LOWER(attachment_name) LIKE '%.mkv' \
                      OR LOWER(attachment_name) LIKE '%.webm')"
            }
            "audio" => {
                "attachment_name IS NOT NULL \
                 AND (LOWER(attachment_name) LIKE '%.m4a' \
                      OR LOWER(attachment_name) LIKE '%.mp3' \
                      OR LOWER(attachment_name) LIKE '%.ogg' \
                      OR LOWER(attachment_name) LIKE '%.opus' \
                      OR LOWER(attachment_name) LIKE '%.wav' \
                      OR LOWER(attachment_name) LIKE '%.aac')"
            }
            "files" => {
                "attachment_name IS NOT NULL \
                 AND LOWER(attachment_name) NOT LIKE 'sticker\\_%' ESCAPE '\\' \
                 AND LOWER(attachment_name) NOT LIKE '%.png' \
                 AND LOWER(attachment_name) NOT LIKE '%.jpg' \
                 AND LOWER(attachment_name) NOT LIKE '%.jpeg' \
                 AND LOWER(attachment_name) NOT LIKE '%.webp' \
                 AND LOWER(attachment_name) NOT LIKE '%.gif' \
                 AND LOWER(attachment_name) NOT LIKE '%.mp4' \
                 AND LOWER(attachment_name) NOT LIKE '%.mov' \
                 AND LOWER(attachment_name) NOT LIKE '%.m4v' \
                 AND LOWER(attachment_name) NOT LIKE '%.mkv' \
                 AND LOWER(attachment_name) NOT LIKE '%.webm' \
                 AND LOWER(attachment_name) NOT LIKE '%.m4a' \
                 AND LOWER(attachment_name) NOT LIKE '%.mp3' \
                 AND LOWER(attachment_name) NOT LIKE '%.ogg' \
                 AND LOWER(attachment_name) NOT LIKE '%.opus' \
                 AND LOWER(attachment_name) NOT LIKE '%.wav' \
                 AND LOWER(attachment_name) NOT LIKE '%.aac'"
            }
            "links" => {
                "(body NOT LIKE char(30) || '%' \
                  AND (LOWER(body) LIKE '%https://%' OR LOWER(body) LIKE '%http://%'))"
            }
            _ => return Err(StorageError::Invalid(format!("不支持的媒体分类: {category}"))),
        };
        let sql = format!(
            "SELECT {MSG_COLS}
             FROM messages
             WHERE conversation_id = ?1 AND recalled = 0 AND {filter}
             ORDER BY created_at DESC, id DESC
             LIMIT ?2"
        );
        self.query_all(&sql, params![conversation_id, lim], row_to_message)
    }
}
