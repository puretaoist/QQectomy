use super::*;
use crate::models::{is_sticker_attachment_name, DeliveryOptions, DeliveryPolicy};

fn read_delivery_options(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryOptions> {
    let unique_reply_to: Option<String> = row.get(0)?;
    // 旧版没有独立策略字段，只有旧 Bot 回复需继承禁止邮件的限制。
    let restricted = row
        .get::<_, Option<bool>>(1)?
        .unwrap_or(unique_reply_to.is_some());
    Ok(DeliveryOptions {
        policy: if restricted {
            DeliveryPolicy::NoEmail
        } else {
            DeliveryPolicy::Standard
        },
        unique_reply_to,
    })
}

pub(super) const MSG_COLS: &str = "id, conversation_id, sender_id, sender_name, body, \
    transport, encrypted, outgoing, status, created_at, \
    attachment_name, attachment_path, attachment_size, error, fallback_reason, \
    reply_to_id, reply_to_sender, reply_to_snippet, edited_at, recalled, reactions_json";

impl Storage {
    pub fn list_all_messages(&self) -> Result<Vec<Message>, StorageError> {
        self.query_all(
            &format!("SELECT {MSG_COLS} FROM messages ORDER BY created_at ASC, id ASC"),
            [],
            row_to_message,
        )
    }

    /// 写入消息（按 `id` 幂等去重）；若为新消息返回 `Ok(true)` 并同步更新会话摘要和 FTS 索引。
    pub fn insert_message(&self, msg: &Message) -> Result<bool, StorageError> {
        let reactions_json = serde_json::to_string(&msg.reactions).unwrap_or_else(|_| "{}".into());
        let changed = self.conn.execute(
            &format!(
                "INSERT OR IGNORE INTO messages({MSG_COLS}) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)"
            ),
            params![
                msg.id,
                msg.conversation_id,
                msg.sender_id,
                msg.sender_name,
                msg.body,
                transport_to_str(msg.transport),
                if msg.encrypted { 1 } else { 0 },
                if msg.outgoing { 1 } else { 0 },
                status_to_str(msg.status),
                msg.created_at,
                msg.attachment_name,
                msg.attachment_path,
                msg.attachment_size,
                msg.error,
                msg.fallback_reason,
                msg.reply_to_id,
                msg.reply_to_sender,
                msg.reply_to_snippet,
                msg.edited_at,
                if msg.recalled { 1 } else { 0 },
                reactions_json,
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        let is_builtin_lottie = msg.body.starts_with("\x1eQQECTOMY_LOTTIE_V1:");
        if !msg.recalled && !msg.body.is_empty() && !is_builtin_lottie {
            let _ = self.conn.execute(
                "INSERT INTO messages_fts(msg_id, conversation_id, body) VALUES(?1, ?2, ?3)",
                params![msg.id, msg.conversation_id, msg.body],
            );
        }
        let preview = message_preview(msg);
        let unread_inc = if msg.outgoing { 0 } else { 1 };
        self.conn.execute(
            "UPDATE conversations
             SET last_message = CASE WHEN ?2 > last_time OR (?2 = last_time AND NOT EXISTS (
                     SELECT 1 FROM messages WHERE conversation_id = ?1 AND created_at = ?2 AND id > ?5
                 )) THEN ?3 ELSE last_message END,
                 last_time = CASE WHEN ?2 >= last_time THEN ?2 ELSE last_time END,
                 unread_count = unread_count + CASE
                     WHEN ?4 = 0 THEN 0
                     WHEN (SELECT rowid FROM messages WHERE id = ?5) > read_seq THEN 1
                     ELSE 0
                 END
             WHERE id = ?1",
            params![
                msg.conversation_id,
                msg.created_at,
                preview,
                unread_inc,
                msg.id
            ],
        )?;
        Ok(true)
    }

    pub fn record_attachment_manifest(
        &self,
        message_id: &str,
        conversation_id: &str,
        sender_pubkey: &str,
        sha256: &str,
        size_bytes: u64,
    ) -> Result<bool, StorageError> {
        let bound: Option<(String, i64, String)> = self
            .conn
            .query_row(
                "SELECT conversation_id, outgoing, sender_id FROM messages WHERE id = ?1",
                params![message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((cid, outgoing, existing_sender)) = bound {
            if outgoing != 0 || cid != conversation_id {
                return Ok(false);
            }
            if existing_sender.len() == 64 && existing_sender != sender_pubkey {
                return Ok(false);
            }
        }
        let existing: Option<(String, String, String, i64)> = self
            .conn
            .query_row(
                "SELECT conversation_id, sender_pubkey, sha256, size_bytes
                 FROM attachment_manifests WHERE message_id = ?1",
                params![message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((cid, pk, sha, size)) = existing {
            if cid != conversation_id
                || pk != sender_pubkey
                || sha != sha256
                || size != size_bytes as i64
            {
                return Ok(false);
            }
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO attachment_manifests(
                message_id, conversation_id, sender_pubkey, sha256, size_bytes
             ) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![
                message_id,
                conversation_id,
                sender_pubkey,
                sha256,
                size_bytes as i64
            ],
        )?;
        Ok(true)
    }

    pub fn complete_message_attachment(
        &self,
        message_id: &str,
        conversation_id: &str,
        path: &str,
        size_bytes: i64,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages
             SET attachment_path = ?3, attachment_size = ?4
             WHERE id = ?1 AND conversation_id = ?2
               AND attachment_path IS NULL AND outgoing = 0 AND recalled = 0",
            params![message_id, conversation_id, path, size_bytes],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.conn.execute(
            "UPDATE attachment_manifests SET fetch_until = 0 WHERE message_id = ?1",
            params![message_id],
        )?;
        self.message_by_id(message_id)
    }

    pub fn attachment_manifest(
        &self,
        message_id: &str,
    ) -> Result<Option<(String, String, String, u64)>, StorageError> {
        Ok(self
            .conn
            .query_row(
                "SELECT conversation_id, sender_pubkey, sha256, size_bytes
             FROM attachment_manifests WHERE message_id = ?1",
                params![message_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get::<_, i64>(3)?.max(0) as u64,
                    ))
                },
            )
            .optional()?)
    }

    pub fn complete_from_manifest(
        &self,
        message_id: &str,
    ) -> Result<Option<Message>, StorageError> {
        let Some((conv_id, sender_pk, sha256, size)) = self.attachment_manifest(message_id)? else {
            return Ok(None);
        };
        if let Some(existing) = self.message_by_id(message_id)? {
            if existing.outgoing
                || existing.recalled
                || existing.conversation_id != conv_id
                || (existing.sender_id.len() == 64 && existing.sender_id != sender_pk)
            {
                return Ok(None);
            }
        }
        let Some(path) = self.find_media_by_sha256(&sha256)? else {
            return Ok(None);
        };
        // find_media_by_sha256 已流式校验，避免再次将大文件读入内存。
        if std::fs::metadata(&path)?.len() != size {
            return Ok(None);
        }
        self.complete_message_attachment(message_id, &conv_id, &path.to_string_lossy(), size as i64)
    }

    pub fn recover_interrupted_messages(&self) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE messages SET status = 'unconfirmed'
             WHERE outgoing = 1 AND status = 'sending'",
            [],
        )?;
        Ok(())
    }

    pub fn has_mutual_chat(&self, peer: &str) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM conversations AS chat
                JOIN contacts AS contact ON contact.pubkey_hex = chat.peer_pubkey
                WHERE chat.id = ?1 AND chat.kind = 'direct' AND chat.peer_pubkey = ?2
                    AND chat.request_state = 'accepted' AND contact.trust_state <> 'blocked'
            )",
            params![format!("dm:{peer}"), peer],
            |row| row.get(0),
        )?)
    }

    pub fn awaiting_fallback(
        &self,
        id: &str,
        transport: TransportKind,
    ) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM messages WHERE id = ?1 AND outgoing = 1
                    AND transport = ?2 AND status = 'sending'
            )",
            params![id, transport_to_str(transport)],
            |row| row.get(0),
        )?)
    }

    pub fn confirm_direct_delivery(
        &self,
        id: &str,
        account: &str,
        peer: &str,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages SET status = 'delivered', error = NULL
             WHERE id = ?1 AND conversation_id = ?2 AND sender_id = ?3
               AND outgoing = 1 AND encrypted = 1 AND transport IN ('nostr', 'p2p', 'email')
               AND status NOT IN ('delivered', 'read')",
            params![id, format!("dm:{peer}"), account],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let _ = self.conn.execute(
            "DELETE FROM outbox_tasks WHERE message_id = ?1",
            params![id],
        );
        self.message_by_id(id)
    }

    fn enqueue_outbox_retry(&self, id: &str, error: &str) {
        let now = crate::nostr::now_unix_secs();
        let delay = if error.starts_with("部分接收者的中继投递未确认：")
            && error.contains("中继拒收")
        {
            0
        } else {
            90
        };
        let _ = self.conn.execute(
            "INSERT INTO outbox_tasks(
                message_id, conversation_id, attempts, next_attempt_at, status, last_error, updated_at
             )
             SELECT id, conversation_id, 0, ?2, 'retry', ?3, ?1
             FROM messages
             WHERE id = ?4 AND outgoing = 1 AND status = 'failed'
               AND transport <> 'email'
               AND (attachment_name IS NULL OR (transport = 'nostr'
                   AND attachment_path IS NOT NULL AND attachment_size BETWEEN 1 AND ?5))
               AND NOT EXISTS (SELECT 1 FROM message_recipients
                    WHERE message_id = ?4 AND accepted = 0 AND instr(pubkey, '@') > 0)
             ON CONFLICT(message_id) DO UPDATE SET
                status = CASE WHEN outbox_tasks.status = 'running' THEN 'running' ELSE 'retry' END,
                next_attempt_at = excluded.next_attempt_at,
                last_error = excluded.last_error, updated_at = excluded.updated_at
             WHERE outbox_tasks.attempts < 3",
            params![now, now + delay, error, id, crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES as i64],
        );
    }

    pub fn update_message_status(
        &self,
        id: &str,
        status: MessageStatus,
        transport: TransportKind,
        error: Option<&str>,
        fallback_reason: Option<&str>,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages
             SET status = ?2,
                 transport = ?3,
                 error = ?4,
                 fallback_reason = COALESCE(?5, fallback_reason)
             WHERE id = ?1 AND status <> 'read'
               AND (status <> 'delivered' OR ?2 = 'read')
               AND (status <> 'sent' OR ?2 IN ('delivered', 'read'))
               AND (status <> 'unconfirmed' OR ?2 <> 'sending')
               AND (status <> 'relay_accepted' OR ?2 IN ('relay_accepted', 'delivered', 'read'))",
            params![
                id,
                status_to_str(status),
                transport_to_str(transport),
                error,
                fallback_reason,
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        if status == MessageStatus::Failed {
            if let Some(reason) = error {
                self.enqueue_outbox_retry(id, reason);
            }
        } else if matches!(
            status,
            MessageStatus::RelayAccepted
                | MessageStatus::Sent
                | MessageStatus::Delivered
                | MessageStatus::Read
        ) {
            let _ = self.conn.execute(
                "DELETE FROM outbox_tasks WHERE message_id = ?1",
                params![id],
            );
        }
        self.message_by_id(id)
    }

    pub fn prepare_message_retry(
        &self,
        id: &str,
        transport: TransportKind,
    ) -> Result<Option<Message>, StorageError> {
        let changed = self.conn.execute(
            "UPDATE messages
             SET status = 'sending', transport = ?2, error = NULL
             WHERE id = ?1 AND outgoing = 1 AND status IN ('failed', 'unconfirmed')",
            params![id, transport_to_str(transport)],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.message_by_id(id)
    }

    pub fn insert_group_message(
        &self,
        message: &Message,
        peers: &[String],
        emails: &[String],
    ) -> Result<bool, StorageError> {
        self.insert_with_recipients(message, peers, emails, &DeliveryOptions::default())
    }

    #[cfg(test)]
    pub(crate) fn has_unique_reply(&self, source: &str) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE bot_source_id = ?1)",
            [source],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn delivery_overrides(
        &self,
    ) -> Result<Vec<(String, DeliveryOptions)>, StorageError> {
        self.query_all(
            "SELECT bot_source_id, no_email, id FROM messages
             WHERE bot_source_id IS NOT NULL OR no_email = 1",
            [],
            |row| Ok((row.get(2)?, read_delivery_options(row)?)),
        )
    }

    pub(crate) fn delivery_options(&self, id: &str) -> Result<DeliveryOptions, StorageError> {
        Ok(self.conn.query_row(
            "SELECT bot_source_id, no_email FROM messages WHERE id = ?1",
            [id],
            read_delivery_options,
        )?)
    }

    pub(crate) fn insert_with_recipients(
        &self,
        message: &Message,
        peers: &[String],
        emails: &[String],
        options: &DeliveryOptions,
    ) -> Result<bool, StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        if !self.insert_message(message)? {
            return Ok(false);
        }
        // 唯一索引冲突时回滚整条回复，网络任务只在事务提交后启动。
        if options != &DeliveryOptions::default() {
            tx.execute(
                "UPDATE messages SET bot_source_id = ?1, no_email = ?2 WHERE id = ?3",
                params![
                    options.unique_reply_to,
                    !options.policy.allows_email(),
                    message.id
                ],
            )?;
        }
        for pk in peers.iter().chain(emails) {
            tx.execute(
                "INSERT OR IGNORE INTO message_recipients(message_id, pubkey) VALUES(?1, ?2)",
                params![message.id, pk],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn accept_recipient(&self, message_id: &str, peer: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE message_recipients SET accepted = 1
             WHERE message_id = ?1 AND pubkey = ?2",
            params![message_id, peer],
        )?;
        Ok(())
    }

    pub fn pending_recipients(&self, message_id: &str) -> Result<Vec<String>, StorageError> {
        self.query_all(
            "SELECT pubkey FROM message_recipients WHERE message_id = ?1 AND accepted = 0",
            params![message_id],
            |row| row.get(0),
        )
    }

    pub(crate) fn message_by_id(&self, id: &str) -> Result<Option<Message>, StorageError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {MSG_COLS} FROM messages WHERE id = ?1"),
                params![id],
                row_to_message,
            )
            .optional()?)
    }

    /// 窗口分页拉取历史消息（倒序取最新 N 条，再翻转为正序，内存恒定 O(limit)）。
    pub fn list_messages(
        &self,
        conversation_id: &str,
        before_ts: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        self.list_messages_page(conversation_id, before_ts, None, limit)
    }

    pub fn list_messages_page(
        &self,
        conversation_id: &str,
        before_ts: Option<i64>,
        before_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        let lim = limit.clamp(1, 200) as i64;
        let before_id = before_id.filter(|id| !id.is_empty());
        let mut out = self.query_all(
            &format!(
                "SELECT {MSG_COLS}
                 FROM messages
                 WHERE conversation_id = ?1
                   AND (?2 IS NULL OR created_at < ?2 OR (?3 IS NOT NULL AND created_at = ?2 AND id < ?3))
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?4"
            ),
            params![conversation_id, before_ts, before_id, lim],
            row_to_message,
        )?;
        out.reverse();
        Ok(out)
    }

    /// 以目标消息为中心加载前后各 `half_window` 条上下文（供搜索结果跨历史定位）。
    pub fn list_messages_around(
        &self,
        conversation_id: &str,
        target_id: &str,
        half_window: usize,
    ) -> Result<Vec<Message>, StorageError> {
        let half = half_window.clamp(10, 100) as i64;
        let anchor: Option<i64> = self
            .conn
            .query_row(
                "SELECT created_at FROM messages WHERE conversation_id = ?1 AND id = ?2",
                params![conversation_id, target_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(anchor_ts) = anchor else {
            return self.list_messages_page(conversation_id, None, None, (half * 2) as usize);
        };
        let mut older = self.query_all(
            &format!(
                "SELECT {MSG_COLS}
                 FROM messages
                 WHERE conversation_id = ?1
                   AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?4"
            ),
            params![conversation_id, anchor_ts, target_id, half],
            row_to_message,
        )?;
        older.reverse();
        let newer = self.query_all(
            &format!(
                "SELECT {MSG_COLS}
                 FROM messages
                 WHERE conversation_id = ?1
                   AND (created_at > ?2 OR (created_at = ?2 AND id >= ?3))
                 ORDER BY created_at ASC, id ASC
                 LIMIT ?4"
            ),
            params![conversation_id, anchor_ts, target_id, half + 1],
            row_to_message,
        )?;
        older.extend(newer);
        Ok(older)
    }

    /// 本地多关键词搜索：支持可选会话范围过滤、空格分词 AND 匹配以及正文与附件文件名联合检索。
    pub fn search_messages(
        &self,
        query: &str,
        conversation_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .take(6)
            .map(|t| {
                let escaped = t
                    .to_lowercase()
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                format!("%{escaped}%")
            })
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 200) as i64;
        let mut clauses: Vec<String> = Vec::with_capacity(tokens.len() + 1);
        let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(tokens.len() + 2);
        if let Some(cid) = conversation_id.filter(|s| !s.trim().is_empty()) {
            values.push(rusqlite::types::Value::Text(cid.to_owned()));
            clauses.push(format!("conversation_id = ?{}", values.len()));
        }
        for like in tokens {
            values.push(rusqlite::types::Value::Text(like));
            let idx = values.len();
            clauses.push(format!(
                "((body NOT LIKE char(30) || '%' AND LOWER(body) LIKE ?{idx} ESCAPE '\\') \
                 OR (COALESCE(attachment_name, '') NOT LIKE 'sticker\\_%' ESCAPE '\\' AND LOWER(COALESCE(attachment_name, '')) LIKE ?{idx} ESCAPE '\\'))"
            ));
        }
        values.push(rusqlite::types::Value::Integer(lim));
        let lim_idx = values.len();
        let sql = format!(
            "SELECT {MSG_COLS}
             FROM messages
             WHERE recalled = 0 AND {}
             ORDER BY created_at DESC, id DESC
             LIMIT ?{lim_idx}",
            clauses.join(" AND ")
        );
        self.query_all(
            &sql,
            rusqlite::params_from_iter(values.iter()),
            row_to_message,
        )
    }
}

fn transport_to_str(t: TransportKind) -> &'static str {
    match t {
        TransportKind::P2p => "p2p",
        TransportKind::Nostr => "nostr",
        TransportKind::Email => "email",
    }
}

fn str_to_transport(s: &str) -> TransportKind {
    match s {
        "p2p" => TransportKind::P2p,
        "email" => TransportKind::Email,
        _ => TransportKind::Nostr,
    }
}

pub(super) fn message_preview(msg: &Message) -> String {
    if msg.recalled {
        return "已撤回一条消息".to_string();
    }
    if msg.body.starts_with("\x1eQQECTOMY_LOTTIE_V1:") {
        "[动态表情]".to_string()
    } else if !msg.body.is_empty() {
        crate::engine::mentions::plain(&msg.body)
            .chars()
            .take(80)
            .collect::<String>()
    } else if let Some(ref name) = msg.attachment_name {
        if is_sticker_attachment_name(name) {
            "[表情]".to_string()
        } else {
            format!("[附件] {name}")
        }
    } else {
        String::new()
    }
}

pub(super) fn status_to_str(s: MessageStatus) -> &'static str {
    match s {
        MessageStatus::Sending => "sending",
        MessageStatus::RelayAccepted => "relay_accepted",
        MessageStatus::Delivered => "delivered",
        MessageStatus::Read => "read",
        MessageStatus::Unconfirmed => "unconfirmed",
        MessageStatus::Sent => "sent",
        MessageStatus::Failed => "failed",
    }
}

pub(super) fn str_to_status(s: &str) -> MessageStatus {
    match s {
        "sending" => MessageStatus::Sending,
        "relay_accepted" => MessageStatus::RelayAccepted,
        "delivered" => MessageStatus::Delivered,
        "read" => MessageStatus::Read,
        "unconfirmed" => MessageStatus::Unconfirmed,
        "failed" => MessageStatus::Failed,
        _ => MessageStatus::Sent,
    }
}

pub(super) fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let t_s: String = r.get(5)?;
    let s_s: String = r.get(8)?;
    let attachment_name: Option<String> = r.get(10)?;
    let reactions_raw: String = r.get::<_, Option<String>>(20)?.unwrap_or_default();
    let reactions = serde_json::from_str(&reactions_raw).unwrap_or_default();
    Ok(Message {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        sender_id: r.get(2)?,
        sender_name: r.get(3)?,
        body: r.get(4)?,
        transport: str_to_transport(&t_s),
        encrypted: r.get::<_, i64>(6)? != 0,
        outgoing: r.get::<_, i64>(7)? != 0,
        status: str_to_status(&s_s),
        created_at: r.get(9)?,
        attachment_name,
        attachment_path: r.get(11)?,
        attachment_size: r.get(12)?,
        error: r.get(13)?,
        fallback_reason: r.get(14)?,
        reply_to_id: r.get(15)?,
        reply_to_sender: r.get(16)?,
        reply_to_snippet: r.get(17)?,
        edited_at: r.get(18)?,
        recalled: r.get::<_, i64>(19).unwrap_or(0) != 0,
        reactions,
    })
}
