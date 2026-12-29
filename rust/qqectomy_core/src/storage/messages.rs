use super::*;
use crate::models::is_sticker_attachment_name;

impl Storage {
    pub fn list_all_messages(&self) -> Result<Vec<Message>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, conversation_id, sender_id, sender_name, body,
                    transport, encrypted, outgoing, status, created_at,
                    attachment_name, attachment_path, attachment_size, error, fallback_reason
             FROM messages ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_message)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 写入消息（按 `id` 幂等去重）；若为新消息返回 `Ok(true)` 并同步更新会话摘要和 FTS 索引。
    pub fn insert_message(&self, msg: &Message) -> Result<bool, StorageError> {
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO messages(
                id, conversation_id, sender_id, sender_name, body,
                transport, encrypted, outgoing, status, created_at,
                attachment_name, attachment_path, attachment_size, error, fallback_reason
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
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
            ],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        if !msg.body.is_empty() {
            let _ = self.conn.execute(
                "INSERT INTO messages_fts(msg_id, conversation_id, body) VALUES(?1, ?2, ?3)",
                params![msg.id, msg.conversation_id, msg.body],
            );
        }
        let preview = if !msg.body.is_empty() {
            msg.body.chars().take(80).collect::<String>()
        } else if let Some(ref name) = msg.attachment_name {
            if is_sticker_attachment_name(name) {
                "[表情]".to_string()
            } else {
                format!("[附件] {name}")
            }
        } else {
            String::new()
        };
        let unread_inc = if msg.outgoing { 0 } else { 1 };
        self.conn.execute(
            "UPDATE conversations
             SET last_message = CASE WHEN ?2 >= last_time THEN ?3 ELSE last_message END,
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
               AND attachment_path IS NULL AND outgoing = 0",
            params![message_id, conversation_id, path, size_bytes],
        )?;
        if changed == 0 {
            return Ok(None);
        }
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
                || existing.conversation_id != conv_id
                || (existing.sender_id.len() == 64 && existing.sender_id != sender_pk)
            {
                return Ok(None);
            }
        }
        let Some(path) = self.find_media_by_sha256(&sha256)? else {
            return Ok(None);
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(None);
        };
        if bytes.len() as u64 != size || sha256_hex(&bytes) != sha256 {
            return Ok(None);
        }
        self.complete_message_attachment(
            message_id,
            &conv_id,
            &path.to_string_lossy(),
            bytes.len() as i64,
        )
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
                    AND chat.request_state = 'accepted' AND contact.trust_state = 'mutual'
            )",
            params![format!("dm:{peer}"), peer],
            |row| row.get(0),
        )?)
    }

    pub fn awaiting_fallback(&self, id: &str, transport: TransportKind) -> Result<bool, StorageError> {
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
               AND outgoing = 1 AND encrypted = 1 AND transport IN ('nostr', 'p2p')
               AND status <> 'delivered'",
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
        let delay = if error.starts_with("部分接收者的中继投递未确认：中继拒收") {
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
             WHERE id = ?4 AND outgoing = 1 AND status = 'failed' AND attachment_name IS NULL
               AND transport <> 'email'
               AND NOT EXISTS (SELECT 1 FROM message_recipients
                    WHERE message_id = ?4 AND accepted = 0 AND instr(pubkey, '@') > 0)
             ON CONFLICT(message_id) DO UPDATE SET
                status = CASE WHEN outbox_tasks.status = 'running' THEN 'running' ELSE 'retry' END,
                next_attempt_at = excluded.next_attempt_at,
                last_error = excluded.last_error, updated_at = excluded.updated_at
             WHERE outbox_tasks.attempts < 3",
            params![now, now + delay, error, id],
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
             WHERE id = ?1 AND status <> 'delivered'
               AND (status <> 'unconfirmed' OR ?2 <> 'sending')
               AND (status <> 'relay_accepted' OR ?2 IN ('relay_accepted', 'delivered'))",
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
            MessageStatus::RelayAccepted | MessageStatus::Sent | MessageStatus::Delivered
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
        let tx = self.conn.unchecked_transaction()?;
        if !self.insert_message(message)? {
            return Ok(false);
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

    pub fn accept_recipient_channel(
        &self,
        message_id: &str,
        email: bool,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE message_recipients SET accepted = 1
             WHERE message_id = ?1 AND (instr(pubkey, '@') > 0) = ?2",
            params![message_id, email],
        )?;
        Ok(())
    }

    pub fn pending_recipients(&self, message_id: &str) -> Result<Vec<String>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT pubkey FROM message_recipients WHERE message_id = ?1 AND accepted = 0",
        )?;
        let rows = stmt.query_map(params![message_id], |row| row.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub(crate) fn message_by_id(&self, id: &str) -> Result<Option<Message>, StorageError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages WHERE id = ?1",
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
        let mut out = Vec::new();
        if let Some(before) = before_ts {
            if let Some(before_id) = before_id.filter(|id| !id.is_empty()) {
                let mut stmt = self.conn.prepare(
                    "SELECT id, conversation_id, sender_id, sender_name, body,
                            transport, encrypted, outgoing, status, created_at,
                            attachment_name, attachment_path, attachment_size, error, fallback_reason
                     FROM messages
                     WHERE conversation_id = ?1
                       AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
                     ORDER BY created_at DESC, id DESC
                     LIMIT ?4",
                )?;
                let rows = stmt.query_map(
                    params![conversation_id, before, before_id, lim],
                    row_to_message,
                )?;
                for r in rows {
                    out.push(r?);
                }
                out.reverse();
                return Ok(out);
            }
            let mut stmt = self.conn.prepare(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages
                 WHERE conversation_id = ?1 AND created_at < ?2
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![conversation_id, before, lim], row_to_message)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, conversation_id, sender_id, sender_name, body,
                        transport, encrypted, outgoing, status, created_at,
                        attachment_name, attachment_path, attachment_size, error, fallback_reason
                 FROM messages
                 WHERE conversation_id = ?1
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![conversation_id, lim], row_to_message)?;
            for r in rows {
                out.push(r?);
            }
        }
        out.reverse();
        Ok(out)
    }

    /// 本地 FTS5 全文搜索。
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<Message>, StorageError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 100) as i64;
        let escaped = trimmed
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like = format!("%{escaped}%");
        let mut stmt = self.conn.prepare(
            "SELECT id, conversation_id, sender_id, sender_name, body,
                    transport, encrypted, outgoing, status, created_at,
                    attachment_name, attachment_path, attachment_size, error, fallback_reason
             FROM messages
             WHERE body LIKE ?1 ESCAPE '\\'
             ORDER BY created_at DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![like, lim], row_to_message)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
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

fn status_to_str(s: MessageStatus) -> &'static str {
    match s {
        MessageStatus::Sending => "sending",
        MessageStatus::RelayAccepted => "relay_accepted",
        MessageStatus::Delivered => "delivered",
        MessageStatus::Unconfirmed => "unconfirmed",
        MessageStatus::Sent => "sent",
        MessageStatus::Failed => "failed",
    }
}

fn str_to_status(s: &str) -> MessageStatus {
    match s {
        "sending" => MessageStatus::Sending,
        "relay_accepted" => MessageStatus::RelayAccepted,
        "delivered" => MessageStatus::Delivered,
        "unconfirmed" => MessageStatus::Unconfirmed,
        "failed" => MessageStatus::Failed,
        _ => MessageStatus::Sent,
    }
}

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let t_s: String = r.get(5)?;
    let s_s: String = r.get(8)?;
    let attachment_name: Option<String> = r.get(10)?;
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
    })
}
